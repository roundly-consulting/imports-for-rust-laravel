//! Hostile workbooks (the PHP twin's `XlsxReadingTest` security cases): a DOCTYPE in any parsed
//! part, external entities, parts that inflate past their caps, lying part sizes and oversized
//! sheets are all refused with a rejection, never a panic.

use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::enums::RejectionReason;
use crate::error::ImportsError;
use crate::goldens::{options, temp};
use crate::reading::{ReadOptions, SpreadsheetFile};
use crate::xlsx::{CellValue, SheetLayout, XlsxWriter};
use crate::zip::{ZipArchive, ZipWriter};

/// A shared-strings workbook: a `Name` header and `rows` laptops.
fn workbook(rows: usize) -> PathBuf {
    let path = temp("xlsx");
    let mut writer = XlsxWriter::temporary(&path)
        .unwrap_or_else(|_| panic!("writer"))
        .shared_strings(true);
    let data: Vec<Vec<CellValue>> = std::iter::once(vec![CellValue::from("Name")])
        .chain((0..rows).map(|index| vec![CellValue::from(format!("Laptop number {index}").as_str())]))
        .collect();
    writer
        .add_sheet("S", data, &SheetLayout::default())
        .unwrap_or_else(|_| panic!("sheet"));
    writer.close().unwrap_or_else(|_| panic!("close"));
    path
}

/// Every part of `path`, by name, in archive order.
fn parts(path: &Path) -> Vec<(String, Vec<u8>)> {
    let zip = ZipArchive::open(path, RejectionReason::MalformedSpreadsheet).unwrap_or_else(|_| panic!("zip"));
    zip.entries()
        .iter()
        .map(|entry| {
            let mut bytes = Vec::new();
            zip.reader(entry, None)
                .and_then(|mut reader| reader.read_to_end(&mut bytes))
                .unwrap_or_else(|_| panic!("part"));
            (entry.name.clone(), bytes)
        })
        .collect()
}

/// `path` rewritten with `patch` applied to every part.
fn rewrite(path: &Path, edit: impl Fn(&str, Vec<u8>) -> Vec<u8>) -> PathBuf {
    let target = temp("xlsx");
    let mut zip = ZipWriter::new(std::fs::File::create(&target).unwrap_or_else(|_| panic!("file")));
    for (name, bytes) in parts(path) {
        let bytes = edit(&name, bytes);
        zip.add(&name, bytes.as_slice()).unwrap_or_else(|_| panic!("add"));
    }
    zip.finish().unwrap_or_else(|_| panic!("finish"));
    target
}

/// The DOCTYPE `xlsxWithDoctypeIn()` inserts after the XML declaration.
fn with_doctype(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let Some(end) = text.find("?>") else {
        return bytes.to_vec();
    };
    let root: String = text[end + 2..]
        .trim_start()
        .trim_start_matches('<')
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    let doctype = format!("<!DOCTYPE {root} [<!ENTITY lol \"lol\"><!ENTITY xxe SYSTEM \"file:///etc/hosts\">]>");
    format!("{}{doctype}{}", &text[..end + 2], &text[end + 2..]).into_bytes()
}

fn read_all(path: &Path, options: ReadOptions) -> Result<Vec<String>, ImportsError> {
    let mut file = SpreadsheetFile::open(path, options)?;
    let mut out: Vec<String> = file.headers()?.into_iter().flatten().collect();
    let mut rows = file.rows()?;
    while let Some((_, cells)) = rows.next_row()? {
        out.extend(cells.iter().flatten().map(crate::reading::Cell::display));
    }
    Ok(out)
}

fn rejection(result: Result<Vec<String>, ImportsError>) -> RejectionReason {
    match result {
        Err(ImportsError::FileRejected(rejection)) => rejection.reason,
        other => panic!("not a rejection: {other:?}"),
    }
}

#[test]
fn a_doctype_in_any_parsed_part_is_rejected() {
    let base = workbook(1);
    for part in [
        "_rels/.rels",
        "xl/_rels/workbook.xml.rels",
        "xl/workbook.xml",
        "xl/styles.xml",
        "xl/sharedStrings.xml",
        "xl/worksheets/sheet1.xml",
    ] {
        let path = rewrite(
            &base,
            |name, bytes| {
                if name == part { with_doctype(&bytes) } else { bytes }
            },
        );
        assert_eq!(
            rejection(read_all(&path, options(20))),
            RejectionReason::MalformedSpreadsheet,
            "{part}"
        );
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(base);
}

#[test]
fn content_types_with_a_doctype_is_only_string_matched() {
    let base = workbook(1);
    let path = rewrite(&base, |name, bytes| {
        if name == "[Content_Types].xml" {
            with_doctype(&bytes)
        } else {
            bytes
        }
    });
    assert_eq!(
        read_all(&path, options(20)).unwrap_or_else(|error| panic!("{error}")),
        ["Name", "Laptop number 0"]
    );
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(base);
}

#[test]
fn an_external_entity_is_never_resolved() {
    let secret = temp("txt");
    std::fs::write(&secret, "TOP-SECRET-7f3a").unwrap_or_else(|_| panic!("secret"));
    let base = workbook(1);
    let path = rewrite(&base, |name, bytes| {
        if name != "xl/worksheets/sheet1.xml" {
            return bytes;
        }
        let text = String::from_utf8_lossy(&bytes).replacen(
            "?>",
            &format!(
                "?><!DOCTYPE worksheet [<!ENTITY xxe SYSTEM \"file://{}\">]>",
                secret.display()
            ),
            1,
        );
        text.replace("<v>0</v>", "<v>&xxe;</v>").into_bytes()
    });
    let result = read_all(&path, options(20));
    assert!(!format!("{result:?}").contains("TOP-SECRET"));
    assert_eq!(rejection(result), RejectionReason::MalformedSpreadsheet);
    for file in [path, base, secret] {
        let _ = std::fs::remove_file(file);
    }
}

#[test]
fn parts_that_together_inflate_past_max_inflated_are_rejected() {
    let path = workbook(300);
    let sizes: Vec<u64> = parts(&path)
        .iter()
        .filter(|(name, _)| name == "xl/worksheets/sheet1.xml" || name == "xl/sharedStrings.xml")
        .map(|(_, bytes)| bytes.len() as u64)
        .collect();
    let mut options = options(20);
    options.max_part_size = sizes.iter().copied().max().unwrap_or(0) + 1;
    options.max_inflated = sizes.iter().sum::<u64>() - 1;
    assert_eq!(rejection(read_all(&path, options)), RejectionReason::ZipTooLarge);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_part_over_its_declared_cap_is_rejected() {
    let path = workbook(400);
    let mut options = options(20);
    options.max_part_size = 4096;
    assert_eq!(rejection(read_all(&path, options)), RejectionReason::ZipTooLarge);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_lying_part_size_is_stopped_while_streaming() {
    let path = workbook(400);
    let mut bytes = std::fs::read(&path).unwrap_or_else(|_| panic!("read"));
    // Patch the sheet's declared size down in both headers: only the inflating count can tell.
    for (signature, name_length_at, name_at, size_at) in [
        (b"PK\x03\x04", 26_usize, 30_usize, 22_usize),
        (b"PK\x01\x02", 28, 46, 24),
    ] {
        let mut at = 0;
        while let Some(found) = bytes[at..].windows(4).position(|window| window == signature) {
            let start = at + found;
            let length = usize::from(u16::from_le_bytes([
                bytes[start + name_length_at],
                bytes[start + name_length_at + 1],
            ]));
            let name = &bytes[start + name_at..start + name_at + length];
            if name.windows(17).any(|window| window == b"worksheets/sheet1") {
                bytes[start + size_at..start + size_at + 4].copy_from_slice(&100_u32.to_le_bytes());
            }
            at = start + 1;
        }
    }
    let lying = temp("xlsx");
    std::fs::write(&lying, bytes).unwrap_or_else(|_| panic!("write"));
    let mut options = options(20);
    options.max_part_size = 4096;
    assert_eq!(rejection(read_all(&lying, options)), RejectionReason::ZipTooLarge);
    for file in [path, lying] {
        let _ = std::fs::remove_file(file);
    }
}

/// `sheet1.xml` with `extra` inserted right after its `<sheetData>` element closes.
fn with_in_sheet(path: &Path, extra: &str) -> PathBuf {
    rewrite(path, |name, bytes| {
        if name != "xl/worksheets/sheet1.xml" {
            return bytes;
        }
        String::from_utf8_lossy(&bytes)
            .replacen("</sheetData>", &format!("</sheetData>{extra}"), 1)
            .into_bytes()
    })
}

#[test]
fn nesting_past_libxml_depth_is_rejected() {
    let path = workbook(3);
    let fine = with_in_sheet(&path, &format!("{}{}", "<x>".repeat(200), "</x>".repeat(200)));
    assert!(read_all(&fine, options(20)).is_ok());
    let deep = with_in_sheet(&path, &format!("{}{}", "<x>".repeat(300), "</x>".repeat(300)));
    assert_eq!(
        rejection(read_all(&deep, options(20))),
        RejectionReason::MalformedSpreadsheet
    );
    for file in [path, fine, deep] {
        let _ = std::fs::remove_file(file);
    }
}

#[test]
fn a_part_compressed_past_the_ratio_cap_is_rejected() {
    // 8 MiB of whitespace deflates to a few KiB: a bomb, refused while it streams.
    let path = workbook(3);
    let bomb = with_in_sheet(&path, &" ".repeat(8 * 1024 * 1024));
    assert_eq!(rejection(read_all(&bomb, options(20))), RejectionReason::ZipTooLarge);
    // Under the size the ratio applies from, the same padding reads.
    let small = with_in_sheet(&path, &" ".repeat(512 * 1024));
    assert!(read_all(&small, options(20)).is_ok());
    for file in [path, bomb, small] {
        let _ = std::fs::remove_file(file);
    }
}

#[test]
fn a_part_with_a_non_ascii_capital_is_found() {
    let path = workbook(3);
    let target = temp("xlsx");
    let mut zip = ZipWriter::new(std::fs::File::create(&target).unwrap_or_else(|_| panic!("file")));
    for (name, bytes) in parts(&path) {
        let name = name.replace("worksheets/sheet1.xml", "worksheets/\u{dc}bersicht.xml");
        let bytes = String::from_utf8_lossy(&bytes)
            .replace("worksheets/sheet1.xml", "worksheets/\u{dc}bersicht.xml")
            .into_bytes();
        zip.add(&name, bytes.as_slice()).unwrap_or_else(|_| panic!("add"));
    }
    zip.finish().unwrap_or_else(|_| panic!("finish"));
    let rows = read_all(&target, options(20)).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(rows.len(), 4, "{rows:?}");
    for file in [path, target] {
        let _ = std::fs::remove_file(file);
    }
}

#[test]
fn a_huge_relationships_part_parses_in_linear_time() {
    let path = workbook(3);
    let extra = (0..200_000).fold(String::new(), |mut text, index| {
        let _ = write!(
            text,
            "<Relationship Id=\"rX{index}\" Type=\"http://x/custom\" Target=\"custom/{index}.xml\"/>"
        );
        text
    });
    let big = rewrite(&path, |name, bytes| {
        if name != "xl/_rels/workbook.xml.rels" {
            return bytes;
        }
        String::from_utf8_lossy(&bytes)
            .replacen("</Relationships>", &format!("{extra}</Relationships>"), 1)
            .into_bytes()
    });
    let started = std::time::Instant::now();
    assert!(read_all(&big, options(20)).is_ok());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    for file in [path, big] {
        let _ = std::fs::remove_file(file);
    }
}

#[test]
fn too_many_entries_and_too_many_rows_are_rejected() {
    let path = workbook(30);
    let mut few = options(20);
    few.max_entries = 2;
    assert_eq!(rejection(read_all(&path, few)), RejectionReason::MalformedSpreadsheet);
    let rows = ReadOptions::new(crate::definition::Limits::new(10_240, 10, 20, 32_767));
    let mut file = SpreadsheetFile::open(&path, rows).unwrap_or_else(|error| panic!("{error}"));
    let counted = file.count();
    assert!(
        matches!(&counted, Err(ImportsError::FileRejected(rejection)) if rejection.reason == RejectionReason::TooManyRows),
        "{counted:?}"
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_truncated_or_garbage_workbook_never_panics() {
    let path = workbook(50);
    let bytes = std::fs::read(&path).unwrap_or_else(|_| panic!("read"));
    let cut = temp("xlsx");
    for length in [4, 30, 100, bytes.len() / 2, bytes.len() - 30, bytes.len() - 1] {
        std::fs::write(&cut, &bytes[..length]).unwrap_or_else(|_| panic!("write"));
        // Any outcome but a panic is fine; a cut archive is a rejection.
        let _ = read_all(&cut, options(20));
    }
    let mut flipped = bytes.clone();
    for index in (0..flipped.len()).step_by(97) {
        flipped[index] ^= 0x5A;
    }
    std::fs::write(&cut, &flipped).unwrap_or_else(|_| panic!("write"));
    let _ = read_all(&cut, options(20));
    for file in [path, cut] {
        let _ = std::fs::remove_file(file);
    }
}
