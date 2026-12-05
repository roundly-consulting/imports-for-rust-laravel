//! Locale helpers (PHP `Locales`).

use package_toolkit_for_rust_laravel::translation;

use crate::definition::value::{current_locale, fallback_locale};

/// Every locale header matching tries: the configured ones, then `locale`, then the fallback.
pub(crate) fn matching(locale: &str, header_locales: &[String]) -> Vec<String> {
    let mut locales: Vec<String> = Vec::new();
    for candidate in header_locales.iter().cloned().chain([
        if locale.is_empty() {
            current_locale()
        } else {
            locale.to_owned()
        },
        fallback_locale(),
    ]) {
        if !locales.contains(&candidate) {
            locales.push(candidate);
        }
    }
    locales
}

/// A package line in `locale`, with `:placeholders` replaced.
pub(crate) fn line(key: &str, replace: &[(&str, &str)], locale: &str) -> String {
    translation::trans_in(locale, key, replace)
}
