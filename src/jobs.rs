//! Queued work: the preview of a large file, the commit and undo chunks, and the batch callbacks.
//! Jobs carry ids only. Tries, backoff and the timeout come from config at run time
//! (`IMPORTS_COMMIT_*`): a failed attempt releases itself with the configured backoff until the
//! tries run out.

use std::time::Duration;

use laravel::queue::{Attempt, Batch, Queueable, callback, job};
use laravel::time::ToSpan;

use crate::config::ImportsConfig;
use crate::error::ImportsError;

/// The tries, backoff and timeout of a commit or undo chunk.
fn retry_policy() -> (u32, Vec<u64>, Duration) {
    let config = ImportsConfig::current();
    let tries = u32::try_from(config.tries.get()).unwrap_or(1).max(1);
    let backoff = config.backoff().unwrap_or_else(|_| vec![10, 60, 300]);
    let timeout = Duration::from_secs(u64::try_from(config.timeout.get()).unwrap_or(3600));
    (tries, backoff, timeout)
}

/// Runs `work` with the configured timeout; a failure releases the job with the configured
/// backoff until the tries are spent, then fails it.
async fn with_policy<F>(attempt: &Attempt, work: F) -> laravel::Result<()>
where
    F: Future<Output = Result<(), ImportsError>>,
{
    let (tries, backoff, timeout) = retry_policy();
    let result = match tokio::time::timeout(timeout, work).await {
        Ok(result) => result.map_err(laravel::Error::from),
        Err(_) => Err(laravel::Error::msg("The import chunk timed out.")),
    };
    match result {
        Ok(()) => Ok(()),
        // A `sync` connection never runs a released job again: fail now, as PHP's sync run does.
        Err(error) if attempt.number() < tries && !runs_inline(attempt) => {
            tracing::warn!(%error, attempt = attempt.number(), "imports: chunk failed, retrying");
            let index = usize::try_from(attempt.number().saturating_sub(1)).unwrap_or(usize::MAX);
            let delay = backoff
                .get(index)
                .or_else(|| backoff.last())
                .copied()
                .unwrap_or_default();
            attempt.release(i64::try_from(delay).unwrap_or(i64::MAX).seconds());
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Whether the job runs on a `sync` connection, which never runs a released job again.
fn runs_inline(attempt: &Attempt) -> bool {
    attempt.connection() == "sync"
        || laravel::config()
            .queue
            .connections
            .get(attempt.connection())
            .is_some_and(|connection| connection.driver() == "sync")
}

/// Whether the job's batch was cancelled meanwhile.
async fn cancelled(attempt: &Attempt) -> laravel::Result<bool> {
    let Some(id) = attempt.batch_id() else {
        return Ok(false);
    };
    Ok(laravel::queue::find_batch(id)
        .await?
        .is_some_and(|batch| batch.is_cancelled()))
}

/// A preview too large to validate in the request. Unique per session and preview version: the
/// dispatcher holds a cache lock (`imports:validate:<session>:<version>`) until it finishes.
#[derive(Debug, Clone, Queueable)]
pub(crate) struct ValidatePreviewJob {
    pub(crate) session_id: crate::ImportId,
    pub(crate) version: i64,
}

impl ValidatePreviewJob {
    /// The unique lock of a session's preview version, held at most `abandon_after`.
    pub(crate) fn lock(session_id: crate::ImportId, version: i64) -> Result<laravel::cache::Lock, ImportsError> {
        let config = ImportsConfig::current();
        let hold = i64::try_from(config.abandon_after()?.as_secs())
            .unwrap_or(i64::MAX)
            .max(1);
        let name = format!("imports:validate:{session_id}:{version}");
        Ok(match config.lock_store() {
            Some(store) => laravel::cache::store(&store)?.lock(&name, hold.seconds()),
            None => laravel::cache::lock(&name, hold.seconds())?,
        })
    }
}

#[job(name = "imports.validate-preview", timeout = 86_400.seconds())]
impl ValidatePreviewJob {
    async fn handle(self) -> laravel::Result<()> {
        let (_, _, timeout) = retry_policy();
        let action = crate::actions::validate_rows::ValidateRows::new();
        let work = action.execute(self.session_id, self.version);
        let result = match tokio::time::timeout(timeout, work).await {
            Ok(result) => result.map_err(laravel::Error::from),
            Err(_) => Err(laravel::Error::msg("The import preview timed out.")),
        };
        if let Ok(lock) = Self::lock(self.session_id, self.version) {
            let _ = lock.force_release().await;
        }
        result
    }
}

/// One commit chunk, part of the batch's single sequential chain. Returns early when the batch
/// was cancelled; a retry of a committed chunk is a no-op (the chunk claims the batch row).
#[derive(Debug, Clone, Queueable)]
pub(crate) struct CommitChunkJob {
    pub(crate) batch_id: crate::ImportId,
    pub(crate) index: i64,
    pub(crate) first: bool,
}

#[job(name = "imports.commit-chunk", tries = 100, timeout = 86_400.seconds())]
impl CommitChunkJob {
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        if cancelled(attempt).await? {
            return Ok(());
        }
        let action = crate::actions::process_chunk::ProcessChunk::new();
        with_policy(attempt, action.execute(self.batch_id, self.index, self.first)).await
    }
}

/// One keyset range of ledger ids, fixed when the undo started.
// The payload is ids only, as the PHP job's.
#[allow(clippy::struct_field_names)]
#[derive(Debug, Clone, Queueable)]
pub(crate) struct RollbackChunkJob {
    pub(crate) batch_id: crate::ImportId,
    pub(crate) from_id: crate::ImportId,
    pub(crate) to_id: crate::ImportId,
}

#[job(name = "imports.rollback-chunk", tries = 100, timeout = 86_400.seconds())]
impl RollbackChunkJob {
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        if cancelled(attempt).await? {
            return Ok(());
        }
        let action = crate::actions::rollback_chunk::RollbackChunk::new();
        with_policy(attempt, action.execute(self.batch_id, self.from_id, self.to_id)).await
    }
}

/// The commit batch's end: `finally` closes it (cancelled or completed), `catch` fails it.
#[derive(Debug, Clone, Queueable)]
pub(crate) struct CommitFinished {
    pub(crate) batch_id: crate::ImportId,
}

#[callback]
impl CommitFinished {
    async fn finally(self, batch: &Batch) -> laravel::Result<()> {
        if crate::support::commits::stale(batch, self.batch_id, false).await? {
            return Ok(());
        }
        crate::actions::finish_import::FinishImport::new()
            .execute(self.batch_id, batch.is_cancelled())
            .await?;
        Ok(())
    }

    async fn catch(self, batch: &Batch, error: &laravel::Error) -> laravel::Result<()> {
        if crate::support::commits::stale(batch, self.batch_id, false).await? {
            return Ok(());
        }
        crate::actions::fail_import::FailImport::new()
            .execute(self.batch_id, "chunk_failed", Some(&error.to_string()))
            .await?;
        Ok(())
    }
}

/// The undo batch's end.
#[derive(Debug, Clone, Queueable)]
pub(crate) struct RollbackFinished {
    pub(crate) batch_id: crate::ImportId,
}

#[callback]
impl RollbackFinished {
    async fn finally(self, batch: &Batch) -> laravel::Result<()> {
        if crate::support::commits::stale(batch, self.batch_id, true).await? {
            return Ok(());
        }
        let failure = batch.has_failures().then_some("chunk_failed");
        crate::actions::finish_rollback::FinishRollback::new()
            .execute(self.batch_id, failure)
            .await?;
        Ok(())
    }
}
