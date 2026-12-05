//! A field's extra validation rules: Laravel's string rules the row pipeline checks, plus custom
//! checks.
//!
//! The PHP twin hands every rule to Laravel's validator. Laravel Rust validates at compile time,
//! so this crate checks a fixed set of Laravel's string rules itself (with Laravel's English
//! messages, overridable through the application's `validation.<rule>` lines) and refuses any
//! other rule when the importer registers, so no rule is silently ignored.

use std::fmt;
use std::sync::Arc;

use package_toolkit_for_rust_laravel::translation;
use regex::Regex;

use super::value::FieldValue;
use crate::values::numbers;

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
    /// `email` (any variant: `email:rfc`, …).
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
    /// `url`.
    Url,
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
            "email" => Self::Email,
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
            "url" => Self::Url,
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
            Self::Url => "url",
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

    /// Whether the rule is a database presence rule (`exists`, `unique`).
    pub(crate) fn is_presence(&self) -> bool {
        matches!(self, Self::Unsupported(rule) if {
            let lower = rule.to_ascii_lowercase();
            lower == "exists" || lower == "unique" || lower.starts_with("exists:") || lower.starts_with("unique:")
        })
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
    for flag in flags.chars() {
        match flag {
            'i' | 'm' | 's' | 'x' => inline.push(flag),
            'u' | 'D' => {}
            _ => return None,
        }
    }
    let source = if inline.is_empty() {
        body.to_owned()
    } else {
        format!("(?{inline}){body}")
    };
    Regex::new(&source).ok()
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
            let ok = size(value, measure).is_some_and(|size| size <= numbers::to_float(max));
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("max", max.clone())]))
            }
        }
        Rule::Min(min) => {
            let ok = size(value, measure).is_some_and(|size| size >= numbers::to_float(min));
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("min", min.clone())]))
            }
        }
        Rule::Size(expected) => {
            let ok = size(value, measure).is_some_and(|size| (size - numbers::to_float(expected)).abs() < f64::EPSILON);
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("size", expected.clone())]))
            }
        }
        Rule::Between(low, high) => {
            let ok = size(value, measure)
                .is_some_and(|size| size >= numbers::to_float(low) && size <= numbers::to_float(high));
            if ok {
                None
            } else {
                Some(Failure::Rule(vec![("min", low.clone()), ("max", high.clone())]))
            }
        }
        Rule::In(list) => passes(list.iter().any(|allowed| *allowed == text)),
        Rule::NotIn(list) => passes(!list.iter().any(|denied| *denied == text)),
        Rule::Regex(pattern) => passes(scalar(value) && pattern.is_match(&text)),
        Rule::NotRegex(pattern) => passes(scalar(value) && !pattern.is_match(&text)),
        Rule::Alpha => passes(scalar(value) && !text.is_empty() && text.chars().all(char::is_alphabetic)),
        Rule::AlphaNum => passes(scalar(value) && !text.is_empty() && text.chars().all(char::is_alphanumeric)),
        Rule::AlphaDash => passes(
            scalar(value) && !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_'),
        ),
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
        Rule::Url => passes(value.as_str().is_some_and(is_url)),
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

fn size(value: &FieldValue, measure: Measure) -> Option<f64> {
    match (measure, value) {
        (Measure::Numeric, FieldValue::Int(number)) => {
            #[allow(clippy::cast_precision_loss)] // a size comparison, as PHP compares floats
            Some(*number as f64)
        }
        (Measure::Numeric, FieldValue::Float(number)) => Some(*number),
        (Measure::Numeric, FieldValue::Text(text) | FieldValue::Decimal(text)) if numbers::is_numeric(text) => {
            Some(numbers::to_float(text))
        }
        _ => {
            #[allow(clippy::cast_precision_loss)] // a character count
            Some(value.as_text().chars().count() as f64)
        }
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

/// A URL with a scheme and a host, as Laravel's `url` rule needs.
fn is_url(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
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
        Rule::Url => "url",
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
        assert!(Rule::parse("unique:users").is_presence());
        assert!(matches!(Rule::parse("after:today"), Rule::Unsupported(_)));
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
}
