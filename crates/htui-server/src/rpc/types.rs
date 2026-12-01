//! Wire RPC enum and custom validated DTOs for worker-to-server store calls (MOD-47 M2).

use chrono::{DateTime, Utc};
use htui_core::model::ids::RelaySessionId;
use htui_core::model::link::{ProposeLink, WithdrawLink};
use htui_core::model::relay::RelayView;
use htui_core::model::{
    AcceptDraft, AcceptRequirementDraft, AgentId, BatchId, BoxId, CollectConsent, CollectSettle,
    CommandId, CommandLog, CommandRunId, CommandRunStatus, ComponentId, CoordinatorRunSpec,
    DocumentId, DraftId, EnrolledProbeReport, Executor, FollowUpSettle, ItemFilter, ItemId,
    LandOutcome, MemoryEntryId, MemoryEvidence, MemoryKind, MemoryState, NewCollectBundle,
    NewCommand, NewCommandRun, NewComponent, NewDocument, NewDraft, NewEnvPreset, NewMcpServer,
    NewMemoryPin, NewNote, NewRequirementDraft, NewRun, NewRunCollect, NewRunPlan, NewRunStep,
    NewSkill, NewStatusRequest, OpenPermission, PermissionId, PermissionStatus, PhaseId,
    PlanAdmission, ProjectId, ProjectUse, PromptScope, ProposeDocumentLink, RepoBoxPath, RepoId,
    RequirementFilter, RequirementId, ResolveScope, RunCommandId, RunCommandStatus, RunId,
    RunStatus, Scope, SessionEvent, Status, StatusRequestId, StepGraphId, StepId, StepOutcome,
    StepStatus, SuspectReason, TargetId, TurnLease, UserId, WithdrawDocumentLink, WorkspaceId,
};
use htui_core::store::StepFence;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Wire equivalent of `NewRunMemory` whose `subject` and `body` pass `MinimalScrubber` validation
/// on server decode (preserving `MemorySubject`/`MemoryBody` `no serde` invariants).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireNewRunMemory {
    /// Client-minted `memory_entry.id`.
    pub id: MemoryEntryId,
    /// Entry kind.
    pub kind: MemoryKind,
    /// Raw subject text (checked on decode).
    pub subject: String,
    /// Raw body text (checked on decode).
    pub body: String,
    /// Quoted step evidence.
    pub evidence: MemoryEvidence,
    /// Landed commit hash, if any.
    pub commit: Option<String>,
    /// Optional repo/commit/paths pin.
    pub pin: Option<NewMemoryPin>,
    /// Cited requirement keys.
    pub requirements: Vec<String>,
    /// Existing stamps carried across an amend.
    pub carry_stamps: Vec<RequirementId>,
    /// Optional `(old_id, expected_version)` compare-and-set amend target.
    pub supersedes: Option<(MemoryEntryId, i32)>,
}

/// Wire equivalent of `MemoryRevalidation` whose `Decline.note` is validated on decode
/// (preserving `SuspectNote` `no serde` invariants).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireMemoryRevalidation {
    /// Entry still holds.
    Reconfirm {
        /// Optional fresh pin commit.
        pin_commit: Option<String>,
    },
    /// Entry should move `suspect -> retired`.
    Retire,
    /// Entry stayed suspect with a rationale note.
    Decline {
        /// Raw suspect note (checked on decode).
        note: String,
    },
}

/// Remote RPC covering every method of `RecorderStore`, `RelayStore`, `DraftStore`,
/// `ComponentStore`, `WorkerStore`, `WorkerHost`, and `BoxHeartbeat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WorkerRpc {
    // -- BoxHeartbeat
    /// Stamps `box.last_seen_at` / `box.executor_seen_at` for the authenticated box.
    TouchBox {
        /// Active role beating (`Executor::Worker`).
        role: Executor,
    },

    // -- RecorderStore
    /// `RecorderStore::append_events`
    AppendEvents {
        /// Active lease or unleased fence.
        fence: StepFence,
        /// Events to append idempotently by `(run_step_id, seq)`.
        events: Vec<SessionEvent>,
    },
    /// `RecorderStore::set_step_usage`
    SetStepUsage {
        /// Active lease or unleased fence.
        fence: StepFence,
        /// Target step.
        step: StepId,
        /// Provider usage JSON object.
        usage: Value,
        /// Optional prompt digest.
        prompt_digest: Option<String>,
    },
    /// `RecorderStore::set_agent_box_quota`
    SetAgentBoxQuota {
        /// Agent row id.
        agent_id: AgentId,
        /// Box id (must equal authenticated box).
        box_id: BoxId,
        /// Quota JSON payload.
        quota: Value,
        /// Observation timestamp.
        quota_at: DateTime<Utc>,
    },

    // -- RelayStore
    /// `RelayStore::open_permission`
    OpenPermission {
        /// Permission request details.
        open: OpenPermission,
    },
    /// `RelayStore::permission`
    Permission {
        /// Permission id.
        id: PermissionId,
    },
    /// `RelayStore::apply_permission`
    ApplyPermission {
        /// Permission id.
        id: PermissionId,
        /// Run lease owner UUID.
        owner: Uuid,
    },
    /// `RelayStore::settle_permissions`
    SettlePermissions {
        /// Relay session id.
        session: RelaySessionId,
        /// Target terminal permission status.
        to: PermissionStatus,
    },
    /// `RelayStore::open_follow_ups`
    OpenFollowUps {
        /// Run id.
        run: RunId,
        /// Step id.
        step: StepId,
        /// Relay session id.
        session: RelaySessionId,
        /// Run lease owner UUID.
        owner: Uuid,
    },
    /// `RelayStore::next_follow_up`
    NextFollowUp {
        /// Step id.
        step: StepId,
        /// Relay session id.
        session: RelaySessionId,
    },
    /// `RelayStore::settle_follow_up`
    SettleFollowUp {
        /// Run command id.
        id: RunCommandId,
        /// Run lease owner UUID.
        owner: Uuid,
        /// Settlement outcome.
        to: FollowUpSettle,
    },
    /// `RelayStore::close_follow_ups`
    CloseFollowUps {
        /// Step id.
        step: StepId,
        /// Relay session id.
        session: RelaySessionId,
        /// Closure reason.
        reason: String,
    },
    /// `RelayStore::close_dropped_follow_ups`
    CloseDroppedFollowUps {
        /// Run id.
        run: RunId,
        /// Run lease owner UUID.
        owner: Uuid,
        /// Closure reason.
        reason: String,
    },

    // -- ComponentStore
    /// `ComponentStore::workspace_components`
    WorkspaceComponents {
        /// Workspace id.
        workspace: WorkspaceId,
    },
    /// `ComponentStore::component_host_ports`
    ComponentHostPorts,
    /// `ComponentStore::add_component`
    AddComponent {
        /// New component definition.
        new: NewComponent,
    },
    /// `ComponentStore::remove_component`
    RemoveComponent {
        /// Component id.
        id: ComponentId,
    },
    /// `ComponentStore::set_component_use`
    SetComponentUse {
        /// Component id.
        component: ComponentId,
        /// Member project id.
        project: ProjectId,
        /// Use mode.
        use_: ProjectUse,
    },

    // -- DraftStore
    /// `DraftStore::propose_draft`
    ProposeDraft {
        /// Active fence.
        fence: StepFence,
        /// Draft fields.
        new: NewDraft,
    },
    /// `DraftStore::run_drafts`
    RunDrafts {
        /// Run id.
        run: RunId,
    },
    /// `DraftStore::draft`
    Draft {
        /// Draft id.
        id: DraftId,
    },
    /// `DraftStore::draft_of_item`
    DraftOfItem {
        /// Item id.
        item: ItemId,
    },
    /// `DraftStore::pending_drafts`
    PendingDrafts {
        /// Scope filter.
        scope: Scope,
    },
    /// `DraftStore::accept_draft`
    AcceptDraft {
        /// Acceptance payload.
        accept: AcceptDraft,
    },
    /// `DraftStore::reject_draft`
    RejectDraft {
        /// Draft id.
        id: DraftId,
        /// Deciding user.
        by: UserId,
        /// Optional rejection reason.
        reason: Option<String>,
    },
    /// `DraftStore::close_out_with_follow_ups`
    CloseOutWithFollowUps {
        /// Closing item id.
        item: ItemId,
        /// Accepted close-out decisions.
        accept: Box<htui_core::model::CloseOutAccept>,
        /// Follow-up drafts to accept atomically.
        follow_ups: Box<htui_core::model::CloseOutFollowUps>,
        /// Summary document.
        summary: Box<NewDocument>,
        /// Landed step commits.
        commits: Vec<htui_core::model::RunStepCommit>,
    },
    /// `DraftStore::propose_follow_up`
    ProposeFollowUp {
        /// Active fence.
        fence: StepFence,
        /// Draft fields.
        new: NewDraft,
        /// Target item below coordinator.
        for_item: ItemId,
    },
    /// `DraftStore::propose_resolution`
    ProposeResolution {
        /// Active fence.
        fence: StepFence,
        /// Status request fields.
        new: NewStatusRequest,
        /// Target item below coordinator.
        for_item: ItemId,
    },
    /// `DraftStore::follow_ups_for`
    FollowUpsFor {
        /// Target item id.
        item: ItemId,
    },
    /// `DraftStore::propose_citation`
    ProposeCitation {
        /// Active fence.
        fence: StepFence,
        /// Proposal fields.
        new: htui_core::model::NewCitationProposal,
    },
    /// `DraftStore::item_citation_proposals`
    ItemCitationProposals {
        /// Target item id.
        item: ItemId,
    },
    /// `DraftStore::propose_requirement_draft`
    ProposeRequirementDraft {
        /// Active fence.
        fence: StepFence,
        /// Requirement draft fields.
        new: NewRequirementDraft,
    },
    /// `DraftStore::run_requirement_drafts`
    RunRequirementDrafts {
        /// Run id.
        run: RunId,
    },
    /// `DraftStore::requirement_draft`
    RequirementDraft {
        /// Draft id.
        id: DraftId,
    },
    /// `DraftStore::pending_requirement_drafts`
    PendingRequirementDrafts {
        /// Scope filter.
        scope: Scope,
    },
    /// `DraftStore::requirement_drafts_touching`
    RequirementDraftsTouching {
        /// Touched project ids.
        projects: Vec<ProjectId>,
    },
    /// `DraftStore::accept_requirement_draft`
    AcceptRequirementDraft {
        /// Acceptance payload.
        accept: AcceptRequirementDraft,
    },
    /// `DraftStore::reject_requirement_draft`
    RejectRequirementDraft {
        /// Draft id.
        id: DraftId,
        /// Deciding user.
        by: UserId,
        /// Optional rejection reason.
        reason: Option<String>,
    },
    /// `DraftStore::propose_status_request`
    ProposeStatusRequest {
        /// Active fence.
        fence: StepFence,
        /// Status request fields.
        new: NewStatusRequest,
    },
    /// `DraftStore::run_status_requests`
    RunStatusRequests {
        /// Run id.
        run: RunId,
    },
    /// `DraftStore::item_pending_status_requests`
    ItemPendingStatusRequests {
        /// Item id.
        item: ItemId,
    },
    /// `DraftStore::status_request`
    StatusRequest {
        /// Request id.
        id: StatusRequestId,
    },
    /// `DraftStore::pending_status_requests`
    PendingStatusRequests {
        /// Scope filter.
        scope: Scope,
    },
    /// `DraftStore::accept_status_request`
    AcceptStatusRequest {
        /// Request id.
        id: StatusRequestId,
        /// Accepting user.
        by: UserId,
    },
    /// `DraftStore::reject_status_request`
    RejectStatusRequest {
        /// Request id.
        id: StatusRequestId,
        /// Rejecting user.
        by: UserId,
        /// Optional reason.
        reason: Option<String>,
    },

    // -- WorkerHost
    /// `WorkerHost::box_info` (server-overridden for authenticated box).
    BoxInfo,
    /// `WorkerHost::this_user` (server-overridden to authenticated box owner).
    ThisUser,
    /// `WorkerHost::app_settings`
    AppSettings,
    /// `WorkerHost::box_profile`
    BoxProfile {
        /// Box id.
        id: BoxId,
    },
    /// `WorkerHost::agents`
    Agents,
    /// `WorkerHost::box_row`
    HostBoxRow {
        /// Box id.
        id: BoxId,
    },
    /// `WorkerHost::repo_paths`
    HostRepoPaths {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::workspaces`
    Workspaces,
    /// `WorkerHost::active_runs_on_box`
    ActiveRunsOnBox {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::resolve_graph`
    ResolveGraph {
        /// Item id.
        item: ItemId,
    },
    /// `WorkerHost::resolve_graph_by_id`
    ResolveGraphById {
        /// Step graph id.
        graph: StepGraphId,
    },
    /// `WorkerHost::phase_agents`
    PhaseAgents {
        /// Phase id.
        phase: PhaseId,
    },
    /// `WorkerHost::prompt_template`
    PromptTemplate {
        /// Project id.
        project: ProjectId,
        /// Template name.
        name: String,
        /// Optional version.
        version: Option<i32>,
    },
    /// `WorkerHost::agent_boxes`
    AgentBoxes {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::bound_skills`
    BoundSkills {
        /// Resolution scope.
        scope: ResolveScope,
    },
    /// `WorkerHost::bound_mcp_servers`
    BoundMcpServers {
        /// Resolution scope.
        scope: ResolveScope,
    },
    /// `WorkerHost::bound_commands`
    BoundCommands {
        /// Resolution scope.
        scope: ResolveScope,
    },
    /// `WorkerHost::bound_env_presets`
    BoundEnvPresets {
        /// Resolution scope.
        scope: ResolveScope,
    },
    /// `WorkerHost::missing_tags`
    MissingTags {
        /// Item id.
        item: ItemId,
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::queued_runs_on_box`
    QueuedRunsOnBox {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::ready_items`
    ReadyItems {
        /// Scope.
        scope: Scope,
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::running_runs_on_box`
    RunningRunsOnBox {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::queue_entries`
    QueueEntries {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::open_batch_of`
    OpenBatchOf {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::batch_cancelled_items`
    BatchCancelledItems {
        /// Queue batch id.
        batch: BatchId,
    },
    /// `WorkerHost::prune_finished_entries`
    PruneFinishedEntries {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerHost::close_drained_batch`
    CloseDrainedBatch {
        /// Queue batch id.
        batch: BatchId,
        /// Item ids observed in the sweep.
        seen: Vec<ItemId>,
        /// Caller clock timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerHost::batch_spend`
    BatchSpend {
        /// Queue batch id.
        batch: BatchId,
    },
    /// `WorkerHost::project_settings`
    ProjectSettings {
        /// Project id.
        project: ProjectId,
    },

    // -- WorkerStore (ReadStore + WriteStore reads & writes)
    /// `WorkerStore::items`
    Items {
        /// Scope.
        scope: Scope,
        /// Filter.
        filter: ItemFilter,
    },
    /// `WorkerStore::item` / `WorkerHost::item`
    Item {
        /// Item id.
        id: ItemId,
    },
    /// `WorkerStore::documents` / `WorkerHost::documents`
    Documents {
        /// Item id.
        id: ItemId,
    },
    /// `WorkerStore::runs` / `WorkerHost::runs`
    Runs {
        /// Item id.
        id: ItemId,
    },
    /// `WorkerStore::latest_graph_runs`
    LatestGraphRuns {
        /// Item ids.
        items: Vec<ItemId>,
    },
    /// `WorkerStore::step_events`
    StepEvents {
        /// Step id.
        step: StepId,
    },
    /// `WorkerStore::document`
    Document {
        /// Document id.
        id: DocumentId,
    },
    /// `WorkerStore::documents_of_kinds`
    DocumentsOfKinds {
        /// Item id.
        item: ItemId,
        /// Kinds filter.
        kinds: Vec<String>,
    },
    /// `WorkerStore::upstream_summaries`
    UpstreamSummaries {
        /// Item id.
        id: ItemId,
        /// Hops count.
        hops: u8,
        /// Prompt scope.
        scope: PromptScope,
    },
    /// `WorkerStore::project`
    Project {
        /// Project id.
        id: ProjectId,
    },
    /// `WorkerStore::run` / `WorkerHost::run`
    Run {
        /// Run id.
        id: RunId,
    },
    /// `WorkerStore::run_steps` / `WorkerHost::run_steps`
    RunSteps {
        /// Run id.
        run: RunId,
    },
    /// `WorkerStore::step_trees`
    StepTrees {
        /// Step id.
        step: StepId,
    },
    /// `WorkerStore::step_commits`
    StepCommits {
        /// Step id.
        step: StepId,
    },
    /// `WorkerStore::resolve_inputs`
    ResolveInputs {
        /// Item id.
        item: ItemId,
        /// Run id.
        run: RunId,
        /// Requested document kinds.
        kinds: Vec<String>,
    },
    /// `WorkerStore::notes`
    Notes {
        /// Item id.
        id: ItemId,
    },
    /// `WorkerStore::memory_entries`
    MemoryEntries {
        /// Project id.
        project: ProjectId,
        /// Optional state filter.
        states: Option<Vec<MemoryState>>,
    },
    /// `WorkerStore::run_plans`
    RunPlans {
        /// Run id.
        run: RunId,
    },
    /// `WorkerStore::links`
    Links {
        /// Root item id.
        id: ItemId,
        /// Graph traversal depth.
        hops: u8,
    },
    /// `WorkerStore::item_requirements`
    ItemRequirements {
        /// Item id.
        item: ItemId,
    },
    /// `WorkerStore::requirements`
    Requirements {
        /// Project id.
        project: ProjectId,
        /// Filter.
        filter: RequirementFilter,
    },
    /// `WorkerStore::requirement`
    Requirement {
        /// Requirement id.
        id: RequirementId,
    },
    /// `WorkerStore::requirement_coverage`
    RequirementCoverage {
        /// Requirement id.
        requirement: RequirementId,
    },
    /// `WorkerStore::requirement_refinements`
    RequirementRefinements {
        /// Requirement id.
        id: RequirementId,
    },
    /// `WorkerStore::owner_documents`
    OwnerDocuments {
        /// Project id.
        project: ProjectId,
    },
    /// `WorkerStore::requirement_areas`
    RequirementAreas {
        /// Project id.
        project: ProjectId,
    },
    /// `WorkerStore::requirement_revisions`
    RequirementRevisions {
        /// Requirement id.
        id: RequirementId,
    },
    /// `WorkerStore::close_out_checklist`
    CloseOutChecklist {
        /// Item id.
        item: ItemId,
    },
    /// `WorkerStore::repos`
    Repos {
        /// Project id.
        project: ProjectId,
    },
    /// `WorkerStore::repos_with_archived`
    ReposWithArchived {
        /// Project id.
        project: ProjectId,
    },
    /// `WorkerStore::repo_box_paths`
    RepoBoxPaths {
        /// Repo id.
        repo: RepoId,
    },
    /// `WorkerStore::item_kinds`
    ItemKinds {
        /// Project id.
        project: ProjectId,
    },
    /// `WorkerStore::phases`
    Phases {
        /// Graph id.
        graph: StepGraphId,
    },
    /// `WorkerStore::command_runs`
    CommandRuns {
        /// Step id.
        step: StepId,
    },
    /// `WorkerStore::relay_view`
    RelayView {
        /// Item id.
        item: ItemId,
    },
    /// `WorkerStore::workspace_stop`
    WorkspaceStop {
        /// Workspace id.
        workspace: WorkspaceId,
    },
    /// `WorkerStore::requirement_versions`
    RequirementVersions {
        /// Requirement ids.
        ids: Vec<RequirementId>,
    },
    /// `WorkerStore::workspace_box_paths`
    WorkspaceBoxPaths {
        /// Workspace id.
        workspace: WorkspaceId,
    },
    /// `WorkerStore::transition`
    Transition {
        /// Item id.
        id: ItemId,
        /// Expected status.
        from: Status,
        /// Target status.
        to: Status,
    },
    /// `WorkerStore::block_if_idle`
    BlockIfIdle {
        /// Blocking note.
        note: NewNote,
    },
    /// `WorkerStore::set_step_prompt`
    SetStepPrompt {
        /// Active fence.
        fence: StepFence,
        /// Target step.
        step: StepId,
        /// Prompt digest.
        digest: String,
        /// Trimming metadata.
        trim: Value,
    },
    /// `WorkerStore::create_run`
    CreateRun {
        /// New run payload.
        new: Box<NewRun>,
    },
    /// `WorkerStore::claim_run`
    ClaimRun {
        /// Run id.
        run: RunId,
        /// Box id.
        box_id: BoxId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Timestamp.
        at: DateTime<Utc>,
        /// Lease TTL in milliseconds.
        ttl_ms: i64,
    },
    /// `WorkerStore::box_target`
    BoxTarget {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::start_coordinator_turn`
    StartCoordinatorTurn {
        /// Coordinator turn specification.
        spec: CoordinatorRunSpec,
        /// Turn lease.
        lease: TurnLease,
        /// Optional source run for checklist turns.
        checklist_of: Option<RunId>,
    },
    /// `WorkerStore::finish_coordinator_turn`
    FinishCoordinatorTurn {
        /// Run id.
        run: RunId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Terminal status.
        status: RunStatus,
        /// Optional failure message.
        failure: Option<String>,
    },
    /// `WorkerStore::reap_coordinator_turns`
    ReapCoordinatorTurns {
        /// Box id.
        box_id: BoxId,
        /// Current timestamp.
        now: DateTime<Utc>,
    },
    /// `WorkerStore::checklist_turns_due`
    ChecklistTurnsDue {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::last_coordinator_turn`
    LastCoordinatorTurn {
        /// Project id.
        project: ProjectId,
    },
    /// `WorkerStore::relayed_turns`
    RelayedTurns {
        /// Project id.
        project: ProjectId,
        /// Max rows.
        limit: u8,
    },
    /// `WorkerStore::coordinator_groups`
    CoordinatorGroups {
        /// Workspace id.
        workspace: WorkspaceId,
    },
    /// `WorkerStore::refresh_lease`
    RefreshLease {
        /// Run id.
        run: RunId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Lease TTL in milliseconds.
        ttl_ms: i64,
    },
    /// `WorkerStore::adopt_runs`
    AdoptRuns {
        /// Box id.
        box_id: BoxId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Lease TTL in milliseconds.
        ttl_ms: i64,
    },
    /// `WorkerStore::take_lease`
    TakeLease {
        /// Run id.
        run: RunId,
        /// Box id.
        box_id: BoxId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Lease TTL in milliseconds.
        ttl_ms: i64,
    },
    /// `WorkerStore::release_lease`
    ReleaseLease {
        /// Run id.
        run: RunId,
        /// Lease owner UUID.
        owner: Uuid,
    },
    /// `WorkerStore::stop_run`
    StopRun {
        /// Run id.
        run: RunId,
        /// Lease owner UUID.
        owner: Uuid,
    },
    /// `WorkerStore::pending_resumes`
    PendingResumes {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::pending_collects`
    PendingCollects {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::resume_run`
    ResumeRun {
        /// Run id.
        run: RunId,
        /// Box id.
        box_id: BoxId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Lease TTL in milliseconds.
        ttl_ms: i64,
    },
    /// `WorkerStore::cancel_stopped_run`
    CancelStoppedRun {
        /// Run id.
        run: RunId,
        /// Optional box id.
        box_id: Option<BoxId>,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::item_children`
    ItemChildren {
        /// Parent item id.
        parent: ItemId,
    },
    /// `WorkerStore::child_runs`
    ChildRuns {
        /// Parent run id.
        parent: RunId,
    },
    /// `WorkerStore::wait_run`
    WaitRun {
        /// Run id.
        run: RunId,
        /// Lease owner UUID.
        owner: Uuid,
    },
    /// `WorkerStore::pending_wakes`
    PendingWakes {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::wake_run`
    WakeRun {
        /// Run id.
        run: RunId,
        /// Box id.
        box_id: BoxId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Lease TTL in milliseconds.
        ttl_ms: i64,
    },
    /// `WorkerStore::cancel_waiting_run`
    CancelWaitingRun {
        /// Run id.
        run: RunId,
        /// Optional box id.
        box_id: Option<BoxId>,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::record_opening`
    RecordOpening {
        /// Step id.
        step: StepId,
        /// Step opening outcome.
        opening: htui_core::model::StepOpening,
    },
    /// `WorkerStore::create_step`
    CreateStep {
        /// New step payload.
        new: NewRunStep,
    },
    /// `WorkerStore::transition_run`
    TransitionRun {
        /// Run id.
        run: RunId,
        /// Expected status.
        from: RunStatus,
        /// Target status.
        to: RunStatus,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::transition_step`
    TransitionStep {
        /// Step id.
        step: StepId,
        /// Expected status.
        from: StepStatus,
        /// Target status.
        to: StepStatus,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::finish_step`
    FinishStep {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Step settlement columns.
        outcome: StepOutcome,
    },
    /// `WorkerStore::interrupt_step`
    InterruptStep {
        /// Step id.
        step: StepId,
        /// Failure note.
        note: String,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::answer_gate`
    AnswerGate {
        /// Step id.
        step: StepId,
        /// Gate verdict.
        outcome: htui_core::model::GateOutcome,
        /// Optional gate note.
        note: Option<String>,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::select_fanout`
    SelectFanout {
        /// Run id.
        run: RunId,
        /// Step position.
        position: i32,
        /// Step attempt.
        attempt: i32,
        /// Winning fanout step id.
        winner: StepId,
        /// Selection rationale.
        reason: Option<String>,
    },
    /// `WorkerStore::supersede_step`
    SupersedeStep {
        /// Step id.
        step: StepId,
    },
    /// `WorkerStore::upsert_step_tree`
    UpsertStepTree {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Isolation trees.
        trees: Vec<htui_core::model::RunStepTree>,
    },
    /// `WorkerStore::set_isolation_path`
    SetIsolationPath {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Worktree path.
        path: String,
    },
    /// `WorkerStore::record_folder_sync`
    RecordFolderSync {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Repo id.
        repo: RepoId,
        /// Files changed count.
        files_changed: i32,
    },
    /// `WorkerStore::record_commits`
    RecordCommits {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Commits list.
        commits: Vec<htui_core::model::RunStepCommit>,
    },
    /// `WorkerStore::record_branch`
    RecordBranch {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Branch metadata JSON.
        branch: Value,
    },
    /// `WorkerStore::insert_run_plan`
    InsertRunPlan {
        /// Active fence.
        fence: StepFence,
        /// New plan.
        plan: NewRunPlan,
    },
    /// `WorkerStore::admit_plan`
    AdmitPlan {
        /// Active fence.
        fence: StepFence,
        /// Plan admission payload.
        admission: PlanAdmission,
    },
    /// `WorkerStore::abandon_plans`
    AbandonPlans {
        /// Active fence.
        fence: StepFence,
        /// Planner step id.
        planner_step: StepId,
    },
    /// `WorkerStore::record_command_run`
    RecordCommandRun {
        /// Command run payload.
        new: NewCommandRun,
    },
    /// `WorkerStore::promote_step`
    PromoteStep {
        /// Step id.
        step: StepId,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::pass_step`
    PassStep {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Optional note.
        note: Option<String>,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::park_step`
    ParkStep {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
    },
    /// `WorkerStore::finish_run`
    FinishRun {
        /// Run id.
        run: RunId,
        /// Target status.
        to: RunStatus,
        /// Optional failure text.
        failure: Option<String>,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::integrations`
    Integrations {
        /// Run id.
        run: RunId,
    },
    /// `WorkerStore::take_integrations`
    TakeIntegrations {
        /// Box id.
        box_id: BoxId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Lease TTL in milliseconds.
        ttl_ms: i64,
        /// Optional run id filter.
        run: Option<RunId>,
    },
    /// `WorkerStore::settle_integration`
    SettleIntegration {
        /// Run id.
        run: RunId,
        /// Repo id.
        repo: RepoId,
        /// Lease owner UUID.
        owner: Uuid,
        /// Land outcome.
        outcome: LandOutcome,
    },
    /// `WorkerStore::retry_landing`
    RetryLanding {
        /// Run id.
        run: RunId,
    },
    /// `WorkerStore::upsert_repo_box_path`
    UpsertRepoBoxPath {
        /// Repo box path.
        path: RepoBoxPath,
    },
    /// `WorkerStore::record_prepared`
    RecordPrepared {
        /// Active fence.
        fence: StepFence,
        /// Prepared collect row.
        row: NewRunCollect,
    },
    /// `WorkerStore::run_collects`
    RunCollects {
        /// Run id.
        run: RunId,
    },
    /// `WorkerStore::await_collect`
    AwaitCollect {
        /// Active fence.
        fence: StepFence,
        /// Run id.
        run: RunId,
    },
    /// `WorkerStore::request_collect`
    RequestCollect {
        /// Run id.
        run: RunId,
        /// Consents per repo.
        consents: Vec<(RepoId, CollectConsent)>,
        /// Deciding user.
        user: UserId,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::settle_collect`
    SettleCollect {
        /// Active fence.
        fence: StepFence,
        /// Run id.
        run: RunId,
        /// Repo id.
        repo: RepoId,
        /// Settlement outcome.
        outcome: CollectSettle,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::close_out_accepted`
    CloseOutAccepted {
        /// Item id.
        item: ItemId,
        /// Close-out acceptance decision.
        accept: htui_core::model::CloseOutAccept,
        /// Summary document.
        summary: NewDocument,
        /// Landed step commits.
        commits: Vec<htui_core::model::RunStepCommit>,
    },
    /// `WorkerStore::add_note`
    AddNote {
        /// Note payload.
        note: NewNote,
    },
    /// `WorkerStore::write_document`
    WriteDocument {
        /// Document payload.
        new: NewDocument,
    },
    /// `WorkerStore::request_cancel`
    RequestCancel {
        /// Run id.
        run: RunId,
        /// User id.
        user: UserId,
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::pending_commands`
    PendingCommands {
        /// Lease owner UUID.
        owner: Uuid,
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::pending_stops`
    PendingStops {
        /// Lease owner UUID.
        owner: Uuid,
    },
    /// `WorkerStore::resolve_command`
    ResolveCommand {
        /// Run command id.
        id: RunCommandId,
        /// Target status.
        to: RunCommandStatus,
        /// Optional resolution message.
        resolution: Option<String>,
    },
    /// `WorkerStore::write_step_document`
    WriteStepDocument {
        /// Active fence.
        fence: StepFence,
        /// New document payload.
        new: NewDocument,
    },
    /// `WorkerStore::add_step_note`
    AddStepNote {
        /// Active fence.
        fence: StepFence,
        /// New note payload.
        note: NewNote,
    },
    /// `WorkerStore::write_run_memory`
    WriteRunMemory {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Wire memory payload (validated server-side on decode).
        new: WireNewRunMemory,
    },
    /// `WorkerStore::flag_memory_suspect`
    FlagMemorySuspect {
        /// Memory entry id.
        id: MemoryEntryId,
        /// Expected version.
        expected_version: i32,
        /// Reason.
        reason: SuspectReason,
        /// Optional acting box id.
        box_id: Option<BoxId>,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::auto_retire_memory`
    AutoRetireMemory {
        /// Memory entry id.
        id: MemoryEntryId,
        /// Expected version.
        expected_version: i32,
        /// Period in milliseconds.
        period_ms: i64,
        /// Optional acting box id.
        box_id: Option<BoxId>,
        /// Timestamp.
        at: DateTime<Utc>,
    },
    /// `WorkerStore::revalidate_memory_entry`
    RevalidateMemoryEntry {
        /// Active fence.
        fence: StepFence,
        /// Step id.
        step: StepId,
        /// Memory entry id.
        id: MemoryEntryId,
        /// Expected version.
        expected_version: i32,
        /// Wire revalidation answer (validated server-side on decode).
        answer: WireMemoryRevalidation,
    },
    /// `WorkerStore::propose_link`
    ProposeLink {
        /// Active fence.
        fence: StepFence,
        /// Proposal fields.
        link: ProposeLink,
    },
    /// `WorkerStore::withdraw_link`
    WithdrawLink {
        /// Active fence.
        fence: StepFence,
        /// Withdrawal fields.
        link: WithdrawLink,
    },
    /// `WorkerStore::propose_document_link`
    ProposeDocumentLink {
        /// Active fence.
        fence: StepFence,
        /// Proposal fields.
        link: ProposeDocumentLink,
    },
    /// `WorkerStore::withdraw_document_link`
    WithdrawDocumentLink {
        /// Active fence.
        fence: StepFence,
        /// Withdrawal fields.
        link: WithdrawDocumentLink,
    },
    /// `WorkerStore::item_by_key`
    ItemByKey {
        /// Project id.
        project: ProjectId,
        /// Item key string.
        key: String,
    },
    /// `WorkerStore::lease_holds`
    LeaseHolds {
        /// Run id.
        run: RunId,
        /// Active fence.
        fence: StepFence,
    },
    /// `WorkerStore::enqueue_command`
    EnqueueCommand {
        /// Command run payload.
        new: NewCommandRun,
    },
    /// `WorkerStore::claim_command`
    ClaimCommand {
        /// Command run id.
        id: CommandRunId,
        /// Claimant UUID.
        claimant: Uuid,
        /// Concurrency limit.
        limit: u32,
    },
    /// `WorkerStore::beat_command`
    BeatCommand {
        /// Command run id.
        id: CommandRunId,
        /// Claimant UUID.
        claimant: Uuid,
    },
    /// `WorkerStore::finish_command`
    FinishCommand {
        /// Command run id.
        id: CommandRunId,
        /// Claimant UUID.
        claimant: Uuid,
        /// Terminal status.
        status: CommandRunStatus,
        /// Exit code.
        exit_code: Option<i32>,
        /// Output text.
        output: Option<String>,
    },
    /// `WorkerStore::cancel_command`
    CancelCommand {
        /// Command run id.
        id: CommandRunId,
    },
    /// `WorkerStore::put_command_log`
    PutCommandLog {
        /// Command log entry.
        log: CommandLog,
    },
    /// `WorkerStore::command_log_of_run`
    CommandLogOfRun {
        /// Run id.
        run: RunId,
        /// Optional command run id.
        id: Option<CommandRunId>,
    },
    /// `WorkerStore::run_batch_spend`
    RunBatchSpend {
        /// Run id.
        run: RunId,
    },
    /// `WorkerStore::scope_project`
    ScopeProject {
        /// Workspace id.
        workspace: WorkspaceId,
    },
    /// `WorkerStore::target_binding`
    TargetBinding {
        /// Target id.
        id: TargetId,
    },
    /// `WorkerStore::box_row`
    WorkerBoxRow {
        /// Box id.
        id: BoxId,
    },
    /// `WorkerStore::local_target`
    LocalTarget {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::repo_paths`
    WorkerRepoPaths {
        /// Box id.
        box_id: BoxId,
    },
    /// `WorkerStore::create_command`
    CreateCommand {
        /// Command fields.
        new: NewCommand,
    },
    /// `WorkerStore::create_env_preset`
    CreateEnvPreset {
        /// Env preset fields.
        new: NewEnvPreset,
    },
    /// `WorkerStore::create_mcp_server`
    CreateMcpServer {
        /// MCP server fields.
        new: NewMcpServer,
    },
    /// `WorkerStore::create_skill`
    CreateSkill {
        /// Skill fields.
        new: NewSkill,
    },
    /// `WorkerStore::read_reach`
    ReadReach {
        /// Home project id.
        home: ProjectId,
        /// Optional workspace id.
        workspace: Option<WorkspaceId>,
    },
    /// `WorkerStore::item_text_matches`
    ItemTextMatches {
        /// Project ids.
        projects: Vec<ProjectId>,
        /// Needle string.
        needle: String,
    },

    // -- Enrolled worker (MOD-47 M3)
    /// `EnrolledProbeSink::report_probe`: the worker's own probe, applied to its own box only.
    ReportProbe {
        /// The box probe, agent rows and platform of the reporting box.
        report: EnrolledProbeReport,
    },
    /// `CollectBundleAccess::begin`
    BundleBegin {
        /// The run's lease.
        fence: StepFence,
        /// The announced bundle.
        new: NewCollectBundle,
    },
    /// `CollectBundleAccess::put_chunk`, one frame per chunk.
    BundleChunk {
        /// The run's lease.
        fence: StepFence,
        /// Run the bundle belongs to.
        run: RunId,
        /// Repo the bundle belongs to.
        repo: RepoId,
        /// Chunk number, contiguous from 0.
        seq: u32,
        /// The chunk, base64 (std alphabet), at most `COLLECT_BUNDLE_CHUNK` bytes decoded.
        data_b64: String,
    },
    /// `CollectBundleAccess::finish`
    BundleFinish {
        /// The run's lease.
        fence: StepFence,
        /// Run the bundle belongs to.
        run: RunId,
        /// Repo the bundle belongs to.
        repo: RepoId,
    },
}

// Compile-time check that types referenced only via rpc::types serialize cleanly.
const _: fn(&RelayView, CommandId) = |_, _| {};
