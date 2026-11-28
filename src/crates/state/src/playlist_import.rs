use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context as _;
use gpui::{Context, Entity, Task};
use music::{MusicApi, Playlist, external_playlist};
use tokio::sync::mpsc;

use crate::{Io, Library, Session, SessionEvent};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImportPhase {
    #[default]
    Idle,
    Parsing,
    Matching,
    Adding,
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

#[derive(Clone, Debug)]
pub enum ImportTarget {
    New(String),
    Existing(String),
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
                this.cancel(cx);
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
                ImportPhase::Parsing | ImportPhase::Matching | ImportPhase::Adding
            )
        })
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            self.cancel.store(true, Ordering::Relaxed);
            if let Some(progress) = &mut self.progress {
                progress.phase = ImportPhase::Cancelled;
            }
            self.library
                .update(cx, |library, cx| library.end_playlist_import(cx));
        }
        self.task = None;
    }

    pub fn dismiss(&mut self) {
        if !self.running() {
            self.progress = None;
        }
    }

    pub fn start(&mut self, input: String, target: ImportTarget, cx: &mut Context<Self>) {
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
        let existing = match &target {
            ImportTarget::Existing(id) => self
                .library
                .read(cx)
                .playlist(id)
                .filter(|playlist| playlist.takes_tracks())
                .cloned(),
            ImportTarget::New(_) => None,
        };
        if matches!(target, ImportTarget::Existing(_)) && existing.is_none() {
            self.progress = Some(ImportProgress {
                phase: ImportPhase::Failed,
                error: Some("choose an editable playlist".to_owned()),
                ..Default::default()
            });
            cx.notify();
            return;
        }
        let target_name = match &target {
            ImportTarget::New(name) => name.clone(),
            ImportTarget::Existing(_) => existing
                .as_ref()
                .map(|playlist| playlist.name.clone())
                .unwrap_or_default(),
        };
        let provider = self
            .session
            .read(cx)
            .provider_slug()
            .unwrap_or_default()
            .to_owned();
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
            target_name,
            ..Default::default()
        });
        let (sender, mut incoming) = mpsc::unbounded_channel();
        let io = self.io.clone();
        let worker = io.spawn(run(
            client,
            input,
            target,
            existing,
            provider,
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
    target: ImportTarget,
    existing: Option<Playlist>,
    provider: String,
    cancel: Arc<AtomicBool>,
    updates: mpsc::UnboundedSender<ImportProgress>,
) -> anyhow::Result<Outcome> {
    let mut progress = ImportProgress::default();
    let result = import(
        &client,
        &input,
        target,
        existing.as_ref(),
        &provider,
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
    target: ImportTarget,
    existing: Option<&Playlist>,
    provider: &str,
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

    let (playlist_id, playlist) = match target {
        ImportTarget::New(name) => {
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
            let id = client.create_playlist(&name).await?;
            let fetched = client
                .playlist(&id)
                .await
                .ok()
                .map(|detail| detail.playlist);
            let playlist = fetched.unwrap_or_else(|| Playlist {
                id: id.clone(),
                name,
                owned: true,
                ..Default::default()
            });
            (id, playlist)
        }
        ImportTarget::Existing(id) => {
            let playlist = existing.cloned().context("target playlist disappeared")?;
            (id, playlist)
        }
    };
    let mut known = HashSet::new();
    if existing.is_some() {
        if let Ok(tracks) = client.playlist_tracks(&playlist_id).await {
            known.extend(tracks.into_iter().filter_map(|track| track.id));
        }
    }
    let mut added = Vec::new();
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
        let mut matched = None;
        for term in external_playlist::search_terms(external) {
            if let Ok(candidates) = client.search(&term).await
                && let Some(found) = external_playlist::best_match(external, &candidates)
                && matched
                    .as_ref()
                    .is_none_or(|best: &external_playlist::Match| found.score > best.score)
            {
                matched = Some(found);
            }
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        if cancel.load(Ordering::Relaxed) {
            progress.phase = ImportPhase::Cancelled;
            break;
        }
        match matched {
            Some(found) => {
                let track = found.track;
                match track.id {
                    None => progress.unmatched += 1,
                    Some(track_id) if known.contains(&track_id) => progress.unmatched += 1,
                    Some(track_id) => {
                        progress.phase = ImportPhase::Adding;
                        match client.add_track_to_playlist(&playlist_id, &track_id).await {
                            Ok(()) => {
                                known.insert(track_id.clone());
                                added.push(track_id);
                                progress.success += 1;
                            }
                            Err(error) => {
                                progress.failed += 1;
                                progress.error = Some(format!("{error:#}"));
                                progress.phase = ImportPhase::Failed;
                                progress.done = position + 1;
                                updates.send(progress.clone()).ok();
                                break;
                            }
                        }
                        progress.phase = ImportPhase::Matching;
                    }
                }
            }
            None => progress.unmatched += 1,
        }
        progress.done = position + 1;
        updates.send(progress.clone()).ok();
    }
    Ok(Outcome { playlist, added })
}
