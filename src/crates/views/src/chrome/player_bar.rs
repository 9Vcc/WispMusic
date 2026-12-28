use ui::Glass as _;
use router::{Destination, Link, navigate};
use std::time::Duration;
use ui::ActiveTheme as _;
use ui::Tails as _;
use ui::Tipped as _;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, Point, Render, SharedString, StyledText, Task,
};
use gpui::{Window, deferred, div, px, rems};
use i18n::t;
use input::{ToggleLyrics, ToggleQueue};
use state::{AppSettings, Playback, PlayerBarIsland, PlayerBarLayout, Queue, SideTab, Wisp};
use ui::{
    Artwork, Badge, Button, Flight, InlineLink, Menu, MenuItem, Perch, Pinnable,
    Popover, Popovers, Popup, Room, Scrollbar, Smooth as _, Sprung,
};

use crate::chrome::SpeedButton;
use crate::chrome::timeline::{Released, Timeline};
use crate::chrome::{Chrome, SidebarRight};
use crate::shared::marquee::{MarqueeState, marquee};
use crate::shared::menus::ItemMenu;
use crate::shared::pins::Pinned as _;
use crate::shared::transport::{
    CONTROL_GROW, COVER_FLIGHT, CoverAway, CoverRoom, ShellSwap, climax, like, next, play_mode,
    previous, toggle,
};
use crate::shared::volume::{RisingVolume, VolumeHost, rising_volume};

const SEEK_MAX: f32 = 560.;
/// The least room an island's classic middle keeps for its transport and slim seek line.
const ISLAND_SEEK: f32 = 180.;
/// How wide `Button::barred` draws: `SMALL_INSET` on each side of a 16 px icon. Every button
/// on the classic bar's right side is one.
const ICON_BUTTON: f32 = 32.;
/// The icon inside one of those buttons.
const ICON_GLYPH: f32 = 16.;
/// The classic bar's spacing in rems: its `px_5` at either end, its `gap_4` between the three
/// columns, the right side's `gap_2` between its groups, the `gap_1` between the panel buttons
/// and the volume group's `gap_1` between the mute button and the slider.
const BAR_PAD: f32 = 1.25;
const COLUMN_GAP: f32 = 1.;
const SIDE_GAP: f32 = 0.5;
const TOOL_GAP: f32 = 0.25;
/// The width the classic bar's middle column holds while the volume slider gives way beside
/// it, the least it shrinks to before the volume folds into a button, and the least it takes
/// once the volume has folded, about the transport's own width over a short seek bar.
const SEEK_KEEP: f32 = 300.;
const SEEK_FLOOR: f32 = 220.;
/// The room a side of the classic bar keeps for the track's title once the volume has folded,
/// as a share of the cover metric.
const TITLE_ROOM: f32 = 1.4;
/// The stacked bar's `gap_2` between its two rows, in rems.
const STACK_GAP: f32 = 0.5;
/// The gap between the cover and the title in a now playing row, in rems.
const COVER_GAP: f32 = 0.75;
/// The island's `gap_5` between its transport, its middle and its tools, in rems.
const ISLAND_GAP: f32 = 1.25;
/// The room the island keeps between the cover and the title, as a share of the cover metric.
const ISLAND_MIDDLE: f32 = 1.3;
/// The widest the island's pill draws, in pixels.
const ISLAND_MAX: f32 = 800.;
/// The width of the line drawn along the top of a see-through bar, which takes no room.
const EDGE: Pixels = px(1.);
/// How far the island keeps from the sheet's sides and the window's foot, in pads.
const ISLAND_CLEAR: f32 = 1.5;
/// How far below the cover the middle of the island's seek line stands, and as far again the
/// island's content runs on below it, in pads. The line's hit area reaches no higher, so it
/// never covers the cover or the links over it.
pub(crate) const LINE_DROP: f32 = 0.5;
/// The space inside the island above its content and below it, in pads.
const ISLAND_INSET: f32 = 1.;
/// How tall the seek bar's hit area stands, in pads, as `ui::Scrubber` lays it out. Its line
/// sits in the middle of it.
const SEEK_HIT: f32 = 3.;
/// How long the pointer rests on the island's seek line before the line opens.
const SEEK_DWELL: Duration = Duration::from_millis(40);
/// How long the spring that opens and shuts the seek line takes, with the cover and title fading
/// out and back as it goes, and how far it swells past open before it settles.
const SEEK_SPRING: Duration = Duration::from_millis(420);
const SEEK_BOUNCE: f32 = 0.2;
/// How close to open or shut the seek line's spring has to come to count as landed.
const SEEK_REST: f32 = 1e-3;
/// How far the playing cover grows under the pointer.
const COVER_GROW: f32 = 1.1;
/// How long the cover takes to grow or settle back, as EchoMusic's bar cover does.
const COVER_SPRING: Duration = Duration::from_millis(500);
/// How close the cover has to come to its target to count as landed.
const COVER_REST: f32 = 1e-3;

pub(crate) struct PlayerBar {
    playback: Entity<Playback>,
    settings: Entity<AppSettings>,
    track_menu: ItemMenu,
    speed: Entity<SpeedButton>,
    context_menu: Option<(music::Track, Point<Pixels>)>,
    /// The clocks and the seek bar, which follow the position without redrawing the bar.
    timeline: Entity<Timeline>,
    title_marquee: MarqueeState,
    artist_marquee: MarqueeState,
    /// over the button where the bar has no room for one beside it.
    rising: RisingVolume,
    /// How far the island's seek line has opened on its spring, 0 shut and 1 open with a little
    /// swing past either end, and whether it is headed for open. It opens once the pointer has
    /// rested on the line and shuts when it leaves.
    seek_open: Sprung,
    opening: bool,
    /// The wait before the line opens, kept so the pointer leaving the line drops it.
    dwell: Option<Task<()>>,
    /// The width of the floating pill, including its clear space, published by the workspace.
    span: Option<Pixels>,
    /// Whether the pointer rests on the bar, which holds a floating island where it stands.
    held: bool,
    /// Whether the pointer rests on the playing cover, which grows it a little.
    cover_hovered: bool,
    cover_scale: Sprung,
    /// The menu that holds the controls a narrow bar cannot show.
    more: Popovers,
}

/// Says that the pointer came to rest on the bar or left it. The workspace holds a floating
/// island still while the pointer is on it, so its buttons stay under the pointer as a sidebar
/// comes or goes, and lets it move on once the pointer leaves.
pub(crate) struct Held;

impl EventEmitter<Held> for PlayerBar {}

impl VolumeHost for PlayerBar {
    fn volume(&mut self) -> &mut RisingVolume {
        &mut self.rising
    }

    fn playback(&self) -> &Entity<Playback> {
        &self.playback
    }
}

impl PlayerBar {
    pub fn new(playback: Entity<Playback>, queue: Entity<Queue>, cx: &mut Context<Self>) -> Self {
        let library = Wisp::global(cx).library.clone();
        let settings = Wisp::global(cx).settings.clone();
        let climax = Wisp::global(cx).climax.clone();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        cx.observe(&queue, |_, _, cx| cx.notify()).detach();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        cx.observe(&climax, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        cx.observe_global::<ShellSwap>(|_, cx| cx.notify()).detach();
        cx.observe_global::<CoverRoom>(|_, cx| cx.notify()).detach();

        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(me));
        let speed = cx.new(SpeedButton::new);
        let timeline = cx.new(|cx| Timeline::new(playback.clone(), cx));
        // Pointer hover is suspended during a drag, so where the pointer lets go is what says
        // whether it is still on the seek line.
        cx.subscribe(&timeline, |this, timeline, released: &Released, cx| {
            let on_seek = timeline.read(cx).on_seek(released.0, cx);
            this.aim_seek(on_seek, cx);
        })
        .detach();

        Self {
            playback,
            settings,
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            speed,
            context_menu: None,
            timeline,
            title_marquee: MarqueeState::new(),
            artist_marquee: MarqueeState::new(),
            rising: RisingVolume::new("volume-rise"),
            seek_open: Sprung::at(0.),
            opening: false,
            dwell: None,
            span: None,
            held: false,
            cover_hovered: false,
            cover_scale: Sprung::at(1.),
            more: Popovers::default(),
        }
    }

    /// Whether the pointer rests on the bar.
    pub(crate) fn held(&self) -> bool {
        self.held
    }

    /// Follows the pointer onto the bar and off it. Leaving shuts the slim seek line and drops
    /// the seek bar's hover. Only a floating island is held.
    fn hovered(&mut self, hovered: &bool, window: &mut Window, cx: &mut Context<Self>) {
        let hovered = *hovered;
        if !hovered {
            self.aim_seek(false, cx);
            self.timeline.update(cx, |timeline, cx| timeline.leave(cx));
        }
        let held = hovered && Self::floating(window, cx);
        if self.held != held {
            self.held = held;
            cx.emit(Held);
        }
    }

    /// Records the width the workspace gives the floating pill.
    pub(crate) fn stand(&mut self, span: Option<Pixels>, cx: &mut Context<Self>) {
        if self.span != span {
            self.span = span;
            cx.notify();
        }
    }

    /// Opens the island's seek line once the pointer has rested on it for `SEEK_DWELL`, and shuts
    /// it as soon as the pointer is off it, unless a drag on it is still going.
    fn aim_seek(&mut self, on_seek: bool, cx: &mut Context<Self>) {
        if on_seek {
            if self.opening || self.dwell.is_some() {
                return;
            }
            self.dwell = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SEEK_DWELL).await;
                this.update(cx, |this, cx| {
                    this.dwell = None;
                    this.opening = true;
                    cx.notify();
                })
                .ok();
            }));
            return;
        }
        self.dwell = None;
        if self.opening && !self.timeline.read(cx).dragging(cx) {
            self.opening = false;
            cx.notify();
        }
    }

    fn open_context_menu(
        &mut self,
        track: music::Track,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.track_menu.reset(cx);
        self.context_menu = Some((track, position));
        cx.notify();
    }

    /// Opens the track menu on whatever is playing when the click lands, so a render does not
    /// have to hold a copy of the track for a menu that is rarely asked for.
    fn open_playing_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(track) = self.playback.read(cx).shown_track(cx) else {
            return;
        };
        self.open_context_menu(track, position, cx);
    }

    fn hover(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.timeline
            .update(cx, |timeline, cx| timeline.hover(event.position, cx));
        let on_seek = Self::floating(window, cx) && self.timeline.read(cx).over_seek();
        self.aim_seek(on_seek, cx);
    }

    /// 音量控件与 Wisp 现版一致：只留一颗静音按钮，指针停在上面时升起竖向滑条。
    fn sound(&self, cx: &mut Context<Self>) -> AnyElement {
        rising_volume(
            &self.rising,
            &self.playback,
            true,
            Some(CONTROL_GROW),
            cx,
        )
        .into_any_element()
    }

    /// The transport row the bar shows, with the climax key inside it where the layout keeps
    /// them together.
    fn transport_row(&self, with_climax: bool, cx: &App) -> gpui::Div {
        let theme = *cx.theme();
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                previous(&self.playback, false, false, cx)
                    .grow(CONTROL_GROW)
                    .hover_tint(theme.primary),
            )
            .child(
                toggle(&self.playback, false, false, cx)
                    .grow(CONTROL_GROW)
                    .press_scale(0.95)
                    .hover_tint(theme.primary),
            )
            .child(
                next(&self.playback, false, false, cx)
                    .grow(CONTROL_GROW)
                    .hover_tint(theme.primary),
            );
        match with_climax {
            true => row.child(self.climax_button(cx)),
            false => row,
        }
    }

    /// The play mode button, growing under the pointer like the rest of the bar's controls.
    fn mode_button(&self, cx: &App) -> Button {
        let theme = *cx.theme();
        play_mode(&self.playback, false, false, cx)
            .grow(CONTROL_GROW)
            .hover_tint(theme.primary)
    }

    /// The jump-to-climax button, growing under the pointer like the rest of the bar's controls.
    fn climax_button(&self, cx: &App) -> Button {
        let theme = *cx.theme();
        climax(&self.playback, false, false, cx)
            .grow(CONTROL_GROW)
            .hover_tint(theme.primary)
    }

    /// The buttons that open the right panel's queue and lyrics. Private FM is an endless
    /// stream, so its queue is not a finite playlist and gets no entry, as in the old player.
    fn side_buttons(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let fm = self.playback.read(cx).fm_session();
        let (open, tab, lyrics) = {
            let settings = self.settings.read(cx);
            (
                settings.sidebar_right_open(),
                settings.sidebar_right_tab(),
                settings.lyrics_enabled(),
            )
        };

        let button = move |id: &'static str, icon: &'static str, hint: &'static str, side| {
            let showing = open && tab == side;

            Button::new(id)
                .ghost()
                .small()
                .barred()
                .grow(CONTROL_GROW)
                .hover_tint(theme.primary)
                .icon(icon)
                .tooltip_above(hint)
                .selected(showing)
                .tint(match showing {
                    true => theme.foreground,
                    false => theme.muted_foreground,
                })
                .on_click(move |_, window, cx| {
                    let action: Box<dyn gpui::Action> = match side {
                        SideTab::Queue => Box::new(ToggleQueue),
                        SideTab::Lyrics => Box::new(ToggleLyrics),
                    };
                    window.dispatch_action(action, cx);
                })
        };

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .when(lyrics, |this| {
                this.child(button(
                    "player-lyrics",
                    "icons/mic-vocal.svg",
                    "lyrics-title",
                    SideTab::Lyrics,
                ))
            })
            .when(!fm, |this| {
                this.child(button(
                    "player-queue",
                    "icons/list-music.svg",
                    "queue-title",
                    SideTab::Queue,
                ))
            })
            .into_any_element()
    }

    /// The button that opens the fullscreen player. It takes over from the player's leave
    /// button the moment the player starts closing and paints above its fade, and it paints
    /// nothing while the player opens over it.
    fn fullscreen_button(&self, cx: &gpui::App) -> AnyElement {
        let theme = *cx.theme();
        let button = Button::new("toggle-fullscreen")
            .ghost()
            .small()
            .barred()
            .grow(CONTROL_GROW)
            .hover_tint(theme.primary)
            .icon("icons/maximize.svg")
            .tooltip_above("player-fullscreen")
            // 用按下而不是合成的点击：切歌瞬间的封面飞行动画会重建元素，
            // 松开时的 click 偶尔落到已被替换的元素上，全屏就偶现不响应。
            // 直接走路由，不经过焦点上的 action 派发，搜索输入等焦点不会吞掉它。
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                navigate(Destination::Fullscreen, cx)
            });
        match cx.try_global::<ShellSwap>().copied().unwrap_or_default() {
            ShellSwap::Closing => deferred(button).into_any_element(),
            ShellSwap::Opening => button.invisible().into_any_element(),
            ShellSwap::Settled => button.into_any_element(),
        }
    }

    fn desktop_lyrics_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let on = self.settings.read(cx).desktop_lyrics();
        Button::new("player-desktop-lyrics")
            .ghost()
            .small()
            .barred()
            .grow(CONTROL_GROW)
            .hover_tint(theme.primary)
            .icon("icons/monitor.svg")
            .tooltip_above("player-desktop-lyrics")
            .selected(on)
            .tint(match on {
                true => theme.foreground,
                false => theme.muted_foreground,
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let on = this.settings.read(cx).desktop_lyrics();
                this.settings
                    .update(cx, |settings, cx| settings.set_desktop_lyrics(!on, cx));
            }))
            .into_any_element()
    }

    fn mini_button(&self, cx: &App) -> AnyElement {
        let theme = *cx.theme();
        Button::new("player-mini")
            .ghost()
            .small()
            .barred()
            .grow(CONTROL_GROW)
            .hover_tint(theme.primary)
            .icon("icons/picture-in-picture.svg")
            .tooltip_above("player-mini")
            .on_mouse_down(MouseButton::Left, |_, window, cx| enter_mini(window, cx))
            .into_any_element()
    }

    /// The button that opens the controls a narrow bar leaves out. The menu is rebuilt each
    /// frame, so it follows the side panels and the current track.
    fn more_button(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let button = Button::new("player-more")
            .ghost()
            .small()
            .barred()
            .grow(CONTROL_GROW)
            .hover_tint(theme.primary)
            .icon("icons/ellipsis.svg")
            .tooltip_above("common-more");
        let items = self.more_items(window, cx);
        Popover::new("player-more", self.more.clone())
            .button(button)
            .menu(
                Menu::new("player-more-menu")
                    .name(i18n::lookup("common-more", None))
                    .items(items),
            )
            .commands()
            .into_any_element()
    }

    fn more_items(&self, window: &Window, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let (side, lyrics, open, tab, fm, desktop) = {
            let settings = self.settings.read(cx);
            (
                SidebarRight::available(window),
                settings.lyrics_enabled(),
                settings.sidebar_right_open(),
                settings.sidebar_right_tab(),
                self.playback.read(cx).fm_session(),
                settings.desktop_lyrics(),
            )
        };
        let mut items = Vec::new();
        if side && lyrics {
            items.push(
                MenuItem::new("player-more-lyrics", i18n::lookup("lyrics-title", None))
                    .icon("icons/mic-vocal.svg")
                    .selected(open && tab == SideTab::Lyrics)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleLyrics), cx);
                    }),
            );
        }
        if side && !fm {
            items.push(
                MenuItem::new("player-more-queue", i18n::lookup("queue-title", None))
                    .icon("icons/list-music.svg")
                    .selected(open && tab == SideTab::Queue)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleQueue), cx);
                    }),
            );
        }
        if lyrics {
            items.push(
                MenuItem::new(
                    "player-more-desktop-lyrics",
                    i18n::lookup("player-desktop-lyrics", None),
                )
                .icon("icons/monitor.svg")
                .selected(desktop)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_desktop_lyrics(!desktop, cx);
                    });
                })),
            );
        }
        items.push(
            MenuItem::new("player-more-mini", i18n::lookup("player-mini", None))
                .icon("icons/picture-in-picture.svg")
                .on_click(|_, window, cx| enter_mini(window, cx)),
        );
        items
    }

    fn now_playing(
        &mut self,
        room: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let label = match self.playback.read(cx).shown_track(cx) {
            Some(track) => SharedString::from(format!("{} — {}", track.name, track.artists)),
            None => t!("player-nothing-playing"),
        };
        div()
            .id("now-playing")
            .role(Role::Group)
            .aria_label(label)
            .flex()
            .items_center()
            .gap_3()
            .flex_1()
            .min_w_0()
            .child(Self::tuck(
                self.artwork(window, cx),
                Self::cover_room(cx),
                window,
                cx,
            ))
            .when(room, |this| this.child(self.track_details(false, cx)))
    }

    /// How much room the cover takes beside the title right now, which [`CoverRoom`] sets.
    fn cover_room(cx: &App) -> f32 {
        cx.try_global::<CoverRoom>()
            .map_or(1., |room| room.0.clamp(0., 1.))
    }

    /// Tucks the cover that starts a now playing row away by `room`. It keeps its size and spot
    /// and fades, while what follows it slides over its place, so a cover a flight targets never
    /// changes its bounds. With no room left it answers no pointer either.
    fn tuck(
        cover: gpui::Stateful<gpui::Div>,
        room: f32,
        window: &Window,
        cx: &App,
    ) -> gpui::Stateful<gpui::Div> {
        if room >= 1. {
            return cover;
        }
        let taken = Self::cover_side(window, cx) + window.rem_size() * COVER_GAP;
        cover
            .mr(Pixels::ZERO - taken * (1. - room))
            .opacity(room)
            .when(room <= 0., |this| this.invisible())
    }

    /// How big the playing cover draws at this width.
    pub(crate) fn cover_side(window: &Window, cx: &App) -> Pixels {
        let theme = cx.theme();
        let layout = Wisp::global(cx).settings.read(cx).player_bar_layout();
        let small = Self::floating(window, cx)
            || matches!(layout, PlayerBarLayout::Compact | PlayerBarLayout::Minimal);
        let side = match small && !Self::stacked(window, layout) {
            true => theme.metrics.thumb,
            false => theme.metrics.row,
        };
        ui::snapped(side, window)
    }

    /// The playing cover keeps its album link and context menu in every layout.
    fn artwork(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let artwork = Self::cover_side(window, cx);
        let away = cx.try_global::<CoverAway>().is_some_and(|away| away.0);
        let shown = self.playback.read(cx).shown_track(cx);
        let hovered = self.cover_hovered && shown.is_some() && !away;
        let scale = self.cover_scale.follow(
            match hovered {
                true => COVER_GROW,
                false => 1.,
            },
            ui::spring(COVER_SPRING.as_secs_f32(), 0.),
            COVER_REST,
            window,
            cx,
        );
        let track = shown.as_ref();
        let cover = track.and_then(|track| track.cover.clone());
        let album = track.map(|track| match track.album.is_empty() {
            true => t!("song-view-album"),
            false => SharedString::from(track.album.clone()),
        });
        let radius = cx.theme().cover_radius(artwork);
        div()
            .id("now-playing-artwork")
            .when_some(track.and_then(|track| track.pin()), Pinnable::pin)
            // [wisp] 点封面进全屏播放器；专辑页改由点歌名进（见 track_details）。
            .when(track.is_some(), |this| {
                this.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        navigate(Destination::Fullscreen, cx)
                    })
            })
            .when_some(album, |this, album| this.aria_label(album))
            .when(track.is_some(), |this| {
                this.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        this.open_playing_menu(event.position, cx);
                    }),
                )
            })
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.cover_hovered != *hovered {
                    this.cover_hovered = *hovered;
                    cx.notify();
                }
            }))
            .child(
                // The fullscreen player's cover flies to and from this one, which stays undrawn
                // while that one is in the air.
                Flight::new(
                    "now-playing-cover",
                    div()
                        .when(away, |this| this.invisible())
                        .size(artwork)
                        .smooth(radius)
                        .overflow_hidden()
                        .clip_corners()
                        .child(
                            div()
                                .size(artwork)
                                .when((scale - 1.).abs() > COVER_REST, |this| {
                                    this.layer_scale(scale)
                                })
                                .child(Artwork::new(cover).size(artwork).animated(true)),
                        ),
                )
                .seen_as(COVER_FLIGHT)
                // The island rides along with the sheet as a sidebar slides, and a cover that
                // flew after every such move would trail behind the rest of it.
                .follows(!Self::floating(window, cx)),
            )
            .flex_none()
    }

    /// Track and artist links, explicit badge and favorite action, optionally centered without
    /// moving the cover or transport with them.
    fn track_details(&self, centered: bool, cx: &mut Context<Self>) -> gpui::Div {
        let theme = *cx.theme();
        let muted = theme.muted_foreground;
        let artists = theme.text(ui::Text::Small);
        let shown = self.playback.read(cx).shown_track(cx);
        let track = shown.as_ref();
        let explicit = track.is_some_and(|track| track.explicit);
        let title = match track {
            Some(track) if !centered => {
                let name = SharedString::from(track.name.clone());
                let album_id = track.album_id.clone();
                let pin = track.pin();
                let weak = cx.entity().downgrade();
                let key = format!("{}-{:?}", track.name, album_id);
                marquee(
                    &self.title_marquee,
                    "now-playing-track",
                    &key,
                    move |copy| {
                        let name = name.clone();
                        let album_id = album_id.clone();
                        div()
                            .id(("now-playing-track", copy))
                            .whitespace_nowrap()
                            .when_some(pin.clone(), Pinnable::pin)
                            .map(|this| match album_id {
                                Some(album_id) => this
                                    .aria_label(name.clone())
                                    .hover(|style| style.underline())
                                    .link(Destination::Album(album_id.into())),
                                None => this.role(Role::Label).aria_value(name.clone()),
                            })
                            .on_mouse_down(MouseButton::Right, {
                                let weak = weak.clone();
                                move |event: &MouseDownEvent, window, cx| {
                                    window.prevent_default();
                                    weak.update(cx, |this, cx| {
                                        this.open_playing_menu(event.position, cx)
                                    })
                                    .ok();
                                }
                            })
                            .child(name)
                            .into_any_element()
                    },
                    cx,
                )
            }
            Some(track) => {
                let name = SharedString::from(track.name.clone());
                let text = StyledText::new(name.clone());
                let layout = text.layout().clone();
                div()
                    .id("now-playing-track")
                    .when_some(track.pin(), Pinnable::pin)
                    .map(|this| match track.album_id.clone() {
                        Some(album_id) => this
                            .aria_label(name.clone())
                            .hover(|style| style.underline())
                            .link(Destination::Album(album_id.into())),
                        None => this.role(Role::Label).aria_value(name.clone()),
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            this.open_playing_menu(event.position, cx);
                        }),
                    )
                    .child(text)
                    .tip_clipped(name, layout, Perch::Above)
                    .min_w_0()
                    .truncate()
                    .tails()
                    .into_any_element()
            }
            None => div()
                .id("now-playing-album")
                .role(Role::Status)
                .aria_label(t!("player-nothing-playing"))
                .child(t!("player-nothing-playing"))
                .min_w_0()
                .text_color(muted)
                .truncate()
                .into_any_element(),
        };
        let actions = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .when(explicit, |this| {
                this.child(div().flex_none().child(Badge::explicit()))
            })
            .child(
                like(track, &self.playback, cx)
                    .grow(CONTROL_GROW)
                    .hover_tint(theme.primary),
            );
        let headline = match centered {
            true => {
                // Equal clearance on both sides keeps the title itself centered. Actions sit
                // outside its measured width and remain reachable even for a truncated title.
                let clearance = theme.metrics.control_small
                    * match explicit {
                        true => 2.,
                        false => 1.,
                    }
                    + theme.metrics.pad;
                div().w_full().flex().justify_center().px(clearance).child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .min_h(theme.text(ui::Text::Body) * ui::STACKED_LEADING)
                        .child(title)
                        .child(
                            actions
                                .absolute()
                                .left(gpui::relative(1.))
                                .ml(theme.metrics.pad * 0.5)
                                .top_0()
                                .bottom_0(),
                        ),
                )
            }
            // The row is one line of the title tall, so the heart beside it reaches past it rather
            // than pushing the artist line down.
            false => div()
                .w_full()
                .flex()
                .min_w_0()
                .items_center()
                .h(theme.text(ui::Text::Body) * ui::STACKED_LEADING)
                .gap_1()
                // Let the title take only what it needs, so the heart sits beside it instead
                // of at the far edge of a stretched row. It still shrinks for long titles.
                .child(div().min_w_0().max_w_full().child(title))
                .child(actions),
        };
        let subtitle = match (centered, track) {
            (false, Some(track)) => {
                let refs = artist_links(track);
                let text = SharedString::from(track.artists.clone());
                let key = text.clone();
                let color = muted;
                let size = artists;
                let content = marquee(
                    &self.artist_marquee,
                    "now-playing-artist",
                    key.as_ref(),
                    move |copy| {
                        crate::shared::artist_links::linked(
                            SharedString::from(format!("now-playing-artist-{copy}")),
                            refs.clone(),
                            text.clone(),
                            color,
                        )
                        .text_size(size)
                        .into_any_element()
                    },
                    cx,
                );
                Some(content)
            }
            (true, Some(track)) => Some(
                crate::shared::artist_links::linked(
                    "now-playing-artist",
                    artist_links(track),
                    track.artists.clone(),
                    muted,
                )
                .text_size(artists)
                .justify_center()
                .truncate()
                .into_any_element(),
            ),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .line_height(gpui::relative(ui::STACKED_LEADING))
            .gap_1p5()
            .when(centered, |this| this.items_center())
            .justify_center()
            .flex_1()
            .min_w_0()
            .child(headline)
            .when_some(subtitle, |this, subtitle| this.child(subtitle))
    }
}

impl PlayerBar {
    /// Splits the classic bar's row: how wide the seek bar's column in the middle is, and how
    /// the volume draws. The two sides always share what is left evenly, so the middle stays
    /// centred. While the middle has `SEEK_KEEP` the row splits in even thirds. Narrower, the
    /// volume slider gives way first, down to `VOLUME_TIGHT`, then the middle, down to
    /// `SEEK_LEAST`, and only then does the volume fold into a button whose slider rises on
    /// hover. From there the middle gives the track's title `TITLE_ROOM`, down to
    /// `SEEK_FLOOR`. `tools` counts the icon buttons before the volume.
    fn classic(row: Pixels, window: &Window, tools: usize, cx: &gpui::App) -> Pixels {
        let title = cx.theme().metrics.cover * TITLE_ROOM;
        let rem = window.rem_size();
        let button = px(ICON_BUTTON);
        let tools = button * tools as f32 + rem * TOOL_GAP * tools.saturating_sub(1) as f32;
        // The right side: the icons, the mute and fullscreen buttons and the gaps between them.
        let rising = tools + button * 2. + rem * SIDE_GAP * 2.;
        let keep = (row / 3.).max(px(SEEK_KEEP)).min(px(SEEK_MAX));
        (row - title * 2.)
            .max(px(SEEK_FLOOR))
            .min(keep)
            .min(row - rising * 2.)
    }

    /// The narrowest window `layout` lays out in one row. Centered and minimal need room for all
    /// their controls in it, and below its room every control stays reachable in the shared
    /// stacked layout.
    fn one_row(layout: PlayerBarLayout) -> Room {
        match layout {
            PlayerBarLayout::Centered | PlayerBarLayout::Minimal => Room::Wide,
            PlayerBarLayout::Classic | PlayerBarLayout::Compact => Room::Roomy,
        }
    }

    /// Whether `layout` stacks into two rows at this width. Only the whole window's width
    /// determines the choice.
    fn stacked(window: &Window, layout: PlayerBarLayout) -> bool {
        !Chrome::window_room(window).fits(Self::one_row(layout))
    }

    /// Whether the bar draws the slim seek line, which opens under the pointer with its clocks
    /// over it: in the island whatever its layout, and in the minimal row along the window's foot.
    fn slim(window: &Window, cx: &App) -> bool {
        let layout = Wisp::global(cx).settings.read(cx).player_bar_layout();
        Self::floating(window, cx)
            || (layout == PlayerBarLayout::Minimal && !Self::stacked(window, layout))
    }

    /// How tall `layout` stands in one row along the window's foot.
    fn row_height(layout: PlayerBarLayout, cx: &App) -> Pixels {
        let metrics = cx.theme().metrics;
        match layout {
            PlayerBarLayout::Classic | PlayerBarLayout::Centered => metrics.player_bar,
            PlayerBarLayout::Compact => metrics.row + metrics.pad * 2.,
            PlayerBarLayout::Minimal => Self::island(cx).0,
        }
    }

    /// How far below its place in a full-height bar the fullscreen button sits, which is where
    /// a stacked or compact bar puts it. The fullscreen player drops its own corner by as
    /// much, so the button stays under the pointer when the player opens and closes.
    pub(crate) fn fullscreen_drop(window: &Window, cx: &gpui::App) -> Pixels {
        let theme = *cx.theme();
        let layout = Wisp::global(cx).settings.read(cx).player_bar_layout();
        let spare = theme.metrics.player_bar - Self::strip_height(window, cx);
        let drop = match Self::stacked(window, layout) {
            // The button's row is centred under the cover's row and the gap between the two.
            true => spare + theme.metrics.row + window.rem_size() * STACK_GAP,
            false => spare,
        };
        ui::snapped((drop / 2.).max(Pixels::ZERO), window)
    }

    /// The island's pill height and the clear space the bar keeps around it, above and below as
    /// on the sheet's sides. The pill holds the cover or the title and artist lines, whichever is
    /// taller, with the slim seek line under it and no more.
    pub(crate) fn island(cx: &App) -> (Pixels, Pixels) {
        let theme = cx.theme();
        let metrics = theme.metrics;
        let lines = (theme.text(ui::Text::Body) + theme.text(ui::Text::Small)) * ui::STACKED_LEADING;
        let pill = metrics.thumb.max(lines) + metrics.pad * (LINE_DROP + ISLAND_INSET) * 2.;
        (pill, metrics.pad * ISLAND_CLEAR)
    }

    /// The padding inside the island's round ends, which centres a control's height on the curve
    /// so the first and last buttons sit as far from the edge as from the top and bottom.
    fn island_pad(pill: Pixels, cx: &App) -> Pixels {
        (pill - cx.theme().metrics.control) / 2.
    }

    /// The padding before the cover that starts the island's pill: as far in as the icon of the
    /// button that ends the pill, so the two ends mirror each other.
    fn island_lead(pill: Pixels, cx: &App) -> Pixels {
        Self::island_pad(pill, cx) + px(ICON_BUTTON - ICON_GLYPH) / 2.
    }

    /// The narrowest the island's pill draws around `layout`. The minimal row counts every
    /// control around a middle that keeps room for the cover and the title. The other layouts
    /// take as much as the narrowest window they lay out in one row.
    fn island_least(layout: PlayerBarLayout, window: &Window, cx: &App) -> Pixels {
        if layout != PlayerBarLayout::Minimal {
            return Self::one_row(layout).least();
        }
        let rem = window.rem_size();
        let (pill, _) = Self::island(cx);
        let button = px(ICON_BUTTON);
        let row = |count: f32, gap: f32| button * count + rem * gap * (count - 1.).max(0.);
        let settings = Wisp::global(cx).settings.read(cx);
        let lyrics = usize::from(settings.lyrics_enabled());
        let sides = match SidebarRight::available(window) {
            true => lyrics + usize::from(!Wisp::global(cx).playback.read(cx).fm_session()),
            false => 0,
        };
        let tools = 5 + sides + lyrics;
        // Speed and the panel buttons form one tightly spaced group. The four gaps to the
        // remaining controls use the wider spacing of the island's tools row.
        let right = row(tools as f32, TOOL_GAP) + rem * SIDE_GAP * 4.;
        Self::island_lead(pill, cx)
            + Self::island_pad(pill, cx)
            + row(4., SIDE_GAP)
            + rem * ISLAND_GAP * 2.
            + cx.theme().metrics.cover * ISLAND_MIDDLE
            + right
    }

    /// Whether the whole island fits on a sheet `sheet_width` wide. One that does not widens over
    /// the sidebars and stands centred on the window instead.
    pub(crate) fn island_fits(
        layout: PlayerBarLayout,
        sheet_width: Pixels,
        window: &Window,
        cx: &App,
    ) -> bool {
        let (_, clear) = Self::island(cx);
        (sheet_width.max(Pixels::ZERO) - clear * 2.).min(px(ISLAND_MAX))
            >= Self::island_least(layout, window, cx)
    }

    /// Where the island stands across the window, as its left edge and width with its clear space
    /// included. `shift` runs from 0, centred on the sheet, to 1, centred on the window.
    pub(crate) fn island_span(
        layout: PlayerBarLayout,
        sheet_left: Pixels,
        sheet_width: Pixels,
        shift: f32,
        window: &Window,
        cx: &App,
    ) -> (Pixels, Pixels) {
        let (_, clear) = Self::island(cx);
        let viewport = window.viewport_size().width;
        let room = (viewport - clear * 2.).max(Pixels::ZERO);
        let width = (sheet_width.max(Pixels::ZERO) - clear * 2.)
            .min(px(ISLAND_MAX))
            .max(Self::island_least(layout, window, cx))
            .min(room);
        let on_sheet = sheet_left + sheet_width.max(Pixels::ZERO) / 2.;
        let centre = on_sheet + (viewport / 2. - on_sheet) * shift.clamp(0., 1.);
        (centre - width / 2. - clear, width + clear * 2.)
    }

    /// Whether the bar floats over the page as an island. The workspace then stands it over the
    /// page and lets the page run under it to the window's foot.
    pub(crate) fn floating(window: &Window, cx: &App) -> bool {
        let settings = Wisp::global(cx).settings.read(cx);
        let layout = settings.player_bar_layout();
        let wanted = match settings.player_bar_island() {
            PlayerBarIsland::Off => false,
            PlayerBarIsland::Wide => Chrome::window_room(window).fits(Room::Grand),
            PlayerBarIsland::Fits => true,
        };
        let (_, clear) = Self::island(cx);
        let room = window.viewport_size().width - clear * 2.;
        wanted && !Self::stacked(window, layout) && room >= Self::island_least(layout, window, cx)
    }

    /// The height the workspace reserves, shared by the overlay's bottom scroll clearance.
    pub(crate) fn height(window: &Window, cx: &gpui::App) -> Pixels {
        match Self::floating(window, cx) {
            true => {
                let (pill, gap) = Self::island(cx);
                ui::snapped(pill + gap * 2., window)
            }
            false => Self::strip_height(window, cx),
        }
    }

    /// How far above the window's foot the bar's own surface reaches, which toasts slide out
    /// from under: the top of the island's pill while it floats, centred in the clear space
    /// around it, and the top of the bar along the foot otherwise.
    pub(crate) fn top(window: &Window, cx: &gpui::App) -> Pixels {
        match Self::floating(window, cx) {
            true => {
                let (pill, _) = Self::island(cx);
                let pill = ui::snapped(pill, window);
                (Self::height(window, cx) + pill) / 2.
            }
            false => Self::strip_height(window, cx),
        }
    }

    /// The height of a bar along the window's foot in the layout it has at this width.
    pub(crate) fn strip_height(window: &Window, cx: &gpui::App) -> Pixels {
        let theme = *cx.theme();
        let layout = Wisp::global(cx).settings.read(cx).player_bar_layout();
        let height = match Self::stacked(window, layout) {
            true => theme.metrics.player_bar + theme.metrics.pad * 3.,
            false => Self::row_height(layout, cx),
        };
        ui::snapped(height, window)
    }
}

impl Render for PlayerBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let span = Chrome::window_room(window);
        let layout = self.settings.read(cx).player_bar_layout();
        let stacked = Self::stacked(window, layout);
        let floating = Self::floating(window, cx);
        let transparent = self.settings.read(cx).player_bar_translucent();
        let height = Self::height(window, cx);
        let lyrics = self.settings.read(cx).lyrics_enabled();
        let show_track = span.fits(Room::Snug);
        // A narrow bar keeps the transport, playback mode, volume and fullscreen, and puts the
        // panel, desktop-lyrics and mini-player controls in one more menu. The bar's own width
        // decides, not the page beside the sidebars, since opening a panel does not shorten it.
        let room = match floating {
            true => self
                .span
                .map(Room::of)
                .unwrap_or_else(|| Chrome::room(window, cx)),
            false => Chrome::window_room(window),
        };
        let overflowing = !room.fits(Room::Wide);
        let fm = self.playback.read(cx).fm_session();
        let sides = match SidebarRight::available(window) {
            true if !overflowing => Some(self.side_buttons(cx)),
            _ => None,
        };
        // Equal wings keep the title centered along the window's foot. A floating pill has to
        // keep the right-hand tools whole, so there the middle gives way instead.
        let side_tools = match sides.is_some() {
            true => usize::from(lyrics) + usize::from(!fm),
            false => 0,
        };
        let shown_lyrics = lyrics && !overflowing;
        let wing_controls = 5. + if shown_lyrics { 1. } else { 0. };
        let centered_wing = theme.metrics.control * wing_controls + theme.metrics.pad * 3.;
        // 变速控件始终可用。
        let picker = true;
        // [wisp] 播放模式键排在音量左侧，也算一颗音量前的图标按钮；mini 键同理。
        let tools = 2 + usize::from(picker) + usize::from(shown_lyrics) + side_tools;
        if !overflowing {
            self.more.close();
        }
        let buttons = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .when(picker, |this| this.child(self.speed.clone()))
            .children(sides);

        // Only a slim line opens. A full seek bar starts it shut the next time.
        let opened = match Self::slim(window, cx) {
            true => {
                let spring = ui::spring(ui::paced(SEEK_SPRING).as_secs_f32(), SEEK_BOUNCE);
                let target = f32::from(u8::from(self.opening));
                Some(self.seek_open.follow(target, spring, SEEK_REST, window, cx))
            }
            false => {
                self.opening = false;
                self.dwell = None;
                self.seek_open.jump(0.);
                None
            }
        };
        // The compact row is too low for the seek bar's bubble to stand its usual height over it.
        let low = layout == PlayerBarLayout::Compact && !stacked;
        self.timeline
            .update(cx, |timeline, cx| timeline.spread(opened, low, cx));
        let seek = self.timeline.clone();

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let radius = crate::chrome::window_radius(self.settings.read(cx), cx, window);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let radius: Option<Pixels> = None;
        let (pill, clear) = Self::island(cx);
        let pill = ui::snapped(pill, window);
        let pad = ui::snapped(Self::island_pad(pill, cx), window);
        let lead = ui::snapped(Self::island_lead(pill, cx), window);

        let base = div()
            .id("player-bar")
            .role(Role::Toolbar)
            .aria_label(t!("settings-page-player-bar"))
            .flex()
            .w_full()
            .flex_none()
            .map(|this| match floating {
                true => this
                    .h(pill)
                    .max_w(px(ISLAND_MAX))
                    .when_else(
                        theme.radius == px(0.),
                        |this| this.rounded_none(),
                        |this| this.rounded_full(),
                    )
                    .border_1()
                    .border_color(theme.border)
                    .shadow_md(),
                false => this
                    .h(height)
                    .px_5()
                    .when(stacked, |this| this.py_2())
                    .when_some(radius, |this, radius| this.rounded_b(radius))
                    .when(transparent, |this| {
                        // The line is a child drawn before the content rather than a border,
                        // since gpui paints a border over children and it would cut through the
                        // rising volume bubble. It takes no room, so the content sits where it
                        // does on an opaque bar.
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(EDGE)
                                .bg(theme.border),
                        )
                    }),
            })
            .when_else(
                transparent,
                |this| this.bar_surface(cx).text_color(theme.popover_foreground),
                |this| match floating {
                    true => this.bg(theme.popover).text_color(theme.popover_foreground),
                    false => this.when(!theme.transparent, |this| this.bg(theme.sidebar)),
                },
            )
            .occlude()
            .on_mouse_move(cx.listener(Self::hover))
            .on_hover(cx.listener(Self::hovered));
        let base = match floating {
            true => base.pl(lead).pr(pad),
            false => base,
        };
        let classic_row = match floating {
            true => {
                self.span.unwrap_or_else(|| window.viewport_size().width)
                    - clear * 2.
                    - pad
                    - lead
                    - window.rem_size() * COLUMN_GAP * 2.
            }
            false => window.viewport_size().width - window.rem_size() * (BAR_PAD + COLUMN_GAP) * 2.,
        };

        let context_menu = self.context_menu.clone().map(|(track, position)| {
            Popup::new(position, self.track_menu.for_track(&track, cx)).on_close(cx.listener(
                |this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                },
            ))
        });

        // The seek bar's hit area reaches only `LINE_DROP` above the line's middle but further
        // below it, where it overlaps the pill's inset, so in the flow it takes `LINE_DROP` on
        // either side of the line's middle.
        let overlap = theme.metrics.pad * (SEEK_HIT / 2. - LINE_DROP);
        let opening = opened.unwrap_or_default().clamp(0., 1.);
        let content = match (stacked, layout) {
            (true, _) => base
                .flex_col()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(self.now_playing(show_track, window, cx))
                        .child(self.transport_row(true, cx)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .child(div().flex_1().min_w_0().child(seek))
                        .child(buttons)
                        .child(self.mode_button(cx))
                        .child(self.sound(cx))
                        .when(shown_lyrics, |this| {
                            this.child(self.desktop_lyrics_button(cx))
                        })
                        .when(!overflowing, |this| this.child(self.mini_button(cx)))
                        .when(overflowing, |this| this.child(self.more_button(window, cx)))
                        .child(self.fullscreen_button(cx)),
                ),
            (false, PlayerBarLayout::Centered) => base
                .items_center()
                .when(!floating, |this| this.py(theme.metrics.pad))
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w(centered_wing)
                        .h_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(self.artwork(window, cx))
                        .child(self.transport_row(true, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(SEEK_MAX))
                        .h_full()
                        .flex()
                        .flex_col()
                        .map(|this| match floating {
                            // The island's slim line keeps the inset under it that the other
                            // layouts have, and the title and artist stand on it.
                            true => this.justify_end().pb(theme.metrics.pad * ISLAND_INSET),
                            false => this.justify_center(),
                        })
                        .child(self.track_details(true, cx).w_full().gap_0().when(
                            floating,
                            |this| {
                                this.opacity(1. - opening)
                                    .when(opening >= 1., |this| this.invisible())
                            },
                        ))
                        .child(match floating {
                            true => div().flex_none().w_full().mb(-overlap).child(seek),
                            false => div().flex_none().w_full().child(seek),
                        }),
                )
                .child(
                    div()
                        .when(floating, |this| this.flex_none())
                        .when(!floating, |this| this.flex_1().min_w(centered_wing))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(buttons)
                        .child(self.mode_button(cx))
                        .child(self.sound(cx))
                        .when(shown_lyrics, |this| {
                            this.child(self.desktop_lyrics_button(cx))
                        })
                        .when(!overflowing, |this| this.child(self.mini_button(cx)))
                        .when(overflowing, |this| this.child(self.more_button(window, cx)))
                        .child(self.fullscreen_button(cx)),
                ),
            (false, PlayerBarLayout::Minimal) => {
                let overlap = theme.metrics.pad * (SEEK_HIT / 2. - LINE_DROP);
                base.flex()
                    .items_center()
                    .gap(rems(ISLAND_GAP))
                    .w_full()
                    .h(pill)
                    .child(
                        div()
                            .flex_none()
                            .child(self.transport_row(true, cx)),
                    )
                    .child(
                        // The seek bar runs under the cover and the title both. Opening it
                        // fades them out and puts its clocks in their place.
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .justify_end()
                            .pb(theme.metrics.pad * ISLAND_INSET)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(rems(COVER_GAP))
                                    .opacity((1. - opened.unwrap_or_default()).clamp(0., 1.))
                                    // Opacity leaves the row under the pointer, so once it
                                    // has faded all the way it is hidden for good measure and
                                    // a click on the clocks cannot reach its links.
                                    .when(opened.is_some_and(|open| open >= 1.), |this| {
                                        this.invisible()
                                    })
                                    .child(self.artwork(window, cx))
                                    .child(
                                        self.track_details(false, cx).gap_0().flex_1().min_w_0(),
                                    ),
                            )
                            // The seek bar's hit area reaches only `LINE_DROP` above the line's
                            // middle but further below it, so in the flow it takes `LINE_DROP`
                            // on either side of the line's middle.
                            .child(div().flex_none().w_full().mb(-overlap).child(seek)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .child(buttons)
                            .child(self.mode_button(cx))
                            .child(self.sound(cx))
                            .when(shown_lyrics, |this| {
                                this.child(self.desktop_lyrics_button(cx))
                            })
                            .when(!overflowing, |this| this.child(self.mini_button(cx)))
                            .when(overflowing, |this| this.child(self.more_button(window, cx)))
                            .child(self.fullscreen_button(cx)),
                    )
            }
            (false, PlayerBarLayout::Compact) => base
                .items_center()
                .gap_3()
                .child(
                    self.now_playing(show_track, window, cx)
                        .max_w(theme.metrics.cover * 1.6),
                )
                .child(self.transport_row(true, cx))
                .child(div().flex_1().min_w_0().child(seek))
                .child(buttons)
                .child(self.mode_button(cx))
                .child(self.sound(cx))
                .when(shown_lyrics, |this| {
                    this.child(self.desktop_lyrics_button(cx))
                })
                .when(!overflowing, |this| this.child(self.mini_button(cx)))
                .when(overflowing, |this| this.child(self.more_button(window, cx)))
                .child(self.fullscreen_button(cx)),
            // The two sides share what the middle leaves them evenly, so the transport and the
            // seek bar stay centred. `classic` works out how wide the middle is and how the
            // volume draws.
            _ => {
                let middle = Self::classic(classic_row, window, tools, cx);
                // The climax key sits right beside `next`, but it must not shift the
                // transport: only prev/play/next take part in centring, and the key is placed
                // one gap past the next button's right edge.
                let flame = px(ICON_BUTTON) * 1.5 + window.rem_size();
                let transport = div()
                    .relative()
                    .w_full()
                    .flex()
                    .justify_center()
                    .when(floating, |this| this.flex_1().items_center())
                    .child(self.transport_row(false, cx))
                    .child(
                        div()
                            .absolute()
                            .left(gpui::relative(0.5))
                            .ml(flame)
                            .top_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .child(self.climax_button(cx)),
                    );
                let column = div().flex().flex_col().items_center();
                let column = match floating {
                    // In the island the transport stands in the middle of the room over the
                    // slim line rather than right on it, clear of the line and the pill's top
                    // alike. The column takes what the title can spare, but never less than
                    // the transport and its line need.
                    true => column
                        .flex_1()
                        .min_w(px(ISLAND_SEEK))
                        .h_full()
                        .pb(theme.metrics.pad * ISLAND_INSET)
                        .child(transport)
                        .child(div().flex_none().w_full().mb(-overlap).child(seek)),
                    false => column
                        .flex_none()
                        .w(middle)
                        .gap_1()
                        .child(transport)
                        .child(seek),
                };
                base.items_center()
                    .gap_4()
                    .child(self.now_playing(show_track, window, cx))
                    .child(column)
                    .child(
                        div()
                            .flex()
                            .when(floating, |this| this.flex_none())
                            .when(!floating, |this| this.flex_1().min_w_0())
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(buttons)
                            .child(self.mode_button(cx))
                            .child(self.sound(cx))
                            .when(shown_lyrics, |this| {
                                this.child(self.desktop_lyrics_button(cx))
                            })
                            .when(!overflowing, |this| this.child(self.mini_button(cx)))
                            .when(overflowing, |this| this.child(self.more_button(window, cx)))
                            .child(self.fullscreen_button(cx)),
                    )
            }
        };

        let content = match floating {
            true => div()
                .id("player-island")
                .flex()
                .w_full()
                .h(height)
                .flex_none()
                .items_center()
                .justify_center()
                .px(clear)
                .child(content),
            false => content,
        };

        content
            .relative()
            .when_some(context_menu, |this, menu| this.child(menu))
    }
}

/// The artist links for a track. A provider that saved no artist refs at all still gets its
/// names split out of the display line, so every named artist opens a page.
fn artist_links(track: &music::Track) -> Vec<InlineLink> {
    match track.artist_refs.is_empty() {
        false => track.artist_refs.iter().map(artist_link).collect(),
        true => track
            .artists
            .split(['、', '/', ','])
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(name_artist)
            .collect(),
    }
}

/// One artist of the playing track. A provider that names an artist without an id still gets a
/// link; the artist page resolves the name to a provider id before loading.
fn artist_link(artist: &music::ArtistRef) -> InlineLink {
    let id = match &artist.id {
        Some(id) => SharedString::from(id.clone()),
        None => SharedString::from(music::artist_name_id(&artist.name)),
    };
    InlineLink::new(artist.name.clone(), Some(id))
}

fn name_artist(name: &str) -> InlineLink {
    InlineLink::new(
        SharedString::from(name),
        Some(SharedString::from(music::artist_name_id(name))),
    )
}

/// Enters the mini player after the current press unwinds, since opening a window borrows the
/// app while the event is still being dispatched.
fn enter_mini(window: &mut Window, cx: &mut App) {
    let main = window.window_handle();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(1))
            .await;
        main.update(cx, |_, window, cx| crate::shells::mini::enter(window, cx))
            .ok();
    })
    .detach();
}
