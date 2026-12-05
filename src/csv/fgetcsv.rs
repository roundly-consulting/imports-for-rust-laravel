//! PHP's `fgetcsv($handle, 0, $delimiter, '"', '')`, byte for byte: lines split on LF only, one
//! trailing CR LF / LF / CR stripped, a quoted field may span lines (the line end is kept), text
//! after a closing quote is appended up to the delimiter, leading whitespace before a quote is
//! skipped, an unquoted field loses one trailing line end, a blank line is `[None]`.

use std::io::{self, BufRead};

/// One record: `None` only for the single field of a blank line.
pub(crate) type Record = Vec<Option<Vec<u8>>>;

/// Reads records from a byte stream, tracking the byte offset each one starts at.
pub(crate) struct Records<R> {
    source: R,
    offset: u64,
    delimiter: u8,
}

const ENCLOSURE: u8 = b'"';

/// The C `isspace()` set.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C)
}

/// Where the content of `line` ends: before one trailing `\r\n`, `\n` or `\r`.
fn trailing(line: &[u8]) -> usize {
    match line {
        [.., b'\r', b'\n'] => line.len() - 2,
        [.., b'\n' | b'\r'] => line.len() - 1,
        _ => line.len(),
    }
}

impl<R: BufRead> Records<R> {
    pub(crate) fn new(source: R, delimiter: u8, offset: u64) -> Self {
        Self {
            source,
            offset,
            delimiter,
        }
    }

    /// The byte offset the next record starts at.
    pub(crate) fn offset(&self) -> u64 {
        self.offset
    }

    fn line(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut line = Vec::new();
        let read = self.source.read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(None);
        }
        self.offset += read as u64;
        Ok(Some(line))
    }

    /// The next record, `None` at the end of the stream.
    pub(crate) fn next_record(&mut self) -> io::Result<Option<Record>> {
        let Some(mut buf) = self.line()? else {
            return Ok(None);
        };
        let delimiter = self.delimiter;
        let mut limit = trailing(&buf);
        let mut line_end: Vec<u8> = buf[limit..].to_vec();
        // How many bytes of input the record has consumed so far (PHP's `temp_len`).
        let mut total = buf.len();
        let mut values: Record = Vec::new();
        let mut first_field = true;
        let mut at = 0_usize;
        loop {
            let mut field: Vec<u8> = Vec::new();
            if at < limit {
                let mut probe = at;
                while probe < buf.len() && buf[probe] != delimiter && is_space(buf[probe]) {
                    probe += 1;
                }
                if probe < limit && buf[probe] == ENCLOSURE {
                    at = probe;
                }
            }
            if first_field && at == limit {
                return Ok(Some(vec![None]));
            }
            first_field = false;
            let more;
            if at < limit && buf[at] == ENCLOSURE {
                at += 1;
                let mut hunk = at;
                // 0: inside the quotes; 2: just after a quote.
                let mut state = 0_u8;
                loop {
                    if at >= limit {
                        if state == 2 {
                            field.extend_from_slice(&buf[hunk..at - 1]);
                            hunk = at;
                            break;
                        }
                        field.extend_from_slice(&buf[hunk..at]);
                        field.extend_from_slice(&line_end);
                        match self.line()? {
                            Some(next) => {
                                total += next.len();
                                buf = next;
                                at = 0;
                                hunk = 0;
                                limit = trailing(&buf);
                                line_end = buf[limit..].to_vec();
                                state = 0;
                                continue;
                            }
                            None => {
                                // An unterminated quote: the rest of the file is the field —
                                // unless the record is one line with no line end at all.
                                if total > limit {
                                    hunk = at;
                                    break;
                                }
                                return Ok(Some(vec![None]));
                            }
                        }
                    }
                    if state == 2 {
                        if buf[at] != ENCLOSURE {
                            field.extend_from_slice(&buf[hunk..at - 1]);
                            hunk = at;
                            break;
                        }
                        field.extend_from_slice(&buf[hunk..at]);
                        at += 1;
                        hunk = at;
                        state = 0;
                    } else {
                        if buf[at] == ENCLOSURE {
                            state = 2;
                        }
                        at += 1;
                    }
                }
                while at < limit && buf[at] != delimiter {
                    at += 1;
                }
                field.extend_from_slice(&buf[hunk.min(at)..at]);
                more = at < limit;
                if more {
                    at += 1;
                }
            } else {
                let start = at;
                while at < limit && buf[at] != delimiter {
                    at += 1;
                }
                field.extend_from_slice(&buf[start..at]);
                let end = trailing(&field);
                field.truncate(end);
                more = at < limit;
                if more {
                    at += 1;
                }
            }
            values.push(Some(field));
            if !more {
                break;
            }
        }
        Ok(Some(values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(input: &[u8], delimiter: u8) -> Vec<Vec<Option<String>>> {
        let mut records = Records::new(input, delimiter, 0);
        let mut out = Vec::new();
        while let Some(record) = records.next_record().unwrap_or(None) {
            out.push(
                record
                    .into_iter()
                    .map(|field| field.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
                    .collect(),
            );
        }
        out
    }

    fn strings(values: &[&str]) -> Vec<Option<String>> {
        values.iter().map(|value| Some((*value).to_owned())).collect()
    }

    #[test]
    fn it_reads_like_php() {
        assert_eq!(all(b"a,b\n1,2", b','), vec![strings(&["a", "b"]), strings(&["1", "2"])]);
        assert_eq!(all(b"a,\n\n", b','), vec![strings(&["a", ""]), vec![None]]);
        assert_eq!(
            all(b"\"x\"tail,\"y\" more\n", b','),
            vec![strings(&["xtail", "y more"])]
        );
        assert_eq!(all(b"  \"x\",y\n", b','), vec![strings(&["x", "y"])]);
        assert_eq!(
            all(b"\"multi\nline\",z\r\n", b','),
            vec![strings(&["multi\nline", "z"])]
        );
        assert_eq!(all(b"\"say \"\"hi\"\"\"\n", b','), vec![strings(&["say \"hi\""])]);
        assert_eq!(all(b"\"open,1\n2,3\n", b','), vec![strings(&["open,1\n2,3\n"])]);
        assert_eq!(all(b"\"open", b','), vec![vec![None]]);
        assert_eq!(all(b"", b','), Vec::<Vec<Option<String>>>::new());
    }
}
