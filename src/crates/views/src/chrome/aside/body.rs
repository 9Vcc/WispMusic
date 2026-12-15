//! The scroller of a lyrics sheet as a view of its own, so the sheet standing still replays
//! rather than rebuilding its rows, while anything that moves draws again.

use gpui::prelude::*;
use gpui::{Context, WeakEntity, Window};

use super::Aside;

/// Draws the sheet from the state its aside holds, through `Aside::build_sheet`.
pub(super) struct SheetBody {
    pub(super) sheet: WeakEntity<Aside>,
}

impl Render for SheetBody {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.sheet.upgrade() {
            Some(sheet) => sheet.update(cx, |sheet, cx| sheet.build_sheet(window, cx)),
            None => gpui::Empty.into_any_element(),
        }
    }
}
