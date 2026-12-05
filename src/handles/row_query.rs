//! The preview's rows, filtered, each with a label (PHP `RowQuery`).

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::StreamExt;
use laravel::db::Builder;
use laravel::pagination::Paginator;
use tokio::sync::mpsc;

use crate::data::{CellError, RecordReference, RowFilter, RowResult};
use crate::definition::{Field, Importer};
use crate::enums::{ImportKind, RowOutcome, RowStatus, SourceFormat};
use crate::error::ImportsError;
use crate::models::{ImportRowResult, ImportSession};
use crate::pipeline::keys::InFileKeys;
use crate::pipeline::row::RowPipeline;
use crate::reading::{Cell, NumberedRow};
use crate::support::labels::RowLabels;
use crate::support::session_rows::{self, RowSource, SessionRows};
use crate::support::temp::TempDir;
use crate::support::{files, state};
use crate::templates;

/// Rows read and labelled per block.
const BLOCK: usize = 200;

/// The preview's rows, filtered, each with a label. Stored rows (flagged ones, and every entry of
/// a file batch) come from the row-result table; a row import's plain creates are never stored, so
/// a filter that lists them streams the file and merges the stored rows in. Labels and an update's
/// field diff are read from the file per page: row values are never stored.
#[derive(Debug, Clone)]
pub struct RowQuery {
    session: ImportSession,
    filter: RowFilter,
}

impl RowQuery {
    pub(crate) const fn new(session: ImportSession, filter: RowFilter) -> Self {
        Self { session, filter }
    }

    /// One page (`per_page` 1–500, `page` from 1; `None`: the request's `page`).
    ///
    /// # Errors
    ///
    /// A pruned file, or a failing database.
    pub async fn paginate(&self, per_page: u64, page: Option<u64>) -> Result<Paginator<RowResult>, ImportsError> {
        let per_page = per_page.clamp(1, 500);
        let page = page.unwrap_or_else(laravel::pagination::current_page).max(1);
        let take = usize::try_from(per_page).unwrap_or(500);
        let skip = usize::try_from((page - 1).saturating_mul(per_page)).unwrap_or(usize::MAX);
        let paginator = |items: Vec<RowResult>, total: i64| {
            Paginator::new(items, u64::try_from(total).unwrap_or(0), per_page, page)
        };
        if self.streams() {
            if self.filter.every_row {
                let mut items = Vec::new();
                self.every(skip, |result| {
                    items.push(result);
                    items.len() < take
                })
                .await?;
                return Ok(paginator(items, self.session.count_of("total")));
            }
            if self.plain_creates() {
                let mut items = Vec::new();
                let mut skipped = 0;
                self.streamed(|result| {
                    if skipped < skip {
                        skipped += 1;
                        return true;
                    }
                    items.push(result);
                    items.len() < take
                })
                .await?;
                return Ok(paginator(items, self.session.count_of("creates")));
            }
            let mut matching = Vec::new();
            self.streamed(|result| {
                matching.push(result);
                true
            })
            .await?;
            let total = i64::try_from(matching.len()).unwrap_or(i64::MAX);
            return Ok(paginator(matching.into_iter().skip(skip).take(take).collect(), total));
        }
        if self.filter.field.is_some() {
            let matching = self.stored().await?;
            let total = i64::try_from(matching.len()).unwrap_or(i64::MAX);
            let page_rows = matching.into_iter().skip(skip).take(take).collect();
            return Ok(paginator(self.labelled(page_rows).await?, total));
        }
        let total = i64::try_from(self.query().count().await?).unwrap_or(i64::MAX);
        let rows = self
            .query()
            .order_by(ImportRowResult::row_number)
            .offset(u64::try_from(skip).unwrap_or(u64::MAX))
            .limit(per_page)
            .get()
            .await?;
        let mut results = self.labelled(rows).await?;
        if self.filter.outcome == Some(RowOutcome::Update) {
            results = self.with_changes(results).await?;
        }
        Ok(paginator(results, total))
    }

    /// Every matching row, in row order.
    ///
    /// # Errors
    ///
    /// A pruned file, or a failing database.
    pub async fn get(&self) -> Result<Vec<RowResult>, ImportsError> {
        let mut all = Vec::new();
        if self.streams() {
            self.streamed(|result| {
                all.push(result);
                true
            })
            .await?;
            return Ok(all);
        }
        let stored = self.stored().await?;
        for block in stored.chunks(BLOCK) {
            all.extend(self.labelled(block.to_vec()).await?);
        }
        Ok(all)
    }

    /// How many rows match.
    ///
    /// # Errors
    ///
    /// A pruned file, or a failing database.
    pub async fn count(&self) -> Result<u64, ImportsError> {
        let streams = self.streams();
        if streams && self.filter.every_row {
            return Ok(u64::try_from(self.session.count_of("total")).unwrap_or(0));
        }
        if streams && self.plain_creates() {
            return Ok(u64::try_from(self.session.count_of("creates")).unwrap_or(0));
        }
        if streams {
            let mut count = 0_u64;
            self.streamed(|_| {
                count += 1;
                true
            })
            .await?;
            return Ok(count);
        }
        if self.filter.field.is_some() {
            return Ok(u64::try_from(self.stored().await?.len()).unwrap_or(u64::MAX));
        }
        Ok(self.query().count().await?)
    }

    fn plain_creates(&self) -> bool {
        self.filter.lists_creates() && self.filter.statuses.is_empty() && self.filter.field.is_none()
    }

    /// Whether the list holds plain creates read from the file. `creates()` always does (and
    /// refuses a session without a preview); `all()` and `status(Valid)` do once the preview
    /// stored its chunk offsets and while the file is kept, else they list stored rows.
    fn streams(&self) -> bool {
        if self.session.kind != ImportKind::Rows || !self.filter.lists_valid_rows() {
            return false;
        }
        if self.filter.lists_creates() && !self.filter.every_row {
            return true;
        }
        self.readable()
    }

    fn readable(&self) -> bool {
        self.session.chunk_offsets.is_some() && self.session.file_pruned_at.is_none()
    }

    fn query(&self) -> Builder<ImportRowResult> {
        let mut query = ImportRowResult::query().filter(ImportRowResult::session_id.eq(self.session.id));
        if !self.filter.statuses.is_empty() {
            query = query.filter(ImportRowResult::status.is_in(self.filter.statuses.clone()));
        }
        if let Some(outcome) = self.filter.outcome {
            query = query.filter(ImportRowResult::outcome.eq(outcome));
        }
        query
    }

    /// The stored rows the filter matches, in row order.
    async fn stored(&self) -> Result<Vec<ImportRowResult>, ImportsError> {
        let mut rows = Vec::new();
        let mut cursor = self.query().order_by(ImportRowResult::row_number).cursor();
        while let Some(row) = cursor.next().await {
            let row = row?;
            if self.has_field_error(&CellError::list(row.errors.as_ref())) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    fn has_field_error(&self, errors: &[CellError]) -> bool {
        self.filter.field.as_ref().is_none_or(|field| {
            errors
                .iter()
                .any(|error| error.field.as_deref() == Some(field.as_str()))
        })
    }

    async fn importer(&self) -> Result<Arc<dyn Importer>, ImportsError> {
        crate::actions::registry().await?.rows(&self.session.importer)
    }

    fn result(&self, row: &ImportRowResult, label: Option<String>, morph: Option<&str>) -> RowResult {
        RowResult {
            row_number: row.row_number,
            status: row.status,
            outcome: row.outcome,
            errors: CellError::list(row.errors.as_ref()),
            matched: row.matched_record_id.zip(morph).map(|(id, morph)| RecordReference {
                kind: morph.to_owned(),
                id,
            }),
            changes: Vec::new(),
            label: Some(row.label.clone().or(label).unwrap_or_else(|| {
                RowLabels::fallback(u64::try_from(row.row_number).unwrap_or(0), &self.session.locale)
            })),
        }
    }

    /// The target's morph name, for a row importer's matches.
    async fn morph(&self) -> Result<Option<String>, ImportsError> {
        Ok(match crate::actions::registry().await?.find(&self.session.importer)? {
            crate::registry::Definition::Rows(importer) => Some(importer.target().morph),
            crate::registry::Definition::Files(_) => None,
        })
    }

    /// The local file a session's rows are read from (CSV source, XLSX working copy).
    async fn local(&self, temp: &TempDir) -> Result<PathBuf, ImportsError> {
        if self.session.format == Some(SourceFormat::Xlsx) {
            files::local_working_copy(&self.session, temp.path()).await
        } else {
            files::local_source(&self.session, temp.path()).await
        }
    }

    /// Stored rows as results, labelled from their cells in one pass over the file (a file
    /// batch's entries carry their file name). Without the file, a row is labelled "Row N".
    async fn labelled(&self, rows: Vec<ImportRowResult>) -> Result<Vec<RowResult>, ImportsError> {
        let mut labels: HashMap<i64, String> = HashMap::new();
        if !rows.is_empty() && self.session.kind == ImportKind::Rows && self.readable() {
            let importer = self.importer().await?;
            let labeler = RowLabels::new(importer.as_ref(), &state::mapping(&self.session).0);
            let candidates: HashMap<i64, Option<usize>> = rows
                .iter()
                .map(|row| {
                    (
                        row.row_number,
                        row.match_candidate
                            .and_then(|candidate| usize::try_from(candidate).ok()),
                    )
                })
                .collect();
            let wanted: BTreeSet<u64> = rows
                .iter()
                .filter_map(|row| u64::try_from(row.row_number).ok())
                .collect();
            match self.pick(wanted, importer.limits().columns).await {
                Ok(picked) => {
                    for (number, cells) in picked {
                        let number = i64::try_from(number).unwrap_or(i64::MAX);
                        let candidate = candidates.get(&number).copied().flatten();
                        if let Some(label) = labeler.of(&cells, candidate) {
                            labels.insert(number, label);
                        }
                    }
                }
                // The file went missing without being marked pruned: the rows keep "Row N".
                Err(ImportsError::State(_)) => {}
                Err(error) => return Err(error),
            }
        }
        let morph = self.morph().await?;
        Ok(rows
            .iter()
            .map(|row| self.result(row, labels.remove(&row.row_number), morph.as_deref()))
            .collect())
    }

    async fn pick(&self, wanted: BTreeSet<u64>, columns: u64) -> Result<Vec<NumberedRow>, ImportsError> {
        let temp = TempDir::new()?;
        let local = self.local(&temp).await?;
        let source = RowSource::of(&self.session, columns);
        let picked = crate::actions::blocking(move || session_rows::pick(&source, &local, &wanted)).await;
        drop(temp);
        picked
    }

    /// The filter's rows of a row import in file order: plain creates read from the file,
    /// stored rows merged in. `sink` returns false to stop.
    async fn streamed(&self, mut sink: impl FnMut(RowResult) -> bool) -> Result<(), ImportsError> {
        let filter = self.filter.clone();
        self.every(0, |result| if accepts(&filter, &result) { sink(result) } else { true })
            .await
    }

    /// Every data row of a row import, labelled, from the `skip`-th on (template rows aren't data
    /// rows). A deep page starts at the commit chunk that holds it instead of the file's top.
    async fn every(&self, mut skip: usize, mut sink: impl FnMut(RowResult) -> bool) -> Result<(), ImportsError> {
        // No stored offset = the preview found no data rows; a session never previewed has none
        // at all and SessionRows refuses it as stale.
        let offsets = self.session.offsets();
        if offsets.as_ref().is_some_and(Vec::is_empty) {
            return Ok(());
        }
        let offsets = offsets.unwrap_or_default();
        let size = usize::try_from(self.session.chunk_size.unwrap_or(1).max(1)).unwrap_or(1);
        let mut chunk = 0;
        if skip > 0 {
            // Template rows can only be the first WINDOW rows read: past them, a data row's
            // position among the rows read is its position among data rows plus the template rows.
            let read = skip.saturating_add(usize::try_from(self.session.count_of("template_rows")).unwrap_or(0));
            let target = read / size;
            if target > 0 && target * size >= templates::WINDOW {
                if offsets.get(target).is_none() {
                    return Ok(());
                }
                chunk = target;
                skip = read - target * size;
            }
        }
        let (offset, first) = offsets.get(chunk).copied().unwrap_or((0, 1));
        self.read(offset, first, chunk * size, |result| {
            if skip > 0 {
                skip -= 1;
                return true;
            }
            sink(result)
        })
        .await
    }

    /// The data rows from a chunk's offset, block by block, merged with their stored results.
    async fn read(
        &self,
        offset: u64,
        first: u64,
        mut position: usize,
        mut sink: impl FnMut(RowResult) -> bool,
    ) -> Result<(), ImportsError> {
        let importer = self.importer().await?;
        let mapping = state::mapping(&self.session).0;
        let labeler = RowLabels::new(importer.as_ref(), &mapping);
        let fields = importer.fields();
        let template_fields: Vec<&Field> = fields.iter().collect();
        let expectations = templates::expectations(
            &template_fields,
            &crate::config::ImportsConfig::current().header_locales(),
            &self.session.locale,
        );
        let temp = TempDir::new()?;
        let local = self.local(&temp).await?;
        let source = RowSource::of(&self.session, importer.limits().columns);
        let (sender, mut receiver) = mpsc::channel::<Vec<NumberedRow>>(2);
        let reader = crate::actions::spawn_blocking(move || -> Result<(), ImportsError> {
            let mut rows = SessionRows::from(&source, &local, offset, first)?;
            let mut block = Vec::with_capacity(BLOCK);
            while let Some(row) = rows.next_row()? {
                block.push(row);
                if block.len() >= BLOCK && sender.blocking_send(std::mem::take(&mut block)).is_err() {
                    return Ok(());
                }
            }
            if !block.is_empty() {
                let _ = sender.blocking_send(block);
            }
            Ok(())
        });
        let mut stopped = false;
        while let Some(rows) = receiver.recv().await {
            let count = rows.len();
            let results = self.block(&labeler, &expectations, &mapping, rows, position).await?;
            position += count;
            if !results.into_iter().all(&mut sink) {
                stopped = true;
                break;
            }
        }
        drop(receiver);
        let read = reader
            .await
            .map_err(|error| ImportsError::Io(std::io::Error::other(error.to_string())))?;
        drop(temp);
        if stopped { Ok(()) } else { read }
    }

    async fn block(
        &self,
        labeler: &RowLabels,
        expectations: &[Vec<(String, String)>],
        mapping: &[(usize, String)],
        rows: Vec<NumberedRow>,
        first_position: usize,
    ) -> Result<Vec<RowResult>, ImportsError> {
        let numbers: Vec<u64> = rows.iter().map(|(number, _)| *number).collect();
        let (Some(&from), Some(&to)) = (numbers.iter().min(), numbers.iter().max()) else {
            return Ok(Vec::new());
        };
        let stored: HashMap<i64, ImportRowResult> = ImportRowResult::query()
            .filter(ImportRowResult::session_id.eq(self.session.id))
            .filter(ImportRowResult::row_number.ge(i64::try_from(from).unwrap_or(i64::MAX)))
            .filter(ImportRowResult::row_number.le(i64::try_from(to).unwrap_or(i64::MAX)))
            .get()
            .await?
            .into_iter()
            .map(|result| (result.row_number, result))
            .collect();
        let morph = self.morph().await?;
        let window = templates::window(&numbers, first_position);
        let mut results = Vec::with_capacity(rows.len());
        for (number, cells) in rows {
            let key = i64::try_from(number).unwrap_or(i64::MAX);
            if let Some(result) = stored.get(&key) {
                let candidate = result
                    .match_candidate
                    .and_then(|candidate| usize::try_from(candidate).ok());
                results.push(self.result(result, labeler.of(&cells, candidate), morph.as_deref()));
                continue;
            }
            let by_field: Vec<(String, Option<Cell>)> = mapping
                .iter()
                .map(|(index, field)| (field.clone(), cells.get(*index).cloned().flatten()))
                .collect();
            if !window.contains(&number) || !templates::matches(expectations, &by_field) {
                results.push(RowResult {
                    row_number: key,
                    status: RowStatus::Valid,
                    outcome: Some(RowOutcome::Create),
                    errors: Vec::new(),
                    matched: None,
                    changes: Vec::new(),
                    label: Some(
                        labeler
                            .of(&cells, None)
                            .unwrap_or_else(|| RowLabels::fallback(number, &self.session.locale)),
                    ),
                });
            }
        }
        Ok(results)
    }

    /// An update's field diff, from the file's row against the matched record, inside the owner.
    async fn with_changes(&self, results: Vec<RowResult>) -> Result<Vec<RowResult>, ImportsError> {
        if results.is_empty() {
            return Ok(results);
        }
        let importer = self.importer().await?;
        let owner = self.session.owner();
        let wanted: BTreeSet<u64> = results
            .iter()
            .filter_map(|result| u64::try_from(result.row_number).ok())
            .collect();
        let rows = self.pick(wanted, importer.limits().columns).await?;
        let scope = crate::actions::owner_scope().await?;
        let mut pipeline = RowPipeline::new(
            Arc::clone(&importer),
            state::mapping(&self.session).0,
            self.session.header_cells().len(),
            owner.clone(),
            Arc::clone(&scope),
            &self.session.locale,
            jiff::tz::TimeZone::get(&self.session.timezone).unwrap_or(jiff::tz::TimeZone::UTC),
            self.session.date1904,
        );
        // References, natural-key matches and diff() read host models: only inside the owner.
        let changes = crate::actions::in_owner(&scope, &owner, async {
            let mut changes = HashMap::new();
            for evaluation in pipeline.evaluate(rows, &mut InFileKeys::default(), &[]).await? {
                if let (Some(row), Some(matched)) = (&evaluation.row, &evaluation.matched) {
                    changes.insert(
                        i64::try_from(evaluation.number).unwrap_or(i64::MAX),
                        importer.diff(matched, row),
                    );
                }
            }
            Ok(changes)
        })
        .await?;
        let mut changes = changes;
        Ok(results
            .into_iter()
            .map(|mut result| {
                result.changes = changes.remove(&result.row_number).unwrap_or_default();
                result
            })
            .collect())
    }
}

fn accepts(filter: &RowFilter, result: &RowResult) -> bool {
    if !filter.statuses.is_empty() && !filter.statuses.contains(&result.status) {
        return false;
    }
    if filter.outcome.is_some() && result.outcome != filter.outcome {
        return false;
    }
    filter.field.as_ref().is_none_or(|field| {
        result
            .errors
            .iter()
            .any(|error| error.field.as_deref() == Some(field.as_str()))
    })
}
