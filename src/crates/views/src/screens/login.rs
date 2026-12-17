use std::time::{Duration, Instant};

use crate::chrome::Chrome;
use crate::shared::device_code::device_code;
use crate::shared::popups::{AccountPicker, CookiePrompt, PasswordPrompt, PhonePrompt, QrPrompt};
use crate::shared::sign_in::SignInChoice as _;
use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ClipboardItem, Context, Entity, FontWeight, Hsla,
    IntoElement, Pixels, Point, Render, SharedString, Task, Transformation, Window, div, hsla,
    percentage, point, px, relative, rgb, svg,
};
use i18n::t;
use music::{AccountChoices, SignIn, SignInPrompt};
use router::{Destination, SettingsPage, navigate};
use state::{Failure, ProviderInfo, Session, SessionState};
use ui::ActiveTheme as _;
use ui::{
    Button, Field, Form, Input, Lattice, Modal, Qr, QrPicture, Room, Scrollbar, Scroller, Spinner,
    Text, mix,
};

/// How wide the sign-in card stands when the window has room for both panes.
const CARD_W: f32 = 772.;
/// The card's shortest height; the tile and message sit in the middle of what is left.
const CARD_MIN_H: f32 = 420.;
/// The provider column's width.
const SIDE_W: f32 = 212.;
/// The card's header row above the panes.
const HEADER_H: f32 = 56.;
/// Padding inside the message pane and around the card's body.
const BODY_PAD: f32 = 24.;
/// The QR or status picture beside the message.
const TILE: f32 = 200.;
/// The QR code inside the white tile.
const QR_PX: f32 = 176.;
/// Inset of the provider column's content.
const SIDE_PAD: f32 = 8.;
/// Provider row height and gap in the column; rows share the column when there are few.
const SIDE_ROW_H: f32 = 58.;
const SIDE_ROW_GAP: f32 = 4.;
/// The step marks under the message.
const STEP_PX: f32 = 26.;
const STEP_LINE: f32 = 26.;
/// The rings that spread out from the tile while a QR code waits.
const RING: f32 = 208.;
const RING_SPAN: f32 = 4.2;
/// How often the current step's ring pings.
const PING_SPAN: f32 = 1.8;
/// How hard the frosted card blurs the lattice behind it.
const FROST: Pixels = px(28.);
/// How hard the provider column blurs what lies behind it.
const SIDE_FROST: Pixels = px(42.);
/// How far corners bend from circular arcs toward continuous ones.
pub(crate) const CORNER_SMOOTHING: f32 = 0.7;
/// How tall the bands are where the provider list fades out at its ends when the column is
/// too short to show it whole.
const FADE: Pixels = px(16.);
/// How wide a sign-in choice or code dialog stands, as on the settings page.
const DIALOG: Pixels = px(420.);
/// The provider method slider: equal segments inside the message column.
const LOGIN_METHOD_H: f32 = 34.;
const LOGIN_METHOD_PAD: f32 = 3.;
const LOGIN_METHOD_GAP: f32 = 2.;
const LOGIN_METHOD_ICON: f32 = 16.;
/// How many 120 Hz ticks pass between frames while the pools only drift, which makes 30 Hz, and
/// while a glow fades in or out, which makes 60 Hz.
const DRIFT_TICKS: u32 = 4;
const FADE_TICKS: u32 = 2;
/// How far the glow's strength and colour move toward their targets each frame.
const EASE: f32 = 0.3;
/// How close the glow has to come to its target before it counts as settled.
const SETTLED: f32 = 0.01;
/// The pools that light the lattice: indigo, violet and a cool teal, so no provider's brand
/// colour owns the backdrop. The glow behind a hovered provider takes that provider's brand.
const POOLS: [(f32, f32, f32, f32); 3] = [
    (0.66, 0.75, 0.62, 0.95),
    (0.78, 0.70, 0.64, 0.85),
    (0.50, 0.65, 0.52, 0.7),
];

/// One step in the marks under a sign-in message.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Code,
    Phone,
    Account,
}

impl Step {
    fn icon(self) -> &'static str {
        match self {
            Self::Code => "icons/qr-code.svg",
            Self::Phone => "icons/smartphone.svg",
            Self::Account => "icons/user.svg",
        }
    }
}

const STEPS: [Step; 3] = [Step::Code, Step::Phone, Step::Account];

/// What the tile and message beside it are showing for the selected provider.
#[derive(Clone)]
enum Scene {
    /// No provider chosen yet: the welcome, its status and guest mode.
    Welcome,
    /// Waiting for the provider, or showing a dialog of its own.
    Connecting,
    /// A QR code waiting to be scanned, with whether the phone has scanned it already.
    Code {
        url: String,
        hint: Option<String>,
        confirming: bool,
    },
    /// Phone number and SMS code.
    Phone,
    /// The platform confirmed the sign-in and the account is being read.
    Reading,
    /// The last attempt against the selected provider failed.
    Failed(Failure),
}

pub struct LoginView {
    session: Entity<Session>,
    secret: Entity<Input>,
    /// [wisp] 手机号验证码登录用的两个输入框。
    phone: Entity<Input>,
    code: Entity<Input>,
    phone_error: Option<SharedString>,
    code_error: Option<SharedString>,
    /// 已经请求过验证码的手机号；当前输入与它不同时不能提交。
    phone_sent_to: Option<String>,
    /// 距离可以重新发送验证码还剩多少秒。
    phone_cooldown: Option<u32>,
    cooldown_task: Option<Task<()>>,
    /// [wisp] 酷狗账号密码登录的两个输入框。
    username: Entity<Input>,
    password: Entity<Input>,
    username_error: Option<SharedString>,
    password_error: Option<SharedString>,
    /// [wisp] provider 二次安全验证的验证码。
    verify: Entity<Input>,
    manual_secret: Option<(SharedString, SharedString)>,
    /// The provider under the pointer, whose brand the glow behind it takes.
    hovered: Option<SharedString>,
    /// Where the glow sits: behind the middle of the card at the height the pointer entered
    /// the hovered row. It stays put while the glow fades out.
    glow_at: Option<Point<Pixels>>,
    glow: f32,
    lamp: Hsla,
    started: Instant,
    pacing: Option<Task<()>>,
    scrollbar: Entity<Scrollbar>,
    /// The method the last click left, and the frame key that glides the highlight across.
    login_slide_from: usize,
    login_slide_seq: u64,
    /// The scene the message and tile last showed, and when it changed so the new one can pop in.
    scene_key: String,
    scene_at: Instant,
    /// When the card was last mounted, so opening it pops it in again.
    entered_at: Instant,
    last_render: Instant,
    /// Which provider row the column's highlight is on, where it came from, and the frame key
    /// that glides it there.
    side_lit: Option<usize>,
    side_from: Option<usize>,
    side_seq: u64,
}

impl LoginView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let phone = cx.new(|cx| Input::new("login-phone-number", cx));
        let code = cx.new(|cx| Input::new("login-phone-code", cx));
        let username = cx.new(|cx| Input::new("login-password-username", cx));
        let password = cx.new(|cx| Input::new("login-password-password", cx).masked());
        let verify = cx.new(|cx| Input::new("login-verify-code", cx));
        cx.observe(&phone, |this, _, cx| this.phone_changed(cx))
            .detach();
        cx.observe(&code, |this, _, cx| this.code_changed(cx))
            .detach();
        cx.observe(&username, |this, _, cx| this.username_changed(cx))
            .detach();
        cx.observe(&password, |this, _, cx| this.password_changed(cx))
            .detach();
        Self {
            session,
            secret: cx.new(|cx| Input::new("login-cookie-hint", cx)),
            phone,
            code,
            phone_error: None,
            code_error: None,
            phone_sent_to: None,
            phone_cooldown: None,
            cooldown_task: None,
            username,
            password,
            username_error: None,
            password_error: None,
            verify,
            manual_secret: None,
            hovered: None,
            glow_at: None,
            glow: 0.,
            lamp: cx.theme().foreground,
            started: Instant::now(),
            pacing: None,
            scrollbar: cx.new(|_| Scrollbar::inset()),
            login_slide_from: 0,
            login_slide_seq: 0,
            scene_key: String::new(),
            scene_at: Instant::now(),
            entered_at: Instant::now(),
            last_render: Instant::now(),
            side_lit: None,
            side_from: None,
            side_seq: 0,
        }
    }

    fn acted(&self, _cx: &mut Context<Self>) {}

    fn abandon(&mut self, cx: &mut Context<Self>) {
        self.acted(cx);
        self.clear_secret(cx);
        self.reset_phone(cx);
        self.reset_password(cx);
        self.session
            .update(cx, |session, cx| session.cancel_sign_in(cx));
    }

    /// Closes a QR or phone prompt but stays on the sign-in page, so the user can pick another
    /// method instead of being dropped back into the app.
    fn dismiss_prompt(&mut self, cx: &mut Context<Self>) {
        self.reset_phone(cx);
        self.session
            .update(cx, |session, cx| session.dismiss_sign_in(cx));
    }

    fn clear_secret(&mut self, cx: &mut Context<Self>) {
        self.manual_secret = None;
        self.secret.update(cx, |input, cx| input.set_text("", cx));
    }

    fn reset_phone(&mut self, cx: &mut Context<Self>) {
        self.phone_error = None;
        self.code_error = None;
        self.phone_sent_to = None;
        self.phone_cooldown = None;
        self.cooldown_task = None;
        self.phone
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.code
            .update(cx, |input, cx| input.set_invalid(false, cx));
        cx.notify();
    }

    fn reset_password(&mut self, cx: &mut Context<Self>) {
        self.username_error = None;
        self.password_error = None;
        self.username
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.password
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.password.update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn phone_changed(&mut self, cx: &mut Context<Self>) {
        if self
            .phone_sent_to
            .as_deref()
            .is_some_and(|sent| sent != self.phone.read(cx).text().trim())
        {
            self.phone_sent_to = None;
        }
        if self.phone_error.take().is_some() {
            let phone = self.phone.clone();
            cx.defer(move |cx| {
                phone.update(cx, |input, cx| input.set_invalid(false, cx));
            });
        }
        cx.notify();
    }

    fn code_changed(&mut self, cx: &mut Context<Self>) {
        if self.code_error.take().is_some() {
            let code = self.code.clone();
            cx.defer(move |cx| {
                code.update(cx, |input, cx| input.set_invalid(false, cx));
            });
        }
        cx.notify();
    }

    fn username_changed(&mut self, cx: &mut Context<Self>) {
        if self.username_error.take().is_some() {
            let username = self.username.clone();
            cx.defer(move |cx| {
                username.update(cx, |input, cx| input.set_invalid(false, cx));
            });
        }
        cx.notify();
    }

    fn password_changed(&mut self, cx: &mut Context<Self>) {
        if self.password_error.take().is_some() {
            let password = self.password.clone();
            cx.defer(move |cx| {
                password.update(cx, |input, cx| input.set_invalid(false, cx));
            });
        }
        cx.notify();
    }

    /// [wisp] Submits `账号\n密码`, the input the plugin's password flow parses.
    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let username = self.username.read(cx).text().trim().to_string();
        let password = self.password.read(cx).text().to_string();
        let username_ok = !username.is_empty();
        let password_ok = !password.is_empty();
        if !username_ok || !password_ok {
            self.username_error =
                (!username_ok).then(|| t!("login-password-username-empty").into());
            self.password_error =
                (!password_ok).then(|| t!("login-password-password-empty").into());
            self.username
                .update(cx, |input, cx| input.set_invalid(!username_ok, cx));
            self.password
                .update(cx, |input, cx| input.set_invalid(!password_ok, cx));
            cx.notify();
            return;
        }
        self.username_error = None;
        self.password_error = None;
        self.username
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.password
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.acted(cx);
        self.session.update(cx, |session, cx| {
            session.submit_input(format!("{username}\n{password}"), cx)
        });
    }

    fn phone_ready(&self, cx: &App) -> bool {
        let phone = self.phone.read(cx).text();
        self.phone_sent_to.as_deref() == Some(phone.trim())
            && valid_phone(phone)
            && valid_code(self.code.read(cx).text())
    }

    fn start_phone_cooldown(&mut self, cx: &mut Context<Self>) {
        self.phone_cooldown = Some(60);
        cx.notify();
        self.cooldown_task = Some(cx.spawn(async move |this, cx| {
            for remaining in (0..60).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this
                    .update(cx, |this, cx| {
                        this.phone_cooldown = (remaining > 0).then_some(remaining);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn start(&mut self, slug: &str, method: SignIn, cx: &mut Context<Self>) {
        self.acted(cx);
        self.manual_secret = None;
        self.session
            .update(cx, |session, cx| session.switch_sign_in(slug, method, cx));
    }

    fn start_manual(&mut self, slug: &str, provider: SharedString, cx: &mut Context<Self>) {
        self.acted(cx);
        self.manual_secret = Some((slug.into(), provider));
        let hint = CookiePrompt::hint();
        self.secret.update(cx, |input, cx| input.set_hint(hint, cx));
        self.session.update(cx, |session, cx| {
            if matches!(session.state(), SessionState::Authorizing(_)) {
                session.dismiss_sign_in(cx);
            }
            session.sign_in_with_cookies(slug, cx);
        });
    }

    fn submit_secret(&mut self, cx: &mut Context<Self>) {
        let text = self.secret.read(cx).text().to_string();
        if text.trim().is_empty() {
            return;
        }
        self.acted(cx);
        self.clear_secret(cx);
        self.session
            .update(cx, |session, cx| session.submit_input(text, cx));
    }

    /// [wisp] 请求发送短信验证码（provider 侧用 `send:` 前缀识别）。
    fn send_phone_code(&mut self, cx: &mut Context<Self>) {
        let phone = self.phone.read(cx).text().trim().to_string();
        if !valid_phone(&phone) {
            self.phone_error = Some(t!("login-phone-invalid").into());
            self.phone
                .update(cx, |input, cx| input.set_invalid(true, cx));
            cx.notify();
            return;
        }
        if self.phone_cooldown.is_some() {
            return;
        }
        self.phone_error = None;
        self.phone_sent_to = Some(phone.clone());
        self.phone
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.start_phone_cooldown(cx);
        self.acted(cx);
        self.session.update(cx, |session, cx| {
            session.submit_input(format!("send:{phone}"), cx)
        });
    }

    /// [wisp] 提交手机号 + 验证码（`login:<手机号>\n<验证码>`）。
    fn submit_phone(&mut self, cx: &mut Context<Self>) {
        let phone = self.phone.read(cx).text().trim().to_string();
        let code = self.code.read(cx).text().trim().to_string();
        let phone_ok = valid_phone(&phone);
        let sent = self.phone_sent_to.as_deref() == Some(phone.as_str());
        let code_ok = valid_code(&code);
        if !phone_ok || !sent || !code_ok {
            self.phone_error = (!phone_ok).then(|| t!("login-phone-invalid").into());
            self.code_error = if !sent {
                Some(t!("login-phone-request-code").into())
            } else {
                (!code_ok).then(|| t!("login-phone-code-invalid").into())
            };
            self.phone
                .update(cx, |input, cx| input.set_invalid(!phone_ok, cx));
            self.code
                .update(cx, |input, cx| input.set_invalid(!sent || !code_ok, cx));
            cx.notify();
            return;
        }
        self.phone_error = None;
        self.code_error = None;
        self.phone
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.code
            .update(cx, |input, cx| input.set_invalid(false, cx));
        self.acted(cx);
        self.session.update(cx, |session, cx| {
            session.submit_input(format!("login:{phone}\n{code}"), cx)
        });
    }

    /// Starts a sign-in for a provider row the way the provider asks for it: a card provider
    /// opens its QR/phone method in the card, a cookie provider opens the paste prompt, anything
    /// else starts its first method.
    fn choose_row(&mut self, slug: &str, cx: &mut Context<Self>) {
        let Some((name, options, web_sign_in)) = self
            .session
            .read(cx)
            .providers()
            .find(|info| info.slug.as_ref() == slug)
            .map(|info| (info.name.clone(), info.options.clone(), info.web_sign_in))
        else {
            return;
        };
        let card = card_methods(&options);
        if !card.is_empty() {
            let (login_slug, current, pending) = {
                let session = self.session.read(cx);
                (
                    session.login_slug().map(str::to_owned),
                    session.login_method().cloned(),
                    session.is_pending(),
                )
            };
            let same = login_slug.as_deref() == Some(slug);
            if same && pending {
                return;
            }
            let target = match same {
                true => current
                    .filter(|method| card.contains(method))
                    .unwrap_or_else(|| card[0].clone()),
                false => card[0].clone(),
            };
            self.provider_choose(slug, target, cx);
            return;
        }
        let methods: Vec<SignIn> = options.into_iter().filter(|method| method.offered()).collect();
        match methods.first() {
            Some(SignIn::Secret) if !web_sign_in => self.start_manual(slug, name, cx),
            Some(method) => self.start(slug, method.clone(), cx),
            None => {}
        }
    }

    /// Lights the glow behind the card at the height the pointer came into the row, in the
    /// provider's brand, and lets it fade once the pointer leaves.
    fn hover(&mut self, slug: &str, inside: bool, window: &Window, cx: &mut Context<Self>) {
        match inside {
            true => {
                let entered = window.mouse_position();
                self.hovered = Some(slug.into());
                self.glow_at = Some(point(window.viewport_size().width / 2., entered.y));
            }
            false if self.hovered.as_deref() == Some(slug) => self.hovered = None,
            false => {}
        }
        cx.notify();
    }

    /// Eases the glow one step toward its targets and asks for the lattice's next frame on the
    /// shared tick, faster while the glow is still moving.
    fn pace(&mut self, lamp: Hsla, window: &mut Window, cx: &mut Context<Self>) {
        let target = match self.hovered {
            Some(_) => 1.,
            None => 0.,
        };
        self.glow += (target - self.glow) * EASE;
        if self.hovered.is_some() {
            self.lamp = mix(self.lamp, lamp, EASE);
        }
        let fading = (target - self.glow).abs() > SETTLED;
        if self.pacing.is_some() {
            return;
        }
        let ticks = match fading {
            true => FADE_TICKS,
            false => DRIFT_TICKS,
        };
        let timer = crate::shared::animation::next(ticks, cx);
        let handle = window.window_handle();
        self.pacing = Some(cx.spawn(async move |this, cx| {
            timer.await;
            if this
                .update(cx, |this, cx| {
                    this.pacing = None;
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            handle
                .update(cx, |_, window, _| window.on_next_frame(|_, _| {}))
                .ok();
        }));
    }

    /// What a provider's row says under its name, and whether it should read as a warning.
    fn provider_status(info: &ProviderInfo) -> (SharedString, bool) {
        if info.pending {
            (t!("login-row-checking"), false)
        } else if info.error.is_some() {
            (t!("login-row-failed"), true)
        } else if info.stored {
            match info.guest {
                true => (t!("login-row-guest"), false),
                false => (t!("login-row-signed-in"), false),
            }
        } else {
            (t!("login-row-signed-out"), false)
        }
    }

    /// A provider's logo clipped to a round disc, the size `size`.
    fn mark(slug: &str, size: Pixels, cx: &App) -> impl IntoElement {
        let mark = crate::shared::marks::ProviderMark::of(slug);
        let brand = mark.brand(cx);
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(size)
            .rounded_full()
            .overflow_hidden()
            .bg(brand.opacity(0.16))
            .child(
                svg()
                    .path(icons::path(mark.logo(cx)))
                    .size(size)
                    .text_color(brand),
            )
    }

    /// The button at the foot of the provider column: close the card and open the page that
    /// manages source plugins.
    fn manage_plugins(cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        div()
            .id("login-manage-plugins")
            .role(Role::Button)
            .aria_label(t!("login-manage-plugins"))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px(px(10.))
            .rounded(px(8.))
            .corner_smoothing(CORNER_SMOOTHING)
            .cursor_pointer()
            .text_size(theme.text(Text::Small))
            .text_color(theme.muted_foreground)
            .hover(move |style| style.bg(theme.secondary).text_color(theme.foreground))
            .on_click(cx.listener(|this, _, _, cx| {
                this.session
                    .update(cx, |session, cx| session.close_login(cx));
                navigate(Destination::Settings(SettingsPage::Providers), cx);
            }))
            .child(
                svg()
                    .path(icons::path("icons/layout-grid.svg"))
                    .size(px(15.))
                    .text_color(theme.muted_foreground),
            )
            .child(t!("login-manage-plugins"))
    }

    /// The providers as rows: a brand-tinted disc, the name and what the row is doing, with a
    /// bar in the provider's colour on the selected row. A highlight follows the pointer and
    /// selection between rows. When the window is narrow the rows scroll sideways above the tile.
    fn provider_rows(
        &mut self,
        providers: &[ProviderInfo],
        selected: Option<&str>,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let count = providers.len();
        if narrow {
            let rows = providers.iter().enumerate().map(|(index, info)| {
                let slug = info.slug.clone();
                let name = info.name.clone();
                let chosen = selected == Some(slug.as_ref());
                let brand = crate::shared::marks::ProviderMark::of(slug.as_ref()).brand(cx);
                let (status, warn) = Self::provider_status(info);
                let hovered = self.hovered.as_deref() == Some(slug.as_ref());
                div()
                    .id(SharedString::from(format!("login-{slug}")))
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("{name} · {status}")))
                    .aria_selected(chosen)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(count)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .corner_smoothing(CORNER_SMOOTHING)
                    .cursor_pointer()
                    .border_1()
                    .border_color(match chosen {
                        true => brand.opacity(0.45),
                        false => gpui::transparent_black().into(),
                    })
                    .when(chosen, |this| this.bg(brand.opacity(0.16)))
                    .when(!chosen && hovered, |this| this.bg(theme.secondary))
                    .when(!chosen, |this| {
                        this.hover(move |style| style.bg(theme.secondary))
                    })
                    .on_hover({
                        let slug = slug.clone();
                        cx.listener(move |this, inside: &bool, window, cx| {
                            this.hover(slug.as_ref(), *inside, window, cx)
                        })
                    })
                    .on_click(cx.listener({
                        let slug = slug.clone();
                        move |this, _, _, cx| this.choose_row(slug.as_ref(), cx)
                    }))
                    .child(Self::mark(slug.as_ref(), px(22.), cx))
                    .child(
                        div()
                            .text_size(theme.text(Text::Small))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(match warn {
                                true => theme.status_warning,
                                false => theme.foreground,
                            })
                            .child(name),
                    )
                    .into_any_element()
            });
            return div()
                .id("login-providers")
                .role(Role::List)
                .aria_label(t!("login-providers"))
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .overflow_x_scroll()
                .children(rows)
                .into_any_element();
        }

        let step = SIDE_ROW_H + SIDE_ROW_GAP;
        let top_of = |index: usize| index as f32 * step;
        let (lit, from, seq) = (self.side_lit, self.side_from, self.side_seq);
        let highlight = lit.map(|to| {
            let from = from.unwrap_or(to);
            let y0 = top_of(from);
            let y1 = top_of(to);
            let bar = div()
                .absolute()
                .left(px(0.))
                .top(px(y0))
                .w_full()
                .h(px(SIDE_ROW_H))
                .rounded(px(10.))
                .corner_smoothing(CORNER_SMOOTHING)
                .bg(theme.foreground.opacity(0.07))
                .backdrop_blur(px(12.))
                .backdrop_saturate(1.15)
                .border_1()
                .border_color(theme.foreground.opacity(0.06));
            if ui::motion::animates(cx) && from != to {
                bar.with_animation(
                    SharedString::from(format!("login-side-slide-{seq}")),
                    ui::motion::Motion::Base.animation(),
                    move |bar, t| bar.top(px(y0 + (y1 - y0) * t)),
                )
                .into_any_element()
            } else {
                bar.top(px(y1)).into_any_element()
            }
        });
        let rows = providers.iter().enumerate().map(|(index, info)| {
            let slug = info.slug.clone();
            let name = info.name.clone();
            let chosen = selected == Some(slug.as_ref());
            let brand = crate::shared::marks::ProviderMark::of(slug.as_ref()).brand(cx);
            let (status, warn) = Self::provider_status(info);
            let bright = chosen || self.hovered.as_deref() == Some(slug.as_ref());
            let signed_in = info.stored && !info.guest && info.error.is_none() && !info.pending;
            div()
                .id(SharedString::from(format!("login-{slug}")))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{name} · {status}")))
                .aria_selected(chosen)
                .aria_position_in_set(index + 1)
                .aria_size_of_set(count)
                .relative()
                .flex()
                .items_center()
                .gap_3()
                .w_full()
                .h(px(SIDE_ROW_H))
                .px(px(10.))
                .rounded(px(10.))
                .corner_smoothing(CORNER_SMOOTHING)
                .cursor_pointer()
                .on_hover({
                    let slug = slug.clone();
                    cx.listener(move |this, inside: &bool, window, cx| {
                        this.hover(slug.as_ref(), *inside, window, cx)
                    })
                })
                .on_click(cx.listener({
                    let slug = slug.clone();
                    move |this, _, _, cx| this.choose_row(slug.as_ref(), cx)
                }))
                .when(chosen, |this| {
                    let bar_h = SIDE_ROW_H * 0.38;
                    let bar_top = (SIDE_ROW_H - bar_h) / 2.;
                    this.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(bar_top))
                            .w(px(3.))
                            .h(px(bar_h))
                            .rounded_full()
                            .bg(brand),
                    )
                })
                .child(Self::mark(slug.as_ref(), px(30.), cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(theme.text(Text::Small))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(match bright {
                                    true => theme.foreground,
                                    false => theme.foreground.opacity(0.86),
                                })
                                .truncate()
                                .child(name),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .min_w_0()
                                .when(signed_in, |this| {
                                    this.child(
                                        div()
                                            .flex_none()
                                            .size(px(6.))
                                            .rounded_full()
                                            .bg(theme.status_success),
                                    )
                                })
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(theme.text(Text::Tiny))
                                        .text_color(match (warn, signed_in) {
                                            (true, _) => theme.status_warning,
                                            (false, _) => theme.muted_foreground,
                                        })
                                        .child(status),
                                ),
                        ),
                )
                .into_any_element()
        });
        div()
            .id("login-providers")
            .role(Role::List)
            .aria_label(t!("login-providers"))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div().relative().flex_1().min_h_0().w_full().child(
                    Scroller::new("login-providers-scroll", &self.scrollbar)
                        .fade_ends(FADE)
                        .size_full()
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .gap(px(SIDE_ROW_GAP))
                                .w_full()
                                .children(highlight)
                                .children(rows),
                        ),
                ),
            )
            .into_any_element()
    }

    fn guest_mode(&self, slug: &SharedString, pending: bool, cx: &mut Context<Self>) -> Button {
        Button::new("guest-mode")
            .label(t!("login-guest-use"))
            .icon("icons/hat-glasses.svg")
            .secondary()
            .corner_smoothing(CORNER_SMOOTHING)
            .disabled(pending)
            .on_click({
                let slug = slug.clone();
                cx.listener(move |this, _, _, cx| {
                    this.start(slug.as_ref(), SignIn::Anonymous, cx);
                })
            })
    }

    fn url_prompt(&self, url: String) -> impl IntoElement {
        Button::new("copy-login-url")
            .icon("icons/copy.svg")
            .label(t!("menu-copy-link"))
            .outline()
            .small()
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            })
    }

    /// The code a device sign-in is waiting on. Closing the dialog cancels the sign-in.
    fn code_prompt(&self, code: String, url: String, cx: &mut Context<Self>) -> impl IntoElement {
        Modal::new("login-code-prompt", t!("login-device-code", url = &url))
            .w(DIALOG)
            .close_button()
            .detail(t!("login-authorizing"))
            .child(device_code(code, cx))
            .action(
                Button::new("login-cancel-code")
                    .ghost()
                    .label(t!("common-cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.abandon(cx))),
            )
            .on_dismiss(cx.listener(|this, _, _, cx| this.abandon(cx)))
    }

    fn account_modal(&self, accounts: AccountChoices, cx: &mut Context<Self>) -> impl IntoElement {
        AccountPicker::new(accounts)
            .on_pick(cx.listener(|this, id: &SharedString, _, cx| {
                this.acted(cx);
                let id = id.to_string();
                this.session
                    .update(cx, |session, cx| session.submit_input(id, cx));
            }))
            .on_cancel(cx.listener(|this, _, _, cx| this.abandon(cx)))
    }

    fn verify_prompt(&self, kind: String, context: String, cx: &mut Context<Self>) -> AnyElement {
        let detail = verify_detail(&kind, &context);
        Modal::new("login-verify-prompt", t!("login-verify-title"))
            .w(DIALOG)
            .close_button()
            .detail(detail)
            .child(
                Form::new("login-verify-form")
                    .field(Field::new(&self.verify, cx).label(t!("login-verify-code")))
                    .on_submit(cx.listener(|this, _: &(), _, cx| {
                        this.submit_verify(cx);
                    })),
            )
            .action(
                Button::new("login-cancel-verify")
                    .ghost()
                    .label(t!("common-cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_prompt(cx))),
            )
            .action(
                Button::new("login-submit-verify")
                    .label(t!("login-verify-submit"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.submit_verify(cx))),
            )
            .on_dismiss(cx.listener(|this, _, _, cx| this.dismiss_prompt(cx)))
            .into_any_element()
    }

    fn submit_verify(&mut self, cx: &mut Context<Self>) {
        let code = self.verify.read(cx).text().trim().to_owned();
        if code.is_empty() {
            return;
        }
        self.verify.update(cx, |input, cx| input.set_text("", cx));
        self.session
            .update(cx, |session, cx| session.submit_input(code, cx));
    }

    fn secret_prompt(&self, provider: SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        CookiePrompt::new(provider.clone(), self.secret.clone())
            .on_submit(cx.listener(|this, _, _, cx| this.submit_secret(cx)))
            .on_cancel(cx.listener(|this, _, _, cx| this.abandon(cx)))
    }

    /// The title the card shows for a provider: the built-in name for Kugou, its plugin name
    /// for every other service.
    fn provider_title(slug: &str, name: &str) -> SharedString {
        match slug {
            "kugou" => t!("login-kugou-title"),
            _ => t!("login-provider-title", provider = name),
        }
    }

    fn method_tabs(
        &self,
        slug: &str,
        methods: &[SignIn],
        active: usize,
        from: usize,
        track_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let count = methods.len().max(1) as f32;
        let seg_w = (track_w - 2. * LOGIN_METHOD_PAD - (count - 1.) * LOGIN_METHOD_GAP) / count;
        let from_left = LOGIN_METHOD_PAD + from as f32 * (seg_w + LOGIN_METHOD_GAP);
        let to_left = LOGIN_METHOD_PAD + active as f32 * (seg_w + LOGIN_METHOD_GAP);
        let accent = provider_method_accent(slug, methods.get(active).unwrap_or(&SignIn::Qr), cx);
        let bar = div()
            .absolute()
            .top(px(LOGIN_METHOD_PAD))
            .left(px(from_left))
            .w(px(seg_w))
            .h(px(LOGIN_METHOD_H - 2. * LOGIN_METHOD_PAD))
            .rounded(px(8.))
            .corner_smoothing(CORNER_SMOOTHING)
            .bg(accent.opacity(0.16))
            .border_1()
            .border_color(accent.opacity(0.42));
        let indicator = if ui::motion::animates(cx) && from != active {
            bar.with_animation(
                SharedString::from(format!(
                    "login-method-slide-{slug}-{}",
                    self.login_slide_seq
                )),
                ui::motion::Motion::Base.animation(),
                move |bar, t| bar.left(px(from_left + (to_left - from_left) * t)),
            )
            .into_any_element()
        } else {
            bar.left(px(to_left)).into_any_element()
        };
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(LOGIN_METHOD_GAP))
            .w(px(track_w))
            .p(px(LOGIN_METHOD_PAD))
            .rounded(px(12.))
            .corner_smoothing(CORNER_SMOOTHING)
            .bg(theme.secondary.opacity(0.9))
            .border_1()
            .border_color(theme.border.opacity(0.8))
            .child(indicator)
            .children(
                methods.iter().enumerate().map(|(index, method)| {
                    self.method_tab(slug, index, method, active, seg_w, cx)
                }),
            )
            .into_any_element()
    }

    fn method_tab(
        &self,
        slug: &str,
        index: usize,
        method: &SignIn,
        active: usize,
        seg_w: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let selected = index == active;
        let (label, icon) = method.tab(slug);
        let accent = provider_method_accent(slug, method, cx);
        let chosen = method.clone();
        let owner = SharedString::from(slug);
        div()
            .id(SharedString::from(format!("{slug}-method-{index}")))
            .role(Role::Button)
            .aria_label(label.clone())
            .when(selected, |this| this.aria_selected(true))
            .w(px(seg_w))
            .h(px(LOGIN_METHOD_H - 2. * LOGIN_METHOD_PAD))
            .rounded(px(8.))
            .corner_smoothing(CORNER_SMOOTHING)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .overflow_hidden()
            .text_size(theme.text(Text::Small))
            .font_weight(FontWeight::MEDIUM)
            .text_color(match selected {
                true => theme.foreground,
                false => theme.muted_foreground,
            })
            .cursor_pointer()
            .when(!selected, |this| {
                this.hover(move |style| style.bg(theme.foreground.opacity(0.05)))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.provider_choose(owner.as_ref(), chosen.clone(), cx)
            }))
            .child(
                svg()
                    .path(icons::path(icon))
                    .size(px(LOGIN_METHOD_ICON))
                    .flex_none()
                    .text_color(match selected {
                        true => accent,
                        false => theme.muted_foreground,
                    }),
            )
            .child(div().min_w_0().truncate().child(label))
            .into_any_element()
    }

    fn provider_choose(&mut self, slug: &str, method: SignIn, cx: &mut Context<Self>) {
        let current = self.session.read(cx).login_method().cloned();
        let same = current.as_ref() == Some(&method);
        let refreshes = matches!(method, SignIn::Qr | SignIn::Qq | SignIn::WeChat);
        let (pending, retrying) = {
            let state = self.session.read(cx).state();
            (
                matches!(state, SessionState::Authorizing(_)),
                matches!(state, SessionState::Failed(_) | SessionState::Offline(_)),
            )
        };
        if same && !refreshes && !retrying && pending {
            return;
        }
        let methods = self
            .session
            .read(cx)
            .providers()
            .find(|info| info.slug.as_ref() == slug)
            .map(|info| card_methods(&info.options))
            .unwrap_or_default();
        let from = current
            .as_ref()
            .and_then(|current| methods.iter().position(|method| method == current))
            .unwrap_or(0);
        let to = methods
            .iter()
            .position(|candidate| candidate == &method)
            .unwrap_or(from);
        if from != to {
            self.login_slide_from = from;
            self.login_slide_seq = self.login_slide_seq.wrapping_add(1);
        }
        self.phone_error = None;
        self.code_error = None;
        self.username_error = None;
        self.password_error = None;
        self.reset_phone(cx);
        self.reset_password(cx);
        let slug = slug.to_owned();
        self.session
            .update(cx, |session, cx| session.switch_sign_in(&slug, method, cx));
    }

    fn qr_confirming(hint: Option<&str>) -> bool {
        hint.is_some_and(|hint| {
            let lower = hint.to_ascii_lowercase();
            lower.contains("confirm") || hint.contains("确认")
        })
    }

    fn provider_hint(
        &self,
        slug: &str,
        name: &str,
        method: &SignIn,
        hint: Option<String>,
    ) -> SharedString {
        let confirming = Self::qr_confirming(hint.as_deref());
        match (confirming, method, slug) {
            (true, _, _) => t!("login-kugou-qr-confirm").to_string().into(),
            (false, SignIn::Qq, _) => t!("login-kugou-qr-qq").to_string().into(),
            (false, SignIn::WeChat, _) => t!("login-kugou-qr-wechat").to_string().into(),
            (false, _, "kugou") => t!("login-kugou-qr-kugou").to_string().into(),
            (false, _, "netease") => t!("login-qr-scan").to_string().into(),
            _ => t!("login-provider-qr-scan", provider = name)
                .to_string()
                .into(),
        }
    }

    /// The phone number and code fields, without their heading or submit button; the card's
    /// message column brings those.
    fn phone_form(&self, slug: &str, cx: &mut Context<Self>) -> AnyElement {
        let seconds = self.phone_cooldown.unwrap_or(0);
        let send_label = match seconds {
            0 => t!("login-phone-send"),
            seconds => t!("login-phone-retry", seconds = seconds),
        };
        let send = Button::new(SharedString::from(format!("{slug}-send-phone-code")))
            .label(send_label)
            .secondary()
            .disabled(seconds > 0)
            .on_click(cx.listener(|this, _, _, cx| this.send_phone_code(cx)));
        let form = Form::new(SharedString::from(format!("{slug}-phone-form")))
            .field(
                Field::new(&self.phone, cx)
                    .label(t!("login-phone-number"))
                    .error(self.phone_error.clone()),
            )
            .field(
                Field::new(&self.code, cx)
                    .label(t!("login-phone-code"))
                    .error(self.code_error.clone())
                    .end(send),
            )
            .on_submit(cx.listener(|this, _: &(), _, cx| this.submit_phone(cx)));
        div().w_full().child(form).into_any_element()
    }

    /// The QR code on the white square, from a picture the platform minted or by encoding the
    /// text ourselves.
    fn qr_art(url: &str) -> AnyElement {
        match QrPicture::new(url) {
            Some(picture) => picture
                .width(px(QR_PX))
                .rounded(px(12.))
                .into_any_element(),
            None => Qr::new(url.to_owned())
                .size(px(QR_PX))
                .rounded(px(12.))
                .into_any_element(),
        }
    }

    /// The colour of icons and words painted on a solid brand surface.
    fn on_brand(brand: Hsla, theme: &ui::Theme) -> Hsla {
        match brand.l > 0.68 {
            true => theme.background,
            false => gpui::white(),
        }
    }

    /// The picture side of the card: a round disc for the welcome, phone and failure scenes,
    /// the provider's spinner while connecting, and the QR code on white. Once the code is
    /// scanned the brand colour grows over the tile around a phone, and while the account is
    /// read it turns into the account mark with a turning arc.
    fn tile(
        &self,
        scene: &Scene,
        selected: Option<&ProviderInfo>,
        brand: Option<Hsla>,
        scene_t: f32,
        scene_age: f32,
        time: f32,
        animates: bool,
        cx: &App,
    ) -> AnyElement {
        let theme = *cx.theme();
        let brand = brand.unwrap_or(theme.foreground);
        let ease = match animates {
            true => ui::ease_out_cubic(scene_t.clamp(0., 1.)),
            false => 1.,
        };
        let on_brand = Self::on_brand(brand, &theme);
        let disc = |bg: Hsla, icon: &'static str, color: Hsla| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(88.))
                .rounded_full()
                .bg(bg)
                .child(
                    svg()
                        .path(icons::path(icon))
                        .size(px(36.))
                        .text_color(color),
                )
        };

        if let Scene::Code {
            url,
            confirming: true,
            ..
        } = scene
        {
            let age = match animates {
                true => scene_age,
                false => 10.,
            };
            let source_opacity = 1. - part_f(age, 0., 0.11, ui::ease_in_out_cubic);
            let cover = part_f(age, 0., 0.42, ui::ease_in_out_cubic);
            let disc_t = part_f(age, 0.18, 0.46, ui::ease_out_cubic);
            let phone_t = part_f(age, 0.20, 0.46, ui::ease_out_cubic);
            let ring_strength = part_f(age, 0.45, 0.65, ui::ease_out_cubic);
            let grown = TILE * 0.5 * cover;
            let cover_size = TILE * cover;
            let cover_radius = mix_f(grown, 12., cover);
            let cover_offset = (TILE - cover_size) / 2.;
            let mut rings: Vec<AnyElement> = Vec::new();
            for offset in [0.0f32, 0.5] {
                let phase = (time / 1.8 + offset).fract();
                let at = ui::ease_out_cubic(phase);
                let radius = mix_f(44., 94., at);
                let opacity = ring_strength * (1. - phase) * 0.5;
                rings.push(
                    div()
                        .absolute()
                        .left(px((TILE / 2.) - radius))
                        .top(px((TILE / 2.) - radius))
                        .size(px(radius * 2.))
                        .rounded_full()
                        .border_1()
                        .border_color(on_brand.opacity(opacity))
                        .into_any_element(),
                );
            }
            let center = |content: AnyElement| {
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(content)
                    .into_any_element()
            };
            let disc_el = center(
                div()
                    .size(px(88.))
                    .rounded_full()
                    .bg(on_brand.opacity(0.13))
                    .opacity(disc_t)
                    .when(disc_t < 1. && animates, |this| {
                        this.layer_scale(0.8 + 0.2 * disc_t)
                    })
                    .into_any_element(),
            );
            let phone_el = center(
                div()
                    .opacity(phone_t)
                    .when(phone_t < 1. && animates, |this| {
                        this.layer_scale(0.86 + 0.14 * phone_t)
                    })
                    .child(
                        svg()
                            .path(icons::path("icons/smartphone.svg"))
                            .size(px(36.))
                            .text_color(on_brand),
                    )
                    .into_any_element(),
            );
            let tile = div()
                .relative()
                .flex_none()
                .size(px(TILE))
                .rounded(px(16.))
                .corner_smoothing(CORNER_SMOOTHING)
                .overflow_hidden()
                .bg(theme.secondary.opacity(0.45))
                .when(source_opacity > 0., |this| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(0.))
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(source_opacity)
                            .child(
                                div()
                                    .absolute()
                                    .left(px(0.))
                                    .top(px(0.))
                                    .size_full()
                                    .rounded(px(16.))
                                    .corner_smoothing(CORNER_SMOOTHING)
                                    .bg(gpui::white()),
                            )
                            .child(Self::qr_art(url.as_str())),
                    )
                })
                .when(cover > 0., |this| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(cover_offset))
                            .top(px(cover_offset))
                            .size(px(cover_size))
                            .rounded(px(cover_radius))
                            .corner_smoothing(CORNER_SMOOTHING)
                            .bg(brand),
                    )
                })
                .when(ring_strength > 0., |this| this.children(rings))
                .child(disc_el)
                .child(phone_el);
            return tile.into_any_element();
        }

        if matches!(scene, Scene::Reading) {
            let arc = svg()
                .path(icons::path("icons/loader-circle.svg"))
                .size(px(118.))
                .text_color(on_brand.opacity(0.88));
            let arc = match animates {
                true => arc
                    .with_animation(
                        "login-reading-arc",
                        Animation::new(Duration::from_millis(1200)).repeat_synced(),
                        |arc, turned| {
                            arc.with_transformation(Transformation::rotate(percentage(turned)))
                        },
                    )
                    .into_any_element(),
                false => arc.into_any_element(),
            };
            return div()
                .relative()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(TILE))
                .rounded(px(16.))
                .corner_smoothing(CORNER_SMOOTHING)
                .overflow_hidden()
                .bg(brand)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(88.))
                        .rounded_full()
                        .bg(on_brand.opacity(0.13))
                        .child(
                            svg()
                                .path(icons::path("icons/user.svg"))
                                .size(px(36.))
                                .text_color(on_brand),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px((TILE - 118.) / 2.))
                        .top(px((TILE - 118.) / 2.))
                        .child(arc),
                )
                .into_any_element();
        }

        let content: AnyElement = match scene {
            Scene::Welcome => disc(
                theme.secondary,
                "icons/user.svg",
                theme.foreground.opacity(0.62),
            )
            .into_any_element(),
            Scene::Connecting => {
                let mark = selected
                    .map(|info| crate::shared::marks::ProviderMark::of(info.slug.as_ref()))
                    .map(|mark| mark.logo(cx));
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(64.))
                    .when_some(mark, |this, logo| {
                        this.child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(0.))
                                .child(
                                    Spinner::new("login-tile-spinner")
                                        .size(px(64.))
                                        .text_color(brand),
                                ),
                        )
                        .child(svg().path(icons::path(logo)).size(px(26.)).text_color(brand))
                    })
                    .into_any_element()
            }
            Scene::Code { url, .. } => Self::qr_art(url.as_str()),
            Scene::Phone => disc(
                theme.secondary,
                "icons/smartphone.svg",
                theme.foreground.opacity(0.72),
            )
            .into_any_element(),
            Scene::Reading => div().into_any_element(),
            Scene::Failed(failure) => {
                let offline = failure.offline();
                let color = match offline {
                    true => theme.status_warning,
                    false => theme.danger,
                };
                disc(
                    color.opacity(0.14),
                    match offline {
                        true => "icons/wifi-off.svg",
                        false => "icons/circle-alert.svg",
                    },
                    color,
                )
                .into_any_element()
            }
        };
        let white_tile = matches!(scene, Scene::Code { .. });
        let popping = animates && scene_t < 1.;
        let scale = 0.94 + 0.06 * ease;
        let shift = match scene {
            Scene::Code { .. } => 10. * (1. - ease),
            _ => 0.,
        };
        let tile = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(TILE))
            .rounded(px(16.))
            .corner_smoothing(CORNER_SMOOTHING)
            .border_1()
            .when(white_tile, |this| {
                this.bg(gpui::white()).border_color(gpui::white())
            })
            .when(!white_tile, |this| {
                this.bg(theme.secondary.opacity(0.45))
                    .border_color(theme.border.opacity(0.8))
            })
            .child(content);
        match popping {
            true => tile
                .opacity(ease)
                .layer_scale(scale)
                .layer_translate(point(px(-shift), px(-shift)))
                .into_any_element(),
            false => tile.into_any_element(),
        }
    }

    /// The rings that spread out from the tile while a QR code waits for a scan. They sit behind
    /// the card's content, centred on the tile when the card is at its resting height.
    fn rings(brand: Hsla, elapsed: f32, animates: bool) -> AnyElement {
        let center_x = BODY_PAD + TILE / 2.;
        let center_y = (CARD_MIN_H + HEADER_H) / 2.;
        let mut children: Vec<AnyElement> = Vec::new();
        let mut push = |diameter: f32, opacity: f32| {
            children.push(
                div()
                    .absolute()
                    .left(px(-diameter / 2.))
                    .top(px(-diameter / 2.))
                    .size(px(diameter))
                    .rounded_full()
                    .border_1()
                    .border_color(brand.opacity(opacity))
                    .into_any_element(),
            );
        };
        match animates {
            true => {
                for index in 0..3 {
                    let phase = (elapsed / RING_SPAN + index as f32 / 3.).fract();
                    let scale = 1. + 3.5 * phase;
                    let opacity = match phase < 0.1 {
                        true => phase / 0.1 * 0.5,
                        false => (1. - phase) * 0.5,
                    };
                    push(RING * scale, opacity);
                }
            }
            false => {
                for (scale, opacity) in [(1.9, 0.2), (2.8, 0.12), (3.7, 0.06)] {
                    push(RING * scale, opacity);
                }
            }
        }
        div()
            .absolute()
            .left(px(center_x))
            .top(px(center_y))
            .size(px(0.))
            .children(children)
            .into_any_element()
    }

    /// The provider-tinted wash in the card's top-right corner, fading in when the provider
    /// changes.
    fn tint(slug: &str, brand: Hsla, animates: bool) -> AnyElement {
        let wash = div()
            .absolute()
            .right(px(-70.))
            .top(px(-110.))
            .size(px(360.))
            .rounded_full()
            .bg(brand.opacity(0.30))
            .blur(px(72.));
        let element = div().absolute().left(px(0.)).top(px(0.)).size_full().child(wash);
        match animates {
            true => element
                .with_animation(
                    SharedString::from(format!("login-tint-{slug}")),
                    ui::motion::Motion::Slow.animation(),
                    |element, t| element.opacity(t),
                )
                .into_any_element(),
            false => element.opacity(1.).into_any_element(),
        }
    }

    /// The provider wash and waiting rings painted behind the content pane.
    fn underlay(
        selected: Option<&ProviderInfo>,
        brand: Option<Hsla>,
        animates: bool,
        rings_shown: bool,
        ring_brand: Hsla,
        time: f32,
    ) -> AnyElement {
        div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .size_full()
            .when_some(selected.zip(brand), |this, (info, brand)| {
                this.child(Self::tint(info.slug.as_ref(), brand, animates))
            })
            .when(rings_shown, |this| {
                this.child(Self::rings(ring_brand, time, animates))
            })
            .into_any_element()
    }

    /// The step marks under a sign-in message: a connector and circle for each step, filled
    /// behind the current one, with a ping spreading out of the step the login is on.
    fn step_marks(
        marks: &[Step],
        current: usize,
        brand: Hsla,
        elapsed: f32,
        animates: bool,
        cx: &App,
    ) -> AnyElement {
        let theme = *cx.theme();
        let mut items: Vec<AnyElement> = Vec::new();
        for (index, step) in marks.iter().enumerate() {
            if index > 0 {
                let done = index <= current;
                let fill = div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .h_full()
                    .rounded_full()
                    .bg(brand);
                let connector = div()
                    .relative()
                    .w(px(STEP_LINE))
                    .h(px(2.))
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(0.))
                            .w_full()
                            .h_full()
                            .rounded_full()
                            .bg(theme.border.opacity(0.9)),
                    )
                    .when(done, |this| {
                        this.child(match animates {
                            true => fill
                                .with_animation(
                                    SharedString::from(format!("login-step-line-{index}")),
                                    ui::motion::Motion::Slow.animation(),
                                    |line, t| line.w(px(STEP_LINE * t)),
                                )
                                .into_any_element(),
                            false => fill.w(px(STEP_LINE)).into_any_element(),
                        })
                    });
                items.push(connector.into_any_element());
            }
            let done = index < current;
            let active = index == current;
            let icon_color = match (done, active) {
                (true, _) => gpui::white(),
                (false, true) => brand,
                (false, false) => theme.muted_foreground.opacity(0.7),
            };
            let circle = div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(STEP_PX))
                .rounded_full()
                .border_1()
                .when(done, |this| this.bg(brand).border_color(brand))
                .when(!done && active, |this| {
                    this.bg(theme.background).border_2().border_color(brand)
                })
                .when(!done && !active, |this| this.border_color(theme.border))
                .child(
                    svg()
                        .path(icons::path(step.icon()))
                        .size(px(12.))
                        .text_color(icon_color),
                );
            if active && animates {
                let phase = (elapsed / PING_SPAN).fract();
                let diameter = STEP_PX * (1. + 0.75 * phase);
                let opacity = 0.7 * (1. - phase);
                items.push(
                    div()
                        .relative()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(STEP_PX))
                        .child(
                            div()
                                .absolute()
                                .left(px((STEP_PX - diameter) / 2.))
                                .top(px((STEP_PX - diameter) / 2.))
                                .size(px(diameter))
                                .rounded_full()
                                .border_1()
                                .border_color(brand.opacity(opacity)),
                        )
                        .child(circle)
                        .into_any_element(),
                );
            } else {
                items.push(circle.into_any_element());
            }
        }
        div()
            .flex()
            .flex_none()
            .items_center()
            .children(items)
            .into_any_element()
    }
}

impl Render for LoginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let viewport = window.viewport_size();
        let outer_pad = theme.metrics.pad;
        let narrow = !Chrome::window_room(window).fits(Room::Wide);
        let card_w = match narrow {
            true => (viewport.width.as_f32() - 2. * outer_pad.as_f32()).max(320.),
            false => (viewport.width.as_f32() - 2. * outer_pad.as_f32())
                .min(CARD_W)
                .max(320.),
        };
        let state = self.session.read(cx).state().clone();
        let pending = self.session.read(cx).is_pending();
        let providers: Vec<ProviderInfo> = self.session.read(cx).providers().collect();
        let login_slug = self.session.read(cx).login_slug().map(str::to_owned);
        let selected = login_slug
            .as_deref()
            .and_then(|slug| providers.iter().find(|info| info.slug.as_ref() == slug));
        let selected_slug = selected.map(|info| info.slug.clone());
        let selected_name = selected.map(|info| info.name.clone());
        let methods = selected
            .map(|info| card_methods(&info.options))
            .unwrap_or_default();
        let method = self
            .session
            .read(cx)
            .login_method()
            .cloned()
            .filter(|method| methods.contains(method))
            .or_else(|| methods.first().cloned());
        let guest = providers
            .iter()
            .filter(|info| {
                info.options
                    .iter()
                    .any(|option| matches!(option, SignIn::Anonymous))
            })
            .map(|info| info.slug.clone())
            .next();
        let manual_secret = self.manual_secret.clone().filter(|_| {
            matches!(
                &state,
                SessionState::Authorizing(Some(SignInPrompt::Secret))
            )
        });
        let status: SharedString = match &state {
            SessionState::SignedOut
            | SessionState::Offline(_)
            | SessionState::Failed(_)
            | SessionState::Authorizing(Some(SignInPrompt::Accounts(_))) => {
                t!("login-welcome-detail")
            }
            SessionState::Restoring => t!("login-restoring"),
            SessionState::Authorizing(_) => t!("login-authorizing"),
            SessionState::SignedIn(profile) => t!("login-signed-in", name = &profile.display_name),
        };
        let prompt = match &state {
            SessionState::Authorizing(prompt) => prompt.clone(),
            _ => None,
        };
        let accounts = match &prompt {
            Some(SignInPrompt::Accounts(accounts)) => Some(accounts.clone()),
            _ => None,
        };
        let code = match &prompt {
            Some(SignInPrompt::Code { code, url }) => Some((code.clone(), url.clone())),
            _ => None,
        };
        let url_prompt_url = match &prompt {
            Some(SignInPrompt::Url(url)) => Some(url.clone()),
            _ => None,
        };
        let qr_prompt = match &prompt {
            Some(SignInPrompt::Qr { url, hint }) => Some((url.clone(), hint.clone())),
            _ => None,
        };
        let phone_prompt = match &prompt {
            Some(SignInPrompt::Phone { notice }) => Some(notice.clone()),
            _ => None,
        };
        let password_prompt = match &prompt {
            Some(SignInPrompt::Password { notice }) => Some(notice.clone()),
            _ => None,
        };
        let verify_prompt = match &prompt {
            Some(SignInPrompt::Verify { kind, context }) => Some((kind.clone(), context.clone())),
            _ => None,
        };
        let reading = matches!(&prompt, Some(SignInPrompt::Reading));
        let state_failure = match &state {
            SessionState::Failed(failure) => Some(failure.clone()),
            _ => None,
        };
        let selected_failure =
            state_failure.clone().or_else(|| selected.and_then(|info| info.error.clone()));
        let any_failure = state_failure.or_else(|| providers.iter().find_map(|info| info.error.clone()));

        let qr_scene = match (&method, &qr_prompt) {
            (Some(method), Some((url, hint)))
                if matches!(method, SignIn::Qr | SignIn::Qq | SignIn::WeChat) =>
            {
                Some((
                    url.clone(),
                    hint.clone(),
                    Self::qr_confirming(hint.as_deref()),
                ))
            }
            _ => None,
        };
        let phone_scene = matches!((&method, &phone_prompt), (Some(SignIn::Phone), Some(_)));
        let scene = match (selected, &selected_failure, &method) {
            (None, _, _) => Scene::Welcome,
            (Some(_), Some(failure), _) => Scene::Failed(failure.clone()),
            (Some(_), None, _) if reading => Scene::Reading,
            (Some(_), None, Some(_)) => match qr_scene.clone() {
                Some((url, hint, confirming)) => Scene::Code {
                    url,
                    hint,
                    confirming,
                },
                None if phone_scene => Scene::Phone,
                None => Scene::Connecting,
            },
            _ => Scene::Connecting,
        };
        let method_key = match &method {
            Some(SignIn::Qr) => "qr",
            Some(SignIn::Phone) => "phone",
            Some(SignIn::Qq) => "qq",
            Some(SignIn::WeChat) => "wechat",
            Some(SignIn::Password) => "password",
            Some(SignIn::Secret) => "secret",
            Some(SignIn::Anonymous) => "anonymous",
            Some(SignIn::Path(_)) => "path",
            Some(SignIn::Default) | None => "default",
        };
        let scene_key: String = match &scene {
            Scene::Welcome => "welcome".to_owned(),
            Scene::Connecting => format!(
                "connecting:{}:{method_key}",
                selected_slug.as_deref().unwrap_or("")
            ),
            Scene::Code { url, confirming, .. } => format!(
                "code:{}:{method_key}:{confirming}:{url}",
                selected_slug.as_deref().unwrap_or("")
            ),
            Scene::Phone => format!("phone:{}", selected_slug.as_deref().unwrap_or("")),
            Scene::Reading => format!(
                "reading:{}:{method_key}",
                selected_slug.as_deref().unwrap_or("")
            ),
            Scene::Failed(failure) => format!(
                "failed:{}:{}",
                selected_slug.as_deref().unwrap_or(""),
                failure.summary
            ),
        };
        let now = Instant::now();
        if now.duration_since(self.last_render) > Duration::from_millis(500) {
            self.entered_at = now;
        }
        self.last_render = now;
        if self.scene_key != scene_key {
            self.scene_key = scene_key;
            self.scene_at = now;
        }
        let animates = ui::motion::animates(cx);
        let progress = |since: Instant, span: Duration| -> f32 {
            match animates {
                true => (since.elapsed().as_secs_f32() / span.as_secs_f32().max(f32::EPSILON))
                    .clamp(0., 1.),
                false => 1.,
            }
        };
        let enter_t = progress(self.entered_at, ui::motion::Motion::Base.span());
        let scene_t = progress(self.scene_at, ui::motion::Motion::Base.span());
        let scene_age = match animates {
            true => self.scene_at.elapsed().as_secs_f32(),
            false => 10.,
        };

        let lamp = match &self.hovered {
            Some(slug) => crate::shared::marks::ProviderMark::of(slug.as_ref()).brand(cx),
            None => self.lamp,
        };
        match animates {
            true => self.pace(lamp, window, cx),
            false => {
                self.glow = f32::from(u8::from(self.hovered.is_some()));
                self.lamp = lamp;
            }
        }
        let time = match animates {
            true => self.started.elapsed().as_secs_f32(),
            false => 0.,
        };

        let selected_index = selected.and_then(|info| {
            providers
                .iter()
                .position(|row| row.slug == info.slug)
        });
        let hovered_index = self.hovered.as_deref().and_then(|slug| {
            providers
                .iter()
                .position(|row| row.slug.as_ref() == slug)
        });
        let lit_index = hovered_index.or(selected_index);
        if self.side_lit != lit_index {
            self.side_from = self.side_lit;
            self.side_lit = lit_index;
            self.side_seq = self.side_seq.wrapping_add(1);
        }

        let brand = selected.map(|info| {
            crate::shared::marks::ProviderMark::of(info.slug.as_ref()).brand(cx)
        });
        let primary_brand = brand.unwrap_or(theme.primary);
        let message_w = match narrow {
            true => card_w - 2. * BODY_PAD,
            false => card_w - SIDE_W - 2. * BODY_PAD - TILE - BODY_PAD,
        }
        .max(180.);

        let mut headline: Option<SharedString> = None;
        let mut note: Option<SharedString> = None;
        let mut content: Option<AnyElement> = None;
        let mut actions: Vec<AnyElement> = Vec::new();
        let mut steps: Option<([Step; 3], usize)> = None;
        match &scene {
            Scene::Welcome => {
                headline = Some(t!("login-welcome-title"));
                note = Some(status);
                if let Some(failure) = any_failure {
                    content = Some(
                        div()
                            .w_full()
                            .child(crate::shared::trouble::trouble(failure, false))
                            .into_any_element(),
                    );
                }
                if let Some(slug) = guest {
                    actions.push(self.guest_mode(&slug, pending, cx).into_any_element());
                }
            }
            Scene::Connecting => {
                let slug = selected_slug.clone().unwrap_or_default();
                let name = selected_name.clone().unwrap_or_default();
                headline = Some(Self::provider_title(slug.as_str(), name.as_ref()));
                note = Some(t!("login-provider-connecting", provider = name.as_ref()));
                if let Some(url) = url_prompt_url {
                    actions.push(self.url_prompt(url).into_any_element());
                }
                if !pending {
                    if let Some(owner) = selected_slug.clone() {
                        actions.push(
                            Button::new(SharedString::from(format!("{owner}-login-retry")))
                                .label(t!("login-kugou-retry"))
                                .primary()
                                .corner_smoothing(CORNER_SMOOTHING)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.choose_row(owner.as_ref(), cx)
                                }))
                                .into_any_element(),
                        );
                    }
                }
                steps = Some((STEPS, 0));
            }
            Scene::Code {
                hint,
                confirming: false,
                ..
            } => {
                let slug = selected_slug.clone().unwrap_or_default();
                let name = selected_name.clone().unwrap_or_default();
                let chosen_method = method.clone().unwrap_or(SignIn::Qr);
                headline = Some(self.provider_hint(
                    slug.as_str(),
                    name.as_ref(),
                    &chosen_method,
                    hint.clone(),
                ));
                note = Some(t!("login-qr-note"));
                if let Some(owner) = selected_slug.clone() {
                    let chosen = method.clone().unwrap_or(SignIn::Qr);
                    actions.push(
                        Button::new(SharedString::from(format!("{owner}-login-refresh")))
                            .icon("icons/refresh-cw.svg")
                            .label(t!("login-kugou-refresh"))
                            .secondary()
                            .small()
                            .corner_smoothing(CORNER_SMOOTHING)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.provider_choose(owner.as_ref(), chosen.clone(), cx)
                            }))
                            .into_any_element(),
                    );
                }
                steps = Some((STEPS, 0));
            }
            Scene::Code {
                confirming: true, ..
            } => {
                headline = Some(t!("login-qr-scanned"));
                steps = Some((STEPS, 1));
            }
            Scene::Reading => {
                headline = Some(t!("login-reading-account"));
                steps = Some((STEPS, 2));
            }
            Scene::Phone => {
                let slug = selected_slug.clone().unwrap_or_default();
                headline = Some(t!("login-phone-title"));
                note = Some(match self.phone_sent_to.is_some() {
                    true => t!("login-phone-sent"),
                    false => t!("login-kugou-phone-hint"),
                });
                content = Some(self.phone_form(slug.as_str(), cx));
                let can_submit = self.phone_ready(cx);
                actions.push(
                    Button::new(SharedString::from(format!("{slug}-submit-phone")))
                        .label(t!("login-phone-submit"))
                        .primary()
                        .corner_smoothing(CORNER_SMOOTHING)
                        .disabled(!can_submit)
                        .on_click(cx.listener(|this, _, _, cx| this.submit_phone(cx)))
                        .into_any_element(),
                );
            }
            Scene::Failed(failure) => {
                content = Some(
                    div()
                        .w_full()
                        .child(crate::shared::trouble::trouble(failure.clone(), false))
                        .into_any_element(),
                );
                if let Some(owner) = selected_slug.clone() {
                    actions.push(
                        Button::new(SharedString::from(format!("{owner}-login-retry")))
                            .label(t!("login-kugou-retry"))
                            .primary()
                            .corner_smoothing(CORNER_SMOOTHING)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.choose_row(owner.as_ref(), cx)
                            }))
                            .into_any_element(),
                    );
                }
            }
        }

        let hide_tabs = matches!(
            &scene,
            Scene::Code {
                confirming: true,
                ..
            } | Scene::Reading
        );
        let tabs = match (selected_slug.as_deref(), methods.len(), hide_tabs) {
            (Some(slug), len, false) if len > 1 => {
                let active = methods
                    .iter()
                    .position(|candidate| Some(candidate) == method.as_ref())
                    .unwrap_or(0);
                let from = match self.login_slide_seq {
                    0 => active,
                    _ => self.login_slide_from.min(len.saturating_sub(1)),
                };
                Some(self.method_tabs(slug, &methods, active, from, message_w, cx))
            }
            _ => None,
        };

        let code_shown = matches!(scene, Scene::Code { .. });
        let phone_shown = matches!(scene, Scene::Phone);
        let rings_shown = !narrow && matches!(scene, Scene::Code { confirming: false, .. });
        let step_marks_el = steps.map(|(marks, current)| {
            Self::step_marks(&marks, current, primary_brand, time, animates, cx)
        });
        let tile_el = self.tile(&scene, selected, brand, scene_t, scene_age, time, animates, cx);
        let scene_ease = match animates {
            true => ui::ease_out_cubic(scene_t.clamp(0., 1.)),
            false => 1.,
        };
        let scene_shift = match animates {
            true => 4. * (1. - scene_ease),
            false => 0.,
        };
        let message = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .when(!narrow, |this| this.min_h(px(TILE)))
            .when_some(tabs, |this, tabs| this.child(div().mb(px(12.)).child(tabs)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .opacity(scene_ease)
                    .mt(px(scene_shift))
                    .when_some(headline, |this, headline| {
                        this.child(
                            div()
                                .text_size(theme.text(Text::Large))
                                .font_weight(FontWeight::SEMIBOLD)
                                .line_height(relative(1.25))
                                .child(headline),
                        )
                    })
                    .when_some(note, |this, note| {
                        this.child(
                            div()
                                .mt(px(6.))
                                .text_size(theme.text(Text::Small))
                                .line_height(relative(1.45))
                                .text_color(theme.muted_foreground)
                                .child(note),
                        )
                    })
                    .when_some(content, |this, content| {
                        this.child(div().mt(px(12.)).w_full().child(content))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .mt(px(16.))
                    .min_h(px(STEP_PX))
                    .children(actions)
                    .when_some(step_marks_el, |this, marks| {
                        this.child(div().ml_auto().child(marks))
                    }),
            );

        let close = Button::new("login-close")
            .ghost()
            .small()
            .corner_smoothing(CORNER_SMOOTHING)
            .icon("icons/x.svg")
            .tooltip("common-close")
            .on_click(cx.listener(|this, _, _, cx| {
                this.session
                    .update(cx, |session, cx| session.close_login(cx));
            }));
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(HEADER_H))
            .px(px(BODY_PAD))
            .when_some(selected, |this, info| {
                this.child(Self::mark(info.slug.as_ref(), px(24.), cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme.text(Text::Heading))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(match selected {
                        Some(info) => t!("login-to-provider", provider = info.name.as_ref()),
                        None => t!("login-title"),
                    }),
            )
            .child(close);

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let radius = crate::chrome::window_radius(Wisp::global(cx).settings.read(cx), cx, window);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let radius: Option<Pixels> = None;

        let card = div()
            .relative()
            .flex()
            .flex_col()
            .w(px(card_w))
            .min_h(px(CARD_MIN_H))
            .max_h_full()
            .rounded(ui::corners(theme.radius))
            .corner_smoothing(CORNER_SMOOTHING)
            .border_1()
            .border_color(theme.border.opacity(0.75))
            .backdrop_blur(FROST)
            .shadow_lg()
            .overflow_hidden();
        let card = match narrow {
            true => card
                .bg(theme.background.opacity(0.76))
                .child(Self::underlay(
                    selected,
                    brand,
                    animates,
                    false,
                    primary_brand,
                    time,
                ))
                .child(header)
                .child(
                    div()
                        .px(px(BODY_PAD))
                        .pt(px(4.))
                        .pb(px(12.))
                        .child(self.provider_rows(
                            &providers,
                            selected_slug.as_deref(),
                            true,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(20.))
                        .px(px(BODY_PAD))
                        .pb(px(BODY_PAD))
                        .child(tile_el)
                        .child(message.w_full()),
                ),
            false => {
                let sidebar = div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .self_stretch()
                    .w(px(SIDE_W))
                    .p(px(SIDE_PAD))
                    .gap(px(6.))
                    .bg(theme.sidebar.opacity(0.26))
                    .backdrop_blur(SIDE_FROST)
                    .backdrop_saturate(1.3)
                    .border_r_1()
                    .border_color(theme.border.opacity(0.6))
                    .child(self.provider_rows(
                        &providers,
                        selected_slug.as_deref(),
                        false,
                        cx,
                    ))
                    .child(Self::manage_plugins(cx));
                let pane = div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .self_stretch()
                    .overflow_hidden()
                    .bg(theme.background.opacity(0.56))
                    .child(Self::underlay(
                        selected,
                        brand,
                        animates,
                        rings_shown,
                        primary_brand,
                        time,
                    ))
                    .child(header)
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .gap(px(BODY_PAD))
                            .px(px(BODY_PAD))
                            .py(px(12.))
                            .child(tile_el)
                            .child(message),
                    );
                card.bg(theme.background.opacity(0.22))
                    .flex_row()
                    .child(sidebar)
                    .child(pane)
            }
        };
        let card = match animates && enter_t < 1. {
            true => {
                let enter_ease = ui::ease_out_cubic(enter_t.clamp(0., 1.));
                card.opacity(enter_ease)
                    .layer_scale(0.94 + 0.06 * enter_ease)
                    .into_any_element()
            }
            false => card.into_any_element(),
        };

        if animates && (enter_t < 1. || scene_t < 1. || steps.is_some() || rings_shown) {
            window.request_animation_frame();
        }

        let backdrop = Lattice::new(POOLS.map(|(h, s, l, a)| hsla(h, s, l, a)))
            .stage(Hsla {
                a: 1.,
                ..theme.background
            })
            .lamp(self.lamp)
            .glow(self.glow_at, self.glow)
            .time(time)
            .when_some(radius, |this, radius| this.corner_radius(radius));

        let qr_popup = qr_prompt.filter(|_| !code_shown);
        let phone_popup = phone_prompt.filter(|_| !phone_shown);

        div()
            .id("login")
            .relative()
            .size_full()
            .overflow_hidden()
            .when_some(radius, |this, radius| this.rounded(radius))
            .child(div().absolute().inset_0().child(backdrop))
            // The card shrinks to fit a narrow window and its provider column scrolls.
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .size_full()
                    .p(outer_pad)
                    .pt(theme.metrics.title_bar)
                    .child(card),
            )
            .when_some(manual_secret, |this, (_, provider)| {
                this.child(self.secret_prompt(provider, cx).into_any_element())
            })
            .when_some(accounts, |this, accounts| {
                this.child(self.account_modal(accounts, cx).into_any_element())
            })
            .when_some(code, |this, (code, url)| {
                this.child(self.code_prompt(code, url, cx).into_any_element())
            })
            .when_some(qr_popup, |this, (url, hint)| {
                this.child(
                    QrPrompt::new(url, hint.unwrap_or_else(|| t!("login-qr-scan").to_string()))
                        .on_cancel(cx.listener(|this, _, _, cx| this.dismiss_prompt(cx)))
                        .into_any_element(),
                )
            })
            .when_some(phone_popup, |this, notice| {
                let phone_error = self.phone_error.clone();
                let code_error = self.code_error.clone();
                let cooldown = self.phone_cooldown;
                let can_submit = self.phone_ready(cx);
                this.child(
                    PhonePrompt::new(self.phone.clone(), self.code.clone())
                        .notice(notice.map(SharedString::from))
                        .errors(phone_error, code_error)
                        .cooldown(cooldown)
                        .can_submit(can_submit)
                        .on_send(cx.listener(|this, _, _, cx| this.send_phone_code(cx)))
                        .on_submit(cx.listener(|this, _, _, cx| this.submit_phone(cx)))
                        .on_cancel(cx.listener(|this, _, _, cx| this.dismiss_prompt(cx)))
                        .into_any_element(),
                )
            })
            .when_some(password_prompt, |this, notice| {
                this.child(
                    PasswordPrompt::new(self.username.clone(), self.password.clone())
                        .notice(notice.map(SharedString::from))
                        .errors(self.username_error.clone(), self.password_error.clone())
                        .on_submit(cx.listener(|this, _, _, cx| this.submit_password(cx)))
                        .on_cancel(cx.listener(|this, _, _, cx| this.abandon(cx)))
                        .into_any_element(),
                )
            })
            .when_some(verify_prompt, |this, (kind, context)| {
                this.child(self.verify_prompt(kind, context, cx))
            })
            .into_any_element()
    }
}

/// Where the sign-in tile's centre sits in the window, matching this card's layout.
pub(crate) fn tile_center(window: &Window, cx: &App) -> Point<Pixels> {
    let theme = *cx.theme();
    let viewport = window.viewport_size();
    let pad = theme.metrics.pad;
    let title = theme.metrics.title_bar;
    let narrow = !Chrome::window_room(window).fits(Room::Wide);
    let card_w = match narrow {
        true => (viewport.width - pad * 2.).max(px(320.)),
        false => (viewport.width - pad * 2.)
            .min(px(CARD_W))
            .max(px(320.)),
    };
    let area_height = (viewport.height - title - pad).max(px(CARD_MIN_H));
    let card_top = title + (area_height - px(CARD_MIN_H)) / 2.;
    let card_left = (viewport.width - card_w) / 2.;
    match narrow {
        true => point(
            card_left + card_w / 2.,
            card_top + px(HEADER_H + 4. + 34. + 12. + 20. + TILE / 2.),
        ),
        false => point(
            card_left + px(SIDE_W + BODY_PAD + TILE / 2.),
            card_top + px((CARD_MIN_H + HEADER_H) / 2.),
        ),
    }
}

/// A slice from `from` to `to` seconds eased into 0..=1.
fn part_f(t: f32, from: f32, to: f32, ease: impl Fn(f32) -> f32) -> f32 {
    ease(((t - from) / (to - from)).clamp(0., 1.))
}

fn mix_f(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

fn verify_detail(kind: &str, context: &str) -> SharedString {
    let hint = serde_json::from_str::<serde_json::Value>(context)
        .ok()
        .and_then(|value| {
            ["message", "url"]
                .into_iter()
                .filter_map(|key| {
                    value
                        .get(key)
                        .and_then(|value| value.as_str())
                        .filter(|hint| !hint.trim().is_empty())
                })
                .next()
                .map(str::to_owned)
        })
        .or_else(|| (!context.is_empty()).then(|| context.to_owned()));
    match hint {
        Some(hint) => t!("login-verify-detail", hint = hint).into(),
        None => t!("login-verify-detail-plain", kind = kind).into(),
    }
}

/// The methods a provider's card can switch between with one slider.
fn card_methods(options: &[SignIn]) -> Vec<SignIn> {
    [SignIn::Qr, SignIn::Phone, SignIn::Qq, SignIn::WeChat]
        .into_iter()
        .filter(|method| options.contains(method))
        .collect()
}

/// The colour a method's icon and highlight take. Scan and phone use the provider's own
/// accent, while QQ and WeChat keep their brand colours.
fn provider_method_accent(slug: &str, method: &SignIn, cx: &App) -> Hsla {
    match method {
        SignIn::Qr => crate::shared::marks::ProviderMark::of(slug).brand(cx),
        SignIn::Phone => cx.theme().primary,
        SignIn::Qq => rgb(0x12B7F5).into(),
        _ => rgb(0x07C160).into(),
    }
}

fn valid_phone(phone: &str) -> bool {
    phone.len() == 11 && phone.starts_with('1') && phone.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_code(code: &str) -> bool {
    let code = code.trim();
    (4..=6).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_digit())
}

