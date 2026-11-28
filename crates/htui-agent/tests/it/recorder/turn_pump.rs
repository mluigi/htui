//! The `turn_pump` topic of `recorder`.

use super::*;

/// A paused chat tab must never stall the agent: the UI channel is bounded and `try_send`, every
/// row still persists, and the drops are counted (`docs/ANA-4.md` §4.1 "Persistence and the UI").
#[tokio::test]
async fn bounded_ui_channel_drops_are_counted() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, Some(tx));

    for i in 0..8 {
        recorder
            .record(env(DriverEvent::Usage(UsageEvent {
                input_tokens: Some(i),
                ..UsageEvent::default()
            })))
            .await
            .expect("a full UI channel never fails a recording");
    }
    assert_eq!(
        recorder.dropped(),
        7,
        "capacity 1, nothing drained: one frame delivered, the rest counted"
    );
    let summary = recorder.finish().await.expect("close");

    assert_eq!(summary.dropped, 7, "the summary reports the same count");
    assert_eq!(
        rows(&store, chat.step_id).await.len(),
        8,
        "a dropped render frame never costs a row"
    );
}

/// A `permission_answer` a **transport** reported is written under the role its author implies,
/// not under the `agent` every other driver row gets (plan D93).
///
/// This is the whole cost of the twelfth variant, and the reason it is not a second mechanism: the
/// role comes from [`AnsweredBy::role`], the same function `record_permission_answer` calls for the
/// answer a human gave. A transport that had to be trusted to *state* the role could state the
/// wrong one, and a row claiming the user chose when nobody was asked is the failure that matters.
#[tokio::test]
async fn a_policy_answer_a_transport_reported_is_htuis_row() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record(env(DriverEvent::PermissionAnswer(PermissionAnswerEvent {
            request_id: htui_agent::driver::PermissionRequestId::new("call-9"),
            tool_call_id: Some("call-9".to_owned()),
            option_id: None,
            by: AnsweredBy::Policy,
            cancelled: false,
            denied: true,
        })))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::PermissionAnswer]
    );
    assert_eq!(
        log[0].role,
        EventRole::Htui,
        "a policy answer is htui's row whoever reported it"
    );
    assert_eq!(
        log[0].tool_call_id.as_deref(),
        Some("call-9"),
        "the column `idx_session_event_tool` joins on carries the call the answer settled"
    );
    assert_eq!(
        log[0].payload.get("by").and_then(Value::as_str),
        Some("policy")
    );
    assert_eq!(
        log[0].payload.get("denied").and_then(Value::as_bool),
        Some(true),
        "the added key that tells a denial from an answer somebody gave"
    );
    assert_eq!(log[0].payload.get("option_id"), Some(&Value::Null));
}

/// `record_permission_answer` writes the `permission_answer` row of ANA-9 §4.3, with the role the
/// answer's author implies.
#[tokio::test]
async fn permission_answers_carry_their_author() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    let request_id = htui_agent::driver::PermissionRequestId::new("req-1");
    recorder
        .record(env(DriverEvent::PermissionRequest(
            PermissionRequestEvent {
                request_id: request_id.clone(),
                tool_call_id: Some("call-1".to_owned()),
                options: vec![PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                }],
            },
        )))
        .await
        .expect("recording must land");
    recorder
        .record_permission_answer(&request_id, Some("allow"), AnsweredBy::User, false, at())
        .await
        .expect("the answer row must land");
    recorder
        .record_permission_answer(&request_id, None, AnsweredBy::Policy, true, at())
        .await
        .expect("the cancellation row must land");
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![
            EventKind::PermissionRequest,
            EventKind::PermissionAnswer,
            EventKind::PermissionAnswer
        ]
    );
    assert_eq!(log[1].role, EventRole::User);
    assert_eq!(
        log[1].payload.get("option_id").and_then(Value::as_str),
        Some("allow")
    );
    assert_eq!(
        log[1].payload.get("by").and_then(Value::as_str),
        Some("user")
    );
    assert_eq!(
        log[2].role,
        EventRole::Htui,
        "a policy answer is htui's row"
    );
    assert_eq!(
        log[2].payload.get("option_id"),
        Some(&Value::Null),
        "a cancelled request has no option"
    );
    assert_eq!(
        log[2].payload.get("cancelled").and_then(Value::as_bool),
        Some(true)
    );
}

/// `pump` drives one turn to its `done` and records everything on the way (the seam MOD-4 and
/// milestone 3 call; T6's `FakeDriver` is what exercises it over a real script).
#[tokio::test]
async fn pump_drives_one_turn_to_done() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);
    let mut session = ScriptedSession::new(vec![
        chunk("thinking ", "m1"),
        tool_call("call-1"),
        chunk("done", "m1"),
        env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
        chunk("never reached", "m2"),
    ]);

    let done = pump(&mut session, &mut recorder)
        .await
        .expect("the turn must reach done");
    assert_eq!(done.stop_reason, StopReason::EndTurn);
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![
            EventKind::AssistantText,
            EventKind::ToolCall,
            EventKind::AssistantText,
            EventKind::Done
        ],
        "pump stops at done and leaves the rest of the queue for the next turn"
    );
    assert_eq!(session.events.len(), 1, "one envelope is left unread");
}

// ---------------------------------------------------------------------------------------------
// A store that fails, a turn that is refused, and a mask that goes too far
// ---------------------------------------------------------------------------------------------

/// A flush the store refuses commits **nothing**: the rows it numbered are still owed, `seq` has
/// not advanced, and the next flush writes them at the numbers they were given. Gapless `seq` with
/// exactly one writer is the guarantee that makes `PRIMARY KEY (run_step_id, seq)` a backstop
/// rather than the allocator, and it has to survive a store that fails once.
#[tokio::test]
async fn a_refused_append_costs_a_retry_and_never_a_seq() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    store.refuse_next_appends(1);
    let outcome = recorder
        .record_prompt("summarise the backlog", json!([]), at())
        .await;
    assert!(
        matches!(outcome, Err(RecordError::Store(_))),
        "the store refused the prompt row, got {outcome:?}"
    );
    assert!(
        store
            .step_events(chat.step_id)
            .await
            .expect("reading the log must not fail")
            .is_none(),
        "a refused append writes no row at all"
    );

    // The caller carries on rather than retrying: the prompt row is owed, not lost.
    recorder
        .record(chunk("an answer", "m1"))
        .await
        .expect("recording must land");
    let summary = recorder
        .finish()
        .await
        .expect("the recorder closes once the store takes the batch");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::Prompt, EventKind::AssistantText],
        "the row the failed flush numbered is written by the next one, in its own order"
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![0, 1],
        "seq 0 is not spent by a flush that wrote nothing"
    );
    assert_eq!(
        summary.seq,
        i32::try_from(summary.rows).expect("the log is short"),
        "every seq the recorder authored reached the store: rows == seq"
    );
    assert_eq!(
        summary.rows,
        log.len(),
        "the summary counts the stored rows"
    );
}

/// MOD-40 plan D3: a **fresh** batch the store answers short has met a second writer, because
/// with one writer nobody else holds a `seq` the recorder numbered. That is an error, and its rows
/// are **not** owed again: re-offering them would be a replay, and a replay may land short, which
/// would hide the second writer. The collided `seq` stays spent.
#[tokio::test]
async fn a_fresh_batch_that_lands_short_is_an_error_and_not_requeued() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    // A second writer on the step takes seq 0 first, past the spy's log.
    let theirs = SessionEvent {
        run_step_id: chat.step_id,
        seq: 0,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: json!({ "text": "the other writer" }),
        raw: None,
        at: at(),
    };
    assert_eq!(
        store
            .inner
            .append_events(StepFence::Unleased, &[theirs])
            .await
            .expect("the other writer's row lands"),
        1
    );

    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);
    let outcome = recorder
        .record_prompt("summarise the backlog", json!([]), at())
        .await;
    match &outcome {
        Err(RecordError::Store(StoreError::Constraint(message))) => {
            assert!(
                message.contains("already held")
                    && message.contains("a second writer on this step"),
                "the collision names what happened, got {message:?}"
            );
        }
        other => panic!("a fresh batch that lands short is a collision, got {other:?}"),
    }

    recorder
        .record(chunk("mine", "m1"))
        .await
        .expect("recording must land");
    let summary = recorder
        .finish()
        .await
        .expect("the next fresh batch lands whole");

    assert_eq!(
        store.appends(),
        vec![
            (StepFence::Unleased, vec![0]),
            (StepFence::Unleased, vec![1])
        ],
        "seq 0 is never offered again: the collided row is not owed"
    );
    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![0, 1],
        "the other writer's row keeps seq 0 and ours takes the next"
    );
    assert_eq!(
        log[0].payload,
        json!({ "text": "the other writer" }),
        "the collision overwrote nothing"
    );
    assert_eq!(summary.rows, 1, "only the row that landed is counted");
    assert_eq!(summary.seq, 2, "the collided seq stays spent");
}

/// MOD-40 plan D3: a batch whose commit landed but whose reply was lost is re-offered **alone**,
/// and there a short count is the replay finding its own rows, not a second writer. The fresh row
/// buffered since goes out in its own call and lands whole.
#[tokio::test]
async fn a_replayed_batch_may_land_short() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    store.lose_next_append_replies(1);
    let outcome = recorder
        .record_prompt("summarise the backlog", json!([]), at())
        .await;
    assert!(
        matches!(outcome, Err(RecordError::Store(StoreError::Unreachable(_)))),
        "the reply was lost, got {outcome:?}"
    );
    assert_eq!(
        rows(&store, chat.step_id)
            .await
            .iter()
            .map(|row| row.seq)
            .collect::<Vec<_>>(),
        vec![0],
        "the lost reply's batch committed"
    );

    recorder
        .record(chunk("an answer", "m1"))
        .await
        .expect("recording must land");
    let summary = recorder
        .finish()
        .await
        .expect("a replay that lands short is not a collision");

    assert_eq!(
        store.appends(),
        vec![
            (StepFence::Unleased, vec![0]),
            (StepFence::Unleased, vec![0]),
            (StepFence::Unleased, vec![1])
        ],
        "the lost batch, its replay alone, then the fresh row alone"
    );
    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::Prompt, EventKind::AssistantText]
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(
        summary.rows, 1,
        "the replayed row was already stored and is not counted twice"
    );
    assert_eq!(summary.seq, 2);
}

/// MOD-40 plan D2: the recorder's fence rides every row and the usage write. The default
/// (`Unleased`) is refused on a leased run; the walk's own lease writes; and once another process
/// takes the lease, the same fence writes nothing more.
#[tokio::test]
async fn the_fence_rides_every_write() {
    let scrubber = scrubber();
    let store = SpyStore::demo();
    let (owner, stranger) = (Uuid::now_v7(), Uuid::now_v7());
    let done = || {
        env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }))
    };
    assert_eq!(
        store
            .inner
            .claim_run(ids::RUN_2, ids::BOX, owner, at(), TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "the walk claims the queued fixture run"
    );

    // (1) The default fence on a leased run: refused at the first write.
    let mut unfenced = Recorder::new(&store, &scrubber, ids::STEP_R2_PRD, false, None);
    unfenced
        .record(chunk("x", "m1"))
        .await
        .expect("a chunk is only buffered");
    let refused = unfenced.record(done()).await;
    assert!(
        matches!(&refused, Err(RecordError::Store(StoreError::Fenced { step }))
            if *step == ids::STEP_R2_PRD),
        "a recorder that forgets the lease is refused loudly, got {refused:?}"
    );
    assert!(
        store.appends().is_empty(),
        "the refused flush wrote nothing"
    );

    // (2) The walk's own lease writes every row and the usage.
    let mut fenced = Recorder::new(&store, &scrubber, ids::STEP_R2_PRD, false, None)
        .with_fence(StepFence::Lease(owner));
    fenced
        .record(chunk("x", "m1"))
        .await
        .expect("recording must land");
    fenced
        .record(usage(Some(9), None))
        .await
        .expect("recording must land");
    fenced.record(done()).await.expect("recording must land");
    let summary = fenced.finish().await.expect("the leased recorder closes");
    let appends = store.appends();
    assert!(
        !appends.is_empty()
            && appends
                .iter()
                .all(|(fence, _)| *fence == StepFence::Lease(owner)),
        "every append rode the walk's lease, got {appends:?}"
    );
    let step = store
        .inner
        .run_steps(ids::RUN_2)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id == ids::STEP_R2_PRD)
        .expect("the fixture step exists");
    assert_eq!(
        step.usage,
        Some(summary.usage),
        "the usage write rode the fence: under `Unleased` it would be `Fenced`"
    );

    // (3) Another process takes the lapsed lease: the old owner writes nothing more. The lease
    // lapses by a zero-TTL refresh (MOD-40 plan D10), which keeps `lease_owner` and so leaves
    // the step fence admitting `owner` until the take.
    assert!(
        store
            .inner
            .refresh_lease(ids::RUN_2, owner, TimeDelta::zero())
            .await
            .expect("the refresh must not fail"),
        "the walk's lease lapses"
    );
    assert!(
        store
            .inner
            .take_lease(ids::RUN_2, ids::BOX, stranger, TimeDelta::minutes(14))
            .await
            .expect("the take must not fail"),
        "the stranger takes the lapsed lease"
    );
    let tail = rows(&store, ids::STEP_R2_PRD).await;
    let mut stale = Recorder::continuing(&store, &scrubber, ids::STEP_R2_PRD, false, None, &tail)
        .with_fence(StepFence::Lease(owner));
    stale
        .record(chunk("y", "m2"))
        .await
        .expect("a chunk is only buffered");
    let refused = stale.record(done()).await;
    assert!(
        matches!(&refused, Err(RecordError::Store(StoreError::Fenced { step }))
            if *step == ids::STEP_R2_PRD),
        "a recorder whose lease another process took is fenced, got {refused:?}"
    );
    assert_eq!(
        rows(&store, ids::STEP_R2_PRD).await,
        tail,
        "the fenced flush wrote nothing"
    );
}

/// A follow-up the scrubber refuses still opens its turn: the `scrub_residue` row that stands in
/// for it, and every agent row that answers it, carry the new `turn`. Numbering them under the
/// turn that just ended would make `turn` a function of the scrubber (`docs/ANA-4.md` §4.1).
#[tokio::test]
async fn a_refused_follow_up_still_opens_the_next_turn() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record_prompt("summarise the backlog", json!([]), at())
        .await
        .expect("the prompt row must land");
    recorder
        .record(env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })))
        .await
        .expect("recording must land");
    recorder
        .record_follow_up("use sk-ant-api03-abcdefghijklmnopqrstuvwx", at())
        .await
        .expect("a refused follow-up is not a recording failure");
    recorder
        .record(chunk("an answer", "m2"))
        .await
        .expect("recording must land");
    recorder
        .record(env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })))
        .await
        .expect("recording must land");
    let outcome = recorder.finish().await;

    assert!(
        matches!(outcome, Err(RecordError::Unmasked(_))),
        "finish still reports the residue, got {outcome:?}"
    );
    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter()
            .map(|row| (row.kind, row.turn))
            .collect::<Vec<_>>(),
        vec![
            (EventKind::Prompt, 0),
            (EventKind::Done, 0),
            (EventKind::Error, 1),
            (EventKind::AssistantText, 1),
            (EventKind::Done, 1),
        ],
        "the refused follow-up opens turn 1 all the same"
    );
    assert_eq!(
        log[2].payload.get("code").and_then(Value::as_str),
        Some("scrub_residue"),
        "the row standing in for the follow-up is the residue row"
    );
}

/// An `agent.settings.env` value that happens to equal a closed-vocabulary wire string is masked
/// like any other occurrence, and the masked payload then no longer reads back as its own type.
/// Assumption A7 accepts that false positive **in masking**; it does not accept turning one into a
/// failed turn. The row is still persisted under the kind the unscrubbed event decided, and the
/// session carries on.
#[tokio::test]
async fn a_masked_vocabulary_token_costs_readability_not_the_turn() {
    let chat = chat_spec();
    // `read` is `tool_call.tool_kind`'s wire string as well as a plausible env value.
    let scrubber = MinimalScrubber::new(["read".to_owned()]);
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);

    recorder
        .record(tool_call("call-1"))
        .await
        .expect("a masked vocabulary token is not a recording failure");
    recorder
        .record(chunk("carried on", "m1"))
        .await
        .expect("the turn continues");
    let summary = recorder
        .finish()
        .await
        .expect("a masking false positive never aborts the session");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::ToolCall, EventKind::AssistantText],
        "the row keeps the kind the unscrubbed event decided"
    );
    assert_eq!(
        log[0].payload.get("tool_kind").and_then(Value::as_str),
        Some("[REDACTED]"),
        "the false positive costs the value's readability and nothing else"
    );
    assert_eq!(
        log[0].tool_call_id.as_deref(),
        Some("call-1"),
        "the column is taken from the masked document, so it is still filled"
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![0, 1],
        "an unreadable payload is a row like any other: no gap, no residue"
    );
    assert_eq!(summary.rows, 2);
}

/// What the render channel actually guarantees (module doc item 4, E2's ruling): it is offered the
/// **capture-time** scrub, one frame per chunk. A secret contained in one chunk never reaches the
/// tab; a secret split across two does, in cleartext, while the persisted row - scrubbed again
/// over the assembled run - carries neither half. Milestone 3 owns the chat tab and any stronger
/// render-path rule; this case exists so that weaker guarantee cannot drift silently.
#[tokio::test]
async fn the_render_channel_gets_capture_time_masking_only() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, Some(tx));

    let (head, tail) = SECRET.split_at(6);
    for text in [
        format!("whole {SECRET} here"),
        format!(" split {head}"),
        format!("{tail} done"),
    ] {
        recorder
            .record(chunk(&text, "m1"))
            .await
            .expect("recording must land");
    }
    let summary = recorder.finish().await.expect("close");
    assert_eq!(summary.dropped, 0, "the channel had room for every frame");

    let mut frames = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        let DriverEvent::AssistantChunk(text) = frame.event else {
            panic!("every frame of this script is an assistant chunk");
        };
        frames.push(text.text);
    }
    assert_eq!(
        frames.len(),
        3,
        "one frame per chunk, not one per flushed row"
    );
    assert_eq!(
        frames[0], "whole [REDACTED] here",
        "a secret contained in one chunk is masked before the frame is offered"
    );
    assert!(
        frames[1].contains(head) && frames[2].contains(tail),
        "the halves of a split secret do reach the tab in cleartext: {frames:?}"
    );

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        text_of(&log[0]),
        "whole [REDACTED] here split [REDACTED] done",
        "the persisted row is masked over the assembled run, which is the stronger guarantee"
    );
}

/// `raw` reaches the persisted row **and** the render frame when a chat tab is attached: the
/// recorder hands the row its own copy only because there is a live channel that still needs the
/// envelope. With no channel the blob is moved instead, which no observer can tell apart - the
/// frame is what would notice, so the frame is what this case checks.
#[tokio::test]
async fn raw_reaches_both_the_row_and_a_live_render_channel() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, true, Some(tx));

    let wire = json!({ "sessionUpdate": "agent_message_chunk", "n": 1 });
    recorder
        .record(raw_env(
            DriverEvent::AssistantChunk(TextChunk {
                text: "hello".to_owned(),
                message_id: Some("m1".to_owned()),
            }),
            wire.clone(),
        ))
        .await
        .expect("recording must land");
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(log[0].raw.as_ref(), Some(&wire), "the row keeps the blob");
    let frame = rx
        .try_recv()
        .expect("the attached tab is offered the frame");
    assert_eq!(
        frame.raw.as_ref(),
        Some(&wire),
        "and so does the frame: the row's copy is a copy, not a move"
    );
}

/// A session that closes without a `done` is a transport failure, not a silent success.
#[tokio::test]
async fn pump_reports_a_session_that_closed_without_done() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, false, None);
    let mut session = ScriptedSession::new(vec![chunk("half a sentence", "m1")]);

    let outcome = pump(&mut session, &mut recorder).await;
    assert!(
        matches!(outcome, Err(DriverError::Closed)),
        "a closed transport mid-turn is DriverError::Closed, got {outcome:?}"
    );
    recorder.finish().await.expect("close");
    assert_eq!(
        rows(&store, chat.step_id).await.len(),
        1,
        "what did arrive is still recorded"
    );
}
