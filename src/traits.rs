//! For host models an importer writes: read-only access to the import ledger, so an app can show
//! "Imported" as a record's source (PHP `Concerns\HasImportSource`). It never changes anything.

use laravel::db::{Builder, Condition, col};
use laravel::model::Model;

use crate::enums::RollbackOutcome;
use crate::models::{ImportBatch, ImportedRecord};

/// The ledger rows still standing for a record: not undone, or undone without removing it (an
/// undo that kept a record changed since the import leaves it imported).
fn still_imported(query: Builder<ImportedRecord>) -> Builder<ImportedRecord> {
    query.filter(
        ImportedRecord::rolled_back_at.is_null()
            | ImportedRecord::rollback_outcome.is_null()
            | !ImportedRecord::rollback_outcome.is_in([
                RollbackOutcome::Deleted,
                RollbackOutcome::Handled,
                RollbackOutcome::Missing,
            ]),
    )
}

/// Implemented for every model keyed by the build's [`RecordKey`](crate::RecordKey) (an integer
/// unless a record-key feature says otherwise): `asset.was_imported().await?`.
pub trait HasImportSource: Model<Key = crate::RecordKey> {
    /// The ledger rows of this record, every batch.
    fn import_records(&self) -> Builder<ImportedRecord> {
        ImportedRecord::query()
            .filter(ImportedRecord::record_type.eq(Self::META.morph.to_owned()))
            .filter(ImportedRecord::record_id.eq(*Self::META.key.get(self)))
    }

    /// The latest batch that created, linked or updated this record and whose undo didn't remove
    /// it.
    fn import_batch(&self) -> impl Future<Output = laravel::Result<Option<ImportBatch>>> + Send
    where
        Self: Sync,
    {
        let query = still_imported(self.import_records()).latest(ImportedRecord::id);
        async move {
            match query.first().await? {
                Some(ledger) => ImportBatch::query().find(ledger.batch_id).await,
                None => Ok(None),
            }
        }
    }

    /// Whether an import created, linked or updated this record and no undo removed it.
    fn was_imported(&self) -> impl Future<Output = laravel::Result<bool>> + Send
    where
        Self: Sync,
    {
        let query = still_imported(self.import_records());
        async move { query.exists().await }
    }

    /// The condition for this model's records that `batch` wrote: `Asset::query().filter(Asset::imported_in(&batch))`.
    fn imported_in(batch: &ImportBatch) -> Condition {
        let ledger = ImportedRecord::query()
            .filter(ImportedRecord::batch_id.eq(batch.id))
            .filter(ImportedRecord::record_type.eq(Self::META.morph.to_owned()))
            .select_column(ImportedRecord::record_id);
        col(Self::META.key.name()).is_in(ledger)
    }
}

impl<M: Model<Key = crate::RecordKey>> HasImportSource for M {}
