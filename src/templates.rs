//! Import templates: the header row, an optional hint row and an example row, as CSV or XLSX
//! (with dropdowns, input prompts, widths and number formats), and recognising a template's own
//! rows when the file comes back.

use std::path::{Path, PathBuf};

use laravel::http::Response;

use crate::config::ImportsConfig;
use crate::csv::{CsvValue, CsvWriter};
use crate::definition::{Field, FieldValue, Label};
use crate::enums::{FieldType, TemplateFormat};
use crate::error::ImportsError;
use crate::reading::Cell;
use crate::support::{locales, temp};
use crate::values::{numbers, strings};
use crate::xlsx::{CellReference, CellValue, ColumnFormat, InputMessage, SheetLayout, XlsxWriter};

/// A template puts at most this many rows (hint, example) under its header.
pub(crate) const WINDOW: usize = 2;

/// A built template file in the package's temp area. Dropping it removes the file.
#[derive(Debug)]
pub struct Template {
    path: PathBuf,
    directory: Option<PathBuf>,
    /// The format.
    pub format: TemplateFormat,
    /// The suggested download name (`assets.xlsx`).
    pub filename: String,
}

impl Drop for Template {
    fn drop(&mut self) {
        if let Some(directory) = self.directory.take() {
            temp::remove(&directory);
        }
    }
}

impl Template {
    /// A file the package built in `directory` (removed with the template).
    pub(crate) fn in_directory(path: PathBuf, directory: PathBuf, format: TemplateFormat, filename: String) -> Self {
        Self {
            path,
            directory: Some(directory),
            format,
            filename,
        }
    }

    /// The file's bytes.
    ///
    /// # Errors
    ///
    /// When the file can't be read.
    pub fn contents(&self) -> Result<Vec<u8>, ImportsError> {
        Ok(std::fs::read(&self.path)?)
    }

    /// The file as a download response (`attachment`, the name as given or the template's).
    ///
    /// # Errors
    ///
    /// When the file can't be read.
    pub fn download(self, filename: Option<&str>) -> Result<Response, ImportsError> {
        let filename = filename.map_or_else(|| self.filename.clone(), ToOwned::to_owned);
        let bytes = self.contents()?;
        let content_type = match self.format {
            TemplateFormat::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            TemplateFormat::Csv => "text/csv; charset=UTF-8",
        };
        let mut response = Response::new(laravel::http::Download::new(filename, bytes).content_type(content_type));
        response.headers_mut().insert(
            "x-content-type-options",
            laravel::http::header::HeaderValue::from_static("nosniff"),
        );
        Ok(response)
    }

    /// Writes the template to `path` on `disk` and returns the path.
    ///
    /// # Errors
    ///
    /// When the file can't be read or the disk refuses it.
    pub async fn store(self, disk: &str, path: &str) -> Result<String, ImportsError> {
        let bytes = self.contents()?;
        laravel::storage::disk(disk)?.put(path, bytes).await?;
        Ok(path.to_owned())
    }

    /// Copies the file out of the package's temp area; the caller owns (and deletes) it.
    ///
    /// # Errors
    ///
    /// When the copy fails.
    pub fn to_temporary_file(self, target: Option<&Path>) -> Result<PathBuf, ImportsError> {
        let target = target.map_or_else(
            || std::env::temp_dir().join(format!("{}.{}", crate::support::ulid_text(), self.format.as_str())),
            Path::to_path_buf,
        );
        std::fs::copy(&self.path, &target)?;
        Ok(target)
    }
}

/// What a template is built from: an importer's key, label, template fields and row limit.
pub(crate) struct TemplateSource<'a> {
    pub(crate) key: &'a str,
    pub(crate) label: &'a Label,
    pub(crate) fields: Vec<&'a Field>,
    pub(crate) rows: u64,
}

/// Builds an importer's template in `format` for `locale`.
pub(crate) fn build(
    source: &TemplateSource<'_>,
    format: TemplateFormat,
    locale: &str,
    config: &ImportsConfig,
) -> Result<Template, ImportsError> {
    let directory = temp::directory()?;
    let result = write(source, format, locale, config, &directory);
    match result {
        Ok((path, filename)) => Ok(Template {
            path,
            directory: Some(directory),
            format,
            filename,
        }),
        Err(error) => {
            temp::remove(&directory);
            Err(error)
        }
    }
}

// One flow, step for step the PHP twin's; split up, it reads worse.
#[allow(clippy::too_many_lines)]
fn write(
    source: &TemplateSource<'_>,
    format: TemplateFormat,
    locale: &str,
    config: &ImportsConfig,
    directory: &Path,
) -> Result<(PathBuf, String), ImportsError> {
    let label = source
        .label
        .text_in(Some(locale))
        .unwrap_or_else(|| source.key.to_owned());
    let slug = strings::slug(&label);
    let filename = if slug.is_empty() { source.key.to_owned() } else { slug };
    let path = directory.join(format!("template.{}", format.as_str()));
    let headers: Vec<String> = source.fields.iter().map(|field| header(field, locale)).collect();
    let examples: Vec<FieldValue> = source.fields.iter().map(|field| field.example_value()).collect();
    let hints: Vec<String> = source.fields.iter().map(|field| hint(field, locale)).collect();
    if format == TemplateFormat::Csv {
        let mut writer = CsvWriter::create(&path, config.csv_template_delimiter(locale)?, config.csv_bom)?;
        writer.row(
            &headers
                .iter()
                .map(|header| CsvValue::Text(header.clone()))
                .collect::<Vec<_>>(),
        )?;
        if config.hint_row(format) {
            writer.row(
                &hints
                    .iter()
                    .map(|hint| CsvValue::Text(hint.clone()))
                    .collect::<Vec<_>>(),
            )?;
        }
        if config.template_example_row {
            writer.row(&examples.iter().map(csv_value).collect::<Vec<_>>())?;
        }
        writer.close()?;
        return Ok((path, format!("{filename}.csv")));
    }
    let mut rows: Vec<Vec<CellValue>> = vec![headers.iter().map(|header| CellValue::Text(header.clone())).collect()];
    if config.hint_row(format) {
        rows.push(hints.iter().map(|hint| CellValue::Text(hint.clone())).collect());
    }
    if config.template_example_row {
        rows.push(examples.iter().map(cell_value).collect());
    }
    let mut writer = XlsxWriter::new(&path, directory);
    let mut layout = SheetLayout {
        bold_header: true,
        freeze_header: true,
        validation_rows: u32::try_from(source.rows).unwrap_or(u32::MAX),
        ..SheetLayout::default()
    };
    let mut list_columns: Vec<Vec<String>> = Vec::new();
    for (index, field) in source.fields.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)] // a column width
        let width = (headers[index].chars().count() + 4).clamp(10, 60) as f64;
        layout.widths.insert(index, width);
        let column_format = match field.field_type {
            FieldType::Date => Some(ColumnFormat::Date),
            FieldType::DateTime => Some(ColumnFormat::DateTime),
            FieldType::Decimal => Some(ColumnFormat::Decimal(field.scale)),
            FieldType::Integer | FieldType::Boolean => None,
            _ => Some(ColumnFormat::Text),
        };
        if let Some(column_format) = column_format {
            layout.formats.insert(index, column_format);
        }
        layout.prompts.insert(
            index,
            InputMessage::new(field.label_in(Some(locale)), hint(field, locale)),
        );
        if !config.data_validation {
            continue;
        }
        let values: Vec<String> = match field.field_type {
            FieldType::Choice => field
                .options
                .iter()
                .map(|(code, _)| field.option_label(code, Some(locale)))
                .collect(),
            FieldType::Boolean => vec![
                locales::line("imports::templates.yes", &[], locale),
                locales::line("imports::templates.no", &[], locale),
            ],
            _ => continue,
        };
        let inline = format!("\"{}\"", values.join(","));
        if inline.len() <= 255 && !values.iter().any(|value| value.contains(',') || value.contains('"')) {
            layout.lists.insert(index, inline);
        } else {
            let column = list_columns.len();
            let name = format!("_imports_{}", field.name);
            let letters = CellReference::letters(column);
            writer.define_name(name.clone(), format!("Lists!${letters}$1:${letters}${}", values.len()));
            list_columns.push(values);
            layout.lists.insert(index, name);
        }
    }
    writer.add_sheet(&strings::limit(&label, 28), rows, &layout)?;
    if !list_columns.is_empty() {
        let height = list_columns.iter().map(Vec::len).max().unwrap_or(0);
        let transposed: Vec<Vec<CellValue>> = (0..height)
            .map(|row| {
                list_columns
                    .iter()
                    .map(|values| {
                        values
                            .get(row)
                            .map_or(CellValue::Empty, |value| CellValue::Text(value.clone()))
                    })
                    .collect()
            })
            .collect();
        writer.add_sheet(
            "Lists",
            transposed,
            &SheetLayout {
                hidden: true,
                ..SheetLayout::default()
            },
        )?;
    }
    writer.close()?;
    Ok((path, format!("{filename}.xlsx")))
}

fn csv_value(value: &FieldValue) -> CsvValue {
    match value {
        FieldValue::Int(number) => CsvValue::Int(*number),
        FieldValue::Float(number) => CsvValue::Float(*number),
        FieldValue::Bool(flag) => CsvValue::Bool(*flag),
        other => CsvValue::Text(other.as_text()),
    }
}

fn cell_value(value: &FieldValue) -> CellValue {
    match value {
        FieldValue::Int(number) => CellValue::Int(*number),
        FieldValue::Float(number) => CellValue::Float(*number),
        FieldValue::Bool(flag) => CellValue::Bool(*flag),
        FieldValue::Date(date) => CellValue::from(*date),
        other => CellValue::Text(other.as_text()),
    }
}

/// The template fields of an importer.
pub(crate) fn fields(all: &[Field]) -> Vec<&Field> {
    all.iter().filter(|field| field.in_template).collect()
}

/// A field's header: its label, `*` when required.
pub(crate) fn header(field: &Field, locale: &str) -> String {
    format!(
        "{}{}",
        field.label_in(Some(locale)),
        if field.required { " *" } else { "" }
    )
}

/// A field's hint: required/optional, the expected shape, its help.
pub(crate) fn hint(field: &Field, locale: &str) -> String {
    let line =
        |key: &str, replace: &[(&str, &str)]| locales::line(&format!("imports::templates.{key}"), replace, locale);
    let mut parts = vec![line(if field.required { "required" } else { "optional" }, &[])];
    let example = scalar_text(&field.example_value());
    let shape = match field.field_type {
        FieldType::Choice => {
            let values = field
                .options
                .iter()
                .map(|(code, _)| field.option_label(code, Some(locale)))
                .collect::<Vec<_>>()
                .join(", ");
            line("one_of", &[("values", &values)])
        }
        FieldType::Date => line("date", &[("example", &example)]),
        FieldType::DateTime => line("datetime", &[("example", &example)]),
        FieldType::Boolean => line("boolean", &[]),
        FieldType::Integer => line("integer", &[]),
        FieldType::Decimal => line("decimal", &[("example", &example)]),
        FieldType::Email => line("email", &[]),
        FieldType::Reference => {
            let or = format!(" {} ", line("or", &[]));
            line(
                "reference",
                &[
                    ("field", &field.label_in(Some(locale))),
                    ("columns", &field.lookup.join(&or)),
                ],
            )
        }
        FieldType::Text => String::new(),
    };
    parts.push(shape);
    if let Some(help) = field.help_in(Some(locale)) {
        parts.push(help);
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" · ")
}

/// A scalar as PHP's `(string)` cast writes it.
fn scalar_text(value: &FieldValue) -> String {
    match value {
        FieldValue::Bool(flag) => if *flag { "1" } else { "" }.to_owned(),
        FieldValue::Date(_) | FieldValue::DateTime(_) => String::new(),
        other => other.as_text(),
    }
}

/// What a hint row (in any matching locale) or an unchanged example row holds, per field.
pub(crate) fn expectations(fields: &[&Field], header_locales: &[String], locale: &str) -> Vec<Vec<(String, String)>> {
    let mut expectations = vec![
        fields
            .iter()
            .map(|field| (field.name.clone(), canonical_value(&field.example_value())))
            .collect(),
    ];
    for candidate in locales::matching(locale, header_locales) {
        expectations.push(
            fields
                .iter()
                .map(|field| (field.name.clone(), canonical(&hint(field, &candidate))))
                .collect(),
        );
    }
    expectations
}

/// Whether a data row (field → cell) is one of the template's own rows.
pub(crate) fn matches(expectations: &[Vec<(String, String)>], cells: &[(String, Option<Cell>)]) -> bool {
    if cells.iter().all(|(_, cell)| cell.is_none()) {
        return false;
    }
    expectations.iter().any(|expected| {
        cells.iter().all(|(name, cell)| {
            expected
                .iter()
                .find(|(field, _)| field == name)
                .is_some_and(|(_, value)| canonical(&cell.as_ref().map_or_default(Cell::display)) == *value)
        })
    })
}

/// The row numbers of a run of rows that fall in the template window, given the position of the
/// run's first row among the file's data rows.
pub(crate) fn window(rows: &[u64], first_position: usize) -> Vec<u64> {
    if first_position >= WINDOW {
        return Vec::new();
    }
    rows.iter().take(WINDOW - first_position).copied().collect()
}

fn canonical_value(value: &FieldValue) -> String {
    match value {
        FieldValue::Bool(flag) => if *flag { "true" } else { "false" }.to_owned(),
        other => canonical(&other.as_text()),
    }
}

fn canonical(value: &str) -> String {
    let lowered = numbers::php_trim(value).to_lowercase();
    if numbers::is_numeric(&lowered) {
        numbers::plain(&lowered).unwrap_or(lowered)
    } else {
        lowered
    }
}
