mod language;
mod locale;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use fluent_bundle::FluentValue;
use gpui::SharedString;

pub use fluent_bundle::FluentArgs;
pub use language::{AUTO, Language, resolve};
use locale::Locale;

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// The messages of each locale, indexed the first time a lookup needs them. An ordinary run only
/// ever indexes the active language and the English fallback.
static LOCALES: [OnceLock<Locale>; Language::ALL.len()] =
    [const { OnceLock::new() }; Language::ALL.len()];
/// Keys already reported missing, per locale, so a key that renders every frame warns once.
static MISSING: [Mutex<BTreeSet<Box<str>>>; Language::ALL.len()] =
    [const { Mutex::new(BTreeSet::new()) }; Language::ALL.len()];

pub trait Value<'a> {
    fn value(self) -> FluentValue<'a>;
}

macro_rules! values {
    ($($type:ty),* $(,)?) => {
        $(
            impl<'a> Value<'a> for $type {
                fn value(self) -> FluentValue<'a> {
                    FluentValue::from(self)
                }
            }
        )*
    };
}

values![
    i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64, String
];

impl<'a> Value<'a> for &'a str {
    fn value(self) -> FluentValue<'a> {
        FluentValue::from(self)
    }
}

impl<'a> Value<'a> for &'a String {
    fn value(self) -> FluentValue<'a> {
        FluentValue::from(self.as_str())
    }
}

impl<'a> Value<'a> for &'a SharedString {
    fn value(self) -> FluentValue<'a> {
        FluentValue::from(self.as_ref())
    }
}

#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::lookup($key, ::std::option::Option::None)
    };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = $crate::FluentArgs::new();
        $(
            args.set(stringify!($name), $crate::Value::value($value));
        )+
        $crate::lookup($key, ::std::option::Option::Some(&args))
    }};
}

pub fn language() -> Language {
    Language::ALL[ACTIVE.load(Ordering::Relaxed)]
}

pub fn set(language: Language) {
    ACTIVE.store(language as usize, Ordering::Relaxed);
}

/// The translation a manifest offers for the active language, keyed the way manifests write
/// locales ("zh-Hans"), or its default text when it offers none. Plugin names are the usual
/// caller: a package ships `"NetEase"` plus a `"zh-Hans"` translation.
pub fn localized<'a>(
    default: &'a str,
    others: &'a std::collections::BTreeMap<String, String>,
) -> &'a str {
    let wanted: &[&str] = match language() {
        Language::English => &["en", "en-US"],
        Language::ChineseSimplified => &["zh-Hans", "zh", "zh-CN"],
    };
    wanted
        .iter()
        .find_map(|tag| others.get(*tag))
        .map(String::as_str)
        .unwrap_or(default)
}

pub fn lookup(key: &str, args: Option<&FluentArgs>) -> SharedString {
    let active = language();
    if let Some(text) = format(active, key, args) {
        return text;
    }

    warn_missing(active, key);
    if active != Language::English
        && let Some(text) = format(Language::English, key, args)
    {
        return text;
    }
    SharedString::from(key.to_owned())
}

pub fn translate(key: &str) -> SharedString {
    let active = language();
    if let Some(text) = format(active, key, None) {
        return text;
    }
    if active != Language::English
        && let Some(text) = format(Language::English, key, None)
    {
        return text;
    }
    SharedString::from(key.to_owned())
}

/// Logs that `key` is missing from `language` the first time it happens and stays quiet after.
fn warn_missing(language: Language, key: &str) {
    let Ok(mut missing) = MISSING[language as usize].lock() else {
        return;
    };
    if missing.contains(key) {
        return;
    }
    missing.insert(key.into());
    log::warn!("i18n: {key} is missing from {}", language.id());
}

fn format(language: Language, key: &str, args: Option<&FluentArgs>) -> Option<SharedString> {
    locale(language).format(key, args)
}

/// The messages of `language`, indexed at the first call.
fn locale(language: Language) -> &'static Locale {
    LOCALES[language as usize].get_or_init(|| Locale::new(language))
}

#[cfg(test)]
fn keys(language: Language) -> Vec<&'static str> {
    Locale::new(language).keys().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_carries_every_key() {
        let english = keys(Language::English);
        assert!(english.len() > 100);
    }

    #[test]
    fn no_locale_invents_a_key() {
        let english = keys(Language::English);

        for language in Language::ALL {
            let extra: Vec<&str> = keys(language)
                .into_iter()
                .filter(|key| !english.contains(key))
                .collect();

            assert!(extra.is_empty(), "{} has extra {extra:?}", language.id());
        }
    }

    #[test]
    fn every_message_resolves() {
        for language in Language::ALL {
            for key in keys(language) {
                assert!(format(language, key, None).is_some(), "{key} has no value");
            }
        }
    }

    #[test]
    fn plurals_pick_the_right_category() {
        let cases = [
            (Language::English, ["1 song", "2 songs", "5 songs"]),
            (Language::ChineseSimplified, ["1 首歌曲", "2 首歌曲", "5 首歌曲"]),
        ];

        for (language, expected) in cases {
            for (count, text) in [1, 2, 5].into_iter().zip(expected) {
                let mut args = FluentArgs::new();
                args.set("count", count);
                assert_eq!(format(language, "count-songs", Some(&args)).unwrap(), text);
            }
        }
    }

    #[test]
    fn translate_resolves_known_key_or_preserves_literal() {
        assert_eq!(translate("home-quick-picks"), "Quick picks");
        assert_eq!(translate("home-recently-added"), "Recently added");
        assert_eq!(translate("Top 50 - Global"), "Top 50 - Global");
    }
}
