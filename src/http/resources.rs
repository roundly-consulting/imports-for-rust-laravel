//! The API's JSON shapes (PHP `Http/Resources`). No file path, disk or type path ever leaves the
//! server: host models render through the application's
//! [`RenderReference`](package_toolkit_for_rust_laravel::reference::RenderReference) under the
//! roles [`OWNER_ROLE`], [`ACTOR_ROLE`] and [`RECORD_ROLE`] (`{id, type}` by default).

use laravel::pagination::Paginator;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::{self, ModelRef, RefKey};
use serde_json::{Value, json};

use crate::data::{ImportCounts, ImportPreview, ImporterDescriptor, RowResult, SavedMapping};
use crate::error::ImportsError;
use crate::handles::BatchHandle;
use crate::mapping::MappingSuggestion;
use crate::models::{ImportBatch, ImportSession};
use crate::support::state;

/// The role an import's owner renders under.
pub const OWNER_ROLE: &str = "imports.owner";
/// The role the user who ran an operation renders under.
pub const ACTOR_ROLE: &str = "imports.actor";
/// The role an imported (or matched) record renders under.
pub const RECORD_ROLE: &str = "imports.record";

/// PHP's `toIso8601String()`: `2026-12-05T10:00:00+00:00`.
fn iso(instant: Option<Timestamp>) -> Value {
    instant.map_or(Value::Null, |instant| {
        Value::String(instant.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string())
    })
}

async fn reference(role: &str, model: Option<ModelRef>) -> Result<Value, ImportsError> {
    Ok(match model {
        Some(model) => reference::render_one(role, &model).await?,
        None => Value::Null,
    })
}

/// A record reference from its stored morph pair: no query, so a deleted record keeps rendering.
pub(super) async fn record(kind: &str, id: crate::RecordKey) -> Result<Value, ImportsError> {
    reference(RECORD_ROLE, Some(ModelRef::new(kind, RefKey::from(id)))).await
}

/// A paginated collection as PHP's resource collection renders it: `data`, `links`, `meta`.
pub(super) fn collection(page: &Paginator<Value>) -> Value {
    let flat = serde_json::to_value(page).unwrap_or(Value::Null);
    let field = |key: &str| flat.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "data": field("data"),
        "links": {
            "first": field("first_page_url"),
            "last": field("last_page_url"),
            "prev": field("prev_page_url"),
            "next": field("next_page_url"),
        },
        "meta": {
            "current_page": field("current_page"),
            "from": field("from"),
            "last_page": field("last_page"),
            "links": field("links"),
            "path": field("path"),
            "per_page": field("per_page"),
            "to": field("to"),
            "total": field("total"),
        },
    })
}

/// `ImporterResource`.
pub(super) fn importer(descriptor: &ImporterDescriptor) -> Value {
    json!({
        "key": descriptor.key,
        "label": descriptor.label,
        "kind": descriptor.kind.as_str(),
        "fields": descriptor.fields.iter().map(|field| json!({
            "name": field.name,
            "label": field.label,
            "type": field.field_type.as_str(),
            "required": field.required,
            "options": field.options.iter().map(|option| json!({"value": option.value, "label": option.label})).collect::<Vec<_>>(),
            "example": field.example,
            "help": field.help,
            "aliases": field.aliases,
            "format": field.format,
            "in_template": field.in_template,
        })).collect::<Vec<_>>(),
        "modes": descriptor.modes.iter().map(|mode| json!({"value": mode.as_str(), "label": mode.label()})).collect::<Vec<_>>(),
        "default_mode": descriptor.default_mode.map(super::super::enums::DuplicateMode::as_str),
        "formats": descriptor.formats.iter().map(|format| format.as_str()).collect::<Vec<_>>(),
        "extensions": descriptor.extensions,
    })
}

/// `SavedMappingResource`.
pub(super) fn saved_mapping(mapping: &SavedMapping) -> Value {
    let columns: serde_json::Map<String, Value> = mapping
        .columns
        .iter()
        .map(|(header, field)| (header.clone(), Value::String(field.clone())))
        .collect();
    json!({
        "name": mapping.name,
        "importer": mapping.importer,
        "columns": columns,
        "updated_at": mapping.updated_at,
    })
}

/// A float as PHP's `json_encode` writes it: a whole number has no fraction (`1`, not `1.0`).
fn php_float(value: f64) -> Value {
    // Whole floats inside ±2^53 are exact integers, so the cast loses nothing.
    #[allow(clippy::cast_possible_truncation)]
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// The mapping suggestion (PHP `SessionsController::suggestionArray`).
pub(super) fn suggestion(suggestion: &MappingSuggestion) -> Value {
    json!({
        "columns": suggestion.columns.iter().map(|column| json!({
            "index": column.index,
            "header": column.header,
            "field": column.field,
            "confidence": php_float(column.confidence),
            "source": column.source.map(super::super::enums::MappingSource::as_str),
            "fuzzy": column.is_fuzzy(),
        })).collect::<Vec<_>>(),
        "unmapped_required": suggestion.unmapped_required,
        "ignored_columns": suggestion.ignored_columns,
        "saved_mapping": suggestion.saved_mapping,
        "complete": suggestion.is_complete(),
    })
}

/// `ImportPreviewResource`.
pub(super) fn preview(preview: &ImportPreview) -> Value {
    json!({
        "counts": preview.counts.to_json(),
        "plan": {
            "creates": preview.counts.creates,
            "updates": preview.counts.updates,
            "skips": preview.counts.skips,
        },
        "update_notice": preview.update_notice,
        "mode": preview.mode.as_str(),
        "unmapped_columns": preview.unmapped_columns,
    })
}

/// `ImportRowResultResource`.
pub(super) async fn row(row: &RowResult) -> Result<Value, ImportsError> {
    let matched = match &row.matched {
        Some(matched) => record(&matched.kind, matched.id).await?,
        None => Value::Null,
    };
    Ok(json!({
        "row": row.row_number,
        "status": row.status.as_str(),
        "outcome": row.outcome.map(super::super::enums::RowOutcome::as_str),
        "label": row.label,
        "errors": row.errors.iter().map(|error| json!({
            "field": error.field,
            "column": error.column_letter,
            "code": error.code,
            "message": error.message,
            "value": error.value,
        })).collect::<Vec<_>>(),
        "match": matched,
        "changes": row.changes.iter().map(|change| json!({"field": change.field, "from": change.from, "to": change.to})).collect::<Vec<_>>(),
    }))
}

/// `ImportSessionResource`.
pub(super) async fn session(session: &ImportSession) -> Result<Value, ImportsError> {
    let registry = crate::actions::registry().await?;
    let label = if registry.has(&session.importer)? {
        registry.find(&session.importer)?.label_in(None)
    } else {
        session.importer.clone()
    };
    let batch: Option<ImportBatch> = if session.status.is_before_commit() {
        None
    } else {
        ImportBatch::query()
            .filter(ImportBatch::session_id.eq(session.id))
            .first()
            .await?
    };
    let counts = ImportCounts::from_json(&session.counts);
    let mapping: Vec<Value> = state::mapping(session)
        .0
        .iter()
        .map(|(column, field)| json!({"column": column, "field": field}))
        .collect();
    Ok(json!({
        "id": session.id,
        "importer": {"key": session.importer, "label": label},
        "kind": session.kind.as_str(),
        "status": session.status.as_str(),
        "status_label": session.status.label(),
        "format": session.format.map(super::super::enums::SourceFormat::as_str),
        "file": {"name": session.file_name, "size": session.file_size},
        "sheet": session.sheet,
        "sheets": session.sheets.clone().unwrap_or_else(|| json!([])),
        "delimiter": session.delimiter,
        "header_row": session.header_row,
        "headers": state::display_headers(session, None),
        "mapping": mapping,
        "mode": session.mode.as_str(),
        "data_rows": session.data_rows,
        "counts": counts.to_json(),
        "progress": {"processed": session.processed_rows, "total": session.data_rows, "percent": session.progress},
        "errors": counts.invalid,
        "batch_id": batch.as_ref().map(|batch| batch.id),
        "expires_at": iso(session.expires_at),
        "can": {
            // The rules the actions enforce: expiry, a failed undo that may run again, the undo window.
            "commit": state::can_commit(session),
            "rollback": batch.as_ref().is_some_and(state::can_rollback),
        },
        "owner": reference(OWNER_ROLE, Some(session.owner())).await?,
        "actor": reference(ACTOR_ROLE, session.actor()).await?,
        "created_at": iso(session.created_at),
    }))
}

/// `ImportBatchResource`.
pub(super) async fn batch(mut handle: BatchHandle) -> Result<Value, ImportsError> {
    let progress = handle.progress().await?;
    let summary = handle.summary().await?;
    let report = handle.rollback_report().await?;
    let can_rollback = handle.can_rollback().await?;
    let batch = handle.model().clone();
    let rollback = match report {
        None => Value::Null,
        Some(report) => {
            let mut kept = Vec::with_capacity(report.kept.len());
            for view in &report.kept {
                kept.push(json!({
                    "row": view.row_number,
                    "record": record(&view.record.kind, view.record.id).await?,
                    "action": view.action.as_str(),
                    "outcome": view.rollback_outcome.map(super::super::enums::RollbackOutcome::as_str),
                }));
            }
            json!({
                "deleted": report.deleted,
                "handled": report.handled,
                "kept_changed": report.kept_changed,
                "kept": report.kept_by_hook,
                "linked": report.linked,
                "missing": report.missing,
                "failed": report.failed,
                "kept_records": kept,
            })
        }
    };
    Ok(json!({
        "id": batch.id,
        "session_id": batch.session_id,
        "status": batch.status.as_str(),
        "progress": {"processed": progress.processed, "total": progress.total, "percent": progress.percent, "phase": progress.phase},
        "summary": {
            "created": summary.created,
            "linked": summary.linked,
            "updated": summary.updated,
            "skipped": summary.skipped,
            "failed": summary.failed,
            "reclassified": summary.reclassified,
            "duplicates": summary.duplicates,
            "invalid": summary.invalid,
            "duration": summary.duration_seconds,
        },
        "undo_until": iso(batch.undo_until),
        "can_rollback": can_rollback,
        "rollback_status": batch.rollback_status.map(super::super::enums::RollbackStatus::as_str),
        "rollback": rollback,
        "actor": reference(ACTOR_ROLE, batch.actor()).await?,
    }))
}
