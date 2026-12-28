use std::cell::Cell;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::rc::Rc;
use std::sync::Arc;
use std::{collections::HashMap, collections::HashSet, ops::Range, path::PathBuf};

use gpui::prelude::*;

use gpui::accesskit::{Role, Toggled};
use gpui::{
    App, Bounds, ClickEvent, Context, Div, DragMoveEvent, Entity, ExternalPaths, FocusHandle, Font,
    FontWeight, Hsla, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Render, ScrollHandle, SharedString, Size, SpringConfig, SpringState,
    Task, UniformListScrollHandle, Window, canvas, div, ease_in_out, px, relative, size,
    uniform_list,
};
use i18n::t;
use music::{Contributor, Listening, LyricsLine, RadioSeed, Shape, Spectrum, Track, Voice};
use router::{Destination, LibraryTab, Link as _};
use state::{
    AppSettings, LyricMotionPreset, Lyrics, LyricsState, Network, Playback, PlaybackState, Queue,
    QueuePosition, QueueSections as Sections, QueueSlot as Slot, QueueView, RomanizationScripts,
    Shelf, SideTab, Whence, Wisp,
};
use ui::{
    ActiveTheme as _, Avatar, Button, Card, ClippedText, Deselect, Dismiss, DraggedPin, Edge,
    Glowing as _, Initials, Menu, MenuItem, Motion, PREFETCH_REACH, Perch, Pin, PinKind,
    Pinnable as _, Popup, Scrollbar, Scroller, Spot, Springs, Sprung, Text, Vacancy,
    drop_gap, drop_marker, ease_out_cubic, ease_out_expo, eyebrow, faint, mix, picked_gap_sits,
    prefetch, snapped, vacant,
};
use unicode_bidi::{BidiClass, Direction};

use super::lyrics_effects::parallax_offset;
use super::fan_lyrics::FanLyrics;
use super::stroke_lyrics::StrokeLyrics;
use crate::chrome::player_bar::PlayerBar;
use crate::chrome::{Chrome, section_label};
use crate::shared::menus::ItemMenu;
use crate::shared::pins::Pinned as _;
use crate::shared::typeface;
use crate::shared::{effects, quiet};

const QUEUE: &str = "queue";
/// How many text heights across the picture of whoever queued a song is.
const ADDER_FACE: f32 = 1.4;
const BULLET: SharedString = SharedString::new_static("·");
const FADE: f32 = 96.;
const REST: f32 = FADE * 0.75;
/// Blank rows after the last queued song, on top of the ones that clear the player bar.
const TAIL_ROWS: usize = 1;
const BLUR: f32 = 0.09;
const BACKGROUND_SINGING_BLUR: Pixels = px(0.75);
const VEIL: f32 = 0.3;
/// How many steps the veil of a row takes from clear to opaque: one per level of a colour
/// channel, finer than any colour can show. A row that glides keeps its colours from one frame
/// to the next until its veil has moved a whole step, so the renderer can reuse its blurred
/// layer.
const VEIL_STEPS: f32 = 255.;
const DISTANCE_SCALE_AMOUNT: f32 = 0.2;
const BREATH_MAX_OFFSET: f32 = 0.06;
const BREATH_ATTACK_SECS: f32 = 0.08;
const BREATH_RELEASE_SECS: f32 = 0.22;
#[cfg(test)]
const BREATH_IN_SECS: f32 = 0.35;
#[cfg(test)]
const BREATH_OUT_SECS: f32 = 0.5;
const HAZE: f32 = 0.45;
const VERSE_FADE: f32 = 1.25;
const PAST: f32 = 0.55;
const AHEAD: f32 = 0.8;
/// How wide the soft edge of the karaoke fill is, relative to the verse size.
const REVEAL: f32 = 1.2;
const ACTIVE_VERSE_GROWTH: Pixels = px(2.);
const FULLSCREEN_VERSE_GROWTH: Pixels = px(3.);
/// Space between phrases, relative to the resting verse size.
const VERSE_GAP: f32 = 0.6;
/// Vertical room around each phrase, relative to its resting text size.
const VERSE_PADDING: f32 = 0.15;
/// Side room around each phrase, relative to its resting text size. It is wider than
/// `VERSE_PADDING` because the line height and the space above capitals already pad the text
/// vertically, so the two read as equal.
const VERSE_SIDE_PADDING: f32 = 0.45;
/// How much larger than the lane text unsynced lyrics are set, while staying below a synced verse.
const PLAIN_LYRICS_GROWTH: f32 = 1.15;
// The largest window fullscreen lyrics keep their own size in. A larger one grows them by its
// share of this one, so a verse keeps its size relative to the window.
const LYRICS_FRAME: Size<Pixels> = size(px(1152.), px(648.));
// the most a large window grows fullscreen lyrics by
const LYRICS_FRAME_MOST: f32 = 2.;
const PIN: f32 = 0.5;
/// How many lyric rows above the vertical middle the sung line sits.
const PIN_LIFT_LINES: f32 = 2.;
// how far a row falls behind, in verse sizes
const LAG: f32 = 24.;
// never past this share
const LAG_SHARE: f32 = 0.28;
// movement the last row skips
const LAG_TRAIL: f32 = 0.9;
/// The same for a sheet that follows a held seek bar, whose rows stay closer together.
const SCRUB_TRAIL: f32 = 0.27;
// The first row's physical spring. Rows farther along the viewport keep the same damping ratio but
// use a lower natural frequency, producing the cascading iMessage-like settle.
const LAG_STAGGER: f32 = 0.35;
const LAG_LEAST: Pixels = px(0.05);
const LAG_STALL: f32 = 0.064;
/// Below this a blur is not worth a layer of its own. The smallest `HAZE_STEP` falls under it,
/// since a quarter of a pixel cannot be seen and every distinct blur costs a whole layer.
const HAZE_LEAST: Pixels = px(0.3);
/// The step a row's blur is rounded to. Neighbouring rows that land on the same step share one
/// offscreen layer in the renderer, where each distinct blur costs a layer of its own.
const HAZE_STEP: Pixels = px(0.25);
/// How far past the top and bottom of the lyrics view, as a share of its height, settled rows
/// are still laid out. Rows further out are spacers, and the margin keeps a row at an edge from
/// flipping between the two, which shapes its text again, as the sheet scrolls.
const SPARE_MARGIN: f32 = 0.25;
// How far a verse sinks while it is held.
const PRESSED: f32 = 0.955;
/// How blurred, relative to the verse size, a line that a better sheet rewrites comes in, clearing
/// as it fades in. Lines the better sheet reads the same keep still, so one that only adds word
/// timings changes nothing but the highlight.
const RESOLVE_BLUR: f32 = 0.2;
const SETTLE: std::time::Duration = std::time::Duration::from_secs(4);
/// How long the sheet may go undrawn before the song counts as having moved on without it. A
/// sheet that comes back later than this, to a verse more than one row from the one it left,
/// is put there at once rather than scrolled across everything it missed.
const AWAY: std::time::Duration = std::time::Duration::from_secs(1);
/// How far the place a put verse belongs may drift, in pixels, before the sheet is put again.
const PUT_REST: f32 = 0.5;
/// How long before the song ends a plain sheet scrolling along with it reaches its end.
const PLAIN_TAIL: std::time::Duration = std::time::Duration::from_secs(10);
/// The longest step, in pixels, a plain sheet following the song takes at once. A longer one,
/// after a seek or a return to the song, glides there.
const PLAIN_STEP: f32 = 2.;
/// How much of a line's blur counts as gone, as the lines clear for a dragged seek bar.
const CLEAR_REST: f32 = 0.01;
/// How close the room of a break comes to where it belongs to count as there.
const ROOM_REST: f32 = 0.002;
/// How far past shut or open the room of a break is sent, so it gets there moving. One that crept
/// up on its place would come to rest on a whole pixel first and slip off it again.
const ROOM_PAST: f32 = 0.03;
/// How long the dots of a break have shown for its room to count as open before a seek bar came.
const ROOM_SEEN: std::time::Duration = std::time::Duration::from_millis(50);
const INSTRUMENTAL_BREAK: std::time::Duration = std::time::Duration::from_secs(5);
/// How far apart two takes of a song's lyrics may end an instrumental break for it to count as the
/// same break, so lyrics that arrive while it plays keep its dots on screen.
const BREAK_SAME: std::time::Duration = std::time::Duration::from_secs(1);
// karaoke sweep ceiling
const KARAOKE_HZ: u32 = 45;
const KARAOKE_FRAME: std::time::Duration =
    std::time::Duration::from_nanos(1_000_000_000 / KARAOKE_HZ as u64);
const LANDING: f32 = 0.2;
/// How far a sung letter of a karaoke verse stands above its line, relative to the verse size.
const LETTER_RISE: f32 = 0.07;
/// The shortest time, in seconds, a word takes to rise. A word starts its rise the moment the
/// sweep reaches it, and a syllable held longer than this stretches its rise to match.
const RISE_LEAST: f32 = 1.1;
/// The finest step a rising word moves by, in device pixels, the eighth of a pixel its glyphs
/// are drawn at.
const RISE_STEP: f32 = 0.125;
/// A syllable held this long, in seconds, starts to glow, and one held `GLOW_LONG` glows fully.
/// The strength grows evenly in between.
const GLOW_SHORT: f32 = 0.6;
const GLOW_LONG: f32 = 1.2;
/// How strong the glow of a syllable held `GLOW_LONG` is.
const GLOW: f32 = 0.25;
/// How soft that glow is, relative to the verse size.
const GLOW_BLUR: f32 = 0.14;
/// The softest the glow gets however small the verse is, so the side panel's smaller text still
/// shows a halo past the edges of its letters.
const GLOW_BLUR_LEAST: Pixels = px(4.);
/// A syllable held this long, in seconds, brightens over the first half of its hold up to
/// `GLOW_MOST`.
const GLOW_LONGEST: f32 = 2.2;
const GLOW_MOST: f32 = 0.35;
/// How see-through a glowing letter turns at `GLOW_MOST`, so its glow shows through it the way
/// it does in Apple Music while its outline stays sharp.
const GLOW_SEE: f32 = 0.12;
/// The finest step, in pixels, the font size of a swollen letter or of a verse growing into the
/// lead moves by. Each step is drawn as text of its own, so a coarser step keeps fewer glyphs in
/// the atlas.
const SIZE_STEP: f32 = 0.125;
/// How long, in seconds, a glow takes to fade out once its syllable ends. A short syllable takes
/// at most a third of its length.
const GLOW_FADE: f32 = 0.4;
/// A syllable held this long, in seconds, starts to swell, and one held `SWELL_LONG` swells
/// fully. Shorter syllables keep their size.
const SWELL_SHORT: f32 = 1.5;
const SWELL_LONG: f32 = 2.5;
/// How much larger a fully swollen letter grows.
const SWELL: f32 = 0.1;
/// How far, relative to the verse size, a swollen word inside its row may reach past either of
/// its ends, so a long word grows less and never closes the space to its neighbours.
const SWELL_ROOM: f32 = 0.1;
/// How far below the middle of its line a letter's baseline sits, relative to the verse size. A
/// swollen letter grows up from its baseline.
const BASELINE: f32 = 0.35;
/// How long, in seconds, a swollen letter takes to settle back once its syllable ends.
const SWELL_SETTLE: f32 = 0.7;
/// How much of its syllable a swollen letter takes to grow.
const SWELL_GROW: f32 = 0.5;
/// How far into its syllable the last letter starts to grow, after the first. The letters'
/// growth overlaps so much that neighbours only ever differ a little in size.
const SWELL_SPREAD: f32 = 0.35;
/// How long, in seconds, the last letter of a swollen syllable waits after the first before it
/// settles back.
const SWELL_WAVE: f32 = 0.15;
/// How far past the ends of a karaoke row its outer slices reach, relative to the verse size, so
/// a glyph hanging over the start or end of the row is never clipped.
const SLICE_BLEED: f32 = 0.5;
/// How much faster than its song's usual pace the karaoke fill may run. A word timed faster than
/// this is spread into the words after it instead of flashing past.
const PACE_HEADROOM: f32 = 2.;
/// The pace limit never drops below this many letters a second, so a slow ballad still fills a
/// quick word at a natural speed.
const PACE_LEAST: f32 = 10.;
/// The furthest the fill may fall behind the singing while it keeps to the pace limit. A word that
/// would need more runs faster instead.
const PACE_LAG: std::time::Duration = std::time::Duration::from_millis(400);
// what a lane row actually takes, plus the gaps between lanes
const LANE_GAP_REM: f32 = 0.25;
const LANE_SLACK: f32 = 0.25;

/// A place in the sheet the pointer can be over: a verse, or the melody break
/// above it. They share a line index, so they need telling apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Warm {
    Verse(usize),
    Break(usize),
}

/// How near the pointer a spot is, and how far it has been pressed.
#[derive(Clone, Copy, Default, PartialEq)]
struct Touch {
    warmth: f32,
    depth: f32,
    waking: bool,
    settling: bool,
}

#[derive(Clone, Copy)]
struct Sung {
    karaoke: bool,
    lane: Pixels,
    scripts: Option<RomanizationScripts>,
    theme: ui::Theme,
    /// The colour of the sung letters, which are drawn over the line's own letters. It fades
    /// out rather than towards the line's colour, so a finished line looks like every other.
    karaoke_tint: gpui::Hsla,
    /// The fastest the karaoke fill may run through the shown lyrics, in letters a second.
    pace: f32,
    /// How far a fully risen letter stands above its line. It holds while the verse is sung and
    /// eases back to nothing once the verse is left behind.
    rise: Pixels,
    /// How many `RISE_STEP` steps `rise` spans, which rising letters are rounded to.
    rise_steps: f32,
    /// Whether long held syllables glow, which only reads on light text with effects on.
    glow: bool,
    /// Whether long held syllables swell. It holds for a worded line with animations on, also
    /// while the line settles after it is left, so a swollen letter shrinks back on its own time.
    swell: bool,
    /// Whether the verse is drawn off the pixel grid and unhinted even where it stands still. A
    /// worded verse with animations on always is, since its words leave the grid as they rise,
    /// and a hinted word would change its look the moment the fill reaches it.
    off_grid: bool,
    /// The size the verse is drawn at as a share of the size its rows were measured at. A verse
    /// not being led is drawn smaller than the active size its rows are measured for.
    fit: f32,
    /// The size the verse text is drawn at. A swollen word is drawn larger than this and scaled
    /// back down.
    size: Pixels,
    /// The size the verse rests at, which the soft edge of the fill, the room around a letter and
    /// its glow are measured by.
    verse: Pixels,
    /// Whether the lyrics mostly read right to left, which puts the lead voice on the right.
    mirrored: bool,
}

/// How one verse is drawn outside the sheet, for a still picture of the lyrics such as the
/// settings preview. The sizes are the sheet's own, before an active verse grows.
#[derive(Clone, Copy)]
pub(crate) struct VerseLook {
    pub(crate) active: bool,
    pub(crate) blur: bool,
    pub(crate) fade: bool,
    pub(crate) distance_scale: bool,
    /// The verse's text size and its romanized lane's.
    pub(crate) size: Pixels,
    pub(crate) lane: Pixels,
    pub(crate) karaoke: bool,
    pub(crate) scripts: Option<RomanizationScripts>,
    /// How far out of focus the verse sits, from 0 for sharp to 1 at the sheet's edge.
    pub(crate) haze: f32,
}

#[derive(Clone, Copy)]
struct RowLook {
    playing: bool,
    drop_line: Option<Edge>,
    /// Whether the row is a song someone queued by hand, which names who did when it is known.
    queued: bool,
    /// Whether the row is part of the picked selection, which a drag moves together.
    picked: bool,
}

/// What a drop onto the queue carried: drag within the app, or files from another program.
enum Dragged<'a> {
    Pin(&'a DraggedPin),
    Paths(&'a [PathBuf]),
}

/// The credit under a sheet, resolved once for the answer it names and the language it was read
/// in, since the sheet redraws every frame while a song plays.
struct Credit {
    source: &'static str,
    writers: Vec<String>,
    language: i18n::Language,
    lines: (SharedString, Option<SharedString>),
}

/// What the height of a settled lyrics row depends on besides its own words. A row off screen is
/// drawn as a spacer of the height it was last laid out at, and only while none of this has
/// changed since then.
#[derive(Clone, Copy, PartialEq)]
struct SheetLayout {
    viewport: Size<Pixels>,
    width: Pixels,
    verse: Pixels,
    lane: Pixels,
    scripts: Option<RomanizationScripts>,
    rem: Pixels,
    scale: f32,
    font: u64,
}

/// Where the last pin of the now-playing heading asked the queue to rest, kept until it lands.
#[derive(Clone, Copy)]
struct Pinned {
    goal: Pixels,
    /// How many rows the queue listed when the pin was last applied.
    rows: usize,
    /// The offset gpui settled on after that, or `None` before the list has been laid out again.
    rested: Option<Pixels>,
    /// The scrollbar's nudge count at the pin, which moves once the reader scrolls themselves.
    nudges: u64,
}

#[derive(Clone)]
struct ContextMenuState {
    track: Track,
    revision: u64,
    position: Point<Pixels>,
}

pub(crate) struct Aside {
    queue: Entity<Queue>,
    playback: Entity<Playback>,
    lyrics: Entity<Lyrics>,
    settings: Entity<AppSettings>,
    stroke: Entity<StrokeLyrics>,
    fan: Entity<FanLyrics>,
    tab: SideTab,
    motion_preset: LyricMotionPreset,
    spectrum_listener: Option<Listening>,
    breath_energy: f32,
    breath_since: std::time::Instant,
    pointer: Point<Pixels>,
    parallax_inside: bool,
    parallax_x: SpringState,
    parallax_y: SpringState,
    parallax_since: std::time::Instant,
    verse_bar: Entity<Scrollbar>,
    followed: Option<usize>,
    nudges: u64,
    pinned: bool,
    nudged: Option<std::time::Instant>,
    verse_of: Option<String>,
    verse_take: u64,
    placing: bool,
    /// The word and sweep views of the karaoke rows the sheet drew last frame.
    word_views: words::WordViews,
    /// The cached views of the settled rows the sheet drew last frame.
    row_views: rows::VerseRows,
    /// Where each row of the sheet stood among its scroller's children on the last frame.
    row_slots: Vec<verse::RowSlot>,
    /// The view the sheet's scroller draws through, so a sheet standing still replays.
    body_view: Option<Entity<body::SheetBody>>,
    /// What the sheet drew from on the frame it last built, to tell a still sheet from a moving
    /// one.
    sheet_key: Option<sheet::StillKey>,
    /// The synced lines the sheet last put up, which its cached row views draw from.
    sheet_lines: Option<Arc<[LyricsLine]>>,
    /// The verse the sheet was last put on without a glide, and the offset it was put at. While
    /// that verse is still the one followed, the sheet is put again whenever layout moves the
    /// place it belongs, since the rows only reach their final sizes a few frames after the
    /// sheet first shows.
    put: Option<(usize, Pixels)>,
    /// When the verses were last followed, which tells a sheet that was off screen for a while.
    drawn: std::time::Instant,
    /// Whether a plain sheet scrolling with the song has been laid out since it last started
    /// following, since its reach is only known once it has.
    plain_laid: bool,
    context_menu: Option<ContextMenuState>,
    /// [wisp] 歌词版本菜单打开的位置。
    version_menu: Option<Point<Pixels>>,
    track_menu: ItemMenu,
    drop_gap: Option<usize>,
    /// The queue rows picked in the panel, which a drag moves together.
    picked: queue::Picked,
    /// The history rows picked in the panel, which a drag copies into the queue together. Only
    /// one of the two sections holds picks at a time.
    past_picked: queue::Picked,
    /// Whether the press now bubbling up started on a row, so the panel keeps the picks.
    row_pressed: bool,
    /// Holds the focus once a row is picked, so Escape reaches the panel.
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    scrollbar: Entity<Scrollbar>,
    past_len: usize,
    /// The id of the track the list was last pinned for. A change pins the now-playing row
    /// again.
    queue_track: Option<String>,
    anchor: bool,
    /// The last pin while it has not landed yet, cleared once it does.
    queue_pin: Option<Pinned>,
    titled: bool,
    /// How far above the panel's bottom its scrollbars end, clear of the fullscreen corner.
    bar_clearance: Pixels,
    aiming: bool,
    rested: Option<Pixels>,
    since: std::time::Instant,
    over: Option<Warm>,
    hovered: Option<Warm>,
    fading: Option<Warm>,
    linger: Option<Task<()>>,
    /// The line being sung as last drawn, and the lines on their way into that lead or out of it.
    leads: lead::Leads,
    /// Where the seek bar was held as the sheet was last drawn.
    scrubbed: Option<std::time::Duration>,
    /// Whether the scroll last set out after a held seek bar rather than with the song, which has
    /// its rows trail it less.
    chasing: bool,
    /// How far the lines have come into focus for a dragged seek bar, so they can be read in
    /// passing, from 0 to 1.
    clear: Sprung,
    lyrics_wrap_width: Option<Pixels>,
    lyrics_wrap_size: Option<Pixels>,
    /// The font the verses were last wrapped at, so a font change lays them out again.
    lyrics_wrap_font: Option<Font>,
    lyrics_wraps: HashMap<usize, Wrapped>,
    /// The fastest the karaoke fill may run through the shown lyrics, kept with the line count and
    /// last line start of the sheet it was worked out for.
    pace: Option<(usize, std::time::Duration, f32)>,
    lane_rooms: HashMap<usize, Pixels>,
    seen: Pixels,
    /// Whether the rows took new heights last frame, when the hold moved the scroll to keep the
    /// sheet in place. The rows do not lag behind that move, since the sheet did not slide.
    reflowed: bool,
    flying: bool,
    flew: bool,
    slid: std::time::Instant,
    drifts: HashMap<usize, SpringState>,
    pinning: Option<usize>,
    held: Option<Warm>,
    rising: Option<Warm>,
    sank: std::time::Instant,
    sinking: Option<Task<()>>,
    swept_frame: std::time::Instant,
    sweeping: Option<Task<()>>,
    showed: bool,
    /// The sheet's lines with only their letters kept, to tell which lines a better sheet rewrites.
    readings: Vec<String>,
    /// The lines the last better sheet rewrote, which fade in from `resolved`.
    rewritten: HashSet<usize>,
    /// Set as a better sheet comes in, so the line being sung carries on rather than growing again.
    adopting: bool,
    /// When the sheet last came in on a better answer, which the lines it rewrote fade in from.
    resolved: std::time::Instant,
    /// The instrumental break playing on the sheet, by when it ends, and when the sheet first drew
    /// it playing. A break come to by a seek starts its dots from there.
    break_seen: Option<(std::time::Duration, std::time::Instant)>,
    /// The break playing on the sheet as the last frame drew it.
    break_stand: Option<interlude::Stand>,
    /// A break the song left before its end, as a seek away from it does, and when it did. The
    /// sheet draws it on while its dots leave and its room closes. A dragged seek bar can leave
    /// several in a moment.
    break_cuts: Vec<(interlude::Stand, std::time::Instant)>,
    /// How far open the rooms of breaks are that a held seek bar has come through, by line. It
    /// can pass a break faster than its room opens and closes with the song, so these follow on a
    /// spring until they are where the song has them.
    rooms: HashMap<usize, Sprung>,
    /// The rows that give up room as the last frame drew them and how much each still has to: a
    /// break left early, and a line whose backing vocals are leaving. A line followed is aimed at
    /// where it stands once they have.
    closing: Vec<(usize, Pixels)>,
    credit: Option<Credit>,
    /// Set once the sheet has been laid out, and taken by the next render, so rows are only stood
    /// in for while the bounds the scroll handle holds are the last frame's.
    laid: Rc<Cell<bool>>,
    sheet_layout: Option<SheetLayout>,
    /// Whether the sheet put up last has not been laid out yet, so the bounds the scroll handle
    /// holds are still the previous sheet's. Its rows are hazed in full until it has been.
    unlaid: bool,
    /// Which rows this frame drew with nothing about them in motion, by row.
    settled: Vec<bool>,
    /// The same for the frame before, which the scroll handle's bounds describe.
    was_settled: Vec<bool>,
    cover: Option<String>,
    accent_dark: Option<bool>,
    accent: Option<Hsla>,
    accent_task: Option<Task<()>>,
}

impl Aside {
    pub(crate) fn new(
        queue: Entity<Queue>,
        playback: Entity<Playback>,
        tab: SideTab,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&queue, |this, queue, cx| {
            let revision = queue.read(cx).revision();
            if this
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.revision != revision)
            {
                this.track_menu.reset(cx);
                this.context_menu = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        // only the lyrics follow the position as it moves
        let ticks = playback.read(cx).ticks().clone();
        cx.observe(&ticks, |this, _, cx| {
            if this.tab == SideTab::Lyrics {
                cx.notify();
            }
        })
        .detach();
        let scrubs = playback.read(cx).scrubs().clone();
        cx.observe(&scrubs, |this, _, cx| {
            if this.tab == SideTab::Lyrics {
                cx.notify();
            }
        })
        .detach();
        let chrome = Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();

        let me = cx.entity_id();
        let scroll = UniformListScrollHandle::new();
        let scrollbar =
            cx.new(|_| Scrollbar::new(scroll.0.borrow().base_handle.clone()).watching(me));
        let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(me));
        let lyrics = Wisp::global(cx).lyrics.clone();
        cx.observe(&lyrics, |_, _, cx| cx.notify()).detach();
        let settings = Wisp::global(cx).settings.clone();
        let stroke =
            cx.new(|cx| StrokeLyrics::new(lyrics.clone(), playback.clone(), settings.clone(), cx));
        let fan =
            cx.new(|cx| FanLyrics::new(lyrics.clone(), playback.clone(), settings.clone(), cx));
        let motion_preset = settings.read(cx).lyrics_motion_preset();
        cx.observe(&settings, |this, settings, cx| {
            if !settings.read(cx).breathing_lyrics() {
                this.spectrum_listener = None;
                this.breath_energy = 0.;
            }
            let preset = settings.read(cx).lyrics_motion_preset();
            if preset != this.motion_preset {
                this.motion_preset = preset;
                this.verse_bar
                    .update(cx, |bar, _| bar.set_spring(lyric_scroll_spring(preset)));
                this.drifts.clear();
            }
            cx.notify();
        })
        .detach();
        // 歌词页不显示滚动条：被动模式只在滚动时露一下，不占边缘、不可拖。
        let verse_bar = cx.new(|_| {
            Scrollbar::new(ScrollHandle::new())
                .spring(lyric_scroll_spring(motion_preset))
                .passive()
                .watching(me)
        });

        Self {
            queue,
            playback,
            lyrics,
            settings,
            stroke,
            fan,
            tab,
            motion_preset,
            spectrum_listener: None,
            breath_energy: 0.,
            breath_since: std::time::Instant::now(),
            pointer: Point::default(),
            parallax_inside: false,
            parallax_x: SpringState::default(),
            parallax_y: SpringState::default(),
            parallax_since: std::time::Instant::now(),
            verse_bar,
            followed: None,
            nudges: 0,
            pinned: true,
            nudged: None,
            verse_of: None,
            verse_take: 0,
            placing: false,
            word_views: words::WordViews::default(),
            row_views: rows::VerseRows::default(),
            row_slots: Vec::new(),
            body_view: None,
            sheet_key: None,
            sheet_lines: None,
            put: None,
            drawn: std::time::Instant::now(),
            plain_laid: false,
            context_menu: None,
            version_menu: None,
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            drop_gap: None,
            picked: queue::Picked::default(),
            past_picked: queue::Picked::default(),
            row_pressed: false,
            focus: cx.focus_handle(),
            scroll,
            scrollbar,
            past_len: 0,
            queue_track: None,
            anchor: true,
            queue_pin: None,
            titled: true,
            bar_clearance: Pixels::ZERO,
            aiming: false,
            rested: None,
            since: std::time::Instant::now(),
            over: None,
            hovered: None,
            fading: None,
            linger: None,
            leads: lead::Leads::default(),
            scrubbed: None,
            chasing: false,
            clear: Sprung::at(0.),
            lyrics_wrap_width: None,
            lyrics_wrap_size: None,
            lyrics_wrap_font: None,
            lyrics_wraps: HashMap::new(),
            pace: None,
            lane_rooms: HashMap::new(),
            seen: px(0.),
            reflowed: false,
            flying: false,
            flew: true,
            slid: std::time::Instant::now(),
            drifts: HashMap::new(),
            pinning: None,
            held: None,
            rising: None,
            sank: std::time::Instant::now(),
            sinking: None,
            swept_frame: std::time::Instant::now(),
            sweeping: None,
            showed: false,
            readings: Vec::new(),
            rewritten: HashSet::new(),
            adopting: false,
            resolved: std::time::Instant::now(),
            break_seen: None,
            break_stand: None,
            break_cuts: Vec::new(),
            rooms: HashMap::new(),
            closing: Vec::new(),
            credit: None,
            laid: Rc::new(Cell::new(false)),
            sheet_layout: None,
            unlaid: false,
            settled: Vec::new(),
            was_settled: Vec::new(),
            cover: None,
            accent_dark: None,
            accent: None,
            accent_task: None,
        }
    }

    /// Samples the current cover when the word-fill accent is wanted, and drops it when the
    /// switch goes off so the next enable samples afresh.
    fn sync_accent(&mut self, cx: &mut Context<Self>) {
        let on = self.settings.read(cx).lyrics_cover_color();
        let cover = on
            .then(|| {
                self.playback
                    .read(cx)
                    .shown_track(cx)
                    .and_then(|track| track.cover)
            })
            .flatten();
        let dark = cx.theme().background.l < 0.5;
        if self.cover == cover && self.accent_dark == Some(dark) {
            return;
        }
        self.cover = cover.clone();
        self.accent_dark = Some(dark);
        match cover {
            Some(url) => {
                let sampled = ui::palette(SharedString::from(url.clone()), cx);
                self.accent_task = Some(cx.spawn(async move |this, cx| {
                    let palette = sampled.await;
                    let accent = palette
                        .primary
                        .and_then(|colour| crate::shared::cover_color::accent(colour, dark));
                    this.update(cx, |this, cx| {
                        if this.cover.as_deref() == Some(url.as_str()) {
                            this.accent = accent;
                            cx.notify();
                        }
                    })
                    .ok();
                }));
            }
            None => {
                self.accent_task = None;
                self.accent = None;
            }
        }
    }

    /// Ends the panel's scrollbars `clearance` above its bottom, so they stop short of a control
    /// floating over its foot. The rows and verses keep their place.
    pub(crate) fn set_bar_clearance(&mut self, clearance: Pixels, cx: &mut Context<Self>) {
        if self.bar_clearance != clearance {
            self.bar_clearance = clearance;
            cx.notify();
        }
    }

    pub(crate) fn strip(&mut self, cx: &mut Context<Self>) {
        self.titled = false;
        self.stroke
            .update(cx, |stroke, cx| stroke.set_titled(false, cx));
        self.fan
            .update(cx, |fan, cx| fan.set_titled(false, cx));
    }

    /// Whether a track menu is open over the panel, which keeps the fullscreen chrome awake.
    pub(crate) fn menu_open(&self) -> bool {
        self.context_menu.is_some()
    }

    /// Whether the pointer is parked on the panel's scrollbar. Fullscreen
    /// reads this to keep its chrome awake while the reader holds it.
    pub(crate) fn scrollbar_active(&self, cx: &App) -> bool {
        match self.tab {
            SideTab::Lyrics => self.verse_bar.read(cx).hovered(),
            SideTab::Queue => self.scrollbar.read(cx).hovered(),
        }
    }

    pub(crate) fn show(&mut self, tab: SideTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.forget_verse();
            self.anchor_verse();
        }
        self.anchor = true;
        cx.notify();
    }

    pub(crate) fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.track_menu.reset(cx);
        self.context_menu = None;
        cx.notify();
    }

    /// How far a verse has sunk under the pointer, or risen back after being let
    /// go of.
    fn sink_progress(&self, window: &mut Window) -> f32 {
        let span = Motion::Quick.span().as_secs_f32().max(f32::EPSILON);
        let progress = (self.sank.elapsed().as_secs_f32() / span).clamp(0., 1.);
        if progress < 1. {
            window.request_animation_frame();
        }
        ease_in_out(progress)
    }

    fn touch(&self, spot: Warm, sharpen: f32, sink: f32) -> Touch {
        let waking = self.hovered == Some(spot);
        let settling = self.fading == Some(spot);
        Touch {
            warmth: match (waking, settling) {
                (true, _) => 1.,
                (_, true) => 1. - sharpen,
                _ => 0.,
            },
            depth: match (self.held == Some(spot), self.rising == Some(spot)) {
                (true, _) => sink,
                (_, true) => 1. - sink,
                _ => 0.,
            },
            waking,
            settling,
        }
    }

    /// Whether the pointer has anything to do with a spot, over it, warming it, holding it or letting
    /// it go. Such a row keeps its listeners, so it hears the pointer leave.
    fn handled(&self, spot: Warm) -> bool {
        [self.over, self.hovered, self.fading, self.held, self.rising].contains(&Some(spot))
    }

    fn press_verse(&mut self, spot: Warm, down: bool, cx: &mut Context<Self>) {
        match down {
            true => {
                if self.held == Some(spot) {
                    return;
                }
                self.held = Some(spot);
                self.rising = None;
                self.sinking = None;
                self.sank = std::time::Instant::now();
            }
            false => {
                if self.held != Some(spot) {
                    return;
                }
                self.held = None;
                self.rising = Some(spot);
                self.sank = std::time::Instant::now();
                self.sinking = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Motion::Quick.span()).await;
                    this.update(cx, |this, cx| {
                        if this.rising != Some(spot) {
                            return;
                        }
                        this.rising = None;
                        cx.notify();
                    })
                    .ok();
                }));
            }
        }
        cx.notify();
    }

    /// Lets go of whichever verse or break is held. Any left release in the window does it, so
    /// the sheet listens once for every row rather than each row listening for its own.
    fn release_verse(&mut self, cx: &mut Context<Self>) {
        if let Some(spot) = self.held {
            self.press_verse(spot, false, cx);
        }
    }

    /// Asks for the next frame of something that moves on its own, the karaoke sweep or a plain
    /// sheet scrolling with the song.
    fn keep_moving(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.sweeping.is_some() {
            return;
        }
        let saved = match window.is_window_active() {
            true => None,
            false => self.settings.read(cx).saver().interval(),
        };
        // Rising letters and a plain sheet move a pixel or two over a second, which only reads as
        // smooth on every frame the display draws. A timer of its own beats against the display and stutters.
        if saved.is_none() && ui::motion::animates(cx) {
            window.request_animation_frame();
            return;
        }
        let interval = KARAOKE_FRAME.max(saved.unwrap_or_default());
        let wait = interval.saturating_sub(self.swept_frame.elapsed());
        self.sweeping = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.swept_frame = std::time::Instant::now();
                this.sweeping = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn sharpen_progress(&self, window: &mut Window) -> f32 {
        let span = ui::dim_span().as_secs_f32().max(f32::EPSILON);
        let progress = (self.since.elapsed().as_secs_f32() / span).clamp(0., 1.);
        if progress < 1. {
            window.request_animation_frame();
        }
        ease_in_out(progress)
    }

    fn forget_verse(&mut self) {
        self.flying = false;
        self.put = None;
        self.pinning = None;
        self.leads = lead::Leads::default();
        self.break_seen = None;
        self.break_stand = None;
        self.break_cuts.clear();
        self.rooms.clear();
        self.closing.clear();
        self.adopting = false;
        self.placing = true;
        self.unlaid = true;
        self.laid.set(false);
        self.drifts.clear();
        self.forget_measurements();
    }

    fn forget_measurements(&mut self) {
        self.lyrics_wraps.clear();
        self.lane_rooms.clear();
        self.sheet_layout = None;
        self.settled.clear();
        self.was_settled.clear();
    }

    /// The fastest the karaoke fill may run through `lines`, in letters a second, worked out once
    /// for each sheet.
    fn song_pace(&mut self, lines: &[LyricsLine]) -> f32 {
        let key = (
            lines.len(),
            lines.last().map(|line| line.start).unwrap_or_default(),
        );
        if let Some((count, last, pace)) = self.pace
            && (count, last) == key
        {
            return pace;
        }
        let pace = pace_limit(lines);
        self.pace = Some((key.0, key.1, pace));
        pace
    }

    // the panel took the wheel
    fn flown(&mut self, goal: Pixels, from: Pixels) {
        self.flying = true;
        self.flew = goal <= from;
    }

    // only automatic scrolls
    fn lagged(
        &mut self,
        scroll: &ScrollHandle,
        presentation: Pixels,
        verse: Pixels,
        nudges: u64,
    ) -> Drag {
        let now = std::time::Instant::now();
        let beat = now.duration_since(self.slid).as_secs_f32().min(LAG_STALL);
        self.slid = now;

        // follow the seen position
        let offset = scroll.offset().y + presentation;
        let step = match std::mem::take(&mut self.reflowed) {
            true => px(0.),
            false => offset - self.seen,
        };
        self.seen = offset;
        if nudges != self.nudges {
            self.flying = false;
        }

        Drag {
            step: match self.flying {
                true => step,
                false => px(0.),
            },
            beat,
            trail: match self.chasing {
                true => SCRUB_TRAIL,
                false => LAG_TRAIL,
            },
            downward: self.flew,
            most: (verse * LAG).min(scroll.bounds().size.height * LAG_SHARE),
        }
    }

    /// Steps the physical spring that makes a row lag behind the sheet, fed the inverse scroll
    /// delta and keeping its velocity so a retarget does not restart it. Returns how far the row
    /// is drawn from its place while it still moves, and `None` once it rests, so the caller asks
    /// for one more frame per render however many rows are moving.
    fn dragged(&mut self, row: usize, along: f32, drag: Drag) -> Option<Pixels> {
        let held = self.drifts.get(&row).copied();
        if held.is_none() && drag.step == px(0.) {
            return None;
        }
        let mut state = held.unwrap_or_default();
        state.position = (px(state.position) - drag.step * (drag.trail * along))
            .clamp(-drag.most, drag.most)
            .as_f32();
        let spring = lag_spring(along, self.motion_preset);
        state = spring.step(state, 0., drag.beat);
        if spring.is_settled(state, 0., LAG_LEAST.as_f32()) {
            self.drifts.remove(&row);
            return None;
        }
        self.drifts.insert(row, state);
        Some(px(state.position))
    }

    /// Lights the spot under the pointer at once, and lets the one the pointer left fade out.
    fn set_hovered(&mut self, spot: Warm, over: bool, cx: &mut Context<Self>) {
        if !over {
            if self.over == Some(spot) {
                self.over = None;
            }
            if self.hovered == Some(spot) {
                self.hovered = None;
                self.settle(spot, cx);
            }
            return;
        }

        self.over = Some(spot);
        if self.hovered == Some(spot) {
            return;
        }
        if self.fading == Some(spot) {
            self.fading = None;
        }
        // The spot the pointer came from may hear it leave only after this one hears it
        // arrive, so its fade starts here.
        if let Some(left) = self.hovered.replace(spot) {
            self.settle(left, cx);
        }
        cx.notify();
    }

    /// Starts the fade of a spot the pointer has left, and forgets the spot once it is over.
    fn settle(&mut self, spot: Warm, cx: &mut Context<Self>) {
        self.fading = Some(spot);
        self.since = std::time::Instant::now();
        self.linger = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ui::dim_span()).await;
            this.update(cx, |this, cx| {
                if this.fading != Some(spot) {
                    return;
                }
                this.fading = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn set_gap(
        &mut self,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        row: usize,
        dragged: Option<&DraggedPin>,
        cx: &mut Context<Self>,
    ) {
        let Some(gap) = drop_gap(bounds, position, row) else {
            return;
        };
        let gap = match dragged.and_then(|dragged| dragged.spot(QUEUE)) {
            Some(held) => {
                // The gaps a drag's rows already sit in are where the drop would change
                // nothing, so they are not offered.
                let sits = match self.picked_move(held, cx) {
                    Some(rows) => picked_gap_sits(&rows, gap),
                    None => gap == held.index || gap == held.index + 1,
                };
                (!sits).then_some(gap)
            }
            None => Some(gap),
        };
        if self.drop_gap != gap {
            self.drop_gap = gap;
            cx.notify();
        }
    }

    fn enqueue(&mut self, dragged: &ui::DraggedPin, gap: Option<usize>, cx: &mut Context<Self>) {
        self.playback
            .update(cx, |playback, cx| playback.enqueue_pins(&dragged.pins(), gap, cx));
    }

    fn enqueue_paths(&mut self, paths: &[PathBuf], gap: Option<usize>, cx: &mut Context<Self>) {
        self.playback.update(cx, |playback, cx| {
            playback.enqueue_paths(paths.to_vec(), gap, cx)
        });
    }

    /// Applies a drop anywhere on the queue at the gap the marker shows, since the marker reaches
    /// past a row into the header and spacing around it. A track moved within the queue stays put
    /// when no gap is marked, and a track dragged in from elsewhere then goes to the end. Files
    /// from another program go in at the marked gap, or at the end when none is marked.
    fn land(&mut self, dropped: Dragged<'_>, cx: &mut Context<Self>) {
        let gap = self.drop_gap.take();
        match dropped {
            Dragged::Pin(dragged) => match (dragged.spot(QUEUE), gap) {
                (Some(held), Some(gap)) => {
                    let rows = self.picked_move(held, cx);
                    self.queue.update(cx, |queue, cx| {
                        if queue.revision() != held.revision {
                            return;
                        }
                        match rows {
                            Some(rows) => queue.move_upcoming_to_gap_many(&rows, gap, cx),
                            None => queue.move_upcoming_to_gap(held.index, gap, cx),
                        }
                    });
                }
                (Some(_), None) => {}
                (None, gap) => self.enqueue(dragged, gap, cx),
            },
            Dragged::Paths(paths) => self.enqueue_paths(paths, gap, cx),
        }
        cx.notify();
    }

    fn dismiss_menu(&mut self, cx: &mut Context<Self>) {
        self.track_menu.reset(cx);
        self.context_menu = None;
        cx.notify();
    }

    /// The name and page of the collection the current track was queued from. `None` for a track
    /// added on its own or an origin without a name, so the header shows no source.
    fn playing_from(
        &self,
        origin: &state::Origin,
        cx: &App,
    ) -> Option<(SharedString, Destination)> {
        let id = SharedString::from(origin.id.clone());
        let place = match origin.whence {
            Whence::Album => Destination::Album(id),
            Whence::Playlist => Destination::Playlist(id),
            Whence::Artist => Destination::Artist(id),
            Whence::Radio => Destination::Song(id),
            Whence::CollectionRadio(RadioSeed::Album) => Destination::Album(id),
            Whence::CollectionRadio(RadioSeed::Playlist) => Destination::Playlist(id),
            Whence::CollectionRadio(RadioSeed::Artist) => Destination::Artist(id),
            Whence::Saved | Whence::Local => Destination::Library(LibraryTab::Songs),
        };
        let name = match origin.whence {
            Whence::Saved => match Wisp::global(cx).library.read(cx).shape(Shelf::Streaming) {
                Shape::Saved => t!("library-liked-songs"),
                Shape::Catalog(_) => t!("nav-songs"),
            },
            Whence::Local => t!("nav-local"),
            Whence::Radio | Whence::CollectionRadio(_) => {
                t!("queue-from-radio", name = origin.name.as_deref()?)
            }
            Whence::Album | Whence::Playlist | Whence::Artist => origin.name.clone()?,
        };

        Some((name, place))
    }
}
impl Render for Aside {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_accent(cx);
        self.scrollbar.read(cx).sync();
        let listing = self.playback.read(cx).shown_queue(cx);
        let sections = listing.sections.clone();
        let empty = sections.is_empty();
        let remote = !listing.editable();
        self.settle_picked(!remote, cx);
        if !cx.has_active_drag() {
            self.drop_gap = None;
        }

        if sections.past > self.past_len {
            self.anchor = true;
        }
        self.past_len = sections.past;
        let queue_track = listing
            .track(QueuePosition::Current, cx)
            .and_then(|track| track.id);
        if self.queue_track != queue_track {
            self.queue_track = queue_track;
            self.anchor = true;
        }
        if self.tab == SideTab::Queue {
            self.settle_pin(&sections, cx);
        }
        if self.anchor && self.tab == SideTab::Queue {
            self.pin(&sections, window, cx);
        }
        let parallax_lyrics = self.settings.read(cx).parallax_lyrics();

        div()
            .id("aside")
            .role(Role::Complementary)
            .aria_label(match self.tab {
                SideTab::Queue => t!("queue-title"),
                SideTab::Lyrics => t!("lyrics-title"),
            })
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .min_w_0()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Deselect, _, cx| this.deselect(cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.deselect(cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.drop_picks(cx)),
            )
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if event.button == MouseButton::Left && this.context_menu.is_none() {
                    this.drop_picks(cx);
                }
            }))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<DraggedPin>, _, cx| {
                let inside = event.bounds.contains(&event.event.position);
                let dragged = event.drag(cx);
                if let Some(held) = dragged.spot(QUEUE) {
                    // A selection moves within the queue but never leaves it on a drop outside.
                    let group = this.picked_move(held, cx).is_some();
                    dragged.mark_moving(group && inside);
                }
                if this.drop_gap.take().is_some() {
                    cx.notify();
                }
            }))
            .on_drag_move(
                cx.listener(|this, _: &DragMoveEvent<ExternalPaths>, _, cx| {
                    if this.drop_gap.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .when(parallax_lyrics && self.tab == SideTab::Lyrics, |this| {
                this.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    this.pointer = event.position;
                    this.parallax_inside = true;
                    cx.notify();
                }))
                .on_mouse_exit(cx.listener(|this, _: &MouseExitEvent, _, cx| {
                    this.parallax_inside = false;
                    cx.notify();
                }))
            })
            .when(self.titled || self.tab == SideTab::Queue, |this| {
                this.child(self.header(&sections, window, cx))
            })
            .child(
                div()
                    .id("queue-drop")
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .when(self.tab == SideTab::Queue, |this| {
                        this.on_drop(cx.listener(|this, dragged: &DraggedPin, _, cx| {
                            this.land(Dragged::Pin(dragged), cx)
                        }))
                        .on_drop(cx.listener(
                            |this, dragged: &ExternalPaths, _, cx| {
                                this.land(Dragged::Paths(dragged.paths()), cx)
                            },
                        ))
                    })
                    .when(self.tab == SideTab::Lyrics, |this| {
                        this.child(self.verses(window, cx)).child(self.witness())
                    })
                    .when(self.tab == SideTab::Queue && empty, |this| {
                        this.child(
                            vacant(t!("queue-empty"), cx)
                                .spoken("queue-empty")
                                .flex_1(),
                        )
                    })
                    .when(self.tab == SideTab::Queue && !empty, |this| {
                        this.child(
                            div().flex_1().min_h_0().child(
                                Scroller::listing("queue-rows", &self.scrollbar)
                                    .bottom_inset(self.bottom(cx))
                                    .bar_bottom(self.bar_clearance)
                                    .when(effects(), |this| {
                                        let under = match self.titled {
                                            true => Pixels::ZERO,
                                            false => px(FADE * 0.5),
                                        };
                                        let scrolled =
                                            -self.scroll.0.borrow().base_handle.offset().y
                                                > px(0.5);
                                        let over = match scrolled {
                                            true => cx.theme().metrics.pad * 2.,
                                            false => Pixels::ZERO,
                                        };
                                        this.fade_edges(over, under)
                                    })
                                    .child(
                                        self.rows(listing, sections.clone(), cx)
                                            .px_2()
                                            .pt(cx.theme().metrics.pad)
                                            .track_scroll(&self.scroll)
                                            .size_full(),
                                    ),
                            ),
                        )
                    })
                    .when(self.titled, |this| {
                        this.children(self.follow(cx))
                            .children(self.recall(&sections, window, cx))
                    }),
            )
            .children(self.menu(cx))
            .children(self.versions_menu(cx))
    }
}

mod body;
mod interlude;
mod lead;
mod placed;
mod queue;
mod rows;
mod sheet;
mod verse;
mod words;

use verse::*;

pub(crate) use verse::{lyric_row_metrics, lyrics_frame_scale, verse, verse_gap, verse_sizes};
