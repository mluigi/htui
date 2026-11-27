//! The near-duplicate check rows on Postgres (MOD-167 M2, plan S1, S2, S8, S9;
//! `0061_memory_neighbours.sql`).
//!
//! The `MemoryNeighbourStore` impl lives here, a child of `pg`, as `index_changes.rs`'s does, so it
//! reads the pool directly. `MemStore` keeps the same rules in memory (`mem/memory_neighbours.rs`),
//! and the conformance cases pin that the two agree.
//!
//! A check is one row per `(entry, version, collection)`. Recording the same key again replaces it,
//! and an older version's row stays. A check counts as done only for the embedder it was made with:
//! the `checks` read compares the stored `embedder` as `jsonb` equality, so a collection rebuilt
//! under another model finds nothing checked. A neighbour's id sits inside the `neighbours` array
//! and carries no foreign key; the read joins `memory_entry` and a gone neighbour drops out of it.
//! Nothing here reads `cosine` to decide anything but the order of the rows it answers (plan D3).

use std::collections::BTreeSet;

use htui_core::model::{
    IndexedCollection, MemoryEntryId, MemoryNeighbour, MemoryNeighbourCheck, MemoryState,
};
use htui_core::store::{MemoryNeighbourStore, Result, StoreError};
use uuid::Uuid;

use super::PgStore;
use crate::error::map_sqlx;

/// The foreign key of `memory_neighbour_check.entry_id`: a record that loses the race against the
/// entry's delete is refused by it with `23503`, and that is not an error (plan S9).
const CHECK_ENTRY: &str = "fk_memory_neighbour_check_entry";

impl MemoryNeighbourStore for PgStore {
    async fn memory_neighbour_checks(
        &self,
        collection: &IndexedCollection,
        embedder: &serde_json::Value,
        entries: &[MemoryEntryId],
    ) -> Result<BTreeSet<(MemoryEntryId, i32)>> {
        if entries.is_empty() {
            return Ok(BTreeSet::new());
        }
        let asked: Vec<Uuid> = entries.iter().map(|id| id.as_uuid()).collect();
        let name = collection.name();
        let rows = sqlx::query!(
            r#"
            SELECT entry_id, version
              FROM memory_neighbour_check
             WHERE collection = $1 AND embedder = $2 AND entry_id = ANY($3)
            "#,
            name,
            embedder,
            &asked,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| (MemoryEntryId::from_uuid(row.entry_id), row.version))
            .collect())
    }

    async fn record_memory_neighbours(&self, check: &MemoryNeighbourCheck) -> Result<()> {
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
        let neighbours = serde_json::to_value(&check.neighbours)
            .map_err(|err| StoreError::Backend(format!("encode the neighbours: {err}")))?;
        let name = check.collection.name();
        // The `WHERE EXISTS` leaves an entry that is already gone unrecorded; the foreign key
        // refuses the one deleted between that probe and the insert.
        let recorded = sqlx::query!(
            r#"
            INSERT INTO memory_neighbour_check (entry_id, version, collection, embedder,
                                                neighbours)
            SELECT $1::uuid, $2::int4, $3::text, $4::jsonb, $5::jsonb
             WHERE EXISTS (SELECT 1 FROM memory_entry WHERE id = $1)
            ON CONFLICT (entry_id, version, collection) DO UPDATE
               SET embedder   = EXCLUDED.embedder,
                   neighbours = EXCLUDED.neighbours,
                   checked_at = now()
            "#,
            check.entry.as_uuid(),
            check.version,
            name,
            &check.embedder,
            neighbours,
        )
        .execute(&self.pool)
        .await;
        match recorded {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(db))
                if db.code().as_deref() == Some("23503")
                    && db.constraint() == Some(CHECK_ENTRY) =>
            {
                Ok(())
            }
            Err(err) => Err(map_sqlx(err)),
        }
    }

    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
    ) -> Result<Option<Vec<MemoryNeighbour>>> {
        // One statement, one snapshot: the entry's current `version`, the checks made at it (any
        // collection), their neighbours unpacked and joined to the entries still there, one row
        // per neighbour at its highest cosine. The group with a NULL id holds the neighbours that
        // are gone, whose `max(cosine)` it carries, or, for a check that found nothing, no
        // neighbour at all; either way `row.id?` drops it below. A check always yields a row,
        // and that is what tells "checked" from "not checked": one with no live neighbour answers
        // `Some(vec![])`. No row at all: the entry is unknown or unchecked.
        let rows = sqlx::query!(
            r#"
            SELECT e.id          AS "id?: MemoryEntryId",
                   e.subject     AS "subject?",
                   e.state       AS "state?: MemoryState",
                   max(n.cosine) AS "cosine?"
              FROM memory_entry cur
              JOIN memory_neighbour_check c
                ON c.entry_id = cur.id AND c.version = cur.version
              LEFT JOIN LATERAL jsonb_to_recordset(c.neighbours)
                        AS n(entry uuid, cosine real) ON true
              LEFT JOIN memory_entry e ON e.id = n.entry
             WHERE cur.id = $1
             GROUP BY e.id, e.subject, e.state
             ORDER BY max(n.cosine) DESC NULLS LAST, e.id
            "#,
            entry.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            rows.into_iter()
                .filter_map(|row| {
                    Some(MemoryNeighbour {
                        entry: row.id?,
                        subject: row.subject?,
                        state: row.state?,
                        cosine: row.cosine?,
                    })
                })
                .collect(),
        ))
    }
}
