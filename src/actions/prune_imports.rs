use laravel::model::update;

use crate::config::ImportsConfig;
use crate::data::PruneReport;
use crate::enums::SessionStatus;
use crate::error::ImportsError;
use crate::events::ImportsPruned;
use crate::models::{ImportBatch, ImportRowResult, ImportSession, ImportedRecord};
use crate::support::{clock, files};

/// The statuses a prune never touches: work is still running on them.
const RUNNING: [SessionStatus; 3] = [
    SessionStatus::Validating,
    SessionStatus::Committing,
    SessionStatus::RollingBack,
];

/// The daily retention pass (`imports:prune`): source files, working copies and row results older
/// than `storage.retention` are deleted (the session keeps `file_pruned_at`); with
/// `history.retention` set, sessions, batches and ledger rows older than it, and past their undo
/// window, go too, children before parents, in chunks. Safe to re-run.
#[derive(Debug, Clone, Copy, Default)]
pub struct PruneImports;

impl PruneImports {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// An invalid retention setting or a failing database.
    // One flow, step for step the PHP twin's; split up, it reads worse.
    #[allow(clippy::too_many_lines)]
    pub async fn execute(&self) -> Result<PruneReport, ImportsError> {
        let config = ImportsConfig::current();
        let now = clock::now();
        let mut report = PruneReport::default();
        let cutoff = clock::subtract(now, config.retention()?);
        let mut last: Option<crate::ImportId> = None;
        loop {
            let sessions = match last {
                Some(last) => ImportSession::query().filter(ImportSession::id.gt(last)),
                None => ImportSession::query(),
            };
            let sessions = sessions
                .filter(ImportSession::file_pruned_at.is_null())
                .filter(!ImportSession::status.is_in(RUNNING))
                .filter(ImportSession::created_at.lt(cutoff))
                .order_by(ImportSession::id)
                .limit(200)
                .get()
                .await?;
            let Some(tail) = sessions.last() else {
                break;
            };
            crate::support::keyset::advanced(
                "import_sessions",
                last.as_ref(),
                sessions.iter().map(|session| &session.id),
            )?;
            last = Some(tail.id);
            for mut session in sessions {
                if let Err(error) = files::delete(&session).await {
                    laravel::report(error);
                    continue;
                }
                report.row_results += count(
                    ImportRowResult::query()
                        .filter(ImportRowResult::session_id.eq(session.id))
                        .delete()
                        .await?,
                );
                update!(session {
                    file_pruned_at: Some(clock::now()),
                    working_copy_path: None::<String>,
                })
                .await?;
                report.files += 1;
            }
        }
        if let Some(history) = config.history_retention()? {
            let cutoff = clock::subtract(now, history);
            let mut last: Option<crate::ImportId> = None;
            loop {
                let sessions = match last {
                    Some(last) => ImportSession::query().filter(ImportSession::id.gt(last)),
                    None => ImportSession::query(),
                };
                let sessions = sessions
                    .filter(!ImportSession::status.is_in(RUNNING))
                    .filter(ImportSession::created_at.lt(cutoff))
                    .order_by(ImportSession::id)
                    .limit(200)
                    .get()
                    .await?;
                let Some(tail) = sessions.last() else {
                    break;
                };
                crate::support::keyset::advanced(
                    "import_sessions",
                    last.as_ref(),
                    sessions.iter().map(|session| &session.id),
                )?;
                last = Some(tail.id);
                for session in sessions {
                    let batch = ImportBatch::query()
                        .filter(ImportBatch::session_id.eq(session.id))
                        .first()
                        .await?;
                    if batch
                        .and_then(|batch| batch.undo_until)
                        .is_some_and(|until| until > now)
                    {
                        continue;
                    }
                    loop {
                        let ids: Vec<crate::ImportId> = ImportedRecord::query()
                            .filter(ImportedRecord::session_id.eq(session.id))
                            .order_by(ImportedRecord::id)
                            .limit(1000)
                            .get()
                            .await?
                            .into_iter()
                            .map(|ledger| ledger.id)
                            .collect();
                        if ids.is_empty() {
                            break;
                        }
                        let deleted = count(
                            ImportedRecord::query()
                                .filter(ImportedRecord::id.is_in(ids))
                                .delete()
                                .await?,
                        );
                        report.records += deleted;
                        if deleted < 1000 {
                            break;
                        }
                    }
                    report.row_results += count(
                        ImportRowResult::query()
                            .filter(ImportRowResult::session_id.eq(session.id))
                            .delete()
                            .await?,
                    );
                    report.batches += count(
                        ImportBatch::query()
                            .filter(ImportBatch::session_id.eq(session.id))
                            .delete()
                            .await?,
                    );
                    if let Err(error) = files::delete(&session).await {
                        laravel::report(error);
                    }
                    ImportSession::query()
                        .filter(ImportSession::id.eq(session.id))
                        .delete()
                        .await?;
                    report.sessions += 1;
                }
            }
        }
        ImportsPruned { report }.dispatch().await?;
        Ok(report)
    }
}

fn count(deleted: u64) -> i64 {
    i64::try_from(deleted).unwrap_or(i64::MAX)
}
