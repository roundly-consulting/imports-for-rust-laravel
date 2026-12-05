//! The `import_batches` table: one commit of a session, its chunks and its undo.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("import_batches", |table| {
            table.id();
            table.big_integer("session_id").unsigned();
            table.unique(["session_id"]).name("import_batches_session_unique");
            table
                .foreign(["session_id"])
                .references("import_sessions", ["id"])
                .name("import_batches_session_fk");
            table.nullable_morphs("actor");
            table.nullable_morphs("rollback_actor");
            table.string("laravel_batch_id").length(36).nullable();
            table.string("rollback_batch_id").length(36).nullable();
            table.string("status").length(24);
            table.integer("chunk_size").unsigned();
            table.integer("total_chunks").unsigned();
            table.integer("chunks_completed").unsigned().default("0");
            table.json("counts");
            table.string("rollback_status").length(24).nullable();
            table.json("rollback_counts").nullable();
            table.json("failure").nullable();
            table.date_time("started_at").precision(0).nullable();
            table.date_time("finished_at").precision(0).nullable();
            table.date_time("undo_until").precision(0).nullable();
            table.date_time("rolled_back_at").precision(0).nullable();
            table.date_time("created_at").precision(0).nullable();
            table.date_time("updated_at").precision(0).nullable();
            table.index(["status", "undo_until"]).name("import_batches_status_undo_idx");
        })
        .await
}
