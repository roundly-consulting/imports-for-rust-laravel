//! File batches: each uploaded file (or ZIP entry) becomes one record.

mod common;

use common::{Document, r, team};
use imports_for_rust_laravel::data::UploadedFile;
use imports_for_rust_laravel::{BatchStatus, ImportsError, SessionStatus, SpreadsheetFactory, imports};
use laravel::testing::prelude::*;

fn files() -> Vec<UploadedFile> {
    vec![
        SpreadsheetFactory::file("contract.pdf", b"%PDF-1.4 contract").expect("a file"),
        SpreadsheetFactory::zip(&[("notes/a.txt", b"alpha"), ("b.txt", b"beta")], "bundle.zip").expect("a zip"),
    ]
}

#[laravel::test(app = common::create)]
async fn files_and_zip_entries_become_documents(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload_files("documents", files(), None).await?;
    assert_eq!(session.status().await?, SessionStatus::Mapped);
    let mut session = session.preview(None).await?;
    assert_eq!(session.counts().await?.valid, 3);
    let mut batch = session.commit().await?;
    assert_eq!(batch.status().await?, BatchStatus::Completed);
    assert_eq!(batch.summary().await?.created, 3);
    let documents = Document::query().filter(Document::team_id.eq(team.id)).get().await?;
    let mut names: Vec<&str> = documents.iter().map(|document| document.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["a.txt", "b.txt", "contract.pdf"]);

    // The same files again are duplicates of the first batch (the ledger check).
    let mut again = owner
        .upload_files("documents", files(), None)
        .await?
        .preview(None)
        .await?;
    assert_eq!(again.counts().await?.duplicates, 3);

    let mut batch = batch.rollback().await?;
    assert!(batch.is_rolled_back().await?);
    assert_eq!(Document::query().count().await?, 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_file_of_another_type_is_refused(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner
        .upload_files(
            "documents",
            vec![
                SpreadsheetFactory::file("setup.exe", b"MZ").expect("a file"),
                SpreadsheetFactory::file("ok.txt", b"fine").expect("a file"),
            ],
            None,
        )
        .await?
        .preview(None)
        .await?;
    let counts = session.counts().await?;
    assert_eq!((counts.valid, counts.invalid), (1, 1));

    let error = owner
        .upload_files("assets", files(), None)
        .await
        .expect_err("a rows importer");
    assert!(
        matches!(
            error,
            ImportsError::UnknownImporter { .. } | ImportsError::FileRejected(_)
        ),
        "{error:?}"
    );
    Ok(())
}
