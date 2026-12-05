//! The opt-in JSON API: the whole flow over HTTP, owner scoping, validation, the reference
//! renderer and error reporting.

mod common;

use std::sync::Arc;

use common::{User, team};
use imports_for_rust_laravel::ImportsError;
use laravel::http::client::Attachment;
use laravel::model::create;
use laravel::testing::prelude::*;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RenderReference};
use serde_json::{Value, json};

const CSV: &str = "Asset tag,Name,Status\nAST-1,Laptop,active\nAST-2,,active\n";

fn csv() -> Attachment {
    Attachment::from_data(CSV.as_bytes().to_vec(), "assets.csv")
}

async fn upload(app: &Application, user: &User) -> Value {
    let response = app
        .post("/api/imports/importers/assets/sessions")
        .attach("file", csv())
        .acting_as(user)
        .await;
    response.assert_status(201);
    response.json()
}

#[laravel::test(app = common::create)]
async fn the_api_runs_an_import_end_to_end(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;

    let importers = app.get("/api/imports/importers").acting_as(&admin).await;
    importers.assert_ok();
    let keys: Vec<Value> = importers.json()["data"]
        .as_array()
        .map_or_default(|list| list.iter().map(|importer| importer["key"].clone()).collect());
    assert_eq!(keys, vec![json!("assets"), json!("documents"), json!("people")]);

    app.get("/api/imports/importers/assets/template?format=csv")
        .acting_as(&admin)
        .await
        .assert_ok();

    let session = upload(&app, &admin).await;
    let id = session["data"]["id"].as_i64().expect("an id");
    assert_eq!(session["data"]["status"], "mapped");
    assert_eq!(session["data"]["owner"]["type"], "Team");
    assert_eq!(session["data"]["actor"], json!({"id": admin.id, "type": "User"}));

    app.get(format!("/api/imports/sessions/{id}/mapping"))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_json_path("data.complete", true);
    app.put(format!("/api/imports/sessions/{id}/mapping"))
        .json(json!({"mapping": {"0": "asset_tag", "1": "name", "2": "status"}}))
        .acting_as(&admin)
        .await
        .assert_ok();
    app.post(format!("/api/imports/sessions/{id}/mapping/save"))
        .json(json!({"name": "Default"}))
        .acting_as(&admin)
        .await
        .assert_ok();
    app.get("/api/imports/importers/assets/mappings")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_json_path("data.0.name", "Default");
    app.put(format!("/api/imports/sessions/{id}/mode"))
        .json(json!({"mode": "update"}))
        .acting_as(&admin)
        .await
        .assert_ok();

    app.post(format!("/api/imports/sessions/{id}/preview"))
        .acting_as(&admin)
        .await
        .assert_status(202);
    let preview = app
        .get(format!("/api/imports/sessions/{id}/preview"))
        .acting_as(&admin)
        .await;
    preview.assert_ok();
    assert_eq!(preview.json()["data"]["counts"]["invalid"], 1);
    let rows = app
        .get(format!("/api/imports/sessions/{id}/rows?status=invalid&per_page=5"))
        .acting_as(&admin)
        .await;
    rows.assert_ok();
    assert_eq!(rows.json()["data"][0]["row"], 3);
    assert_eq!(rows.json()["meta"]["per_page"], 5);
    app.get(format!("/api/imports/sessions/{id}/error-report?format=csv"))
        .acting_as(&admin)
        .await
        .assert_ok();

    let committed = app
        .post(format!("/api/imports/sessions/{id}/commit"))
        .acting_as(&admin)
        .await;
    committed.assert_status(202);
    let batch = committed.json()["data"]["id"].as_i64().expect("a batch");
    let shown = app.get(format!("/api/imports/batches/{batch}")).acting_as(&admin).await;
    shown.assert_ok();
    assert_eq!(shown.json()["data"]["summary"]["created"], 1);
    assert_eq!(shown.json()["data"]["can_rollback"], true);

    let records = app
        .get(format!("/api/imports/batches/{batch}/records"))
        .acting_as(&admin)
        .await;
    records.assert_ok();
    assert_eq!(records.json()["data"][0]["record"]["type"], "Asset");
    assert!(!records.text().contains('\\'), "no class names: {}", records.text());

    app.post(format!("/api/imports/batches/{batch}/rollback"))
        .acting_as(&admin)
        .await
        .assert_status(202)
        .assert_json_path("data.rollback.deleted", 1);
    app.get("/api/imports/sessions").acting_as(&admin).await.assert_ok();
    app.delete("/api/imports/importers/assets/mappings/Default")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_json_path("deleted", true);
    app.delete("/api/imports/importers/assets/mappings/Default")
        .acting_as(&admin)
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn another_team_sees_nothing(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    let (_, stranger) = team("Globex").await?;
    let id = upload(&app, &admin).await["data"]["id"].as_i64().expect("an id");

    app.get(format!("/api/imports/sessions/{id}"))
        .acting_as(&stranger)
        .await
        .assert_not_found();
    app.get("/api/imports/batches/999")
        .acting_as(&admin)
        .await
        .assert_not_found();
    app.get("/api/imports/sessions")
        .acting_as(&stranger)
        .await
        .assert_ok()
        .assert_json_count_at("data", 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_member_who_is_not_an_admin_is_refused(app: Application) -> laravel::Result<()> {
    let (team, _) = team("Acme").await?;
    let member = create!(User {
        team_id: Some(team.id),
        name: "Member".to_owned(),
        email: "member@acme.test".to_owned(),
        is_admin: false,
    })
    .await?;
    app.post("/api/imports/importers/assets/sessions")
        .attach("file", csv())
        .acting_as(&member)
        .await
        .assert_forbidden();
    app.get("/api/imports/importers")
        .acting_as(&member)
        .await
        .assert_ok()
        .assert_json_count_at("data", 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn bad_input_is_a_validation_error(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    app.post("/api/imports/importers/assets/sessions")
        .json(json!({}))
        .acting_as(&admin)
        .await
        .assert_status(422);
    app.post("/api/imports/importers/nope/sessions")
        .attach("file", csv())
        .acting_as(&admin)
        .await
        .assert_not_found();
    let id = upload(&app, &admin).await["data"]["id"].as_i64().expect("an id");
    app.put(format!("/api/imports/sessions/{id}/mapping"))
        .json(json!({"mapping": {"0": "nope"}}))
        .acting_as(&admin)
        .await
        .assert_status(422)
        .assert_json_path("message", "The column mapping is not valid.")
        .assert_json_path(
            "errors",
            json!({
                "fields.name": ["The required field \"Name\" is not mapped."],
                "fields.nope": ["There is no field \"nope\"."],
            }),
        );
    app.put(format!("/api/imports/sessions/{id}/mode"))
        .json(json!({"mode": "sideways"}))
        .acting_as(&admin)
        .await
        .assert_status(422);
    app.post(format!("/api/imports/sessions/{id}/commit"))
        .acting_as(&admin)
        .await
        .assert_status(409);
    app.delete(format!("/api/imports/sessions/{id}"))
        .acting_as(&admin)
        .await
        .assert_no_content();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn file_batches_upload_through_the_api(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    let response = app
        .post("/api/imports/importers/documents/file-sessions")
        .attach("files[]", Attachment::from_data(b"one".to_vec(), "one.txt"))
        .attach("files[]", Attachment::from_data(b"two".to_vec(), "two.pdf"))
        .acting_as(&admin)
        .await;
    response.assert_status(201);
    assert_eq!(response.json()["data"]["kind"], "files");
    assert_eq!(response.json()["data"]["data_rows"], 2);
    Ok(())
}

struct Cards;

#[async_trait]
impl RenderReference for Cards {
    async fn render(&self, role: &str, references: &[ModelRef]) -> laravel::Result<Vec<Value>> {
        Ok(references
            .iter()
            .map(|reference| json!({"id": reference.id, "role": role, "name": "Acme"}))
            .collect())
    }
}

#[laravel::test(app = common::create)]
async fn the_reference_renderer_can_be_swapped(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Cards) as Arc<dyn RenderReference>);
    let (team, admin) = team("Acme").await?;
    let session = upload(&app, &admin).await;
    assert_eq!(
        session["data"]["owner"],
        json!({"id": team.id, "role": "imports.owner", "name": "Acme"})
    );
    assert_eq!(session["data"]["actor"]["role"], "imports.actor");
    Ok(())
}

async fn broken() -> laravel::Result<String> {
    Err(ImportsError::InvalidConfiguration("IMPORTS_DISK".to_owned()).into())
}

async fn refused() -> laravel::Result<String> {
    Err(ImportsError::SessionNotFound.into())
}

fn create_with_failures() -> Application {
    common::configure()
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.get("/broken", broken);
                route.get("/refused", refused);
            });
        })
        .create()
}

#[laravel::test(app = create_with_failures)]
async fn a_server_error_is_reported(app: Application) -> laravel::Result<()> {
    // The provider registers no `dont_report`: a 500-class package error reaches the host's reporter.
    app.get("/broken")
        .await
        .assert_server_error()
        .assert_reported::<ImportsError>();
    app.get("/refused").await.assert_not_found();
    // The API itself still serves: the routes the test app adds sit beside the package's own.
    let (_, admin) = team("Acme").await?;
    app.get("/api/imports/importers").acting_as(&admin).await.assert_ok();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_source_and_column_mappings_change_over_the_api(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    let id = upload(&app, &admin).await["data"]["id"].as_i64().expect("an id");
    app.patch(format!("/api/imports/sessions/{id}/source"))
        .json(json!({"delimiter": ",", "header_row": 1, "sheet_index": 1}))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_json_path("data.status", "mapped")
        .assert_json_path("data.delimiter", ",");
    app.patch(format!("/api/imports/sessions/{id}/source"))
        .json(json!({"delimiter": "#"}))
        .acting_as(&admin)
        .await
        .assert_status(422);

    app.put(format!("/api/imports/sessions/{id}/mapping"))
        .json(json!({"columns": [{"column": 0, "field": "asset_tag"}, {"column": "1", "field": "name"}, {"column": 2, "field": ""}]}))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_json_path("data.mapping.1", json!({"column": 1, "field": "name"}));
    let long = "x".repeat(65);
    app.put(format!("/api/imports/sessions/{id}/mapping"))
        .json(json!({"columns": [{"column": "nope", "field": "name"}, {"column": 1, "field": long}]}))
        .acting_as(&admin)
        .await
        .assert_status(422)
        .assert_json_path(
            "errors",
            json!({
                "columns.0.column": ["The columns.0.column field is required."],
                "columns.1.field": ["The columns.1.field field must not be greater than 64 characters."],
            }),
        );
    app.put(format!("/api/imports/sessions/{id}/mapping"))
        .json(json!({"mapping": {"Name": long}}))
        .acting_as(&admin)
        .await
        .assert_status(422);
    app.put(format!("/api/imports/sessions/{id}/mapping"))
        .json(json!({"mapping": {"Asset tag": "asset_tag", "01": null, "1": "name"}}))
        .acting_as(&admin)
        .await
        .assert_ok();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn batches_cancel_and_resume_over_the_api(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    let id = upload(&app, &admin).await["data"]["id"].as_i64().expect("an id");
    app.post(format!("/api/imports/sessions/{id}/preview"))
        .acting_as(&admin)
        .await
        .assert_status(202);
    let batch = app
        .post(format!("/api/imports/sessions/{id}/commit"))
        .acting_as(&admin)
        .await
        .json()["data"]["id"]
        .clone();
    // A finished batch can neither be cancelled into another state nor resumed.
    app.post(format!("/api/imports/batches/{batch}/resume"))
        .acting_as(&admin)
        .await
        .assert_status(409);
    let cancelled = app
        .post(format!("/api/imports/batches/{batch}/cancel"))
        .acting_as(&admin)
        .await;
    assert!(matches!(cancelled.status().as_u16(), 202 | 409), "{}", cancelled.text());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_huge_rows_page_answers_an_empty_page(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    let template = app
        .get("/api/imports/importers/assets/template?format=csv")
        .acting_as(&admin)
        .await;
    template.assert_ok();
    let file = format!("{}AST-9,Laptop,active\nAST-10,Phone,active\n", template.text());
    let uploaded = app
        .post("/api/imports/importers/assets/sessions")
        .attach("file", Attachment::from_data(file.into_bytes(), "assets.csv"))
        .acting_as(&admin)
        .await;
    uploaded.assert_status(201);
    let id = uploaded.json()["data"]["id"].as_i64().expect("an id");
    app.post(format!("/api/imports/sessions/{id}/preview"))
        .acting_as(&admin)
        .await
        .assert_status(202);
    let preview = app
        .get(format!("/api/imports/sessions/{id}/preview"))
        .acting_as(&admin)
        .await;
    assert!(
        preview.json()["data"]["counts"]["template_rows"].as_i64() > Some(0),
        "{}",
        preview.text()
    );
    for status in ["all", "creates"] {
        let rows = app
            .get(format!(
                "/api/imports/sessions/{id}/rows?status={status}&page=18446744073709551615"
            ))
            .acting_as(&admin)
            .await;
        rows.assert_ok();
        assert_eq!(rows.json()["data"], json!([]), "{status}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_unknown_session_status_is_a_validation_error(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    let response = app
        .get("/api/imports/sessions?status[]=mapped&status[]=bogus")
        .header("Accept", "application/json")
        .acting_as(&admin)
        .await;
    response.assert_status(422);
    assert!(response.json()["errors"]["status.1"].is_array(), "{}", response.text());
    app.get("/api/imports/sessions?status[]=mapped")
        .acting_as(&admin)
        .await
        .assert_ok();
    Ok(())
}

// The host gives the API a way to find the user (here a session, as the `web` group starts one).
fn create_with_sessions() -> Application {
    common::configure()
        .with_middleware(|middleware, _| {
            middleware.append(laravel::session::StartSession);
        })
        .create()
}

#[laravel::test(app = create_with_sessions)]
async fn a_guest_is_unauthenticated(app: Application) -> laravel::Result<()> {
    app.get("/api/imports/importers").await.assert_status(401);
    app.post("/api/imports/importers/assets/sessions")
        .attach("file", csv())
        .await
        .assert_status(401);
    Ok(())
}

fn create_limited() -> Application {
    common::configure().with_env("IMPORTS_UPLOAD_LIMIT", "1").create()
}

#[laravel::test(app = create_limited)]
async fn the_upload_limit_comes_from_config(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    upload(&app, &admin).await;
    app.post("/api/imports/importers/assets/sessions")
        .attach("file", csv())
        .acting_as(&admin)
        .await
        .assert_status(429);
    Ok(())
}

fn create_unlimited() -> Application {
    common::configure().with_env("IMPORTS_UPLOAD_LIMIT", "0").create()
}

#[laravel::test(app = create_unlimited)]
async fn an_upload_limit_of_zero_never_throttles(app: Application) -> laravel::Result<()> {
    let (_, admin) = team("Acme").await?;
    for _ in 0..12 {
        upload(&app, &admin).await;
    }
    Ok(())
}
