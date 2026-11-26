//! A stale write stops the walk: candidate, step and judge starts, missing inputs and the gate.

use super::*;

/// Plan D125: failing a group before a token spends a `pending -> running` per candidate, and
/// one that answers `Ok(false)` means another writer moved that row. The walk stops there with
/// `StaleWrite`: it neither fails the run nor cleans it up. The walk's stale read is the
/// parked `prd` row seen as `pending`; the store holds it at `awaiting_approval`.
#[tokio::test]
async fn a_stale_candidate_stops_the_group_failure_before_the_run_is_failed() {
    let harness = Harness::new().await;
    let (run, step) = started(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let mut stale = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|candidate| candidate.id == step)
        .expect("the parked step exists");
    stale.status = StepStatus::Pending;
    let cleanups = harness.orch.isolator.cleanups();
    harness_engine!(harness.orch, engine);

    let refused = engine
        .fail_group_before_a_token(
            &row,
            &snapshot.phases[0],
            &[&stale],
            RunFailure::MissingInput("spec".to_owned()),
            false,
        )
        .await
        .expect_err("the candidate's compare-and-set found the row moved");
    let EngineError::StaleWrite {
        run: stopped,
        row: named,
        from,
        to,
    } = &refused
    else {
        panic!("a stale candidate is a `StaleWrite`, not {refused}");
    };
    assert_eq!(*stopped, run);
    assert_eq!(
        (named.as_str(), from.as_str(), to.as_str()),
        (format!("step {step}").as_str(), "pending", "running")
    );
    let after = harness.orch.run(run).await;
    assert_eq!(
        after.status,
        RunStatus::AwaitingApproval,
        "the run is not failed"
    );
    assert_eq!(after.failure, None);
    assert_eq!(harness.orch.isolator.cleanups(), cleanups, "nor cleaned up");
}

/// The parked `prd` row of a started run as a stale read would hold it: `pending`, while the
/// store holds it at `awaiting_approval`. A `pending -> running` on it answers `Ok(false)`.
async fn stale_pending(
    harness: &Harness,
    run: htui_core::model::RunId,
    step: StepId,
) -> htui_core::model::RunStep {
    let mut stale = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|candidate| candidate.id == step)
        .expect("the parked step exists");
    stale.status = StepStatus::Pending;
    stale
}

/// Plan D144's shared tail: `refused` is the stale `pending -> running` of `step`, and the
/// store still holds the step and the run where the park left them.
async fn assert_stale_start(
    harness: &Harness,
    run: htui_core::model::RunId,
    step: StepId,
    refused: &EngineError,
) {
    let EngineError::StaleWrite {
        run: stopped,
        row,
        from,
        to,
    } = refused
    else {
        panic!("a stale start is a `StaleWrite`, not {refused}");
    };
    assert_eq!(*stopped, run);
    assert_eq!(
        (row.as_str(), from.as_str(), to.as_str()),
        (format!("step {step}").as_str(), "pending", "running")
    );
    let steps = harness.orch.steps(run).await;
    assert_eq!(steps.len(), 1, "no row was added: {steps:?}");
    assert_eq!(steps[0].status, StepStatus::AwaitingApproval);
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval
    );
}

/// Plan D144 (review L-c): the walk's `pending -> running` is a compare-and-set on the walk's
/// path like any other. `Ok(false)` means another writer moved the row the walk read, so the
/// walk stops with `StaleWrite` rather than re-deriving and walking on.
#[tokio::test]
async fn a_stale_step_start_is_a_stale_write() {
    let harness = Harness::new().await;
    let (run, step) = started(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let stale = stale_pending(&harness, run, step).await;
    harness_engine!(harness.orch, engine);

    let refused = engine
        .walk_step(&row, &snapshot, stale, &snapshot.phases[0])
        .await
        .expect_err("the step's compare-and-set found the row moved");
    assert_stale_start(&harness, run, step, &refused).await;
}

/// Plan D144 (review L-c): a fan-out candidate's `pending -> running` answering `Ok(false)` is
/// `StaleWrite`, not a candidate silently skipped while its siblings run on.
#[tokio::test]
async fn a_stale_candidate_start_is_a_stale_write() {
    let harness = Harness::new().await;
    let (run, step) = started(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let phase = &snapshot.phases[0];
    let stale = stale_pending(&harness, run, step).await;
    harness_engine!(harness.orch, engine);
    let item = row.item_id.expect("the run has an item");
    let prompt = engine
        .assemble_prompt(&row, &snapshot, &stale, phase, item, None, false, None)
        .await
        .expect("the prompt's reads succeed")
        .expect("`prd` needs no input");

    let refused = engine
        .run_candidate(super::super::CandidateStage {
            run: &row,
            snapshot: &snapshot,
            phase,
            step: &stale,
            prompt: Some(&prompt),
            base: &BTreeMap::new(),
            persona: None,
            reads_verdict: false,
            live_siblings: false,
        })
        .await
        .expect_err("the candidate's compare-and-set found the row moved");
    assert_stale_start(&harness, run, step, &refused).await;
}

/// Plan D144 (review L-c): the judge's `pending -> running` answering `Ok(false)` is
/// `StaleWrite`. Here the judge is a crash's leftover row reused as `existing`, read `pending`
/// while another writer moved it.
#[tokio::test]
async fn a_stale_judge_start_is_a_stale_write() {
    let harness = Harness::new().await;
    let (run, step) = started(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let stale = stale_pending(&harness, run, step).await;
    harness_engine!(harness.orch, engine);

    let refused = engine
        .run_judge(
            &row,
            &snapshot,
            &snapshot.phases[0],
            1,
            Vec::new(),
            Some(stale),
        )
        .await
        .expect_err("the judge's compare-and-set found the row moved");
    assert_stale_start(&harness, run, step, &refused).await;
}

/// Plan D144 (review L-c): stage 3's missing input fails the step `running -> failed`, and
/// that answering `Ok(false)` means another writer moved the step this walk moved to
/// `running`. The walk stops with `StaleWrite` rather than re-deriving: the run is neither
/// failed nor cleaned up. The stale read is the parked `prd` row, held at `awaiting_approval`.
#[tokio::test]
async fn a_stale_missing_input_failure_is_a_stale_write() {
    let harness = Harness::new().await;
    let (run, step) = started(&harness).await;
    let row = harness.orch.run(run).await;
    let snapshot = snapshot_of(&harness, run).await;
    let mut stale = stale_pending(&harness, run, step).await;
    stale.status = StepStatus::Running;
    let cleanups = harness.orch.isolator.cleanups();
    harness_engine!(harness.orch, engine);

    let refused = engine
        .fail_before_a_token(&row, &stale, &snapshot.phases[0], "spec".to_owned())
        .await
        .expect_err("the failure's compare-and-set found the row moved");
    let EngineError::StaleWrite {
        run: stopped,
        row: named,
        from,
        to,
    } = &refused
    else {
        panic!("a stale failure is a `StaleWrite`, not {refused}");
    };
    assert_eq!(*stopped, run);
    assert_eq!(
        (named.as_str(), from.as_str(), to.as_str()),
        (format!("step {step}").as_str(), "running", "failed")
    );
    let after = harness.orch.run(run).await;
    assert_eq!(
        after.status,
        RunStatus::AwaitingApproval,
        "the run is not failed"
    );
    assert_eq!(after.failure, None);
    assert_eq!(harness.orch.isolator.cleanups(), cleanups, "nor cleaned up");
}

/// Plan D125 (review H1), end to end: after the session, and before the settle, a stranger's
/// sweep fails `prd` attempt 1 (`interrupt_step`), as it may once this walk's lease lapsed.
/// The stale walk reaches the gate's `running -> done`, reads `Ok(false)`, and stops with
/// `StaleWrite`: no reconcile of attempt 1, no attempt 2 of its own, and the run is not failed
/// by this walk.
#[tokio::test]
async fn a_stale_walk_stops_at_the_gate_and_never_reconciles() {
    /// The harness's own sink, then the stranger's interruption of the step just finished.
    struct Stranger<'o>(&'o FakeOrchestrator);
    impl super::super::SessionSink for Stranger<'_> {
        async fn after_done(
            &self,
            item: htui_core::model::ItemId,
            step: &htui_core::model::RunStep,
            phase: &SnapshotPhase,
            key: &SessionKey<'_>,
            done: &htui_agent::event::DoneEvent,
        ) -> Result<(), htui_core::store::StoreError> {
            super::super::SessionSink::after_done(self.0, item, step, phase, key, done).await?;
            assert!(
                self.0
                    .store
                    .interrupt_step(step.id, "interrupted", self.0.clock.now())
                    .await?,
                "the stranger fails the running step"
            );
            Ok(())
        }
    }

    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            phase.gate = Gate::Never;
        })
        .await;
    let graphs = harness.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let parts = super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    let stranger = Stranger(&harness.orch);
    let engine = super::super::Engine::new(super::super::EngineParts {
        store: parts.store,
        graphs: parts.graphs,
        isolator: parts.isolator,
        verifier: parts.verifier,
        clock: parts.clock,
        selector: parts.selector,
        sink: &stranger,
        driver: parts.driver,
        policy: &super::super::ask_policy,
        control: &super::super::never_cancelled,
        scrubber: parts.scrubber,
        secrets: parts.secrets,
        app: parts.app,
        box_profile: parts.box_profile,
        box_id: parts.box_id,
        owner: parts.owner,
        dead_walks: parts.dead_walks,
        user: parts.user,
        tails: super::super::Tails::Walk,
        tools: None,
        targets: None,
        components: None,
    });

    let refused = engine
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("the gate's compare-and-set found the step moved");
    let EngineError::StaleWrite { run, row, from, to } = &refused else {
        panic!("a stale walk is a `StaleWrite`, not {refused}");
    };
    let steps = harness.orch.steps(*run).await;
    assert_eq!(
        steps.len(),
        1,
        "no attempt 2 of the stale walk's own: {steps:?}"
    );
    let prd = &steps[0];
    assert_eq!(
        (row.as_str(), from.as_str(), to.as_str()),
        (format!("step {}", prd.id).as_str(), "running", "done")
    );
    assert_eq!(
        prd.status,
        StepStatus::Failed,
        "the stranger's `failed` stands"
    );
    assert!(
        harness.orch.isolator.reconciles().is_empty(),
        "attempt 1 is never merged"
    );
    let row = harness.orch.run(*run).await;
    assert_eq!(row.status, RunStatus::Running, "not this walk's run to end");
    assert_eq!(row.failure, None);
}
