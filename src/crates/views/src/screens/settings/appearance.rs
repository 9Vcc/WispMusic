use gpui::accesskit::Role;
use gpui::prelude::*;
use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, Div, Hsla, PathPromptOptions, Pixels, SharedString, Window, div, px,
    relative, svg,
};
use i18n::t;
use state::{AppSettings, Outcome, PageWidth, SYSTEM_FONT, Toasts};
use ui::{
    ActiveTheme as _, Button, Look, MAX_FONT, MAX_SCALE, MAX_TRANSPARENCY, MIN_FONT, MIN_SCALE,
    MenuItem, OptionCard, Picker, Rounding, RowSize, SCALE_STEP, Scrubber, Smooth as _, Theme,
    ThemeKind,
};

use super::rows::{Announced as _, chip, grid, segmented};
use super::{Group, SettingsView, Slot};
use crate::shared::popups::matches_query;

/// The website's gallery of themes people made, whose install buttons hand a theme to Wisp.
/// How large a pack's sample glyphs draw on its card.
const SAMPLE: Pixels = px(14.);
const TYPEFACE_LIMIT: usize = 200;
const TYPEFACE_LEAD: usize = 2;
/// How many faces are previewed before a row has been measured.
const TYPEFACE_GUESS: usize = 24;
/// How many faces are loaded a frame.
const TYPEFACE_BATCH: usize = 3;
/// The share of a thumbnail's width the centred page takes, leaving a margin either side.
const CENTRED_SHARE: f32 = 0.6;
const ROW_SIZE: &str = "row-size";

/// The text a font picker sets, each with a setting of its own.
#[derive(Clone, Copy)]
pub(super) enum Typeface {
    Interface,
    Lyrics,
}

impl Typeface {
    const ALL: [Self; 2] = [Self::Interface, Self::Lyrics];

    /// The key its picker opens under.
    fn key(self) -> &'static str {
        match self {
            Self::Interface => "typefaces",
            Self::Lyrics => "lyrics-typefaces",
        }
    }

    pub(super) fn title(self) -> SharedString {
        match self {
            Self::Interface => t!("settings-typeface"),
            Self::Lyrics => t!("settings-lyrics-font"),
        }
    }

    /// What the picker calls [`SYSTEM_FONT`], the choice of no font in particular.
    fn unset(self) -> SharedString {
        match self {
            Self::Interface => t!("settings-typeface-system"),
            Self::Lyrics => t!("settings-lyrics-font-default"),
        }
    }

    fn chosen(self, settings: &AppSettings) -> &str {
        match self {
            Self::Interface => settings.font(),
            Self::Lyrics => settings.lyrics_font(),
        }
    }

    fn choose(self, name: &str, settings: &mut AppSettings, cx: &mut Context<AppSettings>) {
        match self {
            Self::Interface => settings.set_font(name, cx),
            Self::Lyrics => settings.set_lyrics_font(name, cx),
        }
    }
}

impl SettingsView {
    pub(super) fn appearance_groups(&self, cx: &App) -> Vec<Group> {
        vec![
            Group::new("settings-theme", "icons/palette.svg")
                .cards(Slot::Theme)
                .rows([Slot::Adaptive, Slot::SystemAccent]),
            Group::new("settings-icons", "icons/layout-grid.svg").cards(Slot::Icons),
            Group::new("settings-corners", "icons/maximize.svg").cards(Slot::Corners),
            Group::new("settings-page-width", "icons/columns-3.svg").cards(Slot::PageWidth),
            Group::new("settings-group-text", "icons/text-select.svg").rows([
                Slot::Scale,
                Slot::Typeface,
                Slot::Font,
                Slot::RowSize,
            ]),
            Group::new("settings-group-window", "icons/panel-left-open.svg").rows(
                [Slot::BackgroundImage, Slot::Opacity]
                    .into_iter()
                    .chain(ui::WindowBlur::supported(cx).then_some(Slot::WindowBlur))
                    .chain([Slot::Blur]),
            ),
        ]
    }

    /// The look the theme is drawn from now, with the tint the adaptive theme put on it.
    pub(super) fn look(&self, cx: &Context<Self>) -> Look {
        Look {
            tint: cx.theme().tint,
            tint_secondary: cx.theme().tint_secondary,
            ..self.settings.read(cx).look()
        }
    }

    /// The text whose font picker is open, if one is.
    pub(super) fn picking_typeface(&self) -> Option<Typeface> {
        Typeface::ALL
            .into_iter()
            .find(|typeface| self.popovers.shows(typeface.key()))
    }

    /// Where the font in effect stands in the open picker's list.
    pub(super) fn typeface_place(&self, typeface: Typeface, cx: &App) -> Option<usize> {
        let chosen = typeface.chosen(self.settings.read(cx));
        self.typeface_entries(typeface)
            .iter()
            .position(|(name, _)| name.as_ref() == chosen)
    }

    /// The fonts the search leaves in the picker, each by its name and the label it goes by.
    fn typeface_entries(&self, typeface: Typeface) -> Vec<(SharedString, SharedString)> {
        let asked = self.typefaces.query();
        let installed = self.installed.as_deref().unwrap_or_default();

        std::iter::once((SharedString::from(SYSTEM_FONT), typeface.unset()))
            .chain(installed.iter().map(|name| (name.clone(), name.clone())))
            .filter(|(name, label)| matches_query(name, label, &asked))
            .take(TYPEFACE_LIMIT)
            .collect()
    }

    pub(super) fn typeface_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let picker = self.typeface_picker(Typeface::Interface, cx);
        self.row(Typeface::Interface.title(), picker)
    }

    /// The picker of the font `typeface` is set in, which searches the installed faces and draws
    /// each one it lists in its own face.
    pub(super) fn typeface_picker(
        &self,
        typeface: Typeface,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chosen = typeface.chosen(self.settings.read(cx)).to_owned();
        let bundled = chosen == SYSTEM_FONT;
        let current = match bundled {
            true => typeface.unset(),
            false => SharedString::from(chosen.clone()),
        };

        let picking = self.popovers.shows(typeface.key());
        let entries = match picking {
            true => self.typeface_entries(typeface),
            false => Vec::new(),
        };

        let barren = picking && entries.is_empty();
        let count = entries.len();
        let cursor = self.typefaces.cursor(count);
        let submitted = entries
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();

        let mut items = Vec::new();
        let mut waiting = false;

        if picking {
            let scroll = self.typefaces.scroll(cx);
            let row = scroll
                .bounds_for_item(0)
                .map(|item| item.size.height)
                .filter(|height| *height > px(0.));
            let first = row.map_or(cursor, |row| {
                ((-scroll.offset().y) / row).floor().max(0.) as usize
            });
            let shown = row.map_or(TYPEFACE_GUESS, |row| {
                (self.typefaces.height() / row).ceil() as usize
            });
            let previewed = first.saturating_sub(TYPEFACE_LEAD)..first + shown + TYPEFACE_LEAD;

            let mut budget = TYPEFACE_BATCH;
            let mut faced = self.typeface_faced.borrow_mut();

            // forget the faces that scrolled out of view, so scrolling back spends
            // the per-frame budget on them again rather than facing them all at once
            faced.retain(|name| {
                entries
                    .iter()
                    .enumerate()
                    .any(|(place, (id, _))| id == name && previewed.contains(&place))
            });

            items = entries
                .into_iter()
                .enumerate()
                .map(|(place, (id, label))| {
                    let name = id.clone();
                    let preview = name.clone();
                    let wanted = name.as_ref() != SYSTEM_FONT && previewed.contains(&place);
                    let shows = match (wanted, faced.contains(&name)) {
                        (false, _) => false,
                        (true, true) => true,
                        (true, false) => match budget {
                            0 => {
                                waiting = true;
                                false
                            }
                            _ => {
                                budget -= 1;
                                faced.insert(name.clone());
                                true
                            }
                        },
                    };
                    MenuItem::new(id, label)
                        .highlighted(place == cursor)
                        .checked(chosen == name.as_ref())
                        .when(shows, |item| item.face(preview))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.update(cx, |settings, cx| {
                                typeface.choose(name.as_ref(), settings, cx)
                            });
                            this.popovers.close();
                            cx.notify();
                        }))
                })
                .collect::<Vec<_>>();
            drop(faced);
        }

        if waiting {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }

        let picker = Picker::new(typeface.key(), &self.popovers, current)
            .name(typeface.title())
            .width(Picker::WIDE)
            .menu(self.typefaces.menu("typefaces-menu", Picker::WIDE))
            .items(items)
            .when(self.loading_fonts, |picker| {
                picker.item(
                    MenuItem::new("typeface-loading", t!("settings-typeface-loading")).disabled(),
                )
            })
            .when(barren && !self.loading_fonts, |picker| {
                picker
                    .item(MenuItem::new("typeface-empty", t!("settings-typeface-none")).disabled())
            });

        let keys = self.typefaces.controls(
            picker,
            count,
            move |this, place, _, cx| {
                let Some(name) = submitted.get(place) else {
                    return;
                };
                this.settings.update(cx, |settings, cx| {
                    typeface.choose(name.as_ref(), settings, cx)
                });
                this.popovers.close();
                cx.notify();
            },
            cx,
        );

        keys.into_any_element()
    }

    pub(super) fn blur_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = self.look(cx);
        let overrides = self.settings.read(cx).theme_overrides();
        let title = t!("settings-blur");
        let control = chip(
            "blur-chip",
            "icons/blend.svg",
            title.clone(),
            title.clone(),
            look.blur,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            let blur = !look.blur;
            this.settings
                .update(cx, |settings, cx| settings.set_blur(blur, cx));
            Theme::set(Look { blur, ..look }, &overrides, cx);
            cx.notify();
        }));

        self.row(title, control.into_any_element())
    }

    /// Asks the platform to blur the desktop behind a see-through window. It needs something to
    /// show through, so the switch is off and disabled while the window is opaque.
    pub(super) fn blur_window_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = self.look(cx);
        let overrides = self.settings.read(cx).theme_overrides();
        let backed = self.settings.read(cx).background_image().is_some();
        let opaque = !look.transparent || backed;
        let title = t!("settings-blur-window");
        let control = chip(
            "blur-window-chip",
            "icons/panel-left-open.svg",
            title.clone(),
            title.clone(),
            look.blur_window && !opaque,
            cx,
        )
        .disabled(opaque)
        .on_click(cx.listener(move |this, _, _, cx| {
            let blur_window = !look.blur_window;
            this.settings
                .update(cx, |settings, cx| settings.set_blur_window(blur_window, cx));
            Theme::set(
                Look {
                    blur_window,
                    ..look
                },
                &overrides,
                cx,
            );
            cx.notify();
        }));

        self.row(title, control.into_any_element())
    }

    /// How large the whole interface draws, stepped by a tenth of the display's own scale.
    pub(super) fn scale_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let scale = self.settings.read(cx).interface_scale();
        let step = move |id: &'static str, icon: &'static str, name: &'static str, delta: f32| {
            let wanted = (scale + delta).clamp(MIN_SCALE, MAX_SCALE);

            Button::new(id)
                .icon(icon)
                .name(i18n::lookup(name, None))
                .small()
                .secondary()
                .disabled(wanted == scale)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings
                        .update(cx, |settings, cx| settings.set_interface_scale(wanted, cx));
                    window.set_zoom(this.settings.read(cx).interface_scale(), cx);
                    cx.notify();
                }))
        };

        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(step("scale-smaller", "icons/minus.svg", "settings-scale-smaller", -SCALE_STEP))
            .child(ui::spoken(
                "settings-scale-value",
                t!("settings-scale-value", value = (scale * 100.).round() as i64),
            ))
            .child(step("scale-larger", "icons/plus.svg", "settings-scale-larger", SCALE_STEP));

        self.row(t!("settings-scale"), actions.into_any_element())
    }

    pub(super) fn font_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = self.look(cx);
        let overrides = self.settings.read(cx).theme_overrides();

        let step = move |id: &'static str, icon: &'static str, name: &'static str, delta: f32| {
            let overrides = overrides.clone();
            let wanted = (look.font + delta).clamp(MIN_FONT, MAX_FONT);

            Button::new(id)
                .icon(icon)
                .name(i18n::lookup(name, None))
                .small()
                .secondary()
                .disabled(wanted == look.font)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings
                        .update(cx, |settings, cx| settings.set_font_size(wanted, cx));
                    Theme::set(
                        Look {
                            font: wanted,
                            ..look
                        },
                        &overrides,
                        cx,
                    );
                    cx.notify();
                }))
        };

        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(step("font-smaller", "icons/minus.svg", "settings-font-smaller", -1.))
            .child(ui::spoken(
                "settings-font-value",
                t!("settings-font-value", size = look.font.round() as i64),
            ))
            .child(step("font-larger", "icons/plus.svg", "settings-font-larger", 1.));

        self.row(t!("settings-font"), actions.into_any_element())
    }

    /// How tall table rows stand, one of three heights.
    pub(super) fn row_size_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = self.look(cx);
        let overrides = self.settings.read(cx).theme_overrides();

        let choices = segmented(
            ROW_SIZE,
            RowSize::ALL.map(|rows| (rows, rows.label())),
            look.rows,
            cx.listener(move |this, rows: &RowSize, _, cx| {
                let rows = *rows;
                this.settings
                    .update(cx, |settings, cx| settings.set_row_size(rows, cx));
                Theme::set(Look { rows, ..look }, &overrides, cx);
                cx.notify();
            }),
        );

        self.row(
            t!("settings-row-size"),
            choices.name(t!("settings-row-size")).into_any_element(),
        )
    }

    /// One card per icon pack, its thumbnail drawn with five of the pack's own glyphs.
    pub(super) fn icon_cards(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let chosen = self.settings.read(cx).icons().to_owned();
        let current = icons::pack(&chosen).unwrap_or_else(icons::active);
        let packs = icons::packs().collect::<Vec<_>>();
        let count = packs.len();

        grid(count as u16, window, cx)
            .children(packs.into_iter().enumerate().map(|(place, pack)| {
                OptionCard::new(pack.id)
                    .choice(pack.title(), pack.id == current.id, place, count)
                    .thumb_height(theme.metrics.list_row * 1.1)
                    .thumb(centred(samples(pack, theme.foreground)))
                    .label(pack.title())
                    .selected(pack.id == current.id)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings
                            .update(cx, |settings, cx| settings.set_icons(pack.id, cx));
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    /// One card per corner rounding, its thumbnail the corner of a surface drawn at that radius.
    pub(super) fn corner_cards(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let look = self.look(cx);
        let overrides = self.settings.read(cx).theme_overrides();

        grid(Rounding::ALL.len() as u16, window, cx)
            .children(
                Rounding::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(place, rounding)| {
                        let overrides = overrides.clone();
                        OptionCard::new(rounding.id())
                            .choice(
                                rounding.label(),
                                look.rounding == rounding,
                                place,
                                Rounding::ALL.len(),
                            )
                            .thumb(corner(rounding, cx))
                            .label(rounding.label())
                            .selected(look.rounding == rounding)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings.update(cx, |settings, cx| {
                                    settings.set_rounding(rounding.id(), cx);
                                });
                                Theme::set(Look { rounding, ..look }, &overrides, cx);
                                cx.notify();
                            }))
                    }),
            )
            .into_any_element()
    }

    /// Two option cards, Centered and Wide. Each thumbnail is a miniature window with its page
    /// drawn at the width that layout gives. The choice is saved on `AppSettings`, and
    /// `Chrome::page` reads it when the pages draw.
    pub(super) fn page_width_cards(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let chosen = self.settings.read(cx).page_width();
        let height = cx.theme().metrics.list_row * 2.2;
        let count = PageWidth::ALL.len();

        grid(count as u16, window, cx)
            .children(
                PageWidth::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(place, width)| {
                        OptionCard::new(SharedString::from(format!("page-width-{}", width.id())))
                            .choice(
                                i18n::lookup(width.key(), None),
                                width == chosen,
                                place,
                                count,
                            )
                            .thumb_height(height)
                            .thumb(page_sketch(width, height, cx))
                            .label(i18n::lookup(width.key(), None))
                            .selected(width == chosen)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings
                                    .update(cx, |settings, cx| settings.set_page_width(width, cx));
                                cx.notify();
                            }))
                    }),
            )
            .into_any_element()
    }

    /// The image behind the window: a button that picks one, and once there is one its file's
    /// name, a button that picks another and one that takes it away.
    pub(super) fn background_image_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let name = self
            .settings
            .read(cx)
            .background_image()
            .map(|path| match path.file_name() {
                Some(name) => SharedString::from(name.to_string_lossy().into_owned()),
                None => SharedString::from(path.to_string_lossy().into_owned()),
            });
        let label = match name {
            Some(_) => t!("settings-background-image-change"),
            None => t!("settings-background-image-choose"),
        };
        let choose = Button::new("background-image-choose")
            .label(label)
            .small()
            .secondary()
            .on_click(cx.listener(|this, _, window, cx| this.choose_background_image(window, cx)));

        let control = div()
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .when_some(name, |this, name| {
                this.child(
                    div()
                        .min_w_0()
                        .max_w(theme.metrics.cover)
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(name),
                )
                .child(
                    Button::new("background-image-remove")
                        .ghost()
                        .small()
                        .icon("icons/x.svg")
                        .tint(theme.muted_foreground)
                        .tooltip("settings-background-image-remove")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.background_task = None;
                            this.set_background_image(None, cx);
                        })),
                )
            })
            .child(choose);

        self.row(t!("settings-background-image"), control.into_any_element())
    }

    /// Asks for an image file and lays it behind the window once it decodes. A file that does
    /// not decode is refused with a toast and leaves the current background as it was.
    fn choose_background_image(&mut self, window: &Window, cx: &mut Context<Self>) {
        let room = crate::chrome::wallpaper::room(window, cx);
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        self.background_task = Some(cx.spawn(async move |this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(error)) => {
                    log::warn!("settings: cannot open the file dialog: {error:#}");
                    cx.update(|cx| Toasts::show(Outcome::Failed, "toast-file-dialog-failed", cx));
                    None
                }
                _ => None,
            };
            let Some(path) = path else {
                return;
            };
            let decoded = cx
                .update(|cx| crate::chrome::wallpaper::decode_pick(path.clone(), room, cx))
                .await;
            this.update(cx, |this, cx| match decoded {
                Ok(image) => {
                    crate::chrome::wallpaper::hand_over(path.clone(), image, cx);
                    this.set_background_image(Some(path), cx);
                }
                Err(error) => {
                    log::warn!(
                        "settings: cannot show {} behind the window: {error}",
                        path.display()
                    );
                    Toasts::show(Outcome::Failed, "toast-background-image-failed", cx);
                }
            })
            .ok();
        }));
    }

    /// Stores the background image and draws the theme again, since the window is thinned over
    /// an image by the image's own transparency.
    fn set_background_image(&mut self, image: Option<PathBuf>, cx: &mut Context<Self>) {
        let overrides = self.settings.update(cx, |settings, cx| {
            settings.set_background_image(image, cx);
            settings.theme_overrides()
        });
        Theme::set(self.look(cx), &overrides, cx);
        cx.notify();
    }

    pub(super) fn opacity_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let look = self.look(cx);
        let overrides = self.settings.read(cx).theme_overrides();
        let transparency = match look.transparent {
            true => look.transparency,
            false => 0.,
        };
        let value = 1. - transparency / MAX_TRANSPARENCY;
        let percent = ((1. - transparency) * 100.).round() as i64;

        let control = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("settings-opacity-slider")
                    .role(Role::Group)
                    .aria_label(t!("settings-opacity"))
                    .w(theme.metrics.cover)
                    .child(
                        Scrubber::new(&self.opacity, value)
                            .name(t!("settings-opacity"))
                            .value(t!("settings-opacity-value", percent = percent))
                            .colors(theme.progress_bar, theme.muted, theme.foreground)
                            .on_move(cx.listener(move |this, fraction: &f32, _, cx| {
                                let transparency = (1. - *fraction) * MAX_TRANSPARENCY;
                                let transparent = transparency > 0.;
                                this.settings.update(cx, |settings, cx| {
                                    settings.set_transparent(transparent, cx);
                                    settings.set_transparency(transparency, cx);
                                });
                                Theme::set(
                                    Look {
                                        transparent,
                                        transparency,
                                        ..look
                                    },
                                    &overrides,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                ui::spoken(
                    "settings-opacity-value",
                    t!("settings-opacity-value", percent = percent),
                )
                .flex_none()
                .w(theme.metrics.control * 1.5)
                .whitespace_nowrap()
                .text_right(),
            );

        self.row(t!("settings-opacity"), control.into_any_element())
    }

    pub(super) fn adaptive_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let (on, neutral) = {
            let settings = self.settings.read(cx);
            let theme = settings.theme();
            (
                settings.adaptive_theme(),
                [ThemeKind::System, ThemeKind::Dark, ThemeKind::Light]
                    .into_iter()
                    .any(|kind| kind.id() == theme),
            )
        };
        let look = self.look(cx);
        let title = t!("settings-adaptive");
        let control = chip(
            "adaptive-theme-chip",
            "icons/blend.svg",
            title.clone(),
            title.clone(),
            on,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            let adaptive = !on;
            let reset = adaptive && !neutral;
            let kind = match reset {
                true => ThemeKind::Dark,
                false => look.kind,
            };
            let overrides = this.settings.update(cx, |settings, cx| {
                settings.set_adaptive_theme(adaptive, cx);
                if reset {
                    settings.set_theme(kind.id(), cx);
                }
                settings.theme_overrides()
            });
            if reset {
                Theme::fade(Look { kind, ..look }, &overrides, cx);
            }
        }));

        self.row(title, control.into_any_element())
    }

    pub(super) fn system_accent_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.read(cx).system_accent();
        let title = t!("settings-system-accent");
        let control = chip(
            "system-accent-chip",
            "icons/palette.svg",
            title.clone(),
            title.clone(),
            on,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings
                .update(cx, |settings, cx| settings.set_system_accent(!on, cx));
        }));
        self.row(title, control.into_any_element())
    }
}

/// Five glyphs drawn from `pack`, the way its card shows it.
fn samples(pack: &'static icons::Pack, tint: Hsla) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .children(icons::SAMPLES.iter().map(|name| {
            svg()
                .path(icons::shown(pack, name))
                .size(SAMPLE)
                .flex_none()
                .text_color(tint)
        }))
}

pub(super) fn usable_fonts(text_system: std::sync::Arc<gpui::TextSystem>) -> Vec<SharedString> {
    let mut names = text_system.all_font_names();
    names.sort_unstable();
    names.dedup();

    let names: Vec<String> = names
        .into_iter()
        .filter(|name| !name.starts_with('.') && name != crate::shared::typeface::HANGUL_FONT)
        .collect();
    // A family whose metrics report an inverted glyph box would crash the renderer the moment a
    // line was painted in it, so it never reaches the picker. See `shared::typeface`.
    crate::shared::typeface::drawable(&text_system, names)
        .into_iter()
        .map(SharedString::from)
        .collect()
}

/// The top left corner of a surface drawn at `rounding`'s radius, the rest of it cut off by
/// the thumbnail.
pub(super) fn corner(rounding: Rounding, cx: &App) -> Div {
    let theme = cx.theme();

    div().size_full().relative().child(
        div()
            .absolute()
            .top(relative(0.3))
            .left(relative(0.25))
            .w_full()
            .h_full()
            .smooth(rounding.radius())
            .border_2()
            .border_color(theme.muted_foreground)
            .bg(theme.secondary),
    )
}

/// A miniature window `height` tall: a sidebar on the left and a page of a title, a row of
/// cards and three list lines in the content area. The centred page takes `CENTRED_SHARE` of the
/// content area and stands in its middle with four cards, the wide page fills it with six.
fn page_sketch(width: PageWidth, height: Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    let radius = theme.radius * 0.25;
    let ink = theme.foreground.opacity(0.6);
    let muted = theme.muted_foreground.opacity(0.4);
    let pad = height * 0.12;
    let gap = height * 0.08;
    let line = height * 0.04;
    let (share, cards) = match width {
        PageWidth::Centered => (CENTRED_SHARE, 4),
        PageWidth::Wide => (1., 6),
    };

    let sidebar = div()
        .flex_none()
        .h_full()
        .w(relative(0.16))
        .flex()
        .flex_col()
        .gap(gap * 0.75)
        .p(pad * 0.75)
        .bg(theme.secondary)
        .border_r_1()
        .border_color(theme.border)
        .children(
            [0.9, 0.7, 0.8, 0.6]
                .into_iter()
                .map(|share| sketch_stroke(share, line, muted, radius)),
        );

    let page = div()
        .w(relative(share))
        .flex()
        .flex_col()
        .gap(gap)
        .child(sketch_stroke(0.3, height * 0.06, ink, radius))
        .child(div().flex().gap(gap * 0.75).children((0..cards).map(|_| {
            div()
                .flex_1()
                .h(height * 0.28)
                .rounded(radius)
                .bg(theme.primary.opacity(0.3))
        })))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(gap * 0.75)
                .child(sketch_stroke(1., line, muted, radius))
                .child(sketch_stroke(0.9, line, muted, radius))
                .child(sketch_stroke(0.6, line, muted, radius)),
        );

    div()
        .size_full()
        .flex()
        .bg(theme.background)
        .child(sidebar)
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .justify_center()
                .px(pad)
                .pt(pad)
                .child(page),
        )
}

/// A line of text in a sketch, `width` of its slot across and `thickness` tall.
fn sketch_stroke(width: f32, thickness: Pixels, fill: Hsla, radius: Pixels) -> Div {
    div()
        .w(relative(width))
        .h(thickness)
        .rounded(radius)
        .bg(fill)
}

/// `content` in the middle of a thumbnail.
fn centred(content: impl IntoElement) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(content)
}
