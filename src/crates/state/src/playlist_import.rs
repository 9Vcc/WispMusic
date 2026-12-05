use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context as _;
use gpui::{Context, Entity, Task};
use music::{MusicApi, Playlist, external_playlist};
use tokio::sync::mpsc;

use crate::{Io, Library, Session, SessionEvent, Shelf};

const COVER_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImportPhase {
    #[default]
    Idle,
    Parsing,
    Matching,
    Adding,
    Cover,
    Finished,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Default)]
pub struct ImportProgress {
    pub phase: ImportPhase,
    pub source_name: String,
    pub target_name: String,
    pub current: String,
    pub done: usize,
    pub total: usize,
    pub success: usize,
    pub unmatched: usize,
    pub failed: usize,
    pub error: Option<String>,
}

struct Outcome {
    playlist: Playlist,
    added: Vec<String>,
}

pub struct PlaylistImport {
    library: Entity<Library>,
    session: Entity<Session>,
    io: Io,
    progress: Option<ImportProgress>,
    task: Option<Task<()>>,
    cancel: Arc<AtomicBool>,
}

impl PlaylistImport {
    pub fn new(
        library: Entity<Library>,
        session: Entity<Session>,
        io: Io,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&session, |this, _, event, cx| {
            if matches!(event, SessionEvent::SignedOut | SessionEvent::SignedIn) {
                this.cancel();
                this.task = None;
                this.library
                    .update(cx, |library, cx| library.end_playlist_import(cx));
                this.progress = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            library,
            session,
            io,
            progress: None,
            task: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn progress(&self) -> Option<&ImportProgress> {
        self.progress.as_ref()
    }

    pub fn running(&self) -> bool {
        self.progress.as_ref().is_some_and(|progress| {
            matches!(
                progress.phase,
                ImportPhase::Parsing
                    | ImportPhase::Matching
                    | ImportPhase::Adding
                    | ImportPhase::Cover
            )
        })
    }

    pub fn cancel(&mut self) {
        if self.running() {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn dismiss(&mut self) {
        if !self.running() {
            self.progress = None;
        }
    }

    pub fn start(&mut self, input: String, name: String, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let Some(client) = self.session.read(cx).client() else {
            self.progress = Some(ImportProgress {
                phase: ImportPhase::Failed,
                error: Some("sign in to import a playlist".to_owned()),
                ..Default::default()
            });
            cx.notify();
            return;
        };
        if !self.session.read(cx).authenticated() {
            self.progress = Some(ImportProgress {
                phase: ImportPhase::Failed,
                error: Some("sign in to import a playlist".to_owned()),
                ..Default::default()
            });
            cx.notify();
            return;
        }
        let provider = self
            .session
            .read(cx)
            .provider_slug()
            .unwrap_or_default()
            .to_owned();
        let cover_capable = self
            .session
            .read(cx)
            .capabilities_of(Shelf::Streaming)
            .playlist_covers;
        let library = self.library.clone();
        if !library.update(cx, |library, cx| library.begin_playlist_import(cx)) {
            self.progress = Some(ImportProgress {
                phase: ImportPhase::Failed,
                error: Some("another playlist change is still running".to_owned()),
                ..Default::default()
            });
            cx.notify();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.progress = Some(ImportProgress {
            phase: ImportPhase::Parsing,
            target_name: name.trim().to_owned(),
            ..Default::default()
        });
        let (sender, mut incoming) = mpsc::unbounded_channel();
        let io = self.io.clone();
        let worker = io.spawn(run(
            client,
            input,
            name,
            provider,
            cover_capable,
            cancel.clone(),
            sender,
        ));
        self.task = Some(cx.spawn(async move |this, cx| {
            while let Some(progress) = incoming.recv().await {
                this.update(cx, |this, cx| {
                    this.progress = Some(progress);
                    cx.notify();
                })
                .ok();
            }
            if let Ok(Ok(outcome)) = worker.await {
                this.update(cx, |this, cx| {
                    this.library.update(cx, |library, cx| {
                        library.record_imported_playlist(outcome.playlist, &outcome.added, cx);
                    });
                })
                .ok();
            }
            this.update(cx, |this, cx| {
                this.library
                    .update(cx, |library, cx| library.end_playlist_import(cx));
            })
            .ok();
        }));
        cx.notify();
    }
}

async fn run(
    client: Arc<dyn MusicApi>,
    input: String,
    name: String,
    provider: String,
    cover_capable: bool,
    cancel: Arc<AtomicBool>,
    updates: mpsc::UnboundedSender<ImportProgress>,
) -> anyhow::Result<Outcome> {
    let mut progress = ImportProgress::default();
    let result = import(
        &client,
        &input,
        &name,
        &provider,
        cover_capable,
        cancel,
        &updates,
        &mut progress,
    )
    .await;
    if let Err(error) = &result {
        log::warn!("playlist import failed: {error:#}");
    }
    let phase = match &result {
        Ok(_) if progress.error.is_some() => ImportPhase::Failed,
        Ok(_) => ImportPhase::Finished,
        Err(error) => {
            progress.error = Some(format!("{error:#}"));
            ImportPhase::Failed
        }
    };
    if progress.phase != ImportPhase::Cancelled {
        progress.phase = phase;
    }
    updates.send(progress).ok();
    result
}

async fn import(
    client: &Arc<dyn MusicApi>,
    input: &str,
    name: &str,
    provider: &str,
    cover_capable: bool,
    cancel: Arc<AtomicBool>,
    updates: &mpsc::UnboundedSender<ImportProgress>,
    progress: &mut ImportProgress,
) -> anyhow::Result<Outcome> {
    progress.phase = ImportPhase::Parsing;
    updates.send(progress.clone()).ok();
    let source = external_playlist::resolve(input).await?;
    if cancel.load(Ordering::Relaxed) {
        progress.phase = ImportPhase::Cancelled;
        anyhow::bail!("import cancelled");
    }
    progress.source_name = source.name.clone();
    progress.total = source.tracks.len();
    updates.send(progress.clone()).ok();

    let name = if name.trim().is_empty() {
        if source.name.trim().is_empty() {
            i18n::t!("playlist-import-default-name").to_string()
        } else {
            source.name.trim().to_owned()
        }
    } else {
        name.trim().to_owned()
    };
    progress.target_name = name.clone();
    let playlist_id = client.create_playlist(&name).await?;
    let fetched = client
        .playlist(&playlist_id)
        .await
        .ok()
        .map(|detail| detail.playlist);
    let mut playlist = fetched.unwrap_or_else(|| Playlist {
        id: playlist_id.clone(),
        name,
        owned: true,
        ..Default::default()
    });

    let mut known = HashSet::new();
    let mut added = Vec::new();
    let mut covers = Vec::new();
    let mut order: Vec<usize> = (0..source.tracks.len()).collect();
    if provider == "kugou" {
        order.reverse();
    }
    progress.phase = ImportPhase::Matching;
    for (position, index) in order.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            progress.phase = ImportPhase::Cancelled;
            break;
        }
        let external = &source.tracks[index];
        progress.current = if external.artist.is_empty() {
            external.title.clone()
        } else {
            format!("{} - {}", external.title, external.artist)
        };
        updates.send(progress.clone()).ok();
        let mut stopped = false;
        let mut direct_failed = false;
        let mut avoid = HashSet::new();
        if provider == "netease"
            && let Some(track_id) = external.external_id.clone()
        {
            if known.contains(&track_id) {
                progress.unmatched += 1;
                progress.done = position + 1;
                updates.send(progress.clone()).ok();
                continue;
            }
            progress.phase = ImportPhase::Adding;
            match client.add_track_to_playlist(&playlist_id, &track_id).await {
                Ok(()) => {
                    known.insert(track_id.clone());
                    added.push(track_id);
                    if let Some(cover) = external.cover.clone() {
                        covers.push(cover);
                    }
                    progress.success += 1;
                    progress.phase = ImportPhase::Matching;
                    progress.done = position + 1;
                    updates.send(progress.clone()).ok();
                    continue;
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    if stops_import(&message) {
                        progress.error = Some(message);
                        stopped = true;
                    } else {
                        log::warn!(
                            "playlist import: cannot add {} - {} directly: {message}",
                            external.title,
                            external.artist
                        );
                        direct_failed = true;
                        avoid.insert(track_id);
                    }
                    progress.phase = ImportPhase::Matching;
                }
            }
            if stopped {
                progress.phase = ImportPhase::Failed;
                progress.done = position + 1;
                updates.send(progress.clone()).ok();
                break;
            }
        }
        let mut matched = None;
        let terms = external_playlist::search_terms(external);
        let term_count = terms.len();
        for (term_index, term) in terms.into_iter().enumerate() {
            if let Ok(candidates) = client.search(&term).await {
                let candidates: Vec<_> = candidates
                    .into_iter()
                    .filter(|track| {
                        track
                            .id
                            .as_ref()
                            .is_none_or(|id| !avoid.contains(id))
                    })
                    .collect();
                let playable: Vec<_> = candidates
                    .iter()
                    .filter(|track| track.playable)
                    .cloned()
                    .collect();
                let found = external_playlist::best_match(external, &playable)
                    .filter(|found| found.score >= 0.6)
                    .or_else(|| external_playlist::best_match(external, &candidates));
                if let Some(found) = found
                    && matched
                        .as_ref()
                        .is_none_or(|best: &external_playlist::Match| found.score > best.score)
                {
                    matched = Some(found);
                }
            }
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if matched
                .as_ref()
                .is_some_and(|best| best.score >= 0.9)
            {
                break;
            }
            if term_index + 1 < term_count {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        if cancel.load(Ordering::Relaxed) {
            progress.phase = ImportPhase::Cancelled;
            break;
        }
        match matched {
            Some(found) => {
                let track = found.track;
                let cover = track.cover.clone();
                match track.id {
                    None => progress.unmatched += 1,
                    Some(track_id) if known.contains(&track_id) => progress.unmatched += 1,
                    Some(track_id) => {
                        progress.phase = ImportPhase::Adding;
                        match client.add_track_to_playlist(&playlist_id, &track_id).await {
                            Ok(()) => {
                                known.insert(track_id.clone());
                                added.push(track_id);
                                if let Some(cover) = cover {
                                    covers.push(cover);
                                }
                                progress.success += 1;
                            }
                            Err(error) => {
                                let message = format!("{error:#}");
                                progress.failed += 1;
                                log::warn!(
                                    "playlist import: cannot add {} - {}: {message}",
                                    external.title,
                                    external.artist
                                );
                                if stops_import(&message) {
                                    progress.error = Some(message);
                                    stopped = true;
                                } else {
                                    progress.phase = ImportPhase::Matching;
                                }
                            }
                        }
                        progress.phase = ImportPhase::Matching;
                    }
                }
            }
            None => {
                if direct_failed {
                    progress.failed += 1;
                    log::warn!(
                        "playlist import: no alternative for {} - {}",
                        external.title,
                        external.artist
                    );
                } else {
                    progress.unmatched += 1;
                }
            }
        }
        if stopped {
            progress.phase = ImportPhase::Failed;
        }
        progress.done = position + 1;
        updates.send(progress.clone()).ok();
        if stopped {
            break;
        }
    }

    if progress.success == 0
        && progress.failed > 0
        && progress.error.is_none()
        && progress.phase != ImportPhase::Cancelled
    {
        progress.error = Some(format!("{} tracks could not be added", progress.failed));
        progress.phase = ImportPhase::Failed;
    }

    if cover_capable
        && !covers.is_empty()
        && progress.error.is_none()
        && !cancel.load(Ordering::Relaxed)
    {
        progress.phase = ImportPhase::Cover;
        progress.current.clear();
        updates.send(progress.clone()).ok();
        if let Err(error) = set_random_cover(client, &playlist_id, &covers).await {
            log::warn!("playlist import: cannot set cover: {error:#}");
        } else if let Ok(detail) = client.playlist(&playlist_id).await
            && let Some(cover) = detail.playlist.cover
        {
            playlist.cover = Some(cover);
        }
    }
    Ok(Outcome { playlist, added })
}

fn stops_import(message: &str) -> bool {
    let message = message.to_lowercase();
    [
        "sign in",
        "signed-in",
        "登录",
        "301",
        "302",
        "unauthorized",
        "风控",
        "网络环境存在风险",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

async fn set_random_cover(
    client: &Arc<dyn MusicApi>,
    playlist_id: &str,
    covers: &[String],
) -> anyhow::Result<()> {
    let cover = &covers[fastrand::usize(..covers.len())];
    let mut url = reqwest::Url::parse(cover).context("invalid song cover URL")?;
    if url.scheme() == "http" {
        url.set_scheme("https")
            .map_err(|_| anyhow::anyhow!("cannot secure cover URL"))?;
    }
    let http = music::tls::preconfigure(reqwest::Client::builder())
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36")
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()?;
    let response = http.get(url).send().await?;
    if !response.status().is_success() {
        anyhow::bail!("cover server returned {}", response.status());
    }
    if response
        .content_length()
        .is_some_and(|length| length as usize > COVER_LIMIT)
    {
        anyhow::bail!("song cover is too large");
    }
    let bytes = response.bytes().await?;
    if bytes.len() > COVER_LIMIT {
        anyhow::bail!("song cover is too large");
    }
    client.set_playlist_cover(playlist_id, Some(&bytes)).await
}

#[cfg(test)]
mod tests {
    use super::stops_import;

    #[test]
    fn a_refused_track_does_not_stop_the_import() {
        assert!(!stops_import("下架歌曲无法收藏"));
        assert!(stops_import("netease refused with code 301"));
        assert!(stops_import("检测到您的网络环境存在风险，请稍后再试"));
    }
}
