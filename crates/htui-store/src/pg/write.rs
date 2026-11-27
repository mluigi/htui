//! `impl WriteStore for PgStore` (blueprint C.9): the three write paths of ANA-9 §4.1 and §4.2,
//! plus MOD-2's six (plan D3, `docs/ANA-4.md` §4.1).
//!
//! Each one is a **single statement**, so atomicity comes from Postgres rather than from an
//! explicit transaction: a `WITH ... RETURNING` CTE either lands whole or not at all, and under
//! `READ COMMITTED` the loser of a compare-and-set race blocks on the row lock, re-evaluates
//! `version = $2` against the committed value and matches nothing (ANA-9 §11.3). The exceptions are
//! MOD-2's chat-run pair, which writes one `run` and one `run_step` and therefore takes an explicit
//! transaction, and MOD-15's two deletes, which count and delete in one transaction **at
//! `REPEATABLE READ`** so that the two statements share a snapshot as well (review M1; see
//! [`begin_repeatable_read`]). MOD-7's `record_box_probe` is one more: it updates the `box` row and
//! replaces its `box_tool` set, so it takes a transaction too (plan D10). MOD-38's amend, withdraw
//! and `cite` also take one, because each decides a refusal on a row it has locked before it writes
//! (see [`revise_requirement`]).
//!
//! There is **no `DELETE FROM item`** in this file and none may be added: §4.1's "keys are never
//! reused" is enforced by the absence of the path, and the conformance case `no_delete_path` is
//! what pins it. Nor does any statement write `updated_at` on an update path - the `BEFORE UPDATE`
//! trigger of the migration owns it, and `RETURNING` sees the trigger-modified row.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use htui_core::model::ItemState;
use htui_core::model::StepRole;
use htui_core::model::box_::{ScopeRepo, no_checkout_of};
use htui_core::model::link::{
    ArtifactLinkKind, DocumentLink, DocumentRef, ItemArtifactLink, ItemLink, LinkKind,
    LinkedDocument, ProposeDocumentLink, ProposeLink, WithdrawDocumentLink, WithdrawLink,
};
use htui_core::model::split_qualified;
use htui_core::model::{
    Activation, Agent, AgentBox, AgentId, AnswerOutcome, BOX_PROBE_SPEC_KEY, BatchClose, BatchId,
    Binding, BindingChange, BindingKey, BindingRef, BoxEdit, BoxId, BoxProbe, BoxRecord, BoxRow,
    BoxSettings, BoxTool, CancelRequest, ChatRunSpec, CitationKind, Claim, CommandRun,
    CommandRunId, CommandRunStatus, DEFAULT_MAX_CONCURRENT_ITEMS, Document, Executor,
    FollowUpRequest, FollowUpSettle, GateOutcome, Isolation, Item, ItemId, ItemKind, ItemKindId,
    ItemKindPatch, ItemPatch, ItemRequirement, ItemRevision, MemoryBody, MemoryEntry,
    MemoryEntryId, MemoryKind, MemoryPatch, MemoryRevision, MemoryState, MemorySubject,
    MemorySupersede, MemoryUpdate, NewCommandRun, NewDocument, NewFollowUp, NewItem, NewItemKind,
    NewMemoryEntry, NewNote, NewOwnerDocument, NewPersona, NewProject, NewPromptTemplate, NewRepo,
    NewRequirement, NewRequirementArea, NewRun, NewRunStep, NewSkill, NewSkillVersion,
    NewStepGraph, NewWorkspace, Note, OpenPermission, OwnerDocument, PendingStop, PermissionChoice,
    PermissionId, PermissionStatus, Persona, PersonaId, PersonaPatch, PersonaPermission,
    PersonaTools, PhaseAgent, PhaseId, PhasePatch, Priority, Project, ProjectId, ProjectPatch,
    ProjectType, PromptTemplate, PromptTemplateId, QueueBatch, QueueEntry, QueueMove, QueueSetting,
    QueuedFollowUp, RelaySessionId, RelayView, Repo, RepoBoxPath, RepoId, RepoPatch, Requirement,
    RequirementArea, RequirementAreaId, RequirementId, RequirementPatch, RequirementRevision,
    RequirementSpec, RequirementState, RequirementUpdate, Resolution, Run, RunCommand,
    RunCommandId, RunCommandStatus, RunId, RunKind, RunMode, RunStatus, RunStep, RunStepCommit,
    RunStepTree, Scope, SessionEvent, SettleOutcome, Skill, SkillBindingId, SkillId, SkillPatch,
    SkillVersion, Status, StepGraph, StepGraphId, StepGraphPatch, StepGraphPhase, StepId,
    StepOpening, StepOutcome, StepPermission, StepStatus, StopMode, UserId, VerifyOutcome,
    WaitingPermission, Workspace, WorkspaceBoxPath, WorkspaceId, WorkspacePatch, WorkspaceProject,
    WorkspaceRunCounts, WorkspaceStop, canonical_declared_tags, missing_tags_failure, moved_order,
    overlaps, scope_of,
};
use htui_core::model::{ArtifactLinkId, DocumentId};
use htui_core::model::{
    AttachedBox, BoxChoice, BoxChoices, BoxKind, DEFAULT_TARGET_KEY, DefaultTarget, LivenessRead,
    LivenessWindows, NewChildBox, NewRemoteBox, NewRemoteContainer, NewTarget, RunEvidence,
    StepEvidence, Target, TargetEdit, TargetId, TargetKind, TargetProbe, TargetProbeOutcome,
    TargetSource, WaitBox, box_target_names, locator_refusal, probe_digest_refusal,
    probe_error_is_blank, probe_of_another_box, target_name_refusal, target_not_bound,
    target_takes_no_probe,
};
use htui_core::model::{
    COLLECT_KEY, CollectConsent, CollectSettle, CollectState, NewRunCollect, PREPARE_KEY,
    RequestCollect, RunCollect,
};
use htui_core::model::{COMMAND_LOG_STORE_MAX, CommandLog, StoredCommandLog};
use htui_core::model::{CloseOutAccept, IntegrateMode, Integration, IntegrationState, LandOutcome};
use htui_core::model::{
    Command, CommandId, CommandPatch, EnvPreset, EnvPresetId, EnvPresetPatch, NewCommand,
    NewEnvPreset, command_patch_refusal, env_preset_patch_refusal, new_command_refusal,
    new_env_preset_refusal,
};
use htui_core::model::{
    EdgeId, GraphBody, GraphScope, NodeBody, PhasePart, PlanScope, Split, StepGraphEdge,
    SubgraphSource,
};
use htui_core::model::{
    EnvValue, McpServer, McpServerId, McpServerPatch, McpTransport, NewMcpServer,
    mcp_server_patch_refusal, new_mcp_server_refusal,
};
use htui_core::model::{
    MEMORY_SHOWINGS_MAX, MEMORY_SHOWINGS_SCAN_RUNS, MemoryFacts, MemoryPinChange, MemoryShowing,
};
use htui_core::model::{
    MemoryPin, MemoryReconfirm, RequirementStamp, SuspectReason, TIMESTAMPTZ_DIGITS,
};
use htui_core::model::{NewRunPlan, PlanAdmission, PlanStatus, PlanToAdmit, RunPlan, RunPlanId};
use htui_core::prompt::DEFAULT_TEMPLATES;
use htui_core::prompt::settings::{SettingKey, rung_refusal, validate};
use htui_core::qdrant::{QDRANT_URL_KEY, QdrantUrl, StoredQdrantUrl};
use htui_core::seed;
use htui_core::store::traits::{
    BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN, BOX_PROBE_SPEC_NOT_AN_OBJECT, BOX_SETTINGS_NOT_AN_OBJECT,
    COMMAND_STALE_AFTER, EXECUTOR_MUST_BE_KNOWN, MAX_PARENT_DEPTH, batch_is_closed,
    close_out_landed_refusal, close_out_names_no_link, close_out_needs_a_link,
    command_finish_status, command_log_too_large, command_not_claimable, command_not_queued,
    document_needs_a_step, link_key, link_not_proposed_by_run, link_outside_reach,
    memory_entry_closed, memory_subject_taken, note_needs_a_step, parent_cycle, parent_too_deep,
    project_settings_not_an_object, reaped_note, reconfirm_saw_another_version, run_workspace_for,
    scope_row_run_workspace, second_canonical, second_parent, self_link, step_document_refusal,
    step_note_refusal, step_writes_own_item, workspace_prefix_taken,
};
use htui_core::store::traits::{
    DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN, TARGET_USER_DEFAULT, box_bound_to_other_target,
    box_hostname_is_blank, box_not_a_child_of, box_not_a_remote, box_target_is_remote,
    box_target_refused, child_box_needs_a_machine, has_nul, target_bound_elsewhere,
    target_built_in, target_has_remote_box, target_has_runs, target_in_use, target_name_taken,
    target_retired, target_takes_no_container, target_takes_no_machine,
    target_takes_no_remote_container, target_user_graph, target_user_item, target_user_project,
};
use htui_core::store::traits::{
    child_run_exists, child_run_half_linked, child_run_not_subgraph, child_run_step_elsewhere,
};
use htui_core::store::traits::{
    document_already_pinned, document_outside_reach, document_ref_label,
};
use htui_core::store::{
    BindingFacts, BindingHome, CasOutcome, DeleteReach, DeleteTarget, ParkOutcome, QueueStored,
    QueueTarget, QueueToken, ReadStore as _, Result, SettingRung, StepFence, StoreError,
    StoredSetting, TransitionLaw, UpdateOutcome, WriteStore, already_exists, branch_refusal,
    chat_step_status, check_attachment, citation_key, close_out_needs_a_summary, expected_on_row,
    failure_disagrees_with_status, finish_run_needs_a_terminal_status, graph_not_usable,
    illegal_move, invalid_area_code, invalid_prefix, item_has_a_live_run, item_kind_is_held,
    item_not_in_project, lease_ttl_micros, legal_move, new_persona_refusal, new_skill_refusal,
    not_a_fanout_candidate, not_a_terminal_status, persona_is_bound, persona_patch_refusal,
    phase_name_refusal, prompt_template_key, prompt_template_refusal, queue_target_refusal,
    queue_token_refusal, references_no_row, requirement_batch_empty, requirement_child_area,
    requirement_refines_outside_reach, requirement_withdrawn, resolution_not_closable,
    row_names_another_phase, row_names_another_step, run_is_terminal, run_step_refusal,
    skill_body_refusal, skill_patch_refusal, skill_version_key, startable, step_is_not_promotable,
    summary_names_another_item, winner_is_not_settled, withdrawn_requirement_cited,
};
use htui_core::store::{
    body_agent_refs, body_persona_refs, default_edges_follow, edge_predicate,
    graph_body_graph_refs, graph_body_shape_refusal, graph_body_topology_refusal,
    graph_body_walk_refusal, graph_name_is_taken, override_outside_project, phase_name_is_taken,
    phase_position_is_taken, phase_row_refusal, subgraph_graph_is_override,
    subgraph_graph_out_of_scope, subgraph_scope_reaches, workspace_graph_is_held,
    workspace_graph_is_held_by_graph,
};
use htui_core::store::{
    bundle_part_never_attaches, bundle_part_never_deletes, bundle_part_never_edits,
};
use htui_core::store::{
    plan_admission_refusal, plan_not_proposed, plan_not_this_planners, planner_already_admitted,
    planner_not_running, step_slot_is_taken,
};
use htui_core::store::{
    plan_revision_taken, planner_not_in_run, project_slug_refusal, run_plan_refusal,
    scope_row_is_deleted_with_its_workspace, scope_row_joins_no_workspace, scope_row_slug_is_fixed,
    workspace_gone, workspace_has_live_run, workspace_has_stopped_run,
};
use serde_json::Value;
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use crate::error::map_sqlx;
use crate::pg::PgStore;
use crate::pg::read::{
    StepGraphRow, graph_body_on, graph_edges_on, phase_parts_on, phase_rows_on, step_graph_row_on,
};
use crate::pg::rows::{EnvPresetRow, KeyedBindingRow, McpServerRow, MemoryEntryRow, PersonaRow};
use htui_core::model::{
    CAPTURE_KEY, MEMORY_RUN_WRITE_CAP, MemoryEvidence, MemoryRevalidation, MemorySource,
    NewRunMemory, REVALIDATE_KEY, RunMemoryWrite,
};
use htui_core::store::traits::{
    MEMORY_ENTRY_HAS_NO_PIN, MEMORY_ENTRY_NOT_ACTIVE, MEMORY_ENTRY_NOT_SUSPECT,
    MEMORY_ENTRY_TRUSTED, MEMORY_EVIDENCE_OUTSIDE_THE_RUN, MEMORY_FACTS_PERSON_ONLY,
    MEMORY_NEEDS_A_CAPTURE_STEP, MEMORY_NEEDS_A_REVALIDATE_STEP, MEMORY_NOT_AUTO_RETIRABLE,
    MEMORY_NOT_MODEL_RETIRABLE, MEMORY_PIN_OUTSIDE_THE_PROJECT, MEMORY_PIN_REFUSED,
    MEMORY_SUPERSEDE_MOVED, memory_auto_retirable, memory_fact_keys, memory_model_retirable,
    memory_pin_commit, memory_pin_is_well_formed, memory_stamp_unknown, run_memory_carried_stamps,
    run_memory_held_by_a_person, run_memory_stamps,
};
use htui_core::store::traits::{
    files_changed_negative, new_repo_refusal, no_folder_copy, repo_archived, repo_in_use,
    repo_patch_refusal, step_has_trees, successor_not_live,
};

/// The existence check the two batch upserts shared, on **their own transaction** (MOD-4 T2); since
/// MOD-41 plan D1 they run [`step_fence`] instead, and this serves `record_command_run`,
/// `interrupt_step`, `close_out` and [`fenced_or_missing`].
///
/// `run_step_tree` and `run_step_commit` both hang off `run_step` by a foreign key, so an unknown
/// step would already be a `23503` - but that is [`StoreError::Constraint`] where the contract says
/// [`StoreError::NotFound`], and an **empty** batch inserts nothing and so would raise nothing at
/// all. One `SELECT 1` inside the transaction answers both, and answers them the same way for a
/// batch of zero rows as for a batch of ten.
async fn step_exists(conn: &mut PgConnection, step: StepId) -> Result<()> {
    sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
        .fetch_optional(conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run_step",
            id: step.to_string(),
        })?;
    Ok(())
}

/// MOD-77 plan D1: the lock [`step_fence`] takes on the step's row. The run's is always
/// `FOR SHARE`, and is always taken **after** the step's.
///
/// `FOR KEY SHARE` (review L1) is the lock an insert's foreign key takes on the step anyway. It
/// still conflicts with a park's `FOR UPDATE OF s`, so the writer queues at the step before it
/// touches the run (the step → run order), and it does not conflict with `FOR NO KEY UPDATE`, so a
/// reader-inserter does not serialise behind the step's own usage, settle and transition writes.
/// [`step_scope`] keeps MOD-11's `FOR SHARE OF s, r`: it is out of MOD-77's scope, and the
/// stronger step lock changes no lock order, only how much it waits.
#[derive(Clone, Copy, Debug)]
enum StepLock {
    /// `FOR KEY SHARE OF s FOR SHARE OF r`: the caller reads the step and inserts rows whose
    /// foreign key names it, and never updates it (`record_commits`, [`fenced_miss`]).
    KeyShare,
    /// `FOR NO KEY UPDATE OF s FOR SHARE OF r`: the caller goes on to `UPDATE run_step`
    /// (`upsert_step_tree`'s `isolation_path`), so it takes the update lock up front. A share
    /// lock upgraded later would deadlock two such writers of one step against each other.
    Update,
}

/// MOD-41 plan D1: `step` exists and its run carries `fence`'s lease, read under row locks on the
/// step and then the run, inside the caller's transaction, so an adoption cannot commit between
/// this check and the batch's writes. [`StoreError::NotFound`] first, then
/// [`StoreError::Fenced`]: `append_events`' order. The fenced twin of [`step_exists`], for
/// `upsert_step_tree`, `record_commits` and [`fenced_miss`]; `close_out` keeps the unfenced
/// check (blueprint B-1).
///
/// MOD-77 plan D1: the step is locked **before** the run, `park_step`'s `FOR UPDATE OF s, r`
/// order. MOD-41 locked the run alone (`FOR SHARE OF r`) and left the step to the writes that
/// follow: an insert's foreign key takes `FOR KEY SHARE` on it, and `upsert_step_tree`'s
/// `UPDATE run_step` a row lock. Against a park that held the step and waited for the run, that
/// closed a cycle and Postgres aborted one side (`40P01`). Holding the step first makes
/// whichever of the two reaches it first run to its commit. The clause order is load-bearing:
/// Postgres locks a joined row in the order the locking clauses are written. `lock` chooses the
/// step's mode ([`StepLock`]); `pg_criteria.rs`'s `upsert_step_tree_takes_the_step_first` and
/// `record_commits_takes_the_step_first` pin the order.
async fn step_fence(
    conn: &mut PgConnection,
    step: StepId,
    fence: StepFence,
    lock: StepLock,
) -> Result<()> {
    // Two statements, not one with a spliced clause: `query_scalar!` needs literal SQL.
    let owner = match lock {
        StepLock::KeyShare => {
            sqlx::query_scalar!(
                r#"SELECT r.lease_owner AS "lease_owner?"
                     FROM run_step s JOIN run r ON r.id = s.run_id
                    WHERE s.id = $1
                      FOR KEY SHARE OF s FOR SHARE OF r"#,
                step.as_uuid(),
            )
            .fetch_optional(conn)
            .await
        }
        StepLock::Update => {
            sqlx::query_scalar!(
                r#"SELECT r.lease_owner AS "lease_owner?"
                     FROM run_step s JOIN run r ON r.id = s.run_id
                    WHERE s.id = $1
                      FOR NO KEY UPDATE OF s FOR SHARE OF r"#,
                step.as_uuid(),
            )
            .fetch_optional(conn)
            .await
        }
    }
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run_step",
        id: step.to_string(),
    })?;
    if owner == fence.owner() {
        Ok(())
    } else {
        Err(StoreError::Fenced { step })
    }
}

/// MOD-132 M2 P5: the fence of a `run_collect` write, in one transaction with the write. The run
/// is read `FOR SHARE` (`insert_run_plan`'s statement, so an adoption cannot commit between the
/// check and the write); [`StoreError::NotFound`] for an unknown run, and on another owner's lease
/// [`StoreError::Fenced`] naming the run's `key` stage row, or the nil step when it has none
/// (MemStore's `stage_step_or_nil`).
async fn collect_fence(
    conn: &mut PgConnection,
    fence: StepFence,
    run: RunId,
    key: &str,
) -> Result<()> {
    let owner = sqlx::query_scalar!(
        r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run",
        id: run.to_string(),
    })?;
    if owner == fence.owner() {
        return Ok(());
    }
    let step = sqlx::query_scalar!(
        r#"SELECT id AS "id: StepId" FROM run_step
            WHERE run_id = $1 AND role = 'stage' AND node_key = $2
            ORDER BY attempt DESC, id
            LIMIT 1"#,
        run.as_uuid(),
        key,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .unwrap_or_else(|| StepId::from_uuid(Uuid::nil()));
    Err(StoreError::Fenced { step })
}

/// A `run_collect` row as Postgres answers it, `consent` still JSON.
struct RunCollectRow {
    run_id: RunId,
    repo_id: RepoId,
    target_dir: String,
    run_branch: String,
    base: String,
    local_branch: String,
    state: CollectState,
    tip: Option<String>,
    rewritten_from: Option<String>,
    local_tip: Option<String>,
    config_paths: Vec<String>,
    refusal: Option<String>,
    consent: Option<Value>,
    requested_by: Option<UserId>,
    requested_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
}

impl RunCollectRow {
    /// The model row, its consent decoded.
    fn into_model(self) -> Result<RunCollect> {
        let consent = self
            .consent
            .map(serde_json::from_value::<CollectConsent>)
            .transpose()
            .map_err(|error| {
                StoreError::Backend(format!(
                    "run_collect.consent of ({}, {}) does not decode: {error}",
                    self.run_id, self.repo_id
                ))
            })?;
        Ok(RunCollect {
            run_id: self.run_id,
            repo_id: self.repo_id,
            target_dir: self.target_dir,
            run_branch: self.run_branch,
            base: self.base,
            local_branch: self.local_branch,
            state: self.state,
            tip: self.tip,
            rewritten_from: self.rewritten_from,
            local_tip: self.local_tip,
            config_paths: self.config_paths,
            refusal: self.refusal,
            consent,
            requested_by: self.requested_by,
            requested_at: self.requested_at,
            updated_at: self.updated_at,
        })
    }
}

/// MOD-147 D3: whether `to` is reachable from an item of `project`: `to` is in `project`, or in
/// the scope row or a member of a workspace holding `project` (its memberships, plus its owner
/// workspace when `project` is itself a scope row). A snapshot read: membership racing the link
/// is not locked, a link not being structural. [`StoreError::NotFound`] when `to` does not exist.
/// `propose_link` measures from the step's project, `close_out` (MOD-150 M2 D2) from the closing
/// item's. The SQL is the text `propose_link` held inline, indentation included, so its `.sqlx`
/// entry is unchanged; so are [`live_other_link`]'s and [`upsert_link`]'s.
async fn link_reaches(conn: &mut PgConnection, to: ItemId, project: ProjectId) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
            SELECT (i.project_id = $2
                    OR EXISTS (
                         SELECT 1 FROM workspace w
                          WHERE (w.id IN (SELECT wp.workspace_id FROM workspace_project wp
                                           WHERE wp.project_id = $2)
                                 OR w.id = (SELECT p.owner_workspace_id FROM project p
                                             WHERE p.id = $2))
                            AND (w.id = (SELECT t.owner_workspace_id FROM project t
                                          WHERE t.id = i.project_id)
                                 OR EXISTS (SELECT 1 FROM workspace_project m
                                             WHERE m.workspace_id = w.id
                                               AND m.project_id = i.project_id))))
                   AS "reachable!"
              FROM item i
             WHERE i.id = $1
            "#,
        to.as_uuid(),
        project.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "item",
        id: to.to_string(),
    })
}

/// MOD-150 M3 D5: [`link_reaches`] measured on projects: whether a document of `target` is within
/// the reach of a step of `project`. The SQL is `link_reaches`' text with the `item i` join
/// replaced by the `target` parameter; `link_reaches` itself is unchanged, so its `.sqlx` entry
/// keeps its hash.
async fn project_reaches(
    conn: &mut PgConnection,
    target: ProjectId,
    project: ProjectId,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
            SELECT ($1::uuid = $2::uuid
                    OR EXISTS (
                         SELECT 1 FROM workspace w
                          WHERE (w.id IN (SELECT wp.workspace_id FROM workspace_project wp
                                           WHERE wp.project_id = $2)
                                 OR w.id = (SELECT p.owner_workspace_id FROM project p
                                             WHERE p.id = $2))
                            AND (w.id = (SELECT t.owner_workspace_id FROM project t
                                          WHERE t.id = $1)
                                 OR EXISTS (SELECT 1 FROM workspace_project m
                                             WHERE m.workspace_id = w.id
                                               AND m.project_id = $1))))
                   AS "reachable!"
            "#,
        target.as_uuid(),
        project.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M3 D3: whose documents a [`DocumentRef`] names: an item's (`item` set), or a
/// project's own (`item` `None`). `project` is the document rows' `project_id` either way.
#[derive(Debug, Clone, Copy)]
struct DocOwner {
    /// `document.project_id`.
    project: ProjectId,
    /// `document.item_id`.
    item: Option<ItemId>,
}

/// MOD-150 M3 D3, in the caller's transaction: `owner` as an item key first (`item_by_key`'s
/// rules: bare in `project`, a qualified key by its slug), else as an exact project slug (scope
/// rows included). `None` when it names neither; the callers answer that as
/// [`document_outside_reach`], so it reads as an owner outside the reach (R1 M1). A NUL names
/// nothing before a query sees it (Postgres would fail the parameter, `22021`).
async fn resolve_owner(
    conn: &mut PgConnection,
    project: ProjectId,
    owner: &str,
) -> Result<Option<DocOwner>> {
    if owner.contains('\0') {
        return Ok(None);
    }
    let item = match split_qualified(owner) {
        (None, key) => sqlx::query_scalar!(
            r#"SELECT id AS "id: ItemId" FROM item WHERE project_id = $1 AND key = $2"#,
            project.as_uuid(),
            key,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .map(|id| (id, project)),
        (Some(slug), key) => sqlx::query!(
            r#"
                SELECT i.id         AS "id: ItemId",
                       i.project_id AS "project_id: ProjectId"
                  FROM item i JOIN project p ON p.id = i.project_id
                 WHERE p.slug = $1 AND i.key = $2
                "#,
            slug,
            key,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .map(|row| (row.id, row.project_id)),
    };
    if let Some((item, project)) = item {
        return Ok(Some(DocOwner {
            project,
            item: Some(item),
        }));
    }
    Ok(sqlx::query_scalar!(
        r#"SELECT id AS "id: ProjectId" FROM project WHERE slug = $1"#,
        owner,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .map(|project| DocOwner {
        project,
        item: None,
    }))
}

/// MOD-150 M3 D3, in the caller's transaction so "latest" is read at write time: `owner`'s
/// document of `to.kind`, the named version or the latest. `NotFound { entity: "document" }`
/// when it has none, a kind holding a NUL included; asked only once the owner is in reach.
async fn resolve_document(
    conn: &mut PgConnection,
    owner: DocOwner,
    to: &DocumentRef,
) -> Result<DocumentId> {
    let missing = || StoreError::NotFound {
        entity: "document",
        id: document_ref_label(to),
    };
    if to.kind.contains('\0') {
        return Err(missing());
    }
    let owner_project = owner.item.is_none().then_some(owner.project);
    let row = sqlx::query!(
        r#"
        SELECT id         AS "id: DocumentId",
               project_id AS "project_id: ProjectId",
               item_id    AS "item_id: ItemId"
          FROM document
         WHERE kind = $3
           AND (item_id = $2::uuid
                OR ($2::uuid IS NULL AND item_id IS NULL AND project_id = $1::uuid))
           AND ($4::int IS NULL OR version = $4::int)
         ORDER BY version DESC
         LIMIT 1
        "#,
        owner_project.map(ProjectId::as_uuid),
        owner.item.map(ItemId::as_uuid),
        to.kind,
        to.version,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(missing)?;
    Ok(row.id)
}

/// MOD-150 M3 D2: the read shape of the document `item_artifact_link` row `link` pins, the
/// latest version of its owner and kind read now.
async fn linked_document_of(
    conn: &mut PgConnection,
    link: ArtifactLinkId,
) -> Result<LinkedDocument> {
    sqlx::query_as!(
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
         WHERE l.id = $1
        "#,
        link.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M3 D4: [`WriteStore::propose_document_link`]'s refusals and upsert, in `conn`'s
/// transaction after `step_scope`: the owner and its reach (one answer for an owner that names
/// nothing, R1 M1), then the kind and version. Boxed by its caller for `propose_link`'s stack
/// reason.
async fn propose_document_link_in(
    conn: &mut PgConnection,
    scope: &StepScope,
    link: &ProposeDocumentLink,
) -> Result<DocumentLink> {
    let label = document_ref_label(&link.to);
    let owner = match resolve_owner(conn, scope.project, &link.to.owner).await? {
        Some(owner) if project_reaches(conn, owner.project, scope.project).await? => owner,
        _ => return Err(StoreError::Constraint(document_outside_reach(&label))),
    };
    let document = resolve_document(conn, owner, &link.to).await?;
    // D6: proposals and withdrawals from one item are serialised, so two versions proposed at
    // once cannot both pass the pin check (they differ in `to_document_id`, so the unique would
    // not stop the second). `claim_command`'s statement text, as `propose_link`'s locks.
    advisory_xact_lock(conn, format!("item_artifact_link:{}", link.from)).await?;
    let pinned = sqlx::query_scalar!(
        r#"
        SELECT d.version
          FROM item_artifact_link l
          JOIN document d ON d.id = l.to_document_id
         WHERE l.from_item_id = $1 AND l.kind = $2 AND l.deleted_at IS NULL
           AND d.project_id = $3 AND d.item_id IS NOT DISTINCT FROM $4::uuid AND d.kind = $5
           AND d.id <> $6
         ORDER BY d.version
         LIMIT 1
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        owner.project.as_uuid(),
        owner.item.map(ItemId::as_uuid),
        link.to.kind,
        document.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if let Some(pinned) = pinned {
        return Err(StoreError::Constraint(document_already_pinned(
            link.from, link.kind, pinned,
        )));
    }
    let row = sqlx::query_as!(
        ItemArtifactLink,
        r#"
        INSERT INTO item_artifact_link (from_item_id, kind, to_document_id, proposed_by_step_id)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT ON CONSTRAINT uq_item_artifact_link DO UPDATE
           SET proposed_by_step_id = CASE WHEN item_artifact_link.deleted_at IS NULL
                                          THEN item_artifact_link.proposed_by_step_id
                                          ELSE EXCLUDED.proposed_by_step_id END,
               deleted_at          = NULL
        RETURNING id                  AS "id: ArtifactLinkId",
                  from_item_id        AS "from_item_id: ItemId",
                  kind                AS "kind: ArtifactLinkKind",
                  to_document_id      AS "to_document_id: DocumentId",
                  to_attachment_id,
                  proposed_by_step_id AS "proposed_by_step_id: StepId",
                  created_at,
                  updated_at,
                  deleted_at
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        document.as_uuid(),
        link.step.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let document = linked_document_of(conn, row.id).await?;
    Ok(DocumentLink {
        link: row,
        document,
    })
}

/// MOD-150 M3 D4: [`WriteStore::withdraw_document_link`] after `step_scope`, in `conn`'s
/// transaction: the owner only (no reach check, as in `withdraw_link`; neither the kind nor the
/// version is resolved, so one that does not exist is no live link, R1 M1). Boxed by its caller,
/// as [`propose_document_link_in`] is.
async fn withdraw_document_link_in(
    conn: &mut PgConnection,
    scope: &StepScope,
    link: &WithdrawDocumentLink,
) -> Result<DocumentLink> {
    let label = document_ref_label(&link.to);
    let Some(owner) = resolve_owner(conn, scope.project, &link.to.owner).await? else {
        return Err(StoreError::Constraint(document_outside_reach(&label)));
    };
    let no_live_link = || StoreError::NotFound {
        entity: "item_artifact_link",
        id: label.clone(),
    };
    if link.to.kind.contains('\0') {
        // No kind holds one, and Postgres would fail the parameter (`22021`).
        return Err(no_live_link());
    }
    advisory_xact_lock(conn, format!("item_artifact_link:{}", link.from)).await?;
    // At most one live link of this kind to the owner's kind: the single pin (D4).
    let live = sqlx::query!(
        r#"
        SELECT l.id      AS "id: ArtifactLinkId",
               d.version,
               EXISTS (SELECT 1 FROM run_step s
                        WHERE s.id = l.proposed_by_step_id AND s.run_id = $6) AS "ours!"
          FROM item_artifact_link l
          JOIN document d ON d.id = l.to_document_id
         WHERE l.from_item_id = $1 AND l.kind = $2 AND l.deleted_at IS NULL
           AND d.project_id = $3 AND d.item_id IS NOT DISTINCT FROM $4::uuid AND d.kind = $5
         ORDER BY d.version
         LIMIT 1
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        owner.project.as_uuid(),
        owner.item.map(ItemId::as_uuid),
        link.to.kind,
        scope.run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let Some(live) = live.filter(|live| link.to.version.is_none_or(|v| v == live.version)) else {
        return Err(no_live_link());
    };
    if !live.ours {
        return Err(StoreError::Constraint(link_not_proposed_by_run(&label)));
    }
    let row = sqlx::query_as!(
        ItemArtifactLink,
        r#"
        UPDATE item_artifact_link SET deleted_at = clock_timestamp()
         WHERE id = $1
        RETURNING id                  AS "id: ArtifactLinkId",
                  from_item_id        AS "from_item_id: ItemId",
                  kind                AS "kind: ArtifactLinkKind",
                  to_document_id      AS "to_document_id: DocumentId",
                  to_attachment_id,
                  proposed_by_step_id AS "proposed_by_step_id: StepId",
                  created_at,
                  updated_at,
                  deleted_at
        "#,
        live.id.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let document = linked_document_of(conn, row.id).await?;
    Ok(DocumentLink {
        link: row,
        document,
    })
}

/// MOD-150 M2 review L1: `FOR KEY SHARE` on the item `id` names, the lock its link insert's
/// foreign key takes anyway, taken early so `close_out` holds its two item rows in id order. A
/// missing row locks nothing and answers nothing here: `close_out_link` refuses it at its place
/// in D2's order.
pub(super) async fn key_share_item(conn: &mut PgConnection, id: ItemId) -> Result<()> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "one!" FROM item WHERE id = $1 FOR KEY SHARE"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-128 M1 plan D7: the entry whose `bundle_part` owns `server`, and the server's name, if
/// one does. A link is only ever made with its row and the row goes only with its link, so a
/// read outside the caller's transaction cannot miss an owner.
async fn bundle_owner(
    pool: &sqlx::PgPool,
    server: McpServerId,
) -> Result<Option<(String, String)>> {
    let owner = sqlx::query!(
        "SELECT p.entry, s.name FROM bundle_part p \
           JOIN mcp_server s ON s.id = p.mcp_server_id \
          WHERE p.mcp_server_id = $1",
        server.as_uuid(),
    )
    .fetch_optional(pool)
    .await
    .map_err(map_sqlx)?;
    Ok(owner.map(|row| (row.entry, row.name)))
}

/// Whether `err` is `fk_bundle_part_server`'s `ON DELETE RESTRICT` (Postgres 18 answers `23001`).
fn is_owned_restrict(err: &sqlx::Error) -> bool {
    err.as_database_error().is_some_and(|db| {
        db.code().as_deref() == Some("23001") && db.constraint() == Some("fk_bundle_part_server")
    })
}

/// MOD-150 D3: the transaction-scoped advisory lock on `key`. This is `claim_command`'s statement
/// text verbatim, so it reuses that query's `.sqlx` entry.
pub(super) async fn advisory_xact_lock(conn: &mut PgConnection, key: String) -> Result<()> {
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", key)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-150 D4: the `to` of `from`'s live `kind` link other than `to`, if any (the least, should
/// a backstop-skipping writer have left two).
async fn live_other_link(
    conn: &mut PgConnection,
    from: ItemId,
    kind: LinkKind,
    to: ItemId,
) -> Result<Option<ItemId>> {
    sqlx::query_scalar!(
        r#"
                SELECT to_item_id AS "to_item_id: ItemId"
                  FROM item_link
                 WHERE from_item_id = $1 AND kind = $2 AND to_item_id <> $3
                   AND deleted_at IS NULL
                 ORDER BY to_item_id
                 LIMIT 1
                "#,
        from.as_uuid(),
        kind.as_str(),
        to.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// D13, B-6's upsert on the primary key `(from, to, kind)`: a new row is `proposer`'s, a live
/// row keeps its proposer, a tombstone revives as `proposer`'s. `None` is a person (MOD-150 M2
/// D3). `updated_at` is the `BEFORE UPDATE` trigger's.
pub(super) async fn upsert_link(
    conn: &mut PgConnection,
    from: ItemId,
    to: ItemId,
    kind: LinkKind,
    proposer: Option<StepId>,
) -> Result<ItemLink> {
    sqlx::query_as!(
        ItemLink,
        r#"
            INSERT INTO item_link (from_item_id, to_item_id, kind, proposed_by_step_id)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (from_item_id, to_item_id, kind) DO UPDATE
               SET proposed_by_step_id = CASE WHEN item_link.deleted_at IS NULL
                                              THEN item_link.proposed_by_step_id
                                              ELSE EXCLUDED.proposed_by_step_id END,
                   deleted_at          = NULL
            RETURNING from_item_id        AS "from_item_id: ItemId",
                      to_item_id          AS "to_item_id: ItemId",
                      kind                AS "kind: LinkKind",
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
        from.as_uuid(),
        to.as_uuid(),
        kind.as_str(),
        proposer.map(StepId::as_uuid),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M2 D2: close-out's link rule, decided before any write, in the closing item's
/// transaction (its row locked, and for a named `duplicate` the item's `duplicates` advisory
/// lock already held). Answers the link a named item makes (`item -duplicates-> named`,
/// `named -supersedes-> item`), or `None` when no name was given and the live link the
/// resolution needs is there. That link's row is then held `FOR SHARE` to the commit (review
/// M1): a step of a finished run can still withdraw it (the unleased fence), and its `UPDATE`
/// now waits for the close-out to commit, so the item never closes on a link withdrawn under
/// it. One live row is enough to hold (`LIMIT 1`): the rule needs one. Under READ COMMITTED a
/// row whose withdrawal commits while the lock waits is skipped and the next one locked.
async fn close_out_link(
    conn: &mut PgConnection,
    item: ItemId,
    project: ProjectId,
    resolution: Resolution,
    names: Option<ItemId>,
) -> Result<Option<(ItemId, ItemId, LinkKind)>> {
    let kind = match resolution {
        Resolution::Duplicate => LinkKind::Duplicates,
        Resolution::Superseded => LinkKind::Supersedes,
        _ => {
            return match names {
                Some(_) => Err(StoreError::Constraint(close_out_names_no_link(resolution))),
                None => Ok(None),
            };
        }
    };
    let Some(named) = names else {
        let live = if kind == LinkKind::Duplicates {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM item_link
                    WHERE from_item_id = $1 AND kind = 'duplicates' AND deleted_at IS NULL
                    LIMIT 1
                      FOR SHARE"#,
                item.as_uuid(),
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sqlx)?
        } else {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM item_link
                    WHERE to_item_id = $1 AND kind = 'supersedes' AND deleted_at IS NULL
                    LIMIT 1
                      FOR SHARE"#,
                item.as_uuid(),
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sqlx)?
        };
        return if live.is_some() {
            Ok(None)
        } else {
            Err(StoreError::Constraint(close_out_needs_a_link(
                item, resolution,
            )))
        };
    };
    if named == item {
        return Err(StoreError::Constraint(self_link(item)));
    }
    if !link_reaches(&mut *conn, named, project).await? {
        return Err(StoreError::Constraint(link_outside_reach(named)));
    }
    if kind == LinkKind::Supersedes {
        // Multi-valued and backed by no partial unique: a live `supersedes` from another item
        // refuses nothing, and a concurrent identical insert meets the primary-key upsert.
        return Ok(Some((named, item, kind)));
    }
    if let Some(current) = live_other_link(&mut *conn, item, kind, named).await? {
        return Err(StoreError::Constraint(second_canonical(item, current)));
    }
    Ok(Some((item, named, kind)))
}

/// MOD-11 F-21: what [`step_scope`] answers — the step's run, its item (`None` for a chat run)
/// and its project.
pub(super) struct StepScope {
    /// `run.id`.
    pub(super) run: RunId,
    /// `run.item_id`.
    pub(super) item: Option<ItemId>,
    /// `run.project_id`.
    pub(super) project: ProjectId,
}

/// MOD-11 F-21: [`step_fence`] that also answers the run's id, item and project, read in the
/// caller's transaction. [`StoreError::NotFound`] first, then [`StoreError::Fenced`]:
/// `step_fence`'s order.
///
/// It locks the **step** as well as the run (`FOR SHARE OF s, r`, the order of `park_step`'s
/// `FOR UPDATE OF s, r`, which [`step_fence`] has taken too since MOD-77). The writes that follow
/// insert a row whose foreign key takes `FOR KEY SHARE` on the step; with the run alone held, a
/// park that had locked the step and was waiting for the run made that key lock wait on the park,
/// and the two deadlocked (`40P01`, round 0 of
/// `pg_criteria.rs::a_step_document_racing_a_park_never_deadlocks`). Holding the step first
/// makes whichever of the two reaches it first run to its commit.
pub(super) async fn step_scope(
    conn: &mut PgConnection,
    step: StepId,
    fence: StepFence,
) -> Result<StepScope> {
    let row = sqlx::query!(
        r#"SELECT r.id          AS "run_id: RunId",
                  r.item_id     AS "item_id: ItemId",
                  r.project_id  AS "project_id: ProjectId",
                  r.lease_owner AS "lease_owner?"
             FROM run_step s JOIN run r ON r.id = s.run_id
            WHERE s.id = $1
              FOR SHARE OF s, r"#,
        step.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run_step",
        id: step.to_string(),
    })?;
    if row.lease_owner != fence.owner() {
        return Err(StoreError::Fenced { step });
    }
    Ok(StepScope {
        run: row.run_id,
        item: row.item_id,
        project: row.project_id,
    })
}

/// MOD-40 plan D1: why a fenced `UPDATE` of `step` matched no row. [`StoreError::NotFound`] when
/// the step does not exist, else [`StoreError::Fenced`]: `step_exists`' follow-up read on a miss,
/// `interrupt_step`'s shape.
///
/// Its callers box it: it is the rare branch, and inline it would add an acquire and a query to
/// every settle's future, which the engine nests deep enough that a debug build's worker stack
/// overflows (`htui/tests/runs_pg.rs`).
async fn fenced_or_missing(pool: &sqlx::PgPool, step: StepId) -> StoreError {
    let exists = async {
        let mut conn = pool.acquire().await.map_err(map_sqlx)?;
        step_exists(&mut conn, step).await
    };
    match exists.await {
        Ok(()) => StoreError::Fenced { step },
        Err(err) => err,
    }
}

/// MOD-37 R-5: why a fenced compare-and-set of `step` matched no row. [`step_fence`] answers
/// [`StoreError::NotFound`] and then [`StoreError::Fenced`]; a step that passes both is simply not
/// at the status the write wanted, `Ok(false)`. Boxed by its callers for [`fenced_or_missing`]'s
/// stack reason.
///
/// [`StepLock::KeyShare`] (MOD-77 plan D1, review L1): it runs on a pooled connection outside any
/// transaction, so the lock lasts one statement and only makes this read wait for a park holding
/// the step or a lease writer holding its run; no `UPDATE` follows that would need the step's
/// update lock.
async fn fenced_miss(pool: &sqlx::PgPool, step: StepId, fence: StepFence) -> Result<bool> {
    let mut conn = pool.acquire().await.map_err(map_sqlx)?;
    step_fence(&mut conn, step, fence, StepLock::KeyShare).await?;
    Ok(false)
}

/// The `document` insert [`WriteStore::write_document`] and [`WriteStore::close_out`] share, on
/// **their own transaction** and under a lock the caller has already taken on the item (MOD-4 T2).
///
/// The version is allocated by the statement itself - `COALESCE(MAX(version), 0) + 1` over the
/// `(item, kind)` the row is about to join - so the read and the write are one snapshot. What makes
/// that safe against a second writer is the caller's `SELECT ... FOR UPDATE` on the **item**: the
/// row the second writer would have to wait for does not exist in `document` yet, so the parent is
/// the only row both are guaranteed to contend on.
///
/// `close_out` cannot call [`WriteStore::write_document`] for this, because that method opens a
/// transaction of its own and close-out's three effects are one (the same reason `seed_project`
/// does not reuse `create_step_graph`).
///
/// # Errors
///
/// [`StoreError::Constraint`] on a duplicate id (`23505`) or a `created_by` /
/// `produced_by_step_id` that names no row (`23503`); the item's own key cannot fail here, because
/// the caller has just read the row.
async fn insert_document(conn: &mut PgConnection, new: NewDocument) -> Result<Document> {
    sqlx::query_as!(
        Document,
        r#"
        INSERT INTO document (id, project_id, item_id, kind, version, title, body,
                              produced_by_step_id, created_by, created_at)
        SELECT $1, (SELECT project_id FROM item WHERE id = $2), $2, $3,
               COALESCE(MAX(version), 0) + 1, $4, $5, $6, $7, $8
          FROM document WHERE item_id = $2 AND kind = $3
        RETURNING id                  AS "id: htui_core::model::DocumentId",
                  item_id             AS "item_id!: ItemId",
                  kind,
                  version,
                  title,
                  body,
                  produced_by_step_id AS "produced_by_step_id: StepId",
                  created_by          AS "created_by: UserId",
                  created_at
        "#,
        new.id.as_uuid(),
        new.item_id.as_uuid(),
        new.kind,
        new.title,
        new.body,
        new.produced_by_step_id.map(StepId::as_uuid),
        new.created_by.as_uuid(),
        new.created_at,
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}

/// A `count(*)` as the `u64` [`DeleteReach`] holds. Postgres counts as `bigint` and never
/// negative, so the `unwrap_or` is unreachable rather than a policy.
fn rows(count: i64) -> u64 {
    u64::try_from(count).unwrap_or(0)
}

/// How many times the two delete paths re-run their whole transaction after a `40001` (or, since
/// MOD-122 M3 R1 L1, a `40P01`) before they give up and refuse (review M1).
///
/// Three rather than one because a retry is cheap — the transaction holds no lock it has not just
/// taken — and rather than unbounded because a project under a steady stream of writes would
/// otherwise never return.
const DELETE_ATTEMPTS: u32 = 3;

/// How many guard-then-holders passes `delete_persona` makes before it gives up (MOD-26 M2 R1
/// L-3, Deviation D-11): the holders only shrink under the persona's `FOR UPDATE`, so a real race
/// ends in a pass or two, and a third that still finds the guard fired over no nameable holder
/// is answered as a backend error rather than looped on.
const DELETE_PERSONA_PASSES: u32 = 3;

/// How many times `close_out_accepted` runs its whole transaction when its item lock is chosen as
/// a deadlock's victim (`40P01`, or a `40001`) before it answers the driver's error (MOD-135 R2a).
///
/// R1a share-locks the accepted requirements before the item, so a close-out can hold a
/// requirement while it waits on an item a `delete_project` holds (`lock_activity_sources`), and
/// the delete's cascade then waits on that requirement. Postgres aborts the close-out, the waiter
/// of longest standing; nothing is written before its commit, so the next attempt is safe, and it
/// waits for the delete and finds the item gone. Three for [`DELETE_ATTEMPTS`]'s reasons: a cycle
/// needs a writer that already holds the item, and a steady stream of them must not hang the
/// close-out.
pub(super) const CLOSE_OUT_ATTEMPTS: u32 = 3;

/// Opens a transaction at `REPEATABLE READ`, which is where the two delete paths count (review M1).
///
/// `READ COMMITTED` gives every statement its own snapshot, so a `count(*)` and a `DELETE` in one
/// transaction are still two views of the table: a child row committed between them is cascaded
/// away uncounted. At `REPEATABLE READ` the whole transaction reads one snapshot **and** the
/// cascade's own referential-integrity queries run with a crosscheck against it, so such a row
/// raises `40001` instead of vanishing silently — which is what makes PRD D13's "the counts shown
/// match what the cascade removes" a property of the code rather than of the timing.
///
/// `SET TRANSACTION` must be the transaction's first statement, which is why this is a helper
/// rather than a line in each caller.
async fn begin_repeatable_read(
    pool: &sqlx::PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>> {
    let mut tx = pool.begin().await.map_err(map_sqlx)?;
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    Ok(tx)
}

/// Whether a driver error is `40001`, *serialization failure*, or `40P01`, *deadlock detected*:
/// the outcomes [`DELETE_ATTEMPTS`] retries. A deadlock aborts the whole transaction, and the
/// delete paths count and delete in one, so a repeat is as safe as after a `40001` (MOD-122 M3
/// review R1 L1: [`lock_activity_sources`] takes its rows in one order, but a transition that
/// locks two rows of one table in another order can still close a cycle with it).
///
/// Not folded into [`map_sqlx`], which would turn a retryable answer into the same
/// [`StoreError::Backend`] every other class-`40` failure gets: only the two delete paths open a
/// transaction that can raise it, and only they know the work is safe to repeat.
fn is_serialization_failure(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db) if db.code().is_some_and(|code| code == "40001" || code == "40P01")
    )
}

// ------------------------------------------------------------------------------------------------
// MOD-163 helpers (plan D4, D6; blueprint T3.4).
// ------------------------------------------------------------------------------------------------

/// What an amend, a retire, a supersede's first half or a MOD-166 freshness verb writes (plan
/// D6, MOD-166 D4); `None` leaves a column.
struct MemoryEdit {
    kind: Option<MemoryKind>,
    subject: Option<String>,
    body: Option<String>,
    state: Option<MemoryState>,
    superseded_by: Option<MemoryEntryId>,
    /// `confirmed_at = now()`: an amend and a re-confirm (plan D3, MOD-166 D4).
    restamp: bool,
    /// `person_touched = true`: a person's re-confirm or trust mark, or their amend of a run's
    /// entry (MOD-166 D3, review L5).
    touch: MemoryTouch,
    /// MOD-166 D4: the suspicion to set (`Some(None)` clears it), if any.
    suspect: Option<Option<(SuspectReason, DateTime<Utc>)>>,
    /// MOD-166 D4: `trusted` to set, if any.
    trusted: Option<bool>,
    /// MOD-166 M2 D4: the entry's `suspect_note` after the edit; every revise but a model's
    /// decline leaves `None`, which clears it.
    suspect_note: Option<String>,
    /// MOD-166 D4: the pin's new commit and box, if any; the entry must be pinned.
    pin_commit: Option<(String, Option<BoxId>)>,
    /// MOD-166 M3 D3: the pin that replaces the entry's (`Some(None)` clears it), if any.
    set_pin: Option<Option<MemoryPin>>,
    /// MOD-166 D4: re-stamp the requirement stamps from the rows (a re-confirm).
    restamp_requirements: bool,
    /// MOD-166 M3 D3: the stamps (a JSONB array) that replace the entry's, if any.
    set_stamps: Option<Value>,
    /// MOD-166 D4, D5: set the usage baseline to the counters (an amend and a re-confirm: the
    /// text changed, or a person vouched for it).
    rebaseline: bool,
    /// MOD-166 D4: what the verb requires of the locked head after the compare-and-set.
    gate: MemoryGate,
    /// The revision's author: `None` only on the freshness sweep's revisions (MOD-166 Q1).
    author_id: Option<UserId>,
    box_id: Option<BoxId>,
    reason: &'static str,
}

/// MOD-166 D3: which entries a writer marks `person_touched` (`MemStore`'s twin).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MemoryTouch {
    /// None (the sweep's writers, retire, supersede).
    Never,
    /// A run's entry only (an amend: a person's entry is the person's whatever the mark says,
    /// review L5).
    RunEntry,
    /// Any entry (a re-confirm, a trust mark).
    Always,
}

/// MOD-166 D4: what a memory writer requires of the live head, after the compare-and-set
/// (`MemStore`'s twin, so both stores refuse alike).
#[derive(Clone, Copy)]
enum MemoryGate {
    /// Any live entry.
    Live,
    /// An `active` entry (the sweep's pin and requirement flags).
    Active,
    /// An `active` entry no person trusted (the sweep's usage flag, review L7).
    ActiveUntrusted,
    /// A `suspect` entry (a model's decline).
    Suspect,
    /// A `suspect` entry [`memory_model_retirable`] (a model's retire).
    SuspectModelRetirable,
    /// [`memory_auto_retirable`] at `at` after `period` (the sweep's auto-retire).
    AutoRetirable {
        period: TimeDelta,
        at: DateTime<Utc>,
    },
}

impl MemoryEdit {
    /// Every column left alone under a live gate; each writer overrides what it moves.
    const fn untouched(reason: &'static str) -> Self {
        Self {
            kind: None,
            subject: None,
            body: None,
            state: None,
            superseded_by: None,
            restamp: false,
            touch: MemoryTouch::Never,
            suspect: None,
            trusted: None,
            suspect_note: None,
            pin_commit: None,
            set_pin: None,
            restamp_requirements: false,
            set_stamps: None,
            rebaseline: false,
            gate: MemoryGate::Live,
            author_id: None,
            box_id: None,
            reason,
        }
    }

    /// The old half of a supersede (plan D6), by `author_id` on `box_id`.
    fn superseded_by(new: MemoryEntryId, author_id: UserId, box_id: Option<BoxId>) -> Self {
        Self {
            state: Some(MemoryState::Superseded),
            superseded_by: Some(new),
            author_id: Some(author_id),
            box_id,
            ..Self::untouched("superseded")
        }
    }

    /// The refusal [`MemoryEdit::gate`] and a pin move add on `head` (MOD-166 D4), in
    /// `MemStore`'s order: the gate, then a pin to move on an unpinned entry.
    fn refusal(&self, head: &MemoryEntry) -> Option<&'static str> {
        match self.gate {
            MemoryGate::Active | MemoryGate::ActiveUntrusted
                if head.state != MemoryState::Active =>
            {
                return Some(MEMORY_ENTRY_NOT_ACTIVE);
            }
            MemoryGate::ActiveUntrusted if head.freshness.trusted => {
                return Some(MEMORY_ENTRY_TRUSTED);
            }
            MemoryGate::Suspect | MemoryGate::SuspectModelRetirable
                if head.state != MemoryState::Suspect =>
            {
                return Some(MEMORY_ENTRY_NOT_SUSPECT);
            }
            MemoryGate::SuspectModelRetirable if !memory_model_retirable(head) => {
                return Some(MEMORY_NOT_MODEL_RETIRABLE);
            }
            MemoryGate::AutoRetirable { period, at }
                if !memory_auto_retirable(head, period, at) =>
            {
                return Some(MEMORY_NOT_AUTO_RETIRABLE);
            }
            _ => {}
        }
        (self.pin_commit.is_some() && head.freshness.pin.is_none())
            .then_some(MEMORY_ENTRY_HAS_NO_PIN)
    }
}

/// The seam's first three decisions for an amend, a retire or a supersede, on the caller's
/// transaction: the row is locked `FOR UPDATE`, so nothing moves between them and the write.
///
/// NotFound (no such entry, or with `only_project` `Some`, an entry of another project, as if it
/// did not exist: MOD-166 M2 review R1a S1), then divergence (`Ok(Err((head, ancestor)))`: the
/// revision at `expected_version`; a token that names no revision is `NotFound { entity:
/// "memory_entry_revision" }`, as for `requirement_revision`), then a closed entry
/// ([`memory_entry_closed`]).
async fn memory_cas_head(
    conn: &mut PgConnection,
    id: MemoryEntryId,
    expected_version: i32,
    only_project: Option<ProjectId>,
) -> Result<core::result::Result<MemoryEntry, (MemoryEntry, MemoryRevision)>> {
    let Some(head) = sqlx::query_as!(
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
          FROM memory_entry WHERE id = $1 FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .map(MemoryEntry::from)
    .filter(|head| only_project.is_none_or(|project| head.project_id == project)) else {
        return Err(StoreError::NotFound {
            entity: "memory_entry",
            id: id.to_string(),
        });
    };

    if head.version != expected_version {
        let ancestor = sqlx::query_as!(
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
              FROM memory_entry_revision WHERE entry_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            expected_version,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "memory_entry_revision",
            id: format!("{id}@{expected_version}"),
        })?;
        return Ok(Err((head, ancestor)));
    }
    if !head.state.is_live() {
        return Err(StoreError::Constraint(memory_entry_closed(id, head.state)));
    }
    Ok(Ok(head))
}

/// One statement under [`memory_cas_head`]'s lock: the row moves to `version + 1` and the
/// revision at that version is written (`revise_requirement`'s `u`/`v` shape). `None` only if the
/// locked row is gone, which the lock rules out; the caller answers that as a backend fault.
async fn apply_memory_edit(
    conn: &mut PgConnection,
    id: MemoryEntryId,
    edit: MemoryEdit,
) -> core::result::Result<Option<MemoryEntry>, sqlx::Error> {
    let set_pin = edit.set_pin.as_ref().and_then(Option::as_ref);
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH u AS (
            UPDATE memory_entry SET
                kind          = COALESCE($2, kind),
                subject       = COALESCE($3, subject),
                body          = COALESCE($4, body),
                state         = COALESCE($5, state),
                superseded_by = COALESCE($6, superseded_by),
                confirmed_at  = CASE WHEN $7::boolean THEN now() ELSE confirmed_at END,
                person_touched = person_touched OR $11::boolean
                                 OR ($19::boolean AND source = 'run'),
                suspect_reason = CASE WHEN $12::boolean THEN $13::text ELSE suspect_reason END,
                suspect_since = CASE WHEN $12::boolean THEN $14::timestamptz
                                     ELSE suspect_since END,
                trusted       = COALESCE($15::boolean, trusted),
                pin_repo_id   = CASE WHEN $22::boolean THEN $23::uuid ELSE pin_repo_id END,
                pin_commit    = CASE WHEN $22::boolean THEN $24::text
                                     WHEN $16::text IS NOT NULL AND pin_commit IS NOT NULL
                                     THEN $16::text ELSE pin_commit END,
                pin_paths     = CASE WHEN $22::boolean THEN $25::text[] ELSE pin_paths END,
                pin_box_id    = CASE WHEN $22::boolean THEN $26::uuid
                                     WHEN $16::text IS NOT NULL AND pin_commit IS NOT NULL
                                     THEN $17::uuid ELSE pin_box_id END,
                requirement_stamps = CASE WHEN $18::boolean THEN COALESCE((
                    SELECT jsonb_agg(jsonb_build_object('requirement_id', r.id, 'key', r.key,
                                                        'version', r.version) ORDER BY s.ord)
                      FROM jsonb_array_elements(memory_entry.requirement_stamps)
                           WITH ORDINALITY AS s(stamp, ord)
                      JOIN requirement r ON r.id = (s.stamp->>'requirement_id')::uuid),
                    '[]'::jsonb)
                    WHEN $27::jsonb IS NOT NULL THEN $27::jsonb
                    ELSE requirement_stamps END,
                baseline_shown = CASE WHEN $20::boolean THEN shown_steps ELSE baseline_shown END,
                baseline_failed = CASE WHEN $20::boolean THEN shown_failed
                                       ELSE baseline_failed END,
                suspect_note  = $21::text,
                version       = version + 1
             WHERE id = $1
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $8, $9, $10 FROM u
            RETURNING entry_id
        )
        SELECT u.id            AS "id!: MemoryEntryId",
               u.project_id    AS "project_id!: ProjectId",
               u.kind          AS "kind!: MemoryKind",
               u.subject       AS "subject!",
               u.body          AS "body!",
               u.state         AS "state!: MemoryState",
               u.version       AS "version!",
               u.confirmed_at  AS "confirmed_at!",
               u.superseded_by AS "superseded_by: MemoryEntryId",
               u.created_by    AS "created_by!: UserId",
               u.created_at    AS "created_at!",
               u.updated_at    AS "updated_at!",
               u.source        AS "source!: MemorySource",
               u.run_id        AS "run_id: RunId",
               u.step_id       AS "step_id: StepId",
               u.item_id       AS "item_id: ItemId",
               u.agent_id      AS "agent_id: AgentId",
               u.model         AS "model",
               u.commit_hash   AS "commit_hash",
               u.evidence      AS "evidence: Json<MemoryEvidence>",
               u.shown_steps   AS "shown_steps!",
               u.shown_done    AS "shown_done!",
               u.shown_failed  AS "shown_failed!",
               u.trusted       AS "trusted!",
               u.person_touched AS "person_touched!",
               u.suspect_reason AS "suspect_reason?: SuspectReason",
               u.suspect_since AS "suspect_since?",
               u.suspect_note  AS "suspect_note?",
               u.pin_repo_id   AS "pin_repo_id?: RepoId",
               u.pin_commit    AS "pin_commit?",
               u.pin_paths     AS "pin_paths?",
               u.pin_box_id    AS "pin_box_id?: BoxId",
               u.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               u.baseline_shown AS "baseline_shown!",
               u.baseline_failed AS "baseline_failed!"
          FROM u, v
        "#,
        id.as_uuid(),
        edit.kind.map(MemoryKind::as_str),
        edit.subject,
        edit.body,
        edit.state.map(MemoryState::as_str),
        edit.superseded_by.map(MemoryEntryId::as_uuid),
        edit.restamp,
        edit.author_id.map(UserId::as_uuid),
        edit.box_id.map(BoxId::as_uuid),
        edit.reason,
        edit.touch == MemoryTouch::Always,
        edit.suspect.is_some(),
        edit.suspect.flatten().map(|(reason, _)| reason.as_str()),
        edit.suspect.flatten().map(|(_, since)| since),
        edit.trusted,
        edit.pin_commit.as_ref().map(|(commit, _)| commit.as_str()),
        edit.pin_commit
            .as_ref()
            .and_then(|(_, box_id)| *box_id)
            .map(BoxId::as_uuid),
        edit.restamp_requirements,
        edit.touch == MemoryTouch::RunEntry,
        edit.rebaseline,
        edit.suspect_note,
        edit.set_pin.is_some(),
        set_pin.and_then(|pin| pin.repo_id).map(RepoId::as_uuid),
        set_pin.map(|pin| pin.commit.as_str()),
        set_pin.map(|pin| pin.paths.as_slice()),
        set_pin.and_then(|pin| pin.box_id).map(BoxId::as_uuid),
        edit.set_stamps,
    )
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(MemoryEntry::from))
}

/// One statement: the row and its revision 1, `reason = 'created'` (`mint_requirement`'s shape).
/// `None` when there is no such project. Shared by create and supersede, so both run one
/// statement text.
async fn insert_memory_entry(
    conn: &mut PgConnection,
    project: ProjectId,
    new: &NewMemoryEntry,
) -> core::result::Result<Option<MemoryEntry>, sqlx::Error> {
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH p AS (SELECT id FROM project WHERE id = $1),
             e AS (
            INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source)
            SELECT $2, p.id, $3, $4, $5, $6, 'person' FROM p
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $6, $7, 'created' FROM e
            RETURNING entry_id
        )
        SELECT e.id            AS "id!: MemoryEntryId",
               e.project_id    AS "project_id!: ProjectId",
               e.kind          AS "kind!: MemoryKind",
               e.subject       AS "subject!",
               e.body          AS "body!",
               e.state         AS "state!: MemoryState",
               e.version       AS "version!",
               e.confirmed_at  AS "confirmed_at!",
               e.superseded_by AS "superseded_by: MemoryEntryId",
               e.created_by    AS "created_by!: UserId",
               e.created_at    AS "created_at!",
               e.updated_at    AS "updated_at!",
               e.source        AS "source!: MemorySource",
               e.run_id        AS "run_id: RunId",
               e.step_id       AS "step_id: StepId",
               e.item_id       AS "item_id: ItemId",
               e.agent_id      AS "agent_id: AgentId",
               e.model         AS "model",
               e.commit_hash   AS "commit_hash",
               e.evidence      AS "evidence: Json<MemoryEvidence>",
               e.shown_steps   AS "shown_steps!",
               e.shown_done    AS "shown_done!",
               e.shown_failed  AS "shown_failed!",
               e.trusted       AS "trusted!",
               e.person_touched AS "person_touched!",
               e.suspect_reason AS "suspect_reason?: SuspectReason",
               e.suspect_since AS "suspect_since?",
               e.suspect_note  AS "suspect_note?",
               e.pin_repo_id   AS "pin_repo_id?: RepoId",
               e.pin_commit    AS "pin_commit?",
               e.pin_paths     AS "pin_paths?",
               e.pin_box_id    AS "pin_box_id?: BoxId",
               e.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               e.baseline_shown AS "baseline_shown!",
               e.baseline_failed AS "baseline_failed!"
          FROM e, v
        "#,
        project.as_uuid(),
        new.id.as_uuid(),
        new.kind.as_str(),
        new.subject.as_str(),
        new.body.as_str(),
        new.created_by.as_uuid(),
        new.box_id.map(BoxId::as_uuid),
    )
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(MemoryEntry::from))
}

/// A memory write's refusal in `MemStore`'s sentences (`persona_name_taken`'s rule, plus one
/// read, blueprint P-4). Run it **after** the caller rolled back: the lookup goes through `pool`.
///
/// - `memory_entry_pkey` is the new entry's duplicate id: [`already_exists`]. So is
///   `chk_memory_entry_superseded_by` when a supersede names the old entry's own id as the new one.
/// - `uq_memory_entry_live_subject`'s `23505` names only the folded key, so the live holder of
///   `subject`'s fold in `project`, other than `except`, is read back and named
///   ([`memory_subject_taken`] with the holder's stored subject). If none is left (it was closed
///   in between), the raw refusal stands.
/// - Anything else goes through [`map_sqlx`].
async fn memory_write_refused(
    pool: &sqlx::PgPool,
    err: sqlx::Error,
    project: ProjectId,
    subject: &str,
    except: MemoryEntryId,
    new_id: Option<MemoryEntryId>,
) -> StoreError {
    let constraint = match &err {
        sqlx::Error::Database(db) => db.constraint().map(str::to_owned),
        _ => None,
    };
    match (constraint.as_deref(), new_id) {
        (Some("memory_entry_pkey"), Some(new_id)) => {
            StoreError::Constraint(already_exists("memory_entry", new_id))
        }
        (Some("chk_memory_entry_superseded_by"), Some(new_id)) if new_id == except => {
            StoreError::Constraint(already_exists("memory_entry", new_id))
        }
        (Some("uq_memory_entry_live_subject"), _) => {
            let holder = sqlx::query!(
                r#"
                SELECT id AS "id: MemoryEntryId", subject
                  FROM memory_entry
                 WHERE project_id = $1 AND state IN ('active','suspect')
                   AND lower(btrim(subject)) = lower(btrim($2::text)) AND id <> $3
                 ORDER BY id LIMIT 1
                "#,
                project.as_uuid(),
                subject,
                except.as_uuid(),
            )
            .fetch_optional(pool)
            .await;
            match holder {
                Ok(Some(holder)) => {
                    StoreError::Constraint(memory_subject_taken(&holder.subject, holder.id))
                }
                Ok(None) => map_sqlx(err),
                Err(lookup) => map_sqlx(lookup),
            }
        }
        _ => map_sqlx(err),
    }
}

// ------------------------------------------------------------------------------------------------
// MOD-164 helpers (plan D4, D5).
// ------------------------------------------------------------------------------------------------

/// The rows a capture write stamps its entry from (MOD-164 D4): the step's role, key, agent and
/// model, the run's starter and lease box, and how many entries already name the step.
struct CaptureFacts {
    role: StepRole,
    node_key: Option<String>,
    agent_id: Option<AgentId>,
    model: Option<String>,
    started_by: UserId,
    lease_box_id: Option<BoxId>,
    written: i64,
}

/// [`CaptureFacts`] of `step`, on the caller's transaction after [`step_scope`] locked the step
/// and its run. `idx_memory_entry_step` serves the count.
async fn capture_facts(conn: &mut PgConnection, step: StepId) -> Result<CaptureFacts> {
    sqlx::query_as!(
        CaptureFacts,
        r#"
        SELECT s.role         AS "role: StepRole",
               s.node_key,
               s.agent_id     AS "agent_id: AgentId",
               s.model,
               r.started_by   AS "started_by: UserId",
               r.lease_box_id AS "lease_box_id: BoxId",
               (SELECT count(*) FROM memory_entry m WHERE m.step_id = s.id) AS "written!"
          FROM run_step s JOIN run r ON r.id = s.run_id
         WHERE s.id = $1
        "#,
        step.as_uuid(),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}

/// One statement: a run's entry (`source = 'run'`, its provenance stamped from `facts` and
/// `scope`) and its revision 1, `reason = 'created'`, by the run's starter on its lease box
/// (MOD-164 D4; [`insert_memory_entry`]'s shape). `new.pin`, if any, is stored with the lease
/// box as its box, and `stamps` (MOD-166 D4 step 3b) as the requirement stamps.
async fn insert_run_memory_entry(
    conn: &mut PgConnection,
    scope: &StepScope,
    step: StepId,
    facts: &CaptureFacts,
    new: &NewRunMemory,
    evidence: &Value,
    stamps: &Value,
) -> core::result::Result<MemoryEntry, sqlx::Error> {
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH e AS (
            INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source,
                                      run_id, step_id, item_id, agent_id, model, commit_hash,
                                      evidence, pin_repo_id, pin_commit, pin_paths, pin_box_id,
                                      requirement_stamps)
            VALUES ($1, $2, $3, $4, $5, $6, 'run', $7, $8, $9, $10, $11, $12, $13, $15, $16,
                    $17, CASE WHEN $16::text IS NULL THEN NULL ELSE $14::uuid END, $18)
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $6, $14, 'created' FROM e
            RETURNING entry_id
        )
        SELECT e.id            AS "id!: MemoryEntryId",
               e.project_id    AS "project_id!: ProjectId",
               e.kind          AS "kind!: MemoryKind",
               e.subject       AS "subject!",
               e.body          AS "body!",
               e.state         AS "state!: MemoryState",
               e.version       AS "version!",
               e.confirmed_at  AS "confirmed_at!",
               e.superseded_by AS "superseded_by: MemoryEntryId",
               e.created_by    AS "created_by!: UserId",
               e.created_at    AS "created_at!",
               e.updated_at    AS "updated_at!",
               e.source        AS "source!: MemorySource",
               e.run_id        AS "run_id: RunId",
               e.step_id       AS "step_id: StepId",
               e.item_id       AS "item_id: ItemId",
               e.agent_id      AS "agent_id: AgentId",
               e.model         AS "model",
               e.commit_hash   AS "commit_hash",
               e.evidence      AS "evidence: Json<MemoryEvidence>",
               e.shown_steps   AS "shown_steps!",
               e.shown_done    AS "shown_done!",
               e.shown_failed  AS "shown_failed!",
               e.trusted       AS "trusted!",
               e.person_touched AS "person_touched!",
               e.suspect_reason AS "suspect_reason?: SuspectReason",
               e.suspect_since AS "suspect_since?",
               e.suspect_note  AS "suspect_note?",
               e.pin_repo_id   AS "pin_repo_id?: RepoId",
               e.pin_commit    AS "pin_commit?",
               e.pin_paths     AS "pin_paths?",
               e.pin_box_id    AS "pin_box_id?: BoxId",
               e.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               e.baseline_shown AS "baseline_shown!",
               e.baseline_failed AS "baseline_failed!"
          FROM e, v
        "#,
        new.id.as_uuid(),
        scope.project.as_uuid(),
        new.kind.as_str(),
        new.subject.as_str(),
        new.body.as_str(),
        facts.started_by.as_uuid(),
        scope.run.as_uuid(),
        step.as_uuid(),
        scope.item.map(ItemId::as_uuid),
        facts.agent_id.map(AgentId::as_uuid),
        facts.model.as_deref(),
        new.commit.as_deref(),
        evidence,
        facts.lease_box_id.map(BoxId::as_uuid),
        new.pin.as_ref().map(|pin| pin.repo_id.as_uuid()),
        new.pin.as_ref().map(|pin| pin.commit.trim()),
        new.pin.as_ref().map(|pin| pin.paths.as_slice()),
        stamps,
    )
    .fetch_one(&mut *conn)
    .await
    .map(MemoryEntry::from)
}

/// MOD-164 D5: `finish_run`'s usage tally, on [`finish_run_on`]'s transaction right after the
/// run's terminal move. For every step of `run` whose `trim_record.memory.shown` is an array,
/// each distinct listed `id` that is a UUID's text and names an entry gains one showing, and one
/// done or one failed by the step's status. A non-array `shown` or a non-UUID `id` counts
/// nothing and refuses nothing. The entries are locked in id order, so two runs ending at once
/// over the same entries queue rather than deadlock.
async fn tally_memory_usage(conn: &mut PgConnection, run: RunId) -> Result<()> {
    sqlx::query!(
        r#"
        WITH listed AS (
            SELECT DISTINCT s.id AS step_id, s.status, e.value ->> 'id' AS entry
              FROM run_step s
             CROSS JOIN LATERAL jsonb_array_elements(
                   CASE WHEN jsonb_typeof(s.trim_record -> 'memory' -> 'shown') = 'array'
                        THEN s.trim_record -> 'memory' -> 'shown'
                        ELSE '[]'::jsonb END) AS e(value)
             WHERE s.run_id = $1
        ), tally AS (
            SELECT CASE WHEN entry ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                        THEN entry::uuid END                         AS entry_id,
                   count(*)::int                                     AS steps,
                   (count(*) FILTER (WHERE status = 'done'))::int    AS done,
                   (count(*) FILTER (WHERE status = 'failed'))::int  AS failed
              FROM listed
             GROUP BY 1
        ), locked AS (
            SELECT m.id FROM memory_entry m JOIN tally t ON t.entry_id = m.id
             ORDER BY m.id
               FOR UPDATE OF m
        )
        UPDATE memory_entry m
           SET shown_steps  = m.shown_steps + t.steps,
               shown_done   = m.shown_done + t.done,
               shown_failed = m.shown_failed + t.failed
          FROM tally t, locked l
         WHERE m.id = t.entry_id AND l.id = m.id
        "#,
        run.as_uuid(),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// MOD-139 helpers (plan D4).
// ------------------------------------------------------------------------------------------------

/// MOD-139 D4: `insert_run_plan`'s two `23505`s in `MemStore`'s sentences: `run_plan_pkey` is the
/// id, `uq_run_plan_revision` the revision; anything else through [`map_sqlx`].
fn run_plan_insert_refused(err: sqlx::Error, plan: &NewRunPlan) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("run_plan_pkey") => {
            StoreError::Constraint(already_exists("run_plan", plan.id))
        }
        sqlx::Error::Database(db) if db.constraint() == Some("uq_run_plan_revision") => {
            StoreError::Constraint(plan_revision_taken(plan.run_id, plan.revision))
        }
        _ => map_sqlx(err),
    }
}

// ------------------------------------------------------------------------------------------------
// MOD-38 helpers (ANA-11 §5.1, plan D9, D10).
// ------------------------------------------------------------------------------------------------

/// What an amend or a withdraw writes: the columns it moves (`None` leaves one as it is), the
/// revision it records and the deciding item's citation (PRD D3).
///
/// [`WriteStore::amend_requirement`] and [`WriteStore::withdraw_requirement`] differ only in these
/// values, so both are [`revise_requirement`] with a different edit.
pub(super) struct RequirementEdit {
    pub(super) body: Option<String>,
    pub(super) rationale: Option<String>,
    pub(super) priority: Option<Priority>,
    pub(super) state: Option<RequirementState>,
    pub(super) author_id: UserId,
    pub(super) box_id: Option<BoxId>,
    pub(super) reason: String,
    pub(super) decided_by: ItemId,
    pub(super) kind: CitationKind,
}

/// Mints a requirement: the refusals, the counter upsert, the row and revision 1 in one
/// transaction (MOD-149 D5; MOD-38 plan D8's single statement before it).
///
/// Every refusal is decided before a counter moves, in MOD-149 D4's order: the area (joined
/// to its project, which says whether the key is `W-`), then with `refines_id` the parent
/// (found; in reach, nested in its own project or across owners from a workspace's scope row
/// the project is a member of; in its own area when nested; not withdrawn). The parent is
/// read `FOR SHARE`, so a withdraw cannot slip between that check and the insert. A nested
/// row takes its `child_number` from `requirement_child_counter` and no `number`; any other
/// takes its `number` from `requirement_key_counter`. The key is assembled here with
/// [`Requirement::top_level_key`] / [`Requirement::child_key`] and written explicitly.
///
/// A refusal from an insert (`23503` on `created_by` / `box_id`, `23505` on the id) drops the
/// transaction, counter upsert included, so no number is burned.
///
/// # Errors
///
/// [`StoreError::NotFound`] `{ entity: "requirement_area" }` for an unknown area and
/// `{ entity: "requirement" }` for an unknown parent; [`StoreError::Constraint`] for a parent
/// out of reach ([`requirement_refines_outside_reach`]), a nested child in another area
/// ([`requirement_child_area`]), a withdrawn parent ([`requirement_withdrawn`]), a duplicate
/// id or a `created_by` / `box_id` that names no row.
pub(super) async fn mint_in(
    conn: &mut PgConnection,
    area: RequirementAreaId,
    new: NewRequirement,
) -> Result<Requirement> {
    let Some(area_row) = sqlx::query!(
        r#"
            SELECT a.project_id AS "project_id: ProjectId",
                   a.code,
                   p.owner_workspace_id IS NOT NULL AS "scope_row!"
              FROM requirement_area a
              JOIN project p ON p.id = a.project_id
             WHERE a.id = $1
            "#,
        area.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "requirement_area",
            id: area.to_string(),
        });
    };

    // `Some((parent id, parent key))` nests the row; `None` keeps it top-level, with or
    // without a cross-owner `refines_id`.
    let mut nested_under = None;
    if let Some(parent_id) = new.refines_id {
        let Some(parent) = sqlx::query!(
            r#"
                SELECT project_id AS "project_id: ProjectId",
                       area_id    AS "area_id: RequirementAreaId",
                       area_code,
                       key        AS "key!",
                       state      AS "state: RequirementState"
                  FROM requirement WHERE id = $1 FOR SHARE
                "#,
            parent_id.as_uuid(),
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "requirement",
                id: parent_id.to_string(),
            });
        };
        let nested = parent.project_id == area_row.project_id;
        let reaches = nested
            || (!area_row.scope_row
                && sqlx::query_scalar!(
                    r#"
                        SELECT EXISTS (
                            SELECT 1 FROM project t
                              JOIN workspace_project wp ON wp.workspace_id = t.owner_workspace_id
                             WHERE t.id = $1 AND wp.project_id = $2
                        ) AS "reaches!"
                        "#,
                    parent.project_id.as_uuid(),
                    area_row.project_id.as_uuid(),
                )
                .fetch_one(&mut *conn)
                .await
                .map_err(map_sqlx)?);
        if !reaches {
            return Err(StoreError::Constraint(requirement_refines_outside_reach(
                &parent.key,
            )));
        }
        if nested && parent.area_id != area {
            return Err(StoreError::Constraint(requirement_child_area(
                &parent.key,
                &parent.area_code,
            )));
        }
        if parent.state == RequirementState::Withdrawn {
            return Err(StoreError::Constraint(requirement_withdrawn(&parent.key)));
        }
        if nested {
            nested_under = Some((parent_id, parent.key));
        }
    }

    let (number, child_number, key) = if let Some((parent_id, parent_key)) = nested_under {
        let child = sqlx::query_scalar!(
            "INSERT INTO requirement_child_counter (parent_id, last_value) VALUES ($1, 1)
                 ON CONFLICT (parent_id)
                 DO UPDATE SET last_value = requirement_child_counter.last_value + 1
                 RETURNING last_value",
            parent_id.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        (
            None,
            Some(child),
            Requirement::child_key(&parent_key, child),
        )
    } else {
        let number = sqlx::query_scalar!(
            "INSERT INTO requirement_key_counter (area_id, last_value) VALUES ($1, 1)
                 ON CONFLICT (area_id)
                 DO UPDATE SET last_value = requirement_key_counter.last_value + 1
                 RETURNING last_value",
            area.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        (
            Some(number),
            None,
            Requirement::top_level_key(area_row.scope_row, &area_row.code, number),
        )
    };

    let minted = sqlx::query_as!(
        Requirement,
        r#"
            INSERT INTO requirement (id, project_id, area_id, area_code, number, key, refines_id,
                                     child_number, body, rationale, priority, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id         AS "id: RequirementId",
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
            "#,
        new.id.as_uuid(),
        area_row.project_id.as_uuid(),
        area.as_uuid(),
        area_row.code,
        number,
        key,
        new.refines_id.map(RequirementId::as_uuid),
        child_number,
        new.body,
        new.rationale,
        new.priority.as_str(),
        new.created_by.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    sqlx::query!(
        "INSERT INTO requirement_revision (requirement_id, version, body, rationale, priority,
                                               state, author_id, box_id, reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'created')",
        minted.id.as_uuid(),
        minted.version,
        minted.body,
        minted.rationale,
        minted.priority.as_str(),
        minted.state.as_str(),
        new.created_by.as_uuid(),
        new.box_id.map(BoxId::as_uuid),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    Ok(minted)
}

/// The compare-and-set of an amend or a withdraw, one transaction (plan D9, PRD D3).
///
/// The row is locked `FOR UPDATE` first, so the three refusals are decided against the version
/// the write will move, in the seam's order: NotFound, divergence, then a withdrawn requirement
/// ([`requirement_withdrawn`]). Under that lock one statement moves the row to `version + 1`,
/// inserts its revision and upserts the deciding item's citation at the new version, reviving a
/// tombstone. An `amended_by` / author / box that names no row fails that statement with `23503`,
/// and the transaction is dropped unwritten.
///
/// A divergence answers the revision at `expected_version` as its ancestor; a token newer than
/// the head has no such revision and is `NotFound { entity: "requirement_revision" }`, as
/// `update_item`'s is for `item_revision`.
async fn revise_requirement(
    pool: &sqlx::PgPool,
    id: RequirementId,
    expected_version: i32,
    edit: RequirementEdit,
) -> Result<RequirementUpdate> {
    let mut tx = pool.begin().await.map_err(map_sqlx)?;
    let update = revise_in(&mut tx, id, expected_version, edit).await?;
    if matches!(update, RequirementUpdate::Updated(_)) {
        tx.commit().await.map_err(map_sqlx)?;
    }
    Ok(update)
}

/// [`revise_requirement`]'s statements on the caller's transaction `conn`, without the commit
/// (MOD-118 M4 D7): a requirement-draft accept revises in the same transaction that marks the
/// draft. The caller commits on [`RequirementUpdate::Updated`] and drops `conn`'s transaction on
/// anything else: a divergence or a refusal has written nothing, but the row lock it took is held
/// until then.
///
/// # Errors
///
/// As [`revise_requirement`].
pub(super) async fn revise_in(
    conn: &mut PgConnection,
    id: RequirementId,
    expected_version: i32,
    edit: RequirementEdit,
) -> Result<RequirementUpdate> {
    let Some(head) = sqlx::query_as!(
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
          FROM requirement WHERE id = $1 FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "requirement",
            id: id.to_string(),
        });
    };

    if head.version != expected_version {
        let ancestor = sqlx::query_as!(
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
              FROM requirement_revision WHERE requirement_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            expected_version,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement_revision",
            id: format!("{id}@{expected_version}"),
        })?;
        return Ok(RequirementUpdate::Diverged { head, ancestor });
    }
    if head.state == RequirementState::Withdrawn {
        return Err(StoreError::Constraint(requirement_withdrawn(&head.key)));
    }

    let updated = sqlx::query_as!(
        Requirement,
        r#"
        WITH u AS (
            UPDATE requirement SET
                body      = COALESCE($2, body),
                rationale = COALESCE($3, rationale),
                priority  = COALESCE($4, priority),
                state     = COALESCE($5, state),
                version   = version + 1
             WHERE id = $1
            RETURNING id, project_id, area_id, area_code, number, key, refines_id, child_number,
                      body, rationale, priority, state, version, created_by, created_at,
                      updated_at
        ), v AS (
            INSERT INTO requirement_revision (requirement_id, version, body, rationale, priority,
                                              state, author_id, box_id, reason,
                                              amended_by_item_id)
            SELECT id, version, body, rationale, priority, state, $6, $7, $8, $9 FROM u
            RETURNING requirement_id
        ), c AS (
            INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version)
            SELECT $9, id, $10, version FROM u
            ON CONFLICT (item_id, requirement_id, kind)
            DO UPDATE SET requirement_version = EXCLUDED.requirement_version, deleted_at = NULL
            RETURNING item_id
        )
        SELECT u.id         AS "id!: RequirementId",
               u.project_id AS "project_id!: ProjectId",
               u.area_id    AS "area_id!: RequirementAreaId",
               u.area_code  AS "area_code!",
               u.number       AS "number?",
               u.key          AS "key!",
               u.refines_id   AS "refines_id?: RequirementId",
               u.child_number AS "child_number?",
               u.body       AS "body!",
               u.rationale  AS "rationale!",
               u.priority   AS "priority!: Priority",
               u.state      AS "state!: RequirementState",
               u.version    AS "version!",
               u.created_by AS "created_by!: UserId",
               u.created_at AS "created_at!",
               u.updated_at AS "updated_at!"
          FROM u, v, c
        "#,
        id.as_uuid(),
        edit.body,
        edit.rationale,
        edit.priority.map(Priority::as_str),
        edit.state.map(RequirementState::as_str),
        edit.author_id.as_uuid(),
        edit.box_id.map(BoxId::as_uuid),
        edit.reason,
        edit.decided_by.as_uuid(),
        edit.kind.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    let Some(updated) = updated else {
        // Impossible for `close_out`'s reason: the row has been locked `FOR UPDATE` since this
        // transaction's first statement, and the `UPDATE` has no other conjunct.
        return Err(StoreError::Backend(format!(
            "requirement `{id}` did not move from version {expected_version} under the row lock \
             this transaction holds"
        )));
    };

    Ok(RequirementUpdate::Updated(updated))
}

/// [`WriteStore::finish_run`]'s whole body on `conn`, inside the caller's transaction: the run's
/// terminal move, the run taken `FOR UPDATE`. The item is not written (MOD-144): its progress is
/// the latest graph run's. `finish_run` wraps it in a transaction of its own; MOD-12's
/// [`close_batch`](PgStore::close_batch) runs it for each still-`queued` run of the batch, in the
/// close's transaction (review H2).
async fn finish_run_on(
    conn: &mut PgConnection,
    run: RunId,
    to: RunStatus,
    failure: Option<&str>,
    at: DateTime<Utc>,
) -> Result<()> {
    let Some(status) = sqlx::query_scalar!(
        r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1 FOR UPDATE"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        });
    };

    if !to.is_terminal() {
        return Err(StoreError::Constraint(finish_run_needs_a_terminal_status(
            run, to,
        )));
    }
    if failure.is_some() != (to == RunStatus::Failed) {
        return Err(StoreError::Constraint(failure_disagrees_with_status(
            run,
            to,
            failure.is_some(),
        )));
    }
    // A terminal row reaches nothing, so `legal_move` is the whole refusal: `run_is_terminal`
    // would only say the same thing in a second sentence.
    legal_move(status, to)?;
    // MOD-164 D5: the terminal move happens once (the run is held `FOR UPDATE`), so the usage
    // tally does too.
    tally_memory_usage(conn, run).await?;

    sqlx::query!(
        "UPDATE run \
            SET status      = $2, \
                failure     = COALESCE($3, failure), \
                finished_at = COALESCE(finished_at, $4) \
          WHERE id = $1",
        run.as_uuid(),
        to as RunStatus,
        failure,
        at,
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    // MOD-133 D4: a `done` run's integration records, in the same transaction.
    if to == RunStatus::Done {
        write_integrations(conn, run).await?;
    }

    Ok(())
}

/// MOD-133 D4: `finish_run(Done)`'s records, on the caller's transaction with the run held
/// `FOR UPDATE`: one `pending` row per `graph_snapshot.integrate` entry whose mode is not `local`
/// and whose repo has a `run_step_commit` with an `after_hash` in this run, carrying the entry's
/// mode, remote and target and the run's project; an existing row is left (`ON CONFLICT DO
/// NOTHING`). A malformed snapshot is not a path production reaches (the snapshot is serialised
/// from a typed map), and the two stores differ on one: here an `integrate` that is not an object
/// writes nothing, the entries are filtered one by one (one whose `mode` is not `push` or
/// `pull_request`, or whose `remote` or `target_branch` is not a string, is skipped while the
/// others are written), and an otherwise well-formed entry whose key is not a UUID fails the cast
/// `e.key::uuid` and with it `finish_run(Done)`. `MemStore` decodes the whole map at once, so one
/// bad entry, key or field, leaves the run with no records at all.
///
/// MOD-132 M2 P9: a driven run (`Run::is_driven`: a target, and an executing box that is not the
/// target's box) lands what its collect brought home, so only the commits of its `collect` stage
/// row count; its walk's commits do not.
async fn write_integrations(conn: &mut PgConnection, run: RunId) -> Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO integration (run_id, repo_id, project_id, mode, remote, target_branch)
        SELECT r.id, e.key::uuid, r.project_id,
               e.value->>'mode', e.value->>'remote', e.value->>'target_branch'
          FROM run r
         CROSS JOIN LATERAL jsonb_each(
                   CASE WHEN jsonb_typeof(r.graph_snapshot->'integrate') = 'object'
                        THEN r.graph_snapshot->'integrate'
                        ELSE '{}'::jsonb END) e
         WHERE r.id = $1
           AND e.value->>'mode' IN ('push', 'pull_request')
           AND jsonb_typeof(e.value->'remote') = 'string'
           AND jsonb_typeof(e.value->'target_branch') = 'string'
           AND EXISTS (SELECT 1 FROM run_step_commit c
                         JOIN run_step s ON s.id = c.run_step_id
                        WHERE s.run_id = r.id
                          AND c.repo_id = e.key::uuid
                          AND c.after_hash IS NOT NULL
                          AND (NOT (r.target_id IS NOT NULL
                                    AND r.executing_box_id IS NOT NULL
                                    AND r.executing_box_id <> r.target_box_id)
                               OR (s.role = 'stage' AND s.node_key = $2)))
         ORDER BY 2
        ON CONFLICT DO NOTHING
        "#,
        run.as_uuid(),
        COLLECT_KEY,
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

impl WriteStore for PgStore {
    fn mint_item(&self, new: NewItem) -> impl Future<Output = Result<Item>> {
        self.mint_item_impl(new)
    }

    fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> impl Future<Output = Result<UpdateOutcome>> {
        self.update_item_impl(id, expected_version, patch)
    }

    fn transition(
        &self,
        id: ItemId,
        from: Status,
        to: Status,
    ) -> impl Future<Output = Result<bool>> {
        self.transition_impl(id, from, to)
    }

    fn block_if_idle(&self, note: NewNote) -> impl Future<Output = Result<bool>> {
        self.block_if_idle_impl(note)
    }

    fn append_events(
        &self,
        fence: StepFence,
        events: &[SessionEvent],
    ) -> impl Future<Output = Result<usize>> {
        self.append_events_impl(fence, events)
    }

    fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> impl Future<Output = Result<()>> {
        self.set_step_usage_impl(fence, step, usage, prompt_digest)
    }

    fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<Agent>>> {
        self.upsert_agent_impl(agent, expected)
    }

    fn upsert_agent_box(&self, row: &AgentBox) -> impl Future<Output = Result<()>> {
        self.upsert_agent_box_impl(row)
    }

    fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.set_agent_box_quota_impl(agent_id, box_id, quota, quota_at)
    }

    fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> impl Future<Output = Result<()>> {
        self.set_agent_box_enabled_impl(agent_id, box_id, enabled)
    }

    fn record_box_probe(&self, probe: &BoxProbe) -> impl Future<Output = Result<()>> {
        self.record_box_probe_impl(probe)
    }

    fn boxes(&self) -> impl Future<Output = Result<Vec<BoxRecord>>> {
        self.boxes_impl()
    }

    fn edit_box(
        &self,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
    ) -> impl Future<Output = Result<CasOutcome<BoxRow>>> {
        self.edit_box_impl(id, expected, edit)
    }

    fn box_probe_spec(&self) -> impl Future<Output = Result<Option<StoredSetting>>> {
        self.box_probe_spec_impl()
    }

    fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<Option<StoredSetting>>>> {
        self.set_box_probe_spec_impl(overlay, expected)
    }

    fn create_target(&self, new: NewTarget) -> impl Future<Output = Result<Target>> {
        self.create_target_impl(new)
    }

    fn edit_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
        edit: TargetEdit,
    ) -> impl Future<Output = Result<CasOutcome<Target>>> {
        self.edit_target_impl(id, expected, edit)
    }

    fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> impl Future<Output = Result<CasOutcome<Project>>> {
        self.set_project_target_impl(project, expected, target)
    }

    fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> impl Future<Output = Result<CasOutcome<StepGraph>>> {
        self.set_graph_target_impl(graph, expected, target)
    }

    async fn default_target(&self) -> Result<Option<DefaultTarget>> {
        default_target_on(&self.pool).await
    }

    fn set_default_target(
        &self,
        target: Option<TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<Option<DefaultTarget>>>> {
        self.set_default_target_impl(target, expected)
    }

    fn retire_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
    ) -> impl Future<Output = Result<CasOutcome<Target>>> {
        self.retire_target_impl(id, expected)
    }

    fn delete_target(&self, id: TargetId) -> impl Future<Output = Result<()>> {
        self.delete_target_impl(id)
    }

    fn box_target(&self, box_id: BoxId) -> impl Future<Output = Result<Target>> {
        self.box_target_impl(box_id)
    }

    fn box_choices(&self, item: ItemId) -> impl Future<Output = Result<BoxChoices>> {
        self.box_choices_impl(item)
    }

    fn liveness(&self, item: ItemId) -> impl Future<Output = Result<LivenessRead>> {
        self.liveness_impl(item)
    }

    fn attach_child_box(&self, new: NewChildBox) -> impl Future<Output = Result<AttachedBox>> {
        self.attach_child_box_impl(new)
    }

    fn bind_remote_box(&self, new: NewRemoteBox) -> impl Future<Output = Result<AttachedBox>> {
        self.bind_remote_box_impl(new)
    }

    fn bind_remote_container(
        &self,
        new: NewRemoteContainer,
    ) -> impl Future<Output = Result<AttachedBox>> {
        self.bind_remote_container_impl(new)
    }

    fn record_target_probe(&self, probe: &TargetProbe) -> impl Future<Output = Result<Target>> {
        self.record_target_probe_impl(probe)
    }

    fn start_chat_run(&self, chat: &ChatRunSpec) -> impl Future<Output = Result<()>> {
        self.start_chat_run_impl(chat)
    }

    fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> {
        self.finish_chat_run_impl(run, step, status, finished_at)
    }

    fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> impl Future<Output = Result<()>> {
        self.set_step_prompt_impl(fence, step, digest, trim)
    }

    fn create_workspace(&self, new: NewWorkspace) -> impl Future<Output = Result<Workspace>> {
        self.create_workspace_impl(new)
    }

    fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> impl Future<Output = Result<CasOutcome<Workspace>>> {
        self.update_workspace_impl(id, expected, patch)
    }

    fn workspace(&self, id: WorkspaceId) -> impl Future<Output = Result<Option<Workspace>>> {
        self.workspace_impl(id)
    }

    fn upsert_workspace_project(
        &self,
        link: &WorkspaceProject,
    ) -> impl Future<Output = Result<()>> {
        self.upsert_workspace_project_impl(link)
    }

    fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> impl Future<Output = Result<()>> {
        self.remove_workspace_project_impl(workspace, project)
    }

    /// A workspace's links ordered by `position`, then `project_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace_projects(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceProject>> {
        self.workspace_project_rows(workspace).await
    }

    fn upsert_workspace_box_path(
        &self,
        path: &WorkspaceBoxPath,
    ) -> impl Future<Output = Result<()>> {
        self.upsert_workspace_box_path_impl(path)
    }

    /// Every box's root path for a workspace, ordered by `box_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>> {
        self.workspace_box_path_rows(workspace).await
    }

    fn create_project(&self, new: NewProject) -> impl Future<Output = Result<Project>> {
        self.create_project_impl(new)
    }

    fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> impl Future<Output = Result<CasOutcome<Project>>> {
        self.update_project_impl(id, expected, patch)
    }

    fn create_repo(&self, new: NewRepo) -> impl Future<Output = Result<Repo>> {
        self.create_repo_impl(new)
    }

    fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> impl Future<Output = Result<CasOutcome<Repo>>> {
        self.update_repo_impl(id, expected, patch)
    }

    fn repos(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Repo>>> {
        self.repos_impl(project)
    }

    fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> impl Future<Output = Result<CasOutcome<Repo>>> {
        self.archive_repo_impl(id, expected, successor)
    }

    fn repos_with_archived(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Repo>>> {
        self.repos_with_archived_impl(project)
    }

    fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> impl Future<Output = Result<()>> {
        self.upsert_repo_box_path_impl(path)
    }

    fn infer_repo_box_path(&self, path: &RepoBoxPath) -> impl Future<Output = Result<bool>> {
        self.infer_repo_box_path_impl(path)
    }

    fn repo_box_paths(&self, repo: RepoId) -> impl Future<Output = Result<Vec<RepoBoxPath>>> {
        self.repo_box_paths_impl(repo)
    }

    fn create_item_kind(&self, new: NewItemKind) -> impl Future<Output = Result<ItemKind>> {
        self.create_item_kind_impl(new)
    }

    fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> impl Future<Output = Result<CasOutcome<ItemKind>>> {
        self.update_item_kind_impl(id, expected, patch)
    }

    fn item_kinds(&self, project: ProjectId) -> impl Future<Output = Result<Vec<ItemKind>>> {
        self.item_kinds_impl(project)
    }

    fn delete_item_kind(&self, id: ItemKindId) -> impl Future<Output = Result<()>> {
        self.delete_item_kind_impl(id)
    }

    fn create_step_graph(&self, new: NewStepGraph) -> impl Future<Output = Result<StepGraph>> {
        self.create_step_graph_impl(new)
    }

    fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> impl Future<Output = Result<CasOutcome<StepGraph>>> {
        self.update_step_graph_impl(id, expected, patch)
    }

    fn step_graphs(&self, project: ProjectId) -> impl Future<Output = Result<Vec<StepGraph>>> {
        self.step_graphs_impl(project)
    }

    async fn usable_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        self.usable_graph_rows(project).await
    }

    fn create_phase(&self, phase: &StepGraphPhase) -> impl Future<Output = Result<StepGraphPhase>> {
        self.create_phase_impl(phase)
    }

    fn create_phase_agents(
        &self,
        phase: PhaseId,
        agents: &[PhaseAgent],
    ) -> impl Future<Output = Result<()>> {
        self.create_phase_agents_impl(phase, agents)
    }

    fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> impl Future<Output = Result<CasOutcome<StepGraphPhase>>> {
        self.update_phase_impl(id, expected, patch)
    }

    fn phases(&self, graph: StepGraphId) -> impl Future<Output = Result<Vec<StepGraphPhase>>> {
        self.phases_impl(graph)
    }

    fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> impl Future<Output = Result<CasOutcome<GraphBody>>> {
        self.replace_graph_impl(graph, expected_revision, body)
    }

    fn delete_phase(&self, id: PhaseId) -> impl Future<Output = Result<()>> {
        self.delete_phase_impl(id)
    }

    fn delete_edge(&self, id: EdgeId) -> impl Future<Output = Result<()>> {
        self.delete_edge_impl(id)
    }

    fn delete_phase_agents(&self, phase: PhaseId) -> impl Future<Output = Result<()>> {
        self.delete_phase_agents_impl(phase)
    }

    fn graph_edges(&self, graph: StepGraphId) -> impl Future<Output = Result<Vec<StepGraphEdge>>> {
        self.graph_edges_impl(graph)
    }

    fn phase_parts(&self, phase: PhaseId) -> impl Future<Output = Result<Vec<PhasePart>>> {
        self.phase_parts_impl(phase)
    }

    fn graph_body(&self, graph: StepGraphId) -> impl Future<Output = Result<Option<GraphBody>>> {
        self.graph_body_impl(graph)
    }

    fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> impl Future<Output = Result<CasOutcome<PromptTemplate>>> {
        self.append_prompt_template_impl(new, expected)
    }

    fn skills(&self) -> impl Future<Output = Result<Vec<Skill>>> {
        self.skills_impl()
    }

    fn skill_versions(&self, skill: SkillId) -> impl Future<Output = Result<Vec<SkillVersion>>> {
        self.skill_versions_impl(skill)
    }

    fn skill_bindings(&self, home: BindingHome) -> impl Future<Output = Result<Vec<Binding>>> {
        self.skill_bindings_impl(home)
    }

    fn create_skill(&self, new: NewSkill) -> impl Future<Output = Result<(Skill, SkillVersion)>> {
        self.create_skill_impl(new)
    }

    fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> impl Future<Output = Result<CasOutcome<Skill>>> {
        self.update_skill_impl(id, expected, patch)
    }

    fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> impl Future<Output = Result<CasOutcome<SkillVersion>>> {
        self.add_skill_version_impl(skill, expected, new)
    }

    fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> impl Future<Output = Result<CasOutcome<Option<Binding>>>> {
        self.set_skill_binding_impl(key, expected, change)
    }

    fn personas(&self) -> impl Future<Output = Result<Vec<Persona>>> {
        self.personas_impl()
    }

    fn create_persona(&self, new: NewPersona) -> impl Future<Output = Result<Persona>> {
        self.create_persona_impl(new)
    }

    fn mcp_servers(&self) -> impl Future<Output = Result<Vec<McpServer>>> {
        self.mcp_servers_impl()
    }

    fn create_mcp_server(&self, new: NewMcpServer) -> impl Future<Output = Result<McpServer>> {
        self.create_mcp_server_impl(new)
    }

    fn update_mcp_server(
        &self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
    ) -> impl Future<Output = Result<CasOutcome<McpServer>>> {
        self.update_mcp_server_impl(id, expected, patch)
    }

    fn delete_mcp_server(&self, id: McpServerId) -> impl Future<Output = Result<u64>> {
        self.delete_mcp_server_impl(id)
    }

    fn commands(&self) -> impl Future<Output = Result<Vec<Command>>> {
        self.commands_impl()
    }

    fn create_command(&self, new: NewCommand) -> impl Future<Output = Result<Command>> {
        self.create_command_impl(new)
    }

    fn update_command(
        &self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
    ) -> impl Future<Output = Result<CasOutcome<Command>>> {
        self.update_command_impl(id, expected, patch)
    }

    fn delete_command(&self, id: CommandId) -> impl Future<Output = Result<u64>> {
        self.delete_command_impl(id)
    }

    fn env_presets(&self) -> impl Future<Output = Result<Vec<EnvPreset>>> {
        self.env_presets_impl()
    }

    fn create_env_preset(&self, new: NewEnvPreset) -> impl Future<Output = Result<EnvPreset>> {
        self.create_env_preset_impl(new)
    }

    fn update_env_preset(
        &self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
    ) -> impl Future<Output = Result<CasOutcome<EnvPreset>>> {
        self.update_env_preset_impl(id, expected, patch)
    }

    fn delete_env_preset(&self, id: EnvPresetId) -> impl Future<Output = Result<u64>> {
        self.delete_env_preset_impl(id)
    }

    fn update_persona(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> impl Future<Output = Result<CasOutcome<Persona>>> {
        self.update_persona_impl(id, expected, patch)
    }

    fn delete_persona(&self, id: PersonaId) -> impl Future<Output = Result<()>> {
        self.delete_persona_impl(id)
    }

    fn project_types(&self) -> impl Future<Output = Result<Vec<ProjectType>>> {
        self.project_types_impl()
    }

    fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<StoredSetting>>> {
        self.set_setting_impl(rung, key, value, expected)
    }

    fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> impl Future<Output = Result<CasOutcome<StoredSetting>>> {
        self.clear_setting_impl(rung, key, expected)
    }

    fn setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
    ) -> impl Future<Output = Result<Option<StoredSetting>>> {
        self.setting_impl(rung, key)
    }

    fn queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> impl Future<Output = Result<Option<QueueStored>>> {
        self.queue_setting_impl(target, key)
    }

    fn set_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> impl Future<Output = Result<CasOutcome<QueueStored>>> {
        self.set_queue_setting_impl(target, key, value, expected)
    }

    fn clear_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> impl Future<Output = Result<CasOutcome<QueueStored>>> {
        self.clear_queue_setting_impl(target, key, expected)
    }

    fn delete_reach(
        &self,
        target: DeleteTarget,
    ) -> impl Future<Output = Result<Option<DeleteReach>>> {
        self.delete_reach_impl(target)
    }

    fn delete_workspace(&self, id: WorkspaceId) -> impl Future<Output = Result<DeleteReach>> {
        self.delete_workspace_impl(id)
    }

    fn delete_project(&self, id: ProjectId) -> impl Future<Output = Result<DeleteReach>> {
        self.delete_project_impl(id)
    }

    fn create_run(&self, new: NewRun) -> impl Future<Output = Result<Run>> {
        self.create_run_impl(new)
    }

    fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Claim>> {
        self.claim_run_impl(run, box_id, owner, at, ttl)
    }

    fn refresh_lease(
        &self,
        run: RunId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> {
        self.refresh_lease_impl(run, owner, ttl)
    }

    fn adopt_runs(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Vec<Run>>> {
        self.adopt_runs_impl(box_id, owner, ttl)
    }

    fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> {
        self.take_lease_impl(run, box_id, owner, ttl)
    }

    fn release_lease(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> {
        self.release_lease_impl(run, owner)
    }

    fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<WorkspaceStop>> {
        self.stop_workspace_impl(workspace, mode, by, at)
    }

    fn workspace_stop(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Option<WorkspaceStop>>> {
        self.workspace_stop_impl(workspace)
    }

    fn workspace_live_runs(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Vec<Run>>> {
        self.workspace_live_runs_impl(workspace)
    }

    fn workspace_run_counts(&self) -> impl Future<Output = Result<Vec<WorkspaceRunCounts>>> {
        self.workspace_run_counts_impl()
    }

    fn resume_workspace(&self, workspace: WorkspaceId) -> impl Future<Output = Result<bool>> {
        self.resume_workspace_impl(workspace)
    }

    fn stop_run(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> {
        self.stop_run_impl(run, owner)
    }

    fn pending_resumes(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> {
        self.pending_resumes_impl(box_id)
    }

    fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> {
        self.resume_run_impl(run, box_id, owner, ttl)
    }

    fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.cancel_stopped_run_impl(run, box_id, at)
    }

    fn item_children(
        &self,
        parent: ItemId,
    ) -> impl Future<Output = Result<Vec<htui_core::model::ItemSummary>>> {
        self.item_children_impl(parent)
    }

    fn child_runs(&self, parent: RunId) -> impl Future<Output = Result<Vec<Run>>> {
        self.child_runs_impl(parent)
    }

    fn wait_run(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> {
        self.wait_run_impl(run, owner)
    }

    fn pending_wakes(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> {
        self.pending_wakes_impl(box_id)
    }

    fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Claim>> {
        self.wake_run_impl(run, box_id, owner, ttl)
    }

    fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.cancel_waiting_run_impl(run, box_id, at)
    }

    fn pending_stops(&self, owner: Uuid) -> impl Future<Output = Result<Vec<PendingStop>>> {
        self.pending_stops_impl(owner)
    }

    /// A `run_step` at `pending` with every settle column `NULL`; `fanout_index = -1` is the judge
    /// and is accepted, because no `CHECK` on that column exists or may be added (ANA-2 risk 12).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] on an unknown run or agent (foreign key), a repeated `id`
    /// (primary key) or a repeated `(run_id, position, attempt, fanout_index)` — the table's own
    /// `UNIQUE`, which is why this writer has no guard of its own. A parent that is no step of the
    /// run (`(run_id, parent_step_id)`'s key, MOD-139 M1 F1) is refused in `MemStore`'s sentence
    /// through `parent_fk_refused`. [`run_step_refusal`] first,
    /// before any statement (MOD-139 blueprint P-7), so both stores refuse a part without its
    /// parent or key, a step that names itself as its parent (MOD-139 M1 R1; 0029's self-parent
    /// CHECK is the database's backstop), or a stage off its reserved positions, in one sentence.
    async fn create_step(&self, new: NewRunStep) -> Result<RunStep> {
        if let Some(refusal) = run_step_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let (parent, run) = (new.parent_step_id, new.run_id);
        sqlx::query_as!(
            RunStep,
            r#"
            INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name,
                                  agent_id, model, status, role, parent_step_id, node_key)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9, $10, $11)
            RETURNING id                  AS "id: StepId",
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
            "#,
            new.id.as_uuid(),
            new.run_id.as_uuid(),
            new.position,
            new.attempt,
            new.fanout_index,
            new.phase_name,
            new.agent_id.map(AgentId::as_uuid),
            new.model,
            new.role.as_str(),
            new.parent_step_id.map(StepId::as_uuid),
            new.node_key,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| parent_fk_refused(err, parent, run))
    }

    /// §4.3's compare-and-set on `run.status`, in [`WriteStore::transition`]'s shape with §4.3's
    /// two stamps: `started_at` on the move to `running`, `finished_at` on a move to a terminal
    /// status, both `COALESCE`d so a second arrival never re-stamps.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] for a pair outside
    /// [`RunStatus::can_move_to`], refused before the `UPDATE` (plan D14/D15).
    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_some();
            return refuse_illegal_move::<RunStatus, _>(exists, run, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE run \
                SET status      = $3, \
                    started_at  = CASE WHEN $3 = 'running' \
                                       THEN COALESCE(started_at, $4) ELSE started_at END, \
                    finished_at = CASE WHEN $3 IN ('done','failed','cancelled') \
                                       THEN COALESCE(finished_at, $4) ELSE finished_at END \
              WHERE id = $1 AND status = $2",
            run.as_uuid(),
            from.as_str(),
            to.as_str(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })
        }
    }

    /// The `run_step` twin of [`transition_run`](WriteStore::transition_run). Its terminal set is
    /// the narrower one of [`StepStatus::is_terminal`]: `failed` is **not** in it, because a
    /// failed step can still be promoted to a gate (§4.8).
    ///
    /// `awaiting_approval -> awaiting_approval` is the one self-move §4.3 sanctions, and it goes
    /// through this compare-and-set unremarkably: the `WHERE` matches the row it is already on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] for a pair
    /// outside [`StepStatus::can_move_to`], refused before the `UPDATE`.
    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists =
                sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?
                    .is_some();
            return refuse_illegal_move::<StepStatus, _>(exists, step, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE run_step \
                SET status      = $3, \
                    started_at  = CASE WHEN $3 = 'running' \
                                       THEN COALESCE(started_at, $4) ELSE started_at END, \
                    finished_at = CASE WHEN $3 IN ('done','cancelled','superseded') \
                                       THEN COALESCE(finished_at, $4) ELSE finished_at END \
              WHERE id = $1 AND status = $2",
            step.as_uuid(),
            from.as_str(),
            to.as_str(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// The settle columns of [`StepOutcome`], and **never** `status`: a step's status is moved by
    /// [`transition_step`](WriteStore::transition_step), by the gate or by the fan-out, and a
    /// process that merely finished has not decided which of those it was.
    ///
    /// `usage` and `trim_record` are the two columns this writer does not own. The usage summer
    /// ([`set_step_usage`](PgStore::set_step_usage)) and the prompt assembler
    /// ([`set_step_prompt`](PgStore::set_step_prompt)) write them earlier in the step's life, so a
    /// `None` here means "leave what they wrote" - `COALESCE($3, usage)`, the same idiom
    /// `set_step_usage` uses for its digest. Every other field overwrites, `None` included:
    /// `verify_outcome` of a re-run that did not verify is genuinely absent.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when the step does not exist and
    /// [`StoreError::Fenced`] when it does and its run does not carry `fence`'s lease, told apart
    /// by `step_exists`' follow-up read on a miss (`interrupt_step`'s shape). `set_step_usage`'s
    /// locking CTE (MOD-40 blueprint B2, MOD-77 plan D2): the step, then its run.
    async fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> Result<()> {
        let updated = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 \
                    AND r.lease_owner IS NOT DISTINCT FROM $8 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET exit_code        = $2, \
                    usage            = COALESCE($3, usage), \
                    trim_record      = COALESCE($4, trim_record), \
                    verify_outcome   = $5, \
                    verify_exit_code = $6, \
                    finished_at      = $7 \
               FROM locked \
              WHERE run_step.id = locked.id",
            step.as_uuid(),
            outcome.exit_code,
            outcome.usage,
            outcome.trim_record,
            outcome.verify_outcome.map(VerifyOutcome::as_str),
            outcome.verify_exit_code,
            outcome.finished_at,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if updated == 1 {
            return Ok(());
        }
        Err(Box::pin(fenced_or_missing(&self.pool, step)).await)
    }

    /// Plan D89: one compare-and-set `UPDATE`, `running -> failed` with the note.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when there is no such step, told apart
    /// from "not running" by `step_exists`' follow-up read.
    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool> {
        let moved = sqlx::query!(
            "UPDATE run_step \
                SET status = 'failed', gate_note = $2, finished_at = COALESCE(finished_at, $3) \
              WHERE id = $1 AND status = 'running'",
            step.as_uuid(),
            note,
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        step_exists(&mut conn, step).await?;
        Ok(false)
    }

    /// `R-ORCH-2`'s four answers, a compare-and-set on `awaiting_approval` rather than on the
    /// caller's idea of the status: the gate is answered from a pane that may have been open a
    /// while, and a step that moved on in the meantime must say `Ok(false)`, not overwrite.
    ///
    /// The status each answer settles the step at is decided in Rust, so §4.3's table and this
    /// mapping stay one sentence each: `Approved | Skipped -> done`, `Rejected -> failed`,
    /// `Retried -> superseded`. `gate_note` is assigned rather than `COALESCE`d - a second answer
    /// carrying no note clears the first one's - while `finished_at` is `COALESCE`d, because a step
    /// that already finished keeps the instant it finished at.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when no row has that id; the "not
    /// awaiting" answer is `Ok(false)`, which is why the miss needs the follow-up read.
    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let settled = match outcome {
            GateOutcome::Approved | GateOutcome::Skipped => StepStatus::Done,
            GateOutcome::Rejected => StepStatus::Failed,
            GateOutcome::Retried => StepStatus::Superseded,
        };

        let answered = sqlx::query!(
            "UPDATE run_step \
                SET status       = $2, \
                    gate_outcome = $3, \
                    gate_note    = $4, \
                    finished_at  = COALESCE(finished_at, $5) \
              WHERE id = $1 AND status = 'awaiting_approval'",
            step.as_uuid(),
            settled.as_str(),
            outcome.as_str(),
            note.as_deref(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if answered == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// ANA-2 §4.5's bookkeeping, one transaction (plan D6): the whole slot is locked and validated
    /// before the first candidate is touched, so a refused selection writes nothing at all.
    ///
    /// The lock is taken over the **slot** in `id` order rather than over the winner first: two
    /// selections racing on one `(run, position, attempt)` with different winners would otherwise
    /// each hold the other's row and deadlock. A winner that is not in the slot at all is therefore
    /// looked up by a second, unlocked probe, which is the only way to tell plan D14's two answers
    /// apart - an id that names nothing is [`StoreError::NotFound`], an id that names a step of
    /// another position is [`StoreError::Constraint`].
    ///
    /// The losers' `CASE` is blueprint hazard H-13: `selected = false` is recorded for every
    /// candidate, but only `pending`, `awaiting_approval` and `done` move to `superseded` - a
    /// `failed` or `cancelled` loser keeps the status that says *why* it lost. The judge row
    /// (`fanout_index = -1`) gets the same treatment for the same reason: it is settled directly
    /// rather than through [`legal_move`], because §4.5 makes its `done` part of the winner's
    /// outcome and a judge still at `pending` - a human who answered the fan-out themselves - must
    /// not turn the selection into a refusal; but only `pending`, `running` and
    /// `awaiting_approval` are settled. §4.5's judge-failure path (`docs/ANA-2.md:858-862`) is why:
    /// a failed judge parks the run at `awaiting_approval` with the reason in `gate_note`, and
    /// *this method is the human's pick*, so settling it would be the `failed -> done` §4.3 rejects
    /// over the top of the reason that pick was made from. "Nothing is lost" is that sentence.
    ///
    /// The status set is in the `WHERE` rather than a `CASE` over both columns so an unsettleable
    /// judge is not written at all: `run_step` carries the `set_updated_at` trigger
    /// (`0001_init.sql:564-580`), a no-op `UPDATE` would still bump the column the §4.4 cache
    /// cursor rides on, and `MemStore`'s guard leaves the row whole.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` for an unknown `winner`;
    /// [`StoreError::Constraint`] when `winner` is not a candidate of that `(run, position,
    /// attempt)` - the judge row included, `fanout_index >= 0` being what a candidate is - or is
    /// not yet `awaiting_approval | done`.
    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let slot = sqlx::query!(
            r#"
            SELECT id     AS "id: StepId",
                   status AS "status: StepStatus",
                   fanout_index
              FROM run_step
             WHERE run_id = $1 AND position = $2 AND attempt = $3
             ORDER BY id
               FOR UPDATE
            "#,
            run.as_uuid(),
            position,
            attempt,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(row) = slot.iter().find(|row| row.id == winner) else {
            let exists =
                sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", winner.as_uuid())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx)?
                    .is_some();
            return if exists {
                Err(StoreError::Constraint(not_a_fanout_candidate(
                    winner, run, position, attempt,
                )))
            } else {
                Err(StoreError::NotFound {
                    entity: "run_step",
                    id: winner.to_string(),
                })
            };
        };
        if row.fanout_index < 0 {
            return Err(StoreError::Constraint(not_a_fanout_candidate(
                winner, run, position, attempt,
            )));
        }
        if !matches!(row.status, StepStatus::AwaitingApproval | StepStatus::Done) {
            return Err(StoreError::Constraint(winner_is_not_settled(
                winner, row.status,
            )));
        }

        sqlx::query!(
            "UPDATE run_step SET selected = true, status = 'done' WHERE id = $1",
            winner.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run_step \
                SET selected = false, \
                    status   = CASE WHEN status IN ('pending','awaiting_approval','done','stopped') \
                                    THEN 'superseded' ELSE status END \
              WHERE run_id = $1 AND position = $2 AND attempt = $3 \
                AND fanout_index >= 0 AND id <> $4",
            run.as_uuid(),
            position,
            attempt,
            winner.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run_step \
                SET status    = CASE WHEN status = 'stopped' THEN 'superseded' ELSE 'done' END, \
                    gate_note = $4 \
              WHERE run_id = $1 AND position = $2 AND attempt = $3 AND fanout_index < 0 \
                AND status IN ('pending','running','awaiting_approval','stopped')",
            run.as_uuid(),
            position,
            attempt,
            reason.as_deref(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// §4.4's loop half: `pending | awaiting_approval | done -> superseded`, plus M3's
    /// fresh-rerun fallback `stopped -> superseded` (MOD-125 D1), and nothing else: the list is
    /// the law's `-> superseded` column.
    ///
    /// The refusal is the law's table and not a stale compare-and-set, so the follow-up read has
    /// to fetch the *status* rather than a bare `SELECT 1`: it is what
    /// [`illegal_move`] names in the sentence.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] from any
    /// other status.
    async fn supersede_step(&self, step: StepId) -> Result<()> {
        let moved = sqlx::query!(
            "UPDATE run_step SET status = 'superseded' \
              WHERE id = $1 AND status IN ('pending','awaiting_approval','stopped','done')",
            step.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(());
        }

        let current = sqlx::query_scalar!(
            r#"SELECT status AS "status: StepStatus" FROM run_step WHERE id = $1"#,
            step.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match current {
            Some(status) => Err(StoreError::Constraint(illegal_move(
                "run_step",
                status,
                StepStatus::Superseded,
            ))),
            None => Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            }),
        }
    }

    /// `run_step_tree` upserted on the table's own `(run_step_id, repo_id)` key (ANA-2 §4.6): a
    /// step re-preparing a tree it already has replaces the row rather than raising `23505`.
    ///
    /// The step is looked up **before** the batch is judged (plan D14: `NotFound` beats
    /// `Constraint`, the row first and legality second), which is the order
    /// [`MemStore`](htui_core::store::MemStore)'s `check_step_batch` uses: an unknown step carrying
    /// a stray row is `NotFound`, not the `Constraint` the row alone would earn.
    ///
    /// The batch is then checked whole before the first insert, [`WriteStore::append_events`]-style:
    /// a row naming another step is refused in Rust, because `run_step_tree.run_step_id` is bound
    /// from `step` and a stray row would otherwise be written *under the argument's key*, silently
    /// re-homing it. An unknown `repo_id` is the foreign key's `23503`, which [`map_sqlx`] turns
    /// into the same [`StoreError::Constraint`]; the transaction is what makes it write nothing.
    ///
    /// One statement per row rather than one `UNNEST`: a batch naming the same repo twice would be
    /// `ON CONFLICT DO UPDATE`'s "cannot affect row a second time", where
    /// [`MemStore`](htui_core::store::MemStore)'s map simply keeps the last. Batches are one row
    /// per repo in scope.
    ///
    /// An empty slice still runs the existence and fence check (`step_fence`) and writes nothing.
    /// The fence takes the step's update lock (`StepLock::Update`, MOD-77 plan D1), because this
    /// transaction may go on to update `run_step.isolation_path`. It is taken before the run's
    /// share lock, `park_step`'s order.
    ///
    /// The transaction also writes `run_step.isolation_path` (ANA-2 `:903`, plan D33), because a
    /// step has many trees and one isolation path and this is the only call that sees both. The
    /// batch's primary repo wins, else its lowest `repo_id`; the `is_primary` flag is read inside
    /// the same transaction, so a repo promoted concurrently cannot change the answer halfway
    /// through. An empty batch names no tree and the `UPDATE` is skipped, which is what keeps
    /// `upsert_step_tree(step, &[])` a check rather than a write.
    ///
    /// `updated_at` is the `trg_run_step_updated_at` trigger's (`0001_init.sql:574-580`); no write
    /// path sets it by hand, because the §4.4 cache cursor rides on it.
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`]
    /// when the step's run has a `lease_owner` other than `fence`'s (MOD-41 plan D1);
    /// [`StoreError::Constraint`] when a row's `run_step_id` is not `step` or names an unknown
    /// repo.
    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;

        for row in trees {
            if row.run_step_id != step {
                return Err(StoreError::Constraint(row_names_another_step(
                    "run_step_tree",
                    row.run_step_id,
                    step,
                )));
            }
        }

        for row in trees {
            sqlx::query!(
                "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, dirty) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET mode     = EXCLUDED.mode, \
                        path     = EXCLUDED.path, \
                        base_ref = EXCLUDED.base_ref, \
                        dirty    = EXCLUDED.dirty",
                step.as_uuid(),
                row.repo_id.as_uuid(),
                row.mode.as_str(),
                row.path,
                row.base_ref,
                row.dirty,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        // `run_step.isolation_path` (plan D33). The batch's primary repo wins, else its lowest
        // `repo_id`; both halves of that rule are one sort key, `(not primary, repo_id)`, so a
        // project carrying two primaries - which the schema permits - resolves the same way here
        // as it does on `MemStore` rather than to whichever row the caller listed first.
        if !trees.is_empty() {
            let repo_ids: Vec<Uuid> = trees.iter().map(|row| row.repo_id.as_uuid()).collect();
            let primaries = sqlx::query_scalar!(
                "SELECT id FROM repo WHERE id = ANY($1) AND is_primary",
                &repo_ids,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;

            if let Some(row) = trees
                .iter()
                .min_by_key(|row| (!primaries.contains(&row.repo_id.as_uuid()), row.repo_id))
            {
                sqlx::query!(
                    "UPDATE run_step SET isolation_path = $2 WHERE id = $1",
                    step.as_uuid(),
                    row.path,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-145 P15: the fence of [`upsert_step_tree`](WriteStore::upsert_step_tree) (the step's
    /// update lock, then the run's share lock), then the column, unless the step has a tree
    /// (MOD-145 F1 S-L4: the step's update lock holds off `upsert_step_tree`, so no tree slips
    /// in between); `updated_at` is the trigger's.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::set_isolation_path`].
    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;
        let written = sqlx::query!(
            "UPDATE run_step SET isolation_path = $2 \
              WHERE id = $1 \
                AND NOT EXISTS (SELECT 1 FROM run_step_tree WHERE run_step_id = $1)",
            step.as_uuid(),
            path,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        // The fence proved the step is here, so no row written is a step with trees.
        if written == 0 {
            return Err(StoreError::Constraint(step_has_trees(step)));
        }
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-145 P8: under the fence (the step's update lock), the count's sign is judged in Rust
    /// (`chk_run_step_tree_files_changed` is the backstop), the `copy` row of a folder repo is
    /// updated (MOD-145 F1 S-L4: a git repo's `copy` row is [`no_folder_copy`]), and the
    /// step row is touched so `trg_run_step_updated_at` moves the mirror's cursor, as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree)'s `isolation_path` write does.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::record_folder_sync`].
    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;
        if files_changed < 0 {
            return Err(StoreError::Constraint(files_changed_negative(
                files_changed,
            )));
        }
        let written = sqlx::query!(
            "UPDATE run_step_tree SET files_changed = $3 \
              WHERE run_step_id = $1 AND repo_id = $2 AND mode = 'copy' \
                AND repo_id IN (SELECT id FROM repo WHERE vcs = 'folder')",
            step.as_uuid(),
            repo.as_uuid(),
            files_changed,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if written == 0 {
            return Err(StoreError::Constraint(no_folder_copy(step, repo)));
        }
        sqlx::query!(
            "UPDATE run_step SET updated_at = updated_at WHERE id = $1",
            step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// `R-ORCH-11`'s two hashes, on the same key and with the same refusals as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree) - see its doc for why the batch is
    /// checked whole and written row by row.
    ///
    /// `after_hash` is nullable and is assigned rather than `COALESCE`d: the git driver records the
    /// `before` hash when it takes the tree and the `after` hash when it commits, and a second call
    /// carrying `None` means the step produced no commit after all.
    ///
    /// The fence key-share-locks the step and then share-locks its run (`StepLock::KeyShare`,
    /// MOD-77 plan D1, review L1): the lock the inserts' foreign keys take on the step anyway.
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`]
    /// when the step's run has a `lease_owner` other than `fence`'s (MOD-41 plan D1);
    /// [`StoreError::Constraint`] when a row's `run_step_id` is not `step` or names an unknown
    /// repo.
    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::KeyShare).await?;

        for row in commits {
            if row.run_step_id != step {
                return Err(StoreError::Constraint(row_names_another_step(
                    "run_step_commit",
                    row.run_step_id,
                    step,
                )));
            }
        }

        for row in commits {
            sqlx::query!(
                "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash, after_hash) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET before_hash = EXCLUDED.before_hash, \
                        after_hash  = EXCLUDED.after_hash",
                step.as_uuid(),
                row.repo_id.as_uuid(),
                row.before_hash,
                row.after_hash,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-138 M2 D5: `pass_step`'s one-statement shape. The value is judged in Rust first
    /// (`branch_refusal`, `MemStore`'s words), so `chk_run_step_branch` is only the backstop. The
    /// locking CTE takes the step for update and shares its run (MOD-77's step-then-run order),
    /// matching only a `done` step with no decision under `fence`'s lease; the `UPDATE` repeats
    /// `branch IS NULL`, so of two racing decisions the second matches no row. `updated_at` is the
    /// trigger's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`], then [`StoreError::NotFound`] `{ entity: "run_step" }`, then
    /// [`StoreError::Fenced`], told apart from "not done or already decided" by `fenced_miss` on a
    /// miss.
    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool> {
        if let Some(refusal) = branch_refusal(step, branch) {
            return Err(StoreError::Constraint(refusal));
        }
        let written = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 AND s.status = 'done' AND s.branch IS NULL \
                    AND r.lease_owner IS NOT DISTINCT FROM $3 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step SET branch = $2 \
               FROM locked \
              WHERE run_step.id = locked.id AND run_step.branch IS NULL",
            step.as_uuid(),
            branch,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if written == 1 {
            return Ok(true);
        }
        Box::pin(fenced_miss(&self.pool, step, fence)).await
    }

    /// MOD-139 D4 (blueprint §1, P-8): one transaction. The planner step is read `FOR KEY SHARE`
    /// and then the run `FOR SHARE`, the step → run order of MOD-77 (`step_fence`), so an adoption
    /// cannot commit between the fence check and the insert, and a park holding the step cannot
    /// deadlock it. The decisions are made in MemStore's order on what was read; the two `23505`s
    /// map through `run_plan_insert_refused`.
    async fn insert_run_plan(&self, fence: StepFence, plan: NewRunPlan) -> Result<RunPlan> {
        if let Some(refusal) = run_plan_refusal(&plan) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let planner_run = sqlx::query_scalar!(
            r#"SELECT run_id AS "run_id: RunId" FROM run_step WHERE id = $1 FOR KEY SHARE"#,
            plan.planner_step_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let owner = sqlx::query_scalar!(
            r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
            plan.run_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: plan.run_id.to_string(),
        })?;
        if owner != fence.owner() {
            return Err(StoreError::Fenced {
                step: plan.planner_step_id,
            });
        }
        if planner_run != Some(plan.run_id) {
            return Err(StoreError::Constraint(planner_not_in_run(
                plan.planner_step_id,
                plan.run_id,
            )));
        }
        let row = sqlx::query_as!(
            RunPlan,
            r#"
            INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position,
                                  body, digest)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING id              AS "id: RunPlanId",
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
            "#,
            plan.id.as_uuid(),
            plan.run_id.as_uuid(),
            plan.revision,
            plan.planner_step_id.as_uuid(),
            plan.scope.as_str(),
            plan.base_position,
            &plan.body,
            &plan.digest,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| run_plan_insert_refused(err, &plan))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-139 M2 D9 (blueprint §1.5): one transaction, every refusal before the first write. The
    /// planner is read first and alone under the update lock, then the run under a share lock
    /// (byte-identical to `insert_run_plan`'s run read), so the step → run order holds and the
    /// update lock is taken up front: `pg_criteria.rs::admit_plan_takes_the_step_first` and
    /// `pg_criteria.rs::admit_plan_locks_the_step_for_update_up_front` pin both. The part rows'
    /// foreign key then takes a key-share lock on the planner, which conflicts with nothing this
    /// transaction holds.
    async fn admit_plan(&self, fence: StepFence, admission: PlanAdmission) -> Result<RunPlan> {
        if let Some(refusal) = plan_admission_refusal(&admission) {
            return Err(StoreError::Constraint(refusal));
        }
        let (run, planner) = (admission.run_id, admission.planner_step_id);
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let planner_row = sqlx::query!(
            r#"SELECT run_id AS "run_id: RunId", status AS "status: StepStatus"
                 FROM run_step WHERE id = $1 FOR NO KEY UPDATE"#,
            planner.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let owner = sqlx::query_scalar!(
            r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if owner != fence.owner() {
            return Err(StoreError::Fenced { step: planner });
        }
        let status = match planner_row {
            Some(row) if row.run_id == run => row.status,
            _ => {
                return Err(StoreError::Constraint(planner_not_in_run(planner, run)));
            }
        };
        if status != StepStatus::Running {
            return Err(StoreError::Constraint(planner_not_running(planner, status)));
        }
        if let PlanToAdmit::Proposed(id) = &admission.plan {
            let proposed = sqlx::query!(
                r#"SELECT run_id AS "run_id: RunId", planner_step_id AS "planner_step_id: StepId",
                          status AS "status: PlanStatus"
                     FROM run_plan WHERE id = $1 FOR UPDATE"#,
                id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            match proposed {
                Some(row) if row.run_id == run && row.planner_step_id == planner => {
                    if !row.status.can_move_to(PlanStatus::Admitted) {
                        return Err(StoreError::Constraint(plan_not_proposed(*id, row.status)));
                    }
                }
                _ => {
                    return Err(StoreError::Constraint(plan_not_this_planners(*id, planner)));
                }
            }
        }
        let admitted = sqlx::query_scalar!(
            r#"SELECT MIN(revision) AS "revision" FROM run_plan
                WHERE planner_step_id = $1 AND status = 'admitted'"#,
            planner.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(revision) = admitted {
            return Err(StoreError::Constraint(planner_already_admitted(
                planner, revision,
            )));
        }
        for (i, part) in admission.parts.iter().enumerate() {
            // An earlier part of this admission holds its slot as surely as a stored row does
            // (MemStore's rule); the unique index would refuse it at the insert, worded raw.
            let earlier = admission.parts[..i].iter().any(|row| {
                (row.run_id, row.position, row.attempt, row.fanout_index)
                    == (part.run_id, part.position, part.attempt, part.fanout_index)
            });
            let taken = earlier
                || sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM run_step WHERE run_id = $1 AND position = $2
                                         AND attempt = $3 AND fanout_index = $4) AS "taken!""#,
                    part.run_id.as_uuid(),
                    part.position,
                    part.attempt,
                    part.fanout_index,
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            if taken {
                return Err(StoreError::Constraint(step_slot_is_taken(
                    part.run_id,
                    part.position,
                    part.attempt,
                    part.fanout_index,
                )));
            }
        }

        let row = match admission.plan {
            PlanToAdmit::New(plan) => sqlx::query_as!(
                RunPlan,
                r#"
                INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, status,
                                      base_position, base_refs, body, digest)
                VALUES ($1, $2, $3, $4, $5, 'admitted', $6, $7, $8, $9)
                RETURNING id              AS "id: RunPlanId",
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
                "#,
                plan.id.as_uuid(),
                plan.run_id.as_uuid(),
                plan.revision,
                plan.planner_step_id.as_uuid(),
                plan.scope.as_str(),
                plan.base_position,
                &admission.base_refs,
                &plan.body,
                &plan.digest,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(|err| run_plan_insert_refused(err, &plan))?,
            PlanToAdmit::Proposed(id) => sqlx::query_as!(
                RunPlan,
                r#"
                UPDATE run_plan SET status = 'admitted', base_refs = $2 WHERE id = $1
                RETURNING id              AS "id: RunPlanId",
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
                "#,
                id.as_uuid(),
                &admission.base_refs,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?,
        };
        for new in admission.parts {
            // `create_step`'s statement verbatim, so its offline entry serves both.
            sqlx::query_as!(
                RunStep,
                r#"
            INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name,
                                  agent_id, model, status, role, parent_step_id, node_key)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9, $10, $11)
            RETURNING id                  AS "id: StepId",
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
            "#,
                new.id.as_uuid(),
                new.run_id.as_uuid(),
                new.position,
                new.attempt,
                new.fanout_index,
                new.phase_name,
                new.agent_id.map(AgentId::as_uuid),
                new.model,
                new.role.as_str(),
                new.parent_step_id.map(StepId::as_uuid),
                new.node_key,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        let moved = sqlx::query!(
            "UPDATE run_step SET status = 'done', finished_at = COALESCE(finished_at, $2) \
              WHERE id = $1 AND status = 'running'",
            planner.as_uuid(),
            admission.at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if moved != 1 {
            return Err(StoreError::Backend(format!(
                "planner step {planner} moved under its admission lock"
            )));
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-139 M2 D9, D11: the planner under `step_fence`'s update lock (not found, then fenced),
    /// then one `UPDATE` of its proposed and admitted plans; `trg_run_plan_updated_at` moves each
    /// `updated_at`.
    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, planner_step, fence, StepLock::Update).await?;
        let moved = sqlx::query!(
            "UPDATE run_plan SET status = 'abandoned' \
              WHERE planner_step_id = $1 AND status IN ('proposed', 'admitted')",
            planner_step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(u32::try_from(moved).unwrap_or(u32::MAX))
    }

    /// One `command_run` row, every column the caller's (plan D31).
    ///
    /// A transaction for one insert, and not the bare `execute` a single statement would allow,
    /// because the step check is a second statement and the contract orders the two: an unknown
    /// step must be [`StoreError::NotFound`] and not the `23503` the insert alone would raise.
    /// `step_exists` is the same check the two batch upserts run, in the same place and for the
    /// same reason.
    ///
    /// No `RETURNING`: the row has no column the server fills in - `queued_at`'s `DEFAULT now()`
    /// is never reached, because the seam takes that instant from the caller like every other one
    /// (blueprint F-S) - so the stored row *is* the argument. Building it in Rust is both cheaper
    /// than a round trip and the only way to promise that `MemStore` answers identically.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] for an
    /// unknown `box_id` (`23503`) and for an `id` the table already holds (`23505`).
    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_exists(&mut tx, new.run_step_id).await?;

        sqlx::query!(
            "INSERT INTO command_run (id, run_step_id, box_id, class, command, cwd, status, \
             exit_code, output, queued_at, started_at, finished_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            new.id.as_uuid(),
            new.run_step_id.as_uuid(),
            new.box_id.as_uuid(),
            new.class,
            new.command,
            new.cwd,
            new.status.as_str(),
            new.exit_code,
            new.output,
            new.queued_at,
            new.started_at,
            new.finished_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(CommandRun::from(new))
    }

    /// A step's `command_run` rows in `(queued_at, id)` order; an unknown step reads empty.
    ///
    /// A `SELECT` in `pg::write` rather than beside its twin `step_trees` in `pg::read`, because
    /// the trait puts it on [`WriteStore`]: `command_run` is not a mirrored table, so there was
    /// nowhere else to carry a read the conformance suite - written against `WriteStore` alone -
    /// can reach.
    ///
    /// The `id` tiebreak is load-bearing. Two verify runs of one step can share a `queued_at`
    /// truncated to microseconds, and ids are UUIDv7, so ordering by `(queued_at, id)` breaks that
    /// tie by mint time rather than by whatever order the heap hands back.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>> {
        sqlx::query_as!(
            CommandRun,
            r#"
            SELECT id          AS "id: CommandRunId",
                   run_step_id AS "run_step_id: StepId",
                   box_id      AS "box_id: BoxId",
                   class,
                   command,
                   cwd,
                   status      AS "status: CommandRunStatus",
                   exit_code,
                   output,
                   queued_at,
                   started_at,
                   finished_at
              FROM command_run WHERE run_step_id = $1 ORDER BY queued_at, id
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The document at `max(version) + 1` for its `(item, kind)`, allocated **under the item's row
    /// lock** (plan D6): two writers arriving together serialise on that lock, so the second one's
    /// `MAX(version)` already sees the first one's row and no version is ever handed out twice.
    ///
    /// The lock is on `item` rather than on `document`, because the row the second writer must wait
    /// for does not exist yet - there is nothing in `document` to lock. `SELECT ... FOR UPDATE` on
    /// the parent is the only row both writers are guaranteed to contend on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }`; [`StoreError::Constraint`] on a duplicate id
    /// or a `created_by` / `produced_by_step_id` that names no row (`23503`).
    async fn write_document(&self, new: NewDocument) -> Result<Document> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!(
            "SELECT 1 FROM item WHERE id = $1 FOR UPDATE",
            new.item_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: new.item_id.to_string(),
        })?;

        let written = insert_document(&mut tx, new).await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// MOD-147 D2: the owner document at `max(version) + 1` for its `(project, kind)` among the
    /// project's owner documents, allocated under the project's row lock as
    /// [`write_document`](WriteStore::write_document) allocates under the item's. `FOR NO KEY
    /// UPDATE` serialises two owner-document writers without blocking a concurrent `mint_item`'s
    /// `FOR KEY SHARE` on the same row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "project" }`; [`StoreError::Constraint`] on a duplicate
    /// id (`23505`, any document) or a `created_by` that names no row (`23503`).
    async fn write_owner_document(&self, new: NewOwnerDocument) -> Result<OwnerDocument> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!(
            "SELECT 1 FROM project WHERE id = $1 FOR NO KEY UPDATE",
            new.project_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: new.project_id.to_string(),
        })?;

        let written = sqlx::query_as!(
            OwnerDocument,
            r#"
            INSERT INTO document (id, project_id, item_id, kind, version, title, body,
                                  produced_by_step_id, created_by, created_at)
            SELECT $1, $2, NULL, $3, COALESCE(MAX(version), 0) + 1, $4, $5, NULL, $6, $7
              FROM document WHERE project_id = $2 AND item_id IS NULL AND kind = $3
            RETURNING id                  AS "id: htui_core::model::DocumentId",
                      project_id          AS "project_id: ProjectId",
                      kind,
                      version,
                      title,
                      body,
                      produced_by_step_id AS "produced_by_step_id: StepId",
                      created_by          AS "created_by: UserId",
                      created_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.kind,
            new.title,
            new.body,
            new.created_by.as_uuid(),
            new.created_at,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// §4.8's promotion, one transaction (plan D6): the step and its run are lifted to
    /// `awaiting_approval` together, so no reader sees a gated step under a running run; the
    /// item's `needs you` is derived from the run (MOD-144).
    ///
    /// The refusal is **this writer's own rule, not §4.3's table**: `running -> awaiting_approval`
    /// is a legal step move, but a step still running has produced nothing to promote. Only `failed`
    /// and `awaiting_approval` promote - the first is `R-ORCH-5`'s "take this one over by hand", the
    /// second is idempotence for a second click. [`step_is_not_promotable`] is the sentence, which
    /// is why [`legal_move`] is not called here.
    ///
    /// The run is moved by compare-and-set rather than unconditionally: a run already at
    /// `awaiting_approval` (a second promotion in the same gate) matches nothing and is left
    /// alone, the same zero-rows-tolerated shape as the `open -> blocked` of
    /// [`claim_run`](WriteStore::claim_run)'s missing-tags branch, the one item write `claim_run`
    /// has left since MOD-144.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] when the step
    /// is at any other status, or its run is terminal. Both are decided under the two row locks and
    /// before the first write.
    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(row) = sqlx::query!(
            r#"
            SELECT s.status  AS "step_status: StepStatus",
                   r.id      AS "run_id: RunId",
                   r.status  AS "run_status: RunStatus"
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE s.id = $1
               FOR UPDATE OF s, r
            "#,
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        };

        if !matches!(
            row.step_status,
            StepStatus::Failed | StepStatus::AwaitingApproval
        ) {
            return Err(StoreError::Constraint(step_is_not_promotable(
                step,
                row.step_status,
            )));
        }
        if row.run_status.is_terminal() {
            return Err(StoreError::Constraint(run_is_terminal(
                row.run_id,
                row.run_status,
            )));
        }

        sqlx::query!(
            "UPDATE run_step SET status = 'awaiting_approval', promoted_at = $2 WHERE id = $1",
            step.as_uuid(),
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run SET status = 'awaiting_approval' WHERE id = $1 AND status = 'running'",
            row.run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-37 M5: one `UPDATE`; `trg_run_step_updated_at` moves `updated_at`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when no row has that id.
    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()> {
        let written = sqlx::query!(
            "UPDATE run_step SET opening = $2 WHERE id = $1",
            step.as_uuid(),
            opening.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if written == 1 {
            Ok(())
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// MOD-37 R-5: one fenced compare-and-set, `running -> done` with `gate_outcome = 'skipped'`.
    /// `finish_step`'s locking CTE (MOD-77 plan D2), with `status = 'running'` in the CTE, so a
    /// park committed first matches no row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`, then [`StoreError::Fenced`], told apart
    /// from "not running" by `fenced_miss` on a miss.
    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let moved = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 AND s.status = 'running' \
                    AND r.lease_owner IS NOT DISTINCT FROM $4 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET status = 'done', gate_outcome = 'skipped', \
                    gate_note = COALESCE($2, gate_note), \
                    finished_at = COALESCE(finished_at, $3) \
               FROM locked \
              WHERE run_step.id = locked.id AND run_step.status = 'running'",
            step.as_uuid(),
            note,
            at,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }
        Box::pin(fenced_miss(&self.pool, step, fence)).await
    }

    /// MOD-37 R-5: the gate's park, one transaction in `promote_step`'s shape. The step and its
    /// run are read under `FOR UPDATE`, and every refusal is decided before the first `UPDATE`,
    /// so a refused park rolls back having written nothing. The run statement is
    /// `promote_step`'s; the item is not written (MOD-144: its `needs you` is the run's).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`].
    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(row) = sqlx::query!(
            r#"
            SELECT s.status      AS "step_status: StepStatus",
                   r.id          AS "run_id: RunId",
                   r.status      AS "run_status: RunStatus",
                   r.lease_owner AS "lease_owner?"
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE s.id = $1
               FOR UPDATE OF s, r
            "#,
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        };

        if row.lease_owner != fence.owner() {
            return Err(StoreError::Fenced { step });
        }
        if row.step_status != StepStatus::Running {
            return Ok(ParkOutcome::StepMoved);
        }
        if row.run_status != RunStatus::Running {
            return Ok(ParkOutcome::RunMoved);
        }

        sqlx::query!(
            "UPDATE run_step SET status = 'awaiting_approval' WHERE id = $1",
            step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run SET status = 'awaiting_approval' WHERE id = $1 AND status = 'running'",
            row.run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(ParkOutcome::Parked)
    }

    /// §4.3's failure row: `queued | running | awaiting_approval | stopped | waiting -> failed`,
    /// with the reason and the caller's instant.
    ///
    /// `finished_at` is `COALESCE`d rather than assigned, so a run that already stamped a finish
    /// (a `cancelled` racing a `failed` is not possible under the law, but a re-`finish` is) keeps
    /// the first instant. `failure` is assigned: the newest reason is the one the pane shows.
    ///
    /// The five statuses in the `WHERE` are exactly [`RunStatus::can_move_to`]'s `-> Failed`
    /// column, so the compare-and-set *is* the law, and like
    /// [`supersede_step`](WriteStore::supersede_step) the follow-up read fetches the **status**
    /// rather than a bare `SELECT 1`: it is what [`illegal_move`] names in the sentence.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] when the run is
    /// already terminal.
    async fn fail_run(&self, run: RunId, failure: &str, at: DateTime<Utc>) -> Result<()> {
        let moved = sqlx::query!(
            "UPDATE run SET status = 'failed', failure = $2, \
                            finished_at = COALESCE(finished_at, $3) \
              WHERE id = $1 AND status IN ('queued','running','awaiting_approval','stopped','waiting')",
            run.as_uuid(),
            failure,
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(());
        }

        let current = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1"#,
            run.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match current {
            Some(status) => Err(StoreError::Constraint(illegal_move(
                "run",
                status,
                RunStatus::Failed,
            ))),
            None => Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            }),
        }
    }

    /// Plan M2 D7: the run's terminal move, one transaction (`finish_run_on`).
    ///
    /// [`promote_step`](WriteStore::promote_step) is the template: the run is taken `FOR UPDATE`
    /// and every refusal is decided under the lock and before the `UPDATE`. The item is not
    /// written (MOD-144): its progress is derived from its latest graph run.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] with
    /// [`finish_run_needs_a_terminal_status`] for a non-terminal `to`, with
    /// [`failure_disagrees_with_status`] when `failure` and `to` disagree, and with
    /// [`illegal_move`]'s sentence when the run is already terminal.
    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        finish_run_on(&mut tx, run, to, failure, at).await?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-133 D6: `run`'s records ordered by `repo_id` (Postgres orders `uuid` by its bytes, as
    /// `MemStore`'s `RepoId` key does).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>> {
        sqlx::query_as!(
            Integration,
            r#"
            SELECT run_id        AS "run_id: RunId",
                   repo_id       AS "repo_id: RepoId",
                   project_id    AS "project_id: ProjectId",
                   mode          AS "mode: IntegrateMode",
                   remote,
                   target_branch,
                   state         AS "state: IntegrationState",
                   refusal,
                   landed_hash,
                   pr_ref,
                   pr_url,
                   created_at,
                   updated_at
              FROM integration
             WHERE run_id = $1
             ORDER BY repo_id
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-133 D6: one statement. Its first CTE locks every takeable record, the run joined for its
    /// `executing_box_id`, in `(run_id, repo_id)` order `FOR UPDATE OF g SKIP LOCKED`; the `UPDATE`
    /// then stamps the lease on exactly the rows it holds. Expiry is judged, and the new one
    /// stamped, by `clock_timestamp()`, as [`take_lease`](WriteStore::take_lease) does.
    ///
    /// A take never waits on a row lock (the sweep rule of blueprint A-5): a record another take
    /// holds is not this take's, so the walk's take of one run and the sweep's take of the whole box
    /// cannot deadlock (`40P01`) over records of one run. A lock taken on a row a concurrent take
    /// has just committed re-checks the `WHERE` against that committed row, so a record freshly
    /// leased to another owner is not leased again: no record goes to two owners.
    ///
    /// MOD-133 M3 D5: a `pull_request` record with a `landed_hash` (its run branch pushed) is never
    /// taken, whatever its lease: it waits for MOD-134 to open the pull request.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read.
    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>> {
        let ttl = lease_ttl_micros(ttl)?;
        sqlx::query_as!(
            Integration,
            r#"
            WITH c AS (
                SELECT g.run_id, g.repo_id
                  FROM integration g
                  JOIN run r ON r.id = g.run_id
                 WHERE r.executing_box_id = $1
                   AND g.state = 'pending'
                   AND NOT (g.mode = 'pull_request' AND g.landed_hash IS NOT NULL)
                   AND ($4::uuid IS NULL OR g.run_id = $4)
                   AND (g.lease_owner = $2 OR g.lease_owner IS NULL
                        OR g.lease_expires_at IS NULL OR g.lease_expires_at <= clock_timestamp())
                 ORDER BY g.run_id, g.repo_id
                   FOR UPDATE OF g SKIP LOCKED
            ),
            taken AS (
                UPDATE integration g
                   SET lease_box_id     = $1,
                       lease_owner      = $2,
                       lease_expires_at = clock_timestamp() + $3::bigint * interval '1 microsecond'
                  FROM c
                 WHERE g.run_id = c.run_id
                   AND g.repo_id = c.repo_id
             RETURNING g.*
            )
            SELECT run_id        AS "run_id: RunId",
                   repo_id       AS "repo_id: RepoId",
                   project_id    AS "project_id: ProjectId",
                   mode          AS "mode: IntegrateMode",
                   remote,
                   target_branch,
                   state         AS "state: IntegrationState",
                   refusal,
                   landed_hash,
                   pr_ref,
                   pr_url,
                   created_at,
                   updated_at
              FROM taken
             ORDER BY run_id, repo_id
            "#,
            box_id.as_uuid(),
            owner,
            ttl,
            run.map(RunId::as_uuid),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-133 D6: one `UPDATE` guarded by `state = 'pending' AND lease_owner = $3`; a row it
    /// does not match (lost lease, settled, unknown) is `Ok(false)` with nothing written.
    ///
    /// MOD-133 M3 D5: [`LandOutcome::Pushed`] keeps the record `pending` with `landed_hash` set,
    /// and its `UPDATE` also requires `mode = 'pull_request'` (`$7`), so a pushed outcome on any
    /// other mode's record is `Ok(false)` too.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool> {
        let pushed = matches!(outcome, LandOutcome::Pushed { .. });
        let (state, landed_hash, refusal) = match outcome {
            LandOutcome::Landed { hash } => (IntegrationState::Landed, Some(hash.as_str()), None),
            LandOutcome::Pushed { hash } => (IntegrationState::Pending, Some(hash.as_str()), None),
            LandOutcome::Refused { reason } => {
                (IntegrationState::Refused, None, Some(reason.as_str()))
            }
        };
        let settled = sqlx::query!(
            "UPDATE integration \
                SET state            = $4, \
                    landed_hash      = $5, \
                    refusal          = $6, \
                    lease_box_id     = NULL, \
                    lease_owner      = NULL, \
                    lease_expires_at = NULL \
              WHERE run_id = $1 AND repo_id = $2 \
                AND state = 'pending' AND lease_owner = $3 \
                AND (NOT $7::boolean OR mode = 'pull_request')",
            run.as_uuid(),
            repo.as_uuid(),
            owner,
            state as IntegrationState,
            landed_hash,
            refusal,
            pushed,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(settled == 1)
    }

    /// MOD-133 M2 E5: one `UPDATE` of `run`'s `refused` records back to `pending`, `refusal` and
    /// the lease cleared (`chk_integration_refusal` holds: no `refused` row is left with a null
    /// refusal, no `pending` one with a reason); `trg_integration_updated_at` moves `updated_at`.
    /// A run with nothing refused moves nothing and answers `0`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn retry_landing(&self, run: RunId) -> Result<usize> {
        let moved = sqlx::query!(
            "UPDATE integration \
                SET state            = 'pending', \
                    refusal          = NULL, \
                    lease_box_id     = NULL, \
                    lease_owner      = NULL, \
                    lease_expires_at = NULL \
              WHERE run_id = $1 AND state = 'refused'",
            run.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(usize::try_from(moved).unwrap_or(usize::MAX))
    }

    /// MOD-132 M2 P5: one transaction: the run's fence (`collect_fence`, naming the prepare row),
    /// the repo read `FOR KEY SHARE` (an unknown one is the shared sentence, not the driver's
    /// `23503`), then the insert, `ON CONFLICT DO NOTHING`.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::record_prepared`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool> {
        if let Some(refusal) = row.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, row.run_id, PREPARE_KEY).await?;
        let repo = sqlx::query_scalar!(
            r#"SELECT id AS "id: RepoId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
            row.repo_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if repo.is_none() {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.repo_id",
                row.repo_id,
                "repo",
            )));
        }
        let inserted = sqlx::query!(
            "INSERT INTO run_collect (run_id, repo_id, target_dir, run_branch, base, local_branch) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (run_id, repo_id) DO NOTHING",
            row.run_id.as_uuid(),
            row.repo_id.as_uuid(),
            row.target_dir,
            row.run_branch,
            row.base,
            row.local_branch,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(inserted == 1)
    }

    /// MOD-132 M2 P5: `run`'s rows ordered by `repo_id` (Postgres orders `uuid` by its bytes, as
    /// `MemStore`'s `RepoId` key does). Read on the pool.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; [`StoreError::Backend`] for a stored
    /// consent that does not decode.
    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>> {
        sqlx::query_as!(
            RunCollectRow,
            r#"
            SELECT run_id         AS "run_id: RunId",
                   repo_id        AS "repo_id: RepoId",
                   target_dir,
                   run_branch,
                   base,
                   local_branch,
                   state          AS "state: CollectState",
                   tip,
                   rewritten_from,
                   local_tip,
                   config_paths,
                   refusal,
                   consent,
                   requested_by   AS "requested_by: UserId",
                   requested_at,
                   updated_at
              FROM run_collect
             WHERE run_id = $1
             ORDER BY repo_id
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(RunCollectRow::into_model)
        .collect()
    }

    /// MOD-132 M2 P8: one transaction: the fence (naming the collect row), then `prepared ->
    /// waiting`, stamped at the store's clock.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::await_collect`] lists, and whatever the driver reports, through
    /// [`map_sqlx`].
    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, run, COLLECT_KEY).await?;
        let moved = sqlx::query!(
            "UPDATE run_collect SET state = 'waiting', updated_at = clock_timestamp() \
              WHERE run_id = $1 AND state = 'prepared'",
            run.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(usize::try_from(moved).unwrap_or(usize::MAX))
    }

    /// MOD-132 M2 P10: one transaction in MemStore's order: the run read `FOR SHARE` (a park or
    /// an unpark racing the request waits for it), its status, the user, then the one `UPDATE`.
    /// The consents travel as one JSON object keyed by repo id, the first consent naming a repo
    /// winning; `->` answers `NULL` for a repo with none.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::request_collect`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect> {
        let mut by_repo = serde_json::Map::new();
        for (repo, consent) in consents {
            let key = repo.as_uuid().to_string();
            if !by_repo.contains_key(&key) {
                let value = serde_json::to_value(consent).map_err(|error| {
                    StoreError::Backend(format!("a collect consent does not encode: {error}"))
                })?;
                by_repo.insert(key, value);
            }
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let status = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1 FOR SHARE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if status != RunStatus::AwaitingApproval {
            return Ok(RequestCollect::RunNotWaiting);
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            user.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.requested_by",
                user,
                "app_user",
            )));
        }
        let moved = sqlx::query!(
            "UPDATE run_collect \
                SET state        = 'requested', \
                    refusal      = NULL, \
                    consent      = $2::jsonb -> repo_id::text, \
                    requested_by = $3, \
                    requested_at = $4, \
                    updated_at   = $4 \
              WHERE run_id = $1 AND state IN ('waiting', 'needs_consent', 'refused')",
            run.as_uuid(),
            Value::Object(by_repo),
            user.as_uuid(),
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(if moved == 0 {
            RequestCollect::NothingToCollect
        } else {
            RequestCollect::Requested(usize::try_from(moved).unwrap_or(usize::MAX))
        })
    }

    /// MOD-132 M2 P10: the box's parked runs with a `requested` row, by `(queued_at, id)`; the
    /// first `EXISTS` is served by `idx_run_collect_requested`. R1 F2: also a parked run with at
    /// least one row and every row home (`collected` or `nothing`), read through the primary
    /// key's `run_id` prefix. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"
            SELECT r.id AS "id: RunId"
              FROM run r
             WHERE r.status = 'awaiting_approval' AND r.executing_box_id = $1
               AND (EXISTS (SELECT 1 FROM run_collect c
                             WHERE c.run_id = r.id AND c.state = 'requested')
                    OR (EXISTS (SELECT 1 FROM run_collect c WHERE c.run_id = r.id)
                        AND NOT EXISTS (SELECT 1 FROM run_collect c
                                         WHERE c.run_id = r.id
                                           AND c.state NOT IN ('collected', 'nothing'))))
             ORDER BY r.queued_at, r.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-132 M2 P9: one transaction: the fence (naming the collect row), then the `requested`
    /// row's move with every outcome fact overwritten and the consent cleared.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::settle_collect`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Some(refusal) = outcome.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        let (tip, rewritten_from, config_paths, refusal): (
            Option<&str>,
            Option<&str>,
            &[String],
            Option<&str>,
        ) = match outcome {
            CollectSettle::Collected { tip } => (Some(tip), None, &[], None),
            CollectSettle::Nothing => (None, None, &[], None),
            CollectSettle::NeedsConsent {
                tip,
                rewritten_from,
                config_paths,
                ..
            } => (Some(tip), rewritten_from.as_deref(), config_paths, None),
            CollectSettle::Refused { reason } => (None, None, &[], Some(reason)),
        };
        // MOD-132 M3 P1: only `needs_consent` holds a local tip; every other settle clears it.
        let local_tip = match outcome {
            CollectSettle::NeedsConsent { local_tip, .. } => local_tip.as_deref(),
            CollectSettle::Collected { .. }
            | CollectSettle::Nothing
            | CollectSettle::Refused { .. } => None,
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, run, COLLECT_KEY).await?;
        let moved = sqlx::query!(
            "UPDATE run_collect \
                SET state          = $3, \
                    tip            = $4, \
                    rewritten_from = $5, \
                    local_tip      = $6, \
                    config_paths   = $7, \
                    refusal        = $8, \
                    consent        = NULL, \
                    updated_at     = $9 \
              WHERE run_id = $1 AND repo_id = $2 AND state = 'requested'",
            run.as_uuid(),
            repo.as_uuid(),
            outcome.state().as_str(),
            tip,
            rewritten_from,
            local_tip,
            config_paths,
            refusal,
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(moved == 1)
    }

    /// `R-TUI-9`'s close-out: [`close_out_accepted`](WriteStore::close_out_accepted) with no
    /// re-confirmations (MOD-135 S8), whose body this is.
    ///
    /// # Errors
    ///
    /// Every error of [`close_out_accepted`](WriteStore::close_out_accepted) but its citation
    /// refusals.
    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        Box::pin(self.close_out_accepted(
            item,
            &CloseOutAccept::new(resolution, names),
            summary,
            commits,
        ))
        .await
    }

    /// `R-TUI-9`'s close-out as a person accepted it on the checklist (MOD-135 S8): the summary,
    /// the commits, the link, the re-confirmed citations and the item's move to `closed`, one
    /// transaction (plan D6), refused while any run of the item is still active.
    ///
    /// The item's row is taken `FOR UPDATE` before any read the close-out decides on (after the
    /// named `duplicate`'s advisory lock and, in id order, the named item's `FOR KEY SHARE`:
    /// MOD-150 M2 D4, review L1) and held to the commit, which is what makes the
    /// three effects one act rather than three: it is the lock
    /// [`write_document`](WriteStore::write_document) needs to allocate the summary's version, and
    /// it is also what stops a [`create_run`](WriteStore::create_run) from starting a run of this
    /// item between the live-run probe and the `UPDATE` (MOD-144: `create_run` takes the same
    /// lock), so the latest graph run the law reads cannot move under it either.
    ///
    /// The live-run probe orders by `(queued_at, id)` rather than taking any row, so the run the
    /// sentence names is the same one [`MemStore`](htui_core::store::MemStore) names: with two
    /// live runs the backends would otherwise disagree about which is "in the way".
    ///
    /// Every commit row's step is probed by `step_exists`, because the foreign key would make an
    /// unknown step [`StoreError::Constraint`] where the contract says [`StoreError::NotFound`].
    /// An unknown **repo** is left to the key (`23503`), which [`map_sqlx`] turns into
    /// `Constraint`; it is raised at the insert rather than before it, and the transaction is what
    /// makes the difference unobservable - nothing has been committed when it fires.
    ///
    /// The insert is `insert_document` and not the trait method, which would open a transaction
    /// of its own; the closing `UPDATE` is [`transition`](WriteStore::transition)'s statement with
    /// `closed_at` fixed, since `closed` is terminal by construction here. Its `AND status = $2`
    /// cannot miss under the row lock, and is kept as the assertion that it cannot.
    ///
    /// Guard order, every guard before any write (S8): `NotFound` item, live run, summary kind,
    /// summary item, `closes_from`, landed work (S4: the latest graph run's records, read under
    /// the item lock; nothing moves a record out of `landed`, so they need no lock of their own),
    /// the MOD-150 link rule, each accepted citation in the order given, then the commit steps.
    /// Each citation is read as [`reconfirm`](WriteStore::reconfirm) reads it, the requirement
    /// `FOR SHARE`, so a concurrent amend's `FOR UPDATE` either waits for this commit or commits
    /// first and this answers [`reconfirm_saw_another_version`]. Those share locks are taken in id
    /// order **before** the item row (MOD-135 R1a): an amend decided by this very item holds the
    /// requirement `FOR UPDATE` and then takes `FOR KEY SHARE` on the item for its inserts' foreign
    /// keys, so the item-first order deadlocked against it (`40P01`). Writes, in order: the
    /// document, the commits, the link, the re-stamps (each to the version the person saw) and the
    /// item.
    ///
    /// That order opens a cycle with [`delete_project`](WriteStore::delete_project) (MOD-135 R2a):
    /// it holds the project's items, then its cascade needs the requirements `FOR UPDATE`, and
    /// Postgres aborts the close-out waiting on its item. Up to `CLOSE_OUT_ATTEMPTS` runs of the
    /// whole transaction, which writes nothing before its commit; the next one waits for the
    /// delete and answers `NotFound` for the item. The constant is named rather than linked: it is
    /// private and this doc comment is public.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }`, `{ entity: "item_requirement" }` for an
    /// accepted citation that is not live ([`citation_key`]), or `{ entity: "run_step" }` for a
    /// commit row naming a step that does not exist; [`StoreError::Constraint`] when a run of the
    /// item is live (`queued | running | awaiting_approval | stopped`), when `summary.kind` is not
    /// `summary`, when `summary.item_id` is not `item`, when `resolution` does not close the item
    /// under ANA-35 §7.1's law ([`Resolution::closes_from`]: `done`/`concluded` need an `open`
    /// item whose latest graph run is `done`; [`resolution_not_closable`] names its
    /// [`ItemState`]), when `done`/`concluded` would close over an unlanded record of that run
    /// ([`close_out_landed_refusal`]), on the MOD-150 link rule, for an accepted `addresses` /
    /// `reserves` citation of a withdrawn requirement ([`withdrawn_requirement_cited`]) or of a
    /// requirement now at another version than the one seen
    /// ([`reconfirm_saw_another_version`]), when a commit row names an unknown repo, or when the
    /// summary duplicates a document id or names an unknown `created_by` /
    /// `produced_by_step_id`. No refusal writes anything. [`StoreError::Backend`] with the
    /// driver's `40P01` when every attempt lost a deadlock.
    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        let mut attempt = 1;
        loop {
            match Box::pin(self.close_out_accepted_once(item, accept, summary.clone(), commits))
                .await?
            {
                Ok(written) => return Ok(written),
                Err(_) if attempt < CLOSE_OUT_ATTEMPTS => attempt += 1,
                Err(err) => return Err(map_sqlx(err)),
            }
        }
    }

    /// One `item_note`: ANA-2 invariant 7's refusal note, and the one thing a refusing gate always
    /// leaves behind.
    ///
    /// No guard of its own. Every refusal [`MemStore`](htui_core::store::MemStore) spells out is a
    /// key of the table - `item_note_pkey` on a repeated id, and the three foreign keys on
    /// `item_id`, `created_by` and `via_step_id` (the last added at `0001_init.sql:591`, which is
    /// what makes a dangling step a `23503` here rather than a silently stored orphan). [`map_sqlx`]
    /// turns all four into [`StoreError::Constraint`].
    ///
    /// `created_at` is the caller's (F-S), so the note a chat writes and the note the pane shows
    /// carry the instant the author wrote at rather than the instant the row landed.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] on an unknown item, author, box or step, or a duplicate id.
    async fn add_note(&self, note: NewNote) -> Result<Note> {
        sqlx::query_as!(
            Note,
            r#"
            INSERT INTO item_note (id, item_id, body, created_by, box_id, via_step_id, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id          AS "id: htui_core::model::NoteId",
                      item_id     AS "item_id: ItemId",
                      body,
                      created_by  AS "created_by: UserId",
                      box_id      AS "box_id: BoxId",
                      via_step_id AS "via_step_id: StepId",
                      created_at
            "#,
            note.id.as_uuid(),
            note.item_id.as_uuid(),
            note.body,
            note.created_by.as_uuid(),
            note.box_id.map(BoxId::as_uuid),
            note.via_step_id.map(StepId::as_uuid),
            note.created_at,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // ---- ANA-11 §5.1 (MOD-38) ----

    /// The spec header's compare-and-set (plan D9), one statement per branch plus
    /// `cas_miss`'s follow-up read on a miss.
    ///
    /// `None` is an `INSERT ... ON CONFLICT DO NOTHING`, so a header that already exists is
    /// untouched and answered `Stale`; `Some(v)` is an `UPDATE ... WHERE version = v`, and a miss
    /// with no row at all is `NotFound`. `updated_at` is the column default on the insert and the
    /// trigger's on the update.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "requirement_spec" }` for `Some(_)` with no header;
    /// [`StoreError::Constraint`] for a project or owner that names no row (`23503`).
    async fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> Result<CasOutcome<RequirementSpec>> {
        let written = match expected_version {
            None => sqlx::query_as!(
                RequirementSpec,
                r#"
                INSERT INTO requirement_spec (project_id, owner_id, preamble)
                VALUES ($1, $2, $3)
                ON CONFLICT (project_id) DO NOTHING
                RETURNING project_id AS "project_id: ProjectId",
                          owner_id   AS "owner_id: UserId",
                          preamble,
                          version,
                          updated_at
                "#,
                project.as_uuid(),
                owner_id.as_uuid(),
                preamble,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            Some(version) => sqlx::query_as!(
                RequirementSpec,
                r#"
                UPDATE requirement_spec
                   SET owner_id = $3, preamble = $4, version = version + 1
                 WHERE project_id = $1 AND version = $2
                RETURNING project_id AS "project_id: ProjectId",
                          owner_id   AS "owner_id: UserId",
                          preamble,
                          version,
                          updated_at
                "#,
                project.as_uuid(),
                version,
                owner_id.as_uuid(),
                preamble,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };

        match written {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(
                self.requirement_spec(project).await?,
                "requirement_spec",
                project,
            ),
        }
    }

    /// One `requirement_area` row. The code is checked here, before the insert, so the refusal
    /// is [`invalid_area_code`]'s sentence on both stores rather than the `CHECK`'s own text.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a code outside `^[A-Z][A-Z0-9]{1,15}$`, a code the project
    /// already has or a duplicate id (`23505`), or an unknown project (`23503`).
    async fn create_requirement_area(&self, new: NewRequirementArea) -> Result<RequirementArea> {
        if !RequirementArea::code_is_valid(&new.code) {
            return Err(StoreError::Constraint(invalid_area_code(&new.code)));
        }
        sqlx::query_as!(
            RequirementArea,
            r#"
            INSERT INTO requirement_area (id, project_id, code, title, description, position)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id         AS "id: RequirementAreaId",
                      project_id AS "project_id: ProjectId",
                      code,
                      title,
                      description,
                      position,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.code,
            new.title,
            new.description,
            new.position,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Mints a requirement in one transaction: `mint_in` between a begin and a commit.
    ///
    /// # Errors
    ///
    /// `mint_in`'s: [`StoreError::NotFound`] for an unknown area or parent,
    /// [`StoreError::Constraint`] for a parent out of reach, a nested child in another area, a
    /// withdrawn parent, a duplicate id or a `created_by` / `box_id` that names no row.
    async fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> Result<Requirement> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let minted = mint_in(&mut tx, area, new).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(minted)
    }

    /// MOD-118 M3 D1: `mint_in` per element, in batch order, in one transaction. The first
    /// refusal returns before the commit, so the dropped transaction takes every row, revision
    /// and counter of the batch with it. A later element's `FOR SHARE` read of a parent minted
    /// earlier in the batch sees it, the same transaction having written it; counter rows are
    /// locked in batch order (D3).
    ///
    /// # Errors
    ///
    /// `mint_in`'s, for the first element refused; [`StoreError::Constraint`]
    /// ([`requirement_batch_empty`]) for an empty batch.
    async fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> Result<Vec<Requirement>> {
        if batch.is_empty() {
            return Err(StoreError::Constraint(requirement_batch_empty()));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let mut minted = Vec::with_capacity(batch.len());
        for (area, new) in batch {
            minted.push(mint_in(&mut tx, area, new).await?);
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(minted)
    }

    /// `revise_requirement` with the patch's columns and reason, and an `amends` citation.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "requirement" }`; [`StoreError::Constraint`] for a
    /// withdrawn requirement ([`requirement_withdrawn`]) or an `amended_by` / author / box that
    /// names no row.
    async fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> Result<RequirementUpdate> {
        revise_requirement(
            &self.pool,
            id,
            expected_version,
            RequirementEdit {
                body: patch.body,
                rationale: patch.rationale,
                priority: patch.priority,
                state: None,
                author_id: patch.author_id,
                box_id: patch.box_id,
                reason: patch.reason,
                decided_by: amended_by,
                kind: CitationKind::Amends,
            },
        )
        .await
    }

    /// `revise_requirement` to `state = withdrawn`, reason `withdrawn`, and a `withdraws`
    /// citation.
    ///
    /// # Errors
    ///
    /// As [`amend_requirement`](WriteStore::amend_requirement), an already-withdrawn requirement
    /// included.
    async fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<RequirementUpdate> {
        revise_requirement(
            &self.pool,
            id,
            expected_version,
            RequirementEdit {
                body: None,
                rationale: None,
                priority: None,
                state: Some(RequirementState::Withdrawn),
                author_id,
                box_id,
                reason: "withdrawn".to_owned(),
                decided_by: withdrawn_by,
                kind: CitationKind::Withdraws,
            },
        )
        .await
    }

    /// Upserts a live citation at the requirement's current version (plan D10), one transaction.
    ///
    /// The requirement is read `FOR SHARE`, which a concurrent amend or withdraw's `FOR UPDATE`
    /// waits on: the state the withdrawn rule is decided against and the version the row is
    /// stamped with are the ones the citation commits beside. The upsert revives a tombstone and
    /// overwrites `proposed_by_step_id`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }` then `{ entity: "requirement" }`;
    /// [`StoreError::Constraint`] for an `addresses` / `reserves` citation of a withdrawn
    /// requirement ([`withdrawn_requirement_cited`]) or a step that names no row (`23503`).
    async fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> Result<ItemRequirement> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", item.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            })?;
        let Some(cited) = sqlx::query!(
            r#"
            SELECT key     AS "key!",
                   state   AS "state: RequirementState",
                   version
              FROM requirement WHERE id = $1 FOR SHARE
            "#,
            requirement.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "requirement",
                id: requirement.to_string(),
            });
        };
        if cited.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &cited.key, kind,
            )));
        }

        let row = sqlx::query_as!(
            ItemRequirement,
            r#"
            INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version,
                                          proposed_by_step_id)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (item_id, requirement_id, kind) DO UPDATE
               SET requirement_version = EXCLUDED.requirement_version,
                   proposed_by_step_id = EXCLUDED.proposed_by_step_id,
                   deleted_at          = NULL
            RETURNING item_id             AS "item_id: ItemId",
                      requirement_id      AS "requirement_id: RequirementId",
                      kind                AS "kind: CitationKind",
                      requirement_version,
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
            cited.version,
            proposed_by.map(StepId::as_uuid),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// Tombstones a live citation: `deleted_at` is set, the row stays (plan D10).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item_requirement", id: citation_key(..) }` when no
    /// live row matches, a tombstone included.
    async fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<()> {
        let tombstoned = sqlx::query!(
            "UPDATE item_requirement SET deleted_at = clock_timestamp() \
              WHERE item_id = $1 AND requirement_id = $2 AND kind = $3 AND deleted_at IS NULL",
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if tombstoned == 0 {
            return Err(StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, requirement, kind),
            });
        }
        Ok(())
    }

    /// Re-stamps a live citation at the requirement's current version, which clears `suspect`
    /// (plan D11), one transaction.
    ///
    /// The requirement is read `FOR SHARE`, as in [`cite`](WriteStore::cite), so the withdrawn
    /// rule is decided against the state the re-stamp commits beside.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item_requirement", id: citation_key(..) }` when no
    /// live row matches, a tombstone included; then [`StoreError::Constraint`] for an
    /// `addresses` / `reserves` citation of a withdrawn requirement
    /// ([`withdrawn_requirement_cited`]), which `cite` would not stamp either (plan D10).
    async fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<ItemRequirement> {
        let not_found = || StoreError::NotFound {
            entity: "item_requirement",
            id: citation_key(item, requirement, kind),
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let cited = sqlx::query!(
            r#"
            SELECT r.key   AS "key!",
                   r.state AS "state: RequirementState"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
             WHERE ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
               AND ir.deleted_at IS NULL
               FOR SHARE OF r
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(not_found)?;
        if cited.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &cited.key, kind,
            )));
        }

        let row = sqlx::query_as!(
            ItemRequirement,
            r#"
            UPDATE item_requirement ir
               SET requirement_version = r.version
              FROM requirement r
             WHERE r.id = ir.requirement_id
               AND ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
               AND ir.deleted_at IS NULL
            RETURNING ir.item_id             AS "item_id!: ItemId",
                      ir.requirement_id      AS "requirement_id!: RequirementId",
                      ir.kind                AS "kind!: CitationKind",
                      ir.requirement_version AS "requirement_version!",
                      ir.proposed_by_step_id AS "proposed_by_step_id?: StepId",
                      ir.created_at          AS "created_at!",
                      ir.updated_at          AS "updated_at!",
                      ir.deleted_at          AS "deleted_at?"
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(not_found)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    // -- MOD-42: the permission and control relay (plan D1-D5, D12-D14); the bodies are
    // `pg/relay.rs`'s (blueprint §2.10).

    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId> {
        super::relay::open_permission(self, open).await
    }

    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>> {
        super::relay::permission(self, id).await
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>> {
        super::relay::apply_permission(self, id, owner).await
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64> {
        super::relay::settle_permissions(self, session, to).await
    }

    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest> {
        super::relay::request_cancel(self, run, user, box_id).await
    }

    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>> {
        super::relay::pending_commands(self, owner, box_id).await
    }

    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool> {
        super::relay::resolve_command(self, id, to, resolution).await
    }

    async fn relay_view(&self, item: ItemId) -> Result<RelayView> {
        super::relay::relay_view(self, item).await
    }

    async fn answer_permission(
        &self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
    ) -> Result<AnswerOutcome> {
        super::relay::answer_permission(self, id, option_id, user, box_id).await
    }

    // ---- MOD-70 (plan D1-D5, D9): follow-ups, in `relay.rs` ----

    async fn request_follow_up(&self, new: NewFollowUp) -> Result<FollowUpRequest> {
        super::relay::request_follow_up(self, new).await
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool> {
        super::relay::open_follow_ups(self, run, step, session, owner).await
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>> {
        super::relay::next_follow_up(self, step, session).await
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome> {
        super::relay::settle_follow_up(self, id, owner, to).await
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64> {
        super::relay::close_follow_ups(self, step, session, reason).await
    }

    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64> {
        super::relay::close_dropped_follow_ups(self, run, owner, reason).await
    }

    // ---- MOD-11 (D13) ----

    /// D13: [`write_document`](WriteStore::write_document) for the step's own item, one
    /// transaction: `step_scope` (the step and its run, `FOR SHARE OF s, r`), the own-item
    /// check, then the item `FOR UPDATE` and `insert_document` — `park_step`'s step → run → item
    /// order, so the two never deadlock
    /// (`pg_criteria.rs::a_step_document_racing_a_park_never_deadlocks`).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::write_step_document`].
    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document> {
        let Some(step) = new.produced_by_step_id else {
            return Err(StoreError::Constraint(document_needs_a_step()));
        };
        if let Some(refusal) = step_document_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        if scope.item != Some(new.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                new.item_id,
            )));
        }

        sqlx::query_scalar!(
            "SELECT 1 FROM item WHERE id = $1 FOR UPDATE",
            new.item_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: new.item_id.to_string(),
        })?;

        let written = insert_document(&mut tx, new).await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// D13: [`add_note`](WriteStore::add_note)'s insert after `step_scope` and the own-item
    /// check, one transaction. No explicit item lock: the foreign key's `FOR KEY SHARE` on `item`
    /// comes after the run, which keeps the order.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::add_step_note`].
    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note> {
        let Some(step) = note.via_step_id else {
            return Err(StoreError::Constraint(note_needs_a_step()));
        };
        if let Some(refusal) = step_note_refusal(&note) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        if scope.item != Some(note.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                note.item_id,
            )));
        }

        let row = sqlx::query_as!(
            Note,
            r#"
            INSERT INTO item_note (id, item_id, body, created_by, box_id, via_step_id, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id          AS "id: htui_core::model::NoteId",
                      item_id     AS "item_id: ItemId",
                      body,
                      created_by  AS "created_by: UserId",
                      box_id      AS "box_id: BoxId",
                      via_step_id AS "via_step_id: StepId",
                      created_at
            "#,
            note.id.as_uuid(),
            note.item_id.as_uuid(),
            note.body,
            note.created_by.as_uuid(),
            note.box_id.map(BoxId::as_uuid),
            note.via_step_id.map(StepId::as_uuid),
            note.created_at,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// D13, B-6: the upsert, one transaction after `step_scope`, the own-item check and `to`'s
    /// reach (MOD-147 D3: the step's project, its workspaces' scope rows and members), then the
    /// MOD-150 link rules (D4, under D3's advisory locks: one database-wide key for `parent`, one
    /// key per proposing item for `duplicates`, review R1). A live row keeps its
    /// proposer; a tombstone revives with the step as proposer.
    /// `updated_at` is the `BEFORE UPDATE` trigger's.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::propose_link`].
    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink> {
        if link.from == link.to {
            return Err(StoreError::Constraint(self_link(link.from)));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        // MOD-147 D3: `to` is reachable from the step's project. The shared link queries are
        // boxed here and in `close_out`: inline they grow both futures, and with them every
        // conformance case's poll on the 2 MiB debug test stack (MOD-137).
        if !Box::pin(link_reaches(&mut tx, link.to, scope.project)).await? {
            return Err(StoreError::Constraint(link_outside_reach(link.to)));
        }
        // MOD-150 D3: parent writes are serialised database-wide (one key: parent writes are rare
        // and cycles cross projects), so the walks below see every committed parent link.
        // `duplicates` writes are serialised per proposing item (review R1): the upsert's
        // `ON CONFLICT` absorbs only a primary-key conflict, so without the lock a concurrent
        // identical first-time proposal trips uq_item_link_one_canonical (23505) instead of
        // upserting. Under READ COMMITTED each statement after the lock reads a fresh snapshot.
        // This is `claim_command`'s statement text verbatim, so it reuses that query's `.sqlx`
        // entry; the key is built here.
        let lock_key = match link.kind {
            LinkKind::Parent => Some("item_link:parent".to_owned()),
            LinkKind::Duplicates => Some(format!("item_link:duplicates:{}", link.from)),
            _ => None,
        };
        if let Some(lock_key) = lock_key {
            Box::pin(advisory_xact_lock(&mut tx, lock_key)).await?;
        }
        // MOD-150 D4: one live parent, one live canonical. A live row with the same `to` is the
        // upsert below; a tombstone's revival is checked like an insert. uq_item_link_one_parent
        // and uq_item_link_one_canonical back both checks (D5).
        if matches!(link.kind, LinkKind::Parent | LinkKind::Duplicates) {
            let current = Box::pin(live_other_link(&mut tx, link.from, link.kind, link.to)).await?;
            if let Some(current) = current {
                return Err(StoreError::Constraint(if link.kind == LinkKind::Parent {
                    second_parent(link.from, current)
                } else {
                    second_canonical(link.from, current)
                }));
            }
        }
        if link.kind == LinkKind::Parent {
            // Each walk stops at MAX_PARENT_DEPTH + 1 levels, as MemStore's does: the guard ends a
            // cycle another writer left behind, and both stores report the same depth.
            let levels = i32::from(MAX_PARENT_DEPTH) + 1;
            // `to` and its ancestors (level 1 is `to`); `cycle` when `from` is among them.
            let above = sqlx::query!(
                r#"
                WITH RECURSIVE up(item_id, n) AS (
                        SELECT $1::uuid, 1
                    UNION ALL
                        SELECT l.to_item_id, up.n + 1
                          FROM up
                          JOIN item_link l ON l.from_item_id = up.item_id
                         WHERE l.kind = 'parent' AND l.deleted_at IS NULL AND up.n < $3
                )
                SELECT COALESCE(bool_or(item_id = $2), FALSE) AS "cycle!",
                       MAX(n)                                AS "levels!"
                  FROM up
                "#,
                link.to.as_uuid(),
                link.from.as_uuid(),
                levels,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if above.cycle {
                return Err(StoreError::Constraint(parent_cycle(link.from, link.to)));
            }
            // The height of `from`'s subtree (level 1 is `from`): live parent links pointing at it.
            let below = sqlx::query_scalar!(
                r#"
                WITH RECURSIVE down(item_id, n) AS (
                        SELECT $1::uuid, 1
                    UNION ALL
                        SELECT l.from_item_id, down.n + 1
                          FROM down
                          JOIN item_link l ON l.to_item_id = down.item_id
                         WHERE l.kind = 'parent' AND l.deleted_at IS NULL AND down.n < $2
                )
                SELECT MAX(n) AS "levels!" FROM down
                "#,
                link.from.as_uuid(),
                levels,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let depth = usize::try_from(above.levels + below).unwrap_or(usize::MAX);
            if depth > usize::from(MAX_PARENT_DEPTH) {
                return Err(StoreError::Constraint(parent_too_deep(depth)));
            }
        }

        let row = Box::pin(upsert_link(
            &mut tx,
            link.from,
            link.to,
            link.kind,
            Some(link.step),
        ))
        .await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// D13, B-5: tombstones the live link when a step of `link.step`'s run proposed it, one
    /// transaction after `step_scope` and the own-item check; a miss is told apart by one
    /// re-read of the live row.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::withdraw_link`].
    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }

        let row = sqlx::query_as!(
            ItemLink,
            r#"
            UPDATE item_link SET deleted_at = clock_timestamp()
             WHERE from_item_id = $1 AND to_item_id = $2 AND kind = $3 AND deleted_at IS NULL
               AND proposed_by_step_id IN (SELECT id FROM run_step WHERE run_id = $4)
            RETURNING from_item_id        AS "from_item_id: ItemId",
                      to_item_id          AS "to_item_id: ItemId",
                      kind                AS "kind: LinkKind",
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
            link.from.as_uuid(),
            link.to.as_uuid(),
            link.kind.as_str(),
            scope.run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(row) = row else {
            let live = sqlx::query_scalar!(
                "SELECT 1 FROM item_link \
                  WHERE from_item_id = $1 AND to_item_id = $2 AND kind = $3 AND deleted_at IS NULL",
                link.from.as_uuid(),
                link.to.as_uuid(),
                link.kind.as_str(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let key = link_key(link.from, link.to, link.kind);
            return Err(if live.is_some() {
                StoreError::Constraint(link_not_proposed_by_run(&key))
            } else {
                StoreError::NotFound {
                    entity: "item_link",
                    id: key,
                }
            });
        };

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-150 M3 D4: one transaction: `step_scope`, the own item, then
    /// `propose_document_link_in` (the owner and its reach, the kind and version, the item's
    /// advisory lock, the pin check, the upsert on `uq_item_artifact_link`).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::propose_document_link`].
    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let written = Box::pin(propose_document_link_in(&mut tx, &scope, &link)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// MOD-150 M3 D4: one transaction: `step_scope`, the own item, then
    /// `withdraw_document_link_in` (the owner, the item's advisory lock, the live link, its
    /// proposer, the tombstone).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::withdraw_document_link`].
    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let withdrawn = Box::pin(withdraw_document_link_in(&mut tx, &scope, &link)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(withdrawn)
    }

    /// B-4: the item of `project` keyed `key`, on the pool. A key holding a NUL is `None` before
    /// the query, which Postgres would fail on the parameter (`22021`). MOD-147 D2: a qualified
    /// `slug:KEY` (split at the last `:`) is looked up by slug instead, `@workspace` naming the
    /// workspace's scope row; an unknown slug or an empty half is `None`.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>> {
        if key.contains('\0') {
            return Ok(None);
        }
        // MOD-147 D2: a qualified `slug:KEY` names its project by slug, and `project` is ignored.
        match split_qualified(key) {
            (None, key) => sqlx::query_scalar!(
                r#"SELECT id AS "id: ItemId" FROM item WHERE project_id = $1 AND key = $2"#,
                project.as_uuid(),
                key,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx),
            (Some(slug), key) => sqlx::query_scalar!(
                r#"
                SELECT i.id AS "id: ItemId"
                  FROM item i JOIN project p ON p.id = i.project_id
                 WHERE p.slug = $1 AND i.key = $2
                "#,
                slug,
                key,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx),
        }
    }

    /// MOD-78 D1: one plain read on the pool. There is no `FOR SHARE`: the answer is a snapshot
    /// either way, and a lock would queue behind `claim_run`'s and the fenced writes' row locks.
    /// The predicate is the fenced writes' `IS NOT DISTINCT FROM`.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "run" }` when no row matches; the backend's own failures.
    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool> {
        sqlx::query_scalar!(
            r#"SELECT lease_owner IS NOT DISTINCT FROM $2 AS "holds!" FROM run WHERE id = $1"#,
            run.as_uuid(),
            fence.owner(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })
    }

    /// D14, B-16: the shape refusal, then [`WriteStore::record_command_run`]'s check and insert
    /// with the heartbeat stamped `clock_timestamp()` in the same statement (R-3: a waiter that
    /// dies before its first claim is reaped like one that dies later). Like
    /// `record_command_run`, it takes no lock on `run` or `run_step` beyond the foreign key's
    /// `FOR KEY SHARE`, so no `park_step` cycle (T1's 40P01).
    ///
    /// # Errors
    ///
    /// `Constraint(command_not_queued())`, then `record_command_run`'s.
    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun> {
        if new.status != CommandRunStatus::Queued
            || new.started_at.is_some()
            || new.finished_at.is_some()
            || new.exit_code.is_some()
            || new.output.is_some()
        {
            return Err(StoreError::Constraint(command_not_queued()));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_exists(&mut tx, new.run_step_id).await?;
        sqlx::query!(
            "INSERT INTO command_run (id, run_step_id, box_id, class, command, cwd, status, \
             queued_at, heartbeat_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, clock_timestamp())",
            new.id.as_uuid(),
            new.run_step_id.as_uuid(),
            new.box_id.as_uuid(),
            new.class,
            new.command,
            new.cwd,
            new.status.as_str(),
            new.queued_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CommandRun::from(new))
    }

    /// D14 (blueprint §2.4): one transaction. The row `FOR UPDATE` decides `NotFound` and the
    /// not-`queued` refusal, and is beaten (R-3: its waiter is alive); then
    /// `pg_advisory_xact_lock` on the `(box, class)` pair, so two claimants of one pair count and
    /// admit one at a time across processes; then the pair's stale `running` rows are failed
    /// (OQ-3) and its stale `queued` rows cancelled (R-3), and the row is admitted when fewer
    /// than `limit` run and it is the oldest `queued`. A claim locks no `run` or `item` row; two
    /// claimants of different rows of one pair each hold only their own row when they meet on
    /// the advisory lock, so there is no cycle — and the `queued` reap skips a row another
    /// claimant holds (`SKIP LOCKED`: that waiter is alive), so it never waits on one. The reap
    /// commits whether or not the row is admitted.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`; `Constraint(command_not_claimable(status))`.
    async fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query!(
            r#"SELECT box_id AS "box_id: BoxId", class, status AS "status: CommandRunStatus"
                 FROM command_run WHERE id = $1 FOR UPDATE"#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "command_run",
            id: id.to_string(),
        })?;
        if row.status != CommandRunStatus::Queued {
            return Err(StoreError::Constraint(command_not_claimable(row.status)));
        }
        // R-3: asking is the queued row's beat.
        sqlx::query!(
            "UPDATE command_run SET heartbeat_at = clock_timestamp() WHERE id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            format!("{}/{}", row.box_id, row.class),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let stale_after = COMMAND_STALE_AFTER.num_microseconds().unwrap_or(i64::MAX);
        sqlx::query!(
            "UPDATE command_run \
                SET status = 'failed', finished_at = clock_timestamp(), \
                    output = COALESCE(output || E'\\n', '') || $3 \
              WHERE box_id = $1 AND class = $2 AND status = 'running' \
                AND COALESCE(heartbeat_at, started_at, queued_at) \
                    < clock_timestamp() - $4::bigint * interval '1 microsecond'",
            row.box_id.as_uuid(),
            row.class,
            reaped_note(),
            stale_after,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // R-3: the pair's `queued` rows whose waiter stopped asking. A `NULL` heartbeat (a row
        // `record_command_run` wrote `queued`) is never stale.
        sqlx::query!(
            "UPDATE command_run \
                SET status = 'cancelled', finished_at = clock_timestamp(), \
                    output = COALESCE(output || E'\\n', '') || $3 \
              WHERE id IN (SELECT id FROM command_run \
                            WHERE box_id = $1 AND class = $2 AND status = 'queued' \
                              AND heartbeat_at \
                                  < clock_timestamp() - $4::bigint * interval '1 microsecond' \
                              FOR UPDATE SKIP LOCKED)",
            row.box_id.as_uuid(),
            row.class,
            reaped_note(),
            stale_after,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let running = sqlx::query_scalar!(
            r#"SELECT count(*) AS "running!" FROM command_run
                WHERE box_id = $1 AND class = $2 AND status = 'running'"#,
            row.box_id.as_uuid(),
            row.class,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let oldest = sqlx::query_scalar!(
            r#"SELECT id AS "id: CommandRunId" FROM command_run
                WHERE box_id = $1 AND class = $2 AND status = 'queued'
                ORDER BY queued_at, id LIMIT 1"#,
            row.box_id.as_uuid(),
            row.class,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if running >= i64::from(limit.max(1)) || oldest != Some(id) {
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(None);
        }

        let admitted = sqlx::query_as!(
            CommandRun,
            r#"
            UPDATE command_run
               SET status = 'running', claimed_by = $2, started_at = clock_timestamp(),
                   heartbeat_at = clock_timestamp()
             WHERE id = $1
            RETURNING id          AS "id: CommandRunId",
                      run_step_id AS "run_step_id: StepId",
                      box_id      AS "box_id: BoxId",
                      class,
                      command,
                      cwd,
                      status      AS "status: CommandRunStatus",
                      exit_code,
                      output,
                      queued_at,
                      started_at,
                      finished_at
            "#,
            id.as_uuid(),
            claimant,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(admitted))
    }

    /// D14: the claimant's beat, one statement on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> Result<bool> {
        let done = sqlx::query!(
            "UPDATE command_run SET heartbeat_at = clock_timestamp() \
              WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
            id.as_uuid(),
            claimant,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// D14: the claimant's end of a row, one statement on the pool; the status is refused first.
    ///
    /// # Errors
    ///
    /// `Constraint(command_finish_status(status))` for `queued | running`.
    async fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        if matches!(status, CommandRunStatus::Queued | CommandRunStatus::Running) {
            return Err(StoreError::Constraint(command_finish_status(status)));
        }
        let done = sqlx::query!(
            "UPDATE command_run \
                SET status = $3, exit_code = $4, output = $5, finished_at = clock_timestamp() \
              WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
            id.as_uuid(),
            claimant,
            status.as_str(),
            exit_code,
            output,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// D14: `queued | running → cancelled`; zero rows re-read the id to tell `NotFound` from a
    /// terminal row.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`.
    async fn cancel_command(&self, id: CommandRunId) -> Result<bool> {
        let done = sqlx::query!(
            "UPDATE command_run SET status = 'cancelled', finished_at = clock_timestamp() \
              WHERE id = $1 AND status IN ('queued', 'running')",
            id.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if done.rows_affected() == 1 {
            return Ok(true);
        }
        sqlx::query_scalar!("SELECT 1 FROM command_run WHERE id = $1", id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "command_run",
                id: id.to_string(),
            })?;
        Ok(false)
    }

    /// MOD-152 D5: the log upserted by its row id; the text is refused over
    /// [`COMMAND_LOG_STORE_MAX`] before any write, and an unknown row is `NotFound` (the
    /// `INSERT ... SELECT` from `command_run` writes no row for it).
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`; `Constraint(command_log_too_large)`.
    async fn put_command_log(&self, log: CommandLog) -> Result<()> {
        if log.text.len() > COMMAND_LOG_STORE_MAX {
            return Err(StoreError::Constraint(command_log_too_large(
                log.text.len(),
            )));
        }
        let total_bytes = i64::try_from(log.total_bytes).unwrap_or(i64::MAX);
        let done = sqlx::query!(
            "INSERT INTO command_log (command_run_id, text, truncated, total_bytes, written_at) \
             SELECT id, $2, $3, $4, $5 FROM command_run WHERE id = $1 \
             ON CONFLICT (command_run_id) DO UPDATE \
                SET text = EXCLUDED.text, truncated = EXCLUDED.truncated, \
                    total_bytes = EXCLUDED.total_bytes, written_at = EXCLUDED.written_at",
            log.command_run_id.as_uuid(),
            log.text,
            log.truncated,
            total_bytes,
            log.written_at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if done.rows_affected() == 1 {
            return Ok(());
        }
        Err(StoreError::NotFound {
            entity: "command_run",
            id: log.command_run_id.to_string(),
        })
    }

    /// MOD-152 D5: a row of `run` (through `run_step.run_id`) and its log. `id: None` is the latest
    /// by `(queued_at, id)`, the order `command_runs` reads in.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>> {
        let row = sqlx::query!(
            r#"
            SELECT c.id          AS "id: CommandRunId",
                   c.run_step_id AS "run_step_id: StepId",
                   c.box_id      AS "box_id: BoxId",
                   c.class,
                   c.command,
                   c.cwd,
                   c.status      AS "status: CommandRunStatus",
                   c.exit_code,
                   c.output,
                   c.queued_at,
                   c.started_at,
                   c.finished_at,
                   l.text        AS "log_text?",
                   l.truncated   AS "log_truncated?",
                   l.total_bytes AS "log_total_bytes?",
                   l.written_at  AS "log_written_at?"
              FROM command_run c
              JOIN run_step s ON s.id = c.run_step_id
              LEFT JOIN command_log l ON l.command_run_id = c.id
             WHERE s.run_id = $1 AND ($2::uuid IS NULL OR c.id = $2)
             ORDER BY c.queued_at DESC, c.id DESC
             LIMIT 1
            "#,
            run.as_uuid(),
            id.map(CommandRunId::as_uuid),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredCommandLog {
            log: match (
                row.log_text,
                row.log_truncated,
                row.log_total_bytes,
                row.log_written_at,
            ) {
                (Some(text), Some(truncated), Some(total_bytes), Some(written_at)) => {
                    Some(CommandLog {
                        command_run_id: row.id,
                        text,
                        truncated,
                        total_bytes: u64::try_from(total_bytes).unwrap_or(0),
                        written_at,
                    })
                }
                _ => None,
            },
            row: CommandRun {
                id: row.id,
                run_step_id: row.run_step_id,
                box_id: row.box_id,
                class: row.class,
                command: row.command,
                cwd: row.cwd,
                status: row.status,
                exit_code: row.exit_code,
                output: row.output,
                queued_at: row.queued_at,
                started_at: row.started_at,
                finished_at: row.finished_at,
            },
        }))
    }

    async fn open_permissions(&self, scope: &Scope) -> Result<Vec<WaitingPermission>> {
        super::relay::open_permissions(self, scope).await
    }

    // -- MOD-163 M1: project memory entries (plan D3-D6; blueprint T3.4)

    /// One statement (row and revision 1) on its own connection, so a refusal needs no
    /// rollback before `memory_write_refused` reads the subject's holder.
    async fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> Result<MemoryEntry> {
        let inserted = {
            let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
            insert_memory_entry(&mut conn, project, &new).await
        };
        match inserted {
            Ok(Some(entry)) => Ok(entry),
            Ok(None) => Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            }),
            Err(err) => Err(memory_write_refused(
                &self.pool,
                err,
                project,
                new.subject.as_str(),
                new.id,
                Some(new.id),
            )
            .await),
        }
    }

    /// `memory_cas_head`'s three decisions, then one statement that keeps the state, re-stamps
    /// `confirmed_at`, sets the usage baseline to the counters, marks a run's entry
    /// `person_touched` (MOD-166 D3, D5) and writes the `amended` revision (plan D3, D6).
    async fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> Result<MemoryUpdate> {
        let subject = patch.subject.map(MemorySubject::into_string);
        let edit = MemoryEdit {
            kind: patch.kind,
            subject: subject.clone(),
            body: patch.body.map(MemoryBody::into_string),
            restamp: true,
            touch: MemoryTouch::RunEntry,
            rebaseline: true,
            author_id: Some(patch.author_id),
            box_id: patch.box_id,
            ..MemoryEdit::untouched("amended")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, subject).await
    }

    /// `memory_cas_head`'s three decisions, then `active | suspect → retired` with its revision;
    /// `confirmed_at` stays (plan D3, D6).
    async fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Retired),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched("retired")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (plan D6, blueprint P-2): `memory_cas_head` on the old entry, then the
    /// old entry moves to `superseded` naming `new.id` (freeing its subject), then the new entry
    /// is inserted in the old one's project. `superseded_by`'s FK is deferred to `COMMIT`, where
    /// it holds. Any refusal rolls both halves back.
    async fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> Result<MemorySupersede> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let head = match memory_cas_head(&mut tx, old, expected_version, None).await? {
            Ok(head) => head,
            Err((head, ancestor)) => return Ok(MemorySupersede::Diverged { head, ancestor }),
        };

        let edit = MemoryEdit::superseded_by(new.id, new.created_by, new.box_id);
        let written = match apply_memory_edit(&mut tx, old, edit).await {
            Ok(Some(moved)) => insert_memory_entry(&mut tx, head.project_id, &new)
                .await
                .map(|inserted| inserted.map(|created| (moved, created))),
            Ok(None) => Ok(None),
            Err(err) => Err(err),
        };
        let (moved, created) = match written {
            Ok(Some(pair)) => pair,
            // Impossible: the old row is locked `FOR UPDATE`, and its project is held by the
            // row's own foreign key.
            Ok(None) => {
                return Err(StoreError::Backend(format!(
                    "memory entry `{old}` or its project `{}` vanished under the row lock this \
                     transaction holds",
                    head.project_id
                )));
            }
            Err(err) => {
                tx.rollback().await.map_err(map_sqlx)?;
                return Err(memory_write_refused(
                    &self.pool,
                    err,
                    head.project_id,
                    new.subject.as_str(),
                    old,
                    Some(new.id),
                )
                .await);
            }
        };

        tx.commit().await.map_err(map_sqlx)?;
        Ok(MemorySupersede::Superseded {
            old: moved,
            new: created,
        })
    }

    /// One transaction (MOD-164 D4): the step `FOR NO KEY UPDATE`, then `step_scope` (`FOR
    /// SHARE` on the step and its run), the capture-stage check, the evidence check, the cap, then
    /// the folded subject's live holder `FOR UPDATE`. The first lock serializes two writes on one
    /// step, so the cap's count cannot be read twice before either inserts (review L2); it is taken
    /// before `step_scope`, never as an upgrade after it: two transactions both holding `FOR
    /// SHARE` would deadlock upgrading. `FOR NO KEY UPDATE` leaves the step's `FOR KEY SHARE`
    /// (the foreign keys' lock) free. A holder [`run_memory_held_by_a_person`] answers
    /// `PersonHolds`; with `new.supersedes` set, a holder (locked) that is not that entry at that
    /// version, or none, is [`MEMORY_SUPERSEDE_MOVED`]; any other is superseded by
    /// `apply_memory_edit` before the new entry is inserted (`superseded_by`'s FK is deferred to
    /// `COMMIT`). Any refusal rolls back, then `memory_write_refused` names it.
    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite> {
        let evidence = serde_json::to_value(&new.evidence).map_err(|err| {
            StoreError::Backend(format!("memory evidence did not serialise: {err}"))
        })?;
        let cited: Vec<Uuid> = new
            .evidence
            .citations
            .iter()
            .map(|citation| citation.step_id.as_uuid())
            .collect();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query!(
            "SELECT 1 AS one FROM run_step WHERE id = $1 FOR NO KEY UPDATE",
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        let facts = capture_facts(&mut tx, step).await?;
        if facts.role != StepRole::Stage
            || !matches!(
                facts.node_key.as_deref(),
                Some(CAPTURE_KEY | REVALIDATE_KEY)
            )
        {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_CAPTURE_STEP.to_owned(),
            ));
        }
        let inside = sqlx::query_scalar!(
            r#"
            SELECT cardinality($2::uuid[]) > 0
               AND NOT EXISTS (
                   SELECT 1 FROM unnest($2::uuid[]) AS c(id)
                    WHERE NOT EXISTS (
                          SELECT 1 FROM run_step s WHERE s.id = c.id AND s.run_id = $1))
                AS "inside!"
            "#,
            scope.run.as_uuid(),
            &cited,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !inside {
            return Err(StoreError::Constraint(
                MEMORY_EVIDENCE_OUTSIDE_THE_RUN.to_owned(),
            ));
        }
        if let Some(pin) = &new.pin {
            if !memory_pin_is_well_formed(pin) {
                return Err(StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()));
            }
            let project = sqlx::query_scalar!(
                r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
                pin.repo_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if project != Some(scope.project) {
                return Err(StoreError::Constraint(
                    MEMORY_PIN_OUTSIDE_THE_PROJECT.to_owned(),
                ));
            }
        }
        let cited = match scope.item {
            Some(item) => sqlx::query_as!(
                RequirementStamp,
                r#"
                SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
                  FROM item_requirement c JOIN requirement r ON r.id = c.requirement_id
                 WHERE c.item_id = $1 AND c.deleted_at IS NULL
                "#,
                item.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            None => Vec::new(),
        };
        let carry: Vec<Uuid> = new.carry_stamps.iter().map(|id| id.as_uuid()).collect();
        let carried = sqlx::query_as!(
            RequirementStamp,
            r#"
            SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
              FROM unnest($1::uuid[]) WITH ORDINALITY AS c(id, ord)
              JOIN requirement r ON r.id = c.id
             ORDER BY c.ord
            "#,
            &carry,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stamps = serde_json::to_value(run_memory_carried_stamps(
            run_memory_stamps(&new.requirements, &cited),
            &carried,
        ))
        .map_err(|err| StoreError::Backend(format!("memory stamps did not serialise: {err}")))?;
        if facts.written >= i64::from(MEMORY_RUN_WRITE_CAP) {
            return Ok(RunMemoryWrite::CapReached {
                cap: MEMORY_RUN_WRITE_CAP,
            });
        }
        let holder = sqlx::query!(
            r#"
            SELECT id             AS "id: MemoryEntryId",
                   source         AS "source: MemorySource",
                   person_touched,
                   version
              FROM memory_entry
             WHERE project_id = $1 AND state IN ('active','suspect')
               AND lower(btrim(subject)) = lower(btrim($2::text))
             ORDER BY id LIMIT 1
               FOR UPDATE
            "#,
            scope.project.as_uuid(),
            new.subject.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-166 M2 D3: an amend supersedes exactly the entry, at exactly the version, it read;
        // a person's holder still answers `PersonHolds` below, first.
        if let Some(expected) = new.supersedes {
            let held = holder.as_ref().is_some_and(|holder| {
                run_memory_held_by_a_person(holder.source, holder.person_touched)
            });
            if !held && holder.as_ref().map(|holder| (holder.id, holder.version)) != Some(expected)
            {
                return Err(StoreError::Constraint(MEMORY_SUPERSEDE_MOVED.to_owned()));
            }
        }
        let old = match holder {
            Some(holder) if run_memory_held_by_a_person(holder.source, holder.person_touched) => {
                return Ok(RunMemoryWrite::PersonHolds {
                    existing: holder.id,
                });
            }
            Some(holder) => {
                let edit = MemoryEdit::superseded_by(new.id, facts.started_by, facts.lease_box_id);
                match apply_memory_edit(&mut tx, holder.id, edit).await {
                    Ok(Some(moved)) => Ok(Some(moved)),
                    Ok(None) => {
                        return Err(StoreError::Backend(format!(
                            "memory entry `{}` vanished under the row lock this transaction holds",
                            holder.id
                        )));
                    }
                    Err(err) => Err(err),
                }
            }
            None => Ok(None),
        };
        let written = match old {
            Ok(old) => {
                insert_run_memory_entry(&mut tx, &scope, step, &facts, &new, &evidence, &stamps)
                    .await
                    .map(|created| (old, created))
            }
            Err(err) => Err(err),
        };
        let (old, created) = match written {
            Ok(pair) => pair,
            Err(err) => {
                tx.rollback().await.map_err(map_sqlx)?;
                return Err(memory_write_refused(
                    &self.pool,
                    err,
                    scope.project,
                    new.subject.as_str(),
                    new.id,
                    Some(new.id),
                )
                .await);
            }
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(match old {
            Some(old) => RunMemoryWrite::Superseded { old, new: created },
            None => RunMemoryWrite::Created(created),
        })
    }

    // ---- MOD-166 M1: memory freshness (blueprint D4) ------------------------------------------

    /// One read; an id with no row is absent.
    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>> {
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"SELECT id AS "id: RequirementId", version FROM requirement WHERE id = ANY($1)"#,
            &ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(|row| (row.id, row.version)).collect())
    }

    /// `memory_cas_head`'s three decisions, then an `active` head (and an untrusted one for
    /// `usage`), then one statement: `suspect` with why and since, and the sweep's authorless
    /// `suspect_<reason>` revision.
    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Suspect),
            suspect: Some(Some((reason, at.trunc_subsecs(TIMESTAMPTZ_DIGITS)))),
            gate: if reason == SuspectReason::Usage {
                MemoryGate::ActiveUntrusted
            } else {
                MemoryGate::Active
            },
            box_id,
            ..MemoryEdit::untouched(match reason {
                SuspectReason::Pin => "suspect_pin",
                SuspectReason::Requirement => "suspect_requirement",
                SuspectReason::Usage => "suspect_usage",
            })
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// `memory_cas_head`'s three decisions, then [`memory_auto_retirable`] on the locked head,
    /// then one statement: `retired`, the suspicion and `confirmed_at` kept, and the sweep's
    /// authorless `auto_retired` revision.
    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Retired),
            gate: MemoryGate::AutoRetirable {
                period,
                at: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
            },
            box_id,
            ..MemoryEdit::untouched("auto_retired")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// A blank commit refused before anything is read, then `memory_cas_head`'s three
    /// decisions, then a pin to move on an unpinned entry, then one statement: `active`, the
    /// suspicion cleared, the stamps re-stamped from `requirement` (a gone one dropped), the
    /// baseline set to the counters, `confirmed_at = now()`, person-touched, the pin's commit
    /// (trimmed) and box moved if asked, and the `reconfirmed` revision.
    async fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> Result<MemoryUpdate> {
        let pin_commit = match reconfirm.pin_commit.as_deref() {
            Some(raw) => Some(
                memory_pin_commit(raw)
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned(),
            ),
            None => None,
        };
        let edit = MemoryEdit {
            state: Some(MemoryState::Active),
            restamp: true,
            touch: MemoryTouch::Always,
            suspect: Some(None),
            pin_commit: pin_commit.map(|commit| (commit, reconfirm.box_id)),
            restamp_requirements: true,
            rebaseline: true,
            author_id: Some(reconfirm.author_id),
            box_id: reconfirm.box_id,
            ..MemoryEdit::untouched("reconfirmed")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (MOD-166 M2 D4): a blank commit refused before anything is read, then
    /// `step_scope`'s fence (`FOR SHARE` on the step and its run), the revalidate-stage check,
    /// then `memory_cas_head`'s decisions with the run's project: another project's entry is
    /// `NotFound` straight after the row is locked, before its version, history or state is
    /// looked at; then the divergence and the closed entry, the answer's gate and one
    /// statement: the run's lease box on the revision, no author, and `person_touched` and
    /// `trusted` untouched.
    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate> {
        let pin_commit = match &answer {
            MemoryRevalidation::Reconfirm {
                pin_commit: Some(raw),
            } => Some(
                memory_pin_commit(raw)
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned(),
            ),
            _ => None,
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        let facts = capture_facts(&mut tx, step).await?;
        if facts.role != StepRole::Stage || facts.node_key.as_deref() != Some(REVALIDATE_KEY) {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_REVALIDATE_STEP.to_owned(),
            ));
        }
        let box_id = facts.lease_box_id;
        let edit = match answer {
            MemoryRevalidation::Reconfirm { .. } => MemoryEdit {
                state: Some(MemoryState::Active),
                restamp: true,
                suspect: Some(None),
                pin_commit: pin_commit.map(|commit| (commit, box_id)),
                restamp_requirements: true,
                rebaseline: true,
                box_id,
                ..MemoryEdit::untouched("revalidated")
            },
            MemoryRevalidation::Retire => MemoryEdit {
                state: Some(MemoryState::Retired),
                gate: MemoryGate::SuspectModelRetirable,
                box_id,
                ..MemoryEdit::untouched("revalidation_retired")
            },
            MemoryRevalidation::Decline { note } => MemoryEdit {
                suspect_note: Some(note.into_string()),
                gate: MemoryGate::Suspect,
                box_id,
                ..MemoryEdit::untouched("revalidation_declined")
            },
        };
        revise_memory_entry_on(
            &self.pool,
            tx,
            id,
            expected_version,
            edit,
            None,
            Some(scope.project),
        )
        .await
    }

    /// `memory_cas_head`'s three decisions, then one statement: `trusted` as asked,
    /// person-touched, and a `trusted` or `untrusted` revision, whether or not the mark moved.
    async fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            touch: MemoryTouch::Always,
            trusted: Some(trusted),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched(if trusted { "trusted" } else { "untrusted" })
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (MOD-166 M3 D3): `memory_cas_head`'s three decisions, then a person's
    /// entry, a set pin's shape and repo (`FOR KEY SHARE`, as a capture's; a kept or cleared pin
    /// checks nothing), the keys' count and one read of the project's requirements that have them
    /// (`FOR SHARE`, in id order), then one statement that replaces the stamps, sets or clears the
    /// pin unless it is kept, and writes the `facts_set` revision; the author and the box fail its
    /// foreign keys.
    ///
    /// Lock order (R1a L1): the pin's repo before the entry, as a project delete's cascade takes
    /// them (repo, then the entry's `pin_repo_id SET NULL`); read first, judged after the head.
    async fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let pin_project = match &facts.pin {
            MemoryPinChange::Set(pin) => sqlx::query_scalar!(
                r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
                pin.repo_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            MemoryPinChange::Keep | MemoryPinChange::Clear => None,
        };
        let head = match memory_cas_head(&mut tx, id, expected_version, None).await? {
            Ok(head) => head,
            Err((head, ancestor)) => return Ok(MemoryUpdate::Diverged { head, ancestor }),
        };
        if head.source != MemorySource::Person {
            return Err(StoreError::Constraint(MEMORY_FACTS_PERSON_ONLY.to_owned()));
        }
        let pin = match facts.pin {
            MemoryPinChange::Keep => None,
            MemoryPinChange::Clear => Some(None),
            MemoryPinChange::Set(pin) => {
                let commit = memory_pin_commit(&pin.commit)
                    .filter(|_| memory_pin_is_well_formed(&pin))
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned();
                if pin_project != Some(head.project_id) {
                    return Err(StoreError::Constraint(
                        MEMORY_PIN_OUTSIDE_THE_PROJECT.to_owned(),
                    ));
                }
                Some(Some(MemoryPin {
                    repo_id: Some(pin.repo_id),
                    commit,
                    paths: pin.paths,
                    box_id,
                }))
            }
        };
        let keys = memory_fact_keys(&facts.requirement_keys).map_err(StoreError::Constraint)?;
        let found = sqlx::query_as!(
            RequirementStamp,
            r#"
            SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
              FROM requirement r
             WHERE r.project_id = $1 AND r.key = ANY($2::text[])
             ORDER BY r.id
               FOR SHARE
            "#,
            head.project_id.as_uuid(),
            &keys[..],
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stamps = keys
            .iter()
            .map(|key| {
                found
                    .iter()
                    .find(|row| &row.key == key)
                    .cloned()
                    .ok_or_else(|| StoreError::Constraint(memory_stamp_unknown(key)))
            })
            .collect::<Result<Vec<_>>>()?;
        let stamps = serde_json::to_value(stamps).map_err(|err| {
            StoreError::Backend(format!("memory stamps did not serialise: {err}"))
        })?;
        let edit = MemoryEdit {
            set_pin: pin,
            set_stamps: Some(stamps),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched("facts_set")
        };
        revise_memory_entry_on(&self.pool, tx, id, expected_version, edit, None, None).await
    }

    /// One statement (MOD-166 M3 D2): the entry's project's newest `MEMORY_SHOWINGS_SCAN_RUNS`
    /// runs, each step of theirs whose `trim_record.memory.shown` is an array with an element
    /// whose `id` is the entry's text (`tally_memory_usage`'s guard), grouped per run, newest
    /// first, at most `MEMORY_SHOWINGS_MAX`. No index serves `run(project_id, queued_at)`; the
    /// bound keeps the sort small (plan A12, display only).
    async fn memory_showings(&self, id: MemoryEntryId) -> Result<Vec<MemoryShowing>> {
        let scan = i64::try_from(MEMORY_SHOWINGS_SCAN_RUNS)
            .map_err(|err| StoreError::Backend(format!("scan bound: {err}")))?;
        let max = i64::try_from(MEMORY_SHOWINGS_MAX)
            .map_err(|err| StoreError::Backend(format!("row bound: {err}")))?;
        let rows = sqlx::query!(
            r#"
            WITH recent AS (
                SELECT r.id, r.item_id, r.status, r.queued_at
                  FROM run r
                 WHERE r.project_id = (SELECT m.project_id FROM memory_entry m WHERE m.id = $1)
                 ORDER BY r.queued_at DESC, r.id DESC
                 LIMIT $2
            ), shown AS (
                SELECT s.run_id,
                       count(*)::int                                     AS steps,
                       (count(*) FILTER (WHERE s.status = 'failed'))::int AS failed
                  FROM recent c
                  JOIN run_step s ON s.run_id = c.id
                 WHERE EXISTS (
                       SELECT 1
                         FROM jsonb_array_elements(
                              CASE WHEN jsonb_typeof(s.trim_record -> 'memory' -> 'shown') = 'array'
                                   THEN s.trim_record -> 'memory' -> 'shown'
                                   ELSE '[]'::jsonb END) AS e(value)
                        WHERE e.value ->> 'id' = $1::uuid::text)
                 GROUP BY s.run_id
            )
            SELECT c.id        AS "run_id!: RunId",
                   c.item_id   AS "item_id?: ItemId",
                   i.key       AS "item_key?",
                   c.status    AS "status!: RunStatus",
                   c.queued_at AS "queued_at!",
                   w.steps     AS "steps!",
                   w.failed    AS "failed!"
              FROM shown w
              JOIN recent c ON c.id = w.run_id
              LEFT JOIN item i ON i.id = c.item_id
             ORDER BY c.queued_at DESC, c.id DESC
             LIMIT $3
            "#,
            id.as_uuid(),
            scan,
            max,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| MemoryShowing {
                run_id: row.run_id,
                item_id: row.item_id,
                item_key: row.item_key,
                status: row.status,
                queued_at: row.queued_at,
                steps: row.steps,
                failed: row.failed,
            })
            .collect())
    }
}

/// Amend, retire and MOD-166's four freshness verbs' shared body (plan D6, MOD-166 D4): one
/// transaction, [`memory_cas_head`] under `FOR UPDATE`, then [`MemoryEdit::refusal`] on the
/// locked head, then [`apply_memory_edit`]. A refusal from the statement rolls back first,
/// then [`memory_write_refused`] names it; `subject` is the amend's new subject, if any, so a
/// clash names the entry that holds it.
async fn revise_memory_entry(
    pool: &sqlx::PgPool,
    id: MemoryEntryId,
    expected_version: i32,
    edit: MemoryEdit,
    subject: Option<String>,
) -> Result<MemoryUpdate> {
    let tx = pool.begin().await.map_err(map_sqlx)?;
    revise_memory_entry_on(pool, tx, id, expected_version, edit, subject, None).await
}

/// [`revise_memory_entry`]'s body on a transaction the caller began (MOD-166 M2: a re-validation
/// answer takes its fence's locks first). `only_project` `Some` makes an entry of another project
/// `NotFound`, as if it did not exist, straight after the `FOR UPDATE` read and before the
/// compare-and-set compares its version, reads its history or looks at its state
/// ([`memory_cas_head`]).
async fn revise_memory_entry_on(
    pool: &sqlx::PgPool,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    id: MemoryEntryId,
    expected_version: i32,
    edit: MemoryEdit,
    subject: Option<String>,
    only_project: Option<ProjectId>,
) -> Result<MemoryUpdate> {
    let head = match memory_cas_head(&mut tx, id, expected_version, only_project).await? {
        Ok(head) => head,
        Err((head, ancestor)) => return Ok(MemoryUpdate::Diverged { head, ancestor }),
    };
    if let Some(code) = edit.refusal(&head) {
        return Err(StoreError::Constraint(code.to_owned()));
    }

    let updated = match apply_memory_edit(&mut tx, id, edit).await {
        Ok(Some(updated)) => updated,
        // Impossible: the row has been locked `FOR UPDATE` since this transaction's first
        // statement, and the `UPDATE` has no other conjunct.
        Ok(None) => {
            return Err(StoreError::Backend(format!(
                "memory entry `{id}` did not move from version {expected_version} under the row \
                 lock this transaction holds"
            )));
        }
        Err(err) => {
            tx.rollback().await.map_err(map_sqlx)?;
            let subject = subject.as_deref().unwrap_or(&head.subject);
            return Err(memory_write_refused(pool, err, head.project_id, subject, id, None).await);
        }
    };

    tx.commit().await.map_err(map_sqlx)?;
    Ok(MemoryUpdate::Updated(updated))
}

/// The refusal a delete gets after [`DELETE_ATTEMPTS`] serialization failures (review M1).
///
/// It says what happened and that nothing happened, because the alternative a caller might assume —
/// a partial delete — is the one thing a transaction cannot leave behind.
fn concurrent_write(entity: &str, id: impl core::fmt::Display, what: &str) -> String {
    format!(
        "{entity} {id} is being written to: {DELETE_ATTEMPTS} attempts each found {what} committed \
         after the count, and the delete took nothing"
    )
}

impl PgStore {
    /// One attempt of [`WriteStore::delete_workspace`]'s count-and-delete; `Ok(None)` is the
    /// `40001` the caller retries (review M1).
    async fn delete_workspace_once(&self, id: WorkspaceId) -> Result<Option<DeleteReach>> {
        let mut tx = begin_repeatable_read(&self.pool).await?;

        let Some(reach) = workspace_reach(&mut tx, id).await? else {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: id.to_string(),
            });
        };
        // MOD-138 A3: the workspace's graphs cascade with it, but `item_kind.default_graph_id` and
        // `item.step_graph_id` do not, so a held graph refuses the delete here, in `MemStore`'s
        // sentence and order, rather than as a `23503` mid-cascade. The FK stays the backstop
        // for a holder that commits after this read. A `UNION` sorts only by its own columns, so
        // the `COLLATE "C"` order goes on a derived table; the project slug breaks a tie between
        // two projects of the workspace holding the graph under the same prefix or key. MOD-147
        // D7: the workspace's own scope row cascades with it, so its holders do not hold.
        let held = sqlx::query!(
            r#"
            SELECT h.graph AS "graph!", h.project AS "project!", h.holder AS "holder!"
              FROM (SELECT g.name AS graph, pr.slug AS project, 'item_kind ' || k.prefix AS holder
                      FROM item_kind k
                      JOIN step_graph g ON g.id = k.default_graph_id
                      JOIN project pr ON pr.id = k.project_id
                     WHERE g.workspace_id = $1
                       AND pr.owner_workspace_id IS DISTINCT FROM $1
                    UNION ALL
                    SELECT g.name, pr.slug, 'item ' || i.key
                      FROM item i
                      JOIN step_graph g ON g.id = i.step_graph_id
                      JOIN project pr ON pr.id = i.project_id
                     WHERE g.workspace_id = $1
                       AND pr.owner_workspace_id IS DISTINCT FROM $1) h
             ORDER BY h.graph COLLATE "C", h.holder COLLATE "C", h.project COLLATE "C"
             LIMIT 1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(held) = held {
            return Err(StoreError::Constraint(workspace_graph_is_held(
                &held.graph,
                &held.holder,
                &held.project,
            )));
        }
        // MOD-143 S6: nor does `step_graph_phase.subgraph_graph_id` (NO ACTION). A holder graph
        // that goes with the workspace (its own, or its scope row's) does not hold; `MemStore`'s
        // sentence and order.
        let held = sqlx::query!(
            r#"
            SELECT h.graph AS "graph!", h.holder AS "holder!", h.owner AS "owner!"
              FROM (SELECT g.name AS graph, hg.name AS holder,
                           CASE WHEN hp.id IS NOT NULL THEN 'project `' || hp.slug || '`'
                                WHEN hw.id IS NOT NULL THEN 'workspace `' || hw.slug || '`'
                                ELSE 'library' END AS owner
                      FROM step_graph_phase p
                      JOIN step_graph g ON g.id = p.subgraph_graph_id
                      JOIN step_graph hg ON hg.id = p.graph_id
                      LEFT JOIN project hp ON hp.id = hg.project_id
                      LEFT JOIN workspace hw ON hw.id = hg.workspace_id
                     WHERE g.workspace_id = $1
                       AND hg.workspace_id IS DISTINCT FROM $1
                       AND hp.owner_workspace_id IS DISTINCT FROM $1) h
             ORDER BY h.graph COLLATE "C", h.holder COLLATE "C", h.owner COLLATE "C"
             LIMIT 1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(held) = held {
            return Err(StoreError::Constraint(workspace_graph_is_held_by_graph(
                &held.graph,
                &held.holder,
                &held.owner,
            )));
        }
        // MOD-147 A1: a live run of the scope row refuses; everything else the scope row owns
        // cascades with the workspace (`fk_project_owner_workspace`), counted in `reach`. The
        // `status IN (...)` is the live set (`RunStatus::is_active`, read.rs `LIVE_RUN_STATUSES`,
        // R1 M2); `workspace_delete_refuses_while_a_scope_row_run_is_live` walks every status.
        let live = sqlx::query_scalar!(
            r#"
            SELECT count(*) AS "live!"
              FROM run r JOIN project p ON p.id = r.project_id
             WHERE p.owner_workspace_id = $1
               AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if live > 0 {
            let slug =
                sqlx::query_scalar!("SELECT slug FROM workspace WHERE id = $1", id.as_uuid())
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
            return Err(StoreError::Constraint(workspace_has_live_run(
                &slug,
                rows(live),
            )));
        }
        // MOD-125 M2 D9 (M-3): a member project's run that recorded this workspace and is
        // stopped (DV-2: or running under the workspace's stop) refuses. Scope-row runs are A1's
        // (no double count). No row is locked here (DV-1): `workspace_stop` before `run` would
        // invert `claim_run`'s and `adopt_runs`' order against the `SET NULL` cascade below. A run
        // stopped after this snapshot conflicts with that cascade, the `40001` retries the
        // attempt, and the recount sees it
        // (`pg_criteria.rs::delete_workspace_recounts_a_run_stopped_under_it`).
        let held = sqlx::query_scalar!(
            r#"
            SELECT count(*) AS "held!"
              FROM run r JOIN project p ON p.id = r.project_id
             WHERE r.workspace_id = $1
               AND p.owner_workspace_id IS DISTINCT FROM $1
               AND (r.status = 'stopped'
                    OR (r.status = 'running'
                        AND EXISTS (SELECT 1 FROM workspace_stop ws WHERE ws.workspace_id = $1)))
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if held > 0 {
            let slug =
                sqlx::query_scalar!("SELECT slug FROM workspace WHERE id = $1", id.as_uuid())
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
            return Err(StoreError::Constraint(workspace_has_stopped_run(
                &slug,
                rows(held),
            )));
        }
        // MOD-122 M3 review R1 L1: the event sources of every project whose events can name
        // this workspace (its members, its scope row) and of every run that recorded it, locked
        // before either `DELETE` takes a parent row.
        let members = sqlx::query_scalar!(
            r#"
            SELECT project_id AS "project_id!" FROM workspace_project WHERE workspace_id = $1
            UNION
            SELECT id FROM project WHERE owner_workspace_id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        match lock_activity_sources(&mut tx, &members, Some(id.as_uuid())).await {
            Ok(()) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        // MOD-143 S6: a subgraph node of a graph that goes with the workspace (its own, or its
        // scope row's) lets go of its graph first: in one cascade, `fk_step_graph_phase_subgraph`'s
        // NO ACTION check can fire on a graph before the cascade has reached the node naming it.
        match sqlx::query!(
            r#"
            UPDATE step_graph_phase SET subgraph_graph_id = NULL, subgraph_source = NULL
             WHERE subgraph_graph_id IS NOT NULL
               AND graph_id IN (SELECT g.id FROM step_graph g
                                 WHERE g.workspace_id = $1
                                    OR g.project_id IN (SELECT p.id FROM project p
                                                         WHERE p.owner_workspace_id = $1))
            "#,
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        if let Some(scope) = scope_row_id(&mut *tx, id).await? {
            release_repo_references(&mut tx, scope).await?;
            // MOD-147 D7: the scope row goes first. Its kinds and items may hold the workspace's
            // own graphs, and in one cascade the `step_graph` delete's foreign-key check can fire
            // before the project's cascade has reached them; deleted here, they hold nothing by
            // the time the graphs go. `reach` was counted above, so the order changes no count.
            match sqlx::query!("DELETE FROM project WHERE id = $1", scope.as_uuid())
                .execute(&mut *tx)
                .await
            {
                Ok(_) => {}
                Err(err) if is_serialization_failure(&err) => return Ok(None),
                Err(err) => return Err(map_sqlx(err)),
            }
        }
        match sqlx::query!("DELETE FROM workspace WHERE id = $1", id.as_uuid())
            .execute(&mut *tx)
            .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(reach))
    }

    /// One attempt of [`close_out_accepted`](WriteStore::close_out_accepted), whose doc is the
    /// contract (MOD-135 R2a). `Ok(Err(_))` is the driver's `40P01`/`40001` at the item lock: the
    /// transaction was rolled back with nothing written, and the caller may run it again.
    ///
    /// # Errors
    ///
    /// Every refusal and failure of `close_out_accepted` but that one.
    async fn close_out_accepted_once(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<std::result::Result<Document, sqlx::Error>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        match Box::pin(Self::close_out_on(&mut tx, item, accept, summary, commits)).await? {
            Ok(written) => {
                tx.commit().await.map_err(map_sqlx)?;
                Ok(Ok(written))
            }
            Err(err) => Ok(Err(err)),
        }
    }

    /// The close-out's statements on the caller's transaction `tx`, from its first lock to the
    /// item's close, without the commit (MOD-135 M3): `close_out_accepted_once` commits it, and
    /// `pg/draft.rs`'s `close_out_with_follow_ups` mints and links the accepted drafts after it in
    /// the same transaction. `Ok(Err(_))` is the driver's `40P01`/`40001` at the item lock, which
    /// the caller rolls back and may run again. A refusal answers before any write, so a caller
    /// that drops `tx` on it writes nothing.
    ///
    /// # Errors
    ///
    /// Every refusal and failure of `close_out_accepted` but the retryable one.
    pub(super) async fn close_out_on(
        tx: &mut PgConnection,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<std::result::Result<Document, sqlx::Error>> {
        let (resolution, names) = (accept.resolution, accept.names);

        // MOD-150 M2 D4: a named `duplicate` takes `propose_link`'s per-item advisory lock, so a
        // concurrent agent proposal of another canonical meets the second-canonical check rather
        // than `uq_item_link_one_canonical` (23505). It is taken first, before the item row lock:
        // the proposal takes the advisory lock and then, inserting, a `FOR KEY SHARE` lock on this
        // item row; the other order would deadlock against it.
        if resolution == Resolution::Duplicate && names.is_some() {
            Box::pin(advisory_xact_lock(
                tx,
                format!("item_link:duplicates:{item}"),
            ))
            .await?;
        }

        // MOD-135 R1a (review F1): the accepted requirements are share-locked, in id order,
        // before the item row. `revise_requirement` (amend, withdraw) locks its requirement
        // `FOR UPDATE` and then, inserting its revision and citation, takes `FOR KEY SHARE` on the
        // deciding item; when that item is this one, holding it `FOR UPDATE` while waiting here
        // closed a cycle (`40P01`). Nothing is refused here: an unknown id locks no row, and the
        // guards below still decide each citation in the order given, under these same locks.
        // R2a: this order opens a cycle with `delete_project` instead (it holds the item, then
        // its cascade needs these rows `FOR UPDATE`); that one aborts the close-out at the item
        // lock below, and `close_out_accepted` retries ([`CLOSE_OUT_ATTEMPTS`]).
        let reconfirmed: Vec<Uuid> = accept
            .reconfirm
            .iter()
            .map(|accepted| accepted.requirement.as_uuid())
            .collect();
        if !reconfirmed.is_empty() {
            sqlx::query!(
                "SELECT id FROM requirement WHERE id = ANY($1) ORDER BY id FOR SHARE",
                &reconfirmed[..],
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        // Review L1: with a name, the two item rows are locked in id order, the closing one
        // `FOR UPDATE` and the named one `FOR KEY SHARE` (its link insert's foreign-key lock,
        // taken early). Two close-outs naming each other would otherwise each hold their own row
        // and wait on the other's (`40P01`).
        let named = names.filter(|named| *named != item);
        if let Some(named) = named.filter(|named| named.as_uuid() < item.as_uuid()) {
            Box::pin(key_share_item(tx, named)).await?;
        }
        // MOD-135 R2a: the likeliest wait of this transaction a cycle closes on. A
        // `delete_project` holds the item `FOR NO KEY UPDATE` and its cascade then waits on a
        // requirement locked above; Postgres aborts this side, and `close_out_accepted` runs it
        // again. Narrower windows against the same delete are not retried and surface `40P01`:
        // the requirements' `FOR SHARE` with several re-confirms (the cascade takes them in scan
        // order), the named item's `key_share_item` mid-cascade, and the commit upsert against
        // `release_repo_references`. Each needs a project delete during this close-out. With
        // follow-ups (`pg/draft.rs`, MOD-135 M3 D4), two more: a `delete_project` cascading over
        // a draft this write holds, met at `lock_pending`; a `delete_item_kind` setting an
        // accepted draft's kind `NULL` while the mint waits on that kind.
        let locked = match sqlx::query!(
            r#"SELECT status     AS "status: Status",
                      project_id AS "project_id: ProjectId"
                 FROM item WHERE id = $1 FOR UPDATE"#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(locked) => locked,
            Err(err) if is_serialization_failure(&err) => return Ok(Err(err)),
            Err(err) => return Err(map_sqlx(err)),
        };
        let Some(locked) = locked else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        };
        let status = locked.status;
        if let Some(named) = named.filter(|named| named.as_uuid() > item.as_uuid()) {
            Box::pin(key_share_item(tx, named)).await?;
        }

        if let Some(live) = sqlx::query!(
            r#"
            SELECT id     AS "id: RunId",
                   status AS "status: RunStatus"
              FROM run
             WHERE item_id = $1 AND status IN ('queued','running','awaiting_approval','stopped','waiting')
             ORDER BY queued_at, id
             LIMIT 1
            "#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        {
            return Err(StoreError::Constraint(item_has_a_live_run(
                item,
                live.id,
                live.status,
            )));
        }

        if summary.kind != "summary" {
            return Err(StoreError::Constraint(close_out_needs_a_summary(
                &summary.kind,
            )));
        }
        if summary.item_id != item {
            return Err(StoreError::Constraint(summary_names_another_item(
                item,
                summary.item_id,
            )));
        }
        // MOD-144: `done`/`concluded` need a finished item: its latest graph run, `cancelled`
        // skipped, is `done`. Read under the item lock; no run can go live meanwhile (`create_run`
        // takes the same lock).
        let latest_run = sqlx::query!(
            r#"SELECT id     AS "id: RunId",
                      status AS "status: RunStatus"
                 FROM run
                WHERE item_id = $1 AND kind = 'graph' AND status <> 'cancelled'
                ORDER BY queued_at DESC, id DESC
                LIMIT 1"#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let latest = latest_run.as_ref().map(|run| run.status);
        // ANA-35 §7.1's law, not §4.3's table: close-out is the only way into `closed` (MOD-38
        // PRD D1). `chk_item_resolution_iff_closed` would refuse a missing resolution; this refuses
        // a wrong one, before the first write.
        if !resolution.closes_from(status, latest == Some(RunStatus::Done)) {
            return Err(StoreError::Constraint(resolution_not_closable(
                item,
                ItemState::of(status, latest),
                resolution,
            )));
        }
        // MOD-135 S4: `closes_from` passed, so `done` and `concluded` stand over a `done` run;
        // every record of it must have landed. Only those two ask, so only they read.
        if let Some(run) = latest_run.as_ref().map(|run| run.id)
            && resolution.needs_landed_work()
        {
            let records = sqlx::query!(
                r#"SELECT repo_id AS "repo_id: RepoId",
                          state   AS "state: IntegrationState"
                     FROM integration WHERE run_id = $1"#,
                run.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if let Some(why) = close_out_landed_refusal(
                item,
                resolution,
                run,
                records.into_iter().map(|row| (row.repo_id, row.state)),
            ) {
                return Err(StoreError::Constraint(why));
            }
        }
        // MOD-150 M2 D2: the link a `duplicate` or `superseded` close-out names or needs. Boxed,
        // as are the lock and the upsert, for `propose_link`'s stack reason.
        let link = Box::pin(close_out_link(
            tx,
            item,
            locked.project_id,
            resolution,
            names,
        ))
        .await?;

        // MOD-135 S8: each accepted citation, in the order given, as `reconfirm` decides it (live,
        // then withdrawn), then the stale check against the version the person saw. The
        // requirement is already share-locked (R1a, above); `FOR SHARE OF r` re-takes that lock.
        for accepted in &accept.reconfirm {
            let kind = accepted.kind;
            let cited = sqlx::query!(
                r#"
                SELECT r.key     AS "key!",
                       r.state   AS "state: RequirementState",
                       r.version AS "version!"
                  FROM item_requirement ir
                  JOIN requirement r ON r.id = ir.requirement_id
                 WHERE ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
                   AND ir.deleted_at IS NULL
                   FOR SHARE OF r
                "#,
                item.as_uuid(),
                accepted.requirement.as_uuid(),
                kind.as_str(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, accepted.requirement, kind),
            })?;
            if cited.state == RequirementState::Withdrawn
                && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
            {
                return Err(StoreError::Constraint(withdrawn_requirement_cited(
                    &cited.key, kind,
                )));
            }
            if cited.version != accepted.version {
                return Err(StoreError::Constraint(reconfirm_saw_another_version(
                    &cited.key,
                    kind,
                    accepted.version,
                    cited.version,
                )));
            }
        }

        let mut probed: Vec<StepId> = Vec::new();
        for row in commits {
            if !probed.contains(&row.run_step_id) {
                step_exists(tx, row.run_step_id).await?;
                probed.push(row.run_step_id);
            }
        }

        let written = insert_document(tx, summary).await?;

        for row in commits {
            sqlx::query!(
                "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash, after_hash) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET before_hash = EXCLUDED.before_hash, \
                        after_hash  = EXCLUDED.after_hash",
                row.run_step_id.as_uuid(),
                row.repo_id.as_uuid(),
                row.before_hash,
                row.after_hash,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        if let Some((from, to, kind)) = link {
            Box::pin(upsert_link(tx, from, to, kind, None)).await?;
        }

        // MOD-135 S8: the re-stamps, each to the version the person saw (checked current above,
        // and held so by the `FOR SHARE` lock).
        for accepted in &accept.reconfirm {
            sqlx::query!(
                "UPDATE item_requirement SET requirement_version = $4 \
                  WHERE item_id = $1 AND requirement_id = $2 AND kind = $3 \
                    AND deleted_at IS NULL",
                item.as_uuid(),
                accepted.requirement.as_uuid(),
                accepted.kind.as_str(),
                accepted.version,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        let closed = sqlx::query!(
            "UPDATE item SET status = 'closed', resolution = $3, closed_at = clock_timestamp() \
              WHERE id = $1 AND status = $2",
            item.as_uuid(),
            status.as_str(),
            resolution.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if closed != 1 {
            // Impossible: the item was locked `FOR UPDATE` before any read the close-out was
            // decided on, so the status it was decided against is still the row's.
            return Err(StoreError::Backend(format!(
                "item `{item}` did not move `{status}` -> `closed` under the row lock this \
                 transaction holds: no rule of ANA-2 §4.3 can produce this"
            )));
        }

        // MOD-154 D4: settle every pending status request of `item` atomically with close-out.
        let rejected_reason = format!("item closed as {resolution}");
        sqlx::query!(
            "UPDATE status_request
                SET status = CASE
                        WHEN requested_status = 'closed'
                         AND (resolution IS NULL OR resolution = $3)
                        THEN 'accepted'
                        ELSE 'rejected'
                    END,
                    decided_by = $2,
                    decided_at = clock_timestamp(),
                    decision_reason = CASE
                        WHEN requested_status = 'closed'
                         AND (resolution IS NULL OR resolution = $3)
                        THEN NULL
                        ELSE $4
                    END
              WHERE item_id = $1 AND status = 'pending'",
            item.as_uuid(),
            written.created_by.as_uuid(),
            resolution.as_str(),
            rejected_reason,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        Ok(Ok(written))
    }
}

mod catalogue;
mod graphs;
mod hierarchy;
mod items_agents;
mod runs;
mod settings;
mod targets;
pub(super) use catalogue::*;
pub(super) use graphs::*;
pub(crate) use hierarchy::*;
pub(super) use items_agents::*;
use targets::*;
