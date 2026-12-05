use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use laravel::model::{create, row, update};
use serde_json::{Value, json};

use crate::config::ImportsConfig;
use crate::data::{CellError, UploadFilesData, UploadedFile};
use crate::definition::FileImporter;
use crate::enums::{DuplicateMode, ImportKind, ImportOperation, RejectionReason, RowOutcome, RowStatus, SessionStatus};
use crate::error::{FileRejection, ImportsError};
use crate::events::ImportUploaded;
use crate::models::{ImportRowResult, ImportSession};
use crate::registry::Definition;
use crate::support::temp::TempDir;
use crate::support::{clock, digests, files, keys, locales, state};
use crate::zip::{ArchiveEntry, ArchiveLimits, ByteBudget, EntryCap, EntryName, ZipArchive, extract, inspect_archive};

/// Uploads a file batch: files and ZIP archives, each file one future record. An archive is
/// checked whole before anything is extracted (count, sizes, ratio, names, symlinks, encryption)
/// and every entry is streamed under a generated name (`entries/<n>`) with the real inflated
/// bytes counted: no path from an archive ever touches the disk. Any violation rejects the whole
/// upload and deletes what was staged.
#[derive(Debug, Clone, Copy, Default)]
pub struct UploadFiles;

/// One staged file's row-result values.
struct Staged {
    number: i64,
    status: RowStatus,
    errors: Option<Value>,
    label: String,
    size: i64,
    hash: Option<String>,
    stored: String,
}

impl UploadFiles {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// An unknown importer, a refused authorization, a rejected file or archive, or a failing
    /// disk or database.
    // One flow, step for step the PHP twin's; split up, it reads worse.
    #[allow(clippy::too_many_lines)]
    pub async fn execute(&self, data: UploadFilesData) -> Result<ImportSession, ImportsError> {
        let importer = super::registry().await?.files(&data.importer)?;
        let owner_id = keys::big_int(&data.owner, "owner")?;
        let actor_id = data
            .actor
            .as_ref()
            .map(|actor| keys::big_int(actor, "actor"))
            .transpose()?;
        state::check(
            &Definition::Files(importer.clone()),
            data.actor.as_ref(),
            &data.owner,
            ImportOperation::Upload,
        )
        .await?;
        let config = ImportsConfig::current();
        let disk = config.disk.clone();
        let now = clock::now();
        let locale = data
            .locale
            .clone()
            .unwrap_or_else(crate::definition::value::current_locale);
        let name = if data.files.len() == 1 {
            data.files[0].clean_name()
        } else {
            format!("{} files", data.files.len())
        };
        let mut session = create!(ImportSession {
            importer: importer.key(),
            kind: ImportKind::Files,
            owner_type: data.owner.kind.clone(),
            owner_id: owner_id,
            actor_type: data.actor.as_ref().map(|actor| actor.kind.clone()),
            actor_id: actor_id,
            status: SessionStatus::Uploaded,
            file_disk: disk.clone(),
            file_path: "",
            file_name: name,
            file_size: 0_i64,
            header_row: 0_i64,
            headers: json!([]),
            mode: DuplicateMode::Skip,
            locale: locale.clone(),
            timezone: config.timezone_name(),
            data_rows: 0_i64,
            counts: json!([]),
            expires_at: Some(clock::add(now, config.expire_after()?)),
            created_at: Some(now),
            updated_at: Some(now),
        })
        .await?;
        let directory = files::directory(&digests::owner(&data.owner), session.id);
        let staged = self
            .stage_all(&session, importer.as_ref(), &data.files, &disk, &directory, &config)
            .await;
        let staged = match staged {
            Ok(staged) => staged,
            Err(error) => {
                if let Ok(filesystem) = laravel::storage::disk(&disk) {
                    let _ = filesystem.delete_directory(&directory).await;
                }
                let _ = ImportRowResult::query()
                    .filter(ImportRowResult::session_id.eq(session.id))
                    .delete()
                    .await;
                let _ = ImportSession::query()
                    .filter(ImportSession::id.eq(session.id))
                    .delete()
                    .await;
                return Err(error);
            }
        };
        let total: i64 = staged.iter().map(|staged| staged.size).sum();
        let count = i64::try_from(staged.len()).unwrap_or(i64::MAX);
        let rows: Vec<_> = staged
            .into_iter()
            .map(|staged| {
                row!(ImportRowResult {
                    session_id: session.id,
                    row_number: staged.number,
                    status: staged.status,
                    outcome: if staged.status == RowStatus::Valid {
                        Some(RowOutcome::Create)
                    } else {
                        None
                    },
                    errors: staged.errors,
                    label: Some(staged.label),
                    file_size: Some(staged.size),
                    content_hash: staged.hash,
                    stored_path: Some(staged.stored),
                    created_at: Some(now),
                    updated_at: Some(now),
                })
            })
            .collect();
        let mut rows = rows.into_iter().peekable();
        while rows.peek().is_some() {
            let slice: Vec<_> = rows.by_ref().take(200).collect();
            ImportRowResult::insert(slice).await?;
        }
        update!(session {
            file_path: format!("{directory}/entries"),
            file_size: total,
            data_rows: count,
            status: SessionStatus::Mapped,
            updated_at: Some(now),
        })
        .await?;
        ImportUploaded {
            audit: state::audit(&session, None, data.actor.as_ref()),
        }
        .dispatch()
        .await?;
        Ok(session)
    }

    async fn stage_all(
        &self,
        session: &ImportSession,
        importer: &dyn FileImporter,
        uploads: &[UploadedFile],
        disk: &str,
        directory: &str,
        config: &ImportsConfig,
    ) -> Result<Vec<Staged>, ImportsError> {
        let temp = TempDir::new()?;
        let max_files = u64::try_from(config.max_files.get()).unwrap_or(u64::MAX);
        let max_uncompressed = u64::try_from(config.max_uncompressed.get()).unwrap_or(u64::MAX);
        let max_ratio = u64::try_from(config.max_ratio.get()).unwrap_or(u64::MAX);
        let ratio_min_size = u64::try_from(config.ratio_min_size.get()).unwrap_or(0);
        let max_archive_kb = u64::try_from(config.max_archive_size.get()).unwrap_or(u64::MAX);
        let rules = importer.accepts();
        let mut staged = Vec::new();
        let mut index: u64 = 0;
        let mut total: u64 = 0;
        for upload in uploads {
            let path = upload.path.clone();
            if !path.is_file() {
                return Err(FileRejection::new(RejectionReason::Unreadable).into());
            }
            if !is_archive(upload, &path).await {
                index += 1;
                guard_count(index, max_files)?;
                staged.push(stage(session, importer, disk, directory, index, &upload.clean_name(), &path).await?);
                continue;
            }
            let size = tokio::fs::metadata(&path).await.map_or(0, |meta| meta.len());
            if size > max_archive_kb.saturating_mul(1024) {
                return Err(FileRejection::with(
                    RejectionReason::ArchiveTooLarge,
                    &[("limit", &format!("{max_archive_kb} KB"))],
                )
                .into());
            }
            let limits = ArchiveLimits {
                max_files,
                max_uncompressed,
                max_entry_size: rules.max_bytes().max(1),
                max_ratio,
                ratio_min_size,
                ignore: config.files_ignore(),
            };
            let archive_path = path.clone();
            let (zip, entries) = super::blocking(move || {
                let max_files = limits.max_files;
                let refuse = |count: u64| {
                    FileRejection::with(
                        RejectionReason::TooManyFiles,
                        &[("limit", &max_files), ("actual", &count)],
                    )
                };
                let cap = EntryCap {
                    max: max_files,
                    refuse: &refuse,
                };
                let zip = ZipArchive::open_capped(&archive_path, RejectionReason::ZipInconsistent, Some(&cap))?;
                let entries = inspect_archive(&zip, &limits)?;
                Ok((Arc::new(zip), entries))
            })
            .await?;
            let budget = Arc::new(Mutex::new(ByteBudget::new(
                rules.max_bytes(),
                max_uncompressed.saturating_sub(total),
                Some(max_ratio),
                ratio_min_size,
            )));
            for entry in entries {
                index += 1;
                guard_count(index, max_files)?;
                let target = temp.path().join("entry");
                extract_entry(Arc::clone(&zip), entry.clone(), target.clone(), Arc::clone(&budget)).await?;
                let name = EntryName::basename(&entry.name);
                staged.push(stage(session, importer, disk, directory, index, &name, &target).await?);
                let _ = tokio::fs::remove_file(&target).await;
            }
            total = total.saturating_add(budget.lock().map_or(0, |budget| budget.used));
        }
        Ok(staged)
    }
}

async fn extract_entry(
    zip: Arc<ZipArchive>,
    entry: ArchiveEntry,
    target: PathBuf,
    budget: Arc<Mutex<ByteBudget>>,
) -> Result<(), ImportsError> {
    super::blocking(move || extract(&zip, &entry, &target, &budget).map_err(ImportsError::from)).await
}

fn guard_count(index: u64, max_files: u64) -> Result<(), ImportsError> {
    if index > max_files {
        return Err(FileRejection::with(
            RejectionReason::TooManyFiles,
            &[("limit", &max_files), ("actual", &index)],
        )
        .into());
    }
    Ok(())
}

/// Stores one file as `entries/<n>` and returns its row result.
async fn stage(
    session: &ImportSession,
    importer: &dyn FileImporter,
    disk: &str,
    directory: &str,
    index: u64,
    name: &str,
    path: &Path,
) -> Result<Staged, ImportsError> {
    let size = tokio::fs::metadata(path).await.map_or(0, |meta| meta.len());
    let extension = crate::data::extension(name);
    let rules = importer.accepts();
    let code = if size == 0 {
        Some("empty_file")
    } else if !rules.allows(&extension) {
        Some("extension_not_allowed")
    } else if size > rules.max_bytes() {
        Some("file_too_large")
    } else {
        None
    };
    let errors = code.map(|code| {
        let shown_extension = if extension.is_empty() {
            "—".to_owned()
        } else {
            extension.clone()
        };
        let message = locales::line(
            &format!("imports::validation.{code}"),
            &[
                ("extension", &shown_extension),
                ("allowed", &rules.extensions.join(", ")),
                ("max", &format!("{} KB", rules.max_bytes() / 1024)),
            ],
            &session.locale,
        );
        let shown: String = name.chars().take(100).collect();
        CellError::stored_list(&[CellError::at(None, None, code, &message, Some(&shown))])
    });
    let stored = format!("{directory}/entries/{index}");
    files::put_local(disk, &stored, path)
        .await
        .map_err(|_| ImportsError::from(FileRejection::new(RejectionReason::Unreadable)))?;
    Ok(Staged {
        number: i64::try_from(index).unwrap_or(i64::MAX),
        status: if errors.is_none() {
            RowStatus::Valid
        } else {
            RowStatus::Invalid
        },
        errors,
        label: name.chars().take(255).collect(),
        size: i64::try_from(size).unwrap_or(i64::MAX),
        hash: if size == 0 {
            None
        } else {
            Some(digests::file(path).await?)
        },
        stored,
    })
}

/// A `.zip` by name whose first bytes are a ZIP signature.
async fn is_archive(upload: &UploadedFile, path: &Path) -> bool {
    use tokio::io::AsyncReadExt;
    if upload.extension() != "zip" {
        return false;
    }
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return false;
    };
    let mut magic = [0_u8; 4];
    file.read_exact(&mut magic).await.is_ok() && (magic == *b"PK\x03\x04" || magic == *b"PK\x05\x06")
}
