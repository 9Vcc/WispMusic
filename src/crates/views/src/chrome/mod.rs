mod aside;
mod fan_lyrics;
pub(crate) mod legacy_frame;
mod lyrics_effects;
mod notice;
mod output_picker;
mod player_bar;
mod sheet;
mod sidebar_left;
mod sidebar_motion;
mod sidebar_right;
mod speed;
pub(crate) mod stroke_lyrics;
mod swipe_cue;
mod theme_invite;
mod timeline;
mod title_bar;
mod toasts;
mod toolbar;
pub(crate) mod tools;
pub(crate) mod wallpaper;
pub mod tray_menu;

pub(crate) use aside::{Aside, VerseLook, verse, verse_gap, verse_sizes};
pub use legacy_frame::install as install_legacy_client_area;
pub(crate) use notice::AppNotice;
pub(crate) use output_picker::OutputPicker;
pub(crate) use player_bar::{Held, PlayerBar};
pub(crate) use sheet::{SHEET_EDGE, inner_corners, sheet_frame};
pub(crate) use sidebar_left::SidebarLeft;
pub(crate) use sidebar_right::SidebarRight;
pub(crate) use speed::SpeedButton;
pub(crate) use swipe_cue::SwipeCue;
pub(crate) use theme_invite::ThemeInvite;
pub(crate) use timeline::Timeline;
#[cfg(target_os = "macos")]
pub use title_bar::traffic_lights;
pub(crate) use title_bar::{Busy, TitleBar, TitleBarEvent, TitleBarOptions};
pub(crate) use wallpaper::Wallpaper;
pub use toasts::ToastStack;
pub(crate) use toolbar::{Searchable, Toolbar, Tooled};

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{App, Corners, Div, Edges, Entity, Global, Pixels, SharedString, Window, div};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use state::AppSettings;
use state::{PageWidth, Wisp};
use ui::{ActiveTheme as _, MIN_CONTENT, Room, Rounding, eyebrow};

/// The radius every element touching a corner of the window rounds that corner with, or `None`
/// under server-side decorations or `Rounding::Square`. It never exceeds half the title bar's
/// height, since GPUI clamps a quad's radius to half its shorter side and the title bar would
/// otherwise draw a tighter corner than the rest of the chrome.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub(crate) fn window_radius(settings: &AppSettings, cx: &App, window: &Window) -> Option<Pixels> {
    if window.is_fullscreen() || settings.server_side_decorations() {
        return None;
    }
    match settings.window_rounding() {
        ui::Rounding::Square => None,
        rounding => Some(rounding.radius().min(cx.theme().metrics.title_bar / 2.)),
    }
}

/// [wisp] 标题 id 带行号：同一个分区键可以在队列里出现两次（Context→Queued→Context），
/// 只按 key 生成的 id 会让 debug 构建在绘制时撞上 GPUI 的 a11y 重复节点断言。
pub(crate) fn section_label(key: &'static str, index: usize, cx: &App) -> gpui::Stateful<Div> {
    div()
        .id(SharedString::from(format!("queue-section-{key}-{index}")))
        .role(Role::Heading)
        .aria_label(i18n::lookup(key, None))
        .flex()
        .flex_none()
        .items_end()
        .h(cx.theme().metrics.list_row)
        .px_2()
        .pb_1()
        .child(eyebrow(i18n::lookup(key, None), cx))
}

pub(crate) fn cap(min: Pixels, max: Pixels, keep: Pixels, window: &Window) -> Pixels {
    let room = window.viewport_size().width - keep;
    max.min(room.max(min))
}

/// The width a page takes out of a content area of `content`. The centred layout stops at
/// `page`, and the wide layout takes the whole of `content`.
/// The content area a window leaves between sidebars `left` and `right` wide.
fn content_beside(left: Pixels, right: Pixels, window: &Window) -> Pixels {
    (window.viewport_size().width - left - right).max(MIN_CONTENT)
}

/// The width a page takes out of a content area of `content` under the chosen page width.
/// This is the one place the choice is read.
fn page_of(content: Pixels, cx: &App) -> Pixels {
    let width = Wisp::global(cx).settings.read(cx).page_width();
    page_fit(content, cx.theme().metrics.page, width)
}

fn page_fit(content: Pixels, page: Pixels, width: PageWidth) -> Pixels {
    match width {
        PageWidth::Centered => content.min(page),
        PageWidth::Wide => content,
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Chrome {
    sidebar_left: Pixels,
    sidebar_right: Pixels,
    /// How wide each sidebar beside the page will be once its slide lands.
    rest_left: Pixels,
    rest_right: Pixels,
    /// The width the left sidebar leaves free for an open right sidebar, counted even while
    /// the window is too narrow to show it.
    reserved_right: Pixels,
    /// The part of a page covered by the translucent player bar.
    player_bottom: Pixels,
    /// Whether the island stands on the sheet clear of both sidebars.
    island_clear: bool,
    /// How round each corner of the page's sheet is once every sidebar has landed.
    sheet_corners: Corners<Pixels>,
}

struct Installed(Entity<Chrome>);

impl Global for Installed {}

impl Chrome {
    pub fn entity(cx: &mut App) -> Entity<Chrome> {
        if cx.try_global::<Installed>().is_none() {
            let chrome = cx.new(|_| Chrome::default());
            cx.set_global(Installed(chrome));
        }
        cx.global::<Installed>().0.clone()
    }

    /// Publishes each sidebar beside the page as how wide it shows this frame and how wide it
    /// lands once its slide ends.
    pub(crate) fn publish(
        (left, rest_left): (Pixels, Pixels),
        (right, rest_right): (Pixels, Pixels),
        reserved_right: Pixels,
        cx: &mut App,
    ) {
        let next = Self {
            sidebar_left: left,
            sidebar_right: right,
            rest_left,
            rest_right,
            reserved_right,
            player_bottom: Self::get(cx).player_bottom,
            island_clear: Self::get(cx).island_clear,
            sheet_corners: Self::get(cx).sheet_corners,
        };
        let chrome = Self::entity(cx);
        chrome.update(cx, |chrome, cx| {
            if *chrome != next {
                *chrome = next;
                cx.notify();
            }
        });
    }

    pub fn get(cx: &App) -> Self {
        cx.try_global::<Installed>()
            .map(|installed| *installed.0.read(cx))
            .unwrap_or_default()
    }

    pub fn reserved_right(cx: &App) -> Pixels {
        Self::get(cx).reserved_right
    }

    /// How round each corner of the sheet the page lies on is.
    pub fn sheet_corners(cx: &App) -> Corners<Pixels> {
        Self::get(cx).sheet_corners
    }

    /// Publishes the corners the sheet lands with once the sidebars stop moving.
    pub(crate) fn set_sheet(left: f32, right: f32, bottom: bool, cx: &mut App) {
        let (corners, _) = Self::sheet_shape(left, right, bottom, cx);
        Self::entity(cx).update(cx, |chrome, cx| {
            if chrome.sheet_corners != corners {
                chrome.sheet_corners = corners;
                cx.notify();
            }
        });
    }

    /// The corners and edges of a sheet beside sidebars shown at `left` and `right` of their
    /// breadth. A corner rounds into a sidebar and stays square against the window edge.
    pub(crate) fn sheet_shape(
        left: f32,
        right: f32,
        bottom: bool,
        cx: &App,
    ) -> (Corners<Pixels>, Edges<Pixels>) {
        let radius = cx.theme().radius.min(Rounding::Rounded.radius()) * 1.5;
        let round = |beside: f32| radius * beside.clamp(0., 1.);
        let edge = |beside: f32| match beside > 0. {
            true => SHEET_EDGE,
            false => Pixels::ZERO,
        };
        let below = match bottom {
            true => 0.,
            false => 1.,
        };
        let corners = Corners {
            top_left: round(left),
            top_right: round(right),
            bottom_left: round(left.min(below)),
            bottom_right: round(right.min(below)),
        };
        let edges = Edges {
            top: SHEET_EDGE,
            left: edge(left),
            right: edge(right),
            bottom: edge(below),
        };
        (corners, edges)
    }

    /// The extra scroll space needed to bring a page's last item above the player bar.
    pub fn bottom(cx: &App) -> Pixels {
        Self::get(cx).player_bottom
    }

    /// How far above a page's foot its scrollbar ends, clear of the player or sheet corner.
    pub fn track_bottom(cx: &App) -> Pixels {
        let chrome = Self::get(cx);
        chrome.player_bottom.max(chrome.sheet_corners.bottom_right)
    }

    /// Places a button perched over a sidebar's rows. Beside an island standing clear of the
    /// sidebar it lines up with the island's middle. Over a bar that runs under the sidebar it
    /// stands above that bar, and with no bar there it keeps its own place at the foot.
    pub fn sidebar_perch(perch: Div, cx: &App) -> Div {
        let chrome = Self::get(cx);
        let metrics = cx.theme().metrics;
        match (chrome.island_clear, chrome.player_bottom > Pixels::ZERO) {
            (true, _) => perch.bottom((chrome.player_bottom - metrics.control_small) / 2.),
            (false, true) => perch.bottom(chrome.player_bottom + metrics.pad * 1.5),
            (false, false) => perch,
        }
    }

    /// Publishes whether the island stands on the sheet clear of both sidebars.
    pub(crate) fn set_island_clear(clear: bool, cx: &mut App) {
        Self::entity(cx).update(cx, |chrome, cx| {
            if chrome.island_clear != clear {
                chrome.island_clear = clear;
                cx.notify();
            }
        });
    }

    /// Publishes the player bar's overlap after its responsive height has been resolved.
    pub(crate) fn set_bottom(bottom: Pixels, cx: &mut App) {
        Self::entity(cx).update(cx, |chrome, cx| {
            if chrome.player_bottom != bottom {
                chrome.player_bottom = bottom;
                cx.notify();
                cx.refresh_windows();
            }
        });
    }

    pub fn content(window: &Window, cx: &App) -> Pixels {
        let chrome = Self::get(cx);
        content_beside(chrome.sidebar_left, chrome.sidebar_right, window)
    }

    /// How much wider the page will be once every sliding sidebar has landed, negative while one
    /// slides out over it and nothing at rest. A layout that packs by width reads it to pack once
    /// for where the page is going rather than again on every frame of the slide.
    pub fn landing(window: &Window, cx: &App) -> Pixels {
        let chrome = Self::get(cx);
        let landed = content_beside(chrome.rest_left, chrome.rest_right, window);
        page_of(landed, cx) - Self::page(window, cx)
    }

    pub fn room(window: &Window, cx: &App) -> Room {
        Room::of(Self::content(window, cx))
    }

    /// The width a page lays itself out in. The centred layout stops it at `metrics.page`, and
    /// the wide layout lets it fill the content area. This is the one place the choice is read.
    pub fn page(window: &Window, cx: &App) -> Pixels {
        page_of(Self::content(window, cx), cx)
    }

    /// How much wider than its page the content area is on each side. A page adds it to its
    /// side padding, so on a wide window it stands centred while its scrollbar and any
    /// background it bleeds still reach the edges.
    pub fn margin(window: &Window, cx: &App) -> Pixels {
        ((Self::content(window, cx) - Self::page(window, cx)) / 2.).max(Pixels::ZERO)
    }

    /// The side padding of a page that keeps `pad` of its own inside the margin.
    pub fn sides(pad: Pixels, window: &Window, cx: &App) -> Sides {
        let margin = Self::margin(window, cx);
        Sides {
            left: pad + margin,
            right: pad + margin,
        }
    }

    /// Like [`sides`](Self::sides), with the padding on whole pixels, so content laid out from
    /// one width ends on the same pixel at either side.
    pub fn snapped_sides(pad: Pixels, window: &Window, cx: &App) -> Sides {
        let pad = window.pixel_snap(pad + Self::margin(window, cx));
        Sides { left: pad, right: pad }
    }

    /// Classifies chrome that spans the whole window, including the space under sidebars.
    pub fn window_room(window: &Window) -> Room {
        Room::of(window.viewport_size().width)
    }
}

/// The padding on either side of a page, which differs when the page stands centred on the
/// window rather than on the content area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sides {
    pub(crate) left: Pixels,
    pub(crate) right: Pixels,
}

impl Sides {
    /// Pads `element` on its left and right.
    pub(crate) fn pad<E: Styled>(self, element: E) -> E {
        element.pl(self.left).pr(self.right)
    }
}

#[cfg(test)]
mod tests {
    use gpui::px;
    use state::PageWidth;

    use super::page_fit;

    #[test]
    fn centred_pages_stop_at_the_page_width_on_a_wide_window() {
        assert_eq!(
            page_fit(px(2400.), px(1600.), PageWidth::Centered),
            px(1600.)
        );
    }

    #[test]
    fn centred_pages_fill_a_window_narrower_than_the_page_width() {
        assert_eq!(
            page_fit(px(1200.), px(1600.), PageWidth::Centered),
            px(1200.)
        );
    }

    #[test]
    fn wide_pages_fill_the_content_area_even_past_the_page_width() {
        assert_eq!(page_fit(px(2400.), px(1600.), PageWidth::Wide), px(2400.));
    }
}
