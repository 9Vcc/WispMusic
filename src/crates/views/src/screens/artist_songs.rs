use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, Render, ScrollHandle, SharedString, WeakEntity, Window, div,
};
use std::cell::Cell;
use std::time::Duration;

use i18n::t;
use music::{ArtistRef, Track};
use router::{Destination, amend};
use state::{ArtistSongs, Origin, Playback, Wisp};
use ui::{
    ActiveTheme as _, FilterChange, Label, Listing as _, MIN_CONTENT, Pending, Popovers, Scrollbar,
    TableDelegate, TableEvent, TableState, runtime, total,
};

use crate::chrome::tools::{self, Sliders};
use crate::chrome::{Chrome, Searchable, Toolbar, Tooled};
use crate::shared::blend::Joined;
use crate::shared::hero::{HeroMetaStrip, HeroPlayButton, PageHero};
use crate::shared::page::Page;
use crate::shared::stage::Stage;
use crate::shared::tracks::{
    PlaybackStatus, TrackSource, TrackTable as _, Tracks, artist_columns, playback_status,
};
use crate::shared::trouble;

const FAVORITES: &str = "filter-favorites";

struct AllTracks(Entity<ArtistSongs>);

impl Tracks for AllTracks {
    fn tracks<'a>(&self, cx: &'a App) -> Joined<'a, Track> {
        self.0.read(cx).songs().into()
    }

    fn is_loading(&self, cx: &App) -> bool {
        let songs = self.0.read(cx);
        songs.is_loading() && songs.songs().is_empty()
    }

    fn pending(&self, cx: &App) -> Option<Pending> {
        self.is_loading(cx).then_some(Pending::Screen)
    }
}

/// The page that lists every song of an artist. The favorites link of the artist page opens it
/// with its Favorites only filter on.
pub(crate) struct ArtistSongsView {
    songs: Entity<ArtistSongs>,
    playback: Entity<Playback>,
    playback_status: PlaybackStatus,
    /// The listed duration is reused until the table rebuilds its rows.
    duration: Cell<Option<(u64, Duration)>>,
    table: Entity<TableState<TrackSource>>,
    scrollbar: Entity<Scrollbar>,
    toolbar: Entity<Toolbar>,
    popovers: Popovers,
    sliders: Sliders,
    /// The songs as the table last had them, by id.
    listed: Vec<Option<String>>,
    me: WeakEntity<Self>,
}

impl ArtistSongsView {
    pub(crate) fn new(
        songs: Entity<ArtistSongs>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let wisp = Wisp::global(cx);
        let library = wisp.library.clone();
        let playcounts = wisp.session.read(cx).capabilities().playcounts;

        let id = cx.entity_id();
        let scrollbar = cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(id));
        let table = cx.new(|cx| {
            let menu = cx.new(|_| Scrollbar::inset().watching(id));
            let named = songs.clone();
            let source = TrackSource::new(
                artist_columns(playcounts),
                AllTracks(songs.clone()),
                playback.clone(),
                menu,
                cx,
            )
            .with_liked(library.clone())
            .with_artist(move |cx| Some(named.read(cx).artist()?.name.clone()))
            .from({
                let songs = songs.clone();
                move |cx: &App| {
                    let songs = songs.read(cx);
                    let name = songs.artist()?.name.clone();
                    Some(Origin::artist(songs.id()?.to_owned()).named(name))
                }
            })
            .table(cx.weak_entity());
            let mut delegate = TableDelegate::new(source, MIN_CONTENT, cx).with_column_menu(&["title"]);
            delegate.set_limit(None, cx);
            TableState::new(delegate, cx).follow(&scrollbar, cx)
        });

        cx.observe(&songs, |this, songs, cx| {
            // the table marks rows by their place, so a mark goes once another song may stand there
            let listed = songs.read(cx).songs();
            let moved = !this
                .listed
                .iter()
                .eq(listed.iter().take(this.listed.len()).map(|song| &song.id));
            this.listed = listed.iter().map(|song| song.id.clone()).collect();
            if moved {
                this.table.deselect(cx);
            }
            this.table.rebuild(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&library, |this, _, cx| {
            // the favorites filter has to read the rows again to drop a song just unfavorited
            this.table.update(cx, |table, cx| {
                match table.delegate().source().favorites_only() {
                    true => table.rebuild(cx),
                    false => table.refresh(cx),
                }
            });
            cx.notify();
        })
        .detach();
        let chrome = Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();
        let current_playback = playback_status(&playback, cx);
        cx.observe(&playback, |this, playback, cx| {
            let current = playback_status(&playback, cx);
            if this.playback_status == current {
                return;
            }
            this.playback_status = current;
            this.table.refresh(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&table, |this, _, event, cx| match event {
            TableEvent::DoubleClicked(display) => this.table.play(*display, cx),
            TableEvent::Activated(display) => this.table.play_or_toggle(*display, cx),
            TableEvent::Removed => this.table.drop_picked(cx),
            _ => {}
        })
        .detach();

        let me = cx.entity();
        let toolbar = Toolbar::searchable(&me, cx);
        Self {
            songs,
            playback,
            playback_status: current_playback,
            duration: Cell::new(None),
            table,
            scrollbar,
            toolbar,
            popovers: Popovers::default(),
            sliders: Sliders::default(),
            listed: Vec::new(),
            me: me.downgrade(),
        }
    }

    /// Lists the songs of the artist `id`, the text form its route carries, from the top.
    /// `favorites` sets whether the list starts narrowed down to those.
    pub(crate) fn open(&mut self, id: &str, favorites: bool, cx: &mut Context<Self>) {
        let other = self.songs.read(cx).id() != Some(id);
        let narrowed = self.table.read(cx).delegate().source().favorites_only();
        if other || narrowed != favorites {
            self.scrollbar
                .read(cx)
                .scroll()
                .set_offset(gpui::Point::default());
        }
        if other {
            self.table.filter(FilterChange::Reset, cx);
        }
        self.table
            .filter(FilterChange::Flag(FAVORITES, favorites), cx);
        self.songs
            .update(cx, |songs, cx| songs.open(id, favorites, cx));
        cx.notify();
    }

    fn header(&self, cx: &App) -> PageHero {
        let songs = self.songs.read(cx);
        let artist = songs.artist();
        let delegate = self.table.read(cx).delegate();
        let source = delegate.source();
        let favorites = source.favorites_only();

        let mut strip = HeroMetaStrip::new();
        if let (Some(artist), Some(id)) = (artist, songs.id()) {
            let name = artist.name.clone();
            let link = ArtistRef {
                name: name.clone(),
                id: Some(id.to_owned()),
                channel: false,
            };
            strip = strip.item(crate::shared::artist_links::artist_links(
                "artist-songs-artist",
                vec![link],
                name,
                cx.theme().muted_foreground,
            ));
        }
        // the favorites are here from the start, and nobody knows how many songs there are until
        // they are all read
        if favorites || !songs.is_loading() {
            let kept = delegate.kept();
            let count = kept.len();
            let revision = delegate.revision();
            let duration = match self.duration.get() {
                Some((cached, duration)) if cached == revision => duration,
                _ => {
                    let duration = total(
                        kept.iter()
                            .filter_map(|&row| source.peek(row, cx))
                            .map(|track| track.duration),
                    );
                    self.duration.set(Some((revision, duration)));
                    duration
                }
            };
            strip = strip.text(t!("count-songs", count = count));
            if !duration.is_zero() {
                strip = strip.text(runtime(duration));
            }
        }

        let play = HeroPlayButton::listed("play-artist-songs", &self.table, self.playback.clone());
        let shuffle = HeroPlayButton::shuffle_listed(
            "shuffle-artist-songs",
            &self.table,
            self.playback.clone(),
        );
        let cover = songs.cover().map(str::to_owned);
        PageHero::new(
            "artist-songs-hero",
            match favorites {
                true => t!("artist-favorite-songs"),
                false => t!("nav-songs"),
            },
        )
        .pending(artist.is_none() && songs.is_loading())
        .when(cover.is_some() && Stage::shown(cx), PageHero::shadowed)
        .cover(cover)
        .fallback("icons/music.svg")
        .meta(strip)
        .actions([play.into_any_element(), shuffle.into_any_element()])
    }

    /// What closes the list: that the songs could not be read or that there is nothing to show.
    fn footing(&self, cx: &App) -> Option<AnyElement> {
        let songs = self.songs.read(cx);
        let rows = self.table.row_count(cx);
        let favorites = self.table.read(cx).delegate().source().favorites_only();
        if songs.is_loading() {
            return None;
        }
        let note = match (songs.error().is_some(), rows) {
            (true, _) if !favorites => t!("trouble-not-loaded"),
            (_, 0) if favorites && !songs.has_favorites() => t!("library-no-songs"),
            (_, 0) if self.table.filtering(cx) => t!("library-no-matches"),
            (_, 0) => t!("artist-popular-empty"),
            _ => return None,
        };
        Some(
            Label::new(note)
                .vacant()
                .status("artist-songs-note")
                .into_any_element(),
        )
    }

    /// The state that fills the page when nothing of the artist can be read. Opening the page
    /// again is the retry.
    fn failure(&self, cx: &App) -> Option<AnyElement> {
        let songs = self.songs.read(cx);
        let id = songs.id()?;
        let favorites = self.table.read(cx).delegate().source().favorites_only();
        let reason = match trouble::unreachable(id, cx) {
            true => None,
            // the favorites come from the library, so none of them is no failure
            false if songs.songs().is_empty() && !favorites => Some(songs.error()?.to_owned()),
            false => return None,
        };
        let (id, songs) = (id.to_owned(), self.songs.clone());
        Some(
            trouble::lost(
                "artist-songs-lost",
                t!("trouble-not-loaded"),
                reason.as_deref(),
                move |_, _, cx| songs.update(cx, |songs, cx| songs.open(&id, favorites, cx)),
                cx,
            )
            .size_full()
            .into_any_element(),
        )
    }

    fn sift(&mut self, change: FilterChange, cx: &mut Context<Self>) {
        self.table.filter(change, cx);
        let favorites = self.table.read(cx).delegate().source().favorites_only();
        self.songs
            .update(cx, |songs, cx| songs.narrow(favorites, cx));
        // the route names the favorites filter, so coming back to the page keeps it as it is
        if let Some(id) = self.songs.read(cx).id() {
            amend(
                Destination::ArtistSongs {
                    id: SharedString::from(id.to_owned()),
                    favorites,
                },
                cx,
            );
        }
        cx.notify();
    }

    fn set_sort(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.table.clone().cycle_sort(key, cx);
        cx.notify();
    }
}

impl Render for ArtistSongsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(failure) = self.failure(cx) {
            return div()
                .id("artist-songs-failure")
                .role(Role::Alert)
                .size_full()
                .child(failure)
                .into_any_element();
        }
        let inset = cx.theme().metrics.inset;
        let songs = self.songs.read(cx);
        let cover = songs.cover().map(str::to_owned);
        let stage = match cover.is_some() || songs.is_painting() {
            true => Stage::backdrop(&self.scrollbar).cover(cover, None),
            false => Stage::backdrop(&self.scrollbar),
        };
        Page::new("artist-songs-page", &self.scrollbar)
            .pt(inset)
            .pb(inset)
            .sticky_header(stage, self.header(cx), window, cx)
            .table(&self.table)
            .children(self.footing(cx))
            .into_any_element()
    }
}

impl Searchable for ArtistSongsView {
    fn search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_query(query, cx);
            table.refresh(cx);
        });
        cx.notify();
    }

    fn hint() -> SharedString {
        "filter-artist-songs".into()
    }
}

impl Tooled for ArtistSongsView {
    fn toolbar(&self) -> Entity<Toolbar> {
        self.toolbar.clone()
    }

    fn tools(&self, cx: &App) -> Vec<AnyElement> {
        let sifted = self.me.clone();
        let sorted = self.me.clone();
        vec![
            tools::filters(
                &self.popovers,
                &self.sliders,
                self.table.filters(cx),
                move |change, cx| {
                    sifted.update(cx, |view, cx| view.sift(change, cx)).ok();
                },
                cx,
            ),
            tools::sorts(
                &self.popovers,
                self.table.sortables(cx),
                move |key, cx| {
                    sorted.update(cx, |view, cx| view.set_sort(key, cx)).ok();
                },
                cx,
            ),
        ]
    }
}
