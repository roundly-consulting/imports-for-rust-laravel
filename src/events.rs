//! The package's events: the PHP twin's names and payload fields.

use laravel::event::Event;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::data::{ImportAudit, ImportSummary, PruneReport, RollbackReport, SavedMapping};

/// A file (or file batch) was uploaded and a session created.
#[derive(Debug, Clone, Event)]
pub struct ImportUploaded {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// The session's columns were mapped (by suggestion, saved mapping or by hand).
#[derive(Debug, Clone, Event)]
pub struct ImportMapped {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// A queued preview validated more rows.
#[derive(Debug, Clone, Event)]
pub struct ImportPreviewProgressed {
    /// Who, what and when.
    pub audit: ImportAudit,
    /// Rows validated so far.
    pub processed: i64,
    /// The data rows.
    pub total: i64,
}

/// The preview finished.
#[derive(Debug, Clone, Event)]
pub struct ImportPreviewed {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// The preview failed.
#[derive(Debug, Clone, Event)]
pub struct ImportPreviewFailed {
    /// Who, what and when.
    pub audit: ImportAudit,
    /// Why (at most 500 characters).
    pub reason: String,
}

/// An uncommitted session was thrown away.
#[derive(Debug, Clone, Event)]
pub struct ImportDiscarded {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// A session expired before it was committed.
#[derive(Debug, Clone, Event)]
pub struct ImportExpired {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// A commit started.
#[derive(Debug, Clone, Event)]
pub struct ImportStarted {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// A commit chunk was written.
#[derive(Debug, Clone, Event)]
pub struct ImportChunkProcessed {
    /// Who, what and when.
    pub audit: ImportAudit,
    /// The chunk's index.
    pub chunk: i64,
    /// Rows it read.
    pub rows: i64,
    /// The batch's totals so far.
    pub summary: ImportSummary,
}

/// A commit finished.
#[derive(Debug, Clone, Event)]
pub struct ImportCompleted {
    /// Who, what and when.
    pub audit: ImportAudit,
    /// What it did.
    pub summary: ImportSummary,
}

/// A commit failed.
#[derive(Debug, Clone, Event)]
pub struct ImportFailed {
    /// Who, what and when.
    pub audit: ImportAudit,
    /// Why (`chunk_failed`, `dispatch_failed`, `stalled`, …).
    pub reason: String,
    /// What it did before failing.
    pub summary: ImportSummary,
}

/// A commit was cancelled.
#[derive(Debug, Clone, Event)]
pub struct ImportCancelled {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// A failed or cancelled commit was resumed.
#[derive(Debug, Clone, Event)]
pub struct ImportResumed {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// An undo started.
#[derive(Debug, Clone, Event)]
pub struct ImportRollbackStarted {
    /// Who, what and when.
    pub audit: ImportAudit,
}

/// An undo finished.
#[derive(Debug, Clone, Event)]
pub struct ImportRolledBack {
    /// Who, what and when.
    pub audit: ImportAudit,
    /// What it did.
    pub report: RollbackReport,
}

/// An undo failed.
#[derive(Debug, Clone, Event)]
pub struct ImportRollbackFailed {
    /// Who, what and when.
    pub audit: ImportAudit,
    /// Why.
    pub reason: String,
}

/// Old sessions, files and ledger rows were pruned.
#[derive(Debug, Clone, Event)]
pub struct ImportsPruned {
    /// What was pruned.
    pub report: PruneReport,
}

/// A mapping was saved under a name.
#[derive(Debug, Clone, Event)]
pub struct MappingSaved {
    /// The owner.
    pub owner: ModelRef,
    /// Who saved it.
    pub actor: Option<ModelRef>,
    /// The importer's key.
    pub importer: String,
    /// The mapping as stored.
    pub mapping: SavedMapping,
    /// The session it came from.
    pub session_id: Option<crate::ImportId>,
}

/// A saved mapping was deleted.
#[derive(Debug, Clone, Event)]
pub struct MappingDeleted {
    /// The owner.
    pub owner: ModelRef,
    /// Who deleted it.
    pub actor: Option<ModelRef>,
    /// The importer's key.
    pub importer: String,
    /// Its name.
    pub name: String,
}
