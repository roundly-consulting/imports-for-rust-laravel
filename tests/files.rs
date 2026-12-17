//! File batches: each uploaded file (or ZIP entry) becomes one record.

mod common;

use common::{Document, r, team};
use imports_for_rust_laravel::data::UploadedFile;
use imports_for_rust_laravel::{BatchStatus, ImportsError, SessionStatus, SpreadsheetFactory, imports};
use laravel::testing::prelude::*;

fn is_upper_ulid(text: &str) -> bool {
    text.len() == 26
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (byte.is_ascii_uppercase() && !b"ILOU".contains(&byte)))
}

#[test]
fn factory_files_are_named_after_an_upper_case_ulid() {
    // PHP's SpreadsheetFactory names its temp files after `Str::ulid()` (upper case).
    let file = SpreadsheetFactory::file("contract.pdf", b"%PDF-1.4").expect("a file");
    let stem = file.path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    assert!(is_upper_ulid(stem), "{}", file.path.display());
    let _ = std::fs::remove_file(&file.path);
}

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
    // `store_on` names the copy after an upper-case ULID, as PHP's `Str::ulid()` prints it.
    for document in &documents {
        let stem = document
            .path
            .strip_prefix("imported/")
            .and_then(|name| name.split('.').next())
            .unwrap_or_default();
        assert!(is_upper_ulid(stem), "{}", document.path);
    }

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

/// The documents importer, but its duplicate check moves the session on to `committing`, like a
/// commit racing the preview between its read and its final write.
struct RacingDocuments;

#[imports_for_rust_laravel::async_trait]
impl imports_for_rust_laravel::FileImporter for RacingDocuments {
    fn key(&self) -> String {
        "racing".to_owned()
    }

    fn ownership(&self) -> imports_for_rust_laravel::Ownership {
        common::DocumentsImporter.ownership()
    }

    async fn authorize(
        &self,
        actor: Option<&imports_for_rust_laravel::ModelRef>,
        owner: &imports_for_rust_laravel::ModelRef,
        operation: imports_for_rust_laravel::ImportOperation,
    ) -> bool {
        common::DocumentsImporter.authorize(actor, owner, operation).await
    }

    fn target(&self) -> imports_for_rust_laravel::ImportTarget {
        common::DocumentsImporter.target()
    }

    fn accepts(&self) -> imports_for_rust_laravel::FileRules {
        common::DocumentsImporter.accepts()
    }

    async fn create(
        &self,
        file: &imports_for_rust_laravel::ImportFile,
        context: &imports_for_rust_laravel::ImportContext,
    ) -> Result<imports_for_rust_laravel::RecordWrite, ImportsError> {
        common::DocumentsImporter.create(file, context).await
    }

    fn duplicate_check(&self) -> imports_for_rust_laravel::FileDuplicates {
        imports_for_rust_laravel::FileDuplicates::Using(std::sync::Arc::new(|_, _| {
            Box::pin(async {
                laravel::db::table("import_sessions")
                    .filter(laravel::db::col("importer").eq("racing"))
                    .update(laravel::db::values! { status: "committing" })
                    .await?;
                Ok(None)
            })
        }))
    }
}

fn create_racing() -> Application {
    common::configure_with(common::provider().file_importer(RacingDocuments)).create()
}

#[laravel::test(app = create_racing)]
async fn a_file_preview_never_overwrites_a_session_a_commit_took(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload_files("racing", files(), None).await?;
    let error = session
        .clone()
        .preview(None)
        .await
        .expect_err("the commit took the session");
    assert_eq!(error.http_status(), 409, "{error}");
    assert_eq!(session.status().await?, SessionStatus::Committing);
    Ok(())
}
