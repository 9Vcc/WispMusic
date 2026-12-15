use std::collections::HashSet;

use super::*;

/// The queue rows picked in the panel, by the occurrence identity of each song, so a pick stays
/// with its song while the queue moves under it.
#[derive(Clone, Default)]
pub(super) struct Picked {
    uids: HashSet<String>,
    /// The row a shift click walks from.
    anchor: Option<String>,
}

impl Picked {
    fn clear(&mut self) {
        self.uids.clear();
        self.anchor = None;
    }

    fn is_empty(&self) -> bool {
        self.uids.is_empty()
    }

    fn holds(&self, uid: &str) -> bool {
        self.uids.contains(uid)
    }

    /// Picks `uid` as a click does: alone, toggled into the set with the secondary modifier, or
    /// as a walk from the anchor to it with shift, over the rows `order` lists. Unpicking the
    /// anchor hands it to the nearest picked row after it, or before it, as the table does.
    pub(super) fn pick(&mut self, uid: &str, order: &[String], extend: bool, toggle: bool) {
        if toggle {
            if self.uids.insert(uid.to_owned()) {
                self.anchor = Some(uid.to_owned());
            } else {
                self.uids.remove(uid);
                if self.anchor.as_deref() == Some(uid) {
                    self.anchor = self.nearest(uid, order);
                }
            }
            return;
        }
        if extend && let Some(anchor) = self.anchor.as_ref() {
            let from = order.iter().position(|held| held == anchor);
            let to = order.iter().position(|held| held == uid);
            if let (Some(from), Some(to)) = (from, to) {
                let (low, high) = (from.min(to), from.max(to));
                self.uids = order[low..=high].iter().cloned().collect();
                return;
            }
        }
        self.uids.clear();
        self.uids.insert(uid.to_owned());
        self.anchor = Some(uid.to_owned());
    }

    /// The picked row closest to `uid` in `order`, looking after it first.
    fn nearest(&self, uid: &str, order: &[String]) -> Option<String> {
        let at = order.iter().position(|held| held == uid)?;
        let (before, after) = order.split_at(at);
        after
            .iter()
            .chain(before.iter().rev())
            .find(|held| self.holds(held))
            .cloned()
    }

    /// Drops picks `listed` no longer answers for, and the anchor with its row.
    fn retain(&mut self, listed: impl Fn(&str) -> bool) {
        self.uids.retain(|uid| listed(uid));
        if self
            .anchor
            .as_deref()
            .is_some_and(|anchor| !self.uids.contains(anchor))
        {
            self.anchor = None;
        }
    }
}

impl Aside {
    pub(super) fn rows(
        &self,
        listing: QueueView,
        sections: Sections,
        cx: &mut Context<Self>,
    ) -> gpui::UniformList {
        let from = listing
            .origin(cx)
            .and_then(|origin| self.playing_from(&origin, cx));
        let drop_gap = self.drop_gap;
        let upcoming = sections.upcoming;
        let audible = listing.playing;
        // The picked rows the rows draw as picked, and the pins a drag of them carries.
        let selection = self.picked.clone();
        let past_selection = self.past_picked.clone();
        let group = self.picked_pins(cx);
        let past_group = self.past_picked_pins(cx);
        // A uniform list only draws rows inside its padding, so the space under a see-through
        // player bar is made of blank rows, which keeps the songs scrolling under it drawn.
        let under = (self.bottom(cx) / cx.theme().metrics.list_row).ceil() as usize;

        uniform_list(
            "queue-rows",
            sections.len() + under + TAIL_ROWS,
            cx.processor(move |_, range: Range<usize>, window, cx| {
                let reach = (range.len() as f32 * PREFETCH_REACH).ceil() as usize;
                let near = (range.start.saturating_sub(reach)..range.start)
                    .chain(range.end..(range.end + reach).min(sections.len()));
                let revision = listing.revision(cx);
                let row = |index, cx: &mut Context<Self>| match sections.slot(index) {
                    None => div().into_any_element(),
                    Some(Slot::Header(key)) => {
                        let label = section_label(key, index, cx);
                        match (key, from.clone()) {
                            ("queue-now-playing", Some((name, place))) => label
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(cx.theme().text(Text::Small))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(BULLET),
                                )
                                .child(faint(cx).child(ui::spoken("queue-from", t!("queue-from"))))
                                .child(source_link(name, place, cx))
                                .into_any_element(),
                            _ => label.into_any_element(),
                        }
                    }
                    Some(Slot::Track(position)) => {
                        let Some(track) = listing.track(position, cx) else {
                            return div().into_any_element();
                        };
                        let drop_line = match (position.upcoming(), drop_gap) {
                            (Some(queued), Some(gap)) if gap == queued => Some(Edge::Above),
                            (Some(queued), Some(gap))
                                if gap == upcoming && queued + 1 == upcoming =>
                            {
                                Some(Edge::Below)
                            }
                            _ => None,
                        };
                        let look = RowLook {
                            playing: audible && position == QueuePosition::Current,
                            drop_line,
                            queued: listing.kind(position, cx) == Some(state::QueueKind::Queued),
                            picked: listing.uid(position, cx).is_some_and(|uid| match position {
                                QueuePosition::Upcoming(_) => selection.holds(&uid),
                                QueuePosition::Past(_) => past_selection.holds(&uid),
                                QueuePosition::Current => false,
                            }),
                        };
                        let group = match position {
                            QueuePosition::Past(_) => &past_group,
                            _ => &group,
                        };
                        let place = track_place(&sections, position);
                        Self::row(track, index, position, revision, look, group, place, cx)
                            .into_any_element()
                    }
                };
                let rows = range.map(|index| row(index, cx)).collect();
                for index in near {
                    prefetch(row(index, cx), window, cx);
                }
                rows
            }),
        )
    }

    /// The upcoming occurrence ids in the order the queue lists them.
    fn upcoming_uids(&self, cx: &App) -> Vec<String> {
        self.queue
            .read(cx)
            .upcoming_uids()
            .map(str::to_owned)
            .collect()
    }

    /// The picked rows as upcoming indices, in play order. An occurrence can sit in the history
    /// and in the queue at once (a replay), so the queue's own order answers which upcoming row
    /// a picked song is, never the first place the whole queue holds it. The queue is walked
    /// once, so a wide selection costs no more than the queue is long.
    fn picked_rows(&self, cx: &App) -> Vec<usize> {
        self.queue
            .read(cx)
            .upcoming_uids()
            .enumerate()
            .filter(|(_, uid)| self.picked.holds(uid))
            .map(|(index, _)| index)
            .collect()
    }

    /// The pins of the picked songs in queue order, which a drag of the selection carries out of
    /// the queue. Stations and songs without an id stay behind, though a move within the queue
    /// takes every picked row.
    fn picked_pins(&self, cx: &App) -> Rc<[Pin]> {
        let queue = self.queue.read(cx);
        song_pins(&self.picked, queue.upcoming().zip(queue.upcoming_uids()))
    }

    /// The pins of the picked history songs in play order, which a drag copies into the queue.
    fn past_picked_pins(&self, cx: &App) -> Rc<[Pin]> {
        let queue = self.queue.read(cx);
        song_pins(&self.past_picked, queue.past().zip(queue.past_uids()))
    }

    /// The picked rows a drag pressed on upcoming row `held` moves together, when that row is
    /// one of several picked. A drag from a row outside the selection moves that row alone.
    pub(super) fn picked_move(&self, held: Spot, cx: &App) -> Option<Vec<usize>> {
        let rows = self.picked_rows(cx);
        (rows.len() > 1 && rows.contains(&held.index)).then_some(rows)
    }

    /// Picks the queue row `uid` as a click with `modifiers` does, over the rows the queue lists.
    pub(super) fn pick(&mut self, uid: &str, extend: bool, toggle: bool, cx: &mut Context<Self>) {
        let order = self.upcoming_uids(cx);
        self.past_picked.clear();
        self.picked.pick(uid, &order, extend, toggle);
        cx.notify();
    }

    /// Picks the history row `uid` as a click does, over the rows the history lists.
    pub(super) fn pick_past(&mut self, uid: &str, extend: bool, toggle: bool, cx: &mut Context<Self>) {
        let order: Vec<String> = self.queue.read(cx).past_uids().map(str::to_owned).collect();
        self.picked.clear();
        self.past_picked.pick(uid, &order, extend, toggle);
        cx.notify();
    }

    fn has_picks(&self) -> bool {
        !self.picked.is_empty() || !self.past_picked.is_empty()
    }

    fn clear_picks(&mut self) {
        self.picked.clear();
        self.past_picked.clear();
    }

    /// Drops picks for songs the queue no longer lists, or every pick over another device's
    /// queue, which this app does not edit. A song that plays again can sit in the history and
    /// the queue at once, so only the upcoming entries keep a pick, and the upcoming ids are
    /// gathered once rather than searched for each pick.
    pub(super) fn settle_picked(&mut self, editable: bool, cx: &App) {
        if !editable {
            self.clear_picks();
            return;
        }
        let queue = self.queue.read(cx);
        let listed: HashSet<&str> = queue.upcoming_uids().collect();
        self.picked.retain(|uid| listed.contains(uid));
        let played: HashSet<&str> = queue.past_uids().collect();
        self.past_picked.retain(|uid| played.contains(uid));
    }

    /// Clears every pick on Escape, which the workspace sends as `Deselect` or `Dismiss`, or lets
    /// the key go on when nothing is picked. While a drag of the picks runs, the key does nothing.
    pub(super) fn deselect(&mut self, cx: &mut Context<Self>) {
        if !self.has_picks() {
            cx.propagate();
            return;
        }
        // A drag carries the picks it started with, so they stay until it ends.
        if cx.has_active_drag() {
            return;
        }
        self.clear_picks();
        cx.notify();
    }

    /// Clears every pick after a press that landed on no row.
    pub(super) fn drop_picks(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.row_pressed) || !self.has_picks() {
            return;
        }
        self.clear_picks();
        cx.notify();
    }
}

/// The part of a queue row that names who queued the song: a bullet, their round picture or
/// initials, and "Added by NAME".
pub(super) fn adder(added: &Contributor, theme: &ui::Theme) -> Div {
    let face = theme.text(Text::Small) * ADDER_FACE;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .child(BULLET)
        .child(match &added.avatar {
            Some(image) => Avatar::new(Some(image.clone()))
                .size(face)
                .into_any_element(),
            None => Initials::new(added.name.clone(), face).into_any_element(),
        })
        .child(t!("queue-added-by", name = added.name.as_str()))
}

/// Where the song at `position` stands among every song the queue lists, counted from one and
/// leaving out the section headings, and how many songs that is.
pub(super) fn track_place(sections: &Sections, position: QueuePosition) -> (usize, usize) {
    let current = usize::from(sections.current);
    let before = match position {
        QueuePosition::Past(at) => at,
        QueuePosition::Current => sections.past,
        QueuePosition::Upcoming(at) => sections.past + current + at,
    };
    (before + 1, sections.past + current + sections.upcoming)
}

/// The song pins of the `tracks` whose occurrence ids `picked` holds, in their order. Fewer
/// than two picks carry nothing, since a single row drags its own pin.
fn song_pins<'a>(picked: &Picked, tracks: impl Iterator<Item = (&'a Track, &'a str)>) -> Rc<[Pin]> {
    if picked.uids.len() < 2 {
        return Rc::from([]);
    }
    tracks
        .filter(|(_, uid)| picked.holds(uid))
        .filter_map(|(track, _)| track.pin())
        .filter(|pin| pin.kind == PinKind::Song)
        .collect()
}

pub(super) fn source_link(name: SharedString, to: Destination, cx: &App) -> impl IntoElement {
    let theme = *cx.theme();
    let text = StyledText::new(name.clone());
    let layout = text.layout().clone();

    div()
        .id("queue-source")
        .role(Role::Link)
        .aria_label(name.clone())
        .min_w_0()
        .flex_shrink(1.)
        .truncate()
        .tails()
        .text_size(theme.text(Text::Small))
        .text_color(theme.muted_foreground)
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|style| style.underline())
        .link(to)
        .child(text)
        .tip_clipped(name, layout, Perch::Above)
        .glowed_text(theme.muted_foreground, theme.foreground)
}

#[cfg(test)]
mod tests {
    use super::Picked;

    fn listing(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn marks<'a>(picked: &Picked, order: &'a [String]) -> Vec<&'a str> {
        order
            .iter()
            .map(String::as_str)
            .filter(|uid| picked.holds(uid))
            .collect()
    }

    #[test]
    fn a_shift_click_walks_from_the_anchor_both_ways() {
        let order = listing(&["a", "b", "c", "d"]);
        let mut picked = Picked::default();

        picked.pick("b", &order, false, false);
        picked.pick("d", &order, true, false);
        assert_eq!(marks(&picked, &order), ["b", "c", "d"]);

        picked.pick("a", &order, true, false);
        assert_eq!(marks(&picked, &order), ["a", "b"]);
    }

    #[test]
    fn a_secondary_click_toggles_one_row() {
        let order = listing(&["a", "b", "c"]);
        let mut picked = Picked::default();

        picked.pick("a", &order, false, false);
        picked.pick("c", &order, false, true);
        assert_eq!(marks(&picked, &order), ["a", "c"]);

        picked.pick("a", &order, false, true);
        assert_eq!(marks(&picked, &order), ["c"]);
    }

    #[test]
    fn unpicking_the_anchor_hands_it_to_a_picked_row() {
        let order = listing(&["a", "b", "c", "d", "e"]);
        let mut picked = Picked::default();

        picked.pick("a", &order, false, false);
        picked.pick("c", &order, false, true);
        picked.pick("c", &order, false, true);
        picked.retain(|uid| order.iter().any(|held| held == uid));
        picked.pick("e", &order, true, false);
        assert_eq!(marks(&picked, &order), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn a_plain_click_narrows_to_its_row() {
        let order = listing(&["a", "b", "c"]);
        let mut picked = Picked::default();

        picked.pick("a", &order, false, false);
        picked.pick("c", &order, false, true);
        picked.pick("b", &order, false, false);
        assert_eq!(marks(&picked, &order), ["b"]);
    }

    #[test]
    fn pruning_drops_what_the_queue_no_longer_lists() {
        let order = listing(&["a", "b", "c"]);
        let mut picked = Picked::default();
        picked.pick("b", &order, false, false);
        picked.pick("c", &order, false, true);

        picked.retain(|uid| ["a", "b"].contains(&uid));
        assert_eq!(marks(&picked, &order), ["b"]);

        // the anchor goes too, so a shift click after it starts a new walk
        picked.retain(|uid| uid == "a");
        assert!(!picked.holds("b"));
        assert!(picked.anchor.is_none());
    }
}
