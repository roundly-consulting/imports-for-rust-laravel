use crate::config::ImportsConfig;
use crate::data::{SaveMappingData, SavedMapping};
use crate::enums::ImportOperation;
use crate::error::{ImportsError, SavedMappingProblem};
use crate::events::MappingSaved;
use crate::registry::Definition;
use crate::support::{saved_mappings, state};

/// Saves a mapping under a name for its owner, by normalised header, so the next file with the
/// same headers (in any order) maps itself: switched on, a row importer, `authorize(Upload)`, a
/// 1–60 character name, every field known and mapped once, then stored and `MappingSaved`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SaveMapping;

impl SaveMapping {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// [`ImportsError::InvalidSavedMapping`], [`ImportsError::TooManySavedMappings`],
    /// [`ImportsError::SavedMappingsTooLarge`], a refused authorization.
    pub async fn execute(&self, data: SaveMappingData) -> Result<SavedMapping, ImportsError> {
        if !ImportsConfig::current().mappings_enabled {
            return Err(ImportsError::InvalidSavedMapping(SavedMappingProblem::Disabled));
        }
        let importer = super::registry().await?.rows(&data.importer)?;
        state::check(
            &Definition::Rows(importer.clone()),
            data.actor.as_ref(),
            &data.owner,
            ImportOperation::Upload,
        )
        .await?;
        let name = data.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 60 {
            return Err(ImportsError::InvalidSavedMapping(SavedMappingProblem::InvalidName));
        }
        if data.columns.is_empty() {
            return Err(ImportsError::InvalidSavedMapping(SavedMappingProblem::Empty));
        }
        let fields = importer.fields();
        let mut seen: Vec<&str> = Vec::new();
        for (_, field) in &data.columns {
            if !fields.iter().any(|known| known.name == *field) {
                return Err(ImportsError::InvalidSavedMapping(SavedMappingProblem::UnknownField(
                    field.clone(),
                )));
            }
            if seen.contains(&field.as_str()) {
                return Err(ImportsError::InvalidSavedMapping(SavedMappingProblem::FieldTwice(
                    field.clone(),
                )));
            }
            seen.push(field);
        }
        let mapping = SavedMapping {
            name: name.clone(),
            importer: importer.key(),
            columns: data.columns.clone(),
            signature: data.signature.clone(),
            delimiter: data.delimiter.clone(),
            sheet: data.sheet.clone(),
            header_row: data.header_row,
            updated_at: None,
        };
        saved_mappings::save(&data.owner, &mapping).await?;
        let saved = saved_mappings::find(&data.owner, &importer.key(), &name)
            .await?
            .unwrap_or(mapping);
        MappingSaved {
            owner: data.owner.clone(),
            actor: data.actor.clone(),
            importer: importer.key(),
            mapping: saved.clone(),
            session_id: data.session_id,
        }
        .dispatch()
        .await?;
        Ok(saved)
    }
}
