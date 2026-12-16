//! The other ownership rules: a morph owner, a global table and a custom condition, through a
//! full import and its undo; and a workbook session that switches sheets.

#![allow(missing_docs)]

mod common;

use common::{Team, User, r, team};
use imports_for_rust_laravel::data::RowFilter;
use imports_for_rust_laravel::{
    CellValue, CsvOptions, Field, HostKey, ImportContext, ImportKey, ImportOperation, ImportRow, ImportTarget,
    Importer, ImportsError, ImportsServiceProvider, NaturalKey, Ownership, RecordKey, RecordWrite, SpreadsheetFactory,
    imports,
};
use laravel::db::col;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};

#[model(table = "notes", morph = "Note")]
pub struct Note {
    pub id: RecordKey,
    pub owner_type: String,
    pub owner_id: HostKey,
    pub title: String,
    pub country_id: Option<RecordKey>,
    pub author_id: Option<HostKey>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[model(table = "countries", morph = "Country")]
pub struct Country {
    pub id: RecordKey,
    pub code: String,
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

fn same_team(owner: &ModelRef) -> laravel::db::Condition {
    // A key of another type names no team (the unmatched key matches no row).
    col("team_id").eq(HostKey::from_ref(&owner.id).unwrap_or_else(ImportKey::unmatched))
}

/// Notes hang off any model (`owner_type` + `owner_id`); the country list is global and the
/// author must be on the owner team.
struct NotesImporter;

#[async_trait]
impl Importer for NotesImporter {
    fn key(&self) -> String {
        "notes".to_owned()
    }
    fn ownership(&self) -> Ownership {
        Ownership::morph("owner")
    }
    async fn authorize(&self, actor: Option<&ModelRef>, _: &ModelRef, _: ImportOperation) -> bool {
        actor.is_some()
    }
    fn target(&self) -> ImportTarget {
        ImportTarget::of::<Note>()
    }
    fn natural_key(&self) -> Option<NaturalKey> {
        Some(NaturalKey::by(["title"]))
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::text("title").required(),
            Field::reference("country")
                .to(ImportTarget::of::<Country>())
                .by(["code", "name"])
                .owned_by(Ownership::global()),
            Field::reference("author")
                .to(ImportTarget::of::<User>())
                .by(["email"])
                .owned_by(Ownership::using(same_team)),
        ]
    }
    async fn create(&self, row: &ImportRow, context: &ImportContext) -> Result<RecordWrite, ImportsError> {
        let owner = context.owner_attributes();
        let value = |key: &str| {
            owner
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        };
        let note = create!(Note {
            owner_type: value("owner_type")
                .and_then(|kind| kind.as_str().map(ToOwned::to_owned))
                .unwrap_or_default(),
            owner_id: value("owner_id")
                .and_then(|id| match id {
                    serde_json::Value::Number(number) => number.as_i64().map(RefKey::Int),
                    serde_json::Value::String(text) => Some(RefKey::String(text)),
                    _ => None,
                })
                .and_then(|id| HostKey::from_ref(&id))
                .unwrap_or_else(ImportKey::unmatched),
            title: row.text("title").unwrap_or_default(),
            country_id: row.reference_key::<RecordKey>("country"),
            author_id: row.reference_key::<HostKey>("author"),
        })
        .await?;
        Ok(RecordWrite::created(note.id))
    }
}

/// Countries are one global list.
struct CountriesImporter;

#[async_trait]
impl Importer for CountriesImporter {
    fn key(&self) -> String {
        "countries".to_owned()
    }
    fn ownership(&self) -> Ownership {
        Ownership::global()
    }
    async fn authorize(&self, actor: Option<&ModelRef>, _: &ModelRef, _: ImportOperation) -> bool {
        actor.is_some()
    }
    fn target(&self) -> ImportTarget {
        ImportTarget::of::<Country>()
    }
    fn natural_key(&self) -> Option<NaturalKey> {
        Some(NaturalKey::by(["code"]))
    }
    fn fields(&self) -> Vec<Field> {
        vec![Field::text("code").required().max(2.0), Field::text("name").required()]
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
    common::configure_with(
        ImportsServiceProvider::default()
            .importer(NotesImporter)
            .importer(CountriesImporter)
            .importer(common::AssetsImporter),
    )
    .create()
}

fn csv(header: &[&str], rows: &[&[&str]]) -> imports_for_rust_laravel::data::UploadedFile {
    let rows: Vec<Vec<CellValue>> = rows
        .iter()
        .map(|row| row.iter().map(|cell| CellValue::from(*cell)).collect())
        .collect();
    SpreadsheetFactory::csv(header, &rows, &CsvOptions::default()).expect("a csv")
}

async fn other_team_user(name: &str) -> laravel::Result<(Team, User)> {
    let other = create!(Team { name: name.to_owned() }).await?;
    let user = create!(User {
        team_id: Some(other.id),
        name: name.to_owned(),
        email: format!("{}@other.test", name.to_lowercase()),
        is_admin: true,
    })
    .await?;
    Ok((other, user))
}

#[laravel::test(app = create)]
async fn a_global_list_and_a_morph_owner_import_and_undo(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let (_, stranger) = other_team_user("Globex").await?;

    let countries = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut batch = countries
        .upload(
            "countries",
            csv(&["Code", "Name"], &[&["SK", "Slovakia"], &["AT", "Austria"]]).source(),
        )
        .await?
        .preview(None)
        .await?
        .commit()
        .await?;
    assert_eq!(batch.summary().await?.created, 2);

    let file = csv(
        &["Title", "Country", "Author"],
        &[
            &["Hello", "SK", "admin@acme.test"],
            &["Servus", "Austria", ""],
            &["Foreign", "SK", "globex@other.test"],
            &["Nowhere", "XX", ""],
        ],
    );
    let notes = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = notes.upload("notes", file.source()).await?.preview(None).await?;
    let counts = session.counts().await?;
    assert_eq!((counts.valid, counts.invalid), (2, 2), "{counts:?}");
    let invalid = session.rows(Some(RowFilter::invalid())).await?.get().await?;
    let fields: Vec<Option<String>> = invalid.iter().map(|row| row.errors[0].field.clone()).collect();
    assert_eq!(fields, [Some("author".to_owned()), Some("country".to_owned())]);
    let _ = stranger;

    let notes_batch = session.commit().await?;
    let stored = Note::query().get().await?;
    assert_eq!(stored.len(), 2);
    assert!(
        stored
            .iter()
            .all(|note| note.owner_type == "Team" && note.owner_id == team.id)
    );
    assert_eq!(stored[0].author_id, Some(admin.id));

    // Another team sees its own notes only: the morph pair scopes every match.
    let (globex, globex_admin) = other_team_user("Initech").await?;
    let mut again = imports()
        .await?
        .for_owner(r(&globex))
        .by(Some(r(&globex_admin)))
        .upload("notes", csv(&["Title", "Country"], &[&["Hello", "SK"]]).source())
        .await?
        .preview(None)
        .await?;
    assert_eq!(again.counts().await?.duplicates, 0);

    let mut undone = notes_batch.rollback().await?;
    assert!(undone.is_rolled_back().await?);
    assert_eq!(Note::query().count().await?, 0);
    let mut batch = batch.rollback().await?;
    assert!(batch.is_rolled_back().await?);
    assert_eq!(Country::query().count().await?, 0);
    Ok(())
}

#[laravel::test(app = create)]
async fn a_workbook_session_switches_sheets(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let path = std::env::temp_dir().join(format!("imports-sheets-{}.xlsx", std::process::id()));
    let mut writer = imports().await?.xlsx(&path, false, false)?;
    writer.add_sheet(
        "Readme",
        vec![vec![CellValue::from("Fill in the Assets sheet")]],
        &imports_for_rust_laravel::SheetLayout::default(),
    )?;
    writer.add_sheet(
        "Assets",
        vec![
            vec![CellValue::from("Asset tag"), CellValue::from("Name")],
            vec![CellValue::from("AST-1"), CellValue::from("Laptop")],
        ],
        &imports_for_rust_laravel::SheetLayout::default(),
    )?;
    writer.close()?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner
        .upload(
            "assets",
            imports_for_rust_laravel::data::ImportSource::path(path.to_string_lossy(), Some("assets.xlsx")),
        )
        .await?;
    let sheets: Vec<String> = session.sheets().await?.into_iter().map(|sheet| sheet.name).collect();
    assert_eq!(sheets, ["Readme", "Assets"]);
    let session = session.use_sheet("Assets").await?;
    assert_eq!(session.headers().await?, ["Asset tag", "Name"]);
    let error = session.use_sheet("Nope").await.expect_err("an unknown sheet");
    assert!(matches!(error, ImportsError::SheetNotFound { .. }), "{error:?}");
    let _ = std::fs::remove_file(path);
    Ok(())
}
