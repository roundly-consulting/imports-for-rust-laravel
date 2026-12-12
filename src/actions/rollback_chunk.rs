use std::sync::Arc;

use laravel::db::col;
use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::RefKey;

use crate::definition::target::key_is;
use crate::definition::{ChangeDetection, Record};
use crate::enums::{RecordAction, RollbackOutcome, RollbackStatus};
use crate::error::ImportsError;
use crate::models::{ImportBatch, ImportSession, ImportedRecord};
use crate::registry::Definition;
use crate::rows::ImportContext;
use crate::scoping::{OwnerScope, scoped};
use crate::support::{clock, ledger, state, tx};

/// Undoes one keyset range of created records, each in its own transaction: loaded through the
/// owner scope, kept when it changed since the import, otherwise handed to the importer's
/// rollback hook (default: delete). The outcome is written to the ledger in the same transaction,
/// so a retried chunk touches nothing twice. A record that can't be deleted (a host foreign key)
/// is reported `failed` and the rest carry on; infrastructure errors retry the chunk.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RollbackChunk;

/// What undo decided for one record.
struct Decision {
    outcome: RollbackOutcome,
    reason: Option<&'static str>,
}

impl Decision {
    const fn of(outcome: RollbackOutcome) -> Self {
        Self { outcome, reason: None }
    }

    const fn because(outcome: RollbackOutcome, reason: &'static str) -> Self {
        Self {
            outcome,
            reason: Some(reason),
        }
    }
}

impl RollbackChunk {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) async fn execute(
        &self,
        batch_id: crate::ImportId,
        from_id: crate::ImportId,
        to_id: crate::ImportId,
    ) -> Result<(), ImportsError> {
        let Some(batch) = ImportBatch::query().find(batch_id).await? else {
            return Ok(());
        };
        let session = state::fresh(batch.session_id).await?;
        let owner = session.owner();
        let definition = super::registry().await?.find(&session.importer)?;
        let scope = super::owner_scope().await?;
        let context = super::context(
            &session,
            &definition,
            batch.rollback_actor().as_ref(),
            Some(batch.id),
            Arc::clone(&scope),
        );
        super::in_owner(&scope, &owner, async {
            if !rolling_back(batch.id).await? {
                return Ok(());
            }
            let ledgers = ImportedRecord::query()
                .filter(ImportedRecord::batch_id.eq(batch.id))
                .filter(ImportedRecord::action.eq(RecordAction::Created))
                .filter(ImportedRecord::rolled_back_at.is_null())
                .filter(ImportedRecord::id.ge(from_id))
                .filter(ImportedRecord::id.le(to_id))
                .order_by(ImportedRecord::id)
                .get()
                .await?;
            for ledger in ledgers {
                undo(&batch, &session, &definition, &context, &scope, ledger).await?;
            }
            // Progress for imports:sweep, as each commit chunk reports it: a long undo isn't
            // abandoned.
            let now = clock::now();
            update!(ImportSession::query().filter(ImportSession::id.eq(batch.session_id)) {
                last_progress_at: Some(now),
            })
            .await?;
            Ok(())
        })
        .await
    }
}

async fn rolling_back(batch_id: crate::ImportId) -> Result<bool, ImportsError> {
    Ok(ImportBatch::query()
        .filter(ImportBatch::id.eq(batch_id))
        .filter(ImportBatch::rollback_status.eq(RollbackStatus::RollingBack))
        .exists()
        .await?)
}

async fn undo(
    batch: &ImportBatch,
    session: &ImportSession,
    definition: &Definition,
    context: &ImportContext,
    scope: &Arc<dyn OwnerScope>,
    ledger: ImportedRecord,
) -> Result<(), ImportsError> {
    let ledger_id = ledger.id;
    let result = tx::transaction(|| async {
        // Re-checked with the ledger row's lock, in the same query: an undo the package stopped
        // meanwhile (failed, abandoned) never deletes another record.
        let running = ImportBatch::query()
            .filter(ImportBatch::id.eq(batch.id))
            .filter(ImportBatch::rollback_status.eq(RollbackStatus::RollingBack))
            .select_column(ImportBatch::id);
        let fresh = ImportedRecord::query()
            .filter(ImportedRecord::id.eq(ledger_id))
            .filter(col("batch_id").is_in(running))
            .lock_for_update()
            .first()
            .await?;
        let Some(mut fresh) = fresh.filter(|fresh| fresh.rolled_back_at.is_none()) else {
            return Ok(());
        };
        let decision = outcome(definition, context, session, scope, &fresh).await?;
        update!(fresh {
            rolled_back_at: Some(clock::now()),
            rollback_outcome: Some(decision.outcome),
            rollback_reason: decision.reason.map(ToOwned::to_owned),
        })
        .await?;
        Ok(())
    })
    .await;
    match result {
        Ok(()) => Ok(()),
        Err(ImportsError::Framework(error)) if tx::is_infrastructure(&error) => Err(ImportsError::Framework(error)),
        Err(error) => {
            let reason: String = error.to_string().chars().take(255).collect();
            laravel::report(error);
            let mut ledger = ledger;
            update!(ledger {
                rolled_back_at: Some(clock::now()),
                rollback_outcome: Some(RollbackOutcome::Failed),
                rollback_reason: Some(reason),
            })
            .await?;
            Ok(())
        }
    }
}

async fn outcome(
    definition: &Definition,
    context: &ImportContext,
    session: &ImportSession,
    scope: &Arc<dyn OwnerScope>,
    ledger: &ImportedRecord,
) -> Result<Decision, ImportsError> {
    let target = definition.target();
    // A ledger row of another model than the importer's target can't be loaded by it.
    if ledger.record_type != target.morph {
        return Ok(Decision::because(RollbackOutcome::Missing, "unknown_type"));
    }
    // Locked for the rest of the per-record transaction: an edit between this check and the
    // delete waits, and is then seen as a change (a no-op on SQLite, real on pgsql/mysql).
    let record = scoped(scope, &target, &session.owner(), &definition.ownership(), true)?
        .filter(key_is(&target.key, &RefKey::from(ledger.record_id)))
        .lock_for_update()
        .first::<Record>()
        .await?;
    let Some(record) = record.map(|record| record.with_morph(&target)) else {
        return Ok(Decision::of(RollbackOutcome::Missing));
    };
    if record.trashed(&target) {
        return Ok(Decision::because(RollbackOutcome::Missing, "already_deleted"));
    }
    let detection = definition.change_detection();
    let uses_checksum = matches!(detection, ChangeDetection::Checksum(_));
    if uses_checksum && ledger.checksum.is_none() {
        // The commit couldn't read the record back: nothing proves it unchanged.
        return Ok(Decision::because(RollbackOutcome::KeptChanged, "no_checksum"));
    }
    let changed = if uses_checksum {
        ledger.checksum.as_deref() != Some(ledger::checksum(&definition.checksum_attributes(&record)).as_str())
    } else {
        let raw = target.updated_at.as_deref().and_then(|column| record.text(column));
        match (
            raw.filter(|raw| !raw.is_empty()).and_then(|raw| clock::parse(&raw)),
            ledger.record_updated_at,
        ) {
            (Some(updated), Some(imported)) => updated > imported,
            _ => false,
        }
    };
    if changed {
        return Ok(Decision::of(RollbackOutcome::KeptChanged));
    }
    let outcome = definition.rollback(&record, context).await?;
    Ok(Decision::of(match outcome {
        RollbackOutcome::Deleted | RollbackOutcome::Handled | RollbackOutcome::Kept => outcome,
        _ => RollbackOutcome::Kept,
    }))
}
