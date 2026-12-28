//! Which releases are one album put out more than once. Few services say so, so the names tell:
//! a deluxe edition, a remaster or a concert keeps the name of the album and adds to it, mostly
//! in brackets. One release of each album stands for all of them, the plainest there is.

use std::cmp::Reverse;
use std::collections::HashSet;

use crate::{Album, ReleaseType};

/// What kinds of release can be versions of each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Bucket {
    Single,
    Record,
}

/// How far a release is from the plain studio album, nearest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Grade {
    Plain,
    Explicit,
    Remaster,
    Clean,
    Extended,
    Recording,
}

const KINDS: [&str; 2] = [" - single", " - ep"];

const VERSION_WORDS: &[(&str, Grade)] = &[
    ("explicit", Grade::Explicit),
    ("uncensored", Grade::Explicit),
    ("remaster", Grade::Remaster),
    ("remastered", Grade::Remaster),
    ("reissue", Grade::Remaster),
    ("mono", Grade::Remaster),
    ("stereo", Grade::Remaster),
    ("censored", Grade::Clean),
    ("clean", Grade::Clean),
    ("edited", Grade::Clean),
    ("anniversary", Grade::Extended),
    ("bonus", Grade::Extended),
    ("deluxe", Grade::Extended),
    ("expanded", Grade::Extended),
    ("edition", Grade::Extended),
    ("version", Grade::Extended),
    ("special", Grade::Extended),
    ("limited", Grade::Extended),
    ("extended", Grade::Extended),
    ("collector", Grade::Extended),
    ("collectors", Grade::Extended),
    ("exclusive", Grade::Extended),
    ("live", Grade::Recording),
    ("mix", Grade::Recording),
    ("remix", Grade::Recording),
    ("remixed", Grade::Recording),
    ("remixes", Grade::Recording),
    ("acoustic", Grade::Recording),
    ("instrumental", Grade::Recording),
    ("instrumentals", Grade::Recording),
    ("karaoke", Grade::Recording),
    ("demo", Grade::Recording),
    ("demos", Grade::Recording),
    ("unplugged", Grade::Recording),
    ("orchestral", Grade::Recording),
    ("acapella", Grade::Recording),
    ("slowed", Grade::Recording),
    ("sped", Grade::Recording),
    ("commentary", Grade::Recording),
];

/// The releases that are another version of one that stands for them in a listing.
pub fn repeats(releases: &[Album]) -> HashSet<String> {
    groups(releases)
        .into_iter()
        .flat_map(|group| group.into_iter().skip(1))
        .map(|seat| releases[seat].id.clone())
        .collect()
}

/// `releases` with every album shown once, in the order they came in.
pub fn distinct(mut releases: Vec<Album>) -> Vec<Album> {
    let repeats = repeats(&releases);
    releases.retain(|album| !repeats.contains(&album.id));
    releases
}

/// The other versions of the release `id` among `releases`, plainest first. Empty when the
/// listing does not hold it.
pub fn versions(releases: &[Album], id: &str) -> Vec<Album> {
    groups(releases)
        .into_iter()
        .find(|group| group.iter().any(|&seat| releases[seat].id == id))
        .into_iter()
        .flatten()
        .map(|seat| &releases[seat])
        .filter(|album| album.id != id)
        .cloned()
        .collect()
}

/// A release name without what some services add to say the kind of the release.
pub fn without_kind(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    KINDS
        .iter()
        .find_map(|kind| lower.ends_with(kind).then(|| &name[..name.len() - kind.len()]))
        .unwrap_or(name)
}

/// The seats of `releases`, grouped by album, with the release that stands for each album first
/// and the rest from the plainest on.
fn groups(releases: &[Album]) -> Vec<Vec<usize>> {
    let names: Vec<(String, Grade)> = releases.iter().map(|album| read(&album.name)).collect();
    let buckets: Vec<Bucket> = releases
        .iter()
        .map(|album| match album.release_type {
            ReleaseType::Single => Bucket::Single,
            _ => Bucket::Record,
        })
        .collect();

    let mut seats: Vec<usize> = (0..releases.len()).collect();
    seats.sort_by_key(|&seat| {
        let year = Some(year(&releases[seat])).filter(|year| *year > 0);
        (names[seat].1, year.unwrap_or(u32::MAX), seat)
    });

    let mut groups: Vec<Vec<usize>> = Vec::new();
    for seat in seats {
        let home = groups.iter().position(|group| {
            let first = group[0];
            buckets[first] == buckets[seat]
                && names[first].0 == names[seat].0
                && same_artist(&releases[first], &releases[seat])
                && same_album(
                    &releases[first],
                    &releases[seat],
                    names[first].1,
                    names[seat].1,
                )
        });
        match home {
            Some(group) => groups[group].push(seat),
            None => groups.push(vec![seat]),
        }
    }
    for group in &mut groups {
        group.sort_by_key(|&seat| {
            (
                names[seat].1,
                Reverse(names[seat].0.len()),
                year(&releases[seat]) == 0,
                year(&releases[seat]),
                releases[seat].track_count,
                seat,
            )
        });
    }
    groups
}

/// Whether two releases of one plain name are one album. An artist can use a name for years, so
/// plain releases have to come out within a year of each other; a release whose name marks it a
/// version may come out years later, as a remaster does.
fn same_album(left: &Album, right: &Album, left_grade: Grade, right_grade: Grade) -> bool {
    let (first, second) = (year(left), year(right));
    if first == 0 || second == 0 {
        return true;
    }
    match (left_grade == Grade::Plain, right_grade == Grade::Plain) {
        (true, true) => first.abs_diff(second) <= 1,
        _ => first + 1 >= second || second + 1 >= first,
    }
}

fn same_artist(left: &Album, right: &Album) -> bool {
    left.artist_refs.is_empty() || right.artist_refs.is_empty() || left.shares_artist(right)
}

fn year(album: &Album) -> u32 {
    let parsed: u32 = album
        .release_date
        .get(..4)
        .and_then(|year| year.parse().ok())
        .unwrap_or(0);
    match parsed {
        0 => album.year.unsigned_abs(),
        year => year,
    }
}

/// Reads `name` apart into the folded album name and how far it is from the plain release.
fn read(name: &str) -> (String, Grade) {
    let name = without_kind(name.trim())
        .replace(['（', '［'], "(")
        .replace(['）', '］'], ")");
    let mut grade = Grade::Plain;
    let mut kept = String::new();
    let mut rest = name.as_str();
    while let Some(open) = rest.find(['(', '[']) {
        let Some(close) = closing(&rest[open..]) else {
            break;
        };
        let end = open + close;
        kept.push_str(&rest[..open]);
        let clause = &rest[open + 1..end];
        let found = graded(clause);
        grade = grade.max(found.1);
        if found.1 == Grade::Plain || !found.0.trim().is_empty() {
            kept.push(' ');
            kept.push_str(&found.0);
        }
        kept.push(' ');
        rest = &rest[end + 1..];
    }
    kept.push_str(rest);

    let mut base = kept.trim();
    if let Some((front, back)) = base.rsplit_once(" - ") {
        let found = graded(back);
        if found.1 != Grade::Plain && found.0.trim().is_empty() {
            base = front;
            grade = grade.max(found.1);
        }
    }
    let base = fold(base);
    match base.is_empty() {
        true => (fold(&name), Grade::Plain),
        false => (base, grade),
    }
}

/// Where the bracket `text` opens with is closed, counting the ones inside it.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    text.char_indices().find_map(|(at, letter)| {
        match letter {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(at)
    })
}

/// What of a clause belongs to the name of the album, and how far it is from the plain release.
/// Words before the first version word stay in the name; those after it only tell the version.
fn graded(clause: &str) -> (String, Grade) {
    let words = split_words(clause);
    let mut grade = Grade::Plain;
    let mut kept = String::new();
    let mut versioned = false;
    for word in &words {
        let word = word.as_str();
        if is_version_word(word) {
            versioned = true;
            grade = grade.max(word_grade(word));
        } else if !versioned {
            kept.push(' ');
            kept.push_str(word);
        }
    }
    match (grade, versioned) {
        (Grade::Plain, false) => (clause.to_owned(), Grade::Plain),
        _ => (kept, grade),
    }
}

fn split_words(text: &str) -> Vec<String> {
    text.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn is_version_word(word: &str) -> bool {
    VERSION_WORDS.iter().any(|(known, _)| *known == word)
        || word.starts_with(|letter: char| letter.is_ascii_digit())
}

fn word_grade(word: &str) -> Grade {
    VERSION_WORDS
        .iter()
        .find(|(known, _)| *known == word)
        .map(|(_, grade)| *grade)
        .unwrap_or(Grade::Plain)
}

/// `text` in lowercase letters and digits with one space between its words. An apostrophe parts
/// no word and a point between digits stays.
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

    fn album(id: &str, name: &str, year: i32) -> Album {
        Album {
            id: id.to_owned(),
            name: name.to_owned(),
            year,
            release_type: ReleaseType::Album,
            ..Album::default()
        }
    }

    #[test]
    fn an_edition_is_a_repeat_of_the_plain_album() {
        let releases = vec![
            album("deluxe", "Short n' Sweet (Deluxe)", 2024),
            album("plain", "Short n' Sweet", 2024),
            album("remaster", "Nevermind [2011 Remaster]", 2011),
            album("nevermind", "Nevermind", 1991),
        ];
        let repeats = repeats(&releases);
        assert!(repeats.contains("deluxe"));
        assert!(repeats.contains("remaster"));
        assert!(!repeats.contains("plain"));
        assert!(!repeats.contains("nevermind"));
        assert_eq!(versions(&releases, "plain"), vec![releases[0].clone()]);
    }
}
