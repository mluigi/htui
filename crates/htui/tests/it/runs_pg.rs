//! MOD-4 milestone 6 against live Postgres (plan Task 9, blueprint §11): ANA-2 §12 criteria 17 and
//! 20, ANA-5 criterion 18's persistence half, and plan D161's unblock edge (MOD-144: `blocked ->
//! open`, the item following its parked run), each driven through the production
//! `run_worker::RunRuntime` over a `Backend::Online`.
//!
//! The fakes suite (`htui-orch`'s conformance over `MemStore`) and the harness suites
//! (`tests/chat.rs`, `tests/backlog.rs`) prove the same criteria against a memory store. What only
//! this file can prove is that the writes they rely on are the ones **Postgres** accepts: the
//! item-law edge T1 added is one that `PgStore`'s transition accepts, the close-out lands on the
//! server as one write (the summary, its `(repo, step)` rows read from the server's
//! `run_step_commit`, and the `closed` item together, or neither: a live run and a commit insert
//! that fails after the document's are both refused inside `PgStore`'s own transaction with
//! nothing written), and a promoted step's continued log is read back through the writer from the
//! server, not from a mirror window (H-9): the step's second turn is written straight to the
//! server, so the chat's turns follow a tail the shell never wrote itself.
//!
//! MOD-7 milestone 3 adds criterion 14's capability half and ANA-2 §4.10's claim-time half, driven
//! through the same `RunRuntime`: the enqueue refusal reads tags through
//! `htui_worker::HostGraphs`, and the claim's through `PgStore::claim_run`.
//!
//! Every case builds the same stack: a throwaway database with the demo world
//! (`testkit::demo_db`), a throwaway mirror (`CacheStore`), `Backend::Online` over the two, and a
//! [`Harness`] over that backend with a `RunRuntime` whose isolator and verifier are the fakes and
//! whose sessions are scripted. The candidate chain names exactly one agent, seeded through
//! `db.store` (blueprint F-O). The Harness answers `ConnectionInfo` at start, which over a
//! non-`Memory` backend reaches the keyring, so every case holds a `testkit::mock_keyring` guard.
//!
//! MOD-42 T6 (blueprint §9.2) adds the relay across boxes for an in-process walk: the TUI's
//! runtime walks a session that parks on a permission request, and a second `PgStore` client
//! registered as another box answers it from its own relay view.
//!
//! MOD-70 T4 (blueprint §8) adds a follow-up the same client queues while that session is parked:
//! the TUI sends it when the parked turn ends, and the case probes `run_command` directly for the
//! row's `text IS NULL` (PRD metric 3).
//!
//! Each case prints `testkit::SKIP` and returns with `HTUI_TEST_DATABASE_URL` unset, and panics
//! instead when `CI` is set (plan D13), like every other Postgres-backed suite.
#![cfg(feature = "testkit")]

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use htui::agent_worker::AgentRuntime;
use htui::app::Action;
use htui::run_worker::{OrchRequest, RunRuntime, StepAuthor};
use htui::store_worker::StoreRequest;
use htui::testkit::Harness;
use htui::ui::tabs::ChatTab;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{AgentDriver, DriverCaps, PermissionRequestId};
use htui_agent::event::{
    DoneEvent, DriverEvent, PermissionOption, PermissionOptionKind, PermissionRequestEvent,
    StopReason, TextChunk, ToolCallEvent, ToolKind, UsageEvent,
};
use htui_agent::fake::{FakeAdapter, FakeDriver};
use htui_agent::registry::{DriverFactory, TransportBuilder};
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{
    AcceptedReconfirm, Agent, AgentBox, AgentId, AnswerOutcome, Billing, BoxEdit, CitationKind,
    DocumentHead, DocumentId, Draft, DraftId, DraftStatus, EventKind, EventRole, FollowUpRequest,
    FollowUpText, Item, ItemId, ItemPatch, LinkKind, NewDocument, NewDraft, NewFollowUp, NewRepo,
    PermissionStatus, RepoId, RequirementId, RequirementPatch, Resolution, Run, RunCommandId,
    RunId, RunMode, RunStatus, RunStep, RunStepCommit, SessionEvent, SnapshotPhase, Status, StepId,
    StepPermission, StepStatus, Transport, UsageTotals,
};
use htui_core::store::{
    CasOutcome, DraftStore, ReadStore as _, StepFence, StoreError, WriteStore as _,
};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::{Command, GateAnswer};
use htui_store::{Backend, CacheStore, PgStore, testkit};
use serde_json::{Value, json};
use sqlx::Row as _;
use sqlx::postgres::PgPool;

/// How long a case waits for the rows a chat writes before it calls the chat stuck.
const PATIENCE: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------------------------
// The stack
// ---------------------------------------------------------------------------------------------

/// Blueprint D203's author: one document of the phase's `output_kind` per step, so every gate a
/// walk parks at has the output an approval needs. The body carries no front matter, so a
/// `review` settles `ok` and parks for the human (plan D10), which is what the escalation case
/// rejects.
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

/// What every walk session reports before it ends its one turn: a nonzero spend, so the promoted
/// step's `run_step.usage` has a pre-promotion sum to carry forward.
fn walk_usage() -> UsageEvent {
    UsageEvent {
        input_tokens: Some(100),
        output_tokens: Some(10),
        cost_micros: Some(1_000),
        ..UsageEvent::default()
    }
}

/// What each turn of the promoted chat reports.
fn chat_usage() -> UsageEvent {
    UsageEvent {
        input_tokens: Some(7),
        output_tokens: Some(3),
        cost_micros: Some(50),
        ..UsageEvent::default()
    }
}

/// The walk's transport: every session plays one turn — a usage report, then `done`.
#[derive(Debug)]
struct Walks;

impl TransportBuilder for Walks {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        Ok(Box::new(FakeDriver::new(
            agent.name.clone(),
            caps,
            Script::one_turn(vec![
                ScriptEvent::Emit(DriverEvent::Usage(walk_usage())),
                done(),
            ]),
        )))
    }
}

/// MOD-11 T6: every session plays one `done` turn after writing its document through
/// `document_write` on its own token (the in-process client of the runtime's host); the bodies
/// are taken in build order.
#[derive(Debug, Clone, Default)]
struct ToolWriter(
    Arc<std::sync::Mutex<Option<htui_mcp::McpHost<Backend>>>>,
    Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
);

impl ToolWriter {
    fn with_bodies(bodies: impl IntoIterator<Item = String>) -> Self {
        let writer = Self::default();
        writer.1.lock().expect("the body queue").extend(bodies);
        writer
    }
}

impl TransportBuilder for ToolWriter {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        Ok(Box::new(ToolWriting {
            inner: FakeDriver::new(agent.name.clone(), caps, Script::one_turn(vec![done()])),
            host: self
                .0
                .lock()
                .expect("the host cell")
                .clone()
                .expect("the stack set the host"),
            body: self
                .1
                .lock()
                .expect("the body queue")
                .pop_front()
                .unwrap_or_else(|| "a document".to_owned()),
        }))
    }
}

/// [`ToolWriter`]'s driver.
#[derive(Debug)]
struct ToolWriting {
    inner: FakeDriver,
    host: htui_mcp::McpHost<Backend>,
    body: String,
}

impl AgentDriver for ToolWriting {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: htui_agent::driver::SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn htui_agent::driver::AgentSession>> {
        let token = spec
            .mcp
            .first()
            .and_then(|server| server.env.get(htui_mcp::ENV_TOKEN))
            .cloned();
        let inner = self.inner.start(spec, prompt);
        Box::pin(async move {
            let session = inner.await?;
            let token = token.expect("the spec carries htui's server");
            let mut client = self
                .host
                .client(&token)
                .expect("the session's token is live");
            client.initialize().await.expect("initialize is answered");
            let written = client
                .call("document_write", json!({ "body": self.body }))
                .await
                .expect("the call is answered");
            assert!(!written.is_error, "{}", written.text);
            Ok(session)
        })
    }
}

/// MOD-42 T6: the first session plays a gated `execute` call and parks on its permission request
/// (one allow and one reject option), then ends its turn once answered; every later session plays
/// [`Walks`].
///
/// MOD-70 T4: [`ParksOnce::then`] gives that first session `follow_ups` more turns, each one
/// [`chat_turn`], which only a follow-up starts (B-9: the park is the rendezvous).
#[derive(Debug, Default)]
struct ParksOnce {
    built: AtomicBool,
    follow_ups: usize,
}

impl ParksOnce {
    /// The parking session, with `follow_ups` turns after the parked one.
    fn then(follow_ups: usize) -> Self {
        Self {
            built: AtomicBool::new(false),
            follow_ups,
        }
    }
}

impl TransportBuilder for ParksOnce {
    fn build(
        &self,
        agent: &Agent,
        on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        if self.built.swap(true, Ordering::SeqCst) {
            return Walks.build(agent, on_box, caps);
        }
        let mut turns = vec![parked_turn()];
        turns.extend((0..self.follow_ups).map(|_| chat_turn("the edge cases are covered")));
        Ok(Box::new(FakeDriver::new(
            agent.name.clone(),
            caps,
            Script::turns(turns),
        )))
    }
}

/// [`ParksOnce`]'s first turn: a gated `execute` call, its parked request, the end of the turn.
fn parked_turn() -> Vec<ScriptEvent> {
    vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "run the suite".to_owned(),
            tool_kind: ToolKind::Execute,
            input: json!({ "command": "cargo test" }),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(PermissionRequestEvent {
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
        }),
        done(),
    ]
}

/// Lets the chat runtime reach the adapter a case loaded its script into.
#[derive(Debug)]
struct SharedAdapter(Arc<FakeAdapter>);

impl TransportBuilder for SharedAdapter {
    fn build(
        &self,
        agent: &Agent,
        on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        self.0.build(agent, on_box, caps)
    }
}

fn done() -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

fn chunk(text: &str) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some("m1".to_owned()),
    }))
}

/// One chat turn: some text, a usage report, the end of the turn.
fn chat_turn(text: &str) -> Vec<ScriptEvent> {
    vec![
        chunk(text),
        ScriptEvent::Emit(DriverEvent::Usage(chat_usage())),
        done(),
    ]
}

/// Blueprint F-O on the server: the demo's agents disabled, one scripted `acp` row probed ready on
/// this box (the candidate chain's rung 3), and a primary repo for the demo project, which is the
/// scope a default `StartRun` resolves to and the tree a promoted step chats in.
async fn seed(store: &PgStore) {
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(store, &row).await.expect("the row is disabled");
    }
    let agent_id = AgentId::new();
    let at = Utc::now();
    store
        .upsert_agent(
            &Agent {
                id: agent_id,
                name: "scripted".to_owned(),
                transport: Transport::Acp,
                billing: Billing::Subscription,
                models: Vec::new(),
                default_model: Some("sonnet".to_owned()),
                launch: json!({ "command": "unused", "args": [] }),
                // MOD-37 M5 (H-1, H-11): both restore routes off, so the promotion case keeps the
                // handoff opening it names.
                settings: json!({ "acp": { "session": { "load": false, "resume": false } } }),
                enabled: true,
                created_at: at,
                updated_at: at,
            },
            None,
        )
        .await
        .expect("the scripted row lands");
    store
        .upsert_agent_box(&AgentBox {
            agent_id,
            box_id: store.this_box(),
            enabled: true,
            version: Some("0.0.0-fake".to_owned()),
            path: None,
            probed_at: Some(at),
            quota: None,
            quota_at: None,
            updated_at: at,
            probe: Some(json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("the agent_box row lands");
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
}

/// The run runtime over the fakes, whose `acp` sessions `transport` builds.
fn run_runtime(transport: Box<dyn TransportBuilder>) -> RunRuntime {
    let mut factory = DriverFactory::new();
    factory.register("acp", transport);
    RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_author(Arc::new(OutputAuthor))
}

/// Everything one case holds: the database, the mirror (and the directory it lives in), the
/// keyring guard and the shell.
struct Stack {
    db: testkit::TestDb,
    _root: tempfile::TempDir,
    cache: CacheStore,
    _keyring: testkit::KeyringGuard,
    harness: Harness,
}

impl Stack {
    /// The stack over a seeded demo database, or `None` (after `testkit::SKIP`) without a server.
    ///
    /// `chat` is the promoted chat's script; `None` builds a shell with no chat runtime and no
    /// Chat tab, which the close-out and unblock cases need no more of. The walk's sessions play
    /// [`Walks`].
    async fn new(chat: Option<Script>) -> Option<Self> {
        Self::over(chat, Box::new(Walks)).await
    }

    /// [`Stack::new`], whose walk sessions `transport` builds (MOD-42 T6).
    async fn over(chat: Option<Script>, transport: Box<dyn TransportBuilder>) -> Option<Self> {
        let db = testkit::demo_db().await?;
        seed(&db.store).await;
        let root = tempfile::tempdir().expect("a throwaway config root");
        let cache = CacheStore::open(root.path(), "runs-pg", PgStore::schema_version())
            .await
            .expect("a fresh mirror");
        let keyring = testkit::mock_keyring().await;
        let backend = Backend::Online {
            pg: db.store.clone(),
            cache: cache.clone(),
        };
        let mut harness = Harness::over_backend(backend).with_run_runtime(run_runtime(transport));
        if let Some(chat) = chat {
            let adapter = Arc::new(FakeAdapter::new());
            adapter.load(chat);
            let mut factory = DriverFactory::new();
            factory.register("acp", Box::new(SharedAdapter(adapter)));
            harness = harness
                .with_tab(Box::new(ChatTab::new()))
                .with_replay_tab(ChatTab::ID)
                .with_agent_runtime(AgentRuntime::new(factory).with_grace(Duration::ZERO));
        }
        harness.drive().await;
        assert_eq!(
            harness.app().top_bar.store,
            "online",
            "the shell runs over the Postgres backend, not a memory one"
        );
        Some(Self {
            db,
            _root: root,
            cache,
            _keyring: keyring,
            harness,
        })
    }

    /// MOD-11 T6 (B-9): the production path over Postgres. `ANA-2`'s graph fans `research` out
    /// two ways with every phase ungated and the scripted agent judging; the run runtime hosts a
    /// real `McpHost` over the online backend and has **no author**, and every session plays
    /// [`ToolWriter`], which writes its document through `document_write`.
    async fn judged(writer: ToolWriter) -> Option<Self> {
        let db = testkit::demo_db().await?;
        seed(&db.store).await;
        sqlx::query("UPDATE step_graph_phase SET gate = 'never' WHERE graph_id = $1")
            .bind(ids::GRAPH_HTUI_ANA.as_uuid())
            .execute(&db.pool)
            .await
            .expect("the ANA graph is ungated");
        // `split` follows `fan_out` (`ck_phase_split_fan_out`, MOD-137 D7).
        sqlx::query(
            "UPDATE step_graph_phase SET fan_out = 2, split = 'compete' \
              WHERE graph_id = $1 AND name = 'research'",
        )
        .bind(ids::GRAPH_HTUI_ANA.as_uuid())
        .execute(&db.pool)
        .await
        .expect("research fans out");
        let judge = db
            .store
            .agents()
            .await
            .expect("the agents read")
            .into_iter()
            .find(|summary| summary.agent.enabled)
            .expect("the scripted row")
            .agent
            .id;
        sqlx::query(
            "UPDATE project SET settings = COALESCE(settings, '{}'::jsonb) \
             || jsonb_build_object('judge_agent_id', $1::text) \
             WHERE id = $2",
        )
        .bind(judge.to_string())
        .bind(ids::PROJECT_HTUI.as_uuid())
        .execute(&db.pool)
        .await
        .expect("the scripted agent judges");
        let root = tempfile::tempdir().expect("a throwaway config root");
        let cache = CacheStore::open(root.path(), "runs-pg", PgStore::schema_version())
            .await
            .expect("a fresh mirror");
        let keyring = testkit::mock_keyring().await;
        let backend = Backend::Online {
            pg: db.store.clone(),
            cache: cache.clone(),
        };
        let host = htui_mcp::McpHost::new(backend.clone()).expect("an absolute binary path");
        *writer.0.lock().expect("the host cell") = Some(host.clone());
        let mut factory = DriverFactory::new();
        factory.register("acp", Box::new(writer));
        let runtime = RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()),
            Arc::new(FakeVerifier::new()),
            factory,
        )
        .with_tool_host(Arc::new(host));
        let mut harness = Harness::over_backend(backend).with_run_runtime(runtime);
        harness.drive().await;
        Some(Self {
            db,
            _root: root,
            cache,
            _keyring: keyring,
            harness,
        })
    }

    /// Sends one orchestrator command from the shell and drives until its walk has rested.
    async fn command(&mut self, command: Command) {
        self.harness
            .app()
            .update(Action::Store(StoreRequest::Orch(OrchRequest::Command(
                command,
            ))));
        self.harness.drive().await;
    }

    /// The status line, taken: what the last refusal said, and `None` again afterwards.
    fn take_status(&mut self) -> Option<String> {
        self.harness.app().status.take()
    }

    async fn item(&self, id: ItemId) -> Item {
        self.db
            .store
            .item(id)
            .await
            .expect("the read answers")
            .expect("the item exists")
    }

    async fn run(&self, id: RunId) -> Run {
        self.db
            .store
            .run(id)
            .await
            .expect("the read answers")
            .expect("the run exists")
    }

    async fn steps(&self, run: RunId) -> Vec<RunStep> {
        self.db
            .store
            .run_steps(run)
            .await
            .expect("the read answers")
    }

    /// The latest step at `position` of `run`.
    async fn step_at(&self, run: RunId, position: i32) -> RunStep {
        self.steps(run)
            .await
            .into_iter()
            .filter(|step| step.position == position)
            .max_by_key(|step| step.attempt)
            .expect("a step at the position")
    }

    /// The one step of `run` a gate is waiting on.
    async fn parked_step(&self, run: RunId) -> RunStep {
        let parked: Vec<RunStep> = self
            .steps(run)
            .await
            .into_iter()
            .filter(|step| step.status == StepStatus::AwaitingApproval)
            .collect();
        assert_eq!(parked.len(), 1, "one parked step: {parked:?}");
        parked.into_iter().next().expect("checked above")
    }

    /// The step's persisted log, in `seq` order.
    async fn log(&self, step: StepId) -> Vec<SessionEvent> {
        self.db
            .store
            .step_events(step)
            .await
            .expect("the log reads")
            .expect("the step has a log")
    }

    /// The item's document heads of kind `summary`.
    async fn summaries(&self, item: ItemId) -> Vec<DocumentHead> {
        self.documents(item)
            .await
            .into_iter()
            .filter(|head| head.kind == "summary")
            .collect()
    }

    async fn documents(&self, item: ItemId) -> Vec<DocumentHead> {
        self.db
            .store
            .documents(item)
            .await
            .expect("the read answers")
    }

    async fn notes(&self, item: ItemId) -> Vec<String> {
        self.db
            .store
            .notes(item)
            .await
            .expect("the read answers")
            .into_iter()
            .map(|note| note.body)
            .collect()
    }

    /// `StartRun` on `item` from the shell; the run it created, which the walk parked.
    async fn start(&mut self, item: ItemId) -> RunId {
        let before: Vec<RunId> = self.run_ids(item).await;
        self.command(Command::StartRun {
            item,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await;
        assert_eq!(self.take_status(), None, "the start was not refused");
        let created: Vec<RunId> = self
            .run_ids(item)
            .await
            .into_iter()
            .filter(|run| !before.contains(run))
            .collect();
        assert_eq!(created.len(), 1, "one run created: {created:?}");
        created[0]
    }

    async fn run_ids(&self, item: ItemId) -> Vec<RunId> {
        self.db
            .store
            .runs(item)
            .await
            .expect("the read answers")
            .into_iter()
            .map(|summary| summary.id)
            .collect()
    }

    /// Answers the parked gate of `run`, and asserts nothing was refused.
    async fn answer(&mut self, run: RunId, answer: GateAnswer) -> RunStep {
        let step = self.parked_step(run).await;
        self.command(Command::AnswerGate {
            run,
            step: step.id,
            answer,
        })
        .await;
        assert_eq!(
            self.take_status(),
            None,
            "the answer on `{}` was not refused",
            step.phase_name
        );
        step
    }

    /// Drives the shell, with a short sleep between drives, until `done` holds.
    ///
    /// The Harness polls a chat future once per round and a round ends when nothing progressed. A
    /// chat recording into Postgres is `Pending` on the server between polls, which a single
    /// `drive` cannot tell from a chat waiting on the user, so this waits on the rows instead.
    async fn drive_until<F, Fut>(&mut self, what: &str, mut done: F)
    where
        F: FnMut(PgStore) -> Fut,
        Fut: Future<Output = bool>,
    {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.harness.drive().await;
            if done(self.db.store.clone()).await {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{what} did not happen within {PATIENCE:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Closes the mirror and drops the database. Every case calls this on its last line.
    async fn finish(self) {
        let Self { db, cache, .. } = self;
        cache.close().await;
        db.drop_db().await;
    }
}

/// `run_step.usage`, which no `ReadStore` method returns (`chat_usage_pg.rs`'s runtime-checked
/// form: a `query!` here would need a `cargo sqlx prepare` pass `.sqlx/` does not own).
async fn step_usage(pool: &PgPool, step: StepId) -> Option<Value> {
    sqlx::query("SELECT usage FROM run_step WHERE id = $1")
        .bind(step.as_uuid())
        .fetch_one(pool)
        .await
        .expect("read run_step")
        .get::<Option<Value>, _>("usage")
}

/// `COUNT(*)` of `run` rows with `kind = 'chat'`.
async fn chat_runs(pool: &PgPool) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM run WHERE kind = 'chat'")
        .fetch_one(pool)
        .await
        .expect("count chat runs")
}

/// Types `text` into the composer and submits it, as `tests/chat.rs` does.
fn compose(harness: &mut Harness, text: &str) {
    harness.key("i");
    for ch in text.chars() {
        if ch == ' ' {
            harness.key("space");
        } else {
            harness.key(&ch.to_string());
        }
    }
    harness.key("enter");
}

/// `ids::HTUI_FEAT_3` is seeded `open` under a live `RUN_2` (state `queued`), and `create_run`
/// refuses an item with a live graph run (MOD-144); cancelling `RUN_2` leaves it `open` with no
/// live run (the conformance suite's `free_feat_3`).
async fn free_feat_3(store: &PgStore) {
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");
}

/// Replaces `item.required_tags` through `update_item` at the row's current version (MOD-7
/// milestone 3): the cases patch tags at run time, so no fixture moves.
async fn require_tags(store: &PgStore, item: ItemId, tags: &[&str]) {
    let row = store
        .item(item)
        .await
        .expect("the read answers")
        .expect("the item exists");
    store
        .update_item(
            item,
            row.version,
            ItemPatch {
                required_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                author_id: row.created_by,
                reason: "a Postgres case's required tags".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

/// Replaces the demo box's `declared_tags` through `edit_box` at token `expected` (MOD-7
/// milestone 3). The demo box starts at `edit_version` 0 on Postgres, and each applied edit bumps
/// it by one.
async fn declare_tags(store: &PgStore, expected: i32, tags: &[&str]) {
    let outcome = store
        .edit_box(
            ids::BOX,
            expected,
            BoxEdit {
                declared_tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the demo box accepts the tags");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the token {expected} is current: {outcome:?}"
    );
}

/// The `item_note.box_id` of every note on `item` whose body is exactly `body`, oldest first:
/// which box wrote the refusal, a column `Stack::notes` does not show.
async fn note_box(pool: &PgPool, item: ItemId, body: &str) -> Vec<Option<uuid::Uuid>> {
    sqlx::query_scalar::<_, Option<uuid::Uuid>>(
        "SELECT box_id FROM item_note WHERE item_id = $1 AND body = $2 ORDER BY created_at",
    )
    .bind(item.as_uuid())
    .bind(body)
    .fetch_all(pool)
    .await
    .expect("read item_note")
}

// ---------------------------------------------------------------------------------------------
// Criterion 17 and ANA-5 criterion 18
// ---------------------------------------------------------------------------------------------

/// ANA-2 §12 criterion 17 and ANA-5 criterion 18 on Postgres: a parked graph step promoted to a
/// chat keeps its id, the chat's messages land as `follow_up` rows at the step's next turns on
/// the **same** log, `promoted_at` is set, no `run(kind = 'chat')` row is minted, the step's
/// `prompt_digest` is the walk's prompt's, and `run_step.usage` is the pre-promotion sum plus the
/// chat's (the continuing recorder is seeded from the tail it read through the writer, H-9).
#[tokio::test(flavor = "multi_thread")]
async fn a_promoted_step_continues_its_own_log_on_postgres() {
    let Some(mut stack) = Stack::new(Some(Script::turns(vec![
        chat_turn("Picking the step back up."),
        chat_turn("Done as asked."),
    ])))
    .await
    else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let run = stack.start(item).await;
    assert_eq!(stack.run(run).await.status, RunStatus::AwaitingApproval);
    let step = stack.step_at(run, 0).await;
    assert_eq!(
        step.status,
        StepStatus::AwaitingApproval,
        "the first phase gates"
    );
    assert!(step.promoted_at.is_none());
    assert!(
        step.prompt_digest.is_some(),
        "the walk's prompt wrote the digest"
    );

    let walked = stack.log(step.id).await;
    let walked_usage = step_usage(&stack.db.pool, step.id).await;
    assert_eq!(
        walked_usage,
        Some(UsageTotals::from_rows(&walked).to_value()),
        "before the promotion `run_step.usage` is the walk's own sum"
    );
    // A walk session sends one prompt, so its log ends at turn 0, where a recorder that ignored
    // the tail's turn would also start. A second turn written straight to the server (a
    // follow-up and its `done`, no spend) puts the tail at turn 1, so only a recorder seeded
    // from the server's tail opens the chat at turn 2.
    let tail = walked.last().expect("walk rows").clone();
    let walk_done = walked
        .iter()
        .find(|row| row.kind == EventKind::Done)
        .expect("the walk's turn ended")
        .clone();
    let second_turn = [
        SessionEvent {
            run_step_id: step.id,
            seq: tail.seq + 1,
            turn: tail.turn + 1,
            kind: EventKind::FollowUp,
            role: EventRole::User,
            tool_call_id: None,
            payload: json!({ "text": "and the edge cases" }),
            raw: None,
            at: Utc::now(),
        },
        SessionEvent {
            seq: tail.seq + 2,
            turn: tail.turn + 1,
            at: Utc::now(),
            ..walk_done
        },
    ];
    assert_eq!(
        stack
            .db
            .store
            .append_events(StepFence::Unleased, &second_turn)
            .await
            .expect("the second turn lands"),
        2
    );
    let walked = stack.log(step.id).await;
    let last_seq = walked.iter().map(|row| row.seq).max().expect("walk rows");
    let last_turn = walked.iter().map(|row| row.turn).max().expect("walk rows");
    assert_eq!(last_turn, 1, "the step's log ends past its first turn");
    let chat_runs_before = chat_runs(&stack.db.pool).await;

    // The Runs pane's `p`, as the shell receives it (D165).
    stack
        .harness
        .app()
        .update(Action::Promote { run, step: step.id });
    stack
        .drive_until("the handoff opening's answer", |store| async move {
            store
                .step_events(step.id)
                .await
                .ok()
                .flatten()
                .is_some_and(|log| {
                    log.iter().any(|row| {
                        row.kind == EventKind::AssistantText && row.turn == last_turn + 1
                    })
                })
        })
        .await;
    assert_eq!(stack.take_status(), None, "nothing was refused");
    assert_eq!(
        stack.harness.chat_steps(),
        vec![step.id],
        "the chat's session is the promoted step's"
    );
    assert_eq!(
        chat_runs(&stack.db.pool).await,
        chat_runs_before,
        "a promotion mints no `run(kind = 'chat')` (blueprint D205)"
    );

    compose(&mut stack.harness, "tighten the summary");
    stack
        .drive_until("the composed message's answer", |store| async move {
            store
                .step_events(step.id)
                .await
                .ok()
                .flatten()
                .is_some_and(|log| {
                    log.iter().any(|row| {
                        row.kind == EventKind::AssistantText && row.turn == last_turn + 2
                    })
                })
        })
        .await;
    // `Esc Esc` ends the session only (plan D165); `drive_to_end` then awaits its last writes.
    stack.harness.key("esc");
    stack.harness.key("esc");
    stack.harness.drive_to_end().await;

    let log = stack.log(step.id).await;
    assert!(
        log.iter().all(|row| row.run_step_id == step.id),
        "one log, one step"
    );
    let seqs: Vec<i32> = log.iter().map(|row| row.seq).collect();
    assert_eq!(
        seqs,
        (0..i32::try_from(log.len()).expect("a short log")).collect::<Vec<_>>(),
        "the log stays gapless across the promotion"
    );
    let prompts: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Prompt)
        .collect();
    assert_eq!(prompts.len(), 1, "one prompt row: the walk's");
    let follow_ups: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .collect();
    assert_eq!(
        follow_ups.iter().map(|row| row.turn).collect::<Vec<_>>(),
        vec![last_turn, last_turn + 1, last_turn + 2],
        "the step's own second turn, then the handoff opening, then the composed message, each \
         opening the step's next turn"
    );
    assert_eq!(
        follow_ups[1].seq,
        last_seq + 1,
        "the opening is the row right after the step's last (ANA-5 criterion 18)"
    );

    let after = stack.step_at(run, 0).await;
    assert_eq!(after.id, step.id, "the step keeps its id");
    assert!(after.promoted_at.is_some(), "`promoted_at` is set");
    assert_eq!(
        after.prompt_digest, step.prompt_digest,
        "the step's digest is the walk's prompt's"
    );
    assert_eq!(after.status, StepStatus::AwaitingApproval);
    assert_eq!(stack.run(run).await.status, RunStatus::AwaitingApproval);
    assert_eq!(
        chat_runs(&stack.db.pool).await,
        chat_runs_before,
        "and none was minted by the time the chat ended"
    );
    assert_eq!(
        stack.run_ids(item).await.len(),
        1,
        "the item still has its one graph run"
    );

    let expected = UsageTotals {
        input_tokens: Some(100 + 7 + 7),
        output_tokens: Some(10 + 3 + 3),
        cost_micros: Some(1_000 + 50 + 50),
        ..UsageTotals::default()
    };
    let persisted = step_usage(&stack.db.pool, step.id).await;
    assert_eq!(
        persisted,
        Some(expected.to_value()),
        "`run_step.usage` is the pre-promotion sum plus the chat's two turns"
    );
    assert_eq!(
        persisted,
        Some(UsageTotals::from_rows(&log).to_value()),
        "which is the sum of every `usage` row on the step's one log"
    );

    stack.finish().await;
}

// ---------------------------------------------------------------------------------------------
// Criterion 20
// ---------------------------------------------------------------------------------------------

/// A `summary` for `item` that `PgStore::close_out` is handed directly, past the engine's guard.
fn direct_summary(item: ItemId) -> NewDocument {
    NewDocument {
        id: DocumentId::new(),
        item_id: item,
        kind: "summary".to_owned(),
        title: "direct".to_owned(),
        body: "direct".to_owned(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    }
}

/// ANA-2 §12 criterion 20 on Postgres (plan D167): while a run of the item is live the close-out
/// is refused and writes nothing, both by the engine's guard and by `PgStore::close_out`'s own
/// check inside its transaction; a close-out whose commit insert fails after its document's is
/// rolled back whole; once the run is done the engine's close-out writes exactly one `summary`
/// document, with one row per `(repo, step)` carrying the server's `before..after`, and closes the
/// item with `closed_at` set, together.
#[tokio::test(flavor = "multi_thread")]
async fn close_out_is_one_transaction_on_postgres() {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let item = ids::HTUI_FEAT_3;
    free_feat_3(&stack.db.store).await;
    assert!(
        stack.summaries(item).await.is_empty(),
        "the fixture holds no summary"
    );
    let run = stack.start(item).await;
    assert_eq!(stack.run(run).await.status, RunStatus::AwaitingApproval);

    let documents_before = stack.documents(item).await;
    stack
        .command(Command::CloseOut {
            item,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await;
    let refused = stack.take_status().expect("the close-out was refused");
    assert!(
        refused.starts_with("close_out: ") && refused.contains(&run.to_string()),
        "the refusal names the live run: {refused}"
    );
    assert_eq!(
        stack.documents(item).await,
        documents_before,
        "a refused close-out writes no document"
    );
    let held = stack.item(item).await;
    assert_eq!(held.status, Status::Open, "and moves nothing");
    assert_eq!(stack.run(run).await.status, RunStatus::AwaitingApproval);
    assert!(held.closed_at.is_none());

    // The server's own check, past the engine's guard: the live run is refused inside the
    // transaction.
    let direct = stack
        .db
        .store
        .close_out(item, Resolution::Done, None, direct_summary(item), &[])
        .await;
    assert!(
        matches!(&direct, Err(StoreError::Constraint(text)) if text.contains(&run.to_string())),
        "`PgStore::close_out` refuses the live run itself: {direct:?}"
    );
    assert_eq!(
        stack.documents(item).await,
        documents_before,
        "the server's refusal writes no document"
    );
    let held = stack.item(item).await;
    assert_eq!(held.status, Status::Open, "and moves nothing");
    assert_eq!(stack.run(run).await.status, RunStatus::AwaitingApproval);
    assert!(held.closed_at.is_none());

    for _ in 0..4 {
        stack.answer(run, GateAnswer::Approved).await;
    }
    assert_eq!(
        stack.run(run).await.status,
        RunStatus::Done,
        "four gates approved"
    );
    assert_eq!(
        stack.item(item).await.status,
        Status::Open,
        "MOD-144: the item stays open; its finished run makes it `done`"
    );

    // One write or none: a commit row naming no repo fails its insert after the summary's
    // `document` insert has run, and the transaction takes the document back with it.
    let documents_before = stack.documents(item).await;
    let done = stack.item(item).await;
    let first = stack.step_at(run, 0).await;
    let partway = stack
        .db
        .store
        .close_out(
            item,
            Resolution::Done,
            None,
            direct_summary(item),
            &[RunStepCommit {
                run_step_id: first.id,
                repo_id: RepoId::new(),
                before_hash: "before".to_owned(),
                after_hash: Some("after".to_owned()),
            }],
        )
        .await;
    assert!(
        matches!(partway, Err(StoreError::Constraint(_))),
        "the unknown repo is refused: {partway:?}"
    );
    assert_eq!(
        stack.documents(item).await,
        documents_before,
        "the refused close-out left no summary behind"
    );
    let held = stack.item(item).await;
    assert_eq!(
        (held.status, held.closed_at),
        (Status::Open, None),
        "and did not close the item"
    );
    assert_eq!(
        done.closed_at, None,
        "MOD-144: only the close-out stamps `closed_at`"
    );

    let documents_before = documents_before.len();
    stack
        .command(Command::CloseOut {
            item,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await;
    assert_eq!(stack.take_status(), None, "the close-out was accepted");
    let summaries = stack.summaries(item).await;
    assert_eq!(summaries.len(), 1, "exactly one summary: {summaries:?}");
    assert_eq!(
        stack.documents(item).await.len(),
        documents_before + 1,
        "and no other document"
    );
    let summary = stack
        .db
        .store
        .document(summaries[0].id)
        .await
        .expect("the read answers")
        .expect("the summary was written");
    assert_eq!(
        (
            summary.kind.as_str(),
            summary.version,
            summary.produced_by_step_id
        ),
        ("summary", 1, None)
    );
    // Criterion 20's table: one row per `(repo, step)` with the `before..after` the server's
    // `run_step_commit` holds for that step.
    let mut expected = Vec::new();
    for step in stack.steps(run).await {
        let commits = stack
            .db
            .store
            .step_commits(step.id)
            .await
            .expect("the read answers");
        for commit in commits {
            let after = commit.after_hash.expect("every walked step committed");
            expected.push(format!(
                "| htui | {} | {} | {} | {}..{after} |",
                step.position, step.phase_name, step.attempt, commit.before_hash
            ));
        }
    }
    assert_eq!(
        expected.len(),
        4,
        "four steps, each committed to the primary"
    );
    let rows: Vec<&str> = summary
        .body
        .lines()
        .filter(|line| line.starts_with("| htui | "))
        .collect();
    assert_eq!(
        rows.len(),
        expected.len(),
        "one row per `(repo, step)`:\n{}",
        summary.body
    );
    for row in &expected {
        assert!(
            rows.contains(&row.as_str()),
            "the summary carries `{row}`:\n{}",
            summary.body
        );
    }
    let closed = stack.item(item).await;
    assert_eq!(closed.status, Status::Closed);
    assert_eq!(
        closed.resolution,
        Some(Resolution::Done),
        "a finished item closes as done (MOD-38 PRD D2, MOD-144)"
    );
    assert!(closed.closed_at.is_some(), "`closed_at` is set");
    assert_ne!(
        closed.closed_at, done.closed_at,
        "set by the close-out, never before"
    );

    stack.finish().await;
}

/// MOD-39 plan P13 on Postgres: an `open` item with no run is closable now, and the engine's
/// close-out lands the picker's starting resolution: `ANA-2` closes as `withdrawn` with one
/// `summary` document, which `PgStore::close_out`'s own `closes_from` check accepts.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_item_closes_as_withdrawn_on_postgres() {
    closes_open_ana_2_as(Resolution::Withdrawn).await;
}

/// MOD-39 plan P13 on Postgres: a resolution picked away from the default is the one that lands.
/// `rejected` is not what `close_out_enabled` answers for an `open` item, so an engine that
/// closed with its own default instead of the command's resolution fails here.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_item_closes_as_the_picked_resolution_on_postgres() {
    closes_open_ana_2_as(Resolution::Rejected).await;
}

/// Closes `ANA-2`, `open` with no run, as `resolution` through the shell, and checks the row and
/// the one summary document Postgres holds afterwards.
async fn closes_open_ana_2_as(resolution: Resolution) {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    assert_eq!(stack.item(item).await.status, Status::Open);
    assert!(
        stack.run_ids(item).await.is_empty(),
        "the fixture runs nothing on ANA-2"
    );
    assert!(
        stack.summaries(item).await.is_empty(),
        "the fixture holds no summary"
    );

    stack
        .command(Command::CloseOut {
            item,
            resolution,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await;
    assert_eq!(stack.take_status(), None, "the close-out was accepted");
    assert_eq!(
        stack.summaries(item).await.len(),
        1,
        "exactly one summary document"
    );
    let closed = stack.item(item).await;
    assert_eq!(closed.status, Status::Closed);
    assert_eq!(closed.resolution, Some(resolution));
    assert!(closed.closed_at.is_some(), "`closed_at` is set");

    stack.finish().await;
}

/// `item`'s live citation of `requirement` on Postgres: whether it is suspect, and its stamp.
async fn citation_of(stack: &Stack, item: ItemId, requirement: RequirementId) -> (bool, i32) {
    let citations = stack
        .db
        .store
        .item_requirements(item)
        .await
        .expect("the citations read");
    let citation = citations
        .iter()
        .find(|citation| citation.requirement.id == requirement)
        .unwrap_or_else(|| panic!("{item} cites {requirement}: {citations:?}"));
    (citation.suspect, citation.requirement_version)
}

/// MOD-135 M2 D2, D5 on Postgres: `ANA-2` cites `R-STO-1`, which is then amended, so the citation
/// is suspect; the close-out that re-confirms it at the version shown closes the item and
/// re-stamps the citation in one write. `ANA-1`'s demo citation of `R-ENT-1` (stamped v1, now v2)
/// re-confirmed at the stale v1 refuses the whole close-out: the item stays open, no summary is
/// written and the citation stays suspect.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_out_reconfirms_on_postgres() {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let store = stack.db.store.clone();
    let item = ids::HTUI_ANA_2;
    store
        .cite(item, ids::REQ_STO_1, CitationKind::Addresses, None)
        .await
        .expect("the cite lands");
    let version = store
        .requirement(ids::REQ_STO_1)
        .await
        .expect("the requirement reads")
        .expect("the fixture holds R-STO-1")
        .version;
    store
        .amend_requirement(
            ids::REQ_STO_1,
            version,
            RequirementPatch {
                body: Some("amended for the close-out".to_owned()),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".to_owned(),
            },
            ids::HTUI_FEAT_3,
        )
        .await
        .expect("the amend lands");
    assert_eq!(
        citation_of(&stack, item, ids::REQ_STO_1).await,
        (true, version),
        "the amend made the citation suspect"
    );

    stack
        .command(Command::CloseOut {
            item,
            resolution: Resolution::Withdrawn,
            names: None,
            reconfirm: vec![AcceptedReconfirm {
                requirement: ids::REQ_STO_1,
                kind: CitationKind::Addresses,
                version: version + 1,
            }],
            follow_ups: Vec::new(),
        })
        .await;
    assert_eq!(stack.take_status(), None, "the close-out was accepted");
    assert_eq!(stack.item(item).await.status, Status::Closed);
    assert_eq!(
        citation_of(&stack, item, ids::REQ_STO_1).await,
        (false, version + 1),
        "re-stamped at the version shown"
    );

    let stale = ids::HTUI_ANA_1;
    assert_eq!(
        citation_of(&stack, stale, ids::REQ_ENT_1).await,
        (true, 1),
        "the demo's suspect citation"
    );
    let summaries = stack.summaries(stale).await.len();
    stack
        .command(Command::CloseOut {
            item: stale,
            resolution: Resolution::Done,
            names: None,
            reconfirm: vec![AcceptedReconfirm {
                requirement: ids::REQ_ENT_1,
                kind: CitationKind::Addresses,
                version: 1,
            }],
            follow_ups: Vec::new(),
        })
        .await;
    let refused = stack.take_status().expect("the close-out was refused");
    assert!(
        refused.starts_with("close_out: constraint violated: requirement R-ENT-1 is at version"),
        "{refused}"
    );
    assert_eq!(stack.item(stale).await.status, Status::Open, "still open");
    assert_eq!(
        stack.summaries(stale).await.len(),
        summaries,
        "no summary was written"
    );
    assert_eq!(
        citation_of(&stack, stale, ids::REQ_ENT_1).await,
        (true, 1),
        "nothing re-stamped"
    );

    stack.finish().await;
}

/// A pending htui `FEAT` draft titled `title`, proposed by `ANA-1`'s research step.
async fn propose_on_ana_1(store: &PgStore, title: &str) -> Draft {
    DraftStore::propose_draft(
        store,
        StepFence::Unleased,
        NewDraft {
            id: DraftId::new(),
            step: ids::STEP_R3_RESEARCH_A,
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: title.to_owned(),
            body: String::new(),
        },
    )
    .await
    .expect("the draft is proposed")
}

/// `draft` as the store holds it now.
async fn draft_now(store: &PgStore, draft: &Draft) -> Draft {
    DraftStore::draft(store, draft.id)
        .await
        .expect("the draft reads")
        .expect("the draft is never deleted")
}

/// MOD-135 M3 D3, D4, D6 on Postgres: `ANA-1`'s run proposed `ok` and `bad`, and `bad` was
/// rejected. A close-out that accepts both is refused with the store's sentence and writes
/// nothing: `ANA-1` stays open, no summary is written and `ok` stays pending. Accepting `ok` alone
/// closes `ANA-1` and mints `ok` with its `origin` link to `ANA-1` in the same write.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_out_creates_follow_ups_on_postgres() {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let store = stack.db.store.clone();
    let item = ids::HTUI_ANA_1;
    let ok = propose_on_ana_1(&store, "Retry the landing").await;
    let bad = propose_on_ana_1(&store, "Not this one").await;
    DraftStore::reject_draft(&store, bad.id, ids::USER, None)
        .await
        .expect("the reject lands");
    let summaries = stack.summaries(item).await.len();

    stack
        .command(Command::CloseOut {
            item,
            resolution: Resolution::Done,
            names: None,
            reconfirm: vec![],
            follow_ups: vec![ok.id, bad.id],
        })
        .await;
    let refused = stack.take_status().expect("the close-out was refused");
    assert_eq!(
        refused,
        format!(
            "close_out: constraint violated: {} is already rejected",
            bad.reference()
        )
    );
    assert_eq!(stack.item(item).await.status, Status::Open, "still open");
    assert_eq!(
        stack.summaries(item).await.len(),
        summaries,
        "no summary was written"
    );
    assert_eq!(draft_now(&store, &ok).await.status, DraftStatus::Pending);

    stack
        .command(Command::CloseOut {
            item,
            resolution: Resolution::Done,
            names: None,
            reconfirm: vec![],
            follow_ups: vec![ok.id],
        })
        .await;
    assert_eq!(stack.take_status(), None, "the close-out was accepted");
    assert_eq!(stack.item(item).await.status, Status::Closed);
    assert_eq!(stack.summaries(item).await.len(), summaries + 1);
    let accepted = draft_now(&store, &ok).await;
    assert_eq!(accepted.status, DraftStatus::Accepted);
    let minted = accepted.item_id.expect("the acceptance names its item");
    let follow_up = stack.item(minted).await;
    assert_eq!(follow_up.title, "Retry the landing");
    assert_eq!(follow_up.project_id, ids::PROJECT_HTUI);
    assert_eq!(follow_up.kind_id, ids::KIND_HTUI_FEAT);
    let links = store.links(minted, 1).await.expect("the links read");
    assert!(
        links.edges.iter().any(|edge| edge.from_item_id == minted
            && edge.to_item_id == item
            && edge.kind == LinkKind::Origin),
        "{links:?}"
    );
    assert_eq!(
        draft_now(&store, &bad).await.status,
        DraftStatus::Rejected,
        "the rejected draft is untouched"
    );

    stack.finish().await;
}

// ---------------------------------------------------------------------------------------------
// Plan D161's edge
// ---------------------------------------------------------------------------------------------

/// Plan D161 case 2 on Postgres: the review loop escalates — the item `blocked`, the run parked —
/// and `Unblock` lets the item follow its run: `blocked -> open` (MOD-144), so it reads `needs you`
/// over its parked run. The run's own verbs then reach it again: the review is promoted.
#[tokio::test(flavor = "multi_thread")]
async fn unblock_follows_an_escalated_run_on_postgres() {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let item = ids::HTUI_FEAT_3;
    free_feat_3(&stack.db.store).await;
    let run = stack.start(item).await;

    // `prd`, `plan`, `implement` approved; `review` rejected; the second `implement` approved;
    // the second `review` rejected, which the loop cannot make progress past: `OutputAuthor`
    // writes one body for every step, so the two reviews repeat each other (CLEAN-4).
    let mut answered = Vec::new();
    for _ in 0..8 {
        if stack.item(item).await.status == Status::Blocked {
            break;
        }
        let parked = stack.parked_step(run).await;
        let answer = if parked.phase_name == "review" {
            GateAnswer::Rejected {
                note: "no tests".to_owned(),
            }
        } else {
            GateAnswer::Approved
        };
        let step = stack.answer(run, answer).await;
        answered.push((step.phase_name, step.attempt));
    }
    assert_eq!(
        answered,
        [
            ("prd".to_owned(), 1),
            ("plan".to_owned(), 1),
            ("implement".to_owned(), 1),
            ("review".to_owned(), 1),
            ("implement".to_owned(), 2),
            ("review".to_owned(), 2),
        ],
        "the walk the escalation needs"
    );
    assert_eq!(
        stack.item(item).await.status,
        Status::Blocked,
        "the loop escalated"
    );
    assert_eq!(stack.run(run).await.status, RunStatus::AwaitingApproval);
    let review = stack.step_at(run, 3).await;
    assert_eq!((review.status, review.attempt), (StepStatus::Failed, 2));
    assert!(
        stack.notes(item).await.iter().any(|body| {
            body.contains("review loop exhausted after 2 attempts")
                && body.contains("stop reason `no_progress_review`")
        }),
        "the two reviews are the one authored body, so the review half stopped the loop"
    );

    stack.command(Command::Unblock { item }).await;
    assert_eq!(stack.take_status(), None, "the unblock was accepted");
    assert_eq!(
        stack.item(item).await.status,
        Status::Open,
        "MOD-144's `blocked -> open` edge, accepted by the server"
    );
    assert_eq!(
        stack.run(run).await.status,
        RunStatus::AwaitingApproval,
        "the run is where the escalation parked it"
    );
    assert!(
        stack.notes(item).await.contains(&format!(
            "unblocked: follows run {run}, parked at `awaiting_approval`"
        )),
        "a human reads what was done"
    );

    // R-4: the run's own verbs reach it now. With no chat runtime in this shell the promotion is
    // answered after the engine's writes.
    stack
        .command(Command::PromoteStep {
            run,
            step: review.id,
            chat_open: false,
        })
        .await;
    assert_eq!(
        stack.take_status().as_deref(),
        Some("promote_step: promotion needs the chat runtime")
    );
    let promoted = stack.step_at(run, 3).await;
    assert_eq!(promoted.id, review.id);
    assert!(
        promoted.promoted_at.is_some(),
        "the escalated review was promoted"
    );

    stack.finish().await;
}

// ---------------------------------------------------------------------------------------------
// Criterion 14 and ANA-2 §4.10 (MOD-7 milestone 3)
// ---------------------------------------------------------------------------------------------

/// ANA-2 §12 criterion 14 in full on Postgres (MOD-7 milestone 3, plan D89): an item requiring
/// tags the box has neither probed nor declared is refused at `StartRun` through the worker, read
/// through `htui_worker::HostGraphs`. No `run` row is written, the item is `blocked`, and one
/// note on this box carries exactly the missing tags; `Unblock` reopens the item, and once the box
/// declares the tags `StartRun` walks.
#[tokio::test(flavor = "multi_thread")]
async fn a_capability_refusal_blocks_and_unblock_reopens_on_postgres() {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let item = ids::HTUI_FEAT_3;
    free_feat_3(&stack.db.store).await;
    require_tags(&stack.db.store, item, &["rust", "vulkan", "docker"]).await;
    assert_eq!(
        stack.run_ids(item).await,
        vec![ids::RUN_2],
        "only the seeded run `free_feat_3` cancelled"
    );

    stack
        .command(Command::StartRun {
            item,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await;
    assert_eq!(
        stack.take_status(),
        Some(format!(
            "start_run: item {item}: missing tags: docker, vulkan"
        )),
        "the refusal names exactly the missing tags, in byte order"
    );
    assert_eq!(
        stack.run_ids(item).await,
        vec![ids::RUN_2],
        "a queue-time refusal writes no `run` row"
    );
    assert_eq!(stack.item(item).await.status, Status::Blocked);
    assert_eq!(
        note_box(&stack.db.pool, item, "missing tags: docker, vulkan").await,
        vec![Some(ids::BOX.as_uuid())],
        "one note, exactly the missing tags, written on this box"
    );

    stack.command(Command::Unblock { item }).await;
    assert_eq!(stack.take_status(), None, "the unblock was accepted");
    assert_eq!(stack.item(item).await.status, Status::Open);
    assert!(
        stack
            .notes(item)
            .await
            .contains(&"unblocked: back to `open`".to_owned()),
        "a human reads what was done"
    );

    declare_tags(&stack.db.store, 0, &["docker", "gpu", "vulkan"]).await;
    let run = stack.start(item).await;
    assert_eq!(
        stack.run(run).await.status,
        RunStatus::AwaitingApproval,
        "on a box with those tags the run walks to its first gate"
    );

    stack.finish().await;
}

/// ANA-2 §4.10's claim-time half through the worker on Postgres (MOD-7 milestone 3, plan D89,
/// blueprint D91, D99): a run refused for an overlap waits in the worker's queue while its tag is
/// still declared; the tag is withdrawn (the re-probe the PRD's risk names); when the holder's
/// task ends, the worker's claim retry meets `PgStore::claim_run`'s check, which fails the run by
/// name and blocks the item. The retry answers nobody, so the status line stays empty: the proof
/// that the engine answered `EngineError::MissingTags`, the variant neither of the worker's
/// re-queue arms matches, and not `ClaimRefused`, is the note only that answer writes.
#[tokio::test(flavor = "multi_thread")]
async fn a_claim_time_refusal_is_not_requeued_on_postgres() {
    let Some(mut stack) = Stack::new(None).await else {
        return;
    };
    let item = ids::HTUI_FEAT_3;
    free_feat_3(&stack.db.store).await;
    require_tags(&stack.db.store, item, &["rust", "gpu"]).await;

    // `seed`'s primary repo is the scope both undeclared items resolve to, so the parked holder
    // overlaps the second start.
    let holder = stack.start(ids::HTUI_ANA_2).await;
    assert_eq!(stack.run(holder).await.status, RunStatus::AwaitingApproval);

    let before = stack.run_ids(item).await;
    stack
        .command(Command::StartRun {
            item,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await;
    let refused_status = stack.take_status().expect("the claim was refused");
    assert!(
        refused_status.starts_with(&format!(
            "start_run: claim refused: overlaps run {holder} ("
        )),
        "the enqueue passed (`gpu` is declared) and the claim met the holder: {refused_status}"
    );
    let created: Vec<RunId> = stack
        .run_ids(item)
        .await
        .into_iter()
        .filter(|run| !before.contains(run))
        .collect();
    assert_eq!(created.len(), 1, "one run created: {created:?}");
    let refused = created[0];
    assert_eq!(stack.run(refused).await.status, RunStatus::Queued);
    assert_eq!(
        stack.item(item).await.status,
        Status::Open,
        "MOD-144: the item row stays open; its queued run makes it `queued`"
    );

    // The re-probe: the box no longer declares `gpu`.
    declare_tags(&stack.db.store, 0, &[]).await;

    // Ending the holder's task runs `retry_claims`, then `claim_queued`, then `reclaim(refused)`.
    stack.command(Command::CancelRun { run: holder }).await;
    assert_eq!(stack.take_status(), None, "the cancel was accepted");
    stack
        .drive_until("the retried claim's note", |store| async move {
            store
                .notes(ids::HTUI_FEAT_3)
                .await
                .is_ok_and(|notes| notes.iter().any(|note| note.body == "missing tags: gpu"))
        })
        .await;

    let failed = stack.run(refused).await;
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(failed.failure.as_deref(), Some("missing tags: gpu"));
    assert_eq!(
        failed.executing_box_id, None,
        "the refused run took no slot"
    );
    assert_eq!(failed.started_at, None);
    assert_eq!(stack.item(item).await.status, Status::Blocked);
    assert_eq!(
        note_box(&stack.db.pool, item, "missing tags: gpu").await,
        vec![Some(ids::BOX.as_uuid())],
        "one note, written on this box by `Engine::claim`'s `MissingTags` arm"
    );
    assert_eq!(
        stack.take_status(),
        None,
        "a claim retry answers nobody: the note is the refusal a human reads"
    );

    stack.command(Command::Unblock { item }).await;
    assert_eq!(stack.take_status(), None, "the unblock was accepted");
    assert_eq!(stack.item(item).await.status, Status::Open);
    declare_tags(&stack.db.store, 1, &["gpu"]).await;
    let run = stack.start(item).await;
    assert_eq!(
        stack.run(run).await.status,
        RunStatus::AwaitingApproval,
        "no holder overlaps now, and the box declares `gpu` again"
    );
    // What the rows can show after the retry and the fresh start: the refused run's row is the
    // one `claim_run` wrote, untouched, and no run of the item sits at `queued`. (Whether the
    // worker's in-memory queue still holds the id is not visible here; the note above is what
    // proves the engine answered `MissingTags`.)
    let still = stack.run(refused).await;
    assert_eq!(
        (still.status, still.failure.as_deref(), still.started_at),
        (RunStatus::Failed, Some("missing tags: gpu"), None),
        "the refused run is still `failed` with its sentence and never started"
    );
    for id in stack.run_ids(item).await {
        assert_ne!(
            stack.run(id).await.status,
            RunStatus::Queued,
            "no run of the item is back at `queued`: {id}"
        );
    }

    stack.finish().await;
}

// ---------------------------------------------------------------------------------------------
// MOD-42 T6: the relay across boxes
// ---------------------------------------------------------------------------------------------

/// A second store client registered as **another box** (blueprint §9.2), as a TUI elsewhere
/// holding the DSN; its `box.toml` lives in the returned directory, never the real home.
async fn another_box(db: &testkit::TestDb) -> (PgStore, tempfile::TempDir) {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let identity = htui_store::identity::load_or_mint(root.path()).expect("mint box.toml");
    let client = PgStore::connect(&db.url, &identity)
        .await
        .expect("the second client connects")
        .store;
    assert_ne!(
        client.this_box(),
        ids::BOX,
        "the second client is another box"
    );
    (client, root)
}

/// The first pending request `client`'s Runs pane would show for `item` (D14).
async fn pending_request(client: &PgStore, item: ItemId) -> StepPermission {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let view = client.relay_view(item).await.expect("the relay view reads");
        if let Some(row) = view.permissions.into_iter().next() {
            return row;
        }
        assert!(
            Instant::now() < deadline,
            "no request parked within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// MOD-42 PRD metric "cross-box answer" for an in-process walk (executor `tui`): the TUI's runtime
/// walks a session that parks on a permission request; a client on another box answers it from
/// its relay view while the shell waits on the walk; the TUI applies the answer, echoes it into
/// the step's log as the user's (I-1), the session ends its turn and the step reaches its gate;
/// afterwards the TUI's own relay view of the item is empty.
#[tokio::test(flavor = "multi_thread")]
async fn an_in_process_walk_resumes_on_an_answer_from_another_box() {
    let Some(mut stack) = Stack::over(None, Box::new(ParksOnce::default())).await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let (client, _client_root) = another_box(&stack.db).await;
    // The shell's drive awaits the walk to its rest, which the answer releases: answer meanwhile.
    let answerer = tokio::spawn(async move {
        let parked = pending_request(&client, item).await;
        let outcome = client
            .answer_permission(
                parked.id,
                "allow-once",
                client.this_user(),
                client.this_box(),
            )
            .await
            .expect("the answer is written");
        (client, parked, outcome)
    });

    let run = stack.start(item).await;
    let (client, parked, outcome) = tokio::time::timeout(PATIENCE, answerer)
        .await
        .expect("the answerer ends within the patience window")
        .expect("the answerer did not panic");
    assert_eq!(outcome, AnswerOutcome::Answered);
    assert_eq!(parked.run_id, run);
    assert_eq!(stack.run(run).await.status, RunStatus::AwaitingApproval);
    let step = stack.step_at(run, 0).await;
    assert_eq!(
        (step.id, step.status),
        (parked.run_step_id, StepStatus::AwaitingApproval),
        "the answered session ended its turn and the step reached its gate"
    );
    let row = client
        .permission(parked.id)
        .await
        .expect("the read answers")
        .expect("the row exists");
    assert_eq!(
        (row.status, row.option_id.as_deref(), row.answered_box),
        (
            PermissionStatus::Applied,
            Some("allow-once"),
            Some(client.this_box())
        ),
        "applied by the TUI, answered from the other box"
    );
    let answers: Vec<Value> = stack
        .log(parked.run_step_id)
        .await
        .into_iter()
        .filter(|event| event.kind == EventKind::PermissionAnswer)
        .map(|event| event.payload)
        .collect();
    assert_eq!(answers.len(), 1, "the executor echoed it once: {answers:?}");
    assert_eq!(
        (&answers[0]["option_id"], &answers[0]["by"]),
        (&json!("allow-once"), &json!("user")),
        "{answers:?}"
    );
    let view = stack
        .db
        .store
        .relay_view(item)
        .await
        .expect("the view reads");
    assert!(
        view.permissions.is_empty() && view.cancels.is_empty(),
        "the TUI's own relay view is empty afterwards: {view:?}"
    );

    stack.finish().await;
}

/// MOD-70 PRD metric "applied across executors" for an in-process walk (executor `tui`), plan T4:
/// the TUI's runtime walks a session that parks; box B queues a follow-up for the parked step
/// **then** answers (B-9), while the shell waits on the walk. The TUI sends the follow-up when the
/// parked turn ends: the step's log holds the scrubbed `follow_up` at `turn = 1` and a second
/// `done`, the step reaches its gate, and the direct SQL probe reads the row `applied` with its
/// text gone (PRD metric 3), issued from B.
#[tokio::test(flavor = "multi_thread")]
async fn an_in_process_walk_takes_a_follow_up_from_another_box() {
    const FOLLOW_UP: &str = "also cover the edge cases";
    let Some(mut stack) = Stack::over(None, Box::new(ParksOnce::then(1))).await else {
        return;
    };
    let item = ids::HTUI_ANA_2;
    let (client, _client_root) = another_box(&stack.db).await;
    // The shell's drive awaits the walk to its rest, which the answer releases: queue, then
    // answer, meanwhile.
    let follower = tokio::spawn(async move {
        let parked = pending_request(&client, item).await;
        let queued = client
            .request_follow_up(NewFollowUp {
                id: RunCommandId::new(),
                run_step_id: parked.run_step_id,
                text: FollowUpText::new(FOLLOW_UP.to_owned()).expect("the client accepts it"),
                issued_by: client.this_user(),
                issued_box: client.this_box(),
            })
            .await
            .expect("the enqueue is answered");
        let answered = client
            .answer_permission(
                parked.id,
                "allow-once",
                client.this_user(),
                client.this_box(),
            )
            .await
            .expect("the answer is written");
        (client, parked, queued, answered)
    });

    let run = stack.start(item).await;
    let (client, parked, queued, answered) = tokio::time::timeout(PATIENCE, follower)
        .await
        .expect("the follower ends within the patience window")
        .expect("the follower did not panic");
    let FollowUpRequest::Queued(id) = queued else {
        panic!("the follow-up was not queued: {queued:?}");
    };
    assert_eq!(answered, AnswerOutcome::Answered);
    assert_eq!(parked.run_id, run);
    let step = stack.step_at(run, 0).await;
    assert_eq!(
        (step.id, step.status),
        (parked.run_step_id, StepStatus::AwaitingApproval),
        "the follow-up turn ended and the step reached its gate"
    );
    let log = stack.log(step.id).await;
    let sent: Vec<(i32, Value)> = log
        .iter()
        .filter(|event| event.kind == EventKind::FollowUp)
        .map(|event| (event.turn, event.payload.clone()))
        .collect();
    assert_eq!(
        sent,
        [(1, json!({ "text": FOLLOW_UP }))],
        "the TUI recorded the scrubbed follow-up once, as turn 1"
    );
    assert_eq!(
        log.iter()
            .filter(|event| event.kind == EventKind::Done)
            .count(),
        2,
        "two turns, two `done`s"
    );
    let rows = sqlx::query(
        "SELECT id, status, text IS NULL AS text_is_null, resolution, issued_box \
         FROM run_command WHERE kind = 'follow_up' AND run_step_id = $1",
    )
    .bind(step.id.as_uuid())
    .fetch_all(&stack.db.pool)
    .await
    .expect("read the follow-up rows");
    let rows: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                RunCommandId::from_uuid(row.get("id")),
                row.get::<String, _>("status"),
                row.get::<bool, _>("text_is_null"),
                row.get::<Option<String>, _>("resolution"),
                row.get::<uuid::Uuid, _>("issued_box"),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [(
            id,
            "applied".to_owned(),
            true,
            None,
            client.this_box().as_uuid()
        )],
        "applied by the TUI, issued from B, its text gone (PRD metric 3)"
    );
    let open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM follow_up_window WHERE run_step_id = $1 AND closed_at IS NULL",
    )
    .bind(step.id.as_uuid())
    .fetch_one(&stack.db.pool)
    .await
    .expect("read follow_up_window");
    assert_eq!(open, 0, "the session's exit closed its window");
    let view = stack
        .db
        .store
        .relay_view(item)
        .await
        .expect("the view reads");
    assert_eq!(
        view.follow_ups
            .iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        [(id, htui_core::model::RunCommandStatus::Applied)],
        "the TUI's own pane shows it sent, never its text"
    );

    stack.finish().await;
}

// ---------------------------------------------------------------------------------------------
// MOD-11 T6: the production judge on Postgres
// ---------------------------------------------------------------------------------------------

/// MOD-11 T6 (plan D10, B-9): fan-out 2 plus a judge, every session writing its document through
/// `document_write` into **Postgres** — `write_step_document` under the walk's lease — with no test
/// author: the judge reads both calls' verdicts and resolves the group with no human pick, and the
/// run walks on to `done`.
#[tokio::test(flavor = "multi_thread")]
async fn a_production_judge_resolves_through_document_write_on_postgres() {
    let verdict = format!(
        "Compared.\n\n```json\n{}\n```",
        json!({ "winner": 1, "reasons": { "1": "the deeper one" } })
    );
    let writer = ToolWriter::with_bodies([
        "research by candidate 0".to_owned(),
        "research by candidate 1".to_owned(),
        verdict.clone(),
        verdict,
        "the verdict".to_owned(),
    ]);
    let Some(mut stack) = Stack::judged(writer).await else {
        return;
    };
    let run = stack.start(ids::HTUI_ANA_2).await;
    stack
        .drive_until("the run to finish", |store| async move {
            store
                .run(run)
                .await
                .expect("the read answers")
                .is_some_and(|row| row.status == RunStatus::Done)
        })
        .await;

    let steps = stack.steps(run).await;
    let judge = steps
        .iter()
        .find(|step| step.position == 0 && step.fanout_index == -1)
        .expect("the judge is a step");
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Done, Some("the deeper one"))
    );
    let winner = steps
        .iter()
        .find(|step| step.position == 0 && step.fanout_index == 1)
        .expect("candidate 1");
    assert_eq!(winner.selected, Some(true), "no human pick");
    let judged: Vec<DocumentHead> = stack
        .documents(ids::HTUI_ANA_2)
        .await
        .into_iter()
        .filter(|head| head.produced_by_step_id == Some(judge.id))
        .collect();
    assert_eq!(
        judged.len(),
        2,
        "one tool-written verdict per judge call: {judged:?}"
    );
    assert!(judged.iter().all(|head| head.kind == "judge"));
    stack.finish().await;
}
