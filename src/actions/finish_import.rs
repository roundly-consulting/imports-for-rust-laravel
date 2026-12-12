use crate::data::ImportSummary;
use crate::enums::BatchStatus;
use crate::error::ImportsError;
use crate::events::ImportCompleted;
use crate::support::{commits, state};

/// The commit batch's end: every chunk ran (or returned early after a cancel). Runs inside the
/// owner's context.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FinishImport;

impl FinishImport {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) async fn execute(&self, batch_id: crate::ImportId, cancelled: bool) -> Result<(), ImportsError> {
        let Ok(mut batch) = state::fresh_batch(batch_id).await else {
            return Ok(());
        };
        if batch.status != BatchStatus::Running {
            return Ok(());
        }
        let session = state::fresh(batch.session_id).await?;
        let scope = super::owner_scope().await?;
        super::in_owner(&scope, &session.owner(), async {
            commits::close(
                &mut batch,
                if cancelled {
                    BatchStatus::Cancelled
                } else {
                    BatchStatus::Completed
                },
                None,
            )
            .await?;
            if !cancelled {
                let duration = batch
                    .started_at
                    .zip(batch.finished_at)
                    .map(|(started, finished)| (finished.as_second() - started.as_second()).abs());
                let session = state::fresh(batch.session_id).await?;
                ImportCompleted {
                    audit: state::audit(&session, Some(&batch), batch.actor().as_ref()),
                    summary: ImportSummary::from_json(&batch.counts, duration),
                }
                .dispatch()
                .await?;
            }
            Ok(())
        })
        .await
    }
}
