//! `State`'s near-duplicate check rows and `impl MemoryNeighbourStore for MemStore` (MOD-167 M2),
//! `PgStore`'s rules (plan S1, S2, S8, S9).

use super::*;

use crate::model::{MemoryNeighbour, MemoryNeighbourCheck};
use crate::store::memory_neighbours::MemoryNeighbourStore;

impl State {
    /// [`MemoryNeighbourStore::memory_neighbour_checks`]'s body: the `(entry, version)` of every
    /// row of `entries` in `collection` made with exactly `embedder`.
    fn neighbour_checks_made(
        &self,
        collection: &IndexedCollection,
        embedder: &Value,
        entries: &[MemoryEntryId],
    ) -> BTreeSet<(MemoryEntryId, i32)> {
        let name = collection.name();
        self.memory_neighbour_checks
            .iter()
            .filter(|((entry, _, row_collection), (made_with, _))| {
                *row_collection == name && made_with == embedder && entries.contains(entry)
            })
            .map(|((entry, version, _), _)| (*entry, *version))
            .collect()
    }

    /// [`MemoryNeighbourStore::record_memory_neighbours`]'s body: a cosine that is not finite is
    /// refused before anything else, an entry that is gone records nothing, and a row of the same
    /// key is replaced.
    fn record_neighbour_check(&mut self, check: &MemoryNeighbourCheck) -> Result<()> {
        if let Some(bad) = check
            .neighbours
            .iter()
            .find(|score| !score.cosine.is_finite())
        {
            return Err(StoreError::Constraint(format!(
                "a near-duplicate check carries a cosine that is not finite ({}) for {}",
                bad.cosine, bad.entry
            )));
        }
        if !self.memory_entries.contains_key(&check.entry) {
            return Ok(());
        }
        self.memory_neighbour_checks.insert(
            (check.entry, check.version, check.collection.name()),
            (check.embedder.clone(), check.neighbours.clone()),
        );
        Ok(())
    }

    /// [`MemoryNeighbourStore::memory_neighbours`]'s body (plan S8).
    fn neighbours_of(&self, entry: MemoryEntryId) -> Option<Vec<MemoryNeighbour>> {
        let version = self.memory_entries.get(&entry)?.version;
        let mut best: BTreeMap<MemoryEntryId, f32> = BTreeMap::new();
        let mut checked = false;
        for (_, (_, scores)) in self
            .memory_neighbour_checks
            .iter()
            .filter(|((id, row_version, _), _)| *id == entry && *row_version == version)
        {
            checked = true;
            for score in scores {
                best.entry(score.entry)
                    .and_modify(|cosine| *cosine = cosine.max(score.cosine))
                    .or_insert(score.cosine);
            }
        }
        if !checked {
            return None;
        }
        let mut rows: Vec<MemoryNeighbour> = best
            .into_iter()
            .filter_map(|(id, cosine)| {
                let neighbour = self.memory_entries.get(&id)?;
                Some(MemoryNeighbour {
                    entry: id,
                    subject: neighbour.subject.clone(),
                    state: neighbour.state,
                    cosine,
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            b.cosine
                .total_cmp(&a.cosine)
                .then_with(|| a.entry.cmp(&b.entry))
        });
        Some(rows)
    }
}

/// MOD-167 M2: the near-duplicate check rows in memory, `PgStore`'s rules.
impl MemoryNeighbourStore for MemStore {
    async fn memory_neighbour_checks(
        &self,
        collection: &IndexedCollection,
        embedder: &Value,
        entries: &[MemoryEntryId],
    ) -> Result<BTreeSet<(MemoryEntryId, i32)>> {
        Ok(self.read(|state| state.neighbour_checks_made(collection, embedder, entries)))
    }

    async fn record_memory_neighbours(&self, check: &MemoryNeighbourCheck) -> Result<()> {
        self.write(|state| state.record_neighbour_check(check))
    }

    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
    ) -> Result<Option<Vec<MemoryNeighbour>>> {
        Ok(self.read(|state| state.neighbours_of(entry)))
    }
}
