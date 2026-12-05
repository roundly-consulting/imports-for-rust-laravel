//! Writing a ZIP archive: deflated entries streamed into a seekable file, each local header
//! patched with its CRC and sizes once the entry is written, then the central directory.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use miniz_oxide::deflate::core::{CompressorOxide, create_comp_flags_from_zip_params};
use miniz_oxide::deflate::stream::deflate;
use miniz_oxide::{MZFlush, MZStatus};

use super::CRC32;

/// 1980-01-01 00:00 in MS-DOS format: fixed, so the same input gives the same archive.
const DOS_DATE: u16 = 0x0021;
const DOS_TIME: u16 = 0;

#[derive(Debug)]
struct Written {
    name: Vec<u8>,
    crc: u32,
    compressed: u64,
    size: u64,
    offset: u64,
    utf8: bool,
}

/// A ZIP archive being written.
#[derive(Debug)]
pub(crate) struct ZipWriter {
    out: File,
    entries: Vec<Written>,
}

fn narrow(value: u64) -> io::Result<u32> {
    u32::try_from(value).map_err(|_| io::Error::other("entry too large for a ZIP without ZIP64"))
}

impl ZipWriter {
    pub(crate) fn new(out: File) -> Self {
        Self {
            out,
            entries: Vec::new(),
        }
    }

    /// Adds one deflated entry, streamed from `source`.
    pub(crate) fn add(&mut self, name: &str, mut source: impl Read) -> io::Result<()> {
        let offset = self.out.stream_position()?;
        let utf8 = !name.is_ascii();
        let flags: u16 = if utf8 { 0x0800 } else { 0 };
        let name_length = u16::try_from(name.len()).map_err(|_| io::Error::other("entry name too long"))?;
        let mut header = Vec::with_capacity(30 + name.len());
        header.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        header.extend_from_slice(&20_u16.to_le_bytes());
        header.extend_from_slice(&flags.to_le_bytes());
        header.extend_from_slice(&8_u16.to_le_bytes());
        header.extend_from_slice(&DOS_TIME.to_le_bytes());
        header.extend_from_slice(&DOS_DATE.to_le_bytes());
        header.extend_from_slice(&[0_u8; 12]);
        header.extend_from_slice(&name_length.to_le_bytes());
        header.extend_from_slice(&0_u16.to_le_bytes());
        header.extend_from_slice(name.as_bytes());
        self.out.write_all(&header)?;

        let mut compressor = CompressorOxide::new(create_comp_flags_from_zip_params(6, 0, 0));
        let mut digest = CRC32.digest();
        let mut input = vec![0_u8; 64 * 1024];
        let mut output = vec![0_u8; 64 * 1024];
        let mut size: u64 = 0;
        let mut compressed: u64 = 0;
        loop {
            let read = source.read(&mut input)?;
            let finishing = read == 0;
            digest.update(&input[..read]);
            size += read as u64;
            let mut pending = &input[..read];
            loop {
                let flush = if finishing { MZFlush::Finish } else { MZFlush::None };
                let result = deflate(&mut compressor, pending, &mut output, flush);
                let status = result.status.map_err(|_| io::Error::other("deflate failed"))?;
                pending = &pending[result.bytes_consumed..];
                self.out.write_all(&output[..result.bytes_written])?;
                compressed += result.bytes_written as u64;
                if finishing {
                    if status == MZStatus::StreamEnd {
                        break;
                    }
                } else if pending.is_empty() && result.bytes_written < output.len() {
                    break;
                }
            }
            if finishing {
                break;
            }
        }
        let crc = digest.finalize();
        let end = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(offset + 14))?;
        self.out.write_all(&crc.to_le_bytes())?;
        self.out.write_all(&narrow(compressed)?.to_le_bytes())?;
        self.out.write_all(&narrow(size)?.to_le_bytes())?;
        self.out.seek(SeekFrom::Start(end))?;
        self.entries.push(Written {
            name: name.as_bytes().to_vec(),
            crc,
            compressed,
            size,
            offset,
            utf8,
        });
        Ok(())
    }

    /// Writes the central directory and closes the archive.
    pub(crate) fn finish(mut self) -> io::Result<()> {
        let start = self.out.stream_position()?;
        let mut directory = Vec::new();
        for entry in &self.entries {
            directory.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            // Made by: Unix (3), spec 2.0; needed 2.0.
            directory.extend_from_slice(&0x0314_u16.to_le_bytes());
            directory.extend_from_slice(&20_u16.to_le_bytes());
            directory.extend_from_slice(&(if entry.utf8 { 0x0800_u16 } else { 0 }).to_le_bytes());
            directory.extend_from_slice(&8_u16.to_le_bytes());
            directory.extend_from_slice(&DOS_TIME.to_le_bytes());
            directory.extend_from_slice(&DOS_DATE.to_le_bytes());
            directory.extend_from_slice(&entry.crc.to_le_bytes());
            directory.extend_from_slice(&narrow(entry.compressed)?.to_le_bytes());
            directory.extend_from_slice(&narrow(entry.size)?.to_le_bytes());
            let name_length = u16::try_from(entry.name.len()).map_err(|_| io::Error::other("entry name too long"))?;
            directory.extend_from_slice(&name_length.to_le_bytes());
            directory.extend_from_slice(&[0_u8; 8]);
            // A regular file, rw-r--r--.
            directory.extend_from_slice(&(0o100_644_u32 << 16).to_le_bytes());
            directory.extend_from_slice(&narrow(entry.offset)?.to_le_bytes());
            directory.extend_from_slice(&entry.name);
        }
        self.out.write_all(&directory)?;
        let count = u16::try_from(self.entries.len()).map_err(|_| io::Error::other("too many entries"))?;
        let mut end = Vec::with_capacity(22);
        end.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        end.extend_from_slice(&[0_u8; 4]);
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&narrow(directory.len() as u64)?.to_le_bytes());
        end.extend_from_slice(&narrow(start)?.to_le_bytes());
        end.extend_from_slice(&0_u16.to_le_bytes());
        self.out.write_all(&end)?;
        self.out.flush()?;
        self.out.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::enums::RejectionReason;
    use crate::zip::{ByteBudget, ZipArchive};

    #[test]
    fn what_is_written_reads_back() {
        let dir = std::env::temp_dir().join(format!("imports-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join("round.zip");
        let mut writer = ZipWriter::new(File::create(&path).ok().unwrap_or_else(|| unreachable!()));
        let big = "row,".repeat(100_000);
        assert!(writer.add("a.txt", "hello".as_bytes()).is_ok());
        assert!(writer.add("dir/big.csv", big.as_bytes()).is_ok());
        assert!(writer.add("é.txt", &b""[..]).is_ok());
        assert!(writer.finish().is_ok());

        let zip = ZipArchive::open(&path, RejectionReason::UnsupportedFormat)
            .ok()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(zip.entries().len(), 3);
        let entry = zip.find("dir/big.csv").cloned().unwrap_or_else(|| unreachable!());
        let content = zip.read_to_vec(&entry, 1 << 30).ok().flatten().unwrap_or_default();
        assert_eq!(content.len(), big.len());
        assert!(zip.find("é.txt").is_some());

        let budget = Arc::new(Mutex::new(ByteBudget::new(1000, 10_000, None, 0)));
        let mut reader = zip.reader(&entry, Some(budget)).ok().unwrap_or_else(|| unreachable!());
        let mut sink = Vec::new();
        assert!(reader.read_to_end(&mut sink).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
