use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{AnyElement, Context, ExternalPaths, PathPromptOptions, SharedString, div, px, svg};
use i18n::{localized, t};
use state::{Outcome, Toasts, Wisp};
use ui::{ActiveTheme as _, Button, Modal, Switch, Text};
use wasm_provider::logs::LogLevel;
use wasm_provider::{PluginHealth, PluginInfo};

use super::SettingsView;
use crate::shared::confirm::{Confirm, Kind};
use crate::shared::format::clock_ms;
use crate::shared::marks::ProviderMark;

impl SettingsView {
    /// The installed provider plugins, with the built-in fallback marked as such. Installing
    /// needs a trusted signing key and is not offered here yet; rollback and uninstall act on
    /// the version directories directly and refresh this list.
    pub(super) fn plugins_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let entries: Vec<PluginInfo> = Wisp::global(cx)
            .plugins
            .read(cx)
            .catalog()
            .all()
            .cloned()
            .collect();
        let mut rows = Vec::new();
        for plugin in entries {
            let name = localized(plugin.name, &plugin.name_i18n.others);
            let mark = ProviderMark::of(&plugin.slug).logo(cx);
            let brand = ProviderMark::of(&plugin.slug).brand(cx);
            let mut meta = match Wisp::global(cx).plugins.read(cx).health(&plugin.slug) {
                Some(PluginHealth::Quarantined(_)) => format!(
                    "v{} · ABI {} · {}",
                    plugin.version,
                    plugin.abi,
                    t!("settings-plugin-quarantined")
                ),
                Some(PluginHealth::RolledBack) => format!(
                    "v{} · ABI {} · {}",
                    plugin.version,
                    plugin.abi,
                    t!("settings-plugin-rolled-back")
                ),
                _ => format!(
                    "v{} · ABI {} · {}",
                    plugin.version, plugin.abi, plugin.publisher
                ),
            };
            if Wisp::global(cx)
                .plugins
                .read(cx)
                .sign_in_required(&plugin.slug)
            {
                meta.push_str(&format!(" · {}", t!("settings-plugin-needs-sign-in")));
            }
            if plugin.dev.is_some() {
                meta.push_str(&format!(" · {}", t!("settings-plugin-dev")));
            }
            let actions = {
                let mut actions = div().flex().flex_none().items_center().gap_1();
                let enabled = plugin.enabled;
                actions = actions.child(
                    Switch::new(
                        SharedString::from(format!("plugin-enabled-{}", plugin.slug)),
                        enabled,
                    )
                    .name(t!("settings-plugin-toggle", name = name))
                    .on_click({
                        let plugins = Wisp::global(cx).plugins.clone();
                        let slug = plugin.slug.clone();
                        move |_, _, cx| {
                            let plugins = plugins.clone();
                            let slug = slug.clone();
                            plugins.update(cx, |plugins, cx| {
                                match plugins.set_enabled(&slug, !enabled, cx) {
                                    Ok(()) => Toasts::show(
                                        Outcome::Done,
                                        match enabled {
                                            true => "toast-plugin-disabled",
                                            false => "toast-plugin-enabled",
                                        },
                                        cx,
                                    ),
                                    Err(error) => {
                                        log::warn!("plugins: cannot toggle {slug}: {error:#}");
                                        Toasts::show(Outcome::Failed, "toast-plugin-failed", cx);
                                    }
                                }
                                cx.notify();
                            });
                        }
                    }),
                );
                if let Some(previous) = plugin.previous.clone() {
                    actions = actions.child(
                        Button::new(SharedString::from(format!(
                            "plugin-rollback-{}",
                            plugin.slug
                        )))
                        .label(t!("settings-plugin-rollback"))
                        .small()
                        .secondary()
                        .on_click({
                            let plugins = Wisp::global(cx).plugins.clone();
                            let slug = plugin.slug.clone();
                            let name = SharedString::from(name);
                            move |_, _, cx| {
                                let plugins = plugins.clone();
                                let slug = slug.clone();
                                let name = name.clone();
                                let previous = previous.clone();
                                Confirm::ask(
                                    Kind::PluginRollback(name, previous.into()),
                                    move |cx| {
                                        plugins.update(cx, |plugins, cx| {
                                            match plugins.rollback(&slug, cx) {
                                                Ok(_) => Toasts::show(
                                                    Outcome::Done,
                                                    "toast-plugin-rolled-back",
                                                    cx,
                                                ),
                                                Err(error) => {
                                                    log::warn!(
                                                        "plugins: cannot roll {slug} back: {error:#}"
                                                    );
                                                    Toasts::show(
                                                        Outcome::Failed,
                                                        "toast-plugin-failed",
                                                        cx,
                                                    );
                                                }
                                            }
                                            cx.notify();
                                        });
                                    },
                                    cx,
                                );
                            }
                        }),
                    );
                }
                actions = actions.child(
                    Button::new(SharedString::from(format!("plugin-logs-{}", plugin.slug)))
                        .ghost()
                        .icon("icons/scroll.svg")
                        .size(theme.metrics.control_small)
                        .px_0()
                        .tooltip("settings-plugin-logs")
                        .tint(theme.muted_foreground)
                        .on_click({
                            let slug = plugin.slug.clone();
                            let label = SharedString::from(name);
                            cx.listener(move |this, _, _, cx| {
                                this.open_plugin_log(
                                    SharedString::from(slug.clone()),
                                    label.clone(),
                                    cx,
                                )
                            })
                        }),
                );
                actions
                    .child(
                        Button::new(SharedString::from(format!(
                            "plugin-uninstall-{}",
                            plugin.slug
                        )))
                        .ghost()
                        .icon("icons/trash-2.svg")
                        .size(theme.metrics.control_small)
                        .px_0()
                        .tooltip("settings-plugin-uninstall")
                        .tint(theme.muted_foreground)
                        .on_click({
                            let plugins = Wisp::global(cx).plugins.clone();
                            let slug = plugin.slug.clone();
                            let name = SharedString::from(name);
                            let dev = plugin.dev.is_some();
                            move |_, _, cx| {
                                let plugins = plugins.clone();
                                let slug = slug.clone();
                                let name = name.clone();
                                Confirm::ask(
                                    if dev {
                                        Kind::PluginUninstallDev(name)
                                    } else {
                                        Kind::PluginUninstall(name)
                                    },
                                    move |cx| {
                                        plugins.update(cx, |plugins, cx| {
                                        match plugins.uninstall(&slug, cx) {
                                            Ok(()) => Toasts::show(
                                                Outcome::Done,
                                                "toast-plugin-uninstalled",
                                                cx,
                                            ),
                                            Err(error) => {
                                                log::warn!(
                                                    "plugins: cannot uninstall {slug}: {error:#}"
                                                );
                                                Toasts::show(
                                                    Outcome::Failed,
                                                    "toast-plugin-failed",
                                                    cx,
                                                );
                                            }
                                        }
                                        cx.notify();
                                    });
                                    },
                                    cx,
                                );
                            }
                        }),
                    )
                    .into_any_element()
            };
            rows.push(
                div()
                    .id(SharedString::from(format!("plugin-row-{}", plugin.slug)))
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(theme.metrics.list_row)
                    .child(
                        div().flex_none().size(px(22.)).child(
                            svg()
                                .path(icons::path(mark))
                                .size(px(22.))
                                .text_color(brand),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(SharedString::from(name)))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme.text(Text::Small))
                                    .text_color(theme.muted_foreground)
                                    .child(meta),
                            ),
                    )
                    .child(actions)
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .text_size(theme.text(Text::Small))
                    .text_color(theme.muted_foreground)
                    .child(t!("settings-plugins-empty"))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(rows)
            .on_drop(|paths: &ExternalPaths, _, cx| {
                let packages: Vec<PathBuf> = paths
                    .paths()
                    .iter()
                    .filter(|path| is_wisp(path))
                    .cloned()
                    .collect();
                if packages.is_empty() {
                    Toasts::show(Outcome::Failed, "toast-plugin-wisp-only", cx);
                    return;
                }
                install_packages(packages, cx);
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_2()
                    .child(
                        Button::new("plugin-install")
                            .label(t!("settings-plugin-install"))
                            .icon("icons/plus.svg")
                            .small()
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.plugin_install_open = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("plugin-check-updates")
                            .label(t!("settings-plugin-check"))
                            .icon("icons/refresh-cw.svg")
                            .small()
                            .secondary()
                            .on_click(|_, _, cx| {
                                Wisp::global(cx).plugins.clone().update(cx, |plugins, cx| {
                                    plugins.check_updates_async(true, cx)
                                });
                            }),
                    )
                    .child(
                        Button::new("plugin-reload")
                            .label(t!("settings-plugin-reload"))
                            .icon("icons/refresh-cw.svg")
                            .small()
                            .secondary()
                            .on_click(|_, _, cx| {
                                Wisp::global(cx).plugins.clone().update(cx, |plugins, cx| {
                                    plugins.reload_from_disk(cx)
                                });
                            }),
                    )
                    .child(
                        div()
                            .text_size(theme.text(Text::Small))
                            .text_color(theme.muted_foreground)
                            .child(t!("settings-plugin-install-detail")),
                    ),
            )
            .into_any_element()
    }

    /// Opens the per-plugin log dialog and refreshes it while it stays open.
    pub(super) fn open_plugin_log(
        &mut self,
        slug: SharedString,
        name: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.plugin_log = Some((slug.clone(), name));
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let still = match this.update(cx, |this, cx| {
                    let still = this
                        .plugin_log
                        .as_ref()
                        .is_some_and(|(open, _)| *open == slug);
                    if still {
                        cx.notify();
                    }
                    still
                }) {
                    Ok(still) => still,
                    Err(_) => false,
                };
                if !still {
                    return;
                }
            }
        })
        .detach();
    }

    fn close_plugin_log(&mut self, cx: &mut Context<Self>) {
        self.plugin_log = None;
        cx.notify();
    }

    /// The per-plugin log dialog: the lines the host kept for this plugin, newest at the bottom,
    /// with their clock time and level, and buttons to clear them or close.
    pub(super) fn plugin_log_modal(&self, cx: &mut Context<Self>) -> Option<Modal> {
        let (slug, name) = self.plugin_log.clone()?;
        let theme = *cx.theme();
        let lines = Wisp::global(cx).plugins.read(cx).logs(&slug);
        let list: AnyElement = match lines.is_empty() {
            true => div()
                .py_4()
                .text_size(theme.text(Text::Small))
                .text_color(theme.muted_foreground)
                .child(t!("settings-plugin-logs-empty"))
                .into_any_element(),
            false => div()
                .flex()
                .flex_col()
                .gap_1()
                .children(lines.into_iter().map(|line| {
                    let (level, tint) = match line.level {
                        LogLevel::Error => (t!("settings-plugin-log-error"), theme.danger),
                        LogLevel::Warn => (t!("settings-plugin-log-warn"), theme.status_warning),
                        LogLevel::Info => (t!("settings-plugin-log-info"), theme.status_info),
                        LogLevel::Debug => {
                            (t!("settings-plugin-log-debug"), theme.muted_foreground)
                        }
                        LogLevel::Trace => {
                            (t!("settings-plugin-log-trace"), theme.muted_foreground)
                        }
                    };
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .flex_none()
                                .text_size(theme.text(Text::Small))
                                .text_color(theme.muted_foreground)
                                .child(clock_ms(line.at_ms)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(44.))
                                .text_size(theme.text(Text::Small))
                                .text_color(tint)
                                .child(level),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(theme.text(Text::Small))
                                .text_color(theme.foreground)
                                .child(SharedString::from(line.message)),
                        )
                }))
                .into_any_element(),
        };
        Some(
            Modal::new(
                "settings-plugin-logs",
                t!("settings-plugin-logs-title", name = name.as_ref()),
            )
            .w(px(640.))
            .detail(t!("settings-plugin-logs-detail", slug = slug.as_ref()))
            .child(list)
            .action(
                Button::new("plugin-logs-clear")
                    .ghost()
                    .label(t!("settings-plugin-logs-clear"))
                    .on_click({
                        let slug = slug.clone();
                        move |_, _, cx| {
                            let plugins = Wisp::global(cx).plugins.clone();
                            plugins.update(cx, |plugins, cx| plugins.clear_logs(&slug, cx));
                        }
                    }),
            )
            .action(
                Button::new("plugin-logs-close")
                    .ghost()
                    .label(t!("common-close"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_plugin_log(cx))),
            )
            .on_dismiss(cx.listener(|this, _, _, cx| this.close_plugin_log(cx))),
        )
    }

    /// The install dialog: a drop target for a `.wisp` package, with a plus that opens the
    /// file chooser, so installing does not begin with a system dialog the user did not ask
    /// for.
    pub(super) fn plugin_install_modal(&self, cx: &mut Context<Self>) -> Option<Modal> {
        if !self.plugin_install_open {
            return None;
        }
        let theme = *cx.theme();
        Some(
            Modal::new(
                "settings-plugin-install",
                t!("settings-plugin-install-title"),
            )
            .w(px(520.))
            .detail(t!("settings-plugin-install-note"))
            .child(
                div()
                    .id("plugin-install-drop")
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .h(px(190.))
                    .rounded(theme.radius)
                    .border_1()
                    .border_dashed()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .on_drop(
                        cx.listener(|this, paths: &ExternalPaths, _, cx| {
                            this.land_plugin(paths, cx)
                        }),
                    )
                    .child(
                        Button::new("plugin-install-pick")
                            .icon("icons/plus.svg")
                            .name(t!("settings-plugin-install-pick"))
                            .tooltip("settings-plugin-install-pick")
                            .size(px(44.))
                            .rounded_full()
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.pick_plugin(cx))),
                    )
                    .child(
                        div()
                            .text_color(theme.foreground)
                            .child(t!("settings-plugin-install-drop")),
                    )
                    .child(
                        div()
                            .text_size(theme.text(Text::Small))
                            .text_color(theme.muted_foreground)
                            .child(t!("settings-plugin-install-pick")),
                    ),
            )
            .action(
                Button::new("plugin-install-cancel")
                    .ghost()
                    .label(t!("common-cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_plugin_install(cx))),
            )
            .on_dismiss(cx.listener(|this, _, _, cx| this.close_plugin_install(cx))),
        )
    }

    /// Opens the system file chooser from the dialog's plus. A picked package installs at
    /// once, as a dropped one does.
    fn pick_plugin(&mut self, cx: &mut Context<Self>) {
        let package_receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t!("settings-plugin-open-package")),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = package_receiver.await else {
                return;
            };
            let packages: Vec<PathBuf> = paths.into_iter().filter(|path| is_wisp(path)).collect();
            this.update(cx, |this, cx| {
                install_packages(packages, cx);
                this.plugin_install_open = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Installs every `.wisp` among the dropped paths and closes the dialog; a drop with no
    /// package keeps it open and says what it wants.
    fn land_plugin(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let packages: Vec<PathBuf> = paths
            .paths()
            .iter()
            .filter(|path| is_wisp(path))
            .cloned()
            .collect();
        if packages.is_empty() {
            Toasts::show(Outcome::Failed, "toast-plugin-wisp-only", cx);
            return;
        }
        log::info!("plugins: installing {} dropped packages", packages.len());
        install_packages(packages, cx);
        self.plugin_install_open = false;
        cx.notify();
    }

    fn close_plugin_install(&mut self, cx: &mut Context<Self>) {
        self.plugin_install_open = false;
        cx.notify();
    }
}

fn install_packages(packages: Vec<PathBuf>, cx: &mut gpui::App) {
    if packages.is_empty() {
        Toasts::show(Outcome::Failed, "toast-plugin-wisp-only", cx);
        return;
    }
    let plugins = Wisp::global(cx).plugins.clone();
    plugins.update(cx, |plugins, cx| {
        plugins.install_many_async(packages, cx);
    });
}

fn is_wisp(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("wisp"))
}
