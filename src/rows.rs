//! What an importer's callbacks get: [`ImportRow`], [`ImportFile`] and [`ImportContext`].

use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::Date;
use laravel::db::Builder;
use laravel::storage;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::definition::{FieldValue, ImportTarget, Ownership, Record};
use crate::enums::DuplicateMode;
use crate::error::ImportsError;
use crate::reading::Cell;
use crate::scoping::{OwnerScope, scoped};

/// One validated data row, handed to an importer's `create`/`update`: values normalised,
/// coerced and checked; references resolved inside the owner.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportRow {
    pub(crate) number: u64,
    pub(crate) values: Vec<(String, Option<FieldValue>)>,
    pub(crate) raw: Vec<(String, Option<String>)>,
    pub(crate) cells: Vec<(String, Option<Cell>)>,
    pub(crate) references: Vec<(String, Option<Record>)>,
    pub(crate) mapped: Vec<String>,
    pub(crate) store_as: Vec<(String, Option<String>)>,
}

impl ImportRow {
    /// A row with these values (tests and fakes).
    #[must_use]
    pub fn new(number: u64, values: Vec<(String, Option<FieldValue>)>) -> Self {
        let mapped = values.iter().map(|(name, _)| name.clone()).collect();
        let raw = values
            .iter()
            .map(|(name, value)| (name.clone(), value.as_ref().map(FieldValue::as_text)))
            .collect();
        Self {
            number,
            values,
            raw,
            mapped,
            ..Self::default()
        }
    }

    /// The spreadsheet row number a user sees (header = 1).
    #[must_use]
    pub const fn number(&self) -> u64 {
        self.number
    }

    /// A field's value (`None` when blank or not in the row).
    #[must_use]
    pub fn get(&self, field: &str) -> Option<&FieldValue> {
        self.values
            .iter()
            .find(|(name, _)| name == field)
            .and_then(|(_, value)| value.as_ref())
    }

    /// Whether a column was mapped to the field.
    #[must_use]
    pub fn has(&self, field: &str) -> bool {
        self.mapped.iter().any(|name| name == field)
    }

    /// Every mapped or defaulted field's value.
    #[must_use]
    pub fn all(&self) -> &[(String, Option<FieldValue>)] {
        &self.values
    }

    /// The values that are neither null nor empty text.
    #[must_use]
    pub fn filled(&self) -> Vec<(String, FieldValue)> {
        self.values
            .iter()
            .filter_map(|(name, value)| match value {
                Some(FieldValue::Text(text)) if text.is_empty() => None,
                Some(value) => Some((name.clone(), value.clone())),
                None => None,
            })
            .collect()
    }

    /// Only these fields' values.
    #[must_use]
    pub fn only(&self, fields: &[&str]) -> Vec<(String, Option<FieldValue>)> {
        self.values
            .iter()
            .filter(|(name, _)| fields.contains(&name.as_str()))
            .cloned()
            .collect()
    }

    /// Every value but these fields'.
    #[must_use]
    pub fn except(&self, fields: &[&str]) -> Vec<(String, Option<FieldValue>)> {
        self.values
            .iter()
            .filter(|(name, _)| !fields.contains(&name.as_str()))
            .cloned()
            .collect()
    }

    /// A text value (text, email, choice and reference fields; other values as text).
    #[must_use]
    pub fn text(&self, field: &str) -> Option<String> {
        self.get(field).map(FieldValue::as_text)
    }

    /// An integer value.
    #[must_use]
    pub fn int(&self, field: &str) -> Option<i64> {
        match self.get(field)? {
            FieldValue::Int(value) => Some(*value),
            other => other.as_text().parse().ok(),
        }
    }

    /// A decimal value, as its exact decimal string.
    #[must_use]
    pub fn decimal(&self, field: &str) -> Option<String> {
        self.get(field).map(FieldValue::as_text)
    }

    /// A boolean value.
    #[must_use]
    pub fn bool(&self, field: &str) -> Option<bool> {
        match self.get(field)? {
            FieldValue::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// A date value.
    #[must_use]
    pub fn date(&self, field: &str) -> Option<Date> {
        match self.get(field)? {
            FieldValue::Date(value) => Some(*value),
            FieldValue::DateTime(value) => Some(value.to_zoned_datetime(jiff::tz::TimeZone::UTC).date()),
            _ => None,
        }
    }

    /// A date-time value.
    #[must_use]
    pub fn datetime(&self, field: &str) -> Option<Timestamp> {
        match self.get(field)? {
            FieldValue::DateTime(value) => Some(*value),
            FieldValue::Date(value) => value
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .ok()
                .map(|zoned| zoned.timestamp()),
            _ => None,
        }
    }

    /// Every value, ready for an insert: a reference field becomes its `store_as()` column
    /// holding the referenced key (`vendor_id => 5`), or is left out when it declares none.
    #[must_use]
    pub fn attributes(&self) -> Vec<(String, Value)> {
        let mut attributes = Vec::new();
        for (field, value) in &self.values {
            let is_reference = self.references.iter().any(|(name, _)| name == field)
                || self.store_as.iter().any(|(name, _)| name == field);
            if !is_reference {
                attributes.push((field.clone(), value.as_ref().map_or(Value::Null, FieldValue::to_json)));
                continue;
            }
            if let Some(column) = self.store_column(field) {
                let key = self.reference(field).map_or(Value::Null, |record| {
                    crate::definition::ownership::key_json(&record.key())
                });
                attributes.push((column, key));
            }
        }
        attributes
    }

    /// Like [`attributes`](Self::attributes), restricted to the mapped fields whose cell was not
    /// blank: what an update should write. A blank cell keeps the stored value.
    #[must_use]
    pub fn changes(&self) -> Vec<(String, Value)> {
        let attributes = self.attributes();
        let mut changes = Vec::new();
        for field in &self.mapped {
            if !self.raw_filled(field) {
                continue;
            }
            let is_reference = self.references.iter().any(|(name, _)| name == field)
                || self.store_as.iter().any(|(name, _)| name == field);
            let column = if is_reference {
                self.store_column(field)
            } else {
                Some(field.clone())
            };
            if let Some(column) = column
                && let Some((_, value)) = attributes.iter().find(|(name, _)| *name == column)
                && !changes.iter().any(|(name, _): &(String, Value)| *name == column)
            {
                changes.push((column, value.clone()));
            }
        }
        changes
    }

    /// Whether the field's cell was mapped and not blank.
    #[must_use]
    pub fn filled_in(&self, field: &str) -> bool {
        self.has(field) && self.raw_filled(field)
    }

    /// The referenced record of a reference field.
    #[must_use]
    pub fn reference(&self, field: &str) -> Option<&Record> {
        self.references
            .iter()
            .find(|(name, _)| name == field)
            .and_then(|(_, record)| record.as_ref())
    }

    /// The referenced record's integer key.
    #[must_use]
    pub fn reference_id(&self, field: &str) -> Option<i64> {
        self.reference(field).and_then(Record::id)
    }

    /// The referenced record's key as `K` (`i64`, `Uuid` or `Ulid`), when it spells one
    /// canonically: `row.reference_key::<Uuid>("vendor")`.
    #[must_use]
    pub fn reference_key<K: crate::ImportKey>(&self, field: &str) -> Option<K> {
        self.reference(field).and_then(Record::key_as)
    }

    /// The cell's text as the file had it.
    #[must_use]
    pub fn raw(&self, field: &str) -> Option<&str> {
        self.raw
            .iter()
            .find(|(name, _)| name == field)
            .and_then(|(_, raw)| raw.as_deref())
    }

    /// The cell as the reader found it.
    #[must_use]
    pub fn cell(&self, field: &str) -> Option<&Cell> {
        self.cells
            .iter()
            .find(|(name, _)| name == field)
            .and_then(|(_, cell)| cell.as_ref())
    }

    fn raw_filled(&self, field: &str) -> bool {
        self.raw(field).is_some_and(|raw| !raw.trim().is_empty())
    }

    fn store_column(&self, field: &str) -> Option<String> {
        self.store_as
            .iter()
            .find(|(name, _)| name == field)
            .and_then(|(_, column)| column.clone())
    }
}

/// One file of a file batch, handed to a file importer's `create`. Its name is the sanitised
/// original (metadata only); the bytes sit on the import disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportFile {
    /// The file's position in the batch.
    pub index: u64,
    /// The sanitised original name.
    pub name: String,
    /// The lower-case extension, without the dot.
    pub extension: String,
    /// The size in bytes.
    pub size: u64,
    /// The SHA-256 of the bytes.
    pub sha256: String,
    pub(crate) disk: String,
    pub(crate) stored_path: String,
}

impl ImportFile {
    /// A file (tests and fakes).
    #[must_use]
    pub fn new(index: u64, name: &str, disk: &str, stored_path: &str, size: u64, sha256: &str) -> Self {
        let extension = name
            .rsplit_once('.')
            .map_or_default(|(_, extension)| extension.to_lowercase());
        Self {
            index,
            name: name.to_owned(),
            extension,
            size,
            sha256: sha256.to_owned(),
            disk: disk.to_owned(),
            stored_path: stored_path.to_owned(),
        }
    }

    /// The file's bytes.
    ///
    /// # Errors
    ///
    /// When the staged file is gone or the disk fails.
    pub async fn contents(&self) -> Result<Vec<u8>, ImportsError> {
        let disk = storage::disk(&self.disk)?;
        let bytes = disk.get_with_limit(&self.stored_path, self.size.max(1)).await?;
        Ok(bytes.to_vec())
    }

    /// Copies the file to `disk` under a generated name (never the original name) and returns
    /// the path. Not covered by the commit transaction.
    ///
    /// # Errors
    ///
    /// When either disk fails.
    pub async fn store_on(&self, disk: &str, directory: Option<&str>) -> Result<String, ImportsError> {
        let name = if self.extension.is_empty() {
            crate::support::ulid_text()
        } else {
            format!("{}.{}", crate::support::ulid_text(), self.extension)
        };
        let path = match directory.map(|directory| directory.trim_matches('/')) {
            Some(directory) if !directory.is_empty() => format!("{directory}/{name}"),
            _ => name,
        };
        let from = storage::disk(&self.disk)?;
        let to = storage::disk(disk)?;
        from.copy_to_disk_as(&to, &self.stored_path, &path).await?;
        Ok(path)
    }
}

/// What an importer callback knows about the import it runs in.
#[derive(Clone)]
pub struct ImportContext {
    /// The owner.
    pub owner: ModelRef,
    /// The actor, when known.
    pub actor: Option<ModelRef>,
    /// The importer's key.
    pub importer: String,
    /// The session.
    pub session_id: crate::ImportId,
    /// The batch, while committing.
    pub batch_id: Option<crate::ImportId>,
    /// The duplicate mode.
    pub mode: DuplicateMode,
    /// The session locale.
    pub locale: String,
    /// The session timezone.
    pub timezone: String,
    pub(crate) ownership: Ownership,
    pub(crate) scope: Arc<dyn OwnerScope>,
}

impl std::fmt::Debug for ImportContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ImportContext")
            .field("owner", &self.owner)
            .field("importer", &self.importer)
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl ImportContext {
    /// A query on a host table, constrained to the owner (by the importer's rule unless another
    /// is given).
    ///
    /// # Errors
    ///
    /// [`ImportsError::Unscoped`] when the rule can't constrain it.
    pub fn query(&self, target: &ImportTarget, rule: Option<&Ownership>) -> Result<Builder, ImportsError> {
        scoped(&self.scope, target, &self.owner, rule.unwrap_or(&self.ownership), false)
    }

    /// The attributes that put a new record inside the owner (`[("team_id", 7)]`).
    #[must_use]
    pub fn owner_attributes(&self) -> Vec<(String, Value)> {
        self.ownership.attributes(&self.owner)
    }

    /// The owner's key, as the build's [`HostKey`](crate::HostKey).
    ///
    /// # Errors
    ///
    /// [`ImportsError::Row`] when the owner's key is not one (an integer, or the built UUID / ULID).
    pub fn owner_id(&self) -> Result<crate::HostKey, ImportsError> {
        <crate::HostKey as crate::ImportKey>::from_ref(&self.owner.id).ok_or_else(|| {
            let kind = if crate::host_key_type() == "bigint" {
                "an integer"
            } else {
                crate::host_key_type()
            };
            ImportsError::Row(format!("The owner key [{}] is not {kind}.", self.owner.id))
        })
    }

    /// The owner scope.
    #[must_use]
    pub fn scope(&self) -> Arc<dyn OwnerScope> {
        Arc::clone(&self.scope)
    }
}
