//! Rebuilds when a migration changes, and names the three key axes the features pick (the PHP
//! twin's `key_type`, `record_key_type` and `primary_key_type`) as `user_keys`, `record_keys` and
//! `primary_ids` cfgs: `bigint`, `uuid` or `ulid`. Imported records follow the owner key type
//! unless their own feature says otherwise, as PHP's blank `record_key_type` follows `key_type`.

use std::env;

fn on(feature: &str) -> bool {
    env::var_os(format!("CARGO_FEATURE_{}", feature.to_uppercase().replace('-', "_"))).is_some()
}

/// The one type `features` (bigint, uuid, ulid) pick, or `None` when none is on.
fn picked(axis: &str, features: &[(&'static str, &'static str)]) -> Option<&'static str> {
    let chosen: Vec<&'static str> = features
        .iter()
        .filter(|(_, feature)| on(feature))
        .map(|(kind, _)| *kind)
        .collect();
    assert!(
        chosen.len() <= 1,
        "the {axis} key type is picked by one feature: enable one of {}, not several",
        features
            .iter()
            .map(|(_, feature)| format!("`{feature}`"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    chosen.first().copied()
}

fn emit(name: &str, value: &str) {
    println!("cargo::rustc-check-cfg=cfg({name}, values(\"bigint\", \"uuid\", \"ulid\"))");
    println!("cargo::rustc-cfg={name}=\"{value}\"");
}

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
    let user = picked("owner", &[("uuid", "uuid-keys"), ("ulid", "ulid-keys")]).unwrap_or("bigint");
    let record = picked(
        "record",
        &[
            ("bigint", "bigint-record-keys"),
            ("uuid", "uuid-record-keys"),
            ("ulid", "ulid-record-keys"),
        ],
    )
    .unwrap_or(user);
    emit("user_keys", user);
    emit("record_keys", record);
    emit(
        "primary_ids",
        picked("primary", &[("uuid", "uuid-ids"), ("ulid", "ulid-ids")]).unwrap_or("bigint"),
    );
}
