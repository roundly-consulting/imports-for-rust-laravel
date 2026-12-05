//! Saved mappings through the owner handle: save, recognise, list, refuse and delete.

mod common;

use common::{r, team};
use imports_for_rust_laravel::{CellValue, CsvOptions, ImportsError, SavedMappingProblem, SpreadsheetFactory, imports};
use laravel::testing::prelude::*;

fn file(header: &[&str]) -> imports_for_rust_laravel::data::UploadedFile {
    let row: Vec<CellValue> = header.iter().map(|_| CellValue::from("x")).collect();
    SpreadsheetFactory::csv(header, &[row], &CsvOptions::default()).expect("a csv")
}

#[laravel::test(app = common::create)]
async fn a_saved_mapping_is_recognised_by_its_headers(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mappings = owner.mappings("assets");
    let saved = mappings
        .save(" Finance ", [("Inv. no", "asset_tag"), ("Popis", "name")])
        .await?;
    assert_eq!(saved.name, "Finance");
    // Headers that normalise alike keep the last field, where the first one stood.
    mappings
        .save(
            "Alike",
            [
                ("Inv. no", "asset_tag"),
                ("Popis", "name"),
                ("inv. NO", "serial_number"),
            ],
        )
        .await?;
    assert_eq!(mappings.all().await?.len(), 2);
    assert!(mappings.delete("Alike").await?);
    assert!(mappings.find("Finance").await?.is_some());
    assert!(mappings.find("Nope").await?.is_none());

    let session = owner.upload("assets", file(&["Inv. no", "Popis"]).source()).await?;
    let suggestion = session.suggest_mapping().await?;
    assert_eq!(suggestion.saved_mapping.as_deref(), Some("Finance"), "{suggestion:?}");
    assert!(suggestion.is_complete());

    for (name, columns, problem) in [
        ("", vec![("A", "name")], SavedMappingProblem::InvalidName),
        (
            "Bad",
            vec![("A", "nope")],
            SavedMappingProblem::UnknownField("nope".to_owned()),
        ),
        (
            "Twice",
            vec![("A", "name"), ("B", "name")],
            SavedMappingProblem::FieldTwice("name".to_owned()),
        ),
        ("Empty", vec![], SavedMappingProblem::Empty),
    ] {
        let error = mappings.save(name, columns).await.expect_err("refused");
        assert!(
            matches!(&error, ImportsError::InvalidSavedMapping(found) if *found == problem),
            "{name}: {error:?}"
        );
    }

    assert!(mappings.delete("Finance").await?);
    assert!(!mappings.delete("Finance").await?);
    assert_eq!(mappings.all().await?.len(), 0);
    Ok(())
}

fn create_capped() -> Application {
    common::configure()
        .with_env("IMPORTS_MAPPINGS_MAX_PER_IMPORTER", "1")
        .create()
}

#[laravel::test(app = create_capped)]
async fn the_cap_on_saved_mappings_holds(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let mappings = imports()
        .await?
        .for_owner(r(&team))
        .by(Some(r(&admin)))
        .mappings("assets");
    mappings.save("One", [("A", "name")]).await?;
    // Saving under the same name again replaces it.
    mappings.save("One", [("B", "name")]).await?;
    let error = mappings.save("Two", [("A", "name")]).await.expect_err("over the cap");
    assert!(
        matches!(error, ImportsError::TooManySavedMappings { limit: 1 }),
        "{error:?}"
    );
    Ok(())
}

fn create_disabled() -> Application {
    common::configure()
        .with_env("IMPORTS_MAPPINGS_ENABLED", "false")
        .create()
}

#[laravel::test(app = create_disabled)]
async fn saved_mappings_can_be_switched_off(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let mappings = imports()
        .await?
        .for_owner(r(&team))
        .by(Some(r(&admin)))
        .mappings("assets");
    let error = mappings.save("One", [("A", "name")]).await.expect_err("switched off");
    assert!(
        matches!(error, ImportsError::InvalidSavedMapping(SavedMappingProblem::Disabled)),
        "{error:?}"
    );
    Ok(())
}
