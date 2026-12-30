use super::*;
use gpui::StyleRefinement;
use ui::{Smooth as _, Sprung};
use super::interlude::{DOTS_OPENING, Interlude, Stand};
use super::placed::Placed;
use super::words::Words;
use super::queue::*;
use super::verse::*;

impl Aside {
    pub(super) fn row(
        track: Track,
        index: usize,
        position: QueuePosition,
        queue_revision: u64,
        look: RowLook,
        group: &Rc<[Pin]>,
        (place, total): (usize, usize),
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let RowLook {
            playing,
            drop_line,
            queued,
            picked,
        } = look;
        let theme = *cx.theme();
        let queue_index = position.upcoming();
        let uid = Wisp::global(cx)
            .queue
            .read(cx)
            .uid(position)
            .map(str::to_owned);
        let play_uid = uid.clone();
        let press_uid = uid.clone();
        let current = position == QueuePosition::Current;
        let removable = !current;
        let title = match position {
            QueuePosition::Past(_) => theme.muted_foreground,
            QueuePosition::Current => theme.primary,
            QueuePosition::Upcoming(_) => theme.foreground,
        };
        let pin = track.pin();
        let menu_track = track.clone();
        // A queue entry keeps its uid while it moves, so its nodes stay put for screen readers.
        let key = match (uid.as_deref(), position) {
            (Some(uid), QueuePosition::Past(_)) => format!("past-{uid}"),
            (Some(uid), QueuePosition::Current) => format!("now-{uid}"),
            (Some(uid), QueuePosition::Upcoming(_)) => format!("next-{uid}"),
            (None, _) => index.to_string(),
        };
        let added = track
            .added_by
            .as_deref()
            .filter(|added| queued && !added.name.is_empty() && added.name != added.id);
        let about = match added {
            Some(added) => SharedString::from(format!(
                "{}, {}",
                track.artists,
                t!("queue-added-by", name = added.name.as_str())
            )),
            None => SharedString::from(track.artists.clone()),
        };

        let card = Card::new(
            SharedString::from(format!("queue-track-{key}")),
            SharedString::from(track.name.clone()),
        )
        .aria_description(about)
        .cover(track.cover.clone())
        .bare_meta(
            div()
                .flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .child(
                    crate::shared::artist_links::artist_links(
                        SharedString::from(format!("queue-track-artist-{key}")),
                        track.artist_refs.clone(),
                        track.artists.clone(),
                        theme.muted_foreground,
                    )
                    .without_pin()
                    .text_size(theme.text(Text::Small))
                    .map(|links| match current {
                        true => links.marquee(),
                        false => links.truncate(),
                    }),
                )
                .when_some(added, |this, added| this.child(adder(added, &theme))),
        )
        .tint(title)
        .when(current, Card::marquee)
        .chosen(picked)
        .when(track.explicit, Card::explicit)
        .when_some(play_uid.clone(), |card, uid| {
            card.play(
                playing,
                cx.listener(move |this, _, _, cx| {
                    this.playback
                        .update(cx, |playback, cx| playback.play_queue(&uid, cx));
                }),
            )
        })
        .menu(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
            this.track_menu.reset(cx);
            this.context_menu = Some(ContextMenuState {
                track: menu_track.clone(),
                revision: queue_revision,
                position: event.position,
            });
            cx.notify();
        }))
        .when(!current, |card| {
            card.press(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let (modifiers, clicks) = match event {
                    ClickEvent::Mouse(click) => (click.down.modifiers, click.down.click_count),
                    // A keyboard or screen reader activation plays at once, as a double click
                    // would.
                    _ => (Modifiers::default(), 2),
                };
                // One click on a row of this app's own queue picks it, and only a second click,
                // or the play button, plays it. A click with Shift or Ctrl always picks, so fast
                // toggling never plays the row.
                let picking = clicks < 2 || modifiers.shift || modifiers.secondary(cx);
                if picking && let Some(uid) = press_uid.as_deref() {
                    window.focus(&this.focus, cx);
                    let (extend, toggle) =
                        (modifiers.shift, modifiers.secondary(cx) && !modifiers.shift);
                    match queue_index {
                        Some(_) => this.pick(uid, extend, toggle, cx),
                        None => this.pick_past(uid, extend, toggle, cx),
                    }
                    return;
                }
                if let Some(uid) = press_uid.as_deref() {
                    this.playback
                        .update(cx, |playback, cx| playback.play_queue(uid, cx));
                }
            }))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.row_pressed = true),
        )
        .when(removable, |card| {
            card.collapsed_action(
                Button::new(SharedString::from(format!("remove-queued-track-{key}")))
                    .ghost()
                    .small()
                    .mr_1()
                    .icon("icons/x.svg")
                    .tooltip("menu-remove-from-queue")
                    .tint(theme.muted_foreground)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.queue.update(cx, |queue, cx| {
                            if let Some(position) =
                                uid.as_deref().and_then(|uid| queue.position(uid))
                            {
                                queue.remove(position, cx);
                            }
                        });
                    })),
            )
        })
        .when_some(queue_index, |this, target| {
            this.on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedPin>, _, cx| {
                    let dragged = event.drag(cx).clone();
                    this.set_gap(
                        event.bounds,
                        event.event.position,
                        target,
                        Some(&dragged),
                        cx,
                    );
                }),
            )
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.set_gap(event.bounds, event.event.position, target, None, cx);
                },
            ))
        })
        .when_some(pin, |this, pin| match queue_index {
            Some(index) => {
                let group = match picked {
                    true => group.clone(),
                    false => Rc::from([]),
                };
                this.pin_from_selection(
                    pin,
                    Spot::new(QUEUE, index).revision(queue_revision),
                    group,
                )
            }
            None if picked => this.pin_selection(pin, group.clone()),
            None => this.pin(pin),
        });

        div()
            .id(SharedString::from(format!("queue-track-container-{key}")))
            .role(Role::ListItem)
            .aria_position_in_set(place)
            .aria_size_of_set(total)
            .relative()
            .min_w_0()
            .child(card)
            .when_some(drop_line, |this, edge| this.child(drop_marker(edge, cx)))
    }

    pub(super) fn menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let ContextMenuState {
            track, position, ..
        } = self.context_menu.clone()?;

        Some(
            Popup::new(position, self.track_menu.for_track(&track, cx))
                .on_close(cx.listener(|this, _, _, cx| this.dismiss_menu(cx))),
        )
    }

    /// The panel's title and, over the queue, the controls that change it.
    pub(super) fn header(
        &self,
        sections: &Sections,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = *cx.theme();

        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .h(snapped(theme.metrics.header, window))
            .px_2()
            .when(self.titled, |this| {
                this.border_b_1().border_color(theme.border).child(eyebrow(
                    match self.tab {
                        SideTab::Queue => t!("queue-title"),
                        SideTab::Lyrics => t!("lyrics-title"),
                    },
                    cx,
                ))
            })
            .when(!self.titled, |this| {
                this.justify_end().pr(theme.metrics.control + px(8.))
            })
            // [wisp] 歌词偏移微调：按歌曲记住，正值让歌词提前。
            .when(self.tab == SideTab::Lyrics, |this| {
                this.child(self.versions_button(cx))
                    .child(self.offset_controls(cx))
            })
            .when(self.tab == SideTab::Queue, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        // Only where a station exists to keep the queue going.
                        .when(
                            Wisp::global(cx).session.read(cx).capabilities().radio,
                            |this| {
                                this.child(
                                    Button::new("toggle-radio")
                                        .ghost()
                                        .small()
                                        .icon("icons/radio.svg")
                                        .tooltip("queue-radio")
                                        .aria_toggled(Toggled::from(
                                            self.playback.read(cx).suggesting(),
                                        ))
                                        .tint(match self.playback.read(cx).suggesting() {
                                            true => theme.primary,
                                            false => theme.muted_foreground,
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.playback.update(cx, |playback, cx| {
                                                playback.toggle_radio(cx)
                                            });
                                        })),
                                )
                            },
                        )
                        .child(
                            Button::new("reset-queue")
                                .ghost()
                                .small()
                                .label(t!("queue-reset"))
                                .tint(theme.muted_foreground)
                                .disabled(!self.queue.read(cx).reordered())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.playback.update(cx, |playback, cx| {
                                        playback.reset_queue(cx)
                                    });
                                })),
                        )
                        .child(
                            Button::new("clear-queue")
                                .ghost()
                                .small()
                                .label(t!("queue-clear"))
                                .tint(theme.muted_foreground)
                                .disabled(
                                    sections.past == 0
                                        && !sections.current
                                        && sections.upcoming == 0,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.playback
                                        .update(cx, |playback, cx| playback.clear_queue(cx));
                                })),
                        ),
                )
            })
    }

    /// [wisp] 歌词版本按钮：多个源都命中时出现，点开列出自动与各源（逐字会标注）。
    pub(super) fn versions_button(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = *cx.theme();
        let lyrics = self.lyrics.read(cx);
        if lyrics.hits().len() < 2 {
            return div().into_any_element();
        }
        let manual = lyrics.picked();

        Button::new("lyrics-versions")
            .ghost()
            .small()
            .icon("icons/mic-vocal.svg")
            .tooltip("lyrics-version-pick")
            .tint(match manual {
                true => theme.primary,
                false => theme.muted_foreground,
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.version_menu = Some(window.mouse_position());
                cx.notify();
            }))
            .into_any_element()
    }

    /// [wisp] 版本菜单：自动（按设置里的源顺序）与每个命中的源。
    pub(super) fn versions_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let position = self.version_menu?;
        // 先把要列的东西取出来，借用在构建菜单项的闭包之前就结束。
        let (manual, entries): (bool, Vec<(usize, SharedString, bool)>) = {
            let lyrics = self.lyrics.read(cx);
            let chosen = lyrics.current().map(|hit| hit.source);
            let entries = lyrics
                .hits()
                .iter()
                .enumerate()
                .map(|(index, hit)| {
                    let name = crate::screens::settings::lyrics::source_name(hit.source);
                    let label: SharedString = match hit.lyrics.worded() {
                        true => t!("lyrics-version-worded-item", source = name.as_ref()),
                        false => name,
                    };
                    (index, label, chosen == Some(hit.source))
                })
                .collect();
            (lyrics.picked(), entries)
        };

        let mut items = vec![
            MenuItem::new("lyrics-version-auto", t!("lyrics-version-auto"))
                .selected(!manual)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.version_menu = None;
                    this.lyrics.update(cx, |lyrics, cx| lyrics.choose_auto(cx));
                    cx.notify();
                })),
        ];
        items.extend(entries.into_iter().map(|(index, label, selected)| {
            MenuItem::new(SharedString::from(format!("lyrics-version-{index}")), label)
                .selected(selected)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.version_menu = None;
                    this.lyrics
                        .update(cx, |lyrics, cx| lyrics.choose(index, cx));
                    cx.notify();
                }))
        }));

        Some(
            Popup::new(position, Menu::new("lyrics-versions-menu").items(items)).on_close(
                cx.listener(|this, _, _, cx| {
                    this.version_menu = None;
                    cx.notify();
                }),
            ),
        )
    }

    /// [wisp] 歌词偏移的 −0.5s / +0.5s 按钮；偏移非零时，那颗显示数值的按钮同时是重置。
    pub(super) fn offset_controls(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = *cx.theme();
        let offset = self.lyrics.read(cx).offset_ms();
        let step = state::LYRIC_OFFSET_NUDGE_MS;
        let shown = SharedString::from(format!("{:+.1}s", offset as f32 / 1000.));

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .when(offset != 0, |this| {
                this.child(
                    Button::new("lyric-offset-reset")
                        .ghost()
                        .small()
                        .label(shown)
                        .tooltip("lyrics-offset-reset")
                        .tint(theme.primary)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lyrics.update(cx, |lyrics, cx| lyrics.reset_offset(cx));
                        })),
                )
            })
            .child(
                Button::new("lyric-offset-back")
                    .ghost()
                    .small()
                    .icon("icons/minus.svg")
                    .tooltip("lyrics-offset-back")
                    .tint(theme.muted_foreground)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.lyrics
                            .update(cx, |lyrics, cx| lyrics.nudge_offset(-step, cx));
                    })),
            )
            .child(
                Button::new("lyric-offset-forward")
                    .ghost()
                    .small()
                    .icon("icons/plus.svg")
                    .tooltip("lyrics-offset-forward")
                    .tint(theme.muted_foreground)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.lyrics
                            .update(cx, |lyrics, cx| lyrics.nudge_offset(step, cx));
                    })),
            )
            .into_any_element()
    }

    pub(super) fn follow(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.tab != SideTab::Lyrics || self.pinned {
            return None;
        }

        Some(
            self.raised(
                ui::perched(
                    Button::new("resume-pin")
                        .secondary()
                        .icon("icons/undo-2.svg")
                        .tooltip("lyrics-follow")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.anchor_verse();
                            cx.notify();
                        })),
                    cx,
                ),
                cx,
            ),
        )
    }

    /// The trip back to the now-playing row, or to the top while nothing is playing, once the
    /// queue has drifted far enough from it to want one.
    pub(super) fn recall(&self, sections: &Sections, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        if self.tab != SideTab::Queue {
            return None;
        }
        let goal = self.resting_offset(sections, window, cx)?;
        let tooltip = match sections.current {
            true => "queue-return-playing",
            false => "nav-return-top",
        };
        let perch = ui::return_to("queue-return-top", &self.scrollbar, goal, tooltip, cx)?;

        Some(self.raised(perch, cx))
    }

    /// The floating follow and return buttons of a fullscreen aside, which leaves them out of
    /// its own render. The fullscreen player draws them over the panel itself, so they stay
    /// above the visualizer it lays over the panel's text.
    pub(crate) fn perches(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Div> {
        let sections = self.playback.read(cx).shown_queue(cx).sections;
        self.follow(cx)
            .into_iter()
            .chain(self.recall(&sections, window, cx))
            .collect()
    }

    /// Places floating controls the way every sidebar does in the workspace, or above the
    /// fullscreen transport.
    pub(super) fn raised(&self, perch: Div, cx: &App) -> Div {
        match self.titled {
            true => Chrome::sidebar_perch(perch, cx),
            false => perch.bottom_16(),
        }
    }

    /// Only workspace asides sit behind the player bar; fullscreen keeps its own clearance.
    pub(super) fn bottom(&self, cx: &App) -> Pixels {
        match self.titled {
            true => Chrome::bottom(cx),
            false => Pixels::ZERO,
        }
    }

    /// The part of the sheet's `view` above the player bar, which is where the sung line is
    /// pinned, so a translucent bar the sheet runs under does not lower the verses. It goes by
    /// where the bar stands rather than by `Chrome::bottom`, since `view` is last frame's layout
    /// and the two would disagree for a frame after the bar turns translucent.
    pub(super) fn shown(&self, mut view: Bounds<Pixels>, window: &Window, cx: &App) -> Bounds<Pixels> {
        if !self.titled {
            return view;
        }
        let foot = window.viewport_size().height - PlayerBar::height(window, cx);
        view.size.height = (view.bottom().min(foot) - view.top()).max(Pixels::ZERO);
        view
    }

    /// Draws the sheet through the body view, rebuilding it only when something about it changed or
/// something in it moves. A sheet standing still replays what it drew last frame.
pub(super) fn verses(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    // The stroke and fan sheets draw as views of their own over the whole page, and a cached
    // body laid them out at the wrong bounds, so those modes are built straight as before.
    if self.tab == SideTab::Lyrics {
        let behind = {
            let s = self.settings.read(cx);
            s.stroke_lyrics() || s.fan_lyrics()
        };
        let synced = self
            .lyrics
            .read(cx)
            .current()
            .is_some_and(|hit| matches!(&hit.lyrics, music::Lyrics::Synced { .. }));
        if behind && synced {
            return self.build_sheet(window, cx);
        }
    }
    let key = self.still_key(window, cx);
    let moving = self.sheet_moving(window, cx);
    let stale = moving || self.sheet_key.as_ref() != Some(&key) || self.body_view.is_none();
    self.sheet_key = Some(key);
    let view = match &self.body_view {
        Some(view) => view.clone(),
        None => {
            let me = cx.entity();
            let view = cx.new(|_| super::body::SheetBody { sheet: me.downgrade() });
            self.body_view = Some(view.clone());
            view
        }
    };
    // The sheet is a column: the scroller and the stroke and fan sheets fill their height with
    // `flex_1`, which a row-parent would spend on width and leave them no height at all.
    view.cached(
        StyleRefinement::default()
            .flex()
            .flex_col()
            .relative()
            .size_full()
            .min_h_0(),
    )
    .stale(stale)
    .into_any_element()
}

/// Whether anything in the sheet moves on its own this frame, which has it draw again whatever
/// it drew last frame.
fn sheet_moving(&self, window: &Window, cx: &App) -> bool {
    let animations = ui::motion::animates(cx);
    let bar = self.verse_bar.read(cx);
    let touch = self.over.is_some()
        || self.hovered.is_some()
        || self.fading.is_some()
        || self.held.is_some()
        || self.rising.is_some();
    let parallax = (self.parallax_x.position.abs() > 0.01 || self.parallax_y.position.abs() > 0.01)
        && self.settings.read(cx).parallax_lyrics();
    let _ = window;
    let settings = self.settings.read(cx);
    matches!(
        self.playback.read(cx).state(),
        PlaybackState::Playing
    ) || settings.stroke_lyrics()
        || settings.fan_lyrics()
        || !self.drifts.is_empty()
        || touch
        || self.leads.moving()
        || bar.presentation().y != px(0.)
        || bar.gliding()
        || (self.pinned && self.aiming)
        || self.flying
        || self.placing
        || self.reflowed
        || (animations && !self.rewritten.is_empty())
        || (animations
            && self
                .break_seen
                .is_some_and(|(_, at)| at.elapsed() < Interlude::ENTRANCE))
        || (animations && !self.break_cuts.is_empty())
        || (animations && !self.rooms.is_empty())
        || !self.clear.resting()
        || self.unlaid
        || parallax
}

}

/// Everything the sheet draws from, so two equal keys draw the same sheet.
#[derive(PartialEq)]
pub(super) struct StillKey {
    take: u64,
    position: std::time::Duration,
    scrub: Option<(std::time::Duration, bool)>,
    state: u8,
    lines: bool,
    viewport: (Pixels, Pixels),
    offset: Pixels,
    verse: Pixels,
    lane: Pixels,
    line_height: Pixels,
    wrap_width: Pixels,
    wrap_size: Pixels,
    verse_pad: Pixels,
    phrase_gap: Pixels,
    scripts: Option<RomanizationScripts>,
    accent: Hsla,
    theme: (Hsla, Hsla),
    font: u64,
    flags: u32,
    blur_amount: f32,
    sharpen: f32,
    sink: f32,
    over: Option<Warm>,
    hovered: Option<Warm>,
    fading: Option<Warm>,
    held: Option<Warm>,
    rising: Option<Warm>,
    pinned: bool,
    pinning: Option<usize>,
    nudges: u64,
    bottom: (Pixels, Pixels),
    parallax: (f32, f32),
}

impl Aside {
    fn still_key(&mut self, window: &mut Window, cx: &mut Context<Self>) -> StillKey {
        let playback = self.playback.read(cx);
        let position = playback.shown_place(cx).at;
        let scrub = playback.scrubbed(cx).map(|scrub| (scrub.at, scrub.dragged));
        let take = self.lyrics.read(cx).revision();
        let state = match self.lyrics.read(cx).state() {
            LyricsState::Idle => 0,
            LyricsState::Loading => 1,
            LyricsState::Ready => 2,
            LyricsState::Instrumental => 3,
            LyricsState::Missing => 4,
            LyricsState::Failed(_) => 5,
        };
        let (f_fade, f_edge, f_distance, f_breath, f_parallax, f_karaoke, f_blur, f_cover,
            f_plain, f_stroke, f_fan, blur_amount, font) = {
            let s = self.settings.read(cx);
            (
                s.fade_lyrics(),
                s.edge_feather_lyrics(),
                s.distance_scale_lyrics(),
                s.breathing_lyrics(),
                s.parallax_lyrics(),
                s.karaoke_lyrics(),
                s.blur_lyrics(),
                s.lyrics_cover_color(),
                s.scroll_plain_lyrics(),
                s.stroke_lyrics(),
                s.fan_lyrics(),
                s.lyrics_blur_amount(),
                font_key(s.lyrics_font()),
            )
        };
        let mut flags = 0u32;
        for (bit, on) in [
            f_fade, f_edge, f_distance, f_breath, f_parallax, f_karaoke, f_blur, f_cover,
            f_plain, f_stroke, f_fan, ui::effects(), ui::motion::animates(cx), self.titled,
        ]
        .iter()
        .enumerate()
        {
            if *on {
                flags |= 1 << bit;
            }
        }
        let theme = *cx.theme();
        let scroll = self.verse_bar.read(cx).scroll().clone();
        let frame_scale = match self.titled {
            true => 1.,
            false => lyrics_frame_scale(window.viewport_size()),
        };
        let ratio = match self.titled {
            true => self.settings.read(cx).panel_lyrics_scale(),
            false => self.settings.read(cx).fullscreen_lyrics_scale(),
        } * frame_scale;
        let (verse, lane) = verse_sizes(self.titled, ratio, &theme);
        let line_height = snapped(active_verse_size(verse) * ui::LEADING, window);
        let wrap_size = active_verse_size(verse);
        let sheet_padding = theme.metrics.pad * 0.75;
        let row_width = scroll.bounds().size.width - sheet_padding * 2.;
        let verse_pad = verse * VERSE_SIDE_PADDING;
        let wrap_width = (row_width - verse_pad * 2.).max(Pixels::ZERO);
        let accent = match f_cover {
            true => self.accent.unwrap_or(theme.foreground),
            false => theme.foreground,
        };
        let scripts = match self.settings.read(cx).romanized_lyrics() {
            true => Some(self.settings.read(cx).romanization_scripts()),
            false => None,
        };
        StillKey {
            take,
            position,
            scrub,
            state,
            lines: self.sheet_lines.is_some(),
            viewport: (window.viewport_size().width, window.viewport_size().height),
            offset: scroll.offset().y,
            verse,
            lane,
            line_height,
            wrap_width,
            wrap_size,
            verse_pad,
            phrase_gap: snapped(verse_gap(verse), window),
            scripts,
            accent,
            theme: (theme.background, theme.foreground),
            font,
            flags,
            blur_amount,
            sharpen: self.sharpen_progress(window),
            sink: match ui::motion::animates(cx) {
                true => self.sink_progress(window),
                false => 1.,
            },
            over: self.over,
            hovered: self.hovered,
            fading: self.fading,
            held: self.held,
            rising: self.rising,
            pinned: self.pinned,
            pinning: self.pinning,
            nudges: self.nudges,
            bottom: (self.bottom(cx), self.bar_clearance),
            parallax: (self.parallax_x.position, self.parallax_y.position),
        }
    }
}

impl Aside {
/// Draws the sheet from scratch: the rows, the scroller and the credit under them.
pub(super) fn build_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
    let font = crate::shared::typeface::lyrics_font(
        self.settings.read(cx).lyrics_font(),
        &cx.text_system(),
    );
    // The sheet measures its words as it draws them, so the lyric font has to be the window's
    // text style before any row is laid out.
    let typed = StyleRefinement::default().font(font.clone()).text;
    window.with_text_style(Some(typed), |window| self.build_sheet_with(font, window, cx))
}

fn build_sheet_with(
    &mut self,
    font: Font,
    window: &mut Window,
    cx: &mut Context<Self>,
) -> gpui::AnyElement {
        if self.tab == SideTab::Lyrics
            && self.settings.read(cx).stroke_lyrics()
            && self
                .lyrics
                .read(cx)
                .current()
                .is_some_and(|hit| matches!(&hit.lyrics, music::Lyrics::Synced { .. }))
        {
            return div()
                .w_full()
                .flex_1()
                .min_h_0()
                .font(font)
                .child(self.stroke.clone())
                .into_any_element();
        }
        if self.tab == SideTab::Lyrics
            && self.settings.read(cx).fan_lyrics()
            && self.lyrics.read(cx).current().is_some_and(|hit| {
                matches!(&hit.lyrics, music::Lyrics::Synced { lines } if !lines.is_empty())
            })
        {
            return div()
                .w_full()
                .flex_1()
                .min_h_0()
                .font(font)
                .child(self.fan.clone())
                .into_any_element();
        }
        if self.settings.read(cx).breathing_lyrics() && self.spectrum_listener.is_none() {
            if let Some(spectrum) = self.playback.read(cx).spectrum(cx) {
                self.spectrum_listener = Some(spectrum.listen());
            }
        }
        let theme = *cx.theme();
        let playback = self.playback.read(cx);
        let place = playback.shown_place(cx);
        let position = place.at;
        let singing = place.flows;
        let scrub = place.scrub;
        let scrubbing = scrub.is_some();
        let bass = playback
            .spectrum(cx)
            .map(|spectrum| bass_energy(&spectrum))
            .unwrap_or(0.);
        let now = std::time::Instant::now();
        let elapsed = now
            .duration_since(self.breath_since)
            .as_secs_f32()
            .min(0.064);
        self.breath_since = now;
        let target = match singing {
            true => bass,
            false => 0.,
        };
        let tau = match target > self.breath_energy {
            true => BREATH_ATTACK_SECS,
            false => BREATH_RELEASE_SECS,
        };
        self.breath_energy = approach(self.breath_energy, target, elapsed, tau);
        let lyrics = self.lyrics.read(cx);
        // [wisp] 歌词时基按歌曲偏移：正值（歌词提前）加到播放位置上，负值回退，不早于 0。
        let position = match lyrics.offset_ms() {
            0 => position,
            ms if ms > 0 => position + lyrics.offset_time(),
            _ => position.saturating_sub(lyrics.offset_time()),
        };
        let place = state::Place { at: position, ..place };
        let state = lyrics.state().clone();
        let shown = lyrics.current().is_some();
        let mirrored = lyrics
            .current()
            .is_some_and(|hit| reads_right_to_left(&hit.lyrics));
        let lines = match (&state, lyrics.current().map(|hit| &hit.lyrics)) {
            (LyricsState::Ready, Some(music::Lyrics::Synced { lines })) => Some(lines.clone()),
            _ => None,
        };
        self.sheet_lines = lines.clone();
        let me = cx.entity();
        if let Some(hit) = lyrics.current() {
            let language = i18n::language();
            let fresh = self.credit.as_ref().is_some_and(|credit| {
                credit.source == hit.source
                    && credit.writers == hit.writers
                    && credit.language == language
            });
            if !fresh {
                self.credit = Some(Credit {
                    source: hit.source,
                    writers: hit.writers.clone(),
                    language,
                    lines: credit_lines(hit.source, &hit.writers),
                });
            }
        }
        let following = (self.verse_of.as_deref() != lyrics.following())
            .then(|| lyrics.following().map(str::to_owned));
        let take = lyrics.revision();
        let (
            karaoke_lyrics,
            romanization_scripts,
            blur_lyrics,
            lyrics_blur_amount,
            fade_lyrics,
            edge_feather_lyrics,
            distance_scale_lyrics,
            breathing_lyrics,
            parallax_lyrics,
        ) = {
            let settings = self.settings.read(cx);
            (
                settings.karaoke_lyrics(),
                settings
                    .romanized_lyrics()
                    .then(|| settings.romanization_scripts()),
                settings.blur_lyrics(),
                settings.lyrics_blur_amount(),
                settings.fade_lyrics(),
                settings.edge_feather_lyrics(),
                settings.distance_scale_lyrics(),
                settings.breathing_lyrics(),
                settings.parallax_lyrics(),
            )
        };
        let karaoke_effects = karaoke_lyrics && effects();
        let frame_scale = match self.titled {
            true => 1.,
            false => lyrics_frame_scale(window.viewport_size()),
        };
        let scale = match self.titled {
            true => self.settings.read(cx).panel_lyrics_scale(),
            false => self.settings.read(cx).fullscreen_lyrics_scale(),
        } * frame_scale;
        let (verse, lane_size) = verse_sizes(self.titled, scale, &theme);
        // Every row stands on whole device pixels, or it would shift by a part of one as the sheet
        // comes to rest under it.
        let line_height = snapped(active_verse_size(verse) * ui::LEADING, window);
        let phrase_gap = snapped(verse_gap(verse), window);
        let accent = match self.settings.read(cx).lyrics_cover_color() {
            true => self.accent.unwrap_or(theme.foreground),
            false => theme.foreground,
        };
        let pace = lines
            .as_ref()
            .map(|lines| self.song_pace(lines))
            .unwrap_or(f32::INFINITY);
        let sung = Sung {
            karaoke: karaoke_effects,
            lane: lane_size,
            scripts: romanization_scripts,
            theme,
            karaoke_tint: accent,
            pace,
            rise: px(0.),
            rise_steps: 1.,
            glow: karaoke_effects && theme.foreground.l > 0.5,
            swell: false,
            off_grid: false,
            fit: 1.,
            size: active_verse_size(verse),
            verse,
            mirrored,
        };

        if let Some(following) = following {
            self.verse_of = following;
            self.verse_take = take;
            self.readings = readings(lines.as_deref());
            self.rewritten.clear();
            self.forget_verse();
            self.anchor_verse();
            let scroll = self.verse_bar.read(cx).scroll().clone();
            scroll.set_offset(gpui::point(scroll.offset().x, px(0.)));
            self.verse_bar
                .update(cx, |bar, _| bar.remember_offset(scroll.offset().y));
        } else if self.verse_take != take {
            self.verse_take = take;
            let readings = readings(lines.as_deref());
            // Nothing was on screen before, so there is no change to play: the
            // sheet is simply put up.
            self.rewritten = match self.showed {
                true => rewritten(&self.readings, &readings),
                false => HashSet::new(),
            };
            // Synced lyrics on screen keep their rows where they stood, so the lines the new ones
            // read the same stay as sharp as they were rather than hazing as not laid out.
            let kept = self.showed && !self.readings.is_empty();
            self.readings = readings;
            self.resolved = std::time::Instant::now();
            // New lyrics for the same song keep a break that plays on through them, and see out
            // one the song just left, now before whichever of their lines starts as it ended.
            let (seen, unlaid) = (self.break_seen, self.unlaid);
            let cuts = std::mem::take(&mut self.break_cuts);
            let cuts = cuts.into_iter().filter_map(|(mut stand, at)| {
                let lines = lines.as_deref().unwrap_or_default();
                stand.line = (0..lines.len()).find(|&index| {
                    lines[index].start.abs_diff(stand.span.end) <= BREAK_SAME
                        && instrumental_gap_before(lines, index) >= INSTRUMENTAL_BREAK
                })?;
                Some((stand, at))
            });
            let cuts = cuts.collect();
            self.forget_verse();
            self.break_seen = seen;
            self.break_cuts = cuts;
            if kept {
                self.unlaid = unlaid;
            }
            self.adopting = self.showed;
            self.anchor_verse();
        }
        self.showed = shown;

        let empty = |key: &'static str, cx: &mut Context<Self>| {
            let text = i18n::lookup(key, None);
            vacant(text.clone(), cx)
                .spoken(key)
                .flex_1()
                .into_any_element()
        };

        // aim before reading
        if let Some(lines) = &lines {
            let held = scrub.map(|scrub| scrub.at);
            if held.is_some() && held != self.scrubbed {
                // every move of a held seek bar takes the sheet back from a reader who scrolled it
                self.pinning = None;
                if !self.pinned {
                    self.anchor_verse();
                }
            }
            self.scrubbed = held;
            let live = active_lyrics_row(lines, position);
            let focus = match self.pinning {
                Some(row) if Some(row) != live => Some(row),
                _ => {
                    self.pinning = None;
                    live
                }
            };
            self.pin_verse(focus, scrubbing, window, cx);
        }
        let plain = state == LyricsState::Ready
            && matches!(
                self.lyrics.read(cx).current().map(|hit| &hit.lyrics),
                Some(music::Lyrics::Plain { .. })
            );
        if plain && self.settings.read(cx).scroll_plain_lyrics() {
            self.scroll_plain(place, window, cx);
        }

        let verse_pad = verse * VERSE_SIDE_PADDING;
        let sheet_padding = theme.metrics.pad * 0.75;
        let wrap_size = active_verse_size(verse);
        let scroll = self.verse_bar.read(cx).scroll().clone();
        let (nudges, presentation) = {
            let bar = self.verse_bar.read(cx);
            (bar.nudges(), bar.presentation().y)
        };
        let animations = ui::motion::animates(cx);
        if !animations {
            self.drifts.clear();
        }
        let parallax = match (parallax_lyrics, animations) {
            (true, true) => {
                let target = parallax_offset(self.pointer, scroll.bounds(), self.parallax_inside);
                let now = std::time::Instant::now();
                let elapsed = now
                    .duration_since(self.parallax_since)
                    .as_secs_f32()
                    .min(0.064);
                self.parallax_since = now;
                let spring = Springs::RESPONSIVE;
                self.parallax_x = spring.step(self.parallax_x, target.x.as_f32(), elapsed);
                self.parallax_y = spring.step(self.parallax_y, target.y.as_f32(), elapsed);
                if !spring.is_settled(self.parallax_x, target.x.as_f32(), 0.05)
                    || !spring.is_settled(self.parallax_y, target.y.as_f32(), 0.05)
                {
                    window.request_animation_frame();
                }
                gpui::point(px(self.parallax_x.position), px(self.parallax_y.position))
            }
            _ => {
                self.parallax_x = SpringState::default();
                self.parallax_y = SpringState::default();
                self.parallax_since = std::time::Instant::now();
                Point::default()
            }
        };
        let drag = match (lines.is_some(), animations) {
            (true, true) => self.lagged(&scroll, presentation, verse, nudges),
            _ => Drag::default(),
        };
        let row_width = scroll.bounds().size.width - sheet_padding * 2.;
        // Both voices and wrapped phrases share the same inset from either panel edge.
        let wrap_width = (row_width - verse_pad * 2.).max(Pixels::ZERO);
        let wrap_font = window.text_style().font();
        let rewrapped = self.lyrics_wrap_width != Some(wrap_width)
            || self.lyrics_wrap_size != Some(wrap_size)
            || self.lyrics_wrap_font != Some(wrap_font.clone());
        if rewrapped {
            self.lyrics_wrap_width = Some(wrap_width);
            self.lyrics_wrap_size = Some(wrap_size);
            self.lyrics_wrap_font = Some(wrap_font.clone());
            self.forget_measurements();
            self.reflowed = true;
            // The hold keeps the followed line where it stood while the rows take their new
            // heights, so the sheet only aims again, for when the end of the sheet moved it.
            if self.pinned {
                self.aiming = true;
            }
            window.request_animation_frame();
        }

        let layout = SheetLayout {
            viewport: window.viewport_size(),
            width: scroll.bounds().size.width,
            verse,
            lane: lane_size,
            scripts: romanization_scripts,
            rem: window.rem_size(),
            scale: window.scale_factor(),
            font: font_key(&wrap_font.family),
        };
        let laid = self.laid.replace(false);
        let measured = laid && self.sheet_layout == Some(layout);
        self.unlaid &= !laid;
        let unlaid = self.unlaid;
        if unlaid {
            window.request_animation_frame();
        }
        self.sheet_layout = Some(layout);
        std::mem::swap(&mut self.settled, &mut self.was_settled);
        self.settled.clear();

        let mut drifting = false;
        let slots = std::mem::take(&mut self.row_slots);
        let rows = LaidRows::new(&scroll, &slots);
        let mut placed = Placed::new(phrase_gap, window);
        match (&lines, &state) {
            (Some(lines), _) => {
                let active_line = sung_line(lines, position);
                if singing
                    && karaoke_effects
                    && lines.iter().enumerate().any(|(index, line)| {
                        line.worded()
                            && primary_karaoke_visible(line, Some(index) == active_line, position)
                    })
                {
                    self.keep_moving(window, cx);
                }
                match std::mem::take(&mut self.adopting) || !animations {
                    true => self.leads.settle(active_line),
                    false => self.leads.follow(active_line),
                }
                let instrumental_line = active_instrumental(lines, position);
                let break_end = instrumental_line.map(|line| lines[line].start);
                let same_break = |end: std::time::Duration| {
                    break_end.is_some_and(|now| now.abs_diff(end) <= BREAK_SAME)
                };
                // A break that stops playing takes its room with it and moves the lines after it,
                // so a line aimed at while it still stood, as a click is before its seek lands,
                // is aimed at again.
                if self.pinned && self.break_seen.is_some_and(|(end, _)| !same_break(end)) {
                    self.aiming = true;
                    window.request_animation_frame();
                }
                // A break the song leaves before its end, as a seek away from it does, sees its
                // dots out rather than dropping them.
                if let Some(stand) = self.break_stand.take()
                    && animations
                    && instrumental_line != Some(stand.line)
                    && stand.left_early(position, singing)
                    && !stand.cut(std::time::Duration::ZERO).over()
                {
                    self.break_cuts.push((stand, std::time::Instant::now()));
                }
                // one come back to plays on instead of leaving
                self.break_cuts
                    .retain(|(stand, _)| instrumental_line != Some(stand.line));
                // with motion turned down the dots of a break left early are simply gone
                if !animations {
                    self.break_cuts.clear();
                    self.rooms.clear();
                }
                self.closing.clear();
                self.break_seen = match (break_end, self.break_seen) {
                    (Some(now), Some((end, at))) if same_break(end) => Some((now, at)),
                    (Some(now), _) => Some((now, std::time::Instant::now())),
                    (None, _) => None,
                };
                let hazing = effects()
                    && self.pinned
                    && (blur_lyrics || fade_lyrics || distance_scale_lyrics);
                let breathing = breathing_lyrics && singing && animations;
                if breathing && active_line.is_some() {
                    window.request_animation_frame();
                }
                let blur = verse * BLUR * lyrics_blur_amount;
                let dragged = scrub.is_some_and(|scrub| scrub.dragged);
                let clear = self.clear.follow(
                    f32::from(dragged),
                    Springs::RESPONSIVE,
                    CLEAR_REST,
                    window,
                    cx,
                );
                let sharpen = self.sharpen_progress(window);
                // with motion turned down a press is simply on or off
                let sink = match animations {
                    true => self.sink_progress(window),
                    false => 1.,
                };
                // rows are kept and hazed down to the sheet's own foot, under a translucent bar too,
                // while the sung line is pinned within the part above it
                let full = scroll.bounds().size.height;
                let view = self.shown(scroll.bounds(), window, cx);
                let pin_lift = self.lyric_line_height(window, cx) * PIN_LIFT_LINES;
                if hazing && scroll.bounds_for_item(0).is_none() {
                    window.request_animation_frame();
                }
                let resolve = match animations && !self.rewritten.is_empty() {
                    true => ramp(self.resolved, window),
                    false => 1.,
                };
                if resolve >= 1. {
                    self.rewritten.clear();
                }
                // the line being sung never turns; every other line turns away from it by how
                // many rows it sits away over the room above or below the pinned line

                for (index, line) in lines.iter().enumerate() {
                    let gap = instrumental_gap_before(lines, index);
                    let instrumental_start = line.start.saturating_sub(gap);

                    let verse_touch = self.touch(Warm::Verse(index), sharpen, sink);
                    let notes_touch = self.touch(Warm::Break(index), sharpen, sink);
                    // whatever the pointer rests on comes back into focus
                    let clearing = |touch: Touch, depth: f32| match (touch.waking, touch.settling) {
                        (true, _) => 0.,
                        (false, true) => depth * sharpen,
                        (false, false) => depth,
                    };
                    let haze = |depth: f32| clearing(verse_touch, depth);
                    if gap >= INSTRUMENTAL_BREAK {
                        let notes_row = placed.row();
                        self.settled.push(false);
                        let seen = self
                            .break_seen
                            .filter(|_| instrumental_line == Some(index))
                            .map(|(_, at)| at.elapsed());
                        let span = instrumental_start..line.start;
                        let interlude = match seen {
                            Some(seen) => {
                                let shown = seen.min(position.saturating_sub(instrumental_start));
                                self.break_stand = Some(Stand {
                                    line: index,
                                    span: span.clone(),
                                    position,
                                    shown,
                                    drawn: std::time::Instant::now(),
                                });
                                // the dots fill with the song as a sung word does, at its pace
                                if singing {
                                    self.keep_moving(window, cx);
                                } else if animations && seen < Interlude::ENTRANCE {
                                    window.request_animation_frame();
                                }
                                Some(Interlude {
                                    span,
                                    position,
                                    shown,
                                    moving: animations,
                                    cut: None,
                                })
                            }
                            None => {
                                let cut = (self.break_cuts.iter())
                                    .find(|(stand, _)| stand.line == index)
                                    .map(|(stand, at)| stand.cut(at.elapsed()));
                                // its room may still have to close once its dots are gone
                                let shut = !self.rooms.contains_key(&index);
                                if cut.as_ref().is_some_and(|cut| cut.over() && shut) {
                                    self.break_cuts.retain(|(stand, _)| stand.line != index);
                                    None
                                } else {
                                    if cut.is_some() {
                                        window.request_animation_frame();
                                    }
                                    cut
                                }
                            }
                        };
                        match interlude {
                            // A break takes no room until it plays, so the sheet reads as the
                            // lyrics alone.
                            None => {
                                self.drifts.remove(&notes_row);
                                self.rooms.remove(&index);
                                // the row is gone, so it never hears the pointer leave
                                if self.over == Some(Warm::Break(index)) {
                                    self.over = None;
                                }
                                if self.hovered == Some(Warm::Break(index)) {
                                    self.hovered = None;
                                }
                                // The empty row keeps every line after it on its row number,
                                // and gives back the gap the column leaves before it.
                                placed.push(
                                    div().flex_none().w_full().h(px(0.)).mb(-phrase_gap),
                                );
                            }
                            Some(interlude) => {
                                let open = self.room(index, &interlude, scrubbing, window, cx);
                                let notes_along = rows.along(notes_row, view, drag.downward);
                                let notes_drift = self.dragged(notes_row, notes_along, drag);
                                drifting |= notes_drift.is_some();
                                let notes_translation =
                                    presentation + notes_drift.unwrap_or_default();
                                // What the row and the gap under it take from the sheet.
                                let whole = line_height
                                    + snapped(verse * VERSE_PADDING, window) * 2.
                                    + phrase_gap;
                                if interlude.cut.is_some() {
                                    self.closing.push((notes_row, whole * open));
                                }
                                let room = (whole - phrase_gap) * open;
                                let shut = phrase_gap * (1. - open);
                                // Like a verse, the hover tint sits on the dots so it ends where
                                // they do.
                                let glyphs = interlude
                                    .dots(verse, room, sung.mirrored, sung.glow, window, &theme)
                                    .px(verse_pad)
                                    .smooth(theme.radius)
                                    .when(notes_touch.warmth > 0., |this| {
                                        this.bg(theme.table_hover.opacity(notes_touch.warmth))
                                    });
                                let notes = div()
                                    .id(("instrumental", index))
                                    .role(Role::Button)
                                    .aria_label(t!("lyrics-instrumental-break"))
                                    .aria_selected(interlude.cut.is_none())
                                    .when(sung.mirrored, |this| this.justify_end())
                                    .w_full()
                                    .flex()
                                    .cursor_pointer()
                                    .child(glyphs)
                                    .when(notes_touch.depth > 0., |this| {
                                        this.layer_scale(1. - (1. - PRESSED) * notes_touch.depth)
                                    })
                                    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                                        this.set_hovered(Warm::Break(index), *over, cx)
                                    }))
                                    .on_mouse_down(
                                        gpui::MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.press_verse(Warm::Break(index), true, cx)
                                        }),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.seek_verse(notes_row, instrumental_start, cx);
                                    }))
                                    .when(notes_touch.waking, |this| {
                                        this.child(Self::unlit(Warm::Break(index), cx))
                                    });
                                // The gap below the row closes with it, here on the scroller's own
                                // child where the column lays it out.
                                placed.push(
                                    div()
                                        .flex_none()
                                        .w_full()
                                        .mb(-shut)
                                        .child(adrift(notes, notes_translation, false)),
                                );
                            }
                        }
                    }

                    let row = placed.row();
                    let along = rows.along(row, view, drag.downward);
                    let drift = self.dragged(row, along, drag);
                    drifting |= drift.is_some();
                    let translation = presentation + drift.unwrap_or_default();
                    let active = Some(index) == active_line;
                    let lead = self.leads.of(index, window);
                    let (growing, shrinking) = (lead.moving && active, lead.moving && !active);
                    let karaoke = karaoke_effects
                        && line.worded()
                        && primary_karaoke_visible(line, active, position);
                    let primary_karaoke = karaoke && line.words.is_some();
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        self.lyrics_wraps.entry(index)
                    {
                        let parts = lyrics_parts(&line.text, line.words.as_deref());
                        if let Some(wrapped) =
                            lyrics_wrap_rows(&parts, wrap_size, wrap_width, window)
                        {
                            slot.insert(wrapped);
                        }
                    }
                    // A settled row far off screen is only a spacer of the height it had last frame,
                    // which is the height it would have now.
                    let settled =
                        !active && !lead.moving && !karaoke && !self.handled(Warm::Verse(index));
                    let spared = (measured && settled && self.was_settled.get(row) == Some(&true))
                        .then(|| rows.place(row, view, translation, px(0.)))
                        .flatten()
                        .filter(|place| {
                            place.top + place.height < -full * SPARE_MARGIN
                                || place.top > full * (1. + SPARE_MARGIN)
                        });
                    if let Some(place) = spared {
                        placed.spare(place.height);
                        self.settled.push(settled);
                        continue;
                    }
                    self.settled.push(settled);
                    let line_has_ended = active_line.is_some_and(|active| index < active)
                        || line_has_passed(line, position);
                    let worded = karaoke_effects && line.worded() && line.words.is_some();
                    let shade = |singing: bool| match (singing, line_has_ended) {
                        (true, _) if worded => quiet(&theme),
                        (true, _) => theme.foreground,
                        (false, true) => quiet(&theme).opacity(PAST),
                        (false, false) => quiet(&theme).opacity(AHEAD),
                    };
                    let tint = shade(Some(index) == active_line);

                    let active_size = active_verse_size(verse);
                    // A verse growing into the lead or shrinking out of it is drawn as text at
                    // each size in between rather than scaled as a layer, which would soften it
                    // and then snap sharp once the layer is gone. Both ways land on the exact
                    // size the verse rests at.
                    let size = match lead.moving {
                        true => verse + stepped_size((active_size - verse) * lead.share),
                        false if active => active_size,
                        false => verse,
                    };
                    // A risen letter keeps its height until the verse is left behind or its last word has rung out,
                    // whichever comes later, and then settles with the line.
                    let rung_out = own_sung_end(line).map_or(1., |end| {
                        progress_between(end, end + Motion::Control.span(), position)
                    });
                    let leaving = match shrinking {
                        true => lead.share,
                        false => 0.,
                    };
                    let settle = match active {
                        true => 1.,
                        false => (1. - ease_out_cubic(rung_out)).max(leaving),
                    };
                    let sung_through = own_sung_end(line).is_some_and(|end| position >= end);
                    let rise = match animations && worded && (primary_karaoke || sung_through) {
                        true => letter_rise(verse, window.scale_factor()) * settle,
                        false => px(0.),
                    };
                    let paint = match lead.moving {
                        true => mix(shade(false), shade(true), lead.share),
                        false => tint,
                    };
                    let sung = Sung {
                        karaoke_tint: karaoke_tint(accent, line, active, position),
                        rise,
                        swell: animations && worded,
                        off_grid: animations && worded,
                        fit: size / active_size,
                        size,
                        verse,
                        rise_steps: (rise.as_f32() * window.scale_factor() / RISE_STEP)
                            .ceil()
                            .max(1.),
                        ..sung
                    };
                    let lanes =
                        (!line.secondary.is_empty() && (active || shrinking)).then_some(lead.lanes);
                    if shrinking
                        && let (Some(lanes), Some(room)) = (lanes, self.lane_rooms.get(&index))
                    {
                        self.closing.push((row, *room * lanes));
                    }

                    let softness = match (hazing && Some(index) != active_line, unlaid) {
                        (true, true) => haze(1. - clear),
                        (true, false) => {
                            haze(rows.softness(row, view, blur, translation, pin_lift) * (1. - clear))
                        }
                        (false, _) => 0.,
                    };
                    let row_blur =
                        match (blur_lyrics, background_line_singing(line, active, position)) {
                            (true, true) => BACKGROUND_SINGING_BLUR * lyrics_blur_amount,
                            (true, false) => blur,
                            (false, _) => Pixels::ZERO,
                        };
                    let swell = match active || shrinking {
                        true => lead.share,
                        false => 0.,
                    };
                    let breath = match breathing && swell > 0. {
                        true => 1. + BREATH_MAX_OFFSET * self.breath_energy * swell,
                        false => 1.,
                    };
                    let traded = index
                        .checked_sub(1)
                        .is_some_and(|previous| lines[previous].voice != line.voice);
                    // A line a better sheet rewrote fades in out of a blur, which clears as it does.
                    let shown = match self.rewritten.contains(&index) {
                        true => resolve,
                        false => 1.,
                    };
                    // A row drawn with the song moving through it follows the position; a
                    // settled one is drawn from its look alone.
                    let live = (primary_karaoke || lanes.is_some()).then_some(position);
                    let look = super::rows::RowLook {
                        index,
                        row,
                        take,
                        active,
                        growing,
                        shrinking,
                        line_has_ended,
                        primary_karaoke,
                        size,
                        tint,
                        paint,
                        sung,
                        touch: verse_touch,
                        traded,
                        lanes,
                        softness,
                        row_blur,
                        shown,
                        position: live,
                        breath,
                        verse,
                        lane_size,
                        line_height,
                        wrap_size,
                        wrap_width,
                        verse_pad,
                        phrase_gap,
                        scripts: romanization_scripts,
                    };
                    // A settled row that stood still last frame replays what it drew then, at
                    // the height it was laid out at.
                    let still = settled
                        && measured
                        && translation == px(0.)
                        && !traded
                        && self.was_settled.get(row) == Some(&true)
                        && look.position.is_none()
                        && verse_touch == Touch::default();
                    let height = still
                        .then(|| rows.row(row))
                        .flatten()
                        .map(|bounds| bounds.size.height);
                    let replayed = height
                        .and_then(|height| self.row_views.place(&look, height, me.downgrade(), cx));
                    let line_view = match replayed {
                        Some(element) => element,
                        None => adrift(self.verse_line(&look, window, cx), translation, traded)
                            .into_any_element(),
                    };
                    placed.push(line_view);
                }
            }
            (None, LyricsState::Ready) => {
                match self.lyrics.read(cx).current().map(|hit| &hit.lyrics) {
                    Some(music::Lyrics::Plain { text, romanized }) => {
                        let romanized = selected_romanization(romanized, romanization_scripts);
                        let romanized_lines = romanized
                            .as_deref()
                            .map_or_else(Vec::new, |text| text.lines().collect::<Vec<_>>());
                        let plain_size = (lane_size * PLAIN_LYRICS_GROWTH).round();
                        // gpui wraps text by assuming each glyph sits right of the one before it,
                        // which right-to-left text breaks, so such lyrics are wrapped here
                        let rows = has_right_to_left(text).then(|| {
                            text.lines()
                                .map(|line| {
                                    lyrics_wrap_rows(
                                        &lyrics_parts(line, None),
                                        plain_size,
                                        wrap_width,
                                        window,
                                    )
                                    .filter(|plan| !plan.text.is_empty())
                                    .map_or_else(
                                        || vec![SharedString::from(line.to_owned())],
                                        |plan| plan.text,
                                    )
                                })
                                .collect::<Vec<_>>()
                        });
                        placed.push(
                            div()
                                .id("plain-lyrics")
                                .role(Role::Paragraph)
                                .aria_label(SharedString::from(text.clone()))
                                .w_full()
                                .px(verse_pad)
                                .flex()
                                .flex_col()
                                .gap_1()
                                .text_size(plain_size)
                                .font_weight(FontWeight::NORMAL)
                                .text_color(theme.foreground)
                                .when(sung.mirrored, |this| this.text_right())
                                .map(|this| match (&rows, romanized.is_some()) {
                                    (None, false) => this.child(SharedString::from(text.clone())),
                                    _ => this.children(text.lines().enumerate().map(
                                        |(index, line)| {
                                            let spoken = match &rows {
                                                Some(rows) => fixed_lyrics_lane(
                                                    &rows[index],
                                                    Voice::Lead,
                                                    &sung,
                                                ),
                                                None => {
                                                    div().child(SharedString::from(line.to_owned()))
                                                }
                                            };
                                            div().flex().flex_col().child(spoken).when_some(
                                                romanized_lines
                                                    .get(index)
                                                    .filter(|line| !line.is_empty()),
                                                |this, line| {
                                                    this.child(
                                                        romanized_lyrics_lane(
                                                            (*line).to_owned(),
                                                            lane_size,
                                                            &theme,
                                                        )
                                                        .font_weight(FontWeight::NORMAL),
                                                    )
                                                },
                                            )
                                        },
                                    )),
                                })
                                .into_any_element(),
                        )
                    }
                    _ => placed.push(wordless("lyrics-missing", "icons/mic-off.svg")),
                }
            }
            (None, LyricsState::Idle) => placed.push(empty("lyrics-idle", cx)),
            (None, LyricsState::Loading) => placed.push(empty("lyrics-loading", cx)),
            (None, LyricsState::Instrumental) => {
                placed.push(wordless("lyrics-instrumental", "icons/guitar.svg"))
            }
            (None, LyricsState::Missing) => {
                placed.push(wordless("lyrics-missing", "icons/mic-off.svg"))
            }
            (None, LyricsState::Failed(reason)) => {
                match Network::lost(cx) || music::trouble::offline(reason) {
                    true => placed.push(wordless("trouble-offline", "icons/wifi-off.svg")),
                    false => placed.push(empty("lyrics-failed", cx)),
                }
            }
        }
        self.word_views.finish();
        self.row_views.finish();

        if state == LyricsState::Ready
            && shown
            && let Some((from, by)) = self.credit.as_ref().map(|credit| credit.lines.clone())
        {
            let credit = placed.row();
            let along = rows.along(credit, scroll.bounds(), drag.downward);
            let drift = self.dragged(credit, along, drag);
            drifting |= drift.is_some();
            let translation = match lines.is_some() {
                true => presentation + drift.unwrap_or_default(),
                false => px(0.),
            };
            let note = div()
                .w_full()
                .px(verse_pad)
                .pt_2()
                .flex()
                .flex_col()
                .text_size(theme.text(Text::Small))
                .text_color(quiet(&theme))
                .child(ui::spoken("lyrics-credit-source", from))
                .children(by.map(|by| ui::spoken("lyrics-credit-writers", by)));
            placed.push(adrift(note, translation, false));
        }
        if drifting {
            window.request_animation_frame();
        }
        let body = placed.finish();
        self.row_slots = body.slots;

        let (over, under) = match &lines {
            Some(lines) => self.verse_slack(lyric_row_count(lines), window, cx),
            None => (px(REST), px(REST)),
        };
        // A sheet following the sung line holds that line in place when it reflows, in the same
        // frame, and a sheet the listener scrolled holds its top.
        let kept = self.followed.filter(|_| self.pinned && lines.is_some());
        let hold = !self.pinned || kept.is_some();

        let sheet = Scroller::new("lyrics", &self.verse_bar)
            .font(font)
            .hold_while(hold)
            .keep(kept)
            .keys(body.keys)
            .reflowed(rewrapped)
            .bottom_inset(self.bottom(cx))
            .bar_bottom(self.bar_clearance)
            .when(lines.is_some(), Scroller::manual_presentation)
            .when(lines.is_some(), |this| {
                this.capture_any_mouse_up(cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    if event.button == gpui::MouseButton::Left {
                        this.release_verse(cx);
                    }
                }))
                .on_mouse_up_out(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.release_verse(cx)),
                )
            })
            .flex()
            .flex_col()
            .items_center()
            .when(shown, |this| this.items_start())
            .gap(phrase_gap)
            .flex_1()
            .min_h_0()
            .px(sheet_padding)
            .pt(over)
            .pb(under)
            .when(effects() && edge_feather_lyrics, |this| {
                let fade = verse * VERSE_FADE;
                this.fade_edges(fade, fade)
            })
            .children(body.children);
        let sheet = sheet.when(parallax_lyrics && animations, |this| {
            this.layer_translate(parallax).layer_scale(1.01)
        });

        sheet.into_any_element()
    }

    /// How far open the room of `interlude` before line `index` stands, from 0 to 1. With the song
    /// it is as the dots have it. A held seek bar jumps about in the break, so there the room
    /// follows on a spring, and goes on so until it has caught up with the song.
    fn room(
        &mut self,
        index: usize,
        interlude: &Interlude,
        scrubbing: bool,
        window: &Window,
        cx: &App,
    ) -> f32 {
        let open = interlude.open();
        if !interlude.moving || (!scrubbing && !self.rooms.contains_key(&index)) {
            return open;
        }
        // one the seek bar has just come to opens from nothing, and one the song had open stays
        let shown = match interlude.shown > ROOM_SEEN {
            true => open,
            false => 0.,
        };
        let room = self.rooms.entry(index).or_insert_with(|| Sprung::at(shown));
        let goal = match open {
            open if open <= ROOM_REST => -ROOM_PAST,
            open if open >= 1. - ROOM_REST => 1. + ROOM_PAST,
            open => open,
        };
        let at = room.follow(goal, DOTS_OPENING, ROOM_REST, window, cx);
        let shut = interlude.cut.is_some() && at <= 0.;
        if shut || (!scrubbing && room.resting()) {
            self.rooms.remove(&index);
        }
        at.clamp(0., 1.)
    }

    /// Draws the synced line `look` describes the way the sheet draws it among its rows. The
    /// cached row views render through here, and the sheet builds a row inline through it on
    /// the frames the row's look changes.
    pub(super) fn verse_line(
        &mut self,
        look: &super::rows::RowLook,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = *cx.theme();
        let index = look.index;
        let row = look.row;
        let position = look.position.unwrap_or_default();
        let active = look.active;
        let line_has_ended = look.line_has_ended;
        let romanization_scripts = look.scripts;
        let (verse, lane_size, line_height, wrap_width, verse_pad) =
            (look.verse, look.lane_size, look.line_height, look.wrap_width, look.verse_pad);
        let Some(line) = self
            .sheet_lines
            .as_ref()
            .and_then(|lines| lines.get(index))
            .cloned()
        else {
            return div().id("verse-missing");
        };
        let line_count = self.sheet_lines.as_ref().map_or(0, |lines| lines.len());
        let wrapped = self.lyrics_wraps.get(&index);
        let primary = match (look.primary_karaoke, line.words.as_ref(), wrapped) {
            (true, Some(words), Some(plan)) => {
                let mut views = Words {
                    views: &mut self.word_views,
                    verse: index,
                    cx,
                };
                karaoke_lane(
                    plan,
                    line.start,
                    words,
                    position,
                    line.voice,
                    &look.sung,
                    Some(&mut views),
                )
                .into_any_element()
            }
            (_, _, Some(plan)) => {
                fixed_lyrics_lane(&plan.text, line.voice, &look.sung).into_any_element()
            }
            _ => div()
                .child(SharedString::from(line.text.clone()))
                .into_any_element(),
        };
        let lanes = look.lanes;
        let room = lanes.map(|_| match self.lane_rooms.get(&index) {
            Some(room) => *room,
            None => {
                let room = lanes_room(
                    &line.secondary,
                    romanization_scripts,
                    lane_size,
                    line_height,
                    wrap_width,
                    window,
                );
                self.lane_rooms.insert(index, room);
                room
            }
        });
        // gpui wraps a lane by assuming each glyph sits right of the one before
        // it, which right-to-left text breaks, so such a lane is measured here
        let lane_plans = match lanes.is_some() {
            true => line
                .secondary
                .iter()
                .map(|lane| {
                    has_right_to_left(&lane.text)
                        .then(|| {
                            let parts = lyrics_parts(&lane.text, lane.words.as_deref());
                            lyrics_wrap_rows(&parts, lane_size, wrap_width, window)
                        })
                        .flatten()
                })
                .collect::<Vec<_>>(),
            false => Vec::new(),
        };
        let lanes = lanes.zip(room).map(|(share, room)| {
            let group = div().flex().flex_col().gap_1().children(
                line.secondary.iter().zip(&lane_plans).map(|(lane, plan)| {
                    secondary_lyrics_lane(
                        lane,
                        plan.as_ref(),
                        line_has_ended,
                        position,
                        line.voice,
                        &look.sung,
                    )
                }),
            );
            // the gap over the lanes comes and goes with them
            match share < 1. {
                true => group
                    .overflow_hidden()
                    .opacity(share)
                    .max_h(room * share)
                    .mt(-window.rem_size() * LANE_GAP_REM * (1. - share))
                    .into_any_element(),
                false => group.into_any_element(),
            }
        });
        // The hover tint sits on the content rather than the row, so a one-row verse
        // ends it where the words do. A wrapped verse spans the row instead of
        // ending at its longest row. A turned line carries no bar at all: the
        // highlight would sit square behind text that swings out of it.
        let spans_row = wrapped.is_some_and(|plan| plan.text.len() > 1);
        let content = div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w_0()
            .px(verse_pad)
            .when(spans_row, |this| this.w_full())
            .py(snapped(verse * VERSE_PADDING, window))
            .smooth(theme.radius)
            .when(look.touch.warmth > 0., |this| {
                this.bg(theme.table_hover.opacity(look.touch.warmth))
            })
            .when(hugs_end(line.voice, look.sung.mirrored), |this| {
                this.items_end().text_right()
            })
            .child(primary)
            .when_some(
                selected_romanization(&line.romanized, romanization_scripts),
                |this, text| this.child(romanized_lyrics_lane(text, lane_size, &theme)),
            )
            .children(lanes)
            .when(look.touch.depth > 0., |this| {
                this.layer_scale(1. - (1. - PRESSED) * look.touch.depth)
            });

        let traded = look.traded;
        // the romanization and the backing vocals under a line are read after it
        let lanes_spoken = selected_romanization(&line.romanized, romanization_scripts)
            .into_iter()
            .chain(line.secondary.iter().map(|lane| lane.text.clone()))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let seek = line.start;
        let verse_line = div()
            .id(("verse", index))
            .role(Role::Button)
            .aria_label(SharedString::from(line.text.clone()))
            .when(!lanes_spoken.is_empty(), |this| {
                this.aria_description(SharedString::from(lanes_spoken))
            })
            .when(active, |this| this.aria_selected(true))
            .aria_position_in_set(index + 1)
            .aria_size_of_set(line_count)
            .w_full()
            .flex()
            .when(hugs_end(line.voice, look.sung.mirrored), |this| {
                this.justify_end()
            })
            .when(traded, |this| this.mt(snapped(look.phrase_gap * 0.5, window)))
            .cursor_pointer()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.press_verse(Warm::Verse(index), true, cx)
                }),
            )
            .text_size(verse)
            .line_height(line_height)
            .text_color(look.tint)
            .font_weight(FontWeight::NORMAL)
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                this.set_hovered(Warm::Verse(index), *over, cx)
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.seek_verse(row, seek, cx);
            }))
            .child(content)
            .when(look.touch.waking, |this| {
                this.child(Self::unlit(Warm::Verse(index), cx))
            });

        let softness = look.softness;
        let distance_scale = match (self.settings.read(cx).distance_scale_lyrics(), softness > 0.) {
            (true, true) => 1. - DISTANCE_SCALE_AMOUNT * softness,
            _ => 1.,
        };
        let opacity = match (self.settings.read(cx).fade_lyrics(), softness > 0.) {
            (true, true) => 1. - VEIL * softness,
            _ => 1.,
        } * look.shown;
        let scale = distance_scale * look.breath;
        verse_line
            .when(opacity < 1., |this| this.opacity(opacity))
            .when(scale != 1., |this| this.layer_scale(scale))
            .map(|this| {
                match stepped(look.row_blur * softness + verse * RESOLVE_BLUR * (1. - look.shown)) {
                    soft if soft > HAZE_LEAST => this.blur(soft),
                    _ => this,
                }
            })
    }

    /// An empty element over a highlighted row that clears the highlight when the pointer is not
    /// over the row. A row whose element was created again, as when fullscreen reopens or a sung
    /// row leaves its own view, has no hover state of its own and never reports the pointer leaving.
    fn unlit(spot: Warm, cx: &mut Context<Self>) -> impl IntoElement {
        let sheet = cx.entity().downgrade();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |_, hitbox, window, cx| {
                if hitbox.is_hovered(window) {
                    return;
                }
                window.defer(cx, move |_, cx| {
                    sheet
                        .update(cx, |sheet, cx| sheet.set_hovered(spot, false, cx))
                        .ok();
                });
            },
        )
        .absolute()
        .inset_0()
    }

    /// An empty element that marks the sheet as laid out once the frame it renders in has been.
    pub(super) fn witness(&self) -> impl IntoElement {
        let laid = self.laid.clone();
        canvas(move |_, _, _| laid.set(true), |_, _, _, _| {})
            .absolute()
            .size_0()
    }

    pub(super) fn verse_slack(&self, count: usize, window: &Window, cx: &App) -> (Pixels, Pixels) {
        let scroll = self.verse_bar.read(cx).scroll().clone();
        let view = self.shown(scroll.bounds(), window, cx).size.height;
        if view <= px(0.) {
            window.request_animation_frame();
            return (px(REST), px(REST));
        }
        let rows = LaidRows::new(&scroll, &self.row_slots);
        let tail = count
            .checked_sub(1)
            .and_then(|last| rows.row(last))
            .map_or(px(0.), |item| item.size.height);
        let lift = self.lyric_line_height(window, cx) * PIN_LIFT_LINES;
        let pin = (view * PIN - lift).max(px(REST));

        (
            snapped(pin, window),
            snapped((view - pin - tail).max(px(REST)), window),
        )
    }

    pub(super) fn lyric_line_height(&self, window: &Window, cx: &App) -> Pixels {
        let theme = *cx.theme();
        let frame_scale = match self.titled {
            true => 1.,
            false => lyrics_frame_scale(window.viewport_size()),
        };
        let scale = match self.titled {
            true => self.settings.read(cx).panel_lyrics_scale(),
            false => self.settings.read(cx).fullscreen_lyrics_scale(),
        } * frame_scale;
        let (verse, _) = verse_sizes(self.titled, scale, &theme);
        active_verse_size(verse) * ui::LEADING
    }

    pub(super) fn anchor_verse(&mut self) {
        self.pinned = true;
        self.aiming = false;
        self.rested = None;
        self.followed = None;
        self.nudged = None;
        self.plain_laid = false;
    }

    /// Scrolls a plain sheet along with the song, so its end comes into view `PLAIN_TAIL` before
    /// the song ends. A held seek bar takes it along however far that goes. A reader who scrolls
    /// it stops it where they left it until the follow button brings it back.
    pub(super) fn scroll_plain(
        &mut self,
        place: state::Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (_, total) = self.playback.read(cx).shown_time(cx);
        let (nudges, gliding, scroll, presentation) = {
            let bar = self.verse_bar.read(cx);
            (
                bar.nudges(),
                bar.gliding(),
                bar.scroll().clone(),
                bar.presentation().y,
            )
        };
        let at = -(scroll.offset().y + presentation);
        let stirred = std::mem::replace(&mut self.nudges, nudges) != nudges;
        if stirred {
            self.pinned = false;
        }
        if !self.pinned {
            return;
        }
        // A new sheet is laid out only after this frame, so its reach is read again on the next.
        if !std::mem::replace(&mut self.plain_laid, true) {
            window.request_animation_frame();
        }
        let reach = scroll.max_offset().y;
        if reach <= Pixels::ZERO || total.is_zero() {
            return;
        }
        let span = total.saturating_sub(PLAIN_TAIL);
        let along = match span.is_zero() {
            true => 1.,
            false => (place.at.as_secs_f32() / span.as_secs_f32()).min(1.),
        };
        if place.flows && along < 1. {
            self.keep_moving(window, cx);
        }
        let goal = (reach * along).clamp(Pixels::ZERO, reach);
        let gap = f32::from(goal - at).abs();
        // The glide after a held seek bar carries on once that lets go, back to the song too.
        self.chasing = place.scrub.is_some() || (self.chasing && gliding);
        // A glide under way keeps chasing the moving goal rather than being cut short by a step.
        let glide = (gliding || gap > PLAIN_STEP)
            && (self.chasing || px(gap) < scroll.bounds().size.height)
            && !cx.reduce_motion();
        self.verse_bar.update(cx, |bar, _| match glide {
            true => bar.aim(-goal, window),
            false if gap > 0. => bar.place_fine(-goal, window),
            false => {}
        });
    }

    /// Seeks to a verse and holds the panel on the row it was asked for. The
    /// clock takes a moment to report the new position, and until it does the
    /// verse being sung is still the old one, which is where the panel would
    /// otherwise fly off to.
    pub(super) fn seek_verse(&mut self, row: usize, position: std::time::Duration, cx: &mut Context<Self>) {
        self.pinning = Some(row);
        self.seek_lyrics(position, cx);
    }

    pub(super) fn seek_lyrics(&mut self, position: std::time::Duration, cx: &mut Context<Self>) {
        self.anchor_verse();
        self.playback
            .update(cx, |playback, cx| playback.seek(position, cx));
        cx.notify();
    }

    /// Keeps the row `sung` at its place in the view. With the song the sheet sets out once for
    /// each row. While the seek bar is held (`scrubbing`) it aims again on every frame, since the
    /// next row may come before the last one was reached.
    pub(super) fn pin_verse(
        &mut self,
        sung: Option<usize>,
        scrubbing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scroll = self.verse_bar.read(cx).scroll().clone();
        let resting = scroll.offset().y;
        let nudges = self.verse_bar.read(cx).nudges();
        // A sheet that was off screen while the song went on, behind the fullscreen player or
        // a closed sidebar, comes back to a verse far from the one it left. It is put there
        // rather than scrolled across everything in between.
        let away = self.drawn.elapsed() >= AWAY;
        self.drawn = std::time::Instant::now();
        let far =
            matches!((self.followed, sung), (Some(left), Some(now)) if left.abs_diff(now) > 1);
        // a paused sheet stands undrawn in full view, and a seek bar has it glide from there
        if away && far && !scrubbing {
            self.flying = false;
            self.drifts.clear();
            self.placing = true;
        }
        if self.nudges != nudges {
            self.nudges = nudges;
            self.pinned = false;
            self.flying = false;
            self.put = None;
            self.drifts.clear();
            self.nudged = Some(std::time::Instant::now());
        }
        if !self.pinned {
            self.followed = sung;
            // Keep the reader in charge for as long as they keep moving: the timer counts from the
            // last scroll, not from the first one.
            if self.rested != Some(resting) {
                self.rested = Some(resting);
                self.nudged = Some(std::time::Instant::now());
            }
            if self.nudged.is_some_and(|at| at.elapsed() >= SETTLE) {
                self.anchor_verse();
            } else {
                return;
            }
        }
        if sung.is_none() {
            return;
        }
        // The rows a verse sits among change on the very frame it starts being sung, and their
        // bounds only settle once that frame has been laid out. Aim on the next one.
        let turned = self.followed != sung;
        if turned {
            self.followed = sung;
            self.aiming = true;
            self.chasing = scrubbing;
            window.request_animation_frame();
            // a sheet that jumps would show a frame of the wrong place, and one that glides would not
            if !scrubbing || cx.reduce_motion() {
                return;
            }
        }
        let item = {
            let rows = LaidRows::new(&scroll, &self.row_slots);
            sung.and_then(|index| Some((index, rows.row(index)?)))
        };
        let Some((row, item)) = item else {
            return;
        };
        let view = self.shown(scroll.bounds(), window, cx);
        // Rows that give up room move the ones after them, so the verse is aimed at where it
        // stands once they have.
        let room = |rows: &mut dyn Iterator<Item = &(usize, Pixels)>| {
            rows.fold(px(0.), |sum, (_, room)| sum + *room)
        };
        let closing = room(&mut self.closing.iter());
        let above = room(&mut self.closing.iter().filter(|(at, _)| *at < row));
        // Preserve the fractional target. Spring scrolls are presented by the compositor, so the
        // text never has to walk the raster grid while the layer is settling.
        let goal = anchored_lyrics_offset(
            view.origin.y,
            item.origin.y - above,
            view.size.height,
            (scroll.max_offset().y - closing).max(px(0.)),
            self.lyric_line_height(window, cx) * PIN_LIFT_LINES,
        );
        if !self.aiming {
            // The verse was put before its rows had their final sizes, so the place it belongs
            // has moved under it. Put it again, without dragging the rows along.
            let moved = self
                .put
                .is_some_and(|(put, at)| put == row && f32::from(goal - at).abs() > PUT_REST);
            if moved {
                self.flying = false;
                self.put = Some((row, goal));
                self.verse_bar.update(cx, |bar, _| bar.place(goal));
            }
            return;
        }
        // Rows on the way are still changing height, or change it on this very frame, so the verse
        // is aimed at once more until they stand.
        self.aiming =
            !self.closing.is_empty() || (self.chasing && (turned || !self.rooms.is_empty()));
        if self.aiming {
            window.request_animation_frame();
        }
        match std::mem::take(&mut self.placing) || cx.reduce_motion() {
            true => {
                // A put is a jump rather than a glide, so it does not feed the row lag springs.
                self.flying = false;
                self.put = Some((row, goal));
                self.verse_bar.update(cx, |bar, _| bar.place(goal));
            }
            false => {
                self.flown(goal, scroll.offset().y);
                self.put = None;
                self.verse_bar.update(cx, |bar, _| bar.aim(goal, window));
            }
        }
    }

    pub(super) fn pin(&mut self, sections: &Sections, window: &Window, cx: &Context<Self>) {
        let Some(index) = sections.current_index() else {
            self.anchor = false;
            return;
        };

        let handle = self.scroll.0.borrow().base_handle.clone();
        if handle.bounds().size.height <= px(0.) {
            window.request_animation_frame();
            return;
        }

        let goal = Self::pinned_offset(index, window, cx);
        handle.set_offset(gpui::point(handle.offset().x, -goal));
        self.queue_pin = Some(Pinned {
            goal,
            rows: sections.len(),
            rested: None,
            nudges: self.scrollbar.read(cx).nudges(),
        });
        self.anchor = false;
    }

    /// Applies the last pin again when rows arrive under it, as when the upcoming songs load
    /// after the restored one and gpui clamped the pin short. It lets go once the pin lands or
    /// the queue is scrolled away from where it rested.
    pub(super) fn settle_pin(&mut self, sections: &Sections, cx: &App) {
        let Some(pinned) = self.queue_pin else {
            return;
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        let at = -handle.offset().y;
        let moved = self.scrollbar.read(cx).nudges() != pinned.nudges
            || pinned
                .rested
                .is_some_and(|rested| (at - rested).abs() > px(0.5));
        if at >= pinned.goal - px(0.5) || moved {
            self.queue_pin = None;
            return;
        }
        self.queue_pin = Some(match sections.len() == pinned.rows {
            true => Pinned {
                rested: Some(at),
                ..pinned
            },
            false => {
                handle.set_offset(gpui::point(handle.offset().x, -pinned.goal));
                Pinned {
                    rows: sections.len(),
                    rested: None,
                    ..pinned
                }
            }
        });
    }

    /// How far `pin` scrolls the queue so the previous song is the only history row left above
    /// the now-playing heading. A queue without history stays at the top. gpui clamps the
    /// offset when it lays the list out, so a queue too short to scroll stays where it fits.
    pub(super) fn pinned_offset(index: usize, window: &Window, cx: &App) -> Pixels {
        let row = snapped(cx.theme().metrics.list_row, window);
        row * index.saturating_sub(2) as f32
    }

    /// Where the queue rests once `pin` has placed the now-playing row, in scrolled pixels,
    /// clamped the way gpui clamps the list. Zero while nothing is playing, so a recall falls
    /// back to the top, and None before the list has been laid out.
    pub(super) fn resting_offset(&self, sections: &Sections, window: &Window, cx: &App) -> Option<Pixels> {
        let handle = self.scroll.0.borrow().base_handle.clone();
        if handle.bounds().size.height <= px(0.) {
            return None;
        }
        let Some(index) = sections.current_index() else {
            return Some(Pixels::ZERO);
        };
        let goal = Self::pinned_offset(index, window, cx);
        Some(goal.clamp(Pixels::ZERO, handle.max_offset().y))
    }
}

/// Each line of a sheet as it [reads](reading).
fn readings(lines: Option<&[LyricsLine]>) -> Vec<String> {
    (lines.unwrap_or_default().iter())
        .map(|line| reading(&line.text))
        .collect()
}

/// A line as it reads, lowercased, its words kept apart by single spaces and only their letters
/// and digits kept, so two sources that write a line with other capitals or punctuation count as
/// reading it the same, while "a part" and "apart" do not.
fn reading(text: &str) -> String {
    text.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The most pairs of lines compared to find the ones a second sheet rewrote. Each takes eight bytes.
const COMPARED: usize = 1_000_000;

/// The lines of `new` that do not read as a line of `old` standing in the same order, found by
/// the longest run of lines the two share in order. A line rewritten to read as another line of
/// the song, as a repeated chorus line does, still counts as rewritten. Sheets longer than
/// [`COMPARED`] allows count as the same.
fn rewritten(old: &[String], new: &[String]) -> HashSet<usize> {
    if old.len().saturating_mul(new.len()) > COMPARED {
        return HashSet::new();
    }
    // shared[i][j] is how many lines `old[i..]` and `new[j..]` share in order
    let mut shared = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            shared[i][j] = match old[i] == new[j] {
                true => shared[i + 1][j + 1] + 1,
                false => shared[i + 1][j].max(shared[i][j + 1]),
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut changed = HashSet::new();
    while j < new.len() {
        if i < old.len() && old[i] == new[j] {
            i += 1;
            j += 1;
        } else if i < old.len() && shared[i + 1][j] > shared[i][j + 1] {
            i += 1;
        } else {
            changed.insert(j);
            j += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| reading(line)).collect()
    }

    #[test]
    fn reading_keeps_words_apart() {
        assert_eq!(reading("A PART!"), reading("a, part"));
        assert_ne!(
            reading("We are a part of it"),
            reading("We are apart of it")
        );
    }

    #[test]
    fn rewritten_line_reading_as_another_still_fades() {
        let changed = rewritten(
            &sheet(&["misheard", "chorus"]),
            &sheet(&["chorus", "chorus"]),
        );
        assert_eq!(changed, HashSet::from([0]));
        let changed = rewritten(
            &sheet(&["chorus", "misheard"]),
            &sheet(&["chorus", "chorus"]),
        );
        assert_eq!(changed, HashSet::from([1]));
    }

    #[test]
    fn rewritten_follows_inserted_and_dropped_lines() {
        let old = sheet(&["one", "two", "three", "four"]);
        let new = sheet(&["one", "added", "two", "four"]);
        assert_eq!(rewritten(&old, &new), HashSet::from([1]));
    }
}
