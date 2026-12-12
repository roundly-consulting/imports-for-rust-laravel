//! The `import_row_results` table: the preview's exceptions (a clean file stores no rows), one
//! result per spreadsheet row.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("import_row_results", |table| {
            #[cfg(primary_ids = "bigint")]
            table.id();
            #[cfg(primary_ids = "uuid")]
            table.uuid("id").primary();
            #[cfg(primary_ids = "ulid")]
            table.ulid("id").primary();
            #[cfg(primary_ids = "bigint")]
            table.big_integer("session_id").unsigned();
            #[cfg(primary_ids = "uuid")]
            table.uuid("session_id");
            #[cfg(primary_ids = "ulid")]
            table.ulid("session_id");
            table
                .foreign(["session_id"])
                .references("import_sessions", ["id"])
                .name("import_row_results_session_fk");
            table.integer("row_number").unsigned();
            table.string("status").length(24);
            table.string("outcome").length(16).nullable();
            table.json("errors").nullable();
            table.string("match_key").length(64).nullable();
            table.small_integer("match_candidate").unsigned().nullable();
            #[cfg(record_keys = "bigint")]
            table.big_integer("matched_record_id").unsigned().nullable();
            #[cfg(record_keys = "uuid")]
            table.uuid("matched_record_id").nullable();
            #[cfg(record_keys = "ulid")]
            table.ulid("matched_record_id").nullable();
            table.string("label").length(255).nullable();
            table.big_integer("file_size").unsigned().nullable();
            table.char("content_hash").length(64).nullable();
            table.string("stored_path").nullable();
            table.date_time("created_at").precision(0).nullable();
            table.date_time("updated_at").precision(0).nullable();
            table.unique(["session_id", "row_number"]).name("import_row_results_row_unique");
            table.index(["session_id", "status"]).name("import_row_results_status_idx");
        })
        .await
}
