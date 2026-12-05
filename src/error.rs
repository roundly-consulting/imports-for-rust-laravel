//! The crate's one error type, with the PHP twin's exception messages (translated where PHP
//! translates them, English where PHP's are operator-facing).

use std::collections::BTreeMap;
use std::fmt;

use laravel::errors::Status;
use package_toolkit_for_rust_laravel::translation;
use serde::{Deserialize, Serialize};

use crate::enums::RejectionReason;

/// Why a whole file or archive was refused: the reason and the values its message names
/// (PHP's `ImportFileRejectedException::$reason` + `$context`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRejection {
    /// The reason, a stable code.
    pub reason: RejectionReason,
    /// The values the message names (`limit`, `actual`, `name`, `line`, `guess`, …).
    pub context: Vec<(String, String)>,
}

impl FileRejection {
    /// A rejection with no context.
    #[must_use]
    pub fn new(reason: RejectionReason) -> Self {
        Self {
            reason,
            context: Vec::new(),
        }
    }

    /// A rejection naming values.
    #[must_use]
    pub fn with(reason: RejectionReason, context: &[(&str, &dyn ToString)]) -> Self {
        Self {
            reason,
            context: context
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.to_string()))
                .collect(),
        }
    }

    /// One context value.
    #[must_use]
    pub fn value(&self, key: &str) -> Option<&str> {
        self.context
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    /// The translated message (`imports::rejections.<reason>`), in the current locale.
    #[must_use]
    pub fn message(&self) -> String {
        let replace: Vec<(&str, &str)> = self
            .context
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        translation::trans_with(&format!("imports::rejections.{}", self.reason.as_str()), &replace)
    }
}

impl fmt::Display for FileRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for FileRejection {}

/// A session or batch in the wrong state (`ImportStateException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateProblem {
    /// The session or batch is in another status.
    WrongStatus(String),
    /// The preview changed since the caller read it.
    StalePreview,
    /// The session expired.
    Expired,
    /// The source file is gone.
    FilePruned,
}

impl fmt::Display for StateProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::WrongStatus(status) => {
                translation::trans_with("imports::exceptions.wrong_status", &[("status", status.as_str())])
            }
            Self::StalePreview => translation::trans("imports::exceptions.stale_preview"),
            Self::Expired => translation::trans("imports::exceptions.expired"),
            Self::FilePruned => translation::trans("imports::exceptions.file_pruned"),
        };
        formatter.write_str(&message)
    }
}

/// Why a mapping can't be saved (`InvalidSavedMappingException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedMappingProblem {
    /// Saved mappings are turned off.
    Disabled,
    /// The name isn't 1–60 characters.
    InvalidName,
    /// A column names a field the importer doesn't have.
    UnknownField(String),
    /// Two columns name the same field.
    FieldTwice(String),
    /// No column names a field.
    Empty,
}

impl fmt::Display for SavedMappingProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Disabled => translation::trans("imports::exceptions.mappings_disabled"),
            Self::InvalidName => translation::trans("imports::exceptions.mapping_name"),
            Self::UnknownField(field) => translation::trans_with(
                "imports::exceptions.mapping_unknown_field",
                &[("field", field.as_str())],
            ),
            Self::FieldTwice(field) => {
                translation::trans_with("imports::exceptions.mapping_field_twice", &[("field", field.as_str())])
            }
            Self::Empty => translation::trans("imports::exceptions.mapping_empty"),
        };
        formatter.write_str(&message)
    }
}

/// Everything the package can fail with. Each variant is one of the PHP twin's exceptions.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum ImportsError {
    /// `ImportAlreadyRunningException`: one commit or undo per owner and importer at a time.
    #[error("{}", translation::trans("imports::exceptions.already_running"))]
    #[status(409)]
    AlreadyRunning {
        /// The running session's key, when known.
        running_session_id: Option<String>,
    },

    /// `ImportFileRejectedException`: the file can't be imported at all.
    #[error("{0}")]
    #[status(422)]
    FileRejected(FileRejection),

    /// `ImportModeNotSupportedException`.
    #[error("{}", translation::trans_with("imports::exceptions.mode_not_supported", &[("mode", mode.as_str()), ("importer", importer.as_str())]))]
    #[status(422)]
    ModeNotSupported {
        /// The mode asked for.
        mode: String,
        /// The importer's key.
        importer: String,
    },

    /// `ImportNotFoundException::session()`.
    #[error("{}", translation::trans("imports::exceptions.not_found"))]
    #[status(404)]
    SessionNotFound,

    /// `ImportNotFoundException::batch()`.
    #[error("{}", translation::trans("imports::exceptions.batch_not_found"))]
    #[status(404)]
    BatchNotFound,

    /// `ImportRowException`: an importer callback failing one row with a message the user sees.
    #[error("{0}")]
    #[status(422)]
    Row(String),

    /// `ImportStateException`.
    #[error("{0}")]
    #[status(409)]
    State(StateProblem),

    /// `ImportUnauthorizedException`.
    #[error("{}", translation::trans_with("imports::exceptions.unauthorized", &[("operation", operation.as_str())]))]
    #[status(403)]
    Unauthorized {
        /// The operation refused.
        operation: String,
    },

    /// `InvalidImporterDefinitionException`: operator-facing, so English.
    #[error("Importer [{importer}] is invalid: {rule}")]
    #[status(500)]
    InvalidImporter {
        /// The importer's key.
        importer: String,
        /// The rule it breaks.
        rule: String,
    },

    /// `InvalidImportsConfigurationException`: operator-facing, so English.
    #[error("{0}")]
    #[status(500)]
    InvalidConfiguration(String),

    /// `InvalidMappingException`: `errors` is keyed by column (or `mapping`), like a validation
    /// error bag.
    #[error("{}", translation::trans("imports::exceptions.invalid_mapping"))]
    #[status(422)]
    InvalidMapping {
        /// The errors, by column.
        errors: BTreeMap<String, Vec<String>>,
    },

    /// `InvalidSavedMappingException`.
    #[error("{0}")]
    #[status(422)]
    InvalidSavedMapping(SavedMappingProblem),

    /// `SheetNotFoundException`.
    #[error("{}", translation::trans_with("imports::exceptions.sheet_not_found", &[("sheet", sheet.as_str()), ("sheets", available.join(", ").as_str())]))]
    #[status(422)]
    SheetNotFound {
        /// The sheet asked for.
        sheet: String,
        /// The workbook's sheets.
        available: Vec<String>,
    },

    /// `TooManySavedMappingsException::limit()`.
    #[error("{}", translation::trans_with("imports::exceptions.too_many_mappings", &[("limit", limit.to_string().as_str())]))]
    #[status(422)]
    TooManySavedMappings {
        /// The cap.
        limit: u32,
    },

    /// `TooManySavedMappingsException::tooLarge()`.
    #[error("{}", translation::trans("imports::exceptions.mappings_too_large"))]
    #[status(422)]
    SavedMappingsTooLarge,

    /// `UndoWindowClosedException`.
    #[error("{}", translation::trans("imports::exceptions.undo_window_closed"))]
    #[status(409)]
    UndoWindowClosed,

    /// `UnknownImporterException`.
    #[error("{}", translation::trans_with("imports::exceptions.unknown_importer", &[("importer", key.as_str())]))]
    #[status(404)]
    UnknownImporter {
        /// The key asked for.
        key: String,
    },

    /// `UnscopedQueryException`: operator-facing, so English.
    #[error(
        "Importer [{importer}]: queries on {model} cannot be kept inside the import owner ({why}). Declare an Ownership for it."
    )]
    #[status(500)]
    Unscoped {
        /// The importer's key.
        importer: String,
        /// The model's basename.
        model: String,
        /// Why.
        why: String,
    },

    /// A unique index refused a write (a record created meanwhile, or a lock already held).
    #[error("{0}")]
    #[status(409)]
    UniqueViolation(String),

    /// A framework error: the database, a disk or the queue failed.
    #[error("{0}")]
    #[status(500)]
    Framework(laravel::Error),

    /// A local file could not be read or written.
    #[error("{0}")]
    #[status(500)]
    Io(#[from] std::io::Error),
}

impl From<FileRejection> for ImportsError {
    fn from(rejection: FileRejection) -> Self {
        Self::FileRejected(rejection)
    }
}

impl From<laravel::Error> for ImportsError {
    fn from(error: laravel::Error) -> Self {
        Self::Framework(error)
    }
}

impl ImportsError {
    /// The HTTP status the error answers with (the `#[status]` of its variant).
    #[must_use]
    pub fn http_status(&self) -> u16 {
        match self {
            Self::SessionNotFound | Self::BatchNotFound | Self::UnknownImporter { .. } => 404,
            Self::Unauthorized { .. } => 403,
            Self::AlreadyRunning { .. } | Self::State(_) | Self::UndoWindowClosed | Self::UniqueViolation(_) => 409,
            Self::FileRejected(_)
            | Self::ModeNotSupported { .. }
            | Self::Row(_)
            | Self::InvalidMapping { .. }
            | Self::InvalidSavedMapping(_)
            | Self::SheetNotFound { .. }
            | Self::TooManySavedMappings { .. }
            | Self::SavedMappingsTooLarge => 422,
            Self::InvalidImporter { .. }
            | Self::InvalidConfiguration(_)
            | Self::Unscoped { .. }
            | Self::Framework(_)
            | Self::Io(_) => 500,
        }
    }

    /// `InvalidImportsConfigurationException::invalidValue()`.
    #[must_use]
    pub fn invalid_value(key: &str, expected: &str) -> Self {
        Self::InvalidConfiguration(format!("Configuration value [{key}] must be {expected}."))
    }

    /// `InvalidImportsConfigurationException::invalidDuration()`.
    #[must_use]
    pub fn invalid_duration(key: &str, value: &str) -> Self {
        Self::InvalidConfiguration(format!(
            "Configuration value [{key}] must be a positive ISO-8601 duration such as P7D, [{value}] given."
        ))
    }

    /// `InvalidImportsConfigurationException::keyTypeMismatch()`.
    #[must_use]
    pub fn key_type_mismatch(key: &str, model: &str, key_type: &str) -> Self {
        Self::InvalidConfiguration(format!(
            "The {model} key does not match configuration value [{key}] ({key_type}). Set [{key}] to the key type of {model}."
        ))
    }

    /// `InvalidImporterDefinitionException::because()`.
    #[must_use]
    pub fn invalid_importer(importer: &str, rule: impl Into<String>) -> Self {
        Self::InvalidImporter {
            importer: importer.to_owned(),
            rule: rule.into(),
        }
    }

    /// `ImportStateException::wrongStatus()`.
    #[must_use]
    pub fn wrong_status(status: impl fmt::Display) -> Self {
        Self::State(StateProblem::WrongStatus(status.to_string()))
    }

    /// The rejection, when the file was refused.
    #[must_use]
    pub fn rejection(&self) -> Option<&FileRejection> {
        match self {
            Self::FileRejected(rejection) => Some(rejection),
            _ => None,
        }
    }

    /// Whether the error is an infrastructure failure (the database, a disk, the queue), which a
    /// commit retries, rather than a row's own failure.
    #[must_use]
    pub fn is_infrastructure(&self) -> bool {
        matches!(self, Self::Framework(_) | Self::Io(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_variant() -> Vec<ImportsError> {
        vec![
            ImportsError::AlreadyRunning {
                running_session_id: Some("7".to_owned()),
            },
            FileRejection::with(RejectionReason::TooManyRows, &[("limit", &10), ("actual", &11)]).into(),
            ImportsError::ModeNotSupported {
                mode: "update".to_owned(),
                importer: "assets".to_owned(),
            },
            ImportsError::SessionNotFound,
            ImportsError::BatchNotFound,
            ImportsError::Row("The row exploded.".to_owned()),
            ImportsError::State(StateProblem::StalePreview),
            ImportsError::State(StateProblem::Expired),
            ImportsError::State(StateProblem::FilePruned),
            ImportsError::wrong_status("committing"),
            ImportsError::Unauthorized {
                operation: "commit".to_owned(),
            },
            ImportsError::invalid_importer("assets", "no fields"),
            ImportsError::invalid_value("IMPORTS_DISK", "a disk"),
            ImportsError::invalid_duration("IMPORTS_RETENTION", "soon"),
            ImportsError::key_type_mismatch("IMPORTS_KEY_TYPE", "Team", "int"),
            ImportsError::InvalidMapping {
                errors: BTreeMap::from([("fields.name".to_owned(), vec!["missing".to_owned()])]),
            },
            ImportsError::InvalidSavedMapping(SavedMappingProblem::Disabled),
            ImportsError::InvalidSavedMapping(SavedMappingProblem::InvalidName),
            ImportsError::InvalidSavedMapping(SavedMappingProblem::UnknownField("x".to_owned())),
            ImportsError::InvalidSavedMapping(SavedMappingProblem::FieldTwice("name".to_owned())),
            ImportsError::InvalidSavedMapping(SavedMappingProblem::Empty),
            ImportsError::SheetNotFound {
                sheet: "Nope".to_owned(),
                available: vec!["Assets".to_owned(), "Lists".to_owned()],
            },
            ImportsError::TooManySavedMappings { limit: 20 },
            ImportsError::SavedMappingsTooLarge,
            ImportsError::UndoWindowClosed,
            ImportsError::UnknownImporter { key: "nope".to_owned() },
            ImportsError::Unscoped {
                importer: "assets".to_owned(),
                model: "Asset".to_owned(),
                why: "no owner".to_owned(),
            },
            ImportsError::UniqueViolation("taken".to_owned()),
            ImportsError::Framework(laravel::Error::msg("boom")),
            ImportsError::Io(std::io::Error::other("disk")),
        ]
    }

    #[test]
    fn every_variant_answers_with_its_status_and_a_message() {
        crate::goldens::register_translations();
        for error in every_variant() {
            let status = error.http_status();
            let message = error.to_string();
            assert!(
                !message.is_empty() && !message.starts_with("imports::"),
                "{error:?}: {message}"
            );
            let rejection = error.rejection().is_some();
            let infrastructure = error.is_infrastructure();
            let framework = laravel::Error::from(error);
            assert_eq!(framework.status().as_u16(), status, "{message}");
            assert_eq!(rejection, status == 422 && message.contains("10"));
            assert_eq!(infrastructure, matches!(message.as_str(), "boom" | "disk"));
        }
    }

    #[test]
    fn a_rejection_keeps_its_context() {
        crate::goldens::register_translations();
        let rejection = FileRejection::with(RejectionReason::TooManyRows, &[("limit", &10), ("actual", &11)]);
        assert_eq!(rejection.value("limit"), Some("10"));
        assert_eq!(rejection.value("nope"), None);
        assert_eq!(rejection.to_string(), rejection.message());
    }
}
