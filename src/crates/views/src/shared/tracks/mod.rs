mod columns;
mod sieve;
mod sort;

use i18n::t;
use std::cell::RefCell;
use std::hash::{BuildHasher as _, DefaultHasher, Hash as _, Hasher as _, RandomState};
use std::rc::Rc;
use ui::{ActiveTheme as _, Filter, FilterChange, FlagAxis, Offer, RangeAxis, Unit};

use crate::shared::menus::{Item, ItemMenu, TrackColumns};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement as _,
    SharedString, Styled as _, WeakEntity,
};
use music::{Album, Arrival, ArtistRef, Track};
use router::Destination;
use state::{
    Detail, History, Library, Origin, Playback, Reorder, Shelf, Wisp,
};
use ui::{
    Button, Cell, ColumnSpec, Menu, Metrics, Pending, Pin, Playing, ROW_GROUP, RowMoves, Scrollbar,
    Sort, TableSource, TableState,
};

use crate::shared::blend::{Joined, Reach};
use crate::shared::cells;
use crate::shared::pins::{Pinned as _, origin_tag};

pub(crate) use columns::{
    HISTORY_COLUMNS, LIBRARY_COLUMNS, SONGS_COLUMNS, TrackField, album_columns, artist_columns,
    playlist_columns,
};
pub(crate) use sieve::TrackSieve;
pub(crate) use sort::initial;

use sort::hits;

/// How strongly an unsaved track's heart shows on its row.
const SETTLED: f32 = 0.5;

/// The current track, its `Playback::control` and its queue origin. A screen keeps the last
/// status and redraws only when it changes, including a move between collections of the same song.
pub(crate) type PlaybackStatus = (Option<String>, Option<bool>, Option<Origin>);

pub(crate) fn playback_status(playback: &Entity<Playback>, cx: &App) -> PlaybackStatus {
    let playback = playback.read(cx);
    let track = playback.track().and_then(|track| track.id.clone());
    (track, playback.control(), playback.origin(cx).cloned())
}
pub(crate) trait Tracks: 'static {
    fn tracks<'a>(&self, cx: &'a App) -> Joined<'a, Track>;
    fn is_loading(&self, cx: &App) -> bool;

    /// The skeleton rows the table draws before the first tracks arrive. A list that leaves
    /// the default fills the viewport with them while it loads.
    fn pending(&self, cx: &App) -> Option<Pending> {
        self.is_loading(cx).then_some(Pending::Screen)
    }

    /// The order the rows were added in, for a list with no date on each row. None for a list
    /// that has dates or comes in some other order.
    fn arrival(&self, _cx: &App) -> Option<Arrival> {
        None
    }

    /// Whether rows of this list can carry a Date added at all, asked while it has no rows yet.
    fn dates_rows(&self, _cx: &App) -> bool {
        true
    }

    /// When a row was added, as the Date added column shows and sorts it. A list may leave out
    /// a date the track carries when its neighbours from the same provider have none.
    fn added_at(&self, track: &Track, _cx: &App) -> Option<i64> {
        track.added_at
    }
}

/// What a track table answers and does about its songs. Display rows are positions in the
/// order the table shows, after sorting, filtering and searching. A search only finds songs,
/// so the queue a play starts is every song the filters keep, in the order shown.
pub(crate) trait TrackTable {
    /// The first song in the queue that can play, if any can.
    fn first_playable(&self, cx: &App) -> Option<usize>;
    /// Whether the queue a play from this table starts holds the song `id`.
    fn holds(&self, id: &str, cx: &App) -> bool;
    /// Where playback started from this table says it came from.
    fn whence(&self, cx: &App) -> Option<Origin>;
    /// The songs the filters keep in display order, the queue a play from this table starts.
    fn ordered(&self, cx: &App) -> Vec<Track>;
    /// Starts the queue from the song on display row `display`. A row that cannot play while
    /// the network is gone stays inert, with its tooltip saying why.
    fn play(&self, display: usize, cx: &mut App);
    /// Pauses or resumes when `display` is the song already playing, and plays it otherwise.
    fn play_or_toggle(&self, display: usize, cx: &mut App);
    /// Drops every picked row. See `drop_picked_if`.
    fn drop_picked(&self, cx: &mut App) {
        self.drop_picked_if(|_| true, cx);
    }
    /// Drops the picked rows that `keep` holds to, and leaves the rest of the pick alone.
    fn drop_picked_if(&self, keep: impl Fn(&Track) -> bool, cx: &mut App);
}

impl TrackTable for Entity<TableState<TrackSource>> {
    fn first_playable(&self, cx: &App) -> Option<usize> {
        let state = self.read(cx);
        let delegate = state.delegate();
        let source = delegate.source();

        delegate
            .kept()
            .iter()
            .position(|&row| source.peek(row, cx).is_some_and(|track| track.playable))
    }

    fn holds(&self, id: &str, cx: &App) -> bool {
        let state = self.read(cx);
        let delegate = state.delegate();
        let source = delegate.source();

        delegate.kept().iter().any(|&row| {
            source
                .peek(row, cx)
                .is_some_and(|track| track.id.as_deref() == Some(id))
        })
    }

    fn whence(&self, cx: &App) -> Option<Origin> {
        self.read(cx).delegate().source().whence(cx)
    }

    fn ordered(&self, cx: &App) -> Vec<Track> {
        queue(self, None, cx).0
    }

    fn play(&self, display: usize, cx: &mut App) {
        let row = self.read(cx).delegate().row(display);
        let (queued, start) = queue(self, Some(row), cx);
        let Some(start) = start else {
            return;
        };
        let playback = self.read(cx).delegate().source().playback.clone();
        // A row that cannot play while the network is gone stays inert, with its tooltip
        // saying why.
        let unreachable = queued
            .get(start)
            .and_then(|track| playback.read(cx).unreachable_reason(track, cx));
        if unreachable.is_some() {
            return;
        }
        let from = self.whence(cx);
        playback.update(cx, |playback, cx| playback.start(queued, start, from, cx));
    }

    fn play_or_toggle(&self, display: usize, cx: &mut App) {
        let (track, playback) = {
            let state = self.read(cx);
            let delegate = state.delegate();
            let source = delegate.source();
            (
                source.peek(delegate.row(display), cx).cloned(),
                source.playback.clone(),
            )
        };
        let Some(track) = track.filter(|track| track.playable) else {
            return;
        };
        let current = playback.read(cx).track();
        let same = current.and_then(|track| track.id.as_deref()) == track.id.as_deref();
        match same {
            true => playback.update(cx, |playback, cx| playback.toggle_play(cx)),
            false => self.play(display, cx),
        }
    }

    fn drop_picked_if(&self, keep: impl Fn(&Track) -> bool, cx: &mut App) {
        let rows = self.read(cx).delegate().picked();
        if rows.is_empty() {
            return;
        }
        let (tracks, playlist, history) = {
            let state = self.read(cx);
            let source = state.delegate().source();
            let tracks: Vec<Track> = rows
                .iter()
                .filter_map(|&row| source.at(row, cx))
                .filter(|track| keep(track))
                .collect();
            (tracks, source.playlist.clone(), source.history.clone())
        };
        if tracks.is_empty() {
            return;
        }
        forget(&tracks, playlist.as_ref(), history.as_ref(), cx);
        self.update(cx, |table, cx| {
            table.delegate_mut().clear_selection();
            cx.notify();
        });
    }
}

/// The songs the filters keep in display order, and where among them the song on source row
/// `picked` sits. A search that hides some of them leaves them in the queue.
fn queue(
    table: &Entity<TableState<TrackSource>>,
    picked: Option<usize>,
    cx: &App,
) -> (Vec<Track>, Option<usize>) {
    let state = table.read(cx);
    let delegate = state.delegate();
    let source = delegate.source();

    let mut start = None;
    let mut tracks = Vec::with_capacity(delegate.kept().len());
    for &row in delegate.kept() {
        let Some(track) = source.at(row, cx) else {
            continue;
        };
        if start.is_none() && picked == Some(row) {
            start = Some(tracks.len());
        }
        tracks.push(track);
    }
    (tracks, start)
}

fn forget(
    tracks: &[Track],
    playlist: Option<&Entity<Detail>>,
    history: Option<&Entity<History>>,
    cx: &mut App,
) {
    if let Some(detail) = playlist {
        let ids: Vec<String> = tracks.iter().filter_map(|track| track.id.clone()).collect();
        if !ids.is_empty() {
            detail.update(cx, |detail, cx| detail.remove_tracks_from_playlist(ids, cx));
        }
        return;
    }
    if let Some(history) = history {
        history.update(cx, |history, cx| {
            for track in tracks {
                history.remove(track, cx);
            }
        });
        return;
    }
    let library = Wisp::global(cx).library.clone();
    library.update(cx, |library, cx| {
        library.save_tracks(tracks.to_vec(), false, cx)
    });
}

type Whence = Rc<dyn Fn(&App) -> Option<Origin>>;
type Named = Rc<dyn Fn(&App) -> Option<String>>;

pub(crate) struct TrackSource {
    columns: &'static [ColumnSpec<TrackField>],
    whence: Option<Whence>,
    provider: Rc<dyn Tracks>,
    playback: Entity<Playback>,
    is_liked: Option<Entity<Library>>,
    /// Whether the rows are the library's own, both shelves of it, and only a catalog shelf's
    /// rows carry hearts.
    shelved: bool,
    /// The shelf the Local only or Streaming only filter keeps the library rows to.
    reach: Reach,
    album: Option<Entity<Detail>>,
    playlist: Option<Entity<Detail>>,
    /// Names the artist whose page lists the tracks, whose name the rows leave out.
    artist: Option<Named>,
    history: Option<Entity<History>>,
    menu: ItemMenu,
    table: Option<WeakEntity<TableState<TrackSource>>>,
    sieve: TrackSieve,
    spread: RefCell<Option<Spread>>,
    /// The first row the playing track sits on, kept for the rows and the track it was found for.
    playing: RefCell<Option<(Stamp, String, Option<usize>)>>,
    /// Keys the Random sort, so the shuffle holds still until the page is opened again or
    /// refreshed.
    seed: RandomState,
}

struct Spread {
    stamp: usize,
    extent: Option<(f32, f32)>,
}

/// What tells one list of rows from another without reading them all: how many there are,
/// where the first and the last sit and what their ids hash to. A list that is replaced, grows,
/// shrinks or takes a new first or last row reads differently.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    rows: usize,
    first: *const Track,
    last: *const Track,
    ends: u64,
}

impl Stamp {
    fn of(tracks: Joined<'_, Track>) -> Self {
        let first = tracks.first();
        let last = tracks.get(tracks.len().saturating_sub(1));
        let mut hasher = DefaultHasher::new();
        first.map(|track| &track.id).hash(&mut hasher);
        last.map(|track| &track.id).hash(&mut hasher);
        let at = |track: Option<&Track>| track.map_or(std::ptr::null(), std::ptr::from_ref);
        Self {
            rows: tracks.len(),
            first: at(first),
            last: at(last),
            ends: hasher.finish(),
        }
    }
}

/// What the number at the head of a row counts.
#[derive(Clone, Copy, PartialEq)]
enum Numbering {
    /// The row's place in the list, for anything that is not an album in order.
    Listing,
    /// The track's own number on the album.
    Track,
    /// The track's number behind its disc, for an album that spans more than one.
    Disc,
}

/// The disc a track sits on. Providers disagree on what an absent disc tag means, so a
/// single-disc album reads as disc one either way.
fn disc(track: &Track) -> u32 {
    track.disc_number.max(1)
}

impl TrackSource {
    /// Deals the Random sort a new order, which the next rebuild of the table puts on screen.
    pub(crate) fn reshuffle(&mut self) {
        self.seed = RandomState::new();
    }

    pub(crate) fn new(
        columns: &'static [ColumnSpec<TrackField>],
        provider: impl Tracks,
        playback: Entity<Playback>,
        playlist_scrollbar: Entity<Scrollbar>,
        cx: &mut App,
    ) -> Self {
        Self {
            columns,
            whence: None,
            provider: Rc::new(provider),
            playback,
            is_liked: None,
            shelved: false,
            reach: Reach::default(),
            album: None,
            playlist: None,
            artist: None,
            history: None,
            menu: ItemMenu::new(playlist_scrollbar, cx),
            table: None,
            sieve: TrackSieve::default(),
            spread: RefCell::new(None),
            playing: RefCell::new(None),
            seed: RandomState::new(),
        }
    }

    pub(crate) fn set_columns(&mut self, columns: &'static [ColumnSpec<TrackField>]) -> bool {
        let changed = !std::ptr::eq(self.columns.as_ptr(), columns.as_ptr());
        self.columns = columns;
        changed
    }

    /// The shortest and longest track in the whole list, `None` only when the list is empty.
    /// The span deliberately ignores the sieve and the search, so narrowing the table can never
    /// shrink the slider that did the narrowing and leave the user with no way back.
    pub(crate) fn extent(&self, cx: &App) -> Option<(f32, f32)> {
        let tracks = self.provider.tracks(cx);
        let stamp = tracks.len();
        if let Some(spread) = self.spread.borrow().as_ref()
            && spread.stamp == stamp
        {
            return spread.extent;
        }

        let mut low = f32::MAX;
        let mut high = f32::MIN;
        for track in tracks {
            let seconds = track.duration.as_secs_f32();
            low = low.min(seconds);
            high = high.max(seconds);
        }
        let extent = (low <= high).then_some((low, high));
        *self.spread.borrow_mut() = Some(Spread { stamp, extent });

        extent
    }

    // resolved when play starts
    pub(crate) fn from(mut self, whence: impl Fn(&App) -> Option<Origin> + 'static) -> Self {
        self.whence = Some(Rc::new(whence));
        self
    }

    pub(crate) fn whence(&self, cx: &App) -> Option<Origin> {
        self.whence.as_ref().and_then(|whence| whence(cx))
    }

    /// The origin tag a song dragged from this table carries, for a move. A song its playlist
    /// holds more than once stays a copy, since the provider would take out every copy and the
    /// Undo would bring back one.
    fn origin_tag(&self, track: &Track, tracks: Joined<'_, Track>, cx: &App) -> Option<String> {
        let origin = self.whence(cx)?;
        let once = origin.whence != state::Whence::Playlist
            || tracks.iter().filter(|other| other.id == track.id).count() == 1;
        once.then(|| origin_tag(&origin)).flatten()
    }

    pub(crate) fn table(mut self, table: WeakEntity<TableState<TrackSource>>) -> Self {
        self.table = Some(table);
        self
    }

    pub(crate) fn with_liked(mut self, library: Entity<Library>) -> Self {
        self.is_liked = Some(library);
        self
    }

    /// Marks the rows as the library's own. A shelf listing more than its favorites gets hearts
    /// and a favorites filter, and the Local only and Streaming only filters are offered. Needs
    /// `with_liked`, which supplies the library these ask.
    pub(crate) fn shelved(mut self) -> Self {
        self.shelved = true;
        self
    }

    /// Whether the table badges its local tracks, which only a library page that mixes both
    /// shelves does, see `Reach::marks_local`.
    pub(crate) fn marks_local(&self, cx: &App) -> bool {
        self.shelved && self.reach.marks_local(self.provider.tracks(cx).mixed())
    }

    /// Whether a library row of `shelf` sits among more than the favorites, so its heart says
    /// something.
    fn catalog(&self, shelf: Shelf, cx: &App) -> bool {
        match (self.shelved, &self.is_liked) {
            (true, Some(library)) => library.read(cx).shape(shelf).is_catalog(),
            _ => false,
        }
    }

    /// Whether any shelf with songs listed here is a catalog, so a favorites filter has
    /// something to drop.
    /// Whether a favorites filter has something to drop. An album or a playlist can hold songs
    /// that are not favorites on any shelf, and a library page only when a catalog shelf has
    /// songs listed here.
    fn starrable(&self, cx: &App) -> bool {
        let Some(library) = self.is_liked.as_ref() else {
            return false;
        };
        if !self.shelved {
            return self.album.is_some() || self.playlist.is_some() || self.artist.is_some();
        }
        let library = library.read(cx);
        [Shelf::Streaming, Shelf::Local].into_iter().any(|shelf| {
            library.shape(shelf).is_catalog() && !library.state(shelf).tracks().is_empty()
        })
    }

    /// How the rows of this table are numbered. A catalog shelf holds only the files it was
    /// given, so an album there is numbered by each track's own place in it and a missing file
    /// leaves a gap.
    fn numbering(&self, cx: &App) -> Numbering {
        let Some(id) = self.album.as_ref().and_then(|album| album.read(cx).id()) else {
            return Numbering::Listing;
        };
        let tracks = self.provider.tracks(cx);
        let first = tracks.first().map(disc);
        if tracks.iter().any(|track| Some(disc(track)) != first) {
            return Numbering::Disc;
        }
        if !Wisp::global(cx)
            .library
            .read(cx)
            .shape(Shelf::of(id))
            .is_catalog()
        {
            return Numbering::Listing;
        }
        Numbering::Track
    }

    /// The label a row rests at, or `None` to let the cell count the rows.
    fn number(&self, track: &Track, sectioned: bool, cx: &App) -> Option<SharedString> {
        if track.track_number == 0 {
            return None;
        }

        match self.numbering(cx) {
            Numbering::Listing => None,
            Numbering::Track => Some(track.track_number.to_string().into()),
            Numbering::Disc if sectioned => Some(track.track_number.to_string().into()),
            Numbering::Disc => Some(format!("{}.{}", disc(track), track.track_number).into()),
        }
    }

    /// Whether the Favorites only filter is on, so a change to the favorites changes the rows.
    pub(crate) fn favorites_only(&self) -> bool {
        self.sieve.favorites
    }

    fn starred(&self, track: &Track, cx: &App) -> bool {
        match (&self.is_liked, track.id.as_deref()) {
            (Some(library), Some(id)) => library.read(cx).saved(id),
            _ => false,
        }
    }

    /// Whether every filter but Favorites only keeps the track.
    fn kept(&self, track: &Track, _cx: &App) -> bool {
        if !self.sieve.keeps(track) {
            return false;
        }
        let id = track.id.as_deref();
        if self.reach.active() && !id.is_some_and(|id| self.reach.keeps(id)) {
            return false;
        }
        true
    }

    /// How the menu lists Favorites only, which drops the tracks that are no favorites.
    fn favorites_offer(&self, cx: &App) -> Offer {
        if self.sieve.favorites {
            return Offer::Active;
        }
        let tracks = self.provider.tracks(cx);
        let unstarred = tracks.iter().filter(|track| !self.starred(track, cx));
        Offer::over(unstarred, |track| self.kept(track, cx))
    }

    /// The day the listener favorited a track, when the library knows it.
    fn liked_at(&self, track: &Track, cx: &App) -> Option<i64> {
        let (Some(library), Some(id)) = (&self.is_liked, track.id.as_deref()) else {
            return None;
        };
        library.read(cx).track_saved_at(id)
    }

    pub(crate) fn with_playlist(mut self, detail: Entity<Detail>) -> Self {
        self.playlist = Some(detail);
        self
    }

    pub(crate) fn with_album(mut self, detail: Entity<Detail>) -> Self {
        self.album = Some(detail);
        self
    }

    /// Marks the rows as the songs of one artist, whose name `named` gives once it is known.
    pub(crate) fn with_artist(mut self, named: impl Fn(&App) -> Option<String> + 'static) -> Self {
        self.artist = Some(Rc::new(named));
        self
    }

    pub(crate) fn with_history(mut self, history: Entity<History>) -> Self {
        self.history = Some(history);
        self
    }

    fn artist_cell(&self, cell: &Cell<TrackField>, track: &Track, color: Hsla) -> AnyElement {
        cells::ArtistsCell::new(
            cell,
            track.artist_refs.clone(),
            track.artists.clone(),
            color,
        )
        .into_any_element()
    }

    /// The album's name, which opens the album and, right-clicked, the album's own menu.
    fn album_cell(
        &self,
        cell: &Cell<TrackField>,
        track: &Track,
        color: Hsla,
        cx: &App,
    ) -> AnyElement {
        let Some(id) = track.album_id.clone() else {
            return cells::TextCell::dimmed(cell, track.album.clone(), color).into_any_element();
        };
        let album = Wisp::global(cx)
            .library
            .read(cx)
            .album(&id)
            .cloned()
            .unwrap_or_else(|| Album {
                id: id.clone(),
                name: track.album.clone(),
                artists: track.album_artist.clone(),
                cover: track.cover.clone(),
                ..Album::default()
            });

        cells::LinkCell::new(
            cell,
            "album",
            track.album.clone(),
            color,
            Destination::Album(id.into()),
        )
        .menu(Item::Album(album))
        .into_any_element()
    }

    /// Whether a row can start playback now, which a track that has to be streamed cannot while
    /// the network is gone.
    fn plays_now(&self, track: &Track, cx: &App) -> bool {
        track.playable
            && self
                .playback
                .read(cx)
                .unreachable_reason(track, cx)
                .is_none()
    }

    fn index_cell(&self, cell: &Cell<TrackField>, track: &Track, cx: &App) -> AnyElement {
        let playing = self.now_playing(cell.row, cx);
        let playable = self.plays_now(track, cx);
        let number = self.number(track, cell.sectioned, cx);
        let mut index = cells::IndexCell::new(cell)
            .playing(playing)
            .playable(playable);
        if let Some(number) = number {
            index = index.number(number);
        }
        if playable {
            let playback = self.playback.clone();
            let source = self.provider.clone();
            let at = cell.row;
            let preload: cells::Tap = Box::new(move |cx| {
                let Some(track) = source.tracks(cx).get(at).cloned() else {
                    return;
                };
                playback.update(cx, |playback, _| playback.preload(&track));
            });
            index = index.preload(preload);
            let provider = self.provider.clone();
            let table = self.table.clone();
            let whence = self.whence.clone();
            let row = cell.row;
            index = index.toggles(&self.playback, move |playback, cx| {
                let from = whence.as_ref().and_then(|whence| whence(cx));
                match table.as_ref().and_then(|table| table.upgrade()) {
                    Some(table) => {
                        if let (queued, Some(start)) = queue(&table, Some(row), cx) {
                            playback.start(queued, start, from, cx);
                        }
                    }
                    None => playback.start(provider.tracks(cx).to_vec(), row, from, cx),
                }
            });
        }
        index.into_any_element()
    }

    fn title_cell(
        &self,
        cell: &Cell<TrackField>,
        track: &Track,
        color: Option<Hsla>,
        detail: Hsla,
        cx: &App,
    ) -> AnyElement {
        let mut title = cells::TitleCell::new(cell, track.name.clone());
        if let Some(color) = color {
            title = title.color(color);
        }
        if track.explicit {
            title = title.explicit(t!("song-explicit"));
        }
        if track.paid {
            title = title.paid(t!("song-paid"));
        }
        if self.names_artists(cell, track, cx) {
            title = title.under(cells::ArtistsUnder::new(
                track.artist_refs.clone(),
                track.artists.clone(),
                detail,
                cx.theme(),
            ));
        }
        if self.marks_local(cx)
            && track.id.as_deref().is_some_and(|id| Shelf::of(id).local())
        {
            title = title.status(cells::LocalBadge::new(cell.row));
        }
        if let Some(liked) = self.liked_button(cell, track, cx) {
            title = title.liked(liked);
        }
        title.into_any_element()
    }

    /// Whether the title names the track's artists under it. An album page has no artist column
    /// and names them only on a track whose artists differ from the album's. Any other table names
    /// them once it folded its artist column, unless they are the artist whose page it is.
    fn names_artists(&self, cell: &Cell<TrackField>, track: &Track, cx: &App) -> bool {
        let shown = match self.album.is_some() {
            true => true,
            false => cell.carries == Some(TrackField::Artists),
        };
        shown && !track.artists.is_empty() && !self.credits_page_artists(track, cx)
    }

    /// Whether a track credits exactly the artists its page is about, an album's own artists or the
    /// artist whose page lists it, so naming them on its row would only repeat the page.
    fn credits_page_artists(&self, track: &Track, cx: &App) -> bool {
        match (&self.album, &self.artist) {
            (Some(album), _) => {
                let Some(header) = album.read(cx).header() else {
                    return false;
                };
                if header.artist_refs.is_empty() || track.artist_refs.is_empty() {
                    header
                        .artist
                        .as_deref()
                        .is_some_and(|artist| same_name(artist, &track.artists))
                } else {
                    same_credit(&header.artist_refs, &track.artist_refs)
                }
            }
            (None, Some(named)) => {
                let Some(name) = named(cx) else {
                    return false;
                };
                if track.artist_refs.is_empty() {
                    same_name(&name, &track.artists)
                } else {
                    track
                        .artist_refs
                        .iter()
                        .all(|artist| same_name(&artist.name, &name))
                }
            }
            (None, None) => false,
        }
    }

    fn liked_button(&self, cell: &Cell<TrackField>, track: &Track, cx: &App) -> Option<AnyElement> {
        let library = self.is_liked.as_ref()?;
        let id = track.id.clone()?;
        // on a saved shelf every listed track is a favorite, so the heart would say nothing
        if self.shelved && !self.catalog(Shelf::of(&id), cx) {
            return None;
        }
        let theme = *cx.theme();
        let state = library.read(cx);
        let saved = state.saved(&id);
        let pending = state.pending(&id);
        let library = library.clone();
        let source = self.provider.clone();
        let at = cell.row;
        // Every album opens in the same screen, so a button keyed by its row would carry the
        // last album's heart over and play a swap from it.
        let key = (ElementId::from("toggle-liked-track"), id);

        Some(
            Button::new(key)
                .ghost()
                .backgroundless()
                .small()
                .icon(match saved {
                    true => "icons/heart-filled.svg",
                    false => "icons/heart.svg",
                })
                .tooltip(match saved {
                    true => "menu-remove-from-library",
                    false => "menu-add-to-library",
                })
                .tint(match saved {
                    true => theme.primary,
                    false => theme.muted_foreground.opacity(SETTLED),
                })
                .when(!saved, |this| {
                    this.invisible()
                        .group_hover(ROW_GROUP, |style| style.visible())
                })
                .disabled(pending)
                .on_click(move |_, _, cx| {
                    let Some(track) = source.tracks(cx).get(at).cloned() else {
                        return;
                    };
                    library.update(cx, |library, cx| library.toggle(track, cx));
                })
                .into_any_element(),
        )
    }

    /// The row's `Playback::control` when it holds the current track. A track listed twice
    /// counts only at its first row.
    pub(crate) fn now_playing(&self, row: usize, cx: &App) -> Option<bool> {
        let (sole, playing) = self.current_row(cx)?;
        (sole == row).then_some(playing)
    }

    /// The first row the current track sits on, and whether it is playing locally or remotely.
    fn current_row(&self, cx: &App) -> Option<(usize, bool)> {
        let playback = self.playback.read(cx);
        let current = playback.track()?.id.as_deref()?;
        let playing = playback.control()?;
        let tracks = self.provider.tracks(cx);
        // where the playing track first sits is found once per list, and found again once a
        // reorder in place has put another track there
        let stamp = Stamp::of(tracks);
        let kept = self
            .playing
            .borrow()
            .as_ref()
            .filter(|(seen, id, _)| *seen == stamp && id.as_str() == current)
            .map(|(_, _, sole)| *sole)
            .filter(|sole| {
                sole.and_then(|sole| tracks.get(sole))
                    .is_none_or(|track| track.id.as_deref() == Some(current))
            });
        let sole = match kept {
            Some(sole) => sole,
            None => {
                let sole = tracks
                    .iter()
                    .position(|track| track.id.as_deref() == Some(current));
                *self.playing.borrow_mut() = Some((stamp, current.to_owned(), sole));
                sole
            }
        }?;

        Some((sole, playing))
    }

    pub(crate) fn at(&self, row: usize, cx: &App) -> Option<Track> {
        self.provider.tracks(cx).get(row).cloned()
    }

    pub(crate) fn peek<'a>(&self, row: usize, cx: &'a App) -> Option<&'a Track> {
        self.provider.tracks(cx).get(row)
    }

    pub(crate) fn menu(&self) -> &ItemMenu {
        &self.menu
    }
}

impl TableSource for TrackSource {
    type Field = TrackField;

    fn columns(&self) -> &'static [ColumnSpec<TrackField>] {
        self.columns
    }

    fn rows(&self, cx: &App) -> usize {
        self.provider.tracks(cx).len()
    }

    /// A list that comes in the order it was added shows no Date added column, even once a
    /// song added here has been stamped with today's date.
    fn populated(&self, field: TrackField, rows: &[usize], cx: &App) -> bool {
        if field == TrackField::AddedAt && self.provider.arrival(cx).is_some() {
            return false;
        }
        if field == TrackField::Random {
            return false;
        }
        if rows.is_empty() {
            return match field {
                TrackField::AddedAt => self.provider.dates_rows(cx),
                TrackField::LikedAt => false,
                _ => true,
            };
        }

        let tracks = self.provider.tracks(cx);
        let mut shown = rows.iter().filter_map(|&row| tracks.get(row));
        match field {
            TrackField::Artists => shown.any(|track| !track.artists.is_empty()),
            TrackField::Album => shown.any(|track| !track.album.is_empty()),
            TrackField::Genre => shown.any(|track| !track.tags.is_empty()),
            TrackField::AddedAt => shown.any(|track| self.provider.added_at(track, cx).is_some()),
            TrackField::LikedAt => shown.any(|track| self.liked_at(track, cx).is_some()),
            TrackField::PlayedAt => shown.any(|track| track.added_at.is_some()),
            TrackField::AddedBy => shown.any(|track| track.added_by.is_some()),
            TrackField::Plays => shown.any(|track| track.playcount.is_some()),
            _ => true,
        }
    }

    fn directed(&self, field: TrackField) -> bool {
        field != TrackField::Random
    }

    /// A list that comes in the order it was added sorts by Date added through that order.
    fn sorts_by(&self, field: TrackField, populated: bool, cx: &App) -> bool {
        match field {
            TrackField::Random => true,
            TrackField::AddedAt if self.provider.arrival(cx).is_some() => true,
            _ => populated,
        }
    }

    fn matches(&self, row: usize, query: &str, cx: &App) -> bool {
        self.peek(row, cx).is_some_and(|track| {
            self.kept(track, cx)
                && (!self.sieve.favorites || self.starred(track, cx))
                && hits(track, query)
        })
    }

    fn filter_axes(&self, cx: &App) -> Vec<Filter> {
        let duration = self.extent(cx).map(|bounds| {
            Filter::Range(
                RangeAxis {
                    key: "filter-duration",
                    label: t!("filter-duration"),
                    bounds,
                    value: self.sieve.duration.unwrap_or(bounds),
                    unit: Unit::Clock,
                    values: None,
                }
                .clamped(),
            )
        });

        let mut axes: Vec<Filter> = duration.into_iter().collect();
        axes.push(Filter::Flag(FlagAxis {
            key: "filter-hide-explicit",
            label: t!("filter-hide-explicit"),
            on: self.sieve.hide_explicit,
            offer: Offer::Active,
        }));
        if self.starrable(cx) {
            axes.push(Filter::Flag(FlagAxis {
                key: "filter-favorites",
                label: t!("filter-favorites"),
                on: self.sieve.favorites,
                offer: self.favorites_offer(cx),
            }));
        }
        if self.shelved {
            axes.extend(self.reach.axes(self.provider.tracks(cx).mixed()));
        }
        axes
    }

    fn filter(&mut self, change: FilterChange, _cx: &App) -> bool {
        if self.reach.filter(&change) {
            return true;
        }
        match change {
            FilterChange::Range("filter-duration", value) => {
                self.sieve.duration = Some(value);
                true
            }
            FilterChange::Flag("filter-hide-explicit", value) => {
                self.sieve.hide_explicit = value;
                true
            }
            FilterChange::Flag("filter-favorites", value) => {
                self.sieve.favorites = value;
                true
            }
            FilterChange::Reset => {
                self.sieve = Default::default();
                self.reach = Reach::default();
                true
            }
            _ => false,
        }
    }

    fn filtered(&self, _cx: &App) -> bool {
        self.sieve.active() || self.reach.active()
    }

    fn playing(&self, row: usize, cx: &App) -> bool {
        self.now_playing(row, cx).is_some()
    }

    fn playing_rows(&self, cx: &App) -> Playing {
        Playing::One(self.current_row(cx).map(|(sole, _)| sole))
    }

    fn is_loading(&self, cx: &App) -> bool {
        self.provider.is_loading(cx)
    }

    /// Why a track that has to be streamed cannot play while the network is gone, in the words
    /// of the toast picking it would raise.
    fn tip(&self, row: usize, cx: &App) -> Option<SharedString> {
        let track = self.provider.tracks(cx).get(row)?;
        let reason = self.playback.read(cx).unreachable_reason(track, cx)?;
        Some(i18n::lookup(reason.key(), None))
    }

    fn pending(&self, cx: &App) -> Option<Pending> {
        self.provider.pending(cx)
    }

    /// The track's title and artists, which is what a screen reader announces for its row.
    fn name(&self, row: usize, cx: &App) -> Option<SharedString> {
        let track = self.provider.tracks(cx).get(row)?;
        Some(match track.artists.is_empty() {
            true => SharedString::from(track.name.clone()),
            false => t!(
                "track-row-name",
                title = track.name.as_str(),
                artists = track.artists.as_str()
            ),
        })
    }

    fn row_key(&self, row: usize, cx: &App) -> Option<SharedString> {
        let id = self.provider.tracks(cx).get(row)?.id.clone()?;
        Some(id.into())
    }

    fn pin(&self, row: usize, cx: &App) -> Option<Pin> {
        let tracks = self.provider.tracks(cx);
        let track = tracks.get(row)?;
        Some(track.pin()?.origin(self.origin_tag(track, tracks, cx)))
    }

    fn cell(&self, cell: Cell<TrackField>, cx: &mut App) -> AnyElement {
        let muted = cx.theme().muted_foreground;

        let Some(track) = self.provider.tracks(cx).get(cell.row) else {
            return cells::blank(&cell);
        };

        if cell.field == TrackField::Index {
            return self.index_cell(&cell, track, cx);
        }
        let faded = muted.opacity(0.5);
        let (title, detail) = match self.plays_now(track, cx) {
            true => (None, muted),
            false => (Some(faded), faded),
        };

        match cell.field {
            TrackField::Cover => {
                cells::ArtworkCell::new(&cell, track.cover.clone()).into_any_element()
            }
            TrackField::Title => self.title_cell(&cell, track, title, detail, cx),
            TrackField::Artists => self.artist_cell(&cell, track, detail),
            TrackField::Album => self.album_cell(&cell, track, detail, cx),
            TrackField::Genre => {
                cells::TextCell::dimmed(&cell, track.tags.join(", "), detail).into_any_element()
            }
            TrackField::AddedAt => cells::credited(
                &cell,
                track.added_by.as_deref(),
                crate::shared::format::stamp(self.provider.added_at(track, cx)),
                detail,
            ),
            TrackField::LikedAt => cells::TextCell::dimmed(
                &cell,
                crate::shared::format::stamp(self.liked_at(track, cx)),
                detail,
            )
            .into_any_element(),
            TrackField::AddedBy => match track.added_by.as_deref() {
                Some(added) => cells::added_by(&cell, added, detail),
                None => cells::blank(&cell),
            },
            TrackField::PlayedAt => cells::TextCell::dimmed(
                &cell,
                crate::shared::format::relative_stamp(track.added_at),
                detail,
            )
            .into_any_element(),
            TrackField::Plays => cells::TextCell::dimmed(
                &cell,
                track.playcount.map(crate::shared::format::count).unwrap_or_default(),
                detail,
            )
            .into_any_element(),
            TrackField::Duration => cells::TextCell::length(&cell, track.duration)
                .color(detail)
                .into_any_element(),
            TrackField::Index | TrackField::Random => cells::blank(&cell),
        }
    }

    fn picking(&self) -> bool {
        true
    }

    /// A track list keeps one row height whether or not its artists sit under the titles, so
    /// turning the artist column on or narrowing the window never resizes the rows. Compact rows
    /// keep the artists in their column and stand one line tall, except on an album page, which
    /// has no artist column and names a guest artist under the title.
    fn tall(&self, metrics: &Metrics) -> bool {
        metrics.stacks || self.album.is_some()
    }

    fn context_menu(&self, rows: &[usize], visible: &[TrackField], cx: &App) -> Option<Menu> {
        let tracks: Vec<Track> = rows.iter().filter_map(|&row| self.at(row, cx)).collect();
        if tracks.is_empty() {
            return None;
        }
        let columns = match Wisp::global(cx).settings.read(cx).adaptive_menu() {
            true => TrackColumns {
                album: visible.contains(&TrackField::Album),
                artists: visible.contains(&TrackField::Artists),
            },
            false => TrackColumns::default(),
        };
        if let Some(history) = &self.history {
            return Some(
                self.menu
                    .for_history_tracks(&tracks, history.clone(), columns, cx),
            );
        }
        Some(match (&self.album, &self.playlist) {
            (Some(detail), _) => {
                let id = detail.read(cx).id()?;
                self.menu.for_album_tracks(&tracks, id, columns, cx)
            }
            (_, Some(detail)) => {
                self.menu
                    .for_playlist_tracks(&tracks, detail.clone(), columns, cx)
            }
            (None, None) => self.menu.for_table_tracks(&tracks, columns, cx),
        })
    }

    /// A playlist's rows move when its provider keeps the order, and are refused with a
    /// message when the playlist is the listener's but the provider keeps none.
    fn row_moves(&self, cx: &App) -> RowMoves {
        let Some(detail) = &self.playlist else {
            return RowMoves::Off;
        };
        match detail.read(cx).reorder(cx) {
            Reorder::On => RowMoves::On,
            Reorder::Unsupported | Reorder::Ruled => RowMoves::Refused,
            Reorder::Off => RowMoves::Off,
        }
    }

    fn context_menu_will_open(&self, _rows: &[usize], cx: &App) {
        self.menu.reset(cx);
    }

    /// Reads the track list and its order of arrival once, and each row's key once, rather
    /// than through the library on every comparison.
    fn sort(&self, field: TrackField, direction: Sort, rows: &mut [usize], cx: &App) {
        let tracks = self.provider.tracks(cx);
        match (field, self.provider.arrival(cx)) {
            (TrackField::AddedAt, Some(arrival)) => sort::by_arrival(arrival, direction, rows),
            (TrackField::AddedAt, None) => sort::ranked(rows, direction, |row| {
                tracks
                    .get(row)
                    .and_then(|track| self.provider.added_at(track, cx))
            }),
            (TrackField::Random, _) => {
                // a track with no id has nothing steady to hash, so its row stands in for one
                rows.sort_by_cached_key(|&row| {
                    let id = tracks.get(row).map(|track| &track.id);
                    self.seed
                        .hash_one((id, id.is_some_and(Option::is_none).then_some(row)))
                })
            }
            (TrackField::LikedAt, _) => sort::ranked(rows, direction, |row| {
                tracks.get(row).and_then(|track| self.liked_at(track, cx))
            }),
            _ => sort::by_field(tracks, field, direction, rows),
        }
    }

    fn group(&self, field: TrackField, row: usize, cx: &App) -> Option<SharedString> {
        sort::group(self.provider.tracks(cx), field, row)
    }

    /// An album that spans more than one disc sections its tracks by disc.
    fn section(&self, row: usize, cx: &App) -> Option<u32> {
        match self.numbering(cx) {
            Numbering::Disc => self.provider.tracks(cx).get(row).map(disc),
            _ => None,
        }
    }

    fn heading(&self, section: u32, _cx: &App) -> SharedString {
        t!("album-disc", number = section)
    }

    fn heading_icon(&self) -> Option<&'static str> {
        Some("icons/disc-3.svg")
    }
}

/// Whether two names match regardless of capitalisation, without allocating for ASCII names.
fn same_name(left: &str, right: &str) -> bool {
    match (left.is_ascii(), right.is_ascii()) {
        (true, true) => left.eq_ignore_ascii_case(right),
        _ => left.to_lowercase() == right.to_lowercase(),
    }
}

/// Whether two credits name the same artists, regardless of order and capitalisation.
fn same_credit(left: &[ArtistRef], right: &[ArtistRef]) -> bool {
    let covered = |from: &[ArtistRef], by: &[ArtistRef]| {
        from.iter()
            .all(|artist| by.iter().any(|other| same_name(&artist.name, &other.name)))
    };
    covered(left, right) && covered(right, left)
}

#[cfg(test)]
mod fixture {
    use std::time::Duration;

    use music::Track;

    pub(super) fn track(seconds: u64, explicit: bool, playable: bool) -> Track {
        Track {
            id: Some("id".to_owned()),
            playable,
            duration: Duration::from_secs(seconds),
            explicit,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use music::ArtistRef;

    use super::*;

    fn artist(name: &str) -> ArtistRef {
        ArtistRef {
            name: name.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn credits_compare_regardless_of_order_and_capitalisation() {
        let left = [artist("Alpha"), artist("Beta")];
        let right = [artist("beta"), artist("ALPHA")];
        assert!(same_credit(&left, &right));
        assert!(same_credit(&left, &[artist("Alpha"), artist("Alpha"), artist("Beta")]));
        assert!(!same_credit(&left, &[artist("Alpha")]));
        assert!(!same_credit(&left, &[artist("Alpha"), artist("Gamma")]));
    }

    #[test]
    fn names_match_without_allocating_and_support_unicode_case() {
        assert!(same_name("Artist", "artist"));
        assert!(same_name("Ärtist", "ärTIST"));
        assert!(!same_name("artist", "artists"));
        assert!(!same_name("", "artist"));
        assert!(same_name("", ""));
    }
}
