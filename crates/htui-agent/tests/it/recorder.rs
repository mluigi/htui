//! Recorder unit tests (plan MOD-2 T4, design row D6).
//!
//! Every case drives a scripted [`DriverEnvelope`] vector through a [`Recorder`] into a
//! `MemStore::demo()` and asserts on the **persisted rows** read back through
//! [`ReadStore::step_events`]. No driver, no process and no transport is involved: the recorder is
//! the unit under test, and `docs/ANA-4.md` §11 criteria 2, 3 and 4 are statements about the
//! store, not about a `Vec` in memory.
//!
//! `run_step.usage` and `run_step.prompt_digest` have no reader on the `ReadStore` /`WriteStore`
//! seam (`RunStepSummary` carries neither, and a chat run's `item_id` is `NULL`, so
//! `ReadStore::runs` cannot reach the step at all). [`SpyStore`] therefore wraps `MemStore` and
//! records the [`WriteStore::set_step_usage`] calls the recorder makes, which is the recorder's
//! half of criterion 3; that `set_step_usage` then lands in `run_step` is T2's conformance case
//! `set_step_usage_writes_usage_and_digest`.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use htui_agent::driver::{AgentSession, AgentSessionRef, DriverFuture, PermissionAnswer};
use htui_agent::error::DriverError;
use htui_agent::event::{
    DoneEvent, DriverEnvelope, DriverEvent, EditProposalEvent, OtherEvent, PermissionAnswerEvent,
    PermissionOption, PermissionOptionKind, PermissionRequestEvent, StopReason, TextChunk,
    ToolCallEvent, ToolKind, ToolResultEvent, ToolResultStatus, UsageEvent,
};
use htui_agent::record::{
    AnsweredBy, CHUNK_FLUSH_BYTES, CapBasis, CapBreach, QuotaLatch, RecordError, Recorder, RunCap,
    pump,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    Agent, AgentBox, AgentId, AnswerOutcome, Billing, Binding, BindingChange, BindingKey, BoxEdit,
    BoxId, BoxProbe, BoxRecord, BoxRow, CancelRequest, ChatRunSpec, CitationKind, Claim,
    CommandRun, CoordinatorRunSpec, CoordinatorStart, CoverageRow, Document, DocumentHead,
    DocumentId, EventKind, EventRole, FollowUpRequest, FollowUpSettle, GateOutcome, Item,
    ItemCitation, ItemFilter, ItemId, ItemKind, ItemKindId, ItemKindPatch, ItemPatch,
    ItemRequirement, ItemSummary, LinkGraph, MemoryEntry, MemoryEntryId, MemoryPatch,
    MemoryRevision, MemoryState, MemorySupersede, MemoryUpdate, NewCommandRun, NewDocument,
    NewFollowUp, NewItem, NewItemKind, NewMemoryEntry, NewNote, NewProject, NewPromptTemplate,
    NewRepo, NewRequirement, NewRequirementArea, NewRun, NewRunMemory, NewRunStep, NewSkill,
    NewSkillVersion, NewStepGraph, NewWorkspace, Note, OpenPermission, PendingStop,
    PermissionChoice, PermissionId, PermissionStatus, PhaseAgent, PhaseId, PhasePatch, Project,
    ProjectId, ProjectPatch, PromptScope, PromptTemplate, QueuedFollowUp, Quota, QuotaSource,
    RelaySessionId, RelayView, Repo, RepoBoxPath, RepoId, RepoPatch, Requirement, RequirementArea,
    RequirementAreaId, RequirementFilter, RequirementId, RequirementPatch, RequirementRevision,
    RequirementSpec, RequirementUpdate, Resolution, ResolvedInput, Run, RunCommand, RunCommandId,
    RunCommandStatus, RunId, RunMemoryWrite, RunStatus, RunStep, RunStepCommit, RunStepTree,
    RunSummary, Scope, SessionEvent, SettleOutcome, Skill, SkillId, SkillPatch, SkillVersion,
    Status, StepGraph, StepGraphId, StepGraphPatch, StepGraphPhase, StepId, StepOpening,
    StepOutcome, StepPermission, StepStatus, StepTail, ToolCallCount, UpstreamEntry, UserId,
    WaitingCandidate, WaitingPermission, Workspace, WorkspaceBoxPath, WorkspaceId, WorkspacePatch,
    WorkspaceProject, normalize,
};
use htui_core::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorTurn, RelayedTurn, TurnLease, TurnStart,
};
use htui_core::model::{EdgeId, GraphBody, PhasePart, StepGraphEdge};
use htui_core::prompt::settings::SettingKey;
use htui_core::scrub::{MinimalScrubber, Scrubber as _};
use htui_core::store::{
    BindingHome, CasOutcome, DeleteReach, DeleteTarget, MemStore, ParkOutcome, ReadStore,
    Result as StoreResult, SettingRung, StepFence, StoreError, StoredSetting, UpdateOutcome,
    WriteStore,
};
use serde_json::{Value, json};
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// The one secret every case masks: the value a `SessionSpec.env` entry would carry.
const SECRET: &str = "fake-secret-9f8e7d";

/// A fixed capture time, so a persisted row is a function of the script and of nothing else.
fn at() -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_788_393_600_000).expect("the demo epoch is a valid instant")
}

/// The scrubber every case uses: `MinimalScrubber` over the one env value.
fn scrubber() -> MinimalScrubber {
    MinimalScrubber::new([SECRET.to_owned()])
}

/// An envelope with no `raw`.
fn env(event: DriverEvent) -> DriverEnvelope {
    DriverEnvelope {
        event,
        raw: None,
        at: at(),
    }
}

/// An envelope carrying a verbatim wire message.
fn raw_env(event: DriverEvent, raw: Value) -> DriverEnvelope {
    DriverEnvelope {
        event,
        raw: Some(raw),
        at: at(),
    }
}

/// One assistant chunk in a named message group.
fn chunk(text: &str, message_id: &str) -> DriverEnvelope {
    env(DriverEvent::AssistantChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some(message_id.to_owned()),
    }))
}

/// A minimal tool call.
fn tool_call(id: &str) -> DriverEnvelope {
    env(DriverEvent::ToolCall(ToolCallEvent {
        tool_call_id: id.to_owned(),
        title: "read a file".to_owned(),
        tool_kind: ToolKind::Read,
        input: json!({ "path": "README.md" }),
        locations: Vec::new(),
    }))
}

/// A tool result whose output is whatever the case wants scrubbed.
fn tool_result(id: &str, output: Value) -> DriverEnvelope {
    env(DriverEvent::ToolResult(ToolResultEvent {
        tool_call_id: id.to_owned(),
        status: ToolResultStatus::Completed,
        output: Some(output),
        locations: Vec::new(),
        terminal_reason: None,
    }))
}

/// The `run` / `run_step` pair every case records into. Minted once so two stores can be given
/// the *same* step id, which is what makes the criterion 2 replay comparison meaningful.
fn chat_spec() -> ChatRunSpec {
    ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    )
}

/// A demo store with the chat's two rows already minted.
async fn open_chat(chat: &ChatRunSpec) -> SpyStore {
    let store = SpyStore::demo();
    store
        .start_chat_run(chat)
        .await
        .expect("the chat run and step must mint");
    store
}

/// The persisted log of a step, in `seq` order.
async fn rows(store: &SpyStore, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("reading the log must not fail")
        .expect("the chat step has a log")
}

/// `payload.text` of a row.
fn text_of(row: &SessionEvent) -> &str {
    row.payload
        .get("text")
        .and_then(Value::as_str)
        .expect("the row carries a `text` key")
}

// ---------------------------------------------------------------------------------------------
// `SpyStore`: `MemStore` plus a log of the `set_step_usage` calls
// ---------------------------------------------------------------------------------------------

/// One `set_step_usage` call the recorder made.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UsageCall {
    /// The `usage` document written to `run_step.usage`.
    usage: Value,
    /// The digest argument: `Some` exactly once per step (plan D15(b), X8).
    prompt_digest: Option<String>,
}

/// One `set_agent_box_quota` call the recorder **attempted** (MOD-2 plan D66-D68).
///
/// An attempt and not a success: the latch is best-effort and gives up on a refusal, so "it did
/// not retry" is a statement about how many times it tried, and a log of successes could not make
/// it.
#[derive(Debug, Clone, PartialEq)]
struct QuotaCall {
    /// The row the latch named.
    key: (AgentId, BoxId),
    /// The §7 document offered.
    quota: Value,
    /// `agent_box.quota_at`, which mirrors the document's `observed_at`.
    quota_at: DateTime<Utc>,
}

/// A `WriteStore` that delegates everything to `MemStore`, remembers the `set_step_usage` and
/// `set_agent_box_quota` calls the read seam does not expose, and can be told to refuse the next
/// few appends or every quota latch.
#[derive(Debug)]
struct SpyStore {
    inner: MemStore,
    usage_calls: Mutex<Vec<UsageCall>>,
    quota_calls: Mutex<Vec<QuotaCall>>,
    /// Appends still to be refused before one is let through again.
    refuse_appends: Mutex<usize>,
    /// The error every `set_agent_box_quota` answers with, if any. Not consumed: a backend that
    /// fails once usually fails again, and the point of the case is what the recorder does with
    /// the second answer.
    refuse_quota: Mutex<Option<StoreError>>,
    /// Every `set_step_prompt` call so far, as `(step, digest)`.
    ///
    /// The pre-flight audit row is as invisible to the read seam as `run_step.usage` is:
    /// `RunStepSummary` carries the two derived figures and neither the digest nor the record, so
    /// the only way to assert *which digest* a caller wrote is to watch the call. MOD-2 milestone
    /// 9's `record_prompt` case is what reads it — the assembler and the recorder compute the same
    /// `Sha256` over the digest text ANA-5 supplies (MOD-33 D271), which for a prompt with nothing
    /// undigested is the sent text itself, and that is the claim.
    prompt_calls: Mutex<Vec<(StepId, String)>>,
    /// Every `append_events` call that reached the inner store, as `(fence, seqs)`, in order.
    appends: Mutex<Vec<(StepFence, Vec<i32>)>>,
    /// Appends still to be let through and then answered `Unreachable`: a commit whose reply the
    /// connection lost (MOD-40 plan D3).
    lose_replies: Mutex<usize>,
}

impl SpyStore {
    fn demo() -> Self {
        Self {
            inner: MemStore::demo(),
            usage_calls: Mutex::new(Vec::new()),
            quota_calls: Mutex::new(Vec::new()),
            refuse_appends: Mutex::new(0),
            refuse_quota: Mutex::new(None),
            prompt_calls: Mutex::new(Vec::new()),
            appends: Mutex::new(Vec::new()),
            lose_replies: Mutex::new(0),
        }
    }

    /// Every `set_agent_box_quota` attempt so far, in order.
    fn quota_calls(&self) -> Vec<QuotaCall> {
        self.quota_calls
            .lock()
            .expect("the spy log is never poisoned")
            .clone()
    }

    /// Makes every quota latch fail with `error`, for as long as this store lives.
    fn refuse_quota_with(&self, error: StoreError) {
        *self
            .refuse_quota
            .lock()
            .expect("the spy log is never poisoned") = Some(error);
    }

    /// Every `set_step_usage` call so far, in order.
    fn usage_calls(&self) -> Vec<UsageCall> {
        self.usage_calls
            .lock()
            .expect("the spy log is never poisoned")
            .clone()
    }

    /// Every `set_step_prompt` call so far, as `(step, digest)`, in order.
    ///
    /// Unused until MOD-2 milestone 9's T65 asserts that the recorder recomputes the digest the
    /// assembler already wrote; it lands with the trait method so the double is complete rather
    /// than half-written.
    #[expect(dead_code, reason = "written by T62, read by T65's record_prompt case")]
    fn prompt_calls(&self) -> Vec<(StepId, String)> {
        self.prompt_calls
            .lock()
            .expect("the spy log is never poisoned")
            .clone()
    }

    /// Makes the next `count` `append_events` calls fail with the one store error that means
    /// *retrying may work*, writing nothing.
    fn refuse_next_appends(&self, count: usize) {
        *self
            .refuse_appends
            .lock()
            .expect("the spy log is never poisoned") = count;
    }

    /// Whether this append is one of the refused ones, consuming it if so.
    fn refuses_this_append(&self) -> bool {
        let mut left = self
            .refuse_appends
            .lock()
            .expect("the spy log is never poisoned");
        if *left == 0 {
            return false;
        }
        *left -= 1;
        true
    }

    /// Every `append_events` call that reached the inner store so far, as `(fence, seqs)`.
    fn appends(&self) -> Vec<(StepFence, Vec<i32>)> {
        self.appends
            .lock()
            .expect("the spy log is never poisoned")
            .clone()
    }

    /// Makes the next `count` `append_events` calls commit and then answer `Unreachable`, as a
    /// connection that drops after the commit and before the reply does (MOD-40 plan D3).
    fn lose_next_append_replies(&self, count: usize) {
        *self
            .lose_replies
            .lock()
            .expect("the spy log is never poisoned") = count;
    }

    /// Whether this append's reply is one of the lost ones, consuming it if so.
    fn loses_this_reply(&self) -> bool {
        let mut left = self
            .lose_replies
            .lock()
            .expect("the spy log is never poisoned");
        if *left == 0 {
            return false;
        }
        *left -= 1;
        true
    }
}

impl ReadStore for SpyStore {
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> StoreResult<Vec<ItemSummary>> {
        self.inner.items(scope, filter).await
    }
    async fn item(&self, id: ItemId) -> StoreResult<Option<Item>> {
        self.inner.item(id).await
    }
    async fn links(&self, id: ItemId, hops: u8) -> StoreResult<LinkGraph> {
        self.inner.links(id, hops).await
    }
    async fn documents(&self, id: ItemId) -> StoreResult<Vec<DocumentHead>> {
        self.inner.documents(id).await
    }
    async fn notes(&self, id: ItemId) -> StoreResult<Vec<Note>> {
        self.inner.notes(id).await
    }
    async fn runs(&self, id: ItemId) -> StoreResult<Vec<RunSummary>> {
        self.inner.runs(id).await
    }
    async fn step_events(&self, step: StepId) -> StoreResult<Option<Vec<SessionEvent>>> {
        self.inner.step_events(step).await
    }
    async fn step_tail(&self, step: StepId, from: i32) -> StoreResult<Option<StepTail>> {
        self.inner.step_tail(step, from).await
    }
    async fn document(&self, id: DocumentId) -> StoreResult<Option<Document>> {
        self.inner.document(id).await
    }
    async fn documents_of_kinds(
        &self,
        item: ItemId,
        kinds: &[String],
    ) -> StoreResult<Vec<Document>> {
        self.inner.documents_of_kinds(item, kinds).await
    }
    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> StoreResult<Vec<UpstreamEntry>> {
        self.inner.upstream_summaries(id, hops, scope).await
    }
    async fn project(&self, id: ProjectId) -> StoreResult<Option<Project>> {
        self.inner.project(id).await
    }

    // ---- MOD-4 milestone 1: ANA-2 §8's five run reads ---------------------------------------
    //
    // Delegated, none of them logged: this spy watches `set_step_usage`, `set_step_prompt` and
    // the quota latch, and the recorder reads no orchestrated run. They are here because
    // `ReadStore` has no default bodies - a decorator owes every method.

    async fn run(&self, id: RunId) -> StoreResult<Option<Run>> {
        self.inner.run(id).await
    }
    async fn run_steps(&self, run: RunId) -> StoreResult<Vec<RunStep>> {
        self.inner.run_steps(run).await
    }
    async fn step_trees(&self, step: StepId) -> StoreResult<Vec<RunStepTree>> {
        self.inner.step_trees(step).await
    }
    async fn step_commits(&self, step: StepId) -> StoreResult<Vec<RunStepCommit>> {
        self.inner.step_commits(step).await
    }
    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> StoreResult<Vec<ResolvedInput>> {
        self.inner.resolve_inputs(item, run, kinds).await
    }
    // ---- ANA-11 §5.1: requirements (MOD-38) ----
    async fn requirement_spec(&self, project: ProjectId) -> StoreResult<Option<RequirementSpec>> {
        self.inner.requirement_spec(project).await
    }
    async fn requirement_areas(&self, project: ProjectId) -> StoreResult<Vec<RequirementArea>> {
        self.inner.requirement_areas(project).await
    }
    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> StoreResult<Vec<Requirement>> {
        self.inner.requirements(project, filter).await
    }
    async fn requirement(&self, id: RequirementId) -> StoreResult<Option<Requirement>> {
        self.inner.requirement(id).await
    }
    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> StoreResult<Option<Vec<RequirementRevision>>> {
        self.inner.requirement_revisions(id).await
    }
    async fn item_requirements(&self, item: ItemId) -> StoreResult<Vec<ItemCitation>> {
        self.inner.item_requirements(item).await
    }
    async fn close_out_checklist(
        &self,
        item: ItemId,
    ) -> StoreResult<htui_core::model::CloseOutChecklist> {
        self.inner.close_out_checklist(item).await
    }
    async fn requirement_coverage(
        &self,
        requirement: RequirementId,
    ) -> StoreResult<Vec<CoverageRow>> {
        self.inner.requirement_coverage(requirement).await
    }
    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> StoreResult<Vec<(RequirementId, CoverageRow)>> {
        self.inner.project_requirement_coverage(project).await
    }
    async fn requirement_refinements(&self, id: RequirementId) -> StoreResult<Vec<Requirement>> {
        self.inner.requirement_refinements(id).await
    }
    async fn tool_call_counts(&self, item: ItemId) -> StoreResult<Vec<ToolCallCount>> {
        self.inner.tool_call_counts(item).await
    }
    async fn waiting_candidates(&self, scope: &Scope) -> StoreResult<Vec<WaitingCandidate>> {
        self.inner.waiting_candidates(scope).await
    }

    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> StoreResult<Option<Vec<MemoryEntry>>> {
        self.inner.memory_entries(project, states).await
    }
    async fn memory_revisions(
        &self,
        id: MemoryEntryId,
    ) -> StoreResult<Option<Vec<MemoryRevision>>> {
        self.inner.memory_revisions(id).await
    }
    async fn scope_project(&self, workspace: WorkspaceId) -> StoreResult<Option<ProjectId>> {
        self.inner.scope_project(workspace).await
    }
    async fn owner_documents(
        &self,
        project: ProjectId,
    ) -> StoreResult<Vec<htui_core::model::OwnerDocument>> {
        self.inner.owner_documents(project).await
    }

    async fn run_plans(&self, run: RunId) -> StoreResult<Vec<htui_core::model::RunPlan>> {
        self.inner.run_plans(run).await
    }

    async fn targets(&self) -> StoreResult<Vec<htui_core::model::Target>> {
        self.inner.targets().await
    }

    async fn target(
        &self,
        id: htui_core::model::TargetId,
    ) -> StoreResult<htui_core::model::Target> {
        self.inner.target(id).await
    }
}

impl WriteStore for SpyStore {
    async fn mint_item(&self, new: NewItem) -> StoreResult<Item> {
        self.inner.mint_item(new).await
    }
    async fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> StoreResult<UpdateOutcome> {
        self.inner.update_item(id, expected_version, patch).await
    }
    async fn transition(&self, id: ItemId, from: Status, to: Status) -> StoreResult<bool> {
        self.inner.transition(id, from, to).await
    }
    async fn block_if_idle(&self, note: NewNote) -> StoreResult<bool> {
        self.inner.block_if_idle(note).await
    }
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> StoreResult<usize> {
        // The guards are dropped before and taken after the await: none is held across one.
        if self.refuses_this_append() {
            return Err(StoreError::Unreachable(
                "the spy store refused this append".to_owned(),
            ));
        }
        let written = self.inner.append_events(fence, events).await?;
        self.appends
            .lock()
            .expect("the spy log is never poisoned")
            .push((fence, events.iter().map(|row| row.seq).collect()));
        if self.loses_this_reply() {
            return Err(StoreError::Unreachable(
                "the spy store lost this append's reply".to_owned(),
            ));
        }
        Ok(written)
    }
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> StoreResult<()> {
        self.inner
            .set_step_usage(fence, step, usage.clone(), prompt_digest.clone())
            .await?;
        self.usage_calls
            .lock()
            .expect("the spy log is never poisoned")
            .push(UsageCall {
                usage,
                prompt_digest,
            });
        Ok(())
    }
    async fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> StoreResult<CasOutcome<Agent>> {
        self.inner.upsert_agent(agent, expected).await
    }
    async fn upsert_agent_box(&self, row: &AgentBox) -> StoreResult<()> {
        self.inner.upsert_agent_box(row).await
    }
    async fn record_box_probe(&self, probe: &BoxProbe) -> StoreResult<()> {
        self.inner.record_box_probe(probe).await
    }
    async fn boxes(&self) -> StoreResult<Vec<BoxRecord>> {
        self.inner.boxes().await
    }
    async fn edit_box(
        &self,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
    ) -> StoreResult<CasOutcome<BoxRow>> {
        self.inner.edit_box(id, expected, edit).await
    }
    async fn box_probe_spec(&self) -> StoreResult<Option<StoredSetting>> {
        self.inner.box_probe_spec().await
    }
    async fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> StoreResult<CasOutcome<Option<StoredSetting>>> {
        self.inner.set_box_probe_spec(overlay, expected).await
    }
    async fn create_target(
        &self,
        new: htui_core::model::NewTarget,
    ) -> StoreResult<htui_core::model::Target> {
        self.inner.create_target(new).await
    }
    async fn edit_target(
        &self,
        id: htui_core::model::TargetId,
        expected: DateTime<Utc>,
        edit: htui_core::model::TargetEdit,
    ) -> StoreResult<CasOutcome<htui_core::model::Target>> {
        self.inner.edit_target(id, expected, edit).await
    }
    async fn attach_child_box(
        &self,
        new: htui_core::model::NewChildBox,
    ) -> StoreResult<htui_core::model::AttachedBox> {
        self.inner.attach_child_box(new).await
    }
    async fn bind_remote_box(
        &self,
        new: htui_core::model::NewRemoteBox,
    ) -> StoreResult<htui_core::model::AttachedBox> {
        self.inner.bind_remote_box(new).await
    }
    async fn bind_remote_container(
        &self,
        new: htui_core::model::NewRemoteContainer,
    ) -> StoreResult<htui_core::model::AttachedBox> {
        self.inner.bind_remote_container(new).await
    }
    async fn record_target_probe(
        &self,
        probe: &htui_core::model::TargetProbe,
    ) -> StoreResult<htui_core::model::Target> {
        self.inner.record_target_probe(probe).await
    }
    async fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<htui_core::model::TargetId>,
    ) -> StoreResult<CasOutcome<Project>> {
        self.inner
            .set_project_target(project, expected, target)
            .await
    }
    async fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<htui_core::model::TargetId>,
    ) -> StoreResult<CasOutcome<StepGraph>> {
        self.inner.set_graph_target(graph, expected, target).await
    }
    async fn default_target(&self) -> StoreResult<Option<htui_core::model::DefaultTarget>> {
        self.inner.default_target().await
    }
    async fn set_default_target(
        &self,
        target: Option<htui_core::model::TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> StoreResult<CasOutcome<Option<htui_core::model::DefaultTarget>>> {
        self.inner.set_default_target(target, expected).await
    }
    async fn retire_target(
        &self,
        id: htui_core::model::TargetId,
        expected: DateTime<Utc>,
    ) -> StoreResult<CasOutcome<htui_core::model::Target>> {
        self.inner.retire_target(id, expected).await
    }
    async fn delete_target(&self, id: htui_core::model::TargetId) -> StoreResult<()> {
        self.inner.delete_target(id).await
    }
    async fn box_target(&self, box_id: BoxId) -> StoreResult<htui_core::model::Target> {
        self.inner.box_target(box_id).await
    }
    async fn box_choices(&self, item: ItemId) -> StoreResult<htui_core::model::BoxChoices> {
        self.inner.box_choices(item).await
    }
    async fn liveness(&self, item: ItemId) -> StoreResult<htui_core::model::LivenessRead> {
        self.inner.liveness(item).await
    }
    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        // The attempt is logged before the outcome is decided, because a refused latch has to be
        // countable; both guards are taken and dropped with no `.await` in scope.
        self.quota_calls
            .lock()
            .expect("the spy log is never poisoned")
            .push(QuotaCall {
                key: (agent_id, box_id),
                quota: quota.clone(),
                quota_at,
            });
        let refusal = self
            .refuse_quota
            .lock()
            .expect("the spy log is never poisoned")
            .clone();
        match refusal {
            Some(error) => Err(error),
            None => {
                self.inner
                    .set_agent_box_quota(agent_id, box_id, quota, quota_at)
                    .await
            }
        }
    }
    async fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> StoreResult<()> {
        self.inner
            .set_agent_box_enabled(agent_id, box_id, enabled)
            .await
    }
    async fn start_chat_run(&self, chat: &ChatRunSpec) -> StoreResult<()> {
        self.inner.start_chat_run(chat).await
    }
    async fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        self.inner
            .finish_chat_run(run, step, status, finished_at)
            .await
    }
    async fn start_coordinator_run(
        &self,
        spec: &CoordinatorRunSpec,
    ) -> StoreResult<CoordinatorStart> {
        self.inner.start_coordinator_run(spec).await
    }

    async fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> StoreResult<TurnStart> {
        self.inner
            .start_coordinator_turn(spec, lease, checklist_of)
            .await
    }
    async fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> StoreResult<bool> {
        self.inner
            .finish_coordinator_turn(run, owner, status, failure)
            .await
    }
    async fn reap_coordinator_turns(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<RunId>> {
        self.inner.reap_coordinator_turns(box_id, now).await
    }
    async fn checklist_turns_due(&self, box_id: BoxId) -> StoreResult<Vec<ChecklistDue>> {
        self.inner.checklist_turns_due(box_id).await
    }
    async fn last_coordinator_turn(
        &self,
        project: ProjectId,
    ) -> StoreResult<Option<CoordinatorTurn>> {
        self.inner.last_coordinator_turn(project).await
    }
    async fn relayed_turns(&self, project: ProjectId, limit: u8) -> StoreResult<Vec<RelayedTurn>> {
        self.inner.relayed_turns(project, limit).await
    }
    async fn coordinator_groups(
        &self,
        workspace: WorkspaceId,
    ) -> StoreResult<Vec<CoordinatorGroup>> {
        self.inner.coordinator_groups(workspace).await
    }
    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> StoreResult<()> {
        self.inner
            .set_step_prompt(fence, step, digest, trim)
            .await?;
        self.prompt_calls
            .lock()
            .expect("the spy log is never poisoned")
            .push((step, digest.to_owned()));
        Ok(())
    }

    // ---- MOD-15 milestone 1: the hierarchy -------------------------------------------------
    //
    // Delegated, none of them logged or refusable: this spy watches the append, the usage row,
    // the quota latch and the prompt row, and a recorder writes no hierarchy row. `WriteStore`
    // has no default bodies, so a decorator owes every method whether a case reaches it or not.

    async fn create_workspace(&self, new: NewWorkspace) -> StoreResult<Workspace> {
        self.inner.create_workspace(new).await
    }
    async fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> StoreResult<CasOutcome<Workspace>> {
        self.inner.update_workspace(id, expected, patch).await
    }
    async fn workspace(&self, id: WorkspaceId) -> StoreResult<Option<Workspace>> {
        self.inner.workspace(id).await
    }
    async fn upsert_workspace_project(&self, link: &WorkspaceProject) -> StoreResult<()> {
        self.inner.upsert_workspace_project(link).await
    }
    async fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> StoreResult<()> {
        self.inner
            .remove_workspace_project(workspace, project)
            .await
    }
    async fn workspace_projects(
        &self,
        workspace: WorkspaceId,
    ) -> StoreResult<Vec<WorkspaceProject>> {
        self.inner.workspace_projects(workspace).await
    }
    async fn upsert_workspace_box_path(&self, path: &WorkspaceBoxPath) -> StoreResult<()> {
        self.inner.upsert_workspace_box_path(path).await
    }
    async fn workspace_box_paths(
        &self,
        workspace: WorkspaceId,
    ) -> StoreResult<Vec<WorkspaceBoxPath>> {
        self.inner.workspace_box_paths(workspace).await
    }
    async fn create_project(&self, new: NewProject) -> StoreResult<Project> {
        self.inner.create_project(new).await
    }
    async fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> StoreResult<CasOutcome<Project>> {
        self.inner.update_project(id, expected, patch).await
    }
    async fn create_repo(&self, new: NewRepo) -> StoreResult<Repo> {
        self.inner.create_repo(new).await
    }
    async fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> StoreResult<CasOutcome<Repo>> {
        self.inner.update_repo(id, expected, patch).await
    }
    async fn repos(&self, project: ProjectId) -> StoreResult<Vec<Repo>> {
        self.inner.repos(project).await
    }
    async fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> StoreResult<CasOutcome<Repo>> {
        self.inner.archive_repo(id, expected, successor).await
    }
    async fn repos_with_archived(&self, project: ProjectId) -> StoreResult<Vec<Repo>> {
        self.inner.repos_with_archived(project).await
    }
    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> StoreResult<()> {
        self.inner.upsert_repo_box_path(path).await
    }
    async fn infer_repo_box_path(&self, path: &RepoBoxPath) -> StoreResult<bool> {
        self.inner.infer_repo_box_path(path).await
    }
    async fn repo_box_paths(&self, repo: RepoId) -> StoreResult<Vec<RepoBoxPath>> {
        self.inner.repo_box_paths(repo).await
    }
    async fn create_item_kind(&self, new: NewItemKind) -> StoreResult<ItemKind> {
        self.inner.create_item_kind(new).await
    }
    async fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> StoreResult<CasOutcome<ItemKind>> {
        self.inner.update_item_kind(id, expected, patch).await
    }
    async fn item_kinds(&self, project: ProjectId) -> StoreResult<Vec<ItemKind>> {
        self.inner.item_kinds(project).await
    }
    async fn delete_item_kind(&self, id: ItemKindId) -> StoreResult<()> {
        self.inner.delete_item_kind(id).await
    }
    async fn create_step_graph(&self, new: NewStepGraph) -> StoreResult<StepGraph> {
        self.inner.create_step_graph(new).await
    }
    async fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> StoreResult<CasOutcome<StepGraph>> {
        self.inner.update_step_graph(id, expected, patch).await
    }
    async fn step_graphs(&self, project: ProjectId) -> StoreResult<Vec<StepGraph>> {
        self.inner.step_graphs(project).await
    }
    async fn usable_graphs(&self, project: ProjectId) -> StoreResult<Vec<StepGraph>> {
        self.inner.usable_graphs(project).await
    }
    async fn create_phase(&self, phase: &StepGraphPhase) -> StoreResult<StepGraphPhase> {
        self.inner.create_phase(phase).await
    }
    async fn create_phase_agents(&self, phase: PhaseId, agents: &[PhaseAgent]) -> StoreResult<()> {
        self.inner.create_phase_agents(phase, agents).await
    }
    async fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> StoreResult<CasOutcome<StepGraphPhase>> {
        self.inner.update_phase(id, expected, patch).await
    }
    async fn phases(&self, graph: StepGraphId) -> StoreResult<Vec<StepGraphPhase>> {
        self.inner.phases(graph).await
    }

    async fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> StoreResult<CasOutcome<GraphBody>> {
        self.inner
            .replace_graph(graph, expected_revision, body)
            .await
    }

    async fn delete_phase(&self, id: PhaseId) -> StoreResult<()> {
        self.inner.delete_phase(id).await
    }

    async fn delete_edge(&self, id: EdgeId) -> StoreResult<()> {
        self.inner.delete_edge(id).await
    }

    async fn delete_phase_agents(&self, phase: PhaseId) -> StoreResult<()> {
        self.inner.delete_phase_agents(phase).await
    }

    async fn graph_edges(&self, graph: StepGraphId) -> StoreResult<Vec<StepGraphEdge>> {
        self.inner.graph_edges(graph).await
    }

    async fn phase_parts(&self, phase: PhaseId) -> StoreResult<Vec<PhasePart>> {
        self.inner.phase_parts(phase).await
    }

    async fn graph_body(&self, graph: StepGraphId) -> StoreResult<Option<GraphBody>> {
        self.inner.graph_body(graph).await
    }
    async fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> StoreResult<CasOutcome<PromptTemplate>> {
        self.inner.append_prompt_template(new, expected).await
    }
    async fn skills(&self) -> StoreResult<Vec<Skill>> {
        self.inner.skills().await
    }
    async fn skill_versions(&self, skill: SkillId) -> StoreResult<Vec<SkillVersion>> {
        self.inner.skill_versions(skill).await
    }
    async fn skill_bindings(&self, home: BindingHome) -> StoreResult<Vec<Binding>> {
        self.inner.skill_bindings(home).await
    }
    async fn create_skill(&self, new: NewSkill) -> StoreResult<(Skill, SkillVersion)> {
        self.inner.create_skill(new).await
    }
    async fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> StoreResult<CasOutcome<Skill>> {
        self.inner.update_skill(id, expected, patch).await
    }
    async fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> StoreResult<CasOutcome<SkillVersion>> {
        self.inner.add_skill_version(skill, expected, new).await
    }
    async fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> StoreResult<CasOutcome<Option<Binding>>> {
        self.inner.set_skill_binding(key, expected, change).await
    }
    async fn mcp_servers(&self) -> StoreResult<Vec<htui_core::model::McpServer>> {
        self.inner.mcp_servers().await
    }

    async fn create_mcp_server(
        &self,
        new: htui_core::model::NewMcpServer,
    ) -> StoreResult<htui_core::model::McpServer> {
        self.inner.create_mcp_server(new).await
    }

    async fn update_mcp_server(
        &self,
        id: htui_core::model::McpServerId,
        expected: DateTime<Utc>,
        patch: htui_core::model::McpServerPatch,
    ) -> StoreResult<CasOutcome<htui_core::model::McpServer>> {
        self.inner.update_mcp_server(id, expected, patch).await
    }

    async fn delete_mcp_server(&self, id: htui_core::model::McpServerId) -> StoreResult<u64> {
        self.inner.delete_mcp_server(id).await
    }

    async fn commands(&self) -> StoreResult<Vec<htui_core::model::Command>> {
        self.inner.commands().await
    }

    async fn create_command(
        &self,
        new: htui_core::model::NewCommand,
    ) -> StoreResult<htui_core::model::Command> {
        self.inner.create_command(new).await
    }

    async fn update_command(
        &self,
        id: htui_core::model::CommandId,
        expected: DateTime<Utc>,
        patch: htui_core::model::CommandPatch,
    ) -> StoreResult<CasOutcome<htui_core::model::Command>> {
        self.inner.update_command(id, expected, patch).await
    }

    async fn delete_command(&self, id: htui_core::model::CommandId) -> StoreResult<u64> {
        self.inner.delete_command(id).await
    }

    async fn env_presets(&self) -> StoreResult<Vec<htui_core::model::EnvPreset>> {
        self.inner.env_presets().await
    }

    async fn create_env_preset(
        &self,
        new: htui_core::model::NewEnvPreset,
    ) -> StoreResult<htui_core::model::EnvPreset> {
        self.inner.create_env_preset(new).await
    }

    async fn update_env_preset(
        &self,
        id: htui_core::model::EnvPresetId,
        expected: DateTime<Utc>,
        patch: htui_core::model::EnvPresetPatch,
    ) -> StoreResult<CasOutcome<htui_core::model::EnvPreset>> {
        self.inner.update_env_preset(id, expected, patch).await
    }

    async fn delete_env_preset(&self, id: htui_core::model::EnvPresetId) -> StoreResult<u64> {
        self.inner.delete_env_preset(id).await
    }

    async fn personas(&self) -> StoreResult<Vec<htui_core::model::Persona>> {
        self.inner.personas().await
    }
    async fn create_persona(
        &self,
        new: htui_core::model::NewPersona,
    ) -> StoreResult<htui_core::model::Persona> {
        self.inner.create_persona(new).await
    }
    async fn update_persona(
        &self,
        id: htui_core::model::PersonaId,
        expected: DateTime<Utc>,
        patch: htui_core::model::PersonaPatch,
    ) -> StoreResult<CasOutcome<htui_core::model::Persona>> {
        self.inner.update_persona(id, expected, patch).await
    }
    async fn delete_persona(&self, id: htui_core::model::PersonaId) -> StoreResult<()> {
        self.inner.delete_persona(id).await
    }
    async fn project_types(&self) -> StoreResult<Vec<htui_core::model::ProjectType>> {
        self.inner.project_types().await
    }
    async fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> StoreResult<CasOutcome<StoredSetting>> {
        self.inner.set_setting(rung, key, value, expected).await
    }
    async fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> StoreResult<CasOutcome<StoredSetting>> {
        self.inner.clear_setting(rung, key, expected).await
    }
    async fn setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
    ) -> StoreResult<Option<StoredSetting>> {
        self.inner.setting(rung, key).await
    }
    async fn queue_setting(
        &self,
        target: htui_core::store::QueueTarget,
        key: htui_core::model::QueueSetting,
    ) -> StoreResult<Option<htui_core::store::QueueStored>> {
        self.inner.queue_setting(target, key).await
    }
    async fn set_queue_setting(
        &self,
        target: htui_core::store::QueueTarget,
        key: htui_core::model::QueueSetting,
        value: Value,
        expected: htui_core::store::QueueToken,
    ) -> StoreResult<CasOutcome<htui_core::store::QueueStored>> {
        self.inner
            .set_queue_setting(target, key, value, expected)
            .await
    }
    async fn clear_queue_setting(
        &self,
        target: htui_core::store::QueueTarget,
        key: htui_core::model::QueueSetting,
        expected: htui_core::store::QueueToken,
    ) -> StoreResult<CasOutcome<htui_core::store::QueueStored>> {
        self.inner.clear_queue_setting(target, key, expected).await
    }
    async fn delete_reach(&self, target: DeleteTarget) -> StoreResult<Option<DeleteReach>> {
        self.inner.delete_reach(target).await
    }
    async fn delete_workspace(&self, id: WorkspaceId) -> StoreResult<DeleteReach> {
        self.inner.delete_workspace(id).await
    }
    async fn delete_project(&self, id: ProjectId) -> StoreResult<DeleteReach> {
        self.inner.delete_project(id).await
    }

    // ---- MOD-4 milestone 1: ANA-2 §8's eighteen run writers ---------------------------------
    //
    // Delegated, none of them logged. The recorder mints nothing: it is handed a `step_id` and
    // writes events, usage and the prompt digest against it. Nothing in MOD-4 changes what this
    // spy counts, so nothing here records.

    async fn create_run(&self, new: NewRun) -> StoreResult<Run> {
        self.inner.create_run(new).await
    }
    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> StoreResult<Claim> {
        self.inner.claim_run(run, box_id, owner, at, ttl).await
    }
    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> StoreResult<bool> {
        self.inner.refresh_lease(run, owner, ttl).await
    }
    async fn adopt_runs(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> StoreResult<Vec<Run>> {
        self.inner.adopt_runs(box_id, owner, ttl).await
    }
    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> StoreResult<bool> {
        self.inner.take_lease(run, box_id, owner, ttl).await
    }
    async fn release_lease(&self, run: RunId, owner: Uuid) -> StoreResult<bool> {
        self.inner.release_lease(run, owner).await
    }
    async fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: htui_core::model::StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> StoreResult<htui_core::model::WorkspaceStop> {
        self.inner.stop_workspace(workspace, mode, by, at).await
    }
    async fn workspace_stop(
        &self,
        workspace: WorkspaceId,
    ) -> StoreResult<Option<htui_core::model::WorkspaceStop>> {
        self.inner.workspace_stop(workspace).await
    }
    async fn resume_workspace(&self, workspace: WorkspaceId) -> StoreResult<bool> {
        self.inner.resume_workspace(workspace).await
    }
    async fn workspace_live_runs(&self, workspace: WorkspaceId) -> StoreResult<Vec<Run>> {
        self.inner.workspace_live_runs(workspace).await
    }
    async fn workspace_run_counts(&self) -> StoreResult<Vec<htui_core::model::WorkspaceRunCounts>> {
        self.inner.workspace_run_counts().await
    }
    async fn stop_run(&self, run: RunId, owner: Uuid) -> StoreResult<bool> {
        self.inner.stop_run(run, owner).await
    }
    async fn pending_resumes(&self, box_id: BoxId) -> StoreResult<Vec<RunId>> {
        self.inner.pending_resumes(box_id).await
    }
    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> StoreResult<bool> {
        self.inner.resume_run(run, box_id, owner, ttl).await
    }
    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner.cancel_stopped_run(run, box_id, at).await
    }
    async fn item_children(&self, parent: ItemId) -> StoreResult<Vec<ItemSummary>> {
        self.inner.item_children(parent).await
    }
    async fn child_runs(&self, parent: RunId) -> StoreResult<Vec<Run>> {
        self.inner.child_runs(parent).await
    }
    async fn wait_run(&self, run: RunId, owner: Uuid) -> StoreResult<bool> {
        self.inner.wait_run(run, owner).await
    }
    async fn pending_wakes(&self, box_id: BoxId) -> StoreResult<Vec<RunId>> {
        self.inner.pending_wakes(box_id).await
    }
    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> StoreResult<Claim> {
        self.inner.wake_run(run, box_id, owner, ttl).await
    }
    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner.cancel_waiting_run(run, box_id, at).await
    }
    async fn create_step(&self, new: NewRunStep) -> StoreResult<RunStep> {
        self.inner.create_step(new).await
    }
    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner.transition_run(run, from, to, at).await
    }
    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner.transition_step(step, from, to, at).await
    }
    async fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> StoreResult<()> {
        self.inner.finish_step(fence, step, outcome).await
    }
    async fn interrupt_step(
        &self,
        step: StepId,
        note: &str,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner.interrupt_step(step, note, at).await
    }
    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner.answer_gate(step, outcome, note, at).await
    }
    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> StoreResult<()> {
        self.inner
            .select_fanout(run, position, attempt, winner, reason)
            .await
    }
    async fn supersede_step(&self, step: StepId) -> StoreResult<()> {
        self.inner.supersede_step(step).await
    }
    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> StoreResult<()> {
        self.inner.upsert_step_tree(fence, step, trees).await
    }
    async fn set_isolation_path(
        &self,
        fence: StepFence,
        step: StepId,
        path: &str,
    ) -> StoreResult<()> {
        self.inner.set_isolation_path(fence, step, path).await
    }
    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> StoreResult<()> {
        self.inner
            .record_folder_sync(fence, step, repo, files_changed)
            .await
    }
    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> StoreResult<()> {
        self.inner.record_commits(fence, step, commits).await
    }
    async fn record_branch(
        &self,
        fence: StepFence,
        step: StepId,
        branch: &Value,
    ) -> StoreResult<bool> {
        self.inner.record_branch(fence, step, branch).await
    }

    async fn insert_run_plan(
        &self,
        fence: StepFence,
        plan: htui_core::model::NewRunPlan,
    ) -> StoreResult<htui_core::model::RunPlan> {
        self.inner.insert_run_plan(fence, plan).await
    }
    async fn admit_plan(
        &self,
        fence: StepFence,
        admission: htui_core::model::PlanAdmission,
    ) -> StoreResult<htui_core::model::RunPlan> {
        self.inner.admit_plan(fence, admission).await
    }
    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> StoreResult<u32> {
        self.inner.abandon_plans(fence, planner_step).await
    }
    async fn record_command_run(&self, new: NewCommandRun) -> StoreResult<CommandRun> {
        self.inner.record_command_run(new).await
    }
    async fn command_runs(&self, step: StepId) -> StoreResult<Vec<CommandRun>> {
        self.inner.command_runs(step).await
    }
    async fn write_document(&self, new: NewDocument) -> StoreResult<Document> {
        self.inner.write_document(new).await
    }
    async fn write_owner_document(
        &self,
        new: htui_core::model::NewOwnerDocument,
    ) -> StoreResult<htui_core::model::OwnerDocument> {
        self.inner.write_owner_document(new).await
    }
    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> StoreResult<()> {
        self.inner.promote_step(step, at).await
    }
    async fn record_opening(&self, step: StepId, opening: StepOpening) -> StoreResult<()> {
        self.inner.record_opening(step, opening).await
    }
    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner.pass_step(fence, step, note, at).await
    }
    async fn park_step(&self, fence: StepFence, step: StepId) -> StoreResult<ParkOutcome> {
        self.inner.park_step(fence, step).await
    }
    async fn fail_run(&self, run: RunId, failure: &str, at: DateTime<Utc>) -> StoreResult<()> {
        self.inner.fail_run(run, failure, at).await
    }
    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> StoreResult<()> {
        self.inner.finish_run(run, to, failure, at).await
    }
    async fn integrations(&self, run: RunId) -> StoreResult<Vec<htui_core::model::Integration>> {
        self.inner.integrations(run).await
    }
    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> StoreResult<Vec<htui_core::model::Integration>> {
        self.inner.take_integrations(box_id, owner, ttl, run).await
    }
    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &htui_core::model::LandOutcome,
    ) -> StoreResult<bool> {
        self.inner
            .settle_integration(run, repo, owner, outcome)
            .await
    }
    async fn retry_landing(&self, run: RunId) -> StoreResult<usize> {
        self.inner.retry_landing(run).await
    }
    async fn record_prepared(
        &self,
        fence: StepFence,
        row: &htui_core::model::NewRunCollect,
    ) -> StoreResult<bool> {
        self.inner.record_prepared(fence, row).await
    }
    async fn run_collects(&self, run: RunId) -> StoreResult<Vec<htui_core::model::RunCollect>> {
        self.inner.run_collects(run).await
    }
    async fn await_collect(&self, fence: StepFence, run: RunId) -> StoreResult<usize> {
        self.inner.await_collect(fence, run).await
    }
    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, htui_core::model::CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> StoreResult<htui_core::model::RequestCollect> {
        self.inner.request_collect(run, consents, user, at).await
    }
    async fn pending_collects(&self, box_id: BoxId) -> StoreResult<Vec<RunId>> {
        self.inner.pending_collects(box_id).await
    }
    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &htui_core::model::CollectSettle,
        at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        self.inner
            .settle_collect(fence, run, repo, outcome, at)
            .await
    }
    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> StoreResult<Document> {
        self.inner
            .close_out(item, resolution, names, summary, commits)
            .await
    }
    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &htui_core::model::CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> StoreResult<Document> {
        self.inner
            .close_out_accepted(item, accept, summary, commits)
            .await
    }
    async fn add_note(&self, note: NewNote) -> StoreResult<Note> {
        self.inner.add_note(note).await
    }
    // ---- MOD-11 (plan D13, B-4) ----
    async fn write_step_document(
        &self,
        fence: StepFence,
        new: NewDocument,
    ) -> StoreResult<Document> {
        self.inner.write_step_document(fence, new).await
    }
    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> StoreResult<Note> {
        self.inner.add_step_note(fence, note).await
    }
    async fn propose_link(
        &self,
        fence: StepFence,
        link: htui_core::model::link::ProposeLink,
    ) -> StoreResult<htui_core::model::ItemLink> {
        self.inner.propose_link(fence, link).await
    }
    async fn withdraw_link(
        &self,
        fence: StepFence,
        link: htui_core::model::link::WithdrawLink,
    ) -> StoreResult<htui_core::model::ItemLink> {
        self.inner.withdraw_link(fence, link).await
    }
    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: htui_core::model::ProposeDocumentLink,
    ) -> StoreResult<htui_core::model::DocumentLink> {
        self.inner.propose_document_link(fence, link).await
    }
    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: htui_core::model::WithdrawDocumentLink,
    ) -> StoreResult<htui_core::model::DocumentLink> {
        self.inner.withdraw_document_link(fence, link).await
    }
    async fn item_by_key(&self, project: ProjectId, key: &str) -> StoreResult<Option<ItemId>> {
        self.inner.item_by_key(project, key).await
    }
    async fn lease_holds(&self, run: RunId, fence: StepFence) -> StoreResult<bool> {
        self.inner.lease_holds(run, fence).await
    }
    async fn enqueue_command(&self, new: NewCommandRun) -> StoreResult<CommandRun> {
        self.inner.enqueue_command(new).await
    }
    async fn claim_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> StoreResult<Option<CommandRun>> {
        self.inner.claim_command(id, claimant, limit).await
    }
    async fn beat_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
    ) -> StoreResult<bool> {
        self.inner.beat_command(id, claimant).await
    }
    async fn finish_command(
        &self,
        id: htui_core::model::CommandRunId,
        claimant: Uuid,
        status: htui_core::model::CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> StoreResult<bool> {
        self.inner
            .finish_command(id, claimant, status, exit_code, output)
            .await
    }
    async fn cancel_command(&self, id: htui_core::model::CommandRunId) -> StoreResult<bool> {
        self.inner.cancel_command(id).await
    }
    async fn put_command_log(&self, log: htui_core::model::CommandLog) -> StoreResult<()> {
        self.inner.put_command_log(log).await
    }
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<htui_core::model::CommandRunId>,
    ) -> StoreResult<Option<htui_core::model::StoredCommandLog>> {
        self.inner.command_log_of_run(run, id).await
    }
    // ---- ANA-11 §5.1: requirements and citations (MOD-38) ----
    async fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> StoreResult<CasOutcome<RequirementSpec>> {
        self.inner
            .set_requirement_spec(project, expected_version, owner_id, preamble)
            .await
    }
    async fn create_requirement_area(
        &self,
        new: NewRequirementArea,
    ) -> StoreResult<RequirementArea> {
        self.inner.create_requirement_area(new).await
    }
    async fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> StoreResult<Requirement> {
        self.inner.mint_requirement(area, new).await
    }
    async fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> StoreResult<Vec<Requirement>> {
        self.inner.mint_requirements(batch).await
    }
    async fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> StoreResult<RequirementUpdate> {
        self.inner
            .amend_requirement(id, expected_version, patch, amended_by)
            .await
    }
    async fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> StoreResult<RequirementUpdate> {
        self.inner
            .withdraw_requirement(id, expected_version, withdrawn_by, author_id, box_id)
            .await
    }
    async fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> StoreResult<ItemRequirement> {
        self.inner.cite(item, requirement, kind, proposed_by).await
    }
    async fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> StoreResult<()> {
        self.inner.uncite(item, requirement, kind).await
    }
    async fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> StoreResult<ItemRequirement> {
        self.inner.reconfirm(item, requirement, kind).await
    }

    // -- MOD-42 (plan D2): forwarded, never logged; the spy implements no `RelayStore`.

    async fn open_permission(&self, open: OpenPermission) -> StoreResult<PermissionId> {
        self.inner.open_permission(open).await
    }

    async fn permission(&self, id: PermissionId) -> StoreResult<Option<StepPermission>> {
        self.inner.permission(id).await
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> StoreResult<Option<PermissionChoice>> {
        self.inner.apply_permission(id, owner).await
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> StoreResult<u64> {
        self.inner.settle_permissions(session, to).await
    }

    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> StoreResult<CancelRequest> {
        self.inner.request_cancel(run, user, box_id).await
    }

    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> StoreResult<Vec<RunCommand>> {
        self.inner.pending_commands(owner, box_id).await
    }

    async fn pending_stops(&self, owner: Uuid) -> StoreResult<Vec<PendingStop>> {
        self.inner.pending_stops(owner).await
    }

    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> StoreResult<bool> {
        self.inner.resolve_command(id, to, resolution).await
    }

    async fn relay_view(&self, item: ItemId) -> StoreResult<RelayView> {
        self.inner.relay_view(item).await
    }

    async fn answer_permission(
        &self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
    ) -> StoreResult<AnswerOutcome> {
        self.inner
            .answer_permission(id, option_id, user, box_id)
            .await
    }

    async fn open_permissions(&self, scope: &Scope) -> StoreResult<Vec<WaitingPermission>> {
        self.inner.open_permissions(scope).await
    }

    // MOD-163 M1: forwarded, never logged.
    async fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> StoreResult<MemoryEntry> {
        self.inner.create_memory_entry(project, new).await
    }

    async fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .amend_memory_entry(id, expected_version, patch)
            .await
    }

    async fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .retire_memory_entry(id, expected_version, author_id, box_id)
            .await
    }

    async fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> StoreResult<MemorySupersede> {
        self.inner
            .supersede_memory_entry(old, expected_version, new)
            .await
    }

    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> StoreResult<RunMemoryWrite> {
        self.inner.write_run_memory(fence, step, new).await
    }

    // MOD-166 M1: forwarded, never logged.
    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> StoreResult<std::collections::BTreeMap<RequirementId, i32>> {
        self.inner.requirement_versions(ids).await
    }

    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: htui_core::model::SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .flag_memory_suspect(id, expected_version, reason, box_id, at)
            .await
    }

    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .auto_retire_memory(id, expected_version, period, box_id, at)
            .await
    }

    async fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: htui_core::model::MemoryReconfirm,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .reconfirm_memory_entry(id, expected_version, reconfirm)
            .await
    }

    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: htui_core::model::MemoryRevalidation,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .revalidate_memory_entry(fence, step, id, expected_version, answer)
            .await
    }

    async fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .set_memory_trusted(id, expected_version, trusted, author_id, box_id)
            .await
    }

    async fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: htui_core::model::MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> StoreResult<MemoryUpdate> {
        self.inner
            .set_memory_facts(id, expected_version, facts, author_id, box_id)
            .await
    }

    async fn memory_showings(
        &self,
        id: MemoryEntryId,
    ) -> StoreResult<Vec<htui_core::model::MemoryShowing>> {
        self.inner.memory_showings(id).await
    }

    async fn request_follow_up(&self, new: NewFollowUp) -> StoreResult<FollowUpRequest> {
        self.inner.request_follow_up(new).await
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> StoreResult<bool> {
        self.inner.open_follow_ups(run, step, session, owner).await
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> StoreResult<Option<QueuedFollowUp>> {
        self.inner.next_follow_up(step, session).await
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> StoreResult<SettleOutcome> {
        self.inner.settle_follow_up(id, owner, to).await
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> StoreResult<u64> {
        self.inner.close_follow_ups(step, session, reason).await
    }

    async fn close_dropped_follow_ups(
        &self,
        run: RunId,
        owner: Uuid,
        reason: &str,
    ) -> StoreResult<u64> {
        self.inner
            .close_dropped_follow_ups(run, owner, reason)
            .await
    }
}

/// The recorder's surface (MOD-41 plan D4, D5): each method is the spy's own [`WriteStore`] method
/// by path, so the refusals and the logs above apply whichever trait the recorder is bound on.
impl htui_core::store::RecorderStore for SpyStore {
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> StoreResult<usize> {
        WriteStore::append_events(self, fence, events).await
    }
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> StoreResult<()> {
        WriteStore::set_step_usage(self, fence, step, usage, prompt_digest).await
    }
    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        WriteStore::set_agent_box_quota(self, agent_id, box_id, quota, quota_at).await
    }
}

// ---------------------------------------------------------------------------------------------
// A scrubber that masks a value whatever its type
// ---------------------------------------------------------------------------------------------

/// Masks the value under one top-level key, whatever JSON type that value has.
///
/// [`MinimalScrubber`] rewrites strings and object keys only, so it cannot make a `usage` payload -
/// five nullable **integers** - stop reading back as a [`UsageEvent`]: an unknown key is ignored by
/// serde and a number is never touched. ANA-7's real rule set is not so limited (MOD-10 replaces
/// the implementation behind this unchanged trait), and a number replaced by `[REDACTED]` is
/// exactly the shape that sends a row down the recorder's unreadable path. This is that scrubber,
/// one key wide, so the `usage` half of that path can be tested at all.
#[derive(Debug)]
struct MaskKey(&'static str);

impl htui_core::scrub::Scrubber for MaskKey {
    fn scrub(&self, value: &mut Value) -> Result<(), htui_core::scrub::Unmasked> {
        if let Some(slot) = value.get_mut(self.0) {
            *slot = Value::String("[REDACTED]".to_owned());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// A scripted `AgentSession`, for `pump` only
// ---------------------------------------------------------------------------------------------

/// Replays a fixed envelope vector through the [`AgentSession`] seam so [`pump`] has something to
/// drive. The real one is T6's `FakeDriver`; this is four stub methods and a queue.
#[derive(Debug)]
struct ScriptedSession {
    events: VecDeque<DriverEnvelope>,
    /// What [`AgentSession::cancel`] puts on the wire, replacing whatever was still queued.
    ///
    /// Both real transports do exactly this: a cancel drops the rest of the turn, synthesizes a
    /// `tool_result` for every call it terminated, and queues the turn's own `done`
    /// (`fake.rs:404-436`, `acp/mod.rs`'s `cancel_session`). A stub that answered a cancel with an
    /// empty queue could not exercise the cap's closing sequence at all, because the sequence is
    /// defined by what the cancel produces.
    on_cancel: Vec<DriverEnvelope>,
}

impl ScriptedSession {
    /// A session that plays `events` and produces nothing of its own on a cancel.
    fn new(events: Vec<DriverEnvelope>) -> Self {
        Self {
            events: VecDeque::from(events),
            on_cancel: Vec::new(),
        }
    }

    /// A session whose cancel drops what is queued and plays `on_cancel` instead.
    fn cancelling(events: Vec<DriverEnvelope>, on_cancel: Vec<DriverEnvelope>) -> Self {
        Self {
            events: VecDeque::from(events),
            on_cancel,
        }
    }
}

impl AgentSession for ScriptedSession {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        None
    }
    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move { Ok(self.events.pop_front()) })
    }
    fn send_follow_up<'a>(&'a mut self, _text: String) -> DriverFuture<'a, ()> {
        Box::pin(async move { Err(DriverError::Closed) })
    }
    fn answer_permission<'a>(
        &'a mut self,
        _request_id: htui_agent::driver::PermissionRequestId,
        _answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        Box::pin(async move { Err(DriverError::Closed) })
    }
    fn cancel<'a>(&'a mut self, _grace: Duration) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            self.events.clear();
            self.events.extend(core::mem::take(&mut self.on_cancel));
            Ok(())
        })
    }
}

/// A `usage` report: a context reading always, a USD cost when `cost` is `Some`, and a vendor
/// rate-limit blob when `quota` is `Some`.
///
/// `cost: None` is the context-only shape ANA-4 §7 says every ACP turn opens with and `agy`
/// reports throughout.
fn usage(cost: Option<i64>, quota: Option<Value>) -> DriverEnvelope {
    env(DriverEvent::Usage(UsageEvent {
        // The delta, which is the key the recorder sums; the cumulative one is the mapper's and no
        // reader on this path looks at it (`UsageTotals::add_payload` reads five fixed names).
        cost_micros: cost,
        context_used: Some(22_913),
        context_size: Some(1_000_000),
        quota,
        ..UsageEvent::default()
    }))
}

// ---------------------------------------------------------------------------------------------
// The per-run cap (`docs/ANA-4.md` §7 `:1143-1150`, §11 criterion 8, plan D69-D70)
// ---------------------------------------------------------------------------------------------

/// The cap the cases below record under: `micros` USD and a zero grace, which is what
/// `RunCap.grace` riding on the configuration is for — a test that waited out a real cancel window
/// would pay for it once per case, and a `ScriptedSession` owns no child process to wait for.
fn run_cap(micros: i64) -> RunCap {
    RunCap {
        micros,
        grace: Duration::from_millis(0),
        basis: CapBasis::Run,
    }
}

/// A turn's `done`, with no `raw`: it flushes the open run, so the counter can be read before
/// `finish`.
fn end_turn() -> DriverEnvelope {
    env(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

/// One assistant chunk of message `m1`, carrying [`acp_wire`] as its `raw`.
fn acp_chunk(text: &str, meta: Option<&str>) -> DriverEnvelope {
    raw_env(
        DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: Some("m1".to_owned()),
        }),
        acp_wire(text, meta),
    )
}

/// The full ACP `session/update` wire message of one `agent_message_chunk`.
///
/// The whole shape, not just the text, is what proves blueprint A-1: `jsonrpc`, `method`,
/// `sessionId`, the `sessionUpdate` tag and `content.type` sit around `content.text` in every
/// chunk, so a flat join would put them between the halves of a split value. `meta` is a leaf the
/// payload does not mirror (`_meta.trace`), which is where a raw-only split lives.
fn acp_wire(text: &str, meta: Option<&str>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "s-1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text },
            },
        },
        "_meta": { "trace": meta },
    })
}

/// `run_step.prompt_digest` of the chat's step, read through `ReadStore::run_steps`.
async fn step_digest(store: &SpyStore, chat: &ChatRunSpec) -> Option<String> {
    store
        .run_steps(chat.run_id)
        .await
        .expect("reading the steps must not fail")
        .into_iter()
        .find(|step| step.id == chat.step_id)
        .expect("the chat step is there")
        .prompt_digest
}

mod cap;
mod chunk_secrets;
mod edit_proposals;
mod notices;
mod quota;
mod scrub;
mod seam;
mod turn_pump;
mod turns;
