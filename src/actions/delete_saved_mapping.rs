use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::enums::ImportOperation;
use crate::error::ImportsError;
use crate::events::MappingDeleted;
use crate::registry::Definition;
use crate::support::{saved_mappings, state};

/// Deletes one saved mapping of an owner.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeleteSavedMapping;

impl DeleteSavedMapping {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it; whether a mapping was deleted.
    ///
    /// # Errors
    ///
    /// A refused authorization, or a failing store.
    pub async fn execute(
        &self,
        owner: &ModelRef,
        importer: &str,
        name: &str,
        actor: Option<&ModelRef>,
    ) -> Result<bool, ImportsError> {
        let definition = Definition::Rows(super::registry().await?.rows(importer)?);
        state::check(&definition, actor, owner, ImportOperation::Upload).await?;
        let deleted = saved_mappings::delete(owner, importer, name).await?;
        if deleted {
            MappingDeleted {
                owner: owner.clone(),
                actor: actor.cloned(),
                importer: importer.to_owned(),
                name: name.to_owned(),
            }
            .dispatch()
            .await?;
        }
        Ok(deleted)
    }
}
