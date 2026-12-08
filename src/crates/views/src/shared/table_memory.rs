use std::collections::HashMap;

use gpui::{App, Entity};

use state::{AppSettings, FilterValue};
use ui::{Filter, FilterChange, Listing, TableDelegate, TableSource};

/// Settings keys for a table's layout and its sort and filters.
/// Separate keys let albums and playlists share columns while sorting independently.
#[derive(Clone, Copy)]
pub(crate) struct TableMemory<'a> {
    pub layout: &'a str,
    pub sort: &'a str,
}

impl<'a> TableMemory<'a> {
    /// A table whose layout, sort and filters all live under the one `key`.
    pub(crate) fn of(key: &'a str) -> Self {
        Self {
            layout: key,
            sort: key,
        }
    }

    /// Gives a table being built its stored layout and sort. A table with no sort stored keeps
    /// the one it was built with.
    pub(crate) fn recall<S: TableSource>(
        self,
        settings: &Entity<AppSettings>,
        delegate: &mut TableDelegate<S>,
        cx: &App,
    ) {
        let settings = settings.read(cx);
        delegate.set_layout(settings.table(self.layout), cx);
        if let Some(sorting) = settings.sorting(self.sort) {
            delegate.set_sorting(sorting, cx);
        }
    }

    /// Saves layout, sort and filters, retaining stored axes absent while rows load.
    /// A whole axis removes its stored filter.
    pub(crate) fn store(self, settings: &Entity<AppSettings>, table: &dyn Listing, cx: &mut App) {
        let layout = table.layout(cx);
        let sorting = table.sorting(cx);
        let axes = table.filters(cx);

        settings.update(cx, |settings, cx| {
            settings.set_table(self.layout, layout, cx);
            settings.set_sorting(self.sort, sorting, cx);
            let filters = snapshot(axes, settings.filters(self.sort).unwrap_or_default());
            settings.set_filters(self.sort, filters, cx);
        });
    }

    /// Restores known filters, clamping ranges to current bounds.
    /// A range covering all current rows stays unfiltered as the library grows.
    pub(crate) fn restore(self, settings: &Entity<AppSettings>, table: &dyn Listing, cx: &mut App) {
        restore(settings, table, self.sort, cx);
    }
}

/// Merges the current axes into the stored ones: a narrowed axis upserts its key, a whole one
/// drops it, and an axis the table does not name right now leaves storage alone. That last
/// rule is what keeps a saved year span alive while its rows are still loading, and resetting
/// a table clears its entry on the next store.
fn snapshot(axes: Vec<Filter>, into: HashMap<String, FilterValue>) -> HashMap<String, FilterValue> {
    let mut stored = into;
    for axis in axes {
        match axis {
            // A collapsed axis has no span to narrow: storing its only value would turn into a
            // one-row filter once a library with more rows loads this table again.
            Filter::Range(axis) if axis.whole() || axis.bounds.0 >= axis.bounds.1 => {
                stored.remove(axis.key);
            }
            Filter::Range(axis) => {
                stored.insert(
                    axis.key.to_owned(),
                    FilterValue::Range(axis.value.0, axis.value.1),
                );
            }
            Filter::Flag(axis) if axis.on => {
                stored.insert(axis.key.to_owned(), FilterValue::Flag(true));
            }
            Filter::Flag(axis) => {
                stored.remove(axis.key);
            }
        }
    }
    stored
}

/// Applies the stored axes a table has not narrowed itself yet. A span saved before its rows
/// arrived clamps to the current bounds; one that no longer overlaps them is dropped rather
/// than clamped, since clamping would pin it to the nearest edge and keep only that one row.
/// Stored keys the table no longer names are ignored.
fn restore(settings: &Entity<AppSettings>, table: &dyn Listing, key: &str, cx: &mut App) {
    let Some(stored) = settings.read(cx).filters(key) else {
        return;
    };
    for axis in table.filters(cx) {
        match axis {
            Filter::Range(axis) => {
                let Some(FilterValue::Range(low, high)) = stored.get(axis.key) else {
                    continue;
                };
                let (low, high) = (*low, *high);
                if low > high || high < axis.bounds.0 || low > axis.bounds.1 {
                    continue;
                }
                let value = (
                    low.clamp(axis.bounds.0, axis.bounds.1),
                    high.clamp(axis.bounds.0, axis.bounds.1),
                );
                if value != axis.bounds {
                    table.filter(FilterChange::Range(axis.key, value), cx);
                }
            }
            Filter::Flag(axis) => {
                let Some(FilterValue::Flag(on)) = stored.get(axis.key) else {
                    continue;
                };
                if *on != axis.on {
                    table.filter(FilterChange::Flag(axis.key, *on), cx);
                }
            }
        }
    }
}