//! A minimal, valid XLSX writer (the PHP twin's `XlsxWriter`, public since 1.3.0): each sheet's
//! XML streams to a file in a work directory row by row, so rows can come from an iterator of any
//! length; [`XlsxWriter::close`] zips the parts. The parts are the bytes the PHP twin writes for
//! the same calls.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufWriter, Cursor};
use std::path::{Path, PathBuf};

use jiff::ZonedDateTime;
use jiff::civil::{Date, DateTime};

use crate::values::strings::{php_float_string, php_round};
use crate::xlsx::support::CellReference;
use crate::xml::XmlWriter;
use crate::zip::ZipWriter;

const STYLE_BOLD: usize = 1;
const STYLE_TEXT: usize = 2;
const STYLE_DATE: usize = 3;
const STYLE_DATETIME: usize = 4;
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

/// One cell's value.
#[derive(Debug, Clone, PartialEq)]
pub enum CellValue {
    /// No value (an empty string is empty too).
    Empty,
    /// Text: always written as text, never as a formula, whatever it starts with.
    Text(String),
    /// A whole number.
    Int(i64),
    /// A decimal number.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// A wall-clock date and time, written as an Excel serial.
    Date(DateTime),
}

impl From<&str> for CellValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for CellValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&String> for CellValue {
    fn from(value: &String) -> Self {
        Self::Text(value.clone())
    }
}

impl From<i64> for CellValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for CellValue {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<u32> for CellValue {
    fn from(value: u32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<f64> for CellValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<bool> for CellValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<DateTime> for CellValue {
    fn from(value: DateTime) -> Self {
        Self::Date(value)
    }
}

impl From<Date> for CellValue {
    fn from(value: Date) -> Self {
        Self::Date(value.to_datetime(jiff::civil::Time::midnight()))
    }
}

impl From<&ZonedDateTime> for CellValue {
    /// The wall-clock time in the date's own time zone.
    fn from(value: &ZonedDateTime) -> Self {
        Self::Date(value.datetime())
    }
}

impl From<ZonedDateTime> for CellValue {
    fn from(value: ZonedDateTime) -> Self {
        Self::Date(value.datetime())
    }
}

impl<T: Into<CellValue>> From<Option<T>> for CellValue {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Empty, Into::into)
    }
}

/// A column's number format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnFormat {
    /// Text (`@`).
    Text,
    /// `yyyy-mm-dd`.
    Date,
    /// `yyyy-mm-dd hh:mm`.
    DateTime,
    /// A fixed number of decimals (at most 10).
    Decimal(u8),
}

/// The input message Excel shows when a cell is selected (title ≤ 32, prompt ≤ 255 characters;
/// longer text is cut).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputMessage {
    /// The title.
    pub title: String,
    /// The message.
    pub prompt: String,
}

impl InputMessage {
    /// A message.
    pub fn new(title: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            prompt: prompt.into(),
        }
    }
}

/// How a sheet looks: a bold or frozen header, widths, formats, dropdowns and input messages
/// per 0-based column.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SheetLayout {
    /// Make the first row bold.
    pub bold_header: bool,
    /// Freeze the first row.
    pub freeze_header: bool,
    /// Column widths.
    pub widths: BTreeMap<usize, f64>,
    /// Column formats.
    pub formats: BTreeMap<usize, ColumnFormat>,
    /// Dropdowns: an inline list `"a,b"` (with the quotes) or a defined name. Formula syntax: never
    /// pass user input.
    pub lists: BTreeMap<usize, String>,
    /// Input messages.
    pub prompts: BTreeMap<usize, InputMessage>,
    /// Rows below the header the dropdowns and messages cover.
    pub validation_rows: u32,
    /// Hide the sheet.
    pub hidden: bool,
}

struct Sheet {
    name: String,
    file: PathBuf,
    hidden: bool,
}

/// A streaming XLSX writer. Blocking file I/O: call it from `tokio::task::spawn_blocking` in
/// async code.
///
/// Formula-safe: a string cell is always written as text (an inline string, or a shared string),
/// never as a formula. Only [`SheetLayout::lists`] and [`XlsxWriter::define_name`] ranges are
/// formula syntax, so they must come from your code, never from users.
///
/// ```
/// use imports_for_rust_laravel::{SheetLayout, XlsxWriter};
///
/// let directory = std::env::temp_dir().join(format!("xlsx-doc-{}", std::process::id()));
/// std::fs::create_dir_all(&directory)?;
/// let mut writer = XlsxWriter::new(directory.join("register.xlsx"), &directory);
/// let layout = SheetLayout { bold_header: true, freeze_header: true, ..SheetLayout::default() };
/// writer.add_sheet("Register", [vec!["Name".into(), "Count".into()], vec!["Ada".into(), 3.into()]], &layout)?;
/// writer.close()?;
/// # std::fs::remove_dir_all(&directory)?;
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct XlsxWriter {
    path: PathBuf,
    work_directory: PathBuf,
    shared_strings: bool,
    date1904: bool,
    sheets: Vec<Sheet>,
    defined_names: Vec<(String, String)>,
    decimal_styles: Vec<u8>,
    strings: HashMap<String, usize>,
    string_order: Vec<String>,
    owned_directory: Option<PathBuf>,
}

impl XlsxWriter {
    /// A writer whose sheet parts land in `work_directory` as `sheet<N>.xml` (they stay after
    /// [`close`](Self::close)).
    pub fn new(path: impl Into<PathBuf>, work_directory: impl AsRef<Path>) -> Self {
        Self {
            path: path.into(),
            work_directory: work_directory.as_ref().to_path_buf(),
            shared_strings: false,
            date1904: false,
            sheets: Vec::new(),
            defined_names: Vec::new(),
            decimal_styles: Vec::new(),
            strings: HashMap::new(),
            string_order: Vec::new(),
            owned_directory: None,
        }
    }

    /// A writer with its own temp work directory (under `IMPORTS_TMP_PATH`), removed when
    /// [`close`](Self::close) runs.
    ///
    /// # Errors
    ///
    /// When the directory can't be made.
    pub fn temporary(path: impl Into<PathBuf>) -> io::Result<Self> {
        let directory = crate::support::temp::directory()?;
        let mut writer = Self::new(path, &directory);
        writer.owned_directory = Some(directory);
        Ok(writer)
    }

    /// Writes strings to a shared-strings part instead of inline.
    #[must_use]
    pub fn shared_strings(mut self, shared: bool) -> Self {
        self.shared_strings = shared;
        self
    }

    /// Uses the 1904 date system.
    #[must_use]
    pub fn date1904(mut self, date1904: bool) -> Self {
        self.date1904 = date1904;
        self
    }

    /// A workbook-level defined name, e.g. `define_name("Statuses", "Lists!$A$1:$A$3")`. The range
    /// is formula syntax: never pass user input.
    pub fn define_name(&mut self, name: impl Into<String>, range: impl Into<String>) {
        let name = name.into();
        let range = range.into();
        match self.defined_names.iter_mut().find(|(existing, _)| *existing == name) {
            Some(entry) => entry.1 = range,
            None => self.defined_names.push((name, range)),
        }
    }

    /// Streams one sheet. A date cell takes the column's format, else `date` (midnight) or
    /// `datetime`. The name is cleaned to Excel's rules (31 characters, no `[]:*?/\`) and made
    /// unique.
    ///
    /// # Errors
    ///
    /// When the part can't be written or a cell holds more than 32,767 characters.
    pub fn add_sheet<R, C>(&mut self, name: &str, rows: R, layout: &SheetLayout) -> io::Result<()>
    where
        R: IntoIterator<Item = C>,
        C: IntoIterator<Item = CellValue>,
    {
        let name = self.unique_name(name)?;
        let file = self.work_directory.join(format!("sheet{}.xml", self.sheets.len() + 1));
        let mut xml = XmlWriter::new(BufWriter::new(File::create(&file)?));
        xml.start_document()?;
        xml.start_element("worksheet")?;
        xml.attribute("xmlns", MAIN)?;
        xml.attribute("xmlns:r", RELATIONSHIPS)?;
        if layout.freeze_header {
            xml.start_element("sheetViews")?;
            xml.start_element("sheetView")?;
            xml.attribute("workbookViewId", "0")?;
            xml.start_element("pane")?;
            xml.attribute("ySplit", "1")?;
            xml.attribute("topLeftCell", "A2")?;
            xml.attribute("activePane", "bottomLeft")?;
            xml.attribute("state", "frozen")?;
            xml.end_element()?;
            xml.end_element()?;
            xml.end_element()?;
        }
        let columns: BTreeSet<usize> = layout.widths.keys().chain(layout.formats.keys()).copied().collect();
        if !columns.is_empty() {
            xml.start_element("cols")?;
            for column in columns {
                let position = (column + 1).to_string();
                xml.start_element("col")?;
                xml.attribute("min", &position)?;
                xml.attribute("max", &position)?;
                let width = layout.widths.get(&column).copied().unwrap_or(12.0);
                xml.attribute("width", &php_float_string(php_round(width, 2)))?;
                xml.attribute("customWidth", "1")?;
                if let Some(format) = layout.formats.get(&column) {
                    let style = self.format_style(*format);
                    xml.attribute("style", &style.to_string())?;
                }
                xml.end_element()?;
            }
            xml.end_element()?;
        }
        xml.start_element("sheetData")?;
        let mut number: u64 = 0;
        for cells in rows {
            number += 1;
            xml.start_element("row")?;
            xml.attribute("r", &number.to_string())?;
            for (index, value) in cells.into_iter().enumerate() {
                let style = if number == 1 && layout.bold_header {
                    STYLE_BOLD
                } else {
                    self.column_style(layout, index, &value)
                };
                let reference = format!("{}{number}", CellReference::letters(index));
                self.cell(&mut xml, &reference, value, style)?;
            }
            xml.end_element()?;
        }
        xml.end_element()?;
        Self::validations(&mut xml, layout)?;
        xml.end_element()?;
        xml.end_document()?;
        xml.into_inner().into_inner().map_err(io::IntoInnerError::into_error)?;
        self.sheets.push(Sheet {
            name,
            file,
            hidden: layout.hidden,
        });
        Ok(())
    }

    /// Writes the workbook (an empty `Sheet1` when no sheet was added).
    ///
    /// # Errors
    ///
    /// When a part can't be written.
    pub fn close(mut self) -> io::Result<()> {
        let result = self.finish();
        if let Some(directory) = self.owned_directory.take() {
            crate::support::temp::remove(&directory);
        }
        result
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.sheets.is_empty() {
            self.add_sheet("Sheet1", Vec::<Vec<CellValue>>::new(), &SheetLayout::default())?;
        }
        let mut zip = ZipWriter::new(File::create(&self.path)?);
        zip.add("[Content_Types].xml", Cursor::new(self.content_types()))?;
        zip.add("_rels/.rels", Cursor::new(Self::root_relationships()))?;
        zip.add(
            "docProps/app.xml",
            Cursor::new(format!("{DECLARATION}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\"><Application>Roundly Imports</Application></Properties>")),
        )?;
        zip.add(
            "docProps/core.xml",
            Cursor::new(format!("{DECLARATION}<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:creator>Roundly Imports</dc:creator></cp:coreProperties>")),
        )?;
        zip.add("xl/workbook.xml", Cursor::new(self.workbook()?))?;
        zip.add("xl/_rels/workbook.xml.rels", Cursor::new(self.workbook_relationships()))?;
        zip.add("xl/styles.xml", Cursor::new(self.styles()))?;
        if self.shared_strings {
            zip.add("xl/sharedStrings.xml", Cursor::new(self.shared_strings_xml()?))?;
        }
        for (position, sheet) in self.sheets.iter().enumerate() {
            zip.add(
                &format!("xl/worksheets/sheet{}.xml", position + 1),
                File::open(&sheet.file)?,
            )?;
        }
        zip.finish()
    }

    /// A date as an Excel serial day number (fractional for the time of day), from the wall-clock
    /// date and time: `1900-01-01` is `2` (no Lotus correction, like the PHP twin).
    #[must_use]
    pub fn serial(date: DateTime, date1904: bool) -> f64 {
        let epoch = if date1904 {
            jiff::civil::datetime(1904, 1, 1, 0, 0, 0, 0)
        } else {
            jiff::civil::datetime(1899, 12, 30, 0, 0, 0, 0)
        };
        let seconds = date.duration_since(epoch).as_secs();
        #[allow(clippy::cast_precision_loss)]
        let days = seconds as f64 / 86_400.0;
        php_round(days, 8)
    }

    fn cell<W: io::Write>(
        &mut self,
        xml: &mut XmlWriter<W>,
        reference: &str,
        value: CellValue,
        style: usize,
    ) -> io::Result<()> {
        if matches!(&value, CellValue::Empty) || matches!(&value, CellValue::Text(text) if text.is_empty()) {
            if style > 0 {
                xml.start_element("c")?;
                xml.attribute("r", reference)?;
                xml.attribute("s", &style.to_string())?;
                xml.end_element()?;
            }
            return Ok(());
        }
        xml.start_element("c")?;
        xml.attribute("r", reference)?;
        if style > 0 {
            xml.attribute("s", &style.to_string())?;
        }
        match value {
            CellValue::Text(text) => {
                let text = clean(&text)?;
                if self.shared_strings {
                    xml.attribute("t", "s")?;
                    let next = self.strings.len();
                    let index = *self.strings.entry(text.clone()).or_insert_with(|| {
                        self.string_order.push(text);
                        next
                    });
                    xml.write_element("v", &index.to_string())?;
                } else {
                    xml.attribute("t", "inlineStr")?;
                    xml.start_element("is")?;
                    xml.start_element("t")?;
                    xml.attribute("xml:space", "preserve")?;
                    xml.text(&text)?;
                    xml.end_element()?;
                    xml.end_element()?;
                }
            }
            CellValue::Bool(flag) => {
                xml.attribute("t", "b")?;
                xml.write_element("v", if flag { "1" } else { "0" })?;
            }
            CellValue::Date(date) => xml.write_element("v", &php_float_string(Self::serial(date, self.date1904)))?,
            CellValue::Int(number) => xml.write_element("v", &number.to_string())?,
            CellValue::Float(number) => xml.write_element("v", &fixed(number))?,
            CellValue::Empty => {}
        }
        xml.end_element()
    }

    fn column_style(&mut self, layout: &SheetLayout, column: usize, value: &CellValue) -> usize {
        if let CellValue::Date(date) = value {
            let format =
                layout
                    .formats
                    .get(&column)
                    .copied()
                    .unwrap_or(if date.time() == jiff::civil::Time::midnight() {
                        ColumnFormat::Date
                    } else {
                        ColumnFormat::DateTime
                    });
            return self.format_style(if format == ColumnFormat::Text {
                ColumnFormat::Date
            } else {
                format
            });
        }
        layout
            .formats
            .get(&column)
            .map_or(0, |format| self.format_style(*format))
    }

    fn format_style(&mut self, format: ColumnFormat) -> usize {
        match format {
            ColumnFormat::Text => STYLE_TEXT,
            ColumnFormat::Date => STYLE_DATE,
            ColumnFormat::DateTime => STYLE_DATETIME,
            ColumnFormat::Decimal(scale) => {
                let scale = scale.min(10);
                if let Some(position) = self.decimal_styles.iter().position(|existing| *existing == scale) {
                    return 5 + position;
                }
                self.decimal_styles.push(scale);
                4 + self.decimal_styles.len()
            }
        }
    }

    fn validations<W: io::Write>(xml: &mut XmlWriter<W>, layout: &SheetLayout) -> io::Result<()> {
        let columns: BTreeSet<usize> = layout.lists.keys().chain(layout.prompts.keys()).copied().collect();
        if columns.is_empty() || layout.validation_rows < 1 {
            return Ok(());
        }
        xml.start_element("dataValidations")?;
        xml.attribute("count", &columns.len().to_string())?;
        for column in columns {
            let letters = CellReference::letters(column);
            let list = layout.lists.get(&column);
            xml.start_element("dataValidation")?;
            if list.is_some() {
                xml.attribute("type", "list")?;
                xml.attribute("showErrorMessage", "1")?;
            }
            xml.attribute("allowBlank", "1")?;
            if let Some(message) = layout.prompts.get(&column) {
                xml.attribute("showInputMessage", "1")?;
                xml.attribute(
                    "promptTitle",
                    &clean(&message.title)?.chars().take(32).collect::<String>(),
                )?;
                xml.attribute("prompt", &clean(&message.prompt)?.chars().take(255).collect::<String>())?;
            }
            xml.attribute(
                "sqref",
                &format!("{letters}2:{letters}{}", u64::from(layout.validation_rows) + 1),
            )?;
            if let Some(list) = list {
                xml.write_element("formula1", list)?;
            }
            xml.end_element()?;
        }
        xml.end_element()
    }

    fn unique_name(&self, name: &str) -> io::Result<String> {
        let cleaned: String = clean(name)?
            .chars()
            .map(|character| {
                if matches!(character, '[' | ']' | ':' | '*' | '?' | '/' | '\\') {
                    '_'
                } else {
                    character
                }
            })
            .collect();
        let cleaned = cleaned.trim_matches(['\'', ' ']);
        let name: String = (if cleaned.is_empty() { "Sheet" } else { cleaned })
            .chars()
            .take(31)
            .collect();
        let taken: Vec<String> = self.sheets.iter().map(|sheet| sheet.name.to_lowercase()).collect();
        let mut candidate = name.clone();
        let mut suffix = 2_usize;
        while taken.contains(&candidate.to_lowercase()) {
            let keep = 31 - suffix.to_string().len() - 1;
            candidate = format!("{}_{suffix}", name.chars().take(keep).collect::<String>());
            suffix += 1;
        }
        Ok(candidate)
    }

    fn content_types(&self) -> String {
        let mut sheets = String::new();
        for position in 1..=self.sheets.len() {
            let _ = write!(
                sheets,
                "<Override PartName=\"/xl/worksheets/sheet{position}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
            );
        }
        let shared = if self.shared_strings {
            "<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>"
        } else {
            ""
        };
        format!(
            "{DECLARATION}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>{shared}<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/><Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>{sheets}</Types>"
        )
    }

    fn root_relationships() -> String {
        format!(
            "{DECLARATION}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/><Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties\" Target=\"docProps/app.xml\"/></Relationships>"
        )
    }

    fn workbook(&self) -> io::Result<Vec<u8>> {
        let mut xml = XmlWriter::new(Vec::new());
        xml.start_document()?;
        xml.start_element("workbook")?;
        xml.attribute("xmlns", MAIN)?;
        xml.attribute("xmlns:r", RELATIONSHIPS)?;
        xml.start_element("workbookPr")?;
        if self.date1904 {
            xml.attribute("date1904", "1")?;
        }
        xml.end_element()?;
        xml.start_element("sheets")?;
        for (position, sheet) in self.sheets.iter().enumerate() {
            xml.start_element("sheet")?;
            xml.attribute("name", &sheet.name)?;
            xml.attribute("sheetId", &(position + 1).to_string())?;
            if sheet.hidden {
                xml.attribute("state", "hidden")?;
            }
            xml.attribute("r:id", &format!("rId{}", position + 1))?;
            xml.end_element()?;
        }
        xml.end_element()?;
        if !self.defined_names.is_empty() {
            xml.start_element("definedNames")?;
            for (name, range) in &self.defined_names {
                xml.start_element("definedName")?;
                xml.attribute("name", name)?;
                xml.text(range)?;
                xml.end_element()?;
            }
            xml.end_element()?;
        }
        xml.end_element()?;
        xml.end_document()?;
        Ok(xml.into_inner())
    }

    fn workbook_relationships(&self) -> String {
        let mut relationships = String::new();
        let count = self.sheets.len();
        for position in 1..=count {
            let _ = write!(
                relationships,
                "<Relationship Id=\"rId{position}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{position}.xml\"/>"
            );
        }
        let _ = write!(
            relationships,
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>",
            count + 1
        );
        if self.shared_strings {
            let _ = write!(
                relationships,
                "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/>",
                count + 2
            );
        }
        format!(
            "{DECLARATION}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{relationships}</Relationships>"
        )
    }

    fn styles(&self) -> String {
        let mut number_formats = String::from(
            "<numFmt numFmtId=\"164\" formatCode=\"yyyy-mm-dd\"/><numFmt numFmtId=\"165\" formatCode=\"yyyy-mm-dd hh:mm\"/>",
        );
        let mut formats = String::from(
            "<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/><xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/><xf numFmtId=\"49\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/><xf numFmtId=\"164\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/><xf numFmtId=\"165\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>",
        );
        for (position, scale) in self.decimal_styles.iter().enumerate() {
            let id = 166 + position;
            let code = if *scale == 0 {
                "0".to_owned()
            } else {
                format!("0.{}", "0".repeat(usize::from(*scale)))
            };
            let _ = write!(number_formats, "<numFmt numFmtId=\"{id}\" formatCode=\"{code}\"/>");
            let _ = write!(
                formats,
                "<xf numFmtId=\"{id}\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>"
            );
        }
        let count = self.decimal_styles.len();
        format!(
            "{DECLARATION}<styleSheet xmlns=\"{MAIN}\"><numFmts count=\"{}\">{number_formats}</numFmts><fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font><font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs><cellXfs count=\"{}\">{formats}</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>",
            2 + count,
            5 + count
        )
    }

    fn shared_strings_xml(&self) -> io::Result<Vec<u8>> {
        let mut xml = XmlWriter::new(Vec::new());
        xml.start_document()?;
        xml.start_element("sst")?;
        xml.attribute("xmlns", MAIN)?;
        let count = self.string_order.len().to_string();
        xml.attribute("count", &count)?;
        xml.attribute("uniqueCount", &count)?;
        for string in &self.string_order {
            xml.start_element("si")?;
            xml.start_element("t")?;
            xml.attribute("xml:space", "preserve")?;
            xml.text(string)?;
            xml.end_element()?;
            xml.end_element()?;
        }
        xml.end_element()?;
        xml.end_document()?;
        Ok(xml.into_inner())
    }
}

impl Drop for XlsxWriter {
    fn drop(&mut self) {
        if let Some(directory) = self.owned_directory.take() {
            crate::support::temp::remove(&directory);
        }
    }
}

/// `rtrim(rtrim(sprintf('%.15F', $value), '0'), '.')`.
fn fixed(value: f64) -> String {
    let formatted = format!("{value:.15}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_owned()
}

/// Strips the characters XML 1.0 can't carry (C0 controls, U+FFFE, U+FFFF); refuses more than
/// 32,767 characters.
pub(crate) fn clean(value: &str) -> io::Result<String> {
    if value.chars().count() > 32_767 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "A cell holds more than 32,767 characters.",
        ));
    }
    Ok(value
        .chars()
        .filter(|character| {
            !matches!(
                *character,
                '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}'
            )
        })
        .collect())
}
