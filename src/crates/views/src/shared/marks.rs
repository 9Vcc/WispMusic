//! The marks a provider wears: its logo and brand colour, whether built in or from a plugin.

use gpui::{App, Hsla};

use crate::shared::{provider_brand, provider_logo};

/// A provider's mark.
#[derive(Clone, Copy)]
pub(crate) struct ProviderMark<'a> {
    slug: &'a str,
}

impl<'a> ProviderMark<'a> {
    pub(crate) fn of(slug: &'a str) -> Self {
        Self { slug }
    }

    /// The provider's logo, as the plugin declared it or the built-in default.
    pub(crate) fn logo(self, cx: &App) -> &'static str {
        provider_logo(self.slug, cx)
    }

    /// The colour a plugin brands itself with, or the theme's foreground with none.
    pub(crate) fn brand(self, cx: &App) -> Hsla {
        provider_brand(self.slug, cx)
    }
}
