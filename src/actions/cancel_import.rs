use laravel::queue::BatchId;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::enums::{BatchStatus, ImportOperation};
use crate::error::ImportsError;
use crate::events::ImportCancelled;
use crate::models::ImportBatch;
use crate::support::state;

/// Cancels a running commit. Rows already written stay (and can be undone); the remaining chunk
/// jobs are skipped and the batch's end releases the lock.
#[derive(Debug, Clone, Copy, Default)]
pub struct CancelImport;

impl CancelImport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization, or a batch that isn't running.
    pub async fn execute(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        let batch = state::fresh_batch(batch.id).await?;
        let session = state::fresh(batch.session_id).await?;
        let definition = super::registry().await?.find(&session.importer)?;
        state::check(&definition, actor, &session.owner(), ImportOperation::Commit).await?;
        if batch.status != BatchStatus::Running {
            return Err(ImportsError::wrong_status(batch.status));
        }
        let running = match batch
            .laravel_batch_id
            .as_deref()
            .and_then(|id| id.parse::<BatchId>().ok())
        {
            Some(id) => laravel::queue::find_batch(id)
                .await?
                .filter(|found| !found.is_finished())
                .map(|_| id),
            None => None,
        };
        match running {
            Some(id) => laravel::queue::cancel_batch(id).await?,
            None => {
                super::finish_import::FinishImport::new()
                    .execute(batch.id, true)
                    .await?;
            }
        }
        ImportCancelled {
            audit: state::audit(&session, Some(&batch), actor),
        }
        .dispatch()
        .await?;
        state::fresh_batch(batch.id).await
    }
}
