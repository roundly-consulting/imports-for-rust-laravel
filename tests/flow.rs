//! The whole flow: upload, map, preview, commit, summary, undo.

mod common;

use common::{Asset, r, team};
use imports_for_rust_laravel::data::RowFilter;
use imports_for_rust_laravel::{
    BatchStatus, CellValue, CsvOptions, DuplicateMode, HasImportSource, SessionStatus, SpreadsheetFactory, XlsxOptions,
    imports,
};
use laravel::model::create;
use laravel::testing::prelude::*;

fn text(value: &str) -> CellValue {
    CellValue::from(value)
}

#[laravel::test(app = common::create)]
async fn a_csv_goes_from_upload_to_undo(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let file = SpreadsheetFactory::csv(
        &["Asset tag", "Name", "Status", "Price"],
        &[
            vec![text("AST-1"), text("Laptop"), text("active"), text("1299.00")],
            vec![text("AST-2"), text("Phone"), text("retired"), text("")],
            vec![text("AST-3"), text(""), text("active"), text("5")],
        ],
        &CsvOptions::default(),
    )?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload("assets", file.source()).await?;
    assert_eq!(session.status().await?, SessionStatus::Mapped);
    let suggestion = session.suggest_mapping().await?;
    assert!(suggestion.is_complete(), "{suggestion:?}");

    let mut session = session.preview(None).await?;
    assert!(session.is_previewed().await?);
    let counts = session.counts().await?;
    assert_eq!((counts.total, counts.valid, counts.invalid), (3, 2, 1));
    let invalid = session.rows(Some(RowFilter::invalid())).await?.get().await?;
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0].row_number, 4);
    assert_eq!(invalid[0].errors[0].field.as_deref(), Some("name"));

    let mut batch = session.commit().await?;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    let summary = batch.summary().await?;
    assert_eq!((summary.created, summary.invalid), (2, 1));
    let assets = Asset::query().filter(Asset::team_id.eq(team.id)).get().await?;
    assert_eq!(assets.len(), 2);
    assert!(assets[0].was_imported().await?);
    assert_eq!(assets[0].import_batch().await?.map(|batch| batch.id), Some(batch.id()));
    assert_eq!(
        Asset::query().filter(Asset::imported_in(batch.model())).count().await?,
        2
    );

    assert!(batch.can_rollback().await?);
    let mut batch = batch.rollback().await?;
    assert!(batch.is_rolled_back().await?);
    let report = batch.rollback_report().await?.expect("a report");
    assert_eq!(report.deleted, 2);
    assert_eq!(
        Asset::query()
            .filter(Asset::team_id.eq(team.id))
            .filter(Asset::deleted_at.is_null())
            .count()
            .await?,
        0
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_xlsx_updates_matched_records(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    create!(Asset {
        team_id: team.id,
        asset_tag: Some("AST-1".to_owned()),
        name: "Old laptop".to_owned(),
        status: "active".to_owned(),
        insured: false,
    })
    .await?;
    let file = SpreadsheetFactory::xlsx(
        &["Asset tag", "Name", "Status"],
        &[
            vec![text("AST-1"), text("New laptop"), text("repair")],
            vec![text("AST-9"), text("Monitor"), text("active")],
        ],
        &XlsxOptions::default(),
    )?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner
        .upload("assets", file.source())
        .await?
        .mode(DuplicateMode::Update)
        .await?;
    let mut session = session.preview(None).await?;
    let preview = session.preview_data().await?;
    assert_eq!((preview.counts.creates, preview.counts.updates), (1, 1));
    assert!(preview.update_notice.is_some());
    let updates = session.rows(Some(RowFilter::updates())).await?.get().await?;
    assert_eq!(updates.len(), 1);
    let mut batch = session.commit().await?;
    let summary = batch.summary().await?;
    assert_eq!((summary.created, summary.updated), (1, 1));
    let laptop = Asset::query()
        .filter(Asset::asset_tag.eq("AST-1".to_owned()))
        .first()
        .await?
        .expect("the asset");
    assert_eq!(laptop.name, "New laptop");
    Ok(())
}

fn tmp_root() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("imports-tmp-path-{}", std::process::id()))
}

fn create_with_tmp_path() -> Application {
    common::configure()
        .with_env("IMPORTS_TMP_PATH", tmp_root().to_string_lossy().into_owned())
        .create()
}

#[laravel::test(app = create_with_tmp_path)]
async fn blocking_work_keeps_the_application_settings(_app: Application) -> laravel::Result<()> {
    // The template is written on the blocking pool: its temp folder must honour IMPORTS_TMP_PATH.
    let _ = std::fs::remove_dir_all(tmp_root());
    let _ = team("Acme").await?;
    let template = imports()
        .await?
        .template("assets", Some(imports_for_rust_laravel::TemplateFormat::Xlsx), None)
        .await?;
    assert!(tmp_root().is_dir(), "no {}", tmp_root().display());
    drop(template);
    let _ = std::fs::remove_dir_all(tmp_root());
    Ok(())
}
