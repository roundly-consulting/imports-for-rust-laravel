//! Every `imports:doctor` check, each with what to do about it (PHP `Doctor`).

use crate::config::ImportsConfig;
use crate::data::DoctorFinding;

async fn has_table(table: &str) -> Option<bool> {
    let connection = laravel::db::default_connection().ok()?;
    connection.schema().has_table(table).await.ok()
}

/// Every finding, in the PHP twin's order. PHP's extension check has no Rust counterpart.
// One flow, step for step the PHP twin's; split up, it reads worse.
#[allow(clippy::too_many_lines)]
pub(crate) async fn run() -> Vec<DoctorFinding> {
    let config = ImportsConfig::current();
    let mut findings = Vec::new();
    match crate::actions::registry().await.and_then(|registry| registry.all()) {
        Ok(all) if all.is_empty() => findings.push(DoctorFinding::new(
            "importers",
            "warning",
            "No importers are registered (ImportsServiceProvider::importer).",
        )),
        Ok(all) => findings.push(DoctorFinding::new(
            "importers",
            "ok",
            format!("{} importer(s) valid.", all.len()),
        )),
        Err(error) => findings.push(DoctorFinding::new("importers", "error", error.to_string())),
    }
    match config.validate() {
        Ok(()) => findings.push(DoctorFinding::new(
            "key_type",
            "ok",
            "IMPORTS_KEY_TYPE matches OPTIONS_KEY_TYPE.",
        )),
        Err(error) => findings.push(DoctorFinding::new("key_type", "error", error.to_string())),
    }

    let app = laravel::config();
    let batches = app.queue.batches.table.clone();
    findings.push(match has_table(&batches).await {
        Some(false) => DoctorFinding::new(
            "job_batches",
            "error",
            format!("The [{batches}] table is missing: run laravel migrate with the queue batch tables."),
        ),
        _ => DoctorFinding::new("job_batches", "ok", format!("The [{batches}] table exists.")),
    });
    let connection = config.queue_connection().unwrap_or_else(|| app.queue.default.clone());
    let driver = app
        .queue
        .connections
        .get(&connection)
        .map(|settings| settings.driver().to_owned());
    findings.push(if config.queue_enabled && driver.as_deref() == Some("sync") {
        DoctorFinding::new(
            "queue",
            "warning",
            "The import queue is the sync driver: large previews and every commit run inside the request.",
        )
    } else if config.queue_enabled {
        DoctorFinding::new(
            "queue",
            "ok",
            format!("Imports run on the [{connection}] queue connection."),
        )
    } else {
        DoctorFinding::new("queue", "ok", "The queue is switched off: everything runs inline.")
    });

    let disk = config.disk.clone();
    findings.push(match app.filesystems.disks.get(&disk) {
        None => DoctorFinding::new(
            "disk",
            "error",
            format!("The disk [{disk}] is not configured (IMPORTS_DISK)."),
        ),
        Some(laravel::config::filesystems::DiskConfig::Local(local)) if local.public => DoctorFinding::new(
            "disk",
            "error",
            format!("The disk [{disk}] is public; uploads hold personal data — use a private disk."),
        ),
        Some(_) => DoctorFinding::new("disk", "ok", format!("Files are stored on the private [{disk}] disk.")),
    });
    let shorter = match (config.retention(), config.undo_window()) {
        (Ok(retention), Ok(window)) => retention < window,
        _ => false,
    };
    findings.push(if shorter {
        DoctorFinding::new(
            "retention",
            "warning",
            "IMPORTS_RETENTION is shorter than IMPORTS_UNDO_WINDOW: a failed import cannot be resumed once its file is pruned.",
        )
    } else {
        DoctorFinding::new("retention", "ok", "File retention covers the undo window.")
    });

    let store = config.lock_store().unwrap_or_else(|| app.cache.default.clone());
    let store_driver = app
        .cache
        .stores
        .get(&store)
        .map(|settings| settings.driver().to_owned());
    findings.push(if matches!(store_driver.as_deref(), Some("memory" | "discard" | "array" | "file" | "null")) {
        DoctorFinding::new(
            "lock_store",
            "warning",
            format!("The mapping lock store [{store}] is not shared between servers; use redis or database (IMPORTS_LOCK_STORE)."),
        )
    } else {
        DoctorFinding::new("lock_store", "ok", "The mapping lock store is shared.")
    });
    findings.push(match crate::actions::owner_scope().await {
        Ok(_) => DoctorFinding::new("owner_scope", "ok", "Owner scope: bound."),
        Err(error) => DoctorFinding::new("owner_scope", "error", error.to_string()),
    });

    if !config.mappings_enabled {
        findings.push(DoctorFinding::new(
            "options_table",
            "info",
            "Saved mappings are switched off: the options table is not needed.",
        ));
    } else if has_table("options").await == Some(false) {
        findings.push(DoctorFinding::new(
            "options_table",
            "error",
            "The [options] table is missing, and every upload reads saved mappings from it: register OptionsServiceProvider and run laravel migrate.",
        ));
    } else {
        findings.push(DoctorFinding::new(
            "options_table",
            "ok",
            "The [options] table for saved mappings exists.",
        ));
    }
    findings.push(if has_table("import_sessions").await == Some(false) {
        DoctorFinding::new(
            "migrations",
            "error",
            "The imports tables are missing: run laravel migrate (IMPORTS_RUN_MIGRATIONS).",
        )
    } else {
        DoctorFinding::new("migrations", "ok", "The imports tables exist.")
    });
    findings
}
