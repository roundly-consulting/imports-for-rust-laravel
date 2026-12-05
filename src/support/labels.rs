//! A preview row's human label, from its cells as uploaded (PHP `RowLabels`): the importer's
//! `label_field()`, else its natural key (the candidate the row matched by first; parts joined with
//! " · "), else none. A blank mapped cell falls back to the field's default. At most 255 characters.

use crate::definition::{Field, Importer};
use crate::pipeline::keys::{self, KeyPart};
use crate::reading::Cell;
use crate::support::locales;

pub(crate) const MAX_LENGTH: usize = 255;

pub(crate) struct RowLabels {
    columns: Vec<(String, usize)>,
    fields: Vec<Field>,
    label_field: Option<String>,
    candidates: Vec<Vec<KeyPart>>,
}

impl RowLabels {
    pub(crate) fn new(importer: &dyn Importer, mapping: &[(usize, String)]) -> Self {
        let mut candidates = importer
            .natural_key()
            .map_or_default(|key| keys::candidates(importer, &key.candidates));
        // The file-only key labels a row too; its candidates come after the natural key's, so a
        // stored match_candidate still names the same one.
        candidates.extend(
            importer
                .unique_in_file()
                .map_or_default(|key| keys::candidates(importer, &key.candidates)),
        );
        Self {
            columns: mapping.iter().map(|(index, field)| (field.clone(), *index)).collect(),
            fields: importer.fields(),
            label_field: importer.label_field(),
            candidates,
        }
    }

    /// "Row N" in `locale`.
    pub(crate) fn fallback(row: u64, locale: &str) -> String {
        locales::line("imports::preview.row_label", &[("number", &row.to_string())], locale)
    }

    pub(crate) fn of(&self, cells: &[Option<Cell>], candidate: Option<usize>) -> Option<String> {
        if let Some(field) = &self.label_field
            && let Some(text) = self.text(field, cells)
        {
            return Some(cap(&text));
        }
        let mut order: Vec<&Vec<KeyPart>> = Vec::new();
        if let Some(first) = candidate.and_then(|candidate| self.candidates.get(candidate)) {
            order.push(first);
        }
        for (index, parts) in self.candidates.iter().enumerate() {
            if Some(index) != candidate {
                order.push(parts);
            }
        }
        'candidates: for parts in order {
            let mut texts = Vec::new();
            for part in parts {
                let Some(text) = self.text(&part.field, cells) else {
                    continue 'candidates;
                };
                texts.push(text);
            }
            return Some(cap(&texts.join(" · ")));
        }
        None
    }

    fn text(&self, field: &str, cells: &[Option<Cell>]) -> Option<String> {
        // The last mapping of a field wins, like PHP's array_flip.
        if let Some((_, index)) = self.columns.iter().rev().find(|(name, _)| name == field) {
            let text = cells.get(*index).and_then(Option::as_ref).map_or_default(Cell::display);
            let text = crate::values::numbers::php_trim(&text);
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
        let declared = self.fields.iter().find(|declared| declared.name == field)?;
        let default = declared.default.as_ref()?;
        keys::of_value(default.as_ref(), false)
    }
}

fn cap(text: &str) -> String {
    text.chars().take(MAX_LENGTH).collect()
}
