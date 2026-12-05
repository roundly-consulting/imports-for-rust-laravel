//! The package's closed sets, with the PHP twin's values and translated labels
//! (`imports::enums.<set>.<value>`).

use laravel::prelude::*;
use package_toolkit_for_rust_laravel::translation;
use serde::{Deserialize, Serialize};

macro_rules! values {
    ($name:ident, $group:literal { $($variant:ident => $value:literal),* $(,)? }) => {
        impl $name {
            /// Every case, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The stored / wire value (as in PHP).
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),*
                }
            }

            /// The case whose value is `value`.
            #[must_use]
            pub fn from_value(value: &str) -> Option<Self> {
                match value {
                    $($value => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// The translated label, in the current locale.
            #[must_use]
            pub fn label(self) -> String {
                translation::trans(&format!("imports::enums.{}.{}", $group, self.as_str()))
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

/// Where a session is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum SessionStatus {
    Uploaded,
    NeedsMapping,
    Mapped,
    Validating,
    Previewed,
    PreviewFailed,
    Committing,
    Completed,
    Failed,
    Cancelled,
    RollingBack,
    RolledBack,
    RollbackFailed,
    Discarded,
    Expired,
}

values!(SessionStatus, "session_status" {
    Uploaded => "uploaded",
    NeedsMapping => "needs_mapping",
    Mapped => "mapped",
    Validating => "validating",
    Previewed => "previewed",
    PreviewFailed => "preview_failed",
    Committing => "committing",
    Completed => "completed",
    Failed => "failed",
    Cancelled => "cancelled",
    RollingBack => "rolling_back",
    RolledBack => "rolled_back",
    RollbackFailed => "rollback_failed",
    Discarded => "discarded",
    Expired => "expired",
});

impl SessionStatus {
    /// The statuses before a commit starts.
    pub const BEFORE_COMMIT: &'static [Self] = &[
        Self::Uploaded,
        Self::NeedsMapping,
        Self::Mapped,
        Self::Validating,
        Self::Previewed,
        Self::PreviewFailed,
    ];

    /// The statuses an undo can start from.
    pub const UNDOABLE: &'static [Self] = &[Self::Completed, Self::Failed, Self::Cancelled];

    /// Whether the session is still before its commit.
    #[must_use]
    pub fn is_before_commit(self) -> bool {
        Self::BEFORE_COMMIT.contains(&self)
    }
}

/// Where a commit batch is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum BatchStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

values!(BatchStatus, "batch_status" {
    Pending => "pending",
    Running => "running",
    Completed => "completed",
    Failed => "failed",
    Cancelled => "cancelled",
});

/// What the preview found for one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum RowStatus {
    Valid,
    Invalid,
    DuplicateInFile,
    Matched,
    Failed,
}

values!(RowStatus, "row_status" {
    Valid => "valid",
    Invalid => "invalid",
    DuplicateInFile => "duplicate_in_file",
    Matched => "matched",
    Failed => "failed",
});

/// What the commit will do with a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum RowOutcome {
    Create,
    Update,
    Skip,
}

values!(RowOutcome, "row_outcome" {
    Create => "create",
    Update => "update",
    Skip => "skip",
});

/// What a commit did with a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum RecordAction {
    Created,
    Linked,
    Updated,
}

values!(RecordAction, "record_action" {
    Created => "created",
    Linked => "linked",
    Updated => "updated",
});

/// How rows that match an existing record are handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum DuplicateMode {
    Skip,
    Update,
    CreateNew,
}

values!(DuplicateMode, "duplicate_mode" {
    Skip => "skip",
    Update => "update",
    CreateNew => "create_new",
});

/// What an actor asks to do, for the importer's `authorize`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum ImportOperation {
    View,
    Upload,
    Commit,
    Rollback,
}

values!(ImportOperation, "import_operation" {
    View => "view",
    Upload => "upload",
    Commit => "commit",
    Rollback => "rollback",
});

/// The value type of a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum FieldType {
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
    #[serde(rename = "datetime")]
    DateTime,
    Email,
    Choice,
    Reference,
}

values!(FieldType, "field_type" {
    Text => "text",
    Integer => "integer",
    Decimal => "decimal",
    Boolean => "boolean",
    Date => "date",
    DateTime => "datetime",
    Email => "email",
    Choice => "choice",
    Reference => "reference",
});

/// The file formats the readers understand (decided by content, never by extension).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum SourceFormat {
    Csv,
    Xlsx,
}

values!(SourceFormat, "source_format" {
    Csv => "csv",
    Xlsx => "xlsx",
});

/// The formats a template is offered in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum TemplateFormat {
    Csv,
    Xlsx,
}

values!(TemplateFormat, "template_format" {
    Csv => "csv",
    Xlsx => "xlsx",
});

/// The type a spreadsheet cell carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum CellType {
    Text,
    Number,
    Boolean,
    Date,
    Error,
}

values!(CellType, "cell_type" {
    Text => "text",
    Number => "number",
    Boolean => "boolean",
    Date => "date",
    Error => "error",
});

/// How a column found its field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum MappingSource {
    Saved,
    Name,
    Label,
    Alias,
    Fuzzy,
    Manual,
    Suggested,
}

values!(MappingSource, "mapping_source" {
    Saved => "saved",
    Name => "name",
    Label => "label",
    Alias => "alias",
    Fuzzy => "fuzzy",
    Manual => "manual",
    Suggested => "suggested",
});

/// Why a whole file or archive was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum RejectionReason {
    Empty,
    TooLarge,
    MacroEnabled,
    OpenDocument,
    Xlsb,
    UnsupportedFormat,
    LegacyOrEncrypted,
    Utf16,
    Utf32,
    Binary,
    NotUtf8,
    NoHeader,
    TooManyColumns,
    TooManyRows,
    MalformedSpreadsheet,
    DataAfterBlankRows,
    FormatNotAccepted,
    TooManyFiles,
    ArchiveTooLarge,
    ZipTooLarge,
    ZipRatio,
    ZipUnsafePath,
    ZipSymlink,
    ZipEncrypted,
    ZipInconsistent,
    ZipEntryTooLarge,
    Unreadable,
}

values!(RejectionReason, "rejection_reason" {
    Empty => "empty",
    TooLarge => "too_large",
    MacroEnabled => "macro_enabled",
    OpenDocument => "open_document",
    Xlsb => "xlsb",
    UnsupportedFormat => "unsupported_format",
    LegacyOrEncrypted => "legacy_or_encrypted",
    Utf16 => "utf16",
    Utf32 => "utf32",
    Binary => "binary",
    NotUtf8 => "not_utf8",
    NoHeader => "no_header",
    TooManyColumns => "too_many_columns",
    TooManyRows => "too_many_rows",
    MalformedSpreadsheet => "malformed_spreadsheet",
    DataAfterBlankRows => "data_after_blank_rows",
    FormatNotAccepted => "format_not_accepted",
    TooManyFiles => "too_many_files",
    ArchiveTooLarge => "archive_too_large",
    ZipTooLarge => "zip_too_large",
    ZipRatio => "zip_ratio",
    ZipUnsafePath => "zip_unsafe_path",
    ZipSymlink => "zip_symlink",
    ZipEncrypted => "zip_encrypted",
    ZipInconsistent => "zip_inconsistent",
    ZipEntryTooLarge => "zip_entry_too_large",
    Unreadable => "unreadable",
});

/// What undo did with one record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum RollbackOutcome {
    Deleted,
    Handled,
    Kept,
    KeptChanged,
    Missing,
    Failed,
}

values!(RollbackOutcome, "rollback_outcome" {
    Deleted => "deleted",
    Handled => "handled",
    Kept => "kept",
    KeptChanged => "kept_changed",
    Missing => "missing",
    Failed => "failed",
});

/// Whether a session holds rows or files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum ImportKind {
    Rows,
    Files,
}

values!(ImportKind, "import_kind" {
    Rows => "rows",
    Files => "files",
});

/// How a CSV delimiter was decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum DelimiterSource {
    Sniffed,
    Hint,
    Override,
}

values!(DelimiterSource, "delimiter_source" {
    Sniffed => "sniffed",
    Hint => "hint",
    Override => "override",
});

/// Where an undo is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum RollbackStatus {
    RollingBack,
    RolledBack,
    RollbackFailed,
}

values!(RollbackStatus, "rollback_status" {
    RollingBack => "rolling_back",
    RolledBack => "rolled_back",
    RollbackFailed => "rollback_failed",
});
