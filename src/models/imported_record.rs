//! The `imported_records` row: the ledger of one record a commit created, linked or updated.

use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::enums::{RecordAction, RollbackOutcome};
use crate::models::{ImportBatch, ImportSession};

/// One record a commit wrote, and what its undo did.
#[model(table = "imported_records")]
pub struct ImportedRecord {
    /// The key.
    pub id: crate::ImportId,
    /// The commit.
    pub batch_id: crate::ImportId,
    /// The session.
    pub session_id: crate::ImportId,
    /// The row's number in the sheet.
    pub row_number: i64,
    /// The record's morph name.
    pub record_type: String,
    /// The record's key.
    pub record_id: crate::RecordKey,
    /// What the commit did.
    pub action: RecordAction,
    /// The record's checksum right after the write.
    pub checksum: Option<String>,
    /// The record's `updated_at` right after the write.
    pub record_updated_at: Option<Timestamp>,
    /// The owner's digest.
    pub owner_digest: String,
    /// A file import's content hash.
    pub content_hash: Option<String>,
    /// When the undo handled it.
    pub rolled_back_at: Option<Timestamp>,
    /// What the undo did.
    pub rollback_outcome: Option<RollbackOutcome>,
    /// Why the undo kept it.
    pub rollback_reason: Option<String>,
    /// When it was written.
    pub created_at: Option<Timestamp>,

    /// The commit.
    #[belongs_to]
    pub batch: BelongsTo<ImportBatch>,
    /// The session.
    #[belongs_to]
    pub session: BelongsTo<ImportSession>,
}

impl ImportedRecord {
    /// The record.
    pub fn record(&self) -> ModelRef {
        ModelRef::new(self.record_type.clone(), self.record_id)
    }
}

/// Builds a created `asset` 1 at row 2 (each with its own batch) for tests.
#[factory(ImportedRecord)]
pub struct ImportedRecordFactory;

impl ImportedRecordFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<ImportedRecord> {
        create!(ImportedRecord {
            batch: ImportBatch::factory(),
            session: ImportSession::factory(),
            row_number: 2_i64,
            record_type: "asset",
            record_id: crate::key_types::placeholder::<crate::RecordKey>(fake),
            action: RecordAction::Created,
            owner_digest: "0".repeat(64),
            created_at: Some(crate::support::clock::now()),
        })
    }

    /// In `batch`.
    #[must_use]
    pub fn in_batch(self, batch: &ImportBatch) -> Self {
        let (batch_id, session_id) = (batch.id, batch.session_id);
        self.state(move |row, _| row.batch_id(batch_id).session_id(session_id))
    }
}
