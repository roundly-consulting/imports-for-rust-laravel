//! The opt-in JSON API (PHP `routes/imports.php` and its controllers). Every endpoint resolves the
//! owner per request ([`ResolvesImportOwner`], the authenticated user by default) and goes through
//! [`Imports::for_owner`](crate::ImportsApi::for_owner), so another owner's session or batch is a
//! `404`; the importer's `authorize()` decides the rest.
//!
//! With `IMPORTS_ROUTES=on`, the provider mounts them under `IMPORTS_ROUTES_PREFIX` once it knows
//! the user type ([`ImportsServiceProvider::api`](crate::ImportsServiceProvider::api)). To mount
//! them yourself, inside your own middleware:
//!
//! ```ignore
//! route.prefix("/api/imports").middleware(Authenticate).group(imports_for_rust_laravel::http::routes::<User>);
//! ```

mod resources;

use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::auth::Authenticatable;
use laravel::http::middleware::Throttle;
use laravel::http::{Json, Middleware, Next, Request, Response, UploadedFile as Upload};
use laravel::model::Model;
use laravel::pagination::Paginator;
use laravel::routing::{Params, Router};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::ImportsConfig;
use crate::data::{ImportSource, MappingInput, MappingKey, RowFilter, UploadData, UploadedFile};
use crate::enums::{DuplicateMode, ImportOperation, RecordAction, SessionStatus, TemplateFormat};
use crate::error::ImportsError;
use crate::handles::OwnerImports;
use crate::mapping::ColumnMapping;
use crate::reading::SheetSelector;
use crate::support::state;

/// Who owns the imports of an HTTP request (PHP `imports.routes.owner_resolver`). The default,
/// [`AuthenticatedUserOwner`], is the authenticated user; a team app returns the current team:
///
/// ```ignore
/// app.instance_as(Arc::new(CurrentTeam) as Arc<dyn ResolvesImportOwner>);
/// ```
#[async_trait]
pub trait ResolvesImportOwner: Send + Sync {
    /// The owner, or `None` (the request is refused with `403`). `user` is the authenticated
    /// user, if any.
    async fn resolve(&self, request: &Request, user: Option<&ModelRef>) -> laravel::Result<Option<ModelRef>>;
}

/// The default owner of a request's imports: the authenticated user (single-tenant apps).
#[derive(Debug, Clone, Copy, Default)]
pub struct AuthenticatedUserOwner;

#[async_trait]
impl ResolvesImportOwner for AuthenticatedUserOwner {
    async fn resolve(&self, _request: &Request, user: Option<&ModelRef>) -> laravel::Result<Option<ModelRef>> {
        Ok(user.cloned())
    }
}

/// A user the API serves: a model that can log in, with a key a [`ModelRef`] holds.
pub trait ApiUser: Authenticatable + Model<Key: Into<RefKey> + Clone> {}

impl<U: Authenticatable + Model<Key: Into<RefKey> + Clone>> ApiUser for U {}

/// The upload throttle: `IMPORTS_UPLOAD_LIMIT` per minute per user (per IP without one), read
/// per request (routes are collected before any configuration is current); `0` = no limit.
#[derive(Debug, Clone, Copy, Default)]
pub struct UploadThrottle;

impl Middleware for UploadThrottle {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        match u32::try_from(ImportsConfig::current().upload_limit.get()) {
            Ok(limit) if limit > 0 => {
                Throttle::per_minute(limit)
                    .bucket("imports-upload")
                    .handle(request, next)
                    .await
            }
            _ => Ok(next.run(request).await),
        }
    }
}

/// Lets through only requests with an authenticated `U` (PHP's `auth` middleware on the
/// auto-mounted routes): a guest gets `401`.
pub(crate) struct RequireUser<U>(std::marker::PhantomData<fn() -> U>);

impl<U> RequireUser<U> {
    pub(crate) const fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<U: ApiUser> Middleware for RequireUser<U> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if request.user::<U>().await?.is_none() {
            return Ok(respond(401, &json!({ "message": "Unauthenticated." })));
        }
        Ok(next.run(request).await)
    }
}

/// The auto-mounted API: `routes` under `prefix`, guests refused with `401`.
pub(crate) fn mount<U: ApiUser>(route: &mut Router, prefix: &str) {
    route
        .prefix(prefix)
        .middleware(RequireUser::<U>::new())
        .group(routes::<U>);
}

/// Mounts the API's routes on `route` (no prefix, no middleware but the upload throttle).
pub fn routes<U: ApiUser>(route: &mut Router) {
    route.get("/importers", importers_index::<U>);
    route.get("/importers/{importer}/template", importers_template::<U>);
    route.get("/importers/{importer}/mappings", importers_mappings::<U>);
    route.delete("/importers/{importer}/mappings/{name}", importers_delete_mapping::<U>);
    route
        .post("/importers/{importer}/sessions", sessions_store::<U>)
        .middleware(UploadThrottle);
    route
        .post("/importers/{importer}/file-sessions", sessions_store_files::<U>)
        .middleware(UploadThrottle);
    route.get("/sessions", sessions_index::<U>);
    route.get("/sessions/{session}", sessions_show::<U>);
    route.patch("/sessions/{session}/source", sessions_source::<U>);
    route.delete("/sessions/{session}", sessions_destroy::<U>);
    route.get("/sessions/{session}/mapping", sessions_suggestion::<U>);
    route.put("/sessions/{session}/mapping", sessions_map::<U>);
    route.post("/sessions/{session}/mapping/save", sessions_save_mapping::<U>);
    route.put("/sessions/{session}/mode", preview_mode::<U>);
    route.post("/sessions/{session}/preview", preview_run::<U>);
    route.get("/sessions/{session}/preview", preview_show::<U>);
    route.get("/sessions/{session}/rows", preview_rows::<U>);
    route.get("/sessions/{session}/error-report", preview_error_report::<U>);
    route.post("/sessions/{session}/commit", preview_commit::<U>);
    route.get("/batches/{batch}", batches_show::<U>);
    route.post("/batches/{batch}/cancel", batches_cancel::<U>);
    route.post("/batches/{batch}/resume", batches_resume::<U>);
    route.post("/batches/{batch}/rollback", batches_rollback::<U>);
    route.get("/batches/{batch}/records", batches_records::<U>);
}

/// A package error as Laravel renders an HTTP exception: `{message}` with its status (a mapping
/// error adds its `errors`). Server errors stay errors, so the framework reports them.
fn failure(error: ImportsError) -> laravel::Result<Response> {
    let status = error.http_status();
    if status >= 500 {
        return Err(match error {
            ImportsError::Framework(error) => error,
            other => other.into(),
        });
    }
    let body = match &error {
        ImportsError::InvalidMapping { errors } => json!({ "message": error.to_string(), "errors": errors }),
        _ => json!({ "message": error.to_string() }),
    };
    Ok(respond(status, &body))
}

fn respond(status: u16, body: &Value) -> Response {
    Response::new(Json(body.clone())).with_status(status)
}

fn guarded(result: Result<Response, ImportsError>) -> laravel::Result<Response> {
    result.or_else(failure)
}

/// The request's actor and owner-scoped imports (PHP `Controller::scoped`).
struct Scope {
    imports: OwnerImports,
    actor: Option<ModelRef>,
    owner: ModelRef,
}

async fn scope<U: ApiUser>(request: &Request) -> Result<Scope, ImportsError> {
    let actor = request.user::<U>().await?.map(|user| ModelRef::of(&user));
    let resolver: Arc<dyn ResolvesImportOwner> =
        match package_toolkit_for_rust_laravel::app::resolve::<dyn ResolvesImportOwner>().await {
            Ok(resolver) => resolver.into(),
            Err(_) => Arc::new(AuthenticatedUserOwner),
        };
    let owner = resolver
        .resolve(request, actor.as_ref())
        .await?
        .ok_or_else(|| ImportsError::Unauthorized {
            operation: ImportOperation::View.as_str().to_owned(),
        })?;
    Ok(Scope {
        imports: OwnerImports::new(owner.clone()).by(actor.clone()),
        actor,
        owner,
    })
}

async fn validated<T: serde::de::DeserializeOwned + laravel::validation::ValidatesRequest + Send>(
    request: &Request,
) -> Result<T, ImportsError> {
    request
        .validate::<T>()
        .await
        .map_err(|error| ImportsError::Framework(error.into()))
}

/// A delimiter as the API takes it (`tab` for a tab).
fn delimiter(value: &str) -> Option<char> {
    if value == "tab" {
        Some('\t')
    } else {
        value.chars().next()
    }
}

/// PHP's sheet rule: `sheet_index` wins, else the sheet name.
fn sheet(index: Option<u32>, name: Option<String>) -> Option<SheetSelector> {
    index
        .map(SheetSelector::Position)
        .or_else(|| name.map(SheetSelector::Name))
}

// ---- importers ----

async fn importers_index<U: ApiUser>(request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let scope = scope::<U>(&request).await?;
            let available = crate::Importers
                .available(scope.actor.as_ref(), &scope.owner, None)
                .await?;
            let data: Vec<Value> = available.iter().map(resources::importer).collect();
            Ok(respond(200, &json!({ "data": data })))
        }
        .await,
    )
}

#[laravel::query]
struct TemplateQuery {
    #[validate(one_of(["xlsx", "csv"]))]
    format: Option<String>,
    #[validate(max_length(16), regex(r"\A[A-Za-z_-]+\z"))]
    locale: Option<String>,
}

async fn importers_template<U: ApiUser>(
    Params(importer): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    guarded(
        async {
            let scope = scope::<U>(&request).await?;
            let query: TemplateQuery = request.query().await?;
            let definition = crate::Importers.find(&importer).await?;
            state::check(&definition, scope.actor.as_ref(), &scope.owner, ImportOperation::View).await?;
            let template = crate::imports()
                .await?
                .template(
                    &importer,
                    query.format.as_deref().and_then(TemplateFormat::from_value),
                    query.locale.as_deref(),
                )
                .await?;
            template.download(None)
        }
        .await,
    )
}

async fn importers_mappings<U: ApiUser>(
    Params(importer): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    guarded(
        async {
            let scope = scope::<U>(&request).await?;
            let mappings = scope.imports.mappings(&importer).all().await?;
            let data: Vec<Value> = mappings.iter().map(resources::saved_mapping).collect();
            Ok(respond(200, &json!({ "data": data })))
        }
        .await,
    )
}

async fn importers_delete_mapping<U: ApiUser>(
    Params((importer, name)): Params<(String, String)>,
    request: Request,
) -> laravel::Result<Response> {
    guarded(
        async {
            let scope = scope::<U>(&request).await?;
            let deleted = scope.imports.mappings(&importer).delete(&name).await?;
            Ok(respond(if deleted { 200 } else { 404 }, &json!({ "deleted": deleted })))
        }
        .await,
    )
}

// ---- sessions ----

#[derive(Deserialize, laravel::validation::Validate)]
#[validate(anyone)]
struct UploadInput {
    #[validate(required, file)]
    file: Upload,
    #[validate(max_length(31))]
    sheet: Option<String>,
    #[validate(min_value(1), max_value(1000))]
    sheet_index: Option<u32>,
    #[validate(one_of([",", ";", "|", "tab"]))]
    delimiter: Option<String>,
    #[validate(min_value(1), max_value(1000))]
    header_row: Option<u64>,
    #[validate(max_length(16), regex(r"\A[A-Za-z_-]+\z"))]
    locale: Option<String>,
    #[validate(one_of(["skip", "update", "create_new"]))]
    mode: Option<String>,
}

async fn sessions_store<U: ApiUser>(Params(importer): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let scope = scope::<U>(&request).await?;
            let input: UploadInput = validated(&request).await?;
            let path = input.file.path().to_string_lossy().into_owned();
            let mut data = UploadData::new(
                &importer,
                scope.owner.clone(),
                scope.actor.clone(),
                ImportSource::path(path, Some(input.file.client_name())),
            );
            data.sheet = sheet(input.sheet_index, input.sheet);
            data.delimiter = input.delimiter.as_deref().and_then(delimiter);
            data.header_row = input.header_row.unwrap_or(1);
            data.locale = input.locale;
            let mut session = scope.imports.upload_with(data).await?;
            if let Some(mode) = input.mode.as_deref().and_then(DuplicateMode::from_value) {
                session = session.mode(mode).await?;
            }
            Ok(respond(
                201,
                &json!({ "data": resources::session(session.model()).await? }),
            ))
        }
        .await,
    )
}

#[derive(Deserialize, laravel::validation::Validate)]
#[validate(anyone)]
struct UploadFilesInput {
    #[validate(required, min_items(1))]
    files: Vec<Upload>,
    #[validate(max_length(16), regex(r"\A[A-Za-z_-]+\z"))]
    locale: Option<String>,
}

async fn sessions_store_files<U: ApiUser>(
    Params(importer): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    guarded(
        async {
            let scope = scope::<U>(&request).await?;
            let input: UploadFilesInput = validated(&request).await?;
            let files = input
                .files
                .iter()
                .map(|file| UploadedFile::new(file.path(), file.client_name()))
                .collect();
            let session = scope
                .imports
                .upload_files(&importer, files, input.locale.as_deref())
                .await?;
            Ok(respond(
                201,
                &json!({ "data": resources::session(session.model()).await? }),
            ))
        }
        .await,
    )
}

#[laravel::query]
struct SessionsQuery {
    #[validate(max_length(60))]
    importer: Option<String>,
    #[default]
    #[validate(max_items(20))]
    status: Vec<String>,
    #[validate(min_value(1), max_value(100))]
    per_page: Option<u64>,
}

/// PHP's `status.*` → `Rule::enum(SessionStatus::class)`: an unknown status is a `422`.
fn session_statuses(values: &[String]) -> Result<Vec<SessionStatus>, ImportsError> {
    let mut statuses = Vec::with_capacity(values.len());
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (position, value) in values.iter().enumerate() {
        match SessionStatus::from_value(value) {
            Some(status) => statuses.push(status),
            None => errors
                .entry(format!("status.{position}"))
                .or_default()
                .push(format!("The selected status.{position} is invalid.")),
        }
    }
    if errors.is_empty() {
        Ok(statuses)
    } else {
        Err(invalid_input(errors))
    }
}

async fn sessions_index<U: ApiUser>(request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let scope = scope::<U>(&request).await?;
            let query: SessionsQuery = request.query().await?;
            let statuses = session_statuses(&query.status)?;
            let page = scope
                .imports
                .sessions(query.importer.as_deref(), &statuses)
                .await?
                .paginate(query.per_page.unwrap_or(20))
                .await?;
            let page = render(page, |session| async move { resources::session(&session).await }).await?;
            Ok(respond(200, &resources::collection(&page)))
        }
        .await,
    )
}

async fn sessions_show<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let mut handle = scope::<U>(&request).await?.imports.session(&session).await?;
            // Asks authorize(View) before anything renders.
            handle.status().await?;
            Ok(respond(
                200,
                &json!({ "data": resources::session(handle.model()).await? }),
            ))
        }
        .await,
    )
}

#[derive(Deserialize, laravel::validation::Validate)]
#[validate(anyone)]
struct SourceInput {
    #[validate(max_length(31))]
    sheet: Option<String>,
    #[validate(min_value(1), max_value(1000))]
    sheet_index: Option<u32>,
    #[validate(one_of([",", ";", "|", "tab"]))]
    delimiter: Option<String>,
    #[validate(min_value(1), max_value(1000))]
    header_row: Option<u64>,
}

async fn sessions_source<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let mut handle = scope::<U>(&request).await?.imports.session(&session).await?;
            let input: SourceInput = validated(&request).await?;
            if let Some(sheet) = sheet(input.sheet_index, input.sheet) {
                handle = handle.use_sheet(sheet).await?;
            }
            if let Some(delimiter) = input.delimiter.as_deref().and_then(delimiter) {
                handle = handle.use_delimiter(delimiter).await?;
            }
            if let Some(row) = input.header_row {
                handle = handle.use_header_row(row).await?;
            }
            Ok(respond(
                200,
                &json!({ "data": resources::session(handle.model()).await? }),
            ))
        }
        .await,
    )
}

async fn sessions_destroy<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            scope::<U>(&request)
                .await?
                .imports
                .session(&session)
                .await?
                .discard()
                .await?;
            Ok(Response::new(()).with_status(204))
        }
        .await,
    )
}

async fn sessions_suggestion<U: ApiUser>(
    Params(session): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    guarded(
        async {
            let suggestion = scope::<U>(&request)
                .await?
                .imports
                .session(&session)
                .await?
                .suggest_mapping()
                .await?;
            Ok(respond(200, &json!({ "data": resources::suggestion(&suggestion) })))
        }
        .await,
    )
}

#[derive(Deserialize, laravel::validation::Validate)]
#[validate(anyone)]
struct MapInput {
    #[validate(required_without(columns), prohibits(columns))]
    mapping: Option<serde_json::Map<String, Value>>,
    #[validate(required_without(mapping))]
    columns: Option<Vec<Value>>,
}

/// Whether PHP keeps `key` as an integer array key (a canonical decimal).
fn php_int_key(key: &str) -> Option<usize> {
    let canonical =
        key == "0" || (!key.starts_with('0') && !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit()));
    if canonical { key.parse().ok() } else { None }
}

fn invalid_input(errors: BTreeMap<String, Vec<String>>) -> ImportsError {
    let mut invalid = laravel::validation::InvalidInput::new();
    for (field, messages) in errors {
        for message in messages {
            invalid.add(field.clone(), message);
        }
    }
    ImportsError::Framework(laravel::Error::new(
        laravel::http::StatusCode::UNPROCESSABLE_ENTITY,
        invalid,
    ))
}

/// The rules PHP's `MapRequest` adds to the pairs and values.
fn map_input(input: MapInput) -> Result<MappingInput, ImportsError> {
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(columns) = input.columns {
        let mut by_index: BTreeMap<usize, String> = BTreeMap::new();
        for (position, pair) in columns.iter().enumerate() {
            let column = match pair.get("column") {
                Some(Value::Number(number)) => number.as_u64(),
                Some(Value::String(text)) => text.trim().parse::<u64>().ok(),
                _ => None,
            };
            match column {
                Some(column) if column <= 65_535 => {
                    if let Some(Value::String(field)) = pair.get("field") {
                        if field.chars().count() > 64 {
                            errors
                                .entry(format!("columns.{position}.field"))
                                .or_default()
                                .push(format!(
                                    "The columns.{position}.field field must not be greater than 64 characters."
                                ));
                        } else if !field.is_empty() {
                            by_index.insert(usize::try_from(column).unwrap_or(usize::MAX), field.clone());
                        }
                    }
                }
                _ => errors
                    .entry(format!("columns.{position}.column"))
                    .or_default()
                    .push(format!("The columns.{position}.column field is required.")),
            }
        }
        if !errors.is_empty() {
            return Err(invalid_input(errors));
        }
        return Ok(MappingInput::Columns(ColumnMapping(by_index.into_iter().collect())));
    }
    let mut pairs = Vec::new();
    for (column, field) in input.mapping.unwrap_or_default() {
        let field = match field {
            Value::String(field) if field.chars().count() > 64 => {
                errors.entry(format!("mapping.{column}")).or_default().push(format!(
                    "The mapping.{column} field must not be greater than 64 characters."
                ));
                continue;
            }
            Value::String(field) => Some(field),
            _ => None,
        };
        let key = php_int_key(&column).map_or(MappingKey::Header(column), MappingKey::Index);
        pairs.push((key, field));
    }
    if !errors.is_empty() {
        return Err(invalid_input(errors));
    }
    Ok(MappingInput::Headers(pairs))
}

async fn sessions_map<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let handle = scope::<U>(&request).await?.imports.session(&session).await?;
            let input: MapInput = validated(&request).await?;
            let handle = handle.map(map_input(input)?).await?;
            Ok(respond(
                200,
                &json!({ "data": resources::session(handle.model()).await? }),
            ))
        }
        .await,
    )
}

#[derive(Deserialize, laravel::validation::Validate)]
#[validate(anyone)]
struct SaveMappingInput {
    #[validate(required, min_length(1), max_length(60))]
    name: String,
}

async fn sessions_save_mapping<U: ApiUser>(
    Params(session): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    guarded(
        async {
            let handle = scope::<U>(&request).await?.imports.session(&session).await?;
            let input: SaveMappingInput = validated(&request).await?;
            let handle = handle.save_mapping(&input.name).await?;
            Ok(respond(
                200,
                &json!({ "data": resources::session(handle.model()).await? }),
            ))
        }
        .await,
    )
}

// ---- preview ----

#[derive(Deserialize, laravel::validation::Validate)]
#[validate(anyone)]
struct ModeInput {
    #[validate(required, one_of(["skip", "update", "create_new"]))]
    mode: String,
}

async fn preview_mode<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let handle = scope::<U>(&request).await?.imports.session(&session).await?;
            let input: ModeInput = validated(&request).await?;
            let mode = DuplicateMode::from_value(&input.mode).unwrap_or(DuplicateMode::Skip);
            let handle = handle.mode(mode).await?;
            Ok(respond(
                200,
                &json!({ "data": resources::session(handle.model()).await? }),
            ))
        }
        .await,
    )
}

async fn preview_run<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let handle = scope::<U>(&request)
                .await?
                .imports
                .session(&session)
                .await?
                .preview(None)
                .await?;
            Ok(respond(
                202,
                &json!({ "data": resources::session(handle.model()).await? }),
            ))
        }
        .await,
    )
}

async fn preview_show<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let mut handle = scope::<U>(&request).await?.imports.session(&session).await?;
            let preview = handle.preview_data().await?;
            Ok(respond(200, &json!({ "data": resources::preview(&preview) })))
        }
        .await,
    )
}

#[laravel::query]
struct RowsQuery {
    #[validate(one_of(["invalid", "duplicates", "updates", "creates", "skips", "flagged", "all"]))]
    status: Option<String>,
    #[validate(min_value(1), max_value(100))]
    per_page: Option<u64>,
    #[validate(min_value(1))]
    page: Option<u64>,
}

async fn preview_rows<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let handle = scope::<U>(&request).await?.imports.session(&session).await?;
            let query: RowsQuery = request.query().await?;
            let filter = match query.status.as_deref() {
                Some("invalid") => RowFilter::invalid(),
                Some("duplicates") => RowFilter::duplicates(),
                Some("updates") => RowFilter::updates(),
                Some("creates") => RowFilter::creates(),
                Some("skips") => RowFilter::skips(),
                Some("flagged") => RowFilter::flagged(),
                _ => RowFilter::all(),
            };
            let rows = handle
                .rows(Some(filter))
                .await?
                .paginate(query.per_page.unwrap_or(50), Some(query.page.unwrap_or(1)))
                .await?;
            let page = render(rows, |row| async move { resources::row(&row).await }).await?;
            Ok(respond(200, &resources::collection(&page)))
        }
        .await,
    )
}

async fn preview_error_report<U: ApiUser>(
    Params(session): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    guarded(
        async {
            let handle = scope::<U>(&request).await?.imports.session(&session).await?;
            let query: TemplateQuery = request.query().await?;
            handle
                .error_report(
                    query
                        .format
                        .as_deref()
                        .and_then(TemplateFormat::from_value)
                        .unwrap_or(TemplateFormat::Xlsx),
                    query.locale.as_deref(),
                )
                .await?
                .download(None)
        }
        .await,
    )
}

async fn preview_commit<U: ApiUser>(Params(session): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let batch = scope::<U>(&request)
                .await?
                .imports
                .session(&session)
                .await?
                .commit()
                .await?;
            Ok(respond(202, &json!({ "data": resources::batch(batch).await? })))
        }
        .await,
    )
}

// ---- batches ----

async fn batches_show<U: ApiUser>(Params(batch): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let batch = scope::<U>(&request).await?.imports.batch(&batch).await?;
            Ok(respond(200, &json!({ "data": resources::batch(batch).await? })))
        }
        .await,
    )
}

async fn batches_cancel<U: ApiUser>(Params(batch): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let batch = scope::<U>(&request)
                .await?
                .imports
                .batch(&batch)
                .await?
                .cancel()
                .await?;
            Ok(respond(202, &json!({ "data": resources::batch(batch).await? })))
        }
        .await,
    )
}

async fn batches_resume<U: ApiUser>(Params(batch): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let batch = scope::<U>(&request)
                .await?
                .imports
                .batch(&batch)
                .await?
                .resume()
                .await?;
            Ok(respond(202, &json!({ "data": resources::batch(batch).await? })))
        }
        .await,
    )
}

async fn batches_rollback<U: ApiUser>(Params(batch): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let batch = scope::<U>(&request)
                .await?
                .imports
                .batch(&batch)
                .await?
                .rollback()
                .await?;
            Ok(respond(202, &json!({ "data": resources::batch(batch).await? })))
        }
        .await,
    )
}

#[laravel::query]
struct RecordsQuery {
    #[validate(one_of(["created", "linked", "updated"]))]
    action: Option<String>,
    #[validate(min_value(1), max_value(100))]
    per_page: Option<u64>,
}

async fn batches_records<U: ApiUser>(Params(batch): Params<String>, request: Request) -> laravel::Result<Response> {
    guarded(
        async {
            let query: RecordsQuery = request.query().await?;
            // records() asks authorize(View).
            let records = scope::<U>(&request)
                .await?
                .imports
                .batch(&batch)
                .await?
                .records(query.action.as_deref().and_then(RecordAction::from_value))
                .await?
                .paginate(query.per_page.unwrap_or(50))
                .await?;
            let mut data = Vec::with_capacity(records.items().len());
            for ledger in records.items() {
                data.push(json!({
                    "row": ledger.row_number,
                    "action": ledger.action.as_str(),
                    "record": resources::record(&ledger.record_type, ledger.record_id).await?,
                    "rolled_back": ledger.rolled_back_at.is_some(),
                    "rollback_outcome": ledger.rollback_outcome.map(super::enums::RollbackOutcome::as_str),
                }));
            }
            Ok(respond(
                200,
                &json!({
                    "data": data,
                    "meta": {
                        "current_page": records.current_page(),
                        "last_page": records.last_page(),
                        "total": records.total(),
                    },
                }),
            ))
        }
        .await,
    )
}

/// A page whose items are rendered by an async resource.
async fn render<T, F, Fut>(page: Paginator<T>, mut each: F) -> Result<Paginator<Value>, ImportsError>
where
    F: FnMut(T) -> Fut,
    Fut: Future<Output = Result<Value, ImportsError>>,
{
    let (total, per_page, current) = (page.total(), page.per_page(), page.current_page());
    let mut items = Vec::with_capacity(page.items().len());
    for item in page.into_items() {
        items.push(each(item).await?);
    }
    Ok(Paginator::new(items, total, per_page, current))
}

#[cfg(test)]
mod tests {
    use super::{MapInput, MappingInput, map_input, php_int_key};
    use serde_json::json;

    #[test]
    fn column_pairs_are_mapped_in_linear_time() {
        // 60,000 distinct columns: a scan per pair is ~1.8G comparisons.
        let columns: Vec<serde_json::Value> = (0..60_000)
            .rev()
            .map(|column| json!({"column": column, "field": format!("f{column}")}))
            .chain(std::iter::once(json!({"column": 7, "field": "last"})))
            .collect();
        let started = std::time::Instant::now();
        let mapped = map_input(MapInput {
            mapping: None,
            columns: Some(columns),
        });
        assert!(
            started.elapsed() < std::time::Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
        let Ok(MappingInput::Columns(mapping)) = mapped else {
            panic!("not columns");
        };
        assert_eq!(mapping.0.len(), 60_000);
        assert_eq!(mapping.0.get(7), Some(&(7, "last".to_owned())));
        assert_eq!(mapping.0.first(), Some(&(0, "f0".to_owned())));
    }

    #[test]
    fn integer_keys_follow_php_arrays() {
        assert_eq!(php_int_key("0"), Some(0));
        assert_eq!(php_int_key("12"), Some(12));
        assert_eq!(php_int_key("012"), None);
        assert_eq!(php_int_key("Name"), None);
        assert_eq!(php_int_key(""), None);
    }
}
