//! The workbench: teams own assets, vendors and documents; users act. `AssetsImporter` is the
//! README's importer plus a vendor and an assignee reference; `DocumentsImporter` is a file batch.
//! Behaviour switches ride on the data (a row named `boom` fails, `crash` breaks), so tests can run
//! in parallel.

#![allow(dead_code, missing_docs, clippy::missing_panics_doc, clippy::missing_errors_doc)]

use imports_for_rust_laravel::http::ResolvesImportOwner;
use imports_for_rust_laravel::{
    Cell, ChangeDetection, DuplicateMode, Field, FileImporter, FileKey, FileRules, HostKey, ImportContext, ImportFile,
    ImportKey, ImportOperation, ImportRow, ImportTarget, Importer, ImportsError, ImportsServiceProvider, Label, Limits,
    NaturalKey, Ownership, Record, RecordKey, RecordWrite, RollbackOutcome, Rule,
};
use laravel::auth::Authenticatable;
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::http::Request;
use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use options_for_rust_laravel::OptionsServiceProvider;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

laravel::db::migrations!(pub fn workbench_migrations = "tests/migrations");

pub const DIR: &str = env!("CARGO_MANIFEST_DIR");

// The workbench's keys follow the build: teams and users as hosts, the rest as records.
#[model(table = "teams", morph = "Team")]
pub struct Team {
    pub id: HostKey,
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[model(table = "users", morph = "User")]
pub struct User {
    pub id: HostKey,
    pub team_id: Option<HostKey>,
    pub name: String,
    pub email: String,
    pub is_admin: bool,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

/// The session guard's users, so a guest request resolves to no user (the API's 401).
pub struct TestUsers;

impl laravel::auth::UserProvider for TestUsers {
    type User = User;

    async fn find(&self, id: &HostKey) -> laravel::Result<Option<User>> {
        User::query().find(*id).await
    }

    fn find_for_login(&self, _login: &str) -> impl Future<Output = laravel::Result<Option<User>>> + Send {
        std::future::ready(Ok(None))
    }

    fn update_password(
        &self,
        _user: &User,
        _password: &PasswordHash,
    ) -> impl Future<Output = laravel::Result<()>> + Send {
        std::future::ready(Ok(()))
    }

    fn update_remember_token(&self, _user: &User, _token: &str) -> impl Future<Output = laravel::Result<()>> + Send {
        std::future::ready(Ok(()))
    }
}

impl Authenticatable for User {
    type Id = HostKey;

    fn auth_id(&self) -> HostKey {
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
    pub id: RecordKey,
    pub team_id: HostKey,
    pub name: String,
    pub vat_id: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

// `asset_tag` is the PHP workbench column.
#[allow(clippy::struct_field_names)]
#[model(table = "assets", morph = "Asset")]
pub struct Asset {
    pub id: RecordKey,
    pub team_id: HostKey,
    pub asset_tag: Option<String>,
    pub serial_number: Option<String>,
    pub name: String,
    pub status: String,
    pub purchased_on: Option<String>,
    pub price: Option<String>,
    pub insured: bool,
    pub vendor_id: Option<RecordKey>,
    pub assignee_id: Option<HostKey>,
    pub notes: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

#[model(table = "documents", morph = "Document")]
pub struct Document {
    pub id: RecordKey,
    pub team_id: HostKey,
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
    let (Some(id), Some(owner_id)) = (HostKey::from_ref(&actor.id), HostKey::from_ref(&owner.id)) else {
        return false;
    };
    matches!(
        User::query().find(id).await,
        Ok(Some(user)) if user.is_admin && user.team_id == Some(owner_id)
    )
}

/// Rows named `flaky…` lose the database connection this many more times (per name, so tests
/// running side by side don't share a switch).
pub static FLAKY: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, u32>>> =
    std::sync::LazyLock::new(Default::default);

/// Sets how many more times the row named `name` fails with a lost connection.
pub fn flaky(name: &str, failures: u32) {
    FLAKY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(name.to_owned(), failures);
}

fn flaky_fails(name: &str) -> bool {
    let mut flaky = FLAKY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match flaky.get_mut(name) {
        Some(left) if *left > 0 => {
            *left -= 1;
            true
        }
        _ => false,
    }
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
            flaky if flaky.starts_with("flaky") && flaky_fails(flaky) => {
                return Err(ImportsError::Framework(laravel::db::DatabaseError::PoolTimedOut.into()));
            }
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
            vendor_id: row.reference_key::<RecordKey>("vendor"),
            assignee_id: row.reference_key::<HostKey>("assignee"),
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
        let id: RecordKey = record.record_key().unwrap_or_else(ImportKey::unmatched);
        update!(Asset::query().filter(Asset::id.eq(id)) {
            name: row.text("name").unwrap_or_default(),
            status: row.text("status").unwrap_or_else(|| "active".to_owned()),
            price: row.decimal("price"),
        })
        .await?;
        Ok(RecordWrite::linked(id))
    }
}

#[model(table = "invitations", morph = "Invitation")]
pub struct Invitation {
    pub id: RecordKey,
    pub team_id: HostKey,
    pub email: String,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub role: String,
    pub status: String,
    pub age: Option<i64>,
    pub score: Option<String>,
    pub born_on: Option<String>,
    pub active: bool,
    pub joined_at: Option<Timestamp>,
    pub invited_by_id: Option<HostKey>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

/// People join a team by invitation (the PHP workbench's `PeopleImporter`), with every field type
/// and the optional hooks: undo revokes a pending invitation and keeps an accepted one.
#[derive(Debug, Clone, Copy, Default)]
pub struct PeopleImporter;

#[async_trait]
impl Importer for PeopleImporter {
    fn key(&self) -> String {
        "people".to_owned()
    }

    fn ownership(&self) -> Ownership {
        Ownership::column("team_id")
    }

    async fn authorize(&self, actor: Option<&ModelRef>, owner: &ModelRef, _operation: ImportOperation) -> bool {
        allowed(actor, owner).await
    }

    fn target(&self) -> ImportTarget {
        ImportTarget::of::<Invitation>()
    }

    fn natural_key(&self) -> Option<NaturalKey> {
        Some(NaturalKey::by(["email"]).case_insensitive())
    }

    fn unique_in_file(&self) -> Option<FileKey> {
        Some(
            FileKey::by(["email"])
                .then(["first_name", "last_name"])
                .case_insensitive(),
        )
    }

    fn label_field(&self) -> Option<String> {
        Some("email".to_owned())
    }

    fn modes(&self) -> Vec<DuplicateMode> {
        vec![DuplicateMode::Skip, DuplicateMode::Update, DuplicateMode::CreateNew]
    }

    fn default_mode(&self) -> DuplicateMode {
        DuplicateMode::Update
    }

    fn limits(&self) -> Limits {
        Limits::from_config()
            .with_rows(50)
            .with_columns(20)
            .with_cell_length(500)
            .with_file_size(512)
    }

    fn change_detection(&self) -> ChangeDetection {
        ChangeDetection::checksum_of(["role", "status"])
    }

    fn fields(&self) -> Vec<Field> {
        vec![
            Field::email("email")
                .label(label("Email", "E-mail"))
                .required()
                .example("jane@example.com"),
            Field::text("first_name")
                .label(label("First name", "Meno"))
                .rules("nullable|alpha_dash|max:40")
                .normalize_using(|cell, _| cell.map(|cell| Cell::Text(cell.display().trim().to_owned()))),
            Field::text("last_name")
                .label(label("Last name", "Priezvisko"))
                .aliases_in("sk", ["priezvisko"]),
            Field::choice("role")
                .label(label("Role", "Rola"))
                .values(["admin", "member", "viewer"])
                .default("member"),
            Field::integer("age").min(16.0).max(120.0).help("Whole years."),
            Field::decimal("score", 1).nullable(),
            Field::date("born_on").formats(["d/m/Y"]),
            Field::boolean("active").true_values(["ja"]).false_values(["nein"]),
            Field::datetime("joined_at").default_null(),
            Field::text("note")
                .rule(Rule::named("nobanned", |value| {
                    if value.as_text().contains("banned") {
                        Err("No banned words.".to_owned())
                    } else {
                        Ok(())
                    }
                }))
                .exclude_from_template(),
            Field::reference("invited_by")
                .to(ImportTarget::of::<User>())
                .by(["email"])
                .case_insensitive()
                .owned_by(Ownership::column("team_id"))
                .store_as("invited_by_id"),
        ]
    }

    async fn create(&self, row: &ImportRow, context: &ImportContext) -> Result<RecordWrite, ImportsError> {
        assert!(row.has("email") && !row.filled().is_empty() && row.filled_in("email"));
        assert!(row.raw("email").is_some() && row.cell("email").is_some());
        assert!(!row.all().is_empty() && !row.only(&["email"]).is_empty() && !row.except(&["email"]).is_empty());
        assert_ne!(row.attributes(), [] as [(std::string::String, serde_json::Value); 0]);
        let _ = (row.changes(), row.reference("invited_by"));
        let invitation = create!(Invitation {
            team_id: context.owner_id()?,
            email: row.text("email").unwrap_or_default(),
            first_name: row.text("first_name"),
            last_name: row.text("last_name"),
            role: row.text("role").unwrap_or_else(|| "member".to_owned()),
            status: "pending".to_owned(),
            age: row.int("age"),
            score: row.decimal("score"),
            born_on: row.date("born_on").map(|date| date.to_string()),
            active: row.bool("active").unwrap_or(false),
            joined_at: row.datetime("joined_at"),
            invited_by_id: row.reference_key::<HostKey>("invited_by"),
        })
        .await?;
        let _ = context.query(&ImportTarget::of::<Invitation>(), None)?.count().await?;
        let _ = (context.owner_attributes(), context.scope());
        Ok(RecordWrite::created(invitation.id))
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
        let id: RecordKey = record.record_key().unwrap_or_else(ImportKey::unmatched);
        if record.text("status").as_deref() == Some("pending") {
            update!(Invitation::query().filter(Invitation::id.eq(id)) {
                role: row.text("role").unwrap_or_else(|| "member".to_owned()),
            })
            .await?;
        }
        Ok(RecordWrite::linked(id))
    }

    async fn rollback(&self, record: &Record, _context: &ImportContext) -> Result<RollbackOutcome, ImportsError> {
        if record.text("status").as_deref() == Some("accepted") {
            return Ok(RollbackOutcome::Kept);
        }
        update!(Invitation::query().filter(Invitation::id.eq(record.record_key().unwrap_or_else(ImportKey::unmatched))) {
            status: "revoked".to_owned(),
        })
        .await?;
        Ok(RollbackOutcome::Handled)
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

/// The workbench's `TeamOwnerResolver`: a user's imports belong to their team.
#[derive(Debug, Clone, Copy, Default)]
pub struct TeamOwner;

#[async_trait]
impl ResolvesImportOwner for TeamOwner {
    async fn resolve(&self, _request: &Request, user: Option<&ModelRef>) -> laravel::Result<Option<ModelRef>> {
        let Some(user) = user else {
            return Ok(None);
        };
        let Some(id) = HostKey::from_ref(&user.id) else {
            return Ok(None);
        };
        Ok(User::query()
            .find(id)
            .await?
            .and_then(|user| user.team_id)
            .map(|team| ModelRef::new("Team", team)))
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
        .importer(PeopleImporter)
        .file_importer(DocumentsImporter)
        .api::<User>()
}

pub fn configure_with(provider: ImportsServiceProvider) -> ApplicationBuilder {
    configure_without_refresh(provider).refresh_database()
}

/// The workbench without the per-test transaction (a test that runs DDL on MySQL).
pub fn configure_without_refresh(provider: ImportsServiceProvider) -> ApplicationBuilder {
    testing_for_rust_laravel::app::configure(DIR, OptionsServiceProvider::new())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_services(|app| {
            app.instance_as(std::sync::Arc::new(TeamOwner) as std::sync::Arc<dyn ResolvesImportOwner>);
            app.instance(TestUsers);
        })
        .with_auth(|auth, _| {
            auth.session::<TestUsers>();
        })
        .with_envs(database())
        // The key types this build stores (the features pick them); options follows the owners.
        .with_env("IMPORTS_KEY_TYPE", imports_for_rust_laravel::host_key_type())
        .with_env("OPTIONS_KEY_TYPE", imports_for_rust_laravel::host_key_type())
        .with_env("IMPORTS_RECORD_KEY_TYPE", imports_for_rust_laravel::record_key_type())
        .with_env("IMPORTS_PRIMARY_KEY_TYPE", imports_for_rust_laravel::primary_key_type())
        .with_env("QUEUE_CONNECTION", "sync")
        .with_env("IMPORTS_ROUTES", "on")
        .with_env("APP_KEY", "base64:a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=")
        .with_migrations(workbench_migrations())
}

pub fn configure() -> ApplicationBuilder {
    configure_with(provider())
}

pub fn create() -> Application {
    configure().create()
}

/// A team and its admin. The first call gives the test its own temporary `local` disk, so tests
/// running side by side never share a session's files.
pub async fn team(name: &str) -> laravel::Result<(Team, User)> {
    // Fails once a disk is resolved (a second team in the same test): that disk is already fake.
    let _ = laravel::storage::fake("local");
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

pub fn r<M>(model: &M) -> ModelRef
where
    M: laravel::model::Model,
    M::Key: Into<imports_for_rust_laravel::RefKey>,
{
    ModelRef::of(model)
}

/// A JSON id as text: an integer key or a UUID / ULID string.
pub fn id_of(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.as_i64().map(|id| id.to_string()).expect("an id"),
    }
}
