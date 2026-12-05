use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::config::{ImportsConfig, MAX_COLUMNS_CEILING};
use crate::csv::{CsvValue, CsvWriter};
use crate::data::CellError;
use crate::enums::{ImportOperation, RowStatus, SourceFormat, TemplateFormat};
use crate::error::ImportsError;
use crate::models::{ImportRowResult, ImportSession};
use crate::registry::Definition;
use crate::support::session_rows::{self, RowSource};
use crate::support::{files, locales, state, temp};
use crate::templates::Template;
use crate::xlsx::{CellValue, SheetLayout, XlsxWriter};

/// The failing rows of a preview (or commit) as a file to fix and re-upload: the original header
/// row plus an "Errors" column, each failing row as it was uploaded with its messages. A file
/// batch gets one row per refused file (its name and messages). The report's own labels follow
/// `locale` (default: the session's); the messages were stored in the session's locale. CSV
/// output neutralises formula-like cells: it echoes values other people uploaded.
#[derive(Debug, Clone, Copy, Default)]
pub struct BuildErrorReport;

impl BuildErrorReport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization, a pruned file, or a failing disk.
    // One flow, step for step the PHP twin's; split up, it reads worse.
    #[allow(clippy::too_many_lines)]
    pub async fn execute(
        &self,
        session: &ImportSession,
        format: TemplateFormat,
        actor: Option<&ModelRef>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError> {
        let definition = super::registry().await?.find(&session.importer)?;
        state::check(&definition, actor, &session.owner(), ImportOperation::View).await?;
        let locale = locale.unwrap_or(&session.locale).to_owned();
        let mut messages: BTreeMap<u64, String> = BTreeMap::new();
        let mut labels: BTreeMap<u64, String> = BTreeMap::new();
        let mut results = ImportRowResult::query()
            .filter(ImportRowResult::session_id.eq(session.id))
            .filter(ImportRowResult::status.is_in([RowStatus::Invalid, RowStatus::Failed]))
            .order_by(ImportRowResult::row_number)
            .cursor();
        while let Some(result) = results.next().await {
            let result = result?;
            let number = u64::try_from(result.row_number).unwrap_or(0);
            let joined: Vec<String> = CellError::list(result.errors.as_ref())
                .into_iter()
                .map(|error| error.message)
                .collect();
            messages.insert(number, joined.join("; "));
            labels.insert(number, result.label.clone().unwrap_or_default());
        }
        drop(results);
        let config = ImportsConfig::current();
        let errors = locales::line("imports::templates.errors", &[], &locale);
        let directory = temp::directory()?;
        let path = directory.join(format!("errors.{}", format.as_str()));
        let built: Result<(), ImportsError> = async {
            let rows = match &definition {
                Definition::Files(_) => {
                    let mut rows = vec![vec![
                        Some(locales::line("imports::templates.file", &[], &locale)),
                        Some(errors.clone()),
                    ]];
                    for (number, message) in &messages {
                        rows.push(vec![
                            Some(labels.get(number).cloned().unwrap_or_default()),
                            Some(message.clone()),
                        ]);
                    }
                    rows
                }
                Definition::Rows(_) => {
                    let mut headers: Vec<Option<String>> = state::display_headers(session, Some(&locale))
                        .into_iter()
                        .map(Some)
                        .collect();
                    headers.push(Some(errors.clone()));
                    let wanted: BTreeSet<u64> = messages.keys().copied().collect();
                    let picked = if wanted.is_empty() {
                        Vec::new()
                    } else {
                        let local = if session.format == Some(SourceFormat::Xlsx) {
                            files::local_working_copy(session, &directory).await?
                        } else {
                            files::local_source(session, &directory).await?
                        };
                        let source = RowSource::of(session, u64::try_from(MAX_COLUMNS_CEILING).unwrap_or(16_384));
                        super::blocking(move || session_rows::pick(&source, &local, &wanted)).await?
                    };
                    let width = session.header_cells().len();
                    let mut rows = vec![headers];
                    for (number, cells) in picked {
                        let mut values: Vec<Option<String>> = (0..width)
                            .map(|index| {
                                cells
                                    .get(index)
                                    .and_then(Option::as_ref)
                                    .map(crate::reading::Cell::display)
                            })
                            .collect();
                        values.push(Some(messages.get(&number).cloned().unwrap_or_default()));
                        rows.push(values);
                    }
                    rows
                }
            };
            let delimiter = match session
                .delimiter
                .as_deref()
                .and_then(|delimiter| delimiter.bytes().next())
            {
                Some(delimiter) => delimiter,
                None => config.csv_template_delimiter(&locale)?,
            };
            let (target, work, bom, sheet) = (path.clone(), directory.clone(), config.csv_bom, errors.clone());
            super::blocking(move || write(&target, &work, format, delimiter, bom, &sheet, rows)).await
        }
        .await;
        if let Err(error) = built {
            temp::remove(&directory);
            return Err(error);
        }
        let stem = php_filename(&session.file_name);
        let name = if stem.is_empty() { "import".to_owned() } else { stem };
        Ok(Template::in_directory(
            path,
            directory,
            format,
            format!("{name}-errors.{}", format.as_str()),
        ))
    }
}

/// `pathinfo($name, PATHINFO_FILENAME)`: the name without its last extension (`report.csv` → `report`).
fn php_filename(name: &str) -> String {
    match name.rfind('.') {
        Some(index) => name[..index].to_owned(),
        None => name.to_owned(),
    }
}

/// A cell cut to Excel's 32,767 characters (an error list can run longer).
fn excel_cell(text: String) -> String {
    match text.char_indices().nth(32_767) {
        Some((at, _)) => text[..at].to_owned(),
        None => text,
    }
}

fn write(
    path: &PathBuf,
    directory: &Path,
    format: TemplateFormat,
    delimiter: u8,
    bom: bool,
    sheet: &str,
    rows: Vec<Vec<Option<String>>>,
) -> Result<(), ImportsError> {
    match format {
        TemplateFormat::Csv => {
            let mut writer = CsvWriter::create(path, delimiter, bom)?;
            for row in rows {
                let cells: Vec<CsvValue> = row
                    .into_iter()
                    .map(|cell| cell.map_or(CsvValue::Null, CsvValue::Text))
                    .collect();
                writer.row(&cells)?;
            }
            writer.close()?;
        }
        TemplateFormat::Xlsx => {
            let mut writer = XlsxWriter::new(path, directory);
            let cells = rows.into_iter().map(|row| {
                row.into_iter()
                    .map(|cell| cell.map_or(CellValue::Empty, |text| CellValue::Text(excel_cell(text))))
                    .collect::<Vec<_>>()
            });
            writer.add_sheet(
                sheet,
                cells,
                &SheetLayout {
                    bold_header: true,
                    freeze_header: true,
                    ..SheetLayout::default()
                },
            )?;
            writer.close()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading::SpreadsheetFile;

    #[test]
    fn xlsx_report_cells_fit_excel() {
        let directory = temp::directory().unwrap_or_else(|_| panic!("dir"));
        let path = directory.join("errors.xlsx");
        let rows = vec![
            vec![Some("Row".to_owned()), Some("Errors".to_owned())],
            vec![Some("2".to_owned()), Some("x".repeat(40_000))],
            vec![Some("3".to_owned()), Some("a\u{FFFE}b\u{FFFF}".to_owned())],
        ];
        write(&path, &directory, TemplateFormat::Xlsx, b',', false, "Errors", rows)
            .unwrap_or_else(|error| panic!("{error}"));
        let mut file =
            SpreadsheetFile::open(&path, crate::goldens::options(5)).unwrap_or_else(|error| panic!("{error}"));
        let _ = file.headers();
        let mut read = file.rows().unwrap_or_else(|error| panic!("{error}"));
        let mut cells = Vec::new();
        while let Ok(Some((_, row))) = read.next_row() {
            cells.push(
                row.get(1)
                    .cloned()
                    .flatten()
                    .map_or_else(String::new, |cell| cell.display()),
            );
        }
        assert_eq!(cells.first().map(|cell| cell.chars().count()), Some(32_767));
        assert_eq!(cells.get(1).map(String::as_str), Some("ab"));
        let _ = std::fs::remove_dir_all(directory);
    }
}
