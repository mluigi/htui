//! The near-duplicate check's rows (MOD-167 M2): one narrow trait beside [`WriteStore`], as
//! [`IndexChangesStore`] is, so the five `ReadStore` implementors do not each grow a read and a
//! write only the indexer and one detail pane make.
//!
//! Two implementors: `MemStore` (`mem.rs`) and `htui-store`'s `PgStore`, and the TUI's `Backend`
//! beside them, which answers the same three methods as `IndexChangesStore`'s offline. Every method
//! is declared `fn … -> impl Future<Output = Result<T>> + Send`, and an implementor writes
//! `async fn`. The rows are derived data, never mirrored into the cache: they go with their entry
//! (`ON DELETE CASCADE`), and a neighbour's own id carries no foreign key, so a gone neighbour is
//! left out when read.
//!
//! The lease holder writes (plan S3): only `Indexer::sync` and `Indexer::sync_changes` query and
//! record. A check is recorded per `(entry, version, collection)`, an older version's row stays,
//! and recording the same key again replaces it (plan S2). A neighbour is a candidate for a person
//! to judge; nothing acts on it (plan D3).
//!
//! [`WriteStore`]: crate::store::WriteStore
//! [`IndexChangesStore`]: crate::store::IndexChangesStore

use std::collections::BTreeSet;
use std::future::Future;

use crate::model::{IndexedCollection, MemoryEntryId, MemoryNeighbour, MemoryNeighbourCheck};
use crate::store::error::Result;

/// What the indexer's near-duplicate check records and the entry detail reads (MOD-167 M2).
pub trait MemoryNeighbourStore: Send + Sync {
    /// The `(entry, version)` pairs among `entries` checked in `collection` with exactly
    /// `embedder` (plan S2): a check made under another model does not count, so the next pass
    /// checks again. Empty `entries` answer empty.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn memory_neighbour_checks(
        &self,
        collection: &IndexedCollection,
        embedder: &serde_json::Value,
        entries: &[MemoryEntryId],
    ) -> impl Future<Output = Result<BTreeSet<(MemoryEntryId, i32)>>> + Send;

    /// Records `check`, or replaces the row of the same `(entry, version, collection)` (plan S2).
    /// An entry that is gone records nothing and answers `Ok(())` (plan S9).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when a neighbour's cosine is not finite; whatever else the
    /// backend reports.
    ///
    /// [`StoreError::Constraint`]: crate::store::StoreError::Constraint
    fn record_memory_neighbours(
        &self,
        check: &MemoryNeighbourCheck,
    ) -> impl Future<Output = Result<()>> + Send;

    /// The neighbours the entry's detail shows (plan S8). `None`: the entry is unknown, or no
    /// collection has checked its current `version`. `Some(rows)`: the union of the current
    /// version's checks across collections, one row per neighbour still present with its highest
    /// cosine and its current subject and state, by cosine descending then id. `Some` of an empty
    /// list: checked, and nothing was near.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
    ) -> impl Future<Output = Result<Option<Vec<MemoryNeighbour>>>> + Send;
}
