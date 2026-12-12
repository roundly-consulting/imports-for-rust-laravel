//! The `imported_records` table: the ledger of every record a commit created, linked or updated.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("imported_records", |table| {
            #[cfg(primary_ids = "bigint")]
            table.id();
            #[cfg(primary_ids = "uuid")]
            table.uuid("id").primary();
            #[cfg(primary_ids = "ulid")]
            table.ulid("id").primary();
            #[cfg(primary_ids = "bigint")]
            table.big_integer("batch_id").unsigned();
            #[cfg(primary_ids = "uuid")]
            table.uuid("batch_id");
            #[cfg(primary_ids = "ulid")]
            table.ulid("batch_id");
            table
                .foreign(["batch_id"])
                .references("import_batches", ["id"])
                .name("imported_records_batch_fk");
            #[cfg(primary_ids = "bigint")]
            table.big_integer("session_id").unsigned().index();
            #[cfg(primary_ids = "uuid")]
            table.uuid("session_id").index();
            #[cfg(primary_ids = "ulid")]
            table.ulid("session_id").index();
            table
                .foreign(["session_id"])
                .references("import_sessions", ["id"])
                .name("imported_records_session_fk");
            table.integer("row_number").unsigned();
            #[cfg(record_keys = "bigint")]
            table.morphs("record");
            #[cfg(record_keys = "uuid")]
            table.uuid_morphs("record");
            #[cfg(record_keys = "ulid")]
            table.ulid_morphs("record");
            table.string("action").length(8);
            table.char("checksum").length(64).nullable();
            table.date_time("record_updated_at").precision(0).nullable();
            table.char("owner_digest").length(64);
            table.char("content_hash").length(64).nullable();
            table.date_time("rolled_back_at").precision(0).nullable();
            table.string("rollback_outcome").length(16).nullable();
            table.string("rollback_reason").length(255).nullable();
            table.date_time("created_at").precision(0).nullable();
            // The idempotency key: a retried chunk can never ledger a row twice.
            table.unique(["batch_id", "row_number"]).name("imported_records_row_unique");
            table.index(["owner_digest", "content_hash"]).name("imported_records_content_idx");
        })
        .await
}
