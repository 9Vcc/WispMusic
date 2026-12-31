//! A song's own page: under the hero one column leads with the songs around it and the narrow
//! one beside it names who made it and what the listener has to do with it, with the facts few
//! listeners look for closing the page as small print.

mod chips;
mod credits;
mod fine_print;
mod place;
mod rail;
mod yours;

use std::rc::Rc;

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, Pixels, Point, Render,
    SharedString, WeakEntity, Window, div, relative, rems,
};
use i18n::t;
use music::{Lyrics, Track};
use router::Destination;
use state::{
    LyricsState, Outcome, Peek, Playback, Shelf, SongDetail, SongPageChanged, Spot, Toasts, Wisp,
};
use ui::{
    ActiveTheme as _, Button, Card, InlineLink, InlineLinks, Popup, Room, Scrollbar, clock,
};

use self::chips::Chips;
use self::credits::Credits;
use self::fine_print::FinePrint;
use self::place::Place;
use self::rail::Rail;
use self::yours::Yours;
use crate::chrome::Chrome;
use crate::shared::about::{AboutArtist, about_modal};
use crate::shared::ahead;
use crate::shared::artist_links::artist_links;
use crate::shared::cover_viewer::CoverViewer;
use crate::shared::hero::{
    HeroMetaStrip, HeroPlayButton, PageHero, copyright_notice, release_date_label,
};
use crate::shared::menus::ItemMenu;
use crate::shared::page::Page;
use crate::shared::pins::Pinned as _;
use crate::shared::stage::Stage;
use crate::shared::trouble;

/// How much of the page's width the narrower column takes, beside the one that leads.
const SIDE: f32 = 0.36;
/// The gap between the page's two columns and between its sections, in rems.
const GUTTER: f32 = 2.5;
/// How many rows stand in for the page's lists while it loads.
const PENDING_ROWS: usize = 5;
/// The icon of showing a local song's file in its folder.
const REVEAL_ICON: &str = "icons/folder-open.svg";

pub(crate) struct SongView {
    detail: Entity<SongDetail>,
    playback: Entity<Playback>,
    scrollbar: Entity<Scrollbar>,
    about_bar: Entity<Scrollbar>,
    about_open: bool,
    track_menu: ItemMenu,
    context_menu: Option<Point<Pixels>>,
    cover_viewer: Entity<CoverViewer>,
    /// How often the history holds the open song and when last, kept so the history is not
    /// searched every frame.
    plays: Option<(usize, i64)>,
    /// The songs of the open song's album, kept so the list of them is not copied every frame.
    album: Rc<Vec<Track>>,
    me: WeakEntity<Self>,
}

impl SongView {
    fn language_label(code: &str) -> SharedString {
        match code {
            "ar" => t!("language-ar"),
            "de" => t!("language-de"),
            "en" => t!("language-en"),
            "es" => t!("language-es"),
            "fr" => t!("language-fr"),
            "hi" => t!("language-hi"),
            "it" => t!("language-it"),
            "ja" => t!("language-ja"),
            "ko" => t!("language-ko"),
            "pt" => t!("language-pt"),
            "ru" => t!("language-ru"),
            "tr" => t!("language-tr"),
            "uk" => t!("language-uk"),
            "zh" => t!("language-zh"),
            "zxx" => t!("language-zxx"),
            _ => SharedString::from(code.to_owned()),
        }
    }

    pub(crate) fn new(
        detail: Entity<SongDetail>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&detail, |this, detail, _: &SongPageChanged, cx| {
            this.scrollbar
                .read(cx)
                .scroll()
                .set_offset(gpui::Point::default());
            this.about_open = false;
            this.context_menu = None;
            this.count_plays(cx);
            this.album = Rc::new(
                detail
                    .read(cx)
                    .album()
                    .map(|album| album.tracks.clone())
                    .unwrap_or_default(),
            );
            cx.notify();
        })
        .detach();
        cx.observe(&detail, |_, _, cx| cx.notify()).detach();
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        let library = Wisp::global(cx).library.clone();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();
        let history = Wisp::global(cx).history.clone();
        cx.observe(&history, |this, _, cx| {
            this.count_plays(cx);
            cx.notify();
        })
        .detach();
        let settings = Wisp::global(cx).settings.clone();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        let chrome = crate::chrome::Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();
        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(me));
        let cover_viewer = cx.new(CoverViewer::new);
        // The hero cover hides while the viewer shows it, until the cover lands back on it.
        cx.observe(&cover_viewer, |_, _, cx| cx.notify()).detach();

        Self {
            detail,
            playback,
            scrollbar: cx.new(|_| Scrollbar::new(gpui::ScrollHandle::new()).watching(me)),
            about_bar: cx.new(|_| Scrollbar::new(gpui::ScrollHandle::new()).watching(me)),
            about_open: false,
            track_menu: ItemMenu::new(playlist_scrollbar, cx),
            context_menu: None,
            cover_viewer,
            plays: None,
            album: Rc::default(),
            me: cx.weak_entity(),
        }
    }

    /// Counts the open song's plays in the history again.
    fn count_plays(&mut self, cx: &mut Context<Self>) {
        self.plays = self
            .detail
            .read(cx)
            .id()
            .and_then(|id| Wisp::global(cx).history.read(cx).plays_of(id));
    }

    /// The cover the hero shows for `track`: its album's large cover, or for a local track its
    /// own embedded art first.
    fn cover(&self, track: &Track, cx: &App) -> Option<String> {
        let album_cover = self
            .detail
            .read(cx)
            .album()
            .and_then(|album| album.album.cover_large.clone())
            .or_else(|| {
                self.detail
                    .read(cx)
                    .album()
                    .and_then(|album| album.album.cover.clone())
            });
        // A local track's own embedded art is already full size and can differ from its album's,
        // which is only the first track's art, so it wins over the album's.
        let local = track.id.as_deref().is_some_and(music::is_local_id)
            || track
                .cover
                .as_deref()
                .is_some_and(|url| url.starts_with("file://"));
        match local {
            true => track.cover.clone().or(album_cover),
            false => album_cover.or_else(|| track.cover.clone()),
        }
    }

    /// Opens the song's `large` cover in the viewer.
    fn open_cover_viewer(
        &mut self,
        owner: Option<String>,
        title: SharedString,
        large: String,
        cx: &mut Context<Self>,
    ) {
        self.cover_viewer.update(cx, |viewer, cx| {
            viewer.open(owner, title, large, false, cx);
        });
    }

    /// The song's hero: who it is by, the album it is on, when it came out and how long it runs,
    /// over `actions`, its row of buttons.
    fn hero(&self, track: &Track, actions: Div, cx: &Context<Self>) -> PageHero {
        let theme = *cx.theme();
        let cover = self.cover(track, cx);
        let album = self.detail.read(cx).album().map(|detail| &detail.album);
        let release = album
            .map(|album| release_date_label(&album.release_date))
            .filter(|release| !release.is_empty());

        let mut meta = HeroMetaStrip::new().item(artist_links(
            "song-artists",
            track.artist_refs.clone(),
            track.artists.clone(),
            theme.foreground,
        ));
        if let Some(album) = self.album_link(track, cx) {
            meta = meta.item(album);
        }
        if let Some(release) = release {
            meta = meta.text(release);
        }
        meta = meta.text(clock(track.duration));

        let pin = track.pin().map(|pin| pin.cover(cover.clone()));
        let view = self.me.clone();
        let view_cover = cover.clone().map(|cover| {
            let view = self.me.clone();
            let owner = track.id.as_ref().map(ToString::to_string);
            let title = SharedString::from(track.name.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.open_cover_viewer(owner.clone(), title.clone(), cover.clone(), cx);
                })
                .ok();
            }
        });

        PageHero::new("song-hero", track.name.clone())
            .pin(pin)
            .when(cover.is_some() && Stage::shown(cx), PageHero::shadowed)
            .cover(cover)
            .cover_away(self.cover_viewer.read(cx).is_open())
            .when_some(view_cover, |hero, on_cover| hero.on_cover_click(on_cover))
            .eyebrow(t!("song-eyebrow"))
            .meta(meta)
            .actions([actions.into_any_element()])
            .explicit(track.explicit)
            .drag_start(move |event, window, cx| {
                window.prevent_default();
                view.update(cx, |this, cx| {
                    this.track_menu.reset(cx);
                    this.context_menu = Some(event.position);
                    cx.notify();
                })
                .ok();
            })
    }

    /// The hero's row of buttons, which play, like and start the song's station, show a local
    /// song's file and copy its lyrics.
    fn actions(&self, track: &Track, window: &Window, cx: &mut Context<Self>) -> Div {
        let _ = window;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(HeroPlayButton::new(
                "play-song",
                Rc::new(vec![track.clone()]),
                self.playback.clone(),
            ))
            .children(self.like_button(track, cx))
            .children(self.radio_button(track, cx))
            .children(Self::reveal_button(track))
            .when(
                Wisp::global(cx).settings.read(cx).lyrics_enabled(),
                |this| this.child(self.copy_lyrics_button(cx)),
            )
    }

    fn copy_lyrics_button(&self, cx: &Context<Self>) -> Button {
        let detail = self.detail.clone();
        let loading = detail.read(cx).lyrics_loading();
        Button::new("copy-song-lyrics")
            .icon("icons/copy.svg")
            .label(match loading {
                true => t!("lyrics-loading"),
                false => t!("lyrics-copy"),
            })
            .secondary()
            .disabled(loading)
            .on_click(move |_, _, cx| {
                detail.update(cx, |detail, cx| {
                    detail.load_lyrics(
                        |result, cx| match result {
                            Ok(sheet) => copy_lyrics(sheet, cx),
                            Err(LyricsState::Instrumental) => {
                                Toasts::show(Outcome::Info, "lyrics-instrumental", cx)
                            }
                            Err(LyricsState::Failed(_)) => {
                                Toasts::show(Outcome::Failed, "lyrics-failed", cx)
                            }
                            Err(_) => Toasts::show(Outcome::Info, "lyrics-missing", cx),
                        },
                        cx,
                    );
                });
            })
    }

    /// The heart that likes the song, filled while the listener does.
    fn like_button(&self, track: &Track, cx: &Context<Self>) -> Option<Button> {
        let theme = *cx.theme();
        let id = track.id.clone()?;
        let library = Wisp::global(cx).library.clone();
        let (saved, busy) = {
            let library = library.read(cx);
            (library.saved(&id), library.pending(&id))
        };
        let target = track.clone();
        let heart = Button::new("song-toggle-library")
            .secondary()
            .icon(match saved {
                true => "icons/heart-filled.svg",
                false => "icons/heart.svg",
            })
            .tooltip(match saved {
                true => "menu-remove-from-library",
                false => "menu-add-to-library",
            })
            .disabled(busy)
            .on_click(move |_, _, cx| {
                library.update(cx, |library, cx| library.toggle(target.clone(), cx));
            });
        Some(match saved {
            true => heart.tint(theme.primary),
            false => heart,
        })
    }

    /// The button that plays the provider's station of the song, where it seeds one and the
    /// song itself can be played.
    fn radio_button(&self, track: &Track, cx: &Context<Self>) -> Option<Button> {
        let id = track.id.as_deref().filter(|_| track.playable)?;
        let session = Wisp::global(cx).session.read(cx);
        if !session.capabilities_of(Shelf::of(id)).radio {
            return None;
        }
        let playback = self.playback.clone();
        let seed = track.clone();
        Some(
            Button::new("song-radio")
                .secondary()
                .icon("icons/radio.svg")
                .tooltip("menu-start-radio")
                .on_click(move |_, _, cx| {
                    playback.update(cx, |playback, cx| playback.play_radio(&seed, cx));
                }),
        )
    }

    /// The button that shows a local song's file in the system's file manager. `None` for a song
    /// that is not a file on disk.
    fn reveal_button(track: &Track) -> Option<Button> {
        let id = track.id.as_deref()?;
        let path = std::path::Path::new(id.strip_prefix(music::LOCAL_TRACK_PREFIX)?).to_owned();
        Some(
            Button::new("song-reveal")
                .secondary()
                .icon(REVEAL_ICON)
                .label(t!("song-show-in-folder"))
                .on_click(move |_, _, cx| cx.reveal_path(&path)),
        )
    }

    /// The song's album on the hero's meta line, linked to its page when the provider names one.
    /// `None` for a song on no album.
    fn album_link(&self, track: &Track, cx: &Context<Self>) -> Option<InlineLinks> {
        let id = track.album_id.clone()?;
        let name = {
            let name = match self.detail.read(cx).album() {
                Some(detail) => detail.album.name.trim(),
                None => track.album.trim(),
            };
            SharedString::from(name.to_owned())
        };
        if name.is_empty() {
            return None;
        }
        let link = InlineLink::new(name.clone(), Some(id.clone().into()));
        Some(
            InlineLinks::new(
                "song-album",
                [link],
                name,
                cx.theme().muted_foreground,
            )
            .on_click(|id, cx| router::navigate(Destination::Album(id), cx))
            .on_rest(|id, resting, cx| {
                ahead::rest(Peek::Album(id.to_string()), Spot::Link, resting, cx)
            }),
        )
    }

    fn menu(&self, cx: &mut Context<Self>) -> Option<Popup> {
        let position = self.context_menu?;
        let track = self.detail.read(cx).track().cloned()?;

        Some(
            Popup::new(position, self.track_menu.for_track(&track, cx)).on_close(
                cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                }),
            ),
        )
    }

    /// Where the song stands on its album, or `None` for a song that came out alone or whose
    /// album does not list it.
    fn place(&self, track: &Track, cx: &mut Context<Self>) -> Option<Place> {
        if self.album.len() < 2 {
            return None;
        }
        let album = track.album_id.clone()?;
        let name = {
            let name = match self.detail.read(cx).album() {
                Some(detail) => detail.album.name.trim(),
                None => track.album.trim(),
            };
            SharedString::from(name.to_owned())
        };
        if name.is_empty() {
            return None;
        }
        let id = track.id.as_deref()?;
        let at = self
            .album
            .iter()
            .position(|listed| listed.id.as_deref() == Some(id))?;
        let view = self.me.clone();
        Some(
            Place::new(self.album.clone(), at, album, name, self.playback.clone())
                .on_context_menu(move |_, event, _, cx| {
                    view.update(cx, |this, cx| {
                        this.track_menu.reset(cx);
                        this.context_menu = Some(event.position);
                        cx.notify();
                    })
                    .ok();
                }),
        )
    }

    /// The small print that closes the page: what kind of song it is, and its label, album
    /// artist, language, streams and copyright where the provider gave them.
    fn fine_print(&self, track: &Track, chips: Chips, cx: &Context<Self>) -> FinePrint {
        let detail = self.detail.read(cx);
        let album = detail.album();
        let album_name = {
            let name = match album {
                Some(detail) => detail.album.name.trim(),
                None => track.album.trim(),
            };
            (!name.is_empty()).then(|| SharedString::from(name.to_owned()))
        };
        let release = album
            .map(|detail| detail.album.release_date.trim())
            .filter(|release| !release.is_empty())
            .map(release_date_label);
        let label = album
            .and_then(|detail| detail.album.label_name())
            .map(|label| SharedString::from(label.to_owned()));
        let own = match track.artist_refs.is_empty() {
            true => track.album_artist == track.artists,
            false => track
                .artist_refs
                .iter()
                .any(|artist| artist.name == track.album_artist),
        };
        let album_artist = (!track.album_artist.is_empty() && !own)
            .then(|| SharedString::from(track.album_artist.clone()));
        let position = match (track.disc_number, track.track_number) {
            (disc, number) if disc > 1 => Some(t!("song-disc-track", disc = disc, track = number)),
            (_, number) if number > 0 => Some(t!("song-track", track = number)),
            _ => None,
        };
        let languages = (!track.languages.is_empty()).then(|| {
            SharedString::from(
                track
                    .languages
                    .iter()
                    .map(|language| Self::language_label(language))
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        });
        let content = Some(match track.explicit {
            true => t!("song-explicit"),
            false => t!("song-clean"),
        });
        let streams = detail
            .playcount()
            .map(|count| crate::shared::format::count(count));
        let notice = album
            .and_then(|detail| detail.album.copyright_lines().first().copied())
            .map(copyright_notice);

        FinePrint::new()
            .chips(chips)
            .fact("song-fact-album", t!("song-album"), album_name)
            .fact("song-fact-released", t!("song-released"), release)
            .fact("song-fact-label", t!("song-label"), label)
            .fact(
                "song-fact-album-artist",
                t!("song-album-artist"),
                album_artist,
            )
            .fact("song-fact-position", t!("song-position"), position)
            .fact("song-fact-language", t!("song-language"), languages)
            .fact("song-fact-content", t!("song-content"), content)
            .fact("song-fact-streams", t!("song-streams"), streams)
            .fact(
                "song-fact-popularity",
                t!("song-popularity"),
                Some(t!("song-popularity-value", value = track.popularity)),
            )
            .notice(notice)
    }

    /// The page while its song is still being read: the hero and a few rows as skeletons, where
    /// the real ones will stand.
    fn loading(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let inset = theme.metrics.inset;
        let hero = PageHero::new("song-hero", "")
            .eyebrow(t!("song-eyebrow"))
            .pending(true);
        vec![
            Stage::new(hero, &self.scrollbar).into_any_element(),
            div()
                .px(inset)
                .flex()
                .flex_col()
                .gap_1()
                .children((0..PENDING_ROWS).map(|row| Card::skeleton(("song-pending", row))))
                .into_any_element(),
        ]
    }

    /// The hero with the cover washed down to its colours behind it. A song with no cover goes
    /// without.
    fn stage(&self, track: &Track, actions: Div, cx: &Context<Self>) -> Stage {
        let stage = Stage::new(self.hero(track, actions, cx), &self.scrollbar);
        match self.cover(track, cx) {
            Some(cover) => stage.cover(Some(cover), None),
            None => stage,
        }
    }
}

impl SongView {
    fn artist_profile(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let detail = self.detail.read(cx);
        let artist = detail.artist()?;
        let biography = artist.biography.clone().filter(|bio| !bio.trim().is_empty())?;

        Some(
            AboutArtist::new("song-artist-profile", artist.name.clone())
                .cover(artist.cover_large.clone())
                .biography(Some(biography))
                .on_open(cx.listener(|this, _, _, cx| {
                    this.about_open = true;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// Closes the About the artist dialog when it is open, and says whether it was.
    pub(crate) fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.about_open {
            return false;
        }
        self.about_open = false;
        cx.notify();
        true
    }

    fn about_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.about_open {
            return None;
        }

        let detail = self.detail.read(cx);
        let artist = detail.artist()?;
        let artist_id = detail.track()?.artist_refs.first()?.id.clone();

        Some(
            about_modal(
                artist.name.clone().into(),
                artist.biography.clone(),
                artist_id.map(Into::into),
                &self.about_bar,
                cx,
            )
            .action(
                Button::new("song-about-close")
                    .label(t!("common-dismiss"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.about_open = false;
                        cx.notify();
                    })),
            )
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.about_open = false;
                cx.notify();
            }))
            .into_any_element(),
        )
    }

    /// The page a song shows instead of its hero when it cannot be read: the No connection
    /// state as soon as the network is gone, and the failure of its own load otherwise.
    /// Opening the same song again is the retry.
    fn failure(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let id = self.detail.read(cx).id()?.to_owned();
        let reason = match trouble::unreachable(&id, cx) {
            true => None,
            false => Some(self.detail.read(cx).error()?.to_owned()),
        };
        let detail = self.detail.clone();

        Some(
            trouble::lost(
                "song-lost",
                t!("trouble-not-loaded"),
                reason.as_deref(),
                move |_, _, cx| {
                    let id = id.clone();
                    detail.update(cx, |detail, cx| detail.open(&id, cx));
                },
                cx,
            )
            .size_full()
            .into_any_element(),
        )
    }
}

impl Render for SongView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.detail.read(cx).track().map(|track| {
            let owner = track.id.as_ref().map(ToString::to_string);
            (owner, self.cover(track, cx))
        });
        let (owner, cover) = shown.unwrap_or_default();
        self.cover_viewer.update(cx, |viewer, cx| {
            viewer.close_if_stale(owner.as_deref(), cover.as_deref(), window, cx)
        });
        if let Some(failure) = self.failure(cx) {
            CoverViewer::unseen(&self.cover_viewer, cx);
            return div()
                .id("song-failure")
                .role(Role::Alert)
                .relative()
                .size_full()
                .child(failure)
                .into_any_element();
        }

        let theme = *cx.theme();
        let inset = theme.metrics.inset;
        let (track, loading) = {
            let detail = self.detail.read(cx);
            (detail.track().cloned(), detail.is_loading())
        };
        let wide = Chrome::room(window, cx).fits(Room::Wide);

        div()
            .relative()
            .size_full()
            .child(
                Page::new("song-page", &self.scrollbar)
                    .hold()
                    .pt(inset)
                    .pb(inset)
                    .when(loading && track.is_none(), |page| {
                        page.children(self.loading(cx))
                    })
                    .when_some(track, |page, track| {
                        let credits = {
                            let detail = self.detail.read(cx);
                            Credits::of(detail).map(IntoElement::into_any_element)
                        };
                        let yours =
                            Yours::of(&track, self.plays, cx).map(IntoElement::into_any_element);
                        let rail = Rail::new([credits, yours]);
                        let mut side: Vec<AnyElement> = Vec::new();
                        if !rail.is_empty() {
                            side.push(rail.into_any_element());
                        }
                        if let Some(about) = self.artist_profile(cx) {
                            side.push(about);
                        }
                        let place = self.place(&track, cx).map(IntoElement::into_any_element);
                        let chips = Chips::new().with(&track.tags);
                        let fine_print = self.fine_print(&track, chips, cx);
                        let actions = self.actions(&track, window, cx);
                        let main: Vec<AnyElement> = vec![place]
                            .into_iter()
                            .flatten()
                            .collect();

                        page.child(self.stage(&track, actions, cx)).child(
                            div()
                                .px(inset)
                                .flex()
                                .flex_col()
                                .gap(rems(GUTTER))
                                .children(columns(main, side, wide))
                                .when(!fine_print.is_empty(), |this| this.child(fine_print)),
                        )
                    }),
            )
            .children(self.menu(cx))
            .children(self.about_dialog(cx))
            .child(self.cover_viewer.clone())
            .into_any_element()
    }
}

/// The page's two columns: `main`, which leads, and the narrower `side` beside it. On a page
/// too narrow for both, or with only one of them filled, everything stands in one column, the
/// leading sections first. `None` when neither holds anything.
fn columns(main: Vec<AnyElement>, side: Vec<AnyElement>, wide: bool) -> Option<Div> {
    let column = || div().flex().flex_col().min_w_0().gap(rems(GUTTER));
    match (main.is_empty(), side.is_empty()) {
        (true, true) => None,
        (false, false) if wide => Some(
            div()
                .flex()
                .items_start()
                .gap(rems(GUTTER))
                .child(column().flex_1().children(main))
                .child(column().flex_none().w(relative(SIDE)).children(side)),
        ),
        _ => Some(column().children(main).children(side)),
    }
}

/// Copies the original text of the whole sheet, including any backing vocals.
fn copy_lyrics(lyrics: Lyrics, cx: &mut App) {
    let text = match lyrics {
        Lyrics::Plain { text, .. } => text,
        Lyrics::Synced { lines } => lines
            .iter()
            .flat_map(|line| {
                std::iter::once(line.text.as_str())
                    .chain(line.secondary.iter().map(|lane| lane.text.as_str()))
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if text.trim().is_empty() {
        Toasts::show(Outcome::Info, "lyrics-missing", cx);
        return;
    }
    cx.write_clipboard(
        gpui::ClipboardKind::Standard,
        ClipboardItem::new_string(text),
    );
    Toasts::show(Outcome::Done, "toast-lyrics-copied", cx);
}
