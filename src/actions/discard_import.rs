use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::enums::{ImportOperation, SessionStatus};
use crate::error::ImportsError;
use crate::events::ImportDiscarded;
use crate::models::{ImportRowResult, ImportSession};
use crate::support::{clock, files, state};

/// Throws an uncommitted session away: its file, working copy and row results are deleted; the
/// session row stays (trashed) as history.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiscardImport;

impl DiscardImport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization or a session past its preview.
    pub async fn execute(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError> {
        let mut session = state::fresh(session.id).await?;
        let definition = super::registry().await?.find(&session.importer)?;
        state::check(&definition, actor, &session.owner(), ImportOperation::Upload).await?;
        state::assert_before_commit(&session)?;
        // The files go only once the discard is written: a discard refused because a commit took
        // the session meanwhile leaves the commit its files.
        let (disk, path, working) = (
            session.file_disk.clone(),
            session.file_path.clone(),
            session.working_copy_path.clone(),
        );
        state::transition(&mut session, None, false, |mut session| async move {
            ImportRowResult::query()
                .filter(ImportRowResult::session_id.eq(session.id))
                .delete()
                .await?;
            let now = clock::now();
            update!(session {
                status: SessionStatus::Discarded,
                preview_version: session.preview_version + 1,
                working_copy_path: None::<String>,
                file_pruned_at: Some(now),
                deleted_at: Some(now),
                updated_at: Some(now),
            })
            .await?;
            Ok(((), session))
        })
        .await?;
        files::delete_paths(&disk, &path, working.as_deref()).await?;
        ImportDiscarded {
            audit: state::audit(&session, None, actor),
        }
        .dispatch()
        .await?;
        Ok(session)
    }
}
