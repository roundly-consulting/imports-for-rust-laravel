//! The host table an importer writes to, and a host row read without knowing its type.

use laravel::db::{self, AnyRow, Expr, FromRow, IntoExpr, col};
use laravel::model::Model;
use laravel::numeric::Decimal;
use laravel::time::Timestamp;
use laravel::time::civil::{Date, DateTime};
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::{Number, Value};

/// The host model an importer (or a reference field) points at: its table, morph name, key and
/// timestamp columns, taken from the model's metadata. The package reads its rows through the
/// table, so no host type is needed at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportTarget {
    /// The table.
    pub table: String,
    /// The morph name (`#[model(morph = "..")]`, or the snake-case struct name).
    pub morph: String,
    /// The key column.
    pub key: String,
    /// The connection, `None` for the default one.
    pub connection: Option<String>,
    /// The `created_at` column, when the model has one.
    pub created_at: Option<String>,
    /// The `updated_at` column, when the model has one.
    pub updated_at: Option<String>,
    /// The soft-delete column: matches include soft-deleted rows and flag them.
    pub deleted_at: Option<String>,
    /// Every column of the model, in field order.
    pub columns: Vec<String>,
}

impl ImportTarget {
    /// The target of model `M`. A `deleted_at` column makes it soft-deleting.
    #[must_use]
    pub fn of<M: Model>() -> Self {
        let columns: Vec<String> = M::META.columns.iter().map(|column| column.name.to_owned()).collect();
        let deleted_at = columns
            .iter()
            .any(|column| column == "deleted_at")
            .then(|| "deleted_at".to_owned());
        Self {
            table: M::META.table.to_owned(),
            morph: M::META.morph.to_owned(),
            key: M::META.key.name().to_owned(),
            connection: M::META.connection.map(ToOwned::to_owned),
            created_at: M::META.created_at.as_ref().map(|stamp| stamp.name.to_owned()),
            updated_at: M::META.updated_at.as_ref().map(|stamp| stamp.name.to_owned()),
            deleted_at,
            columns,
        }
    }

    /// A target by table name, for a table without a model: key `id`, no timestamps.
    pub fn table(table: impl Into<String>, morph: impl Into<String>) -> Self {
        Self {
            table: table.into(),
            morph: morph.into(),
            key: "id".to_owned(),
            connection: None,
            created_at: None,
            updated_at: None,
            deleted_at: None,
            columns: Vec::new(),
        }
    }

    /// Soft deletes in `column`.
    #[must_use]
    pub fn soft_deletes(mut self, column: impl Into<String>) -> Self {
        self.deleted_at = Some(column.into());
        self
    }

    /// No soft deletes, even with a `deleted_at` column.
    #[must_use]
    pub fn without_soft_deletes(mut self) -> Self {
        self.deleted_at = None;
        self
    }

    /// The `created_at` / `updated_at` columns.
    #[must_use]
    pub fn timestamps(mut self, created_at: Option<&str>, updated_at: Option<&str>) -> Self {
        self.created_at = created_at.map(ToOwned::to_owned);
        self.updated_at = updated_at.map(ToOwned::to_owned);
        self
    }

    /// The key column.
    #[must_use]
    pub fn key(mut self, column: impl Into<String>) -> Self {
        self.key = column.into();
        self
    }

    /// A query on the table, on the target's connection.
    pub(crate) fn query(&self) -> db::Builder {
        match &self.connection {
            Some(connection) => db::table(self.table.as_str()).connection(connection.as_str()),
            None => db::table(self.table.as_str()),
        }
    }

    /// A reference to the row with `key`.
    #[must_use]
    pub fn reference(&self, key: RefKey) -> ModelRef {
        ModelRef {
            kind: self.morph.clone(),
            id: key,
        }
    }
}

/// A host row, read without knowing its model: every column as JSON, with its key.
///
/// Importers get it in `update`, `rollback` and `diff`; load your own model with its key
/// (`Asset::find(record.id()?)`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Record {
    /// The morph name of the record's model.
    pub morph: String,
    /// The key column.
    pub key_column: String,
    /// Every column, in the order the database returned them.
    pub columns: Vec<(String, Value)>,
}

impl Record {
    /// A column's value (`None` when the row has no such column).
    #[must_use]
    pub fn get(&self, column: &str) -> Option<&Value> {
        self.columns
            .iter()
            .find(|(name, _)| name == column)
            .map(|(_, value)| value)
    }

    /// Whether the row has the column.
    #[must_use]
    pub fn has(&self, column: &str) -> bool {
        self.columns.iter().any(|(name, _)| name == column)
    }

    /// The record's key.
    #[must_use]
    pub fn key(&self) -> RefKey {
        match self.get(&self.key_column) {
            Some(Value::Number(number)) => number
                .as_i64()
                .map_or_else(|| RefKey::String(number.to_string()), RefKey::Int),
            Some(Value::String(text)) => RefKey::String(text.clone()),
            Some(other) => RefKey::String(other.to_string()),
            None => RefKey::String(String::new()),
        }
    }

    /// The record's integer key.
    #[must_use]
    pub fn id(&self) -> Option<i64> {
        match self.key() {
            RefKey::Int(id) => Some(id),
            RefKey::String(text) => text.parse().ok(),
        }
    }

    /// The record's key as the build's [`RecordKey`](crate::RecordKey), when it spells one
    /// canonically.
    #[must_use]
    pub fn record_key(&self) -> Option<crate::RecordKey> {
        self.key_as()
    }

    /// The record's key as `K` (`i64`, `Uuid` or `Ulid`), when it spells one canonically: for a
    /// referenced model keyed unlike the imported records.
    #[must_use]
    pub fn key_as<K: crate::ImportKey>(&self) -> Option<K> {
        K::from_ref(&self.key())
    }

    /// The reference to the record.
    #[must_use]
    pub fn reference(&self) -> ModelRef {
        ModelRef {
            kind: self.morph.clone(),
            id: self.key(),
        }
    }

    /// A column as text (`None` for null or a missing column).
    #[must_use]
    pub fn text(&self, column: &str) -> Option<String> {
        match self.get(column)? {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            Value::Bool(flag) => Some(if *flag { "1" } else { "0" }.to_owned()),
            other => Some(other.to_string()),
        }
    }

    /// Whether the record is soft-deleted in `target`'s soft-delete column.
    pub(crate) fn trashed(&self, target: &ImportTarget) -> bool {
        target
            .deleted_at
            .as_deref()
            .is_some_and(|column| self.get(column).is_some_and(|value| !value.is_null()))
    }

    pub(crate) fn with_morph(mut self, target: &ImportTarget) -> Self {
        self.morph.clone_from(&target.morph);
        self.key_column.clone_from(&target.key);
        self
    }
}

impl FromRow for Record {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        let names: Vec<String> = row.column_names().into_iter().map(ToOwned::to_owned).collect();
        Ok(Self {
            morph: String::new(),
            key_column: String::new(),
            columns: names
                .into_iter()
                .enumerate()
                .map(|(index, name)| (name, read(row, index)))
                .collect(),
        })
    }
}

fn read(row: &AnyRow, index: usize) -> Value {
    macro_rules! attempt {
        ($($ty:ty => $make:expr),* $(,)?) => {$(
            if let Ok(value) = row.try_get::<Option<$ty>>(index) {
                return value.map_or(Value::Null, $make);
            }
        )*};
    }
    attempt!(
        i64 => Value::from,
        f64 => |value: f64| Number::from_f64(value).map_or(Value::Null, Value::Number),
        bool => Value::Bool,
        String => Value::String,
        Timestamp => |value: Timestamp| Value::String(
            value.to_zoned_datetime(jiff::tz::TimeZone::UTC).datetime().strftime("%Y-%m-%d %H:%M:%S").to_string()
        ),
        DateTime => |value: DateTime| Value::String(value.strftime("%Y-%m-%d %H:%M:%S").to_string()),
        Date => |value: Date| Value::String(value.strftime("%Y-%m-%d").to_string()),
        Value => |value: Value| value,
        Decimal => |value: Decimal| Value::String(value.to_string()),
    );
    Value::Null
}

/// A key bound to a query as the build's `K` (`i64`, `Uuid` or `Ulid`), so PostgreSQL compares a
/// `uuid` column with a `uuid`; a key `K` can't read binds as given (it then matches no row).
fn bind_as<K: crate::ImportKey + IntoExpr>(key: &RefKey) -> Expr {
    match K::from_ref(key) {
        Some(typed) => typed.into_expr(),
        None => match key {
            RefKey::Int(id) => id.into_expr(),
            RefKey::String(id) => id.clone().into_expr(),
        },
    }
}

/// A record key bound to a query, as the build's [`RecordKey`](crate::RecordKey).
pub(crate) fn bind_key(key: &RefKey) -> Expr {
    bind_as::<crate::RecordKey>(key)
}

/// An owner key bound to a query, as the build's [`HostKey`](crate::HostKey).
pub(crate) fn bind_owner_key(key: &RefKey) -> Expr {
    bind_as::<crate::HostKey>(key)
}

/// `column = key`.
pub(crate) fn key_is(column: &str, key: &RefKey) -> laravel::db::Condition {
    col(column).eq(bind_key(key))
}
