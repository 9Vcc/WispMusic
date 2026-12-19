//! What the listener has to do with a song, as its page tells them.

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, FontWeight, SharedString, Window, div};
use i18n::t;
use music::Track;
use state::Wisp;
use ui::{ActiveTheme as _, Text};

use super::rail::Rail;
use crate::shared::format::{relative_stamp, stamp};

/// How often the listener played a song and when last, as far as their history goes, and when
/// they liked it.
#[derive(IntoElement)]
pub(crate) struct Yours {
    plays: Option<(usize, i64)>,
    liked: Option<i64>,
}

impl Yours {
    /// What the listener has to do with the song `track`, of which the history holds `plays`.
    /// `None` for a song they neither played nor kept in any way.
    pub(crate) fn of(track: &Track, plays: Option<(usize, i64)>, cx: &App) -> Option<Self> {
        let id = track.id.as_deref()?;
        let liked = Wisp::global(cx).library.read(cx).track_saved_at(id);
        (plays.is_some() || liked.is_some()).then_some(Self { plays, liked })
    }
}

impl RenderOnce for Yours {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let line = window.line_height();
        let caption = |id: &'static str, text: SharedString| {
            div()
                .id(id)
                .role(Role::Label)
                .aria_value(text.clone())
                .min_w_0()
                .text_size(theme.text(Text::Small))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let said = |id: &'static str, text: SharedString| {
            div()
                .id(id)
                .role(Role::Label)
                .aria_value(text.clone())
                .font_weight(FontWeight::MEDIUM)
                .child(text)
        };
        let fact = |icon: &'static str| {
            div().flex().gap_3().min_w_0().child(
                div().flex().flex_none().items_center().h(line).child(
                    gpui::svg()
                        .size(theme.text(Text::Body))
                        .path(icons::path(icon))
                        .text_color(theme.muted_foreground),
                ),
            )
        };
        let lines = || div().flex().flex_col().flex_1().min_w_0();

        let plays = self.plays.map(|(count, last)| {
            fact("icons/play.svg").child(
                lines()
                    .child(said("song-yours-plays", t!("song-yours-plays", count = count)))
                    .child(caption("song-yours-last", relative_stamp(Some(last)))),
            )
        });
        let liked = self.liked.map(|at| {
            let date = stamp(Some(at));
            fact("icons/heart.svg").child(lines().child(said(
                "song-yours-liked",
                t!("song-yours-liked", date = date.as_ref()),
            )))
        });

        div()
            .id("song-yours")
            .role(Role::Group)
            .aria_label(t!("song-yours"))
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .pb_3()
                    .child(Rail::head("song-yours-heading", t!("song-yours"))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(plays)
                    .children(liked),
            )
    }
}
