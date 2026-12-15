use laravel::model::update;
use laravel::queue;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::config::ImportsConfig;
use crate::enums::{ImportOperation, RecordAction, RollbackStatus, SessionStatus};
use crate::error::ImportsError;
use crate::events::ImportRollbackStarted;
use crate::jobs::{RollbackChunkJob, RollbackFinished};
use crate::models::{ImportBatch, ImportedRecord};
use crate::support::{clock, commits, keys, state};

/// Undoes a batch within its window: the records it created that are unchanged since the import
/// are removed (or handed to the importer's rollback hook); changed ones are kept and listed;
/// updates and linked records are never touched. Small undos run inline, larger ones as a job
/// batch over keyset ranges of ledger ids. A second undo is a no-op.
#[derive(Debug, Clone, Copy, Default)]
pub struct RollbackImport;

impl RollbackImport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization, a closed undo window, a batch that can't be undone, a run
    /// already going.
    pub async fn execute(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        let mut batch = state::fresh_batch(batch.id).await?;
        let mut session = state::fresh(batch.session_id).await?;
        let definition = super::registry().await?.find(&session.importer)?;
        state::check(&definition, actor, &session.owner(), ImportOperation::Rollback).await?;
        let actor_id = actor.map(|actor| keys::host(actor, "actor")).transpose()?;
        if batch.rollback_status == Some(RollbackStatus::RolledBack) {
            return Ok(batch);
        }
        if !state::rollback_status_allows(&batch) {
            return Err(ImportsError::wrong_status(batch.rollback_status.map_or_else(
                || batch.status.as_str().to_owned(),
                |status| status.as_str().to_owned(),
            )));
        }
        if !state::undo_window_open(&batch) {
            return Err(ImportsError::UndoWindowClosed);
        }
        let mut from: Vec<SessionStatus> = SessionStatus::UNDOABLE.to_vec();
        from.push(SessionStatus::RollbackFailed);
        state::acquire(&mut session, &from, SessionStatus::RollingBack, None).await?;
        update!(batch {
            rollback_status: Some(RollbackStatus::RollingBack),
            rollback_actor_type: actor.map(|actor| actor.kind.clone()),
            rollback_actor_id: actor_id,
            updated_at: Some(clock::now()),
        })
        .await?;
        // The session is already rolling back: a failing listener is reported and the undo goes on.
        if let Err(error) = (ImportRollbackStarted {
            audit: state::audit(&session, Some(&batch), actor),
        })
        .dispatch()
        .await
        {
            laravel::report(error);
        }
        let ids: Vec<crate::ImportId> = ImportedRecord::query()
            .filter(ImportedRecord::batch_id.eq(batch.id))
            .filter(ImportedRecord::action.eq(RecordAction::Created))
            .filter(ImportedRecord::rolled_back_at.is_null())
            .order_by(ImportedRecord::id)
            .get()
            .await?
            .into_iter()
            .map(|ledger| ledger.id)
            .collect();
        let config = ImportsConfig::current();
        let size = usize::try_from(config.chunk_size.get()).unwrap_or(500).max(1);
        let ranges: Vec<(crate::ImportId, crate::ImportId)> = ids
            .chunks(size)
            .filter_map(|chunk| Some((*chunk.first()?, *chunk.last()?)))
            .collect();
        let inline =
            i64::try_from(ids.len()).unwrap_or(i64::MAX) <= config.sync_threshold.get() || !config.queue_enabled;
        if inline {
            for (from_id, to_id) in &ranges {
                if let Err(error) = super::rollback_chunk::RollbackChunk::new()
                    .execute(batch.id, *from_id, *to_id)
                    .await
                {
                    let message: String = error.to_string().chars().take(255).collect();
                    super::finish_rollback::FinishRollback::new()
                        .execute(batch.id, Some(&message))
                        .await?;
                    return Err(error);
                }
            }
            super::finish_rollback::FinishRollback::new()
                .execute(batch.id, None)
                .await?;
            return state::fresh_batch(batch.id).await;
        }
        let jobs = ranges.into_iter().map(|(from_id, to_id)| RollbackChunkJob {
            batch_id: batch.id,
            from_id,
            to_id,
        });
        let mut pending = queue::batch(jobs)
            .name(format!("imports:rollback:{}", batch.id))
            .allow_failures()
            .finally(RollbackFinished { batch_id: batch.id });
        if let Some(connection) = commits::connection() {
            pending = pending.on_connection(connection);
        }
        if let Some(queue) = commits::queue_name() {
            pending = pending.on_queue(queue);
        }
        let id = dispatch_or_fail(pending, batch.id).await?;
        update!(batch {
            rollback_batch_id: Some(id.to_string()),
            updated_at: Some(clock::now()),
        })
        .await?;
        state::fresh_batch(batch.id).await
    }
}

/// Dispatches the undo's job batch. A refused dispatch would strand the session as rolling back
/// until the sweep: the undo fails now instead (as a commit's `dispatch_or_fail` does).
async fn dispatch_or_fail<P, T>(pending: P, batch_id: crate::ImportId) -> Result<T, ImportsError>
where
    P: std::future::IntoFuture<Output = laravel::Result<T>>,
{
    match pending.await {
        Ok(id) => Ok(id),
        Err(error) => {
            super::finish_rollback::FinishRollback::new()
                .execute(batch_id, Some("dispatch_failed"))
                .await?;
            Err(error.into())
        }
    }
}
