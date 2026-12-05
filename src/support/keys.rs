//! Key types: the package stores owner, actor and record keys as positive big integers (PHP
//! `KeyTypes`; uuid and ulid keys are not ported).

use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};

use crate::error::ImportsError;

/// The key as a positive big integer, or the PHP twin's key-type error.
pub(crate) fn big_int(reference: &ModelRef, role: &str) -> Result<i64, ImportsError> {
    let fits = match &reference.id {
        RefKey::Int(id) if *id > 0 => Some(*id),
        RefKey::String(id) if is_big_int(id) => id.parse().ok(),
        _ => None,
    };
    fits.ok_or_else(|| {
        let key = if role == "record" {
            "imports.record_key_type"
        } else {
            "imports.key_type"
        };
        ImportsError::key_type_mismatch(key, &basename(&reference.kind), "bigint")
    })
}

/// `^[1-9]\d{0,18}$` within `i64`.
pub(crate) fn is_big_int(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 19
        && bytes[0] != b'0'
        && bytes.iter().all(u8::is_ascii_digit)
        && value.parse::<i64>().is_ok()
}

/// Whether an id from outside (a route, a host call) can be a key of the package's tables.
pub(crate) fn accepts(id: &str) -> Option<i64> {
    if is_big_int(id) { id.parse().ok() } else { None }
}

fn basename(kind: &str) -> String {
    let base = kind.rsplit(['\\', ':', '/']).next().unwrap_or(kind);
    let mut chars = base.chars();
    chars
        .next()
        .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}
