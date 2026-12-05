//! Saved mappings live in one options row per owner, `{importer: {name: mapping}}` (the option
//! `imports.mappings`). Writes are a read-modify-write under a cache lock (options has no atomic
//! update), bounded so the value always fits the options `text` column (PHP `SavedMappingStore`).

use laravel::time::ToSpan;
use options_for_rust_laravel::{Json, Setting, without_authorization};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};

use crate::config::ImportsConfig;
use crate::data::SavedMapping;
use crate::error::ImportsError;
use crate::models::php_array;
use crate::support::{clock, digests, json as php_json};

/// The option holding an owner's saved mappings. Never readable or writable through the options
/// API: only this store touches it.
#[derive(Debug, Clone, Copy)]
pub struct SavedMappings;

impl Setting for SavedMappings {
    const KEY: &'static str = "imports.mappings";
    type Value = Json<Value>;

    fn default_value() -> Option<Self::Value> {
        Some(Json(json!([])))
    }

    fn authorize_read(_actor: Option<&ModelRef>, _owner: Option<&ModelRef>) -> bool {
        false
    }

    fn authorize_write(_actor: Option<&ModelRef>, _owner: Option<&ModelRef>) -> bool {
        false
    }
}

/// Every saved mapping of `owner` for `importer`.
pub(crate) async fn all(owner: &ModelRef, importer: &str) -> Result<Vec<SavedMapping>, ImportsError> {
    let stored = read(owner).await?;
    Ok(parse_all(&stored, importer))
}

fn parse_all(stored: &[(String, Value)], importer: &str) -> Vec<SavedMapping> {
    let Some((_, mappings)) = stored.iter().find(|(key, _)| key == importer) else {
        return Vec::new();
    };
    entries(mappings)
        .into_iter()
        .filter_map(|(name, mapping)| parse(&name, importer, &mapping))
        .collect()
}

/// One by name.
pub(crate) async fn find(owner: &ModelRef, importer: &str, name: &str) -> Result<Option<SavedMapping>, ImportsError> {
    Ok(all(owner, importer)
        .await?
        .into_iter()
        .find(|mapping| mapping.name == name))
}

/// The newest one saved for these headers.
pub(crate) async fn by_signature(
    owner: &ModelRef,
    importer: &str,
    signature: &str,
) -> Result<Option<SavedMapping>, ImportsError> {
    let mut found: Option<SavedMapping> = None;
    for mapping in all(owner, importer).await? {
        if mapping.signature == signature
            && found.as_ref().is_none_or(|current| {
                mapping.updated_at.clone().unwrap_or_default() > current.updated_at.clone().unwrap_or_default()
            })
        {
            found = Some(mapping);
        }
    }
    Ok(found)
}

/// Saves (or replaces) a mapping.
pub(crate) async fn save(owner: &ModelRef, mapping: &SavedMapping) -> Result<(), ImportsError> {
    let config = ImportsConfig::current();
    let limit = u32::try_from(config.mappings_max_per_importer.get()).unwrap_or(u32::MAX);
    let max_bytes = usize::try_from(config.mappings_max_bytes.get()).unwrap_or(usize::MAX);
    let mapping = mapping.clone();
    locked(owner, move |mut all| {
        let mut existing = all
            .iter()
            .find(|(key, _)| *key == mapping.importer)
            .map_or_default(|(_, value)| entries(value));
        let known = existing.iter().any(|(name, _)| *name == mapping.name);
        if !known && existing.len() >= limit as usize {
            return Err(ImportsError::TooManySavedMappings { limit });
        }
        let stored = json!({
            "columns": php_array(mapping.columns.iter().map(|(header, field)| (header.clone(), Value::String(field.clone()))).collect()),
            "signature": mapping.signature,
            "delimiter": mapping.delimiter,
            "sheet": mapping.sheet,
            "header_row": mapping.header_row,
            "updated_at": clock::now().strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string(),
        });
        match existing.iter_mut().find(|(name, _)| *name == mapping.name) {
            Some((_, value)) => *value = stored,
            None => existing.push((mapping.name.clone(), stored)),
        }
        let value = php_array(existing);
        match all.iter_mut().find(|(key, _)| *key == mapping.importer) {
            Some((_, slot)) => *slot = value,
            None => all.push((mapping.importer.clone(), value)),
        }
        if php_json::encode(&php_array(all.clone()), false).len() > max_bytes {
            return Err(ImportsError::SavedMappingsTooLarge);
        }
        Ok(all)
    })
    .await
}

/// Deletes one; whether it existed.
pub(crate) async fn delete(owner: &ModelRef, importer: &str, name: &str) -> Result<bool, ImportsError> {
    let deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&deleted);
    let (importer, name) = (importer.to_owned(), name.to_owned());
    locked(owner, move |mut all| {
        if let Some(index) = all.iter().position(|(key, _)| *key == importer) {
            let mut existing = entries(&all[index].1);
            let before = existing.len();
            existing.retain(|(known, _)| *known != name);
            if existing.len() != before {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            if existing.is_empty() {
                all.remove(index);
            } else {
                all[index].1 = php_array(existing);
            }
        }
        Ok(all)
    })
    .await?;
    Ok(deleted.load(std::sync::atomic::Ordering::SeqCst))
}

async fn locked<F>(owner: &ModelRef, mutate: F) -> Result<(), ImportsError>
where
    F: FnOnce(Vec<(String, Value)>) -> Result<Vec<(String, Value)>, ImportsError>,
{
    let name = format!("imports:mappings:{}", digests::owner(owner));
    let store = ImportsConfig::current().lock_store();
    let lock = match store {
        Some(store) => laravel::cache::store(&store)?.lock(&name, 10.seconds()),
        None => laravel::cache::lock(&name, 10.seconds())?,
    };
    let owner = owner.clone();
    let slot: std::sync::Arc<std::sync::Mutex<Option<ImportsError>>> = std::sync::Arc::default();
    let stash = std::sync::Arc::clone(&slot);
    let result = lock
        .block(5.seconds())
        .get(|| async move {
            let run = async {
                let all = mutate(read(&owner).await?)?;
                let value = php_array(all);
                explaining_a_missing_table(
                    without_authorization(SavedMappings::scoped(Some(owner.clone())).set(Json(value))).await,
                )
                .await
            };
            match run.await {
                Ok(()) => Ok(()),
                Err(ImportsError::Framework(error)) => Err(error),
                Err(error) => {
                    if let Ok(mut slot) = stash.lock() {
                        *slot = Some(error);
                    }
                    Err(laravel::Error::msg("imports: saved mappings refused"))
                }
            }
        })
        .await;
    match result {
        Ok(()) => Ok(()),
        Err(error) => match slot.lock().ok().and_then(|mut slot| slot.take()) {
            Some(own) => Err(own),
            None => Err(ImportsError::Framework(error)),
        },
    }
}

/// The stored value as `(importer, mappings)` pairs.
async fn read(owner: &ModelRef) -> Result<Vec<(String, Value)>, ImportsError> {
    let value =
        explaining_a_missing_table(without_authorization(SavedMappings::scoped(Some(owner.clone())).get()).await)
            .await?;
    let value = value.map_or(Value::Null, |Json(value)| value);
    Ok(entries(&value)
        .into_iter()
        .filter(|(_, mappings)| matches!(mappings, Value::Object(_) | Value::Array(_)))
        .collect())
}

/// A PHP array's entries (a list's keys are its indexes).
fn entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map) => map.iter().map(|(key, value)| (key.clone(), value.clone())).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

fn parse(name: &str, importer: &str, mapping: &Value) -> Option<SavedMapping> {
    let Value::Object(mapping) = mapping else {
        return None;
    };
    let columns = mapping
        .get("columns")
        .filter(|columns| columns.is_array() || columns.is_object())?;
    let signature = mapping.get("signature")?.as_str()?;
    let text = |key: &str| mapping.get(key).and_then(Value::as_str).map(ToOwned::to_owned);
    Some(SavedMapping {
        name: name.to_owned(),
        importer: importer.to_owned(),
        columns: entries(columns)
            .into_iter()
            .filter_map(|(header, field)| field.as_str().map(|field| (header, field.to_owned())))
            .collect(),
        signature: signature.to_owned(),
        delimiter: text("delimiter"),
        sheet: text("sheet"),
        header_row: mapping.get("header_row").and_then(Value::as_i64).unwrap_or(1),
        updated_at: text("updated_at"),
    })
}

/// A host that skipped the options migrations gets the fix, not a raw SQL error. The table check
/// runs only once a query failed.
async fn explaining_a_missing_table<T>(
    result: Result<T, options_for_rust_laravel::OptionsError>,
) -> Result<T, ImportsError> {
    let error = match result {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let exists = match laravel::db::default_connection() {
        Ok(connection) => connection.schema().has_table("options").await.unwrap_or(true),
        Err(_) => true,
    };
    if !exists {
        return Err(ImportsError::InvalidConfiguration(
            "The [options] table is missing. Register OptionsServiceProvider (options.run_migrations) and run: laravel migrate."
                .to_owned(),
        ));
    }
    Err(ImportsError::Framework(laravel::Error::from(error)))
}
