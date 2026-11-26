//! `Engine::settle_walk`'s cut writes, driven over a walk end the scheduler would hand it.

use htui_core::fixtures::ids;
use htui_core::model::{
    GraphSnapshot, RunMode, RunStatus, SnapshotCandidate, StepRole, StepStatus,
};
use htui_core::store::mem::MemFault;
use htui_core::store::{ReadStore as _, StoreError, WriteStore as _};

use super::{Engine, SessionKey, WalkEnd};
use crate::command::{Command, CommandOutcome, EngineError};
use crate::fake::FakeOrchestrator;
use crate::isolate::Clock as _;

/// FEAT-3 started and parked at `prd`'s gate, then failed by hand: a terminal run over an
/// unsettled row, the state a node's terminal write leaves its live sibling in.
async fn failed_over_a_parked_row(orch: &FakeOrchestrator) -> htui_core::model::RunId {
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    let CommandOutcome::Started { run, .. } = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the item is open and the box admits the run")
    else {
        panic!("`StartRun` answers `Started`");
    };
    assert_eq!(
        orch.steps(run)
            .await
            .iter()
            .map(|step| step.status)
            .collect::<Vec<_>>(),
        [StepStatus::AwaitingApproval],
        "`prd` parks at its gate"
    );
    orch.store
        .finish_run(run, RunStatus::Failed, Some("boom"), orch.clock.now())
        .await
        .expect("a parked run can be finished");
    run
}

async fn settle(
    orch: &FakeOrchestrator,
    run: htui_core::model::RunId,
    end: WalkEnd,
) -> Result<crate::command::Rest, EngineError> {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = Engine::new(
        super::fake_parts(orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );
    engine.settle_walk(run, end).await
}

/// A node ended the run and then answered an error (a write after its terminal one failed)
/// while a sibling was cut: the error is raised **and** the cut rows are still cancelled,
/// since the run (re-read) is terminal (§3.6 step 4 keys on the row, not on a terminal rest).
#[tokio::test]
async fn an_error_after_the_end_still_cancels_the_cut_rows() {
    let orch = FakeOrchestrator::demo();
    let run = failed_over_a_parked_row(&orch).await;
    let settled = settle(
        &orch,
        run,
        WalkEnd {
            error: Some(EngineError::Stalled { run, passes: 1 }),
            ender: Some(1),
            cut: true,
            ..WalkEnd::default()
        },
    )
    .await;
    assert!(
        matches!(settled, Err(EngineError::Stalled { .. })),
        "the error is raised: {settled:?}"
    );
    assert_eq!(
        orch.steps(run)
            .await
            .iter()
            .map(|step| step.status)
            .collect::<Vec<_>>(),
        [StepStatus::Cancelled],
        "no row waits on a finished run"
    );
    let notes = orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    assert!(
        notes
            .iter()
            .any(|note| note.body == "step `prd` attempt 1 cancelled: the run ended at `plan`"),
        "{notes:?}"
    );
}

/// [`failed_over_a_parked_row`] with a second unsettled row: `plan`'s `pending` attempt 1, as
/// a sibling's `Create` leaves it.
async fn failed_over_two_unsettled_rows(orch: &FakeOrchestrator) -> htui_core::model::RunId {
    let run = failed_over_a_parked_row(orch).await;
    orch.store
        .create_step(htui_core::model::NewRunStep {
            id: htui_core::model::StepId::new(),
            run_id: run,
            position: 1,
            attempt: 1,
            fanout_index: 0,
            phase_name: "plan".to_owned(),
            agent_id: None,
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("a pending row under the ended run");
    run
}

/// An engine over `$orch`'s parts, bound to `$engine`.
macro_rules! with_engine {
    ($orch:expr, $engine:ident) => {
        let graphs = $orch.graphs();
        let driver =
            |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| $orch.driver_for_key(key);
        let scrubber = crate::secrets::RunSecrets::new($orch.secret_source());
        let $engine = Engine::new(
            super::fake_parts(&$orch, &graphs, &driver, &scrubber)
                .await
                .expect("the harness has a box"),
        );
    };
}

fn statuses(steps: &[htui_core::model::RunStep]) -> Vec<StepStatus> {
    steps.iter().map(|step| step.status).collect()
}

/// MOD-138 M3 R1 (review finding 3): the cut writes are best-effort. A store error on one
/// row's note (here every note: the run row names an item the store does not hold) is raised
/// after the loop, and every unsettled row is still cancelled rather than stranded under the
/// terminal run.
#[tokio::test]
async fn a_failed_cut_write_does_not_strand_the_next_row() {
    let orch = FakeOrchestrator::demo();
    let run = failed_over_two_unsettled_rows(&orch).await;
    with_engine!(orch, engine);
    let mut forged = engine.run(run).await.expect("the run reads");
    forged.item_id = Some(htui_core::model::ItemId::new());
    let cut = engine.cancel_unsettled(&forged, Some(2)).await;
    assert!(
        matches!(cut, Err(EngineError::Store(_))),
        "the first note's error is raised: {cut:?}"
    );
    assert_eq!(
        statuses(&orch.steps(run).await),
        [StepStatus::Cancelled, StepStatus::Cancelled],
        "the loop went on past the failed write"
    );
}

/// MOD-138 M3 R1 (review finding 3, R-25): the manual `Cleanup` of a terminal run settles the
/// rows a failed cut left behind, with the cut's note, and cleans up the trees once.
#[tokio::test]
async fn a_cleanup_retry_settles_the_rows_a_failed_cut_left() {
    let orch = FakeOrchestrator::demo();
    let run = failed_over_two_unsettled_rows(&orch).await;
    with_engine!(orch, engine);
    engine.cleanup_run(run).await.expect("the retry succeeds");
    assert_eq!(
        statuses(&orch.steps(run).await),
        [StepStatus::Cancelled, StepStatus::Cancelled]
    );
    let notes = orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    for phase in ["prd", "plan"] {
        let body = format!("step `{phase}` attempt 1 cancelled: the run ended at an earlier node");
        assert!(
            notes.iter().any(|note| note.body == body),
            "{body}\n{notes:?}"
        );
    }
    assert_eq!(orch.isolator.cleanups(), 1);

    engine
        .cleanup_run(run)
        .await
        .expect("a second retry succeeds");
    assert_eq!(
        orch.isolator.cleanups(),
        2,
        "the trees are retried; no row is left to settle"
    );
}

/// MOD-138 M3 R1 (review finding 3, repair 1): one row's failed move strands no other row.
/// `prd`'s `transition_step` answers `Unreachable`; `plan`'s row is still cancelled, the error
/// is raised after the loop, and the manual `Cleanup` then settles `prd`'s row.
#[tokio::test]
async fn a_failed_cut_move_does_not_strand_the_next_row() {
    let orch = FakeOrchestrator::demo();
    let run = failed_over_two_unsettled_rows(&orch).await;
    with_engine!(orch, engine);
    let prd = orch.steps(run).await[0].id;
    orch.store.set_fault(MemFault::TransitionStep(prd), true);
    let row = engine.run(run).await.expect("the run reads");
    let cut = engine.cancel_unsettled(&row, Some(1)).await;
    assert!(
        matches!(cut, Err(EngineError::Store(StoreError::Unreachable(_)))),
        "the failed move is raised: {cut:?}"
    );
    assert_eq!(
        statuses(&orch.steps(run).await),
        [StepStatus::AwaitingApproval, StepStatus::Cancelled],
        "the loop went on past the failed move"
    );
    orch.store.set_fault(MemFault::TransitionStep(prd), false);
    engine.cleanup_run(run).await.expect("the retry succeeds");
    assert_eq!(
        statuses(&orch.steps(run).await),
        [StepStatus::Cancelled, StepStatus::Cancelled]
    );
}

/// MOD-138 M3 R1 (review finding 3(a), repair 1): the cut writes do not depend on the owed
/// cleanup's reads. A walk deferred its cleanup beside a live sibling (A4), and the cleanup's
/// `step_trees` read fails at the walk's end: the unsettled row is still cancelled, and the
/// read's error is raised once the cut ran.
#[tokio::test]
async fn a_failed_owed_cleanup_still_cancels_the_cut_rows() {
    let orch = FakeOrchestrator::demo();
    let run = failed_over_a_parked_row(&orch).await;
    with_engine!(orch, engine);
    let _scope = engine.walks.open(run);
    engine.walks.set_in_flight(run, 2);
    assert!(engine.walks.defer_cleanup(run), "the cleanup is owed");
    orch.store.set_fault(MemFault::StepTrees, true);
    let settled = engine
        .settle_walk(
            run,
            WalkEnd {
                terminal: Some(crate::command::Rest {
                    run: RunStatus::Failed,
                    position: Some(1),
                    failure: None,
                }),
                ender: Some(1),
                concurrent: true,
                ..WalkEnd::default()
            },
        )
        .await;
    orch.store.set_fault(MemFault::StepTrees, false);
    assert!(
        matches!(settled, Err(EngineError::Store(StoreError::Unreachable(_)))),
        "the cleanup's read error is raised: {settled:?}"
    );
    assert_eq!(
        statuses(&orch.steps(run).await),
        [StepStatus::Cancelled],
        "the cut ran although the cleanup failed"
    );
    assert_eq!(
        orch.isolator.cleanups(),
        0,
        "the cleanup never reached the isolator"
    );
}

/// MOD-138 M3 R1 (review finding 3, repair 1): the manual `Cleanup` of a terminal run whose
/// snapshot does not decode still settles its rows and answers `Ok`; the snapshot only names
/// the ender, and a cut that cannot read it names "an earlier node".
#[tokio::test]
async fn a_cleanup_retry_needs_no_readable_snapshot() {
    let orch = FakeOrchestrator::demo();
    let parked = failed_over_a_parked_row(&orch).await;
    let mut snapshot: GraphSnapshot = serde_json::from_value(
        orch.run(parked)
            .await
            .graph_snapshot
            .expect("the walk wrote a snapshot"),
    )
    .expect("the engine wrote a `GraphSnapshot`");
    snapshot.v = 99;
    let run = htui_core::model::RunId::new();
    orch.store
        .create_run(htui_core::model::NewRun {
            workspace_id: None,
            id: run,
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: orch.user(),
            graph_snapshot: snapshot,
            repo_scope: Vec::new(),
            queued_at: orch.clock.now(),
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("MemStore creates the run");
    orch.store
        .finish_run(run, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("a queued run is cancellable");
    with_engine!(orch, engine);
    engine
        .cleanup_run(run)
        .await
        .expect("a run with no row to settle is cleaned up");
    let pending = |phase: &str, position: i32| htui_core::model::NewRunStep {
        id: htui_core::model::StepId::new(),
        run_id: run,
        position,
        attempt: 1,
        fanout_index: 0,
        phase_name: phase.to_owned(),
        agent_id: None,
        model: None,
        role: StepRole::Step,
        parent_step_id: None,
        node_key: None,
    };
    orch.store
        .create_step(pending("prd", 0))
        .await
        .expect("a pending row under the ended run");
    engine
        .cleanup_run(run)
        .await
        .expect("the retry settles the row without the snapshot");
    orch.store
        .create_step(pending("plan", 1))
        .await
        .expect("a second pending row");
    let row = engine.run(run).await.expect("the run reads");
    engine
        .cancel_unsettled(&row, Some(1))
        .await
        .expect("a named ender over an unreadable snapshot falls back");
    assert_eq!(
        statuses(&orch.steps(run).await),
        [StepStatus::Cancelled, StepStatus::Cancelled]
    );
    let notes = orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read");
    for phase in ["prd", "plan"] {
        let body = format!("step `{phase}` attempt 1 cancelled: the run ended at an earlier node");
        assert!(
            notes.iter().any(|note| note.body == body),
            "{body}\n{notes:?}"
        );
    }
}

/// A linear walk (no cut, no park, never two futures in flight) writes nothing at its end,
/// whatever rows the run holds.
#[tokio::test]
async fn a_linear_end_writes_no_cut_rows() {
    let orch = FakeOrchestrator::demo();
    let run = failed_over_a_parked_row(&orch).await;
    let settled = settle(
        &orch,
        run,
        WalkEnd {
            error: Some(EngineError::Stalled { run, passes: 1 }),
            ender: Some(0),
            ..WalkEnd::default()
        },
    )
    .await;
    assert!(
        matches!(settled, Err(EngineError::Stalled { .. })),
        "{settled:?}"
    );
    assert_eq!(
        orch.steps(run)
            .await
            .iter()
            .map(|step| step.status)
            .collect::<Vec<_>>(),
        [StepStatus::AwaitingApproval],
        "a linear end writes no cut row"
    );
}

/// A walk that had two futures in flight and ended the run with nothing else in flight still
/// cancels the rows left unsettled (the sibling's `pending` row its `Create` wrote).
#[tokio::test]
async fn a_concurrent_end_with_nothing_in_flight_cancels_the_unsettled_rows() {
    let orch = FakeOrchestrator::demo();
    let run = failed_over_a_parked_row(&orch).await;
    let rest = crate::command::Rest {
        run: RunStatus::Failed,
        position: Some(1),
        failure: None,
    };
    let settled = settle(
        &orch,
        run,
        WalkEnd {
            terminal: Some(rest.clone()),
            ender: Some(1),
            concurrent: true,
            ..WalkEnd::default()
        },
    )
    .await;
    assert_eq!(settled.expect("the terminal rest is answered"), rest);
    assert_eq!(
        orch.steps(run)
            .await
            .iter()
            .map(|step| step.status)
            .collect::<Vec<_>>(),
        [StepStatus::Cancelled]
    );
}
