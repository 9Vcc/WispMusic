//! A decoded track brought to the device's rate and two channels.
//!
//! Everything the engine plays now crosses this boundary before it reaches the output queue. A
//! transition needs both tracks in one format to mix them sample for sample, and normal playback
//! takes the same path so the deck it starts with is the deck it keeps.

use std::collections::VecDeque;
use std::time::Duration;

use ardftsrc::RealtimeResampler;
use rodio::source::SeekError;

use crate::decode::Decoded;

/// Frames pulled from a decoder at a time.
const READ_FRAMES: usize = 4_096;
/// Frames asked of the resampler at a time while it drains.
const SPAN_FRAMES: usize = 8_192;
/// How many channels the output queue carries.
pub const CHANNELS: usize = 2;

/// One track's samples at the output rate, interleaved in [`CHANNELS`] channels.
pub struct Deck {
    source: Decoded,
    gain: f32,
    source_rate: u32,
    source_channels: usize,
    out_rate: u32,
    /// `None` when the source already is two channels at the output rate.
    resampler: Option<RealtimeResampler<f32>>,
    /// Resampled samples waiting for the next fill.
    ready: VecDeque<f32>,
    /// A direct source's channels waiting to be spread over the output's two.
    mono: Vec<f32>,
    raw: Vec<f32>,
    /// The decoder has ended. The resampler may still hold its tail.
    ended: bool,
    finalized: bool,
}

impl Deck {
    pub fn new(source: Decoded, gain: f32, out_rate: u32) -> Self {
        let source_rate = source.sample_rate();
        let source_channels = usize::from(source.channels());
        // Mono is spread over the two channels in place; every other mismatch takes the
        // resampler, including a multichannel source whose front pair is all Wisp plays.
        let passthrough = source_rate == out_rate && source_channels <= CHANNELS;
        let resampler = (!passthrough).then(|| {
            let config = ardftsrc::PRESET_GOOD
                .with_input_rate(source_rate as usize)
                .with_output_rate(out_rate as usize)
                .with_channels(source_channels);
            RealtimeResampler::new(config).expect("deck resampler is built from a valid format")
        });
        Self {
            source,
            gain,
            source_rate,
            source_channels,
            out_rate,
            resampler,
            ready: VecDeque::new(),
            mono: Vec::new(),
            raw: Vec::new(),
            ended: false,
            finalized: false,
        }
    }

    pub fn source_rate(&self) -> u32 {
        self.source_rate
    }

    pub fn source_channels(&self) -> u16 {
        self.source_channels as u16
    }

    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    /// Fills `out` with up to `frames` output frames, in two channels, and says how many it
    /// wrote. A short fill is the end of the track.
    pub fn fill(&mut self, frames: usize, out: &mut Vec<f32>) -> usize {
        out.clear();
        if frames == 0 {
            return 0;
        }
        let wanted = frames * CHANNELS;

        if self.resampler.is_none() {
            return self.fill_direct(wanted, out);
        }

        while out.len() < wanted {
            while out.len() < wanted {
                let Some(sample) = self.ready.pop_front() else {
                    break;
                };
                out.push(sample);
            }
            if out.len() >= wanted {
                break;
            }
            if !self.drain_resampler() && !self.feed_resampler() {
                break;
            }
        }
        out.len() / CHANNELS
    }

    /// Moves to `position` and drops whatever was buffered before it.
    pub fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        self.source.try_seek(position)?;
        self.ready.clear();
        self.mono.clear();
        self.raw.clear();
        self.ended = false;
        self.finalized = false;
        if let Some(resampler) = &mut self.resampler {
            resampler.reset();
        }
        Ok(())
    }

    /// A source already in the output's format, read straight through.
    fn fill_direct(&mut self, wanted: usize, out: &mut Vec<f32>) -> usize {
        match self.source_channels {
            CHANNELS => {
                *out = self.source.read(wanted, self.gain, std::mem::take(out));
                out.len() / CHANNELS
            }
            1 => {
                self.mono =
                    self.source
                        .read(wanted / CHANNELS, self.gain, std::mem::take(&mut self.mono));
                for &sample in &self.mono {
                    out.push(sample);
                    out.push(sample);
                }
                out.len() / CHANNELS
            }
            _ => 0,
        }
    }

    /// Pulls everything the resampler has ready into the stereo queue. Says whether it moved.
    fn drain_resampler(&mut self) -> bool {
        let Some(resampler) = &mut self.resampler else {
            return false;
        };
        let mut moved = false;
        while let Some(span) = resampler.read_span(SPAN_FRAMES) {
            moved = true;
            let channels = span.channels();
            let samples: Vec<f32> = span.collect();
            for frame in samples.chunks_exact(channels.max(1)) {
                match channels {
                    0 => {}
                    1 => {
                        self.ready.push_back(frame[0]);
                        self.ready.push_back(frame[0]);
                    }
                    _ => {
                        self.ready.push_back(frame[0]);
                        self.ready.push_back(frame[1]);
                    }
                }
            }
        }
        moved
    }

    /// Reads more of the source into the resampler. Says whether it moved or ended the source.
    fn feed_resampler(&mut self) -> bool {
        if self.ended {
            if !self.finalized {
                self.finalized = true;
                if let Some(resampler) = &mut self.resampler {
                    let _ = resampler.finalize();
                }
                return true;
            }
            return false;
        }
        self.raw.clear();
        let wanted = READ_FRAMES * self.source_channels;
        self.raw = self.source.read(wanted, self.gain, std::mem::take(&mut self.raw));
        if self.raw.is_empty() {
            self.ended = true;
            return true;
        }
        let rate = self.source_rate as usize;
        let channels = self.source_channels;
        if let Some(resampler) = &mut self.resampler
            && resampler
                .write_span(rate, channels, self.raw.iter().copied())
                .is_err()
        {
            self.ended = true;
        }
        true
    }
}
