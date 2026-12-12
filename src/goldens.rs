//! The PHP twin's contract fixtures (`tests/goldens/contract`, copied byte-identical by
//! `parity.sh`) for the readers, writers and value helpers, checked from inside the crate where
//! the `@internal` pieces live.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use jiff::civil::{DateTime, date};
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use crate::csv::{CsvValue, CsvWriter, neutralise, sniff};
use crate::definition::Limits;
use crate::error::ImportsError;
use crate::reading::{ReadOptions, SpreadsheetFile};
use crate::values::{dates, numbers, strings};
use crate::xlsx::support::NumberFormat;
use crate::xlsx::{CellReference, CellValue, ColumnFormat, InputMessage, SerialDate, SheetLayout, XlsxWriter};
use crate::zip::ZipArchive;

static LANG: laravel::embed::Embedded = laravel::embed!("resources/lang");

pub(crate) fn golden(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/goldens/contract")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

pub(crate) fn temp(extension: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let directory = std::env::temp_dir().join(format!("imports-goldens-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&directory);
    directory.join(format!("{}.{extension}", COUNTER.fetch_add(1, Ordering::Relaxed)))
}

pub(crate) fn register_translations() {
    package_toolkit_for_rust_laravel::translation::register(crate::NAMESPACE, &LANG);
}

/// Every part of a ZIP, in archive order, as `[name, content]`.
pub(crate) fn parts(path: &Path) -> Value {
    let zip =
        ZipArchive::open(path, crate::enums::RejectionReason::MalformedSpreadsheet).unwrap_or_else(|_| panic!("zip"));
    let mut out = Vec::new();
    for entry in zip.entries() {
        let mut content = String::new();
        zip.reader(entry, None)
            .and_then(|mut reader| reader.read_to_string(&mut content))
            .unwrap_or_else(|_| panic!("part"));
        out.push(json!([entry.name, content]));
    }
    Value::Array(out)
}

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unbase64(text: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text.as_str().unwrap_or_default())
        .unwrap_or_default()
}

pub(crate) fn options(columns: u64) -> ReadOptions {
    ReadOptions::new(Limits::new(10_240, 1000, columns, 32_767))
}

/// What `importsContractRows()` dumps.
pub(crate) fn rows(path: &Path, options: ReadOptions) -> Value {
    let read = || -> Result<Value, ImportsError> {
        let mut file = SpreadsheetFile::open(path, options)?;
        let headers = file.headers()?;
        let display = file.display_headers()?;
        let mut out = Vec::new();
        {
            let mut rows = file.rows()?;
            while let Some((number, cells)) = rows.next_row()? {
                let cells: Vec<Value> = cells
                    .iter()
                    .map(|cell| {
                        cell.as_ref()
                            .map_or(Value::Null, |cell| json!([cell.cell_type().as_str(), cell.display()]))
                    })
                    .collect();
                out.push(json!([number, cells]));
            }
        }
        Ok(json!({
            "headers": headers,
            "display_headers": display,
            "rows": out,
            "meta": {
                "format": file.format().as_str(),
                "delimiter": file.delimiter().map(String::from),
                "delimiter_source": file.delimiter_source().map(crate::enums::DelimiterSource::as_str),
                "encoding": file.encoding(),
                "date1904": file.date1904(),
                "sheet": file.sheet(),
                "sheets": file.sheets(),
            },
        }))
    };
    match read() {
        Ok(value) => value,
        Err(ImportsError::FileRejected(rejection)) => json!({"rejected": rejection.reason.as_str()}),
        Err(error) => panic!("unexpected {error}"),
    }
}

fn civil(text: &str) -> DateTime {
    if text.len() == 10 {
        text.parse::<jiff::civil::Date>()
            .unwrap_or(date(1970, 1, 1))
            .to_datetime(jiff::civil::Time::midnight())
    } else {
        text.replace(' ', "T")
            .parse()
            .unwrap_or(date(1970, 1, 1).to_datetime(jiff::civil::Time::midnight()))
    }
}

fn write(shared: bool, date1904: bool, build: impl FnOnce(&mut XlsxWriter)) -> Value {
    let path = temp("xlsx");
    let mut writer = XlsxWriter::temporary(&path)
        .unwrap_or_else(|_| panic!("writer"))
        .shared_strings(shared)
        .date1904(date1904);
    build(&mut writer);
    writer.close().unwrap_or_else(|error| panic!("close: {error}"));
    let parts = parts(&path);
    let _ = std::fs::remove_file(&path);
    parts
}

fn row(cells: Vec<CellValue>) -> Vec<CellValue> {
    cells
}

fn mixed() -> Vec<Vec<CellValue>> {
    vec![
        ["Name", "Count", "Price", "Active", "Born", "Seen", "Note"]
            .into_iter()
            .map(CellValue::from)
            .collect(),
        row(vec![
            "Ada & <Lovelace>".into(),
            3.into(),
            12.5.into(),
            true.into(),
            civil("2026-01-15 00:00:00").into(),
            civil("2026-01-15 09:30:15").into(),
            "Line 1\nLine 2\r\n\"quoted\" 'single'".into(),
        ]),
        row(vec![
            "=SUM(A1)".into(),
            (-7).into(),
            (0.1 + 0.2).into(),
            false.into(),
            civil("1900-03-01").into(),
            civil("1999-12-31 23:59:59").into(),
            "tab\there".into(),
        ]),
        row(vec![
            "+1".into(),
            0.into(),
            1.0e-7.into(),
            CellValue::Empty,
            CellValue::Empty,
            CellValue::Empty,
            "".into(),
        ]),
        row(vec![
            "@x".into(),
            i64::MAX.into(),
            123_456_789.125.into(),
            true.into(),
            CellValue::Empty,
            CellValue::Empty,
            "ctrl\u{1}\u{2}\u{b}gone\u{1f}".into(),
        ]),
        row(vec![
            "Žltý kôň ľúbi ťavu".into(),
            1.into(),
            (-0.5).into(),
            false.into(),
            CellValue::Empty,
            CellValue::Empty,
            "日本語 ✓ 😀".into(),
        ]),
        row(vec![
            "-1".into(),
            "0042".into(),
            "1e5".into(),
            "TRUE".into(),
            CellValue::Empty,
            CellValue::Empty,
            "]]> & &amp;".into(),
        ]),
    ]
}

// One walk over the golden, workbook by workbook.
#[allow(clippy::too_many_lines)]
#[test]
fn the_xlsx_writer_matches_the_contract() {
    let expected = golden("xlsx-writer.json");
    let mut workbooks = serde_json::Map::new();
    workbooks.insert(
        "inline".into(),
        write(false, false, |writer| {
            writer
                .add_sheet("Data", mixed(), &SheetLayout::default())
                .unwrap_or_else(|_| panic!("sheet"));
        }),
    );
    workbooks.insert(
        "shared".into(),
        write(true, false, |writer| {
            let mut rows = mixed();
            rows.push(vec![
                "Name".into(),
                "Name".into(),
                "123".into(),
                123.into(),
                "0042".into(),
            ]);
            writer
                .add_sheet("Data", rows, &SheetLayout::default())
                .unwrap_or_else(|_| panic!("sheet"));
        }),
    );
    workbooks.insert(
        "date1904".into(),
        write(false, true, |writer| {
            writer
                .add_sheet(
                    "Dates",
                    [vec![
                        CellValue::from(civil("1904-01-01")),
                        civil("2026-06-30 12:00:00").into(),
                    ]],
                    &SheetLayout::default(),
                )
                .unwrap_or_else(|_| panic!("sheet"));
        }),
    );
    workbooks.insert(
        "layout".into(),
        write(false, false, |writer| {
            writer.define_name("_imports_status", "Lists!$A$1:$A$3");
            writer.define_name("Weird & \"name\"", "Lists!$B$1:$B$2");
            let layout = SheetLayout {
                bold_header: true,
                freeze_header: true,
                widths: BTreeMap::from([(0, 15.0), (1, 10.555), (4, 12.0), (6, 61.0)]),
                formats: BTreeMap::from([
                    (0, ColumnFormat::Text),
                    (1, ColumnFormat::Decimal(2)),
                    (2, ColumnFormat::Date),
                    (3, ColumnFormat::DateTime),
                    (5, ColumnFormat::Decimal(0)),
                    (6, ColumnFormat::Decimal(12)),
                ]),
                lists: BTreeMap::from([(4, "_imports_status".to_owned()), (5, "\"Yes,No\"".to_owned())]),
                prompts: BTreeMap::from([
                    (
                        0,
                        InputMessage::new(
                            "Asset tag — povinné",
                            "Jedinečné inventárne číslo, napr. \"AST-0042\" & <iné>",
                        ),
                    ),
                    (1, InputMessage::new("T".repeat(40), "p".repeat(300))),
                    (6, InputMessage::new("Tab\there", "New\nline\rcarriage")),
                ]),
                validation_rows: 100,
                hidden: false,
            };
            let rows = vec![
                ["Asset tag *", "Price", "Bought", "Seen", "Status", "Owner", "Code"]
                    .into_iter()
                    .map(CellValue::from)
                    .collect::<Vec<_>>(),
                vec![
                    "AST-1".into(),
                    1299.5.into(),
                    civil("2026-01-15").into(),
                    civil("2026-01-15 08:00").into(),
                    "active".into(),
                    "Jane".into(),
                    "007".into(),
                ],
            ];
            writer
                .add_sheet("Assets", rows, &layout)
                .unwrap_or_else(|_| panic!("sheet"));
            let hidden = SheetLayout {
                hidden: true,
                ..SheetLayout::default()
            };
            let lists = vec![
                vec![CellValue::from("active"), "Yes".into()],
                vec!["retired".into(), "No".into()],
                vec!["repair".into()],
            ];
            writer
                .add_sheet("Lists", lists, &hidden)
                .unwrap_or_else(|_| panic!("sheet"));
            let notes = SheetLayout {
                formats: BTreeMap::from([(0, ColumnFormat::Text), (1, ColumnFormat::Decimal(2))]),
                ..SheetLayout::default()
            };
            writer
                .add_sheet(
                    "Notes",
                    [vec![
                        CellValue::from(civil("2026-02-03")),
                        civil("2026-02-03 04:05:06").into(),
                    ]],
                    &notes,
                )
                .unwrap_or_else(|_| panic!("sheet"));
        }),
    );
    workbooks.insert(
        "names".into(),
        write(false, false, |writer| {
            for name in [
                "Data",
                "data",
                "DATA",
                "Bad[]:*?/\\name",
                "'quoted'",
                "",
                "A very long sheet name that goes past thirty-one",
                "A very long sheet name that goes past thirty-one",
                "Čučoriedky a ďatelina ľúbia ťavy",
            ] {
                writer
                    .add_sheet(name, [vec![CellValue::from("x")]], &SheetLayout::default())
                    .unwrap_or_else(|_| panic!("sheet"));
            }
        }),
    );
    workbooks.insert("empty".into(), write(false, false, |_| {}));
    for (name, parts) in &workbooks {
        let want = &expected["workbooks"][name];
        let (Some(got), Some(want)) = (parts.as_array(), want.as_array()) else {
            panic!("{name}: no parts");
        };
        assert_eq!(got.len(), want.len(), "{name}: part count");
        for (got, want) in got.iter().zip(want) {
            assert_eq!(got, want, "{name}: part {}", want[0]);
        }
    }
    for entry in expected["serials"].as_array().into_iter().flatten() {
        let date = civil(entry[0].as_str().unwrap_or_default());
        assert_eq!(Some(XlsxWriter::serial(date, false)), entry[1].as_f64(), "{entry}");
        assert_eq!(Some(XlsxWriter::serial(date, true)), entry[2].as_f64(), "{entry}");
    }
}

fn csv_value(value: &Value) -> CsvValue {
    match value {
        Value::Bool(flag) => CsvValue::Bool(*flag),
        Value::Number(number) if number.is_i64() => CsvValue::Int(number.as_i64().unwrap_or(0)),
        Value::Number(number) => CsvValue::Float(number.as_f64().unwrap_or(0.0)),
        Value::String(text) => CsvValue::Text(text.clone()),
        Value::Null | Value::Array(_) | Value::Object(_) => CsvValue::Null,
    }
}

// One walk over the golden, section by section.
#[allow(clippy::too_many_lines)]
#[test]
fn the_csv_reader_and_writer_match_the_contract() {
    register_translations();
    let expected = golden("csv.json");
    let cases: Vec<(&str, u8, bool, Vec<Vec<CsvValue>>)> = vec![
        (
            "plain",
            b',',
            true,
            vec![vec!["Name".into(), "Note".into()], vec!["Ada".into(), "x".into()]],
        ),
        (
            "quoting",
            b',',
            false,
            vec![vec![
                "a,b".into(),
                "say \"hi\"".into(),
                "multi\nline".into(),
                "cr\rreturn".into(),
                "tab\tin".into(),
                "space in".into(),
                " lead".into(),
                "trail ".into(),
                "".into(),
                CsvValue::Null,
                CsvValue::Bool(true),
                CsvValue::Bool(false),
                CsvValue::Int(3),
                CsvValue::Float(2.5),
                CsvValue::Float(-0.0),
            ]],
        ),
        (
            "semicolon",
            b';',
            true,
            vec![
                ["a;b", "a,b", "1,5", "-5", "-5,25", "1.000,5"]
                    .into_iter()
                    .map(CsvValue::from)
                    .collect(),
            ],
        ),
        (
            "formulas",
            b',',
            false,
            vec![
                [
                    "=SUM(A1)", "+1", "-1", "@x", "\tx", "\rx", "-", "=", "'quoted", "-1.5", "-1,5", "1e5", "-1e5",
                    "1.2.3", "--1",
                ]
                .into_iter()
                .map(CsvValue::from)
                .collect(),
            ],
        ),
        (
            "unicode",
            b';',
            true,
            vec![["Žltý kôň", "日本語", "😀"].into_iter().map(CsvValue::from).collect()],
        ),
    ];
    for (name, delimiter, bom, rows) in cases {
        let path = temp("csv");
        let mut writer = CsvWriter::create(&path, delimiter, bom).unwrap_or_else(|_| panic!("csv"));
        for row in &rows {
            writer.row(row).unwrap_or_else(|_| panic!("row"));
        }
        writer.close().unwrap_or_else(|_| panic!("close"));
        let written = std::fs::read(&path).unwrap_or_default();
        assert_eq!(
            base64(&written),
            expected["writes"][name]["base64"].as_str().unwrap_or_default(),
            "write {name}"
        );
        let _ = std::fs::remove_file(&path);
    }
    for entry in expected["neutralised"].as_array().into_iter().flatten() {
        assert_eq!(
            Some(neutralise(&csv_value(&entry[0])).as_str()),
            entry[1].as_str(),
            "{entry}"
        );
    }
    let reads = expected["reads"].as_object().unwrap_or_else(|| panic!("reads"));
    for (name, case) in reads {
        let path = temp("csv");
        std::fs::write(&path, unbase64(&case["base64"])).unwrap_or_else(|_| panic!("write"));
        let columns = if name == "too_many_columns" { 3 } else { 100 };
        assert_eq!(rows(&path, options(columns)), case["read"], "read {name}");
        let _ = std::fs::remove_file(&path);
    }
    for entry in expected["sniffs"].as_array().into_iter().flatten() {
        let sample = entry[0].as_str().unwrap_or_default();
        assert_eq!(
            Some(char::from(sniff(sample.as_bytes(), b",;")).to_string().as_str()),
            entry[1].as_str(),
            "{entry}"
        );
    }
}

#[test]
fn the_xlsx_reader_matches_the_contract() {
    register_translations();
    let expected = golden("xlsx-reader.json");
    for (name, case) in expected.as_object().unwrap_or_else(|| panic!("cases")) {
        let path = temp("xlsx");
        std::fs::write(&path, unbase64(&case["base64"])).unwrap_or_else(|_| panic!("write"));
        let options = match name.as_str() {
            "blank_gap" => ReadOptions {
                max_blank_rows: 5,
                ..options(100)
            },
            "header_row_3" => options(100).header_row(3),
            "shared" => options(100).sheet("Data"),
            "types" => options(100).timezone(TimeZone::get("Europe/Bratislava").unwrap_or(TimeZone::UTC)),
            _ => options(100),
        };
        assert_eq!(rows(&path, options), case["read"], "read {name}");
        let _ = std::fs::remove_file(&path);
    }
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

#[test]
fn the_value_helpers_match_the_contract() {
    let expected = golden("values.json");
    let list = |key: &str| expected[key].as_array().cloned().unwrap_or_default();
    for entry in list("plain") {
        assert_eq!(
            optional(numbers::plain(entry[0].as_str().unwrap_or_default())),
            entry[1],
            "plain {entry}"
        );
    }
    for entry in list("parse") {
        let text = entry[0].as_str().unwrap_or_default();
        assert_eq!(optional(numbers::parse(text, "en")), entry[1], "parse en {entry}");
        assert_eq!(optional(numbers::parse(text, "sk")), entry[2], "parse sk {entry}");
    }
    for entry in list("round") {
        let scale = usize::try_from(entry[1].as_u64().unwrap_or(0)).unwrap_or(0);
        assert_eq!(
            Some(numbers::round(entry[0].as_str().unwrap_or_default(), scale).as_str()),
            entry[2].as_str(),
            "round {entry}"
        );
    }
    for entry in list("similar") {
        let (similar, percent) = strings::similar_text(
            entry[0].as_str().unwrap_or_default(),
            entry[1].as_str().unwrap_or_default(),
        );
        assert_eq!(Some(similar as u64), entry[2].as_u64(), "similar {entry}");
        assert_eq!(
            Some(strings::php_round(percent / 100.0, 4)),
            entry[3].as_f64(),
            "similar % {entry}"
        );
    }
    for entry in list("references") {
        let reference = entry[0].as_str().unwrap_or_default();
        assert_eq!(
            CellReference::column(reference).map(|column| column as u64),
            entry[1].as_u64(),
            "column {entry}"
        );
        assert_eq!(CellReference::row(reference), entry[2].as_u64(), "row {entry}");
    }
    for entry in list("letters") {
        let index = usize::try_from(entry[0].as_u64().unwrap_or(0)).unwrap_or(0);
        assert_eq!(
            Some(CellReference::letters(index).as_str()),
            entry[1].as_str(),
            "letters {entry}"
        );
    }
    for entry in list("formats") {
        let id = u32::try_from(entry[0].as_u64().unwrap_or(0)).unwrap_or(0);
        let code = entry[1].as_str();
        assert_eq!(
            Some(NumberFormat::is_date(id, code)),
            entry[2].as_bool(),
            "is_date {entry}"
        );
        assert_eq!(
            Some(NumberFormat::is_time_only(id, code)),
            entry[3].as_bool(),
            "is_time_only {entry}"
        );
    }
    let bratislava = TimeZone::get("Europe/Bratislava").unwrap_or(TimeZone::UTC);
    for entry in list("serials") {
        let serial = entry[0].as_str().unwrap_or_default();
        let format = |zone: &TimeZone, date1904| {
            SerialDate::to_date(serial, date1904, zone).map(|date| dates::format_civil(date, "Y-m-d H:i:s"))
        };
        assert_eq!(optional(format(&bratislava, false)), entry[1], "serial {entry}");
        assert_eq!(optional(format(&TimeZone::UTC, true)), entry[2], "serial 1904 {entry}");
    }
    for entry in list("slugs") {
        let label = entry[0].as_str().unwrap_or_default();
        assert_eq!(Some(strings::slug(label).as_str()), entry[1].as_str(), "slug {entry}");
        assert_eq!(
            Some(strings::limit(label, 4).as_str()),
            entry[2].as_str(),
            "limit {entry}"
        );
    }
}

#[test]
fn the_header_normaliser_matches_the_contract() {
    for entry in golden("values.json")["headers"].as_array().cloned().unwrap_or_default() {
        assert_eq!(
            Some(crate::mapping::normalize_header(entry[0].as_str()).as_str()),
            entry[1].as_str(),
            "header {entry}"
        );
    }
}

#[test]
fn the_cell_normaliser_matches_the_contract() {
    use crate::definition::{Field, FieldValue, Label};
    use crate::pipeline::normalizer::CellNormalizer;
    use crate::reading::Cell;

    register_translations();
    let formats = |list: &[&str]| list.iter().map(|format| (*format).to_owned()).collect::<Vec<_>>();
    let dates = formats(&["Y-m-d", "d.m.Y", "j.n.Y", "j. n. Y"]);
    let datetimes = formats(&["Y-m-d H:i:s", "Y-m-d H:i", "d.m.Y H:i", "j.n.Y H:i"]);
    let locales = vec!["en".to_owned(), "sk".to_owned()];
    let bratislava = TimeZone::get("Europe/Bratislava").unwrap_or(TimeZone::UTC);
    let slovak = CellNormalizer::new(
        "sk",
        bratislava.clone(),
        20,
        dates.clone(),
        datetimes.clone(),
        false,
        locales.clone(),
    );
    let english = CellNormalizer::new("en", TimeZone::UTC, 20, dates, datetimes, true, locales);
    let fields: Vec<(&str, Field)> = vec![
        ("text", Field::text("t")),
        ("integer", Field::integer("i")),
        ("decimal", Field::decimal("d", 2)),
        (
            "boolean",
            Field::boolean("b").true_values(["ok"]).false_values(["nope"]),
        ),
        ("date", Field::date("dt").formats(["m/d/Y"])),
        ("datetime", Field::datetime("dtt")),
        ("email", Field::email("e")),
        (
            "choice",
            Field::choice("c").options([
                ("active", Label::from([("en", "Active"), ("sk", "Aktívny")])),
                ("01", Label::from("Code one")),
                ("x", Label::from("Ex")),
            ]),
        ),
        ("defaulted", Field::text("df").default("fallback")),
    ];
    let entries = golden("values.json")["normalized"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut checked = 0;
    for entry in entries {
        let (Some(kind), Some(cell_kind), Some(raw), Some(locale)) = (
            entry[0].as_str(),
            entry[1].as_str(),
            entry[2].as_str(),
            entry[3].as_str(),
        ) else {
            panic!("a malformed entry {entry}");
        };
        let field = &fields
            .iter()
            .find(|(name, _)| *name == kind)
            .map_or_else(|| panic!("{kind}"), |(_, field)| field.clone());
        let cell = match cell_kind {
            "text" => Cell::Text(raw.to_owned()),
            "number" => Cell::Number(raw.to_owned()),
            "boolean" => Cell::Boolean(raw == "TRUE"),
            "date" => Cell::Date(civil(raw)),
            _ => Cell::Error(raw.to_owned()),
        };
        let normalizer = if locale == "sk" { &slovak } else { &english };
        let coerced = normalizer.normalize(field, Some(&cell));
        assert_eq!(coerced.error.as_deref(), entry[4].as_str(), "error {entry}");
        let params: serde_json::Map<String, Value> = coerced.params.iter().cloned().collect();
        let expected_params = entry[5].as_object().cloned().unwrap_or_default();
        assert_eq!(params, expected_params, "params {entry}");
        let actual = match &coerced.value {
            None => Value::Null,
            Some(FieldValue::Text(text) | FieldValue::Decimal(text)) => Value::String(text.clone()),
            Some(FieldValue::Int(number)) => json!(number),
            Some(FieldValue::Bool(flag)) => json!(flag),
            Some(FieldValue::Float(number)) => json!(number),
            // A date is the calendar day: PHP's Carbon also names the session zone.
            Some(FieldValue::Date(day)) => {
                let zone = if locale == "sk" { "Europe/Bratislava" } else { "UTC" };
                Value::String(format!("{} 00:00:00 {zone}", day.strftime("%Y-%m-%d")))
            }
            Some(FieldValue::DateTime(instant)) => Value::String(format!(
                "{} UTC",
                instant
                    .to_zoned_datetime(TimeZone::UTC)
                    .datetime()
                    .strftime("%Y-%m-%d %H:%M:%S")
            )),
        };
        assert_eq!(actual, entry[6], "value {entry}");
        checked += 1;
    }
    assert!(checked > 700, "only {checked} entries");
}

/// The PHP workbench's `assets` and `people` importer fields (templates only need fields).
pub(crate) fn workbench_fields(importer: &str) -> (crate::definition::Label, Vec<crate::definition::Field>) {
    use crate::definition::{Field, ImportTarget, Label, Ownership};
    if importer == "assets" {
        let vendors = ImportTarget::table("vendors", "vendor");
        let users = ImportTarget::table("users", "user");
        return (
            Label::from([("en", "Assets"), ("sk", "Majetok")]),
            vec![
                Field::text("asset_tag")
                    .label([("en", "Asset tag"), ("sk", "Inventárne číslo")])
                    .aliases(["tag", "inventory no"])
                    .example("AST-0042"),
                Field::text("serial_number")
                    .label([("en", "Serial number"), ("sk", "Sériové číslo")])
                    .example("SN-99812"),
                Field::text("name")
                    .label([("en", "Name"), ("sk", "Názov")])
                    .required()
                    .max(120.0)
                    .example("ThinkPad T14"),
                Field::choice("status")
                    .label([("en", "Status"), ("sk", "Stav")])
                    .options([
                        ("active", Label::from([("en", "Active"), ("sk", "Aktívny")])),
                        ("retired", Label::from([("en", "Retired"), ("sk", "Vyradený")])),
                        ("repair", Label::from([("en", "In repair"), ("sk", "V oprave")])),
                    ])
                    .default("active"),
                Field::date("purchased_on")
                    .label([("en", "Purchased on"), ("sk", "Dátum nákupu")])
                    .example("2026-01-15"),
                Field::decimal("price", 2)
                    .label([("en", "Price"), ("sk", "Cena")])
                    .example("1299.00"),
                Field::boolean("insured").label([("en", "Insured"), ("sk", "Poistený")]),
                Field::reference("vendor")
                    .label([("en", "Vendor"), ("sk", "Dodávateľ")])
                    .to(vendors)
                    .by(["vat_id", "name"]),
                Field::reference("assignee")
                    .label([("en", "Assignee"), ("sk", "Používateľ")])
                    .to(users)
                    .by(["email"])
                    .case_insensitive()
                    .owned_by(Ownership::using(|team| {
                        laravel::db::col("team_id").eq(crate::definition::target::bind_owner_key(&team.id))
                    })),
            ],
        );
    }
    (
        Label::from("People"),
        vec![
            Field::email("email")
                .label([("en", "Email"), ("sk", "E-mail")])
                .required()
                .example("jane@example.com"),
            Field::text("first_name")
                .label([("en", "First name"), ("sk", "Meno")])
                .example("Jane"),
            Field::text("last_name")
                .label([("en", "Last name"), ("sk", "Priezvisko")])
                .example("Doe"),
            Field::choice("role")
                .label([("en", "Role"), ("sk", "Rola")])
                .options([
                    ("admin", Label::from([("en", "Administrator"), ("sk", "Administrátor")])),
                    ("member", Label::from([("en", "Member"), ("sk", "Člen")])),
                    ("viewer", Label::from([("en", "Viewer"), ("sk", "Pozorovateľ")])),
                ])
                .default("member"),
        ],
    )
}

#[test]
fn the_templates_match_the_contract() {
    use crate::enums::TemplateFormat;
    use crate::templates::{TemplateSource, build, fields};

    register_translations();
    let expected = golden("templates.json");
    let config = crate::config::ImportsConfig::defaults();
    for importer in ["assets", "people"] {
        let (label, all) = workbench_fields(importer);
        for locale in ["en", "sk"] {
            for format in [TemplateFormat::Csv, TemplateFormat::Xlsx] {
                let source = TemplateSource {
                    key: importer,
                    label: &label,
                    fields: fields(&all),
                    rows: 10_000,
                };
                let template = build(&source, format, locale, &config).unwrap_or_else(|error| panic!("{error}"));
                let key = format!("{importer}.{locale}.{}", format.as_str());
                assert_eq!(
                    Some(template.filename.as_str()),
                    expected[&key]["filename"].as_str(),
                    "{key}"
                );
                let path = template
                    .to_temporary_file(None)
                    .unwrap_or_else(|error| panic!("{error}"));
                let actual = match format {
                    TemplateFormat::Csv => Value::String(base64(&std::fs::read(&path).unwrap_or_default())),
                    TemplateFormat::Xlsx => parts(&path),
                };
                let _ = std::fs::remove_file(&path);
                assert_eq!(actual, expected[&key]["content"], "{key}");
            }
        }
    }
}
