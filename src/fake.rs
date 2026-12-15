//! A test double for the package's API: records every operation and passes it through.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::contract::ImportsApi;
use crate::data::SourceSettings;
use crate::data::{MappingInput, PruneReport, SaveMappingData, SavedMapping, SweepReport, UploadData, UploadFilesData};
use crate::enums::{DuplicateMode, TemplateFormat};
use crate::error::ImportsError;
use crate::manager::ImportsManager;
use crate::mapping::MappingSuggestion;
use crate::models::{ImportBatch, ImportSession};
use crate::templates::Template;

/// An operation the fake records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Operation {
    /// `upload`.
    Upload,
    /// `upload_files`.
    UploadFiles,
    /// `configure_source`.
    ConfigureSource,
    /// `map`.
    Map,
    /// `save_mapping`.
    SaveMapping,
    /// `delete_mapping`.
    DeleteMapping,
    /// `choose_mode`.
    Mode,
    /// `preview`.
    Preview,
    /// `error_report`.
    ErrorReport,
    /// `commit`.
    Commit,
    /// `cancel`.
    Cancel,
    /// `resume`.
    Resume,
    /// `rollback`.
    Rollback,
    /// `discard`.
    Discard,
    /// `template`.
    Template,
    /// `prune`.
    Prune,
    /// `sweep`.
    Sweep,
}

impl Operation {
    /// The operations `without_running()` records without running: they return nothing a test
    /// needs.
    const RETURNLESS: [Self; 7] = [
        Self::Cancel,
        Self::Discard,
        Self::Resume,
        Self::Rollback,
        Self::DeleteMapping,
        Self::Prune,
        Self::Sweep,
    ];
}

/// One operation the fake recorded: what it was, what it was asked with and what it returned.
#[derive(Debug, Clone, Default)]
pub struct RecordedOperation {
    /// The operation.
    pub operation: Option<Operation>,
    /// The importer's key, when the operation names one.
    pub importer: Option<String>,
    /// The session it ran on (or created).
    pub session: Option<ImportSession>,
    /// The batch it ran on (or created).
    pub batch: Option<ImportBatch>,
    /// The mode chosen.
    pub mode: Option<DuplicateMode>,
    /// The mapping name saved or deleted.
    pub name: Option<String>,
    /// The template or report format.
    pub format: Option<TemplateFormat>,
    /// The locale asked for.
    pub locale: Option<String>,
}

/// Installed in place of the manager (`app.swap_as(fake.clone() as Arc<dyn ImportsApi>)`).
/// Records every operation (through the helper, the handles and the model trait) and passes it
/// through, so handles keep returning real sessions and batches. `without_running()` switches to
/// record-only for the operations that return nothing a test needs: cancel, discard, resume,
/// rollback, mapping deletes, prune and sweep.
#[derive(Debug, Default)]
pub struct ImportsFake {
    real: ImportsManager,
    recorded: Mutex<Vec<RecordedOperation>>,
    record_only: AtomicBool,
}

impl ImportsFake {
    /// A passing-through fake.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the returnless operations without running them.
    #[must_use]
    pub fn without_running(self, without: bool) -> Self {
        self.record_only.store(without, Ordering::SeqCst);
        self
    }

    fn runs(&self, operation: Operation) -> bool {
        !self.record_only.load(Ordering::SeqCst) || !Operation::RETURNLESS.contains(&operation)
    }

    fn record(&self, operation: RecordedOperation) {
        if let Ok(mut recorded) = self.recorded.lock() {
            recorded.push(operation);
        }
    }

    /// Records `operation` only when the call succeeded: like PHP's fake, a call that failed
    /// (refused, wrong status, invalid input) didn't happen.
    fn record_ok<T>(&self, result: &Result<T, ImportsError>, operation: RecordedOperation) {
        if result.is_ok() {
            self.record(operation);
        }
    }

    /// Every recorded operation (of `operation`), in order.
    #[must_use]
    pub fn recorded(&self, operation: Option<Operation>) -> Vec<RecordedOperation> {
        self.recorded.lock().map_or_default(|recorded| {
            recorded
                .iter()
                .filter(|entry| operation.is_none() || entry.operation == operation)
                .cloned()
                .collect()
        })
    }

    fn sessions(
        &self,
        operation: Operation,
        importer: Option<&str>,
        check: Option<&dyn Fn(&ImportSession) -> bool>,
        verb: &str,
    ) {
        let matching = self
            .recorded(Some(operation))
            .into_iter()
            .any(|entry| match &entry.session {
                Some(session) => {
                    importer.is_none_or(|importer| session.importer == importer)
                        && check.is_none_or(|check| check(session))
                }
                None => importer.is_none() && check.is_none(),
            });
        assert!(
            matching,
            "{}",
            if importer.is_none() && check.is_none() {
                format!("Expected an import to be {verb}, but none was.")
            } else {
                format!("Expected a matching import to be {verb}, but none matched.")
            }
        );
    }

    fn batches(&self, operation: Operation, check: Option<&dyn Fn(&ImportBatch) -> bool>, verb: &str) {
        let matching = self
            .recorded(Some(operation))
            .into_iter()
            .any(|entry| check.is_none_or(|check| entry.batch.as_ref().is_some_and(check)));
        assert!(
            matching,
            "{}",
            if check.is_none() {
                format!("Expected an import to be {verb}, but none was.")
            } else {
                format!("Expected a matching import to be {verb}, but none matched.")
            }
        );
    }

    fn none(&self, operation: Operation, verb: &str) {
        let count = self.recorded(Some(operation)).len();
        assert!(count == 0, "Expected nothing to be {verb}, but {count} import(s) were.");
    }

    /// Asserts a file was uploaded (for `importer`, matching `check`).
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_uploaded(&self, importer: Option<&str>, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        self.sessions(Operation::Upload, importer, check, "uploaded");
    }

    /// Asserts nothing was uploaded.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_uploaded(&self) {
        self.none(Operation::Upload, "uploaded");
    }

    /// Asserts files were uploaded (for `importer`, matching `check`).
    ///
    /// # Panics
    ///
    /// When none were.
    #[track_caller]
    pub fn assert_files_uploaded(&self, importer: Option<&str>, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        self.sessions(Operation::UploadFiles, importer, check, "uploaded as files");
    }

    /// Asserts no files were uploaded.
    ///
    /// # Panics
    ///
    /// When some were.
    #[track_caller]
    pub fn assert_no_files_uploaded(&self) {
        self.none(Operation::UploadFiles, "uploaded as files");
    }

    /// Asserts a session was mapped.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_mapped(&self, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        self.sessions(Operation::Map, None, check, "mapped");
    }

    /// Asserts nothing was mapped.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_mapped(&self) {
        self.none(Operation::Map, "mapped");
    }

    /// Asserts a mapping (named `name`) was saved.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_mapping_saved(&self, name: Option<&str>) {
        let matching = self
            .recorded(Some(Operation::SaveMapping))
            .iter()
            .any(|entry| name.is_none_or(|name| entry.name.as_deref() == Some(name)));
        assert!(
            matching,
            "{}",
            name.map_or_else(
                || "Expected a mapping to be saved, but none was.".to_owned(),
                |name| format!("Expected a mapping named [{name}] to be saved, but none was.")
            )
        );
    }

    /// Asserts no mapping was saved.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_no_mapping_saved(&self) {
        self.none(Operation::SaveMapping, "saved as a mapping");
    }

    /// Asserts a saved mapping (named `name`) was deleted.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_mapping_deleted(&self, name: Option<&str>) {
        let matching = self
            .recorded(Some(Operation::DeleteMapping))
            .iter()
            .any(|entry| name.is_none_or(|name| entry.name.as_deref() == Some(name)));
        assert!(
            matching,
            "{}",
            name.map_or_else(
                || "Expected a saved mapping to be deleted, but none was.".to_owned(),
                |name| format!("Expected the mapping named [{name}] to be deleted, but it was not.")
            )
        );
    }

    /// Asserts no saved mapping was deleted.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_no_mapping_deleted(&self) {
        self.none(Operation::DeleteMapping, "deleted as a mapping");
    }

    /// Asserts a mode (`mode`) was chosen (for a session matching `check`).
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_mode_chosen(&self, mode: Option<DuplicateMode>, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        let matching = self.recorded(Some(Operation::Mode)).iter().any(|entry| {
            mode.is_none_or(|mode| entry.mode == Some(mode))
                && check.is_none_or(|check| entry.session.as_ref().is_some_and(check))
        });
        assert!(
            matching,
            "{}",
            if mode.is_none() && check.is_none() {
                "Expected an import to be given a mode, but none was.".to_owned()
            } else {
                format!(
                    "Expected a matching import to be given {}, but none was.",
                    mode.map_or_else(|| "a mode".to_owned(), |mode| format!("the mode [{}]", mode.as_str()))
                )
            }
        );
    }

    /// Asserts no mode was chosen.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_no_mode_chosen(&self) {
        self.none(Operation::Mode, "given a mode");
    }

    /// Asserts a sheet, delimiter or header row was set.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_source_configured(&self, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        self.sessions(
            Operation::ConfigureSource,
            None,
            check,
            "given a sheet, delimiter or header row",
        );
    }

    /// Asserts no source was configured.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_no_source_configured(&self) {
        self.none(Operation::ConfigureSource, "given a sheet, delimiter or header row");
    }

    /// Asserts a session was previewed.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_previewed(&self, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        self.sessions(Operation::Preview, None, check, "previewed");
    }

    /// Asserts nothing was previewed.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_previewed(&self) {
        self.none(Operation::Preview, "previewed");
    }

    /// Asserts a session was committed (of `importer`, its batch matching `check`).
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_committed(&self, importer: Option<&str>, check: Option<&dyn Fn(&ImportBatch) -> bool>) {
        let matching = self.recorded(Some(Operation::Commit)).iter().any(|entry| {
            importer.is_none_or(|importer| entry.importer.as_deref() == Some(importer))
                && check.is_none_or(|check| entry.batch.as_ref().is_some_and(check))
        });
        assert!(
            matching,
            "{}",
            if importer.is_none() && check.is_none() {
                "Expected an import to be committed, but none was."
            } else {
                "Expected a matching import to be committed, but no commit matched."
            }
        );
    }

    /// Asserts nothing was committed.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_committed(&self) {
        self.none(Operation::Commit, "committed");
    }

    /// Asserts a batch was cancelled.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_cancelled(&self, check: Option<&dyn Fn(&ImportBatch) -> bool>) {
        self.batches(Operation::Cancel, check, "cancelled");
    }

    /// Asserts nothing was cancelled.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_cancelled(&self) {
        self.none(Operation::Cancel, "cancelled");
    }

    /// Asserts a batch was resumed.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_resumed(&self, check: Option<&dyn Fn(&ImportBatch) -> bool>) {
        self.batches(Operation::Resume, check, "resumed");
    }

    /// Asserts nothing was resumed.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_resumed(&self) {
        self.none(Operation::Resume, "resumed");
    }

    /// Asserts a batch was rolled back.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_rolled_back(&self, check: Option<&dyn Fn(&ImportBatch) -> bool>) {
        self.batches(Operation::Rollback, check, "rolled back");
    }

    /// Asserts nothing was rolled back.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_rolled_back(&self) {
        self.none(Operation::Rollback, "rolled back");
    }

    /// Asserts a session was discarded.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_discarded(&self, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        self.sessions(Operation::Discard, None, check, "discarded");
    }

    /// Asserts nothing was discarded.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_discarded(&self) {
        self.none(Operation::Discard, "discarded");
    }

    /// Asserts a template was built (for `importer`, in `format`, `locale`).
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_template_built(&self, importer: Option<&str>, format: Option<TemplateFormat>, locale: Option<&str>) {
        let matching = self.recorded(Some(Operation::Template)).iter().any(|entry| {
            importer.is_none_or(|importer| entry.importer.as_deref() == Some(importer))
                && format.is_none_or(|format| entry.format == Some(format))
                && locale.is_none_or(|locale| entry.locale.as_deref() == Some(locale))
        });
        assert!(matching, "Expected a matching template to be built, but none was.");
    }

    /// Asserts no template was built.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_no_template_built(&self) {
        self.none(Operation::Template, "built as a template");
    }

    /// Asserts an error report was built.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_error_report_built(&self, check: Option<&dyn Fn(&ImportSession) -> bool>) {
        self.sessions(Operation::ErrorReport, None, check, "turned into an error report");
    }

    /// Asserts no error report was built.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_no_error_report_built(&self) {
        self.none(Operation::ErrorReport, "turned into an error report");
    }

    /// Asserts imports were pruned.
    ///
    /// # Panics
    ///
    /// When they weren't.
    #[track_caller]
    pub fn assert_pruned(&self) {
        assert!(
            !self.recorded(Some(Operation::Prune)).is_empty(),
            "Expected imports to be pruned, but they were not."
        );
    }

    /// Asserts imports weren't pruned.
    ///
    /// # Panics
    ///
    /// When they were.
    #[track_caller]
    pub fn assert_not_pruned(&self) {
        self.none(Operation::Prune, "pruned");
    }

    /// Asserts imports were swept.
    ///
    /// # Panics
    ///
    /// When they weren't.
    #[track_caller]
    pub fn assert_swept(&self) {
        assert!(
            !self.recorded(Some(Operation::Sweep)).is_empty(),
            "Expected imports to be swept, but they were not."
        );
    }

    /// Asserts imports weren't swept.
    ///
    /// # Panics
    ///
    /// When they were.
    #[track_caller]
    pub fn assert_not_swept(&self) {
        self.none(Operation::Sweep, "swept");
    }

    /// Asserts no operation happened at all.
    ///
    /// # Panics
    ///
    /// When one did.
    #[track_caller]
    pub fn assert_nothing_happened(&self) {
        let recorded = self.recorded(None);
        assert!(
            recorded.is_empty(),
            "Expected no import operation, but {} happened: {}.",
            recorded.len(),
            recorded
                .iter()
                .filter_map(|entry| entry.operation.map(|operation| format!("{operation:?}")))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

fn entry(operation: Operation) -> RecordedOperation {
    RecordedOperation {
        operation: Some(operation),
        ..RecordedOperation::default()
    }
}

#[async_trait]
impl ImportsApi for ImportsFake {
    async fn upload(&self, data: UploadData) -> Result<ImportSession, ImportsError> {
        let importer = data.importer.clone();
        let result = self.real.upload(data).await;
        self.record_ok(
            &result,
            RecordedOperation {
                importer: Some(importer),
                session: result.as_ref().ok().cloned(),
                ..entry(Operation::Upload)
            },
        );
        result
    }

    async fn upload_files(&self, data: UploadFilesData) -> Result<ImportSession, ImportsError> {
        let importer = data.importer.clone();
        let result = self.real.upload_files(data).await;
        self.record_ok(
            &result,
            RecordedOperation {
                importer: Some(importer),
                session: result.as_ref().ok().cloned(),
                ..entry(Operation::UploadFiles)
            },
        );
        result
    }

    async fn configure_source(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        settings: SourceSettings,
    ) -> Result<ImportSession, ImportsError> {
        let result = self.real.configure_source(session, actor, settings).await;
        self.record_ok(
            &result,
            RecordedOperation {
                session: Some(session.clone()),
                ..entry(Operation::ConfigureSource)
            },
        );
        result
    }

    async fn suggest_mapping(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
    ) -> Result<MappingSuggestion, ImportsError> {
        self.real.suggest_mapping(session, actor).await
    }

    async fn map(
        &self,
        session: &ImportSession,
        mapping: MappingInput,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError> {
        let result = self.real.map(session, mapping, actor).await;
        self.record_ok(
            &result,
            RecordedOperation {
                session: Some(session.clone()),
                ..entry(Operation::Map)
            },
        );
        result
    }

    async fn save_mapping(&self, data: SaveMappingData) -> Result<SavedMapping, ImportsError> {
        let (importer, name) = (data.importer.clone(), data.name.clone());
        let result = self.real.save_mapping(data).await;
        self.record_ok(
            &result,
            RecordedOperation {
                importer: Some(importer),
                name: Some(name),
                ..entry(Operation::SaveMapping)
            },
        );
        result
    }

    async fn delete_mapping(
        &self,
        owner: &ModelRef,
        importer: &str,
        name: &str,
        actor: Option<&ModelRef>,
    ) -> Result<bool, ImportsError> {
        let result = if self.runs(Operation::DeleteMapping) {
            self.real.delete_mapping(owner, importer, name, actor).await
        } else {
            Ok(true)
        };
        self.record_ok(
            &result,
            RecordedOperation {
                importer: Some(importer.to_owned()),
                name: Some(name.to_owned()),
                ..entry(Operation::DeleteMapping)
            },
        );
        result
    }

    async fn choose_mode(
        &self,
        session: &ImportSession,
        mode: DuplicateMode,
        actor: Option<&ModelRef>,
    ) -> Result<ImportSession, ImportsError> {
        let result = self.real.choose_mode(session, mode, actor).await;
        self.record_ok(
            &result,
            RecordedOperation {
                session: Some(session.clone()),
                mode: Some(mode),
                ..entry(Operation::Mode)
            },
        );
        result
    }

    async fn preview(
        &self,
        session: &ImportSession,
        actor: Option<&ModelRef>,
        queue: Option<bool>,
    ) -> Result<ImportSession, ImportsError> {
        let result = self.real.preview(session, actor, queue).await;
        self.record_ok(
            &result,
            RecordedOperation {
                session: Some(session.clone()),
                ..entry(Operation::Preview)
            },
        );
        result
    }

    async fn error_report(
        &self,
        session: &ImportSession,
        format: TemplateFormat,
        actor: Option<&ModelRef>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError> {
        let result = self.real.error_report(session, format, actor, locale).await;
        self.record_ok(
            &result,
            RecordedOperation {
                session: Some(session.clone()),
                format: Some(format),
                locale: locale.map(ToOwned::to_owned),
                ..entry(Operation::ErrorReport)
            },
        );
        result
    }

    async fn commit(&self, session: &ImportSession, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        let result = self.real.commit(session, actor).await;
        self.record_ok(
            &result,
            RecordedOperation {
                importer: Some(session.importer.clone()),
                session: Some(session.clone()),
                batch: result.as_ref().ok().cloned(),
                ..entry(Operation::Commit)
            },
        );
        result
    }

    async fn cancel(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        let result = if self.runs(Operation::Cancel) {
            self.real.cancel(batch, actor).await
        } else {
            Ok(batch.clone())
        };
        self.record_ok(
            &result,
            RecordedOperation {
                batch: Some(batch.clone()),
                ..entry(Operation::Cancel)
            },
        );
        result
    }

    async fn resume(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        let result = if self.runs(Operation::Resume) {
            self.real.resume(batch, actor).await
        } else {
            Ok(batch.clone())
        };
        self.record_ok(
            &result,
            RecordedOperation {
                batch: Some(batch.clone()),
                ..entry(Operation::Resume)
            },
        );
        result
    }

    async fn rollback(&self, batch: &ImportBatch, actor: Option<&ModelRef>) -> Result<ImportBatch, ImportsError> {
        let result = if self.runs(Operation::Rollback) {
            self.real.rollback(batch, actor).await
        } else {
            Ok(batch.clone())
        };
        self.record_ok(
            &result,
            RecordedOperation {
                batch: Some(batch.clone()),
                ..entry(Operation::Rollback)
            },
        );
        result
    }

    async fn discard(&self, session: &ImportSession, actor: Option<&ModelRef>) -> Result<ImportSession, ImportsError> {
        let result = if self.runs(Operation::Discard) {
            self.real.discard(session, actor).await
        } else {
            Ok(session.clone())
        };
        self.record_ok(
            &result,
            RecordedOperation {
                session: Some(session.clone()),
                ..entry(Operation::Discard)
            },
        );
        result
    }

    async fn template(
        &self,
        importer: &str,
        format: Option<TemplateFormat>,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError> {
        let result = self.real.template(importer, format, locale).await;
        self.record_ok(
            &result,
            RecordedOperation {
                importer: Some(importer.to_owned()),
                format: result.as_ref().ok().map(|template| template.format).or(format),
                locale: locale.map(ToOwned::to_owned),
                ..entry(Operation::Template)
            },
        );
        result
    }

    async fn prune(&self) -> Result<PruneReport, ImportsError> {
        let result = if self.runs(Operation::Prune) {
            self.real.prune().await
        } else {
            Ok(PruneReport::default())
        };
        self.record_ok(&result, entry(Operation::Prune));
        result
    }

    async fn sweep(&self) -> Result<SweepReport, ImportsError> {
        let result = if self.runs(Operation::Sweep) {
            self.real.sweep().await
        } else {
            Ok(SweepReport::default())
        };
        self.record_ok(&result, entry(Operation::Sweep));
        result
    }
}
