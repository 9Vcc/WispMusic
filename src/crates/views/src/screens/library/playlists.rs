use std::cmp::Ordering;
use ui::{ActiveTheme as _, Filter, FilterChange, FlagAxis, Offer, RangeAxis, Unit};

use gpui::{AnyElement, IntoElement as _, App, Entity, TextAlign};
use i18n::t;
use music::Playlist;
use router::Destination;
use state::{Library, LibraryPart, LibraryState, Origin, Playback, Shelf};
use ui::rank::{ESSENTIAL, HANDY, NICE, SPARE};
use ui::{Cell, ColumnSpec, Menu, Pin, TableSource, Width};

use crate::shared::blend::{self, Joined, Reach};
use crate::shared::cells::{self, DATE, NUMBER, TRAILING};
use crate::shared::menus::playlist_menu;
use crate::shared::pins::Pinned as _;
use crate::shared::text::{folded, holds};

use super::albums::stops;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaylistField {
    Index,
    Cover,
    Name,
    Owner,
    TrackCount,
    Modified,
}

const COLUMN: ColumnSpec<PlaylistField> = ColumnSpec::filling(PlaylistField::Index);

const INDEX: ColumnSpec<PlaylistField> = ColumnSpec::numbering(PlaylistField::Index, NUMBER);

const COVER: ColumnSpec<PlaylistField> = ColumnSpec::artwork(PlaylistField::Cover);

const NAME: ColumnSpec<PlaylistField> = ColumnSpec {
    field: PlaylistField::Name,
    key: "name",
    header: "column-name",
    width: Width::Fill(0.55),
    rank: ESSENTIAL,
    ..COLUMN
};

const OWNER: ColumnSpec<PlaylistField> = ColumnSpec {
    field: PlaylistField::Owner,
    key: "owner",
    header: "column-owner",
    width: Width::Fill(0.45),
    rank: NICE,
    ..COLUMN
};

const TRACK_COUNT: ColumnSpec<PlaylistField> = ColumnSpec {
    field: PlaylistField::TrackCount,
    key: "tracks",
    header: "column-tracks",
    align: TextAlign::Right,
    width: Width::Fixed(TRAILING),
    rank: SPARE,
    ..COLUMN
};

const MODIFIED: ColumnSpec<PlaylistField> = ColumnSpec {
    field: PlaylistField::Modified,
    key: "modified",
    header: "column-modified",
    width: Width::Fixed(DATE),
    rank: HANDY,
    ..COLUMN
};

pub(super) const COLUMNS: &[ColumnSpec<PlaylistField>] =
    &[INDEX, COVER, NAME, OWNER, MODIFIED, TRACK_COUNT];

pub(super) struct PlaylistSource {
    library: Entity<Library>,
    playback: Entity<Playback>,
    owned: bool,
    /// The span of track counts the Tracks filter keeps, or every playlist while it is unset.
    tracks_span: Option<(f32, f32)>,
    /// The shelf the Local only or Streaming only filter keeps the playlists to.
    reach: Reach,
}

impl PlaylistSource {
    pub(super) fn shelved(library: Entity<Library>, playback: Entity<Playback>) -> Self {
        Self {
            library,
            playback,
            owned: false,
            tracks_span: None,
            reach: Reach::default(),
        }
    }

    /// Whether the page badges its local playlists, see `Reach::marks_local`.
    pub(super) fn marks_local(&self, cx: &App) -> bool {
        self.reach.marks_local(self.playlists(cx).mixed())
    }

    fn index_cell(&self, cell: &Cell<PlaylistField>, playlist: &Playlist, cx: &App) -> AnyElement {
        let origin = Origin::playlist(playlist.id.clone()).named(playlist.name.clone());
        let playing = self.playback.read(cx).playing_from(&origin, cx);
        let press = cells::toggle(&self.playback, playing, move |playback, cx| {
            playback.play_origin(origin.clone(), cx)
        });

        cells::IndexCell::new(cell)
            .playing(playing)
            .playable(true)
            .press(press)
            .into_any_element()
    }

    pub(super) fn at(&self, row: usize, cx: &App) -> Option<Playlist> {
        self.playlists(cx).get(row).cloned()
    }

    /// The playlists of both shelves, the streaming ones first.
    fn playlists<'a>(&self, cx: &'a App) -> Joined<'a, Playlist> {
        blend::joined(self.library.read(cx), LibraryState::playlists)
    }

    /// Every track count the playlists have, in order and without repeats. A playlist that
    /// reports no tracks is left out, since most providers report zero when they do not know.
    fn counts(&self, cx: &App) -> Vec<f32> {
        stops(
            self.playlists(cx)
                .iter()
                .map(|playlist| playlist.track_count as f32),
        )
    }
}

impl TableSource for PlaylistSource {
    type Field = PlaylistField;

    fn columns(&self) -> &'static [ColumnSpec<PlaylistField>] {
        COLUMNS
    }

    fn rows(&self, cx: &App) -> usize {
        self.playlists(cx).len()
    }

    fn matches(&self, row: usize, query: &str, cx: &App) -> bool {
        self.playlists(cx).get(row).is_some_and(|playlist| {
            (!self.owned || playlist.owned)
                && self.reach.keeps(&playlist.id)
                && self.tracks_span.is_none_or(|(low, high)| {
                    let count = playlist.track_count as f32;
                    playlist.track_count > 0 && count >= low - 0.5 && count <= high + 0.5
                })
                && (holds(&playlist.name, query) || holds(&playlist.owner, query))
        })
    }

    fn filter_axes(&self, cx: &App) -> Vec<Filter> {
        let mut axes = Vec::new();
        let counts = self.counts(cx);
        if let (Some(first), Some(last)) = (counts.first(), counts.last()) {
            let bounds = (*first, *last);
            let value = self.tracks_span.unwrap_or(bounds);
            axes.push(Filter::Range(
                RangeAxis {
                    key: "filter-tracks",
                    label: t!("filter-tracks"),
                    bounds,
                    value,
                    unit: Unit::Plain,
                    values: Some(counts),
                }
                .clamped(),
            ));
        }
        axes.push(Filter::Flag(FlagAxis {
            key: "filter-owned",
            label: t!("filter-owned"),
            on: self.owned,
            offer: Offer::Active,
        }));
        axes.extend(self.reach.axes(self.playlists(cx).mixed()));
        axes
    }

    fn filter(&mut self, change: FilterChange, _cx: &App) -> bool {
        if self.reach.filter(&change) {
            return true;
        }
        match change {
            FilterChange::Range("filter-tracks", value) => {
                self.tracks_span = Some(value);
                true
            }
            FilterChange::Flag("filter-owned", value) => {
                self.owned = value;
                true
            }
            FilterChange::Reset => {
                self.owned = false;
                self.tracks_span = None;
                self.reach = Reach::default();
                true
            }
            _ => false,
        }
    }

    fn filtered(&self, _cx: &App) -> bool {
        self.owned || self.tracks_span.is_some() || self.reach.active()
    }

    fn playing(&self, row: usize, cx: &App) -> bool {
        self.playlists(cx).get(row).is_some_and(|playlist| {
            let origin = Origin::playlist(playlist.id.clone());
            self.playback.read(cx).playing_from(&origin, cx).is_some()
        })
    }

    fn is_loading(&self, cx: &App) -> bool {
        blend::waiting(self.library.read(cx), LibraryPart::Playlists)
    }

    fn pin(&self, row: usize, cx: &App) -> Option<Pin> {
        self.playlists(cx).get(row)?.pin()
    }

    fn picking(&self) -> bool {
        true
    }

    fn context_menu(&self, rows: &[usize], _visible: &[PlaylistField], cx: &App) -> Option<Menu> {
        Some(playlist_menu(
            self.at(*rows.first()?, cx)?,
            self.playback.clone(),
            cx,
        ))
    }

    fn cell(&self, cell: Cell<PlaylistField>, cx: &mut App) -> AnyElement {
        let theme = *cx.theme();
        let muted = theme.muted_foreground;

        let Some(playlist) = self.playlists(cx).get(cell.row) else {
            return cells::blank(&cell);
        };

        if cell.field == PlaylistField::Index {
            return self.index_cell(&cell, playlist, cx);
        }

        match cell.field {
            PlaylistField::Cover => {
                cells::ArtworkCell::new(&cell, playlist.cover.clone()).into_any_element()
            }
            PlaylistField::Name => cells::TextCell::new(&cell, playlist.name.clone())
                .color(theme.foreground)
                .local(self.marks_local(cx) && Shelf::of(&playlist.id).local())
                .into_any_element(),
            PlaylistField::Owner => match playlist.owner_id.is_empty() {
                true => {
                    cells::TextCell::dimmed(&cell, playlist.owner.clone(), muted).into_any_element()
                }
                false => cells::LinkCell::new(
                    &cell,
                    "playlist-owner",
                    playlist.owner.clone(),
                    muted,
                    Destination::User(playlist.owner_id.clone().into()),
                )
                .into_any_element(),
            },
            PlaylistField::TrackCount => match playlist.track_count == 0 && !playlist.owned {
                true => cells::blank(&cell),
                false => {
                    cells::TextCell::dimmed(&cell, format!("{}", playlist.track_count), muted)
                        .into_any_element()
                }
            },
            PlaylistField::Modified => {
                cells::TextCell::dimmed(&cell, crate::shared::format::stamp(playlist.modified_at), muted)
                    .into_any_element()
            }
            PlaylistField::Index => cells::blank(&cell),
        }
    }

    fn compare(&self, field: PlaylistField, a: usize, b: usize, cx: &App) -> Ordering {
        let playlists = self.playlists(cx);
        let text = |index: usize, pick: fn(&Playlist) -> &str| {
            playlists.get(index).map(pick).unwrap_or_default()
        };

        match field {
            PlaylistField::Name => folded(
                text(a, |playlist| &playlist.name),
                text(b, |playlist| &playlist.name),
            ),
            PlaylistField::Owner => folded(
                text(a, |playlist| &playlist.owner),
                text(b, |playlist| &playlist.owner),
            ),
            PlaylistField::TrackCount => playlists
                .get(a)
                .map(|playlist| playlist.track_count)
                .cmp(&playlists.get(b).map(|playlist| playlist.track_count)),
            PlaylistField::Modified => playlists
                .get(a)
                .map(|playlist| playlist.modified_at)
                .cmp(&playlists.get(b).map(|playlist| playlist.modified_at)),
            PlaylistField::Index | PlaylistField::Cover => a.cmp(&b),
        }
    }
}
