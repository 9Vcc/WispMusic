use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, Pixels, Point, Render, ScrollHandle,
    SharedString, WeakEntity, Window, div,
};

use std::{cell::Cell, rc::Rc, time::Duration};

use i18n::t;
use music::{Album, Arrival, Playlist, ReleaseType, Track};
use router::{Destination, navigate};
use state::{
    AppSettings, Collection, Detail, LibraryEvent, Origin, Outcome, Playback, Reorder, Shelf,
    Toasts, Wisp,
};
use ui::{
    ActiveTheme as _, Button, InlineLink, InlineLinks, Menu, Picker, Popovers, Popup, SortAxis,
};
use ui::{
    ColumnSpec, FilterChange, Listing as _, MIN_CONTENT, Pending, Pin, PinKind, Scrollbar,
    TableDelegate, TableEvent, TableState, Text, runtime, total,
};

use crate::shared::menus::{album_menu, playlist_menu};
use crate::shared::trouble;

use crate::chrome::tools::{self, Sliders};
use crate::chrome::{Chrome, Searchable, Toolbar, Tooled};
use crate::shared::album_grid::CardGrid;
use crate::shared::blend::Joined;
use crate::shared::stage::Stage;
use crate::shared::cards;
use crate::shared::cover_viewer::CoverViewer;
use crate::shared::hero::{
    ACTION_GAP, HeroMetaStrip, HeroPlayButton, PageHero, copyright_notices, release_date_label,
};
use crate::shared::page::Page;
use crate::shared::shelves::{Rail, RailSpec};
use crate::shared::table_memory::TableMemory;
use crate::shared::tracks::{
    PlaybackStatus, TrackField, TrackSource, TrackTable as _, Tracks, playback_status,
    playlist_columns,
};

const PINNED: [&str; 1] = ["title"];

enum Saveable {
    Album(Album),
    Playlist(Playlist),
}

struct DetailTracks(Entity<Detail>);

impl Tracks for DetailTracks {
    fn tracks<'a>(&self, cx: &'a App) -> Joined<'a, Track> {
        self.0.read(cx).tracks().into()
    }

    fn is_loading(&self, cx: &App) -> bool {
        self.0.read(cx).is_loading()
    }

    /// As many rows as the header says the album or playlist holds, or a screenful when the
    /// page opened without a header or with a provider that reports no count.
    fn pending(&self, cx: &App) -> Option<Pending> {
        let detail = self.0.read(cx);
        if !detail.is_loading() {
            return None;
        }
        Some(
            match detail.header().map_or(0, |header| header.track_count) {
                0 => Pending::Screen,
                count => Pending::Rows(count as usize),
            },
        )
    }

    /// Your own playlist's songs come in the order its provider says. Anyone else's playlist is
    /// in its curator's order, and an album's never by when they were added.
    fn arrival(&self, cx: &App) -> Option<Arrival> {
        let detail = self.0.read(cx);
        if detail.kind() != Some(Collection::Playlist) || !detail.playlist()?.owned {
            return None;
        }
        let shelf = Shelf::of(detail.id()?);
        Wisp::global(cx)
            .session
            .read(cx)
            .capabilities_of(shelf)
            .playlist_arrival
    }

    /// A provider that lists playlists in the order songs were added dates none of their rows,
    /// so the loading page keeps no room for a Date added column it would drop on arrival.
    fn dates_rows(&self, cx: &App) -> bool {
        let detail = self.0.read(cx);
        if detail.kind() != Some(Collection::Playlist) {
            return true;
        }
        let Some(id) = detail.id() else {
            return true;
        };
        Wisp::global(cx)
            .session
            .read(cx)
            .capabilities_of(Shelf::of(id))
            .playlist_arrival
            .is_none()
    }
}

pub(crate) struct DetailView {
    detail: Entity<Detail>,
    playback: Entity<Playback>,
    playback_status: PlaybackStatus,
    /// The listed duration is reused until the table rebuilds its rows.
    duration: Cell<Option<(u64, Duration)>>,
    width: Pixels,
    scrollbar: Entity<Scrollbar>,
    table: Entity<TableState<TrackSource>>,
    settings: Entity<AppSettings>,
    section: &'static str,
    sorted: Option<String>,
    /// The first row of the run the listener last moved and the tracks on it, kept picked
    /// across rebuilds.
    moved: Option<(usize, Vec<String>)>,
    shown: Option<String>,
    context_menu: Option<Point<Pixels>>,
    cover_viewer: Entity<CoverViewer>,
    toolbar: Entity<Toolbar>,
    popovers: Popovers,
    sliders: Sliders,
    me: WeakEntity<Self>,
}

impl DetailView {
    pub(crate) fn new(
        detail: Entity<Detail>,
        playback: Entity<Playback>,
        columns: &'static [ColumnSpec<TrackField>],
        show_liked: bool,
        section: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = Wisp::global(cx).settings.clone();
        let saved = settings.read(cx).table(section);
        let width = MIN_CONTENT;

        let id = cx.entity_id();
        let scrollbar = cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(id));

        let table = cx.new(|cx| {
            let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(id));
            let source = TrackSource::new(
                columns,
                DetailTracks(detail.clone()),
                playback.clone(),
                playlist_scrollbar,
                cx,
            );
            let source = match show_liked {
                true => source.with_liked(Wisp::global(cx).library.clone()),
                false => source,
            };
            let source = match section == "playlist" {
                true => source.with_playlist(detail.clone()),
                false => source,
            };
            let source = match section == "album" {
                true => source.with_album(detail.clone()),
                false => source,
            };
            let source = source.from({
                let detail = detail.clone();
                move |cx: &App| {
                    let detail = detail.read(cx);
                    match (detail.album(), detail.playlist()) {
                        (Some(album), _) => {
                            Some(Origin::album(album.id.clone()).named(album.name.clone()))
                        }
                        (_, Some(list)) => {
                            Some(Origin::playlist(list.id.clone()).named(list.name.clone()))
                        }
                        _ => None,
                    }
                }
            });
            let source = source.table(cx.weak_entity());
            let mut delegate = TableDelegate::new(source, width, cx).with_column_menu(&PINNED);
            delegate.set_layout(saved, cx);
            TableState::new(delegate, cx).follow(&scrollbar, cx)
        });

        cx.observe(&detail, |this, detail, cx| {
            let shown = detail.read(cx).id().map(str::to_owned);
            if this.shown != shown {
                this.shown = shown;
                this.moved = None;
                this.scrollbar
                    .read(cx)
                    .scroll()
                    .set_offset(gpui::Point::default());
                this.restore_sorting(cx);
                // The rows belong to another detail now, so its filters must not leak across.
                this.table.filter(FilterChange::Reset, cx);
                this.restore_filters(cx);
            }
            this.retune(cx);
            this.rebuild(cx);
            cx.notify();
        })
        .detach();

        let library = Wisp::global(cx).library.clone();
        cx.observe(&library, move |this, _, cx| {
            if show_liked {
                // A favorites filter has to read the rows again to drop a song just unfavorited.
                this.table.update(cx, |table, cx| {
                    match table.delegate().source().favorites_only() {
                        true => table.rebuild(cx),
                        false => table.refresh(cx),
                    }
                });
            }
            cx.notify();
        })
        .detach();

        if section == "playlist" {
            let library = Wisp::global(cx).library.clone();
            cx.subscribe(&library, |_, _, event, cx| {
                let LibraryEvent::PlaylistGone(id) = event else {
                    return;
                };
                let trail = router::trail(cx);
                if trail.read(cx).current() != router::Destination::Playlist(id.clone().into()) {
                    return;
                }
                match trail.read(cx).can_go_back() {
                    true => router::back(cx),
                    false => router::navigate(
                        router::Destination::Library(router::LibraryTab::Playlists),
                        cx,
                    ),
                }
            })
            .detach();
        }

        if section == "album" {
            cx.subscribe(&detail, |_, _, event, cx| {
                let state::DetailEvent::AlbumGone(id) = event;
                if router::trail(cx).read(cx).current()
                    == router::Destination::Album(id.clone().into())
                {
                    router::replace(router::Destination::Library(router::LibraryTab::Albums), cx);
                }
            })
            .detach();
        }

        let chrome = Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();

        let current_playback = playback_status(&playback, cx);
        cx.observe(&playback, |this, playback, cx| {
            let current = playback_status(&playback, cx);
            if this.playback_status == current {
                return;
            }
            this.playback_status = current;
            this.table.update(cx, |table, cx| table.refresh(cx));
            cx.notify();
        })
        .detach();

        cx.subscribe(&table, |this, _, event, cx| match event {
            TableEvent::DoubleClicked(display) => this.table.play(*display, cx),
            TableEvent::Activated(display) => this.table.play_or_toggle(*display, cx),
            TableEvent::Removed => this.table.drop_picked(cx),
            TableEvent::Moved { from, to } => this.move_track(*from, *to, cx),
            TableEvent::MovedMany { rows, gap } => this.move_tracks(rows.clone(), *gap, cx),
            TableEvent::MoveRefused => {
                let key = match this.detail.read(cx).reorder(cx) {
                    Reorder::Ruled => "toast-playlist-reorder-ruled",
                    _ => "toast-playlist-reorder-unsupported",
                };
                Toasts::show(Outcome::Info, key, cx)
            }
            _ => this.persist(cx),
        })
        .detach();

        let cover_viewer = cx.new(CoverViewer::new);
        // The hero cover hides while the viewer shows it, until the cover lands back on it.
        cx.observe(&cover_viewer, |_, _, cx| cx.notify()).detach();

        let me = cx.entity();
        let toolbar = Toolbar::searchable(&me, cx);

        let mut view = Self {
            detail,
            playback,
            playback_status: current_playback,
            duration: Cell::new(None),
            width,
            scrollbar,
            table,
            settings,
            section,
            sorted: None,
            moved: None,
            shown: None,
            context_menu: None,
            cover_viewer,
            toolbar,
            popovers: Popovers::default(),
            sliders: Sliders::default(),
            me: me.downgrade(),
        };
        view.restore_filters(cx);
        view
    }

    fn retune(&mut self, cx: &mut Context<Self>) {
        if self.section != "playlist" {
            return;
        }

        let detail = self.detail.read(cx);
        let blend = detail.playlist().is_some_and(|list| list.blend);
        let shared = detail.tracks().iter().any(|track| track.added_by.is_some());
        let columns = playlist_columns(blend, shared);

        self.table.update(cx, |table, cx| {
            if table.delegate_mut().source_mut().set_columns(columns) {
                table.rebuild(cx);
            }
        });
    }

    /// Deals the Random sort a new order, so a refresh of the page reshuffles it.
    pub(crate) fn reshuffle(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, _| {
            table.delegate_mut().source_mut().reshuffle();
        });
        self.rebuild(cx);
        cx.notify();
    }

    /// Rebuilds the rows with nothing picked, except the rows the listener just moved, which
    /// stay picked while the pick and the tracks are still on them, so the next Alt+arrow or
    /// drag moves them on.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let tracks = self.detail.read(cx).tracks();
        let picked = self.table.read(cx).delegate().picked();
        let moved = self.moved.take().filter(|(at, ids)| {
            picked.iter().copied().eq(*at..at + ids.len())
                && ids.iter().enumerate().all(|(offset, id)| {
                    tracks.get(at + offset).and_then(|track| track.id.as_ref()) == Some(id)
                })
        });
        self.table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.clear_selection();
            if let Some((at, ids)) = &moved {
                delegate.select_span(*at, at + ids.len() - 1);
            }
            table.rebuild(cx);
        });
        self.moved = moved;
    }

    /// Moves a playlist row, and picks it at its new place once the move has started.
    fn move_track(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let started = self
            .detail
            .update(cx, |detail, cx| detail.move_track(from, to, cx));
        if !started {
            return;
        }
        self.keep_moved(to, 1, cx);
    }

    /// Moves a playlist selection, and picks the moved rows at their new place once the move
    /// has started.
    fn move_tracks(&mut self, rows: Vec<usize>, gap: usize, cx: &mut Context<Self>) {
        let landed = self
            .detail
            .update(cx, |detail, cx| detail.move_tracks(&rows, gap, cx));
        if let Some(at) = landed {
            self.keep_moved(at, rows.len(), cx);
        }
    }

    /// Picks the `count` rows that landed at `at` and remembers their tracks, so a rebuild
    /// keeps them picked.
    fn keep_moved(&mut self, at: usize, count: usize, cx: &mut Context<Self>) {
        if count == 0 {
            return;
        }
        let last = at + count - 1;
        let ids = self
            .detail
            .read(cx)
            .tracks()
            .iter()
            .skip(at)
            .take(count)
            .map(|track| track.id.clone())
            .collect::<Option<Vec<_>>>()
            .filter(|ids| ids.len() == count);
        self.moved = ids.map(|ids| (at, ids));
        self.table.update(cx, |table, cx| {
            table.delegate_mut().select_span(at, last);
            cx.notify();
        });
    }

    fn sort_key(&self, cx: &App) -> String {
        match self.detail.read(cx).id() {
            Some(id) if self.section == "playlist" => format!("{}:{id}", self.section),
            _ => self.section.to_owned(),
        }
    }

    fn restore_sorting(&mut self, cx: &mut Context<Self>) {
        let key = self.sort_key(cx);
        if self.sorted.as_deref() == Some(key.as_str()) {
            return;
        }
        self.sorted = Some(key.clone());

        let sorting = self.settings.read(cx).sorting(&key);
        self.table.clone().set_sorting(sorting.flatten(), cx);
    }

    fn persist(&mut self, cx: &mut Context<Self>) {
        let key = self.sort_key(cx);
        let memory = TableMemory {
            layout: self.section,
            sort: &key,
        };
        memory.store(&self.settings, &self.table, cx);
    }

    fn sift(&mut self, change: FilterChange, cx: &mut Context<Self>) {
        self.table.filter(change, cx);
        self.persist(cx);
        cx.notify();
    }

    /// Fills filter axes the storage names for the detail on show. See `LibraryView::restore`.
    fn restore_filters(&mut self, cx: &mut Context<Self>) {
        let key = self.sort_key(cx);
        TableMemory::of(&key).restore(&self.settings, &self.table, cx);
    }

    fn header(&self, window: &mut Window, cx: &Context<Self>) -> PageHero {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let header = self.detail.read(cx).header();
        let kind = header
            .map(|header| header.kind)
            .or_else(|| self.detail.read(cx).kind())
            .unwrap_or(Collection::Album);
        let release = header
            .and_then(|header| header.release)
            .unwrap_or(ReleaseType::Album);
        let title = header
            .map(|header| SharedString::from(header.title.clone()))
            .unwrap_or_default();
        let artist = header.and_then(|header| header.artist.clone());
        let artist_refs = header
            .map(|header| header.artist_refs.clone())
            .unwrap_or_default();
        let owner = header.and_then(|header| header.owner.clone());
        let release_date = header.and_then(|header| header.release_date.as_deref());
        let owner_name = header.and_then(|header| header.owner_name.clone());
        let track_count = header.map(|header| header.track_count).unwrap_or(0);
        let revision = self.table.read(cx).delegate().revision();
        let duration = match self.duration.get() {
            Some((cached, duration)) if cached == revision => duration,
            _ => {
                let listed = self.detail.read(cx).tracks();
                let duration = total(listed.iter().map(|track| track.duration));
                self.duration.set(Some((revision, duration)));
                duration
            }
        };
        let eyebrow = match kind {
            Collection::Playlist => t!("detail-playlist"),
            Collection::Album => i18n::lookup(cards::release_key(release), None),
        };

        let mut strip = HeroMetaStrip::new();
        if let Some(artist) = artist {
            strip = strip.lead(move |color| {
                crate::shared::artist_links::artist_links(
                    "detail-artist",
                    artist_refs,
                    artist,
                    color,
                )
            });
        }
        if let Some(owner) = owner {
            strip = strip.item(
                InlineLinks::new(
                    SharedString::new_static("detail-owner"),
                    [InlineLink::new(owner.name.clone(), Some(owner.id.into()))],
                    owner.name,
                    muted,
                )
                .on_click(|id, cx| navigate(Destination::User(id), cx))
                .truncate(),
            );
        }
        if let Some(release_date) = release_date {
            strip = strip.text(release_date_label(release_date));
        }
        if let Some(owner_name) = owner_name {
            strip = strip.text(owner_name);
        }
        if track_count > 0 {
            strip = strip.text(t!("count-songs", count = track_count));
        }
        if !duration.is_zero() {
            strip = strip.text(runtime(duration));
        }

        let play = HeroPlayButton::listed("play-detail", &self.table, self.playback.clone());
        let shuffle =
            HeroPlayButton::shuffle_listed("shuffle-detail", &self.table, self.playback.clone());
        let menu = self.menu(cx);
        // Buttons whose action the overflow menu also offers fold into it from the right when
        // the row runs out of room, Shuffle first. Play and More always show.
        let mut spare = match menu.is_some() {
            true => {
                let gap = ACTION_GAP.to_pixels(window.rem_size());
                let step = theme.metrics.control + gap;
                let room = PageHero::room(self.width - theme.metrics.inset * 2., window, cx);
                ((room - play.width(window, cx) - step) / step)
                    .floor()
                    .max(0.) as usize
            }
            false => usize::MAX,
        };
        let mut fits = || match spare {
            0 => false,
            _ => {
                spare -= 1;
                true
            }
        };
        let (shuffle, folded) = match fits() {
            true => (Some(shuffle), None),
            false => (None, Some(shuffle.shuffle_item(cx))),
        };
        let library = self.library_button(cx).filter(|_| fits());
        let overflow = menu.map(|menu| {
            Picker::icon("detail-overflow", &self.popovers, "icons/ellipsis.svg")
                .tooltip("common-more")
                .large()
                .filled()
                .left()
                .menu(menu.lead(folded))
        });
        let actions = div()
            .flex()
            .items_center()
            .gap(ACTION_GAP)
            .child(play)
            .children(shuffle)
            .children(library)
            .children(overflow);

        let cover = header.and_then(|header| header.cover.clone());
        let pin = self.detail.read(cx).id().map(|id| {
            let kind = match kind {
                Collection::Album => PinKind::Album,
                Collection::Playlist => PinKind::Playlist,
            };
            Pin::new(kind, id, title.clone()).cover(cover.clone())
        });

        let view = self.me.clone();
        let view_cover = cover.clone().map(|cover| {
            let view = self.me.clone();
            let title = title.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.open_cover_viewer(title.clone(), cover.clone(), cx);
                })
                .ok();
            }
        });
        PageHero::new("detail-hero", title)
            .pending(header.is_none() && self.detail.read(cx).is_loading())
            .pin(pin)
            .when(cover.is_some() && Stage::shown(cx), PageHero::shadowed)
            .cover(cover)
            .cover_away(self.cover_viewer.read(cx).is_open())
            .when_some(view_cover, |hero, on_cover| hero.on_cover_click(on_cover))
            .eyebrow(eyebrow)
            .meta(strip)
            .actions([actions.into_any_element()])
            .drag_start(move |event, window, cx| {
                window.prevent_default();
                view.update(cx, |this, cx| {
                    this.context_menu = Some(event.position);
                    cx.notify();
                })
                .ok();
            })
    }

    /// The hero with its cover washed down to its colours behind it. The banner's room is kept
    /// while the header loads, so the skeleton stands where the hero will, and a header with no
    /// cover goes without.
    fn stage(&self, cx: &Context<Self>) -> Stage {
        let header = self.detail.read(cx).header();
        let cover = header.map(|header| header.cover.clone());
        let stage = Stage::backdrop(&self.scrollbar);
        match cover {
            Some(None) => stage,
            cover => stage.cover(cover.flatten(), None),
        }
    }

    /// Opens the album's or the playlist's `large` cover in the viewer.
    fn open_cover_viewer(&mut self, title: SharedString, large: String, cx: &mut Context<Self>) {
        let owner = self.detail.read(cx).id().map(str::to_owned);
        self.cover_viewer.update(cx, |viewer, cx| {
            viewer.open(owner, title, large, false, cx);
        });
    }

    fn library_button(&self, cx: &App) -> Option<Button> {
        let theme = *cx.theme();
        let library = Wisp::global(cx).library.clone();
        let detail = self.detail.read(cx);
        let id = detail.id()?.to_owned();

        let (target, saved, busy) = match detail.header()?.kind {
            Collection::Album => {
                let album = detail.album()?;
                (
                    Saveable::Album(album.clone()),
                    library.read(cx).saved_album(&album.id),
                    library.read(cx).pending_album(&album.id),
                )
            }
            Collection::Playlist => {
                let known = library.read(cx).playlist(&id).cloned();
                let playlist = known.clone().or_else(|| detail.playlist().cloned())?;
                if playlist.owned {
                    return None;
                }
                (Saveable::Playlist(playlist), known.is_some(), false)
            }
        };

        let heart = Button::new("detail-toggle-library")
            .secondary()
            .icon(match saved {
                true => "icons/heart-filled.svg",
                false => "icons/heart.svg",
            })
            .tooltip(match saved {
                true => "menu-remove-from-library",
                false => "menu-add-to-library",
            })
            .disabled(busy);

        Some(
            match saved {
                true => heart.tint(theme.primary),
                false => heart,
            }
            .on_click(move |_, _, cx| {
                library.update(cx, |library, cx| match &target {
                    // Over a catalogue the heart only unstars, so it is the way back and needs no
                    // toast.
                    Saveable::Album(album)
                        if saved && !library.shape(Shelf::of(&album.id)).is_catalog() =>
                    {
                        library.toggle_album(album.clone(), cx)
                    }
                    Saveable::Album(album) => library.heart_album(album.clone(), cx),
                    Saveable::Playlist(playlist) if saved => {
                        library.remove_playlist_from_library(playlist.id.clone(), cx)
                    }
                    Saveable::Playlist(playlist) => {
                        library.add_playlist_to_library(playlist.clone(), cx)
                    }
                });
            }),
        )
    }

    /// The recommendation rails under the table, on album pages only: related releases,
    /// then similar artists, each shown while its list holds something. While nothing of
    /// either is up yet, a pending releases rail stands in for both.
    fn recommended(
        &self,
        window: &mut Window,
        notify: &Rc<dyn Fn(&mut App)>,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let grid = CardGrid::layout(self.width - cx.theme().metrics.inset * 2., window, cx);
        let card = grid.card;
        let columns = grid.columns.max(1);
        let detail = self.detail.read(cx);
        let Some(album) = detail.album() else {
            return Vec::new();
        };
        let title = match detail.more_by() && !album.artists.is_empty() {
            true => t!("album-more-by", artist = album.artists.clone()),
            false => t!("album-also-like"),
        };
        let filling = detail.is_filling();
        let versions = detail.versions().len();
        let albums = detail.also_like().len();
        let artists = detail.similar().len();
        if versions == 0 && albums == 0 && artists == 0 {
            return match filling {
                true => vec![Rail::pending(title, card, columns, window, cx)],
                false => Vec::new(),
            };
        }

        let mut rails = Vec::new();
        if versions > 0 {
            let opened = self.me.clone();
            let rail = Rail::open(
                self.me.entity_id(),
                ("detail-versions", self.shown.clone()),
                window,
                cx,
            );
            rail.sync(cx);
            rails.push(rail.render(
                RailSpec {
                    tag: "detail-versions",
                    place: 0,
                    title: t!("album-versions"),
                    count: versions,
                    tile: card,
                    columns,
                },
                window,
                cx,
                notify,
                move |position, _, cx| {
                    let Some(view) = opened.upgrade() else {
                        return div().into_any_element();
                    };
                    let held = view.read(cx);
                    let Some(album) = held.detail.read(cx).versions().get(position) else {
                        return div().into_any_element();
                    };
                    let id = SharedString::from(format!("detail-version-{}", album.id));
                    cards::album_card(id, album, &held.playback, cx)
                        .tile(card)
                        .flat()
                        .aria_position_in_set(position + 1)
                        .aria_size_of_set(versions)
                        .into_any_element()
                },
            ));
        }
        if albums > 0 {
            let opened = self.me.clone();
            let rail = Rail::open(
                self.me.entity_id(),
                ("detail-also-like", self.shown.clone()),
                window,
                cx,
            );
            rail.sync(cx);
            rails.push(rail.render(
                RailSpec {
                    tag: "detail-also-like",
                    place: 1,
                    title,
                    count: albums,
                    tile: card,
                    columns,
                },
                window,
                cx,
                notify,
                move |position, _, cx| {
                    let Some(view) = opened.upgrade() else {
                        return div().into_any_element();
                    };
                    let held = view.read(cx);
                    let Some(album) = held.detail.read(cx).also_like().get(position) else {
                        return div().into_any_element();
                    };
                    let id = SharedString::from(format!("detail-also-like-{}", album.id));
                    cards::album_card(id, album, &held.playback, cx)
                        .tile(card)
                        .flat()
                        .aria_position_in_set(position + 1)
                        .aria_size_of_set(albums)
                        .into_any_element()
                },
            ));
        }
        if artists > 0 {
            let opened = self.me.clone();
            let rail = Rail::open(
                self.me.entity_id(),
                ("detail-similar", self.shown.clone()),
                window,
                cx,
            );
            rail.sync(cx);
            rails.push(rail.render(
                RailSpec {
                    tag: "detail-similar",
                    place: 2,
                    title: t!("album-similar-artists"),
                    count: artists,
                    tile: card,
                    columns,
                },
                window,
                cx,
                notify,
                move |position, _, cx| {
                    let Some(view) = opened.upgrade() else {
                        return div().into_any_element();
                    };
                    let held = view.read(cx);
                    let Some(artist) = held.detail.read(cx).similar().get(position) else {
                        return div().into_any_element();
                    };
                    let id = SharedString::from(format!("detail-similar-{}", artist.id));
                    cards::artist_card(id, artist, &held.playback, cx)
                        .tile(card)
                        .flat()
                        .aria_position_in_set(position + 1)
                        .aria_size_of_set(artists)
                        .into_any_element()
                },
            ));
        }
        rails
    }

    /// The album's copyright and label lines under the table, or nothing on a playlist and on
    /// an album whose provider names neither.
    fn notices(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let notices = copyright_notices(self.detail.read(cx).album()?);
        if notices.is_empty() {
            return None;
        }
        Some(
            div()
                .px(theme.metrics.inset)
                .pt_2()
                .flex()
                .flex_col()
                .gap_1()
                .min_w_0()
                .text_size(theme.text(Text::Tiny))
                .text_color(theme.muted_foreground)
                .children(
                    notices
                        .into_iter()
                        .enumerate()
                        .map(|(index, notice)| ui::spoken(("detail-notice", index), notice)),
                )
                .into_any_element(),
        )
    }

    fn menu(&self, cx: &App) -> Option<Menu> {
        let detail = self.detail.read(cx);
        let id = detail.id()?.to_owned();
        let header = detail.header()?;

        Some(match header.kind {
            Collection::Album => {
                let menus = self.table.read(cx).delegate().source().menu();
                album_menu(detail.album()?.clone(), self.playback.clone(), menus, cx)
            }
            Collection::Playlist => {
                let saved = Wisp::global(cx).library.read(cx).playlist(&id).cloned();
                let playlist = saved.or_else(|| detail.playlist().cloned())?;
                playlist_menu(playlist, self.playback.clone(), cx)
            }
        })
    }
}

impl Render for DetailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let detail = self.detail.read(cx);
        let owner = detail.id().map(str::to_owned);
        let cover = detail.header().and_then(|header| header.cover.clone());
        self.cover_viewer.update(cx, |viewer, cx| {
            viewer.close_if_stale(owner.as_deref(), cover.as_deref(), window, cx)
        });
        if let Some(failure) = self.failure(cx) {
            CoverViewer::unseen(&self.cover_viewer, cx);
            return div()
                .id("detail-failure")
                .role(Role::Alert)
                .relative()
                .size_full()
                .child(failure)
                .into_any_element();
        }

        let inset = cx.theme().metrics.inset;
        self.width = Page::table_width(window, cx);

        let context_menu = self.context_menu.and_then(|position| {
            let menu = self.menu(cx)?;
            Some(
                Popup::new(position, menu).on_close(cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                })),
            )
        });

        let weak = cx.entity().downgrade();
        let notify: Rc<dyn Fn(&mut App)> = Rc::new(move |cx: &mut App| {
            weak.update(cx, |_, cx| cx.notify()).ok();
        });
        let rails = self.recommended(window, &notify, cx);

        div()
            .relative()
            .size_full()
            .child(
                Page::new("detail-page", &self.scrollbar)
                    .hold()
                    .pt(inset)
                    .pb(inset)
                    .sticky_header(self.stage(cx), self.header(window, cx), window, cx)
                    .table(&self.table)
                    .children(self.notices(cx))
                    .child(
                        div()
                            .px(inset)
                            .pt_10()
                            .flex()
                            .flex_col()
                            .gap_10()
                            .children(rails),
                    ),
            )
            .when_some(context_menu, |this, menu| this.child(menu))
            .child(self.cover_viewer.clone())
            .into_any_element()
    }
}

impl DetailView {
    /// The page an album or a playlist shows instead of its header and its table when it cannot
    /// be read: the No connection state as soon as the network is gone, whatever rows this page
    /// happens to hold, and the failure of its own load otherwise.
    fn failure(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let detail = self.detail.read(cx);
        detail.id()?;
        let reason = match trouble::unreachable(&detail.id()?, cx) {
            true => None,
            false => Some(self.detail.read(cx).error()?.to_owned()),
        };
        let detail = self.detail.clone();

        Some(
            trouble::lost(
                "detail-lost",
                t!("trouble-not-loaded"),
                reason.as_deref(),
                move |_, _, cx| {
                    detail.update(cx, |detail, cx| detail.reload(cx));
                },
                cx,
            )
            .size_full()
            .into_any_element(),
        )
    }
}

impl Searchable for DetailView {
    fn search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_query(query, cx);
            table.refresh(cx);
        });
        cx.notify();
    }

    fn hint() -> SharedString {
        "filter-album".into()
    }
}

impl DetailView {
    fn sorts(&self, cx: &App) -> Vec<SortAxis> {
        self.table.sortables(cx)
    }

    fn set_sort(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.table.clone().cycle_sort(key, cx);
        cx.notify();
    }
}

impl Tooled for DetailView {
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
                self.sorts(cx),
                move |key, cx| {
                    sorted.update(cx, |view, cx| view.set_sort(key, cx)).ok();
                },
                cx,
            ),
        ]
    }
}
