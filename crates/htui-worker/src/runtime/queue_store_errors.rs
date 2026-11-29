//! The `queue_store_errors` module of `runtime`.
#![cfg(test)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{
    AgentBox, AgentSummary, BatchId, BoundCommand, BoundEnvPreset, BoundMcp, BoundSkill, BoxId,
    BoxInfo, BoxProfile, BoxRow, DocumentHead, Item, ItemId, ItemSummary, PhaseAgent, PhaseId,
    ProjectId, PromptTemplate, QueueBatch, QueueEntry, RepoBoxPath, ResolveScope, ResolvedGraph,
    Run, RunId, RunStep, RunSummary, Scope, Status, UserId, WorkspaceSummary,
};
use htui_core::store::{MemStore, ReadStore as _, Result, StoreError, WorkerHost};
use htui_store::Backend;
use serde_json::{Value, json};

use super::{RunRuntime, Shared, TaskCtx, admit};
use crate::{ReplySink, RunReply};

/// A sink nothing is sent to that the test reads.
#[derive(Debug, Clone, Copy)]
struct Quiet;

impl ReplySink for Quiet {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, _: &u64, _: RunReply) {}
}

/// An item and the instant it is queued at, by [`Failing::queue_before_close`].
type LateEntry = (ItemId, DateTime<Utc>);

/// `Backend::memory`, but the call named in `fail` answers an error. Each failing call
/// records its name and whether a streak stood when it was made.
#[derive(Clone)]
struct Failing {
    inner: Backend,
    fail: Arc<StdMutex<Option<&'static str>>>,
    /// Review R1 L3: `project_settings` answers `Ok(None)`, as for a project deleted between
    /// the entry read and the cap read.
    no_project: Arc<AtomicBool>,
    /// Review R1 L2: an item queued (at that instant) just before `close_drained_batch`
    /// runs, as by a `queue_item` that commits between `admit`'s entry read and its close.
    queue_before_close: Arc<StdMutex<Option<LateEntry>>>,
    seen: Arc<StdMutex<Vec<(&'static str, bool)>>>,
    agents_reads: Arc<AtomicUsize>,
    shared: Arc<OnceLock<Arc<Shared<Quiet>>>>,
}

impl Failing {
    fn fail(&self, call: Option<&'static str>) {
        *self.fail.lock().unwrap_or_else(PoisonError::into_inner) = call;
    }

    fn seen(&self) -> Vec<(&'static str, bool)> {
        std::mem::take(&mut *self.seen.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn check(&self, call: &'static str) -> Result<()> {
        if *self.fail.lock().unwrap_or_else(PoisonError::into_inner) != Some(call) {
            return Ok(());
        }
        let streak = self
            .shared
            .get()
            .is_some_and(|shared| shared.queue_failing.load(Ordering::SeqCst));
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((call, streak));
        Err(StoreError::ReadOnly("a failing test store"))
    }
}

impl WorkerHost for Failing {
    type Store = <Backend as WorkerHost>::Store;

    fn writer(&self) -> Option<Self::Store> {
        WorkerHost::writer(&self.inner)
    }
    async fn box_info(&self) -> Result<Option<BoxInfo>> {
        WorkerHost::box_info(&self.inner).await
    }
    async fn this_user(&self) -> Result<UserId> {
        WorkerHost::this_user(&self.inner).await
    }
    async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        self.check("app_settings")?;
        WorkerHost::app_settings(&self.inner).await
    }
    async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        WorkerHost::box_profile(&self.inner, id).await
    }
    async fn agents(&self) -> Result<Vec<AgentSummary>> {
        self.agents_reads.fetch_add(1, Ordering::SeqCst);
        WorkerHost::agents(&self.inner).await
    }
    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        WorkerHost::box_row(&self.inner, id).await
    }
    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        WorkerHost::repo_paths(&self.inner, box_id).await
    }
    async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        WorkerHost::workspaces(&self.inner).await
    }
    async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        WorkerHost::active_runs_on_box(&self.inner, box_id).await
    }
    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        WorkerHost::item(&self.inner, id).await
    }
    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        WorkerHost::documents(&self.inner, id).await
    }
    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        WorkerHost::runs(&self.inner, id).await
    }
    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        WorkerHost::run(&self.inner, id).await
    }
    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        WorkerHost::run_steps(&self.inner, run).await
    }
    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        WorkerHost::resolve_graph(&self.inner, item).await
    }

    async fn resolve_graph_by_id(
        &self,
        graph: htui_core::model::StepGraphId,
    ) -> Result<Option<ResolvedGraph>> {
        WorkerHost::resolve_graph_by_id(&self.inner, graph).await
    }
    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        WorkerHost::phase_agents(&self.inner, phase).await
    }
    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        WorkerHost::prompt_template(&self.inner, project, name, version).await
    }
    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        WorkerHost::agent_boxes(&self.inner, box_id).await
    }
    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        WorkerHost::bound_skills(&self.inner, scope).await
    }
    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        WorkerHost::bound_mcp_servers(&self.inner, scope).await
    }
    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        WorkerHost::bound_commands(&self.inner, scope).await
    }
    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        WorkerHost::bound_env_presets(&self.inner, scope).await
    }
    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        WorkerHost::missing_tags(&self.inner, item, box_id).await
    }
    async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        self.check("queued_runs_on_box")?;
        WorkerHost::queued_runs_on_box(&self.inner, box_id).await
    }
    async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        self.check("ready_items")?;
        WorkerHost::ready_items(&self.inner, scope, box_id).await
    }
    async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        self.check("running_runs_on_box")?;
        WorkerHost::running_runs_on_box(&self.inner, box_id).await
    }
    async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        self.check("queue_entries")?;
        WorkerHost::queue_entries(&self.inner, box_id).await
    }
    async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        self.check("open_batch_of")?;
        WorkerHost::open_batch_of(&self.inner, box_id).await
    }
    async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        self.check("batch_cancelled_items")?;
        WorkerHost::batch_cancelled_items(&self.inner, batch).await
    }
    async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        self.check("prune_finished_entries")?;
        WorkerHost::prune_finished_entries(&self.inner, box_id).await
    }
    async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        self.check("close_drained_batch")?;
        let late = self
            .queue_before_close
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((item, queued_at)) = late {
            self.inner
                .queue_item(item, ids::BOX, None, ids::USER, queued_at)
                .await?;
        }
        WorkerHost::close_drained_batch(&self.inner, batch, seen, at).await
    }
    async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        self.check("batch_spend")?;
        WorkerHost::batch_spend(&self.inner, batch).await
    }
    async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        self.check("project_settings")?;
        if self.no_project.load(Ordering::SeqCst) {
            return Ok(None);
        }
        WorkerHost::project_settings(&self.inner, project).await
    }
}

/// A runtime over `store` and a sweep's context over it, through [`Failing`].
fn sweep_over(store: MemStore) -> (RunRuntime<Failing, Quiet>, Failing, TaskCtx<Failing, Quiet>) {
    let runtime = RunRuntime::new(DriverFactory::new());
    let host = Failing {
        inner: Backend::memory(store),
        fail: Arc::default(),
        no_project: Arc::default(),
        queue_before_close: Arc::default(),
        seen: Arc::default(),
        agents_reads: Arc::default(),
        shared: Arc::default(),
    };
    let _ = host.shared.set(Arc::clone(&runtime.shared));
    let ctx = TaskCtx {
        shared: Arc::clone(&runtime.shared),
        host: host.clone(),
        sink: Quiet,
        addr: None,
        name: "sweep",
        tag: Arc::default(),
    };
    (runtime, host, ctx)
}

/// One `call` failing, twice: from no streak it starts one, and mid-streak it is still made
/// with the streak standing (nothing before it said the store reads again).
async fn fails_at(host: &Failing, ctx: &TaskCtx<Failing, Quiet>, call: &'static str) {
    let streak = &ctx.shared.queue_failing;
    host.fail(Some(call));
    streak.store(false, Ordering::SeqCst);
    admit(ctx, ids::BOX, &json!({})).await;
    assert!(
        streak.load(Ordering::SeqCst),
        "{call}: a failure starts a streak"
    );
    admit(ctx, ids::BOX, &json!({})).await;
    assert!(streak.load(Ordering::SeqCst), "{call}: and keeps it");
    assert_eq!(
        host.seen(),
        [(call, false), (call, true)],
        "{call} is reached, and no earlier call ends the streak it fails in"
    );
}

#[tokio::test]
async fn every_failing_queue_store_call_starts_a_streak_that_a_clean_sweep_ends() {
    // An open batch with an entry whose item is ready: admission reaches its every read.
    let store = MemStore::demo();
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("the item queues");
    store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens");
    let (_runtime, host, ctx) = sweep_over(store);
    for call in [
        "open_batch_of",
        "prune_finished_entries",
        "queue_entries",
        "ready_items",
        "batch_cancelled_items",
        "running_runs_on_box",
        "queued_runs_on_box",
        "app_settings",
        "batch_spend",
        "project_settings",
    ] {
        fails_at(&host, &ctx, call).await;
    }
    host.fail(None);
    admit(&ctx, ids::BOX, &json!({})).await;
    assert!(
        !ctx.shared.queue_failing.load(Ordering::SeqCst),
        "a sweep past every read ends the streak"
    );

    // An open batch with no entry: admission drains it.
    let store = MemStore::demo();
    store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens");
    let (_runtime, host, ctx) = sweep_over(store);
    fails_at(&host, &ctx, "close_drained_batch").await;
    host.fail(None);
    admit(&ctx, ids::BOX, &json!({})).await;
    assert!(
        !ctx.shared.queue_failing.load(Ordering::SeqCst),
        "a drain that closes ends the streak"
    );
}

/// MOD-12 M2 review R1 L3: an entry whose project reads as absent (a delete racing the
/// sweep) has no caps to read, so it fails closed: the engine is never asked to enqueue it,
/// and that is no store failure. Once its project reads again the engine is asked; the demo
/// has no agent for `research`, so that enqueue is refused and blocks the item, which is
/// what tells the two sweeps apart. MOD-12 M3 D4 (L4): with its only entry refused, the
/// first sweep had a free slot and nothing admissible, so it closed the batch; a resume opens
/// the second sweep's.
#[tokio::test]
async fn an_entry_whose_project_is_gone_is_not_admitted() {
    let store = MemStore::demo();
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, Utc::now())
        .await
        .expect("the item queues");
    store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens");
    let status = || async {
        WorkerHost::item(&store, ids::HTUI_ANA_2)
            .await
            .expect("the read answers")
            .expect("the fixture item")
            .status
    };
    let before = status().await;
    let (_runtime, host, ctx) = sweep_over(store.clone());
    host.no_project.store(true, Ordering::SeqCst);
    admit(&ctx, ids::BOX, &json!({})).await;
    assert_eq!(
        status().await,
        before,
        "no caps to read is no enqueue, not an unbounded one"
    );
    assert!(
        !ctx.shared.queue_failing.load(Ordering::SeqCst),
        "an absent project is not a failing store"
    );
    assert_eq!(
        store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None,
        "an absent project stalls the batch, which closes (CLOSE 3)"
    );
    store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("a resume opens a new batch");

    host.no_project.store(false, Ordering::SeqCst);
    admit(&ctx, ids::BOX, &json!({})).await;
    assert_eq!(
        status().await,
        Status::Blocked,
        "with its project read, the entry reaches the engine (whose enqueue blocks it)"
    );
}

/// Review R1 L2: an entry queued after `admit` read the (empty) queue, committed before its
/// close, keeps the batch open: the item was ready before the close, so a drain over it would
/// leave it waiting for a resume.
#[tokio::test]
async fn an_entry_queued_after_an_empty_read_keeps_the_batch_open() {
    let store = MemStore::demo();
    let batch = store
        .open_batch(ids::BOX, ids::USER, Utc::now())
        .await
        .expect("the batch opens");
    let (_runtime, host, ctx) = sweep_over(store.clone());
    *host
        .queue_before_close
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some((ids::HTUI_ANA_2, Utc::now()));
    admit(&ctx, ids::BOX, &json!({})).await;
    assert_eq!(
        store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers")
            .map(|open| open.id),
        Some(batch.id),
        "the entry queued after the read keeps the batch open"
    );
    assert!(
        !ctx.shared.queue_failing.load(Ordering::SeqCst),
        "a close skipped is no store failure"
    );

    admit(&ctx, ids::BOX, &json!({})).await;
    assert_ne!(
        WorkerHost::item(&store, ids::HTUI_ANA_2)
            .await
            .expect("the read answers")
            .expect("the fixture item")
            .status,
        Status::Open,
        "the next sweep reads the entry and admits it"
    );
}

/// Review R1 L2: a stalled queue's close is skipped as well when an entry newer than every
/// entry `admit` read is queued before the close.
#[tokio::test]
async fn an_entry_queued_after_a_stalled_read_keeps_the_batch_open() {
    let store = MemStore::demo();
    let at = Utc::now();
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("the item queues");
    let batch = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    let (_runtime, host, ctx) = sweep_over(store.clone());
    // Its project reads as absent: nothing is admissible, and the queue stalls.
    host.no_project.store(true, Ordering::SeqCst);
    *host
        .queue_before_close
        .lock()
        .unwrap_or_else(PoisonError::into_inner) =
        Some((ids::HTUI_FEAT_2, at + chrono::TimeDelta::seconds(1)));
    admit(&ctx, ids::BOX, &json!({})).await;
    assert_eq!(
        store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers")
            .map(|open| open.id),
        Some(batch.id),
        "the entry queued after the read keeps the stalled batch open"
    );

    admit(&ctx, ids::BOX, &json!({})).await;
    assert_eq!(
        store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None,
        "a sweep that read every entry and admits none closes it (CLOSE 3)"
    );
}

/// Review R1 L2 (verify): `queued_at` is the queuing client's clock, not commit order, so
/// an entry the read missed can carry an instant at or before every entry it read (a skewed
/// clock, or a queuer that stamped first and committed last). It keeps the batch open all
/// the same: the close knows which entries were read, not how new they are.
#[tokio::test]
async fn an_entry_queued_after_the_read_with_an_older_instant_keeps_the_batch_open() {
    let store = MemStore::demo();
    let at = Utc::now();
    store
        .queue_item(ids::HTUI_ANA_2, ids::BOX, None, ids::USER, at)
        .await
        .expect("the item queues");
    let batch = store
        .open_batch(ids::BOX, ids::USER, at)
        .await
        .expect("the batch opens");
    let (_runtime, host, ctx) = sweep_over(store.clone());
    // Its project reads as absent: nothing is admissible, and the queue stalls.
    host.no_project.store(true, Ordering::SeqCst);
    *host
        .queue_before_close
        .lock()
        .unwrap_or_else(PoisonError::into_inner) =
        Some((ids::HTUI_FEAT_2, at - chrono::TimeDelta::seconds(1)));
    admit(&ctx, ids::BOX, &json!({})).await;
    assert_eq!(
        store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers")
            .map(|open| open.id),
        Some(batch.id),
        "the entry the read missed keeps the stalled batch open, however old its instant"
    );

    admit(&ctx, ids::BOX, &json!({})).await;
    assert_eq!(
        store
            .open_batch_of(ids::BOX)
            .await
            .expect("the read answers"),
        None,
        "a sweep that read every entry and admits none closes it (CLOSE 3)"
    );
}

#[tokio::test]
async fn run_host_sweep_checks_held_before_reading_kit() {
    use htui_core::model::{BoxEdit, Executor, RunStatus};
    use htui_core::store::{CasOutcome, WriteStore as _};
    use htui_orch::fake::{FakeIsolator, FakeTargets, FakeVerifier};
    use htui_orch::target::ops::TargetOps;

    let store = MemStore::demo();
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("cancel seeded queued run");
    let version = store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .expect("fixture box")
        .row
        .edit_version;
    let edited = store
        .edit_box(
            ids::BOX,
            version,
            BoxEdit {
                executor: Some(Executor::Worker),
                ..BoxEdit::default()
            },
        )
        .await
        .expect("set executor");
    assert!(matches!(edited, CasOutcome::Applied(_)));

    let targets = Arc::new(FakeTargets::new());
    let mut runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn htui_orch::Isolator>,
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    )
    .with_role(super::Role::Worker)
    .with_sweep_every(Duration::from_secs(3600))
    .with_targets(Arc::clone(&targets) as Arc<dyn TargetOps>);

    let host = Failing {
        inner: Backend::memory(store.clone()),
        fail: Arc::default(),
        no_project: Arc::default(),
        queue_before_close: Arc::default(),
        seen: Arc::default(),
        agents_reads: Arc::default(),
        shared: Arc::default(),
    };
    let _ = host.shared.set(Arc::clone(&runtime.shared));

    targets.refuse_held("cannot connect to docker");
    runtime.sweep_with(&host, &Quiet);
    assert!(runtime.settle(Duration::from_secs(5)).await.is_empty());
    assert_eq!(
        host.agents_reads.load(Ordering::SeqCst),
        0,
        "Kit::read must not run when held() fails"
    );

    runtime.sweep_with(&host, &Quiet);
    assert!(runtime.settle(Duration::from_secs(5)).await.is_empty());
    assert_eq!(
        host.agents_reads.load(Ordering::SeqCst),
        0,
        "Kit::read must not run when held() is empty"
    );

    targets.hold(ids::RUN_3);
    runtime.sweep_with(&host, &Quiet);
    assert!(runtime.settle(Duration::from_secs(5)).await.is_empty());
    assert_eq!(
        host.agents_reads.load(Ordering::SeqCst),
        1,
        "Kit::read runs once held() answers a run"
    );
    assert_eq!(targets.released(), [ids::RUN_3]);
}
