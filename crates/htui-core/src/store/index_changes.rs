//! The index change read (MOD-159 M2, plan D3): one narrow trait beside [`WriteStore`], as
//! [`IndexerLeaseStore`] is, so the five `ReadStore` implementors do not each grow a read only the
//! indexer's incremental pass makes, and [`ItemFilter`] (serialised, read by the mirror) stays as
//! it is.
//!
//! Two implementors: `MemStore` (`mem.rs`) and `htui-store`'s `PgStore`. Every method is declared
//! `fn … -> impl Future<Output = Result<T>> + Send`, the form of `store/indexer_lease.rs`, and an
//! implementor writes `async fn`.
//!
//! The instant a pass starts from is the store's own clock ([`IndexChangesStore::index_clock`]),
//! never the caller's, and a row counts when its stamp is strictly after it, as the cache cursor's
//! rows do. Item and requirement stamps are the store's; a document's `created_at` is its
//! writer's, so a writer whose clock lags the store's by more than the caller's overlap is left to
//! the full reconcile.
//!
//! Notes and transcripts (MOD-112 M3, plan D6, D8): a note rides the rows source, listed by
//! [`IndexChangesStore::index_changes`]'s notes arm and read whole by
//! [`IndexChangesStore::index_notes`] (a note's `created_at` is its writer's too). A transcript
//! has a cursor of its own, not a clock: the last `seq` of each step the indexer has seen.
//! [`IndexChangesStore::index_transcript_heads`] reads every step's last `seq` before a reconcile,
//! [`IndexChangesStore::index_transcripts`] lists the steps past the cursor with their
//! transcript-kind events as keys, and [`IndexChangesStore::index_events`] reads those events
//! whole. Only steps of an item run (`run.item_id` set) are listed, whatever the run's status,
//! kind or phase; a free-standing chat never is.
//!
//! [`WriteStore`]: crate::store::WriteStore
//! [`IndexerLeaseStore`]: crate::store::IndexerLeaseStore
//! [`ItemFilter`]: crate::model::ItemFilter

use std::collections::BTreeMap;
use std::future::Future;

use chrono::{DateTime, Utc};

use crate::model::{IndexChanges, Note, ProjectId, SessionEvent, StepId, StepTranscript};
use crate::store::error::Result;

/// What the indexer's incremental pass reads (MOD-159 M2 plan D3).
pub trait IndexChangesStore: Send + Sync {
    /// The store's clock now (Postgres `clock_timestamp()`, `MemStore`'s clock).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn index_clock(&self) -> impl Future<Output = Result<DateTime<Utc>>> + Send;

    /// The rows of `projects` written strictly after `since`, by project: items whose
    /// `updated_at` is after it or that gained a document version created after it (listed under
    /// the item's current project), requirements whose `updated_at` is after it, owner documents
    /// created after it, and items that gained a note created after it (under
    /// [`ProjectChanges::noted_items`], MOD-112 M3), and memory entries whose `updated_at` is
    /// after it, in any state (under [`ProjectChanges::memory_entries`], MOD-167 M1: a retire
    /// moves `updated_at`). A project with no such row has no entry; an empty `projects` answers
    /// empty. [`ProjectChanges::transcripts`] is always empty here.
    ///
    /// [`ProjectChanges::noted_items`]: crate::model::ProjectChanges::noted_items
    /// [`ProjectChanges::memory_entries`]: crate::model::ProjectChanges::memory_entries
    /// [`ProjectChanges::transcripts`]: crate::model::ProjectChanges::transcripts
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn index_changes(
        &self,
        projects: &[ProjectId],
        since: DateTime<Utc>,
    ) -> impl Future<Output = Result<IndexChanges>> + Send;

    /// Every note of the project's items, `(created_at, id)` ascending (MOD-112 M3 plan D8).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn index_notes(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Note>>> + Send;

    /// For every step of an item run of `projects` that has events, its last `seq` over every
    /// kind (MOD-112 M3 plan D8). A step without events, and every step of a run without an item,
    /// is absent; an empty `projects` answers empty.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn index_transcript_heads(
        &self,
        projects: &[ProjectId],
    ) -> impl Future<Output = Result<BTreeMap<StepId, i32>>> + Send;

    /// Every step of an item run of `projects` whose last `seq` is greater than `after`'s entry
    /// for it (absent counts as -1), in `StepId` order (MOD-112 M3 plan D8). Each comes with its
    /// head and, as keys without text, its transcript-kind events
    /// ([`EventKind::is_transcript`]) whose `seq` is past `after`'s entry, `seq` ascending. A step
    /// whose new events are all of other kinds is listed with no keys, so its cursor still moves.
    /// An empty `projects` answers empty.
    ///
    /// The index job's cursor relies on one invariant (MOD-112 M3 R1): a step's events become
    /// visible in `seq` order, so once a read sees `seq` n no event below n appears later. One
    /// Recorder writes a step's events and flushes them in order, which holds it. A second writer
    /// of a step's events must keep it too: an event that becomes visible below a head already
    /// read is skipped by every pass until the next full reconcile.
    ///
    /// [`EventKind::is_transcript`]: crate::model::EventKind::is_transcript
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn index_transcripts(
        &self,
        projects: &[ProjectId],
        after: &BTreeMap<StepId, i32>,
    ) -> impl Future<Output = Result<Vec<StepTranscript>>> + Send;

    /// The events `keys` name as `(step, seq)`, whole, `(step, seq)` ascending (MOD-112 M3 plan
    /// D8). A key with no row is skipped; `raw` is always `None`, never read. Empty `keys` answer
    /// empty.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn index_events(
        &self,
        keys: &[(StepId, i32)],
    ) -> impl Future<Output = Result<Vec<SessionEvent>>> + Send;
}
