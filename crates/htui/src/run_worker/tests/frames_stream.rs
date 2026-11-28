//! The `frames_stream` topic of `tests`.
#![cfg(test)]

use super::*;

/// Blueprint §0a point 3: every frame of an item goes to its subscribers at **their**
/// subscription's `seq`, whoever asked for the command, and a re-subscription moves it.
#[tokio::test]
async fn run_stream_frames_carry_the_subscription_seq() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let backlog = Origin::Tab(TabId("backlog"));
    let chat = Origin::Tab(TabId("chat"));
    worker.send_at(
        backlog.clone(),
        7,
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    );
    worker.send_at(
        chat.clone(),
        9,
        StoreRequest::RunStream {
            item: ids::HTUI_FEAT_1,
        },
    );

    let start = worker.send_at(Origin::App, 10, start_run(ids::HTUI_ANA_2));
    let CommandOutcome::Started { run, .. } = outcome(worker.reply(start).await) else {
        panic!("a start answers Started");
    };
    let acks: Vec<(Origin, u64)> = worker
        .seen
        .iter()
        .filter(|envelope| {
            matches!(&envelope.reply, StoreReply::RunStream(frame)
            if matches!(frame.kind, FrameKind::Subscribed))
        })
        .map(|envelope| (envelope.origin.clone(), envelope.seq))
        .collect();
    assert_eq!(acks, [(backlog.clone(), 7), (chat.clone(), 9)]);

    let first = frames(&mut worker);
    assert!(
        first
            .iter()
            .any(|(_, _, frame)| matches!(frame.kind, FrameKind::Started)),
        "{first:?}"
    );
    assert!(
        first
            .iter()
            .any(|(_, _, frame)| matches!(frame.kind, FrameKind::SessionDone { .. })),
        "{first:?}"
    );
    assert!(
        first
            .iter()
            .any(|(_, _, frame)| matches!(frame.kind, FrameKind::Rested(_))),
        "{first:?}"
    );
    for (origin, seq, frame) in &first {
        assert_eq!((origin, *seq), (&backlog, 7), "{frame:?}");
        assert_eq!(frame.item, ids::HTUI_ANA_2);
    }

    worker.send_at(
        backlog.clone(),
        11,
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    );
    let research = step_at(&fixture, run, 0).await;
    let answer = worker.send_at(
        Origin::App,
        12,
        StoreRequest::Orch(OrchRequest::Command(Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Approved,
        })),
    );
    outcome(worker.reply(answer).await);
    let later = frames(&mut worker);
    assert!(!later.is_empty());
    for (origin, seq, frame) in &later {
        assert_eq!((origin, *seq), (&backlog, 11), "{frame:?}");
    }
}

/// D200: a command that changes an item's rows with no walk — a reopen, a close-out — still
/// publishes one frame for the item, so its Runs pane re-reads.
#[tokio::test]
async fn a_command_with_no_walk_still_publishes_a_frame() {
    for command in [
        Command::Unblock {
            item: ids::HTUI_FEAT_2,
        },
        Command::CloseOut {
            item: ids::HTUI_FEAT_2,
            resolution: Resolution::Withdrawn,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        },
    ] {
        let fixture = Fixture::new().await;
        let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
        let backlog = Origin::Tab(TabId("backlog"));
        worker.send_at(
            backlog.clone(),
            5,
            StoreRequest::RunStream {
                item: ids::HTUI_FEAT_2,
            },
        );
        let request = StoreRequest::Orch(OrchRequest::Command(command));
        let name = request.name();
        let asked = worker.send(Origin::App, request);
        let done = outcome(worker.reply(asked).await);
        assert!(
            matches!(
                done,
                CommandOutcome::Unblocked { rest: None, .. } | CommandOutcome::ClosedOut { .. }
            ),
            "{name}: {done:?}"
        );
        let published = frames(&mut worker);
        assert_eq!(published.len(), 1, "{name}: {published:?}");
        let (origin, seq, frame) = &published[0];
        assert_eq!((origin, *seq), (&backlog, 5));
        assert_eq!(frame.item, ids::HTUI_FEAT_2);
        assert!(
            matches!(frame.kind, FrameKind::Changed),
            "{name}: {frame:?}"
        );
    }
}

/// D200: a command preempted while it waits for its run's lock publishes its refusal for the
/// run's item, like the walk it waited behind.
#[tokio::test]
async fn a_command_preempted_in_the_lock_queue_publishes_its_refusal() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let backlog = Origin::Tab(TabId("backlog"));
    worker.send_at(
        backlog,
        1,
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    );
    let (run, research) = parked(&fixture, &mut worker).await;
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    let retry = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::RetryStep {
            run,
            step: research.id,
        })),
    );
    within("attempt 2's session starting", stall.reached.notified()).await;
    let answer = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Approved,
        })),
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    frames(&mut worker);

    let cancel = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::CancelRun { run })),
    );
    outcome(worker.reply(cancel).await);
    for seq in [retry, answer] {
        assert!(
            matches!(worker.reply(seq).await, StoreReply::Failed { ref message, .. } if message == PREEMPTED)
        );
    }
    let refusals = frames(&mut worker)
        .into_iter()
        .filter(|(_, _, frame)| matches!(&frame.kind, FrameKind::Error(sentence) if sentence == PREEMPTED))
        .count();
    assert_eq!(
        refusals, 2,
        "the stopped walk and the command queued behind it"
    );
}

/// R-51: a command queued behind a live walk announces the wait with one `Waiting` frame, and
/// the walk has not rested.
#[tokio::test]
async fn a_command_queued_behind_a_live_walk_publishes_a_waiting_frame() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    worker.send_at(
        Origin::Tab(TabId("backlog")),
        1,
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    );
    let (run, research) = parked(&fixture, &mut worker).await;
    frames(&mut worker);
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::RetryStep {
            run,
            step: research.id,
        })),
    );
    within("attempt 2's session starting", stall.reached.notified()).await;
    worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::AnswerGate {
            run,
            step: research.id,
            answer: GateAnswer::Approved,
        })),
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let seen = frames(&mut worker);
    let waiting = seen
        .iter()
        .filter(|(_, _, frame)| frame.run == Some(run) && matches!(frame.kind, FrameKind::Waiting))
        .count();
    assert_eq!(waiting, 1, "one Waiting frame for the queued command");
    assert!(
        !seen
            .iter()
            .any(|(_, _, frame)| matches!(frame.kind, FrameKind::Rested(_))),
        "the walk has not rested"
    );
}

/// R-40: a step that goes live publishes a `Changed` frame at once, while its session is still
/// running, and not only when the walk rests. The pane re-reads on `Changed`, so no new kind.
#[tokio::test]
async fn a_step_that_goes_live_publishes_a_frame_before_its_session_ends() {
    let fixture = Fixture::new().await;
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    worker.send_at(
        Origin::Tab(TabId("backlog")),
        1,
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    );
    let (run, research) = parked(&fixture, &mut worker).await;
    frames(&mut worker);
    let stall = Stall::default();
    fixture.sessions.push(Play::Stall(stall.clone()));
    worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::RetryStep {
            run,
            step: research.id,
        })),
    );
    within("attempt 2's session starting", stall.reached.notified()).await;
    let live = frames(&mut worker);
    assert!(
        live.iter()
            .any(|(_, _, frame)| frame.run == Some(run)
                && matches!(frame.kind, FrameKind::Changed)),
        "the step went live and said so: {live:?}"
    );
}
