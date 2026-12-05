//! CSV: the streaming reader (PHP's `fgetcsv` semantics), the formula-safe writer, the delimiter
//! sniffer and the UTF-8 guard.

pub(crate) mod fgetcsv;

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::enums::RejectionReason;
use crate::error::FileRejection;
use crate::reading::{Cell, NumberedRow};

pub(crate) use fgetcsv::Records;

/// Old Mac CSVs end lines with a lone CR; mapped to LF byte for byte so offsets stay valid.
struct CrToLf<R>(R);

impl<R: Read> Read for CrToLf<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.0.read(buffer)?;
        for byte in &mut buffer[..read] {
            if *byte == b'\r' {
                *byte = b'\n';
            }
        }
        Ok(read)
    }
}

fn unreadable(_: io::Error) -> FileRejection {
    FileRejection::new(RejectionReason::Unreadable)
}

/// A streaming RFC 4180 reader: a UTF-8 BOM and an Excel `sep=` line skipped, CR-only files read
/// line by line. Row numbers are the records a spreadsheet would show (blank records count, but
/// are not yielded).
pub(crate) struct CsvReader {
    path: PathBuf,
    delimiter: Option<u8>,
    max_columns: u64,
    unescape_formula_prefix: bool,
    data_start: u64,
    hint: Option<u8>,
    cr_only: bool,
}

impl CsvReader {
    pub(crate) fn open(
        path: &Path,
        delimiter: Option<u8>,
        max_columns: u64,
        unescape_formula_prefix: bool,
    ) -> Result<Self, FileRejection> {
        let mut file = File::open(path).map_err(unreadable)?;
        let mut head = Vec::with_capacity(65_536);
        (&mut file).take(65_536).read_to_end(&mut head).map_err(unreadable)?;
        let mut start = if head.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
        let mut hint = None;
        let rest = &head[start..];
        // PHP's `/^sep=(.)(\r\n|\n|\r)/`: `.` is any byte but `\n`.
        if rest.len() >= 6 && rest.starts_with(b"sep=") && rest[4] != b'\n' {
            let line_end = match &rest[5..] {
                [b'\r', b'\n', ..] => Some(2),
                [b'\n' | b'\r', ..] => Some(1),
                _ => None,
            };
            if let Some(length) = line_end {
                hint = Some(rest[4]);
                start += 5 + length;
            }
        }
        let cr_only = head.contains(&b'\r') && !head.contains(&b'\n');
        Ok(Self {
            path: path.to_path_buf(),
            delimiter,
            max_columns,
            unescape_formula_prefix,
            data_start: start as u64,
            hint,
            cr_only,
        })
    }

    /// The delimiter an Excel `sep=` first line declares.
    pub(crate) fn hint(&self) -> Option<u8> {
        self.hint
    }

    /// The first bytes after any BOM and `sep=` line, for sniffing.
    pub(crate) fn sample(&self, bytes: u64) -> Result<Vec<u8>, FileRejection> {
        let mut file = File::open(&self.path).map_err(unreadable)?;
        file.seek(SeekFrom::Start(self.data_start)).map_err(unreadable)?;
        let mut sample = Vec::new();
        file.take(bytes.max(1)).read_to_end(&mut sample).map_err(unreadable)?;
        if self.cr_only {
            for byte in &mut sample {
                if *byte == b'\r' {
                    *byte = b'\n';
                }
            }
        }
        Ok(sample)
    }

    pub(crate) fn delimiter(&self) -> u8 {
        self.delimiter.or(self.hint).unwrap_or(b',')
    }

    /// The rows from the top, or from a stored offset with the row number it starts at.
    pub(crate) fn rows(&self, start: Option<(u64, u64)>) -> Result<CsvRows, FileRejection> {
        let mut file = File::open(&self.path).map_err(unreadable)?;
        let (offset, row) = start.filter(|(offset, _)| *offset > 0).unwrap_or((self.data_start, 1));
        file.seek(SeekFrom::Start(offset)).map_err(unreadable)?;
        let source: Box<dyn BufRead + Send> = if self.cr_only {
            Box::new(BufReader::new(CrToLf(file)))
        } else {
            Box::new(BufReader::new(file))
        };
        Ok(CsvRows {
            records: Records::new(source, self.delimiter(), offset),
            row: row - 1,
            max_columns: self.max_columns,
            unescape_formula_prefix: self.unescape_formula_prefix,
            last_offset: None,
        })
    }
}

/// The rows of one CSV pass.
pub(crate) struct CsvRows {
    records: Records<Box<dyn BufRead + Send>>,
    row: u64,
    max_columns: u64,
    unescape_formula_prefix: bool,
    last_offset: Option<u64>,
}

impl CsvRows {
    pub(crate) fn last_offset(&self) -> Option<u64> {
        self.last_offset
    }

    pub(crate) fn next_row(&mut self) -> Result<Option<NumberedRow>, FileRejection> {
        loop {
            let offset = self.records.offset();
            let Some(record) = self.records.next_record().map_err(unreadable)? else {
                return Ok(None);
            };
            self.row += 1;
            let cells = self.cells(record)?;
            if cells.is_empty() {
                continue;
            }
            self.last_offset = Some(offset);
            return Ok(Some((self.row, cells)));
        }
    }

    fn cells(&self, record: fgetcsv::Record) -> Result<Vec<Option<Cell>>, FileRejection> {
        let mut cells = Vec::with_capacity(record.len());
        let mut last: Option<usize> = None;
        for (index, value) in record.into_iter().enumerate() {
            let Some(mut value) = value.filter(|value| !value.is_empty()) else {
                cells.push(None);
                continue;
            };
            if self.unescape_formula_prefix
                && value.len() > 1
                && value[0] == b'\''
                && matches!(value[1], b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r')
            {
                value.remove(0);
            }
            // The file passed the UTF-8 guard; a lossy decode only ever sees valid text.
            cells.push(Some(Cell::Text(String::from_utf8_lossy(&value).into_owned())));
            last = Some(index);
        }
        let width = last.map_or(0, |last| last + 1);
        if width as u64 > self.max_columns {
            return Err(FileRejection::with(
                RejectionReason::TooManyColumns,
                &[("limit", &self.max_columns), ("actual", &width)],
            ));
        }
        cells.truncate(width);
        Ok(cells)
    }
}

/// Every CSV the package writes goes through here: a cell starting with `= + - @`, a tab or a CR
/// gets a leading `'` so a spreadsheet never runs it as a formula; a plain number is left alone.
pub(crate) struct CsvWriter {
    out: BufWriter<File>,
    delimiter: u8,
}

/// A value for [`CsvWriter::row`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CsvValue {
    Null,
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl From<&str> for CsvValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for CsvValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<Option<String>> for CsvValue {
    fn from(value: Option<String>) -> Self {
        value.map_or(Self::Null, Self::Text)
    }
}

impl CsvWriter {
    pub(crate) fn create(path: &Path, delimiter: u8, bom: bool) -> io::Result<Self> {
        let mut out = BufWriter::new(File::create(path)?);
        if bom {
            out.write_all(b"\xEF\xBB\xBF")?;
        }
        Ok(Self { out, delimiter })
    }

    /// `fputcsv($handle, $cells, $delimiter, '"', '', "\r\n")` of the neutralised cells.
    pub(crate) fn row(&mut self, cells: &[CsvValue]) -> io::Result<()> {
        let mut line = Vec::new();
        for (index, cell) in cells.iter().enumerate() {
            if index > 0 {
                line.push(self.delimiter);
            }
            let value = neutralise(cell);
            let bytes = value.as_bytes();
            let quote = bytes
                .iter()
                .any(|byte| *byte == self.delimiter || matches!(*byte, b'"' | b'\n' | b'\r' | b'\t' | b' '));
            if quote {
                line.push(b'"');
                for byte in bytes {
                    if *byte == b'"' {
                        line.push(b'"');
                    }
                    line.push(*byte);
                }
                line.push(b'"');
            } else {
                line.extend_from_slice(bytes);
            }
        }
        line.extend_from_slice(b"\r\n");
        self.out.write_all(&line)
    }

    pub(crate) fn close(mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// The text a cell is written as, with the formula guard.
pub(crate) fn neutralise(value: &CsvValue) -> String {
    let value = match value {
        CsvValue::Null => String::new(),
        CsvValue::Bool(flag) => if *flag { "TRUE" } else { "FALSE" }.to_owned(),
        CsvValue::Int(number) => number.to_string(),
        CsvValue::Float(number) => crate::values::strings::php_float_string(*number),
        CsvValue::Text(text) => text.clone(),
    };
    if value.is_empty() || is_plain_number(&value) {
        return value;
    }
    if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value
    }
}

/// `^-?\d+([.,]\d+)?$`.
fn is_plain_number(value: &str) -> bool {
    let body = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = match body.find(['.', ',']) {
        Some(at) => (&body[..at], Some(&body[at + 1..])),
        None => (body, None),
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    digits(whole) && fraction.is_none_or(digits)
}

/// Picks the delimiter whose parse of the first 20 records is the most consistent: the most
/// records sharing the modal field count, then the larger modal count, then the wider header row,
/// then config order. When every candidate yields one column, the first candidate.
pub(crate) fn sniff(sample: &[u8], candidates: &[u8]) -> u8 {
    let mut best = candidates.first().copied().unwrap_or(b',');
    let mut best_score = (0_usize, 0_usize, 0_usize);
    for candidate in candidates {
        let counts = field_counts(sample, *candidate);
        let Some(first) = counts.first().copied() else {
            continue;
        };
        // array_count_values + a stable arsort: the most frequent count, the earliest on a tie.
        let mut frequencies: Vec<(usize, usize)> = Vec::new();
        for count in &counts {
            match frequencies.iter_mut().find(|(value, _)| value == count) {
                Some(entry) => entry.1 += 1,
                None => frequencies.push((*count, 1)),
            }
        }
        let mut modal = frequencies[0];
        for entry in &frequencies {
            if entry.1 > modal.1 {
                modal = *entry;
            }
        }
        if modal.0 <= 1 {
            continue;
        }
        let score = (modal.1, modal.0, first);
        if score > best_score {
            best = *candidate;
            best_score = score;
        }
    }
    best
}

fn field_counts(sample: &[u8], delimiter: u8) -> Vec<usize> {
    let mut records = Records::new(sample, delimiter, 0);
    let mut counts = Vec::new();
    while counts.len() < 20 {
        match records.next_record() {
            Ok(Some(record)) => {
                if record.len() == 1 && record[0].is_none() {
                    continue;
                }
                counts.push(record.len());
            }
            _ => break,
        }
    }
    counts
}

/// A full streaming UTF-8 check, in 64 KB blocks with an incomplete trailing sequence carried into
/// the next. The first invalid byte rejects the file with its line and a guess at the encoding.
/// Whether the file starts with a UTF-8 BOM.
pub(crate) fn check_encoding(path: &Path) -> Result<bool, FileRejection> {
    const BLOCK: usize = 65_536;
    let mut file = File::open(path).map_err(unreadable)?;
    let mut bom = [0_u8; 3];
    let read = read_full(&mut file, &mut bom).map_err(unreadable)?;
    let has_bom = read == 3 && bom == *b"\xEF\xBB\xBF";
    let mut carry: Vec<u8> = if has_bom { Vec::new() } else { bom[..read].to_vec() };
    let mut lines = 0_usize;
    let mut block = vec![0_u8; BLOCK];
    let mut eof = false;
    while !eof {
        let read = read_full(&mut file, &mut block).map_err(unreadable)?;
        eof = read < BLOCK;
        let mut data = std::mem::take(&mut carry);
        data.extend_from_slice(&block[..read]);
        if !eof {
            let tail = incomplete_tail(&data);
            if tail > 0 {
                carry = data.split_off(data.len() - tail);
            }
        }
        if let Err(error) = std::str::from_utf8(&data) {
            let offset = error.valid_up_to();
            // A line count, done once per block; no byte-counting crate is in the dependency tree.
            #[allow(clippy::naive_bytecount)]
            let line = lines + data[..offset].iter().filter(|byte| **byte == b'\n').count() + 1;
            return Err(FileRejection::with(
                RejectionReason::NotUtf8,
                &[("line", &line), ("guess", &guess(&data))],
            ));
        }
        #[allow(clippy::naive_bytecount)]
        {
            lines += data.iter().filter(|byte| **byte == b'\n').count();
        }
    }
    if !carry.is_empty() && std::str::from_utf8(&carry).is_err() {
        return Err(FileRejection::with(
            RejectionReason::NotUtf8,
            &[("line", &(lines + 1)), ("guess", &guess(&carry))],
        ));
    }
    Ok(has_bom)
}

fn read_full(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..])? {
            0 => break,
            read => filled += read,
        }
    }
    Ok(filled)
}

fn incomplete_tail(data: &[u8]) -> usize {
    for back in 1..=data.len().min(3) {
        let byte = data[data.len() - back];
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let needed = if byte & 0xE0 == 0xC0 {
            2
        } else if byte & 0xF0 == 0xE0 {
            3
        } else if byte & 0xF8 == 0xF0 {
            4
        } else {
            1
        };
        return if needed > back { back } else { 0 };
    }
    0
}

fn guess(data: &[u8]) -> String {
    let key = if data
        .iter()
        .any(|byte| matches!(*byte, 0x8A | 0x8D | 0x8E | 0x9A | 0x9D | 0x9E))
    {
        "windows-1250"
    } else if data.iter().any(|byte| (0x80..=0x9F).contains(byte)) {
        "windows-1252"
    } else {
        "iso-8859"
    };
    package_toolkit_for_rust_laravel::translation::trans(&format!("imports::rejections.encodings.{key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_numbers_are_not_neutralised() {
        for value in ["-5", "1,5", "-1.25", "0"] {
            assert_eq!(neutralise(&CsvValue::from(value)), value);
        }
        assert_eq!(neutralise(&CsvValue::from("=1")), "'=1");
        assert_eq!(neutralise(&CsvValue::from("-x")), "'-x");
        assert_eq!(neutralise(&CsvValue::from("1e5")), "1e5");
        assert_eq!(neutralise(&CsvValue::Float(-0.0)), "-0");
    }

    #[test]
    fn a_line_break_is_never_a_sep_hint() {
        // PHP's `/^sep=(.)…/` has no `s` flag: `.` never matches `\n`.
        let open = |bytes: &[u8]| {
            let path = crate::goldens::temp("csv");
            std::fs::write(&path, bytes).unwrap_or_else(|_| panic!("write"));
            let reader = CsvReader::open(&path, None, 100, true).unwrap_or_else(|_| panic!("open"));
            let _ = std::fs::remove_file(path);
            (reader.hint(), reader.data_start)
        };
        assert_eq!(open(b"sep=\n\nName\n"), (None, 0));
        assert_eq!(open(b"sep=;\nName\n"), (Some(b';'), 6));
        assert_eq!(open(b"sep=\r\nName\n"), (Some(b'\r'), 6));
    }

    #[test]
    fn the_tail_of_a_cut_sequence_is_carried() {
        assert_eq!(incomplete_tail(b"ab\xC3"), 1);
        assert_eq!(incomplete_tail(b"ab\xE2\x82"), 2);
        assert_eq!(incomplete_tail(b"ab\xE2\x82\xAC"), 0);
        assert_eq!(incomplete_tail(b"abc"), 0);
    }
}
