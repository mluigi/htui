//! The store surfaces the run supervisor and the engine compile against (MOD-41 plan D4).
//!
//! Three traits, each exactly its call sites at MOD-41's HEAD: [`RecorderStore`] for
//! `htui_agent::record`, [`WorkerStore`] for the engine, `gate` and `graph::resolve`, and
//! [`WorkerHost`] for the supervisor. None has a default body, so every implementor is found by
//! the compiler. They are **not** blanket-implemented over [`WriteStore`]: such an impl cannot
//! prove its futures `Send` (plan P-1), and the supervisor spawns them. Never `use` these traits in
//! a module that also sees [`ReadStore`]/[`WriteStore`] (E0034, plan D5): bound by path.
//!
//! Every method is declared `fn … -> impl Future<Output = Result<T>> + Send` (plan P-2), and an
//! implementor writes `async fn`. The `MemStore` impls below forward to the [`ReadStore`] or
//! [`WriteStore`] method of the same name by path (UFCS): this module defines the new traits, so
//! both families are in scope here and a method-call body would be ambiguous.
//!
//! `WorkerStore` is 113 methods (MOD-118 M4 D6 adds the read `requirement_areas`), in the sections its declaration marks: 19 [`ReadStore`] reads
//! (MOD-163 D12 adds `memory_entries`, MOD-139 M1 `run_plans`, MOD-150 M2 `links`, MOD-166 M1
//! `item_requirements`, MOD-166 M2 `requirement_revisions`, MOD-135 M2 `close_out_checklist`);
//! 9 [`WriteStore`] reads (MOD-166 M1 adds `requirement_versions`, MOD-117 M3
//! `workspace_box_paths`); 52 run, step and lease methods, seven of them reads
//! (`pending_resumes`, `pending_collects`, `integrations`, `run_collects`; MOD-139 M1 adds
//! `insert_run_plan`, MOD-139 M2 `admit_plan` and `abandon_plans`; MOD-143 T3 the reads `item_children`, `child_runs` and `pending_wakes`
//! and the writes `wait_run`, `wake_run` and `cancel_waiting_run`); `write_document`; MOD-42's 4 command methods (`pending_stops` among
//! them); MOD-11's 11 agent writes and lookups (`item_by_key`, `lease_holds`; MOD-164 adds
//! `write_run_memory`, MOD-166 M1 `flag_memory_suspect` and `auto_retire_memory`, MOD-166 M2
//! `revalidate_memory_entry`); 10 beside
//! the command queue (plan D14: its 7 methods, MOD-12 M2's `run_batch_spend`, MOD-130 M2's
//! `scope_project` and `target_binding`); and MOD-127 M3's 4 toolbox creates. History:
//! MOD-125 M1 adds `workspace_stop` and `stop_run`, MOD-125 M2 the read
//! `pending_stops`; MOD-144 R1 adds the write
//! `block_if_idle`; MOD-125 M3 the read `pending_resumes` and the writes `resume_run`,
//! `cancel_stopped_run` and `record_opening`; MOD-133 the read `integrations` and the writes
//! `take_integrations` and `settle_integration`, MOD-133 M2 the write `retry_landing`; MOD-130 M2
//! the reads `scope_project` and `target_binding`; MOD-132 M2 the reads `run_collects` and
//! `pending_collects` and the writes `record_prepared`, `await_collect`, `request_collect` and
//! `settle_collect`; MOD-127 M3 the four toolbox creates `toolbox_add` makes (`create_command`,
//! `create_env_preset`, `create_mcp_server`, `create_skill`); [`RelayStore`] is nine (MOD-42
//! plan D2, MOD-70
//! plan D4). MOD-112 M1 (plan D3) adds the reads `items`, `read_reach` and
//! `item_text_matches`, the agent's workspace reads; MOD-112 M2 (plan D2) the reads
//! `requirements`, `requirement`, `requirement_coverage`, `requirement_refinements` and
//! `owner_documents`. MOD-112 M5 (plan D4) makes [`DraftStore`] a supertrait, so the MCP
//! tools' `S: WorkerStore` and the TUI's `Writer` reach the drafts with no new bound. MOD-117 M3
//! (plan D9) makes [`ComponentStore`] a supertrait and adds the read `workspace_box_paths`: the
//! engine's component step reads a workspace's components and this box's folder of it.
//! `WorkerHost` is `writer` plus 20 reads (blueprint F-5); MOD-41 T7 adds the 22nd,
//! `queued_runs_on_box`; MOD-12 M1 adds seven (plan D3, D5, D6), the 29th `close_drained_batch`;
//! MOD-12 M2 adds two (`batch_spend`, `project_settings`), 31.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::model::LiveSink;
use crate::model::RequirementRevision;
use crate::model::StoredCommandLog;
use crate::model::SuspectReason;
use crate::model::link::{
    DocumentLink, ItemLink, LinkGraph, ProposeDocumentLink, ProposeLink, WithdrawDocumentLink,
    WithdrawLink,
};
use crate::model::{
    AgentBox, AgentId, AgentSummary, BatchId, BoundCommand, BoundEnvPreset, BoundMcp, BoundSkill,
    BoxId, BoxInfo, BoxProfile, BoxRow, CancelRequest, Claim, CommandLog, CommandRun, CommandRunId,
    CommandRunStatus, Document, DocumentHead, DocumentId, Executor, FollowUpSettle, GateOutcome,
    Item, ItemCitation, ItemId, ItemKind, ItemSummary, LatestGraphRun, MemoryEntry, MemoryEntryId,
    MemoryRevalidation, MemoryState, MemoryUpdate, NewCommandRun, NewDocument, NewNote, NewRun,
    NewRunMemory, NewRunPlan, NewRunStep, Note, OpenPermission, PendingStop, PermissionChoice,
    PermissionId, PermissionStatus, PhaseAgent, PhaseId, PlanAdmission, Project, ProjectId,
    PromptScope, PromptTemplate, QueueBatch, QueueEntry, QueuedFollowUp, RelaySessionId, Repo,
    RepoBoxPath, RepoId, ResolveScope, ResolvedGraph, ResolvedInput, Run, RunCommand, RunCommandId,
    RunCommandStatus, RunId, RunMemoryWrite, RunPlan, RunStatus, RunStep, RunStepCommit,
    RunStepTree, RunSummary, Scope, SessionEvent, SettleOutcome, Status, StepGraphId,
    StepGraphPhase, StepId, StepOpening, StepOutcome, StepPermission, StepStatus, UpstreamEntry,
    UserId, WorkspaceBoxPath, WorkspaceId, WorkspaceStop, WorkspaceSummary,
};
use crate::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorRunSpec, CoordinatorTurn, RelayedTurn, TurnLease,
    TurnStart,
};
use crate::model::{CloseOutAccept, CloseOutChecklist};
use crate::model::{CollectConsent, CollectSettle, NewRunCollect, RequestCollect, RunCollect};
use crate::model::{
    CoverageRow, OwnerDocument, Requirement, RequirementArea, RequirementFilter, RequirementId,
};
use crate::model::{
    EnvPreset, McpServer, NewCommand, NewEnvPreset, NewMcpServer, NewSkill, Skill, SkillVersion,
};
use crate::model::{Integration, LandOutcome, TargetBinding, TargetId};
use crate::model::{ItemFilter, ReadReach};
use crate::store::component::ComponentStore;
use crate::store::draft::DraftStore;
use crate::store::enrolled::CollectBundleAccess;
use crate::store::error::{Result, StoreError};
use crate::store::mem::MemStore;
use crate::store::traits::{ParkOutcome, ReadStore, StepFence, WriteStore};

/// What a session recorder writes (`htui_agent::record`, plan D4).
pub trait RecorderStore: Send + Sync {
    /// [`WriteStore::append_events`].
    fn append_events(
        &self,
        fence: StepFence,
        events: &[SessionEvent],
    ) -> impl Future<Output = Result<usize>> + Send;
    /// [`WriteStore::set_step_usage`].
    fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::set_agent_box_quota`].
    fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// Where the recorder offers the live deltas of its open row (MOD-47 M4 D8); `None` (the
    /// default) is no relay, which every store but an enrolled worker's keeps.
    fn live_sink(&self) -> Option<Arc<dyn LiveSink>> {
        None
    }
}

/// What `htui_agent::record::drive` writes and reads while a request is parked (MOD-42 plan D2,
/// D6), and its follow-up window (MOD-70 D4). Separate from [`RecorderStore`] so `drive` can take
/// a recorder store and a relay store as two type parameters: the spies implement only the first
/// (plan probe A1b).
pub trait RelayStore: Send + Sync {
    /// [`WriteStore::open_permission`].
    fn open_permission(
        &self,
        open: OpenPermission,
    ) -> impl Future<Output = Result<PermissionId>> + Send;
    /// [`WriteStore::permission`].
    fn permission(
        &self,
        id: PermissionId,
    ) -> impl Future<Output = Result<Option<StepPermission>>> + Send;
    /// [`WriteStore::apply_permission`].
    fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> impl Future<Output = Result<Option<PermissionChoice>>> + Send;
    /// [`WriteStore::settle_permissions`].
    fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> impl Future<Output = Result<u64>> + Send;
    /// [`WriteStore::open_follow_ups`].
    fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::next_follow_up`].
    fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> impl Future<Output = Result<Option<QueuedFollowUp>>> + Send;
    /// [`WriteStore::settle_follow_up`].
    fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> impl Future<Output = Result<SettleOutcome>> + Send;
    /// [`WriteStore::close_follow_ups`].
    fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> impl Future<Output = Result<u64>> + Send;
    /// [`WriteStore::close_dropped_follow_ups`].
    fn close_dropped_follow_ups(
        &self,
        run: RunId,
        owner: Uuid,
        reason: &str,
    ) -> impl Future<Output = Result<u64>> + Send;
}

/// Every store call of the engine, `gate`, `graph::resolve` and the progress sink (plan D4).
///
/// `graph::override_graph`'s ten extra methods (`graph_body`, `step_graphs`, `items`,
/// `create_step_graph`, `replace_graph`, `skill_bindings`, `skills`, `skill_versions`,
/// `set_skill_binding`, `update_item`) are deliberately absent: it has no production caller and
/// keeps its [`WriteStore`] bound.
pub trait WorkerStore: RecorderStore + RelayStore + DraftStore + ComponentStore {
    /// Stable short identifier of the database or in-memory store instance.
    fn server_id(&self) -> &str;

    // -- 25 ReadStore reads
    /// [`ReadStore::items`] (MOD-112 M1 D3): the agent's `item_query` lists its reach.
    fn items(
        &self,
        scope: &Scope,
        filter: &ItemFilter,
    ) -> impl Future<Output = Result<Vec<ItemSummary>>> + Send;
    /// [`ReadStore::item`].
    fn item(&self, id: ItemId) -> impl Future<Output = Result<Option<Item>>> + Send;
    /// [`ReadStore::documents`].
    fn documents(&self, id: ItemId) -> impl Future<Output = Result<Vec<DocumentHead>>> + Send;
    /// [`ReadStore::runs`].
    fn runs(&self, id: ItemId) -> impl Future<Output = Result<Vec<RunSummary>>> + Send;
    /// MOD-136 M4 S2: for each of `items` its newest non-cancelled graph run (the rule of
    /// [`latest_graph_run`](crate::model::latest_graph_run) over `runs(item)`) as `runs` answers
    /// it, with that run's [`integrations`](WorkerStore::integrations): one batch read in place of
    /// two per item. Rows come in the order of `items` (a repeated item once, at its first place);
    /// an item with no such run, or no row, is left out.
    ///
    /// # Errors
    /// [`StoreError::Constraint`] with [`latest_graph_runs_too_many`](crate::model::latest_graph_runs_too_many)
    /// for more than [`LATEST_GRAPH_RUNS_MAX`](crate::model::LATEST_GRAPH_RUNS_MAX) items, before
    /// anything is read; the store's own failures.
    fn latest_graph_runs(
        &self,
        items: &[ItemId],
    ) -> impl Future<Output = Result<Vec<LatestGraphRun>>> + Send;
    /// [`ReadStore::step_events`].
    fn step_events(
        &self,
        step: StepId,
    ) -> impl Future<Output = Result<Option<Vec<SessionEvent>>>> + Send;
    /// [`ReadStore::document`].
    fn document(&self, id: DocumentId) -> impl Future<Output = Result<Option<Document>>> + Send;
    /// [`ReadStore::documents_of_kinds`].
    fn documents_of_kinds(
        &self,
        item: ItemId,
        kinds: &[String],
    ) -> impl Future<Output = Result<Vec<Document>>> + Send;
    /// [`ReadStore::upstream_summaries`].
    fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> impl Future<Output = Result<Vec<UpstreamEntry>>> + Send;
    /// [`ReadStore::project`].
    fn project(&self, id: ProjectId) -> impl Future<Output = Result<Option<Project>>> + Send;
    /// [`ReadStore::run`].
    fn run(&self, id: RunId) -> impl Future<Output = Result<Option<Run>>> + Send;
    /// [`ReadStore::run_steps`].
    fn run_steps(&self, run: RunId) -> impl Future<Output = Result<Vec<RunStep>>> + Send;
    /// [`ReadStore::step_trees`].
    fn step_trees(&self, step: StepId) -> impl Future<Output = Result<Vec<RunStepTree>>> + Send;
    /// [`ReadStore::step_commits`].
    fn step_commits(&self, step: StepId)
    -> impl Future<Output = Result<Vec<RunStepCommit>>> + Send;
    /// [`ReadStore::resolve_inputs`].
    fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> impl Future<Output = Result<Vec<ResolvedInput>>> + Send;
    /// [`ReadStore::notes`]: MOD-89 D6's dedupe reads the item's notes before it writes one.
    fn notes(&self, id: ItemId) -> impl Future<Output = Result<Vec<Note>>> + Send;
    /// [`ReadStore::memory_entries`]: MOD-163 D12's run-start freeze reads the project's
    /// `Active` entries once, in `graph::resolve` (on a resolved graph only, so a refused
    /// resolution and a v1 resume read none).
    fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> impl Future<Output = Result<Option<Vec<MemoryEntry>>>> + Send;
    /// [`ReadStore::run_plans`]: MOD-139 M2's admission and recovery read the run's plans.
    fn run_plans(&self, run: RunId) -> impl Future<Output = Result<Vec<RunPlan>>> + Send;
    /// [`ReadStore::links`]: MOD-150 M2's close-out preview reads the item's live links.
    fn links(&self, id: ItemId, hops: u8) -> impl Future<Output = Result<LinkGraph>> + Send;
    /// [`ReadStore::item_requirements`]: MOD-166 M1's capture prompt names the requirements the
    /// item cites, the keys a capture may stamp (blueprint D4).
    fn item_requirements(
        &self,
        item: ItemId,
    ) -> impl Future<Output = Result<Vec<ItemCitation>>> + Send;
    /// [`ReadStore::requirements`] (MOD-112 M2 D2): `requirement_query` lists a reach's
    /// requirements.
    fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> impl Future<Output = Result<Vec<Requirement>>> + Send;
    /// [`ReadStore::requirement`] (MOD-112 M2 D2): `requirement_read` reads one requirement.
    fn requirement(
        &self,
        id: RequirementId,
    ) -> impl Future<Output = Result<Option<Requirement>>> + Send;
    /// [`ReadStore::requirement_coverage`] (MOD-112 M2 D2): `requirement_read` lists the
    /// requirement's citations.
    fn requirement_coverage(
        &self,
        requirement: RequirementId,
    ) -> impl Future<Output = Result<Vec<CoverageRow>>> + Send;
    /// [`ReadStore::requirement_refinements`] (MOD-112 M2 D2): `requirement_read` lists the
    /// requirements that refine it.
    fn requirement_refinements(
        &self,
        id: RequirementId,
    ) -> impl Future<Output = Result<Vec<Requirement>>> + Send;
    /// [`ReadStore::owner_documents`] (MOD-112 M2 D2): `document_read` reads a project's or a
    /// scope row's own documents.
    fn owner_documents(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Vec<OwnerDocument>>> + Send;
    /// [`ReadStore::requirement_areas`] (MOD-118 M4 D6): `requirement_propose` reads a project's
    /// areas, to find the one a new requirement is written in.
    fn requirement_areas(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Vec<RequirementArea>>> + Send;

    /// [`ReadStore::requirement_revisions`]: MOD-166 M2's re-validation pack puts the stamped
    /// body of a requirement beside its current one; `None` = not cached.
    fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> impl Future<Output = Result<Option<Vec<RequirementRevision>>>> + Send;
    /// [`ReadStore::close_out_checklist`]: MOD-135 M2's close-out preview reads the checklist
    /// (D1).
    fn close_out_checklist(
        &self,
        item: ItemId,
    ) -> impl Future<Output = Result<CloseOutChecklist>> + Send;

    // -- 9 WriteStore reads
    /// [`WriteStore::repos`].
    fn repos(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Repo>>> + Send;
    /// [`WriteStore::repos_with_archived`] (MOD-106).
    fn repos_with_archived(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Vec<Repo>>> + Send;
    /// [`WriteStore::repo_box_paths`].
    fn repo_box_paths(&self, repo: RepoId)
    -> impl Future<Output = Result<Vec<RepoBoxPath>>> + Send;
    /// [`WriteStore::item_kinds`].
    fn item_kinds(&self, project: ProjectId) -> impl Future<Output = Result<Vec<ItemKind>>> + Send;
    /// [`WriteStore::phases`].
    fn phases(
        &self,
        graph: StepGraphId,
    ) -> impl Future<Output = Result<Vec<StepGraphPhase>>> + Send;
    /// [`WriteStore::command_runs`].
    fn command_runs(&self, step: StepId) -> impl Future<Output = Result<Vec<CommandRun>>> + Send;
    /// [`WriteStore::relay_view`]: the engine stales a dropped walk's parked requests with it
    /// (MOD-42 L-1).
    fn relay_view(
        &self,
        item: ItemId,
    ) -> impl Future<Output = Result<crate::model::RelayView>> + Send;
    /// [`WriteStore::workspace_stop`].
    fn workspace_stop(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Option<WorkspaceStop>>> + Send;
    /// [`WriteStore::requirement_versions`]: MOD-166's freshness sweep reads the current versions
    /// of the requirements an entry is stamped with (blueprint D4).
    fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> impl Future<Output = Result<BTreeMap<RequirementId, i32>>> + Send;
    /// [`WriteStore::workspace_box_paths`]: MOD-117 M3's component step finds this box's folder
    /// of a run's workspace (plan D9).
    fn workspace_box_paths(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Vec<WorkspaceBoxPath>>> + Send;

    // -- 53 run, step and lease methods: 45 writes and 8 reads (`pending_resumes`,
    // `pending_collects`, `integrations`, `run_collects`, `box_target`, and MOD-143 T3's
    // `item_children`, `child_runs`, `pending_wakes`)
    /// [`WriteStore::transition`].
    fn transition(
        &self,
        id: ItemId,
        from: Status,
        to: Status,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::block_if_idle`] (MOD-144 R1).
    fn block_if_idle(&self, note: NewNote) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::set_step_prompt`].
    fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::create_run`].
    fn create_run(&self, new: NewRun) -> impl Future<Output = Result<Run>> + Send;
    /// [`WriteStore::claim_run`].
    fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Claim>> + Send;
    /// [`WriteStore::box_target`] (MOD-43 M1, P2): the target a pick of machine `box_id` runs on:
    /// its `enrolled` target when it has one (MOD-47 M3, D6; never a `local` one beside it), else
    /// the `local` target bound to it, created on first ask.
    fn box_target(
        &self,
        box_id: BoxId,
    ) -> impl Future<Output = Result<crate::model::Target>> + Send;
    /// [`WriteStore::start_coordinator_turn`].
    fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> impl Future<Output = Result<TurnStart>> + Send;

    /// [`WriteStore::finish_coordinator_turn`].
    fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> impl Future<Output = Result<bool>> + Send;

    /// [`WriteStore::reap_coordinator_turns`].
    fn reap_coordinator_turns(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<Vec<RunId>>> + Send;

    /// [`WriteStore::checklist_turns_due`].
    fn checklist_turns_due(
        &self,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Vec<ChecklistDue>>> + Send;

    /// [`WriteStore::last_coordinator_turn`].
    fn last_coordinator_turn(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Option<CoordinatorTurn>>> + Send;

    /// [`WriteStore::relayed_turns`].
    fn relayed_turns(
        &self,
        project: ProjectId,
        limit: u8,
    ) -> impl Future<Output = Result<Vec<RelayedTurn>>> + Send;

    /// [`WriteStore::coordinator_groups`].
    fn coordinator_groups(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Vec<CoordinatorGroup>>> + Send;

    /// [`WriteStore::refresh_lease`].
    fn refresh_lease(
        &self,
        run: RunId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::adopt_runs`].
    fn adopt_runs(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Vec<Run>>> + Send;
    /// [`WriteStore::take_lease`].
    fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::release_lease`].
    fn release_lease(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::stop_run`].
    fn stop_run(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::pending_resumes`].
    fn pending_resumes(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> + Send;
    /// [`WriteStore::pending_collects`] (MOD-132 M2 P10): the poll's collect arm.
    fn pending_collects(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> + Send;
    /// [`WriteStore::resume_run`].
    fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::cancel_stopped_run`].
    fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::item_children`] (MOD-143 T3): a subgraph node's eligibility read (S11).
    fn item_children(
        &self,
        parent: ItemId,
    ) -> impl Future<Output = Result<Vec<ItemSummary>>> + Send;
    /// [`WriteStore::child_runs`] (MOD-143 T3): a subgraph node's children and the cascade (S12).
    fn child_runs(&self, parent: RunId) -> impl Future<Output = Result<Vec<Run>>> + Send;
    /// [`WriteStore::wait_run`] (MOD-143 T3): parks a run at its subgraph node (S12).
    fn wait_run(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::pending_wakes`] (MOD-143 T3): the poll's wake arm (S13).
    fn pending_wakes(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> + Send;
    /// [`WriteStore::wake_run`] (MOD-143 T3): the wake's admission (S12).
    fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Claim>> + Send;
    /// [`WriteStore::cancel_waiting_run`] (MOD-143 T3): a waiting run's lease-less cancel (S12).
    fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::record_opening`].
    fn record_opening(
        &self,
        step: StepId,
        opening: StepOpening,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::create_step`].
    fn create_step(&self, new: NewRunStep) -> impl Future<Output = Result<RunStep>> + Send;
    /// [`WriteStore::transition_run`].
    fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::transition_step`].
    fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::finish_step`].
    fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::interrupt_step`].
    fn interrupt_step(
        &self,
        step: StepId,
        note: &str,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::answer_gate`].
    fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::select_fanout`].
    fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::supersede_step`].
    fn supersede_step(&self, step: StepId) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::upsert_step_tree`].
    fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::set_isolation_path`] (MOD-145 P15).
    fn set_isolation_path(
        &self,
        fence: StepFence,
        step: StepId,
        path: &str,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::record_folder_sync`] (MOD-145 P8).
    fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::record_commits`].
    fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::record_branch`].
    fn record_branch(
        &self,
        fence: StepFence,
        step: StepId,
        branch: &Value,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::insert_run_plan`].
    fn insert_run_plan(
        &self,
        fence: StepFence,
        plan: NewRunPlan,
    ) -> impl Future<Output = Result<RunPlan>> + Send;
    /// [`WriteStore::admit_plan`].
    fn admit_plan(
        &self,
        fence: StepFence,
        admission: PlanAdmission,
    ) -> impl Future<Output = Result<RunPlan>> + Send;
    /// [`WriteStore::abandon_plans`].
    fn abandon_plans(
        &self,
        fence: StepFence,
        planner_step: StepId,
    ) -> impl Future<Output = Result<u32>> + Send;
    /// [`WriteStore::record_command_run`].
    fn record_command_run(
        &self,
        new: NewCommandRun,
    ) -> impl Future<Output = Result<CommandRun>> + Send;
    /// [`WriteStore::promote_step`].
    fn promote_step(
        &self,
        step: StepId,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::pass_step`].
    fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::park_step`].
    fn park_step(
        &self,
        fence: StepFence,
        step: StepId,
    ) -> impl Future<Output = Result<ParkOutcome>> + Send;
    /// [`WriteStore::finish_run`].
    fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::integrations`] (MOD-133 D6): close-out's integration section.
    fn integrations(&self, run: RunId) -> impl Future<Output = Result<Vec<Integration>>> + Send;
    /// [`WriteStore::take_integrations`] (MOD-133 D6): the land pass's lease.
    fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> impl Future<Output = Result<Vec<Integration>>> + Send;
    /// [`WriteStore::settle_integration`] (MOD-133 D6).
    fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::retry_landing`] (MOD-133 M2 E5): Unblock's retry of a refused landing.
    fn retry_landing(&self, run: RunId) -> impl Future<Output = Result<usize>> + Send;
    /// [`WriteStore::upsert_repo_box_path`] (MOD-132 M2 D3): prepare registers a driven run's
    /// clone as the target box's checkout of its repo.
    fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::record_prepared`] (MOD-132 M2 P5): the prepare stage's row per repo.
    fn record_prepared(
        &self,
        fence: StepFence,
        row: &NewRunCollect,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::run_collects`] (MOD-132 M2 P5).
    fn run_collects(&self, run: RunId) -> impl Future<Output = Result<Vec<RunCollect>>> + Send;
    /// [`WriteStore::await_collect`] (MOD-132 M2 P8): the run parks at its collect stage.
    fn await_collect(
        &self,
        fence: StepFence,
        run: RunId,
    ) -> impl Future<Output = Result<usize>> + Send;
    /// [`WriteStore::request_collect`] (MOD-132 M2 P10): the collect verb's request.
    fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<RequestCollect>> + Send;
    /// [`WriteStore::settle_collect`] (MOD-132 M2 P9): one repo's collect answered.
    fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::close_out_accepted`]: the engine's close-out (MOD-135 M2 D2).
    fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<Document>> + Send;
    /// [`WriteStore::add_note`].
    fn add_note(&self, note: NewNote) -> impl Future<Output = Result<Note>> + Send;

    // -- the progress sink's document write (plan D4, PRD D5: no production caller until MOD-11)
    /// [`WriteStore::write_document`].
    fn write_document(&self, new: NewDocument) -> impl Future<Output = Result<Document>> + Send;

    // -- MOD-42 (plan D2, D12, D13): the command side
    /// [`WriteStore::request_cancel`].
    fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> impl Future<Output = Result<CancelRequest>> + Send;
    /// [`WriteStore::pending_commands`].
    fn pending_commands(
        &self,
        owner: Uuid,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Vec<RunCommand>>> + Send;
    /// [`WriteStore::pending_stops`].
    fn pending_stops(&self, owner: Uuid) -> impl Future<Output = Result<Vec<PendingStop>>> + Send;
    /// [`WriteStore::resolve_command`].
    fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> impl Future<Output = Result<bool>> + Send;

    // -- MOD-11 (plan D13, B-4): the agent writes and the key lookup the MCP tools make
    /// [`WriteStore::write_step_document`].
    fn write_step_document(
        &self,
        fence: StepFence,
        new: NewDocument,
    ) -> impl Future<Output = Result<Document>> + Send;
    /// [`WriteStore::add_step_note`].
    fn add_step_note(
        &self,
        fence: StepFence,
        note: NewNote,
    ) -> impl Future<Output = Result<Note>> + Send;
    /// [`WriteStore::write_run_memory`] (MOD-164 D4): the capture step's memory write.
    fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> impl Future<Output = Result<RunMemoryWrite>> + Send;
    /// [`WriteStore::flag_memory_suspect`] (MOD-166 D4): the freshness sweep's flag.
    fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<MemoryUpdate>> + Send;
    /// [`WriteStore::auto_retire_memory`] (MOD-166 D4, D5): the freshness sweep's auto-retire.
    fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<MemoryUpdate>> + Send;
    /// [`WriteStore::revalidate_memory_entry`] (MOD-166 M2 D4): the re-validation turn's answer.
    fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> impl Future<Output = Result<MemoryUpdate>> + Send;
    /// [`WriteStore::propose_link`].
    fn propose_link(
        &self,
        fence: StepFence,
        link: ProposeLink,
    ) -> impl Future<Output = Result<ItemLink>> + Send;
    /// [`WriteStore::withdraw_link`].
    fn withdraw_link(
        &self,
        fence: StepFence,
        link: WithdrawLink,
    ) -> impl Future<Output = Result<ItemLink>> + Send;
    /// [`WriteStore::propose_document_link`].
    fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> impl Future<Output = Result<DocumentLink>> + Send;
    /// [`WriteStore::withdraw_document_link`].
    fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> impl Future<Output = Result<DocumentLink>> + Send;
    /// [`WriteStore::item_by_key`].
    fn item_by_key(
        &self,
        project: ProjectId,
        key: &str,
    ) -> impl Future<Output = Result<Option<ItemId>>> + Send;
    /// [`WriteStore::lease_holds`].
    fn lease_holds(
        &self,
        run: RunId,
        fence: StepFence,
    ) -> impl Future<Output = Result<bool>> + Send;

    // -- MOD-11 M4 (plan D14): the command queue `command_run` drives
    /// [`WriteStore::enqueue_command`].
    fn enqueue_command(
        &self,
        new: NewCommandRun,
    ) -> impl Future<Output = Result<CommandRun>> + Send;
    /// [`WriteStore::claim_command`].
    fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> impl Future<Output = Result<Option<CommandRun>>> + Send;
    /// [`WriteStore::beat_command`].
    fn beat_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::finish_command`].
    fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::cancel_command`].
    fn cancel_command(&self, id: CommandRunId) -> impl Future<Output = Result<bool>> + Send;
    /// [`WriteStore::put_command_log`].
    fn put_command_log(&self, log: CommandLog) -> impl Future<Output = Result<()>> + Send;
    /// [`WriteStore::command_log_of_run`].
    fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> impl Future<Output = Result<Option<StoredCommandLog>>> + Send;

    /// MOD-12 M2 D5: the batch `run` was admitted under and that batch's spend
    /// (`MemStore::run_batch_spend`); `None` for a manual or chat run. A `WorkerStore` read because
    /// [`Run`] carries no `batch_id` and the mirror is untouched (plan D5).
    fn run_batch_spend(
        &self,
        run: RunId,
    ) -> impl Future<Output = Result<Option<(BatchId, Option<i64>)>>> + Send;
    /// [`ReadStore::scope_project`] (MOD-130 M2, P4): the workspace level of the target cascade
    /// reads the run's workspace's scope row (D6).
    fn scope_project(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Option<ProjectId>>> + Send;
    /// The target row `id`, the `box` row its `box_id` names, and the machine that box runs on
    /// (its parent when it is a container, else the bound row itself); `None` when no target has
    /// the id (MOD-130 M2, P4). Takes no locks: `create_run` re-reads the target under its own
    /// (P8).
    fn target_binding(
        &self,
        id: TargetId,
    ) -> impl Future<Output = Result<Option<TargetBinding>>> + Send;
    /// `Backend::box_row` (MOD-43 M1 R1b): a picked start reads its machine without creating
    /// that machine's `local` target, so a refused start writes nothing (P8).
    fn box_row(&self, id: BoxId) -> impl Future<Output = Result<Option<BoxRow>>> + Send;
    /// The target a pick of box `box_id` runs on, `None` when it has none: its `enrolled` target
    /// if it has one (MOD-47 M3, D6), else its `local` one. The read half of
    /// [`Self::box_target`], which creates nothing (MOD-43 M1 R1b, P8).
    fn local_target(
        &self,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Option<crate::model::Target>>> + Send;
    /// `Backend::repo_paths` (MOD-43 M1 R1b): one box's checkouts in one read, for the start's
    /// no-checkout check (P7).
    fn repo_paths(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RepoBoxPath>>> + Send;

    // -- MOD-127 M3 D11: the toolbox creates `toolbox_add` makes (`R-AGT-11`). No fence: an
    // entry is created unattached and belongs to no run.
    /// [`WriteStore::create_command`].
    fn create_command(
        &self,
        new: NewCommand,
    ) -> impl Future<Output = Result<crate::model::Command>> + Send;
    /// [`WriteStore::create_env_preset`].
    fn create_env_preset(
        &self,
        new: NewEnvPreset,
    ) -> impl Future<Output = Result<EnvPreset>> + Send;
    /// [`WriteStore::create_mcp_server`].
    fn create_mcp_server(
        &self,
        new: NewMcpServer,
    ) -> impl Future<Output = Result<McpServer>> + Send;
    /// [`WriteStore::create_skill`].
    fn create_skill(
        &self,
        new: NewSkill,
    ) -> impl Future<Output = Result<(Skill, SkillVersion)>> + Send;

    // -- MOD-112 M1 (plan D3): the workspace reads
    /// The projects a session of `home` may read (plan D2): `home`, then each workspace's scope
    /// row and its members by `workspace_project.position`, each project once. `Some(ws)` spans
    /// that workspace alone, or none when no workspace has the id (a deleted workspace narrows the
    /// reach to `home`, never widens it); `None` spans every workspace of `home` (its
    /// `workspace_project` rows and, for a scope row, its own workspace), none for a project in
    /// none.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] (`entity: "project"`) when no project has the id `home`.
    fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> impl Future<Output = Result<ReadReach>> + Send;
    /// The items of `projects` whose key, title or body holds `needle` as a literal,
    /// case-insensitive substring (`%` and `_` are plain characters); an empty `needle` matches
    /// every item, empty `projects` none, and an unknown project adds nothing; unordered. Case
    /// folds as [`ItemFilter::text`] does: Unicode in `MemStore`, the database's locale in
    /// Postgres.
    fn item_text_matches(
        &self,
        projects: &[ProjectId],
        needle: &str,
    ) -> impl Future<Output = Result<Vec<ItemId>>> + Send;
}

/// The supervisor's source (plan D4): the process's store and every read the runtime makes.
///
/// Implemented by `htui_store`'s `PgStore` (the headless worker's host) and `Backend` (the TUI's);
/// the reads named `Backend::…` below are inherent on both.
pub trait WorkerHost: Clone + Send + Sync + 'static {
    /// The store engines write through.
    type Store: WorkerStore + Clone + Send + Sync + 'static;

    /// The store, or `None` off the server (`Backend::writer`).
    fn writer(&self) -> Option<Self::Store>;

    // -- 9 of Backend's inherent reads
    /// `Backend::box_info`.
    fn box_info(&self) -> impl Future<Output = Result<Option<BoxInfo>>> + Send;
    /// `Backend::this_user`.
    fn this_user(&self) -> impl Future<Output = Result<UserId>> + Send;
    /// `Backend::app_settings`.
    fn app_settings(&self) -> impl Future<Output = Result<BTreeMap<String, Value>>> + Send;
    /// `Backend::box_profile`.
    fn box_profile(&self, id: BoxId) -> impl Future<Output = Result<Option<BoxProfile>>> + Send;
    /// `Backend::agents`.
    fn agents(&self) -> impl Future<Output = Result<Vec<AgentSummary>>> + Send;
    /// `Backend::box_row`.
    fn box_row(&self, id: BoxId) -> impl Future<Output = Result<Option<BoxRow>>> + Send;
    /// `Backend::repo_paths`.
    fn repo_paths(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RepoBoxPath>>> + Send;
    /// `Backend::workspaces`.
    fn workspaces(&self) -> impl Future<Output = Result<Vec<WorkspaceSummary>>> + Send;
    /// `Backend::active_runs_on_box`.
    fn active_runs_on_box(&self, box_id: BoxId) -> impl Future<Output = Result<usize>> + Send;

    // -- 5 ReadStore reads on the host
    /// [`ReadStore::item`].
    fn item(&self, id: ItemId) -> impl Future<Output = Result<Option<Item>>> + Send;
    /// [`ReadStore::documents`].
    fn documents(&self, id: ItemId) -> impl Future<Output = Result<Vec<DocumentHead>>> + Send;
    /// [`ReadStore::runs`].
    fn runs(&self, id: ItemId) -> impl Future<Output = Result<Vec<RunSummary>>> + Send;
    /// [`ReadStore::run`].
    fn run(&self, id: RunId) -> impl Future<Output = Result<Option<Run>>> + Send;
    /// [`ReadStore::run_steps`].
    fn run_steps(&self, run: RunId) -> impl Future<Output = Result<Vec<RunStep>>> + Send;

    // -- 6 inherent reads behind GraphSource
    /// `Backend::resolve_graph`.
    fn resolve_graph(
        &self,
        item: ItemId,
    ) -> impl Future<Output = Result<Option<ResolvedGraph>>> + Send;
    /// `Backend::resolve_graph_by_id` (MOD-143 S8).
    fn resolve_graph_by_id(
        &self,
        graph: StepGraphId,
    ) -> impl Future<Output = Result<Option<ResolvedGraph>>> + Send;
    /// `Backend::phase_agents`.
    fn phase_agents(&self, phase: PhaseId) -> impl Future<Output = Result<Vec<PhaseAgent>>> + Send;
    /// `Backend::prompt_template`.
    fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> impl Future<Output = Result<Option<PromptTemplate>>> + Send;
    /// `Backend::agent_boxes`.
    fn agent_boxes(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<AgentBox>>> + Send;
    /// `Backend::bound_skills`.
    fn bound_skills(
        &self,
        scope: ResolveScope,
    ) -> impl Future<Output = Result<Vec<BoundSkill>>> + Send;
    /// `Backend::bound_mcp_servers` (MOD-127 M2 D5).
    fn bound_mcp_servers(
        &self,
        scope: ResolveScope,
    ) -> impl Future<Output = Result<Vec<BoundMcp>>> + Send;
    /// `Backend::bound_commands` (MOD-127 M3 D6).
    fn bound_commands(
        &self,
        scope: ResolveScope,
    ) -> impl Future<Output = Result<Vec<BoundCommand>>> + Send;
    /// `Backend::bound_env_presets` (MOD-127 M3 D6).
    fn bound_env_presets(
        &self,
        scope: ResolveScope,
    ) -> impl Future<Output = Result<Vec<BoundEnvPreset>>> + Send;
    /// `Backend::missing_tags`.
    fn missing_tags(
        &self,
        item: ItemId,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Vec<String>>> + Send;

    // -- MOD-41 T7 (plan D11)
    /// `Backend::queued_runs_on_box`: the `queued` runs this box drives (MOD-130 M3 D8:
    /// `COALESCE(executing_box_id, target_box_id)`), `(id, queued_at)` in `(queued_at, id)` order,
    /// less the queued runs of a stopped workspace (MOD-125 M2 D8: they hold no slot and cannot be
    /// claimed until the resume).
    fn queued_runs_on_box(
        &self,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Vec<(RunId, DateTime<Utc>)>>> + Send;

    // -- MOD-12 M1 (plan D3, D5, D6): the queue runner's reads and its one write
    /// `Backend::ready_items`: §7.4's ready items `box_id` can take, in queue order.
    fn ready_items(
        &self,
        scope: &Scope,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Vec<ItemSummary>>> + Send;
    /// `Backend::running_runs_on_box`: `claim_run`'s slot count.
    fn running_runs_on_box(&self, box_id: BoxId) -> impl Future<Output = Result<usize>> + Send;
    /// `Backend::queue_entries`.
    fn queue_entries(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<QueueEntry>>> + Send;
    /// `Backend::open_batch_of`.
    fn open_batch_of(
        &self,
        box_id: BoxId,
    ) -> impl Future<Output = Result<Option<QueueBatch>>> + Send;
    /// `Backend::batch_cancelled_items`: the items a cancel keeps out of `batch` (review H1).
    fn batch_cancelled_items(
        &self,
        batch: BatchId,
    ) -> impl Future<Output = Result<Vec<ItemId>>> + Send;
    /// `Backend::prune_finished_entries`.
    fn prune_finished_entries(&self, box_id: BoxId) -> impl Future<Output = Result<u64>> + Send;
    /// `Backend::close_drained_batch` (the drain, D3; review M1): `seen` is the items of the
    /// entries the runner read, empty when it read none (review R1 L2).
    fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<Option<QueueBatch>>> + Send;

    // -- MOD-12 M2 (plan D4): the runner's spend gate
    /// `Backend::batch_spend`: the batch's spend, `None` when no step reports a cost (plan D1).
    fn batch_spend(&self, batch: BatchId) -> impl Future<Output = Result<Option<i64>>> + Send;
    /// `Backend::project_settings`: the project's `settings` blob, read live at admission
    /// (plan D2); `None` for an unknown project.
    fn project_settings(
        &self,
        project: ProjectId,
    ) -> impl Future<Output = Result<Option<Value>>> + Send;

    // -- MOD-47 M3 (D7)
    /// The seam an enrolled run returns its branch through: `Some` on the stores that hold the
    /// bundle tables (`MemStore`, `PgStore`, `Backend`, and the remote worker's upload-only
    /// adapter), `None` by default.
    fn collect_bundles(&self) -> Option<Arc<dyn CollectBundleAccess>> {
        None
    }
}

/// Box liveness heartbeat for headless workers (MOD-47 M2).
pub trait BoxHeartbeat: Send + Sync {
    /// The `box.id` this worker process beats for.
    fn box_id(&self) -> BoxId;

    /// Stamps `box.last_seen_at` (and `box.executor_seen_at` when `executor == role`).
    fn touch_box(&self, role: &Executor) -> impl Future<Output = Result<bool>> + Send;
}

impl RecorderStore for MemStore {
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> Result<usize> {
        WriteStore::append_events(self, fence, events).await
    }
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()> {
        WriteStore::set_step_usage(self, fence, step, usage, prompt_digest).await
    }
    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::set_agent_box_quota(self, agent_id, box_id, quota, quota_at).await
    }
    fn live_sink(&self) -> Option<Arc<dyn LiveSink>> {
        self.live_sink_handle()
    }
}

impl RelayStore for MemStore {
    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId> {
        WriteStore::open_permission(self, open).await
    }
    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>> {
        WriteStore::permission(self, id).await
    }
    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>> {
        WriteStore::apply_permission(self, id, owner).await
    }
    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64> {
        WriteStore::settle_permissions(self, session, to).await
    }
    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool> {
        WriteStore::open_follow_ups(self, run, step, session, owner).await
    }
    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>> {
        WriteStore::next_follow_up(self, step, session).await
    }
    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome> {
        WriteStore::settle_follow_up(self, id, owner, to).await
    }
    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64> {
        WriteStore::close_follow_ups(self, step, session, reason).await
    }
    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64> {
        WriteStore::close_dropped_follow_ups(self, run, owner, reason).await
    }
}

impl WorkerStore for MemStore {
    fn server_id(&self) -> &str {
        self.server_id()
    }
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>> {
        ReadStore::items(self, scope, filter).await
    }
    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        ReadStore::item(self, id).await
    }
    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        ReadStore::documents(self, id).await
    }
    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        ReadStore::runs(self, id).await
    }
    async fn latest_graph_runs(&self, items: &[ItemId]) -> Result<Vec<LatestGraphRun>> {
        self.read_latest_graph_runs(items)
    }
    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        ReadStore::step_events(self, step).await
    }
    async fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        ReadStore::document(self, id).await
    }
    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>> {
        ReadStore::documents_of_kinds(self, item, kinds).await
    }
    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        ReadStore::upstream_summaries(self, id, hops, scope).await
    }
    async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        ReadStore::project(self, id).await
    }
    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        ReadStore::run(self, id).await
    }
    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        ReadStore::run_steps(self, run).await
    }
    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        ReadStore::step_trees(self, step).await
    }
    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        ReadStore::step_commits(self, step).await
    }
    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        ReadStore::resolve_inputs(self, item, run, kinds).await
    }
    async fn notes(&self, id: ItemId) -> Result<Vec<Note>> {
        ReadStore::notes(self, id).await
    }
    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        ReadStore::memory_entries(self, project, states).await
    }
    async fn run_plans(&self, run: RunId) -> Result<Vec<RunPlan>> {
        ReadStore::run_plans(self, run).await
    }
    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        ReadStore::requirement_revisions(self, id).await
    }
    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        ReadStore::links(self, id, hops).await
    }
    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        ReadStore::item_requirements(self, item).await
    }
    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        ReadStore::requirements(self, project, filter).await
    }
    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>> {
        ReadStore::requirement(self, id).await
    }
    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>> {
        ReadStore::requirement_coverage(self, requirement).await
    }
    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>> {
        ReadStore::requirement_refinements(self, id).await
    }
    async fn owner_documents(&self, project: ProjectId) -> Result<Vec<OwnerDocument>> {
        ReadStore::owner_documents(self, project).await
    }
    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>> {
        ReadStore::requirement_areas(self, project).await
    }
    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist> {
        ReadStore::close_out_checklist(self, item).await
    }
    async fn repos(&self, project: ProjectId) -> Result<Vec<Repo>> {
        WriteStore::repos(self, project).await
    }
    async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>> {
        WriteStore::repos_with_archived(self, project).await
    }
    async fn repo_box_paths(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        WriteStore::repo_box_paths(self, repo).await
    }
    async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        WriteStore::item_kinds(self, project).await
    }
    async fn phases(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        WriteStore::phases(self, graph).await
    }
    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>> {
        WriteStore::command_runs(self, step).await
    }
    async fn relay_view(&self, item: ItemId) -> Result<crate::model::RelayView> {
        WriteStore::relay_view(self, item).await
    }
    async fn workspace_stop(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceStop>> {
        WriteStore::workspace_stop(self, workspace).await
    }
    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>> {
        WriteStore::requirement_versions(self, ids).await
    }
    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>> {
        WriteStore::workspace_box_paths(self, workspace).await
    }
    async fn transition(&self, id: ItemId, from: Status, to: Status) -> Result<bool> {
        WriteStore::transition(self, id, from, to).await
    }
    async fn block_if_idle(&self, note: NewNote) -> Result<bool> {
        WriteStore::block_if_idle(self, note).await
    }
    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()> {
        WriteStore::set_step_prompt(self, fence, step, digest, trim).await
    }
    async fn create_run(&self, new: NewRun) -> Result<Run> {
        WriteStore::create_run(self, new).await
    }
    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        WriteStore::claim_run(self, run, box_id, owner, at, ttl).await
    }
    async fn box_target(&self, box_id: BoxId) -> Result<crate::model::Target> {
        WriteStore::box_target(self, box_id).await
    }
    async fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> Result<TurnStart> {
        WriteStore::start_coordinator_turn(self, spec, lease, checklist_of).await
    }
    async fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> Result<bool> {
        WriteStore::finish_coordinator_turn(self, run, owner, status, failure).await
    }
    async fn reap_coordinator_turns(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<Vec<RunId>> {
        WriteStore::reap_coordinator_turns(self, box_id, now).await
    }
    async fn checklist_turns_due(&self, box_id: BoxId) -> Result<Vec<ChecklistDue>> {
        WriteStore::checklist_turns_due(self, box_id).await
    }
    async fn last_coordinator_turn(&self, project: ProjectId) -> Result<Option<CoordinatorTurn>> {
        WriteStore::last_coordinator_turn(self, project).await
    }
    async fn relayed_turns(&self, project: ProjectId, limit: u8) -> Result<Vec<RelayedTurn>> {
        WriteStore::relayed_turns(self, project, limit).await
    }
    async fn coordinator_groups(&self, workspace: WorkspaceId) -> Result<Vec<CoordinatorGroup>> {
        WriteStore::coordinator_groups(self, workspace).await
    }
    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> Result<bool> {
        WriteStore::refresh_lease(self, run, owner, ttl).await
    }
    async fn adopt_runs(&self, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Vec<Run>> {
        WriteStore::adopt_runs(self, box_id, owner, ttl).await
    }
    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        WriteStore::take_lease(self, run, box_id, owner, ttl).await
    }
    async fn release_lease(&self, run: RunId, owner: Uuid) -> Result<bool> {
        WriteStore::release_lease(self, run, owner).await
    }
    async fn stop_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        WriteStore::stop_run(self, run, owner).await
    }
    async fn pending_resumes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        WriteStore::pending_resumes(self, box_id).await
    }
    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        WriteStore::pending_collects(self, box_id).await
    }
    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        WriteStore::resume_run(self, run, box_id, owner, ttl).await
    }
    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::cancel_stopped_run(self, run, box_id, at).await
    }
    async fn item_children(&self, parent: ItemId) -> Result<Vec<ItemSummary>> {
        WriteStore::item_children(self, parent).await
    }
    async fn child_runs(&self, parent: RunId) -> Result<Vec<Run>> {
        WriteStore::child_runs(self, parent).await
    }
    async fn wait_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        WriteStore::wait_run(self, run, owner).await
    }
    async fn pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        WriteStore::pending_wakes(self, box_id).await
    }
    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        WriteStore::wake_run(self, run, box_id, owner, ttl).await
    }
    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::cancel_waiting_run(self, run, box_id, at).await
    }
    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()> {
        WriteStore::record_opening(self, step, opening).await
    }
    async fn create_step(&self, new: NewRunStep) -> Result<RunStep> {
        WriteStore::create_step(self, new).await
    }
    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::transition_run(self, run, from, to, at).await
    }
    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::transition_step(self, step, from, to, at).await
    }
    async fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> Result<()> {
        WriteStore::finish_step(self, fence, step, outcome).await
    }
    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool> {
        WriteStore::interrupt_step(self, step, note, at).await
    }
    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::answer_gate(self, step, outcome, note, at).await
    }
    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()> {
        WriteStore::select_fanout(self, run, position, attempt, winner, reason).await
    }
    async fn supersede_step(&self, step: StepId) -> Result<()> {
        WriteStore::supersede_step(self, step).await
    }
    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()> {
        WriteStore::upsert_step_tree(self, fence, step, trees).await
    }
    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()> {
        WriteStore::set_isolation_path(self, fence, step, path).await
    }
    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()> {
        WriteStore::record_folder_sync(self, fence, step, repo, files_changed).await
    }
    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        WriteStore::record_commits(self, fence, step, commits).await
    }
    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool> {
        WriteStore::record_branch(self, fence, step, branch).await
    }
    async fn insert_run_plan(&self, fence: StepFence, plan: NewRunPlan) -> Result<RunPlan> {
        WriteStore::insert_run_plan(self, fence, plan).await
    }
    async fn admit_plan(&self, fence: StepFence, admission: PlanAdmission) -> Result<RunPlan> {
        WriteStore::admit_plan(self, fence, admission).await
    }
    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32> {
        WriteStore::abandon_plans(self, fence, planner_step).await
    }
    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun> {
        WriteStore::record_command_run(self, new).await
    }
    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()> {
        WriteStore::promote_step(self, step, at).await
    }
    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::pass_step(self, fence, step, note, at).await
    }
    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome> {
        WriteStore::park_step(self, fence, step).await
    }
    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()> {
        WriteStore::finish_run(self, run, to, failure, at).await
    }
    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>> {
        WriteStore::integrations(self, run).await
    }
    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>> {
        WriteStore::take_integrations(self, box_id, owner, ttl, run).await
    }
    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool> {
        WriteStore::settle_integration(self, run, repo, owner, outcome).await
    }
    async fn retry_landing(&self, run: RunId) -> Result<usize> {
        WriteStore::retry_landing(self, run).await
    }
    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> Result<()> {
        WriteStore::upsert_repo_box_path(self, path).await
    }
    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool> {
        WriteStore::record_prepared(self, fence, row).await
    }
    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>> {
        WriteStore::run_collects(self, run).await
    }
    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize> {
        WriteStore::await_collect(self, fence, run).await
    }
    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect> {
        WriteStore::request_collect(self, run, consents, user, at).await
    }
    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        WriteStore::settle_collect(self, fence, run, repo, outcome, at).await
    }
    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        WriteStore::close_out_accepted(self, item, accept, summary, commits).await
    }
    async fn add_note(&self, note: NewNote) -> Result<Note> {
        WriteStore::add_note(self, note).await
    }
    async fn write_document(&self, new: NewDocument) -> Result<Document> {
        WriteStore::write_document(self, new).await
    }
    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest> {
        WriteStore::request_cancel(self, run, user, box_id).await
    }
    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>> {
        WriteStore::pending_commands(self, owner, box_id).await
    }
    async fn pending_stops(&self, owner: Uuid) -> Result<Vec<PendingStop>> {
        WriteStore::pending_stops(self, owner).await
    }
    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool> {
        WriteStore::resolve_command(self, id, to, resolution).await
    }
    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document> {
        WriteStore::write_step_document(self, fence, new).await
    }
    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note> {
        WriteStore::add_step_note(self, fence, note).await
    }
    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite> {
        WriteStore::write_run_memory(self, fence, step, new).await
    }
    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        WriteStore::flag_memory_suspect(self, id, expected_version, reason, box_id, at).await
    }
    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        WriteStore::auto_retire_memory(self, id, expected_version, period, box_id, at).await
    }
    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate> {
        WriteStore::revalidate_memory_entry(self, fence, step, id, expected_version, answer).await
    }
    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink> {
        WriteStore::propose_link(self, fence, link).await
    }
    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink> {
        WriteStore::withdraw_link(self, fence, link).await
    }
    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink> {
        WriteStore::propose_document_link(self, fence, link).await
    }
    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink> {
        WriteStore::withdraw_document_link(self, fence, link).await
    }
    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>> {
        WriteStore::item_by_key(self, project, key).await
    }
    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool> {
        WriteStore::lease_holds(self, run, fence).await
    }
    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun> {
        WriteStore::enqueue_command(self, new).await
    }
    async fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        WriteStore::claim_command(self, id, claimant, limit).await
    }
    async fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> Result<bool> {
        WriteStore::beat_command(self, id, claimant).await
    }
    async fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        WriteStore::finish_command(self, id, claimant, status, exit_code, output).await
    }
    async fn cancel_command(&self, id: CommandRunId) -> Result<bool> {
        WriteStore::cancel_command(self, id).await
    }
    async fn put_command_log(&self, log: CommandLog) -> Result<()> {
        WriteStore::put_command_log(self, log).await
    }
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>> {
        WriteStore::command_log_of_run(self, run, id).await
    }
    async fn run_batch_spend(&self, run: RunId) -> Result<Option<(BatchId, Option<i64>)>> {
        MemStore::run_batch_spend(self, run).await
    }
    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        ReadStore::scope_project(self, workspace).await
    }
    async fn target_binding(&self, id: TargetId) -> Result<Option<TargetBinding>> {
        let target = match ReadStore::target(self, id).await {
            Ok(target) => target,
            // MOD-130 M2 R1 L5: only the target's own absence is `None`; any other error is
            // the caller's.
            Err(StoreError::NotFound {
                entity: "target", ..
            }) => return Ok(None),
            Err(err) => return Err(err),
        };
        let bound = match target.box_id {
            Some(id) => MemStore::box_row(self, id).await?,
            None => None,
        };
        let host = match bound.as_ref().and_then(|row| row.parent_box_id) {
            Some(parent) => MemStore::box_row(self, parent).await?,
            None => bound.clone(),
        };
        Ok(Some(TargetBinding {
            target,
            bound,
            host,
        }))
    }
    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        MemStore::box_row(self, id).await
    }
    async fn local_target(&self, box_id: BoxId) -> Result<Option<crate::model::Target>> {
        let targets = ReadStore::targets(self).await?;
        // MOD-47 M3 (D6): an enrolled box's pick runs on its enrolled target, found first.
        let enrolled = targets.iter().find(|target| {
            target.kind == crate::model::TargetKind::Enrolled
                && target.box_id == Some(box_id)
                && target.retired_at.is_none()
        });
        Ok(enrolled
            .or_else(|| {
                targets.iter().find(|target| {
                    target.kind == crate::model::TargetKind::Local && target.box_id == Some(box_id)
                })
            })
            .cloned())
    }
    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        MemStore::repo_paths(self, box_id).await
    }
    async fn create_command(&self, new: NewCommand) -> Result<crate::model::Command> {
        WriteStore::create_command(self, new).await
    }
    async fn create_env_preset(&self, new: NewEnvPreset) -> Result<EnvPreset> {
        WriteStore::create_env_preset(self, new).await
    }
    async fn create_mcp_server(&self, new: NewMcpServer) -> Result<McpServer> {
        WriteStore::create_mcp_server(self, new).await
    }
    async fn create_skill(&self, new: NewSkill) -> Result<(Skill, SkillVersion)> {
        WriteStore::create_skill(self, new).await
    }
    async fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> Result<ReadReach> {
        MemStore::read_reach(self, home, workspace).await
    }
    async fn item_text_matches(&self, projects: &[ProjectId], needle: &str) -> Result<Vec<ItemId>> {
        MemStore::item_text_matches(self, projects, needle).await
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    //! Compile-first pins (MOD-41 T3). This module sees both trait families through `super::*`,
    //! so it calls no method on a concrete store: only the generic `probe` does (E0034, plan D5).

    use super::*;

    /// Compiles only when `S` is a [`RecorderStore`].
    fn is_recorder<S: RecorderStore>() {}

    /// Compiles only when `S` is a [`WorkerStore`].
    fn is_worker<S: WorkerStore>() {}

    /// Compiles only when `S` is a [`RelayStore`] (MOD-42 plan D2).
    fn is_relay<S: RelayStore>() {}

    #[test]
    fn worker_store_is_object_of_the_engines_calls() {
        is_recorder::<MemStore>();
        is_relay::<MemStore>();
        is_worker::<MemStore>();
        assert_host::<MemStore>();
    }

    fn assert_host<H: WorkerHost + BoxHeartbeat>() {}

    fn assert_serde<T: serde::Serialize + serde::de::DeserializeOwned>() {}

    #[test]
    fn worker_and_host_dtos_derive_serde() {
        use crate::model::link::{
            DocumentLink, ItemLink, LinkGraph, ProposeDocumentLink, ProposeLink,
            WithdrawDocumentLink, WithdrawLink,
        };
        use crate::model::relay::RelayView;
        use crate::model::{
            AcceptDraft, AcceptRequirementDraft, AcceptedDraft, AcceptedRequirementDraft,
            CitationProposal, CloseOutFollowUps, CloseOutWritten, Command, Component, Draft,
            Executor, NewCitationProposal, NewComponent, NewDraft, NewMemoryPin,
            NewRequirementDraft, NewStatusRequest, ProjectUse, StatusRequest,
            StoredRequirementDraft, Target, WaitingDraft, WaitingStatusRequest,
            WorkspaceComponents,
        };

        assert_serde::<StepFence>();
        assert_serde::<ParkOutcome>();
        let fence = StepFence::Lease(Uuid::nil());
        let fence_json = serde_json::to_string(&fence).expect("serialize fence");
        assert_eq!(
            serde_json::from_str::<StepFence>(&fence_json).expect("deserialize fence"),
            fence
        );
        let park = ParkOutcome::Parked;
        let park_json = serde_json::to_string(&park).expect("serialize park");
        assert_eq!(
            serde_json::from_str::<ParkOutcome>(&park_json).expect("deserialize park"),
            park
        );

        assert_serde::<Executor>();
        for exec in [
            Executor::Tui,
            Executor::Worker,
            Executor::Other("custom".to_owned()),
        ] {
            let json = serde_json::to_string(&exec).expect("serialize executor");
            assert_eq!(
                serde_json::from_str::<Executor>(&json).expect("deserialize executor"),
                exec
            );
        }
        assert_serde::<BoxInfo>();
        assert_serde::<BoxProfile>();
        assert_serde::<BoxRow>();
        assert_serde::<AgentBox>();
        assert_serde::<AgentSummary>();
        assert_serde::<WorkspaceSummary>();
        assert_serde::<WorkspaceStop>();
        assert_serde::<WorkspaceBoxPath>();
        assert_serde::<RepoBoxPath>();
        assert_serde::<ResolvedGraph>();
        assert_serde::<PhaseAgent>();
        assert_serde::<PromptTemplate>();
        assert_serde::<ResolveScope>();
        assert_serde::<BoundSkill>();
        assert_serde::<BoundMcp>();
        assert_serde::<BoundCommand>();
        assert_serde::<BoundEnvPreset>();
        assert_serde::<QueueEntry>();
        assert_serde::<QueueBatch>();
        assert_serde::<ItemFilter>();
        assert_serde::<ItemSummary>();
        assert_serde::<Item>();
        assert_serde::<DocumentHead>();
        assert_serde::<Document>();
        assert_serde::<NewDocument>();
        assert_serde::<RunSummary>();
        assert_serde::<LatestGraphRun>();
        assert_serde::<SessionEvent>();
        assert_serde::<UpstreamEntry>();
        assert_serde::<PromptScope>();
        assert_serde::<Project>();
        assert_serde::<Run>();
        assert_serde::<NewRun>();
        assert_serde::<RunStep>();
        assert_serde::<NewRunStep>();
        assert_serde::<RunStepTree>();
        assert_serde::<RunStepCommit>();
        assert_serde::<ResolvedInput>();
        assert_serde::<Note>();
        assert_serde::<NewNote>();
        assert_serde::<MemoryState>();
        assert_serde::<MemoryEntry>();
        assert_serde::<NewMemoryPin>();
        // `NewRunMemory` and `MemoryRevalidation` hold `MemorySubject`/`MemoryBody`/`SuspectNote`
        // which intentionally have no serde (checked on the way in); `htui-server::rpc::types`
        // transports wire equivalents and re-validates on decode.
        assert_serde::<RunMemoryWrite>();
        assert_serde::<SuspectReason>();
        assert_serde::<MemoryUpdate>();
        assert_serde::<RunPlan>();
        assert_serde::<NewRunPlan>();
        assert_serde::<PlanAdmission>();
        assert_serde::<RequirementRevision>();
        assert_serde::<LinkGraph>();
        assert_serde::<ProposeLink>();
        assert_serde::<WithdrawLink>();
        assert_serde::<ItemLink>();
        assert_serde::<ProposeDocumentLink>();
        assert_serde::<WithdrawDocumentLink>();
        assert_serde::<DocumentLink>();
        assert_serde::<ItemCitation>();
        assert_serde::<RequirementFilter>();
        assert_serde::<Requirement>();
        assert_serde::<CoverageRow>();
        assert_serde::<OwnerDocument>();
        assert_serde::<RequirementArea>();
        assert_serde::<CloseOutChecklist>();
        assert_serde::<CloseOutAccept>();
        assert_serde::<CloseOutFollowUps>();
        assert_serde::<CloseOutWritten>();
        assert_serde::<Repo>();
        assert_serde::<ItemKind>();
        assert_serde::<StepGraphPhase>();
        assert_serde::<CommandRun>();
        assert_serde::<NewCommandRun>();
        assert_serde::<CommandRunStatus>();
        assert_serde::<CommandLog>();
        assert_serde::<StoredCommandLog>();
        assert_serde::<RelayView>();
        assert_serde::<OpenPermission>();
        assert_serde::<StepPermission>();
        assert_serde::<PermissionChoice>();
        assert_serde::<PermissionStatus>();
        assert_serde::<QueuedFollowUp>();
        assert_serde::<FollowUpSettle>();
        assert_serde::<SettleOutcome>();
        assert_serde::<CancelRequest>();
        assert_serde::<RunCommand>();
        assert_serde::<RunCommandStatus>();
        assert_serde::<PendingStop>();
        assert_serde::<Claim>();
        assert_serde::<Target>();
        assert_serde::<TargetBinding>();
        assert_serde::<CoordinatorRunSpec>();
        assert_serde::<TurnLease>();
        assert_serde::<TurnStart>();
        assert_serde::<ChecklistDue>();
        assert_serde::<CoordinatorTurn>();
        assert_serde::<RelayedTurn>();
        assert_serde::<CoordinatorGroup>();
        assert_serde::<StepOpening>();
        assert_serde::<StepOutcome>();
        assert_serde::<GateOutcome>();
        assert_serde::<Integration>();
        assert_serde::<LandOutcome>();
        assert_serde::<NewRunCollect>();
        assert_serde::<RunCollect>();
        assert_serde::<CollectConsent>();
        assert_serde::<RequestCollect>();
        assert_serde::<CollectSettle>();
        assert_serde::<NewCommand>();
        assert_serde::<Command>();
        assert_serde::<NewEnvPreset>();
        assert_serde::<EnvPreset>();
        assert_serde::<NewMcpServer>();
        assert_serde::<McpServer>();
        assert_serde::<NewSkill>();
        assert_serde::<Skill>();
        assert_serde::<SkillVersion>();
        assert_serde::<ReadReach>();
        assert_serde::<WorkspaceComponents>();
        assert_serde::<NewComponent>();
        assert_serde::<Component>();
        assert_serde::<ProjectUse>();
        assert_serde::<NewDraft>();
        assert_serde::<Draft>();
        assert_serde::<WaitingDraft>();
        assert_serde::<AcceptDraft>();
        assert_serde::<AcceptedDraft>();
        assert_serde::<NewCitationProposal>();
        assert_serde::<CitationProposal>();
        assert_serde::<NewRequirementDraft>();
        assert_serde::<StoredRequirementDraft>();
        assert_serde::<AcceptRequirementDraft>();
        assert_serde::<AcceptedRequirementDraft>();
        assert_serde::<NewStatusRequest>();
        assert_serde::<StatusRequest>();
        assert_serde::<WaitingStatusRequest>();
    }

    /// A generic worker-store future, as the supervisor will spawn one (plan P-4).
    async fn probe<S: WorkerStore + Clone + 'static>(s: S) -> Result<Option<Run>> {
        s.run(RunId::new()).await
    }

    #[tokio::test]
    async fn a_mem_store_worker_future_spawns() {
        let answer = tokio::spawn(probe(MemStore::demo()))
            .await
            .expect("the probe task does not panic");
        assert!(
            matches!(answer, Ok(None)),
            "a run id no row has reads as `None`, got {answer:?}"
        );
    }
}
