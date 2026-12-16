//! The `import_sessions` row: one upload, from mapping through preview, commit and undo.

use laravel::db::Builder;
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::{Timestamp, ToSpan};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};

use crate::enums::{DelimiterSource, DuplicateMode, ImportKind, MappingSource, SessionStatus, SourceFormat};

/// One upload: its file, its mapping, its preview and where it is (`status`). Discarding trashes
/// the row (`deleted_at`); [`ImportSession::query()`] includes trashed rows, so read through
/// [`ImportSession::not_trashed()`].
#[model(table = "import_sessions")]
pub struct ImportSession {
    /// The key.
    pub id: crate::ImportId,
    /// The importer's key.
    pub importer: String,
    /// Rows or files.
    pub kind: ImportKind,
    /// The owner's morph name.
    pub owner_type: String,
    /// The owner's key.
    pub owner_id: crate::HostKey,
    /// The uploader's morph name.
    pub actor_type: Option<String>,
    /// The uploader's key.
    pub actor_id: Option<crate::HostKey>,
    /// Where the session is.
    pub status: SessionStatus,
    /// The source format (rows only).
    pub format: Option<SourceFormat>,
    /// The disk the file is on.
    pub file_disk: String,
    /// The file's path on the disk.
    pub file_path: String,
    /// The uploaded name.
    pub file_name: String,
    /// The size in bytes.
    #[default]
    pub file_size: i64,
    /// The file's SHA-256.
    pub file_sha256: Option<String>,
    /// The detected encoding.
    pub encoding: Option<String>,
    /// The CSV delimiter.
    pub delimiter: Option<String>,
    /// How the delimiter was found.
    pub delimiter_source: Option<DelimiterSource>,
    /// The XLSX sheet read.
    pub sheet: Option<String>,
    /// The workbook's sheets (`[{name, index, visible}]`).
    pub sheets: Option<Value>,
    /// Whether the workbook uses the 1904 date system.
    #[default]
    pub date1904: bool,
    /// The header row's number.
    #[default]
    pub header_row: i64,
    /// The header cells (`null` for an empty one).
    pub headers: Value,
    /// Column index → field.
    pub mapping: Option<Value>,
    /// Where the mapping came from.
    pub mapping_source: Option<MappingSource>,
    /// The duplicate mode.
    pub mode: DuplicateMode,
    /// The session's locale.
    pub locale: String,
    /// The session's time zone.
    pub timezone: String,
    /// The data rows the file holds.
    #[default]
    pub data_rows: i64,
    /// The preview's counts.
    pub counts: Value,
    /// Rows the running phase has processed.
    #[default]
    pub processed_rows: i64,
    /// The running phase's percentage.
    #[default]
    pub progress: i64,
    /// The preview's version: every reset moves it.
    #[default]
    pub preview_version: i64,
    /// Rows per commit chunk.
    pub chunk_size: Option<i64>,
    /// Per chunk: `[byte offset, first row number]`.
    pub chunk_offsets: Option<Value>,
    /// The XLSX working copy (a CSV of typed cells).
    pub working_copy_path: Option<String>,
    /// The commit/undo lock (owner + importer digest) while one runs.
    pub lock_key: Option<String>,
    /// Why the last phase failed (`{code, message}`).
    pub failure: Option<Value>,
    /// When the preview finished.
    pub previewed_at: Option<Timestamp>,
    /// When the running phase last moved.
    pub last_progress_at: Option<Timestamp>,
    /// When an unfinished session expires.
    pub expires_at: Option<Timestamp>,
    /// When the stored file was pruned.
    pub file_pruned_at: Option<Timestamp>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,
    /// When it was discarded.
    pub deleted_at: Option<Timestamp>,
}

impl ImportSession {
    /// Sessions that were not discarded.
    pub fn not_trashed() -> Builder<Self> {
        Self::query().filter(Self::deleted_at.is_null())
    }

    /// The owner.
    pub fn owner(&self) -> ModelRef {
        ModelRef::new(self.owner_type.clone(), self.owner_id)
    }

    /// The uploader, when one was recorded.
    pub fn actor(&self) -> Option<ModelRef> {
        match (&self.actor_type, self.actor_id) {
            (Some(kind), Some(id)) => Some(ModelRef::new(kind.clone(), id)),
            _ => None,
        }
    }

    /// Whether it was discarded.
    pub fn is_trashed(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// One stored count (`valid`, `creates`, …), 0 when absent.
    pub fn count_of(&self, key: &str) -> i64 {
        super::count_of_json(&self.counts, key)
    }

    /// The header cells as text (`None` for an empty one).
    pub fn header_cells(&self) -> Vec<Option<String>> {
        match &self.headers {
            Value::Array(items) => items
                .iter()
                .map(|item| match item {
                    Value::String(text) => Some(text.clone()),
                    Value::Null => None,
                    other => Some(other.to_string()),
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The chunk offsets: `(byte offset, first row number)` per chunk.
    pub fn offsets(&self) -> Option<Vec<(u64, u64)>> {
        let Some(Value::Array(items)) = &self.chunk_offsets else {
            return self.chunk_offsets.as_ref().map(|_| Vec::new());
        };
        Some(
            items
                .iter()
                .map(|pair| {
                    (
                        pair.get(0).and_then(Value::as_u64).unwrap_or_default(),
                        pair.get(1).and_then(Value::as_u64).unwrap_or(1),
                    )
                })
                .collect(),
        )
    }
}

/// Builds sessions for tests: an `assets` row import by `user` 1, just uploaded.
#[factory(ImportSession)]
pub struct ImportSessionFactory;

impl ImportSessionFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<ImportSession> {
        let now = crate::support::clock::now();
        create!(ImportSession {
            importer: "assets",
            kind: ImportKind::Rows,
            owner_type: "user",
            owner_id: crate::key_types::placeholder::<crate::HostKey>(fake),
            status: SessionStatus::Uploaded,
            format: Some(SourceFormat::Csv),
            file_disk: "local",
            file_path: "imports/factory/source.csv",
            file_name: "assets.csv",
            file_size: 0_i64,
            header_row: 1_i64,
            headers: json!([]),
            mode: DuplicateMode::Skip,
            locale: "en",
            timezone: "UTC",
            data_rows: 0_i64,
            counts: json!([]),
            expires_at: Some(now.checked_add(2.days()).unwrap_or(now)),
            created_at: Some(now),
            updated_at: Some(now),
        })
    }

    /// Owned by `owner`.
    #[must_use]
    pub fn owner(self, owner: &ModelRef) -> Self {
        let kind = owner.kind.clone();
        let id = crate::support::keys::host(owner, "owner").unwrap_or_else(|_| crate::ImportKey::unmatched());
        self.state(move |row, _| row.owner_type(&kind).owner_id(id))
    }

    /// In `status`.
    #[must_use]
    pub fn status(self, status: SessionStatus) -> Self {
        self.state(move |row, _| row.status(status))
    }
}
