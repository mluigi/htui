//! The `cap` topic of `recorder`.

use super::*;

/// A batch-basis allowance names the batch and its setting, and never the run's.
#[tokio::test]
async fn a_batch_basis_breach_names_the_batch_setting() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let batch = htui_core::model::BatchId::new();
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, None).with_run_cap(RunCap {
            basis: CapBasis::Batch(batch),
            ..run_cap(300)
        });
    let mut session = ScriptedSession::cancelling(
        vec![usage(Some(350), None)],
        vec![env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::Cancelled,
        }))],
    );
    pump(&mut session, &mut recorder)
        .await
        .expect("the capped turn still reaches an end");

    let log = rows(&store, chat.step_id).await;
    let message = log
        .iter()
        .find(|row| row.kind == EventKind::Error)
        .and_then(|row| row.payload["message"].as_str().map(str::to_owned))
        .expect("an error row carries the breach");
    assert!(
        message.contains("per_token_cap_batch") && message.contains(&batch.to_string()),
        "the row names the batch setting and the batch: {message}"
    );
    assert!(
        !message.contains("per_token_cap_run"),
        "and not the run setting: {message}"
    );
    assert!(
        message.contains("the remainder of batch"),
        "it still reads as a remainder: {message}"
    );
}

/// The closing sequence of §11 criterion 8, with the one row that is allowed to sit inside it: a
/// `tool_result` the transport's own cancel synthesized for a call that was still open.
///
/// The conformance case pins adjacency with no open call, which is the strongest form of "within
/// one event". This is the other interleaving, and it is the *live* one — a cap breach mid-tool-call
/// is exactly when a cancel has a call to terminate (`docs/ANA-4.md` §4.3 makes synthesizing that
/// result a MUST, so the row cannot be suppressed to make the two closing rows adjacent). What
/// criterion 8 actually asserts survives it: the **last two** rows are `error` then `done`.
///
/// It also pins that the verdict is reported **once**. `enforce_breach` records whatever the cancel
/// produced through the same `record`, and a `check_cap` that answered a second time would send a
/// second cancel into a session that is already closing.
#[tokio::test]
async fn a_breach_is_reported_once_and_the_closing_rows_are_error_then_done() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, None).with_run_cap(run_cap(300));
    let mut session = ScriptedSession::cancelling(
        vec![
            tool_call("call-1"),
            usage(Some(100), None),
            usage(Some(250), None),
            // Never pulled: the cancel drops the rest of the turn, and a build that detected the
            // breach without cancelling would record this row and prove itself wrong.
            chunk("after the cap", "m1"),
        ],
        vec![
            tool_result("call-1", json!({ "text": "cancelled" })),
            env(DriverEvent::Done(DoneEvent {
                stop_reason: StopReason::Cancelled,
            })),
        ],
    );

    let stop = pump(&mut session, &mut recorder)
        .await
        .expect("the capped turn still reaches an end");
    assert_eq!(
        stop.stop_reason,
        StopReason::Cancelled,
        "`pump` reports the cancelled end its own breach arm produced"
    );

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![
            EventKind::ToolCall,
            EventKind::Usage,
            EventKind::Usage,
            EventKind::ToolResult,
            EventKind::Error,
            EventKind::Done,
        ],
        "the synthesized result of the open call lands between the breaching row and the error, \
         and the last two rows are still the closing pair"
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (0..6).collect::<Vec<_>>(),
        "seq stays gapless across the closing sequence"
    );
    let error = &log[4];
    assert_eq!(error.payload["code"], json!("cap_exceeded"));
    assert_eq!(
        error.role,
        EventRole::Htui,
        "`htui` authored the row, as it authors every row it writes itself"
    );
    assert!(
        error.payload["message"]
            .as_str()
            .is_some_and(
                |message| message.contains("per_token_cap_run") && message.contains("estimated")
            ),
        "the message names the setting and says the figure is an estimate: {:?}",
        error.payload["message"]
    );
    assert_eq!(
        error.payload["message"],
        json!(
            "session allowance reached: an estimated $0.0003 (350 micros) spent against an \
             allowance of $0.0003 (300 micros), the remainder of \
             project.settings.per_token_cap_run; the session was cancelled"
        ),
        "a run-basis allowance names the run setting it is the remainder of"
    );
    assert_eq!(log[5].payload["stop_reason"], json!("cancelled"));
    assert_eq!(
        log.iter().filter(|row| row.kind == EventKind::Done).count(),
        1,
        "exactly one `done` per turn (§4.1): the transport's own was withheld"
    );

    let again = recorder
        .record(usage(Some(1_000), None))
        .await
        .expect("a later row still records");
    assert_eq!(
        again, None,
        "the verdict is spent: a second breach would cancel a session that is already closed"
    );
    let summary = recorder.finish().await.expect("close");
    assert_eq!(
        summary.cap_breach,
        Some(CapBreach {
            cap_micros: 300,
            spent_micros: 350,
            at: at(),
        }),
        "and the summary carries the one verdict, not the last row's arithmetic"
    );
}

/// Blueprint H-4: the agent's own `done` can arrive inside the grace window saying `end_turn` —
/// the ACP transport records whatever `StopReason` the adapter sent, and the fake queues its own.
/// Recording it as it stood would make the step's last row say the turn finished normally, which is
/// the one thing criterion 8 forbids.
///
/// `enforce_breach` is called directly here, which is the seam the worker's `run_turn` uses: the
/// case is about the shared sequence and not about which loop reached it.
#[tokio::test]
async fn a_transport_done_that_says_end_turn_is_still_recorded_cancelled() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, None).with_run_cap(run_cap(100));
    let mut session = ScriptedSession::cancelling(
        Vec::new(),
        vec![env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }))],
    );

    let breach = recorder
        .record(usage(Some(100), None))
        .await
        .expect("recording must land")
        .expect("a spend equal to the cap has reached it");
    let stop = htui_agent::record::enforce_breach(&mut session, &mut recorder, breach)
        .await
        .expect("the closing rows must land");
    assert_eq!(
        stop.stop_reason,
        StopReason::Cancelled,
        "the end handed back to the turn loop is the cancelled one"
    );
    recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::Usage, EventKind::Error, EventKind::Done]
    );
    assert_eq!(
        log[2].payload["stop_reason"],
        json!("cancelled"),
        "the transport said `end_turn`; the log says what happened"
    );
    assert_eq!(
        log[2].at,
        at(),
        "the withheld `done`'s own capture time is kept, so `keep_raw_events` still explains the \
         row"
    );
}

/// Blueprint H-5: a context-only `usage` row reports no USD cost, and a cap of `0` compared
/// against `cost_micros.unwrap_or(0)` would cancel a session that has spent nothing.
///
/// `0` is a real cap — it cancels on the first **costed** row — and this is the other half of that
/// sentence: until one arrives there is nothing to compare, which is `agy`'s whole shape (§7's own
/// table) and the opening rows of every `claude` turn.
#[tokio::test]
async fn no_cap_and_context_only_usage_never_breach() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, None).with_run_cap(run_cap(0));

    for _ in 0..3 {
        assert_eq!(
            recorder
                .record(usage(None, None))
                .await
                .expect("recording must land"),
            None,
            "a row that reports no USD cost cannot reach a cap denominated in USD micros"
        );
    }
    let summary = recorder.finish().await.expect("close");
    assert_eq!(summary.cap_breach, None);
    assert!(
        !rows(&store, chat.step_id)
            .await
            .iter()
            .any(|row| row.kind == EventKind::Error),
        "and no `cap_exceeded` row was written"
    );
}

/// A cap of `0` is a cap and not an absent one (plan D70): it cancels on the first row that reports
/// any USD cost at all, however small.
#[tokio::test]
async fn a_cap_of_zero_cancels_on_the_first_costed_row() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, None).with_run_cap(run_cap(0));

    assert_eq!(
        recorder
            .record(usage(None, None))
            .await
            .expect("recording must land"),
        None,
        "the context-only row before it has nothing to compare"
    );
    assert_eq!(
        recorder
            .record(usage(Some(1), None))
            .await
            .expect("recording must land"),
        Some(CapBreach {
            cap_micros: 0,
            spent_micros: 1,
            at: at(),
        }),
        "one micro against a cap of zero is `spent >= cap`"
    );
    recorder.finish().await.expect("close");
}

/// Blueprint H-2: the flush that writes the two closing rows can be refused, and the rows are then
/// **owed**, not lost.
///
/// The recorder's existing rule does the work — a refused flush commits nothing, keeps the numbered
/// batch in `unflushed` and re-offers it at the same `seq` — and the reason it covers criterion 8
/// is that the closing pair is buffered *before* that flush, so the breaching row and the two rows
/// about it are owed together. `finish` then writes all three, in order, gapless.
#[tokio::test]
async fn a_refused_flush_leaves_the_two_closing_rows_owed_not_lost() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, None).with_run_cap(run_cap(300));
    let mut session = ScriptedSession::cancelling(
        Vec::new(),
        vec![env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::Cancelled,
        }))],
    );

    let breach = recorder
        .record(usage(Some(350), None))
        .await
        .expect("recording must land")
        .expect("the cap is reached");
    store.refuse_next_appends(1);
    let refused = htui_agent::record::enforce_breach(&mut session, &mut recorder, breach).await;
    assert!(
        matches!(refused, Err(DriverError::Store(_))),
        "a store that refuses the closing flush is reported, got {refused:?}"
    );
    let summary = recorder.finish().await.expect("the retry lands");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::Usage, EventKind::Error, EventKind::Done],
        "the closing pair is written by the next flush, in the order it was authored"
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![0, 1, 2],
        "at the very seq the refused flush had given them"
    );
    assert_eq!(
        summary.usage["cost_micros"], 350,
        "and the breaching row was summed exactly once, not once per attempt"
    );
}

/// Review L-1: the tab is told about the cap **before** the flush that could fail, so a store that
/// refuses the closing write costs a retry and not the two frames.
///
/// Plan D73 rules that the `error` row *is* how a breach becomes visible — the chat tab renders it
/// and nothing else on screen says a cap fired. Sending it after the flush meant the one path where
/// the rows are owed (blueprint H-2) was also the one path where the user was told nothing: the tab
/// got the transport error and `Ended{EndTurn}` while the log said `done{cancelled}`. The channel is
/// a `try_send` the same task drains, so moving the frames earlier cannot stall or fail.
#[tokio::test]
async fn the_closing_frames_reach_the_tab_even_when_their_flush_is_refused() {
    let chat = chat_spec();
    let scrubber = scrubber();
    let store = open_chat(&chat).await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, Some(tx)).with_run_cap(run_cap(300));
    let mut session = ScriptedSession::cancelling(
        Vec::new(),
        vec![env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::Cancelled,
        }))],
    );

    let breach = recorder
        .record(usage(Some(350), None))
        .await
        .expect("recording must land")
        .expect("the cap is reached");
    store.refuse_next_appends(1);
    let refused = htui_agent::record::enforce_breach(&mut session, &mut recorder, breach).await;
    assert!(
        matches!(refused, Err(DriverError::Store(_))),
        "the caller still hears that the closing write failed, got {refused:?}"
    );

    let frames: Vec<DriverEvent> = core::iter::from_fn(|| rx.try_recv().ok())
        .map(|frame| frame.event)
        .collect();
    match frames.as_slice() {
        [
            DriverEvent::Usage(_),
            DriverEvent::Error(error),
            DriverEvent::Done(done),
        ] => {
            assert_eq!(error.code, "cap_exceeded");
            assert_eq!(
                done.stop_reason,
                StopReason::Cancelled,
                "the frame says what the log's last row says"
            );
        }
        other => panic!("the breaching row and both closing frames reach the tab: {other:?}"),
    }

    // And the rows are still owed rather than lost, which is what makes the frames honest.
    recorder.finish().await.expect("the retry lands");
    assert_eq!(
        rows(&store, chat.step_id)
            .await
            .iter()
            .map(|row| row.kind)
            .collect::<Vec<_>>(),
        vec![EventKind::Usage, EventKind::Error, EventKind::Done]
    );
}

/// Review M-1: a breach detected on a row whose flush the store then refuses is **still reported**.
///
/// The unreadable path is the one that could lose it. `record_unreadable` sums the masked payload
/// and compares the cap *before* its trailing flush, so when that flush fails the session is in the
/// worst possible state: the spend is counted, `cap_breached` is `Some` — which makes every later
/// `check_cap` answer `None` — and the caller has an error where the verdict should be. The worker
/// logs a recording error and carries on (`agent_worker::record`), so a build that returned the
/// error instead of the verdict would disarm the cap for the rest of the session on one masked row
/// plus one store fault: a run that was supposed to be bounded, running unbounded, with nothing on
/// screen saying so.
///
/// Nothing is traded for that: the refused batch stays in `unflushed` and the closing sequence the
/// verdict triggers writes it ahead of the two closing rows (blueprint H-2), which is what the row
/// order below asserts.
#[tokio::test]
async fn a_breach_survives_the_refused_flush_of_the_row_that_caused_it() {
    let chat = chat_spec();
    // A masked `output_tokens` sends the row down the unreadable path; `cost_micros` stays
    // readable, so the row is summed and the cap is compared exactly as on the readable path.
    let scrubber = MaskKey("output_tokens");
    let store = open_chat(&chat).await;
    let mut recorder =
        Recorder::new(&store, &scrubber, chat.step_id, false, None).with_run_cap(run_cap(300));
    let mut session = ScriptedSession::cancelling(
        Vec::new(),
        vec![env(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::Cancelled,
        }))],
    );

    store.refuse_next_appends(1);
    let breach = recorder
        .record(env(DriverEvent::Usage(UsageEvent {
            output_tokens: Some(5),
            cost_micros: Some(350),
            ..UsageEvent::default()
        })))
        .await
        .expect("a refused flush is not what the caller hears about: the breach is")
        .expect("the row was summed and reached the cap, so the cap fired");
    assert_eq!(
        breach,
        CapBreach {
            cap_micros: 300,
            spent_micros: 350,
            at: at(),
        },
        "the verdict names the cap, the spend that reached it and the row that did"
    );

    // And the verdict is answerable: the sequence the worker would run next lands the row the
    // refused flush was carrying, in front of the pair it writes itself.
    let stop = htui_agent::record::enforce_breach(&mut session, &mut recorder, breach)
        .await
        .expect("the closing sequence writes the owed row and the two closing ones");
    assert_eq!(stop.stop_reason, StopReason::Cancelled);
    let summary = recorder.finish().await.expect("close");

    let log = rows(&store, chat.step_id).await;
    assert_eq!(
        log.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![EventKind::Usage, EventKind::Error, EventKind::Done],
        "the owed row is re-offered ahead of the closing pair (blueprint H-2)"
    );
    assert_eq!(
        log.iter().map(|row| row.seq).collect::<Vec<_>>(),
        vec![0, 1, 2],
        "at the seq the refused flush had given it"
    );
    assert_eq!(log[1].payload["code"], json!("cap_exceeded"));
    assert_eq!(log[2].payload["stop_reason"], json!("cancelled"));
    assert_eq!(
        summary.usage["cost_micros"], 350,
        "and the breaching row was summed once, not once per attempt"
    );
    assert_eq!(
        summary.cap_breach,
        Some(breach),
        "the session's one verdict is the one the refused flush could not swallow"
    );
}
