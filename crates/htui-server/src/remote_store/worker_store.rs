//! `impl WorkerStore for RemoteWorkerStore` (MOD-47 M2).

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use htui_core::model::link::{ProposeLink, WithdrawLink};
use htui_core::model::relay::RelayView;
use htui_core::model::{
    BatchId, BoxId, BoxRow, CancelRequest, ChecklistDue, Claim, CloseOutAccept, CloseOutChecklist,
    CollectConsent, CollectSettle, Command, CommandLog, CommandRun, CommandRunId, CommandRunStatus,
    CoordinatorGroup, CoordinatorRunSpec, CoordinatorTurn, CoverageRow, Document, DocumentHead,
    DocumentId, DocumentLink, EnvPreset, GateOutcome, Integration, Item, ItemCitation, ItemFilter,
    ItemId, ItemKind, ItemLink, ItemSummary, LandOutcome, LinkGraph, McpServer, MemoryEntry,
    MemoryEntryId, MemoryRevalidation, MemoryState, MemoryUpdate, NewCommand, NewCommandRun,
    NewDocument, NewEnvPreset, NewMcpServer, NewNote, NewRun, NewRunCollect, NewRunMemory,
    NewRunPlan, NewRunStep, NewSkill, Note, OwnerDocument, PendingStop, PlanAdmission, Project,
    ProjectId, PromptScope, ProposeDocumentLink, ReadReach, RelayedTurn, Repo, RepoBoxPath, RepoId,
    Requirement, RequirementArea, RequirementFilter, RequirementId, RequirementRevision,
    ResolvedInput, Run, RunCollect, RunCommand, RunCommandId, RunCommandStatus, RunId,
    RunMemoryWrite, RunPlan, RunStatus, RunStep, RunStepCommit, RunStepTree, RunSummary, Scope,
    SessionEvent, Skill, SkillVersion, Status, StepGraphId, StepGraphPhase, StepId, StepOpening,
    StepOutcome, StepStatus, StoredCommandLog, SuspectReason, Target, TargetBinding, TargetId,
    TurnLease, TurnStart, UpstreamEntry, UserId, WithdrawDocumentLink, WorkspaceBoxPath,
    WorkspaceId, WorkspaceStop,
};
use htui_core::store::{ParkOutcome, Result, StepFence, WorkerStore};
use serde_json::Value;
use uuid::Uuid;

use super::RemoteWorkerStore;
use crate::rpc::{WireMemoryRevalidation, WireNewRunMemory, WorkerRpc};

fn timedelta_ms(d: TimeDelta) -> i64 {
    d.num_milliseconds()
}

impl WorkerStore for RemoteWorkerStore {
    fn server_id(&self) -> &str {
        self.inner.server_id()
    }

    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>> {
        self.inner
            .call(WorkerRpc::Items {
                scope: scope.clone(),
                filter: filter.clone(),
            })
            .await
    }

    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        self.inner.call(WorkerRpc::Item { id }).await
    }

    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        self.inner.call(WorkerRpc::Documents { id }).await
    }

    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        self.inner.call(WorkerRpc::Runs { id }).await
    }

    async fn latest_graph_runs(
        &self,
        items: &[ItemId],
    ) -> Result<Vec<htui_core::model::LatestGraphRun>> {
        self.inner
            .call(WorkerRpc::LatestGraphRuns {
                items: items.to_vec(),
            })
            .await
    }

    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        self.inner.call(WorkerRpc::StepEvents { step }).await
    }

    async fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        self.inner.call(WorkerRpc::Document { id }).await
    }

    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>> {
        self.inner
            .call(WorkerRpc::DocumentsOfKinds {
                item,
                kinds: kinds.to_vec(),
            })
            .await
    }

    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        self.inner
            .call(WorkerRpc::UpstreamSummaries {
                id,
                hops,
                scope: scope.clone(),
            })
            .await
    }

    async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        self.inner.call(WorkerRpc::Project { id }).await
    }

    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        self.inner.call(WorkerRpc::Run { id }).await
    }

    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        self.inner.call(WorkerRpc::RunSteps { run }).await
    }

    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        self.inner.call(WorkerRpc::StepTrees { step }).await
    }

    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        self.inner.call(WorkerRpc::StepCommits { step }).await
    }

    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        self.inner
            .call(WorkerRpc::ResolveInputs {
                item,
                run,
                kinds: kinds.to_vec(),
            })
            .await
    }

    async fn notes(&self, id: ItemId) -> Result<Vec<Note>> {
        self.inner.call(WorkerRpc::Notes { id }).await
    }

    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        self.inner
            .call(WorkerRpc::MemoryEntries { project, states })
            .await
    }

    async fn run_plans(&self, run: RunId) -> Result<Vec<RunPlan>> {
        self.inner.call(WorkerRpc::RunPlans { run }).await
    }

    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        self.inner.call(WorkerRpc::Links { id, hops }).await
    }

    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        self.inner.call(WorkerRpc::ItemRequirements { item }).await
    }

    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        self.inner
            .call(WorkerRpc::Requirements {
                project,
                filter: filter.clone(),
            })
            .await
    }

    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>> {
        self.inner.call(WorkerRpc::Requirement { id }).await
    }

    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>> {
        self.inner
            .call(WorkerRpc::RequirementCoverage { requirement })
            .await
    }

    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>> {
        self.inner
            .call(WorkerRpc::RequirementRefinements { id })
            .await
    }

    async fn owner_documents(&self, project: ProjectId) -> Result<Vec<OwnerDocument>> {
        self.inner.call(WorkerRpc::OwnerDocuments { project }).await
    }

    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>> {
        self.inner
            .call(WorkerRpc::RequirementAreas { project })
            .await
    }

    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        self.inner
            .call(WorkerRpc::RequirementRevisions { id })
            .await
    }

    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist> {
        self.inner.call(WorkerRpc::CloseOutChecklist { item }).await
    }

    async fn repos(&self, project: ProjectId) -> Result<Vec<Repo>> {
        self.inner.call(WorkerRpc::Repos { project }).await
    }

    async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>> {
        self.inner
            .call(WorkerRpc::ReposWithArchived { project })
            .await
    }

    async fn repo_box_paths(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        self.inner.call(WorkerRpc::RepoBoxPaths { repo }).await
    }

    async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        self.inner.call(WorkerRpc::ItemKinds { project }).await
    }

    async fn phases(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        self.inner.call(WorkerRpc::Phases { graph }).await
    }

    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>> {
        self.inner.call(WorkerRpc::CommandRuns { step }).await
    }

    async fn relay_view(&self, item: ItemId) -> Result<RelayView> {
        self.inner.call(WorkerRpc::RelayView { item }).await
    }

    async fn workspace_stop(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceStop>> {
        self.inner
            .call(WorkerRpc::WorkspaceStop { workspace })
            .await
    }

    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>> {
        self.inner
            .call(WorkerRpc::RequirementVersions { ids: ids.to_vec() })
            .await
    }

    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>> {
        self.inner
            .call(WorkerRpc::WorkspaceBoxPaths { workspace })
            .await
    }

    async fn transition(&self, id: ItemId, from: Status, to: Status) -> Result<bool> {
        self.inner
            .call(WorkerRpc::Transition { id, from, to })
            .await
    }

    async fn block_if_idle(&self, note: NewNote) -> Result<bool> {
        self.inner.call(WorkerRpc::BlockIfIdle { note }).await
    }

    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::SetStepPrompt {
                fence,
                step,
                digest: digest.to_owned(),
                trim: trim.clone(),
            })
            .await
    }

    async fn create_run(&self, new: NewRun) -> Result<Run> {
        self.inner
            .call(WorkerRpc::CreateRun { new: Box::new(new) })
            .await
    }

    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        self.inner
            .call(WorkerRpc::ClaimRun {
                run,
                box_id,
                owner,
                at,
                ttl_ms: timedelta_ms(ttl),
            })
            .await
    }

    async fn box_target(&self, box_id: BoxId) -> Result<Target> {
        self.inner.call(WorkerRpc::BoxTarget { box_id }).await
    }

    async fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> Result<TurnStart> {
        self.inner
            .call(WorkerRpc::StartCoordinatorTurn {
                spec: spec.clone(),
                lease,
                checklist_of,
            })
            .await
    }

    async fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::FinishCoordinatorTurn {
                run,
                owner,
                status,
                failure: failure.map(str::to_owned),
            })
            .await
    }

    async fn reap_coordinator_turns(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<Vec<RunId>> {
        self.inner
            .call(WorkerRpc::ReapCoordinatorTurns { box_id, now })
            .await
    }

    async fn checklist_turns_due(&self, box_id: BoxId) -> Result<Vec<ChecklistDue>> {
        self.inner
            .call(WorkerRpc::ChecklistTurnsDue { box_id })
            .await
    }

    async fn last_coordinator_turn(&self, project: ProjectId) -> Result<Option<CoordinatorTurn>> {
        self.inner
            .call(WorkerRpc::LastCoordinatorTurn { project })
            .await
    }

    async fn relayed_turns(&self, project: ProjectId, limit: u8) -> Result<Vec<RelayedTurn>> {
        self.inner
            .call(WorkerRpc::RelayedTurns { project, limit })
            .await
    }

    async fn coordinator_groups(&self, workspace: WorkspaceId) -> Result<Vec<CoordinatorGroup>> {
        self.inner
            .call(WorkerRpc::CoordinatorGroups { workspace })
            .await
    }

    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> Result<bool> {
        // NEVER buffered: fails fast with StoreError::Unreachable while disconnected so
        // `htui_orch::recover::heartbeat` self-fences before TTL lapses.
        self.inner
            .call(WorkerRpc::RefreshLease {
                run,
                owner,
                ttl_ms: timedelta_ms(ttl),
            })
            .await
    }

    async fn adopt_runs(&self, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Vec<Run>> {
        self.inner
            .call(WorkerRpc::AdoptRuns {
                box_id,
                owner,
                ttl_ms: timedelta_ms(ttl),
            })
            .await
    }

    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::TakeLease {
                run,
                box_id,
                owner,
                ttl_ms: timedelta_ms(ttl),
            })
            .await
    }

    async fn release_lease(&self, run: RunId, owner: Uuid) -> Result<bool> {
        self.inner
            .call(WorkerRpc::ReleaseLease { run, owner })
            .await
    }

    async fn stop_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        self.inner.call(WorkerRpc::StopRun { run, owner }).await
    }

    async fn pending_resumes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        self.inner.call(WorkerRpc::PendingResumes { box_id }).await
    }

    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        self.inner.call(WorkerRpc::PendingCollects { box_id }).await
    }

    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::ResumeRun {
                run,
                box_id,
                owner,
                ttl_ms: timedelta_ms(ttl),
            })
            .await
    }

    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::CancelStoppedRun { run, box_id, at })
            .await
    }

    async fn item_children(&self, parent: ItemId) -> Result<Vec<ItemSummary>> {
        self.inner.call(WorkerRpc::ItemChildren { parent }).await
    }

    async fn child_runs(&self, parent: RunId) -> Result<Vec<Run>> {
        self.inner.call(WorkerRpc::ChildRuns { parent }).await
    }

    async fn wait_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        self.inner.call(WorkerRpc::WaitRun { run, owner }).await
    }

    async fn pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        self.inner.call(WorkerRpc::PendingWakes { box_id }).await
    }

    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        self.inner
            .call(WorkerRpc::WakeRun {
                run,
                box_id,
                owner,
                ttl_ms: timedelta_ms(ttl),
            })
            .await
    }

    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::CancelWaitingRun { run, box_id, at })
            .await
    }

    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::RecordOpening { step, opening })
            .await
    }

    async fn create_step(&self, new: NewRunStep) -> Result<RunStep> {
        self.inner.call(WorkerRpc::CreateStep { new }).await
    }

    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::TransitionRun { run, from, to, at })
            .await
    }

    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::TransitionStep { step, from, to, at })
            .await
    }

    async fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> Result<()> {
        self.inner.drain_buffered_events().await?;
        self.inner
            .call_unit(WorkerRpc::FinishStep {
                fence,
                step,
                outcome,
            })
            .await
    }

    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool> {
        self.inner
            .call(WorkerRpc::InterruptStep {
                step,
                note: note.to_owned(),
                at,
            })
            .await
    }

    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::AnswerGate {
                step,
                outcome,
                note,
                at,
            })
            .await
    }

    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::SelectFanout {
                run,
                position,
                attempt,
                winner,
                reason,
            })
            .await
    }

    async fn supersede_step(&self, step: StepId) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::SupersedeStep { step })
            .await
    }

    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::UpsertStepTree {
                fence,
                step,
                trees: trees.to_vec(),
            })
            .await
    }

    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::SetIsolationPath {
                fence,
                step,
                path: path.to_owned(),
            })
            .await
    }

    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::RecordFolderSync {
                fence,
                step,
                repo,
                files_changed,
            })
            .await
    }

    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::RecordCommits {
                fence,
                step,
                commits: commits.to_vec(),
            })
            .await
    }

    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool> {
        self.inner
            .call(WorkerRpc::RecordBranch {
                fence,
                step,
                branch: branch.clone(),
            })
            .await
    }

    async fn insert_run_plan(&self, fence: StepFence, plan: NewRunPlan) -> Result<RunPlan> {
        self.inner
            .call(WorkerRpc::InsertRunPlan { fence, plan })
            .await
    }

    async fn admit_plan(&self, fence: StepFence, admission: PlanAdmission) -> Result<RunPlan> {
        self.inner
            .call(WorkerRpc::AdmitPlan { fence, admission })
            .await
    }

    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32> {
        self.inner
            .call(WorkerRpc::AbandonPlans {
                fence,
                planner_step,
            })
            .await
    }

    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun> {
        self.inner.call(WorkerRpc::RecordCommandRun { new }).await
    }

    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::PromoteStep { step, at })
            .await
    }

    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::PassStep {
                fence,
                step,
                note: note.map(str::to_owned),
                at,
            })
            .await
    }

    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome> {
        self.inner.call(WorkerRpc::ParkStep { fence, step }).await
    }

    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::FinishRun {
                run,
                to,
                failure: failure.map(str::to_owned),
                at,
            })
            .await
    }

    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>> {
        self.inner.call(WorkerRpc::Integrations { run }).await
    }

    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>> {
        self.inner
            .call(WorkerRpc::TakeIntegrations {
                box_id,
                owner,
                ttl_ms: timedelta_ms(ttl),
                run,
            })
            .await
    }

    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::SettleIntegration {
                run,
                repo,
                owner,
                outcome: outcome.clone(),
            })
            .await
    }

    async fn retry_landing(&self, run: RunId) -> Result<usize> {
        self.inner.call(WorkerRpc::RetryLanding { run }).await
    }

    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::UpsertRepoBoxPath { path: path.clone() })
            .await
    }

    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool> {
        self.inner
            .call(WorkerRpc::RecordPrepared {
                fence,
                row: row.clone(),
            })
            .await
    }

    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>> {
        self.inner.call(WorkerRpc::RunCollects { run }).await
    }

    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize> {
        self.inner
            .call(WorkerRpc::AwaitCollect { fence, run })
            .await
    }

    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<htui_core::model::RequestCollect> {
        self.inner
            .call(WorkerRpc::RequestCollect {
                run,
                consents: consents.to_vec(),
                user,
                at,
            })
            .await
    }

    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::SettleCollect {
                fence,
                run,
                repo,
                outcome: outcome.clone(),
                at,
            })
            .await
    }

    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        self.inner
            .call(WorkerRpc::CloseOutAccepted {
                item,
                accept: accept.clone(),
                summary,
                commits: commits.to_vec(),
            })
            .await
    }

    async fn add_note(&self, note: NewNote) -> Result<Note> {
        self.inner.call(WorkerRpc::AddNote { note }).await
    }

    async fn write_document(&self, new: NewDocument) -> Result<Document> {
        self.inner.call(WorkerRpc::WriteDocument { new }).await
    }

    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest> {
        self.inner
            .call(WorkerRpc::RequestCancel { run, user, box_id })
            .await
    }

    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>> {
        self.inner
            .call(WorkerRpc::PendingCommands { owner, box_id })
            .await
    }

    async fn pending_stops(&self, owner: Uuid) -> Result<Vec<PendingStop>> {
        self.inner.call(WorkerRpc::PendingStops { owner }).await
    }

    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::ResolveCommand { id, to, resolution })
            .await
    }

    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document> {
        self.inner
            .call(WorkerRpc::WriteStepDocument { fence, new })
            .await
    }

    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note> {
        self.inner
            .call(WorkerRpc::AddStepNote { fence, note })
            .await
    }

    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite> {
        self.inner
            .call(WorkerRpc::WriteRunMemory {
                fence,
                step,
                new: WireNewRunMemory {
                    id: new.id,
                    kind: new.kind,
                    subject: new.subject.into_string(),
                    body: new.body.into_string(),
                    evidence: new.evidence,
                    commit: new.commit,
                    pin: new.pin,
                    requirements: new.requirements,
                    carry_stamps: new.carry_stamps,
                    supersedes: new.supersedes,
                },
            })
            .await
    }

    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        self.inner
            .call(WorkerRpc::FlagMemorySuspect {
                id,
                expected_version,
                reason,
                box_id,
                at,
            })
            .await
    }

    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        self.inner
            .call(WorkerRpc::AutoRetireMemory {
                id,
                expected_version,
                period_ms: timedelta_ms(period),
                box_id,
                at,
            })
            .await
    }

    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate> {
        let wire_answer = match answer {
            MemoryRevalidation::Reconfirm { pin_commit } => {
                WireMemoryRevalidation::Reconfirm { pin_commit }
            }
            MemoryRevalidation::Retire => WireMemoryRevalidation::Retire,
            MemoryRevalidation::Decline { note } => WireMemoryRevalidation::Decline {
                note: note.into_string(),
            },
        };
        self.inner
            .call(WorkerRpc::RevalidateMemoryEntry {
                fence,
                step,
                id,
                expected_version,
                answer: wire_answer,
            })
            .await
    }

    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink> {
        self.inner
            .call(WorkerRpc::ProposeLink { fence, link })
            .await
    }

    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink> {
        self.inner
            .call(WorkerRpc::WithdrawLink { fence, link })
            .await
    }

    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink> {
        self.inner
            .call(WorkerRpc::ProposeDocumentLink { fence, link })
            .await
    }

    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink> {
        self.inner
            .call(WorkerRpc::WithdrawDocumentLink { fence, link })
            .await
    }

    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>> {
        self.inner
            .call(WorkerRpc::ItemByKey {
                project,
                key: key.to_owned(),
            })
            .await
    }

    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool> {
        self.inner.call(WorkerRpc::LeaseHolds { run, fence }).await
    }

    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun> {
        self.inner.call(WorkerRpc::EnqueueCommand { new }).await
    }

    async fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        self.inner
            .call(WorkerRpc::ClaimCommand {
                id,
                claimant,
                limit,
            })
            .await
    }

    async fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> Result<bool> {
        self.inner
            .call(WorkerRpc::BeatCommand { id, claimant })
            .await
    }

    async fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::FinishCommand {
                id,
                claimant,
                status,
                exit_code,
                output,
            })
            .await
    }

    async fn cancel_command(&self, id: CommandRunId) -> Result<bool> {
        self.inner.call(WorkerRpc::CancelCommand { id }).await
    }

    async fn put_command_log(&self, log: CommandLog) -> Result<()> {
        self.inner.call_unit(WorkerRpc::PutCommandLog { log }).await
    }

    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>> {
        self.inner
            .call(WorkerRpc::CommandLogOfRun { run, id })
            .await
    }

    async fn run_batch_spend(&self, run: RunId) -> Result<Option<(BatchId, Option<i64>)>> {
        self.inner.call(WorkerRpc::RunBatchSpend { run }).await
    }

    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        self.inner.call(WorkerRpc::ScopeProject { workspace }).await
    }

    async fn target_binding(&self, id: TargetId) -> Result<Option<TargetBinding>> {
        self.inner.call(WorkerRpc::TargetBinding { id }).await
    }

    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        self.inner.call(WorkerRpc::WorkerBoxRow { id }).await
    }

    async fn local_target(&self, box_id: BoxId) -> Result<Option<Target>> {
        self.inner.call(WorkerRpc::LocalTarget { box_id }).await
    }

    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        self.inner.call(WorkerRpc::WorkerRepoPaths { box_id }).await
    }

    async fn create_command(&self, new: NewCommand) -> Result<Command> {
        self.inner.call(WorkerRpc::CreateCommand { new }).await
    }

    async fn create_env_preset(&self, new: NewEnvPreset) -> Result<EnvPreset> {
        self.inner.call(WorkerRpc::CreateEnvPreset { new }).await
    }

    async fn create_mcp_server(&self, new: NewMcpServer) -> Result<McpServer> {
        self.inner.call(WorkerRpc::CreateMcpServer { new }).await
    }

    async fn create_skill(&self, new: NewSkill) -> Result<(Skill, SkillVersion)> {
        self.inner.call(WorkerRpc::CreateSkill { new }).await
    }

    async fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> Result<ReadReach> {
        self.inner
            .call(WorkerRpc::ReadReach { home, workspace })
            .await
    }

    async fn item_text_matches(&self, projects: &[ProjectId], needle: &str) -> Result<Vec<ItemId>> {
        self.inner
            .call(WorkerRpc::ItemTextMatches {
                projects: projects.to_vec(),
                needle: needle.to_owned(),
            })
            .await
    }
}
