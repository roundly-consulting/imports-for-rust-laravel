//! The models, their factories and the package's model helpers.

mod common;

use common::{r, team};
use imports_for_rust_laravel::models::{ImportBatch, ImportRowResult, ImportSession, ImportedRecord};
use imports_for_rust_laravel::{ImportsError, SessionStatus, imports};
use laravel::testing::prelude::*;

#[laravel::test(app = common::create)]
async fn every_model_has_a_factory(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, _) = team("Acme").await?;
    let session: ImportSession = ImportSession::factory()
        .owner(&r(&team))
        .status(SessionStatus::Mapped)
        .create()
        .await?;
    assert_eq!((session.owner(), session.status), (r(&team), SessionStatus::Mapped));
    assert!(session.actor().is_none());
    let batch: ImportBatch = ImportBatch::factory().create().await?;
    assert!(batch.actor().is_none());
    let row: ImportRowResult = ImportRowResult::factory().create().await?;
    assert!(row.row_number > 0);
    let record: ImportedRecord = ImportedRecord::factory().in_batch(&batch).create().await?;
    assert_eq!(record.batch_id, batch.id);
    assert_eq!(record.record().kind, record.record_type);

    // A session of another owner, looked up through this owner: not found.
    let error = imports()
        .await?
        .for_owner(r(&team))
        .session(&ImportSession::factory().create().await?.id.to_string())
        .await
        .expect_err("another owner's session");
    assert!(matches!(error, ImportsError::SessionNotFound), "{error:?}");
    let error = imports().await?.session("not-a-key").await.expect_err("a bad key");
    assert!(matches!(error, ImportsError::SessionNotFound), "{error:?}");
    let error = imports().await?.batch("999").await.expect_err("no batch");
    assert!(matches!(error, ImportsError::BatchNotFound), "{error:?}");
    let found = imports().await?.session(&session.id.to_string()).await?;
    assert_eq!(found.id(), session.id);
    let found = imports().await?.batch(&batch.id.to_string()).await?;
    assert_eq!(found.id(), batch.id);
    Ok(())
}
