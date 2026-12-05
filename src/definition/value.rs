//! A field's typed value after the value pipeline, and the labels a definition declares.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use package_toolkit_for_rust_laravel::{locale, translation};
use serde_json::Value;

/// One field's value after the value pipeline: the type follows the field's type.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// Text, email, choice (the option code) and reference (the looked-up value) fields.
    Text(String),
    /// An integer field.
    Int(i64),
    /// A float (only from a host's `default()` or `normalize_using()`).
    Float(f64),
    /// A decimal field, as an exact decimal string rounded to the field's scale (`"1.50"`).
    Decimal(String),
    /// A boolean field.
    Bool(bool),
    /// A date field: the calendar day.
    Date(Date),
    /// A date-time field: the instant.
    DateTime(Timestamp),
}

impl FieldValue {
    /// The value as text: dates as `Y-m-d` / `Y-m-d H:i:s` (UTC), booleans as `1` / `0`.
    #[must_use]
    pub fn as_text(&self) -> String {
        match self {
            Self::Text(text) | Self::Decimal(text) => text.clone(),
            Self::Int(value) => value.to_string(),
            Self::Float(value) => crate::values::strings::php_float_string(*value),
            Self::Bool(value) => if *value { "1" } else { "0" }.to_owned(),
            Self::Date(date) => date.strftime("%Y-%m-%d").to_string(),
            Self::DateTime(instant) => {
                let civil = instant.to_zoned_datetime(jiff::tz::TimeZone::UTC).datetime();
                let midnight = civil.hour() == 0 && civil.minute() == 0 && civil.second() == 0;
                if midnight {
                    civil.strftime("%Y-%m-%d").to_string()
                } else {
                    civil.strftime("%Y-%m-%d %H:%M:%S").to_string()
                }
            }
        }
    }

    /// The value as JSON: numbers as numbers, decimals as strings, dates as `Y-m-d[ H:i:s]`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::Text(text) | Self::Decimal(text) => Value::String(text.clone()),
            Self::Int(value) => Value::from(*value),
            Self::Float(value) => serde_json::Number::from_f64(*value).map_or(Value::Null, Value::Number),
            Self::Bool(value) => Value::Bool(*value),
            Self::Date(date) => Value::String(date.strftime("%Y-%m-%d").to_string()),
            Self::DateTime(instant) => Value::String(
                instant
                    .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                    .datetime()
                    .strftime("%Y-%m-%d %H:%M:%S")
                    .to_string(),
            ),
        }
    }

    /// The text a string rule reads, `None` for a value PHP holds as no string.
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(text) | Self::Decimal(text) => Some(text),
            _ => None,
        }
    }
}

impl From<&str> for FieldValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for FieldValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&String> for FieldValue {
    fn from(value: &String) -> Self {
        Self::Text(value.clone())
    }
}

impl From<i64> for FieldValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for FieldValue {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<u32> for FieldValue {
    fn from(value: u32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<f64> for FieldValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<bool> for FieldValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<Date> for FieldValue {
    fn from(value: Date) -> Self {
        Self::Date(value)
    }
}

impl From<Timestamp> for FieldValue {
    fn from(value: Timestamp) -> Self {
        Self::DateTime(value)
    }
}

impl From<DateTime> for FieldValue {
    /// A wall-clock date and time, read in UTC.
    fn from(value: DateTime) -> Self {
        value.to_zoned_datetime(jiff::tz::TimeZone::UTC).map_or_else(
            |_| Self::Text(value.to_string()),
            |zoned| Self::DateTime(zoned.timestamp()),
        )
    }
}

/// A label, a help text or an option label: a translation key (or plain text), or one text per
/// locale. Locale maps fall back to the fallback locale, then the first entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    /// A translation key, or plain text when no line has that key.
    Text(String),
    /// One text per locale, in declaration order.
    Locales(Vec<(String, String)>),
}

impl Label {
    /// The text in `locale` (the current one when `None`); `None` for an empty label.
    #[must_use]
    pub fn text_in(&self, locale: Option<&str>) -> Option<String> {
        let current = locale.map_or_else(current_locale, ToOwned::to_owned);
        match self {
            Self::Text(text) if text.is_empty() => None,
            Self::Text(text) => Some(
                translation::get_in(&current, text)
                    .filter(|line| !line.is_empty())
                    .unwrap_or_else(|| text.clone()),
            ),
            Self::Locales(map) if map.is_empty() => None,
            Self::Locales(map) => {
                let fallback = fallback_locale();
                let find = |wanted: &str| {
                    map.iter()
                        .find(|(code, _)| code == wanted)
                        .map(|(_, text)| text.clone())
                };
                find(&current)
                    .or_else(|| find(&fallback))
                    .or_else(|| map.first().map(|(_, text)| text.clone()))
                    .filter(|text| !text.is_empty())
            }
        }
    }
}

impl From<&str> for Label {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for Label {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl<const N: usize> From<[(&str, &str); N]> for Label {
    fn from(value: [(&str, &str); N]) -> Self {
        Self::Locales(
            value
                .iter()
                .map(|(code, text)| ((*code).to_owned(), (*text).to_owned()))
                .collect(),
        )
    }
}

impl From<Vec<(String, String)>> for Label {
    fn from(value: Vec<(String, String)>) -> Self {
        Self::Locales(value)
    }
}

/// The current locale, `en` when none is set (PHP `Locales::current`).
pub(crate) fn current_locale() -> String {
    let current = locale::current();
    if current.is_empty() { "en".to_owned() } else { current }
}

/// The fallback locale, `en` when none is set.
pub(crate) fn fallback_locale() -> String {
    let fallback = locale::fallback();
    if fallback.is_empty() { "en".to_owned() } else { fallback }
}
