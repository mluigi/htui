//! A subgraph node walked end to end on the `MemStore` harness.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::TimeDelta;
use htui_agent::event::StopReason;
use htui_core::fixtures::{DemoData, demo_at, demo_data, ids};
use htui_core::model::{
    CancelRequest, Claim, EdgeId, EdgeKind, Gate, Item, ItemId, ItemLink, ItemState, LinkKind,
    NewRunStep, PhaseId, Run, RunId, RunMode, RunStatus, Split, Status, StepGraph, StepGraphEdge,
    StepGraphId, StepGraphPhase, StepId, StepRole, StepStatus, StopMode, SubgraphSource,
    WorkspaceId,
};
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use uuid::Uuid;

use super::{Harness, SessionKey, SnapshotCandidate};
use crate::command::{Command, CommandOutcome, EngineError, Rest};
use crate::fake::ScriptedStep;
use crate::isolate::Clock as _;
use crate::status::RunFailure;

const KIDS: [&str; 3] = ["KID-1", "KID-2", "KID-3"];

/// What a case changes in the family before the store is built.
struct Shape {
    /// More children, linked after the three.
    extra: Vec<Item>,
    /// Runs seeded beside the demo's.
    runs: Vec<Run>,
    /// A `side` node beside `kids`, `plan → side → review`.
    side: bool,
    /// A `fails` edge `kids → plan`, `loop_limit = 1`.
    fails_to_plan: bool,
    /// A `fails` edge `review → plan`, `loop_limit = 1`: a loop back through `kids`.
    review_fails_to_plan: bool,
    /// `kids`' `retry_limit`.
    kids_retry: i32,
    /// The run's workspace.
    workspace: Option<WorkspaceId>,
    /// An edit of the three children (status, project, touched paths).
    kids: fn(&mut [Item]),
    /// The harness box's `max_concurrent_items`.
    slots: Option<u32>,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            extra: Vec::new(),
            runs: Vec::new(),
            side: false,
            fails_to_plan: false,
            review_fails_to_plan: false,
            kids_retry: 0,
            workspace: None,
            kids: |_| {},
            slots: None,
        }
    }
}

struct Family {
    harness: Harness,
    umbrella: ItemId,
    kids: [ItemId; 3],
    workspace: Option<WorkspaceId>,
}

/// A clone of `FEAT-3`'s row as a fresh open item `key`, with no graph of its own.
fn item_like(data: &DemoData, key: &str, status: Status) -> Item {
    let template = data
        .items
        .iter()
        .find(|item| item.id == ids::HTUI_FEAT_3)
        .expect("the fixture holds FEAT-3")
        .clone();
    let (prefix, number) = key.split_once('-').expect("a key is PREFIX-N");
    Item {
        id: ItemId::new(),
        key: key.to_owned(),
        key_prefix: prefix.to_owned(),
        key_number: number.parse().expect("a key ends in a number"),
        title: key.to_owned(),
        status,
        touched_paths: Vec::new(),
        step_graph_id: None,
        closed_at: None,
        resolution: None,
        ..template
    }
}

/// A run of `item` at `status`, cloned from `RUN_2`.
fn seeded_run(data: &DemoData, item: ItemId, status: RunStatus) -> Run {
    let mut run = data
        .runs
        .iter()
        .find(|run| run.id == ids::RUN_2)
        .expect("the fixture holds RUN_2")
        .clone();
    run.id = RunId::new();
    run.item_id = Some(item);
    run.status = status;
    if status.is_terminal() {
        run.started_at = Some(demo_at(2, 9));
        run.finished_at = Some(demo_at(2, 10));
    }
    run
}

/// `name` at `position` of `graph`, a clone of the feature graph's `from` row: no gate, no
/// input, `fan_out` 1, no retry.
fn phase_like(
    data: &DemoData,
    from: &str,
    graph: StepGraphId,
    position: i32,
    name: &str,
) -> StepGraphPhase {
    let template = data
        .phases
        .iter()
        .find(|phase| phase.graph_id == ids::GRAPH_HTUI_FEAT && phase.name == from)
        .expect("the feature graph has the phase")
        .clone();
    StepGraphPhase {
        id: PhaseId::new(),
        graph_id: graph,
        position,
        name: name.to_owned(),
        gate: Gate::Never,
        input_kinds: Vec::new(),
        retry_limit: 0,
        fan_out: 1,
        split: Split::None,
        palette: false,
        subgraph_graph_id: None,
        subgraph_source: None,
        ..template
    }
}

fn graph_like(data: &DemoData, id: StepGraphId, name: &str) -> StepGraph {
    let mut graph = data
        .graphs
        .iter()
        .find(|graph| graph.id == ids::GRAPH_HTUI_FEAT)
        .expect("the fixture holds the feature graph")
        .clone();
    graph.id = id;
    graph.name = name.to_owned();
    graph
}

fn edge(graph: StepGraphId, from: PhaseId, to: PhaseId, kind: EdgeKind) -> StepGraphEdge {
    StepGraphEdge {
        id: EdgeId::new(),
        graph_id: graph,
        from,
        to,
        kind,
        predicate: None,
        loop_limit: (kind == EdgeKind::Fails).then_some(1),
    }
}

async fn family(shape: Shape) -> Family {
    let mut harness = Harness::new().await;
    let mut data = demo_data();
    let child_graph = StepGraphId::new();
    let umbrella_graph = StepGraphId::new();
    data.graphs
        .push(graph_like(&data, child_graph, "per-child"));
    data.graphs
        .push(graph_like(&data, umbrella_graph, "umbrella"));
    let build = phase_like(&data, "implement", child_graph, 0, "build");
    let plan = phase_like(&data, "plan", umbrella_graph, 0, "plan");
    let kids = StepGraphPhase {
        retry_limit: shape.kids_retry,
        output_kind: "kids".to_owned(),
        subgraph_graph_id: Some(child_graph),
        subgraph_source: Some(SubgraphSource::Children),
        ..phase_like(&data, "review", umbrella_graph, 1, "kids")
    };
    let review = phase_like(&data, "review", umbrella_graph, 2, "review");
    let mut edges = vec![
        edge(umbrella_graph, plan.id, kids.id, EdgeKind::Next),
        edge(umbrella_graph, kids.id, review.id, EdgeKind::Next),
    ];
    if shape.side {
        let side = phase_like(&data, "implement", umbrella_graph, 3, "side");
        edges.push(edge(umbrella_graph, plan.id, side.id, EdgeKind::Next));
        edges.push(edge(umbrella_graph, side.id, review.id, EdgeKind::Next));
        data.phases.push(side);
    }
    if shape.fails_to_plan {
        edges.push(edge(umbrella_graph, kids.id, plan.id, EdgeKind::Fails));
    }
    if shape.review_fails_to_plan {
        edges.push(edge(umbrella_graph, review.id, plan.id, EdgeKind::Fails));
    }
    data.phases.extend([build, plan, kids, review]);
    data.edges.extend(edges);

    let mut umbrella = item_like(&data, "UMB-1", Status::Open);
    umbrella.step_graph_id = Some(umbrella_graph);
    let mut children: Vec<Item> = KIDS
        .iter()
        .map(|key| item_like(&data, key, Status::Open))
        .collect();
    (shape.kids)(&mut children);
    children.extend(shape.extra);
    for child in &children {
        data.links.push(ItemLink {
            from_item_id: child.id,
            to_item_id: umbrella.id,
            kind: LinkKind::Parent,
            proposed_by_step_id: None,
            created_at: demo_at(3, 0),
            updated_at: demo_at(3, 0),
            deleted_at: None,
        });
    }
    let kid_ids = [children[0].id, children[1].id, children[2].id];
    let umbrella_id = umbrella.id;
    data.items.push(umbrella);
    data.items.extend(children);
    data.runs.extend(shape.runs);
    if let Some(slots) = shape.slots {
        for row in &mut data.boxes {
            if row.id == ids::BOX {
                row.settings = serde_json::json!({ "max_concurrent_items": slots });
            }
        }
    }
    harness.orch.store = MemStore::from_demo(data).with_clock(Arc::new(harness.orch.clock.clone()));
    harness.free_feat_3().await;
    harness.add_primary_repo().await;
    Family {
        harness,
        umbrella: umbrella_id,
        kids: kid_ids,
        workspace: shape.workspace,
    }
}

fn store(f: &Family) -> &MemStore {
    &f.harness.orch.store
}

async fn enqueue(f: &Family) -> RunId {
    harness_engine!(f.harness.orch, engine);
    engine
        .enqueue(f.umbrella, RunMode::Manual, None, f.workspace)
        .await
        .expect("the umbrella resolves")
}

async fn claim(f: &Family, run: RunId) -> Result<Rest, EngineError> {
    harness_engine!(f.harness.orch, engine);
    match engine.claim(run).await? {
        CommandOutcome::Started { rest, .. } => Ok(rest),
        other => panic!("`claim` answers `Started`: {other:?}"),
    }
}

/// The umbrella enqueued and claimed, walked to its first rest.
async fn start(f: &Family) -> (RunId, Rest) {
    let run = enqueue(f).await;
    let rest = claim(f, run).await.expect("the umbrella walks");
    (run, rest)
}

async fn wake(f: &Family, run: RunId) -> Option<Rest> {
    harness_engine!(f.harness.orch, engine);
    engine.wake_waiting(run).await.expect("the wake walks")
}

async fn children(f: &Family, run: RunId) -> Vec<Run> {
    store(f)
        .child_runs(run)
        .await
        .expect("MemStore never fails a read")
}

/// The child run of `item` under the latest subgraph step.
async fn child_of(f: &Family, run: RunId, item: ItemId) -> Run {
    let step = kids_step(f, run).await.id;
    children(f, run)
        .await
        .into_iter()
        .find(|child| child.item_id == Some(item) && child.parent_step_id == Some(step))
        .expect("the item has a child run under the step")
}

/// The latest `kids` row.
async fn kids_step(f: &Family, run: RunId) -> htui_core::model::RunStep {
    f.harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .filter(|step| step.role == StepRole::Subgraph)
        .max_by_key(|step| step.attempt)
        .expect("the run has a subgraph row")
}

/// Every case's pin: no item has two runs under one subgraph step, and every child run
/// names `run` and one of its subgraph rows.
async fn one_run_per_item(f: &Family, run: RunId) -> Vec<Run> {
    let runs = children(f, run).await;
    let steps = f.harness.orch.steps(run).await;
    let mut seen = BTreeSet::new();
    for child in &runs {
        assert_eq!(child.parent_run_id, Some(run));
        let step = child.parent_step_id.expect("a child names its step");
        assert!(
            steps
                .iter()
                .any(|row| row.id == step && row.role == StepRole::Subgraph),
            "{child:?}"
        );
        assert!(
            seen.insert((step, child.item_id)),
            "two runs of one item under one step: {runs:?}"
        );
    }
    runs
}

/// Walks every queued child run of `run` to its end, one at a time.
async fn walk_children(f: &Family, run: RunId) {
    for child in children(f, run).await {
        if child.status == RunStatus::Queued {
            claim(f, child.id).await.expect("the child walks");
        }
    }
}

fn rest(run: RunStatus, position: i32, failure: Option<RunFailure>) -> Rest {
    Rest {
        run,
        position: Some(position),
        failure,
    }
}

/// S10, S11, S12: one child run per open child; a done child and a closed one are skipped.
/// The parent rests `waiting` with no lease, and its item reads `running`.
#[tokio::test]
async fn a_subgraph_node_starts_one_child_run_per_open_child() {
    let data = demo_data();
    let done = item_like(&data, "DONE-1", Status::Open);
    let closed = item_like(&data, "SHUT-1", Status::Closed);
    let shape = Shape {
        runs: vec![seeded_run(&data, done.id, RunStatus::Done)],
        extra: vec![done, closed],
        ..Shape::default()
    };
    let f = family(shape).await;
    let (run, at) = start(&f).await;
    assert_eq!(at, rest(RunStatus::Waiting, 1, None));
    let parent = f.harness.orch.run(run).await;
    assert_eq!(parent.status, RunStatus::Waiting);
    assert!(
        !store(&f)
            .refresh_lease(run, f.harness.orch.owner(), TimeDelta::seconds(60))
            .await
            .expect("MemStore takes the refresh"),
        "the wait released the lease"
    );
    assert_eq!(f.harness.orch.state(f.umbrella).await, ItemState::Running);
    let step = kids_step(&f, run).await;
    assert_eq!(step.status, StepStatus::Running);
    assert_eq!((step.agent_id, step.model.as_deref()), (None, None));
    let runs = one_run_per_item(&f, run).await;
    assert_eq!(
        runs.iter().map(|child| child.item_id).collect::<Vec<_>>(),
        f.kids.map(Some),
        "the three open children, in item order"
    );
    for child in &runs {
        assert_eq!(child.status, RunStatus::Queued);
        assert_eq!(child.parent_step_id, Some(step.id));
        assert_eq!(
            (child.mode, child.workspace_id, child.started_by),
            (parent.mode, parent.workspace_id, parent.started_by)
        );
        assert_eq!(child.project_id, ids::PROJECT_HTUI);
    }
}

/// S1, S9, S12: on a box of one slot, the waiting parent holds none, so its children run
/// one at a time, and the wake walks the parent to `done`.
#[tokio::test]
async fn box_limit_one_runs_the_parent_and_every_child() {
    let f = family(Shape {
        slots: Some(1),
        ..Shape::default()
    })
    .await;
    let (run, at) = start(&f).await;
    assert_eq!(at.run, RunStatus::Waiting);
    let [first, second, third] = f.kids;
    let (first, second, third) = (
        child_of(&f, run, first).await.id,
        child_of(&f, run, second).await.id,
        child_of(&f, run, third).await.id,
    );

    let hold = f.harness.orch.hold_sessions(&[("build", 1)]);
    let (walked, ()) = tokio::join!(claim(&f, first), async {
        hold.live(1).await;
        let refused = claim(&f, second).await;
        assert!(
            matches!(
                refused,
                Err(EngineError::ClaimRefused {
                    claim: Claim::SlotFull {
                        running: 1,
                        limit: 1
                    },
                    ..
                })
            ),
            "{refused:?}"
        );
        hold.release();
    });
    assert_eq!(walked.expect("the first child walks").run, RunStatus::Done);
    assert_eq!(
        wake(&f, run).await,
        None,
        "a wake while a child is live writes nothing"
    );
    assert_eq!(f.harness.orch.run(run).await.status, RunStatus::Waiting);

    claim(&f, second).await.expect("the second child walks");
    claim(&f, third).await.expect("the third child walks");
    let woken = wake(&f, run).await.expect("every child is done");
    assert_eq!(woken.run, RunStatus::Done);
    assert_eq!(kids_step(&f, run).await.status, StepStatus::Done);
    assert!(
        f.harness
            .orch
            .steps(run)
            .await
            .iter()
            .any(|step| step.phase_name == "review" && step.status == StepStatus::Done),
        "`review` ran after the node"
    );
    assert_eq!(one_run_per_item(&f, run).await.len(), 3);
}

/// S12: a failed child fails the node. Over a `fails` edge the loop runs; without one,
/// `retry_limit 1` re-runs exactly the failed child, then the budget is spent.
#[tokio::test]
async fn a_failed_child_fails_the_node_which_follows_its_edges() {
    // The `fails` edge `kids → plan`.
    let f = family(Shape {
        fails_to_plan: true,
        ..Shape::default()
    })
    .await;
    let (run, _) = start(&f).await;
    let orch = &f.harness.orch;
    orch.script("build", 1, ScriptedStep::failing(StopReason::Refusal));
    claim(&f, child_of(&f, run, f.kids[0]).await.id)
        .await
        .expect("the child walks");
    orch.script("build", 1, ScriptedStep::done_with_output("built"));
    walk_children(&f, run).await;
    let woken = wake(&f, run).await.expect("every child ended");
    assert_eq!(woken, rest(RunStatus::Waiting, 1, None));
    let steps = orch.steps(run).await;
    assert!(
        steps
            .iter()
            .any(|step| step.phase_name == "plan" && step.attempt == 2),
        "the loop re-ran `plan`: {steps:?}"
    );
    let runs = one_run_per_item(&f, run).await;
    let latest = kids_step(&f, run).await;
    assert_eq!(latest.attempt, 2);
    let again: Vec<_> = runs
        .iter()
        .filter(|child| child.parent_step_id == Some(latest.id))
        .map(|child| child.item_id)
        .collect();
    assert_eq!(again, [Some(f.kids[0])], "only the failed child runs again");

    // No edge, `retry_limit 1`.
    let f = family(Shape {
        kids_retry: 1,
        ..Shape::default()
    })
    .await;
    let (run, _) = start(&f).await;
    let orch = &f.harness.orch;
    orch.script("build", 1, ScriptedStep::failing(StopReason::Refusal));
    claim(&f, child_of(&f, run, f.kids[1]).await.id)
        .await
        .expect("the child walks");
    orch.script("build", 1, ScriptedStep::done_with_output("built"));
    walk_children(&f, run).await;
    let first = kids_step(&f, run).await;
    let woken = wake(&f, run).await.expect("every child ended");
    assert_eq!(woken, rest(RunStatus::Waiting, 1, None));
    let failed = orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.id == first.id)
        .expect("the first attempt stays");
    assert_eq!(failed.status, StepStatus::Failed);
    assert_eq!(
        failed.gate_note.as_deref(),
        Some("children_failed: subgraph node `kids`: `KID-2` did not finish done")
    );
    let retry = kids_step(&f, run).await;
    assert_eq!(retry.attempt, 2);
    let runs = one_run_per_item(&f, run).await;
    assert_eq!(runs.len(), 4);
    let again = child_of(&f, run, f.kids[1]).await;
    assert_eq!(again.parent_step_id, Some(retry.id));

    orch.script("build", 1, ScriptedStep::failing(StopReason::Refusal));
    claim(&f, again.id).await.expect("the retry's child walks");
    let ended = wake(&f, run).await.expect("the child ended");
    let spent = RunFailure::RetryBudgetSpent {
        phase: "kids".to_owned(),
        attempt: 2,
    };
    assert_eq!(ended, rest(RunStatus::Failed, 1, Some(spent.clone())));
    assert_eq!(
        orch.run(run).await.failure.as_deref(),
        Some(spent.to_string().as_str())
    );
    assert_eq!(one_run_per_item(&f, run).await.len(), 4);
}

/// S12: a cancelled child is no `done` one.
#[tokio::test]
async fn a_cancelled_child_counts_as_a_failure() {
    let f = family(Shape::default()).await;
    let (run, _) = start(&f).await;
    let cancelled = child_of(&f, run, f.kids[2]).await;
    assert!(
        store(&f)
            .transition_run(
                cancelled.id,
                RunStatus::Queued,
                RunStatus::Cancelled,
                f.harness.orch.clock.now(),
            )
            .await
            .expect("MemStore takes the move")
    );
    walk_children(&f, run).await;
    let ended = wake(&f, run).await.expect("every child ended");
    let spent = RunFailure::RetryBudgetSpent {
        phase: "kids".to_owned(),
        attempt: 1,
    };
    assert_eq!(ended, rest(RunStatus::Failed, 1, Some(spent)));
    assert_eq!(
        kids_step(&f, run).await.gate_note.as_deref(),
        Some("children_failed: subgraph node `kids`: `KID-3` did not finish done")
    );
    assert_eq!(one_run_per_item(&f, run).await.len(), 3);
}

/// MOD-143 R1 F1: a `fails` edge `review → plan` loops back through `kids` after every
/// child ended `done`. The new `kids` row has nothing to create and no run of its own, but
/// its earlier attempt's children all ended `done`: it settles `done`, no child run is
/// written, and the walk goes on to `review`.
#[tokio::test]
async fn re_entering_a_finished_subgraph_node_settles_it_done() {
    let f = family(Shape {
        review_fails_to_plan: true,
        ..Shape::default()
    })
    .await;
    let (run, _) = start(&f).await;
    walk_children(&f, run).await;
    let orch = &f.harness.orch;
    orch.script("review", 1, ScriptedStep::failing(StopReason::Refusal));
    let woken = wake(&f, run).await.expect("every child is done");
    assert_eq!(woken.run, RunStatus::Done, "{woken:?}");
    let steps = orch.steps(run).await;
    assert!(
        steps
            .iter()
            .any(|step| step.phase_name == "review" && step.attempt == 2),
        "the loop ran `review` again: {steps:?}"
    );
    let again = kids_step(&f, run).await;
    assert_eq!((again.attempt, again.status), (2, StepStatus::Done));
    let runs = one_run_per_item(&f, run).await;
    assert_eq!(runs.len(), 3, "nothing ran again: {runs:?}");
    assert!(
        runs.iter()
            .all(|child| child.parent_step_id != Some(again.id))
    );
    assert_ne!(
        orch.item(f.umbrella).await.status,
        Status::Blocked,
        "the umbrella is not blocked"
    );
}

/// MOD-143 R1 F1: `retry_limit 1`, one child fails, and the person closes it before the
/// wake. The retry has nothing to create, and the earlier attempt's other children ended
/// `done`: the retry settles `done`, and the walk goes on to `review`.
#[tokio::test]
async fn a_retry_after_every_failed_child_was_closed_settles_done() {
    let f = family(Shape {
        kids_retry: 1,
        ..Shape::default()
    })
    .await;
    let (run, _) = start(&f).await;
    let orch = &f.harness.orch;
    orch.script("build", 1, ScriptedStep::failing(StopReason::Refusal));
    claim(&f, child_of(&f, run, f.kids[1]).await.id)
        .await
        .expect("the child walks");
    orch.script("build", 1, ScriptedStep::done_with_output("built"));
    walk_children(&f, run).await;
    f.harness
        .dispatch(Command::CloseOut {
            item: f.kids[1],
            resolution: htui_core::model::Resolution::Withdrawn,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect("the failed child closes");
    let woken = wake(&f, run).await.expect("every child ended");
    assert_eq!(woken.run, RunStatus::Done, "{woken:?}");
    let retry = kids_step(&f, run).await;
    assert_eq!((retry.attempt, retry.status), (2, StepStatus::Done));
    assert_eq!(one_run_per_item(&f, run).await.len(), 3);
}

/// MOD-143 R1 F4: a child run created under the step after the classify (another walk of
/// the node won the race) makes `create_run` refuse the item as not startable, which is
/// checked before the parent link. The engine reads the step's child runs again and
/// skips the item rather than refusing the node.
#[tokio::test]
async fn a_child_run_raced_in_under_the_step_is_skipped() {
    let f = family(Shape::default()).await;
    let (run, step) = died_after_plan(&f, Some(StepStatus::Running)).await;
    let step = step.expect("the row was created");
    let parent = f.harness.orch.run(run).await;
    let snapshot = crate::command::snapshot_of(&parent).expect("the snapshot decodes");
    let phase = snapshot
        .phases
        .iter()
        .find(|phase| phase.subgraph.is_some())
        .expect("the node froze its child graph");
    let frozen = &phase.subgraph.as_ref().expect("a subgraph node").graph;
    let row = f
        .harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|row| row.id == step)
        .expect("the step is the run's");
    let item = f.harness.orch.item(f.kids[0]).await;
    let built = crate::graph::child_run(
        store(&f),
        frozen,
        &parent,
        &row,
        &item,
        f.harness.orch.clock.now(),
    )
    .await
    .expect("the child run builds");
    let won = created_by_hand(&f, run, step, f.kids[0]).await;
    harness_engine!(f.harness.orch, engine);
    let refused = engine
        .create_children(phase, &row, vec![(item.key.clone(), built)])
        .await
        .expect("no store error");
    assert_eq!(refused, None, "the raced-in child is skipped");
    assert_eq!(child_of(&f, run, f.kids[0]).await.id, won);
    assert_eq!(one_run_per_item(&f, run).await.len(), 1);
}

/// A refusal: the run fails with `failure` at the node, the item is blocked with the
/// sentence as its note, the row fails with it, and no child run is written.
async fn refused_with(f: &Family, failure: RunFailure) {
    let (run, at) = start(f).await;
    assert_eq!(at, rest(RunStatus::Failed, 1, Some(failure.clone())));
    let sentence = failure.to_string();
    assert_eq!(
        f.harness.orch.run(run).await.failure.as_deref(),
        Some(sentence.as_str())
    );
    assert_eq!(
        f.harness.orch.item(f.umbrella).await.status,
        Status::Blocked
    );
    let notes = store(f)
        .notes(f.umbrella)
        .await
        .expect("MemStore never fails a read");
    assert!(notes.iter().any(|note| note.body == sentence), "{notes:?}");
    let step = kids_step(f, run).await;
    assert_eq!(
        (step.status, step.gate_note.as_deref()),
        (StepStatus::Failed, Some(sentence.as_str()))
    );
    assert!(one_run_per_item(f, run).await.is_empty());
}

#[tokio::test]
async fn no_open_child_refuses_the_node() {
    let f = family(Shape {
        kids: |kids| {
            for kid in kids {
                kid.status = Status::Closed;
            }
        },
        ..Shape::default()
    })
    .await;
    refused_with(
        &f,
        RunFailure::SubgraphNoChildren {
            node: "kids".to_owned(),
        },
    )
    .await;
}

#[tokio::test]
async fn more_children_than_max_child_runs_refuse_the_node() {
    let f = family(Shape::default()).await;
    store(&f).set_app_setting("max_child_runs", serde_json::json!(2));
    refused_with(
        &f,
        RunFailure::SubgraphOverCap {
            node: "kids".to_owned(),
            children: 3,
            max: 2,
        },
    )
    .await;
}

#[tokio::test]
async fn a_busy_child_refuses_the_node_naming_it() {
    let data = demo_data();
    let mut shape = Shape::default();
    let busy = item_like(&data, "BUSY-1", Status::Open);
    shape.runs = vec![seeded_run(&data, busy.id, RunStatus::Queued)];
    shape.extra = vec![busy];
    let f = family(shape).await;
    refused_with(
        &f,
        RunFailure::SubgraphChildrenBusy {
            node: "kids".to_owned(),
            items: vec!["BUSY-1".to_owned()],
        },
    )
    .await;
}

#[tokio::test]
async fn a_blocked_child_refuses_the_node() {
    let f = family(Shape {
        kids: |kids| kids[1].status = Status::Blocked,
        ..Shape::default()
    })
    .await;
    refused_with(
        &f,
        RunFailure::SubgraphChildrenBlocked {
            node: "kids".to_owned(),
            items: vec!["KID-2".to_owned()],
        },
    )
    .await;
}

#[tokio::test]
async fn a_child_in_another_project_refuses_the_node() {
    let f = family(Shape {
        kids: |kids| {
            kids[0].project_id = ids::PROJECT_AGY;
            kids[2].project_id = ids::PROJECT_AGY;
        },
        ..Shape::default()
    })
    .await;
    refused_with(
        &f,
        RunFailure::SubgraphChildElsewhere {
            node: "kids".to_owned(),
            items: vec!["KID-1".to_owned(), "KID-3".to_owned()],
        },
    )
    .await;
}

#[tokio::test]
async fn a_child_whose_snapshot_refuses_refuses_the_node() {
    let f = family(Shape {
        kids: |kids| kids[1].touched_paths = vec!["nowhere:src/**".to_owned()],
        ..Shape::default()
    })
    .await;
    let item = f.harness.orch.item(f.kids[1]).await;
    let repos = store(&f)
        .repos(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");
    let reason = crate::overlap::resolve(&item, &repos, &[], None)
        .expect_err("an unknown repo is refused")
        .to_string();
    refused_with(
        &f,
        RunFailure::SubgraphChildRefused {
            node: "kids".to_owned(),
            item: "KID-2".to_owned(),
            reason,
        },
    )
    .await;
}

/// A process claimed the umbrella and died after `plan`: the run `running` under a lease
/// that lapses before [`FakeOrchestrator::restarted`]'s clock, `plan` done, and `kids` at
/// `kids` (none: no row). Answers the run.
async fn died_after_plan(f: &Family, kids: Option<StepStatus>) -> (RunId, Option<StepId>) {
    let run = enqueue(f).await;
    let store = store(f);
    let now = f.harness.orch.clock.now();
    assert_eq!(
        store
            .claim_run(run, ids::BOX, Uuid::now_v7(), now, TimeDelta::seconds(60))
            .await
            .expect("MemStore takes the claim"),
        Claim::Admitted
    );
    let row = |position: i32, name: &str, role: StepRole| NewRunStep {
        id: StepId::new(),
        run_id: run,
        position,
        attempt: 1,
        fanout_index: 0,
        phase_name: name.to_owned(),
        agent_id: (role == StepRole::Step).then_some(ids::AGENT_CLAUDE),
        model: (role == StepRole::Step).then(|| "sonnet".to_owned()),
        role,
        parent_step_id: None,
        node_key: None,
    };
    let plan = store
        .create_step(row(0, "plan", StepRole::Step))
        .await
        .expect("the step is new")
        .id;
    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::Done),
    ] {
        assert!(
            store
                .transition_step(plan, from, to, now)
                .await
                .expect("a legal move")
        );
    }
    let Some(status) = kids else {
        return (run, None);
    };
    let step = store
        .create_step(row(1, "kids", StepRole::Subgraph))
        .await
        .expect("the step is new")
        .id;
    if status != StepStatus::Pending {
        assert!(
            store
                .transition_step(step, StepStatus::Pending, StepStatus::Running, now)
                .await
                .expect("a legal move")
        );
    }
    (run, Some(step))
}

/// The child run of `item` under `step`, created by hand as `drive_children` would.
async fn created_by_hand(f: &Family, run: RunId, step: StepId, item: ItemId) -> RunId {
    let parent = f.harness.orch.run(run).await;
    let snapshot = crate::command::snapshot_of(&parent).expect("the snapshot decodes");
    let frozen = snapshot
        .phases
        .iter()
        .find_map(|phase| phase.subgraph.as_ref())
        .expect("the node froze its child graph");
    let row = f
        .harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|row| row.id == step)
        .expect("the step is the run's");
    let child = f.harness.orch.item(item).await;
    let new = crate::graph::child_run(
        store(f),
        &frozen.graph,
        &parent,
        &row,
        &child,
        f.harness.orch.clock.now(),
    )
    .await
    .expect("the child run builds");
    store(f)
        .create_run(new)
        .await
        .expect("the child run is new")
        .id
}

/// The sweep of a restarted process adopts the run and recovers it; then its walk.
async fn recovered(f: &Family, run: RunId) -> (Harness, crate::engine::Resume) {
    let other = Harness {
        orch: f.harness.orch.restarted(),
    };
    let adopted = super::super::sweep_fake(&other.orch)
        .await
        .expect("the adoption succeeds");
    assert_eq!(
        adopted
            .iter()
            .map(|adopted| adopted.run)
            .collect::<Vec<_>>(),
        [run]
    );
    let walked = other.resume(run).await.expect("the recovered run walks");
    (other, walked)
}

fn walked(rest: Rest) -> crate::engine::Resume {
    crate::engine::Resume::Walked(rest)
}

#[tokio::test]
async fn crash_with_the_subgraph_step_pending_creates_every_child() {
    let f = family(Shape::default()).await;
    let (run, step) = died_after_plan(&f, Some(StepStatus::Pending)).await;
    let (other, resumed) = recovered(&f, run).await;
    assert_eq!(resumed, walked(rest(RunStatus::Waiting, 1, None)));
    assert_eq!(other.orch.run(run).await.status, RunStatus::Waiting);
    let runs = one_run_per_item(&f, run).await;
    assert_eq!(
        runs.iter()
            .map(|child| (child.item_id, child.parent_step_id))
            .collect::<Vec<_>>(),
        f.kids.map(|kid| (Some(kid), step)),
        "every child, under the row the crash left"
    );
}

#[tokio::test]
async fn crash_after_some_children_creates_only_the_missing() {
    let f = family(Shape::default()).await;
    let (run, step) = died_after_plan(&f, Some(StepStatus::Running)).await;
    let step = step.expect("the row was created");
    let first = created_by_hand(&f, run, step, f.kids[0]).await;
    let (_, resumed) = recovered(&f, run).await;
    assert_eq!(resumed, walked(rest(RunStatus::Waiting, 1, None)));
    let runs = one_run_per_item(&f, run).await;
    assert_eq!(runs.len(), 3);
    assert_eq!(
        child_of(&f, run, f.kids[0]).await.id,
        first,
        "the child created before the crash is kept"
    );
}

#[tokio::test]
async fn crash_before_the_wait_waits_without_interrupting_the_step() {
    let f = family(Shape::default()).await;
    let (run, step) = died_after_plan(&f, Some(StepStatus::Running)).await;
    let step = step.expect("the row was created");
    for kid in f.kids {
        created_by_hand(&f, run, step, kid).await;
    }
    let (other, resumed) = recovered(&f, run).await;
    assert_eq!(resumed, walked(rest(RunStatus::Waiting, 1, None)));
    assert_eq!(other.orch.run(run).await.status, RunStatus::Waiting);
    let row = kids_step(&f, run).await;
    assert_eq!(
        (row.id, row.status, row.gate_note),
        (step, StepStatus::Running, None),
        "the recovery never interrupts a subgraph row"
    );
    assert_eq!(one_run_per_item(&f, run).await.len(), 3);
}

#[tokio::test]
async fn crash_after_the_wake_settles_the_step_once() {
    let f = family(Shape::default()).await;
    let (run, step) = died_after_plan(&f, Some(StepStatus::Running)).await;
    let step = step.expect("the row was created");
    for kid in f.kids {
        let child = created_by_hand(&f, run, step, kid).await;
        claim(&f, child).await.expect("the child walks");
    }
    let (other, resumed) = recovered(&f, run).await;
    assert_eq!(
        resumed,
        crate::engine::Resume::Walked(Rest {
            run: RunStatus::Done,
            position: None,
            failure: None,
        })
    );
    let rows: Vec<_> = other
        .orch
        .steps(run)
        .await
        .into_iter()
        .filter(|row| row.role == StepRole::Subgraph)
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].id, rows[0].status), (step, StepStatus::Done));
    assert_eq!(one_run_per_item(&f, run).await.len(), 3);
}

#[tokio::test]
async fn a_refusal_cut_before_block_and_fail_ends_the_run_on_recovery() {
    let f = family(Shape::default()).await;
    let (run, step) = died_after_plan(&f, Some(StepStatus::Running)).await;
    let step = step.expect("the row was created");
    let sentence = RunFailure::SubgraphNoChildren {
        node: "kids".to_owned(),
    }
    .to_string();
    assert!(
        store(&f)
            .interrupt_step(step, &sentence, f.harness.orch.clock.now())
            .await
            .expect("MemStore takes the move")
    );
    let other = Harness {
        orch: f.harness.orch.restarted(),
    };
    let adopted = super::super::sweep_fake(&other.orch)
        .await
        .expect("the adoption succeeds");
    assert_eq!(adopted.len(), 1, "{adopted:?}");
    assert_eq!(
        adopted[0].next,
        super::super::Next::Finished(Rest {
            run: RunStatus::Failed,
            position: Some(1),
            failure: None,
        })
    );
    let row = other.orch.run(run).await;
    assert_eq!(
        (row.status, row.failure.as_deref()),
        (RunStatus::Failed, Some(sentence.as_str()))
    );
    assert_eq!(other.orch.item(f.umbrella).await.status, Status::Blocked);
    assert!(one_run_per_item(&f, run).await.is_empty());
}

/// S12: a waiting parent's cancel cancels its queued children at once and asks its running
/// one's box to; the parent and its subgraph row end `cancelled`.
#[tokio::test]
async fn cancelling_a_waiting_parent_cancels_its_children() {
    let f = family(Shape::default()).await;
    let (run, _) = start(&f).await;
    let running = child_of(&f, run, f.kids[0]).await;
    let now = f.harness.orch.clock.now();
    assert!(
        store(&f)
            .transition_run(running.id, RunStatus::Queued, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    let outcome = f
        .harness
        .dispatch(Command::CancelRun { run })
        .await
        .expect("a waiting run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { ref rest } if rest.run == RunStatus::Cancelled),
        "{outcome:?}"
    );
    assert_eq!(f.harness.orch.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(kids_step(&f, run).await.status, StepStatus::Cancelled);
    for kid in &f.kids[1..] {
        assert_eq!(child_of(&f, run, *kid).await.status, RunStatus::Cancelled);
    }
    assert_eq!(
        child_of(&f, run, f.kids[0]).await.status,
        RunStatus::Running,
        "a running child is its box's to cancel"
    );
    let again = store(&f)
        .request_cancel(running.id, f.harness.orch.user(), running.driver())
        .await
        .expect("MemStore takes the request");
    assert!(
        matches!(again, CancelRequest::AlreadyPending(_)),
        "the cascade asked for the cancel: {again:?}"
    );
    assert_eq!(one_run_per_item(&f, run).await.len(), 3);
}

/// S12: a parent another branch fails cancels its live children.
#[tokio::test]
async fn a_parent_that_fails_elsewhere_cancels_its_live_children() {
    let f = family(Shape {
        side: true,
        ..Shape::default()
    })
    .await;
    let orch = &f.harness.orch;
    orch.script("side", 1, ScriptedStep::failing(StopReason::Refusal));
    let hold = orch.hold_sessions(&[("side", 1)]);
    let run = enqueue(&f).await;
    let (rest, ()) = tokio::join!(claim(&f, run), async {
        hold.live(1).await;
        while children(&f, run).await.len() < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        hold.release();
    });
    let rest = rest.expect("the walk rests");
    assert_eq!(rest.run, RunStatus::Failed, "{rest:?}");
    assert_eq!(orch.run(run).await.status, RunStatus::Failed);
    let runs = one_run_per_item(&f, run).await;
    assert_eq!(runs.len(), 3);
    assert!(
        runs.iter()
            .all(|child| child.status == RunStatus::Cancelled),
        "{runs:?}"
    );
}

/// S3: a waiting run under a workspace stop is not woken; the resume lets it wake.
#[tokio::test]
async fn a_waiting_run_under_a_workspace_stop_is_not_woken() {
    let f = family(Shape {
        workspace: Some(ids::WORKSPACE_PLATFORM),
        ..Shape::default()
    })
    .await;
    let (run, at) = start(&f).await;
    assert_eq!(at.run, RunStatus::Waiting);
    walk_children(&f, run).await;
    let orch = &f.harness.orch;
    store(&f)
        .stop_workspace(
            ids::WORKSPACE_PLATFORM,
            StopMode::Graceful,
            orch.user(),
            orch.clock.now(),
        )
        .await
        .expect("the workspace stops");
    let before = orch.steps(run).await;
    assert_eq!(wake(&f, run).await, None);
    assert_eq!(orch.run(run).await.status, RunStatus::Waiting);
    assert_eq!(orch.steps(run).await, before, "nothing written");
    assert!(
        store(&f)
            .resume_workspace(ids::WORKSPACE_PLATFORM)
            .await
            .expect("the workspace resumes")
    );
    assert_eq!(
        wake(&f, run).await.map(|rest| rest.run),
        Some(RunStatus::Done)
    );
}

/// S9: the parent's scope is the whole primary repo, and its child's too; the waiting
/// parent does not refuse its own child.
#[tokio::test]
async fn a_child_shares_its_parents_repo_without_overlap() {
    let f = family(Shape::default()).await;
    let (run, _) = start(&f).await;
    let parent = f.harness.orch.run(run).await;
    assert_eq!(parent.repo_scope.len(), 1, "the whole primary repo");
    let child = child_of(&f, run, f.kids[0]).await;
    assert_eq!(child.repo_scope, parent.repo_scope);
    assert_eq!(
        claim(&f, child.id)
            .await
            .expect("no overlap with its parent")
            .run,
        RunStatus::Done
    );
}

/// A tracing writer the case reads back.
#[derive(Clone, Default)]
struct LogBuffer(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// S12: the waiting rest closes the follow-ups and `wait_run` releases the lease, so the
/// walk's release releases nothing and warns nothing, and the wake takes a lease of its
/// own that holds.
#[tokio::test]
async fn a_waiting_rest_releases_nothing_and_warns_nothing() {
    let f = family(Shape::default()).await;
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let logs = logs.clone();
            move || logs.clone()
        })
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let (run, at) = {
        let _guard = tracing::subscriber::set_default(subscriber);
        start(&f).await
    };
    assert_eq!(at.run, RunStatus::Waiting);
    let captured = String::from_utf8_lossy(
        &logs
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    assert!(
        !captured.lines().any(|line| line.contains(" WARN ")),
        "{captured}"
    );
    walk_children(&f, run).await;
    let orch = &f.harness.orch;
    let ttl = TimeDelta::seconds(60);
    assert_eq!(
        store(&f)
            .wake_run(run, ids::BOX, orch.owner(), ttl)
            .await
            .expect("MemStore takes the wake"),
        Claim::Admitted
    );
    assert!(
        store(&f)
            .refresh_lease(run, orch.owner(), ttl)
            .await
            .expect("MemStore takes the refresh"),
        "the wake's lease holds"
    );
}
