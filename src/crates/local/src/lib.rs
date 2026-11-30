#![allow(dead_code)]
mod client;
mod id3;
mod index;
mod lyrics;
mod m3u;
mod playback;
mod remote;
mod scan;
mod store;
mod tags;
mod wire;

pub use lyrics::LocalLyrics;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
use storage::{Cache, Database};

use music::{
    Arrival, Capabilities, Catalog, InputSource, MusicApi, MusicProvider, PlaybackFactory,
    PromptSink, ProviderSession, Shape, SignIn, Track, UserProfile,
};

pub struct LocalProvider {
    cache_dir: PathBuf,
    database: Database,
    index: index::Index,
    /// Whether the next scan should read every file and folder again, while keeping the index
    /// it already has so moved files can still be matched.
    thorough: std::sync::atomic::AtomicBool,
}

impl LocalProvider {
    pub fn new(cache_dir: PathBuf, database: Database, cache: Cache) -> Self {
        Self {
            cache_dir,
            database,
            index: index::Index::new(cache),
            thorough: std::sync::atomic::AtomicBool::new(false),
        }
    }

    async fn scan_paths(&self, paths: Vec<PathBuf>) -> Result<ProviderSession> {
        let cache_dir = self.cache_dir.clone();
        let index = self.index.clone();
        let roots = paths.clone();
        let thorough = self
            .thorough
            .swap(false, std::sync::atomic::Ordering::Relaxed);
        let scanned =
            tokio::task::spawn_blocking(move || scan::scan(&paths, &cache_dir, &index, thorough))
                .await
                .context("local scan task panicked")?;

        let store = store::Store::new(self.database.clone());
        if !scanned.moved.is_empty()
            && let Err(error) = store.reconcile(&scanned.moved)
        {
            log::warn!("local: cannot move track references: {error:#}");
        }
        match store.missing_tracks(&scanned.tracks, &roots) {
            Ok(0) => {}
            Ok(missing) => {
                log::info!("local: {missing} playlist or favorite songs point to missing files")
            }
            Err(error) => log::warn!("local: cannot check stored references: {error:#}"),
        }

        let api: Arc<dyn MusicApi> = Arc::new(client::LocalClient::new(
            scanned,
            self.database.clone(),
            self.index.clone(),
        ));
        let playback: Arc<dyn PlaybackFactory> = Arc::new(playback::Factory);

        Ok(ProviderSession {
            profile: UserProfile {
                id: "local".to_owned(),
                display_name: "Local Files".to_owned(),
                avatar: None,
            },
            api,
            playback,
            shape: Shape::Catalog(Catalog::Fixed),
            authenticated: false,
            // Files on disk: favorites are kept here, but nothing suggests a station and
            // nothing counts a play. A song's date is its file's, which says nothing about when
            // it went into a playlist, but a playlist only ever grows at its end.
            capabilities: Capabilities {
                follow_artists: true,
                radio: false,
                radio_modes: false,
                checkin: false,
                playcounts: false,
                pins: false,
                transcode: false,
                playlist_covers: true,
                smart_playlists: false,
                playlist_order: true,
                playlist_visibility: false,
                keeps: false,
                qualities: &[],
                song_arrival: None,
                playlist_arrival: Some(Arrival::OldestFirst),
            },
        })
    }
}

#[async_trait]
impl MusicProvider for LocalProvider {
    fn name(&self) -> &'static str {
        "Local Files"
    }

    fn slug(&self) -> &'static str {
        "local"
    }

    fn forget_scan(&self) {
        self.thorough
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn playback_factory(&self) -> Option<Arc<dyn PlaybackFactory>> {
        Some(Arc::new(playback::Factory))
    }

    fn track_from_path(&self, path: &Path) -> Option<Track> {
        let mut track = wire::track_from_file(path, None, None, &self.cache_dir)?.track;
        if track.cover.is_none() {
            track.cover = wire::art_beside(path);
        }
        Some(track)
    }

    fn listening_to(&self) -> &'static str {
        "Local Music"
    }

    fn sign_in_options(&self) -> Vec<SignIn> {
        Vec::new()
    }

    fn stored(&self) -> bool {
        false
    }

    async fn restore(&self) -> Result<Option<ProviderSession>> {
        Ok(None)
    }

    async fn sign_in(
        &self,
        method: SignIn,
        _prompt: PromptSink,
        _input: InputSource,
    ) -> Result<ProviderSession> {
        let SignIn::Path(paths) = method else {
            return Err(anyhow!(
                "local files can only be configured with a folder path"
            ));
        };
        self.scan_paths(paths).await
    }

    fn sign_out(&self) {}
}
