//! The app mark drawn as vectors at any size: the About/sign-in icon and the launch sequence
//! share this geometry, so the mark stays crisp and keeps its own colours.

use gpui::prelude::*;
use gpui::{
    Bounds, ContentMask, Hsla, LineCap, LineJoin, PathBuilder, PathStyle, Pixels, Point,
    StrokeOptions, Window, canvas, div, fill, point, px, rgb, size,
};

const TILE: u32 = 0x17191B;
const WHITE: u32 = 0xF2EEE6;
const STONE: u32 = 0xBEB6A8;
const BLUE: u32 = 0x4C8DFF;
const RING: u32 = 0x2D3134;

#[derive(Clone, Copy)]
pub(crate) struct MarkPalette {
    ring: Hsla,
    left: Hsla,
    right: Hsla,
    accent: Hsla,
}

impl MarkPalette {
    fn brand() -> Self {
        Self {
            ring: color(RING, 1.),
            left: color(WHITE, 1.),
            right: color(STONE, 1.),
            accent: color(BLUE, 1.),
        }
    }

    /// The launch mark follows the page it is painted on, while the app icon keeps the fixed
    /// brand palette. A tinted theme also gives the two-colour W and the equalizer its cover hue.
    pub(crate) fn launch(theme: &ui::Theme) -> Self {
        let tinted = theme.tint.is_some();
        Self {
            ring: theme.muted_foreground,
            left: theme.foreground,
            right: match tinted {
                true => theme.primary,
                false => theme.muted_foreground,
            },
            accent: match tinted {
                true => theme.primary,
                false => color(BLUE, 1.),
            },
        }
    }
}

fn faded(mut tint: Hsla, alpha: f32) -> Hsla {
    tint.a *= alpha;
    tint
}

pub(crate) const TOTAL: f32 = 3.15;
pub(crate) const FADE_START: f32 = 2.65;
pub(crate) const FADE_END: f32 = 3.15;

/// The W in the icon's 1024 grid, before the 1.3x scale about its centre.
const W_POINTS: [(f32, f32); 5] = [
    (320., 436.),
    (416., 580.),
    (512., 436.),
    (608., 580.),
    (704., 436.),
];
const W_SCALE: f32 = 1.3;
const W_HALF: f32 = 84. * W_SCALE / 2.;

const BAR_X: [f32; 5] = [384., 448., 512., 576., 640.];
const BAR_H: [f32; 5] = [100., 160., 200., 160., 100.];
const BAR_CY: f32 = 822.;
const BAR_HALF: f32 = 13.;

const RING_FROM: f32 = 117.5;
const RING_TO: f32 = 422.5;
const PIP_ANGLE: f32 = 326.03;

fn phase(t: f32, start: f32, end: f32) -> f32 {
    if end <= start {
        return 1.;
    }
    ease_out_cubic(((t - start) / (end - start)).clamp(0., 1.))
}

pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

fn color(value: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb(value).into();
    color.a = alpha;
    color
}

fn round_stroke_style(width: Pixels) -> PathStyle {
    PathStyle::Stroke(StrokeOptions {
        line_width: width.into(),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    })
}

fn draw_arc(
    window: &mut Window,
    at: &impl Fn(f32, f32) -> Point<Pixels>,
    scale: f32,
    from_deg: f32,
    to_deg: f32,
    color: Hsla,
) {
    if to_deg <= from_deg + 0.01 {
        return;
    }
    let steps = (((to_deg - from_deg).abs() / 3.).ceil() as usize).max(2);
    let width = px(7. * scale);
    let mut path = PathBuilder::stroke(width)
        .with_capacity(steps + 1, steps)
        .with_style(round_stroke_style(width));
    for step in 0..=steps {
        let angle = (from_deg + (to_deg - from_deg) * step as f32 / steps as f32).to_radians();
        let (sin, cos) = angle.sin_cos();
        let point = at(512. + 340. * cos, 512. + 340. * sin);
        if step == 0 {
            path.move_to(point);
        } else {
            path.line_to(point);
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// The W's visited points up to `p` along its path, written into `out`.
fn w_polyline(p: f32, out: &mut [(f32, f32); 5]) -> usize {
    let points = W_POINTS.map(|(x, y)| (512. + (x - 512.) * W_SCALE, 512. + (y - 512.) * W_SCALE));
    let total: f32 = points
        .windows(2)
        .map(|pair| {
            let (a, b) = (pair[0], pair[1]);
            ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
        })
        .sum();
    let mut remaining = total * p.clamp(0., 1.);
    out[0] = points[0];
    let mut used = 1;
    if remaining <= 0. {
        return used;
    }
    for pair in points.windows(2) {
        if used == out.len() {
            break;
        }
        let (a, b) = (pair[0], pair[1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        if remaining >= len {
            out[used] = b;
            used += 1;
            remaining -= len;
            if remaining <= 0. {
                break;
            }
        } else {
            let t = (remaining / len).clamp(0., 1.);
            out[used] = (a.0 + dx * t, a.1 + dy * t);
            used += 1;
            break;
        }
    }
    used
}

fn paint_disc(
    window: &mut Window,
    center: Point<Pixels>,
    radius: Pixels,
    color: Hsla,
) {
    let bounds = Bounds::from_corners(
        point(center.x - radius, center.y - radius),
        point(center.x + radius, center.y + radius),
    );
    window.paint_quad(fill(bounds, color).corner_radii(radius));
}

/// Draws the W as one round-capped, round-joined stroke, split at the window centre so each
/// half takes its own colour.
fn draw_w(
    window: &mut Window,
    at: &impl Fn(f32, f32) -> Point<Pixels>,
    scale: f32,
    bounds: Bounds<Pixels>,
    points: &[(f32, f32)],
    left: Hsla,
    right: Hsla,
) {
    let Some(&(x, y)) = points.first() else {
        return;
    };
    if points.len() == 1 {
        // A zero-length stroke has no cap to paint; the first point sits left of the centre.
        let color = if x < 512. { left } else { right };
        paint_disc(window, at(x, y), px(W_HALF * scale), color);
        return;
    }
    let width = px(2. * W_HALF * scale);
    let mut path = PathBuilder::stroke(width)
        .with_capacity(points.len(), points.len() - 1)
        .with_style(round_stroke_style(width));
    let first = at(points[0].0, points[0].1);
    path.move_to(first);
    for &(x, y) in &points[1..] {
        path.line_to(at(x, y));
    }
    let Ok(path) = path.build() else {
        return;
    };
    let half = bounds.size.width / 2.;
    let left_bounds = Bounds {
        origin: bounds.origin,
        size: size(half, bounds.size.height),
    };
    let right_bounds = Bounds {
        origin: point(bounds.origin.x + half, bounds.origin.y),
        size: size(half, bounds.size.height),
    };
    window.with_content_mask(Some(ContentMask { bounds: left_bounds }), |window| {
        window.paint_path(path.clone(), left);
    });
    window.with_content_mask(Some(ContentMask { bounds: right_bounds }), |window| {
        window.paint_path(path, right);
    });
}

fn capsule(
    window: &mut Window,
    at: &impl Fn(f32, f32) -> Point<Pixels>,
    scale: f32,
    center_x: f32,
    top: f32,
    bottom: f32,
    color: Hsla,
) {
    let height = bottom - top;
    if height <= 0. {
        return;
    }
    let bounds = Bounds::from_corners(
        at(center_x - BAR_HALF, top),
        at(center_x + BAR_HALF, bottom),
    );
    let radius = px(BAR_HALF.min(height / 2.) * scale);
    window.paint_quad(fill(bounds, color).corner_radii(radius));
}

fn draw_pip(
    window: &mut Window,
    at: &impl Fn(f32, f32) -> Point<Pixels>,
    scale: f32,
    angle_deg: f32,
    radius_scale: f32,
    tint: Hsla,
    alpha: f32,
) {
    if alpha <= 0.001 {
        return;
    }
    let angle = angle_deg.to_radians();
    let (sin, cos) = angle.sin_cos();
    let center = at(512. + 340. * cos, 512. + 340. * sin);
    paint_disc(
        window,
        center,
        px(24. * radius_scale * scale),
        faded(tint, alpha),
    );
}

pub(crate) fn paint_mark(
    bounds: Bounds<Pixels>,
    t: f32,
    palette: MarkPalette,
    window: &mut Window,
) {
    let scale = bounds.size.width / px(1024.);
    let at = |x: f32, y: f32| {
        point(
            bounds.origin.x + px(x * scale),
            bounds.origin.y + px(y * scale),
        )
    };

    let faint = 0.22 * phase(t, 0., 0.20);
    let p = phase(t, 0.18, 1.95);
    let rest = phase(t, 1.95, 2.40);
    let ring_complete = rest > 0.001 && p >= 1. && palette.ring.a >= 1.;
    if faint > 0.001 && !ring_complete {
        draw_arc(
            window,
            &at,
            scale,
            RING_FROM,
            RING_TO,
            faded(palette.ring, faint),
        );
    }

    let pip_deg = RING_FROM + (PIP_ANGLE - RING_FROM) * p;
    let arc_end = if rest > 0.001 { RING_TO } else { pip_deg };
    if p > 0.001 {
        draw_arc(window, &at, scale, RING_FROM, arc_end, palette.ring);
    }

    if p > 0.001 {
        let mut points = [(0., 0.); 5];
        let count = w_polyline(p, &mut points);
        draw_w(
            window,
            &at,
            scale,
            bounds,
            &points[..count],
            palette.left,
            palette.right,
        );
    }

    let breathe = (std::f32::consts::PI * phase(t, 2.30, 2.65)).sin();
    for (index, (&x, &height)) in BAR_X.iter().zip(BAR_H.iter()).enumerate() {
        let order = (index as f32 - 2.).abs();
        let grow = phase(t, 0.85 + order * 0.05, 2.30 + order * 0.05);
        let height = height * grow * (1. + 0.06 * breathe);
        if height > 0.5 {
            capsule(
                window,
                &at,
                scale,
                x,
                BAR_CY - height / 2.,
                BAR_CY + height / 2.,
                palette.accent,
            );
        }
    }

    if p > 0.001 {
        let radius_scale = 0.7 + 0.3 * ease_out_cubic(p);
        draw_pip(
            window,
            &at,
            scale,
            pip_deg,
            radius_scale,
            palette.accent,
            (p * 3.).min(1.),
        );
    }
    if p >= 1. {
        let pop = phase(t, 1.95, 2.22);
        draw_pip(
            window,
            &at,
            scale,
            PIP_ANGLE,
            1. + 0.10 * (std::f32::consts::PI * pop).sin(),
            palette.accent,
            1.,
        );
    }
}

/// The app icon: the charcoal tile with the finished mark, as the platform icons show it.
pub(crate) fn paint_icon(bounds: Bounds<Pixels>, window: &mut Window) {
    let scale = bounds.size.width / px(1024.);
    let radius = px(232. * scale);
    let left = bounds.origin.x;
    let top = bounds.origin.y;
    let right = left + bounds.size.width;
    let bottom = top + bounds.size.height;

    let mut tile = PathBuilder::fill();
    tile.move_to(point(left + radius, top));
    tile.line_to(point(right - radius, top));
    tile.curve_to(point(right, top + radius), point(right, top));
    tile.line_to(point(right, bottom - radius));
    tile.curve_to(point(right - radius, bottom), point(right, bottom));
    tile.line_to(point(left + radius, bottom));
    tile.curve_to(point(left, bottom - radius), point(left, bottom));
    tile.line_to(point(left, top + radius));
    tile.curve_to(point(left + radius, top), point(left, top));
    tile.close();
    if let Ok(tile) = tile.build() {
        window.paint_path(tile, color(TILE, 1.));
    }

    paint_mark(bounds, TOTAL, MarkPalette::brand(), window);
}

/// The app icon at `size`, painted at the display resolution rather than scaling a bitmap.
pub(crate) fn icon(size: Pixels) -> gpui::Div {
    div().size(size).flex_none().child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| paint_icon(bounds, window),
        )
        .size(size),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_neutral_launch_uses_theme_text_and_the_brand_accent() {
        let theme = ui::Theme::dark();
        let palette = MarkPalette::launch(&theme);

        assert_eq!(palette.ring, theme.muted_foreground);
        assert_eq!(palette.left, theme.foreground);
        assert_eq!(palette.right, theme.muted_foreground);
        assert_eq!(palette.accent, color(BLUE, 1.));
    }

    #[test]
    fn the_w_trace_follows_the_whole_stroke() {
        let mut out = [(0., 0.); 5];
        assert_eq!(w_polyline(0., &mut out), 1);
        assert_eq!(
            out[0],
            (
                512. + (W_POINTS[0].0 - 512.) * W_SCALE,
                512. + (W_POINTS[0].1 - 512.) * W_SCALE,
            )
        );
        assert_eq!(w_polyline(0.5, &mut out), 3);
        assert_eq!(w_polyline(1., &mut out), 5);
        assert_eq!(
            out[4],
            (
                512. + (W_POINTS[4].0 - 512.) * W_SCALE,
                512. + (W_POINTS[4].1 - 512.) * W_SCALE,
            )
        );
    }

    #[test]
    fn a_tinted_launch_uses_the_theme_accent_for_the_mark() {
        let mut theme = ui::Theme::dark();
        theme.tint = Some(rgb(0x7C5CFF).into());
        theme.primary = rgb(0x9B8CFF).into();
        let palette = MarkPalette::launch(&theme);

        assert_eq!(palette.right, theme.primary);
        assert_eq!(palette.accent, theme.primary);
    }
}
