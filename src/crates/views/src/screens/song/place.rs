//! Where a song stands on its album, as its page lists the songs around it.

use std::ops::Range;
use std::rc::Rc;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, Entity, MouseDownEvent, SharedString, Window, div, px};
use i18n::t;
use music::Track;
use router::Destination;
use state::{Origin, Playback};
use ui::{ActiveTheme as _, Button, Tails as _, Text, clock, tabular};

use crate::shared::track_card::{ContextHandler, StartHandler, TrackCard};

/// The longest album the list shows whole.
const WHOLE: usize = 14;
/// How many songs of a longer album the list shows around the open one, which stands in their
/// middle unless it is near either end.
const SHOWN: usize = 9;

/// The songs of an album around one of them, which is marked, under a heading that opens the
/// album. A song plays the album from itself, so the queue runs on as it would from the album's
/// own page.
#[derive(IntoElement)]
pub(crate) struct Place {
    tracks: Rc<Vec<Track>>,
    /// Where the open song stands among `tracks`.
    at: usize,
    album: String,
    name: SharedString,
    playback: Entity<Playback>,
    on_context_menu: Option<ContextHandler>,
}

impl Place {
    pub(crate) fn new(
        tracks: Rc<Vec<Track>>,
        at: usize,
        album: String,
        name: impl Into<SharedString>,
        playback: Entity<Playback>,
    ) -> Self {
        Self {
            tracks,
            at,
            album,
            name: name.into(),
            playback,
            on_context_menu: None,
        }
    }

    /// Runs `handler` on a right click of a song, with its place on the album.
    pub(crate) fn on_context_menu(
        mut self,
        handler: impl Fn(usize, &MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_context_menu = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Place {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let pad = theme.metrics.pad;
        let title = t!("song-on-album", album = self.name.as_ref());
        let start: StartHandler = {
            let tracks = self.tracks.clone();
            let playback = self.playback.clone();
            let origin = Origin::album(self.album.clone()).named(self.name.clone());
            Rc::new(move |place: usize, cx: &mut App| {
                playback.update(cx, |playback, cx| {
                    playback.start(tracks.as_ref().clone(), place, Some(origin.clone()), cx)
                });
            })
        };
        let full = Destination::Album(self.album.clone().into());
        let shown = shown(self.at, self.tracks.len());
        let cut = shown.len() < self.tracks.len();
        let rows = shown.map(|place| {
            let track = &self.tracks[place];
            let number = match track.track_number {
                0 => place + 1,
                number => number as usize,
            };
            let card = TrackCard::new(
                "song-place",
                place,
                self.tracks.clone(),
                self.playback.clone(),
            )
            .detailed(true)
            .context(self.on_context_menu.clone())
            .start(Some(start.clone()))
            .render(cx)
            .chosen(place == self.at);
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_w_0()
                .child(
                    div()
                        .w(px(24.))
                        .flex_none()
                        .text_right()
                        .font_features(tabular())
                        .text_size(theme.text(Text::Small))
                        .text_color(theme.muted_foreground)
                        .child(number.to_string()),
                )
                .child(div().flex_1().min_w_0().child(card))
                .child(
                    div()
                        .flex_none()
                        .font_features(tabular())
                        .text_size(theme.text(Text::Small))
                        .text_color(theme.muted_foreground)
                        .child(clock(track.duration)),
                )
        });

        div()
            .id("song-place")
            .role(Role::Group)
            .aria_label(title.clone())
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .min_w_0()
                    .pb_3()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .tails()
                            .text_size(theme.text(Text::Small))
                            .text_color(theme.muted_foreground)
                            .child(title),
                    )
                    .child(
                        Button::new("song-view-album")
                            .ghost()
                            .small()
                            .icon("icons/external-link.svg")
                            .label(t!("song-view-album"))
                            .on_click({
                                let full = full.clone();
                                move |_, _, cx| router::navigate(full.clone(), cx)
                            }),
                    ),
            )
            .child(div().flex().flex_col().gap_1().mx(-pad).children(rows))
            .when(cut, |this| {
                // as wide as the rows, with its label under the heading
                let button = Button::new("song-place-album")
                    .label(t!("song-show-full-album"))
                    .trailing("icons/chevron-right.svg")
                    .small()
                    .ghost()
                    .row()
                    .px(pad)
                    .on_click(move |_, _, cx| router::navigate(full.clone(), cx));
                this.child(div().mx(-pad).pt_2().child(button))
            })
    }
}

/// Which of `count` songs the list shows for the one at `at`: all of them up to [`WHOLE`], else the
/// [`SHOWN`] around it.
fn shown(at: usize, count: usize) -> Range<usize> {
    if count <= WHOLE {
        return 0..count;
    }
    let start = at.saturating_sub(SHOWN / 2).min(count - SHOWN);
    start..start + SHOWN
}

#[cfg(test)]
mod tests {
    use super::{SHOWN, WHOLE, shown};

    #[test]
    fn a_short_album_shows_whole() {
        assert_eq!(shown(5, WHOLE), 0..WHOLE);
        assert_eq!(shown(0, 1), 0..1);
    }

    #[test]
    fn a_long_album_shows_the_songs_around_the_open_one() {
        assert_eq!(shown(10, 30), 6..15);
        assert_eq!(shown(1, 30), 0..SHOWN);
        assert_eq!(shown(29, 30), 30 - SHOWN..30);
    }
}
