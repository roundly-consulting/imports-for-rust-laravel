//! A streaming XLSX reader (the PHP twin's `Package`, `Relationships`, `Workbook`, `Styles`,
//! `SharedStrings`, `RichText` and `XlsxReader`). Only the parts a read needs are opened, straight
//! from the ZIP stream through the byte budget — never extracted; formulas are never evaluated
//! (the cached value is used); dates follow the workbook's date system as wall-clock time.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use jiff::tz::TimeZone;

use crate::enums::RejectionReason;
use crate::error::{FileRejection, ImportsError};
use crate::reading::{Cell, NumberedRow, ReadOptions, SheetInfo, SheetSelector};
use crate::values::numbers::{is_numeric, php_trim};
use crate::xlsx::support::{CellReference, NumberFormat, SerialDate};
use crate::xml::{Element, Event, XmlError, XmlReader};
use crate::zip::{ByteBudget, EntryCap, EntryReader, ZipArchive, inspect_workbook};

type PartReader = XmlReader<BufReader<EntryReader>>;

fn malformed() -> FileRejection {
    FileRejection::new(RejectionReason::MalformedSpreadsheet)
}

/// PHP's `(int)` of a string: leading whitespace, a sign, then digits; 0 when there are none.
pub(crate) fn php_int(value: &str) -> i64 {
    let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    let (negative, digits) = match value.as_bytes().first() {
        Some(b'-') => (true, &value[1..]),
        Some(b'+') => (false, &value[1..]),
        _ => (false, value),
    };
    let mut number: i64 = 0;
    for byte in digits.bytes().take_while(u8::is_ascii_digit) {
        number = match number
            .checked_mul(10)
            .and_then(|scaled| scaled.checked_add(i64::from(byte - b'0')))
        {
            Some(next) => next,
            None => return if negative { i64::MIN } else { i64::MAX },
        };
    }
    if negative { -number } else { number }
}

/// The highest compression ratio one part may inflate to. libxml2's node caps bound memory; this
/// bounds the work a small upload can cause. Real sheets stay far below it.
pub(crate) const MAX_RATIO: u64 = 500;
/// Parts that inflate to less than this skip the ratio check.
pub(crate) const RATIO_MIN_SIZE: u64 = 1_048_576;

/// The XLSX container: parts found by OPC name, case-insensitively.
pub(crate) struct Package {
    zip: ZipArchive,
    names: HashMap<String, usize>,
    budget: Arc<Mutex<ByteBudget>>,
}

impl Package {
    pub(crate) fn open(
        path: &Path,
        max_entries: u64,
        max_part_size: u64,
        max_inflated: u64,
    ) -> Result<Self, FileRejection> {
        let refuse = |_| malformed();
        let cap = EntryCap {
            max: max_entries,
            refuse: &refuse,
        };
        let zip = ZipArchive::open_capped(path, RejectionReason::MalformedSpreadsheet, Some(&cap))?;
        inspect_workbook(&zip, max_entries, max_part_size)?;
        let mut names = HashMap::new();
        for (index, entry) in zip.entries().iter().enumerate() {
            names.insert(Self::key(&entry.name), index);
        }
        Ok(Self {
            zip,
            names,
            budget: Arc::new(Mutex::new(ByteBudget::new(
                max_part_size,
                max_inflated,
                Some(MAX_RATIO),
                RATIO_MIN_SIZE,
            ))),
        })
    }

    fn key(part: &str) -> String {
        part.trim_start_matches('/').to_ascii_lowercase()
    }

    pub(crate) fn has(&self, part: &str) -> bool {
        self.names.contains_key(&Self::key(part))
    }

    /// A streaming XML reader over one part, `None` when the part doesn't exist.
    pub(crate) fn xml(&self, part: &str) -> Result<Option<PartReader>, FileRejection> {
        let Some(index) = self.names.get(&Self::key(part)) else {
            return Ok(None);
        };
        let entry = &self.zip.entries()[*index];
        let reader = self
            .zip
            .reader(entry, Some(Arc::clone(&self.budget)))
            .map_err(|_| malformed())?;
        Ok(Some(XmlReader::new(BufReader::with_capacity(32 * 1024, reader))))
    }

    /// One event, refusing a DOCTYPE and turning a parse error or a crossed byte cap into a
    /// rejection.
    pub(crate) fn read(&self, reader: &mut PartReader) -> Result<Option<Event>, FileRejection> {
        reader.next().map_err(|error| self.rejection(&error))
    }

    fn read_string(&self, reader: &mut PartReader) -> Result<String, FileRejection> {
        reader.read_string().map_err(|error| self.rejection(&error))
    }

    fn rejection(&self, error: &XmlError) -> FileRejection {
        let exceeded = self.budget.lock().is_ok_and(|budget| budget.exceeded);
        if exceeded {
            FileRejection::new(RejectionReason::ZipTooLarge)
        } else {
            if let XmlError::Io(io) = error {
                tracing::debug!(error = %io, "imports: an xlsx part could not be read");
            }
            malformed()
        }
    }
}

/// An OPC relationships part: id → (kind, target part).
#[derive(Default)]
struct Relationships {
    relationships: Vec<(String, String, String)>,
    /// Id → position in `relationships`.
    by_id: HashMap<String, usize>,
}

impl Relationships {
    fn of(package: &Package, source_part: &str) -> Result<Self, FileRejection> {
        let (folder, file) = source_part.rsplit_once('/').unwrap_or(("", source_part));
        let rels = format!(
            "{}_rels/{file}.rels",
            if folder.is_empty() {
                String::new()
            } else {
                format!("{folder}/")
            }
        );
        let Some(mut reader) = package.xml(&rels)? else {
            return Ok(Self::default());
        };
        let mut relationships: Vec<(String, String, String)> = Vec::new();
        let mut by_id: HashMap<String, usize> = HashMap::new();
        while let Some(event) = package.read(&mut reader)? {
            let Event::Start(element) = event else {
                continue;
            };
            if element.local != "Relationship" {
                continue;
            }
            let (Some(id), Some(kind), Some(target)) =
                (element.attr("Id"), element.attr("Type"), element.attr("Target"))
            else {
                continue;
            };
            if element.attr("TargetMode") == Some("External") {
                continue;
            }
            let entry = (id.to_owned(), Self::kind(kind), Self::resolve(folder, target));
            if let Some(existing) = by_id.get(&entry.0).and_then(|at| relationships.get_mut(*at)) {
                *existing = entry;
            } else {
                by_id.insert(entry.0.clone(), relationships.len());
                relationships.push(entry);
            }
        }
        Ok(Self { relationships, by_id })
    }

    fn target(&self, id: &str) -> Option<&str> {
        self.by_id
            .get(id)
            .and_then(|at| self.relationships.get(*at))
            .map(|entry| entry.2.as_str())
    }

    fn kind_of(&self, id: &str) -> Option<&str> {
        self.by_id
            .get(id)
            .and_then(|at| self.relationships.get(*at))
            .map(|entry| entry.1.as_str())
    }

    fn first_of_kind(&self, kind: &str) -> Option<String> {
        self.relationships
            .iter()
            .find(|entry| entry.1 == kind)
            .map(|entry| entry.2.clone())
    }

    fn kind(kind: &str) -> String {
        kind.rsplit_once('/').map_or(kind, |(_, last)| last).to_lowercase()
    }

    fn resolve(folder: &str, target: &str) -> String {
        let path = if let Some(absolute) = target.strip_prefix('/') {
            absolute.trim_start_matches('/').to_owned()
        } else if folder.is_empty() {
            target.to_owned()
        } else {
            format!("{folder}/{target}")
        };
        let mut parts: Vec<&str> = Vec::new();
        let path = path.replace('\\', "/");
        for segment in path.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        parts.join("/")
    }
}

struct SheetPart {
    name: String,
    visible: bool,
    part: String,
}

/// `workbook.xml` and its relationships.
struct Workbook {
    sheets: Vec<SheetPart>,
    date1904: bool,
    styles_part: Option<String>,
    shared_strings_part: Option<String>,
}

impl Workbook {
    fn read(package: &Package) -> Result<Self, FileRejection> {
        let root = Relationships::of(package, "")?;
        let workbook_part = root
            .first_of_kind("officedocument")
            .filter(|part| package.has(part))
            .ok_or_else(malformed)?;
        let relationships = Relationships::of(package, &workbook_part)?;
        let mut reader = package.xml(&workbook_part)?.ok_or_else(malformed)?;
        let mut sheets = Vec::new();
        let mut date1904 = false;
        while let Some(event) = package.read(&mut reader)? {
            let Event::Start(element) = event else {
                continue;
            };
            if element.local == "workbookPr" {
                let value = element.attr("date1904").unwrap_or_default().to_lowercase();
                date1904 = value == "1" || value == "true";
            } else if element.local == "sheet" {
                let name = element.attr("name").unwrap_or_default().to_owned();
                let state = element.attr("state").unwrap_or_default();
                let Some(id) = Self::relationship_id(&element) else {
                    continue;
                };
                if relationships.kind_of(id) != Some("worksheet") {
                    continue;
                }
                if let Some(part) = relationships.target(id).filter(|part| package.has(part)) {
                    sheets.push(SheetPart {
                        name,
                        visible: state.is_empty() || state == "visible",
                        part: part.to_owned(),
                    });
                }
            }
        }
        if sheets.is_empty() {
            return Err(malformed());
        }
        Ok(Self {
            sheets,
            date1904,
            styles_part: relationships.first_of_kind("styles"),
            shared_strings_part: relationships.first_of_kind("sharedstrings"),
        })
    }

    fn relationship_id(element: &Element) -> Option<&str> {
        element.attr_ns("id", "/relationships")
    }

    fn infos(&self) -> Vec<SheetInfo> {
        let mut visible = 0;
        self.sheets
            .iter()
            .map(|sheet| SheetInfo {
                name: sheet.name.clone(),
                index: sheet.visible.then(|| {
                    visible += 1;
                    visible
                }),
                visible: sheet.visible,
            })
            .collect()
    }

    fn names(&self) -> Vec<String> {
        self.sheets.iter().map(|sheet| sheet.name.clone()).collect()
    }

    /// Default = the first visible worksheet; a name matches exactly, then case-insensitively
    /// (hidden sheets too); a number is the 1-based position among the visible worksheets.
    fn select(&self, selector: Option<&SheetSelector>) -> Result<usize, ImportsError> {
        let visible: Vec<usize> = (0..self.sheets.len())
            .filter(|index| self.sheets[*index].visible)
            .collect();
        match selector {
            None => Ok(visible.first().copied().unwrap_or(0)),
            Some(SheetSelector::Position(position)) => usize::try_from(*position)
                .ok()
                .and_then(|position| position.checked_sub(1))
                .and_then(|position| visible.get(position).copied())
                .ok_or_else(|| ImportsError::SheetNotFound {
                    sheet: position.to_string(),
                    available: self.names(),
                }),
            Some(SheetSelector::Name(name)) => self
                .sheets
                .iter()
                .position(|sheet| sheet.name == *name)
                .or_else(|| {
                    let lower = name.to_lowercase();
                    self.sheets.iter().position(|sheet| sheet.name.to_lowercase() == lower)
                })
                .ok_or_else(|| ImportsError::SheetNotFound {
                    sheet: name.clone(),
                    available: self.names(),
                }),
        }
    }
}

/// Which cell styles carry a date or time number format.
#[derive(Default)]
struct Styles {
    style_formats: Vec<u32>,
    custom_formats: HashMap<u32, String>,
}

impl Styles {
    fn read(package: &Package, part: Option<&str>) -> Result<Self, FileRejection> {
        let Some(part) = part else {
            return Ok(Self::default());
        };
        let Some(mut reader) = package.xml(part)? else {
            return Ok(Self::default());
        };
        let mut styles = Self::default();
        let mut in_cell_xfs = false;
        while let Some(event) = package.read(&mut reader)? {
            match event {
                Event::End { local, .. } if local == "cellXfs" => in_cell_xfs = false,
                Event::Start(element) => match element.local.as_str() {
                    "numFmt" => {
                        if let (Some(id), Some(code)) = (element.attr("numFmtId"), element.attr("formatCode")) {
                            styles.custom_formats.insert(Self::id(id), code.to_owned());
                        }
                    }
                    "cellXfs" => in_cell_xfs = !element.empty,
                    "xf" if in_cell_xfs => styles.style_formats.push(element.attr("numFmtId").map_or(0, Self::id)),
                    _ => {}
                },
                _ => {}
            }
        }
        Ok(styles)
    }

    fn id(value: &str) -> u32 {
        u32::try_from(php_int(value)).unwrap_or(u32::MAX)
    }

    fn format(&self, style: i64) -> (u32, Option<&str>) {
        let id = usize::try_from(style)
            .ok()
            .and_then(|style| self.style_formats.get(style))
            .copied()
            .unwrap_or(0);
        (id, self.custom_formats.get(&id).map(String::as_str))
    }

    fn is_date(&self, style: i64) -> bool {
        let (id, code) = self.format(style);
        NumberFormat::is_date(id, code)
    }

    fn is_time_only(&self, style: i64) -> bool {
        let (id, code) = self.format(style);
        NumberFormat::is_time_only(id, code)
    }
}

/// Bytes spooled in memory up to a limit, then in a temp file.
struct Spool {
    memory: Vec<u8>,
    file: Option<(File, std::path::PathBuf)>,
    limit: usize,
    length: u64,
}

impl Spool {
    fn new(limit: usize) -> Self {
        Self {
            memory: Vec::new(),
            file: None,
            limit,
            length: 0,
        }
    }

    fn append(&mut self, bytes: &[u8]) -> std::io::Result<u64> {
        let offset = self.length;
        if self.file.is_none() && self.memory.len() + bytes.len() > self.limit {
            let directory = crate::support::temp::directory()?;
            let mut file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(directory.join("spool"))?;
            file.write_all(&self.memory)?;
            self.memory = Vec::new();
            self.file = Some((file, directory));
        }
        match &mut self.file {
            Some((file, _)) => {
                file.seek(SeekFrom::End(0))?;
                file.write_all(bytes)?;
            }
            None => self.memory.extend_from_slice(bytes),
        }
        self.length += bytes.len() as u64;
        Ok(offset)
    }

    fn read(&mut self, offset: u64, length: usize) -> std::io::Result<Vec<u8>> {
        if let Some((file, _)) = &mut self.file {
            file.seek(SeekFrom::Start(offset))?;
            let mut buffer = vec![0_u8; length];
            file.read_exact(&mut buffer)?;
            Ok(buffer)
        } else {
            let start = usize::try_from(offset).map_err(std::io::Error::other)?;
            self.memory
                .get(start..start + length)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| std::io::Error::other("spool"))
        }
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        if let Some((_, directory)) = self.file.take() {
            crate::support::temp::remove(&directory);
        }
    }
}

/// The shared-strings table, spooled instead of held in memory, behind a small LRU.
struct SharedStrings {
    data: Spool,
    index: Spool,
    count: u64,
    cache: HashMap<u64, (String, u64)>,
    recency: BTreeMap<u64, u64>,
    tick: u64,
}

impl SharedStrings {
    const CACHE: usize = 2048;

    fn read(package: &Package, part: Option<&str>, memory: usize) -> Result<Self, FileRejection> {
        let mut strings = Self {
            data: Spool::new(memory),
            index: Spool::new(memory),
            count: 0,
            cache: HashMap::new(),
            recency: BTreeMap::new(),
            tick: 0,
        };
        let Some(part) = part else {
            return Ok(strings);
        };
        let Some(mut reader) = package.xml(part)? else {
            return Ok(strings);
        };
        while let Some(event) = package.read(&mut reader)? {
            if let Event::Start(element) = event
                && element.local == "si"
            {
                let text = rich_text(package, &mut reader, &element)?;
                strings
                    .append(&text)
                    .map_err(|_| FileRejection::new(RejectionReason::Unreadable))?;
            }
        }
        Ok(strings)
    }

    fn append(&mut self, value: &str) -> std::io::Result<()> {
        let length = u32::try_from(value.len()).map_err(std::io::Error::other)?;
        let mut record = length.to_be_bytes().to_vec();
        record.extend_from_slice(value.as_bytes());
        let offset = self.data.append(&record)?;
        self.index.append(&offset.to_be_bytes())?;
        self.count += 1;
        Ok(())
    }

    fn get(&mut self, index: u64) -> Result<String, FileRejection> {
        self.tick += 1;
        if let Some((value, last)) = self.cache.get_mut(&index) {
            self.recency.remove(last);
            *last = self.tick;
            self.recency.insert(self.tick, index);
            return Ok(value.clone());
        }
        if index >= self.count {
            return Err(malformed());
        }
        let failed = |_| malformed();
        let offset = self.index.read(index * 8, 8).map_err(failed)?;
        let offset = u64::from_be_bytes(offset.try_into().map_err(|_| malformed())?);
        let length = self.data.read(offset, 4).map_err(failed)?;
        let length = u32::from_be_bytes(length.try_into().map_err(|_| malformed())?);
        let value = self.data.read(offset + 4, length as usize).map_err(failed)?;
        let value = String::from_utf8(value).map_err(|_| malformed())?;
        if self.cache.len() >= Self::CACHE
            && let Some((_, oldest)) = self.recency.pop_first()
        {
            self.cache.remove(&oldest);
        }
        self.cache.insert(index, (value.clone(), self.tick));
        self.recency.insert(self.tick, index);
        Ok(value)
    }
}

/// The text of a `<si>` or `<is>` (positioned on its start): plain `<t>` or every rich-text run's,
/// phonetic `<rPh>` runs skipped, `_xHHHH_` escapes decoded.
fn rich_text(package: &Package, reader: &mut PartReader, start: &Element) -> Result<String, FileRejection> {
    if start.empty {
        return Ok(String::new());
    }
    let depth = start.depth;
    let mut text = String::new();
    let mut in_text = false;
    let mut skip_until: Option<usize> = None;
    while let Some(event) = package.read(reader)? {
        match event {
            Event::End { depth: end, .. } if end == depth => break,
            Event::End { depth: end, ref local } => {
                if let Some(skip) = skip_until {
                    if end == skip {
                        skip_until = None;
                    }
                    continue;
                }
                if local == "t" {
                    in_text = false;
                }
            }
            Event::Start(element) => {
                if skip_until.is_some() {
                    continue;
                }
                if element.local == "rPh" && !element.empty {
                    skip_until = Some(element.depth);
                } else if element.local == "t" {
                    in_text = !element.empty;
                }
            }
            Event::Text(chunk) => {
                if skip_until.is_none() && in_text {
                    text.push_str(&chunk);
                }
            }
        }
    }
    Ok(decode(&text))
}

/// `_x000D_` is a carriage return, `_x005F_` a literal underscore.
pub(crate) fn decode(text: &str) -> String {
    if !text.contains("_x") {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut copied = 0;
    while at + 7 <= bytes.len() {
        if bytes[at] == b'_'
            && bytes[at + 1] == b'x'
            && bytes[at + 2..at + 6].iter().all(u8::is_ascii_hexdigit)
            && bytes[at + 6] == b'_'
        {
            out.push_str(&text[copied..at]);
            let code = u32::from_str_radix(&text[at + 2..at + 6], 16).unwrap_or(0);
            if let Some(character) = char::from_u32(code) {
                out.push(character);
            }
            at += 7;
            copied = at;
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// An XLSX file opened for reading.
pub(crate) struct XlsxReader {
    package: Package,
    workbook: Workbook,
    sheet: usize,
    options: ReadOptions,
    styles: Option<Styles>,
    strings: Option<SharedStrings>,
}

impl XlsxReader {
    pub(crate) fn open(path: &Path, options: &ReadOptions) -> Result<Self, ImportsError> {
        let package = Package::open(path, options.max_entries, options.max_part_size, options.max_inflated)?;
        let workbook = Workbook::read(&package)?;
        let sheet = workbook.select(options.sheet.as_ref())?;
        Ok(Self {
            package,
            workbook,
            sheet,
            options: options.clone(),
            styles: None,
            strings: None,
        })
    }

    pub(crate) fn sheets(&self) -> Vec<SheetInfo> {
        self.workbook.infos()
    }

    pub(crate) fn date1904(&self) -> bool {
        self.workbook.date1904
    }

    pub(crate) fn sheet_name(&self) -> String {
        self.workbook.sheets[self.sheet].name.clone()
    }

    /// The rows of the selected sheet.
    pub(crate) fn rows(&mut self) -> Result<XlsxRows<'_>, FileRejection> {
        if self.styles.is_none() {
            self.styles = Some(Styles::read(&self.package, self.workbook.styles_part.as_deref())?);
        }
        if self.strings.is_none() {
            let memory = usize::try_from(self.options.shared_strings_memory).unwrap_or(usize::MAX);
            self.strings = Some(SharedStrings::read(
                &self.package,
                self.workbook.shared_strings_part.as_deref(),
                memory,
            )?);
        }
        let reader = self
            .package
            .xml(&self.workbook.sheets[self.sheet].part)?
            .ok_or_else(malformed)?;
        Ok(XlsxRows {
            owner: self,
            reader,
            previous: 0,
            last_filled: 0,
        })
    }
}

/// One pass over a sheet's rows.
pub(crate) struct XlsxRows<'a> {
    owner: &'a mut XlsxReader,
    reader: PartReader,
    previous: u64,
    last_filled: u64,
}

impl XlsxRows<'_> {
    pub(crate) fn next_row(&mut self) -> Result<Option<NumberedRow>, FileRejection> {
        while let Some(event) = self.owner.package.read(&mut self.reader)? {
            let Event::Start(element) = event else {
                continue;
            };
            if element.local != "row" {
                continue;
            }
            let number = u64::try_from(php_int(element.attr("r").unwrap_or("0"))).unwrap_or(0);
            let number = if number > self.previous {
                number
            } else {
                self.previous + 1
            };
            self.previous = number;
            let cells = if element.empty {
                Vec::new()
            } else {
                self.cells(element.depth)?
            };
            if cells.is_empty() {
                continue;
            }
            if self.last_filled > 0 && number - self.last_filled - 1 > self.owner.options.max_blank_rows {
                return Err(FileRejection::with(
                    RejectionReason::DataAfterBlankRows,
                    &[("row", &number), ("limit", &self.owner.options.max_blank_rows)],
                ));
            }
            self.last_filled = number;
            return Ok(Some((number, cells)));
        }
        Ok(None)
    }

    fn cells(&mut self, depth: usize) -> Result<Vec<Option<Cell>>, FileRejection> {
        let mut cells: BTreeMap<usize, Cell> = BTreeMap::new();
        let mut column: i64 = -1;
        let columns = self.owner.options.limits.columns;
        while let Some(event) = self.owner.package.read(&mut self.reader)? {
            match event {
                Event::End { depth: end, .. } if end == depth => break,
                Event::Start(element) if element.local == "c" => {
                    column = element
                        .attr("r")
                        .and_then(CellReference::column)
                        .and_then(|index| i64::try_from(index).ok())
                        .unwrap_or(column + 1);
                    let Some(cell) = self.cell(&element)? else {
                        continue;
                    };
                    let index = usize::try_from(column).unwrap_or(0);
                    if index as u64 >= columns {
                        return Err(FileRejection::with(
                            RejectionReason::TooManyColumns,
                            &[("limit", &columns), ("actual", &(index + 1))],
                        ));
                    }
                    cells.insert(index, cell);
                }
                _ => {}
            }
        }
        let Some(last) = cells.keys().next_back().copied() else {
            return Ok(Vec::new());
        };
        Ok((0..=last).map(|index| cells.remove(&index)).collect())
    }

    fn cell(&mut self, element: &Element) -> Result<Option<Cell>, FileRejection> {
        let kind = element.attr("t").unwrap_or("n").to_owned();
        let style = php_int(element.attr("s").unwrap_or("0"));
        let mut value: Option<String> = None;
        let mut inline: Option<String> = None;
        if !element.empty {
            let depth = element.depth;
            while let Some(event) = self.owner.package.read(&mut self.reader)? {
                match event {
                    Event::End { depth: end, .. } if end == depth => break,
                    Event::Start(child) if child.local == "v" => {
                        value = Some(if child.empty {
                            String::new()
                        } else {
                            self.owner.package.read_string(&mut self.reader)?
                        });
                    }
                    Event::Start(child) if child.local == "is" => {
                        inline = Some(rich_text(&self.owner.package, &mut self.reader, &child)?);
                    }
                    _ => {}
                }
            }
        }
        let text = |value: Option<String>| value.filter(|value| !value.is_empty()).map(Cell::Text);
        Ok(match kind.as_str() {
            "s" => {
                let index = value
                    .as_deref()
                    .map(php_trim)
                    .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()));
                match index {
                    None => None,
                    Some(index) => {
                        let index = index.parse::<u64>().unwrap_or(u64::MAX);
                        let strings = self.owner.strings.as_mut().ok_or_else(malformed)?;
                        text(Some(strings.get(index)?))
                    }
                }
            }
            "inlineStr" => text(inline.or(value)),
            "str" => text(value.map(|value| decode(&value))),
            "b" => value
                .as_deref()
                .map(php_trim)
                .filter(|value| !value.is_empty())
                .map(|value| Cell::Boolean(value == "1" || value.eq_ignore_ascii_case("true"))),
            "e" => value.filter(|value| !value.is_empty()).map(Cell::Error),
            "d" => value.as_deref().and_then(|value| self.iso_date(value)),
            _ => value.as_deref().and_then(|value| self.number(value, style)),
        })
    }

    fn iso_date(&self, value: &str) -> Option<Cell> {
        let trimmed = php_trim(value);
        if trimmed.is_empty() {
            return None;
        }
        match parse_iso(strip_offset(trimmed), &self.owner.options.timezone) {
            Some(date) => Some(Cell::Date(date)),
            None => Some(Cell::Text(value.to_owned())),
        }
    }

    fn number(&self, value: &str, style: i64) -> Option<Cell> {
        let value = php_trim(value);
        if value.is_empty() {
            return None;
        }
        if !is_numeric(value) {
            return Some(Cell::Text(value.to_owned()));
        }
        let styles = self.owner.styles.as_ref();
        if style > 0
            && styles.is_some_and(|styles| styles.is_date(style))
            && let Some(date) = SerialDate::to_date(value, self.owner.workbook.date1904, &self.owner.options.timezone)
        {
            return Some(if styles.is_some_and(|styles| styles.is_time_only(style)) {
                Cell::Text(crate::values::dates::format_civil(date, "H:i:s"))
            } else {
                Cell::Date(date)
            });
        }
        Some(Cell::Number(value.to_owned()))
    }
}

/// Drops a trailing `Z` or `±hh:mm` / `±hhmm` offset: wall-clock time, never converted.
fn strip_offset(value: &str) -> &str {
    if let Some(stripped) = value.strip_suffix('Z') {
        return stripped;
    }
    let bytes = value.as_bytes();
    for length in [6, 5] {
        if bytes.len() >= length {
            let tail = &bytes[bytes.len() - length..];
            let sign = matches!(tail[0], b'+' | b'-');
            let digits: Vec<u8> = tail[1..].iter().copied().filter(|byte| *byte != b':').collect();
            let shaped = if length == 6 { tail[3] == b':' } else { true };
            if sign && shaped && digits.len() == 4 && digits.iter().all(u8::is_ascii_digit) {
                return &value[..value.len() - length];
            }
        }
    }
    value
}

/// An ISO 8601 date or date-time (`2026-01-15`, `2026-01-15T09:30`, `…:00`, `…:00.123`), what a
/// `t="d"` cell holds, as wall-clock time in `timezone`.
fn parse_iso(value: &str, timezone: &TimeZone) -> Option<jiff::civil::DateTime> {
    let datetime: jiff::civil::DateTime = if value.len() == 10 {
        value
            .parse::<jiff::civil::Date>()
            .ok()?
            .to_datetime(jiff::civil::Time::midnight())
    } else {
        value.replacen(' ', "T", 1).parse().ok()?
    };
    let datetime = datetime.with().subsec_nanosecond(0).build().ok()?;
    Some(crate::values::dates::wall(datetime, timezone))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_decode_like_php() {
        assert_eq!(decode("a_x000D_b_x0041_"), "a\rbA");
        assert_eq!(decode("_x005F_x000D_"), "_x000D_");
        assert_eq!(decode("plain"), "plain");
    }

    #[test]
    fn targets_resolve_like_opc() {
        assert_eq!(
            Relationships::resolve("xl", "worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            Relationships::resolve("xl", "/xl/worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            Relationships::resolve("xl/worksheets", "../sharedStrings.xml"),
            "xl/sharedStrings.xml"
        );
        assert_eq!(Relationships::resolve("", "xl/workbook.xml"), "xl/workbook.xml");
    }

    #[test]
    fn offsets_are_dropped() {
        assert_eq!(strip_offset("2026-01-15T09:30:00Z"), "2026-01-15T09:30:00");
        assert_eq!(strip_offset("2026-01-15T09:30:00+02:00"), "2026-01-15T09:30:00");
        assert_eq!(strip_offset("2026-01-15T09:30:00-0130"), "2026-01-15T09:30:00");
        assert_eq!(strip_offset("2026-01-15"), "2026-01-15");
        assert_eq!(php_int(" 12abc"), 12);
        assert_eq!(php_int("x"), 0);
    }
}
