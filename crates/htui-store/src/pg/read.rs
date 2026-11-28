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
    fn items(
        &self,
        scope: &Scope,
        filter: &ItemFilter,
    ) -> impl Future<Output = Result<Vec<ItemSummary>>> {
        self.items_impl(scope, filter)
    }

    fn item(&self, id: ItemId) -> impl Future<Output = Result<Option<Item>>> {
        self.item_impl(id)
    }

    fn links(&self, id: ItemId, hops: u8) -> impl Future<Output = Result<LinkGraph>> {
        self.links_impl(id, hops)
    }

    fn documents(&self, id: ItemId) -> impl Future<Output = Result<Vec<DocumentHead>>> {
        self.documents_impl(id)
    }

    fn notes(&self, id: ItemId) -> impl Future<Output = Result<Vec<Note>>> {
        self.notes_impl(id)
    }

    fn runs(&self, id: ItemId) -> impl Future<Output = Result<Vec<RunSummary>>> {
        self.runs_impl(id)
    }

    fn step_events(&self, step: StepId) -> impl Future<Output = Result<Option<Vec<SessionEvent>>>> {
        self.step_events_impl(step)
    }

    fn step_tail(&self, step: StepId, from: i32) -> impl Future<Output = Result<Option<StepTail>>> {
        self.step_tail_impl(step, from)
    }

    fn document(&self, id: DocumentId) -> impl Future<Output = Result<Option<Document>>> {
        self.document_impl(id)
    }

    fn documents_of_kinds(
        &self,
        item: ItemId,
        kinds: &[String],
    ) -> impl Future<Output = Result<Vec<Document>>> {
        self.documents_of_kinds_impl(item, kinds)
    }

    fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> impl Future<Output = Result<Vec<UpstreamEntry>>> {
        self.upstream_summaries_impl(id, hops, scope)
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

    fn run(&self, id: RunId) -> impl Future<Output = Result<Option<Run>>> {
        self.run_impl(id)
    }

    fn run_steps(&self, run: RunId) -> impl Future<Output = Result<Vec<RunStep>>> {
        self.run_steps_impl(run)
    }

    fn step_trees(&self, step: StepId) -> impl Future<Output = Result<Vec<RunStepTree>>> {
        self.step_trees_impl(step)
    }

    fn step_commits(&self, step: StepId) -> impl Future<Output = Result<Vec<RunStepCommit>>> {
        self.step_commits_impl(step)
    }

    fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> impl Future<Output = Result<Vec<ResolvedInput>>> {
        self.resolve_inputs_impl(item, run, kinds)
    }

    fn requirement_spec(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Option<RequirementSpec>>> {
        self.requirement_spec_impl(project)
    }

    fn requirement_areas(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Vec<RequirementArea>>> {
        self.requirement_areas_impl(project)
    }

    fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> impl Future<Output = Result<Vec<Requirement>>> {
        self.requirements_impl(project, filter)
    }

    fn requirement(&self, id: RequirementId) -> impl Future<Output = Result<Option<Requirement>>> {
        self.requirement_impl(id)
    }

    fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> impl Future<Output = Result<Option<Vec<RequirementRevision>>>> {
        self.requirement_revisions_impl(id)
    }

    fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> impl Future<Output = Result<Option<Vec<MemoryEntry>>>> {
        self.memory_entries_impl(project, states)
    }

    fn memory_revisions(
        &self,
        id: MemoryEntryId,
    ) -> impl Future<Output = Result<Option<Vec<MemoryRevision>>>> {
        self.memory_revisions_impl(id)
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

    fn item_requirements(&self, item: ItemId) -> impl Future<Output = Result<Vec<ItemCitation>>> {
        self.item_requirements_impl(item)
    }

    fn requirement_coverage(
        &self,
        requirement: RequirementId,
    ) -> impl Future<Output = Result<Vec<CoverageRow>>> {
        self.requirement_coverage_impl(requirement)
    }

    fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Vec<(RequirementId, CoverageRow)>>> {
        self.project_requirement_coverage_impl(project)
    }

    fn requirement_refinements(
        &self,
        id: RequirementId,
    ) -> impl Future<Output = Result<Vec<Requirement>>> {
        self.requirement_refinements_impl(id)
    }

    fn tool_call_counts(&self, item: ItemId) -> impl Future<Output = Result<Vec<ToolCallCount>>> {
        self.tool_call_counts_impl(item)
    }

    fn waiting_candidates(
        &self,
        scope: &Scope,
    ) -> impl Future<Output = Result<Vec<WaitingCandidate>>> {
        self.waiting_candidates_impl(scope)
    }

    fn close_out_checklist(&self, item: ItemId) -> impl Future<Output = Result<CloseOutChecklist>> {
        self.close_out_checklist_impl(item)
    }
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

mod bindings;
mod catalog;
mod graphs;
mod queue;
mod requirements;
mod run_reads;
mod workspaces;
pub(crate) use graphs::*;
