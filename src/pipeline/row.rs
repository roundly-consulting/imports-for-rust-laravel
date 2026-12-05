//! One window of rows through the pipeline: template rows, extra values, coercion, the field
//! rules, references, natural-key matches and in-file duplicates (PHP `RowPipeline` +
//! `RowEvaluation`).

use std::sync::Arc;

use jiff::tz::TimeZone;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::data::CellError;
use crate::definition::{Field, FieldValue, Importer, Ownership, Record, Rule};
use crate::enums::{DuplicateMode, FieldType, RowOutcome, RowStatus};
use crate::error::ImportsError;
use crate::pipeline::keys::{self, InFileKeys, KeyPart, Resolved};
use crate::pipeline::normalizer::CellNormalizer;
use crate::reading::{Cell, NumberedRow};
use crate::rows::ImportRow;
use crate::scoping::OwnerScope;
use crate::support::{digests, locales};
use crate::templates;

/// One row's verdict.
#[derive(Debug, Clone)]
pub(crate) struct RowEvaluation {
    pub(crate) number: u64,
    pub(crate) cells: Vec<(String, Option<Cell>)>,
    pub(crate) status: RowStatus,
    pub(crate) errors: Vec<CellError>,
    pub(crate) values: Vec<(String, Option<FieldValue>)>,
    pub(crate) references: Vec<(String, Option<Record>)>,
    pub(crate) matched: Option<Record>,
    pub(crate) match_key: Option<String>,
    pub(crate) match_candidate: Option<usize>,
    pub(crate) duplicate_reason: Option<String>,
    pub(crate) duplicate_of: Option<u64>,
    pub(crate) template_row: bool,
    pub(crate) row: Option<ImportRow>,
}

impl RowEvaluation {
    fn new(number: u64, cells: Vec<(String, Option<Cell>)>) -> Self {
        Self {
            number,
            cells,
            status: RowStatus::Valid,
            errors: Vec::new(),
            values: Vec::new(),
            references: Vec::new(),
            matched: None,
            match_key: None,
            match_candidate: None,
            duplicate_reason: None,
            duplicate_of: None,
            template_row: false,
            row: None,
        }
    }

    fn fail(&mut self, field: Option<&str>, column: Option<usize>, code: &str, message: &str, value: Option<&str>) {
        self.status = RowStatus::Invalid;
        self.errors.push(CellError::at(field, column, code, message, value));
    }

    pub(crate) fn is_valid(&self) -> bool {
        matches!(self.status, RowStatus::Valid | RowStatus::Matched)
    }

    fn value(&self, field: &str) -> Option<&FieldValue> {
        self.values
            .iter()
            .find(|(name, _)| name == field)
            .and_then(|(_, value)| value.as_ref())
    }

    fn reference(&self, field: &str) -> Option<&Record> {
        self.references
            .iter()
            .find(|(name, _)| name == field)
            .and_then(|(_, record)| record.as_ref())
    }
}

/// What the commit does with a row of this status in this mode.
pub(crate) const fn outcome(status: RowStatus, mode: DuplicateMode) -> RowOutcome {
    match status {
        RowStatus::Valid => RowOutcome::Create,
        RowStatus::Matched => match mode {
            DuplicateMode::Skip => RowOutcome::Skip,
            DuplicateMode::Update => RowOutcome::Update,
            DuplicateMode::CreateNew => RowOutcome::Create,
        },
        _ => RowOutcome::Skip,
    }
}

/// The pipeline of one session.
pub(crate) struct RowPipeline {
    importer: Arc<dyn Importer>,
    fields: Vec<Field>,
    rules: Vec<Vec<Rule>>,
    labels: Vec<String>,
    columns: Vec<(usize, String)>,
    header_count: usize,
    owner: ModelRef,
    scope: Arc<dyn OwnerScope>,
    locale: String,
    normalizer: CellNormalizer,
    expectations: Option<Vec<Vec<(String, String)>>>,
    key_parts: Option<Vec<Vec<KeyPart>>>,
    file_key_parts: Option<Vec<Vec<KeyPart>>>,
}

impl RowPipeline {
    #[allow(clippy::too_many_arguments)] // PHP's constructor, one value each
    pub(crate) fn new(
        importer: Arc<dyn Importer>,
        mapping: Vec<(usize, String)>,
        header_count: usize,
        owner: ModelRef,
        scope: Arc<dyn OwnerScope>,
        locale: &str,
        timezone: TimeZone,
        date1904: bool,
    ) -> Self {
        let fields = importer.fields();
        let normalizer = CellNormalizer::for_session(locale, timezone, date1904, Some(importer.limits().cell_length));
        Self {
            rules: fields.iter().map(rules_for).collect(),
            labels: fields.iter().map(|field| field.label_in(Some(locale))).collect(),
            fields,
            importer,
            columns: mapping,
            header_count,
            owner,
            scope,
            locale: locale.to_owned(),
            normalizer,
            expectations: None,
            key_parts: None,
            file_key_parts: None,
        }
    }

    fn column_of(&self, field: &str) -> Option<usize> {
        self.columns
            .iter()
            .find(|(_, name)| name == field)
            .map(|(index, _)| *index)
    }

    fn message(&self, code: &str, replace: &[(&str, &str)]) -> String {
        locales::line(&format!("imports::validation.{code}"), replace, &self.locale)
    }

    fn rule_for(&self, field: &Field) -> Ownership {
        if field.ownership.is_inherit() {
            self.importer.ownership()
        } else {
            field.ownership.clone()
        }
    }

    /// Evaluates a window of rows; `window` lists the row numbers that may be the template's
    /// hint/example rows.
    pub(crate) async fn evaluate(
        &mut self,
        rows: Vec<NumberedRow>,
        seen: &mut InFileKeys,
        window: &[u64],
    ) -> Result<Vec<RowEvaluation>, ImportsError> {
        let mut evaluations = Vec::with_capacity(rows.len());
        for (number, cells) in rows {
            let may_be_template = window.contains(&number);
            evaluations.push(self.row(number, &cells, may_be_template));
        }
        self.resolve_references(&mut evaluations).await?;
        self.match_records(&mut evaluations, seen).await?;
        self.match_in_file(&mut evaluations, seen);
        let mapped: Vec<String> = {
            let mut mapped: Vec<String> = Vec::new();
            for (_, name) in &self.columns {
                if !mapped.contains(name) {
                    mapped.push(name.clone());
                }
            }
            mapped
        };
        let store_as: Vec<(String, Option<String>)> = self
            .fields
            .iter()
            .filter(|field| field.field_type == FieldType::Reference)
            .map(|field| (field.name.clone(), field.store_as.clone()))
            .collect();
        for evaluation in &mut evaluations {
            if evaluation.is_valid() && !evaluation.template_row {
                evaluation.row = Some(ImportRow {
                    number: evaluation.number,
                    values: evaluation.values.clone(),
                    raw: evaluation
                        .cells
                        .iter()
                        .map(|(name, cell)| (name.clone(), cell.as_ref().map(Cell::display)))
                        .collect(),
                    cells: evaluation.cells.clone(),
                    references: evaluation.references.clone(),
                    mapped: mapped.clone(),
                    store_as: store_as.clone(),
                });
            }
        }
        Ok(evaluations)
    }

    fn row(&mut self, number: u64, cells: &[Option<Cell>], may_be_template: bool) -> RowEvaluation {
        let mapped: Vec<(String, Option<Cell>)> = self
            .columns
            .iter()
            .map(|(index, name)| (name.clone(), cells.get(*index).cloned().flatten()))
            .collect();
        let mut evaluation = RowEvaluation::new(number, mapped.clone());
        if may_be_template {
            let expectations = self.expectations.get_or_insert_with(|| {
                let fields: Vec<&Field> = self.fields.iter().collect();
                templates::expectations(
                    &fields,
                    &crate::config::ImportsConfig::current().header_locales(),
                    &self.locale,
                )
            });
            if templates::matches(expectations, &mapped) {
                evaluation.template_row = true;
                return evaluation;
            }
        }
        if let Some((index, cell)) = cells
            .iter()
            .enumerate()
            .find(|(index, cell)| cell.is_some() && *index >= self.header_count)
        {
            let count = (cells.len() - self.header_count).to_string();
            let message = self.message("extra_values", &[("count", &count)]);
            let display = cell.as_ref().map(Cell::display);
            evaluation.fail(None, Some(index), "extra_values", &message, display.as_deref());
        }
        let mut values: Vec<(String, Option<FieldValue>)> = Vec::new();
        let mut checks: Vec<(usize, Option<FieldValue>)> = Vec::new();
        for (position, field) in self.fields.iter().enumerate() {
            let Some(column) = self.column_of(&field.name) else {
                if let Some(default) = &field.default {
                    values.push((field.name.clone(), default.clone()));
                }
                continue;
            };
            let cell = mapped
                .iter()
                .find(|(name, _)| *name == field.name)
                .and_then(|(_, cell)| cell.as_ref());
            let coerced = self.normalizer.normalize(field, cell);
            if let Some(code) = &coerced.error {
                let display = cell.map(Cell::display);
                let shown: String = display.clone().unwrap_or_default().chars().take(100).collect();
                let params: Vec<(String, String)> = coerced
                    .params
                    .iter()
                    .map(|(name, value)| (name.clone(), json_text(value)))
                    .chain([
                        ("attribute".to_owned(), self.labels[position].clone()),
                        ("value".to_owned(), shown),
                    ])
                    .collect();
                let replace: Vec<(&str, &str)> = params
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect();
                let message = self.message(code, &replace);
                evaluation.fail(Some(&field.name), Some(column), code, &message, display.as_deref());
                continue;
            }
            values.push((field.name.clone(), coerced.value.clone()));
            checks.push((position, coerced.value));
        }
        for (position, value) in checks {
            let field = &self.fields[position];
            if let Some((code, message)) = crate::definition::rules::check(
                &self.rules[position],
                value.as_ref(),
                &self.labels[position],
                &self.locale,
            ) {
                let display = mapped
                    .iter()
                    .find(|(name, _)| *name == field.name)
                    .and_then(|(_, cell)| cell.as_ref())
                    .map(Cell::display);
                evaluation.fail(
                    Some(&field.name),
                    self.column_of(&field.name),
                    &code,
                    &message,
                    display.as_deref(),
                );
            }
        }
        evaluation.values = values;
        evaluation
    }

    async fn resolve_references(&self, evaluations: &mut [RowEvaluation]) -> Result<(), ImportsError> {
        for field in &self.fields {
            // An unmapped reference is still looked up when it has a default (its value).
            if field.field_type != FieldType::Reference
                || (self.column_of(&field.name).is_none() && field.default.is_none())
            {
                continue;
            }
            let mut values: Vec<String> = Vec::new();
            for evaluation in evaluations.iter() {
                if evaluation.template_row {
                    continue;
                }
                if let Some(FieldValue::Text(value)) = evaluation.value(&field.name)
                    && !value.is_empty()
                    && !values.contains(value)
                {
                    values.push(value.clone());
                }
            }
            let resolved = if values.is_empty() {
                std::collections::HashMap::new()
            } else {
                keys::resolve_references(field, &values, &self.owner, &self.rule_for(field), &self.scope).await?
            };
            let column = self.column_of(&field.name);
            let label = self.labels[self
                .fields
                .iter()
                .position(|known| known.name == field.name)
                .unwrap_or_default()]
            .clone();
            for evaluation in evaluations.iter_mut() {
                let value = match evaluation.value(&field.name) {
                    Some(FieldValue::Text(value)) if !value.is_empty() && !evaluation.template_row => value.clone(),
                    _ => {
                        evaluation.references.push((field.name.clone(), None));
                        continue;
                    }
                };
                let key = if field.case_insensitive {
                    value.to_lowercase()
                } else {
                    value.clone()
                };
                match resolved.get(&key).cloned().unwrap_or(Resolved::Unknown) {
                    Resolved::Found(record) => evaluation.references.push((field.name.clone(), Some(record))),
                    other => {
                        evaluation.references.push((field.name.clone(), None));
                        let code = if other == Resolved::Ambiguous {
                            "ambiguous_reference"
                        } else {
                            "unknown_reference"
                        };
                        let shown: String = value.chars().take(100).collect();
                        let message = self.message(code, &[("attribute", &label), ("value", &shown)]);
                        evaluation.fail(Some(&field.name), column, code, &message, Some(&value));
                    }
                }
            }
        }
        Ok(())
    }

    /// The tuple of a candidate for a row (column → value) and the key as the row wrote it;
    /// `None` when a part is blank.
    fn tuple(
        evaluation: &RowEvaluation,
        parts: &[KeyPart],
        case_insensitive: bool,
    ) -> Option<(keys::KeyTuple, Vec<String>)> {
        let mut tuple = Vec::new();
        let mut shown = Vec::new();
        for part in parts {
            // A reference part is the resolved record's key, in the reference's store_as() column.
            let value = if part.reference {
                evaluation.reference(&part.field).and_then(|record| {
                    keys::of_json(Some(&crate::definition::ownership::key_json(&record.key())), false)
                })
            } else {
                keys::of_value(evaluation.value(&part.field), case_insensitive)
            }?;
            shown.push(if part.reference {
                keys::of_value(evaluation.value(&part.field), false).unwrap_or_else(|| value.clone())
            } else {
                value.clone()
            });
            tuple.push((part.column.clone(), value));
        }
        Some((tuple, shown))
    }

    // One flow, step for step the PHP twin's; split up, it reads worse.
    #[allow(clippy::too_many_lines)]
    async fn match_records(
        &mut self,
        evaluations: &mut [RowEvaluation],
        seen: &mut InFileKeys,
    ) -> Result<(), ImportsError> {
        let Some(natural_key) = self.importer.natural_key() else {
            return Ok(());
        };
        let candidates = self
            .key_parts
            .get_or_insert_with(|| keys::candidates(self.importer.as_ref(), &natural_key.candidates))
            .clone();
        // row position → candidate → (tuple, key string, shown)
        let mut row_keys: Vec<Vec<(usize, String, String)>> = vec![Vec::new(); evaluations.len()];
        let mut tuples: Vec<(usize, Vec<keys::KeyTuple>)> = Vec::new();
        for (position, evaluation) in evaluations.iter().enumerate() {
            if !evaluation.is_valid() || evaluation.template_row {
                continue;
            }
            for (candidate, parts) in candidates.iter().enumerate() {
                let Some((tuple, shown)) = Self::tuple(evaluation, parts, natural_key.case_insensitive) else {
                    continue;
                };
                let key = tuple
                    .iter()
                    .map(|(_, value)| value.as_str())
                    .collect::<Vec<_>>()
                    .join("\u{1f}");
                row_keys[position].push((candidate, key.clone(), shown.join("\u{1f}")));
                let entry = if let Some(entry) = tuples.iter_mut().find(|(known, _)| *known == candidate) {
                    entry
                } else {
                    tuples.push((candidate, Vec::new()));
                    tuples.last_mut().unwrap_or_else(|| unreachable!())
                };
                if !entry.1.iter().any(|known| {
                    known
                        .iter()
                        .map(|(_, value)| value.as_str())
                        .collect::<Vec<_>>()
                        .join("\u{1f}")
                        == key
                }) {
                    entry.1.push(tuple);
                }
            }
        }
        let target = self.importer.target();
        let found = if tuples.is_empty() {
            std::collections::HashMap::new()
        } else {
            keys::find_matches(
                &target,
                &candidates,
                natural_key.case_insensitive,
                &tuples,
                &self.owner,
                &self.importer.ownership(),
                &self.scope,
            )
            .await?
        };
        for (position, evaluation) in evaluations.iter_mut().enumerate() {
            if row_keys[position].is_empty() {
                continue;
            }
            let mut digests_of_row = Vec::new();
            let mut matched: Option<Record> = None;
            let mut deleted: Option<String> = None;
            for (candidate, key, shown) in &row_keys[position] {
                digests_of_row.push(digests::raw(format!("{candidate}\u{1e}{key}")));
                let all = found.get(&(*candidate, key.clone())).cloned().unwrap_or_default();
                let records: Vec<Record> = all.iter().filter(|record| !record.trashed(&target)).cloned().collect();
                if records.is_empty() && !all.is_empty() {
                    deleted.get_or_insert_with(|| shown.clone());
                    continue;
                }
                if records.len() > 1 {
                    let message = self.message("ambiguous_match", &[("key", shown)]);
                    evaluation.fail(None, None, "ambiguous_match", &message, Some(shown));
                    break;
                }
                if let Some(record) = records.into_iter().next() {
                    match &matched {
                        None => {
                            evaluation.match_key = Some(key.chars().take(64).collect());
                            evaluation.match_candidate = Some(*candidate);
                            matched = Some(record);
                        }
                        Some(existing) if existing.key() != record.key() => {
                            let message = self.message("conflicting_match", &[("key", shown)]);
                            evaluation.fail(None, None, "conflicting_match", &message, Some(shown));
                            break;
                        }
                        Some(_) => {}
                    }
                }
            }
            // Only a soft-deleted record holds this key: refused in every mode.
            if evaluation.is_valid()
                && matched.is_none()
                && let Some(deleted) = &deleted
            {
                let message = self.message("matches_deleted_record", &[("key", deleted)]);
                evaluation.fail(None, None, "matches_deleted_record", &message, Some(deleted));
            }
            if !evaluation.is_valid() {
                evaluation.match_key = None;
                evaluation.match_candidate = None;
                continue;
            }
            let record_key = matched
                .as_ref()
                .map(|record| format!("{}\u{1f}{}", record.morph, digests::key_string(&record.key())));
            if seen.seen_any(&digests_of_row) {
                evaluation.status = RowStatus::DuplicateInFile;
                evaluation.duplicate_reason = Some("duplicate_in_file".to_owned());
            } else if record_key.as_ref().is_some_and(|key| seen.seen_record(key)) {
                evaluation.status = RowStatus::DuplicateInFile;
                evaluation.duplicate_reason = Some("same_record".to_owned());
            } else {
                seen.add(digests_of_row, record_key);
                evaluation.status = if matched.is_some() {
                    RowStatus::Matched
                } else {
                    RowStatus::Valid
                };
                evaluation.matched = matched;
            }
        }
        Ok(())
    }

    fn match_in_file(&mut self, evaluations: &mut [RowEvaluation], seen: &mut InFileKeys) {
        let Some(file_key) = self.importer.unique_in_file() else {
            return;
        };
        let candidates = self
            .file_key_parts
            .get_or_insert_with(|| keys::candidates(self.importer.as_ref(), &file_key.candidates))
            .clone();
        for evaluation in evaluations.iter_mut() {
            if !evaluation.is_valid() || evaluation.template_row {
                continue;
            }
            let mut digests_of_row = Vec::new();
            for (candidate, parts) in candidates.iter().enumerate() {
                let Some((tuple, _)) = Self::tuple(evaluation, parts, file_key.case_insensitive) else {
                    continue;
                };
                let joined = tuple
                    .iter()
                    .map(|(_, value)| value.as_str())
                    .collect::<Vec<_>>()
                    .join("\u{1f}");
                digests_of_row.push(digests::raw(format!("file\u{1e}{candidate}\u{1e}{joined}")));
            }
            match seen.file_row_for(&digests_of_row) {
                None => seen.add_file_keys(digests_of_row, evaluation.number),
                Some(earlier) => {
                    evaluation.status = RowStatus::DuplicateInFile;
                    evaluation.duplicate_reason = Some("duplicate_in_file".to_owned());
                    evaluation.duplicate_of = Some(earlier);
                    evaluation.matched = None;
                    evaluation.match_key = None;
                    evaluation.match_candidate = None;
                }
            }
        }
    }
}

fn json_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A field's rules: `required`/`nullable`, its type's, then its own.
fn rules_for(field: &Field) -> Vec<Rule> {
    let mut rules = vec![if field.required { Rule::Required } else { Rule::Nullable }];
    let bound = |value: Option<f64>| value.map(crate::values::strings::php_float_string);
    match field.field_type {
        FieldType::Text => {
            rules.push(Rule::String);
            rules.extend(bound(field.max).map(Rule::Max));
            rules.extend(bound(field.min).map(Rule::Min));
        }
        FieldType::Email => {
            rules.push(Rule::String);
            rules.push(Rule::Email);
        }
        FieldType::Integer | FieldType::Decimal => {
            rules.push(Rule::Numeric);
            rules.extend(bound(field.max).map(Rule::Max));
            rules.extend(bound(field.min).map(Rule::Min));
        }
        _ => {}
    }
    rules.extend(field.rules.iter().cloned());
    rules
}
