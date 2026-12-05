//! The definition building blocks on their own: values, labels, ownership rules, keys, limits,
//! file rules, change detection and the field builder.

use jiff::civil::date;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::{Value, json};

use super::importer::headline;
use super::*;
use crate::enums::{DuplicateMode, FieldType};
use crate::rows::ImportRow;

#[test]
fn values_read_as_php_writes_them() {
    let midnight = jiff::tz::TimeZone::UTC
        .to_timestamp(date(2026, 1, 15).at(0, 0, 0, 0))
        .unwrap_or_default();
    let morning = midnight + jiff::SignedDuration::from_hours(10);
    let cases: Vec<(FieldValue, &str, Value)> = vec![
        (FieldValue::from("a"), "a", json!("a")),
        (FieldValue::from("b".to_owned()), "b", json!("b")),
        (FieldValue::from(&"c".to_owned()), "c", json!("c")),
        (FieldValue::from(7_i64), "7", json!(7)),
        (FieldValue::from(8_i32), "8", json!(8)),
        (FieldValue::from(9_u32), "9", json!(9)),
        (FieldValue::from(1.5), "1.5", json!(1.5)),
        (FieldValue::Decimal("2.50".to_owned()), "2.50", json!("2.50")),
        (FieldValue::from(true), "1", json!(true)),
        (FieldValue::from(false), "0", json!(false)),
        (FieldValue::from(date(2026, 1, 15)), "2026-01-15", json!("2026-01-15")),
        (FieldValue::from(midnight), "2026-01-15", json!("2026-01-15 00:00:00")),
        (
            FieldValue::from(morning),
            "2026-01-15 10:00:00",
            json!("2026-01-15 10:00:00"),
        ),
        (FieldValue::Float(f64::NAN), "NAN", Value::Null),
    ];
    for (value, text, json) in cases {
        assert_eq!(value.as_text(), text, "{value:?}");
        assert_eq!(value.to_json(), json, "{value:?}");
    }
}

#[test]
fn labels_pick_the_locale_then_the_fallback() {
    let label = Label::from([("en", "Name"), ("sk", "Názov")]);
    assert_eq!(label.text_in(Some("sk")).as_deref(), Some("Názov"));
    assert_eq!(label.text_in(Some("de")).as_deref(), Some("Name"));
    assert_eq!(
        Label::from(vec![("de".to_owned(), "Name".to_owned())])
            .text_in(Some("fr"))
            .as_deref(),
        Some("Name")
    );
    assert_eq!(Label::Locales(Vec::new()).text_in(Some("en")), None);
    assert_eq!(Label::from("").text_in(Some("en")), None);
    assert_eq!(
        Label::from("Plain text".to_owned()).text_in(Some("en")).as_deref(),
        Some("Plain text")
    );
    assert_eq!(headline("team_members.list-v2"), "Team Members List V2");
}

#[test]
fn ownership_rules_describe_themselves() {
    let owner = ModelRef::new("Team", 4);
    let column = Ownership::column("team_id");
    assert_eq!((column.kind(), column.name()), ("column", Some("team_id")));
    assert_eq!(column.attributes(&owner), vec![("team_id".to_owned(), json!(4))]);
    assert!(column.describe().contains("team_id"));

    let belongs = Ownership::belongs_to("team");
    assert_eq!(
        (belongs.kind(), belongs.owner_column().as_deref()),
        ("belongsTo", Some("team_id"))
    );
    // PHP writes no attributes for a relation rule: the importer sets the relation itself.
    assert_eq!(
        belongs.attributes(&owner),
        [] as [(std::string::String, serde_json::Value); 0]
    );

    let morph = Ownership::morph("owner");
    assert_eq!(morph.kind(), "morph");
    assert_eq!(
        morph.attributes(&ModelRef::new("Team", RefKey::String("01J".to_owned()))),
        vec![
            ("owner_type".to_owned(), json!("Team")),
            ("owner_id".to_owned(), json!("01J"))
        ]
    );

    let using = Ownership::using(|owner| laravel::db::col("team_id").eq(owner.id.to_string()));
    assert_eq!(using.kind(), "using");
    assert!(using.condition().is_some() && using.attributes(&owner).is_empty());
    assert!(format!("{using:?}").contains("using"));

    let global = Ownership::global();
    assert!(global.is_global() && !global.is_inherit() && global.name().is_none());
    assert!(Ownership::inherit().is_inherit());
    assert_eq!(Ownership::column("a"), Ownership::column("a"));
    assert_ne!(Ownership::column("a"), Ownership::global());
    for rule in [global, Ownership::inherit(), morph, belongs] {
        assert_ne!(rule.describe(), "");
    }
}

#[test]
fn keys_list_their_fields_once() {
    let natural = NaturalKey::by(["email"]).then(["first", "email"]).case_insensitive();
    assert_eq!(natural.fields(), ["email", "first"]);
    assert!(natural.case_insensitive);
    let file = FileKey::by(["a"]).then(["b", "a"]).case_insensitive();
    assert_eq!(file.fields(), ["a", "b"]);
    assert!(file.case_insensitive);
}

#[test]
fn limits_stay_inside_the_ceilings() {
    let limits = Limits::new(10, 10, 10, 10)
        .with_file_size(0)
        .with_rows(0)
        .with_columns(u64::MAX)
        .with_cell_length(u64::MAX);
    assert_eq!((limits.file_size_kb, limits.rows), (1, 1));
    assert!(limits.columns > 10 && limits.cell_length > 10);
    assert_eq!(limits.file_size_bytes(), 1024);
}

#[test]
fn file_rules_and_duplicate_checks() {
    let rules = FileRules::extensions([".PDF", "txt"]).max_size(2);
    assert!(rules.allows("pdf") && rules.allows("TXT") && !rules.allows("exe"));
    assert_eq!(rules.max_bytes(), 2048);
    assert!(FileRules::any().allows("anything"));
    assert_eq!(format!("{:?}", FileDuplicates::Ledger), "ledger");
    assert_eq!(FileDuplicates::None.strategy(), "none");
    assert_eq!(
        FileDuplicates::Using(std::sync::Arc::new(|_, _| Box::pin(async { Ok(None) }))).strategy(),
        "using"
    );
}

#[test]
fn change_detection_and_diffs() {
    assert!(ChangeDetection::checksum().uses_checksum());
    assert_eq!(ChangeDetection::checksum_of(["a"]).strategy(), "checksum");
    assert!(!ChangeDetection::UpdatedAt.uses_checksum());
    assert_eq!(ChangeDetection::UpdatedAt.strategy(), "updated_at");
    assert_eq!(
        FieldChange::comparable(Some(&FieldValue::Bool(true))).as_deref(),
        Some("1")
    );
    assert_eq!(FieldChange::comparable_json(Some(&json!(false))).as_deref(), Some("0"));
    assert_eq!(
        FieldChange::comparable_json(Some(&json!("2026-01-15 00:00:00"))).as_deref(),
        Some("2026-01-15")
    );
    assert_eq!(FieldChange::comparable_json(Some(&json!(3))).as_deref(), Some("3"));
    assert_eq!(FieldChange::comparable_json(Some(&json!([1]))).as_deref(), Some("[1]"));
    assert_eq!(FieldChange::comparable_json(Some(&Value::Null)), None);
    assert_eq!(FieldChange::comparable_json(None), None);
    assert!(!RecordWrite::linked(5).created);
}

#[test]
fn a_whole_decimal_read_as_an_integer_is_no_change() {
    // PostgreSQL and MySQL decode a whole NUMERIC (5.00) as the integer 5.
    let fields = vec![Field::decimal("price", 2), Field::text("name")];
    let record = Record {
        morph: "Asset".to_owned(),
        key_column: "id".to_owned(),
        columns: vec![
            ("id".to_owned(), json!(1)),
            ("price".to_owned(), json!(5)),
            ("name".to_owned(), json!("A")),
        ],
    };
    let same = ImportRow::new(
        2,
        vec![
            ("price".to_owned(), Some(FieldValue::Decimal("5.00".to_owned()))),
            ("name".to_owned(), Some(FieldValue::from("A"))),
        ],
    );
    assert_eq!(super::importer::default_diff(&fields, &record, &same), []);
    let changed = ImportRow::new(
        2,
        vec![("price".to_owned(), Some(FieldValue::Decimal("5.50".to_owned())))],
    );
    let diff = super::importer::default_diff(&fields, &record, &changed);
    assert_eq!(diff.len(), 1);
    assert_eq!(diff[0].from.as_deref(), Some("5.00"));
    assert_eq!(diff[0].to.as_deref(), Some("5.50"));
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, enums_for_rust_laravel::Helpers)]
#[serde(rename_all = "snake_case")]
enum Condition {
    BrandNew,
    Used,
}

#[test]
fn choice_options_come_from_an_enum() {
    let field = Field::choice("condition").options_of::<Condition>();
    assert_eq!(field.option_values(), vec!["brand_new".to_owned(), "used".to_owned()]);
    assert_eq!(field.option_label("used", Some("en")), "Used");
    assert_eq!(field.option_label("brand_new", Some("en")), "Brand New");
}

#[test]
fn the_field_builder_keeps_every_setting() {
    let field = Field::text("name")
        .label("Name")
        .help([("en", "Help"), ("sk", "Pomoc")])
        .required()
        .default("x")
        .example("Jane")
        .aliases(["full name"])
        .aliases_in("sk", ["meno"])
        .rules("min:1|max:5")
        .min(1.0)
        .max(5.0);
    assert_eq!(field.name, "name");
    assert_eq!(field.field_type(), FieldType::Text);
    assert!(field.is_required() && field.has_default() && field.in_template());
    assert_eq!(field.default_value().map(FieldValue::as_text).as_deref(), Some("x"));
    assert_eq!(field.label_in(Some("en")), "Name");
    assert_eq!(field.help_in(Some("sk")).as_deref(), Some("Pomoc"));
    assert_eq!(field.aliases_for("sk"), ["full name", "meno"]);
    assert_eq!(field.example_value().as_text(), "Jane");
    assert!(format!("{field:?}").contains("name"));

    let optional = Field::integer("age").nullable().default_null().exclude_from_template();
    assert!(!optional.is_required() && !optional.in_template());
    assert_eq!(Field::decimal("price", 3).scale(), 3);

    // `values()` replaces the options, as in PHP.
    assert_eq!(
        Field::choice("s").options([("a", "A")]).values(["c"]).option_values(),
        ["c"]
    );
    let choice = Field::choice("status").options([("a", "A"), ("b", "B")]);
    assert_eq!(choice.option_values(), ["a", "b"]);
    assert_eq!(choice.option_label("a", Some("en")), "A");

    let flag = Field::boolean("ok").true_values(["ja"]).false_values(["nein"]);
    assert_eq!(flag.field_type(), FieldType::Boolean);
    let when = Field::datetime("at").formats(["d/m/Y H:i"]);
    assert_eq!(when.field_type(), FieldType::DateTime);
    assert_eq!(Field::email("e").field_type(), FieldType::Email);
    assert_eq!(Field::date("d").field_type(), FieldType::Date);

    let reference = Field::reference("vendor")
        .to(ImportTarget::table("vendors", "Vendor"))
        .by(["name"])
        .owned_by(Ownership::global())
        .store_as("vendor_id")
        .case_insensitive();
    assert_eq!(reference.stored_as(), Some("vendor_id"));
    assert_eq!(reference.field_type(), FieldType::Reference);
    let normalized = Field::text("t").normalize_using(|cell, _| cell);
    assert!(format!("{normalized:?}").contains('t'));
    let ruled = Field::text("r").rule(Rule::custom(|_| Ok(())));
    assert_eq!(ruled.name, "r");
}

#[test]
fn records_read_their_columns() {
    let record = Record {
        morph: "Asset".to_owned(),
        key_column: "id".to_owned(),
        columns: vec![("id".to_owned(), json!(3)), ("name".to_owned(), json!("A"))],
    };
    assert_eq!(record.id(), Some(3));
    assert_eq!(record.key(), RefKey::Int(3));
    assert!(record.has("name") && !record.has("nope"));
    assert_eq!(record.text("name").as_deref(), Some("A"));
    assert_eq!(record.reference(), ModelRef::new("Asset", 3));
    let keyed = Record {
        columns: vec![("id".to_owned(), json!("01J"))],
        ..record
    };
    assert_eq!(keyed.key(), RefKey::String("01J".to_owned()));
    assert_eq!(keyed.id(), None);
}

#[test]
fn rows_read_their_values() {
    let row = ImportRow::new(
        2,
        vec![
            ("name".to_owned(), Some(FieldValue::from("Jane"))),
            ("age".to_owned(), Some(FieldValue::from(30_i64))),
            ("price".to_owned(), Some(FieldValue::Decimal("1.50".to_owned()))),
            ("ok".to_owned(), Some(FieldValue::from(true))),
            ("born".to_owned(), Some(FieldValue::from(date(1990, 1, 15)))),
            ("blank".to_owned(), None),
        ],
    );
    assert_eq!(row.number(), 2);
    assert_eq!(row.text("name").as_deref(), Some("Jane"));
    assert_eq!(row.int("age"), Some(30));
    assert_eq!(row.int("name"), None);
    assert_eq!(row.decimal("price").as_deref(), Some("1.50"));
    assert_eq!(row.bool("ok"), Some(true));
    assert_eq!(row.date("born"), Some(date(1990, 1, 15)));
    assert!(row.datetime("born").is_some());
    assert_eq!(row.datetime("name"), None);
    assert!(row.has("blank") && !row.filled_in("blank"));
    assert_eq!(row.all().len(), 6);
    assert_eq!(row.filled().len(), 5);
    assert_eq!(row.only(&["name", "age"]).len(), 2);
    assert_eq!(row.except(&["name"]).len(), 5);
    assert_eq!(row.raw("age"), Some("30"));
    assert!(row.cell("age").is_none() && row.reference("vendor").is_none() && row.reference_id("vendor").is_none());
    assert_ne!(row.attributes(), [] as [(std::string::String, serde_json::Value); 0]);
    // A blank cell is no change.
    assert_eq!(row.changes().len(), row.attributes().len() - 1);
    assert_eq!(DuplicateMode::Update.as_str(), "update");
}
