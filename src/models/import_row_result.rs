//! The `import_row_results` row: one row the preview flagged (a clean file stores none).

use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::enums::{RowOutcome, RowStatus};
use crate::models::ImportSession;

/// One flagged row of a preview: its status, its errors, its match.
#[model(table = "import_row_results")]
pub struct ImportRowResult {
    /// The key.
    pub id: crate::ImportId,
    /// The session.
    pub session_id: crate::ImportId,
    /// The row's number in the sheet.
    pub row_number: i64,
    /// The row's status.
    pub status: RowStatus,
    /// What the commit does with it.
    pub outcome: Option<RowOutcome>,
    /// The row's errors (`[{field, column, code, message, value}]`).
    pub errors: Option<Value>,
    /// The natural key it matched by.
    pub match_key: Option<String>,
    /// The natural-key candidate it matched by.
    pub match_candidate: Option<i64>,
    /// The record it matched.
    pub matched_record_id: Option<crate::RecordKey>,
    /// The row's label.
    pub label: Option<String>,
    /// A file import's file size.
    pub file_size: Option<i64>,
    /// A file import's content hash.
    pub content_hash: Option<String>,
    /// A file import's stored path.
    pub stored_path: Option<String>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,

    /// The session.
    #[belongs_to]
    pub session: BelongsTo<ImportSession>,
}

/// Builds an invalid row 2 (`name` required) for tests.
#[factory(ImportRowResult)]
pub struct ImportRowResultFactory;

impl ImportRowResultFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<ImportRowResult> {
        let now = crate::support::clock::now();
        create!(ImportRowResult {
            session: ImportSession::factory(),
            row_number: 2_i64,
            status: RowStatus::Invalid,
            errors: Some(
                json!([{"field": "name", "column": 0, "code": "required", "message": "The name field is required.", "value": null}])
            ),
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}
