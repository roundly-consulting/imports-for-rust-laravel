//! The PHP twin's contract fixtures: the schema. The readers, writers and value helpers are
//! checked against the other fixtures from inside the crate (`src/goldens.rs`).

// The PHP fixtures are integer-keyed: these run in the bigint build only.
#![cfg(all(user_keys = "bigint", record_keys = "bigint", primary_ids = "bigint"))]

mod common;

use laravel::testing::prelude::*;

#[laravel::test(app = common::create)]
async fn the_schema_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    // The golden is the PHP twin's SQLite schema; the PostgreSQL leg checks behaviour only.
    if laravel::db::default_connection()?.driver() != laravel::db::Driver::Sqlite {
        return Ok(());
    }
    testing_for_rust_laravel::schema::assert_matches_golden(
        common::DIR,
        "contract/schema.sqlite.json",
        &[
            "import_sessions",
            "import_batches",
            "import_row_results",
            "imported_records",
        ],
    )
    .await
}

/// The JSON API's responses for the PHP twin's fixed flow (`tests/Http/ResourcesContractTest.php`).
#[laravel::test(app = common::create)]
async fn the_api_responses_match_the_php_twin(app: Application) -> laravel::Result<()> {
    app.travel_to(
        "2026-01-15T10:00:00Z"
            .parse::<laravel::time::Timestamp>()
            .expect("a time"),
    );
    let (team, admin) = common::team("Acme").await?;
    laravel::model::create!(common::Asset {
        team_id: team.id,
        asset_tag: Some("AST-0001".to_owned()),
        name: "Old laptop".to_owned(),
        status: "active".to_owned(),
        insured: false,
    })
    .await?;
    let csv = "Asset tag,Name,Status,Purchased on\nAST-0001,New laptop,active,2026-01-10\nAST-0002,,active,\nAST-0003,Monitor,retired,2026-01-12\n";

    let mut responses = serde_json::Map::new();
    let upload = app
        .post("/api/imports/importers/assets/sessions")
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(csv.as_bytes().to_vec(), "assets.csv"),
        )
        .form([("mode", "update")])
        .acting_as(&admin)
        .await;
    upload.assert_status(201);
    let id = upload.json()["data"]["id"].as_i64().expect("an id");
    responses.insert("upload".into(), upload.json());
    let get = async |url: String| {
        let response = app.get(url).acting_as(&admin).await;
        response.assert_ok();
        response.json()
    };
    let post = async |url: String| {
        let response = app.post(url).acting_as(&admin).await;
        response.assert_status(202);
        response.json()
    };
    responses.insert(
        "suggestion".into(),
        get(format!("/api/imports/sessions/{id}/mapping")).await,
    );
    responses.insert(
        "preview_run".into(),
        post(format!("/api/imports/sessions/{id}/preview")).await,
    );
    responses.insert(
        "preview".into(),
        get(format!("/api/imports/sessions/{id}/preview")).await,
    );
    responses.insert(
        "rows".into(),
        get(format!("/api/imports/sessions/{id}/rows?per_page=10")).await["data"].clone(),
    );
    let batch = post(format!("/api/imports/sessions/{id}/commit")).await["data"]["id"].clone();
    responses.insert("batch".into(), get(format!("/api/imports/batches/{batch}")).await);
    responses.insert(
        "records".into(),
        get(format!("/api/imports/batches/{batch}/records")).await["data"].clone(),
    );
    responses.insert(
        "rollback".into(),
        post(format!("/api/imports/batches/{batch}/rollback")).await,
    );
    responses.insert("session".into(), get(format!("/api/imports/sessions/{id}")).await);

    let responses = serde_json::Value::Object(responses);
    testing_for_rust_laravel::json::assert_no_class_names(&responses);
    testing_for_rust_laravel::goldens::assert_json_matches(common::DIR, "contract/resources.json", &responses);
    Ok(())
}
