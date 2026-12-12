//! The use cases, one per file. The manager reaches every public one; the `pub(crate)` ones are
//! the building blocks of the queued work.

use std::sync::Arc;

use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::definition::Importer;
use crate::error::ImportsError;
use crate::models::ImportSession;
use crate::registry::{Definition, Registry};
use crate::rows::ImportContext;
use crate::scoping::OwnerScope;

mod apply_mapping;
mod build_error_report;
mod build_template;
mod cancel_import;
mod choose_mode;
pub(crate) mod classify_rows;
mod commit_import;
mod configure_source;
mod delete_saved_mapping;
mod discard_import;
pub(crate) mod fail_import;
pub(crate) mod finish_import;
pub(crate) mod finish_rollback;
pub(crate) mod preview_files;
mod preview_import;
pub(crate) mod process_chunk;
mod prune_imports;
mod resume_import;
pub(crate) mod rollback_chunk;
mod rollback_import;
mod save_mapping;
mod suggest_mapping;
mod sweep_imports;
mod upload_files;
mod upload_import;
pub(crate) mod validate_rows;

pub use apply_mapping::ApplyMapping;
pub use build_error_report::BuildErrorReport;
pub use build_template::BuildTemplate;
pub use cancel_import::CancelImport;
pub use choose_mode::ChooseMode;
pub use commit_import::CommitImport;
pub use configure_source::ConfigureSource;
pub use delete_saved_mapping::DeleteSavedMapping;
pub use discard_import::DiscardImport;
pub use preview_import::PreviewImport;
pub use prune_imports::PruneImports;
pub use resume_import::ResumeImport;
pub use rollback_import::RollbackImport;
pub use save_mapping::SaveMapping;
pub use suggest_mapping::SuggestMapping;
pub use sweep_imports::SweepImports;
pub use upload_files::UploadFiles;
pub use upload_import::UploadImport;

/// The registered importers.
pub(crate) async fn registry() -> Result<Arc<Registry>, ImportsError> {
    Ok(package_toolkit_for_rust_laravel::app::resolve::<Registry>()
        .await?
        .into())
}

/// The owner scope.
pub(crate) async fn owner_scope() -> Result<Arc<dyn OwnerScope>, ImportsError> {
    Ok(package_toolkit_for_rust_laravel::app::resolve::<dyn OwnerScope>()
        .await?
        .into())
}

/// What an importer callback knows about the session.
pub(crate) fn context(
    session: &ImportSession,
    definition: &Definition,
    actor: Option<&ModelRef>,
    batch_id: Option<crate::ImportId>,
    scope: Arc<dyn OwnerScope>,
) -> ImportContext {
    ImportContext {
        owner: session.owner(),
        actor: actor.cloned(),
        importer: session.importer.clone(),
        session_id: session.id,
        batch_id,
        mode: session.mode,
        locale: session.locale.clone(),
        timezone: session.timezone.clone(),
        ownership: definition.ownership(),
        scope,
    }
}

/// The saved mapping for these headers, when saving is on and the headers don't collide.
pub(crate) async fn saved_for(
    owner: &ModelRef,
    importer: &dyn Importer,
    headers: &[Option<String>],
) -> Result<Option<crate::mapping::SavedMappingColumns>, ImportsError> {
    if !crate::config::ImportsConfig::current().mappings_enabled || crate::mapping::collide(headers) {
        return Ok(None);
    }
    let saved =
        crate::support::saved_mappings::by_signature(owner, &importer.key(), &crate::mapping::signature(headers))
            .await?;
    Ok(saved.map(|saved| crate::mapping::SavedMappingColumns {
        name: saved.name,
        columns: saved.columns,
    }))
}

/// `spawn_blocking` that keeps the caller's application context (settings, locale, temp folder)
/// inside the closure; a bare `tokio::task::spawn_blocking` would read the defaults there.
pub(crate) fn spawn_blocking<T, F>(work: F) -> tokio::task::JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    if laravel::context::Context::current().is_some() {
        laravel::task::spawn_blocking(work)
    } else {
        tokio::task::spawn_blocking(work)
    }
}

/// Runs blocking file work off the async runtime, in the caller's context.
pub(crate) async fn blocking<T, F>(work: F) -> Result<T, ImportsError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ImportsError> + Send + 'static,
{
    spawn_blocking(work)
        .await
        .map_err(|error| ImportsError::Io(std::io::Error::other(error.to_string())))?
}

/// Runs `work` inside the owner's ambient context and returns its value.
pub(crate) async fn in_owner<T, F>(scope: &Arc<dyn OwnerScope>, owner: &ModelRef, work: F) -> Result<T, ImportsError>
where
    T: Send,
    F: Future<Output = Result<T, ImportsError>> + Send,
{
    let mut slot: Option<T> = None;
    let target = &mut slot;
    scope
        .run(
            owner,
            Box::pin(async move {
                *target = Some(work.await?);
                Ok(())
            }),
        )
        .await?;
    slot.ok_or_else(|| ImportsError::InvalidConfiguration("The owner scope did not run the work.".to_owned()))
}
