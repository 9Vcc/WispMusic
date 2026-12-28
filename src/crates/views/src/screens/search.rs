mod results;
mod walk;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, MouseButton,
    MouseDownEvent, Pixels, Point, Render, ScrollHandle, SharedString, Task, WeakEntity, Window,
    div, px,
};
use i18n::t;
use input::{SEARCH_CONTEXT, SearchQueue};
use music::{Album, Playlist, SavedArtist, Track};
use router::{Destination, navigate};
use state::{
    AlbumHit, AppSettings, ArtistHit, Genres, Hit, Io, Network, Playback, PlaylistHit, Search,
    Wisp,
};
use ui::ActiveTheme as _;
use ui::Input;
use ui::{
    Activate, Button, Card, Cascade, Deselect, Dismiss, Dropdown, Popup, Scrollbar, SelectLeft,
    SelectNext, SelectPrevious, SelectRight, Submit, Text, Unfold, smoothstep,
};

use crate::chrome::{Chrome, head_fade};
use crate::shared::hits::HitCard as _;
use crate::shared::menus::{ItemMenu, album_menu, artist_menu, playlist_menu};
use crate::shared::page::Page;
use crate::shared::shelves::{self, PagedHead};
use crate::shared::tracks::{PlaybackStatus, playback_status};
use crate::shared::trouble;
use walk::{Walk, Way};

/// How far a page scrolls until the shade behind the field is whole.
const SHADED: Pixels = gpui::px(30.);
/// How many placeholder rows stand in while the first suggestions load.
const SUGGESTED_WAITING: usize = 3;

type Play = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone)]
enum HitMenu {
    Song(Box<Track>),
    Album(AlbumHit),
    Playlist(PlaylistHit),
    Artist(ArtistHit),
}

impl HitMenu {
    fn of(hit: &Hit) -> Option<Self> {
        match hit {
            Hit::Song(track) => Some(Self::Song(track.clone())),
            Hit::Album(album) => Some(Self::Album(album.clone())),
            Hit::Playlist(list) => Some(Self::Playlist(list.clone())),
            Hit::Artist(artist) if artist.id.is_some() => Some(Self::Artist(artist.clone())),
            Hit::Artist(_) => None,
        }
    }
}

/// One row of the panel under the search field: an open link, or a suggested keyword while
/// something is typed.
#[derive(Clone)]
enum Offer {
    Link(String),
    Keyword(String),
}

impl Offer {
    /// What tells one row from another when the suggestions fill in under it.
    fn key(&self) -> String {
        match self {
            Offer::Link(query) => format!("link:{query}"),
            Offer::Keyword(keyword) => format!("keyword:{keyword}"),
        }
    }
}

/// The search page. Typing asks `suggestions`, whose best hits show in a panel under the field,
/// and only Enter or the Search button asks `search` for the full results the page lists.
pub(crate) struct SearchView {
    input: Entity<Input>,
    search: Entity<Search>,
    suggestions: Entity<Search>,
    /// The text the field last held, so a change of caret or selection is not taken for typing.
    typed: String,
    /// Whether the panel under the field was put away, by Escape, a press outside or a submit.
    /// A click in the field or typing brings it back.
    dismissed: bool,
    /// The panel row the arrow keys are on.
    pick: Option<usize>,
    /// The `key` of the row `pick` is on, so the pick stays with it as the suggestions reorder.
    picked: Option<String>,
    /// The panel's rows surfacing one after another as the suggestions come in.
    cascade: Cascade,
    /// The panel's box, stretching to fit as rows come and go.
    unfold: Unfold,
    /// [wisp] 关键词联想（与原版一致的下拉内容）与它的加载态。
    keywords: Vec<String>,
    keywords_loading: bool,
    keyword_task: Option<Task<()>>,
    /// The runtime the keyword suggestions are fetched on. They have to run there rather than on
    /// the UI thread this entity lives on: reqwest hands its connection driver to `tokio::spawn`,
    /// which panics when polled outside a tokio runtime.
    io: Io,
    /// Where the arrow keys stand in the results, and the `key` of the hit there, so they stay with
    /// it as more hits land.
    walk: Walk,
    stood: Option<String>,
    /// The query the results on show answer, so a new one starts at the top.
    answered: String,
    genres: Entity<Genres>,
    playback: Entity<Playback>,
    playback_status: PlaybackStatus,
    results: Entity<Scrollbar>,
    browsing: Entity<Scrollbar>,
    track_menu: ItemMenu,
    context_menu: Option<(HitMenu, Point<Pixels>)>,
    focus: FocusHandle,
}

/// Where a result row stands in its list, which screen readers announce, and whether the
/// keyboard cursor is on it.
#[derive(Clone, Copy)]
struct ListSeat {
    index: usize,
    total: usize,
    chosen: bool,
}

impl ListSeat {
    fn new(index: usize, total: usize, chosen: bool) -> Self {
        Self {
            index,
            total,
            chosen,
        }
    }
}

impl SearchView {
    pub(crate) fn new(
        search: Entity<Search>,
        suggestions: Entity<Search>,
        genres: Entity<Genres>,
        playback: Entity<Playback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&genres, |_, _, cx| cx.notify()).detach();
        let input = cx.new(|cx| {
            Input::new("search-placeholder", cx)
                .icon("icons/search.svg")
                .clearable()
        });

        cx.observe(&input, |this, input, cx| {
            let query = input.read(cx).text().to_owned();
            if query == this.typed {
                return;
            }
            this.typed = query.clone();
            this.dismissed = false;
            this.pick = None;
            this.ask_keywords(&query, cx);
            // An emptied field goes back to browsing rather than keeping the last results.
            if query.trim().is_empty() {
                this.search.update(cx, |search, cx| search.ask("", cx));
            }
            cx.notify();
        })
        .detach();
        cx.observe(&suggestions, |this, _, cx| {
            this.keep_pick(cx);
            cx.notify();
        })
        .detach();
        let field = input.read(cx).focus_handle(cx);
        cx.on_focus(&field, window, |this, _, cx| {
            this.pick = None;
            cx.notify();
        })
        .detach();
        cx.on_blur(&field, window, |this, _, cx| {
            // A submenu's search takes the keyboard while it is open and gives it back after.
            if this.context_menu.is_some() {
                return;
            }
            this.dismissed = true;
            cx.notify();
        })
        .detach();

        cx.observe(&search, |this, search, cx| {
            let query = search.read(cx).query();
            match query == this.answered {
                true => this.keep_walk(cx),
                false => {
                    this.answered = query.to_owned();
                    this.track_menu.reset(cx);
                    this.context_menu = None;
                    this.walk.leave();
                    this.results.update(cx, |bar, _| bar.place(Pixels::ZERO));
                }
            }
            cx.notify();
        })
        .detach();
        let chrome = Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();
        let library = Wisp::global(cx).library.clone();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        let current_playback = playback_status(&playback, cx);
        cx.observe(&playback, |this, playback, cx| {
            let current = playback_status(&playback, cx);
            if this.playback_status != current {
                this.playback_status = current;
                cx.notify();
            }
        })
        .detach();

        let asked = input.read(cx).text().to_owned();
        search.update(cx, |search, cx| search.ask(&asked, cx));

        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(me));

        Self {
            input,
            search,
            suggestions,
            keywords: Vec::new(),
            keywords_loading: false,
            keyword_task: None,
            io: Io::global(cx),
            typed: String::new(),
            dismissed: false,
            pick: None,
            picked: None,
            cascade: Cascade::default(),
            unfold: Unfold::default(),
            walk: Walk::default(),
            stood: None,
            answered: String::new(),
            genres,
            playback,
            playback_status: current_playback,
            results: cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(me)),
            browsing: cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(me)),
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            context_menu: None,
            focus: cx.focus_handle(),
        }
    }

    /// Puts the keyboard in the field when the page opens and leaves the panel put away. A click
    /// in the field or typing brings it up.
    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed = true;
        self.pick = None;
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Fills the field with `query` and runs the full search for it, as if it had been typed
    /// and submitted here. The quick search hands its query over this way.
    ///
    /// `typed` is set alongside the field on purpose: the observer on the field compares the two
    /// and returns early when they agree, which is what keeps this text from asking for
    /// suggestions of the word it just filled in, and from reopening the panel.
    pub(crate) fn search_for(&mut self, query: &str, cx: &mut Context<Self>) {
        self.typed = query.to_owned();
        self.dismissed = true;
        self.pick = None;
        self.input
            .update(cx, |input, cx| input.set_text(query.to_owned(), cx));
        self.suggestions
            .update(cx, |suggestions, cx| suggestions.ask(query, cx));
        self.run(query, cx);
    }

    /// Moves the keyboard back to the field without opening the panel, for the arrow keys and
    /// Escape coming back up out of the results.
    fn return_to_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// The rows of the panel: an open link and the suggested keywords while something is typed.
    fn offers(&self, cx: &App) -> Vec<Offer> {
        let mut offers = Vec::new();
        if Wisp::global(cx).links.read(cx).recognizes(&self.typed, cx) {
            offers.push(Offer::Link(self.typed.trim().to_owned()));
        }
        offers.extend(
            self.keywords
                .iter()
                .filter(|keyword| !keyword.trim().is_empty())
                .map(|keyword| Offer::Keyword(keyword.clone())),
        );
        offers
    }

    /// [wisp] 拉取关键词联想（与原版同一个接口）。结果到来时若输入已变则丢弃。
    ///
    /// The fetch runs on the tokio runtime rather than on the UI thread this entity lives on.
    /// That is not an optimisation: reqwest's connection driver is handed to `tokio::spawn`, so
    /// polling the response future on the gpui executor panics with "there is no reactor
    /// running" the moment the request opens a connection.
    fn ask_keywords(&mut self, query: &str, cx: &mut Context<Self>) {
        let query = query.trim();
        if query.is_empty() {
            self.keywords_loading = false;
            self.keyword_task = None;
            self.keywords.clear();
            return;
        }
        let Some(client) = Wisp::global(cx).session.read(cx).browsing_client() else {
            log::debug!("search: keywords skipped, no client connected");
            return;
        };
        log::debug!("search: asking keywords for {query:?}");
        self.keywords_loading = true;
        self.keywords.clear();
        let asked = query.to_owned();
        let fetch = asked.clone();
        let io = self.io.clone();
        let task = cx.spawn(async move |this, cx| {
            // `JoinHandle` only answers once the runtime has run the future; a task that was
            // cancelled or panicked reports a failed join, which logs the same as no
            // suggestions.
            let loaded = io
                .spawn(async move { client.search_keywords(&fetch).await })
                .await;
            this.update(cx, |this, cx| {
                this.keywords_loading = false;
                // 联想结果只对发起它的那次输入有效；输入已变就丢弃。
                if this.typed.trim() != asked {
                    log::debug!("search: keywords dropped, the field moved on");
                    return;
                }
                match loaded {
                    Ok(Ok(list)) => {
                        log::debug!("search: keywords -> {} items", list.len());
                        this.keywords = list;
                    }
                    Ok(Err(error)) => {
                        log::warn!("search: keywords failed: {error:#}");
                    }
                    Err(error) => {
                        log::warn!("search: the keywords task ended: {error}");
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.keyword_task = Some(task);
    }

    /// Whether the panel shows: the field or a context menu opened over the panel has the
    /// keyboard, nothing put the panel away, and it has rows or is still waiting on the first
    /// suggestions.
    ///
    /// The rows act on the press rather than the release precisely because the field lets go of
    /// the focus on a press outside itself: by the time the release comes the panel this test
    /// turned away is already gone.
    fn panel_open(&self, window: &Window, cx: &App) -> bool {
        if self.dismissed || !self.typing(window, cx) && self.context_menu.is_none() {
            return false;
        }
        let waiting = !self.typed.trim().is_empty() && self.keywords_loading;
        waiting || !self.offers(cx).is_empty()
    }

    /// Puts the arrow keys on panel row `at` and notes which row that is.
    fn choose(&mut self, at: Option<usize>, cx: &App) {
        self.pick = at;
        self.picked = at.and_then(|at| self.offers(cx).get(at).map(Offer::key));
    }

    /// Keeps the pick on the row it was on after the suggestions changed, or on the same place
    /// when that row is gone.
    fn keep_pick(&mut self, cx: &App) {
        let Some(at) = self.pick else {
            return;
        };
        let offers = self.offers(cx);
        let found = self
            .picked
            .as_ref()
            .and_then(|key| offers.iter().position(|offer| offer.key() == *key));
        let kept = found.or_else(|| offers.len().checked_sub(1).map(|last| at.min(last)));
        self.choose(kept, cx);
    }

    fn close_panel(&mut self, cx: &mut Context<Self>) {
        self.dismissed = true;
        self.pick = None;
        cx.notify();
    }

    /// Searches by the resolved name or lets the full search load the link's metadata.
    fn run(&mut self, query: &str, cx: &mut Context<Self>) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        let suggestions = self.suggestions.read(cx);
        if suggestions.query() == query
            && let Some(name) = suggestions.linked_query().map(str::to_owned)
        {
            self.search_text(&name, cx);
            return;
        }
        self.search_text(&query, cx);
    }

    fn search_text(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| search.ask(query, cx));
        self.close_panel(cx);
    }

    /// Enter in the field: the panel row the arrow keys are on, or else a full search for what
    /// is typed.
    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self
            .pick
            .filter(|_| self.panel_open(window, cx))
            .and_then(|at| self.offers(cx).into_iter().nth(at));
        match picked {
            Some(offer) => self.take(offer, cx),
            None => {
                let query = self.typed.clone();
                self.run(&query, cx);
            }
        }
    }

    /// Acts on a panel row. A link opens its page and a keyword runs a full search for it.
    ///
    /// It takes no window on purpose: the press that reaches it is dispatched while the window
    /// is borrowed, so anything that reaches for the window again from here fails. The caller
    /// hands the keyboard back to the field instead.
    fn take(&mut self, offer: Offer, cx: &mut Context<Self>) {
        match offer {
            Offer::Link(query) => {
                Wisp::global(cx)
                    .links
                    .clone()
                    .update(cx, |links, cx| links.open(&query, cx));
                self.close_panel(cx);
            }
            // 与原版一致：点联想条目就是拿它执行一次搜索，并把它填进输入框。
            // `search_for` 会挡住随之而来的聚焦，不把面板又弹开。
            Offer::Keyword(keyword) => {
                self.search_for(&keyword, cx);
            }
        }
    }

    /// Escape on the page: it puts the panel away first and lets go of the field second. An
    /// escape with neither goes on to the workspace.
    /// Escape in the field puts the panel away and lets go of the field in one press. An escape
    /// outside the field goes on to the workspace.
    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if !self.typing(window, cx) {
            cx.propagate();
            return;
        }
        self.close_panel(cx);
        window.focus(&self.focus, cx);
    }

    /// Moves the keyboard from the field to the page after a press started playback, so Space
    /// pauses what it started instead of typing into the query. A press may already have left the
    /// keyboard nowhere, so the page takes it then too. Losing the field puts the panel away.
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing(window, cx) || !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    /// The panel's row for one offer: a plain keyword line, the way Wisp lists suggestions.
    /// Clicking one runs a full search for it.
    fn offer_row(
        &self,
        offer: &Offer,
        at: usize,
        total: usize,
        me: &WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let chosen = self.pick == Some(at);
        let theme = *cx.theme();
        let key = SharedString::from(offer.key());
        let label = match offer {
            Offer::Link(keyword) | Offer::Keyword(keyword) => keyword.clone(),
        };
        let taken = offer.clone();
        let me = me.clone();
        div()
            .id(key)
            .flex()
            .items_center()
            .px(theme.metrics.pad)
            .py(px(7.))
            .rounded_sm()
            .cursor_pointer()
            .when(chosen, |this| this.bg(theme.table_active))
            .hover(move |style| style.bg(theme.table_hover))
            .when(chosen, |this| this.aria_selected(true))
            .aria_position_in_set(at + 1)
            .aria_size_of_set(total)
            .when(chosen, |this| this.aria_active_descendant())
            // 用按下而不是松开：按在这一行时输入框在捕获阶段就放掉了焦点，面板随之收起，
            // 若等到松开再执行，行已经不在这一帧里，点击就落空了。
            //
            // 这里只能用不带窗口的 `update`：鼠标事件派发期间窗口正被借用，`update_in` 会
            // 再借一次同一个窗口而失败。要还给输入框的焦点，从实体里取句柄，再用回调给到
            // 的窗口来设。
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                let taken = taken.clone();
                let field = me
                    .update(cx, |this, cx| {
                        this.take(taken, cx);
                        this.input.read(cx).focus_handle(cx)
                    })
                    .ok();
                if let Some(field) = field {
                    window.focus(&field, cx);
                }
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme.text(Text::Body))
                    .text_color(theme.foreground)
                    .child(label),
            )
            .into_any_element()
    }

    /// The panel's rows, with placeholder rows while the first suggestions load.
    fn panel_rows(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let offers = self.offers(cx);
        let me = cx.entity().downgrade();
        let waiting = self.keywords_loading.then(|| {
            (0..SUGGESTED_WAITING).map(|at| {
                Card::skeleton(("search-offer-waiting", at))
                    .hugging()
                    .into_any_element()
            })
        });

        // New rows surface one after another and the panel stretches to fit them, the way the
        // quick search fills.
        self.cascade
            .show(offers.iter().map(|offer| SharedString::from(offer.key())));
        let list = div()
            .id("search-offers")
            .role(Role::ListBox)
            .aria_label(t!("search-results"))
            .flex()
            .flex_col()
            .gap_px()
            .occlude()
            // A click inside the panel has landed somewhere in it, so the panel only goes
            // away after the click's own handler has run.
            .on_click(cx.listener(|this, _, _, cx| this.close_panel(cx)))
            .children(waiting.into_iter().flatten())
            .children(offers.iter().enumerate().map(|(at, offer)| {
                let level = self.cascade.level(&offer.key(), window, cx);
                Cascade::surface(self.offer_row(offer, at, offers.len(), &me, cx), level)
            }));
        let body = div().flex().flex_col().child(list);
        self.unfold.wrap(body, false, window, cx).into_any_element()
    }

    /// The search field with its panel and the button that runs the full search. Once the page
    /// is too narrow for two columns of categories, the panel spans the button too, so the
    /// suggestions get the whole width.
    fn field(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let open = self.panel_open(window, cx);
        // A closed panel forgets its rows and height, so the next one unfolds from nothing.
        if !open {
            self.cascade.clear();
            self.unfold.reset();
        }
        let me = cx.entity().downgrade();
        let input = div()
            .flex_1()
            .min_w_0()
            // A click in the field asks for the panel. It listens in the capture phase because the
            // field stops the press.
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if event.button != MouseButton::Left {
                    return;
                }
                if this.dismissed {
                    this.dismissed = false;
                    cx.notify();
                }
            }))
            .child(self.input.clone());
        let button = Button::new("search-submit")
            .icon("icons/search.svg")
            .label(t!("search-submit"))
            .primary()
            .h(cx.theme().metrics.field)
            .disabled(self.typed.trim().is_empty())
            .on_click(cx.listener(|this, _, _, cx| {
                let query = this.typed.clone();
                this.run(&query, cx);
            }));
        let row = || div().flex().items_center().gap_2();
        let dropdown = |anchor: AnyElement| {
            Dropdown::new("search-field", anchor)
                .flex_1()
                .min_w_0()
                .open(open)
                .around(Card::hug_radius(window, cx))
                // A press on a context menu opened over the panel lands outside it, and the
                // menu's own close decides about the panel then.
                .on_close(move |_, cx| {
                    me.update(cx, |this, cx| {
                        if this.context_menu.is_none() {
                            this.close_panel(cx);
                        }
                    })
                    .ok();
                })
                .when(open, |this| this.child(self.panel_rows(window, cx)))
        };

        let width = Page::content_width(window, cx.theme().metrics.inset * 2., cx);
        let field = match shelves::lanes(width) == 1 {
            true => row().child(dropdown(
                row().child(input).child(button).into_any_element(),
            )),
            false => row().child(dropdown(input.into_any_element())).child(button),
        };
        field.flex_none().into_any_element()
    }

    fn select_next(&mut self, _: &SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel_open(window, cx) {
            if let Some(last) = self.offers(cx).len().checked_sub(1) {
                self.choose(Some(self.pick.map_or(0, |at| (at + 1).min(last))), cx);
                cx.notify();
            }
            return;
        }
        if !on_search_page(cx) || self.search.read(cx).query().trim().is_empty() {
            // With no results to step into, Down asks for the panel the page opened without.
            if self.typing(window, cx) && self.dismissed {
                self.dismissed = false;
                cx.notify();
            }
            return;
        }
        self.go(Way::Down, window, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel_open(window, cx) {
            if let Some(at) = self.pick {
                self.choose(at.checked_sub(1), cx);
                cx.notify();
            }
            return;
        }
        self.go(Way::Up, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Way::Left, window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Way::Right, window, cx);
    }

    fn activate_hit(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(hit) = self.selected_hit(cx) {
            self.open_hit(hit, cx);
        }
    }

    /// Shift+Enter queues the song under the keyboard, in the results or as the best match.
    fn queue_hit(&mut self, _: &SearchQueue, window: &mut Window, cx: &mut Context<Self>) {
        if self.pick.is_some() && self.panel_open(window, cx) {
            return;
        }
        let Some(hit) = self.selected_hit(cx) else {
            return;
        };
        let Hit::Song(track) = &hit else {
            return;
        };
        let track = track.as_ref().clone();
        hit.remember(cx);
        self.playback
            .update(cx, |playback, cx| playback.enqueue(track, cx));
        self.close_panel(cx);
    }

    /// What choosing a hit does: a song plays its radio, or pauses and resumes when it is the one
    /// playing, and anything else opens its page. Either way the hit moves to the top of the
    /// search history.
    fn open_hit(&mut self, hit: Hit, cx: &mut Context<Self>) {
        hit.remember(cx);
        match hit {
            Hit::Song(track) => {
                let current = track.id.is_some() && track.id == self.playback_status.0;
                self.playback.update(cx, |playback, cx| match current {
                    true => playback.toggle_play(cx),
                    false => playback.play_radio(&track, cx),
                });
            }
            Hit::Artist(artist) => {
                if let Some(id) = artist.id {
                    navigate(Destination::Artist(id.into()), cx);
                }
            }
            Hit::Album(album) => navigate(Destination::Album(album.id.into()), cx),
            Hit::Playlist(list) => navigate(Destination::Playlist(list.id.into()), cx),
        }
    }

    fn deselect_hit(&mut self, _: &Deselect, window: &mut Window, cx: &mut Context<Self>) {
        if !self.walk.leave() {
            return;
        }
        self.return_to_field(window, cx);
        cx.notify();
    }

    fn row(
        &self,
        hit: &Hit,
        place: usize,
        seat: ListSeat,
        compact: bool,
        me: &WeakEntity<Self>,
        cx: &App,
    ) -> Card {
        let ListSeat {
            index,
            total,
            chosen,
        } = seat;
        let current = self.current(hit);
        let refused = matches!(hit, Hit::Song(track) if !track.playable);

        hit.card(place, compact, current, cx)
            // 面板容器自己也有 on_click（关面板），GPUI 的 click 自顶向下分派——
            // 行内先拦住冒泡，否则容器先把面板关了，行的打开动作就被吞掉。
            .when(opens(hit) && !refused, |card| {
                let me = me.clone();
                let hit = hit.clone();
                card.press(move |event, window, cx| {
                    cx.stop_propagation();
                    pressed(&hit, &me)(event, window, cx)
                })
            })
            .when_some(self.transport(hit, me, cx).filter(|_| !refused), |card, (playing, play)| {
                card.play(playing, play)
            })
            .when_some(HitMenu::of(hit), |card, target| card.menu(menu(target, me)))
            .chosen(chosen)
            // The keyboard cursor stays on the container, so the chosen card claims
            // the active descendant while every card reports its seat in the list.
            .aria_position_in_set(index + 1)
            .aria_size_of_set(total)
            .when(chosen, |card| {
                card.aria_selected(true).aria_active_descendant()
            })
    }

    /// Whether `hit` is the song loaded in the player now, playing or paused.
    fn current(&self, hit: &Hit) -> bool {
        match hit {
            Hit::Song(track) => track.id.is_some() && track.id == self.playback_status.0,
            _ => false,
        }
    }

    /// The play button of a hit. Playing from it files the hit in the search history, as opening
    /// it would, and hands the keyboard to the page.
    fn transport(&self, hit: &Hit, me: &WeakEntity<Self>, cx: &App) -> Option<(bool, Play)> {
        let me = me.clone();
        let chosen = hit.clone();
        let origin = match hit {
            Hit::Song(track) => {
                let current = track.id.is_some() && track.id == self.playback_status.0;
                let playing = current && self.playback_status.1 == Some(true);
                let track = track.clone();
                let play: Play = Box::new(move |_, window, cx| {
                    chosen.remember(cx);
                    me.update(cx, |this, cx| {
                        this.playback.update(cx, |playback, cx| match current {
                            true => playback.toggle_play(cx),
                            false => playback.play_radio(&track, cx),
                        });
                        this.leave_field(window, cx);
                    })
                    .ok();
                });
                return Some((playing, play));
            }
            Hit::Artist(artist) => {
                state::Origin::artist(artist.id.clone()?).named(artist.name.clone())
            }
            Hit::Album(album) => state::Origin::album(album.id.clone()).named(album.name.clone()),
            Hit::Playlist(list) => {
                state::Origin::playlist(list.id.clone()).named(list.name.clone())
            }
        };
        let playing = self.playback.read(cx).engaged(&origin, cx);
        let play: Play = Box::new(move |_, window, cx| {
            chosen.remember(cx);
            me.update(cx, |this, cx| {
                this.playback
                    .update(cx, |playback, cx| playback.toggle_origin(&origin, cx));
                this.leave_field(window, cx);
            })
            .ok();
        });

        Some((playing, play))
    }

    /// The page search shows in place of its results. Local hits remain useful without the
    /// network, so the No connection state only covers the screen when a search has no results.
    fn failure(&self, asked: bool, top: Pixels, cx: &Context<Self>) -> Option<AnyElement> {
        if asked && !self.search.read(cx).hits().is_empty() {
            return None;
        }
        let offline = Network::lost(cx);
        let (id, reason, retry) = match asked {
            true => {
                let reason = match offline {
                    true => None,
                    false => Some(self.search.read(cx).error()?.to_owned()),
                };
                let search = self.search.clone();
                let query = search.read(cx).query().to_owned();
                let retry: Box<dyn Fn(&mut App)> = Box::new(move |cx| {
                    search.update(cx, |search, cx| search.ask(&query, cx));
                });
                ("search-lost", reason, retry)
            }
            false => {
                let reason = match offline {
                    true => None,
                    false => Some(self.genres.read(cx).error()?.to_owned()),
                };
                let genres = self.genres.clone();
                let retry: Box<dyn Fn(&mut App)> = Box::new(move |cx| {
                    genres.update(cx, |genres, cx| genres.load(cx));
                });
                ("search-browse-lost", reason, retry)
            }
        };

        Some(
            trouble::lost(
                id,
                t!("trouble-not-loaded"),
                reason.as_deref(),
                move |_, _, cx| retry(cx),
                cx,
            )
            .size_full()
            .pt(top)
            .pb(Chrome::bottom(cx))
            .into_any_element(),
        )
    }

    /// The provider's genres, which the page shows until something is searched for.
    fn browse(&self, top: Pixels, window: &Window, cx: &Context<Self>) -> AnyElement {
        let pad = cx.theme().metrics.inset;
        let width = Page::content_width(window, pad * 2., cx);
        let genres = self.genres.read(cx).genres();
        let page = Page::new("search-browse", &self.browsing)
            .hold()
            .side(pad)
            .pt(top)
            .pb(pad);
        match genres.is_empty() {
            true => page.into_any_element(),
            false => page
                .child(
                    PagedHead::new("search-browse", t!("search-browse"))
                        .h(shelves::head(window, cx))
                        .mb_3(),
                )
                .child(shelves::plates("genre", genres, width, window, cx))
                .into_any_element(),
        }
    }
}

/// Whether pressing the card of `hit` does anything. Only an artist the provider gave no id
/// has no page to open.
fn opens(hit: &Hit) -> bool {
    !matches!(hit, Hit::Artist(artist) if artist.id.is_none())
}

/// What the reader may see ahead of a card for the hit, so the pointer resting on it can warm
/// the page it opens.
fn peek(hit: &Hit) -> Option<state::Peek> {
    match hit {
        Hit::Song(_) => None,
        Hit::Artist(artist) => artist.id.clone().map(state::Peek::Artist),
        Hit::Album(album) => Some(state::Peek::Album(album.id.clone())),
        Hit::Playlist(list) => Some(state::Peek::Playlist(list.id.clone(), 0)),
    }
}

/// What a press on the card of `hit` does: a song starts its radio and hands the keyboard to the
/// page, and anything else opens its page. The hit moves to the top of the search history.
fn pressed(
    hit: &Hit,
    me: &WeakEntity<SearchView>,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let me = me.clone();
    let hit = hit.clone();

    move |_, window, cx| {
        hit.remember(cx);
        me.update(cx, |this, cx| match &hit {
            Hit::Song(track) => {
                this.playback
                    .update(cx, |playback, cx| playback.play_radio(track, cx));
                this.leave_field(window, cx);
            }
            Hit::Artist(artist) => {
                if let Some(id) = &artist.id {
                    navigate(Destination::Artist(id.clone().into()), cx);
                }
            }
            Hit::Album(album) => navigate(Destination::Album(album.id.clone().into()), cx),
            Hit::Playlist(list) => navigate(Destination::Playlist(list.id.clone().into()), cx),
        })
        .ok();
    }
}

fn menu(
    target: HitMenu,
    me: &WeakEntity<SearchView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let me = me.clone();

    move |event: &MouseDownEvent, window, cx| {
        window.prevent_default();
        me.update(cx, |this, cx| {
            this.track_menu.reset(cx);
            this.context_menu = Some((target.clone(), event.position));
            cx.notify();
        })
        .ok();
    }
}

fn album_of(hit: &AlbumHit, cx: &App) -> Album {
    Wisp::global(cx)
        .library
        .read(cx)
        .album(&hit.id)
        .cloned()
        .unwrap_or_else(|| Album {
            id: hit.id.clone(),
            name: hit.name.clone(),
            artists: hit.artists.clone(),
            artist_refs: hit.artist_refs.clone(),
            cover: hit.cover.clone(),
            cover_large: hit.cover.clone(),
            ..Default::default()
        })
}

fn playlist_of(hit: &PlaylistHit, cx: &App) -> Playlist {
    Wisp::global(cx)
        .library
        .read(cx)
        .playlist(&hit.id)
        .cloned()
        .unwrap_or_else(|| Playlist {
            id: hit.id.clone(),
            name: hit.name.clone(),
            owner: hit.owner.clone(),
            cover: hit.cover.clone(),
            ..Default::default()
        })
}

fn artist_of(hit: &ArtistHit, cx: &App) -> SavedArtist {
    let id = hit.id.clone().unwrap_or_default();
    Wisp::global(cx)
        .library
        .read(cx)
        .artist(&id)
        .cloned()
        .unwrap_or_else(|| SavedArtist {
            id,
            name: hit.name.clone(),
            cover: hit.cover.clone(),
            ..Default::default()
        })
}

fn cover(hit: &Hit) -> Option<String> {
    match hit {
        Hit::Song(track) => track.cover.clone(),
        Hit::Artist(artist) => artist.cover.clone(),
        Hit::Album(album) => album.cover.clone(),
        Hit::Playlist(list) => list.cover.clone(),
    }
}

impl Focusable for SearchView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SearchView {
    /// Opens a result's context menu in the host of the search field.
    fn hit_menu(&self, cx: &Context<Self>) -> Option<Popup> {
        self.context_menu.as_ref().map(|(target, position)| {
            let menu = match target {
                HitMenu::Song(track) => self.track_menu.for_track(track, cx),
                HitMenu::Album(hit) => album_menu(
                    album_of(hit, cx),
                    self.playback.clone(),
                    &self.track_menu,
                    cx,
                ),
                HitMenu::Playlist(hit) => {
                    playlist_menu(playlist_of(hit, cx), self.playback.clone(), cx)
                }
                HitMenu::Artist(hit) => {
                    artist_menu(artist_of(hit, cx), self.playback.clone(), false, cx)
                }
            };

            Popup::new(*position, menu).on_close(cx.listener(|this, _, window, cx| {
                this.context_menu = None;
                // The menu hands the keyboard back to the field before the press that closed it
                // is done, and the panel stays only if the field still holds it after.
                cx.defer_in(window, |this, window, cx| {
                    if !this.typing(window, cx) {
                        this.close_panel(cx);
                    }
                });
                cx.notify();
            }))
        })
    }

    /// Gives the title and page search fields the same keyboard actions.
    fn search_actions(&self, cx: &Context<Self>) -> gpui::Div {
        div()
            .key_context(SEARCH_CONTEXT)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::activate_hit))
            .on_action(cx.listener(Self::queue_hit))
            .on_action(cx.listener(Self::deselect_hit))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::dismiss))
    }
}

impl Render for SearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pad = cx.theme().metrics.inset;
        let asked = !self.search.read(cx).query().trim().is_empty();
        let top = self.head(cx);
        let page = match self.failure(asked, top, cx) {
            Some(failure) => failure,
            None if asked => self.results(top, window, cx),
            None => self.browse(top, window, cx),
        };
        // The field turns into glass and the page's colour comes up behind it once something lies
        // under it.
        let bar = match asked {
            true => &self.results,
            false => &self.browsing,
        };
        let floating = !search_in_bar(Wisp::global(cx).settings.read(cx));
        let shade = match floating {
            true => smoothstep(bar.read(cx).offset() / SHADED),
            false => 0.,
        };
        self.input
            .update(cx, |input, cx| input.set_raised(shade, cx));

        self.search_actions(cx)
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .child(page)
            .when(floating, |this| {
                let field = div()
                    .block_mouse_except_scroll()
                    .child(self.field(window, cx));
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(top)
                        .children(head_fade(top, shade, window, cx))
                        .child(
                            Chrome::sides(pad, window, cx)
                                .pad(div().relative().pt(pad))
                                .child(field),
                        ),
                )
                .children(self.hit_menu(cx))
            })
    }
}

/// Whether a bar holds Search where it draws as the search field, which then leaves the page.
fn search_in_bar(_settings: &AppSettings) -> bool {
    false
}

fn on_search_page(cx: &App) -> bool {
    router::trail(cx).read(cx).current() == Destination::Search
}
