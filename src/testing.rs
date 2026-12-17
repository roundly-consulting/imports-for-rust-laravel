//! Upload files for tests (PHP `Testing\SpreadsheetFactory`): CSV, XLSX, ZIP and plain files,
//! written to a temp directory and handed back as an [`UploadedFile`] (and through it an
//! [`ImportSource`]).
//!
//! ```ignore
//! let file = SpreadsheetFactory::csv(&["Asset tag", "Name"], &[vec!["AST-1".into(), "Laptop".into()]], CsvOptions::default())?;
//! Imports::for_owner(owner).upload("assets", file.source()).await?;
//! ```

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Cursor};
use std::path::PathBuf;

use crate::data::{ImportSource, UploadedFile};
use crate::values::strings::php_float_string;
use crate::xlsx::{CellValue, SheetLayout, XlsxWriter};
use crate::zip::ZipWriter;

/// Windows-1250 for the Slovak and Czech letters (the PHP factory's table).
const CP1250: [(char, u8); 34] = [
    ('Š', 0x8A),
    ('Ť', 0x8D),
    ('Ž', 0x8E),
    ('š', 0x9A),
    ('ť', 0x9D),
    ('ž', 0x9E),
    ('Ľ', 0xBC),
    ('ľ', 0xBE),
    ('Č', 0xC8),
    ('č', 0xE8),
    ('Á', 0xC1),
    ('á', 0xE1),
    ('É', 0xC9),
    ('é', 0xE9),
    ('Í', 0xCD),
    ('í', 0xED),
    ('Ó', 0xD3),
    ('ó', 0xF3),
    ('Ú', 0xDA),
    ('ú', 0xFA),
    ('Ý', 0xDD),
    ('ý', 0xFD),
    ('ô', 0xF4),
    ('Ô', 0xD4),
    ('ä', 0xE4),
    ('Ä', 0xC4),
    ('ň', 0xF2),
    ('Ň', 0xD2),
    ('ď', 0xEF),
    ('Ď', 0xCF),
    ('ŕ', 0xE0),
    ('Ŕ', 0xC0),
    ('ĺ', 0xE5),
    ('Ĺ', 0xC5),
];

/// How [`SpreadsheetFactory::csv`] writes the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvOptions {
    /// The delimiter (`,`).
    pub delimiter: char,
    /// Starts with a byte-order mark.
    pub bom: bool,
    /// `UTF-8`, `Windows-1250`, `UTF-16LE`, `UTF-16BE` or `ISO-8859-1`.
    pub encoding: String,
    /// The line end (`\n`).
    pub eol: String,
    /// The name the user gave the file.
    pub name: String,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            delimiter: ',',
            bom: false,
            encoding: "UTF-8".to_owned(),
            eol: "\n".to_owned(),
            name: "import.csv".to_owned(),
        }
    }
}

/// How [`SpreadsheetFactory::xlsx`] writes the workbook.
#[derive(Debug, Clone, PartialEq)]
pub struct XlsxOptions {
    /// The first sheet's name.
    pub sheet: String,
    /// More sheets, header row included.
    pub extra_sheets: Vec<(String, Vec<Vec<CellValue>>)>,
    /// The 1904 date system.
    pub date1904: bool,
    /// Strings in a shared-strings part.
    pub shared_strings: bool,
    /// The name the user gave the file.
    pub name: String,
}

impl Default for XlsxOptions {
    fn default() -> Self {
        Self {
            sheet: "Sheet1".to_owned(),
            extra_sheets: Vec::new(),
            date1904: false,
            shared_strings: true,
            name: "import.xlsx".to_owned(),
        }
    }
}

/// Builds upload files for tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpreadsheetFactory;

impl SpreadsheetFactory {
    /// A CSV file: `header` (none when empty), then `rows`, as PHP's `fputcsv` writes them
    /// (booleans as `TRUE`/`FALSE`).
    ///
    /// # Errors
    ///
    /// An unsupported encoding, or a failing temp directory.
    pub fn csv(header: &[&str], rows: &[Vec<CellValue>], options: &CsvOptions) -> io::Result<UploadedFile> {
        let mut content = String::new();
        let header: Vec<CellValue> = header.iter().map(|cell| CellValue::from(*cell)).collect();
        let all = if header.is_empty() {
            rows.iter().collect::<Vec<_>>()
        } else {
            std::iter::once(&header).chain(rows.iter()).collect()
        };
        for row in all {
            let line: Vec<String> = row.iter().map(|cell| quoted(&text(cell), options.delimiter)).collect();
            let _ = write!(content, "{}{}", line.join(&options.delimiter.to_string()), options.eol);
        }
        let encoding = options.encoding.to_uppercase();
        let mut bytes = encode(&content, &encoding)?;
        if options.bom {
            let bom: &[u8] = match encoding.as_str() {
                "UTF-16LE" => &[0xFF, 0xFE],
                "UTF-16BE" | "UTF-16" => &[0xFE, 0xFF],
                _ => &[0xEF, 0xBB, 0xBF],
            };
            bytes.splice(0..0, bom.iter().copied());
        }
        Self::file(&options.name, &bytes)
    }

    /// An XLSX workbook: `header` (none when empty), then `rows` on the first sheet.
    ///
    /// # Errors
    ///
    /// A failing temp directory, or a cell over 32,767 characters.
    pub fn xlsx(header: &[&str], rows: &[Vec<CellValue>], options: &XlsxOptions) -> io::Result<UploadedFile> {
        let path = path("xlsx")?;
        let mut writer = XlsxWriter::temporary(&path)?
            .shared_strings(options.shared_strings)
            .date1904(options.date1904);
        let header: Vec<CellValue> = header.iter().map(|cell| CellValue::from(*cell)).collect();
        let mut first: Vec<Vec<CellValue>> = Vec::with_capacity(rows.len() + 1);
        if !header.is_empty() {
            first.push(header);
        }
        first.extend(rows.iter().cloned());
        writer.add_sheet(&options.sheet, first, &SheetLayout::default())?;
        for (name, sheet_rows) in &options.extra_sheets {
            writer.add_sheet(name, sheet_rows.clone(), &SheetLayout::default())?;
        }
        writer.close()?;
        Ok(UploadedFile::new(path, &options.name))
    }

    /// A ZIP archive of `entries` (name, content).
    ///
    /// # Errors
    ///
    /// A failing temp directory.
    pub fn zip(entries: &[(&str, &[u8])], name: &str) -> io::Result<UploadedFile> {
        let path = path("zip")?;
        let mut zip = ZipWriter::new(File::create(&path)?);
        for (entry, content) in entries {
            zip.add(entry, Cursor::new(*content))?;
        }
        zip.finish()?;
        Ok(UploadedFile::new(path, name))
    }

    /// A plain file named `name`.
    ///
    /// # Errors
    ///
    /// A failing temp directory.
    pub fn file(name: &str, content: &[u8]) -> io::Result<UploadedFile> {
        let extension = std::path::Path::new(name)
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| !extension.is_empty())
            .unwrap_or("bin");
        let path = path(extension)?;
        std::fs::write(&path, content)?;
        Ok(UploadedFile::new(path, name))
    }
}

impl UploadedFile {
    /// The file as an upload source, under the name the user gave it.
    #[must_use]
    pub fn source(&self) -> ImportSource {
        ImportSource::path(self.path.to_string_lossy().into_owned(), Some(&self.name))
    }
}

fn path(extension: &str) -> io::Result<PathBuf> {
    let directory = std::env::temp_dir().join("roundly-imports-factory");
    std::fs::create_dir_all(&directory)?;
    Ok(directory.join(format!("{}.{extension}", crate::support::ulid_text())))
}

fn text(cell: &CellValue) -> String {
    match cell {
        CellValue::Empty => String::new(),
        CellValue::Text(text) => text.clone(),
        CellValue::Int(number) => number.to_string(),
        CellValue::Float(number) => php_float_string(*number),
        CellValue::Bool(value) => if *value { "TRUE" } else { "FALSE" }.to_owned(),
        CellValue::Date(date) => crate::values::dates::format_civil(*date, "Y-m-d H:i:s"),
    }
}

/// PHP `fputcsv` with `"` and no escape character: a field holding the delimiter, a quote, a line
/// break, a tab or a space is quoted, quotes doubled.
fn quoted(value: &str, delimiter: char) -> String {
    if value.contains([delimiter, '"', '\n', '\r', '\t', ' ']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn encode(content: &str, encoding: &str) -> io::Result<Vec<u8>> {
    match encoding {
        "UTF-8" => Ok(content.as_bytes().to_vec()),
        // PHP's `strtr` over the UTF-8 text: the table's letters become one byte, the rest stay.
        "WINDOWS-1250" | "CP1250" => {
            let mut bytes = Vec::with_capacity(content.len());
            for character in content.chars() {
                match CP1250.iter().find(|(letter, _)| *letter == character) {
                    Some((_, byte)) => bytes.push(*byte),
                    None => bytes.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes()),
                }
            }
            Ok(bytes)
        }
        "ISO-8859-1" => Ok(content
            .chars()
            .map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?'))
            .collect()),
        "UTF-16LE" => Ok(content.encode_utf16().flat_map(u16::to_le_bytes).collect()),
        "UTF-16BE" | "UTF-16" => Ok(content.encode_utf16().flat_map(u16::to_be_bytes).collect()),
        other => Err(io::Error::other(format!("The encoding [{other}] is not supported."))),
    }
}
