//! The artisan-style commands: the PHP twin's names, arguments and options.

use std::path::PathBuf;

use laravel::console::{Console, command};

use crate::enums::TemplateFormat;
use crate::registry::Definition;

/// Check the imports setup: importers, key types, job batches, queue, disk, retention, locks, the
/// options table.
#[command("imports:doctor")]
pub async fn doctor(console: &mut Console) -> laravel::Result<u8> {
    let mut errors = 0_u8;
    for finding in crate::support::doctor::run().await {
        let line = format!("{}: {}", finding.check, finding.message);
        match finding.level.as_str() {
            "ok" | "info" => console.info(line),
            "warning" => console.warn(line),
            _ => {
                errors = errors.saturating_add(1);
                console.error(line);
            }
        }
    }
    Ok(u8::from(errors > 0))
}

/// List the registered importers.
#[command("imports:importers")]
pub async fn importers(console: &mut Console) -> laravel::Result<()> {
    let mut rows = Vec::new();
    for definition in crate::Importers.all().await? {
        let descriptor = definition.describe(None);
        let fields = descriptor
            .fields
            .iter()
            .map(|field| format!("{}{}", field.name, if field.required { "*" } else { "" }))
            .collect::<Vec<_>>()
            .join(", ");
        let fields = if fields.is_empty() {
            descriptor.extensions.join(", ")
        } else {
            fields
        };
        let modes = match &definition {
            Definition::Rows(_) => descriptor
                .modes
                .iter()
                .map(|mode| mode.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            Definition::Files(_) => String::new(),
        };
        rows.push([
            descriptor.key.clone(),
            descriptor.label.clone(),
            descriptor.kind.as_str().to_owned(),
            fields,
            modes,
            descriptor
                .formats
                .iter()
                .map(|format| format.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ]);
    }
    console.table(["Key", "Label", "Kind", "Fields", "Modes", "Formats"], rows);
    Ok(())
}

/// Print the remaining setup steps: the migrations run with the app (`IMPORTS_RUN_MIGRATIONS`),
/// so nothing is published.
#[command("imports:install")]
pub async fn install(console: &mut Console) -> laravel::Result<()> {
    console.info("The imports migrations run with your app (IMPORTS_RUN_MIGRATIONS=true).");
    console.info("Saved column mappings live in options-for-rust-laravel: register OptionsServiceProvider.");
    console.info("Next steps:");
    console.line("  laravel migrate   # the imports tables, the options table and the job batch tables");
    console.line("  // your Application::configure()");
    console.line("  .with_schedule(|schedule, _| {");
    console
        .line("      schedule.command(\"imports:sweep\").every_five_minutes().without_overlapping().on_one_runner();");
    console.line("      schedule.command(\"imports:prune\").daily().on_one_runner();");
    console.line("  })");
    Ok(())
}

/// Delete import files, working copies and row results past retention (and old history when
/// configured).
#[command("imports:prune")]
pub async fn prune(console: &mut Console) -> laravel::Result<()> {
    let report = crate::imports().await?.prune().await?;
    console.info(format!(
        "Pruned {} file(s), {} row result(s), {} session(s), {} batch(es), {} ledger row(s).",
        report.files, report.row_results, report.sessions, report.batches, report.records
    ));
    Ok(())
}

/// Expire stale uncommitted imports, fail stuck previews, commits and rollbacks, delete orphaned
/// temp directories.
#[command("imports:sweep")]
pub async fn sweep(console: &mut Console) -> laravel::Result<()> {
    let report = crate::imports().await?.sweep().await?;
    console.info(format!(
        "Expired {} session(s), failed {} stuck preview(s), {} commit(s) and {} rollback(s), removed {} temp directory(ies).",
        report.expired, report.failed_previews, report.failed_commits, report.failed_rollbacks, report.temp_directories
    ));
    Ok(())
}

/// Write an importer's template file.
#[command("imports:template")]
pub async fn template(
    /// The importer's key.
    importer: String,
    /// xlsx or csv.
    #[arg(long, default_value = "xlsx")]
    format: String,
    /// The header language.
    #[arg(long)]
    locale: Option<String>,
    /// Where to write it.
    #[arg(long)]
    output: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(format) = TemplateFormat::from_value(&format) else {
        console.error("The format must be xlsx or csv.");
        return Ok(1);
    };
    let locale = locale.filter(|locale| !locale.is_empty());
    let template = crate::imports()
        .await?
        .template(&importer, Some(format), locale.as_deref())
        .await?;
    let target = match output.filter(|output| !output.is_empty()) {
        Some(output) => PathBuf::from(output),
        None => std::env::current_dir()?.join(&template.filename),
    };
    let path = template.to_temporary_file(Some(&target))?;
    console.info(format!("Template written to {}.", path.display()));
    Ok(0)
}
