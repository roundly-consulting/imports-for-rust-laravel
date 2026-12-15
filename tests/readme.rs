//! The README's usage example, as written.

#![allow(missing_docs)]
// The README's example is integer-keyed, as written.
#![cfg(all(user_keys = "bigint", record_keys = "bigint"))]

mod common;

use common::{Team, User, team};
use imports_for_rust_laravel::BatchStatus;
// The README's imports, as written.
use imports_for_rust_laravel::data::ImportSource;
use imports_for_rust_laravel::{
    Field, ImportContext, ImportOperation, ImportRow, ImportTarget, Importer, ImportsError, ImportsServiceProvider,
    ModelRef, NaturalKey, Ownership, RecordWrite, async_trait, imports,
};
use laravel::model::create;
use laravel::model::model;
// The README's `use options_for_rust_laravel::OptionsServiceProvider;` feeds its provider lines,
// which `common::configure_with` stands in for.
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

#[model(table = "assets", morph = "Asset")]
pub struct Asset {
    pub id: i64,
    pub team_id: i64,
    pub asset_tag: Option<String>,
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

struct AssetsImporter;

#[async_trait]
impl Importer for AssetsImporter {
    fn key(&self) -> String {
        "assets".into()
    }
    fn ownership(&self) -> Ownership {
        Ownership::column("team_id")
    }
    fn target(&self) -> ImportTarget {
        ImportTarget::of::<Asset>()
    }
    fn natural_key(&self) -> Option<NaturalKey> {
        Some(NaturalKey::by(["asset_tag"]))
    }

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

fn create() -> Application {
    // `configure_with` adds `OptionsServiceProvider` and the provider, as the README does.
    common::configure_with(ImportsServiceProvider::default().importer(AssetsImporter)).create()
}

async fn run(team: &Team, user: &User, path: String) -> Result<BatchStatus, ImportsError> {
    let mut session = imports()
        .await?
        .for_owner(ModelRef::of(team))
        .by(Some(ModelRef::of(user)))
        .upload("assets", ImportSource::path(path, Some("assets.csv")))
        .await? // CSV or XLSX
        .preview(None)
        .await?; // ≤ 500 rows: checked now; larger files validate on the queue

    let counts = session.counts().await?; // valid 47 · invalid 2 · duplicates 1
    assert_eq!((counts.valid, counts.invalid), (2, 1));
    let batch = session.commit().await?; // a background job batch
    assert_eq!(Asset::query().count().await?, 2);
    let mut batch = batch.rollback().await?; // later: removes the rows it created, unless edited since
    batch.status().await
}

#[laravel::test(app = create)]
async fn the_readme_example_runs(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, user) = team("Acme").await?;
    let path = std::env::temp_dir().join(format!("imports-readme-{}.csv", std::process::id()));
    tokio::fs::write(&path, "Tag,Name\nAST-1,Laptop\nAST-2,Phone\nAST-3,\n").await?;
    let status = run(&team, &user, path.to_string_lossy().into_owned()).await;
    let _ = tokio::fs::remove_file(&path).await;
    assert_eq!(status?, BatchStatus::Completed);
    assert_eq!(Asset::query().count().await?, 0);
    Ok(())
}
