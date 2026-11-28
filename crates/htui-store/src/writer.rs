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

mod write_store;

#[cfg(test)]
mod tests;
