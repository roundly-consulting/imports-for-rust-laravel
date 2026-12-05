//! The console commands, and the boot-time checks of the configuration.

mod common;

use common::{r, team};
use imports_for_rust_laravel::{CellValue, CsvOptions, SpreadsheetFactory, imports};
use laravel::testing::prelude::*;

#[laravel::test(app = common::create)]
async fn the_doctor_passes_on_a_healthy_app(app: Application) {
    app.command("imports:doctor")
        .await
        .assert_successful()
        .assert_error_output_contains("importers");
}

#[laravel::test(app = common::create)]
async fn importers_lists_both_kinds(app: Application) {
    app.command("imports:importers")
        .await
        .assert_successful()
        .assert_output_contains("assets")
        .assert_output_contains("name*")
        .assert_output_contains("documents")
        .assert_output_contains("pdf, docx, txt, zip");
}

#[laravel::test(app = common::create)]
async fn install_prints_the_setup(app: Application) {
    app.command("imports:install")
        .await
        .assert_successful()
        .assert_output_contains("laravel migrate")
        .assert_output_contains("imports:sweep");
}

#[laravel::test(app = common::create)]
async fn prune_and_sweep_report_what_they_did(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let file = SpreadsheetFactory::csv(
        &["Asset tag", "Name"],
        &[vec![CellValue::from("AST-1"), CellValue::from("Laptop")]],
        &CsvOptions::default(),
    )?;
    imports()
        .await?
        .for_owner(r(&team))
        .by(Some(r(&admin)))
        .upload("assets", file.source())
        .await?;
    // Two days later the unfinished session has expired.
    app.travel(3.days());
    app.command("imports:sweep")
        .await
        .assert_successful()
        .assert_error_output_contains("Expired 1 session(s)");
    app.command("imports:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Pruned");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn template_writes_the_file(app: Application) {
    let directory = std::env::temp_dir().join(format!("imports-template-{}", laravel::str::ulid()));
    std::fs::create_dir_all(&directory).expect("a directory");
    let target = directory.join("assets.csv");
    app.command(&format!(
        "imports:template assets --format=csv --locale=sk --output={}",
        target.display()
    ))
    .await
    .assert_successful();
    let written = std::fs::read_to_string(&target).expect("the template");
    assert!(written.starts_with("\u{feff}\"Inventárne číslo\";"), "{written}");
    app.command("imports:template assets --format=pdf")
        .await
        .assert_failed();
    app.command("imports:template nope").await.assert_failed();
    let _ = std::fs::remove_dir_all(directory);
}

/// Boots an app with `name=value` and returns the boot error's message.
async fn refused(name: &'static str, value: &'static str) -> String {
    let app = common::configure().with_envs([(name, value)]).create();
    match app.boot().await {
        Ok(()) => panic!("{name}={value} booted"),
        Err(error) => error.to_string(),
    }
}

#[tokio::test]
async fn boot_refuses_a_bad_configuration() {
    for (key, value) in [
        ("IMPORTS_KEY_TYPE", "string"),
        ("IMPORTS_ROUTES", "maybe"),
        ("IMPORTS_RETENTION", "a while"),
        ("IMPORTS_DATE_FORMATS", "|"),
    ] {
        let message = refused(key, value).await;
        assert!(message.contains(key), "{key}: {message}");
    }
}

fn create_unhealthy() -> Application {
    common::configure_with(imports_for_rust_laravel::ImportsServiceProvider::default())
        .with_envs([
            ("IMPORTS_DISK", "public"),
            ("IMPORTS_RETENTION", "P1D"),
            ("IMPORTS_QUEUE_CONNECTION", "sync"),
            ("IMPORTS_MAPPINGS_ENABLED", "false"),
            ("IMPORTS_LOCK_STORE", "memory"),
        ])
        .create()
}

#[laravel::test(app = create_unhealthy)]
async fn the_doctor_names_every_problem(app: Application) -> laravel::Result<()> {
    laravel::db::default_connection()?.schema().drop("job_batches").await?;
    laravel::db::default_connection()?
        .schema()
        .drop("import_row_results")
        .await?;
    laravel::db::default_connection()?
        .schema()
        .drop("imported_records")
        .await?;
    laravel::db::default_connection()?
        .schema()
        .drop("import_batches")
        .await?;
    laravel::db::default_connection()?
        .schema()
        .drop("import_sessions")
        .await?;
    app.command("imports:doctor")
        .await
        .assert_failed()
        .assert_error_output_contains("No importers are registered")
        .assert_error_output_contains("table is missing")
        .assert_error_output_contains("sync driver")
        .assert_error_output_contains("is public")
        .assert_error_output_contains("shorter than IMPORTS_UNDO_WINDOW")
        .assert_error_output_contains("not shared between servers")
        .assert_error_output_contains("Saved mappings are switched off")
        .assert_error_output_contains("The imports tables are missing");
    Ok(())
}

fn create_inline() -> Application {
    common::configure().with_env("IMPORTS_QUEUE_ENABLED", "false").create()
}

#[laravel::test(app = create_inline)]
async fn the_doctor_reports_an_inline_queue(app: Application) {
    app.command("imports:doctor")
        .await
        .assert_successful()
        .assert_error_output_contains("switched off: everything runs inline");
}

// The two lines `imports:install` prints, exactly as a host pastes them: they must compile.
fn create_scheduled() -> Application {
    common::configure()
        .with_schedule(|schedule, _| {
            schedule
                .command("imports:sweep")
                .every_five_minutes()
                .without_overlapping()
                .on_one_runner();
            schedule.command("imports:prune").daily().on_one_runner();
        })
        .create()
}

#[laravel::test(app = create_scheduled)]
async fn install_prints_a_schedule_that_compiles(app: Application) {
    app.command("imports:install")
        .await
        .assert_successful()
        .assert_output_contains("with_schedule(|schedule, _| {")
        .assert_output_contains(
            "schedule.command(\"imports:sweep\").every_five_minutes().without_overlapping().on_one_runner();",
        )
        .assert_output_contains("schedule.command(\"imports:prune\").daily().on_one_runner();");
}
