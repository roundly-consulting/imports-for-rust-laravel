//! The importer contracts a host implements: [`Importer`] (spreadsheet rows) and
//! [`FileImporter`] (a batch of files), and the small types they return.

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::Value;

use super::field::Field;
use super::keys::{FileKey, NaturalKey};
use super::limits::Limits;
use super::ownership::Ownership;
use super::target::{ImportTarget, Record, key_is};
use super::value::{FieldValue, Label};
use crate::config::ImportsConfig;
use crate::enums::{DuplicateMode, FieldType, ImportOperation, RollbackOutcome, SourceFormat};
use crate::error::ImportsError;
use crate::rows::{ImportContext, ImportFile, ImportRow};

/// An importer of spreadsheet rows into a host table.
///
/// ```ignore
/// struct AssetsImporter;
///
/// #[async_trait]
/// impl Importer for AssetsImporter {
///     fn key(&self) -> String { "assets".into() }
///     fn ownership(&self) -> Ownership { Ownership::column("team_id") }
///     async fn authorize(&self, _: Option<&ModelRef>, _: &ModelRef, _: ImportOperation) -> bool { true }
///     fn target(&self) -> ImportTarget { ImportTarget::of::<Asset>() }
///     fn fields(&self) -> Vec<Field> { vec![Field::text("name").required()] }
///     async fn create(&self, row: &ImportRow, context: &ImportContext) -> Result<RecordWrite, ImportsError> {
///         let asset = create!(Asset { name: row.text("name").unwrap_or_default(), team_id: context.owner_id()? }).await?;
///         Ok(RecordWrite::created(asset.id))
///     }
/// }
/// ```
#[async_trait]
pub trait Importer: Send + Sync + 'static {
    /// The importer's key, `^[a-z][a-z0-9_.-]{0,63}$`, unique in the registry. Saved mappings
    /// and the ledger are keyed by it.
    fn key(&self) -> String;

    /// The label: a translation key or text, or a locale map. Default: the key as a headline.
    fn label(&self) -> Label {
        Label::Text(headline(&self.key()))
    }

    /// How the records belong to the import's owner. Required: fail closed.
    fn ownership(&self) -> Ownership;

    /// Whether `actor` may perform `operation` for `owner`. Required: fail closed.
    async fn authorize(&self, actor: Option<&ModelRef>, owner: &ModelRef, operation: ImportOperation) -> bool;

    /// The target table; duplicate matching starts from it.
    fn target(&self) -> ImportTarget;

    /// The importable columns.
    fn fields(&self) -> Vec<Field>;

    /// Turns a validated row into a saved record, inside the owner. Returning an existing record
    /// ([`RecordWrite::linked`]) is fine: it is never removed by undo.
    async fn create(&self, row: &ImportRow, context: &ImportContext) -> Result<RecordWrite, ImportsError>;

    /// Whether the importer has an `update` callback (offers the Update mode).
    fn supports_update(&self) -> bool {
        false
    }

    /// Updates a matched record. Required when `supports_update()` is true.
    async fn update(
        &self,
        _record: &Record,
        _row: &ImportRow,
        _context: &ImportContext,
    ) -> Result<RecordWrite, ImportsError> {
        Err(ImportsError::Row(format!(
            "Importer [{}] does not support updates.",
            self.key()
        )))
    }

    /// How a row finds the existing record it duplicates; `None` = no duplicate detection.
    fn natural_key(&self) -> Option<NaturalKey> {
        None
    }

    /// What makes a row unique within one file, without matching existing records.
    fn unique_in_file(&self) -> Option<FileKey> {
        None
    }

    /// The field whose cell names a row in the preview; `None` = the natural key's value.
    fn label_field(&self) -> Option<String> {
        None
    }

    /// The duplicate modes offered.
    fn modes(&self) -> Vec<DuplicateMode> {
        if self.supports_update() {
            vec![DuplicateMode::Skip, DuplicateMode::Update, DuplicateMode::CreateNew]
        } else {
            vec![DuplicateMode::Skip, DuplicateMode::CreateNew]
        }
    }

    /// The default duplicate mode.
    fn default_mode(&self) -> DuplicateMode {
        DuplicateMode::Skip
    }

    /// What an update would change, for the preview: row fields against the same-named columns.
    fn diff(&self, record: &Record, row: &ImportRow) -> Vec<FieldChange> {
        default_diff(&self.fields(), record, row)
    }

    /// The accepted formats.
    fn formats(&self) -> Vec<SourceFormat> {
        vec![SourceFormat::Csv, SourceFormat::Xlsx]
    }

    /// The file limits.
    fn limits(&self) -> Limits {
        Limits::from_config()
    }

    /// Undoes one created, unchanged record. Default: deletes it (a soft delete on a
    /// soft-deleting target).
    async fn rollback(&self, record: &Record, _context: &ImportContext) -> Result<RollbackOutcome, ImportsError> {
        delete_record(&self.target(), record).await?;
        Ok(RollbackOutcome::Deleted)
    }

    /// How undo decides a created record changed after the import.
    fn change_detection(&self) -> ChangeDetection {
        ChangeDetection::checksum()
    }

    /// The attributes undo compares. Default: every column but the key and the timestamps.
    fn checksum_attributes(&self, record: &Record) -> Vec<(String, Value)> {
        default_checksum_attributes(&self.target(), &self.change_detection(), record)
    }
}

/// An importer of a batch of files (photos, documents).
#[async_trait]
pub trait FileImporter: Send + Sync + 'static {
    /// The importer's key.
    fn key(&self) -> String;

    /// The label. Default: the key as a headline.
    fn label(&self) -> Label {
        Label::Text(headline(&self.key()))
    }

    /// How the records belong to the import's owner.
    fn ownership(&self) -> Ownership;

    /// Whether `actor` may perform `operation` for `owner`.
    async fn authorize(&self, actor: Option<&ModelRef>, owner: &ModelRef, operation: ImportOperation) -> bool;

    /// The table the records land in (undo reads them back from it).
    fn target(&self) -> ImportTarget;

    /// Which files it accepts.
    fn accepts(&self) -> FileRules;

    /// Turns one file into a saved record.
    async fn create(&self, file: &ImportFile, context: &ImportContext) -> Result<RecordWrite, ImportsError>;

    /// How duplicates are found.
    fn duplicate_check(&self) -> FileDuplicates {
        FileDuplicates::Ledger
    }

    /// Undoes one created, unchanged record. Default: deletes it.
    async fn rollback(&self, record: &Record, _context: &ImportContext) -> Result<RollbackOutcome, ImportsError> {
        delete_record(&self.target(), record).await?;
        Ok(RollbackOutcome::Deleted)
    }

    /// How undo decides a created record changed.
    fn change_detection(&self) -> ChangeDetection {
        ChangeDetection::checksum()
    }

    /// The attributes undo compares.
    fn checksum_attributes(&self, record: &Record) -> Vec<(String, Value)> {
        default_checksum_attributes(&self.target(), &self.change_detection(), record)
    }
}

/// What `create` or `update` wrote: the record's key, and whether it is new.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordWrite {
    /// The record's key.
    pub key: RefKey,
    /// Whether the record was created (undo may remove it) or already existed (linked).
    pub created: bool,
}

impl RecordWrite {
    /// A newly created record.
    pub fn created(key: impl Into<RefKey>) -> Self {
        Self {
            key: key.into(),
            created: true,
        }
    }

    /// An existing record the row points at (never removed by undo).
    pub fn linked(key: impl Into<RefKey>) -> Self {
        Self {
            key: key.into(),
            created: false,
        }
    }
}

/// How undo decides a created record changed after the import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeDetection {
    /// A checksum of its attributes (only `Some` attributes when given).
    Checksum(Option<Vec<String>>),
    /// Its `updated_at`.
    UpdatedAt,
}

impl ChangeDetection {
    /// A checksum of every attribute but the key and timestamps.
    #[must_use]
    pub const fn checksum() -> Self {
        Self::Checksum(None)
    }

    /// A checksum of these attributes only.
    pub fn checksum_of<I, S>(attributes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::Checksum(Some(attributes.into_iter().map(Into::into).collect()))
    }

    /// Whether the strategy is a checksum.
    #[must_use]
    pub const fn uses_checksum(&self) -> bool {
        matches!(self, Self::Checksum(_))
    }

    /// The stored strategy name.
    #[must_use]
    pub const fn strategy(&self) -> &'static str {
        match self {
            Self::Checksum(_) => "checksum",
            Self::UpdatedAt => "updated_at",
        }
    }
}

/// One field an update would change: from the record's value to the row's.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FieldChange {
    /// The field.
    pub field: String,
    /// The record's value.
    pub from: Option<String>,
    /// The row's value.
    pub to: Option<String>,
}

impl FieldChange {
    /// A value as the preview compares it: dates as `Y-m-d[ H:i:s]`, booleans as `1`/`0`.
    #[must_use]
    pub fn comparable(value: Option<&FieldValue>) -> Option<String> {
        value.map(FieldValue::as_text)
    }

    /// A stored column's value, compared the same way.
    #[must_use]
    pub fn comparable_json(value: Option<&Value>) -> Option<String> {
        match value? {
            Value::Null => None,
            Value::Bool(flag) => Some(if *flag { "1" } else { "0" }.to_owned()),
            Value::String(text) => Some(
                text.strip_suffix(" 00:00:00")
                    .filter(|date| date.len() == 10)
                    .map_or_else(|| text.clone(), ToOwned::to_owned),
            ),
            Value::Number(number) => Some(number.to_string()),
            other => Some(other.to_string()),
        }
    }
}

/// Which files a file importer accepts: an extension allow-list and a size cap (KB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRules {
    /// Lower-case extensions without the dot; empty = any.
    pub extensions: Vec<String>,
    /// The size cap in KB (`None` = the config's `max_file_size_for_files_kb`).
    pub max_size_kb: Option<u64>,
}

impl FileRules {
    /// Only these extensions.
    pub fn extensions<I, S>(extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            extensions: extensions
                .into_iter()
                .map(|extension| extension.as_ref().trim_start_matches('.').to_lowercase())
                .collect(),
            max_size_kb: None,
        }
    }

    /// Any extension.
    #[must_use]
    pub const fn any() -> Self {
        Self {
            extensions: Vec::new(),
            max_size_kb: None,
        }
    }

    /// A size cap in KB (at least 1).
    #[must_use]
    pub fn max_size(mut self, kilobytes: u64) -> Self {
        self.max_size_kb = Some(kilobytes.max(1));
        self
    }

    /// The size cap in bytes.
    #[must_use]
    pub fn max_bytes(&self) -> u64 {
        self.max_size_kb
            .unwrap_or_else(|| u64::try_from(ImportsConfig::current().max_file_size_files.get()).unwrap_or(u64::MAX))
            .saturating_mul(1024)
    }

    /// Whether the extension is accepted.
    #[must_use]
    pub fn allows(&self, extension: &str) -> bool {
        self.extensions.is_empty()
            || self
                .extensions
                .iter()
                .any(|allowed| *allowed == extension.to_lowercase())
    }
}

/// A host's own duplicate check: the existing record for a file's SHA-256 inside the owner.
pub type FileDuplicateCheck = std::sync::Arc<
    dyn Fn(String, ModelRef) -> futures_util::future::BoxFuture<'static, Result<Option<RefKey>, ImportsError>>
        + Send
        + Sync,
>;

/// How a file batch finds duplicates.
#[derive(Clone, Default)]
pub enum FileDuplicates {
    /// By SHA-256 against this owner's earlier, not rolled-back imports of the importer (and
    /// within the batch).
    #[default]
    Ledger,
    /// A host check.
    Using(FileDuplicateCheck),
    /// None.
    None,
}

impl std::fmt::Debug for FileDuplicates {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.strategy())
    }
}

impl FileDuplicates {
    /// The strategy name.
    #[must_use]
    pub const fn strategy(&self) -> &'static str {
        match self {
            Self::Ledger => "ledger",
            Self::Using(_) => "using",
            Self::None => "none",
        }
    }
}

/// `team_members` → `Team Members` (Laravel's `Str::headline`).
pub(crate) fn headline(key: &str) -> String {
    key.split(|c: char| c == '_' || c == '-' || c == '.' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn default_diff(fields: &[Field], record: &Record, row: &ImportRow) -> Vec<FieldChange> {
    let mut changes = Vec::new();
    for field in fields {
        if !row.filled_in(&field.name) || field.field_type == FieldType::Reference {
            continue;
        }
        let to = FieldChange::comparable(row.get(&field.name));
        let from = match (field.field_type, record.get(&field.name)) {
            // PostgreSQL and MySQL hand a whole DECIMAL (5.00) back as an integer; PHP reads the
            // column's own text, scale included.
            (FieldType::Decimal, Some(Value::Number(number))) if field.scale > 0 && !number.is_f64() => {
                Some(format!("{number}.{}", "0".repeat(usize::from(field.scale))))
            }
            (_, value) => FieldChange::comparable_json(value),
        };
        if from != to {
            changes.push(FieldChange {
                field: field.name.clone(),
                from,
                to,
            });
        }
    }
    changes
}

fn default_checksum_attributes(
    target: &ImportTarget,
    detection: &ChangeDetection,
    record: &Record,
) -> Vec<(String, Value)> {
    if let ChangeDetection::Checksum(Some(only)) = detection {
        return record
            .columns
            .iter()
            .filter(|(name, _)| only.contains(name))
            .cloned()
            .collect();
    }
    let skip = [
        Some(target.key.as_str()),
        target.created_at.as_deref(),
        target.updated_at.as_deref(),
        Some("deleted_at"),
    ];
    record
        .columns
        .iter()
        .filter(|(name, _)| !skip.contains(&Some(name.as_str())))
        .cloned()
        .collect()
}

/// Deletes a record by key: a soft delete on a soft-deleting target.
pub(crate) async fn delete_record(target: &ImportTarget, record: &Record) -> Result<(), ImportsError> {
    let query = target.query().filter(key_is(&target.key, &record.key()));
    if let Some(column) = &target.deleted_at {
        let now = laravel::time::Timestamp::now();
        let mut values = laravel::db::Values::new().set(column.as_str(), now);
        if let Some(updated_at) = &target.updated_at {
            values = values.set(updated_at.as_str(), now);
        }
        query.update(values).await?;
    } else {
        query.delete().await?;
    }
    Ok(())
}
