//! The rows of the lyrics sheet that stand still, each drawn as a cached view of its own, so a
//! frame of the karaoke sweep replays the settled verses rather than building them again.

use std::collections::HashMap;
use std::time::Duration;

use gpui::prelude::*;

use gpui::{AnyElement, App, Entity, Hsla, Pixels, StyleRefinement, WeakEntity, Window};
use state::RomanizationScripts;

use super::Sung;
use super::Touch;

/// Everything one synced line of the sheet draws, worked out by the sheet each frame. Two equal
/// looks of the same sheet draw the same row.
#[derive(Clone)]
pub(super) struct RowLook {
    pub(super) index: usize,
    /// The row of the sheet the line stands at, counting the melody breaks before it.
    pub(super) row: usize,
    /// The revision of the lyrics the look was made from, so a row of a sheet put up since never
    /// replays.
    pub(super) take: u64,
    pub(super) active: bool,
    pub(super) growing: bool,
    pub(super) shrinking: bool,
    /// The departure a verse leaving the lead dims its lanes with.
    pub(super) dimming: Option<u64>,
    pub(super) line_has_ended: bool,
    pub(super) primary_karaoke: bool,
    pub(super) size: Pixels,
    pub(super) tint: Hsla,
    pub(super) paint: Hsla,
    pub(super) sung: Sung,
    /// The hover and press of the line.
    pub(super) touch: Touch,
    /// Whether the voice changed from the line before, which sets the line off by a margin.
    pub(super) traded: bool,
    /// How the lanes under the line come in or go out, by tag, take and whether they animate.
    pub(super) fade: Option<(&'static str, u64, bool)>,
    pub(super) softness: f32,
    pub(super) row_blur: Pixels,
    /// How far the line has come in on a better sheet that rewrote it, 1 once it stands.
    pub(super) shown: f32,
    /// The playback position, for a row whose drawing follows it and `None` for any other.
    pub(super) position: Option<Duration>,
    /// The breathing swell of the line, 1 when it does not breathe.
    pub(super) breath: f32,
    pub(super) verse: Pixels,
    pub(super) lane_size: Pixels,
    pub(super) line_height: Pixels,
    /// The size the rows are measured at, which the wrap plan is made for.
    pub(super) wrap_size: Pixels,
    pub(super) wrap_width: Pixels,
    pub(super) verse_pad: Pixels,
    pub(super) phrase_gap: Pixels,
    pub(super) scripts: Option<RomanizationScripts>,
}

/// A settled line of the sheet drawn as a view of its own, which the sheet embeds cached while
/// the line stands still and builds through `Aside::verse_line` when it renders.
pub(super) struct VerseRow {
    sheet: WeakEntity<super::Aside>,
    look: RowLook,
    /// Whether the look changed since the row last rendered.
    fresh: bool,
}

/// The row views of a sheet, kept from one frame to the next while their lines stay settled.
#[derive(Default)]
pub(super) struct VerseRows {
    views: HashMap<usize, (Entity<VerseRow>, u64)>,
    turn: u64,
}

impl PartialEq for RowLook {
    fn eq(&self, other: &Self) -> bool {
        // A theme changes only together with a refresh of the window, which renders every
        // cached view, so the theme inside `sung` is left out.
        let (a, b) = (&self.sung, &other.sung);
        let sung = a.karaoke == b.karaoke
            && a.lane == b.lane
            && a.scripts == b.scripts
            && a.karaoke_tint == b.karaoke_tint
            && a.rise == b.rise
            && a.rise_steps == b.rise_steps
            && a.swell == b.swell
            && a.off_grid == b.off_grid
            && a.glow == b.glow
            && a.pace == b.pace
            && a.fit == b.fit
            && a.size == b.size
            && a.verse == b.verse
            && a.mirrored == b.mirrored;
        sung && self.index == other.index
            && self.row == other.row
            && self.take == other.take
            && self.active == other.active
            && self.growing == other.growing
            && self.shrinking == other.shrinking
            && self.dimming == other.dimming
            && self.line_has_ended == other.line_has_ended
            && self.primary_karaoke == other.primary_karaoke
            && self.size == other.size
            && self.tint == other.tint
            && self.paint == other.paint
            && self.touch == other.touch
            && self.traded == other.traded
            && self.fade == other.fade
            && self.softness == other.softness
            && self.row_blur == other.row_blur
            && self.shown == other.shown
            && self.position == other.position
            && self.breath == other.breath
            && self.verse == other.verse
            && self.lane_size == other.lane_size
            && self.line_height == other.line_height
            && self.wrap_size == other.wrap_size
            && self.wrap_width == other.wrap_width
            && self.verse_pad == other.verse_pad
            && self.phrase_gap == other.phrase_gap
            && self.scripts == other.scripts
    }
}

impl VerseRows {
    /// Places the row `look` describes as its view, cached at the `height` it was laid out at
    /// last frame, so it replays what it drew then. A row whose look changed since, or that had
    /// no view yet, answers `None` and is built inline by the sheet this frame.
    pub(super) fn place(
        &mut self,
        look: &RowLook,
        height: Pixels,
        sheet: WeakEntity<super::Aside>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let turn = self.turn;
        let (view, changed) = match self.views.get_mut(&look.index) {
            Some((view, drawn)) if *drawn != turn => {
                *drawn = turn;
                let changed = view.update(cx, |view, _| {
                    let changed = view.look != *look;
                    view.look = look.clone();
                    changed
                });
                (view.clone(), changed)
            }
            _ => {
                let view = cx.new(|_| VerseRow::new(sheet, look));
                self.views.insert(look.index, (view.clone(), turn));
                (view, true)
            }
        };
        (!changed).then(|| {
            view.cached(StyleRefinement::default().flex_none().w_full().h(height))
                .movable()
                .into_any_element()
        })
    }

    /// Ends a frame of the sheet, dropping the views of rows it did not place.
    pub(super) fn finish(&mut self) {
        let turn = self.turn;
        self.views.retain(|_, (_, drawn)| *drawn == turn);
        self.turn += 1;
    }
}

impl VerseRow {
    /// The row of `sheet` that `look` describes, not rendered yet.
    pub(super) fn new(sheet: WeakEntity<super::Aside>, look: &RowLook) -> Self {
        Self {
            sheet,
            look: look.clone(),
            fresh: true,
        }
    }
}

impl Render for VerseRow {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        self.fresh = false;
        let Some(sheet) = self.sheet.upgrade() else {
            return gpui::Empty.into_any_element();
        };
        let look = self.look.clone();
        sheet
            .update(cx, |aside, cx| aside.verse_line(&look, window, cx))
            .into_any_element()
    }
}
