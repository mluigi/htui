//! MOD-12 milestone 1 (blueprint §C.4): the queue runner, end to end through the run runtime.
//!
//! A queued item is admitted by the sweep of its box's executing process (plan D6), in queue
//! order (D4) and up to the box's free slots, as an `auto` run under the open batch (D7); a
//! paused box admits nothing (D2); finished entries are pruned and a batch left empty with no
//! live run closes `drained` (D3); and a walk that rests wakes the sweep, so the next entry is
//! admitted without waiting for the ticker (D8, the walk-end half).
//!
//! The harness is this file's own, trimmed from `htui`'s `run_worker` fixture: the demo with its
//! agents disabled, one scripted `acp` row ready on the demo box, and `RUN_2` cancelled. Only the
//! overlap cases (criterion 26) add the project's primary repo: with it, every run of the project
//! scopes that repo, and a live run (`running` or parked, invariant 6) holds off any other, so
//! the cases that need two runs at once leave the scope empty. Sessions play one `done` turn, each after taking one permit of the harness's
//! semaphore, so a case can hold walks `running` and release them. The items are ANA: an auto
//! run walks `research` (its soft gate downgraded to `never`, D10) and parks at the hard
//! `verdict` gate, which holds no slot (`claim_run` counts `running` only).
//!
//! The ticker is one hour, so every sweep a case sees is an explicit `sweep_with` or the D8
//! wake. The `_pg` cases return early without `HTUI_TEST_DATABASE_URL`.
//!
//! MOD-12 milestone 3 (plan D4, review L4; blueprint §C.2) closes a stalled batch: a sweep with a
//! free slot and nothing admissible closes the batch `drained` like an empty one, unless a run of
//! its own is live, so a later `Q` waits for `P`. A sweep with no free slot and an enqueue
//! refusal never close.
//!
//! MOD-43 M1 (D3, P10) admits an entry whose cascade names another machine's `local` target: the
//! run is queued for that machine and holds no slot here, and its batch stays open until it ends
//! there. The other machine's claim and finish go straight through the store.
//!
//! MOD-12 milestone 2 (blueprint §C.3) adds the runner's spend gate (plan D4): a costing harness
//! whose every session reports a fixed USD cost, and cases over the batch's spend against each
//! entry's project cap. The spend is always made by a run that is already parked when the cap is
//! planted, so its snapshot froze no batch cap and nothing cuts its sessions (blueprint H-6); a
//! run admitted under a cap is asserted admitted, never walked. The one exception is
//! (pg-overshoot), which plants the cap first on purpose: it walks the cut and the overshoot.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, DriverFuture, PermissionAnswer,
    PermissionRequestId, SessionSpec,
};
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, DriverEnvelope, DriverEvent, StopReason, UsageEvent};
use htui_agent::fake::FakeDriver;
use htui_agent::registry::{DriverFactory, TransportBuilder};
use htui_core::fixtures::{demo_at, edit_agent, ids};
use htui_core::model::QueueSetting;
use htui_core::model::{
    Agent, AgentBox, AgentId, AgentSummary, BatchClose, BatchId, Billing, BoxEdit, BoxId, Claim,
    DocumentId, Executor, ItemId, ItemKindId, MIN_BUDGET_FOR_NEW_ATTEMPT, NewDocument, NewItem,
    NewRepo, NewStepGraph, PER_TOKEN_CAP_BATCH, PhaseId, ProjectId, Resolution, RunId, RunMode,
    RunStatus, RunStep, RunSummary, SnapshotPhase, Status, StepGraphId, StepGraphPhase, StepStatus,
    Transport,
};
use htui_core::store::{CasOutcome, MemStore, QueueTarget, ReadStore, WriteStore};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::{Command, Isolator};
use htui_store::{Backend, PgStore, testkit};
use htui_worker::{
    LiveChats, OrchReply, OrchRequest, ReplySink, Role, RunReply, RunRequest, RunRuntime,
    StepAuthor,
};
use serde_json::json;
use tokio::sync::Semaphore;
use uuid::Uuid;

/// How long a case waits for anything before it calls the runtime stuck.
const PATIENCE: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------------------------------------
// The seed
// ---------------------------------------------------------------------------------------------

/// The scripted registry row: `acp`, so the factory reaches the fake by row data alone.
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

/// The scripted agent's `agent_box` on the demo box, probed ready (rung 3).
fn ready_on_box(agent_id: AgentId) -> AgentBox {
    let at = demo_at(0, 0);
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

/// `htui`'s `run_worker::seeded`, over any store: every fixture agent disabled, one scripted
/// row ready on the demo box, with `repo` the htui primary repo (the scope a default run resolves
/// to, and what makes two runs of the project overlap), and the seeded `queued` `RUN_2`
/// cancelled.
async fn seed<S: WriteStore>(store: &S, agents: Vec<AgentSummary>, repo: Repo) {
    for summary in agents {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(store, &row).await.expect("the row is disabled");
    }
    let agent = AgentId::new();
    store
        .upsert_agent(&scripted_row(agent), None)
        .await
        .expect("the scripted row lands");
    store
        .upsert_agent_box(&ready_on_box(agent))
        .await
        .expect("the agent_box row lands");
    if repo == Repo::Primary {
        store
            .create_repo(NewRepo {
                id: htui_core::model::RepoId::new(),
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
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");
}

/// Whether [`seed`] adds the project's primary repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Repo {
    /// No repo: a default run's scope is empty, so no two runs overlap.
    None,
    /// The primary repo: every default run of the project overlaps every other live one.
    Primary,
}

/// A fresh `ANA` item of the htui project: `research` then `verdict` (hard).
async fn mint_ana<S: WriteStore>(store: &S, title: &str, priority: i16) -> ItemId {
    mint(store, title, priority, Vec::new()).await
}

async fn mint<S: WriteStore>(
    store: &S,
    title: &str,
    priority: i16,
    required_tags: Vec<String>,
) -> ItemId {
    mint_in(
        store,
        (ids::PROJECT_HTUI, ids::KIND_HTUI_ANA),
        title,
        priority,
        required_tags,
    )
    .await
}

/// A fresh `ANA` item of the agy project (MOD-12 M2's second project, its own caps).
async fn mint_agy<S: WriteStore>(store: &S, title: &str, priority: i16) -> ItemId {
    mint_in(
        store,
        (ids::PROJECT_AGY, ids::KIND_AGY_ANA),
        title,
        priority,
        Vec::new(),
    )
    .await
}

/// A fresh item of `kind` in `project`, on the demo box.
async fn mint_in<S: WriteStore>(
    store: &S,
    (project_id, kind_id): (ProjectId, ItemKindId),
    title: &str,
    priority: i16,
    required_tags: Vec<String>,
) -> ItemId {
    store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id,
            kind_id,
            title: title.to_owned(),
            body: String::new(),
            required_tags,
            touched_paths: Vec::new(),
            priority,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the item mints")
        .id
}

// ---------------------------------------------------------------------------------------------
// The sessions
// ---------------------------------------------------------------------------------------------

/// The transport the scripted row reaches: every session plays one `done` turn after taking one
/// permit of the shared semaphore. With a `cost`, the turn first reports that many USD micros
/// (`htui-orch`'s `ScriptedStep::done_costing` shape), so a batch has a spend (MOD-12 M2).
#[derive(Debug)]
struct Hold {
    gate: Arc<Semaphore>,
    cost: Option<i64>,
}

impl TransportBuilder for Hold {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        let mut events = Vec::new();
        if let Some(cost) = self.cost {
            events.push(ScriptEvent::Emit(DriverEvent::Usage(UsageEvent {
                cost_micros: Some(cost),
                ..UsageEvent::default()
            })));
        }
        events.push(ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })));
        Ok(Box::new(HeldDriver {
            inner: FakeDriver::new(agent.name.clone(), caps, Script::one_turn(events)),
            gate: Arc::clone(&self.gate),
        }))
    }
}

#[derive(Debug)]
struct HeldDriver {
    inner: FakeDriver,
    gate: Arc<Semaphore>,
}

impl AgentDriver for HeldDriver {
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
        let inner = self.inner.start(spec, prompt);
        let gate = Arc::clone(&self.gate);
        Box::pin(async move {
            let session = inner.await?;
            Ok(Box::new(Held {
                inner: session,
                gate: Some(gate),
            }) as Box<dyn AgentSession>)
        })
    }
}

/// A session that takes one permit before its first event.
#[derive(Debug)]
struct Held {
    inner: Box<dyn AgentSession>,
    gate: Option<Arc<Semaphore>>,
}

impl AgentSession for Held {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if let Some(gate) = self.gate.take() {
                gate.acquire()
                    .await
                    .expect("the gate is never closed")
                    .forget();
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
        self.gate = None;
        self.inner.cancel(grace)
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

// ---------------------------------------------------------------------------------------------
// The sink
// ---------------------------------------------------------------------------------------------

/// Every answer the runtime gives, by address. `Unaddressed` cannot address a manual `StartRun`.
#[derive(Debug, Clone, Default)]
struct TestSink(Arc<StdMutex<Vec<(u64, RunReply)>>>);

impl ReplySink for TestSink {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, to: &u64, reply: RunReply) {
        self.0.lock().expect("the sink").push((*to, reply));
    }
}

impl TestSink {
    /// The first answer at `addr`, waiting for it.
    async fn reply(&self, addr: u64) -> RunReply {
        let mut found = None;
        eventually("the answer", || {
            found = self
                .0
                .lock()
                .expect("the sink")
                .iter()
                .find(|(to, _)| *to == addr)
                .map(|(_, reply)| reply.clone());
            let ready = found.is_some();
            async move { ready }
        })
        .await;
        found.expect("found")
    }
}

// ---------------------------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------------------------

/// The seeded store and the gate its sessions take permits from.
struct Harness {
    store: MemStore,
    parts: Parts,
}

/// The fakes and the gate every runtime of a case shares.
#[derive(Clone)]
struct Parts {
    gate: Arc<Semaphore>,
    opened: Arc<AtomicBool>,
    isolator: Arc<FakeIsolator>,
    /// What every session reports spending, USD micros; `None` reports no usage.
    cost: Option<i64>,
}

impl Parts {
    fn new() -> Self {
        Self {
            gate: Arc::new(Semaphore::new(0)),
            opened: Arc::default(),
            isolator: Arc::new(FakeIsolator::new()),
            cost: None,
        }
    }

    /// [`Parts::new`] whose every session costs `micros` (MOD-12 M2).
    fn costing(micros: i64) -> Self {
        Self {
            cost: Some(micros),
            ..Self::new()
        }
    }

    /// Every session plays at once, from now on.
    fn open(&self) {
        if !self.opened.swap(true, Ordering::SeqCst) {
            self.gate.add_permits(Semaphore::MAX_PERMITS / 2);
        }
    }

    /// A runtime over the fakes: the claim scan on, the ticker an hour, the output author.
    fn runtime<H: htui_core::store::WorkerHost>(&self) -> RunRuntime<H, TestSink> {
        let mut factory = DriverFactory::new();
        factory.register(
            "acp",
            Box::new(Hold {
                gate: Arc::clone(&self.gate),
                cost: self.cost,
            }),
        );
        RunRuntime::with_parts(
            Arc::clone(&self.isolator) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            factory,
        )
        .with_author(Arc::new(OutputAuthor))
        .with_sweep_every(Duration::from_secs(3600))
    }
}

impl Harness {
    /// The seeded demo without a repo; sessions hold until released.
    async fn new() -> Self {
        Self::over(MemStore::demo(), Repo::None).await
    }

    /// The seeded demo with the primary repo, so any two runs overlap; sessions hold.
    async fn overlapping() -> Self {
        Self::over(MemStore::demo(), Repo::Primary).await
    }

    /// The seeded demo whose box settings are `settings`.
    async fn with_box_settings(settings: serde_json::Value) -> Self {
        let mut data = htui_core::fixtures::demo_data();
        for row in &mut data.boxes {
            row.settings = settings.clone();
        }
        Self::over(MemStore::from_demo(data), Repo::None).await
    }

    async fn over(store: MemStore, repo: Repo) -> Self {
        let agents = store.agents().await.expect("the fixture's agents");
        seed(&store, agents, repo).await;
        Self {
            store,
            parts: Parts::new(),
        }
    }

    /// The seeded demo; every session plays at once.
    async fn open() -> Self {
        let harness = Self::new().await;
        harness.parts.open();
        harness
    }

    /// [`Harness::open`] whose every session costs `micros` (MOD-12 M2).
    async fn costing(micros: i64) -> Self {
        let mut harness = Self::new().await;
        harness.parts = Parts::costing(micros);
        harness.parts.open();
        harness
    }

    /// Plants `project`'s `per_token_cap_batch` (JSON, so a malformed one can be planted), merged
    /// into its current `settings`: `set_project_settings` replaces the blob (blueprint H-9).
    async fn cap_batch(&self, project: ProjectId, cap: serde_json::Value) {
        let mut settings = self
            .store
            .project_settings(project)
            .await
            .expect("the read answers")
            .expect("the project exists");
        if !settings.is_object() {
            settings = json!({});
        }
        settings
            .as_object_mut()
            .expect("an object")
            .insert(PER_TOKEN_CAP_BATCH.to_owned(), cap);
        self.store.set_project_settings(project, settings);
    }

    async fn batch_spend(&self, batch: BatchId) -> Option<i64> {
        self.store
            .batch_spend(batch)
            .await
            .expect("the read answers")
    }

    /// Whether `item` has a run admitted under `batch`.
    async fn admitted_under(&self, item: ItemId, batch: BatchId) -> bool {
        let members = self
            .store
            .batch_runs(batch)
            .await
            .expect("the read answers");
        self.runs(item)
            .await
            .iter()
            .any(|run| members.iter().any(|(member, _)| *member == run.id))
    }

    /// One explicit sweep, settled.
    async fn sweep(&self, runtime: &mut RunRuntime<Backend, TestSink>) {
        runtime.sweep_with(&self.backend(), &TestSink::default());
        settle(runtime).await;
    }

    fn backend(&self) -> Backend {
        Backend::memory(self.store.clone())
    }

    fn runtime(&self) -> RunRuntime<Backend, TestSink> {
        self.parts.runtime()
    }

    async fn queue(&self, item: ItemId) {
        self.store
            .queue_item(item, ids::BOX, None, ids::USER, Utc::now())
            .await
            .expect("the item queues");
    }

    async fn resume(&self) -> BatchId {
        self.store
            .open_batch(ids::BOX, ids::USER, Utc::now())
            .await
            .expect("the batch opens")
            .id
    }

    async fn runs(&self, item: ItemId) -> Vec<RunSummary> {
        self.store.runs(item).await.expect("the read answers")
    }

    async fn only_run(&self, item: ItemId) -> RunSummary {
        let runs = self.runs(item).await;
        assert_eq!(runs.len(), 1, "exactly one run of {item}: {runs:?}");
        runs.into_iter().next().expect("one run")
    }

    async fn status(&self, item: ItemId) -> Status {
        self.store
            .item(item)
            .await
            .expect("the read answers")
            .expect("the item exists")
            .status
    }
}

/// Polls `check` every 10 ms until it holds, or panics naming `what` after [`PATIENCE`].
async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        if check().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} did not happen within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A manual `StartRun` over the item's default scope.
fn start_run(item: ItemId) -> RunRequest {
    RunRequest::Orch(OrchRequest::Command(Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }))
}

/// Settles `runtime`, asserting no task was stuck.
async fn settle<H: htui_core::store::WorkerHost>(runtime: &mut RunRuntime<H, TestSink>) {
    assert!(
        runtime.settle(PATIENCE).await.is_empty(),
        "no task is stuck"
    );
}

/// Whether `store`'s item has a run at `status`.
async fn has_run_at<S: ReadStore>(store: &S, item: ItemId, status: RunStatus) -> bool {
    store
        .runs(item)
        .await
        .expect("the read answers")
        .iter()
        .any(|run| run.status == status)
}

// ---------------------------------------------------------------------------------------------
// MOD-12 M3 D4 (review L4): a stalled batch closes, over `Backend::Memory`
// ---------------------------------------------------------------------------------------------

/// Whether `h`'s box has a batch open, and which.
async fn open_batch(h: &Harness) -> Option<BatchId> {
    h.store
        .open_batch_of(ids::BOX)
        .await
        .expect("the read answers")
        .map(|open| open.id)
}

/// The item ids of `h`'s box's queue, in queue order.
async fn queued(h: &Harness) -> Vec<ItemId> {
    h.store
        .queue_entries(ids::BOX)
        .await
        .expect("the read answers")
        .iter()
        .map(|entry| entry.item_id)
        .collect()
}

// ---------------------------------------------------------------------------------------------
// MOD-12 M2: the runner's spend gate (plan D4), over `Backend::Memory`
// ---------------------------------------------------------------------------------------------

/// What one parked htui ANA run spends under [`Harness::costing`]`(300)`: `research`'s session
/// and `verdict`'s, before the hard gate parks it.
const PARKED_SPEND: i64 = 600;

/// M2 (a)-(c), (e): a costing harness whose batch has spent [`PARKED_SPEND`] through `A1`, an
/// htui item now parked at `verdict`, with no cap planted yet (H-6).
async fn spent_batch() -> (Harness, RunRuntime<Backend, TestSink>, BatchId) {
    let h = Harness::costing(300).await;
    let a1 = mint_ana(&h.store, "a1", 0).await;
    h.queue(a1).await;
    let batch = h.resume().await;
    let mut runtime = h.runtime();
    h.sweep(&mut runtime).await;
    let run = h.only_run(a1).await;
    assert_eq!(run.status, RunStatus::AwaitingApproval, "parked at verdict");
    assert_eq!(
        h.batch_spend(batch).await,
        Some(PARKED_SPEND),
        "the parked run's sessions are the batch's spend"
    );
    (h, runtime, batch)
}

/// Repoints `item` at a clone of its graph whose first phase names a template no row has: the
/// conformance `repoint` recipe (`htui-orch`'s `conformance.rs`), over the store.
async fn repoint_at_no_template(store: &MemStore, item: ItemId) {
    let row = store
        .item(item)
        .await
        .expect("the read answers")
        .expect("the item exists");
    let graph = store
        .resolve_graph(item)
        .await
        .expect("the read answers")
        .expect("the item resolves to a graph");
    let clone = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: htui_core::model::GraphScope::Project(row.project_id),
            name: format!("{}-edited", row.key),
            description: "a queue case's edit of the live graph".to_owned(),
            is_override: false,
        })
        .await
        .expect("the name is fresh");
    let first = graph
        .phases
        .iter()
        .map(|phase| phase.phase.position)
        .min()
        .expect("the graph has phases");
    for phase in &graph.phases {
        let mut edited = StepGraphPhase {
            id: PhaseId::new(),
            graph_id: clone.id,
            ..phase.phase.clone()
        };
        if edited.position == first {
            "no-such-template".clone_into(&mut edited.template_name);
        }
        store
            .create_phase(&edited)
            .await
            .expect("the clone accepts its phases");
    }
    store
        .update_item(
            item,
            row.version,
            htui_core::model::ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: row.created_by,
                reason: "a queue case's edit of the live graph".to_owned(),
                ..htui_core::model::ItemPatch::default()
            },
        )
        .await
        .expect("the item's version is current");
}

mod admission;
mod cancel;
mod drain;
mod machines;
mod overlap;
mod postgres;
mod spend_cap;
mod stall;
