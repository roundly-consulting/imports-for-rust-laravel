//! The PHP twin's contract fixtures: the schema. The readers, writers and value helpers are
//! checked against the other fixtures from inside the crate (`src/goldens.rs`).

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
