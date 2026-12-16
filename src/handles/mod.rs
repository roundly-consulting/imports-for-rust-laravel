//! Scoped handles over the API: one owner's imports, one session, one batch, one importer's
//! saved mappings, one importer, the importer list. Every write goes through
//! [`imports()`](crate::imports), so a test's fake sees it.

mod row_query;

use std::sync::Arc;

use laravel::db::Builder;
use package_toolkit_for_rust_laravel::reference::ModelRef;

pub use self::row_query::RowQuery;
use crate::data::SourceSettings;
use crate::data::{
    ImportCounts, ImportPreview, ImportSource, ImportSummary, ImporterDescriptor, MappingInput, Progress,
    RollbackReport, RowFilter, SaveMappingData, SavedMapping, UploadData, UploadFilesData, UploadedFile,
};
use crate::enums::{
    BatchStatus, DuplicateMode, ImportOperation, RecordAction, RollbackStatus, SessionStatus, TemplateFormat,
};
use crate::error::ImportsError;
use crate::mapping::MappingSuggestion;
use crate::models::{ImportBatch, ImportSession, ImportedRecord};
use crate::reading::{SheetInfo, SheetSelector};
use crate::registry::Definition;
use crate::support::state::{self, Verdicts};
use crate::support::{keys, ledger, saved_mappings};
use crate::templates::Template;

/// The app's importers, discoverable for a UI.
#[derive(Debug, Clone, Copy, Default)]
pub struct Importers;

impl Importers {
    /// Every importer.
    ///
    /// # Errors
    ///
    /// An invalid importer definition.
    pub async fn all(&self) -> Result<Vec<Definition>, ImportsError> {
        crate::actions::registry().await?.all()
    }

    /// One by key.
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`].
    pub async fn find(&self, key: &str) -> Result<Definition, ImportsError> {
        crate::actions::registry().await?.find(key)
    }

    /// Whether `key` is registered.
    ///
    /// # Errors
    ///
    /// An invalid importer definition.
    pub async fn has(&self, key: &str) -> Result<bool, ImportsError> {
        crate::actions::registry().await?.has(key)
    }

    /// One importer, described for a UI.
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`].
    pub async fn describe(&self, key: &str, locale: Option<&str>) -> Result<ImporterDescriptor, ImportsError> {
        Ok(self.find(key).await?.describe(locale))
    }

    /// The importers `actor` may view for `owner`, described in `locale`.
    ///
    /// # Errors
    ///
    /// An invalid importer definition.
    pub async fn available(
        &self,
        actor: Option<&ModelRef>,
        owner: &ModelRef,
        locale: Option<&str>,
    ) -> Result<Vec<ImporterDescriptor>, ImportsError> {
        Ok(crate::actions::registry()
            .await?
            .available(actor, owner)
            .await?
            .iter()
            .map(|definition| definition.describe(locale))
            .collect())
    }
}

/// One importer: its descriptor, template and modes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImporterHandle {
    key: String,
}

impl ImporterHandle {
    pub(crate) fn new(key: &str) -> Self {
        Self { key: key.to_owned() }
    }

    /// The importer, described for a UI.
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`].
    pub async fn descriptor(&self, locale: Option<&str>) -> Result<ImporterDescriptor, ImportsError> {
        Importers.describe(&self.key, locale).await
    }

    /// Its template.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::template`](crate::ImportsApi::template).
    pub async fn template(
        &self,
        format: Option<TemplateFormat>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError> {
        crate::imports().await?.template(&self.key, format, locale).await
    }

    /// Its duplicate modes (none for a file importer).
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`].
    pub async fn modes(&self) -> Result<Vec<DuplicateMode>, ImportsError> {
        Ok(match Importers.find(&self.key).await? {
            Definition::Rows(importer) => importer.modes(),
            Definition::Files(_) => Vec::new(),
        })
    }
}

/// Everything one owner (a team, a company, a user) imports. Scoping is a security boundary: a
/// session or batch of another owner isn't found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerImports {
    owner: ModelRef,
    actor: Option<ModelRef>,
}

impl OwnerImports {
    pub(crate) fn new(owner: ModelRef) -> Self {
        Self { owner, actor: None }
    }

    /// Acts as `actor`: the importer's `authorize()` is asked about it for every operation.
    #[must_use]
    pub fn by(mut self, actor: Option<ModelRef>) -> Self {
        self.actor = actor;
        self
    }

    /// Uploads a CSV or XLSX file for `importer`.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::upload`](crate::ImportsApi::upload).
    pub async fn upload(&self, importer: &str, source: ImportSource) -> Result<SessionHandle, ImportsError> {
        self.upload_with(UploadData::new(importer, self.owner.clone(), None, source))
            .await
    }

    /// Uploads with options (sheet, delimiter, header row, locale); the owner and actor are the
    /// handle's.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::upload`](crate::ImportsApi::upload).
    pub async fn upload_with(&self, mut data: UploadData) -> Result<SessionHandle, ImportsError> {
        data.owner = self.owner.clone();
        data.actor.clone_from(&self.actor);
        let session = crate::imports().await?.upload(data).await?;
        Ok(SessionHandle::new(session, self.actor.clone()))
    }

    /// Uploads files and ZIP archives for a file importer.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::upload_files`](crate::ImportsApi::upload_files).
    pub async fn upload_files(
        &self,
        importer: &str,
        files: Vec<UploadedFile>,
        locale: Option<&str>,
    ) -> Result<SessionHandle, ImportsError> {
        let data = UploadFilesData {
            importer: importer.to_owned(),
            owner: self.owner.clone(),
            actor: self.actor.clone(),
            files,
            locale: locale.map(ToOwned::to_owned),
        };
        let session = crate::imports().await?.upload_files(data).await?;
        Ok(SessionHandle::new(session, self.actor.clone()))
    }

    /// The owner's sessions the actor may view, newest first: with `importer`, that importer's
    /// (refused unless the actor may view it); without, those of every importer that allows
    /// `View`. `statuses` narrows them.
    ///
    /// # Errors
    ///
    /// A refused authorization or an unknown importer.
    pub async fn sessions(
        &self,
        importer: Option<&str>,
        statuses: &[SessionStatus],
    ) -> Result<Builder<ImportSession>, ImportsError> {
        let registry = crate::actions::registry().await?;
        let mut query = self.scope();
        if let Some(importer) = importer {
            state::check(
                &registry.find(importer)?,
                self.actor.as_ref(),
                &self.owner,
                ImportOperation::View,
            )
            .await?;
            query = query.filter(ImportSession::importer.eq(importer.to_owned()));
        } else {
            let keys: Vec<String> = registry
                .available(self.actor.as_ref(), &self.owner)
                .await?
                .iter()
                .map(Definition::key)
                .collect();
            query = query.filter(ImportSession::importer.is_in(keys));
        }
        if !statuses.is_empty() {
            query = query.filter(ImportSession::status.is_in(statuses.to_vec()));
        }
        Ok(query)
    }

    /// One of the owner's sessions.
    ///
    /// # Errors
    ///
    /// [`ImportsError::SessionNotFound`] for another owner's (or a discarded) session.
    pub async fn session(&self, id: &str) -> Result<SessionHandle, ImportsError> {
        let session = match keys::accepts(id) {
            Some(id) => self.scope().filter(ImportSession::id.eq(id)).first().await?,
            None => None,
        };
        Ok(SessionHandle::new(
            session.ok_or(ImportsError::SessionNotFound)?,
            self.actor.clone(),
        ))
    }

    /// One of the owner's batches (a discarded session's too).
    ///
    /// # Errors
    ///
    /// [`ImportsError::BatchNotFound`] for another owner's batch.
    pub async fn batch(&self, id: &str) -> Result<BatchHandle, ImportsError> {
        let batch = match keys::accepts(id) {
            Some(id) => {
                let sessions = ImportSession::query()
                    .filter(ImportSession::owner_type.eq(self.owner.kind.clone()))
                    .filter(ImportSession::owner_id.eq(keys::host(&self.owner, "owner")?))
                    .select_column(ImportSession::id);
                ImportBatch::query()
                    .filter(ImportBatch::id.eq(id))
                    .filter(laravel::db::col("session_id").is_in(sessions))
                    .first()
                    .await?
            }
            None => None,
        };
        Ok(BatchHandle::new(
            batch.ok_or(ImportsError::BatchNotFound)?,
            self.actor.clone(),
        ))
    }

    /// The owner's saved mappings for `importer`.
    #[must_use]
    pub fn mappings(&self, importer: &str) -> SavedMappingsHandle {
        SavedMappingsHandle {
            owner: self.owner.clone(),
            actor: self.actor.clone(),
            importer: importer.to_owned(),
        }
    }

    /// The session of `importer` committing or rolling back for this owner, if any.
    ///
    /// # Errors
    ///
    /// A refused authorization or an unknown importer.
    pub async fn running(&self, importer: &str) -> Result<Option<SessionHandle>, ImportsError> {
        let session = self
            .sessions(Some(importer), &[SessionStatus::Committing, SessionStatus::RollingBack])
            .await?
            .first()
            .await?;
        Ok(session.map(|session| SessionHandle::new(session, self.actor.clone())))
    }

    /// Every session of this owner: the scoping boundary, before any authorization.
    fn scope(&self) -> Builder<ImportSession> {
        let id = keys::host(&self.owner, "owner").unwrap_or_else(|_| crate::ImportKey::unmatched());
        ImportSession::not_trashed()
            .filter(ImportSession::owner_type.eq(self.owner.kind.clone()))
            .filter(ImportSession::owner_id.eq(id))
            .latest(ImportSession::id)
    }
}

/// One import session: source, mapping, mode, preview, commit. Mutators consume and return the
/// handle, so the flow chains: `session.map(m).await?.mode(DuplicateMode::Update).await?.preview(None).await?`.
///
/// Reads ask the importer's `authorize()` for `View` (once per handle), writes their own
/// operation. A `None` actor is system code; the importer's `authorize()` decides.
#[derive(Debug, Clone)]
pub struct SessionHandle {
    session: ImportSession,
    actor: Option<ModelRef>,
    verdicts: Arc<Verdicts>,
}

impl SessionHandle {
    pub(crate) fn new(session: ImportSession, actor: Option<ModelRef>) -> Self {
        Self {
            session,
            actor,
            verdicts: Arc::default(),
        }
    }

    /// The same session, acting as `actor`.
    #[must_use]
    pub fn by(self, actor: Option<ModelRef>) -> Self {
        Self::new(self.session, actor)
    }

    /// The model, as last read.
    #[must_use]
    pub const fn model(&self) -> &ImportSession {
        &self.session
    }

    /// The id.
    #[must_use]
    pub const fn id(&self) -> crate::ImportId {
        self.session.id
    }

    async fn authorize(&self, operation: ImportOperation) -> Result<(), ImportsError> {
        let definition = crate::actions::registry().await?.find(&self.session.importer)?;
        self.verdicts
            .check(&definition, self.actor.as_ref(), &self.session.owner(), operation)
            .await
    }

    async fn refresh(&mut self) -> Result<(), ImportsError> {
        self.session = state::fresh(self.session.id).await?;
        Ok(())
    }

    /// The status, read fresh.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn status(&mut self) -> Result<SessionStatus, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        self.refresh().await?;
        Ok(self.session.status)
    }

    /// Still validating on the queue: poll until [`is_previewed`](Self::is_previewed).
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn is_validating(&mut self) -> Result<bool, ImportsError> {
        Ok(self.status().await? == SessionStatus::Validating)
    }

    /// Every row checked: counts and rows are final and the session can be committed.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn is_previewed(&mut self) -> Result<bool, ImportsError> {
        Ok(self.status().await? == SessionStatus::Previewed)
    }

    /// Committing or past it (completed, failed, cancelled, undone).
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn is_committed(&mut self) -> Result<bool, ImportsError> {
        Ok(matches!(
            self.status().await?,
            SessionStatus::Committing
                | SessionStatus::Completed
                | SessionStatus::Failed
                | SessionStatus::Cancelled
                | SessionStatus::RollingBack
                | SessionStatus::RolledBack
                | SessionStatus::RollbackFailed
        ))
    }

    /// The workbook's sheets (none for CSV).
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn sheets(&self) -> Result<Vec<SheetInfo>, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        Ok(match &self.session.sheets {
            Some(serde_json::Value::Array(sheets)) => sheets
                .iter()
                .filter_map(|sheet| {
                    Some(SheetInfo {
                        name: sheet.get("name")?.as_str()?.to_owned(),
                        index: sheet
                            .get("index")
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|index| u32::try_from(index).ok()),
                        visible: sheet.get("visible")?.as_bool()?,
                    })
                })
                .collect(),
            _ => Vec::new(),
        })
    }

    /// The header row as a UI shows it (a blank header is `Column C`).
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn headers(&self) -> Result<Vec<String>, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        Ok(state::display_headers(&self.session, None))
    }

    /// Reads another worksheet.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::configure_source`](crate::ImportsApi::configure_source).
    pub async fn use_sheet(self, sheet: impl Into<SheetSelector>) -> Result<Self, ImportsError> {
        self.configure(SourceSettings {
            sheet: Some(sheet.into()),
            ..SourceSettings::default()
        })
        .await
    }

    /// Reads the CSV with another delimiter.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::configure_source`](crate::ImportsApi::configure_source).
    pub async fn use_delimiter(self, delimiter: char) -> Result<Self, ImportsError> {
        self.configure(SourceSettings {
            delimiter: Some(delimiter),
            ..SourceSettings::default()
        })
        .await
    }

    /// Reads the headers from another row.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::configure_source`](crate::ImportsApi::configure_source).
    pub async fn use_header_row(self, row: u64) -> Result<Self, ImportsError> {
        self.configure(SourceSettings {
            header_row: Some(row),
            ..SourceSettings::default()
        })
        .await
    }

    async fn configure(mut self, settings: SourceSettings) -> Result<Self, ImportsError> {
        self.session = crate::imports()
            .await?
            .configure_source(&self.session, self.actor.as_ref(), settings)
            .await?;
        Ok(self)
    }

    /// A mapping suggestion for the headers.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn suggest_mapping(&self) -> Result<MappingSuggestion, ImportsError> {
        crate::imports()
            .await?
            .suggest_mapping(&self.session, self.actor.as_ref())
            .await
    }

    /// Maps columns (by header text or 0-based column) to fields.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::map`](crate::ImportsApi::map).
    pub async fn map(mut self, mapping: impl Into<MappingInput>) -> Result<Self, ImportsError> {
        self.session = crate::imports()
            .await?
            .map(&self.session, mapping.into(), self.actor.as_ref())
            .await?;
        Ok(self)
    }

    /// Saves the current mapping under `name`.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::save_mapping`](crate::ImportsApi::save_mapping).
    pub async fn save_mapping(self, name: &str) -> Result<Self, ImportsError> {
        let data = SaveMappingData::from_session(&self.session, name, self.actor.clone());
        crate::imports().await?.save_mapping(data).await?;
        Ok(self)
    }

    /// Chooses the duplicate mode.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::choose_mode`](crate::ImportsApi::choose_mode).
    pub async fn mode(mut self, mode: DuplicateMode) -> Result<Self, ImportsError> {
        self.session = crate::imports()
            .await?
            .choose_mode(&self.session, mode, self.actor.as_ref())
            .await?;
        Ok(self)
    }

    /// Validates every row: in the request up to `preview.sync_threshold` rows, else on the
    /// queue (`Some(true)` / `Some(false)` forces either).
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::preview`](crate::ImportsApi::preview).
    pub async fn preview(mut self, queue: Option<bool>) -> Result<Self, ImportsError> {
        self.session = crate::imports()
            .await?
            .preview(&self.session, self.actor.as_ref(), queue)
            .await?;
        Ok(self)
    }

    /// The preview's counts, read fresh.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn counts(&mut self) -> Result<ImportCounts, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        self.refresh().await?;
        Ok(ImportCounts::from_json(&self.session.counts))
    }

    /// The preview's verdict: counts, the update notice, the mode, the unmapped columns.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn preview_data(&mut self) -> Result<ImportPreview, ImportsError> {
        let counts = self.counts().await?;
        let mapped: Vec<usize> = state::mapping(&self.session)
            .0
            .into_iter()
            .map(|(index, _)| index)
            .collect();
        let update_notice = (counts.updates > 0).then(|| {
            package_toolkit_for_rust_laravel::translation::choice_in(
                &self.session.locale,
                "imports::preview.update_notice",
                counts.updates,
                &[("count", &counts.updates.to_string())],
            )
        });
        Ok(ImportPreview {
            counts,
            update_notice,
            mode: self.session.mode,
            unmapped_columns: (0..self.session.header_cells().len())
                .filter(|index| !mapped.contains(index))
                .collect(),
        })
    }

    /// The running phase's progress: the commit's while committing, else the preview's.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn progress(&mut self) -> Result<Progress, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        self.refresh().await?;
        if self.session.status == SessionStatus::Committing
            && let Some(batch) = self.batch_model().await?
        {
            return self.batch_handle(batch).progress().await;
        }
        Ok(Progress {
            processed: self.session.processed_rows,
            total: self.session.data_rows,
            percent: self.session.progress,
            phase: "preview".to_owned(),
        })
    }

    /// The preview's rows, filtered (`None`: every row).
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn rows(&self, filter: Option<RowFilter>) -> Result<RowQuery, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        Ok(RowQuery::new(
            self.session.clone(),
            filter.unwrap_or_else(RowFilter::all),
        ))
    }

    /// The failing rows plus an "Errors" column, ready to fix and re-upload.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::error_report`](crate::ImportsApi::error_report).
    pub async fn error_report(&self, format: TemplateFormat, locale: Option<&str>) -> Result<Template, ImportsError> {
        crate::imports()
            .await?
            .error_report(&self.session, format, self.actor.as_ref(), locale)
            .await
    }

    /// Commits the previewed session.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::commit`](crate::ImportsApi::commit).
    pub async fn commit(&self) -> Result<BatchHandle, ImportsError> {
        let batch = crate::imports()
            .await?
            .commit(&self.session, self.actor.as_ref())
            .await?;
        Ok(BatchHandle::new(batch, self.actor.clone()))
    }

    /// Cancels the session's running commit.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::cancel`](crate::ImportsApi::cancel).
    pub async fn cancel(self) -> Result<Self, ImportsError> {
        if let Some(batch) = self.batch().await? {
            batch.cancel().await?;
        }
        Ok(self)
    }

    /// Discards the uncommitted session and its file.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::discard`](crate::ImportsApi::discard).
    pub async fn discard(mut self) -> Result<Self, ImportsError> {
        self.session = crate::imports()
            .await?
            .discard(&self.session, self.actor.as_ref())
            .await?;
        Ok(self)
    }

    /// The session's commit batch, once committed.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn batch(&self) -> Result<Option<BatchHandle>, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        Ok(self.batch_model().await?.map(|batch| self.batch_handle(batch)))
    }

    async fn batch_model(&self) -> Result<Option<ImportBatch>, ImportsError> {
        Ok(ImportBatch::query()
            .filter(ImportBatch::session_id.eq(self.session.id))
            .first()
            .await?)
    }

    fn batch_handle(&self, batch: ImportBatch) -> BatchHandle {
        BatchHandle {
            batch,
            actor: self.actor.clone(),
            verdicts: Arc::clone(&self.verdicts),
        }
    }
}

/// One commit run: progress, summary, the records it wrote, cancel, resume and undo.
#[derive(Debug, Clone)]
pub struct BatchHandle {
    batch: ImportBatch,
    actor: Option<ModelRef>,
    verdicts: Arc<Verdicts>,
}

impl BatchHandle {
    pub(crate) fn new(batch: ImportBatch, actor: Option<ModelRef>) -> Self {
        Self {
            batch,
            actor,
            verdicts: Arc::default(),
        }
    }

    /// The same batch, acting as `actor`.
    #[must_use]
    pub fn by(self, actor: Option<ModelRef>) -> Self {
        Self::new(self.batch, actor)
    }

    /// The model, as last read.
    #[must_use]
    pub const fn model(&self) -> &ImportBatch {
        &self.batch
    }

    /// The id.
    #[must_use]
    pub const fn id(&self) -> crate::ImportId {
        self.batch.id
    }

    async fn view(&self) -> Result<ImportSession, ImportsError> {
        let session = state::fresh(self.batch.session_id).await?;
        let definition = crate::actions::registry().await?.find(&session.importer)?;
        self.verdicts
            .check(
                &definition,
                self.actor.as_ref(),
                &session.owner(),
                ImportOperation::View,
            )
            .await?;
        Ok(session)
    }

    async fn refresh(&mut self) -> Result<(), ImportsError> {
        self.batch = state::fresh_batch(self.batch.id).await?;
        Ok(())
    }

    /// The batch's session.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn session(&self) -> Result<SessionHandle, ImportsError> {
        let session = self.view().await?;
        Ok(SessionHandle {
            session,
            actor: self.actor.clone(),
            verdicts: Arc::clone(&self.verdicts),
        })
    }

    /// The status, read fresh.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn status(&mut self) -> Result<BatchStatus, ImportsError> {
        self.view().await?;
        self.refresh().await?;
        Ok(self.batch.status)
    }

    /// Pending or running.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn is_running(&mut self) -> Result<bool, ImportsError> {
        Ok(matches!(
            self.status().await?,
            BatchStatus::Pending | BatchStatus::Running
        ))
    }

    /// Completed, failed or cancelled: no chunk runs any more.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn is_finished(&mut self) -> Result<bool, ImportsError> {
        Ok(matches!(
            self.status().await?,
            BatchStatus::Completed | BatchStatus::Failed | BatchStatus::Cancelled
        ))
    }

    /// Undone.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn is_rolled_back(&mut self) -> Result<bool, ImportsError> {
        self.view().await?;
        self.refresh().await?;
        Ok(self.batch.rollback_status == Some(RollbackStatus::RolledBack))
    }

    /// The commit's (or the undo's) progress.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn progress(&mut self) -> Result<Progress, ImportsError> {
        self.view().await?;
        self.refresh().await?;
        let batch = &self.batch;
        if matches!(
            batch.rollback_status,
            Some(RollbackStatus::RollingBack | RollbackStatus::RolledBack)
        ) {
            let created = || {
                ImportedRecord::query()
                    .filter(ImportedRecord::batch_id.eq(batch.id))
                    .filter(ImportedRecord::action.eq(RecordAction::Created))
            };
            let total = i64::try_from(created().count().await?).unwrap_or(i64::MAX);
            let done = i64::try_from(
                created()
                    .filter(ImportedRecord::rolled_back_at.is_not_null())
                    .count()
                    .await?,
            )
            .unwrap_or(i64::MAX);
            return Ok(Progress {
                processed: done,
                total,
                percent: if total == 0 { 100 } else { done * 100 / total },
                phase: "rollback".to_owned(),
            });
        }
        let total = batch.total_chunks.max(0);
        Ok(Progress {
            processed: batch.chunks_completed,
            total,
            percent: if total == 0 {
                100
            } else {
                batch.chunks_completed * 100 / total
            },
            phase: "commit".to_owned(),
        })
    }

    /// What the commit did so far, with its run time.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn summary(&mut self) -> Result<ImportSummary, ImportsError> {
        self.view().await?;
        self.refresh().await?;
        let duration = self.batch.started_at.map(|started| {
            let end = self.batch.finished_at.unwrap_or_else(crate::support::clock::now);
            (end.as_second() - started.as_second()).abs()
        });
        Ok(ImportSummary::from_json(&self.batch.counts, duration))
    }

    /// The ledger rows: what this batch created, linked or updated, by row.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn records(&self, action: Option<RecordAction>) -> Result<Builder<ImportedRecord>, ImportsError> {
        self.view().await?;
        let query = ImportedRecord::query()
            .filter(ImportedRecord::batch_id.eq(self.batch.id))
            .order_by(ImportedRecord::row_number);
        Ok(match action {
            Some(action) => query.filter(ImportedRecord::action.eq(action)),
            None => query,
        })
    }

    /// Cancels the running commit.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::cancel`](crate::ImportsApi::cancel).
    pub async fn cancel(mut self) -> Result<Self, ImportsError> {
        self.batch = crate::imports().await?.cancel(&self.batch, self.actor.as_ref()).await?;
        Ok(self)
    }

    /// Resumes a failed or cancelled commit from its next chunk.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::resume`](crate::ImportsApi::resume).
    pub async fn resume(mut self) -> Result<Self, ImportsError> {
        self.batch = crate::imports().await?.resume(&self.batch, self.actor.as_ref()).await?;
        Ok(self)
    }

    /// Undoes the batch (within `undo.window`).
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::rollback`](crate::ImportsApi::rollback).
    pub async fn rollback(mut self) -> Result<Self, ImportsError> {
        self.batch = crate::imports()
            .await?
            .rollback(&self.batch, self.actor.as_ref())
            .await?;
        Ok(self)
    }

    /// Whether an undo can start now.
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn can_rollback(&mut self) -> Result<bool, ImportsError> {
        self.view().await?;
        self.refresh().await?;
        Ok(state::can_rollback(&self.batch))
    }

    /// The undo report once an undo finished (`None` while none ran or one still runs).
    ///
    /// # Errors
    ///
    /// A refused `View`.
    pub async fn rollback_report(&mut self) -> Result<Option<RollbackReport>, ImportsError> {
        self.view().await?;
        self.refresh().await?;
        if matches!(
            self.batch.rollback_status,
            Some(RollbackStatus::RolledBack | RollbackStatus::RollbackFailed)
        ) {
            return Ok(Some(ledger::rollback_report(&self.batch).await?));
        }
        Ok(None)
    }
}

/// One owner's saved mappings for one importer. Only this owner's option is ever touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedMappingsHandle {
    owner: ModelRef,
    actor: Option<ModelRef>,
    importer: String,
}

impl SavedMappingsHandle {
    async fn authorize(&self, operation: ImportOperation) -> Result<(), ImportsError> {
        let definition = crate::actions::registry().await?.find(&self.importer)?;
        state::check(&definition, self.actor.as_ref(), &self.owner, operation).await
    }

    /// Every saved mapping.
    ///
    /// # Errors
    ///
    /// A refused `View`, or a failing store.
    pub async fn all(&self) -> Result<Vec<SavedMapping>, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        saved_mappings::all(&self.owner, &self.importer).await
    }

    /// One by name.
    ///
    /// # Errors
    ///
    /// A refused `View`, or a failing store.
    pub async fn find(&self, name: &str) -> Result<Option<SavedMapping>, ImportsError> {
        self.authorize(ImportOperation::View).await?;
        saved_mappings::find(&self.owner, &self.importer, name).await
    }

    /// Saves a mapping from header text to field (`[("Inventárne č.", "asset_tag")]`); the
    /// header order given is the signature an identical file is recognised by.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::save_mapping`](crate::ImportsApi::save_mapping).
    pub async fn save<I, H, F>(&self, name: &str, columns: I) -> Result<SavedMapping, ImportsError>
    where
        I: IntoIterator<Item = (H, F)>,
        H: Into<String>,
        F: Into<String>,
    {
        let data = SaveMappingData::from_columns(self.owner.clone(), &self.importer, name, columns, self.actor.clone());
        crate::imports().await?.save_mapping(data).await
    }

    /// Deletes one; whether it existed.
    ///
    /// # Errors
    ///
    /// As [`ImportsApi::delete_mapping`](crate::ImportsApi::delete_mapping).
    pub async fn delete(&self, name: &str) -> Result<bool, ImportsError> {
        crate::imports()
            .await?
            .delete_mapping(&self.owner, &self.importer, name, self.actor.as_ref())
            .await
    }
}
