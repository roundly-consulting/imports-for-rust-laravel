//! The size limits one import is held to (the twin's `Limits`).

use serde::{Deserialize, Serialize};

use crate::config::{CELL_LENGTH_CEILING, ImportsConfig, MAX_COLUMNS_CEILING, MAX_ROWS_CEILING};

/// File size (KB), data rows, columns and the length of one cell. An importer may tighten or widen
/// them, never past the hard ceilings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The file size limit, in KB.
    pub file_size_kb: u64,
    /// The data-row limit.
    pub rows: u64,
    /// The column limit.
    pub columns: u64,
    /// The longest cell, in characters.
    pub cell_length: u64,
}

fn ceiling(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(1)
}

impl Limits {
    /// Explicit limits.
    #[must_use]
    pub fn new(file_size_kb: u64, rows: u64, columns: u64, cell_length: u64) -> Self {
        Self {
            file_size_kb,
            rows,
            columns,
            cell_length,
        }
    }

    /// The configured defaults.
    #[must_use]
    pub fn from_config() -> Self {
        ImportsConfig::current().limits()
    }

    /// Another file size limit (at least 1 KB).
    #[must_use]
    pub fn with_file_size(self, kilobytes: u64) -> Self {
        Self {
            file_size_kb: kilobytes.max(1),
            ..self
        }
    }

    /// Another row limit (1 to 100,000).
    #[must_use]
    pub fn with_rows(self, rows: u64) -> Self {
        Self {
            rows: rows.clamp(1, ceiling(MAX_ROWS_CEILING)),
            ..self
        }
    }

    /// Another column limit (1 to 16,384).
    #[must_use]
    pub fn with_columns(self, columns: u64) -> Self {
        Self {
            columns: columns.clamp(1, ceiling(MAX_COLUMNS_CEILING)),
            ..self
        }
    }

    /// Another cell length limit (1 to 1,048,576).
    #[must_use]
    pub fn with_cell_length(self, characters: u64) -> Self {
        Self {
            cell_length: characters.clamp(1, ceiling(CELL_LENGTH_CEILING)),
            ..self
        }
    }

    /// The file size limit in bytes.
    #[must_use]
    pub fn file_size_bytes(&self) -> u64 {
        self.file_size_kb.saturating_mul(1024)
    }
}
