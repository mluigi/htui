//! `impl ReadStore for PgStore` and the inherent reads beside it (blueprint C.7, C.8): the four
//! the milestone named, plus `agents` (MOD-2 plan D3) and `project_settings` (MOD-2 plan D70).
//!
//! Ordering is `MemStore`'s, because `htui_core::store::conformance` is the spec both backends are
//! written to: `items` by scope position then `(key_prefix, key_number)`, `links` breadth-first
//! over live edges in both directions, `documents` by `(kind, version)`, `notes` by `created_at`,
//! `runs` newest first with steps by `(position, attempt, fanout_index)`, `step_events` by `seq`.
//!
//! Every statement is static text with `$n` placeholders, and every parameter is bound as a
//! primitive - `Uuid`, `&str`, `&[String]`, `i32` - never as an ID newtype or a `str_enum!` enum
//! (blueprint A.8). Result columns come back through the type-override syntax, which only needs
//! `Decode`.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use htui_core::model::IntegrateMode;
use htui_core::model::OwnerDocument;
use htui_core::model::StepRole;
use htui_core::model::{
    Activation, Agent, AgentBox, AgentId, AgentSummary, BatchClose, BatchId, Binding, BindingKey,
    BoundSkill, BoxId, BoxInfo, BoxProfile, BoxRow, BoxTool, CitationKind, CommandQueue,
    CoverageRow, Document, DocumentHead, DocumentId, Gate, GateOutcome, Isolation, Item,
    ItemCitation, ItemFilter, ItemId, ItemKind, ItemKindId, ItemSummary, LinkEdge, LinkGraph,
    LinkKind, MemoryEntry, MemoryEntryId, MemoryKind, MemoryRevision, MemoryState, Note, Persona,
    PersonaId, PersonaPermission, PersonaTools, PhaseAgent, PhaseId, Priority, Project, ProjectId,
    ProjectRef, PromptScope, PromptTemplate, QueueBatch, QueueEntry, QueueRow, QueueRunFact, Repo,
    RepoBoxPath, RepoId, Requirement, RequirementArea, RequirementAreaId, RequirementFilter,
    RequirementId, RequirementRevision, RequirementSpec, RequirementState, Resolution,
    ResolveScope, ResolvedGraph, ResolvedInput, ResolvedPhase, Run, RunId, RunKind, RunMode,
    RunStatus, RunStep, RunStepCommit, RunStepSummary, RunStepTree, RunSummary, Scope,
    SessionEvent, Skill, SkillBindingId, SkillId, SkillVersion, Split, Status, StepGraph,
    StepGraphId, StepGraphPhase, StepId, StepStatus, StepTail, ToolCallCount, UpstreamEntry,
    UserId, VerifyOutcome, WaitingCandidate, Workspace, WorkspaceBoxPath, WorkspaceId,
    WorkspaceProject, WorkspaceSummary,
};
use htui_core::model::{ArtifactLinkKind, LinkedDocument};
use htui_core::model::{
    BoundCommand, BoundEnvPreset, BoundMcp, EnvValue, McpCandidate, McpServer, McpServerId,
    McpTransport, resolve_mcp,
};
use htui_core::model::{
    CloseOutChecklist, CloseOutFacts, CloseOutRecord, CloseOutWaiting, IntegrationState, OpenChild,
};
use htui_core::model::{Command, CommandCandidate, CommandId, resolve_commands};
use htui_core::model::{
    EdgeId, EdgeKind, EdgePredicate, GraphBody, GraphScope, NodeBody, PhasePart, PlanScope,
    StepGraphEdge, SubgraphSource,
};
use htui_core::model::{EnvPreset, EnvPresetCandidate, EnvPresetId, resolve_env_presets};
use htui_core::model::{Integration, RefusedLanding, RunLanding};
use htui_core::model::{PlanStatus, RunPlan, RunPlanId};
use htui_core::model::{RequirementStamp, SuspectReason};
use htui_core::model::{TargetId, TargetSource};
use htui_core::prompt::settings::SettingKey;
use htui_core::qdrant::{QDRANT_URL_KEY, StoredQdrantUrl};
use htui_core::store::{BindingHome, ReadStore, Result, SettingRung, StoreError, StoredSetting};
use serde_json::Value;
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use crate::backend::ScopeKeys;
use crate::error::map_sqlx;
use crate::pg::PgStore;
use crate::pg::rows::{
    CommandBindingRow, EnvPresetBindingRow, EnvPresetRow, KeyedBindingRow, LinkNodeRow,
    ListedBindingRow, McpBindingRow, McpServerRow, MemoryEntryRow, PersonaRow, RunRow,
    SkillBindingRow, StepRow, UpstreamRow,
};
use crate::{MAX_UPSTREAM_HOPS, order_documents};
use htui_core::model::{MemoryEvidence, MemorySource};

/// The `status IN (...)` list of a live run (MOD-125 D2, MOD-144 Δ2) that `waiting_candidates`,
/// `create_run`, `close_out`, `delete_workspace_once` (MOD-147 A1) and 0024's `uq_run_item_live`
/// spell out, because `query!` needs a literal and cannot read a Rust constant.
///
/// Test-only: the query text is the real definition, and
/// `live_runs_literal_matches_run_status` is what keeps it honest against
/// [`RunStatus::is_active`](htui_core::model::RunStatus::is_active).
#[cfg(test)]
const LIVE_RUN_STATUSES: [&str; 5] = [
    "queued",
    "running",
    "awaiting_approval",
    "stopped",
    "waiting",
];

/// The `status IN (...)` list `active_runs` spells out: the top bar's count, the live runs less
/// `stopped` (MOD-125 D2); `waiting` counts (MOD-143 S1).
///
/// Test-only, like [`LIVE_RUN_STATUSES`]: `top_bar_runs_literal_matches_run_status` keeps it
/// honest against [`RunStatus::on_top_bar`](htui_core::model::RunStatus::on_top_bar).
#[cfg(test)]
const TOP_BAR_RUN_STATUSES: [&str; 4] = ["queued", "running", "awaiting_approval", "waiting"];

/// The `Uuid`s of a scope's projects, in scope order (blueprint H.17).
fn project_uuids(scope: &Scope) -> Vec<Uuid> {
    scope
        .project_ids
        .iter()
        .map(|id| id.as_uuid())
        .collect::<Vec<_>>()
}

/// A filter's optional project narrowing as `Uuid`s (blueprint H.16: it narrows, never widens).
fn filter_uuids(ids: Option<&Vec<ProjectId>>) -> Option<Vec<Uuid>> {
    ids.map(|ids| ids.iter().map(|id| id.as_uuid()).collect())
}

impl ReadStore for PgStore {
    /// Every [`ItemFilter`] field in SQL, ordered by scope position then `(key_prefix, key_number)`.
    ///
    /// The scope order is carried in as the same array the `WHERE` uses and recovered with
    /// `array_position`, so the Backlog list renders the statement's order directly.
    ///
    /// MOD-144: `lr` is the item's latest graph run (`kind = 'graph'`, `cancelled` skipped, by
    /// `(queued_at, id)`), projected as `latest_run_status`. The readiness conjunct is `open`, no
    /// non-cancelled graph run (`lr.status IS NULL`) and every live `blocked_by` target released
    /// (`closed`, or its own latest graph run `done`), compared against the wanted boolean so
    /// `ready: Some(false)` selects the *not*-ready items; every term is non-null, so the
    /// comparison stays two-valued. `states` matches [`ItemState::of_landing`] spelled as one
    /// `CASE` (`ItemState::as_str` equals `RunStatus::as_str` where they share a word).
    ///
    /// MOD-133 M2 E3: `ll` is the [`RunLanding`] of `lr`'s own `integration` records (`refused`
    /// wins over any record not `landed | pr_merged`; none, or all landed, is `NULL`), projected
    /// as `latest_run_landing` and read by the `states` `CASE` over a `done` run.
    ///
    /// [`ItemState::of_landing`]: htui_core::model::ItemState::of_landing
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>> {
        if scope.is_empty() {
            return Ok(Vec::new()); // `= ANY('{}')` is false for every row; skip the round trip.
        }
        let projects = project_uuids(scope);
        let narrowed = filter_uuids(filter.project_ids.as_ref());
        let statuses = filter.statuses.as_ref().map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });
        let states = filter.states.as_ref().map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });

        sqlx::query_as!(
            ItemSummary,
            r#"
            SELECT i.id            AS "id: ItemId",
                   i.project_id    AS "project_id: ProjectId",
                   i.kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   i.key           AS "key!",
                   i.key_prefix,
                   i.key_number,
                   i.title,
                   i.status        AS "status: htui_core::model::Status",
                   i.priority,
                   i.required_tags,
                   i.updated_at,
                   i.touched_paths,
                   lr.status       AS "latest_run_status?: htui_core::model::RunStatus",
                   ll.landing      AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM item i
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              -- MOD-133 M2 E3: the landing of the records of that same run.
              LEFT JOIN LATERAL (
                    SELECT CASE WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id AND g.state = 'refused')
                                THEN 'refused'
                                WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id
                                                AND g.state NOT IN ('landed', 'pr_merged'))
                                THEN 'pending' END AS landing
                   ) ll ON true
             WHERE i.project_id = ANY($1)
               AND ($2::uuid[] IS NULL OR i.project_id = ANY($2))
               AND ($3::text[] IS NULL OR i.status = ANY($3))
               AND ($4::text[] IS NULL OR i.required_tags @> $4)
               -- `position`, not ILIKE: the needle is a literal substring, so `%` and `_` in it
               -- must not act as wildcards. `MemStore` uses `contains` and the mirror uses
               -- `instr(lower(..), lower(..))`; all three agree.
               AND ($5::text IS NULL
                    OR position(lower($5::text) in lower(i.key)) > 0
                    OR position(lower($5::text) in lower(i.title)) > 0)
               AND ($6::bool IS NULL OR $6 = (
                        i.status = 'open'
                    AND lr.status IS NULL
                    AND NOT EXISTS (
                        SELECT 1 FROM item_link l JOIN item t ON t.id = l.to_item_id
                         WHERE l.from_item_id = i.id AND l.kind = 'blocked_by'
                           AND l.deleted_at IS NULL AND t.status <> 'closed'
                           -- MOD-133 D7: released = closed, or a latest graph run `done` with every
                           -- integration record landed (none, every `local` run, counts as landed).
                           AND NOT EXISTS (
                               SELECT 1 FROM (SELECT tr.id, tr.status FROM run tr
                                               WHERE tr.item_id = t.id AND tr.kind = 'graph'
                                                 AND tr.status <> 'cancelled'
                                               ORDER BY tr.queued_at DESC, tr.id DESC
                                               LIMIT 1) lt
                                WHERE lt.status = 'done'
                                  AND NOT EXISTS (
                                       SELECT 1 FROM integration g
                                        WHERE g.run_id = lt.id
                                          AND g.state NOT IN ('landed', 'pr_merged'))))))
               AND ($7::text[] IS NULL OR (CASE
                        WHEN i.status = 'closed'  THEN 'closed'
                        WHEN i.status = 'blocked' THEN 'blocked'
                        WHEN lr.status IS NULL    THEN 'open'
                        WHEN lr.status = 'awaiting_approval' THEN 'needs_you'
                        WHEN lr.status = 'waiting' THEN 'running'
                        WHEN lr.status = 'done' AND ll.landing = 'refused' THEN 'land_refused'
                        WHEN lr.status = 'done' AND ll.landing = 'pending' THEN 'landing'
                        ELSE lr.status END) = ANY($7))
             ORDER BY array_position($1, i.project_id), i.key_prefix, i.key_number
            "#,
            &projects[..],
            narrowed.as_deref(),
            statuses.as_deref(),
            filter.tags.as_deref(),
            filter.text.as_deref(),
            filter.ready,
            states.as_deref(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One item with every `item` column, body included.
    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        sqlx::query_as!(
            Item,
            r#"
            SELECT id            AS "id: ItemId",
                   project_id    AS "project_id: ProjectId",
                   kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   key_prefix,
                   key_number,
                   key           AS "key!",
                   title,
                   body,
                   status        AS "status: htui_core::model::Status",
                   priority,
                   required_tags,
                   touched_paths,
                   step_graph_id AS "step_graph_id: htui_core::model::StepGraphId",
                   target_id     AS "target_id: htui_core::model::TargetId",
                   version,
                   created_by    AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at,
                   closed_at,
                   resolution    AS "resolution: htui_core::model::Resolution"
              FROM item WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The link neighbourhood: a recursive walk over live edges in **both** directions, crossing
    /// projects by UUID, with `MIN(depth)` per node - which is the breadth-first depth `MemStore`
    /// produces.
    ///
    /// `UNION` (not `UNION ALL`) plus the `depth < $2` guard is what terminates the walk on a
    /// cycle. `hops = 0` returns the root alone; a tombstoned edge is neither traversed nor
    /// returned.
    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        let root = id.as_uuid();
        let nodes = sqlx::query_as!(
            LinkNodeRow,
            r#"
            WITH RECURSIVE walk(item_id, depth) AS (
                    SELECT $1::uuid, 0
                UNION
                    SELECT CASE WHEN l.from_item_id = w.item_id
                                THEN l.to_item_id ELSE l.from_item_id END,
                           w.depth + 1
                      FROM walk w
                      JOIN item_link l
                        ON (l.from_item_id = w.item_id OR l.to_item_id = w.item_id)
                     WHERE l.deleted_at IS NULL AND w.depth < $2::int
            ),
            node AS (SELECT item_id, MIN(depth) AS depth FROM walk GROUP BY item_id)
            SELECT n.item_id     AS "item_id!: ItemId",
                   i.project_id  AS "project_id!: ProjectId",
                   p.slug        AS "project_slug!",
                   i.key         AS "key!",
                   i.title       AS "title!",
                   i.status      AS "status!: htui_core::model::Status",
                   n.depth       AS "depth!",
                   lr.status     AS "latest_run_status?: htui_core::model::RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                 AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM node n
              JOIN item i    ON i.id = n.item_id
              JOIN project p ON p.id = i.project_id
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             ORDER BY n.depth, i.key
            "#,
            root,
            i32::from(hops),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        // `node` always holds the root, and every other node came out of an `item_link` row whose
        // endpoints are foreign keys into `item`; an empty result therefore means one thing only.
        if nodes.is_empty() {
            return Err(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        }

        let reached: Vec<Uuid> = nodes.iter().map(|node| node.item_id.as_uuid()).collect();
        let edges = sqlx::query!(
            r#"
            SELECT l.from_item_id AS "from_item_id: ItemId",
                   l.to_item_id   AS "to_item_id: ItemId",
                   l.kind         AS "kind: LinkKind"
              FROM item_link l
             WHERE l.deleted_at IS NULL
               AND l.from_item_id = ANY($1) AND l.to_item_id = ANY($1)
            "#,
            &reached[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        // MOD-150 M3 D7: the reached items' live document links, leaves of the walk; ordered by
        // `sort_documents`, not by SQL.
        let documents = sqlx::query_as!(
            LinkedDocument,
            r#"
            SELECT l.from_item_id AS "from_item_id: ItemId",
                   l.kind         AS "kind: ArtifactLinkKind",
                   d.id           AS "document_id: DocumentId",
                   d.project_id   AS "project_id: ProjectId",
                   p.slug         AS project_slug,
                   d.item_id      AS "owner_item: ItemId",
                   i.key          AS "owner_key?",
                   d.kind         AS doc_kind,
                   d.version,
                   (SELECT MAX(x.version) FROM document x
                     WHERE x.project_id = d.project_id
                       AND x.item_id IS NOT DISTINCT FROM d.item_id
                       AND x.kind = d.kind) AS "latest_version!",
                   d.title
              FROM item_artifact_link l
              JOIN document d    ON d.id = l.to_document_id
              JOIN project p     ON p.id = d.project_id
              LEFT JOIN item i   ON i.id = d.item_id
             WHERE l.deleted_at IS NULL AND l.from_item_id = ANY($1)
            "#,
            &reached[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut graph = LinkGraph {
            root: id,
            nodes: nodes.into_iter().map(LinkNodeRow::into_node).collect(),
            edges: edges
                .into_iter()
                .map(|row| LinkEdge {
                    from_item_id: row.from_item_id,
                    to_item_id: row.to_item_id,
                    kind: row.kind,
                })
                .collect(),
            documents,
        };
        graph.sort_documents();
        Ok(graph)
    }

    /// Document heads, `(kind, version)` ascending. `body` is deliberately not in the `SELECT`
    /// list: the sub-tab lists heads and fetches a body only when one is opened.
    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        sqlx::query_as!(
            DocumentHead,
            r#"
            SELECT id                  AS "id: htui_core::model::DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind,
                   version,
                   title,
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by: htui_core::model::UserId",
                   created_at
              FROM document WHERE item_id = $1 ORDER BY kind, version
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Notes, `created_at` ascending with `id` as the tiebreaker so two notes written in the same
    /// transaction keep a stable order across reads.
    async fn notes(&self, id: ItemId) -> Result<Vec<Note>> {
        sqlx::query_as!(
            Note,
            r#"
            SELECT id          AS "id: htui_core::model::NoteId",
                   item_id     AS "item_id: ItemId",
                   body,
                   created_by  AS "created_by: htui_core::model::UserId",
                   box_id      AS "box_id: htui_core::model::BoxId",
                   via_step_id AS "via_step_id: StepId",
                   created_at
              FROM item_note WHERE item_id = $1 ORDER BY created_at, id
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Runs newest first, each with its steps.
    ///
    /// Two statements rather than one `LEFT JOIN` with a row per step: a run with no steps must
    /// still appear, and [`RunSummary`] is a nested shape.
    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        let runs = sqlx::query_as!(
            RunRow,
            r#"
            SELECT r.id               AS "id: RunId",
                   r.item_id          AS "item_id: ItemId",
                   r.project_id       AS "project_id: ProjectId",
                   r.kind             AS "kind: htui_core::model::RunKind",
                   r.mode             AS "mode: htui_core::model::RunMode",
                   r.status           AS "status: htui_core::model::RunStatus",
                   r.target_box_id    AS "target_box_id: htui_core::model::BoxId",
                   r.target_id        AS "target_id?: TargetId",
                   t.name             AS "target_name?",
                   r.target_source    AS "target_source?: TargetSource",
                   r.executing_box_id AS "executing_box_id: htui_core::model::BoxId",
                   COALESCE(b.hostname, '') AS "box_hostname!",
                   r.queued_at,
                   r.started_at,
                   r.finished_at,
                   r.failure,
                   r.parent_run_id    AS "parent_run_id: RunId",
                   r.parent_step_id   AS "parent_step_id: StepId"
              FROM run r
              LEFT JOIN box b ON b.id = COALESCE(r.executing_box_id, r.target_box_id)
              LEFT JOIN target t ON t.id = r.target_id
             WHERE r.item_id = $1
             ORDER BY r.queued_at DESC
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if runs.is_empty() {
            return Ok(Vec::new());
        }

        let run_ids: Vec<Uuid> = runs.iter().map(|run| run.id.as_uuid()).collect();
        let steps = self.step_rows(&run_ids).await?;

        Ok(runs
            .into_iter()
            .map(|run| {
                let own: Vec<RunStepSummary> = steps
                    .iter()
                    .filter(|step| step.run_id == run.id)
                    .cloned()
                    .map(StepRow::into_summary)
                    .collect();
                run.into_summary(own)
            })
            .collect())
    }

    /// The step's replay log, `seq` ascending (ANA-9 §7.5). No rows at all is `Ok(None)`, which
    /// §6.1 reads as "not cached" rather than as an error.
    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        let events = sqlx::query_as!(
            SessionEvent,
            r#"
            SELECT run_step_id AS "run_step_id: StepId",
                   seq,
                   turn,
                   kind         AS "kind: htui_core::model::EventKind",
                   role         AS "role: htui_core::model::EventRole",
                   tool_call_id,
                   payload,
                   raw,
                   at
              FROM session_event WHERE run_step_id = $1 ORDER BY seq
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok((!events.is_empty()).then_some(events))
    }

    /// MOD-43 M2 P3: the step's run and status with its rows from `from` on, in **one
    /// statement**, so the status and the rows share a snapshot and a terminal status never
    /// comes with a row set read before the last flush committed. The `LEFT JOIN` keeps the
    /// step's row when no event matches; its event columns are then all `NULL`, and such a row
    /// carries no event. No `run_step` row at all is `Ok(None)`.
    async fn step_tail(&self, step: StepId, from: i32) -> Result<Option<StepTail>> {
        let rows = sqlx::query!(
            r#"
            SELECT s.run_id        AS "run_id!: RunId",
                   s.status        AS "status!: StepStatus",
                   e.seq           AS "seq?",
                   e.turn          AS "turn?",
                   e.kind          AS "kind?: htui_core::model::EventKind",
                   e.role          AS "role?: htui_core::model::EventRole",
                   e.tool_call_id,
                   e.payload       AS "payload?",
                   e.raw,
                   e.at            AS "at?"
              FROM run_step s
              LEFT JOIN session_event e ON e.run_step_id = s.id AND e.seq >= $2
             WHERE s.id = $1
             ORDER BY e.seq
            "#,
            step.as_uuid(),
            from.max(0),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let Some(first) = rows.first() else {
            return Ok(None);
        };
        let (run, status) = (first.run_id, first.status);
        let mut events = Vec::with_capacity(rows.len());
        for row in rows {
            let (Some(seq), Some(turn), Some(kind), Some(role), Some(payload), Some(at)) =
                (row.seq, row.turn, row.kind, row.role, row.payload, row.at)
            else {
                continue; // the step's row with no event joined
            };
            events.push(SessionEvent {
                run_step_id: step,
                seq,
                turn,
                kind,
                role,
                tool_call_id: row.tool_call_id,
                payload,
                raw: row.raw,
                at,
            });
        }
        Ok(Some(StepTail {
            run,
            status,
            events,
        }))
    }

    // -------------------------------------------------------------------------------------------
    // MOD-2 milestone 9's four reads (`docs/ANA-5.md` §8). Every table they touch is mirrored, so
    // `CacheStore` answers them too and `store::conformance::READ_CASES` runs over both.
    // -------------------------------------------------------------------------------------------

    /// One document **with its body**, or `None` when no row has that id.
    async fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        sqlx::query_as!(
            Document,
            r#"
            SELECT id                  AS "id: DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind,
                   version,
                   title,
                   body,
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by: htui_core::model::UserId",
                   created_at
              FROM document WHERE id = $1 AND item_id IS NOT NULL
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The latest version of each `kind`, **in `kinds` order**; an empty `kinds` is every kind the
    /// item has, in kind byte order.
    ///
    /// `DISTINCT ON (kind) ... ORDER BY kind, version DESC` is the latest-per-kind pick; the
    /// caller's order is then applied in Rust rather than in SQL, because it is an arbitrary
    /// permutation no `ORDER BY` expresses and because Postgres would sort the empty case by
    /// collation where `MemStore` and the mirror sort by bytes
    /// ([`UpstreamEntry::sort_canonical`] gives the argument in full).
    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>> {
        let latest = sqlx::query_as!(
            Document,
            r#"
            SELECT DISTINCT ON (kind)
                   id                  AS "id: DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind,
                   version,
                   title,
                   body,
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by: htui_core::model::UserId",
                   created_at
              FROM document
             WHERE item_id = $1 AND (cardinality($2::text[]) = 0 OR kind = ANY($2))
             ORDER BY kind, version DESC
            "#,
            item.as_uuid(),
            kinds,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(order_documents(latest, kinds))
    }

    /// `docs/ANA-9.md` §7.3 as amended by `docs/ANA-5.md` §4.3, in one round trip.
    ///
    /// `best` is the amendment that matters: the shipped `UNION` dedups whole rows, that is
    /// `(item_id, depth)` pairs, so a diamond emitted its apex twice and the prompt digest became
    /// a function of edge insertion order. `MIN(depth)` collapses it to one row at the nearest
    /// hop. The scope CTE is the workspace's projects, or — with no workspace (`R-ENT-2`) — the
    /// one project the caller named, and it gates only the `summary` projection, never the walk:
    /// an out-of-scope item is still reached and rendered as the `R-PRM-2` stub.
    ///
    /// The `ORDER BY` is there for readability and is **not** the contract:
    /// [`UpstreamEntry::sort_canonical`] re-sorts in Rust, because Postgres orders
    /// `qualified_key` by the database collation and the SQLite mirror by byte value.
    ///
    /// Three of the `!` overrides are load-bearing and were measured one at a time:
    /// `qualified_key` (a `||` expression), `depth` (a `MIN` aggregate) and `in_scope` (an
    /// `IS NOT NULL` predicate). `item_id`, `title` and `status` come through an ordinary inner
    /// join and sqlx types them `NOT NULL` unaided, so the blueprint's "a recursive CTE makes
    /// every column nullable" is true of the computed columns only; theirs are kept for the reason
    /// [`links`](ReadStore::links) keeps its whole set — the inference is the macro's, not the
    /// schema's, and a `!` on a column that is already non-null costs nothing.
    /// `latest_run_status` (MOD-144, the `lr` LATERAL) carries a `?` instead: a `LEFT JOIN`
    /// column is `NULL` for an item with no non-cancelled graph run; so does
    /// `latest_run_landing` (MOD-133 M2 E3), the `CASE` over that run's `integration` records.
    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        // `hops == 0` is no upstream at all - unlike `links(id, 0)`, the root is the step's own
        // item and is never an entry - and the anchor term of the CTE has no depth guard of its
        // own, so the zero case has to be answered before the round trip rather than by the SQL.
        let hops = hops.min(MAX_UPSTREAM_HOPS);
        if hops == 0 {
            return Ok(Vec::new());
        }

        let rows = sqlx::query_as!(
            UpstreamRow,
            r#"
            WITH RECURSIVE up AS (
                    SELECT l.to_item_id AS item_id, 1 AS depth
                      FROM item_link l
                     WHERE l.from_item_id = $1
                       AND l.kind IN ('blocked_by','origin','parent') AND l.deleted_at IS NULL
                UNION
                    SELECT l.to_item_id, up.depth + 1
                      FROM item_link l JOIN up ON l.from_item_id = up.item_id
                     WHERE up.depth < $2::int
                       AND l.kind IN ('blocked_by','origin','parent') AND l.deleted_at IS NULL
            ),
            best AS (SELECT item_id, MIN(depth) AS depth FROM up GROUP BY item_id),
            scope AS (
                    SELECT project_id FROM workspace_project WHERE workspace_id = $3::uuid
                UNION
                    SELECT id FROM project WHERE owner_workspace_id = $3::uuid
                UNION
                    SELECT $4::uuid WHERE $3::uuid IS NULL
            )
            SELECT i.id                       AS "item_id!: ItemId",
                   p.slug || ':' || i.key     AS "qualified_key!",
                   i.title                    AS "title!",
                   i.status                   AS "status!: htui_core::model::Status",
                   best.depth                 AS "depth!",
                   (s.project_id IS NOT NULL) AS "in_scope!",
                   CASE WHEN s.project_id IS NOT NULL THEN d.body END AS "summary?",
                   lr.status                  AS "latest_run_status?: htui_core::model::RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                              AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM best
              JOIN item i    ON i.id = best.item_id
              JOIN project p ON p.id = i.project_id
              LEFT JOIN scope s ON s.project_id = i.project_id
              LEFT JOIN LATERAL (SELECT body FROM document
                                  WHERE item_id = i.id AND kind = 'summary'
                                  ORDER BY version DESC LIMIT 1) d ON TRUE
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             -- The root is the step's own item and is never an entry, and the walk can arrive back
             -- at it: the schema forbids a self-loop only, so `R blocked_by A, A blocked_by R` is
             -- storable and reaches `R` at depth 2. `MemStore` seeds `seen` with the root and so
             -- cannot emit it; the anchor term here starts at the root's *neighbours* and nothing
             -- downstream excludes it, so without this the assembler would be handed the item's own
             -- summary as upstream context (T68, F-52 review, H3).
             WHERE best.item_id <> $1
             -- The key is spelled out rather than referenced as `qualified_key`: the `!` of the
             -- nullability override is part of the quoted output name Postgres sees, so the alias
             -- an `ORDER BY` could use is `"qualified_key!"` and not `qualified_key`.
             ORDER BY best.depth, p.slug || ':' || i.key, i.id
            "#,
            id.as_uuid(),
            i32::from(hops),
            scope.workspace.map(WorkspaceId::as_uuid),
            scope.project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut entries: Vec<UpstreamEntry> =
            rows.into_iter().map(UpstreamRow::into_entry).collect();
        UpstreamEntry::sort_canonical(&mut entries);
        Ok(entries)
    }

    /// One project row with its `settings`, or `None` when no row has that id.
    async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        sqlx::query_as!(
            Project,
            r#"
            SELECT id              AS "id: ProjectId",
                   slug,
                   name,
                   description,
                   type            AS project_type,
                   owner_workspace_id AS "owner_workspace_id: WorkspaceId",
                   secret_provider,
                   secret_scope,
                   settings,
                   target_id       AS "target_id: TargetId",
                   created_by      AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM project WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // ---- ANA-2 §8's five run reads (MOD-4 milestone 1, plan D1) --------------------------------

    /// The whole `run` row, lease columns and all — not [`RunSummary`], which the Runs pane reads
    /// and which carries no lease (blueprint F-S).
    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every step of the run, judge first within its position and attempt: `fanout_index` ascending
    /// puts `-1` before `0` without a special case (ANA-2 §4.5).
    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        sqlx::query_as!(
            RunStep,
            r#"
            SELECT id                  AS "id: StepId",
                   run_id              AS "run_id: RunId",
                   position,
                   attempt,
                   fanout_index,
                   phase_name,
                   agent_id            AS "agent_id: AgentId",
                   model,
                   status              AS "status: StepStatus",
                   gate_outcome        AS "gate_outcome: GateOutcome",
                   gate_note,
                   selected,
                   exit_code,
                   prompt_digest,
                   trim_record,
                   usage,
                   isolation_path,
                   started_at,
                   finished_at,
                   verify_outcome      AS "verify_outcome: VerifyOutcome",
                   verify_exit_code,
                   promoted_at,
                   branch,
                   role                AS "role: StepRole",
                   parent_step_id      AS "parent_step_id: StepId",
                   node_key,
                   updated_at
              FROM run_step
             WHERE run_id = $1
             ORDER BY position, attempt, fanout_index
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        sqlx::query_as!(
            RunStepTree,
            r#"
            SELECT run_step_id AS "run_step_id: StepId",
                   repo_id     AS "repo_id: RepoId",
                   mode        AS "mode: Isolation",
                   path,
                   base_ref,
                   dirty,
                   files_changed
              FROM run_step_tree WHERE run_step_id = $1 ORDER BY repo_id
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        sqlx::query_as!(
            RunStepCommit,
            r#"
            SELECT run_step_id AS "run_step_id: StepId",
                   repo_id     AS "repo_id: RepoId",
                   before_hash,
                   after_hash
              FROM run_step_commit WHERE run_step_id = $1 ORDER BY repo_id
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// ANA-2 §4.2's input resolver as amended by MOD-73 (plan D2): per kind, the newer of the
    /// step-produced pick (fan-out losers excluded, this run's own output preferred) and the
    /// latest hand-written version; one entry per requested kind in request order.
    ///
    /// The rank is written as an explicit `CASE` rather than the `(s.run_id = $2) DESC NULLS LAST`
    /// of §4.2's first sketch, and the mirror's statement carries the same three arms: `DESC NULLS
    /// LAST` over a boolean is not spelled or sorted alike on SQLite, and the two backends have to
    /// agree (blueprint H-14). Two `ROW_NUMBER()` windows rather than `DISTINCT ON`, for the same
    /// reason: the inner one, partitioned by `(kind, produced_by_step_id IS NULL)`, picks each
    /// arm's best; the outer one keeps the higher version per kind. The hand-written arm is keyed
    /// on the column, not on `s.id IS NULL` (MOD-73 plan D3). On Postgres the two coincide
    /// (`fk_document_step ... ON DELETE SET NULL`); the mirror is where they don't.
    ///
    /// MOD-139 D12: a divided part's document is no generic input (its integrate node reads it,
    /// through `{{parts}}`), so the step-produced arm also skips a `role = 'part'` step. The test
    /// sits inside the disjunction, `s.id IS NULL OR (… AND s.role <> 'part')`: a bare
    /// `AND s.role <> 'part'` would drop every hand-written document, whose `s.role` is `NULL`.
    ///
    /// The caller's order is applied in Rust, exactly as
    /// [`documents_of_kinds`](ReadStore::documents_of_kinds) applies it and for the same two
    /// reasons: it is an arbitrary permutation no `ORDER BY` expresses, and the empty-`kinds` case
    /// must be byte order rather than the database collation.
    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        let wanted: Vec<String> = if kinds.is_empty() {
            let mut all = sqlx::query_scalar!(
                "SELECT DISTINCT kind FROM document WHERE item_id = $1",
                item.as_uuid(),
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?;
            all.sort_unstable();
            all
        } else {
            kinds.to_vec()
        };

        let eligible = sqlx::query_as!(
            Document,
            r#"
            SELECT id                  AS "id!: DocumentId",
                   item_id             AS "item_id!: ItemId",
                   kind                AS "kind!",
                   version             AS "version!",
                   title               AS "title!",
                   body                AS "body!",
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by!: UserId",
                   created_at          AS "created_at!"
              FROM (SELECT arm.id,
                           arm.item_id,
                           arm.kind,
                           arm.version,
                           arm.title,
                           arm.body,
                           arm.produced_by_step_id,
                           arm.created_by,
                           arm.created_at,
                           ROW_NUMBER() OVER (
                               PARTITION BY arm.kind
                               ORDER BY arm.version DESC) AS rank_in_kind
                      FROM (SELECT d.id,
                                   d.item_id,
                                   d.kind,
                                   d.version,
                                   d.title,
                                   d.body,
                                   d.produced_by_step_id,
                                   d.created_by,
                                   d.created_at,
                                   ROW_NUMBER() OVER (
                                       PARTITION BY d.kind, d.produced_by_step_id IS NULL
                                       ORDER BY CASE WHEN s.id IS NULL      THEN 2
                                                     WHEN s.run_id = $2     THEN 0
                                                     ELSE 1 END,
                                                d.version DESC) AS rank_in_arm
                              FROM document d
                              LEFT JOIN run_step s ON s.id = d.produced_by_step_id
                             WHERE d.item_id = $1
                               AND d.kind = ANY($3::text[])
                               AND (s.id IS NULL
                                    OR (s.selected IS NOT FALSE AND s.role <> 'part'))) arm
                     WHERE arm.rank_in_arm = 1) ranked
             WHERE rank_in_kind = 1
            "#,
            item.as_uuid(),
            run.as_uuid(),
            &wanted[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let by_kind: BTreeMap<&str, &Document> = eligible
            .iter()
            .map(|document| (document.kind.as_str(), document))
            .collect();
        Ok(wanted
            .iter()
            .map(|kind| ResolvedInput {
                kind: kind.clone(),
                document: by_kind.get(kind.as_str()).map(|&found| found.clone()),
            })
            .collect())
    }

    // ---- ANA-11 §5.1 (MOD-38) ----
    //
    // Every ordering over text is `COLLATE "C"`, which is byte order: the seam promises bytes
    // (blueprint §4.1), and `MemStore` and the mirror compare bytes whatever the database's default
    // collation is. `suspect` is derived in the statement and never stored (plan D11).

    /// The project's one `requirement_spec` row, or `None`.
    async fn requirement_spec(&self, project: ProjectId) -> Result<Option<RequirementSpec>> {
        sqlx::query_as!(
            RequirementSpec,
            r#"
            SELECT project_id AS "project_id: ProjectId",
                   owner_id   AS "owner_id: UserId",
                   preamble,
                   version,
                   updated_at
              FROM requirement_spec WHERE project_id = $1
            "#,
            project.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The project's areas in `(position, code)` order.
    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>> {
        sqlx::query_as!(
            RequirementArea,
            r#"
            SELECT id         AS "id: RequirementAreaId",
                   project_id AS "project_id: ProjectId",
                   code,
                   title,
                   description,
                   position,
                   updated_at
              FROM requirement_area
             WHERE project_id = $1
             ORDER BY position, code COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every [`RequirementFilter`] field in SQL, the way `items` binds [`ItemFilter`] (plan D14),
    /// in MOD-149 D6's list order: `area_code` by bytes, the key's number path as an `int[]`
    /// (whose order is `Vec<i32>`'s, so `R-ENT-1.1` follows `R-ENT-1` and `R-ENT-10` follows
    /// `R-ENT-9`), then the key by bytes.
    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        let states = filter.states.as_ref().map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });
        let priorities = filter.priorities.as_ref().map(|list| {
            list.iter()
                .map(|p| p.as_str().to_owned())
                .collect::<Vec<_>>()
        });

        sqlx::query_as!(
            Requirement,
            r#"
            SELECT r.id         AS "id: RequirementId",
                   r.project_id AS "project_id: ProjectId",
                   r.area_id    AS "area_id: RequirementAreaId",
                   r.area_code,
                   r.number,
                   r.key        AS "key!",
                   r.refines_id AS "refines_id: RequirementId",
                   r.child_number,
                   r.body,
                   r.rationale,
                   r.priority   AS "priority: Priority",
                   r.state      AS "state: RequirementState",
                   r.version,
                   r.created_by AS "created_by: UserId",
                   r.created_at,
                   r.updated_at
              FROM requirement r
             WHERE r.project_id = $1
               AND ($2::text[] IS NULL OR r.area_code = ANY($2))
               AND ($3::text[] IS NULL OR r.state = ANY($3))
               AND ($4::text[] IS NULL OR r.priority = ANY($4))
               -- A literal substring, as in `items`: `position`, not ILIKE.
               AND ($5::text IS NULL
                    OR position(lower($5::text) in lower(r.key)) > 0
                    OR position(lower($5::text) in lower(r.body)) > 0)
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C"
            "#,
            project.as_uuid(),
            filter.area_codes.as_deref(),
            states.as_deref(),
            priorities.as_deref(),
            filter.text.as_deref(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One requirement with every column.
    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>> {
        sqlx::query_as!(
            Requirement,
            r#"
            SELECT id         AS "id: RequirementId",
                   project_id AS "project_id: ProjectId",
                   area_id    AS "area_id: RequirementAreaId",
                   area_code,
                   number,
                   key        AS "key!",
                   refines_id AS "refines_id: RequirementId",
                   child_number,
                   body,
                   rationale,
                   priority   AS "priority: Priority",
                   state      AS "state: RequirementState",
                   version,
                   created_by AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM requirement WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Always `Some`: Postgres holds every revision, so an unknown id is an empty history rather
    /// than "not cached" (plan D12).
    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        sqlx::query_as!(
            RequirementRevision,
            r#"
            SELECT requirement_id     AS "requirement_id: RequirementId",
                   version,
                   body,
                   rationale,
                   priority           AS "priority: Priority",
                   state              AS "state: RequirementState",
                   author_id          AS "author_id: UserId",
                   box_id             AS "box_id: BoxId",
                   reason,
                   amended_by_item_id AS "amended_by_item_id: ItemId",
                   created_at
              FROM requirement_revision
             WHERE requirement_id = $1
             ORDER BY version
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map(Some)
        .map_err(map_sqlx)
    }

    /// MOD-163 plan D6: one project's entries, newest update first (`updated_at DESC, id`), the
    /// state filter bound as text (`None` every state; `Some(vec![])` none, as `= ANY('{}')`).
    /// Always `Some`: Postgres holds every entry (only the cache answers `None`, plan D7).
    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        let states = states.map(|list| {
            list.iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>()
        });
        sqlx::query_as!(
            MemoryEntryRow,
            r#"
            SELECT id            AS "id: MemoryEntryId",
                   project_id    AS "project_id: ProjectId",
                   kind          AS "kind: MemoryKind",
                   subject,
                   body,
                   state         AS "state: MemoryState",
                   version,
                   confirmed_at,
                   superseded_by AS "superseded_by: MemoryEntryId",
                   created_by    AS "created_by: UserId",
                   created_at,
                   updated_at,
                   source        AS "source: MemorySource",
                   run_id        AS "run_id: RunId",
                   step_id       AS "step_id: StepId",
                   item_id       AS "item_id: ItemId",
                   agent_id      AS "agent_id: AgentId",
                   model,
                   commit_hash,
                   evidence      AS "evidence: Json<MemoryEvidence>",
                   shown_steps,
                   shown_done,
                   shown_failed,
                   trusted,
                   person_touched,
                   suspect_reason AS "suspect_reason: SuspectReason",
                   suspect_since,
                   suspect_note,
                   pin_repo_id   AS "pin_repo_id: RepoId",
                   pin_commit,
                   pin_paths,
                   pin_box_id    AS "pin_box_id: BoxId",
                   requirement_stamps AS "requirement_stamps: Json<Vec<RequirementStamp>>",
                   baseline_shown,
                   baseline_failed
              FROM memory_entry
             WHERE project_id = $1
               AND ($2::text[] IS NULL OR state = ANY($2))
             ORDER BY updated_at DESC, id
            "#,
            project.as_uuid(),
            states.as_deref(),
        )
        .fetch_all(&self.pool)
        .await
        .map(|rows| Some(rows.into_iter().map(MemoryEntry::from).collect()))
        .map_err(map_sqlx)
    }

    /// MOD-163 plan D6: one entry's history in `version` order. Always `Some`: an unknown id is
    /// an empty history, as for [`requirement_revisions`](ReadStore::requirement_revisions).
    async fn memory_revisions(&self, id: MemoryEntryId) -> Result<Option<Vec<MemoryRevision>>> {
        sqlx::query_as!(
            MemoryRevision,
            r#"
            SELECT entry_id  AS "entry_id: MemoryEntryId",
                   version,
                   kind      AS "kind: MemoryKind",
                   subject,
                   body,
                   state     AS "state: MemoryState",
                   author_id AS "author_id: UserId",
                   box_id    AS "box_id: BoxId",
                   reason,
                   created_at
              FROM memory_entry_revision
             WHERE entry_id = $1
             ORDER BY version
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map(Some)
        .map_err(map_sqlx)
    }

    /// MOD-147 D1: the workspace's scope row, by `owner_workspace_id` (unique).
    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        crate::pg::write::scope_row_id(&self.pool, workspace).await
    }

    /// MOD-147 D2: the project's owner documents (`item_id IS NULL`), bodies included, in
    /// `(kind bytes, version)` order — `COLLATE "C"`, as `MemStore` and the mirror sort bytes.
    async fn owner_documents(&self, project: ProjectId) -> Result<Vec<OwnerDocument>> {
        sqlx::query_as!(
            OwnerDocument,
            r#"
            SELECT id                  AS "id: DocumentId",
                   project_id          AS "project_id: ProjectId",
                   kind,
                   version,
                   title,
                   body,
                   produced_by_step_id AS "produced_by_step_id: StepId",
                   created_by          AS "created_by: UserId",
                   created_at
              FROM document
             WHERE project_id = $1 AND item_id IS NULL
             ORDER BY kind COLLATE "C", version
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-139 D4: the run's revisions, `revision` order.
    async fn run_plans(&self, run: RunId) -> Result<Vec<RunPlan>> {
        sqlx::query_as!(
            RunPlan,
            r#"
            SELECT id              AS "id: RunPlanId",
                   run_id          AS "run_id: RunId",
                   revision,
                   planner_step_id AS "planner_step_id: StepId",
                   scope           AS "scope: PlanScope",
                   status          AS "status: PlanStatus",
                   base_position,
                   base_refs,
                   body,
                   digest,
                   created_at,
                   updated_at
              FROM run_plan
             WHERE run_id = $1
             ORDER BY revision
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-130 M1 P10: name byte order (`COLLATE "C"`), then id; retired rows included.
    async fn targets(&self) -> Result<Vec<htui_core::model::Target>> {
        sqlx::query_as!(
            htui_core::model::Target,
            r#"
            SELECT id          AS "id: htui_core::model::TargetId",
                   name,
                   kind        AS "kind: htui_core::model::TargetKind",
                   locator,
                   box_id      AS "box_id: BoxId",
                   probed_at,
                   probed_by_box_id AS "probed_by: BoxId",
                   probe_error,
                   image_digest,
                   retired_at,
                   created_at,
                   updated_at
              FROM target
             ORDER BY name COLLATE "C", id
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    async fn target(&self, id: TargetId) -> Result<htui_core::model::Target> {
        sqlx::query_as!(
            htui_core::model::Target,
            r#"
            SELECT id          AS "id: htui_core::model::TargetId",
                   name,
                   kind        AS "kind: htui_core::model::TargetKind",
                   locator,
                   box_id      AS "box_id: BoxId",
                   probed_at,
                   probed_by_box_id AS "probed_by: BoxId",
                   probe_error,
                   image_digest,
                   retired_at,
                   created_at,
                   updated_at
              FROM target
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "target",
            id: id.to_string(),
        })
    }

    /// The item's live citations, each joined to the requirement as it is now, in the
    /// requirement's list order ([`requirements`](ReadStore::requirements)), then `kind`.
    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        let rows = sqlx::query!(
            r#"
            SELECT r.id                   AS "id!: RequirementId",
                   r.project_id           AS "project_id!: ProjectId",
                   r.area_id              AS "area_id!: RequirementAreaId",
                   r.area_code            AS "area_code!",
                   r.number               AS "number?",
                   r.key                  AS "key!",
                   r.refines_id           AS "refines_id?: RequirementId",
                   r.child_number         AS "child_number?",
                   r.body                 AS "body!",
                   r.rationale            AS "rationale!",
                   r.priority             AS "priority!: Priority",
                   r.state                AS "state!: RequirementState",
                   r.version              AS "version!",
                   r.created_by           AS "created_by!: UserId",
                   r.created_at           AS "created_at!",
                   r.updated_at           AS "updated_at!",
                   ir.kind                AS "kind!: CitationKind",
                   ir.requirement_version AS "requirement_version!",
                   ir.proposed_by_step_id AS "proposed_by_step_id?: StepId",
                   r.version > ir.requirement_version AS "suspect!"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
             WHERE ir.item_id = $1 AND ir.deleted_at IS NULL
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C",
                      ir.kind COLLATE "C"
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| ItemCitation {
                requirement: Requirement {
                    id: row.id,
                    project_id: row.project_id,
                    area_id: row.area_id,
                    area_code: row.area_code,
                    number: row.number,
                    key: row.key,
                    refines_id: row.refines_id,
                    child_number: row.child_number,
                    body: row.body,
                    rationale: row.rationale,
                    priority: row.priority,
                    state: row.state,
                    version: row.version,
                    created_by: row.created_by,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                },
                kind: row.kind,
                requirement_version: row.requirement_version,
                proposed_by_step_id: row.proposed_by_step_id,
                suspect: row.suspect,
            })
            .collect())
    }

    /// The requirement's live citations, each joined to the citing item's summary and
    /// resolution, in `(key_prefix, key_number, item id, kind)` order. The summary's
    /// `latest_run_status` is the item's latest graph run (MOD-144, the `lr` LATERAL; the run
    /// alias is `gr` because `r` is the requirement).
    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>> {
        let rows = sqlx::query!(
            r#"
            SELECT i.id                   AS "id!: ItemId",
                   i.project_id           AS "project_id!: ProjectId",
                   i.kind_id              AS "kind_id!: ItemKindId",
                   i.key                  AS "key!",
                   i.key_prefix           AS "key_prefix!",
                   i.key_number           AS "key_number!",
                   i.title                AS "title!",
                   i.status               AS "status!: Status",
                   i.priority             AS "priority!",
                   i.required_tags        AS "required_tags!",
                   i.updated_at           AS "updated_at!",
                   i.touched_paths        AS "touched_paths!",
                   i.resolution           AS "resolution?: Resolution",
                   ir.kind                AS "kind!: CitationKind",
                   ir.requirement_version AS "requirement_version!",
                   r.version > ir.requirement_version AS "suspect!",
                   lr.status              AS "latest_run_status?: RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                          AS "latest_run_landing?: RunLanding"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
              JOIN item i        ON i.id = ir.item_id
              LEFT JOIN LATERAL (
                    SELECT gr.id, gr.status FROM run gr
                     WHERE gr.item_id = i.id AND gr.kind = 'graph' AND gr.status <> 'cancelled'
                     ORDER BY gr.queued_at DESC, gr.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE ir.requirement_id = $1 AND ir.deleted_at IS NULL
             ORDER BY i.key_prefix COLLATE "C", i.key_number, i.id, ir.kind COLLATE "C"
            "#,
            requirement.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| CoverageRow {
                item: ItemSummary {
                    id: row.id,
                    project_id: row.project_id,
                    kind_id: row.kind_id,
                    key: row.key,
                    key_prefix: row.key_prefix,
                    key_number: row.key_number,
                    title: row.title,
                    status: row.status,
                    priority: row.priority,
                    required_tags: row.required_tags,
                    updated_at: row.updated_at,
                    touched_paths: row.touched_paths,
                    latest_run_status: row.latest_run_status,
                    latest_run_landing: row.latest_run_landing,
                },
                kind: row.kind,
                resolution: row.resolution,
                requirement_version: row.requirement_version,
                suspect: row.suspect,
            })
            .collect())
    }

    /// MOD-118 M1 D2: every live citation of every requirement of `project` in one statement:
    /// [`requirement_coverage`](ReadStore::requirement_coverage)'s select list with the
    /// requirement's id, ordered by [`requirements`](ReadStore::requirements)' list order then
    /// the per-requirement order. `uq_requirement_key` leads with `project_id`, so it serves the
    /// project filter.
    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(RequirementId, CoverageRow)>> {
        let rows = sqlx::query!(
            r#"
            SELECT r.id                   AS "requirement_id!: RequirementId",
                   i.id                   AS "id!: ItemId",
                   i.project_id           AS "project_id!: ProjectId",
                   i.kind_id              AS "kind_id!: ItemKindId",
                   i.key                  AS "key!",
                   i.key_prefix           AS "key_prefix!",
                   i.key_number           AS "key_number!",
                   i.title                AS "title!",
                   i.status               AS "status!: Status",
                   i.priority             AS "priority!",
                   i.required_tags        AS "required_tags!",
                   i.updated_at           AS "updated_at!",
                   i.touched_paths        AS "touched_paths!",
                   i.resolution           AS "resolution?: Resolution",
                   ir.kind                AS "kind!: CitationKind",
                   ir.requirement_version AS "requirement_version!",
                   r.version > ir.requirement_version AS "suspect!",
                   lr.status              AS "latest_run_status?: RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = lr.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = lr.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                          AS "latest_run_landing?: RunLanding"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
              JOIN item i        ON i.id = ir.item_id
              LEFT JOIN LATERAL (
                    SELECT gr.id, gr.status FROM run gr
                     WHERE gr.item_id = i.id AND gr.kind = 'graph' AND gr.status <> 'cancelled'
                     ORDER BY gr.queued_at DESC, gr.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE r.project_id = $1 AND ir.deleted_at IS NULL
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C",
                      r.id,
                      i.key_prefix COLLATE "C", i.key_number, i.id, ir.kind COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| {
                (
                    row.requirement_id,
                    CoverageRow {
                        item: ItemSummary {
                            id: row.id,
                            project_id: row.project_id,
                            kind_id: row.kind_id,
                            key: row.key,
                            key_prefix: row.key_prefix,
                            key_number: row.key_number,
                            title: row.title,
                            status: row.status,
                            priority: row.priority,
                            required_tags: row.required_tags,
                            updated_at: row.updated_at,
                            touched_paths: row.touched_paths,
                            latest_run_status: row.latest_run_status,
                            latest_run_landing: row.latest_run_landing,
                        },
                        kind: row.kind,
                        resolution: row.resolution,
                        requirement_version: row.requirement_version,
                        suspect: row.suspect,
                    },
                )
            })
            .collect())
    }

    /// MOD-149 D7: every requirement refining `id`, nested or across owners, from any project,
    /// in [`requirements`](ReadStore::requirements)' list order then `id`. `uq_requirement_child`
    /// leads with `refines_id`, so it serves the lookup.
    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>> {
        sqlx::query_as!(
            Requirement,
            r#"
            SELECT r.id         AS "id: RequirementId",
                   r.project_id AS "project_id: ProjectId",
                   r.area_id    AS "area_id: RequirementAreaId",
                   r.area_code,
                   r.number,
                   r.key        AS "key!",
                   r.refines_id AS "refines_id: RequirementId",
                   r.child_number,
                   r.body,
                   r.rationale,
                   r.priority   AS "priority: Priority",
                   r.state      AS "state: RequirementState",
                   r.version,
                   r.created_by AS "created_by: UserId",
                   r.created_at,
                   r.updated_at
              FROM requirement r
             WHERE r.refines_id = $1
             ORDER BY r.area_code COLLATE "C",
                      string_to_array(split_part(r.key, '-', 3), '.')::int[],
                      r.key COLLATE "C",
                      r.id
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-72 plan D2, D3: per `(step, tool_kind)`, the item's `tool_call` rows. The kind is
    /// guarded by `jsonb_typeof` (blueprint E3): `->>` alone turns a number into its text, where
    /// `MemStore` and the mirror answer `other`.
    async fn tool_call_counts(&self, item: ItemId) -> Result<Vec<ToolCallCount>> {
        let rows = sqlx::query!(
            r#"
            SELECT e.run_step_id AS "step!: StepId",
                   CASE WHEN jsonb_typeof(e.payload->'tool_kind') = 'string'
                        THEN e.payload->>'tool_kind' ELSE 'other' END AS "tool_kind!",
                   COUNT(*) AS "calls!"
              FROM session_event e
              JOIN run_step s ON s.id = e.run_step_id
              JOIN run r      ON r.id = s.run_id
             WHERE r.item_id = $1 AND e.kind = 'tool_call'
             GROUP BY 1, 2
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut counts: Vec<ToolCallCount> = rows
            .into_iter()
            .map(|row| ToolCallCount {
                step: row.step,
                tool_kind: row.tool_kind,
                // Blueprint H-5, E4: saturate; an `as` would wrap silently.
                calls: u32::try_from(row.calls).unwrap_or(u32::MAX),
            })
            .collect();
        ToolCallCount::sort_canonical(&mut counts);
        Ok(counts)
    }

    /// MOD-69 plan D1, D2: five reads — the candidate items, their active runs, those runs' steps,
    /// their latest graph run's refused records (MOD-133 M2 E4) and their close-out rows (MOD-135
    /// S1, S2) — grouped and ordered by `WaitingCandidate::assemble`. A display read: the
    /// statements need not share a snapshot (blueprint H-7). The run read's `status IN (...)` is
    /// `LIVE_RUN_STATUSES`' literal (blueprint H-24). A candidate is `blocked`, owns a run at
    /// `awaiting_approval` (MOD-144), is `open` over a latest graph run (`kind = 'graph'`,
    /// `cancelled` skipped, by `(queued_at, id)`) that is `done` and holds a `refused` record
    /// (MOD-133 M2 E4), or waits for its close-out: `open`, no live graph run, and that latest run
    /// `done` with every record `landed | pr_merged | pr_closed` (MOD-135 S1).
    async fn waiting_candidates(&self, scope: &Scope) -> Result<Vec<WaitingCandidate>> {
        if scope.is_empty() {
            return Ok(Vec::new());
        }
        let projects = project_uuids(scope);
        let items = sqlx::query_as!(
            Item,
            r#"
            SELECT i.id            AS "id: ItemId",
                   i.project_id    AS "project_id: ProjectId",
                   i.kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   i.key_prefix,
                   i.key_number,
                   i.key           AS "key!",
                   i.title,
                   i.body,
                   i.status        AS "status: htui_core::model::Status",
                   i.priority,
                   i.required_tags,
                   i.touched_paths,
                   i.step_graph_id AS "step_graph_id: htui_core::model::StepGraphId",
                   i.target_id     AS "target_id: htui_core::model::TargetId",
                   i.version,
                   i.created_by    AS "created_by: htui_core::model::UserId",
                   i.created_at,
                   i.updated_at,
                   i.closed_at,
                   i.resolution    AS "resolution: htui_core::model::Resolution"
              FROM item i
             WHERE i.project_id = ANY($1)
               AND (i.status = 'blocked'
                    OR EXISTS (SELECT 1 FROM run r
                                WHERE r.item_id = i.id AND r.status = 'awaiting_approval')
                    OR (i.status = 'open'
                        AND EXISTS (
                            SELECT 1 FROM (SELECT r.id, r.status FROM run r
                                            WHERE r.item_id = i.id AND r.kind = 'graph'
                                              AND r.status <> 'cancelled'
                                            ORDER BY r.queued_at DESC, r.id DESC
                                            LIMIT 1) lr
                              JOIN integration g ON g.run_id = lr.id
                             WHERE lr.status = 'done' AND g.state = 'refused'))
                    OR (i.status = 'open'
                        AND NOT EXISTS (
                            SELECT 1 FROM run lv
                             WHERE lv.item_id = i.id AND lv.kind = 'graph'
                               AND lv.status IN ('queued','running','awaiting_approval','stopped','waiting'))
                        AND EXISTS (
                            SELECT 1 FROM (SELECT r.id, r.status FROM run r
                                            WHERE r.item_id = i.id AND r.kind = 'graph'
                                              AND r.status <> 'cancelled'
                                            ORDER BY r.queued_at DESC, r.id DESC
                                            LIMIT 1) lr
                             WHERE lr.status = 'done'
                               AND NOT EXISTS (
                                   SELECT 1 FROM integration g
                                    WHERE g.run_id = lr.id
                                      AND g.state NOT IN ('landed','pr_merged','pr_closed')))))
            "#,
            &projects[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if items.is_empty() {
            return Ok(Vec::new());
        }

        let item_ids: Vec<Uuid> = items.iter().map(|item| item.id.as_uuid()).collect();
        let runs = sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run
             WHERE item_id = ANY($1)
               AND status IN ('queued','running','awaiting_approval','stopped','waiting')
            "#,
            &item_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let run_ids: Vec<Uuid> = runs.iter().map(|run| run.id.as_uuid()).collect();
        let steps = if run_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as!(
                RunStep,
                r#"
                SELECT id                  AS "id: StepId",
                       run_id              AS "run_id: RunId",
                       position,
                       attempt,
                       fanout_index,
                       phase_name,
                       agent_id            AS "agent_id: AgentId",
                       model,
                       status              AS "status: StepStatus",
                       gate_outcome        AS "gate_outcome: GateOutcome",
                       gate_note,
                       selected,
                       exit_code,
                       prompt_digest,
                       trim_record,
                       usage,
                       isolation_path,
                       started_at,
                       finished_at,
                       verify_outcome      AS "verify_outcome: VerifyOutcome",
                       verify_exit_code,
                       promoted_at,
                       branch,
                       role                AS "role: StepRole",
                       parent_step_id      AS "parent_step_id: StepId",
                       node_key,
                       updated_at
                  FROM run_step
                 WHERE run_id = ANY($1)
                "#,
                &run_ids[..],
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?
        };

        // MOD-133 M2 E4: the refused records of each open candidate's latest graph run, when that
        // run is `done` (the item filter's third arm, record by record). `refusal` is non-null
        // on a `refused` record (`chk_integration_refusal`).
        let refused = sqlx::query!(
            r#"
            SELECT i.id            AS "item_id!: ItemId",
                   lr.id           AS "run!: RunId",
                   g.repo_id       AS "repo!: RepoId",
                   rp.name         AS "repo_name!",
                   g.mode          AS "mode!: IntegrateMode",
                   g.target_branch AS "target_branch!",
                   g.refusal       AS "refusal!",
                   g.updated_at    AS "since!",
                   lr.queued_at    AS "run_queued_at!"
              FROM item i
              JOIN LATERAL (
                    SELECT r.id, r.status, r.queued_at FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              JOIN integration g ON g.run_id = lr.id AND g.state = 'refused'
              JOIN repo rp       ON rp.id = g.repo_id
             WHERE i.id = ANY($1) AND i.status = 'open' AND lr.status = 'done'
            "#,
            &item_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(|row| {
            (
                row.item_id,
                RefusedLanding {
                    run: row.run,
                    repo: row.repo,
                    repo_name: row.repo_name,
                    mode: row.mode,
                    target_branch: row.target_branch,
                    refusal: row.refusal,
                    since: row.since,
                    run_queued_at: row.run_queued_at,
                },
            )
        })
        .collect();

        // MOD-135 S1, S2: the close-out row of each candidate the item filter's fourth arm let in,
        // since the later of its latest graph run's `updated_at` and every record's
        // (`GREATEST` ignores the `NULL` of a run with no records).
        let close_outs = sqlx::query!(
            r#"
            SELECT i.id         AS "item_id!: ItemId",
                   lr.id        AS "run!: RunId",
                   lr.queued_at AS "run_queued_at!",
                   GREATEST(lr.updated_at,
                            (SELECT MAX(g.updated_at) FROM integration g WHERE g.run_id = lr.id))
                                AS "since!"
              FROM item i
              JOIN LATERAL (
                    SELECT r.id, r.status, r.queued_at, r.updated_at FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE i.id = ANY($1) AND i.status = 'open' AND lr.status = 'done'
               AND NOT EXISTS (
                   SELECT 1 FROM run lv
                    WHERE lv.item_id = i.id AND lv.kind = 'graph'
                      AND lv.status IN ('queued','running','awaiting_approval','stopped','waiting'))
               AND NOT EXISTS (
                   SELECT 1 FROM integration g
                    WHERE g.run_id = lr.id
                      AND g.state NOT IN ('landed','pr_merged','pr_closed'))
            "#,
            &item_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(|row| {
            (
                row.item_id,
                CloseOutWaiting {
                    run: row.run,
                    run_queued_at: row.run_queued_at,
                    since: row.since,
                },
            )
        })
        .collect();
        Ok(WaitingCandidate::assemble(
            scope, items, runs, steps, refused, close_outs,
        ))
    }

    /// MOD-135 S5: the close-out checklist. Five reads (the item, its runs, their records with
    /// each repo's name, the item's citations, the live `parent` links into it), then
    /// [`CloseOutChecklist::assemble`]. A display read: the statements need not share a snapshot.
    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist> {
        let Some(row) = self.item(item).await? else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        };
        let runs = sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run
             WHERE item_id = $1
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let records = sqlx::query!(
            r#"
            SELECT g.run_id        AS "run_id: RunId",
                   g.repo_id       AS "repo_id: RepoId",
                   g.project_id    AS "project_id: ProjectId",
                   g.mode          AS "mode: IntegrateMode",
                   g.remote,
                   g.target_branch,
                   g.state         AS "state: IntegrationState",
                   g.refusal,
                   g.landed_hash,
                   g.pr_ref,
                   g.pr_url,
                   g.created_at,
                   g.updated_at,
                   rp.name         AS "repo_name",
                   r.queued_at     AS "run_queued_at"
              FROM integration g
              JOIN run r  ON r.id = g.run_id
              JOIN repo rp ON rp.id = g.repo_id
             WHERE r.item_id = $1
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(|row| CloseOutRecord {
            record: Integration {
                run_id: row.run_id,
                repo_id: row.repo_id,
                project_id: row.project_id,
                mode: row.mode,
                remote: row.remote,
                target_branch: row.target_branch,
                state: row.state,
                refusal: row.refusal,
                landed_hash: row.landed_hash,
                pr_ref: row.pr_ref,
                pr_url: row.pr_url,
                created_at: row.created_at,
                updated_at: row.updated_at,
            },
            repo_name: row.repo_name,
            run_queued_at: row.run_queued_at,
        })
        .collect();
        let citations = self.item_requirements(item).await?;
        let children = sqlx::query_as!(
            OpenChild,
            r#"
            SELECT c.id         AS "item: ItemId",
                   c.project_id AS "project_id: ProjectId",
                   c.key        AS "key!",
                   c.status     AS "status: Status"
              FROM item_link l
              JOIN item c ON c.id = l.from_item_id
             WHERE l.to_item_id = $1 AND l.kind = 'parent' AND l.deleted_at IS NULL
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(CloseOutChecklist::assemble(CloseOutFacts {
            item: row,
            runs,
            records,
            citations,
            children,
        }))
    }
}

/// The reads `Backend` dispatches over that are not [`ReadStore`] methods.
///
/// ANA-9 §6.1 is quoted verbatim in `htui_core::store::traits` and has none of them, so they stay
/// inherent - the same signatures `MemStore` and (from T3) `CacheStore` carry, which is what
/// lets `Backend` dispatch over three arms without a fourth trait (MOD-1 blueprint B.7).
///
/// MOD-2's `agents` is inherent for a second reason on top of that one: `agent` and `agent_box`
/// are absent from the mirrored table list (`docs/ANA-9.md` §4.4), so `CacheStore` could not
/// answer it at all and `Backend::agents` refuses while offline (MOD-2 plan D3, D14).
impl PgStore {
    /// Every workspace with its projects, ordered by name then by `workspace_project.position`.
    ///
    /// One statement with two `LEFT JOIN`s, grouped in Rust: a workspace with no projects still
    /// gets a row, and grouping by the id rather than by adjacency keeps the result correct even
    /// if two workspaces share a name.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        let rows = sqlx::query!(
            r#"
            SELECT w.id   AS "workspace_id: htui_core::model::WorkspaceId",
                   w.slug,
                   w.name,
                   p.id    AS "project_id?: ProjectId",
                   p.slug  AS "project_slug?",
                   p.name  AS "project_name?",
                   wp.position AS "position?"
              FROM workspace w
              LEFT JOIN workspace_project wp ON wp.workspace_id = w.id
              LEFT JOIN project p            ON p.id = wp.project_id
             ORDER BY w.name, wp.position
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut summaries: Vec<WorkspaceSummary> = Vec::new();
        for row in rows {
            let index = match summaries
                .iter()
                .position(|ws| ws.workspace_id == row.workspace_id)
            {
                Some(index) => index,
                None => {
                    summaries.push(WorkspaceSummary {
                        workspace_id: row.workspace_id,
                        slug: row.slug,
                        name: row.name,
                        projects: Vec::new(),
                    });
                    summaries.len() - 1
                }
            };
            if let (Some(project_id), Some(slug), Some(name), Some(position)) = (
                row.project_id,
                row.project_slug,
                row.project_name,
                row.position,
            ) && let Some(summary) = summaries.get_mut(index)
            {
                summary.projects.push(ProjectRef {
                    project_id,
                    slug,
                    name,
                    position,
                });
            }
        }
        Ok(summaries)
    }

    /// This box's row, projected for the top bar.
    ///
    /// This box is always a machine, and `chk_box_os_family` holds a machine's `os_family` non-NULL
    /// (MOD-130 M1, D13), hence the `!` on the nullable column.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn box_info(&self) -> Result<Option<BoxInfo>> {
        sqlx::query_as!(
            BoxInfo,
            r#"
            -- Positional binding, so the order here is `BoxInfo`'s, not the table's. The two tag
            -- arrays are both `Vec<String>` and adjacent: transposing them type-checks and binds
            -- silently, which is why `pg_criteria.rs::the_0003_columns_reach_the_projections`
            -- seeds two *different* sets and names which is which (blueprint §3.5, T1 audit A-5).
            SELECT id            AS "box_id: htui_core::model::BoxId",
                   hostname,
                   os_family     AS "os_family!: htui_core::model::OsFamily",
                   probed_tags,
                   declared_tags,
                   settings
              FROM box WHERE id = $1
            "#,
            self.this_box.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// How many runs of the scope are on the top bar's count
    /// ([`RunStatus::on_top_bar`](htui_core::model::RunStatus::on_top_bar), MOD-125 D2). A
    /// coordinator turn (MOD-136 S5) does not count, though a free-standing chat run does:
    /// `WaitingView::working` leaves it out the same way.
    ///
    /// The status list is written out because `query!` needs a literal; the unit test below
    /// asserts it (`TOP_BAR_RUN_STATUSES`) against `RunStatus::ALL`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn active_runs(&self, scope: &Scope) -> Result<usize> {
        if scope.is_empty() {
            return Ok(0);
        }
        let projects = project_uuids(scope);
        let count = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!" FROM run
             WHERE project_id = ANY($1)
               AND status IN ('queued','running','awaiting_approval','waiting')
               AND kind <> 'coordinator'
            "#,
            &projects[..],
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// The scope's projects, ordered by `workspace_project.position`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn projects(&self, scope: &Scope) -> Result<Vec<ProjectRef>> {
        if scope.is_empty() {
            return Ok(Vec::new());
        }
        let projects = project_uuids(scope);
        sqlx::query_as!(
            ProjectRef,
            r#"
            SELECT p.id AS "project_id: ProjectId", p.slug, p.name, wp.position
              FROM workspace_project wp JOIN project p ON p.id = wp.project_id
             WHERE wp.workspace_id = $1 AND p.id = ANY($2)
             ORDER BY wp.position
            "#,
            scope.workspace_id.as_uuid(),
            &projects[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The agent registry, ordered by `agent.name`, each row carrying **this box's** `agent_box`
    /// when there is one (MOD-2 plan D3, `docs/ANA-4.md` §4.1).
    ///
    /// One statement with a `LEFT JOIN` narrowed to `this_box` in the join condition rather than
    /// in the `WHERE`, so an agent that has never been probed here still gets a row with
    /// `on_box: None` - which is what the Settings tab renders as "not probed". `user_off` is the
    /// joined row's per-box switch (MOD-23 plan D242), `false` when there is no row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn agents(&self) -> Result<Vec<AgentSummary>> {
        let rows = sqlx::query!(
            r#"
            SELECT a.id            AS "id: AgentId",
                   a.name,
                   a.transport     AS "transport: htui_core::model::Transport",
                   a.launch,
                   a.models,
                   a.default_model,
                   a.billing       AS "billing: htui_core::model::Billing",
                   a.enabled,
                   a.settings,
                   a.created_at,
                   a.updated_at,
                   ab.box_id       AS "box_id?: htui_core::model::BoxId",
                   ab.enabled      AS "box_enabled?",
                   ab.version      AS "box_version?",
                   ab.path         AS "box_path?",
                   ab.probed_at    AS "box_probed_at?",
                   ab.quota        AS "box_quota?",
                   ab.quota_at     AS "box_quota_at?",
                   ab.updated_at   AS "box_updated_at?",
                   ab.probe        AS "box_probe?",
                   ab.user_off     AS "box_user_off?"
              FROM agent a
              LEFT JOIN agent_box ab ON ab.agent_id = a.id AND ab.box_id = $1
             ORDER BY a.name
            "#,
            self.this_box.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|row| {
                let agent = Agent {
                    id: row.id,
                    name: row.name,
                    transport: row.transport,
                    launch: row.launch,
                    models: row.models,
                    default_model: row.default_model,
                    billing: row.billing,
                    enabled: row.enabled,
                    settings: row.settings,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                };
                let on_box = match (row.box_id, row.box_enabled, row.box_updated_at) {
                    (Some(box_id), Some(enabled), Some(updated_at)) => Some(AgentBox {
                        agent_id: agent.id,
                        box_id,
                        enabled,
                        version: row.box_version,
                        path: row.box_path,
                        probed_at: row.box_probed_at,
                        quota: row.box_quota,
                        quota_at: row.box_quota_at,
                        updated_at,
                        probe: row.box_probe,
                    }),
                    _ => None,
                };
                AgentSummary {
                    agent,
                    on_box,
                    user_off: row.box_user_off.unwrap_or(false),
                }
            })
            .collect())
    }

    /// `project.settings` of one project, or `None` when no such row exists (MOD-2 plan D70).
    ///
    /// Inherent beside [`PgStore::agents`] rather than a [`ReadStore`]
    /// method, for the reason that read gives: `Backend` dispatches over three stores and the
    /// projection is one column. The per-run token cap lives in this document
    /// (`docs/ANA-4.md` §7 `:1143-1150`), which is why the column needed a reader at all — it has
    /// been `JSONB NOT NULL` since `0001_init.sql:150` and nothing read it.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        sqlx::query_scalar!(
            "SELECT settings FROM project WHERE id = $1",
            project.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // -------------------------------------------------------------------------------------------
    // MOD-2 milestone 9's five prompt reads (`docs/ANA-5.md` §8, blueprint B.13).
    //
    // Inherent for the reason `agents` is, and a stronger one: `prompt_template`, `skill`,
    // `skill_version`, `skill_binding` and `box_tool` are absent from the mirrored table list
    // (`docs/ANA-9.md` §4.4), so no offline backend could answer them and `Backend`'s `Offline`
    // arm refuses with `PROMPT_ON_SERVER_ONLY` (plan D109). Each signature is `MemStore`'s to the
    // byte, which is what lets `Backend` dispatch over both without a third trait.
    // -------------------------------------------------------------------------------------------

    /// A project's `prompt_template` rows, ordered by `(name, version)` (`docs/ANA-5.md` §4.6).
    ///
    /// Every version, not the latest per name: a phase may pin `template_version`, and picking
    /// here would hide the pin. `COLLATE "C"` rather than a bare `ORDER BY name`, so the order is
    /// the byte order `MemStore` sorts by and not the database's collation — the same argument
    /// [`UpstreamEntry::sort_canonical`] makes, applied where a re-sort in Rust would be the only
    /// other answer.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn prompt_templates(&self, project: ProjectId) -> Result<Vec<PromptTemplate>> {
        sqlx::query_as!(
            PromptTemplate,
            r#"
            SELECT id         AS "id: htui_core::model::PromptTemplateId",
                   project_id AS "project_id: ProjectId",
                   name,
                   version,
                   body,
                   created_by AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM prompt_template
             WHERE project_id = $1
             ORDER BY name COLLATE "C", version
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The skill candidates of one step (ANA-22 §6 items 2-3, MOD-127 D5): the global attachments
    /// and those of the scope's workspace, project, item kind and phase, each only when the scope
    /// names it, resolved most-specific-wins.
    ///
    /// Two `SELECT`s — every version of every candidate skill, and the candidate attachments
    /// (one `WHERE` arm per level) — then `htui_core::model::skill::resolve` in
    /// Rust, exactly as `MemStore` does. The level rule and the render order therefore have
    /// **one** definition rather than one per backend; expressing `R-SKL-2` a second time in SQL
    /// would be a copy to keep in step. Inactive winners are included — the assembler's `select`
    /// decides and records them — and a winning pin that names no version is a candidate with
    /// `version: None` (plan D39).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        // A `None` in the scope binds SQL NULL, so `b.workspace_id = $1`, `b.item_kind_id = $3`
        // and `b.phase_id = $4` are NULL and the rows of that level do not apply (MemStore's
        // `binding_applies` says the same in Rust).
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let rows = sqlx::query_as!(
            SkillBindingRow,
            r#"
            SELECT b.id           AS "id: htui_core::model::SkillBindingId",
                   b.ref_id       AS "skill_id: SkillId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.pinned_version,
                   b.position,
                   b.activation   AS "activation: Activation",
                   b.globs,
                   b.languages,
                   b.updated_at,
                   s.name
              FROM toolbox_binding b JOIN skill s ON s.id = b.ref_id
             WHERE b.kind = 'skill'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        // The versions of exactly the skills those rows name, read after them (review finding 5):
        // `skill_version` is append-only, so every version an attachment read above can name is
        // already here, and a binding or re-pin committed between the two statements cannot
        // resolve to a spurious `missing_version`. `version_in_force` ignores another skill's
        // rows, so one statement answers every attachment of every level.
        let skill_ids: Vec<Uuid> = rows.iter().map(|row| row.skill_id.as_uuid()).collect();
        let versions = sqlx::query_as!(
            SkillVersion,
            r#"
            SELECT v.skill_id   AS "skill_id: SkillId",
                   v.version,
                   v.body,
                   v.source,
                   v.created_by AS "created_by: htui_core::model::UserId",
                   v.created_at
              FROM skill_version v
             WHERE v.skill_id = ANY($1)
            "#,
            &skill_ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(htui_core::model::skill::resolve(
            rows.into_iter()
                .map(SkillBindingRow::into_binding)
                .collect(),
            &versions,
        ))
    }

    /// A step's commands (MOD-127 M3 D6): the `kind = 'command'` attachments that apply in
    /// `scope` (the `WHERE` of [`bound_mcp_servers`](Self::bound_mcp_servers)), then the records
    /// they name, resolved by [`resolve_commands`], the one rule `MemStore` calls too. An `off`
    /// winner is included, inactive. An attachment whose command is gone (a read between a
    /// delete's two statements) is dropped.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let bindings = sqlx::query_as!(
            CommandBindingRow,
            r#"
            SELECT b.ref_id       AS "command_id: CommandId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.activation   AS "activation: Activation"
              FROM toolbox_binding b
             WHERE b.kind = 'command'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: Vec<Uuid> = bindings
            .iter()
            .map(|row| row.command_id.as_uuid())
            .collect();
        let commands: HashMap<CommandId, Command> = self
            .command_rows_of(&wanted)
            .await?
            .into_iter()
            .map(|command| (command.id, command))
            .collect();
        let candidates: Vec<CommandCandidate> = bindings
            .iter()
            .filter_map(|row| {
                commands
                    .get(&row.command_id)
                    .map(|command| CommandCandidate {
                        command: command.clone(),
                        level: row.level(),
                        activation: row.activation,
                    })
            })
            .collect();
        Ok(resolve_commands(&candidates))
    }

    /// A step's env presets (MOD-127 M3 D6): the `kind = 'env_preset'` attachments that apply
    /// in `scope` (the `WHERE` of [`bound_commands`](Self::bound_commands)), then the records they
    /// name, resolved per preset by [`resolve_env_presets`], the one rule `MemStore` calls too. An
    /// `off` winner is included, inactive. An attachment whose preset is gone (a read between a
    /// delete's two statements) is dropped.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let bindings = sqlx::query_as!(
            EnvPresetBindingRow,
            r#"
            SELECT b.ref_id       AS "preset_id: EnvPresetId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.activation   AS "activation: Activation"
              FROM toolbox_binding b
             WHERE b.kind = 'env_preset'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: Vec<Uuid> = bindings.iter().map(|row| row.preset_id.as_uuid()).collect();
        let presets: HashMap<EnvPresetId, EnvPreset> = self
            .env_preset_rows_of(&wanted)
            .await?
            .into_iter()
            .map(|preset| (preset.id, preset))
            .collect();
        let candidates: Vec<EnvPresetCandidate> = bindings
            .iter()
            .filter_map(|row| {
                presets
                    .get(&row.preset_id)
                    .map(|preset| EnvPresetCandidate {
                        preset: preset.clone(),
                        level: row.level(),
                        activation: row.activation,
                    })
            })
            .collect();
        Ok(resolve_env_presets(&candidates))
    }

    /// A step's MCP servers (MOD-127 M2 D5): the `kind = 'mcp_server'` attachments that apply in
    /// `scope` (the `WHERE` of [`bound_skills`](Self::bound_skills), over the same five levels),
    /// then the records they name, resolved by [`resolve_mcp`],
    /// the one rule `MemStore` calls too. An `off` winner is included, inactive. An attachment
    /// whose server is gone (`ref_id` has no foreign key; a delete takes its attachments, but a
    /// read can land between the two statements) is dropped.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; a blob that does not decode included.
    pub async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        let workspace = scope.workspace.map(WorkspaceId::as_uuid);
        let item_kind = scope.item_kind.map(ItemKindId::as_uuid);
        let phase = scope.phase.map(PhaseId::as_uuid);
        let bindings = sqlx::query_as!(
            McpBindingRow,
            r#"
            SELECT b.ref_id       AS "server_id: McpServerId",
                   b.workspace_id AS "workspace_id?: WorkspaceId",
                   b.project_id   AS "project_id?: ProjectId",
                   b.item_kind_id AS "item_kind_id?: ItemKindId",
                   b.phase_id     AS "phase_id?: PhaseId",
                   b.activation   AS "activation: Activation"
              FROM toolbox_binding b
             WHERE b.kind = 'mcp_server'
               AND (   (b.workspace_id IS NULL AND b.project_id IS NULL
                        AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR b.workspace_id = $1
                    OR (b.project_id = $2 AND b.item_kind_id IS NULL AND b.phase_id IS NULL)
                    OR (b.project_id = $2 AND b.item_kind_id = $3)
                    OR (b.project_id = $2 AND b.phase_id = $4))
            "#,
            workspace,
            scope.project.as_uuid(),
            item_kind,
            phase,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: Vec<Uuid> = bindings.iter().map(|row| row.server_id.as_uuid()).collect();
        let servers: HashMap<McpServerId, McpServer> = self
            .mcp_server_rows_of(&wanted)
            .await?
            .into_iter()
            .map(|server| (server.id, server))
            .collect();
        let candidates: Vec<McpCandidate> = bindings
            .iter()
            .filter_map(|row| {
                servers.get(&row.server_id).map(|server| McpCandidate {
                    server: server.clone(),
                    level: row.level(),
                    activation: row.activation,
                })
            })
            .collect();
        Ok(resolve_mcp(&candidates))
    }

    /// One box projected for the prompt's `box` section, or `None` when no row has that id.
    ///
    /// The `box_tool` join is [`BoxProfile::project`]'s: name byte order, capped at
    /// [`BoxProfile::MAX_TOOLS`], `path` dropped because §4.2 rule 5 forbids an absolute
    /// filesystem path anywhere in a prompt. The statement's `ORDER BY name` is readability only —
    /// the projection re-sorts by bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        let Some(row) = sqlx::query_as!(
            BoxRow,
            r#"
            SELECT id             AS "id: BoxId",
                   user_id        AS "user_id: htui_core::model::UserId",
                   hostname,
                   os_family      AS "os_family: htui_core::model::OsFamily",
                   os_version,
                   arch,
                   cpu,
                   ram_mb,
                   gpu_present,
                   gpu_vendor,
                   htui_version,
                   probed_tags,
                   declared_tags,
                   quirks,
                   settings,
                   registered_at,
                   last_seen_at,
                   last_probed_at,
                   updated_at,
                   edit_version,
                   kind           AS "kind: htui_core::model::BoxKind",
                   parent_box_id  AS "parent_box_id: BoxId"
              FROM box WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        else {
            return Ok(None);
        };

        let tools = sqlx::query_as!(
            BoxTool,
            r#"
            SELECT box_id AS "box_id: BoxId", name, version, path, probed_at
              FROM box_tool WHERE box_id = $1 ORDER BY name
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(Some(BoxProfile::project(&row, tools)))
    }

    /// Every `app_setting` row, keyed by name: the last rung of the prompt's settings chain
    /// (`docs/ANA-5.md` §4.4).
    ///
    /// A [`BTreeMap`] and not a [`HashMap`]: the assembler records
    /// which rung answered, and a map iterated in hash order would make that record depend on the
    /// process's random state.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        let rows = sqlx::query!(r#"SELECT key, value FROM app_setting ORDER BY key"#)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    /// MOD-158 D1: the `qdrant_url` row, malformed or not (blueprint P-3); `None` when there is
    /// none.
    ///
    /// The statement is `stored_queue_setting`'s `App` read byte for byte, so it reuses that
    /// offline entry (no `.sqlx` file of its own).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn qdrant_url(&self) -> Result<Option<StoredQdrantUrl>> {
        let row = sqlx::query!(
            "SELECT value, updated_at FROM app_setting WHERE key = $1",
            QDRANT_URL_KEY,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredQdrantUrl::from_row(&row.value, row.updated_at)))
    }

    /// One `item_kind` row, or `None` when no row has that id.
    ///
    /// The prompt's `{{item}}` section names the kind and `item` carries only `kind_id`; §6.1
    /// returns the kind nowhere, so the assembler's caller reads it here (blueprint E-6).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn item_kind(&self, id: ItemKindId) -> Result<Option<ItemKind>> {
        sqlx::query_as!(
            ItemKind,
            r#"
            SELECT id               AS "id: ItemKindId",
                   project_id       AS "project_id: ProjectId",
                   prefix,
                   name,
                   description,
                   default_graph_id AS "default_graph_id: htui_core::model::StepGraphId",
                   position,
                   updated_at
              FROM item_kind WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // -------------------------------------------------------------------------------------------
    // MOD-4 milestone 1: the eleven orchestration reads of plan D1 (blueprint F-N).
    //
    // Inherent and not [`ReadStore`] methods for the same reason MOD-2's five prompt reads are:
    // each one's table - `phase_agent`, `agent_box`, `repo_box_path`, `box` whole rather than
    // projected - is absent from the mirrored list of `docs/ANA-9.md` §4.4, so `CacheStore` has
    // nothing to answer from and [`Backend::Offline`] refuses them. `MemStore` carries a
    // like-named inherent for each so that `Backend`'s `match self` has three arms to dispatch
    // over, and `pg_criteria::inherent_orchestration_reads_answer_the_fixture` is what pins the
    // two answers together - there is no conformance case, because the suite reaches only the
    // traits.
    //
    // ANA-2 §8 names sixteen reads; five of them (`agents`, `app_settings`, `item_kind`,
    // `phases`, `repos`) already existed when MOD-4 began and two of those the shipped tree keeps
    // elsewhere. The shipped placement wins (plan D1), which is why this block is eleven long.
    // -------------------------------------------------------------------------------------------

    /// One `step_graph` row, or `None`.
    ///
    /// The statement is `step_graph_row`'s - MOD-15 already needed a
    /// graph by id for its compare-and-set follow-ups. This is the public name `Backend` dispatches
    /// to, so the two crates do not each grow a copy of the select list.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn step_graph(&self, id: StepGraphId) -> Result<Option<StepGraph>> {
        self.step_graph_row(id).await
    }

    /// A phase's candidate agents in `position` order (`R-ORCH-1`, `R-AGT-8`).
    ///
    /// `(phase_id, position)` is the table's primary key, so the order is total without a
    /// tie-break. `MemStore` answers the same rows since MOD-37 R-6 gave it the table, and the
    /// snapshot builder falls back to `project.settings.default_agent_id` for a phase with none.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        phase_agents_on(&self.pool, phase).await
    }

    /// One `prompt_template` by `(project, name)`: the pinned `version` when `version` is `Some`,
    /// else the highest (`docs/ANA-5.md` §4.6).
    ///
    /// A pin that names no row is `None` rather than the highest version - the same rule
    /// [`Binding::version_in_force`](htui_core::model::Binding::version_in_force) applies
    /// to the same shape of question - which is why the pin is a `WHERE` conjunct and not an
    /// `ORDER BY` preference.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        sqlx::query_as!(
            PromptTemplate,
            r#"
            SELECT id         AS "id: htui_core::model::PromptTemplateId",
                   project_id AS "project_id: ProjectId",
                   name,
                   version,
                   body,
                   created_by AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM prompt_template
             WHERE project_id = $1 AND name = $2 AND ($3::int IS NULL OR version = $3)
             ORDER BY version DESC
             LIMIT 1
            "#,
            project.as_uuid(),
            name,
            version,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The graph an item runs under - its own `step_graph_id`, else its kind's default - with the
    /// phases in `position` order, each phase's candidate agents and parts, and the graph's edges
    /// (ANA-2 §8, MOD-138 D10).
    ///
    /// Several statements rather than one join, because [`ResolvedGraph`] is a tree and
    /// `query_as!` builds rows: the alternative is a `jsonb_agg` the two backends would then have
    /// to decode alike. They run in one `REPEATABLE READ, READ ONLY` transaction (MOD-138 F7, the
    /// `graph_body` precedent), so a Settings edit committed between the phase read and the edge
    /// read cannot hand resolve edges of one revision and phases of another. `None` when the
    /// item, its kind or the graph is gone, which is `MemStore`'s `?`-chain in SQL - the
    /// `COALESCE` resolves the graph id and the row read after it decides whether such a graph
    /// exists.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        // Boxed: the engine awaits this future inside its own (MOD-138 blueprint §4).
        let resolved = Box::pin(resolve_graph_on(&mut tx, item)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(resolved)
    }

    /// MOD-143 S8: one graph by id, as [`Self::resolve_graph`] reads it after its graph-id lookup,
    /// in the same `REPEATABLE READ, READ ONLY` transaction shape. `None` when the graph is gone.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let resolved = Box::pin(resolve_graph_by_id_on(&mut tx, graph)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(resolved)
    }

    /// Every `agent_box` row of one box, in `agent_id` byte order.
    ///
    /// Postgres compares `uuid` as its sixteen bytes, which is `Uuid`'s own `Ord`, so the bare
    /// `ORDER BY` is `MemStore`'s `sort_by_key` and needs no collation.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        sqlx::query_as!(
            AgentBox,
            r#"
            SELECT agent_id AS "agent_id: htui_core::model::AgentId",
                   box_id   AS "box_id: BoxId",
                   enabled,
                   version,
                   path,
                   probed_at,
                   quota,
                   quota_at,
                   updated_at,
                   probe
              FROM agent_box
             WHERE box_id = $1
             ORDER BY agent_id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One whole `box` row, unlike [`box_info`](PgStore::box_info)'s three-column top-bar
    /// projection: §4.7's admission reads `settings` and `R-ORCH-10`'s matching reads both tag
    /// lists.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        sqlx::query_as!(
            BoxRow,
            r#"
            SELECT id             AS "id: BoxId",
                   user_id        AS "user_id: htui_core::model::UserId",
                   hostname,
                   os_family      AS "os_family: htui_core::model::OsFamily",
                   os_version,
                   arch,
                   cpu,
                   ram_mb,
                   gpu_present,
                   gpu_vendor,
                   htui_version,
                   probed_tags,
                   declared_tags,
                   quirks,
                   settings,
                   registered_at,
                   last_seen_at,
                   last_probed_at,
                   updated_at,
                   edit_version,
                   kind           AS "kind: htui_core::model::BoxKind",
                   parent_box_id  AS "parent_box_id: BoxId"
              FROM box WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every repo checkout path on one box, in `repo_id` byte order (`R-BOX-4`).
    ///
    /// The other half of `repo_box_path_rows`, which reads the same
    /// table by `repo_id` for the repo editor; the orchestrator asks the opposite question.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        sqlx::query_as!(
            RepoBoxPath,
            r#"
            SELECT repo_id AS "repo_id: RepoId",
                   box_id  AS "box_id: BoxId",
                   local_path,
                   updated_at
              FROM repo_box_path
             WHERE box_id = $1
             ORDER BY repo_id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The scope's ready items this box can actually take: §7.4's readiness, then `R-ORCH-10`'s
    /// capability half - `required_tags` a subset of the box's `probed_tags ∪ declared_tags`.
    ///
    /// The readiness conjunct is [`items`](ReadStore::items)' own (MOD-144: `open`, no
    /// non-cancelled graph run, every live `blocked_by` target released), so every projected
    /// `latest_run_status` is `None`; copied rather than shared
    /// because `ItemFilter` has no field for a box and this predicate is the machine's vocabulary,
    /// not the caller's; the ordering is the queue's (MOD-12 D4, ANA-2 criterion 22):
    /// `priority DESC, created_at`, the id breaking a tie, and **not** the Backlog's display order.
    /// The Backlog's "ready here" view keeps display order through `items`
    /// (`htui::store_worker::read_items`). The capability half is `NOT EXISTS (... t <> ALL (...))`,
    /// which is `<@` spelled so that the tag list drives it.
    ///
    /// The two `COALESCE`s are the unknown-box case and are **not** decoration: the `LEFT JOIN`
    /// leaves both arrays `NULL` when $2 names no box, `t <> ALL (NULL)` is `NULL` rather than
    /// true, the `WHERE` inside `EXISTS` does not hold, and every item - tagged or not - would come
    /// back ready. With `'{}'` in their place `t <> ALL ('{}')` is true, so a tagged item is
    /// excluded and an untagged one has nothing to unnest. That is `MemStore`'s empty
    /// `box_capabilities` for an unknown box, in SQL, and it is what the parity case caught.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        if scope.is_empty() {
            return Ok(Vec::new()); // `= ANY('{}')` is false for every row; skip the round trip.
        }
        let projects = project_uuids(scope);

        sqlx::query_as!(
            ItemSummary,
            r#"
            SELECT i.id            AS "id: ItemId",
                   i.project_id    AS "project_id: ProjectId",
                   i.kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   i.key           AS "key!",
                   i.key_prefix,
                   i.key_number,
                   i.title,
                   i.status        AS "status: htui_core::model::Status",
                   i.priority,
                   i.required_tags,
                   i.updated_at,
                   i.touched_paths,
                   lr.status       AS "latest_run_status?: htui_core::model::RunStatus",
                   -- A ready item has no non-cancelled graph run, so no landing (MOD-133 M2 E3).
                   NULL::text      AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM item i LEFT JOIN box b ON b.id = $2
              LEFT JOIN LATERAL (
                    SELECT r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE i.project_id = ANY($1)
               AND i.status = 'open'
               AND lr.status IS NULL
               AND NOT EXISTS (
                        SELECT 1 FROM item_link l JOIN item t ON t.id = l.to_item_id
                         WHERE l.from_item_id = i.id AND l.kind = 'blocked_by'
                           AND l.deleted_at IS NULL AND t.status <> 'closed'
                           -- MOD-133 D7: released = closed, or a latest graph run `done` with every
                           -- integration record landed (none, every `local` run, counts as landed).
                           AND NOT EXISTS (
                               SELECT 1 FROM (SELECT tr.id, tr.status FROM run tr
                                               WHERE tr.item_id = t.id AND tr.kind = 'graph'
                                                 AND tr.status <> 'cancelled'
                                               ORDER BY tr.queued_at DESC, tr.id DESC
                                               LIMIT 1) lt
                                WHERE lt.status = 'done'
                                  AND NOT EXISTS (
                                       SELECT 1 FROM integration g
                                        WHERE g.run_id = lt.id
                                          AND g.state NOT IN ('landed', 'pr_merged'))))
               AND NOT EXISTS (
                        SELECT 1 FROM UNNEST(i.required_tags) t
                         WHERE t <> ALL (COALESCE(b.probed_tags, '{}')
                                      || COALESCE(b.declared_tags, '{}')))
             ORDER BY i.priority DESC, i.created_at, i.id
            "#,
            &projects[..],
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The `required_tags` of one item the box has neither probed nor declared, in byte order:
    /// what the Backlog renders beside an item it cannot start here (`R-ORCH-10`).
    ///
    /// Unlike [`ready_items`](PgStore::ready_items) this one **refuses** an unknown id, and the
    /// item is looked up first: an empty answer has to mean "this box can take it", so "no such
    /// box" cannot be spelled the same way. The two `SELECT 1` probes run only when the main
    /// statement returns nothing, which is also the answer when every tag is covered - so the cost
    /// falls on the boring path, and `CROSS JOIN` needs no outer-join semantics.
    ///
    /// `COLLATE "C"` because the documented order is bytes: `MemStore` sorts `as_bytes()`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown item (`"item"`) or box (`"box"`), the item first.
    pub async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        let missing = sqlx::query_scalar!(
            r#"
            SELECT DISTINCT t COLLATE "C" AS "tag!"
              FROM item i CROSS JOIN box b, UNNEST(i.required_tags) t
             WHERE i.id = $1 AND b.id = $2
               AND t <> ALL (b.probed_tags || b.declared_tags)
             ORDER BY 1
            "#,
            item.as_uuid(),
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if !missing.is_empty() {
            return Ok(missing);
        }

        if sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", item.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_none()
        {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        }
        if sqlx::query_scalar!("SELECT 1 FROM box WHERE id = $1", box_id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_none()
        {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        }
        Ok(missing)
    }

    /// MOD-12 M3 review R1 M2: [`missing_tags`](PgStore::missing_tags) for many items in one
    /// statement, keyed by item, so the queue overlay's refresh costs one round trip, not one per
    /// row. Each known item maps to exactly what `missing_tags` answers for it: the same predicate
    /// and `COLLATE "C"` order, per item in an `ARRAY` subquery (empty when the box covers every
    /// tag). An unknown item, which `missing_tags` refuses, is left out, so one item deleted under
    /// the overlay costs only its own row. The box probe runs only when the statement returns no
    /// row, which an unknown box always does.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "box" }` for an unknown box; otherwise whatever the
    /// driver reports, through [`map_sqlx`].
    pub async fn missing_tags_of(
        &self,
        items: &[ItemId],
        box_id: BoxId,
    ) -> Result<BTreeMap<ItemId, Vec<String>>> {
        let ids: Vec<Uuid> = items.iter().map(|item| item.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"
            SELECT i.id AS "item_id!: ItemId",
                   ARRAY(SELECT DISTINCT t COLLATE "C"
                           FROM UNNEST(i.required_tags) t
                          WHERE t <> ALL (b.probed_tags || b.declared_tags)
                          ORDER BY 1) AS "tags!"
              FROM item i CROSS JOIN box b
             WHERE i.id = ANY($1) AND b.id = $2
            "#,
            &ids[..],
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if rows.is_empty()
            && sqlx::query_scalar!("SELECT 1 FROM box WHERE id = $1", box_id.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_none()
        {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        }
        Ok(rows
            .into_iter()
            .map(|row| (row.item_id, row.tags))
            .collect())
    }

    /// How many runs hold a slot on one box: §4.7's admission count, which is `running` **and**
    /// `awaiting_approval` and not `queued` - a queued run occupies nothing yet.
    ///
    /// Distinct from [`active_runs`](PgStore::active_runs), which counts a scope's live runs for
    /// the top bar and does count `queued`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        let count = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM run
             WHERE executing_box_id = $1 AND status IN ('running','awaiting_approval')
            "#,
            box_id.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// The `queued` runs this box drives, `(id, queued_at)` by `(queued_at, id)` (MOD-41 plan
    /// D11; MOD-130 M3 D8: keyed on `COALESCE(executing_box_id, target_box_id)`, so a child-box
    /// run is its driver's). No index covers the predicate; a per-user table scanned every 5 s is
    /// accepted (R-6, MOD-130 M3 P10). MOD-125 M2 D8: less the queued runs of a stopped
    /// workspace (they hold no slot and cannot be claimed until the resume); a run without a
    /// workspace makes the subquery empty, so it stays.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        let rows = sqlx::query!(
            r#"
            SELECT id AS "id: RunId", queued_at
              FROM run
             WHERE COALESCE(executing_box_id, target_box_id) = $1 AND status = 'queued'
               AND NOT EXISTS (SELECT 1 FROM workspace_stop ws WHERE ws.workspace_id = run.workspace_id)
             ORDER BY queued_at, id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| (row.id, row.queued_at))
            .collect())
    }

    /// MOD-12 D4, M3 D2: `box_id`'s queue entries in queue order, `position NULLS LAST, priority
    /// DESC, created_at, id`: `admission_order`'s order over every entry, ready or not. Each
    /// carries its item's project (D5). [`PgStore::move_queue_entry`] re-reads with this literal,
    /// byte for byte, so the two share one `.sqlx` entry.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        sqlx::query_as!(
            QueueEntry,
            r#"
            SELECT e.item_id    AS "item_id: ItemId",
                   i.project_id AS "project_id: ProjectId",
                   e.box_id     AS "box_id: BoxId",
                   e.workspace_id AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by  AS "queued_by: UserId"
              FROM queue_entry e JOIN item i ON i.id = e.item_id
             WHERE e.box_id = $1
             ORDER BY e.position NULLS LAST, i.priority DESC, i.created_at, i.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M3 D6: `box_id`'s entries in queue order (D2), each with its item's key, title,
    /// status, priority and `created_at`, its latest graph run (target hostname; driving box,
    /// `COALESCE(executing_box_id, target_box_id)`, and its hostname, MOD-130 M3 P5; parked step),
    /// its latest note and its open `blocked_by` keys. One statement.
    ///
    /// Two latest runs, told apart (MOD-144, PD6). `lr`, the latest `kind = 'graph'` run by
    /// `(queued_at, id)` **cancelled included**, feeds [`QueueRunFact`] (what the queue overlay
    /// shows of the last run, a cancel included); its parked step is its first
    /// `awaiting_approval` step by `(position, attempt, fanout_index)`. `ls`, the same with
    /// `cancelled` skipped, is `latest_run_status`, the run the item's state derives from, and
    /// its `integration` records' `CASE` is `latest_run_landing` (MOD-133 M2 E3). The
    /// blocker clause is [`ready_items`](PgStore::ready_items)' release rule verbatim (a target
    /// not `closed` whose latest graph run is not `done`), so "open blocker" and "not ready for a
    /// blocker" are one rule; `COLLATE "C"` is `MemStore`'s byte order. Keys are unique only
    /// per project and a link may cross projects, so the keys are `DISTINCT`: two open blockers
    /// keyed `FEAT-1` list it once, as `MemStore`'s set does.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn queue_rows(&self, box_id: BoxId) -> Result<Vec<QueueRow>> {
        let rows = sqlx::query!(
            r#"
            SELECT e.item_id         AS "item_id: ItemId",
                   i.project_id      AS "project_id: ProjectId",
                   e.box_id          AS "box_id: BoxId",
                   e.workspace_id    AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by       AS "queued_by: UserId",
                   i.key             AS "key!",
                   i.title,
                   i.status          AS "status: Status",
                   i.priority,
                   i.created_at,
                   lr.id             AS "run_id?: RunId",
                   lr.status         AS "run_status?: RunStatus",
                   lr.mode           AS "run_mode?: RunMode",
                   lr.target_box_id  AS "run_target?: BoxId",
                   lr.hostname       AS "run_hostname?",
                   lr.driver_box_id  AS "run_driver?: BoxId",
                   lr.driver_hostname AS "run_driver_hostname?",
                   lr.failure        AS "run_failure?",
                   lr.parked_step    AS "run_parked_step?: StepId",
                   ln.body           AS "note?",
                   COALESCE(ob.keys, '{}'::text[]) AS "blockers!",
                   ls.status         AS "latest_run_status?: RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = ls.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = ls.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                     AS "latest_run_landing?: RunLanding"
              FROM queue_entry e
              JOIN item i ON i.id = e.item_id
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status, r.mode, r.target_box_id, tb.hostname,
                           COALESCE(r.executing_box_id, r.target_box_id) AS driver_box_id,
                           db.hostname AS driver_hostname, r.failure,
                           (SELECT s.id FROM run_step s
                             WHERE s.run_id = r.id AND s.status = 'awaiting_approval'
                             ORDER BY s.position, s.attempt, s.fanout_index
                             LIMIT 1) AS parked_step
                      FROM run r
                      LEFT JOIN box tb ON tb.id = r.target_box_id
                      LEFT JOIN box db ON db.id = COALESCE(r.executing_box_id, r.target_box_id)
                     WHERE r.item_id = i.id AND r.kind = 'graph'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) ls ON true
              LEFT JOIN LATERAL (
                    SELECT n.body FROM item_note n
                     WHERE n.item_id = i.id
                     ORDER BY n.created_at DESC, n.id DESC
                     LIMIT 1
                   ) ln ON true
              LEFT JOIN LATERAL (
                    SELECT array_agg(DISTINCT t.key COLLATE "C" ORDER BY t.key COLLATE "C") AS keys
                      FROM item_link l JOIN item t ON t.id = l.to_item_id
                     WHERE l.from_item_id = i.id AND l.kind = 'blocked_by'
                       AND l.deleted_at IS NULL AND t.status <> 'closed'
                       -- MOD-133 D7: released = closed, or a latest graph run `done` with every
                       -- integration record landed (none, every `local` run, counts as landed).
                       AND NOT EXISTS (
                           SELECT 1 FROM (SELECT tr.id, tr.status FROM run tr
                                           WHERE tr.item_id = t.id AND tr.kind = 'graph'
                                             AND tr.status <> 'cancelled'
                                           ORDER BY tr.queued_at DESC, tr.id DESC
                                           LIMIT 1) lt
                            WHERE lt.status = 'done'
                              AND NOT EXISTS (
                                   SELECT 1 FROM integration g
                                    WHERE g.run_id = lt.id
                                      AND g.state NOT IN ('landed', 'pr_merged')))
                   ) ob ON true
             WHERE e.box_id = $1
             ORDER BY e.position NULLS LAST, i.priority DESC, i.created_at, i.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let latest_run = match (
                    row.run_id,
                    row.run_status,
                    row.run_mode,
                    row.run_target,
                    row.run_driver,
                ) {
                    (
                        Some(id),
                        Some(status),
                        Some(mode),
                        Some(target_box_id),
                        Some(driver_box_id),
                    ) => Some(QueueRunFact {
                        id,
                        status,
                        mode,
                        target_box_id,
                        target_hostname: row.run_hostname,
                        driver_box_id,
                        driver_hostname: row.run_driver_hostname,
                        failure: row.run_failure,
                        parked_step: row.run_parked_step,
                    }),
                    _ => None,
                };
                QueueRow {
                    entry: QueueEntry {
                        item_id: row.item_id,
                        project_id: row.project_id,
                        box_id: row.box_id,
                        workspace_id: row.workspace_id,
                        position: row.position,
                        queued_at: row.queued_at,
                        queued_by: row.queued_by,
                    },
                    key: row.key,
                    title: row.title,
                    status: row.status,
                    priority: row.priority,
                    created_at: row.created_at,
                    latest_run,
                    latest_note: row.note,
                    open_blockers: row.blockers,
                    latest_run_status: row.latest_run_status,
                    latest_run_landing: row.latest_run_landing,
                }
            })
            .collect())
    }

    /// MOD-12 D2: `box_id`'s open batch, if any: whether its queue runs. `uq_queue_batch_open`
    /// keeps it at most one.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        sqlx::query_as!(
            QueueBatch,
            r#"
            SELECT id            AS "id: BatchId",
                   box_id        AS "box_id: BoxId",
                   opened_at,
                   opened_by     AS "opened_by: UserId",
                   closed_at,
                   closed_reason AS "closed_reason: BatchClose"
              FROM queue_batch
             WHERE box_id = $1 AND closed_at IS NULL
            "#,
            box_id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M3 review R1 L4: `box_id`'s most recently closed batch, by `closed_at DESC, id
    /// DESC`, whatever is open now; `None` before any closed. Its `closed_reason` tells the queue
    /// overlay's header why a queue the user resumed reads paused again (a stall's drain).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn last_closed_batch(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        sqlx::query_as!(
            QueueBatch,
            r#"
            SELECT id            AS "id: BatchId",
                   box_id        AS "box_id: BoxId",
                   opened_at,
                   opened_by     AS "opened_by: UserId",
                   closed_at,
                   closed_reason AS "closed_reason: BatchClose"
              FROM queue_batch
             WHERE box_id = $1 AND closed_at IS NOT NULL
             ORDER BY closed_at DESC, id DESC
             LIMIT 1
            "#,
            box_id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 D3, D9: the runs admitted under `batch`, `(id, status)` by `(queued_at, id)`.
    /// `run.batch_id` is not a [`Run`] field (D7), so this is the one read of batch membership.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn batch_runs(&self, batch: BatchId) -> Result<Vec<(RunId, RunStatus)>> {
        let rows = sqlx::query!(
            r#"
            SELECT id AS "id: RunId", status AS "status: RunStatus"
              FROM run
             WHERE batch_id = $1
             ORDER BY queued_at, id
            "#,
            batch.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(|row| (row.id, row.status)).collect())
    }

    /// MOD-12 (review H1): the items with a `cancelled` run under `batch`, in uuid order. The
    /// queue runner admits none of them again under that batch: a cancel sticks until a resume.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        sqlx::query_scalar!(
            r#"
            SELECT DISTINCT item_id AS "item_id!: ItemId"
              FROM run
             WHERE batch_id = $1 AND status = 'cancelled' AND item_id IS NOT NULL
             ORDER BY 1
            "#,
            batch.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M2 D1: `Σ run_step.usage->'cost_micros'` over the runs admitted under `batch`;
    /// `None` when no step reports an integer cost. One rule with `MemStore` (review R1 L1):
    ///
    /// - a cost counts when it is a JSON **number** written as an integer within `bigint`, which
    ///   is what `serde_json`'s `as_i64` accepts. A digit string (`"700"`), an integer past
    ///   `bigint` and a float (`1.5`, or `1e3`, which serde sends as `1000.0`) are skipped. The
    ///   `CASE` orders the guards before the `::numeric` cast, so a non-number never reaches it;
    /// - the figure is the exact `numeric` sum clamped into `bigint`, so a sum past `i64::MAX`
    ///   answers `i64::MAX` rather than `22003`, which would fail admission and every batch walk.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        sqlx::query_scalar!(
            r#"
            SELECT (CASE WHEN t.total > 9223372036854775807 THEN 9223372036854775807
                         WHEN t.total < -9223372036854775808 THEN -9223372036854775808
                         ELSE t.total
                    END)::bigint AS "spent"
              FROM (SELECT SUM(c.cost) AS total
                      FROM (SELECT CASE WHEN jsonb_typeof(s.usage->'cost_micros') = 'number'
                                         AND (s.usage->>'cost_micros') ~ '^-?[0-9]+$'
                                        THEN (s.usage->>'cost_micros')::numeric
                                   END AS cost
                              FROM run_step s
                              JOIN run r ON r.id = s.run_id
                             WHERE r.batch_id = $1) c
                     WHERE c.cost BETWEEN -9223372036854775808 AND 9223372036854775807) t
            "#,
            batch.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M2 D5: `run`'s `batch_id` and [`PgStore::batch_spend`] of it; `None` for a manual or
    /// chat run (`batch_id IS NULL`) and for an unknown run. Two statements: the second is
    /// `batch_spend`'s, so the two answers cannot drift.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn run_batch_spend(&self, run: RunId) -> Result<Option<(BatchId, Option<i64>)>> {
        let batch = sqlx::query_scalar!(
            r#"SELECT batch_id AS "batch_id: BatchId" FROM run WHERE id = $1"#,
            run.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .flatten();
        match batch {
            Some(batch) => Ok(Some((batch, self.batch_spend(batch).await?))),
            None => Ok(None),
        }
    }

    /// MOD-12 D6 (H-5): `claim_run`'s slot count — `running` runs executing on `box_id`, **not**
    /// `awaiting_approval` (that is [`active_runs_on_box`](PgStore::active_runs_on_box)). The
    /// query text is `claim_run`'s byte for byte, so it shares that `.sqlx` entry.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        let count = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM run WHERE executing_box_id = $1 AND status = 'running'",
            box_id.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?
        .unwrap_or(0);
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Every active run whose `repo_scope` intersects `scope`, in `(queued_at, id)` order: what
    /// §4.7's overlap refusal names.
    ///
    /// An empty `scope` intersects nothing (hazard H-10): `'{}' && anything` is false, which is
    /// `MemStore`'s `any(|repo| scope.contains(repo))` over an empty haystack, so the caller that
    /// queues a scopeless run gets no refusal from here.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn overlapping_runs(&self, scope: &[RepoId]) -> Result<Vec<Run>> {
        let repos: Vec<Uuid> = scope.iter().map(|id| id.as_uuid()).collect();
        sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run
             WHERE status IN ('queued','running','awaiting_approval','stopped','waiting')
               AND repo_scope && $1::uuid[]
             ORDER BY queued_at, id
            "#,
            &repos[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // -------------------------------------------------------------------------------------------
    // MOD-15 milestone 1: the nine hierarchy reads of plan D1.
    //
    // They are [`WriteStore`](htui_core::store::WriteStore) methods, not inherent ones, so the
    // conformance suite can read back what it wrote on both backends — but the trait arm lives in
    // `pg/write.rs` with the other thirty, because one trait has one `impl` block. What is here is
    // the statement each arm delegates to, named as `MemStore`'s `State` readers are
    // (`workspace_project_rows`, `repo_rows`, ...) so the two sides read alike.
    //
    // `COLLATE "C"` wherever the documented order is bytes, for the reason
    // [`prompt_templates`](PgStore::prompt_templates) gives: `MemStore` sorts `name.as_bytes()` and
    // a bare `ORDER BY name` would follow the database's collation instead. `ORDER BY box_id` and
    // `project_id` need no collation — Postgres compares `uuid` as its sixteen bytes, which is
    // `Uuid`'s own `Ord`.
    // -------------------------------------------------------------------------------------------

    /// One `workspace` row, or `None` when no row has that id.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn workspace_row(&self, id: WorkspaceId) -> Result<Option<Workspace>> {
        sqlx::query_as!(
            Workspace,
            r#"
            SELECT id         AS "id: WorkspaceId",
                   slug,
                   name,
                   description,
                   created_by AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM workspace WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A workspace's `workspace_project` links, ordered by `position` then `project_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn workspace_project_rows(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<WorkspaceProject>> {
        sqlx::query_as!(
            WorkspaceProject,
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId",
                   project_id   AS "project_id: ProjectId",
                   position
              FROM workspace_project
             WHERE workspace_id = $1
             ORDER BY position, project_id
            "#,
            workspace.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every box's root path for a workspace, ordered by `box_id` bytes (`R-BOX-4`).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn workspace_box_path_rows(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<WorkspaceBoxPath>> {
        sqlx::query_as!(
            WorkspaceBoxPath,
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId",
                   box_id       AS "box_id: BoxId",
                   folder_path,
                   updated_at
              FROM workspace_box_path
             WHERE workspace_id = $1
             ORDER BY box_id
            "#,
            workspace.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One `repo` row by id: the follow-up read that tells a spent token from an absent row after
    /// a compare-and-set touched nothing (plan D3).
    ///
    /// Not on the trait — nothing reads a repo by id but the writer that just failed to write it,
    /// and [`repo_rows`](PgStore::repo_rows) is what the editor lists.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_row(&self, id: RepoId) -> Result<Option<Repo>> {
        sqlx::query_as!(
            Repo,
            r#"
            SELECT id         AS "id: RepoId",
                   project_id AS "project_id: ProjectId",
                   name,
                   remote_url,
                   default_branch,
                   is_primary,
                   archived_at,
                   vcs        AS "vcs: htui_core::model::Vcs",
                   integrate  AS "integrate: IntegrateMode",
                   created_at,
                   updated_at
              FROM repo WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One `step_graph` row by id, for [`repo_row`](PgStore::repo_row)'s reason.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn step_graph_row(&self, id: StepGraphId) -> Result<Option<StepGraph>> {
        step_graph_row_on(&self.pool, id).await
    }

    /// One `step_graph_phase` row by id, for [`repo_row`](PgStore::repo_row)'s reason.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn phase_row(&self, id: PhaseId) -> Result<Option<StepGraphPhase>> {
        sqlx::query_as!(
            StepGraphPhase,
            r#"
            SELECT id               AS "id: PhaseId",
                   graph_id         AS "graph_id: StepGraphId",
                   position,
                   name,
                   fan_out,
                   gate             AS "gate: Gate",
                   gate_hard,
                   retry_limit,
                   input_kinds,
                   output_kind,
                   isolation        AS "isolation: Isolation",
                   command_queue    AS "command_queue: CommandQueue",
                   verify_command,
                   template_name,
                   template_version,
                   token_budget,
                   persona_id       AS "persona_id: PersonaId",
                   split                AS "split: Split",
                   palette,
                   plan_scope           AS "plan_scope: PlanScope",
                   planner_persona_id   AS "planner_persona_id: PersonaId",
                   planner_agent_id     AS "planner_agent_id: AgentId",
                   planner_model,
                   integrate_persona_id AS "integrate_persona_id: PersonaId",
                   integrate_agent_id   AS "integrate_agent_id: AgentId",
                   integrate_model,
                   max_parts,
                   deadline_seconds,
                   judge_agent_id       AS "judge_agent_id: AgentId",
                   judge_model,
                   subgraph_graph_id    AS "subgraph_graph_id: StepGraphId",
                   subgraph_source      AS "subgraph_source: SubgraphSource",
                   needs_repo,
                   updated_at
              FROM step_graph_phase WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A project's live repos (MOD-106), ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_rows(&self, project: ProjectId) -> Result<Vec<Repo>> {
        sqlx::query_as!(
            Repo,
            r#"
            SELECT id         AS "id: RepoId",
                   project_id AS "project_id: ProjectId",
                   name,
                   remote_url,
                   default_branch,
                   is_primary,
                   archived_at,
                   vcs        AS "vcs: htui_core::model::Vcs",
                   integrate  AS "integrate: IntegrateMode",
                   created_at,
                   updated_at
              FROM repo
             WHERE project_id = $1 AND archived_at IS NULL
             ORDER BY name COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A project's repos, live and archived (MOD-106), ordered by `name` bytes, then
    /// `archived_at` (the live row, `NULL`, last), then id.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_rows_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>> {
        sqlx::query_as!(
            Repo,
            r#"
            SELECT id         AS "id: RepoId",
                   project_id AS "project_id: ProjectId",
                   name,
                   remote_url,
                   default_branch,
                   is_primary,
                   archived_at,
                   vcs        AS "vcs: htui_core::model::Vcs",
                   integrate  AS "integrate: IntegrateMode",
                   created_at,
                   updated_at
              FROM repo
             WHERE project_id = $1
             ORDER BY name COLLATE "C", archived_at NULLS LAST, id
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every box's checkout path for a repo, ordered by `box_id` bytes (`R-BOX-4`).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn repo_box_path_rows(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        sqlx::query_as!(
            RepoBoxPath,
            r#"
            SELECT repo_id AS "repo_id: RepoId",
                   box_id  AS "box_id: BoxId",
                   local_path,
                   updated_at
              FROM repo_box_path
             WHERE repo_id = $1
             ORDER BY box_id
            "#,
            repo.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A project's kinds, ordered by `position` then `prefix` bytes; `position` is not unique.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn item_kind_rows(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        sqlx::query_as!(
            ItemKind,
            r#"
            SELECT id               AS "id: ItemKindId",
                   project_id       AS "project_id: ProjectId",
                   prefix,
                   name,
                   description,
                   default_graph_id AS "default_graph_id: StepGraphId",
                   position,
                   updated_at
              FROM item_kind
             WHERE project_id = $1
             ORDER BY position, prefix COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-170: [`crate::Backend::waiting_keys`] in one query, for the waiting list's once-a-second
    /// read (it was a scope-row read plus a `project` and a kinds read per scope project). The scope
    /// row is `workspace`'s `owner_workspace_id` row, listed whether or not `ids` names it; each
    /// held project once, its prefixes in `item_kind_rows`' order (`position`, then `prefix`
    /// bytes); an id the store does not hold is left out.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through `map_sqlx`.
    pub async fn waiting_keys(
        &self,
        workspace: Option<WorkspaceId>,
        ids: &[ProjectId],
    ) -> Result<ScopeKeys> {
        if workspace.is_none() && ids.is_empty() {
            return Ok(ScopeKeys::default());
        }
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"
            SELECT p.id   AS "id!: ProjectId",
                   p.slug AS "slug!",
                   COALESCE(p.owner_workspace_id = $2, false) AS "scope_row!",
                   ARRAY(SELECT k.prefix FROM item_kind k
                          WHERE k.project_id = p.id
                          ORDER BY k.position, k.prefix COLLATE "C") AS "prefixes!"
              FROM project p
             WHERE p.id = ANY($1) OR p.owner_workspace_id = $2
            "#,
            &ids[..],
            workspace.map(WorkspaceId::as_uuid),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let scope_row = rows.iter().find(|row| row.scope_row).map(|row| row.id);
        let projects = rows
            .into_iter()
            .map(|row| (row.id, row.slug, row.prefixes))
            .collect();
        Ok(ScopeKeys {
            scope_row,
            projects,
        })
    }

    /// A project's graphs, ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn step_graph_rows(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        sqlx::query_as!(
            StepGraphRow,
            r#"
            SELECT id           AS "id: StepGraphId",
                   project_id   AS "project_id: ProjectId",
                   workspace_id AS "workspace_id: WorkspaceId",
                   name,
                   description,
                   -- Inserted between `description` and `created_at`, never appended:
                   -- `is_override` sits mid-struct and `query_as!` binds positionally, so an
                   -- appended column would map `created_at` onto it and type-check (T1 audit A-4).
                   is_override,
                   revision,
                   target_id    AS "target_id: TargetId",
                   created_at,
                   updated_at
              FROM step_graph
             WHERE project_id = $1
             ORDER BY name COLLATE "C"
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(StepGraph::try_from)
        .collect()
    }

    /// MOD-138 D12 (A4): every graph `project` may use: its own, each workspace's that holds it
    /// (`workspace_project`) and, for a scope row, its own workspace's (MOD-147 D7), and the
    /// library's (neither owner column set); ordered by scope in
    /// that order, then `name` bytes, then id, as `MemStore` orders them.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn usable_graph_rows(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        sqlx::query_as!(
            StepGraphRow,
            r#"
            SELECT g.id           AS "id: StepGraphId",
                   g.project_id   AS "project_id: ProjectId",
                   g.workspace_id AS "workspace_id: WorkspaceId",
                   g.name,
                   g.description,
                   -- `StepGraphRow`'s order: `query_as!` binds positionally (T1 audit A-4).
                   g.is_override,
                   g.revision,
                   g.target_id    AS "target_id: TargetId",
                   g.created_at,
                   g.updated_at
              FROM step_graph g
             WHERE g.project_id = $1
                OR (g.project_id IS NULL AND g.workspace_id IS NULL)
                OR g.workspace_id IN (SELECT wp.workspace_id
                                        FROM workspace_project wp
                                       WHERE wp.project_id = $1)
                OR g.workspace_id = (SELECT p.owner_workspace_id FROM project p WHERE p.id = $1)
             ORDER BY CASE WHEN g.project_id IS NOT NULL THEN 0
                           WHEN g.workspace_id IS NOT NULL THEN 1
                           ELSE 2 END,
                      g.name COLLATE "C",
                      g.id
            "#,
            project.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(StepGraph::try_from)
        .collect()
    }

    /// A graph's phases, ordered by `position`, which is unique per graph.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn phase_rows(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        phase_rows_on(&self.pool, graph).await
    }

    // ---- MOD-26 milestone 1: the persona readers (plan D4, D6; blueprint B-15) --------------
    //
    // One select list, three predicates. The two `JSONB` columns decode through [`PersonaRow`],
    // because the model's blob types have no `sqlx::Type`.

    /// Every persona, ordered by `name` bytes (plan D4).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; a blob that does not decode included.
    pub(crate) async fn persona_rows(&self) -> Result<Vec<Persona>> {
        let rows = sqlx::query_as!(
            PersonaRow,
            r#"
            SELECT id          AS "id: PersonaId",
                   name,
                   description,
                   body,
                   tools       AS "tools: Json<PersonaTools>",
                   permission  AS "permission: Json<PersonaPermission>",
                   created_at,
                   updated_at
              FROM persona
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(Persona::from).collect())
    }

    /// One persona by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn persona_row(&self, id: PersonaId) -> Result<Option<Persona>> {
        let row = sqlx::query_as!(
            PersonaRow,
            r#"
            SELECT id          AS "id: PersonaId",
                   name,
                   description,
                   body,
                   tools       AS "tools: Json<PersonaTools>",
                   permission  AS "permission: Json<PersonaPermission>",
                   created_at,
                   updated_at
              FROM persona
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(Persona::from))
    }

    // ---- MOD-9 milestone 3: the skill readers (plan D75, blueprint D91, D92) -----------------
    //
    // `query_as!` builds the model rows directly: `Skill`, `SkillVersion` and `Binding` carry
    // exactly their table's columns, in field order (`rows.rs` needs no struct for them).

    /// Every skill, ordered by `name` bytes (D91).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_rows(&self) -> Result<Vec<Skill>> {
        sqlx::query_as!(
            Skill,
            r#"
            SELECT id         AS "id: SkillId",
                   name,
                   description,
                   created_by AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM skill
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One skill by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_row(&self, id: SkillId) -> Result<Option<Skill>> {
        sqlx::query_as!(
            Skill,
            r#"
            SELECT id         AS "id: SkillId",
                   name,
                   description,
                   created_by AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM skill
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One skill's versions, ascending (D91); the head is the last.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_version_rows(&self, skill: SkillId) -> Result<Vec<SkillVersion>> {
        sqlx::query_as!(
            SkillVersion,
            r#"
            SELECT skill_id   AS "skill_id: SkillId",
                   version,
                   body,
                   source,
                   created_by AS "created_by: UserId",
                   created_at
              FROM skill_version
             WHERE skill_id = $1
             ORDER BY version
            "#,
            skill.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every MCP server, ordered by `name` bytes (MOD-127 M2 D2).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn mcp_server_rows(&self) -> Result<Vec<McpServer>> {
        let rows = sqlx::query_as!(
            McpServerRow,
            r#"
            SELECT id          AS "id: McpServerId",
                   name,
                   description,
                   transport   AS "transport: McpTransport",
                   command,
                   args,
                   url,
                   headers     AS "headers: Json<Vec<(String, EnvValue)>>",
                   env         AS "env: Json<Vec<(String, EnvValue)>>",
                   allow,
                   deny,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM mcp_server
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(McpServer::from).collect())
    }

    /// The servers whose ids are in `ids`, in no particular order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn mcp_server_rows_of(&self, ids: &[Uuid]) -> Result<Vec<McpServer>> {
        let rows = sqlx::query_as!(
            McpServerRow,
            r#"
            SELECT id          AS "id: McpServerId",
                   name,
                   description,
                   transport   AS "transport: McpTransport",
                   command,
                   args,
                   url,
                   headers     AS "headers: Json<Vec<(String, EnvValue)>>",
                   env         AS "env: Json<Vec<(String, EnvValue)>>",
                   allow,
                   deny,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM mcp_server
             WHERE id = ANY($1)
            "#,
            ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(McpServer::from).collect())
    }

    /// One MCP server by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn mcp_server_row(&self, id: McpServerId) -> Result<Option<McpServer>> {
        let row = sqlx::query_as!(
            McpServerRow,
            r#"
            SELECT id          AS "id: McpServerId",
                   name,
                   description,
                   transport   AS "transport: McpTransport",
                   command,
                   args,
                   url,
                   headers     AS "headers: Json<Vec<(String, EnvValue)>>",
                   env         AS "env: Json<Vec<(String, EnvValue)>>",
                   allow,
                   deny,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM mcp_server
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(McpServer::from))
    }

    /// Every command, ordered by `name` bytes (MOD-127 M3 D3).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn command_rows(&self) -> Result<Vec<Command>> {
        sqlx::query_as!(
            Command,
            r#"
            SELECT id          AS "id: CommandId",
                   name,
                   description,
                   body,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM command
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The commands whose ids are in `ids`, in no particular order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn command_rows_of(&self, ids: &[Uuid]) -> Result<Vec<Command>> {
        sqlx::query_as!(
            Command,
            r#"
            SELECT id          AS "id: CommandId",
                   name,
                   description,
                   body,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM command
             WHERE id = ANY($1)
            "#,
            ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One command by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn command_row(&self, id: CommandId) -> Result<Option<Command>> {
        sqlx::query_as!(
            Command,
            r#"
            SELECT id          AS "id: CommandId",
                   name,
                   description,
                   body,
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM command
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every env preset, ordered by `name` bytes (MOD-127 M3 D4).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn env_preset_rows(&self) -> Result<Vec<EnvPreset>> {
        let rows = sqlx::query_as!(
            EnvPresetRow,
            r#"
            SELECT id          AS "id: EnvPresetId",
                   name,
                   description,
                   entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM env_preset
             ORDER BY name COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(EnvPreset::from).collect())
    }

    /// The env presets whose ids are in `ids`, in no particular order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn env_preset_rows_of(&self, ids: &[Uuid]) -> Result<Vec<EnvPreset>> {
        let rows = sqlx::query_as!(
            EnvPresetRow,
            r#"
            SELECT id          AS "id: EnvPresetId",
                   name,
                   description,
                   entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM env_preset
             WHERE id = ANY($1)
            "#,
            ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(EnvPreset::from).collect())
    }

    /// One env preset by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn env_preset_row(&self, id: EnvPresetId) -> Result<Option<EnvPreset>> {
        let row = sqlx::query_as!(
            EnvPresetRow,
            r#"
            SELECT id          AS "id: EnvPresetId",
                   name,
                   description,
                   entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                   created_by  AS "created_by: UserId",
                   created_at,
                   updated_at
              FROM env_preset
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(EnvPreset::from))
    }

    /// The attachments at one [`BindingHome`], of every kind: the global rows, a workspace's, or a
    /// project's project, item-kind and phase rows. Ordered by `(ref_id, kind COLLATE "C",
    /// item_kind_id NULLS FIRST, phase_id NULLS FIRST)` (D91, MOD-127 D6): the kind breaks the tie
    /// of a command or env preset holding another kind's id (MOD-127 M3 R1). Each row's `kind`
    /// and `ref_id` become its [`Binding::target`] (MOD-127 M3 D1).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; [`StoreError::ParseEnum`] for a `kind`
    /// this build does not know.
    pub(crate) async fn skill_binding_rows(&self, home: BindingHome) -> Result<Vec<Binding>> {
        let (workspace, project) = match home {
            BindingHome::Global => (None, None),
            BindingHome::Workspace(id) => (Some(id.as_uuid()), None),
            BindingHome::Project(id) => (None, Some(id.as_uuid())),
        };
        let rows = sqlx::query_as!(
            ListedBindingRow,
            r#"
            SELECT id             AS "id: SkillBindingId",
                   kind,
                   ref_id,
                   workspace_id   AS "workspace_id?: WorkspaceId",
                   project_id     AS "project_id?: ProjectId",
                   item_kind_id   AS "item_kind_id?: ItemKindId",
                   phase_id       AS "phase_id?: PhaseId",
                   pinned_version,
                   position,
                   activation     AS "activation: Activation",
                   globs,
                   languages,
                   updated_at
              FROM toolbox_binding
             WHERE (   ($1::uuid IS NOT NULL AND workspace_id = $1)
                    OR ($2::uuid IS NOT NULL AND project_id = $2)
                    OR ($1::uuid IS NULL AND $2::uuid IS NULL
                        AND workspace_id IS NULL AND project_id IS NULL))
             ORDER BY ref_id, kind COLLATE "C", item_kind_id NULLS FIRST, phase_id NULLS FIRST
            "#,
            workspace,
            project,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.into_iter()
            .map(|row| Binding::try_from(row).map_err(StoreError::from))
            .collect()
    }

    /// The row at one natural key (`UNIQUE NULLS NOT DISTINCT (kind, ref_id, workspace_id,
    /// project_id, item_kind_id, phase_id)`), `None` when there is none.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn skill_binding_row(&self, key: BindingKey) -> Result<Option<Binding>> {
        let ref_id = key.target.as_uuid();
        let row = sqlx::query_as!(
            KeyedBindingRow,
            r#"
            SELECT id             AS "id: SkillBindingId",
                   ref_id         AS "skill_id: SkillId",
                   workspace_id   AS "workspace_id?: WorkspaceId",
                   project_id     AS "project_id?: ProjectId",
                   item_kind_id   AS "item_kind_id?: ItemKindId",
                   phase_id       AS "phase_id?: PhaseId",
                   pinned_version,
                   position,
                   activation     AS "activation: Activation",
                   globs,
                   languages,
                   updated_at
              FROM toolbox_binding
             WHERE kind = $1
               AND ref_id = $2
               AND workspace_id IS NOT DISTINCT FROM $3
               AND project_id IS NOT DISTINCT FROM $4
               AND item_kind_id IS NOT DISTINCT FROM $5
               AND phase_id IS NOT DISTINCT FROM $6
            "#,
            key.target.kind().as_str(),
            ref_id,
            key.workspace.map(WorkspaceId::as_uuid),
            key.project.map(ProjectId::as_uuid),
            key.item_kind.map(ItemKindId::as_uuid),
            key.phase.map(PhaseId::as_uuid),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| row.with_kind(key.target.kind())))
    }

    /// One setting on one rung with the rung row's CAS token, or `None` when that row is absent
    /// (plan D8).
    ///
    /// The three rungs are three tables: an `app_setting` row keyed by
    /// [`SettingKey::key`](htui_core::prompt::settings::SettingKey::key), one key of
    /// `project.settings` named by
    /// [`SettingSpec::project_key`](htui_core::prompt::settings::SettingSpec::project_key) (flag
    /// A), and `step_graph_phase.token_budget`. A project or phase row that exists without a value
    /// answers `Some` with `value: None`, which is a different fact from the row not existing:
    /// the first means the rung below answers, the second that there is no rung here at all.
    ///
    /// The rung check is **not** here — [`WriteStore::setting`](htui_core::store::WriteStore::setting)
    /// makes it, so a writer that has already made it does not pay for it twice.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(crate) async fn stored_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
    ) -> Result<Option<StoredSetting>> {
        match rung {
            SettingRung::App => {
                let row = sqlx::query!(
                    "SELECT value, updated_at FROM app_setting WHERE key = $1",
                    key.key(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| StoredSetting {
                    value: Some(row.value),
                    updated_at: row.updated_at,
                }))
            }
            SettingRung::Project(id) => {
                let row = sqlx::query!(
                    "SELECT settings, updated_at FROM project WHERE id = $1",
                    id.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| StoredSetting {
                    value: key
                        .spec()
                        .project_key
                        .and_then(|name| row.settings.get(name).cloned()),
                    updated_at: row.updated_at,
                }))
            }
            SettingRung::Phase(id) => {
                let row = sqlx::query!(
                    "SELECT token_budget, updated_at FROM step_graph_phase WHERE id = $1",
                    id.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| StoredSetting {
                    value: row.token_budget.map(Value::from),
                    updated_at: row.updated_at,
                }))
            }
        }
    }
}

// ---- MOD-137: the graph v2 readers (plan D10, D11; blueprint §T3.4) ----------------------------
//
// Generic over the executor so `replace_graph` reads back, inside its transaction, the body it
// wrote with the same statements (and `.sqlx` entries) the pool readers use.

/// [`PgStore::step_graph_row`] on any executor.
pub(crate) async fn step_graph_row_on<'e, E: PgExecutor<'e>>(
    executor: E,
    id: StepGraphId,
) -> Result<Option<StepGraph>> {
    sqlx::query_as!(
        StepGraphRow,
        r#"
            SELECT id           AS "id: StepGraphId",
                   project_id   AS "project_id: ProjectId",
                   workspace_id AS "workspace_id: WorkspaceId",
                   name,
                   description,
                   -- Inserted between `description` and `created_at`, never appended:
                   -- `is_override` sits mid-struct and `query_as!` binds positionally, so an
                   -- appended column would map `created_at` onto it and type-check (T1 audit A-4).
                   is_override,
                   revision,
                   target_id    AS "target_id: TargetId",
                   created_at,
                   updated_at
              FROM step_graph WHERE id = $1
            "#,
        id.as_uuid(),
    )
    .fetch_optional(executor)
    .await
    .map_err(map_sqlx)?
    .map(StepGraph::try_from)
    .transpose()
}

/// [`PgStore::phase_rows`] on any executor.
pub(crate) async fn phase_rows_on<'e, E: PgExecutor<'e>>(
    executor: E,
    graph: StepGraphId,
) -> Result<Vec<StepGraphPhase>> {
    sqlx::query_as!(
        StepGraphPhase,
        r#"
            SELECT id               AS "id: PhaseId",
                   graph_id         AS "graph_id: StepGraphId",
                   position,
                   name,
                   fan_out,
                   gate             AS "gate: Gate",
                   gate_hard,
                   retry_limit,
                   input_kinds,
                   output_kind,
                   isolation        AS "isolation: Isolation",
                   command_queue    AS "command_queue: CommandQueue",
                   verify_command,
                   template_name,
                   template_version,
                   token_budget,
                   persona_id       AS "persona_id: PersonaId",
                   split                AS "split: Split",
                   palette,
                   plan_scope           AS "plan_scope: PlanScope",
                   planner_persona_id   AS "planner_persona_id: PersonaId",
                   planner_agent_id     AS "planner_agent_id: AgentId",
                   planner_model,
                   integrate_persona_id AS "integrate_persona_id: PersonaId",
                   integrate_agent_id   AS "integrate_agent_id: AgentId",
                   integrate_model,
                   max_parts,
                   deadline_seconds,
                   judge_agent_id       AS "judge_agent_id: AgentId",
                   judge_model,
                   subgraph_graph_id    AS "subgraph_graph_id: StepGraphId",
                   subgraph_source      AS "subgraph_source: SubgraphSource",
                   needs_repo,
                   updated_at
              FROM step_graph_phase
             WHERE graph_id = $1
             ORDER BY position
            "#,
        graph.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)
}

/// `step_graph_edge` as Postgres hands it over: `predicate` as plain JSON, folded into
/// [`EdgePredicate`]. Field order is the SELECT order.
struct EdgeRow {
    id: EdgeId,
    graph_id: StepGraphId,
    from_phase_id: PhaseId,
    to_phase_id: PhaseId,
    kind: EdgeKind,
    predicate: Option<Value>,
    loop_limit: Option<i32>,
}

impl From<EdgeRow> for StepGraphEdge {
    fn from(row: EdgeRow) -> Self {
        Self {
            id: row.id,
            graph_id: row.graph_id,
            from: row.from_phase_id,
            to: row.to_phase_id,
            kind: row.kind,
            predicate: row.predicate.map(EdgePredicate),
            loop_limit: row.loop_limit,
        }
    }
}

/// A graph's edges by (from position, to position, kind bytes), blueprint §1.3; empty for an
/// unknown graph.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn graph_edges_on<'e, E: PgExecutor<'e>>(
    executor: E,
    graph: StepGraphId,
) -> Result<Vec<StepGraphEdge>> {
    let rows = sqlx::query_as!(
        EdgeRow,
        r#"
        SELECT e.id            AS "id: EdgeId",
               e.graph_id      AS "graph_id: StepGraphId",
               e.from_phase_id AS "from_phase_id: PhaseId",
               e.to_phase_id   AS "to_phase_id: PhaseId",
               e.kind          AS "kind: EdgeKind",
               e.predicate,
               e.loop_limit
          FROM step_graph_edge e
          JOIN step_graph_phase f ON f.id = e.from_phase_id
          JOIN step_graph_phase t ON t.id = e.to_phase_id
         WHERE e.graph_id = $1
         ORDER BY f.position, t.position, e.kind COLLATE "C"
        "#,
        graph.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)?;
    Ok(rows.into_iter().map(StepGraphEdge::from).collect())
}

/// A phase's parts by `position`; empty for an unknown phase.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn phase_parts_on<'e, E: PgExecutor<'e>>(
    executor: E,
    phase: PhaseId,
) -> Result<Vec<PhasePart>> {
    sqlx::query_as!(
        PhasePart,
        r#"
        SELECT phase_id   AS "phase_id: PhaseId",
               position,
               key,
               title,
               brief,
               owned_paths,
               acceptance,
               agent_id   AS "agent_id: AgentId",
               model,
               persona_id AS "persona_id: PersonaId"
          FROM phase_part
         WHERE phase_id = $1
         ORDER BY position
        "#,
        phase.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)
}

/// [`PgStore::phase_agents`] on any executor.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn phase_agents_on<'e, E: PgExecutor<'e>>(
    executor: E,
    phase: PhaseId,
) -> Result<Vec<PhaseAgent>> {
    // The literal is byte-identical to the one `phase_agents` held, so `.sqlx` is unchanged.
    sqlx::query_as!(
        PhaseAgent,
        r#"
            SELECT phase_id AS "phase_id: PhaseId",
                   position,
                   agent_id AS "agent_id: htui_core::model::AgentId",
                   model
              FROM phase_agent
             WHERE phase_id = $1
             ORDER BY position
            "#,
        phase.as_uuid(),
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)
}

/// The personas `ids` name, in `name` byte order; an id that names no row is absent. On any
/// executor, because [`resolve_graph_on`] reads them inside its transaction.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn persona_rows_by_id_on<'e, E: PgExecutor<'e>>(
    executor: E,
    ids: &[Uuid],
) -> Result<Vec<Persona>> {
    // Byte-identical to the literal `PgStore::persona_rows_by_id` held, so `.sqlx` is unchanged.
    let rows = sqlx::query_as!(
        PersonaRow,
        r#"
            SELECT id          AS "id: PersonaId",
                   name,
                   description,
                   body,
                   tools       AS "tools: Json<PersonaTools>",
                   permission  AS "permission: Json<PersonaPermission>",
                   created_at,
                   updated_at
              FROM persona
             WHERE id = ANY($1)
             ORDER BY name COLLATE "C"
            "#,
        ids,
    )
    .fetch_all(executor)
    .await
    .map_err(map_sqlx)?;
    Ok(rows.into_iter().map(Persona::from).collect())
}

/// [`PgStore::resolve_graph`]'s reads on one connection, which the caller holds in a
/// `REPEATABLE READ` transaction (MOD-138 F7).
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn resolve_graph_on(
    conn: &mut PgConnection,
    item: ItemId,
) -> Result<Option<ResolvedGraph>> {
    // Byte-identical to the literal `resolve_graph` held, so `.sqlx` is unchanged.
    let Some(graph_id) = sqlx::query_scalar!(
        r#"
            SELECT COALESCE(i.step_graph_id, k.default_graph_id)
                       AS "graph_id?: htui_core::model::StepGraphId"
              FROM item i JOIN item_kind k ON k.id = i.kind_id
             WHERE i.id = $1
            "#,
        item.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .flatten() else {
        return Ok(None);
    };
    Box::pin(resolve_graph_by_id_on(conn, graph_id)).await
}

/// MOD-143 S8: [`resolve_graph_on`]'s reads after its graph-id lookup, for one graph by id, on a
/// connection the caller holds in a `REPEATABLE READ` transaction. `None` when the graph is gone.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn resolve_graph_by_id_on(
    conn: &mut PgConnection,
    graph_id: StepGraphId,
) -> Result<Option<ResolvedGraph>> {
    let Some(graph) = step_graph_row_on(&mut *conn, graph_id).await? else {
        return Ok(None);
    };

    let mut phases = Vec::new();
    for phase in phase_rows_on(&mut *conn, graph_id).await? {
        let agents = phase_agents_on(&mut *conn, phase.id).await?;
        // MOD-138 D10: the node's default parts.
        let parts = phase_parts_on(&mut *conn, phase.id).await?;
        phases.push(ResolvedPhase {
            phase,
            agents,
            persona: None,
            parts,
        });
    }
    // MOD-26 D6: one read over the distinct bound personas.
    let mut ids: Vec<Uuid> = phases
        .iter()
        .filter_map(|row| row.phase.persona_id)
        .map(PersonaId::as_uuid)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if !ids.is_empty() {
        let personas = persona_rows_by_id_on(&mut *conn, &ids).await?;
        for row in &mut phases {
            row.persona = row
                .phase
                .persona_id
                .and_then(|id| personas.iter().find(|persona| persona.id == id).cloned());
        }
    }
    // MOD-138 D10: the edges, in the same snapshot as the phases they name.
    let edges = graph_edges_on(&mut *conn, graph_id).await?;
    Ok(Some(ResolvedGraph {
        graph,
        phases,
        edges,
    }))
}

/// The whole body `replace_graph` writes, as stored (blueprint F10, §T3.4): the graph row, its
/// phases, their candidates and parts (one statement each, grouped by phase here) and its edges.
/// `None` for an unknown graph.
///
/// # Errors
///
/// Whatever the driver reports, through [`map_sqlx`].
pub(crate) async fn graph_body_on(
    conn: &mut PgConnection,
    graph: StepGraphId,
) -> Result<Option<GraphBody>> {
    let Some(row) = step_graph_row_on(&mut *conn, graph).await? else {
        return Ok(None);
    };
    let phases = phase_rows_on(&mut *conn, graph).await?;
    let agents = sqlx::query_as!(
        PhaseAgent,
        r#"
        SELECT a.phase_id AS "phase_id: PhaseId",
               a.position,
               a.agent_id AS "agent_id: AgentId",
               a.model
          FROM phase_agent a
          JOIN step_graph_phase p ON p.id = a.phase_id
         WHERE p.graph_id = $1
         ORDER BY p.position, a.position
        "#,
        graph.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let parts = sqlx::query_as!(
        PhasePart,
        r#"
        SELECT pp.phase_id   AS "phase_id: PhaseId",
               pp.position,
               pp.key,
               pp.title,
               pp.brief,
               pp.owned_paths,
               pp.acceptance,
               pp.agent_id   AS "agent_id: AgentId",
               pp.model,
               pp.persona_id AS "persona_id: PersonaId"
          FROM phase_part pp
          JOIN step_graph_phase p ON p.id = pp.phase_id
         WHERE p.graph_id = $1
         ORDER BY p.position, pp.position
        "#,
        graph.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let edges = graph_edges_on(&mut *conn, graph).await?;
    let mut agents_of: BTreeMap<PhaseId, Vec<PhaseAgent>> = BTreeMap::new();
    for agent in agents {
        agents_of.entry(agent.phase_id).or_default().push(agent);
    }
    let mut parts_of: BTreeMap<PhaseId, Vec<PhasePart>> = BTreeMap::new();
    for part in parts {
        parts_of.entry(part.phase_id).or_default().push(part);
    }
    let nodes = phases
        .into_iter()
        .map(|phase| NodeBody {
            agents: agents_of.remove(&phase.id).unwrap_or_default(),
            parts: parts_of.remove(&phase.id).unwrap_or_default(),
            phase,
        })
        .collect();
    Ok(Some(GraphBody {
        graph: row,
        nodes,
        edges,
    }))
}

/// `step_graph` as Postgres hands it over (MOD-137 D3, blueprint F13): the two owner columns,
/// folded into [`GraphScope`] by `TryFrom`. Field order is the SELECT order.
pub(crate) struct StepGraphRow {
    pub(crate) id: StepGraphId,
    pub(crate) project_id: Option<ProjectId>,
    pub(crate) workspace_id: Option<WorkspaceId>,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) is_override: bool,
    pub(crate) revision: i64,
    pub(crate) target_id: Option<TargetId>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

impl TryFrom<StepGraphRow> for StepGraph {
    type Error = StoreError;

    fn try_from(row: StepGraphRow) -> Result<Self> {
        let scope =
            GraphScope::from_columns(row.project_id, row.workspace_id).ok_or_else(|| {
                StoreError::Backend(format!(
                    "step_graph `{}` has both project_id and workspace_id (ck_step_graph_owner)",
                    row.id
                ))
            })?;
        Ok(Self {
            id: row.id,
            scope,
            name: row.name,
            description: row.description,
            is_override: row.is_override,
            revision: row.revision,
            target_id: row.target_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

impl PgStore {
    /// The `run_step` rows of `run_ids` as [`RunSummary::steps`] projects them, ordered by
    /// `(run_id, position, attempt, fanout_index)`: [`ReadStore::runs`]' second statement, shared
    /// with `latest_graph_runs` (MOD-136 M4 S2) so the two cannot project a step differently.
    pub(super) async fn step_rows(&self, run_ids: &[Uuid]) -> Result<Vec<StepRow>> {
        sqlx::query_as!(
            StepRow,
            r#"
            SELECT s.run_id       AS "run_id: RunId",
                   s.id           AS "id: StepId",
                   s.position,
                   s.attempt,
                   s.fanout_index,
                   s.phase_name,
                   s.agent_id     AS "agent_id: htui_core::model::AgentId",
                   s.model,
                   s.status       AS "status: htui_core::model::StepStatus",
                   s.gate_outcome AS "gate_outcome: htui_core::model::GateOutcome",
                   s.started_at,
                   s.finished_at,
                   -- Plan D106's two figures, derived from `trim_record` in SQL rather than
                   -- returned whole: the record is a document the Runs pane has no room for, and
                   -- §6.1 exposes neither it nor `prompt_digest`. `htui_core::model::prompt_summary`
                   -- is the same derivation in Rust, and `MemStore` uses it, so the two agree by
                   -- the `set_step_prompt` conformance case rather than by luck.
                   --
                   -- Guarded casts rather than casts (T68, F-52): `trim_record` is an untyped
                   -- `JSONB` column, and a bare `(…->>'estimated_after')::int` *raises* on a
                   -- string, a float or a number outside `i32`, as `jsonb_array_elements` does on
                   -- a `sections` that is not an array and `::bool` on a `trimmed` that is not
                   -- one. Any of those would fail the whole Runs read over one bad row, where
                   -- `prompt_summary` answers `(None, false)`; a `CASE` whose guard fails yields
                   -- SQL `NULL`, which is the same answer.
                   --
                   -- The guard is a **text** test and not a numeric one, because `Value::as_i64`
                   -- rejects a float by its *type* and no numeric predicate can see that: `35988.0`
                   -- is integral, is in `i32` range, and satisfies `@.floor() == @`, so the
                   -- jsonpath this replaces admitted it and then handed `::int` the text
                   -- `35988.0`, which raises (T68, F-52 review, H1). `jsonb` preserves the trailing
                   -- `.0` a float was written with, so the regex sees the difference the numeric
                   -- predicates cannot, and it also bounds the digits so the `::bigint` that
                   -- range-checks cannot itself overflow. (A record whose wire text says `1e3`
                   -- would normalise to `1000` and project as an integer where Rust reads a float;
                   -- `set_step_prompt` takes a `serde_json::Value`, which never writes that form.)
                   CASE WHEN jsonb_typeof(s.trim_record->'estimated_after') = 'number'
                         AND (s.trim_record->>'estimated_after') ~ '^-?[0-9]{1,10}$'
                         AND (s.trim_record->>'estimated_after')::bigint
                             BETWEEN -2147483648 AND 2147483647
                        THEN (s.trim_record->>'estimated_after')::int
                   END                                              AS "prompt_tokens?",
                   -- An `EXISTS` over the elements and not `jsonb_path_exists`, for the same
                   -- reason: SQL/JSON's **lax** mode (the default) auto-wraps a non-array before
                   -- `[*]` and unwraps a nested one, so `$.sections[*] ? (@.trimmed == true)`
                   -- answered `true` for a `sections` that is one section rather than a list of
                   -- them, for one nested an array too deep, and — because `==` unwraps its
                   -- operand too — for a `trimmed` of `[true]`. Rust reads all three as `false`
                   -- (`Value::as_array`, then `as_bool`), and so does the mirror (T68, F-52
                   -- review, H2 and F-90).
                   --
                   -- The `jsonb_typeof` guard keeps this total where a bare
                   -- `jsonb_array_elements` would raise on a non-array, and `e->'trimmed'` is
                   -- `NULL` on a scalar element rather than an error. `jsonb` equality against
                   -- `'true'` is exact — it rejects `1`, `"true"` and `[true]` — which is
                   -- `Value::as_bool() == Some(true)` exactly.
                   CASE WHEN jsonb_typeof(s.trim_record->'sections') = 'array'
                        THEN EXISTS (SELECT 1
                                       FROM jsonb_array_elements(s.trim_record->'sections') e
                                      WHERE e->'trimmed' = 'true'::jsonb)
                        ELSE false
                   END                                              AS "trimmed!",
                   -- MOD-4 milestone 1: the six `RunStepSummary` fields ANA-2 added, appended in
                   -- the struct's order because `query_as!` binds positionally. `agent_name` is
                   -- what `MemStore::run_steps` reads out of its agent map, so the projection
                   -- joins the registry rather than leaving the Runs pane an id.
                   s.usage,
                   s.selected,
                   s.exit_code,
                   s.verify_outcome AS "verify_outcome: htui_core::model::VerifyOutcome",
                   s.promoted_at,
                   a.name                                           AS "agent_name?",
                   -- Appended, positional: `run_step.gate_note`.
                   s.gate_note,
                   -- Appended, positional: `run_step.opening` (MOD-37 M5).
                   s.opening AS "opening: htui_core::model::StepOpening"
              FROM run_step s
              LEFT JOIN agent a ON a.id = s.agent_id
             WHERE s.run_id = ANY($1)
             ORDER BY s.run_id, s.position, s.attempt, s.fanout_index
            "#,
            run_ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}

#[cfg(test)]
mod tests {
    use htui_core::model::RunStatus;

    use super::{LIVE_RUN_STATUSES, TOP_BAR_RUN_STATUSES};

    #[test]
    fn live_runs_literal_matches_run_status() {
        let from_model: Vec<&str> = RunStatus::ALL
            .iter()
            .filter(|status| status.is_active())
            .map(|status| status.as_str())
            .collect();
        assert_eq!(
            from_model,
            LIVE_RUN_STATUSES.to_vec(),
            "the `status IN (...)` literal of `waiting_candidates` and `RunStatus::is_active` must \
             agree"
        );
    }

    /// The `r.status IN (...)` filter `LIVE_RUN_STATUSES` spells: quoted, comma-spaced.
    fn live_status_filter() -> String {
        let literal = LIVE_RUN_STATUSES
            .iter()
            .map(|status| format!("'{status}'"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("r.status IN ({literal})")
    }

    /// Whether `delete_workspace_once`'s body in `src` counts live runs with `filter`. Only
    /// the method's own body counts: the queue_batch drain in `write.rs` spells the same filter.
    fn delete_workspace_once_counts(src: &str, filter: &str) -> bool {
        let start = src
            .find("async fn delete_workspace_once(")
            .expect("`delete_workspace_once` is in write.rs");
        let body = &src[start..];
        // The method's closing brace is the first one back at the impl's 4-space indent.
        let end = body
            .find("\n    }\n")
            .expect("`delete_workspace_once` closes");
        body[..end].contains(filter)
    }

    /// MOD-147 M1 R1 (M2): `delete_workspace_once`'s scope-row live-run count spells the same
    /// list, quoted and comma-spaced, so a status added to `RunStatus::is_active` fails here
    /// before a stopped run's workspace can be deleted under it.
    #[test]
    fn delete_workspace_live_literal_matches_run_status() {
        let filter = live_status_filter();
        let src = include_str!("write.rs");
        assert!(
            delete_workspace_once_counts(src, &filter),
            "`delete_workspace_once` must count runs with `{filter}`"
        );
        // Negative control: the same filter elsewhere in `write.rs` (the queue_batch drain)
        // must not satisfy the check once `delete_workspace_once`'s own list drifts.
        let start = src
            .find("async fn delete_workspace_once(")
            .expect("`delete_workspace_once` is in write.rs");
        let drifted_body = src[start..].replacen(&filter, "r.status IN ('queued')", 1);
        let drifted = format!("{}{drifted_body}", &src[..start]);
        assert!(
            !delete_workspace_once_counts(&drifted, &filter),
            "a drifted `delete_workspace_once` list must fail the check"
        );
    }

    #[test]
    fn top_bar_runs_literal_matches_run_status() {
        let from_model: Vec<&str> = RunStatus::ALL
            .iter()
            .filter(|status| status.on_top_bar())
            .map(|status| status.as_str())
            .collect();
        assert_eq!(
            from_model,
            TOP_BAR_RUN_STATUSES.to_vec(),
            "the `status IN (...)` literal of `active_runs` and `RunStatus::on_top_bar` must agree"
        );
    }

    /// `items`' `states` `CASE` (MOD-144, B1; MOD-133 M2 E2), transcribed arm by arm: the stored
    /// status's text, then the latest graph run's text (`NULL` → `open`, `awaiting_approval` →
    /// `needs_you`, `waiting` → `running` (MOD-143 S2), `done` over a `refused` landing →
    /// `land_refused`, over a `pending` one → `landing`).
    fn item_state_case(status: &str, latest: Option<&str>, landing: Option<&str>) -> String {
        match (status, latest, landing) {
            ("closed", _, _) => "closed",
            ("blocked", _, _) => "blocked",
            (_, None, _) => "open",
            (_, Some("awaiting_approval"), _) => "needs_you",
            (_, Some("waiting"), _) => "running",
            (_, Some("done"), Some("refused")) => "land_refused",
            (_, Some("done"), Some("pending")) => "landing",
            (_, Some(run), _) => run,
        }
        .to_owned()
    }

    #[test]
    fn item_state_case_matches_item_state_of() {
        use htui_core::model::{ItemState, RunLanding, Status};

        let latest = core::iter::once(None).chain(
            RunStatus::ALL
                .iter()
                .copied()
                .filter(|run| *run != RunStatus::Cancelled)
                .map(Some),
        );
        let mut rows = 0;
        for latest in latest {
            for landing in core::iter::once(None).chain(RunLanding::ALL.iter().copied().map(Some)) {
                for status in Status::ALL {
                    assert_eq!(
                        item_state_case(
                            status.as_str(),
                            latest.map(RunStatus::as_str),
                            landing.map(RunLanding::as_str),
                        ),
                        ItemState::of_landing(*status, latest, landing).as_str(),
                        "the SQL state of a `{status}` item over a {latest:?} latest graph run \
                         landing {landing:?}"
                    );
                    rows += 1;
                }
            }
        }
        assert_eq!(
            rows,
            3 * 8 * 3,
            "every status over no run and the seven non-cancelled ones, each over no landing, \
             `pending` and `refused`"
        );
    }
}
