//! One importable column: [`Field`], a fluent, immutable builder.

use std::fmt;
use std::sync::Arc;

use super::ownership::Ownership;
use super::rules::Rule;
use super::target::ImportTarget;
use super::value::{FieldValue, Label};
use crate::enums::FieldType;
use crate::reading::Cell;

/// A host normaliser: runs after trimming, before type coercion. Gets the cell's value (`None`
/// when blank) and the cell, returns the value to coerce (`None` = blank).
pub type Normalizer = Arc<dyn Fn(Option<Cell>, Option<&Cell>) -> Option<Cell> + Send + Sync>;

/// One importable column of an importer: `Field::text("name").label("Name").required()`.
///
/// Every builder method returns a changed copy.
#[derive(Clone)]
// `field_type` mirrors PHP's `Field::$type` (`type` is a keyword).
#[allow(clippy::struct_field_names)]
pub struct Field {
    pub(crate) name: String,
    pub(crate) field_type: FieldType,
    pub(crate) label: Option<Label>,
    pub(crate) help: Option<Label>,
    pub(crate) required: bool,
    // Unset, set to blank (`None`), or set to a value: three states, like PHP's `default`.
    #[allow(clippy::option_option)]
    pub(crate) default: Option<Option<FieldValue>>,
    pub(crate) example: Option<FieldValue>,
    pub(crate) aliases: Vec<(String, Vec<String>)>,
    pub(crate) rules: Vec<Rule>,
    pub(crate) normalizer: Option<Normalizer>,
    pub(crate) max: Option<f64>,
    pub(crate) min: Option<f64>,
    pub(crate) formats: Vec<String>,
    pub(crate) true_values: Vec<String>,
    pub(crate) false_values: Vec<String>,
    pub(crate) options: Vec<(String, Label)>,
    pub(crate) in_template: bool,
    pub(crate) scale: u8,
    pub(crate) target: Option<ImportTarget>,
    pub(crate) lookup: Vec<String>,
    pub(crate) ownership: Ownership,
    pub(crate) case_insensitive: bool,
    pub(crate) store_as: Option<String>,
}

impl fmt::Debug for Field {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Field")
            .field("name", &self.name)
            .field("type", &self.field_type)
            .field("required", &self.required)
            .finish_non_exhaustive()
    }
}

impl Field {
    fn new(name: impl Into<String>, field_type: FieldType) -> Self {
        Self {
            name: name.into(),
            field_type,
            label: None,
            help: None,
            required: false,
            default: None,
            example: None,
            aliases: Vec::new(),
            rules: Vec::new(),
            normalizer: None,
            max: None,
            min: None,
            formats: Vec::new(),
            true_values: Vec::new(),
            false_values: Vec::new(),
            options: Vec::new(),
            in_template: true,
            scale: 2,
            target: None,
            lookup: Vec::new(),
            ownership: Ownership::inherit(),
            case_insensitive: false,
            store_as: None,
        }
    }

    /// A text field.
    pub fn text(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::Text)
    }

    /// An integer field.
    pub fn integer(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::Integer)
    }

    /// A decimal field with `scale` decimals (clamped to 0–10), kept as an exact decimal string.
    pub fn decimal(name: impl Into<String>, scale: u8) -> Self {
        let mut field = Self::new(name, FieldType::Decimal);
        field.scale = scale.min(10);
        field
    }

    /// A boolean field (`yes`/`no`, `áno`/`nie`, `1`/`0`, `x`, …).
    pub fn boolean(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::Boolean)
    }

    /// A date field.
    pub fn date(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::Date)
    }

    /// A date-time field.
    pub fn datetime(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::DateTime)
    }

    /// An email field (lower-cased, validated).
    pub fn email(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::Email)
    }

    /// A choice field: one of `options()`.
    pub fn choice(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::Choice)
    }

    /// A reference to another table's record, looked up inside the owner (`to()` + `by()`).
    pub fn reference(name: impl Into<String>) -> Self {
        Self::new(name, FieldType::Reference)
    }

    fn with(&self, change: impl FnOnce(&mut Self)) -> Self {
        let mut copy = self.clone();
        change(&mut copy);
        copy
    }

    /// The label: a translation key or text, or one text per locale.
    #[must_use]
    pub fn label(&self, label: impl Into<Label>) -> Self {
        let label = label.into();
        self.with(|field| field.label = Some(label))
    }

    /// The help text a template's hint row shows.
    #[must_use]
    pub fn help(&self, help: impl Into<Label>) -> Self {
        let help = help.into();
        self.with(|field| field.help = Some(help))
    }

    /// The field must hold a value.
    #[must_use]
    pub fn required(&self) -> Self {
        self.with(|field| field.required = true)
    }

    /// The field may stay blank (the default).
    #[must_use]
    pub fn nullable(&self) -> Self {
        self.with(|field| field.required = false)
    }

    /// The value a blank or unmapped cell takes.
    #[must_use]
    pub fn default(&self, value: impl Into<FieldValue>) -> Self {
        let value = value.into();
        self.with(|field| field.default = Some(Some(value)))
    }

    /// A blank or unmapped cell is null, explicitly (PHP `default(null)`).
    #[must_use]
    pub fn default_null(&self) -> Self {
        self.with(|field| field.default = Some(None))
    }

    /// The value a template's example row shows.
    #[must_use]
    pub fn example(&self, value: impl Into<FieldValue>) -> Self {
        let value = value.into();
        self.with(|field| field.example = Some(value))
    }

    /// Extra header names that map to this field, in every locale.
    #[must_use]
    pub fn aliases<I, S>(&self, aliases: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.aliases_in("*", aliases)
    }

    /// Extra header names that map to this field in `locale` (`*` = every locale).
    #[must_use]
    pub fn aliases_in<I, S>(&self, locale: &str, aliases: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let list: Vec<String> = aliases.into_iter().map(Into::into).collect();
        self.with(|field| {
            if let Some((_, existing)) = field.aliases.iter_mut().find(|(code, _)| code == locale) {
                existing.extend(list);
            } else {
                field.aliases.push((locale.to_owned(), list));
            }
        })
    }

    /// Laravel string rules (`"max:255|alpha_dash"`): each part is one rule.
    #[must_use]
    pub fn rules(&self, rules: &str) -> Self {
        self.with(|field| {
            for part in rules.split('|').filter(|part| !part.is_empty()) {
                field.rules.push(Rule::parse(part));
            }
        })
    }

    /// One rule, such as a [`Rule::custom`] check.
    #[must_use]
    pub fn rule(&self, rule: Rule) -> Self {
        self.with(|field| field.rules.push(rule))
    }

    /// A normaliser that runs after trimming, before type coercion.
    #[must_use]
    pub fn normalize_using(
        &self,
        normalizer: impl Fn(Option<Cell>, Option<&Cell>) -> Option<Cell> + Send + Sync + 'static,
    ) -> Self {
        let normalizer: Normalizer = Arc::new(normalizer);
        self.with(|field| field.normalizer = Some(normalizer))
    }

    /// The largest value (number fields) or the longest text (text fields).
    #[must_use]
    pub fn max(&self, max: f64) -> Self {
        self.with(|field| field.max = Some(max))
    }

    /// The smallest value or the shortest text.
    #[must_use]
    pub fn min(&self, min: f64) -> Self {
        self.with(|field| field.min = Some(min))
    }

    /// Extra date formats (PHP `createFromFormat` letters), tried after the configured ones.
    #[must_use]
    pub fn formats<I, S>(&self, formats: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let formats: Vec<String> = formats.into_iter().map(Into::into).collect();
        self.with(|field| field.formats.extend(formats))
    }

    /// Extra words that read as true.
    #[must_use]
    pub fn true_values<I, S>(&self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let values: Vec<String> = values.into_iter().map(Into::into).collect();
        self.with(|field| field.true_values.extend(values))
    }

    /// Extra words that read as false.
    #[must_use]
    pub fn false_values<I, S>(&self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let values: Vec<String> = values.into_iter().map(Into::into).collect();
        self.with(|field| field.false_values.extend(values))
    }

    /// The allowed values with their labels (`[("active", "Active"), ("01", "imports.codes.one")]`).
    #[must_use]
    pub fn options<I, V, L>(&self, options: I) -> Self
    where
        I: IntoIterator<Item = (V, L)>,
        V: Into<String>,
        L: Into<Label>,
    {
        let options: Vec<(String, Label)> = options
            .into_iter()
            .map(|(value, label)| (value.into(), label.into()))
            .collect();
        self.with(|field| {
            field.options.clear();
            for (value, label) in options {
                if let Some(existing) = field.options.iter_mut().find(|(code, _)| *code == value) {
                    existing.1 = label;
                } else {
                    field.options.push((value, label));
                }
            }
        })
    }

    /// The cases of an `enums-for-rust-laravel` enum, each value with its label in the current
    /// locale (PHP: `options(Enum::class)`).
    #[must_use]
    pub fn options_of<E: enums_for_rust_laravel::Helpers>(&self) -> Self {
        self.options(
            E::CASES
                .iter()
                .map(|case| (case.value().to_string(), Label::Text(case.label()))),
        )
    }

    /// The allowed values, each its own label (PHP: a list).
    #[must_use]
    pub fn values<I, S>(&self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.options(values.into_iter().map(|value| {
            let value: String = value.into();
            (value.clone(), Label::Text(value))
        }))
    }

    /// Leave the field out of templates.
    #[must_use]
    pub fn exclude_from_template(&self) -> Self {
        self.with(|field| field.in_template = false)
    }

    /// The referenced table (a reference field).
    #[must_use]
    pub fn to(&self, target: ImportTarget) -> Self {
        self.with(|field| field.target = Some(target))
    }

    /// The columns a reference's value is looked up by, tried in order.
    #[must_use]
    pub fn by<I, S>(&self, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let columns: Vec<String> = columns.into_iter().map(Into::into).collect();
        self.with(|field| field.lookup = columns)
    }

    /// How the referenced records belong to the owner (default: the importer's rule).
    #[must_use]
    pub fn owned_by(&self, ownership: Ownership) -> Self {
        self.with(|field| field.ownership = ownership)
    }

    /// The column the referenced record's key goes into (`vendor_id`).
    #[must_use]
    pub fn store_as(&self, column: impl Into<String>) -> Self {
        let column = column.into();
        self.with(|field| field.store_as = Some(column))
    }

    /// Look the reference up lower-cased.
    #[must_use]
    pub fn case_insensitive(&self) -> Self {
        self.with(|field| field.case_insensitive = true)
    }

    // Reading --------------------------------------------------------------------------------

    /// The field's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The field's type.
    #[must_use]
    pub const fn field_type(&self) -> FieldType {
        self.field_type
    }

    /// Whether the field must hold a value.
    #[must_use]
    pub const fn is_required(&self) -> bool {
        self.required
    }

    /// Whether the field declares a default.
    #[must_use]
    pub const fn has_default(&self) -> bool {
        self.default.is_some()
    }

    /// The default value (`None` for no default or a null default).
    #[must_use]
    pub fn default_value(&self) -> Option<&FieldValue> {
        self.default.as_ref().and_then(Option::as_ref)
    }

    /// The decimal scale.
    #[must_use]
    pub const fn scale(&self) -> u8 {
        self.scale
    }

    /// The option codes, in order.
    #[must_use]
    pub fn option_values(&self) -> Vec<String> {
        self.options.iter().map(|(value, _)| value.clone()).collect()
    }

    /// The column a reference's key is stored in.
    #[must_use]
    pub fn stored_as(&self) -> Option<&str> {
        self.store_as.as_deref()
    }

    /// Whether the field shows in templates.
    #[must_use]
    pub const fn in_template(&self) -> bool {
        self.in_template
    }

    /// The label in `locale` (the current one when `None`); the name when it has none.
    #[must_use]
    pub fn label_in(&self, locale: Option<&str>) -> String {
        self.label
            .as_ref()
            .and_then(|label| label.text_in(locale))
            .unwrap_or_else(|| self.name.clone())
    }

    /// The help text in `locale`.
    #[must_use]
    pub fn help_in(&self, locale: Option<&str>) -> Option<String> {
        self.help.as_ref().and_then(|help| help.text_in(locale))
    }

    /// The aliases for `locale`: the every-locale ones first.
    #[must_use]
    pub fn aliases_for(&self, locale: &str) -> Vec<String> {
        let of = |code: &str| {
            self.aliases
                .iter()
                .filter(|(name, _)| name == code)
                .flat_map(|(_, list)| list.clone())
                .collect::<Vec<_>>()
        };
        let mut aliases = of("*");
        if locale != "*" {
            aliases.extend(of(locale));
        }
        aliases
    }

    /// An option's label in `locale`; the value itself when it has none.
    #[must_use]
    pub fn option_label(&self, value: &str, locale: Option<&str>) -> String {
        self.options
            .iter()
            .find(|(code, _)| code == value)
            .and_then(|(_, label)| label.text_in(locale))
            .unwrap_or_else(|| value.to_owned())
    }

    /// The value a template's example row shows.
    #[must_use]
    pub fn example_value(&self) -> FieldValue {
        if let Some(example) = &self.example {
            return example.clone();
        }
        match self.field_type {
            FieldType::Text => FieldValue::Text("Text".to_owned()),
            FieldType::Integer => FieldValue::Int(1),
            FieldType::Decimal => FieldValue::Text(format!("1.{}", "0".repeat(usize::from(self.scale)))),
            FieldType::Boolean => FieldValue::Text("yes".to_owned()),
            FieldType::Date => FieldValue::Text("2026-01-15".to_owned()),
            FieldType::DateTime => FieldValue::Text("2026-01-15 09:30".to_owned()),
            FieldType::Email => FieldValue::Text("jane@example.com".to_owned()),
            FieldType::Choice => self
                .options
                .first()
                .map_or_else(|| FieldValue::Text(String::new()), |(code, _)| php_key(code)),
            FieldType::Reference => FieldValue::Text(String::new()),
        }
    }
}

/// An option code as PHP holds it as an array key: a decimal integer string becomes an int.
pub(crate) fn php_key(code: &str) -> FieldValue {
    let digits = code.strip_prefix('-').unwrap_or(code);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && code != "-0";
    match code.parse::<i64>() {
        Ok(number) if canonical => FieldValue::Int(number),
        _ => FieldValue::Text(code.to_owned()),
    }
}
