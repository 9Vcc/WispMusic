//! 经典歌词：独立于默认歌词 sheet 的纵向滚动舞台。
//!
//! 歌词保持水平，整列按行高平滑上下平移；当前句放大、提亮，远处模糊淡出。

use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::prelude::*;
use gpui::{
    accesskit::Role, canvas, div, px, AnyElement, App, Bounds, ClickEvent, Context, FocusHandle,
    FontWeight, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Render, ScrollEvent, SharedString, Size, Styled, Task, Window,
};
use i18n::t;
use music::{Lyrics, LyricsLine};
use state::{AppSettings, Playback, PlaybackState};
use ui::ActiveTheme as _;

use super::aside::lyrics_frame_scale;
use crate::shared::typeface;

const MAX_LINES: usize = 11;
const ANIM_MS: f32 = 460.;
const MANUAL_REST: Duration = Duration::from_secs(3);
const WHEEL_STEP: f32 = 32.;
const DRAG_START: f32 = 5.;
const PAD_Y: f32 = 4.;
const LINE_HEIGHT_RATIO: f32 = 1.35;
const WRAP_INSET_RATIO: f32 = 0.18;
const FADE_RATIO: f32 = 0.18;

fn active_index(lines: &[LyricsLine], position: Duration) -> usize {
    if lines.is_empty() {
        return 0;
    }
    lines
        .partition_point(|line| line.start <= position)
        .saturating_sub(1)
        .min(lines.len() - 1)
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

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0).max(0.001)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn edge_alpha(top: f32, bottom: f32, stage: f32, fade: f32) -> f32 {
    smoothstep(0., fade, top) * smoothstep(0., fade, stage - bottom)
}

#[derive(Clone)]
struct LinePlan {
    size: f32,
    width: f32,
    rows: Vec<SharedString>,
    line_height: f32,
    height: f32,
}

#[derive(Clone, Copy)]
struct Hit {
    index: usize,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

impl Hit {
    fn holds(&self, at: gpui::Point<Pixels>) -> bool {
        let x = at.x.as_f32();
        let y = at.y.as_f32();
        x >= self.left && x <= self.left + self.width && y >= self.top && y <= self.top + self.height
    }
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
    lines: Option<Arc<[LyricsLine]>>,
    scene_key: String,
    target: usize,
    display: f32,
    anim_from: f32,
    anim_at: Option<Instant>,
    manual: Option<usize>,
    manual_gen: u64,
    reset: Option<Task<()>>,
    drag: Option<Drag>,
    wheel_sum: f32,
    wheel_at: Instant,
    suppress_click: Option<Instant>,
    slot: f32,
    hits: Vec<Hit>,
    plans: HashMap<String, Rc<LinePlan>>,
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
            anim_from: 0.,
            anim_at: None,
            manual: None,
            manual_gen: 0,
            reset: None,
            drag: None,
            wheel_sum: 0.,
            wheel_at: Instant::now(),
            suppress_click: None,
            slot: 80.,
            hits: Vec::new(),
            plans: HashMap::new(),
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

    fn font(&self, active: bool) -> gpui::Font {
        let mut font = typeface::lyrics();
        font.family = SharedString::from(typeface::UI_FONT);
        font.weight = match active {
            true => FontWeight::BOLD,
            false => FontWeight::MEDIUM,
        };
        font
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
        if self.plans.len() >= 256 {
            self.plans.clear();
        }
        let font = self.font(active);
        let text_system = window.text_system();
        let wrap_inset = (size.as_f32() * WRAP_INSET_RATIO).clamp(8., 20.);
        let wrap_width = (width.as_f32() - wrap_inset).max(1.);
        let mut run = window.text_style().to_run(text.len());
        run.font = font;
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
        let line_height = size.as_f32() * LINE_HEIGHT_RATIO;
        let height = rows.len() as f32 * line_height + PAD_Y * 2.;
        let plan = Rc::new(LinePlan {
            size: size.as_f32(),
            width: width.as_f32(),
            rows,
            line_height,
            height,
        });
        self.plans.insert(key, plan.clone());
        plan
    }
}

fn visual_rows(line: &gpui::WrappedLine) -> Vec<SharedString> {
    let ordered = line
        .unwrapped_layout
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.index))
        .is_sorted();
    if !ordered {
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
        let index = (drag.start_index - delta / self.slot.max(1.)).round() as isize;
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
        let local = gpui::point(position.x - stage.origin.x, position.y - stage.origin.y);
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

    fn line_view(
        &self,
        plan: &LinePlan,
        active: bool,
        color: gpui::Hsla,
        blur: Pixels,
    ) -> gpui::Div {
        div()
            .absolute()
            .w(px(plan.width))
            .flex()
            .flex_col()
            .font(self.font(active))
            .text_size(px(plan.size))
            .line_height(px(plan.line_height))
            .text_color(color)
            .whitespace_nowrap()
            .py(px(PAD_Y))
            .when(blur > px(0.1), |this| this.blur(blur))
            .children(plan.rows.iter().cloned().map(|row| div().child(row)))
    }

    fn stage_view(
        &self,
        cx: &mut Context<Self>,
        rows: Vec<AnyElement>,
        top: Pixels,
        bottom: Pixels,
    ) -> AnyElement {
        let stage = self.stage.clone();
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
                div()
                    .absolute()
                    .top(top)
                    .bottom(bottom)
                    .left_0()
                    .right_0()
                    .overflow_hidden()
                    .child(
                        canvas(
                            move |bounds, window, _| {
                                if stage.get() != bounds {
                                    stage.set(bounds);
                                    window.request_animation_frame();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children(rows),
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
            self.manual = None;
            self.manual_gen += 1;
            self.reset = None;
            self.anim_at = None;
            self.drag = None;
            let auto = lines.as_ref().map_or(0, |lines| active_index(lines, position));
            self.target = auto;
            self.display = auto as f32;
        }
        if len > 0 {
            let auto = active_index(lines.as_ref().unwrap(), position);
            let target = self.manual.unwrap_or(auto).min(len - 1);
            if target != self.target {
                self.anim_from = self.display;
                self.anim_at = Some(Instant::now());
                self.target = target;
            }
            if cx.reduce_motion() {
                self.display = self.target as f32;
                self.anim_at = None;
            } else if let Some(at) = self.anim_at {
                let t = (at.elapsed().as_secs_f32() * 1000. / ANIM_MS).min(1.);
                self.display = self.anim_from
                    + (self.target as f32 - self.anim_from) * ui::motion::ease_in_out_cubic(t);
                if t >= 1. {
                    self.display = self.target as f32;
                    self.anim_at = None;
                } else {
                    window.request_animation_frame();
                }
            }
        }
        if self.manual.is_some() && playing && self.drag.is_none() && self.reset.is_none() {
            self.spawn_manual_reset(cx);
        }
        let (top, bottom) = match self.titled {
            true => (Pixels::ZERO, Pixels::ZERO),
            false => (px(28.), px(56.)),
        };
        let stage_w = stage.size.width.as_f32();
        let stage_h = stage.size.height.as_f32();
        let fade = (stage_h * FADE_RATIO).max(1.);
        let mut rows = Vec::new();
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
            let active_plan = self.plan(
                &lines[target].text,
                px(current_size),
                px(width),
                true,
                window,
            );
            let mut visible = Vec::with_capacity(MAX_LINES);
            let mut neighbor_height: f32 = 0.;
            for index in window_range(target, len) {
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
            let gap = (neighbor_size * 0.55).clamp(18., 48.);
            let slot = active_plan.height.max(neighbor_height) + gap;
            self.slot = slot;
            for (index, plan) in visible {
                let active = index == target;
                let distance = index as f32 - self.display;
                let y = stage_h / 2. + distance * slot - plan.height / 2.;
                let edge = edge_alpha(y, y + plan.height, stage_h, fade);
                if edge <= 0.002 {
                    continue;
                }
                let alpha = match active {
                    true => edge,
                    false => 0.30 * edge,
                };
                let blur = match active {
                    true => Pixels::ZERO,
                    false => px((2. * distance.abs()).min(8.)),
                };
                let color = match active {
                    true => theme.foreground,
                    false => theme.muted_foreground,
                }
                .opacity(alpha);
                let row = self
                    .line_view(&plan, active, color, blur)
                    .left(px(left))
                    .top(px(y));
                rows.push(row.into_any_element());
                hits.push(Hit {
                    index,
                    left,
                    top: y,
                    width,
                    height: plan.height,
                });
            }
        }
        self.hits = hits;
        self.stage_view(cx, rows, top, bottom)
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
    fn the_active_line_follows_its_start_time() {
        let lines = [line(0, "a"), line(1000, "b"), line(2000, "c")];
        assert_eq!(active_index(&lines, Duration::ZERO), 0);
        assert_eq!(active_index(&lines, Duration::from_millis(1500)), 1);
        assert_eq!(active_index(&lines, Duration::from_millis(9000)), 2);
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
    fn the_edge_fade_reaches_zero_on_the_bounds() {
        assert_eq!(edge_alpha(0., 20., 100., 18.), 0.);
        assert_eq!(edge_alpha(80., 100., 100., 18.), 0.);
        let inside = edge_alpha(40., 60., 100., 18.);
        assert!(inside > 0.9);
    }
}