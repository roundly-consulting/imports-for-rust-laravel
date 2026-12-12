//! The package's input and output structs (the PHP twin's DTOs).

use std::path::{Path, PathBuf};

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::enums::{
    DuplicateMode, FieldType, ImportKind, RecordAction, RejectionReason, RollbackOutcome, RowOutcome, RowStatus,
    SourceFormat,
};
use crate::error::{FileRejection, ImportsError};
use crate::mapping::{ColumnMapping, normalize_header};
use crate::reading::SheetSelector;
use crate::xlsx::CellReference;

/// One error of one row: a cell's (field + column) or the row's own (neither).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellError {
    /// The field, `None` for a row error.
    pub field: Option<String>,
    /// The 0-based column, `None` for a row error.
    pub column: Option<usize>,
    /// The column's letter (`C`).
    pub column_letter: Option<String>,
    /// A stable code (`required`, `unknown_reference`, …).
    pub code: String,
    /// The translated message.
    pub message: String,
    /// The value as the file holds it (at most 100 characters).
    pub value: Option<String>,
}

impl CellError {
    /// A row-level error (no field, no column).
    #[must_use]
    pub fn row(code: &str, message: &str, value: Option<&str>) -> Self {
        Self {
            field: None,
            column: None,
            column_letter: None,
            code: code.to_owned(),
            message: message.to_owned(),
            value: value.map(ToOwned::to_owned),
        }
    }

    /// An error at `field` / `column`.
    #[must_use]
    pub fn at(field: Option<&str>, column: Option<usize>, code: &str, message: &str, value: Option<&str>) -> Self {
        Self {
            field: field.map(ToOwned::to_owned),
            column,
            column_letter: column.map(CellReference::letters),
            code: code.to_owned(),
            message: message.to_owned(),
            value: value.map(|value| value.chars().take(100).collect()),
        }
    }

    /// Read back from the row results' `errors` JSON column.
    #[must_use]
    pub fn from_stored(stored: &Value) -> Self {
        let text = |key: &str| stored.get(key).and_then(Value::as_str);
        Self::at(
            text("field"),
            stored
                .get("column")
                .and_then(Value::as_u64)
                .and_then(|column| usize::try_from(column).ok()),
            text("code").unwrap_or_default(),
            text("message").unwrap_or_default(),
            text("value"),
        )
    }

    /// The `errors` JSON column payload (the letter is derived, so not stored).
    #[must_use]
    pub fn stored(&self) -> Value {
        json!({
            "field": self.field,
            "column": self.column,
            "code": self.code,
            "message": self.message,
            "value": self.value,
        })
    }

    /// Several errors' payload.
    #[must_use]
    pub fn stored_list(errors: &[Self]) -> Value {
        Value::Array(errors.iter().map(Self::stored).collect())
    }

    /// The errors of a stored column.
    #[must_use]
    pub fn list(stored: Option<&Value>) -> Vec<Self> {
        match stored {
            Some(Value::Array(items)) => items.iter().map(Self::from_stored).collect(),
            _ => Vec::new(),
        }
    }
}

/// A preview's counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct ImportCounts {
    pub total: i64,
    pub valid: i64,
    pub invalid: i64,
    pub duplicates: i64,
    pub duplicates_in_file: i64,
    pub matched: i64,
    pub creates: i64,
    pub updates: i64,
    pub skips: i64,
    pub template_rows: i64,
    pub blank_rows: i64,
}

impl ImportCounts {
    /// Read from a stored counts column (missing keys are 0).
    #[must_use]
    pub fn from_json(counts: &Value) -> Self {
        let int = |key: &str| crate::models::count_of_json(counts, key);
        Self {
            total: int("total"),
            valid: int("valid"),
            invalid: int("invalid"),
            duplicates: int("duplicates"),
            duplicates_in_file: int("duplicates_in_file"),
            matched: int("matched"),
            creates: int("creates"),
            updates: int("updates"),
            skips: int("skips"),
            template_rows: int("template_rows"),
            blank_rows: int("blank_rows"),
        }
    }

    /// The stored form, in PHP's key order.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "total": self.total,
            "valid": self.valid,
            "invalid": self.invalid,
            "duplicates": self.duplicates,
            "duplicates_in_file": self.duplicates_in_file,
            "matched": self.matched,
            "creates": self.creates,
            "updates": self.updates,
            "skips": self.skips,
            "template_rows": self.template_rows,
            "blank_rows": self.blank_rows,
        })
    }
}

/// What a commit did (or a chunk so far).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct ImportSummary {
    pub created: i64,
    pub linked: i64,
    pub updated: i64,
    pub skipped: i64,
    pub failed: i64,
    pub reclassified: i64,
    pub duplicates: i64,
    pub invalid: i64,
    /// The commit's run time, once it finished.
    pub duration_seconds: Option<i64>,
}

impl ImportSummary {
    /// Read from a stored counts column.
    #[must_use]
    pub fn from_json(counts: &Value, duration: Option<i64>) -> Self {
        let int = |key: &str| crate::models::count_of_json(counts, key);
        Self {
            created: int("created"),
            linked: int("linked"),
            updated: int("updated"),
            skipped: int("skipped"),
            failed: int("failed"),
            reclassified: int("reclassified"),
            duplicates: int("duplicates"),
            invalid: int("invalid"),
            duration_seconds: duration,
        }
    }
}

/// The uploaded file of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReference {
    /// The disk.
    pub disk: String,
    /// The path on the disk.
    pub path: String,
    /// The uploaded name.
    pub original_name: String,
    /// The size in bytes.
    pub size: i64,
    /// The SHA-256.
    pub sha256: Option<String>,
    /// The format (rows only).
    pub format: Option<SourceFormat>,
}

/// Who, what and when, carried by every event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportAudit {
    /// The session.
    pub session_id: crate::ImportId,
    /// The commit, once there is one.
    pub batch_id: Option<crate::ImportId>,
    /// The importer's key.
    pub importer: String,
    /// The owner.
    pub owner: ModelRef,
    /// The actor.
    pub actor: Option<ModelRef>,
    /// The file.
    pub file: FileReference,
    /// The preview's counts.
    pub counts: ImportCounts,
    /// When.
    pub at: Timestamp,
}

/// A record, by morph name and key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordReference {
    /// The morph name.
    #[serde(rename = "type")]
    pub kind: String,
    /// The key.
    pub id: crate::RecordKey,
}

/// One ledger row as the API shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedRecordView {
    /// The row's number.
    pub row_number: i64,
    /// The record.
    pub record: RecordReference,
    /// What the commit did.
    pub action: RecordAction,
    /// What the undo did.
    pub rollback_outcome: Option<RollbackOutcome>,
    /// Why the undo kept it.
    pub rollback_reason: Option<String>,
}

/// What an undo did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct RollbackReport {
    pub deleted: i64,
    pub handled: i64,
    pub kept_changed: i64,
    pub kept_by_hook: i64,
    pub linked: i64,
    pub missing: i64,
    pub failed: i64,
    /// The records it kept.
    pub kept: Vec<ImportedRecordView>,
}

impl RollbackReport {
    /// Every record it kept (changed, by the hook, linked).
    #[must_use]
    pub fn kept_total(&self) -> i64 {
        self.kept_changed + self.kept_by_hook + self.linked
    }
}

/// Which rows a row listing returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowFilter {
    pub(crate) statuses: Vec<RowStatus>,
    pub(crate) outcome: Option<RowOutcome>,
    pub(crate) field: Option<String>,
    pub(crate) every_row: bool,
}

impl RowFilter {
    /// Every data row — new, update, skip and error — each with a label, in file order.
    #[must_use]
    pub fn all() -> Self {
        Self {
            every_row: true,
            ..Self::default()
        }
    }

    /// Every row the preview flagged: invalid, failed, a duplicate in the file, a match.
    #[must_use]
    pub fn flagged() -> Self {
        Self::status([
            RowStatus::Invalid,
            RowStatus::Failed,
            RowStatus::DuplicateInFile,
            RowStatus::Matched,
        ])
    }

    /// Invalid and failed rows.
    #[must_use]
    pub fn invalid() -> Self {
        Self::status([RowStatus::Invalid, RowStatus::Failed])
    }

    /// Duplicates in the file and matches.
    #[must_use]
    pub fn duplicates() -> Self {
        Self::status([RowStatus::DuplicateInFile, RowStatus::Matched])
    }

    /// Rows in `statuses`.
    #[must_use]
    pub fn status(statuses: impl IntoIterator<Item = RowStatus>) -> Self {
        Self {
            statuses: statuses.into_iter().collect(),
            ..Self::default()
        }
    }

    /// The matched rows the commit updates.
    #[must_use]
    pub fn updates() -> Self {
        Self {
            statuses: vec![RowStatus::Matched],
            outcome: Some(RowOutcome::Update),
            ..Self::default()
        }
    }

    /// The rows the commit creates.
    #[must_use]
    pub fn creates() -> Self {
        Self {
            outcome: Some(RowOutcome::Create),
            ..Self::default()
        }
    }

    /// The rows the commit skips.
    #[must_use]
    pub fn skips() -> Self {
        Self {
            outcome: Some(RowOutcome::Skip),
            ..Self::default()
        }
    }

    /// The invalid rows with an error on `field`.
    #[must_use]
    pub fn field(field: &str) -> Self {
        Self {
            statuses: vec![RowStatus::Invalid, RowStatus::Failed],
            field: Some(field.to_owned()),
            ..Self::default()
        }
    }

    /// Whether it lists the creates.
    #[must_use]
    pub fn lists_creates(&self) -> bool {
        self.outcome == Some(RowOutcome::Create)
    }

    /// Whether plainly valid rows (never stored for a row import) can be in the list.
    #[must_use]
    pub fn lists_valid_rows(&self) -> bool {
        self.every_row || self.lists_creates() || self.statuses.contains(&RowStatus::Valid)
    }
}

/// One row of a listing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowResult {
    /// The row's number.
    pub row_number: i64,
    /// Its status.
    pub status: RowStatus,
    /// What the commit does with it.
    pub outcome: Option<RowOutcome>,
    /// Its errors.
    pub errors: Vec<CellError>,
    /// The record it matched.
    #[serde(rename = "match")]
    pub matched: Option<RecordReference>,
    /// What an update would change.
    pub changes: Vec<crate::definition::FieldChange>,
    /// Its label.
    pub label: Option<String>,
}

/// A saved mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedMapping {
    /// The name.
    pub name: String,
    /// The importer's key.
    pub importer: String,
    /// Normalised header → field.
    pub columns: Vec<(String, String)>,
    /// The headers' signature.
    pub signature: String,
    /// The CSV delimiter it was saved with.
    pub delimiter: Option<String>,
    /// The sheet it was saved with.
    pub sheet: Option<String>,
    /// The header row it was saved with.
    pub header_row: i64,
    /// When it was saved (ISO-8601).
    pub updated_at: Option<String>,
}

/// What [`save_mapping`](crate::actions::SaveMapping) stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveMappingData {
    /// The owner.
    pub owner: ModelRef,
    /// The importer's key.
    pub importer: String,
    /// The name (1–60 characters).
    pub name: String,
    /// Normalised header → field.
    pub columns: Vec<(String, String)>,
    /// The headers' signature.
    pub signature: String,
    /// Who saves it.
    pub actor: Option<ModelRef>,
    /// The CSV delimiter.
    pub delimiter: Option<String>,
    /// The sheet.
    pub sheet: Option<String>,
    /// The header row.
    pub header_row: i64,
    /// The session it comes from.
    pub session_id: Option<crate::ImportId>,
}

impl SaveMappingData {
    /// A mapping from `headers` (as the file shows them) → field.
    #[must_use]
    pub fn from_columns<I, H, F>(
        owner: ModelRef,
        importer: &str,
        name: &str,
        columns: I,
        actor: Option<ModelRef>,
    ) -> Self
    where
        I: IntoIterator<Item = (H, F)>,
        H: Into<String>,
        F: Into<String>,
    {
        let pairs: Vec<(String, String)> = columns
            .into_iter()
            .map(|(header, field)| (header.into(), field.into()))
            .collect();
        let headers: Vec<Option<String>> = pairs.iter().map(|(header, _)| Some(header.clone())).collect();
        let mut normalized: Vec<(String, String)> = Vec::new();
        for (header, field) in &pairs {
            let key = normalize_header(Some(header));
            // A PHP array keeps a reassigned key where it first was.
            match normalized.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, slot)) => slot.clone_from(field),
                None => normalized.push((key, field.clone())),
            }
        }
        Self {
            owner,
            importer: importer.to_owned(),
            name: name.trim().to_owned(),
            columns: normalized,
            signature: crate::mapping::signature(&headers),
            actor,
            delimiter: None,
            sheet: None,
            header_row: 1,
            session_id: None,
        }
    }

    /// The session's current mapping, saved under `name`.
    #[must_use]
    pub fn from_session(session: &crate::models::ImportSession, name: &str, actor: Option<ModelRef>) -> Self {
        let headers = session.header_cells();
        let mut columns: Vec<(String, String)> = Vec::new();
        for (index, field) in crate::support::state::mapping(session).0 {
            let header = headers
                .get(index)
                .map_or_default(|header| normalize_header(header.as_deref()));
            if header.is_empty() {
                continue;
            }
            match columns.iter_mut().find(|(existing, _)| *existing == header) {
                Some((_, slot)) => *slot = field,
                None => columns.push((header, field)),
            }
        }
        Self {
            owner: session.owner(),
            importer: session.importer.clone(),
            name: name.trim().to_owned(),
            columns,
            signature: crate::mapping::signature(&headers),
            actor,
            delimiter: session.delimiter.clone(),
            sheet: session.sheet.clone(),
            header_row: session.header_row,
            session_id: Some(session.id),
        }
    }
}

/// Where an upload comes from: a local file, or a file on a disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSource {
    pub(crate) path: String,
    pub(crate) disk: Option<String>,
    pub(crate) name: Option<String>,
}

impl ImportSource {
    /// A local file (`name` = the name the user gave it; the path's base name by default).
    #[must_use]
    pub fn path(path: impl Into<String>, name: Option<&str>) -> Self {
        Self {
            path: path.into(),
            disk: None,
            name: name.map(ToOwned::to_owned),
        }
    }

    /// A file on `disk`.
    #[must_use]
    pub fn disk(disk: &str, path: impl Into<String>, name: Option<&str>) -> Self {
        Self {
            path: path.into(),
            disk: Some(disk.to_owned()),
            name: name.map(ToOwned::to_owned),
        }
    }

    /// The original file name, never trusted as a path: control characters and slashes become
    /// `_`, at most 255 characters, `upload` when empty.
    #[must_use]
    pub fn original_name(&self) -> String {
        let name = self.name.clone().unwrap_or_else(|| {
            Path::new(&self.path)
                .file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned())
        });
        clean_name(&name, "upload")
    }

    /// The size the disk or file system declares, checked before the file is read.
    pub(crate) async fn declared_size(&self) -> Option<u64> {
        match &self.disk {
            Some(disk) => laravel::storage::disk(disk).ok()?.size(&self.path).await.ok(),
            None => tokio::fs::metadata(&self.path).await.ok().map(|meta| meta.len()),
        }
    }

    /// A local path to read: a disk file is copied into `temp` first.
    pub(crate) async fn local_path(&self, temp: &Path) -> Result<PathBuf, ImportsError> {
        let unreadable = || ImportsError::from(FileRejection::new(RejectionReason::Unreadable));
        if let Some(disk) = &self.disk {
            let target = temp.join("source");
            crate::support::files::copy_to_local(disk, &self.path, &target)
                .await
                .map_err(|_| unreadable())?;
            Ok(target)
        } else {
            let path = PathBuf::from(&self.path);
            if path.is_file() { Ok(path) } else { Err(unreadable()) }
        }
    }
}

/// A file name made safe: control characters and slashes become `_`, trimmed, at most 255
/// characters, `fallback` when empty.
pub(crate) fn clean_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() && (c as u32) < 0x80 || matches!(c, '/' | '\\') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = crate::values::numbers::php_trim(&cleaned);
    let name = if trimmed.is_empty() { fallback } else { trimmed };
    name.chars().take(255).collect()
}

/// What an upload of a sheet starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadData {
    /// The importer's key.
    pub importer: String,
    /// The owner.
    pub owner: ModelRef,
    /// Who uploads.
    pub actor: Option<ModelRef>,
    /// The file.
    pub source: ImportSource,
    /// The sheet to read (XLSX).
    pub sheet: Option<SheetSelector>,
    /// The delimiter (CSV; sniffed when `None`).
    pub delimiter: Option<char>,
    /// The header row.
    pub header_row: u64,
    /// The session's locale (the current one when `None`).
    pub locale: Option<String>,
}

impl UploadData {
    /// An upload of `source` for `owner`.
    #[must_use]
    pub fn new(importer: &str, owner: ModelRef, actor: Option<ModelRef>, source: ImportSource) -> Self {
        Self {
            importer: importer.to_owned(),
            owner,
            actor,
            source,
            sheet: None,
            delimiter: None,
            header_row: 1,
            locale: None,
        }
    }

    /// Reads `sheet`.
    #[must_use]
    pub fn sheet(mut self, sheet: impl Into<SheetSelector>) -> Self {
        self.sheet = Some(sheet.into());
        self
    }

    /// Splits CSV cells at `delimiter`.
    #[must_use]
    pub const fn delimiter(mut self, delimiter: char) -> Self {
        self.delimiter = Some(delimiter);
        self
    }

    /// The header is row `row`.
    #[must_use]
    pub const fn header_row(mut self, row: u64) -> Self {
        self.header_row = row;
        self
    }

    /// In `locale`.
    #[must_use]
    pub fn locale(mut self, locale: &str) -> Self {
        self.locale = Some(locale.to_owned());
        self
    }
}

/// One uploaded file of a file batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedFile {
    /// The local path.
    pub path: PathBuf,
    /// The name the user gave it.
    pub name: String,
}

impl UploadedFile {
    /// A local file named `name`.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, name: &str) -> Self {
        Self {
            path: path.into(),
            name: name.to_owned(),
        }
    }

    pub(crate) fn clean_name(&self) -> String {
        clean_name(&self.name, "file")
    }

    pub(crate) fn extension(&self) -> String {
        extension(&self.name)
    }
}

/// The lower-cased extension of a file name (`PATHINFO_EXTENSION`).
pub(crate) fn extension(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rfind('.') {
        Some(index) => base[index + 1..].to_lowercase(),
        None => String::new(),
    }
}

/// What an upload of files starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadFilesData {
    /// The file importer's key.
    pub importer: String,
    /// The owner.
    pub owner: ModelRef,
    /// Who uploads.
    pub actor: Option<ModelRef>,
    /// The files (a `.zip` is unpacked).
    pub files: Vec<UploadedFile>,
    /// The session's locale.
    pub locale: Option<String>,
}

/// A running phase's progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// Rows done.
    pub processed: i64,
    /// Rows in all.
    pub total: i64,
    /// Percent.
    pub percent: i64,
    /// `validating`, `committing`, `rolling_back` or `idle`.
    pub phase: String,
}

/// What `imports:prune` removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct PruneReport {
    pub files: i64,
    pub row_results: i64,
    pub sessions: i64,
    pub batches: i64,
    pub records: i64,
}

/// What `imports:sweep` did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct SweepReport {
    pub expired: i64,
    pub failed_commits: i64,
    pub failed_rollbacks: i64,
    pub temp_directories: i64,
    pub failed_previews: i64,
}

/// One finding of `imports:doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorFinding {
    /// The check.
    pub check: String,
    /// `ok`, `info`, `warning` or `error`.
    pub level: String,
    /// What it found.
    pub message: String,
}

impl DoctorFinding {
    pub(crate) fn new(check: &str, level: &str, message: impl Into<String>) -> Self {
        Self {
            check: check.to_owned(),
            level: level.to_owned(),
            message: message.into(),
        }
    }
}

/// An option of a choice field, as the API shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionDescriptor {
    /// The stored value.
    pub value: String,
    /// The label.
    pub label: String,
}

/// A field, as the API shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDescriptor {
    /// The name.
    pub name: String,
    /// The label.
    pub label: String,
    /// The type.
    #[serde(rename = "type")]
    pub field_type: FieldType,
    /// Whether it is required.
    pub required: bool,
    /// A choice field's options.
    pub options: Vec<OptionDescriptor>,
    /// The example.
    pub example: String,
    /// The help text.
    pub help: Option<String>,
    /// The header aliases in the locale.
    pub aliases: Vec<String>,
    /// The expected shape (`yyyy-mm-dd`, `0.00`).
    pub format: Option<String>,
    /// Whether the template has it.
    pub in_template: bool,
}

/// An importer, as the API shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImporterDescriptor {
    /// The key.
    pub key: String,
    /// The label.
    pub label: String,
    /// Rows or files.
    pub kind: ImportKind,
    /// The fields.
    pub fields: Vec<FieldDescriptor>,
    /// The duplicate modes.
    pub modes: Vec<DuplicateMode>,
    /// The default mode.
    pub default_mode: Option<DuplicateMode>,
    /// The formats.
    pub formats: Vec<SourceFormat>,
    /// A file importer's extensions.
    pub extensions: Vec<String>,
}

/// A preview's verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    /// The counts.
    pub counts: ImportCounts,
    /// The notice shown when the commit updates records.
    pub update_notice: Option<String>,
    /// The duplicate mode.
    pub mode: DuplicateMode,
    /// The file columns (0-based) mapped to nothing.
    pub unmapped_columns: Vec<usize>,
}

/// One row a chunk wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WrittenRow {
    pub(crate) number: u64,
    pub(crate) action: RecordAction,
    pub(crate) morph: String,
    pub(crate) record: crate::RecordKey,
    pub(crate) content_hash: Option<String>,
}

/// A mapping given by header (or display header) or by column number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingInput {
    /// Column index → field.
    Columns(ColumnMapping),
    /// Header text (or a column number as text) → field (`None` = ignore the column).
    Headers(Vec<(MappingKey, Option<String>)>),
}

/// A key of a header mapping: a header text or a column number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingKey {
    /// A header (as the file or the display shows it).
    Header(String),
    /// A column number (0-based).
    Index(usize),
}

impl From<ColumnMapping> for MappingInput {
    fn from(mapping: ColumnMapping) -> Self {
        Self::Columns(mapping)
    }
}

impl<K: Into<String>, F: Into<String>> FromIterator<(K, F)> for MappingInput {
    fn from_iter<T: IntoIterator<Item = (K, F)>>(iter: T) -> Self {
        Self::Headers(
            iter.into_iter()
                .map(|(key, field)| {
                    let key: String = key.into();
                    (MappingKey::Header(key), Some(field.into()))
                })
                .collect(),
        )
    }
}

/// Header text → field: `session.map([("Asset tag", "asset_tag"), ("Name", "name")])`.
impl<K: Into<String>, F: Into<String>, const N: usize> From<[(K, F); N]> for MappingInput {
    fn from(pairs: [(K, F); N]) -> Self {
        pairs.into_iter().collect()
    }
}

impl MappingInput {
    /// The mapping a JSON body gives (`{"Name": "name", "2": "email"}` — PHP's array keys: a
    /// canonical integer is a column number).
    #[must_use]
    pub fn from_json(value: &Map<String, Value>) -> Self {
        Self::Headers(
            value
                .iter()
                .map(|(key, field)| {
                    let key = match crate::definition::field::php_key(key) {
                        crate::definition::FieldValue::Int(index) => {
                            usize::try_from(index).map_or_else(|_| MappingKey::Header(key.clone()), MappingKey::Index)
                        }
                        _ => MappingKey::Header(key.clone()),
                    };
                    (key, field.as_str().map(ToOwned::to_owned))
                })
                .collect(),
        )
    }
}

/// How the stored file is read again: another sheet (XLSX), delimiter (CSV) or header row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceSettings {
    /// The sheet.
    pub sheet: Option<crate::reading::SheetSelector>,
    /// The delimiter.
    pub delimiter: Option<char>,
    /// The header row.
    pub header_row: Option<u64>,
}
