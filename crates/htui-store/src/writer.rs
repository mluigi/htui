//! An owned handle on a writable store (MOD-2 milestone 3, plan D26).
//!
//! [`Backend::writable`](crate::Backend::writable) hands out a `&PgStore`, which is the right
//! shape for a caller that writes and returns. A **recorder** is not that caller: it lives for a
//! whole chat session, inside a task the store worker spawned, and it is generic over
//! `S: WriteStore` — it needs something it can own.
//!
//! [`Writer`] is that something. Both arms are cheap handles — `PgStore` is a pool handle and
//! `MemStore` is an `Arc` — so a `Writer` is a clone of a handle, never a copy of a store.
//!
//! **Online only (MOD-25).** Between MOD-2 milestone 4 and MOD-25 a third arm buffered an offline
//! chat's rows under `<cache_dir>/pending/` for a later upload (plan D34). MOD-25 removed that
//! path: [`Backend::writer`](crate::Backend::writer) answers `None` off the server, where a chat is
//! refused with [`DATABASE_UNREACHABLE`], and [`Backend::writable`](crate::Backend::writable)
//! still answers `None` off the server, so nothing writes to Postgres unless the backend is
//! `Online`. A step write the store refuses is re-offered by the recorder itself, at the same
//! `seq` (`htui_agent::record`, MOD-40 plan D3); no buffer outlives the process.
//!
//! `MemStore` is reachable here and is not through `writable`, deliberately: `--demo` and every
//! chat-tab snapshot run against it, and a seam only the production backend can exercise is a seam
//! no test covers.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use htui_core::model::link::{
    DocumentLink, ItemLink, ProposeDocumentLink, ProposeLink, WithdrawDocumentLink, WithdrawLink,
};
use htui_core::model::{
    Agent, AgentBox, AgentId, AnswerOutcome, Binding, BindingChange, BindingKey, BoxEdit, BoxId,
    BoxProbe, BoxRecord, BoxRow, CancelRequest, ChatRunSpec, CitationKind, Claim, CommandRun,
    CoordinatorRunSpec, CoordinatorStart, CoverageRow, Document, DocumentHead, DocumentId,
    FollowUpRequest, FollowUpSettle, GateOutcome, Item, ItemCitation, ItemFilter, ItemId, ItemKind,
    ItemKindId, ItemKindPatch, ItemPatch, ItemRequirement, ItemSummary, LinkGraph, MemoryEntry,
    MemoryEntryId, MemoryPatch, MemoryRevision, MemoryState, MemorySupersede, MemoryUpdate,
    NewCommandRun, NewDocument, NewFollowUp, NewItem, NewItemKind, NewMemoryEntry, NewNote,
    NewPersona, NewProject, NewPromptTemplate, NewRepo, NewRequirement, NewRequirementArea, NewRun,
    NewRunMemory, NewRunStep, NewSkill, NewSkillVersion, NewStepGraph, NewWorkspace, Note,
    OpenPermission, PendingStop, PermissionChoice, PermissionId, PermissionStatus, Persona,
    PersonaId, PersonaPatch, PhaseAgent, PhaseId, PhasePatch, Project, ProjectId, ProjectPatch,
    PromptScope, PromptTemplate, QueueSetting, QueuedFollowUp, RelaySessionId, RelayView, Repo,
    RepoBoxPath, RepoId, RepoPatch, Requirement, RequirementArea, RequirementAreaId,
    RequirementFilter, RequirementId, RequirementPatch, RequirementRevision, RequirementSpec,
    RequirementUpdate, Resolution, ResolvedInput, Run, RunCommand, RunCommandId, RunCommandStatus,
    RunId, RunMemoryWrite, RunStatus, RunStep, RunStepCommit, RunStepTree, RunSummary, Scope,
    SessionEvent, SettleOutcome, Skill, SkillId, SkillPatch, SkillVersion, Status, StepGraph,
    StepGraphId, StepGraphPatch, StepGraphPhase, StepId, StepOpening, StepOutcome, StepPermission,
    StepStatus, StepTail, StopMode, ToolCallCount, UpstreamEntry, UserId, WaitingCandidate,
    WaitingPermission, Workspace, WorkspaceBoxPath, WorkspaceId, WorkspacePatch, WorkspaceProject,
    WorkspaceRunCounts, WorkspaceStop,
};
use htui_core::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorTurn, RelayedTurn, TurnLease, TurnStart,
};
use htui_core::model::{CloseOutAccept, CloseOutChecklist};
use htui_core::model::{CollectConsent, CollectSettle, NewRunCollect, RequestCollect, RunCollect};
use htui_core::model::{EdgeId, GraphBody, PhasePart, StepGraphEdge};
use htui_core::model::{Integration, LandOutcome};
use htui_core::model::{MemoryReconfirm, MemoryRevalidation, SuspectReason};
use htui_core::prompt::settings::SettingKey;
use htui_core::store::{
    BindingHome, CasOutcome, DeleteReach, DeleteTarget, MemStore, ParkOutcome, QueueStored,
    QueueTarget, QueueToken, ReadStore, Result, SettingRung, StepFence, StoredSetting,
    UpdateOutcome, WriteStore,
};
use serde_json::Value;
use uuid::Uuid;

use crate::pg::PgStore;

/// A writable store a caller can hold.
#[derive(Debug, Clone)]
pub enum Writer {
    /// In-process (`--demo`, tests).
    Memory(MemStore),
    /// Postgres.
    Online(PgStore),
}

impl Writer {
    /// The backend label this writer belongs to, for the `Debug` of every task that holds one. Plan
    /// D42 also put it in the chat header, to tell a recorded conversation from one only on this
    /// disk; that went with the offline buffer (MOD-25), and the label left `ChatAccepted` in
    /// CLEAN-7.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Memory(_) => "memory",
            Self::Online(_) => "online",
        }
    }

    /// Stable short identifier of the backing store (Postgres database or in-memory store).
    #[must_use]
    pub fn server_id(&self) -> &str {
        match self {
            Self::Memory(store) => store.server_id(),
            Self::Online(pg) => pg.server_id(),
        }
    }
}

/// D35's refusal for the registry writes, and MOD-2 D52's for a probe that has no server to
/// write its snapshot to: the same sentence in both places, on purpose.
/// A probe costs process spawns, so the caller checks this **before** it spawns anything rather
/// than discovering the refusal on the write. Writing a probe result somewhere local is the
/// local-only store's job (MOD-17), not this seam's.
pub const REGISTRY_ON_SERVER_ONLY: &str = "the agent registry is written on the server only";

/// The one sentence the whole prompt path answers with off the server (MOD-2 plan D109,
/// blueprint E-8).
/// It names **two** facts because they are the same fact from either end. Reading: four of the
/// assembler's inputs — `prompt_template`, `skill`, `skill_version`, `skill_binding`, `box_tool` —
/// have no cache mirror, so a preview cannot be assembled offline at all. Writing:
/// `run_step.trim_record` has nowhere to go offline — since MOD-25 there is no offline write path
/// at all, and the pending buffer before it carried `session_event` columns only.
/// One constant, so a user who meets the refusal from the preview and from a step's audit row
/// reads the same sentence and does not have to decide whether they are two problems.
pub const PROMPT_ON_SERVER_ONLY: &str = "the prompt path needs the server: templates, skills and box tools are not mirrored, and a \
     step's trim record has nowhere to go offline";

/// The one sentence a chat is refused with off the server (MOD-25).
/// `htui` is online-only: since MOD-25 [`Backend::writer`](crate::Backend::writer) answers `None`
/// on [`Backend::Offline`](crate::Backend::Offline), so a chat started on a box whose Postgres is
/// unreachable is **refused** rather than recorded into `<cache_dir>/pending/`. This is the
/// sentence it is refused with, and it echoes `R-STO-4`'s "the TUI opens in offline read-only mode
/// from the cache ... No item creation, no runs": the shell still browses the mirror, with the top
/// bar reading `offline · <age>`, and starts no run.
/// It does **not** name the database itself, because it is carried by
/// `StoreError::Unreachable`, whose `Display` already
/// prefixes `store unreachable: `. Reading the two together is the whole sentence; repeating the
/// word here made the rendered line say "unreachable" twice.
pub const DATABASE_UNREACHABLE: &str = "this box browses its read-only cache and starts no run";

/// [`DATABASE_UNREACHABLE`] for all 31 hierarchy methods (MOD-15 plan D2), reads included.
/// Reusing MOD-25's sentence rather than coining a thirty-second one is the decision, not an
/// economy. Writing: `htui` is online-only, so a workspace rename off the server is the same
/// event `R-STO-4` already words — "offline read-only mode … no item creation". Reading:
/// `workspace`, `repo`, `repo_box_path`, `workspace_box_path`, `step_graph` and
/// `step_graph_phase` have no mirror at all (`cache::MIRRORED_TABLES`), so offline they are
/// unreachable in the plainest sense of the word.
/// [`REGISTRY_ON_SERVER_ONLY`] and [`PROMPT_ON_SERVER_ONLY`] were the other candidates and both
/// name a different subsystem; a maintainer who met "the agent registry is written on the server
/// only" after renaming a project would go looking in the wrong place.
/// **Since MOD-4 milestone 1 (plan D5) it serves a second family**: ANA-2 §8's run seam, eighteen
/// [`WriteStore`] writers and five [`ReadStore`] reads, refused here with the same one sentence and
/// no other. A third constant was not coined for the reason a thirty-second one was not: queueing
/// a run off the server is the event `R-STO-4` already words as "no item creation, no runs", and a
/// user who meets the refusal from a rename and from a run must not have to decide whether they are
/// two problems. The fn keeps its MOD-15 name because the sentence is the shared thing, not the
/// Plain delegation: a `Writer` decides *which* store, never *what* a read means.
impl ReadStore for Writer {
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>> {
        match self {
            Self::Memory(store) => store.items(scope, filter).await,
            Self::Online(pg) => pg.items(scope, filter).await,
        }
    }

    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        match self {
            Self::Memory(store) => store.item(id).await,
            Self::Online(pg) => pg.item(id).await,
        }
    }

    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph> {
        match self {
            Self::Memory(store) => store.links(id, hops).await,
            Self::Online(pg) => pg.links(id, hops).await,
        }
    }

    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        match self {
            Self::Memory(store) => store.documents(id).await,
            Self::Online(pg) => pg.documents(id).await,
        }
    }

    async fn notes(&self, id: ItemId) -> Result<Vec<Note>> {
        match self {
            Self::Memory(store) => store.notes(id).await,
            Self::Online(pg) => pg.notes(id).await,
        }
    }

    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        match self {
            Self::Memory(store) => store.runs(id).await,
            Self::Online(pg) => pg.runs(id).await,
        }
    }

    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        match self {
            Self::Memory(store) => store.step_events(step).await,
            Self::Online(pg) => pg.step_events(step).await,
        }
    }

    async fn step_tail(&self, step: StepId, from: i32) -> Result<Option<StepTail>> {
        match self {
            Self::Memory(store) => store.step_tail(step, from).await,
            Self::Online(pg) => pg.step_tail(step, from).await,
        }
    }

    async fn document(&self, id: DocumentId) -> Result<Option<Document>> {
        match self {
            Self::Memory(store) => store.document(id).await,
            Self::Online(pg) => pg.document(id).await,
        }
    }

    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>> {
        match self {
            Self::Memory(store) => store.documents_of_kinds(item, kinds).await,
            Self::Online(pg) => pg.documents_of_kinds(item, kinds).await,
        }
    }

    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>> {
        match self {
            Self::Memory(store) => store.upstream_summaries(id, hops, scope).await,
            Self::Online(pg) => pg.upstream_summaries(id, hops, scope).await,
        }
    }

    async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        match self {
            Self::Memory(store) => store.project(id).await,
            Self::Online(pg) => pg.project(id).await,
        }
    }

    // ---- ANA-2 §8's five run reads (MOD-4 milestone 1, plan D1) --------------------------------
    //
    // Delegation, like every read above: a `Writer` decides *which* store, never *what* a read
    // means. A store that cannot record never gets this far: `Backend::writer` answers `None`
    // (MOD-25).

    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        match self {
            Self::Memory(store) => store.run(id).await,
            Self::Online(pg) => pg.run(id).await,
        }
    }

    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        match self {
            Self::Memory(store) => store.run_steps(run).await,
            Self::Online(pg) => pg.run_steps(run).await,
        }
    }

    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        match self {
            Self::Memory(store) => store.step_trees(step).await,
            Self::Online(pg) => pg.step_trees(step).await,
        }
    }

    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        match self {
            Self::Memory(store) => store.step_commits(step).await,
            Self::Online(pg) => pg.step_commits(step).await,
        }
    }

    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>> {
        match self {
            Self::Memory(store) => store.resolve_inputs(item, run, kinds).await,
            Self::Online(pg) => pg.resolve_inputs(item, run, kinds).await,
        }
    }

    // ---- ANA-11 §5.1: requirements (MOD-38) ----

    async fn requirement_spec(&self, project: ProjectId) -> Result<Option<RequirementSpec>> {
        match self {
            Self::Memory(store) => store.requirement_spec(project).await,
            Self::Online(pg) => pg.requirement_spec(project).await,
        }
    }

    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>> {
        match self {
            Self::Memory(store) => store.requirement_areas(project).await,
            Self::Online(pg) => pg.requirement_areas(project).await,
        }
    }

    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>> {
        match self {
            Self::Memory(store) => store.requirements(project, filter).await,
            Self::Online(pg) => pg.requirements(project, filter).await,
        }
    }

    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>> {
        match self {
            Self::Memory(store) => store.requirement(id).await,
            Self::Online(pg) => pg.requirement(id).await,
        }
    }

    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>> {
        match self {
            Self::Memory(store) => store.requirement_revisions(id).await,
            Self::Online(pg) => pg.requirement_revisions(id).await,
        }
    }

    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>> {
        match self {
            Self::Memory(store) => store.item_requirements(item).await,
            Self::Online(pg) => pg.item_requirements(item).await,
        }
    }

    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>> {
        match self {
            Self::Memory(store) => store.requirement_coverage(requirement).await,
            Self::Online(pg) => pg.requirement_coverage(requirement).await,
        }
    }

    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(RequirementId, CoverageRow)>> {
        match self {
            Self::Memory(store) => store.project_requirement_coverage(project).await,
            Self::Online(pg) => pg.project_requirement_coverage(project).await,
        }
    }

    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>> {
        match self {
            Self::Memory(store) => store.requirement_refinements(id).await,
            Self::Online(pg) => pg.requirement_refinements(id).await,
        }
    }

    async fn tool_call_counts(&self, item: ItemId) -> Result<Vec<ToolCallCount>> {
        match self {
            Self::Memory(store) => store.tool_call_counts(item).await,
            Self::Online(pg) => pg.tool_call_counts(item).await,
        }
    }

    async fn waiting_candidates(&self, scope: &Scope) -> Result<Vec<WaitingCandidate>> {
        match self {
            Self::Memory(store) => store.waiting_candidates(scope).await,
            Self::Online(pg) => pg.waiting_candidates(scope).await,
        }
    }

    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist> {
        match self {
            Self::Memory(store) => store.close_out_checklist(item).await,
            Self::Online(pg) => pg.close_out_checklist(item).await,
        }
    }

    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>> {
        match self {
            Self::Memory(store) => store.memory_entries(project, states).await,
            Self::Online(pg) => pg.memory_entries(project, states).await,
        }
    }

    async fn memory_revisions(&self, id: MemoryEntryId) -> Result<Option<Vec<MemoryRevision>>> {
        match self {
            Self::Memory(store) => store.memory_revisions(id).await,
            Self::Online(pg) => pg.memory_revisions(id).await,
        }
    }

    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>> {
        match self {
            Self::Memory(store) => store.scope_project(workspace).await,
            Self::Online(pg) => pg.scope_project(workspace).await,
        }
    }

    async fn owner_documents(
        &self,
        project: ProjectId,
    ) -> Result<Vec<htui_core::model::OwnerDocument>> {
        match self {
            Self::Memory(store) => store.owner_documents(project).await,
            Self::Online(pg) => pg.owner_documents(project).await,
        }
    }

    async fn run_plans(&self, run: RunId) -> Result<Vec<htui_core::model::RunPlan>> {
        match self {
            Self::Memory(store) => store.run_plans(run).await,
            Self::Online(pg) => pg.run_plans(run).await,
        }
    }

    async fn targets(&self) -> Result<Vec<htui_core::model::Target>> {
        match self {
            Self::Memory(store) => store.targets().await,
            Self::Online(pg) => pg.targets().await,
        }
    }

    async fn target(&self, id: htui_core::model::TargetId) -> Result<htui_core::model::Target> {
        match self {
            Self::Memory(store) => store.target(id).await,
            Self::Online(pg) => pg.target(id).await,
        }
    }
}

impl WriteStore for Writer {
    async fn mint_item(&self, new: NewItem) -> Result<Item> {
        match self {
            Self::Memory(store) => store.mint_item(new).await,
            Self::Online(pg) => pg.mint_item(new).await,
        }
    }

    async fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> Result<UpdateOutcome> {
        match self {
            Self::Memory(store) => store.update_item(id, expected_version, patch).await,
            Self::Online(pg) => pg.update_item(id, expected_version, patch).await,
        }
    }

    async fn transition(&self, id: ItemId, from: Status, to: Status) -> Result<bool> {
        match self {
            Self::Memory(store) => store.transition(id, from, to).await,
            Self::Online(pg) => pg.transition(id, from, to).await,
        }
    }

    async fn block_if_idle(&self, note: NewNote) -> Result<bool> {
        match self {
            Self::Memory(store) => store.block_if_idle(note).await,
            Self::Online(pg) => pg.block_if_idle(note).await,
        }
    }

    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> Result<usize> {
        match self {
            Self::Memory(store) => store.append_events(fence, events).await,
            Self::Online(pg) => pg.append_events(fence, events).await,
        }
    }

    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => {
                store
                    .set_step_usage(fence, step, usage, prompt_digest)
                    .await
            }
            Self::Online(pg) => pg.set_step_usage(fence, step, usage, prompt_digest).await,
        }
    }

    async fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Agent>> {
        match self {
            Self::Memory(store) => store.upsert_agent(agent, expected).await,
            Self::Online(pg) => pg.upsert_agent(agent, expected).await,
        }
    }

    async fn upsert_agent_box(&self, row: &AgentBox) -> Result<()> {
        match self {
            Self::Memory(store) => store.upsert_agent_box(row).await,
            Self::Online(pg) => pg.upsert_agent_box(row).await,
        }
    }

    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => {
                store
                    .set_agent_box_quota(agent_id, box_id, quota, quota_at)
                    .await
            }
            Self::Online(pg) => {
                pg.set_agent_box_quota(agent_id, box_id, quota, quota_at)
                    .await
            }
        }
    }

    async fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.set_agent_box_enabled(agent_id, box_id, enabled).await,
            Self::Online(pg) => pg.set_agent_box_enabled(agent_id, box_id, enabled).await,
        }
    }

    async fn record_box_probe(&self, probe: &BoxProbe) -> Result<()> {
        match self {
            Self::Memory(store) => store.record_box_probe(probe).await,
            Self::Online(pg) => pg.record_box_probe(probe).await,
        }
    }

    async fn boxes(&self) -> Result<Vec<BoxRecord>> {
        match self {
            Self::Memory(store) => store.boxes().await,
            Self::Online(pg) => pg.boxes().await,
        }
    }

    async fn edit_box(
        &self,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
    ) -> Result<CasOutcome<BoxRow>> {
        match self {
            Self::Memory(store) => store.edit_box(id, expected, edit).await,
            Self::Online(pg) => pg.edit_box(id, expected, edit).await,
        }
    }

    async fn box_probe_spec(&self) -> Result<Option<StoredSetting>> {
        match self {
            Self::Memory(store) => store.box_probe_spec().await,
            Self::Online(pg) => pg.box_probe_spec().await,
        }
    }

    async fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredSetting>>> {
        match self {
            Self::Memory(store) => store.set_box_probe_spec(overlay, expected).await,
            Self::Online(pg) => pg.set_box_probe_spec(overlay, expected).await,
        }
    }

    async fn create_target(
        &self,
        new: htui_core::model::NewTarget,
    ) -> Result<htui_core::model::Target> {
        match self {
            Self::Memory(store) => store.create_target(new).await,
            Self::Online(pg) => pg.create_target(new).await,
        }
    }

    async fn edit_target(
        &self,
        id: htui_core::model::TargetId,
        expected: DateTime<Utc>,
        edit: htui_core::model::TargetEdit,
    ) -> Result<CasOutcome<htui_core::model::Target>> {
        match self {
            Self::Memory(store) => store.edit_target(id, expected, edit).await,
            Self::Online(pg) => pg.edit_target(id, expected, edit).await,
        }
    }

    async fn attach_child_box(
        &self,
        new: htui_core::model::NewChildBox,
    ) -> Result<htui_core::model::AttachedBox> {
        match self {
            Self::Memory(store) => store.attach_child_box(new).await,
            Self::Online(pg) => pg.attach_child_box(new).await,
        }
    }

    async fn bind_remote_box(
        &self,
        new: htui_core::model::NewRemoteBox,
    ) -> Result<htui_core::model::AttachedBox> {
        match self {
            Self::Memory(store) => store.bind_remote_box(new).await,
            Self::Online(pg) => pg.bind_remote_box(new).await,
        }
    }

    async fn bind_remote_container(
        &self,
        new: htui_core::model::NewRemoteContainer,
    ) -> Result<htui_core::model::AttachedBox> {
        match self {
            Self::Memory(store) => store.bind_remote_container(new).await,
            Self::Online(pg) => pg.bind_remote_container(new).await,
        }
    }

    async fn record_target_probe(
        &self,
        probe: &htui_core::model::TargetProbe,
    ) -> Result<htui_core::model::Target> {
        match self {
            Self::Memory(store) => store.record_target_probe(probe).await,
            Self::Online(pg) => pg.record_target_probe(probe).await,
        }
    }

    async fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<htui_core::model::TargetId>,
    ) -> Result<CasOutcome<Project>> {
        match self {
            Self::Memory(store) => store.set_project_target(project, expected, target).await,
            Self::Online(pg) => pg.set_project_target(project, expected, target).await,
        }
    }

    async fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<htui_core::model::TargetId>,
    ) -> Result<CasOutcome<StepGraph>> {
        match self {
            Self::Memory(store) => store.set_graph_target(graph, expected, target).await,
            Self::Online(pg) => pg.set_graph_target(graph, expected, target).await,
        }
    }

    async fn default_target(&self) -> Result<Option<htui_core::model::DefaultTarget>> {
        match self {
            Self::Memory(store) => store.default_target().await,
            Self::Online(pg) => pg.default_target().await,
        }
    }

    async fn set_default_target(
        &self,
        target: Option<htui_core::model::TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<htui_core::model::DefaultTarget>>> {
        match self {
            Self::Memory(store) => store.set_default_target(target, expected).await,
            Self::Online(pg) => pg.set_default_target(target, expected).await,
        }
    }

    async fn retire_target(
        &self,
        id: htui_core::model::TargetId,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<htui_core::model::Target>> {
        match self {
            Self::Memory(store) => store.retire_target(id, expected).await,
            Self::Online(pg) => pg.retire_target(id, expected).await,
        }
    }

    async fn delete_target(&self, id: htui_core::model::TargetId) -> Result<()> {
        match self {
            Self::Memory(store) => store.delete_target(id).await,
            Self::Online(pg) => pg.delete_target(id).await,
        }
    }

    async fn box_target(&self, box_id: BoxId) -> Result<htui_core::model::Target> {
        match self {
            Self::Memory(store) => store.box_target(box_id).await,
            Self::Online(pg) => pg.box_target(box_id).await,
        }
    }

    async fn box_choices(&self, item: ItemId) -> Result<htui_core::model::BoxChoices> {
        match self {
            Self::Memory(store) => store.box_choices(item).await,
            Self::Online(pg) => pg.box_choices(item).await,
        }
    }

    async fn liveness(&self, item: ItemId) -> Result<htui_core::model::LivenessRead> {
        match self {
            Self::Memory(store) => store.liveness(item).await,
            Self::Online(pg) => pg.liveness(item).await,
        }
    }

    async fn start_chat_run(&self, chat: &ChatRunSpec) -> Result<()> {
        match self {
            Self::Memory(store) => store.start_chat_run(chat).await,
            Self::Online(pg) => pg.start_chat_run(chat).await,
        }
    }

    async fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.finish_chat_run(run, step, status, finished_at).await,
            Self::Online(pg) => pg.finish_chat_run(run, step, status, finished_at).await,
        }
    }

    async fn start_coordinator_run(&self, spec: &CoordinatorRunSpec) -> Result<CoordinatorStart> {
        match self {
            Self::Memory(store) => store.start_coordinator_run(spec).await,
            Self::Online(pg) => pg.start_coordinator_run(spec).await,
        }
    }

    async fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> Result<TurnStart> {
        match self {
            Self::Memory(store) => {
                store
                    .start_coordinator_turn(spec, lease, checklist_of)
                    .await
            }
            Self::Online(pg) => pg.start_coordinator_turn(spec, lease, checklist_of).await,
        }
    }

    async fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => {
                store
                    .finish_coordinator_turn(run, owner, status, failure)
                    .await
            }
            Self::Online(pg) => {
                pg.finish_coordinator_turn(run, owner, status, failure)
                    .await
            }
        }
    }

    async fn reap_coordinator_turns(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<Vec<RunId>> {
        match self {
            Self::Memory(store) => store.reap_coordinator_turns(box_id, now).await,
            Self::Online(pg) => pg.reap_coordinator_turns(box_id, now).await,
        }
    }

    async fn checklist_turns_due(&self, box_id: BoxId) -> Result<Vec<ChecklistDue>> {
        match self {
            Self::Memory(store) => store.checklist_turns_due(box_id).await,
            Self::Online(pg) => pg.checklist_turns_due(box_id).await,
        }
    }

    async fn last_coordinator_turn(&self, project: ProjectId) -> Result<Option<CoordinatorTurn>> {
        match self {
            Self::Memory(store) => store.last_coordinator_turn(project).await,
            Self::Online(pg) => pg.last_coordinator_turn(project).await,
        }
    }

    async fn relayed_turns(&self, project: ProjectId, limit: u8) -> Result<Vec<RelayedTurn>> {
        match self {
            Self::Memory(store) => store.relayed_turns(project, limit).await,
            Self::Online(pg) => pg.relayed_turns(project, limit).await,
        }
    }

    async fn coordinator_groups(&self, workspace: WorkspaceId) -> Result<Vec<CoordinatorGroup>> {
        match self {
            Self::Memory(store) => store.coordinator_groups(workspace).await,
            Self::Online(pg) => pg.coordinator_groups(workspace).await,
        }
    }

    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.set_step_prompt(fence, step, digest, trim).await,
            Self::Online(pg) => pg.set_step_prompt(fence, step, digest, trim).await,
        }
    }

    // ---- MOD-15 milestone 1: the hierarchy (plan D2) ---------------------------------------
    //
    // Delegation, as every arm above: a `Writer` decides *which* store, never *what* a write
    // means. The two stores disagree about how all 31 of these are kept — `MemStore` keeps maps,
    // `PgStore` keeps rows — and that disagreement stays in the stores.

    async fn create_workspace(&self, new: NewWorkspace) -> Result<Workspace> {
        match self {
            Self::Memory(store) => store.create_workspace(new).await,
            Self::Online(pg) => pg.create_workspace(new).await,
        }
    }

    async fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> Result<CasOutcome<Workspace>> {
        match self {
            Self::Memory(store) => store.update_workspace(id, expected, patch).await,
            Self::Online(pg) => pg.update_workspace(id, expected, patch).await,
        }
    }

    async fn workspace(&self, id: WorkspaceId) -> Result<Option<Workspace>> {
        match self {
            Self::Memory(store) => store.workspace(id).await,
            Self::Online(pg) => pg.workspace(id).await,
        }
    }

    async fn upsert_workspace_project(&self, link: &WorkspaceProject) -> Result<()> {
        match self {
            Self::Memory(store) => store.upsert_workspace_project(link).await,
            Self::Online(pg) => pg.upsert_workspace_project(link).await,
        }
    }

    async fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.remove_workspace_project(workspace, project).await,
            Self::Online(pg) => pg.remove_workspace_project(workspace, project).await,
        }
    }

    async fn workspace_projects(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceProject>> {
        match self {
            Self::Memory(store) => store.workspace_projects(workspace).await,
            Self::Online(pg) => pg.workspace_projects(workspace).await,
        }
    }

    async fn upsert_workspace_box_path(&self, path: &WorkspaceBoxPath) -> Result<()> {
        match self {
            Self::Memory(store) => store.upsert_workspace_box_path(path).await,
            Self::Online(pg) => pg.upsert_workspace_box_path(path).await,
        }
    }

    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>> {
        match self {
            Self::Memory(store) => store.workspace_box_paths(workspace).await,
            Self::Online(pg) => pg.workspace_box_paths(workspace).await,
        }
    }

    async fn create_project(&self, new: NewProject) -> Result<Project> {
        match self {
            Self::Memory(store) => store.create_project(new).await,
            Self::Online(pg) => pg.create_project(new).await,
        }
    }

    async fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> Result<CasOutcome<Project>> {
        match self {
            Self::Memory(store) => store.update_project(id, expected, patch).await,
            Self::Online(pg) => pg.update_project(id, expected, patch).await,
        }
    }

    async fn create_repo(&self, new: NewRepo) -> Result<Repo> {
        match self {
            Self::Memory(store) => store.create_repo(new).await,
            Self::Online(pg) => pg.create_repo(new).await,
        }
    }

    async fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> Result<CasOutcome<Repo>> {
        match self {
            Self::Memory(store) => store.update_repo(id, expected, patch).await,
            Self::Online(pg) => pg.update_repo(id, expected, patch).await,
        }
    }

    async fn repos(&self, project: ProjectId) -> Result<Vec<Repo>> {
        match self {
            Self::Memory(store) => store.repos(project).await,
            Self::Online(pg) => pg.repos(project).await,
        }
    }

    async fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> Result<CasOutcome<Repo>> {
        match self {
            Self::Memory(store) => store.archive_repo(id, expected, successor).await,
            Self::Online(pg) => pg.archive_repo(id, expected, successor).await,
        }
    }

    async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>> {
        match self {
            Self::Memory(store) => store.repos_with_archived(project).await,
            Self::Online(pg) => pg.repos_with_archived(project).await,
        }
    }

    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> Result<()> {
        match self {
            Self::Memory(store) => store.upsert_repo_box_path(path).await,
            Self::Online(pg) => pg.upsert_repo_box_path(path).await,
        }
    }

    async fn infer_repo_box_path(&self, path: &RepoBoxPath) -> Result<bool> {
        match self {
            Self::Memory(store) => store.infer_repo_box_path(path).await,
            Self::Online(pg) => pg.infer_repo_box_path(path).await,
        }
    }

    async fn repo_box_paths(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        match self {
            Self::Memory(store) => store.repo_box_paths(repo).await,
            Self::Online(pg) => pg.repo_box_paths(repo).await,
        }
    }

    async fn create_item_kind(&self, new: NewItemKind) -> Result<ItemKind> {
        match self {
            Self::Memory(store) => store.create_item_kind(new).await,
            Self::Online(pg) => pg.create_item_kind(new).await,
        }
    }

    async fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> Result<CasOutcome<ItemKind>> {
        match self {
            Self::Memory(store) => store.update_item_kind(id, expected, patch).await,
            Self::Online(pg) => pg.update_item_kind(id, expected, patch).await,
        }
    }

    async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        match self {
            Self::Memory(store) => store.item_kinds(project).await,
            Self::Online(pg) => pg.item_kinds(project).await,
        }
    }

    async fn delete_item_kind(&self, id: ItemKindId) -> Result<()> {
        match self {
            Self::Memory(store) => store.delete_item_kind(id).await,
            Self::Online(pg) => pg.delete_item_kind(id).await,
        }
    }

    async fn create_step_graph(&self, new: NewStepGraph) -> Result<StepGraph> {
        match self {
            Self::Memory(store) => store.create_step_graph(new).await,
            Self::Online(pg) => pg.create_step_graph(new).await,
        }
    }

    async fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> Result<CasOutcome<StepGraph>> {
        match self {
            Self::Memory(store) => store.update_step_graph(id, expected, patch).await,
            Self::Online(pg) => pg.update_step_graph(id, expected, patch).await,
        }
    }

    async fn step_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        match self {
            Self::Memory(store) => store.step_graphs(project).await,
            Self::Online(pg) => pg.step_graphs(project).await,
        }
    }

    async fn usable_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        match self {
            Self::Memory(store) => store.usable_graphs(project).await,
            Self::Online(pg) => pg.usable_graphs(project).await,
        }
    }

    async fn create_phase(&self, phase: &StepGraphPhase) -> Result<StepGraphPhase> {
        match self {
            Self::Memory(store) => store.create_phase(phase).await,
            Self::Online(pg) => pg.create_phase(phase).await,
        }
    }

    async fn create_phase_agents(&self, phase: PhaseId, agents: &[PhaseAgent]) -> Result<()> {
        match self {
            Self::Memory(store) => store.create_phase_agents(phase, agents).await,
            Self::Online(pg) => pg.create_phase_agents(phase, agents).await,
        }
    }

    async fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> Result<CasOutcome<StepGraphPhase>> {
        match self {
            Self::Memory(store) => store.update_phase(id, expected, patch).await,
            Self::Online(pg) => pg.update_phase(id, expected, patch).await,
        }
    }

    async fn phases(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        match self {
            Self::Memory(store) => store.phases(graph).await,
            Self::Online(pg) => pg.phases(graph).await,
        }
    }

    async fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> Result<CasOutcome<GraphBody>> {
        match self {
            Self::Memory(store) => store.replace_graph(graph, expected_revision, body).await,
            Self::Online(pg) => pg.replace_graph(graph, expected_revision, body).await,
        }
    }

    async fn delete_phase(&self, id: PhaseId) -> Result<()> {
        match self {
            Self::Memory(store) => store.delete_phase(id).await,
            Self::Online(pg) => pg.delete_phase(id).await,
        }
    }

    async fn delete_edge(&self, id: EdgeId) -> Result<()> {
        match self {
            Self::Memory(store) => store.delete_edge(id).await,
            Self::Online(pg) => pg.delete_edge(id).await,
        }
    }

    async fn delete_phase_agents(&self, phase: PhaseId) -> Result<()> {
        match self {
            Self::Memory(store) => store.delete_phase_agents(phase).await,
            Self::Online(pg) => pg.delete_phase_agents(phase).await,
        }
    }

    async fn graph_edges(&self, graph: StepGraphId) -> Result<Vec<StepGraphEdge>> {
        match self {
            Self::Memory(store) => store.graph_edges(graph).await,
            Self::Online(pg) => pg.graph_edges(graph).await,
        }
    }

    async fn phase_parts(&self, phase: PhaseId) -> Result<Vec<PhasePart>> {
        match self {
            Self::Memory(store) => store.phase_parts(phase).await,
            Self::Online(pg) => pg.phase_parts(phase).await,
        }
    }

    async fn graph_body(&self, graph: StepGraphId) -> Result<Option<GraphBody>> {
        match self {
            Self::Memory(store) => store.graph_body(graph).await,
            Self::Online(pg) => pg.graph_body(graph).await,
        }
    }

    async fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> Result<CasOutcome<PromptTemplate>> {
        match self {
            Self::Memory(store) => store.append_prompt_template(new, expected).await,
            Self::Online(pg) => pg.append_prompt_template(new, expected).await,
        }
    }

    async fn skills(&self) -> Result<Vec<Skill>> {
        match self {
            Self::Memory(store) => store.skills().await,
            Self::Online(pg) => pg.skills().await,
        }
    }

    async fn skill_versions(&self, skill: SkillId) -> Result<Vec<SkillVersion>> {
        match self {
            Self::Memory(store) => store.skill_versions(skill).await,
            Self::Online(pg) => pg.skill_versions(skill).await,
        }
    }

    async fn skill_bindings(&self, home: BindingHome) -> Result<Vec<Binding>> {
        match self {
            Self::Memory(store) => store.skill_bindings(home).await,
            Self::Online(pg) => pg.skill_bindings(home).await,
        }
    }

    async fn create_skill(&self, new: NewSkill) -> Result<(Skill, SkillVersion)> {
        match self {
            Self::Memory(store) => store.create_skill(new).await,
            Self::Online(pg) => pg.create_skill(new).await,
        }
    }

    async fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> Result<CasOutcome<Skill>> {
        match self {
            Self::Memory(store) => store.update_skill(id, expected, patch).await,
            Self::Online(pg) => pg.update_skill(id, expected, patch).await,
        }
    }

    async fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> Result<CasOutcome<SkillVersion>> {
        match self {
            Self::Memory(store) => store.add_skill_version(skill, expected, new).await,
            Self::Online(pg) => pg.add_skill_version(skill, expected, new).await,
        }
    }

    async fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> Result<CasOutcome<Option<Binding>>> {
        match self {
            Self::Memory(store) => store.set_skill_binding(key, expected, change).await,
            Self::Online(pg) => pg.set_skill_binding(key, expected, change).await,
        }
    }

    async fn mcp_servers(&self) -> Result<Vec<htui_core::model::McpServer>> {
        match self {
            Self::Memory(store) => store.mcp_servers().await,
            Self::Online(pg) => pg.mcp_servers().await,
        }
    }

    async fn create_mcp_server(
        &self,
        new: htui_core::model::NewMcpServer,
    ) -> Result<htui_core::model::McpServer> {
        match self {
            Self::Memory(store) => store.create_mcp_server(new).await,
            Self::Online(pg) => pg.create_mcp_server(new).await,
        }
    }

    async fn update_mcp_server(
        &self,
        id: htui_core::model::McpServerId,
        expected: DateTime<Utc>,
        patch: htui_core::model::McpServerPatch,
    ) -> Result<CasOutcome<htui_core::model::McpServer>> {
        match self {
            Self::Memory(store) => store.update_mcp_server(id, expected, patch).await,
            Self::Online(pg) => pg.update_mcp_server(id, expected, patch).await,
        }
    }

    async fn delete_mcp_server(&self, id: htui_core::model::McpServerId) -> Result<u64> {
        match self {
            Self::Memory(store) => store.delete_mcp_server(id).await,
            Self::Online(pg) => pg.delete_mcp_server(id).await,
        }
    }

    async fn commands(&self) -> Result<Vec<htui_core::model::Command>> {
        match self {
            Self::Memory(store) => store.commands().await,
            Self::Online(pg) => pg.commands().await,
        }
    }

    async fn create_command(
        &self,
        new: htui_core::model::NewCommand,
    ) -> Result<htui_core::model::Command> {
        match self {
            Self::Memory(store) => store.create_command(new).await,
            Self::Online(pg) => pg.create_command(new).await,
        }
    }

    async fn update_command(
        &self,
        id: htui_core::model::CommandId,
        expected: DateTime<Utc>,
        patch: htui_core::model::CommandPatch,
    ) -> Result<CasOutcome<htui_core::model::Command>> {
        match self {
            Self::Memory(store) => store.update_command(id, expected, patch).await,
            Self::Online(pg) => pg.update_command(id, expected, patch).await,
        }
    }

    async fn delete_command(&self, id: htui_core::model::CommandId) -> Result<u64> {
        match self {
            Self::Memory(store) => store.delete_command(id).await,
            Self::Online(pg) => pg.delete_command(id).await,
        }
    }

    async fn env_presets(&self) -> Result<Vec<htui_core::model::EnvPreset>> {
        match self {
            Self::Memory(store) => store.env_presets().await,
            Self::Online(pg) => pg.env_presets().await,
        }
    }

    async fn create_env_preset(
        &self,
        new: htui_core::model::NewEnvPreset,
    ) -> Result<htui_core::model::EnvPreset> {
        match self {
            Self::Memory(store) => store.create_env_preset(new).await,
            Self::Online(pg) => pg.create_env_preset(new).await,
        }
    }

    async fn update_env_preset(
        &self,
        id: htui_core::model::EnvPresetId,
        expected: DateTime<Utc>,
        patch: htui_core::model::EnvPresetPatch,
    ) -> Result<CasOutcome<htui_core::model::EnvPreset>> {
        match self {
            Self::Memory(store) => store.update_env_preset(id, expected, patch).await,
            Self::Online(pg) => pg.update_env_preset(id, expected, patch).await,
        }
    }

    async fn delete_env_preset(&self, id: htui_core::model::EnvPresetId) -> Result<u64> {
        match self {
            Self::Memory(store) => store.delete_env_preset(id).await,
            Self::Online(pg) => pg.delete_env_preset(id).await,
        }
    }

    async fn personas(&self) -> Result<Vec<Persona>> {
        match self {
            Self::Memory(store) => store.personas().await,
            Self::Online(pg) => pg.personas().await,
        }
    }

    async fn create_persona(&self, new: NewPersona) -> Result<Persona> {
        match self {
            Self::Memory(store) => store.create_persona(new).await,
            Self::Online(pg) => pg.create_persona(new).await,
        }
    }

    async fn update_persona(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> Result<CasOutcome<Persona>> {
        match self {
            Self::Memory(store) => store.update_persona(id, expected, patch).await,
            Self::Online(pg) => pg.update_persona(id, expected, patch).await,
        }
    }

    async fn delete_persona(&self, id: PersonaId) -> Result<()> {
        match self {
            Self::Memory(store) => store.delete_persona(id).await,
            Self::Online(pg) => pg.delete_persona(id).await,
        }
    }

    async fn project_types(&self) -> Result<Vec<htui_core::model::ProjectType>> {
        match self {
            Self::Memory(store) => store.project_types().await,
            Self::Online(pg) => pg.project_types().await,
        }
    }

    async fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<StoredSetting>> {
        match self {
            Self::Memory(store) => store.set_setting(rung, key, value, expected).await,
            Self::Online(pg) => pg.set_setting(rung, key, value, expected).await,
        }
    }

    async fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>> {
        match self {
            Self::Memory(store) => store.clear_setting(rung, key, expected).await,
            Self::Online(pg) => pg.clear_setting(rung, key, expected).await,
        }
    }

    async fn setting(&self, rung: SettingRung, key: SettingKey) -> Result<Option<StoredSetting>> {
        match self {
            Self::Memory(store) => store.setting(rung, key).await,
            Self::Online(pg) => pg.setting(rung, key).await,
        }
    }

    async fn queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>> {
        match self {
            Self::Memory(store) => store.queue_setting(target, key).await,
            Self::Online(pg) => pg.queue_setting(target, key).await,
        }
    }

    async fn set_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        match self {
            Self::Memory(store) => store.set_queue_setting(target, key, value, expected).await,
            Self::Online(pg) => pg.set_queue_setting(target, key, value, expected).await,
        }
    }

    async fn clear_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        match self {
            Self::Memory(store) => store.clear_queue_setting(target, key, expected).await,
            Self::Online(pg) => pg.clear_queue_setting(target, key, expected).await,
        }
    }

    async fn delete_reach(&self, target: DeleteTarget) -> Result<Option<DeleteReach>> {
        match self {
            Self::Memory(store) => store.delete_reach(target).await,
            Self::Online(pg) => pg.delete_reach(target).await,
        }
    }

    async fn delete_workspace(&self, id: WorkspaceId) -> Result<DeleteReach> {
        match self {
            Self::Memory(store) => store.delete_workspace(id).await,
            Self::Online(pg) => pg.delete_workspace(id).await,
        }
    }

    async fn delete_project(&self, id: ProjectId) -> Result<DeleteReach> {
        match self {
            Self::Memory(store) => store.delete_project(id).await,
            Self::Online(pg) => pg.delete_project(id).await,
        }
    }

    // ---- ANA-2 §8's eighteen run writers (MOD-4 milestone 1, plan D1) -------------------------
    //
    // Delegation, for the reason above.

    async fn create_run(&self, new: NewRun) -> Result<Run> {
        match self {
            Self::Memory(store) => store.create_run(new).await,
            Self::Online(pg) => pg.create_run(new).await,
        }
    }

    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        match self {
            Self::Memory(store) => store.claim_run(run, box_id, owner, at, ttl).await,
            Self::Online(pg) => pg.claim_run(run, box_id, owner, at, ttl).await,
        }
    }

    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> Result<bool> {
        match self {
            Self::Memory(store) => store.refresh_lease(run, owner, ttl).await,
            Self::Online(pg) => pg.refresh_lease(run, owner, ttl).await,
        }
    }

    async fn adopt_runs(&self, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Vec<Run>> {
        match self {
            Self::Memory(store) => store.adopt_runs(box_id, owner, ttl).await,
            Self::Online(pg) => pg.adopt_runs(box_id, owner, ttl).await,
        }
    }

    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.take_lease(run, box_id, owner, ttl).await,
            Self::Online(pg) => pg.take_lease(run, box_id, owner, ttl).await,
        }
    }

    async fn release_lease(&self, run: RunId, owner: Uuid) -> Result<bool> {
        match self {
            Self::Memory(store) => store.release_lease(run, owner).await,
            Self::Online(pg) => pg.release_lease(run, owner).await,
        }
    }

    async fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<WorkspaceStop> {
        match self {
            Self::Memory(store) => store.stop_workspace(workspace, mode, by, at).await,
            Self::Online(pg) => pg.stop_workspace(workspace, mode, by, at).await,
        }
    }

    async fn workspace_stop(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceStop>> {
        match self {
            Self::Memory(store) => store.workspace_stop(workspace).await,
            Self::Online(pg) => pg.workspace_stop(workspace).await,
        }
    }

    async fn resume_workspace(&self, workspace: WorkspaceId) -> Result<bool> {
        match self {
            Self::Memory(store) => store.resume_workspace(workspace).await,
            Self::Online(pg) => pg.resume_workspace(workspace).await,
        }
    }

    async fn workspace_live_runs(&self, workspace: WorkspaceId) -> Result<Vec<Run>> {
        match self {
            Self::Memory(store) => store.workspace_live_runs(workspace).await,
            Self::Online(pg) => pg.workspace_live_runs(workspace).await,
        }
    }

    async fn workspace_run_counts(&self) -> Result<Vec<WorkspaceRunCounts>> {
        match self {
            Self::Memory(store) => store.workspace_run_counts().await,
            Self::Online(pg) => pg.workspace_run_counts().await,
        }
    }

    async fn stop_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        match self {
            Self::Memory(store) => store.stop_run(run, owner).await,
            Self::Online(pg) => pg.stop_run(run, owner).await,
        }
    }

    async fn pending_resumes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        match self {
            Self::Memory(store) => store.pending_resumes(box_id).await,
            Self::Online(pg) => pg.pending_resumes(box_id).await,
        }
    }

    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.resume_run(run, box_id, owner, ttl).await,
            Self::Online(pg) => pg.resume_run(run, box_id, owner, ttl).await,
        }
    }

    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.cancel_stopped_run(run, box_id, at).await,
            Self::Online(pg) => pg.cancel_stopped_run(run, box_id, at).await,
        }
    }

    async fn item_children(&self, parent: ItemId) -> Result<Vec<ItemSummary>> {
        match self {
            Self::Memory(store) => store.item_children(parent).await,
            Self::Online(pg) => pg.item_children(parent).await,
        }
    }

    async fn child_runs(&self, parent: RunId) -> Result<Vec<Run>> {
        match self {
            Self::Memory(store) => store.child_runs(parent).await,
            Self::Online(pg) => pg.child_runs(parent).await,
        }
    }

    async fn wait_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        match self {
            Self::Memory(store) => store.wait_run(run, owner).await,
            Self::Online(pg) => pg.wait_run(run, owner).await,
        }
    }

    async fn pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        match self {
            Self::Memory(store) => store.pending_wakes(box_id).await,
            Self::Online(pg) => pg.pending_wakes(box_id).await,
        }
    }

    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        match self {
            Self::Memory(store) => store.wake_run(run, box_id, owner, ttl).await,
            Self::Online(pg) => pg.wake_run(run, box_id, owner, ttl).await,
        }
    }

    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.cancel_waiting_run(run, box_id, at).await,
            Self::Online(pg) => pg.cancel_waiting_run(run, box_id, at).await,
        }
    }

    async fn create_step(&self, new: NewRunStep) -> Result<RunStep> {
        match self {
            Self::Memory(store) => store.create_step(new).await,
            Self::Online(pg) => pg.create_step(new).await,
        }
    }

    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.transition_run(run, from, to, at).await,
            Self::Online(pg) => pg.transition_run(run, from, to, at).await,
        }
    }

    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.transition_step(step, from, to, at).await,
            Self::Online(pg) => pg.transition_step(step, from, to, at).await,
        }
    }

    async fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.finish_step(fence, step, outcome).await,
            Self::Online(pg) => pg.finish_step(fence, step, outcome).await,
        }
    }

    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool> {
        match self {
            Self::Memory(store) => store.interrupt_step(step, note, at).await,
            Self::Online(pg) => pg.interrupt_step(step, note, at).await,
        }
    }

    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.answer_gate(step, outcome, note, at).await,
            Self::Online(pg) => pg.answer_gate(step, outcome, note, at).await,
        }
    }

    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => {
                store
                    .select_fanout(run, position, attempt, winner, reason)
                    .await
            }
            Self::Online(pg) => {
                pg.select_fanout(run, position, attempt, winner, reason)
                    .await
            }
        }
    }

    async fn supersede_step(&self, step: StepId) -> Result<()> {
        match self {
            Self::Memory(store) => store.supersede_step(step).await,
            Self::Online(pg) => pg.supersede_step(step).await,
        }
    }

    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.upsert_step_tree(fence, step, trees).await,
            Self::Online(pg) => pg.upsert_step_tree(fence, step, trees).await,
        }
    }

    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()> {
        match self {
            Self::Memory(store) => store.set_isolation_path(fence, step, path).await,
            Self::Online(pg) => pg.set_isolation_path(fence, step, path).await,
        }
    }

    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => {
                store
                    .record_folder_sync(fence, step, repo, files_changed)
                    .await
            }
            Self::Online(pg) => {
                pg.record_folder_sync(fence, step, repo, files_changed)
                    .await
            }
        }
    }

    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.record_commits(fence, step, commits).await,
            Self::Online(pg) => pg.record_commits(fence, step, commits).await,
        }
    }

    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool> {
        match self {
            Self::Memory(store) => store.record_branch(fence, step, branch).await,
            Self::Online(pg) => pg.record_branch(fence, step, branch).await,
        }
    }

    async fn insert_run_plan(
        &self,
        fence: StepFence,
        plan: htui_core::model::NewRunPlan,
    ) -> Result<htui_core::model::RunPlan> {
        match self {
            Self::Memory(store) => store.insert_run_plan(fence, plan).await,
            Self::Online(pg) => pg.insert_run_plan(fence, plan).await,
        }
    }

    async fn admit_plan(
        &self,
        fence: StepFence,
        admission: htui_core::model::PlanAdmission,
    ) -> Result<htui_core::model::RunPlan> {
        match self {
            Self::Memory(store) => store.admit_plan(fence, admission).await,
            Self::Online(pg) => pg.admit_plan(fence, admission).await,
        }
    }

    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32> {
        match self {
            Self::Memory(store) => store.abandon_plans(fence, planner_step).await,
            Self::Online(pg) => pg.abandon_plans(fence, planner_step).await,
        }
    }

    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun> {
        match self {
            Self::Memory(store) => store.record_command_run(new).await,
            Self::Online(pg) => pg.record_command_run(new).await,
        }
    }

    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>> {
        match self {
            Self::Memory(store) => store.command_runs(step).await,
            Self::Online(pg) => pg.command_runs(step).await,
        }
    }

    async fn write_document(&self, new: NewDocument) -> Result<Document> {
        match self {
            Self::Memory(store) => store.write_document(new).await,
            Self::Online(pg) => pg.write_document(new).await,
        }
    }

    async fn write_owner_document(
        &self,
        new: htui_core::model::NewOwnerDocument,
    ) -> Result<htui_core::model::OwnerDocument> {
        match self {
            Self::Memory(store) => store.write_owner_document(new).await,
            Self::Online(pg) => pg.write_owner_document(new).await,
        }
    }

    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()> {
        match self {
            Self::Memory(store) => store.promote_step(step, at).await,
            Self::Online(pg) => pg.promote_step(step, at).await,
        }
    }

    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()> {
        match self {
            Self::Memory(store) => store.record_opening(step, opening).await,
            Self::Online(pg) => pg.record_opening(step, opening).await,
        }
    }

    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.pass_step(fence, step, note, at).await,
            Self::Online(pg) => pg.pass_step(fence, step, note, at).await,
        }
    }

    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome> {
        match self {
            Self::Memory(store) => store.park_step(fence, step).await,
            Self::Online(pg) => pg.park_step(fence, step).await,
        }
    }

    async fn fail_run(&self, run: RunId, failure: &str, at: DateTime<Utc>) -> Result<()> {
        match self {
            Self::Memory(store) => store.fail_run(run, failure, at).await,
            Self::Online(pg) => pg.fail_run(run, failure, at).await,
        }
    }

    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.finish_run(run, to, failure, at).await,
            Self::Online(pg) => pg.finish_run(run, to, failure, at).await,
        }
    }

    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>> {
        match self {
            Self::Memory(store) => store.integrations(run).await,
            Self::Online(pg) => pg.integrations(run).await,
        }
    }

    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>> {
        match self {
            Self::Memory(store) => store.take_integrations(box_id, owner, ttl, run).await,
            Self::Online(pg) => pg.take_integrations(box_id, owner, ttl, run).await,
        }
    }

    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.settle_integration(run, repo, owner, outcome).await,
            Self::Online(pg) => pg.settle_integration(run, repo, owner, outcome).await,
        }
    }

    async fn retry_landing(&self, run: RunId) -> Result<usize> {
        match self {
            Self::Memory(store) => store.retry_landing(run).await,
            Self::Online(pg) => pg.retry_landing(run).await,
        }
    }

    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool> {
        match self {
            Self::Memory(store) => store.record_prepared(fence, row).await,
            Self::Online(pg) => pg.record_prepared(fence, row).await,
        }
    }

    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>> {
        match self {
            Self::Memory(store) => store.run_collects(run).await,
            Self::Online(pg) => pg.run_collects(run).await,
        }
    }

    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize> {
        match self {
            Self::Memory(store) => store.await_collect(fence, run).await,
            Self::Online(pg) => pg.await_collect(fence, run).await,
        }
    }

    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect> {
        match self {
            Self::Memory(store) => store.request_collect(run, consents, user, at).await,
            Self::Online(pg) => pg.request_collect(run, consents, user, at).await,
        }
    }

    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        match self {
            Self::Memory(store) => store.pending_collects(box_id).await,
            Self::Online(pg) => pg.pending_collects(box_id).await,
        }
    }

    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.settle_collect(fence, run, repo, outcome, at).await,
            Self::Online(pg) => pg.settle_collect(fence, run, repo, outcome, at).await,
        }
    }

    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        match self {
            Self::Memory(store) => {
                store
                    .close_out(item, resolution, names, summary, commits)
                    .await
            }
            Self::Online(pg) => {
                pg.close_out(item, resolution, names, summary, commits)
                    .await
            }
        }
    }

    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        match self {
            Self::Memory(store) => {
                store
                    .close_out_accepted(item, accept, summary, commits)
                    .await
            }
            Self::Online(pg) => pg.close_out_accepted(item, accept, summary, commits).await,
        }
    }

    async fn add_note(&self, note: NewNote) -> Result<Note> {
        match self {
            Self::Memory(store) => store.add_note(note).await,
            Self::Online(pg) => pg.add_note(note).await,
        }
    }

    // ---- MOD-11 (plan D13, B-4): the agent writes ----

    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document> {
        match self {
            Self::Memory(store) => store.write_step_document(fence, new).await,
            Self::Online(pg) => pg.write_step_document(fence, new).await,
        }
    }

    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note> {
        match self {
            Self::Memory(store) => store.add_step_note(fence, note).await,
            Self::Online(pg) => pg.add_step_note(fence, note).await,
        }
    }

    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink> {
        match self {
            Self::Memory(store) => store.propose_link(fence, link).await,
            Self::Online(pg) => pg.propose_link(fence, link).await,
        }
    }

    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink> {
        match self {
            Self::Memory(store) => store.withdraw_link(fence, link).await,
            Self::Online(pg) => pg.withdraw_link(fence, link).await,
        }
    }

    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink> {
        match self {
            Self::Memory(store) => store.propose_document_link(fence, link).await,
            Self::Online(pg) => pg.propose_document_link(fence, link).await,
        }
    }

    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink> {
        match self {
            Self::Memory(store) => store.withdraw_document_link(fence, link).await,
            Self::Online(pg) => pg.withdraw_document_link(fence, link).await,
        }
    }

    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>> {
        match self {
            Self::Memory(store) => store.item_by_key(project, key).await,
            Self::Online(pg) => pg.item_by_key(project, key).await,
        }
    }

    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool> {
        match self {
            Self::Memory(store) => store.lease_holds(run, fence).await,
            Self::Online(pg) => pg.lease_holds(run, fence).await,
        }
    }

    // ---- MOD-11 M4 (plan D14): the command queue ----

    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun> {
        match self {
            Self::Memory(store) => store.enqueue_command(new).await,
            Self::Online(pg) => pg.enqueue_command(new).await,
        }
    }
    async fn claim_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        match self {
            Self::Memory(store) => store.claim_command(id, claimant, limit).await,
            Self::Online(pg) => pg.claim_command(id, claimant, limit).await,
        }
    }
    async fn beat_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.beat_command(id, claimant).await,
            Self::Online(pg) => pg.beat_command(id, claimant).await,
        }
    }
    async fn finish_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        status: htui_core::model::CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => {
                store
                    .finish_command(id, claimant, status, exit_code, output)
                    .await
            }
            Self::Online(pg) => {
                pg.finish_command(id, claimant, status, exit_code, output)
                    .await
            }
        }
    }
    async fn cancel_command(&self, id: htui_core::model::CommandRunId) -> Result<bool> {
        match self {
            Self::Memory(store) => store.cancel_command(id).await,
            Self::Online(pg) => pg.cancel_command(id).await,
        }
    }
    async fn put_command_log(&self, log: htui_core::model::CommandLog) -> Result<()> {
        match self {
            Self::Memory(store) => store.put_command_log(log).await,
            Self::Online(pg) => pg.put_command_log(log).await,
        }
    }
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<htui_core::model::CommandRunId>,
    ) -> Result<Option<htui_core::model::StoredCommandLog>> {
        match self {
            Self::Memory(store) => store.command_log_of_run(run, id).await,
            Self::Online(pg) => pg.command_log_of_run(run, id).await,
        }
    }

    // ---- ANA-11 §5.1: requirements and citations (MOD-38) ----

    async fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> Result<CasOutcome<RequirementSpec>> {
        match self {
            Self::Memory(store) => {
                store
                    .set_requirement_spec(project, expected_version, owner_id, preamble)
                    .await
            }
            Self::Online(pg) => {
                pg.set_requirement_spec(project, expected_version, owner_id, preamble)
                    .await
            }
        }
    }

    async fn create_requirement_area(&self, new: NewRequirementArea) -> Result<RequirementArea> {
        match self {
            Self::Memory(store) => store.create_requirement_area(new).await,
            Self::Online(pg) => pg.create_requirement_area(new).await,
        }
    }

    async fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> Result<Requirement> {
        match self {
            Self::Memory(store) => store.mint_requirement(area, new).await,
            Self::Online(pg) => pg.mint_requirement(area, new).await,
        }
    }

    async fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> Result<Vec<Requirement>> {
        match self {
            Self::Memory(store) => store.mint_requirements(batch).await,
            Self::Online(pg) => pg.mint_requirements(batch).await,
        }
    }

    async fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> Result<RequirementUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .amend_requirement(id, expected_version, patch, amended_by)
                    .await
            }
            Self::Online(pg) => {
                pg.amend_requirement(id, expected_version, patch, amended_by)
                    .await
            }
        }
    }

    async fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<RequirementUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .withdraw_requirement(id, expected_version, withdrawn_by, author_id, box_id)
                    .await
            }
            Self::Online(pg) => {
                pg.withdraw_requirement(id, expected_version, withdrawn_by, author_id, box_id)
                    .await
            }
        }
    }

    async fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> Result<ItemRequirement> {
        match self {
            Self::Memory(store) => store.cite(item, requirement, kind, proposed_by).await,
            Self::Online(pg) => pg.cite(item, requirement, kind, proposed_by).await,
        }
    }

    async fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<()> {
        match self {
            Self::Memory(store) => store.uncite(item, requirement, kind).await,
            Self::Online(pg) => pg.uncite(item, requirement, kind).await,
        }
    }

    async fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<ItemRequirement> {
        match self {
            Self::Memory(store) => store.reconfirm(item, requirement, kind).await,
            Self::Online(pg) => pg.reconfirm(item, requirement, kind).await,
        }
    }

    // -- MOD-42: the permission and control relay (plan D1-D5, D12-D14)

    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId> {
        match self {
            Self::Memory(store) => store.open_permission(open).await,
            Self::Online(pg) => pg.open_permission(open).await,
        }
    }

    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>> {
        match self {
            Self::Memory(store) => store.permission(id).await,
            Self::Online(pg) => pg.permission(id).await,
        }
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>> {
        match self {
            Self::Memory(store) => store.apply_permission(id, owner).await,
            Self::Online(pg) => pg.apply_permission(id, owner).await,
        }
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64> {
        match self {
            Self::Memory(store) => store.settle_permissions(session, to).await,
            Self::Online(pg) => pg.settle_permissions(session, to).await,
        }
    }

    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest> {
        match self {
            Self::Memory(store) => store.request_cancel(run, user, box_id).await,
            Self::Online(pg) => pg.request_cancel(run, user, box_id).await,
        }
    }

    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>> {
        match self {
            Self::Memory(store) => store.pending_commands(owner, box_id).await,
            Self::Online(pg) => pg.pending_commands(owner, box_id).await,
        }
    }

    async fn pending_stops(&self, owner: Uuid) -> Result<Vec<PendingStop>> {
        match self {
            Self::Memory(store) => store.pending_stops(owner).await,
            Self::Online(pg) => pg.pending_stops(owner).await,
        }
    }

    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.resolve_command(id, to, resolution).await,
            Self::Online(pg) => pg.resolve_command(id, to, resolution).await,
        }
    }

    async fn relay_view(&self, item: ItemId) -> Result<RelayView> {
        match self {
            Self::Memory(store) => store.relay_view(item).await,
            Self::Online(pg) => pg.relay_view(item).await,
        }
    }

    async fn answer_permission(
        &self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
    ) -> Result<AnswerOutcome> {
        match self {
            Self::Memory(store) => store.answer_permission(id, option_id, user, box_id).await,
            Self::Online(pg) => pg.answer_permission(id, option_id, user, box_id).await,
        }
    }

    async fn open_permissions(&self, scope: &Scope) -> Result<Vec<WaitingPermission>> {
        match self {
            Self::Memory(store) => store.open_permissions(scope).await,
            Self::Online(pg) => pg.open_permissions(scope).await,
        }
    }

    // -- MOD-163 M1: project memory entries (plan D3-D6)

    async fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> Result<MemoryEntry> {
        match self {
            Self::Memory(store) => store.create_memory_entry(project, new).await,
            Self::Online(pg) => pg.create_memory_entry(project, new).await,
        }
    }

    async fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => store.amend_memory_entry(id, expected_version, patch).await,
            Self::Online(pg) => pg.amend_memory_entry(id, expected_version, patch).await,
        }
    }

    async fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .retire_memory_entry(id, expected_version, author_id, box_id)
                    .await
            }
            Self::Online(pg) => {
                pg.retire_memory_entry(id, expected_version, author_id, box_id)
                    .await
            }
        }
    }

    async fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> Result<MemorySupersede> {
        match self {
            Self::Memory(store) => {
                store
                    .supersede_memory_entry(old, expected_version, new)
                    .await
            }
            Self::Online(pg) => pg.supersede_memory_entry(old, expected_version, new).await,
        }
    }

    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite> {
        match self {
            Self::Memory(store) => store.write_run_memory(fence, step, new).await,
            Self::Online(pg) => pg.write_run_memory(fence, step, new).await,
        }
    }

    // -- MOD-166 M1: memory freshness (blueprint D4)

    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>> {
        match self {
            Self::Memory(store) => store.requirement_versions(ids).await,
            Self::Online(pg) => pg.requirement_versions(ids).await,
        }
    }

    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .flag_memory_suspect(id, expected_version, reason, box_id, at)
                    .await
            }
            Self::Online(pg) => {
                pg.flag_memory_suspect(id, expected_version, reason, box_id, at)
                    .await
            }
        }
    }

    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .auto_retire_memory(id, expected_version, period, box_id, at)
                    .await
            }
            Self::Online(pg) => {
                pg.auto_retire_memory(id, expected_version, period, box_id, at)
                    .await
            }
        }
    }

    async fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .reconfirm_memory_entry(id, expected_version, reconfirm)
                    .await
            }
            Self::Online(pg) => {
                pg.reconfirm_memory_entry(id, expected_version, reconfirm)
                    .await
            }
        }
    }

    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .revalidate_memory_entry(fence, step, id, expected_version, answer)
                    .await
            }
            Self::Online(pg) => {
                pg.revalidate_memory_entry(fence, step, id, expected_version, answer)
                    .await
            }
        }
    }

    async fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .set_memory_trusted(id, expected_version, trusted, author_id, box_id)
                    .await
            }
            Self::Online(pg) => {
                pg.set_memory_trusted(id, expected_version, trusted, author_id, box_id)
                    .await
            }
        }
    }

    async fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: htui_core::model::MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        match self {
            Self::Memory(store) => {
                store
                    .set_memory_facts(id, expected_version, facts, author_id, box_id)
                    .await
            }
            Self::Online(pg) => {
                pg.set_memory_facts(id, expected_version, facts, author_id, box_id)
                    .await
            }
        }
    }

    async fn memory_showings(
        &self,
        id: MemoryEntryId,
    ) -> Result<Vec<htui_core::model::MemoryShowing>> {
        match self {
            Self::Memory(store) => store.memory_showings(id).await,
            Self::Online(pg) => pg.memory_showings(id).await,
        }
    }

    // -- MOD-70: follow-ups for engine steps (plan D1-D5, D9)

    async fn request_follow_up(&self, new: NewFollowUp) -> Result<FollowUpRequest> {
        match self {
            Self::Memory(store) => store.request_follow_up(new).await,
            Self::Online(pg) => pg.request_follow_up(new).await,
        }
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool> {
        match self {
            Self::Memory(store) => store.open_follow_ups(run, step, session, owner).await,
            Self::Online(pg) => pg.open_follow_ups(run, step, session, owner).await,
        }
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>> {
        match self {
            Self::Memory(store) => store.next_follow_up(step, session).await,
            Self::Online(pg) => pg.next_follow_up(step, session).await,
        }
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome> {
        match self {
            Self::Memory(store) => store.settle_follow_up(id, owner, to).await,
            Self::Online(pg) => pg.settle_follow_up(id, owner, to).await,
        }
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64> {
        match self {
            Self::Memory(store) => store.close_follow_ups(step, session, reason).await,
            Self::Online(pg) => pg.close_follow_ups(step, session, reason).await,
        }
    }

    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64> {
        match self {
            Self::Memory(store) => store.close_dropped_follow_ups(run, owner, reason).await,
            Self::Online(pg) => pg.close_dropped_follow_ups(run, owner, reason).await,
        }
    }
}

/// MOD-112 M5 plan D4: the draft store, each method forwarded to its arm by path, as the
/// worker traits' `read_reach` is.
impl htui_core::store::DraftStore for Writer {
    async fn propose_draft(
        &self,
        fence: StepFence,
        new: htui_core::model::NewDraft,
    ) -> Result<htui_core::model::Draft> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::propose_draft(store, fence, new).await
            }
            Self::Online(pg) => htui_core::store::DraftStore::propose_draft(pg, fence, new).await,
        }
    }

    async fn run_drafts(&self, run: RunId) -> Result<Vec<htui_core::model::Draft>> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::run_drafts(store, run).await,
            Self::Online(pg) => htui_core::store::DraftStore::run_drafts(pg, run).await,
        }
    }

    async fn draft(
        &self,
        id: htui_core::model::DraftId,
    ) -> Result<Option<htui_core::model::Draft>> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::draft(store, id).await,
            Self::Online(pg) => htui_core::store::DraftStore::draft(pg, id).await,
        }
    }

    async fn draft_of_item(&self, item: ItemId) -> Result<Option<htui_core::model::Draft>> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::draft_of_item(store, item).await,
            Self::Online(pg) => htui_core::store::DraftStore::draft_of_item(pg, item).await,
        }
    }

    async fn pending_drafts(&self, scope: &Scope) -> Result<Vec<htui_core::model::WaitingDraft>> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::pending_drafts(store, scope).await,
            Self::Online(pg) => htui_core::store::DraftStore::pending_drafts(pg, scope).await,
        }
    }

    async fn accept_draft(
        &self,
        accept: htui_core::model::AcceptDraft,
    ) -> Result<htui_core::model::AcceptedDraft> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::accept_draft(store, accept).await,
            Self::Online(pg) => htui_core::store::DraftStore::accept_draft(pg, accept).await,
        }
    }

    async fn reject_draft(
        &self,
        id: htui_core::model::DraftId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<htui_core::model::Draft> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::reject_draft(store, id, by, reason).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::reject_draft(pg, id, by, reason).await
            }
        }
    }

    async fn close_out_with_follow_ups(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &htui_core::model::CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<htui_core::model::CloseOutWritten> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::close_out_with_follow_ups(
                    store, item, accept, follow_ups, summary, commits,
                )
                .await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::close_out_with_follow_ups(
                    pg, item, accept, follow_ups, summary, commits,
                )
                .await
            }
        }
    }

    async fn propose_follow_up(
        &self,
        fence: StepFence,
        new: htui_core::model::NewDraft,
        for_item: ItemId,
    ) -> Result<htui_core::model::Draft> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::propose_follow_up(store, fence, new, for_item).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::propose_follow_up(pg, fence, new, for_item).await
            }
        }
    }

    async fn propose_resolution(
        &self,
        fence: StepFence,
        new: htui_core::model::NewStatusRequest,
        for_item: ItemId,
    ) -> Result<htui_core::model::StatusRequest> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::propose_resolution(store, fence, new, for_item).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::propose_resolution(pg, fence, new, for_item).await
            }
        }
    }

    async fn follow_ups_for(&self, item: ItemId) -> Result<Vec<htui_core::model::Draft>> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::follow_ups_for(store, item).await,
            Self::Online(pg) => htui_core::store::DraftStore::follow_ups_for(pg, item).await,
        }
    }

    async fn propose_citation(
        &self,
        fence: StepFence,
        new: htui_core::model::NewCitationProposal,
    ) -> Result<htui_core::model::CitationProposal> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::propose_citation(store, fence, new).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::propose_citation(pg, fence, new).await
            }
        }
    }

    async fn item_citation_proposals(
        &self,
        item: ItemId,
    ) -> Result<Vec<htui_core::model::CitationProposal>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::item_citation_proposals(store, item).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::item_citation_proposals(pg, item).await
            }
        }
    }

    async fn propose_requirement_draft(
        &self,
        fence: StepFence,
        new: htui_core::model::NewRequirementDraft,
    ) -> Result<htui_core::model::StoredRequirementDraft> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::propose_requirement_draft(store, fence, new).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::propose_requirement_draft(pg, fence, new).await
            }
        }
    }

    async fn run_requirement_drafts(
        &self,
        run: RunId,
    ) -> Result<Vec<htui_core::model::StoredRequirementDraft>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::run_requirement_drafts(store, run).await
            }
            Self::Online(pg) => htui_core::store::DraftStore::run_requirement_drafts(pg, run).await,
        }
    }

    async fn requirement_draft(
        &self,
        id: htui_core::model::DraftId,
    ) -> Result<Option<htui_core::model::StoredRequirementDraft>> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::requirement_draft(store, id).await,
            Self::Online(pg) => htui_core::store::DraftStore::requirement_draft(pg, id).await,
        }
    }

    async fn pending_requirement_drafts(
        &self,
        scope: &Scope,
    ) -> Result<Vec<htui_core::model::WaitingDraft>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::pending_requirement_drafts(store, scope).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::pending_requirement_drafts(pg, scope).await
            }
        }
    }

    async fn requirement_drafts_touching(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<htui_core::model::StoredRequirementDraft>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::requirement_drafts_touching(store, projects).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::requirement_drafts_touching(pg, projects).await
            }
        }
    }

    async fn accept_requirement_draft(
        &self,
        accept: htui_core::model::AcceptRequirementDraft,
    ) -> Result<htui_core::model::AcceptedRequirementDraft> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::accept_requirement_draft(store, accept).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::accept_requirement_draft(pg, accept).await
            }
        }
    }

    async fn reject_requirement_draft(
        &self,
        id: htui_core::model::DraftId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<htui_core::model::StoredRequirementDraft> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::reject_requirement_draft(store, id, by, reason).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::reject_requirement_draft(pg, id, by, reason).await
            }
        }
    }

    async fn propose_status_request(
        &self,
        fence: StepFence,
        new: htui_core::model::NewStatusRequest,
    ) -> Result<htui_core::model::StatusRequest> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::propose_status_request(store, fence, new).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::propose_status_request(pg, fence, new).await
            }
        }
    }

    async fn run_status_requests(
        &self,
        run: RunId,
    ) -> Result<Vec<htui_core::model::StatusRequest>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::run_status_requests(store, run).await
            }
            Self::Online(pg) => htui_core::store::DraftStore::run_status_requests(pg, run).await,
        }
    }

    async fn item_pending_status_requests(
        &self,
        item: ItemId,
    ) -> Result<Vec<htui_core::model::StatusRequest>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::item_pending_status_requests(store, item).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::item_pending_status_requests(pg, item).await
            }
        }
    }

    async fn status_request(
        &self,
        id: htui_core::model::StatusRequestId,
    ) -> Result<Option<htui_core::model::StatusRequest>> {
        match self {
            Self::Memory(store) => htui_core::store::DraftStore::status_request(store, id).await,
            Self::Online(pg) => htui_core::store::DraftStore::status_request(pg, id).await,
        }
    }

    async fn pending_status_requests(
        &self,
        scope: &Scope,
    ) -> Result<Vec<htui_core::model::WaitingStatusRequest>> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::pending_status_requests(store, scope).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::pending_status_requests(pg, scope).await
            }
        }
    }

    async fn accept_status_request(
        &self,
        id: htui_core::model::StatusRequestId,
        by: UserId,
    ) -> Result<htui_core::model::StatusRequest> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::accept_status_request(store, id, by).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::accept_status_request(pg, id, by).await
            }
        }
    }

    async fn reject_status_request(
        &self,
        id: htui_core::model::StatusRequestId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<htui_core::model::StatusRequest> {
        match self {
            Self::Memory(store) => {
                htui_core::store::DraftStore::reject_status_request(store, id, by, reason).await
            }
            Self::Online(pg) => {
                htui_core::store::DraftStore::reject_status_request(pg, id, by, reason).await
            }
        }
    }
}

/// MOD-117 M1 plan D5: the component catalogue store, each method forwarded to its arm by path,
/// as the draft store's are.
impl htui_core::store::ComponentKindStore for Writer {
    async fn component_kinds(&self) -> Result<Vec<htui_core::model::ComponentKind>> {
        use htui_core::store::ComponentKindStore as S;
        match self {
            Self::Memory(store) => S::component_kinds(store).await,
            Self::Online(pg) => S::component_kinds(pg).await,
        }
    }

    async fn component_catalogue_state(
        &self,
    ) -> Result<Option<htui_core::model::ComponentCatalogueState>> {
        use htui_core::store::ComponentKindStore as S;
        match self {
            Self::Memory(store) => S::component_catalogue_state(store).await,
            Self::Online(pg) => S::component_catalogue_state(pg).await,
        }
    }

    async fn apply_component_catalogue(
        &self,
        update: htui_core::model::ComponentCatalogueUpdate,
    ) -> Result<htui_core::model::CatalogueMergeOutcome> {
        use htui_core::store::ComponentKindStore as S;
        match self {
            Self::Memory(store) => S::apply_component_catalogue(store, update).await,
            Self::Online(pg) => S::apply_component_catalogue(pg, update).await,
        }
    }

    async fn add_component_kind(
        &self,
        new: htui_core::model::NewComponentKind,
    ) -> Result<htui_core::model::ComponentKind> {
        use htui_core::store::ComponentKindStore as S;
        match self {
            Self::Memory(store) => S::add_component_kind(store, new).await,
            Self::Online(pg) => S::add_component_kind(pg, new).await,
        }
    }

    async fn edit_component_kind(
        &self,
        id: htui_core::model::ComponentKindId,
        expected: DateTime<Utc>,
        spec: htui_core::model::ComponentKindSpec,
    ) -> Result<CasOutcome<htui_core::model::ComponentKind>> {
        use htui_core::store::ComponentKindStore as S;
        match self {
            Self::Memory(store) => S::edit_component_kind(store, id, expected, spec).await,
            Self::Online(pg) => S::edit_component_kind(pg, id, expected, spec).await,
        }
    }

    async fn delete_component_kind(&self, id: htui_core::model::ComponentKindId) -> Result<()> {
        use htui_core::store::ComponentKindStore as S;
        match self {
            Self::Memory(store) => S::delete_component_kind(store, id).await,
            Self::Online(pg) => S::delete_component_kind(pg, id).await,
        }
    }

    async fn set_component_catalogue_url(
        &self,
        url: Option<String>,
    ) -> Result<htui_core::model::ComponentCatalogueState> {
        use htui_core::store::ComponentKindStore as S;
        match self {
            Self::Memory(store) => S::set_component_catalogue_url(store, url).await,
            Self::Online(pg) => S::set_component_catalogue_url(pg, url).await,
        }
    }
}

/// MOD-128 M1 plan D10: the tools store, each method forwarded to its arm by path, as the
/// component catalogue's are.
impl htui_core::store::BundleStore for Writer {
    async fn bundle_entries(&self) -> Result<Vec<htui_core::model::StoredBundle>> {
        use htui_core::store::BundleStore as S;
        match self {
            Self::Memory(store) => S::bundle_entries(store).await,
            Self::Online(pg) => S::bundle_entries(pg).await,
        }
    }

    async fn seed_bundles(
        &self,
        catalogue: &htui_core::model::BundleCatalogue,
        actor: UserId,
    ) -> Result<htui_core::model::BundleSeedReport> {
        use htui_core::store::BundleStore as S;
        match self {
            Self::Memory(store) => S::seed_bundles(store, catalogue, actor).await,
            Self::Online(pg) => S::seed_bundles(pg, catalogue, actor).await,
        }
    }

    async fn bundle_switches(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<htui_core::model::BundleSwitch>> {
        use htui_core::store::BundleStore as S;
        match self {
            Self::Memory(store) => S::bundle_switches(store, projects).await,
            Self::Online(pg) => S::bundle_switches(pg, projects).await,
        }
    }

    async fn set_bundle_switch(
        &self,
        project: ProjectId,
        entry: &str,
        part: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<()> {
        use htui_core::store::BundleStore as S;
        match self {
            Self::Memory(store) => S::set_bundle_switch(store, project, entry, part, enabled).await,
            Self::Online(pg) => S::set_bundle_switch(pg, project, entry, part, enabled).await,
        }
    }
}

/// MOD-117 M2 plan D5: the workspace components store, each method forwarded to its arm by path,
/// as the component catalogue's are.
impl htui_core::store::ComponentStore for Writer {
    async fn workspace_components(
        &self,
        workspace: WorkspaceId,
    ) -> Result<htui_core::model::WorkspaceComponents> {
        use htui_core::store::ComponentStore as S;
        match self {
            Self::Memory(store) => S::workspace_components(store, workspace).await,
            Self::Online(pg) => S::workspace_components(pg, workspace).await,
        }
    }

    async fn component_host_ports(&self) -> Result<Vec<(u16, String)>> {
        use htui_core::store::ComponentStore as S;
        match self {
            Self::Memory(store) => S::component_host_ports(store).await,
            Self::Online(pg) => S::component_host_ports(pg).await,
        }
    }

    async fn add_component(
        &self,
        new: htui_core::model::NewComponent,
    ) -> Result<htui_core::model::Component> {
        use htui_core::store::ComponentStore as S;
        match self {
            Self::Memory(store) => S::add_component(store, new).await,
            Self::Online(pg) => S::add_component(pg, new).await,
        }
    }

    async fn remove_component(
        &self,
        id: htui_core::model::ComponentId,
    ) -> Result<htui_core::model::WorkspaceComponents> {
        use htui_core::store::ComponentStore as S;
        match self {
            Self::Memory(store) => S::remove_component(store, id).await,
            Self::Online(pg) => S::remove_component(pg, id).await,
        }
    }

    async fn set_component_use(
        &self,
        component: htui_core::model::ComponentId,
        project: ProjectId,
        use_: htui_core::model::ProjectUse,
    ) -> Result<htui_core::model::WorkspaceComponents> {
        use htui_core::store::ComponentStore as S;
        match self {
            Self::Memory(store) => S::set_component_use(store, component, project, use_).await,
            Self::Online(pg) => S::set_component_use(pg, component, project, use_).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Backend;
    use crate::CacheStore;
    use htui_core::fixtures::ids;
    use htui_core::store::StoreError;

    #[tokio::test]
    async fn a_memory_writer_round_trips_a_chat_run() {
        let store = MemStore::demo();
        let backend = Backend::memory(store.clone());
        let writer = backend.writer().expect("a memory backend is writable");
        assert_eq!(writer.label(), "memory");

        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI],
        };
        let before = store.active_runs(&scope).await.expect("count");

        let chat = ChatRunSpec::mint(
            ids::PROJECT_HTUI,
            ids::BOX,
            ids::USER,
            Some(ids::AGENT_CLAUDE),
            None,
        );
        writer.start_chat_run(&chat).await.expect("the rows mint");
        assert_eq!(
            store.active_runs(&scope).await.expect("count"),
            before + 1,
            "a live chat counts as an active run"
        );

        writer
            .finish_chat_run(
                chat.run_id,
                chat.step_id,
                RunStatus::Done,
                htui_core::fixtures::demo_at(0, 0),
            )
            .await
            .expect("the run closes");
        assert_eq!(
            store.active_runs(&scope).await.expect("count"),
            before,
            "a closed chat stops counting"
        );
    }

    #[tokio::test]
    async fn an_offline_backend_hands_out_no_writer_and_no_user() {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "writer-test", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        assert!(
            backend.writer().is_none(),
            "since MOD-25 there is no offline write path at all: a chat off the server is \
             refused, not buffered"
        );
        assert!(
            !backend.is_writable(),
            "and the server is still unreachable: the re-dial ticker keys on this"
        );
        assert!(
            matches!(backend.this_user().await, Err(StoreError::NotFound { .. })),
            "and no author for a run row: this mirror has never synced one (MOD-2 D33)"
        );
        cache.close().await;
    }

    #[tokio::test]
    async fn a_memory_backend_answers_the_fixture_user() {
        let backend = Backend::memory(MemStore::demo());
        assert_eq!(
            backend.this_user().await.expect("the fixture has a user"),
            ids::USER
        );

        let empty = Backend::memory(MemStore::new());
        assert!(
            matches!(empty.this_user().await, Err(StoreError::NotFound { .. })),
            "an empty store has no user to start a run as"
        );
    }
}
