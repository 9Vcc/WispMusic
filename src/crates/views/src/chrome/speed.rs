//! 播放条上的变速控件。
//! 点开是 0.5×–2.0× 的六档；选定后引擎在原位置重开当前曲目以立即生效。

use gpui::{Context, Entity, IntoElement, SharedString, Window};
use i18n::t;
use state::{Playback, Wisp};
use ui::{ActiveTheme as _, MenuItem, Picker, Popovers};

use crate::shared::transport::CONTROL_GROW;

/// The speeds the picker offers.
const PRESETS: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

pub(crate) struct SpeedButton {
    playback: Entity<Playback>,
    popovers: Popovers,
    /// The picker's key, which tells a second copy of the button from the player bar's.
    key: &'static str,
}

impl SpeedButton {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::named("playback-speed", cx)
    }

    /// Whether the speed picker is open, for a shell that keeps its chrome awake while it is.
    pub(crate) fn open(&self) -> bool {
        self.popovers.any()
    }

    /// A speed button under `key`, for a view that draws a copy of the player bar.
    pub fn named(key: &'static str, cx: &mut Context<Self>) -> Self {
        let playback = Wisp::global(cx).playback.clone();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        Self {
            playback,
            popovers: Popovers::default(),
            key,
        }
    }
}

impl gpui::Render for SpeedButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let speed = self.playback.read(cx).speed();
        let theme = *cx.theme();
        let items: Vec<MenuItem> = PRESETS
            .iter()
            .map(|value| {
                let value = *value;
                MenuItem::new(
                    SharedString::from(format!("speed-{value}")),
                    SharedString::from(if (value - 1.0).abs() < 0.001 {
                        "1.0× 正常".to_owned()
                    } else {
                        format!("{value:.2}×")
                    }),
                )
                .selected((speed - value).abs() < 0.001)
                .on_click(cx.listener(move |this: &mut Self, _, _, cx| {
                    this.playback
                        .update(cx, |playback, cx| playback.set_speed(value, cx));
                }))
            })
            .collect();

        Picker::icon(self.key, &self.popovers, "icons/gauge.svg")
            .name(t!("speed-control"))
            .tooltip("speed-control")
            .grow(CONTROL_GROW)
            .hover_tint(theme.primary)
            .tint(if (speed - 1.0).abs() < 0.001 {
                theme.muted_foreground
            } else {
                theme.primary
            })
            .items(items)
            .into_any_element()
    }
}
