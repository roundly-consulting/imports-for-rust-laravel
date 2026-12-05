//! Reading a CSV or XLSX file as a stream of rows: the format detector, the read options and
//! [`SpreadsheetFile`] (the twin's `Reading\*`).

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::config::ImportsConfig;
use crate::csv::{CsvReader, CsvRows, check_encoding, sniff};
use crate::definition::Limits;
use crate::enums::{CellType, DelimiterSource, RejectionReason, SourceFormat};
use crate::error::{FileRejection, ImportsError};
use crate::xlsx::reader::{XlsxReader, XlsxRows};
use crate::xlsx::support::CellReference;
use crate::zip::{EntryCap, ZipArchive};

/// A data row as read: its 1-based row number and its cells (`None` = empty).
pub type NumberedRow = (u64, Vec<Option<Cell>>);

/// One non-empty cell as the reader found it: the type the file declared and the raw value — a
/// number stays the numeric string the file had, so no precision is lost. Empty cells are `None`.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// Text.
    Text(String),
    /// A number, as written (`1.5E+3`).
    Number(String),
    /// A boolean.
    Boolean(bool),
    /// A wall-clock date and time in the read's time zone.
    Date(jiff::civil::DateTime),
    /// An error code (`#DIV/0!`).
    Error(String),
}

impl Cell {
    /// The declared type.
    #[must_use]
    pub fn cell_type(&self) -> CellType {
        match self {
            Self::Text(_) => CellType::Text,
            Self::Number(_) => CellType::Number,
            Self::Boolean(_) => CellType::Boolean,
            Self::Date(_) => CellType::Date,
            Self::Error(_) => CellType::Error,
        }
    }

    /// The value as a user reads it in the sheet: `2026-01-15`, `2026-01-15 09:30:00`, `TRUE`.
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Text(value) | Self::Number(value) | Self::Error(value) => value.clone(),
            Self::Boolean(value) => if *value { "TRUE" } else { "FALSE" }.to_owned(),
            Self::Date(date) => {
                let midnight = date.hour() == 0 && date.minute() == 0 && date.second() == 0;
                crate::values::dates::format_civil(*date, if midnight { "Y-m-d" } else { "Y-m-d H:i:s" })
            }
        }
    }
}

/// One worksheet, for a sheet picker: `index` is its 1-based position among the visible
/// worksheets, `None` for a hidden one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetInfo {
    /// The name.
    pub name: String,
    /// The position among the visible sheets.
    pub index: Option<u32>,
    /// Whether it is visible.
    pub visible: bool,
}

/// Which worksheet to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SheetSelector {
    /// The 1-based position among the visible worksheets.
    Position(u32),
    /// A name: exact first, then case-insensitive (hidden sheets too).
    Name(String),
}

impl From<&str> for SheetSelector {
    fn from(value: &str) -> Self {
        Self::Name(value.to_owned())
    }
}

impl From<String> for SheetSelector {
    fn from(value: String) -> Self {
        Self::Name(value)
    }
}

impl From<u32> for SheetSelector {
    fn from(value: u32) -> Self {
        Self::Position(value)
    }
}

/// How one file is read: the sheet, the delimiter override, the header row, the time zone dates
/// are read in, the limits, and the reader settings from config.
#[derive(Debug, Clone)]
pub struct ReadOptions {
    /// The limits.
    pub limits: Limits,
    /// The worksheet (XLSX).
    pub sheet: Option<SheetSelector>,
    /// The delimiter, instead of a `sep=` hint or sniffing (CSV).
    pub delimiter: Option<u8>,
    /// The 1-based header row.
    pub header_row: u64,
    /// The time zone dates are read in.
    pub timezone: TimeZone,
    /// The delimiters sniffed.
    pub delimiters: Vec<u8>,
    /// Bytes sniffed.
    pub sniff_bytes: u64,
    /// Drop the `'` a spreadsheet adds before `= + - @`.
    pub unescape_formula_prefix: bool,
    /// The most ZIP entries.
    pub max_entries: u64,
    /// Bytes one part may inflate to.
    pub max_part_size: u64,
    /// Bytes all parts may inflate to.
    pub max_inflated: u64,
    /// Empty rows allowed between data rows.
    pub max_blank_rows: u64,
    /// Shared-strings bytes held in memory.
    pub shared_strings_memory: u64,
    /// Accept `.xlsm`.
    pub allow_macro_enabled: bool,
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

impl ReadOptions {
    /// The defaults (the PHP constructor's) with these limits.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            sheet: None,
            delimiter: None,
            header_row: 1,
            timezone: TimeZone::UTC,
            delimiters: vec![b',', b';'],
            sniff_bytes: 65_536,
            unescape_formula_prefix: true,
            max_entries: 1000,
            max_part_size: 268_435_456,
            max_inflated: 536_870_912,
            max_blank_rows: 10_000,
            shared_strings_memory: 2_097_152,
            allow_macro_enabled: false,
        }
    }

    /// The configured settings.
    ///
    /// # Errors
    ///
    /// [`ImportsError::InvalidConfiguration`] for an invalid setting.
    pub fn from_config() -> Result<Self, ImportsError> {
        let config = ImportsConfig::current();
        Ok(Self {
            limits: config.limits(),
            sheet: None,
            delimiter: None,
            header_row: 1,
            timezone: config.timezone()?,
            delimiters: config.csv_delimiters()?,
            sniff_bytes: unsigned(config.sniff_bytes.get()),
            unescape_formula_prefix: config.unescape_formula_prefix,
            max_entries: unsigned(config.xlsx_max_entries.get()),
            max_part_size: unsigned(config.xlsx_max_part_size.get()),
            max_inflated: unsigned(config.xlsx_max_inflated.get()),
            max_blank_rows: unsigned(config.xlsx_max_blank_rows.get()),
            shared_strings_memory: unsigned(config.shared_strings_memory.get()),
            allow_macro_enabled: config.allow_macro_enabled,
        })
    }

    /// Another sheet.
    #[must_use]
    pub fn sheet(mut self, sheet: impl Into<SheetSelector>) -> Self {
        self.sheet = Some(sheet.into());
        self
    }

    /// Another header row (at least 1).
    #[must_use]
    pub fn header_row(mut self, row: u64) -> Self {
        self.header_row = row.max(1);
        self
    }

    /// A fixed delimiter.
    #[must_use]
    pub fn delimiter(mut self, delimiter: u8) -> Self {
        self.delimiter = Some(delimiter);
        self
    }

    /// Another time zone.
    #[must_use]
    pub fn timezone(mut self, timezone: TimeZone) -> Self {
        self.timezone = timezone;
        self
    }
}

/// `number_format($bytes / 1024, 0, '.', ' ') . ' KB'`.
fn kilobytes(bytes: u64) -> String {
    let kilobytes = (bytes + 512) / 1024;
    let digits = kilobytes.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(digit);
    }
    format!("{out} KB")
}

/// Decides the format by content — magic bytes and the OPC content types — never by extension or
/// client MIME type, and names the real format of everything it refuses.
///
/// # Errors
///
/// The rejection.
pub(crate) fn detect_format(
    path: &Path,
    max_bytes: u64,
    allow_macro_enabled: bool,
    max_entries: u64,
) -> Result<SourceFormat, FileRejection> {
    let size = std::fs::metadata(path)
        .map_err(|_| FileRejection::new(RejectionReason::Unreadable))?
        .len();
    if size == 0 {
        return Err(FileRejection::new(RejectionReason::Empty));
    }
    if size > max_bytes {
        return Err(FileRejection::with(
            RejectionReason::TooLarge,
            &[("limit", &kilobytes(max_bytes)), ("actual", &kilobytes(size))],
        ));
    }
    let mut head = Vec::with_capacity(65_536);
    File::open(path)
        .and_then(|file| file.take(65_536).read_to_end(&mut head))
        .map_err(|_| FileRejection::new(RejectionReason::Unreadable))?;
    if head.starts_with(b"PK\x03\x04") {
        return container(path, allow_macro_enabled, max_entries);
    }
    let reason = if head.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        RejectionReason::LegacyOrEncrypted
    } else if head.starts_with(b"\xFF\xFE\x00\x00") || head.starts_with(b"\x00\x00\xFE\xFF") {
        RejectionReason::Utf32
    } else if head.starts_with(b"\xFF\xFE") || head.starts_with(b"\xFE\xFF") {
        RejectionReason::Utf16
    } else if head.contains(&0) {
        RejectionReason::Binary
    } else {
        return Ok(SourceFormat::Csv);
    };
    Err(FileRejection::new(reason))
}

fn container(path: &Path, allow_macro_enabled: bool, max_entries: u64) -> Result<SourceFormat, FileRejection> {
    let refuse = |_| FileRejection::new(RejectionReason::MalformedSpreadsheet);
    let cap = EntryCap {
        max: max_entries,
        refuse: &refuse,
    };
    let zip = ZipArchive::open_capped(path, RejectionReason::UnsupportedFormat, Some(&cap))?;
    let read = |name: &str, max: u64| -> Option<Vec<u8>> {
        let entry = zip.find(name)?;
        let reader = zip.reader(entry, None).ok()?;
        let mut buffer = Vec::new();
        reader.take(max).read_to_end(&mut buffer).ok()?;
        Some(buffer)
    };
    if let Some(mimetype) = read("mimetype", 256)
        && String::from_utf8_lossy(&mimetype)
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
            .starts_with("application/vnd.oasis.opendocument")
    {
        return Err(FileRejection::new(RejectionReason::OpenDocument));
    }
    let types =
        read("[Content_Types].xml", 1_048_576).ok_or_else(|| FileRejection::new(RejectionReason::UnsupportedFormat))?;
    let types = String::from_utf8_lossy(&types);
    if types.contains("spreadsheetml.sheet.main+xml") {
        Ok(SourceFormat::Xlsx)
    } else if types.contains("sheet.macroEnabled.main+xml") {
        if allow_macro_enabled {
            Ok(SourceFormat::Xlsx)
        } else {
            Err(FileRejection::new(RejectionReason::MacroEnabled))
        }
    } else if types.contains("sheet.binary.macroEnabled.main") {
        Err(FileRejection::new(RejectionReason::Xlsb))
    } else {
        Err(FileRejection::new(RejectionReason::UnsupportedFormat))
    }
}

/// A CSV or XLSX file read as a stream of rows — the reader the import pipeline uses. Nothing is
/// held in memory but the current row. Blocking file I/O: call it from
/// `tokio::task::spawn_blocking` in async code.
///
/// ```no_run
/// use imports_for_rust_laravel::{Limits, ReadOptions, SpreadsheetFile};
///
/// let options = ReadOptions::new(Limits::new(10_240, 10_000, 100, 32_767)).sheet("Assets");
/// let mut file = SpreadsheetFile::open("assets.xlsx", options)?;
/// let headers = file.headers()?;
/// let mut rows = file.rows()?;
/// while let Some((number, cells)) = rows.next_row()? {
///     println!("{number}: {} cells", cells.len());
/// }
/// # Ok::<(), imports_for_rust_laravel::ImportsError>(())
/// ```
pub struct SpreadsheetFile {
    path: PathBuf,
    format: SourceFormat,
    options: ReadOptions,
    delimiter: Option<u8>,
    delimiter_source: Option<DelimiterSource>,
    encoding: Option<&'static str>,
    xlsx: Option<XlsxReader>,
    headers: Option<Vec<Option<String>>>,
}

impl SpreadsheetFile {
    /// Opens a file: detects the format, checks the encoding and finds the delimiter (CSV) or the
    /// workbook and sheet (XLSX).
    ///
    /// # Errors
    ///
    /// [`ImportsError::FileRejected`] or [`ImportsError::SheetNotFound`].
    pub fn open(path: impl AsRef<Path>, options: ReadOptions) -> Result<Self, ImportsError> {
        let path = path.as_ref().to_path_buf();
        let format = detect_format(
            &path,
            options.limits.file_size_bytes(),
            options.allow_macro_enabled,
            options.max_entries,
        )?;
        if format == SourceFormat::Xlsx {
            let xlsx = XlsxReader::open(&path, &options)?;
            return Ok(Self {
                path,
                format,
                options,
                delimiter: None,
                delimiter_source: None,
                encoding: None,
                xlsx: Some(xlsx),
                headers: None,
            });
        }
        let bom = check_encoding(&path)?;
        let probe = CsvReader::open(&path, None, options.limits.columns, options.unescape_formula_prefix)?;
        let (delimiter, source) = if let Some(delimiter) = options.delimiter {
            (delimiter, DelimiterSource::Override)
        } else if let Some(hint) = probe.hint() {
            (hint, DelimiterSource::Hint)
        } else {
            let candidates = if options.delimiters.is_empty() {
                vec![b',']
            } else {
                options.delimiters.clone()
            };
            (
                sniff(&probe.sample(options.sniff_bytes)?, &candidates),
                DelimiterSource::Sniffed,
            )
        };
        Ok(Self {
            path,
            format,
            options,
            delimiter: Some(delimiter),
            delimiter_source: Some(source),
            encoding: Some(if bom { "utf-8-bom" } else { "utf-8" }),
            xlsx: None,
            headers: None,
        })
    }

    /// The format.
    #[must_use]
    pub fn format(&self) -> SourceFormat {
        self.format
    }

    /// The worksheets (XLSX).
    #[must_use]
    pub fn sheets(&self) -> Vec<SheetInfo> {
        self.xlsx.as_ref().map_or_default(XlsxReader::sheets)
    }

    /// Whether date serials count from 1904 (XLSX only).
    #[must_use]
    pub fn date1904(&self) -> bool {
        self.xlsx.as_ref().is_some_and(XlsxReader::date1904)
    }

    /// The sheet read (XLSX).
    #[must_use]
    pub fn sheet(&self) -> Option<String> {
        self.xlsx.as_ref().map(XlsxReader::sheet_name)
    }

    /// The delimiter (CSV).
    #[must_use]
    pub fn delimiter(&self) -> Option<char> {
        self.delimiter.map(char::from)
    }

    /// Where the delimiter came from (CSV).
    #[must_use]
    pub fn delimiter_source(&self) -> Option<DelimiterSource> {
        self.delimiter_source
    }

    /// `utf-8` or `utf-8-bom` (CSV).
    #[must_use]
    pub fn encoding(&self) -> Option<&'static str> {
        self.encoding
    }

    /// The 1-based header row.
    #[must_use]
    pub fn header_row(&self) -> u64 {
        self.options.header_row
    }

    fn source(&mut self, start: Option<(u64, u64)>) -> Result<Source<'_>, ImportsError> {
        if let Some(xlsx) = &mut self.xlsx {
            Ok(Source::Xlsx(xlsx.rows()?))
        } else {
            let reader = CsvReader::open(
                &self.path,
                self.delimiter,
                self.options.limits.columns,
                self.options.unescape_formula_prefix,
            )?;
            Ok(Source::Csv(reader.rows(start)?))
        }
    }

    /// The header row's cells as text (`None` for a blank header cell).
    ///
    /// # Errors
    ///
    /// [`ImportsError::FileRejected`] (`no_header` when the row is blank).
    pub fn headers(&mut self) -> Result<Vec<Option<String>>, ImportsError> {
        if let Some(headers) = &self.headers {
            return Ok(headers.clone());
        }
        let header_row = self.options.header_row;
        let mut found = None;
        {
            let mut source = self.source(None)?;
            while let Some((number, cells)) = source.next_row()? {
                if number > header_row {
                    break;
                }
                if number == header_row {
                    found = Some(
                        cells
                            .iter()
                            .map(|cell| {
                                cell.as_ref()
                                    .map(|cell| crate::values::numbers::php_trim(&cell.display()).to_owned())
                            })
                            .collect::<Vec<_>>(),
                    );
                    break;
                }
            }
        }
        let headers = found
            .filter(|headers| {
                headers
                    .iter()
                    .any(|header| header.as_deref().is_some_and(|header| !header.is_empty()))
            })
            .ok_or_else(|| FileRejection::with(RejectionReason::NoHeader, &[("row", &header_row)]))?;
        self.headers = Some(headers.clone());
        Ok(headers)
    }

    /// The headers as a UI shows them: a blank header cell is `Column C`.
    ///
    /// # Errors
    ///
    /// As [`headers`](Self::headers).
    pub fn display_headers(&mut self) -> Result<Vec<String>, ImportsError> {
        Ok(self
            .headers()?
            .into_iter()
            .enumerate()
            .map(|(index, header)| match header {
                Some(header) if !header.is_empty() => header,
                _ => package_toolkit_for_rust_laravel::translation::trans_with(
                    "imports::templates.column",
                    &[("column", CellReference::letters(index).as_str())],
                ),
            })
            .collect())
    }

    /// The data rows after the header row. More than `limits.rows` data rows rejects the file.
    ///
    /// # Errors
    ///
    /// As [`headers`](Self::headers).
    pub fn rows(&mut self) -> Result<Rows<'_>, ImportsError> {
        self.rows_from(None)
    }

    /// The data rows from a byte offset a CSV pass stored, with the row number it starts at.
    ///
    /// # Errors
    ///
    /// As [`headers`](Self::headers).
    pub fn rows_from(&mut self, start: Option<(u64, u64)>) -> Result<Rows<'_>, ImportsError> {
        self.headers()?;
        let header_row = self.options.header_row;
        let limit = self.options.limits.rows;
        let source = self.source(start)?;
        Ok(Rows {
            source,
            header_row,
            limit,
            count: 0,
        })
    }

    /// Counts the data rows in one full pass, enforcing every limit on the way.
    ///
    /// # Errors
    ///
    /// As [`headers`](Self::headers).
    pub fn count(&mut self) -> Result<u64, ImportsError> {
        let mut rows = self.rows()?;
        let mut count = 0;
        while rows.next_row()?.is_some() {
            count += 1;
        }
        Ok(count)
    }
}

enum Source<'a> {
    Csv(CsvRows),
    Xlsx(XlsxRows<'a>),
}

impl Source<'_> {
    fn next_row(&mut self) -> Result<Option<NumberedRow>, FileRejection> {
        match self {
            Self::Csv(rows) => rows.next_row(),
            Self::Xlsx(rows) => rows.next_row(),
        }
    }
}

/// One pass over a file's data rows, keyed by the row number a user sees.
pub struct Rows<'a> {
    source: Source<'a>,
    header_row: u64,
    limit: u64,
    count: u64,
}

impl Rows<'_> {
    /// The next data row.
    ///
    /// # Errors
    ///
    /// [`ImportsError::FileRejected`] when the file breaks a limit or is malformed.
    pub fn next_row(&mut self) -> Result<Option<NumberedRow>, ImportsError> {
        while let Some((number, cells)) = self.source.next_row()? {
            if number <= self.header_row {
                continue;
            }
            self.count += 1;
            if self.count > self.limit {
                return Err(FileRejection::with(RejectionReason::TooManyRows, &[("limit", &self.limit)]).into());
            }
            return Ok(Some((number, cells)));
        }
        Ok(None)
    }

    /// The byte offset of the row last yielded (CSV only).
    #[must_use]
    pub fn last_offset(&self) -> Option<u64> {
        match &self.source {
            Source::Csv(rows) => rows.last_offset(),
            Source::Xlsx(_) => None,
        }
    }
}

impl Iterator for Rows<'_> {
    type Item = Result<NumberedRow, ImportsError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_row().transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kilobytes_print_like_number_format() {
        assert_eq!(kilobytes(10_240 * 1024), "10 240 KB");
        assert_eq!(kilobytes(512), "1 KB");
        assert_eq!(kilobytes(511), "0 KB");
        assert_eq!(kilobytes(1_048_576 * 1024), "1 048 576 KB");
    }
}
