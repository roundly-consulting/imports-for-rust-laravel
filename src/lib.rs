//! Imports for Laravel Rust.

mod config;
mod csv;
mod definition;
mod enums;
mod error;
mod mapping;
mod pipeline;
mod reading;
mod rows;
mod scoping;
mod support;
mod values;
mod xlsx;
mod xml;
mod zip;

pub use config::ImportsConfig;
pub use definition::{
    ChangeDetection, Field, FieldChange, FieldValue, FileDuplicateCheck, FileDuplicates, FileImporter, FileKey,
    FileRules, ImportTarget, Importer, Label, Limits, NaturalKey, Normalizer, OwnerCondition, Ownership, Record,
    RecordWrite, Rule,
};
pub use enums::*;
pub use error::{FileRejection, ImportsError, SavedMappingProblem, StateProblem};
pub use mapping::{ColumnMapping, MappingSuggestion, SuggestedColumn, normalize_header};
pub use reading::{Cell, ReadOptions, Rows, SheetInfo, SheetSelector, SpreadsheetFile};
pub use rows::{ImportContext, ImportFile, ImportRow};
pub use scoping::{ExplicitOwnerScope, OwnerScope};
pub use xlsx::{CellReference, CellValue, ColumnFormat, InputMessage, SerialDate, SheetLayout, XlsxWriter};

/// The translation namespace.
pub const NAMESPACE: &str = "imports";

#[cfg(test)]
mod goldens;
