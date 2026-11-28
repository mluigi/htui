//! The `cancel_poll` topic of `tests`.
#![cfg(test)]

use super::*;

/// D11, D12 step 3, I-7: `c` on a run this process walks while its session is parked on a
/// relayed request is durable and graceful: the cancel row is written and applied, the parked
/// request is answered `cancelled` once, the session's cancel gets the runtime's grace, the
/// step is cancelled by `cancel_leased` (never failed), and the walk's own requester hears
/// that it was preempted.
#[tokio::test]
async fn an_in_process_cancel_answers_the_parked_request_and_ends_gracefully() {
    let fixture = Fixture::new().await;
    let park = Park::new();
    fixture.sessions.push(Play::Park(park.clone()));
    let runtime = fixture.runtime().with_cancel_grace(Duration::from_secs(3));
    let mut worker = Worker::spawn(&fixture.store, runtime);

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    let parked = a_pending_request(&fixture).await;
    let run = parked.run_id;
    let asked = worker.send(Origin::App, cancel(run));

    assert!(matches!(
        outcome(worker.reply(asked).await),
        CommandOutcome::Cancelled { .. }
    ));
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED),
        "the walk's own requester is answered once, as preempted"
    );
    assert_answered_cancelled_once(&fixture, &parked).await;
    assert_eq!(
        park.grace(),
        Some(Duration::from_secs(3)),
        "the session's cancel was given the runtime's grace"
    );
    let step = fixture
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.id == parked.run_step_id)
        .expect("the parked step");
    assert_eq!(
        step.status,
        StepStatus::Cancelled,
        "cancel_leased settled it; the walk settled nothing (I-6)"
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        [RunCommandStatus::Applied],
        "one cancel row, applied"
    );
}

/// D11 (R-38), I-7: `p` on a step whose session is parked on a relayed request preempts the
/// walk gracefully: the request is answered `cancelled` before the promotion lands, and the
/// promotion answers as it always has.
#[tokio::test]
async fn a_promote_preempt_is_graceful() {
    let fixture = Fixture::new().await;
    let park = Park::new();
    fixture.sessions.push(Play::Park(park.clone()));
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());

    let start = worker.send(Origin::App, start_run(ids::HTUI_ANA_2));
    let parked = a_pending_request(&fixture).await;
    let asked = worker.send(
        Origin::Tab(TabId("chat")),
        promote(parked.run_id, parked.run_step_id),
    );

    let reply = worker.reply(asked).await;
    assert!(
        matches!(&reply, StoreReply::Orch(OrchReply::Promoted { step, .. }) if *step == parked.run_step_id),
        "{reply:?}"
    );
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED),
        "the preempted walk's requester is answered once"
    );
    assert_answered_cancelled_once(&fixture, &parked).await;
    assert_eq!(park.grace(), Some(CANCEL_GRACE), "a graceful cancel");
    let step = step_at(&fixture, parked.run_id, 0).await;
    assert_eq!(step.id, parked.run_step_id);
    assert_eq!(step.status, StepStatus::AwaitingApproval);
    assert!(step.promoted_at.is_some(), "promoted");
    assert!(
        commands_of(&fixture, parked.run_id).is_empty(),
        "a promotion writes no cancel row"
    );
}

/// D12 steps 2 and 5 (replaces MOD-41's OQ-4 refusal): `c` on a `worker` box under the
/// worker's live lease writes one pending cancel and answers that it was requested; the run
/// itself is untouched until its executor applies the row.
#[tokio::test]
async fn on_a_worker_box_cancel_writes_a_pending_command_and_says_requested() {
    let fixture = Fixture::new().await;
    let run = walked_by_a_stranger(&fixture, ids::HTUI_ANA_2).await;
    let before = fixture.run(run).await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime();

    let reply = served(&mut runtime, &fixture, 1, cancel(run)).await;
    assert!(
        matches!(&reply, StoreReply::Failed { request: "cancel_run", message } if message == CANCEL_REQUESTED),
        "{reply:?}"
    );
    let commands = commands_of(&fixture, run);
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(
        (
            commands[0].kind,
            commands[0].status,
            commands[0].issued_by,
            commands[0].issued_box
        ),
        (
            RunCommandKind::Cancel,
            RunCommandStatus::Pending,
            ids::USER,
            ids::BOX
        )
    );
    let row = fixture.run(run).await;
    assert_eq!(
        (row.status, row.lease_expires_at),
        (RunStatus::Running, before.lease_expires_at),
        "the run is untouched"
    );
    assert!(fixture.steps(run).await.is_empty());
}

/// D1's one pending cancel per run: a second `c` answers that a cancel is already requested,
/// and writes nothing.
#[tokio::test]
async fn a_second_cancel_says_already_requested() {
    let fixture = Fixture::new().await;
    let run = walked_by_a_stranger(&fixture, ids::HTUI_ANA_2).await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime();

    let first = served(&mut runtime, &fixture, 1, cancel(run)).await;
    assert!(
        matches!(&first, StoreReply::Failed { message, .. } if message == CANCEL_REQUESTED),
        "{first:?}"
    );
    let second = served(&mut runtime, &fixture, 2, cancel(run)).await;
    assert!(
        matches!(&second, StoreReply::Failed { request: "cancel_run", message } if message == CANCEL_ALREADY_REQUESTED),
        "{second:?}"
    );
    assert_eq!(commands_of(&fixture, run).len(), 1, "still one row");
}

/// D13: the worker's command poll applies a pending cancel of a run whose lease it holds: the
/// run is cancelled and the row `applied`.
#[tokio::test]
async fn the_workers_command_poll_applies_a_pending_cancel() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    set_executor(&fixture, Executor::Worker).await;
    let mut runtime = fixture.runtime().with_role(Role::Worker);
    let owner = testing::probe(&runtime).owner();
    assert!(
        fixture
            .store
            .take_lease(run, ids::BOX, owner, TimeDelta::days(1))
            .await
            .expect("the take answers"),
        "the worker holds the run"
    );
    let id = requested(&fixture, run).await;

    polled(&mut runtime, &fixture).await;
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    let commands = commands_of(&fixture, run);
    assert_eq!(
        commands
            .iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        [(id, RunCommandStatus::Applied)]
    );
}

/// D13: the TUI's store loop ticks the command poll beside its sweeper, so a pending cancel
/// of a run this process holds is applied without any request.
#[tokio::test]
async fn the_store_loop_applies_a_pending_cancel_on_its_own() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    let runtime = fixture.runtime();
    let owner = testing::probe(&runtime).owner();
    assert!(
        fixture
            .store
            .take_lease(run, ids::BOX, owner, TimeDelta::days(1))
            .await
            .expect("the take answers"),
        "this process holds the run"
    );
    let id = requested(&fixture, run).await;

    let _worker = Worker::spawn(&fixture.store, runtime);
    rests_at(&fixture, run, RunStatus::Cancelled).await;
    within("the row being resolved", async {
        while commands_of(&fixture, run)
            .iter()
            .any(|row| row.status != RunCommandStatus::Applied)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        [id]
    );
}

/// D12 step 4: a run executing on another box is that box's to cancel. The row stays
/// `pending` and the answer says it was requested, with no `RunStatus` refusal.
#[tokio::test]
async fn a_cancel_of_a_run_on_another_box_stays_pending() {
    let mut data = htui_core::fixtures::demo_data();
    let mut elsewhere = data.boxes[0].clone();
    elsewhere.id = BoxId::new();
    elsewhere.hostname = "elsewhere".to_owned();
    let other = elsewhere.id;
    data.boxes.push(elsewhere);
    let fixture = Fixture::over(MemStore::from_demo(data)).await;
    let run = stranded_on(&fixture, ids::HTUI_ANA_2, other).await;
    let mut runtime = fixture.runtime();

    let reply = served(&mut runtime, &fixture, 1, cancel(run)).await;
    assert!(
        matches!(&reply, StoreReply::Failed { request: "cancel_run", message } if message == CANCEL_REQUESTED),
        "{reply:?}"
    );
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        [RunCommandStatus::Pending]
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Running);
}

/// B-4, D13: a pending cancel of a run that finished before its executor saw it is refused
/// with the run's actual status at the next poll.
#[tokio::test]
async fn a_pending_cancel_of_a_finished_run_is_refused_with_its_status() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    let id = requested(&fixture, run).await;
    fixture
        .store
        .finish_run(run, RunStatus::Done, None, Utc::now())
        .await
        .expect("the run finishes");
    let mut runtime = fixture.runtime();

    let frames = polled_watching(
        &mut runtime,
        &fixture,
        ids::HTUI_ANA_2,
        &LiveChats::default(),
    )
    .await;
    let commands = commands_of(&fixture, run);
    assert_eq!(commands.len(), 1);
    assert_eq!(
        (commands[0].id, commands[0].status),
        (id, RunCommandStatus::Refused)
    );
    let resolution = commands[0].resolution.clone().unwrap_or_default();
    assert!(resolution.contains("done"), "{resolution}");
    assert_eq!(fixture.run(run).await.status, RunStatus::Done);
    assert!(
        !frames
            .iter()
            .any(|kind| matches!(kind, FrameKind::Error(_))),
        "B-10: a polled refusal is recorded on its row, never published: {frames:?}"
    );
}

/// D12 steps 3 and 5: a pending cancel whose run is already `cancelled` — another process on
/// this box applied it and is still in `cancel_leased`'s cleanup, its row not yet resolved —
/// is `applied` at the next poll, never `refused`, whichever process resolves the row first.
#[tokio::test]
async fn a_pending_cancel_of_a_cancelled_run_is_applied() {
    let fixture = Fixture::new().await;
    let run = stranded(&fixture, ids::HTUI_ANA_2).await;
    let id = requested(&fixture, run).await;
    fixture
        .store
        .finish_run(run, RunStatus::Cancelled, None, Utc::now())
        .await
        .expect("another process cancels the run");
    let mut runtime = fixture.runtime();

    let frames = polled_watching(
        &mut runtime,
        &fixture,
        ids::HTUI_ANA_2,
        &LiveChats::default(),
    )
    .await;
    let commands = commands_of(&fixture, run);
    assert_eq!(commands.len(), 1);
    assert_eq!(
        (commands[0].id, commands[0].status),
        (id, RunCommandStatus::Applied)
    );
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    assert!(
        !frames
            .iter()
            .any(|kind| matches!(kind, FrameKind::Error(_))),
        "a polled cancel publishes nothing: {frames:?}"
    );
}

/// B-10 (F-12): a polled cancel of a run one of whose steps a live chat drives stays
/// `pending`, moves nothing and publishes nothing; the first poll after the chat closed
/// applies it.
#[tokio::test]
async fn a_polled_cancel_under_a_live_chat_stays_pending_and_silent() {
    let fixture = Fixture::new().await;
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
    assert!(runtime.settle(PATIENCE).await.is_empty());
    let run = only_run(&fixture.store, ids::HTUI_ANA_2).await;
    let research = step_at(&fixture, run, 0).await;
    assert_eq!(research.status, StepStatus::AwaitingApproval);
    let id = requested(&fixture, run).await;

    let frames = polled_watching(
        &mut runtime,
        &fixture,
        ids::HTUI_ANA_2,
        &LiveChats::of([research.id]),
    )
    .await;
    assert!(
        !frames
            .iter()
            .any(|kind| matches!(kind, FrameKind::Error(_))),
        "the chat's refusal of a polled cancel is not published: {frames:?}"
    );
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        [(id, RunCommandStatus::Pending)]
    );
    assert_eq!(
        fixture.run(run).await.status,
        RunStatus::AwaitingApproval,
        "nothing moved under the chat"
    );

    polled(&mut runtime, &fixture).await;
    assert_eq!(
        fixture.run(run).await.status,
        RunStatus::Cancelled,
        "the row was this poll's to apply all along"
    );
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        [(id, RunCommandStatus::Applied)]
    );
}
