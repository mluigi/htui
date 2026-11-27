//! The near-duplicate check of a memory entry (MOD-167 M2).
//!
//! When the indexer fills a workspace's collection it asks Qdrant for the entries nearest to each
//! one it has indexed, and records the answer per `(entry, version, collection)`: a
//! [`MemoryNeighbourCheck`]. An older version's check stays (plan S2: MOD-169 reads the history);
//! recording the same key again replaces it, and a check counts as done only for the embedder it
//! was made with, so a collection rebuilt under another model is checked again.
//!
//! Only a lease holder writes one (plan S3): `Indexer::sync` and `Indexer::sync_changes`.
//! Nothing here is a verdict. A neighbour is a candidate for a person to judge; nothing acts on
//! it (plan D3): no code path reads a cosine to write an entry's state, kind or text.

use serde::{Deserialize, Serialize};

use super::{IndexedCollection, MemoryEntryId, MemoryState};

/// One neighbour a check found: the entry and its raw cosine to the checked entry. Serialised
/// with exactly the keys `entry` and `cosine`, the elements of `memory_neighbour_check.neighbours`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MemoryNeighbourScore {
    /// The neighbour entry.
    pub entry: MemoryEntryId,
    /// Qdrant's cosine score between the two entries' points; never floored (plan D4).
    pub cosine: f32,
}

/// What the indexer records after querying the neighbours of one entry's current version in one
/// collection (plan S1, S2).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryNeighbourCheck {
    /// The entry checked.
    pub entry: MemoryEntryId,
    /// The entry's `version` the check was made at.
    pub version: i32,
    /// The collection queried.
    pub collection: IndexedCollection,
    /// The `EmbedderIdentity` of the model the collection holds, as `serde_json` writes it. A
    /// check counts as done only for this exact value.
    pub embedder: serde_json::Value,
    /// The neighbours found, highest cosine first. May be empty: checked, and nothing was near.
    pub neighbours: Vec<MemoryNeighbourScore>,
}

/// One neighbour as the entry's detail shows it (plan S8): a neighbour still present, with its
/// highest cosine across the collections that checked the current version, and its current
/// subject and state.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryNeighbour {
    /// The neighbour entry.
    pub entry: MemoryEntryId,
    /// The neighbour's current subject.
    pub subject: String,
    /// The neighbour's current state; a retired or superseded one is listed too.
    pub state: MemoryState,
    /// The highest cosine any collection's check of the current version found.
    pub cosine: f32,
}
