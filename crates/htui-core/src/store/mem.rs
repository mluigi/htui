//! In-memory store (`MemStore`), blueprint B.8.
//!
//! Every row of `docs/ANA-9.md` §5 the TUI reads lives in one [`std::sync::RwLock`]-guarded map,
//! and every trait method is a single call to the private `read` or `write` helper with a
//! plain, non-async closure that computes and clones owned values. The async bodies contain no
//! `.await` at all, so holding a lock guard across a suspension point is structurally impossible
//! rather than a convention (plan D6).
//!
//! The rules the store enforces are the ones MOD-6's `PgStore` will have to enforce too, which is
//! why they are pinned by `store::conformance` rather than by tests of this type: the per
//! `(project, prefix)` key counter and the absent delete path of §4.1, and the compare-and-set on
//! `version` with its `Diverged { head, ancestor }` answer of §4.2.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, PoisonError, RwLock};

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};

use serde_json::Value;

use crate::clock::Clock;
#[cfg(feature = "test-support")]
use crate::clock::TestClock;
use crate::model::ArtifactLinkId;
use crate::model::MemoryNeighbourScore;
use crate::model::box_::{ScopeRepo, no_checkout_of};
use crate::model::link::{
    ArtifactLinkKind, DocumentLink, DocumentRef, ItemArtifactLink, LinkedDocument,
    ProposeDocumentLink, ProposeLink, WithdrawDocumentLink, WithdrawLink,
};
use crate::model::split_qualified;
use crate::model::{
    AcceptedReconfirm, CloseOutAccept, CloseOutChecklist, CloseOutFacts, CloseOutRecord,
    CloseOutWaiting, OpenChild, waits_for_close_out,
};
use crate::model::{
    ActivityClass, ActivityEvent, ActivityKind, ActivityPage, PINNED_LIMIT, activity_text,
    park_kind,
};
use crate::model::{
    Agent, AgentBox, AgentId, AgentSummary, AnswerOutcome, AnswerRefusal, AppUser,
    BOX_PROBE_SPEC_KEY, BatchClose, BatchId, Binding, BindingChange, BindingKey, BindingLevel,
    BindingRef, BoundSkill, BoxEdit, BoxId, BoxInfo, BoxProbe, BoxProfile, BoxRecord, BoxRow,
    BoxSettings, BoxTool, CancelRequest, ChatRunSpec, CitationKind, Claim, CommandRun,
    CommandRunId, CommandRunStatus, CoverageRow, DEFAULT_MAX_CONCURRENT_ITEMS, Document,
    DocumentHead, DocumentId, EventKind, Executor, FOLLOW_UP_RUN_CANCELLED,
    FOLLOW_UP_SESSION_ENDED, FollowUpRefusal, FollowUpRequest, FollowUpSettle, FollowUpView,
    FollowUpWindow, GateOutcome, Item, ItemCitation, ItemFilter, ItemId, ItemKind, ItemKindId,
    ItemKindPatch, ItemLink, ItemPatch, ItemRequirement, ItemRevision, ItemSummary, LinkEdge,
    LinkGraph, LinkKind, LinkNode, MemoryBody, MemoryEntry, MemoryEntryId, MemoryKind, MemoryPatch,
    MemoryRevision, MemoryState, MemorySubject, MemorySupersede, MemoryUpdate, NewCommandRun,
    NewDocument, NewFollowUp, NewItem, NewItemKind, NewMemoryEntry, NewNote, NewPersona,
    NewProject, NewPromptTemplate, NewRepo, NewRequirement, NewRequirementArea, NewRun, NewRunStep,
    NewSkill, NewSkillVersion, NewStepGraph, NewWorkspace, Note, OpenPermission, PendingStop,
    PermissionChoice, PermissionId, PermissionStatus, Persona, PersonaId, PersonaPatch, PhaseAgent,
    PhaseId, PhasePatch, Project, ProjectId, ProjectPatch, ProjectRef, ProjectType, PromptScope,
    PromptTemplate, PromptTemplateId, QueueBatch, QueueEntry, QueueMove, QueueRow, QueueRunFact,
    QueueSetting, QueuedFollowUp, RelaySessionId, RelayView, Repo, RepoBoxPath, RepoId, RepoPatch,
    Requirement, RequirementArea, RequirementAreaId, RequirementFilter, RequirementId,
    RequirementPatch, RequirementRevision, RequirementSpec, RequirementState, RequirementUpdate,
    Resolution, ResolveScope, ResolvedGraph, ResolvedInput, ResolvedPhase, Run, RunCommand,
    RunCommandId, RunCommandKind, RunCommandStatus, RunId, RunKind, RunMode, RunStatus, RunStep,
    RunStepCommit, RunStepSummary, RunStepTree, RunSummary, Scope, SessionEvent, SettleOutcome,
    Skill, SkillBindingId, SkillId, SkillPatch, SkillVersion, Status, StepGraph, StepGraphId,
    StepGraphPatch, StepGraphPhase, StepId, StepOpening, StepOutcome, StepPermission, StepStatus,
    StepTail, StopMode, TIMESTAMPTZ_DIGITS, ToolCallCount, UpstreamEntry, UserId, WaitingCandidate,
    WaitingPermission, WaitingSubject, Workspace, WorkspaceBoxPath, WorkspaceId, WorkspacePatch,
    WorkspaceProject, WorkspaceRunCounts, WorkspaceStop, WorkspaceSummary, canonical_declared_tags,
    memory_subject_key, missing_tags_failure, moved_order, overlaps, prompt_summary, scope_of,
};
use crate::model::{
    AttachedBox, BoxChoice, BoxChoices, BoxKind, LivenessRead, LivenessWindows, NewChildBox,
    NewRemoteBox, NewRemoteContainer, NewTarget, RunEvidence, StepEvidence, Target, TargetEdit,
    TargetId, TargetKind, TargetProbe, TargetProbeOutcome, WaitBox, box_target_names, deadline_of,
    locator_refusal, probe_digest_refusal, probe_error_is_blank, probe_of_another_box,
    target_name_refusal, target_not_bound, target_takes_no_probe,
};
use crate::model::{
    BoundCommand, BoundEnvPreset, Command, CommandCandidate, CommandId, CommandPatch, EnvPreset,
    EnvPresetId, EnvPresetPatch, NewCommand, NewEnvPreset, command_patch_refusal,
    new_command_refusal, resolve_commands,
};
use crate::model::{
    BoundMcp, McpCandidate, McpServer, McpServerId, McpServerPatch, NewMcpServer,
    mcp_server_patch_refusal, new_mcp_server_refusal, resolve_mcp,
};
use crate::model::{
    CAPTURE_KEY, MEMORY_RUN_WRITE_CAP, MemoryBaseline, MemoryFreshness, MemoryRevalidation,
    MemorySource, MemoryUsage, NewRunMemory, REVALIDATE_KEY, RunMemoryWrite, RunProvenance,
};
use crate::model::{
    COLLECT_KEY, CollectConsent, CollectSettle, CollectState, NewRunCollect, PREPARE_KEY,
    RequestCollect, RunCollect,
};
use crate::model::{COMMAND_LOG_STORE_MAX, CommandLog, StoredCommandLog};
use crate::model::{COORDINATOR_PHASE, CoordinatorOwner, CoordinatorRunSpec, CoordinatorStart};
use crate::model::{DEFAULT_TARGET_KEY, DefaultTarget};
use crate::model::{EdgeId, GraphBody, GraphScope, NodeBody, PhasePart, StepGraphEdge};
use crate::model::{
    EnvPresetCandidate, env_preset_patch_refusal, new_env_preset_refusal, resolve_env_presets,
};
use crate::model::{
    IndexChanges, IndexedCollection, IndexerLease, LeaseTake, StepTranscript, TranscriptKey,
};
use crate::model::{IntegrateMode, IntegrateSnapshot, Integration, IntegrationState, LandOutcome};
use crate::model::{ItemState, latest_graph_run, latest_live_graph_run};
use crate::model::{LogShipLevel, NewWorkerLog, WorkerLogLine};
use crate::model::{
    MEMORY_SHOWINGS_MAX, MEMORY_SHOWINGS_SCAN_RUNS, MemoryFacts, MemoryPinChange, MemoryShowing,
};
use crate::model::{MemoryPin, MemoryReconfirm, MemorySuspicion, RequirementStamp, SuspectReason};
use crate::model::{NewOwnerDocument, NewRunPlan, OwnerDocument, PlanStatus, RunPlan, StepRole};
use crate::model::{PlanAdmission, PlanToAdmit};
use crate::model::{RefusedLanding, RunLanding};
use crate::prompt::DEFAULT_TEMPLATES;
use crate::prompt::settings::{SettingKey, rung_refusal, validate};
use crate::qdrant::{QDRANT_URL_KEY, QdrantUrl, StoredQdrantUrl};
use crate::seed;
use crate::store::activity::ActivityStore;
use crate::store::error::{Result, StoreError};
use crate::store::graph_rules::{
    body_agent_refs, body_persona_refs, default_edges_follow, edge_predicate,
    graph_body_graph_refs, graph_body_shape_refusal, graph_body_topology_refusal,
    graph_body_walk_refusal, graph_usable_by, phase_row_refusal, subgraph_scope_reaches,
};
use crate::store::index_changes::IndexChangesStore;
use crate::store::indexer_lease::IndexerLeaseStore;
use crate::store::traits::command_log_too_large;
use crate::store::traits::{
    BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN, BOX_PROBE_SPEC_NOT_AN_OBJECT, BOX_SETTINGS_NOT_AN_OBJECT,
    BindingFacts, BindingHome, COMMAND_STALE_AFTER, CasOutcome, DeleteReach, DeleteTarget,
    EXECUTOR_MUST_BE_KNOWN, MAX_PARENT_DEPTH, ParkOutcome, QueueStored, QueueTarget, QueueToken,
    ReadStore, SettingRung, StepFence, StoredSetting, UpdateOutcome, WriteStore, already_exists,
    batch_is_closed, branch_refusal, chat_step_status, check_attachment, citation_key,
    close_out_landed_refusal, close_out_names_no_link, close_out_needs_a_link,
    close_out_needs_a_summary, command_finish_status, command_not_claimable, command_not_queued,
    document_already_pinned, document_needs_a_step, document_outside_reach, document_ref_label,
    expected_on_row, failure_disagrees_with_status, finish_run_needs_a_terminal_status,
    graph_not_usable, invalid_area_code, invalid_prefix, item_has_a_live_run, item_kind_is_held,
    item_not_in_project, lease_ttl_micros, legal_move, link_key, link_not_proposed_by_run,
    link_outside_reach, memory_entry_closed, memory_subject_taken, new_persona_refusal,
    new_skill_refusal, not_a_fanout_candidate, not_a_terminal_status, note_needs_a_step,
    parent_cycle, parent_too_deep, persona_is_bound, persona_patch_refusal, phase_name_refusal,
    project_settings_not_an_object, prompt_template_key, prompt_template_refusal,
    queue_target_refusal, queue_token_refusal, reaped_note, reconfirm_saw_another_version,
    references_no_row, requirement_batch_empty, requirement_withdrawn, resolution_not_closable,
    row_names_another_phase, row_names_another_step, run_is_terminal, second_canonical,
    second_parent, self_link, skill_body_refusal, skill_patch_refusal, skill_version_key,
    startable, step_document_refusal, step_is_not_promotable, step_note_refusal,
    step_slot_is_taken, step_writes_own_item, summary_names_another_item, winner_is_not_settled,
    withdrawn_requirement_cited,
};
use crate::store::traits::{
    DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN, TARGET_USER_DEFAULT, target_in_use, target_user_graph,
    target_user_item, target_user_project,
};
use crate::store::traits::{
    MEMORY_ENTRY_HAS_NO_PIN, MEMORY_ENTRY_NOT_ACTIVE, MEMORY_ENTRY_NOT_SUSPECT,
    MEMORY_ENTRY_TRUSTED, MEMORY_EVIDENCE_OUTSIDE_THE_RUN, MEMORY_FACTS_PERSON_ONLY,
    MEMORY_NEEDS_A_CAPTURE_STEP, MEMORY_NEEDS_A_REVALIDATE_STEP, MEMORY_NOT_AUTO_RETIRABLE,
    MEMORY_NOT_MODEL_RETIRABLE, MEMORY_PIN_OUTSIDE_THE_PROJECT, MEMORY_PIN_REFUSED,
    MEMORY_SUPERSEDE_MOVED, memory_auto_retirable, memory_fact_keys, memory_model_retirable,
    memory_pin_commit, memory_pin_is_well_formed, memory_stamp_unknown, run_memory_carried_stamps,
    run_memory_held_by_a_person, run_memory_stamps,
};
use crate::store::traits::{
    box_bound_to_other_target, box_hostname_is_blank, box_not_a_child_of, box_not_a_remote,
    box_target_is_remote, box_target_refused, child_box_needs_a_machine, has_nul,
    target_bound_elsewhere, target_built_in, target_has_remote_box, target_has_runs,
    target_name_taken, target_retired, target_takes_no_container, target_takes_no_machine,
    target_takes_no_remote_container,
};
use crate::store::traits::{
    child_run_exists, child_run_half_linked, child_run_not_subgraph, child_run_step_elsewhere,
};
use crate::store::traits::{coordinator_owner_is_a_scope_row, coordinator_owner_not_the_scope_row};
use crate::store::traits::{
    graph_name_is_taken, override_outside_project, phase_name_is_taken, phase_position_is_taken,
    subgraph_graph_is_override, subgraph_graph_out_of_scope, workspace_graph_is_held,
    workspace_graph_is_held_by_graph,
};
use crate::store::traits::{
    plan_admission_refusal, plan_not_proposed, plan_not_this_planners, plan_revision_taken,
    planner_already_admitted, planner_not_in_run, planner_not_running, run_plan_refusal,
    run_step_refusal,
};
use crate::store::traits::{
    project_slug_refusal, scope_row_is_deleted_with_its_workspace, scope_row_joins_no_workspace,
    scope_row_slug_is_fixed, workspace_gone, workspace_has_live_run, workspace_has_stopped_run,
};
use crate::store::traits::{run_workspace_for, scope_row_run_workspace, workspace_prefix_taken};
use crate::store::worker_log::WorkerLogStore;
use crate::store::{
    bundle_part_never_attaches, bundle_part_never_deletes, bundle_part_never_edits,
};
use crate::store::{requirement_child_area, requirement_refines_outside_reach};
use uuid::Uuid;

/// Where one [`MemStore`] handle reads "now" (MOD-40 plan D11, blueprint B21, B23).
///
/// `None` is the wall clock **untruncated**, exactly the stamps every `MemStore` wrote before
/// MOD-40: two back-to-back compare-and-sets share one microsecond about half the time (blueprint
/// P-11), and a truncated default would let a spent `updated_at` token read as current.
#[derive(Clone, Default)]
struct MemClock(Option<Arc<dyn Clock>>);

impl std::fmt::Debug for MemClock {
    /// Hand written: [`Clock`] carries no `Debug` supertrait.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "MemClock(injected)"
        } else {
            "MemClock(wall)"
        })
    }
}

impl MemClock {
    fn now(&self) -> DateTime<Utc> {
        self.0.as_ref().map_or_else(Utc::now, |clock| clock.now())
    }
}

/// MOD-128 M1: `impl BundleStore for MemStore`, a child module so it reaches `State`.
mod bundle;
mod catalogue;
/// MOD-47 M3: `impl CollectBundleAccess for MemStore`, a child module so it reaches `State`.
mod collect_bundle;
/// MOD-117 M2: `impl ComponentStore for MemStore`, a child module so it reaches `State`.
mod component;
/// MOD-117 M1: `impl ComponentKindStore for MemStore`, a child module so it reaches `State`.
mod component_kind;
/// MOD-112 M5: `impl DraftStore for MemStore`, a child module so it reaches `State`'s private
/// helpers.
mod draft;
mod handle;
mod hierarchy;
mod index_activity;
mod items;
mod landing;
mod live_ticket;
#[path = "mem/server.rs"]
mod mem_server;
mod memory;
mod memory_neighbours;
mod reach;
mod relay;
mod requirements;
mod runs;
mod targets;
mod worker_host;
mod write_store;

#[derive(Debug, Clone)]
struct MemServerId(Arc<str>);

impl Default for MemServerId {
    fn default() -> Self {
        Self(Arc::from(super::random_server_id()))
    }
}

/// The store the TUI runs against in MOD-1: every row in process memory, cloned out under a lock
/// that is never held across an `.await` (plan D6).
#[derive(Debug, Clone, Default)]
pub struct MemStore {
    state: Arc<RwLock<State>>,
    /// The writes [`MemStore::set_fault`] switched on, shared through clones as `state` is.
    #[cfg(feature = "test-support")]
    faults: Arc<RwLock<HashSet<MemFault>>>,
    /// This handle's clock (MOD-40 plan D11). **Not** shared through clones the way `state` is:
    /// a clone copies it, and [`MemStore::with_clock`] replaces it on one handle, so two handles
    /// on one set of rows can read two clocks, as two processes on one database do (blueprint
    /// B23).
    clock: MemClock,
    /// Random per-instance server identifier shared across clones of this store.
    server_id: MemServerId,
    /// MOD-47 M4: where [`RecorderStore::live_sink`] offers live deltas, shared through clones;
    /// `None` (the default) is no relay. Only [`MemStore::set_live_sink`] sets it.
    live_sink: Arc<RwLock<Option<Arc<dyn crate::model::LiveSink>>>>,
}

/// MOD-4 plan D152: a call [`MemStore::set_fault`] can make fail, so a test can tell "the store
/// cannot answer" apart from "the row is gone".
///
/// A test seam only: nothing in production switches one on. A faulted call answers
/// [`StoreError::Unreachable`] before it touches any state, until it is switched off.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemFault {
    /// [`WriteStore::refresh_lease`].
    RefreshLease,
    /// [`WriteStore::release_lease`].
    ReleaseLease,
    /// [`WriteStore::record_opening`] (MOD-37 review N-4).
    RecordOpening,
    /// [`WriteStore::lease_holds`] (MOD-78 D5): a read, so `command_run` can tell a store blip
    /// from a lost lease.
    LeaseHolds,
    /// [`WriteStore::transition_step`] of the one step named (MOD-138 M3 R1): a write that fails
    /// for one row while its siblings' moves go through.
    TransitionStep(StepId),
    /// [`ReadStore::step_trees`] (MOD-138 M3 R1): a read the run-terminal cleanup makes and the
    /// cut writes do not.
    StepTrees,
    /// [`WriteStore::admit_plan`] (MOD-139 M2 D14): the admission a crash cut off before its
    /// commit.
    AdmitPlan,
    /// [`WriteStore::repos`] (MOD-125 M3 F1): a read a stopped step's resume makes beside its
    /// trees, which must fail before any guard is retaken.
    Repos,
    /// [`ReadStore::run`] (MOD-43 M1 R1b): a start that answers from what it enqueued makes no
    /// such read, so a failing one cannot turn a run queued for another box into a refusal.
    Run,
}

/// A `step_permission` row with its `owner`, which [`StepPermission`] deliberately omits
/// (MOD-42 blueprint B-8).
#[derive(Debug, Clone)]
struct PermissionRow {
    /// The row as readers see it.
    row: StepPermission,
    /// `step_permission.owner`: the executor's lease owner at park time (I-2).
    owner: Uuid,
}

/// `run_command`'s MOD-70 columns of a `follow_up` row (blueprint B-2), beside the row as
/// [`PermissionRow::owner`] sits beside its row: [`RunCommand`] is unchanged (plan D5).
#[derive(Clone)]
struct FollowUpPayload {
    /// `run_command.run_step_id`.
    run_step_id: StepId,
    /// `run_command.text`: as typed while the row is `pending`, `None` once it resolves (I-5).
    text: Option<String>,
}

impl core::fmt::Debug for FollowUpPayload {
    /// The step and the text's length, never the text (I-5).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FollowUpPayload")
            .field("run_step_id", &self.run_step_id)
            .field("len", &self.text.as_ref().map(String::len))
            .finish()
    }
}

/// `command_run.claimed_by` and `heartbeat_at` (MOD-11 `0015`, B-16): the queue's liveness,
/// which [`CommandRun`] deliberately omits, as `run.lease_owner` is not a [`Run`] field. A
/// `queued` row has one too (R-3): its waiter's beat, with no claimant yet.
#[derive(Debug, Clone, Copy)]
struct CommandClaim {
    /// `command_run.claimed_by`: the claimant's per-call id; `None` while the row is `queued`.
    claimant: Option<Uuid>,
    /// `command_run.heartbeat_at`: the enqueue's instant, then each claim's of the `queued` row,
    /// then the admission's, then the claimant's last beat.
    heartbeat_at: DateTime<Utc>,
}

/// An `integration` row (MOD-133 D5) with its lease columns, which [`Integration`] deliberately
/// omits, as [`State::lease_owners`] sits beside a [`Run`].
#[derive(Debug, Clone)]
struct IntegrationRow {
    /// The row as readers see it.
    row: Integration,
    /// `integration.lease_box_id`.
    lease_box_id: Option<BoxId>,
    /// `integration.lease_owner`.
    lease_owner: Option<Uuid>,
    /// `integration.lease_expires_at`, the store's clock plus the taker's TTL.
    lease_expires_at: Option<DateTime<Utc>>,
}

/// Every §5 table the TUI reads, keyed the way the queries of §7 look rows up.
#[derive(Debug, Default)]
struct State {
    /// `app_user`. Read by [`MemStore::this_user`], which is who a chat run is started by.
    users: HashMap<UserId, AppUser>,
    /// `box`.
    boxes: HashMap<BoxId, BoxRow>,
    /// `target` (MOD-130 M1), created targets only: the built-in `local` row is answered by the
    /// readers (blueprint B8).
    targets: BTreeMap<TargetId, Target>,
    /// The box this process runs on (`box.toml`), for the top bar.
    this_box: Option<BoxId>,
    /// `box.executor_seen_at` (MOD-43 M3 P3): the last beat by the process that is the box's
    /// executor, set by `MemStore::touch_box`. A Memory-backed store worker (`--demo`) beats
    /// its own box as `tui` at loop start and every heartbeat period (P-FC 6), so the demo box
    /// reads seen; any other box reads "never seen" until something touches it. Read by
    /// [`WriteStore::liveness`].
    executor_seen: BTreeMap<BoxId, DateTime<Utc>>,
    /// `workspace`.
    workspaces: HashMap<WorkspaceId, Workspace>,
    /// `workspace_project`.
    workspace_projects: Vec<WorkspaceProject>,
    /// `workspace_box_path` (`R-BOX-4`). No fixture loads it: MOD-15 is its first writer.
    workspace_box_paths: Vec<WorkspaceBoxPath>,
    /// `project`.
    projects: HashMap<ProjectId, Project>,
    /// `repo`. No fixture loads it: MOD-15 is its first writer, and MOD-7 its second.
    repos: HashMap<RepoId, Repo>,
    /// `repo_box_path` (`R-BOX-4`). Empty for the reason [`State::repos`] is.
    repo_box_paths: Vec<RepoBoxPath>,
    /// `item_kind`.
    kinds: HashMap<ItemKindId, ItemKind>,
    /// `step_graph`, read by [`WriteStore::step_graphs`] since MOD-15 (plan D1).
    graphs: HashMap<StepGraphId, StepGraph>,
    /// `step_graph_phase`, read by [`WriteStore::phases`] since MOD-15 (plan D1).
    phases: Vec<StepGraphPhase>,
    /// `phase_agent`, keyed as its primary key is, so the map's order is `position` order within
    /// each phase. Written by [`WriteStore::create_phase_agents`] only (MOD-37 R-6); no fixture
    /// loads it.
    phase_agents: BTreeMap<(PhaseId, i32), PhaseAgent>,
    /// `step_graph_edge` (MOD-137 D6). Written by `replace_graph` and the seeders.
    edges: BTreeMap<EdgeId, StepGraphEdge>,
    /// `phase_part` (MOD-137 D8), keyed as its primary key is. Written by `replace_graph` only.
    phase_parts: BTreeMap<(PhaseId, i32), PhasePart>,
    /// `prompt_template`, read by the inherent [`MemStore::prompt_templates`] (MOD-2 plan D102) and
    /// appended to only by [`WriteStore::append_prompt_template`] and the project seed (MOD-9 D1).
    templates: Vec<PromptTemplate>,
    /// `skill`, read by the inherent [`MemStore::bound_skills`] (MOD-2 plan D105) and
    /// [`WriteStore::skills`], written by [`WriteStore::create_skill`] and
    /// [`WriteStore::update_skill`] (MOD-9 milestone 3).
    skills: HashMap<SkillId, Skill>,
    /// `persona` (MOD-26 D1), read by [`WriteStore::personas`] and `resolve_graph`, written by
    /// [`WriteStore::create_persona`] and [`WriteStore::update_persona`]; global, so
    /// `delete_project` leaves it.
    personas: HashMap<PersonaId, Persona>,
    /// `skill_version`, resolved through [`Binding::version_in_force`], read by
    /// [`WriteStore::skill_versions`] and appended to by [`WriteStore::create_skill`] and
    /// [`WriteStore::add_skill_version`].
    skill_versions: Vec<SkillVersion>,
    /// `toolbox_binding`, resolved through `model::skill::resolve`, read by
    /// [`WriteStore::skill_bindings`] and written by [`WriteStore::set_skill_binding`].
    skill_bindings: Vec<Binding>,
    /// `mcp_server` (MOD-127 M2 D2): a global registry like `skills`, no versions, no fixture. Its
    /// attachments are rows of `skill_bindings` whose `target` is [`BindingRef::McpServer`]
    /// (`kind = 'mcp_server'` in Postgres).
    mcp_servers: HashMap<McpServerId, McpServer>,
    /// `command` (MOD-127 M3 D3): `mcp_servers`' shape. Its attachments are rows of
    /// `skill_bindings` whose `target` is [`BindingRef::Command`] (`kind = 'command'` in
    /// Postgres).
    commands: HashMap<CommandId, Command>,
    /// `env_preset` (MOD-127 M3 D4): `commands`' shape. Its attachments are rows of
    /// `skill_bindings` whose `target` is [`BindingRef::EnvPreset`] (`kind = 'env_preset'` in
    /// Postgres).
    env_presets: HashMap<EnvPresetId, EnvPreset>,
    /// `box_tool`, projected by the inherent [`MemStore::box_profile`].
    box_tools: Vec<BoxTool>,
    /// `box.probe_spec_digest`, which `BoxRow` does not carry (D14). Written by
    /// [`WriteStore::record_box_probe`]; no fixture loads it.
    box_probe_digests: HashMap<BoxId, String>,
    /// `app_setting`, the last rung of the prompt's settings chain (`docs/ANA-5.md` §4.4), each
    /// value paired with the `updated_at` the `App` rung's compare-and-set compares against.
    ///
    /// The column is the CAS token because `app_setting` has no `version` column and this milestone
    /// adds no migration (PRD D8); the map carries it so `MemStore` can answer
    /// [`WriteStore::setting`] with a token at all. Empty unless something wrote it: no fixture
    /// loads it.
    app_settings: BTreeMap<String, (Value, DateTime<Utc>)>,
    /// The last token [`MemStore::set_qdrant_url`] handed out (MOD-158 R1), kept across a clear so
    /// an insert after one still moves past every spent token under a clock that does not move.
    qdrant_url_last_token: Option<DateTime<Utc>>,
    /// `agent`, read by the inherent [`MemStore::agents`] (MOD-2 plan D3).
    agents: HashMap<AgentId, Agent>,
    /// `agent_box`, keyed as its composite primary key is. Empty until something probes a box:
    /// no fixture loads it (MOD-2 plan D3).
    agent_boxes: HashMap<(AgentId, BoxId), AgentBox>,
    /// `agent_box.user_off` (MOD-23 D242): the `(agent, box)` pairs the human switched off. A
    /// side set rather than an `AgentBox` field, because the column is not part of the row type.
    /// Written by [`WriteStore::set_agent_box_enabled`] only.
    agent_boxes_off: HashSet<(AgentId, BoxId)>,
    /// `item_key_counter` (§4.1): the highest number minted per `(project, prefix)`.
    item_key_counter: HashMap<(ProjectId, String), i32>,
    /// `item`.
    items: HashMap<ItemId, Item>,
    /// `item_revision`, keyed as its composite primary key is.
    revisions: HashMap<(ItemId, i32), ItemRevision>,
    /// `item_link`; tombstones are kept, a live edge has `deleted_at == None` (§5.5).
    links: Vec<ItemLink>,
    /// `item_note`.
    notes: Vec<Note>,
    /// `document`, bodies included.
    documents: Vec<Document>,
    /// MOD-147 D2: the `document` rows with `item_id IS NULL`, a project's (or a scope row's)
    /// own, kept apart from `documents` so no item-document reader can meet one.
    owner_documents: Vec<OwnerDocument>,
    /// MOD-150 M3: `item_artifact_link`; tombstones are kept, as in `links`.
    artifact_links: Vec<ItemArtifactLink>,
    /// `run`.
    runs: HashMap<RunId, Run>,
    /// `run_step`.
    steps: HashMap<StepId, RunStep>,
    /// `run_step_tree` (ANA-2 §4.6) keyed by the table's primary key, so
    /// [`ReadStore::step_trees`] comes out in `repo_id` order for free. No fixture loads it:
    /// MOD-4 is the table's first writer anywhere.
    step_trees: BTreeMap<(StepId, RepoId), RunStepTree>,
    /// `run_step_commit`, keyed the same way. `MemStore` held no such rows before MOD-4, which is
    /// why [`DeleteReach::run_step_commits`] used to be a hard-coded `0`.
    step_commits: BTreeMap<(StepId, RepoId), RunStepCommit>,
    /// `integration` (MOD-133 D4, D5), keyed as its primary key is, so a run's records come out in
    /// `repo_id` order. Written by [`State::finish_run`] only; no fixture loads one.
    integrations: BTreeMap<(RunId, RepoId), IntegrationRow>,
    /// `run_collect` (MOD-132 M2 P5), keyed as its primary key is, so a run's rows come out in
    /// `repo_id` order. Goes with its run (`ON DELETE CASCADE`).
    run_collects: BTreeMap<(RunId, RepoId), RunCollect>,
    /// `run_collect_bundle` and its chunks (MOD-47 M3 D3), keyed by `(run, repo)`. Goes with its
    /// run (`ON DELETE CASCADE`).
    collect_bundles: BTreeMap<(RunId, RepoId), collect_bundle::StoredCollectBundle>,
    /// `command_run` (`0001_init.sql:537`), keyed by its own id so a duplicate write is a lookup
    /// rather than a scan, and read back sorted by `(queued_at, id)`.
    ///
    /// A `BTreeMap` on the id alone and not on `(run_step_id, queued_at, id)`: the table's key is
    /// the id, `queued_at` is mutable in principle, and a step's rows are few enough that the
    /// filter-and-sort [`State::command_runs`] does is cheaper than a compound key that would have
    /// to be maintained. No fixture loads it — MOD-4 milestone 3 is its first writer anywhere.
    command_runs: BTreeMap<CommandRunId, CommandRun>,
    /// `command_log` (MOD-152 D1), keyed by its row's id; it goes with the row, as
    /// `ON DELETE CASCADE` takes it on Postgres.
    command_logs: BTreeMap<CommandRunId, CommandLog>,
    /// The liveness of every `running` `command_run` row a claim admitted (MOD-11 D14, B-16), by
    /// row id; a row leaves the map when it finishes, is cancelled or is reaped.
    command_claims: HashMap<CommandRunId, CommandClaim>,
    /// `run.lease_owner`, which is deliberately not a [`Run`] field: the mirror does not carry it
    /// and a reader has no use for another process's liveness token (blueprint F-S). Kept beside
    /// the run so [`WriteStore::refresh_lease`] can compare against it.
    lease_owners: HashMap<RunId, Uuid>,
    /// `run.checklist_of` (MOD-136 M3 S1): a graph run to the coordinator turn that is its close-out
    /// checklist. Beside `runs` as `lease_owners` is, because it is no [`Run`] field: nothing
    /// reads it off a run. It goes with either run, as `ON DELETE CASCADE` takes the turn.
    checklist_turns: BTreeMap<RunId, RunId>,
    /// `run.relayed_from` (MOD-136 M4 S1): a relayed coordinator turn to the workspace turn that
    /// relayed it. Beside `runs` as `checklist_turns` is, because it is no [`Run`] field. An entry
    /// goes when its turn or its origin goes; the turn stays when only the origin does, as
    /// `ON DELETE SET NULL` leaves it.
    relayed_turns: BTreeMap<RunId, RunId>,
    /// `run_step.opening` (MOD-37 M5), beside `steps` as `lease_owners` sits beside `runs`: the
    /// column is a [`RunStepSummary`] field and not a [`RunStep`] one.
    openings: HashMap<StepId, StepOpening>,
    /// `step_permission` (MOD-42 plan D1), by id; `owner` beside the row (B-8), as
    /// [`State::lease_owners`] sits beside `runs`.
    permissions: BTreeMap<PermissionId, PermissionRow>,
    /// `run_command` (MOD-42 plan D1), by id.
    run_commands: BTreeMap<RunCommandId, RunCommand>,
    /// `queue_entry` (MOD-12 D1), by item: an item is queued on at most one box. The entry keeps
    /// its item's project, which never moves.
    queue_entries: BTreeMap<ItemId, QueueEntry>,
    /// `queue_batch` (MOD-12 D2), by id.
    queue_batches: BTreeMap<BatchId, QueueBatch>,
    /// `workspace_stop` (MOD-125 D4), by workspace.
    workspace_stops: BTreeMap<WorkspaceId, WorkspaceStop>,
    /// `run.batch_id` (MOD-12 D7), beside `runs` as `lease_owners` is: not a `Run` field.
    run_batches: HashMap<RunId, BatchId>,
    /// `run_command`'s MOD-70 columns for `follow_up` rows, by id (B-2): `run_step_id` and the
    /// text, `None` once the row resolves. The row itself is in `run_commands`.
    follow_up_payloads: BTreeMap<RunCommandId, FollowUpPayload>,
    /// `follow_up_window` (MOD-70 D1), by step.
    follow_up_windows: BTreeMap<StepId, FollowUpWindow>,
    /// `session_event`.
    events: Vec<SessionEvent>,
    /// `session_event.stored_at` (MOD-43 M3 P4), the newest per step: this handle's clock when
    /// [`State::append_events`] inserted at least one row of the step. A fixture's rows carry
    /// none, as rows written before migration 0048 read `NULL`.
    event_stored: BTreeMap<StepId, DateTime<Utc>>,
    /// `requirement_spec` (ANA-11 §4.4), keyed by its primary key, the project (MOD-38).
    requirement_specs: HashMap<ProjectId, RequirementSpec>,
    /// `requirement_area`.
    requirement_areas: HashMap<RequirementAreaId, RequirementArea>,
    /// `requirement_key_counter`: the highest number minted per area (MOD-38 plan D8).
    requirement_key_counter: HashMap<RequirementAreaId, i32>,
    /// `requirement_child_counter`: the highest `child_number` minted per parent (MOD-149 D5).
    requirement_child_counter: HashMap<RequirementId, i32>,
    /// `requirement`.
    requirements: HashMap<RequirementId, Requirement>,
    /// `requirement_revision`, append-only.
    requirement_revisions: Vec<RequirementRevision>,
    /// `item_requirement`; tombstones are kept, as [`State::links`] keeps them (plan D10).
    item_requirements: Vec<ItemRequirement>,
    /// `memory_entry` (MOD-163 plan D1), by id. No fixture loads one (plan D10).
    memory_entries: HashMap<MemoryEntryId, MemoryEntry>,
    /// `memory_entry_revision`, append-only, as [`State::requirement_revisions`] is.
    memory_revisions: Vec<MemoryRevision>,
    /// MOD-139 D1: `run_plan`, append-only in revisions. No fixture loads one (plan D8).
    run_plans: Vec<RunPlan>,
    /// MOD-122 M2 plan D1: `worker_log`, in id order, each row with its `user_id`. No fixture
    /// loads one (plan D12).
    worker_logs: Vec<WorkerLogRow>,
    /// The last `worker_log.id` handed out, the identity column's counter.
    worker_log_last_id: i64,
    /// MOD-122 M3 plan D2: `activity_event`, in id order, each row with its user. Written by
    /// [`State::record_activity`] inside [`MemStore::write`], never by a caller; no fixture loads
    /// one (plan D13).
    activity: Vec<ActivityRow>,
    /// The last `activity_event.id` handed out, the identity column's counter.
    activity_last_id: i64,
    /// MOD-159 M1 plan D2: `indexer_lease`, keyed by `collection` (an
    /// [`IndexedCollection::name`]). No fixture loads one.
    indexer_leases: HashMap<String, MemIndexerLease>,
    /// MOD-167 M2 plan S1: `memory_neighbour_check`, keyed by `(entry, version, collection)`, the
    /// collection by [`IndexedCollection::name`] as [`State::indexer_leases`] is (it derives no
    /// `Ord`). The value is the embedder the check was made with and its neighbours, highest
    /// cosine first. Goes with its entry (`ON DELETE CASCADE`); no fixture loads one.
    memory_neighbour_checks:
        BTreeMap<(MemoryEntryId, i32, String), (Value, Vec<MemoryNeighbourScore>)>,
    /// MOD-112 M5 plan D1: `item_draft`, in number order. Goes with its target project and with
    /// its run (`ON DELETE CASCADE`); a deleted kind or item leaves it none (`SET NULL`). No
    /// fixture loads one.
    drafts: Vec<crate::model::Draft>,
    /// The last `item_draft.number` handed out, the identity column's counter. MOD-118 M4 D2: the
    /// requirement drafts number from it too, as `requirement_draft.number` takes
    /// `nextval('item_draft_number_seq')`, so `draft:<n>` names one draft of either kind.
    draft_numbers: i64,
    /// MOD-118 M4 D3: `requirement_draft` with its parts, by id. Goes with its project, its run
    /// and its target (`ON DELETE CASCADE`); a part goes with its area, and a part's
    /// `minted_id` with its requirement (`SET NULL`). No fixture loads one.
    requirement_drafts: BTreeMap<crate::model::DraftId, crate::model::StoredRequirementDraft>,
    /// MOD-154 D1: `status_request`, by id. Goes with its item, its run, and its step (`ON DELETE
    /// CASCADE`). No fixture loads one.
    status_requests: BTreeMap<crate::model::StatusRequestId, crate::model::StatusRequest>,
    /// MOD-136 M2 S3: the item a coordinator's proposal is for (`item_draft.for_item_id`,
    /// `requirement_draft.for_item_id`), by draft id: both draft kinds share the id space. Goes
    /// with its draft and with its item (`ON DELETE CASCADE`); an item run's draft has none.
    draft_for: BTreeMap<crate::model::DraftId, ItemId>,
    /// MOD-136 M2 S3: `citation_proposal`, by id. Goes with its item, its run, its step, its
    /// cited requirement (the foreign key to the citation cascades) and its requirement draft
    /// (`ON DELETE CASCADE`). No fixture loads one.
    citation_proposals: BTreeMap<crate::model::CitationProposalId, crate::model::CitationProposal>,
    /// MOD-117 M1 plan D4: `component_kind`, by id. Global; `MemStore::from_demo` applies the
    /// bundled catalogue, as `PgStore::bootstrap` seeds it (plan D10).
    component_kinds: BTreeMap<crate::model::ComponentKindId, crate::model::ComponentKind>,
    /// MOD-117 M1 plan D4: the singleton `component_catalogue` row; `None` before any apply.
    component_catalogue: Option<crate::model::ComponentCatalogueState>,
    /// MOD-117 M2 plan D3: `component`, by id. Goes with its workspace and with its project's
    /// link (`ON DELETE CASCADE`); holds its kind (`ON DELETE RESTRICT`). No fixture loads one.
    components: BTreeMap<crate::model::ComponentId, crate::model::Component>,
    /// MOD-117 M2 plan D3: `component_use`, by `(component, project)`. Goes with its component
    /// and with its project's link (`ON DELETE CASCADE`).
    component_uses: BTreeMap<(crate::model::ComponentId, ProjectId), crate::model::ComponentUseRow>,
    /// MOD-128 M1 plan D13: `bundle_entry`, its revision by key. Global; written only by a seed.
    bundle_entries: BTreeMap<String, u32>,
    /// MOD-128 M1 plan D13: `bundle_part`, the `mcp_server` row each `(entry, part)` owns. Goes
    /// with its entry; holds its row (`ON DELETE RESTRICT`), which refuses delete, edit and
    /// attach (plan D7).
    bundle_parts: BTreeMap<(String, String), McpServerId>,
    /// MOD-128 M1 plan D13: `bundle_switch`, `enabled` by `(project, entry, part)`, the entry's
    /// own switch with `part: None`. Goes with its project, its entry and its part
    /// (`ON DELETE CASCADE`).
    bundle_switches: BTreeMap<(ProjectId, String, Option<String>), bool>,
    /// MOD-47 M1: single-use `enrolment_token` rows, keyed by id, paired with raw `token_hash`.
    enrolment_tokens:
        BTreeMap<crate::model::EnrolmentTokenId, (String, crate::model::EnrolmentTokenRecord)>,
    /// MOD-47 M1: `worker_credential` rows keyed by id (`key_hash`, `box_id`, `target_id`, timestamps).
    worker_credentials: BTreeMap<crate::model::WorkerCredentialId, mem_server::StoredCredential>,
    /// MOD-47 M4: `live_relay_ticket` rows keyed by the ticket hash.
    live_tickets: BTreeMap<String, live_ticket::StoredLiveTicket>,
}

/// One `activity_event` row: the event the panel reads, and the user it belongs to (plan D5:
/// `run.started_by`, or `item.created_by` for an item event).
#[derive(Debug, Clone)]
struct ActivityRow {
    /// `activity_event.user_id`.
    user_id: UserId,
    /// Every other column.
    event: ActivityEvent,
}

/// One `indexer_lease` row (MOD-159 M1 plan D2) without its key.
#[derive(Debug, Clone)]
struct MemIndexerLease {
    /// `indexer_lease.lease_owner`: the holder's per-process token; `None` = free.
    owner: Option<Uuid>,
    /// `indexer_lease.lease_box_id`: the holder's box, kept after a release for display.
    box_id: Option<BoxId>,
    /// `indexer_lease.lease_expires_at`.
    expires_at: Option<DateTime<Utc>>,
    /// `indexer_lease.pass_requested_at` (MOD-159 M3 plan D1): kept by a take and a release,
    /// cleared only by the holder's claim.
    pass_requested_at: Option<DateTime<Utc>>,
}

impl MemIndexerLease {
    /// Someone holds it at `now`: an owner is set and the expiry is after `now`.
    fn live(&self, now: DateTime<Utc>) -> bool {
        self.owner.is_some() && self.expires_at.is_some_and(|expiry| expiry > now)
    }
}

/// One `worker_log` row: the line the TUI reads, and the user it belongs to.
#[derive(Debug, Clone)]
struct WorkerLogRow {
    /// `worker_log.user_id`.
    user_id: UserId,
    /// Every other column.
    line: WorkerLogLine,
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

/// The rows a project delete takes, identified once by [`State::project_reach`] so the report and
/// the act cannot disagree about which they were (D4).
#[derive(Debug)]
struct ProjectReach {
    /// `item` ids of the project.
    items: HashSet<ItemId>,
    /// `run` ids of the project, plus any run of one of its items.
    runs: HashSet<RunId>,
    /// `run_step` ids below those runs.
    steps: HashSet<StepId>,
    /// `step_graph` ids of the project.
    graphs: HashSet<StepGraphId>,
    /// `step_graph_phase` ids below those graphs.
    phases: HashSet<PhaseId>,
    /// `repo` ids of the project.
    repos: HashSet<RepoId>,
    /// `requirement_area` ids of the project (MOD-38).
    requirement_areas: HashSet<RequirementAreaId>,
    /// `requirement` ids of the project.
    requirements: HashSet<RequirementId>,
    /// `memory_entry` ids of the project (MOD-163 plan D8).
    memory_entries: HashSet<MemoryEntryId>,
}

/// What one memory writer moves on a live entry and the revision it writes (MOD-163 blueprint
/// T2.2): an amend, a retire, or the old half of a supersede.
struct MemoryEdit {
    /// New `kind`, if any.
    kind: Option<MemoryKind>,
    /// New `subject`, already checked as a [`MemorySubject`].
    subject: Option<String>,
    /// New `body`, already checked as a [`MemoryBody`].
    body: Option<String>,
    /// New `state`, if any.
    to: Option<MemoryState>,
    /// `superseded_by` to set, if any.
    superseded_by: Option<MemoryEntryId>,
    /// Whether `confirmed_at` moves to now (plan D3: an amend does; retire and supersede do not).
    restamp: bool,
    /// Which entries `person_touched` turns on for (MOD-166 D3, review L5).
    touch: MemoryTouch,
    /// MOD-166 D4: the suspicion to set (`Some(None)` clears it), if any.
    suspect: Option<Option<MemorySuspicion>>,
    /// MOD-166 D4: `trusted` to set, if any.
    trusted: Option<bool>,
    /// MOD-166 M2 D4: the entry's `suspect_note` after the edit. Every revise but a model's
    /// decline leaves `None`, which clears it.
    suspect_note: Option<String>,
    /// MOD-166 D4: the pin's new commit and box, if any; the entry must be pinned.
    pin_commit: Option<(String, Option<BoxId>)>,
    /// MOD-166 M3 D3: the pin that replaces the entry's (`Some(None)` clears it), if any.
    set_pin: Option<Option<MemoryPin>>,
    /// MOD-166 D4: whether the requirement stamps are re-stamped from the rows (a re-confirm).
    restamp_requirements: bool,
    /// MOD-166 M3 D3: the stamps that replace the entry's, if any.
    set_stamps: Option<Vec<RequirementStamp>>,
    /// MOD-166 D4, D5: whether the usage baseline is set to the counters (an amend and a
    /// re-confirm: the text changed, or a person vouched for it).
    rebaseline: bool,
    /// MOD-166 D4: the refusal the verb adds after the compare-and-set.
    gate: MemoryGate,
    /// The revision's `author_id`: `None` only on the freshness sweep's revisions (MOD-166 Q1).
    author_id: Option<UserId>,
    /// The revision's `box_id`.
    box_id: Option<BoxId>,
    /// The revision's `reason`.
    reason: &'static str,
}

/// MOD-166 D3: which entries a writer marks `person_touched`.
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

/// MOD-166 D4: what a freshness verb requires of the live head, after the compare-and-set.
#[derive(Clone, Copy)]
enum MemoryGate {
    /// Any live entry (amend, retire, supersede, re-confirm, trust).
    Live,
    /// An `active` entry ([`WriteStore::flag_memory_suspect`] for a pin or a requirement).
    Active,
    /// An `active` entry no person trusted ([`WriteStore::flag_memory_suspect`] for usage,
    /// review L7).
    ActiveUntrusted,
    /// A `suspect` entry ([`WriteStore::revalidate_memory_entry`]'s decline).
    Suspect,
    /// A `suspect` entry [`memory_model_retirable`] ([`WriteStore::revalidate_memory_entry`]'s
    /// retire).
    SuspectModelRetirable,
    /// [`memory_auto_retirable`] at `at` after `period` ([`WriteStore::auto_retire_memory`]).
    AutoRetirable {
        period: TimeDelta,
        at: DateTime<Utc>,
    },
}

/// MOD-127 D5: whether `binding` applies in `scope`, the Rust form of `PgStore::bound_skills`'s
/// `WHERE`. A row applies when its keys match the scope exactly at its level; a `None` in the
/// scope (a workspace, item kind or phase it does not name) matches no row of that level, as
/// `b.phase_id = NULL` matches none.
fn binding_applies(binding: &Binding, scope: ResolveScope) -> bool {
    match binding.level() {
        BindingLevel::Global => true,
        BindingLevel::Workspace => {
            binding.workspace_id.is_some() && binding.workspace_id == scope.workspace
        }
        BindingLevel::Project => binding.project_id == Some(scope.project),
        BindingLevel::ItemKind => {
            binding.project_id == Some(scope.project)
                && binding.item_kind_id.is_some()
                && binding.item_kind_id == scope.item_kind
        }
        BindingLevel::Phase => {
            binding.project_id == Some(scope.project)
                && binding.phase_id.is_some()
                && binding.phase_id == scope.phase
        }
    }
}

/// A row count as the `u64` [`DeleteReach`] holds, saturating rather than casting: `usize` is
/// never wider than `u64` on a target this ships to, and the `try_from` says so without an `as`.
fn rows(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// The stored probe's verdict when the per-box switch goes back on (MOD-23 D242, blueprint D249):
/// Postgres's `probe IS NULL OR COALESCE(probe->>'status' = 'ready', false)`, written out. No
/// document is `true`; a document is ready only when its `status` is the string `ready`, so a
/// JSON `null` and a document without a `status` are both `false`, as the `COALESCE` makes them.
fn probe_says_ready(probe: Option<&Value>) -> bool {
    probe.is_none_or(|doc| doc.get("status").and_then(Value::as_str) == Some("ready"))
}

/// A revision author must name a real `app_user` row (§5.5 `REFERENCES app_user(id)`); the nil
/// UUID is what `UserId::default()` yields, so it is rejected here rather than written and later
/// refused by MOD-6's `PgStore`. An author that is non-nil but unknown is out of scope: the
/// default [`MemStore::new`] holds no users at all (plan D7).
fn require_author(id: UserId, column: &str) -> Result<()> {
    if id.as_uuid().is_nil() {
        return Err(StoreError::Constraint(format!(
            "{column} must reference an app_user; the nil UUID does not"
        )));
    }
    Ok(())
}

/// MOD-130 M1 D11 (blueprint B3), M2 P8: an item's or a run's target is inherit (`None`), the
/// built-in local target (never in `targets`, blueprint B8, and never retired), or a target that
/// is not retired; `column` names the refused column. A free function over `targets`, so `update`
/// can call it while it holds the item.
fn level_target_refusal(
    targets: &BTreeMap<TargetId, Target>,
    column: &str,
    target_id: Option<TargetId>,
) -> Result<()> {
    let Some(id) = target_id.filter(|id| *id != seed::LOCAL_TARGET_ID) else {
        return Ok(());
    };
    match targets.get(&id) {
        None => Err(StoreError::Constraint(references_no_row(
            column, id, "target",
        ))),
        Some(row) if row.retired_at.is_some() => {
            Err(StoreError::Constraint(target_retired(&row.name)))
        }
        Some(_) => Ok(()),
    }
}

impl ReadStore for MemStore {
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>> {
        Ok(self.read(|state| state.item_summaries(scope, filter)))
    }

    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        Ok(self.read(|state| state.items.get(&id).cloned()))
    }

    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        self.read(|state| state.link_graph(id, hops))
    }

    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        Ok(self.read(|state| state.document_heads(id)))
    }

    async fn notes(&self, id: ItemId) -> Result<Vec<Note>> {
        Ok(self.read(|state| state.item_notes(id)))
    }

    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        Ok(self.read(|state| state.run_summaries(id)))
    }

    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        Ok(self.read(|state| state.step_log(step)))
    }

    async fn step_tail(&self, step: StepId, from: i32) -> Result<Option<StepTail>> {
        Ok(self.read(|state| state.step_tail(step, from)))
    }

    async fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        Ok(self.read(|state| {
            state
                .documents
                .iter()
                .find(|document| document.id == id)
                .cloned()
        }))
    }

    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>> {
        Ok(self.read(|state| state.documents_of_kinds(item, kinds)))
    }

    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        Ok(self.read(|state| state.upstream(id, hops, scope)))
    }

    async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        Ok(self.read(|state| state.projects.get(&id).cloned()))
    }

    // MOD-4 milestone 1: the five run reads of ANA-2 §8 that a mirrored table makes trait methods
    // (plan D1). All five are total; only the writers refuse.

    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::Run)?;
        Ok(self.read(|state| state.runs.get(&id).cloned()))
    }

    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        Ok(self.read(|state| state.run_step_rows(run)))
    }

    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::StepTrees)?;
        Ok(self.read(|state| state.step_tree_rows(step)))
    }

    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        Ok(self.read(|state| state.step_commit_rows(step)))
    }

    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        Ok(self.read(|state| state.resolve_inputs(item, run, kinds)))
    }

    // ---- ANA-11 §5.1 (MOD-38): requirements. Total, as the run reads above are ----

    async fn requirement_spec(&self, project: ProjectId) -> Result<Option<RequirementSpec>> {
        Ok(self.read(|state| state.requirement_specs.get(&project).cloned()))
    }

    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>> {
        Ok(self.read(|state| state.requirement_area_rows(project)))
    }

    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        Ok(self.read(|state| state.requirement_rows(project, filter)))
    }

    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>> {
        Ok(self.read(|state| state.requirements.get(&id).cloned()))
    }

    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        Ok(Some(self.read(|state| state.requirement_revision_rows(id))))
    }

    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        Ok(self.read(|state| state.item_citations(item)))
    }

    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist> {
        self.read(|state| state.close_out_facts(item))
            .map(CloseOutChecklist::assemble)
    }

    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>> {
        Ok(self.read(|state| state.coverage_rows(requirement)))
    }

    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(RequirementId, CoverageRow)>> {
        Ok(self.read(|state| {
            state
                .requirement_rows(project, &RequirementFilter::default())
                .iter()
                .flat_map(|row| {
                    state
                        .coverage_rows(row.id)
                        .into_iter()
                        .map(move |coverage| (row.id, coverage))
                })
                .collect()
        }))
    }

    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>> {
        Ok(self.read(|state| state.refinement_rows(id)))
    }

    async fn tool_call_counts(&self, item: ItemId) -> Result<Vec<ToolCallCount>> {
        Ok(self.read(|state| state.tool_call_counts(item)))
    }

    async fn waiting_candidates(&self, scope: &Scope) -> Result<Vec<WaitingCandidate>> {
        Ok(self.read(|state| state.waiting_candidates(scope)))
    }

    // -- MOD-163 M1: project memory entries (plan D6)

    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        Ok(Some(self.read(|state| {
            state.memory_entry_rows(project, states.as_deref())
        })))
    }

    async fn memory_revisions(&self, id: MemoryEntryId) -> Result<Option<Vec<MemoryRevision>>> {
        Ok(Some(self.read(|state| state.memory_revision_rows(id))))
    }

    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        Ok(self.read(|state| state.scope_row_of(workspace)))
    }

    async fn owner_documents(&self, project: ProjectId) -> Result<Vec<OwnerDocument>> {
        Ok(self.read(|state| state.owner_document_rows(project)))
    }

    async fn run_plans(&self, run: RunId) -> Result<Vec<RunPlan>> {
        Ok(self.read(|state| state.run_plan_rows(run)))
    }

    async fn targets(&self) -> Result<Vec<Target>> {
        // MOD-130 M1 blueprint B8: the built-in row is answered here, at the epoch, rather than
        // stored in `State`, so no constructor can lose it.
        Ok(self.read(|state| {
            let mut rows: Vec<Target> = std::iter::once(seed::local_target(DateTime::UNIX_EPOCH))
                .chain(state.targets.values().cloned())
                .collect();
            rows.sort_by(|a, b| {
                a.name
                    .as_bytes()
                    .cmp(b.name.as_bytes())
                    .then_with(|| a.id.cmp(&b.id))
            });
            rows
        }))
    }

    async fn target(&self, id: TargetId) -> Result<Target> {
        if id == seed::LOCAL_TARGET_ID {
            return Ok(seed::local_target(DateTime::UNIX_EPOCH));
        }
        self.read(|state| {
            state
                .targets
                .get(&id)
                .cloned()
                .ok_or_else(|| StoreError::NotFound {
                    entity: "target",
                    id: id.to_string(),
                })
        })
    }
}

/// MOD-159 M1 plan D3: `indexer_lease` in memory, `PgStore`'s rules. Expiry is judged, and
/// stamped, by this handle's clock plus the TTL (MOD-40 plan D10), and a TTL out of range is
/// refused before the lock is taken. A pass request (MOD-159 M3 plan D2) is stamped by the same
/// clock.
impl IndexerLeaseStore for MemStore {
    async fn take_indexer_lease(
        &self,
        collection: &IndexedCollection,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<LeaseTake> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        Ok(self.write(|state| state.take_indexer_lease(collection, box_id, owner, now + ttl, now)))
    }

    async fn renew_indexer_lease(
        &self,
        collection: &IndexedCollection,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        Ok(self.write(
            |state| match state.indexer_leases.get_mut(&collection.name()) {
                Some(row) if row.owner == Some(owner) => {
                    row.expires_at = Some(now + ttl);
                    true
                }
                _ => false,
            },
        ))
    }

    async fn release_indexer_leases(&self, owner: Uuid) -> Result<u64> {
        let now = self.now();
        Ok(self.write(|state| {
            let mut freed = 0_u64;
            for row in state.indexer_leases.values_mut() {
                if row.owner == Some(owner) {
                    row.owner = None;
                    row.expires_at = Some(now);
                    freed += 1;
                }
            }
            freed
        }))
    }

    async fn release_indexer_lease(
        &self,
        collection: &IndexedCollection,
        owner: Uuid,
    ) -> Result<bool> {
        let now = self.now();
        Ok(self.write(
            |state| match state.indexer_leases.get_mut(&collection.name()) {
                Some(row) if row.owner == Some(owner) => {
                    row.owner = None;
                    row.expires_at = Some(now);
                    true
                }
                _ => false,
            },
        ))
    }

    async fn indexer_lease(&self, collection: &IndexedCollection) -> Result<Option<IndexerLease>> {
        let now = self.now();
        Ok(self.read(|state| state.indexer_lease_view(&collection.name(), now)))
    }

    async fn request_indexer_pass(
        &self,
        collection: &IndexedCollection,
    ) -> Result<Option<IndexerLease>> {
        let now = self.now();
        let name = collection.name();
        Ok(self.write(|state| {
            let row = state
                .indexer_leases
                .get_mut(&name)
                .filter(|row| row.live(now))?;
            row.pass_requested_at = Some(now);
            state.indexer_lease_view(&name, now)
        }))
    }

    async fn claim_indexer_pass(
        &self,
        collection: &IndexedCollection,
        owner: Uuid,
    ) -> Result<bool> {
        Ok(self.write(
            |state| match state.indexer_leases.get_mut(&collection.name()) {
                Some(row) if row.owner == Some(owner) => row.pass_requested_at.take().is_some(),
                _ => false,
            },
        ))
    }
}

/// MOD-159 M2 plan D3: the index change read in memory, `PgStore`'s rules. The clock is this
/// handle's, the one every write stamps `updated_at` with; a row counts when its stamp is strictly
/// after `since`, and an item document is listed under its item's current project.
impl IndexChangesStore for MemStore {
    async fn index_clock(&self) -> Result<DateTime<Utc>> {
        Ok(self.now())
    }

    async fn index_changes(
        &self,
        projects: &[ProjectId],
        since: DateTime<Utc>,
    ) -> Result<IndexChanges> {
        let asked: HashSet<ProjectId> = projects.iter().copied().collect();
        Ok(self.read(|state| state.index_changes(&asked, since)))
    }

    async fn index_notes(&self, project: ProjectId) -> Result<Vec<Note>> {
        Ok(self.read(|state| state.index_notes(project)))
    }

    async fn index_transcript_heads(
        &self,
        projects: &[ProjectId],
    ) -> Result<BTreeMap<StepId, i32>> {
        let asked: HashSet<ProjectId> = projects.iter().copied().collect();
        Ok(self.read(|state| state.index_transcript_heads(&asked)))
    }

    async fn index_transcripts(
        &self,
        projects: &[ProjectId],
        after: &BTreeMap<StepId, i32>,
    ) -> Result<Vec<StepTranscript>> {
        let asked: HashSet<ProjectId> = projects.iter().copied().collect();
        Ok(self.read(|state| state.index_transcripts(&asked, after)))
    }

    async fn index_events(&self, keys: &[(StepId, i32)]) -> Result<Vec<SessionEvent>> {
        Ok(self.read(|state| state.index_events(keys)))
    }
}

/// MOD-122 M2 plan D1: `worker_log` in memory, `PgStore`'s rules (blueprint F13). `received_at`
/// is this handle's clock; `logged_at` is kept at Postgres's precision.
impl WorkerLogStore for MemStore {
    async fn append_worker_logs(&self, box_id: BoxId, lines: &[NewWorkerLog]) -> Result<u64> {
        if lines.is_empty() {
            return Ok(0);
        }
        // Both before the write lock: `this_user` takes the read lock (blueprint F-K).
        let user = self.this_user();
        let now = self.now();
        self.write(|state| state.append_worker_logs(user, box_id, lines, now))
    }

    async fn worker_logs(&self, after: Option<i64>, limit: u32) -> Result<Vec<WorkerLogLine>> {
        let user = self.this_user();
        Ok(self.read(|state| state.worker_logs(user, after, limit)))
    }

    async fn prune_worker_logs(&self, older_than: DateTime<Utc>, per_box_cap: u32) -> Result<u64> {
        Ok(self.write(|state| state.prune_worker_logs(older_than, per_box_cap)))
    }

    async fn set_box_log_level(&self, box_id: BoxId, level: Option<LogShipLevel>) -> Result<bool> {
        let user = self.this_user();
        let now = self.now();
        self.write(|state| state.set_box_log_level(user, box_id, level, now))
    }
}

/// MOD-122 M3 plan D1: `activity_event` in memory, `PgStore`'s rules. The rows are written by
/// `State::record_activity` under `MemStore::write`'s lock; the reads take `this_user` before
/// the lock, as [`WorkerLogStore`]'s do.
impl ActivityStore for MemStore {
    async fn activity(&self, after: Option<i64>, limit: u32) -> Result<ActivityPage> {
        let user = self.this_user();
        Ok(self.read(|state| state.activity(user, after, limit)))
    }

    async fn prune_activity(&self, older_than: DateTime<Utc>, per_user_cap: u32) -> Result<u64> {
        Ok(self.write(|state| state.prune_activity(older_than, per_user_cap)))
    }
}

/// The before-image of one [`MemStore::write`] (MOD-122 M3 blueprint F5): the statuses the
/// activity writer diffs, and nothing else, so the copy is four maps of `Copy` values.
struct StatusSnapshot {
    /// `run.status` by id.
    runs: HashMap<RunId, RunStatus>,
    /// `run_step.status` by id.
    steps: HashMap<StepId, StepStatus>,
    /// `item.status` by id.
    items: HashMap<ItemId, Status>,
    /// Every `step_permission` id: a new `pending` id writes an event (plan D2).
    permissions: HashSet<PermissionId>,
}

#[cfg(all(test, feature = "test-support"))]
mod tests;
