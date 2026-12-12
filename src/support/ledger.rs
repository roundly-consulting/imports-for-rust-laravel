//! The ledger: writing a chunk's rows (`LedgerWriter`), the undo checksum (`Checksums`), which
//! rows still stand for a record (`StillImported`), the undo report (`RollbackReports`) and the
//! file-batch duplicate check (`FileDuplicateCheck`).

use std::collections::{BTreeMap, HashSet};

use futures_util::StreamExt;
use laravel::db::{Condition, col};
use laravel::model::row;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::{Map, Value};

use crate::data::{ImportedRecordView, RecordReference, RollbackReport, WrittenRow};
use crate::definition::{FileDuplicates, FileImporter, Record};
use crate::enums::{RecordAction, RollbackOutcome};
use crate::error::ImportsError;
use crate::models::{ImportBatch, ImportSession, ImportedRecord};
use crate::support::{clock, digests, json};

/// The checksum undo compares: scalars as strings, nulls kept, keys sorted, SHA-256 hex of the
/// JSON (unescaped Unicode).
pub(crate) fn checksum(attributes: &[(String, Value)]) -> String {
    let mut sorted: BTreeMap<&str, Value> = BTreeMap::new();
    for (key, value) in attributes {
        let normalized = match value {
            Value::Null => Value::Null,
            Value::Bool(flag) => Value::String(if *flag { "1" } else { "0" }.to_owned()),
            Value::String(text) => Value::String(text.clone()),
            Value::Number(number) => Value::String(match number.as_i64() {
                Some(int) => int.to_string(),
                None => crate::values::strings::php_float_string(number.as_f64().unwrap_or_default()),
            }),
            other => Value::String(json::encode(other, false)),
        };
        sorted.insert(key, normalized);
    }
    let object: Map<String, Value> = sorted.into_iter().map(|(key, value)| (key.to_owned(), value)).collect();
    digests::hex(json::encode(&Value::Object(object), true))
}

/// `type|key`, how written rows find their fresh record.
pub(crate) fn record_key(kind: &str, key: &RefKey) -> String {
    format!("{kind}|{key}")
}

/// Writes a chunk's ledger rows in slices of 500, each created record's checksum in place.
pub(crate) async fn insert(
    batch: &ImportBatch,
    owner: &ModelRef,
    written: &[WrittenRow],
    fresh: &std::collections::HashMap<String, Record>,
    checksum_of: &(dyn Fn(&Record) -> String + Send + Sync),
    updated_at_column: Option<&str>,
) -> Result<(), ImportsError> {
    let now = clock::now();
    let digest = digests::owner(owner);
    let mut rows = Vec::with_capacity(written.len());
    for row in written {
        let record = fresh.get(&record_key(&row.morph, &RefKey::from(row.record)));
        let updated_at = record
            .zip(updated_at_column)
            .and_then(|(record, column)| record.text(column))
            .filter(|text| !text.is_empty())
            .and_then(|text| clock::parse(&text));
        rows.push(row!(ImportedRecord {
            batch_id: batch.id,
            session_id: batch.session_id,
            row_number: i64::try_from(row.number).unwrap_or(i64::MAX),
            record_type: row.morph.clone(),
            record_id: row.record,
            action: row.action,
            checksum: record.map(checksum_of),
            record_updated_at: updated_at,
            owner_digest: digest.clone(),
            content_hash: row.content_hash.clone(),
            created_at: Some(now),
        }));
    }
    let mut rows = rows.into_iter().peekable();
    while rows.peek().is_some() {
        let slice: Vec<_> = rows.by_ref().take(500).collect();
        ImportedRecord::insert(slice).await?;
    }
    Ok(())
}

/// Ledger rows that still stand for an imported record: never undone, or undone without
/// removing it.
pub(crate) fn still_imported() -> Condition {
    col("rolled_back_at").is_null()
        | col("rollback_outcome").is_null()
        | !col("rollback_outcome").is_in([
            RollbackOutcome::Deleted.as_str(),
            RollbackOutcome::Handled.as_str(),
            RollbackOutcome::Missing.as_str(),
        ])
}

/// The undo report, from the ledger.
pub(crate) async fn rollback_report(batch: &ImportBatch) -> Result<RollbackReport, ImportsError> {
    let mut report = RollbackReport::default();
    let mut rows = ImportedRecord::query()
        .filter(ImportedRecord::batch_id.eq(batch.id))
        .filter(ImportedRecord::action.is_in([RecordAction::Created, RecordAction::Linked]))
        .order_by(ImportedRecord::row_number)
        .cursor();
    while let Some(ledger) = rows.next().await {
        let ledger = ledger?;
        if ledger.action == RecordAction::Linked {
            report.linked += 1;
            report.kept.push(view(&ledger));
            continue;
        }
        let Some(outcome) = ledger.rollback_outcome else {
            continue;
        };
        match outcome {
            RollbackOutcome::Deleted => report.deleted += 1,
            RollbackOutcome::Handled => report.handled += 1,
            RollbackOutcome::KeptChanged => report.kept_changed += 1,
            RollbackOutcome::Kept => report.kept_by_hook += 1,
            RollbackOutcome::Missing => report.missing += 1,
            RollbackOutcome::Failed => report.failed += 1,
        }
        if matches!(
            outcome,
            RollbackOutcome::Kept | RollbackOutcome::KeptChanged | RollbackOutcome::Failed
        ) {
            report.kept.push(view(&ledger));
        }
    }
    Ok(report)
}

/// One ledger row as the API shows it.
pub(crate) fn view(ledger: &ImportedRecord) -> ImportedRecordView {
    ImportedRecordView {
        row_number: ledger.row_number,
        record: RecordReference {
            kind: ledger.record_type.clone(),
            id: ledger.record_id,
        },
        action: ledger.action,
        rollback_outcome: ledger.rollback_outcome,
        rollback_reason: ledger.rollback_reason.clone(),
    }
}

/// The file hashes this owner already imported with the importer and still has.
pub(crate) async fn earlier_files(
    importer: &dyn FileImporter,
    owner: &ModelRef,
    hashes: &[String],
    except_session: crate::ImportId,
) -> Result<HashSet<String>, ImportsError> {
    let mut unique: Vec<String> = Vec::new();
    for hash in hashes {
        if !unique.contains(hash) {
            unique.push(hash.clone());
        }
    }
    let mut found = HashSet::new();
    if unique.is_empty() {
        return Ok(found);
    }
    match importer.duplicate_check() {
        FileDuplicates::None => {}
        FileDuplicates::Using(check) => {
            for hash in unique {
                if check(hash.clone(), owner.clone()).await?.is_some() {
                    found.insert(hash);
                }
            }
        }
        FileDuplicates::Ledger => {
            let digest = digests::owner(owner);
            for chunk in unique.chunks(500) {
                let sessions = ImportSession::query()
                    .filter(ImportSession::importer.eq(importer.key()))
                    .filter(ImportSession::id.ne(except_session))
                    .select_column(ImportSession::id);
                let rows = ImportedRecord::query()
                    .filter(ImportedRecord::owner_digest.eq(digest.clone()))
                    .filter(col("content_hash").is_in(chunk.to_vec()))
                    .filter(col("session_id").is_in(sessions))
                    .filter(still_imported())
                    .get()
                    .await?;
                found.extend(rows.into_iter().filter_map(|row| row.content_hash));
            }
        }
    }
    Ok(found)
}
