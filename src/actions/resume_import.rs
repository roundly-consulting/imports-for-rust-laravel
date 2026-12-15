use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::enums::{BatchStatus, ImportOperation, SessionStatus, SourceFormat};
use crate::error::{ImportsError, StateProblem};
use crate::events::ImportResumed;
use crate::models::ImportBatch;
use crate::support::{clock, commits, files, keys, state};

/// Resumes a failed or cancelled commit from its next chunk (a new job batch). Refused once the
/// source file (or the XLSX working copy) was pruned.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResumeImport;

impl ResumeImport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization, a batch that can't resume, a pruned file, a run already going.
    pub async fn execute(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        let mut batch = state::fresh_batch(batch.id).await?;
        let mut session = state::fresh(batch.session_id).await?;
        let definition = super::registry().await?.find(&session.importer)?;
        state::check(&definition, actor, &session.owner(), ImportOperation::Commit).await?;
        if !matches!(batch.status, BatchStatus::Failed | BatchStatus::Cancelled) || batch.rollback_status.is_some() {
            return Err(ImportsError::wrong_status(batch.status));
        }
        let disk = laravel::storage::disk(&session.file_disk)?;
        let working_missing = if session.format == Some(SourceFormat::Xlsx) {
            match &session.working_copy_path {
                Some(path) => files::missing(&disk, path).await?,
                None => true,
            }
        } else {
            false
        };
        if session.file_pruned_at.is_some() || files::missing(&disk, &session.file_path).await? || working_missing {
            return Err(ImportsError::State(StateProblem::FilePruned));
        }
        let actor_id = actor.map(|actor| keys::host(actor, "actor")).transpose()?;
        state::acquire(
            &mut session,
            &[SessionStatus::Failed, SessionStatus::Cancelled],
            SessionStatus::Committing,
            None,
        )
        .await?;
        let (actor_type, actor_id) = match actor {
            Some(actor) => (Some(actor.kind.clone()), actor_id),
            None => (batch.actor_type.clone(), batch.actor_id),
        };
        update!(batch {
            status: BatchStatus::Running,
            failure: None::<Value>,
            finished_at: None::<laravel::time::Timestamp>,
            undo_until: None::<laravel::time::Timestamp>,
            actor_type: actor_type,
            actor_id: actor_id,
            updated_at: Some(clock::now()),
        })
        .await?;
        ImportResumed {
            audit: state::audit(&session, Some(&batch), actor),
        }
        .dispatch()
        .await?;
        commits::dispatch_or_fail(&batch, batch.chunks_completed).await?;
        state::fresh_batch(batch.id).await
    }
}
