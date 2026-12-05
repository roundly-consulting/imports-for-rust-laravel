//! A1 references, number formats and serial dates (the PHP twin's `CellReference`,
//! `NumberFormat` and `SerialDate`).

use std::sync::LazyLock;

use jiff::civil::date;
use jiff::tz::TimeZone;
use regex::Regex;

use crate::values::numbers;

static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$?([A-Za-z]{1,3})\$?\d*$").unwrap_or_else(|_| unreachable!()));
static ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)$").unwrap_or_else(|_| unreachable!()));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"]*""#).unwrap_or_else(|_| unreachable!()));
static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\.").unwrap_or_else(|_| unreachable!()));
static ELAPSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\[(h+|m+|s+)\]").unwrap_or_else(|_| unreachable!()));
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]").unwrap_or_else(|_| unreachable!()));
static FILLERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[_*].").unwrap_or_else(|_| unreachable!()));

/// A1-style references: column letters to a 0-based index and back (`A` → 0, `XFD` → 16383).
pub struct CellReference;

impl CellReference {
    /// The 0-based column of a reference (`B7` → 1), `None` when it isn't one.
    #[must_use]
    pub fn column(reference: &str) -> Option<usize> {
        let captures = REFERENCE.captures(reference)?;
        let letters = captures.get(1)?.as_str().to_ascii_uppercase();
        let mut index = 0_usize;
        for letter in letters.bytes() {
            index = index * 26 + usize::from(letter - b'A' + 1);
        }
        Some(index - 1)
    }

    /// The row number at the end of a reference.
    #[must_use]
    pub fn row(reference: &str) -> Option<u64> {
        ROW.captures(reference)?.get(1)?.as_str().parse().ok()
    }

    /// The letters of a 0-based column (`0` → `A`).
    #[must_use]
    pub fn letters(index: usize) -> String {
        let mut letters = Vec::new();
        let mut index = index + 1;
        while index > 0 {
            let remainder = (index - 1) % 26;
            letters.push(b'A' + u8::try_from(remainder).unwrap_or(0));
            index = (index - 1) / 26;
        }
        letters.reverse();
        String::from_utf8(letters).unwrap_or_default()
    }
}

/// Which number formats make a numeric cell a date (or a time of day).
pub(crate) struct NumberFormat;

impl NumberFormat {
    const TIME_ONLY: [u32; 7] = [18, 19, 20, 21, 45, 46, 47];

    pub(crate) fn is_date(id: u32, code: Option<&str>) -> bool {
        match code {
            None => matches!(id, 14..=22 | 27..=36 | 45..=47 | 50..=58),
            Some(code) => !Self::tokens(code).is_empty(),
        }
    }

    pub(crate) fn is_time_only(id: u32, code: Option<&str>) -> bool {
        match code {
            None => Self::TIME_ONLY.contains(&id),
            Some(code) => {
                let tokens = Self::tokens(code);
                !tokens.is_empty() && !tokens.contains(['y', 'd']) && tokens.contains(['h', 's'])
            }
        }
    }

    fn tokens(code: &str) -> String {
        let section = Self::first_section(code);
        let section = QUOTED.replace_all(section, "");
        let section = ESCAPED.replace_all(&section, "");
        let elapsed = ELAPSED.is_match(&section);
        let section = BRACKETS.replace_all(&section, "");
        let section = FILLERS.replace_all(&section, "");
        let letters: String = section
            .chars()
            .filter(|character| matches!(character.to_ascii_lowercase(), 'y' | 'm' | 'd' | 'h' | 's'))
            .map(|character| character.to_ascii_lowercase())
            .collect();
        format!("{}{letters}", if elapsed { "h" } else { "" })
    }

    fn first_section(code: &str) -> &str {
        let bytes = code.as_bytes();
        let mut in_quote = false;
        let mut index = 0;
        while index < bytes.len() {
            match bytes[index] {
                b'"' => in_quote = !in_quote,
                b'\\' => index += 1,
                b';' if !in_quote => return &code[..index],
                _ => {}
            }
            index += 1;
        }
        code
    }
}

/// Excel serial dates, as wall-clock time in a time zone (a time in a DST gap moves forward).
pub struct SerialDate;

impl SerialDate {
    /// 9999-12-31 in the 1900 system.
    pub const MAX: i64 = 2_958_465;
    /// 9999-12-31 in the 1904 system (1,462 days later).
    pub const MAX_1904: i64 = Self::MAX - 1_462;

    /// The date a serial stands for; `None` when it isn't numeric or is out of range (including
    /// Lotus' phantom 1900-02-29, serial 60).
    #[must_use]
    pub fn to_date(serial: &str, date1904: bool, timezone: &TimeZone) -> Option<jiff::civil::DateTime> {
        if !numbers::is_numeric(serial) {
            return None;
        }
        let value = numbers::to_float(serial);
        let max = if date1904 { Self::MAX_1904 } else { Self::MAX };
        #[allow(clippy::cast_precision_loss)]
        let ceiling = (max + 1) as f64;
        if value < 0.0 || value >= ceiling || (!date1904 && (60.0..61.0).contains(&value)) {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let mut days = value.floor() as i64;
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let mut seconds = ((value - days as f64) * 86_400.0).round() as i64;
        if seconds >= 86_400 {
            days += 1;
            seconds -= 86_400;
        }
        let epoch = if date1904 {
            date(1904, 1, 1)
        } else if days < 60 {
            date(1899, 12, 31)
        } else {
            date(1899, 12, 30)
        };
        let civil = epoch
            .to_datetime(jiff::civil::Time::midnight())
            .checked_add(jiff::SignedDuration::from_secs(
                days.checked_mul(86_400)?.checked_add(seconds)?,
            ))
            .ok()?;
        Some(crate::values::dates::wall(civil, timezone))
    }
}
