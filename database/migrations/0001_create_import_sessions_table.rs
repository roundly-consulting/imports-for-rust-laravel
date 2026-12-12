//! The `import_sessions` table, column for column the PHP twin's migration: one row per upload,
//! from mapping through preview, commit and undo.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("import_sessions", |table| {
            #[cfg(primary_ids = "bigint")]
            table.id();
            #[cfg(primary_ids = "uuid")]
            table.uuid("id").primary();
            #[cfg(primary_ids = "ulid")]
            table.ulid("id").primary();
            table.string("importer").length(64);
            table.string("kind").length(8);
            #[cfg(user_keys = "bigint")]
            table.morphs("owner");
            #[cfg(user_keys = "uuid")]
            table.uuid_morphs("owner");
            #[cfg(user_keys = "ulid")]
            table.ulid_morphs("owner");
            #[cfg(user_keys = "bigint")]
            table.nullable_morphs("actor");
            #[cfg(user_keys = "uuid")]
            table.nullable_uuid_morphs("actor");
            #[cfg(user_keys = "ulid")]
            table.nullable_ulid_morphs("actor");
            table.string("status").length(24);
            table.string("format").length(8).nullable();
            table.string("file_disk").length(64);
            table.string("file_path");
            table.string("file_name").length(255);
            table.big_integer("file_size").unsigned().default("0");
            table.char("file_sha256").length(64).nullable();
            table.string("encoding").length(16).nullable();
            table.string("delimiter").length(4).nullable();
            table.string("delimiter_source").length(8).nullable();
            table.string("sheet").length(31).nullable();
            table.json("sheets").nullable();
            table.boolean("date1904").default("0");
            table.integer("header_row").unsigned().default("1");
            table.json("headers");
            table.json("mapping").nullable();
            table.string("mapping_source").length(16).nullable();
            table.string("mode").length(16);
            table.string("locale").length(16);
            table.string("timezone").length(64);
            table.integer("data_rows").unsigned().default("0");
            table.json("counts");
            table.integer("processed_rows").unsigned().default("0");
            table.small_integer("progress").unsigned().default("0");
            table.integer("preview_version").unsigned().default("0");
            table.integer("chunk_size").unsigned().nullable();
            table.json("chunk_offsets").nullable();
            table.string("working_copy_path").nullable();
            // The lock: one running commit or rollback per owner and importer. NULLs are distinct
            // on every engine, so the unique index is a portable, durable, atomic lock.
            table.char("lock_key").length(64).nullable();
            table.unique(["lock_key"]).name("import_sessions_lock_key_unique");
            table.json("failure").nullable();
            table.date_time("previewed_at").precision(0).nullable();
            table.date_time("last_progress_at").precision(0).nullable();
            table.date_time("expires_at").precision(0).nullable();
            table.date_time("file_pruned_at").precision(0).nullable();
            table.date_time("created_at").precision(0).nullable();
            table.date_time("updated_at").precision(0).nullable();
            table.date_time("deleted_at").precision(0).nullable();
            table
                .index(["owner_type", "owner_id", "importer", "status"])
                .name("import_sessions_owner_importer_status_idx");
            table.index(["status", "expires_at"]).name("import_sessions_status_expires_idx");
        })
        .await
}
