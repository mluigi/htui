//! The `executor` topic of `tests`.
#![cfg(test)]

use super::*;

/// OQ-3: `p` on a step the box's worker walks is refused with the sentence naming the
/// walker: a live session cannot be handed to this TUI's chat across processes.
#[tokio::test]
async fn promote_of_a_worker_walked_step_names_the_worker() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let (run, research) = parked(&fixture, &mut worker).await;
    assert!(
        fixture
            .store
            .take_lease(run, ids::BOX, Uuid::now_v7(), TimeDelta::days(1))
            .await
            .expect("the take answers"),
        "the box's worker walks it, for a day"
    );
    set_executor(&fixture, Executor::Worker).await;

    let asked = worker.send(Origin::Tab(TabId("chat")), promote(run, research.id));
    let reply = worker.reply(asked).await;
    assert!(
        matches!(&reply, StoreReply::Failed { message, .. } if *message == promote_needs_the_walker(run)),
        "{reply:?}"
    );
    let step = step_at(&fixture, run, 0).await;
    assert!(step.promoted_at.is_none(), "nothing promoted");
}

/// OQ-5 pin: shutdown stays a hard drop. A parked walk ends within `2 × grace` with no
/// graceful cancel; `Engine::abandoned` marks its relay row `stale` before the lease goes back
/// (review L-1, blueprint A-11), so `relay_view` never lists it again.
#[tokio::test]
async fn shutdown_still_drops_a_parked_walk() {
    let fixture = Fixture::new().await;
    let park = Park::new();
    fixture.sessions.push(Play::Park(park.clone()));
    let mut runtime = fixture.runtime();
    let backend = Backend::memory(fixture.store.clone());
    let (replies, _answers) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq: 1,
                origin: Origin::App,
                request: start_run(ids::HTUI_ANA_2),
            },
            &LiveChats::default(),
        )
        .await;
    assert!(matches!(served, RunServed::Deferred));
    let parked = a_pending_request(&fixture).await;

    let grace = Duration::from_millis(500);
    let began = tokio::time::Instant::now();
    runtime.shutdown(grace).await;
    assert!(
        began.elapsed() <= grace * 2,
        "the walk ended within the window: {:?}",
        began.elapsed()
    );
    assert_eq!(park.grace(), None, "no graceful cancel on shutdown (OQ-5)");
    assert_eq!(
        relay_row(&fixture, parked.id).status,
        PermissionStatus::Stale,
        "a hard-dropped walk's request is staled, never answered `cancelled` (OQ-5, A-11)"
    );
    let view = fixture
        .store
        .relay_view(ids::HTUI_ANA_2)
        .await
        .expect("the view answers");
    assert!(
        view.permissions.is_empty(),
        "the released lease hides the row: {view:?}"
    );
}

/// Plan D9: an executor this build does not know fails closed. The TUI refuses `R` and the
/// walking commands with the sentence naming it, writing nothing; `c` still cancels.
#[tokio::test]
async fn an_unknown_executor_refuses_start_and_walking_commands() {
    let fixture =
        fixture_with_box_settings(json!({ "executor": "container", "max_concurrent_items": 2 }))
            .await;
    let refusal = unknown_executor(&Executor::Other("container".to_owned()));
    // A run parked by a runtime of the other role, which serves commands whatever the box
    // says: only the TUI's commands are gated by the executor (plan D9).
    let mut other = fixture.runtime().with_role(Role::Worker);
    let CommandOutcome::Started { run, rest } =
        outcome(served(&mut other, &fixture, 1, start_run(ids::HTUI_ANA_2)).await)
    else {
        panic!("a start answers Started");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let research = step_at(&fixture, run, 0).await;
    let mut runtime = fixture.runtime();

    let reply = served(&mut runtime, &fixture, 1, start_run(ids::HTUI_CLEAN_1)).await;
    assert!(
        matches!(&reply, StoreReply::Failed { request: "start_run", message } if *message == refusal),
        "{reply:?}"
    );
    assert_eq!(
        fixture
            .store
            .runs(ids::HTUI_CLEAN_1)
            .await
            .expect("the read answers")
            .iter()
            .map(|run| run.id)
            .collect::<Vec<_>>(),
        [ids::RUN_6],
        "nothing was enqueued beside the demo's failed run"
    );
    let reply = served(
        &mut runtime,
        &fixture,
        2,
        StoreRequest::Orch(OrchRequest::Command(Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Approved,
        })),
    )
    .await;
    assert!(
        matches!(&reply, StoreReply::Failed { request: "answer_gate", message } if *message == refusal),
        "{reply:?}"
    );
    assert_eq!(
        step_at(&fixture, run, 0).await.status,
        StepStatus::AwaitingApproval,
        "the gate is unanswered"
    );

    let reply = served(
        &mut runtime,
        &fixture,
        3,
        StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run })),
    )
    .await;
    assert!(
        matches!(outcome(reply), CommandOutcome::Cancelled { .. }),
        "a cancel walks nothing, so it is not gated"
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
}

/// OQ-5: on a `tui` box the TUI's sweep claims a queued row another process left behind, and
/// walks it.
#[tokio::test]
async fn a_tui_box_claims_a_queued_row_it_did_not_queue() {
    let fixture = Fixture::new().await;
    // Left `queued` by a process that enqueued it and died before its claim.
    let queued = queued_by_another(&fixture, ids::HTUI_ANA_2).await;
    let mut runtime = fixture.runtime();

    let (replies, _answers) = mpsc::unbounded_channel();
    runtime.sweep(&Backend::memory(fixture.store.clone()), &replies);
    rests_at(&fixture, queued, RunStatus::AwaitingApproval).await;
    let row = fixture.run(queued).await;
    assert_eq!(row.executing_box_id, Some(ids::BOX), "claimed on this box");
    assert!(!fixture.steps(queued).await.is_empty(), "and walked");
}

/// MOD-41 finding T9-V1: `--demo` is the production runtime over `MemStore::demo()`, whose
/// seeded `queued` run (`RUN_2` on `FEAT-3`) is a showcase. A sweep there claims nothing, so
/// no production isolator, driver or scratch tree ever touches it.
#[tokio::test]
async fn the_demo_stores_production_sweep_leaves_its_queued_run_queued() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let mut runtime = production_for(&backend);

    let (replies, _answers) = mpsc::unbounded_channel();
    runtime.sweep(&backend, &replies);
    assert!(runtime.settle(PATIENCE).await.is_empty(), "no task stuck");

    let row = store
        .run(ids::RUN_2)
        .await
        .expect("the read answers")
        .expect("the demo's queued run");
    assert_eq!(
        (row.status, row.executing_box_id, row.lease_expires_at),
        (RunStatus::Queued, None, None),
        "the showcase run is not claimed"
    );
    let item = store
        .item(ids::HTUI_FEAT_3)
        .await
        .expect("the read answers")
        .expect("the demo item");
    assert_eq!(
        item.status,
        Status::Open,
        "MOD-144: the item row stays open"
    );
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let shown = store
        .items(&scope, &htui_core::model::ItemFilter::default())
        .await
        .expect("the read answers");
    let feat_3 = shown
        .iter()
        .find(|row| row.id == ids::HTUI_FEAT_3)
        .expect("FEAT-3 is listed");
    assert_eq!(
        feat_3.state(),
        htui_core::model::ItemState::Queued,
        "its item still shows it queued"
    );
    assert!(
        store
            .run_steps(ids::RUN_2)
            .await
            .expect("the read answers")
            .iter()
            .all(|step| step.status == StepStatus::Pending),
        "and nothing walked"
    );
}

/// Plan D13 (`tui → worker`): a TUI walk in flight when the box flips keeps its lease and its
/// heartbeat and rests normally; a sweep meanwhile adopts nothing. A 6 s TTL beats every 2 s
/// (plan D124), so the heartbeat is seen moving the lease after the flip.
#[tokio::test]
async fn flipping_to_worker_keeps_the_tuis_live_walk() {
    let fixture = Fixture::new().await;
    fixture.store.set_app_setting("lease_ttl_seconds", json!(6));
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let mut runtime = fixture.runtime();
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
    runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq: 1,
                origin: Origin::App,
                request: start_run(ids::HTUI_ANA_2),
            },
            &LiveChats::default(),
        )
        .await;
    within("the session starting", stall.reached.notified()).await;
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    // A run of another item whose foreign lease lapsed: what a `tui` box's sweep would adopt.
    let lapsed = stranded(&fixture, ids::AGY_FEAT_1).await;
    let before = fixture.run(lapsed).await;
    set_executor(&fixture, Executor::Worker).await;

    runtime.sweep(&backend, &replies);
    let flipped = fixture.run(run).await.lease_expires_at;
    assert!(flipped.is_some(), "leased when the box flips");
    within("a heartbeat after the flip", async {
        while fixture.run(run).await.lease_expires_at <= flipped {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let row = fixture.run(run).await;
    assert_eq!(row.status, RunStatus::Running, "the walk is still live");
    assert!(
        row.lease_expires_at.is_some_and(|until| until > Utc::now()),
        "and still leased: {:?}",
        row.lease_expires_at
    );
    assert!(!stall.dropped.load(Ordering::SeqCst), "the session lives");

    stall.release.notify_one();
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(fixture.run(run).await.status, RunStatus::AwaitingApproval);
    drop(replies);
    let mut started = None;
    while let Ok(envelope) = answers.try_recv() {
        if envelope.seq == 1 && !matches!(envelope.reply, StoreReply::RunStream(_)) {
            started = Some(outcome(envelope.reply));
        }
    }
    assert!(
        matches!(&started, Some(CommandOutcome::Started { rest, .. }) if rest.run == RunStatus::AwaitingApproval),
        "the start rested normally: {started:?}"
    );
    let row = fixture.run(lapsed).await;
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Running, before.lease_expires_at),
        "the sweep in between adopted nothing: the lease is still the lapsed stranger's"
    );
    assert!(fixture.steps(lapsed).await.is_empty(), "nothing walked");
}

/// Plan D13 (`worker → tui`): the worker's walk in flight when the box flips back keeps its
/// lease and its heartbeat and rests normally; the worker stops claiming at its next sweep
/// (OQ-2), so a row queued meanwhile stays `queued` for the TUI, even once nothing holds its
/// scope. A 6 s TTL beats every 2 s (plan D124).
#[tokio::test]
async fn flipping_to_tui_keeps_the_workers_live_walk() {
    let fixture = Fixture::new().await;
    fixture.store.set_app_setting("lease_ttl_seconds", json!(6));
    set_executor(&fixture, Executor::Worker).await;
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let mut runtime = fixture.runtime().with_role(Role::Worker);
    let backend = Backend::memory(fixture.store.clone());
    let (replies, mut answers) = mpsc::unbounded_channel();
    runtime
        .serve(
            &backend,
            &replies,
            &RequestEnvelope {
                seq: 1,
                origin: Origin::App,
                request: start_run(ids::HTUI_ANA_2),
            },
            &LiveChats::default(),
        )
        .await;
    within("the session starting", stall.reached.notified()).await;
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    set_executor(&fixture, Executor::Tui).await;
    let waiting = queued_by_another(&fixture, ids::HTUI_CLEAN_1).await;

    runtime.sweep(&backend, &replies);
    let flipped = fixture.run(run).await.lease_expires_at;
    assert!(flipped.is_some(), "leased when the box flips");
    within("a heartbeat after the flip", async {
        while fixture.run(run).await.lease_expires_at <= flipped {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let row = fixture.run(run).await;
    assert_eq!(row.status, RunStatus::Running, "the walk is still live");
    assert!(
        row.lease_expires_at.is_some_and(|until| until > Utc::now()),
        "and still leased: {:?}",
        row.lease_expires_at
    );
    assert!(!stall.dropped.load(Ordering::SeqCst), "the session lives");

    stall.release.notify_one();
    assert!(runtime.settle(PATIENCE).await.is_empty());
    assert_eq!(fixture.run(run).await.status, RunStatus::AwaitingApproval);
    let mut started = None;
    while let Ok(envelope) = answers.try_recv() {
        if envelope.seq == 1 && !matches!(envelope.reply, StoreReply::RunStream(_)) {
            started = Some(outcome(envelope.reply));
        }
    }
    assert!(
        matches!(&started, Some(CommandOutcome::Started { rest, .. }) if rest.run == RunStatus::AwaitingApproval),
        "the start rested normally: {started:?}"
    );

    // Nothing holds the waiting row's scope any more, so only I-1 keeps the worker off it.
    fixture
        .store
        .finish_run(run, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("the parked run is cancellable");
    swept(&mut runtime, &fixture).await;
    let row = fixture.run(waiting).await;
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Queued, None),
        "I-1: a `tui` box's queued row is the TUI's to claim"
    );
    assert!(fixture.steps(waiting).await.is_empty(), "nothing walked");
}

/// Blueprint F-17, B-7: a claim this process's queue retries is I-1's too. After the flip to
/// `worker`, a walk that rests does not claim the waiting run: it leaves the queue and stays
/// `queued` for the box's worker.
#[tokio::test]
async fn flipping_to_worker_stops_the_in_memory_claim_retry() {
    let fixture = Fixture::new().await;
    let runtime = fixture.runtime();
    let probe = testing::probe(&runtime);
    let mut worker = Worker::spawn(&fixture.store, runtime);
    let (first, _) = parked(&fixture, &mut worker).await;
    let start = worker.send(Origin::App, start_run(ids::HTUI_CLEAN_1));
    let StoreReply::Failed { message, .. } = worker.reply(start).await else {
        panic!("the second claim is refused");
    };
    assert!(message.contains("overlaps run"), "{message}");
    let second = only_run(&fixture.store, ids::HTUI_CLEAN_1).await;
    assert!(
        probe.queued().iter().any(|(_, run)| *run == second),
        "the refused run waits in the queue"
    );
    set_executor(&fixture, Executor::Worker).await;

    let cancel = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run: first })),
    );
    outcome(worker.reply(cancel).await);
    within("the waiting run leaving the queue", async {
        while probe.queued().iter().any(|(_, run)| *run == second) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let row = fixture.run(second).await;
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Queued, None),
        "I-1: the box's worker claims it, not the TUI"
    );
}

/// Plan D9, fact-check F-M2: a malformed sibling key fails the whole-struct decode, but the
/// gate reads the `executor` key alone, so the box is still a `worker` box: `R` only queues.
#[tokio::test]
async fn a_worker_box_with_a_bad_sibling_setting_is_still_a_worker_box() {
    let fixture =
        fixture_with_box_settings(json!({ "executor": "worker", "max_concurrent_items": "2" }))
            .await;
    let mut runtime = fixture.runtime();

    let reply = served(&mut runtime, &fixture, 1, start_run(ids::HTUI_ANA_2)).await;
    let CommandOutcome::Started { run, rest } = outcome(reply) else {
        panic!("a start answers Started");
    };
    assert_eq!(rest.run, RunStatus::Queued, "I-1 never fails open");
    let row = fixture.run(run).await;
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Queued, None)
    );
    assert!(fixture.steps(run).await.is_empty());
}
