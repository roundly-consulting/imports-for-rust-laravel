//! Header matching: the header normaliser and the column-to-field suggester.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::ImportsConfig;
use crate::definition::Field;
use crate::enums::MappingSource;
use crate::support::{digests, locales};
use crate::values::strings;

#[allow(clippy::expect_used)] // a literal pattern
static REQUIRED_MARK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*(\*|\((required|povinne)\))\s*$").expect("a valid pattern"));

#[allow(clippy::expect_used)] // a literal pattern
static NON_ALPHANUMERIC: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").expect("a valid pattern"));

/// Header text → a comparable key: ASCII-folded, lower-cased, a trailing `*` / `(required)` /
/// `(povinné)` dropped, every other non-alphanumeric run one `_`. `Inventárne č. *` → `inventarne_c`.
#[must_use]
pub fn normalize_header(header: Option<&str>) -> String {
    let Some(header) = header else {
        return String::new();
    };
    let value = strings::ascii(header).to_ascii_lowercase();
    let value = REQUIRED_MARK.replace(crate::values::numbers::php_trim(&value), "");
    let value = NON_ALPHANUMERIC.replace_all(&value, "_");
    value.trim_matches('_').to_owned()
}

/// Every header, normalised.
pub(crate) fn normalize_all(headers: &[Option<String>]) -> Vec<String> {
    headers
        .iter()
        .map(|header| normalize_header(header.as_deref()))
        .collect()
}

/// A digest of the normalised header row: identical headers → the same signature.
pub(crate) fn signature(headers: &[Option<String>]) -> String {
    digests::hex(normalize_all(headers).join("\u{1f}").as_bytes())
}

/// Whether two non-blank headers normalise to the same key.
pub(crate) fn collide(headers: &[Option<String>]) -> bool {
    let normalized: Vec<String> = normalize_all(headers)
        .into_iter()
        .filter(|header| !header.is_empty())
        .collect();
    let mut unique = normalized.clone();
    unique.sort();
    unique.dedup();
    unique.len() != normalized.len()
}

/// One file column and the field the suggester picked for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestedColumn {
    /// The column's position.
    pub index: usize,
    /// The header as the file shows it.
    pub header: String,
    /// The field, `None` when no field matched.
    pub field: Option<String>,
    /// How sure the match is (0–1).
    pub confidence: f64,
    /// How the field was found.
    pub source: Option<MappingSource>,
}

impl SuggestedColumn {
    /// Whether the match is fuzzy (needs a look).
    #[must_use]
    pub fn is_fuzzy(&self) -> bool {
        self.source == Some(MappingSource::Fuzzy)
    }
}

/// The suggested mapping of a file's columns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MappingSuggestion {
    /// Every column, in file order.
    pub columns: Vec<SuggestedColumn>,
    /// Required fields no column maps to.
    pub unmapped_required: Vec<String>,
    /// The columns mapped to nothing.
    pub ignored_columns: Vec<usize>,
    /// The saved mapping it came from.
    pub saved_mapping: Option<String>,
}

impl MappingSuggestion {
    /// Complete = no required field missing and nothing matched fuzzily: safe to apply.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.unmapped_required.is_empty()
            && !self
                .columns
                .iter()
                .any(|column| column.field.is_some() && column.is_fuzzy())
    }

    /// The mapping it suggests: column index → field.
    #[must_use]
    pub fn to_mapping(&self) -> ColumnMapping {
        ColumnMapping(
            self.columns
                .iter()
                .filter_map(|column| column.field.clone().map(|field| (column.index, field)))
                .collect(),
        )
    }
}

/// A column mapping: column index → field, sorted by index.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ColumnMapping(pub Vec<(usize, String)>);

impl ColumnMapping {
    /// A mapping from pairs (sorted by index).
    pub fn new<I, S>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (usize, S)>,
        S: Into<String>,
    {
        let mut pairs: Vec<(usize, String)> = pairs.into_iter().map(|(index, field)| (index, field.into())).collect();
        pairs.sort_by_key(|(index, _)| *index);
        Self(pairs)
    }

    /// The field a column maps to.
    #[must_use]
    pub fn field(&self, index: usize) -> Option<&str> {
        self.0
            .iter()
            .find(|(column, _)| *column == index)
            .map(|(_, field)| field.as_str())
    }

    /// The column a field is mapped from.
    #[must_use]
    pub fn column(&self, field: &str) -> Option<usize> {
        self.0.iter().find(|(_, name)| name == field).map(|(index, _)| *index)
    }

    /// The mapping as a JSON object `{"0": "name"}` (as PHP stores it).
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for (index, field) in &self.0 {
            map.insert(index.to_string(), serde_json::Value::String(field.clone()));
        }
        serde_json::Value::Object(map)
    }

    /// A mapping from its stored JSON.
    #[must_use]
    pub fn from_json(value: &serde_json::Value) -> Self {
        let mut pairs = Vec::new();
        if let Some(map) = value.as_object() {
            for (index, field) in map {
                if let (Ok(index), Some(field)) = (index.parse::<usize>(), field.as_str()) {
                    pairs.push((index, field.to_owned()));
                }
            }
        } else if let Some(list) = value.as_array() {
            for (index, field) in list.iter().enumerate() {
                if let Some(field) = field.as_str() {
                    pairs.push((index, field.to_owned()));
                }
            }
        }
        Self::new(pairs)
    }
}

/// A saved mapping: normalised header → field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedMappingColumns {
    /// The mapping's name.
    pub name: String,
    /// Normalised header → field.
    pub columns: Vec<(String, String)>,
}

/// Suggests a field for every column: a saved mapping first (when the headers don't collide),
/// else by name, label, alias, then fuzzily; each field and column used once, best score first.
pub(crate) fn suggest(
    fields: &[Field],
    headers: &[Option<String>],
    display: &[String],
    locale: &str,
    saved: Option<&SavedMappingColumns>,
    config: &ImportsConfig,
) -> MappingSuggestion {
    if let Some(saved) = saved
        && !collide(headers)
    {
        let mut picked: Vec<(usize, String, f64, MappingSource)> = Vec::new();
        for (index, header) in normalize_all(headers).iter().enumerate() {
            let field = saved
                .columns
                .iter()
                .find(|(name, _)| name == header)
                .map(|(_, field)| field);
            if let Some(field) = field
                && fields.iter().any(|known| known.name == *field)
                && !picked.iter().any(|(_, name, _, _)| name == field)
            {
                picked.push((index, field.clone(), 1.0, MappingSource::Saved));
            }
        }
        return result(fields, display, &picked, Some(saved.name.clone()));
    }
    let normalized = normalize_all(headers);
    let fuzzy = config.fuzzy;
    let threshold = config.fuzzy_threshold().unwrap_or(0.85);
    let matching = locales::matching(locale, &config.header_locales());
    let mut candidates: Vec<(usize, String, f64, MappingSource)> = Vec::new();
    for (index, header) in normalized.iter().enumerate() {
        if header.is_empty() {
            continue;
        }
        for field in fields {
            let mut best: Option<(f64, MappingSource)> = None;
            if *header == field.name {
                best = Some((1.0, MappingSource::Name));
            }
            for candidate in &matching {
                if best.is_none() && *header == normalize_header(Some(&field.label_in(Some(candidate)))) {
                    best = Some((0.98, MappingSource::Label));
                }
                for alias in field.aliases_for(candidate) {
                    if best.is_none() && *header == normalize_header(Some(&alias)) {
                        best = Some((0.95, MappingSource::Alias));
                    }
                }
            }
            if best.is_none() && fuzzy {
                let mut score = 0.0_f64;
                let targets = std::iter::once(field.name.clone()).chain(
                    matching
                        .iter()
                        .map(|candidate| normalize_header(Some(&field.label_in(Some(candidate))))),
                );
                for target in targets {
                    let (_, percent) = strings::similar_text(header, &target);
                    score = score.max(percent / 100.0);
                }
                if score >= threshold {
                    best = Some((strings::php_round(score, 4), MappingSource::Fuzzy));
                }
            }
            if let Some((score, source)) = best {
                candidates.push((index, field.name.clone(), score, source));
            }
        }
    }
    // Best score first, then the leftmost column; a stable sort keeps field order on ties.
    candidates.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut picked: Vec<(usize, String, f64, MappingSource)> = Vec::new();
    for candidate in candidates {
        if picked
            .iter()
            .any(|(index, field, _, _)| *index == candidate.0 || *field == candidate.1)
        {
            continue;
        }
        picked.push(candidate);
    }
    result(fields, display, &picked, None)
}

fn result(
    fields: &[Field],
    display: &[String],
    picked: &[(usize, String, f64, MappingSource)],
    saved: Option<String>,
) -> MappingSuggestion {
    let mut columns = Vec::new();
    let mut ignored = Vec::new();
    for (index, header) in display.iter().enumerate() {
        if let Some((_, field, confidence, source)) = picked.iter().find(|(column, _, _, _)| *column == index) {
            columns.push(SuggestedColumn {
                index,
                header: header.clone(),
                field: Some(field.clone()),
                confidence: *confidence,
                source: Some(*source),
            });
        } else {
            columns.push(SuggestedColumn {
                index,
                header: header.clone(),
                field: None,
                confidence: 0.0,
                source: None,
            });
            ignored.push(index);
        }
    }
    let unmapped_required = fields
        .iter()
        .filter(|field| {
            field.required && !field.has_default() && !picked.iter().any(|(_, name, _, _)| *name == field.name)
        })
        .map(|field| field.name.clone())
        .collect();
    MappingSuggestion {
        columns,
        unmapped_required,
        ignored_columns: ignored,
        saved_mapping: saved,
    }
}
