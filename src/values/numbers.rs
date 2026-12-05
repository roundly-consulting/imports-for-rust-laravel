//! Number handling in string arithmetic — never through a float, so `0.30000000000000004` rounds
//! to `0.30` and a 16-digit id keeps every digit the file had (the PHP twin's `Numbers`).

use std::sync::LazyLock;

use regex::Regex;

/// The largest exponent [`plain`] expands. Every float prints within it; a cell like `1e999999999`
/// would otherwise become a gigabyte of zeros.
pub const MAX_EXPONENT: i64 = 400;

// ASCII digits only: PHP's patterns have no `u` flag, so `\\d` is `0-9` there.
static PLAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([+-]?)([0-9]*)(?:\.([0-9]*))?(?:[eE]([+-]?[0-9]+))?$").unwrap_or_else(|_| unreachable!())
});
static TYPED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[+-]?[0-9.,]+([eE][+-]?[0-9]+)?$").unwrap_or_else(|_| unreachable!()));
static SPACES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\s\x{00A0}\x{202F}\x{180E}'’]").unwrap_or_else(|_| unreachable!()));

/// PHP's `trim()` default character set.
pub(crate) fn php_trim(value: &str) -> &str {
    value.trim_matches(|character| matches!(character, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B'))
}

/// PHP's `(int)` cast of a signed digit string: saturating at the `i64` bounds.
fn saturating_int(text: &str) -> i64 {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let mut value: i64 = 0;
    for digit in digits.bytes() {
        let next = value
            .checked_mul(10)
            .and_then(|scaled| scaled.checked_add(i64::from(digit - b'0')));
        match next {
            Some(next) => value = next,
            None => return if negative { i64::MIN } else { i64::MAX },
        }
    }
    if negative { -value } else { value }
}

/// A numeric string in plain notation: `1.2345E+3` → `1234.5`, `5.0` → `5`, `-0` → `0`. `None`
/// when it is not a number, or its exponent is beyond ±[`MAX_EXPONENT`].
#[must_use]
pub fn plain(number: &str) -> Option<String> {
    let number = php_trim(number);
    let captures = PLAIN.captures(number)?;
    let integer = captures.get(2).map_or("", |m| m.as_str());
    let fraction = captures.get(3).map_or("", |m| m.as_str());
    if integer.is_empty() && fraction.is_empty() {
        return None;
    }
    let sign = if captures.get(1).map_or("", |m| m.as_str()) == "-" {
        "-"
    } else {
        ""
    };
    let exponent = captures.get(4).map_or(0, |m| saturating_int(m.as_str()));
    if exponent.unsigned_abs() > MAX_EXPONENT.unsigned_abs() {
        return None;
    }
    let digits = format!("{integer}{fraction}");
    let point = i64::try_from(integer.len()).ok()? + exponent;
    let length = i64::try_from(digits.len()).ok()?;
    let (whole, part) = if point <= 0 {
        (
            "0".to_owned(),
            format!("{}{digits}", "0".repeat(usize::try_from(-point).ok()?)),
        )
    } else if point >= length {
        (
            format!("{digits}{}", "0".repeat(usize::try_from(point - length).ok()?)),
            String::new(),
        )
    } else {
        let at = usize::try_from(point).ok()?;
        (digits[..at].to_owned(), digits[at..].to_owned())
    };
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let part = part.trim_end_matches('0');
    let result = if part.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{part}")
    };
    Some(if result == "0" {
        result
    } else {
        format!("{sign}{result}")
    })
}

/// `en`-style locales write `.` as the decimal mark; the rest `,`.
#[must_use]
pub fn decimal_separator(locale: &str) -> char {
    let prefix: String = locale.chars().take(2).collect::<String>().to_lowercase();
    if ["en", "ja", "zh", "ko", "he", "th"].contains(&prefix.as_str()) {
        '.'
    } else {
        ','
    }
}

fn groups_by_three(value: &str, separator: char) -> bool {
    let body = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut parts = body.split(separator);
    let Some(first) = parts.next() else {
        return false;
    };
    let mut rest = 0;
    for part in parts {
        if part.len() != 3 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        rest += 1;
    }
    rest > 0 && (1..=3).contains(&first.len()) && first.bytes().all(|byte| byte.is_ascii_digit())
}

/// Text a person typed, in their locale: `1 234,5` (sk) or `1,234.5` (en) → `1234.5`. Spaces,
/// NBSPs and apostrophes group thousands; when both `.` and `,` appear the last one is the
/// decimal separator.
#[must_use]
pub fn parse(text: &str, locale: &str) -> Option<String> {
    let value = SPACES.replace_all(text, "").into_owned();
    if value.is_empty() || !TYPED.is_match(&value) {
        return None;
    }
    let mut decimal = decimal_separator(locale);
    let has_dot = value.contains('.');
    let has_comma = value.contains(',');
    if has_dot && has_comma {
        decimal = if value.rfind('.') > value.rfind(',') { '.' } else { ',' };
    } else if has_dot || has_comma {
        let separator = if has_dot { '.' } else { ',' };
        let other = if has_dot { ',' } else { '.' };
        let grouping = groups_by_three(&value, separator);
        let repeated = value.matches(separator).count() > 1;
        if repeated && !grouping {
            return None;
        }
        decimal = if repeated {
            other
        } else if separator == decimal {
            separator
        } else if grouping {
            other
        } else {
            separator
        };
    }
    let thousands = if decimal == '.' { ',' } else { '.' };
    let integer = value.split(decimal).next().unwrap_or_default();
    if integer.contains(thousands) && !groups_by_three(integer, thousands) {
        return None;
    }
    let value = value.replace(thousands, "").replace(decimal, ".");
    if value.matches('.').count() > 1 {
        return None;
    }
    plain(&value)
}

/// Rounds half-up to `scale` digits, in string arithmetic.
#[must_use]
pub fn round(number: &str, scale: usize) -> String {
    let plain = plain(number).unwrap_or_else(|| "0".to_owned());
    let negative = plain.starts_with('-');
    let plain = plain.trim_start_matches('-');
    let (integer, fraction) = plain.split_once('.').unwrap_or((plain, ""));
    let mut fraction = fraction.to_owned();
    while fraction.len() < scale + 1 {
        fraction.push('0');
    }
    let mut kept: Vec<u8> = format!("{integer}{}", &fraction[..scale]).into_bytes();
    if fraction.as_bytes()[scale] >= b'5' {
        let mut carried = true;
        for digit in kept.iter_mut().rev() {
            if *digit == b'9' {
                *digit = b'0';
            } else {
                *digit += 1;
                carried = false;
                break;
            }
        }
        if carried {
            kept.insert(0, b'1');
        }
    }
    let kept = String::from_utf8(kept).unwrap_or_default();
    let integer_length = kept.len() - scale;
    let whole = kept[..integer_length].trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let result = if scale > 0 {
        format!("{whole}.{}", &kept[integer_length..])
    } else {
        whole.to_owned()
    };
    if negative
        && !result
            .trim_matches(|character| character == '0' || character == '.')
            .is_empty()
    {
        format!("-{result}")
    } else {
        result
    }
}

/// Whether a plain number is an integer.
#[must_use]
pub fn is_integer(plain: &str) -> bool {
    let digits = plain.strip_prefix('-').unwrap_or(plain);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether a plain integer fits an `i64`.
#[must_use]
pub fn fits_int(plain: &str) -> bool {
    is_integer(plain) && plain.parse::<i64>().is_ok()
}

/// PHP's `is_numeric()`: optional leading whitespace, a sign, digits with an optional fraction
/// and exponent, optional trailing whitespace.
#[must_use]
pub(crate) fn is_numeric(value: &str) -> bool {
    let trimmed = value
        .trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C'])
        .trim_end_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    let body = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(at) => (&body[..at], Some(&body[at + 1..])),
        None => (body, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty())
        || !digits(whole)
        || !digits(fraction)
        || (mantissa.ends_with('.') && whole.is_empty())
    {
        return false;
    }
    match exponent {
        None => true,
        Some(exponent) => {
            let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            !exponent.is_empty() && digits(exponent)
        }
    }
}

/// PHP's `(float)` of a numeric string.
#[must_use]
pub(crate) fn to_float(value: &str) -> f64 {
    php_trim(value).parse::<f64>().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ascii_digits_are_numbers() {
        // PHP's `preg_match` without `/u` matches `0-9` only; a byte slice inside a multi-byte
        // digit used to panic.
        assert_eq!(plain("\u{663}\u{663}e-1"), None);
        assert_eq!(plain("\u{663}"), None);
        assert_eq!(parse("\u{663}", "en"), None);
        assert_eq!(parse("1\u{663}", "sk"), None);
        assert_eq!(parse("1 234,5", "sk").as_deref(), Some("1234.5"));
        assert_eq!(plain("33e-1").as_deref(), Some("3.3"));
    }
}
