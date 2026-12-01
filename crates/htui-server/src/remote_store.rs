//! [`RemoteWorkerStore`] implementation of [`WorkerHost`], [`RecorderStore`], [`RelayStore`],
//! [`ComponentStore`], [`DraftStore`], and [`BoxHeartbeat`] over WebSocket RPC (MOD-47 M2).

mod collect_bundle;
mod worker_store;

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use htui_core::model::ids::RelaySessionId;
use htui_core::model::{
    AcceptDraft, AcceptRequirementDraft, AcceptedDraft, AcceptedRequirementDraft, AgentBox,
    AgentId, AgentSummary, BatchId, BoundCommand, BoundEnvPreset, BoundMcp, BoundSkill, BoxId,
    BoxInfo, BoxProfile, BoxRow, CitationProposal, CloseOutAccept, CloseOutFollowUps,
    CloseOutWritten, Component, ComponentId, DocumentHead, Draft, DraftId, EnrolledProbeReport,
    Executor, FollowUpSettle, Item, ItemId, ItemSummary, LiveSink, NewCitationProposal,
    NewComponent, NewDocument, NewDraft, NewRequirementDraft, NewStatusRequest, OpenPermission,
    PermissionChoice, PermissionId, PermissionStatus, PhaseAgent, PhaseId, ProjectId, ProjectUse,
    PromptTemplate, QueueBatch, QueueEntry, QueuedFollowUp, RepoBoxPath, ResolveScope,
    ResolvedGraph, Run, RunCommandId, RunId, RunStep, RunStepCommit, RunSummary, Scope,
    SessionEvent, SettleOutcome, StatusRequest, StatusRequestId, StepGraphId, StepId,
    StepPermission, StoredRequirementDraft, UserId, WaitingDraft, WaitingStatusRequest,
    WorkerCredentialId, WorkspaceComponents, WorkspaceId, WorkspaceSummary,
};
use htui_core::store::{
    BoxHeartbeat, CollectBundleAccess, ComponentStore, DraftStore, EnrolledProbeSink,
    RecorderStore, RelayStore, Result, StepFence, WorkerHost,
};
use serde_json::Value;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::rpc::WorkerRpc;
use crate::ws_client::{RemoteClientInner, RemoteConnectError, RemoteWorkerConfig};

#[derive(Debug)]
struct ClientDropGuard(Arc<RemoteClientInner>);

impl core::ops::Deref for ClientDropGuard {
    type Target = RemoteClientInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for ClientDropGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Remote worker store backed by an authenticated WebSocket RPC session to `htui server`
/// (MOD-47 M2).
///
/// Carries zero database credentials; enforces [`crate::ws_client::RemoteWorkerConfig`] TLS/URL
/// policies, buffers `SessionEvent` batches in bounded memory during temporary disconnects, and
/// fails lease heartbeats fast while offline so workers self-fence before TTL expiration.
#[derive(Clone, Debug)]
pub struct RemoteWorkerStore {
    inner: Arc<ClientDropGuard>,
}

impl RemoteWorkerStore {
    /// Connects to `config.server_url`, completes TLS + protocol + bearer authentication, and
    /// spawns the multiplexed background WebSocket supervisor loop.
    ///
    /// # Errors
    ///
    /// Fails fast on invalid URLs, bad CA certificates, TLS failures, `401 Unauthorized`, or
    /// `426 Upgrade Required` protocol mismatches.
    pub async fn connect(
        config: RemoteWorkerConfig,
    ) -> std::result::Result<Self, RemoteConnectError> {
        let inner = RemoteClientInner::connect(config).await?;
        Ok(Self {
            inner: Arc::new(ClientDropGuard(inner)),
        })
    }

    /// Authorized `box.id` returned in the server's `Hello` frame.
    #[must_use]
    pub fn box_id(&self) -> BoxId {
        self.inner.box_id()
    }

    /// Owning `app_user.id` for this worker box.
    #[must_use]
    pub fn user_id(&self) -> UserId {
        self.inner.user_id()
    }

    /// Active `worker_credential.id` bound to this session.
    #[must_use]
    pub fn credential_id(&self) -> WorkerCredentialId {
        self.inner.credential_id()
    }

    /// Negotiated WebSocket worker protocol version.
    #[must_use]
    pub fn protocol_version(&self) -> u16 {
        self.inner.protocol_version()
    }

    /// Control-plane store identifier reported in the server's `Hello` frame.
    #[must_use]
    pub fn server_id(&self) -> &str {
        self.inner.server_id()
    }

    /// Notification triggered whenever the server pushes `ServerPush::Wake` or reconnects.
    #[must_use]
    pub fn wake_notify(&self) -> Arc<Notify> {
        self.inner.wake_notify()
    }

    /// Permanently cancelled if the server revokes this worker's credential (`401`/`4401`).
    #[must_use]
    pub fn revoked_token(&self) -> CancellationToken {
        self.inner.revoked_token()
    }

    /// Whether the underlying WebSocket connection is currently open.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    /// How many times the link was reopened after a drop. A caller that wants to act once per
    /// reconnect compares it with the value it saw last: unlike [`Self::is_connected`], a drop
    /// and a reconnect between two looks still show.
    #[must_use]
    pub fn reconnect_count(&self) -> u64 {
        self.inner.reconnect_count()
    }

    /// Number of `SessionEvent` rows currently held in the in-memory disconnect buffer.
    #[must_use]
    pub fn buffered_event_count(&self) -> usize {
        self.inner.buffered_event_count()
    }

    /// Closes the WebSocket supervisor task and fails any in-flight RPCs.
    pub fn close(&self) {
        self.inner.close();
    }
}

impl EnrolledProbeSink for RemoteWorkerStore {
    async fn report_probe(&self, report: &EnrolledProbeReport) -> Result<()> {
        self.inner
            .call_unit(WorkerRpc::ReportProbe {
                report: report.clone(),
            })
            .await
    }
}

impl BoxHeartbeat for RemoteWorkerStore {
    fn box_id(&self) -> BoxId {
        self.inner.box_id()
    }

    async fn touch_box(&self, role: &Executor) -> Result<bool> {
        self.inner
            .call(WorkerRpc::TouchBox { role: role.clone() })
            .await
    }
}

impl RecorderStore for RemoteWorkerStore {
    fn live_sink(&self) -> Option<Arc<dyn LiveSink>> {
        Some(self.inner.live_sink())
    }

    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> Result<usize> {
        self.inner
            .append_events_buffered(fence, events.to_vec())
            .await
    }

    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()> {
        self.inner.drain_buffered_events().await?;
        self.inner
            .call_unit(WorkerRpc::SetStepUsage {
                fence,
                step,
                usage,
                prompt_digest,
            })
            .await
    }

    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::SetAgentBoxQuota {
                agent_id,
                box_id,
                quota,
                quota_at,
            })
            .await
    }
}

impl RelayStore for RemoteWorkerStore {
    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId> {
        self.inner.call(WorkerRpc::OpenPermission { open }).await
    }

    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>> {
        self.inner.call(WorkerRpc::Permission { id }).await
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>> {
        self.inner
            .call(WorkerRpc::ApplyPermission { id, owner })
            .await
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64> {
        self.inner
            .call(WorkerRpc::SettlePermissions { session, to })
            .await
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool> {
        self.inner
            .call(WorkerRpc::OpenFollowUps {
                run,
                step,
                session,
                owner,
            })
            .await
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>> {
        self.inner
            .call(WorkerRpc::NextFollowUp { step, session })
            .await
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome> {
        self.inner
            .call(WorkerRpc::SettleFollowUp { id, owner, to })
            .await
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64> {
        self.inner
            .call(WorkerRpc::CloseFollowUps {
                step,
                session,
                reason: reason.to_owned(),
            })
            .await
    }

    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64> {
        self.inner
            .call(WorkerRpc::CloseDroppedFollowUps {
                run,
                owner,
                reason: reason.to_owned(),
            })
            .await
    }
}

impl ComponentStore for RemoteWorkerStore {
    async fn workspace_components(&self, workspace: WorkspaceId) -> Result<WorkspaceComponents> {
        self.inner
            .call(WorkerRpc::WorkspaceComponents { workspace })
            .await
    }

    async fn component_host_ports(&self) -> Result<Vec<(u16, String)>> {
        self.inner.call(WorkerRpc::ComponentHostPorts).await
    }

    async fn add_component(&self, new: NewComponent) -> Result<Component> {
        self.inner.call(WorkerRpc::AddComponent { new }).await
    }

    async fn remove_component(&self, id: ComponentId) -> Result<WorkspaceComponents> {
        self.inner.call(WorkerRpc::RemoveComponent { id }).await
    }

    async fn set_component_use(
        &self,
        component: ComponentId,
        project: ProjectId,
        use_: ProjectUse,
    ) -> Result<WorkspaceComponents> {
        self.inner
            .call(WorkerRpc::SetComponentUse {
                component,
                project,
                use_,
            })
            .await
    }
}

impl DraftStore for RemoteWorkerStore {
    async fn propose_draft(&self, fence: StepFence, new: NewDraft) -> Result<Draft> {
        self.inner
            .call(WorkerRpc::ProposeDraft { fence, new })
            .await
    }

    async fn run_drafts(&self, run: RunId) -> Result<Vec<Draft>> {
        self.inner.call(WorkerRpc::RunDrafts { run }).await
    }

    async fn draft(&self, id: DraftId) -> Result<Option<Draft>> {
        self.inner.call(WorkerRpc::Draft { id }).await
    }

    async fn draft_of_item(&self, item: ItemId) -> Result<Option<Draft>> {
        self.inner.call(WorkerRpc::DraftOfItem { item }).await
    }

    async fn pending_drafts(&self, scope: &Scope) -> Result<Vec<WaitingDraft>> {
        self.inner
            .call(WorkerRpc::PendingDrafts {
                scope: scope.clone(),
            })
            .await
    }

    async fn accept_draft(&self, accept: AcceptDraft) -> Result<AcceptedDraft> {
        self.inner.call(WorkerRpc::AcceptDraft { accept }).await
    }

    async fn reject_draft(&self, id: DraftId, by: UserId, reason: Option<String>) -> Result<Draft> {
        self.inner
            .call(WorkerRpc::RejectDraft { id, by, reason })
            .await
    }

    async fn close_out_with_follow_ups(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<CloseOutWritten> {
        self.inner
            .call(WorkerRpc::CloseOutWithFollowUps {
                item,
                accept: Box::new(accept.clone()),
                follow_ups: Box::new(follow_ups.clone()),
                summary: Box::new(summary),
                commits: commits.to_vec(),
            })
            .await
    }

    async fn propose_follow_up(
        &self,
        fence: StepFence,
        new: NewDraft,
        for_item: ItemId,
    ) -> Result<Draft> {
        self.inner
            .call(WorkerRpc::ProposeFollowUp {
                fence,
                new,
                for_item,
            })
            .await
    }

    async fn propose_resolution(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
        for_item: ItemId,
    ) -> Result<StatusRequest> {
        self.inner
            .call(WorkerRpc::ProposeResolution {
                fence,
                new,
                for_item,
            })
            .await
    }

    async fn follow_ups_for(&self, item: ItemId) -> Result<Vec<Draft>> {
        self.inner.call(WorkerRpc::FollowUpsFor { item }).await
    }

    async fn propose_citation(
        &self,
        fence: StepFence,
        new: NewCitationProposal,
    ) -> Result<CitationProposal> {
        self.inner
            .call(WorkerRpc::ProposeCitation { fence, new })
            .await
    }

    async fn item_citation_proposals(&self, item: ItemId) -> Result<Vec<CitationProposal>> {
        self.inner
            .call(WorkerRpc::ItemCitationProposals { item })
            .await
    }

    async fn propose_requirement_draft(
        &self,
        fence: StepFence,
        new: NewRequirementDraft,
    ) -> Result<StoredRequirementDraft> {
        self.inner
            .call(WorkerRpc::ProposeRequirementDraft { fence, new })
            .await
    }

    async fn run_requirement_drafts(&self, run: RunId) -> Result<Vec<StoredRequirementDraft>> {
        self.inner
            .call(WorkerRpc::RunRequirementDrafts { run })
            .await
    }

    async fn requirement_draft(&self, id: DraftId) -> Result<Option<StoredRequirementDraft>> {
        self.inner.call(WorkerRpc::RequirementDraft { id }).await
    }

    async fn pending_requirement_drafts(&self, scope: &Scope) -> Result<Vec<WaitingDraft>> {
        self.inner
            .call(WorkerRpc::PendingRequirementDrafts {
                scope: scope.clone(),
            })
            .await
    }

    async fn requirement_drafts_touching(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<StoredRequirementDraft>> {
        self.inner
            .call(WorkerRpc::RequirementDraftsTouching {
                projects: projects.to_vec(),
            })
            .await
    }

    async fn accept_requirement_draft(
        &self,
        accept: AcceptRequirementDraft,
    ) -> Result<AcceptedRequirementDraft> {
        self.inner
            .call(WorkerRpc::AcceptRequirementDraft { accept })
            .await
    }

    async fn reject_requirement_draft(
        &self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<StoredRequirementDraft> {
        self.inner
            .call(WorkerRpc::RejectRequirementDraft { id, by, reason })
            .await
    }

    async fn propose_status_request(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
    ) -> Result<StatusRequest> {
        self.inner
            .call(WorkerRpc::ProposeStatusRequest { fence, new })
            .await
    }

    async fn run_status_requests(&self, run: RunId) -> Result<Vec<StatusRequest>> {
        self.inner.call(WorkerRpc::RunStatusRequests { run }).await
    }

    async fn item_pending_status_requests(&self, item: ItemId) -> Result<Vec<StatusRequest>> {
        self.inner
            .call(WorkerRpc::ItemPendingStatusRequests { item })
            .await
    }

    async fn status_request(&self, id: StatusRequestId) -> Result<Option<StatusRequest>> {
        self.inner.call(WorkerRpc::StatusRequest { id }).await
    }

    async fn pending_status_requests(&self, scope: &Scope) -> Result<Vec<WaitingStatusRequest>> {
        self.inner
            .call(WorkerRpc::PendingStatusRequests {
                scope: scope.clone(),
            })
            .await
    }

    async fn accept_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
    ) -> Result<StatusRequest> {
        self.inner
            .call(WorkerRpc::AcceptStatusRequest { id, by })
            .await
    }

    async fn reject_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<StatusRequest> {
        self.inner
            .call(WorkerRpc::RejectStatusRequest { id, by, reason })
            .await
    }
}

impl WorkerHost for RemoteWorkerStore {
    type Store = Self;

    fn writer(&self) -> Option<Self::Store> {
        Some(self.clone())
    }

    fn collect_bundles(&self) -> Option<Arc<dyn CollectBundleAccess>> {
        Some(Arc::new(collect_bundle::RemoteCollectBundles::new(
            Arc::clone(&self.inner),
        )))
    }

    async fn box_info(&self) -> Result<Option<BoxInfo>> {
        self.inner.call(WorkerRpc::BoxInfo).await
    }

    async fn this_user(&self) -> Result<UserId> {
        self.inner.call(WorkerRpc::ThisUser).await
    }

    async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        self.inner.call(WorkerRpc::AppSettings).await
    }

    async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        self.inner.call(WorkerRpc::BoxProfile { id }).await
    }

    async fn agents(&self) -> Result<Vec<AgentSummary>> {
        self.inner.call(WorkerRpc::Agents).await
    }

    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        self.inner.call(WorkerRpc::HostBoxRow { id }).await
    }

    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        self.inner.call(WorkerRpc::HostRepoPaths { box_id }).await
    }

    async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        self.inner.call(WorkerRpc::Workspaces).await
    }

    async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        self.inner.call(WorkerRpc::ActiveRunsOnBox { box_id }).await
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

    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        self.inner.call(WorkerRpc::Run { id }).await
    }

    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        self.inner.call(WorkerRpc::RunSteps { run }).await
    }

    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        self.inner.call(WorkerRpc::ResolveGraph { item }).await
    }

    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        self.inner.call(WorkerRpc::ResolveGraphById { graph }).await
    }

    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        self.inner.call(WorkerRpc::PhaseAgents { phase }).await
    }

    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        self.inner
            .call(WorkerRpc::PromptTemplate {
                project,
                name: name.to_owned(),
                version,
            })
            .await
    }

    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        self.inner.call(WorkerRpc::AgentBoxes { box_id }).await
    }

    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        self.inner.call(WorkerRpc::BoundSkills { scope }).await
    }

    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        self.inner.call(WorkerRpc::BoundMcpServers { scope }).await
    }

    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        self.inner.call(WorkerRpc::BoundCommands { scope }).await
    }

    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        self.inner.call(WorkerRpc::BoundEnvPresets { scope }).await
    }

    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        self.inner
            .call(WorkerRpc::MissingTags { item, box_id })
            .await
    }

    async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        self.inner.call(WorkerRpc::QueuedRunsOnBox { box_id }).await
    }

    async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        self.inner
            .call(WorkerRpc::ReadyItems {
                scope: scope.clone(),
                box_id,
            })
            .await
    }

    async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        self.inner
            .call(WorkerRpc::RunningRunsOnBox { box_id })
            .await
    }

    async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        self.inner.call(WorkerRpc::QueueEntries { box_id }).await
    }

    async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        self.inner.call(WorkerRpc::OpenBatchOf { box_id }).await
    }

    async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        self.inner
            .call(WorkerRpc::BatchCancelledItems { batch })
            .await
    }

    async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        self.inner
            .call(WorkerRpc::PruneFinishedEntries { box_id })
            .await
    }

    async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        self.inner
            .call(WorkerRpc::CloseDrainedBatch {
                batch,
                seen: seen.to_vec(),
                at,
            })
            .await
    }

    async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        self.inner.call(WorkerRpc::BatchSpend { batch }).await
    }

    async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        self.inner
            .call(WorkerRpc::ProjectSettings { project })
            .await
    }
}
