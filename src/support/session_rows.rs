//! A session's data rows after the preview: one commit chunk straight from its stored offset (the
//! CSV source, or the XLSX working copy), or a given set of rows; never a re-parse of a workbook
//! (PHP `SessionRows`). Synchronous: callers run it on a blocking thread.

use std::collections::BTreeSet;
use std::path::Path;

use crate::csv::{CsvReader, CsvRows};
use crate::enums::SourceFormat;
use crate::error::{ImportsError, StateProblem};
use crate::reading::NumberedRow;
use crate::support::working_copy::WorkingCopyRows;

/// What reading a session's rows needs, copied off the model so it can cross threads.
#[derive(Debug, Clone)]
pub(crate) struct RowSource {
    pub(crate) format: Option<SourceFormat>,
    pub(crate) delimiter: Option<u8>,
    pub(crate) header_row: u64,
    pub(crate) chunk_size: u64,
    pub(crate) offsets: Option<Vec<(u64, u64)>>,
    pub(crate) max_columns: u64,
    pub(crate) unescape_formula_prefix: bool,
}

impl RowSource {
    pub(crate) fn of(session: &crate::models::ImportSession, max_columns: u64) -> Self {
        let config = crate::config::ImportsConfig::current();
        Self {
            format: session.format,
            delimiter: session
                .delimiter
                .as_deref()
                .and_then(|delimiter| delimiter.bytes().next()),
            header_row: u64::try_from(session.header_row).unwrap_or(1),
            chunk_size: session
                .chunk_size
                .and_then(|size| u64::try_from(size).ok())
                .unwrap_or_else(|| u64::try_from(config.chunk_size.get()).unwrap_or(500)),
            offsets: session.offsets(),
            max_columns,
            unescape_formula_prefix: config.unescape_formula_prefix,
        }
    }
}

enum Reader {
    Csv(CsvRows),
    Working(WorkingCopyRows),
}

/// Every data row from a stored offset.
pub(crate) struct SessionRows {
    reader: Reader,
    header_row: u64,
}

impl SessionRows {
    /// From `offset` (the row `first` starts there); `path` is the local source or working copy.
    pub(crate) fn from(source: &RowSource, path: &Path, offset: u64, first: u64) -> Result<Self, ImportsError> {
        if source.offsets.is_none() {
            return Err(ImportsError::State(StateProblem::StalePreview));
        }
        let reader = if source.format == Some(SourceFormat::Xlsx) {
            Reader::Working(WorkingCopyRows::open(path, offset)?)
        } else {
            let reader = CsvReader::open(
                path,
                source.delimiter,
                source.max_columns,
                source.unescape_formula_prefix,
            )?;
            Reader::Csv(reader.rows(Some((offset, first)))?)
        };
        Ok(Self {
            reader,
            header_row: source.header_row,
        })
    }

    pub(crate) fn next_row(&mut self) -> Result<Option<NumberedRow>, ImportsError> {
        loop {
            let row = match &mut self.reader {
                Reader::Working(rows) => return Ok(rows.next_row()?),
                Reader::Csv(rows) => rows.next_row()?,
            };
            match row {
                Some((number, _)) if number <= self.header_row => {}
                other => return Ok(other),
            }
        }
    }
}

/// The rows of chunk `index` (none when there is no such chunk).
pub(crate) fn chunk(source: &RowSource, path: &Path, index: usize) -> Result<Vec<NumberedRow>, ImportsError> {
    let Some(&(offset, first)) = source.offsets.as_ref().and_then(|offsets| offsets.get(index)) else {
        if source.offsets.is_none() {
            return Err(ImportsError::State(StateProblem::StalePreview));
        }
        return Ok(Vec::new());
    };
    let mut rows = SessionRows::from(source, path, offset, first)?;
    let mut read = Vec::new();
    while u64::try_from(read.len()).unwrap_or(u64::MAX) < source.chunk_size {
        let Some(row) = rows.next_row()? else {
            break;
        };
        read.push(row);
    }
    Ok(read)
}

/// The given rows, read from the chunk holding the first of them.
pub(crate) fn pick(source: &RowSource, path: &Path, numbers: &BTreeSet<u64>) -> Result<Vec<NumberedRow>, ImportsError> {
    let offsets = source.offsets.clone().unwrap_or_default();
    let (Some(&wanted), Some(&last)) = (numbers.first(), numbers.last()) else {
        return Ok(Vec::new());
    };
    if offsets.is_empty() {
        return Ok(Vec::new());
    }
    let (mut offset, mut first) = offsets.first().copied().unwrap_or((0, 1));
    // Start at the last chunk that begins at or before the first wanted row, not the file's top.
    for &(chunk_offset, chunk_first) in &offsets {
        if chunk_first > wanted {
            break;
        }
        (offset, first) = (chunk_offset, chunk_first);
    }
    let mut rows = SessionRows::from(source, path, offset, first)?;
    let mut picked = Vec::new();
    while let Some((number, cells)) = rows.next_row()? {
        if number > last {
            break;
        }
        if numbers.contains(&number) {
            picked.push((number, cells));
        }
    }
    Ok(picked)
}
