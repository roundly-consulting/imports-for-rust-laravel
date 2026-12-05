//! A field's extra validation rules: Laravel's string rules the row pipeline checks, plus custom
//! checks.
//!
//! The PHP twin hands every rule to Laravel's validator. Laravel Rust validates at compile time,
//! so this crate checks a fixed set of Laravel's string rules itself (with Laravel's English
//! messages, overridable through the application's `validation.<rule>` lines) and refuses any
//! other rule when the importer registers, so no rule is silently ignored.

use std::fmt;
use std::sync::{Arc, LazyLock};

use package_toolkit_for_rust_laravel::translation;
use regex::Regex;

use super::value::FieldValue;
use crate::values::numbers;

// Laravel's `alpha*` patterns: letters with their combining marks (`[\\pL\\pM]`), so text in NFD passes.
static ALPHA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[\pL\pM]+\z").unwrap_or_else(|_| unreachable!()));
static ALPHA_NUM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[\pL\pM\pN]+\z").unwrap_or_else(|_| unreachable!()));
static ALPHA_DASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[\pL\pM\pN_-]+\z").unwrap_or_else(|_| unreachable!()));

/// A custom check: `Err(message)` fails the cell with that message.
pub type CustomCheck = Arc<dyn Fn(&FieldValue) -> Result<(), String> + Send + Sync>;

/// One validation rule.
#[derive(Clone)]
pub enum Rule {
    /// `required`.
    Required,
    /// `nullable`.
    Nullable,
    /// `string`.
    String,
    /// `email` or `email:rfc` (the other variants are refused at registration).
    Email,
    /// `numeric`.
    Numeric,
    /// `integer`.
    Integer,
    /// `boolean`.
    Boolean,
    /// `date`.
    Date,
    /// `max:n` (a number, or characters for text).
    Max(String),
    /// `min:n`.
    Min(String),
    /// `between:min,max`.
    Between(String, String),
    /// `size:n`.
    Size(String),
    /// `in:a,b,…`.
    In(Vec<String>),
    /// `not_in:a,b,…`.
    NotIn(Vec<String>),
    /// `regex:/pattern/flags`.
    Regex(Regex),
    /// `not_regex:/pattern/flags`.
    NotRegex(Regex),
    /// `alpha`.
    Alpha,
    /// `alpha_num`.
    AlphaNum,
    /// `alpha_dash`.
    AlphaDash,
    /// `digits:n`.
    Digits(usize),
    /// `digits_between:min,max`.
    DigitsBetween(usize, usize),
    /// `url`, or `url:https,…` with the schemes allowed (lower-cased).
    Url(Vec<String>),
    /// `uuid`.
    Uuid,
    /// `ulid`.
    Ulid,
    /// `starts_with:a,b`.
    StartsWith(Vec<String>),
    /// `ends_with:a,b`.
    EndsWith(Vec<String>),
    /// `lowercase`.
    Lowercase,
    /// `uppercase`.
    Uppercase,
    /// A custom check, failing with the code `code`.
    Custom {
        /// The error code a failure records.
        code: String,
        /// The check.
        check: CustomCheck,
    },
    /// A rule this crate doesn't check: refused when the importer registers.
    Unsupported(String),
}

impl fmt::Debug for Rule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Custom { code, .. } => write!(formatter, "Custom({code})"),
            Self::Unsupported(rule) => write!(formatter, "Unsupported({rule})"),
            Self::Regex(pattern) => write!(formatter, "Regex({pattern})"),
            Self::NotRegex(pattern) => write!(formatter, "NotRegex({pattern})"),
            other => formatter.write_str(other.code()),
        }
    }
}

impl Rule {
    /// A custom check, recorded as `closurevalidationrule` like a PHP closure rule.
    pub fn custom(check: impl Fn(&FieldValue) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self::named("closurevalidationrule", check)
    }

    /// A custom check with its own error code (PHP: a rule object's class basename, lower-cased).
    pub fn named(
        code: impl Into<String>,
        check: impl Fn(&FieldValue) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        Self::Custom {
            code: code.into(),
            check: Arc::new(check),
        }
    }

    /// One Laravel string rule (`max:255`); a rule this crate doesn't check is [`Rule::Unsupported`].
    #[must_use]
    pub fn parse(rule: &str) -> Self {
        let trimmed = rule.trim();
        let (name, parameters) = trimmed.split_once(':').unwrap_or((trimmed, ""));
        let list = || -> Vec<String> {
            if parameters.is_empty() {
                Vec::new()
            } else {
                parameters.split(',').map(ToOwned::to_owned).collect()
            }
        };
        let number = |value: &str| numbers::is_numeric(value.trim()).then(|| value.trim().to_owned());
        let unsupported = || Self::Unsupported(trimmed.to_owned());
        match name.to_ascii_lowercase().as_str() {
            "required" if parameters.is_empty() => Self::Required,
            "nullable" if parameters.is_empty() => Self::Nullable,
            "string" if parameters.is_empty() => Self::String,
            "email" if parameters.is_empty() || parameters.trim().eq_ignore_ascii_case("rfc") => Self::Email,
            "numeric" if parameters.is_empty() => Self::Numeric,
            "integer" if parameters.is_empty() => Self::Integer,
            "boolean" | "bool" if parameters.is_empty() => Self::Boolean,
            "date" if parameters.is_empty() => Self::Date,
            "max" => number(parameters).map_or_else(unsupported, Self::Max),
            "min" => number(parameters).map_or_else(unsupported, Self::Min),
            "size" => number(parameters).map_or_else(unsupported, Self::Size),
            "between" => match parameters.split_once(',') {
                Some((low, high)) => match (number(low), number(high)) {
                    (Some(low), Some(high)) => Self::Between(low, high),
                    _ => unsupported(),
                },
                None => unsupported(),
            },
            "in" => Self::In(list()),
            "not_in" => Self::NotIn(list()),
            "regex" => php_regex(parameters).map_or_else(unsupported, Self::Regex),
            "not_regex" => php_regex(parameters).map_or_else(unsupported, Self::NotRegex),
            "alpha" if parameters.is_empty() => Self::Alpha,
            "alpha_num" if parameters.is_empty() => Self::AlphaNum,
            "alpha_dash" if parameters.is_empty() => Self::AlphaDash,
            "digits" => parameters.trim().parse().map_or_else(|_| unsupported(), Self::Digits),
            "digits_between" => match parameters.split_once(',') {
                Some((low, high)) => match (low.trim().parse(), high.trim().parse()) {
                    (Ok(low), Ok(high)) => Self::DigitsBetween(low, high),
                    _ => unsupported(),
                },
                None => unsupported(),
            },
            "url" => Self::Url(
                list()
                    .into_iter()
                    .map(|scheme| scheme.trim().to_ascii_lowercase())
                    .collect(),
            ),
            "uuid" if parameters.is_empty() => Self::Uuid,
            "ulid" if parameters.is_empty() => Self::Ulid,
            "starts_with" if !parameters.is_empty() => Self::StartsWith(list()),
            "ends_with" if !parameters.is_empty() => Self::EndsWith(list()),
            "lowercase" if parameters.is_empty() => Self::Lowercase,
            "uppercase" if parameters.is_empty() => Self::Uppercase,
            _ => unsupported(),
        }
    }

    /// The failure code (PHP: the failed rule's name, lower-cased, without underscores).
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Required => "required",
            Self::Nullable => "nullable",
            Self::String => "string",
            Self::Email => "email",
            Self::Numeric => "numeric",
            Self::Integer => "integer",
            Self::Boolean => "boolean",
            Self::Date => "date",
            Self::Max(_) => "max",
            Self::Min(_) => "min",
            Self::Between(..) => "between",
            Self::Size(_) => "size",
            Self::In(_) => "in",
            Self::NotIn(_) => "notin",
            Self::Regex(_) => "regex",
            Self::NotRegex(_) => "notregex",
            Self::Alpha => "alpha",
            Self::AlphaNum => "alphanum",
            Self::AlphaDash => "alphadash",
            Self::Digits(_) => "digits",
            Self::DigitsBetween(..) => "digitsbetween",
            Self::Url(_) => "url",
            Self::Uuid => "uuid",
            Self::Ulid => "ulid",
            Self::StartsWith(_) => "startswith",
            Self::EndsWith(_) => "endswith",
            Self::Lowercase => "lowercase",
            Self::Uppercase => "uppercase",
            Self::Custom { code, .. } => code,
            Self::Unsupported(_) => "invalid",
        }
    }
}

impl From<&str> for Rule {
    fn from(rule: &str) -> Self {
        Self::parse(rule)
    }
}

/// A PHP `preg` pattern (`/^[a-z]+$/i`) as a Rust regex.
fn php_regex(pattern: &str) -> Option<Regex> {
    let mut chars = pattern.chars();
    let open = chars.next()?;
    if open.is_alphanumeric() || open == '\\' || open.is_whitespace() {
        return None;
    }
    let close = match open {
        '(' => ')',
        '{' => '}',
        '[' => ']',
        '<' => '>',
        other => other,
    };
    let rest = &pattern[open.len_utf8()..];
    let end = rest.rfind(close)?;
    let body = &rest[..end];
    let flags = &rest[end + close.len_utf8()..];
    let mut inline = String::new();
    let mut unicode = false;
    for flag in flags.chars() {
        match flag {
            'i' | 'm' | 's' | 'x' => inline.push(flag),
            'u' => unicode = true,
            'D' => {}
            _ => return None,
        }
    }
    // PCRE's `\d \w \s \b` are ASCII unless the `u` flag turns on Unicode properties.
    let body = if unicode { body.to_owned() } else { ascii_classes(body) };
    let source = if inline.is_empty() {
        body
    } else {
        format!("(?{inline}){body}")
    };
    Regex::new(&source).ok()
}

/// `body` with PCRE's shorthand classes spelled out in ASCII, as PCRE reads them without `u`.
fn ascii_classes(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        let Some(escaped) = chars.next() else {
            out.push(character);
            break;
        };
        match escaped {
            'd' => out.push_str("[0-9]"),
            'D' => out.push_str("[^0-9]"),
            'w' => out.push_str("[0-9A-Za-z_]"),
            'W' => out.push_str("[^0-9A-Za-z_]"),
            's' => out.push_str("[\\t\\n\\x0B\\x0C\\r ]"),
            'S' => out.push_str("[^\\t\\n\\x0B\\x0C\\r ]"),
            'b' => out.push_str("(?-u:\\b)"),
            'B' => out.push_str("(?-u:\\B)"),
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// What a size rule compares: a number (the field has a numeric rule) or characters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Measure {
    Numeric,
    Text,
}

/// Checks one field's value against its rules, Laravel's way: a null value fails `required`
/// and skips everything else when `nullable`; the first failure stops the field.
///
/// Returns the failed rule's code and its message, with `:attribute` as `label`.
pub(crate) fn check(rules: &[Rule], value: Option<&FieldValue>, label: &str, locale: &str) -> Option<(String, String)> {
    let measure = if rules.iter().any(|rule| matches!(rule, Rule::Numeric | Rule::Integer)) {
        Measure::Numeric
    } else {
        Measure::Text
    };
    let nullable = rules.iter().any(|rule| matches!(rule, Rule::Nullable));
    // `required` is implicit in Laravel: it runs on a missing value even beside `nullable`.
    if value.is_none()
        && nullable
        && let Some(required) = rules.iter().find(|rule| matches!(rule, Rule::Required))
    {
        return Some(fail(required, label, locale, &[], measure));
    }
    for rule in rules {
        let Some(value) = value else {
            if matches!(rule, Rule::Required) {
                return Some(fail(rule, label, locale, &[], measure));
            }
            if nullable {
                return None;
            }
            if matches!(rule, Rule::Nullable | Rule::Custom { .. }) {
                continue;
            }
            return Some(fail(rule, label, locale, &[], measure));
        };
        if let Some(message) = failure(rule, value, measure) {
            return Some(match message {
                Failure::Message(message) => (rule.code().to_owned(), message),
                Failure::Rule(replace) => fail(rule, label, locale, &replace, measure),
            });
        }
    }
    None
}

enum Failure {
    Rule(Vec<(&'static str, String)>),
    Message(String),
}

// One flow, step for step the PHP twin's; split up, it reads worse.
#[allow(clippy::too_many_lines)]
fn failure(rule: &Rule, value: &FieldValue, measure: Measure) -> Option<Failure> {
    let text = value.as_text();
    let none = || Some(Failure::Rule(Vec::new()));
    let passes = |ok: bool| if ok { None } else { none() };
    match rule {
        Rule::Required => passes(!matches!(value, FieldValue::Text(text) if text.trim().is_empty())),
        Rule::Nullable | Rule::Unsupported(_) => None,
        Rule::String => passes(value.as_str().is_some()),
        Rule::Email => passes(value.as_str().is_some_and(is_email)),
        Rule::Numeric => passes(is_numeric(value)),
        Rule::Integer => passes(match value {
            FieldValue::Int(_) => true,
            FieldValue::Bool(_) | FieldValue::Date(_) | FieldValue::DateTime(_) => false,
            FieldValue::Float(number) => number.fract() == 0.0,
            other => is_php_int(&other.as_text()),
        }),
        Rule::Boolean => passes(match value {
            FieldValue::Bool(_) => true,
            FieldValue::Int(number) => *number == 0 || *number == 1,
            other => matches!(other.as_text().as_str(), "0" | "1"),
        }),
        Rule::Date => passes(match value {
            FieldValue::Date(_) | FieldValue::DateTime(_) => true,
            FieldValue::Text(text) => {
                jiff::civil::Date::strptime("%Y-%m-%d", text.trim()).is_ok()
                    || jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", text.trim()).is_ok()
            }
            _ => false,
        }),
        Rule::Max(max) => {
            let ok = size(value, measure) <= numbers::to_float(max);
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("max", max.clone())]))
            }
        }
        Rule::Min(min) => {
            let ok = size(value, measure) >= numbers::to_float(min);
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("min", min.clone())]))
            }
        }
        Rule::Size(expected) => {
            let ok = (size(value, measure) - numbers::to_float(expected)).abs() < f64::EPSILON;
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("size", expected.clone())]))
            }
        }
        Rule::Between(low, high) => {
            let size = size(value, measure);
            let ok = size >= numbers::to_float(low) && size <= numbers::to_float(high);
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("min", low.clone()), ("max", high.clone())]))
            }
        }
        Rule::In(list) => passes(list.contains(&text)),
        Rule::NotIn(list) => passes(!list.contains(&text)),
        Rule::Regex(pattern) => passes(scalar(value) && pattern.is_match(&text)),
        Rule::NotRegex(pattern) => passes(scalar(value) && !pattern.is_match(&text)),
        Rule::Alpha => passes(scalar(value) && ALPHA.is_match(&text)),
        Rule::AlphaNum => passes(scalar(value) && ALPHA_NUM.is_match(&text)),
        Rule::AlphaDash => passes(scalar(value) && ALPHA_DASH.is_match(&text)),
        Rule::Digits(length) => {
            let ok = text.bytes().all(|byte| byte.is_ascii_digit()) && text.len() == *length;
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("digits", length.to_string())]))
            }
        }
        Rule::DigitsBetween(low, high) => {
            let ok = !text.is_empty()
                && text.bytes().all(|byte| byte.is_ascii_digit())
                && text.len() >= *low
                && text.len() <= *high;
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("min", low.to_string()), ("max", high.to_string())]))
            }
        }
        Rule::Url(schemes) => passes(value.as_str().is_some_and(|text| is_url(text, schemes))),
        Rule::Uuid => passes(is_uuid(&text)),
        Rule::Ulid => passes(
            text.len() == 26
                && text
                    .as_bytes()
                    .first()
                    .is_some_and(|first| (b'0'..=b'7').contains(first))
                && text.bytes().all(|byte| {
                    byte.is_ascii_digit()
                        || "ABCDEFGHJKMNPQRSTVWXYZabcdefghjkmnpqrstvwxyz"
                            .as_bytes()
                            .contains(&byte)
                }),
        ),
        Rule::StartsWith(prefixes) => {
            let ok = prefixes.iter().any(|prefix| text.starts_with(prefix.as_str()));
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("values", prefixes.join(", "))]))
            }
        }
        Rule::EndsWith(suffixes) => {
            let ok = suffixes.iter().any(|suffix| text.ends_with(suffix.as_str()));
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("values", suffixes.join(", "))]))
            }
        }
        Rule::Lowercase => passes(text.to_lowercase() == text),
        Rule::Uppercase => passes(text.to_uppercase() == text),
        Rule::Custom { check, .. } => check(value).err().map(Failure::Message),
    }
}

fn scalar(value: &FieldValue) -> bool {
    !matches!(value, FieldValue::Date(_) | FieldValue::DateTime(_))
}

fn is_numeric(value: &FieldValue) -> bool {
    match value {
        FieldValue::Int(_) | FieldValue::Float(_) => true,
        FieldValue::Text(text) | FieldValue::Decimal(text) => numbers::is_numeric(text),
        _ => false,
    }
}

/// PHP `filter_var($value, FILTER_VALIDATE_INT)`: optional sign, no leading zeros, fits `i64`.
fn is_php_int(text: &str) -> bool {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && trimmed.parse::<i64>().is_ok()
}

// Sizes compare as floats, as PHP compares them; a character count fits easily.
#[allow(clippy::cast_precision_loss)]
fn size(value: &FieldValue, measure: Measure) -> f64 {
    match (measure, value) {
        (Measure::Numeric, FieldValue::Int(number)) => *number as f64,
        (Measure::Numeric, FieldValue::Float(number)) => *number,
        (Measure::Numeric, FieldValue::Text(text) | FieldValue::Decimal(text)) if numbers::is_numeric(text) => {
            numbers::to_float(text)
        }
        _ => value.as_text().chars().count() as f64,
    }
}

fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// An RFC 5322 address in the shape Laravel's `email:rfc` accepts: a dot-atom or quoted local
/// part and a domain of labels or an address literal.
fn is_email(text: &str) -> bool {
    let Some((local, domain)) = text.rsplit_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || local.len() > 64 || text.len() > 254 {
        return false;
    }
    let atext = |c: char| c.is_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c) || !c.is_ascii();
    let local_ok = if local.starts_with('"') && local.ends_with('"') && local.len() >= 2 {
        !local[1..local.len() - 1].contains(['"', '\r', '\n'])
    } else {
        local.split('.').all(|atom| !atom.is_empty() && atom.chars().all(atext))
    };
    let domain_ok = if domain.starts_with('[') && domain.ends_with(']') {
        domain.len() > 2
    } else {
        domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-' || !c.is_ascii())
        })
    };
    local_ok && domain_ok
}

/// A URL with a scheme and a host, as Laravel's `url` rule needs; with `url:https,…` the scheme
/// must be one of those listed (case-insensitive, as Laravel's pattern).
fn is_url(text: &str, schemes: &[String]) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    if !schemes.is_empty() && !schemes.iter().any(|allowed| allowed.eq_ignore_ascii_case(scheme)) {
        return false;
    }
    let scheme_ok = scheme.chars().next().is_some_and(|first| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.');
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.strip_prefix('[').map_or_else(
        || host.split(':').next().unwrap_or_default(),
        |inner| inner.split(']').next().unwrap_or_default(),
    );
    scheme_ok && !host.is_empty() && !text.chars().any(char::is_whitespace)
}

/// The message for a failed rule: the application's `validation.<rule>` line when it has one,
/// else Laravel's English line.
fn fail(
    rule: &Rule,
    label: &str,
    locale: &str,
    replace: &[(&'static str, String)],
    measure: Measure,
) -> (String, String) {
    let sized = matches!(rule, Rule::Max(_) | Rule::Min(_) | Rule::Between(..) | Rule::Size(_));
    let key = match rule {
        Rule::Required => "required",
        Rule::String => "string",
        Rule::Email => "email",
        Rule::Numeric => "numeric",
        Rule::Integer => "integer",
        Rule::Boolean => "boolean",
        Rule::Date => "date",
        Rule::Max(_) => "max",
        Rule::Min(_) => "min",
        Rule::Between(..) => "between",
        Rule::Size(_) => "size",
        Rule::In(_) => "in",
        Rule::NotIn(_) => "not_in",
        Rule::Regex(_) => "regex",
        Rule::NotRegex(_) => "not_regex",
        Rule::Alpha => "alpha",
        Rule::AlphaNum => "alpha_num",
        Rule::AlphaDash => "alpha_dash",
        Rule::Digits(_) => "digits",
        Rule::DigitsBetween(..) => "digits_between",
        Rule::Url(_) => "url",
        Rule::Uuid => "uuid",
        Rule::Ulid => "ulid",
        Rule::StartsWith(_) => "starts_with",
        Rule::EndsWith(_) => "ends_with",
        Rule::Lowercase => "lowercase",
        Rule::Uppercase => "uppercase",
        Rule::Nullable | Rule::Custom { .. } | Rule::Unsupported(_) => "invalid",
    };
    let kind = if measure == Measure::Numeric {
        "numeric"
    } else {
        "string"
    };
    let lookup = if sized {
        format!("validation.{key}.{kind}")
    } else {
        format!("validation.{key}")
    };
    let line = translation::get_in(locale, &lookup)
        .filter(|line| *line != lookup)
        .unwrap_or_else(|| english(key, kind).to_owned());
    let mut pairs: Vec<(&str, &str)> = vec![("attribute", label)];
    for (name, value) in replace {
        pairs.push((name, value.as_str()));
    }
    (rule.code().to_owned(), translation::make_replacements(&line, &pairs))
}

/// Laravel's English validation lines.
fn english(key: &str, kind: &str) -> &'static str {
    match (key, kind) {
        ("required", _) => "The :attribute field is required.",
        ("string", _) => "The :attribute field must be a string.",
        ("email", _) => "The :attribute field must be a valid email address.",
        ("numeric", _) => "The :attribute field must be a number.",
        ("integer", _) => "The :attribute field must be an integer.",
        ("boolean", _) => "The :attribute field must be true or false.",
        ("date", _) => "The :attribute field must be a valid date.",
        ("max", "numeric") => "The :attribute field must not be greater than :max.",
        ("max", _) => "The :attribute field must not be greater than :max characters.",
        ("min", "numeric") => "The :attribute field must be at least :min.",
        ("min", _) => "The :attribute field must be at least :min characters.",
        ("between", "numeric") => "The :attribute field must be between :min and :max.",
        ("between", _) => "The :attribute field must be between :min and :max characters.",
        ("size", "numeric") => "The :attribute field must be :size.",
        ("size", _) => "The :attribute field must be :size characters.",
        ("in" | "not_in", _) => "The selected :attribute is invalid.",
        ("regex" | "not_regex", _) => "The :attribute field format is invalid.",
        ("alpha", _) => "The :attribute field must only contain letters.",
        ("alpha_num", _) => "The :attribute field must only contain letters and numbers.",
        ("alpha_dash", _) => "The :attribute field must only contain letters, numbers, dashes, and underscores.",
        ("digits", _) => "The :attribute field must be :digits digits.",
        ("digits_between", _) => "The :attribute field must be between :min and :max digits.",
        ("url", _) => "The :attribute field must be a valid URL.",
        ("uuid", _) => "The :attribute field must be a valid UUID.",
        ("ulid", _) => "The :attribute field must be a valid ULID.",
        ("starts_with", _) => "The :attribute field must start with one of the following: :values.",
        ("ends_with", _) => "The :attribute field must end with one of the following: :values.",
        ("lowercase", _) => "The :attribute field must be lowercase.",
        ("uppercase", _) => "The :attribute field must be uppercase.",
        _ => "The :attribute field is invalid.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Cases build the value inline, so taking it by value keeps them short.
    #[allow(clippy::needless_pass_by_value)]
    fn run(rules: &[&str], value: Option<FieldValue>) -> Option<(String, String)> {
        let rules: Vec<Rule> = rules.iter().map(|rule| Rule::parse(rule)).collect();
        check(&rules, value.as_ref(), "Name", "en")
    }

    #[test]
    fn it_checks_laravel_string_rules() {
        assert_eq!(
            run(&["required", "string"], None),
            Some(("required".into(), "The Name field is required.".into()))
        );
        assert_eq!(run(&["nullable", "string", "max:3"], None), None);
        assert_eq!(
            run(&["nullable", "string", "max:3"], Some("abcd".into())),
            Some((
                "max".into(),
                "The Name field must not be greater than 3 characters.".into()
            ))
        );
        assert_eq!(
            run(&["nullable", "numeric", "max:10"], Some(FieldValue::Int(11))),
            Some(("max".into(), "The Name field must not be greater than 10.".into()))
        );
        assert_eq!(run(&["nullable", "in:a,b"], Some("b".into())), None);
        assert_eq!(run(&["nullable", "regex:/^[a-z]+$/i"], Some("AbC".into())), None);
        assert_eq!(
            run(&["nullable", "alpha_num"], Some("a-b".into())).map(|(code, _)| code),
            Some("alphanum".into())
        );
        assert_eq!(
            run(&["nullable", "string", "email:rfc"], Some("jane@example.com".into())),
            None
        );
        assert_eq!(
            run(&["nullable", "string", "email:rfc"], Some("jane@".into())).map(|(code, _)| code),
            Some("email".into())
        );
        assert!(matches!(Rule::parse("exists:users,id"), Rule::Unsupported(_)));
        assert!(matches!(Rule::parse("after:today"), Rule::Unsupported(_)));
    }

    #[test]
    fn regex_classes_are_ascii_without_the_u_flag() {
        let arabic = || Some(FieldValue::from("\u{663}\u{663}"));
        let code = |rules: &[&str], value: Option<FieldValue>| run(rules, value).map(|(code, _)| code);
        assert_eq!(code(&["regex:/^\\d+$/"], arabic()), Some("regex".into()));
        assert_eq!(code(&["regex:/^\\d+$/u"], arabic()), None);
        assert_eq!(code(&["regex:/^[\\d-]+$/"], arabic()), Some("regex".into()));
        assert_eq!(code(&["regex:/^[\\d-]+$/"], Some("1-2".into())), None);
        assert_eq!(code(&["regex:/^\\w+$/"], Some("\u{e9}".into())), Some("regex".into()));
        assert_eq!(code(&["regex:/^\\w+$/u"], Some("\u{e9}".into())), None);
        assert_eq!(
            code(&["regex:/^a\\sb$/"], Some("a\u{2003}b".into())),
            Some("regex".into())
        );
        assert_eq!(code(&["regex:/^a\\sb$/"], Some("a b".into())), None);
        assert_eq!(code(&["regex:/^\\D\\W\\S$/"], Some("1 b".into())), Some("regex".into()));
        assert_eq!(code(&["regex:/^\\D\\W\\S$/"], Some("a-b".into())), None);
        assert_eq!(code(&["regex:/\\bx\\b/"], Some("\u{e9}x\u{e9}".into())), None);
        assert_eq!(code(&["regex:/^\\\\d$/"], Some("\\d".into())), None);
        assert_eq!(code(&["not_regex:/\\d/"], arabic()), None);
    }

    #[test]
    fn rule_parameters_are_honoured_or_refused() {
        let code = |rules: &[&str], value: &str| run(rules, Some(value.into())).map(|(code, _)| code);
        assert_eq!(code(&["url:https"], "http://example.com"), Some("url".into()));
        assert_eq!(code(&["url:https"], "https://example.com"), None);
        assert_eq!(code(&["url:http,https"], "HTTP://example.com"), None);
        assert_eq!(code(&["url"], "ftp://example.com"), None);
        assert!(matches!(Rule::parse("email"), Rule::Email));
        assert!(matches!(Rule::parse("email:rfc"), Rule::Email));
        for variant in [
            "email:dns",
            "email:strict",
            "email:filter",
            "email:rfc,dns",
            "email:spoof",
        ] {
            assert!(matches!(Rule::parse(variant), Rule::Unsupported(_)), "{variant}");
        }
    }

    #[test]
    fn required_beats_nullable_and_letters_take_their_marks() {
        assert_eq!(
            run(&["nullable", "string", "required"], None).map(|(code, _)| code),
            Some("required".into())
        );
        assert_eq!(run(&["nullable", "string"], None), None);
        let nfd = || Some(FieldValue::from("e\u{301}"));
        assert_eq!(run(&["alpha"], nfd()), None);
        assert_eq!(run(&["alpha_num"], nfd()), None);
        assert_eq!(run(&["alpha_dash"], nfd()), None);
        assert_eq!(run(&["alpha_num"], Some("a\u{663}".into())), None);
        assert_eq!(
            run(&["alpha"], Some("a1".into())).map(|(code, _)| code),
            Some("alpha".into())
        );
    }

    #[test]
    fn it_runs_custom_checks() {
        let rules = vec![
            Rule::Nullable,
            Rule::custom(|value| {
                if value.as_text() == "x" {
                    Err("No x.".into())
                } else {
                    Ok(())
                }
            }),
        ];
        assert_eq!(
            check(&rules, Some(&"x".into()), "A", "en"),
            Some(("closurevalidationrule".into(), "No x.".into()))
        );
        assert_eq!(check(&rules, Some(&"y".into()), "A", "en"), None);
    }

    // One table of cases per rule reads better than a hundred tiny tests.
    #[allow(clippy::too_many_lines)]
    #[test]
    fn every_rule_passes_and_fails_like_laravel() {
        let text = |value: &str| Some(FieldValue::from(value));
        let cases: Vec<(&[&str], Option<FieldValue>, Option<&str>)> = vec![
            (&["required"], text("  "), Some("The Name field is required.")),
            (
                &["string"],
                Some(FieldValue::Int(1)),
                Some("The Name field must be a string."),
            ),
            (&["string"], None, Some("The Name field must be a string.")),
            (&["email"], text("a@b"), None),
            (&["email"], text("\"quoted\"@[127.0.0.1]"), None),
            (
                &["email"],
                text("a..b@c.d"),
                Some("The Name field must be a valid email address."),
            ),
            (
                &["email"],
                text("a@-c.d"),
                Some("The Name field must be a valid email address."),
            ),
            (&["numeric"], text("1e3"), None),
            (
                &["numeric"],
                Some(FieldValue::Bool(true)),
                Some("The Name field must be a number."),
            ),
            (&["integer"], Some(FieldValue::Float(2.0)), None),
            (&["integer"], text("007"), Some("The Name field must be an integer.")),
            (
                &["integer"],
                Some(FieldValue::Bool(true)),
                Some("The Name field must be an integer."),
            ),
            (&["boolean"], Some(FieldValue::Int(1)), None),
            (&["boolean"], text("0"), None),
            (&["boolean"], text("yes"), Some("The Name field must be true or false.")),
            (&["date"], text("2026-01-15"), None),
            (&["date"], text("2026-01-15 10:00:00"), None),
            (
                &["date"],
                text("15.01.2026"),
                Some("The Name field must be a valid date."),
            ),
            (
                &["date"],
                Some(FieldValue::Int(1)),
                Some("The Name field must be a valid date."),
            ),
            (
                &["min:3"],
                text("ab"),
                Some("The Name field must be at least 3 characters."),
            ),
            (
                &["numeric", "min:3"],
                text("2.5"),
                Some("The Name field must be at least 3."),
            ),
            (&["size:2"], text("abc"), Some("The Name field must be 2 characters.")),
            (&["integer", "size:2"], Some(FieldValue::Int(2)), None),
            (
                &["between:2,3"],
                text("abcd"),
                Some("The Name field must be between 2 and 3 characters."),
            ),
            (&["numeric", "between:2,3"], Some(FieldValue::Float(2.5)), None),
            (&["in:a,b"], text("c"), Some("The selected Name is invalid.")),
            (&["not_in:a,b"], text("a"), Some("The selected Name is invalid.")),
            (
                &["not_regex:/^x/"],
                text("xy"),
                Some("The Name field format is invalid."),
            ),
            (&["regex:#^[0-9]+$#"], text("12"), None),
            (
                &["alpha"],
                text("ab1"),
                Some("The Name field must only contain letters."),
            ),
            (&["alpha"], text("ab"), None),
            (&["alpha_dash"], text("a-b_c"), None),
            (
                &["alpha_dash"],
                text("a b"),
                Some("The Name field must only contain letters, numbers, dashes, and underscores."),
            ),
            (&["digits:3"], text("12"), Some("The Name field must be 3 digits.")),
            (
                &["digits_between:2,3"],
                text("1234"),
                Some("The Name field must be between 2 and 3 digits."),
            ),
            (&["digits_between:2,3"], text("123"), None),
            (&["url"], text("https://user@[::1]:8080/a?b#c"), None),
            (
                &["url"],
                text("example.com"),
                Some("The Name field must be a valid URL."),
            ),
            (&["url"], text("1http://x"), Some("The Name field must be a valid URL.")),
            (&["uuid"], text("6ba7b810-9dad-11d1-80b4-00c04fd430c8"), None),
            (
                &["uuid"],
                text("6ba7b810"),
                Some("The Name field must be a valid UUID."),
            ),
            (&["ulid"], text("01ARZ3NDEKTSV4RRFFQ69G5FAV"), None),
            (
                &["ulid"],
                text("81ARZ3NDEKTSV4RRFFQ69G5FAV"),
                Some("The Name field must be a valid ULID."),
            ),
            (
                &["starts_with:A,B"],
                text("C1"),
                Some("The Name field must start with one of the following: A, B."),
            ),
            (&["ends_with:x"], text("ax"), None),
            (
                &["ends_with:x"],
                text("ay"),
                Some("The Name field must end with one of the following: x."),
            ),
            (&["lowercase"], text("aB"), Some("The Name field must be lowercase.")),
            (&["uppercase"], text("AB"), None),
            (&["uppercase"], text("Ab"), Some("The Name field must be uppercase.")),
            (&["nullable", "digits:2"], None, None),
            (&["exists:users,id"], text("x"), None),
        ];
        for (rules, value, expected) in cases {
            let parsed: Vec<Rule> = rules.iter().map(|rule| Rule::parse(rule)).collect();
            let result = check(&parsed, value.as_ref(), "Name", "en").map(|(_, message)| message);
            assert_eq!(result.as_deref(), expected, "{rules:?} {value:?}");
        }
    }

    #[test]
    fn malformed_parameters_are_unsupported() {
        for rule in [
            "max:x",
            "between:1",
            "between:a,b",
            "digits:x",
            "digits_between:1",
            "digits_between:a,b",
            "regex:abc",
            "regex:/unclosed",
            "regex:/(/",
            "starts_with",
            "required:x",
        ] {
            assert!(matches!(Rule::parse(rule), Rule::Unsupported(_)), "{rule}");
            assert_eq!(Rule::parse(rule).code(), "invalid");
        }
        assert_eq!(format!("{:?}", Rule::parse("regex:/a/")), "Regex(a)");
        assert_eq!(format!("{:?}", Rule::parse("not_regex:/a/")), "NotRegex(a)");
        assert_eq!(format!("{:?}", Rule::parse("nope")), "Unsupported(nope)");
        assert_eq!(format!("{:?}", Rule::named("mine", |_| Ok(()))), "Custom(mine)");
        assert_eq!(format!("{:?}", Rule::from("between:1,2")), "between");
        let codes: Vec<String> = [
            "nullable",
            "string",
            "numeric",
            "integer",
            "boolean",
            "date",
            "size:1",
            "in:a",
            "not_in:a",
            "alpha",
            "alpha_num",
            "alpha_dash",
            "digits:1",
            "digits_between:1,2",
            "url",
            "uuid",
            "ulid",
            "starts_with:a",
            "ends_with:a",
            "lowercase",
            "uppercase",
            "email",
            "min:1",
            "max:1",
        ]
        .iter()
        .map(|rule| Rule::parse(rule).code().to_owned())
        .collect();
        assert_eq!(
            codes,
            [
                "nullable",
                "string",
                "numeric",
                "integer",
                "boolean",
                "date",
                "size",
                "in",
                "notin",
                "alpha",
                "alphanum",
                "alphadash",
                "digits",
                "digitsbetween",
                "url",
                "uuid",
                "ulid",
                "startswith",
                "endswith",
                "lowercase",
                "uppercase",
                "email",
                "min",
                "max",
            ]
        );
    }
}
