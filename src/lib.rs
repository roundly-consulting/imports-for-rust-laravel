//! Imports for Laravel Rust.

pub mod actions;
mod commands;
mod config;
mod contract;
mod csv;
pub mod data;
mod definition;
mod enums;
mod error;
pub mod events;
mod fake;
mod handles;
pub mod http;
mod jobs;
mod key_types;
mod manager;
mod mapping;
pub mod models;
mod pipeline;
mod provider;
mod reading;
mod registry;
mod rows;
mod scoping;
mod support;
mod templates;
#[cfg(feature = "testing")]
mod testing;
mod traits;
mod values;
mod xlsx;
mod xml;
mod zip;

pub use config::ImportsConfig;
pub use contract::ImportsApi;
pub use definition::{
    ChangeDetection, CustomCheck, Field, FieldChange, FieldValue, FileDuplicateCheck, FileDuplicates, FileImporter,
    FileKey, FileRules, ImportTarget, Importer, Label, Limits, NaturalKey, Normalizer, OwnerCondition, Ownership,
    Record, RecordWrite, Rule,
};
pub use enums::*;
pub use error::{FileRejection, ImportsError, SavedMappingProblem, StateProblem};
pub use fake::{ImportsFake, Operation, RecordedOperation};
pub use handles::{BatchHandle, ImporterHandle, Importers, OwnerImports, RowQuery, SavedMappingsHandle, SessionHandle};
pub use key_types::{HostKey, ImportId, ImportKey, RecordKey, host_key_type, primary_key_type, record_key_type};
pub use manager::ImportsManager;
pub use mapping::{ColumnMapping, MappingSuggestion, SuggestedColumn, normalize_header};
/// For your own `ImportSource`/owner resolvers and host references.
pub use package_toolkit_for_rust_laravel::async_trait;
pub use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey, RenderReference};
pub use provider::ImportsServiceProvider;
pub use reading::{Cell, NumberedRow, ReadOptions, Rows, SheetInfo, SheetSelector, SpreadsheetFile};
pub use registry::{Definition, Registry};
pub use rows::{ImportContext, ImportFile, ImportRow};
pub use scoping::{ExplicitOwnerScope, OwnerScope};
pub use templates::Template;
#[cfg(feature = "testing")]
pub use testing::{CsvOptions, SpreadsheetFactory, XlsxOptions};
pub use traits::HasImportSource;
pub use xlsx::{CellReference, CellValue, ColumnFormat, InputMessage, SerialDate, SheetLayout, XlsxWriter};

/// The translation namespace.
pub const NAMESPACE: &str = "imports";

/// The package's API, as registered in the container: the manager, or a fake in tests.
///
/// # Errors
///
/// [`NoApplication`](package_toolkit_for_rust_laravel::app::NoApplication) outside an
/// application, or when the provider isn't registered.
pub async fn imports() -> laravel::Result<laravel::container::Inject<dyn ImportsApi>> {
    package_toolkit_for_rust_laravel::app::resolve::<dyn ImportsApi>().await
}

#[cfg(test)]
mod goldens;
