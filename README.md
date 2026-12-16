<!-- roundly-hero:start -->
<p align="center">
  <a href="https://roundly-consulting.com/open-source/docs/imports-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=imports-for-rust-laravel">
    <img src="https://raw.githubusercontent.com/roundly-consulting/imports-for-rust-laravel/main/art/hero.png" alt="Imports for Rust Laravel — Roundly open source" width="100%">
  </a>
</p>
<!-- roundly-hero:end -->

<!-- roundly-badges:start -->
<p align="center">
  <a href="https://crates.io/crates/imports-for-rust-laravel"><img src="https://img.shields.io/crates/v/imports-for-rust-laravel?style=flat-square&label=release" alt="Latest release"></a>
  <a href="https://docs.rs/imports-for-rust-laravel"><img src="https://img.shields.io/docsrs/imports-for-rust-laravel?style=flat-square&label=docs.rs" alt="docs.rs"></a>
  <a href="https://github.com/roundly-consulting/imports-for-rust-laravel/actions/workflows/run-tests.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/imports-for-rust-laravel/run-tests.yml?branch=main&style=flat-square&label=tests" alt="Tests"></a>
  <a href="https://github.com/roundly-consulting/imports-for-rust-laravel/actions/workflows/lint.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/imports-for-rust-laravel/lint.yml?branch=main&style=flat-square&label=lint" alt="Lint"></a>
  <a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/donate-support%20our%20open%20source-F24E29?style=flat-square&logo=stripe&logoColor=white" alt="Donate"></a>
  <a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/patreon-become%20a%20patron-F96854?style=flat-square&logo=patreon&logoColor=white" alt="Patreon"></a>
  <a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=imports-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=flat-square&logo=bitcoin&logoColor=white" alt="Crypto"></a>
</p>
<!-- roundly-badges:end -->

# Imports for Rust Laravel

CSV and XLSX imports for Laravel Rust: downloadable templates, column mapping, a validated preview,
background commits and undo. Readers and the XLSX writer are built in, hardened against hostile files.

## Installation

Requires Rust 1.99 and Laravel Rust 0.3.

```bash
cargo add imports-for-rust-laravel
cargo add options-for-rust-laravel
```

The options crate stores saved mappings. `ModelRef` and `async_trait` are re-exported at the crate
root.
The crate's `sqlite`, `postgres` and `mysql` features are for standalone builds, tests and docs.rs
only: the host's own `laravel-rust` driver feature (`database-sqlite`, `database-postgres` or
`database-mysql`) completes the build.

## Usage

Describe one record type in an importer and register it with the provider:

```rust
use imports_for_rust_laravel::data::ImportSource;
use imports_for_rust_laravel::{
    Field, ImportContext, ImportOperation, ImportRow, ImportTarget, Importer, ImportsError, ImportsServiceProvider,
    ModelRef, NaturalKey, Ownership, RecordWrite, async_trait, imports,
};
use laravel::model::create;
use options_for_rust_laravel::OptionsServiceProvider;

// `Asset` is the host's own `#[model]` with `team_id`, `asset_tag` and `name` columns.
struct AssetsImporter;

#[async_trait]
impl Importer for AssetsImporter {
    fn key(&self) -> String { "assets".into() }
    fn ownership(&self) -> Ownership { Ownership::column("team_id") }
    fn target(&self) -> ImportTarget { ImportTarget::of::<Asset>() }
    fn natural_key(&self) -> Option<NaturalKey> { Some(NaturalKey::by(["asset_tag"])) }

    fn fields(&self) -> Vec<Field> {
        vec![
            Field::text("asset_tag").aliases(["tag", "inventory no"]),
            Field::text("name").required().max(120.0),
        ]
    }

    async fn authorize(&self, actor: Option<&ModelRef>, _owner: &ModelRef, _op: ImportOperation) -> bool {
        actor.is_some()
    }

    async fn create(&self, row: &ImportRow, context: &ImportContext) -> Result<RecordWrite, ImportsError> {
        let asset = create!(Asset {
            team_id: context.owner_id()?,
            asset_tag: row.text("asset_tag"),
            name: row.text("name").unwrap_or_default(),
        })
        .await?;
        Ok(RecordWrite::created(asset.id))
    }
}

providers.add(OptionsServiceProvider::new());
providers.add(ImportsServiceProvider::default().importer(AssetsImporter));
```

Then upload, preview, commit, and undo if needed:

```rust
let mut session = imports().await?.for_owner(ModelRef::of(&team)).by(Some(ModelRef::of(&user)))
    .upload("assets", ImportSource::path(path, Some("assets.csv"))).await?   // CSV or XLSX
    .preview(None).await?;   // ≤ 500 rows: checked now; larger files validate on the queue

session.counts().await?;               // valid 47 · invalid 2 · duplicates 1
let batch = session.commit().await?;   // a background job batch
batch.rollback().await?;               // later: removes the rows it created, unless edited since
```

<!-- roundly-docs:start -->
## Documentation

The full documentation (configuration, every feature and its API, and testing) lives on our
website: **[roundly-consulting.com/open-source/docs/imports-for-rust-laravel](https://roundly-consulting.com/open-source/docs/imports-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=imports-for-rust-laravel)**

Release notes are in [CHANGELOG.md](CHANGELOG.md). To contribute, see the
[contributing guide](https://github.com/roundly-consulting/.github/blob/main/CONTRIBUTING.md).
<!-- roundly-docs:end -->

<!-- roundly-support:start -->
## Support our work

This crate is free and open source, built and maintained by
[Roundly Consulting](https://roundly-consulting.com/open-source?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=imports-for-rust-laravel).
If it saves you time, please consider supporting our open-source work — a one-time donation, a
monthly pledge on Patreon or a crypto donation helps fund maintenance, new features and new
packages.

<a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/Donate-Support%20Roundly%20open%20source-F24E29?style=for-the-badge&logo=stripe&logoColor=white" alt="Donate to Roundly open source"></a>
<a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/Patreon-Become%20a%20patron-F96854?style=for-the-badge&logo=patreon&logoColor=white" alt="Become a patron on Patreon"></a>
<a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=imports-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/Crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=for-the-badge&logo=bitcoin&logoColor=white" alt="Donate crypto: BTC, ETH, BNB or SOL"></a>
<!-- roundly-support:end -->

## License

The MIT License (MIT). See [LICENSE.md](LICENSE.md).
