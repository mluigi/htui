//! The chat commands (MOD-87): cancel, follow-up, answer, and the live steps of a chat.

use super::*;

#[tokio::test]
async fn a_scripted_chat_records_its_turn_and_closes_its_run() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "hello".to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]);
    let (store, backend, mut runtime, agent_id) = fixture(script).await;
    let before = store.active_runs(&scope()).await.expect("count");

    let (step_id, replies) = run(&mut runtime, &backend, start(agent_id, "say hello")).await;

    // Every *stream* frame answers the `ChatStart` request, so `App::is_fresh` passes all of
    // them; the `ChatCancel` request gets its own answer at its own `seq`, which is what
    // "exactly one reply per request" means for a request that is not the stream's.
    assert!(
        replies
            .iter()
            .filter(|reply| matches!(reply.reply, StoreReply::Chat(ChatFrame::Event(_))))
            .all(|reply| reply.seq == 7),
        "every stream frame carries the ChatStart seq: {replies:?}"
    );
    assert_eq!(
        replies.iter().filter(|reply| reply.seq == 8).count(),
        1,
        "the cancel is answered exactly once"
    );
    assert!(
        matches!(replies[0].reply, StoreReply::ChatAccepted { .. }),
        "the first reply is the acceptance: {:?}",
        replies[0].reply
    );
    assert!(
        matches!(
            replies.last().map(|reply| &reply.reply),
            Some(StoreReply::Chat(ChatFrame::Ended { .. }))
        ),
        "the last reply ends the stream: {:?}",
        replies.last()
    );

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("the chat step has a log");
    let kinds: Vec<EventKind> = log.iter().map(|row| row.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::Prompt,
            EventKind::Other,
            EventKind::AssistantText,
            EventKind::Done
        ],
        "the prompt, the session banner, the coalesced text and the done"
    );
    assert_eq!(
        store.active_runs(&scope()).await.expect("count"),
        before,
        "a finished chat stops counting as an active run"
    );
}

// -----------------------------------------------------------------------------------------
// MOD-87: a chat serves commands while it pulls (D1-D4)
// -----------------------------------------------------------------------------------------

/// One reply chunk, `text`.
fn say(text: &str) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some("m1".to_owned()),
    }))
}

fn answer_at(seq: Seq, step_id: StepId, request_id: &str) -> RequestEnvelope {
    envelope(
        seq,
        StoreRequest::ChatAnswer {
            step_id,
            request_id: PermissionRequestId::new(request_id),
            answer: PermissionAnswer::Selected("allow".to_owned()),
        },
    )
}

/// Whether the stream (seq 7) ends with `Ended{stop}`.
fn stream_ends(replies: &[ReplyEnvelope], stop: StopReason) -> bool {
    matches!(
        at_seq(replies, 7).last(),
        Some(StoreReply::Chat(ChatFrame::Ended { stop_reason })) if *stop_reason == stop
    )
}

/// Whether anything in `replies` failed.
fn any_failed(replies: &[ReplyEnvelope]) -> bool {
    replies.iter().any(|reply| {
        matches!(
            reply.reply,
            StoreReply::Failed { .. } | StoreReply::Chat(ChatFrame::Failed { .. })
        )
    })
}

/// MOD-87 D1: `Esc` while a chat's agent is mid-reply, nothing parked, cancels the session at
/// once, as a help's does (MOD-55 review H1): the cancel is answered once, the run closes
/// `cancelled`, the stream ends `cancelled` and the log closes on `done{cancelled}`. Before
/// the fix a chat read no command until its `Done`.
#[tokio::test]
async fn a_cancel_mid_stream_with_nothing_parked_cancels_the_chat() {
    let script = Script::one_turn(vec![say("partial"), ScriptEvent::ExpectCancel]);
    let (store, backend, mut runtime, agent_id, probe) =
        fixture_with_stall(script, StallAt::AfterChunk).await;

    let (step_id, replies) =
        cancel_at_stall(&mut runtime, &backend, start(agent_id, "hello"), &probe).await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            })]
        ),
        "the cancel is answered exactly once: {replies:?}"
    );
    assert!(
        probe.cancelled.load(Ordering::SeqCst),
        "the driver session was cancelled"
    );
    assert!(
        stream_ends(&replies, StopReason::Cancelled),
        "the stream ends cancelled: {replies:?}"
    );
    assert_eq!(run_status(&store, step_id).await, RunStatus::Cancelled);
    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("a log");
    let last = log.last().expect("a row");
    assert_eq!(last.kind, EventKind::Done, "{log:?}");
    assert_eq!(
        last.payload.get("stop_reason").and_then(Value::as_str),
        Some("cancelled"),
        "{last:?}"
    );
}

/// MOD-87 D3: two cancels queued mid-turn are each answered once: the first by the turn it
/// cuts, the second by what the chat answers as it ends. It used to be dropped with the
/// receiver.
#[tokio::test]
async fn a_second_cancel_behind_a_cancelled_turn_is_answered_once() {
    let script = Script::one_turn(vec![say("partial"), ScriptEvent::ExpectCancel]);
    let (_store, backend, mut runtime, agent_id, probe) =
        fixture_with_stall(script, StallAt::AfterChunk).await;
    let (tx, rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;

    let (_step_id, replies) = at_stall(
        &mut runtime,
        &backend,
        (tx, rx),
        served,
        &probe,
        |step_id| vec![cancel_at(8, step_id), cancel_at(9, step_id)],
    )
    .await;

    for seq in [8, 9] {
        assert!(
            matches!(
                at_seq(&replies, seq).as_slice(),
                [StoreReply::Chat(ChatFrame::Ended {
                    stop_reason: StopReason::Cancelled
                })]
            ),
            "the cancel at {seq} is answered exactly once: {replies:?}"
        );
    }
    assert!(
        stream_ends(&replies, StopReason::Cancelled),
        "the stream ends cancelled: {replies:?}"
    );
}

/// MOD-87 D3 (review R1 M-1): follow-ups deferred mid-turn and then stranded by a cancel
/// that cuts the turn are answered once each, in the order they were sent, as an ended chat
/// answers them; none reaches the driver.
#[tokio::test]
async fn follow_ups_deferred_behind_a_cut_turn_are_answered_once_in_order() {
    let script = Script::one_turn(vec![say("partial"), ScriptEvent::ExpectCancel]);
    let (_store, backend, mut runtime, agent_id, probe, sends) =
        fixture_with_stall_and_sends(script, StallAt::AfterChunk).await;
    let (tx, rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;

    let (_step_id, replies) = at_stall(
        &mut runtime,
        &backend,
        (tx, rx),
        served,
        &probe,
        |step_id| {
            vec![
                send_at(8, step_id, "x"),
                send_at(9, step_id, "y"),
                cancel_at(10, step_id),
            ]
        },
    )
    .await;

    for seq in [8, 9] {
        assert!(
            matches!(
                at_seq(&replies, seq).as_slice(),
                [StoreReply::Failed { request: "chat_send", message }]
                    if message == "this chat has ended"
            ),
            "the send at {seq} is answered exactly once: {replies:?}"
        );
    }
    assert!(
        matches!(
            at_seq(&replies, 10).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            })]
        ),
        "{replies:?}"
    );
    assert!(sends_of(&sends).is_empty(), "nothing reached the driver");
    let position = |seq: Seq| {
        replies
            .iter()
            .position(|reply| reply.seq == seq)
            .unwrap_or_else(|| panic!("an answer at {seq}: {replies:?}"))
    };
    assert!(
        position(8) < position(9),
        "first in, first answered: {replies:?}"
    );
}

/// MOD-87 D1, D2: a follow-up the user sends mid-turn (the tab's type-ahead) is not refused:
/// it reaches the driver after the turn's `Done` and is answered with its `follow_up` frame.
/// The fake refuses a follow-up before `done`, so a clean run proves the order.
#[tokio::test]
async fn a_follow_up_sent_mid_turn_is_sent_after_the_turn() {
    let script = Script::turns(vec![
        vec![say("first"), ends(StopReason::EndTurn)],
        vec![say("second"), ends(StopReason::EndTurn)],
    ]);
    let (store, backend, mut runtime, agent_id, probe) =
        fixture_with_stall(script, StallAt::AfterChunkUntilReleased).await;
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };
    let handle = tokio::spawn(task);
    tokio::time::timeout(Duration::from_secs(30), probe.reached.notified())
        .await
        .expect("the session reaches its stall");
    let served = runtime
        .serve(&backend, &tx, &send_at(8, step_id, "next"))
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    tokio::time::timeout(Duration::from_secs(30), probe.reached.notified())
        .await
        .expect("the turn went on after the send");
    probe.release.notify_one();

    let replies = converse(
        &mut runtime,
        &backend,
        (tx, rx),
        async move { handle.await.expect("the chat task does not panic") },
        vec![vec![], vec![cancel_at(9, step_id)]],
    )
    .await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [reply] if follow_up_text(reply) == Some("next")
        ),
        "the send is answered once, with its frame: {replies:?}"
    );
    assert!(!any_failed(&replies), "nothing failed: {replies:?}");
    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("a log");
    let kinds: Vec<EventKind> = log.iter().map(|row| row.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::Prompt,
            EventKind::Other,
            EventKind::AssistantText,
            EventKind::Done,
            EventKind::FollowUp,
            EventKind::AssistantText,
            EventKind::Done,
        ],
        "{log:?}"
    );
    let follow_up = log
        .iter()
        .find(|row| row.kind == EventKind::FollowUp)
        .expect("the follow-up row");
    assert_eq!(follow_up.turn, 1, "{follow_up:?}");
    assert!(
        matches!(
            at_seq(&replies, 9).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            })]
        ),
        "{replies:?}"
    );
    assert_eq!(run_status(&store, step_id).await, RunStatus::Done);
}

/// MOD-87 D1: an answer mid-turn with nothing parked is refused with its id, and the turn
/// goes on to its own `Done`.
#[tokio::test]
async fn an_answer_mid_turn_with_nothing_parked_is_refused_and_the_turn_goes_on() {
    let script = Script::one_turn(vec![say("first"), ends(StopReason::EndTurn)]);
    let (store, backend, mut runtime, agent_id, probe) =
        fixture_with_stall(script, StallAt::AfterChunkUntilReleased).await;
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };
    let handle = tokio::spawn(task);
    tokio::time::timeout(Duration::from_secs(30), probe.reached.notified())
        .await
        .expect("the session reaches its stall");
    let served = runtime
        .serve(&backend, &tx, &answer_at(8, step_id, "req-x"))
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    tokio::time::timeout(Duration::from_secs(30), probe.reached.notified())
        .await
        .expect("the turn went on after the answer");
    probe.release.notify_one();

    let replies = converse(
        &mut runtime,
        &backend,
        (tx, rx),
        async move { handle.await.expect("the chat task does not panic") },
        vec![vec![cancel_at(9, step_id)]],
    )
    .await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Failed { request: "chat_answer", message }]
                if message == "no permission request `req-x` is waiting"
        ),
        "{replies:?}"
    );
    assert!(
        matches!(
            at_seq(&replies, 9).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            })]
        ),
        "{replies:?}"
    );
    assert_eq!(run_status(&store, step_id).await, RunStatus::Done);
}

/// MOD-87 blueprint A-1: a stale permission answer that lands between turns is refused and
/// the chat goes on waiting on the user. It used to fall out of the wait and re-enter a turn
/// with nothing sent, which ended the chat `Closed` on an idle session.
#[tokio::test]
async fn a_stale_answer_between_turns_is_refused_and_the_chat_goes_on() {
    let (store, backend, mut runtime, agent_id) = fixture(Script::turns(vec![
        vec![ends(StopReason::EndTurn)],
        vec![ends(StopReason::EndTurn)],
    ]))
    .await;
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };

    let replies = converse(
        &mut runtime,
        &backend,
        (tx, rx),
        task,
        vec![
            vec![answer_at(8, step_id, "req-x"), send_at(9, step_id, "next")],
            vec![cancel_at(10, step_id)],
        ],
    )
    .await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Failed { request: "chat_answer", message }]
                if message == "no permission request is waiting"
        ),
        "{replies:?}"
    );
    assert!(
        matches!(
            at_seq(&replies, 9).as_slice(),
            [reply] if follow_up_text(reply) == Some("next")
        ),
        "{replies:?}"
    );
    assert!(
        !replies
            .iter()
            .any(|reply| matches!(reply.reply, StoreReply::Chat(ChatFrame::Failed { .. }))),
        "the chat did not fail: {replies:?}"
    );
    assert!(
        matches!(
            at_seq(&replies, 10).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            })]
        ),
        "{replies:?}"
    );
    assert_eq!(run_status(&store, step_id).await, RunStatus::Done);
}

/// MOD-87 D4: a promoted chat is a conversation too, so a mid-turn cancel cuts its turn. The
/// step and its run stay the engine's: neither is closed, and the log is the tail plus the
/// opening and the cut turn.
#[tokio::test]
async fn a_promoted_chat_cancelled_mid_turn_leaves_the_step_to_the_engine() {
    let script = Script::one_turn(vec![say("partial"), ScriptEvent::ExpectCancel]);
    let (store, backend, mut runtime, agent_id, probe) =
        fixture_with_stall(script, StallAt::AfterChunk).await;
    let run_before = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");
    let step_of = async |store: &MemStore| {
        store
            .run_steps(ids::RUN_1)
            .await
            .expect("the read answers")
            .into_iter()
            .find(|step| step.id == ids::STEP_PLAN)
            .expect("the fixture's step")
    };
    let step_before = step_of(&store).await;
    let active = store.active_runs(&scope()).await.expect("count");
    let tail = kinds_of(&store, ids::STEP_PLAN).await;

    let (tx, rx) = mpsc::unbounded_channel();
    let served = runtime
        .attach_promoted(
            &backend,
            &tx,
            promote_addr(),
            promoted(
                agent_id,
                OpeningPath::Handoff {
                    text: "pick up where the step stopped".to_owned(),
                    digest: "d-handoff".to_owned(),
                },
            ),
        )
        .await;
    let (_step_id, replies) = at_stall(
        &mut runtime,
        &backend,
        (tx, rx),
        served,
        &probe,
        |step_id| vec![cancel_at(8, step_id)],
    )
    .await;

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled
            })]
        ),
        "the cancel is answered exactly once: {replies:?}"
    );
    assert!(
        stream_ends(&replies, StopReason::Cancelled),
        "the stream ends cancelled: {replies:?}"
    );
    let run_after = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run");
    assert_eq!(run_after.status, run_before.status, "the run is untouched");
    assert_eq!(run_after.finished_at, run_before.finished_at);
    let step_after = step_of(&store).await;
    assert_eq!(step_after.status, step_before.status, "so is the step");
    assert_eq!(step_after.finished_at, step_before.finished_at);
    assert_eq!(store.active_runs(&scope()).await.expect("count"), active);
    let kinds = kinds_of(&store, ids::STEP_PLAN).await;
    assert_eq!(&kinds[..tail.len()], tail.as_slice(), "the tail is kept");
    assert_eq!(
        &kinds[tail.len()..],
        [
            EventKind::FollowUp,
            EventKind::Other,
            EventKind::AssistantText,
            EventKind::Done,
        ],
        "the opening and the cut turn"
    );
}

/// MOD-87 D3 (blueprint D206): a conversation answers what is still queued only once its run
/// is closed, so `live_steps` lists it until then and a command that arrives after its turns
/// is still answered, once.
#[tokio::test]
async fn live_steps_keeps_a_chat_until_its_run_is_closed() {
    let (store, backend, mut runtime, agent_id, probe) = fixture_with_stall(
        Script::one_turn(vec![ends(StopReason::EndTurn)]),
        StallAt::InCancel,
    )
    .await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };
    let handle = tokio::spawn(task);
    let mut replies = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let reply = rx.recv().await.expect("the chat answers");
            let done = is_done_frame(&reply);
            replies.push(reply);
            if done {
                return;
            }
        }
    })
    .await
    .expect("the turn ends");
    let served = runtime.serve(&backend, &tx, &cancel_at(8, step_id)).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    tokio::time::timeout(Duration::from_secs(30), probe.reached.notified())
        .await
        .expect("the session is cancelling");

    assert_eq!(
        runtime.live_steps(),
        vec![step_id],
        "a chat ending between turns is still live"
    );
    let served = runtime
        .serve(&backend, &tx, &send_at(9, step_id, "late"))
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    probe.release.notify_one();
    // A weak pin on a current-thread runtime: whenever the chat stops being live, its run is
    // already closed. The placement in `run_chat` is the guarantee.
    tokio::time::timeout(Duration::from_secs(30), async {
        while !handle.is_finished() {
            if runtime.live_steps().is_empty() {
                assert_eq!(run_status(&store, step_id).await, RunStatus::Done);
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the chat ends");
    handle.await.expect("the chat task does not panic");
    drop(tx);
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }

    assert!(
        matches!(
            at_seq(&replies, 8).as_slice(),
            [StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::EndTurn
            })]
        ),
        "{replies:?}"
    );
    assert!(
        matches!(
            at_seq(&replies, 9).as_slice(),
            [StoreReply::Failed { request: "chat_send", message }]
                if message == "this chat has ended"
        ),
        "the late send is answered once: {replies:?}"
    );
    assert!(runtime.live_steps().is_empty());
    assert_eq!(run_status(&store, step_id).await, RunStatus::Done);
}
