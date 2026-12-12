use laravel::model::update;
use serde_json::{Value, json};

use crate::config::ImportsConfig;
use crate::data::SweepReport;
use crate::enums::SessionStatus;
use crate::error::ImportsError;
use crate::events::{ImportExpired, ImportPreviewFailed};
use crate::jobs::ValidatePreviewJob;
use crate::models::{ImportBatch, ImportRowResult, ImportSession};
use crate::support::{clock, files, state, temp};

/// The every-few-minutes housekeeping (`imports:sweep`): uncommitted sessions past
/// `expire_after` expire and lose their file; a commit or undo that stopped making progress is
/// failed and its lock released (after `stale_after` when its job batch is finished, cancelled,
/// failed or gone, and after `abandon_after` whatever the batch says); orphaned temp directories
/// go.
#[derive(Debug, Clone, Copy, Default)]
pub struct SweepImports;

/// What `release` did with a stuck session.
enum Released {
    Commit,
    Rollback,
}

impl SweepImports {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// An invalid duration setting or a failing database. One broken session is reported and
    /// skipped, never fatal.
    pub async fn execute(&self) -> Result<SweepReport, ImportsError> {
        let config = ImportsConfig::current();
        let now = clock::now();
        let mut report = SweepReport::default();
        let mut last: Option<crate::ImportId> = None;
        loop {
            let sessions = match last {
                Some(last) => ImportSession::not_trashed().filter(ImportSession::id.gt(last)),
                None => ImportSession::not_trashed(),
            };
            let sessions = sessions
                .filter(ImportSession::status.is_in(SessionStatus::BEFORE_COMMIT.to_vec()))
                .filter(ImportSession::expires_at.lt(now))
                .order_by(ImportSession::id)
                .limit(200)
                .get()
                .await?;
            let Some(tail) = sessions.last() else {
                break;
            };
            crate::support::keyset::advanced(
                "import_sessions",
                last.as_ref(),
                sessions.iter().map(|session| &session.id),
            )?;
            last = Some(tail.id);
            for session in sessions {
                if guarded(expire(session)).await == Some(true) {
                    report.expired += 1;
                }
            }
        }
        let stale = clock::subtract(now, config.stale_after()?);
        let abandoned = clock::subtract(now, config.abandon_after()?);
        let stuck = ImportSession::not_trashed()
            .filter(ImportSession::status.is_in([SessionStatus::Committing, SessionStatus::RollingBack]))
            .filter(ImportSession::last_progress_at.is_null() | ImportSession::last_progress_at.lt(stale))
            .get()
            .await?;
        for session in stuck {
            match guarded(release(session, abandoned)).await.flatten() {
                Some(Released::Commit) => report.failed_commits += 1,
                Some(Released::Rollback) => report.failed_rollbacks += 1,
                None => {}
            }
        }
        let validating = ImportSession::not_trashed()
            .filter(ImportSession::status.eq(SessionStatus::Validating))
            .filter(ImportSession::last_progress_at.is_null() | ImportSession::last_progress_at.lt(stale))
            .get()
            .await?;
        for session in validating {
            let abandon = session.last_progress_at.is_none_or(|progress| progress < abandoned);
            if !abandon && validation_pending(&session).await {
                continue;
            }
            if guarded(fail_preview(session)).await == Some(true) {
                report.failed_previews += 1;
            }
        }
        report.temp_directories = i64::try_from(temp::sweep(config.tmp_ttl()?)).unwrap_or(i64::MAX);
        Ok(report)
    }
}

/// One session's housekeeping: an error is reported and the sweep carries on.
async fn guarded<T>(work: impl Future<Output = Result<T, ImportsError>>) -> Option<T> {
    match Box::pin(work).await {
        Ok(value) => Some(value),
        Err(error) => {
            laravel::report(error);
            None
        }
    }
}

/// Expires an uncommitted session (unless a commit took it after the query read it), and only
/// then deletes its files.
async fn expire(mut session: ImportSession) -> Result<bool, ImportsError> {
    let (disk, path, working_copy) = (
        session.file_disk.clone(),
        session.file_path.clone(),
        session.working_copy_path.clone(),
    );
    let transitioned = state::transition(&mut session, None, false, |mut session| async move {
        ImportRowResult::query()
            .filter(ImportRowResult::session_id.eq(session.id))
            .delete()
            .await?;
        let now = clock::now();
        update!(session {
            status: SessionStatus::Expired,
            preview_version: session.preview_version + 1,
            working_copy_path: None::<String>,
            file_pruned_at: Some(now),
            updated_at: Some(now),
        })
        .await?;
        Ok(((), session))
    })
    .await;
    match transitioned {
        Ok(()) => {}
        Err(ImportsError::State(_)) => return Ok(false),
        Err(error) => return Err(error),
    }
    if let Err(error) = files::delete_paths(&disk, &path, working_copy.as_deref()).await {
        laravel::report(error);
    }
    ImportExpired {
        audit: state::audit(&session, None, None),
    }
    .dispatch()
    .await?;
    Ok(true)
}

/// Fails a stuck commit or undo once its job batch is dead or it is abandoned. An undo's batch
/// allows failures, so a failed chunk isn't the end of it while the others still run.
async fn release(
    session: ImportSession,
    abandoned: laravel::time::Timestamp,
) -> Result<Option<Released>, ImportsError> {
    let batch = ImportBatch::query()
        .filter(ImportBatch::session_id.eq(session.id))
        .first()
        .await?;
    let Some(batch) = batch else {
        update!(ImportSession::query().filter(ImportSession::id.eq(session.id)) {
            status: SessionStatus::Failed,
            lock_key: None::<String>,
        })
        .await?;
        return Ok(Some(Released::Commit));
    };
    let rolling_back = session.status == SessionStatus::RollingBack;
    let id = if rolling_back {
        &batch.rollback_batch_id
    } else {
        &batch.laravel_batch_id
    };
    let found = match id.as_deref().and_then(|id| id.parse::<laravel::queue::BatchId>().ok()) {
        Some(id) => laravel::queue::find_batch(id).await?,
        None => None,
    };
    let dead = found
        .as_ref()
        .is_none_or(|found| found.is_finished() || found.is_cancelled() || (!rolling_back && found.has_failures()));
    let abandon = session.last_progress_at.is_none_or(|progress| progress < abandoned);
    if !dead && !abandon {
        return Ok(None);
    }
    if rolling_back {
        super::finish_rollback::FinishRollback::new()
            .execute(batch.id, Some("abandoned"))
            .await?;
        return Ok(Some(Released::Rollback));
    }
    super::fail_import::FailImport::new()
        .execute(batch.id, "abandoned", None)
        .await?;
    Ok(Some(Released::Commit))
}

/// Whether the session's validation job is still queued or running: its unique lock is held
/// until it finishes, so a lock this probe can take means no job is coming.
async fn validation_pending(session: &ImportSession) -> bool {
    let Ok(lock) = ValidatePreviewJob::lock(session.id, session.preview_version) else {
        return true;
    };
    match lock.acquire().await {
        Ok(true) => {
            let _ = lock.release().await;
            false
        }
        _ => true,
    }
}

/// `preview_failed` (reason `abandoned`) with the preview version bumped, so a late job is a
/// compare-and-set no-op.
async fn fail_preview(session: ImportSession) -> Result<bool, ImportsError> {
    let now = clock::now();
    let failed = update!(ImportSession::query()
        .filter(ImportSession::id.eq(session.id))
        .filter(ImportSession::status.eq(SessionStatus::Validating))
        .filter(ImportSession::preview_version.eq(session.preview_version)) {
        status: SessionStatus::PreviewFailed,
        preview_version: session.preview_version + 1,
        failure: Some(json!({"reason": "abandoned", "message": Value::Null})),
        last_progress_at: Some(now),
        updated_at: Some(now),
    })
    .await?;
    if failed == 0 {
        return Ok(false);
    }
    let session = state::fresh(session.id).await?;
    ImportPreviewFailed {
        audit: state::audit(&session, None, session.actor().as_ref()),
        reason: "abandoned".to_owned(),
    }
    .dispatch()
    .await?;
    Ok(true)
}
