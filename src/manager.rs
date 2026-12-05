//! The real API: every method runs one action.

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::{
    ApplyMapping, BuildErrorReport, BuildTemplate, CancelImport, ChooseMode, CommitImport, ConfigureSource,
    DeleteSavedMapping, DiscardImport, PreviewImport, PruneImports, ResumeImport, RollbackImport, SaveMapping,
    SuggestMapping, SweepImports, UploadFiles, UploadImport,
};
use crate::config::ImportsConfig;
use crate::contract::ImportsApi;
use crate::data::{
    MappingInput, PruneReport, SaveMappingData, SavedMapping, SourceSettings, SweepReport, UploadData, UploadFilesData,
};
use crate::enums::{DuplicateMode, TemplateFormat};
use crate::error::ImportsError;
use crate::mapping::MappingSuggestion;
use crate::models::{ImportBatch, ImportSession};
use crate::templates::Template;

/// The API the provider registers: each method runs its action.
#[derive(Debug, Clone, Copy, Default)]
pub struct ImportsManager;

#[async_trait]
impl ImportsApi for ImportsManager {
    async fn upload(&self, data: UploadData) -> Result<ImportSession, ImportsError> {
        UploadImport::new().execute(data).await
    }

    async fn upload_files(&self, data: UploadFilesData) -> Result<ImportSession, ImportsError> {
        UploadFiles::new().execute(data).await
    }

    async fn configure_source(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        settings: SourceSettings,
    ) -> Result<ImportSession, ImportsError> {
        ConfigureSource::new().execute(session, actor, settings).await
    }

    async fn suggest_mapping(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
    ) -> Result<MappingSuggestion, ImportsError> {
        SuggestMapping::new().execute(session, actor).await
    }

    async fn map(
        &self,
        session: &ImportSession,
        mapping: MappingInput,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError> {
        ApplyMapping::new().execute(session, mapping, actor).await
    }

    async fn save_mapping(&self, data: SaveMappingData) -> Result<SavedMapping, ImportsError> {
        SaveMapping::new().execute(data).await
    }

    async fn delete_mapping(
        &self,
        owner: &ModelRef,
        importer: &str,
        name: &str,
        actor: Option<&ModelRef>,
    ) -> Result<bool, ImportsError> {
        DeleteSavedMapping::new().execute(owner, importer, name, actor).await
    }

    async fn choose_mode(
        &self,
        session: &ImportSession,
        mode: DuplicateMode,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError> {
        ChooseMode::new().execute(session, mode, actor).await
    }

    async fn preview(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        queue: Option<bool>,
    ) -> Result<ImportSession, ImportsError> {
        PreviewImport::new().execute(session, actor, queue).await
    }

    async fn error_report(
        &self,
        session: &ImportSession,
        format: TemplateFormat,
        actor: Option<&ModelRef>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError> {
        BuildErrorReport::new().execute(session, format, actor, locale).await
    }

    async fn commit(&self, session: &ImportSession, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        CommitImport::new().execute(session, actor).await
    }

    async fn cancel(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        CancelImport::new().execute(batch, actor).await
    }

    async fn resume(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        ResumeImport::new().execute(batch, actor).await
    }

    async fn rollback(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        RollbackImport::new().execute(batch, actor).await
    }

    async fn discard(&self, session: &ImportSession, actor: Option<&ModelRef>) -> Result<ImportSession, ImportsError> {
        DiscardImport::new().execute(session, actor).await
    }

    async fn template(
        &self,
        importer: &str,
        format: Option<TemplateFormat>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError> {
        let format = match format {
            Some(format) => format,
            None => ImportsConfig::current().template_default_format()?,
        };
        BuildTemplate::new().execute(importer, format, locale).await
    }

    async fn prune(&self) -> Result<PruneReport, ImportsError> {
        PruneImports::new().execute().await
    }

    async fn sweep(&self) -> Result<SweepReport, ImportsError> {
        SweepImports::new().execute().await
    }
}
