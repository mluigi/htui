//! Tests of `run_worker`.
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, DriverFuture, PermissionAnswer,
    PermissionRequestId, SessionSpec,
};
use htui_agent::error::DriverError;
use htui_agent::event::{
    DoneEvent, DriverEnvelope, DriverEvent, PermissionOption, PermissionOptionKind,
    PermissionRequestEvent, StopReason, ToolCallEvent, ToolKind,
};
use htui_agent::fake::FakeDriver;
use htui_agent::registry::{DriverFactory, TransportBuilder};
use htui_core::fixtures::{demo_at, edit_agent, ids};
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, BoxEdit, BoxId, CancelRequest, ChatRunSpec, DocumentId,
    EventKind, Executor, Gate, Item, ItemId, NewDocument, NewRepo, NewRun, NewRunStep,
    PermissionId, PermissionStatus, RepoId, Resolution, Run, RunCommand, RunCommandId,
    RunCommandKind, RunCommandStatus, RunId, RunMode, RunStatus, RunStep, RunStepCommit,
    SnapshotPhase, Status, StepId, StepPermission, StepRole, StepStatus, StopMode,
    TIMESTAMPTZ_DIGITS, Transport, WorkspaceId,
};
use htui_core::store::mem::MemFault;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, StepFence, WriteStore as _};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::{Clock, Command, CommandOutcome, EngineError, GateAnswer, GraphSource, Isolator};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore, Started};
use serde_json::json;
use tokio::sync::{Notify, mpsc};

use htui_worker::{
    CANCEL_ALREADY_REQUESTED, CANCEL_GRACE, CANCEL_REQUESTED, Role, promote_needs_the_walker,
    testing, unknown_executor, workspace_is_stopped,
};

use super::{
    FrameKind, HostGraphs, LiveChats, ORCH_NAMES, OrchReply, OrchRequest, PREEMPTED, ReplySink,
    RunReply, RunRequest, RunRuntime, RunServed, StepAuthor, TuiReplies, TuiRuns as _,
    WALK_PANICKED, production_for,
};
use crate::agent_worker::AgentRuntime;
use crate::store_worker::{
    self, Origin, QueueWrite, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest,
    spawn_with_runtimes,
};
use crate::ui::tabs::TabId;
use htui_mcp::McpHost;
use uuid::Uuid;

/// The scripted registry row every walk test runs on (blueprint F-O): an `acp` row, because
/// the fixture graphs gate every phase and stage 1's inline-approval interlock skips a `cli`
/// row at a gated phase; the factory reaches the fake by row data alone.
fn scripted_row(id: AgentId) -> Agent {
    Agent {
        id,
        name: "scripted".to_owned(),
        transport: Transport::Acp,
        billing: Billing::Subscription,
        models: Vec::new(),
        default_model: Some("sonnet".to_owned()),
        launch: json!({ "command": "unused", "args": [] }),
        settings: json!({}),
        enabled: true,
        created_at: demo_at(0, 0),
        updated_at: demo_at(0, 0),
    }
}

/// The scripted agent's `agent_box` on the demo box, probed ready (rung 3, plan D62).
fn ready_on_box(agent_id: AgentId, at: DateTime<Utc>) -> AgentBox {
    AgentBox {
        agent_id,
        box_id: ids::BOX,
        enabled: true,
        version: Some("0.0.0-fake".to_owned()),
        path: None,
        probed_at: Some(at),
        quota: None,
        quota_at: None,
        updated_at: at,
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    }
}

/// Blueprint F-O: the demo with every fixture agent disabled, one scripted agent and its
/// `agent_box` on the demo box, so rung 3 of the candidate chain names exactly it.
async fn seeded_store() -> (MemStore, AgentId) {
    seeded(MemStore::demo()).await
}

/// [`seeded_store`]'s seeding over `store` (MOD-41 T9: a demo whose box settings a case
/// edited).
async fn seeded(store: MemStore) -> (MemStore, AgentId) {
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(&store, &row).await.expect("the row is disabled");
    }
    let agent = AgentId::new();
    store
        .upsert_agent(&scripted_row(agent), None)
        .await
        .expect("the scripted row lands");
    store
        .upsert_agent_box(&ready_on_box(agent, demo_at(0, 0)))
        .await
        .expect("the agent_box row lands");
    // The demo project has no repo. A repo-less step chats in its session folder (MOD-145 P15),
    // but these cases promote a step and read its tree, so the fixture gives the project a
    // primary repo: the scope a default `StartRun` resolves to.
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    // MOD-41 OQ-5: a TUI sweep on a `tui` box claims every queued row of its box, and the
    // demo seeds one (`RUN_2` on `FEAT-3`). Its walk would play the sessions a case scripts
    // for its own runs, so the fixture ends it: every run a case sees is one it made.
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");
    (store, agent)
}

// -----------------------------------------------------------------------------------------
// The walk fixture (blueprint §8.9, F-O)
// -----------------------------------------------------------------------------------------

/// What one agent session does.
#[derive(Debug, Clone)]
enum Play {
    /// One turn, then `done`.
    Done,
    /// Waits on `release` before its first event; `reached` is raised when it starts waiting.
    Stall(Stall),
    /// The session's start panics.
    Panic,
    /// MOD-42 T4: `ToolCall`, `ParkPermission(request)`, then `Done`; the grace its session's
    /// `cancel` received is kept in the [`Park`]'s cell.
    Park(Park),
    /// MOD-11 B-9: before its turn the session calls each `(tool, arguments)` of htui's MCP
    /// server on its own token, through the fixture's real `McpHost` (D5's in-process
    /// client), and asserts each answered without `isError`; then one turn and `done`.
    Tools(Vec<(&'static str, serde_json::Value)>),
    /// MOD-125 M2: a session that never answers ([`Deaf`]): only the walk's token drop ends it.
    Deaf(Deaf),
}

/// MOD-125 M2: a session whose `next_event` never resolves and whose `cancel` records each
/// grace it is given and returns without ending the turn, so a graceful stop waits out its
/// grace and slack, and only an escalation (the token drop) ends the walk sooner.
#[derive(Debug, Clone, Default)]
struct Deaf {
    /// Raised at the session's first pull: the walk is live in its session.
    started: Arc<Notify>,
    graces: Arc<StdMutex<Vec<Duration>>>,
}

impl Deaf {
    /// Every grace the session's `cancel` received, in order.
    fn graces(&self) -> Vec<Duration> {
        self.graces.lock().expect("the cell").clone()
    }
}

/// [`Deaf`]'s session over the fake's.
#[derive(Debug)]
struct Deafened {
    inner: Box<dyn AgentSession>,
    deaf: Deaf,
}

impl AgentSession for Deafened {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        let started = Arc::clone(&self.deaf.started);
        Box::pin(async move {
            started.notify_one();
            std::future::pending().await
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        self.deaf.graces.lock().expect("the cell").push(grace);
        Box::pin(async { Ok(()) })
    }
}

/// A parking session's request and the grace its `cancel` was given, if it was cancelled.
#[derive(Debug, Clone)]
struct Park {
    request: PermissionRequestEvent,
    grace: Arc<StdMutex<Option<Duration>>>,
    /// How long the session's `cancel` waits before it ends the turn (MOD-125 M2: a session
    /// still inside a stop's grace).
    lag: Duration,
}

impl Park {
    /// A request over one `execute` call, offering one allow and one reject option.
    fn new() -> Self {
        Self {
            request: PermissionRequestEvent {
                request_id: PermissionRequestId::new("request-1"),
                tool_call_id: Some("call-1".to_owned()),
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
            },
            grace: Arc::default(),
            lag: Duration::ZERO,
        }
    }

    /// [`Park::new`] whose `cancel` ends the turn only `lag` after it is called.
    fn lagging(lag: Duration) -> Self {
        Self { lag, ..Self::new() }
    }

    /// The grace the session's `cancel` received; `None` while it was never cancelled.
    fn grace(&self) -> Option<Duration> {
        *self.grace.lock().expect("the cell")
    }

    /// The script: the gated call, the parked request, then `done`.
    fn script(&self) -> Script {
        Script::one_turn(vec![
            ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
                tool_call_id: "call-1".to_owned(),
                title: "run the suite".to_owned(),
                tool_kind: ToolKind::Execute,
                input: json!({ "command": "cargo test" }),
                locations: Vec::new(),
            })),
            ScriptEvent::ParkPermission(self.request.clone()),
            ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                stop_reason: StopReason::EndTurn,
            })),
        ])
    }
}

/// A stalled session's three signals.
#[derive(Debug, Clone, Default)]
struct Stall {
    reached: Arc<Notify>,
    release: Arc<Notify>,
    dropped: Arc<AtomicBool>,
}

/// The sessions the fixture's builds play, in build order; [`Play::Done`] once it is empty.
/// The second cell is the fixture's MCP host, once [`Fixture::runtime_with_tools`] made one.
#[derive(Debug, Default)]
struct Sessions(StdMutex<VecDeque<Play>>, StdMutex<Option<McpHost<Backend>>>);

impl Sessions {
    fn push(&self, play: Play) {
        self.0.lock().expect("the queue").push_back(play);
    }
}

/// The transport the scripted row reaches: one [`ScriptedDriver`] per session.
#[derive(Debug)]
struct Scripted(Arc<Sessions>);

impl TransportBuilder for Scripted {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        let play = self
            .0
            .0
            .lock()
            .expect("the queue")
            .pop_front()
            .unwrap_or(Play::Done);
        let script = match &play {
            Play::Park(park) => park.script(),
            Play::Done | Play::Stall(_) | Play::Panic | Play::Tools(_) | Play::Deaf(_) => {
                Script::one_turn(vec![ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::EndTurn,
                }))])
            }
        };
        Ok(Box::new(ScriptedDriver {
            inner: FakeDriver::new(agent.name.clone(), caps, script),
            play,
            mcp: self.0.1.lock().expect("the host cell").clone(),
        }))
    }
}

#[derive(Debug)]
struct ScriptedDriver {
    inner: FakeDriver,
    play: Play,
    mcp: Option<McpHost<Backend>>,
}

impl AgentDriver for ScriptedDriver {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> DriverFuture<'a, Box<dyn AgentSession>> {
        let token = spec
            .mcp
            .first()
            .and_then(|server| server.env.get(htui_mcp::ENV_TOKEN))
            .cloned();
        let kind = scope_kind(&prompt);
        let inner = self.inner.start(spec, prompt);
        let play = self.play.clone();
        let mcp = self.mcp.clone();
        Box::pin(async move {
            let session = inner.await?;
            match play {
                Play::Done => Ok(session),
                Play::Tools(calls) => {
                    let host = mcp.expect("a `Play::Tools` session runs over a hosted runtime");
                    let token = token.expect("the spec carries htui's server");
                    let mut client = host.client(&token).expect("the session's token is live");
                    client.initialize().await.expect("initialize is answered");
                    for (tool, mut arguments) in calls {
                        if let Some(kind) = &kind {
                            with_kind(&mut arguments, kind);
                        }
                        let result = client
                            .call(tool, arguments)
                            .await
                            .expect("the call is answered");
                        assert!(!result.is_error, "{tool}: {}", result.text);
                    }
                    Ok(session)
                }
                Play::Stall(stall) => Ok(Box::new(Stalled {
                    inner: session,
                    stall,
                    released: false,
                }) as Box<dyn AgentSession>),
                Play::Panic => panic!("a scripted session panics"),
                Play::Park(park) => Ok(Box::new(Graced {
                    inner: session,
                    grace: park.grace,
                    lag: park.lag,
                }) as Box<dyn AgentSession>),
                Play::Deaf(deaf) => Ok(Box::new(Deafened {
                    inner: session,
                    deaf,
                }) as Box<dyn AgentSession>),
            }
        })
    }
}

/// The session scope's output kind, read off the prompt's D19 `output` trailer — the engine
/// renders it exactly when a tool host serves the session and the phase has a kind.
fn scope_kind(prompt: &str) -> Option<String> {
    let (_, rest) = prompt.rsplit_once("Write your `")?;
    let (kind, _) = rest.split_once("` document by calling the `document_write` tool")?;
    Some(kind.to_owned())
}

/// Blueprint §9.2(d): every `"{kind}"` in a call's string values becomes the scope's kind.
fn with_kind(value: &mut serde_json::Value, kind: &str) {
    match value {
        serde_json::Value::String(text) => *text = text.replace("{kind}", kind),
        serde_json::Value::Array(values) => {
            for value in values {
                with_kind(value, kind);
            }
        }
        serde_json::Value::Object(fields) => {
            for value in fields.values_mut() {
                with_kind(value, kind);
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

/// A session that keeps the grace its `cancel` was given (MOD-42 B-19).
#[derive(Debug)]
struct Graced {
    inner: Box<dyn AgentSession>,
    grace: Arc<StdMutex<Option<Duration>>>,
    lag: Duration,
}

impl AgentSession for Graced {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        self.inner.next_event()
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        *self.grace.lock().expect("the cell") = Some(grace);
        let lag = self.lag;
        let cancel = self.inner.cancel(grace);
        Box::pin(async move {
            tokio::time::sleep(lag).await;
            cancel.await
        })
    }
}

/// A session that waits on its [`Stall`] before its first event, and says when it is dropped.
#[derive(Debug)]
struct Stalled {
    inner: Box<dyn AgentSession>,
    stall: Stall,
    released: bool,
}

impl Drop for Stalled {
    fn drop(&mut self) {
        self.stall.dropped.store(true, Ordering::SeqCst);
    }
}

impl AgentSession for Stalled {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if !self.released {
                self.stall.reached.notify_one();
                self.stall.release.notified().await;
                self.released = true;
            }
            self.inner.next_event().await
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        // MOD-42 B-11: a cancelled session stalls no longer, so the graceful drain that
        // follows a cancel reads the turn's `done` at once instead of waiting out its bound.
        self.released = true;
        self.inner.cancel(grace)
    }
}

/// Blueprint H-2: `base + (tokio now - start)`, so a `start_paused` test moves the rows'
/// timestamps with the heartbeat's own sleeps. It moves no lease fence: since MOD-41 T2 (plan
/// D3) the heartbeat fences on tokio's monotonic clock, never on a `Clock`.
#[derive(Debug)]
struct TokioClock {
    base: DateTime<Utc>,
    start: tokio::time::Instant,
}

impl TokioClock {
    fn new() -> Self {
        Self {
            base: Utc::now(),
            start: tokio::time::Instant::now(),
        }
    }
}

impl Clock for TokioClock {
    fn now(&self) -> DateTime<Utc> {
        let elapsed = TimeDelta::from_std(self.start.elapsed()).expect("a test is short");
        (self.base + elapsed).trunc_subsecs(TIMESTAMPTZ_DIGITS)
    }
}

/// D203's author for tests: one document of the phase's `output_kind` per step.
#[derive(Debug)]
struct OutputAuthor;

impl StepAuthor for OutputAuthor {
    fn document(&self, item: ItemId, step: &RunStep, phase: &SnapshotPhase) -> Option<NewDocument> {
        Some(NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: phase.output_kind.clone(),
            title: format!("{} (attempt {})", phase.output_kind, step.attempt),
            body: "authored".to_owned(),
            produced_by_step_id: Some(step.id),
            created_by: ids::USER,
            created_at: Utc::now(),
        })
    }
}

/// The seeded store, the sessions its builds play, and the isolator its runs use.
pub(crate) struct Fixture {
    pub(crate) store: MemStore,
    sessions: Arc<Sessions>,
    isolator: Arc<FakeIsolator>,
}

impl Fixture {
    pub(crate) async fn new() -> Self {
        Self::over(MemStore::demo()).await
    }

    /// The fixture over `store`, seeded as [`Self::new`]'s (MOD-41 T9: a demo whose box
    /// settings a case edited).
    async fn over(store: MemStore) -> Self {
        let (store, _) = seeded(store).await;
        Self {
            store,
            sessions: Arc::default(),
            isolator: Arc::new(FakeIsolator::new()),
        }
    }

    /// The registry the scripted row reaches the fake through, by row data (`acp`).
    fn factory(&self) -> DriverFactory {
        let mut factory = DriverFactory::new();
        factory.register("acp", Box::new(Scripted(Arc::clone(&self.sessions))));
        factory
    }

    /// Blueprint §8.9's runtime: the fakes, a tokio-time clock and the output author.
    pub(crate) fn runtime(&self) -> RunRuntime {
        RunRuntime::with_parts(
            Arc::clone(&self.isolator) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            self.factory(),
        )
        .with_clock(Arc::new(TokioClock::new()))
        .with_author(Arc::new(OutputAuthor))
    }

    /// MOD-11 B-9: the production path — the fakes and the tokio-time clock, a real
    /// `McpHost<Backend>` over the fixture's store, and **no author**: every document is one
    /// a session wrote through `document_write`.
    fn runtime_with_tools(&self) -> RunRuntime {
        let host =
            McpHost::new(Backend::memory(self.store.clone())).expect("an absolute binary path");
        *self.sessions.1.lock().expect("the host cell") = Some(host.clone());
        RunRuntime::with_parts(
            Arc::clone(&self.isolator) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            self.factory(),
        )
        .with_clock(Arc::new(TokioClock::new()))
        .with_tool_host(Arc::new(host))
    }

    pub(crate) async fn run(&self, id: RunId) -> Run {
        self.store
            .run(id)
            .await
            .expect("the read answers")
            .expect("the run exists")
    }

    async fn item(&self, id: ItemId) -> Item {
        self.store
            .item(id)
            .await
            .expect("the read answers")
            .expect("the item exists")
    }

    async fn steps(&self, run: RunId) -> Vec<RunStep> {
        self.store.run_steps(run).await.expect("the read answers")
    }
}

/// How long a test waits for any one reply before it calls the worker stuck.
const PATIENCE: Duration = Duration::from_secs(20);

/// A store worker over the fixture's store, with the run runtime under test.
pub(crate) struct Worker {
    requests: mpsc::UnboundedSender<RequestEnvelope>,
    replies: mpsc::UnboundedReceiver<ReplyEnvelope>,
    seen: Vec<ReplyEnvelope>,
    seq: u64,
}

impl Worker {
    pub(crate) fn spawn(store: &MemStore, runtime: RunRuntime) -> Self {
        let (requests, requests_rx) = mpsc::unbounded_channel();
        let (replies_tx, replies) = mpsc::unbounded_channel();
        let _worker = spawn_with_runtimes(
            Started::detached(Backend::memory(store.clone())),
            requests_rx,
            replies_tx,
            AgentRuntime::new(DriverFactory::new()),
            runtime,
        );
        Self {
            requests,
            replies,
            seen: Vec::new(),
            seq: 0,
        }
    }

    /// Sends `request` from `origin` at the next `seq`.
    pub(crate) fn send(&mut self, origin: Origin, request: StoreRequest) -> u64 {
        self.seq += 1;
        self.send_at(origin, self.seq, request)
    }

    /// Sends `request` from `origin` at exactly `seq`.
    fn send_at(&mut self, origin: Origin, seq: u64, request: StoreRequest) -> u64 {
        self.seq = self.seq.max(seq);
        self.requests
            .send(RequestEnvelope {
                seq,
                origin,
                request,
            })
            .expect("the worker is running");
        seq
    }

    /// The first non-stream reply at `seq`, waiting for it.
    pub(crate) async fn reply(&mut self, seq: u64) -> StoreReply {
        self.envelope(seq).await.reply
    }

    /// The first non-stream envelope at `seq`, waiting for it.
    pub(crate) async fn envelope(&mut self, seq: u64) -> ReplyEnvelope {
        self.envelope_within(seq, PATIENCE).await
    }

    /// [`Self::envelope`], waiting up to `patience` for each arrival.
    async fn envelope_within(&mut self, seq: u64, patience: Duration) -> ReplyEnvelope {
        loop {
            if let Some(at) = self.seen.iter().position(|envelope| {
                envelope.seq == seq && !matches!(envelope.reply, StoreReply::RunStream(_))
            }) {
                return self.seen.remove(at);
            }
            let envelope = tokio::time::timeout(patience, self.replies.recv())
                .await
                .unwrap_or_else(|_| panic!("no reply at seq {seq} within {patience:?}"))
                .expect("the worker is running");
            self.seen.push(envelope);
        }
    }

    /// Whatever has arrived by now.
    fn drain(&mut self) {
        while let Ok(envelope) = self.replies.try_recv() {
            self.seen.push(envelope);
        }
    }
}

/// `StartRun` for `item`, manual, default scope.
pub(crate) fn start_run(item: ItemId) -> StoreRequest {
    StoreRequest::Orch(OrchRequest::Command(Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }))
}

/// [`start_run`] recording `workspace` on the run (MOD-125 D3), so its stop reaches it.
fn start_run_in(item: ItemId, workspace: WorkspaceId) -> StoreRequest {
    StoreRequest::Orch(OrchRequest::Command(Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: Some(workspace),
        on: None,
    }))
}

/// `future`, or a panic naming what did not happen.
async fn within<T>(what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(PATIENCE, future)
        .await
        .unwrap_or_else(|_| panic!("{what} did not happen within {PATIENCE:?}"))
}

/// The outcome of a `Done` reply, or a panic showing what came instead.
fn outcome(reply: StoreReply) -> CommandOutcome {
    match reply {
        StoreReply::Orch(OrchReply::Done(outcome)) => *outcome,
        other => panic!("expected a command outcome, got {other:?}"),
    }
}

/// The one run of `item` a test has just started: the demo's own runs left out (MOD-144's
/// demo gives `CLEAN-1` its failed `RUN_6`).
pub(crate) async fn only_run(store: &MemStore, item: ItemId) -> RunId {
    let seeded: Vec<RunId> = htui_core::fixtures::demo_data()
        .runs
        .iter()
        .map(|run| run.id)
        .collect();
    let runs: Vec<_> = store
        .runs(item)
        .await
        .expect("the read answers")
        .into_iter()
        .filter(|run| !seeded.contains(&run.id))
        .collect();
    assert_eq!(runs.len(), 1, "one run of the item: {runs:?}");
    runs[0].id
}

/// The latest step at `position` of `run`.
pub(crate) async fn step_at(fixture: &Fixture, run: RunId, position: i32) -> RunStep {
    fixture
        .steps(run)
        .await
        .into_iter()
        .filter(|step| step.position == position)
        .max_by_key(|step| step.attempt)
        .expect("a step at the position")
}

/// A parked run of `HTUI_ANA_2`: its `research` step awaits approval.
pub(crate) async fn parked(fixture: &Fixture, worker: &mut Worker) -> (RunId, RunStep) {
    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    let CommandOutcome::Started { run, rest } = outcome(worker.reply(start).await) else {
        panic!("a start answers Started");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    (run, step_at(fixture, run, 0).await)
}

// -----------------------------------------------------------------------------------------
// MOD-42 T4: the durable, graceful cancel (plan D11-D13, OQ-3, OQ-5)
// -----------------------------------------------------------------------------------------

/// `c` on `run`.
fn cancel(run: RunId) -> StoreRequest {
    StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run }))
}

/// `p` on `step` of `run`, no chat open.
fn promote(run: RunId, step: StepId) -> StoreRequest {
    StoreRequest::Orch(OrchRequest::Command(Command::PromoteStep {
        run,
        step,
        chat_open: false,
    }))
}

/// The run commands of `run` (MemStore's test-support reader: no trait method lists them).
fn commands_of(fixture: &Fixture, run: RunId) -> Vec<RunCommand> {
    fixture
        .store
        .command_rows()
        .into_iter()
        .filter(|row| row.run_id == run)
        .collect()
}

/// A pending cancel of `run`, written as a TUI on this box would (D12 step 2).
async fn requested(fixture: &Fixture, run: RunId) -> RunCommandId {
    match fixture
        .store
        .request_cancel(run, ids::USER, ids::BOX)
        .await
        .expect("the request answers")
    {
        CancelRequest::Inserted(id) => id,
        other @ CancelRequest::AlreadyPending(_) => panic!("a first cancel inserts: {other:?}"),
    }
}

/// The relay row `id`.
fn relay_row(fixture: &Fixture, id: PermissionId) -> StepPermission {
    fixture
        .store
        .relay_rows()
        .into_iter()
        .find(|row| row.id == id)
        .expect("the relay row exists")
}

/// The first `pending` relay row, once a walk parked one.
async fn a_pending_request(fixture: &Fixture) -> StepPermission {
    within("a request parking", async {
        loop {
            if let Some(row) = fixture
                .store
                .relay_rows()
                .into_iter()
                .find(|row| row.status == PermissionStatus::Pending)
            {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

/// One command poll of `runtime`, settled.
async fn polled(runtime: &mut RunRuntime, fixture: &Fixture) {
    let (replies, _answers) = mpsc::unbounded_channel();
    runtime.poll_commands(
        &Backend::memory(fixture.store.clone()),
        &replies,
        &LiveChats::default(),
    );
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
}

/// The frames (not the acknowledgements) received so far, taken out of `seen`.
fn frames(worker: &mut Worker) -> Vec<(Origin, u64, super::RunFrame)> {
    worker.drain();
    let (frames, rest): (Vec<_>, Vec<_>) =
        std::mem::take(&mut worker.seen)
            .into_iter()
            .partition(|envelope| {
                matches!(&envelope.reply, StoreReply::RunStream(frame)
                if !matches!(frame.kind, FrameKind::Subscribed))
            });
    worker.seen = rest;
    frames
        .into_iter()
        .map(|envelope| match envelope.reply {
            StoreReply::RunStream(frame) => (envelope.origin, envelope.seq, frame),
            _ => unreachable!("partitioned above"),
        })
        .collect()
}

/// One request per entry of `ORCH_NAMES`, in its order.
fn every_orch_request() -> Vec<OrchRequest> {
    let (run, step) = (RunId::new(), StepId::new());
    vec![
        OrchRequest::Command(Command::StartRun {
            item: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        }),
        OrchRequest::Command(Command::AnswerGate {
            run,
            step,
            answer: GateAnswer::Approved,
        }),
        OrchRequest::Command(Command::RetryStep { run, step }),
        OrchRequest::Command(Command::CancelRun { run }),
        OrchRequest::Command(Command::SelectFanout {
            run,
            position: 0,
            attempt: 1,
            winner: step,
        }),
        OrchRequest::Command(Command::PromoteStep {
            run,
            step,
            chat_open: false,
        }),
        OrchRequest::Command(Command::AcceptArtifact {
            run,
            step,
            chat_live: false,
        }),
        OrchRequest::Command(Command::Unblock {
            item: ids::HTUI_ANA_2,
        }),
        OrchRequest::Command(Command::CloseOut {
            item: ids::HTUI_ANA_2,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        }),
        OrchRequest::CloseOutPreview {
            item: ids::HTUI_ANA_2,
        },
        OrchRequest::Cleanup { run },
        OrchRequest::Command(Command::Collect {
            run,
            consents: Vec::new(),
        }),
    ]
}

/// A run of `item` another process claimed an hour ago (`started_at`) under a lease that
/// lapsed at once: `running`, its lease expired, its owner not this one. No step was created.
async fn stranded(fixture: &Fixture, item: ItemId) -> RunId {
    stranded_on(fixture, item, ids::BOX).await
}

/// [`stranded`] on `box_id`: targeted at it and claimed there (MOD-42 D12 step 4).
async fn stranded_on(fixture: &Fixture, item: ItemId, box_id: BoxId) -> RunId {
    stranded_with(fixture, item, box_id, None).await
}

/// A `queued` run of `item` another process enqueued five minutes ago and never claimed.
async fn queued_by_another(fixture: &Fixture, item: ItemId) -> RunId {
    let backend = Backend::memory(fixture.store.clone());
    let row = fixture.item(item).await;
    let app = fixture.store.app_settings().await.expect("the settings");
    let resolved = htui_orch::resolve(
        &fixture.store,
        &HostGraphs(backend),
        &row,
        RunMode::Manual,
        &app,
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the item resolves");
    let run = RunId::new();
    fixture
        .store
        .create_run(NewRun {
            workspace_id: None,
            id: run,
            project_id: row.project_id,
            item_id: row.id,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: resolved.snapshot,
            repo_scope: resolved.repo_scope,
            queued_at: Utc::now() - TimeDelta::minutes(5),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the run lands");
    run
}

/// Polls the store until `run` reaches `status`.
async fn rests_at(fixture: &Fixture, run: RunId, status: RunStatus) {
    rests_within(fixture, run, status, PATIENCE).await;
}

/// [`rests_at`] with a patience of its own: a paused-clock case waits out sweep periods.
async fn rests_within(fixture: &Fixture, run: RunId, status: RunStatus, patience: Duration) {
    tokio::time::timeout(patience, async {
        while fixture.run(run).await.status != status {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {run} did not reach `{status}` within {patience:?}"));
}

/// The scripted agent's id in the fixture's registry.
async fn scripted_agent(fixture: &Fixture) -> AgentId {
    fixture
        .store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.enabled)
        .expect("the fixture enables exactly the scripted row")
        .agent
        .id
}

// -----------------------------------------------------------------------------------------
// MOD-41 T9: the executor gate (I-1, plan D12, D13, OQ-4, OQ-5)
// -----------------------------------------------------------------------------------------

/// The box's executor set through its editor (MOD-41 plan D10).
async fn set_executor(fixture: &Fixture, executor: Executor) {
    let row = fixture
        .store
        .box_row(ids::BOX)
        .await
        .expect("the read answers")
        .expect("the demo box");
    let edited = fixture
        .store
        .edit_box(
            ids::BOX,
            row.edit_version,
            BoxEdit {
                executor: Some(executor),
                ..BoxEdit::default()
            },
        )
        .await
        .expect("the edit answers");
    assert!(
        matches!(edited, CasOutcome::Applied(_)),
        "the executor was written: {edited:?}"
    );
}

/// The fixture over a demo whose box settings are `settings` (plan D9: a value the editor
/// cannot write).
async fn fixture_with_box_settings(settings: serde_json::Value) -> Fixture {
    let mut data = htui_core::fixtures::demo_data();
    for row in &mut data.boxes {
        row.settings = settings.clone();
    }
    Fixture::over(MemStore::from_demo(data)).await
}

/// One command served on `runtime` at `seq`, settled, and its answer.
async fn served(
    runtime: &mut RunRuntime,
    fixture: &Fixture,
    seq: u64,
    request: StoreRequest,
) -> StoreReply {
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            },
            &LiveChats::default(),
        )
        .await;
    assert!(matches!(served, RunServed::Deferred), "{served:?}");
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    drop(replies);
    let mut reply = None;
    while let Ok(envelope) = answers.try_recv() {
        if envelope.seq == seq && !matches!(envelope.reply, StoreReply::RunStream(_)) {
            reply = Some(envelope.reply);
        }
    }
    reply.expect("the command was answered")
}

/// One sweep of `runtime`, settled.
async fn swept(runtime: &mut RunRuntime, fixture: &Fixture) {
    let (replies, _answers) = mpsc::unbounded_channel();
    runtime.sweep(&Backend::memory(fixture.store.clone()), &replies);
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
}

/// A [`stranded`] run of `item` whose live lease a stranger took for a day: the box's worker
/// walking it.
async fn walked_by_a_stranger(fixture: &Fixture, item: ItemId) -> RunId {
    let run = stranded(fixture, item).await;
    assert!(
        fixture
            .store
            .take_lease(run, ids::BOX, Uuid::now_v7(), TimeDelta::days(1))
            .await
            .expect("the take answers"),
        "the box's worker walks it, for a day"
    );
    run
}

/// I-7 after a graceful cancel reached `parked`: its row reads `cancelled` and its step's
/// log holds one `permission_answer {cancelled: true}`.
async fn assert_answered_cancelled_once(fixture: &Fixture, parked: &StepPermission) {
    assert_eq!(
        relay_row(fixture, parked.id).status,
        PermissionStatus::Cancelled,
        "the parked request was answered `cancelled`"
    );
    let answers = permission_answers(fixture, parked.run_step_id).await;
    assert_eq!(answers.len(), 1, "I-7's row exactly once: {answers:?}");
    assert_eq!(answers[0]["cancelled"], true, "{answers:?}");
}

/// One command poll of `runtime` under `live`, settled, while a pane watches `item`: the kinds
/// of the frames published for it meanwhile.
async fn polled_watching(
    runtime: &mut RunRuntime,
    fixture: &Fixture,
    item: ItemId,
    live: &LiveChats,
) -> Vec<FrameKind> {
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
    runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq: 1,
                origin: Origin::Tab(TabId("backlog")),
                request: StoreRequest::RunStream { item },
            },
            &LiveChats::default(),
        )
        .await;
    while answers.try_recv().is_ok() {}
    runtime.poll_commands(&backend, &replies, live);
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    drop(replies);
    let mut frames = Vec::new();
    while let Ok(envelope) = answers.try_recv() {
        if let StoreReply::RunStream(frame) = envelope.reply {
            frames.push(frame.kind);
        }
    }
    frames
}

// -----------------------------------------------------------------------------------------
// MOD-125 M2 T3: the command poll applies a workspace stop (plan D2, D4)
// -----------------------------------------------------------------------------------------

/// `PLATFORM` stopped in `mode` by the demo user, as a TUI anywhere would (M1's verb).
async fn stop_platform(fixture: &Fixture, mode: StopMode) {
    fixture
        .store
        .stop_workspace(ids::WORKSPACE_PLATFORM, mode, ids::USER, Utc::now())
        .await
        .expect("the stop is recorded");
}

/// A [`stranded_in`] `PLATFORM` run of `item` whose lease `runtime`'s process took for a day:
/// leased here, with no walk of it live.
async fn held_here(fixture: &Fixture, runtime: &RunRuntime, item: ItemId) -> RunId {
    let run = stranded_in(fixture, item, ids::WORKSPACE_PLATFORM).await;
    let owner = testing::probe(runtime).owner();
    assert!(
        fixture
            .store
            .take_lease(run, ids::BOX, owner, TimeDelta::days(1))
            .await
            .expect("the take answers"),
        "this process holds the run"
    );
    run
}

/// [`stranded`] recording `workspace` on the run (MOD-125 M2: a stop reaches it).
async fn stranded_in(fixture: &Fixture, item: ItemId, workspace: WorkspaceId) -> RunId {
    stranded_with(fixture, item, ids::BOX, Some(workspace)).await
}

/// [`stranded_on`] with the run's `workspace_id`.
async fn stranded_with(
    fixture: &Fixture,
    item: ItemId,
    box_id: BoxId,
    workspace: Option<WorkspaceId>,
) -> RunId {
    let backend = Backend::memory(fixture.store.clone());
    let row = fixture.item(item).await;
    let app = fixture.store.app_settings().await.expect("the settings");
    let resolved = htui_orch::resolve(
        &fixture.store,
        &HostGraphs(backend),
        &row,
        RunMode::Manual,
        &app,
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the item resolves");
    let past = Utc::now() - TimeDelta::hours(1);
    let run = RunId::new();
    fixture
        .store
        .create_run(NewRun {
            workspace_id: workspace,
            id: run,
            project_id: row.project_id,
            item_id: row.id,
            mode: RunMode::Manual,
            target_box_id: box_id,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: resolved.snapshot,
            repo_scope: resolved.repo_scope,
            queued_at: past,
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the run lands");
    let claim = fixture
        .store
        .claim_run(run, box_id, Uuid::now_v7(), past, TimeDelta::zero())
        .await
        .expect("the claim answers");
    assert!(claim.is_admitted(), "{claim}");
    run
}

/// The `permission_answer` payloads in `step`'s log.
async fn permission_answers(fixture: &Fixture, step: StepId) -> Vec<serde_json::Value> {
    fixture
        .store
        .step_events(step)
        .await
        .expect("the read answers")
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.kind == EventKind::PermissionAnswer)
        .map(|row| row.payload)
        .collect()
}

/// How long an escalated stop may take to settle: one poll and a margin, well under
/// [`htui_worker::STOP_SLACK`], so a forced stop that waits out its own slack instead of
/// dropping the walk at once misses it.
const ESCALATED: Duration = Duration::from_secs(3);

const _: () = assert!(ESCALATED.as_secs() < htui_worker::STOP_SLACK.as_secs());

/// How long [`a_stop_waits_out_its_own_slack`]'s session takes to end its turn once
/// cancelled: past the cancel path's 1 s slack, inside [`htui_worker::STOP_SLACK`].
const STOP_LAG: Duration = Duration::from_secs(3);

const _: () =
    assert!(STOP_LAG.as_secs() > 1 && STOP_LAG.as_secs() < htui_worker::STOP_SLACK.as_secs());

mod cancel_poll;
mod commands;
mod executor;
mod frames_stream;
mod offline;
mod replies;
mod resume;
mod stop;
mod stopped_workspace;
mod sweep;
mod sweep_cancel;
mod worker_box;
