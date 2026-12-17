//! Internal support: digests, locales, temp directories.

pub(crate) mod clock;
pub(crate) mod commits;
pub(crate) mod digests;
pub(crate) mod doctor;
pub(crate) mod files;
pub(crate) mod json;
pub(crate) mod keys;
pub(crate) mod keyset;
pub(crate) mod labels;
pub(crate) mod ledger;
pub(crate) mod locales;
pub(crate) mod saved_mappings;
pub(crate) mod session_rows;
pub(crate) mod state;
pub(crate) mod temp;
pub(crate) mod tx;
pub(crate) mod working_copy;

/// A fresh ULID as PHP's `(string) Str::ulid()` prints it: upper case. File and temp directory
/// names use it, as the PHP twin's do (Laravel Rust 0.4's `laravel::str::Ulid` prints lower case).
pub(crate) fn ulid_text() -> String {
    laravel::str::ulid().to_string().to_ascii_uppercase()
}
