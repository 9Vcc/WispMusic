//! What the app shows for a search hit, the same on the search page and in the quick search.

use gpui::prelude::*;
use gpui::{AnyElement, App, SharedString, div};
use i18n::t;
use router::{Destination, navigate};
use state::{Hit, Kind, Wisp};
use ui::{
    ActiveTheme as _, Card, InlineLink, InlineLinks, Pinnable, Text, Theme, clock, tabular,
};

use crate::shared::cards;
use crate::shared::cells;
use crate::shared::pins::Pinned as _;

const BULLET: SharedString = SharedString::new_static("·");

/// How a search hit is drawn.
pub(crate) trait HitCard {
    /// The card for the hit, shared by the search page and the quick search so a hit looks and
    /// links the same in both. `compact` is the mixed list, where the subtitle leads with the
    /// kind and a song names its album. The caller decides what a press and the play button do.
    fn card(&self, place: usize, compact: bool, current: bool, cx: &App) -> Card;

    /// The line under the hit's name as plain text.
    fn meta(&self, compact: bool) -> SharedString;

    /// Whether the hit carries the local file badge. A local hit does unless the session plays
    /// local files alone, when every hit is local and the badge would tell nothing apart.
    fn marks_local(&self, cx: &App) -> bool;
}

/// The words for a kind of hit.
pub(crate) trait KindName {
    /// The kind as a noun, such as "Song".
    fn noun(self) -> SharedString;

    /// The kind as the tag a row of the mixed list leads with.
    fn tag(self) -> SharedString;
}

impl HitCard for Hit {
    fn card(&self, place: usize, compact: bool, current: bool, cx: &App) -> Card {
        let theme = cx.theme();
        let local = self.marks_local(cx);
        let meta = subtitle(self, place, compact, theme);
        let card = match self {
            Hit::Song(track) => Card::new(("song", place), track.name.clone())
                .cover(track.cover.clone())
                .fallback("icons/music.svg")
                .when(current, |card| card.tint(theme.primary))
                .when(track.paid, |card| card.paid())
                .when(!track.playable, |card| {
                    card.opacity(0.55).tint(theme.muted_foreground)
                })
                .when(track.explicit, |card| card.explicit())
                .trailing(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(theme.text(Text::Small))
                        .text_color(theme.muted_foreground)
                        .font_features(tabular())
                        .child(clock(track.duration)),
                ),
            Hit::Artist(artist) => Card::new(("artist", place), artist.name.clone())
                .cover(artist.cover.clone())
                .fallback("icons/user.svg")
                .circle()
                .underline(),
            Hit::Album(album) => Card::new(("album", place), album.name.clone())
                .cover(album.cover.clone())
                .fallback("icons/disc-3.svg")
                .underline(),
            Hit::Playlist(list) => Card::new(("playlist", place), list.name.clone())
                .cover(list.cover.clone())
                .fallback("icons/list.svg")
                .underline(),
        };

        cards::marked_local(card, local)
            .meta(meta)
            .when_some(self.pin(), Pinnable::pin)
            .when(compact, Card::tucked)
            // The mixed list tags each row with its kind, which the card's name leaves out.
            .when(compact, |card| card.aria_description(self.kind().noun()))
    }

    fn meta(&self, compact: bool) -> SharedString {
        match self {
            Hit::Song(track) => SharedString::from(track.artists.clone()),
            Hit::Album(album) => SharedString::from(album.artists.clone()),
            Hit::Artist(artist) => match compact {
                true => Kind::Artist.noun(),
                false => held(artist.saved),
            },
            Hit::Playlist(list) => match list.owner.is_empty() {
                true => Kind::Playlist.noun(),
                false => SharedString::from(list.owner.clone()),
            },
        }
    }

    fn marks_local(&self, cx: &App) -> bool {
        Wisp::global(cx).session.read(cx).client().is_some()
            && self.id().is_some_and(music::is_local_id)
    }
}

impl KindName for Kind {
    fn noun(self) -> SharedString {
        match self {
            Kind::Song => t!("kind-song"),
            Kind::Artist => t!("kind-artist"),
            Kind::Album => t!("kind-album"),
            Kind::Playlist => t!("kind-playlist"),
        }
    }

    fn tag(self) -> SharedString {
        let noun = self.noun();
        t!("search-tag", kind = &noun)
    }
}

/// How an artist hit says how many of its songs are saved.
pub(crate) fn held(saved: usize) -> SharedString {
    match saved {
        0 => Kind::Artist.noun(),
        count => t!("search-saved", count = count),
    }
}

/// The line under a hit's name, where every artist, owner and album links to its page.
fn subtitle(hit: &Hit, place: usize, compact: bool, theme: &Theme) -> AnyElement {
    if let (Hit::Album(album), false) = (hit, compact) {
        return cards::released(
            format!("album-artist-{place}"),
            album.year,
            None,
            &album.artist_refs,
            album.artists.clone(),
            theme,
        )
        .into_any_element();
    }

    let muted = theme.muted_foreground;
    let (kind, id, artists, fallback) = match hit {
        Hit::Song(track) => (
            Kind::Song,
            format!("song-artist-{place}"),
            track.artist_refs.clone(),
            track.artists.clone(),
        ),
        Hit::Album(album) => (
            Kind::Album,
            format!("album-artist-{place}"),
            album.artist_refs.clone(),
            album.artists.clone(),
        ),
        Hit::Playlist(list) if !list.owner.is_empty() => (
            Kind::Playlist,
            format!("playlist-owner-{place}"),
            Vec::new(),
            list.owner.clone(),
        ),
        Hit::Artist(_) | Hit::Playlist(_) => {
            return hit.meta(compact).into_any_element();
        }
    };

    let links = cells::artist_links(id, artists, fallback, muted).truncate();
    if !compact {
        return links.into_any_element();
    }

    let album = match hit {
        Hit::Song(track) if !track.album.is_empty() => Some(
            InlineLinks::new(
                format!("song-album-{place}"),
                [InlineLink::new(
                    track.album.clone(),
                    track.album_id.clone().map(Into::into),
                )],
                track.album.clone(),
                muted,
            )
            .truncate()
            .on_click(|id, cx| navigate(Destination::Album(id), cx)),
        ),
        _ => None,
    };

    div()
        .flex()
        .min_w_0()
        .gap_1()
        .child(div().flex_none().child(kind.tag()))
        .child(links)
        .when_some(album, |this, album| {
            this.child(div().flex_none().child(BULLET)).child(album)
        })
        .into_any_element()
}