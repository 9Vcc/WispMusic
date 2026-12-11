use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use music::progress;
use music::{Album, ReleaseType, SavedArtist, Track};

use super::index::{Changes, Index, Remembered};
use super::remote;
use super::wire::{self, Tagged};

const SEPARATORS: [char; 8] = ['-', '–', '—', '.', '_', '·', ':', ' '];

/// How many threads read tags at once. Past this a spinning disk seeks more than it reads.
const MAX_READERS: usize = 8;

const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav", "aiff", "aif", "aifc", "wv",
    "ape", "webm", "mka",
];

#[derive(Default)]
pub struct Scanned {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<SavedArtist>,
    pub portraits: HashMap<String, String>,
    pub banners: HashMap<String, String>,
    /// Old track id to new track id for files that moved within the scanned folders, when their
    /// size and tags identify exactly one departure and one arrival.
    pub moved: Vec<(String, String)>,
    /// Folders and files the scan could not read, for a warning after it ends.
    pub issues: Vec<String>,
}

impl Scanned {
    /// The id a track has now, following the moves this scan found. A queue that still names
    /// the file's old path reads through this to the track on disk.
    pub fn current_id(&self, id: &str) -> String {
        let mut current = id.to_owned();
        for _ in 0..8 {
            if self
                .tracks
                .iter()
                .any(|track| track.id.as_deref() == Some(current.as_str()))
            {
                break;
            }
            let Some((_, new)) = self.moved.iter().find(|(old, _)| old == &current) else {
                break;
            };
            current = new.clone();
        }
        current
    }
}

/// One file the walk turned up. A file in a folder whose time has not moved is taken on trust:
/// its time and size come from the index and it is never stat'd, let alone opened.
pub(super) struct Found {
    pub path: PathBuf,
    pub mtime: i64,
    pub size: u64,
    /// Whether the index already holds the tags for exactly this time and size.
    pub known: bool,
}

/// One folder the walk entered, with the time it was listed at.
pub(super) struct Folder {
    pub path: PathBuf,
    pub mtime: i64,
    /// Whether the index was trusted for its contents, which also settles its art.
    pub known: bool,
    /// The files in it named like album art, a portrait or a banner. Only a folder listed from disk
    /// has them.
    pub images: Vec<PathBuf>,
}

/// One track as this scan has it, beside what the index should record for its file.
pub(super) struct Reading {
    pub path: PathBuf,
    pub mtime: i64,
    pub size: u64,
    /// The track and album tags, kept so dating and labelling an album never reopens a file.
    pub tagged: Tagged,
    /// Whether the file was opened this time round, so its row has to be written back.
    pub fresh: bool,
}

/// What a folder answered about its album art and an artist portrait and banner.
pub(super) struct Look {
    pub path: PathBuf,
    pub mtime: i64,
    pub cover: Option<String>,
    pub portrait: Option<String>,
    pub banner: Option<String>,
    pub fresh: bool,
}

/// Scans every root and merges the results into one library: tracks are collected from all
/// roots before albums/artists are grouped, so the same artist or album spread across more
/// than one folder still merges into a single entry, seamlessly.
///
/// Only what changed is read. The index holds every file's time, size and tags, and every
/// folder's time, so a folder that has not been touched is listed from memory and the files in
/// it are never opened. A folder's time moves when an entry is added, removed or renamed, so an
/// edit in place hides from it: Wisp's own tag editor drops the file it wrote from the index,
/// and the Rescan button lists every folder, which is what makes it thorough. A thorough scan
/// of folders on network storage falls back to the quicker one, where every stat is a round
/// trip to the server.
pub fn scan(roots: &[PathBuf], cache_dir: &Path, index: &Index, thorough: bool) -> Scanned {
    let thorough = thorough && !remote::any(roots);
    let started = std::time::Instant::now();
    let progress = progress::start();
    let mut scanned = Scanned::default();
    let remembered = index.load();

    let mut files = Vec::new();
    let mut folders = Vec::new();
    let mut reached = Vec::new();
    let mut unavailable = Vec::new();
    for root in roots {
        reached.push(root.clone());
        walk(
            root,
            &remembered,
            &mut files,
            &mut folders,
            &progress,
            thorough,
            &mut unavailable,
        );
    }
    // A folder the walk could not reach keeps what the index remembers of it: its files come
    // back as unplayable entries and its cover as the record's own, so an unreachable share does
    // not lose its art or its songs from the catalogue.
    let failed = |path: &Path| {
        unavailable
            .iter()
            .any(|(folder, _)| path.starts_with(folder))
    };
    files.retain(|file| !failed(&file.path));
    folders.retain(|folder| !failed(&folder.path));
    let found = files.len();
    // Every folder is looked at again for an artist portrait, so the count covers both passes
    // and the percentage does not sit at full while the second one runs.
    progress.found(found + folders.len());
    let walked = started.elapsed();
    if !progress.live() {
        return scanned;
    }

    let read_issues = Mutex::new(Vec::new());
    let mut readings = read_tags(
        &files,
        &remembered,
        roots,
        cache_dir,
        &progress,
        &read_issues,
    );
    for (path, known) in remembered.files.iter().filter(|(path, _)| failed(path)) {
        let mut tagged = known.tagged.clone();
        tagged.track.playable = false;
        readings.push(Reading {
            path: path.clone(),
            mtime: known.mtime,
            size: known.size,
            tagged,
            fresh: false,
        });
    }
    readings.sort_by(|a, b| a.path.cmp(&b.path));
    let read = started.elapsed();
    if !progress.live() {
        return scanned;
    }
    scanned.issues = unavailable
        .iter()
        .map(|(_, issue)| issue.clone())
        .collect();
    scanned.issues.extend(
        read_issues
            .into_inner()
            .unwrap_or_else(|error| error.into_inner())
            .into_iter()
            .map(|(_, issue)| issue),
    );

    let mut looks = look_at_folders(&folders, &remembered, &readings, &progress);
    for (path, seen) in remembered.folders.iter().filter(|(path, _)| failed(path)) {
        looks.push(Look {
            path: path.clone(),
            mtime: seen.mtime,
            cover: seen.cover.clone(),
            portrait: seen.portrait.clone(),
            banner: seen.banner.clone(),
            fresh: false,
        });
    }
    looks.sort_by(|a, b| a.path.cmp(&b.path));
    if !progress.live() {
        return scanned;
    }

    let changes = Changes::between(&remembered, &readings, &looks, &reached);
    let mut readings = readings;
    hang_folder_art(&mut readings, &looks, cache_dir);
    let opened = readings.iter().filter(|reading| reading.fresh).count();
    (scanned.portraits, scanned.banners) = name_artist_art(&looks, &readings);
    scanned.moved = moved_files(&remembered, &readings, &reached);
    let parsed: Vec<Tagged> = readings.into_iter().map(|reading| reading.tagged).collect();
    scanned.albums = group_albums(&parsed, &looks);
    scanned.artists = group_artists(&parsed, &scanned.portraits, &scanned.albums);
    scanned.tracks = parsed.into_iter().map(|tagged| tagged.track).collect();
    index.save(&changes);

    log::debug!(
        "local: scanned {found} files and {} folders in {}ms \
         ({}ms walking, {}ms reading {opened} changed tags, {}ms portraits), \
         {} tracks over {} albums",
        folders.len(),
        started.elapsed().as_millis(),
        walked.as_millis(),
        (read - walked).as_millis(),
        (started.elapsed() - read).as_millis(),
        scanned.tracks.len(),
        scanned.albums.len()
    );
    scanned
}

/// Finds files that moved within the folders still being scanned: a path the index knew is
/// gone, a path it did not is new, and their size and tags identify exactly one of each. A
/// copied file leaves both ends present, and two identical files leave the match ambiguous, so
/// neither counts as a move.
fn moved_files(
    remembered: &Remembered,
    readings: &[Reading],
    reached: &[PathBuf],
) -> Vec<(String, String)> {
    let present: HashSet<&Path> = readings
        .iter()
        .map(|reading| reading.path.as_path())
        .collect();
    let mut gone: HashMap<String, Vec<String>> = HashMap::new();
    for (path, known) in &remembered.files {
        if present.contains(path.as_path())
            || !reached.iter().any(|root| path.starts_with(root))
            || !known.tagged.track.playable
        {
            continue;
        }
        let Some(id) = known.tagged.track.id.clone() else {
            continue;
        };
        gone.entry(move_key(&known.tagged.track, known.size))
            .or_default()
            .push(id);
    }
    if gone.is_empty() {
        return Vec::new();
    }

    let mut arrived: HashMap<String, Vec<String>> = HashMap::new();
    for reading in readings {
        if remembered.files.contains_key(&reading.path) {
            continue;
        }
        let Some(id) = reading.tagged.track.id.clone() else {
            continue;
        };
        arrived
            .entry(move_key(&reading.tagged.track, reading.size))
            .or_default()
            .push(id);
    }

    let mut moved: Vec<(String, String)> = gone
        .into_iter()
        .filter_map(|(key, olds)| {
            let arrivals = arrived.remove(&key)?;
            (olds.len() == 1 && arrivals.len() == 1).then(|| (olds[0].clone(), arrivals[0].clone()))
        })
        .collect();
    moved.sort();
    moved
}

/// What a file's size and tags say about which file it is, for matching a departure with an
/// arrival. Two files that agree on all of it are indistinguishable, which is why a match is
/// only taken when one of each is left.
fn move_key(track: &Track, size: u64) -> String {
    format!(
        "{size}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}",
        track.name,
        track.artists,
        track.album,
        track.duration.as_millis()
    )
}

/// Reads the tags of every file the index does not already hold. Each one is a file open and a
/// tag parse, as much waiting on the disk as parsing, which is why it is spread over threads.
fn read_tags(
    files: &[Found],
    remembered: &Remembered,
    roots: &[PathBuf],
    cache_dir: &Path,
    progress: &progress::Scan,
    issues: &Mutex<Vec<(PathBuf, String)>>,
) -> Vec<Reading> {
    spread(files, progress, |found| {
        let mut reading = match found.known {
            true => remembered.files.get(&found.path).map(|known| Reading {
                path: found.path.clone(),
                mtime: found.mtime,
                size: found.size,
                tagged: known.tagged.clone(),
                fresh: false,
            }),
            false => read_one(&found.path, roots, cache_dir).map(|tagged| Reading {
                path: found.path.clone(),
                mtime: found.mtime,
                size: found.size,
                tagged,
                fresh: true,
            }),
        };
        if reading.is_none() {
            issues
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push((
                    found.path.clone(),
                    format!("cannot read audio file {}", found.path.display()),
                ));
            reading = remembered.files.get(&found.path).map(|known| {
                let mut tagged = known.tagged.clone();
                tagged.track.playable = false;
                Reading {
                    path: found.path.clone(),
                    mtime: known.mtime,
                    size: known.size,
                    tagged,
                    fresh: false,
                }
            });
        }
        progress.read();
        reading
    })
}

/// One file's tags, with the folders above it standing in for whatever the tag does not say.
fn read_one(path: &Path, roots: &[PathBuf], cache_dir: &Path) -> Option<Tagged> {
    let artist_hint = path
        .parent()
        .and_then(Path::parent)
        .filter(|dir| roots.iter().any(|root| dir.starts_with(root)))
        .map(folder_name);
    let (album_hint, _) = path
        .parent()
        .map(|dir| dated(&folder_name(dir)))
        .unwrap_or_default();
    let album_hint = (!album_hint.is_empty()).then_some(album_hint);

    wire::track_from_file(
        path,
        artist_hint.as_deref(),
        album_hint.as_deref(),
        cache_dir,
    )
}

/// Runs `work` over every item, a contiguous chunk to a thread, and returns what it kept in the
/// order it was given. Order is what the album grouping, the songs list and the first portrait
/// found all go by, so the chunks are joined in turn rather than raced together.
fn spread<T, R>(
    items: &[T],
    progress: &progress::Scan,
    work: impl Fn(&T) -> Option<R> + Sync,
) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZero::get)
        .min(MAX_READERS);
    let chunk = items.len().div_ceil(threads).max(1);

    std::thread::scope(|scope| {
        let workers: Vec<_> = items
            .chunks(chunk)
            .map(|chunk| {
                scope.spawn(|| {
                    chunk
                        .iter()
                        .take_while(|_| progress.live())
                        .filter_map(&work)
                        .collect::<Vec<_>>()
                })
            })
            .collect();

        workers
            .into_iter()
            .filter_map(|worker| worker.join().ok())
            .flatten()
            .collect()
    })
}

/// Settles every folder's album art and, for a folder named after an artist, its portrait and
/// banner. A folder the index was trusted for answers from the index. The rest answer from the
/// images the walk saw while listing them, so this touches no disk. A folder matching no artist is
/// recorded without either, so a folder that only becomes an artist's later needs a thorough
/// Rescan.
fn look_at_folders(
    folders: &[Folder],
    remembered: &Remembered,
    readings: &[Reading],
    progress: &progress::Scan,
) -> Vec<Look> {
    let named: HashSet<String> = readings
        .iter()
        .flat_map(|reading| &reading.tagged.track.artist_refs)
        .map(|artist| wire::artist_id(&artist.name))
        .collect();

    folders
        .iter()
        .map(|folder| {
            let known = folder
                .known
                .then(|| remembered.folders.get(&folder.path))
                .flatten();
            let (cover, portrait, banner) = match known {
                Some(seen) => (
                    seen.cover.clone(),
                    seen.portrait.clone(),
                    seen.banner.clone(),
                ),
                None => (
                    wire::cover_among(&folder.images),
                    named
                        .contains(&wire::artist_id(&folder_name(&folder.path)))
                        .then(|| wire::portrait_among(&folder.images))
                        .flatten(),
                    named
                        .contains(&wire::artist_id(&folder_name(&folder.path)))
                        .then(|| wire::banner_among(&folder.images))
                        .flatten(),
                ),
            };
            progress.read();
            Look {
                path: folder.path.clone(),
                mtime: folder.mtime,
                cover,
                portrait,
                banner,
                fresh: known.is_none(),
            }
        })
        .collect()
}

/// Gives every track without a picture of its own the art of its folder, or of the album folder
/// above a disc folder. This runs on every scan rather than once per file, because adding or
/// renaming a cover moves the folder's time but not the time of the tracks in it.
fn hang_folder_art(readings: &mut [Reading], looks: &[Look], cache_dir: &Path) {
    let art = folder_art(looks);
    for reading in readings {
        let track = &mut reading.tagged.track;
        if track
            .cover
            .as_deref()
            .is_some_and(|cover| wire::is_embedded(cover, cache_dir))
        {
            continue;
        }
        let album = wire::album_folder(&reading.path);
        track.cover = reading
            .path
            .parent()
            .and_then(|dir| art.get(dir))
            .or_else(|| art.get(album))
            .map(|cover| (*cover).clone());
    }
}

/// Each folder that has album art, keyed by the folder. Built from the looks the scan already has,
/// so it costs no disk access.
fn folder_art(looks: &[Look]) -> HashMap<&Path, &String> {
    looks
        .iter()
        .filter_map(|look| Some((look.path.as_path(), look.cover.as_ref()?)))
        .collect()
}

/// Files each portrait and banner under the artist its folder is named after, first one in walk
/// order.
fn name_artist_art(
    looks: &[Look],
    readings: &[Reading],
) -> (HashMap<String, String>, HashMap<String, String>) {
    let artists: HashSet<String> = readings
        .iter()
        .flat_map(|reading| &reading.tagged.track.artist_refs)
        .map(|artist| wire::artist_id(&artist.name))
        .collect();

    let mut portraits = HashMap::new();
    let mut banners = HashMap::new();
    for look in looks {
        if look.portrait.is_none() && look.banner.is_none() {
            continue;
        }
        let artist = wire::artist_id(&folder_name(&look.path));
        if !artists.contains(&artist) {
            continue;
        }
        if let Some(portrait) = &look.portrait {
            portraits
                .entry(artist.clone())
                .or_insert_with(|| portrait.clone());
        }
        if let Some(banner) = &look.banner {
            banners
                .entry(artist)
                .or_insert_with(|| banner.clone());
        }
    }
    (portraits, banners)
}

/// Groups tracks into albums by the id each one carries, in scan order. An album is credited to
/// the first album artist its tags name, or to the artists all of its tracks share, and takes the
/// first release type and label any of its tracks names. Its art is the album folder's own cover
/// when there is one, so a single with different art in the first track does not replace it.
fn group_albums(parsed: &[Tagged], looks: &[Look]) -> Vec<Album> {
    let art = folder_art(looks);
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();

    for (index, tagged) in parsed.iter().enumerate() {
        let Some(id) = &tagged.track.album_id else {
            continue;
        };
        if !groups.contains_key(id) {
            order.push(id.clone());
        }
        groups.entry(id.clone()).or_default().push(index);
    }

    order
        .into_iter()
        .filter_map(|id| {
            let indices = groups.get(&id)?;
            let mut tracks: Vec<Track> = indices.iter().map(|&i| parsed[i].track.clone()).collect();
            tracks.sort_by_key(|track| (track.disc_number, track.track_number, track.name.clone()));

            let album_artists = indices
                .iter()
                .map(|&i| &parsed[i].album_artists)
                .find(|artists| !artists.is_empty())
                .cloned()
                .unwrap_or_else(|| wire::shared_artists(&tracks));
            let name = tracks[0].album.clone();
            let year = album_year(indices, parsed);
            let date = album_date(indices, parsed);
            let release = indices
                .iter()
                .find_map(|&i| parsed[i].release)
                .unwrap_or(ReleaseType::Album);
            let label = indices
                .iter()
                .map(|&i| &parsed[i].label)
                .find(|label| !label.is_empty())
                .cloned()
                .unwrap_or_default();
            // The folder is the one the album's first track plays from, with a disc folder such
            // as `CD1` standing for the album folder above it.
            let folder_cover = tracks[0]
                .id
                .as_deref()
                .and_then(wire::path_from_track_id)
                .and_then(|path| art.get(wire::album_folder(path)))
                .map(|cover| (*cover).clone());

            let mut album = wire::album_from_tracks(
                &id,
                &name,
                &album_artists,
                &tracks,
                year,
                &date,
                release,
                label,
            );
            // The album folder's own cover replaces the art the first track brought with it.
            if let Some(cover) = folder_cover {
                album.cover_large = Some(cover.clone());
                album.cover = Some(cover);
            }
            Some(album)
        })
        .collect()
}

/// The date an album is released on: the first date any of its tracks carries, to the day when
/// the tags give one, and the interval any track or its folder's name dates it by when none does.
/// The dates come from the scan's own reads, so dating an album of a hundred tracks costs nothing
/// on top.
fn album_date(indices: &[usize], parsed: &[Tagged]) -> String {
    indices
        .iter()
        .map(|&i| parsed[i].date.as_str())
        .find(|date| !date.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            indices
                .iter()
                .map(|&i| parsed[i].year)
                .find(|year| *year > 0)
                .map(|year| year.to_string())
        })
        .or_else(|| {
            parsed[indices[0]]
                .track
                .id
                .as_deref()
                .and_then(wire::path_from_track_id)
                .and_then(Path::parent)
                .and_then(|dir| dated(&folder_name(dir)).1)
                .map(|year| year.to_string())
        })
        .unwrap_or_default()
}

/// The year an album is dated by: the first year any of its tracks carries, and the year in its
/// folder's name when none of them does. The years come from the scan's own reads, so dating an
/// album of a hundred tracks costs nothing on top.
fn album_year(indices: &[usize], parsed: &[Tagged]) -> i32 {
    indices
        .iter()
        .map(|&i| parsed[i].year)
        .find(|year| *year > 0)
        .or_else(|| {
            parsed[indices[0]]
                .track
                .id
                .as_deref()
                .and_then(wire::path_from_track_id)
                .and_then(Path::parent)
                .and_then(|dir| dated(&folder_name(dir)).1)
        })
        .unwrap_or(0)
}

/// Groups track credits by artist id, keeping the first spelling and best available cover.
fn group_artists(
    parsed: &[Tagged],
    portraits: &HashMap<String, String>,
    albums: &[Album],
) -> Vec<SavedArtist> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();

    for (index, tagged) in parsed.iter().enumerate() {
        let track = &tagged.track;
        for artist_ref in &track.artist_refs {
            let id = artist_ref
                .id
                .clone()
                .unwrap_or_else(|| wire::artist_id(&artist_ref.name));
            if !groups.contains_key(&id) {
                order.push(id.clone());
            }
            groups.entry(id).or_default().push(index);
        }
    }

    order
        .into_iter()
        .filter_map(|id| {
            let indices = groups.get(&id)?;
            let name = indices.iter().find_map(|&i| {
                parsed[i].track.artist_refs.iter().find_map(|artist_ref| {
                    (artist_ref.id.as_deref() == Some(id.as_str())).then(|| artist_ref.name.clone())
                })
            })?;
            let cover = portraits
                .get(&id)
                .cloned()
                .or_else(|| {
                    albums
                        .iter()
                        .find(|album| {
                            album
                                .artist_refs
                                .iter()
                                .any(|album_ref| album_ref.id.as_deref() == Some(id.as_str()))
                        })
                        .and_then(|album| album.cover.clone())
                })
                .or_else(|| indices.iter().find_map(|&i| parsed[i].track.cover.clone()));
            Some(SavedArtist {
                id,
                name,
                cover,
                added_at: indices
                    .iter()
                    .filter_map(|&i| parsed[i].track.added_at)
                    .max(),
            })
        })
        .collect()
}

/// One pass over a folder tree, collecting the audio files to read and the folders to look for
/// portraits in. A folder whose time matches the index is listed from memory: no listing of it,
/// and no stat for any file in it but one whose stored row no longer parses. Children come out
/// sorted either way, so the library holds the same order whichever path a folder took.
fn walk(
    dir: &Path,
    remembered: &Remembered,
    files: &mut Vec<Found>,
    folders: &mut Vec<Folder>,
    progress: &progress::Scan,
    thorough: bool,
    unavailable: &mut Vec<(PathBuf, String)>,
) {
    let Some((mtime, _)) = stat(dir) else {
        unavailable.push((
            dir.to_path_buf(),
            format!("cannot read folder {}", dir.display()),
        ));
        return;
    };
    let known = !thorough && remembered.unchanged(dir, mtime);
    let at = folders.len();
    folders.push(Folder {
        path: dir.to_path_buf(),
        mtime,
        known,
        images: Vec::new(),
    });

    match known {
        true => {
            let Some(children) = remembered.children(dir) else {
                return;
            };
            for path in &children.files {
                if !is_audio_file(path) {
                    continue;
                }
                let found = match remembered.files.get(path) {
                    Some(known) => Found {
                        path: path.clone(),
                        mtime: known.mtime,
                        size: known.size,
                        known: true,
                    },
                    None => {
                        let Some((mtime, size)) = stat(path) else {
                            continue;
                        };
                        Found {
                            path: path.clone(),
                            mtime,
                            size,
                            known: false,
                        }
                    }
                };
                files.push(found);
            }
            for child in &children.folders {
                if !progress.live() {
                    return;
                }
                walk(
                    child,
                    remembered,
                    files,
                    folders,
                    progress,
                    thorough,
                    unavailable,
                );
            }
        }
        false => {
            let Ok(read) = std::fs::read_dir(dir) else {
                unavailable.push((
                    dir.to_path_buf(),
                    format!("cannot read folder {}", dir.display()),
                ));
                return;
            };
            let mut here: Vec<(PathBuf, bool)> = read
                .filter_map(|entry| entry.ok())
                .map(|entry| {
                    let path = entry.path();
                    let folder = is_folder(&entry, &path);
                    (path, folder)
                })
                .collect();
            here.sort();
            folders[at].images = here
                .iter()
                .filter(|(path, folder)| !folder && path.file_name().is_some_and(wire::is_art))
                .map(|(path, _)| path.clone())
                .collect();
            for (path, folder) in here {
                if !progress.live() {
                    return;
                }
                if folder {
                    walk(
                        &path,
                        remembered,
                        files,
                        folders,
                        progress,
                        thorough,
                        unavailable,
                    );
                } else if is_audio_file(&path) {
                    let Some((mtime, size)) = stat(&path) else {
                        continue;
                    };
                    let known = remembered
                        .files
                        .get(&path)
                        .is_some_and(|known| known.mtime == mtime && known.size == size);
                    files.push(Found {
                        path,
                        mtime,
                        size,
                        known,
                    });
                }
            }
        }
    }
    progress.walking(files.len() + folders.len());
}

/// Whether a listed entry is a folder, without a stat where the listing already said so. A
/// share charges for every stat, and a big library has one entry per track; a symlink is the one
/// case that still has to be followed to find out.
pub(super) fn is_folder(entry: &std::fs::DirEntry, path: &Path) -> bool {
    match entry.file_type() {
        Ok(kind) if !kind.is_symlink() => kind.is_dir(),
        _ => path.is_dir(),
    }
}

/// When a path was last written, as whole nanoseconds since the epoch, and how big it is.
/// Nanoseconds keep a file written twice inside one second apart.
fn stat(path: &Path) -> Option<(i64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    let mtime = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .min(i64::MAX as u128) as i64;
    Some((mtime, metadata.len()))
}

fn dated(name: &str) -> (String, Option<i32>) {
    let name = name.trim();
    if let Some(dated) = leading_year(name) {
        return dated;
    }
    if let Some(dated) = trailing_year(name) {
        return dated;
    }
    if let Some(dated) = trailing_plain_year(name) {
        return dated;
    }

    (name.to_owned(), None)
}

fn plausible(year: i32) -> bool {
    (1000..=2999).contains(&year)
}

fn leading_year(name: &str) -> Option<(String, Option<i32>)> {
    let (open, rest) = match name.strip_prefix(['[', '(']) {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    let (digits, rest) = rest
        .split_at_checked(4)
        .filter(|(_, rest)| !rest.starts_with(|letter: char| letter.is_ascii_digit()))?;
    let year = digits.parse::<i32>().ok().filter(|year| plausible(*year))?;
    let rest = match open {
        true => rest.strip_prefix([']', ')'])?,
        false => rest,
    };
    let rest = rest.trim_start_matches(SEPARATORS).trim();
    match rest.is_empty() {
        true => None,
        false => Some((rest.to_owned(), Some(year))),
    }
}

fn trailing_year(name: &str) -> Option<(String, Option<i32>)> {
    let rest = name.strip_suffix([']', ')'])?;
    let cut = rest.len().checked_sub(4)?;
    let (rest, digits) = rest.split_at_checked(cut)?;
    let year = digits.parse::<i32>().ok().filter(|year| plausible(*year))?;
    let rest = rest.strip_suffix(['[', '('])?.trim();
    match rest.is_empty() {
        true => None,
        false => Some((rest.to_owned(), Some(year))),
    }
}

fn trailing_plain_year(name: &str) -> Option<(String, Option<i32>)> {
    let cut = name.len().checked_sub(4)?;
    let (rest, digits) = name.split_at_checked(cut)?;
    let year = digits.parse::<i32>().ok().filter(|year| plausible(*year))?;
    let rest = rest.trim_end_matches(SEPARATORS).trim();
    match rest.is_empty() {
        true => None,
        false => Some((rest.to_owned(), Some(year))),
    }
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string())
}

/// Whether the walk takes this file as music. A macOS resource fork beside a real file carries
/// the same extension and none of its audio, so it never counts.
pub(super) fn is_audio_file(path: &Path) -> bool {
    if path
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"._"))
    {
        return false;
    }

    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            AUDIO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        })
}

#[cfg(test)]
mod tests {
    use super::super::tags::tests::flac;
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::file::{AudioFile, TaggedFileExt};
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::probe::Probe;
    use std::fs;
    use std::sync::{Mutex, MutexGuard};

    /// The scan generation is process-wide: whichever test starts a scan last cancels every other
    /// one in flight, so the tests that start one take this in turn.
    static SCANNING: Mutex<()> = Mutex::new(());

    /// The lock without the poisoning, so one failing test does not take the rest with it.
    fn alone() -> MutexGuard<'static, ()> {
        SCANNING.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, []).unwrap();
    }

    #[test]
    fn a_moved_id_follows_the_alias_chain_to_the_file_on_disk() {
        let scanned = Scanned {
            moved: vec![
                ("local:a".to_owned(), "local:b".to_owned()),
                ("local:b".to_owned(), "local:c".to_owned()),
            ],
            tracks: vec![Track {
                id: Some("local:c".to_owned()),
                playable: true,
                ..Default::default()
            }],
            ..Default::default()
        };

        assert_eq!(scanned.current_id("local:a"), "local:c");
        assert_eq!(scanned.current_id("local:c"), "local:c");
        assert_eq!(scanned.current_id("local:elsewhere"), "local:elsewhere");
    }

    /// An empty folder and an index of its own, so one test never sees another's rows.
    fn scratch(name: &str) -> (PathBuf, Index) {
        let dir = std::env::temp_dir().join(name);
        let database = std::env::temp_dir().join(format!("{name}-index.sqlite"));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&database);
        (dir, Index::new(storage::Cache::at(database)))
    }

    /// A tag edit that keeps the file's dates is read on the next scan all the same, since the
    /// edit drops the file from the index instead of waiting for its time to move.
    #[test]
    fn an_edit_keeping_the_file_dates_is_read_again() {
        let _scanning = alone();
        let (dir, index) = scratch("wisp-scan-test-keep-dates");
        let track = dir.join("track.flac");
        fs::create_dir_all(&dir).unwrap();
        flac(&track, &["TITLE=Old"]);
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(&track)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        let roots = std::slice::from_ref(&dir);
        assert_eq!(scan(roots, &dir, &index, false).tracks[0].added_at, Some(1_000_000));

        let mut edited = super::super::tags::read(&track).unwrap();
        edited.title = "New".to_owned();
        super::super::tags::rewrite(&track, true, |path| {
            super::super::tags::write(path, &edited)
        })
        .unwrap();
        index.forget(std::slice::from_ref(&track));

        assert_eq!(fs::metadata(&track).unwrap().modified().unwrap(), long_ago);
        let rescanned = scan(roots, &dir, &index, false);
        assert_eq!(rescanned.tracks[0].name, "New");
        assert_eq!(rescanned.tracks[0].added_at, Some(1_000_000));
    }

    #[test]
    fn audio_files_exclude_appledouble_sidecars() {
        for (name, expected) in [
            ("track.mp3", true),
            ("._track.mp3", false),
            ("._track.flac", false),
            (".hidden.mp3", true),
            ("track._demo.mp3", true),
            ("notes.txt", false),
            ("track.FLAC", true),
            ("._folder/track.mp3", true),
        ] {
            assert_eq!(is_audio_file(Path::new(name)), expected, "{name}");
        }
    }

    #[test]
    fn scans_ignore_new_and_previously_indexed_appledouble_files() {
        let _scanning = alone();
        let name = "wisp-scan-test-appledouble";
        let (dir, index) = scratch(name);
        let track = dir.join("track.flac");
        let sidecar = dir.join("._track.flac");
        touch(&sidecar);
        super::super::tags::tests::flac(&track, &["TITLE=Track"]);

        let roots = std::slice::from_ref(&dir);
        let first = scan(roots, &dir, &index, false);
        assert_eq!(first.tracks.len(), 1);
        assert!(index.load().files.contains_key(&track));
        assert!(!index.load().files.contains_key(&sidecar));

        // Seed a row from the old scanner without changing the folder's modification time.
        let database = std::env::temp_dir().join(format!("{name}-index.sqlite"));
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute(
                "INSERT INTO local_files (path, parent, mtime, size, track)
                 SELECT ?, parent, mtime, size, track FROM local_files WHERE path = ?",
                rusqlite::params![sidecar.to_string_lossy(), track.to_string_lossy()],
            )
            .unwrap();
        let remembered = index.load();
        assert!(remembered.files.contains_key(&sidecar));
        assert!(remembered.unchanged(&dir, stat(&dir).unwrap().0));

        let cached = scan(roots, &dir, &index, false);
        assert_eq!(cached.tracks.len(), 1);
        assert_eq!(cached.tracks[0].id, first.tracks[0].id);
        let remembered = index.load();
        assert!(remembered.files.contains_key(&track));
        assert!(!remembered.files.contains_key(&sidecar));

        index.distrust();
        let rescanned = scan(roots, &dir, &index, false);
        assert_eq!(rescanned.tracks.len(), 1);
        assert_eq!(rescanned.tracks[0].id, first.tracks[0].id);
        assert!(sidecar.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ignores_non_audio_files() {
        let _scanning = alone();
        let (dir, index) = scratch("wisp-scan-test-ignore");
        touch(&dir.join("notes.txt"));
        let scanned = scan(std::slice::from_ref(&dir), &dir, &index, false);
        assert!(scanned.tracks.is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_root_yields_nothing() {
        let _scanning = alone();
        let (dir, index) = scratch("wisp-scan-test-missing");
        let scanned = scan(std::slice::from_ref(&dir), &dir, &index, false);
        assert!(scanned.tracks.is_empty());
        assert!(scanned.albums.is_empty());
    }

    #[test]
    fn a_folder_opening_with_a_year_gives_the_album_and_the_year() {
        assert_eq!(dated("1999 - Album"), ("Album".to_owned(), Some(1999)));
        assert_eq!(dated("[2004] Album"), ("Album".to_owned(), Some(2004)));
    }

    #[test]
    fn an_album_is_dated_to_the_day_its_tracks_give() {
        let tagged = |path: &str, date: &str, year: i32| Tagged {
            track: Track {
                id: Some(wire::track_id(Path::new(path))),
                ..Track::default()
            },
            album_artist: None,
            album_artists: Vec::new(),
            year,
            date: date.to_owned(),
            release: None,
            label: String::new(),
        };
        let parsed = [
            tagged("/music/2019 - Album/1.mp3", "", 2019),
            tagged("/music/2019 - Album/2.mp3", "2020-05-01", 2020),
        ];

        assert_eq!(album_date(&[0, 1], &parsed), "2020-05-01");
        assert_eq!(album_date(&[0], &parsed), "2019");
    }

    #[test]
    fn a_longer_number_opening_a_folder_is_not_a_year() {
        assert_eq!(dated("10000 Days"), ("10000 Days".to_owned(), None));
        assert_eq!(dated("20000 Leagues"), ("20000 Leagues".to_owned(), None));
    }

    #[test]
    fn walks_nested_folders_for_stray_audio_files() {
        let _scanning = alone();
        let (dir, _) = scratch("wisp-scan-test-stragglers");
        touch(&dir.join("top.mp3"));
        touch(&dir.join("a/b/c/deep.flac"));
        touch(&dir.join("a/b/c/notes.txt"));

        let mut found = Vec::new();
        let mut folders = Vec::new();
        let mut unavailable: Vec<(PathBuf, String)> = Vec::new();
        walk(
            &dir,
            &Remembered::default(),
            &mut found,
            &mut folders,
            &music::progress::start(),
            false,
            &mut unavailable,
        );
        assert!(unavailable.is_empty());

        let paths: Vec<PathBuf> = found.into_iter().map(|file| file.path).collect();
        assert_eq!(
            paths,
            vec![dir.join("a/b/c/deep.flac"), dir.join("top.mp3")]
        );
        let mut walked: Vec<PathBuf> = folders.into_iter().map(|folder| folder.path).collect();
        walked.sort();
        assert_eq!(
            walked,
            vec![
                dir.clone(),
                dir.join("a"),
                dir.join("a/b"),
                dir.join("a/b/c")
            ]
        );
        fs::remove_dir_all(&dir).ok();
    }

    /// Gives a FLAC written by `flac` a front cover of `art` in its tags.
    fn with_front_cover(path: &Path, art: &[u8]) {
        let mut file = Probe::open(path).unwrap().read().unwrap();
        file.primary_tag_mut().expect("a tag").push_picture(
            Picture::unchecked(art.to_vec())
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Jpeg)
                .build(),
        );
        file.save_to_path(path, WriteOptions::default()).unwrap();
    }

    /// Scans one album of two tracks in `Artist/Album`. The first track carries embedded front
    /// art, and the album folder holds a `cover.jpg` when `folder_cover` is set. Returns the scan,
    /// the album folder and the cache the embedded art went into.
    fn scan_album(name: &str, folder_cover: bool) -> (Scanned, PathBuf, PathBuf) {
        let (dir, index) = scratch(name);
        let cache = std::env::temp_dir().join(format!("{name}-cache"));
        let _ = fs::remove_dir_all(&cache);
        let album = dir.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let first = album.join("01.flac");
        flac(
            &first,
            &[
                "ALBUM=Album",
                "ALBUMARTIST=Artist",
                "TITLE=Single",
                "TRACKNUMBER=1",
            ],
        );
        with_front_cover(&first, &[0xFF, 0xD8, 1, 2, 3]);
        flac(
            &album.join("02.flac"),
            &[
                "ALBUM=Album",
                "ALBUMARTIST=Artist",
                "TITLE=Two",
                "TRACKNUMBER=2",
            ],
        );
        if folder_cover {
            fs::write(album.join("cover.jpg"), [0xFF, 0xD8, 9, 9, 9]).unwrap();
        }

        let scanned = scan(std::slice::from_ref(&dir), &cache, &index, false);
        (scanned, album, cache)
    }

    /// The track of `scanned` that carries `number` as its track number.
    fn numbered(scanned: &Scanned, number: u32) -> &Track {
        scanned
            .tracks
            .iter()
            .find(|track| track.track_number == number)
            .expect("a track")
    }

    #[test]
    fn a_folder_cover_wins_over_the_first_tracks_embedded_art() {
        let _scanning = alone();
        let (scanned, album, _) = scan_album("wisp-scan-test-folder-cover-wins", true);
        let folder = format!("file://{}", album.join("cover.jpg").display());

        assert_eq!(scanned.albums.len(), 1);
        assert_eq!(scanned.albums[0].cover.as_deref(), Some(folder.as_str()));
        assert_eq!(
            scanned.albums[0].cover_large.as_deref(),
            Some(folder.as_str())
        );
    }

    #[test]
    fn an_album_without_a_folder_cover_takes_the_first_tracks_embedded_art() {
        let _scanning = alone();
        let (scanned, _, cache) = scan_album("wisp-scan-test-folder-cover-absent", false);
        let embedded = numbered(&scanned, 1).cover.clone().expect("embedded art");

        assert!(wire::is_embedded(&embedded, &cache));
        assert_eq!(scanned.albums[0].cover.as_deref(), Some(embedded.as_str()));
    }

    #[test]
    fn a_folder_cover_leaves_each_tracks_own_art_alone() {
        let _scanning = alone();
        let (scanned, album, cache) = scan_album("wisp-scan-test-folder-cover-tracks", true);
        let folder = format!("file://{}", album.join("cover.jpg").display());

        let first = numbered(&scanned, 1).cover.clone().expect("embedded art");
        assert!(wire::is_embedded(&first, &cache));
        assert_eq!(
            numbered(&scanned, 2).cover.as_deref(),
            Some(folder.as_str())
        );
    }

    #[test]
    fn an_album_keeps_its_release_type_across_an_index_from_before_it() {
        let _scanning = alone();
        let name = "wisp-scan-test-release-type";
        let (dir, index) = scratch(name);
        let album = dir.join("Sylosis/The Path");
        fs::create_dir_all(&album).unwrap();
        for number in 1..=5 {
            let title = format!("TITLE=Track {number}");
            let track = format!("TRACKNUMBER={number}");
            let comments = [
                "ALBUM=The Path",
                "ALBUMARTIST=Sylosis",
                "RELEASETYPE=ep",
                title.as_str(),
                track.as_str(),
            ];
            super::super::tags::tests::flac(&album.join(format!("0{number}.flac")), &comments);
        }

        let first = scan(std::slice::from_ref(&dir), &dir, &index, false);
        assert_eq!(first.albums.len(), 1);
        assert_eq!(first.albums[0].release_type, ReleaseType::Ep);

        let database = std::env::temp_dir().join(format!("{name}-index.sqlite"));
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute("UPDATE local_files SET track = '[null, null, null]'", [])
            .unwrap();
        let second = scan(std::slice::from_ref(&dir), &dir, &index, false);

        assert_eq!(second.tracks.len(), 5);
        assert_eq!(second.albums[0].release_type, ReleaseType::Ep);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_artist_folder_banner_is_picked_up_without_replacing_cover_or_portrait() {
        let _scanning = alone();
        let (dir, index) = scratch("wisp-scan-artist-banner");
        let artist_dir = dir.join("Radiohead");
        let album_dir = artist_dir.join("OK Computer");
        fs::create_dir_all(&album_dir).unwrap();
        flac(
            &album_dir.join("01.flac"),
            &[
                "ALBUM=OK Computer",
                "ALBUMARTIST=Radiohead",
                "ARTIST=Radiohead",
                "TITLE=Airbag",
            ],
        );
        let banner = artist_dir.join("Banner.png");
        fs::write(&banner, [0x89, b'P', b'N', b'G']).unwrap();

        let roots = std::slice::from_ref(&dir);
        let first = scan(roots, &dir, &index, false);
        let artist_id = wire::artist_id("Radiohead");
        let expected = format!("file://{}", banner.display());

        assert_eq!(
            first.banners.get(&artist_id).map(String::as_str),
            Some(expected.as_str())
        );
        assert!(!first.portraits.contains_key(&artist_id));
        assert_eq!(first.albums[0].cover, None);

        // A cached quick scan returns the banner from the folder index.
        let cached = scan(roots, &dir, &index, false);
        assert_eq!(
            cached.banners.get(&artist_id).map(String::as_str),
            Some(expected.as_str())
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_older_folder_index_without_banners_picks_up_existing_banner_files() {
        let _scanning = alone();
        let name = "wisp-scan-old-index-banner";
        let dir = std::env::temp_dir().join(name);
        let database = std::env::temp_dir().join(format!("{name}-index.sqlite"));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&database);
        let artist_dir = dir.join("Radiohead");
        let album_dir = artist_dir.join("In Rainbows");
        fs::create_dir_all(&album_dir).unwrap();
        flac(
            &album_dir.join("01.flac"),
            &[
                "ALBUM=In Rainbows",
                "ALBUMARTIST=Radiohead",
                "ARTIST=Radiohead",
                "TITLE=15 Step",
            ],
        );
        let banner = artist_dir.join("banner.jpg");
        fs::write(&banner, [0xFF, 0xD8, 0xFF]).unwrap();

        // Seed a cache database from before `local_dirs` had a `banner` column.
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE local_dirs (
                     path TEXT PRIMARY KEY,
                     parent TEXT NOT NULL,
                     mtime INTEGER NOT NULL,
                     cover TEXT,
                     portrait TEXT
                 );",
            )
            .unwrap();
        let stamp = stat(&artist_dir).unwrap().0;
        connection
            .execute(
                "INSERT INTO local_dirs (path, parent, mtime, cover, portrait) VALUES (?, ?, ?, NULL, NULL)",
                rusqlite::params![
                    artist_dir.to_string_lossy(),
                    dir.to_string_lossy(),
                    stamp
                ],
            )
            .unwrap();
        drop(connection);

        let index = Index::new(storage::Cache::at(database));
        let scanned = scan(std::slice::from_ref(&dir), &dir, &index, false);
        let artist_id = wire::artist_id("Radiohead");
        let expected = format!("file://{}", banner.display());

        assert_eq!(
            scanned.banners.get(&artist_id).map(String::as_str),
            Some(expected.as_str())
        );
        fs::remove_dir_all(&dir).ok();
    }
}
