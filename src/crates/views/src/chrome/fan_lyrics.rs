//! 扇形歌词：独立于默认歌词 sheet 的弧形滚轮布局。
//!
//! 行在弧线扇面上展开；换句时整列按行高平滑上下平移，不再绕圆心旋转。
//! 当前句放大提亮，远处模糊淡出，渲染用 GPUI 的 SVG 文本蒙版逐行旋转绘制。

use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::prelude::*;
use gpui::{
    accesskit::Role, canvas, div, point, px, radians, AnyElement, App, Bounds, ClickEvent, Context,
    FocusHandle, FontWeight, Hsla, IntoElement, LayerFilter, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Render, ScaledPixels, ScrollEvent, SharedString, Size,
    Styled, Task, TransformationMatrix, Window,
};
use i18n::t;
use music::{Lyrics, LyricsLine};
use state::{AppSettings, Playback, PlaybackState};
use ui::ActiveTheme as _;

use super::aside::lyrics_frame_scale;
use crate::shared::typeface;

/// 每行之间的圆心角。
const MAX_LINES: usize = 11;
const MANUAL_REST: Duration = Duration::from_secs(3);
const WHEEL_STEP: f32 = 32.;
const DRAG_START: f32 = 5.;
const PAD_Y: f32 = 9.;
const LINE_HEIGHT_RATIO: f32 = 1.35;
/// Keep wrapped SVG rows inside the viewBox even when rustybuzz and cosmic-text
/// disagree by a few pixels on the same face.
const WRAP_INSET_RATIO: f32 = 0.28;
const SVG_CACHE_LIMIT: usize = 384;
/// BetterLyrics fans the outermost visible line by 30° and keeps the rows
/// in between at a share of it; the fan flattens while the reader scrolls.
const FAN_ANGLE_RAD: f32 = 30. * std::f32::consts::PI / 180.;
const FAN_OPACITY: f32 = 0.30;
const SCROLL_OMEGA: f32 = 14.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    x: f32,
    y: f32,
    rot: f32,
    opacity: f32,
    blur: f32,
}

impl Pose {
    fn of(
        slot: f32,
        focus: f32,
        stage_height: f32,
        width: f32,
        fan_mix: f32,
        active: bool,
        scrolling: bool,
    ) -> Self {
        let distance = (slot.abs() * focus / (stage_height * 0.5).max(1.)).clamp(0., 1.);
        let angle = FAN_ANGLE_RAD * distance * slot.signum() * fan_mix;
        let ratio = (angle.abs() / std::f32::consts::FRAC_PI_2).clamp(0., 1.);
        Self {
            x: width * 0.5 * ratio,
            y: slot * focus,
            rot: angle.to_degrees(),
            opacity: if active { 1. } else { FAN_OPACITY },
            blur: match active || scrolling {
                true => 0.,
                false => 5. * distance,
            },
        }
    }
}

fn focus_of(active_height: f32, neighbor_height: f32, stage_height: f32) -> f32 {
    let base = (active_height + neighbor_height.max(48.)) / 2. + 14.;
    base.max((stage_height / 4.2).min(112.)).round().max(1.)
}

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0).max(0.001)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn rotated_vspan(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    rot: f32,
    anchor_x: f32,
    anchor_y: f32,
) -> (f32, f32) {
    let (sin, cos) = rot.to_radians().sin_cos();
    let mut low = f32::INFINITY;
    let mut high = f32::NEG_INFINITY;
    for (x, y) in [
        (left, top),
        (left + width, top),
        (left + width, top + height),
        (left, top + height),
    ] {
        let dx = x - anchor_x;
        let dy = y - anchor_y;
        let y = dx * sin + dy * cos + anchor_y;
        low = low.min(y);
        high = high.max(y);
    }
    (low, high)
}

fn window_range(active: usize, len: usize) -> std::ops::Range<usize> {
    if len == 0 {
        return 0..0;
    }
    let count = MAX_LINES.min(len);
    let start = match len > MAX_LINES {
        true => active.saturating_sub(5).min(len - MAX_LINES),
        false => 0,
    };
    start..start + count
}

fn active_index(lines: &[LyricsLine], position: Duration) -> usize {
    if lines.is_empty() {
        return 0;
    }
    lines
        .partition_point(|line| line.start <= position)
        .saturating_sub(1)
        .min(lines.len() - 1)
}

#[derive(Clone)]
struct LinePlan {
    text: String,
    size: f32,
    width: f32,
    rows: Vec<SharedString>,
    height: f32,
    ascent: f32,
    descent: f32,
    line_height: f32,
}

#[derive(Clone, Copy)]
struct Hit {
    index: usize,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    rot: f32,
    anchor_x: f32,
    anchor_y: f32,
    x_comp: f32,
    y_comp: f32,
}

impl Hit {
    fn holds(&self, at: gpui::Point<Pixels>) -> bool {
        let (sin, cos) = self.rot.sin_cos();
        let x = at.x.as_f32() - self.x_comp - self.anchor_x;
        let y = at.y.as_f32() - self.y_comp - self.anchor_y;
        let local_x = x * cos + y * sin + self.anchor_x;
        let local_y = -x * sin + y * cos + self.anchor_y;
        local_x >= self.left
            && local_x <= self.left + self.width
            && local_y >= self.top
            && local_y <= self.top + self.height
    }
}

struct PaintLine {
    bounds: Bounds<Pixels>,
    path: SharedString,
    svg: SharedString,
    pose: Pose,
    color: Hsla,
}

#[derive(Clone, Copy)]
struct Drag {
    start_y: f32,
    start_index: f32,
    moved: bool,
}

pub(crate) struct FanLyrics {
    lyrics: gpui::Entity<state::Lyrics>,
    playback: gpui::Entity<Playback>,
    settings: gpui::Entity<AppSettings>,
    focus: FocusHandle,
    stage: Rc<Cell<Bounds<Pixels>>>,
    stage_size: Size<Pixels>,
    titled: bool,
    scale: f32,
    lines: Option<std::sync::Arc<[LyricsLine]>>,
    scene_key: String,
    target: usize,
    display: f32,
    velocity: f32,
    anim_at: Option<Instant>,
    fan_mix: f32,
    fan_at: Instant,
    manual: Option<usize>,
    manual_gen: u64,
    reset: Option<Task<()>>,
    drag: Option<Drag>,
    wheel_sum: f32,
    wheel_at: Instant,
    suppress_click: Option<Instant>,
    focus_px: f32,
    hits: Vec<Hit>,
    plans: HashMap<String, Rc<LinePlan>>,
    svgs: HashMap<u64, SharedString>,
}

impl FanLyrics {
    pub(crate) fn new(
        lyrics: gpui::Entity<state::Lyrics>,
        playback: gpui::Entity<Playback>,
        settings: gpui::Entity<AppSettings>,
        cx: &mut Context<Self>,
    ) -> Self {
        let ticks = playback.read(cx).ticks().clone();
        cx.observe(&ticks, |_, _, cx| cx.notify()).detach();
        cx.observe(&lyrics, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        Self {
            lyrics,
            playback,
            settings,
            focus: cx.focus_handle(),
            stage: Rc::new(Cell::new(Bounds::default())),
            stage_size: Size::new(Pixels::ZERO, Pixels::ZERO),
            titled: true,
            scale: 1.,
            lines: None,
            scene_key: String::new(),
            target: 0,
            display: 0.,
            velocity: 0.,
            anim_at: None,
            fan_mix: 1.,
            fan_at: Instant::now(),
            manual: None,
            manual_gen: 0,
            reset: None,
            drag: None,
            wheel_sum: 0.,
            wheel_at: Instant::now(),
            suppress_click: None,
            focus_px: 1.,
            hits: Vec::new(),
            plans: HashMap::new(),
            svgs: HashMap::new(),
        }
    }

    pub(super) fn set_titled(&mut self, titled: bool, cx: &mut Context<Self>) {
        self.titled = titled;
        cx.notify();
    }

    fn current_scale(&self, window: &Window, cx: &App) -> f32 {
        let settings = self.settings.read(cx);
        match self.titled {
            true => settings.panel_lyrics_scale(),
            false => {
                settings.fullscreen_lyrics_scale() * lyrics_frame_scale(window.viewport_size())
            }
        }
    }

    fn position(&self, cx: &App) -> Duration {
        let position = self.playback.read(cx).live_position();
        let offset = self.lyrics.read(cx).offset_ms();
        match offset {
            0 => position,
            ms if ms > 0 => position + Duration::from_millis(ms as u64),
            _ => position.saturating_sub(Duration::from_millis((-offset) as u64)),
        }
    }

    fn playing(&self, cx: &App) -> bool {
        matches!(self.playback.read(cx).state(), PlaybackState::Playing)
    }

    fn plan(
        &mut self,
        text: &str,
        size: Pixels,
        width: Pixels,
        active: bool,
        window: &mut Window,
    ) -> Rc<LinePlan> {
        let key = format!(
            "{}:{:08x}:{:08x}:{}",
            active,
            size.as_f32().to_bits(),
            width.as_f32().to_bits(),
            text
        );
        if let Some(plan) = self.plans.get(&key) {
            return plan.clone();
        }
        if self.plans.len() >= SVG_CACHE_LIMIT {
            self.plans.clear();
        }
        let mut font = typeface::lyrics();
        font.family = SharedString::from(typeface::UI_FONT);
        font.weight = match active {
            true => FontWeight::BOLD,
            false => FontWeight::MEDIUM,
        };
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font);
        let ascent = text_system.ascent(font_id, size).as_f32();
        let descent = text_system.descent(font_id, size).as_f32();
        let line_height = size.as_f32() * LINE_HEIGHT_RATIO;
        let mut run = window.text_style().to_run(text.len());
        run.font = font;
        let wrap_inset = (size.as_f32() * WRAP_INSET_RATIO).clamp(10., 24.);
        let wrap_width = (width.as_f32() - wrap_inset).max(1.);
        let rows = text_system
            .shape_text(
                SharedString::from(text.to_owned()),
                size,
                &[run],
                Some(px(wrap_width)),
                None,
            )
            .map(|lines| {
                lines
                    .iter()
                    .flat_map(visual_rows)
                    .collect::<Vec<SharedString>>()
            })
            .unwrap_or_else(|_| vec![SharedString::from(text.to_owned())]);
        let height = rows.len() as f32 * line_height + PAD_Y * 2.;
        let plan = Rc::new(LinePlan {
            text: text.to_owned(),
            size: size.as_f32(),
            width: width.as_f32(),
            rows,
            height,
            ascent,
            descent,
            line_height,
        });
        self.plans.insert(key, plan.clone());
        plan
    }

    fn svg(&mut self, plan: &LinePlan, active: bool, blur: u8) -> (SharedString, SharedString) {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        "fan-lyric-v1".hash(&mut hasher);
        plan.text.hash(&mut hasher);
        plan.size.to_bits().hash(&mut hasher);
        plan.width.to_bits().hash(&mut hasher);
        active.hash(&mut hasher);
        blur.hash(&mut hasher);
        let key = hasher.finish();
        let path = SharedString::from(format!("fan-lyric/{key:016x}.svg"));
        if let Some(svg) = self.svgs.get(&key) {
            return (path, svg.clone());
        }
        if self.svgs.len() >= SVG_CACHE_LIMIT {
            self.svgs.clear();
        }
        let baseline = PAD_Y
            + (plan.line_height - plan.ascent - plan.descent).max(0.) / 2.
            + plan.ascent;
        let weight = match active {
            true => "700",
            false => "500",
        };
        let mut text = String::new();
        for (index, row) in plan.rows.iter().enumerate() {
            let y = baseline + index as f32 * plan.line_height;
            text.push_str(&format!(
                r##"<text x="0" y="{y:.2}" font-family="{}" font-size="{:.2}" font-weight="{weight}" fill="#fff" xml:space="preserve">{}</text>"##,
                typeface::UI_FONT,
                plan.size,
                escape_xml(row)
            ));
        }
        let svg = match blur {
            0 => format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{:.2}" height="{:.2}" viewBox="0 0 {:.2} {:.2}">{text}</svg>"#,
                plan.width, plan.height, plan.width, plan.height
            ),
            blur => format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{:.2}" height="{:.2}" viewBox="0 0 {:.2} {:.2}"><defs><filter id="b" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="{blur}"/></filter></defs><g filter="url(#b)">{text}</g></svg>"#,
                plan.width, plan.height, plan.width, plan.height
            ),
        };
        let svg = SharedString::from(svg);
        self.svgs.insert(key, svg.clone());
        (path, svg)
    }
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn visual_rows(line: &gpui::WrappedLine) -> Vec<SharedString> {
    let unordered = line
        .unwrapped_layout
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.index))
        .is_sorted();
    if !unordered {
        return vec![line.text.clone()];
    }
    let mut starts = vec![0usize];
    for boundary in line.wrap_boundaries() {
        let mut run = boundary.run_ix;
        let mut glyph = boundary.glyph_ix + 1;
        let start = loop {
            let Some(run_layout) = line.unwrapped_layout.runs.get(run) else {
                break line.text.len();
            };
            match run_layout.glyphs.get(glyph) {
                Some(glyph) => break glyph.index,
                None => {
                    run += 1;
                    glyph = 0;
                }
            }
        };
        if start > *starts.last().unwrap() && start <= line.text.len() {
            starts.push(start);
        }
    }
    starts.push(line.text.len());
    starts
        .windows(2)
        .filter_map(|window| {
            let text = line.text.get(window[0]..window[1])?;
            (!text.is_empty()).then(|| SharedString::from(text.trim_end().to_owned()))
        })
        .collect()
}

impl FanLyrics {
    fn browse(&mut self, index: isize, cx: &mut Context<Self>) {
        let Some(lines) = self.lines.as_ref() else {
            return;
        };
        if lines.is_empty() {
            return;
        }
        let index = index.clamp(0, lines.len() as isize - 1) as usize;
        if self.manual == Some(index) {
            return;
        }
        self.manual = Some(index);
        self.manual_gen += 1;
        self.reset = None;
        cx.notify();
    }

    fn seek(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(start) = self
            .lines
            .as_ref()
            .and_then(|lines| lines.get(index))
            .map(|line| line.start)
        else {
            return;
        };
        self.manual = None;
        self.manual_gen += 1;
        self.reset = None;
        self.playback
            .update(cx, |playback, cx| playback.seek(start, cx));
        cx.notify();
    }

    fn spawn_manual_reset(&mut self, cx: &mut Context<Self>) {
        let generation = self.manual_gen;
        self.reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MANUAL_REST).await;
            this.update(cx, |this, cx| {
                if this.manual_gen != generation {
                    return;
                }
                if !matches!(this.playback.read(cx).state(), PlaybackState::Playing) {
                    this.reset = None;
                    return;
                }
                this.manual = None;
                this.reset = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn key_down(&mut self, event: &gpui::KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let step = match key {
            "up" | "left" => -1,
            "down" | "right" => 1,
            _ => 0,
        };
        if step != 0 {
            cx.stop_propagation();
            let base = self.manual.unwrap_or(self.target) as isize;
            self.browse(base + step, cx);
        } else if key == "home" {
            cx.stop_propagation();
            self.browse(0, cx);
        } else if key == "end" {
            cx.stop_propagation();
            self.browse(isize::MAX, cx);
        } else if key == "enter" || key == "space" {
            cx.stop_propagation();
            self.seek(self.target, cx);
        }
    }

    fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        if event.button != MouseButton::Left {
            return;
        }
        self.manual_gen += 1;
        self.reset = None;
        self.drag = Some(Drag {
            start_y: event.position.y.as_f32(),
            start_index: self.manual.unwrap_or(self.target) as f32,
            moved: false,
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let delta = event.position.y.as_f32() - drag.start_y;
        if delta.abs() > DRAG_START {
            drag.moved = true;
        }
        let index = (drag.start_index - delta / self.focus_px.max(1.)).round() as isize;
        self.browse(index, cx);
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if drag.moved {
            self.suppress_click = Some(Instant::now() + Duration::from_millis(100));
        }
        if self.manual.is_some() {
            self.manual_gen += 1;
            self.reset = None;
            cx.notify();
        }
    }

    fn scrolled(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.)).y.as_f32();
        if delta == 0. {
            return;
        }
        let now = Instant::now();
        if now.duration_since(self.wheel_at) > Duration::from_millis(180)
            || self.wheel_sum.signum() != delta.signum()
        {
            self.wheel_sum = 0.;
        }
        self.wheel_at = now;
        self.wheel_sum += delta;
        if self.wheel_sum.abs() < WHEEL_STEP {
            return;
        }
        let step = match self.wheel_sum > 0. {
            true => 1,
            false => -1,
        };
        self.wheel_sum = 0.;
        let base = self.manual.unwrap_or(self.target) as isize;
        self.browse(base + step, cx);
    }

    fn clicked(&mut self, event: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self
            .suppress_click
            .is_some_and(|until| Instant::now() < until)
        {
            return;
        }
        let position = match event {
            ClickEvent::Mouse(click) => click.up.position,
            ClickEvent::Touch(tap) => tap.position,
            ClickEvent::Keyboard(_) => return,
        };
        let stage = self.stage.get();
        let local = point(position.x - stage.origin.x, position.y - stage.origin.y);
        let hit = self
            .hits
            .iter()
            .rev()
            .copied()
            .find(|hit| hit.holds(local));
        if let Some(hit) = hit {
            self.seek(hit.index, cx);
        }
    }

    fn stage_view(
        &self,
        cx: &mut Context<Self>,
        paint_lines: Vec<PaintLine>,
        fade: Pixels,
    ) -> AnyElement {
        let stage = self.stage.clone();
        let top = match self.titled {
            true => Pixels::ZERO,
            false => px(28.),
        };
        let bottom = match self.titled {
            true => Pixels::ZERO,
            false => px(56.),
        };
        div()
            .id("fan-lyrics-stage")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .tab_stop(true)
            .role(Role::ListBox)
            .aria_label(t!("lyrics-title"))
            .cursor_pointer()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.key_down(event, window, cx)
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.scrolled(event, cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.mouse_down(event, window, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.mouse_move(event, cx)
            }))
            .capture_any_mouse_up(cx.listener(|this, _: &MouseUpEvent, _, cx| {
                this.end_drag(cx)
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                this.clicked(event, window, cx)
            }))
            .child(
                canvas(
                    move |bounds, window, _| {
                        if stage.get() != bounds {
                            stage.set(bounds);
                            window.request_animation_frame();
                        }
                    },
                    move |bounds, _, window, cx| {
                        if paint_lines.is_empty() {
                            return;
                        }
                        let filter = LayerFilter {
                            fade_top: Some(fade),
                            fade_bottom: Some(fade),
                            ..LayerFilter::default()
                        };
                        window.with_filter(bounds, filter, px(0.), |window| {
                            let factor = window.scale_factor();
                            for line in &paint_lines {
                                let pivot = point(
                                    line.bounds.origin.x - line.bounds.size.width / 2.,
                                    line.bounds.origin.y + line.bounds.size.height / 2.,
                                )
                                .scale(factor);
                                let offset = point(
                                    ScaledPixels(line.pose.x * factor),
                                    ScaledPixels(line.pose.y * factor),
                                );
                                // GPUI's positive rotation runs counter-clockwise on screen; the arc's
                                // angles are CSS-style, so flip the sign here.
                                let transformation = TransformationMatrix::unit()
                                    .translate(offset)
                                    .translate(pivot)
                                    .rotate(radians(-line.pose.rot))
                                    .translate(pivot.map(|at| ScaledPixels(-at.0)));
                                let _ = window.paint_svg(
                                    line.bounds,
                                    line.path.clone(),
                                    Some(line.svg.as_bytes()),
                                    transformation,
                                    line.color,
                                    cx,
                                );
                            }
                        });
                    },
                )
                .absolute()
                .top(top)
                .bottom(bottom)
                .left_0()
                .right_0(),
            )
            .into_any_element()
    }
}

impl Render for FanLyrics {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stage = self.stage.get();
        if stage.size != self.stage_size {
            self.stage_size = stage.size;
            self.plans.clear();
            self.svgs.clear();
        }
        self.scale = self.current_scale(window, cx);
        let theme = *cx.theme();
        let position = self.position(cx);
        let playing = self.playing(cx);
        let (following, chosen, lines) = {
            let lyrics = self.lyrics.read(cx);
            let following = lyrics.following().unwrap_or_default().to_owned();
            let chosen = lyrics.chosen();
            let lines = match lyrics.current().map(|hit| &hit.lyrics) {
                Some(Lyrics::Synced { lines }) => Some(lines.clone()),
                _ => None,
            };
            (following, chosen, lines)
        };
        self.lines = lines.clone();
        let len = lines.as_ref().map_or(0, |lines| lines.len());
        let scene_key = format!(
            "{following}:{chosen}:{len}:{}:{}",
            lines
                .as_ref()
                .and_then(|lines| lines.first())
                .map_or(0, |line| line.start.as_millis()),
            lines
                .as_ref()
                .and_then(|lines| lines.last())
                .map_or(0, |line| line.start.as_millis()),
        );
        if scene_key != self.scene_key {
            self.scene_key = scene_key;
            self.plans.clear();
            self.svgs.clear();
            self.manual = None;
            self.manual_gen += 1;
            self.reset = None;
            self.anim_at = None;
            self.velocity = 0.;
            self.fan_mix = 1.;
            self.fan_at = Instant::now();
            self.drag = None;
            let auto = lines.as_ref().map_or(0, |lines| active_index(lines, position));
            self.target = auto;
            self.display = auto as f32;
        }
        if len > 0 {
            let auto = active_index(lines.as_ref().unwrap(), position);
            let target = self.manual.unwrap_or(auto).min(len - 1);
            self.target = target;
            let now = Instant::now();
            if cx.reduce_motion() {
                self.display = self.target as f32;
                self.velocity = 0.;
                self.anim_at = None;
            } else if (self.display - self.target as f32).abs() > 0.001
                || self.velocity.abs() > 0.001
            {
                let last = self.anim_at.replace(now).unwrap_or(now);
                let dt = now.duration_since(last).as_secs_f32().clamp(0., 0.05);
                if dt > 0. {
                    let target = self.target as f32;
                    let displacement = self.display - target;
                    let coefficient = self.velocity + SCROLL_OMEGA * displacement;
                    let decay = (-SCROLL_OMEGA * dt).exp();
                    let next = target + (displacement + coefficient * dt) * decay;
                    self.velocity = (self.velocity - SCROLL_OMEGA * coefficient * dt) * decay;
                    self.display = next;
                    if (next - target).abs() < 0.002 && self.velocity.abs() < 0.002 {
                        self.display = target;
                        self.velocity = 0.;
                        self.anim_at = None;
                    }
                }
                window.request_animation_frame();
            } else {
                self.display = self.target as f32;
                self.velocity = 0.;
                self.anim_at = None;
            }
        }
        let fan_target = match self.manual.is_some() {
            true => 0.,
            false => 1.,
        };
        if (self.fan_mix - fan_target).abs() > 0.001 {
            let now = Instant::now();
            let dt = now.duration_since(self.fan_at).as_secs_f32().clamp(0., 0.05);
            self.fan_at = now;
            let step = 1. - (-dt * 6.).exp();
            self.fan_mix += (fan_target - self.fan_mix) * step;
            window.request_animation_frame();
        } else {
            self.fan_mix = fan_target;
        }
        if self.manual.is_some() && playing && self.drag.is_none() && self.reset.is_none() {
            self.spawn_manual_reset(cx);
        }
        let stage_w = stage.size.width.as_f32();
        let stage_h = stage.size.height.as_f32();
        let fade = (stage_h * 0.14).max(1.);
        let mut paint_lines = Vec::new();
        let mut hits = Vec::new();
        if len > 0 && stage_w >= 80. && stage_h >= 80. {
            let lines = lines.as_ref().unwrap();
            let left = (stage_w * 0.024).clamp(14., 38.);
            let right = (stage_w * 0.033).clamp(26., 52.);
            let width = (stage_w - left - right).max(48.);
            let viewport_w = window.viewport_size().width.as_f32();
            let (current_base, neighbor_base) = match self.titled {
                true => (
                    (stage_w * 0.095).clamp(22., 42.),
                    (stage_w * 0.075).clamp(18., 30.),
                ),
                false => (
                    (viewport_w * 0.031).clamp(34., 42.),
                    (viewport_w * 0.022).clamp(26., 30.),
                ),
            };
            let current_size = (current_base * self.scale).clamp(12., 84.);
            let neighbor_size = (neighbor_base * self.scale).clamp(10., 62.);
            let target = self.target.min(len - 1);
            let range = window_range(target, len);
            let active_plan = self.plan(
                &lines[target].text,
                px(current_size),
                px(width),
                true,
                window,
            );
            let mut visible = Vec::with_capacity(range.len());
            let mut neighbor_height: f32 = 0.;
            for index in range {
                let plan = match index == target {
                    true => active_plan.clone(),
                    false => self.plan(
                        &lines[index].text,
                        px(neighbor_size),
                        px(width),
                        false,
                        window,
                    ),
                };
                if index != target {
                    neighbor_height = neighbor_height.max(plan.height);
                }
                visible.push((index, plan));
            }
            let focus = focus_of(active_plan.height, neighbor_height, stage_h);
            self.focus_px = focus;
            for (index, plan) in visible {
                let active = index == target;
                let scrolling = self.manual.is_some();
                let pose = Pose::of(
                    index as f32 - self.display,
                    focus,
                    stage_h,
                    width,
                    self.fan_mix,
                    active,
                    scrolling,
                );
                let top = stage_h / 2. - plan.height / 2.;
                let anchor_x = left - width * 0.5;
                let anchor_y = top + plan.height / 2.;
                let (span_top, span_bottom) = rotated_vspan(
                    left,
                    top,
                    width,
                    plan.height,
                    pose.rot,
                    anchor_x,
                    anchor_y,
                );
                let span_top = span_top + pose.y;
                let span_bottom = span_bottom + pose.y;
                let edge = smoothstep(0., fade, span_top)
                    * smoothstep(0., fade, stage_h - span_bottom);
                if !active && edge <= 0.002 {
                    continue;
                }
                let blur = pose.blur.round().clamp(0., 5.) as u8;
                let (path, svg) = self.svg(&plan, active, blur);
                let color = match active {
                    true => theme.foreground,
                    false => theme.muted_foreground,
                }
                .opacity(pose.opacity * edge);
                let bounds = Bounds::new(
                    point(stage.origin.x + px(left), stage.origin.y + px(top)),
                    Size::new(px(width), px(plan.height)),
                );
                hits.push(Hit {
                    index,
                    left,
                    top,
                    width,
                    height: plan.height,
                    rot: pose.rot.to_radians(),
                    anchor_x,
                    anchor_y,
                    x_comp: pose.x,
                    y_comp: pose.y,
                });
                paint_lines.push(PaintLine {
                    bounds,
                    path,
                    svg,
                    pose,
                    color,
                });
            }
        }
        self.hits = hits;
        self.stage_view(cx, paint_lines, px(fade))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: u64, text: &str) -> LyricsLine {
        LyricsLine {
            start: Duration::from_millis(start),
            end: None,
            text: text.to_owned(),
            romanized: None,
            words: None,
            secondary: Vec::new(),
            voice: music::Voice::Lead,
        }
    }

    #[test]
    fn the_sung_line_rests_at_the_arc_origin() {
        let pose = Pose::of(0., 112., 224., 400., 1., true, false);
        assert!(pose.x.abs() < 0.001);
        assert!(pose.y.abs() < 0.001);
        assert!(pose.rot.abs() < 0.001);
        assert_eq!(pose.opacity, 1.);
        assert_eq!(pose.blur, 0.);
    }

    #[test]
    fn the_fan_reaches_thirty_degrees_at_the_viewport_edge() {
        let pose = Pose::of(1., 112., 224., 400., 1., false, false);
        assert!((pose.y - 112.).abs() < 0.01);
        assert!((pose.rot - 30.).abs() < 0.001);
        assert!((pose.x - 400. * 0.5 / 3.).abs() < 0.01);
        assert_eq!(pose.opacity, 0.3);
        assert_eq!(pose.blur, 5.);
        let far = Pose::of(5., 112., 224., 400., 1., false, false);
        assert!((far.rot - 30.).abs() < 0.001);
        assert_eq!(far.opacity, 0.3);
    }

    #[test]
    fn scrolling_flattens_and_clears_the_haze() {
        let pose = Pose::of(1., 112., 224., 400., 0., false, true);
        assert!(pose.rot.abs() < 0.001);
        assert!(pose.x.abs() < 0.001);
        assert_eq!(pose.blur, 0.);
    }

    #[test]
    fn the_window_holds_eleven_lines_around_the_sung_one() {
        assert_eq!(window_range(0, 20), 0..11);
        assert_eq!(window_range(5, 20), 0..11);
        assert_eq!(window_range(6, 20), 1..12);
        assert_eq!(window_range(19, 20), 9..20);
        assert_eq!(window_range(2, 5), 0..5);
        assert_eq!(window_range(0, 0), 0..0);
    }

    #[test]
    fn focus_keeps_line_spacing_and_the_stage_share() {
        assert_eq!(focus_of(42., 30., 600.), 112.);
        assert_eq!(focus_of(42., 0., 300.), 71.);
        assert_eq!(focus_of(10., 10., 100.), 43.);
    }

    #[test]
    fn the_active_line_follows_its_start_time() {
        let lines = [line(0, "a"), line(1000, "b"), line(2000, "c")];
        assert_eq!(active_index(&lines, Duration::ZERO), 0);
        assert_eq!(active_index(&lines, Duration::from_millis(1500)), 1);
        assert_eq!(active_index(&lines, Duration::from_millis(9000)), 2);
    }

    #[test]
    fn a_rotated_line_is_hit_in_its_own_frame() {
        let hit = Hit {
            index: 0,
            left: 10.,
            top: 50.,
            width: 200.,
            height: 40.,
            rot: 0.,
            anchor_x: -90.,
            anchor_y: 70.,
            x_comp: 0.,
            y_comp: 0.,
        };
        assert!(hit.holds(point(px(110.), px(70.))));
        assert!(!hit.holds(point(px(0.), px(0.))));
    }
}