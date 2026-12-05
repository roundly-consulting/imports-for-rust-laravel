use std::collections::BTreeMap;

use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::config::ImportsConfig;
use crate::enums::{ImportOperation, SessionStatus};
use crate::error::ImportsError;
use crate::jobs::ValidatePreviewJob;
use crate::models::ImportSession;
use crate::registry::Definition;
use crate::support::{clock, commits, locales, state};

/// Validates every row. Up to `preview.sync_threshold` data rows (500) this runs in the request;
/// larger files validate on the queue (status `validating`, poll `progress()`). Nothing is saved
/// to host tables either way.
#[derive(Debug, Clone, Copy, Default)]
pub struct PreviewImport;

impl PreviewImport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it. `queue`: `Some(true)` forces the queue, `Some(false)` the request, `None` decides
    /// by size.
    ///
    /// # Errors
    ///
    /// A refused authorization, an incomplete mapping, a session past its preview.
    pub async fn execute(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        queue: Option<bool>,
    ) -> Result<ImportSession, ImportsError> {
        let mut session = state::fresh(session.id).await?;
        let definition = super::registry().await?.find(&session.importer)?;
        state::check(&definition, actor, &session.owner(), ImportOperation::Upload).await?;
        if let Definition::Files(importer) = &definition {
            if !matches!(
                session.status,
                SessionStatus::Mapped | SessionStatus::Previewed | SessionStatus::PreviewFailed
            ) {
                return Err(ImportsError::wrong_status(session.status));
            }
            super::preview_files::PreviewFiles::new()
                .execute(&mut session, importer.as_ref())
                .await?;
            return state::fresh(session.id).await;
        }
        let unmapped = session.mapping.as_ref().is_none_or(|mapping| {
            mapping.as_object().is_none_or(serde_json::Map::is_empty) && mapping.as_array().is_none_or(Vec::is_empty)
        });
        if session.status == SessionStatus::NeedsMapping || unmapped {
            let mut errors = BTreeMap::new();
            errors.insert(
                "mapping".to_owned(),
                vec![locales::line(
                    "imports::exceptions.mapping.incomplete",
                    &[],
                    &session.locale,
                )],
            );
            return Err(ImportsError::InvalidMapping { errors });
        }
        if !matches!(
            session.status,
            SessionStatus::Mapped | SessionStatus::Validating | SessionStatus::Previewed | SessionStatus::PreviewFailed
        ) {
            return Err(ImportsError::wrong_status(session.status));
        }
        state::transition(&mut session, None, true, |mut session| async move {
            // last_progress_at starts the clock imports:sweep reads to release a lost validation.
            let now = clock::now();
            update!(session {
                status: SessionStatus::Validating,
                last_progress_at: Some(now),
                updated_at: Some(now),
            })
            .await?;
            Ok(((), session))
        })
        .await?;
        let version = session.preview_version;
        let config = ImportsConfig::current();
        let inline = queue == Some(false)
            || !config.queue_enabled
            || (queue.is_none() && session.data_rows <= config.sync_threshold.get());
        if inline {
            super::validate_rows::ValidateRows::new()
                .execute(session.id, version)
                .await?;
        } else {
            // The unique lock tells imports:sweep a queued validation from a lost one; it is held
            // until the job finishes, at most until the sweep would give up on it anyway.
            if ValidatePreviewJob::lock(session.id, version)?.acquire().await? {
                let mut pending = ValidatePreviewJob {
                    session_id: session.id,
                    version,
                }
                .dispatch();
                if let Some(connection) = commits::connection() {
                    pending = pending.on_connection(connection);
                }
                if let Some(queue) = commits::queue_name() {
                    pending = pending.on_queue(queue);
                }
                pending.await?;
            }
        }
        state::fresh(session.id).await
    }
}
