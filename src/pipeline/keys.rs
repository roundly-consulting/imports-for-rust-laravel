//! Keys: the natural key's and the file-only key's parts, key values, in-file duplicates, and the
//! owner-scoped lookups of references and existing records (PHP `KeyPart`, `KeyValues`,
//! `InFileKeys`, `ReferenceResolver`, `NaturalKeyMatcher`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{Condition, Expr, col};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::definition::{Field, FieldValue, ImportTarget, Importer, Ownership, Record};
use crate::enums::FieldType;
use crate::error::ImportsError;
use crate::scoping::{OwnerScope, scoped};

/// A key tuple: column → value, one pair per key part.
pub(crate) type KeyTuple = Vec<(String, String)>;

/// One part of a key candidate: the field, the column it lives in, and whether it is a
/// reference (matched by the referenced record's key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyPart {
    pub(crate) field: String,
    pub(crate) column: String,
    pub(crate) reference: bool,
}

/// Every candidate of a key, resolved. A name the validator would refuse resolves to a plain
/// part of that name.
pub(crate) fn candidates(importer: &dyn Importer, candidates: &[Vec<String>]) -> Vec<Vec<KeyPart>> {
    let fields = importer.fields();
    candidates
        .iter()
        .map(|names| {
            names
                .iter()
                .map(|name| {
                    let field = fields.iter().find(|field| field.name == *name).or_else(|| {
                        fields.iter().find(|field| {
                            field.field_type == FieldType::Reference && field.store_as.as_deref() == Some(name.as_str())
                        })
                    });
                    resolve(name, field)
                })
                .collect()
        })
        .collect()
}

fn resolve(name: &str, field: Option<&Field>) -> KeyPart {
    match field {
        Some(field) if field.field_type == FieldType::Reference => KeyPart {
            field: field.name.clone(),
            column: field.store_as.clone().unwrap_or_else(|| name.to_owned()),
            reference: true,
        },
        _ => KeyPart {
            field: name.to_owned(),
            column: name.to_owned(),
            reference: false,
        },
    }
}

/// A value as a key: `None` for null or empty; lower-cased when case-insensitive.
pub(crate) fn of_value(value: Option<&FieldValue>, case_insensitive: bool) -> Option<String> {
    let text = match value? {
        FieldValue::Bool(flag) => if *flag { "1" } else { "0" }.to_owned(),
        other => other.as_text(),
    };
    fold(text, case_insensitive)
}

/// A stored column value as a key (PHP's string cast of the attribute).
pub(crate) fn of_json(value: Option<&Value>, case_insensitive: bool) -> Option<String> {
    let text = match value? {
        Value::Null | Value::Array(_) | Value::Object(_) => return None,
        Value::Bool(flag) => if *flag { "1" } else { "0" }.to_owned(),
        Value::Number(number) => match number.as_i64() {
            Some(int) => int.to_string(),
            None => crate::values::strings::php_float_string(number.as_f64().unwrap_or_default()),
        },
        Value::String(text) => text
            .strip_suffix(" 00:00:00")
            .filter(|date| date.len() == 10)
            .map_or_else(|| text.clone(), ToOwned::to_owned),
    };
    fold(text, case_insensitive)
}

fn fold(text: String, case_insensitive: bool) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    Some(if case_insensitive { text.to_lowercase() } else { text })
}

/// The keys a file has shown so far, across preview windows.
#[derive(Debug, Default)]
pub(crate) struct InFileKeys {
    keys: HashSet<Vec<u8>>,
    records: HashSet<String>,
    file_keys: HashMap<Vec<u8>, u64>,
}

impl InFileKeys {
    pub(crate) fn seen_any(&self, digests: &[Vec<u8>]) -> bool {
        digests.iter().any(|digest| self.keys.contains(digest))
    }

    pub(crate) fn add(&mut self, digests: Vec<Vec<u8>>, record: Option<String>) {
        self.keys.extend(digests);
        if let Some(record) = record {
            self.records.insert(record);
        }
    }

    /// The earlier row that holds any of these file-only key digests.
    pub(crate) fn file_row_for(&self, digests: &[Vec<u8>]) -> Option<u64> {
        digests.iter().find_map(|digest| self.file_keys.get(digest).copied())
    }

    /// Remembers a row's file-only key digests; the first row holding a key keeps it.
    pub(crate) fn add_file_keys(&mut self, digests: Vec<Vec<u8>>, row: u64) {
        for digest in digests {
            self.file_keys.entry(digest).or_insert(row);
        }
    }

    pub(crate) fn seen_record(&self, record: &str) -> bool {
        self.records.contains(record)
    }
}

/// `column IN (values)`, or `LOWER(column) IN (values)` when case-insensitive. A reference part
/// compares record keys, bound as integers.
pub(crate) fn where_in(target: &ImportTarget, column: &str, values: &[String], case_insensitive: bool) -> Condition {
    let ints: Option<Vec<i64>> = values.iter().map(|value| value.parse::<i64>().ok()).collect();
    if case_insensitive {
        // The column is developer-declared and quoted; the values are bound.
        let driver = target
            .connection
            .as_deref()
            .map_or_else(laravel::db::default_connection, laravel::db::connection)
            .map(|connection| connection.driver())
            .ok();
        let quoted = match driver {
            Some(laravel::db::Driver::MySql | laravel::db::Driver::MariaDb) => {
                format!("`{}`", column.replace('`', "``"))
            }
            _ => format!("\"{}\"", column.replace('"', "\"\"")),
        };
        let lower = Expr::from(laravel::db::raw!(AssertSqlSafe(format!("LOWER({quoted})"))));
        return lower.is_in(values.to_vec());
    }
    match ints {
        Some(ints) if is_key_column(target, column) => col(column).is_in(ints),
        _ => col(column).is_in(values.to_vec()),
    }
}

/// Whether `column` holds record keys (the key, or a `*_id` column), compared as integers.
fn is_key_column(target: &ImportTarget, column: &str) -> bool {
    column == target.key || column.ends_with("_id")
}

/// What a reference cell resolved to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Resolved {
    Found(Record),
    Unknown,
    Ambiguous,
}

/// The distinct values (case-folded when `case_insensitive`), in first-seen order.
fn distinct(values: &[String], case_insensitive: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let key = if case_insensitive {
            value.to_lowercase()
        } else {
            value.clone()
        };
        if seen.insert(key.clone()) {
            out.push(key);
        }
    }
    out
}

/// Resolves every distinct value of a reference field inside the owner, column by column of
/// `by()`: the first column that finds a value decides it. Keyed by the (case-folded) value.
pub(crate) async fn resolve_references(
    field: &Field,
    values: &[String],
    owner: &ModelRef,
    rule: &Ownership,
    scope: &Arc<dyn OwnerScope>,
) -> Result<HashMap<String, Resolved>, ImportsError> {
    let Some(target) = &field.target else {
        return Ok(HashMap::new());
    };
    let mut results = HashMap::new();
    let mut remaining = distinct(values, field.case_insensitive);
    for column in &field.lookup {
        if remaining.is_empty() {
            break;
        }
        let wanted: HashSet<&str> = remaining.iter().map(String::as_str).collect();
        let mut found: HashMap<String, Vec<Record>> = HashMap::new();
        for chunk in remaining.chunks(500) {
            let query = scoped(scope, target, owner, rule, false)?.filter(where_in(
                target,
                column,
                chunk,
                field.case_insensitive,
            ));
            for record in query.get::<Record>().await? {
                let record = record.with_morph(target);
                let Some(key) = of_json(record.get(column), field.case_insensitive) else {
                    continue;
                };
                if !wanted.contains(key.as_str()) {
                    continue;
                }
                found.entry(key).or_default().push(record);
            }
        }
        drop(wanted);
        remaining.retain(|value| !found.contains_key(value));
        for (key, mut records) in found {
            let result = if records.len() == 1 {
                Resolved::Found(records.remove(0))
            } else {
                Resolved::Ambiguous
            };
            results.insert(key, result);
        }
    }
    for key in remaining {
        results.insert(key, Resolved::Unknown);
    }
    Ok(results)
}

/// The existing records (soft-deleted ones too) each candidate's key tuples match, inside the
/// owner: candidate → key string → records.
pub(crate) async fn find_matches(
    target: &ImportTarget,
    candidates: &[Vec<KeyPart>],
    case_insensitive: bool,
    keys: &[(usize, Vec<KeyTuple>)],
    owner: &ModelRef,
    rule: &Ownership,
    scope: &Arc<dyn OwnerScope>,
) -> Result<HashMap<(usize, String), Vec<Record>>, ImportsError> {
    let mut found: HashMap<(usize, String), Vec<Record>> = HashMap::new();
    for (candidate, tuples) in keys {
        let Some(parts) = candidates.get(*candidate) else {
            continue;
        };
        if tuples.is_empty() || parts.is_empty() {
            continue;
        }
        // A reference compares a record key: exact, and LOWER() on an integer column fails.
        let folded =
            |column: &str| case_insensitive && !parts.iter().any(|part| part.column == column && part.reference);
        for chunk in tuples.chunks(250) {
            // Soft-deleted records too: the host's unique index still covers them, so a row that
            // "creates" one of their keys would fail at commit. The pipeline flags it.
            let mut query = scoped(scope, target, owner, rule, true)?;
            if parts.len() == 1 {
                let column = &parts[0].column;
                let mut values: Vec<String> = Vec::new();
                for tuple in chunk {
                    if let Some((_, value)) = tuple.iter().find(|(name, _)| name == column)
                        && !values.contains(value)
                    {
                        values.push(value.clone());
                    }
                }
                query = query.filter(where_in(target, column, &values, folded(column)));
            } else {
                let mut any: Option<Condition> = None;
                for tuple in chunk {
                    let mut all: Option<Condition> = None;
                    for (column, value) in tuple {
                        let condition = where_in(target, column, std::slice::from_ref(value), folded(column));
                        all = Some(match all {
                            Some(all) => all & condition,
                            None => condition,
                        });
                    }
                    if let Some(all) = all {
                        any = Some(match any {
                            Some(any) => any | all,
                            None => all,
                        });
                    }
                }
                if let Some(any) = any {
                    query = query.filter(any);
                }
            }
            for record in query.get::<Record>().await? {
                let record = record.with_morph(target);
                if let Some(key) = key_of(&record, parts, case_insensitive) {
                    found.entry((*candidate, key)).or_default().push(record);
                }
            }
        }
    }
    Ok(found)
}

/// A record's key string for a candidate's parts.
pub(crate) fn key_of(record: &Record, parts: &[KeyPart], case_insensitive: bool) -> Option<String> {
    let mut values = Vec::new();
    for part in parts {
        values.push(of_json(record.get(&part.column), case_insensitive && !part.reference)?);
    }
    Some(values.join("\u{1f}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_values_are_found_in_linear_time() {
        let values: Vec<String> = (0..50_000).map(|index| format!("Vendor {index}")).collect();
        let started = std::time::Instant::now();
        let mut doubled = values.clone();
        doubled.extend(values.iter().map(|value| value.to_uppercase()));
        let folded = distinct(&doubled, true);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(folded.len(), 50_000);
        assert_eq!(folded.first().map(String::as_str), Some("vendor 0"));
        assert_eq!(distinct(&doubled, false).len(), 100_000);
    }
}
