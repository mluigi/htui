//! The index change read on Postgres (MOD-159 M2, plan D3, D4).
//!
//! The `IndexChangesStore` impl lives here, a child of `pg`, as `indexer_lease.rs`'s does, so it
//! reads the pool directly. The predicates are the cache cursor's (`cache/refresh.rs`): a row
//! counts when its stamp is strictly after `since`, and `since` is the server's own clock
//! (`clock_timestamp()`), never the caller's. Item and requirement stamps are the server's
//! (`set_updated_at`); a document's `created_at` is its writer's, so a writer whose clock lags the
//! server's by more than the caller's overlap is left to the full reconcile.
//!
//! One statement of six arms joined by `UNION`, not six round trips: an item edited and given a
//! document version in the same window comes back once, and every arm reads the same snapshot.
//! An item document is listed under the item's project (it joins `item`), which
//! `fk_document_item_project` pins to the document's own anyway.
//!
//! MOD-112 M3 (plan D6, D8, D9) adds a fifth arm, items that gained a note, and the transcript
//! reads. A transcript's cursor is not a clock but each step's last `seq` seen: the heads read is
//! a per-step `max(seq)`, the transcripts read lists the steps past the caller's cursor (bound as
//! two parallel arrays) with their transcript-kind events as keys, and the events read fetches
//! the named rows whole. Only steps of a run with an item are read (`run.item_id IS NOT NULL`),
//! whatever the run's status, kind or phase. `session_event`'s primary key `(run_step_id, seq)`
//! serves the `max(seq)` probe, the `seq > seen` range and the `(step, seq)` lookups, so there
//! is no migration.
//!
//! MOD-167 M1 adds a sixth arm, a memory entry whose `updated_at` is after `since` in any state
//! (a retire moves it), served by `idx_memory_entry_updated_at`.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use htui_core::model::{
    DocumentId, EventKind, IndexChanges, ItemId, MemoryEntryId, Note, ProjectChanges, ProjectId,
    RequirementId, RunId, SessionEvent, StepId, StepTranscript, TranscriptKey,
};
use htui_core::store::{IndexChangesStore, Result, StoreError};
use uuid::Uuid;

use super::PgStore;
use crate::error::map_sqlx;

impl IndexChangesStore for PgStore {
    async fn index_clock(&self) -> Result<DateTime<Utc>> {
        sqlx::query_scalar!(r#"SELECT clock_timestamp() AS "now!""#)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx)
    }

    async fn index_changes(
        &self,
        projects: &[ProjectId],
        since: DateTime<Utc>,
    ) -> Result<IndexChanges> {
        if projects.is_empty() {
            return Ok(IndexChanges::default());
        }
        let asked: Vec<Uuid> = projects.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"
            SELECT 'item' AS "kind!", i.project_id AS "project_id!", i.id AS "id!"
              FROM item i WHERE i.project_id = ANY($1) AND i.updated_at > $2
            UNION
            SELECT 'item', i.project_id, i.id
              FROM document d JOIN item i ON i.id = d.item_id
             WHERE i.project_id = ANY($1) AND d.created_at > $2
            UNION
            SELECT 'requirement', r.project_id, r.id
              FROM requirement r WHERE r.project_id = ANY($1) AND r.updated_at > $2
            UNION
            SELECT 'owner_document', d.project_id, d.id
              FROM document d WHERE d.item_id IS NULL AND d.project_id = ANY($1) AND d.created_at > $2
            UNION
            SELECT 'note', i.project_id, i.id
              FROM item_note n JOIN item i ON i.id = n.item_id
             WHERE i.project_id = ANY($1) AND n.created_at > $2
            UNION
            SELECT 'memory', m.project_id, m.id
              FROM memory_entry m WHERE m.project_id = ANY($1) AND m.updated_at > $2
            "#,
            &asked,
            since,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut changes = IndexChanges::default();
        for row in rows {
            let entry: &mut ProjectChanges = changes
                .projects
                .entry(ProjectId::from_uuid(row.project_id))
                .or_default();
            match row.kind.as_str() {
                "item" => {
                    entry.items.insert(ItemId::from_uuid(row.id));
                }
                "requirement" => {
                    entry.requirements.insert(RequirementId::from_uuid(row.id));
                }
                "owner_document" => {
                    entry.owner_documents.insert(DocumentId::from_uuid(row.id));
                }
                "note" => {
                    entry.noted_items.insert(ItemId::from_uuid(row.id));
                }
                "memory" => {
                    entry
                        .memory_entries
                        .insert(MemoryEntryId::from_uuid(row.id));
                }
                other => {
                    return Err(StoreError::Backend(format!(
                        "index change read answered an unknown kind `{other}`"
                    )));
                }
            }
        }
        Ok(changes)
    }

    async fn index_notes(&self, project: ProjectId) -> Result<Vec<Note>> {
        sqlx::query_as!(
            Note,
            r#"
            SELECT n.id          AS "id: htui_core::model::NoteId",
                   n.item_id     AS "item_id: ItemId",
                   n.body,
                   n.created_by  AS "created_by: htui_core::model::UserId",
                   n.box_id      AS "box_id: htui_core::model::BoxId",
                   n.via_step_id AS "via_step_id: StepId",
                   n.created_at
              FROM item_note n JOIN item i ON i.id = n.item_id
             WHERE i.project_id = $1
             ORDER BY n.created_at, n.id
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    async fn index_transcript_heads(
        &self,
        projects: &[ProjectId],
    ) -> Result<BTreeMap<StepId, i32>> {
        if projects.is_empty() {
            return Ok(BTreeMap::new());
        }
        let asked: Vec<Uuid> = projects.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"
            SELECT s.id AS "step_id!", h.head AS "head!"
              FROM run r
              JOIN run_step s ON s.run_id = r.id
             CROSS JOIN LATERAL (
                   SELECT max(e.seq) AS head FROM session_event e WHERE e.run_step_id = s.id
             ) h
             WHERE r.project_id = ANY($1) AND r.item_id IS NOT NULL AND h.head IS NOT NULL
            "#,
            &asked,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| (StepId::from_uuid(row.step_id), row.head))
            .collect())
    }

    async fn index_transcripts(
        &self,
        projects: &[ProjectId],
        after: &BTreeMap<StepId, i32>,
    ) -> Result<Vec<StepTranscript>> {
        if projects.is_empty() {
            return Ok(Vec::new());
        }
        let asked: Vec<Uuid> = projects.iter().map(|id| id.as_uuid()).collect();
        let (seen_steps, seen): (Vec<Uuid>, Vec<i32>) = after
            .iter()
            .map(|(step, seq)| (step.as_uuid(), *seq))
            .unzip();
        let kinds: Vec<String> = EventKind::ALL
            .iter()
            .filter(|kind| kind.is_transcript())
            .map(|kind| kind.as_str().to_owned())
            .collect();
        // One row per (step, transcript event past the cursor), or one row with no event for a
        // step past the cursor whose new events are all of other kinds (the LEFT JOIN).
        let rows = sqlx::query!(
            r#"
            SELECT r.project_id  AS "project_id!",
                   r.item_id     AS "item_id!",
                   r.id          AS "run_id!",
                   s.id          AS "step_id!",
                   s.phase_name  AS "phase!",
                   h.head        AS "head!",
                   e.seq         AS "seq?",
                   e.turn        AS "turn?",
                   e.kind        AS "kind?: EventKind"
              FROM run r
              JOIN run_step s ON s.run_id = r.id
             CROSS JOIN LATERAL (
                   SELECT max(e.seq) AS head FROM session_event e WHERE e.run_step_id = s.id
             ) h
              LEFT JOIN unnest($2::uuid[], $3::int4[]) AS c(step_id, seen) ON c.step_id = s.id
              LEFT JOIN session_event e
                ON e.run_step_id = s.id AND e.seq > COALESCE(c.seen, -1) AND e.kind = ANY($4)
             WHERE r.project_id = ANY($1) AND r.item_id IS NOT NULL AND h.head IS NOT NULL
               AND h.head > COALESCE(c.seen, -1)
             ORDER BY s.id, e.seq
            "#,
            &asked,
            &seen_steps,
            &seen,
            &kinds,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut listed: BTreeMap<StepId, StepTranscript> = BTreeMap::new();
        for row in rows {
            let step_id = StepId::from_uuid(row.step_id);
            let step = listed.entry(step_id).or_insert_with(|| StepTranscript {
                project_id: ProjectId::from_uuid(row.project_id),
                item_id: ItemId::from_uuid(row.item_id),
                run_id: RunId::from_uuid(row.run_id),
                step_id,
                phase: row.phase,
                head: row.head,
                events: Vec::new(),
            });
            if let (Some(seq), Some(turn), Some(kind)) = (row.seq, row.turn, row.kind) {
                step.events.push(TranscriptKey { seq, turn, kind });
            }
        }
        // Postgres orders UUIDs as `StepId`'s `Ord` does, but the map is the order either way;
        // within a step the rows came `seq` ascending.
        Ok(listed.into_values().collect())
    }

    async fn index_events(&self, keys: &[(StepId, i32)]) -> Result<Vec<SessionEvent>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        // Each key once, as `MemStore` reads them: a repeated key answers its row once.
        let unique: BTreeSet<(StepId, i32)> = keys.iter().copied().collect();
        let (steps, seqs): (Vec<Uuid>, Vec<i32>) = unique
            .into_iter()
            .map(|(step, seq)| (step.as_uuid(), seq))
            .unzip();
        sqlx::query_as!(
            SessionEvent,
            r#"
            SELECT e.run_step_id  AS "run_step_id: StepId",
                   e.seq,
                   e.turn,
                   e.kind         AS "kind: EventKind",
                   e.role         AS "role: htui_core::model::EventRole",
                   e.tool_call_id,
                   e.payload,
                   NULL::jsonb    AS "raw?",
                   e.at
              FROM unnest($1::uuid[], $2::int4[]) AS k(step_id, seq)
              JOIN session_event e ON e.run_step_id = k.step_id AND e.seq = k.seq
             ORDER BY e.run_step_id, e.seq
            "#,
            &steps,
            &seqs,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}
