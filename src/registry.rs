//! The registered importers, validated once with the PHP twin's rules (`ImporterRegistry` +
//! `DefinitionValidator`).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use package_toolkit_for_rust_laravel::reference::ModelRef;
use regex::Regex;

use crate::config::MAX_COLUMNS_CEILING;
use crate::data::{FieldDescriptor, ImporterDescriptor, OptionDescriptor};
use crate::definition::{ChangeDetection, Field, FileImporter, ImportTarget, Importer, Label, Ownership, Record};
use crate::enums::{DuplicateMode, FieldType, ImportKind, ImportOperation, RollbackOutcome};
use crate::error::ImportsError;
use crate::rows::ImportContext;

/// One registered importer: of rows or of files.
#[derive(Clone)]
pub enum Definition {
    /// An importer of sheet rows.
    Rows(Arc<dyn Importer>),
    /// An importer of files.
    Files(Arc<dyn FileImporter>),
}

impl fmt::Debug for Definition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple(match self {
                Self::Rows(_) => "Rows",
                Self::Files(_) => "Files",
            })
            .field(&self.key())
            .finish()
    }
}

impl Definition {
    /// The key.
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Rows(importer) => importer.key(),
            Self::Files(importer) => importer.key(),
        }
    }

    /// The label.
    #[must_use]
    pub fn label(&self) -> Label {
        match self {
            Self::Rows(importer) => importer.label(),
            Self::Files(importer) => importer.label(),
        }
    }

    /// The label in `locale` (the key's headline when empty).
    #[must_use]
    pub fn label_in(&self, locale: Option<&str>) -> String {
        self.label()
            .text_in(locale)
            .unwrap_or_else(|| crate::definition::importer::headline(&self.key()))
    }

    /// Rows or files.
    #[must_use]
    pub const fn kind(&self) -> ImportKind {
        match self {
            Self::Rows(_) => ImportKind::Rows,
            Self::Files(_) => ImportKind::Files,
        }
    }

    /// The ownership rule.
    #[must_use]
    pub fn ownership(&self) -> Ownership {
        match self {
            Self::Rows(importer) => importer.ownership(),
            Self::Files(importer) => importer.ownership(),
        }
    }

    /// The table records go to.
    #[must_use]
    pub fn target(&self) -> ImportTarget {
        match self {
            Self::Rows(importer) => importer.target(),
            Self::Files(importer) => importer.target(),
        }
    }

    /// Whether `actor` may do `operation` for `owner`.
    pub async fn authorize(&self, actor: Option<&ModelRef>, owner: &ModelRef, operation: ImportOperation) -> bool {
        match self {
            Self::Rows(importer) => importer.authorize(actor, owner, operation).await,
            Self::Files(importer) => importer.authorize(actor, owner, operation).await,
        }
    }

    /// How undo tells an edited record apart.
    #[must_use]
    pub fn change_detection(&self) -> ChangeDetection {
        match self {
            Self::Rows(importer) => importer.change_detection(),
            Self::Files(importer) => importer.change_detection(),
        }
    }

    /// The attributes a record's checksum covers.
    #[must_use]
    pub fn checksum_attributes(&self, record: &Record) -> Vec<(String, serde_json::Value)> {
        match self {
            Self::Rows(importer) => importer.checksum_attributes(record),
            Self::Files(importer) => importer.checksum_attributes(record),
        }
    }

    /// Undoes one created record.
    ///
    /// # Errors
    ///
    /// What the importer's hook returns.
    pub async fn rollback(&self, record: &Record, context: &ImportContext) -> Result<RollbackOutcome, ImportsError> {
        match self {
            Self::Rows(importer) => importer.rollback(record, context).await,
            Self::Files(importer) => importer.rollback(record, context).await,
        }
    }

    /// The rows importer, when it is one.
    #[must_use]
    pub fn rows(&self) -> Option<&Arc<dyn Importer>> {
        match self {
            Self::Rows(importer) => Some(importer),
            Self::Files(_) => None,
        }
    }

    /// The file importer, when it is one.
    #[must_use]
    pub fn files(&self) -> Option<&Arc<dyn FileImporter>> {
        match self {
            Self::Files(importer) => Some(importer),
            Self::Rows(_) => None,
        }
    }

    /// The importer as the API shows it, in `locale` (the current one when `None`).
    #[must_use]
    pub fn describe(&self, locale: Option<&str>) -> ImporterDescriptor {
        let locale = locale.map_or_else(crate::definition::value::current_locale, ToOwned::to_owned);
        let label = self.label_in(Some(&locale));
        match self {
            Self::Files(importer) => ImporterDescriptor {
                key: importer.key(),
                label,
                kind: ImportKind::Files,
                fields: Vec::new(),
                modes: Vec::new(),
                default_mode: None,
                formats: Vec::new(),
                extensions: importer.accepts().extensions,
            },
            Self::Rows(importer) => ImporterDescriptor {
                key: importer.key(),
                label,
                kind: ImportKind::Rows,
                fields: importer
                    .fields()
                    .iter()
                    .map(|field| describe_field(field, &locale))
                    .collect(),
                modes: importer.modes(),
                default_mode: Some(importer.default_mode()),
                formats: importer.formats(),
                extensions: Vec::new(),
            },
        }
    }
}

fn describe_field(field: &Field, locale: &str) -> FieldDescriptor {
    let example = match field.example_value() {
        crate::definition::FieldValue::Bool(flag) => if flag { "1" } else { "" }.to_owned(),
        crate::definition::FieldValue::Date(_) | crate::definition::FieldValue::DateTime(_) => String::new(),
        other => other.as_text(),
    };
    FieldDescriptor {
        name: field.name.clone(),
        label: field.label_in(Some(locale)),
        field_type: field.field_type,
        required: field.required,
        options: field
            .options
            .iter()
            .map(|(value, _)| OptionDescriptor {
                value: value.clone(),
                label: field.option_label(value, Some(locale)),
            })
            .collect(),
        example,
        help: field.help_in(Some(locale)),
        aliases: field.aliases_for(locale),
        format: match field.field_type {
            FieldType::Date => Some("yyyy-mm-dd".to_owned()),
            FieldType::DateTime => Some("yyyy-mm-dd hh:mm".to_owned()),
            FieldType::Decimal => Some(format!("0.{}", "0".repeat(usize::from(field.scale)))),
            _ => None,
        },
        in_template: field.in_template,
    }
}

/// The registered importers. Each one is validated once, on first use.
#[derive(Default)]
pub struct Registry {
    pending: RwLock<Vec<Definition>>,
    loaded: RwLock<Option<Arc<BTreeMap<String, Definition>>>>,
}

impl fmt::Debug for Registry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pending = self.pending.read().map_or_default(|pending| pending.len());
        formatter
            .debug_struct("Registry")
            .field("importers", &pending)
            .finish_non_exhaustive()
    }
}

impl Registry {
    /// Registers `definition` (validated on the next lookup).
    pub fn register(&self, definition: Definition) {
        if let Ok(mut pending) = self.pending.write() {
            pending.push(definition);
        }
        self.flush();
    }

    /// Forgets the validated set (the next lookup validates again).
    pub fn flush(&self) {
        if let Ok(mut loaded) = self.loaded.write() {
            *loaded = None;
        }
    }

    /// Every importer.
    ///
    /// # Errors
    ///
    /// [`ImportsError::InvalidImporter`] when one breaks a rule.
    pub fn all(&self) -> Result<Vec<Definition>, ImportsError> {
        Ok(self.load()?.values().cloned().collect())
    }

    /// Whether `key` is registered.
    ///
    /// # Errors
    ///
    /// As [`all`](Self::all).
    pub fn has(&self, key: &str) -> Result<bool, ImportsError> {
        Ok(self.load()?.contains_key(key))
    }

    /// The importer `key`.
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`], or as [`all`](Self::all).
    pub fn find(&self, key: &str) -> Result<Definition, ImportsError> {
        self.load()?
            .get(key)
            .cloned()
            .ok_or_else(|| ImportsError::UnknownImporter { key: key.to_owned() })
    }

    /// The rows importer `key`.
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`] when there is none (or it imports files).
    pub fn rows(&self, key: &str) -> Result<Arc<dyn Importer>, ImportsError> {
        match self.find(key)? {
            Definition::Rows(importer) => Ok(importer),
            Definition::Files(_) => Err(ImportsError::UnknownImporter { key: key.to_owned() }),
        }
    }

    /// The file importer `key`.
    ///
    /// # Errors
    ///
    /// [`ImportsError::UnknownImporter`] when there is none (or it imports rows).
    pub fn files(&self, key: &str) -> Result<Arc<dyn FileImporter>, ImportsError> {
        match self.find(key)? {
            Definition::Files(importer) => Ok(importer),
            Definition::Rows(_) => Err(ImportsError::UnknownImporter { key: key.to_owned() }),
        }
    }

    /// The importers `actor` may view for `owner`.
    ///
    /// # Errors
    ///
    /// As [`all`](Self::all).
    pub async fn available(&self, actor: Option<&ModelRef>, owner: &ModelRef) -> Result<Vec<Definition>, ImportsError> {
        let mut available = Vec::new();
        for definition in self.all()? {
            if definition.authorize(actor, owner, ImportOperation::View).await {
                available.push(definition);
            }
        }
        Ok(available)
    }

    fn load(&self) -> Result<Arc<BTreeMap<String, Definition>>, ImportsError> {
        if let Ok(loaded) = self.loaded.read()
            && let Some(loaded) = loaded.as_ref()
        {
            return Ok(Arc::clone(loaded));
        }
        let pending = self.pending.read().map_or_default(|pending| pending.clone());
        let mut definitions = BTreeMap::new();
        for definition in pending {
            validate(&definition)?;
            let key = definition.key();
            if definitions.contains_key(&key) {
                return Err(ImportsError::invalid_importer(&key, "two importers share this key."));
            }
            definitions.insert(key, definition);
        }
        let definitions = Arc::new(definitions);
        if let Ok(mut loaded) = self.loaded.write() {
            *loaded = Some(Arc::clone(&definitions));
        }
        Ok(definitions)
    }
}

fn pattern(regex: &str) -> Regex {
    // The patterns are literals: they always compile.
    Regex::new(regex).unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| unreachable!()))
}

/// The PHP `DefinitionValidator`.
pub(crate) fn validate(definition: &Definition) -> Result<(), ImportsError> {
    let key = definition.key();
    if !pattern(r"^[a-z][a-z0-9_.-]{0,63}$").is_match(&key) {
        return Err(ImportsError::invalid_importer(
            if key.is_empty() { "?" } else { &key },
            "the key must match ^[a-z][a-z0-9_.-]{0,63}$.",
        ));
    }
    if definition.ownership().is_inherit() {
        return Err(ImportsError::invalid_importer(
            &key,
            "ownership() must declare a rule; inherit() is only for reference fields.",
        ));
    }
    match definition {
        Definition::Rows(importer) => rows(importer.as_ref()),
        Definition::Files(importer) => {
            importer.accepts();
            target_connection(&key, &importer.target())
        }
    }
}

fn target_connection(key: &str, target: &ImportTarget) -> Result<(), ImportsError> {
    let default = if laravel::context::Context::current().is_some() {
        Some(laravel::db::manager().default_connection_name())
    } else {
        None
    };
    if let Some(connection) = &target.connection
        && default.as_deref().is_some_and(|default| default != connection)
    {
        return Err(ImportsError::invalid_importer(
            key,
            format!(
                "target() {} must live on the import connection [{}]: its write and its ledger row commit in one transaction.",
                target.morph,
                default.as_deref().unwrap_or("default")
            ),
        ));
    }
    Ok(())
}

// One flow, step for step the PHP twin's; split up, it reads worse.
#[allow(clippy::too_many_lines)]
fn rows(importer: &dyn Importer) -> Result<(), ImportsError> {
    let key = importer.key();
    target_connection(&key, &importer.target())?;
    let fields = importer.fields();
    if fields.is_empty() {
        return Err(ImportsError::invalid_importer(
            &key,
            "fields() must declare at least one field.",
        ));
    }
    if i64::try_from(fields.len()).unwrap_or(i64::MAX) > MAX_COLUMNS_CEILING {
        return Err(ImportsError::invalid_importer(
            &key,
            "fields() declares more fields than a sheet has columns.",
        ));
    }
    let name_pattern = pattern(r"^[a-z][a-z0-9_]*$");
    let mut names: Vec<&Field> = Vec::new();
    for field in &fields {
        if !name_pattern.is_match(&field.name) {
            return Err(ImportsError::invalid_importer(
                &key,
                format!("field [{}] must be named ^[a-z][a-z0-9_]*$.", field.name),
            ));
        }
        if names.iter().any(|known| known.name == field.name) {
            return Err(ImportsError::invalid_importer(
                &key,
                format!("field [{}] is declared twice.", field.name),
            ));
        }
        names.push(field);
        if field.field_type == FieldType::Choice && field.options.is_empty() {
            return Err(ImportsError::invalid_importer(
                &key,
                format!("choice field [{}] needs options().", field.name),
            ));
        }
        if field.field_type == FieldType::Reference {
            reference(importer, field)?;
        }
        for rule in &field.rules {
            if let crate::definition::Rule::Unsupported(text) = rule {
                let presence = pattern(r"(?i)^(exists|unique)(:|$)");
                let why = if presence.is_match(text.trim()) {
                    format!(
                        "field [{}] uses a database presence rule (exists/unique): it bypasses the owner scope and can reveal another owner's data. Use Field::reference() or natural_key() instead.",
                        field.name
                    )
                } else {
                    format!(
                        "field [{}] uses the rule [{text}], which the importer cannot check.",
                        field.name
                    )
                };
                return Err(ImportsError::invalid_importer(&key, why));
            }
        }
    }
    let column_pattern = pattern(r"^[A-Za-z_][A-Za-z0-9_]{0,63}$");
    for field in &names {
        let Some(store_as) = &field.store_as else {
            continue;
        };
        if field.field_type != FieldType::Reference {
            return Err(ImportsError::invalid_importer(
                &key,
                format!("store_as() is for reference fields; [{}] is not one.", field.name),
            ));
        }
        if !column_pattern.is_match(store_as) {
            return Err(ImportsError::invalid_importer(
                &key,
                format!(
                    "reference field [{}] stores into [{store_as}], which is not a column name.",
                    field.name
                ),
            ));
        }
        if names.iter().any(|known| known.name == *store_as) {
            return Err(ImportsError::invalid_importer(
                &key,
                format!(
                    "reference field [{}] stores into [{store_as}], which is a field: attributes() would hold it twice.",
                    field.name
                ),
            ));
        }
    }
    let natural = importer.natural_key().map_or_default(|key| key.candidates);
    key_fields(&key, "natural key", &natural, &names)?;
    let file = importer.unique_in_file().map_or_default(|key| key.candidates);
    key_fields(&key, "unique_in_file() key", &file, &names)?;
    if let Some(label_field) = importer.label_field()
        && !names.iter().any(|field| field.name == label_field)
    {
        return Err(ImportsError::invalid_importer(
            &key,
            format!("label_field() [{label_field}] is not a field."),
        ));
    }
    let modes = importer.modes();
    if modes.contains(&DuplicateMode::Update) && !importer.supports_update() {
        return Err(ImportsError::invalid_importer(
            &key,
            "the Update mode needs an update() callback.",
        ));
    }
    if modes.is_empty() || !modes.contains(&importer.default_mode()) {
        return Err(ImportsError::invalid_importer(
            &key,
            "default_mode() must be one of modes().",
        ));
    }
    if importer.formats().is_empty() {
        return Err(ImportsError::invalid_importer(
            &key,
            "formats() must allow at least one format.",
        ));
    }
    Ok(())
}

fn reference(importer: &dyn Importer, field: &Field) -> Result<(), ImportsError> {
    let key = importer.key();
    let Some(target) = &field.target else {
        return Err(ImportsError::invalid_importer(
            &key,
            format!("reference field [{}] needs to() with a target table.", field.name),
        ));
    };
    if field.lookup.is_empty() {
        return Err(ImportsError::invalid_importer(
            &key,
            format!("reference field [{}] needs by() with at least one column.", field.name),
        ));
    }
    if !field.ownership.is_inherit() {
        return Ok(());
    }
    // Inherit = the importer's rule applied to the referenced table: it must make sense there.
    // The column check needs the target's declared columns (`ImportTarget::of::<M>()` has them).
    let rule = importer.ownership();
    if target.columns.is_empty() {
        return Ok(());
    }
    let has = |column: &str| target.columns.iter().any(|known| known == column);
    let ok = match rule.kind() {
        "column" | "belongsTo" => rule.owner_column().is_some_and(|column| has(&column)),
        "morph" => {
            let name = rule.name().unwrap_or_default();
            has(&format!("{name}_type")) && has(&format!("{name}_id"))
        }
        _ => true,
    };
    if ok {
        return Ok(());
    }
    Err(ImportsError::Unscoped {
        importer: key,
        model: target.morph.clone(),
        why: format!(
            "reference field [{}] inherits {}, which {} does not have; declare owned_by()",
            field.name,
            rule.describe(),
            target.morph
        ),
    })
}

fn key_fields(key: &str, kind: &str, candidates: &[Vec<String>], names: &[&Field]) -> Result<(), ImportsError> {
    for candidate in candidates {
        let mut parts: Vec<&str> = Vec::new();
        for name in candidate {
            let field = names.iter().find(|field| field.name == *name).or_else(|| {
                names
                    .iter()
                    .find(|field| field.store_as.as_deref() == Some(name.as_str()))
            });
            let Some(field) = field else {
                return Err(ImportsError::invalid_importer(
                    key,
                    format!("{kind} field [{name}] is not a field or a reference's store_as() column."),
                ));
            };
            if field.field_type == FieldType::Reference && field.store_as.is_none() {
                return Err(ImportsError::invalid_importer(
                    key,
                    format!(
                        "{kind} field [{name}] is a reference without store_as(): declare the column its key is stored in."
                    ),
                ));
            }
            if field.field_type == FieldType::Reference && parts.contains(&field.name.as_str()) {
                return Err(ImportsError::invalid_importer(
                    key,
                    format!(
                        "{kind} names reference [{}] twice in one candidate (by the field and by its store_as() column).",
                        field.name
                    ),
                ));
            }
            parts.push(&field.name);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use package_toolkit_for_rust_laravel::async_trait;

    use super::*;
    use crate::definition::{FileKey, NaturalKey, RecordWrite};
    use crate::enums::SourceFormat;
    use crate::rows::ImportRow;

    #[derive(Clone)]
    struct Probe {
        key: String,
        ownership: Ownership,
        fields: Vec<Field>,
        natural: Option<NaturalKey>,
        file_key: Option<FileKey>,
        label_field: Option<String>,
        modes: Vec<DuplicateMode>,
        default_mode: DuplicateMode,
        formats: Vec<SourceFormat>,
        updates: bool,
    }

    impl Default for Probe {
        fn default() -> Self {
            Self {
                key: "probe".to_owned(),
                ownership: Ownership::column("team_id"),
                fields: vec![Field::text("name")],
                natural: None,
                file_key: None,
                label_field: None,
                modes: vec![DuplicateMode::Skip],
                default_mode: DuplicateMode::Skip,
                formats: vec![SourceFormat::Csv],
                updates: false,
            }
        }
    }

    #[async_trait]
    impl Importer for Probe {
        fn key(&self) -> String {
            self.key.clone()
        }

        fn ownership(&self) -> Ownership {
            self.ownership.clone()
        }

        async fn authorize(&self, _: Option<&ModelRef>, _: &ModelRef, _: ImportOperation) -> bool {
            true
        }

        fn target(&self) -> ImportTarget {
            table("probes", "Probe", &["id", "team_id", "name", "owner_id"])
        }

        fn fields(&self) -> Vec<Field> {
            self.fields.clone()
        }

        async fn create(&self, _: &ImportRow, _: &ImportContext) -> Result<RecordWrite, ImportsError> {
            Ok(RecordWrite::created(1))
        }

        fn supports_update(&self) -> bool {
            self.updates
        }

        fn natural_key(&self) -> Option<NaturalKey> {
            self.natural.clone()
        }

        fn unique_in_file(&self) -> Option<FileKey> {
            self.file_key.clone()
        }

        fn label_field(&self) -> Option<String> {
            self.label_field.clone()
        }

        fn modes(&self) -> Vec<DuplicateMode> {
            self.modes.clone()
        }

        fn default_mode(&self) -> DuplicateMode {
            self.default_mode
        }

        fn formats(&self) -> Vec<SourceFormat> {
            self.formats.clone()
        }
    }

    fn table(name: &str, morph: &str, columns: &[&str]) -> ImportTarget {
        ImportTarget {
            columns: columns.iter().map(|column| (*column).to_owned()).collect(),
            ..ImportTarget::table(name, morph)
        }
    }

    fn refused(probe: Probe) -> String {
        match validate(&Definition::Rows(Arc::new(probe))) {
            Ok(()) => String::new(),
            Err(error) => match error {
                ImportsError::InvalidImporter { rule, .. } | ImportsError::Unscoped { why: rule, .. } => rule,
                other => other.to_string(),
            },
        }
    }

    fn vendor() -> Field {
        Field::reference("vendor").to(table("vendors", "Vendor", &["id", "team_id", "name"]))
    }

    #[test]
    fn a_sound_importer_passes() {
        assert_eq!(refused(Probe::default()), "");
        let probe = Probe {
            fields: vec![
                Field::text("name").rules("nullable|max:10"),
                vendor().by(["name"]).store_as("vendor_id"),
            ],
            natural: Some(NaturalKey::by(["vendor_id"])),
            file_key: Some(FileKey::by(["name"])),
            label_field: Some("name".to_owned()),
            modes: vec![DuplicateMode::Skip, DuplicateMode::Update],
            default_mode: DuplicateMode::Update,
            updates: true,
            ..Probe::default()
        };
        assert_eq!(refused(probe), "");
    }

    // One table of cases per mistake reads better than one test each.
    #[allow(clippy::too_many_lines)]
    #[test]
    fn every_definition_mistake_is_refused() {
        let cases: Vec<(Probe, &str)> = vec![
            (
                Probe {
                    key: "Bad Key".to_owned(),
                    ..Probe::default()
                },
                "the key must match",
            ),
            (
                Probe {
                    key: String::new(),
                    ..Probe::default()
                },
                "the key must match",
            ),
            (
                Probe {
                    ownership: Ownership::inherit(),
                    ..Probe::default()
                },
                "ownership() must declare a rule",
            ),
            (
                Probe {
                    fields: Vec::new(),
                    ..Probe::default()
                },
                "at least one field",
            ),
            (
                Probe {
                    fields: (0..=MAX_COLUMNS_CEILING)
                        .map(|index| Field::text(format!("f{index}")))
                        .collect(),
                    ..Probe::default()
                },
                "more fields than a sheet has columns",
            ),
            (
                Probe {
                    fields: vec![Field::text("Name")],
                    ..Probe::default()
                },
                "must be named",
            ),
            (
                Probe {
                    fields: vec![Field::text("a"), Field::text("a")],
                    ..Probe::default()
                },
                "declared twice",
            ),
            (
                Probe {
                    fields: vec![Field::choice("a")],
                    ..Probe::default()
                },
                "needs options()",
            ),
            (
                Probe {
                    fields: vec![Field::text("a").rules("exists:users,id")],
                    ..Probe::default()
                },
                "database presence rule",
            ),
            (
                Probe {
                    fields: vec![Field::text("a").rules("after:today")],
                    ..Probe::default()
                },
                "cannot check",
            ),
            (
                Probe {
                    fields: vec![Field::text("a").store_as("b")],
                    ..Probe::default()
                },
                "is for reference fields",
            ),
            (
                Probe {
                    fields: vec![vendor().by(["name"]).store_as("1x")],
                    ..Probe::default()
                },
                "not a column name",
            ),
            (
                Probe {
                    fields: vec![Field::text("vendor_id"), vendor().by(["name"]).store_as("vendor_id")],
                    ..Probe::default()
                },
                "which is a field",
            ),
            (
                Probe {
                    natural: Some(NaturalKey::by(["nope"])),
                    ..Probe::default()
                },
                "natural key field [nope] is not a field",
            ),
            (
                Probe {
                    fields: vec![vendor().by(["name"])],
                    natural: Some(NaturalKey::by(["vendor"])),
                    ..Probe::default()
                },
                "reference without store_as()",
            ),
            (
                Probe {
                    fields: vec![vendor().by(["name"]).store_as("vendor_id")],
                    file_key: Some(FileKey::by(["vendor", "vendor_id"])),
                    ..Probe::default()
                },
                "twice in one candidate",
            ),
            (
                Probe {
                    label_field: Some("nope".to_owned()),
                    ..Probe::default()
                },
                "label_field() [nope] is not a field",
            ),
            (
                Probe {
                    modes: vec![DuplicateMode::Update],
                    default_mode: DuplicateMode::Update,
                    ..Probe::default()
                },
                "needs an update() callback",
            ),
            (
                Probe {
                    default_mode: DuplicateMode::CreateNew,
                    ..Probe::default()
                },
                "default_mode() must be one of modes()",
            ),
            (
                Probe {
                    formats: Vec::new(),
                    ..Probe::default()
                },
                "at least one format",
            ),
            (
                Probe {
                    fields: vec![Field::reference("vendor").by(["name"])],
                    ..Probe::default()
                },
                "needs to() with a target table",
            ),
            (
                Probe {
                    fields: vec![vendor()],
                    ..Probe::default()
                },
                "needs by() with at least one column",
            ),
            (
                Probe {
                    ownership: Ownership::column("owner_id"),
                    fields: vec![vendor().by(["name"])],
                    ..Probe::default()
                },
                "inherits",
            ),
        ];
        for (probe, expected) in cases {
            let why = refused(probe);
            assert!(why.contains(expected), "expected [{expected}], got [{why}]");
        }
    }

    #[test]
    fn the_registry_refuses_a_shared_key() {
        let registry = Registry::default();
        registry.register(Definition::Rows(Arc::new(Probe::default())));
        assert!(registry.has("probe").unwrap_or(false));
        registry.register(Definition::Rows(Arc::new(Probe::default())));
        registry.flush();
        let error = registry.all().err().map_or_default(|error| error.to_string());
        assert!(error.contains("probe"), "{error}");
        assert!(registry.find("nope").is_err());
    }
}
