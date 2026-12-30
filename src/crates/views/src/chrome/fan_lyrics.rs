//! 扇形歌词：独立于默认歌词 sheet 的弧形滚轮布局。
//!
//! 每行按 6° 落在半径 `focus / sin(6°)` 的圆弧上；当前播放句停在弧线右端。
//! 鼠标滚动只移动浏览列表，不切换当前句；手动浏览时压平成普通列表态，
//! 停手 3 秒后回到当前句。
//!
//! 文字不走位图：整行的字形轮廓（见 `shared::glyphs`）交给 GPUI 的矢量路径渲染，
//! 旋转、缩放都写进路径本身，由 GPU 逐像素算绕数，任何角度、任何字号都是精确的
//! 抗锯齿边缘。滚动期间没有重光栅，也就没有位图可缓存、可过期。
//!
//! 字号、透明度、角度和位置都是「这一行离焦点几行」的连续函数，换句时逐帧过渡，
//! 不再整行跳变。弧线把远处的行向左带回多少有上限；长句折成两行，再长就缩字号，
//! 任何一行都不会被舞台的边界切掉。

use std::{
    cell::Cell,
    collections::HashMap,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, FillOptions, FillRule, FocusHandle, Font, Hsla,
    IntoElement, LayerFilter, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder,
    PathStyle, Pixels, Point, Render, ScrollEvent, SharedString, Size, Styled, Task, TextStyle, Window,
    WindowTextSystem, accesskit::Role, canvas, div, linear_color_stop, linear_gradient, point, px,
};
use i18n::t;
use music::{Lyrics, LyricsLine};
use state::{AppSettings, Playback};
use ui::ActiveTheme as _;

use super::aside::{lyric_row_metrics, lyrics_frame_scale};
use crate::shared::{
    cover_color, effects,
    glyphs::{self, Faces, Outline, Verb},
    quiet, typeface,
};

const MANUAL_REST: Duration = Duration::from_secs(2);
const WHEEL_STEP: f32 = 32.;
const DRAG_START: f32 = 5.;
const LINE_HEIGHT_RATIO: f32 = 1.35;
/// 字身四周的空白：留给笔画出头和相邻两行的间距。
const PAD_X: f32 = 12.;
const PAD_Y: f32 = 10.;
/// 一行歌词最多折成几行，再长就缩字号。
const MAX_ROWS: usize = 2;
const MIN_SIZE: f32 = 12.;
const MAX_ARC: f32 = 1.5625;
/// 歌词离舞台左缘至少这么远：装得下弧线的左移和旋转扫出的角。
const LEFT_MIN: f32 = 60.;
const LEFT_MAX: f32 = 72.;
/// 全屏扇形把画布向左多铺一条，边界落在画出来的墨迹和模糊尾巴之外。
const LEFT_BLEED_SLACK: f32 = 64.;
const PLAN_CACHE_LIMIT: usize = 512;
const OUTLINE_CACHE_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    /// 离舞台中线与弧线原点的偏移。
    x: f32,
    y: f32,
    /// 顺时针为正的转角，弧度。
    rot: f32,
}

impl Pose {
    fn of(
        slot: f32,
        focus: f32,
        list_y: f32,
        fan_mix: f32,
        angle: f32,
        arc_scale: f32,
    ) -> Self {
        let theta = (slot * angle).clamp(-MAX_ARC, MAX_ARC);
        let radius = focus / angle.sin();
        Self {
            x: -radius * (1. - theta.cos()) * arc_scale * fan_mix,
            y: list_y * (1. - fan_mix) + radius * theta.sin() * fan_mix,
            rot: theta * fan_mix,
        }
    }
}

/// 示例网页里每远一行淡 25%，最低 5%；压平成列表时邻行统一 40%。
fn alpha_of(slot: f32, fan_mix: f32, falloff: f32) -> f32 {
    let fan = (1. - falloff * slot.abs()).max(0.05);
    let list = 0.4;
    list + (fan - list) * fan_mix
}

/// 转起来的字身从中线向上、向下各伸出多远。字身的右端转起来会探出去：顺时针转
/// （右端向下）算进下伸，逆时针转算进上伸。

#[derive(Debug)]
struct LinePlan {
    /// 实际字号，缩过就比上限小。
    size: f32,
    rows: Vec<Rc<Outline>>,
    /// 字身最左与最右的墨迹。
    left: f32,
    right: f32,
    line_height: f32,
    ascent: f32,
    descent: f32,
}

impl LinePlan {
    /// 整块字身的高，含上下留白。
    fn height(&self) -> f32 {
        self.rows.len() as f32 * self.line_height + PAD_Y * 2.
    }

    /// 整块字身的宽，含左右留白。
    fn width(&self) -> f32 {
        (self.right - self.left).max(0.) + PAD_X * 2.
    }

    /// 第 `row` 行的基线离字身顶多远。
    fn baseline(&self, row: usize) -> f32 {
        PAD_Y
            + row as f32 * self.line_height
            + (self.line_height - self.ascent - self.descent).max(0.) / 2.
            + self.ascent
    }
}

struct PaintLine {
    plan: Rc<LinePlan>,
    /// 字号的缩放：焦点行是 1，邻行小于 1。
    scale: f32,
    pose: Pose,
    /// 旋转与缩放绕的支点，是字身在舞台里的左缘中点。
    pivot: Point<Pixels>,
    /// 这一行转好之后占的窗口矩形，模糊按它合成。
    bounds: Bounds<Pixels>,
    color: Hsla,
    blur: Pixels,
    /// 当前句每一段的填色进度，行号与 0..1 的填色比例。
    karaoke: Vec<(usize, f32)>,
    karaoke_color: Hsla,
    /// 离焦点多远，远的先画。
    away: f32,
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

#[derive(Clone, Copy)]
struct Drag {
    start_y: f32,
    start_position: f32,
    position: f32,
    moved: bool,
}

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0).max(0.001)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// 舞台上上下各留几行的位置：按舞台高度算，最少放得下当前句前后各几句，最多到弧线
/// 转过直角之前。
fn window_range(display: f32, stage_h: f32, focus: f32, len: usize) -> Range<usize> {
    if len == 0 {
        return 0..0;
    }
    let reach = ((stage_h / 2. + focus) / (focus * 0.8))
        .ceil()
        .clamp(5., 14.) as usize;
    let start = (display.floor() as usize).saturating_sub(reach);
    let end = ((display.ceil() as usize) + reach + 1).min(len);
    start..end.max(start)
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

/// 单调三次插值：默认歌词的换色速度就是这样平滑地穿过每个词的起止。
fn monotone(keys: &[(f32, f32)], at: f32) -> f32 {
    let (Some(&(first, _)), Some(&(end, last))) = (keys.first(), keys.last()) else {
        return 0.;
    };
    if at <= first {
        return 0.;
    }
    if at >= end {
        return last;
    }
    let segment = keys.windows(2).position(|pair| at < pair[1].0).unwrap_or(0);
    let slope = |index: usize| {
        let (t0, x0) = keys[index];
        let (t1, x1) = keys[index + 1];
        (x1 - x0) / (t1 - t0).max(f32::EPSILON)
    };
    let span = |index: usize| keys[index + 1].0 - keys[index].0;
    let tangent = |index: usize| {
        if index == 0 || index + 1 >= keys.len() {
            return 0.;
        }
        let (before, after) = (slope(index - 1), slope(index));
        if before <= 0. || after <= 0. {
            return 0.;
        }
        let (left, right) = (span(index - 1), span(index));
        let (w1, w2) = (2. * right + left, right + 2. * left);
        (w1 + w2) / (w1 / before + w2 / after)
    };
    let (t0, x0) = keys[segment];
    let (_, x1) = keys[segment + 1];
    let h = span(segment).max(f32::EPSILON);
    let s = ((at - t0) / h).clamp(0., 1.);
    let (s2, s3) = (s * s, s * s * s);
    (2. * s3 - 3. * s2 + 1.) * x0
        + (s3 - 2. * s2 + s) * h * tangent(segment)
        + (-2. * s3 + 3. * s2) * x1
        + (s3 - s2) * h * tangent(segment + 1)
}

/// 当前句逐字填到哪：有逐字时间就沿词起止铺一条平滑曲线，没有就按整句时间线性走。
fn karaoke_ratio(
    line: &LyricsLine,
    position: Duration,
    fallback_end: Option<Duration>,
) -> Option<f32> {
    if let Some(words) = line.words.as_deref().filter(|words| !words.is_empty()) {
        let mut keys: Vec<(f32, f32)> = Vec::new();
        let mut total = 0.;
        let mut push = |time: f32, reach: f32| match keys.last_mut() {
            Some(last) if time <= last.0 => last.1 = last.1.max(reach),
            _ => keys.push((time, reach)),
        };
        for word in words {
            let count = word
                .text
                .chars()
                .filter(|letter| !letter.is_whitespace())
                .count() as f32;
            if count == 0. {
                continue;
            }
            let start = word.start.max(line.start);
            let end = word.end.max(start);
            if end <= start {
                continue;
            }
            push(start.as_secs_f32(), total);
            total += count;
            push(end.as_secs_f32(), total);
        }
        if keys.len() >= 2 && total > 0. {
            return Some(
                (monotone(&keys, position.as_secs_f32()) / total).clamp(0., 1.),
            );
        }
    }
    let end = line.sung_end().or(line.end).or(fallback_end)?;
    if end <= line.start {
        return Some(match position >= line.start {
            true => 1.,
            false => 0.,
        });
    }
    Some(
        (position.saturating_sub(line.start).as_secs_f32()
            / (end - line.start).as_secs_f32())
        .clamp(0., 1.),
    )
}

/// 压平列表里每一行相对 `base_pos` 的中心；相邻两行各让半个字身，再加默认行间距。
/// `anchor` 是列表在两行之间连续滚动时的偏移。
fn list_offsets(
    heights: &[f32],
    base_pos: usize,
    ceil_pos: usize,
    share: f32,
    gap: f32,
) -> (Vec<f32>, f32) {
    let mut centers = vec![0.; heights.len()];
    if heights.is_empty() {
        return (centers, 0.);
    }
    let base_pos = base_pos.min(heights.len() - 1);
    let ceil_pos = ceil_pos.min(heights.len() - 1);
    for pos in base_pos + 1..heights.len() {
        centers[pos] =
            centers[pos - 1] + (heights[pos - 1] + heights[pos]) / 2. + gap;
    }
    for pos in (0..base_pos).rev() {
        centers[pos] =
            centers[pos + 1] - (heights[pos] + heights[pos + 1]) / 2. - gap;
    }
    let anchor = centers[ceil_pos] * share.clamp(0., 1.);
    (centers, anchor)
}

/// 转起来的字身从中线向上、向下各伸出多远。字身的右端转起来会探出去：顺时针转
/// （右端向下）算进下伸，逆时针转算进上伸。
fn span(half: f32, reach: f32, rot: f32) -> (f32, f32) {
    let (sin, cos) = rot.sin_cos();
    let up = half * cos + if sin < 0. { reach * -sin } else { 0. };
    let down = half * cos + if sin > 0. { reach * sin } else { 0. };
    (up, down)
}

/// 排下 `text` 的头一段，交回这一段和它用掉的字节数。DirectWrite 负责找断点，成形后的
/// 墨迹负责核对：两边的回退字体时有出入，这一段放不下就把折行宽度按比例收一点重排。
fn head(
    text: &str,
    size: f32,
    available: f32,
    font: &Font,
    text_system: &WindowTextSystem,
    outlines: &mut HashMap<(String, u32), Rc<Outline>>,
    faces: &Faces,
) -> (String, usize) {
    let mut width = available;
    let mut row = String::new();
    let mut used = text.len();
    for _ in 0..5 {
        let mut run = TextStyle::default().to_run(text.len());
        run.font = font.clone();
        let shaped = text_system.shape_text(
            SharedString::from(text.to_owned()),
            px(size),
            &[run],
            Some(px(width)),
            // 只取头一处折行；限成一段的话排版器就干脆不折了。
            Some(2),
        );
        let Ok(lines) = shaped else {
            break;
        };
        let Some(line) = lines.first() else {
            break;
        };
        // 第一处折行的头一个字之前是这一段；没有折行就是整个段落。
        let start = line
            .wrap_boundaries()
            .first()
            .and_then(|boundary| {
                line.unwrapped_layout
                    .runs
                    .get(boundary.run_ix)
                    .and_then(|run| run.glyphs.get(boundary.glyph_ix))
            })
            .map_or(line.text.len(), |glyph| glyph.index);
        used = start.min(text.len());
        row = text[..used].trim_end().to_owned();
        if row.is_empty() {
            break;
        }
        let right = outline_of(outlines, &row, size, faces, font.family.as_ref()).right();
        if right <= available || width <= 1. {
            break;
        }
        width = (width * available / right * 0.97).max(1.);
    }
    (row, used.max(1))
}

/// 按舞台宽度把一行歌词折起来，最多 `limit` 段，交回每一段和歌词是否排完。
fn wrap(
    text: &str,
    size: f32,
    available: f32,
    limit: usize,
    font: &Font,
    text_system: &WindowTextSystem,
    outlines: &mut HashMap<(String, u32), Rc<Outline>>,
    faces: &Faces,
) -> (Vec<String>, bool) {
    let mut rows = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() && rows.len() < limit {
        let (row, used) = head(rest, size, available, font, text_system, outlines, faces);
        rows.push(row);
        rest = rest[used.min(rest.len())..].trim_start();
    }
    let complete = rest.is_empty();
    if rows.is_empty() {
        rows.push(String::new());
    }
    (rows, complete)
}

fn outline_of(
    outlines: &mut HashMap<(String, u32), Rc<Outline>>,
    text: &str,
    size: f32,
    faces: &Faces,
    family: &str,
) -> Rc<Outline> {
    let key = (text.to_owned(), size.to_bits());
    if let Some(outline) = outlines.get(&key) {
        return outline.clone();
    }
    if outlines.len() >= OUTLINE_CACHE_LIMIT {
        outlines.clear();
    }
    let outline = Rc::new(glyphs::outline(text, size, family, faces));
    outlines.insert(key, outline.clone());
    outline
}

/// 把一行歌词排进 `width` 宽的字身：最多 [`MAX_ROWS`] 段，排不下就把字号一路缩到
/// [`MIN_SIZE`]，再排不下才继续往下折。每一段的墨迹都按成形后的轮廓量过，字不会越出
/// 字身四周的空白。
fn fit_text(
    text: &str,
    cap: f32,
    width: f32,
    faces: &Faces,
    text_system: &WindowTextSystem,
    outlines: &mut HashMap<(String, u32), Rc<Outline>>,
    font: &Font,
) -> LinePlan {
    let available = (width - PAD_X * 2.).max(24.);
    let mut size = cap.max(MIN_SIZE);
    let mut rows = Vec::new();
    for _ in 0..40 {
        let unlimited = size <= MIN_SIZE;
        let limit = match unlimited {
            true => usize::MAX,
            false => MAX_ROWS,
        };
        let (wrapped, complete) = wrap(
            text,
            size,
            available,
            limit,
            font,
            text_system,
            outlines,
            faces,
        );
        rows = wrapped
            .iter()
            .map(|row| outline_of(outlines, row, size, faces, font.family.as_ref()))
            .collect();
        let widest = rows.iter().map(|row| row.right()).fold(0., f32::max);
        if unlimited || (complete && widest <= available) {
            break;
        }
        // 排不下就按比例缩字号：先按整句的墨迹估一个上限，再按多出来的段数收紧。
        let whole = outline_of(outlines, text.trim(), size, faces, font.family.as_ref())
            .width()
            .max(1.);
        let by_width = MAX_ROWS as f32 * available / whole;
        let by_rows = MAX_ROWS as f32 / rows.len().max(MAX_ROWS) as f32;
        let next = size * by_width.min(by_rows) * 0.9;
        size = (next.max(MIN_SIZE).min(size - 0.5) * 2.).round() / 2.;
    }
    let font_id = text_system.resolve_font(font);
    let ascent = text_system.ascent(font_id, px(size)).as_f32();
    let descent = text_system.descent(font_id, px(size)).as_f32().abs();
    let left = rows
        .iter()
        .map(|row| row.left())
        .fold(f32::INFINITY, f32::min)
        .min(0.);
    let right = rows
        .iter()
        .map(|row| row.right())
        .fold(f32::NEG_INFINITY, f32::max)
        .max(0.);
    LinePlan {
        size,
        rows,
        left,
        right,
        line_height: size * LINE_HEIGHT_RATIO,
        ascent,
        descent,
    }
}

/// 把一段轮廓按 `map` 换到舞台坐标系里，接在路径后面。
fn trace(
    builder: &mut PathBuilder,
    outline: &Outline,
    baseline: f32,
    map: &impl Fn(f32, f32) -> Point<Pixels>,
) {
    for verb in &outline.verbs {
        match *verb {
            Verb::Move(at) => builder.move_to(map(PAD_X + at[0], baseline + at[1])),
            Verb::Line(at) => builder.line_to(map(PAD_X + at[0], baseline + at[1])),
            Verb::Quad(at, control) => builder.curve_to(
                map(PAD_X + at[0], baseline + at[1]),
                map(PAD_X + control[0], baseline + control[1]),
            ),
            Verb::Cubic(at, first, second) => builder.cubic_bezier_to(
                map(PAD_X + at[0], baseline + at[1]),
                map(PAD_X + first[0], baseline + first[1]),
                map(PAD_X + second[0], baseline + second[1]),
            ),
            Verb::Close => builder.close(),
        }
    }
}

/// 一行的路径：几段文字并成一条，绕支点缩放、旋转之后落在舞台上。
fn path_of(line: &PaintLine) -> anyhow::Result<gpui::Path> {
    let plan = &line.plan;
    let (sin, cos) = line.pose.rot.sin_cos();
    let half = plan.height() / 2.;
    // 绕支点先缩放再旋转，最后整体挪到位。
    let map = |x: f32, y: f32| {
        let x = x * line.scale;
        let y = y * line.scale;
        line.pivot
            + point(
                px(x * cos - y * sin + line.pose.x),
                px(x * sin + y * cos + line.pose.y),
            )
    };
    let mut builder = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
        fill_rule: FillRule::NonZero,
    }));
    for (row, outline) in plan.rows.iter().enumerate() {
        trace(&mut builder, outline, plan.baseline(row) - half, &map);
    }
    builder.build()
}

/// 同一行里某一段的前缀轮廓，按整行的位置画，用于逐字填色。
fn path_of_row(line: &PaintLine, row: usize, outline: &Outline) -> anyhow::Result<gpui::Path> {
    let plan = &line.plan;
    let Some(_) = plan.rows.get(row) else {
        anyhow::bail!("the karaoke row is out of range");
    };
    let (sin, cos) = line.pose.rot.sin_cos();
    let half = plan.height() / 2.;
    let map = |x: f32, y: f32| {
        let x = x * line.scale;
        let y = y * line.scale;
        line.pivot
            + point(
                px(x * cos - y * sin + line.pose.x),
                px(x * sin + y * cos + line.pose.y),
            )
    };
    let mut builder = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
        fill_rule: FillRule::NonZero,
    }));
    trace(&mut builder, outline, plan.baseline(row) - half, &map);
    builder.build()
}

/// 画一行。整行没有笔画的（空行、只有空白的行）不画。
fn paint_line(line: &PaintLine, window: &mut Window) {
    if line.plan.rows.iter().all(|row| row.is_empty()) {
        return;
    }
    let paint = |window: &mut Window| {
        if let Ok(path) = path_of(line) {
            window.paint_path(path, line.color);
        }
        for (row, fill) in &line.karaoke {
            let Some(outline) = line.plan.rows.get(*row) else {
                continue;
            };
            if outline.is_empty() || *fill <= 0.001 {
                continue;
            }
            if let Ok(path) = path_of_row(line, *row, outline) {
                // 和默认歌词一样：填色前沿先把放大器伸过行尾，柔边因此始终有一个完整宽度；
// 填满时柔边整体落在字身后面，整行是实的，不会一直停在半透明尾巴。
                let width = outline.width().max(1.);
                let fade = (line.plan.size * 1.2 / width).clamp(0.02, 0.8);
                let front = fill.clamp(0., 1.);
                let reach = front * (1. + fade);
                let color = linear_gradient(
                    90.,
                    linear_color_stop(line.karaoke_color, (reach - fade).max(0.)),
                    linear_color_stop(line.karaoke_color.opacity(0.), reach),
                );
                window.paint_path(path, color);
            }
        }
    };
    if line.blur > px(0.05) {
        let filter = LayerFilter {
            blur: Some(line.blur),
            ..LayerFilter::default()
        };
        window.with_filter(line.bounds, filter, px(0.), paint);
        return;
    }
    paint(window);
}

pub(crate) struct FanLyrics {
    lyrics: gpui::Entity<state::Lyrics>,
    playback: gpui::Entity<Playback>,
    settings: gpui::Entity<AppSettings>,
    focus: FocusHandle,
    stage: Rc<Cell<Bounds<Pixels>>>,
    /// 画布向左多铺出去的像素：弧线把远行带出列宽时，硬裁边界落在可见处之外。
    bleed: f32,
    titled: bool,
    scale: f32,
    lines: Option<std::sync::Arc<[LyricsLine]>>,
    scene_key: String,
    current: usize,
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
    hovered: Option<usize>,
    pointer: Option<Point<Pixels>>,
    wheel_sum: f32,
    wheel_at: Instant,
    suppress_click: Option<Instant>,
    focus_px: f32,
    hits: Vec<Hit>,
    plans: HashMap<String, Rc<LinePlan>>,
    outlines: HashMap<(String, u32), Rc<Outline>>,
    /// 排版时用的那一轮字体；系统字体到位后换一轮，排过的行全部重来。
    generation: u64,
    /// 上次排轮廓用的歌词字体家族；切换歌词字体后排过的行全部重来。
    font: Option<String>,
    cover: Option<String>,
    accent_dark: Option<bool>,
    accent: Option<Hsla>,
    accent_task: Option<Task<()>>,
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
            bleed: 0.,
            titled: true,
            scale: 1.,
            lines: None,
            scene_key: String::new(),
            current: 0,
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
            hovered: None,
            pointer: None,
            wheel_sum: 0.,
            wheel_at: Instant::now(),
            suppress_click: None,
            focus_px: 1.,
            hits: Vec::new(),
            plans: HashMap::new(),
            outlines: HashMap::new(),
            generation: 0,
            font: None,
            cover: None,
            accent_dark: None,
            accent: None,
            accent_task: None,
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

    /// 逐字填色的封面主色；开关关掉时播放器不取样，改用主题强调色。
    fn sync_accent(&mut self, cx: &mut Context<Self>) {
        let on = self.settings.read(cx).lyrics_cover_color();
        let cover = on
            .then(|| {
                self.playback
                    .read(cx)
                    .shown_track(cx)
                    .and_then(|track| track.cover)
            })
            .flatten();
        let dark = cx.theme().background.l < 0.5;
        if self.cover == cover && self.accent_dark == Some(dark) {
            return;
        }
        self.cover = cover.clone();
        self.accent_dark = Some(dark);
        match cover {
            Some(url) => {
                let sampled = ui::palette(SharedString::from(url.clone()), cx);
                self.accent_task = Some(cx.spawn(async move |this, cx| {
                    let palette = sampled.await;
                    let accent = palette
                        .primary
                        .and_then(|colour| cover_color::accent(colour, dark));
                    this.update(cx, |this, cx| {
                        if this.cover.as_deref() == Some(url.as_str()) {
                            this.accent = accent;
                            cx.notify();
                        }
                    })
                    .ok();
                }));
            }
            None => {
                self.accent_task = None;
                self.accent = None;
            }
        }
    }

    fn plan(
        &mut self,
        text: &str,
        cap: f32,
        width: f32,
        faces: &Faces,
        text_system: &WindowTextSystem,
        font: &Font,
    ) -> Rc<LinePlan> {
        let key = format!("{:08x}:{:08x}:{text}", cap.to_bits(), width.to_bits());
        if let Some(plan) = self.plans.get(&key) {
            return plan.clone();
        }
        if self.plans.len() >= PLAN_CACHE_LIMIT {
            self.plans.clear();
        }
        let plan = Rc::new(fit_text(
            text,
            cap,
            width,
            faces,
            text_system,
            &mut self.outlines,
            font,
        ));
        self.plans.insert(key, plan.clone());
        plan
    }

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
        self.hovered = None;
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
                if this.hovered.is_some() {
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

    fn key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if event.button != MouseButton::Left {
            return;
        }
        self.pointer = Some(event.position);
        self.manual_gen += 1;
        self.reset = None;
        self.drag = Some(Drag {
            start_y: event.position.y.as_f32(),
            start_position: self.display,
            position: self.display,
            moved: false,
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.pointer = Some(event.position);
        if event.pressed_button != Some(MouseButton::Left) {
            let stage = self.stage.get();
            let local = point(
                event.position.x - stage.origin.x - px(self.bleed),
                event.position.y - stage.origin.y,
            );
            let hovered = self
                .hits
                .iter()
                .rev()
                .find(|hit| hit.holds(local))
                .map(|hit| hit.index);
            if hovered != self.hovered {
                self.hovered = hovered;
                cx.notify();
            }
            return;
        }
        if self.hovered.take().is_some() {
            cx.notify();
        }
        let Some(len) = self.lines.as_ref().map(|lines| lines.len()) else {
            return;
        };
        if len == 0 {
            return;
        }
        let index = {
            let Some(drag) = self.drag.as_mut() else {
                return;
            };
            let delta = event.position.y.as_f32() - drag.start_y;
            if delta.abs() > DRAG_START {
                drag.moved = true;
            }
            drag.position =
                (drag.start_position - delta / self.focus_px.max(1.)).clamp(0., len as f32 - 1.);
            drag.position.round() as usize
        };
        if self.manual != Some(index) {
            self.browse(index as isize, cx);
        } else {
            cx.notify();
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        self.velocity = 0.;
        self.anim_at = None;
        if drag.moved {
            self.suppress_click = Some(Instant::now() + Duration::from_millis(100));
        }
        if self.manual.is_some() {
            self.manual_gen += 1;
            self.reset = None;
        }
        cx.notify();
    }

    fn scrolled(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        self.pointer = Some(event.position);
        let delta = event
            .delta
            .pixel_delta(px(20.), window.viewport_size())
            .y
            .as_f32();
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
            true => -1,
            false => 1,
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
        let local = point(
            position.x - stage.origin.x - px(self.bleed),
            position.y - stage.origin.y,
        );
        let hit = self.hits.iter().rev().copied().find(|hit| hit.holds(local));
        if let Some(hit) = hit {
            self.seek(hit.index, cx);
        }
    }

    fn stage_view(
        &self,
        cx: &mut Context<Self>,
        paint_lines: Vec<PaintLine>,
        fade: f32,
        bleed: f32,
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
            // 全屏时画布向左探出列宽，裁切交给探出后的画布边界；侧栏仍收紧在列里。
            .when(self.titled, |this| this.overflow_hidden())
            .track_focus(&self.focus)
            .tab_stop(true)
            .role(Role::ListBox)
            .aria_label(t!("lyrics-title"))
            .cursor_pointer()
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !*over {
                    this.hovered = None;
                    this.manual_gen += 1;
                    this.reset = None;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.key_down(event, window, cx)
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                this.scrolled(event, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.mouse_down(event, window, cx)
                }),
            )
            .on_mouse_move(
                cx.listener(|this, event: &MouseMoveEvent, _, cx| this.mouse_move(event, cx)),
            )
            .capture_any_mouse_up(cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .on_click(
                cx.listener(|this, event: &ClickEvent, window, cx| this.clicked(event, window, cx)),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        if stage.get() != bounds {
                            stage.set(bounds);
                            window.request_animation_frame();
                        }
                    },
                    move |_bounds, _, window, _| {
                        for line in &paint_lines {
                            paint_line(line, window);
                        }
                    },
                )
                .absolute()
                .top(top)
                .bottom(bottom)
                .left(px(-bleed))
                .right_0()
                // 上下边缘各化开一条：转出去的行渐隐离场，不会被舞台边界齐刷刷切断。
                // 特效关着时没有这层，改由每一行按自己的范围提前淡出。
                .when(effects(), |canvas| canvas.fade_edges(px(fade), px(fade))),
            )
            .into_any_element()
    }
}

impl Render for FanLyrics {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stage = self.stage.get();
        self.scale = self.current_scale(window, cx);
        self.sync_accent(cx);
        let theme = *cx.theme();
        let font = typeface::lyrics_font(
            self.settings.read(cx).lyrics_font(),
            &cx.text_system(),
        );
        let family = font.family.to_string();
        if self.font.as_deref() != Some(family.as_str()) {
            self.font = Some(family);
            self.plans.clear();
            self.outlines.clear();
        }
        let (
            fan_angle,
            fan_gap,
            fan_current,
            fan_neighbor,
            fan_arc,
            fan_opacity,
            fan_blur,
            fan_scroll,
            karaoke_on,
            cover_color,
            apple_music,
        ) = {
            let settings = self.settings.read(cx);
            (
                settings.fan_angle_deg().to_radians(),
                settings.fan_gap_px(),
                settings.fan_current_px(),
                settings.fan_neighbor_px(),
                settings.fan_arc_scale(),
                settings.fan_opacity_falloff(),
                settings.fan_blur_px(),
                settings.fan_scroll_ms(),
                settings.karaoke_lyrics(),
                settings.lyrics_cover_color(),
                settings.lyrics_motion_preset() == state::LyricMotionPreset::AppleMusic,
            )
        };
        let karaoke_tint = match cover_color {
            true => self.accent.unwrap_or(theme.foreground),
            false => theme.foreground,
        };
        let position = self.position(cx);
        let playing = matches!(
            self.playback.read(cx).state(),
            state::PlaybackState::Playing
        );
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
            self.manual = None;
            self.manual_gen += 1;
            self.reset = None;
            self.velocity = 0.;
            self.anim_at = None;
            self.fan_mix = 1.;
            self.fan_at = Instant::now();
            self.drag = None;
            self.hovered = None;
            let auto = lines
                .as_ref()
                .map_or(0, |lines| active_index(lines, position));
            self.current = auto;
            self.target = auto;
            self.display = auto as f32;
        }
        if len > 0 {
            let auto = active_index(lines.as_ref().unwrap(), position);
            self.current = auto;
            let target = self.manual.unwrap_or(auto).min(len - 1);
            self.target = target;
            let target = target as f32;
            let now = Instant::now();
            if cx.reduce_motion() {
                self.display = target;
                self.velocity = 0.;
                self.anim_at = None;
            } else if (self.display - target).abs() > 0.001 || self.velocity.abs() > 0.001 {
                let last = self.anim_at.replace(now).unwrap_or(now);
                let dt = now.duration_since(last).as_secs_f32().clamp(0., 0.032);
                if dt > 0. {
                    // 轻微欠阻尼的弹簧：保留滚轮连续输入的速度，停手时只有一点回弹。
                    // Apple Music 预设改用该预设自己的临界弹簧，不那么弹。
                    let (omega, damping) = match apple_music {
                        true => ((170f32).sqrt(), 2.),
                        false => ((4. / (fan_scroll / 1000.).max(0.05)), 1.8),
                    };
                    let acceleration = (target - self.display) * omega * omega
                        - damping * omega * self.velocity;
                    self.velocity += acceleration * dt;
                    self.display += self.velocity * dt;
                    if (self.display - target).abs() < 0.002 && self.velocity.abs() < 0.02 {
                        self.display = target;
                        self.velocity = 0.;
                        self.anim_at = None;
                    }
                }
                window.request_animation_frame();
            } else {
                self.display = target;
                self.velocity = 0.;
                self.anim_at = None;
            }
        }
        if let Some(drag) = self.drag.as_ref().filter(|drag| drag.moved) {
            self.display = drag.position;
            self.velocity = 0.;
            self.anim_at = None;
        }
        let fan_target = match self.manual.is_some() {
            true => 0.,
            false => 1.,
        };
        if (self.fan_mix - fan_target).abs() > 0.001 {
            let now = Instant::now();
            let dt = now
                .duration_since(self.fan_at)
                .as_secs_f32()
                .clamp(0., 0.05);
            self.fan_at = now;
            let rate = match apple_music {
                true => 9.,
                false => 6.,
            };
            let step = 1. - (-dt * rate).exp();
            self.fan_mix += (fan_target - self.fan_mix) * step;
            window.request_animation_frame();
        } else {
            self.fan_mix = fan_target;
        }
        if self.manual.is_some()
            && self.hovered.is_none()
            && self.drag.is_none()
            && self.reset.is_none()
        {
            self.spawn_manual_reset(cx);
        }
        let origin = point(stage.origin.x + px(self.bleed), stage.origin.y);
        let stage_w = (stage.size.width.as_f32() - self.bleed).max(0.);
        let stage_h = stage.size.height.as_f32();
        let fade = (stage_h * 0.14).max(1.);
        let fan_mix = self.fan_mix;
        let current = self.current;
        let mut paint_lines = Vec::new();
        let mut hits = Vec::new();
        let mut leftmost: f32 = 0.;
        if len > 0 && stage_w >= 80. && stage_h >= 80. {
            let lines = lines.as_ref().unwrap();
            let current_worded = karaoke_on
                && lines[current]
                    .words
                    .as_ref()
                    .is_some_and(|words| !words.is_empty());
            let layout_w = ((stage_w / 16.).round() * 16.).max(80.);
            let left = (layout_w * 0.062).clamp(LEFT_MIN, LEFT_MAX);
            let right = (layout_w * 0.033).clamp(26., 52.);
            let width = (layout_w - left - right).max(48.);
            let current_size =
                (((fan_current * self.scale) / 0.5).round() * 0.5).clamp(12., 84.);
            let neighbor_size =
                (((fan_neighbor * self.scale) / 0.5).round() * 0.5).clamp(10., 62.);
            let focus = (fan_gap * self.scale).max(1.);
            self.focus_px = focus;
            let faces = glyphs::faces(cx);
            if faces.generation != self.generation {
                self.generation = faces.generation;
                self.plans.clear();
                self.outlines.clear();
            }
            let text_system = window.text_system().clone();
            let last = len - 1;
            let display = self.display.clamp(0., last as f32);
            let (list_current, list_neighbor, list_gap) =
                lyric_row_metrics(self.titled, self.scale, &theme);
            let list_pitch = (list_current + list_neighbor) * ui::LEADING / 2. + list_gap;
            let spacing = focus * fan_mix + list_pitch * (1. - fan_mix);
            let range = window_range(display, stage_h, spacing.max(1.), len);
            let start = range.start;
            let mut rows: Vec<(usize, Rc<LinePlan>, f32, f32)> = Vec::with_capacity(range.len());
            for index in range {
                let plan = self.plan(
                    &lines[index].text,
                    current_size,
                    width,
                    &faces,
                    &text_system,
                    &font,
                );
                // 缩过字号的行按自己缩过的尺寸算邻行的比例，免得长句到邻行时小得看不清。
                let ratio = match plan.size < current_size {
                    true => (neighbor_size / plan.size).clamp(neighbor_size / current_size, 1.),
                    false => neighbor_size / current_size,
                };
                let fan_scale = match index == current {
                    true => 1.,
                    false => ratio,
                };
                // 压平时缩回默认歌词页的字号；路径只缩放，不重新栅格化。
                let list_target = match index == current {
                    true => list_current,
                    false => list_neighbor,
                };
                let list_scale = (list_target / plan.size).min(1.);
                let scale = list_scale + (fan_scale - list_scale) * fan_mix;
                rows.push((index, plan, scale, list_scale));
            }
            let mut karaoke_running = false;
            let karaoke_fills = match karaoke_on && current_worded {
                true => {
                    let fallback = lines.get(current + 1).map(|next| next.start);
                    match karaoke_ratio(&lines[current], position, fallback) {
                        Some(ratio) => {
                            karaoke_running = ratio < 0.9995;
                            match rows
                            .iter()
                            .find(|(index, ..)| *index == current)
                            .map(|(_, plan, ..)| plan.clone())
                        {
                            Some(plan) => {
                                let widths: Vec<f32> = plan
                                    .rows
                                    .iter()
                                    .map(|outline| outline.width())
                                    .collect();
                                let total: f32 = widths.iter().sum();
                                let mut remaining = total * ratio;
                                let mut fills = Vec::new();
                                for (row, width) in widths.into_iter().enumerate() {
                                    if width <= 0.5 {
                                        continue;
                                    }
                                    let filled = remaining.clamp(0., width);
                                    let fill = filled / width;
                                    if fill > 0.001 {
                                        fills.push((row, fill));
                                    }
                                    remaining = (remaining - width).max(0.);
                                }
                                fills
                            }
                            None => Vec::new(),
                        }
                    }
                    None => Vec::new(),
                }
                }
                false => Vec::new(),
            };
            if karaoke_running && playing {
                window.request_animation_frame();
            }
            // 压平后的列表按每一行自己的高度、以歌词页默认行间距堆叠；显示位置在两行之间
            // 移动时只平移整摞列表，行与行之间不会重叠。
            let heights: Vec<f32> = rows
                .iter()
                .map(|(_, plan, _, list_scale)| plan.height() * list_scale)
                .collect();
            let base = display.floor() as usize;
            let ceil = (display.ceil() as usize).min(last);
            let base_pos = base.saturating_sub(start).min(rows.len().saturating_sub(1));
            let ceil_pos = ceil.saturating_sub(start).min(rows.len().saturating_sub(1));
            let (centers, anchor) =
                list_offsets(&heights, base_pos, ceil_pos, display - base as f32, list_gap);
            self.focus_px = spacing;
            let pivot = point(origin.x + px(left), origin.y + px(stage_h / 2.));
            for (position, (index, plan, scale, _)) in rows.into_iter().enumerate() {
                let slot = index as f32 - display;
                let pose = Pose::of(
                    slot,
                    focus,
                    centers[position] - anchor,
                    fan_mix,
                    fan_angle,
                    fan_arc,
                );
                let center = stage_h / 2. + pose.y;
                let half = plan.height() * scale / 2.;
                let (up, down) = span(half, plan.width() * scale, pose.rot);
                // 整块字身都在舞台外面，不用画。
                if center - up > stage_h || center + down < 0. {
                    continue;
                }
                let alpha = match index == current
                    || (self.manual.is_some() && self.hovered == Some(index))
                {
                    true => 1.,
                    false => alpha_of(slot, fan_mix, fan_opacity),
                };
                let alpha = match effects() {
                    true => alpha,
                    false => {
                        alpha
                            * smoothstep(0., fade, center - up)
                            * smoothstep(0., fade, stage_h - center - down)
                    }
                };
                if alpha <= 0.004 {
                    continue;
                }
                let blur = match index == current {
                    true => 0.,
                    false => (fan_blur * slot.abs() * fan_mix).min(16.),
                };
                let (sin, cos) = pose.rot.sin_cos();
                let width_scaled = width * scale;
                let (mut min_x, mut max_x, mut min_y, mut max_y) =
                    (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
                for (corner_x, corner_y) in [
                    (0., -half),
                    (width_scaled, -half),
                    (width_scaled, half),
                    (0., half),
                ] {
                    let x = left + pose.x + corner_x * cos - corner_y * sin;
                    let y = stage_h / 2. + pose.y + corner_x * sin + corner_y * cos;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
                let pad = blur + PAD_X;
                leftmost = leftmost.min(min_x - pad);
                let bounds = Bounds::new(
                    point(origin.x + px(min_x - pad), origin.y + px(min_y - pad)),
                    Size::new(
                        px((max_x - min_x) + pad * 2.),
                        px((max_y - min_y) + pad * 2.),
                    ),
                );
                hits.push(Hit {
                    index,
                    left,
                    // 命中是在去掉位移、绕支点反转之后的坐标系里量的，所以顶边不能带 `pose.y`。
                    top: stage_h / 2. - half,
                    width,
                    height: half * 2.,
                    rot: pose.rot,
                    anchor_x: left,
                    anchor_y: stage_h / 2.,
                    x_comp: pose.x,
                    y_comp: pose.y,
                });
                let base_color = match index == current && current_worded {
                    true => quiet(&theme).opacity(alpha),
                    false => theme.foreground.opacity(alpha),
                };
                paint_lines.push(PaintLine {
                    plan,
                    scale,
                    pose,
                    pivot,
                    bounds,
                    color: base_color,
                    blur: px(blur),
                    karaoke: match index == current {
                        true => karaoke_fills.clone(),
                        false => Vec::new(),
                    },
                    karaoke_color: karaoke_tint.opacity(alpha),
                    away: slot.abs(),
                });
            }
        }
        // 远的行先画，正在唱的那一行留在最上面。
        paint_lines.sort_by(|a, b| b.away.total_cmp(&a.away));
        self.hits = hits;
        // 弧线扫出列宽的行把画布向左铺开，边界落在所有画出来的墨迹之外，硬切就看不见。
        self.bleed = match self.titled {
            true => 0.,
            false => (-leftmost + LEFT_BLEED_SLACK)
                .max(0.)
                .min(window.viewport_size().width.as_f32()),
        };
        // 列表滚动后，指针没动也可能换了一行：按新位置重算悬浮，下一帧提亮。
        if self.manual.is_some()
            && let Some(pointer) = self.pointer
        {
            let local = point(pointer.x - origin.x, pointer.y - origin.y);
            let hovered = self
                .hits
                .iter()
                .rev()
                .find(|hit| hit.holds(local))
                .map(|hit| hit.index);
            if hovered != self.hovered {
                self.hovered = hovered;
                cx.notify();
            }
        }
        self.stage_view(cx, paint_lines, fade, self.bleed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn angle() -> f32 {
        6f32.to_radians()
    }

    #[test]
    fn the_sung_line_rests_at_the_arc_origin() {
        let pose = Pose::of(0., 112., 60., 1., angle(), 1.);
        assert_eq!(
            pose,
            Pose {
                x: 0.,
                y: 0.,
                rot: 0.
            }
        );
    }

    #[test]
    fn each_row_turns_six_degrees_along_the_arc() {
        let pose = Pose::of(1., 112., 60., 1., angle(), 1.);
        assert!((pose.y - 112.).abs() < 0.01);
        assert!((pose.rot.to_degrees() - 6.).abs() < 0.001);
        // 近处的行照着圆弧走。
        let round = -(112. / angle().sin()) * (1. - angle().cos());
        assert!((pose.x - round).abs() < 0.2, "{pose:?} vs {round}");
        let far = Pose::of(5., 112., 60., 1., angle(), 1.);
        assert!((far.rot.to_degrees() - 30.).abs() < 0.001);
        assert!((far.y - 536.).abs() < 1.);
    }

    #[test]
    fn the_arc_uses_the_example_circle() {
        let radius = 112. / angle().sin();
        let fifth = -(radius * (1. - (5. * angle()).cos()));
        let far = Pose::of(5., 112., 60., 1., angle(), 1.);
        assert!((far.x - fifth).abs() < 0.1, "{far:?} vs {fifth}");
        assert!(far.x < -140.);
    }

    #[test]
    fn flattening_uses_the_default_list_pitch() {
        let pose = Pose::of(2., 112., 120., 0., angle(), 1.);
        assert_eq!(
            pose,
            Pose {
                x: 0.,
                y: 120.,
                rot: 0.
            }
        );
    }

    #[test]
    fn neighbours_fade_by_distance_like_the_example() {
        let falloff = 0.25;
        assert_eq!(alpha_of(0., 1., falloff), 1.);
        assert!((alpha_of(1., 1., falloff) - 0.75).abs() < 0.001);
        assert!((alpha_of(3., 1., falloff) - 0.25).abs() < 0.001);
        assert!((alpha_of(5., 1., falloff) - 0.05).abs() < 0.001);
        // 压平的列表里每行一样亮。
        assert!((alpha_of(5., 0., falloff) - 0.4).abs() < 0.001);
        assert_eq!(alpha_of(-2., 1., falloff), alpha_of(2., 1., falloff));
    }

    #[test]
    fn the_window_holds_enough_rows_for_the_stage() {
        assert_eq!(window_range(0., 700., 112., 20), 0..7);
        assert_eq!(window_range(10., 700., 112., 20), 4..17);
        assert_eq!(window_range(19., 700., 112., 20), 13..20);
        assert_eq!(window_range(0., 300., 71., 5), 0..5);
        assert_eq!(window_range(0., 700., 112., 0), 0..0);
        // 高舞台多留几行，但不越过弧线转过直角之前。
        assert_eq!(window_range(30., 3000., 112., 100), 16..45);
    }

    #[test]
    fn karaoke_progress_follows_the_word_times() {
        let word = |start, end, text: &str| music::LyricsWord {
            start: Duration::from_millis(start),
            end: Duration::from_millis(end),
            text: text.to_owned(),
            real_timed: true,
        };
        let line = LyricsLine {
            start: Duration::from_millis(1000),
            end: Some(Duration::from_millis(3000)),
            text: "你好".to_owned(),
            romanized: None,
            words: Some(vec![word(1000, 2000, "你"), word(2000, 3000, "好")]),
            secondary: Vec::new(),
            voice: music::Voice::Lead,
        };
        assert_eq!(karaoke_ratio(&line, Duration::from_millis(1000), None), Some(0.));
        let quarter = karaoke_ratio(&line, Duration::from_millis(1500), None).unwrap();
        assert!(quarter > 0. && quarter < 0.5, "{quarter}");
        assert!((karaoke_ratio(&line, Duration::from_millis(2000), None).unwrap() - 0.5).abs() < 0.001);
        let later = karaoke_ratio(&line, Duration::from_millis(2500), None).unwrap();
        assert!(later > 0.5 && later < 1., "{later}");
        assert_eq!(karaoke_ratio(&line, Duration::from_millis(3000), None), Some(1.));
        // 没有逐字时间时退到整句进度。
        let plain = LyricsLine { words: None, ..line };
        assert!((karaoke_ratio(&plain, Duration::from_millis(2000), None).unwrap() - 0.5).abs() < 0.001);
    }

    #[test]
    fn the_active_line_follows_its_start_time() {
        let line = |start: u64, text: &str| LyricsLine {
            start: Duration::from_millis(start),
            end: None,
            text: text.to_owned(),
            romanized: None,
            words: None,
            secondary: Vec::new(),
            voice: music::Voice::Lead,
        };
        let lines = [line(0, "a"), line(1000, "b"), line(2000, "c")];
        assert_eq!(active_index(&lines, Duration::ZERO), 0);
        assert_eq!(active_index(&lines, Duration::from_millis(1500)), 1);
        assert_eq!(active_index(&lines, Duration::from_millis(9000)), 2);
    }

    #[test]
    fn flattened_rows_keep_the_default_gap_and_never_overlap() {
        let heights = [40., 100., 40.];
        let (centers, anchor) = list_offsets(&heights, 0, 1, 0.5, 20.);
        assert_eq!(centers, vec![0., 90., 180.]);
        assert_eq!(anchor, 45.);
        let ys: Vec<f32> = centers.iter().map(|center| center - anchor).collect();
        assert_eq!(ys, [-45., 45., 135.]);
        // 相邻中心至少隔开两个字身的一半，再加默认行间距。
        for pair in 0..heights.len() - 1 {
            let least = (heights[pair] + heights[pair + 1]) / 2. + 20.;
            assert!(centers[pair + 1] - centers[pair] >= least - 0.001);
        }
        // 跨过一行时列表连续，不会跳。
        let (before_centers, before_anchor) = list_offsets(&heights, 0, 1, 0.999, 20.);
        let (after_centers, after_anchor) = list_offsets(&heights, 1, 2, 0.001, 20.);
        let row_one_before = before_centers[1] - before_anchor;
        let row_one_after = after_centers[1] - after_anchor;
        assert!((row_one_before - row_one_after).abs() < 0.2);
        let row_two_before = before_centers[2] - before_anchor;
        let row_two_after = after_centers[2] - after_anchor;
        assert!((row_two_before - row_two_after).abs() < 0.2);
    }

    #[test]
    fn a_turned_row_reaches_up_or_down_by_its_far_end() {
        let (up, down) = span(30., 400., 0.);
        assert_eq!((up, down), (30., 30.));
        // 顺时针转：右端向下探，上缘不变。
        let (up, down) = span(30., 400., 0.1);
        let (sin, cos) = 0.1f32.sin_cos();
        assert!((down - (400. * sin + 30. * cos)).abs() < 0.01);
        assert!((up - 30. * cos).abs() < 0.01);
        // 逆时针转：右端向上探。
        let (up, down) = span(30., 400., -0.1);
        assert!((up - (400. * sin + 30. * cos)).abs() < 0.01);
        assert!((down - 30. * cos).abs() < 0.01);
    }

    #[test]
    fn a_translated_row_is_hit_at_its_painted_place() {
        // 舞台中线 70、行距位移 70：字身画在 120..160，命中要在同一处。
        let hit = Hit {
            index: 0,
            left: 10.,
            top: 50.,
            width: 200.,
            height: 40.,
            rot: 0.,
            anchor_x: 10.,
            anchor_y: 70.,
            x_comp: 0.,
            y_comp: 70.,
        };
        assert!(hit.holds(point(px(110.), px(140.))));
        assert!(!hit.holds(point(px(110.), px(70.))));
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
            anchor_x: 10.,
            anchor_y: 70.,
            x_comp: 20.,
            y_comp: 0.,
        };
        assert!(hit.holds(point(px(130.), px(70.))));
        assert!(!hit.holds(point(px(20.), px(20.))));

        let rotated = Hit { rot: 0.4, ..hit };
        let center = point(
            px(10. + 100. * 0.4f32.cos() + 20.),
            px(70. + 100. * 0.4f32.sin()),
        );
        assert!(rotated.holds(center));
    }

    #[cfg(target_os = "windows")]
    mod pipeline {
        use super::*;
        use crate::shared::glyphs::testing;

        /// 排版用的是 DirectWrite，折行宽度才和界面一致，所以先把歌词字体登记进去。
        fn text_system() -> WindowTextSystem {
            let text = std::sync::Arc::new(gpui::TextSystem::new(
                gpui_platform::current_platform(false).text_system(),
            ));
            let face = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/fonts/AlimamaDongFangDaKai-Regular.ttf");
            let bytes = std::fs::read(face).expect("the lyric face");
            text.add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                .expect("the lyric face registers");
            WindowTextSystem::new(text)
        }

        fn wrapped(text: &str, size: f32, width: f32, limit: usize) -> Vec<String> {
            let (rows, complete) = wrap(
                text,
                size,
                width,
                limit,
                &typeface::lyrics(),
                &text_system(),
                &mut HashMap::new(),
                &testing::faces(),
            );
            assert!(complete || rows.len() == limit, "{text:?}");
            rows
        }

        fn fitted(text: &str, cap: f32, width: f32) -> LinePlan {
            fit_text(
                text,
                cap,
                width,
                &testing::faces(),
                &text_system(),
                &mut HashMap::new(),
                &typeface::lyrics(),
            )
        }

        #[test]
        fn wrapping_keeps_every_character_in_order() {
            let long = "这是一行非常非常长的歌词用来测试换行与裁切是否正常工作的啊";
            let rows = wrapped(long, 42., 480. - PAD_X * 2., 9);
            assert_eq!(rows.concat(), long, "{rows:?}");
            // 每一段都放得进折行宽度，头一段没有把下一行的头一个字也吞进来。
            assert_eq!(rows[0].chars().count(), 10);
            assert!(rows.iter().all(|row| row.chars().count() <= 10), "{rows:?}");

            let latin = "ABCDEFG abcdefg 1234567890 这是一行非常非常长的歌词用来测试换行与裁切是否正常工作的啊";
            let rows = wrapped(latin, 42., 480. - PAD_X * 2., 9);
            assert!(rows.len() > 2, "{rows:?}");
            let squeezed = |text: &str| text.replace(' ', "");
            assert_eq!(squeezed(&rows.concat()), squeezed(latin), "{rows:?}");
        }

        #[test]
        fn a_turned_line_builds_one_path_out_of_its_rows() {
            let pivot = point(px(60.), px(200.));
            for (text, rot, scale) in [
                ("你按照轮流发言", 0., 1.),
                (
                    "这是一行非常非常长的歌词用来测试换行与裁切是否正常工作的啊",
                    -0.3,
                    0.714,
                ),
                (
                    "Hello world foo bar baz qux quux corge grault garply waldo fred plugh",
                    0.5,
                    0.9,
                ),
            ] {
                let plan = fitted(text, 42., 520.);
                let line = PaintLine {
                    plan: Rc::new(plan),
                    scale,
                    pose: Pose {
                        x: -12.,
                        y: 96.,
                        rot,
                    },
                    pivot,
                    bounds: Bounds::default(),
                    color: gpui::white(),
                    blur: px(0.),
                    karaoke: Vec::new(),
                    karaoke_color: gpui::white(),
                    away: 1.,
                };
                let path = path_of(&line).expect("the row turns into a path");
                let _ = path;
            }
            // 空行、只有空白的行也能排出来，只是没有笔画。
            let plan = fitted("   ", 42., 520.);
            assert!(plan.rows.iter().all(|row| row.is_empty()));
        }

        #[test]
        fn an_ordinary_line_keeps_its_size_on_one_row() {
            let plan = fitted("你按照轮流发言", 42., 520.);
            assert_eq!(plan.rows.len(), 1);
            assert_eq!(plan.size, 42.);
            assert!((plan.right - 290.).abs() < 4., "{:?}", plan.right);
            assert!(plan.left >= 0.);
        }

        #[test]
        fn a_long_line_folds_into_two_rows_and_stays_inside() {
            let long = "在这一个炎热又无比漫长的夏天夜里我们大家一起走在乡间的小路上哼着歌";
            let width = 520.;
            let plan = fitted(long, 42., width);
            assert_eq!(plan.rows.len(), 2);
            let available = width - PAD_X * 2.;
            for row in &plan.rows {
                assert!(row.right() <= available, "{} > {available}", row.right());
                assert!(!row.is_empty());
            }
        }

        #[test]
        fn every_row_sits_inside_its_own_box() {
            let samples = [
                ("你按照轮流发言", 520.),
                ("却(是)自己所能做的一切", 520.),
                ("jgyfing,;!? \"'[]()<>", 520.),
                (
                    "这是一行非常非常长的歌词用来测试换行与裁切是否正常工作的啊",
                    520.,
                ),
                (
                    "ABCDEFG abcdefg 1234567890 这是一行非常非常长的歌词用来测试换行与裁切是否正常工作的啊",
                    300.,
                ),
                ("こんにちは世界 こんにちは世界 こんにちは世界", 240.),
                ("한국어 가사 한국어 가사 한국어 가사 한국어 가사", 240.),
                (
                    "Hello world foo bar baz qux quux corge grault garply waldo fred plugh",
                    260.,
                ),
                (
                    "ju\u{301}st a line with marks and brackets [{}] <>\"'&",
                    520.,
                ),
                ("", 520.),
                ("   ", 520.),
                (
                    "这是一个特别特别特别特别特别特别特别特别特别特别特别特别特别特别特别特别特别特别特别特别长的句子",
                    200.,
                ),
                (
                    "supercalifragilisticexpialidocious antidisestablishmentarianism pneumonoultramicroscopicsilicovolcanoconiosis",
                    180.,
                ),
            ];
            for (text, width) in samples {
                for cap in [42., 30., 22., 13.] {
                    let plan = fitted(text, cap, width);
                    assert!(plan.size <= cap.max(MIN_SIZE) + 0.01, "{text:?} @ {cap}");
                    assert!(!plan.rows.is_empty());
                    // 缩到下限还排不下，才允许超过两行。
                    if plan.size > MIN_SIZE {
                        assert!(plan.rows.len() <= MAX_ROWS, "{text:?} @ {cap}/{width}");
                    }
                    for (index, row) in plan.rows.iter().enumerate() {
                        let baseline = plan.baseline(index);
                        assert!(
                            PAD_X + row.left() >= -0.01,
                            "{text:?} @ {cap}/{width}: row {index} starts at {}",
                            PAD_X + row.left()
                        );
                        assert!(
                            PAD_X + row.right() <= width + 0.01,
                            "{text:?} @ {cap}/{width}: row {index} ends at {} + {PAD_X} > {width}",
                            row.right()
                        );
                        assert!(
                            baseline + row.span()[1] >= -0.01,
                            "{text:?} @ {cap}: row {index} draws above its box ({})",
                            baseline + row.span()[1]
                        );
                        assert!(
                            baseline + row.span()[3] <= plan.height() + 0.01,
                            "{text:?} @ {cap}: row {index} draws below its box ({})",
                            baseline + row.span()[3]
                        );
                    }
                }
            }
        }

        #[test]
        fn a_narrow_stage_keeps_the_focus_line_whole() {
            // 舞台再窄，当前句也是完整的：折成两行，再不行缩字号，字不越界。
            let long = "这是一行非常非常长的歌词用来测试换行与裁切是否正常工作的啊";
            for width in [520., 300., 160.] {
                let plan = fitted(long, 42., width);
                if plan.size > MIN_SIZE {
                    assert!(plan.rows.len() <= MAX_ROWS, "{width}");
                }
                assert!(plan.rows.iter().all(|row| !row.is_empty()));
                assert!(
                    plan.rows
                        .iter()
                        .all(|row| row.right() <= width - PAD_X * 2. + 0.01),
                    "{width}"
                );
                assert!(plan.size >= MIN_SIZE);
            }
        }
    }
}
