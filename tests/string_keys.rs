//! UUID and ULID keys (the `uuid-keys` / `ulid-keys` features for owners and actors, the
//! `*-record-keys` features for imported records, `uuid-ids` / `ulid-ids` for the package tables):
//! rows store the keys as PHP does, a key of another type or spelling is refused with the PHP
//! twin's key-type error, and the key-type settings must name the built types. The rest of the
//! suite runs in these builds too, on a workbench keyed the same way.

#![cfg(any(not(user_keys = "bigint"), not(record_keys = "bigint"), not(primary_ids = "bigint")))]
// Each test needs one axis; the imports serve whichever runs.
#![allow(unused_imports)]

mod common;

use common::{Asset, r, team};
use imports_for_rust_laravel::models::{ImportSession, ImportedRecord};
use imports_for_rust_laravel::{
    CellValue, CsvOptions, HasImportSource, ImportsError, ModelRef, SpreadsheetFactory, host_key_type, imports,
    primary_key_type, record_key_type,
};
use laravel::testing::prelude::*;

/// The other case of a key: upper case for the lower-case UUID or ULID PHP stores.
fn respelled(key: &str) -> String {
    if key.chars().any(|c| c.is_ascii_lowercase()) {
        key.to_uppercase()
    } else {
        key.to_lowercase()
    }
}

/// A key in mixed case: its first letter upper-cased. Laravel Rust 0.4 parses a mixed-case ULID, so
/// this pins that the package still refuses it.
fn mixed(key: &str) -> String {
    let mut done = false;
    key.chars()
        .map(|c| {
            if !done && c.is_ascii_lowercase() {
                done = true;
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

async fn boot_error(envs: &[(&'static str, &str)]) -> String {
    let envs: Vec<(&str, String)> = envs.iter().map(|(key, value)| (*key, (*value).to_owned())).collect();
    common::configure()
        .with_envs(envs)
        .create()
        .boot()
        .await
        .err()
        .map_or_else(String::new, |error| error.to_string())
}

fn assets_csv() -> laravel::Result<imports_for_rust_laravel::data::ImportSource> {
    let file = SpreadsheetFactory::csv(
        &["Asset tag", "Name"],
        &[
            vec![CellValue::from("AST-1"), CellValue::from("Laptop")],
            vec![CellValue::from("AST-2"), CellValue::from("Phone")],
        ],
        &CsvOptions::default(),
    )?;
    Ok(file.source())
}

#[cfg(not(user_keys = "bigint"))]
#[laravel::test(app = common::create)]
async fn string_keyed_owners_are_stored_by_their_keys(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner.upload("assets", assets_csv()?).await?;
    let stored = ImportSession::query().find(session.id()).await?.expect("the session");
    assert_eq!(stored.owner_id, team.id);
    assert_eq!(stored.actor_id, Some(admin.id));
    // The column holds the key as PHP writes it: UUIDs and ULIDs lower case.
    let column: Option<String> = laravel::db::table("import_sessions")
        .value::<String>(laravel::db::col("owner_id"))
        .await?;
    assert_eq!(column, Some(team.id.to_string().to_lowercase()));
    assert_eq!(owner.sessions(None, &[]).await?.count().await?, 1);
    Ok(())
}

#[cfg(not(user_keys = "bigint"))]
#[laravel::test(app = common::create)]
async fn an_owner_or_actor_of_another_key_type_is_refused(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    for owner in [
        ModelRef::new("Team", 5),
        ModelRef::new("Team", respelled(&team.id.to_string())),
        ModelRef::new("Team", mixed(&team.id.to_string())),
        ModelRef::new("Team", format!(" {}", team.id)),
    ] {
        let error = imports()
            .await?
            .for_owner(owner.clone())
            .by(Some(r(&admin)))
            .upload("assets", assets_csv()?)
            .await
            .err()
            .unwrap_or_else(|| panic!("{owner:?} was accepted"));
        let ImportsError::InvalidConfiguration(message) = &error else {
            panic!("{owner:?}: {error:?}");
        };
        assert_eq!(
            message,
            &format!(
                "The Team key does not match configuration value [imports.key_type] ({}). Set [imports.key_type] to the key type of Team.",
                host_key_type()
            )
        );
    }
    let error = imports()
        .await?
        .for_owner(r(&team))
        .by(Some(ModelRef::new("User", 7)))
        .upload("assets", assets_csv()?)
        .await
        .err();
    assert!(
        matches!(&error, Some(ImportsError::InvalidConfiguration(message)) if message.contains("The User key")),
        "{error:?}"
    );
    assert_eq!(ImportSession::query().count().await?, 0, "nothing was written");
    Ok(())
}

#[cfg(not(record_keys = "bigint"))]
#[laravel::test(app = common::create)]
async fn the_ledger_keeps_string_record_keys(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let batch = owner
        .upload("assets", assets_csv()?)
        .await?
        .preview(None)
        .await?
        .commit()
        .await?;
    let mut assets = Asset::query().get().await?;
    assets.sort_by_key(|asset| asset.asset_tag.clone());
    assert_eq!(assets.len(), 2);
    let mut ledger: Vec<_> = ImportedRecord::query()
        .get()
        .await?
        .into_iter()
        .map(|row| row.record_id)
        .collect();
    ledger.sort_by_key(ToString::to_string);
    let mut expected: Vec<_> = assets.iter().map(|asset| asset.id).collect();
    expected.sort_by_key(ToString::to_string);
    assert_eq!(ledger, expected);
    assert!(assets[0].was_imported().await?);
    assert_eq!(batch.records(None).await?.count().await?, 2);
    batch.rollback().await?;
    assert_eq!(Asset::query().filter(Asset::deleted_at.is_null()).count().await?, 0);
    Ok(())
}

#[cfg(not(primary_ids = "bigint"))]
#[laravel::test(app = common::create)]
async fn package_rows_are_keyed_by_the_built_type(app: Application) -> laravel::Result<()> {
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner.upload("assets", assets_csv()?).await?;
    let id = session.id().to_string();
    assert_eq!(primary_key_type(), if id.contains('-') { "uuid" } else { "ulid" });
    let user = common::User::query().find(admin.id).await?.expect("the admin");
    app.get(format!("/api/imports/sessions/{id}"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("data.id", id.as_str());
    // Another spelling of the key, or an integer, names no session.
    for other in [respelled(&id), mixed(&id), "1".to_owned()] {
        app.get(format!("/api/imports/sessions/{other}"))
            .acting_as(&user)
            .await
            .assert_not_found();
    }
    assert!(matches!(
        owner.session(&respelled(&id)).await.err(),
        Some(ImportsError::SessionNotFound)
    ));
    assert!(matches!(
        owner.session(&mixed(&id)).await.err(),
        Some(ImportsError::SessionNotFound)
    ));
    assert!(owner.session(&id).await.is_ok());
    Ok(())
}

#[laravel::test]
async fn the_key_type_settings_must_name_the_built_types() {
    let other = |built: &str| if built == "uuid" { "ulid" } else { "uuid" };
    for (key, built, axis) in [
        ("IMPORTS_KEY_TYPE", host_key_type(), "keys"),
        ("IMPORTS_RECORD_KEY_TYPE", record_key_type(), "record-keys"),
        ("IMPORTS_PRIMARY_KEY_TYPE", primary_key_type(), "ids"),
    ] {
        let wrong = other(built);
        let error = boot_error(&[(key, wrong)]).await;
        assert!(error.contains(&format!("[{key}]")), "{key}: {error}");
        assert!(error.contains(&format!("\"{built}\"")), "{key}: {error}");
        assert!(error.contains(&format!("`{wrong}-{axis}`")), "{key}: {error}");
        let error = boot_error(&[(key, "uiid")]).await;
        assert!(error.contains("one of bigint, uuid or ulid"), "{key}: {error}");
        // Any case and surrounding blanks name the same type (PHP `KeyType::fromConfig`).
        let spelled = format!("  {}  ", built.to_uppercase());
        assert_eq!(boot_error(&[(key, &spelled)]).await, "", "{key}={spelled:?}");
    }
    // A blank record setting follows the owners': fine exactly when the build agrees.
    let error = boot_error(&[("IMPORTS_RECORD_KEY_TYPE", "")]).await;
    assert_eq!(error.is_empty(), record_key_type() == host_key_type(), "{error}");
}

/// Q28: ULID package keys bind lower case, as PHP's `HasUlids` stores them, so each keyset walk over
/// sessions PHP wrote moves past every page.
#[cfg(primary_ids = "ulid")]
mod lower_case_ulids {
    use super::*;
    use imports_for_rust_laravel::SessionStatus;
    use laravel::db::{self, col, values};
    use std::time::Duration;

    /// 201 sessions (one page and a row), re-keyed in lower case, with `columns` set on each.
    async fn sessions(columns: db::Values) -> laravel::Result<()> {
        let (team, _) = team("Acme").await?;
        for _ in 0..201 {
            let session = ImportSession::factory()
                .owner(&r(&team))
                .status(SessionStatus::Uploaded)
                .create()
                .await?;
            db::table("import_sessions")
                .filter(col("id").eq(session.id))
                .update(values! { id: session.id.to_string().to_ascii_lowercase() })
                .await?;
        }
        db::table("import_sessions").update(columns).await?;
        Ok(())
    }

    async fn walks<T: std::fmt::Debug>(
        walk: impl std::future::Future<Output = Result<T, ImportsError>>,
    ) -> laravel::Result<()> {
        let walked = tokio::time::timeout(Duration::from_secs(30), walk).await;
        let Ok(walked) = walked else {
            panic!("it repeated a page forever");
        };
        if let Err(error) = walked {
            panic!("the walk must finish, got {error}");
        }
        Ok(())
    }

    fn create_with_history() -> Application {
        common::configure()
            .with_env("IMPORTS_HISTORY_RETENTION", "P1D")
            .create()
    }

    #[laravel::test(app = common::create)]
    async fn the_sweep_walks_every_page(app: Application) -> laravel::Result<()> {
        sessions(values! { file_size: 0 }).await?;
        app.travel(3.days());
        walks(async { imports().await?.sweep().await }).await
    }

    #[laravel::test(app = common::create)]
    async fn pruning_files_walks_every_page(app: Application) -> laravel::Result<()> {
        sessions(values! { file_size: 0 }).await?;
        app.travel(31.days());
        walks(async { imports().await?.prune().await }).await
    }

    #[laravel::test(app = create_with_history)]
    async fn pruning_history_walks_every_page(app: Application) -> laravel::Result<()> {
        sessions(values! { file_pruned_at: laravel::now().timestamp() }).await?;
        app.travel(2.days());
        walks(async { imports().await?.prune().await }).await
    }
}
