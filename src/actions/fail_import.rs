use serde_json::json;

use crate::data::ImportSummary;
use crate::enums::BatchStatus;
use crate::error::ImportsError;
use crate::events::ImportFailed;
use crate::support::{commits, state};

/// The commit batch's `catch` (or a lost authorization): the commit stops, resumable from its
/// next chunk and undoable. Fires `ImportFailed` once.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FailImport;

impl FailImport {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) async fn execute(
        &self,
        batch_id: crate::ImportId,
        reason: &str,
        message: Option<&str>,
    ) -> Result<(), ImportsError> {
        let Ok(mut batch) = state::fresh_batch(batch_id).await else {
            return Ok(());
        };
        if batch.status != BatchStatus::Running {
            return Ok(());
        }
        let session = state::fresh(batch.session_id).await?;
        let failure = json!({
            "reason": reason,
            "message": message.map(|message| message.chars().take(500).collect::<String>()),
        });
        let scope = super::owner_scope().await?;
        super::in_owner(&scope, &session.owner(), async {
            commits::close(&mut batch, BatchStatus::Failed, Some(failure)).await?;
            let session = state::fresh(batch.session_id).await?;
            ImportFailed {
                audit: state::audit(&session, Some(&batch), batch.actor().as_ref()),
                reason: reason.to_owned(),
                summary: ImportSummary::from_json(&batch.counts, None),
            }
            .dispatch()
            .await?;
            Ok(())
        })
        .await
    }
}
