//! A minimal ZIP container, hand-written on `miniz_oxide` + `crc` (plan D12): the reader behind
//! XLSX workbooks and file-batch archives, and the writer behind the XLSX writer.
//!
//! The reader is the PHP twin's `ZipGuard` + libzip's `CHECKCONS` open: the central directory is
//! read once and every local header is checked against it; entry names are metadata only and
//! never a path on disk; every inflated byte is counted against a [`ByteBudget`] while it streams,
//! so a header that lies about its size is stopped mid-stream; the CRC is checked at the end.

mod guard;
mod reader;
mod writer;

pub(crate) use guard::{ArchiveEntry, ArchiveLimits, EntryName, extract, inspect_archive, inspect_workbook, printable};
pub(crate) use reader::{ByteBudget, Entry, EntryReader, ZipArchive};
pub(crate) use writer::ZipWriter;

/// The CRC-32 ZIP uses.
pub(crate) static CRC32: crc::Crc<u32> = crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC);
