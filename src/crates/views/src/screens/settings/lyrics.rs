use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, DragMoveEvent, Pixels, Point, Render, SharedString, Window, div, px,
};
use i18n::t;
use music::WritingSystem;
use router::{Destination, SettingsPage, navigate};
use state::{AppSettings, LYRICS_SOURCES, LyricMotionPreset};
use ui::{
    ActiveTheme as _, Button, Ghost, MAX_LYRICS_SCALE, MIN_LYRICS_SCALE, MenuItem, Picker, Scrubber,
    Switch, drop_gap, drop_marker, grip, tabular,
};

use super::rows::{chip, drill};
use super::{Group, SettingsView, Slot};

/// A lyrics source being dragged within the priority list. It draws as a chip under the cursor
/// and changes the saved order only when dropped.
#[derive(Clone)]
pub(super) struct DraggedSource {
    provider: String,
    label: SharedString,
    /// Where the cursor grabbed the entry, so the chip starts under it.
    position: Point<Pixels>,
}

impl SettingsView {
    pub(super) fn lyrics_groups(&self, cx: &App) -> Vec<Group> {
        let mut groups = vec![Group::untitled().rows([Slot::Lyrics])];
        if !self.settings.read(cx).lyrics_enabled() {
            return groups;
        }
        groups.push(
            Group::new("settings-group-display", "icons/mic-vocal.svg")
                .rows([
                    Slot::LyricOffsetDefault,
                    Slot::Karaoke,
                    Slot::KaraokeCoverColor,
                    Slot::Romanized,
                    Slot::PanelLyricsSize,
                    Slot::FullscreenLyricsSize,
                ])
                .folded([
                    Slot::BlurLyrics,
                    Slot::ScrollPlainLyrics,
                    Slot::LyricsBlurAmount,
                    Slot::FadeLyrics,
                    Slot::EdgeFeatherLyrics,
                    Slot::DistanceScaleLyrics,
                    Slot::BreathingLyrics,
                    Slot::GapDotsLyrics,
                    Slot::StrokeLyrics,
                    Slot::FanLyrics,
                    Slot::FanAngle,
                    Slot::FanGap,
                    Slot::FanCurrentSize,
                    Slot::FanNeighborSize,
                    Slot::FanArcScale,
                    Slot::FanOpacity,
                    Slot::FanBlur,
                    Slot::FanScrollMs,
                    Slot::ParallaxLyrics,
                    Slot::LyricsMotion,
                ]),
        );
        groups.push(
            Group::new("settings-group-sources", "icons/list-music.svg")
                .rows([Slot::LyricsSources, Slot::LyricsForLocal]),
        );
        groups.push(
            Group::new("settings-group-desktop-lyrics", "icons/monitor.svg").rows([
                Slot::DesktopLyrics,
                Slot::DesktopLyricsCoverColor,
                Slot::DesktopLyricsVertical,
                Slot::DesktopLyricsStroke,
                Slot::DesktopLyricsStrokeScale,
                Slot::DesktopLyricsFont,
            ]),
        );
        groups
    }

    pub(super) fn lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).lyrics_enabled();
        let title = t!("settings-lyrics");
        let control = chip(
            "lyrics-enabled-chip",
            "icons/mic-vocal.svg",
            title.clone(),
            title.clone(),
            on,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings
                .update(cx, |settings, cx| settings.set_lyrics_enabled(!on, cx));
        }));

        self.row(title, control.into_any_element())
    }

    pub(super) fn desktop_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).desktop_lyrics();
        let title = t!("settings-desktop-lyrics");
        let control = chip(
            "desktop-lyrics-chip",
            "icons/monitor.svg",
            title.clone(),
            title.clone(),
            on,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings
                .update(cx, |settings, cx| settings.set_desktop_lyrics(!on, cx));
        }));
        self.row(title, control.into_any_element())
    }

    pub(super) fn desktop_lyrics_cover_color_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).desktop_lyrics_cover_color();
        self.row(
            t!("settings-desktop-lyrics-cover-color"),
            Switch::new("desktop-lyrics-cover-color", on)
                .name(t!("settings-desktop-lyrics-cover-color"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_desktop_lyrics_cover_color(!on, cx)
                    });
                }))
                .into_any_element(),
        )
    }

    pub(super) fn desktop_lyrics_vertical_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let vertical = self.settings.read(cx).desktop_lyrics_vertical();
        self.row(
            t!("settings-desktop-lyrics-vertical"),
            Switch::new("desktop-lyrics-vertical", vertical)
                .name(t!("settings-desktop-lyrics-vertical"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_desktop_lyrics_vertical(!vertical, cx)
                    });
                }))
                .into_any_element(),
        )
    }

    pub(super) fn desktop_lyrics_stroke_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let stroke = self.settings.read(cx).desktop_lyrics_stroke();
        self.row(
            t!("settings-desktop-lyrics-stroke"),
            Switch::new("desktop-lyrics-stroke", stroke)
                .name(t!("settings-desktop-lyrics-stroke"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_desktop_lyrics_stroke(!stroke, cx)
                    });
                }))
                .into_any_element(),
        )
    }

    pub(super) fn desktop_lyrics_stroke_scale_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let scale = self.settings.read(cx).desktop_lyrics_stroke_scale();
        let adjust = |suffix: &'static str,
                      icon: &'static str,
                      key: &'static str,
                      delta: f32,
                      disabled: bool| {
            Button::new(SharedString::from(format!(
                "desktop-lyrics-stroke-scale-{suffix}"
            )))
            .ghost()
            .small()
            .icon(icon)
            .tooltip(key)
            .tint(theme.muted_foreground)
            .disabled(disabled)
            .on_click(cx.listener(move |this, _, _, cx| {
                let scale = this.settings.read(cx).desktop_lyrics_stroke_scale();
                this.settings.update(cx, |settings, cx| {
                    settings.set_desktop_lyrics_stroke_scale(scale + delta, cx)
                });
            }))
        };
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            .child(adjust(
                "down",
                "icons/minus.svg",
                "settings-desktop-lyrics-stroke-scale-down",
                -0.1,
                scale <= state::DESKTOP_LYRICS_STROKE_SCALE_MIN,
            ))
            .child(
                div()
                    .min_w(px(40.))
                    .text_center()
                    .font_features(tabular())
                    .child(SharedString::from(format!(
                        "{}%",
                        (scale * 100.).round() as i32
                    ))),
            )
            .child(adjust(
                "up",
                "icons/plus.svg",
                "settings-desktop-lyrics-stroke-scale-up",
                0.1,
                scale >= state::DESKTOP_LYRICS_STROKE_SCALE_MAX,
            ));
        self.row(
            t!("settings-desktop-lyrics-stroke-scale"),
            controls.into_any_element(),
        )
    }

    pub(super) fn desktop_lyrics_font_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let size = self.settings.read(cx).desktop_lyrics_font_size();
        let adjust = |suffix: &'static str,
                      icon: &'static str,
                      key: &'static str,
                      delta: f32,
                      disabled: bool| {
            Button::new(SharedString::from(format!("desktop-lyrics-font-{suffix}")))
                .ghost()
                .small()
                .icon(icon)
                .tooltip(key)
                .tint(theme.muted_foreground)
                .disabled(disabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let size = this.settings.read(cx).desktop_lyrics_font_size();
                    this.settings.update(cx, |settings, cx| {
                        settings.set_desktop_lyrics_font_size(size + delta, cx)
                    });
                }))
        };
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            .child(adjust(
                "down",
                "icons/minus.svg",
                "settings-desktop-lyrics-font-down",
                -2.,
                size <= state::DESKTOP_LYRICS_FONT_MIN,
            ))
            .child(
                div()
                    .min_w(px(28.))
                    .text_center()
                    .font_features(tabular())
                    .child(SharedString::from(format!("{}", size.round() as i32))),
            )
            .child(adjust(
                "up",
                "icons/plus.svg",
                "settings-desktop-lyrics-font-up",
                2.,
                size >= state::DESKTOP_LYRICS_FONT_MAX,
            ));
        self.row(
            t!("settings-desktop-lyrics-font"),
            controls.into_any_element(),
        )
    }

    /// [wisp] 默认歌词偏移：新曲目从它开始，逐曲微调会覆盖它。
    pub(super) fn lyric_offset_default_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let offset = self.settings.read(cx).lyric_offset_default_ms();
        let step = state::LYRIC_OFFSET_NUDGE_MS;
        let max = state::LYRIC_OFFSET_MAX_MS;
        let shown = SharedString::from(format!("{:+.1}s", offset as f32 / 1000.));
        let shown_widths = [-max, max]
            .into_iter()
            .map(|ms| SharedString::from(format!("{:+.1}s", ms as f32 / 1000.)));

        let adjust = |suffix: &'static str, icon: &'static str, label: &'static str, delta: i32| {
            let wanted = (offset + delta).clamp(-max, max);

            Button::new(SharedString::from(format!("lyric-offset-default-{suffix}")))
                .ghost()
                .small()
                .icon(icon)
                .tooltip(label)
                .tint(theme.muted_foreground)
                .disabled(wanted == offset)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_lyric_offset_default_ms(wanted, cx)
                    });
                    cx.notify();
                }))
        };

        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            .child(adjust(
                "later",
                "icons/minus.svg",
                "settings-lyrics-offset-later",
                -step,
            ))
            .child(ui::spoken_steady(
                "lyric-offset-default-value",
                shown,
                shown_widths,
            ))
            .child(adjust(
                "earlier",
                "icons/plus.svg",
                "settings-lyrics-offset-earlier",
                step,
            ));

        self.row(
            t!("settings-lyrics-offset-default"),
            controls.into_any_element(),
        )
    }

    pub(super) fn lyrics_sources_groups(&self) -> Vec<Group> {
        vec![
            Group::untitled().rows([Slot::WordSyncedFirst]),
            Group::new("settings-group-lyrics-order", "icons/arrow-up-down.svg")
                .rows([Slot::LyricsPriority]),
        ]
    }

    pub(super) fn word_synced_first_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).lyrics_word_synced_first();
        let title = t!("settings-lyrics-word-synced-first");
        let control = chip(
            "lyrics-word-synced-first-chip",
            "icons/text-select.svg",
            title.clone(),
            title.clone(),
            on,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings.update(cx, |settings, cx| {
                settings.set_lyrics_word_synced_first(!on, cx)
            });
        }));

        self.row(title, control.into_any_element())
    }

    pub(super) fn panel_lyrics_size_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let scale = self.settings.read(cx).panel_lyrics_scale();

        self.lyrics_size_row(
            "panel-lyrics-size",
            "settings-panel-lyrics-size",
            scale,
            |settings, scale, cx| settings.set_panel_lyrics_scale(scale, cx),
            cx,
        )
    }

    pub(super) fn fullscreen_lyrics_size_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let scale = self.settings.read(cx).fullscreen_lyrics_scale();

        self.lyrics_size_row(
            "fullscreen-lyrics-size",
            "settings-fullscreen-lyrics-size",
            scale,
            |settings, scale, cx| settings.set_fullscreen_lyrics_scale(scale, cx),
            cx,
        )
    }

    /// A lyrics text size, stepped a tenth at a time between its limits.
    pub(super) fn lyrics_size_row(
        &self,
        id: &'static str,
        title: &'static str,
        scale: f32,
        apply: fn(&mut AppSettings, f32, &mut Context<AppSettings>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let step =
            move |suffix: &'static str, label: &'static str, name: &'static str, delta: f32| {
                let wanted = (scale + delta).clamp(MIN_LYRICS_SCALE, MAX_LYRICS_SCALE);

                Button::new(SharedString::from(format!("{id}-{suffix}")))
                    .label(label)
                    .name(i18n::lookup(name, None))
                    .small()
                    .outline()
                    .disabled(wanted == scale)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings
                            .update(cx, |settings, cx| apply(settings, wanted, cx));
                        cx.notify();
                    }))
            };

        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(step("smaller", "\u{2212}", "settings-font-smaller", -0.1))
            .child(ui::spoken(
                SharedString::from(format!("{id}-value")),
                t!(
                    "settings-lyrics-size-value",
                    size = (scale * 100.).round() as i64
                ),
            ))
            .child(step("larger", "+", "settings-font-larger", 0.1));

        self.row(i18n::lookup(title, None), actions.into_any_element())
    }

    pub(super) fn lyrics_for_local_files_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).lyrics_for_local_files();

        self.row(
            t!("settings-lyrics-for-local-files"),
            Switch::new("lyrics-for-local-files", on)
                .name(t!("settings-lyrics-for-local-files"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_lyrics_for_local_files(!on, cx)
                    });
                }))
                .into_any_element(),
        )
    }

    /// The row that opens the sources page, saying how many sources are on.
    pub(super) fn lyrics_sources_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.settings.read(cx);
        let count = LYRICS_SOURCES
            .iter()
            .filter(|provider| settings.lyrics_provider_enabled(provider))
            .count();

        drill(
            "lyrics-sources",
            t!("settings-lyrics-sources"),
            Some(t!("settings-lyrics-providers-selected", count = count)),
            cx,
        )
        .on_click(|_, _, cx| navigate(Destination::Settings(SettingsPage::LyricsSources), cx))
        .into_any_element()
    }

    /// Every lyrics source in one list. The ones that are on come first, in the order ties
    /// between them are settled, and each can be dragged anywhere among them. The ones that are
    /// off follow. Every source carries its own switch.
    pub(super) fn lyrics_priority(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.settings.read(cx);
        let order = settings.enabled_lyrics_provider_priority();
        let off = LYRICS_SOURCES
            .into_iter()
            .filter(|provider| !settings.lyrics_provider_enabled(provider))
            .collect::<Vec<_>>();
        let count = order.len();
        let total = count + off.len();
        let mut entries: Vec<AnyElement> = order
            .into_iter()
            .enumerate()
            .map(|(index, provider)| self.lyrics_source_entry(index, provider, count, total, cx))
            .collect();
        entries.extend(
            off.into_iter().enumerate().map(|(index, provider)| {
                self.lyrics_source_off((count + index, total), provider, cx)
            }),
        );

        div()
            .id("lyrics-priority")
            .role(Role::List)
            .aria_label(t!("settings-group-lyrics-order"))
            .flex()
            .flex_col()
            .children(entries)
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedSource>, _, cx| {
                    if !event.bounds.contains(&event.event.position)
                        && this.lyrics_drop_gap.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|this, dragged: &DraggedSource, _, cx| {
                let Some(gap) = this.lyrics_drop_gap.take() else {
                    return;
                };
                this.settings.update(cx, |settings, cx| {
                    settings.place_lyrics_provider(&dragged.provider, gap, cx)
                });
                cx.notify();
            }))
            .into_any_element()
    }

    /// The switch that turns one source on or off.
    fn lyrics_source_switch(
        &self,
        provider: &'static str,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Switch {
        Switch::new(
            SharedString::from(format!("lyrics-source-on-{provider}")),
            on,
        )
        .name(source_name(provider))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings.update(cx, |settings, cx| {
                settings.set_lyrics_provider(provider, !on, cx)
            });
        }))
    }

    /// A source that is off, placed by its index and the list's length: no place in the order,
    /// its name muted, and its switch.
    fn lyrics_source_off(
        &self,
        (index, total): (usize, usize),
        provider: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();

        div()
            .id(SharedString::from(format!("lyrics-source-{provider}")))
            .role(Role::ListItem)
            .aria_label(source_name(provider))
            .aria_position_in_set(index + 1)
            .aria_size_of_set(total)
            .flex()
            .items_center()
            .gap_3()
            .h(theme.metrics.list_row)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(source_name(provider)),
            )
            .child(self.lyrics_source_switch(provider, false, cx))
            .into_any_element()
    }

    /// One source that is on: the grip it is dragged by, its muted place in the order, its name
    /// and its switch. The whole row drags, the grip only shows that it does. `count` sources are
    /// on out of the `total` the list shows.
    pub(super) fn lyrics_source_entry(
        &self,
        index: usize,
        provider: String,
        count: usize,
        total: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let name = source_name(&provider);
        let id = SharedString::from(format!("lyrics-source-{provider}"));
        let edge = match self.lyrics_drop_gap {
            Some(gap) if gap == index => Some(ui::Edge::Above),
            Some(gap) if gap == count && index + 1 == count => Some(ui::Edge::Below),
            _ => None,
        };
        let switch = LYRICS_SOURCES
            .into_iter()
            .find(|source| *source == provider)
            .map(|source| self.lyrics_source_switch(source, true, cx));
        let dragged = DraggedSource {
            provider,
            label: name.clone(),
            position: Point::default(),
        };
        div()
            .id(id)
            .role(Role::ListItem)
            .aria_label(name.clone())
            .aria_position_in_set(index + 1)
            .aria_size_of_set(total)
            .relative()
            .h(theme.metrics.list_row)
            .flex()
            .items_center()
            .gap_3()
            .cursor_grab()
            .child(grip(cx))
            .child(
                div()
                    .flex_none()
                    .font_features(tabular())
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from((index + 1).to_string())),
            )
            .child(div().flex_1().min_w_0().truncate().child(name))
            .children(switch)
            .on_drag(dragged, |dragged, position, _, cx| {
                cx.new(|_| DraggedSource {
                    position,
                    ..dragged.clone()
                })
            })
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedSource>, _, cx| {
                    // The entries touch, so only the one under the cursor answers, and the list
                    // clears the gap once the cursor leaves it.
                    if !event.bounds.contains(&event.event.position) {
                        return;
                    }
                    let Some(gap) = drop_gap(event.bounds, event.event.position, index) else {
                        return;
                    };
                    let order = this.settings.read(cx).enabled_lyrics_provider_priority();
                    let from = order
                        .iter()
                        .position(|name| *name == event.drag(cx).provider);
                    let gap = Some(gap)
                        .filter(|gap| from.is_some_and(|from| *gap != from && *gap != from + 1));
                    if this.lyrics_drop_gap != gap {
                        this.lyrics_drop_gap = gap;
                        cx.notify();
                    }
                }),
            )
            .when_some(edge, |entry, edge| entry.child(drop_marker(edge, cx)))
            .into_any_element()
    }

    pub(super) fn karaoke_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).karaoke_lyrics();
        let title = t!("settings-karaoke-lyrics");
        let control = chip(
            "karaoke-lyrics-chip",
            "icons/mic-vocal.svg",
            title.clone(),
            title.clone(),
            on,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings
                .update(cx, |settings, cx| settings.set_karaoke_lyrics(!on, cx));
        }));

        self.row(title, control.into_any_element())
    }

    pub(super) fn karaoke_cover_color_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).lyrics_cover_color();
        self.row(
            t!("settings-karaoke-cover-color"),
            Switch::new("karaoke-cover-color", on)
                .name(t!("settings-karaoke-cover-color"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings
                        .update(cx, |settings, cx| settings.set_lyrics_cover_color(!on, cx));
                }))
                .into_any_element(),
        )
    }

    pub(super) fn blur_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).blur_lyrics();

        self.row(
            t!("settings-blur-lyrics"),
            Switch::new("blur-lyrics", on)
                .name(t!("settings-blur-lyrics"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings
                        .update(cx, |settings, cx| settings.set_blur_lyrics(!on, cx));
                }))
                .into_any_element(),
        )
    }

    pub(super) fn scroll_plain_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).scroll_plain_lyrics();

        self.row(
            t!("settings-scroll-plain-lyrics"),
            Switch::new("scroll-plain-lyrics", on)
                .name(t!("settings-scroll-plain-lyrics"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings
                        .update(cx, |settings, cx| settings.set_scroll_plain_lyrics(!on, cx));
                }))
                .into_any_element(),
        )
    }

    fn lyrics_effect_row(
        &self,
        id: &'static str,
        title: &'static str,
        on: bool,
        apply: fn(&mut AppSettings, bool, &mut Context<AppSettings>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.row(
            i18n::lookup(title, None),
            Switch::new(id, on)
                .name(i18n::lookup(title, None))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings
                        .update(cx, |settings, cx| apply(settings, !on, cx));
                }))
                .into_any_element(),
        )
    }

    pub(super) fn lyrics_blur_amount_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let amount = self.settings.read(cx).lyrics_blur_amount();
        let step =
            move |suffix: &'static str, label: &'static str, name: &'static str, delta: f32| {
                let wanted = (amount + delta).clamp(0., 2.);

                Button::new(SharedString::from(format!("lyrics-blur-{suffix}")))
                    .label(label)
                    .name(i18n::lookup(name, None))
                    .small()
                    .outline()
                    .disabled(wanted == amount)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.update(cx, |settings, cx| {
                            settings.set_lyrics_blur_amount(wanted, cx)
                        });
                        cx.notify();
                    }))
            };

        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(step("smaller", "\u{2212}", "settings-font-smaller", -0.1))
            .child(ui::spoken(
                "lyrics-blur-value",
                format!("{}%", (amount * 100.).round() as i64),
            ))
            .child(step("larger", "+", "settings-font-larger", 0.1));

        self.row(
            t!("settings-lyrics-blur-amount"),
            actions.into_any_element(),
        )
    }

    pub(super) fn fade_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "fade-lyrics",
            "settings-fade-lyrics",
            self.settings.read(cx).fade_lyrics(),
            AppSettings::set_fade_lyrics,
            cx,
        )
    }

    pub(super) fn edge_feather_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "edge-feather-lyrics",
            "settings-edge-feather-lyrics",
            self.settings.read(cx).edge_feather_lyrics(),
            AppSettings::set_edge_feather_lyrics,
            cx,
        )
    }

    pub(super) fn distance_scale_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "distance-scale-lyrics",
            "settings-distance-scale-lyrics",
            self.settings.read(cx).distance_scale_lyrics(),
            AppSettings::set_distance_scale_lyrics,
            cx,
        )
    }

    pub(super) fn breathing_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "breathing-lyrics",
            "settings-breathing-lyrics",
            self.settings.read(cx).breathing_lyrics(),
            AppSettings::set_breathing_lyrics,
            cx,
        )
    }

    pub(super) fn gap_dots_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "gap-dots-lyrics",
            "settings-gap-dots-lyrics",
            self.settings.read(cx).gap_dots_lyrics(),
            AppSettings::set_gap_dots_lyrics,
            cx,
        )
    }

    pub(super) fn stroke_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "stroke-lyrics",
            "settings-stroke-lyrics",
            self.settings.read(cx).stroke_lyrics(),
            AppSettings::set_stroke_lyrics,
            cx,
        )
    }

    pub(super) fn fan_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "fan-lyrics",
            "settings-fan-lyrics",
            self.settings.read(cx).fan_lyrics(),
            AppSettings::set_fan_lyrics,
            cx,
        )
    }

    fn fan_slider_row(
        &self,
        id: &'static str,
        title: SharedString,
        scrubber: &ui::ScrubberState,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        shown: fn(f32) -> String,
        apply: fn(&mut AppSettings, f32, &mut Context<AppSettings>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let fraction = ((value - min) / (max - min).max(0.001)).clamp(0., 1.);
        let label = SharedString::from(shown(value));
        let slider = Scrubber::new(scrubber, fraction)
            .name(title.clone())
            .value(label.clone())
            .colors(theme.progress_bar, theme.muted, theme.foreground)
            .on_move(cx.listener(move |this, fraction: &f32, _, cx| {
                let raw = min + fraction.clamp(0., 1.) * (max - min);
                let wanted = ((raw / step).round() * step).clamp(min, max);
                this.settings
                    .update(cx, |settings, cx| apply(settings, wanted, cx));
                cx.notify();
            }));

        let control = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                ui::spoken(SharedString::from(format!("{id}-value")), label)
                    .min_w(px(60.))
                    .text_right(),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}-slider")))
                    .role(Role::Group)
                    .aria_label(title.clone())
                    .w(theme.metrics.cover * 3.)
                    .child(slider),
            );
        self.row(title, control.into_any_element())
    }

    pub(super) fn fan_angle_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_angle_deg();
        self.fan_slider_row(
            "fan-angle",
            t!("settings-fan-angle"),
            &self.fan_angle,
            value,
            state::FAN_ANGLE_MIN,
            state::FAN_ANGLE_MAX,
            1.,
            |value| format!("{}°", value.round() as i32),
            AppSettings::set_fan_angle_deg,
            cx,
        )
    }

    pub(super) fn fan_gap_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_gap_px();
        self.fan_slider_row(
            "fan-gap",
            t!("settings-fan-gap"),
            &self.fan_gap,
            value,
            state::FAN_GAP_MIN,
            state::FAN_GAP_MAX,
            4.,
            |value| format!("{}px", value.round() as i32),
            AppSettings::set_fan_gap_px,
            cx,
        )
    }

    pub(super) fn fan_current_size_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_current_px();
        self.fan_slider_row(
            "fan-current-size",
            t!("settings-fan-current-size"),
            &self.fan_current,
            value,
            state::FAN_CURRENT_PX_MIN,
            state::FAN_CURRENT_PX_MAX,
            1.,
            |value| format!("{}px", value.round() as i32),
            AppSettings::set_fan_current_px,
            cx,
        )
    }

    pub(super) fn fan_neighbor_size_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_neighbor_px();
        self.fan_slider_row(
            "fan-neighbor-size",
            t!("settings-fan-neighbor-size"),
            &self.fan_neighbor,
            value,
            state::FAN_NEIGHBOR_PX_MIN,
            state::FAN_NEIGHBOR_PX_MAX,
            1.,
            |value| format!("{}px", value.round() as i32),
            AppSettings::set_fan_neighbor_px,
            cx,
        )
    }

    pub(super) fn fan_arc_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_arc_scale();
        self.fan_slider_row(
            "fan-arc",
            t!("settings-fan-arc"),
            &self.fan_arc,
            value,
            state::FAN_ARC_SCALE_MIN,
            state::FAN_ARC_SCALE_MAX,
            0.05,
            |value| format!("{}%", (value * 100.).round() as i32),
            AppSettings::set_fan_arc_scale,
            cx,
        )
    }

    pub(super) fn fan_opacity_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_opacity_falloff();
        self.fan_slider_row(
            "fan-opacity",
            t!("settings-fan-opacity"),
            &self.fan_opacity,
            value,
            0.,
            state::FAN_OPACITY_FALLOFF_MAX,
            0.01,
            |value| format!("{}%", (value * 100.).round() as i32),
            AppSettings::set_fan_opacity_falloff,
            cx,
        )
    }

    pub(super) fn fan_blur_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_blur_px();
        self.fan_slider_row(
            "fan-blur",
            t!("settings-fan-blur"),
            &self.fan_blur,
            value,
            0.,
            state::FAN_BLUR_MAX,
            0.1,
            |value| {
                match value.fract() < 0.05 {
                    true => format!("{}px", value.round() as i32),
                    false => format!("{value:.1}px"),
                }
            },
            AppSettings::set_fan_blur_px,
            cx,
        )
    }

    pub(super) fn fan_scroll_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self.settings.read(cx).fan_scroll_ms();
        self.fan_slider_row(
            "fan-scroll",
            t!("settings-fan-scroll"),
            &self.fan_scroll,
            value,
            state::FAN_SCROLL_MS_MIN,
            state::FAN_SCROLL_MS_MAX,
            10.,
            |value| format!("{}ms", value.round() as i32),
            AppSettings::set_fan_scroll_ms,
            cx,
        )
    }

    pub(super) fn parallax_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        self.lyrics_effect_row(
            "parallax-lyrics",
            "settings-parallax-lyrics",
            self.settings.read(cx).parallax_lyrics(),
            AppSettings::set_parallax_lyrics,
            cx,
        )
    }

    pub(super) fn lyrics_motion_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let chosen = self.settings.read(cx).lyrics_motion_preset();
        let current = i18n::lookup(chosen.key(), None);
        let picker = Picker::new("lyrics-motion", &self.popovers, current)
            .width(Picker::REGULAR)
            .sticky()
            .items(LyricMotionPreset::ALL.map(|preset| {
                MenuItem::new(preset.id(), i18n::lookup(preset.key(), None))
                    .selected(preset == chosen)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.update(cx, |settings, cx| {
                            settings.set_lyrics_motion_preset(preset, cx)
                        });
                        cx.notify();
                    }))
            }));

        self.row(
            t!("settings-lyrics-motion"),
            picker.name(t!("settings-lyrics-motion")).into_any_element(),
        )
    }

    pub(super) fn romanized_lyrics_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.settings.read(cx);
        let on = settings.romanized_lyrics();
        let scripts = settings.romanization_scripts();
        let picker = Picker::new(
            "romanization-scripts",
            &self.popovers,
            t!("settings-romanization-writing-systems"),
        )
        .width(Picker::REGULAR)
        .sticky()
        .items(WritingSystem::ALL.map(|writing_system| {
            let (id, label) = romanization_script_copy(writing_system);
            let selected = scripts.contains(writing_system);
            MenuItem::new(id, i18n::lookup(label, None))
                .selected(selected)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_romanization_script(writing_system, !selected, cx);
                    });
                }))
        }));
        let action = div()
            .flex()
            .items_center()
            .gap_2()
            .when(on, |this| this.child(picker))
            .child(
                chip(
                    "romanized-lyrics-chip",
                    "icons/text-select.svg",
                    t!("settings-romanized-lyrics"),
                    t!("settings-romanized-lyrics"),
                    on,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.update(cx, |settings, cx| {
                        settings.set_romanized_lyrics(!on, cx);
                    });
                })),
            );

        self.row(t!("settings-romanized-lyrics"), action.into_any_element())
    }
}

pub(super) fn romanization_script_copy(
    writing_system: WritingSystem,
) -> (&'static str, &'static str) {
    match writing_system {
        WritingSystem::Japanese => ("romanization-japanese", "settings-romanization-japanese"),
        WritingSystem::Chinese => ("romanization-chinese", "settings-romanization-chinese"),
        WritingSystem::Korean => ("romanization-korean", "settings-romanization-korean"),
        WritingSystem::Cyrillic => ("romanization-cyrillic", "settings-romanization-cyrillic"),
        WritingSystem::Greek => ("romanization-greek", "settings-romanization-greek"),
        WritingSystem::Arabic => ("romanization-arabic", "settings-romanization-arabic"),
        WritingSystem::Other => ("romanization-other", "settings-romanization-other"),
    }
}

impl Render for DraggedSource {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Ghost::new(self.position, self.label.clone())
    }
}

/// The name a lyrics source goes by in the settings, falling back to the provider's own name.
pub(crate) fn source_name(provider: &str) -> SharedString {
    let key = match provider {
        lyrics::LOCAL => "settings-lyrics-provider-local",
        "Kugou" => "settings-lyrics-provider-kugou",
        "NetEase" => "settings-lyrics-provider-netease",
        _ => return SharedString::from(provider.to_owned()),
    };
    i18n::lookup(key, None)
}
