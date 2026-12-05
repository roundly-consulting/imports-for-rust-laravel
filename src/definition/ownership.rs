//! How an importer's records belong to the import's owner.

use std::fmt;
use std::sync::Arc;

use laravel::db::Condition;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::Value;

/// A condition that puts a host table's rows inside an owner.
pub type OwnerCondition = Arc<dyn Fn(&ModelRef) -> Condition + Send + Sync>;

/// How records belong to the owner: a column holding the owner's key, a morph pair, a custom
/// condition, or no owner at all. Required on every importer (fail closed).
#[derive(Clone)]
pub struct Ownership {
    kind: Kind,
}

#[derive(Clone)]
enum Kind {
    Column(String),
    BelongsTo(String),
    Morph(String),
    Using(OwnerCondition),
    Global,
    Inherit,
}

impl fmt::Debug for Ownership {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.describe())
    }
}

impl PartialEq for Ownership {
    fn eq(&self, other: &Self) -> bool {
        self.describe() == other.describe() && !matches!(self.kind, Kind::Using(_))
    }
}

impl Ownership {
    /// The records hold the owner's key in `column` (`team_id`).
    pub fn column(column: impl Into<String>) -> Self {
        Self {
            kind: Kind::Column(column.into()),
        }
    }

    /// The records belong to the owner through the relation `relation`: its foreign key is
    /// `<relation>_id` (Laravel Rust has no relation reflection, so the column is the convention's).
    pub fn belongs_to(relation: impl Into<String>) -> Self {
        Self {
            kind: Kind::BelongsTo(relation.into()),
        }
    }

    /// The records hold the owner as a morph pair (`<name>_type`, `<name>_id`).
    pub fn morph(name: impl Into<String>) -> Self {
        Self {
            kind: Kind::Morph(name.into()),
        }
    }

    /// A custom condition: the rows inside `owner`. "Does the owner own this record?" is the same
    /// condition, checked with a keyed read.
    pub fn using(condition: impl Fn(&ModelRef) -> Condition + Send + Sync + 'static) -> Self {
        Self {
            kind: Kind::Using(Arc::new(condition)),
        }
    }

    /// The records belong to no owner (a shared catalog).
    #[must_use]
    pub const fn global() -> Self {
        Self { kind: Kind::Global }
    }

    /// A reference field's default: the importer's own rule, applied to the referenced table.
    #[must_use]
    pub const fn inherit() -> Self {
        Self { kind: Kind::Inherit }
    }

    /// The rule's kind: `column`, `belongsTo`, `morph`, `using`, `global` or `inherit`.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self.kind {
            Kind::Column(_) => "column",
            Kind::BelongsTo(_) => "belongsTo",
            Kind::Morph(_) => "morph",
            Kind::Using(_) => "using",
            Kind::Global => "global",
            Kind::Inherit => "inherit",
        }
    }

    /// The column, relation or morph name the rule names.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        match &self.kind {
            Kind::Column(name) | Kind::BelongsTo(name) | Kind::Morph(name) => Some(name),
            _ => None,
        }
    }

    /// Whether the records belong to no owner.
    #[must_use]
    pub const fn is_global(&self) -> bool {
        matches!(self.kind, Kind::Global)
    }

    /// Whether this is [`Ownership::inherit`].
    #[must_use]
    pub const fn is_inherit(&self) -> bool {
        matches!(self.kind, Kind::Inherit)
    }

    /// The column a `column` / `belongs_to` rule compares with the owner's key.
    pub(crate) fn owner_column(&self) -> Option<String> {
        match &self.kind {
            Kind::Column(column) => Some(column.clone()),
            Kind::BelongsTo(relation) => Some(format!("{relation}_id")),
            _ => None,
        }
    }

    /// The custom condition of a `using` rule.
    pub(crate) fn condition(&self) -> Option<&OwnerCondition> {
        match &self.kind {
            Kind::Using(condition) => Some(condition),
            _ => None,
        }
    }

    /// The attributes that put a new record inside the owner (`[("team_id", 7)]`), for a plain
    /// column or a morph rule.
    #[must_use]
    pub fn attributes(&self, owner: &ModelRef) -> Vec<(String, Value)> {
        let key = key_json(&owner.id);
        match &self.kind {
            Kind::Column(column) => vec![(column.clone(), key)],
            Kind::Morph(name) => vec![
                (format!("{name}_type"), Value::String(owner.kind.clone())),
                (format!("{name}_id"), key),
            ],
            _ => Vec::new(),
        }
    }

    /// `kind(name)`, or `kind` for a rule without a name.
    #[must_use]
    pub fn describe(&self) -> String {
        match self.name() {
            Some(name) => format!("{}({name})", self.kind()),
            None => self.kind().to_owned(),
        }
    }
}

/// A key as JSON: a number or a string.
pub(crate) fn key_json(key: &RefKey) -> Value {
    match key {
        RefKey::Int(id) => Value::from(*id),
        RefKey::String(id) => Value::String(id.clone()),
    }
}
