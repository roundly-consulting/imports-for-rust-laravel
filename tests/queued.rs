//! Queued previews and commits on the database queue: cancel, resume, the sweeper and pruning.

mod common;

use common::{Asset, r, team};
use imports_for_rust_laravel::events::{ImportChunkProcessed, ImportRollbackStarted};
use imports_for_rust_laravel::{BatchStatus, CellValue, CsvOptions, SessionStatus, SpreadsheetFactory, imports};
use laravel::event::Event;
use laravel::testing::prelude::*;

fn create() -> Application {
    common::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("IMPORTS_SYNC_THRESHOLD", "1")
        .with_env("IMPORTS_COMMIT_CHUNK_SIZE", "2")
        .create()
}

fn assets(count: usize) -> Vec<Vec<CellValue>> {
    (1..=count)
        .map(|index| {
            vec![
                CellValue::from(format!("AST-{index}")),
                CellValue::from(format!("Asset {index}")),
            ]
        })
        .collect()
}

async fn work(app: &Application) {
    app.command("queue:work --stop-when-empty").await.assert_successful();
}

#[laravel::test(app = create)]
async fn a_queued_commit_can_be_cancelled_and_resumed(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(5), &CsvOptions::default())?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload("assets", file.source()).await?.preview(None).await?;
    assert!(session.is_validating().await?);
    assert!(owner.running("assets").await?.is_none());
    let error = imports()
        .await?
        .session(&session.id().to_string())
        .await?
        .mode(imports_for_rust_laravel::DuplicateMode::Update)
        .await
        .expect_err("a validating session keeps its mode");
    assert_eq!(error.http_status(), 409, "{error}");
    work(&app).await;
    assert_eq!(session.status().await?, SessionStatus::Previewed);
    assert_eq!(session.progress().await?.percent, 100);

    let mut batch = session.commit().await?;
    assert!(batch.is_running().await?);
    assert_eq!(
        owner.running("assets").await?.map(|running| running.id()),
        Some(session.id())
    );
    assert_eq!(batch.progress().await?.processed, 0);
    // The queue batch is cancelled; the import finishes as cancelled once a worker sees it.
    let mut batch = batch.cancel().await?;
    assert_eq!(batch.status().await?, BatchStatus::Running);
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Cancelled);
    assert_eq!(Asset::query().count().await?, 0);

    let mut batch = batch.resume().await?;
    assert!(batch.is_running().await?);
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    assert!(batch.is_finished().await?);
    assert_eq!(Asset::query().count().await?, 5);
    assert_eq!(batch.records(None).await?.count().await?, 5);
    assert!(session.is_committed().await?);
    assert_eq!(session.batch().await?.map(|batch| batch.id()), Some(batch.id()));

    let mut batch = batch.rollback().await?;
    work(&app).await;
    assert!(batch.is_rolled_back().await?);
    Ok(())
}

#[laravel::test(app = create)]
async fn the_sweeper_fails_stuck_work_and_prune_clears_old_imports(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(3), &CsvOptions::default())?;
    let mut previewing = owner.upload("assets", file.source()).await?.preview(None).await?;
    let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(3), &CsvOptions::default())?;
    let committed = owner.upload("assets", file.source()).await?;
    // Nobody works the queue: both sit there until they go stale.
    app.travel(7.hours());
    let report = imports().await?.sweep().await?;
    assert_eq!(report.failed_previews, 1, "{report:?}");
    assert_eq!(previewing.status().await?, SessionStatus::PreviewFailed);

    app.travel(3.days());
    let report = imports().await?.sweep().await?;
    assert_eq!(report.expired, 2, "{report:?}");
    let _ = committed;
    Ok(())
}

fn create_with_history() -> Application {
    common::configure()
        .with_env("IMPORTS_HISTORY_RETENTION", "P60D")
        .create()
}

#[laravel::test(app = create_with_history)]
async fn prune_drops_files_then_history(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(3), &CsvOptions::default())?;
    let mut batch = owner
        .upload("assets", file.source())
        .await?
        .preview(None)
        .await?
        .commit()
        .await?;
    assert_eq!(batch.status().await?, BatchStatus::Completed);

    app.travel(31.days());
    let report = imports().await?.prune().await?;
    assert_eq!((report.files, report.sessions), (1, 0), "{report:?}");
    // The undo window closed long ago.
    assert!(!batch.can_rollback().await?);

    app.travel(30.days());
    let report = imports().await?.prune().await?;
    assert_eq!(
        (report.sessions, report.batches, report.records),
        (1, 1, 3),
        "{report:?}"
    );
    assert_eq!(Asset::query().count().await?, 3);
    Ok(())
}

fn create_once() -> Application {
    common::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("IMPORTS_COMMIT_CHUNK_SIZE", "2")
        .with_env("IMPORTS_COMMIT_TRIES", "1")
        .create()
}

fn rows_with(name_at_row_four: &str) -> Vec<Vec<CellValue>> {
    let mut rows = assets(6);
    // Data row 3 is spreadsheet row 4: the first row of the second chunk.
    rows[2][1] = CellValue::from(name_at_row_four);
    rows
}

#[laravel::test(app = create_once)]
async fn a_failed_import_resumes_from_the_next_chunk(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    common::flaky("flaky-resume", u32::MAX);
    let file = SpreadsheetFactory::csv(
        &["Asset tag", "Name"],
        &rows_with("flaky-resume"),
        &CsvOptions::default(),
    )?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut batch = owner
        .upload("assets", file.source())
        .await?
        .preview(None)
        .await?
        .commit()
        .await?;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Failed);
    assert_eq!(batch.model().chunks_completed, 1);
    assert_eq!(Asset::query().count().await?, 2);
    assert!(batch.can_rollback().await?);
    // A late duplicate of the failure callback changes nothing.
    assert!(owner.running("assets").await?.is_none());

    common::flaky("flaky-resume", 0);
    let mut batch = batch.resume().await?;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    assert_eq!(Asset::query().count().await?, 6);
    assert_eq!(batch.summary().await?.created, 6);
    let error = batch.resume().await.expect_err("a completed import resumes no more");
    assert_eq!(error.http_status(), 409, "{error}");
    Ok(())
}

fn create_retrying() -> Application {
    common::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("IMPORTS_COMMIT_CHUNK_SIZE", "2")
        .with_env("IMPORTS_COMMIT_TRIES", "3")
        .with_env("IMPORTS_COMMIT_BACKOFF", "0")
        .create()
}

#[laravel::test(app = create_retrying)]
async fn infrastructure_errors_retry_the_chunk(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    common::flaky("flaky-retry", 1);
    let file = SpreadsheetFactory::csv(
        &["Asset tag", "Name"],
        &rows_with("flaky-retry"),
        &CsvOptions::default(),
    )?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut batch = owner
        .upload("assets", file.source())
        .await?
        .preview(None)
        .await?
        .commit()
        .await?;
    work(&app).await;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    let summary = batch.summary().await?;
    assert_eq!((summary.created, summary.failed), (6, 0));
    Ok(())
}

#[laravel::test(app = create)]
async fn the_sweeper_fails_an_abandoned_commit_and_undo(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(4), &CsvOptions::default())?;
    let session = owner.upload("assets", file.source()).await?.preview(None).await?;
    work(&app).await;
    let mut batch = session.commit().await?;
    // Nobody works the queue: the commit makes no progress until it is abandoned.
    app.travel(7.hours());
    let report = imports().await?.sweep().await?;
    assert_eq!(report.failed_commits, 1, "{report:?}");
    assert_eq!(batch.status().await?, BatchStatus::Failed);
    assert!(owner.running("assets").await?.is_none());

    // The failed import resumes, finishes, then its undo is abandoned too.
    let mut batch = batch.resume().await?;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    let mut batch = batch.rollback().await?;
    app.travel(7.hours());
    let report = imports().await?.sweep().await?;
    assert_eq!(report.failed_rollbacks, 1, "{report:?}");
    assert!(!batch.is_rolled_back().await?);

    // The retried undo survives the late callbacks of the one it abandoned.
    let mut batch = batch.rollback().await?;
    work(&app).await;
    assert!(batch.is_rolled_back().await?);
    let report = batch.rollback_report().await?;
    // The workbench's assets soft-delete: the undo trashed all four.
    let active = Asset::query().filter(Asset::deleted_at.is_null()).count().await?;
    assert_eq!(active, 0, "{report:?}");
    Ok(())
}

#[laravel::test(app = create)]
async fn one_commit_per_owner_and_importer_runs_at_a_time(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let first = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(3), &CsvOptions::default())?;
    let second = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(3), &CsvOptions::default())?;
    let first = owner.upload("assets", first.source()).await?.preview(None).await?;
    let second = owner.upload("assets", second.source()).await?.preview(None).await?;
    work(&app).await;
    let running = first.commit().await?;
    let error = second.commit().await.expect_err("one at a time");
    assert!(
        matches!(&error, imports_for_rust_laravel::ImportsError::AlreadyRunning { running_session_id: Some(id) } if *id == running.model().session_id.to_string()),
        "{error:?}"
    );
    assert_eq!(error.http_status(), 409);
    work(&app).await;
    Ok(())
}

fn create_inline_queue() -> Application {
    common::configure()
        .with_env("IMPORTS_QUEUE_ENABLED", "false")
        .with_env("IMPORTS_SYNC_THRESHOLD", "1")
        .with_env("IMPORTS_COMMIT_CHUNK_SIZE", "2")
        .with_env("IMPORTS_COMMIT_TRIES", "3")
        .with_env("IMPORTS_COMMIT_BACKOFF", "0")
        .create()
}

#[laravel::test(app = create_inline_queue)]
async fn a_failed_chunk_fails_the_import_with_the_queue_off(_app: Application) -> laravel::Result<()> {
    // The sync connection never runs a released job again: the failure must fail the import.
    let (team, admin) = team("Acme").await?;
    common::flaky("flaky-inline", u32::MAX);
    let file = SpreadsheetFactory::csv(
        &["Asset tag", "Name"],
        &rows_with("flaky-inline"),
        &CsvOptions::default(),
    )?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload("assets", file.source()).await?.preview(None).await?;
    let mut batch = session.commit().await?;
    assert_eq!(batch.status().await?, BatchStatus::Failed);
    assert_ne!(session.status().await?, SessionStatus::Committing);
    assert!(owner.running("assets").await?.is_none());
    common::flaky("flaky-inline", 0);
    Ok(())
}

fn create_with_failing_listeners() -> Application {
    common::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("IMPORTS_SYNC_THRESHOLD", "1")
        .with_env("IMPORTS_COMMIT_CHUNK_SIZE", "2")
        .with_env("IMPORTS_COMMIT_TRIES", "1")
        .with_events(|events, _config| {
            events.listen(async |_event: Event<ImportChunkProcessed>| -> laravel::Result<()> {
                Err(laravel::Error::msg("the audit sink is down"))
            });
            events.listen(async |_event: Event<ImportRollbackStarted>| -> laravel::Result<()> {
                Err(laravel::Error::msg("the audit sink is down"))
            });
        })
        .create()
}

#[laravel::test(app = create_with_failing_listeners)]
async fn a_failing_listener_never_fails_committed_work(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(4), &CsvOptions::default())?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload("assets", file.source()).await?.preview(None).await?;
    work(&app).await;
    let mut batch = session.commit().await?;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    assert_eq!(Asset::query().count().await?, 4);

    let mut batch = batch.rollback().await?;
    work(&app).await;
    assert!(batch.is_rolled_back().await?);
    assert_ne!(session.status().await?, SessionStatus::RollingBack);
    let report = batch.rollback_report().await?.expect("a rollback report");
    assert_eq!(report.deleted, 4, "{report:?}");
    Ok(())
}

#[laravel::test(app = create)]
async fn a_cancelled_file_batch_can_be_resumed(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let files = vec![
        SpreadsheetFactory::file("a.txt", b"alpha").expect("a file"),
        SpreadsheetFactory::file("b.txt", b"beta").expect("a file"),
        SpreadsheetFactory::file("c.txt", b"gamma").expect("a file"),
    ];
    let mut session = owner
        .upload_files("documents", files, None)
        .await?
        .preview(None)
        .await?;
    work(&app).await;
    assert_eq!(session.status().await?, SessionStatus::Previewed);
    let batch = session.commit().await?;
    let mut batch = batch.cancel().await?;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Cancelled);

    // A file session's `file_path` is its entries directory: it is still there, so the resume runs.
    let mut batch = batch.resume().await?;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    assert_eq!(common::Document::query().count().await?, 3);
    Ok(())
}

/// MySQL commits the test's transaction (and drops its savepoints) at the first DDL statement, so
/// there the test that drops a table runs on a database of its own, without one.
fn create_for_ddl() -> Application {
    let url = std::env::var("DATABASE_URL").unwrap_or_default();
    if !url.starts_with("mysql") {
        return create();
    }
    let (base, database) = url.rsplit_once('/').unwrap_or((url.as_str(), "testing"));
    common::configure_without_refresh(common::provider())
        .with_env("DATABASE_URL", format!("{base}/{database}_imports_undo_ddl"))
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("IMPORTS_SYNC_THRESHOLD", "1")
        .with_env("IMPORTS_COMMIT_CHUNK_SIZE", "2")
        .create()
}

#[laravel::test(app = create_for_ddl)]
async fn an_undo_whose_jobs_cannot_be_queued_fails_at_once(app: Application) -> laravel::Result<()> {
    if std::env::var("DATABASE_URL").is_ok_and(|url| url.starts_with("mysql")) {
        app.command("migrate:fresh --force").await.assert_successful();
    }
    let (team, admin) = team("Acme").await?;
    let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &assets(3), &CsvOptions::default())?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload("assets", file.source()).await?.preview(None).await?;
    work(&app).await;
    let mut batch = session.commit().await?;
    work(&app).await;
    assert_eq!(batch.status().await?, BatchStatus::Completed);

    // The queue refuses the undo's job batch.
    laravel::db::default_connection()?.schema().drop("job_batches").await?;
    batch
        .clone()
        .rollback()
        .await
        .expect_err("the undo could not be queued");
    assert_eq!(session.status().await?, SessionStatus::RollbackFailed);
    let stored = imports_for_rust_laravel::models::ImportBatch::query()
        .find(batch.id())
        .await?
        .expect("the batch");
    assert_eq!(
        stored.rollback_status,
        Some(imports_for_rust_laravel::RollbackStatus::RollbackFailed)
    );
    assert!(owner.running("assets").await?.is_none());
    Ok(())
}
