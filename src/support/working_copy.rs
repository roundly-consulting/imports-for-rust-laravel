//! An XLSX sheet written once, at preview, as a UTF-8 CSV of raw cell values and types (`s` text,
//! `n` number, `b` boolean, `d` date, `e` error), the row number first. A deflated sheet can't be
//! seeked; this can: commit chunks jump straight to their stored offset (PHP `WorkingCopy`).

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use crate::csv::fgetcsv::Records;
use crate::reading::{Cell, NumberedRow};

/// The writer; offsets are the byte positions rows start at.
pub(crate) struct WorkingCopy {
    file: BufWriter<File>,
    offset: u64,
}

impl WorkingCopy {
    pub(crate) fn create(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: BufWriter::new(File::create(path)?),
            offset: 0,
        })
    }

    /// Writes one row; returns the offset it starts at.
    pub(crate) fn write(&mut self, number: u64, cells: &[Option<Cell>]) -> io::Result<u64> {
        let start = self.offset;
        let mut line = number.to_string();
        for cell in cells {
            line.push(',');
            line.push_str(&fputcsv_field(&encode(cell.as_ref())));
        }
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.offset += line.len() as u64;
        Ok(start)
    }

    pub(crate) fn close(mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// PHP `fputcsv` with `,`, `"` and no escape character: a field holding the delimiter, a quote, a
/// line break, a tab or a space is quoted, quotes doubled.
fn fputcsv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r', '\t', ' ']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn encode(cell: Option<&Cell>) -> String {
    match cell {
        None => String::new(),
        Some(Cell::Text(value)) => format!("s{value}"),
        Some(Cell::Number(value)) => format!("n{value}"),
        Some(Cell::Boolean(value)) => if *value { "b1" } else { "b0" }.to_owned(),
        Some(Cell::Date(date)) => format!("d{}", crate::values::dates::format_civil(*date, "Y-m-d H:i:s")),
        Some(Cell::Error(value)) => format!("e{value}"),
    }
}

fn decode(value: &[u8]) -> Option<Cell> {
    let (&kind, rest) = value.split_first()?;
    let rest = String::from_utf8_lossy(rest).into_owned();
    Some(match kind {
        b'n' => Cell::Number(rest),
        b'b' => Cell::Boolean(rest == "1"),
        b'd' => match jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", &rest) {
            Ok(date) => Cell::Date(date),
            Err(_) => Cell::Text(rest),
        },
        b'e' => Cell::Error(rest),
        _ => Cell::Text(rest),
    })
}

/// The rows from `offset`, lazily.
pub(crate) struct WorkingCopyRows {
    records: Records<BufReader<File>>,
}

impl WorkingCopyRows {
    pub(crate) fn open(path: &Path, offset: u64) -> io::Result<Self> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(offset))?;
        Ok(Self {
            records: Records::new(BufReader::new(file), b',', offset),
        })
    }

    pub(crate) fn next_row(&mut self) -> io::Result<Option<NumberedRow>> {
        while let Some(record) = self.records.next_record()? {
            let mut fields = record.into_iter();
            let Some(number) = fields
                .next()
                .flatten()
                .and_then(|number| String::from_utf8(number).ok())
                .and_then(|number| number.parse::<u64>().ok())
            else {
                continue;
            };
            let cells = fields.map(|value| value.and_then(|value| decode(&value))).collect();
            return Ok(Some((number, cells)));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_round_trip_from_an_offset() {
        let directory = crate::support::temp::TempDir::new().unwrap();
        let path = directory.path().join("working");
        let mut copy = WorkingCopy::create(&path).unwrap();
        let first = copy
            .write(
                2,
                &[Some(Cell::Text("a, \"b\"".into())), None, Some(Cell::Boolean(true))],
            )
            .unwrap();
        let date = jiff::civil::date(2026, 1, 15).at(9, 30, 0, 0);
        let second = copy
            .write(
                3,
                &[
                    Some(Cell::Number("1.5".into())),
                    Some(Cell::Date(date)),
                    Some(Cell::Error("#N/A".into())),
                ],
            )
            .unwrap();
        copy.close().unwrap();
        assert_eq!(first, 0);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "2,\"sa, \"\"b\"\"\",,b1\n3,n1.5,\"d2026-01-15 09:30:00\",e#N/A\n"
        );
        let mut rows = WorkingCopyRows::open(&path, second).unwrap();
        assert_eq!(
            rows.next_row().unwrap(),
            Some((
                3,
                vec![
                    Some(Cell::Number("1.5".into())),
                    Some(Cell::Date(date)),
                    Some(Cell::Error("#N/A".into()))
                ]
            ))
        );
        assert_eq!(rows.next_row().unwrap(), None);
    }
}
