use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use super::upload_import::FileFacts;
use crate::enums::{DelimiterSource, ImportOperation, SessionStatus, SourceFormat};
use crate::error::ImportsError;
use crate::events::ImportMapped;
use crate::models::ImportSession;
use crate::reading::{ReadOptions, SheetSelector};
use crate::registry::Definition;
use crate::support::temp::TempDir;
use crate::support::{clock, files, state};

/// How the stored file is read again: another sheet (XLSX), delimiter (CSV) or header row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceSettings {
    /// The sheet.
    pub sheet: Option<SheetSelector>,
    /// The delimiter.
    pub delimiter: Option<char>,
    /// The header row.
    pub header_row: Option<u64>,
}

/// Changes how the stored file is read and re-reads its headers. The mapping is suggested again
/// and any preview is dropped.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConfigureSource;

impl ConfigureSource {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A refused authorization, a session past its preview, an unreadable file.
    pub async fn execute(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        settings: SourceSettings,
    ) -> Result<ImportSession, ImportsError> {
        let mut session = state::fresh(session.id).await?;
        let importer = super::registry().await?.rows(&session.importer)?;
        let owner = session.owner();
        state::check(
            &Definition::Rows(importer.clone()),
            actor,
            &owner,
            ImportOperation::Upload,
        )
        .await?;
        state::assert_before_commit(&session)?;
        let temp = TempDir::new()?;
        let local = files::local_source(&session, temp.path()).await?;
        let mut options = ReadOptions::from_config()?;
        options.limits = importer.limits();
        options.header_row = settings
            .header_row
            .unwrap_or_else(|| u64::try_from(session.header_row).unwrap_or(1))
            .max(1);
        options.timezone = jiff::tz::TimeZone::get(&session.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
        if session.format == Some(SourceFormat::Xlsx) {
            options.sheet = settings
                .sheet
                .clone()
                .or_else(|| session.sheet.clone().map(SheetSelector::from));
        }
        if session.format == Some(SourceFormat::Csv) {
            let kept = if session.delimiter_source == Some(DelimiterSource::Sniffed) {
                None
            } else {
                session
                    .delimiter
                    .as_deref()
                    .and_then(|delimiter| delimiter.chars().next())
            };
            options.delimiter = settings
                .delimiter
                .or(kept)
                .and_then(|delimiter| u8::try_from(delimiter).ok());
        }
        let facts = super::blocking(move || FileFacts::read(&local, options)).await?;
        drop(temp);
        let config = crate::config::ImportsConfig::current();
        let saved = super::saved_for(&owner, importer.as_ref(), &facts.headers).await?;
        let suggestion = crate::mapping::suggest(
            &importer.fields(),
            &facts.headers,
            &facts.display,
            &session.locale,
            saved.as_ref(),
            &config,
        );
        let overridden = settings.delimiter.is_some();
        state::transition(&mut session, None, true, |mut session| async move {
            let (mapping, source, status) = state::suggestion_fields(&suggestion);
            update!(session {
                sheet: facts.sheet.clone(),
                delimiter: facts.delimiter.map(String::from),
                delimiter_source: if overridden {
                    Some(DelimiterSource::Override)
                } else {
                    facts.delimiter_source
                },
                header_row: i64::try_from(facts.header_row).unwrap_or(1),
                date1904: facts.date1904,
                headers: facts.headers_json(),
                data_rows: i64::try_from(facts.data_rows).unwrap_or(i64::MAX),
                mapping: mapping,
                mapping_source: source,
                status: status,
                updated_at: Some(clock::now()),
            })
            .await?;
            Ok(((), session))
        })
        .await?;
        if session.status == SessionStatus::Mapped {
            ImportMapped {
                audit: state::audit(&session, None, actor),
            }
            .dispatch()
            .await?;
        }
        Ok(session)
    }
}
