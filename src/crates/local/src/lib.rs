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
        if !track.playable {
            return None;
        }
        if track.cover.is_none() {
            track.cover = wire::art_beside(path);
        }
        Some(track)
    }

    fn files_from_folder(&self, path: &Path) -> Option<Vec<PathBuf>> {
        if !path.is_dir() {
            return None;
        }
        let listing = match std::fs::read_dir(path) {
            Ok(listing) => listing,
            Err(error) => {
                log::warn!("local: cannot read folder {}: {error}", path.display());
                return None;
            }
        };
        let mut files: Vec<PathBuf> = listing
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                match scan::is_folder(&entry, &path) {
                    true => None,
                    false if scan::is_audio_file(&path) => Some(path),
                    false => None,
                }
            })
            .collect();
        files.sort();
        Some(files)
    }

    fn files_from_playlist(&self, path: &Path) -> Option<Vec<PathBuf>> {
        let extension = path.extension()?.to_str()?;
        if !extension.eq_ignore_ascii_case("m3u") && !extension.eq_ignore_ascii_case("m3u8") {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let beside = path.parent().unwrap_or_else(|| Path::new(""));
        Some(m3u::read(&bytes, beside))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(dir: &Path) -> LocalProvider {
        LocalProvider::new(
            dir.join("cache"),
            Database::at(dir.join("state.sqlite")),
            Cache::at(dir.join("cache.sqlite")),
        )
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", fastrand::u64(..)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_folder_opens_with_the_music_files_directly_inside_it() {
        let dir = scratch("wisp-open-folder");
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        std::fs::write(dir.join("b.flac"), b"x").unwrap();
        std::fs::write(dir.join("A.mp3"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        std::fs::write(dir.join("nested").join("c.ogg"), b"x").unwrap();

        let files = provider(&dir).files_from_folder(&dir).unwrap();

        assert_eq!(files, [dir.join("A.mp3"), dir.join("b.flac")]);
        assert!(provider(&dir).files_from_folder(&dir.join("A.mp3")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_playlist_opens_with_the_files_it_names_in_order() {
        let dir = scratch("wisp-open-playlist");
        std::fs::write(dir.join("01 - One.flac"), b"x").unwrap();
        std::fs::write(dir.join("02 - Two.flac"), b"x").unwrap();
        std::fs::write(
            dir.join("list.m3u8"),
            "#EXTM3U\n02 - Two.flac\n01 - One.flac\n",
        )
        .unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();

        let playlist = dir.join("list.M3U8");
        std::fs::rename(dir.join("list.m3u8"), &playlist).unwrap();
        let files = provider(&dir).files_from_playlist(&playlist).unwrap();

        assert_eq!(
            files,
            [dir.join("02 - Two.flac"), dir.join("01 - One.flac")]
        );
        assert!(
            provider(&dir)
                .files_from_playlist(&dir.join("notes.txt"))
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_not_music_opens_as_nothing() {
        let dir = scratch("wisp-open-not-music");
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();

        assert!(
            provider(&dir)
                .track_from_path(&dir.join("notes.txt"))
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
