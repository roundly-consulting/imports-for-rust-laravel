use laravel::model::create;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::json;

use crate::enums::{BatchStatus, ImportOperation, SessionStatus};
use crate::error::{ImportsError, StateProblem};
use crate::events::ImportStarted;
use crate::models::{ImportBatch, ImportSession};
use crate::support::{clock, commits, keys, state};

/// Commits a previewed session: authorize, take the owner+importer lock (the same update moves
/// the session to `committing`, so a double click starts one batch), record the committer and
/// dispatch one job batch of chunk jobs. Refused on a stale or expired preview.
#[derive(Debug, Clone, Copy, Default)]
pub struct CommitImport;

impl CommitImport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it. `session` is the plan the caller approved: its preview version must still hold.
    ///
    /// # Errors
    ///
    /// A refused authorization, a stale, expired or uncommittable preview, a run already going.
    pub async fn execute(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
    ) -> Result<ImportBatch, ImportsError> {
        let definition = super::registry().await?.find(&session.importer)?;
        state::check(&definition, actor, &session.owner(), ImportOperation::Commit).await?;
        let actor_id = actor.map(|actor| keys::big_int(actor, "actor")).transpose()?;
        let version = session.preview_version;
        let mut session = state::fresh(session.id).await?;
        if session.preview_version != version {
            return Err(ImportsError::State(StateProblem::StalePreview));
        }
        if session.status != SessionStatus::Previewed {
            return Err(ImportsError::wrong_status(session.status));
        }
        if state::expired(&session) {
            return Err(ImportsError::State(StateProblem::Expired));
        }
        state::acquire(
            &mut session,
            &[SessionStatus::Previewed],
            SessionStatus::Committing,
            Some(version),
        )
        .await?;
        let now = clock::now();
        let created = create!(ImportBatch {
            session_id: session.id,
            actor_type: actor.map(|actor| actor.kind.clone()),
            actor_id: actor_id,
            status: BatchStatus::Running,
            chunk_size: session.chunk_size.unwrap_or(1),
            total_chunks: i64::try_from(session.offsets().map_or(0, |offsets| offsets.len())).unwrap_or(0),
            chunks_completed: 0_i64,
            counts: json!([]),
            started_at: Some(now),
            created_at: Some(now),
            updated_at: Some(now),
        })
        .await;
        let batch = match created {
            Ok(batch) => batch,
            Err(error) => {
                state::release(session.id).await?;
                laravel::model::update!(session {
                    status: SessionStatus::Previewed
                })
                .await?;
                return Err(error.into());
            }
        };
        ImportStarted {
            audit: state::audit(&session, Some(&batch), actor),
        }
        .dispatch()
        .await?;
        commits::dispatch_or_fail(&batch, 0).await?;
        state::fresh_batch(batch.id).await
    }
}
