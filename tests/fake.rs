//! `ImportsFake`: every operation is recorded and still runs; the assertions read the record.

mod common;

use std::sync::Arc;

use common::{r, team};
use imports_for_rust_laravel::{
    CellValue, CsvOptions, DuplicateMode, ImportsApi, ImportsFake, Operation, SpreadsheetFactory, TemplateFormat,
    imports,
};
use laravel::testing::prelude::*;

fn csv() -> imports_for_rust_laravel::data::ImportSource {
    SpreadsheetFactory::csv(
        &["Asset tag", "Name"],
        &[vec![CellValue::from("AST-1"), CellValue::from("Laptop")]],
        &CsvOptions::default(),
    )
    .expect("a file")
    .source()
}

fn panics(check: impl FnOnce() + std::panic::UnwindSafe) -> String {
    let error = std::panic::catch_unwind(check).expect_err("the assertion fails");
    error
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| error.downcast_ref::<&str>().map(|text| (*text).to_owned()))
        .unwrap_or_default()
}

#[laravel::test(app = common::create)]
async fn the_fake_records_the_whole_flow(app: Application) -> laravel::Result<()> {
    let fake = Arc::new(ImportsFake::new());
    app.swap_as(fake.clone() as Arc<dyn ImportsApi>);
    fake.assert_nothing_happened();

    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner.upload("assets", csv()).await?;
    let session = session.use_header_row(1).await?;
    let session = session.map([("Asset tag", "asset_tag"), ("Name", "name")]).await?;
    let session = session.save_mapping("Default").await?;
    let session = session.mode(DuplicateMode::Update).await?;
    let session = session.preview(None).await?;
    session.error_report(TemplateFormat::Csv, None).await?;
    let batch = session.commit().await?;
    let batch = batch.rollback().await?;
    owner.mappings("assets").delete("Default").await?;
    imports()
        .await?
        .template("assets", Some(TemplateFormat::Xlsx), Some("sk"))
        .await?;
    imports().await?.prune().await?;
    imports().await?.sweep().await?;

    fake.assert_uploaded(Some("assets"), Some(&|session| session.importer == "assets"));
    fake.assert_source_configured(None);
    fake.assert_mapped(None);
    fake.assert_mapping_saved(Some("Default"));
    fake.assert_mapping_deleted(Some("Default"));
    fake.assert_mode_chosen(Some(DuplicateMode::Update), None);
    fake.assert_previewed(None);
    fake.assert_error_report_built(None);
    fake.assert_committed(Some("assets"), Some(&|committed| committed.id == batch.id()));
    fake.assert_rolled_back(None);
    fake.assert_template_built(Some("assets"), Some(TemplateFormat::Xlsx), Some("sk"));
    fake.assert_pruned();
    fake.assert_swept();
    fake.assert_nothing_cancelled();
    fake.assert_nothing_resumed();
    fake.assert_nothing_discarded();
    fake.assert_no_files_uploaded();
    assert_eq!(fake.recorded(Some(Operation::Upload)).len(), 1);

    let message = panics(|| fake.assert_nothing_happened());
    assert!(message.starts_with("Expected no import operation"), "{message}");
    let message = panics(|| fake.assert_cancelled(None));
    assert!(message.contains("cancelled"), "{message}");
    let message = panics(|| fake.assert_nothing_uploaded());
    assert!(message.contains("uploaded"), "{message}");
    let message = panics(|| fake.assert_mapping_saved(Some("Other")));
    assert!(message.contains("Other"), "{message}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn without_running_skips_the_returnless_operations(app: Application) -> laravel::Result<()> {
    let fake = Arc::new(ImportsFake::new().without_running(true));
    app.swap_as(fake.clone() as Arc<dyn ImportsApi>);
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner.upload("assets", csv()).await?;
    let id = session.id();
    let session = session.discard().await?;
    fake.assert_discarded(Some(&|discarded| discarded.id == id));
    // The discard was recorded, not run: the session is still there to preview.
    assert!(session.model().status.is_before_commit());
    imports().await?.prune().await?;
    fake.assert_pruned();
    fake.assert_nothing_committed();
    fake.assert_not_swept();
    fake.assert_nothing_previewed();
    fake.assert_nothing_mapped();
    fake.assert_no_mapping_saved();
    fake.assert_no_mapping_deleted();
    fake.assert_no_mode_chosen();
    fake.assert_no_source_configured();
    fake.assert_no_template_built();
    fake.assert_no_error_report_built();
    fake.assert_nothing_rolled_back();
    Ok(())
}

#[test]
fn a_fresh_fake_has_not_pruned() {
    let fake = ImportsFake::new();
    fake.assert_not_pruned();
    let message = panics(|| fake.assert_pruned());
    assert!(message.contains("prune"), "{message}");
    let message = panics(|| fake.assert_swept());
    assert!(message.contains("swe"), "{message}");
}

#[laravel::test(app = common::create)]
async fn the_fake_records_nothing_when_the_call_fails(app: Application) -> laravel::Result<()> {
    let fake = Arc::new(ImportsFake::new());
    app.swap_as(fake.clone() as Arc<dyn ImportsApi>);
    let (team, admin) = team("Acme").await?;
    let stranger = imports_for_rust_laravel::ModelRef::new("User", 999_999);

    imports()
        .await?
        .for_owner(r(&team))
        .by(Some(stranger))
        .upload("assets", csv())
        .await
        .expect_err("a refused actor");
    imports()
        .await?
        .template("nope", None, None)
        .await
        .expect_err("an unknown importer");
    let session = imports()
        .await?
        .for_owner(r(&team))
        .by(Some(r(&admin)))
        .upload("assets", csv())
        .await?;
    session.clone().commit().await.expect_err("not previewed yet");

    assert_eq!(fake.recorded(None).len(), 1, "only the upload that ran");
    fake.assert_nothing_committed();
    fake.assert_no_template_built();
    Ok(())
}
