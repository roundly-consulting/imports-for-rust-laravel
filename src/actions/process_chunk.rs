use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use laravel::db::col;
use laravel::model::{create, update};
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::Value;

use crate::data::{CellError, ImportSummary, WrittenRow};
use crate::definition::target::key_is;
use crate::definition::{FileImporter, Importer, Record, RecordWrite};
use crate::enums::{BatchStatus, ImportOperation, RecordAction, RowOutcome, RowStatus, SourceFormat};
use crate::error::ImportsError;
use crate::events::ImportChunkProcessed;
use crate::models::{ImportBatch, ImportRowResult, ImportSession};
use crate::pipeline::keys::InFileKeys;
use crate::pipeline::row::{RowPipeline, outcome};
use crate::reading::NumberedRow;
use crate::registry::Definition;
use crate::rows::{ImportContext, ImportFile};
use crate::scoping::{OwnerScope, scoped};
use crate::support::session_rows::{self, RowSource};
use crate::support::temp::TempDir;
use crate::support::{clock, files, ledger, locales, state, tx};

/// Commits one chunk in ONE transaction: it opens by claiming the batch row (locked, `running`,
/// `chunks_completed == index`; anything else is a duplicate delivery or a retry of a committed
/// chunk, so no work), then writes each row in its own savepoint together with its ledger row,
/// and finally moves the chunk counter. The host write, the ledger, the row results and the
/// counter commit or roll back together: a retry after a crash is a no-op or a clean redo.
///
/// Rows the preview found invalid or duplicated are skipped; every other row is re-validated and
/// re-matched against the current data. A row error fails the row; an infrastructure error
/// retries the chunk.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProcessChunk;

/// The chunk's counts, in the stored order.
#[derive(Default)]
struct Counts(BTreeMap<&'static str, i64>);

impl Counts {
    fn add(&mut self, key: &'static str) {
        *self.0.entry(key).or_default() += 1;
    }
}

/// What a chunk needs to know, once.
struct Chunk<'a> {
    batch: &'a ImportBatch,
    session: &'a ImportSession,
    owner: ModelRef,
    definition: &'a Definition,
    scope: Arc<dyn OwnerScope>,
    context: ImportContext,
    index: i64,
}

impl ProcessChunk {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) async fn execute(&self, batch_id: crate::ImportId, index: i64, first: bool) -> Result<(), ImportsError> {
        let Some(batch) = ImportBatch::query().find(batch_id).await? else {
            return Ok(());
        };
        let session = state::fresh(batch.session_id).await?;
        let owner = session.owner();
        let definition = super::registry().await?.find(&session.importer)?;
        let scope = super::owner_scope().await?;
        let committer = batch.actor();
        let chunk = Chunk {
            batch: &batch,
            session: &session,
            owner: owner.clone(),
            definition: &definition,
            scope: Arc::clone(&scope),
            context: super::context(
                &session,
                &definition,
                committer.as_ref(),
                Some(batch.id),
                Arc::clone(&scope),
            ),
            index,
        };
        // Boxed: the chunk's future outgrew `large_futures` on Laravel Rust 0.4.
        Box::pin(super::in_owner(&scope, &owner, async {
            if first
                && !definition
                    .authorize(committer.as_ref(), &owner, ImportOperation::Commit)
                    .await
            {
                crate::support::commits::cancel(batch.laravel_batch_id.as_deref()).await?;
                super::fail_import::FailImport::new()
                    .execute(batch.id, "unauthorized", None)
                    .await?;
                return Ok(());
            }
            let (summary, count) = match &definition {
                Definition::Files(importer) => chunk.commit_files(importer.as_ref()).await?,
                Definition::Rows(importer) => {
                    let temp = TempDir::new()?;
                    let local = if session.format == Some(SourceFormat::Xlsx) {
                        files::local_working_copy(&session, temp.path()).await?
                    } else {
                        files::local_source(&session, temp.path()).await?
                    };
                    let source = RowSource::of(&session, importer.limits().columns);
                    let position = usize::try_from(index).unwrap_or(usize::MAX);
                    let rows = super::blocking(move || session_rows::chunk(&source, &local, position)).await?;
                    let count = rows.len();
                    (chunk.commit_rows(importer, rows).await?, count)
                }
            };
            if let Some(summary) = summary {
                let fresh = state::fresh_batch(batch.id).await?;
                // The chunk is committed: a failing listener is reported, never a failed chunk.
                if let Err(error) = (ImportChunkProcessed {
                    audit: state::audit(&session, Some(&fresh), committer.as_ref()),
                    chunk: index,
                    rows: i64::try_from(count).unwrap_or(i64::MAX),
                    summary,
                })
                .dispatch()
                .await
                {
                    laravel::report(error);
                }
            }
            Ok(())
        }))
        .await
    }
}

impl Chunk<'_> {
    /// Locks the batch row; only a running batch at exactly this chunk does work: a failed,
    /// abandoned or cancelled batch never writes again, whatever its leftover jobs do.
    async fn claim(&self) -> Result<Option<ImportBatch>, ImportsError> {
        let claimed = ImportBatch::query()
            .filter(ImportBatch::id.eq(self.batch.id))
            .lock_for_update()
            .first()
            .await?;
        Ok(claimed.filter(|claimed| claimed.status == BatchStatus::Running && claimed.chunks_completed == self.index))
    }

    async fn commit_rows(
        &self,
        importer: &Arc<dyn Importer>,
        rows: Vec<NumberedRow>,
    ) -> Result<Option<ImportSummary>, ImportsError> {
        tx::transaction(|| async {
            let Some(claimed) = self.claim().await? else {
                return Ok(None);
            };
            let numbers: Vec<u64> = rows.iter().map(|(number, _)| *number).collect();
            let stored = match (numbers.iter().min(), numbers.iter().max()) {
                (Some(&from), Some(&to)) => stored(self.session.id, from, to).await?,
                _ => HashMap::new(),
            };
            let mut counts = Counts::default();
            let mut pending = Vec::new();
            for (number, cells) in rows {
                match stored.get(&number).map(|result| result.status) {
                    Some(RowStatus::Invalid) => counts.add("invalid"),
                    Some(RowStatus::DuplicateInFile) => counts.add("duplicates"),
                    _ => pending.push((number, cells)),
                }
            }
            let mut pipeline = RowPipeline::new(
                Arc::clone(importer),
                state::mapping(self.session).0,
                self.session.header_cells().len(),
                self.owner.clone(),
                Arc::clone(&self.scope),
                &self.session.locale,
                jiff::tz::TimeZone::get(&self.session.timezone).unwrap_or(jiff::tz::TimeZone::UTC),
                self.session.date1904,
            );
            let first_position =
                usize::try_from(self.index.saturating_mul(self.session.chunk_size.unwrap_or(1).max(1)))
                    .unwrap_or(usize::MAX);
            let window = crate::templates::window(&numbers, first_position);
            let evaluations = if pending.is_empty() {
                Vec::new()
            } else {
                pipeline.evaluate(pending, &mut InFileKeys::default(), &window).await?
            };
            let mut written = Vec::new();
            for evaluation in evaluations {
                if evaluation.template_row {
                    continue;
                }
                let previous = stored
                    .get(&evaluation.number)
                    .map_or(RowStatus::Valid, |result| result.status);
                if previous != evaluation.status && previous != RowStatus::Failed {
                    counts.add("reclassified");
                }
                if !evaluation.is_valid() {
                    counts.add(if evaluation.status == RowStatus::DuplicateInFile {
                        "duplicates"
                    } else {
                        "failed"
                    });
                    fail_row(self.session.id, evaluation.number, &evaluation.errors).await?;
                    continue;
                }
                let plan = outcome(evaluation.status, self.session.mode);
                if plan == RowOutcome::Skip {
                    counts.add("skipped");
                    continue;
                }
                let Some(row) = evaluation.row.as_ref() else {
                    continue;
                };
                let matched = evaluation.matched.as_ref();
                let update = plan == RowOutcome::Update && matched.is_some();
                let write = self
                    .write(
                        evaluation.number,
                        || async {
                            match matched {
                                Some(record) if update => importer.update(record, row, &self.context).await,
                                _ => importer.create(row, &self.context).await,
                            }
                        },
                        plan == RowOutcome::Update,
                        None,
                    )
                    .await?;
                match write {
                    Some(write) => {
                        counts.add(action_key(write.action));
                        written.push(write);
                    }
                    None => counts.add("failed"),
                }
            }
            self.complete(claimed, counts, &written).await.map(Some)
        })
        .await
    }

    /// A file-batch chunk: every valid entry of the range becomes one record through the file
    /// importer's callback; hashes are re-checked against the ledger first.
    async fn commit_files(&self, importer: &dyn FileImporter) -> Result<(Option<ImportSummary>, usize), ImportsError> {
        let index = usize::try_from(self.index).unwrap_or(usize::MAX);
        let first = self
            .session
            .offsets()
            .and_then(|offsets| offsets.get(index).map(|(_, first)| *first))
            .unwrap_or(0);
        let results = ImportRowResult::query()
            .filter(ImportRowResult::session_id.eq(self.session.id))
            .filter(ImportRowResult::row_number.ge(i64::try_from(first).unwrap_or(i64::MAX)))
            .order_by(ImportRowResult::row_number)
            .limit(u64::try_from(self.session.chunk_size.unwrap_or(1).max(1)).unwrap_or(1))
            .get()
            .await?;
        let count = results.len();
        let summary = tx::transaction(|| async {
            let Some(claimed) = self.claim().await? else {
                return Ok(None);
            };
            let hashes: Vec<String> = results
                .iter()
                .filter(|result| result.status == RowStatus::Valid)
                .filter_map(|result| result.content_hash.clone())
                .collect();
            let earlier = ledger::earlier_files(importer, &self.owner, &hashes, self.session.id).await?;
            let mut counts = Counts::default();
            let mut written = Vec::new();
            for result in &results {
                if matches!(result.status, RowStatus::Invalid | RowStatus::Failed) {
                    counts.add("invalid");
                    continue;
                }
                let hash = result.content_hash.clone().unwrap_or_default();
                if result.status != RowStatus::Valid || earlier.contains(&hash) {
                    if result.status == RowStatus::Valid {
                        counts.add("reclassified");
                    }
                    counts.add("duplicates");
                    continue;
                }
                let file = ImportFile::new(
                    u64::try_from(result.row_number).unwrap_or(0),
                    result.label.as_deref().unwrap_or_default(),
                    &self.session.file_disk,
                    result.stored_path.as_deref().unwrap_or_default(),
                    u64::try_from(result.file_size.unwrap_or(0)).unwrap_or(0),
                    &hash,
                );
                let write = self
                    .write(
                        u64::try_from(result.row_number).unwrap_or(0),
                        || async { importer.create(&file, &self.context).await },
                        false,
                        result.content_hash.clone(),
                    )
                    .await?;
                match write {
                    Some(write) => {
                        counts.add(action_key(write.action));
                        written.push(write);
                    }
                    None => counts.add("failed"),
                }
            }
            self.complete(claimed, counts, &written).await.map(Some)
        })
        .await?;
        Ok((summary, count))
    }

    /// The chunk's ledger rows in bulk, after one fresh read of the records it created (so undo
    /// can tell later edits apart), then the chunk counter, all inside the chunk transaction.
    async fn complete(
        &self,
        mut claimed: ImportBatch,
        counts: Counts,
        written: &[WrittenRow],
    ) -> Result<ImportSummary, ImportsError> {
        let fresh = self.fresh(written).await?;
        let definition = self.definition;
        let checksum_of = |record: &Record| ledger::checksum(&definition.checksum_attributes(record));
        let target = definition.target();
        ledger::insert(
            &claimed,
            &self.owner,
            written,
            &fresh,
            &checksum_of,
            target.updated_at.as_deref(),
        )
        .await?;
        let mut total: Vec<(String, Value)> = match &claimed.counts {
            Value::Object(map) => map.iter().map(|(key, value)| (key.clone(), value.clone())).collect(),
            _ => Vec::new(),
        };
        for key in [
            "created",
            "linked",
            "updated",
            "skipped",
            "failed",
            "reclassified",
            "duplicates",
            "invalid",
        ] {
            let add = counts.0.get(key).copied().unwrap_or(0);
            match total.iter_mut().find(|(name, _)| name == key) {
                Some((_, value)) => *value = Value::from(value.as_i64().unwrap_or(0) + add),
                None => total.push((key.to_owned(), Value::from(add))),
            }
        }
        let total = crate::models::php_array(total);
        let now = clock::now();
        update!(claimed {
            counts: total.clone(),
            chunks_completed: self.index + 1,
            updated_at: Some(now),
        })
        .await?;
        update!(ImportSession::query().filter(ImportSession::id.eq(self.session.id)) {
            last_progress_at: Some(now),
        })
        .await?;
        Ok(ImportSummary::from_json(&total, None))
    }

    /// One row in its own savepoint: the host callback and the ownership and key checks. `None`
    /// = the row failed (recorded on its row result).
    async fn write<F, Fut>(
        &self,
        number: u64,
        callback: F,
        update: bool,
        content_hash: Option<String>,
    ) -> Result<Option<WrittenRow>, ImportsError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<RecordWrite, ImportsError>>,
    {
        let target = self.definition.target();
        let locale = self.session.locale.clone();
        let result = tx::transaction(|| async {
            let write = callback().await?;
            let record = target
                .query()
                .filter(key_is(&target.key, &write.key))
                .first::<Record>()
                .await?
                .map(|record| record.with_morph(&target));
            let Some(record) = record else {
                return Err(ImportsError::Row(locales::line(
                    "imports::validation.unsaved",
                    &[],
                    &locale,
                )));
            };
            if !self
                .scope
                .owns(&target, &record, &self.owner, &self.definition.ownership())
                .await?
            {
                return Err(ImportsError::Row(locales::line(
                    "imports::validation.outside_owner",
                    &[],
                    &locale,
                )));
            }
            let id = crate::support::keys::record(&record.reference())?;
            let action = if update {
                RecordAction::Updated
            } else if write.created {
                RecordAction::Created
            } else {
                RecordAction::Linked
            };
            Ok(WrittenRow {
                number,
                action,
                morph: target.morph.clone(),
                record: id,
                content_hash: content_hash.clone(),
            })
        })
        .await;
        let error = match result {
            Ok(written) => return Ok(Some(written)),
            Err(ImportsError::Framework(error)) if tx::is_infrastructure(&error) => {
                return Err(ImportsError::Framework(error));
            }
            Err(error) => error,
        };
        let (code, message) = match &error {
            ImportsError::Row(message) => ("callback_failed", message.clone()),
            ImportsError::Framework(inner) if laravel::db::is_unique_violation(inner) => (
                "duplicate_created_meanwhile",
                locales::line("imports::validation.duplicate_created_meanwhile", &[], &locale),
            ),
            _ => (
                "callback_failed",
                locales::line("imports::validation.callback_failed", &[], &locale),
            ),
        };
        let unique = matches!(&error, ImportsError::Framework(inner) if laravel::db::is_unique_violation(inner));
        if !matches!(error, ImportsError::Row(_)) && !unique {
            laravel::report(error);
        }
        fail_row(self.session.id, number, &[CellError::row(code, &message, None)]).await?;
        Ok(None)
    }

    /// One fresh read of the created records through the owner query, per 500. A created record
    /// the owner query can't see gets no checksum (undo then keeps it, `no_checksum`) and is
    /// reported, because the importer's ownership and its `create()` disagree.
    async fn fresh(&self, written: &[WrittenRow]) -> Result<HashMap<String, Record>, ImportsError> {
        let target = self.definition.target();
        let created: Vec<crate::RecordKey> = written
            .iter()
            .filter(|row| row.action == RecordAction::Created)
            .map(|row| row.record)
            .collect();
        let mut fresh = HashMap::new();
        for chunk in created.chunks(500) {
            let records = scoped(&self.scope, &target, &self.owner, &self.definition.ownership(), true)?
                .filter(col(target.key.as_str()).is_in(chunk.to_vec()))
                .get::<Record>()
                .await?;
            for record in records {
                let record = record.with_morph(&target);
                fresh.insert(ledger::record_key(&record.morph, &record.key()), record);
            }
        }
        for row in written {
            if row.action == RecordAction::Created
                && !fresh.contains_key(&ledger::record_key(&row.morph, &RefKey::from(row.record)))
            {
                laravel::report(ImportsError::InvalidImporter {
                    importer: self.definition.key(),
                    rule: format!(
                        "row {} created a record its ownership query cannot see; undo will keep it",
                        row.number
                    ),
                });
            }
        }
        Ok(fresh)
    }
}

const fn action_key(action: RecordAction) -> &'static str {
    match action {
        RecordAction::Created => "created",
        RecordAction::Linked => "linked",
        RecordAction::Updated => "updated",
    }
}

async fn stored(
    session_id: crate::ImportId,
    from: u64,
    to: u64,
) -> Result<HashMap<u64, ImportRowResult>, ImportsError> {
    let results = ImportRowResult::query()
        .filter(ImportRowResult::session_id.eq(session_id))
        .filter(ImportRowResult::row_number.ge(i64::try_from(from).unwrap_or(i64::MAX)))
        .filter(ImportRowResult::row_number.le(i64::try_from(to).unwrap_or(i64::MAX)))
        .get()
        .await?;
    Ok(results
        .into_iter()
        .map(|result| (u64::try_from(result.row_number).unwrap_or(0), result))
        .collect())
}

/// `updateOrCreate` on `(session_id, row_number)`: the row failed, with these errors.
async fn fail_row(session_id: crate::ImportId, number: u64, errors: &[CellError]) -> Result<(), ImportsError> {
    let row_number = i64::try_from(number).unwrap_or(i64::MAX);
    let now = clock::now();
    let stored_errors = CellError::stored_list(errors);
    let existing = ImportRowResult::query()
        .filter(ImportRowResult::session_id.eq(session_id))
        .filter(ImportRowResult::row_number.eq(row_number))
        .first()
        .await?;
    match existing {
        Some(mut result) => {
            update!(result {
                status: RowStatus::Failed,
                outcome: None::<RowOutcome>,
                errors: Some(stored_errors),
                updated_at: Some(now),
            })
            .await?;
        }
        None => {
            create!(ImportRowResult {
                session_id: session_id,
                row_number: row_number,
                status: RowStatus::Failed,
                errors: Some(stored_errors),
                created_at: Some(now),
                updated_at: Some(now),
            })
            .await?;
        }
    }
    Ok(())
}
