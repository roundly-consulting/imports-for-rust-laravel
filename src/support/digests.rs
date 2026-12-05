//! SHA-256 digests through crypto-for-rust-laravel (PHP `Digests`).

use crypto_for_rust_laravel::crypto;
use crypto_for_rust_laravel::hash::HashAlgorithm;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};

/// The hex SHA-256 of `data`.
pub(crate) fn hex(data: impl AsRef<[u8]>) -> String {
    crypto().digest(HashAlgorithm::Sha256).hex(data)
}

/// The raw SHA-256 of `data` (32 bytes).
pub(crate) fn raw(data: impl AsRef<[u8]>) -> Vec<u8> {
    crypto().digest(HashAlgorithm::Sha256).raw(data)
}

/// A key as PHP's `(string)` cast writes it.
pub(crate) fn key_string(key: &RefKey) -> String {
    key.to_string()
}

/// The digest that stands for an owner (`morph \x1f key`).
pub(crate) fn owner(owner: &ModelRef) -> String {
    hex(format!("{}\u{1f}{}", owner.kind, key_string(&owner.id)))
}

/// The unique lock key of an importer for an owner.
pub(crate) fn lock_key(importer: &str, owner: &ModelRef) -> String {
    hex(format!(
        "lock\u{1f}{importer}\u{1f}{}\u{1f}{}",
        owner.kind,
        key_string(&owner.id)
    ))
}

/// The hex SHA-256 of a local file, read in chunks.
pub(crate) async fn file(path: &std::path::Path) -> Result<String, crate::error::ImportsError> {
    crypto()
        .digest(HashAlgorithm::Sha256)
        .file(path, None)
        .await
        .map_err(|_| crate::error::FileRejection::new(crate::enums::RejectionReason::Unreadable).into())
}
