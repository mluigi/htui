//! Transport-neutral conformance suite (feature `test-support`, plan MOD-2 D7).
//!
//! One [`CASES`] list, one [`CaseHarness`] per transport, and **adding a transport adds no case**
//! (`docs/ANA-4.md` §11 criterion 1). No transport is named anywhere in this module: a case owns a
//! [`Script`], the harness turns that script into wire traffic, and every assertion is made on the
//! rows read back through [`ReadStore::step_events`] - which is what makes criteria 2 to 5
//! statements about the store rather than about a `Vec` in memory (D7).
//!
//! Shape copied from the store's suite (`crates/htui-core/src/store/conformance.rs:20-86`): a
//! named `CASES` in run order, a `run_case` that dispatches by name and panics on one it does not
//! know, and a [`run_all`] loop that reports per case.
//!
//! **Every case starts a real session.** [`run_case`] builds a [`SessionSpec`] carrying
//! [`SECRET`] under [`SECRET_ENV_KEY`] and records a `prompt` row, so the scrubber and the digest
//! path are exercised thirteen times rather than twice; the two cases that *assert* on masking are
//! `env_values_masked_in_rows` and `scrub_residue_refuses_write`.
//!
//! **What a harness owes.** Beyond replaying the script, a transport must emit the
//! `session_started` banner, park permission requests until they are answered or cancelled,
//! synthesize a `failed` `tool_result` for every call a rejection or a cancel terminated, and
//! refuse a follow-up before the turn's `done`. `crates/htui-agent/src/fake.rs` documents each of
//! those five rules next to its implementation.

use core::future::Future;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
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
    NewRepo, NewRequirement, NewRequirementArea, NewRun, NewRunStep, NewSkill, NewSkillVersion,
    NewStepGraph, NewWorkspace, Note, OpenPermission, PER_TOKEN_CAP_RUN, PendingStop,
    PermissionChoice, PermissionId, PermissionStatus, PhaseAgent, PhaseId, PhasePatch, Project,
    ProjectId, ProjectPatch, PromptScope, PromptTemplate, QueuedFollowUp, Quota, QuotaSource,
    RelaySessionId, RelayView, Repo, RepoBoxPath, RepoId, RepoPatch, Requirement, RequirementArea,
    RequirementAreaId, RequirementFilter, RequirementId, RequirementPatch, RequirementRevision,
    RequirementSpec, RequirementUpdate, Resolution, ResolvedInput, Run, RunCommand, RunCommandId,
    RunCommandStatus, RunId, RunStatus, RunStep, RunStepCommit, RunStepTree, RunSummary, Scope,
    SessionEvent, SettleOutcome, Skill, SkillId, SkillPatch, SkillVersion, Status, StepGraph,
    StepGraphId, StepGraphPatch, StepGraphPhase, StepId, StepOpening, StepOutcome, StepPermission,
    StepStatus, StepTail, ToolCallCount, UpstreamEntry, UserId, WaitingCandidate,
    WaitingPermission, Workspace, WorkspaceBoxPath, WorkspaceId, WorkspacePatch, WorkspaceProject,
    normalize,
};
use htui_core::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorTurn, RelayedTurn, TurnLease, TurnStart,
};
use htui_core::model::{EdgeId, GraphBody, PhasePart, StepGraphEdge};
use htui_core::prompt::settings::SettingKey;
use htui_core::scrub::{MinimalScrubber, Scrubber as _};
use htui_core::store::{
    BindingHome, CasOutcome, DeleteReach, DeleteTarget, ParkOutcome, ReadStore,
    Result as StoreResult, SettingRung, StepFence, StoredSetting, UpdateOutcome, WriteStore,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, PermissionAnswer, PermissionPolicy,
    PermissionRequestId, SessionSpec, ToolExposure,
};
use crate::error::DriverError;
use crate::event::{
    DoneEvent, DriverEvent, EditProposalEvent, OtherEvent, PermissionOption, PermissionOptionKind,
    PermissionRequestEvent, StopReason, TerminalReason, TextChunk, ToolCallEvent, ToolKind,
    ToolResultEvent, ToolResultStatus, UsageEvent,
};
use crate::record::{
    AnsweredBy, CAP_EXCEEDED, CHUNK_FLUSH_BYTES, CapBasis, CapBreach, QuotaLatch, RecordError,
    Recorder, RecorderSummary, RunCap, pump,
};

// ---------------------------------------------------------------------------------------------
// The script language
// ---------------------------------------------------------------------------------------------

/// What a transport is asked to put on the wire, one [`Turn`] per prompt or follow-up.
///
/// A closed language on purpose: milestone 3 may **extend** [`ScriptEvent`] additively when a real
/// protocol needs something this cannot express, but criterion 1 forbids a transport-specific
/// *case*, not a richer script (plan risk table).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Script {
    /// Turn 0 is played by `AgentDriver::start`; each later turn by one
    /// `AgentSession::send_follow_up`.
    pub turns: Vec<Turn>,
}

impl Script {
    /// A one-turn script.
    #[must_use]
    pub fn one_turn(events: Vec<ScriptEvent>) -> Self {
        Self {
            turns: vec![Turn { events }],
        }
    }

    /// A script of one turn per `Vec<ScriptEvent>`.
    #[must_use]
    pub fn turns(turns: Vec<Vec<ScriptEvent>>) -> Self {
        Self {
            turns: turns.into_iter().map(|events| Turn { events }).collect(),
        }
    }
}

/// One turn: what the agent does between a prompt (or follow-up) and its `done`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Turn {
    /// The turn's events, in emission order.
    pub events: Vec<ScriptEvent>,
}

/// One step of a [`Turn`]: an event to emit, or a marker for behaviour the transport owns.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptEvent {
    /// Put this event on the wire verbatim.
    ///
    /// A [`DriverEvent::ToolResult`] for a call a rejection or a cancel already terminated is
    /// **skipped**: the transport answered that call itself and a protocol sending its own result
    /// afterwards would be sending a second one.
    Emit(DriverEvent),
    /// Emit this permission request and then stall until it is answered or the session is
    /// cancelled (`docs/ANA-4.md` §4.3: answering every outstanding request is a MUST).
    ParkPermission(PermissionRequestEvent),
    /// This turn has no `done` of its own: only `AgentSession::cancel` ends it. Reaching this
    /// marker while pulling is a transport error, so a case that forgets to cancel fails instead
    /// of hanging.
    ExpectCancel,
    /// The named tool call was refused by the **transport's own** policy, with no request `htui`
    /// could have answered: the CLI's `--permission-mode` declining a tool (`docs/ANA-4.md` §4.3,
    /// §6.2, plan D85).
    ///
    /// A transport that *has* a permission channel never sees this marker — the cases that use it
    /// take the no-capability arm of their `caps.permission_requests` gate — so a harness for one
    /// refuses it by name, the way it refuses a scripted `permission_request`.
    ///
    /// What a harness owes for it is one [`DriverEvent::PermissionAnswer`] naming the refused call
    /// (`by: policy`, `denied: true`, no option, not cancelled) followed by the synthesized
    /// `failed` result harness rule 3 owes any settled call — the refusal is the answer, so the
    /// call is closed and the protocol's own later result for it is dropped. The event is emitted
    /// **directly**: since plan D93 the answer is a typed event, so no `other` row carries the
    /// refusal and no string has to be recognized to turn one into the row.
    PolicyDenied(String),
}

/// How a transport is built from a [`Script`]. The only thing a binding has to supply.
///
/// `crates/htui-agent/tests/fake_conformance.rs` is milestone 1's implementation; milestone 3's
/// ACP binding is the second, and it adds no case.
pub trait CaseHarness {
    /// A driver that will put `script` on this transport's wire.
    fn driver(&self, script: Script) -> Box<dyn AgentDriver>;

    /// What this transport can do, **before** there is a script to put on its wire.
    ///
    /// [`AgentDriver::caps`] answers the same question and `open_case` returns it, which is what
    /// a case gates its *assertions* on. This method exists because three of the six
    /// capability-gated cases (plan D80, D91) gate the **script** as well, and a script is what
    /// [`driver`](Self::driver) takes: `cancel_answers_parked_permissions` cannot script a park a
    /// transport would refuse by name, and `run_cap_breach_cancels_within_one_event` cannot end a
    /// turn with `ExpectCancel` on a transport whose cost report *is* the end of the turn. Reading
    /// the caps off a throwaway driver would mean building a second transport per case — a second
    /// child process, for a binding that spawns one — to ask a question the registry row already
    /// answers.
    ///
    /// No default body on purpose: a binding states this from the same place its driver gets it
    /// (the `agent` row, or the fake's own profile), and `open_case` asserts the two agree, so a
    /// declaration that drifts from the driver fails the first case rather than silently choosing
    /// the wrong arm for the rest of the suite.
    fn caps(&self) -> DriverCaps;
}

// ---------------------------------------------------------------------------------------------
// The list
// ---------------------------------------------------------------------------------------------

/// Case names in run order. A name never changes: every binding reports per case.
pub const CASES: &[&str] = &[
    "coalesce_across_message_id",
    "seq_gapless_and_turns",
    "raw_iff_retain",
    "cancel_answers_parked_permissions",
    "rejected_tool_gets_failed_result",
    "done_precedes_next_follow_up",
    "usage_deltas_sum_to_step_usage",
    "quota_blob_latches_agent_box",
    "run_cap_breach_cancels_within_one_event",
    "unknown_update_lands_in_other",
    "edit_proposal_deduped_per_call_and_path",
    "chunk_flush_at_16kib",
    "session_banner_is_first_other_row",
    "env_values_masked_in_rows",
    "scrub_residue_refuses_write",
];

/// Runs one case by name against a transport and a store.
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`. `()` and not
/// `Result<(), String>` for the reason the store suite gives: the cases are `assert_eq!` chains
/// that carry their own messages, and a binding gets per-case reporting from its loop.
pub async fn run_case<H: CaseHarness, S: WriteStore + htui_core::store::RecorderStore>(
    name: &str,
    harness: &H,
    store: &S,
) {
    match name {
        "coalesce_across_message_id" => coalesce_across_message_id(harness, store).await,
        "seq_gapless_and_turns" => seq_gapless_and_turns(harness, store).await,
        "raw_iff_retain" => raw_iff_retain(harness, store).await,
        "cancel_answers_parked_permissions" => {
            cancel_answers_parked_permissions(harness, store).await;
        }
        "rejected_tool_gets_failed_result" => {
            rejected_tool_gets_failed_result(harness, store).await
        }
        "done_precedes_next_follow_up" => done_precedes_next_follow_up(harness, store).await,
        "usage_deltas_sum_to_step_usage" => usage_deltas_sum_to_step_usage(harness, store).await,
        "quota_blob_latches_agent_box" => quota_blob_latches_agent_box(harness, store).await,
        "run_cap_breach_cancels_within_one_event" => {
            run_cap_breach_cancels_within_one_event(harness, store).await;
        }
        "unknown_update_lands_in_other" => unknown_update_lands_in_other(harness, store).await,
        "edit_proposal_deduped_per_call_and_path" => {
            edit_proposal_deduped_per_call_and_path(harness, store).await;
        }
        "chunk_flush_at_16kib" => chunk_flush_at_16kib(harness, store).await,
        "session_banner_is_first_other_row" => {
            session_banner_is_first_other_row(harness, store).await;
        }
        "env_values_masked_in_rows" => env_values_masked_in_rows(harness, store).await,
        "scrub_residue_refuses_write" => scrub_residue_refuses_write(harness, store).await,
        other => panic!("unknown conformance case `{other}`; CASES and run_case disagree"),
    }
}

/// Runs every case in [`CASES`] against one harness, each against a store `make` produced fresh.
///
/// `make` must return a store loaded with `htui_core::fixtures::DemoData` and nothing else: a case
/// mints its own chat `run` / `run_step` pair and must not see another case's rows.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all<H, S, F, Fut>(harness: &H, make: F)
where
    H: CaseHarness,
    S: WriteStore + htui_core::store::RecorderStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in CASES {
        run_case(name, harness, &make().await).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Fixtures shared by every case
// ---------------------------------------------------------------------------------------------

/// The environment key every session carries.
pub const SECRET_ENV_KEY: &str = "FAKE_TOKEN";

/// The value under [`SECRET_ENV_KEY`]: the one secret every case's scrubber masks.
pub const SECRET: &str = "fake-secret-9f8e7d";

/// The prompt every case opens with. Fixed, so `run_step.prompt_digest` is a constant of the suite.
pub const PROMPT: &str = "summarise the backlog";

/// A credential no secret list can mask, for the fail-closed case.
const RESIDUE: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwx";

/// The suite's fixed instant: `2026-09-06T00:00:00Z`.
///
/// Every `at` in this suite is derived from it, because criterion 2 ("the same fixture replayed
/// twice yields identical rows") is exactly the statement that no row is a function of the wall
/// clock. A transport stamps its *n*-th envelope at `epoch() + n ms`.
///
/// # Panics
///
/// Never: `htui_core::clock::epoch` is a valid instant.
#[must_use]
pub fn epoch() -> DateTime<Utc> {
    htui_core::clock::epoch()
}

/// The scrubber every case records through: `MinimalScrubber` over the session's one env value.
fn scrubber() -> MinimalScrubber {
    MinimalScrubber::new([SECRET.to_owned()])
}

/// The prompt's `sections[]` (ANA-5 §4.7's assembly record); a constant so the payload is one.
fn prompt_sections() -> Value {
    json!([{ "name": "task", "tokens": 4, "trimmed": false }])
}

/// The session inputs every case starts from: a fake secret in `env`, so the scrubber runs whether
/// or not the case asserts on it (D7).
fn session_spec(step: StepId, retain_raw: bool) -> SessionSpec {
    SessionSpec {
        agent_id: ids::AGENT_CLAUDE,
        step_id: step,
        cwd: PathBuf::from("."),
        extra_dirs: Vec::new(),
        env: BTreeMap::from([(SECRET_ENV_KEY.to_owned(), SECRET.to_owned())]),
        model: Some("sonnet".to_owned()),
        tools: ToolExposure::default(),
        mcp: Vec::new(),
        permission: PermissionPolicy::default(),
        retain_raw,
        resume: None,
        // No case scripts a server-side budget: the cap under test in this suite is the
        // recorder's own, and a second one would make a breach ambiguous (plan D70, D90).
        budget_micros: None,
        prompt: None,
        place: None,
    }
}

/// Mints a chat `run` / `run_step` pair and starts a session on it, and reports what the transport
/// said it can do.
///
/// Two calls in one case give two independent steps of one store, which is how a case replays a
/// fixture twice without a second store.
///
/// The [`DriverCaps`] are read off the driver **before** `start`, which is the only place a case
/// can see them: `run_case` never holds a driver (blueprint P-7). They are what the six
/// capability-gated cases of plan D80 and D91 branch their assertions on — a case without the
/// capability asserts the *other* side of the contract rather than skipping, so `CASES` stays at
/// fifteen names and a transport that started emitting a row it says it cannot produce fails.
async fn open_case<H: CaseHarness, S: WriteStore>(
    harness: &H,
    store: &S,
    script: Script,
    retain_raw: bool,
) -> (ChatRunSpec, Box<dyn AgentSession>, DriverCaps) {
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store
        .start_chat_run(&chat)
        .await
        .expect("the chat run and step must mint");
    let driver = harness.driver(script);
    let caps = driver.caps();
    assert_eq!(
        caps,
        harness.caps(),
        "a transport's capabilities are a property of its row, not of the session it is about to \
         open: the harness declared one profile and its driver reports another, so the cases that \
         chose a script from the declaration scripted the wrong thing"
    );
    let session = driver
        .start(session_spec(chat.step_id, retain_raw), PROMPT.to_owned())
        .await
        .expect("the transport must start a session");
    (chat, session, caps)
}

/// The persisted log of a step, in `seq` order.
async fn rows<S: ReadStore>(store: &S, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("reading the log must not fail")
        .expect("the chat step has a log")
}

/// The kinds of a log, in order.
fn kinds(log: &[SessionEvent]) -> Vec<EventKind> {
    log.iter().map(|row| row.kind).collect()
}

/// `payload.text` of a row.
fn text_of(row: &SessionEvent) -> &str {
    row.payload
        .get("text")
        .and_then(Value::as_str)
        .expect("the row carries a `text` key")
}

/// `payload.<key>` of a row as a string.
fn str_at<'a>(row: &'a SessionEvent, key: &str) -> Option<&'a str> {
    row.payload.get(key).and_then(Value::as_str)
}

/// The rows a *driver* authored, i.e. the log minus the two kinds only `htui` can write.
///
/// `permission_answer` used to be on that list and is not since plan D93: a transport whose own
/// policy refused a call **reports** the answer ([`DriverEvent::PermissionAnswer`], `docs/ANA-4.md`
/// §4.1 as amended), so a filter that drops the kind would hide the one row
/// `rejected_tool_gets_failed_result`'s no-capability arm exists to assert, and would let a
/// transport pass criterion 4 by writing an answer row with no wire message behind it.
/// `prompt` and `follow_up` stay: no [`DriverEvent`] maps to either, so no driver can author one.
fn driver_rows(log: &[SessionEvent]) -> Vec<&SessionEvent> {
    log.iter()
        .filter(|row| !matches!(row.kind, EventKind::Prompt | EventKind::FollowUp))
        .collect()
}

/// The log as one JSON string with the run's identity substituted out.
///
/// Two replays of one script are two *steps*, so `run_step_id` and the agent-side session id in the
/// banner differ by construction and by nothing else. Everything else - `seq`, `turn`, `kind`,
/// `role`, `tool_call_id`, `payload`, `raw` and, critically, **`at`** - stays under comparison,
/// which is what makes criterion 2 a statement about wall-clock and scheduling independence rather
/// than a diff with an escape hatch.
fn without_identity(
    log: &[SessionEvent],
    step: StepId,
    session: Option<&AgentSessionRef>,
) -> String {
    let mut text = serde_json::to_string(log).expect("rows serialise");
    // The session id first: it embeds the step id, so substituting the step id first would leave a
    // half-rewritten reference behind.
    if let Some(session) = session {
        text = text.replace(session.as_str(), "<session_ref>");
    }
    text.replace(&step.to_string(), "<step_id>")
}

/// An assistant chunk in a named message group.
fn chunk(text: &str, message_id: &str) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some(message_id.to_owned()),
    }))
}

/// A `read` tool call.
fn tool_call(id: &str) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
        tool_call_id: id.to_owned(),
        title: "read a file".to_owned(),
        tool_kind: ToolKind::Read,
        input: json!({ "path": "README.md" }),
        locations: Vec::new(),
    }))
}

/// A completed tool result.
fn tool_result(id: &str, output: Value) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::ToolResult(ToolResultEvent {
        tool_call_id: id.to_owned(),
        status: ToolResultStatus::Completed,
        output: Some(output),
        locations: Vec::new(),
        terminal_reason: None,
    }))
}

/// The turn's `done`.
fn done(stop_reason: StopReason) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Done(DoneEvent { stop_reason }))
}

/// A permission request over `call`, offering one allow and one reject option.
fn park(request: &str, call: &str) -> ScriptEvent {
    ScriptEvent::ParkPermission(PermissionRequestEvent {
        request_id: PermissionRequestId::new(request),
        tool_call_id: Some(call.to_owned()),
        options: vec![
            PermissionOption {
                id: "allow-once".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                id: "reject-once".to_owned(),
                label: "Reject".to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ],
    })
}

/// Pulls and records envelopes until the transport emits a `permission_request`, and answers with
/// the request it emitted.
///
/// # Panics
///
/// When the stream ends, errors, or reaches its `done` without one.
async fn pump_to_permission<S: htui_core::store::RecorderStore>(
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, S>,
) -> PermissionRequestId {
    loop {
        let envelope = session
            .next_event()
            .await
            .expect("the transport must not fail before its permission request")
            .expect("the transport must reach its permission request");
        let found = match &envelope.event {
            DriverEvent::PermissionRequest(request) => Some(request.request_id.clone()),
            DriverEvent::Done(_) => panic!("the turn ended before its permission request"),
            _ => None,
        };
        recorder
            .record(envelope)
            .await
            .expect("recording must land");
        if let Some(id) = found {
            return id;
        }
    }
}

/// Pulls and records envelopes until one of `kind` has been recorded.
///
/// [`pump_to_permission`]'s sibling for the transports that have no permission request to pump to
/// (plan D80): a case that has to act *mid-turn* — cancel, answer, assert — has to stop the pull
/// somewhere, and the kind is the only coordinate every binding shares.
///
/// # Panics
///
/// When the stream ends, errors, or reaches its `done` without one.
async fn pump_to_kind<S: htui_core::store::RecorderStore>(
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, S>,
    kind: EventKind,
) {
    loop {
        let envelope = session
            .next_event()
            .await
            .unwrap_or_else(|error| {
                panic!("the transport must not fail before its `{kind}`: {error}")
            })
            .unwrap_or_else(|| panic!("the transport must reach its `{kind}`"));
        let found = EventKind::from(&envelope.event) == kind;
        let ended = matches!(envelope.event, DriverEvent::Done(_));
        recorder
            .record(envelope)
            .await
            .expect("recording must land");
        if found {
            return;
        }
        assert!(!ended, "the turn ended before its `{kind}`");
    }
}

// ---------------------------------------------------------------------------------------------
// `UsageSpy`: the one column the read seam does not expose
// ---------------------------------------------------------------------------------------------

/// One `set_step_usage` call a recorder made.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UsageCall {
    usage: Value,
    prompt_digest: Option<String>,
}

/// One `set_agent_box_quota` call a recorder made (plan D66-D68).
#[derive(Debug, Clone, PartialEq)]
struct QuotaCall {
    agent_id: AgentId,
    box_id: BoxId,
    quota: Value,
    quota_at: DateTime<Utc>,
}

/// A [`WriteStore`] that delegates to the case's store and remembers its `set_step_usage` calls.
///
/// `run_step.usage` and `run_step.prompt_digest` are returned by **no** [`ReadStore`] method -
/// `RunStepSummary` carries neither column, and a chat run has `item_id NULL`, so `ReadStore::runs`
/// cannot reach a chat step at all. Adding a read method to make them observable is exactly what
/// plan D15(a) defers to milestone 9, so this suite uses the device T4's `tests/recorder.rs`
/// already uses: wrap the store and watch the write. Generic over `S`, so a milestone 3 binding
/// over `PgStore` gets the same case for free.
///
/// `agent_box.quota` is the second such column, and for the same reason: the store suite is
/// generic over [`WriteStore`] and has no `agent_box` read at all, so the latch of plan D66-D68 is
/// observed where it is made.
struct UsageSpy<'a, S: WriteStore> {
    inner: &'a S,
    calls: Mutex<Vec<UsageCall>>,
    quota_calls: Mutex<Vec<QuotaCall>>,
}

impl<'a, S: WriteStore> UsageSpy<'a, S> {
    fn new(inner: &'a S) -> Self {
        Self {
            inner,
            calls: Mutex::new(Vec::new()),
            quota_calls: Mutex::new(Vec::new()),
        }
    }

    /// Every `set_step_usage` call so far, in order.
    fn calls(&self) -> Vec<UsageCall> {
        self.calls
            .lock()
            .expect("the spy log is never poisoned")
            .clone()
    }

    /// Every `set_agent_box_quota` call so far, in order.
    fn quota_calls(&self) -> Vec<QuotaCall> {
        self.quota_calls
            .lock()
            .expect("the spy log is never poisoned")
            .clone()
    }

    /// Logs one accepted `set_step_usage` write. Shared by the [`WriteStore`] and the
    /// `RecorderStore` impls, so the log is the same whichever trait the recorder is bound on.
    fn log_usage(&self, usage: Value, prompt_digest: Option<String>) {
        self.calls
            .lock()
            .expect("the spy log is never poisoned")
            .push(UsageCall {
                usage,
                prompt_digest,
            });
    }

    /// Logs one accepted `set_agent_box_quota` call, written or not (MOD-40 plan D4). Shared as
    /// [`UsageSpy::log_usage`] is.
    fn log_quota(&self, agent_id: AgentId, box_id: BoxId, quota: Value, quota_at: DateTime<Utc>) {
        self.quota_calls
            .lock()
            .expect("the spy log is never poisoned")
            .push(QuotaCall {
                agent_id,
                box_id,
                quota,
                quota_at,
            });
    }
}

impl<S: WriteStore> ReadStore for UsageSpy<'_, S> {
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
    // Delegated, none of them logged, for the reason the hierarchy block below gives: a decorator
    // owes `ReadStore` every method, and a chat session reads no orchestrated run.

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

impl<S: WriteStore> WriteStore for UsageSpy<'_, S> {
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
        self.inner.append_events(fence, events).await
    }
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> StoreResult<()> {
        // The write first, the log after: the guard is taken and dropped with no `.await` inside
        // its scope.
        self.inner
            .set_step_usage(fence, step, usage.clone(), prompt_digest.clone())
            .await?;
        self.log_usage(usage, prompt_digest);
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
        // The write first, the log after: the `set_step_usage` rule above, for the same reason.
        // Every call the store accepted is logged, written or not (MOD-40 plan D4).
        let written = self
            .inner
            .set_agent_box_quota(agent_id, box_id, quota.clone(), quota_at)
            .await?;
        self.log_quota(agent_id, box_id, quota, quota_at);
        Ok(written)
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
    /// Delegated, and deliberately not logged: this spy watches `set_step_usage` and the quota
    /// latch, and the chat path this suite drives never assembles a prompt (MOD-2 plan D97). The
    /// recorder's own `SpyStore` keeps the prompt log.
    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> StoreResult<()> {
        self.inner.set_step_prompt(fence, step, digest, trim).await
    }

    // ---- MOD-15 milestone 1: the hierarchy -------------------------------------------------
    //
    // Delegated, none of them logged: this spy watches `set_step_usage` and the quota latch, and
    // a chat session writes no hierarchy row. They are here because `WriteStore` has no default
    // bodies - a decorator owes every method - and not because any case reaches them.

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
    // Delegated, none of them logged, and for the hierarchy block's reason: a decorator owes
    // `WriteStore` every method. This spy counts `set_step_usage` and the quota latch, and a chat
    // run is minted by `start_chat_run`, never by `create_run` - nothing in MOD-4 changes what
    // there is to count, so nothing here records.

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

    // MOD-164: forwarded, never logged.
    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: htui_core::model::NewRunMemory,
    ) -> StoreResult<htui_core::model::RunMemoryWrite> {
        self.inner.write_run_memory(fence, step, new).await
    }

    // MOD-166 M1: forwarded, never logged.
    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> StoreResult<BTreeMap<RequirementId, i32>> {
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

    // MOD-70: forwarded, never logged (as MOD-42's relay methods).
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

/// The recorder's surface (MOD-41 plan D4, D5), logged exactly as the [`WriteStore`] impl logs.
///
/// Bounded on `RecorderStore` as well as [`WriteStore`] and forwarding to the inner store's
/// `RecorderStore` methods: an impl forwarding to a generic `S: WriteStore` cannot prove its
/// futures `Send` (plan fact-check P-1b). `S` sees both families, so every call on it is UFCS.
impl<S: WriteStore + htui_core::store::RecorderStore> htui_core::store::RecorderStore
    for UsageSpy<'_, S>
{
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> StoreResult<usize> {
        htui_core::store::RecorderStore::append_events(self.inner, fence, events).await
    }
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> StoreResult<()> {
        // The write first, the log after, as in the `WriteStore` impl.
        htui_core::store::RecorderStore::set_step_usage(
            self.inner,
            fence,
            step,
            usage.clone(),
            prompt_digest.clone(),
        )
        .await?;
        self.log_usage(usage, prompt_digest);
        Ok(())
    }
    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        // The write first, the log after, as in the `WriteStore` impl.
        let written = htui_core::store::RecorderStore::set_agent_box_quota(
            self.inner,
            agent_id,
            box_id,
            quota.clone(),
            quota_at,
        )
        .await?;
        self.log_quota(agent_id, box_id, quota, quota_at);
        Ok(written)
    }
}

/// One capped session played to its end, and everything a cap assertion needs from it.
///
/// A struct rather than a tuple because five of the six things this case reads about a run are
/// only observable in different places: the rows in the store, the verdict in the summary, the
/// turn's end in [`pump`]'s return, `run_step.usage` in the [`UsageSpy`], and the step's identity
/// in the log's own key.
struct Played {
    /// The persisted log, in `seq` order.
    log: Vec<SessionEvent>,
    /// What the recorder said it wrote, including [`RecorderSummary::cap_breach`].
    summary: RecorderSummary,
    /// The `done` the turn ended with, as the loop that drove it reported it.
    stop: DoneEvent,
    /// Every `set_step_usage` call, so the running spend the cap compared against is observable.
    usage_calls: Vec<UsageCall>,
    /// The step, for [`without_identity`].
    step: StepId,
    /// The transport's session id, for [`without_identity`].
    session: Option<AgentSessionRef>,
}

mod permissions;
mod quota;
mod transcript;
use permissions::*;
use quota::*;
use transcript::*;

#[cfg(test)]
mod tests;
