//! `htui_core::store`'s MOD-41 worker traits for the server-side stores (plan D4, D5).
//!
//! `RecorderStore`, `RelayStore` (MOD-42) and `WorkerStore` for [`PgStore`] and [`Writer`],
//! `WorkerHost` for [`PgStore`] (the headless worker's host) and [`Backend`] (the TUI's). Every
//! body forwards by path (UFCS) to the [`ReadStore`]/[`WriteStore`] method or the inherent read of
//! the same name, and the traits are named by path, never imported (plan D5: a receiver that sees
//! both families is E0034).
//! Nothing here is `pub`: the impls are the whole content.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use htui_core::model::LatestGraphRun;
use htui_core::model::link::{
    DocumentLink, ItemLink, LinkGraph, ProposeDocumentLink, ProposeLink, WithdrawDocumentLink,
    WithdrawLink,
};
use htui_core::model::{
    AgentBox, AgentId, AgentSummary, BatchId, BoundCommand, BoundEnvPreset, BoundMcp, BoundSkill,
    BoxId, BoxInfo, BoxProfile, BoxRow, CancelRequest, Claim, CommandRun, Document, DocumentHead,
    DocumentId, FollowUpSettle, GateOutcome, Item, ItemId, ItemKind, ItemSummary, MemoryEntry,
    MemoryState, NewCommandRun, NewDocument, NewNote, NewRun, NewRunMemory, NewRunStep, Note,
    OpenPermission, PendingStop, PermissionChoice, PermissionId, PermissionStatus, PhaseAgent,
    PhaseId, Project, ProjectId, PromptScope, PromptTemplate, QueueBatch, QueueEntry,
    QueuedFollowUp, RelaySessionId, Repo, RepoBoxPath, RepoId, ResolveScope, ResolvedGraph,
    ResolvedInput, Run, RunCommand, RunCommandId, RunCommandStatus, RunId, RunMemoryWrite,
    RunStatus, RunStep, RunStepCommit, RunStepTree, RunSummary, Scope, SessionEvent, SettleOutcome,
    Status, StepGraphId, StepGraphPhase, StepId, StepOpening, StepOutcome, StepPermission,
    StepStatus, UpstreamEntry, UserId, WorkspaceBoxPath, WorkspaceId, WorkspaceStop,
    WorkspaceSummary,
};
use htui_core::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorRunSpec, CoordinatorTurn, RelayedTurn, TurnLease,
    TurnStart,
};
use htui_core::model::{CloseOutAccept, CloseOutChecklist};
use htui_core::model::{CollectConsent, CollectSettle, NewRunCollect, RequestCollect, RunCollect};
use htui_core::model::{
    CoverageRow, OwnerDocument, Requirement, RequirementArea, RequirementFilter, RequirementId,
};
use htui_core::model::{Integration, LandOutcome, TargetBinding, TargetId};
use htui_core::model::{
    ItemCitation, ItemFilter, MemoryEntryId, MemoryRevalidation, MemoryUpdate, ReadReach,
    RequirementRevision, SuspectReason,
};
use htui_core::store::{ParkOutcome, ReadStore, Result, StepFence, StoreError, WriteStore};
use serde_json::Value;
use uuid::Uuid;

use crate::backend::Backend;
use crate::pg::PgStore;
use crate::writer::Writer;
use htui_core::model::Executor;

impl htui_core::store::RecorderStore for PgStore {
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
}

impl htui_core::store::RelayStore for PgStore {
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

impl htui_core::store::WorkerStore for PgStore {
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
        self.latest_graph_runs_impl(items).await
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
    async fn run_plans(&self, run: RunId) -> Result<Vec<htui_core::model::RunPlan>> {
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
    async fn relay_view(&self, item: ItemId) -> Result<htui_core::model::RelayView> {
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
    async fn box_target(&self, box_id: BoxId) -> Result<htui_core::model::Target> {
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
    async fn insert_run_plan(
        &self,
        fence: StepFence,
        plan: htui_core::model::NewRunPlan,
    ) -> Result<htui_core::model::RunPlan> {
        WriteStore::insert_run_plan(self, fence, plan).await
    }
    async fn admit_plan(
        &self,
        fence: StepFence,
        admission: htui_core::model::PlanAdmission,
    ) -> Result<htui_core::model::RunPlan> {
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
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        WriteStore::claim_command(self, id, claimant, limit).await
    }
    async fn beat_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
    ) -> Result<bool> {
        WriteStore::beat_command(self, id, claimant).await
    }
    async fn finish_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        status: htui_core::model::CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        WriteStore::finish_command(self, id, claimant, status, exit_code, output).await
    }
    async fn cancel_command(&self, id: htui_core::model::CommandRunId) -> Result<bool> {
        WriteStore::cancel_command(self, id).await
    }
    async fn put_command_log(&self, log: htui_core::model::CommandLog) -> Result<()> {
        WriteStore::put_command_log(self, log).await
    }
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<htui_core::model::CommandRunId>,
    ) -> Result<Option<htui_core::model::StoredCommandLog>> {
        WriteStore::command_log_of_run(self, run, id).await
    }
    async fn run_batch_spend(&self, run: RunId) -> Result<Option<(BatchId, Option<i64>)>> {
        PgStore::run_batch_spend(self, run).await
    }
    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        ReadStore::scope_project(self, workspace).await
    }
    /// MOD-130 M2 P4: [`ReadStore::target`]'s one statement, then [`PgStore::box_row`] for the
    /// bound box and, for a container, its parent machine. No locks: `create_run` reads the
    /// target `FOR SHARE` itself (P8).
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
            Some(id) => PgStore::box_row(self, id).await?,
            None => None,
        };
        let host = match bound.as_ref().and_then(|row| row.parent_box_id) {
            Some(parent) => PgStore::box_row(self, parent).await?,
            None => bound.clone(),
        };
        Ok(Some(TargetBinding {
            target,
            bound,
            host,
        }))
    }
    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        PgStore::box_row(self, id).await
    }
    async fn local_target(&self, box_id: BoxId) -> Result<Option<htui_core::model::Target>> {
        let targets = ReadStore::targets(self).await?;
        // MOD-47 M3 (D6): an enrolled box's pick runs on its enrolled target, found first.
        let enrolled = targets.iter().find(|target| {
            target.kind == htui_core::model::TargetKind::Enrolled
                && target.box_id == Some(box_id)
                && target.retired_at.is_none()
        });
        Ok(enrolled
            .or_else(|| {
                targets.iter().find(|target| {
                    target.kind == htui_core::model::TargetKind::Local
                        && target.box_id == Some(box_id)
                })
            })
            .cloned())
    }
    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        PgStore::repo_paths(self, box_id).await
    }
    async fn create_command(
        &self,
        new: htui_core::model::NewCommand,
    ) -> Result<htui_core::model::Command> {
        WriteStore::create_command(self, new).await
    }
    async fn create_env_preset(
        &self,
        new: htui_core::model::NewEnvPreset,
    ) -> Result<htui_core::model::EnvPreset> {
        WriteStore::create_env_preset(self, new).await
    }
    async fn create_mcp_server(
        &self,
        new: htui_core::model::NewMcpServer,
    ) -> Result<htui_core::model::McpServer> {
        WriteStore::create_mcp_server(self, new).await
    }
    async fn create_skill(
        &self,
        new: htui_core::model::NewSkill,
    ) -> Result<(htui_core::model::Skill, htui_core::model::SkillVersion)> {
        WriteStore::create_skill(self, new).await
    }
    async fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> Result<ReadReach> {
        PgStore::read_reach(self, home, workspace).await
    }
    async fn item_text_matches(&self, projects: &[ProjectId], needle: &str) -> Result<Vec<ItemId>> {
        PgStore::item_text_matches(self, projects, needle).await
    }
}

impl htui_core::store::RecorderStore for Writer {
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
}

/// MOD-122 M2 (blueprint F9): the Settings › Boxes level row writes through `backend.writer()`,
/// which is `Memory` under every `SectionBench` and Harness test, so the trait forwards per arm.
impl htui_core::store::WorkerLogStore for Writer {
    async fn append_worker_logs(
        &self,
        box_id: BoxId,
        lines: &[htui_core::model::NewWorkerLog],
    ) -> Result<u64> {
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerLogStore::append_worker_logs(store, box_id, lines).await
            }
            Self::Online(pg) => {
                htui_core::store::WorkerLogStore::append_worker_logs(pg, box_id, lines).await
            }
        }
    }
    async fn worker_logs(
        &self,
        after: Option<i64>,
        limit: u32,
    ) -> Result<Vec<htui_core::model::WorkerLogLine>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerLogStore::worker_logs(store, after, limit).await
            }
            Self::Online(pg) => {
                htui_core::store::WorkerLogStore::worker_logs(pg, after, limit).await
            }
        }
    }
    async fn prune_worker_logs(&self, older_than: DateTime<Utc>, per_box_cap: u32) -> Result<u64> {
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerLogStore::prune_worker_logs(store, older_than, per_box_cap)
                    .await
            }
            Self::Online(pg) => {
                htui_core::store::WorkerLogStore::prune_worker_logs(pg, older_than, per_box_cap)
                    .await
            }
        }
    }
    async fn set_box_log_level(
        &self,
        box_id: BoxId,
        level: Option<htui_core::model::LogShipLevel>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerLogStore::set_box_log_level(store, box_id, level).await
            }
            Self::Online(pg) => {
                htui_core::store::WorkerLogStore::set_box_log_level(pg, box_id, level).await
            }
        }
    }
}

/// MOD-122 M3 (plan D1, blueprint F6): T3's retention sweep runs through `backend.writer()`,
/// which is `Memory` under every `SectionBench` and Harness test, so the trait forwards per arm.
impl htui_core::store::ActivityStore for Writer {
    async fn activity(
        &self,
        after: Option<i64>,
        limit: u32,
    ) -> Result<htui_core::model::ActivityPage> {
        match self {
            Self::Memory(store) => {
                htui_core::store::ActivityStore::activity(store, after, limit).await
            }
            Self::Online(pg) => htui_core::store::ActivityStore::activity(pg, after, limit).await,
        }
    }
    async fn prune_activity(&self, older_than: DateTime<Utc>, per_user_cap: u32) -> Result<u64> {
        match self {
            Self::Memory(store) => {
                htui_core::store::ActivityStore::prune_activity(store, older_than, per_user_cap)
                    .await
            }
            Self::Online(pg) => {
                htui_core::store::ActivityStore::prune_activity(pg, older_than, per_user_cap).await
            }
        }
    }
}

impl htui_core::store::RelayStore for Writer {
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

impl htui_core::store::WorkerStore for Writer {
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
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerStore::latest_graph_runs(store, items).await
            }
            Self::Online(pg) => htui_core::store::WorkerStore::latest_graph_runs(pg, items).await,
        }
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
    async fn run_plans(&self, run: RunId) -> Result<Vec<htui_core::model::RunPlan>> {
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
    async fn relay_view(&self, item: ItemId) -> Result<htui_core::model::RelayView> {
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
    async fn box_target(&self, box_id: BoxId) -> Result<htui_core::model::Target> {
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
    async fn insert_run_plan(
        &self,
        fence: StepFence,
        plan: htui_core::model::NewRunPlan,
    ) -> Result<htui_core::model::RunPlan> {
        WriteStore::insert_run_plan(self, fence, plan).await
    }
    async fn admit_plan(
        &self,
        fence: StepFence,
        admission: htui_core::model::PlanAdmission,
    ) -> Result<htui_core::model::RunPlan> {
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
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        WriteStore::claim_command(self, id, claimant, limit).await
    }
    async fn beat_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
    ) -> Result<bool> {
        WriteStore::beat_command(self, id, claimant).await
    }
    async fn finish_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        status: htui_core::model::CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        WriteStore::finish_command(self, id, claimant, status, exit_code, output).await
    }
    async fn cancel_command(&self, id: htui_core::model::CommandRunId) -> Result<bool> {
        WriteStore::cancel_command(self, id).await
    }
    async fn put_command_log(&self, log: htui_core::model::CommandLog) -> Result<()> {
        WriteStore::put_command_log(self, log).await
    }
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<htui_core::model::CommandRunId>,
    ) -> Result<Option<htui_core::model::StoredCommandLog>> {
        WriteStore::command_log_of_run(self, run, id).await
    }
    async fn run_batch_spend(&self, run: RunId) -> Result<Option<(BatchId, Option<i64>)>> {
        match self {
            Self::Memory(store) => store.run_batch_spend(run).await,
            Self::Online(pg) => pg.run_batch_spend(run).await,
        }
    }
    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        ReadStore::scope_project(self, workspace).await
    }
    async fn target_binding(&self, id: TargetId) -> Result<Option<TargetBinding>> {
        match self {
            Self::Memory(store) => htui_core::store::WorkerStore::target_binding(store, id).await,
            Self::Online(pg) => htui_core::store::WorkerStore::target_binding(pg, id).await,
        }
    }
    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        match self {
            Self::Memory(store) => htui_core::store::MemStore::box_row(store, id).await,
            Self::Online(pg) => PgStore::box_row(pg, id).await,
        }
    }
    async fn local_target(&self, box_id: BoxId) -> Result<Option<htui_core::model::Target>> {
        match self {
            Self::Memory(store) => htui_core::store::WorkerStore::local_target(store, box_id).await,
            Self::Online(pg) => htui_core::store::WorkerStore::local_target(pg, box_id).await,
        }
    }
    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        match self {
            Self::Memory(store) => htui_core::store::MemStore::repo_paths(store, box_id).await,
            Self::Online(pg) => PgStore::repo_paths(pg, box_id).await,
        }
    }
    async fn create_command(
        &self,
        new: htui_core::model::NewCommand,
    ) -> Result<htui_core::model::Command> {
        WriteStore::create_command(self, new).await
    }
    async fn create_env_preset(
        &self,
        new: htui_core::model::NewEnvPreset,
    ) -> Result<htui_core::model::EnvPreset> {
        WriteStore::create_env_preset(self, new).await
    }
    async fn create_mcp_server(
        &self,
        new: htui_core::model::NewMcpServer,
    ) -> Result<htui_core::model::McpServer> {
        WriteStore::create_mcp_server(self, new).await
    }
    async fn create_skill(
        &self,
        new: htui_core::model::NewSkill,
    ) -> Result<(htui_core::model::Skill, htui_core::model::SkillVersion)> {
        WriteStore::create_skill(self, new).await
    }
    async fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> Result<ReadReach> {
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerStore::read_reach(store, home, workspace).await
            }
            Self::Online(pg) => {
                htui_core::store::WorkerStore::read_reach(pg, home, workspace).await
            }
        }
    }
    async fn item_text_matches(&self, projects: &[ProjectId], needle: &str) -> Result<Vec<ItemId>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::WorkerStore::item_text_matches(store, projects, needle).await
            }
            Self::Online(pg) => {
                htui_core::store::WorkerStore::item_text_matches(pg, projects, needle).await
            }
        }
    }
}

impl htui_core::store::WorkerHost for PgStore {
    type Store = PgStore;

    fn writer(&self) -> Option<PgStore> {
        Some(self.clone())
    }
    fn collect_bundles(&self) -> Option<std::sync::Arc<dyn htui_core::store::CollectBundleAccess>> {
        Some(std::sync::Arc::new(self.clone()))
    }
    async fn box_info(&self) -> Result<Option<BoxInfo>> {
        PgStore::box_info(self).await
    }
    async fn this_user(&self) -> Result<UserId> {
        Ok(PgStore::this_user(self))
    }
    async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        PgStore::app_settings(self).await
    }
    async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        PgStore::box_profile(self, id).await
    }
    async fn agents(&self) -> Result<Vec<AgentSummary>> {
        PgStore::agents(self).await
    }
    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        PgStore::box_row(self, id).await
    }
    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        PgStore::repo_paths(self, box_id).await
    }
    async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        PgStore::workspaces(self).await
    }
    async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        PgStore::active_runs_on_box(self, box_id).await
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
    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        ReadStore::run(self, id).await
    }
    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        ReadStore::run_steps(self, run).await
    }
    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        PgStore::resolve_graph(self, item).await
    }

    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        PgStore::resolve_graph_by_id(self, graph).await
    }
    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        PgStore::phase_agents(self, phase).await
    }
    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        PgStore::prompt_template(self, project, name, version).await
    }
    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        PgStore::agent_boxes(self, box_id).await
    }
    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        PgStore::bound_skills(self, scope).await
    }
    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        PgStore::bound_mcp_servers(self, scope).await
    }
    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        PgStore::bound_commands(self, scope).await
    }
    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        PgStore::bound_env_presets(self, scope).await
    }
    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        PgStore::missing_tags(self, item, box_id).await
    }
    async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        PgStore::queued_runs_on_box(self, box_id).await
    }

    async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        PgStore::ready_items(self, scope, box_id).await
    }
    async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        PgStore::running_runs_on_box(self, box_id).await
    }
    async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        PgStore::queue_entries(self, box_id).await
    }
    async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        PgStore::open_batch_of(self, box_id).await
    }
    async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        PgStore::batch_cancelled_items(self, batch).await
    }
    async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        PgStore::prune_finished_entries(self, box_id).await
    }
    async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        PgStore::close_drained_batch(self, batch, seen, at).await
    }
    async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        PgStore::batch_spend(self, batch).await
    }
    async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        PgStore::project_settings(self, project).await
    }
}

impl htui_core::store::BoxHeartbeat for PgStore {
    fn box_id(&self) -> BoxId {
        self.this_box()
    }

    async fn touch_box(&self, role: &Executor) -> Result<bool> {
        PgStore::touch_box(self, self.this_box(), role).await
    }
}

impl htui_core::store::WorkerHost for Backend {
    type Store = Writer;

    fn writer(&self) -> Option<Writer> {
        Backend::writer(self)
    }
    fn collect_bundles(&self) -> Option<std::sync::Arc<dyn htui_core::store::CollectBundleAccess>> {
        match Backend::writer(self)? {
            Writer::Memory(store) => Some(std::sync::Arc::new(store)),
            Writer::Online(pg) => Some(std::sync::Arc::new(pg)),
        }
    }
    async fn box_info(&self) -> Result<Option<BoxInfo>> {
        Backend::box_info(self).await
    }
    async fn this_user(&self) -> Result<UserId> {
        Backend::this_user(self).await
    }
    async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        Backend::app_settings(self).await
    }
    async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        Backend::box_profile(self, id).await
    }
    async fn agents(&self) -> Result<Vec<AgentSummary>> {
        Backend::agents(self).await
    }
    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        Backend::box_row(self, id).await
    }
    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        Backend::repo_paths(self, box_id).await
    }
    async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        Backend::workspaces(self).await
    }
    async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        Backend::active_runs_on_box(self, box_id).await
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
    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        ReadStore::run(self, id).await
    }
    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        ReadStore::run_steps(self, run).await
    }
    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        Backend::resolve_graph(self, item).await
    }

    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        Backend::resolve_graph_by_id(self, graph).await
    }
    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        Backend::phase_agents(self, phase).await
    }
    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        Backend::prompt_template(self, project, name, version).await
    }
    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        Backend::agent_boxes(self, box_id).await
    }
    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        Backend::bound_skills(self, scope).await
    }
    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        Backend::bound_mcp_servers(self, scope).await
    }
    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        Backend::bound_commands(self, scope).await
    }
    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        Backend::bound_env_presets(self, scope).await
    }
    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        Backend::missing_tags(self, item, box_id).await
    }
    async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        Backend::queued_runs_on_box(self, box_id).await
    }

    async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        Backend::ready_items(self, scope, box_id).await
    }
    async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        Backend::running_runs_on_box(self, box_id).await
    }
    async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        Backend::queue_entries(self, box_id).await
    }
    async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        Backend::open_batch_of(self, box_id).await
    }
    async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        Backend::batch_cancelled_items(self, batch).await
    }
    async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        Backend::prune_finished_entries(self, box_id).await
    }
    async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        Backend::close_drained_batch(self, batch, seen, at).await
    }
    async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        Backend::batch_spend(self, batch).await
    }
    async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        Backend::project_settings(self, project).await
    }
}

#[cfg(test)]
mod tests {
    //! Compile-first pins (MOD-41 T3, plan P-4 on the real types). The traits are named by path
    //! here too, and no method is called on a concrete store: only the generic `probe` calls one.

    use super::*;

    /// Compiles only when `S` is a worker store.
    fn is_worker<S: htui_core::store::WorkerStore>() {}

    /// Compiles only when `H` is a worker host.
    fn is_host<H: htui_core::store::WorkerHost>() {}

    #[test]
    fn pg_and_writer_are_worker_stores() {
        is_worker::<PgStore>();
        is_worker::<Writer>();
    }

    #[test]
    fn backend_and_pg_are_worker_hosts() {
        is_host::<Backend>();
        is_host::<PgStore>();
    }

    /// A generic worker-store future, as the supervisor will spawn one.
    async fn probe<S: htui_core::store::WorkerStore + Clone + 'static>(
        s: S,
    ) -> Result<Option<Run>> {
        s.run(RunId::new()).await
    }

    /// Never called: it only has to type-check, which needs `probe`'s future to be `Send`.
    fn spawnable<S: htui_core::store::WorkerStore + Clone + 'static>(s: S) {
        drop(tokio::spawn(probe(s)));
    }

    #[test]
    fn pg_and_writer_worker_futures_spawn() {
        let _: fn(PgStore) = spawnable;
        let _: fn(Writer) = spawnable;
    }
}
