use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::enums::{DuplicateMode, ImportOperation, SessionStatus};
use crate::error::ImportsError;
use crate::models::ImportSession;
use crate::registry::Definition;
use crate::support::{clock, state};

/// Picks what happens to rows that match an existing record: skip, update or create new. On a
/// previewed session the rows are re-planned from their stored matches (no re-read); the preview
/// version moves, so a commit against the old plan is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChooseMode;

impl ChooseMode {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization, a mode the importer doesn't offer, a session past its preview.
    pub async fn execute(
        &self,
        session: &ImportSession,
        mode: DuplicateMode,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError> {
        let mut session = state::fresh(session.id).await?;
        let importer = super::registry().await?.rows(&session.importer)?;
        state::check(
            &Definition::Rows(importer.clone()),
            actor,
            &session.owner(),
            ImportOperation::Upload,
        )
        .await?;
        state::assert_before_commit(&session)?;
        if session.status == SessionStatus::Validating {
            return Err(ImportsError::wrong_status(session.status));
        }
        if !importer.modes().contains(&mode) {
            return Err(ImportsError::ModeNotSupported {
                mode: mode.as_str().to_owned(),
                importer: importer.key(),
            });
        }
        if session.status == SessionStatus::Previewed {
            let version = session.preview_version;
            state::transition(&mut session, Some(version), false, |mut session| async move {
                // The re-plan writes row results: under the session lock, on the version read.
                let counts = super::classify_rows::ClassifyRows::new()
                    .execute(&session, mode)
                    .await?;
                update!(session {
                    mode: mode,
                    counts: counts.to_json(),
                    preview_version: version + 1,
                    updated_at: Some(clock::now()),
                })
                .await?;
                Ok(((), session))
            })
            .await?;
            return Ok(session);
        }
        state::transition(&mut session, None, false, |mut session| async move {
            update!(session {
                mode: mode,
                updated_at: Some(clock::now())
            })
            .await?;
            Ok(((), session))
        })
        .await?;
        Ok(session)
    }
}
