//! The per-cell value pipeline, in its normative order: trim (NBSP, U+202F, zero-width too) →
//! blank is null → the field's `normalize_using()` → type coercion → `default()`. A failure is a
//! cell error, never a panic.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

use jiff::tz::TimeZone;
use package_toolkit_for_rust_laravel::translation;
use serde_json::Value;

use crate::config::ImportsConfig;
use crate::definition::{Field, FieldValue};
use crate::enums::FieldType;
use crate::reading::Cell;
use crate::support::locales;
use crate::values::{dates, numbers, strings};
use crate::xlsx::SerialDate;

/// One cell after the value pipeline: the typed value, or the error code that stopped it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Coerced {
    pub(crate) value: Option<FieldValue>,
    pub(crate) error: Option<String>,
    pub(crate) params: Vec<(String, Value)>,
}

impl Coerced {
    const fn value(value: Option<FieldValue>) -> Self {
        Self {
            value,
            error: None,
            params: Vec::new(),
        }
    }

    fn error(code: &str, params: Vec<(&str, Value)>) -> Self {
        Self {
            value: None,
            error: Some(code.to_owned()),
            params: params
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        }
    }

    pub(crate) const fn failed(&self) -> bool {
        self.error.is_some()
    }
}

/// The lower-cased words a boolean cell may hold, from every shipped and header locale.
#[derive(Debug, Clone, Default)]
struct BooleanWords {
    truthy: Vec<String>,
    falsy: Vec<String>,
}

/// Cached per set of locales; bounded by the configured locale lists.
static BOOLEANS: LazyLock<RwLock<HashMap<Vec<String>, BooleanWords>>> = LazyLock::new(Default::default);

fn boolean_words(header_locales: &[String]) -> BooleanWords {
    let mut locales: Vec<String> = Vec::new();
    for locale in ["en".to_owned(), "sk".to_owned()]
        .into_iter()
        .chain(header_locales.iter().cloned())
    {
        if !locales.contains(&locale) {
            locales.push(locale);
        }
    }
    if let Ok(cache) = BOOLEANS.read()
        && let Some(words) = cache.get(&locales)
    {
        return words.clone();
    }
    let mut words = BooleanWords::default();
    for locale in &locales {
        for (kind, list) in [("true", &mut words.truthy), ("false", &mut words.falsy)] {
            for index in 0.. {
                let Some(word) = translation::get_in(locale, &format!("imports::booleans.{kind}.{index}")) else {
                    break;
                };
                let word = word.to_lowercase();
                if !list.contains(&word) {
                    list.push(word);
                }
            }
        }
    }
    if let Ok(mut cache) = BOOLEANS.write() {
        cache.insert(locales, words.clone());
    }
    words
}

/// The value pipeline of one session: its locale, time zone and limits.
#[derive(Debug, Clone)]
pub(crate) struct CellNormalizer {
    locale: String,
    timezone: TimeZone,
    cell_length: usize,
    date_formats: Vec<String>,
    datetime_formats: Vec<String>,
    date1904: bool,
    header_locales: Vec<String>,
}

impl CellNormalizer {
    #[allow(clippy::too_many_arguments)] // PHP's constructor, one value each (the app time zone is UTC)
    pub(crate) fn new(
        locale: &str,
        timezone: TimeZone,
        cell_length: usize,
        date_formats: Vec<String>,
        datetime_formats: Vec<String>,
        date1904: bool,
        header_locales: Vec<String>,
    ) -> Self {
        Self {
            locale: locale.to_owned(),
            timezone,
            cell_length,
            date_formats,
            datetime_formats,
            date1904,
            header_locales,
        }
    }

    /// The pipeline of a session: the config's formats, the app time zone (UTC).
    pub(crate) fn for_session(locale: &str, timezone: TimeZone, date1904: bool, cell_length: Option<u64>) -> Self {
        let config = ImportsConfig::current();
        let length = cell_length.unwrap_or_else(|| u64::try_from(config.cell_length.get()).unwrap_or(u64::MAX));
        Self::new(
            locale,
            timezone,
            usize::try_from(length).unwrap_or(usize::MAX),
            config.date_formats(),
            config.datetime_formats(),
            date1904,
            config.header_locales(),
        )
    }

    /// Normalises one field's cell.
    pub(crate) fn normalize(&self, field: &Field, cell: Option<&Cell>) -> Coerced {
        if let Some(Cell::Error(code)) = cell {
            return Coerced::error("spreadsheet_error", vec![("code", Value::String(code.clone()))]);
        }
        let mut value = match cell {
            Some(Cell::Text(text)) => self.trimmed(text, Cell::Text).map_err(Some),
            Some(Cell::Number(text)) => self.trimmed(text, Cell::Number).map_err(Some),
            other => Ok(other.cloned()),
        };
        if let Err(Some(error)) = value {
            return error;
        }
        let mut is_number = matches!(cell, Some(Cell::Number(_)));
        if let Some(normalizer) = &field.normalizer {
            let given = value.unwrap_or_default();
            let normalized = normalizer(given, cell);
            // A string handed back from a number cell stays a number, as PHP keeps its flag.
            is_number =
                matches!(normalized, Some(Cell::Number(_))) || (is_number && matches!(normalized, Some(Cell::Text(_))));
            value = Ok(match normalized {
                Some(Cell::Text(text)) => Some(Cell::Text(strings::trim_cell(&text).to_owned()))
                    .filter(|cell| !matches!(cell, Cell::Text(text) if text.is_empty())),
                Some(Cell::Number(text)) => Some(Cell::Number(strings::trim_cell(&text).to_owned()))
                    .filter(|cell| !matches!(cell, Cell::Number(text) if text.is_empty())),
                other => other,
            });
        }
        let Ok(Some(value)) = value else {
            return Coerced::value(field.default.clone().flatten());
        };
        self.coerce(field, &value, is_number)
    }

    /// A string cell trimmed: blank is `None`, too long is the `too_long` error.
    fn trimmed(&self, text: &str, make: fn(String) -> Cell) -> Result<Option<Cell>, Coerced> {
        let trimmed = strings::trim_cell(text);
        if trimmed.is_empty() {
            return Ok(None);
        }
        if trimmed.chars().count() > self.cell_length {
            return Err(Coerced::error("too_long", vec![("max", Value::from(self.cell_length))]));
        }
        Ok(Some(make(trimmed.to_owned())))
    }

    fn coerce(&self, field: &Field, value: &Cell, is_number: bool) -> Coerced {
        match field.field_type {
            FieldType::Text | FieldType::Reference => Self::text(value, is_number),
            FieldType::Integer => self.integer(value, is_number),
            FieldType::Decimal => self.decimal(field, value, is_number),
            FieldType::Boolean => self.boolean(field, value),
            FieldType::Date => self.date(field, value, false),
            FieldType::DateTime => self.date(field, value, true),
            FieldType::Email => match value {
                Cell::Text(text) | Cell::Number(text) => Coerced::value(Some(FieldValue::Text(text.to_lowercase()))),
                _ => Coerced::error("invalid_value", Vec::new()),
            },
            FieldType::Choice => self.choice(field, value),
        }
    }

    fn text(value: &Cell, is_number: bool) -> Coerced {
        match value {
            Cell::Date(date) => {
                let midnight = date.hour() == 0 && date.minute() == 0 && date.second() == 0;
                Coerced::value(Some(FieldValue::Text(dates::format_civil(
                    *date,
                    if midnight { "Y-m-d" } else { "Y-m-d H:i:s" },
                ))))
            }
            Cell::Boolean(flag) => {
                Coerced::value(Some(FieldValue::Text(if *flag { "TRUE" } else { "FALSE" }.to_owned())))
            }
            Cell::Number(text) if is_number => Coerced::value(Some(FieldValue::Text(
                numbers::plain(text).unwrap_or_else(|| text.clone()),
            ))),
            Cell::Text(text) if is_number => Coerced::value(Some(FieldValue::Text(
                numbers::plain(text).unwrap_or_else(|| text.clone()),
            ))),
            Cell::Text(text) | Cell::Number(text) => Coerced::value(Some(FieldValue::Text(text.clone()))),
            Cell::Error(_) => Coerced::error("invalid_value", Vec::new()),
        }
    }

    fn numeric(&self, value: &Cell, is_number: bool) -> Option<String> {
        match value {
            Cell::Number(text) | Cell::Text(text) if is_number => numbers::plain(text),
            Cell::Text(text) | Cell::Number(text) => numbers::parse(text, &self.locale),
            _ => None,
        }
    }

    fn integer(&self, value: &Cell, is_number: bool) -> Coerced {
        let Some(plain) = self
            .numeric(value, is_number)
            .filter(|plain| numbers::is_integer(plain))
        else {
            return Coerced::error("invalid_integer", Vec::new());
        };
        if !numbers::fits_int(&plain) {
            return Coerced::error("integer_overflow", Vec::new());
        }
        plain.parse::<i64>().map_or_else(
            |_| Coerced::error("integer_overflow", Vec::new()),
            |number| Coerced::value(Some(FieldValue::Int(number))),
        )
    }

    fn decimal(&self, field: &Field, value: &Cell, is_number: bool) -> Coerced {
        match self.numeric(value, is_number) {
            Some(plain) => Coerced::value(Some(FieldValue::Decimal(numbers::round(
                &plain,
                usize::from(field.scale),
            )))),
            None => Coerced::error("invalid_number", Vec::new()),
        }
    }

    fn boolean(&self, field: &Field, value: &Cell) -> Coerced {
        let word = match value {
            Cell::Boolean(flag) => return Coerced::value(Some(FieldValue::Bool(*flag))),
            Cell::Text(text) | Cell::Number(text) => text.to_lowercase(),
            _ => return Coerced::error("invalid_boolean", Vec::new()),
        };
        let words = boolean_words(&self.header_locales);
        if words.truthy.contains(&word) || field.true_values.iter().any(|extra| extra.to_lowercase() == word) {
            return Coerced::value(Some(FieldValue::Bool(true)));
        }
        if words.falsy.contains(&word) || field.false_values.iter().any(|extra| extra.to_lowercase() == word) {
            return Coerced::value(Some(FieldValue::Bool(false)));
        }
        Coerced::error("invalid_boolean", Vec::new())
    }

    fn date(&self, field: &Field, value: &Cell, with_time: bool) -> Coerced {
        let invalid = if with_time { "invalid_datetime" } else { "invalid_date" };
        let text = match value {
            Cell::Date(date) => return self.dated(*date, with_time),
            Cell::Text(text) | Cell::Number(text) => text,
            _ => return Coerced::error("invalid_date", Vec::new()),
        };
        if numbers::is_numeric(text) && is_plain_decimal(text) {
            let serial = numbers::to_float(text);
            #[allow(clippy::cast_precision_loss)] // the ceiling is far below 2^53
            let ceiling = SerialDate::MAX as f64;
            if !(1.0..=ceiling).contains(&serial) {
                return Coerced::error(invalid, Vec::new());
            }
            return SerialDate::to_date(text, self.date1904, &self.timezone).map_or_else(
                || Coerced::error(invalid, Vec::new()),
                |date| self.dated(date, with_time),
            );
        }
        let formats: Vec<&String> = if with_time {
            self.datetime_formats
                .iter()
                .chain(&self.date_formats)
                .chain(&field.formats)
                .collect()
        } else {
            self.date_formats.iter().chain(&field.formats).collect()
        };
        for format in formats {
            if let Some(date) = dates::parse(format, text, &self.timezone) {
                return self.dated(date, with_time);
            }
        }
        Coerced::error(
            invalid,
            vec![(
                "format",
                Value::String(if with_time { "yyyy-mm-dd hh:mm" } else { "yyyy-mm-dd" }.to_owned()),
            )],
        )
    }

    /// A file's clock reads in the session time zone; a date-time leaves as that instant, a date
    /// stays the calendar day.
    fn dated(&self, date: jiff::civil::DateTime, with_time: bool) -> Coerced {
        if !with_time {
            return Coerced::value(Some(FieldValue::Date(date.date())));
        }
        match self.timezone.to_zoned_datetime(date) {
            Ok(zoned) => Coerced::value(Some(FieldValue::DateTime(zoned.timestamp()))),
            Err(_) => Coerced::error("invalid_datetime", Vec::new()),
        }
    }

    fn choice(&self, field: &Field, value: &Cell) -> Coerced {
        let values = || {
            vec![(
                "values",
                Value::String(
                    field
                        .options
                        .iter()
                        .map(|(code, _)| code.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
            )]
        };
        let text = match value {
            Cell::Text(text) | Cell::Number(text) => text,
            _ => return Coerced::error("invalid_choice", values()),
        };
        // The value as typed first (`01`, `1.50` are codes), then as a number (`1.0` from a number cell).
        let raw = text.to_lowercase();
        let plain = numbers::plain(text).map_or_else(|| raw.clone(), |plain| plain.to_lowercase());
        let mut needles = vec![raw];
        if !needles.contains(&plain) {
            needles.push(plain);
        }
        let matching = locales::matching(&self.locale, &self.header_locales);
        for needle in &needles {
            for (option, _) in &field.options {
                if option.to_lowercase() == *needle {
                    return Coerced::value(Some(FieldValue::Text(option.clone())));
                }
                for locale in &matching {
                    if field.option_label(option, Some(locale)).to_lowercase() == *needle {
                        return Coerced::value(Some(FieldValue::Text(option.clone())));
                    }
                }
            }
        }
        Coerced::error("invalid_choice", values())
    }
}

/// `^\d+(\.\d+)?$`.
fn is_plain_decimal(text: &str) -> bool {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    !whole.is_empty()
        && !fraction.is_empty()
        && whole.bytes().all(|byte| byte.is_ascii_digit())
        && fraction.bytes().all(|byte| byte.is_ascii_digit())
}
