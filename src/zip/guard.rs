//! The checks a ZIP container gets before anything is read from it (the PHP twin's `ZipGuard` and
//! `EntryName`).

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::reader::{BudgetExceeded, ByteBudget, ZipArchive};
use crate::enums::RejectionReason;
use crate::error::FileRejection;

/// Archive entry names are metadata only: they are checked here and never used as a path on disk.
pub(crate) struct EntryName;

impl EntryName {
    /// Whether the name is safe to show: not absolute, no `..` segment (after `\` → `/`), no
    /// NUL/control characters, at most 255 bytes.
    pub(crate) fn is_safe(raw: &[u8]) -> bool {
        if raw.is_empty() || raw.len() > 255 || raw.iter().any(|byte| *byte < 0x20 || *byte == 0x7F) {
            return false;
        }
        let normalized: Vec<u8> = raw
            .iter()
            .map(|byte| if *byte == b'\\' { b'/' } else { *byte })
            .collect();
        if normalized.first() == Some(&b'/')
            || (normalized.len() >= 2 && normalized[0].is_ascii_alphabetic() && normalized[1] == b':')
        {
            return false;
        }
        !normalized.split(|byte| *byte == b'/').any(|segment| segment == b"..")
    }

    /// The last path segment of a name.
    pub(crate) fn basename(name: &str) -> String {
        let normalized = name.replace('\\', "/");
        let trimmed = normalized.trim_end_matches('/');
        trimmed.rsplit_once('/').map_or(trimmed, |(_, base)| base).to_owned()
    }

    /// Whether a pattern (`__MACOSX/*`, `*.DS_Store`, `Thumbs.db`) matches the name or its basename.
    pub(crate) fn ignored(name: &str, patterns: &[String]) -> bool {
        let normalized = name.replace('\\', "/");
        let base = Self::basename(&normalized);
        patterns.iter().any(|pattern| {
            fnmatch(pattern.as_bytes(), normalized.as_bytes()) || fnmatch(pattern.as_bytes(), base.as_bytes())
        })
    }
}

/// PHP's `fnmatch()` with no flags: `*` (any run, `/` included), `?`, `[...]` / `[!...]` sets with
/// ranges, and `\` escapes.
pub(crate) fn fnmatch(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0_usize, 0_usize);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() {
            match pattern[p] {
                b'*' => {
                    star = Some((p, t));
                    p += 1;
                    continue;
                }
                b'?' => {
                    p += 1;
                    t += 1;
                    continue;
                }
                b'[' => {
                    if let Some((matched, next)) = bracket(pattern, p, text[t]) {
                        if matched {
                            p = next;
                            t += 1;
                            continue;
                        }
                    } else if text[t] == b'[' {
                        p += 1;
                        t += 1;
                        continue;
                    }
                }
                b'\\' if p + 1 < pattern.len() => {
                    if pattern[p + 1] == text[t] {
                        p += 2;
                        t += 1;
                        continue;
                    }
                }
                literal => {
                    if literal == text[t] {
                        p += 1;
                        t += 1;
                        continue;
                    }
                }
            }
        }
        match star {
            Some((star_p, star_t)) => {
                p = star_p + 1;
                t = star_t + 1;
                star = Some((star_p, star_t + 1));
            }
            None => return false,
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// A `[...]` set at `start`: whether `byte` matches and where the pattern continues; `None` when
/// the bracket never closes (then `[` is a literal).
fn bracket(pattern: &[u8], start: usize, byte: u8) -> Option<(bool, usize)> {
    let mut at = start + 1;
    let negated = matches!(pattern.get(at), Some(b'!' | b'^'));
    if negated {
        at += 1;
    }
    let mut matched = false;
    let mut first = true;
    while at < pattern.len() {
        let mut low = pattern[at];
        if low == b']' && !first {
            return Some((matched != negated, at + 1));
        }
        first = false;
        if low == b'\\' && at + 1 < pattern.len() {
            at += 1;
            low = pattern[at];
        }
        if pattern.get(at + 1) == Some(&b'-') && pattern.get(at + 2).is_some_and(|high| *high != b']') {
            let high = pattern[at + 2];
            if low <= byte && byte <= high {
                matched = true;
            }
            at += 3;
        } else {
            if low == byte {
                matched = true;
            }
            at += 1;
        }
    }
    None
}

/// A name as a message may show it: invalid UTF-8 scrubbed to `?`, control characters to `?`,
/// at most 120 characters.
pub(crate) fn printable(raw: &[u8]) -> String {
    let mut text = String::new();
    let mut rest = raw;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                text.push_str(valid);
                break;
            }
            Err(error) => {
                let (valid, after) = rest.split_at(error.valid_up_to());
                text.push_str(std::str::from_utf8(valid).unwrap_or_default());
                text.push('?');
                let skip = error.error_len().unwrap_or(after.len()).max(1);
                rest = &after[skip.min(after.len())..];
            }
        }
    }
    text.chars()
        .map(|character| {
            if (character as u32) < 0x20 || character == '\u{7F}' {
                '?'
            } else {
                character
            }
        })
        .take(120)
        .collect()
}

/// The XLSX container: few enough entries, none encrypted, none declaring more than a part may
/// inflate to.
pub(crate) fn inspect_workbook(zip: &ZipArchive, max_entries: u64, max_part_size: u64) -> Result<(), FileRejection> {
    if zip.entries().len() as u64 > max_entries {
        return Err(FileRejection::new(RejectionReason::MalformedSpreadsheet));
    }
    for entry in zip.entries() {
        if entry.encrypted() {
            return Err(FileRejection::new(RejectionReason::LegacyOrEncrypted));
        }
        if entry.size > max_part_size {
            return Err(FileRejection::new(RejectionReason::ZipTooLarge));
        }
    }
    Ok(())
}

/// One file entry of an uploaded archive, as its central directory declares it.
#[derive(Debug, Clone)]
pub(crate) struct ArchiveEntry {
    pub(crate) index: usize,
    pub(crate) name: String,
    pub(crate) raw_name: Vec<u8>,
    pub(crate) size: u64,
    pub(crate) compressed_size: u64,
}

/// The caps an uploaded archive is checked against.
#[derive(Debug, Clone)]
pub(crate) struct ArchiveLimits {
    pub(crate) max_files: u64,
    pub(crate) max_uncompressed: u64,
    pub(crate) max_entry_size: u64,
    pub(crate) max_ratio: u64,
    pub(crate) ratio_min_size: u64,
    pub(crate) ignore: Vec<String>,
}

/// An uploaded archive: every file entry, after the count, total, per-entry, ratio, name,
/// symlink and encryption checks on what the central directory declares.
pub(crate) fn inspect_archive(zip: &ZipArchive, limits: &ArchiveLimits) -> Result<Vec<ArchiveEntry>, FileRejection> {
    let count = zip.entries().len() as u64;
    if count > limits.max_files {
        return Err(FileRejection::with(
            RejectionReason::TooManyFiles,
            &[("limit", &limits.max_files), ("actual", &count)],
        ));
    }
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    let mut compressed_total: u64 = 0;
    for entry in zip.entries() {
        if !EntryName::is_safe(&entry.raw_name) {
            return Err(FileRejection::with(
                RejectionReason::ZipUnsafePath,
                &[("name", &printable(&entry.raw_name))],
            ));
        }
        if entry.symlink() {
            return Err(FileRejection::with(
                RejectionReason::ZipSymlink,
                &[("name", &printable(&entry.raw_name))],
            ));
        }
        if entry.encrypted() {
            return Err(FileRejection::with(
                RejectionReason::ZipEncrypted,
                &[("name", &printable(&entry.raw_name))],
            ));
        }
        if entry.name.replace('\\', "/").ends_with('/') || EntryName::ignored(&entry.name, &limits.ignore) {
            continue;
        }
        if entry.size > limits.max_entry_size {
            return Err(FileRejection::with(
                RejectionReason::ZipEntryTooLarge,
                &[("name", &printable(&entry.raw_name))],
            ));
        }
        if entry.size > limits.ratio_min_size && entry.size / entry.compressed_size.max(1) > limits.max_ratio {
            return Err(FileRejection::new(RejectionReason::ZipRatio));
        }
        total = total.saturating_add(entry.size);
        compressed_total = compressed_total.saturating_add(entry.compressed_size);
        if total > limits.max_uncompressed {
            return Err(FileRejection::new(RejectionReason::ZipTooLarge));
        }
        entries.push(ArchiveEntry {
            index: entry.index,
            name: entry.name.clone(),
            raw_name: entry.raw_name.clone(),
            size: entry.size,
            compressed_size: entry.compressed_size,
        });
    }
    if total > limits.ratio_min_size && total / compressed_total.max(1) > limits.max_ratio {
        return Err(FileRejection::new(RejectionReason::ZipRatio));
    }
    Ok(entries)
}

/// Streams one entry to `target`, counting the real inflated bytes against the budget — a
/// header that lies about the size is stopped here, mid-stream.
pub(crate) fn extract(
    zip: &ZipArchive,
    entry: &ArchiveEntry,
    target: &Path,
    budget: &Arc<Mutex<ByteBudget>>,
) -> Result<(), FileRejection> {
    let inconsistent = || FileRejection::new(RejectionReason::ZipInconsistent);
    let central = zip.entries().get(entry.index).ok_or_else(inconsistent)?;
    let mut reader = zip
        .reader(central, Some(Arc::clone(budget)))
        .map_err(|_| inconsistent())?;
    let mut out = File::create(target).map_err(|_| inconsistent())?;
    let mut buffer = vec![0_u8; 65_536];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if is_budget(&error) => {
                let budget = budget.lock().map_err(|_| inconsistent())?;
                let reason = if budget.part > budget.per_part {
                    RejectionReason::ZipEntryTooLarge
                } else if budget.used > budget.total {
                    RejectionReason::ZipTooLarge
                } else {
                    RejectionReason::ZipRatio
                };
                return Err(FileRejection::with(reason, &[("name", &printable(&entry.raw_name))]));
            }
            Err(_) => return Err(inconsistent()),
        };
        if read == 0 {
            break;
        }
        out.write_all(&buffer[..read]).map_err(|_| inconsistent())?;
    }
    Ok(())
}

/// Whether an I/O error is a crossed byte budget.
pub(crate) fn is_budget(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<BudgetExceeded>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked_like_php() {
        assert!(EntryName::is_safe(b"a/b.txt"));
        assert!(!EntryName::is_safe(b"../x"));
        assert!(!EntryName::is_safe(b"a\\..\\x"));
        assert!(!EntryName::is_safe(b"/etc/passwd"));
        assert!(!EntryName::is_safe(b"C:x"));
        assert!(!EntryName::is_safe(b"a\x01"));
        assert!(!EntryName::is_safe(b""));
        assert_eq!(EntryName::basename("a\\b/c.txt/"), "c.txt");
    }

    #[test]
    fn fnmatch_follows_php() {
        let patterns: Vec<String> = ["__MACOSX/*", "*.DS_Store", "Thumbs.db", "desktop.ini"]
            .map(String::from)
            .to_vec();
        assert!(EntryName::ignored("__MACOSX/a/._x.pdf", &patterns));
        assert!(EntryName::ignored("docs/.DS_Store", &patterns));
        assert!(EntryName::ignored("x/Thumbs.db", &patterns));
        assert!(!EntryName::ignored("docs/report.pdf", &patterns));
        assert!(fnmatch(b"a?c", b"abc"));
        assert!(fnmatch(b"[a-c]x", b"bx"));
        assert!(!fnmatch(b"[!a-c]x", b"bx"));
        assert!(fnmatch(b"\\*", b"*"));
        assert!(fnmatch(b"[x", b"[x"));
    }

    #[test]
    fn printable_scrubs_and_cuts() {
        assert_eq!(printable(b"a\x01b\xFFc"), "a?b?c");
        assert_eq!(printable(&[b'x'; 200]).len(), 120);
    }
}
