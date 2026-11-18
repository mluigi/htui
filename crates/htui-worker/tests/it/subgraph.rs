//! MOD-143 T4 (S13): the command poll wakes a `waiting` parent whose child runs have all
//! finished, and walks it to rest on a task of its own.
//!
//! The parent is built by hand on the `MemStore`: a graph run whose snapshot is one subgraph node
//! `kids`, claimed, its subgraph row `running`, two child runs created under that row and walked
//! to `done` by hand, then the parent moved `running -> waiting` (`wait_run`). One command poll of
//! the box that executes it wakes it (`pending_wakes`, `wake_run`), and the walk settles the row
//! `done` and finishes the run `done`. A second poll finds nothing to wake.
//!
//! The ticker is one hour, so every poll a case sees is an explicit `poll_commands_with`.

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{
    Claim, GraphSnapshot, ItemId, NewItem, NewRun, NewRunStep, NodeRole, RunId, RunMode, RunStatus,
    SnapshotSubgraph, StepId, StepRole, StepStatus, SubgraphSource,
};
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use htui_orch::Isolator;
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_store::Backend;
use htui_worker::{LiveChats, ReplySink, Role, RunReply, RunRuntime};
use uuid::Uuid;

/// How long a case waits for the runtime to settle.
const PATIENCE: Duration = Duration::from_secs(20);

/// The answers nobody reads: the poll is unaddressed.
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

/// A fresh open item of `htui`.
async fn item(store: &MemStore, title: &str) -> ItemId {
    store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: title.to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the item mints")
        .id
}

/// `RUN_1`'s snapshot, decoded.
async fn feature_snapshot(store: &MemStore) -> GraphSnapshot {
    let blob = store
        .run(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    serde_json::from_value(blob).expect("RUN_1's snapshot decodes")
}

/// A queued graph run of `item` over `snapshot` on the demo box, a child of `parent` when given.
fn new_run(item: ItemId, snapshot: GraphSnapshot, parent: Option<(RunId, StepId)>) -> NewRun {
    NewRun {
        id: RunId::new(),
        project_id: ids::PROJECT_HTUI,
        item_id: item,
        mode: RunMode::Manual,
        target_box_id: ids::BOX,
        executing_box_id: None,
        started_by: ids::USER,
        graph_snapshot: snapshot,
        repo_scope: Vec::new(),
        queued_at: Utc::now(),
        batch_id: None,
        workspace_id: None,
        target: None,
        parent_run_id: parent.map(|(run, _)| run),
        parent_step_id: parent.map(|(_, step)| step),
    }
}

/// The parent run, `waiting` at its one subgraph node with every child run `done`.
async fn waiting_parent(store: &MemStore) -> (RunId, StepId) {
    let child = feature_snapshot(store).await;
    let mut snapshot = child.clone();
    let mut node = snapshot.phases[0].clone();
    node.position = 0;
    node.name = "kids".to_owned();
    node.role = NodeRole::Subgraph;
    node.candidates = Vec::new();
    node.judge = None;
    node.subgraph = Some(SnapshotSubgraph {
        graph: Box::new(child.clone()),
        source: SubgraphSource::Children,
    });
    snapshot.phases = vec![node];
    snapshot.edges = Vec::new();
    snapshot.topology =
        htui_orch::topology_v2(&snapshot.phases, &snapshot.edges).expect("the snapshot serialises");

    let owner = Uuid::now_v7();
    let ttl = TimeDelta::minutes(5);
    let umbrella = item(store, "umbrella").await;
    let parent = store
        .create_run(new_run(umbrella, snapshot, None))
        .await
        .expect("the parent is created")
        .id;
    assert_eq!(
        store
            .claim_run(parent, ids::BOX, owner, Utc::now(), ttl)
            .await
            .expect("the claim answers"),
        Claim::Admitted
    );
    let step = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: parent,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "kids".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Subgraph,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the row is new")
        .id;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, Utc::now())
            .await
            .expect("a legal move")
    );
    assert!(
        store
            .wait_run(parent, owner)
            .await
            .expect("MemStore takes the wait"),
        "the parent waits"
    );
    for title in ["first child", "second child"] {
        let kid = item(store, title).await;
        let run = store
            .create_run(new_run(kid, child.clone(), Some((parent, step))))
            .await
            .expect("the child run is created")
            .id;
        assert_eq!(
            store
                .claim_run(run, ids::BOX, Uuid::now_v7(), Utc::now(), ttl)
                .await
                .expect("the claim answers"),
            Claim::Admitted,
            "a waiting parent holds no slot and refuses no child"
        );
        store
            .finish_run(run, RunStatus::Done, None, Utc::now())
            .await
            .expect("the child finishes");
    }
    (parent, step)
}

/// S13: one poll tick wakes the parent and walks it to `done`; a second wakes nothing.
#[tokio::test]
async fn the_command_poll_wakes_a_waiting_parent() {
    let store = MemStore::demo();
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");
    let (parent, step) = waiting_parent(&store).await;
    assert_eq!(
        store
            .pending_wakes(ids::BOX)
            .await
            .expect("MemStore never fails a read"),
        [parent]
    );

    let mut runtime: RunRuntime<Backend, TestSink> = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    )
    .with_sweep_every(Duration::from_secs(3600))
    .with_role(Role::Tui);
    let host = Backend::memory(store.clone());
    let sink = TestSink::default();
    runtime.poll_commands_with(&host, &sink, LiveChats::default());
    assert!(
        runtime.settle(PATIENCE).await.is_empty(),
        "no task is stuck"
    );

    let run = store
        .run(parent)
        .await
        .expect("MemStore never fails a read")
        .expect("the parent is there");
    assert_eq!(run.status, RunStatus::Done, "{:?}", run.failure);
    let steps = store
        .run_steps(parent)
        .await
        .expect("MemStore never fails a read");
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!((steps[0].id, steps[0].status), (step, StepStatus::Done));

    runtime.poll_commands_with(&host, &sink, LiveChats::default());
    assert!(
        runtime.settle(PATIENCE).await.is_empty(),
        "no task is stuck"
    );
    assert_eq!(
        store
            .run_steps(parent)
            .await
            .expect("MemStore never fails a read"),
        steps,
        "the second poll wakes nothing"
    );
    assert!(
        store
            .pending_wakes(ids::BOX)
            .await
            .expect("MemStore never fails a read")
            .is_empty()
    );
}
