//! Finding the releases that only gave out songs of a later one ahead of it, such as an album
//! released song by song. No service says so, so the track lists of the later releases tell.

use std::collections::{HashMap, HashSet};

use music::{Album, ReleaseType, Track};

/// How many months before an album a song of it may come out and still count as its advance single.
const LEAD: i64 = 18;

/// Which of an artist's releases only gave out songs of a later one ahead of it.
/// The caller loads whatever [`Advances::next`] names and hands it to [`Advances::read`] until
/// nothing more is asked for.
#[derive(Clone, Debug, Default)]
pub struct Advances {
    /// The folded song titles of every release read, empty for one that could not be read.
    songs: HashMap<String, HashSet<String>>,
    found: HashSet<String>,
}

impl Advances {
    /// Whether the release `id` is known to only give out songs of a later one.
    pub fn holds(&self, id: &str) -> bool {
        self.found.contains(id)
    }

    /// The release whose track list is needed next, newest first, or `None` once `releases` are
    /// settled. An album is asked for only while a release it may have taken in is still open,
    /// so a deluxe edition usually saves reading the plain one.
    pub fn next(&self, releases: &[Album]) -> Option<String> {
        releases.iter().find_map(|host| {
            releases
                .iter()
                .find_map(|single| self.missing(single, host))
                .cloned()
        })
    }

    /// The release whose track list is needed before anyone can tell whether `single` is an
    /// advance single of `host`, or `None` when that is known.
    fn missing<'a>(&self, single: &'a Album, host: &'a Album) -> Option<&'a String> {
        if self.holds(&single.id) || !may_precede(single, host) {
            return None;
        }
        match self.songs.get(&host.id) {
            None => Some(&host.id),
            Some(songs) => (single.track_count > 1
                && !self.songs.contains_key(&single.id)
                && songs.contains(&title(&single.name)))
            .then_some(&single.id),
        }
    }

    /// Takes in the track list of the release `id`. Songs that are not out yet do not count. A
    /// release that could not be loaded is handed in without tracks, so it is not asked for again.
    pub fn read(&mut self, releases: &[Album], id: &str, tracks: &[Track]) {
        let songs = tracks
            .iter()
            .filter(|track| track.id.is_some())
            .map(|track| title(&track.name))
            .filter(|title| !title.is_empty())
            .collect();
        self.songs.insert(id.to_owned(), songs);
        self.find(releases);
    }

    /// Finds the advance singles the track lists read so far tell. `releases` that got longer need
    /// it, since a new one may belong to an album that is read already.
    pub fn find(&mut self, releases: &[Album]) {
        let found: Vec<String> = releases
            .iter()
            .filter(|single| {
                releases
                    .iter()
                    .any(|host| may_precede(single, host) && self.takes_in(host, single))
            })
            .map(|single| single.id.clone())
            .collect();
        self.found.extend(found);
    }

    /// Whether `host` has the song `single` is named after and every other song on it. One with a
    /// remix or a B-side of its own is not an advance single.
    fn takes_in(&self, host: &Album, single: &Album) -> bool {
        let Some(songs) = self.songs.get(&host.id) else {
            return false;
        };
        let whole = match self.songs.get(&single.id) {
            Some(own) => !own.is_empty() && own.is_subset(songs),
            None => single.track_count <= 1,
        };
        whole && songs.contains(&title(&single.name))
    }
}

/// Whether `single` may be an advance single of `host`, going by their kinds, sizes and dates. A
/// host whose name marks another recording, such as a concert, takes in nothing.
fn may_precede(single: &Album, host: &Album) -> bool {
    matches!(single.release_type, ReleaseType::Single | ReleaseType::Ep)
        && matches!(host.release_type, ReleaseType::Album | ReleaseType::Ep)
        && single.id != host.id
        && (host.track_count == 0 || host.track_count > single.track_count)
        && leads(single, host)
        && !marked(&host.name)
}

/// Whether a release name carries words that mark another recording, such as a concert.
fn marked(name: &str) -> bool {
    const MARKERS: &[&str] = &[
        "live",
        "concert",
        "tour",
        "festival",
        "remix",
        "remixed",
        "acoustic",
        "instrumental",
        "karaoke",
        "unplugged",
    ];
    let lower = name.to_lowercase();
    lower
        .split(|letter: char| !letter.is_alphanumeric())
        .any(|word| MARKERS.contains(&word))
}

/// Whether `single` came out within [`LEAD`] of `host` and not after it. Where only the years are
/// known, the same year or the one before is close enough.
fn leads(single: &Album, host: &Album) -> bool {
    let month = |album: &Album| year_month(album);
    match (month(single), month(host)) {
        (Some((single_year, single_month)), Some((host_year, host_month))) => {
            (host_year, host_month) >= (single_year, single_month)
                && (host_year * 12 + host_month) - (single_year * 12 + single_month) <= LEAD
        }
        _ => {
            single.year > 0
                && host.year > 0
                && (0..=1).contains(&(host.year - single.year))
        }
    }
}

fn year_month(album: &Album) -> Option<(i64, i64)> {
    let mut parts = album.release_date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next().and_then(|month| month.parse().ok()).unwrap_or(6);
    (year > 0).then_some((year, month))
}

/// The name of a song or a release, folded for comparison. Whatever stands in brackets stays, so
/// a remix or a version with a guest is not taken for the song itself.
fn title(name: &str) -> String {
    fold(music::editions::without_kind(name))
}

fn fold(text: &str) -> String {
    let mut folded = String::new();
    let mut letters = text.chars().peekable();
    let mut last = ' ';
    while let Some(letter) = letters.next() {
        let next = letters.peek().copied().unwrap_or(' ');
        match letter {
            _ if letter.is_alphanumeric() => folded.extend(letter.to_lowercase()),
            '.' if last.is_ascii_digit() && next.is_ascii_digit() => folded.push('.'),
            '\'' | '’' | '‘' | '.' => {}
            _ if !folded.is_empty() && !folded.ends_with(' ') => folded.push(' '),
            _ => {}
        }
        last = letter;
    }
    match folded.trim() {
        "" => text.trim().to_owned(),
        folded => folded.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use music::Track;

    fn release(name: &str, kind: ReleaseType, tracks: u32, date: &str) -> Album {
        Album {
            id: format!("{name} {date}"),
            name: name.to_owned(),
            release_type: kind,
            track_count: tracks,
            year: date.get(..4).and_then(|year| year.parse().ok()).unwrap_or(0),
            release_date: date.to_owned(),
            ..Album::default()
        }
    }

    fn songs(names: &[&str]) -> Vec<Track> {
        names
            .iter()
            .map(|name| Track {
                id: Some(format!("track:{name}")),
                name: (*name).to_owned(),
                ..Track::default()
            })
            .collect()
    }

    #[test]
    fn a_single_with_songs_of_a_later_album_is_an_advance() {
        let releases = vec![
            release("Tsunami Sea", ReleaseType::Album, 11, "2025-03-07"),
            release("Perfect Soul", ReleaseType::Single, 2, "2024-11-17"),
            release("The Void", ReleaseType::Single, 1, "2024-09-06"),
        ];
        let mut advances = Advances::default();
        let id = advances.next(&releases).unwrap();
        assert_eq!(id, releases[0].id);
        advances.read(
            &releases,
            &id,
            &songs(&["Tsunami Sea", "Perfect Soul", "The Void"]),
        );
        assert!(!advances.holds(&releases[0].id));
        assert!(!advances.holds(&releases[1].id));
        assert!(advances.holds(&releases[2].id));
        let single = advances.next(&releases).unwrap();
        assert_eq!(single, releases[1].id);
        advances.read(&releases, &single, &songs(&["Perfect Soul"]));
        assert!(advances.holds(&releases[1].id));
        assert_eq!(advances.next(&releases), None);
    }
}
