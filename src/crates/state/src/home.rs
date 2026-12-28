use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, Task};
use music::{GenreItem, GenreSection, HomeFeed, MusicApi, Playlist, Track};

use crate::{Io, Library, LibraryPart, LibraryState, Network, Session, SessionEvent, Shelf, join};

const GROUP_SIZE: usize = 10;
const LIMIT: usize = GROUP_SIZE * 3;
/// How long to wait before asking for the feed again after nothing of it arrived, per try;
/// a provider that answers 503 for a moment is usually back by the second one.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

/// How many rows Quick picks holds at most: the provider's own recent items first, then its
/// picks up to here.
const PICKS_LIMIT: usize = 30;

/// How long a provider's home stays fresh enough to show while another provider is on screen.
const FRESH: Duration = Duration::from_secs(5 * 60);

#[derive(Clone)]
struct Kept {
    recent: Rc<Vec<GenreItem>>,
    picks: Rc<Vec<Track>>,
    sections: Rc<Vec<GenreSection>>,
    at: Instant,
}

/// How many of the provider's recent items lead Quick picks at most, whatever the provider
/// lists.
const RECENT_LIMIT: usize = 10;
/// How many smart playlists the home shelf shows.
const SMART_LIMIT: usize = 20;
/// How long the rules of one playlist may take before it is passed over.
const SMART_WAIT: Duration = Duration::from_secs(6);

pub struct Home {
    library: Entity<Library>,
    session: Entity<Session>,
    io: Io,
    /// What the provider listed as played lately, as it came.
    recent: Rc<Vec<GenreItem>>,
    /// The tracks that follow the recent ones: the provider's Quick picks, or a mix from the
    /// library when the provider has none.
    picks: Rc<Vec<Track>>,
    /// `recent` and then `picks`, up to `PICKS_LIMIT`, which is what the page draws as Quick
    /// picks.
    quick_picks: Rc<Vec<GenreItem>>,
    picks_seed: u64,
    sections: Rc<Vec<GenreSection>>,
    /// Smart playlists the provider confirmed, shown as a shelf of their own on home.
    smart: Rc<Vec<Playlist>>,
    /// Whether the smart playlists of the current provider have been read.
    smart_scanned: bool,
    smart_task: Option<Task<()>>,
    /// The provider whose feed is on screen and the feeds other providers left behind.
    provider: Option<String>,
    kept: HashMap<String, Kept>,
    /// Invalidates answers from a fetch that belonged to the provider switched away from.
    epoch: u64,
    feeding: bool,
    /// Why the last fetch brought nothing, kept until a lot lands.
    error: Option<String>,
    /// How many fetches have ended with no feed at all since the last sign-in.
    failures: usize,
    /// Whether the home page is on screen. While it is, a lot may add to the page but never
    /// change what is already drawn, so nothing jumps under the user's eyes.
    visible: bool,
    /// The last lot that would have changed something on screen, kept whole for the moment
    /// the page is out of sight.
    pending: Option<HomeFeed>,
    task: Option<Task<()>>,
    naming: Option<Task<()>>,
}

impl Home {
    pub fn new(
        library: Entity<Library>,
        session: Entity<Session>,
        io: Io,
        cx: &mut Context<Self>,
    ) -> Self {
        let picks_seed = fastrand::u64(..);

        cx.subscribe(&session, |this, _, event, cx| match event {
            SessionEvent::SignedIn => this.sync_provider(cx),
            SessionEvent::SignedOut => {
                this.stash();
                this.clear();
                this.provider = None;
                this.epoch = this.epoch.wrapping_add(1);
                cx.notify();
            }
            SessionEvent::LocalChanged => this.sync_provider(cx),
            SessionEvent::Reconnected | SessionEvent::WentOffline => {}
        })
        .detach();

        cx.observe(&library, |this, _, cx| {
            this.mix(cx);
            this.load_smart(cx);
            cx.notify();
        })
        .detach();
        // A restore that ends offline sends no event of its own, and Quick picks wait for it.
        cx.observe(&session, |this, _, cx| {
            this.mix(cx);
            cx.notify();
        })
        .detach();

        let mut home = Self {
            library,
            session,
            io,
            recent: Rc::new(Vec::new()),
            picks: Rc::new(Vec::new()),
            quick_picks: Rc::new(Vec::new()),
            picks_seed,
            sections: Rc::new(Vec::new()),
            smart: Rc::new(Vec::new()),
            smart_scanned: false,
            smart_task: None,
            provider: None,
            kept: HashMap::new(),
            epoch: 0,
            feeding: false,
            error: None,
            failures: 0,
            visible: false,
            pending: None,
            task: None,
            naming: None,
        };
        home.feed(cx);
        home
    }

    pub fn sections(&self) -> Rc<Vec<GenreSection>> {
        if self.smart.is_empty() {
            return self.sections.clone();
        }
        let items: Vec<GenreItem> = self
            .smart
            .iter()
            .cloned()
            .map(GenreItem::Playlist)
            .collect();
        let mut sections = Vec::with_capacity(self.sections.len() + 1);
        sections.push(GenreSection {
            title: "home-smart-playlists".to_owned(),
            items,
            more: None,
        });
        sections.extend(self.sections.iter().cloned());
        Rc::new(sections)
    }

    pub fn is_feeding(&self) -> bool {
        self.feeding
    }

    pub fn has_content(&self) -> bool {
        !self.sections.is_empty() || !self.quick_picks.is_empty()
    }

    /// Why the page is empty, when the feed failed rather than came back empty. Nothing while
    /// a fetch is in flight or the page has anything to draw, Quick picks mixed from the library
    /// included, so the failure only shows where there is nothing else.
    pub fn error(&self) -> Option<&str> {
        match self.feeding || !self.sections.is_empty() || !self.quick_picks.is_empty() {
            true => None,
            false => self.error.as_deref(),
        }
    }

    /// Asks for the feed again after a failure, with the pauses between tries started over.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.failures = 0;
        self.task = None;
        self.feed(cx);
    }

    fn client(&self, cx: &App) -> Option<Arc<dyn MusicApi>> {
        let session = self.session.read(cx);
        session.client().or_else(|| session.local_client())
    }

    fn shelf(&self, cx: &App) -> Shelf {
        if self.session.read(cx).client().is_some() {
            Shelf::Streaming
        } else {
            Shelf::Local
        }
    }

    pub fn is_local(&self, cx: &App) -> bool {
        self.shelf(cx) == Shelf::Local
    }

    fn key(&self, cx: &App) -> Option<String> {
        let session = self.session.read(cx);
        match self.shelf(cx) {
            Shelf::Streaming => session.provider_slug().map(str::to_owned),
            Shelf::Local => Some(session.local_slug().to_owned()),
        }
    }

    fn stash(&mut self) {
        let Some(key) = self.provider.clone() else {
            return;
        };
        if self.sections.is_empty() && self.picks.is_empty() {
            return;
        }
        self.kept.insert(
            key,
            Kept {
                recent: self.recent.clone(),
                picks: self.picks.clone(),
                sections: self.sections.clone(),
                at: Instant::now(),
            },
        );
    }

    /// Shows the new provider's feed at once when it was kept, then refreshes only if that copy
    /// is old. Nothing from the previous provider's fetch can land afterwards.
    fn sync_provider(&mut self, cx: &mut Context<Self>) {
        let next = self.key(cx);
        if self.provider == next {
            if next.is_some() && self.sections.is_empty() && !self.feeding {
                self.feed(cx);
            }
            return;
        }
        self.stash();
        self.clear();
        self.epoch = self.epoch.wrapping_add(1);
        self.provider = next.clone();
        let Some(next) = next else {
            cx.notify();
            return;
        };
        if let Some(kept) = self.kept.remove(&next) {
            let fresh = kept.at.elapsed() < FRESH;
            self.recent = kept.recent;
            self.picks = kept.picks;
            self.sections = kept.sections;
            self.merge();
            self.failures = 0;
            if !fresh {
                self.fetch(true, cx);
            }
        } else {
            self.fetch(true, cx);
        }
        self.load_smart(cx);
        cx.notify();
    }

    fn clear(&mut self) {
        self.task = None;
        self.naming = None;
        self.recent = Rc::new(Vec::new());
        self.picks = Rc::new(Vec::new());
        self.quick_picks = Rc::new(Vec::new());
        self.sections = Rc::new(Vec::new());
        self.smart = Rc::new(Vec::new());
        self.smart_scanned = false;
        self.smart_task = None;
        self.feeding = false;
        self.error = None;
        self.failures = 0;
        self.pending = None;
    }

    /// Drops the feed and asks the provider for it again, showing the loading shelves meanwhile.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.epoch = self.epoch.wrapping_add(1);
        self.clear();
        self.feed(cx);
        cx.notify();
    }

    /// Fetches the feed again from the provider and refreshes the library shelf it mixes Quick
    /// picks from. The page shows its loading shelves until the new feed lands.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let shelf = self.shelf(cx);
        self.library
            .update(cx, |library, cx| library.refresh(shelf, cx));
        self.reload(cx);
    }

    pub fn feed(&mut self, cx: &mut Context<Self>) {
        self.fetch(false, cx);
    }

    fn fetch(&mut self, keep_existing: bool, cx: &mut Context<Self>) {
        if self.feeding || (!keep_existing && !self.sections.is_empty()) {
            return;
        }
        let Some(client) = self.client(cx) else {
            return;
        };

        self.feeding = true;
        self.error = None;
        let epoch = self.epoch;
        let io = self.io.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            log::debug!("home: fetching the feed");
            let opened = join(io.spawn(async move { client.home_paged().await })).await;
            let mut feed = match opened {
                Ok(feed) => feed,
                Err(error) => {
                    log::warn!("home: cannot load the feed: {error:#}");
                    this.update(cx, |this, cx| {
                        if this.epoch != epoch {
                            return;
                        }
                        this.error = Some(crate::blamed(&error, cx));
                        this.fed(cx);
                    })
                    .ok();
                    return;
                }
            };

            // Every lot is the whole feed so far, so each one replaces the last on the page.
            let mut first = true;
            while let Some(lot) = feed.recv().await {
                let fresh = matches!(&lot, Ok(_));
                let landed = this.update(cx, |this, cx| {
                    if this.epoch != epoch {
                        return;
                    }
                    match lot {
                        Ok(feed) => this.land(feed, cx),
                        Err(error) => {
                            log::warn!("home: cannot load the feed: {error:#}");
                            this.error = Some(crate::blamed(&error, cx));
                        }
                    }
                    cx.notify();
                });
                if landed.is_err() {
                    return;
                }
                if first && fresh {
                    log::debug!("home: first fresh feed in {:?}", started.elapsed());
                    first = false;
                }
            }
            this.update(cx, |this, cx| {
                if this.epoch == epoch {
                    this.fed(cx);
                }
            })
            .ok();
        }));
    }

    /// Puts a lot on the page. With the page in view only what is missing lands: a shelf
    /// already drawn keeps its rows even when the lot has other ones for it, Quick picks may
    /// only grow at their end, and the lot is kept whole to land once the page is out of
    /// sight. Out of sight, the lot lands as it is.
    fn land(&mut self, feed: HomeFeed, cx: &mut Context<Self>) {
        self.error = None;
        Network::reached(cx);
        if !self.visible {
            self.pending = None;
            self.take(feed, cx);
            return;
        }

        let mut held = false;
        let mut sections = pruned(&feed.sections);
        for section in &mut sections {
            let shown = self
                .sections
                .iter()
                .find(|shown| shown.title == section.title);
            if let Some(shown) = shown.filter(|shown| shown.items != section.items) {
                *section = shown.clone();
                held = true;
            }
        }
        let grown = feed.listen_again.starts_with(&self.recent);
        let listen_again = match grown {
            true => feed.listen_again.clone(),
            false => self.recent.as_ref().clone(),
        };
        let quick_picks = feed
            .quick_picks
            .clone()
            .filter(|picks| picks.starts_with(&self.picks));
        held |= !grown || (feed.quick_picks.is_some() && quick_picks.is_none());

        self.pending = held.then_some(feed);
        self.take(
            HomeFeed {
                listen_again,
                quick_picks,
                sections,
            },
            cx,
        );
    }

    /// Puts a lot on the page as it is.
    fn take(&mut self, feed: HomeFeed, cx: &mut Context<Self>) {
        let mut recent = feed.listen_again;
        recent.truncate(RECENT_LIMIT);
        self.recent = Rc::new(recent);
        if let Some(quick_picks) = feed.quick_picks {
            self.picks = Rc::new(quick_picks);
        }
        self.merge();
        self.sections = Rc::new(pruned(&feed.sections));
        self.name_playlists(feed.sections, cx);
        self.stash();
    }

    /// Rebuilds what the page draws as Quick picks: the recent items, then the picks that are
    /// not among them already, up to `PICKS_LIMIT`.
    fn merge(&mut self) {
        let mut quick_picks = self.recent.as_ref().clone();
        let played: HashSet<&str> = self
            .recent
            .iter()
            .filter_map(|item| match item {
                GenreItem::Track(track) => track.id.as_deref(),
                _ => None,
            })
            .collect();
        let room = PICKS_LIMIT.saturating_sub(quick_picks.len());
        let picks: Vec<GenreItem> = self
            .picks
            .iter()
            .filter(|track| track.id.as_deref().is_none_or(|id| !played.contains(id)))
            .take(room)
            .cloned()
            .map(GenreItem::Track)
            .collect();
        quick_picks.extend(picks);
        quick_picks.truncate(PICKS_LIMIT);
        self.quick_picks = Rc::new(quick_picks);
    }

    /// Tells the feed whether the home page is on screen. Leaving it lands whatever was held
    /// back while it was, so the page comes back changed rather than changing in view.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.visible = visible;
        if visible {
            return;
        }
        if let Some(pending) = self.pending.take() {
            self.take(pending, cx);
            cx.notify();
        }
    }

    /// The end of a fetch. One that brought nothing is tried again after a `RETRIES` pause,
    /// since a provider's home is the kind of call that fails for a moment and then works.
    fn fed(&mut self, cx: &mut Context<Self>) {
        self.feeding = false;
        self.mix(cx);
        self.load_smart(cx);
        if self.sections.is_empty() && self.recent.is_empty() {
            if let Some(&after) = RETRIES.get(self.failures) {
                self.failures += 1;
                self.task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(after).await;
                    this.update(cx, |this, cx| this.feed(cx)).ok();
                }));
            }
        } else {
            self.failures = 0;
        }
        cx.notify();
    }

    fn name_playlists(&mut self, sections: Vec<GenreSection>, cx: &mut Context<Self>) {
        if !sections
            .iter()
            .any(|section| section.items.iter().any(blank))
        {
            return;
        }
        let Some(client) = self.client(cx) else {
            return;
        };

        let io = self.io.clone();
        self.naming = Some(cx.spawn(async move |this, cx| {
            let named = io
                .spawn(async move { client.name_home_playlists(sections).await })
                .await;
            let Ok(named) = named else {
                return;
            };

            this.update(cx, |this, cx| {
                this.sections = Rc::new(named);
                cx.notify();
            })
            .ok();
        }));
    }

    /// What the page draws as Quick picks: what the provider listed as played lately, mixed,
    /// tracks beside albums, playlists and artists in the provider's own order, and after
    /// them the provider's picks, up to `PICKS_LIMIT` rows in all.
    pub fn quick_picks(&self) -> Rc<Vec<GenreItem>> {
        self.quick_picks.clone()
    }

    /// [wisp] 每日推荐的曲目（首页顶部卡片用）
    pub fn daily_recommend(&self) -> Rc<Vec<Track>> {
        self.picks.clone()
    }

    /// [wisp] 私人漫游的当前曲目（首页顶部卡片用）
    pub fn fm_track(&self) -> Option<Track> {
        self.recent.iter().find_map(|item| match item {
            GenreItem::Track(track) => Some(track.clone()),
            _ => None,
        })
    }

    /// Whether Quick picks are still on their way: the account is still being restored, the
    /// feed is in flight and nothing of it has landed yet, or the library the picks would
    /// otherwise be mixed from is.
    pub fn is_loading(&self, cx: &App) -> bool {
        let shelf = self.shelf(cx);
        self.session.read(cx).is_pending()
            || (self.feeding && self.quick_picks.is_empty())
            || self.library.read(cx).loading(shelf, LibraryPart::Tracks)
    }

    /// Reads the rules of the provider's read-only playlists, once per provider and library, and
    /// keeps those the provider confirms as smart playlists for the home shelf.
    fn load_smart(&mut self, cx: &mut Context<Self>) {
        if self.smart_scanned || self.smart_task.is_some() {
            return;
        }
        let shelf = self.shelf(cx);
        if !self.session.read(cx).capabilities_of(shelf).smart_playlists {
            return;
        }
        let Some(client) = self.client(cx) else {
            return;
        };
        let candidates: Vec<Playlist> = match self.library.read(cx).state(shelf) {
            LibraryState::Ready(library) => library
                .playlists
                .iter()
                .filter(|playlist| playlist.read_only && !playlist.name.is_empty())
                .cloned()
                .collect(),
            _ => return,
        };
        if candidates.is_empty() {
            self.smart_scanned = true;
            return;
        }
        let epoch = self.epoch;
        let io = self.io.clone();
        self.smart_task = Some(cx.spawn(async move |this, cx| {
            let found = io
                .spawn(async move {
                    let mut found = Vec::new();
                    for playlist in candidates.into_iter().take(SMART_LIMIT) {
                        let read = client.smart_playlist(&playlist.id);
                        match tokio::time::timeout(SMART_WAIT, read).await {
                            Ok(Ok(detail)) if detail.rules.is_some() => found.push(playlist),
                            Ok(Ok(_)) => {}
                            Ok(Err(error)) => {
                                log::warn!(
                                    "home: cannot read the rules of {}: {error:#}",
                                    playlist.name
                                );
                            }
                            Err(_) => {
                                log::warn!(
                                    "home: timed out reading the rules of {}",
                                    playlist.name
                                );
                            }
                        }
                    }
                    found
                })
                .await;
            let found = found.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.smart = Rc::new(found);
                this.smart_scanned = true;
                this.smart_task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Mixes picks from the library, but only in place of a provider's that never came: not
    /// while the account is still being restored or the feed is in flight, and never over picks
    /// already there. A signed-out run has no feed, so it mixes as soon as the library is ready.
    fn mix(&mut self, cx: &mut Context<Self>) {
        if self.feeding || !self.picks.is_empty() || self.session.read(cx).is_pending() {
            return;
        }
        let shelf = self.shelf(cx);
        let ready = matches!(self.library.read(cx).state(shelf), LibraryState::Ready(_));
        if !ready {
            return;
        }
        self.picks = picks(&self.library, shelf, self.picks_seed, cx);
        self.merge();
        cx.notify();
    }
}

fn blank(item: &GenreItem) -> bool {
    match item {
        GenreItem::Playlist(playlist) => playlist.name.is_empty(),
        _ => false,
    }
}

fn pruned(sections: &[GenreSection]) -> Vec<GenreSection> {
    sections
        .iter()
        .filter_map(|section| {
            let items: Vec<GenreItem> = section
                .items
                .iter()
                .filter(|item| !blank(item))
                .cloned()
                .collect();

            (!items.is_empty()).then(|| GenreSection {
                title: section.title.clone(),
                items,
                more: section.more.clone(),
            })
        })
        .collect()
}

fn picks(library: &Entity<Library>, shelf: Shelf, seed: u64, cx: &App) -> Rc<Vec<Track>> {
    let tracks = library.read(cx).state(shelf).tracks();
    Rc::new(mixed_tracks(tracks, seed))
}

fn mixed_tracks(tracks: &[Track], seed: u64) -> Vec<Track> {
    let mut random = fastrand::Rng::with_seed(seed);
    let mut selected = tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.playable && track.id.is_some())
        .map(|(index, _)| index)
        .take(GROUP_SIZE)
        .collect::<Vec<_>>();
    let recent = selected.iter().copied().collect::<HashSet<_>>();
    let mut remaining = tracks
        .iter()
        .enumerate()
        .filter(|(index, track)| track.playable && track.id.is_some() && !recent.contains(index))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    random.shuffle(&mut remaining);

    let random_count = GROUP_SIZE.min(remaining.len());
    selected.extend(remaining.drain(..random_count));

    let mut artists = selected
        .iter()
        .map(|index| artist_key(&tracks[*index]))
        .collect::<HashSet<_>>();
    let mut fallback = Vec::new();
    let mut diverse_count = 0;
    for index in remaining {
        if diverse_count < GROUP_SIZE && artists.insert(artist_key(&tracks[index])) {
            selected.push(index);
            diverse_count += 1;
        } else {
            fallback.push(index);
        }
    }

    selected.extend(fallback.into_iter().take(LIMIT - selected.len()));
    let mut mixed = selected
        .into_iter()
        .map(|index| tracks[index].clone())
        .collect::<Vec<_>>();
    random.shuffle(&mut mixed);
    mixed
}

fn artist_key(track: &Track) -> &str {
    track
        .artist_refs
        .first()
        .map(|artist| artist.id.as_deref().unwrap_or(&artist.name))
        .unwrap_or(&track.artists)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use music::{ArtistRef, Track};

    use super::{GROUP_SIZE, LIMIT, mixed_tracks};

    fn track(index: usize, artist: usize, playable: bool) -> Track {
        Track {
            id: Some(format!("track-{index}")),
            name: format!("Track {index}"),
            playable,
            artists: format!("Artist {artist}"),
            artist_refs: vec![ArtistRef {
                name: format!("Artist {artist}"),
                id: Some(format!("artist-{artist}")),
                channel: false,
            }],
            duration: Duration::from_secs(180),
            ..Default::default()
        }
    }

    #[test]
    fn mixed_selection_is_stable_and_has_no_duplicates() {
        let tracks = (0..60)
            .map(|index| track(index, index, true))
            .collect::<Vec<_>>();

        let first = mixed_tracks(&tracks, 42);
        let second = mixed_tracks(&tracks, 42);
        let ids = first
            .iter()
            .filter_map(|track| track.id.as_ref())
            .collect::<HashSet<_>>();

        assert_eq!(first, second);
        assert_eq!(first.len(), LIMIT);
        assert_eq!(ids.len(), LIMIT);
        for index in 0..GROUP_SIZE {
            let expected = format!("track-{index}");
            assert!(
                first
                    .iter()
                    .any(|track| track.id.as_deref() == Some(expected.as_str()))
            );
        }
    }

    #[test]
    fn mixed_selection_excludes_unavailable_tracks() {
        let tracks = (0..50)
            .map(|index| track(index, index, index % 2 == 0))
            .collect::<Vec<_>>();

        let selected = mixed_tracks(&tracks, 7);

        assert_eq!(selected.len(), 25);
        assert!(selected.iter().all(|track| track.playable));
    }

    #[test]
    fn mixed_selection_adds_artist_variety() {
        let tracks = (0..64)
            .map(|index| track(index, index.saturating_sub(23), true))
            .collect::<Vec<_>>();

        let selected = mixed_tracks(&tracks, 99);
        let artists = selected
            .iter()
            .map(|track| &track.artists)
            .collect::<HashSet<_>>();

        assert!(artists.len() > GROUP_SIZE);
    }
}
