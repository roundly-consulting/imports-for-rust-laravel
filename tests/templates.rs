//! Templates: long dropdowns move to a hidden `Lists` sheet; a template downloads, stores and
//! copies out; and an importer's target may rename its key, timestamps and soft-delete columns.

#![allow(missing_docs)]

mod common;

use common::team;
use imports_for_rust_laravel::{
    Field, ImportContext, ImportOperation, ImportRow, ImportTarget, Importer, ImportsError, ImportsServiceProvider,
    Label, Ownership, RecordWrite, SpreadsheetFile, TemplateFormat, imports,
};
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

#[model(table = "countries", morph = "Country")]
pub struct Country {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

/// A choice with far more options than an inline dropdown holds, and one with commas.
struct CountriesImporter;

#[async_trait]
impl Importer for CountriesImporter {
    fn key(&self) -> String {
        "countries".to_owned()
    }
    fn ownership(&self) -> Ownership {
        Ownership::global()
    }
    async fn authorize(&self, _: Option<&ModelRef>, _: &ModelRef, _: ImportOperation) -> bool {
        true
    }
    fn target(&self) -> ImportTarget {
        ImportTarget::of::<Country>()
            .key("id")
            .timestamps(Some("created_at"), Some("updated_at"))
            .soft_deletes("deleted_at")
            .without_soft_deletes()
    }
    fn fields(&self) -> Vec<Field> {
        let codes: Vec<(String, Label)> = (0..120)
            .map(|index| (format!("C{index:03}"), Label::Text(format!("Country {index}"))))
            .collect();
        vec![
            Field::choice("code").required().options(codes),
            Field::choice("name").options([
                ("a,b", Label::Text("A, B".to_owned())),
                ("c", Label::Text("C".to_owned())),
            ]),
        ]
    }
    async fn create(&self, row: &ImportRow, _: &ImportContext) -> Result<RecordWrite, ImportsError> {
        let country = create!(Country {
            code: row.text("code").unwrap_or_default(),
            name: row.text("name").unwrap_or_default(),
        })
        .await?;
        Ok(RecordWrite::created(country.id))
    }
}

fn create() -> Application {
    common::configure_with(ImportsServiceProvider::default().importer(CountriesImporter)).create()
}

#[laravel::test(app = create)]
async fn long_dropdowns_move_to_a_hidden_lists_sheet(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let _ = team("Acme").await?;
    let template = imports()
        .await?
        .template("countries", Some(TemplateFormat::Xlsx), None)
        .await?;
    let path = template.to_temporary_file(None)?;
    // PHP's `Template::toTemporaryFile` names the copy after `Str::ulid()` (upper case).
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    assert!(
        stem.len() == 26 && stem.bytes().all(|byte| !byte.is_ascii_lowercase()),
        "{}",
        path.display()
    );
    let file = SpreadsheetFile::open(&path, imports_for_rust_laravel::ReadOptions::from_config()?)?;
    let sheets: Vec<(String, bool)> = file
        .sheets()
        .into_iter()
        .map(|sheet| (sheet.name, sheet.visible))
        .collect();
    assert_eq!(sheets.len(), 2, "{sheets:?}");
    assert_eq!(sheets[1], ("Lists".to_owned(), false));
    let _ = std::fs::remove_file(&path);

    let csv = imports()
        .await?
        .template("countries", Some(TemplateFormat::Csv), Some("sk"))
        .await?;
    assert_ne!(csv.contents()?.len(), 0);
    let stored = imports()
        .await?
        .importer("countries")
        .await?
        .template(Some(TemplateFormat::Csv), None)
        .await?
        .store("local", "templates/countries.csv")
        .await?;
    assert_eq!(stored, "templates/countries.csv");
    let response = csv.download(Some("vzor.csv"))?;
    let disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(disposition.contains("vzor.csv"), "{disposition}");
    assert_eq!(
        response
            .headers()
            .get("x-content-type-options")
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    Ok(())
}
