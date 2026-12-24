use std::ops::Range;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable,
    FontWeight, Global, InteractiveElement, MouseButton, Render, SharedString, Task,
    UTF16Selection, Window, canvas, div, px,
};
use i18n::t;
use state::{ImportPhase, Wisp};
use crate::shared::overlay::Overlay;
use ui::{
    ActiveTheme as _, Button, Dismiss, FORM_CONTEXT, INPUT_CONTEXT, Input, Modal, Paste, TabBar,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Link,
    Text,
}

pub struct PlaylistImport {
    open: bool,
    mode: Mode,
    link: Entity<Input>,
    text: Entity<PlaylistText>,
    name: Entity<Input>,
    focus: FocusHandle,
    restore: Option<FocusHandle>,
}

struct Installed(Entity<PlaylistImport>);

impl Global for Installed {}

impl PlaylistImport {
    pub fn entity(cx: &mut App) -> Entity<Self> {
        if cx.try_global::<Installed>().is_none() {
            let entity = cx.new(|cx| Self {
                open: false,
                mode: Mode::Link,
                link: cx
                    .new(|cx| Input::new("playlist-import-link-placeholder", cx).height(px(42.))),
                text: cx.new(|cx| PlaylistText::new(cx)),
                name: cx
                    .new(|cx| Input::new("playlist-import-name-placeholder", cx).height(px(42.))),
                focus: cx.focus_handle(),
                restore: None,
            });
            let observed = Wisp::global(cx).playlist_import.clone();
            cx.observe(&observed, |_, _| {}).detach();
            cx.set_global(Installed(entity));
        }
        cx.global::<Installed>().0.clone()
    }

    pub fn open(window: &mut Window, cx: &mut App) {
        let dialog = Self::entity(cx);
        dialog.update(cx, |this, cx| {
            this.restore = window.focused(cx);
            this.open = true;
            this.link.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        let import = Wisp::global(cx).playlist_import.clone();
        import.update(cx, |import, _| import.dismiss());
        if let Some(focus) = self.restore.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn can_start(&self, cx: &App) -> bool {
        match self.mode {
            Mode::Link => !self.link.read(cx).text().trim().is_empty(),
            Mode::Text => !self.text.read(cx).text.trim().is_empty(),
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if !self.can_start(cx) {
            return;
        }
        let input = match self.mode {
            Mode::Link => self.link.read(cx).text().trim().to_owned(),
            Mode::Text => self.text.read(cx).text.clone(),
        };
        let name = self.name.read(cx).text().trim().to_owned();
        let import = Wisp::global(cx).playlist_import.clone();
        import.update(cx, |import, cx| import.start(input, name, cx));
        cx.notify();
    }

    fn input(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = *cx.theme();
        let mode = self.mode;
        let source = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                TabBar::new("playlist-import-mode").items([
                    Button::new("playlist-import-link")
                        .label(t!("playlist-import-link"))
                        .small()
                        .flex_1()
                        .selected(mode == Mode::Link)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mode = Mode::Link;
                            cx.notify();
                        })),
                    Button::new("playlist-import-text")
                        .label(t!("playlist-import-text"))
                        .small()
                        .flex_1()
                        .selected(mode == Mode::Text)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mode = Mode::Text;
                            cx.notify();
                        })),
                ]),
            )
            .child(match mode {
                Mode::Link => self.link.clone().into_any_element(),
                Mode::Text => self.text.clone().into_any_element(),
            });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(source)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .child(t!("playlist-import-name-label")),
                    )
                    .child(self.name.clone()),
            )
            .child(
                div()
                    .p_3()
                    .rounded(theme.radius)
                    .bg(theme.foreground.opacity(0.04))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t!("playlist-import-hint")),
            )
    }

    fn progress(&self, cx: &Context<Self>) -> gpui::Div {
        let theme = *cx.theme();
        let Some(progress) = Wisp::global(cx).playlist_import.read(cx).progress() else {
            return div();
        };
        let running = matches!(
            progress.phase,
            ImportPhase::Parsing | ImportPhase::Matching | ImportPhase::Adding | ImportPhase::Cover
        );
        let phase = match progress.phase {
            ImportPhase::Parsing => t!("playlist-import-parsing"),
            ImportPhase::Matching => t!("playlist-import-matching"),
            ImportPhase::Adding => t!("playlist-import-adding"),
            ImportPhase::Cover => t!("playlist-import-cover"),
            ImportPhase::Finished => t!("playlist-import-finished"),
            ImportPhase::Cancelled => t!("playlist-import-cancelled"),
            ImportPhase::Failed => t!("playlist-import-failed"),
            ImportPhase::Idle => String::new().into(),
        };
        let percent = if progress.total == 0 {
            0
        } else {
            progress.done * 100 / progress.total
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(phase))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(format!("{percent}%"))),
                    ),
            )
            .child(
                div()
                    .id("playlist-import-progress")
                    .h(px(6.))
                    .rounded(px(3.))
                    .bg(theme.foreground.opacity(0.1))
                    .child(
                        div()
                            .h_full()
                            .rounded(px(3.))
                            .bg(theme.foreground)
                            .w(gpui::relative(percent as f32 / 100.0)),
                    ),
            )
            .when(
                !progress.source_name.is_empty() || !progress.target_name.is_empty(),
                |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .when(!progress.source_name.is_empty(), |this| {
                                this.child(
                                    div().text_xs().text_color(theme.muted_foreground).child(
                                        format!(
                                            "{} · {}",
                                            t!("playlist-import-source"),
                                            progress.source_name
                                        ),
                                    ),
                                )
                            })
                            .when(!progress.target_name.is_empty(), |this| {
                                this.child(
                                    div().text_xs().text_color(theme.muted_foreground).child(
                                        format!(
                                            "{} · {}",
                                            t!("playlist-import-target"),
                                            progress.target_name
                                        ),
                                    ),
                                )
                            }),
                    )
                },
            )
            .when(!progress.current.is_empty(), |this| {
                this.child(
                    div()
                        .p_3()
                        .rounded(theme.radius)
                        .bg(theme.foreground.opacity(0.04))
                        .text_sm()
                        .child(progress.current.clone()),
                )
            })
            .when(!running, |this| {
                this.child(div().text_sm().child(t!(
                    "playlist-import-summary",
                    success = progress.success,
                    unmatched = progress.unmatched,
                    failed = progress.failed
                )))
            })
            .when_some(progress.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
    }
}

impl Overlay for PlaylistImport {
    fn open(&self, _: &Window, _: &App) -> bool {
        self.open
    }
}

impl Render for PlaylistImport {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let progress = Wisp::global(cx)
            .playlist_import
            .read(cx)
            .progress()
            .cloned();
        let running = progress.as_ref().is_some_and(|progress| {
            matches!(
                progress.phase,
                ImportPhase::Parsing
                    | ImportPhase::Matching
                    | ImportPhase::Adding
                    | ImportPhase::Cover
            )
        });
        let can_start = progress.is_none() && self.can_start(cx);
        let body = if progress.is_some() {
            self.progress(cx)
        } else {
            self.input(cx)
        };
        div()
            .absolute()
            .inset_0()
            .key_context(FORM_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                cx.stop_propagation();
                this.close(window, cx);
            }))
            .child(
                Modal::new("playlist-import", t!("playlist-import-title"))
                    .detail(t!("playlist-import-detail"))
                    .w(px(460.))
                    .child(body)
                    .when(!running && progress.is_none(), |modal| {
                        modal.action(
                            Button::new("cancel-playlist-import")
                                .ghost()
                                .label(t!("common-cancel"))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.close(window, cx)),
                                ),
                        )
                    })
                    .when(!running && progress.is_none(), |modal| {
                        modal.action(
                            Button::new("start-playlist-import")
                                .primary()
                                .label(t!("playlist-import-start"))
                                .disabled(!can_start)
                                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                        )
                    })
                    .when(running, |modal| {
                        modal.action(
                            Button::new("stop-playlist-import")
                                .ghost()
                                .label(t!("common-cancel"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let import = Wisp::global(cx).playlist_import.clone();
                                    import.update(cx, |import, _| import.cancel());
                                    this.close(window, cx);
                                })),
                        )
                    })
                    .when(progress.is_some() && !running, |modal| {
                        modal.action(
                            Button::new("close-playlist-import")
                                .primary()
                                .label(t!("common-close"))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.close(window, cx)),
                                ),
                        )
                    })
                    .when(running, |modal| {
                        modal.action(
                            Button::new("background-playlist-import")
                                .primary()
                                .label(t!("playlist-import-background"))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.close(window, cx)),
                                ),
                        )
                    })
                    .on_dismiss(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .into_any_element()
    }
}

pub struct PlaylistText {
    text: String,
    focus: FocusHandle,
    selected: Range<usize>,
    focused: bool,
    caret_visible: bool,
    blink: Option<Task<()>>,
}

impl PlaylistText {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            text: String::new(),
            focus: cx.focus_handle(),
            selected: 0..0,
            focused: false,
            caret_visible: false,
            blink: None,
        }
    }

    fn wake_caret(&mut self) {
        self.caret_visible = true;
    }

    fn set_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        self.caret_visible = focused;
        self.blink = None;
        if focused {
            self.blink = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(530))
                        .await;
                    if this
                        .update(cx, |this, cx| {
                            if !this.focused {
                                this.blink = None;
                                return;
                            }
                            this.caret_visible = !this.caret_visible;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }

    fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text.replace_range(self.selected.clone(), text);
        let end = self.selected.start + text.len();
        self.selected = end..end;
        self.wake_caret();
        cx.notify();
    }

    fn backspace(&mut self, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            self.text.replace_range(self.selected.clone(), "");
        } else if self.selected.start > 0 {
            let start = self.text[..self.selected.start]
                .char_indices()
                .next_back()
                .map(|(index, _)| index)
                .unwrap_or(0);
            self.text.replace_range(start..self.selected.start, "");
            self.selected = start..start;
        }
        self.wake_caret();
        cx.notify();
    }
}

impl Focusable for PlaylistText {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for PlaylistText {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let start = self
            .text
            .floor_char_boundary(range.start)
            .min(self.text.len());
        let end = self.text.ceil_char_boundary(range.end).min(self.text.len());
        actual.replace(start..end);
        self.text.get(start..end).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let start = self.text[..self.selected.start].encode_utf16().count();
        let end = self.text[..self.selected.end].encode_utf16().count();
        Some(UTF16Selection {
            range: start..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.unwrap_or_else(|| self.selected.clone());
        let start = self
            .text
            .floor_char_boundary(range.start)
            .min(self.text.len());
        let end = self.text.ceil_char_boundary(range.end).min(self.text.len());
        self.text.replace_range(start..end, text);
        let caret = start + text.len();
        self.selected = caret..caret;
        self.wake_caret();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<gpui::Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.text.len())
    }
}

impl Render for PlaylistText {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let entity = cx.entity();
        let focus = self.focus.clone();
        let focused = self.focus.is_focused(window);
        if focused != self.focused {
            let entity = cx.entity();
            cx.defer(move |cx| {
                entity.update(cx, |this, cx| this.set_focused(focused, cx));
            });
        }
        let hint = self
            .text
            .is_empty()
            .then(|| t!("playlist-import-text-placeholder"));
        let caret = || {
            div()
                .w(px(1.5))
                .h(px(16.))
                .mt(px(2.))
                .flex_none()
                .bg(theme.foreground)
        };
        div()
            .id("playlist-import-text-area")
            .h(px(140.))
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.foreground.opacity(0.14))
            .bg(theme.foreground.opacity(0.04))
            .key_context(INPUT_CONTEXT)
            .track_focus(&self.focus)
            .cursor_text()
            .overflow_y_scroll()
            .role(gpui::accesskit::Role::TextInput)
            .aria_label(t!("playlist-import-text"))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if let Some(text) = cx
                    .read_clipboard(gpui::ClipboardKind::Standard)
                    .and_then(|item| item.text())
                {
                    this.insert(&text, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" {
                    cx.stop_propagation();
                    this.insert("\n", cx);
                } else if event.keystroke.key == "backspace" {
                    cx.stop_propagation();
                    this.backspace(cx);
                } else {
                    window.focus(&this.focus, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus, cx);
                }),
            )
            .child(if self.text.is_empty() {
                div()
                    .flex()
                    .items_start()
                    .gap(px(2.))
                    .when(focused && self.caret_visible, |this| this.child(caret()))
                    .when_some(hint, |this, hint| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(hint),
                        )
                    })
            } else {
                div()
                    .flex()
                    .items_end()
                    .gap(px(2.))
                    .child(div().text_sm().child(self.text.clone()))
                    .when(focused && self.caret_visible, |this| this.child(caret()))
            })
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds: gpui::Bounds<gpui::Pixels>, _, window, cx| {
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}
