use laravel::model::update;
use serde_json::json;

use crate::enums::{RollbackStatus, SessionStatus};
use crate::error::ImportsError;
use crate::events::{ImportRollbackFailed, ImportRolledBack};
use crate::models::ImportSession;
use crate::support::{clock, commits, ledger, state};

/// The end of an undo: the report from the ledger, statuses, the lock released, the event, inside
/// the owner's context.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FinishRollback;

impl FinishRollback {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) async fn execute(&self, batch_id: crate::ImportId, failure: Option<&str>) -> Result<(), ImportsError> {
        let Ok(mut batch) = state::fresh_batch(batch_id).await else {
            return Ok(());
        };
        if batch.rollback_status != Some(RollbackStatus::RollingBack) {
            return Ok(());
        }
        if failure.is_some() {
            commits::cancel(batch.rollback_batch_id.as_deref()).await?;
        }
        let session = state::fresh(batch.session_id).await?;
        let scope = super::owner_scope().await?;
        super::in_owner(&scope, &session.owner(), async {
            let report = ledger::rollback_report(&batch).await?;
            let now = clock::now();
            update!(batch {
                rollback_status: Some(if failure.is_none() {
                    RollbackStatus::RolledBack
                } else {
                    RollbackStatus::RollbackFailed
                }),
                rollback_counts: Some(json!({
                    "deleted": report.deleted,
                    "handled": report.handled,
                    "kept_changed": report.kept_changed,
                    "kept": report.kept_by_hook,
                    "linked": report.linked,
                    "missing": report.missing,
                    "failed": report.failed,
                })),
                rolled_back_at: if failure.is_none() { Some(now) } else { None },
                updated_at: Some(now),
            })
            .await?;
            update!(ImportSession::query().filter(ImportSession::id.eq(session.id)) {
                status: if failure.is_none() { SessionStatus::RolledBack } else { SessionStatus::RollbackFailed },
                lock_key: None::<String>,
                last_progress_at: Some(now),
                updated_at: Some(now),
            })
            .await?;
            let session = state::fresh(session.id).await?;
            let audit = state::audit(&session, Some(&batch), batch.rollback_actor().as_ref());
            match failure {
                None => ImportRolledBack { audit, report }.dispatch().await?,
                Some(reason) => {
                    ImportRollbackFailed {
                        audit,
                        reason: reason.to_owned(),
                    }
                    .dispatch()
                    .await?;
                }
            }
            Ok(())
        })
        .await
    }
}
