use laravel::model::update;

use crate::data::ImportCounts;
use crate::enums::{DuplicateMode, RowOutcome, RowStatus};
use crate::error::ImportsError;
use crate::models::{ImportRowResult, ImportSession};

/// Re-plans a previewed session for another duplicate mode from its stored matches: no re-read,
/// no re-validation; only matched rows change their outcome.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ClassifyRows;

impl ClassifyRows {
    pub(crate) const fn new() -> Self {
        Self
    }

    pub(crate) async fn execute(
        &self,
        session: &ImportSession,
        mode: DuplicateMode,
    ) -> Result<ImportCounts, ImportsError> {
        let outcome = match mode {
            DuplicateMode::Skip => RowOutcome::Skip,
            DuplicateMode::Update => RowOutcome::Update,
            DuplicateMode::CreateNew => RowOutcome::Create,
        };
        update!(ImportRowResult::query()
            .filter(ImportRowResult::session_id.eq(session.id))
            .filter(ImportRowResult::status.eq(RowStatus::Matched)) {
            outcome: Some(outcome),
        })
        .await?;
        let counts = ImportCounts::from_json(&session.counts);
        let matched = counts.matched;
        Ok(ImportCounts {
            creates: counts.valid + if outcome == RowOutcome::Create { matched } else { 0 },
            updates: if outcome == RowOutcome::Update { matched } else { 0 },
            skips: counts.duplicates_in_file + if outcome == RowOutcome::Skip { matched } else { 0 },
            ..counts
        })
    }
}
