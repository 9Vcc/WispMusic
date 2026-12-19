//! The people credited on a song, as its page lists them.

use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, SharedString, Window, div};
use i18n::t;
use music::Credit;
use router::{Destination, Link as _};
use state::SongDetail;
use ui::{ActiveTheme as _, Avatar, Button, Glowing as _, Initials, SMALL_INSET, Tails as _, Text};

use super::rail::Rail;

/// How many rows of the credits show until all of them are asked for.
const ROWS: usize = 5;
/// How many rows past those the credits hold before they fold, so the button never stands in
/// for a row or two it could have shown in its own place.
const SPARE: usize = 2;

/// Who made the song, each of them once, grouped under what they did on it. Everyone in a
/// group did the same and has a row of their own with their face, or their initials when there
/// is none, and the row opens their page when they have one. Long credits fold to their first
/// rows until the listener asks for all of them, which is kept per song.
#[derive(IntoElement)]
pub(crate) struct Credits {
    key: ElementId,
    groups: Vec<Group>,
}

struct Group {
    roles: SharedString,
    people: Vec<Person>,
}

struct Person {
    name: SharedString,
    id: Option<String>,
    portrait: Option<String>,
}

impl Credits {
    /// The credits of the song `detail` has open, or `None` when they would only repeat the one
    /// artist its hero already names.
    pub(crate) fn of(detail: &SongDetail) -> Option<Self> {
        let track = detail.track()?;
        let mut groups: Vec<Group> = Vec::new();
        for credit in &track.credits {
            let role = match credit.role.trim().is_empty() {
                true => t!("song-performed-by").to_string(),
                false => credit.role.trim().to_owned(),
            };
            push(&mut groups, role, credit);
        }
        // The track's own artists lead the performers, also when the provider lists only
        // writers, sources or session players.
        let performed = t!("song-performed-by").to_string();
        for artist in &track.artist_refs {
            let known = groups.iter().any(|group| {
                group.people.iter().any(|person| {
                    person.name.eq_ignore_ascii_case(&artist.name)
                        && (artist.id.is_none() || person.id == artist.id)
                })
            });
            if !known {
                push(
                    &mut groups,
                    performed.clone(),
                    &Credit {
                        name: artist.name.clone(),
                        role: performed.clone(),
                        id: artist.id.clone(),
                    },
                );
            }
        }
        // one performer and nothing else they did only repeats the hero
        let repeats = matches!(
            groups.as_slice(),
            [group] if group.roles == performed.as_str() && group.people.len() <= 1
        );
        if groups.is_empty() || repeats {
            return None;
        }
        let portraits = detail.portraits();
        for group in &mut groups {
            for person in &mut group.people {
                person.portrait = person
                    .id
                    .as_deref()
                    .and_then(|id| portraits.get(id).cloned());
            }
        }
        let key = match detail.id() {
            Some(id) => SharedString::from(format!("song-credits-{id}")).into(),
            None => ElementId::from("song-credits-fold"),
        };
        Some(Self { key, groups })
    }
}

fn push(groups: &mut Vec<Group>, role: String, credit: &Credit) {
    let person = Person {
        name: SharedString::from(credit.name.clone()),
        id: credit.id.clone(),
        portrait: None,
    };
    match groups.iter_mut().find(|group| group.roles == role.as_str()) {
        Some(group) => {
            let known = group.people.iter().any(|known| {
                known.name.eq_ignore_ascii_case(&person.name)
                    && match (&known.id, &person.id) {
                        (Some(known), Some(new)) => known == new,
                        _ => true,
                    }
            });
            if !known {
                group.people.push(person);
            }
        }
        None => groups.push(Group {
            roles: SharedString::from(role),
            people: vec![person],
        }),
    }
}

impl RenderOnce for Credits {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let pad = theme.metrics.pad;
        let unfolded = window.use_keyed_state(self.key, cx, |_, _| false);
        let expanded = *unfolded.read(cx);
        let total: usize = self.groups.iter().map(|group| group.people.len()).sum();
        let long = total > ROWS + SPARE;
        let mut left = match long && !expanded {
            true => ROWS,
            false => usize::MAX,
        };
        let mut index = 0;
        let mut groups = Vec::new();
        for group in self.groups {
            if left == 0 {
                break;
            }
            let shown = group.people.len().min(left);
            left -= shown;
            let roles = group.roles;
            let heading = div()
                .id(("song-credit-roles", index))
                .role(Role::Label)
                .aria_value(roles.clone())
                .min_w_0()
                .px(pad)
                .pb_1()
                .truncate()
                .text_size(theme.text(Text::Small))
                .text_color(theme.muted_foreground)
                .child(roles.clone());
            let rows = group.people.into_iter().take(shown).map(|person| {
                index += 1;
                credit_row(index, person, &roles, cx)
            });
            groups.push(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(heading)
                    .children(rows.collect::<Vec<_>>()),
            );
        }
        div()
            .id("song-credits")
            .role(Role::Group)
            .aria_label(t!("song-credits"))
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .pb_2()
                    .child(Rail::head("song-credits-heading", t!("song-credits"))),
            )
            .child(div().flex().flex_col().gap_3().mx(-pad).children(groups))
            .when(long, |this| {
                this.child(
                    div().flex().pt_1().child(
                        Button::new("song-credits-more")
                            .ghost()
                            .small()
                            .label(match expanded {
                                true => t!("song-credits-less"),
                                false => t!("song-credits-more"),
                            })
                            .ml(-SMALL_INSET)
                            .on_click(move |_, _, cx| {
                                unfolded.update(cx, |unfolded, cx| {
                                    *unfolded = !*unfolded;
                                    cx.notify();
                                });
                            }),
                    ),
                )
            })
    }
}

fn credit_row(index: usize, person: Person, roles: &SharedString, cx: &App) -> AnyElement {
    let thumb = cx.theme().metrics.thumb;
    let Person { name, id, portrait } = person;
    let avatar = match portrait {
        Some(portrait) => Avatar::new(Some(portrait)).size(thumb).into_any_element(),
        None => Initials::new(name.clone(), thumb).into_any_element(),
    };
    let row = div()
        .id(("song-credit", index))
        .flex()
        .items_center()
        .min_w_0()
        .gap_3()
        .px(cx.theme().metrics.pad)
        .py(cx.theme().metrics.pad / 2.)
        .rounded(cx.theme().radius)
        .aria_label(name.clone())
        .aria_description(roles.clone())
        .child(avatar)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .tails()
                .font_weight(FontWeight::MEDIUM)
                .child(name),
        );
    match id {
        Some(id) => row
            .link(Destination::Artist(id.into()))
            .glowed(cx.theme().secondary_hover)
            .into_any_element(),
        None => row.into_any_element(),
    }
}
