//! Key types: the package stores owner, actor and record keys as positive big integers (PHP
//! `KeyTypes`; uuid and ulid keys are not ported).

use package_toolkit_for_rust_laravel::reference::{ModelRef, parse_int_key};

use crate::error::ImportsError;

/// The key as a positive big integer, or the PHP twin's key-type error.
pub(crate) fn big_int(reference: &ModelRef, role: &str) -> Result<i64, ImportsError> {
    reference.int_key().filter(|id| *id > 0).ok_or_else(|| {
        let key = if role == "record" {
            "imports.record_key_type"
        } else {
            "imports.key_type"
        };
        ImportsError::key_type_mismatch(key, &basename(&reference.kind), "bigint")
    })
}

/// Whether an id from outside (a route, a host call) can be a key of the package's tables:
/// `^[1-9]\d{0,18}$` within `i64`, a canonical positive integer.
pub(crate) fn accepts(id: &str) -> Option<i64> {
    parse_int_key(id).filter(|key| *key > 0)
}

fn basename(kind: &str) -> String {
    let base = kind.rsplit(['\\', ':', '/']).next().unwrap_or(kind);
    let mut chars = base.chars();
    chars
        .next()
        .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canonical_positive_integers_are_keys() {
        assert_eq!(accepts("5"), Some(5));
        for refused in ["05", "+5", " 5", "5 ", "0", "-5", "", "x", "99999999999999999999"] {
            assert_eq!(accepts(refused), None, "{refused}");
        }
        assert_eq!(big_int(&ModelRef::new("user", "7"), "owner").ok(), Some(7));
        assert!(big_int(&ModelRef::new("user", "07"), "owner").is_err());
        assert!(big_int(&ModelRef::new("user", 0), "owner").is_err());
    }
}
