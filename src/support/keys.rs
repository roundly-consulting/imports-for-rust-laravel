//! Key types: owner, actor and record keys are checked against the build's key types (PHP
//! `KeyTypes::assert`), and ids from outside are read in their canonical spelling only.

use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::error::ImportsError;
use crate::key_types::{HostKey, ImportId, ImportKey, RecordKey, host_key_type, record_key_type};

/// The owner or actor key of `reference`, or the PHP twin's key-type error.
pub(crate) fn host(reference: &ModelRef, role: &str) -> Result<HostKey, ImportsError> {
    debug_assert_ne!(role, "record");
    HostKey::from_ref(&reference.id).ok_or_else(|| mismatch(reference, role))
}

/// The record key of `reference`, or the PHP twin's key-type error.
pub(crate) fn record(reference: &ModelRef) -> Result<RecordKey, ImportsError> {
    RecordKey::from_ref(&reference.id).ok_or_else(|| mismatch(reference, "record"))
}

fn mismatch(reference: &ModelRef, role: &str) -> ImportsError {
    // PHP `ImportsConfig::keyTypeKeyFor`: the record setting only when it is set.
    let (key, named) = if role == "record" && !crate::ImportsConfig::current().record_key_type.trim().is_empty() {
        ("imports.record_key_type", record_key_type())
    } else if role == "record" {
        ("imports.key_type", record_key_type())
    } else {
        ("imports.key_type", host_key_type())
    };
    ImportsError::key_type_mismatch(key, &basename(&reference.kind), named)
}

/// Whether an id from outside (a route, a host call) can be a key of the package's tables: a
/// canonical positive integer (`^[1-9]\d{0,18}$` within `i64`), or the built UUID / ULID.
pub(crate) fn accepts(id: &str) -> Option<ImportId> {
    ImportId::from_text(id)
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

    #[cfg(primary_ids = "bigint")]
    #[test]
    fn only_canonical_positive_integers_are_keys() {
        assert_eq!(accepts("5"), Some(5));
        for refused in ["05", "+5", " 5", "5 ", "0", "-5", "", "x", "99999999999999999999"] {
            assert_eq!(accepts(refused), None, "{refused}");
        }
    }

    #[cfg(user_keys = "bigint")]
    #[test]
    fn owner_keys_are_canonical_positive_integers() {
        assert_eq!(host(&ModelRef::new("user", "7"), "owner").ok(), Some(7));
        assert!(host(&ModelRef::new("user", "07"), "owner").is_err());
        assert!(host(&ModelRef::new("user", 0), "owner").is_err());
    }

    #[test]
    fn a_mismatch_names_the_setting_and_the_built_type() {
        let error = host(&ModelRef::new("team", "not-a-key"), "owner").err();
        let message = error.map_or_else(String::new, |error| error.to_string());
        assert!(message.contains("[imports.key_type]"), "{message}");
        assert!(message.contains(&format!("({})", host_key_type())), "{message}");
        assert!(message.contains("The Team key"), "{message}");
    }
}
