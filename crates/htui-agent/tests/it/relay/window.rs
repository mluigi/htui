//! The relay window: opening and closing it, and riding out transient store failures.

use super::*;

/// D6 step 4: a text the executor's scrubber refuses is never recorded: the row is refused with
/// the rule, no `follow_up` and no `scrub_residue` row is written, and the step is not failed.
#[tokio::test(start_paused = true)]
async fn an_executor_scrub_refusal_refuses_the_row_with_its_rule() {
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
            // The client's pattern-only check passes it (no token start before `sk-ant-`); the
            // executor masks the secret, which puts a token start right before it.
            let id = queued(&fx.store, fx.step, &format!("{SECRET}{RESIDUE}")).await;
            answer(&fx.store, &row, ALLOW).await;
            Some(id)
        }
    );
    recorder
        .finish()
        .await
        .expect("a refused follow-up does not fail the step");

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
            Some(executor_scrub_refusal("anthropic_api_key")),
            false
        ),
        "refused with the executor's rule"
    );
    let log = log(&fx.store, fx.step).await;
    assert!(follow_ups_in(&log).is_empty(), "nothing was sent");
    assert!(
        log.iter().all(|row| row.payload["code"] != "scrub_residue"),
        "no scrub_residue row: {log:?}"
    );
    assert_eq!(dones_in(&log), 1, "one turn");
}

/// D6 step 1, B-10: a window that did not open (a transient error) costs the step nothing: the
/// session runs, an enqueue is refused `NotStarted`, no turn end looks, and one close is tried.
#[tokio::test(start_paused = true)]
async fn a_failed_open_runs_the_session_without_a_window() {
    let fx = leased().await;
    running(&fx).await;
    let hooked = Hooked::new(fx.store.clone()).failing(OPEN, ALWAYS);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_turns(ends()), fx.step).await;
    let policy = PermissionPolicy::default();
    let relay = Relay {
        follow_ups: true,
        ..relay_over(&hooked, &fx, &policy)
    };
    let mut control = Control::never();

    let (out, refusal) = tokio::join!(
        within(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            let refusal = enqueue(&fx.store, fx.step, &follow_up_text()).await;
            answer(&fx.store, &row, ALLOW).await;
            Some(refusal)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the session ran"
    );
    assert_eq!(
        refusal,
        Some(FollowUpRequest::Refused(FollowUpRefusal::NotStarted)),
        "no window, no follow-up"
    );
    assert_eq!(
        hooked.counts(),
        [1, 0, 0, 1, 0],
        "one open, no look, one close attempt"
    );
    assert_eq!(dones_in(&log(&fx.store, fx.step).await), 1, "one turn");
}

/// D6 step 1: a window the lease no longer allows is the walk's fence, before the first pull.
#[tokio::test(start_paused = true)]
async fn a_fenced_open_drives_nothing() {
    let fx = leased().await;
    running(&fx).await;
    steal_lease(&fx.store, fx.run, fx.owner).await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = Queued::new([
        call_event("run the suite"),
        DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
    ]);
    let policy = PermissionPolicy::default();
    let relay = relay_with_follow_ups(&fx, &policy);

    let out = within(drive(
        &mut session,
        &mut recorder,
        Some(&relay),
        &mut Control::never(),
    ))
    .await;

    assert_eq!(
        out,
        Err(DriverError::Store(StoreError::Fenced { step: fx.step })),
        "the fenced open is the answer"
    );
    assert_eq!(session.queue.len(), 2, "the session was never pulled");
    assert!(
        log(&fx.store, fx.step).await.is_empty(),
        "nothing was pulled or recorded"
    );
    assert!(fx.store.follow_up_windows().is_empty(), "no window");
}

// ---------------------------------------------------------------------------------------------
// MOD-70 review M-4: the follow-up loop's failure and retry paths, over [`Hooked`]'s switches
// ---------------------------------------------------------------------------------------------

/// A [`Hooked`] whose first look finds [`follow_up_text`] queued for `step`: the queue happens
/// inside that look, before its read (and before its switch fails it).
fn queues_before_the_look(store: MemStore, step: StepId) -> Hooked {
    Hooked::with_hook(
        store,
        When::BeforeRead,
        Box::new(move |store| {
            Box::pin(async move {
                queued(&store, step, &follow_up_text()).await;
            })
        }),
    )
}

/// A [`Hooked`] whose first look misses [`follow_up_text`], queued for `step` right after that
/// read: the row is pending when the window closes.
fn queues_after_the_look(store: MemStore, step: StepId) -> Hooked {
    Hooked::with_hook(
        store,
        When::AfterRead,
        Box::new(move |store| {
            Box::pin(async move {
                queued(&store, step, &follow_up_text()).await;
            })
        }),
    )
}

/// Two turns that end at once: turn 1 is what a sent follow-up starts.
fn two_plain_turns() -> Script {
    Script::turns(vec![ends(), ends()])
}

/// `drive` over `hooked` with a follow-up window, `session` and `recorder`, within [`LIMIT`].
async fn drive_hooked<S: htui_core::store::RecorderStore>(
    fx: &Leased,
    hooked: &Hooked,
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, S>,
) -> Result<DoneEvent, DriverError> {
    let policy = PermissionPolicy::default();
    let relay = Relay {
        follow_ups: true,
        ..relay_over(hooked, fx, &policy)
    };
    within(drive(
        session,
        recorder,
        Some(&relay),
        &mut Control::never(),
    ))
    .await
}

/// The turn's own `done`.
const END_TURN: DoneEvent = DoneEvent {
    stop_reason: StopReason::EndTurn,
};

/// `step`'s one window, closed or not.
fn window_closed(store: &MemStore, step: StepId) -> bool {
    let windows: Vec<_> = store
        .follow_up_windows()
        .into_iter()
        .filter(|window| window.run_step_id == step)
        .collect();
    assert_eq!(windows.len(), 1, "one window for the step: {windows:?}");
    windows[0].closed_at.is_some()
}

/// D6 steps 5-7: a send that fails after the claim and the record fails the session with the
/// send's error. The row stays `applied` (the claim precedes the send by design), its text gone,
/// and the follow-up is in the step's log; the window still closes, refusing nothing.
#[tokio::test(start_paused = true)]
async fn a_failed_send_after_the_claim_fails_the_session_and_keeps_the_row_applied() {
    let fx = leased().await;
    running(&fx).await;
    let hooked = queues_before_the_look(fx.store.clone(), fx.step);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = FailingSend {
        inner: fake(two_plain_turns(), fx.step).await,
    };

    let out = drive_hooked(&fx, &hooked, &mut session, &mut recorder).await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Err(DriverError::Transport(SEND_FAILED.to_owned())),
        "the send's failure is the session's"
    );
    assert_eq!(
        hooked.counts(),
        [1, 1, 1, 1, 0],
        "one open, one look, one claim, one close"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(RunCommandStatus::Applied, None, false)],
        "claimed before the send: applied, its text gone (I-5)"
    );
    let log = log(&fx.store, fx.step).await;
    assert_eq!(
        follow_ups_in(&log),
        vec![(1, json!({ "text": "also run [REDACTED] checks" }))],
        "recorded before the send"
    );
    assert_eq!(dones_in(&log), 1, "no second turn");
    assert!(window_closed(&fx.store, fx.step), "the exit closed it");
}

/// D6 steps 5-6: a record that fails after the claim (the log's append is down) fails the session
/// with the store's error before anything is sent. The row stays `applied`, its text gone.
#[tokio::test(start_paused = true)]
async fn a_failed_record_after_the_claim_fails_the_session_and_keeps_the_row_applied() {
    let fx = leased().await;
    running(&fx).await;
    let down = Arc::new(AtomicBool::new(false));
    let hooked = queues_before_the_look(fx.store.clone(), fx.step).tripping(Arc::clone(&down));
    let flaky = FlakyAppends {
        store: &fx.store,
        down: Arc::clone(&down),
    };
    let scrubber = scrubber();
    let mut recorder = Recorder::new(&flaky, &scrubber, fx.step, false, None)
        .with_fence(StepFence::Lease(fx.owner));
    let mut session = fake(two_plain_turns(), fx.step).await;

    let out = drive_hooked(&fx, &hooked, session.as_mut(), &mut recorder).await;
    down.store(false, Ordering::SeqCst);
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Err(DriverError::Store(StoreError::Unreachable(
            "the log is switched off".to_owned()
        ))),
        "the record's failure is the session's"
    );
    assert_eq!(
        hooked.counts(),
        [1, 1, 1, 1, 0],
        "one open, one look, one claim, one close"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(RunCommandStatus::Applied, None, false)],
        "the claim stands: applied, its text gone (I-5)"
    );
    assert_eq!(
        dones_in(&log(&fx.store, fx.step).await),
        1,
        "nothing was sent: no second turn"
    );
    assert!(window_closed(&fx.store, fx.step), "the exit closed it");
}

/// B-11: a claim the store fails (not a fence) is a `warn`: the session ends at its turn's
/// `done`, and the window's close refuses the row it could not claim.
#[tokio::test(start_paused = true)]
async fn a_failed_claim_ends_the_session_and_the_close_refuses_the_row() {
    let fx = leased().await;
    running(&fx).await;
    let hooked = queues_before_the_look(fx.store.clone(), fx.step).failing(SETTLE, ALWAYS);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_plain_turns(), fx.step).await;

    let out = drive_hooked(&fx, &hooked, session.as_mut(), &mut recorder).await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Ok(END_TURN), "turn 0's `done` ends the session");
    assert_eq!(
        hooked.counts(),
        [1, 1, 1, 1, 0],
        "one open, one look, one failed claim, one close"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        )],
        "the close refused it, its text gone"
    );
    let log = log(&fx.store, fx.step).await;
    assert!(follow_ups_in(&log).is_empty(), "nothing was sent");
    assert_eq!(dones_in(&log), 1, "one turn");
}

/// B-11: the look rides out `TRANSIENT_READS - 1` transient failures and reads the row on the
/// last attempt; the follow-up is sent and turn 1 runs.
#[tokio::test(start_paused = true)]
async fn the_look_rides_out_transient_failures() {
    let fx = leased().await;
    running(&fx).await;
    let hooked =
        queues_before_the_look(fx.store.clone(), fx.step).failing(NEXT, TRANSIENT_READS - 1);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_plain_turns(), fx.step).await;

    let out = drive_hooked(&fx, &hooked, session.as_mut(), &mut recorder).await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Ok(END_TURN), "turn 1's `done` ends the session");
    assert_eq!(
        hooked.counts(),
        [1, TRANSIENT_READS + 1, 1, 1, 0],
        "turn 0's look took every attempt, turn 1's one; one claim, one close"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(RunCommandStatus::Applied, None, false)],
        "sent, its text gone"
    );
    let log = log(&fx.store, fx.step).await;
    assert_eq!(follow_ups_in(&log).len(), 1, "one follow-up recorded");
    assert_eq!(dones_in(&log), 2, "two turns");
}

/// B-11: a look that keeps failing gives up after `TRANSIENT_READS` attempts; the session ends at
/// turn 0's `done`, and the window's close refuses the row nobody read.
#[tokio::test(start_paused = true)]
async fn the_look_gives_up_after_its_transient_reads() {
    let fx = leased().await;
    running(&fx).await;
    let hooked = queues_before_the_look(fx.store.clone(), fx.step).failing(NEXT, ALWAYS);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_plain_turns(), fx.step).await;

    let out = drive_hooked(&fx, &hooked, session.as_mut(), &mut recorder).await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Ok(END_TURN), "turn 0's `done` ends the session");
    assert_eq!(
        hooked.counts(),
        [1, TRANSIENT_READS, 0, 1, 0],
        "every attempt failed; no claim, one close"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        )],
        "the close refused it, its text gone"
    );
    assert_eq!(dones_in(&log(&fx.store, fx.step).await), 1, "one turn");
}

/// B-10: an open window's close retries transient failures and lands on its last attempt,
/// refusing the row queued after the last look.
#[tokio::test(start_paused = true)]
async fn an_open_windows_close_rides_out_transient_failures() {
    let fx = leased().await;
    running(&fx).await;
    let hooked =
        queues_after_the_look(fx.store.clone(), fx.step).failing(CLOSE, TRANSIENT_READS - 1);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_plain_turns(), fx.step).await;

    let out = drive_hooked(&fx, &hooked, session.as_mut(), &mut recorder).await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Ok(END_TURN), "turn 0's `done` ends the session");
    assert_eq!(
        hooked.counts(),
        [1, 1, 0, TRANSIENT_READS, 0],
        "the close took every attempt"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        )],
        "the last attempt refused it, its text gone"
    );
    assert!(window_closed(&fx.store, fx.step), "the close landed");
}

/// B-10, R-3: an open window's close that keeps failing gives up after `TRANSIENT_READS`
/// attempts with a `warn`. The row stays pending with its text and the window open: what the
/// engine closes when it settles the run terminal (review M-3), a cancel or the next re-take.
#[tokio::test(start_paused = true)]
async fn an_open_windows_close_gives_up_after_its_transient_reads() {
    let fx = leased().await;
    running(&fx).await;
    let hooked = queues_after_the_look(fx.store.clone(), fx.step).failing(CLOSE, ALWAYS);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_plain_turns(), fx.step).await;

    let out = drive_hooked(&fx, &hooked, session.as_mut(), &mut recorder).await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(END_TURN),
        "a close that fails is not the session's error"
    );
    assert_eq!(
        hooked.counts(),
        [1, 1, 0, TRANSIENT_READS, 0],
        "the close took every attempt"
    );
    assert_eq!(
        follow_ups(&fx.store),
        vec![(RunCommandStatus::Pending, None, true)],
        "stranded: pending, its text kept"
    );
    assert!(!window_closed(&fx.store, fx.step), "the window stays open");
}

/// B-10: a window whose open failed gets one close attempt, whose failure is a `warn`.
#[tokio::test(start_paused = true)]
async fn a_window_that_never_opened_tries_one_close() {
    let fx = leased().await;
    running(&fx).await;
    let hooked = Hooked::new(fx.store.clone())
        .failing(OPEN, ALWAYS)
        .failing(CLOSE, ALWAYS);
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = fake(two_plain_turns(), fx.step).await;

    let out = drive_hooked(&fx, &hooked, session.as_mut(), &mut recorder).await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Ok(END_TURN), "the session ran");
    assert_eq!(
        hooked.counts(),
        [1, 0, 0, 1, 0],
        "one failed open, no look, one failed close"
    );
    assert!(fx.store.follow_up_windows().is_empty(), "no window");
}
