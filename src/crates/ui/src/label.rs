use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    App, Div, ElementId, FontWeight, Rems, SharedString, StyleRefinement, TextAlign, Window, div,
    rems, svg,
};

use crate::clipped_text::ClippedText;
use crate::metrics::Text;
use crate::tabular;
use crate::theme::ActiveTheme as _;

/// How far the tails of letters may hang below a clipped line, as a share of the font size. The
/// Arabic fallback font draws ر and ز lower than the line box leaves room for.
pub const TAILS: Rems = rems(0.25);
const TAILS_RETURNED: Rems = rems(-0.25);

/// Room below a clipped line of text for the tails of its letters.
pub trait Tails: Styled + Sized {
    /// The padding is inside the element's clip, so a tail that hangs past the line box shows, and
    /// the margin takes the same room back out of the layout, so nothing around the line moves.
    fn tails(self) -> Self {
        self.pb(TAILS).mb(TAILS_RETURNED)
    }
}

impl<T: Styled> Tails for T {}

/// Small, faint and semibold text, the look of a group's or a column's name.
pub trait Faint: Styled + Sized {
    fn faint(self, cx: &App) -> Self {
        let theme = cx.theme();
        self.flex_none()
            .text_size(theme.text(Text::Small))
            .text_color(theme.muted_foreground)
            .font_weight(FontWeight::SEMIBOLD)
    }
}

impl<T: Styled> Faint for T {}

/// A line of text in one of the app's looks. Caller styles go over the look's own. Screen
/// readers reach it once `spoken`, `heading` or `status` gives it an id.
#[derive(IntoElement)]
pub struct Label {
    text: SharedString,
    look: Look,
    icon: Option<&'static str>,
    /// The texts whose widest width the label keeps, empty for a label that takes its own.
    widths: Vec<SharedString>,
    clip: bool,
    style: StyleRefinement,
}

/// A [`Label`] that screen readers reach under its id.
#[derive(IntoElement)]
pub struct SpokenLabel {
    label: Label,
    id: ElementId,
    voice: Voice,
    /// What screen readers read in place of the text.
    said: Option<SharedString>,
}

/// The text size, weight and spacing a label draws with.
#[derive(Clone, Copy, Default, PartialEq)]
enum Look {
    #[default]
    Plain,
    Eyebrow,
    Title,
    Vacant,
}

/// What a screen reader hears a label as.
enum Voice {
    /// Static text. AccessKit names a `Role::Label` node by its value and ignores its aria
    /// label, so the text goes in as the value.
    Label,
    /// A heading at this level, one for a page title and two for a section.
    Heading(usize),
    /// A status, which screen readers announce as it appears and changes.
    Status,
}

impl Label {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            look: Look::Plain,
            icon: None,
            widths: Vec::new(),
            clip: false,
            style: StyleRefinement::default(),
        }
    }

    /// Small, faint and semibold, the look of a group's or a column's name.
    pub fn eyebrow(mut self) -> Self {
        self.look = Look::Eyebrow;
        self
    }

    /// The size and weight of a section's title.
    pub fn title(mut self) -> Self {
        self.look = Look::Title;
        self
    }

    /// Centred and faint with room around it, the line an empty list or page shows.
    pub fn vacant(mut self) -> Self {
        self.look = Look::Vacant;
        self
    }

    /// Draws `icon` before the text, in the text's size.
    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Reserves the widest text, centred with tabular digits, to keep stepper buttons still.
    /// Supply every possible value or the longest ones, which remain hidden from screen readers.
    pub fn steady(mut self, widths: impl IntoIterator<Item = SharedString>) -> Self {
        self.widths = widths.into_iter().collect();
        self
    }

    /// Keeps the text on one line that fades out where it has no room for its end, as
    /// [`ClippedText`] does. Its parent keeps an id apart from other labels beside it.
    pub fn truncate(mut self) -> Self {
        self.clip = true;
        self
    }

    /// Lets screen readers reach the text under `id`.
    pub fn spoken(self, id: impl Into<ElementId>) -> SpokenLabel {
        self.voiced(id, Voice::Label)
    }

    /// Announces the text as a heading at `level`, one for a page and two for a section.
    pub fn heading(self, id: impl Into<ElementId>, level: usize) -> SpokenLabel {
        self.voiced(id, Voice::Heading(level))
    }

    /// Announces the text as a status when it appears or changes.
    pub fn status(self, id: impl Into<ElementId>) -> SpokenLabel {
        self.voiced(id, Voice::Status)
    }

    fn voiced(self, id: impl Into<ElementId>, voice: Voice) -> SpokenLabel {
        SpokenLabel {
            label: self,
            id: id.into(),
            voice,
            said: None,
        }
    }

    fn drawn(self, cx: &App) -> Div {
        let theme = cx.theme();
        let text = self.text;
        let steady = !self.widths.is_empty();
        let mut label = div()
            .map(|this| match self.look {
                Look::Plain => this,
                Look::Eyebrow => this.faint(cx),
                Look::Title => this
                    .flex_none()
                    .text_size(theme.text(Text::Title))
                    .font_weight(FontWeight::SEMIBOLD),
                Look::Vacant => this
                    .flex()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .p(theme.metrics.pad * 2.)
                    .text_align(TextAlign::Center)
                    .text_size(theme.text(Text::Label))
                    .text_color(theme.muted_foreground),
            })
            .when_some(self.icon, |this, icon| {
                this.flex().items_center().gap_2().child(
                    svg()
                        .path(icons::path(icon))
                        .size(theme.text(Text::Small))
                        .flex_none()
                        .text_color(theme.muted_foreground),
                )
            })
            .when(steady, |this| {
                this.flex()
                    .flex_col()
                    .items_center()
                    .font_features(tabular())
            })
            .map(|this| match (self.clip, self.look) {
                (true, _) => this
                    .min_w_0()
                    .child(div().min_w_0().child(ClippedText::new("clipped", text))),
                (false, Look::Vacant) => this.child(div().min_w_0().child(text)),
                (false, _) => this.child(text),
            })
            .children(
                self.widths
                    .into_iter()
                    .map(|width| div().h_0().overflow_hidden().invisible().child(width)),
            );
        label.style().refine(&self.style);
        label
    }
}

impl SpokenLabel {
    /// Has screen readers read `said` in place of the text, for text they would read badly,
    /// such as a clock.
    pub fn said(mut self, said: impl Into<SharedString>) -> Self {
        self.said = Some(said.into());
        self
    }

    /// [`Label::truncate`] for a label screen readers reach.
    pub fn truncate(mut self) -> Self {
        self.label = self.label.truncate();
        self
    }
}

impl Styled for Label {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Styled for SpokenLabel {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.label.style
    }
}

impl RenderOnce for Label {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.drawn(cx)
    }
}

impl RenderOnce for SpokenLabel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let said = self.said.unwrap_or_else(|| self.label.text.clone());
        let label = self.label.drawn(cx).id(self.id);
        match self.voice {
            Voice::Label => label.role(Role::Label).aria_value(said),
            Voice::Heading(level) => label.role(Role::Heading).aria_level(level).aria_label(said),
            Voice::Status => label.role(Role::Status).aria_label(said),
        }
    }
}

/// A faint fixed-width line, for content that is not a plain run of text.
pub fn faint(cx: &App) -> Div {
    let theme = cx.theme();

    div()
        .flex_none()
        .text_size(theme.text(Text::Small))
        .text_color(theme.muted_foreground)
        .font_weight(FontWeight::SEMIBOLD)
}

pub fn eyebrow(label: impl Into<SharedString>, _: &App) -> Label {
    Label::new(label).eyebrow()
}

/// An eyebrow with `icon` before it, the heading of a settings group.
pub fn eyebrow_with(icon: Option<&'static str>, label: impl Into<SharedString>, _: &App) -> Label {
    let label = Label::new(label).eyebrow();
    match icon {
        Some(icon) => label.icon(icon),
        None => label,
    }
}

pub fn vacant(label: impl Into<SharedString>, _: &App) -> Label {
    Label::new(label).vacant()
}

pub fn heading(label: impl Into<SharedString>, _: &App) -> Label {
    Label::new(label).title()
}

/// A `heading` that screen readers reach under `id` and list among the page's headings at
/// `level`, one for a page title and two for a section.
pub fn spoken_heading(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    level: usize,
    _: &App,
) -> SpokenLabel {
    Label::new(label).title().heading(id, level)
}

/// An `eyebrow` that screen readers reach under `id`. It reads the label as written rather than
/// in the capitals it is drawn in, which some readers would spell out letter by letter.
pub fn spoken_eyebrow(id: impl Into<ElementId>, label: impl Into<SharedString>, _: &App) -> SpokenLabel {
    Label::new(label).eyebrow().spoken(id)
}

/// A `vacant` line that screen readers reach under `id`, for an empty list or page that would
/// otherwise say nothing at all.
pub fn spoken_vacant(id: impl Into<ElementId>, label: impl Into<SharedString>, _: &App) -> SpokenLabel {
    Label::new(label).vacant().spoken(id)
}

/// A line of static text that screen readers can reach. AccessKit names a `Role::Label` node by
/// its value and ignores its aria label, so the text goes in as the value.
pub fn spoken(id: impl Into<ElementId>, text: impl Into<SharedString>) -> SpokenLabel {
    Label::new(text).spoken(id)
}

/// A `spoken` value that keeps the width of the widest of `widths`, centred in tabular digits, so
/// the buttons either side of a stepper stay put as the value changes. `widths` should hold every
/// value the line can show, or at least the longest ones. Only `text` reaches screen readers.
pub fn spoken_steady(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    widths: impl IntoIterator<Item = SharedString>,
) -> SpokenLabel {
    Label::new(text).steady(widths).spoken(id)
}