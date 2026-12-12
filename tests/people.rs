//! The kitchen-sink importer: every field type, rule kind, duplicate mode and undo hook.

mod common;

use common::{Invitation, r, team};
use imports_for_rust_laravel::data::RowFilter;
use imports_for_rust_laravel::{
    CellValue, CsvOptions, DuplicateMode, RowStatus, SpreadsheetFactory, TemplateFormat, imports,
};
use laravel::model::{create, update};
use laravel::testing::prelude::*;

const HEADER: [&str; 11] = [
    "Email",
    "First name",
    "Priezvisko",
    "Role",
    "Age",
    "Score",
    "Born on",
    "Active",
    "Joined at",
    "Note",
    "Invited by",
];

fn row(cells: [&str; 11]) -> Vec<CellValue> {
    cells.iter().map(|cell| CellValue::from(*cell)).collect()
}

fn rows() -> Vec<Vec<CellValue>> {
    vec![
        row([
            "jane@example.com",
            " Jane ",
            "Doe",
            "admin",
            "30",
            "4.5",
            "15/01/1990",
            "ja",
            "2026-01-15 10:00",
            "ok",
            "ADMIN@acme.test",
        ]),
        row(["JANE@example.com", "Jane", "Doe", "member", "", "", "", "", "", "", ""]),
        row(["not-an-email", "", "", "", "", "", "", "", "", "", ""]),
        row(["bob@example.com", "B o b", "", "", "", "", "", "", "", "", ""]),
        row(["kid@example.com", "Kid", "", "viewer", "10", "", "", "", "", "", ""]),
        row(["old@example.com", "", "", "owner", "", "", "", "", "", "", ""]),
        row(["x@example.com", "", "", "", "", "", "", "", "", "banned word", ""]),
        row(["existing@example.com", "", "", "viewer", "", "", "", "nein", "", "", ""]),
        row([
            "y@example.com",
            "",
            "",
            "",
            "",
            "",
            "1990-01-15",
            "",
            "",
            "",
            "nobody@acme.test",
        ]),
        row(["z@example.com", "", "", "", "", "abc", "", "maybe", "", "", ""]),
    ]
}

async fn existing(team: imports_for_rust_laravel::HostKey) -> laravel::Result<Invitation> {
    create!(Invitation {
        team_id: team,
        email: "Existing@example.com".to_owned(),
        role: "member".to_owned(),
        status: "pending".to_owned(),
        active: false,
    })
    .await
}

// One flow through every rule and row filter.
#[allow(clippy::too_many_lines)]
#[laravel::test(app = common::create)]
async fn every_rule_lands_on_its_row(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    existing(team.id).await?;
    let file = SpreadsheetFactory::csv(&HEADER, &rows(), &CsvOptions::default())?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner.upload("people", file.source()).await?;
    assert_eq!(session.model().mode, DuplicateMode::Update);
    let mut session = session.preview(None).await?;

    let invalid = session.rows(Some(RowFilter::invalid())).await?.get().await?;
    let failures: Vec<(i64, String, String)> = invalid
        .iter()
        .map(|row| {
            let error = &row.errors[0];
            (
                row.row_number,
                error.field.clone().unwrap_or_default(),
                error.code.clone(),
            )
        })
        .collect();
    let expected = [
        (4, "email", "email"),
        (5, "first_name", "alphadash"),
        (6, "age", "min"),
        (7, "role", "invalid_choice"),
        (8, "note", "nobanned"),
        (10, "invited_by", "unknown_reference"),
        (11, "score", "invalid_number"),
    ];
    assert_eq!(
        failures,
        expected
            .iter()
            .map(|(row, field, code)| (*row, (*field).to_owned(), (*code).to_owned()))
            .collect::<Vec<_>>()
    );
    let counts = session.counts().await?;
    assert_eq!(
        (
            counts.total,
            counts.valid,
            counts.invalid,
            counts.duplicates,
            counts.duplicates_in_file
        ),
        (10, 1, 7, 2, 1)
    );
    assert_eq!(
        (counts.matched, counts.creates, counts.updates, counts.skips),
        (1, 1, 1, 1)
    );

    let duplicates = session.rows(Some(RowFilter::duplicates())).await?.get().await?;
    assert_eq!(duplicates.iter().map(|row| row.row_number).collect::<Vec<_>>(), [3, 9]);
    let updates = session
        .rows(Some(RowFilter::updates()))
        .await?
        .paginate(10, None)
        .await?;
    let update = &updates.items()[0];
    assert_eq!(
        (update.row_number, update.label.as_deref()),
        (9, Some("existing@example.com"))
    );
    assert!(
        update.changes.iter().any(|change| change.field == "role"),
        "{:?}",
        update.changes
    );
    assert_eq!(session.rows(Some(RowFilter::updates())).await?.count().await?, 1);
    let creates = session.rows(Some(RowFilter::creates())).await?;
    assert_eq!(creates.count().await?, 1);
    assert_eq!(creates.paginate(1, Some(2)).await?.items().len(), 0);
    assert_eq!(creates.get().await?[0].label.as_deref(), Some("jane@example.com"));
    assert_eq!(session.rows(Some(RowFilter::field("email"))).await?.count().await?, 1);
    assert_eq!(
        session
            .rows(Some(RowFilter::field("email")))
            .await?
            .paginate(5, None)
            .await?
            .total(),
        1
    );
    let all = session.rows(Some(RowFilter::all())).await?;
    let page = all.paginate(3, Some(2)).await?;
    assert_eq!((page.items().len(), page.total()), (3, 10));
    assert_eq!(page.items()[0].row_number, 5);
    assert_eq!(all.count().await?, 10);
    let valid = session.rows(Some(RowFilter::status([RowStatus::Valid]))).await?;
    assert_eq!(valid.count().await?, 1);
    assert_eq!(valid.paginate(5, None).await?.total(), 1);
    assert_eq!(session.rows(Some(RowFilter::skips())).await?.count().await?, 1);
    assert_eq!(session.rows(Some(RowFilter::flagged())).await?.count().await?, 9);

    let report = session.error_report(TemplateFormat::Xlsx, Some("sk")).await?;
    assert!(
        std::path::Path::new(&report.filename)
            .extension()
            .is_some_and(|ext| ext == "xlsx")
    );
    let report = session.error_report(TemplateFormat::Csv, None).await?;
    assert!(
        std::path::Path::new(&report.filename)
            .extension()
            .is_some_and(|ext| ext == "csv")
    );

    let mut batch = session.commit().await?;
    let summary = batch.summary().await?;
    assert_eq!(
        (summary.created, summary.updated, summary.duplicates, summary.invalid),
        (1, 1, 1, 7)
    );
    let jane = Invitation::query()
        .filter(Invitation::email.eq("jane@example.com".to_owned()))
        .first()
        .await?
        .expect("jane");
    assert_eq!(
        (
            jane.first_name.as_deref(),
            jane.age,
            jane.score.as_deref(),
            jane.born_on.as_deref()
        ),
        (Some("Jane"), Some(30), Some("4.5"), Some("1990-01-15"))
    );
    assert!(jane.active);
    assert_eq!(jane.invited_by_id, Some(admin.id));
    assert_eq!(
        jane.joined_at.map(|at| at.to_string()).as_deref(),
        Some("2026-01-15T10:00:00Z")
    );
    let existing = Invitation::query()
        .filter(Invitation::email.eq("Existing@example.com".to_owned()))
        .first()
        .await?
        .expect("existing");
    assert_eq!(existing.role, "viewer");

    // Accepted since the import: undo keeps it.
    update!(Invitation::query().filter(Invitation::id.eq(jane.id)) { status: "accepted".to_owned() }).await?;
    let mut batch = batch.rollback().await?;
    let report = batch.rollback_report().await?.expect("a report");
    assert_eq!((report.kept_changed, report.handled, report.deleted), (1, 0, 0));
    assert_eq!(report.kept[0].row_number, 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn undo_runs_the_importers_hook(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let file = SpreadsheetFactory::csv(&HEADER, &rows()[..1], &CsvOptions::default())?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner.upload("people", file.source()).await?.preview(None).await?;
    let batch = session.commit().await?.rollback().await?;
    let mut batch = batch;
    let report = batch.rollback_report().await?.expect("a report");
    assert_eq!(report.handled, 1);
    let jane = Invitation::query().first().await?.expect("jane");
    assert_eq!(jane.status, "revoked");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_modes_decide_what_a_match_does(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    existing(team.id).await?;
    let file = SpreadsheetFactory::csv(&HEADER, &rows()[7..8], &CsvOptions::default())?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));

    let mut skip = owner
        .upload("people", file.source())
        .await?
        .mode(DuplicateMode::Skip)
        .await?
        .preview(None)
        .await?;
    assert_eq!(skip.counts().await?.skips, 1);
    let mut created = owner
        .upload("people", file.source())
        .await?
        .mode(DuplicateMode::CreateNew)
        .await?
        .preview(None)
        .await?;
    assert_eq!(created.counts().await?.creates, 1);
    created.commit().await?;
    assert_eq!(Invitation::query().count().await?, 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_new_mode_replans_a_previewed_session(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    existing(team.id).await?;
    let file = SpreadsheetFactory::csv(&HEADER, &rows()[..3], &CsvOptions::default())?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner.upload("people", file.source()).await?.preview(None).await?;
    assert!(session.is_previewed().await?);
    let mut session = session.mode(DuplicateMode::Skip).await?;
    // No re-read: the stored matches are re-planned and the preview stands.
    assert!(session.is_previewed().await?);
    let counts = session.counts().await?;
    assert_eq!((counts.creates, counts.updates), (1, 0));
    let mut session = session.mode(DuplicateMode::CreateNew).await?;
    assert_eq!(session.counts().await?.creates, 1);
    Ok(())
}
