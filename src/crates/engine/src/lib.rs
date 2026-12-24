//! One playback engine, for every provider whose tracks are a file to decode.
//!
//! Two threads share the work: a tokio thread fetches, and one audio thread decodes and feeds
//! the [`sound::sink::Paced`]. Neither the audio callback nor the runtime ever waits on the network,
//! so a track starts as soon as its first seconds are in.
//! The engine owns everything that is the same whoever the provider is: the queue of commands,
//! the preload, the gapless join, where a position is reported from, and what a lost output
//! device does.
//!
//! A provider supplies [`Fetch`]: how to get a track and how to open a decoder over it. Local
//! files read from disk, and a streamed track is asked for a range at a time.
//!
//! Loudness normalisation lives here too. A provider only reports how loud a track is, and the
//! engine decides what gain that earns.

use std::collections::VecDeque;
use std::mem::DropGuard;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use music::{
    Encoding, Normalisation, PlaybackConfig, PlaybackEvent, PlaybackEvents, Player, TrackSignal,
};
use sound::audio::{Chain, Volume};
use sound::decode::{Codec, Decoded};
use sound::deck::{CHANNELS, Deck};
use sound::sink::{Cue, Gone, Paced, watch_for_output};
use sound::spectrum::Spectrum;
use sound::speed::SpeedControl;
use sound::transition::{
    DeckInput, MixerConfig, TrackAnalysis, TrackAnalyzer, TransitionMixer, TransitionMode,
    TransitionPlan, TransitionRequest, TransitionSettings, TransitionTrigger, decide_transition,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// How many frames the decoder hands over at a time. Small enough that a skip is heard at once,
/// large enough that the queue is not rebuilt for every few samples.
const CHUNK: usize = 4096;
/// The level normalisation brings every track to, in LUFS. Most services play at about this
/// level, so a track sounds as loud here whichever one it came from.
const TARGET_LUFS: f32 = -14.0;
/// The level ReplayGain 2.0 measures its gain against, in LUFS.
const REPLAYGAIN_LUFS: f32 = -18.0;
/// The most normalisation may raise a track, about 12 dB, whatever headroom its peak claims.
const BOOST_CAP: f32 = 4.0;

/// How loud a track is, as its source measured it. The engine compares this with
/// `TARGET_LUFS` to decide the track's gain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loudness {
    /// Integrated loudness in LUFS.
    pub lufs: f32,
    /// The peak as a fraction of full scale, sample or true peak. Without one a quiet track is
    /// never raised, since nothing says how far it can go before it clips.
    pub peak: Option<f32>,
}

impl Loudness {
    /// Reads a ReplayGain gain in dB and its peak, the form that file tags carry.
    pub fn replay_gain(gain_db: f32, peak: Option<f32>) -> Self {
        Self {
            lufs: REPLAYGAIN_LUFS - gain_db,
            peak: peak.filter(|peak| *peak > 0.0),
        }
    }
}

/// What the engine needs from a provider, and all it needs.
///
/// `load` runs on the engine's tokio runtime; `open` runs on the audio thread, where it must
/// not wait on anything but bytes already arriving.
#[async_trait]
pub trait Fetch: Send + Sync + 'static {
    /// What a fetch produced. It is cloned to queue a track behind the one playing and to keep
    /// it for the load that follows, so it should be a handle to a download rather than the
    /// bytes themselves.
    type Loaded: Clone + Send + 'static;

    /// What to call this engine's threads.
    fn name(&self) -> &'static str;

    /// Fetches a track: enough of it to start decoding, not all of it.
    async fn load(&self, id: &str) -> Result<Self::Loaded>;

    /// How long the track is, when the fetch learned it. The engine announces it so a seek bar
    /// has something to draw before the decoder knows.
    fn length(&self, _loaded: &Self::Loaded) -> Option<Duration> {
        None
    }

    /// How loud the track is, when its source measured it. The engine turns this into the
    /// track's gain when normalisation is on.
    fn loudness(&self, _loaded: &Self::Loaded) -> Option<Loudness> {
        None
    }

    /// How the track is encoded, when the fetch learned it. The signal path shows it, and what
    /// the decoder finds in the stream when this says nothing.
    fn encoding(&self, _loaded: &Self::Loaded) -> Option<Encoding> {
        None
    }

    /// The bit rate of the stream in kilobits a second, for a fetch that learned it and leaves
    /// `encoding` to the decoder, which cannot tell it.
    fn kbps(&self, _loaded: &Self::Loaded) -> Option<u32> {
        None
    }

    /// Whether the server converted the file it holds before sending it. The default says
    /// nothing, which suits a service that streams its own encodes.
    fn converted(&self, _loaded: &Self::Loaded) -> Option<bool> {
        None
    }

    /// Whether a failed load means the listener has to sign in. The engine reports that as
    /// gated rather than as the track being unavailable.
    fn gated(&self, _error: &anyhow::Error) -> bool {
        false
    }

    /// Whether a failed load means the provider refuses the network the app connects from. The
    /// engine reports that as blocked, since every other track would fail the same way.
    fn blocked(&self, _error: &anyhow::Error) -> bool {
        false
    }

    /// Resolves once the whole track has arrived, or its fetch has ended some other way. The
    /// engine reports it so the next track can be fetched without taking bandwidth from this
    /// one. The default answers at once, which suits a track that is already on disk.
    async fn downloaded(&self, _loaded: &Self::Loaded) {}

    /// Opens a decoder placed at `at`. `None` means the track cannot be played, which the
    /// engine reports as unavailable.
    fn open(&self, id: &str, loaded: &Self::Loaded, at: Duration) -> Option<Decoded>;

    /// Opens a decoder as near `at` as the download allows and says where it really starts,
    /// which is where the engine reports the position from. The default is [`open`](Self::open)
    /// exactly at `at`. A provider that may have to start earlier than asked overrides this.
    fn open_near(
        &self,
        id: &str,
        loaded: &Self::Loaded,
        at: Duration,
    ) -> Option<(Decoded, Duration)> {
        self.open(id, loaded, at).map(|source| (source, at))
    }

    /// Whether a seek opens a second decoder at the target rather than moving the running one.
    ///
    /// A fragmented stream has no index for a decoder to jump around in: asking one to seek
    /// leaves it producing nothing, which looks exactly like a track that ended.
    fn reopen_to_seek(&self, _loaded: &Self::Loaded) -> bool {
        false
    }
}

/// Starts an engine for `fetch`. The pair it hands back is what a `PlaybackFactory` returns.
pub fn start<F: Fetch>(
    fetch: F,
    config: PlaybackConfig,
) -> (Box<dyn Player>, Box<dyn PlaybackEvents>) {
    let (commands, command_rx) = unbounded_channel();
    let (events, event_rx) = unbounded_channel();
    let spectrum = Spectrum::new();
    let engine_spectrum = spectrum.clone();
    let name = fetch.name();
    let speed_control = config.speed_control.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("{name}-playback"))
        .spawn(move || run(Arc::new(fetch), config, command_rx, events, engine_spectrum));
    if let Err(error) = spawned {
        log::error!("playback: cannot spawn the {name} engine thread: {error}");
    }
    (
        Box::new(Handle {
            commands,
            spectrum,
            speed_control,
        }),
        Box::new(Events(event_rx)),
    )
}

enum Command {
    Load {
        id: String,
        at: Option<Duration>,
        play: bool,
        seamless: bool,
    },
    Preload {
        id: String,
        segue: bool,
        current_duration: Option<Duration>,
        next_duration: Option<Duration>,
    },
    /// Take back the gapless join lined up behind the current track. A join the decoder has
    /// already crossed stays, and the load that follows replaces it.
    Unline,
    Play,
    Pause,
    Seek(Duration),
    Gain(f32),
    Transition(TransitionSettings),
}

/// What the audio thread is told to do. Everything that touches the network has happened by the
/// time one of these is sent.
enum Job<F: Fetch> {
    /// Decode this track from `at`, dropping whatever was playing.
    Play {
        id: String,
        loaded: F::Loaded,
        at: Duration,
        playing: bool,
    },
    /// Line this track up behind the current one, for a gapless join.
    Queue {
        id: String,
        loaded: F::Loaded,
    },
    /// Hold this track, already opened at its cue by the analysis worker, until the outgoing
    /// track reaches the cut.
    ArmTransition {
        id: String,
        loaded: F::Loaded,
        plan: TransitionPlan,
        source: Decoded,
        base: Duration,
    },
    /// Drop the track lined up behind the current one, so it ends with nothing after it.
    Unqueue,
    /// Drop whatever is decoding and hold the output silent. A load sends this before it waits
    /// on the fetch, so the track being replaced cannot be heard again whatever happens next.
    Stop,
    Resume,
    Pause,
    /// Move within the track being decoded. The bytes are already arriving, so this is local.
    Seek(Duration),
    Gain(f32),
    /// Wake the output if it stopped drawing sound that is already queued.
    Wake,
}

struct Handle {
    commands: UnboundedSender<Command>,
    spectrum: Spectrum,
    /// 与解码器共享的速度控制，改速度不重建管线
    speed_control: Arc<SpeedControl>,
}

impl Player for Handle {
    fn load(&self, track_id: &str, at: Duration, seamless: bool) -> Result<()> {
        self.commands
            .send(Command::Load {
                id: track_id.to_owned(),
                at: (!at.is_zero()).then_some(at),
                play: true,
                seamless,
            })
            .context("cannot reach the playback engine")
    }

    fn load_paused_at(&self, track_id: &str, at: Duration) -> Result<()> {
        self.commands
            .send(Command::Load {
                id: track_id.to_owned(),
                at: Some(at),
                play: false,
                seamless: false,
            })
            .context("cannot reach the playback engine")
    }

    fn preload(
        &self,
        track_id: &str,
        segue: bool,
        current_duration: Option<Duration>,
        next_duration: Option<Duration>,
    ) -> Result<()> {
        self.commands
            .send(Command::Preload {
                id: track_id.to_owned(),
                segue,
                current_duration,
                next_duration,
            })
            .context("cannot reach the playback engine")
    }

    fn unline(&self) {
        self.commands.send(Command::Unline).ok();
    }

    fn play(&self) {
        self.commands.send(Command::Play).ok();
    }

    fn pause(&self) {
        self.commands.send(Command::Pause).ok();
    }

    fn seek(&self, position: Duration) {
        self.commands.send(Command::Seek(position)).ok();
    }

    fn set_gain(&self, gain: f32) {
        self.commands.send(Command::Gain(gain)).ok();
    }

    fn set_transition(&self, settings: TransitionSettings) {
        self.commands
            .send(Command::Transition(settings.sanitized()))
            .ok();
    }

    fn set_speed(&self, speed: f32) {
        self.speed_control.request(speed);
    }

    fn spectrum(&self) -> Option<Spectrum> {
        Some(self.spectrum.clone())
    }
}

struct Events(UnboundedReceiver<PlaybackEvent>);

#[async_trait]
impl PlaybackEvents for Events {
    async fn next(&mut self) -> Option<PlaybackEvent> {
        self.0.recv().await
    }
}

/// Cancels a fetch or download watch when the engine stops waiting for it.
type AbortOnDrop = DropGuard<tokio::task::AbortHandle, fn(tokio::task::AbortHandle)>;

/// Owns the next track's load and cancels it when it is replaced or the engine ends.
struct Preload {
    id: String,
    request: u64,
    segue: bool,
    _task: AbortOnDrop,
}

impl Preload {
    /// Reuses a pending load of the same track and remembers a later request to queue it.
    /// The sequence must be shared by every preload in an engine.
    fn request(
        slot: &mut Option<Self>,
        sequence: &mut u64,
        id: String,
        segue: bool,
        start: impl FnOnce(u64) -> tokio::task::AbortHandle,
    ) {
        if let Some(pending) = slot.as_mut().filter(|pending| pending.id == id) {
            pending.segue |= segue;
            return;
        }
        *slot = None;
        *sequence += 1;
        *slot = Some(Self {
            id,
            request: *sequence,
            segue,
            _task: abort_on_drop(start(*sequence)),
        });
    }

    /// Accepts only the active request's completion, even if an older request used the same id.
    fn finish(slot: &mut Option<Self>, request: u64) -> Option<bool> {
        let pending = slot.take_if(|pending| pending.request == request)?;
        Some(pending.segue)
    }
}

/// Wraps a task's abort handle so the task is cancelled when the guard is dropped.
fn abort_on_drop(handle: tokio::task::AbortHandle) -> AbortOnDrop {
    DropGuard::new(handle, |handle| handle.abort())
}

/// What a transition's analysis decided, ready for the audio thread.
struct PreparedTransition {
    epoch: u64,
    from: String,
    to: String,
    plan: Option<TransitionPlan>,
    /// The incoming deck, opened by the worker at the plan's cue. A provider read can wait
    /// on the network, which the audio thread must never do.
    source: Option<(Decoded, Duration)>,
}

/// The windows the cue selection reads from each track, in seconds. A timed fade needs no
/// analysis, a silence-trimmed handoff only the edges, and a musical blend the openings and
/// endings where cues can be chosen.
const GAPLESS_HEAD_SECS: f64 = 6.0;
const GAPLESS_TAIL_SECS: f64 = 12.0;
const AUTOMIX_HEAD_SECS: f64 = 45.0;
const AUTOMIX_TAIL_SECS: f64 = 90.0;
/// The least audio an analysis window must yield to be worth deciding from.
const ANALYSIS_MIN_SECS: f64 = 2.0;

/// What the fetch of one track came back with, and whether anything still wants it.
struct Fetched<F: Fetch> {
    epoch: u64,
    id: String,
    preload: Option<u64>,
    result: Result<F::Loaded>,
}

/// What the audio thread did when a track ran out: which one ended, and which one, if any, it
/// went on to decode from the queue. It is sent once the last of the ended track has been
/// heard, since until then a seek still moves within that track. The engine follows this rather
/// than the queue it handed over, because a queued track can arrive after the end it was meant
/// for, or fail to open.
struct Joined {
    ended: String,
    next: Option<String>,
}

/// Moves `current` on to what the audio thread is decoding, as long as the track it reports
/// ending is still the engine's current one. A load since then has already moved on.
fn settle(current: &mut Option<String>, join: Joined) {
    if current.as_deref() == Some(join.ended.as_str()) {
        *current = join.next;
    }
}

/// Decodes one window of a track into an analysis, for cue selection. Runs off the engine
/// runtime, since reading a window can wait on the download behind it.
fn analysed_window<F: Fetch>(
    fetch: &F,
    id: &str,
    loaded: &F::Loaded,
    start: Duration,
    window: Duration,
    duration: Duration,
) -> Result<TrackAnalysis> {
    let (mut source, base) = fetch
        .open_near(id, loaded, start)
        .with_context(|| format!("cannot open {id} for analysis"))?;
    let rate = source.sample_rate().max(1);
    let channels = usize::from(source.channels()).max(1);
    let mut analyzer = TrackAnalyzer::new(
        rate,
        channels,
        duration.as_secs_f64(),
        base.as_secs_f64(),
    );
    let want = (window.as_secs_f64() * f64::from(rate)) as usize;
    let mut read = 0usize;
    let mut samples = Vec::new();
    while read < want {
        let asked = (CHUNK * channels).min(want.saturating_sub(read) * channels).max(channels);
        samples = source.read(asked, 1.0, std::mem::take(&mut samples));
        if samples.is_empty() {
            break;
        }
        read += samples.len() / channels;
        analyzer.push_interleaved(&samples);
    }
    if read < (ANALYSIS_MIN_SECS * f64::from(rate)) as usize {
        return Err(anyhow::anyhow!(
            "only {}s of {id} could be read for analysis",
            read as f64 / f64::from(rate)
        ));
    }
    Ok(analyzer.finish())
}

/// Analyses both sides of a segue and decides how to join them. Returns no plan when the mode
/// is off or the tracks are too short, which leaves the engine on its ordinary hand-off.
#[allow(clippy::too_many_arguments)]
fn prepared_transition<F: Fetch>(
    fetch: &F,
    from: &str,
    a_loaded: &F::Loaded,
    a_duration: Option<Duration>,
    to: &str,
    b_loaded: &F::Loaded,
    b_duration: Option<Duration>,
    settings: TransitionSettings,
    speed: f32,
) -> Option<TransitionPlan> {
    let settings = settings.sanitized();
    if settings.mode == TransitionMode::None {
        return None;
    }
    let a_duration = a_duration
        .or_else(|| fetch.length(a_loaded))
        .filter(|duration| !duration.is_zero());
    let b_duration = b_duration
        .or_else(|| fetch.length(b_loaded))
        .filter(|duration| !duration.is_zero());
    if settings.mode == TransitionMode::Fade {
        let a = TrackAnalysis {
            duration_secs: a_duration?.as_secs_f64(),
            ..TrackAnalysis::default()
        };
        let b = TrackAnalysis {
            duration_secs: b_duration.unwrap_or_default().as_secs_f64(),
            ..TrackAnalysis::default()
        };
        return decide_transition(&TransitionRequest {
            settings,
            trigger: TransitionTrigger::EndOfTrack,
            a: &a,
            b: &b,
            a_position_secs: 0.0,
        });
    }
    let a_duration = a_duration?;
    let b_duration = b_duration?;
    // The provider's decoder already applies the listener's speed, so a window read now runs
    // faster than the track. Cues from it would land at the wrong second; fall back to the
    // duration-only plan while a speed other than 1x is in force.
    if (speed - 1.0).abs() > 0.001 {
        let a = TrackAnalysis {
            duration_secs: a_duration.as_secs_f64(),
            ..TrackAnalysis::default()
        };
        let b = TrackAnalysis {
            duration_secs: b_duration.as_secs_f64(),
            ..TrackAnalysis::default()
        };
        return decide_transition(&TransitionRequest {
            settings,
            trigger: TransitionTrigger::EndOfTrack,
            a: &a,
            b: &b,
            a_position_secs: 0.0,
        });
    }
    let (head_window, tail_window) = match settings.mode {
        TransitionMode::Gapless => (GAPLESS_HEAD_SECS, GAPLESS_TAIL_SECS),
        TransitionMode::AutomixBasic | TransitionMode::AutomixPro => {
            (AUTOMIX_HEAD_SECS, AUTOMIX_TAIL_SECS)
        }
        TransitionMode::None | TransitionMode::Fade => unreachable!("handled above"),
    };
    let tail_start = a_duration.saturating_sub(Duration::from_secs_f64(tail_window));
    let a = analysed_window(
        fetch,
        from,
        a_loaded,
        tail_start,
        Duration::from_secs_f64(tail_window + 1.0),
        a_duration,
    )
    .unwrap_or_else(|error| {
        log::warn!("playback: no tail analysis for {from}: {error:#}");
        TrackAnalysis {
            duration_secs: a_duration.as_secs_f64(),
            ..TrackAnalysis::default()
        }
    });
    let b = analysed_window(
        fetch,
        to,
        b_loaded,
        Duration::ZERO,
        Duration::from_secs_f64(head_window),
        b_duration,
    )
    .unwrap_or_else(|error| {
        log::warn!("playback: no head analysis for {to}: {error:#}");
        TrackAnalysis {
            duration_secs: b_duration.as_secs_f64(),
            ..TrackAnalysis::default()
        }
    });
    let plan = decide_transition(&TransitionRequest {
        settings,
        trigger: TransitionTrigger::EndOfTrack,
        a: &a,
        b: &b,
        a_position_secs: 0.0,
    });
    if let Some(plan) = &plan {
        log::info!(
            "playback: transition {} → {} at {:.2}s, {:.2}s overlap, {:?}",
            from,
            to,
            plan.a_cut_secs,
            plan.overlap_secs,
            plan.template
        );
    }
    plan
}

fn run<F: Fetch>(
    fetch: Arc<F>,
    config: PlaybackConfig,
    commands: UnboundedReceiver<Command>,
    events: UnboundedSender<PlaybackEvent>,
    spectrum: Spectrum,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log::error!("playback: cannot build the engine runtime: {error}");
            return;
        }
    };
    runtime.block_on(engine_loop(fetch, config, commands, events, spectrum));
}

async fn engine_loop<F: Fetch>(
    fetch: Arc<F>,
    config: PlaybackConfig,
    mut commands: UnboundedReceiver<Command>,
    events: UnboundedSender<PlaybackEvent>,
    spectrum: Spectrum,
) {
    let (cue, mut written) = Cue::new();
    let (changed, mut gone) = unbounded_channel();
    let heard = Heard::default();
    let heard_audio = heard.clone();
    let chain = Chain {
        volume: Volume::new(config.gain),
        pitch: sound::pitch::PitchControl::global(),
        equalizer: config.equalizer.clone(),
        spectrum,
        meter: config.meter.clone(),
        analyzer: config.analyzer.clone(),
    };
    let (jobs, job_rx) = channel::<Job<F>>();
    let (joins, mut joined) = unbounded_channel::<Joined>();

    let audio_cue = cue.clone();
    let audio_events = events.clone();
    let speed_control = config.speed_control.clone();
    let audio_speed = speed_control.clone();
    let audio_fetch = fetch.clone();
    let interval = config.position_interval;
    let normalisation = config.normalisation;
    let spawned = std::thread::Builder::new()
        .name(format!("{}-audio", fetch.name()))
        .spawn(move || {
            sound::output::raise_decoder_priority();
            audio_loop(
                audio_fetch,
                job_rx,
                audio_cue,
                chain,
                changed,
                joins,
                audio_events,
                interval,
                normalisation,
                heard_audio,
                audio_speed,
            )
        });
    if let Err(error) = spawned {
        log::error!("playback: cannot spawn the audio thread: {error}");
        return;
    }

    // what the next admitted write means, held until the audio actually reaches the output
    let mut announcing: Option<PlaybackEvent> = None;
    let mut epoch = 0u64;
    let mut inflight: Option<AbortOnDrop> = None;
    let mut ahead: Option<(String, F::Loaded)> = None;
    let mut preloading: Option<Preload> = None;
    let mut preload_sequence = 0u64;
    // the track the audio thread is decoding, as far as the engine knows: set by a load, then
    // moved on by the audio thread's own word when a track runs out
    let mut current: Option<String> = None;
    // handed to the audio thread for a gapless join, so a later seamless load knows it started
    let mut segued: Option<String> = None;
    // A segue that arrived before the track it follows had even started decoding. Its `Queue`
    // has to wait for that track's `Play`, which clears whatever was queued behind the last
    // one, or the join is dropped before it can happen.
    let mut waiting: Option<(String, F::Loaded)> = None;
    // whether the listener wants sound. A play or pause during a fetch has to survive it, or
    // pressing play while a track loads would be forgotten by the time it arrives.
    let mut wanted = false;
    // where the track being fetched will open. A seek while it loads moves this rather than the
    // decoder, since the decoder for it does not exist yet.
    let mut hold = Duration::ZERO;
    let (fetched, mut arrivals) = unbounded_channel::<Fetched<F>>();
    // the wait on the current track's download, so the state hears when all of it is in
    let mut watching = None;
    let (downloads, mut downloaded) = unbounded_channel::<String>();
    // The loaded handle of the track being heard, so its tail can be analysed without opening
    // the provider again.
    let mut current_loaded: Option<F::Loaded> = None;
    // The durations the state knows for the two ends of the pending segue.
    let mut preload_context: Option<(Option<Duration>, Option<Duration>)> = None;
    // Whether the current preload is still wanted as a transition.
    let mut transition_requested = false;
    // The incoming track the audio thread has armed, and the loaded handle the engine takes
    // once its first sample is heard.
    let mut transition_next: Option<(String, F::Loaded)> = None;
    let mut transition_settings = config.transition.sanitized();
    let (prepared, mut preparations) = unbounded_channel::<PreparedTransition>();
    // The output can stop drawing queued sound without failing (a device that paused on an
    // underrun, say). The audio thread only writes while the queue has room, so nothing would
    // move the sound on until a manual play; this beat watches the queue the state can see.
    let mut beat = tokio::time::interval(Duration::from_secs(1));
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_played = 0u64;
    let mut stalling = 0u32;

    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break };
                match command {
                    Command::Load { id, at, play, seamless } => {
                        let joined = segued.as_deref() == Some(id.as_str());
                        // Only an engine that is still sounding can be carried on from. A
                        // silenced one holds a track paused where it stopped, and resuming it
                        // would play that track instead of this one.
                        if seamless
                            && wanted
                            && at.is_none()
                            && (current.as_deref() == Some(id.as_str())
                                || (joined && inflight.is_none()))
                        {
                            // already decoding, either still or through a gapless join
                            if joined {
                                current = segued.take();
                                watch_ahead(&fetch, &current, &ahead, &downloads, &mut watching);
                            }
                            jobs.send(Job::Resume).ok();
                            continue;
                        }
                        segued = None;
                        waiting = None;
                        transition_next = None;
                        transition_requested = false;
                        preload_context = None;
                        current_loaded = None;
                        epoch += 1;
                        preloading = None;
                        inflight = None;
                        cue.clear();
                        // The audio thread is still decoding the track this replaces. Clearing
                        // the queue only silences what is in it; without this the old decoder
                        // keeps running, and anything that arms the cue before the fetch lands
                        // puts it back on the output.
                        jobs.send(Job::Stop).ok();
                        watching = None;
                        current = Some(id.clone());
                        let position = at.unwrap_or_default();
                        hold = position;
                        wanted = play;
                        events.send(PlaybackEvent::Loading {
                            id: Some(id.clone()),
                            at: position,
                        }).ok();
                        announcing = Some(match play {
                            true => PlaybackEvent::Playing { id: Some(id.clone()), at: position },
                            false => PlaybackEvent::Paused { id: Some(id.clone()), at: position },
                        });

                        let held = ahead
                            .take_if(|(cached, _)| *cached == id)
                            .map(|(_, loaded)| loaded);
                        match held {
                            // Fetched already, so this starts on the next read.
                            Some(loaded) => {
                                announce_length(&events, &id, fetch.length(&loaded));
                                watching = Some(watch(&fetch, &id, &loaded, &downloads));
                                current_loaded = Some(loaded.clone());
                                jobs.send(Job::Play {
                                    id,
                                    loaded,
                                    at: position,
                                    playing: wanted,
                                }).ok();
                                announce_paused(&events, wanted, &mut announcing);
                                queue_segue(&jobs, &mut waiting);
                            }
                            None => {
                                ahead = None;
                                inflight = Some(abort_on_drop(spawn(&fetch, id, epoch, None, &fetched)));
                            }
                        }
                    }
                    Command::Preload {
                        id,
                        segue,
                        current_duration,
                        next_duration,
                    } => {
                        if current.is_none() || current.as_deref() == Some(id.as_str()) {
                            continue;
                        }
                        let stale = ahead
                            .as_ref()
                            .is_some_and(|(cached, _)| cached != &id)
                            || transition_next
                                .as_ref()
                                .is_some_and(|(armed, _)| armed != &id);
                        if stale {
                            ahead = None;
                            transition_next = None;
                            jobs.send(Job::Unqueue).ok();
                        }
                        preload_context = segue.then_some((current_duration, next_duration));
                        transition_requested =
                            segue && transition_settings.mode != TransitionMode::None;
                        let held = ahead
                            .as_ref()
                            .filter(|(cached, _)| *cached == id)
                            .map(|(_, loaded)| loaded.clone());
                        match held {
                            // Fetched already, as the next track is once the current one is
                            // all in.
                            Some(loaded) => {
                                preloading = None;
                                if !segue || segued.as_deref() == Some(id.as_str()) {
                                    continue;
                                }
                                if transition_requested
                                    && let (Some(from), Some(a_loaded)) =
                                        (current.clone(), current_loaded.clone())
                                {
                                    prepare(
                                        &fetch,
                                        epoch,
                                        from,
                                        a_loaded,
                                        current_duration,
                                        id,
                                        loaded,
                                        next_duration,
                                        transition_settings,
                                        speed_control.applied(),
                                        &prepared,
                                    );
                                    continue;
                                }
                                segued = Some(id.clone());
                                match inflight.is_some() {
                                    true => waiting = Some((id, loaded)),
                                    false => {
                                        jobs.send(Job::Queue { id, loaded }).ok();
                                    }
                                }
                            }
                            None => {
                                Preload::request(&mut preloading, &mut preload_sequence, id.clone(), segue, |request| {
                                    spawn(&fetch, id, epoch, Some(request), &fetched)
                                });
                            }
                        }
                    }
                    Command::Unline => {
                        segued = None;
                        waiting = None;
                        transition_next = None;
                        transition_requested = false;
                        preload_context = None;
                        if let Some(pending) = preloading.as_mut() {
                            pending.segue = false;
                        }
                        jobs.send(Job::Unqueue).ok();
                    }
                    Command::Play => {
                        wanted = true;
                        announcing = announcing.map(playing_now);
                        jobs.send(Job::Resume).ok();
                    }
                    Command::Pause => {
                        wanted = false;
                        announcing = announcing.map(paused_now);
                        jobs.send(Job::Pause).ok();
                    }
                    Command::Seek(position) => {
                        let Some(id) = current.clone() else { continue };
                        // Nothing is decoding this track while its fetch is out, so there is
                        // nothing to move: what a seek changes is where it will open. Sending
                        // the audio thread a seek here would land on the track this load
                        // replaced, which is the one that still holds a decoder.
                        if inflight.is_some() {
                            hold = position;
                            announcing = announcing.map(|event| moved(event, position));
                            continue;
                        }
                        cue.clear();
                        announcing = Some(PlaybackEvent::Seeked {
                            id: Some(id),
                            at: position,
                        });
                        jobs.send(Job::Seek(position)).ok();
                    }
                    Command::Gain(level) => {
                        jobs.send(Job::Gain(level)).ok();
                    }
                    Command::Transition(settings) => {
                        if transition_settings == settings {
                            continue;
                        }
                        transition_settings = settings;
                        segued = None;
                        waiting = None;
                        preloading = None;
                        transition_next = None;
                        transition_requested = false;
                        preload_context = None;
                        jobs.send(Job::Unqueue).ok();
                    }
                }
            }
            arrival = arrivals.recv() => {
                let Some(Fetched { epoch: at, id, preload, result }) = arrival else { break };
                if at != epoch {
                    continue;
                }
                let current_load = preload.is_none() && inflight.is_some() && current.as_deref() == Some(id.as_str());
                if current_load {
                    drop(inflight.take().map(DropGuard::dismiss));
                }
                let segue = match current_load {
                    true => false,
                    false => {
                        let Some(requested_segue) = preload.and_then(|request| Preload::finish(&mut preloading, request)) else {
                            continue;
                        };
                        requested_segue
                    }
                };
                let loaded = match result {
                    Ok(loaded) => loaded,
                    Err(error) => {
                        log::warn!("playback: cannot load {id}: {error:#}");
                        if current_load {
                            announcing = None;
                            let refusal = match (fetch.gated(&error), fetch.blocked(&error)) {
                                (true, _) => PlaybackEvent::Gated,
                                (false, true) => PlaybackEvent::Blocked,
                                (false, false) => PlaybackEvent::Unavailable {
                                    id: Some(id),
                                    timed_out: music::trouble::timed_out(&format!("{error:#}")),
                                },
                            };
                            events.send(refusal).ok();
                        }
                        continue;
                    }
                };
                if current_load {
                    announce_length(&events, &id, fetch.length(&loaded));
                    watching = Some(watch(&fetch, &id, &loaded, &downloads));
                    current_loaded = Some(loaded.clone());
                    jobs.send(Job::Play {
                        id,
                        loaded,
                        at: hold,
                        playing: wanted,
                    }).ok();
                    announce_paused(&events, wanted, &mut announcing);
                    queue_segue(&jobs, &mut waiting);
                    continue;
                }
                if segue {
                    if transition_requested
                        && let (Some(from), Some(a_loaded)) =
                            (current.clone(), current_loaded.clone())
                    {
                        let (current_duration, next_duration) =
                            preload_context.unwrap_or((None, None));
                        prepare(
                            &fetch,
                            epoch,
                            from,
                            a_loaded,
                            current_duration,
                            id.clone(),
                            loaded.clone(),
                            next_duration,
                            transition_settings,
                            speed_control.applied(),
                            &prepared,
                        );
                    } else {
                        segued = Some(id.clone());
                        let held = (id.clone(), loaded.clone());
                        match inflight.is_some() {
                            // The track this follows has not started decoding yet, and its
                            // `Play` will clear the queue. Hold the join back until then.
                            true => waiting = Some(held),
                            false => {
                                let (id, loaded) = held;
                                jobs.send(Job::Queue { id, loaded }).ok();
                            }
                        }
                    }
                }
                ahead = Some((id, loaded));
            }
            prepared_transition = preparations.recv() => {
                let Some(PreparedTransition {
                    epoch: at,
                    from,
                    to,
                    plan,
                    source,
                }) = prepared_transition
                else {
                    break;
                };
                if at != epoch
                    || !transition_requested
                    || current.as_deref() != Some(from.as_str())
                {
                    continue;
                }
                let Some((id, loaded)) = ahead
                    .as_ref()
                    .filter(|(id, _)| id == &to)
                    .map(|(id, loaded)| (id.clone(), loaded.clone()))
                else {
                    continue;
                };
                transition_requested = false;
                preload_context = None;
                match plan {
                    Some(plan) if source.is_some() => {
                        let (source, base) = source.unwrap_or_else(|| unreachable!());
                        log::info!(
                            "playback: armed the transition to {id} at {:.2}s",
                            plan.a_cut_secs
                        );
                        transition_next = Some((id.clone(), loaded.clone()));
                        jobs.send(Job::ArmTransition {
                            id,
                            loaded,
                            plan,
                            source,
                            base,
                        })
                        .ok();
                    }
                    plan => {
                        if plan.is_some() {
                            log::warn!(
                                "playback: cannot open {id} for its transition; joining at the end"
                            );
                        }
                        segued = Some(id.clone());
                        let held = (id, loaded);
                        match inflight.is_some() {
                            true => waiting = Some(held),
                            false => {
                                let (id, loaded) = held;
                                jobs.send(Job::Queue { id, loaded }).ok();
                            }
                        }
                    }
                }
            }
            _ = beat.tick(), if wanted => {
                let played = cue.played();
                let queued = cue.queued();
                if current.is_some() && played == last_played && !queued.is_zero() {
                    stalling += 1;
                    if stalling >= 2 {
                        // Ask again every couple of seconds, but only say so once the wait is
                        // long enough to matter, so a stuck device cannot bury the log.
                        if stalling == 2 || stalling % 10 == 0 {
                            log::warn!(
                                "playback: the output has drawn no sound for {stalling}s with {queued:?} queued; waking it"
                            );
                        }
                        jobs.send(Job::Wake).ok();
                    }
                } else {
                    stalling = 0;
                }
                last_played = played;
            }
            heard = written.recv() => {
                if heard.is_none() {
                    break;
                }
                if let Some(event) = announcing.take() {
                    events.send(event).ok();
                }
            }
            join = joined.recv() => {
                // The audio thread has ended. One that lost its output tells `gone` before it
                // returns, but `select!` picks among ready branches at random and can see the
                // closed `joined` first. Without reading `gone` here the engine would end
                // without telling the state to rebuild it, and playback would stay silent.
                let Some(join) = join else {
                    if gone.try_recv().is_ok() {
                        events.send(PlaybackEvent::OutputChanged { heard: heard.position(&cue, speed_control.applied()) }).ok();
                        return;
                    }
                    break;
                };
                let before = current.clone();
                let next = join.next.clone();
                // A join heard while a load is fetching comes from the decoder that load stopped.
                if inflight.is_none() {
                    // A segue that reached the audio thread after the end was heard never
                    // joined, so a seamless load of it has to start it rather than resume.
                    if current.as_deref() == Some(join.ended.as_str())
                        && join.next.as_deref() != segued.as_deref()
                    {
                        segued = None;
                    }
                    settle(&mut current, join);
                }
                if current != before {
                    if let Some(id) = next {
                        current_loaded = match transition_next
                            .as_ref()
                            .is_some_and(|(armed, _)| armed == &id)
                        {
                            true => transition_next.take().map(|(_, loaded)| loaded),
                            false => ahead
                                .take_if(|(known, _)| known == &id)
                                .map(|(_, loaded)| loaded),
                        };
                        transition_requested = false;
                    }
                    watch_ahead(&fetch, &current, &ahead, &downloads, &mut watching);
                }
            }
            done = downloaded.recv() => {
                let Some(id) = done else { break };
                if current.as_deref() == Some(id.as_str()) {
                    events.send(PlaybackEvent::Downloaded { id: Some(id) }).ok();
                }
            }
            lost = gone.recv() => {
                if lost.is_some() {
                    events.send(PlaybackEvent::OutputChanged { heard: heard.position(&cue, speed_control.applied()) }).ok();
                }
                return;
            }
        }
    }
}

/// The same announcement, but as a start. A play pressed while the track is still loading has
/// to change what its first audio will be reported as.
fn playing_now(event: PlaybackEvent) -> PlaybackEvent {
    match event {
        PlaybackEvent::Paused { id, at } => PlaybackEvent::Playing { id, at },
        held => held,
    }
}

fn paused_now(event: PlaybackEvent) -> PlaybackEvent {
    match event {
        PlaybackEvent::Playing { id, at } => PlaybackEvent::Paused { id, at },
        held => held,
    }
}

/// The same announcement, at another position. A seek before the track has started decoding
/// moves where it will open, and must leave a paused start paused.
fn moved(event: PlaybackEvent, to: Duration) -> PlaybackEvent {
    match event {
        PlaybackEvent::Playing { id, .. } => PlaybackEvent::Playing { id, at: to },
        PlaybackEvent::Paused { id, .. } => PlaybackEvent::Paused { id, at: to },
        PlaybackEvent::Seeked { id, .. } => PlaybackEvent::Seeked { id, at: to },
        held => held,
    }
}

/// Sends a paused load's announcement as soon as the decoder has the track. The audio thread
/// writes nothing while paused, so waiting for the first write would leave the app in `Loading`
/// until play is pressed.
fn announce_paused(
    events: &UnboundedSender<PlaybackEvent>,
    wanted: bool,
    announcing: &mut Option<PlaybackEvent>,
) {
    if wanted {
        return;
    }
    if let Some(event) = announcing.take() {
        events.send(event).ok();
    }
}

fn announce_length(events: &UnboundedSender<PlaybackEvent>, id: &str, duration: Option<Duration>) {
    if let Some(duration) = duration {
        events
            .send(PlaybackEvent::Length {
                id: Some(id.to_owned()),
                duration,
            })
            .ok();
    }
}

/// Waits on the download of `id` and reports it on `downloads` once all of it is in. The handle
/// is aborted when the track stops being current, so a skipped track is not held open.
fn watch<F: Fetch>(
    fetch: &Arc<F>,
    id: &str,
    loaded: &F::Loaded,
    downloads: &UnboundedSender<String>,
) -> AbortOnDrop {
    let (fetch, id, loaded, downloads) = (
        fetch.clone(),
        id.to_owned(),
        loaded.clone(),
        downloads.clone(),
    );
    let task = tokio::spawn(async move {
        fetch.downloaded(&loaded).await;
        downloads.send(id).ok();
    });
    abort_on_drop(task.abort_handle())
}

/// Moves the download watch onto `current` after a gapless join, when its fetch is still held
/// in `ahead`. A track that is not there goes unwatched, and the state falls back to
/// preloading near the end.
fn watch_ahead<F: Fetch>(
    fetch: &Arc<F>,
    current: &Option<String>,
    ahead: &Option<(String, F::Loaded)>,
    downloads: &UnboundedSender<String>,
    watching: &mut Option<AbortOnDrop>,
) {
    drop(watching.take());
    *watching = ahead
        .as_ref()
        .filter(|(id, _)| Some(id) == current.as_ref())
        .map(|(id, loaded)| watch(fetch, id, loaded, downloads));
}

/// Hands the audio thread a join that was waiting for the track it follows to start.
fn queue_segue<F: Fetch>(
    jobs: &std::sync::mpsc::Sender<Job<F>>,
    waiting: &mut Option<(String, F::Loaded)>,
) {
    if let Some((id, loaded)) = waiting.take() {
        jobs.send(Job::Queue { id, loaded }).ok();
    }
}

/// Runs a cancellable provider load and tags its completion with its epoch and preload request.
fn spawn<F: Fetch>(
    fetch: &Arc<F>,
    id: String,
    epoch: u64,
    preload: Option<u64>,
    fetched: &UnboundedSender<Fetched<F>>,
) -> tokio::task::AbortHandle {
    let fetch = fetch.clone();
    let fetched = fetched.clone();
    tokio::spawn(async move {
        let result = fetch.load(&id).await;
        fetched
            .send(Fetched {
                epoch,
                id,
                preload,
                result,
            })
            .ok();
    })
    .abort_handle()
}

/// Analyses both sides of a segue off the engine's own task, so fetching and commands keep
/// moving while a tail or an opening is read.
#[allow(clippy::too_many_arguments)]
fn prepare<F: Fetch>(
    fetch: &Arc<F>,
    epoch: u64,
    from: String,
    a_loaded: F::Loaded,
    a_duration: Option<Duration>,
    to: String,
    b_loaded: F::Loaded,
    b_duration: Option<Duration>,
    settings: TransitionSettings,
    speed: f32,
    prepared: &UnboundedSender<PreparedTransition>,
) {
    let fetch = fetch.clone();
    let prepared = prepared.clone();
    let answer = (from.clone(), to.clone());
    tokio::spawn(async move {
        let (plan, source) = tokio::task::spawn_blocking(move || {
            let plan = prepared_transition(
                fetch.as_ref(),
                &from,
                &a_loaded,
                a_duration,
                &to,
                &b_loaded,
                b_duration,
                settings,
                speed,
            );
            // Open the incoming deck here, on the worker, where a ranged read may wait on the
            // network; the audio thread only receives a source that is already open.
            let source = plan.as_ref().and_then(|plan| {
                let at = Duration::from_secs_f64(plan.b_start_secs.max(0.0));
                fetch.open_near(&to, &b_loaded, at)
            });
            (plan, source)
        })
        .await
        .unwrap_or_else(|error| {
            log::warn!("playback: transition analysis ended: {error}");
            (None, None)
        });
        prepared
            .send(PreparedTransition {
                epoch,
                from: answer.0,
                to: answer.1,
                plan,
                source,
            })
            .ok();
    });
}

/// The track the audio thread is decoding, and where its samples land in real time.
struct Playing<F: Fetch> {
    /// The track's id, as the provider knows it and the engine's events report it.
    id: String,

    /// Kept so a seek can open a second decoder over the same download.
    loaded: F::Loaded,

    /// The decoder, brought to the output's rate and two channels. A transition hands this same
    /// deck to the mixer, so handing it back needs no seek or format change.
    deck: Deck,

    /// Where in the track decoding started: the open, or the last seek.
    base: Duration,

    /// Samples queued before this track's first one. On a gapless join the one before it is
    /// still being heard, so its own position only starts once the count passes this. The end
    /// of that one may still be in the resampler then, so this counts what it will add too.
    offset: u64,

    /// Frames this deck has produced since it opened, at the output's rate. A transition
    /// compares this with its cut point without waiting for the sound to be heard.
    decoded_frames: u64,
}

impl<F: Fetch> Playing<F> {
    /// Opens a decoder for one track and reports what it decodes to as a `Signal` event, or
    /// returns `None` when it cannot be played.
    #[allow(clippy::too_many_arguments)]
    fn open(
        fetch: &F,
        id: &str,
        loaded: F::Loaded,
        at: Duration,
        offset: u64,
        out_rate: u32,
        normalise: bool,
        events: &UnboundedSender<PlaybackEvent>,
    ) -> Option<Self> {
        let (source, base) = fetch.open_near(id, &loaded, at)?;
        Some(Self::from_decoded(
            fetch, id, loaded, source, base, offset, out_rate, normalise, events,
        ))
    }

    /// The same deck over a source another thread already opened.
    #[allow(clippy::too_many_arguments)]
    fn from_decoded(
        fetch: &F,
        id: &str,
        loaded: F::Loaded,
        source: Decoded,
        base: Duration,
        offset: u64,
        out_rate: u32,
        normalise: bool,
        events: &UnboundedSender<PlaybackEvent>,
    ) -> Self {
        let gain = normalisation(normalise, fetch.loudness(&loaded));
        let codec = source.codec();
        let (channels, rate) = (source.channels(), source.sample_rate());
        let track = TrackSignal {
            encoding: fetch.encoding(&loaded).or_else(|| {
                let kbps = fetch.kbps(&loaded).unwrap_or(0);
                Some(encoding(codec?, rate, kbps))
            }),
            converted: fetch.converted(&loaded),
            rate,
            channels,
            normalisation: match normalise {
                true => Normalisation::Gain(20. * gain.log10()),
                false => Normalisation::Off,
            },
        };
        events
            .send(PlaybackEvent::Signal {
                id: id.to_owned(),
                track,
            })
            .ok();
        Self {
            id: id.to_owned(),
            loaded,
            deck: Deck::new(source, gain, out_rate),
            base,
            offset,
            decoded_frames: 0,
        }
    }

    /// How far into the track the deck has read, in track time. `speed` is how many track
    /// seconds one output second carries.
    fn position(&self, rate: u32, speed: f32) -> Duration {
        let seconds = self.decoded_frames as f64 / f64::from(rate.max(1))
            * f64::from(speed.max(0.01));
        self.base + Duration::from_secs_f64(seconds)
    }

    /// Where this track's sound is read from, given `rate`, the device's, which is what the queue
    /// counts samples at.
    fn source_rate(&self) -> u32 {
        self.deck.source_rate()
    }

    fn mark(&self, rate: u32) -> Mark {
        Mark {
            id: self.id.clone(),
            channels: CHANNELS as u16,
            rate,
            base: self.base,
            offset: self.offset,
        }
    }

    /// How many samples `frames` frames of this track hold, across every channel.
    fn samples(&self, frames: usize) -> usize {
        frames * CHANNELS
    }

    /// Pulls up to `frames` frames out of the deck into `samples`, which starts empty.
    /// `None` means the track ended.
    fn take(&mut self, frames: usize, mut samples: Vec<f32>) -> Option<Vec<f32>> {
        let filled = self.fill(frames, &mut samples);
        (filled > 0).then_some(samples)
    }

    /// Fills `samples` with up to `frames` frames from the deck and says how many it wrote.
    fn fill(&mut self, frames: usize, samples: &mut Vec<f32>) -> usize {
        let filled = self.deck.fill(frames, samples);
        self.decoded_frames += filled as u64;
        filled
    }
}

/// What a decoder found a stream at `rate` to be encoded as, with `kbps` for a lossy one.
fn encoding(codec: Codec, rate: u32, kbps: u32) -> Encoding {
    match codec {
        Codec::Flac { depth } => Encoding::Flac { depth, rate },
        Codec::Alac { depth } => Encoding::Alac { depth },
        Codec::Pcm { depth } => Encoding::Pcm { depth },
        Codec::Aac => Encoding::Aac { kbps },
        Codec::Vorbis => Encoding::Vorbis { kbps },
        Codec::Mp3 => Encoding::Mp3 { kbps },
        Codec::Opus => Encoding::Opus { kbps },
    }
}

/// The track being heard, which is not always the one being decoded: at the end of a track the
/// decoder has moved on, or stopped, while the queue still holds the last seconds of it.
#[derive(Clone)]
struct Mark {
    id: String,
    channels: u16,
    rate: u32,
    base: Duration,
    offset: u64,
}

impl Mark {
    /// Where the sound is: what the output has drawn from this track, from where it started.
    /// Where the sound is: what the output has drawn from this track, from where it started.
    /// `tempo` is how many seconds of the track one output second carries, so a changed speed
    /// keeps the position on the voice the listener hears rather than on wall time.
    fn at(&self, cue: &Cue, tempo: f32) -> Duration {
        let mine = cue.played().saturating_sub(self.offset);
        let frames = mine / u64::from(self.channels).max(1);
        let heard = frames as f64 / f64::from(self.rate).max(1.0);
        self.base + Duration::from_secs_f64(heard * f64::from(tempo).max(0.01))
    }
}

/// The mark of the track being heard, shared between the audio thread, which moves it, and the
/// engine loop, which reads it when the output is lost to say where playback stood.
#[derive(Clone, Default)]
struct Heard(Arc<Mutex<Option<Mark>>>);

impl Heard {
    fn set(&self, mark: Option<Mark>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = mark;
    }

    fn get(&self) -> Option<Mark> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The track being heard and how far into it, from what the output has drawn.
    fn position(&self, cue: &Cue, tempo: f32) -> Option<(String, Duration)> {
        let mark = self.get()?;
        Some((mark.id.clone(), mark.at(cue, tempo)))
    }
}

/// A track whose last sample is queued but not yet heard. The events for the join wait for it,
/// so one track's end and the next one's start land together, on the sample. The ended track's
/// download is kept so a seek before then can reopen it.
struct Join<F: Fetch> {
    ended: String,
    loaded: F::Loaded,
    next: Option<(String, Option<Duration>)>,
    at: u64,
}

/// The next track, opened at its cue and waiting for the outgoing deck to reach the cut.
struct ArmedTransition<F: Fetch> {
    plan: TransitionPlan,
    next: String,
    source: Playing<F>,
    /// The last seconds of the outgoing deck before the cut, for the tempo stretcher to settle
    /// on when the overlap begins.
    preroll: VecDeque<f32>,
}

/// One overlap being mixed. Both decks are at the output's format already; the mixer owns the
/// effect chains and the sample-accurate envelopes between them.
struct RunningTransition<F: Fetch> {
    a: Option<Playing<F>>,
    b: Playing<F>,
    mixer: TransitionMixer,
    a_buffer: Vec<f32>,
    b_buffer: Vec<f32>,
    a_ended: bool,
    b_ended: bool,
    /// Output frames of A left to feed, before the cut at its end.
    a_left: u64,
}

/// What the state must hear once the first mixed sample reaches the output, which is later
/// than the write that queued it.
struct TransitionAnnounce {
    from: String,
    to: String,
    at: Duration,
    overlap: Duration,
    boundary: u64,
    mark: Mark,
}

impl<F: Fetch> RunningTransition<F> {
    /// Feeds both decks and writes whatever the mixer is ready to give. Returns whether the
    /// overlap has finished after that write.
    fn step(&mut self, paced: &mut Paced, written: &mut u64) -> Result<bool, Gone> {
        if paced.full() {
            return Ok(false);
        }
        let feed = 8_192usize;
        if !self.a_ended {
            if self.a_left == 0 {
                self.a_ended = true;
                self.a = None;
                self.mixer.push_a(DeckInput::End);
            } else if self.mixer.a_queued_frames() < feed {
                let want = (feed - self.mixer.a_queued_frames())
                    .min(self.a_left as usize);
                if let Some(a) = &mut self.a {
                    let filled = a.fill(want, &mut self.a_buffer);
                    if filled > 0 {
                        self.a_left = self.a_left.saturating_sub(filled as u64);
                        self.mixer.push_a(DeckInput::Samples(&self.a_buffer));
                        if self.a_left == 0 {
                            self.a_ended = true;
                            self.a = None;
                            self.mixer.push_a(DeckInput::End);
                        }
                    } else {
                        self.a_ended = true;
                        self.a = None;
                        self.mixer.push_a(DeckInput::End);
                    }
                }
            }
        }
        if !self.b_ended && self.mixer.b_queued_frames() < feed {
            let want = feed - self.mixer.b_queued_frames();
            if self.b.fill(want, &mut self.b_buffer) > 0 {
                self.mixer.push_b(DeckInput::Samples(&self.b_buffer));
            } else {
                self.b_ended = true;
                self.mixer.push_b(DeckInput::End);
            }
        }
        let mixed = self.mixer.render(CHUNK);
        if !mixed.samples.is_empty() {
            let samples = mixed.samples;
            *written += paced.write_device(samples)? as u64;
        }
        Ok(self.mixer.is_finished())
    }
}

/// Moves a cue that has already passed to `now`, keeping the end it was aiming for. A late
/// analysis can otherwise start the overlap after the outgoing track has already ended.
fn rebase(plan: &mut TransitionPlan, now: f64) {
    if now <= plan.a_cut_secs {
        return;
    }
    let end = plan.a_end_secs.max(now);
    plan.a_cut_secs = now;
    plan.a_end_secs = end;
    if plan.overlap_secs <= 0.0 {
        return;
    }
    let span = end - now;
    plan.overlap_secs = match plan.a_tempo_ratio > 0.0 && (plan.a_tempo_ratio - 1.0).abs() > 1e-6
    {
        true => span / plan.a_tempo_ratio,
        false => span,
    }
    .min(plan.overlap_secs)
    .max(0.0);
    if plan.overlap_secs <= 0.02 {
        plan.overlap_secs = 0.0;
    }
}

/// Decodes and writes until told otherwise. Every wait here is on the queue draining or on a
/// command, never on the network: the bytes are already arriving in the background.
#[allow(clippy::too_many_arguments)]
fn audio_loop<F: Fetch>(
    fetch: Arc<F>,
    jobs: Receiver<Job<F>>,
    cue: Cue,
    chain: Chain,
    changed: UnboundedSender<()>,
    joins: UnboundedSender<Joined>,
    events: UnboundedSender<PlaybackEvent>,
    interval: Duration,
    normalise: bool,
    heard: Heard,
    speed_control: Arc<SpeedControl>,
) {
    let mut paced = match Paced::open(cue.clone(), chain, changed.clone()) {
        Ok(paced) => paced,
        Err(error) => {
            // Nothing can be decoded without an output, so the thread only holds its channels
            // until the engine is dropped. Returning would close `joins` and end the engine, and
            // the watch below ends with the engine before its first try, so playback would stay
            // silent. A device that would not open once usually opens on the watch's next try.
            log::error!("playback: cannot open audio output: {error:#}");
            watch_for_output(changed);
            while jobs.recv().is_ok() {}
            return;
        }
    };

    let mut current: Option<Playing<F>> = None;
    let mut written = 0u64;
    let mut joining: Option<Join<F>> = None;
    let mut queued: Option<(String, F::Loaded)> = None;
    let mut armed: Option<ArmedTransition<F>> = None;
    let mut running: Option<RunningTransition<F>> = None;
    let mut announce: Option<TransitionAnnounce> = None;
    let mut playing = false;
    let mut reported_at = Instant::now();
    // The position and how many reports in a row have repeated it, for the stall warning.
    let mut last_reported = Duration::ZERO;
    let mut still_reports = 0u32;
    let mut stall_reported = false;
    // The job found behind a run of seeks, which goes next.
    let mut stashed: Option<Job<F>> = None;

    loop {
        // anything but decoding means waiting for work rather than spinning: no
        // track, a paused one, or a full queue. A restored track sits paused
        // with an empty queue, which the old condition mistook for decoding.
        let idle = (current.is_none() && running.is_none()) || !playing || paced.full();
        let job = match (stashed.take(), idle) {
            (Some(job), _) => Some(job),
            (None, false) => match jobs.try_recv() {
                Ok(job) => Some(job),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            },
            (None, true) => {
                let report_in = interval.saturating_sub(reported_at.elapsed());
                let waited = match idle_wait(playing, joining.is_some(), paced.rate(), report_in) {
                    Some(timeout) => jobs.recv_timeout(timeout),
                    None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match waited {
                    Ok(job) => Some(job),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        };
        let job = job.map(|job| match job {
            Job::Seek(position) => Job::Seek(latest_seek(&jobs, position, &mut stashed)),
            other => other,
        });

        // A join whose boundary lands past what the output can still play would hold the
        // track's end for good. Once the queue is empty whatever was queued has been heard,
        // so the join lands there instead of waiting for a sample that will never come.
        if let Some(join) = joining.as_mut()
            && cue.played() < join.at
            && cue.queued().is_zero()
        {
            log::warn!(
                "playback: the join to {:?} was past its queued audio; landing it now",
                join.next.as_ref().map(|(id, _)| id)
            );
            join.at = cue.played();
        }
        if let Some(join) = &joining
            && cue.played() >= join.at
        {
            let Join { ended, next, .. } = joining.take().unwrap_or_else(|| unreachable!());
            joins
                .send(Joined {
                    ended: ended.clone(),
                    next: next.as_ref().map(|(id, _)| id.clone()),
                })
                .ok();
            events.send(PlaybackEvent::Ended { id: Some(ended) }).ok();
            heard.set(current.as_ref().map(|held| held.mark(paced.rate())));
            match next {
                Some((id, duration)) => {
                    if let Some(following) = &current {
                        paced.follow_rate(following.source_rate());
                    }
                    announce_length(&events, &id, duration);
                    events
                        .send(PlaybackEvent::Playing {
                            id: Some(id),
                            at: Duration::ZERO,
                        })
                        .ok();
                }
                None => playing = false,
            }
        }

        // reported from the sound, so it keeps moving while the last seconds play out
        if playing
            && reported_at.elapsed() >= interval
            && !cue.cleared()
            && let Some(mark) = heard.get()
        {
            reported_at = Instant::now();
            let at = mark.at(&cue, speed_control.applied());
            if at == last_reported {
                still_reports += 1;
            } else {
                last_reported = at;
                still_reports = 0;
                stall_reported = false;
            }
            if still_reports == 3 && !stall_reported {
                stall_reported = true;
                let queued = cue.queued();
                log::warn!(
                    "playback: the position has sat at {at:?} for {still_reports} reports; played={}, queued={queued:?}, written={written}, playing={playing}, idle={idle}, full={}, cleared={}, current={}, armed={}, running={}, announce={}",
                    cue.played(),
                    paced.full(),
                    cue.cleared(),
                    current.is_some(),
                    armed.is_some(),
                    running.is_some(),
                    announce.is_some(),
                );
            }
            events
                .send(PlaybackEvent::Position {
                    id: Some(mark.id.clone()),
                    at,
                })
                .ok();
        }

        if let Some(job) = job {
            match job {
                Job::Play {
                    id,
                    loaded,
                    at,
                    playing: start,
                } => {
                    log::info!("playback: playing {id} at {at:?} (playing={start}, {written} samples queued)");
                    queued = None;
                    joining = None;
                    armed = None;
                    running = None;
                    announce = None;
                    written = 0;
                    current = Playing::open(
                        fetch.as_ref(),
                        &id,
                        loaded,
                        at,
                        0,
                        paced.rate(),
                        normalise,
                        &events,
                    );
                    heard.set(current.as_ref().map(|held| held.mark(paced.rate())));
                    if let Some(held) = &current {
                        paced.follow_rate(held.source_rate());
                    }
                    playing = start && current.is_some();
                    match playing {
                        true if paced.play().is_err() => return,
                        true => {}
                        false => paced.pause(),
                    }
                    match current.is_some() {
                        // the next write is the new track, so it is the one worth reporting
                        true => cue.arm(),
                        false => {
                            events
                                .send(PlaybackEvent::Unavailable {
                                    id: Some(id),
                                    timed_out: false,
                                })
                                .ok();
                        }
                    }
                }
                // The decoder already crossed onto this track, which an unline that came too
                // late to stop the join can line up a second time.
                Job::Queue { id, .. } if current.as_ref().is_some_and(|held| held.id == id) => {}
                // The decoder ran out with nothing behind it while the end is still queued, as
                // after a seek into the last seconds. The track lined up late still follows it
                // on the sample, since the join has not been heard yet.
                Job::Queue { id, loaded }
                    if joining
                        .as_ref()
                        .is_some_and(|join| current.is_none() && join.next.is_none()) =>
                {
                    let duration = fetch.length(&loaded);
                    current = Playing::open(
                        fetch.as_ref(),
                        &id,
                        loaded,
                        Duration::ZERO,
                        written,
                        paced.rate(),
                        normalise,
                        &events,
                    );
                    if current.is_some()
                        && let Some(join) = joining.as_mut()
                    {
                        join.next = Some((id, duration));
                    }
                }
                Job::Queue { id, loaded } => queued = Some((id, loaded)),
                // A transition decided too late for its cue follows the same rule: the track
                // starts from its beginning behind the end already queued.
                Job::ArmTransition {
                    id,
                    loaded,
                    source,
                    base,
                    ..
                } if joining
                    .as_ref()
                    .is_some_and(|join| current.is_none() && join.next.is_none()) =>
                {
                    let duration = fetch.length(&loaded);
                    current = Some(Playing::from_decoded(
                        fetch.as_ref(),
                        &id,
                        loaded,
                        source,
                        base,
                        written,
                        paced.rate(),
                        normalise,
                        &events,
                    ));
                    if let Some(join) = joining.as_mut() {
                        join.next = Some((id, duration));
                    }
                }
                Job::ArmTransition {
                    id,
                    loaded,
                    plan,
                    source,
                    base,
                } => {
                    if current.as_ref().is_some_and(|held| held.id == id) {
                        continue;
                    }
                    let source = Playing::from_decoded(
                        fetch.as_ref(),
                        &id,
                        loaded,
                        source,
                        base,
                        0,
                        paced.rate(),
                        normalise,
                        &events,
                    );
                    log::info!("playback: armed the transition to {id}");
                    armed = Some(ArmedTransition {
                        plan,
                        next: id,
                        source,
                        preroll: VecDeque::new(),
                    });
                }
                Job::Unqueue => {
                    queued = None;
                    armed = None;
                }
                Job::Stop => {
                    current = None;
                    queued = None;
                    joining = None;
                    armed = None;
                    running = None;
                    announce = None;
                    heard.set(None);
                    written = 0;
                    playing = false;
                    paced.pause();
                }
                Job::Resume => {
                    playing = current.is_some() || running.is_some();
                    if playing && paced.play().is_err() {
                        return;
                    }
                    if let Some(mark) = heard.get() {
                        events
                            .send(PlaybackEvent::Playing {
                                id: Some(mark.id.clone()),
                                at: mark.at(&cue, speed_control.applied()),
                            })
                            .ok();
                    }
                }
                Job::Pause => {
                    playing = false;
                    paced.pause();
                    if let Some(mark) = heard.get() {
                        events
                            .send(PlaybackEvent::Paused {
                                id: Some(mark.id.clone()),
                                at: mark.at(&cue, speed_control.applied()),
                            })
                            .ok();
                    }
                }
                Job::Seek(position) if joining.is_some() => {
                    // The decoder has run past the end of the track still being heard, onto the
                    // one queued behind it or onto nothing. The seek is in the heard track, so
                    // that track reopens and the next one goes back in the queue.
                    let Some(join) = joining.take() else { continue };
                    if let Some(next) = current.take() {
                        queued = Some((next.id, next.loaded));
                    }
                    current = Playing::open(
                        fetch.as_ref(),
                        &join.ended,
                        join.loaded,
                        position,
                        0,
                        paced.rate(),
                        normalise,
                        &events,
                    );
                    if current.is_none() {
                        log::warn!("playback: cannot seek {}", join.ended);
                        events
                            .send(PlaybackEvent::Unavailable {
                                id: Some(join.ended),
                                timed_out: false,
                            })
                            .ok();
                        continue;
                    }
                    written = 0;
                    heard.set(current.as_ref().map(|held| held.mark(paced.rate())));
                    cue.arm();
                }
                Job::Seek(position) if running.is_some() => {
                    // Throwing the overlap away would leave the incoming deck at a position
                    // the listener did not ask for, so reopen it where they seeked and let the
                    // pending announcement hand it over there.
                    let Some(finished) = running.take() else { continue };
                    // Before the incoming track is audible the listener is still looking at the
                    // outgoing one, so a seek goes there and the pending overlap is dropped.
                    let before = announce.is_some();
                    let (id, loaded) = match before.then_some(finished.a).flatten() {
                        Some(a) => {
                            announce = None;
                            (a.id, a.loaded)
                        }
                        None => (finished.b.id, finished.b.loaded),
                    };
                    current = Playing::open(
                        fetch.as_ref(),
                        &id,
                        loaded,
                        position,
                        0,
                        paced.rate(),
                        normalise,
                        &events,
                    );
                    let Some(fresh) = &current else {
                        events
                            .send(PlaybackEvent::Unavailable {
                                id: Some(id),
                                timed_out: false,
                            })
                            .ok();
                        continue;
                    };
                    written = 0;
                    if let Some(due) = announce.as_mut() {
                        due.boundary = 0;
                        due.at = position;
                        due.mark.base = position;
                        due.mark.offset = 0;
                    }
                    heard.set(Some(fresh.mark(paced.rate())));
                    armed = None;
                    queued = None;
                    cue.arm();
                }
                Job::Seek(position) => {
                    if let Some(due) = announce.as_mut() {
                        due.boundary = 0;
                        due.at = position;
                        due.mark.base = position;
                        due.mark.offset = 0;
                    }
                    let Some(held) = &mut current else { continue };
                    match fetch.reopen_to_seek(&held.loaded) {
                        // A second decoder over the same download. Whatever is lined up behind
                        // this track is still what follows it; only the end it was waiting for
                        // has moved.
                        true => {
                            let (id, loaded) = (held.id.clone(), held.loaded.clone());
                            match Playing::open(
                                fetch.as_ref(),
                                &id,
                                loaded,
                                position,
                                0,
                                paced.rate(),
                                normalise,
                                &events,
                            ) {
                                Some(fresh) => current = Some(fresh),
                                // The seek has already cleared the queue, so the old decoder
                                // would go on unheard. The app moves on as from a failed load.
                                None => {
                                    log::warn!("playback: cannot seek {id}");
                                    events
                                        .send(PlaybackEvent::Unavailable {
                                            id: Some(id),
                                            timed_out: false,
                                        })
                                        .ok();
                                    continue;
                                }
                            }
                        }
                        false => {
                            if let Err(error) = held.deck.try_seek(position) {
                                log::warn!("playback: cannot seek {}: {error}", held.id);
                            }
                            held.base = position;
                            held.offset = 0;
                        }
                    }
                    joining = None;
                    written = 0;
                    heard.set(current.as_ref().map(|held| held.mark(paced.rate())));
                    cue.arm();
                }
                Job::Gain(level) => paced.set_volume(level),
                Job::Wake => {
                    if playing && paced.play().is_err() {
                        return;
                    }
                }
            }
            continue;
        }

        // The mixed audio was written before it could be heard, so the state learns of the new
        // track only once the output has played up to the boundary. A boundary past everything
        // queued can never be heard; once the queue is empty, announce where the sound stands
        // so the state moves on instead of holding the old track at the cut for good.
        if let Some(due) = announce.as_mut()
            && cue.played() < due.boundary
            && cue.queued().is_zero()
        {
            log::warn!(
                "playback: the transition to {} was past its queued audio; announcing now",
                due.to
            );
            due.boundary = cue.played();
        }
        if announce
            .as_ref()
            .is_some_and(|due| cue.played() >= due.boundary)
        {
            let due = announce.take().expect("checked above");
            heard.set(Some(due.mark));
            joins
                .send(Joined {
                    ended: due.from.clone(),
                    next: Some(due.to.clone()),
                })
                .ok();
            events
                .send(PlaybackEvent::Transition {
                    from: due.from,
                    to: due.to,
                    at: due.at,
                    overlap: due.overlap,
                })
                .ok();
        }

        if let Some(run) = &mut running {
            if !idle {
                match run.step(&mut paced, &mut written) {
                    Ok(true) => {
                        let Some(mut finished) = running.take() else { continue };
                        let remainder = finished.mixer.take_b_remainder();
                        if !remainder.is_empty() {
                            match paced.write_device(remainder) {
                                Ok(queued) => written += queued as u64,
                                Err(_) => return,
                            }
                        }
                        current = Some(finished.b);
                        armed = None;
                        queued = None;
                    }
                    Ok(false) => {}
                    Err(_) => return,
                }
            }
            continue;
        }

        if let (Some(arm), Some(held)) = (armed.take(), current.as_mut()) {
            let speed = speed_control.applied();
            let now = held.position(paced.rate(), speed).as_secs_f64();
            // 还没到切点：plan 留着，本帧继续按切点限帧解码。此处若也 continue，解码会
            // 当场停住，位置永远到不了切点，整段播放就此无声。
            let cut = now + 0.001 >= arm.plan.a_cut_secs;
            if !cut {
                armed = Some(arm);
            } else if arm.plan.is_gapless() {
                // 无缝切点由解码器直接对拼，不进混音器：A 已经排到切点的尾巴留在
                // 输出队列里，从下一个写入样本起直接接 B，切点外不再有交叠。
                let ended = held.id.clone();
                let boundary = written;
                let mut b = arm.source;
                b.offset = boundary;
                let next = arm.next;
                log::info!(
                    "playback: gapless splice {ended} → {next} at {now:.2}s ({boundary} samples queued)"
                );
                let mark = Mark {
                    id: next.clone(),
                    channels: CHANNELS as u16,
                    rate: paced.rate(),
                    base: b.base,
                    offset: boundary,
                };
                announce = Some(TransitionAnnounce {
                    from: ended,
                    to: next,
                    at: b.base,
                    overlap: Duration::ZERO,
                    boundary,
                    mark,
                });
                current = Some(b);
                queued = None;
            } else {
                let mut plan = arm.plan.clone();
                rebase(&mut plan, now);
                let rate = paced.rate();
                let overlap_frames =
                    (plan.overlap_secs.max(0.0) * f64::from(rate) / f64::from(speed))
                        .round() as usize;
                let config = MixerConfig {
                    sample_rate: rate,
                    channels: CHANNELS,
                    overlap_frames,
                    plan: plan.template.map(|template| template.load()),
                    linear_fade: plan.uses_plain_fade(),
                    a_tempo_ratio: plan.a_tempo_ratio as f32,
                    a_gain: 1.0,
                    b_gain: 1.0,
                    a_beat_secs: plan.a_beat_secs.map(|secs| (secs / f64::from(speed)) as f32),
                    b_beat_secs: plan.b_beat_secs.map(|secs| (secs / f64::from(speed)) as f32),
                };
                match TransitionMixer::new(config) {
                    Ok(mut mixer) => {
                        let wanted = mixer.a_preroll_frames_wanted();
                        if wanted > 0 {
                            let have = arm.preroll.len() / CHANNELS;
                            let take = wanted.min(have) * CHANNELS;
                            let start = arm.preroll.len() - take;
                            let pre: Vec<f32> = arm.preroll.range(start..).copied().collect();
                            mixer.preroll_a(&pre);
                        }
                        let boundary = written;
                        let spine = (plan.a_end_secs - plan.a_cut_secs).max(0.0);
                        let a_left =
                            (spine * f64::from(rate) / f64::from(speed)).round() as u64;
                        let mut b = arm.source;
                        b.offset = boundary;
                        let next = arm.next;
                        let mark = Mark {
                            id: next.clone(),
                            channels: CHANNELS as u16,
                            rate,
                            base: b.base,
                            offset: boundary,
                        };
                        announce = Some(TransitionAnnounce {
                            from: held.id.clone(),
                            to: next,
                            at: b.base,
                            overlap: Duration::from_secs_f64(plan.overlap_secs.max(0.0)),
                            boundary,
                            mark,
                        });
                        running = Some(RunningTransition {
                            a: Some(current.take().expect("the playing deck")),
                            b,
                            mixer,
                            a_buffer: Vec::new(),
                            b_buffer: Vec::new(),
                            a_ended: false,
                            b_ended: false,
                            a_left,
                        });
                    }
                    Err(error) => {
                        log::warn!("playback: cannot mix the transition: {error}");
                        armed = Some(arm);
                    }
                }
            }
            if cut {
                continue;
            }
        }

        let Some(held) = &mut current else { continue };
        if idle {
            continue;
        }

        let frames = match &armed {
            Some(arm) => {
                let speed = speed_control.applied().max(0.01);
                let now = held.position(paced.rate(), speed).as_secs_f64();
                let left = arm.plan.a_cut_secs - now;
                if left <= 0.0 {
                    continue;
                }
                ((left * f64::from(paced.rate()) / f64::from(speed)).ceil() as usize)
                    .clamp(1, CHUNK)
            }
            None => CHUNK,
        };
        let buffer = paced.buffer(held.samples(frames));
        let Some(samples) = held.take(frames, buffer) else {
            // A cue beyond the last decoded frame (a duration rounded a little long) would
            // otherwise lose the incoming track; hand it over at the end instead.
            if announce.is_none()
                && let Some(arm) = armed.take()
            {
                let Some(ended) = current.take() else { continue };
                let boundary = written;
                let mut b = arm.source;
                b.offset = boundary;
                let mark = Mark {
                    id: arm.next.clone(),
                    channels: CHANNELS as u16,
                    rate: paced.rate(),
                    base: b.base,
                    offset: boundary,
                };
                announce = Some(TransitionAnnounce {
                    from: ended.id,
                    to: arm.next,
                    at: b.base,
                    overlap: Duration::ZERO,
                    boundary,
                    mark,
                });
                current = Some(b);
                queued = None;
                continue;
            }
            // the decoder is done, but its last samples are still queued
            let Some(Playing {
                id: ended, loaded, ..
            }) = current.take()
            else {
                continue;
            };
            let next = queued.take().and_then(|(id, loaded)| {
                let duration = fetch.length(&loaded);
                current = Playing::open(
                    fetch.as_ref(),
                    &id,
                    loaded,
                    Duration::ZERO,
                    0,
                    paced.rate(),
                    normalise,
                    &events,
                );
                current.as_ref().map(|_| (id, duration))
            });
            // A track that follows is written straight in behind this one, so the resampler
            // carries on across the join, as one signal at the same format or a new span at
            // another, and says where it lands. With nothing to follow, what it holds is let out
            // so the end is heard.
            let at = match &mut current {
                Some(following) => {
                    following.offset = written + paced.held_back() as u64;
                    following.offset
                }
                None => {
                    written += paced.flush() as u64;
                    written
                }
            };
            // both events wait for the queue to reach here, so the join lands on the sample
            joining = Some(Join {
                ended,
                loaded,
                next,
                at,
            });
            continue;
        };

        if let Some(arm) = armed.as_mut()
            && (arm.plan.a_tempo_ratio - 1.0).abs() > 1.0e-3
        {
            arm.preroll.extend(samples.iter().copied());
            let keep = 3 * paced.rate() as usize * CHANNELS;
            while arm.preroll.len() > keep {
                arm.preroll.pop_front();
            }
        }
        match paced.write_device(samples) {
            Ok(queued) => written += queued as u64,
            Err(_) => return,
        }
    }
}

/// How long an idle audio thread waits for a job, or `None` to wait however long the next one
/// takes. A pending join keeps the short poll even paused, as the output can take a few samples
/// after a pause and the join's events land on the sample, and a full queue while playing frees a
/// place once per chunk at `rate` Hz with the next position report due in `report_in`.
fn idle_wait(playing: bool, joining: bool, rate: u32, report_in: Duration) -> Option<Duration> {
    let chunk = Duration::from_secs_f64(CHUNK as f64 / f64::from(rate.max(1)));
    match (playing, joining) {
        (_, true) => Some(Paced::poll()),
        (false, false) => None,
        (true, false) => Some(report_in.min(chunk).max(Paced::poll())),
    }
}

/// The position of the last seek queued straight behind one to `position`, so a run of seeks
/// opens one decoder rather than one each. A reopen can take most of a second, and seeks asked
/// for meanwhile would otherwise play out one by one after the listener stopped. The first job
/// that is not a seek goes into `stashed`, to run next.
fn latest_seek<F: Fetch>(
    jobs: &Receiver<Job<F>>,
    mut position: Duration,
    stashed: &mut Option<Job<F>>,
) -> Duration {
    let mut merged = 0usize;
    while let Ok(job) = jobs.try_recv() {
        match job {
            Job::Seek(later) => {
                position = later;
                merged += 1;
            }
            other => {
                *stashed = Some(other);
                break;
            }
        }
    }
    if merged > 0 {
        log::debug!("playback: merged {merged} queued seek(s) into one to {position:?}");
    }
    position
}

/// The gain a track plays at: unity with normalisation off or no loudness known, and otherwise
/// whatever brings it to `TARGET_LUFS`. A loud track is always turned down. A quiet one is
/// raised only as far as its peak leaves room for, so normalising never clips a track that
/// did not clip already.
fn normalisation(enabled: bool, loudness: Option<Loudness>) -> f32 {
    let Some(loudness) = loudness.filter(|_| enabled) else {
        return 1.0;
    };
    let wanted = 10f32.powf((TARGET_LUFS - loudness.lufs) / 20.0);
    let headroom = loudness
        .peak
        .map_or(1.0, |peak| (1.0 / peak).clamp(1.0, BOOST_CAP));
    wanted.min(headroom)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps a resource alive until a pending provider load is cancelled.
    fn pending_load() -> (tokio::task::AbortHandle, tokio::sync::oneshot::Receiver<()>) {
        let (held, dropped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        (task.abort_handle(), dropped)
    }

    #[tokio::test]
    async fn superseded_preloads_release_their_pending_resources() {
        let (first, dropped) = pending_load();
        let mut slot = None;
        let mut sequence = 0;
        Preload::request(&mut slot, &mut sequence, "one".to_owned(), false, |_| first);
        let (next, next_dropped) = pending_load();
        Preload::request(&mut slot, &mut sequence, "two".to_owned(), false, |_| next);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), dropped)
                .await
                .unwrap()
                .is_err()
        );
        drop(slot);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), next_dropped)
                .await
                .unwrap()
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_segue_request_reuses_the_pending_preload() {
        let (task, dropped) = pending_load();
        let mut slot = None;
        let mut sequence = 0;
        Preload::request(&mut slot, &mut sequence, "one".to_owned(), false, |_| task);
        Preload::request(&mut slot, &mut sequence, "one".to_owned(), true, |_| {
            panic!("load restarted")
        });
        assert!(slot.as_ref().unwrap().segue);
        drop(slot);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), dropped)
                .await
                .unwrap()
                .is_err()
        );
    }

    #[tokio::test]
    async fn stale_same_track_completions_preserve_the_replacement_preload() {
        let mut slot = None;
        let mut sequence = 0;
        let (first, _) = pending_load();
        Preload::request(&mut slot, &mut sequence, "a".to_owned(), false, |_| first);
        let stale = slot.as_ref().unwrap().request;
        let (second, _) = pending_load();
        Preload::request(&mut slot, &mut sequence, "b".to_owned(), false, |_| second);
        let (replacement, mut dropped) = pending_load();
        Preload::request(&mut slot, &mut sequence, "a".to_owned(), true, |_| {
            replacement
        });
        let active = slot.as_ref().unwrap().request;
        assert_ne!(active, stale);
        assert_eq!(Preload::finish(&mut slot, stale), None);
        assert_eq!(slot.as_ref().unwrap().request, active);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut dropped)
                .await
                .is_err()
        );
        assert_eq!(Preload::finish(&mut slot, active), Some(true));
        assert!(
            tokio::time::timeout(Duration::from_secs(1), dropped)
                .await
                .unwrap()
                .is_err()
        );
    }

    fn measured(lufs: f32, peak: Option<f32>) -> Option<Loudness> {
        Some(Loudness { lufs, peak })
    }

    #[test]
    fn normalisation_attenuates_loud_tracks() {
        let factor = normalisation(true, measured(TARGET_LUFS + 6.0, None));
        assert!(factor < 0.51 && factor > 0.49);
    }

    #[test]
    fn normalisation_boosts_only_into_headroom() {
        assert_eq!(normalisation(true, measured(TARGET_LUFS - 3.0, None)), 1.0);
        assert_eq!(
            normalisation(true, measured(TARGET_LUFS - 12.0, Some(0.5))),
            2.0
        );
        assert_eq!(normalisation(false, measured(TARGET_LUFS + 6.0, None)), 1.0);
        assert_eq!(normalisation(true, None), 1.0);
    }

    #[test]
    fn a_join_moves_the_engines_current_track_on() {
        let mut current = Some("one".to_owned());
        settle(
            &mut current,
            Joined {
                ended: "one".to_owned(),
                next: Some("two".to_owned()),
            },
        );
        assert_eq!(current.as_deref(), Some("two"));
    }

    /// A load since the join has already moved on, so a late report must not undo it.
    #[test]
    fn a_join_for_a_track_that_is_no_longer_current_is_ignored() {
        let mut current = Some("three".to_owned());
        settle(
            &mut current,
            Joined {
                ended: "one".to_owned(),
                next: Some("two".to_owned()),
            },
        );
        assert_eq!(current.as_deref(), Some("three"));
    }

    #[test]
    fn a_track_that_ends_with_nothing_queued_leaves_no_current() {
        let mut current = Some("one".to_owned());
        settle(
            &mut current,
            Joined {
                ended: "one".to_owned(),
                next: None,
            },
        );
        assert_eq!(current, None);
    }

    /// Where the sound is, counted from what the output has played rather than from a clock.
    #[test]
    fn a_mark_reads_the_position_from_the_samples_heard() {
        let mark = Mark {
            id: "one".to_owned(),
            channels: 2,
            rate: 44_100,
            base: Duration::from_secs(10),
            offset: 0,
        };
        let (cue, _written) = Cue::new();
        cue.arm();
        assert_eq!(mark.at(&cue, 1.0), Duration::from_secs(10));
    }
}
