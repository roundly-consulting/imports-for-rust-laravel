use std::collections::BTreeMap;

use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::data::{MappingInput, MappingKey};
use crate::definition::{FieldValue, Importer};
use crate::enums::{ImportOperation, MappingSource, SessionStatus};
use crate::error::ImportsError;
use crate::events::ImportMapped;
use crate::mapping::ColumnMapping;
use crate::models::ImportSession;
use crate::registry::Definition;
use crate::support::{clock, locales, state};

/// A requested pair: the column as given, its number, the field.
type MappingEntry = (String, Option<i64>, Option<String>);

/// Maps columns to fields, by header text (or display header) or by 0-based column number (needed
/// for a duplicated header). A key that reads as a canonical integer is a column number, as PHP's
/// array keys are; one that is a header *and* the number of another column is refused rather than
/// guessed. An unknown field or column, a field mapped twice or a required field left unmapped is
/// refused with keyed errors. Any preview is dropped.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApplyMapping;

impl ApplyMapping {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// [`ImportsError::InvalidMapping`], a refused authorization, a session past its preview.
    pub async fn execute(
        &self,
        session: &ImportSession,
        mapping: MappingInput,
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
        let resolved = resolve(&session, importer.as_ref(), mapping)?;
        state::transition(&mut session, None, true, |mut session| async move {
            update!(session {
                mapping: Some(resolved.to_json()),
                mapping_source: Some(MappingSource::Manual),
                status: SessionStatus::Mapped,
                updated_at: Some(clock::now()),
            })
            .await?;
            Ok(((), session))
        })
        .await?;
        ImportMapped {
            audit: state::audit(&session, None, actor),
        }
        .dispatch()
        .await?;
        Ok(session)
    }
}

/// A key as PHP's array key: a canonical integer string is an int.
fn php_key(key: &MappingKey) -> (String, Option<i64>) {
    match key {
        MappingKey::Index(index) => (index.to_string(), i64::try_from(*index).ok()),
        MappingKey::Header(text) => match crate::definition::field::php_key(text) {
            FieldValue::Int(int) => (text.clone(), Some(int)),
            _ => (text.clone(), None),
        },
    }
}

// One flow, step for step the PHP twin's; split up, it reads worse.
#[allow(clippy::too_many_lines)]
fn resolve(
    session: &ImportSession,
    importer: &dyn Importer,
    mapping: MappingInput,
) -> Result<ColumnMapping, ImportsError> {
    let headers = session.header_cells();
    let display = state::display_headers(session, None);
    let count = headers.len();
    let line = |code: &str, placeholder: &str, value: &str| {
        locales::line(
            &format!("imports::exceptions.mapping.{code}"),
            &[(placeholder, value)],
            &session.locale,
        )
    };
    let (by_index, input): (bool, Vec<MappingEntry>) = match mapping {
        MappingInput::Columns(columns) => (
            true,
            columns
                .0
                .into_iter()
                .map(|(index, field)| (index.to_string(), i64::try_from(index).ok(), Some(field)))
                .collect(),
        ),
        MappingInput::Headers(pairs) => (
            false,
            pairs
                .into_iter()
                .map(|(key, field)| {
                    let (text, int) = php_key(&key);
                    (text, int, field)
                })
                .collect(),
        ),
    };
    let fields = importer.fields();
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut resolved: Vec<(usize, String)> = Vec::new();
    for (column, int, field) in input {
        let Some(field) = field.filter(|field| !field.is_empty()) else {
            continue;
        };
        let matches: Vec<usize> = if by_index {
            Vec::new()
        } else {
            (0..count)
                .filter(|index| headers[*index].as_deref() == Some(column.as_str()) || display[*index] == column)
                .collect()
        };
        let key = format!("columns.{column}");
        if matches.len() > 1 {
            errors
                .entry(key)
                .or_default()
                .push(line("ambiguous", "column", &column));
            continue;
        }
        if let (Some(int), Some(first)) = (int, matches.first())
            && i64::try_from(*first).ok() != Some(int)
            && int >= 0
            && int < i64::try_from(count).unwrap_or(i64::MAX)
        {
            errors
                .entry(key)
                .or_default()
                .push(line("header_or_index", "column", &column));
            continue;
        }
        let index = matches.first().map(|index| i64::try_from(*index).unwrap_or(-1)).or(int);
        let Some(index) = index
            .filter(|index| *index >= 0 && *index < i64::try_from(count).unwrap_or(i64::MAX))
            .and_then(|index| usize::try_from(index).ok())
        else {
            errors
                .entry(key)
                .or_default()
                .push(line("unknown_column", "column", &column));
            continue;
        };
        if !fields.iter().any(|known| known.name == field) {
            errors
                .entry(format!("fields.{field}"))
                .or_default()
                .push(line("unknown_field", "field", &field));
            continue;
        }
        if resolved.iter().any(|(_, known)| *known == field) {
            errors
                .entry(format!("fields.{field}"))
                .or_default()
                .push(line("mapped_twice", "field", &field));
            continue;
        }
        resolved.retain(|(known, _)| *known != index);
        resolved.push((index, field));
    }
    for field in &fields {
        if field.required && field.default.is_none() && !resolved.iter().any(|(_, name)| *name == field.name) {
            errors.entry(format!("fields.{}", field.name)).or_default().push(line(
                "required_unmapped",
                "field",
                &field.label_in(Some(&session.locale)),
            ));
        }
    }
    if !errors.is_empty() {
        return Err(ImportsError::InvalidMapping { errors });
    }
    resolved.sort_by_key(|(index, _)| *index);
    Ok(ColumnMapping(resolved))
}
