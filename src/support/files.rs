//! A session's files on the import disk: `<storage_path>/<owner digest>/<session id>/source.<ext>`,
//! the XLSX working copy beside it, file-batch entries under `entries/` (PHP `SessionFiles`).
//! Readers need random access, so a source is streamed into a local temp file first.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use laravel::storage;
use tokio::io::AsyncWriteExt;

use crate::config::ImportsConfig;
use crate::error::{ImportsError, StateProblem};
use crate::models::ImportSession;

/// The session directory on the import disk.
pub(crate) fn directory(owner_digest: &str, session_id: crate::ImportId) -> String {
    format!(
        "{}/{owner_digest}/{session_id}",
        ImportsConfig::current().storage_path()
    )
}

/// Streams `path` on `disk` into the local file `target`.
pub(crate) async fn copy_to_local(disk: &str, path: &str, target: &Path) -> Result<(), ImportsError> {
    let disk = storage::disk(disk)?;
    let mut read = disk.read_stream(path).await?;
    let mut file = tokio::fs::File::create(target).await.map_err(ImportsError::Io)?;
    while let Some(chunk) = read.stream.next().await {
        let chunk = chunk?;
        file.write_all(&chunk).await.map_err(ImportsError::Io)?;
    }
    file.flush().await.map_err(ImportsError::Io)?;
    Ok(())
}

/// Whether `path` is gone from `disk`: neither a file nor a directory (PHP's `Storage::missing()`,
/// which is Flysystem's `has()`: a file batch's `file_path` is its `entries` directory).
pub(crate) async fn missing(disk: &storage::Disk, path: &str) -> Result<bool, ImportsError> {
    Ok(disk.missing(path).await? && !disk.directory_exists(path).await?)
}

/// A local copy of `path` on `disk` in `temp` named `name`; a missing file is a pruned one.
pub(crate) async fn local(disk: &str, path: &str, temp: &Path, name: &str) -> Result<PathBuf, ImportsError> {
    if storage::disk(disk)?.missing(path).await? {
        return Err(ImportsError::State(StateProblem::FilePruned));
    }
    let target = temp.join(name);
    copy_to_local(disk, path, &target).await?;
    Ok(target)
}

/// A local copy of the session's source.
pub(crate) async fn local_source(session: &ImportSession, temp: &Path) -> Result<PathBuf, ImportsError> {
    local(&session.file_disk, &session.file_path, temp, "source").await
}

/// A local copy of the session's XLSX working copy.
pub(crate) async fn local_working_copy(session: &ImportSession, temp: &Path) -> Result<PathBuf, ImportsError> {
    let Some(path) = &session.working_copy_path else {
        return Err(ImportsError::State(StateProblem::FilePruned));
    };
    local(&session.file_disk, path, temp, "working").await
}

/// Deletes a session's files: its whole directory when it lives under the storage path, else
/// the two files.
pub(crate) async fn delete_paths(
    disk: &str,
    file_path: &str,
    working_copy_path: Option<&str>,
) -> Result<(), ImportsError> {
    let filesystem = storage::disk(disk)?;
    let directory = file_path.rsplit_once('/').map_or("", |(directory, _)| directory);
    if directory.starts_with(&format!("{}/", ImportsConfig::current().storage_path())) {
        filesystem.delete_directory(directory).await?;
    } else {
        for path in [Some(file_path), working_copy_path].into_iter().flatten() {
            if !path.is_empty() {
                filesystem.delete(path).await?;
            }
        }
    }
    Ok(())
}

/// Deletes the session's files.
pub(crate) async fn delete(session: &ImportSession) -> Result<(), ImportsError> {
    delete_paths(
        &session.file_disk,
        &session.file_path,
        session.working_copy_path.as_deref(),
    )
    .await
}

/// Streams the local file `local` to `path` on `disk`.
pub(crate) async fn put_local(disk: &str, path: &str, local: &Path) -> Result<(), ImportsError> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(local).await?;
    let stream = futures_util::stream::unfold(Some(file), |file| async move {
        let mut file = file?;
        let mut buffer = vec![0_u8; 65_536];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((
                    Ok::<_, laravel::Error>(laravel::storage::Bytes::from(buffer)),
                    Some(file),
                ))
            }
            Err(error) => Some((Err(laravel::Error::from(error)), None)),
        }
    });
    storage::disk(disk)?.write_stream(path, stream).await?;
    Ok(())
}
