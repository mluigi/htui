//! The walk's end: the driver factory, the production sink, run clean-up and the reconcile parks.

use super::*;

/// The driver factory's contract: one driver per `(phase, attempt)`, because `FakeDriver`
/// plays its script once (blueprint H-12).
#[tokio::test]
async fn the_driver_factory_carries_the_phase_and_the_attempt() {
    let orch = FakeOrchestrator::demo();
    orch.script("implement", 2, ScriptedStep::failing(StopReason::Refusal));
    let first = orch.driver_for("implement", 1);
    let second = orch.driver_for("implement", 2);
    assert_eq!(first.name(), "fake");
    assert_eq!(second.name(), "fake");
    assert_ne!(
        format!("{:?}", first.caps()),
        format!("{:?}", DriverCaps::default()),
        "the demo harness hands out full capabilities"
    );
    assert!(
        !std::ptr::eq(std::ptr::from_ref(&first), std::ptr::from_ref(&second)),
        "two attempts are two drivers"
    );
}

/// A `MemStore` with no run is a `NotFound`, not a panic — the walk never assumes a row.
#[tokio::test]
async fn an_unknown_run_is_not_found() {
    let harness = Harness::new().await;
    let refused = harness
        .resume(htui_core::model::RunId::new())
        .await
        .expect_err("no such run");
    assert!(matches!(
        refused,
        EngineError::Store(htui_core::store::StoreError::NotFound { entity: "run", .. })
    ));
    let _: &MemStore = &harness.orch.store;
}

/// `NoSink` is production's answer: the engine writes no document, ever (plan D13).
#[tokio::test]
async fn the_production_sink_writes_nothing() {
    use super::super::SessionSink as _;
    let orch = FakeOrchestrator::demo();
    let before = orch
        .store
        .documents(ids::HTUI_FEAT_1)
        .await
        .expect("MemStore never fails a read")
        .len();
    let steps = harness_steps();
    NoSink
        .after_done(
            ids::HTUI_FEAT_1,
            &steps,
            &phase_of(&orch).await,
            &SessionKey::of(&steps),
            &htui_agent::event::DoneEvent {
                stop_reason: StopReason::EndTurn,
            },
        )
        .await
        .expect("`NoSink` never fails");
    assert_eq!(
        orch.store
            .documents(ids::HTUI_FEAT_1)
            .await
            .expect("MemStore never fails a read")
            .len(),
        before
    );
}

/// Walks `FEAT-3` to `done` by approving every gate it parks at.
///
/// # Panics
/// When a position never parks, which is what the caller is asserting it did.
async fn walk_to_done(harness: &Harness) -> htui_core::model::RunId {
    harness.free_feat_3().await;
    let CommandOutcome::Started { run, .. } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };
    for position in 0..4 {
        let steps = harness.orch.steps(run).await;
        let step = steps
            .iter()
            .find(|step| step.position == position && step.status == StepStatus::AwaitingApproval)
            .expect("the walk parked at this position");
        harness
            .dispatch(Command::AnswerGate {
                run,
                step: step.id,
                answer: GateAnswer::Approved,
            })
            .await
            .expect("the step produced its document");
    }
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Done);
    run
}

/// Plan D36: `Isolator::cleanup` had no caller anywhere until this milestone, and the rule is
/// "after every terminal `finish_run`, once".
///
/// Once and not four times: ANA-2 invariant 6 (`docs/ANA-2.md:128-131`) forbids cleaning up at
/// step end, because the next attempt of a superseded step reads the tree the last one left.
#[tokio::test]
async fn a_finished_run_is_cleaned_up_once() {
    let harness = Harness::new().await;
    let _run = walk_to_done(&harness).await;
    assert_eq!(
        harness.orch.isolator.cleanups(),
        1,
        "one run, one cleanup, at the end"
    );
}

/// Blueprint H-2: a `reconcile` error lands on a step that is already `done`, and `fail_hard`
/// moves `running -> failed` only — `done -> failed` is illegal (`model/run.rs`).
///
/// So every `reconcile` failure parks the run instead: the step stays `done`, the run goes to
/// `awaiting_approval` (the item reads `needs you`), and the reason is an `item_note` a human
/// reads (F-G, R-7).
/// The run is **not** terminal, so nothing is cleaned up.
#[tokio::test]
async fn a_reconcile_refusal_parks_the_run_with_the_step_done() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
    harness.orch.isolator.refuse_reconcile("dirty_primary_tree");

    let CommandOutcome::Started { run, rest } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("the walk starts")
    else {
        panic!("`StartRun` answers `Started`");
    };

    assert_eq!(
        (rest.run, rest.position, rest.failure),
        (RunStatus::AwaitingApproval, Some(0), None),
        "a parked run's `failure` stays NULL; the reason is the note"
    );
    let steps = harness.orch.steps(run).await;
    assert_eq!(steps.len(), 1);
    assert_eq!(
        steps[0].status,
        StepStatus::Done,
        "the step settled and passed its gate before `reconcile` ran"
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval
    );
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou
    );
    let notes: Vec<String> = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| note.body)
        .collect();
    assert!(
        notes.iter().any(|body| body.contains("dirty_primary_tree")),
        "ANA-2 invariant 7: the reason is on the item: {notes:?}"
    );
    assert_eq!(
        harness.orch.isolator.cleanups(),
        0,
        "a parked run is not terminal, so its trees stay"
    );
}

/// Blueprint H-2's other half: a `reconcile` that failed rather than refused parks too.
///
/// `IsolateError::Git` is a sentence about the verb and not about the tree — an `index.lock`
/// that outlived D39's three retries, a hook that exited non-zero — and there is still no
/// status a `done` step could be failed into. A run parked with the sentence keeps everything
/// and tells the human what the primary is in; a run failed would have to lie about the step.
#[tokio::test]
async fn a_reconcile_that_failed_parks_with_the_git_sentence() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
    harness
        .orch
        .isolator
        .fail_reconcile("git merge: Unable to create '.git/index.lock': File exists");

    let CommandOutcome::Started { run, rest } = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect("a `reconcile` failure is never re-raised")
    else {
        panic!("`StartRun` answers `Started`");
    };

    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(
        harness.orch.steps(run).await[0].status,
        StepStatus::Done,
        "`done -> failed` is illegal, which is the whole reason this parks"
    );
    let notes: Vec<String> = harness
        .orch
        .store
        .notes(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| note.body)
        .collect();
    assert!(
        notes
            .iter()
            .any(|body| body.contains("git merge: Unable to create")),
        "the verb's own sentence survives to the item: {notes:?}"
    );
}

/// The other terminal path plan D36 names: a step that never settled at all.
///
/// `fail_hard` ends the run, so the trees it made have to go the same way a finished run's do.
#[tokio::test]
async fn a_hard_failure_still_cleans_up() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .orch
        .script("prd", 1, ScriptedStep::refusing_to_start("no binary"));

    let refused = harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("a driver that cannot start is re-raised after the settle");
    assert!(matches!(refused, EngineError::Driver(_)), "{refused}");
    assert_eq!(
        harness.orch.isolator.cleanups(),
        1,
        "plan D36: after every terminal `finish_run`, `fail_hard`'s included"
    );
}

fn harness_steps() -> htui_core::model::RunStep {
    htui_core::fixtures::demo_data()
        .steps
        .into_iter()
        .find(|step| step.run_id == ids::RUN_1 && step.position == 0)
        .expect("RUN_1 has a step at position 0")
}

async fn phase_of(orch: &FakeOrchestrator) -> SnapshotPhase {
    let item = orch
        .store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds FEAT-1");
    crate::graph::resolve(
        &orch.store,
        &orch.graphs(),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        orch.box_id(),
        None,
    )
    .await
    .expect("the stand-in supplies rung 1")
    .snapshot
    .phases
    .remove(0)
}
