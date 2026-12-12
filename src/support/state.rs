//! Session state: the pre-commit transitions (`SessionState`), the one-run-per-owner lock
//! (`ImportLock`), what can be done now (`Abilities`), the importer's `authorize()` (`Access`,
//! `Verdicts`) and the audit block every event carries (`Audits`).

use std::collections::HashMap;
use std::sync::Mutex;

use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};

use crate::data::{FileReference, ImportAudit, ImportCounts};
use crate::enums::{BatchStatus, ImportOperation, MappingSource, RollbackStatus, SessionStatus};
use crate::error::{ImportsError, StateProblem};
use crate::mapping::{ColumnMapping, MappingSuggestion};
use crate::models::{ImportBatch, ImportRowResult, ImportSession};
use crate::registry::Definition;
use crate::support::{clock, digests, locales, tx};
use crate::xlsx::CellReference;

/// The session, read again (trashed ones too); [`ImportsError::SessionNotFound`] when gone.
pub(crate) async fn fresh(id: crate::ImportId) -> Result<ImportSession, ImportsError> {
    ImportSession::query()
        .find(id)
        .await?
        .ok_or(ImportsError::SessionNotFound)
}

/// The batch, read again.
pub(crate) async fn fresh_batch(id: crate::ImportId) -> Result<ImportBatch, ImportsError> {
    ImportBatch::query().find(id).await?.ok_or(ImportsError::BatchNotFound)
}

/// Refuses a session past its commit.
pub(crate) fn assert_before_commit(session: &ImportSession) -> Result<(), ImportsError> {
    if session.status.is_before_commit() {
        Ok(())
    } else {
        Err(ImportsError::wrong_status(session.status))
    }
}

/// Runs a pre-commit transition's writes in one transaction, after reading the session row again
/// under its lock: it must still be before commit, hold no commit or undo lock and (with
/// `version`) still be on that preview version. With `reset_preview` the preview is dropped first.
pub(crate) async fn transition<T, F, Fut>(
    session: &mut ImportSession,
    version: Option<i64>,
    reset_preview: bool,
    write: F,
) -> Result<T, ImportsError>
where
    F: FnOnce(ImportSession) -> Fut,
    Fut: Future<Output = Result<(T, ImportSession), ImportsError>>,
{
    let id = session.id;
    let start = session.clone();
    let (value, written) = tx::transaction(|| async move {
        let current = ImportSession::query()
            .filter(ImportSession::id.eq(id))
            .lock_for_update()
            .first()
            .await?;
        let Some(current) = current
            .filter(|current| !current.is_trashed() && current.status.is_before_commit() && current.lock_key.is_none())
        else {
            let status = ImportSession::query()
                .find(id)
                .await?
                .map_or(start.status, |current| current.status);
            return Err(ImportsError::wrong_status(status));
        };
        if version.is_some_and(|version| version != current.preview_version) {
            return Err(ImportsError::State(StateProblem::StalePreview));
        }
        let mut session = start;
        if reset_preview {
            reset(&mut session, current.preview_version).await?;
        }
        write(session).await
    })
    .await?;
    *session = written;
    Ok(value)
}

async fn reset(session: &mut ImportSession, current: i64) -> Result<(), ImportsError> {
    let working_copy = session.working_copy_path.clone();
    let now = clock::now();
    update!(session {
        counts: json!([]),
        chunk_size: None::<i64>,
        chunk_offsets: None::<Value>,
        working_copy_path: None::<String>,
        processed_rows: 0_i64,
        progress: 0_i64,
        previewed_at: None::<laravel::time::Timestamp>,
        failure: None::<Value>,
        preview_version: session.preview_version.max(current) + 1,
        updated_at: Some(now),
    })
    .await?;
    ImportRowResult::query()
        .filter(ImportRowResult::session_id.eq(session.id))
        .delete()
        .await?;
    // Only once the reset is committed: a refused transition keeps the working copy.
    if let Some(path) = working_copy {
        let disk = session.file_disk.clone();
        // The reset is committed: a failing delete is reported, never the caller's error (PHP's
        // `Storage::delete` returns false).
        laravel::db::after_commit(move || async move {
            let deleted = match laravel::storage::disk(&disk) {
                Ok(disk) => disk.delete(&path).await.map(|_deleted| ()),
                Err(error) => Err(error),
            };
            if let Err(error) = deleted {
                laravel::report(error);
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

/// The fields a suggestion sets: mapped when complete, else waiting for a mapping.
pub(crate) fn suggestion_fields(
    suggestion: &MappingSuggestion,
) -> (Option<Value>, Option<MappingSource>, SessionStatus) {
    if suggestion.is_complete() {
        (
            Some(suggestion.to_mapping().to_json()),
            Some(if suggestion.saved_mapping.is_some() {
                MappingSource::Saved
            } else {
                MappingSource::Suggested
            }),
            SessionStatus::Mapped,
        )
    } else {
        (None, None, SessionStatus::NeedsMapping)
    }
}

/// The session's mapping.
pub(crate) fn mapping(session: &ImportSession) -> ColumnMapping {
    session.mapping.as_ref().map_or_default(ColumnMapping::from_json)
}

/// The headers as shown: an unnamed column reads "Column C" in `locale` (the session's).
pub(crate) fn display_headers(session: &ImportSession, locale: Option<&str>) -> Vec<String> {
    let locale = locale.unwrap_or(&session.locale);
    session
        .header_cells()
        .into_iter()
        .enumerate()
        .map(|(index, header)| match header {
            Some(header) if !header.is_empty() => header,
            _ => locales::line(
                "imports::templates.column",
                &[("column", &CellReference::letters(index))],
                locale,
            ),
        })
        .collect()
}

/// Takes the run lock and moves the status in one conditional update.
pub(crate) async fn acquire(
    session: &mut ImportSession,
    from: &[SessionStatus],
    to: SessionStatus,
    version: Option<i64>,
) -> Result<(), ImportsError> {
    let key = digests::lock_key(&session.importer, &session.owner());
    let now = clock::now();
    let id = session.id;
    let mut query = ImportSession::query()
        .filter(ImportSession::id.eq(id))
        .filter(ImportSession::status.is_in(from.to_vec()))
        .filter(ImportSession::lock_key.is_null());
    if let Some(version) = version {
        query = query.filter(ImportSession::preview_version.eq(version));
    }
    let lock = key.clone();
    let updated = tx::transaction(|| async move {
        update!(query {
            lock_key: Some(lock),
            status: to,
            last_progress_at: Some(now),
            updated_at: Some(now),
        })
        .await
        .map_err(ImportsError::from)
    })
    .await;
    let updated = match updated {
        Ok(updated) => updated,
        Err(ImportsError::Framework(error)) if laravel::db::is_unique_violation(&error) => {
            let running = ImportSession::query()
                .filter(ImportSession::lock_key.eq(key.clone()))
                .first()
                .await?
                .map(|running| running.id);
            return Err(ImportsError::AlreadyRunning {
                running_session_id: running.map(|id| id.to_string()),
            });
        }
        Err(error) => return Err(error),
    };
    if updated == 0 {
        let fresh = ImportSession::query().find(id).await?;
        if let Some(fresh) = &fresh
            && fresh.lock_key.as_deref() == Some(key.as_str())
            && fresh.status != to
        {
            return Err(ImportsError::AlreadyRunning {
                running_session_id: Some(fresh.id.to_string()),
            });
        }
        let running = ImportSession::query()
            .filter(ImportSession::lock_key.eq(key.clone()))
            .filter(ImportSession::id.ne(id))
            .first()
            .await?;
        if let Some(running) = running {
            return Err(ImportsError::AlreadyRunning {
                running_session_id: Some(running.id.to_string()),
            });
        }
        return Err(match &fresh {
            Some(fresh)
                if version.is_some_and(|version| version != fresh.preview_version) && from.contains(&fresh.status) =>
            {
                ImportsError::State(StateProblem::StalePreview)
            }
            _ => ImportsError::wrong_status(fresh.as_ref().map_or(session.status, |fresh| fresh.status)),
        });
    }
    *session = fresh(id).await?;
    Ok(())
}

/// Releases the run lock.
pub(crate) async fn release(session_id: crate::ImportId) -> Result<(), ImportsError> {
    update!(ImportSession::query().filter(ImportSession::id.eq(session_id)) {
        lock_key: None::<String>,
    })
    .await?;
    Ok(())
}

/// Whether the session can be committed now.
pub(crate) fn can_commit(session: &ImportSession) -> bool {
    session.status == SessionStatus::Previewed && !expired(session)
}

/// Whether the session expired.
pub(crate) fn expired(session: &ImportSession) -> bool {
    session.expires_at.is_some_and(|expires| expires < clock::now())
}

/// Whether the batch can be undone now.
pub(crate) fn can_rollback(batch: &ImportBatch) -> bool {
    rollback_status_allows(batch) && undo_window_open(batch)
}

/// A finished run with no undo yet, or one whose undo failed.
pub(crate) fn rollback_status_allows(batch: &ImportBatch) -> bool {
    matches!(
        batch.status,
        BatchStatus::Completed | BatchStatus::Failed | BatchStatus::Cancelled
    ) && matches!(batch.rollback_status, None | Some(RollbackStatus::RollbackFailed))
}

/// Whether the undo window is still open.
pub(crate) fn undo_window_open(batch: &ImportBatch) -> bool {
    batch.undo_until.is_some_and(|until| clock::now() < until)
}

/// Refuses `operation` unless the importer allows it.
pub(crate) async fn check(
    definition: &Definition,
    actor: Option<&ModelRef>,
    owner: &ModelRef,
    operation: ImportOperation,
) -> Result<(), ImportsError> {
    if definition.authorize(actor, owner, operation).await {
        Ok(())
    } else {
        Err(unauthorized(operation))
    }
}

pub(crate) fn unauthorized(operation: ImportOperation) -> ImportsError {
    ImportsError::Unauthorized {
        operation: operation.as_str().to_owned(),
    }
}

/// The verdicts one handle already got, per operation: a polling loop asks the host once.
#[derive(Debug, Default)]
pub(crate) struct Verdicts(Mutex<HashMap<ImportOperation, bool>>);

impl Clone for Verdicts {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.0.lock().map_or_default(|map| map.clone())))
    }
}

impl Verdicts {
    pub(crate) async fn check(
        &self,
        definition: &Definition,
        actor: Option<&ModelRef>,
        owner: &ModelRef,
        operation: ImportOperation,
    ) -> Result<(), ImportsError> {
        let cached = self.0.lock().ok().and_then(|map| map.get(&operation).copied());
        let allowed = if let Some(allowed) = cached {
            allowed
        } else {
            let allowed = definition.authorize(actor, owner, operation).await;
            if let Ok(mut map) = self.0.lock() {
                map.insert(operation, allowed);
            }
            allowed
        };
        if allowed { Ok(()) } else { Err(unauthorized(operation)) }
    }
}

/// The audit block of an event.
pub(crate) fn audit(session: &ImportSession, batch: Option<&ImportBatch>, actor: Option<&ModelRef>) -> ImportAudit {
    ImportAudit {
        session_id: session.id,
        batch_id: batch.map(|batch| batch.id),
        importer: session.importer.clone(),
        owner: session.owner(),
        actor: actor.cloned(),
        file: file(session),
        counts: ImportCounts::from_json(&session.counts),
        at: clock::now(),
    }
}

/// The session's file.
pub(crate) fn file(session: &ImportSession) -> FileReference {
    FileReference {
        disk: session.file_disk.clone(),
        path: session.file_path.clone(),
        original_name: session.file_name.clone(),
        size: session.file_size,
        sha256: session.file_sha256.clone(),
        format: session.format,
    }
}
