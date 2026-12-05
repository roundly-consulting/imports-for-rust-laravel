//! Rebuilds the crate when a migration is added, edited or renamed.

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
}
