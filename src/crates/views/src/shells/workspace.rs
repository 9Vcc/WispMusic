use std::time::Duration;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Pixels, Render, SpringConfig, StyleRefinement,
};
use gpui::{Window, deferred, div};
use input::WORKSPACE_CONTEXT;
use state::{AppSettings, Playback, Queue, SideTab, Wisp};
use ui::{
    Activate, ActiveTheme as _, Deselect, Entrance, PageDown, PageUp, Remove, SelectAllRows,
    SelectFirst, SelectLast, SelectNext, SelectPrevious, Smooth as _, Sprung, Veiled as _,
    shown_listing,
};

use crate::chrome::{
    AppNotice, Chrome, Footing, Held, PlayerBar, SidebarLeft, SidebarRight, SwipeCue,
    TitleBarOptions, sheet_cuts, sheet_edge,
};
use crate::shells::Shell;

/// How close the island's shift between the sheet's centre and the window's has to come to its
/// end to count as landed.
const SHIFT_REST: f32 = 0.002;
/// The spring that moves the island between the sheet's centre and the window's.
const ISLAND_SHIFT: SpringConfig = ui::spring(0.2, 0.);

pub(crate) enum WorkspaceHeader {
    Page(AnyView),
    Settings(AnyView),
}

pub(crate) struct Workspace {
    sidebar: Entity<SidebarLeft>,
    player_bar: Entity<PlayerBar>,
    settings: Entity<AppSettings>,
    sidebar_right: Entity<SidebarRight>,
    notice: Entity<AppNotice>,
    swipe_cue: Entity<SwipeCue>,
    content: AnyView,
    /// A screen's own header, floated over the top of the page and outside its transition.
    /// The page pads itself to start beneath it.
    header: Option<WorkspaceHeader>,
    /// Whether the page is laid out cached. A page that redraws part of itself every frame is
    /// not, since a cached view that redraws builds every view in it again, and it caches its
    /// own parts instead.
    cached: bool,
    transition: Option<Entrance>,
    /// Where the island stands between the sheet's centre, at 0, and the window's, at 1. It
    /// springs there when the island stops or starts fitting on the sheet.
    island_shift: Option<Sprung>,
    /// Where the island stood last frame, as its left edge and its width with clear space.
    island_at: Option<(Pixels, Pixels)>,
    /// Where the island stood when the pointer left it, and how far it has glided on from there
    /// to where it belongs, 0 to 1.
    island_glide: Option<((Pixels, Pixels), Sprung)>,
    focus: FocusHandle,
}

impl Workspace {
    pub fn new(
        playback: Entity<Playback>,
        queue: Entity<Queue>,
        content: AnyView,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar = cx.new(SidebarLeft::new);
        let sidebar_right = cx.new(|cx| SidebarRight::new(queue.clone(), playback.clone(), cx));
        let player_bar = cx.new(|cx| PlayerBar::new(playback.clone(), queue, cx));
        // The island holds still under the pointer and moves on once it leaves.
        cx.subscribe(&player_bar, |_, _, _: &Held, cx| cx.notify())
            .detach();
        let settings = Wisp::global(cx).settings.clone();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
        cx.observe(&sidebar_right, |_, _, cx| cx.notify()).detach();

        Self {
            sidebar,
            player_bar,
            settings,
            sidebar_right,
            notice: cx.new(AppNotice::new),
            swipe_cue: cx.new(SwipeCue::new),
            content,
            header: None,
            cached: true,
            transition: None,
            island_shift: None,
            island_at: None,
            island_glide: None,
            focus: cx.focus_handle(),
        }
    }

    /// Where the island stands this frame, given the `span` it belongs at. While the pointer rests
    /// on it the island holds where it stood, so its buttons stay under the pointer as a sidebar
    /// comes or goes, and once the pointer leaves it glides on to where it belongs. A window
    /// narrowed under a held island still keeps it inside.
    fn hold_island(
        &mut self,
        span: (Pixels, Pixels),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Pixels, Pixels) {
        let viewport = window.viewport_size().width;
        let held = self.player_bar.read(cx).held();
        let shown = match (held, self.island_at) {
            (true, Some((left, width))) => {
                let width = width.min(viewport);
                let at = (left.clamp(Pixels::ZERO, viewport - width), width);
                self.island_glide = Some((at, Sprung::at(0.)));
                at
            }
            _ => match self.island_glide.as_mut() {
                Some((from, glide)) if *from != span => {
                    let progress = glide.follow(1., ISLAND_SHIFT, SHIFT_REST, window, cx);
                    let between = |from: Pixels, to: Pixels| from + (to - from) * progress;
                    let shown = (between(from.0, span.0), between(from.1, span.1));
                    if glide.resting() {
                        self.island_glide = None;
                    }
                    shown
                }
                _ => {
                    self.island_glide = None;
                    span
                }
            },
        };
        // Root reads where the island stood for the toasts before this frame lays it out, so a
        // move with nothing else animating draws once more to bring them along.
        if self.island_at != Some(shown) {
            window.request_animation_frame();
        }
        self.island_at = Some(shown);
        shown
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn toggle_sidebar(&self, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.toggle(cx));
    }

    pub fn toggle_sidebar_right(&self, cx: &mut Context<Self>) {
        self.sidebar_right.update(cx, |panel, cx| panel.toggle(cx));
    }

    pub fn show_side(&self, tab: SideTab, cx: &mut Context<Self>) {
        self.sidebar_right
            .update(cx, |panel, cx| panel.show(tab, cx));
    }

    /// Shows a page, with the header it wants above it or none, and laid out `cached` or not.
    /// The three arrive together so a header can never outlive its screen.
    pub fn set_content(
        &mut self,
        content: AnyView,
        header: Option<WorkspaceHeader>,
        cached: bool,
        cx: &mut Context<Self>,
    ) {
        self.content = content;
        self.header = header;
        self.cached = cached;
        cx.notify();
    }

    pub fn reveal_content(&mut self, cx: &mut Context<Self>) -> Duration {
        if cx.reduce_motion() {
            self.transition = None;
            return Duration::ZERO;
        }

        let entrance = Entrance::start();
        self.transition = Some(entrance);
        cx.notify();
        entrance.span()
    }

    pub fn finish_transition(&mut self, cx: &mut Context<Self>) {
        if self.transition.take().is_some() {
            cx.notify();
        }
    }

    fn hidden(&mut self, window: &mut Window, cx: &Context<Self>) -> f32 {
        if cx.reduce_motion() {
            self.transition = None;
            return 0.;
        }
        let Some(transition) = self.transition else {
            return 0.;
        };
        if transition.running() {
            window.request_animation_frame();
        }
        transition.hidden()
    }
}

impl Shell for Workspace {
    fn title_bar(&self, content: Option<AnyView>, cx: &App) -> TitleBarOptions {
        TitleBarOptions {
            navigation: true,
            sidebar_open: self.sidebar.read(cx).is_open(),
            sidebar_right: Some(self.sidebar_right.read(cx).is_open()),
            border: false,
            content,
            left: None,
            transparent: false,
            sheet: true,
            search: true,
        }
    }

    /// The player bar, or the island's pill while the bar floats. The island can stand off the
    /// window's centre over the sheet, so the toasts centre on it and slide out from under it
    /// whole. Root asks before the workspace renders, so that is where the island stood last
    /// frame.
    fn footing(&self, window: &Window, cx: &App) -> Footing {
        let footing = Footing::bar(PlayerBar::top(window, cx));
        match (PlayerBar::floating(window, cx), self.island_at) {
            (true, Some((left, width))) => footing.across(left, width),
            _ => footing,
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            self.sidebar_right
                .update(cx, |sidebar, cx| sidebar.settle(cx));
        }
        let theme = *cx.theme();
        let right = window.pixel_snap(self.sidebar_right.read(cx).occupied_width(window));
        let reserved = self.sidebar_right.read(cx).reserved_width();
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.adapt(reserved, window, cx));
        let left = window.pixel_snap(self.sidebar.read(cx).occupied_width());
        let overlay_width = window.pixel_snap(self.sidebar.read(cx).overlay_width());
        let covered = self.sidebar_right.read(cx).covers_content(window);
        let overlay = self.sidebar.read(cx).overlays();
        let bar_height = PlayerBar::height(window, cx);
        let floating = PlayerBar::floating(window, cx);
        let underlap = self.settings.read(cx).player_bar_translucent() || floating;
        let bottom = match underlap {
            true => bar_height,
            false => Pixels::ZERO,
        };
        Chrome::set_bottom(bottom, bottom, cx);
        let left_breadth = window.pixel_snap(self.sidebar.read(cx).settled_breadth());
        let right_breadth = window.pixel_snap(self.sidebar_right.read(cx).settled_breadth());
        // Where each sidebar lands once its slide ends, for a layout packing by width.
        let left_rest = match self.sidebar.read(cx).overlays() {
            true => Pixels::ZERO,
            false => left_breadth,
        };
        let right_rest = match self.sidebar_right.read(cx).covers_content(window) {
            true => Pixels::ZERO,
            false => right_breadth,
        };
        Chrome::publish((left, left_rest), (right, right_rest), reserved, cx);
        // A sidebar mid-drag rounds the sheet as it will once the drag lands, not every
        // intermediate width. An overlaid sidebar floats above the sheet and keeps its own
        // square edge.
        let sheet_left = f32::from(left_rest > Pixels::ZERO);
        let sheet_right = f32::from(right_rest > Pixels::ZERO);
        Chrome::set_sheet(sheet_left, sheet_right, underlap, cx);
        let (corners, edges) = Chrome::sheet_shape(sheet_left, sheet_right, underlap, cx);
        // A cached view is laid out from the style given here and its own root
        // style is never consulted, so it can only be cached while it is in the
        // flow at a width this knows: an overlaid sidebar places itself, and a
        // closed one hides itself and takes no space at all.
        let sidebar_width = self.sidebar.read(cx).occupied_width();
        let animating = self.sidebar.read(cx).is_animating() || self.sidebar.read(cx).dragging();
        let right_animating =
            self.sidebar_right.read(cx).is_animating(window) || self.sidebar_right.read(cx).dragging();
        // 动画期间宽度逐帧变化，缓存元素会锁死首帧宽度，因此这期间不缓存。
        let sidebar = match overlay || animating || sidebar_width == gpui::Pixels::ZERO {
            true => self.sidebar.clone().into_any_element(),
            false => self
                .sidebar
                .clone()
                .cached(StyleRefinement::default().w(sidebar_width).h_full())
                .into_any_element(),
        };
        // Settings headers cache at their measured height; page headers keep their own size.
        let header = self.header.as_ref().map(|header| match header {
            WorkspaceHeader::Settings(header) => {
                let top = crate::screens::settings::Layout::of(window, cx);
                match top.measured {
                    true => header
                        .clone()
                        .cached(StyleRefinement::default().w_full().h(top.top))
                        .into_any_element(),
                    false => header.clone().into_any_element(),
                }
            }
            WorkspaceHeader::Page(header) => header.clone().into_any_element(),
        });
        // The island follows the sheet as either sidebar moves, or stays at the window's centre
        // when the listener asks for that. It reaches over a sidebar only when the sheet is too
        // narrow for every control.
        let viewport = window.viewport_size().width;
        let layout = self.settings.read(cx).player_bar_layout();
        let page = self.settings.read(cx).player_bar_island_page();
        let island = floating.then(|| {
            let (sheet_left, sheet_width) = match page {
                true => (
                    overlay_width + left,
                    (viewport - overlay_width - left - right).max(Pixels::ZERO),
                ),
                false => (Pixels::ZERO, viewport),
            };
            let target =
                f32::from(!page || !PlayerBar::island_fits(layout, sheet_width, window, cx));
            let shift = self
                .island_shift
                .get_or_insert_with(|| Sprung::at(target))
                .follow(target, ISLAND_SHIFT, SHIFT_REST, window, cx);
            let span = PlayerBar::island_span(layout, sheet_left, sheet_width, shift, window, cx);
            self.hold_island(span, window, cx)
        });
        if island.is_none() {
            self.island_shift = None;
            self.island_at = None;
            self.island_glide = None;
        }
        self.player_bar
            .update(cx, |bar, cx| bar.stand(island.map(|(_, width)| width), cx));
        let (sheet_start, sheet_end) = (overlay_width + left, viewport - right);
        let over = island.is_some_and(|(at, width)| at < sheet_start || at + width > sheet_end);
        Chrome::set_island_clear(island.is_some() && !over, cx);
        let hidden = self.hidden(window, cx);
        // The scrim is what fades the outgoing page: it is the page's own colour at
        // full strength, so covering the content with it costs no layout and the
        // content view keeps its cache. A see-through window has no such colour. The
        // scrim would be one more translucent layer over the one the root already
        // paints, and the content area would sit visibly darker than the chrome
        // around it for the length of the transition — a quad can only add coverage,
        // never replace it. There the content carries the fade itself, which is the
        // same curve at the price of leaving the cached layout path while it runs.
        let dissolving = theme.transparent;
        let scrim = match dissolving {
            true => 0.,
            false => hidden,
        };
        let backdrop = cx.theme().background;
        // That price has to be paid for real, not merely accepted: opacity is baked
        // into a primitive as it is painted, and a cached view replays its primitives
        // until something notifies it, so a fading page that stayed cached would be
        // recorded on the first frame, nearly clear, and replayed that way long after
        // the transition had ended. While it carries its own fade the content is
        // rendered uncached. Every screen sizes its root `size_full`, so the layout
        // is the one the cache would have used, and only the frames of the
        // transition pay for the render.
        let content =
            match (dissolving && hidden > 0.) || !self.cached || animating || right_animating {
                true => self.content.clone().into_any_element(),
                false => self
                    .content
                    .clone()
                    .cached(StyleRefinement::default().size_full())
                    .when(self.header.is_none(), |this| this.island())
                    .into_any_element(),
            };

        div()
            .id("workspace")
            .role(Role::Main)
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .key_context(super::shell_context(WORKSPACE_CONTEXT))
            .track_focus(&self.focus)
            .on_action(|_: &SelectNext, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_next(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectPrevious, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_previous(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &PageDown, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.page_down(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &PageUp, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.page_up(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectFirst, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_first(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectLast, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_last(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &SelectAllRows, window, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.focus(window, cx);
                    table.select_all(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &Deselect, _, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.deselect(cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &Activate, _, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.activate(cx);
                    cx.stop_propagation();
                }
            })
            .on_action(|_: &Remove, _, cx| {
                if let Some(table) = shown_listing(cx) {
                    table.remove(cx);
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(!overlay, |this| this.child(sidebar))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .ml(overlay_width)
                            // The page paints its own ground even on a see-through window; the
                            // root must not stack another page colour underneath it.
                            .bg(theme.background)
                            .smooth_tl(corners.top_left)
                            .smooth_tr(corners.top_right)
                            .smooth_bl(corners.bottom_left)
                            .smooth_br(corners.bottom_right)
                            .when(overlay, |this| this.overflow_hidden())
                            .when(covered, |this| this.hidden())
                            // A two-finger swipe across the page steps through its history,
                            // as in a browser.
                            .on_scroll({
                                let cue = self.swipe_cue.clone();
                                move |event, window, cx| {
                                    cue.update(cx, |cue, cx| cue.follow(event, window, cx));
                                }
                            })
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_h_0()
                                    .when(hidden > 0., |this| this.overflow_hidden())
                                    .child(
                                        div()
                                            .absolute()
                                            .left(-overlay_width)
                                            .right_0()
                                            .top_0()
                                            .bottom_0()
                                            .flex()
                                            .flex_col()
                                            .map(|this| match dissolving {
                                                true => this.entering(hidden),
                                                false => this.veiled(hidden),
                                            })
                                            .child(content),
                                    )
                                    .when(scrim > 0., |this| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .top_0()
                                                .bottom_0()
                                                .bg(backdrop)
                                                .opacity(scrim),
                                        )
                                    })
                                    // The corners are cut before the header, whose veil blurs
                                    // what lies under it and would read the window unpainted
                                    // past their curve.
                                    .child(sheet_cuts(corners, cx))
                                    // The header comes last, so it paints over the page and
                                    // the scrim, and spans the same width the page does
                                    // beneath an overlaid sidebar.
                                    .when_some(header, |this, header| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .left(-overlay_width)
                                                .right_0()
                                                .top_0()
                                                .child(header),
                                        )
                                    }),
                            )
                            .child(self.swipe_cue.clone())
                            .child(sheet_edge(corners, edges, cx)),
                    )
                    .child(match right == Pixels::ZERO || right_animating {
                        true => self.sidebar_right.clone().into_any_element(),
                        false => self
                            .sidebar_right
                            .clone()
                            .cached(
                                StyleRefinement::default()
                                    .flex_none()
                                    .w(right_breadth)
                                    .h_full(),
                            )
                            .into_any_element(),
                    })
                    .when(overlay, |this| this.child(self.sidebar.clone())),
            )
            .child(
                div()
                    .relative()
                    .map(|bar| match (island, underlap) {
                        (Some((left, width)), _) => bar.absolute().bottom_0().left(left).w(width),
                        (None, true) => bar.absolute().left_0().right_0().bottom_0(),
                        (None, false) => bar,
                    })
                    .child(match floating {
                        true => self.player_bar.clone().into_any_element(),
                        false => self
                            .player_bar
                            .clone()
                            .cached(StyleRefinement::default().w_full().h(bar_height))
                            .island()
                            .into_any_element(),
                    }),
            )
            // Deferred so the cards sit above the sidebars' resize grips. The root draws the
            // dialogs after the shell, so those still cover them.
            .child(deferred(self.notice.clone()))
    }
}
