//! The `import_batches` row: one commit of a session, its chunks and its undo.

use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};

use crate::enums::{BatchStatus, RollbackStatus};
use crate::models::ImportSession;

/// One commit: its chunks, its counts and, once undone, its undo.
#[model(table = "import_batches")]
pub struct ImportBatch {
    /// The key.
    pub id: crate::ImportId,
    /// The session committed.
    pub session_id: crate::ImportId,
    /// Who committed.
    pub actor_type: Option<String>,
    /// Who committed (key).
    pub actor_id: Option<crate::HostKey>,
    /// Who started the undo.
    pub rollback_actor_type: Option<String>,
    /// Who started the undo (key).
    pub rollback_actor_id: Option<crate::HostKey>,
    /// The queue batch of the commit.
    pub laravel_batch_id: Option<String>,
    /// The queue batch of the undo.
    pub rollback_batch_id: Option<String>,
    /// Where the commit is.
    pub status: BatchStatus,
    /// Rows per chunk.
    pub chunk_size: i64,
    /// The chunks.
    pub total_chunks: i64,
    /// The chunks done.
    #[default]
    pub chunks_completed: i64,
    /// The commit's counts (`created`, `updated`, …).
    pub counts: Value,
    /// Where the undo is.
    pub rollback_status: Option<RollbackStatus>,
    /// The undo's counts.
    pub rollback_counts: Option<Value>,
    /// Why the commit failed (`{code, message}`).
    pub failure: Option<Value>,
    /// When the commit started.
    pub started_at: Option<Timestamp>,
    /// When it finished.
    pub finished_at: Option<Timestamp>,
    /// Until when it can be undone.
    pub undo_until: Option<Timestamp>,
    /// When the undo finished.
    pub rolled_back_at: Option<Timestamp>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,

    /// The session.
    #[belongs_to]
    pub session: BelongsTo<ImportSession>,
}

impl ImportBatch {
    /// One stored count (`created`, `failed`, …), 0 when absent.
    pub fn count_of(&self, key: &str) -> i64 {
        super::count_of_json(&self.counts, key)
    }

    /// Who committed.
    pub fn actor(&self) -> Option<ModelRef> {
        match (&self.actor_type, self.actor_id) {
            (Some(kind), Some(id)) => Some(ModelRef::new(kind.clone(), id)),
            _ => None,
        }
    }

    /// Who started the undo.
    pub fn rollback_actor(&self) -> Option<ModelRef> {
        match (&self.rollback_actor_type, self.rollback_actor_id) {
            (Some(kind), Some(id)) => Some(ModelRef::new(kind.clone(), id)),
            _ => None,
        }
    }
}

/// Builds pending one-chunk batches (each with its own session) for tests.
#[factory(ImportBatch)]
pub struct ImportBatchFactory;

impl ImportBatchFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<ImportBatch> {
        let now = crate::support::clock::now();
        create!(ImportBatch {
            session: ImportSession::factory(),
            status: BatchStatus::Pending,
            chunk_size: 250_i64,
            total_chunks: 1_i64,
            chunks_completed: 0_i64,
            counts: json!([]),
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}
