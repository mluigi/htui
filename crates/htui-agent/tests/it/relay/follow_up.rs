//! Follow-ups: queued while a turn runs, sent at its end, and refused on cap, cancel or fence.

use super::*;

/// D6 steps 2-7 (PRD Q1, R-HIS-1): a follow-up queued while turn 0 is parked is claimed at the
/// turn's `done`, recorded at `turn + 1` masked by the executor's scrubber and sent; turn 1 runs,
/// and the session ends at its `done` with the window closed.
#[tokio::test(start_paused = true)]
async fn a_follow_up_queued_during_the_turn_is_sent_at_its_end() {
    let fx = leased().await;
    running(&fx).await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_turns(ends()), fx.step).await;
    let policy = PermissionPolicy::default();
    let relay = relay_with_follow_ups(&fx, &policy);
    let mut control = Control::never();

    let (out, id) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            let id = queued(&fx.store, fx.step, &follow_up_text()).await;
            answer(&fx.store, &row, ALLOW).await;
            Some(id)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "turn 1's `done` ends the session"
    );
    let id = id.expect("the client saw the parked request");
    let log = log(&fx.store, fx.step).await;
    assert_eq!(
        follow_ups_in(&log),
        vec![(1, json!({ "text": "also run [REDACTED] checks" }))],
        "recorded at turn 1, masked by the executor (R-HIS-1)"
    );
    let sent = position(&log, EventKind::FollowUp).expect("a follow_up row");
    assert!(
        log.len() > sent + 1 && log[sent + 1..].iter().all(|row| row.turn == 1),
        "turn 1's rows follow it: {log:?}"
    );
    assert_eq!(dones_in(&log), 2, "two turns");
    assert_eq!(
        the_follow_up(&fx.store, id),
        (RunCommandStatus::Applied, None, false),
        "claimed for the next turn, its text cleared (I-5)"
    );
    let windows = fx.store.follow_up_windows();
    assert_eq!(windows.len(), 1, "one window: {windows:?}");
    assert!(windows[0].closed_at.is_some(), "the exit closed it");
}

/// PRD Q1, "repeating until none is pending": a second follow-up queued during the first
/// follow-up's turn starts a third turn.
#[tokio::test(start_paused = true)]
async fn two_follow_ups_run_two_more_turns() {
    let fx = leased().await;
    running(&fx).await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let script = Script::turns(vec![parked_turn(), parked_again(SECOND), ends()]);
    let mut session = fake(script, fx.step).await;
    let policy = PermissionPolicy::default();
    let relay = relay_with_follow_ups(&fx, &policy);
    let mut control = Control::never();

    let (out, ids) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            let first = queued(&fx.store, fx.step, &follow_up_text()).await;
            answer(&fx.store, &row, ALLOW).await;
            let row = parked_row_for(&fx.store, SECOND).await?;
            let second = queued(&fx.store, fx.step, "and the docs").await;
            answer(&fx.store, &row, ALLOW).await;
            Some((first, second))
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "turn 2's `done` ends the session"
    );
    let (first, second) = ids.expect("the client saw both parked requests");
    let log = log(&fx.store, fx.step).await;
    assert_eq!(
        follow_ups_in(&log),
        vec![
            (1, json!({ "text": "also run [REDACTED] checks" })),
            (2, json!({ "text": "and the docs" })),
        ],
        "one follow_up row per extra turn"
    );
    assert_eq!(dones_in(&log), 3, "three turns");
    assert_eq!(
        the_follow_up(&fx.store, first),
        (RunCommandStatus::Applied, None, false)
    );
    assert_eq!(
        the_follow_up(&fx.store, second),
        (RunCommandStatus::Applied, None, false)
    );
}

/// D6 step 3: with nothing queued the session ends at its first `done` after one look; the window
/// writes no `session_event`, so the log is the one `follow_ups: false` writes.
#[tokio::test(start_paused = true)]
async fn without_a_follow_up_the_session_ends_at_its_first_done() {
    let (run, step) = (RunId::new(), StepId::new());
    let scrubber = scrubber();
    let policy = PermissionPolicy::default();

    let fx = leased_at(run, step).await;
    running(&fx).await;
    let hooked = Hooked::new(fx.store.clone());
    let relay = Relay {
        follow_ups: true,
        ..relay_over(&hooked, &fx, &policy)
    };
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(plain_script(), step).await;
    let out = within(drive(
        session.as_mut(),
        &mut recorder,
        Some(&relay),
        &mut Control::never(),
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    let bare = leased_at(run, step).await;
    running(&bare).await;
    let plain = super::relay(&bare, &policy);
    let mut recorder = fenced_recorder(&bare, &scrubber);
    let mut session = fake(plain_script(), step).await;
    let without = within(drive(
        session.as_mut(),
        &mut recorder,
        Some(&plain),
        &mut Control::never(),
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the turn's own `done`"
    );
    assert_eq!(out, without, "the same answer as without a window");
    assert_eq!(
        hooked.counts(),
        [1, 1, 0, 1, 0],
        "one open, one look, no claim, one close"
    );
    let windows = fx.store.follow_up_windows();
    assert_eq!(windows.len(), 1, "one window: {windows:?}");
    assert!(windows[0].closed_at.is_some(), "the exit closed it");
    let log = log(&fx.store, step).await;
    assert_eq!(dones_in(&log), 1, "one turn");
    assert_eq!(
        log,
        super::log(&bare.store, step).await,
        "row for row the log without a window"
    );
}

/// B-15: a follow-up that lands after the turn end's last look is not sent; the window's close
/// refuses it `FOLLOW_UP_SESSION_ENDED`.
#[tokio::test(start_paused = true)]
async fn a_follow_up_queued_after_the_last_check_is_refused_by_the_close() {
    let fx = leased().await;
    running(&fx).await;
    let step = fx.step;
    let hooked = Hooked::with_hook(
        fx.store.clone(),
        When::AfterRead,
        Box::new(move |store| {
            Box::pin(async move {
                queued(&store, step, &follow_up_text()).await;
            })
        }),
    );
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(plain_script(), fx.step).await;
    let policy = PermissionPolicy::default();
    let relay = Relay {
        follow_ups: true,
        ..relay_over(&hooked, &fx, &policy)
    };

    let out = within(drive(
        session.as_mut(),
        &mut recorder,
        Some(&relay),
        &mut Control::never(),
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the session ends at its first `done`"
    );
    assert_eq!(hooked.counts()[NEXT], 1, "one look, which missed the row");
    assert_eq!(
        follow_ups(&fx.store),
        vec![(
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        )],
        "the close refused it"
    );
    let log = log(&fx.store, fx.step).await;
    assert!(follow_ups_in(&log).is_empty(), "nothing was sent");
    assert_eq!(dones_in(&log), 1, "one turn");
}

/// D6 step 3, D7: a run-cap breach ends the turn `cancelled` (`enforce_breach`), and the follow-up
/// queued while it was parked is never applied; the close refuses it.
#[tokio::test(start_paused = true)]
async fn a_cap_breach_applies_no_follow_up() {
    let fx = leased().await;
    running(&fx).await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber).with_run_cap(RunCap {
        micros: 1_000,
        grace: Duration::ZERO,
        basis: CapBasis::Run,
    });
    let turn0 = {
        let mut events = vec![
            call(&format!("run the suite with {SECRET}")),
            park("Allow"),
            ScriptEvent::Emit(DriverEvent::Usage(UsageEvent {
                cost_micros: Some(5_000),
                ..UsageEvent::default()
            })),
        ];
        events.extend(finished());
        events
    };
    let mut session = fake(Script::turns(vec![turn0, ends()]), fx.step).await;
    let policy = PermissionPolicy::default();
    let relay = relay_with_follow_ups(&fx, &policy);
    let mut control = Control::never();

    let (out, id) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            let id = queued(&fx.store, fx.step, &follow_up_text()).await;
            answer(&fx.store, &row, ALLOW).await;
            Some(id)
        }
    );
    let _ = recorder.finish().await;

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::Cancelled
        }),
        "the breach's `done`"
    );
    let id = id.expect("the client saw the parked request");
    assert_eq!(
        the_follow_up(&fx.store, id),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        ),
        "the close refused it"
    );
    assert!(
        follow_ups_in(&log(&fx.store, fx.step).await).is_empty(),
        "nothing was sent"
    );
}

/// D6 step 3: a turn whose own `done` says `cancelled` applies no follow-up.
#[tokio::test(start_paused = true)]
async fn a_cancelled_stop_applies_no_follow_up() {
    let fx = leased().await;
    running(&fx).await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let turn0 = {
        let mut events = parked_turn();
        events.pop();
        events.push(ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::Cancelled,
        })));
        events
    };
    let mut session = fake(Script::turns(vec![turn0, ends()]), fx.step).await;
    let policy = PermissionPolicy::default();
    let relay = relay_with_follow_ups(&fx, &policy);
    let mut control = Control::never();

    let (out, id) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            let id = queued(&fx.store, fx.step, &follow_up_text()).await;
            answer(&fx.store, &row, ALLOW).await;
            Some(id)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::Cancelled
        }),
        "the turn's own `done`"
    );
    let id = id.expect("the client saw the parked request");
    assert_eq!(
        the_follow_up(&fx.store, id),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        ),
        "the close refused it"
    );
    let log = log(&fx.store, fx.step).await;
    assert!(follow_ups_in(&log).is_empty(), "nothing was sent");
    assert_eq!(dones_in(&log), 1, "one turn");
}

/// D6 step 3: a cancel signalled as the turn ends applies no follow-up and starts no turn; the
/// session's answer is still that turn's `done`.
#[tokio::test(start_paused = true)]
async fn a_cancel_signalled_at_the_turn_end_applies_no_follow_up() {
    let fx = leased().await;
    running(&fx).await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (sender, mut control) = control_channel();
    let mut session = CancelAtDone {
        inner: fake(two_turns(ends()), fx.step).await,
        sender,
        grace: Duration::from_secs(3),
    };
    let policy = PermissionPolicy::default();
    let relay = relay_with_follow_ups(&fx, &policy);

    let (out, id) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            let id = queued(&fx.store, fx.step, &follow_up_text()).await;
            answer(&fx.store, &row, ALLOW).await;
            Some(id)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "turn 0's `done`"
    );
    let id = id.expect("the client saw the parked request");
    assert_eq!(
        the_follow_up(&fx.store, id),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        ),
        "the close refused it"
    );
    let log = log(&fx.store, fx.step).await;
    assert!(follow_ups_in(&log).is_empty(), "nothing was sent");
    assert_eq!(dones_in(&log), 1, "no second turn");
}

/// D6 step 8: a cancel during a follow-up turn leaves through the graceful cancel, and the close
/// refuses what is still queued with the cancelled-session sentence.
#[tokio::test(start_paused = true)]
async fn a_cancel_during_a_follow_up_turn_closes_with_the_cancelled_sentence() {
    let fx = leased().await;
    running(&fx).await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let turn1 = vec![
        call("run the suite again"),
        ScriptEvent::ParkPermission(permission_request(SECOND, "Allow")),
        ScriptEvent::ExpectCancel,
    ];
    let mut session = fake(two_turns(turn1), fx.step).await;
    let policy = PermissionPolicy::default();
    let relay = relay_with_follow_ups(&fx, &policy);
    let (signal, mut control) = control_channel();

    let (out, ids) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            let first = queued(&fx.store, fx.step, &follow_up_text()).await;
            answer(&fx.store, &row, ALLOW).await;
            parked_row_for(&fx.store, SECOND).await?;
            let second = queued(&fx.store, fx.step, "and the docs").await;
            signal.send_replace(Signal::Cancel {
                grace: Duration::from_secs(3),
            });
            Some((first, second))
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled), "a graceful cancel");
    let (first, second) = ids.expect("the client saw both parked requests");
    assert_eq!(
        the_follow_up(&fx.store, first),
        (RunCommandStatus::Applied, None, false),
        "the first was sent"
    );
    assert_eq!(
        the_follow_up(&fx.store, second),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_CANCELLED.to_owned()),
            false
        ),
        "the close refused the second with the cancelled sentence"
    );
    let windows = fx.store.follow_up_windows();
    assert_eq!(windows.len(), 1, "one window: {windows:?}");
    assert!(
        windows[0].closed_at.is_some(),
        "the cancel's exit closed it"
    );
    assert_eq!(follow_ups_in(&log(&fx.store, fx.step).await).len(), 1);
}

/// D6 step 5, MOD-40 D1: a claim whose lease moved is the walk's fence; nothing more is written,
/// so the row stays pending with its text and the window stays open.
#[tokio::test(start_paused = true)]
async fn a_fenced_claim_ends_the_walk_and_closes_nothing() {
    let fx = leased().await;
    running(&fx).await;
    let (run, step, owner) = (fx.run, fx.step, fx.owner);
    let hooked = Hooked::with_hook(
        fx.store.clone(),
        When::BeforeRead,
        Box::new(move |store| {
            Box::pin(async move {
                queued(&store, step, &follow_up_text()).await;
                steal_lease(&store, run, owner).await;
            })
        }),
    );
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(
        Script::turns(vec![plain_script().turns[0].events.clone(), ends()]),
        step,
    )
    .await;
    let policy = PermissionPolicy::default();
    let relay = Relay {
        follow_ups: true,
        ..relay_over(&hooked, &fx, &policy)
    };

    let out = within(drive(
        session.as_mut(),
        &mut recorder,
        Some(&relay),
        &mut Control::never(),
    ))
    .await;

    assert_eq!(
        out,
        Err(DriverError::Store(StoreError::Fenced { step })),
        "the fenced claim is the answer"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(RunCommandStatus::Pending, None, true)],
        "a fenced writer writes nothing more: the row stays pending"
    );
    assert_eq!(hooked.counts()[CLOSE], 0, "no close was attempted");
    let windows = fx.store.follow_up_windows();
    assert_eq!(windows.len(), 1, "one window: {windows:?}");
    assert_eq!(windows[0].closed_at, None, "the window stays open");
    assert!(follow_ups_in(&log(&fx.store, step).await).is_empty());
}

/// I-8: `follow_ups: false` makes no follow-up call, and the log is today's.
#[tokio::test(start_paused = true)]
async fn drive_without_follow_ups_makes_no_follow_up_call() {
    let (run, step) = (RunId::new(), StepId::new());
    let scrubber = scrubber();
    let policy = PermissionPolicy::default();

    let fx = leased_at(run, step).await;
    let hooked = Hooked::new(fx.store.clone());
    let relay = relay_over(&hooked, &fx, &policy);
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(answered_script(), step).await;
    let mut control = Control::never();
    let (out, parked) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            answer(&fx.store, &row, ALLOW).await;
            Some(row)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    let today = leased_at(run, step).await;
    let plain = super::relay(&today, &policy);
    let mut recorder = fenced_recorder(&today, &scrubber);
    let mut session = fake(answered_script(), step).await;
    let (by_today, _) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&plain),
            &mut control
        )),
        async {
            let row = parked_row(&today.store).await?;
            answer(&today.store, &row, ALLOW).await;
            Some(row)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert!(parked.is_some(), "the request was relayed");
    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        })
    );
    assert_eq!(out, by_today, "the same answer");
    assert_eq!(hooked.counts(), [0; 5], "no follow-up call (I-8)");
    assert!(fx.store.follow_up_windows().is_empty(), "no window");
    assert_eq!(
        log(&fx.store, step).await,
        log(&today.store, step).await,
        "the same rows"
    );
}
