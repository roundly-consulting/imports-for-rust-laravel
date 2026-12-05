//! The package's four tables.

mod import_batch;
mod import_row_result;
mod import_session;
mod imported_record;

pub use import_batch::{ImportBatch, ImportBatchFactory};
pub use import_row_result::{ImportRowResult, ImportRowResultFactory};
pub use import_session::{ImportSession, ImportSessionFactory};
pub use imported_record::{ImportedRecord, ImportedRecordFactory};

use serde_json::{Map, Value};

/// One count of a JSON counts column, 0 when absent (PHP's `countOf()`).
pub(crate) fn count_of_json(counts: &Value, key: &str) -> i64 {
    match counts.get(key) {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| {
                #[allow(clippy::cast_possible_truncation)] // PHP's `(int)` of a float
                number.as_f64().map(|value| value as i64)
            })
            .unwrap_or_default(),
        #[allow(clippy::cast_possible_truncation)] // PHP's `(int)` of a numeric string
        Some(Value::String(text)) if crate::values::numbers::is_numeric(text) => {
            crate::values::numbers::to_float(text) as i64
        }
        Some(Value::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

/// A PHP `array` as `json_encode` writes it: a list when its keys run 0..n in order, an object
/// otherwise.
pub(crate) fn php_array(entries: Vec<(String, Value)>) -> Value {
    let is_list = entries
        .iter()
        .enumerate()
        .all(|(index, (key, _))| *key == index.to_string());
    if is_list {
        Value::Array(entries.into_iter().map(|(_, value)| value).collect())
    } else {
        Value::Object(entries.into_iter().collect::<Map<String, Value>>())
    }
}
