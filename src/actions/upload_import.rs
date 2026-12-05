use std::path::Path;

use laravel::model::{create, update};
use serde_json::{Value, json};

use crate::config::ImportsConfig;
use crate::data::UploadData;
use crate::enums::{DelimiterSource, ImportKind, ImportOperation, RejectionReason, SessionStatus, SourceFormat};
use crate::error::{FileRejection, ImportsError};
use crate::events::{ImportMapped, ImportUploaded};
use crate::models::ImportSession;
use crate::reading::{ReadOptions, SheetInfo, SpreadsheetFile};
use crate::registry::Definition;
use crate::support::temp::TempDir;
use crate::support::{clock, digests, files, keys, state};

/// What reading an uploaded file found.
pub(crate) struct FileFacts {
    pub(crate) format: SourceFormat,
    pub(crate) headers: Vec<Option<String>>,
    pub(crate) display: Vec<String>,
    pub(crate) data_rows: u64,
    pub(crate) encoding: Option<&'static str>,
    pub(crate) delimiter: Option<char>,
    pub(crate) delimiter_source: Option<DelimiterSource>,
    pub(crate) sheet: Option<String>,
    pub(crate) sheets: Vec<SheetInfo>,
    pub(crate) header_row: u64,
    pub(crate) date1904: bool,
}

impl FileFacts {
    /// Opens and reads the file whole (headers, data row count): every limit is checked here.
    pub(crate) fn read(path: &Path, options: ReadOptions) -> Result<Self, ImportsError> {
        let mut file = SpreadsheetFile::open(path, options)?;
        let headers = file.headers()?;
        let display = file.display_headers()?;
        let data_rows = file.count()?;
        Ok(Self {
            format: file.format(),
            headers,
            display,
            data_rows,
            encoding: file.encoding(),
            delimiter: file.delimiter(),
            delimiter_source: file.delimiter_source(),
            sheet: file.sheet(),
            sheets: file.sheets(),
            header_row: file.header_row(),
            date1904: file.date1904(),
        })
    }

    pub(crate) fn sheets_json(&self) -> Value {
        Value::Array(
            self.sheets
                .iter()
                .map(|sheet| json!({"name": sheet.name, "index": sheet.index, "visible": sheet.visible}))
                .collect(),
        )
    }

    pub(crate) fn headers_json(&self) -> Value {
        Value::Array(
            self.headers
                .iter()
                .map(|header| header.clone().map_or(Value::Null, Value::String))
                .collect(),
        )
    }
}

/// Uploads a CSV or XLSX file for a row importer. Authorization comes first, before the file is
/// read or stored. Then the file is checked whole (format by content, encoding, limits, header
/// row), stored on the import disk and a session created; a complete mapping suggestion (or a
/// saved mapping for this exact header row) is applied at once.
#[derive(Debug, Clone, Copy, Default)]
pub struct UploadImport;

impl UploadImport {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// An unknown importer, a refused authorization, a rejected file, or a failing disk or
    /// database.
    // One flow, step for step the PHP twin's; split up, it reads worse.
    #[allow(clippy::too_many_lines)]
    pub async fn execute(&self, data: UploadData) -> Result<ImportSession, ImportsError> {
        let registry = super::registry().await?;
        let importer = registry.rows(&data.importer)?;
        let definition = Definition::Rows(importer.clone());
        let owner_id = keys::big_int(&data.owner, "owner")?;
        let actor_id = data
            .actor
            .as_ref()
            .map(|actor| keys::big_int(actor, "actor"))
            .transpose()?;
        state::check(&definition, data.actor.as_ref(), &data.owner, ImportOperation::Upload).await?;
        let limits = importer.limits();
        if let Some(declared) = data.source.declared_size().await
            && declared > limits.file_size_bytes()
        {
            return Err(FileRejection::with(
                RejectionReason::TooLarge,
                &[
                    ("limit", &format!("{} KB", group(limits.file_size_kb))),
                    ("actual", &format!("{} KB", group((declared + 512) / 1024))),
                ],
            )
            .into());
        }
        let config = ImportsConfig::current();
        let locale = data
            .locale
            .clone()
            .unwrap_or_else(crate::definition::value::current_locale);
        let timezone = config.timezone()?;
        let temp = TempDir::new()?;
        let local = data.source.local_path(temp.path()).await?;
        let mut options = ReadOptions::from_config()?;
        options.limits = limits;
        options.sheet.clone_from(&data.sheet);
        options.delimiter = data.delimiter.and_then(|delimiter| u8::try_from(delimiter).ok());
        options.header_row = data.header_row.max(1);
        options.timezone = timezone;
        let path = local.clone();
        let facts = super::blocking(move || FileFacts::read(&path, options)).await?;
        if !importer.formats().contains(&facts.format) {
            return Err(FileRejection::with(
                RejectionReason::FormatNotAccepted,
                &[("format", &facts.format.as_str().to_uppercase())],
            )
            .into());
        }
        let sha256 = digests::file(&local).await?;
        let size = tokio::fs::metadata(&local).await.map_or(0, |meta| meta.len());
        let disk = config.disk.clone();
        let now = clock::now();
        let mut session = create!(ImportSession {
            importer: importer.key(),
            kind: ImportKind::Rows,
            owner_type: data.owner.kind.clone(),
            owner_id: owner_id,
            actor_type: data.actor.as_ref().map(|actor| actor.kind.clone()),
            actor_id: actor_id,
            status: SessionStatus::Uploaded,
            format: Some(facts.format),
            file_disk: disk.clone(),
            file_path: "",
            file_name: data.source.original_name(),
            file_size: i64::try_from(size).unwrap_or(i64::MAX),
            file_sha256: Some(sha256),
            encoding: facts.encoding.map(ToOwned::to_owned),
            delimiter: facts.delimiter.map(String::from),
            delimiter_source: facts.delimiter_source,
            sheet: facts.sheet.clone(),
            sheets: Some(facts.sheets_json()),
            header_row: i64::try_from(facts.header_row).unwrap_or(1),
            date1904: facts.date1904,
            headers: facts.headers_json(),
            mode: importer.default_mode(),
            locale: locale.clone(),
            timezone: config.timezone_name(),
            data_rows: i64::try_from(facts.data_rows).unwrap_or(i64::MAX),
            counts: json!([]),
            expires_at: Some(clock::add(now, config.expire_after()?)),
            created_at: Some(now),
            updated_at: Some(now),
        })
        .await?;
        let directory = files::directory(&digests::owner(&data.owner), session.id);
        let stored = format!("{directory}/source.{}", facts.format.as_str());
        let stored_result: Result<(), ImportsError> = async {
            files::put_local(&disk, &stored, &local)
                .await
                .map_err(|_| ImportsError::from(FileRejection::new(RejectionReason::Unreadable)))?;
            let saved = super::saved_for(&data.owner, importer.as_ref(), &facts.headers).await?;
            let suggestion = crate::mapping::suggest(
                &importer.fields(),
                &facts.headers,
                &facts.display,
                &locale,
                saved.as_ref(),
                &config,
            );
            let (mapping, source, status) = state::suggestion_fields(&suggestion);
            update!(session {
                file_path: stored.clone(),
                mapping: mapping,
                mapping_source: source,
                status: status,
                updated_at: Some(now),
            })
            .await?;
            Ok(())
        }
        .await;
        if let Err(error) = stored_result {
            if let Ok(filesystem) = laravel::storage::disk(&disk) {
                let _ = filesystem.delete_directory(&directory).await;
            }
            let _ = ImportSession::query()
                .filter(ImportSession::id.eq(session.id))
                .delete()
                .await;
            return Err(error);
        }
        drop(temp);
        ImportUploaded {
            audit: state::audit(&session, None, data.actor.as_ref()),
        }
        .dispatch()
        .await?;
        if session.status == SessionStatus::Mapped {
            ImportMapped {
                audit: state::audit(&session, None, data.actor.as_ref()),
            }
            .dispatch()
            .await?;
        }
        Ok(session)
    }
}

/// `number_format($n, 0, '.', ' ')`.
pub(crate) fn group(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(digit);
    }
    out
}
