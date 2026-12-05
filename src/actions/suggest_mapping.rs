use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::config::ImportsConfig;
use crate::enums::ImportOperation;
use crate::error::ImportsError;
use crate::mapping::MappingSuggestion;
use crate::models::ImportSession;
use crate::registry::Definition;
use crate::support::state;

/// Suggests a mapping for a session's header row: a saved mapping of this owner for the same
/// headers first, then names, labels (every header locale), aliases and fuzzy matches.
#[derive(Debug, Clone, Copy, Default)]
pub struct SuggestMapping;

impl SuggestMapping {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization, or a failing database.
    pub async fn execute(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
    ) -> Result<MappingSuggestion, ImportsError> {
        let importer = super::registry().await?.rows(&session.importer)?;
        let owner = session.owner();
        state::check(
            &Definition::Rows(importer.clone()),
            actor,
            &owner,
            ImportOperation::View,
        )
        .await?;
        let headers = session.header_cells();
        let saved = super::saved_for(&owner, importer.as_ref(), &headers).await?;
        Ok(crate::mapping::suggest(
            &importer.fields(),
            &headers,
            &state::display_headers(session, None),
            &session.locale,
            saved.as_ref(),
            &ImportsConfig::current(),
        ))
    }
}
