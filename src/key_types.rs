//! The three key axes (the PHP twin's `imports.key_type`, `record_key_type` and
//! `primary_key_type`), each chosen at build time because a model's field types can't follow
//! runtime config. `build.rs` turns the features into the `user_keys`, `record_keys` and
//! `primary_ids` cfgs.

use package_toolkit_for_rust_laravel::reference::RefKey;

/// The key of an owner or an actor as the `owner_id`, `actor_id` and `rollback_actor_id` columns
/// store it: a positive integer, or a UUID / ULID with the `uuid-keys` / `ulid-keys` feature
/// (`IMPORTS_KEY_TYPE`).
#[cfg(user_keys = "bigint")]
pub type HostKey = i64;
/// The key of an owner or an actor (the `uuid-keys` feature).
#[cfg(user_keys = "uuid")]
pub type HostKey = laravel::str::Uuid;
/// The key of an owner or an actor (the `ulid-keys` feature): bound and printed lower case, as
/// PHP's `HasUlids` stores it.
#[cfg(user_keys = "ulid")]
pub type HostKey = package_toolkit_for_rust_laravel::ulid::LowerUlid;

/// The key of an imported record as `imported_records.record_id` and
/// `import_row_results.matched_record_id` store it: the owner key type, unless a
/// `bigint-record-keys` / `uuid-record-keys` / `ulid-record-keys` feature picks another
/// (`IMPORTS_RECORD_KEY_TYPE`).
#[cfg(record_keys = "bigint")]
pub type RecordKey = i64;
/// The key of an imported record (UUID).
#[cfg(record_keys = "uuid")]
pub type RecordKey = laravel::str::Uuid;
/// The key of an imported record (ULID, lower case).
#[cfg(record_keys = "ulid")]
pub type RecordKey = package_toolkit_for_rust_laravel::ulid::LowerUlid;

/// The package tables' own key (sessions, batches, row results, imported records): an
/// auto-incrementing integer, or a version 7 UUID / ULID with the `uuid-ids` / `ulid-ids` feature
/// (`IMPORTS_PRIMARY_KEY_TYPE`). Both string keys are time-ordered, so ordering by key stays oldest
/// first.
#[cfg(primary_ids = "bigint")]
pub type ImportId = i64;
/// The package tables' own key (the `uuid-ids` feature).
#[cfg(primary_ids = "uuid")]
pub type ImportId = laravel::str::Uuid;
/// The package tables' own key (the `ulid-ids` feature, lower case).
#[cfg(primary_ids = "ulid")]
pub type ImportId = package_toolkit_for_rust_laravel::ulid::LowerUlid;

const fn named(uuid: bool, by_ulid: bool) -> &'static str {
    if uuid {
        "uuid"
    } else if by_ulid {
        "ulid"
    } else {
        "bigint"
    }
}

/// The owner and actor key type this build stores: what `IMPORTS_KEY_TYPE` must say.
#[must_use]
pub const fn host_key_type() -> &'static str {
    named(cfg!(user_keys = "uuid"), cfg!(user_keys = "ulid"))
}

/// The imported-record key type this build stores: what `IMPORTS_RECORD_KEY_TYPE` must say (blank
/// = the owner key type).
#[must_use]
pub const fn record_key_type() -> &'static str {
    named(cfg!(record_keys = "uuid"), cfg!(record_keys = "ulid"))
}

/// The package tables' key type this build stores: what `IMPORTS_PRIMARY_KEY_TYPE` must say.
#[must_use]
pub const fn primary_key_type() -> &'static str {
    named(cfg!(primary_ids = "uuid"), cfg!(primary_ids = "ulid"))
}

/// A key type the package reads keys of: `i64`, `Uuid` or the toolkit's `LowerUlid`, each only in
/// its canonical spelling (a positive integer as `5` or `"5"`, never `"05"`, `"+5"`, `" 5"` or `0`;
/// a UUID or a ULID in lower case, what PHP stores), so one row never answers to many spellings.
pub trait ImportKey: laravel::model::ModelKey + Copy + std::fmt::Display + Into<RefKey> {
    /// `key` as this type, when it spells one canonically.
    fn from_ref(key: &RefKey) -> Option<Self>;

    /// `text` as this type, when it spells one canonically.
    fn from_text(text: &str) -> Option<Self> {
        Self::from_ref(&RefKey::String(text.to_owned()))
    }

    /// A key for a factory row: `1`, or a fresh UUID / ULID.
    #[doc(hidden)]
    fn placeholder(fake: &mut laravel::model::Faker) -> Self;

    /// A key no row holds (`0`, the nil UUID, the zero ULID): what a query filters on for a
    /// reference of another key type, so it matches nothing (the keys have no `Default`).
    fn unmatched() -> Self;
}

impl ImportKey for i64 {
    fn from_ref(key: &RefKey) -> Option<Self> {
        key.as_int().filter(|id| *id > 0)
    }

    fn placeholder(_fake: &mut laravel::model::Faker) -> Self {
        1
    }

    fn unmatched() -> Self {
        0
    }
}

fn canonical<T: std::str::FromStr + std::fmt::Display>(key: &RefKey) -> Option<T> {
    let RefKey::String(text) = key else {
        return None;
    };
    let parsed: T = text.parse().ok()?;
    (parsed.to_string() == *text).then_some(parsed)
}

impl ImportKey for laravel::str::Uuid {
    fn from_ref(key: &RefKey) -> Option<Self> {
        canonical(key)
    }

    fn placeholder(fake: &mut laravel::model::Faker) -> Self {
        fake.uuid()
    }

    fn unmatched() -> Self {
        Self::nil()
    }
}

impl ImportKey for package_toolkit_for_rust_laravel::ulid::LowerUlid {
    fn from_ref(key: &RefKey) -> Option<Self> {
        canonical(key)
    }

    fn placeholder(fake: &mut laravel::model::Faker) -> Self {
        fake.ulid().into()
    }

    fn unmatched() -> Self {
        laravel::str::Ulid::from(0_u128).into()
    }
}

/// A factory key of type `K`.
pub(crate) fn placeholder<K: ImportKey>(fake: &mut laravel::model::Faker) -> K {
    K::placeholder(fake)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_read_only_in_their_canonical_positive_spelling() {
        assert_eq!(i64::from_ref(&RefKey::Int(7)), Some(7));
        assert_eq!(i64::from_text("7"), Some(7));
        for spelling in ["05", "+5", " 5", "5 ", "0", "-5", "", "abc", "9223372036854775808"] {
            assert_eq!(i64::from_text(spelling), None, "{spelling}");
        }
        assert_eq!(i64::from_ref(&RefKey::Int(0)), None);
    }

    #[test]
    fn uuids_and_ulids_are_read_only_in_their_stored_case() {
        type LowerUlid = package_toolkit_for_rust_laravel::ulid::LowerUlid;
        let lower = "0193b6a2-6f1e-7c3a-9d2b-4c5e6f708192";
        let read = laravel::str::Uuid::from_text(lower);
        assert_eq!(read.map(|id| id.to_string()).as_deref(), Some(lower));
        assert_eq!(laravel::str::Uuid::from_text(&lower.to_uppercase()), None);
        assert_eq!(laravel::str::Uuid::from_ref(&RefKey::Int(5)), None);
        let lower = "01hzy3m5q8v2n4k6r9t0w1x2y3";
        let read = LowerUlid::from_text(lower);
        assert_eq!(read.map(|id| id.to_string()).as_deref(), Some(lower));
        assert_eq!(LowerUlid::from_text(&lower.to_uppercase()), None);
    }

    #[test]
    fn the_build_names_its_key_types() {
        for named in [host_key_type(), record_key_type(), primary_key_type()] {
            assert!(matches!(named, "bigint" | "uuid" | "ulid"), "{named}");
        }
        assert_eq!(
            HostKey::from_ref(&RefKey::Int(5)).is_some(),
            host_key_type() == "bigint"
        );
        assert_eq!(
            RecordKey::from_ref(&RefKey::Int(5)).is_some(),
            record_key_type() == "bigint"
        );
        assert_eq!(ImportId::from_text("5").is_some(), primary_key_type() == "bigint");
    }
}
