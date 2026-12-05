//! The package's API: what [`imports()`](crate::imports) resolves.

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::SourceSettings;
use crate::data::{MappingInput, PruneReport, SaveMappingData, SavedMapping, SweepReport, UploadData, UploadFilesData};
use crate::enums::{DuplicateMode, TemplateFormat};
use crate::error::ImportsError;
use crate::handles::{BatchHandle, ImporterHandle, Importers, OwnerImports, SessionHandle};
use crate::mapping::MappingSuggestion;
use crate::models::{ImportBatch, ImportSession};
use crate::reading::{ReadOptions, SpreadsheetFile};
use crate::templates::Template;
use crate::xlsx::XlsxWriter;

/// Spreadsheet and file imports: upload, map, preview, commit in chunks and undo, each step a
/// method here. Hosts usually start from a handle: `imports().await?.for_owner(team).by(user)`.
#[async_trait]
pub trait ImportsApi: Send + Sync {
    /// Uploads a CSV or XLSX file for a row importer.
    async fn upload(&self, data: UploadData) -> Result<ImportSession, ImportsError>;

    /// Uploads files and ZIP archives for a file importer.
    async fn upload_files(&self, data: UploadFilesData) -> Result<ImportSession, ImportsError>;

    /// Changes the sheet, delimiter or header row and re-reads the headers.
    async fn configure_source(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        settings: SourceSettings,
    ) -> Result<ImportSession, ImportsError>;

    /// Suggests a mapping for the session's headers.
    async fn suggest_mapping(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
    ) -> Result<MappingSuggestion, ImportsError>;

    /// Maps columns to fields.
    async fn map(
        &self,
        session: &ImportSession,
        mapping: MappingInput,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError>;

    /// Saves a mapping under a name.
    async fn save_mapping(&self, data: SaveMappingData) -> Result<SavedMapping, ImportsError>;

    /// Deletes a saved mapping; whether one was deleted.
    async fn delete_mapping(
        &self,
        owner: &ModelRef,
        importer: &str,
        name: &str,
        actor: Option<&ModelRef>,
    ) -> Result<bool, ImportsError>;

    /// Chooses what happens to rows matching an existing record.
    async fn choose_mode(
        &self,
        session: &ImportSession,
        mode: DuplicateMode,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError>;

    /// Validates every row (in the request or on the queue).
    async fn preview(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        queue: Option<bool>,
    ) -> Result<ImportSession, ImportsError>;

    /// The failing rows as a file to fix and re-upload.
    async fn error_report(
        &self,
        session: &ImportSession,
        format: TemplateFormat,
        actor: Option<&ModelRef>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError>;

    /// Commits a previewed session.
    async fn commit(&self, session: &ImportSession, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError>;

    /// Cancels a running commit.
    async fn cancel(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError>;

    /// Resumes a failed or cancelled commit.
    async fn resume(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError>;

    /// Undoes a batch within its window.
    async fn rollback(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError>;

    /// Discards an uncommitted session and its file.
    async fn discard(&self, session: &ImportSession, actor: Option<&ModelRef>) -> Result<ImportSession, ImportsError>;

    /// An importer's template (`None` format: `templates.default_format`).
    async fn template(
        &self,
        importer: &str,
        format: Option<TemplateFormat>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError>;

    /// The daily retention pass.
    async fn prune(&self) -> Result<PruneReport, ImportsError>;

    /// The housekeeping pass.
    async fn sweep(&self) -> Result<SweepReport, ImportsError>;

    /// The app's importers: list, find, describe, filter by who may view them.
    fn importers(&self) -> Importers {
        Importers
    }

    /// One importer: its descriptor, template and modes.
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`].
    async fn importer(&self, key: &str) -> Result<ImporterHandle, ImportsError> {
        crate::actions::registry().await?.find(key)?;
        Ok(ImporterHandle::new(key))
    }

    /// Everything one owner imports: the scoped, safe entry point for HTTP code.
    fn for_owner(&self, owner: ModelRef) -> OwnerImports {
        OwnerImports::new(owner)
    }

    /// A session by id: the trusted path, with no owner check. In HTTP code use
    /// `for_owner(owner).session(id)`.
    ///
    /// # Errors
    ///
    /// [`ImportsError::SessionNotFound`].
    async fn session(&self, id: &str) -> Result<SessionHandle, ImportsError> {
        let session = match crate::support::keys::accepts(id) {
            Some(id) => ImportSession::query().find(id).await?,
            None => None,
        };
        Ok(SessionHandle::new(session.ok_or(ImportsError::SessionNotFound)?, None))
    }

    /// A batch by id: the trusted path, with no owner check.
    ///
    /// # Errors
    ///
    /// [`ImportsError::BatchNotFound`].
    async fn batch(&self, id: &str) -> Result<BatchHandle, ImportsError> {
        let batch = match crate::support::keys::accepts(id) {
            Some(id) => ImportBatch::query().find(id).await?,
            None => None,
        };
        Ok(BatchHandle::new(batch.ok_or(ImportsError::BatchNotFound)?, None))
    }

    /// Opens any CSV or XLSX file as a stream of rows: the pipeline's own reader, no session
    /// involved. A blocking API: run it on a blocking thread for large files.
    ///
    /// # Errors
    ///
    /// The file's rejection.
    fn read(&self, path: &std::path::Path, options: ReadOptions) -> Result<SpreadsheetFile, ImportsError> {
        SpreadsheetFile::open(path, options)
    }

    /// A streaming XLSX writer with a temporary work directory `close()` removes. Strings are
    /// always written as text, never formulas.
    ///
    /// # Errors
    ///
    /// When the work directory can't be created.
    fn xlsx(&self, path: &std::path::Path, shared_strings: bool, date1904: bool) -> Result<XlsxWriter, ImportsError> {
        Ok(XlsxWriter::temporary(path)?
            .shared_strings(shared_strings)
            .date1904(date1904))
    }
}
