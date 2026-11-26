//! Stopping and adopting a walk: the sweep's adoption, the stop's writes and the guards.

use super::*;

/// MOD-4 plan D158 (R-12): a walk task of this process that died leaves its run `running`
/// under a live lease naming this process, which plan D88 keeps the sweep off. `mark` puts
/// it in the dead-walk set, so the next sweep gives the lease back and adopts it.
#[tokio::test]
async fn a_marked_dead_walk_is_adopted_by_the_next_sweep() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let run = leased_run(&harness).await;
    assert!(
        engine
            .sweep()
            .await
            .expect("the sweep runs")
            .iter()
            .all(|adopted| adopted.run != run),
        "plan D88: a live walk's lease is not this process's sweep's"
    );

    harness.orch.dead_walks.mark(run);
    assert!(harness.orch.dead_walks.contains(run));
    let swept = engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        swept,
        [super::super::Adopted {
            run,
            next: super::super::Next::Walk
        }],
        "the dead walk's lease was given back, so this process adopts the run"
    );
    assert!(!harness.orch.dead_walks.contains(run));
}

/// MOD-4 plan D189 (blueprint F-E): a run the fence holds is neither released by the
/// dead-walk pre-pass nor recovered; an adopted one it holds keeps the lease the adoption
/// took, which is this owner's, and nothing is written to it.
#[tokio::test]
async fn a_fenced_sweep_skips_a_held_run_and_keeps_its_lease() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let run = leased_run(&harness).await;
    harness.orch.dead_walks.mark(run);
    let before = harness.orch.run(run).await;

    let swept = engine
        .sweep_fenced(&Held(vec![run]))
        .await
        .expect("the sweep runs");
    assert!(swept.is_empty(), "{swept:?}");
    assert!(
        harness.orch.dead_walks.contains(run),
        "the pre-pass gave back no lease of a held run"
    );
    assert_eq!(harness.orch.run(run).await, before, "the run is untouched");

    // A second process, past the first one's lease: its sweep adopts the run, and its fence
    // holds it, so the recovery is skipped and the adopted lease stays this owner's.
    let other = Harness {
        orch: harness.orch.restarted(),
    };
    harness_engine!(other.orch, second);
    let swept = second
        .sweep_fenced(&Held(vec![run]))
        .await
        .expect("the sweep runs");
    assert!(swept.is_empty(), "a held run is not recovered: {swept:?}");
    assert!(
        other.orch.steps(run).await.is_empty(),
        "no recovery wrote to it"
    );
    second
        .take_lease(run)
        .await
        .expect("the adopted lease is this owner's, so the holder's take renews it");
    let refused = engine
        .take_lease(run)
        .await
        .expect_err("and no longer the first process's");
    assert!(
        matches!(refused, EngineError::LeaseHeld { .. }),
        "{refused}"
    );

    let swept = second
        .sweep_fenced(&Held(Vec::new()))
        .await
        .expect("the sweep runs");
    assert!(
        swept.is_empty(),
        "plan D88: once live, the lease is never this process's sweep's: {swept:?}"
    );
}

/// MOD-4 plan D189 with D88: the holder of a run a fenced sweep skipped may never take the
/// adopted lease (a command its guard refuses, or a walk past its release). Once the fence is
/// free and that lease has lapsed unused, this process's next sweep still adopts the run: the
/// skip put it in the dead-walk set, so the pre-pass gives the lease back first.
#[tokio::test]
async fn a_skipped_adopted_run_is_adopted_once_its_fence_is_free() {
    let harness = Harness::new().await;
    let run = leased_run(&harness).await;
    let other = Harness {
        orch: harness.orch.restarted(),
    };
    harness_engine!(other.orch, second);
    let swept = second
        .sweep_fenced(&Held(vec![run]))
        .await
        .expect("the sweep runs");
    assert!(swept.is_empty(), "a held run is not recovered: {swept:?}");

    // The holder gives the run up without taking the lease, which then lapses unused.
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    other.orch.clock.advance(ttl + TimeDelta::seconds(1));
    let swept = second
        .sweep_fenced(&Held(Vec::new()))
        .await
        .expect("the sweep runs");
    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [run],
        "the run is not stranded under this process's own lapsed lease"
    );
    assert!(!other.orch.dead_walks.contains(run));
}

/// MOD-4 plan D188 (blueprint F-D): an abandoned walk's guards are dropped and its lease is
/// given back, so this process's own sweep adopts the run at once; a release the store cannot
/// answer is remembered for the sweep, and nothing raises.
#[tokio::test]
async fn abandoned_releases_the_guards_and_the_lease() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let run = leased_run(&harness).await;

    engine.abandoned(run).await;
    assert_eq!(harness.orch.isolator.releases(), 1, "the run's guards");
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "the lease is given back"
    );
    let swept = engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [run]
    );

    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let run = leased_run(&harness).await;
    harness.orch.store.set_fault(MemFault::ReleaseLease, true);
    engine.abandoned(run).await;
    assert_eq!(
        harness.orch.dead_walks.runs(),
        [run],
        "an unanswered release waits for the sweep"
    );
}

// -- MOD-125 M2 D3: `Engine::settle_stop` ----------------------------------------------------

/// `FEAT-3` over a primary repo with `prd` ungated, its walk dropped inside `plan`'s session
/// after `prd` settled `done` (a stop's token drop), then [`super::Engine::abandoned`], as the
/// runtime runs it: the run `running`, its lease given back. Answers the run.
async fn preempted_in_plan(harness: &Harness) -> htui_core::model::RunId {
    harness.add_primary_repo().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
    let stalled = harness.orch.stall_after_done("plan", 1, None, false);
    let walk = harness.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    });
    match futures::future::select(Box::pin(walk), Box::pin(stalled.notified())).await {
        futures::future::Either::Left((outcome, _)) => {
            panic!("the walk finished instead of stalling: {outcome:?}")
        }
        futures::future::Either::Right(((), walk)) => drop(walk),
    }
    let run = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the dropped walk's run exists")
        .id;
    harness_engine!(harness.orch, engine);
    engine.abandoned(run).await;
    run
}

/// `settle_stop` answers `false` on `run` and writes nothing to it or its steps.
async fn assert_stop_writes_nothing(harness: &Harness, run: htui_core::model::RunId) {
    let (before, steps) = (harness.orch.run(run).await, harness.orch.steps(run).await);
    harness_engine!(harness.orch, engine);
    assert!(
        !engine
            .settle_stop(run)
            .await
            .expect("a run not this stop's answers `false`"),
        "nothing to settle"
    );
    assert_eq!(harness.orch.run(run).await, before, "the run is untouched");
    assert_eq!(harness.orch.steps(run).await, steps, "and its steps");
}

/// MOD-125 M2 D3: the preempted walk gave the lease back (`abandoned`); the stop retakes it,
/// settles the run and its running step `stopped` and gives it back in the same write. The
/// `done` step, the trees and the item's run stay: no `finish_run`, no `cleanup_walk`.
#[tokio::test]
async fn a_stop_retakes_the_released_lease_and_settles_run_and_step_stopped_keeping_the_trees() {
    let harness = Harness::new().await;
    let run = preempted_in_plan(&harness).await;
    assert_eq!(
        harness.orch.run(run).await.lease_expires_at,
        Some(harness.orch.clock.now()),
        "`abandoned` gave the lease back"
    );
    let before = harness.orch.steps(run).await;
    let running: Vec<_> = before
        .iter()
        .filter(|step| step.status == StepStatus::Running)
        .cloned()
        .collect();
    assert_eq!(running.len(), 1, "`plan` is live: {before:?}");
    assert!(
        before.iter().any(|step| step.status == StepStatus::Done),
        "`prd` settled `done`: {before:?}"
    );
    let plan = running[0].id;
    let trees = harness
        .orch
        .store
        .step_trees(plan)
        .await
        .expect("MemStore never fails a read");
    assert!(!trees.is_empty(), "`plan` recorded its tree");
    let releases = harness.orch.isolator.releases();
    harness_engine!(harness.orch, engine);

    assert!(
        engine.settle_stop(run).await.expect("the stop settles"),
        "the stop is this process's to write"
    );

    let row = harness.orch.run(run).await;
    assert_eq!(
        (row.status, row.finished_at, row.failure),
        (RunStatus::Stopped, None, None),
        "stopped, not finished"
    );
    let after = harness.orch.steps(run).await;
    assert_eq!(after.len(), before.len(), "no step was added");
    for step in &after {
        if step.id == plan {
            assert_eq!(step.status, StepStatus::Stopped, "the live step stops");
            assert_eq!(step.finished_at, None, "and is not finished");
        } else {
            assert_eq!(
                Some(step),
                before.iter().find(|row| row.id == step.id),
                "a settled step is untouched"
            );
        }
    }
    assert_eq!(
        harness
            .orch
            .store
            .step_trees(plan)
            .await
            .expect("MemStore never fails a read"),
        trees,
        "the trees stay"
    );
    assert_eq!(harness.orch.isolator.cleanups(), 0, "no `cleanup_walk`");
    assert_eq!(
        harness.orch.isolator.releases(),
        releases + 1,
        "the guards are released once more"
    );
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    assert!(
        !harness
            .orch
            .store
            .refresh_lease(run, harness.orch.owner(), ttl)
            .await
            .expect("MemStore refreshes"),
        "`stop_run` released the lease"
    );
    assert_eq!(
        harness.orch.state(ids::HTUI_FEAT_3).await,
        ItemState::Stopped,
        "the item reads its stopped run"
    );
}

/// MOD-125 M2 D3: a run that is not `running` — finished, cancelled, or stopped already — is
/// not the stop's: `false`, nothing written, no lease taken.
#[tokio::test]
async fn a_stop_of_a_run_that_finished_or_was_cancelled_writes_nothing() {
    let harness = Harness::new().await;
    let run = leased_run(&harness).await;
    harness
        .orch
        .store
        .finish_run(run, RunStatus::Done, None, harness.orch.clock.now())
        .await
        .expect("MemStore finishes the run");
    assert_stop_writes_nothing(&harness, run).await;

    let harness = Harness::new().await;
    let run = leased_run(&harness).await;
    let cancelled = harness
        .dispatch(Command::CancelRun { run })
        .await
        .expect("the cancel lands");
    assert!(
        matches!(cancelled, CommandOutcome::Cancelled { .. }),
        "{cancelled:?}"
    );
    assert_stop_writes_nothing(&harness, run).await;

    let harness = Harness::new().await;
    let run = leased_run(&harness).await;
    {
        harness_engine!(harness.orch, engine);
        assert!(
            engine
                .settle_stop(run)
                .await
                .expect("the first stop settles"),
            "the first stop writes"
        );
    }
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Stopped);
    assert_stop_writes_nothing(&harness, run).await;
}

/// MOD-125 M2 D3: a live lease another process holds, or a run executing on another box,
/// refuses the stop with nothing written: that process's poll applies it.
#[tokio::test]
async fn a_stop_while_another_owner_holds_the_lease_writes_nothing() {
    let harness = Harness::new().await;
    let run = leased_run(&harness).await;
    let store = &harness.orch.store;
    assert!(
        store
            .release_lease(run, harness.orch.owner())
            .await
            .expect("MemStore releases"),
        "the run's lease was this process's"
    );
    let stranger = uuid::Uuid::now_v7();
    assert!(
        store
            .take_lease(run, ids::BOX, stranger, TimeDelta::days(1))
            .await
            .expect("MemStore takes the lease"),
        "a stranger takes the free lease"
    );
    assert_stop_writes_nothing(&harness, run).await;
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Running);
    assert!(
        store
            .refresh_lease(run, stranger, TimeDelta::minutes(1))
            .await
            .expect("MemStore refreshes"),
        "the stranger still holds the lease"
    );

    let harness = Harness::new().await;
    let run = leased_run(&harness).await;
    assert!(
        harness
            .orch
            .store
            .release_lease(run, harness.orch.owner())
            .await
            .expect("MemStore releases")
    );
    let before = harness.orch.run(run).await;
    let graphs = harness.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let mut parts = super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    parts.box_id = htui_core::model::BoxId::new();
    let elsewhere = super::super::Engine::new(parts);
    assert!(
        !elsewhere
            .settle_stop(run)
            .await
            .expect("a run on another box answers `false`"),
        "not this box's run"
    );
    assert_eq!(harness.orch.run(run).await, before, "nothing was written");
}

/// MOD-125 M2 F7: a run that parked between the poll and the settle is taken (`take_lease`
/// takes a parked run) but not stopped; the lease the stop took goes back.
#[tokio::test]
async fn a_stop_of_a_run_that_parked_meanwhile_gives_the_lease_back() {
    let harness = Harness::new().await;
    let run = leased_run(&harness).await;
    let store = &harness.orch.store;
    assert!(
        store
            .transition_run(
                run,
                RunStatus::Running,
                RunStatus::AwaitingApproval,
                harness.orch.clock.now(),
            )
            .await
            .expect("MemStore takes the move"),
        "the run parked"
    );
    assert!(
        store
            .release_lease(run, harness.orch.owner())
            .await
            .expect("MemStore releases"),
        "the parking walk gave the lease back"
    );
    harness_engine!(harness.orch, engine);

    assert!(
        !engine
            .settle_stop(run)
            .await
            .expect("a parked run answers `false`"),
        "a parked run is not stopped"
    );

    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::AwaitingApproval
    );
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    assert!(
        !store
            .refresh_lease(run, harness.orch.owner(), ttl)
            .await
            .expect("MemStore refreshes"),
        "the lease the stop took went back"
    );
}

/// [`preempted_in_plan`] with the stop settled: the run `stopped` over its `stopped` `plan`
/// row, which recorded its trees. Answers the run row and the `plan` row.
async fn stopped_in_plan(harness: &Harness) -> (htui_core::model::Run, htui_core::model::RunStep) {
    let run = preempted_in_plan(harness).await;
    {
        harness_engine!(harness.orch, engine);
        assert!(
            engine.settle_stop(run).await.expect("the stop settles"),
            "the stop is this process's to write"
        );
    }
    let plan = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.status == StepStatus::Stopped)
        .expect("`plan` stopped");
    (harness.orch.run(run).await, plan)
}

/// MOD-125 M3 F1 (review M1): every fallible read of [`super::Engine::reopen_trees`] runs
/// before its `reacquire`. A read that fails after the guard was retaken would leak it: the
/// member's caller releases only the trees `reopen_trees` handed back, so under
/// `shared_serialized` the sibling's `prepare` would wait on the guard forever.
#[tokio::test]
async fn a_read_failing_while_trees_reopen_retakes_no_guard() {
    use htui_core::store::mem::MemFault;

    let harness = Harness::new().await;
    let (run, plan) = stopped_in_plan(&harness).await;
    let snapshot: GraphSnapshot = serde_json::from_value(
        run.graph_snapshot
            .clone()
            .expect("a graph run carries its snapshot"),
    )
    .expect("a v2 snapshot decodes");
    let phase = snapshot
        .phases
        .iter()
        .find(|phase| phase.name == plan.phase_name)
        .expect("the snapshot holds `plan`");
    let reacquires = harness.orch.isolator.reacquires();
    harness_engine!(harness.orch, engine);

    harness.orch.store.set_fault(MemFault::Repos, true);
    let reopened = engine.reopen_trees(&run, &plan, phase).await;
    harness.orch.store.set_fault(MemFault::Repos, false);

    assert!(
        matches!(
            reopened,
            Err(EngineError::Store(
                htui_core::store::StoreError::Unreachable(_)
            ))
        ),
        "{reopened:?}"
    );
    assert_eq!(
        harness.orch.isolator.reacquires(),
        reacquires,
        "the failed read came before any guard was retaken"
    );
    engine
        .reopen_trees(&run, &plan, phase)
        .await
        .expect("the trees reopen once the read answers");
    assert_eq!(harness.orch.isolator.reacquires(), reacquires + 1);
}

/// MOD-125 M3 F1 (review L5): `cancel_stopped` read the run `stopped`, but another process's
/// resume won the CAS before it: the run is read again, `running` under that process's live
/// lease, and takes the leased path, which refuses with `LeaseHeld` and writes nothing.
#[tokio::test]
async fn a_cancel_of_a_stopped_run_another_process_resumed_meanwhile_is_lease_held() {
    let harness = Harness::new().await;
    let (stale, _plan) = stopped_in_plan(&harness).await;
    let stranger = uuid::Uuid::now_v7();
    assert!(
        harness
            .orch
            .store
            .resume_run(stale.id, ids::BOX, stranger, TimeDelta::days(1))
            .await
            .expect("MemStore resumes"),
        "another process resumes the run"
    );
    let (before, steps) = (
        harness.orch.run(stale.id).await,
        harness.orch.steps(stale.id).await,
    );
    harness_engine!(harness.orch, engine);

    let refused = engine.cancel_stopped(&stale).await;

    assert!(
        matches!(refused, Err(EngineError::LeaseHeld { run }) if run == stale.id),
        "{refused:?}"
    );
    assert_eq!(
        harness.orch.run(stale.id).await,
        before,
        "the run is untouched"
    );
    assert_eq!(harness.orch.steps(stale.id).await, steps, "and its steps");
    assert_eq!(harness.orch.isolator.cleanups(), 0, "no cleanup");
}

/// MOD-125 M3 F1 (review L5): a run stopped on another box is that box's to cancel (its
/// trees and sessions are its own): `RunStatus { Stopped }`, nothing written.
#[tokio::test]
async fn a_cancel_of_a_run_stopped_on_another_box_is_refused_and_writes_nothing() {
    let harness = Harness::new().await;
    let (stopped, _plan) = stopped_in_plan(&harness).await;
    let steps = harness.orch.steps(stopped.id).await;
    let graphs = harness.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let mut parts = super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
        .await
        .expect("the harness has a box");
    parts.box_id = htui_core::model::BoxId::new();
    let elsewhere = super::super::Engine::new(parts);

    let refused = elsewhere.cancel_run(stopped.id).await;

    assert!(
        matches!(
            refused,
            Err(EngineError::RunStatus {
                run,
                status: RunStatus::Stopped,
                ..
            }) if run == stopped.id
        ),
        "{refused:?}"
    );
    assert_eq!(
        harness.orch.run(stopped.id).await,
        stopped,
        "the run is untouched"
    );
    assert_eq!(harness.orch.steps(stopped.id).await, steps, "and its steps");
    assert_eq!(harness.orch.isolator.cleanups(), 0, "no cleanup");
}

/// How long a case waits on a walk or a `prepare` that must not queue behind a stale
/// `shared_serialized` guard; nothing it waits on sleeps, so reaching it is the hang.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);

/// `FEAT-3` on `shared_serialized` isolation, started, and its walk dropped inside `prd`'s
/// session: after `prepare` took the phase's guard and before `capture` would free it. A
/// panicked walk task leaves exactly this — the guard lives in the isolator's map, not on the
/// walk's stack, so no unwind drops it — and neither of `walk_leased`'s release arms nor
/// [`super::Engine::abandoned`] runs. `prd` wrote no document, so its recovery walks it
/// again. Answers the `running` run.
async fn dead_serialized_walk(harness: &Harness) -> htui_core::model::RunId {
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            phase.isolation = Some(htui_core::model::Isolation::SharedSerialized);
        })
        .await;
    let stalled = harness.orch.stall_after_done("prd", 1, None, false);
    let walk = harness.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    });
    match futures::future::select(Box::pin(walk), Box::pin(stalled.notified())).await {
        futures::future::Either::Left((outcome, _)) => {
            panic!("the walk finished instead of stalling: {outcome:?}")
        }
        futures::future::Either::Right(((), walk)) => drop(walk),
    }
    let run = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the dead walk's run exists")
        .id;
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Running);
    assert_eq!(
        harness.orch.isolator.releases(),
        0,
        "nothing freed the guard"
    );
    run
}

/// MOD-4 plan D210 (review H1): the sweep's dead-walk pre-pass releases the dead walk's
/// `shared_serialized` guards (`Isolator::release`, as plan D188's `abandoned` does) before it
/// gives the lease back, so the adopted run walks on instead of queueing behind its own
/// stale guard for as long as the process lives.
#[tokio::test]
async fn a_dead_shared_serialized_walk_is_adopted_and_walks_on() {
    let harness = Harness::new().await;
    let run = dead_serialized_walk(&harness).await;
    harness.orch.dead_walks.mark(run);
    harness_engine!(harness.orch, engine);

    let swept = engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [run],
        "the dead walk's lease was given back, so this process adopts the run"
    );
    assert_eq!(
        harness.orch.isolator.releases(),
        1,
        "the pre-pass released the dead walk's guards"
    );
    let resumed = tokio::time::timeout(PATIENCE, harness.resume(run))
        .await
        .expect("the resumed walk does not queue behind the dead walk's guard")
        .expect("the walk resumes");
    assert!(
        matches!(
            resumed,
            Resume::Walked(crate::command::Rest {
                run: RunStatus::AwaitingApproval,
                position: Some(0),
                ..
            })
        ),
        "`prd` was walked again and parked at its gate: {resumed:?}"
    );
}

/// MOD-4 plan D210 (review H1), the window before the sweep: a command that takes a dead
/// walk's lease first — `Resume`'s `take_lease` — takes the run out of the dead-walk set, so
/// no pre-pass would ever release its guards. The take releases them itself, and another
/// run's `shared_serialized` step on the repository no longer queues behind them.
#[tokio::test]
async fn a_resume_before_the_sweep_releases_a_dead_walks_guards() {
    use crate::isolate::Isolator as _;

    let harness = Harness::new().await;
    let run = dead_serialized_walk(&harness).await;
    harness.orch.dead_walks.mark(run);
    harness_engine!(harness.orch, engine);

    engine
        .take_lease(run)
        .await
        .expect("the dead walk's lease is this process's");
    assert!(!harness.orch.dead_walks.contains(run));
    assert_eq!(
        harness.orch.isolator.releases(),
        1,
        "the take released the dead walk's guards"
    );

    let other = htui_core::model::RunId::new();
    tokio::time::timeout(
        PATIENCE,
        harness.orch.isolator.prepare(
            other,
            StepId::new(),
            &[],
            htui_core::model::Isolation::SharedSerialized,
            None,
        ),
    )
    .await
    .expect("another run's step does not queue behind the dead walk's guard")
    .expect("the fake prepares");
    harness
        .orch
        .isolator
        .release(other)
        .await
        .expect("the fake releases");

    tokio::time::timeout(PATIENCE, harness.resume(run))
        .await
        .expect("the resumed walk does not queue behind the dead walk's guard")
        .expect("the walk resumes");
}
