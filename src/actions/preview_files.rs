use std::collections::HashSet;

use laravel::model::update;
use serde_json::{Value, json};

use crate::config::ImportsConfig;
use crate::data::ImportCounts;
use crate::definition::FileImporter;
use crate::enums::{RowOutcome, RowStatus, SessionStatus};
use crate::error::ImportsError;
use crate::events::ImportPreviewed;
use crate::models::{ImportRowResult, ImportSession};
use crate::support::{clock, ledger, locales, state};

/// The preview of a file batch: per file valid, invalid (extension, size, empty) or a duplicate,
/// by SHA-256 within the batch or against this owner's earlier imports that weren't undone.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PreviewFiles;

impl PreviewFiles {
    pub(crate) const fn new() -> Self {
        Self
    }

    // One flow, step for step the PHP twin's; split up, it reads worse.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn execute(
        &self,
        session: &mut ImportSession,
        importer: &dyn FileImporter,
    ) -> Result<(), ImportsError> {
        let owner = session.owner();
        let results = ImportRowResult::query()
            .filter(ImportRowResult::session_id.eq(session.id))
            .order_by(ImportRowResult::row_number)
            .get()
            .await?;
        let hashes: Vec<String> = results
            .iter()
            .filter(|result| result.status != RowStatus::Invalid)
            .filter_map(|result| result.content_hash.clone())
            .collect();
        // A custom duplicate check reads host models: only inside the owner.
        let scope = super::owner_scope().await?;
        let earlier = super::in_owner(
            &scope,
            &owner,
            ledger::earlier_files(importer, &owner, &hashes, session.id),
        )
        .await?;
        // The writes run under the session's row lock, and only while it is still before commit
        // with no lock: a commit that took the session meanwhile is never set back to previewed.
        state::transition(session, None, false, move |mut session| async move {
            let mut seen: HashSet<String> = HashSet::new();
            let (mut valid, mut invalid, mut in_file, mut matched) = (0_i64, 0_i64, 0_i64, 0_i64);
            let now = clock::now();
            for mut result in results.iter().cloned() {
                if result.status == RowStatus::Invalid {
                    invalid += 1;
                    continue;
                }
                let hash = result.content_hash.clone().unwrap_or_default();
                let (status, code) = if seen.contains(&hash) {
                    (RowStatus::DuplicateInFile, Some("duplicate_file"))
                } else if earlier.contains(&hash) {
                    (RowStatus::Matched, Some("file_imported_earlier"))
                } else {
                    (RowStatus::Valid, None)
                };
                seen.insert(hash);
                let errors = code.map(|code| {
                    json!([{
                        "field": Value::Null,
                        "column": Value::Null,
                        "code": code,
                        "message": locales::line(&format!("imports::validation.{code}"), &[], &session.locale),
                        "value": result.label,
                    }])
                });
                update!(result {
                    status: status,
                    outcome: Some(if status == RowStatus::Valid {
                        RowOutcome::Create
                    } else {
                        RowOutcome::Skip
                    }),
                    errors: errors,
                    matched_record_id: None::<crate::RecordKey>,
                    updated_at: Some(now),
                })
                .await?;
                match status {
                    RowStatus::DuplicateInFile => in_file += 1,
                    RowStatus::Matched => matched += 1,
                    _ => valid += 1,
                }
            }
            let config = ImportsConfig::current();
            let count = i64::try_from(results.len()).unwrap_or(i64::MAX);
            let size = config
                .chunk_size
                .get()
                .max(div_ceil(count.max(1), config.max_chunks.get()));
            let offsets: Vec<Value> = results
                .iter()
                .enumerate()
                .filter(|(position, _)| i64::try_from(*position).unwrap_or(0) % size == 0)
                .map(|(_, result)| json!([0, result.row_number]))
                .collect();
            let duplicates = in_file + matched;
            let counts = ImportCounts {
                total: valid + invalid + duplicates,
                valid,
                invalid,
                duplicates,
                duplicates_in_file: in_file,
                matched,
                creates: valid,
                skips: duplicates,
                ..ImportCounts::default()
            };
            update!(session {
                status: SessionStatus::Previewed,
                counts: counts.to_json(),
                chunk_size: Some(size),
                chunk_offsets: Some(Value::Array(offsets)),
                processed_rows: count,
                progress: 100_i64,
                previewed_at: Some(now),
                last_progress_at: Some(now),
                updated_at: Some(now),
            })
            .await?;
            Ok(((), session))
        })
        .await?;
        ImportPreviewed {
            audit: state::audit(session, None, session.actor().as_ref()),
        }
        .dispatch()
        .await?;
        Ok(())
    }
}

/// `(int) ceil($a / $b)` for positive values.
pub(crate) fn div_ceil(numerator: i64, denominator: i64) -> i64 {
    let denominator = denominator.max(1);
    (numerator + denominator - 1) / denominator
}
