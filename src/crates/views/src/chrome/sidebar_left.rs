use std::collections::HashSet;
use std::rc::Rc;

use ui::{
    ActiveTheme as _, Card, Deck, DraggedPin, Edge, MenuItem, Panel, Picker, Pin, PinKind,
    Pinnable as _, Popup, SNUG, Scroller, Shield, Side, Smooth as _, Spot, Text, Vacancy, drop_gap,
    drop_into, drop_marker,
};

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, DragMoveEvent, Entity, FontWeight, MouseButton, MouseDownEvent,
    Pixels, Point, Render, ScrollHandle, SharedString, svg,
};
use gpui::{Window, div, px};
use input::OpenSearch;
use music::Shape;
use router::{
    Destination, LibraryTab, NavEntry, Navigation, NavigationEvent, SettingsPage, navigate,
    open_settings,
};
use state::{
    Addition, AppSettings, Leaving, Library, Origin, PinSort, Pins, Playback, Shelf, Wisp,
};

use crate::chrome::sidebar_motion::SidebarMotion;

use crate::shared::menus::{ItemMenu, item_menu};
use crate::shared::nav::{entry_shown, nav_icon, nav_row};
use crate::shared::pins::leaving;
use crate::shared::playlist_editor::{Edit, PlaylistEditor};

/// The one drag list the pinned section keeps, so a pin dropped anywhere in it lands in order.
const PINS: &str = "sidebar-pins";

/// The sidebar's navigation rows in order: the entry that can hide each, its icon and where it goes.
/// Recents and then Settings sit right under Search, and the four library rows after them each
/// open one page of the merged streaming and local library. Settings shows in the top group; the
/// account menu of the title bar opens it too. It opens on the settings page last visited
/// rather than on the one named here.
pub(crate) const NAV: [(NavEntry, &str, Destination); 9] = [
    (NavEntry::Home, "icons/house.svg", Destination::Home),
    (NavEntry::Search, "icons/search.svg", Destination::Search),
    (NavEntry::Radio, "icons/radio.svg", Destination::Radio),
    (
        NavEntry::History,
        "icons/rotate-ccw-clock.svg",
        Destination::History,
    ),
    (
        NavEntry::Settings,
        "icons/settings.svg",
        Destination::Settings(SettingsPage::Providers),
    ),
    (
        NavEntry::Songs,
        LibraryTab::Songs.icon(),
        Destination::Library(LibraryTab::Songs),
    ),
    (
        NavEntry::Albums,
        LibraryTab::Albums.icon(),
        Destination::Library(LibraryTab::Albums),
    ),
    (
        NavEntry::Artists,
        LibraryTab::Artists.icon(),
        Destination::Library(LibraryTab::Artists),
    ),
    (
        NavEntry::Playlists,
        LibraryTab::Playlists.icon(),
        Destination::Library(LibraryTab::Playlists),
    ),
];

const MIN_WIDTH: Pixels = px(160.);
const MAX_WIDTH: Pixels = px(400.);
const HINT_HEIGHT: Pixels = px(42.);
const VACANCY_HEIGHT: Pixels = px(88.);
/// How far the pin mark on a library row falls back from the accent.
const PIN_MARK: f32 = 0.7;
/// The space between two pinned entries, the same as the `gap_1` between the rows above them.
const ROW_GAP: Pixels = px(4.);
/// The rail's side padding in rem, matching its `px_2`.
const RAIL_INSET: f32 = 0.5;
const BORDER: Pixels = px(1.);
/// How far the scrollbar thumb stands in from the sidebar edge.
const BAR_INSET: Pixels = px(2.);
/// The side padding of a navigation row, which the library heading lines up with. It matches
/// the regular `ui::Button`.
const ROW_INSET: Pixels = px(12.);

pub(crate) struct SidebarLeft {
    settings: Entity<AppSettings>,
    trail: Entity<Navigation>,
    width: Pixels,
    open: bool,
    motion: SidebarMotion,
    /// Whether the listener folded the sidebar down to the rail.
    rail: bool,
    rail_width: Pixels,
    /// Whether the window leaves too little room for the full width, so only the rail fits.
    narrow: bool,
    cramped: bool,
    forced: Option<bool>,
    resize: super::SidebarResize,
    pinned_open: bool,
    dropping: bool,
    drop_gap: Option<usize>,
    /// The playlist a dragged song is held over, which takes the song instead of a new pin.
    drop_into: Option<Pin>,
    playback: Entity<Playback>,
    pins: Entity<Pins>,
    library: Entity<Library>,
    track_menu: ItemMenu,
    context_menu: Option<(Pin, Point<Pixels>)>,
    scrollbar: Entity<ui::Scrollbar>,
    popovers: ui::Popovers,
}

impl SidebarLeft {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let settings = Wisp::global(cx).settings.clone();
        let playback = Wisp::global(cx).playback.clone();
        let pins = Wisp::global(cx).pins.clone();
        let library = Wisp::global(cx).library.clone();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        cx.observe(&pins, |_, _, cx| cx.notify()).detach();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        let chrome = super::Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();
        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| ui::Scrollbar::inset().watching(me));
        let scrollbar = cx.new(|_| {
            ui::Scrollbar::new(ScrollHandle::new())
                .passive()
                .edge_inset(BAR_INSET)
                .watching(me)
        });
        let width = sidebar_width(settings.read(cx));
        let open = settings.read(cx).sidebar_open();
        let rail = settings.read(cx).sidebar_rail();
        let pinned_open = settings.read(cx).sidebar_pinned_open();
        let trail = router::trail(cx);

        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe(&trail, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&trail, |this, _, _: &NavigationEvent, cx| {
            this.dismiss(cx);
            cx.notify();
        })
        .detach();

        Self {
            settings,
            trail,
            width,
            open,
            motion: SidebarMotion::settled(open),
            rail,
            rail_width: Pixels::ZERO,
            narrow: false,
            forced: None,
            cramped: false,
            resize: Default::default(),
            pinned_open,
            dropping: false,
            drop_gap: None,
            drop_into: None,
            playback,
            pins,
            library,
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            context_menu: None,
            scrollbar,
            popovers: ui::Popovers::default(),
        }
    }

    fn dismiss_menu(&mut self, cx: &mut Context<Self>) {
        self.track_menu.reset(cx);
        self.context_menu = None;
        cx.notify();
    }

    fn menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (pin, position) = self.context_menu.clone()?;
        let menu = item_menu(&pin, &self.track_menu, self.playback.clone(), cx);

        Some(
            Popup::new(position, menu)
                .on_close(cx.listener(|this, _, _, cx| this.dismiss_menu(cx))),
        )
    }

    /// 当前展开量（0–1）；workspace 用它同步外层占位宽度。
    pub(crate) fn amount(&self) -> f32 {
        self.motion.amount(std::time::Instant::now())
    }

    /// Whether an edge drag or a snap glide is moving the panel right now.
    pub(crate) fn dragging(&self) -> bool {
        self.resize.drag.is_some()
    }

    pub(crate) fn is_animating(&self) -> bool {
        self.motion.is_animating(std::time::Instant::now())
    }

    pub fn is_open(&self) -> bool {
        self.forced.unwrap_or(self.open && !self.cramped)
    }

    pub fn overlays(&self) -> bool {
        self.cramped && (self.is_open() || self.resize.shown > Pixels::ZERO)
    }

    /// Whether the window has folded a full sidebar onto the rail by itself. An overlaid one
    /// floats over the content, so it keeps the listener's own width.
    fn squeezed(&self) -> bool {
        self.narrow && !self.cramped
    }

    /// Whether the sidebar is drawn as the rail, which it is whenever its current width is
    /// below halfway between the rail and the minimum, partway through a slide or drag too.
    fn folded(&self) -> bool {
        self.breadth() < (self.rail_width + MIN_WIDTH) / 2.
    }

    fn breadth(&self) -> Pixels {
        self.resize.panel.unwrap_or_else(|| self.rest_width())
    }

    /// The width the sidebar settles at once no drag or slide moves it.
    fn rest_width(&self) -> Pixels {
        match self.rail || self.squeezed() {
            true => self.rail_width,
            false => self.width,
        }
    }

    pub fn overlay_width(&self) -> Pixels {
        match self.overlays() {
            true => self.breadth() * self.amount(),
            false => Pixels::ZERO,
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !(self.cramped && self.is_open()) {
            return;
        }
        self.forced = Some(false);
        cx.notify();
    }

    pub fn occupied_width(&self) -> Pixels {
        let amount = self.amount();
        match self.is_open() && !self.overlays() {
            true => self
                .resize
                .panel
                .unwrap_or_else(|| self.rest_width() * amount),
            false => Pixels::ZERO,
        }
    }

    /// The width this sidebar occupies once its current open or fold state has landed.
    pub(crate) fn settled_breadth(&self) -> Pixels {
        match self.is_open() {
            true => self.rest_width(),
            false => Pixels::ZERO,
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        match self.cramped {
            true => self.forced = Some(!self.is_open()),
            false => {
                self.open = !self.open;
                self.persist(cx);
            }
        }
        cx.notify();
    }

    fn ceiling(&self, window: &Window, cx: &Context<Self>) -> Pixels {
        let reserved = match self.overlays() {
            true => Pixels::ZERO,
            // Held to the room that keeps it unfolded, so a drag never widens it onto the rail.
            false => SNUG + super::Chrome::reserved_right(cx),
        };

        super::cap(MIN_WIDTH, MAX_WIDTH, reserved, window)
    }

    /// Steps the sidebar down as the window narrows, from the room left once `right` pixels
    /// are held back for the right sidebar: a full sidebar folds onto the rail once it would
    /// leave the content less than `SNUG`, and either one goes cramped when even the rail
    /// leaves less than that. This runs inside a render, where a notify schedules nothing,
    /// so a flip asks for a full window refresh too. That effect lands once the draw is over.
    pub fn adapt(&mut self, right: Pixels, window: &Window, cx: &mut Context<Self>) {
        self.width = ui::snapped(self.width, window);
        self.rail_width = rail_width(window, cx);

        let room = window.viewport_size().width - right;
        let narrow = room - self.width < SNUG;
        let cramped = room - self.rail_width < SNUG;
        if narrow == self.narrow && cramped == self.cramped {
            return;
        }
        if cramped != self.cramped {
            self.forced = None;
        }
        self.narrow = narrow;
        self.cramped = cramped;
        cx.notify();
        cx.refresh_windows();
    }

    /// Takes the width the workspace shows this frame, so the sidebar keeps drawing until a
    /// slide or drag is over.
    pub(crate) fn present(&mut self, shown: Pixels, target: Pixels, cx: &mut Context<Self>) {
        if self.resize.present(shown, target, Pixels::ZERO) {
            cx.notify();
        }
    }

    /// Ends an edge drag. One let go of at zero closes the sidebar and keeps the saved width and
    /// fold, so the toggle reopens it as it was. Runs inside a render, so it asks for a window
    /// refresh for the title bar's toggle to follow.
    pub(crate) fn settle(&mut self, cx: &mut Context<Self>) {
        let Some(width) = self.resize.drag.take() else {
            return;
        };
        self.resize.glide = None;
        if width == Pixels::ZERO {
            // The drag already drew the sidebar shut, so nothing is left to slide out.
            self.motion = SidebarMotion::settled(false);
            match self.cramped {
                true => self.forced = Some(false),
                false => self.open = false,
            }
        } else if !self.squeezed() {
            self.rail = width == self.rail_width;
            if !self.rail {
                self.width = width;
            }
        }
        self.persist(cx);
        cx.notify();
        cx.refresh_windows();
    }

    /// The navigation entries the listener has not hidden, on the rail and in the full sidebar alike.
    fn navigation(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let shown = |range: std::ops::Range<usize>, cx: &App| -> Vec<usize> {
            range
                .filter(|index| entry_shown(NAV[*index].0, self.settings.read(cx)))
                .collect()
        };
        let top = shown(0..5, cx);
        let library = shown(5..NAV.len(), cx);
        let mut rows = Vec::new();
        if self.folded() {
            for (group, indices) in [top, library]
                .into_iter()
                .filter(|indices| !indices.is_empty())
                .enumerate()
            {
                if group > 0 {
                    rows.push(self.divider(cx));
                }
                for index in indices {
                    rows.push(self.nav(index, cx));
                }
            }
            return rows;
        }
        for index in top {
            rows.push(self.nav(index, cx));
        }
        if !library.is_empty() {
            rows.push(self.section("sidebar-library", cx));
            for index in library {
                rows.push(self.nav(index, cx));
            }
            rows.push(self.gap(cx));
        }
        rows
    }

    /// A heading over a group of entries, set like a settings group's heading. It starts where
    /// the glyphs of the rows below it start.
    fn section(&self, key: &'static str, cx: &App) -> AnyElement {
        let theme = cx.theme();

        div()
            .flex()
            .flex_none()
            .items_center()
            .h(theme.metrics.control_small)
            .pl(ROW_INSET)
            .mt(theme.metrics.pad)
            .child(ui::eyebrow(i18n::lookup(key, None), cx).font_weight(FontWeight::MEDIUM))
            .into_any_element()
    }

    /// The space between the library rows and the pinned section under them.
    fn gap(&self, cx: &App) -> AnyElement {
        div().h(cx.theme().metrics.pad).into_any_element()
    }

    /// A rule between two groups on the rail, where there is no room for a heading.
    fn divider(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();

        div()
            .h(BORDER)
            .mx_2()
            .my_1()
            .bg(theme.sidebar_border)
            .into_any_element()
    }

    /// The pinned section: its header, and its entries once it is expanded.
    fn pins(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.settings.read(cx).nav_shown(NavEntry::Pins.id()) {
            return Vec::new();
        }

        let header = self.pins_header(cx);
        if !self.pinned_open {
            return vec![header];
        }

        std::iter::once(header)
            .chain(self.pin_entries(window, cx))
            .collect()
    }

    /// The pinned entries, as a `Deck` so only the ones on screen are ever built, or what stands
    /// in for them while there are none.
    fn pin_entries(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pins = self.pins.read(cx);
        let pinned = pins.entries(cx);
        let rest = match self.settings.read(cx).sidebar_full_library() {
            true => pins.library(cx),
            false => Rc::new(Vec::new()),
        };
        if pinned.is_empty() && rest.is_empty() {
            return (!self.folded()).then(|| match self.dropping {
                true => hint(cx),
                false => vacancy(),
            });
        }

        let held = pinned.len();
        let count = held + rest.len();
        let row = ui::snapped(cx.theme().metrics.list_row, window);
        Some(
            Deck::new("sidebar-pins-deck")
                .rows((0..count).map(|_| row))
                .gap(ROW_GAP)
                .draw(cx.processor(move |this, index: usize, _, cx| {
                    let pin = match index < held {
                        true => pinned.get(index),
                        false => rest.get(index - held),
                    };
                    match pin {
                        Some(pin) => this.pin_row(index, pin.clone(), held, count, cx),
                        None => div().into_any_element(),
                    }
                }))
                .into_any_element(),
        )
    }

    fn flip_pins(&mut self, cx: &mut Context<Self>) {
        self.pinned_open = !self.pinned_open;
        let open = self.pinned_open;
        self.settings.update(cx, |settings, cx| {
            settings.set_sidebar_pinned_open(open, cx)
        });
        cx.notify();
    }

    fn pins_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let open = self.pinned_open;
        let folded = self.folded();
        let toggle = match folded {
            true => nav_icon(
                "sidebar-pins-toggle",
                "nav-pinned",
                "icons/pin.svg",
                match open {
                    true => theme.foreground,
                    false => theme.muted_foreground,
                },
                theme.sidebar_accent,
            )
            .aria_expanded(open)
            .on_click(cx.listener(|this, _, _, cx| this.flip_pins(cx)))
            .into_any_element(),
            false => self.pins_toggle(cx),
        };

        div()
            .id("sidebar-pins-header")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .w_full()
            .min_w_0()
            .when(!folded, |header| {
                header
                    .h(theme.metrics.control_small)
                    .pl_2()
                    // Narrower on the right than on the left, so the sort glyph sits where a
                    // trailing glyph of the rows above would.
                    .pr_1()
            })
            .mt(theme.metrics.pad)
            .mb(px(2.))
            .child(toggle)
            .when(open && !folded, |header| header.child(self.sort_picker(cx)))
            // Dragging over the header aims at the top of the list, which is otherwise
            // out of reach above the first entry.
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedPin>, _, cx| {
                    // A selection only goes into playlists, so it never takes a place in the list.
                    if !event.bounds.contains(&event.event.position)
                        || event.drag(cx).is_group()
                        || this.drop_gap == Some(0)
                    {
                        return;
                    }
                    this.drop_gap = Some(0);
                    this.drop_into = None;
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn pins_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let open = self.pinned_open;

        div()
            .id("sidebar-pins-toggle")
            .role(Role::Button)
            .aria_label(i18n::lookup("nav-pinned", None))
            .aria_expanded(open)
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .child(
                svg()
                    .path(icons::path(chevron(open)))
                    .flex_none()
                    .size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground),
            )
            .child(
                ui::eyebrow(i18n::lookup("nav-pinned", None), cx)
                    .min_w_0()
                    .truncate(),
            )
            .on_click(cx.listener(|this, _, _, cx| this.flip_pins(cx)))
            .into_any_element()
    }

    fn sort_picker(&self, cx: &App) -> AnyElement {
        let chosen = self.pins.read(cx).sort(cx);
        let reversed = self.pins.read(cx).reversed(cx);
        let full = self.settings.read(cx).sidebar_full_library();
        let arrow = match reversed {
            true => "icons/chevron-down.svg",
            false => "icons/chevron-up.svg",
        };
        let pins = self.pins.clone();

        Picker::icon(
            "sidebar-pins-sort",
            &self.popovers,
            "icons/arrow-up-down.svg",
        )
        .tooltip("tool-sort")
        .sticky()
        .width(Picker::NARROW)
        .tint(match self.pins.read(cx).sorted(cx) {
            true => cx.theme().primary,
            false => cx.theme().muted_foreground,
        })
        .items(PinSort::ALL.into_iter().map(move |sort| {
            let pins = pins.clone();

            MenuItem::new(sort.id(), i18n::lookup(sort.key(), None))
                .selected(Some(sort) == chosen)
                .when(Some(sort) == chosen, |item| item.icon(arrow))
                .on_click(move |_, _, cx| {
                    pins.update(cx, |pins, cx| pins.choose(sort, cx));
                })
        }))
        .item(MenuItem::separator("sidebar-pins-scope"))
        .item(
            MenuItem::new(
                "sidebar-full-library",
                i18n::lookup("nav-show-full-library", None),
            )
            .checked(full)
            .on_click({
                let settings = self.settings.clone();
                move |_, _, cx| {
                    settings.update(cx, |settings, cx| {
                        settings.set_sidebar_full_library(!full, cx)
                    });
                }
            }),
        )
        .into_any_element()
    }

    /// One entry. The first `count` of them are the pins, which carry the drop slots. The rest
    /// is the library underneath, which can be dragged up into the pins but holds no slot.
    fn pin_row(
        &self,
        index: usize,
        pin: Pin,
        count: usize,
        total: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let accent = theme.sidebar_accent;
        let destination = Destination::from(&pin);
        let active = destination == self.trail.read(cx).current();
        let opened = pin.clone();
        let target = pin.clone();
        let aimed = self.drop_into.as_ref() == Some(&pin);
        let held = index < count;
        // Only worth marking when the library sits alongside, since otherwise every row is a pin.
        let marked = held && self.settings.read(cx).sidebar_full_library();
        let edge = match self.drop_gap {
            Some(gap) if held && gap == index => Some(Edge::Above),
            Some(gap) if gap == count && index + 1 == count => Some(Edge::Below),
            _ => None,
        };

        let origin = Origin::from(&pin);
        // [wisp] 固定歌曲是一条具体曲目：From<&Pin> 把它映射成 Radio，
        // 播放时会走电台抓取一首不相干的歌；这里单独按 id 从曲库取回原曲。
        let pinned_song = (pin.kind == PinKind::Song).then(|| {
            Wisp::global(cx)
                .library
                .read(cx)
                .state(Shelf::of(&pin.id))
                .tracks()
                .iter()
                .find(|track| track.id.as_deref() == Some(pin.id.as_str()))
                .cloned()
                // [wisp] 曲库没有缓存这首歌时也要播原曲：从固定条目本身构造。
                // 之前回退 toggle_origin 会被 From<&Pin> 映射成电台，放不相干的歌。
                .unwrap_or_else(|| music::Track {
                    id: Some(pin.id.clone()),
                    name: pin.title.clone(),
                    playable: true,
                    cover: pin.cover.clone(),
                    ..Default::default()
                })
        });
        let playing = match pinned_song.as_ref() {
            Some(_) => {
                self.playback
                    .read(cx)
                    .track()
                    .and_then(|track| track.id.as_deref())
                    == Some(pin.id.as_str())
                    && self.playback.read(cx).control().unwrap_or(false)
            }
            None => self.playback.read(cx).engaged(&origin, cx),
        };
        let warmed = origin.clone();

        let key = format!("{}-{}", pin.kind.key(), pin.id);
        let card = Card::new(SharedString::from(format!("pinned-{key}")), pin.label())
            .aria_description(i18n::lookup(pin.kind.key(), None))
            .cover(
                pin.cover
                    .clone()
                    .or_else(|| pinned_song.as_ref().and_then(|track| track.cover.clone())),
            )
            .fallback(pin.kind.icon())
            .when(pin.kind.round(), Card::circle)
            .when(pin.kind == PinKind::Liked, Card::accent)
            .when(self.folded(), Card::glance)
            .play(
                playing,
                cx.listener(move |this, _, _, cx| {
                    let playback = this.playback.clone();
                    let origin = origin.clone();
                    let song = pinned_song.clone();
                    playback.update(cx, |playback, cx| match song {
                        // [wisp] 固定歌曲播原曲：元数据不全时先向 provider 取回
                        // 歌手/时长/封面再起播，播放条与歌词才有内容；正在播它就是暂停。
                        Some(track) => {
                            let current = playback.track().and_then(|track| track.id.clone());
                            let same = current.is_some() && current == track.id;
                            if same {
                                playback.toggle_play(cx);
                                return;
                            }
                            let id = track.id.clone().unwrap_or_default();
                            let (mut tracks, at) = this.pinned_tracks(&id, cx);
                            if tracks.is_empty() {
                                tracks.push(track.clone());
                            }
                            playback.start(tracks, at, None, cx);
                        }
                        None => playback.toggle_origin(&origin, cx),
                    });
                }),
            )
            .warm({
                let playback = self.playback.clone();
                move |_, cx| playback.update(cx, |playback, cx| playback.warm_origin(&warmed, cx))
            })
            .tint(match active {
                true => theme.foreground,
                false => theme.muted_foreground,
            })
            .meta(caption(pin.kind.key(), marked, cx))
            .lit(active && !aimed, accent)
            .chosen(aimed)
            .press(move |_, _, cx| navigate(destination.clone(), cx))
            .menu(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.track_menu.reset(cx);
                this.context_menu = Some((opened.clone(), event.position));
                cx.notify();
            }))
            .when_else(
                held,
                |card| card.pin_from(pin.clone(), Spot::new(PINS, index)),
                |card| card.pin(pin.clone()),
            )
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedPin>, _, cx| {
                    let Some(gap) = drop_gap(event.bounds, event.event.position, index) else {
                        // A fast move can skip the edges, so the row lets go of its aim itself.
                        if this.drop_into.as_ref() == Some(&target) {
                            this.drop_into = None;
                            cx.notify();
                        }
                        return;
                    };
                    let dragged = event.drag(cx);
                    let into = (drop_into(event.bounds, event.event.position)
                        && this.accepts(dragged, &target, cx))
                    .then(|| target.clone());
                    let gap = match (&into, dragged.is_group(), held) {
                        (Some(_), _, _) | (None, true, _) => None,
                        (None, false, true) => Some(gap),
                        (None, false, false) => Some(count),
                    };
                    if this.drop_gap != gap || this.drop_into != into {
                        this.drop_gap = gap;
                        this.drop_into = into;
                        cx.notify();
                    }
                }),
            );

        div()
            .id(SharedString::from(format!("pinned-slot-{key}")))
            .role(Role::ListItem)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(total)
            .relative()
            .flex_none()
            .w_full()
            .min_w_0()
            .child(card)
            .when_some(edge, |this, edge| this.child(drop_marker(edge, cx)))
            .into_any_element()
    }

    /// One navigation entry, which navigates and is lit while its page is current.
    fn nav(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let accent = theme.sidebar_accent;
        let (entry, icon, destination) = NAV[index].clone();
        let key = entry.key();
        let current = self.trail.read(cx).current();
        let active = destination.same_section(&current);
        let tint = match active {
            true => theme.foreground,
            false => theme.muted_foreground,
        };
        let row = match self.folded() {
            true => nav_icon(index, key, icon, tint, accent),
            false => nav_row(index, key, tint, accent).icon(icon),
        };

        row.lit(active, accent)
            .when(active, |button| button.aria_selected(true))
            .on_click(
                move |_, window, cx| match (entry, destination.in_settings()) {
                    (NavEntry::Search, _) => window.dispatch_action(Box::new(OpenSearch), cx),
                    (_, true) => open_settings(cx),
                    (_, false) => navigate(destination.clone(), cx),
                },
            )
            .into_any_element()
    }

    /// The other songs pinned beside `clicked`, in sidebar order, so playing one starts a queue
    /// of the pinned songs rather than a queue of one.
    fn pinned_tracks(&self, clicked: &str, cx: &App) -> (Vec<music::Track>, usize) {
        let shelf = Shelf::of(clicked);
        let pins = self.pins.read(cx).entries(cx);
        let library = self.library.read(cx);
        let known = library.state(shelf).tracks();
        let mut tracks = Vec::new();
        let mut at = 0;
        for pin in pins
            .iter()
            .filter(|pin| pin.kind == PinKind::Song && Shelf::of(&pin.id) == shelf)
        {
            if pin.id == clicked {
                at = tracks.len();
            }
            let track = known
                .iter()
                .find(|track| track.id.as_deref() == Some(pin.id.as_str()))
                .cloned()
                .unwrap_or_else(|| music::Track {
                    id: Some(pin.id.clone()),
                    name: pin.title.to_string(),
                    playable: true,
                    cover: pin.cover.clone(),
                    ..Default::default()
                });
            tracks.push(track);
        }
        (tracks, at)
    }

    /// Whether `target` takes the dragged `song`: a playlist the listener may edit, on the same
    /// shelf as the song, since a provider adds only its own tracks.
    fn accepts(&self, dragged: &DraggedPin, target: &Pin, cx: &App) -> bool {
        let shelf = Shelf::of(&target.id);
        target.kind == PinKind::Playlist
            && dragged
                .pins()
                .iter()
                .all(|song| song.kind == PinKind::Song && Shelf::of(&song.id) == shelf)
            && self.library.read(cx).is_editable(&target.id)
    }

    /// Adds a dropped selection of songs to a playlist in their order, leaving out the songs the
    /// playlist is known to hold and repeats within the selection.
    fn add_all_into(&self, target: &Pin, songs: &[Pin], cx: &mut Context<Self>) {
        let library = self.library.read(cx);
        let mut seen = HashSet::new();
        let tracks: Vec<String> = songs
            .iter()
            .map(|song| song.id.clone())
            .filter(|track| {
                library.holds(&target.id, track) != Some(true) && seen.insert(track.clone())
            })
            .collect();
        if tracks.is_empty() {
            return;
        }
        let playlist = target.id.clone();
        let _added = self.library.update(cx, |library, cx| {
            library.add_tracks_to_playlist(playlist, Addition::Tracks(tracks), cx)
        });
    }

    /// Adds a dropped song to a playlist, and asks first when the playlist holds the song already.
    /// Shift held on the drop moves the song instead.
    fn add_into(&self, target: &Pin, song: &Pin, window: &mut Window, cx: &mut Context<Self>) {
        let library = self.library.read(cx);
        let Some(playlist) = library.playlist(&target.id).cloned() else {
            return;
        };
        let track = song.id.clone();
        let leaving = window
            .modifiers()
            .shift
            .then(|| self.leaves(song, &playlist.id, cx))
            .flatten();
        match library.holds(&playlist.id, &track) == Some(true) {
            true => PlaylistEditor::open(
                Edit::Again {
                    playlist,
                    track,
                    leaving,
                },
                window,
                cx,
            ),
            false => self.library.update(cx, |library, cx| match leaving {
                Some(leaving) => library.move_to_playlist(playlist.id, track, leaving, cx),
                None => library.add_to_playlist(playlist.id, track, cx),
            }),
        }
    }

    /// What a moved song leaves. The favorites count only on a `Shape::Saved` shelf, since a
    /// catalog page lists every song.
    fn leaves(&self, song: &Pin, target: &str, cx: &App) -> Option<Leaving> {
        let library = self.library.read(cx);
        match leaving(song.origin.as_deref()?) {
            Leaving::Liked => {
                (library.shape(Shelf::Streaming) == Shape::Saved).then_some(Leaving::Liked)
            }
            Leaving::Playlist(id) => {
                (id != target && library.is_editable(&id)).then_some(Leaving::Playlist(id))
            }
        }
    }

    fn persist(&self, cx: &mut Context<Self>) {
        let width = self.width / px(1.);
        let open = self.open;
        let rail = self.rail;
        self.settings.update(cx, |settings, cx| {
            settings.set_sidebar(width, open, rail, cx)
        });
    }
}

impl Render for SidebarLeft {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = std::time::Instant::now();
        let open = self.is_open();
        let animate = !cx.reduce_motion();
        if self.motion.needs_retarget(open, animate) {
            self.motion.retarget(open, now, animate);
            cx.notify();
        }
        let amount = self.motion.amount(now);
        if self.motion.is_animating(now) {
            window.request_animation_frame();
        }
        // A drag draws at the width the grip holds, gliding across each snap midpoint, and the
        // workspace follows that same width so the page gives way as it goes.
        let dragged = self.resize.drawn(now);
        if self.resize.gliding() {
            window.request_animation_frame();
        }
        let animated_width = window.pixel_snap(match dragged {
            Some(width) => width,
            None => self.rest_width() * amount,
        });
        let target_width = window.pixel_snap(match dragged {
            Some(_) => self.resize.drag.unwrap_or(animated_width),
            None => self.rest_width() * amount,
        });
        self.present(animated_width, target_width, cx);
        let theme = *cx.theme();
        let sidebar_bg = theme.sidebar;
        let sidebar_border = theme.sidebar_border;

        self.adapt(super::Chrome::reserved_right(cx), window, cx);

        if !cx.has_active_drag() {
            self.dropping = false;
            self.drop_gap = None;
            self.drop_into = None;
            self.settle(cx);
        }

        let mut rows = self.navigation(cx);
        rows.extend(self.pins(window, cx));

        let overlaid = self.overlays();
        let rail = self.folded();
        // Fade through the layout change using the live width, so reversing the grip reverses
        // the fade too.
        let fold = match self.rail_width > Pixels::ZERO {
            true => ((MIN_WIDTH - self.breadth()) / (MIN_WIDTH - self.rail_width)).clamp(0., 1.),
            false => 0.,
        };
        let fold_opacity = 0.25 + 0.75 * (1. - 2. * fold).abs();
        self.scrollbar
            .update(cx, |scrollbar, cx| scrollbar.set_passive(rail, cx));
        // The edge drags past the rail to zero, so a drag can close the sidebar.
        let panel = Panel::new("sidebar-left", Side::Left, animated_width)
            .w(animated_width)
            .opacity(amount)
            .limits(Pixels::ZERO, MAX_WIDTH)
            .reach(self.ceiling(window, cx))
            .grip_above(super::Chrome::bottom(cx))
            .clears_scrollbar(!rail)
            .on_resize(cx.listener(|this, width: &Pixels, _, cx| {
                let width = match this.squeezed() {
                    true => (*width).min(this.rail_width),
                    false => *width,
                };
                this.resize
                    .drag_to(width, this.rest_width(), this.rail_width, MIN_WIDTH);
                cx.notify();
            }))
            .on_drag_move(cx.listener(|this, _: &DragMoveEvent<DraggedPin>, _, cx| {
                if this.dropping {
                    return;
                }
                this.dropping = true;
                // A drag has nowhere to land while the section is closed, so open it.
                if !this.pinned_open {
                    this.pinned_open = true;
                    this.settings.update(cx, |settings, cx| {
                        settings.set_sidebar_pinned_open(true, cx)
                    });
                }
                cx.notify();
            }))
            .on_drop(cx.listener(|this, dragged: &DraggedPin, window, cx| {
                let gap = this.drop_gap.take();
                this.dropping = false;
                match (this.drop_into.take(), dragged.is_group()) {
                    (Some(playlist), true) => this.add_all_into(&playlist, &dragged.pins(), cx),
                    (Some(playlist), false) => this.add_into(&playlist, &dragged.pin, window, cx),
                    (None, true) => {}
                    (None, false) => {
                        let pin = dragged.pin.clone().origin(None);
                        this.pins.update(cx, |pins, cx| pins.place(pin, gap, cx));
                    }
                }
                cx.notify();
            }))
            // [wisp] 收起动画期间不能藏面板：hidden 一旦生效，收起瞬间内容就消失，
            // 只剩外层占位宽度在缩。等动画落定（amount 已到 0）再藏。
            .when(
                !self.is_open() && !self.motion.is_animating(now) && self.resize.shown == Pixels::ZERO,
                |this| this.hidden(),
            )
            .bg(sidebar_bg)
            .border_color(match overlaid {
                true => sidebar_border,
                false => gpui::transparent_black(),
            })
            .when(overlaid, |this| {
                this.occlude().absolute().left_0().top_0().bottom_0()
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Scroller::new("sidebar-left-rows", &self.scrollbar)
                            .bottom_inset(super::Chrome::bottom(cx))
                            .fade_scrolled(theme.metrics.inset)
                            .fade_remaining(match super::Chrome::bottom(cx) > Pixels::ZERO {
                                true => Pixels::ZERO,
                                false => theme.metrics.inset,
                            })
                            .size_full()
                            .child(
                                div()
                                    .id("sidebar-navigation")
                                    .role(Role::Navigation)
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .w_full()
                                    .pt(theme.metrics.pad)
                                    .pb_3()
                                    .map(|column| match rail {
                                        true => column.px(
                                            window.rem_size() * RAIL_INSET
                                                + (self.breadth() - self.rail_width) / 2.,
                                        ),
                                        false => column.px_3(),
                                    })
                                    // Leave the last row somewhere to go, clear of the
                                    // button that floats over the bottom.
                                    .pb(ui::perch_room(cx))
                                    .when(fold_opacity < 1., |column| {
                                        column.opacity(fold_opacity)
                                    })
                                    .children(rows),
                            ),
                    )
                    .children(
                        ui::return_top("sidebar-return-top", &self.scrollbar, cx)
                            .map(|perch| super::Chrome::sidebar_perch(perch, cx)),
                    ),
            )
            .children(self.menu(cx));

        let rendered = match overlaid {
            false => panel.into_any_element(),
            true => div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .child(
                    Shield::new("sidebar-shield")
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, _, cx| this.dismiss(cx)),
                        ),
                )
                .child(panel)
                .into_any_element(),
        };
        rendered
    }
}

/// How wide the left sidebar stands from its saved width, which the settings rail matches.
pub(crate) fn sidebar_width(settings: &AppSettings) -> Pixels {
    px(settings.sidebar_width()).clamp(MIN_WIDTH, MAX_WIDTH)
}

/// One pinned row's width plus the rail's padding and border.
fn rail_width(window: &Window, cx: &App) -> Pixels {
    let row = cx.theme().metrics.list_row;
    ui::snapped(row + window.rem_size() * (RAIL_INSET * 2.) + BORDER, window)
}

/// The kind of an entry, behind a dimmed pin when it is one of the pinned ones.
fn caption(kind: &'static str, marked: bool, cx: &App) -> impl IntoElement {
    let theme = *cx.theme();

    div()
        .flex()
        .items_center()
        .gap(theme.metrics.pad / 4.)
        .min_w_0()
        .when(marked, |row| {
            row.child(
                svg()
                    .path(icons::path("icons/pin.svg"))
                    .flex_none()
                    .size(theme.text(Text::Tiny))
                    .text_color(theme.primary.opacity(PIN_MARK)),
            )
        })
        .child(
            div()
                .min_w_0()
                .child(ui::ClippedText::new("kind", i18n::lookup(kind, None))),
        )
}

fn hint(cx: &App) -> AnyElement {
    let theme = *cx.theme();

    div()
        .flex()
        .flex_none()
        .min_w_0()
        .items_center()
        .justify_center()
        // A narrow sidebar wraps the line, so the box grows rather than the text spilling out.
        .min_h(HINT_HEIGHT)
        .mx_2()
        .px_2()
        .py_1()
        .smooth(theme.radius)
        .border_1()
        .border_dashed()
        .border_color(theme.sidebar_border)
        .text_size(theme.text(Text::Small))
        .text_color(theme.muted_foreground)
        .text_center()
        .child(ui::spoken("sidebar-pin-hint", i18n::lookup("nav-pin-hint", None)).min_w_0())
        .into_any_element()
}

fn vacancy() -> AnyElement {
    Vacancy::new(i18n::lookup("nav-nothing-pinned", None))
        .spoken("sidebar-nothing-pinned")
        .icon("icons/pin.svg")
        .compact()
        .flex_none()
        .h(VACANCY_HEIGHT)
        .px_2()
        .into_any_element()
}

fn chevron(open: bool) -> &'static str {
    match open {
        true => "icons/chevron-down.svg",
        false => "icons/chevron-right.svg",
    }
}
