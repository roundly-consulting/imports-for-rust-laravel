//! The string helpers the PHP twin borrows from PHP and Laravel: the cell trim, `Str::ascii`,
//! `Str::slug`, `Str::limit` and `similar_text()`.

/// Whether PCRE's Unicode `\s` matches the character (Rust's `White_Space` plus U+180E).
fn is_pcre_space(character: char) -> bool {
    character.is_whitespace() || character == '\u{180E}'
}

/// The cell trim: Unicode whitespace, NBSP, U+202F, the zero-width characters and the BOM, at
/// both ends.
#[must_use]
pub fn trim_cell(value: &str) -> &str {
    value.trim_matches(|character: char| {
        is_pcre_space(character)
            || matches!(
                character,
                '\u{00A0}' | '\u{202F}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'
            )
    })
}

/// `Str::ascii()`: transliterated to ASCII (characters with no transliteration are dropped).
#[must_use]
pub fn ascii(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii() {
                character.to_string()
            } else if is_cjk(character) {
                // Laravel's transliteration tables have no CJK: those characters are dropped.
                String::new()
            } else {
                deunicode::deunicode_char(character).unwrap_or("").to_owned()
            }
        })
        .collect()
}

/// Han, kana and hangul: scripts `Str::ascii()` drops.
fn is_cjk(character: char) -> bool {
    matches!(
        character,
        '\u{2E80}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}'
    )
}

/// `Str::slug()` with `-` as the separator.
#[must_use]
pub fn slug(title: &str) -> String {
    let title = ascii(title).replace('_', "-").replace('@', "-at-");
    let mut cleaned = String::new();
    for character in title.to_lowercase().chars() {
        if character == '-' || character.is_alphanumeric() || is_pcre_space(character) {
            cleaned.push(character);
        }
    }
    let mut slug = String::new();
    let mut separator = false;
    for character in cleaned.chars() {
        if character == '-' || is_pcre_space(character) {
            separator = true;
        } else {
            if separator {
                slug.push('-');
            }
            separator = false;
            slug.push(character);
        }
    }
    slug.trim_matches('-').to_owned()
}

/// `mb_strwidth()` of one character: East Asian wide and fullwidth characters count 2.
fn width(character: char) -> usize {
    match character as u32 {
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1_F300..=0x1_F64F
        | 0x1_F900..=0x1_F9FF
        | 0x2_0000..=0x2_FFFD
        | 0x3_0000..=0x3_FFFD => 2,
        _ => 1,
    }
}

/// `Str::limit($value, $limit, '')`: cut to `limit` columns of display width, trailing
/// whitespace trimmed.
#[must_use]
pub fn limit(value: &str, limit: usize) -> String {
    if value.chars().map(width).sum::<usize>() <= limit {
        return value.to_owned();
    }
    let mut used = 0;
    let mut out = String::new();
    for character in value.chars() {
        used += width(character);
        if used > limit {
            break;
        }
        out.push(character);
    }
    out.trim_end_matches([' ', '\t', '\n', '\r', '\0', '\x0B']).to_owned()
}

/// `mb_substr($value, 0, $length)`.
#[must_use]
pub fn take_chars(value: &str, length: usize) -> String {
    value.chars().take(length).collect()
}

fn similar_str(first: &[u8], second: &[u8]) -> (usize, usize, usize, usize) {
    let (mut position1, mut position2, mut max, mut count) = (0, 0, 0, 0);
    for p in 0..first.len() {
        for q in 0..second.len() {
            let mut length = 0;
            while p + length < first.len() && q + length < second.len() && first[p + length] == second[q + length] {
                length += 1;
            }
            if length > max {
                max = length;
                count += 1;
                position1 = p;
                position2 = q;
            }
        }
    }
    (position1, position2, max, count)
}

fn similar_char(first: &[u8], second: &[u8]) -> usize {
    let (position1, position2, max, count) = similar_str(first, second);
    let mut sum = max;
    if sum > 0 {
        if position1 > 0 && position2 > 0 && count > 1 {
            sum += similar_char(&first[..position1], &second[..position2]);
        }
        if position1 + max < first.len() && position2 + max < second.len() {
            sum += similar_char(&first[position1 + max..], &second[position2 + max..]);
        }
    }
    sum
}

/// PHP's `similar_text()`: the number of matching bytes and the percentage.
#[must_use]
pub fn similar_text(first: &str, second: &str) -> (usize, f64) {
    let total = first.len() + second.len();
    if total == 0 {
        return (0, 0.0);
    }
    let similar = similar_char(first.as_bytes(), second.as_bytes());
    #[allow(clippy::cast_precision_loss)]
    let percent = similar as f64 * 200.0 / total as f64;
    (similar, percent)
}

/// PHP's `round($value, $precision)`: half away from zero, on the value as PHP prints it with 15
/// significant digits (its pre-rounding: `round(10.555, 2)` is `10.56`).
#[must_use]
pub fn php_round(value: f64, precision: usize) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let decimal = super::numbers::round(&format!("{value:.14e}"), precision);
    decimal.parse().unwrap_or(value)
}

/// PHP's `(string) $float` (the `precision` setting, 14 significant digits): `12.0` → `12`,
/// `46037.396006944444` → `46037.396006944`.
#[must_use]
pub fn php_float_string(value: f64) -> String {
    const PRECISION: i32 = 14;
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    if value.is_nan() {
        return "NAN".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 {
            "-INF".to_owned()
        } else {
            "INF".to_owned()
        };
    }
    let formatted = format!("{:.13e}", value.abs());
    let (mantissa, exponent) = formatted.split_once('e').unwrap_or((&formatted, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let sign = if value < 0.0 { "-" } else { "" };
    // The decimal point sits after `decpt` digits (zend_gcvt's convention).
    let decpt = exponent + 1;
    if decpt < -3 || decpt > PRECISION {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{first}.{rest}E{exponent_sign}{}", exponent.abs());
    }
    let length = i32::try_from(digits.len()).unwrap_or(PRECISION);
    let body = if decpt <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-decpt).unwrap_or(0)))
    } else if decpt >= length {
        format!("{digits}{}", "0".repeat(usize::try_from(decpt - length).unwrap_or(0)))
    } else {
        let at = usize::try_from(decpt).unwrap_or(0);
        format!("{}.{}", &digits[..at], &digits[at..])
    };
    format!("{sign}{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_print_like_php() {
        assert_eq!(php_float_string(12.0), "12");
        assert_eq!(php_float_string(10.56), "10.56");
        assert_eq!(php_float_string(46_037.396_006_944_444), "46037.396006944");
        assert_eq!(php_float_string(-1460.0), "-1460");
        assert_eq!(php_float_string(0.0001), "0.0001");
        assert_eq!(php_float_string(0.000_01), "1.0E-5");
        assert_eq!(php_float_string(1e15), "1.0E+15");
        assert_eq!(php_round(10.555, 2), 10.56);
        assert_eq!(php_round(1.005, 2), 1.01);
        assert_eq!(php_round(-0.5, 0), -1.0);
    }

    #[test]
    fn similar_text_matches_php() {
        assert_eq!(similar_text("World", "Word").0, 4);
        assert_eq!(similar_text("", "").0, 0);
        assert_eq!(slug("Žltý kôň @ home_now"), "zlty-kon-at-home-now");
        assert_eq!(limit("abcdef", 3), "abc");
    }
}
