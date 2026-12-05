//! PHP date formats (`Y-m-d`, `d.m.Y`, `j.n.Y H:i`, …): reading a value the way
//! `CarbonImmutable::createFromFormat('!'.$format, …)` followed by the twin's round-trip check
//! does, and formatting a date with a format.
//!
//! A value is accepted only when formatting the parsed date gives the value back, so only the
//! canonical spelling of each format is read (PHP's parser is laxer, but the twin's round trip
//! refuses everything else too). Supported letters: `d D j l N w m M F n Y y a A g G h H i s U`;
//! `\` escapes the next character; anything else is a literal.

use jiff::ZonedDateTime;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use std::fmt::Write as _;

const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A wall-clock time as PHP labels it in `timezone`: a time in a DST gap moves forward (`02:30`
/// on a spring-forward day reads `03:30`); a time jiff can't place (past 9999-12-30 22:00 UTC)
/// stays as it is.
#[must_use]
pub fn wall(datetime: DateTime, timezone: &TimeZone) -> DateTime {
    timezone
        .to_zoned_datetime(datetime)
        .map_or(datetime, |zoned| zoned.datetime())
}

/// Formats a date with a PHP format.
#[must_use]
pub fn format(date: &ZonedDateTime, format: &str) -> String {
    format_with(
        date.datetime(),
        Some(date.timestamp().as_second()),
        date.time_zone().iana_name().unwrap_or("UTC"),
        format,
    )
}

/// Formats a wall-clock time with a PHP format (`U` and `e` as if it were UTC).
#[must_use]
pub fn format_civil(date: DateTime, format: &str) -> String {
    format_with(date, None, "UTC", format)
}

fn format_with(date: DateTime, timestamp: Option<i64>, zone: &str, format: &str) -> String {
    let mut out = String::new();
    let mut characters = format.chars();
    let hour = date.hour();
    let twelve = match hour % 12 {
        0 => 12,
        other => other,
    };
    let weekday = usize::try_from(date.weekday().to_monday_zero_offset()).unwrap_or(0);
    let month = usize::try_from(date.month() - 1).unwrap_or(0);
    while let Some(letter) = characters.next() {
        match letter {
            'd' => {
                let _ = write!(out, "{:02}", date.day());
            }
            'D' => out.push_str(&DAYS[weekday][..3]),
            'j' => out.push_str(&date.day().to_string()),
            'l' => out.push_str(DAYS[weekday]),
            'N' => out.push_str(&(weekday + 1).to_string()),
            'w' => out.push_str(&((weekday + 1) % 7).to_string()),
            'm' => {
                let _ = write!(out, "{:02}", date.month());
            }
            'M' => out.push_str(&MONTHS[month][..3]),
            'F' => out.push_str(MONTHS[month]),
            'n' => out.push_str(&date.month().to_string()),
            'Y' => {
                let year = date.year();
                if year < 0 {
                    let _ = write!(out, "-{:04}", -i32::from(year));
                } else {
                    let _ = write!(out, "{year:04}");
                }
            }
            'y' => {
                let _ = write!(out, "{:02}", date.year().rem_euclid(100));
            }
            'a' => out.push_str(if hour < 12 { "am" } else { "pm" }),
            'A' => out.push_str(if hour < 12 { "AM" } else { "PM" }),
            'g' => out.push_str(&twelve.to_string()),
            'G' => out.push_str(&hour.to_string()),
            'h' => {
                let _ = write!(out, "{twelve:02}");
            }
            'H' => {
                let _ = write!(out, "{hour:02}");
            }
            'i' => {
                let _ = write!(out, "{:02}", date.minute());
            }
            's' => {
                let _ = write!(out, "{:02}", date.second());
            }
            'U' => out.push_str(
                &timestamp
                    .unwrap_or_else(|| {
                        jiff::tz::TimeZone::UTC
                            .to_zoned_datetime(date)
                            .map_or(0, |zoned| zoned.timestamp().as_second())
                    })
                    .to_string(),
            ),
            'e' => out.push_str(zone),
            '\\' => {
                if let Some(escaped) = characters.next() {
                    out.push(escaped);
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[derive(Default)]
struct Parsed {
    year: Option<i64>,
    month: Option<i64>,
    day: Option<i64>,
    hour: Option<i64>,
    minute: Option<i64>,
    second: Option<i64>,
    meridian: Option<bool>,
    timestamp: Option<i64>,
}

fn digits(value: &[u8], at: &mut usize, min: usize, max: usize) -> Option<i64> {
    let start = *at;
    while *at < value.len() && *at - start < max && value[*at].is_ascii_digit() {
        *at += 1;
    }
    if *at - start < min {
        return None;
    }
    std::str::from_utf8(&value[start..*at]).ok()?.parse().ok()
}

fn word(value: &[u8], at: &mut usize, words: &[&str], length: Option<usize>) -> Option<usize> {
    for (index, candidate) in words.iter().enumerate() {
        let candidate = length.map_or(*candidate, |length| &candidate[..length]);
        let end = *at + candidate.len();
        if value
            .get(*at..end)
            .is_some_and(|slice| slice.eq_ignore_ascii_case(candidate.as_bytes()))
        {
            *at = end;
            return Some(index);
        }
    }
    None
}

fn parse_fields(format: &str, value: &str) -> Option<Parsed> {
    let bytes = value.as_bytes();
    let mut at = 0;
    let mut parsed = Parsed::default();
    let mut characters = format.chars();
    while let Some(letter) = characters.next() {
        match letter {
            'd' | 'j' => parsed.day = Some(digits(bytes, &mut at, 1, 2)?),
            'm' | 'n' => parsed.month = Some(digits(bytes, &mut at, 1, 2)?),
            'Y' => parsed.year = Some(digits(bytes, &mut at, 1, 4)?),
            'y' => {
                let year = digits(bytes, &mut at, 2, 2)?;
                parsed.year = Some(if year < 70 { 2000 + year } else { 1900 + year });
            }
            'H' | 'G' | 'h' | 'g' => parsed.hour = Some(digits(bytes, &mut at, 1, 2)?),
            'i' => parsed.minute = Some(digits(bytes, &mut at, 2, 2)?),
            's' => parsed.second = Some(digits(bytes, &mut at, 2, 2)?),
            'a' | 'A' => {
                let meridian = word(bytes, &mut at, &["am", "pm"], None)?;
                parsed.meridian = Some(meridian == 1);
            }
            'D' => {
                word(bytes, &mut at, &DAYS, Some(3))?;
            }
            'l' => {
                word(bytes, &mut at, &DAYS, None)?;
            }
            'M' => parsed.month = Some(i64::try_from(word(bytes, &mut at, &MONTHS, Some(3))? + 1).ok()?),
            'F' => parsed.month = Some(i64::try_from(word(bytes, &mut at, &MONTHS, None)? + 1).ok()?),
            'U' => {
                let negative = bytes.get(at) == Some(&b'-');
                if negative {
                    at += 1;
                }
                let seconds = digits(bytes, &mut at, 1, 19)?;
                parsed.timestamp = Some(if negative { -seconds } else { seconds });
            }
            '!' | '|' => {}
            '\\' => {
                let escaped = characters.next()?;
                let mut buffer = [0_u8; 4];
                let literal = escaped.encode_utf8(&mut buffer).as_bytes();
                if bytes.get(at..at + literal.len()) != Some(literal) {
                    return None;
                }
                at += literal.len();
            }
            other => {
                let mut buffer = [0_u8; 4];
                let literal = other.encode_utf8(&mut buffer).as_bytes();
                if bytes.get(at..at + literal.len()) != Some(literal) {
                    return None;
                }
                at += literal.len();
            }
        }
    }
    (at == bytes.len()).then_some(parsed)
}

/// Reads `value` with a PHP format as wall-clock time in `timezone`, accepting it only when it
/// round-trips.
#[must_use]
pub fn parse(format_string: &str, value: &str, timezone: &TimeZone) -> Option<DateTime> {
    let parsed = parse_fields(format_string, value)?;
    let wall_clock = if let Some(seconds) = parsed.timestamp {
        jiff::Timestamp::from_second(seconds)
            .ok()?
            .to_zoned_datetime(timezone.clone())
            .datetime()
    } else {
        let mut hour = parsed.hour.unwrap_or(0);
        if let Some(pm) = parsed.meridian {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = match (pm, hour) {
                (false, 12) => 0,
                (true, 12) => 12,
                (true, other) => other + 12,
                (false, other) => other,
            };
        }
        let date = Date::new(
            i16::try_from(parsed.year.unwrap_or(1970)).ok()?,
            i8::try_from(parsed.month.unwrap_or(1)).ok()?,
            i8::try_from(parsed.day.unwrap_or(1)).ok()?,
        )
        .ok()?;
        let time = Time::new(
            i8::try_from(hour).ok()?,
            i8::try_from(parsed.minute.unwrap_or(0)).ok()?,
            i8::try_from(parsed.second.unwrap_or(0)).ok()?,
            0,
        )
        .ok()?;
        wall(DateTime::from_parts(date, time), timezone)
    };
    let formatted = match timezone.to_zoned_datetime(wall_clock) {
        Ok(zoned) => format(&zoned, format_string),
        Err(_) => format_civil(wall_clock, format_string),
    };
    (formatted == value).then_some(wall_clock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reads_only_what_round_trips() {
        let zone = TimeZone::get("Europe/Bratislava").unwrap_or(TimeZone::UTC);
        let read = |format_string: &str, value: &str| {
            parse(format_string, value, &zone).map(|date| format_civil(date, "Y-m-d H:i:s"))
        };
        assert_eq!(read("d.m.Y", "15.01.2026").as_deref(), Some("2026-01-15 00:00:00"));
        assert_eq!(read("j.n.Y", "5.1.2026").as_deref(), Some("2026-01-05 00:00:00"));
        assert_eq!(read("j.n.Y", "05.01.2026"), None);
        assert_eq!(read("Y-m-d", "2026-02-31"), None);
        assert_eq!(
            read("Y-m-d H:i", "2026-01-15 09:30").as_deref(),
            Some("2026-01-15 09:30:00")
        );
        assert_eq!(read("Y-m-d H:i", "2026-03-29 02:30"), None);
        assert_eq!(
            read("m/d/Y g:i A", "01/15/2026 9:30 PM").as_deref(),
            Some("2026-01-15 21:30:00")
        );
        assert_eq!(read("d M Y", "15 Jan 2026").as_deref(), Some("2026-01-15 00:00:00"));
        assert_eq!(read("\\Y\\: Y", "Y: 2026").as_deref(), Some("2026-01-01 00:00:00"));
        assert_eq!(read("y", "69").as_deref(), Some("2069-01-01 00:00:00"));
    }

    #[test]
    fn every_format_letter_writes_like_php() {
        let date = jiff::civil::date(2026, 1, 15).at(14, 5, 9, 0);
        assert_eq!(
            format_civil(date, "D l N w M F a A g G h H i s y Y j n d m U e \\Y"),
            "Thu Thursday 4 4 Jan January pm PM 2 14 02 14 05 09 26 2026 15 1 15 01 1768485909 UTC Y"
        );
        let midnight = jiff::civil::date(-5, 12, 3).at(0, 0, 0, 0);
        assert_eq!(format_civil(midnight, "g a Y"), "12 am -0005");
    }

    #[test]
    fn every_parse_letter_reads_like_php() {
        let read = |format_string: &str, value: &str| {
            parse(format_string, value, &TimeZone::UTC).map(|date| format_civil(date, "Y-m-d H:i:s"))
        };
        assert_eq!(
            read("D, d F Y G:i:s", "Thu, 15 January 2026 14:05:09").as_deref(),
            Some("2026-01-15 14:05:09")
        );
        assert_eq!(
            read("l j M y", "Thursday 15 Jan 26").as_deref(),
            Some("2026-01-15 00:00:00")
        );
        assert_eq!(read("U", "1768485909").as_deref(), Some("2026-01-15 14:05:09"));
        assert_eq!(
            read("h:i a", "12:30 am").map(|text| text[11..].to_owned()).as_deref(),
            Some("00:30:00")
        );
        assert_eq!(read("d.m.Y", "15.01.2026 extra"), None);
        assert_eq!(read("D d", "Xyz 15"), None);
        assert_eq!(read("\\T", "X"), None);
    }
}
