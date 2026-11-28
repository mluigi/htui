//! The `role_gate` module of `runtime`.
#![cfg(test)]

use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{AgentDriver, DriverCaps};
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, DriverEvent, StopReason};
use htui_agent::fake::FakeDriver;
use htui_agent::registry::{DriverFactory, TransportBuilder};
use htui_core::fixtures::{demo_at, demo_data, edit_agent, ids};
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, BoxEdit, DocumentId, EdgeId, EdgeKind, Executor, Gate,
    ItemId, NewDocument, NewRepo, NewRun, RepoBoxPath, RepoId, RunId, RunMode, RunStatus, RunStep,
    SnapshotPhase, StepGraphEdge, StepStatus, TIMESTAMPTZ_DIGITS, Transport,
};
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::{Clock, Isolator};
use htui_store::Backend;
use serde_json::json;
use uuid::Uuid;

use super::{BACKOFF_FIRST, BACKOFF_MAX, Role, RunRuntime};
use crate::graphs::HostGraphs;
use crate::{FrameKind, LiveChats, ReplySink, RunFrame, RunReply, RunRequest, StepAuthor};

/// How long a case waits for the runtime to do what it asserts.
const PATIENCE: Duration = Duration::from_secs(20);

/// A sink that records every frame with the tokio instant it arrived at.
#[derive(Debug, Clone)]
struct Timed {
    start: tokio::time::Instant,
    frames: Arc<StdMutex<Vec<(Duration, RunFrame)>>>,
}

impl Timed {
    fn new() -> Self {
        Self {
            start: tokio::time::Instant::now(),
            frames: Arc::default(),
        }
    }

    /// When each `Error` frame of `item` arrived, from the sink's start.
    fn errors_of(&self, item: ItemId) -> Vec<Duration> {
        self.frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, frame)| frame.item == item && matches!(frame.kind, FrameKind::Error(_)))
            .map(|(at, _)| *at)
            .collect()
    }
}

impl ReplySink for Timed {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, _to: &u64, reply: RunReply) {
        if let RunReply::Frame(frame) = reply {
            self.frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((self.start.elapsed(), frame));
        }
    }
}

/// `base + (tokio now - start)`: a paused case moves the rows' instants and the store's lease
/// comparisons with its own sleeps.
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
        let elapsed = TimeDelta::from_std(self.start.elapsed()).expect("a case is short");
        (self.base + elapsed).trunc_subsecs(TIMESTAMPTZ_DIGITS)
    }
}

/// One turn, then `done`, for every session of the scripted row.
#[derive(Debug)]
struct OneTurn;

impl TransportBuilder for OneTurn {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        let done = Script::one_turn(vec![ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }))]);
        Ok(Box::new(FakeDriver::new(agent.name.clone(), caps, done)))
    }
}

/// One document of the phase's `output_kind` per step, so every step settles `done`.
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

/// The demo with every fixture agent disabled, one scripted `acp` agent ready on the box, a
/// primary repo every default scope resolves to, and the seeded queued `RUN_2` cancelled.
async fn seeded(store: MemStore) -> MemStore {
    seeded_with_primary(store, "htui").await
}

/// [`seeded`], its primary repo named `primary` (MOD-10: a repo slug reaches the trim record).
async fn seeded_with_primary(store: MemStore, primary: &str) -> MemStore {
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(&store, &row).await.expect("the row is disabled");
    }
    let agent = AgentId::new();
    store
        .upsert_agent(
            &Agent {
                id: agent,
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
            },
            None,
        )
        .await
        .expect("the scripted row lands");
    store
        .upsert_agent_box(&AgentBox {
            agent_id: agent,
            box_id: ids::BOX,
            enabled: true,
            version: Some("0.0.0-fake".to_owned()),
            path: None,
            probed_at: Some(demo_at(0, 0)),
            quota: None,
            quota_at: None,
            updated_at: demo_at(0, 0),
            probe: Some(json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("the agent_box row lands");
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: primary.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");
    store
}

/// The box's executor set through its editor (MOD-41 plan D10).
async fn set_executor(store: &MemStore, executor: Executor) {
    let row = store
        .box_row(ids::BOX)
        .await
        .expect("the read answers")
        .expect("the demo box");
    store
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
}

/// A worker-role runtime over the fakes, the scripted row and the output author.
fn worker_runtime() -> RunRuntime<Backend, Timed> {
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(OneTurn));
    RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_author(Arc::new(OutputAuthor))
    .with_role(Role::Worker)
}

/// A `queued` run of `item`, created by another process at `queued_at`.
async fn queued(store: &MemStore, item: ItemId, queued_at: DateTime<Utc>) -> RunId {
    queued_over(store, item, queued_at, None).await
}

/// [`queued`] over `scope`, or the default scope when `None`.
async fn queued_over(
    store: &MemStore,
    item: ItemId,
    queued_at: DateTime<Utc>,
    scope: Option<&[RepoId]>,
) -> RunId {
    queued_with(store, item, queued_at, scope, None).await
}

/// [`queued_over`] started from `workspace`.
async fn queued_with(
    store: &MemStore,
    item: ItemId,
    queued_at: DateTime<Utc>,
    scope: Option<&[RepoId]>,
    workspace: Option<htui_core::model::WorkspaceId>,
) -> RunId {
    let row = store
        .item(item)
        .await
        .expect("the read answers")
        .expect("the item");
    let app = store.app_settings().await.expect("the settings");
    let resolved = htui_orch::resolve(
        store,
        &HostGraphs(Backend::memory(store.clone())),
        &row,
        RunMode::Manual,
        &app,
        scope,
        ids::BOX,
        None,
    )
    .await
    .expect("the item resolves");
    let run = RunId::new();
    store
        .create_run(NewRun {
            workspace_id: workspace,
            id: run,
            project_id: row.project_id,
            item_id: row.id,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: resolved.snapshot,
            repo_scope: resolved.repo_scope,
            queued_at,
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("the run lands");
    run
}

/// A run of `item` another process claimed an hour ago under a lease that lapsed at once.
async fn stranded(store: &MemStore, item: ItemId) -> RunId {
    let past = Utc::now() - TimeDelta::hours(1);
    let run = queued(store, item, past).await;
    let claim = store
        .claim_run(run, ids::BOX, Uuid::now_v7(), past, TimeDelta::zero())
        .await
        .expect("the claim answers");
    assert!(claim.is_admitted(), "{claim}");
    run
}

async fn status_of(store: &MemStore, run: RunId) -> RunStatus {
    store
        .run(run)
        .await
        .expect("the read answers")
        .expect("the run")
        .status
}

/// Polls until `run` reaches `status`.
async fn rests_at(store: &MemStore, run: RunId, status: RunStatus) {
    tokio::time::timeout(PATIENCE, async {
        while status_of(store, run).await != status {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {run} did not reach `{status}` within {PATIENCE:?}"));
}

/// The idle assertions: the queued run is not claimed and the stranded one not adopted.
async fn idles(store: MemStore) {
    let store = seeded(store).await;
    let waiting = queued(&store, ids::HTUI_CLEAN_1, Utc::now()).await;
    let lapsed = stranded(&store, ids::HTUI_ANA_2).await;
    let before = store.run(lapsed).await.expect("the read").expect("the run");
    let mut runtime = worker_runtime();
    let backend = Backend::memory(store.clone());

    runtime.sweep_with(&backend, &Timed::new());
    assert!(runtime.settle(PATIENCE).await.is_empty());

    let row = store
        .run(waiting)
        .await
        .expect("the read")
        .expect("the run");
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Queued, None),
        "I-1: not this role's box, so no claim"
    );
    let row = store.run(lapsed).await.expect("the read").expect("the run");
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Running, before.lease_expires_at),
        "I-1: and no adoption"
    );
    assert!(
        store.run_steps(lapsed).await.expect("the read").is_empty(),
        "nothing walked"
    );
}

/// OQ-2: `htui worker` on a box whose executor is the default `tui` idles: it claims no
/// queued row and adopts no lapsed lease.
#[tokio::test]
async fn a_worker_role_idles_on_a_tui_box() {
    idles(MemStore::demo()).await;
}

/// Plan D9: an executor this build does not know fails closed; the worker idles there too.
#[tokio::test]
async fn an_unknown_executor_idles_the_worker() {
    let mut data = demo_data();
    for row in &mut data.boxes {
        row.settings = json!({ "executor": "container", "max_concurrent_items": 2 });
    }
    idles(MemStore::from_demo(data)).await;
}

/// Plan D14, OQ-5: on a `worker` box the worker's sweep claims the box's queued rows in
/// `(queued_at, id)` order, whoever queued them. Two runs scope the primary repo, so the
/// earlier is claimed and walks to its gate, the later is refused on the overlap and waits,
/// and it is claimed once the earlier one is gone.
#[tokio::test]
async fn a_worker_role_claims_queued_rows_in_order() {
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let now = Utc::now();
    // Created later, queued earlier: the order is `queued_at`'s, not the insert's.
    let later = queued(&store, ids::HTUI_CLEAN_1, now - TimeDelta::minutes(1)).await;
    let earlier = queued(&store, ids::HTUI_ANA_2, now - TimeDelta::minutes(2)).await;
    let mut runtime = worker_runtime();
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();

    runtime.sweep_with(&backend, &sink);
    rests_at(&store, earlier, RunStatus::AwaitingApproval).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(
        status_of(&store, later).await,
        RunStatus::Queued,
        "the parked earlier run still holds the overlapping scope"
    );

    store
        .finish_run(earlier, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the parked run is cancellable");
    runtime.sweep_with(&backend, &sink);
    rests_at(&store, later, RunStatus::AwaitingApproval).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
}

/// MOD-12 D8 (blueprint H-8): a sweep asked for while one runs is not dropped. The first
/// sweep is held in its claim scan, behind the lock the case holds on `first`; `second` is
/// queued after that scan listed the box's queued runs, and a second `sweep_with` lands while
/// the first still runs. Only the held sweep going round once more claims `second`: no batch
/// is open (so no rested walk wakes a sweep), the claim queue is empty (so no retry claims
/// it), and nothing else sweeps. The two scopes are disjoint, so neither claim is refused.
#[tokio::test]
async fn a_sweep_asked_for_during_a_sweep_goes_round_again() {
    let store = seeded(MemStore::demo()).await;
    let beta = RepoId::new();
    store
        .create_repo(NewRepo {
            id: beta,
            project_id: ids::PROJECT_HTUI,
            name: "beta".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the name is fresh");
    let first = queued(&store, ids::HTUI_ANA_2, Utc::now() - TimeDelta::minutes(1)).await;
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(OneTurn));
    let mut runtime: RunRuntime<Backend, Timed> = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_author(Arc::new(OutputAuthor));
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    let held = runtime
        .shared
        .locks
        .try_lock(first)
        .expect("no task holds the run's lock yet");

    runtime.sweep_with(&backend, &sink);
    tokio::time::timeout(PATIENCE, async {
        while !runtime.shared.walks.is_live(first) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the sweep's claim of `first` waits on the case's lock");
    let second = queued_over(&store, ids::HTUI_CLEAN_1, Utc::now(), Some(&[beta])).await;
    runtime.sweep_with(&backend, &sink);
    drop(held);

    rests_at(&store, first, RunStatus::AwaitingApproval).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_ne!(
        status_of(&store, second).await,
        RunStatus::Queued,
        "the sweep asked for during the first went round once more and claimed `second`"
    );
}

/// MOD-11 D11: a runtime built `with_tool_host` hands the host to every engine it builds:
/// the claimed run's first session opened a lease scoped to its step, under the runtime's
/// own fence, and gave it back when the session ended.
#[tokio::test]
async fn with_tool_host_reaches_the_engine() {
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let run = queued(&store, ids::HTUI_ANA_2, Utc::now()).await;
    let host = Arc::new(htui_orch::fake::FakeToolHost::default());
    let mut runtime =
        worker_runtime().with_tool_host(Arc::clone(&host) as Arc<dyn htui_orch::tools::ToolHost>);
    let backend = Backend::memory(store.clone());

    runtime.sweep_with(&backend, &Timed::new());
    rests_at(&store, run, RunStatus::AwaitingApproval).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());

    let steps = store.run_steps(run).await.expect("the read");
    let opened = host.opened();
    assert!(!opened.is_empty(), "the walk's session opened a lease");
    assert_eq!(opened[0].run_id, run);
    assert_eq!(opened[0].step_id, steps[0].id);
    assert!(
        matches!(opened[0].fence, htui_core::store::StepFence::Lease(_)),
        "{:?}",
        opened[0].fence
    );
    assert_eq!(host.live(), 0, "the lease ended with the session");
}

/// MOD-117 M3 D9: a runtime built `with_components` hands them to every engine it builds: the
/// claimed run of a project using `db` brought it up once, then walked to its gate.
#[tokio::test]
async fn with_components_reaches_the_engine() {
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    add_db(&store).await;
    let run = queued_with(
        &store,
        ids::HTUI_ANA_2,
        Utc::now(),
        None,
        Some(ids::WORKSPACE_PLATFORM),
    )
    .await;
    let fake = Arc::new(htui_orch::fake::FakeComponentOps::new());
    let mut runtime = worker_runtime()
        .with_components(Arc::clone(&fake) as Arc<dyn htui_orch::components::ComponentOps>);
    let backend = Backend::memory(store.clone());

    runtime.sweep_with(&backend, &Timed::new());
    rests_at(&store, run, RunStatus::AwaitingApproval).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(
        fake.calls(),
        [(run, ids::PROJECT_HTUI, vec!["db".to_owned()])],
        "the engine brought the run's `db` up"
    );
}

/// `db`, a `postgres` component of workspace `platform`, on the kind's own host ports.
async fn add_db(store: &MemStore) {
    use htui_core::store::{ComponentKindStore as _, ComponentStore as _};
    let kind = store
        .component_kinds()
        .await
        .expect("the read")
        .into_iter()
        .find(|kind| kind.slug == "postgres")
        .expect("the bundled catalogue holds postgres");
    let container = kind.spec.containers[0].clone();
    store
        .add_component(htui_core::model::NewComponent {
            id: htui_core::model::ComponentId::new(),
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: None,
            name: "db".to_owned(),
            kind_id: kind.id,
            version: kind.spec.default_version.clone(),
            containers: vec![container.key.clone()],
            services: kind
                .spec
                .services
                .as_ref()
                .map(|services| services.defaults.clone())
                .unwrap_or_default(),
            ports: container
                .ports
                .iter()
                .map(|port| htui_core::model::ComponentPort {
                    container: container.key.clone(),
                    port: port.name.clone(),
                    host: port.host,
                })
                .collect(),
        })
        .await
        .expect("the component is new");
}

/// MOD-11 B-19: `shutdown` closes the tool host once the tasks have ended.
#[tokio::test]
async fn shutdown_closes_the_tool_host() {
    let host = Arc::new(htui_orch::fake::FakeToolHost::default());
    let mut runtime =
        worker_runtime().with_tool_host(Arc::clone(&host) as Arc<dyn htui_orch::tools::ToolHost>);
    assert!(!host.closed());
    runtime.shutdown(Duration::from_millis(10)).await;
    assert!(host.closed(), "the listener is the runtime's to close");
}

/// OQ-6, blueprint B-10: a stranded run whose live graph no longer resolves (`NoGraph`) fails
/// its resume at every adoption. Polled every second for a minute, the worker resumes it at
/// 0, 5, 15 and 35 s — the delay doubling from 5 s — not at every poll.
#[tokio::test(start_paused = true)]
async fn a_run_whose_resume_keeps_failing_backs_off() {
    let clock = Arc::new(TokioClock::new());
    let mut data = demo_data();
    data.graphs.retain(|graph| graph.id != ids::GRAPH_HTUI_FEAT);
    let store = MemStore::from_demo(data).with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    set_executor(&store, Executor::Worker).await;
    // `RUN_2` carries its snapshot from before the graph went: claimed an hour ago under a
    // lease that lapsed at once.
    let past = clock.now() - TimeDelta::hours(1);
    let claim = store
        .claim_run(
            ids::RUN_2,
            ids::BOX,
            Uuid::now_v7(),
            past,
            TimeDelta::zero(),
        )
        .await
        .expect("the claim answers");
    assert!(claim.is_admitted(), "{claim}");
    let mut runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    )
    .with_clock(clock)
    .with_role(Role::Worker);
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    runtime
        .serve_request(
            &backend,
            &sink,
            1,
            RunRequest::Stream {
                item: ids::HTUI_FEAT_3,
            },
            &LiveChats::default(),
        )
        .await;

    for _ in 0..60 {
        runtime.sweep_with(&backend, &sink);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let at: Vec<u64> = sink
        .errors_of(ids::HTUI_FEAT_3)
        .iter()
        .map(Duration::as_secs)
        .collect();
    assert_eq!(at, [0, 5, 15, 35], "4 resumes, not 60");
}

/// MOD-117 M3 R-D2: a stranded run whose components are out of reach (the docker daemon, the
/// keyring) fails its resume at every adoption without ending: the worker resumes it on the
/// back-off's 0, 5, 15 and 35 s, never at every poll, and the run stays `running`.
#[tokio::test(start_paused = true)]
async fn a_run_whose_components_are_unavailable_backs_off_and_stays_running() {
    let clock = Arc::new(TokioClock::new());
    let store = seeded(MemStore::demo().with_clock(Arc::clone(&clock) as Arc<dyn Clock>)).await;
    set_executor(&store, Executor::Worker).await;
    add_db(&store).await;
    let past = clock.now() - TimeDelta::hours(1);
    let run = queued_with(
        &store,
        ids::HTUI_ANA_2,
        past,
        None,
        Some(ids::WORKSPACE_PLATFORM),
    )
    .await;
    let claim = store
        .claim_run(run, ids::BOX, Uuid::now_v7(), past, TimeDelta::zero())
        .await
        .expect("the claim answers");
    assert!(claim.is_admitted(), "{claim}");
    let fake = Arc::new(htui_orch::fake::FakeComponentOps::unavailable(
        "the docker daemon is not reachable",
    ));
    let mut runtime = worker_runtime()
        .with_clock(clock)
        .with_components(Arc::clone(&fake) as Arc<dyn htui_orch::components::ComponentOps>);
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    runtime
        .serve_request(
            &backend,
            &sink,
            1,
            RunRequest::Stream {
                item: ids::HTUI_ANA_2,
            },
            &LiveChats::default(),
        )
        .await;

    for _ in 0..60 {
        runtime.sweep_with(&backend, &sink);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let at: Vec<u64> = sink
        .errors_of(ids::HTUI_ANA_2)
        .iter()
        .map(Duration::as_secs)
        .collect();
    assert_eq!(at, [0, 5, 15, 35], "4 resumes, not 60");
    assert_eq!(fake.calls().len(), 4, "one bring-up per resume");
    assert_eq!(status_of(&store, run).await, RunStatus::Running);
}

/// A transport whose every session panics as it is built: the walk task dies (D158).
#[derive(Debug)]
struct Panics;

impl TransportBuilder for Panics {
    fn build(
        &self,
        _agent: &Agent,
        _on_box: Option<&AgentBox>,
        _caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        panic!("the scripted transport panics as its session is built");
    }
}

/// MOD-41 review R-2 (OQ-6): a resume whose walk panics steps its run's backoff like a resume
/// that fails. The supervisor marks the run dead, so the next sweep gives its lease back and
/// adopts it again; the resume that adoption spawns waits [`BACKOFF_FIRST`], not one sweep.
#[tokio::test(start_paused = true)]
async fn a_run_whose_resume_panics_backs_off() {
    let clock = Arc::new(TokioClock::new());
    let store = seeded(MemStore::demo().with_clock(Arc::clone(&clock) as Arc<dyn Clock>)).await;
    set_executor(&store, Executor::Worker).await;
    let run = stranded(&store, ids::HTUI_ANA_2).await;
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(Panics));
    let mut runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_clock(clock)
    .with_author(Arc::new(OutputAuthor))
    .with_role(Role::Worker);
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    runtime
        .serve_request(
            &backend,
            &sink,
            1,
            RunRequest::Stream {
                item: ids::HTUI_ANA_2,
            },
            &LiveChats::default(),
        )
        .await;

    for _ in 0..20 {
        runtime.sweep_with(&backend, &sink);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let at: Vec<u64> = sink
        .errors_of(ids::HTUI_ANA_2)
        .iter()
        .map(Duration::as_secs)
        .collect();
    assert_eq!(
        at.get(..2),
        Some(&[0, BACKOFF_FIRST.as_secs()][..]),
        "run {run}: the resume after a panic waits {BACKOFF_FIRST:?}, not the next sweep: {at:?}"
    );
}

/// A throwaway directory, removed with everything under it when the case ends.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("htui-worker-case-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&path).expect("a scratch directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A real repository `name` with one commit under `root`, a non-primary repo of the demo
/// project whose checkout on this box is it.
async fn checkout(store: &MemStore, root: &std::path::Path, name: &str) -> RepoId {
    let path = root.join(name);
    std::fs::create_dir_all(&path).expect("the repository directory");
    htui_orch::isolate::git::testkit::repo_with_one_commit(&path);
    let id = RepoId::new();
    store
        .create_repo(NewRepo {
            id,
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project holds no repo of this name");
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: id,
            box_id: ids::BOX,
            local_path: path.to_string_lossy().into_owned(),
            updated_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
        })
        .await
        .expect("both ids name rows");
    id
}

/// Polls until `run` has left `queued`.
async fn claimed(store: &MemStore, run: RunId) {
    tokio::time::timeout(PATIENCE, async {
        while status_of(store, run).await == RunStatus::Queued {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {run} was not claimed within {PATIENCE:?}"));
}

/// MOD-41 review R-1 (blueprint D202): the worker has no `StartRun` to re-read the repo map,
/// so its sweep does, once per sweep while no walk is live. A checkout registered after the
/// isolator was built reaches the next claim: the run scoped to it walks, and is not failed
/// with "no checkout for this repo on this box".
#[tokio::test]
async fn a_worker_sweep_picks_up_a_new_checkout() {
    if let Err(skip) = htui_orch::isolate::git::testkit::usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let alpha = checkout(&store, &scratch.0, "alpha").await;
    let first = queued_over(
        &store,
        ids::HTUI_ANA_2,
        Utc::now() - TimeDelta::minutes(2),
        Some(&[alpha]),
    )
    .await;
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(OneTurn));
    let mut runtime: RunRuntime<Backend, Timed> = RunRuntime::new(factory)
        .with_author(Arc::new(OutputAuthor))
        .with_role(Role::Worker)
        .with_scratch_root(scratch.0.join("trees"));
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();

    runtime.sweep_with(&backend, &sink);
    rests_at(&store, first, RunStatus::AwaitingApproval).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(runtime.isolator_builds(), 1, "built over `alpha` alone");
    store
        .finish_run(first, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the parked run is cancellable");

    let beta = checkout(&store, &scratch.0, "beta").await;
    let second = queued_over(&store, ids::HTUI_CLEAN_1, Utc::now(), Some(&[beta])).await;
    runtime.sweep_with(&backend, &sink);
    claimed(&store, second).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    let row = store.run(second).await.expect("the read").expect("the run");
    assert_eq!(
        row.status,
        RunStatus::AwaitingApproval,
        "the run over the new checkout walks: {:?}",
        row.failure
    );
    assert_eq!(
        runtime.isolator_builds(),
        2,
        "the sweep rebuilt the isolator over `alpha` and `beta`"
    );
}

/// The process's cached parts, read without re-reading the repo map.
async fn parts(
    runtime: &RunRuntime<Backend, Timed>,
    backend: &Backend,
) -> (Arc<dyn Isolator>, Arc<dyn htui_orch::Verifier>) {
    let writer = htui_core::store::WorkerHost::writer(backend).expect("the backend writes");
    let (isolator, verifier, _) = runtime
        .shared
        .singletons(backend, &writer, false)
        .await
        .expect("the parts are built");
    (isolator, verifier)
}

/// MOD-41 review R-1 (blueprint D202, R-39): while a walk of the worker is live, a sweep that
/// finds the repo map moved swaps nothing and claims nothing; the first sweep with no walk
/// live rebuilds the isolator and the verifier, and claims the run over the new checkout.
#[tokio::test]
async fn a_worker_sweep_under_a_live_walk_keeps_its_parts() {
    if let Err(skip) = htui_orch::isolate::git::testkit::usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let alpha = checkout(&store, &scratch.0, "alpha").await;
    let first = queued_over(
        &store,
        ids::HTUI_ANA_2,
        Utc::now() - TimeDelta::minutes(2),
        Some(&[alpha]),
    )
    .await;
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(OneTurn));
    let mut runtime: RunRuntime<Backend, Timed> = RunRuntime::new(factory)
        .with_author(Arc::new(OutputAuthor))
        .with_role(Role::Worker)
        .with_scratch_root(scratch.0.join("trees"));
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    runtime.sweep_with(&backend, &sink);
    rests_at(&store, first, RunStatus::AwaitingApproval).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    store
        .finish_run(first, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the parked run is cancellable");
    let (isolator, verifier) = parts(&runtime, &backend).await;

    let beta = checkout(&store, &scratch.0, "beta").await;
    let second = queued_over(&store, ids::HTUI_CLEAN_1, Utc::now(), Some(&[beta])).await;
    let walk = runtime.shared.walks.child(RunId::new());
    runtime.sweep_with(&backend, &sink);
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(
        status_of(&store, second).await,
        RunStatus::Queued,
        "no claim walks with the stale isolator"
    );
    assert_eq!(
        runtime.isolator_builds(),
        1,
        "nothing is swapped under a live walk"
    );
    let (still, still_verifier) = parts(&runtime, &backend).await;
    assert!(Arc::ptr_eq(&isolator, &still) && Arc::ptr_eq(&verifier, &still_verifier));

    drop(walk);
    runtime.sweep_with(&backend, &sink);
    claimed(&store, second).await;
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(
        status_of(&store, second).await,
        RunStatus::AwaitingApproval,
        "the run over the new checkout walks once the walk rests"
    );
    assert_eq!(
        runtime.isolator_builds(),
        2,
        "the rest's sweep rebuilt the isolator"
    );
    let (_, rebuilt) = parts(&runtime, &backend).await;
    assert!(
        !Arc::ptr_eq(&verifier, &rebuilt),
        "the verifier is rebuilt with the isolator, so the limits are read afresh"
    );
}

/// MOD-76 D4 (R-55): a runtime of `role` with the `acp` driver and a scratch root.
fn limits_runtime(scratch: &Scratch, role: Role) -> RunRuntime<Backend, Timed> {
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(OneTurn));
    RunRuntime::new(factory)
        .with_author(Arc::new(OutputAuthor))
        .with_role(role)
        .with_scratch_root(scratch.0.join("trees"))
}

/// One sweep of `runtime`, settled.
async fn tick(runtime: &mut RunRuntime<Backend, Timed>, backend: &Backend, sink: &Timed) {
    runtime.sweep_with(backend, sink);
    assert!(runtime.settle(PATIENCE).await.is_empty());
}

/// The demo box's `settings.command_limits` set to `value`, which it did not hold.
async fn set_limits(store: &MemStore, value: serde_json::Value) {
    let row = store
        .box_row(ids::BOX)
        .await
        .expect("the read answers")
        .expect("the demo box");
    assert_ne!(
        row.settings.get("command_limits"),
        Some(&value),
        "the limits change"
    );
    assert!(store.set_box_setting(ids::BOX, "command_limits", value));
}

/// MOD-76 D4 (R-55): with no walk live, a change to the box's `command_limits` alone (the
/// repo map unchanged) reaches the worker's next sweep: a new verifier, the same isolator.
#[tokio::test]
async fn a_worker_sweep_applies_a_limits_change_alone() {
    if let Err(skip) = htui_orch::isolate::git::testkit::usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let mut runtime = limits_runtime(&scratch, Role::Worker);
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    tick(&mut runtime, &backend, &sink).await;
    let (isolator, verifier) = parts(&runtime, &backend).await;

    set_limits(&store, json!({ "verify": 2 })).await;
    tick(&mut runtime, &backend, &sink).await;
    let (still, rebuilt) = parts(&runtime, &backend).await;
    assert!(
        !Arc::ptr_eq(&verifier, &rebuilt),
        "the verifier is rebuilt from the new limits"
    );
    assert!(Arc::ptr_eq(&isolator, &still), "the isolator stays");
    assert_eq!(runtime.isolator_builds(), 1, "the repo map did not move");
}

/// MOD-76 D4 (R-55): a sweep that finds the limits unchanged keeps the verifier.
#[tokio::test]
async fn a_worker_sweep_with_the_same_limits_keeps_its_verifier() {
    if let Err(skip) = htui_orch::isolate::git::testkit::usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let mut runtime = limits_runtime(&scratch, Role::Worker);
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    tick(&mut runtime, &backend, &sink).await;
    let (_, verifier) = parts(&runtime, &backend).await;

    tick(&mut runtime, &backend, &sink).await;
    let (_, still) = parts(&runtime, &backend).await;
    assert!(Arc::ptr_eq(&verifier, &still));
    assert_eq!(runtime.isolator_builds(), 1);
}

/// MOD-76 D4 (R-55): while a walk is live, a limits change keeps the cached verifier and
/// refuses nothing (two verifiers would be two `verify` semaphores); the first sweep after
/// the walk rests rebuilds it.
#[tokio::test]
async fn a_limits_change_under_a_live_walk_waits_for_the_rest() {
    if let Err(skip) = htui_orch::isolate::git::testkit::usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let mut runtime = limits_runtime(&scratch, Role::Worker);
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    tick(&mut runtime, &backend, &sink).await;
    let (isolator, verifier) = parts(&runtime, &backend).await;

    let walk = runtime.shared.walks.child(RunId::new());
    set_limits(&store, json!({ "verify": 2 })).await;
    tick(&mut runtime, &backend, &sink).await;
    let writer = htui_core::store::WorkerHost::writer(&backend).expect("the backend writes");
    let (still, kept, _) = runtime
        .shared
        .singletons(&backend, &writer, true)
        .await
        .expect("a limits change under a live walk refuses nothing");
    assert!(
        Arc::ptr_eq(&verifier, &kept),
        "no verifier is swapped under a live walk"
    );
    assert!(Arc::ptr_eq(&isolator, &still));
    assert_eq!(runtime.isolator_builds(), 1);

    drop(walk);
    tick(&mut runtime, &backend, &sink).await;
    let (_, rebuilt) = parts(&runtime, &backend).await;
    assert!(
        !Arc::ptr_eq(&verifier, &rebuilt),
        "the rest's sweep rebuilds the verifier from the new limits"
    );
    assert_eq!(runtime.isolator_builds(), 1);
}

/// MOD-76 D4 (R-55): the TUI, which has no sweep re-read, applies a limits change at its next
/// walking `StartRun`; a call that walks nothing keeps the verifier.
#[tokio::test]
async fn a_walking_start_run_applies_a_limits_change() {
    if let Err(skip) = htui_orch::isolate::git::testkit::usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = seeded(MemStore::demo()).await;
    let runtime = limits_runtime(&scratch, Role::Tui);
    let backend = Backend::memory(store.clone());
    super::Kit::read(&runtime.shared, &backend, true)
        .await
        .expect("the kit reads");
    let (_, verifier) = parts(&runtime, &backend).await;

    set_limits(&store, json!({ "verify": 2 })).await;
    super::Kit::read(&runtime.shared, &backend, false)
        .await
        .expect("the kit reads");
    let (_, cached) = parts(&runtime, &backend).await;
    assert!(
        Arc::ptr_eq(&verifier, &cached),
        "a call that is no walking `StartRun` serves the cached parts"
    );
    super::Kit::read(&runtime.shared, &backend, true)
        .await
        .expect("the kit reads");
    let (_, rebuilt) = parts(&runtime, &backend).await;
    assert!(
        !Arc::ptr_eq(&verifier, &rebuilt),
        "the walking `StartRun` rebuilds the verifier from the new limits"
    );
    assert_eq!(runtime.isolator_builds(), 1);
}

/// MOD-76 B-1 (R-55): a stored value that does not parse is compared as stored, so it
/// builds the verifier once (warned once) and the next sweep keeps it.
#[tokio::test]
async fn a_bad_stored_limits_value_is_parsed_once() {
    if let Err(skip) = htui_orch::isolate::git::testkit::usable_git() {
        println!("{skip}");
        return;
    }
    let scratch = Scratch::new();
    let store = seeded(MemStore::demo()).await;
    set_executor(&store, Executor::Worker).await;
    let mut runtime = limits_runtime(&scratch, Role::Worker);
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    tick(&mut runtime, &backend, &sink).await;
    let (_, verifier) = parts(&runtime, &backend).await;

    set_limits(&store, json!("not a map")).await;
    tick(&mut runtime, &backend, &sink).await;
    let (_, bad) = parts(&runtime, &backend).await;
    assert!(
        !Arc::ptr_eq(&verifier, &bad),
        "the stored value changed, so the verifier is built from it"
    );
    tick(&mut runtime, &backend, &sink).await;
    let (_, still) = parts(&runtime, &backend).await;
    assert!(
        Arc::ptr_eq(&bad, &still),
        "the same stored value is not parsed and built again"
    );
}

/// The runs `shared` keeps a backoff entry for.
fn backed_off(shared: &super::Shared<Timed>) -> std::collections::BTreeSet<RunId> {
    shared
        .backoff
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .copied()
        .collect()
}

/// MOD-41 review R-8: a sweep's prune drops a backoff entry whose due is past by more than
/// the grace (`max(BACKOFF_MAX, 2 x sweep period)`) and whose run no task works on; a fresh
/// entry, one past its due by less than the grace, and a stale one whose run is live, stay.
#[tokio::test(start_paused = true)]
async fn prune_drops_a_stale_backoff_entry() {
    let runtime = worker_runtime().with_sweep_every(Duration::from_secs(1));
    let shared = &runtime.shared;
    let (stale, within, live, fresh) = (RunId::new(), RunId::new(), RunId::new(), RunId::new());
    shared.step_backoff(stale);
    shared.step_backoff(live);
    let walk = shared.walks.child(live);
    tokio::time::advance(Duration::from_secs(2)).await;
    // Past its due by `BACKOFF_MAX - 1s` when the prune runs: inside the grace.
    shared.step_backoff(within);
    tokio::time::advance(BACKOFF_FIRST + BACKOFF_MAX - Duration::from_secs(1)).await;
    shared.step_backoff(fresh);

    shared.prune();
    assert_eq!(
        backed_off(shared),
        [within, live, fresh].into_iter().collect(),
        "only the entry past its due by more than the grace, of a run no task works on, goes"
    );
    drop(walk);
}

/// MOD-41 review R-8: when twice the sweep period exceeds [`BACKOFF_MAX`], that is the grace,
/// so a run still failing keeps its delay across a slow sweep.
#[tokio::test(start_paused = true)]
async fn a_slow_sweep_widens_the_backoff_grace() {
    let every = BACKOFF_MAX;
    let runtime = worker_runtime().with_sweep_every(every);
    let shared = &runtime.shared;
    let (stale, within) = (RunId::new(), RunId::new());
    shared.step_backoff(stale);
    tokio::time::advance(Duration::from_secs(2)).await;
    shared.step_backoff(within);
    // `stale` is past its due by `2 x every + 1s`, `within` by `2 x every - 1s`: both beyond
    // `BACKOFF_MAX`.
    tokio::time::advance(every * 2 + BACKOFF_FIRST - Duration::from_secs(1)).await;

    shared.prune();
    assert_eq!(
        backed_off(shared),
        [within].into_iter().collect(),
        "the grace is twice the sweep period, not {BACKOFF_MAX:?}"
    );
}

/// MOD-10 M3 T5 (blueprint §D.5): the worker's `Kit` owns the walk's `RunSecrets`, lent to
/// the engine as its scrubber and its secrets (D11), over the runtime's source (D15).
mod run_secrets {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use chrono::{TimeDelta, Utc};
    use htui_agent::conformance::{Script, ScriptEvent};
    use htui_agent::driver::{AgentDriver, DriverCaps};
    use htui_agent::error::DriverError;
    use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk};
    use htui_agent::fake::{FakeDriver, SpecSlot};
    use htui_agent::registry::{DriverFactory, TransportBuilder};
    use htui_core::fixtures::{demo_data, ids};
    use htui_core::model::{Agent, AgentBox, Executor, ItemPatch, Run, RunStatus, RunStep};
    use htui_core::scrub::MinimalScrubber;
    use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
    use htui_core::secret::{INFISICAL, NO_SECRET_SOURCE, SecretError, SecretSource};
    use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
    use htui_orch::fake::{FakeIsolator, FakeVerifier};
    use htui_orch::{Isolator, ShellVerifier, SystemClock, Verifier};
    use htui_store::Backend;

    use super::{
        OutputAuthor, PATIENCE, Role, RunRuntime, Scratch, Timed, queued, seeded,
        seeded_with_primary, set_executor,
    };

    const SCOPE: &str = r#"{"project_id":"p1","environment":"dev","path":"/"}"#;
    /// Long and not pattern-shaped, so a refusal can never stand in for a mask.
    const VALUE: &str = "zq7-resolved-value-0123456789";
    /// A key no environment of this process holds, so its absence from a printed environment
    /// is the injection's absence.
    const KEY: &str = "MOD10_T5_RESOLVED";

    /// Every session of the scripted row: one assistant chunk of `text`, then `done`; the
    /// spec each `start` was handed lands in `slot`.
    #[derive(Debug)]
    struct Echoes {
        text: String,
        slot: SpecSlot,
    }

    impl TransportBuilder for Echoes {
        fn build(
            &self,
            agent: &Agent,
            _on_box: Option<&AgentBox>,
            caps: DriverCaps,
        ) -> Result<Box<dyn AgentDriver>, DriverError> {
            let turn = Script::one_turn(vec![
                ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
                    text: self.text.clone(),
                    message_id: None,
                })),
                ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                    stop_reason: StopReason::EndTurn,
                })),
            ]);
            Ok(Box::new(
                FakeDriver::new(agent.name.clone(), caps, turn).with_spec_slot(self.slot.clone()),
            ))
        }
    }

    /// A worker-role runtime over `isolator` and `verifier` whose agent echoes `text`.
    fn runtime_over(
        text: &str,
        slot: &SpecSlot,
        isolator: Arc<dyn Isolator>,
        verifier: Arc<dyn Verifier>,
    ) -> RunRuntime<Backend, Timed> {
        let mut factory = DriverFactory::new();
        factory.register(
            "acp",
            Box::new(Echoes {
                text: text.to_owned(),
                slot: slot.clone(),
            }),
        );
        RunRuntime::with_parts(isolator, verifier, factory)
            .with_author(Arc::new(OutputAuthor))
            .with_role(Role::Worker)
    }

    /// [`runtime_over`] the fake isolator and verifier.
    fn echoing(text: &str, slot: &SpecSlot) -> RunRuntime<Backend, Timed> {
        runtime_over(
            text,
            slot,
            Arc::new(FakeIsolator::new()),
            Arc::new(FakeVerifier::new()),
        )
    }

    /// A source over a provider resolving `pairs`, both kept for their counters.
    fn source(pairs: &[(&str, &str)]) -> (Arc<FakeSecretProvider>, Arc<FakeSecretSource>) {
        let provider = Arc::new(FakeSecretProvider::resolving(pairs));
        let source = Arc::new(FakeSecretSource::new(
            Arc::clone(&provider) as Arc<dyn htui_core::secret::SecretProvider>
        ));
        (provider, source)
    }

    fn dyn_source(source: &Arc<FakeSecretSource>) -> Arc<dyn SecretSource> {
        Arc::clone(source) as Arc<dyn SecretSource>
    }

    /// `store`, already [`seeded`], on a `worker` box; `provider` gives the demo project an
    /// Infisical scope.
    async fn on_a_worker_box(store: MemStore, provider: bool) -> MemStore {
        set_executor(&store, Executor::Worker).await;
        if provider {
            store.set_project_secret_columns(ids::PROJECT_HTUI, Some(INFISICAL), Some(SCOPE));
        }
        store
    }

    /// One sweep that claims a fresh queued run of `ANA-2` and walks it; every task settled.
    async fn walked(runtime: &mut RunRuntime<Backend, Timed>, store: &MemStore) -> Run {
        let run = queued(store, ids::HTUI_ANA_2, Utc::now()).await;
        runtime.sweep_with(&Backend::memory(store.clone()), &Timed::new());
        assert!(runtime.settle(PATIENCE).await.is_empty());
        store.run(run).await.expect("the read").expect("the run")
    }

    /// The run's first step.
    async fn first_step(store: &MemStore, run: &Run) -> RunStep {
        store
            .run_steps(run.id)
            .await
            .expect("the read")
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("the run walked a step: {:?}", run.failure))
    }

    /// The env the session was handed.
    fn env_of(slot: &SpecSlot) -> BTreeMap<String, String> {
        slot.get().expect("the session started").env
    }

    /// MOD-10 D15: a runtime built `with_secret_source` hands it to every walk's
    /// `RunSecrets`: the claimed run's session gets the resolved map.
    #[tokio::test]
    async fn with_secret_source_reaches_the_engine() {
        let store = on_a_worker_box(seeded(MemStore::demo()).await, true).await;
        let (provider, source) = source(&[("API_KEY", VALUE)]);
        let slot = SpecSlot::default();
        let mut runtime = echoing("hello", &slot).with_secret_source(dyn_source(&source));

        let run = walked(&mut runtime, &store).await;

        assert_eq!(run.status, RunStatus::AwaitingApproval, "{:?}", run.failure);
        assert_eq!(
            env_of(&slot),
            BTreeMap::from([("API_KEY".to_owned(), VALUE.to_owned())])
        );
        assert_eq!((source.calls(), provider.resolves()), (1, 1));
    }

    /// MOD-61 (blueprint §D.5): a walked step whose agent echoes a resolved value, whose
    /// primary repo is named with it (the trim record) and whose item body holds it (the
    /// prompt) stores it only as `[REDACTED]`, read back from the store.
    #[tokio::test]
    async fn mod61_a_walked_step_stores_a_resolved_value_only_redacted() {
        let store = seeded_with_primary(MemStore::demo(), VALUE).await;
        let store = on_a_worker_box(store, true).await;
        let row = store
            .item(ids::HTUI_ANA_2)
            .await
            .expect("the read")
            .expect("the item");
        store
            .update_item(
                ids::HTUI_ANA_2,
                row.version,
                ItemPatch {
                    body: Some(format!("the token is {VALUE}, keep it")),
                    author_id: row.created_by,
                    reason: "a test's edit".to_owned(),
                    ..ItemPatch::default()
                },
            )
            .await
            .expect("the item's version is current");
        let (_, source) = source(&[("API_KEY", VALUE)]);
        let slot = SpecSlot::default();
        let mut runtime = echoing(&format!("the key is {VALUE}, see"), &slot)
            .with_secret_source(dyn_source(&source));

        let run = walked(&mut runtime, &store).await;

        assert_eq!(run.status, RunStatus::AwaitingApproval, "{:?}", run.failure);
        assert_eq!(
            env_of(&slot).get("API_KEY").map(String::as_str),
            Some(VALUE),
            "the session got the value, so the masks below are not vacuous"
        );
        let step = first_step(&store, &run).await;
        let trim = step
            .trim_record
            .as_ref()
            .expect("the step recorded its trim record")
            .to_string();
        assert!(!trim.contains(VALUE), "{trim}");
        assert!(
            trim.contains("[REDACTED]"),
            "the repo slug was masked: {trim}"
        );
        let events = store
            .step_events(step.id)
            .await
            .expect("the read")
            .expect("the step recorded its session");
        let rows: Vec<String> = events
            .iter()
            .map(|event| event.payload.to_string())
            .collect();
        assert!(rows.iter().all(|row| !row.contains(VALUE)), "{rows:?}");
        let prompt = events
            .iter()
            .find(|event| event.seq == 0)
            .expect("seq 0 is the prompt")
            .payload
            .to_string();
        assert!(
            prompt.contains("the token is [REDACTED], keep it"),
            "{prompt}"
        );
        assert!(
            rows.iter()
                .any(|row| row.contains("the key is [REDACTED], see")),
            "the echo was recorded masked: {rows:?}"
        );
    }

    /// MOD-62 (D19): the step's verify command prints its environment through the real
    /// `ShellVerifier`; the stored `command_run.output` shows the environment and neither the
    /// resolved value nor its key, while the agent's session did hold both.
    #[tokio::test]
    async fn mod62_a_verify_command_printing_its_environment_shows_no_resolved_value() {
        let scratch = Scratch::new();
        let mut data = demo_data();
        // Names only, plus whether the one variable is set: a bare `env` or `set` prints every
        // value of the test process, and a pattern-shaped one there (an exported
        // `ANTHROPIC_API_KEY`) makes the verifier withhold the whole output. R1 L6: `awk`'s
        // `ENVIRON` keys, not `env | cut`, which prints the continuation lines of a
        // multi-line value. On Windows the `for /f` options are caret-escaped rather than
        // quoted: Rust passes a `"` to `cmd /C` as `\"`, which cmd does not unescape.
        let print_env = if cfg!(windows) {
            format!(
                "(for /f delims^=^= %v in ('set') do @echo %v) & \
                     (if defined {KEY} (echo resolved=set) else (echo resolved=unset))"
            )
        } else {
            format!("awk 'BEGIN{{for(k in ENVIRON) print k}}'; echo \"resolved=${{{KEY}-unset}}\"")
        };
        for phase in &mut data.phases {
            phase.verify_command = Some(print_env.clone());
        }
        let store = on_a_worker_box(seeded(MemStore::from_demo(data)).await, true).await;
        // The fake roots each tree at `<root>/<repo id>` and creates nothing: the verify
        // command runs in the primary's, so it must exist.
        for repo in store.repos(ids::PROJECT_HTUI).await.expect("the read") {
            std::fs::create_dir_all(scratch.0.join(repo.id.to_string()))
                .expect("the primary tree's directory");
        }
        let isolator = FakeIsolator::new();
        isolator.root_trees_at(&scratch.0);
        let verifier = ShellVerifier::new(
            &BTreeMap::new(),
            Arc::new(MinimalScrubber::new(std::iter::empty::<String>())),
            Arc::new(SystemClock),
        );
        let (_, source) = source(&[(KEY, VALUE)]);
        let slot = SpecSlot::default();
        let mut runtime = runtime_over("done", &slot, Arc::new(isolator), Arc::new(verifier))
            .with_secret_source(dyn_source(&source));

        let run = walked(&mut runtime, &store).await;

        assert_eq!(
            env_of(&slot).get(KEY).map(String::as_str),
            Some(VALUE),
            "the agent's session held the value, so the test is not vacuous"
        );
        let step = first_step(&store, &run).await;
        let rows = store.command_runs(step.id).await.expect("the read");
        assert_eq!(rows.len(), 1, "one verify run: {rows:?}");
        let output = rows[0].output.clone().unwrap_or_default();
        assert!(
            output.contains("PATH"),
            "the command printed the environment: {output}"
        );
        assert!(!output.contains(VALUE), "{output}");
        assert!(
            output.contains("resolved=unset"),
            "the verify child does not inherit the resolved key: {output}"
        );
        assert!(
            !output.contains(KEY),
            "the verifier's child never received the resolved map: {output}"
        );
    }

    /// MOD-10 D12: a runtime without a source walks a provider-less project as before: to
    /// its gate, with an empty env. One with a source never touches it for that project.
    #[tokio::test]
    async fn a_runtime_without_a_source_walks_a_provider_less_project_as_before() {
        let store = on_a_worker_box(seeded(MemStore::demo()).await, false).await;
        let slot = SpecSlot::default();
        let mut runtime = echoing("hello", &slot);

        let run = walked(&mut runtime, &store).await;

        assert_eq!(run.status, RunStatus::AwaitingApproval, "{:?}", run.failure);
        assert!(env_of(&slot).is_empty());

        let store = on_a_worker_box(seeded(MemStore::demo()).await, false).await;
        let (provider, source) = source(&[("API_KEY", VALUE)]);
        let slot = SpecSlot::default();
        let mut runtime = echoing("hello", &slot).with_secret_source(dyn_source(&source));

        let run = walked(&mut runtime, &store).await;

        assert_eq!(run.status, RunStatus::AwaitingApproval, "{:?}", run.failure);
        assert!(env_of(&slot).is_empty());
        assert_eq!((source.calls(), provider.resolves()), (0, 0));
    }

    /// MOD-10 D13: a provider project in a runtime with no source fails the run with the
    /// refusal before any agent starts.
    #[tokio::test]
    async fn a_provider_project_without_a_source_fails_secrets_refused() {
        let store = on_a_worker_box(seeded(MemStore::demo()).await, true).await;
        let slot = SpecSlot::default();
        let mut runtime = echoing("hello", &slot);

        let run = walked(&mut runtime, &store).await;

        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(
            run.failure,
            Some(SecretError::Config(NO_SECRET_SOURCE.to_owned()).refusal())
        );
        assert!(slot.get().is_none(), "no session started");
    }

    /// R-SEC-2: the agent's env holds the resolved keys and nothing else: no htui variable,
    /// no DSN, no Qdrant or Infisical setting.
    #[tokio::test]
    async fn r_sec_2_the_agent_env_holds_only_resolved_keys() {
        let store = on_a_worker_box(seeded(MemStore::demo()).await, true).await;
        let pairs = [
            ("API_KEY", VALUE),
            ("OTHER_TOKEN", "zq7-other-value-9876543210"),
        ];
        let (_, source) = source(&pairs);
        let slot = SpecSlot::default();
        let mut runtime = echoing("hello", &slot).with_secret_source(dyn_source(&source));

        let run = walked(&mut runtime, &store).await;

        assert_eq!(run.status, RunStatus::AwaitingApproval, "{:?}", run.failure);
        let env = env_of(&slot);
        let keys: BTreeSet<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(keys, pairs.iter().map(|(key, _)| *key).collect());
        for key in keys {
            assert!(!key.starts_with("HTUI_"), "{key}");
            assert!(
                !["DATABASE_URL", "HTUI_TEST_DATABASE_URL"].contains(&key),
                "{key}"
            );
            assert!(
                !key.contains("QDRANT") && !key.contains("INFISICAL"),
                "{key}"
            );
        }
    }

    /// MOD-10 D14: each task's `Kit` is its walk's `RunSecrets`, so two claimed runs resolve
    /// twice.
    #[tokio::test]
    async fn each_task_resolves_in_its_own_kit() {
        let store = on_a_worker_box(seeded(MemStore::demo()).await, true).await;
        let (provider, source) = source(&[("API_KEY", VALUE)]);
        let slot = SpecSlot::default();
        let mut runtime = echoing("hello", &slot).with_secret_source(dyn_source(&source));
        let earlier = queued(&store, ids::HTUI_ANA_2, Utc::now() - TimeDelta::minutes(2)).await;
        let later = queued(
            &store,
            ids::HTUI_CLEAN_1,
            Utc::now() - TimeDelta::minutes(1),
        )
        .await;
        let backend = Backend::memory(store.clone());
        let sink = Timed::new();

        runtime.sweep_with(&backend, &sink);
        assert!(runtime.settle(PATIENCE).await.is_empty());
        let row = store
            .run(earlier)
            .await
            .expect("the read")
            .expect("the run");
        assert_eq!(row.status, RunStatus::AwaitingApproval, "{:?}", row.failure);
        store
            .finish_run(earlier, RunStatus::Cancelled, None, Utc::now())
            .await
            .expect("the parked run is cancellable");
        runtime.sweep_with(&backend, &sink);
        assert!(runtime.settle(PATIENCE).await.is_empty());
        let row = store.run(later).await.expect("the read").expect("the run");
        assert_eq!(row.status, RunStatus::AwaitingApproval, "{:?}", row.failure);

        assert_eq!((source.calls(), provider.resolves()), (2, 2));
    }
}

/// MOD-138 M3 T3: [`HoldImplement`]'s gate, released by the case.
type Release = tokio::sync::watch::Receiver<bool>;

/// One turn, then `done`, for every session; the session of FEAT-3's `implement` step is
/// held at its start until the case releases it, after signalling `reached`.
#[derive(Debug)]
struct HoldImplement {
    store: MemStore,
    reached: Arc<tokio::sync::Notify>,
    release: Release,
}

impl TransportBuilder for HoldImplement {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        let done = Script::one_turn(vec![ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }))]);
        Ok(Box::new(HeldDriver {
            inner: FakeDriver::new(agent.name.clone(), caps, done),
            store: self.store.clone(),
            reached: Arc::clone(&self.reached),
            release: self.release.clone(),
        }))
    }
}

/// [`HoldImplement`]'s driver.
#[derive(Debug)]
struct HeldDriver {
    inner: FakeDriver,
    store: MemStore,
    reached: Arc<tokio::sync::Notify>,
    release: Release,
}

impl HeldDriver {
    /// Whether `cwd` is the tree of an `implement` step: the fake isolator roots each step's
    /// tree at `<root>/<run>/<step>`.
    async fn implements(&self, cwd: &std::path::Path) -> bool {
        let Some(leaf) = cwd.file_name().and_then(|leaf| leaf.to_str()) else {
            return false;
        };
        for run in self
            .store
            .runs(ids::HTUI_FEAT_3)
            .await
            .expect("the read answers")
        {
            let steps = self
                .store
                .run_steps(run.id)
                .await
                .expect("the read answers");
            if steps
                .iter()
                .any(|step| step.id.to_string() == leaf && step.phase_name == "implement")
            {
                return true;
            }
        }
        false
    }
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
        spec: htui_agent::driver::SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn htui_agent::driver::AgentSession>> {
        Box::pin(async move {
            if self.implements(&spec.cwd).await {
                self.reached.notify_one();
                let mut release = self.release.clone();
                let _ = release.wait_for(|released| *released).await;
            }
            self.inner.start(spec, prompt).await
        })
    }
}

/// FEAT-3 as the diamond `prd → {plan, implement} → review`, every input cleared, `plan`
/// gated `always` and every other phase `never`.
async fn feat_3_diamond_gated_at_plan(store: &MemStore) {
    let graph = store
        .resolve_graph(ids::HTUI_FEAT_3)
        .await
        .expect("the read answers")
        .expect("the item resolves to a graph")
        .graph
        .id;
    let mut body = store
        .graph_body(graph)
        .await
        .expect("the read answers")
        .expect("the graph is there");
    for node in &mut body.nodes {
        node.phase.input_kinds.clear();
        node.phase.gate = if node.phase.name == "plan" {
            Gate::Always
        } else {
            Gate::Never
        };
    }
    let id = |name: &str| {
        body.nodes
            .iter()
            .find(|node| node.phase.name == name)
            .map(|node| node.phase.id)
            .unwrap_or_else(|| panic!("FEAT-3 has a `{name}` phase"))
    };
    body.edges = [
        ("prd", "plan"),
        ("prd", "implement"),
        ("plan", "review"),
        ("implement", "review"),
    ]
    .iter()
    .map(|(from, to)| StepGraphEdge {
        id: EdgeId::new(),
        graph_id: graph,
        from: id(from),
        to: id(to),
        kind: EdgeKind::Next,
        predicate: None,
        loop_limit: None,
    })
    .collect();
    let outcome = store
        .replace_graph(graph, body.graph.revision, body)
        .await
        .expect("the store takes the diamond");
    assert!(
        matches!(outcome, htui_core::store::CasOutcome::Applied(_)),
        "{outcome:?}"
    );
}

/// A sink that keeps every reply, for a case that reads a command's answer.
#[derive(Debug, Clone, Default)]
struct Kept(Arc<StdMutex<Vec<RunReply>>>);

impl ReplySink for Kept {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, _to: &u64, reply: RunReply) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(reply);
    }
}

/// MOD-43 M1 (P9), as `htui`'s `on_a_worker_box_start_run_only_queues`: a TUI's `StartRun`
/// picked for another machine answers `Started` at `queued`, takes no lease, and neither the
/// start nor this runtime's next sweep claims or walks it: the run is that machine's.
#[tokio::test]
async fn a_start_run_on_another_box_only_queues_it() {
    start_run_on_another_box(false).await;
}

/// MOD-43 M1 R1b (finding 3): the same start with every read of the run failing still answers
/// `queued` and puts nothing on this runtime's claim-retry queue: "queued for another box"
/// comes from what the start enqueued, not from a read after it.
#[tokio::test]
async fn a_start_run_on_another_box_needs_no_run_read() {
    start_run_on_another_box(true).await;
}

/// `StartRun` picked for a second machine, with [`MemFault::Run`] on through the start when
/// `fail_run_read`.
///
/// [`MemFault::Run`]: htui_core::store::mem::MemFault::Run
async fn start_run_on_another_box(fail_run_read: bool) {
    let mut data = demo_data();
    let second = htui_core::model::BoxId::new();
    let mut row = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    row.id = second;
    row.hostname = "SECOND".to_owned();
    data.boxes.push(row);
    let store = seeded(MemStore::from_demo(data)).await;
    let primary = store
        .repos(ids::PROJECT_HTUI)
        .await
        .expect("the read answers")
        .into_iter()
        .find(|repo| repo.is_primary)
        .expect("seeded adds a primary repo");
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: primary.id,
            box_id: second,
            local_path: "/src/htui".to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect("both rows exist");
    let scripted = store
        .agents()
        .await
        .expect("the read answers")
        .into_iter()
        .find(|summary| summary.agent.enabled)
        .expect("seeded enables one agent")
        .agent
        .id;
    store
        .upsert_agent_box(&AgentBox {
            agent_id: scripted,
            box_id: second,
            enabled: true,
            version: Some("0.0.0-fake".to_owned()),
            path: None,
            probed_at: Some(demo_at(0, 0)),
            quota: None,
            quota_at: None,
            updated_at: demo_at(0, 0),
            probe: Some(json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("the agent_box row lands");
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(OneTurn));
    let mut runtime: RunRuntime<Backend, Kept> = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_author(Arc::new(OutputAuthor));
    let backend = Backend::memory(store.clone());
    let sink = Kept::default();

    store.set_fault(htui_core::store::mem::MemFault::Run, fail_run_read);
    runtime
        .serve_request(
            &backend,
            &sink,
            1,
            RunRequest::Orch(crate::OrchRequest::Command(htui_orch::Command::StartRun {
                item: ids::HTUI_FEAT_3,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace: None,
                on: Some(second),
            })),
            &LiveChats::default(),
        )
        .await;
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    store.set_fault(htui_core::store::mem::MemFault::Run, false);
    assert!(
        runtime
            .shared
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty(),
        "nothing waits on this runtime's claim retry"
    );
    let answers: Vec<_> = sink
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter_map(|reply| match reply {
            RunReply::Orch(crate::OrchReply::Done(outcome)) => Some((**outcome).clone()),
            RunReply::Failed { message, .. } => panic!("the start was refused: {message}"),
            _ => None,
        })
        .collect();
    let [htui_orch::CommandOutcome::Started { run, rest }] = answers.as_slice() else {
        panic!("one `Started` answer: {answers:?}");
    };
    assert_eq!(
        (rest.run, rest.position, rest.failure.clone()),
        (RunStatus::Queued, None, None)
    );
    let run = *run;

    runtime.sweep_with(&backend, &sink);
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");
    let row = store
        .run(run)
        .await
        .expect("the read answers")
        .expect("the run");
    assert_eq!(
        (row.status, row.lease_box_id, row.lease_expires_at),
        (RunStatus::Queued, None, None),
        "SECOND claims it, not this TUI"
    );
    assert_eq!(row.driver(), second);
    assert!(
        store
            .run_steps(run)
            .await
            .expect("the read answers")
            .is_empty(),
        "nothing walked"
    );
}

/// MOD-138 M3 D3 (V13, V14): an `AnswerGate` sent while a walk drains waits on the run's
/// lock, announced by one `Waiting` frame, and lands once the walk ended. On the diamond,
/// `plan` parks at its gate while `implement`'s session is held; the walk drains on it, the
/// answer to `plan` waits, and when `implement` is released the walk rests, the answer takes
/// the lock, approves `plan` and walks the run to `done`. No second walk ever ran beside the
/// first.
#[tokio::test]
async fn an_answer_sent_while_a_walk_drains_waits_then_lands() {
    let store = seeded(MemStore::demo()).await;
    feat_3_diamond_gated_at_plan(&store).await;
    let reached = Arc::new(tokio::sync::Notify::new());
    let (release, released) = tokio::sync::watch::channel(false);
    let mut factory = DriverFactory::new();
    factory.register(
        "acp",
        Box::new(HoldImplement {
            store: store.clone(),
            reached: Arc::clone(&reached),
            release: released,
        }),
    );
    let mut runtime: RunRuntime<Backend, Timed> = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_author(Arc::new(OutputAuthor));
    let backend = Backend::memory(store.clone());
    let sink = Timed::new();
    let live = LiveChats::default();
    runtime
        .serve_request(
            &backend,
            &sink,
            1,
            RunRequest::Stream {
                item: ids::HTUI_FEAT_3,
            },
            &live,
        )
        .await;

    runtime
        .serve_request(
            &backend,
            &sink,
            2,
            RunRequest::Orch(crate::OrchRequest::Command(htui_orch::Command::StartRun {
                item: ids::HTUI_FEAT_3,
                mode: RunMode::Manual,
                repo_scope: None,
                workspace: None,
                on: None,
            })),
            &live,
        )
        .await;
    tokio::time::timeout(PATIENCE, reached.notified())
        .await
        .expect("`implement`'s session starts and is held");
    let (run, plan) = tokio::time::timeout(PATIENCE, async {
        loop {
            for row in store
                .runs(ids::HTUI_FEAT_3)
                .await
                .expect("the read answers")
            {
                let steps = store.run_steps(row.id).await.expect("the read answers");
                if let Some(plan) = steps.iter().find(|step| {
                    step.phase_name == "plan" && step.status == StepStatus::AwaitingApproval
                }) {
                    return (row.id, plan.id);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("`plan` parks while `implement` is held: the walk drains");
    assert_eq!(status_of(&store, run).await, RunStatus::AwaitingApproval);

    runtime
        .serve_request(
            &backend,
            &sink,
            3,
            RunRequest::Orch(crate::OrchRequest::Command(
                htui_orch::Command::AnswerGate {
                    run,
                    step: plan,
                    answer: htui_orch::GateAnswer::Approved,
                },
            )),
            &live,
        )
        .await;
    let waiting = || {
        sink.frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, frame)| frame.run == Some(run) && matches!(frame.kind, FrameKind::Waiting))
            .count()
    };
    tokio::time::timeout(PATIENCE, async {
        while waiting() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the answer announces its wait on the draining walk");
    let plan_status = || async {
        store
            .run_steps(run)
            .await
            .expect("the read answers")
            .iter()
            .find(|step| step.id == plan)
            .map(|step| step.status)
    };
    assert_eq!(
        plan_status().await,
        Some(StepStatus::AwaitingApproval),
        "the answer waits for the drain"
    );

    release.send_replace(true);
    assert!(runtime.settle(PATIENCE).await.is_empty());
    rests_at(&store, run, RunStatus::Done).await;
    assert_eq!(
        plan_status().await,
        Some(StepStatus::Done),
        "the answer landed"
    );
    assert_eq!(waiting(), 1, "one `Waiting` frame for the queued answer");
}
