//! Reading a ZIP archive: the central directory, the local-header consistency check and the
//! streaming inflater with its byte budget.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use super::CRC32;
use crate::enums::RejectionReason;
use crate::error::FileRejection;

const EOCD: u32 = 0x0605_4b50;
const ZIP64_EOCD: u32 = 0x0606_4b50;
const ZIP64_LOCATOR: u32 = 0x0706_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;
/// The ZIP `version made by` host for Unix (its external attributes hold a mode).
const UNIX: u8 = 3;

/// Counts the real inflated bytes of every part one read opens — declared sizes are never
/// trusted. `per_part` caps one part, `total` all of them together, and `ratio` (when set) the
/// actual compression ratio of a part larger than `ratio_min_size`.
#[derive(Debug, Clone)]
pub(crate) struct ByteBudget {
    pub(crate) per_part: u64,
    pub(crate) total: u64,
    pub(crate) ratio: Option<u64>,
    pub(crate) ratio_min_size: u64,
    pub(crate) used: u64,
    pub(crate) part: u64,
    pub(crate) compressed: u64,
    pub(crate) exceeded: bool,
}

impl ByteBudget {
    pub(crate) fn new(per_part: u64, total: u64, ratio: Option<u64>, ratio_min_size: u64) -> Self {
        Self {
            per_part,
            total,
            ratio,
            ratio_min_size,
            used: 0,
            part: 0,
            compressed: 1,
            exceeded: false,
        }
    }

    pub(crate) fn start_part(&mut self, compressed_size: u64) {
        self.part = 0;
        self.compressed = compressed_size.max(1);
    }

    /// Accounts for `bytes` more inflated bytes; false once any cap is crossed.
    pub(crate) fn consume(&mut self, bytes: u64) -> bool {
        self.part = self.part.saturating_add(bytes);
        self.used = self.used.saturating_add(bytes);
        let over_ratio = self
            .ratio
            .is_some_and(|ratio| self.part > self.ratio_min_size && self.part / self.compressed > ratio);
        if self.part > self.per_part || self.used > self.total || over_ratio {
            self.exceeded = true;
        }
        !self.exceeded
    }
}

/// The most entries an archive may declare, and the rejection for more.
pub(crate) struct EntryCap<'a> {
    pub(crate) max: u64,
    pub(crate) refuse: &'a dyn Fn(u64) -> FileRejection,
}

/// One entry of the central directory.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub(crate) index: usize,
    /// The raw name bytes (metadata only, never a path).
    pub(crate) raw_name: Vec<u8>,
    /// The name, decoded lossily for comparisons and display.
    pub(crate) name: String,
    pub(crate) flags: u16,
    pub(crate) method: u16,
    pub(crate) crc: u32,
    pub(crate) compressed_size: u64,
    pub(crate) size: u64,
    pub(crate) local_offset: u64,
    pub(crate) external_attributes: u32,
    pub(crate) host: u8,
    /// Where the entry's data starts (after its local header).
    pub(crate) data_offset: u64,
}

impl Entry {
    /// Whether the entry is encrypted (traditional or strong encryption).
    pub(crate) fn encrypted(&self) -> bool {
        self.flags & 0x0001 != 0 || self.flags & 0x0040 != 0 || self.method == 99
    }

    /// Whether the entry is a Unix symbolic link.
    pub(crate) fn symlink(&self) -> bool {
        self.host == UNIX && (self.external_attributes >> 16) & 0o170_000 == 0o120_000
    }
}

/// An opened archive: its central directory, checked against every local header.
#[derive(Debug)]
pub(crate) struct ZipArchive {
    path: PathBuf,
    entries: Vec<Entry>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let slice = bytes.get(at..at + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    let slice = bytes.get(at..at + 8)?;
    let mut array = [0_u8; 8];
    array.copy_from_slice(slice);
    Some(u64::from_le_bytes(array))
}

fn read_at(file: &mut File, offset: u64, length: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buffer = vec![0_u8; length];
    file.read_exact(&mut buffer)?;
    Ok(buffer)
}

/// Code page 437's upper half (`0x80`–`0xFF`), as libzip maps it to Unicode.
const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', //
    'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', //
    'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', //
    '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', //
    '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', //
    '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', //
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', //
    '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

/// The decoded form of a name, as libzip guesses it: UTF-8 when valid, else code page 437 (the
/// encoding of archives from before the UTF-8 flag). Control bytes stay as they are: such names
/// are refused before they are shown.
fn decode_name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(name) => name.to_owned(),
        Err(_) => raw
            .iter()
            .map(|byte| {
                if *byte < 0x80 {
                    char::from(*byte)
                } else {
                    CP437_HIGH[usize::from(*byte - 0x80)]
                }
            })
            .collect(),
    }
}

impl ZipArchive {
    /// Opens the archive read-only with the consistency check: no central directory at all is
    /// `on_failure`; a directory that disagrees with the file is `zip_inconsistent`.
    #[cfg(test)]
    pub(crate) fn open(path: &Path, on_failure: RejectionReason) -> Result<Self, FileRejection> {
        Self::open_capped(path, on_failure, None)
    }

    /// [`open`](Self::open), refusing with `cap`'s rejection an archive that declares more
    /// entries than `cap` allows, before a single entry is read.
    // One flow, step for step the PHP twin's; split up, it reads worse.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn open_capped(
        path: &Path,
        on_failure: RejectionReason,
        cap: Option<&EntryCap<'_>>,
    ) -> Result<Self, FileRejection> {
        let inconsistent = || FileRejection::new(RejectionReason::ZipInconsistent);
        let mut file = File::open(path).map_err(|_| FileRejection::new(RejectionReason::Unreadable))?;
        let length = file
            .metadata()
            .map_err(|_| FileRejection::new(RejectionReason::Unreadable))?
            .len();
        if length < 22 {
            return Err(FileRejection::new(on_failure));
        }
        let tail_length = length.min(22 + 65_535);
        let tail_start = length - tail_length;
        let tail = read_at(
            &mut file,
            tail_start,
            usize::try_from(tail_length).map_err(|_| inconsistent())?,
        )
        .map_err(|_| FileRejection::new(on_failure))?;
        let Some(eocd) = (0..=tail.len() - 22).rev().find(|at| {
            u32_at(&tail, *at) == Some(EOCD)
                && u16_at(&tail, at + 20).is_some_and(|comment| *at + 22 + usize::from(comment) <= tail.len())
        }) else {
            return Err(FileRejection::new(on_failure));
        };
        let field16 = |at: usize| u16_at(&tail, eocd + at).ok_or_else(inconsistent);
        let field32 = |at: usize| u32_at(&tail, eocd + at).ok_or_else(inconsistent);
        if field16(4)? != 0 || field16(6)? != 0 {
            // Multi-disk archives are not supported (libzip refuses them too).
            return Err(FileRejection::new(on_failure));
        }
        let mut count = u64::from(field16(10)?);
        let mut directory_size = u64::from(field32(12)?);
        let mut directory_offset = u64::from(field32(16)?);
        let eocd_position = tail_start + eocd as u64;
        if (count == 0xFFFF || directory_size == 0xFFFF_FFFF || directory_offset == 0xFFFF_FFFF) && eocd_position >= 20
        {
            let locator = read_at(&mut file, eocd_position - 20, 20).map_err(|_| inconsistent())?;
            if u32_at(&locator, 0) == Some(ZIP64_LOCATOR) {
                let record_offset = u64_at(&locator, 8).ok_or_else(inconsistent)?;
                if record_offset.checked_add(56).is_none_or(|end| end > length) {
                    return Err(inconsistent());
                }
                let record = read_at(&mut file, record_offset, 56).map_err(|_| inconsistent())?;
                if u32_at(&record, 0) != Some(ZIP64_EOCD) {
                    return Err(inconsistent());
                }
                count = u64_at(&record, 32).ok_or_else(inconsistent)?;
                directory_size = u64_at(&record, 40).ok_or_else(inconsistent)?;
                directory_offset = u64_at(&record, 48).ok_or_else(inconsistent)?;
            }
        }
        if directory_offset
            .checked_add(directory_size)
            .is_none_or(|end| end > length)
        {
            return Err(inconsistent());
        }
        // Every central header is at least 46 bytes: a count the directory can't hold is a lie.
        if count.saturating_mul(46) > directory_size {
            return Err(inconsistent());
        }
        // The cap comes after the cheap consistency checks (a lying count is `zip_inconsistent`,
        // as libzip's check reports it) and before a single directory byte is read.
        if let Some(cap) = cap
            && count > cap.max
        {
            return Err((cap.refuse)(count));
        }
        let directory = read_at(
            &mut file,
            directory_offset,
            usize::try_from(directory_size).map_err(|_| inconsistent())?,
        )
        .map_err(|_| inconsistent())?;
        let mut entries = Vec::new();
        let mut at = 0_usize;
        for index in 0..count {
            let index = usize::try_from(index).map_err(|_| inconsistent())?;
            if u32_at(&directory, at) != Some(CENTRAL) {
                return Err(inconsistent());
            }
            let made_by = u16_at(&directory, at + 4).ok_or_else(inconsistent)?;
            let flags = u16_at(&directory, at + 8).ok_or_else(inconsistent)?;
            let method = u16_at(&directory, at + 10).ok_or_else(inconsistent)?;
            let crc = u32_at(&directory, at + 16).ok_or_else(inconsistent)?;
            let mut compressed_size = u64::from(u32_at(&directory, at + 20).ok_or_else(inconsistent)?);
            let mut size = u64::from(u32_at(&directory, at + 24).ok_or_else(inconsistent)?);
            let name_length = usize::from(u16_at(&directory, at + 28).ok_or_else(inconsistent)?);
            let extra_length = usize::from(u16_at(&directory, at + 30).ok_or_else(inconsistent)?);
            let comment_length = usize::from(u16_at(&directory, at + 32).ok_or_else(inconsistent)?);
            let external_attributes = u32_at(&directory, at + 38).ok_or_else(inconsistent)?;
            let mut local_offset = u64::from(u32_at(&directory, at + 42).ok_or_else(inconsistent)?);
            let raw_name = directory
                .get(at + 46..at + 46 + name_length)
                .ok_or_else(inconsistent)?
                .to_vec();
            let extra = directory
                .get(at + 46 + name_length..at + 46 + name_length + extra_length)
                .ok_or_else(inconsistent)?;
            Self::zip64_extra(extra, &mut size, &mut compressed_size, &mut local_offset);
            at += 46 + name_length + extra_length + comment_length;
            let [host, _] = made_by.to_be_bytes();
            entries.push(Entry {
                index,
                name: decode_name(&raw_name),
                raw_name,
                flags,
                method,
                crc,
                compressed_size,
                size,
                local_offset,
                external_attributes,
                host,
                data_offset: 0,
            });
        }
        for entry in &mut entries {
            entry.data_offset = Self::check_local(&mut file, entry, directory_offset)?;
        }
        Ok(Self {
            path: path.to_path_buf(),
            entries,
        })
    }

    fn zip64_extra(extra: &[u8], size: &mut u64, compressed: &mut u64, offset: &mut u64) {
        let mut at = 0;
        while at + 4 <= extra.len() {
            let (Some(id), Some(length)) = (u16_at(extra, at), u16_at(extra, at + 2)) else {
                return;
            };
            let length = usize::from(length);
            if id == 0x0001 {
                let mut cursor = at + 4;
                let end = at + 4 + length;
                for value in [&mut *size, &mut *compressed, &mut *offset] {
                    if *value == 0xFFFF_FFFF && cursor + 8 <= end {
                        if let Some(wide) = u64_at(extra, cursor) {
                            *value = wide;
                        }
                        cursor += 8;
                    }
                }
                return;
            }
            at += 4 + length;
        }
    }

    /// The local header agrees with the central one; returns where the data starts.
    fn check_local(file: &mut File, entry: &Entry, directory_offset: u64) -> Result<u64, FileRejection> {
        let inconsistent = || FileRejection::new(RejectionReason::ZipInconsistent);
        if entry.local_offset.saturating_add(30) > directory_offset {
            return Err(inconsistent());
        }
        let header = read_at(file, entry.local_offset, 30).map_err(|_| inconsistent())?;
        if u32_at(&header, 0) != Some(LOCAL) {
            return Err(inconsistent());
        }
        let method = u16_at(&header, 8).ok_or_else(inconsistent)?;
        let flags = u16_at(&header, 6).ok_or_else(inconsistent)?;
        let crc = u32_at(&header, 14).ok_or_else(inconsistent)?;
        let compressed = u32_at(&header, 18).ok_or_else(inconsistent)?;
        let size = u32_at(&header, 22).ok_or_else(inconsistent)?;
        let name_length = u16_at(&header, 26).ok_or_else(inconsistent)?;
        let extra_length = u16_at(&header, 28).ok_or_else(inconsistent)?;
        if method != entry.method || usize::from(name_length) != entry.raw_name.len() {
            return Err(inconsistent());
        }
        let name = read_at(file, entry.local_offset + 30, usize::from(name_length)).map_err(|_| inconsistent())?;
        if name != entry.raw_name {
            return Err(inconsistent());
        }
        // Without a data descriptor the local header carries the CRC and sizes too.
        if flags & 0x0008 == 0 {
            let wide = |value: u32, full: u64| value == 0xFFFF_FFFF || u64::from(value) == full;
            if crc != entry.crc || !wide(compressed, entry.compressed_size) || !wide(size, entry.size) {
                return Err(inconsistent());
            }
        }
        let data = entry.local_offset + 30 + u64::from(name_length) + u64::from(extra_length);
        if data.saturating_add(entry.compressed_size) > directory_offset {
            return Err(inconsistent());
        }
        Ok(data)
    }

    /// The entries, in central-directory order.
    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entry with this exact name.
    pub(crate) fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// A streaming reader of one entry's inflated bytes, counted against `budget`.
    pub(crate) fn reader(&self, entry: &Entry, budget: Option<Arc<Mutex<ByteBudget>>>) -> io::Result<EntryReader> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(entry.data_offset))?;
        if let Some(budget) = &budget {
            budget
                .lock()
                .map_err(|_| io::Error::other("budget"))?
                .start_part(entry.compressed_size);
        }
        Ok(EntryReader {
            source: file.take(entry.compressed_size),
            method: entry.method,
            inflater: InflateState::new_boxed(DataFormat::Raw),
            input: vec![0_u8; 32 * 1024],
            input_start: 0,
            input_end: 0,
            input_done: false,
            finished: false,
            digest: CRC32.digest(),
            expected_crc: entry.crc,
            budget,
            checked: false,
        })
    }

    /// The whole entry, when it is at most `max` bytes (else `None`).
    #[cfg(test)]
    pub(crate) fn read_to_vec(&self, entry: &Entry, max: u64) -> io::Result<Option<Vec<u8>>> {
        let mut reader = self.reader(entry, None)?;
        let mut buffer = Vec::new();
        let read = (&mut reader).take(max + 1).read_to_end(&mut buffer)?;
        Ok((read as u64 <= max).then_some(buffer))
    }
}

/// The marker error a crossed byte budget reads as.
#[derive(Debug)]
pub(crate) struct BudgetExceeded;

impl std::fmt::Display for BudgetExceeded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the inflated size crossed its budget")
    }
}

impl std::error::Error for BudgetExceeded {}

/// The inflated bytes of one entry, CRC-checked at the end.
pub(crate) struct EntryReader {
    source: io::Take<File>,
    method: u16,
    inflater: Box<InflateState>,
    input: Vec<u8>,
    input_start: usize,
    input_end: usize,
    input_done: bool,
    finished: bool,
    digest: crc::Digest<'static, u32>,
    expected_crc: u32,
    budget: Option<Arc<Mutex<ByteBudget>>>,
    checked: bool,
}

impl std::fmt::Debug for EntryReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EntryReader")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

impl EntryReader {
    fn produce(&mut self, output: &mut [u8]) -> io::Result<usize> {
        match self.method {
            0 => self.source.read(output),
            8 => loop {
                if self.finished {
                    return Ok(0);
                }
                if self.input_start == self.input_end && !self.input_done {
                    let read = self.source.read(&mut self.input)?;
                    self.input_start = 0;
                    self.input_end = read;
                    self.input_done = read == 0;
                }
                let flush = if self.input_done {
                    MZFlush::Finish
                } else {
                    MZFlush::None
                };
                let result = inflate(
                    &mut self.inflater,
                    &self.input[self.input_start..self.input_end],
                    output,
                    flush,
                );
                self.input_start += result.bytes_consumed;
                match result.status {
                    Ok(MZStatus::StreamEnd) => self.finished = true,
                    Ok(_) | Err(MZError::Buf) => {
                        if result.bytes_written == 0 && self.input_done && self.input_start == self.input_end {
                            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated deflate stream"));
                        }
                    }
                    Err(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid deflate stream")),
                }
                if result.bytes_written > 0 {
                    return Ok(result.bytes_written);
                }
            },
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported compression method",
            )),
        }
    }
}

impl Read for EntryReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let read = self.produce(output)?;
        if read == 0 {
            if !self.checked {
                self.checked = true;
                if self.digest.clone().finalize() != self.expected_crc {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "CRC mismatch"));
                }
            }
            return Ok(0);
        }
        self.digest.update(&output[..read]);
        if let Some(budget) = &self.budget {
            let mut budget = budget.lock().map_err(|_| io::Error::other("budget"))?;
            if !budget.consume(read as u64) {
                return Err(io::Error::other(BudgetExceeded));
            }
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(bytes: &[u8]) -> std::path::PathBuf {
        let path = crate::goldens::temp("zip");
        std::fs::write(&path, bytes).unwrap_or_else(|_| panic!("write"));
        path
    }

    #[test]
    fn a_zip64_locator_past_the_end_is_inconsistent_not_an_overflow() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&ZIP64_LOCATOR.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&(u64::MAX - 10).to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&EOCD.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]);
        bytes.extend_from_slice(&[0xFF; 8]);
        bytes.extend_from_slice(&[0, 0]);
        let path = temp(&bytes);
        let opened = ZipArchive::open(&path, RejectionReason::UnsupportedFormat);
        assert!(matches!(opened, Err(rejection) if rejection.reason == RejectionReason::ZipInconsistent));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_entry_cap_refuses_before_any_entry_is_read() {
        let path = crate::goldens::temp("zip");
        let mut zip = crate::zip::ZipWriter::new(std::fs::File::create(&path).unwrap_or_else(|_| panic!("file")));
        for name in ["a.txt", "b.txt", "c.txt"] {
            zip.add(name, b"x".as_slice()).unwrap_or_else(|_| panic!("add"));
        }
        zip.finish().unwrap_or_else(|_| panic!("finish"));
        // Break the first central header: reading the entries would call the archive inconsistent.
        let mut bytes = std::fs::read(&path).unwrap_or_else(|_| panic!("read"));
        let at = bytes
            .windows(4)
            .position(|window| window == CENTRAL.to_le_bytes())
            .unwrap_or_else(|| panic!("central"));
        bytes[at] = 0;
        std::fs::write(&path, &bytes).unwrap_or_else(|_| panic!("write"));
        let refuse = |count: u64| FileRejection::with(RejectionReason::TooManyFiles, &[("actual", &count)]);
        let cap = EntryCap {
            max: 2,
            refuse: &refuse,
        };
        let opened = ZipArchive::open_capped(&path, RejectionReason::ZipInconsistent, Some(&cap));
        assert!(matches!(opened, Err(rejection) if rejection.reason == RejectionReason::TooManyFiles));
        let fine = EntryCap {
            max: 3,
            refuse: &refuse,
        };
        let opened = ZipArchive::open_capped(&path, RejectionReason::ZipInconsistent, Some(&fine));
        assert!(matches!(opened, Err(rejection) if rejection.reason == RejectionReason::ZipInconsistent));
        let _ = std::fs::remove_file(path);
    }
}
