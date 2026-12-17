// src/crates/views/src/screens/login_success.rs
// The full-window success screen after a sign-in: the provider's colour grows from the sign-in
// tile across the window, the account's avatar and name land beside the provider's watermark, a
// tick arrives, and the whole layer fades away. Mirrors folia-major's login-done sequence.

use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    Context, FontWeight, IntoElement, Pixels, Render, SharedString, Window, div, px, relative, svg,
};
use i18n::t;
use music::UserProfile;
use ui::ActiveTheme as _;
use ui::{Avatar, Button, Initials, Text};

use super::login::{self, CORNER_SMOOTHING};

/// How long the success screen stays before the app is back.
const DURATION: f32 = 1.8;
/// The radius of the sign-in tile the flood starts from.
const TILE_RADIUS: f32 = 100.;
/// The account picture and its white ring.
const PICTURE: f32 = 88.;
const RING: f32 = 3.;
const PICTURE_BOX: f32 = PICTURE + RING * 2.;

pub(crate) struct LoginSuccessView {
    active: bool,
    slug: SharedString,
    name: SharedString,
    profile: Option<UserProfile>,
    started: Instant,
}

impl LoginSuccessView {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            active: false,
            slug: SharedString::default(),
            name: SharedString::default(),
            profile: None,
            started: Instant::now(),
        }
    }

    pub fn active(&self) -> bool {
        self.active
    }

    /// Starts the success sequence for the account that just signed in. Reduced motion skips it.
    pub fn play(
        &mut self,
        slug: SharedString,
        name: SharedString,
        profile: UserProfile,
        cx: &mut Context<Self>,
    ) {
        if !ui::motion::animates(cx) {
            return;
        }
        self.active = true;
        self.slug = slug;
        self.name = name;
        self.profile = Some(profile);
        self.started = Instant::now();
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.active = false;
        cx.notify();
    }
}

impl Render for LoginSuccessView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.active {
            return div().into_any_element();
        }
        let Some(profile) = self.profile.clone() else {
            self.active = false;
            return div().into_any_element();
        };
        let elapsed = self.started.elapsed().as_secs_f32();
        if elapsed >= DURATION {
            self.active = false;
            return div().into_any_element();
        }
        window.request_animation_frame();

        let g = elapsed * 1000.;
        let theme = *cx.theme();
        let viewport = window.viewport_size();
        let center = login::tile_center(window, cx);
        let width = viewport.width.as_f32();
        let height = viewport.height.as_f32();
        let brand = crate::shared::marks::ProviderMark::of(self.slug.as_ref()).brand(cx);
        let on_brand = match brand.l > 0.68 {
            true => theme.background,
            false => gpui::white(),
        };

        // The colour floods out from the tile's centre to the farthest window corner.
        let cover = part(g, 110., 570., ui::ease_in_out_cubic);
        let reach = center
            .x
            .as_f32()
            .max(width - center.x.as_f32())
            .hypot(center.y.as_f32().max(height - center.y.as_f32()))
            + 8.;
        let radius = mix(TILE_RADIUS, reach, cover);
        let dim = part(g, 0., 140., ui::ease_out_cubic) * (1. - cover);
        let light = 0.16
            * part(g, 110., 220., ui::ease_out_cubic)
            * (1. - part(g, 430., 570., ui::ease_out_cubic));
        let circle = |diameter: f32| {
            div()
                .absolute()
                .left(px(center.x.as_f32() - diameter / 2.))
                .top(px(center.y.as_f32() - diameter / 2.))
                .size(px(diameter))
                .rounded_full()
        };

        // The account picture, its ping and the tick.
        let picture_in = part(g, 200., 340., ui::ease_out_cubic);
        let landed = part(g, 200., 640., ui::ease_in_out_cubic);
        let lift = (center.y.as_f32() - height / 2.) * (1. - landed);
        let scale = mix(1.2, 1., landed);
        let line1 = part(g, 250., 530., ui::ease_out_cubic);
        let line2 = part(g, 290., 610., ui::ease_out_cubic);
        let tick = part(g, 560., 740., ui::ease_out_cubic);
        let pinged = part(g, 520., 960., ui::ease_out_cubic);
        let ping_opacity = match pinged > 0. && pinged < 1. {
            true => (1. - pinged) * 0.5,
            false => 0.,
        };
        let words = 1. - part(g, 1260., 1400., ui::ease_in_out_cubic);
        let watermark_in = part(g, 220., 620., ui::ease_out_cubic);
        let drift = 1. - part(g, 140., 940., ui::ease_out_cubic);

        let display_name = match profile.display_name.trim().is_empty() {
            true => self.name.clone(),
            false => SharedString::from(profile.display_name.clone()),
        };
        let avatar = match &profile.avatar {
            Some(url) => Avatar::new(Some(url.clone()))
                .size(px(PICTURE))
                .into_any_element(),
            None => Initials::new(display_name.clone(), px(PICTURE)).into_any_element(),
        };
        let ping_size = PICTURE_BOX * mix(1., 1.7, pinged);
        let ping_offset = (PICTURE_BOX - ping_size) / 2.;
        let picture = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(PICTURE_BOX))
            .opacity(picture_in)
            .top(px(lift))
            .when(landed < 1., |this| this.layer_scale(scale))
            .child(
                div()
                    .rounded_full()
                    .p(px(RING))
                    .bg(gpui::white())
                    .shadow_lg()
                    .child(avatar),
            )
            .when(ping_opacity > 0., |this| {
                this.child(
                    div()
                        .absolute()
                        .left(px(ping_offset))
                        .top(px(ping_offset))
                        .size(px(ping_size))
                        .rounded_full()
                        .border_1()
                        .border_color(gpui::white().opacity(ping_opacity)),
                )
            })
            .when(tick > 0., |this| {
                this.child(
                    div()
                        .absolute()
                        .right(px(-3.))
                        .bottom(px(-3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(26.))
                        .rounded_full()
                        .bg(gpui::white())
                        .opacity(tick * words)
                        .when(tick < 1., |this| this.layer_scale(mix(0.5, 1., tick)))
                        .child(
                            svg()
                                .path(icons::path("icons/check.svg"))
                                .size(px(14.))
                                .text_color(brand),
                        ),
                )
            });
        let text = div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .relative()
                    .top(px(10. * (1. - line1)))
                    .opacity(line1 * words)
                    .text_size(theme.text(Text::Body))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(on_brand)
                    .child(t!("login-success")),
            )
            .child(
                div()
                    .relative()
                    .top(px(12. * (1. - line2)))
                    .mt(px(2.))
                    .max_w(px(270.))
                    .truncate()
                    .opacity(line2 * words)
                    .text_size(theme.text(Text::Display))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(on_brand)
                    .child(display_name),
            );
        let content = div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(22.))
            .child(picture)
            .child(text);

        let letter = self
            .slug
            .chars()
            .next()
            .map(|letter| letter.to_ascii_uppercase())
            .unwrap_or('?');
        let watermark = div()
            .absolute()
            .right(px(-72. - 30. * drift))
            .top(px(height / 2. - 170.))
            .flex()
            .items_center()
            .justify_center()
            .size(px(340.))
            .rounded_full()
            .border_1()
            .border_color(on_brand.opacity(0.13))
            .opacity(watermark_in * words)
            .child(
                div()
                    .absolute()
                    .left(px(-54.))
                    .top(px(-54.))
                    .size(px(448.))
                    .rounded_full()
                    .border_1()
                    .border_color(on_brand.opacity(0.07)),
            )
            .child(
                div()
                    .text_size(px(196.))
                    .font_weight(FontWeight::BOLD)
                    .line_height(relative(1.0))
                    .text_color(on_brand.opacity(0.10))
                    .child(letter.to_string()),
            );

        let close = div()
            .absolute()
            .right(px(12.))
            .top(px(12.))
            .child(
                Button::new("login-success-close")
                    .ghost()
                    .small()
                    .corner_smoothing(CORNER_SMOOTHING)
                    .icon("icons/x.svg")
                    .tooltip("common-close")
                    .tint(on_brand)
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
            );

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let corner_radius = crate::chrome::window_radius(
            state::Wisp::global(cx).settings.read(cx),
            cx,
            window,
        );
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let corner_radius: Option<Pixels> = None;

        let gone = part(g, 1260., 1800., ui::ease_in_out_cubic);
        let fade = 1. - part(g, 1480., 1800., ui::ease_in_out_cubic);
        let overlay = div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .size_full()
            .overflow_hidden()
            .occlude()
            .when_some(corner_radius, |this, radius| this.rounded(radius))
            .bg(theme.background.opacity(0.45 * dim))
            .child(circle(radius * 2.).bg(brand))
            .when(light > 0., |this| {
                this.child(
                    circle(radius * 2.)
                        .border_1()
                        .border_color(on_brand.opacity(light)),
                )
            })
            .child(watermark)
            .child(content)
            .child(close);
        match gone > 0. {
            true => overlay
                .opacity(fade)
                .layer_scale(1. + 0.04 * gone)
                .into_any_element(),
            false => overlay.into_any_element(),
        }
    }
}

/// A slice from `from` to `to` milliseconds eased into 0..=1.
fn part(t: f32, from: f32, to: f32, ease: impl Fn(f32) -> f32) -> f32 {
    ease(((t - from) / (to - from)).clamp(0., 1.))
}

fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}
