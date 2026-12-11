use gpui::{App, Hsla, MouseDownEvent, SharedString, Window};
use music::SavedArtist;
use router::{Destination, navigate};
use state::{Peek, Spot, Wisp};
use ui::{InlineLink, InlineLinks, Pin, PinKind};

use crate::shared::ahead::rest;
use crate::shared::menus::{CardMenu, Item};

/// The artist links a row shows, each opening its artist's page and carrying its menu.
pub(crate) fn artist_links(
    id: impl Into<SharedString>,
    artists: Vec<music::ArtistRef>,
    fallback: impl Into<SharedString>,
    color: Hsla,
) -> InlineLinks {
    linked(
        id,
        artists
            .into_iter()
            .map(|artist| InlineLink::new(artist.name, artist.id.map(Into::into))),
        fallback,
        color,
    )
}

/// The click, right-click and pin every artist name carries, for links a caller built itself,
/// such as one that resolves a provider without artist ids by name.
pub(crate) fn linked(
    id: impl Into<SharedString>,
    links: impl IntoIterator<Item = InlineLink>,
    fallback: impl Into<SharedString>,
    color: Hsla,
) -> InlineLinks {
    InlineLinks::new(id, links, fallback, color)
        .on_click(|id, cx| navigate(Destination::Artist(id), cx))
        .on_rest(|id, resting, cx| rest(Peek::Artist(id.to_string()), Spot::Link, resting, cx))
        .on_secondary(artist_menu_at)
        .pin_with(|link, cx| {
            let id = link.value.as_deref()?;
            let library = Wisp::global(cx).library.read(cx);
            let cover = library.artist(id).and_then(|artist| artist.cover.clone());
            Some(Pin::new(PinKind::Artist, id, link.label.as_ref()).cover(cover))
        })
}

/// Opens an artist's menu where the pointer is, for a right click on the artist's name.
fn artist_menu_at(link: &InlineLink, event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
    let Some(id) = link.value.as_deref() else {
        return;
    };
    let wisp = Wisp::global(cx);
    let artist = wisp
        .library
        .read(cx)
        .artist(id)
        .cloned()
        .unwrap_or_else(|| SavedArtist {
            id: id.to_owned(),
            name: link.label.to_string(),
            ..SavedArtist::default()
        });
    let playback = wisp.playback.clone();
    CardMenu::opener(Item::Artist(artist), playback)(event, window, cx);
}
