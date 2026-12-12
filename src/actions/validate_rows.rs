use std::sync::Arc;

use laravel::model::{row, update};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::ImportsConfig;
use crate::data::{CellError, ImportCounts};
use crate::enums::{RowOutcome, RowStatus, SessionStatus, SourceFormat};
use crate::error::ImportsError;
use crate::events::{ImportPreviewFailed, ImportPreviewProgressed, ImportPreviewed};
use crate::models::{ImportRowResult, ImportSession};
use crate::pipeline::keys::InFileKeys;
use crate::pipeline::row::{RowEvaluation, RowPipeline, outcome};
use crate::reading::{Cell, NumberedRow, ReadOptions, SheetSelector, SpreadsheetFile};
use crate::scoping::OwnerScope;
use crate::support::temp::TempDir;
use crate::support::working_copy::WorkingCopy;
use crate::support::{clock, files, locales, state, tx};

/// One data row from the reader thread: its number, cells and the offset a commit resumes from.
type ReadRow = (u64, Vec<Option<Cell>>, u64);

/// The preview pass: every data row, window by window, through the row pipeline. Writes only the
/// exceptions (invalid, duplicate, matched rows), never row values, plus the counts, the commit
/// chunk offsets and, for XLSX, the working copy. Nothing is written to host tables and no
/// importer callback runs. Every write is guarded by `preview_version`: a run whose version went
/// stale (the mapping changed meanwhile) stops without writing into the newer preview.
///
/// The file streams: a blocking reader thread hands rows over a bounded channel while this task
/// evaluates them, so at most a window or two of rows is ever in memory.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ValidateRows;

#[derive(Default)]
struct Counts {
    valid: i64,
    invalid: i64,
    duplicates_in_file: i64,
    matched: i64,
    template_rows: i64,
    blank_rows: i64,
    creates: i64,
    updates: i64,
    skips: i64,
}

impl ValidateRows {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) async fn execute(&self, session_id: crate::ImportId, version: i64) -> Result<(), ImportsError> {
        let Some(session) = ImportSession::query().find(session_id).await? else {
            return Ok(());
        };
        if session.preview_version != version || session.status != SessionStatus::Validating {
            return Ok(());
        }
        let owner = session.owner();
        let scope = super::owner_scope().await?;
        let inner = Arc::clone(&scope);
        super::in_owner(&scope, &owner, async move {
            match run(&session, version, inner).await {
                Ok(()) => Ok(()),
                Err(error) => {
                    let message: String = error.to_string().chars().take(500).collect();
                    let failed = update!(ImportSession::query()
                        .filter(ImportSession::id.eq(session.id))
                        .filter(ImportSession::preview_version.eq(version)) {
                        status: SessionStatus::PreviewFailed,
                        failure: Some(json!({"message": message})),
                        updated_at: Some(clock::now()),
                    })
                    .await?;
                    if failed > 0 {
                        let fresh = state::fresh(session.id).await?;
                        ImportPreviewFailed {
                            audit: state::audit(&fresh, None, fresh.actor().as_ref()),
                            reason: message,
                        }
                        .dispatch()
                        .await?;
                    }
                    Err(error)
                }
            }
        })
        .await
    }
}

// One flow, step for step the PHP twin's; split up, it reads worse.
#[allow(clippy::too_many_lines)]
async fn run(session: &ImportSession, version: i64, scope: Arc<dyn OwnerScope>) -> Result<(), ImportsError> {
    let importer = super::registry().await?.rows(&session.importer)?;
    let config = ImportsConfig::current();
    let timezone = jiff::tz::TimeZone::get(&session.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let mut pipeline = RowPipeline::new(
        Arc::clone(&importer),
        state::mapping(session).0,
        session.header_cells().len(),
        session.owner(),
        scope,
        &session.locale,
        timezone.clone(),
        session.date1904,
    );
    let chunk_size = config.chunk_size.get().max(super::preview_files::div_ceil(
        session.data_rows.max(1),
        config.max_chunks.get(),
    ));
    let chunk = u64::try_from(chunk_size).unwrap_or(1).max(1);
    let window = usize::try_from(config.preview_window.get()).unwrap_or(500).max(1);
    let progress_every = u64::try_from(config.progress_every.get()).unwrap_or(1000).max(1);
    if !guarded(session.id, version, || async {
        ImportRowResult::query()
            .filter(ImportRowResult::session_id.eq(session.id))
            .delete()
            .await?;
        Ok(())
    })
    .await?
    {
        return Ok(());
    }
    let temp = TempDir::new()?;
    let local = files::local_source(session, temp.path()).await?;
    let mut options = ReadOptions::from_config()?;
    options.limits = importer.limits();
    options.sheet = session.sheet.clone().map(SheetSelector::Name);
    options.delimiter = session
        .delimiter
        .as_deref()
        .and_then(|delimiter| delimiter.bytes().next());
    options.header_row = u64::try_from(session.header_row).unwrap_or(1).max(1);
    options.timezone = timezone;
    let working_local = (session.format == Some(SourceFormat::Xlsx)).then(|| temp.path().join("working.csv"));
    let (sender, mut receiver) = mpsc::channel::<ReadRow>(window.saturating_mul(2).min(4096));
    let reader = super::spawn_blocking({
        let working = working_local.clone();
        move || read(&local, options, working.as_deref(), &sender)
    });
    let mut walk = Walk {
        session,
        version,
        seen: InFileKeys::default(),
        counts: Counts::default(),
        offsets: Vec::new(),
        buffer: Vec::new(),
        processed: 0,
    };
    let mut previous = u64::try_from(session.header_row).unwrap_or(1);
    let mut stopped = false;
    while let Some((number, cells, offset)) = receiver.recv().await {
        walk.counts.blank_rows += i64::try_from(number.saturating_sub(previous.saturating_add(1))).unwrap_or(0);
        previous = number;
        if walk.processed.is_multiple_of(chunk) {
            walk.offsets.push(json!([offset, number]));
        }
        walk.buffer.push((number, cells));
        walk.processed += 1;
        if walk.buffer.len() >= window && !walk.window(&mut pipeline).await? {
            stopped = true;
            break;
        }
        if walk.processed.is_multiple_of(progress_every) && !walk.progress().await? {
            stopped = true;
            break;
        }
    }
    drop(receiver);
    let read_result = reader
        .await
        .map_err(|error| ImportsError::Io(std::io::Error::other(error.to_string())))?;
    if stopped {
        return Ok(());
    }
    read_result?;
    if !walk.buffer.is_empty() && !walk.window(&mut pipeline).await? {
        return Ok(());
    }
    let working_path = match &working_local {
        // Per version: a superseded run can only ever overwrite or delete its own copy.
        Some(local) => {
            let directory = session
                .file_path
                .rsplit_once('/')
                .map_or("", |(directory, _)| directory);
            let path = format!("{directory}/working-v{version}.csv");
            files::put_local(&session.file_disk, &path, local).await?;
            Some(path)
        }
        None => None,
    };
    let counts = &walk.counts;
    let duplicates = counts.duplicates_in_file + counts.matched;
    let total = ImportCounts {
        total: counts.valid + counts.invalid + duplicates,
        valid: counts.valid,
        invalid: counts.invalid,
        duplicates,
        duplicates_in_file: counts.duplicates_in_file,
        matched: counts.matched,
        creates: counts.creates,
        updates: counts.updates,
        skips: counts.skips,
        template_rows: counts.template_rows,
        blank_rows: counts.blank_rows,
    };
    let now = clock::now();
    let updated = update!(ImportSession::query()
        .filter(ImportSession::id.eq(session.id))
        .filter(ImportSession::preview_version.eq(version))
        .filter(ImportSession::status.eq(SessionStatus::Validating)) {
        status: SessionStatus::Previewed,
        counts: total.to_json(),
        chunk_size: Some(chunk_size),
        chunk_offsets: Some(Value::Array(walk.offsets.clone())),
        working_copy_path: working_path.clone(),
        processed_rows: i64::try_from(walk.processed).unwrap_or(i64::MAX),
        progress: 100_i64,
        previewed_at: Some(now),
        last_progress_at: Some(now),
        updated_at: Some(now),
    })
    .await?;
    if updated == 0 {
        if let Some(path) = working_path {
            laravel::storage::disk(&session.file_disk)?.delete(&path).await?;
        }
        return Ok(());
    }
    let fresh = state::fresh(session.id).await?;
    ImportPreviewed {
        audit: state::audit(&fresh, None, fresh.actor().as_ref()),
    }
    .dispatch()
    .await?;
    Ok(())
}

/// The reader thread: opens the file, writes the XLSX working copy and hands every data row over.
/// A closed channel (the preview stopped) ends it quietly.
fn read(
    path: &std::path::Path,
    options: ReadOptions,
    working: Option<&std::path::Path>,
    sender: &mpsc::Sender<ReadRow>,
) -> Result<(), ImportsError> {
    let mut file = SpreadsheetFile::open(path, options)?;
    let mut copy = working.map(WorkingCopy::create).transpose()?;
    let mut rows = file.rows()?;
    while let Some((number, cells)) = rows.next_row()? {
        let offset = match copy.as_mut() {
            Some(copy) => copy.write(number, &cells)?,
            None => rows.last_offset().unwrap_or(0),
        };
        if sender.blocking_send((number, cells, offset)).is_err() {
            return Ok(());
        }
    }
    if let Some(copy) = copy {
        copy.close()?;
    }
    Ok(())
}

struct Walk<'a> {
    session: &'a ImportSession,
    version: i64,
    seen: InFileKeys,
    counts: Counts,
    offsets: Vec<Value>,
    buffer: Vec<NumberedRow>,
    processed: u64,
}

impl Walk<'_> {
    /// Evaluates the buffered rows and stores their exceptions; false once the version is stale.
    async fn window(&mut self, pipeline: &mut RowPipeline) -> Result<bool, ImportsError> {
        let rows = std::mem::take(&mut self.buffer);
        let numbers: Vec<u64> = rows.iter().map(|(number, _)| *number).collect();
        let first_position = usize::try_from(self.processed).unwrap_or(usize::MAX) - rows.len();
        let template = crate::templates::window(&numbers, first_position);
        let evaluations = pipeline.evaluate(rows, &mut self.seen, &template).await?;
        let now = clock::now();
        let mut results = Vec::new();
        for evaluation in evaluations {
            if evaluation.template_row {
                self.counts.template_rows += 1;
                continue;
            }
            let planned = outcome(evaluation.status, self.session.mode);
            if evaluation.is_valid() {
                match planned {
                    RowOutcome::Create => self.counts.creates += 1,
                    RowOutcome::Update => self.counts.updates += 1,
                    RowOutcome::Skip => self.counts.skips += 1,
                }
            }
            match evaluation.status {
                RowStatus::Valid => self.counts.valid += 1,
                RowStatus::Invalid | RowStatus::Failed => self.counts.invalid += 1,
                RowStatus::DuplicateInFile => {
                    self.counts.duplicates_in_file += 1;
                    self.counts.skips += 1;
                }
                RowStatus::Matched => self.counts.matched += 1,
            }
            if evaluation.status != RowStatus::Valid {
                let errors = stored_errors(self.session, &evaluation);
                results.push(row!(ImportRowResult {
                    session_id: self.session.id,
                    row_number: i64::try_from(evaluation.number).unwrap_or(i64::MAX),
                    status: evaluation.status,
                    outcome: if evaluation.status == RowStatus::Invalid {
                        None
                    } else {
                        Some(planned)
                    },
                    errors: errors,
                    match_key: evaluation.match_key.clone(),
                    match_candidate: evaluation
                        .match_candidate
                        .and_then(|candidate| i64::try_from(candidate).ok()),
                    matched_record_id: evaluation
                        .matched
                        .as_ref()
                        .and_then(crate::definition::Record::record_key),
                    created_at: Some(now),
                    updated_at: Some(now),
                }));
            }
        }
        guarded(self.session.id, self.version, || async move {
            let mut results = results.into_iter().peekable();
            while results.peek().is_some() {
                let slice: Vec<_> = results.by_ref().take(200).collect();
                ImportRowResult::insert(slice).await?;
            }
            Ok(())
        })
        .await
    }

    /// Stores the progress; false once the version is stale.
    async fn progress(&self) -> Result<bool, ImportsError> {
        let total = self.session.data_rows.max(1);
        let processed = i64::try_from(self.processed).unwrap_or(i64::MAX);
        let now = clock::now();
        let updated = update!(ImportSession::query()
            .filter(ImportSession::id.eq(self.session.id))
            .filter(ImportSession::preview_version.eq(self.version)) {
            processed_rows: processed,
            progress: (processed.saturating_mul(100) / total).min(99),
            last_progress_at: Some(now),
            updated_at: Some(now),
        })
        .await?;
        if updated == 0 {
            return Ok(false);
        }
        ImportPreviewProgressed {
            audit: state::audit(self.session, None, self.session.actor().as_ref()),
            processed,
            total,
        }
        .dispatch()
        .await?;
        Ok(true)
    }
}

/// Runs `write` only while the session still validates this version, holding the session row
/// locked so a remap (which bumps the version) can't slip in between the check and the write.
async fn guarded<F, Fut>(session_id: crate::ImportId, version: i64, write: F) -> Result<bool, ImportsError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), ImportsError>>,
{
    tx::transaction(|| async move {
        let current = ImportSession::query()
            .filter(ImportSession::id.eq(session_id))
            .filter(ImportSession::preview_version.eq(version))
            .filter(ImportSession::status.eq(SessionStatus::Validating))
            .lock_for_update()
            .first()
            .await?
            .is_some();
        if current {
            write().await?;
        }
        Ok(current)
    })
    .await
}

fn stored_errors(session: &ImportSession, evaluation: &RowEvaluation) -> Option<Value> {
    let mut errors = evaluation.errors.clone();
    if evaluation.status == RowStatus::DuplicateInFile {
        let code = evaluation.duplicate_reason.as_deref().unwrap_or("duplicate_in_file");
        // A file-only key names the earlier row ("Same as row 3"); the natural key's wording stays.
        let message = match evaluation.duplicate_of {
            None => locales::line(&format!("imports::validation.{code}"), &[], &session.locale),
            Some(row) => locales::line(
                "imports::validation.same_as_row",
                &[("row", &row.to_string())],
                &session.locale,
            ),
        };
        errors = vec![CellError::row(code, &message, None)];
    }
    (!errors.is_empty()).then(|| CellError::stored_list(&errors))
}
