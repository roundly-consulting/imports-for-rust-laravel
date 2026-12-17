//! One local temp directory per operation (`<tmp_path>/<pid>-<ulid>`): a disk source copied for
//! random access, the writer's parts, a ZIP entry being staged. Whoever made it removes it when
//! done; a crash leaves it to `imports:sweep` after `IMPORTS_TMP_TTL` (the twin's `TempFiles`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::config::ImportsConfig;

/// A new operation directory.
///
/// # Errors
///
/// When it can't be made.
pub(crate) fn directory() -> io::Result<PathBuf> {
    let root = ImportsConfig::current().tmp_path();
    create_private(&root, true)?;
    let directory = root.join(operation_name());
    create_private(&directory, false)?;
    Ok(directory)
}

/// `<pid>-<ULID>`, the name `sweep` recognises.
fn operation_name() -> String {
    format!("{}-{}", std::process::id(), super::ulid_text())
}

fn create_private(path: &Path, recursive: bool) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(_) if path.is_dir() => Ok(()),
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!("Cannot create the imports temp directory [{}].", path.display()),
        )),
    }
}

/// An operation directory removed when dropped.
#[derive(Debug)]
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    /// A new one.
    pub(crate) fn new() -> io::Result<Self> {
        directory().map(Self)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

/// Removes an operation directory and everything in it (symlinks are removed, never followed).
pub(crate) fn remove(directory: &Path) {
    if fs::symlink_metadata(directory).is_ok_and(|meta| meta.is_dir()) {
        let _ = fs::remove_dir_all(directory);
    }
}

fn is_operation_name(name: &str) -> bool {
    let Some((pid, ulid)) = name.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && pid.bytes().all(|byte| byte.is_ascii_digit())
        && ulid.len() == 26
        && ulid.bytes().all(|byte| {
            byte.is_ascii_digit() || (byte.is_ascii_uppercase() && !matches!(byte, b'I' | b'L' | b'O' | b'U'))
        })
}

/// Deletes operation directories older than `ttl` (a crashed worker's leftovers); the count.
pub(crate) fn sweep(ttl: Duration) -> usize {
    let root = ImportsConfig::current().tmp_path();
    let Ok(entries) = fs::read_dir(&root) else {
        return 0;
    };
    let cutoff = SystemTime::now().checked_sub(ttl).unwrap_or(SystemTime::UNIX_EPOCH);
    let mut removed = 0;
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.is_dir() || !is_operation_name(&entry.file_name().to_string_lossy()) {
            continue;
        }
        if meta.modified().is_ok_and(|modified| modified < cutoff) {
            remove(&entry.path());
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_operation_directories_are_swept() {
        assert!(is_operation_name("123-01ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert!(!is_operation_name("123-01arz3ndektsv4rrffq69g5fav"));
        assert!(!is_operation_name("abc-01ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert!(!is_operation_name("uploads"));
    }

    #[test]
    fn a_new_operation_directory_is_one_the_sweep_recognises() {
        assert!(is_operation_name(&operation_name()), "{}", operation_name());
    }
}
