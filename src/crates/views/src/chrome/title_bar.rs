#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use gpui::Decorations;
use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{AnyElement, App, SharedString, Window, div, px};
use gpui::{
    AnyView, Context, Entity, EventEmitter, Focusable as _, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Render,
};
use ui::TrafficLightControls;
use ui::WindowControls;
use ui::{
    ActiveTheme as _, Badge, Button, Dismiss, FocusAfterFrame as _, Input, MenuItem, Picker,
    Popovers, Spin, Submit, text_width,
};

use crate::chrome::SidebarRight;
use i18n::t;
use input::{Refresh, SEARCH_CONTEXT};
use music::SignIn;
use router::{Destination, Navigation, SettingsPage, navigate, open_settings};
use state::{AppSettings, Session, Wisp};

const SYSTEM_ZOOMS: bool = cfg!(target_os = "windows");
/// The room the search field keeps around its text: the glyph, the caret and the padding.
const SEARCH_FRAME: Pixels = px(56.);
/// How narrow and how wide the search field grows with its text.
const SEARCH_MIN: Pixels = px(150.);
const SEARCH_MAX: Pixels = px(340.);
/// The rule between the current screen's controls and the account and sidebar segment.
const SEGMENT_RULE: Pixels = px(1.);
/// The branch a debug build was compiled from, as `build.rs` found it, or `None` when it found none.
/// An empty `WISP_BRANCH` set for the build reaches rustc as it is, so it counts as none.
const BRANCH: Option<&str> = match option_env!("WISP_BRANCH") {
    Some(branch) if !branch.is_empty() => Some(branch),
    _ => None,
};

/// Tells whether the page a refresh reloaded is still waiting for its data.
pub(crate) type Busy = Box<dyn Fn(&App) -> bool>;

/// The height of AppKit's traffic-light buttons in screen points, which the interface scale does
/// not enlarge.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_SIZE: f32 = 14.;
/// The extra room round corners leave before the traffic lights, since their wider curve
/// otherwise crowds the close button.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_ROUND_PAD: f32 = 4.;
/// The bar's bottom border, which sits inside its height and so out of the centring.
#[cfg(target_os = "macos")]
const TITLE_BAR_BORDER: f32 = 1.;
/// Where hidden traffic lights go: past the window's left edge, where nothing draws or hits them.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_HIDDEN: f32 = -200.;
/// The width of the three traffic lights and the gap the title bar leaves after them, in screen
/// points like their height.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_SPAN: f32 = 65.;

#[derive(Clone, PartialEq)]
pub(crate) struct TitleBarOptions {
    pub navigation: bool,
    pub sidebar_open: bool,
    pub sidebar_right: Option<bool>,
    pub border: bool,
    pub content: Option<AnyView>,
    /// A control placed at the start of the bar, before the page's own content.
    pub left: Option<AnyView>,
    /// Lets the fullscreen ambient background show through behind the controls.
    pub transparent: bool,
    /// Whether this bar stands over a workspace sheet rather than fullscreen or sign-in.
    pub sheet: bool,
    /// Whether the bar keeps a search field in its centre.
    pub search: bool,
}

impl Default for TitleBarOptions {
    fn default() -> Self {
        Self {
            navigation: false,
            sidebar_open: false,
            sidebar_right: None,
            border: true,
            content: None,
            left: None,
            transparent: false,
            sheet: false,
            search: false,
        }
    }
}

pub(crate) enum TitleBarEvent {
    ToggleSidebar,
    ToggleSidebarRight,
    /// The query typed into the bar's search field, submitted with Enter.
    Search(SharedString),
}

pub(crate) struct TitleBar {
    navigation: Entity<Navigation>,
    settings: Entity<AppSettings>,
    options: TitleBarOptions,
    grabbed: bool,
    /// Set by a refresh and dropped once the page has its data or the user moves on, so the
    /// refresh button turns for exactly that long.
    busy: Option<Busy>,
    /// The refresh icon's turn, which springs back to rest once `busy` is gone.
    spin: Spin,
    /// The check-in icon's turn while the claim is on its way.
    checkin_spin: Spin,
    /// The account menu's group, so it closes when another of the bar's menus opens.
    popovers: Popovers,
    /// The field on the right of the bar, whose query opens the search page.
    search: Entity<Input>,
    /// Whether the field is open, laid over the search icon until it is.
    search_open: bool,
    /// Whether the field was just opened and owes the focus.
    search_focus: bool,
}

impl EventEmitter<TitleBarEvent> for TitleBar {}

/// The first method a provider offers that can open its sign-in page. The page itself keeps
/// the method tabs, so the menu does not need a separate chooser.
fn login_method(options: &[SignIn]) -> Option<SignIn> {
    options
        .iter()
        .find(|method| !matches!(method, SignIn::Anonymous | SignIn::Path(_)))
        .cloned()
}

/// The row that switches to a stored account, shared by the account menu and the flat list a
/// held button shows.
fn switch_account(
    session: Entity<Session>,
    slug: SharedString,
    name: SharedString,
    active: bool,
    logo: &'static str,
) -> MenuItem {
    MenuItem::new(SharedString::from(format!("account-{slug}")), name)
        .icon(logo)
        .selected(active)
        .on_click(move |_, _, cx| {
            if active {
                return;
            }
            session.update(cx, |session, cx| session.switch(slug.as_ref(), cx));
            navigate(Destination::Home, cx);
        })
}

impl TitleBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            Input::new("search-placeholder", cx)
                .icon("icons/search.svg")
                .compact()
        });
        let navigation = router::trail(cx);
        let settings = Wisp::global(cx).settings.clone();

        cx.observe(&navigation, |this, _, cx| {
            this.busy = None;
            cx.notify();
        })
        .detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe(&Wisp::global(cx).session.clone(), |_, _, cx| cx.notify())
            .detach();
        let bar = Self {
            navigation,
            settings,
            options: TitleBarOptions::default(),
            grabbed: false,
            busy: None,
            spin: Spin::default(),
            checkin_spin: Spin::default(),
            popovers: Popovers::default(),
            search: search.clone(),
            search_open: false,
            search_focus: false,
        };
        // The field grows with its text, so the bar draws again as the query is typed.
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        bar
    }

    /// The search on the right of the bar: an icon until the listener opens it, then a field as
    /// wide as the text in it, kept between `SEARCH_MIN` and `SEARCH_MAX`.
    fn search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.search_open {
            return Button::new("title-search")
                .ghost()
                .small()
                .icon("icons/search.svg")
                .tooltip("nav-search")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.search_open = true;
                    this.search_focus = true;
                    this.search
                        .update(cx, |input, cx| input.set_text(String::new(), cx));
                    cx.notify();
                }))
                .into_any_element();
        }
        if std::mem::take(&mut self.search_focus) {
            let focus = self.search.read(cx).focus_handle(cx);
            focus.focus_after_frame(window, cx);
        }
        let text = self.search.read(cx).text().to_owned();
        let width = (text_width(SharedString::from(text), window) + SEARCH_FRAME)
            .clamp(SEARCH_MIN, SEARCH_MAX);
        div()
            .id("title-bar-search")
            .key_context(SEARCH_CONTEXT)
            .flex_none()
            .w(width)
            // A press in the field belongs to it, not to the drag area the bar keeps under it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &Submit, _, cx| {
                let query = this.search.read(cx).text().to_owned();
                this.search
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
                this.search_open = false;
                cx.notify();
                cx.emit(TitleBarEvent::Search(SharedString::from(query)));
            }))
            // Escape puts the field away and leaves the page to handle the key otherwise.
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| {
                if !this.search_open {
                    cx.propagate();
                    return;
                }
                this.search_open = false;
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if event.button == MouseButton::Left && this.search_open {
                    this.search_open = false;
                    cx.notify();
                }
            }))
            .child(self.search.clone())
            .into_any_element()
    }

    /// Turns the refresh button until `busy` says the reloaded page has its data.
    pub fn refreshing(&mut self, busy: Busy, cx: &mut Context<Self>) {
        self.busy = Some(busy);
        cx.notify();
    }

    pub fn set_options(&mut self, options: TitleBarOptions, cx: &mut Context<Self>) {
        if self.options == options {
            return;
        }
        self.options = options;
        cx.notify();
    }

    fn history(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.busy.as_ref().is_some_and(|busy| !busy(cx)) {
            self.busy = None;
        }
        match self.busy.is_some() {
            true => self.spin.start(),
            false => self.spin.stop(),
        }
        let turn = self.spin.turn(window, cx);
        let hover = cx.theme().sidebar_accent;
        let navigation = self.navigation.read(cx);
        let (can_back, can_forward) = (navigation.can_go_back(), navigation.can_go_forward());
        let refreshes = navigation.current().refreshes();
        let back = self.navigation.clone();
        let forward = self.navigation.clone();

        div()
            .id("titlebar-history")
            .role(Role::Toolbar)
            .aria_label(i18n::lookup("nav-trail", None))
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("history-back")
                    .ghost()
                    .icon("icons/chevron-left.svg")
                    .tooltip("nav-back")
                    .disabled(!can_back)
                    .size_8()
                    .px_0()
                    .when(can_back, |button| {
                        button
                            .hover(move |style| style.bg(hover))
                            .active(move |style| style.bg(hover))
                    })
                    .on_click(move |_, _, cx| {
                        back.update(cx, |navigation, cx| navigation.back(cx))
                    }),
            )
            .child(
                Button::new("history-forward")
                    .ghost()
                    .icon("icons/chevron-right.svg")
                    .tooltip("nav-forward")
                    .disabled(!can_forward)
                    .size_8()
                    .px_0()
                    .when(can_forward, |button| {
                        button
                            .hover(move |style| style.bg(hover))
                            .active(move |style| style.bg(hover))
                    })
                    .on_click(move |_, _, cx| {
                        forward.update(cx, |navigation, cx| navigation.forward(cx))
                    }),
            )
            .when(refreshes, |history| {
                history.child(
                    Button::new("history-refresh")
                        .ghost()
                        .icon("icons/refresh-cw.svg")
                        .turned(turn)
                        .tooltip("app-refresh")
                        .size_8()
                        .px_0()
                        .hover(move |style| style.bg(hover))
                        .active(move |style| style.bg(hover))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(Refresh), cx)),
                )
            })
    }

    fn lyrics_toggle(&self, open: bool, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("sidebar-right-toggle")
                    .ghost()
                    .small()
                    .barred()
                    .icon(match open {
                        true => "icons/panel-right-close.svg",
                        false => "icons/panel-right-open.svg",
                    })
                    .tooltip("nav-sidebar-right")
                    .aria_expanded(open)
                    .on_click(
                        cx.listener(|_, _, _, cx| cx.emit(TitleBarEvent::ToggleSidebarRight)),
                    ),
            )
    }

    /// The provider's daily reward, one click from the bar. Only a provider that offers the
    /// check-in shows it (Kugou today), and the button goes quiet while the claim is on its
    /// way.
    fn checkin(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = Wisp::global(cx).session.clone();
        let session_now = session.read(cx);
        if !session_now.authenticated() || !session_now.capabilities().checkin {
            return None;
        }
        let busy = session_now.checkin_busy();
        match busy {
            true => self.checkin_spin.start(),
            false => self.checkin_spin.stop(),
        }
        let turn = match busy {
            true => self.checkin_spin.turn(window, cx),
            false => 0.,
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new("title-checkin")
                        .ghost()
                        .small()
                        .icon(match busy {
                            true => "icons/loader-circle.svg",
                            false => "icons/circle-check.svg",
                        })
                        .turned(turn)
                        .tooltip("account-checkin")
                        .disabled(busy)
                        .on_click(cx.listener(|_, _, _, cx| {
                            let session = Wisp::global(cx).session.clone();
                            session.update(cx, |session, cx| session.checkin(true, cx));
                        })),
                )
                .into_any_element(),
        )
    }

    /// The account button and the menu it opens: one row per service, switching a connected one
    /// and opening the sign-in page for a signed-out one, then a way to manage them, History and
    /// Settings. With several services the sign-in row names the service; with one it is just
    /// "Log in". A guest session shows as guest mode, and only while it is the one in use.
    fn account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Wisp::global(cx).session.clone();
        let infos: Vec<_> = session.read(cx).providers().collect();
        let guest = infos.iter().any(|info| info.active && info.guest);
        let single = infos.len() == 1;
        let mut quick: Vec<MenuItem> = Vec::new();
        let mut services: Vec<MenuItem> = Vec::new();
        for info in infos {
            let slug = info.slug.clone();
            let logo = crate::shared::marks::ProviderMark::of(slug.as_ref()).logo(cx);
            if info.stored && !info.guest {
                // The flat list a held button shows holds the same rows as the menu's account
                // section, so one drag reaches any stored account without opening the menu.
                quick.push(switch_account(
                    session.clone(),
                    slug.clone(),
                    info.name.clone(),
                    info.active,
                    logo,
                ));
                services.push(switch_account(session.clone(), slug, info.name, info.active, logo));
                continue;
            }
            let Some(method) = login_method(&info.options) else {
                continue;
            };
            let label = match single {
                true => t!("account-login"),
                false => t!("account-login-provider", provider = info.name.as_str()),
            };
            let login = session.clone();
            services.push(
                MenuItem::new(SharedString::from(format!("account-login-{slug}")), label)
                    .icon(logo)
                    .on_click(move |_, _, cx| {
                        let method = method.clone();
                        let slug = slug.clone();
                        login.update(cx, |session, cx| {
                            session.sign_in(slug.as_ref(), method, cx)
                        });
                    }),
            );
        }
        if guest {
            services.push(
                MenuItem::new("account-guest", t!("login-guest-title"))
                    .icon("icons/hat-glasses.svg")
                    .selected(true),
            );
        }
        let mut checkin_items = Vec::new();
        if session.read(cx).authenticated() && session.read(cx).capabilities().checkin {
            let auto = Wisp::global(cx).settings.read(cx).auto_checkin();
            let manual_session = session.clone();
            checkin_items.push(
                MenuItem::new("account-checkin", t!("account-checkin"))
                    .icon("icons/circle-check.svg")
                    .on_click(move |_, _, cx| {
                        manual_session.update(cx, |session, cx| session.checkin(true, cx));
                    }),
            );
            let auto_session = session.clone();
            let settings = Wisp::global(cx).settings.clone();
            checkin_items.push(
                MenuItem::new("account-auto-checkin", t!("account-auto-checkin"))
                    .icon("icons/check.svg")
                    .selected(auto)
                    .on_click(move |_, _, cx| {
                        settings.update(cx, |settings, cx| settings.set_auto_checkin(!auto, cx));
                        if !auto {
                            auto_session.update(cx, |session, cx| session.auto_checkin(cx));
                        }
                    }),
            );
        }

        div()
            .flex()
            .flex_none()
            .items_center()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Picker::icon("account", &self.popovers, "icons/circle-user-round.svg")
                    .barred()
                    .tooltip("tool-account")
                    .name(t!("tool-account"))
                    .fit()
                    .items(services)
                    .hold_items(quick)
                    .item(MenuItem::separator("account-services"))
                    .item(
                        MenuItem::new("account-manage", t!("account-manage"))
                            .icon("icons/user-round.svg")
                            .on_click(|_, _, cx| {
                                navigate(Destination::Settings(SettingsPage::Providers), cx)
                            }),
                    )
                    .items(checkin_items)
                    .item(MenuItem::separator("account-pages"))
                    .item(
                        MenuItem::new("account-settings", t!("nav-settings"))
                            .icon("icons/settings.svg")
                            .on_click(|_, _, cx| open_settings(cx)),
                    ),
            )
    }

    /// The thin upright rule that sets the account and sidebar segment apart from the controls
    /// of the current screen.
    fn segment_rule(cx: &App) -> impl IntoElement {
        let theme = cx.theme();

        div()
            .flex_none()
            .w(SEGMENT_RULE)
            .h(theme.metrics.control_small / 2.)
            .mx_1()
            .bg(theme.border)
    }

    fn toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = match self.options.sidebar_open {
            true => "icons/panel-left-close.svg",
            false => "icons/panel-left-open.svg",
        };

        div()
            .flex()
            .flex_none()
            .items_center()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("sidebar-toggle")
                    .ghost()
                    .small()
                    .barred()
                    .icon(icon)
                    .tooltip("nav-sidebar")
                    .aria_expanded(self.options.sidebar_open)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TitleBarEvent::ToggleSidebar))),
            )
    }
}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let navigation = self.options.navigation;
        let search = (navigation && self.options.search).then(|| self.search_bar(window, cx));
        let theme = cx.theme();
        let height = ui::snapped(theme.metrics.title_bar, window);
        let sidebar_right = self
            .options
            .sidebar_right
            .filter(|_| SidebarRight::available(window));
        let content = self.options.content.clone();
        let window_fullscreen = window.is_fullscreen();
        let settings = self.settings.read(cx);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let controls =
            matches!(window.window_decorations(), Decorations::Client { .. }) && !window_fullscreen;
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let controls = settings.window_controls() && !window_fullscreen;
        // Fullscreen hides the traffic lights, so the toggle sits as far from the left edge as
        // the right sidebar's toggle does from the right.
        let inset =
            traffic_lights_inset(settings, height, window.zoom()).filter(|_| !window_fullscreen);
        let decorated = cfg!(not(target_os = "macos")) && controls;
        let leading = decorated && settings.controls_on_left();
        #[cfg(not(target_os = "macos"))]
        let traffic_light = settings.traffic_light_controls();
        #[cfg(target_os = "macos")]
        let traffic_light = false;
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let radius = crate::chrome::window_radius(settings, cx, window);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let radius: Option<Pixels> = None;

        div()
            .id("title-bar")
            .role(Role::Banner)
            .flex()
            .items_center()
            .w_full()
            .h(height)
            .flex_none()
            .when_some(radius, |this, radius| this.rounded_t(radius))
            .when(
                !self.options.transparent && (self.options.sheet || !theme.transparent),
                |this| {
                    this.bg(match self.options.sheet {
                        true => theme.sidebar,
                        false => theme.background,
                    })
                },
            )
            // The height is a border box, so a bar that drops its border centres its controls
            // one pixel lower than one that keeps it. The edge is always an edge; only its
            // colour goes, and fullscreen's controls land where the workspace's do.
            .border_b_1()
            .border_color(match self.options.border {
                true => theme.title_bar_border,
                false => gpui::transparent_black(),
            })
            .window_control_area(gpui::WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(
                    |this, event: &MouseDownEvent, window, _| match event.click_count {
                        1 => this.grabbed = true,
                        2 if !SYSTEM_ZOOMS => titlebar_double_click(window),
                        _ => {}
                    },
                ),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.grabbed = false),
            )
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, _| this.grabbed = false))
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, window, _| {
                if this.grabbed {
                    this.grabbed = false;
                    window.start_window_move();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .map(|this| match (leading, inset) {
                        (true, _) => this.pl_2(),
                        (false, Some(inset)) => this.pl(inset),
                        (false, None) => this.pl_3(),
                    })
                    // The sidebar toggle sits as close to the history buttons as they sit to
                    // each other.
                    .map(|this| match navigation {
                        true => this.pr_1(),
                        false => this.pr_3(),
                    })
                    .gap_1()
                    .when(leading, |this| {
                        this.child(window_controls(true, traffic_light))
                    })
                    .when(navigation, |this| this.child(self.toggle(cx)))
                    .when_some(self.options.left.clone(), |this, left| this.child(left)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .items_center()
                    .when(navigation, |this| this.child(self.history(window, cx)))
                    .when(dev_badge_shown(), |this| this.child(dev_badge()))
                    .child(div().flex_1())
                    .map(|this| match (navigation, content) {
                        (true, Some(content)) => this.child(content).child(Self::segment_rule(cx)),
                        (_, content) => this.children(content),
                    })
                    .map(|this| match navigation || sidebar_right.is_some() {
                        true => this.pr_1(),
                        false => this.pr_3(),
                    }),
            )
            .when(navigation || sidebar_right.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .pr_3()
                        .children(search)
                        .when_some(
                            self.checkin(window, cx).filter(|_| navigation),
                            |this, checkin| this.child(checkin),
                        )
                        .when(navigation, |this| this.child(self.account(cx)))
                        .when_some(sidebar_right, |this, open| {
                            this.child(self.lyrics_toggle(open, cx))
                        }),
                )
            })
            .when(decorated && !leading, |this| {
                this.child(
                    div()
                        .flex_none()
                        .when(cfg!(target_os = "windows") && !traffic_light, |this| {
                            this.h_full().self_stretch()
                        })
                        .when(!cfg!(target_os = "windows") || traffic_light, |this| {
                            this.pr_2()
                        })
                        .child(window_controls(false, traffic_light)),
                )
            })
    }
}

/// Where AppKit's traffic lights sit for the current settings and a title bar of `height`,
/// measured from the window's top-left corner. They are centred in the bar and kept as far from
/// the left edge as from the top, which centres them in the corner, with a little more room for
/// round corners. Hidden controls are moved off the window, since AppKit rebuilds them. `zoom`
/// is the window's interface scale, which grows the bar but not AppKit's buttons.
#[cfg(target_os = "macos")]
pub fn traffic_lights(settings: &AppSettings, height: Pixels, zoom: f32) -> gpui::Point<Pixels> {
    let left = match settings.window_controls() {
        true => traffic_lights_left(settings, height, zoom),
        false => gpui::px(TRAFFIC_LIGHTS_HIDDEN),
    };
    gpui::point(left, traffic_lights_offset(height, zoom))
}

#[cfg(target_os = "macos")]
fn traffic_lights_left(settings: &AppSettings, height: Pixels, zoom: f32) -> Pixels {
    let pad = match settings.window_rounding() {
        ui::Rounding::Round => gpui::px(TRAFFIC_LIGHTS_ROUND_PAD / zoom),
        _ => Pixels::ZERO,
    };
    traffic_lights_offset(height, zoom) + pad
}

#[cfg(target_os = "macos")]
fn traffic_lights_offset(height: Pixels, zoom: f32) -> Pixels {
    let room = height - gpui::px(TITLE_BAR_BORDER + TRAFFIC_LIGHTS_SIZE / zoom);
    room / 2.
}

/// How far past the traffic lights the title bar's content starts while macOS shows them, or
/// `None` when it takes the same padding as the right edge.
fn traffic_lights_inset(settings: &AppSettings, height: Pixels, zoom: f32) -> Option<Pixels> {
    #[cfg(target_os = "macos")]
    if settings.window_controls() {
        let span = gpui::px(TRAFFIC_LIGHTS_SPAN / zoom);
        return Some(traffic_lights_left(settings, height, zoom) + span);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (settings, height, zoom);
    None
}

fn window_controls(leading: bool, traffic_light: bool) -> AnyElement {
    match traffic_light {
        true => TrafficLightControls::new(leading).into_any_element(),
        false => WindowControls::new(leading).into_any_element(),
    }
}

/// Whether the title bar shows the dev badge. A debug build shows it unless `WISP_DEV_BADGE=0`
/// hides it, for screenshots that should look like a release.
fn dev_badge_shown() -> bool {
    static SHOWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(debug_assertions)
        && *SHOWN.get_or_init(|| std::env::var("WISP_DEV_BADGE").as_deref() != Ok("0"))
}

/// The tag a debug build carries in its title bar, so it is never mistaken for a release. It names
/// the branch the build came from, or says "dev" when the build saw no branch. A long branch is cut
/// off at the badge's edge, which gives way before the bar's other controls do.
fn dev_badge() -> impl IntoElement {
    let (label, text) = match BRANCH {
        Some(branch) => (
            t!("app-dev-build-branch", branch = branch),
            SharedString::new_static(branch),
        ),
        None => (t!("app-dev-build"), t!("app-dev-badge")),
    };
    div()
        .id("dev-badge")
        .role(Role::Label)
        .aria_value(label)
        .min_w_0()
        .ml_1()
        .child(
            Badge::text(text)
                .justify_start()
                .overflow_hidden()
                .flex_shrink(1.)
                .min_w_0()
                .whitespace_nowrap(),
        )
}

/// Runs the title bar's double-click action. macOS performs the action set in System Settings;
/// the window zooms everywhere else, since there is no such preference.
fn titlebar_double_click(window: &Window) {
    #[cfg(target_os = "macos")]
    window.titlebar_double_click();
    #[cfg(not(target_os = "macos"))]
    window.zoom_window();
}
