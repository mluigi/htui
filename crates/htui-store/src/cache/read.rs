//! `impl ReadStore for CacheStore` plus the seven inherent reads (blueprint C.12; the last three
//! are MOD-2 milestone 4's).
//!
//! The SQL is the Postgres text of C.7 / C.8 with three mechanical substitutions, and nothing
//! else:
//!
//! 1. `= ANY($1)` becomes `IN (<n placeholders>)`, built at run time (SQLite has no array type),
//!    and `array_position($1, i.project_id)` becomes the equivalent `CASE` over the same ids;
//! 2. `i.required_tags @> $4` becomes one `EXISTS` over `json_each(i.required_tags)` per wanted
//!    tag;
//! 3. `AND l.deleted_at IS NULL` disappears - a tombstone is already gone from the mirror (C.11).
//!
//! Everything else is identical, ordering rules included: `ORDER BY kind, version`,
//! `ORDER BY created_at, id`, `ORDER BY queued_at DESC`, `ORDER BY position, attempt,
//! fanout_index` and `ORDER BY seq`, because ANA-9 §11.4 compares a mirror read with a Postgres
//! read row for row.
//!
//! Queries here are **runtime-checked** `sqlx::query` with `.bind(..)`, never `query!`: one crate
//! has one `DATABASE_URL` for the macros and it is the Postgres one (plan D2). Nothing in this
//! file contributes a `.sqlx/query-*.json`.
//!
//! # Decoding
//!
//! Every helper below exists because the sqlx 0.9 SQLite driver would otherwise get the column
//! silently wrong; none of them is optional (blueprint H.9, H.10). Enums need no helper: the
//! `str_enum!` derive emits a SQLite `Type`/`Decode` over `str`.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use htui_core::model::OwnerDocument;
use htui_core::model::StepRole;
use htui_core::model::{
    Agent, AgentId, AgentSummary, Billing, BoxId, BoxInfo, CitationKind, CoverageRow, Document,
    DocumentHead, DocumentId, EventKind, EventRole, GateOutcome, Isolation, Item, ItemCitation,
    ItemFilter, ItemId, ItemKind, ItemKindId, ItemSummary, LinkEdge, LinkGraph, LinkKind, LinkNode,
    MemoryEntry, MemoryEntryId, MemoryRevision, MemoryState, Note, NoteId, OsFamily, Priority,
    Project, ProjectId, ProjectRef, PromptScope, RefusedLanding, RepoId, Requirement,
    RequirementArea, RequirementFilter, RequirementId, RequirementRevision, RequirementSpec,
    RequirementState, Resolution, ResolvedInput, Run, RunId, RunKind, RunLanding, RunMode,
    RunStatus, RunStep, RunStepCommit, RunStepSummary, RunStepTree, RunSummary, Scope,
    SessionEvent, Status, StepGraphId, StepId, StepOpening, StepStatus, StepTail, ToolCallCount,
    Transport, UpstreamEntry, UserId, VerifyOutcome, WaitingCandidate, WorkspaceId,
    WorkspaceSummary,
};
use htui_core::model::{ArtifactLinkKind, IntegrateMode, LinkedDocument};
use htui_core::model::{
    CloseOutChecklist, CloseOutFacts, CloseOutRecord, CloseOutWaiting, Integration,
    IntegrationState, OpenChild,
};
use htui_core::model::{PlanScope, PlanStatus, RunPlan, RunPlanId};
use htui_core::model::{Target, TargetId, TargetKind, TargetSource};
use htui_core::store::{ReadStore, Result, StoreError};
use serde_json::Value;
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row as _};
use uuid::Uuid;

use super::CacheStore;
use crate::error::map_sqlx;
use crate::{MAX_UPSTREAM_HOPS, order_documents};

// ------------------------------------------------------------------------------------------------
// Decoding helpers
// ------------------------------------------------------------------------------------------------

/// TEXT -> a UUID newtype.
///
/// `Uuid: Type<Sqlite>` is a **BLOB** in sqlx 0.9 (`sqlx-sqlite-0.9.0/src/types/uuid.rs`: `Decode`
/// calls `value.blob_borrowed()`), so a TEXT UUID column can never be decoded straight into `Uuid`
/// or into a transparent newtype over it (blueprint H.9).
pub(crate) fn uuid_col<T: From<Uuid>>(column: &str, text: &str) -> Result<T> {
    Uuid::parse_str(text)
        .map(T::from)
        .map_err(|_| bad(column, "a UUID"))
}

/// [`uuid_col`] over a nullable column.
pub(crate) fn opt_uuid_col<T: From<Uuid>>(column: &str, text: Option<&str>) -> Result<Option<T>> {
    text.map(|text| uuid_col(column, text)).transpose()
}

/// INTEGER microseconds -> `DateTime<Utc>`.
///
/// sqlx 0.9 decodes an INTEGER datetime as **seconds**
/// (`sqlx-sqlite-0.9.0/src/types/chrono.rs::decode_datetime_from_int` -> `timestamp_opt(v, 0)`)
/// and encodes a `DateTime` as RFC-3339 **text**, so both directions must be explicit. This one is
/// silent - a wrong-by-a-million timestamp decodes without an error - which makes it the single
/// most important helper here (blueprint H.10).
pub(crate) fn ts_col(column: &str, micros: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp_micros(micros).ok_or_else(|| bad(column, "a timestamp"))
}

/// [`ts_col`] over a nullable column.
pub(crate) fn opt_ts_col(column: &str, micros: Option<i64>) -> Result<Option<DateTime<Utc>>> {
    micros.map(|micros| ts_col(column, micros)).transpose()
}

/// `DateTime<Utc>` -> INTEGER microseconds, the only way a timestamp is written to the mirror.
#[must_use]
pub(crate) fn ts_bind(at: DateTime<Utc>) -> i64 {
    at.timestamp_micros()
}

/// TEXT holding a JSON array -> `Vec<String>` (`required_tags`, `touched_paths`, `probed_tags`).
pub(crate) fn strings_col(column: &str, text: &str) -> Result<Vec<String>> {
    serde_json::from_str(text).map_err(|_| bad(column, "a JSON array of strings"))
}

/// TEXT holding a JSON array of hyphenated uuids -> `Vec<RepoId>` (`run.repo_scope`).
///
/// The mirror has no array type, so `refresh_run` writes the `UUID[]` column as JSON; this is the
/// other half of that (plan D7).
pub(crate) fn repos_col(column: &str, text: &str) -> Result<Vec<RepoId>> {
    strings_col(column, text)?
        .iter()
        .map(|id| uuid_col::<RepoId>(column, id))
        .collect()
}

/// TEXT holding JSON -> `serde_json::Value` (`payload`, `raw`, `settings`, `graph_snapshot`,
/// `trim_record`, `usage`).
pub(crate) fn json_col(column: &str, text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|_| bad(column, "JSON"))
}

/// [`json_col`] over a nullable column.
pub(crate) fn opt_json_col(column: &str, text: Option<&str>) -> Result<Option<Value>> {
    text.map(|text| json_col(column, text)).transpose()
}

/// INTEGER 0/1 -> bool.
///
/// Written by MOD-6 ahead of its first reader, because `INTEGER` has no truthiness of its own and
/// re-deriving the conversion per call site is how `bool` on SQLite gets mirrored wrong.
/// [`CacheStore::agents`]'s `agent.enabled` is that first reader (MOD-2 milestone 4).
#[must_use]
pub(crate) const fn bool_col(v: i64) -> bool {
    v != 0
}

/// A corrupt mirror degrades to an error the TUI can show, never to a panic: the rebuild path of
/// [`CacheStore::rebuild`] exists for exactly this.
fn bad(column: &str, shape: &str) -> StoreError {
    StoreError::Backend(format!("cache: {column} is not {shape}"))
}

/// `?, ?, ?` for `n` bound values, or `NULL` when `n` is zero (`IN ()` is a syntax error and
/// `IN (NULL)` matches nothing, which is what an empty list means).
fn placeholders(n: usize) -> String {
    if n == 0 {
        return "NULL".to_owned();
    }
    let mut out = String::with_capacity(n * 3);
    for i in 0..n {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('?');
    }
    out
}

// ------------------------------------------------------------------------------------------------
// Row -> model
// ------------------------------------------------------------------------------------------------

/// One `item` row, every column of §5.5.
fn item_of(row: &SqliteRow) -> Result<Item> {
    Ok(Item {
        id: uuid_col("item.id", &text(row, "id")?)?,
        project_id: uuid_col("item.project_id", &text(row, "project_id")?)?,
        kind_id: uuid_col("item.kind_id", &text(row, "kind_id")?)?,
        key_prefix: text(row, "key_prefix")?,
        key_number: get(row, "key_number")?,
        key: text(row, "key")?,
        title: text(row, "title")?,
        body: text(row, "body")?,
        status: get::<Status>(row, "status")?,
        priority: get(row, "priority")?,
        required_tags: strings_col("item.required_tags", &text(row, "required_tags")?)?,
        touched_paths: strings_col("item.touched_paths", &text(row, "touched_paths")?)?,
        step_graph_id: opt_uuid_col::<StepGraphId>(
            "item.step_graph_id",
            opt_text(row, "step_graph_id")?.as_deref(),
        )?,
        target_id: opt_uuid_col::<TargetId>(
            "item.target_id",
            opt_text(row, "target_id")?.as_deref(),
        )?,
        version: get(row, "version")?,
        created_by: uuid_col::<UserId>("item.created_by", &text(row, "created_by")?)?,
        created_at: ts_col("item.created_at", get(row, "created_at")?)?,
        updated_at: ts_col("item.updated_at", get(row, "updated_at")?)?,
        closed_at: opt_ts_col("item.closed_at", get(row, "closed_at")?)?,
        resolution: get::<Option<Resolution>>(row, "resolution")?,
    })
}

/// Every `target` column, in [`target_of`]'s names (MOD-130 M1, D15).
const TARGET_SELECT: &str = "id, name, kind, locator, box_id, probed_at, probe_error, \
     image_digest, retired_at, created_at, updated_at, probed_by_box_id";

/// One `target` row, every column of `cache_migrations/0014_execution_targets.sql` (MOD-130 M1,
/// D15), `0016_target_image_digest.sql` (MOD-44 M1, P12) and `0017_target_probed_by.sql`
/// (MOD-131 M1, P9).
fn target_of(row: &SqliteRow) -> Result<Target> {
    Ok(Target {
        id: uuid_col("target.id", &text(row, "id")?)?,
        name: text(row, "name")?,
        kind: get::<TargetKind>(row, "kind")?,
        locator: json_col("target.locator", &text(row, "locator")?)?,
        box_id: opt_uuid_col::<BoxId>("target.box_id", opt_text(row, "box_id")?.as_deref())?,
        probed_at: opt_ts_col("target.probed_at", get(row, "probed_at")?)?,
        probed_by: opt_uuid_col::<BoxId>(
            "target.probed_by_box_id",
            opt_text(row, "probed_by_box_id")?.as_deref(),
        )?,
        probe_error: opt_text(row, "probe_error")?,
        image_digest: opt_text(row, "image_digest")?,
        retired_at: opt_ts_col("target.retired_at", get(row, "retired_at")?)?,
        created_at: ts_col("target.created_at", get(row, "created_at")?)?,
        updated_at: ts_col("target.updated_at", get(row, "updated_at")?)?,
    })
}

/// The list projection of one `item` row.
fn item_summary_of(row: &SqliteRow) -> Result<ItemSummary> {
    Ok(ItemSummary {
        id: uuid_col("item.id", &text(row, "id")?)?,
        project_id: uuid_col("item.project_id", &text(row, "project_id")?)?,
        kind_id: uuid_col("item.kind_id", &text(row, "kind_id")?)?,
        key: text(row, "key")?,
        key_prefix: text(row, "key_prefix")?,
        key_number: get(row, "key_number")?,
        title: text(row, "title")?,
        status: get::<Status>(row, "status")?,
        priority: get(row, "priority")?,
        required_tags: strings_col("item.required_tags", &text(row, "required_tags")?)?,
        updated_at: ts_col("item.updated_at", get(row, "updated_at")?)?,
        touched_paths: strings_col("item.touched_paths", &text(row, "touched_paths")?)?,
        latest_run_status: get::<Option<RunStatus>>(row, "latest_run_status")?,
        latest_run_landing: get::<Option<RunLanding>>(row, "latest_run_landing")?,
    })
}

/// One `document` row **with its body**, every column of §5.5's `document`.
fn document_of(row: &SqliteRow) -> Result<Document> {
    Ok(Document {
        id: uuid_col("document.id", &text(row, "id")?)?,
        item_id: uuid_col("document.item_id", &text(row, "item_id")?)?,
        kind: text(row, "kind")?,
        version: get(row, "version")?,
        title: text(row, "title")?,
        body: text(row, "body")?,
        produced_by_step_id: opt_uuid_col::<StepId>(
            "document.produced_by_step_id",
            opt_text(row, "produced_by_step_id")?.as_deref(),
        )?,
        created_by: uuid_col::<UserId>("document.created_by", &text(row, "created_by")?)?,
        created_at: ts_col("document.created_at", get(row, "created_at")?)?,
    })
}

/// Every `item` column, aliased `i`, in [`item_of`]'s names (SQLite names a result column `i.id`
/// as `id`).
const ITEM_SELECT: &str = "i.id, i.project_id, i.kind_id, i.key_prefix, i.key_number, i.key, \
     i.title, i.body, i.status, i.priority, i.required_tags, i.touched_paths, i.step_graph_id, \
     i.version, i.created_by, i.created_at, i.updated_at, i.closed_at, i.resolution, i.target_id";

/// MOD-144: the latest graph run's status of the item aliased `i`, `cancelled` skipped, `NULL`
/// when none: `pg/read.rs`' `lr` LATERAL as a correlated subquery (SQLite has no LATERAL). The
/// mirror's `queued_at` is INTEGER and `id` lowercase UUID text, so the order is Postgres'
/// `(queued_at, id)`.
const LATEST_OF_I: &str = "(SELECT r.status FROM run r WHERE r.item_id = i.id AND r.kind = 'graph' \
     AND r.status <> 'cancelled' ORDER BY r.queued_at DESC, r.id DESC LIMIT 1)";

/// MOD-133 M2 E3: the **id** of the latest graph run of the item aliased `i`, in
/// [`LATEST_OF_I`]'s order (`cancelled` skipped), `NULL` when none.
const LATEST_ID_OF_I: &str = "(SELECT r.id FROM run r WHERE r.item_id = i.id AND r.kind = 'graph' \
     AND r.status <> 'cancelled' ORDER BY r.queued_at DESC, r.id DESC LIMIT 1)";

/// MOD-135 S1: a live graph run (`queued | running | awaiting_approval | stopped | waiting`) of
/// the item aliased `i`, as the body of an `EXISTS`.
const LIVE_GRAPH_RUN_OF_I: &str = "SELECT 1 FROM run lv WHERE lv.item_id = i.id \
     AND lv.kind = 'graph' \
     AND lv.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')";

/// MOD-135 S1: a record of the run aliased `lr` that is not settled (`landed | pr_merged |
/// pr_closed`), as the body of an `EXISTS`.
const UNSETTLED_OF_LR: &str = "SELECT 1 FROM integration g WHERE g.run_id = lr.id \
     AND g.state NOT IN ('landed', 'pr_merged', 'pr_closed')";

/// MOD-133 M2 E3: the [`RunLanding`] text of the item aliased `i`, over the `integration` records
/// of **that same run** ([`LATEST_ID_OF_I`]): `refused` when one is refused, else `pending` when
/// one is outside `landed | pr_merged`, else `NULL` (all landed, or no record). `pg/read.rs`' `ll`
/// LATERAL as a correlated `CASE`.
fn landing_case() -> String {
    format!(
        "CASE WHEN EXISTS (SELECT 1 FROM integration g WHERE g.run_id = {LATEST_ID_OF_I} \
         AND g.state = 'refused') THEN 'refused' \
         WHEN EXISTS (SELECT 1 FROM integration g WHERE g.run_id = {LATEST_ID_OF_I} \
         AND g.state NOT IN ('landed', 'pr_merged')) THEN 'pending' END"
    )
}

/// The **id** of the latest graph run of a `blocked_by` target aliased `t` ([`LATEST_OF_I`]'s
/// order, `cancelled` skipped), `NULL` when none.
const LATEST_ID_OF_T: &str = "(SELECT tr.id FROM run tr WHERE tr.item_id = t.id \
     AND tr.kind = 'graph' AND tr.status <> 'cancelled' \
     ORDER BY tr.queued_at DESC, tr.id DESC LIMIT 1)";

/// MOD-144's readiness of the item aliased `i`, as `1`/`0`: `open`, no non-cancelled graph run,
/// and every `blocked_by` target released. No `deleted_at`: a tombstone is already gone from the
/// mirror.
///
/// MOD-133 D7 (`pg/read.rs`' `items(ready)`): a target is released when it is `closed`, or its
/// latest graph run is `done` **and** no `integration` record of that run is outside `landed |
/// pr_merged`. No record, every `local` run, counts as landed, so that is MOD-144's rule.
fn ready_case() -> String {
    format!(
        "CASE WHEN i.status = 'open' AND {LATEST_OF_I} IS NULL AND NOT EXISTS (\
         SELECT 1 FROM item_link l JOIN item t ON t.id = l.to_item_id \
         WHERE l.from_item_id = i.id AND l.kind = 'blocked_by' \
         AND t.status <> 'closed' AND NOT EXISTS (\
         SELECT 1 FROM run lt WHERE lt.id = {LATEST_ID_OF_T} AND lt.status = 'done' \
         AND NOT EXISTS (SELECT 1 FROM integration g WHERE g.run_id = lt.id \
         AND g.state NOT IN ('landed', 'pr_merged')))) THEN 1 ELSE 0 END"
    )
}

/// MOD-144's [`ItemState`](htui_core::model::ItemState) text of the item aliased `i`: `items`'
/// `CASE` in `pg/read.rs`, over [`LATEST_OF_I`]. MOD-133 M2 E3: a `done` latest run reads
/// `land_refused` or `landing` by [`landing_case`] ahead of `done`. MOD-143 S2: a `waiting` latest
/// run reads `running`.
fn state_case() -> String {
    let landing = landing_case();
    format!(
        "CASE WHEN i.status = 'closed' THEN 'closed' WHEN i.status = 'blocked' THEN 'blocked' \
         ELSE COALESCE(CASE {LATEST_OF_I} WHEN 'awaiting_approval' THEN 'needs_you' \
         WHEN 'waiting' THEN 'running' \
         WHEN 'done' THEN (CASE ({landing}) WHEN 'refused' THEN 'land_refused' \
         WHEN 'pending' THEN 'landing' ELSE 'done' END) \
         ELSE {LATEST_OF_I} END, 'open') END"
    )
}

/// Every mirrored `run` column, in [`run_of`]'s names. `lease_owner` is absent from the mirror by
/// design (plan D7) and absent from `Run` for the same reason: another process's liveness token
/// is no use to a reader.
const RUN_SELECT: &str = "id, project_id, item_id, kind, mode, status, target_box_id, \
     executing_box_id, graph_snapshot, started_by, queued_at, started_at, finished_at, failure, \
     repo_scope, lease_box_id, lease_expires_at, updated_at, workspace_id, target_id, target_source, \
     parent_run_id, parent_step_id";

/// One `run` row, every column of [`RUN_SELECT`].
fn run_of(row: &SqliteRow) -> Result<Run> {
    Ok(Run {
        id: uuid_col::<RunId>("run.id", &text(row, "id")?)?,
        project_id: uuid_col("run.project_id", &text(row, "project_id")?)?,
        item_id: opt_uuid_col::<ItemId>("run.item_id", opt_text(row, "item_id")?.as_deref())?,
        workspace_id: opt_uuid_col::<WorkspaceId>(
            "run.workspace_id",
            opt_text(row, "workspace_id")?.as_deref(),
        )?,
        kind: get::<RunKind>(row, "kind")?,
        mode: get::<RunMode>(row, "mode")?,
        status: get::<RunStatus>(row, "status")?,
        target_box_id: uuid_col("run.target_box_id", &text(row, "target_box_id")?)?,
        executing_box_id: opt_uuid_col::<BoxId>(
            "run.executing_box_id",
            opt_text(row, "executing_box_id")?.as_deref(),
        )?,
        graph_snapshot: opt_json_col(
            "run.graph_snapshot",
            opt_text(row, "graph_snapshot")?.as_deref(),
        )?,
        started_by: uuid_col::<UserId>("run.started_by", &text(row, "started_by")?)?,
        queued_at: ts_col("run.queued_at", get(row, "queued_at")?)?,
        started_at: opt_ts_col("run.started_at", get(row, "started_at")?)?,
        finished_at: opt_ts_col("run.finished_at", get(row, "finished_at")?)?,
        failure: opt_text(row, "failure")?,
        repo_scope: repos_col("run.repo_scope", &text(row, "repo_scope")?)?,
        lease_box_id: opt_uuid_col::<BoxId>(
            "run.lease_box_id",
            opt_text(row, "lease_box_id")?.as_deref(),
        )?,
        lease_expires_at: opt_ts_col("run.lease_expires_at", get(row, "lease_expires_at")?)?,
        updated_at: ts_col("run.updated_at", get(row, "updated_at")?)?,
        // MOD-130 M2 P12: the mirror carries both since cache `0014`.
        target_id: opt_uuid_col::<TargetId>(
            "run.target_id",
            opt_text(row, "target_id")?.as_deref(),
        )?,
        target_source: get::<Option<TargetSource>>(row, "target_source")?,
        // MOD-143 S4: the mirror carries both since cache `0015`.
        parent_run_id: opt_uuid_col::<RunId>(
            "run.parent_run_id",
            opt_text(row, "parent_run_id")?.as_deref(),
        )?,
        parent_step_id: opt_uuid_col::<StepId>(
            "run.parent_step_id",
            opt_text(row, "parent_step_id")?.as_deref(),
        )?,
    })
}

/// Every `run_step` column, in [`run_step_of`]'s names.
const RUN_STEP_SELECT: &str = "id, run_id, position, attempt, fanout_index, phase_name, agent_id, \
     model, status, gate_outcome, gate_note, selected, exit_code, prompt_digest, trim_record, \
     usage, isolation_path, started_at, finished_at, verify_outcome, verify_exit_code, \
     promoted_at, branch, role, parent_step_id, node_key, updated_at";

/// One `run_step` row, every column of [`RUN_STEP_SELECT`].
fn run_step_of(row: &SqliteRow) -> Result<RunStep> {
    Ok(RunStep {
        id: uuid_col::<StepId>("run_step.id", &text(row, "id")?)?,
        run_id: uuid_col("run_step.run_id", &text(row, "run_id")?)?,
        position: get(row, "position")?,
        attempt: get(row, "attempt")?,
        fanout_index: get(row, "fanout_index")?,
        phase_name: text(row, "phase_name")?,
        agent_id: opt_uuid_col::<AgentId>(
            "run_step.agent_id",
            opt_text(row, "agent_id")?.as_deref(),
        )?,
        model: opt_text(row, "model")?,
        status: get::<StepStatus>(row, "status")?,
        gate_outcome: get::<Option<GateOutcome>>(row, "gate_outcome")?,
        gate_note: opt_text(row, "gate_note")?,
        selected: get::<Option<i64>>(row, "selected")?.map(bool_col),
        exit_code: get(row, "exit_code")?,
        prompt_digest: opt_text(row, "prompt_digest")?,
        trim_record: opt_json_col(
            "run_step.trim_record",
            opt_text(row, "trim_record")?.as_deref(),
        )?,
        usage: opt_json_col("run_step.usage", opt_text(row, "usage")?.as_deref())?,
        isolation_path: opt_text(row, "isolation_path")?,
        started_at: opt_ts_col("run_step.started_at", get(row, "started_at")?)?,
        finished_at: opt_ts_col("run_step.finished_at", get(row, "finished_at")?)?,
        verify_outcome: get::<Option<VerifyOutcome>>(row, "verify_outcome")?,
        verify_exit_code: get(row, "verify_exit_code")?,
        promoted_at: opt_ts_col("run_step.promoted_at", get(row, "promoted_at")?)?,
        branch: opt_json_col("run_step.branch", opt_text(row, "branch")?.as_deref())?,
        role: get::<StepRole>(row, "role")?,
        parent_step_id: opt_uuid_col::<StepId>(
            "run_step.parent_step_id",
            opt_text(row, "parent_step_id")?.as_deref(),
        )?,
        node_key: opt_text(row, "node_key")?,
        updated_at: ts_col("run_step.updated_at", get(row, "updated_at")?)?,
    })
}

/// Every `run_plan` column, in [`run_plan_of`]'s names.
const RUN_PLAN_SELECT: &str = "id, run_id, revision, planner_step_id, scope, status, \
     base_position, base_refs, body, digest, created_at, updated_at";

/// One `run_plan` row (MOD-139 plan D2), every column of [`RUN_PLAN_SELECT`].
fn run_plan_of(row: &SqliteRow) -> Result<RunPlan> {
    Ok(RunPlan {
        id: uuid_col::<RunPlanId>("run_plan.id", &text(row, "id")?)?,
        run_id: uuid_col("run_plan.run_id", &text(row, "run_id")?)?,
        revision: get(row, "revision")?,
        planner_step_id: uuid_col("run_plan.planner_step_id", &text(row, "planner_step_id")?)?,
        scope: get::<PlanScope>(row, "scope")?,
        status: get::<PlanStatus>(row, "status")?,
        base_position: get(row, "base_position")?,
        base_refs: opt_json_col("run_plan.base_refs", opt_text(row, "base_refs")?.as_deref())?,
        body: json_col("run_plan.body", &text(row, "body")?)?,
        digest: text(row, "digest")?,
        created_at: ts_col("run_plan.created_at", get(row, "created_at")?)?,
        updated_at: ts_col("run_plan.updated_at", get(row, "updated_at")?)?,
    })
}

/// Every `requirement` column, aliased `r`, in [`requirement_of`]'s names: shared by the three
/// reads that build a [`Requirement`] so a column added to one cannot be missed by another.
const REQUIREMENT_SELECT: &str = "r.id, r.project_id, r.area_id, r.area_code, r.number, r.key, \
     r.refines_id, r.child_number, r.body, r.rationale, r.priority, r.state, r.version, \
     r.created_by, r.created_at, r.updated_at";

/// One `requirement` row (MOD-38), every column of `cache_migrations/0012_requirement_keys.sql`'s
/// shape (MOD-149: `number` nullable, `refines_id` and `child_number`).
fn requirement_of(row: &SqliteRow) -> Result<Requirement> {
    Ok(Requirement {
        id: uuid_col("requirement.id", &text(row, "id")?)?,
        project_id: uuid_col("requirement.project_id", &text(row, "project_id")?)?,
        area_id: uuid_col("requirement.area_id", &text(row, "area_id")?)?,
        area_code: text(row, "area_code")?,
        number: get(row, "number")?,
        key: text(row, "key")?,
        refines_id: opt_uuid_col::<RequirementId>(
            "requirement.refines_id",
            opt_text(row, "refines_id")?.as_deref(),
        )?,
        child_number: get(row, "child_number")?,
        body: text(row, "body")?,
        rationale: text(row, "rationale")?,
        priority: get::<Priority>(row, "priority")?,
        state: get::<RequirementState>(row, "state")?,
        version: get(row, "version")?,
        created_by: uuid_col::<UserId>("requirement.created_by", &text(row, "created_by")?)?,
        created_at: ts_col("requirement.created_at", get(row, "created_at")?)?,
        updated_at: ts_col("requirement.updated_at", get(row, "updated_at")?)?,
    })
}

/// A `TEXT NOT NULL` column.
fn text(row: &SqliteRow, column: &str) -> Result<String> {
    get(row, column)
}

/// A `TEXT` column that may be null.
fn opt_text(row: &SqliteRow, column: &str) -> Result<Option<String>> {
    get(row, column)
}

/// One column, with the driver error mapped.
fn get<'r, T: sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>>(
    row: &'r SqliteRow,
    column: &str,
) -> Result<T> {
    row.try_get(column).map_err(map_sqlx)
}

// ------------------------------------------------------------------------------------------------
// The seven `ReadStore` methods
// ------------------------------------------------------------------------------------------------

/// One mirrored `session_event` row, as `step_events` and `step_tail` select it.
fn session_event_of(row: &SqliteRow) -> Result<SessionEvent> {
    Ok(SessionEvent {
        run_step_id: uuid_col("session_event.run_step_id", &text(row, "run_step_id")?)?,
        seq: get(row, "seq")?,
        turn: get(row, "turn")?,
        kind: get::<EventKind>(row, "kind")?,
        role: get::<EventRole>(row, "role")?,
        tool_call_id: opt_text(row, "tool_call_id")?,
        payload: json_col("session_event.payload", &text(row, "payload")?)?,
        raw: opt_json_col("session_event.raw", opt_text(row, "raw")?.as_deref())?,
        at: ts_col("session_event.at", get(row, "at")?)?,
    })
}

impl ReadStore for CacheStore {
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>> {
        if scope.project_ids.is_empty() {
            // An empty workspace reads as an empty backlog, not as "every project" (`Scope`).
            return Ok(Vec::new());
        }

        let mut sql = format!(
            "SELECT i.id, i.project_id, i.kind_id, i.key, i.key_prefix, i.key_number, i.title, \
             i.status, i.priority, i.required_tags, i.updated_at, i.touched_paths, \
             {LATEST_OF_I} AS latest_run_status, ({landing}) AS latest_run_landing \
             FROM item i WHERE i.project_id IN (",
            landing = landing_case(),
        );
        sql.push_str(&placeholders(scope.project_ids.len()));
        sql.push(')');

        // `ItemFilter::project_ids` narrows the scope, it never widens it (blueprint H.16).
        if let Some(ids) = &filter.project_ids {
            sql.push_str(" AND i.project_id IN (");
            sql.push_str(&placeholders(ids.len()));
            sql.push(')');
        }
        if let Some(statuses) = &filter.statuses {
            sql.push_str(" AND i.status IN (");
            sql.push_str(&placeholders(statuses.len()));
            sql.push(')');
        }
        if let Some(states) = &filter.states {
            sql.push_str(" AND (");
            sql.push_str(&state_case());
            sql.push_str(") IN (");
            sql.push_str(&placeholders(states.len()));
            sql.push(')');
        }
        if let Some(tags) = &filter.tags {
            for _ in tags {
                sql.push_str(
                    " AND EXISTS (SELECT 1 FROM json_each(i.required_tags) t WHERE t.value = ?)",
                );
            }
        }
        if filter.text.is_some() {
            // SQLite has no ILIKE; `instr(lower(..), lower(..))` is the case-insensitive substring
            // match `MemStore` does with `to_lowercase().contains()`, without `%`/`_` escaping.
            sql.push_str(
                " AND (instr(lower(i.key), lower(?)) > 0 OR instr(lower(i.title), lower(?)) > 0)",
            );
        }
        if filter.ready.is_some() {
            // ANA-9 §7.4's store-side half as MOD-144 has it ([`ready_case`]).
            sql.push_str(" AND ? = (");
            sql.push_str(&ready_case());
            sql.push(')');
        }

        // `array_position($1, i.project_id)`, spelled out: the scope order is the Backlog order.
        sql.push_str(" ORDER BY CASE i.project_id");
        for _ in &scope.project_ids {
            sql.push_str(" WHEN ? THEN ?");
        }
        sql.push_str(" ELSE ? END, i.key_prefix, i.key_number");

        let mut query = sqlx::query(AssertSqlSafe(sql));
        for id in &scope.project_ids {
            query = query.bind(id.to_string());
        }
        if let Some(ids) = &filter.project_ids {
            for id in ids {
                query = query.bind(id.to_string());
            }
        }
        if let Some(statuses) = &filter.statuses {
            for status in statuses {
                query = query.bind(status.as_str());
            }
        }
        if let Some(states) = &filter.states {
            for state in states {
                query = query.bind(state.as_str());
            }
        }
        if let Some(tags) = &filter.tags {
            for tag in tags {
                query = query.bind(tag.clone());
            }
        }
        if let Some(needle) = &filter.text {
            query = query.bind(needle.clone()).bind(needle.clone());
        }
        if let Some(ready) = filter.ready {
            query = query.bind(i64::from(ready));
        }
        for (position, id) in scope.project_ids.iter().enumerate() {
            query = query.bind(id.to_string()).bind(position as i64);
        }
        query = query.bind(scope.project_ids.len() as i64);

        let rows = query.fetch_all(&self.pool).await.map_err(map_sqlx)?;
        rows.iter().map(item_summary_of).collect()
    }

    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        let row = sqlx::query(
            "SELECT id, project_id, kind_id, key_prefix, key_number, key, title, body, status, \
             priority, required_tags, touched_paths, step_graph_id, version, created_by, \
             created_at, updated_at, closed_at, resolution, target_id FROM item WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        row.as_ref().map(item_of).transpose()
    }

    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        // `UNION` (not `UNION ALL`) plus the `depth < ?` guard is what terminates the walk on a
        // cycle; `MIN(depth)` per node is the breadth-first depth `MemStore` produces.
        let nodes = sqlx::query(AssertSqlSafe(format!(
            "WITH RECURSIVE walk(item_id, depth) AS ( \
                 SELECT ?, 0 \
               UNION \
                 SELECT CASE WHEN l.from_item_id = w.item_id THEN l.to_item_id \
                             ELSE l.from_item_id END, w.depth + 1 \
                   FROM walk w \
                   JOIN item_link l ON (l.from_item_id = w.item_id OR l.to_item_id = w.item_id) \
                  WHERE w.depth < ? \
             ), \
             node AS (SELECT item_id, MIN(depth) AS depth FROM walk GROUP BY item_id) \
             SELECT n.item_id, i.project_id, p.slug AS project_slug, i.key, i.title, i.status, \
                    n.depth, {LATEST_OF_I} AS latest_run_status, \
                    ({landing}) AS latest_run_landing \
               FROM node n \
               JOIN item i    ON i.id = n.item_id \
               JOIN project p ON p.id = i.project_id \
              ORDER BY n.depth, i.key",
            landing = landing_case(),
        )))
        .bind(id.to_string())
        .bind(i64::from(hops))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if nodes.is_empty() {
            // Either the root does not exist, or its project is not mirrored; both are `NotFound`
            // for a read that must return the root at depth 0.
            return Err(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        }

        let mut reached = Vec::with_capacity(nodes.len());
        let mut out = Vec::with_capacity(nodes.len());
        for row in &nodes {
            let item_id = text(row, "item_id")?;
            reached.push(item_id.clone());
            out.push(LinkNode {
                item_id: uuid_col("item_link.item_id", &item_id)?,
                project_id: uuid_col("item.project_id", &text(row, "project_id")?)?,
                project_slug: text(row, "project_slug")?,
                key: text(row, "key")?,
                title: text(row, "title")?,
                status: get::<Status>(row, "status")?,
                depth: u8::try_from(get::<i64>(row, "depth")?).unwrap_or(u8::MAX),
                latest_run_status: get::<Option<RunStatus>>(row, "latest_run_status")?,
                latest_run_landing: get::<Option<RunLanding>>(row, "latest_run_landing")?,
            });
        }

        let sql = format!(
            "SELECT from_item_id, to_item_id, kind FROM item_link \
              WHERE from_item_id IN ({placeholders}) AND to_item_id IN ({placeholders}) \
              ORDER BY from_item_id, to_item_id, kind",
            placeholders = placeholders(reached.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for item_id in reached.iter().chain(reached.iter()) {
            query = query.bind(item_id.clone());
        }
        let edge_rows = query.fetch_all(&self.pool).await.map_err(map_sqlx)?;

        let mut edges = Vec::with_capacity(edge_rows.len());
        for row in &edge_rows {
            edges.push(LinkEdge {
                from_item_id: uuid_col("item_link.from_item_id", &text(row, "from_item_id")?)?,
                to_item_id: uuid_col("item_link.to_item_id", &text(row, "to_item_id")?)?,
                kind: get::<LinkKind>(row, "kind")?,
            });
        }

        // MOD-150 M3 D7: the reached items' document links, leaves of the walk. The mirror holds
        // live rows only (a tombstone is a delete), so no `deleted_at` filter; `IS` is SQLite's
        // `IS NOT DISTINCT FROM` for an owner document's NULL `item_id`. Ordered by
        // `sort_documents`, not by SQL, as on Postgres.
        let sql = format!(
            "SELECT l.from_item_id, l.kind, d.id AS document_id, d.project_id, \
                    p.slug AS project_slug, d.item_id AS owner_item, i.key AS owner_key, \
                    d.kind AS doc_kind, d.version, \
                    (SELECT MAX(x.version) FROM document x \
                      WHERE x.project_id = d.project_id AND x.item_id IS d.item_id \
                        AND x.kind = d.kind) AS latest_version, \
                    d.title \
               FROM item_artifact_link l \
               JOIN document d  ON d.id = l.to_document_id \
               JOIN project p   ON p.id = d.project_id \
               LEFT JOIN item i ON i.id = d.item_id \
              WHERE l.from_item_id IN ({placeholders})",
            placeholders = placeholders(reached.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for item_id in &reached {
            query = query.bind(item_id.clone());
        }
        let document_rows = query.fetch_all(&self.pool).await.map_err(map_sqlx)?;
        let mut documents = Vec::with_capacity(document_rows.len());
        for row in &document_rows {
            documents.push(LinkedDocument {
                from_item_id: uuid_col(
                    "item_artifact_link.from_item_id",
                    &text(row, "from_item_id")?,
                )?,
                kind: get::<ArtifactLinkKind>(row, "kind")?,
                document_id: uuid_col("document.id", &text(row, "document_id")?)?,
                project_id: uuid_col("document.project_id", &text(row, "project_id")?)?,
                project_slug: text(row, "project_slug")?,
                owner_item: opt_uuid_col(
                    "document.item_id",
                    opt_text(row, "owner_item")?.as_deref(),
                )?,
                owner_key: opt_text(row, "owner_key")?,
                doc_kind: text(row, "doc_kind")?,
                version: get(row, "version")?,
                latest_version: get(row, "latest_version")?,
                title: text(row, "title")?,
            });
        }

        let mut graph = LinkGraph {
            root: id,
            nodes: out,
            edges,
            documents,
        };
        graph.sort_documents();
        Ok(graph)
    }

    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        let rows = sqlx::query(
            "SELECT id, item_id, kind, version, title, produced_by_step_id, created_by, \
             created_at FROM document WHERE item_id = ? ORDER BY kind, version",
        )
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|row| {
                Ok(DocumentHead {
                    id: uuid_col::<DocumentId>("document.id", &text(row, "id")?)?,
                    item_id: uuid_col("document.item_id", &text(row, "item_id")?)?,
                    kind: text(row, "kind")?,
                    version: get(row, "version")?,
                    title: text(row, "title")?,
                    produced_by_step_id: opt_uuid_col::<StepId>(
                        "document.produced_by_step_id",
                        opt_text(row, "produced_by_step_id")?.as_deref(),
                    )?,
                    created_by: uuid_col::<UserId>(
                        "document.created_by",
                        &text(row, "created_by")?,
                    )?,
                    created_at: ts_col("document.created_at", get(row, "created_at")?)?,
                })
            })
            .collect()
    }

    async fn notes(&self, id: ItemId) -> Result<Vec<Note>> {
        let rows = sqlx::query(
            "SELECT id, item_id, body, created_by, box_id, via_step_id, created_at \
               FROM item_note WHERE item_id = ? ORDER BY created_at, id",
        )
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|row| {
                Ok(Note {
                    id: uuid_col::<NoteId>("item_note.id", &text(row, "id")?)?,
                    item_id: uuid_col("item_note.item_id", &text(row, "item_id")?)?,
                    body: text(row, "body")?,
                    created_by: uuid_col::<UserId>(
                        "item_note.created_by",
                        &text(row, "created_by")?,
                    )?,
                    box_id: opt_uuid_col::<BoxId>(
                        "item_note.box_id",
                        opt_text(row, "box_id")?.as_deref(),
                    )?,
                    via_step_id: opt_uuid_col::<StepId>(
                        "item_note.via_step_id",
                        opt_text(row, "via_step_id")?.as_deref(),
                    )?,
                    created_at: ts_col("item_note.created_at", get(row, "created_at")?)?,
                })
            })
            .collect()
    }

    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        let run_rows = sqlx::query(
            "SELECT r.id, r.item_id, r.project_id, r.kind, r.mode, r.status, r.target_box_id, \
                    r.target_id, r.target_source, t.name AS target_name, \
                    r.executing_box_id, COALESCE(b.hostname, '') AS box_hostname, \
                    r.queued_at, r.started_at, r.finished_at, r.failure, \
                    r.parent_run_id, r.parent_step_id \
               FROM run r \
               LEFT JOIN box b ON b.id = COALESCE(r.executing_box_id, r.target_box_id) \
               LEFT JOIN target t ON t.id = r.target_id \
              WHERE r.item_id = ? \
              ORDER BY r.queued_at DESC",
        )
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if run_rows.is_empty() {
            return Ok(Vec::new());
        }

        // Two statements, not a `LEFT JOIN` with a row per step: a run with no steps must still
        // appear, and the `RunSummary` shape is a nested one.
        let ids: Vec<String> = run_rows
            .iter()
            .map(|row| text(row, "id"))
            .collect::<Result<_>>()?;
        let sql = format!(
            // The last two columns are plan D106's figures, the same derivation the Postgres
            // statement makes and `htui_core::model::prompt_summary` makes in Rust. `max` over
            // `json_each` is SQLite's `bool_or`: there is no such aggregate, and the values are
            // the integers 0 and 1.
            //
            // The `json_type` guards are what make it total (T68, F-52), because `trim_record` is
            // untyped: a `"34000"` or a `35988.5` decodes as neither `i64` nor `NULL`, a
            // `sections` that is not an array makes `json_each` walk an object's members, and a
            // non-object member of one makes it raise `malformed JSON` — which would fail the
            // whole Runs read over a single bad row. `prompt_summary` answers `(None, false)` to
            // every one of them, and `'true'` rather than a truthy `json_extract` is its
            // `Value::as_bool`: the integer `1` is not the JSON `true`.
            "SELECT s.run_id, s.id, s.position, s.attempt, s.fanout_index, s.phase_name, \
                    s.agent_id, s.model, s.status, s.gate_outcome, s.started_at, s.finished_at, \
                    CASE WHEN json_type(s.trim_record, '$.estimated_after') = 'integer' \
                         THEN json_extract(s.trim_record, '$.estimated_after') END AS prompt_tokens, \
                    CASE WHEN json_type(s.trim_record, '$.sections') = 'array' \
                         THEN COALESCE((SELECT max(CASE WHEN e.type = 'object' \
                                                     AND json_type(e.value, '$.trimmed') = 'true' \
                                                    THEN 1 ELSE 0 END) \
                                          FROM json_each(s.trim_record, '$.sections') e), 0) \
                         ELSE 0 END AS trimmed, \
                    s.usage, s.selected, s.exit_code, s.verify_outcome, s.promoted_at, \
                    a.name AS agent_name, s.gate_note, s.opening \
               FROM run_step s \
               LEFT JOIN agent a ON a.id = s.agent_id \
              WHERE s.run_id IN ({}) \
              ORDER BY s.run_id, s.position, s.attempt, s.fanout_index",
            placeholders(ids.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for run_id in &ids {
            query = query.bind(run_id.clone());
        }
        let step_rows = query.fetch_all(&self.pool).await.map_err(map_sqlx)?;

        let mut steps: Vec<(String, RunStepSummary)> = Vec::with_capacity(step_rows.len());
        for row in &step_rows {
            steps.push((
                text(row, "run_id")?,
                RunStepSummary {
                    id: uuid_col("run_step.id", &text(row, "id")?)?,
                    position: get(row, "position")?,
                    attempt: get(row, "attempt")?,
                    fanout_index: get(row, "fanout_index")?,
                    phase_name: text(row, "phase_name")?,
                    agent_id: opt_uuid_col(
                        "run_step.agent_id",
                        opt_text(row, "agent_id")?.as_deref(),
                    )?,
                    model: opt_text(row, "model")?,
                    status: get::<StepStatus>(row, "status")?,
                    gate_outcome: get::<Option<GateOutcome>>(row, "gate_outcome")?,
                    started_at: opt_ts_col("run_step.started_at", get(row, "started_at")?)?,
                    finished_at: opt_ts_col("run_step.finished_at", get(row, "finished_at")?)?,
                    // A figure outside `i32` is no figure rather than a truncated one, which is
                    // what `prompt_summary` does with the same value in Rust.
                    prompt_tokens: get::<Option<i64>>(row, "prompt_tokens")?
                        .and_then(|tokens| i32::try_from(tokens).ok()),
                    trimmed: bool_col(get::<i64>(row, "trimmed")?),
                    // MOD-4 milestone 1: the six ANA-2 fields. `agent_name` is the `LEFT JOIN`
                    // above, which is what `MemStore::run_steps` reads out of its agent map.
                    usage: opt_json_col("run_step.usage", opt_text(row, "usage")?.as_deref())?,
                    selected: get::<Option<i64>>(row, "selected")?.map(bool_col),
                    exit_code: get(row, "exit_code")?,
                    verify_outcome: get::<Option<VerifyOutcome>>(row, "verify_outcome")?,
                    promoted_at: opt_ts_col("run_step.promoted_at", get(row, "promoted_at")?)?,
                    agent_name: opt_text(row, "agent_name")?,
                    gate_note: opt_text(row, "gate_note")?,
                    opening: get::<Option<StepOpening>>(row, "opening")?,
                },
            ));
        }

        run_rows
            .iter()
            .zip(ids.iter())
            .map(|(row, run_id)| {
                Ok(RunSummary {
                    id: uuid_col::<RunId>("run.id", run_id)?,
                    item_id: opt_uuid_col("run.item_id", opt_text(row, "item_id")?.as_deref())?,
                    project_id: uuid_col("run.project_id", &text(row, "project_id")?)?,
                    kind: get::<RunKind>(row, "kind")?,
                    mode: get::<RunMode>(row, "mode")?,
                    status: get::<RunStatus>(row, "status")?,
                    target_box_id: uuid_col("run.target_box_id", &text(row, "target_box_id")?)?,
                    target_id: opt_uuid_col::<TargetId>(
                        "run.target_id",
                        opt_text(row, "target_id")?.as_deref(),
                    )?,
                    target_name: opt_text(row, "target_name")?,
                    target_source: get::<Option<TargetSource>>(row, "target_source")?,
                    executing_box_id: opt_uuid_col(
                        "run.executing_box_id",
                        opt_text(row, "executing_box_id")?.as_deref(),
                    )?,
                    box_hostname: text(row, "box_hostname")?,
                    queued_at: ts_col("run.queued_at", get(row, "queued_at")?)?,
                    started_at: opt_ts_col("run.started_at", get(row, "started_at")?)?,
                    finished_at: opt_ts_col("run.finished_at", get(row, "finished_at")?)?,
                    failure: opt_text(row, "failure")?,
                    steps: steps
                        .iter()
                        .filter(|(owner, _)| owner == run_id)
                        .map(|(_, step)| step.clone())
                        .collect(),
                    parent_run_id: opt_uuid_col::<RunId>(
                        "run.parent_run_id",
                        opt_text(row, "parent_run_id")?.as_deref(),
                    )?,
                    parent_step_id: opt_uuid_col::<StepId>(
                        "run.parent_step_id",
                        opt_text(row, "parent_step_id")?.as_deref(),
                    )?,
                })
            })
            .collect()
    }

    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        let rows = sqlx::query(
            "SELECT run_step_id, seq, turn, kind, role, tool_call_id, payload, raw, at \
               FROM session_event WHERE run_step_id = ? ORDER BY seq",
        )
        .bind(step.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        // No rows is "not cached", which is the §6.1 contract (`None` = not cached): a step
        // outside the last N of §4.4 is never an error and never an empty `Vec`.
        if rows.is_empty() {
            return Ok(None);
        }

        rows.iter()
            .map(session_event_of)
            .collect::<Result<Vec<_>>>()
            .map(Some)
    }

    /// MOD-43 M2 P3: `run_step` first, then its `session_event` rows from `from` on. Two reads
    /// rather than one statement because the mirror's file has a single writer and is static
    /// offline, so nothing commits between them that a snapshot would have to hide.
    async fn step_tail(&self, step: StepId, from: i32) -> Result<Option<StepTail>> {
        let Some(head) = sqlx::query("SELECT run_id, status FROM run_step WHERE id = ?")
            .bind(step.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
        else {
            return Ok(None);
        };
        let run: RunId = uuid_col("run_step.run_id", &text(&head, "run_id")?)?;
        let status = get::<StepStatus>(&head, "status")?;

        let rows = sqlx::query(
            "SELECT run_step_id, seq, turn, kind, role, tool_call_id, payload, raw, at \
               FROM session_event WHERE run_step_id = ? AND seq >= ? ORDER BY seq",
        )
        .bind(step.to_string())
        .bind(from.max(0))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let events = rows.iter().map(session_event_of).collect::<Result<_>>()?;

        Ok(Some(StepTail {
            run,
            status,
            events,
        }))
    }

    // -------------------------------------------------------------------------------------------
    // MOD-2 milestone 9's four reads. Every table they touch **is** mirrored — `document` body and
    // all (`0001_mirror.sql:97-101`), `project.settings` (`:57-61`), `item_link`,
    // `workspace_project` — which is why they are trait methods rather than inherent ones
    // (plan D96), and it is what lets `store::conformance::READ_CASES` run over the mirror.
    // -------------------------------------------------------------------------------------------

    async fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        let row = sqlx::query(
            "SELECT id, item_id, kind, version, title, body, produced_by_step_id, created_by, \
             created_at FROM document WHERE id = ? AND item_id IS NOT NULL",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        row.as_ref().map(document_of).transpose()
    }

    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>> {
        // `DISTINCT ON` is Postgres-only; the mirror picks the latest version per kind with the
        // window function SQLite has had since 3.25, and `json_each` over a bound JSON array
        // stands in for `kind = ANY($2)` (SQLite has no array type - the file's rule 1).
        let rows = sqlx::query(
            "SELECT id, item_id, kind, version, title, body, produced_by_step_id, created_by, \
                    created_at \
               FROM (SELECT d.*, ROW_NUMBER() OVER (PARTITION BY d.kind ORDER BY d.version DESC) \
                                      AS rank_in_kind \
                       FROM document d \
                      WHERE d.item_id = ? \
                        AND (json_array_length(?) = 0 \
                             OR d.kind IN (SELECT k.value FROM json_each(?) k))) \
              WHERE rank_in_kind = 1",
        )
        .bind(item.to_string())
        .bind(serde_json::to_string(kinds).unwrap_or_else(|_| "[]".to_owned()))
        .bind(serde_json::to_string(kinds).unwrap_or_else(|_| "[]".to_owned()))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let latest: Vec<Document> = rows.iter().map(document_of).collect::<Result<_>>()?;
        Ok(order_documents(latest, kinds))
    }

    /// `docs/ANA-9.md` §7.3 as amended by `docs/ANA-5.md` §4.3, on the mirror.
    ///
    /// The Postgres text of `pg/read.rs` with this file's three substitutions plus one more:
    /// SQLite has no `LATERAL`, so the latest-summary lookup is a correlated subquery in the
    /// `SELECT` list. The workspace is bound **three times** (MOD-147 D9's scope-row arm is the
    /// second) and the root **twice**, positionally, rather than reused through a `?NNN`
    /// placeholder, because every statement in this file binds plain `?` in order — the root's
    /// second binding is the `WHERE best.item_id <> ?` that keeps a cycle from rendering the root
    /// as its own entry (T68, F-52 review, H3), and it comes last because that clause is the last
    /// placeholder in the text.
    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        let hops = hops.min(MAX_UPSTREAM_HOPS);
        if hops == 0 {
            return Ok(Vec::new());
        }
        let workspace = scope.workspace.map(|id| id.to_string());

        let rows = sqlx::query(AssertSqlSafe(format!(
            "WITH RECURSIVE up(item_id, depth) AS ( \
                     SELECT to_item_id, 1 FROM item_link \
                      WHERE from_item_id = ? AND kind IN ('blocked_by','origin','parent') \
                 UNION \
                     SELECT l.to_item_id, up.depth + 1 \
                       FROM item_link l JOIN up ON l.from_item_id = up.item_id \
                      WHERE up.depth < ? AND l.kind IN ('blocked_by','origin','parent') \
             ), \
             best AS (SELECT item_id, MIN(depth) AS depth FROM up GROUP BY item_id), \
             scope AS ( \
                     SELECT project_id FROM workspace_project WHERE workspace_id = ? \
                 UNION \
                     SELECT id FROM project WHERE owner_workspace_id = ? \
                 UNION \
                     SELECT ? WHERE ? IS NULL \
             ) \
             SELECT i.id AS item_id, p.slug || ':' || i.key AS qualified_key, i.title, i.status, \
                    best.depth, \
                    (s.project_id IS NOT NULL) AS in_scope, \
                    CASE WHEN s.project_id IS NOT NULL THEN \
                         (SELECT body FROM document d WHERE d.item_id = i.id AND d.kind = 'summary' \
                           ORDER BY d.version DESC LIMIT 1) END AS summary, \
                    {LATEST_OF_I} AS latest_run_status, \
                    ({landing}) AS latest_run_landing \
               FROM best \
               JOIN item i    ON i.id = best.item_id \
               JOIN project p ON p.id = i.project_id \
               LEFT JOIN scope s ON s.project_id = i.project_id \
              WHERE best.item_id <> ? \
              ORDER BY best.depth, qualified_key, i.id",
            landing = landing_case(),
        )))
        .bind(id.to_string())
        .bind(i64::from(hops))
        .bind(workspace.clone())
        .bind(workspace.clone())
        .bind(scope.project.to_string())
        .bind(workspace)
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut entries = Vec::with_capacity(rows.len());
        for row in &rows {
            entries.push(UpstreamEntry {
                item_id: uuid_col("item.id", &text(row, "item_id")?)?,
                qualified_key: text(row, "qualified_key")?,
                title: text(row, "title")?,
                status: get::<Status>(row, "status")?,
                depth: u8::try_from(get::<i64>(row, "depth")?).unwrap_or(u8::MAX),
                in_scope: bool_col(get::<i64>(row, "in_scope")?),
                summary: opt_text(row, "summary")?,
                latest_run_status: get::<Option<RunStatus>>(row, "latest_run_status")?,
                latest_run_landing: get::<Option<RunLanding>>(row, "latest_run_landing")?,
            });
        }
        // The mirror's `ORDER BY` is byte order and Postgres's is collation order, so neither is
        // the contract: this is.
        UpstreamEntry::sort_canonical(&mut entries);
        Ok(entries)
    }

    async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        let row = sqlx::query(
            "SELECT id, slug, name, description, type, owner_workspace_id, secret_provider, \
             secret_scope, settings, target_id, created_by, created_at, updated_at FROM project \
             WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(Project {
            id: uuid_col::<ProjectId>("project.id", &text(&row, "id")?)?,
            slug: text(&row, "slug")?,
            name: text(&row, "name")?,
            description: text(&row, "description")?,
            project_type: text(&row, "type")?,
            owner_workspace_id: opt_uuid_col::<WorkspaceId>(
                "project.owner_workspace_id",
                opt_text(&row, "owner_workspace_id")?.as_deref(),
            )?,
            secret_provider: opt_text(&row, "secret_provider")?,
            secret_scope: opt_text(&row, "secret_scope")?,
            settings: json_col("project.settings", &text(&row, "settings")?)?,
            target_id: opt_uuid_col::<TargetId>(
                "project.target_id",
                opt_text(&row, "target_id")?.as_deref(),
            )?,
            created_by: uuid_col::<UserId>("project.created_by", &text(&row, "created_by")?)?,
            created_at: ts_col("project.created_at", get(&row, "created_at")?)?,
            updated_at: ts_col("project.updated_at", get(&row, "updated_at")?)?,
        }))
    }

    // ---- ANA-2 §8's five run reads (MOD-4 milestone 1, plan D1) --------------------------------
    //
    // Every one of them reads a table the mirror carries, which is what makes it a trait method
    // rather than an inherent one: `run`, `run_step` and `run_step_commit` since `0001_mirror.sql`,
    // `run_step_tree` since this milestone's companion migration.

    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {RUN_SELECT} FROM run WHERE id = ?"
        )))
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        row.as_ref().map(run_of).transpose()
    }

    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {RUN_STEP_SELECT} FROM run_step WHERE run_id = ? \
              ORDER BY position, attempt, fanout_index"
        )))
        .bind(run.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter().map(run_step_of).collect()
    }

    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        let rows = sqlx::query(
            "SELECT run_step_id, repo_id, mode, path, base_ref, dirty \
               FROM run_step_tree WHERE run_step_id = ? ORDER BY repo_id",
        )
        .bind(step.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(RunStepTree {
                    run_step_id: uuid_col::<StepId>(
                        "run_step_tree.run_step_id",
                        &text(row, "run_step_id")?,
                    )?,
                    repo_id: uuid_col("run_step_tree.repo_id", &text(row, "repo_id")?)?,
                    mode: get::<Isolation>(row, "mode")?,
                    path: text(row, "path")?,
                    base_ref: text(row, "base_ref")?,
                    dirty: bool_col(get::<i64>(row, "dirty")?),
                    files_changed: None,
                })
            })
            .collect()
    }

    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        let rows = sqlx::query(
            "SELECT run_step_id, repo_id, before_hash, after_hash \
               FROM run_step_commit WHERE run_step_id = ? ORDER BY repo_id",
        )
        .bind(step.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(RunStepCommit {
                    run_step_id: uuid_col::<StepId>(
                        "run_step_commit.run_step_id",
                        &text(row, "run_step_id")?,
                    )?,
                    repo_id: uuid_col("run_step_commit.repo_id", &text(row, "repo_id")?)?,
                    before_hash: text(row, "before_hash")?,
                    after_hash: opt_text(row, "after_hash")?,
                })
            })
            .collect()
    }

    /// The Postgres statement's twin, down to the three-armed `CASE` and the two arms (MOD-73
    /// plan D2, D4).
    ///
    /// Blueprint H-14: `(s.run_id = ?) DESC NULLS LAST` is not a spelling both engines sort the
    /// same way, so the rank is written out (this run's own output 0, another run's 1, a row whose
    /// step is absent 2), and each pick is a `ROW_NUMBER()` window, which is one statement Postgres
    /// and SQLite both run, rather than `DISTINCT ON`. The inner window is partitioned by
    /// `(kind, produced_by_step_id IS NULL)`, so a kind's step-produced rows and its hand-written
    /// rows each yield their best; the outer one keeps, per kind, the higher version of the two.
    /// The conformance read case and `tests/cache.rs`'s parity test are what prove the two agree.
    ///
    /// `s.selected IS NOT FALSE` is the one deliberate divergence in text: the mirror stores the
    /// column as `0`/`1`/`NULL`, so the eligibility test is written over integers here. The two
    /// predicates admit exactly the same rows.
    ///
    /// **Mid-pass the two engines can still disagree, and that is the refresher's shape, not this
    /// statement's.** [`run_pass`](crate::cache::refresh::run_pass) walks one table at a time and
    /// commits each batch on its own, with `document` seventh and `run_step` ninth, so a reader
    /// between those two commits sees a document whose producing step has not arrived: the
    /// `LEFT JOIN` yields `s.id IS NULL`, which passes the eligibility test and ranks the row 2
    /// **inside the step-produced arm**. The hand-written arm is keyed on the
    /// `d.produced_by_step_id IS NULL` column, not on the join (MOD-73 plan D3), so such a row
    /// never competes as hand-written. A fan-out **loser's** document can still be answered here
    /// where Postgres excludes it, when nothing in its arm ranks above it and it is newer than the
    /// hand-written pick. ANA-9 §6.2 promises whole-table consistency, not cross-table, so this is
    /// by design; a caller that cannot tolerate a loser's output must read Postgres. A **part's**
    /// document can be answered offline the same way while its `run_step` row has not arrived
    /// (MOD-139 D12, accepted like the loser's): once it has, `s.role <> 'part'` excludes it, inside
    /// the same disjunction Postgres uses, so a hand-written document is never dropped.
    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        let wanted: Vec<String> = if kinds.is_empty() {
            let rows = sqlx::query("SELECT DISTINCT kind FROM document WHERE item_id = ?")
                .bind(item.to_string())
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?;
            let mut all = rows
                .iter()
                .map(|row| text(row, "kind"))
                .collect::<Result<Vec<_>>>()?;
            all.sort_unstable();
            all
        } else {
            kinds.to_vec()
        };

        let rows = sqlx::query(
            "SELECT id, item_id, kind, version, title, body, produced_by_step_id, created_by, \
                    created_at \
               FROM (SELECT id, item_id, kind, version, title, body, produced_by_step_id, \
                            created_by, created_at, \
                            ROW_NUMBER() OVER ( \
                                PARTITION BY kind \
                                ORDER BY version DESC) AS rank_in_kind \
                       FROM (SELECT d.id, d.item_id, d.kind, d.version, d.title, d.body, \
                                    d.produced_by_step_id, d.created_by, d.created_at, \
                                    ROW_NUMBER() OVER ( \
                                        PARTITION BY d.kind, d.produced_by_step_id IS NULL \
                                        ORDER BY CASE WHEN s.id IS NULL      THEN 2 \
                                                      WHEN s.run_id = ?      THEN 0 \
                                                      ELSE 1 END, \
                                                 d.version DESC) AS rank_in_arm \
                               FROM document d \
                               LEFT JOIN run_step s ON s.id = d.produced_by_step_id \
                              WHERE d.item_id = ? \
                                AND d.kind IN (SELECT k.value FROM json_each(?) k) \
                                AND (s.id IS NULL \
                                     OR (COALESCE(s.selected, 1) <> 0 AND s.role <> 'part'))) \
                      WHERE rank_in_arm = 1) \
              WHERE rank_in_kind = 1",
        )
        .bind(run.to_string())
        .bind(item.to_string())
        .bind(serde_json::to_string(&wanted).unwrap_or_else(|_| "[]".to_owned()))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let eligible = rows
            .iter()
            .map(document_of)
            .collect::<Result<Vec<Document>>>()?;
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

    // ---- ANA-11 §5.1: requirements (MOD-38) ----------------------------------------------------
    //
    // Four of the six tables are mirrored (`cache_migrations/0004_requirements.sql`, plan D12), so
    // six of the seven reads answer off the mirror and `requirement_revisions` says "not cached".
    // `item_requirement` holds live rows only (the file's rule 3), and `suspect` is plan D11's
    // comparison, made here on read exactly as Postgres makes it. Every `ORDER BY` over text is
    // byte order, which is SQLite's default `BINARY` collation and the seam's contract.

    async fn requirement_spec(&self, project: ProjectId) -> Result<Option<RequirementSpec>> {
        let row = sqlx::query(
            "SELECT project_id, owner_id, preamble, version, updated_at \
               FROM requirement_spec WHERE project_id = ?",
        )
        .bind(project.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(RequirementSpec {
            project_id: uuid_col("requirement_spec.project_id", &text(&row, "project_id")?)?,
            owner_id: uuid_col::<UserId>("requirement_spec.owner_id", &text(&row, "owner_id")?)?,
            preamble: text(&row, "preamble")?,
            version: get(&row, "version")?,
            updated_at: ts_col("requirement_spec.updated_at", get(&row, "updated_at")?)?,
        }))
    }

    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>> {
        let rows = sqlx::query(
            "SELECT id, project_id, code, title, description, position, updated_at \
               FROM requirement_area WHERE project_id = ? ORDER BY position, code",
        )
        .bind(project.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(RequirementArea {
                    id: uuid_col("requirement_area.id", &text(row, "id")?)?,
                    project_id: uuid_col("requirement_area.project_id", &text(row, "project_id")?)?,
                    code: text(row, "code")?,
                    title: text(row, "title")?,
                    description: text(row, "description")?,
                    position: get(row, "position")?,
                    updated_at: ts_col("requirement_area.updated_at", get(row, "updated_at")?)?,
                })
            })
            .collect()
    }

    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        let mut sql =
            format!("SELECT {REQUIREMENT_SELECT} FROM requirement r WHERE r.project_id = ?");
        // Plan D14: every field is a conjunct and `None` does not filter; an empty list is
        // `IN (NULL)`, which matches nothing, as `items` reads it.
        if let Some(codes) = &filter.area_codes {
            sql.push_str(" AND r.area_code IN (");
            sql.push_str(&placeholders(codes.len()));
            sql.push(')');
        }
        if let Some(states) = &filter.states {
            sql.push_str(" AND r.state IN (");
            sql.push_str(&placeholders(states.len()));
            sql.push(')');
        }
        if let Some(priorities) = &filter.priorities {
            sql.push_str(" AND r.priority IN (");
            sql.push_str(&placeholders(priorities.len()));
            sql.push(')');
        }
        if filter.text.is_some() {
            // `items`' case-insensitive literal substring, over the key and the body.
            sql.push_str(
                " AND (instr(lower(r.key), lower(?)) > 0 OR instr(lower(r.body), lower(?)) > 0)",
            );
        }
        // MOD-149 D6: SQLite has no arrays, so the list order is sorted below.

        let mut query = sqlx::query(AssertSqlSafe(sql)).bind(project.to_string());
        if let Some(codes) = &filter.area_codes {
            for code in codes {
                query = query.bind(code.clone());
            }
        }
        if let Some(states) = &filter.states {
            for state in states {
                query = query.bind(state.as_str());
            }
        }
        if let Some(priorities) = &filter.priorities {
            for priority in priorities {
                query = query.bind(priority.as_str());
            }
        }
        if let Some(needle) = &filter.text {
            query = query.bind(needle.clone()).bind(needle.clone());
        }

        let rows = query.fetch_all(&self.pool).await.map_err(map_sqlx)?;
        let mut requirements = rows
            .iter()
            .map(requirement_of)
            .collect::<Result<Vec<_>>>()?;
        requirements.sort_by(Requirement::list_cmp);
        Ok(requirements)
    }

    /// MOD-149 D7: the mirrored requirements refining `id`, in list order then `id`; a
    /// refinement in a project this box does not mirror is not here.
    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {REQUIREMENT_SELECT} FROM requirement r WHERE r.refines_id = ?"
        )))
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let mut requirements = rows
            .iter()
            .map(requirement_of)
            .collect::<Result<Vec<_>>>()?;
        requirements
            .sort_by(|left, right| left.list_cmp(right).then_with(|| left.id.cmp(&right.id)));
        Ok(requirements)
    }

    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {REQUIREMENT_SELECT} FROM requirement r WHERE r.id = ?"
        )))
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        row.as_ref().map(requirement_of).transpose()
    }

    /// Always `None`: `requirement_revision` is not mirrored (plan D12), and `None` is the seam's
    /// "not cached", as [`step_events`](ReadStore::step_events) answers for an uncached step.
    async fn requirement_revisions(
        &self,
        _id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        Ok(None)
    }

    /// Always `None`: `memory_entry` is not mirrored (MOD-163 plan D7); `None` is the seam's
    /// "not available here".
    async fn memory_entries(
        &self,
        _project: ProjectId,
        _states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        Ok(None)
    }

    /// Always `None`: `memory_entry_revision` is not mirrored (MOD-163 plan D7); `None` is the
    /// seam's "not available here".
    async fn memory_revisions(&self, _id: MemoryEntryId) -> Result<Option<Vec<MemoryRevision>>> {
        Ok(None)
    }

    /// MOD-147 D1: the mirrored scope row of `workspace`; `None` until the refresher has been
    /// given the row (the store worker adds it to the projects it refreshes, T4).
    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        let row = sqlx::query("SELECT id FROM project WHERE owner_workspace_id = ?")
            .bind(workspace.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;
        row.map(|row| uuid_col::<ProjectId>("project.id", &text(&row, "id")?))
            .transpose()
    }

    /// MOD-147 D2: the project's mirrored owner documents, `(kind, version)` order under SQLite's
    /// default `BINARY` collation, which is byte order as the contract asks.
    async fn owner_documents(&self, project: ProjectId) -> Result<Vec<OwnerDocument>> {
        let rows = sqlx::query(
            "SELECT id, project_id, kind, version, title, body, produced_by_step_id, created_by, \
             created_at FROM document WHERE project_id = ? AND item_id IS NULL \
             ORDER BY kind, version",
        )
        .bind(project.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(OwnerDocument {
                    id: uuid_col("document.id", &text(row, "id")?)?,
                    project_id: uuid_col("document.project_id", &text(row, "project_id")?)?,
                    kind: text(row, "kind")?,
                    version: get(row, "version")?,
                    title: text(row, "title")?,
                    body: text(row, "body")?,
                    produced_by_step_id: opt_uuid_col::<StepId>(
                        "document.produced_by_step_id",
                        opt_text(row, "produced_by_step_id")?.as_deref(),
                    )?,
                    created_by: uuid_col::<UserId>(
                        "document.created_by",
                        &text(row, "created_by")?,
                    )?,
                    created_at: ts_col("document.created_at", get(row, "created_at")?)?,
                })
            })
            .collect()
    }

    /// MOD-139 D4: the mirrored revisions of `run`, `revision` order, offline (MOD-142).
    async fn run_plans(&self, run: RunId) -> Result<Vec<RunPlan>> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {RUN_PLAN_SELECT} FROM run_plan WHERE run_id = ? ORDER BY revision"
        )))
        .bind(run.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter().map(run_plan_of).collect()
    }

    /// MOD-130 M1 (D15, P10): the mirrored targets in name byte order (SQLite's `BINARY`
    /// collation is Postgres's `COLLATE "C"`), then id; retired rows included.
    async fn targets(&self) -> Result<Vec<Target>> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {TARGET_SELECT} FROM target ORDER BY name, id"
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter().map(target_of).collect()
    }

    /// MOD-130 M1 (D15): one mirrored target, retired or not.
    async fn target(&self, id: TargetId) -> Result<Target> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {TARGET_SELECT} FROM target WHERE id = ?"
        )))
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let Some(row) = row else {
            return Err(StoreError::NotFound {
                entity: "target",
                id: id.to_string(),
            });
        };
        target_of(&row)
    }

    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {REQUIREMENT_SELECT}, ir.kind, ir.requirement_version, \
                    ir.proposed_by_step_id, (r.version > ir.requirement_version) AS suspect \
               FROM item_requirement ir \
               JOIN requirement r ON r.id = ir.requirement_id \
              WHERE ir.item_id = ?"
        )))
        .bind(item.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        // MOD-149 D6: the requirement's list order, then `kind` by bytes, sorted here.
        let mut citations = rows
            .iter()
            .map(|row| {
                Ok(ItemCitation {
                    requirement: requirement_of(row)?,
                    kind: get::<CitationKind>(row, "kind")?,
                    requirement_version: get(row, "requirement_version")?,
                    proposed_by_step_id: opt_uuid_col::<StepId>(
                        "item_requirement.proposed_by_step_id",
                        opt_text(row, "proposed_by_step_id")?.as_deref(),
                    )?,
                    suspect: bool_col(get::<i64>(row, "suspect")?),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        citations.sort_by(|left, right| {
            left.requirement
                .list_cmp(&right.requirement)
                .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
        });
        Ok(citations)
    }

    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>> {
        // `LATEST_OF_I`'s (and `landing_case`'s) own `run r` shadows the requirement's `r` inside
        // its subquery only.
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT i.id, i.project_id, i.kind_id, i.key, i.key_prefix, i.key_number, i.title, \
                    i.status, i.priority, i.required_tags, i.updated_at, i.touched_paths, \
                    i.resolution, ir.kind, ir.requirement_version, \
                    (r.version > ir.requirement_version) AS suspect, \
                    {LATEST_OF_I} AS latest_run_status, \
                    ({landing}) AS latest_run_landing \
               FROM item_requirement ir \
               JOIN item i        ON i.id = ir.item_id \
               JOIN requirement r ON r.id = ir.requirement_id \
              WHERE ir.requirement_id = ? \
              ORDER BY i.key_prefix, i.key_number, i.id, ir.kind",
            landing = landing_case(),
        )))
        .bind(requirement.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(CoverageRow {
                    item: item_summary_of(row)?,
                    kind: get::<CitationKind>(row, "kind")?,
                    resolution: get::<Option<Resolution>>(row, "resolution")?,
                    requirement_version: get(row, "requirement_version")?,
                    suspect: bool_col(get::<i64>(row, "suspect")?),
                })
            })
            .collect()
    }

    /// MOD-118 M1 D2: [`requirement_coverage`](ReadStore::requirement_coverage)'s statement over
    /// the project's requirements. SQLite has no arrays, so the requirement list order is sorted
    /// here (a stable sort keeps the statement's per-requirement order), by the positions
    /// [`requirements`](ReadStore::requirements) answers ([`Requirement::list_cmp`]).
    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(RequirementId, CoverageRow)>> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT ir.requirement_id, \
                    i.id, i.project_id, i.kind_id, i.key, i.key_prefix, i.key_number, i.title, \
                    i.status, i.priority, i.required_tags, i.updated_at, i.touched_paths, \
                    i.resolution, ir.kind, ir.requirement_version, \
                    (r.version > ir.requirement_version) AS suspect, \
                    {LATEST_OF_I} AS latest_run_status, \
                    ({landing}) AS latest_run_landing \
               FROM item_requirement ir \
               JOIN item i        ON i.id = ir.item_id \
               JOIN requirement r ON r.id = ir.requirement_id \
              WHERE r.project_id = ? \
              ORDER BY i.key_prefix, i.key_number, i.id, ir.kind",
            landing = landing_case(),
        )))
        .bind(project.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let mut coverage = rows
            .iter()
            .map(|row| {
                Ok((
                    uuid_col::<RequirementId>(
                        "item_requirement.requirement_id",
                        &text(row, "requirement_id")?,
                    )?,
                    CoverageRow {
                        item: item_summary_of(row)?,
                        kind: get::<CitationKind>(row, "kind")?,
                        resolution: get::<Option<Resolution>>(row, "resolution")?,
                        requirement_version: get(row, "requirement_version")?,
                        suspect: bool_col(get::<i64>(row, "suspect")?),
                    },
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        if coverage.is_empty() {
            return Ok(coverage);
        }
        let position: HashMap<RequirementId, usize> = self
            .requirements(project, &RequirementFilter::default())
            .await?
            .into_iter()
            .enumerate()
            .map(|(index, row)| (row.id, index))
            .collect();
        coverage.sort_by_key(|(id, _)| position.get(id).copied().unwrap_or(usize::MAX));
        Ok(coverage)
    }

    async fn tool_call_counts(&self, item: ItemId) -> Result<Vec<ToolCallCount>> {
        // MOD-72 blueprint E3: the `json_type` guard keeps this total and equal to the other two.
        // A bare `json_extract` hands back the integer 7 for `"tool_kind": 7`, which does not
        // decode as `String` and would fail the whole read (the T68 rule above).
        let rows = sqlx::query(
            "SELECT e.run_step_id AS step, \
                    CASE WHEN json_type(e.payload, '$.tool_kind') = 'text' \
                         THEN json_extract(e.payload, '$.tool_kind') ELSE 'other' END AS tool_kind, \
                    COUNT(*) AS calls \
               FROM session_event e \
               JOIN run_step s ON s.id = e.run_step_id \
               JOIN run r      ON r.id = s.run_id \
              WHERE r.item_id = ? AND e.kind = 'tool_call' \
              GROUP BY e.run_step_id, tool_kind",
        )
        .bind(item.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut counts = rows
            .iter()
            .map(|row| {
                Ok(ToolCallCount {
                    step: uuid_col("session_event.run_step_id", &text(row, "step")?)?,
                    tool_kind: text(row, "tool_kind")?,
                    // Blueprint H-5, E4: saturate; an `as` would wrap silently.
                    calls: u32::try_from(get::<i64>(row, "calls")?).unwrap_or(u32::MAX),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        ToolCallCount::sort_canonical(&mut counts);
        Ok(counts)
    }

    /// MOD-69 plan D1, D2: Postgres' five reads over the mirror, grouped and ordered by
    /// `WaitingCandidate::assemble`. The mirror carries every `run`, `run_step` and
    /// `integration` row of a project, so after a pass this answers what Postgres does.
    async fn waiting_candidates(&self, scope: &Scope) -> Result<Vec<WaitingCandidate>> {
        if scope.project_ids.is_empty() {
            return Ok(Vec::new());
        }
        // MOD-133 M2 E4: the third arm, an `open` item whose latest graph run is `done` and holds a
        // `refused` record (`pg/read.rs`' `lr` LATERAL as [`LATEST_ID_OF_I`]). MOD-135 S1: the
        // fourth, an `open` item with no live graph run whose latest graph run is `done` and has
        // every record settled.
        let sql = format!(
            "SELECT {ITEM_SELECT} FROM item i WHERE i.project_id IN ({}) \
               AND (i.status = 'blocked' \
                    OR EXISTS (SELECT 1 FROM run r \
                                WHERE r.item_id = i.id AND r.status = 'awaiting_approval') \
                    OR (i.status = 'open' \
                        AND EXISTS (SELECT 1 FROM run lr \
                                      JOIN integration g ON g.run_id = lr.id \
                                     WHERE lr.id = {LATEST_ID_OF_I} AND lr.status = 'done' \
                                       AND g.state = 'refused')) \
                    OR (i.status = 'open' \
                        AND NOT EXISTS ({LIVE_GRAPH_RUN_OF_I}) \
                        AND EXISTS (SELECT 1 FROM run lr \
                                     WHERE lr.id = {LATEST_ID_OF_I} AND lr.status = 'done' \
                                       AND NOT EXISTS ({UNSETTLED_OF_LR}))))",
            placeholders(scope.project_ids.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for id in &scope.project_ids {
            query = query.bind(id.to_string());
        }
        let items = query
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?
            .iter()
            .map(item_of)
            .collect::<Result<Vec<_>>>()?;
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {RUN_SELECT} FROM run WHERE item_id IN ({}) \
               AND status IN ('queued','running','awaiting_approval','stopped','waiting')",
            placeholders(items.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for item in &items {
            query = query.bind(item.id.to_string());
        }
        let runs = query
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?
            .iter()
            .map(run_of)
            .collect::<Result<Vec<_>>>()?;
        let steps = if runs.is_empty() {
            Vec::new()
        } else {
            let sql = format!(
                "SELECT {RUN_STEP_SELECT} FROM run_step WHERE run_id IN ({})",
                placeholders(runs.len()),
            );
            let mut query = sqlx::query(AssertSqlSafe(sql));
            for run in &runs {
                query = query.bind(run.id.to_string());
            }
            query
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx)?
                .iter()
                .map(run_step_of)
                .collect::<Result<Vec<_>>>()?
        };
        // MOD-133 M2 E4: the refused records of each open candidate's latest graph run, when that
        // run is `done` (the item filter's third arm, record by record); `assemble` orders them.
        let sql = format!(
            "SELECT i.id AS item_id, lr.id AS run_id, g.repo_id, rp.name AS repo_name, g.mode, \
                    g.target_branch, g.refusal, g.updated_at, lr.queued_at \
               FROM item i \
               JOIN run lr        ON lr.id = {LATEST_ID_OF_I} \
               JOIN integration g ON g.run_id = lr.id AND g.state = 'refused' \
               JOIN repo rp       ON rp.id = g.repo_id \
              WHERE i.id IN ({}) AND i.status = 'open' AND lr.status = 'done'",
            placeholders(items.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for item in &items {
            query = query.bind(item.id.to_string());
        }
        let refused = query
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?
            .iter()
            .map(|row| {
                Ok((
                    uuid_col::<ItemId>("item.id", &text(row, "item_id")?)?,
                    RefusedLanding {
                        run: uuid_col::<RunId>("integration.run_id", &text(row, "run_id")?)?,
                        repo: uuid_col::<RepoId>("integration.repo_id", &text(row, "repo_id")?)?,
                        repo_name: text(row, "repo_name")?,
                        mode: get::<IntegrateMode>(row, "mode")?,
                        target_branch: text(row, "target_branch")?,
                        // Non-null on a `refused` record (`chk_integration_refusal` on Postgres).
                        refusal: opt_text(row, "refusal")?.unwrap_or_default(),
                        since: ts_col("integration.updated_at", get(row, "updated_at")?)?,
                        run_queued_at: ts_col("run.queued_at", get(row, "queued_at")?)?,
                    },
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        // MOD-135 S1, S2: the close-out row of each candidate the fourth arm let in. The two
        // `updated_at`s are read apart and their max taken here: SQLite's scalar `MAX(x, NULL)`
        // is `NULL`, where Postgres' `GREATEST` ignores it.
        let sql = format!(
            "SELECT i.id AS item_id, lr.id AS run_id, lr.queued_at, lr.updated_at, \
                    (SELECT MAX(g.updated_at) FROM integration g WHERE g.run_id = lr.id) \
                        AS record_at \
               FROM item i \
               JOIN run lr ON lr.id = {LATEST_ID_OF_I} \
              WHERE i.id IN ({}) AND i.status = 'open' AND lr.status = 'done' \
                AND NOT EXISTS ({LIVE_GRAPH_RUN_OF_I}) \
                AND NOT EXISTS ({UNSETTLED_OF_LR})",
            placeholders(items.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for item in &items {
            query = query.bind(item.id.to_string());
        }
        let close_outs = query
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?
            .iter()
            .map(|row| {
                let updated_at = ts_col("run.updated_at", get(row, "updated_at")?)?;
                let record_at = opt_ts_col("integration.updated_at", get(row, "record_at")?)?;
                Ok((
                    uuid_col::<ItemId>("item.id", &text(row, "item_id")?)?,
                    CloseOutWaiting {
                        run: uuid_col::<RunId>("run.id", &text(row, "run_id")?)?,
                        run_queued_at: ts_col("run.queued_at", get(row, "queued_at")?)?,
                        since: record_at.map_or(updated_at, |at| at.max(updated_at)),
                    },
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(WaitingCandidate::assemble(
            scope, items, runs, steps, refused, close_outs,
        ))
    }

    /// MOD-135 S5: `pg/read.rs`' five reads over the mirror, then
    /// [`CloseOutChecklist::assemble`]. The mirror's `item_link` holds live rows only, and its
    /// `item_requirements` is its own.
    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist> {
        let Some(row) = self.item(item).await? else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        };
        let runs = sqlx::query(AssertSqlSafe(format!(
            "SELECT {RUN_SELECT} FROM run WHERE item_id = ?"
        )))
        .bind(item.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .iter()
        .map(run_of)
        .collect::<Result<Vec<_>>>()?;
        let records = sqlx::query(
            "SELECT g.run_id, g.repo_id, g.project_id, g.mode, g.remote, g.target_branch, \
                    g.state, g.refusal, g.landed_hash, g.pr_ref, g.pr_url, g.created_at, \
                    g.updated_at, rp.name AS repo_name, r.queued_at AS run_queued_at \
               FROM integration g \
               JOIN run r   ON r.id = g.run_id \
               JOIN repo rp ON rp.id = g.repo_id \
              WHERE r.item_id = ?",
        )
        .bind(item.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .iter()
        .map(|row| {
            Ok(CloseOutRecord {
                record: Integration {
                    run_id: uuid_col::<RunId>("integration.run_id", &text(row, "run_id")?)?,
                    repo_id: uuid_col::<RepoId>("integration.repo_id", &text(row, "repo_id")?)?,
                    project_id: uuid_col::<ProjectId>(
                        "integration.project_id",
                        &text(row, "project_id")?,
                    )?,
                    mode: get::<IntegrateMode>(row, "mode")?,
                    remote: text(row, "remote")?,
                    target_branch: text(row, "target_branch")?,
                    state: get::<IntegrationState>(row, "state")?,
                    refusal: opt_text(row, "refusal")?,
                    landed_hash: opt_text(row, "landed_hash")?,
                    pr_ref: opt_text(row, "pr_ref")?,
                    pr_url: opt_text(row, "pr_url")?,
                    created_at: ts_col("integration.created_at", get(row, "created_at")?)?,
                    updated_at: ts_col("integration.updated_at", get(row, "updated_at")?)?,
                },
                repo_name: text(row, "repo_name")?,
                run_queued_at: ts_col("run.queued_at", get(row, "run_queued_at")?)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
        let citations = self.item_requirements(item).await?;
        let children = sqlx::query(
            "SELECT c.id, c.project_id, c.key, c.status \
               FROM item_link l \
               JOIN item c ON c.id = l.from_item_id \
              WHERE l.to_item_id = ? AND l.kind = 'parent'",
        )
        .bind(item.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .iter()
        .map(|row| {
            Ok(OpenChild {
                item: uuid_col::<ItemId>("item.id", &text(row, "id")?)?,
                project_id: uuid_col::<ProjectId>("item.project_id", &text(row, "project_id")?)?,
                key: text(row, "key")?,
                status: get::<Status>(row, "status")?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
        Ok(CloseOutChecklist::assemble(CloseOutFacts {
            item: row,
            runs,
            records,
            citations,
            children,
        }))
    }
}

// ------------------------------------------------------------------------------------------------
// The seven inherent reads
// ------------------------------------------------------------------------------------------------

impl CacheStore {
    /// Every workspace with its projects, ordered by name then by position.
    ///
    /// A workspace whose projects are outside the refreshed scope lists none of them: the mirror
    /// only holds what a pass was asked to mirror (§4.4).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`], or [`StoreError::Backend`] from a
    /// decoding helper on a corrupt mirror.
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        let rows = sqlx::query(
            "SELECT w.id AS workspace_id, w.slug, w.name, \
                    p.id AS project_id, p.slug AS project_slug, p.name AS project_name, \
                    wp.position \
               FROM workspace w \
               LEFT JOIN workspace_project wp ON wp.workspace_id = w.id \
               LEFT JOIN project p            ON p.id = wp.project_id \
              ORDER BY w.name, wp.position",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut out: Vec<WorkspaceSummary> = Vec::new();
        for row in &rows {
            let workspace_id: WorkspaceId = uuid_col("workspace.id", &text(row, "workspace_id")?)?;
            if out
                .last()
                .is_none_or(|last| last.workspace_id != workspace_id)
            {
                out.push(WorkspaceSummary {
                    workspace_id,
                    slug: text(row, "slug")?,
                    name: text(row, "name")?,
                    projects: Vec::new(),
                });
            }
            // A `LEFT JOIN` miss means the workspace has no mirrored project on this row.
            let Some(project_id) = opt_text(row, "project_id")? else {
                continue;
            };
            if let Some(last) = out.last_mut() {
                last.projects.push(ProjectRef {
                    project_id: uuid_col("project.id", &project_id)?,
                    slug: text(row, "project_slug")?,
                    name: text(row, "project_name")?,
                    position: get(row, "position")?,
                });
            }
        }
        Ok(out)
    }

    /// This box's row, projected for the top bar.
    ///
    /// The mirror holds the own `box` row and no other (§4.4), so this needs no `this_box`
    /// argument: there is at most one row to find. That stays true for a config directory copied
    /// from another machine, whose mirror arrives holding the other box: every refresh pass prunes
    /// the `box` table to this box's id (`cache::refresh`, MOD-7 D3).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn box_info(&self) -> Result<Option<BoxInfo>> {
        let row = sqlx::query(
            "SELECT id, hostname, os_family, probed_tags, declared_tags, settings \
               FROM box ORDER BY id LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(BoxInfo {
            box_id: uuid_col::<BoxId>("box.id", &text(&row, "id")?)?,
            hostname: text(&row, "hostname")?,
            os_family: get::<OsFamily>(&row, "os_family")?,
            // Named columns here, unlike the positional `query_as!` on Postgres, so the two tag
            // arrays cannot transpose (T1 audit A-5) — but the fixture's sets differ anyway and
            // `cache.rs`'s `box_info` equality against `MemStore` is what proves it.
            probed_tags: strings_col("box.probed_tags", &text(&row, "probed_tags")?)?,
            declared_tags: strings_col("box.declared_tags", &text(&row, "declared_tags")?)?,
            settings: json_col("box.settings", &text(&row, "settings")?)?,
        }))
    }

    /// How many runs of the scope are on the top bar's count (`RunStatus::on_top_bar`, MOD-125
    /// D2: the live runs less `stopped`; `waiting` counts, MOD-143 S1). A coordinator turn
    /// (MOD-136 S5) does not count, though a free-standing chat run does.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn active_runs(&self, scope: &Scope) -> Result<usize> {
        if scope.project_ids.is_empty() {
            return Ok(0);
        }
        let sql = format!(
            "SELECT COUNT(*) AS count FROM run WHERE project_id IN ({}) \
              AND status IN ('queued','running','awaiting_approval','waiting') \
              AND kind <> 'coordinator'",
            placeholders(scope.project_ids.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for id in &scope.project_ids {
            query = query.bind(id.to_string());
        }
        let row = query.fetch_one(&self.pool).await.map_err(map_sqlx)?;
        Ok(usize::try_from(get::<i64>(&row, "count")?).unwrap_or(0))
    }

    /// The scope's projects, ordered by `workspace_project.position`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`], or [`StoreError::Backend`] from a
    /// decoding helper on a corrupt mirror.
    pub async fn projects(&self, scope: &Scope) -> Result<Vec<ProjectRef>> {
        if scope.project_ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT p.id AS project_id, p.slug, p.name, wp.position \
               FROM workspace_project wp JOIN project p ON p.id = wp.project_id \
              WHERE wp.workspace_id = ? AND p.id IN ({}) \
              ORDER BY wp.position",
            placeholders(scope.project_ids.len()),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql)).bind(scope.workspace_id.to_string());
        for id in &scope.project_ids {
            query = query.bind(id.to_string());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(map_sqlx)?;

        rows.iter()
            .map(|row| {
                Ok(ProjectRef {
                    project_id: uuid_col::<ProjectId>("project.id", &text(row, "project_id")?)?,
                    slug: text(row, "slug")?,
                    name: text(row, "name")?,
                    position: get(row, "position")?,
                })
            })
            .collect()
    }

    /// A project's kinds off the mirror, ordered as `PgStore::item_kind_rows` orders them
    /// (`position`, then `prefix` bytes: SQLite's BINARY is byte order). MOD-147 D11's offline
    /// qualifier reads it; empty for a project the mirror does not hold.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`], or [`StoreError::Backend`] from a
    /// decoding helper on a corrupt mirror.
    pub async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        let rows = sqlx::query(
            "SELECT id, project_id, prefix, name, description, default_graph_id, position, \
             updated_at FROM item_kind WHERE project_id = ? ORDER BY position, prefix",
        )
        .bind(project.to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(ItemKind {
                    id: uuid_col::<ItemKindId>("item_kind.id", &text(row, "id")?)?,
                    project_id: uuid_col::<ProjectId>(
                        "item_kind.project_id",
                        &text(row, "project_id")?,
                    )?,
                    prefix: text(row, "prefix")?,
                    name: text(row, "name")?,
                    description: text(row, "description")?,
                    default_graph_id: uuid_col::<StepGraphId>(
                        "item_kind.default_graph_id",
                        &text(row, "default_graph_id")?,
                    )?,
                    position: get(row, "position")?,
                    updated_at: ts_col("item_kind.updated_at", get(row, "updated_at")?)?,
                })
            })
            .collect()
    }

    /// The mirrored registry, ordered by `agent.name`, every row with `on_box: None` (MOD-2 plan
    /// D31).
    ///
    /// `on_box` is `None` by construction rather than because a probe found nothing: `agent_box` is
    /// not mirrored, its columns move in milestone 5, and offline "which box" is this box - so
    /// per-box enablement offline is `agent.enabled` and nothing else. The Settings tab already
    /// renders a `None` as "not probed", which is the honest reading here too.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`], or [`StoreError::Backend`] from a
    /// decoding helper on a corrupt mirror.
    pub async fn agents(&self) -> Result<Vec<AgentSummary>> {
        let rows = sqlx::query(
            "SELECT id, name, transport, launch, models, default_model, billing, enabled, \
                    settings, created_at, updated_at \
               FROM agent ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        rows.iter()
            .map(|row| {
                Ok(AgentSummary {
                    agent: Agent {
                        id: uuid_col::<AgentId>("agent.id", &text(row, "id")?)?,
                        name: text(row, "name")?,
                        transport: get::<Transport>(row, "transport")?,
                        launch: json_col("agent.launch", &text(row, "launch")?)?,
                        models: strings_col("agent.models", &text(row, "models")?)?,
                        default_model: opt_text(row, "default_model")?,
                        billing: get::<Billing>(row, "billing")?,
                        enabled: bool_col(get::<i64>(row, "enabled")?),
                        settings: json_col("agent.settings", &text(row, "settings")?)?,
                        created_at: ts_col("agent.created_at", get(row, "created_at")?)?,
                        updated_at: ts_col("agent.updated_at", get(row, "updated_at")?)?,
                    },
                    on_box: None,
                    user_off: false,
                })
            })
            .collect()
    }

    /// `project.settings` of one mirrored project, or `None` when the mirror holds no such row
    /// (MOD-2 plan D70).
    ///
    /// The offline arm of the per-run cap, and it needs no new mirrored column: `project.settings`
    /// has been mirrored since `cache_migrations/0001_mirror.sql:57-61`. Before MOD-25 an offline
    /// chat therefore enforced the same cap as an online one, off the same document — which is the
    /// reason D70 chose this column over an env knob or a new table.
    ///
    /// A runtime query rather than a macro, like every statement in this file: the mirror has no
    /// compile-time schema for `sqlx` to check against.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`], or [`StoreError::Backend`] when the
    /// mirrored column does not hold JSON.
    pub async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        let row = sqlx::query("SELECT settings FROM project WHERE id = ?")
            .bind(project.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;
        row.map(|row| json_col("project.settings", &text(&row, "settings")?))
            .transpose()
    }

    /// Who this process is, for `run.started_by`, resolved against the mirror (MOD-2 plan D33).
    ///
    /// [`user_named`](CacheStore::user_named) under
    /// [`identity::os_user_name`](crate::identity::os_user_name) - the *same* name
    /// [`PgStore::seed_if_empty`](crate::PgStore::seed_if_empty) stamped the database with, so the
    /// mirror answers the same author the server does.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when this box has never synced an `app_user` row under that name.
    pub async fn this_user(&self) -> Result<UserId> {
        self.user_named(&crate::identity::os_user_name()).await
    }

    /// The mirrored `app_user` row with this `name`: earliest `created_at`, then smallest `id`.
    ///
    /// The tiebreak is `MemStore::this_user`'s, so all three backends answer the same row when the
    /// mirror happens to hold two stamped at the same instant.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when no mirrored row carries that name. Refusing is the point: an
    /// invented `UserId` would name an author the server does not have.
    pub async fn user_named(&self, name: &str) -> Result<UserId> {
        let row =
            sqlx::query("SELECT id FROM app_user WHERE name = ? ORDER BY created_at, id LIMIT 1")
                .bind(name)
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
        let Some(row) = row else {
            return Err(StoreError::NotFound {
                entity: "app_user",
                id: name.to_owned(),
            });
        };
        uuid_col("app_user.id", &text(&row, "id")?)
    }
}

#[cfg(test)]
mod tests {
    use super::placeholders;

    #[test]
    fn an_empty_in_list_is_null_rather_than_a_syntax_error() {
        assert_eq!(placeholders(0), "NULL");
        assert_eq!(placeholders(1), "?");
        assert_eq!(placeholders(3), "?, ?, ?");
    }
}
