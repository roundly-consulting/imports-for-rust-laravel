//! Dispatching a commit run (PHP `Commits`) and closing one (PHP `Batches`): one job batch
//! holding ONE sequential chain of chunk jobs (deterministic order, a monotone resume point).

use laravel::model::update;
use laravel::queue::{self, BatchId};
use serde_json::Value;

use crate::config::ImportsConfig;
use crate::enums::{BatchStatus, SessionStatus};
use crate::error::ImportsError;
use crate::jobs::{CommitChunkJob, CommitFinished};
use crate::models::{ImportBatch, ImportSession};
use crate::support::clock;

/// The queue connection the package's jobs run on (`sync` with the queue switched off).
pub(crate) fn connection() -> Option<String> {
    let config = ImportsConfig::current();
    if config.queue_enabled {
        config.queue_connection()
    } else {
        Some("sync".to_owned())
    }
}

/// The queue the package's jobs run on.
pub(crate) fn queue_name() -> Option<String> {
    let config = ImportsConfig::current();
    if config.queue_enabled {
        config.queue_name()
    } else {
        None
    }
}

/// Dispatches the run from chunk `from`; when the queue refuses it, the commit fails at once.
pub(crate) async fn dispatch_or_fail(batch: &ImportBatch, from: i64) -> Result<(), ImportsError> {
    if let Err(error) = dispatch(batch, from).await {
        crate::actions::fail_import::FailImport::new()
            .execute(batch.id, "dispatch_failed", Some(&error.to_string()))
            .await?;
        return Err(error);
    }
    Ok(())
}

/// Whether a job batch's callback is stale: a batch the import abandoned (cancelled by the sweep
/// or a failed undo) and has since replaced with a resumed one. Its late callbacks must not close
/// the run that replaced it (PHP `Commits::stale`).
pub(crate) async fn stale(
    laravel: &queue::Batch,
    batch_id: crate::ImportId,
    rollback: bool,
) -> Result<bool, ImportsError> {
    if !laravel.is_cancelled() {
        return Ok(false);
    }
    let Some(batch) = ImportBatch::query().find(batch_id).await? else {
        return Ok(false);
    };
    let current = if rollback {
        batch.rollback_batch_id
    } else {
        batch.laravel_batch_id
    };
    Ok(current.is_some_and(|current| current != laravel.id().to_string()))
}

async fn dispatch(batch: &ImportBatch, from: i64) -> Result<(), ImportsError> {
    if from >= batch.total_chunks {
        crate::actions::finish_import::FinishImport::new()
            .execute(batch.id, false)
            .await?;
        return Ok(());
    }
    let chain: Vec<CommitChunkJob> = (from..batch.total_chunks)
        .map(|index| CommitChunkJob {
            batch_id: batch.id,
            index,
            first: index == from,
        })
        .collect();
    let mut pending = queue::batch([queue::chain(chain)])
        .name(format!("imports:commit:{}", batch.id))
        .catch(CommitFinished { batch_id: batch.id })
        .finally(CommitFinished { batch_id: batch.id });
    if let Some(connection) = connection() {
        pending = pending.on_connection(connection);
    }
    if let Some(queue) = queue_name() {
        pending = pending.on_queue(queue);
    }
    let id = pending.await?;
    update!(ImportBatch::query().filter(ImportBatch::id.eq(batch.id)) {
        laravel_batch_id: Some(id.to_string()),
    })
    .await?;
    Ok(())
}

/// The end of a commit run: statuses, `finished_at`, `undo_until`, the lock released and (unless
/// it completed) the job batch cancelled, so no leftover chunk job runs.
pub(crate) async fn close(
    batch: &mut ImportBatch,
    status: BatchStatus,
    failure: Option<Value>,
) -> Result<(), ImportsError> {
    let now = clock::now();
    if status != BatchStatus::Completed {
        cancel(batch.laravel_batch_id.as_deref()).await?;
    }
    let undo = clock::add(now, ImportsConfig::current().undo_window()?);
    update!(batch {
        status: status,
        failure: failure,
        finished_at: Some(now),
        undo_until: Some(undo),
        updated_at: Some(now),
    })
    .await?;
    let session_status = match status {
        BatchStatus::Completed => SessionStatus::Completed,
        BatchStatus::Cancelled => SessionStatus::Cancelled,
        _ => SessionStatus::Failed,
    };
    update!(ImportSession::query().filter(ImportSession::id.eq(batch.session_id)) {
        status: session_status,
        lock_key: None::<String>,
        last_progress_at: Some(now),
        updated_at: Some(now),
    })
    .await?;
    Ok(())
}

/// Cancels a job batch so its remaining jobs return early; a pruned one has nothing to cancel.
pub(crate) async fn cancel(id: Option<&str>) -> Result<(), ImportsError> {
    let Some(id) = id.and_then(|id| id.parse::<BatchId>().ok()) else {
        return Ok(());
    };
    if let Some(batch) = queue::find_batch(id).await?
        && !batch.is_cancelled()
    {
        queue::cancel_batch(id).await?;
    }
    Ok(())
}
