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
use htui_core::model::{COORDINATOR_PHASE, CoordinatorOwner, CoordinatorRunSpec, CoordinatorStart};
use htui_core::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorTurn, RelayedTurn, TurnLease, TurnStart,
};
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
    coordinator_owner_is_a_scope_row, coordinator_owner_not_the_scope_row,
    relayed_turn_needs_a_lease,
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

/// MOD-150 M3 D3: whose documents a [`DocumentRef`] names: an item's (`item` set), or a
/// project's own (`item` `None`). `project` is the document rows' `project_id` either way.
#[derive(Debug, Clone, Copy)]
struct DocOwner {
    /// `document.project_id`.
    project: ProjectId,
    /// `document.item_id`.
    item: Option<ItemId>,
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

    fn start_coordinator_run(
        &self,
        spec: &CoordinatorRunSpec,
    ) -> impl Future<Output = Result<CoordinatorStart>> {
        self.start_coordinator_run_impl(spec)
    }

    fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> impl Future<Output = Result<TurnStart>> {
        self.start_coordinator_turn_impl(spec, lease, checklist_of)
    }

    fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> impl Future<Output = Result<bool>> {
        self.finish_coordinator_turn_impl(run, owner, status, failure)
    }

    fn reap_coordinator_turns(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<Vec<RunId>>> {
        self.reap_coordinator_turns_impl(box_id, now)
    }

    fn checklist_turns_due(
        &self,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Vec<ChecklistDue>>> {
        self.checklist_turns_due_impl(box_id)
    }

    fn last_coordinator_turn(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Option<CoordinatorTurn>>> {
        self.last_coordinator_turn_impl(project)
    }

    fn relayed_turns(
        &self,
        project: ProjectId,
        limit: u8,
    ) -> impl Future<Output = Result<Vec<RelayedTurn>>> {
        self.relayed_turns_impl(project, limit)
    }

    fn coordinator_groups(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Vec<CoordinatorGroup>>> {
        self.coordinator_groups_impl(workspace)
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

    fn create_step(&self, new: NewRunStep) -> impl Future<Output = Result<RunStep>> {
        self.create_step_impl(new)
    }

    fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.transition_run_impl(run, from, to, at)
    }

    fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.transition_step_impl(step, from, to, at)
    }

    fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> impl Future<Output = Result<()>> {
        self.finish_step_impl(fence, step, outcome)
    }

    fn interrupt_step(
        &self,
        step: StepId,
        note: &str,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.interrupt_step_impl(step, note, at)
    }

    fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.answer_gate_impl(step, outcome, note, at)
    }

    fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> impl Future<Output = Result<()>> {
        self.select_fanout_impl(run, position, attempt, winner, reason)
    }

    fn supersede_step(&self, step: StepId) -> impl Future<Output = Result<()>> {
        self.supersede_step_impl(step)
    }

    fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> impl Future<Output = Result<()>> {
        self.upsert_step_tree_impl(fence, step, trees)
    }

    fn set_isolation_path(
        &self,
        fence: StepFence,
        step: StepId,
        path: &str,
    ) -> impl Future<Output = Result<()>> {
        self.set_isolation_path_impl(fence, step, path)
    }

    fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> impl Future<Output = Result<()>> {
        self.record_folder_sync_impl(fence, step, repo, files_changed)
    }

    fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<()>> {
        self.record_commits_impl(fence, step, commits)
    }

    fn record_branch(
        &self,
        fence: StepFence,
        step: StepId,
        branch: &Value,
    ) -> impl Future<Output = Result<bool>> {
        self.record_branch_impl(fence, step, branch)
    }

    fn insert_run_plan(
        &self,
        fence: StepFence,
        plan: NewRunPlan,
    ) -> impl Future<Output = Result<RunPlan>> {
        self.insert_run_plan_impl(fence, plan)
    }

    fn admit_plan(
        &self,
        fence: StepFence,
        admission: PlanAdmission,
    ) -> impl Future<Output = Result<RunPlan>> {
        self.admit_plan_impl(fence, admission)
    }

    fn abandon_plans(
        &self,
        fence: StepFence,
        planner_step: StepId,
    ) -> impl Future<Output = Result<u32>> {
        self.abandon_plans_impl(fence, planner_step)
    }

    fn record_command_run(&self, new: NewCommandRun) -> impl Future<Output = Result<CommandRun>> {
        self.record_command_run_impl(new)
    }

    fn command_runs(&self, step: StepId) -> impl Future<Output = Result<Vec<CommandRun>>> {
        self.command_runs_impl(step)
    }

    fn write_document(&self, new: NewDocument) -> impl Future<Output = Result<Document>> {
        self.write_document_impl(new)
    }

    fn write_owner_document(
        &self,
        new: NewOwnerDocument,
    ) -> impl Future<Output = Result<OwnerDocument>> {
        self.write_owner_document_impl(new)
    }

    fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> impl Future<Output = Result<()>> {
        self.promote_step_impl(step, at)
    }

    fn record_opening(
        &self,
        step: StepId,
        opening: StepOpening,
    ) -> impl Future<Output = Result<()>> {
        self.record_opening_impl(step, opening)
    }

    fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.pass_step_impl(fence, step, note, at)
    }

    fn park_step(
        &self,
        fence: StepFence,
        step: StepId,
    ) -> impl Future<Output = Result<ParkOutcome>> {
        self.park_step_impl(fence, step)
    }

    fn fail_run(
        &self,
        run: RunId,
        failure: &str,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> {
        self.fail_run_impl(run, failure, at)
    }

    fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> {
        self.finish_run_impl(run, to, failure, at)
    }

    fn integrations(&self, run: RunId) -> impl Future<Output = Result<Vec<Integration>>> {
        self.integrations_impl(run)
    }

    fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> impl Future<Output = Result<Vec<Integration>>> {
        self.take_integrations_impl(box_id, owner, ttl, run)
    }

    fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> impl Future<Output = Result<bool>> {
        self.settle_integration_impl(run, repo, owner, outcome)
    }

    fn retry_landing(&self, run: RunId) -> impl Future<Output = Result<usize>> {
        self.retry_landing_impl(run)
    }

    fn record_prepared(
        &self,
        fence: StepFence,
        row: &NewRunCollect,
    ) -> impl Future<Output = Result<bool>> {
        self.record_prepared_impl(fence, row)
    }

    fn run_collects(&self, run: RunId) -> impl Future<Output = Result<Vec<RunCollect>>> {
        self.run_collects_impl(run)
    }

    fn await_collect(&self, fence: StepFence, run: RunId) -> impl Future<Output = Result<usize>> {
        self.await_collect_impl(fence, run)
    }

    fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<RequestCollect>> {
        self.request_collect_impl(run, consents, user, at)
    }

    fn pending_collects(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> {
        self.pending_collects_impl(box_id)
    }

    fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.settle_collect_impl(fence, run, repo, outcome, at)
    }

    fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<Document>> {
        self.close_out_impl(item, resolution, names, summary, commits)
    }

    fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<Document>> {
        self.close_out_accepted_impl(item, accept, summary, commits)
    }

    fn add_note(&self, note: NewNote) -> impl Future<Output = Result<Note>> {
        self.add_note_impl(note)
    }

    fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> impl Future<Output = Result<CasOutcome<RequirementSpec>>> {
        self.set_requirement_spec_impl(project, expected_version, owner_id, preamble)
    }

    fn create_requirement_area(
        &self,
        new: NewRequirementArea,
    ) -> impl Future<Output = Result<RequirementArea>> {
        self.create_requirement_area_impl(new)
    }

    fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> impl Future<Output = Result<Requirement>> {
        self.mint_requirement_impl(area, new)
    }

    fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> impl Future<Output = Result<Vec<Requirement>>> {
        self.mint_requirements_impl(batch)
    }

    fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> impl Future<Output = Result<RequirementUpdate>> {
        self.amend_requirement_impl(id, expected_version, patch, amended_by)
    }

    fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> impl Future<Output = Result<RequirementUpdate>> {
        self.withdraw_requirement_impl(id, expected_version, withdrawn_by, author_id, box_id)
    }

    fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> impl Future<Output = Result<ItemRequirement>> {
        self.cite_impl(item, requirement, kind, proposed_by)
    }

    fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> impl Future<Output = Result<()>> {
        self.uncite_impl(item, requirement, kind)
    }

    fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> impl Future<Output = Result<ItemRequirement>> {
        self.reconfirm_impl(item, requirement, kind)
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

    fn write_step_document(
        &self,
        fence: StepFence,
        new: NewDocument,
    ) -> impl Future<Output = Result<Document>> {
        self.write_step_document_impl(fence, new)
    }

    fn add_step_note(&self, fence: StepFence, note: NewNote) -> impl Future<Output = Result<Note>> {
        self.add_step_note_impl(fence, note)
    }

    fn propose_link(
        &self,
        fence: StepFence,
        link: ProposeLink,
    ) -> impl Future<Output = Result<ItemLink>> {
        self.propose_link_impl(fence, link)
    }

    fn withdraw_link(
        &self,
        fence: StepFence,
        link: WithdrawLink,
    ) -> impl Future<Output = Result<ItemLink>> {
        self.withdraw_link_impl(fence, link)
    }

    fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> impl Future<Output = Result<DocumentLink>> {
        self.propose_document_link_impl(fence, link)
    }

    fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> impl Future<Output = Result<DocumentLink>> {
        self.withdraw_document_link_impl(fence, link)
    }

    fn item_by_key(
        &self,
        project: ProjectId,
        key: &str,
    ) -> impl Future<Output = Result<Option<ItemId>>> {
        self.item_by_key_impl(project, key)
    }

    fn lease_holds(&self, run: RunId, fence: StepFence) -> impl Future<Output = Result<bool>> {
        self.lease_holds_impl(run, fence)
    }

    fn enqueue_command(&self, new: NewCommandRun) -> impl Future<Output = Result<CommandRun>> {
        self.enqueue_command_impl(new)
    }

    fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> impl Future<Output = Result<Option<CommandRun>>> {
        self.claim_command_impl(id, claimant, limit)
    }

    fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> impl Future<Output = Result<bool>> {
        self.beat_command_impl(id, claimant)
    }

    fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> impl Future<Output = Result<bool>> {
        self.finish_command_impl(id, claimant, status, exit_code, output)
    }

    fn cancel_command(&self, id: CommandRunId) -> impl Future<Output = Result<bool>> {
        self.cancel_command_impl(id)
    }

    fn put_command_log(&self, log: CommandLog) -> impl Future<Output = Result<()>> {
        self.put_command_log_impl(log)
    }

    fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> impl Future<Output = Result<Option<StoredCommandLog>>> {
        self.command_log_of_run_impl(run, id)
    }

    async fn open_permissions(&self, scope: &Scope) -> Result<Vec<WaitingPermission>> {
        super::relay::open_permissions(self, scope).await
    }

    fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> impl Future<Output = Result<MemoryEntry>> {
        self.create_memory_entry_impl(project, new)
    }

    fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.amend_memory_entry_impl(id, expected_version, patch)
    }

    fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.retire_memory_entry_impl(id, expected_version, author_id, box_id)
    }

    fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> impl Future<Output = Result<MemorySupersede>> {
        self.supersede_memory_entry_impl(old, expected_version, new)
    }

    fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> impl Future<Output = Result<RunMemoryWrite>> {
        self.write_run_memory_impl(fence, step, new)
    }

    fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> impl Future<Output = Result<BTreeMap<RequirementId, i32>>> {
        self.requirement_versions_impl(ids)
    }

    fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.flag_memory_suspect_impl(id, expected_version, reason, box_id, at)
    }

    fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.auto_retire_memory_impl(id, expected_version, period, box_id, at)
    }

    fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.reconfirm_memory_entry_impl(id, expected_version, reconfirm)
    }

    fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.revalidate_memory_entry_impl(fence, step, id, expected_version, answer)
    }

    fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.set_memory_trusted_impl(id, expected_version, trusted, author_id, box_id)
    }

    fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> impl Future<Output = Result<MemoryUpdate>> {
        self.set_memory_facts_impl(id, expected_version, facts, author_id, box_id)
    }

    fn memory_showings(
        &self,
        id: MemoryEntryId,
    ) -> impl Future<Output = Result<Vec<MemoryShowing>>> {
        self.memory_showings_impl(id)
    }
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
}

mod catalogue;
mod coordinator_turns;
mod graphs;
mod hierarchy;
mod items_agents;
mod landing;
mod links_commands;
mod memory;
mod requirements;
mod runs;
mod settings;
mod steps;
mod targets;
pub(super) use catalogue::*;
pub(super) use graphs::*;
pub(crate) use hierarchy::*;
pub(super) use items_agents::*;
use landing::*;
pub(super) use links_commands::*;
use memory::*;
pub(super) use requirements::*;
use steps::*;
use targets::*;
