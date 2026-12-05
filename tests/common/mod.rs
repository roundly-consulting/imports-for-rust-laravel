//! The workbench: teams own assets, vendors and documents; users act. `AssetsImporter` is the
//! README's importer plus a vendor and an assignee reference; `DocumentsImporter` is a file batch.
//! Behaviour switches ride on the data (a row named `boom` fails, `crash` breaks), so tests can run
//! in parallel.

#![allow(dead_code, missing_docs, clippy::missing_panics_doc, clippy::missing_errors_doc)]

use imports_for_rust_laravel::{
    Field, FileImporter, FileRules, ImportContext, ImportFile, ImportOperation, ImportRow, ImportTarget, Importer,
    ImportsError, ImportsServiceProvider, Label, NaturalKey, Ownership, Record, RecordWrite,
};
use laravel::auth::Authenticatable;
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use options_for_rust_laravel::OptionsServiceProvider;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

laravel::db::migrations!(pub fn workbench_migrations = "tests/migrations");

pub const DIR: &str = env!("CARGO_MANIFEST_DIR");

#[model(table = "teams", morph = "Team")]
pub struct Team {
    pub id: i64,
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[model(table = "users", morph = "User")]
pub struct User {
    pub id: i64,
    pub team_id: Option<i64>,
    pub name: String,
    pub email: String,
    pub is_admin: bool,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl Authenticatable for User {
    type Id = i64;

    fn auth_id(&self) -> i64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

#[model(table = "vendors", morph = "Vendor")]
pub struct Vendor {
    pub id: i64,
    pub team_id: i64,
    pub name: String,
    pub vat_id: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[model(table = "assets", morph = "Asset")]
pub struct Asset {
    pub id: i64,
    pub team_id: i64,
    pub asset_tag: Option<String>,
    pub serial_number: Option<String>,
    pub name: String,
    pub status: String,
    pub purchased_on: Option<String>,
    pub price: Option<String>,
    pub insured: bool,
    pub vendor_id: Option<i64>,
    pub assignee_id: Option<i64>,
    pub notes: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

#[model(table = "documents", morph = "Document")]
pub struct Document {
    pub id: i64,
    pub team_id: i64,
    pub name: String,
    pub path: String,
    pub size: i64,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

fn label(en: &str, sk: &str) -> Label {
    Label::from(vec![("en".to_owned(), en.to_owned()), ("sk".to_owned(), sk.to_owned())])
}

/// Admins of the owner team may do everything; system code (no actor) too.
async fn allowed(actor: Option<&ModelRef>, owner: &ModelRef) -> bool {
    let Some(actor) = actor else {
        return true;
    };
    let id = actor.id.to_string().parse::<i64>().unwrap_or(0);
    let owner_id = owner.id.to_string().parse::<i64>().unwrap_or(-1);
    matches!(
        User::query().find(id).await,
        Ok(Some(user)) if user.is_admin && user.team_id == Some(owner_id)
    )
}

/// The README's importer, plus a vendor and an assignee.
#[derive(Debug, Clone, Copy, Default)]
pub struct AssetsImporter;

#[async_trait]
impl Importer for AssetsImporter {
    fn key(&self) -> String {
        "assets".to_owned()
    }

    fn label(&self) -> Label {
        label("Assets", "Majetok")
    }

    fn ownership(&self) -> Ownership {
        Ownership::column("team_id")
    }

    async fn authorize(&self, actor: Option<&ModelRef>, owner: &ModelRef, _operation: ImportOperation) -> bool {
        allowed(actor, owner).await
    }

    fn target(&self) -> ImportTarget {
        ImportTarget::of::<Asset>()
    }

    fn natural_key(&self) -> Option<NaturalKey> {
        Some(NaturalKey::by(["asset_tag"]).then(["serial_number"]))
    }

    fn fields(&self) -> Vec<Field> {
        vec![
            Field::text("asset_tag")
                .label(label("Asset tag", "Inventárne číslo"))
                .aliases(["tag", "inventory no"])
                .example("AST-0042"),
            Field::text("serial_number")
                .label(label("Serial number", "Sériové číslo"))
                .example("SN-99812"),
            Field::text("name")
                .label(label("Name", "Názov"))
                .required()
                .max(120.0)
                .example("ThinkPad T14"),
            Field::choice("status")
                .label(label("Status", "Stav"))
                .options([
                    ("active", label("Active", "Aktívny")),
                    ("retired", label("Retired", "Vyradený")),
                    ("repair", label("In repair", "V oprave")),
                ])
                .default("active"),
            Field::date("purchased_on")
                .label(label("Purchased on", "Dátum nákupu"))
                .example("2026-01-15"),
            Field::decimal("price", 2)
                .label(label("Price", "Cena"))
                .example("1299.00"),
            Field::boolean("insured").label(label("Insured", "Poistený")),
            Field::reference("vendor")
                .label(label("Vendor", "Dodávateľ"))
                .to(ImportTarget::of::<Vendor>())
                .by(["vat_id", "name"]),
            Field::reference("assignee")
                .label(label("Assignee", "Používateľ"))
                .to(ImportTarget::of::<User>())
                .by(["email"])
                .case_insensitive()
                .owned_by(Ownership::column("team_id")),
        ]
    }

    async fn create(&self, row: &ImportRow, context: &ImportContext) -> Result<RecordWrite, ImportsError> {
        let name = row.text("name").unwrap_or_default();
        match name.as_str() {
            "boom" => return Err(ImportsError::Row("The row exploded.".to_owned())),
            "crash" => return Err(ImportsError::Framework(laravel::Error::msg("The disk is gone."))),
            _ => {}
        }
        let asset = create!(Asset {
            team_id: context.owner_id()?,
            asset_tag: row.text("asset_tag"),
            serial_number: row.text("serial_number"),
            name: name,
            status: row.text("status").unwrap_or_else(|| "active".to_owned()),
            purchased_on: row.date("purchased_on").map(|date| date.to_string()),
            price: row.decimal("price"),
            insured: row.bool("insured").unwrap_or(false),
            vendor_id: row.reference_id("vendor"),
            assignee_id: row.reference_id("assignee"),
        })
        .await?;
        Ok(RecordWrite::created(asset.id))
    }

    fn supports_update(&self) -> bool {
        true
    }

    async fn update(
        &self,
        record: &Record,
        row: &ImportRow,
        _context: &ImportContext,
    ) -> Result<RecordWrite, ImportsError> {
        let id = record.id().unwrap_or_default();
        update!(Asset::query().filter(Asset::id.eq(id)) {
            name: row.text("name").unwrap_or_default(),
            status: row.text("status").unwrap_or_else(|| "active".to_owned()),
            price: row.decimal("price"),
        })
        .await?;
        Ok(RecordWrite::linked(id))
    }
}

/// A file batch: each uploaded PDF, DOCX or text file becomes a document.
#[derive(Debug, Clone, Copy, Default)]
pub struct DocumentsImporter;

#[async_trait]
impl FileImporter for DocumentsImporter {
    fn key(&self) -> String {
        "documents".to_owned()
    }

    fn label(&self) -> Label {
        Label::from("Documents")
    }

    fn ownership(&self) -> Ownership {
        Ownership::column("team_id")
    }

    async fn authorize(&self, actor: Option<&ModelRef>, owner: &ModelRef, _operation: ImportOperation) -> bool {
        allowed(actor, owner).await
    }

    fn target(&self) -> ImportTarget {
        ImportTarget::of::<Document>()
    }

    fn accepts(&self) -> FileRules {
        FileRules::extensions(["pdf", "docx", "txt", "zip"]).max_size(2048)
    }

    async fn create(&self, file: &ImportFile, context: &ImportContext) -> Result<RecordWrite, ImportsError> {
        let path = file.store_on("local", Some("imported")).await?;
        let document = create!(Document {
            team_id: context.owner_id()?,
            name: file.name.clone(),
            path: path,
            size: i64::try_from(file.size).unwrap_or(i64::MAX),
        })
        .await?;
        Ok(RecordWrite::created(document.id))
    }
}

/// The database: in-memory SQLite unless the CI leg says otherwise.
pub fn database() -> [(&'static str, String); 2] {
    [
        (
            "DB_CONNECTION",
            std::env::var("DB_CONNECTION").unwrap_or_else(|_| "sqlite".to_owned()),
        ),
        (
            "DATABASE_URL",
            std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned()),
        ),
    ]
}

pub fn on_sqlite() -> bool {
    std::env::var("DB_CONNECTION").map_or(true, |connection| connection == "sqlite")
}

pub fn provider() -> ImportsServiceProvider {
    ImportsServiceProvider::default()
        .importer(AssetsImporter)
        .file_importer(DocumentsImporter)
        .api::<User>()
}

pub fn configure_with(provider: ImportsServiceProvider) -> ApplicationBuilder {
    testing_for_rust_laravel::app::configure(DIR, OptionsServiceProvider::new())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_envs(database())
        .with_env("QUEUE_CONNECTION", "sync")
        .with_env("IMPORTS_ROUTES", "on")
        .with_env("APP_KEY", "base64:a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=")
        .with_migrations(workbench_migrations())
        .refresh_database()
}

pub fn configure() -> ApplicationBuilder {
    configure_with(provider())
}

pub fn create() -> Application {
    configure().create()
}

/// A team and its admin.
pub async fn team(name: &str) -> laravel::Result<(Team, User)> {
    let team = create!(Team { name: name.to_owned() }).await?;
    let admin = create!(User {
        team_id: Some(team.id),
        name: format!("{name} admin"),
        email: format!("admin@{}.test", name.to_lowercase()),
        is_admin: true,
    })
    .await?;
    Ok((team, admin))
}

pub fn r<M: laravel::model::Model<Key = i64>>(model: &M) -> ModelRef {
    ModelRef::new(M::META.morph, *M::META.key.get(model))
}
