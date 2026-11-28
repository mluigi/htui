//! A parked request: stale rows, fenced answers, a failing session, a drive without a relay.

use super::*;

/// B-16, D5: a newer session of the step supersedes the parked row (`stale`), and `drive` reads
/// that back as a cancel with `Relay.grace`.
#[tokio::test(start_paused = true)]
async fn a_stale_row_read_back_ends_the_turn_as_a_cancel() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, seen) = watched(Some(fake(cancelled_script(), fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let mut control = Control::never();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            fx.store
                .open_permission(OpenPermission {
                    id: PermissionId::new(),
                    run_id: fx.run,
                    run_step_id: fx.step,
                    session: RelaySessionId::new(),
                    request_id: "perm-newer".to_owned(),
                    tool_call_id: None,
                    summary: None,
                    options: Vec::new(),
                    owner: fx.owner,
                })
                .await
                .expect("a newer session of the step opens a row");
            Some(row)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled), "a stale row is a cancel");
    let parked = parked.expect("the request was relayed");
    let row = fx
        .store
        .permission(parked.id)
        .await
        .expect("the row reads")
        .expect("the row exists");
    assert_eq!(
        row.status,
        PermissionStatus::Stale,
        "the newer session staled it (D5)"
    );
    assert_eq!(
        seen.cancels(),
        vec![RELAY_GRACE],
        "the cancel takes Relay.grace (B-16)"
    );
    let answers = answers_in(&log(&fx.store, fx.step).await);
    assert_eq!(answers.len(), 1, "I-7's row once: {answers:?}");
    assert_eq!(answers[0]["cancelled"], true);
}

/// D4: an answer that can no longer be applied under the lease is `Fenced { step }`, and the
/// session is never answered.
#[tokio::test(start_paused = true)]
async fn an_answer_whose_lease_is_gone_is_fenced() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, seen) = watched(Some(fake(answered_script(), fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let mut control = Control::never();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            answer(&fx.store, &row, ALLOW).await;
            assert!(
                fx.store
                    .release_lease(fx.run, fx.owner)
                    .await
                    .expect("the release is answered"),
                "the executor's lease is released before its next poll"
            );
            Some(row)
        }
    );

    assert_eq!(
        out,
        Err(DriverError::Store(StoreError::Fenced { step: fx.step })),
        "the apply is fenced (D4)"
    );
    assert!(parked.is_some(), "the request was relayed");
    assert!(seen.answers().is_empty(), "the session got no answer");
    assert_eq!(
        the_one_row(&fx.store).status,
        PermissionStatus::Answered,
        "a fenced executor writes nothing more: the row stays `answered`"
    );
}

/// B-15: a session that fails after its row was opened leaves no row of the session `pending` or
/// `answered`.
#[tokio::test(start_paused = true)]
async fn a_session_that_fails_while_parked_leaves_no_pending_row() {
    // The session refuses the applied answer.
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, _seen) = watched(
        Some(fake(answered_script(), fx.step).await),
        Mode::FailAnswers,
    );
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let mut control = Control::never();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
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

    assert_eq!(
        out,
        Err(DriverError::Closed),
        "the session's failure is the answer"
    );
    assert!(parked.is_some(), "the request was relayed");
    let rows = fx.store.relay_rows();
    assert_eq!(
        rows.iter().map(|row| row.status).collect::<Vec<_>>(),
        vec![PermissionStatus::Applied],
        "the CAS ran, and nothing is left pending or answered"
    );

    // The relay store's read fails while parked.
    let fx = leased().await;
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, _seen) = watched(Some(fake(answered_script(), fx.step).await), Mode::Forward);
    let failing = FailingReads::always(fx.store.clone());
    let relay = Relay {
        store: &failing,
        owner: fx.owner,
        run: fx.run,
        step: fx.step,
        session: RelaySessionId::new(),
        policy: &policy,
        poll: POLL,
        grace: RELAY_GRACE,
        now: &at,
        follow_ups: false,
    };

    let out = within(drive(
        &mut session,
        &mut recorder,
        Some(&relay),
        &mut control,
    ))
    .await;

    assert!(
        matches!(out, Err(DriverError::Store(StoreError::Unreachable(_)))),
        "the failed read is the answer, got {out:?}"
    );
    assert_eq!(
        fx.store
            .relay_rows()
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        vec![PermissionStatus::Stale],
        "the leftover row is marked stale (B-15)"
    );
}

/// I-8: `drive` with no relay and a control nothing signals is `pump`: the same answer and the
/// same rows over a script that parks.
#[tokio::test(start_paused = true)]
async fn drive_without_a_relay_is_pump() {
    let (run, step) = (RunId::new(), StepId::new());
    let scrubber = scrubber();

    let pumped = leased_at(run, step).await;
    let mut recorder = fenced_recorder(&pumped, &scrubber);
    let mut session = fake(answered_script(), step).await;
    let by_pump = within(pump(session.as_mut(), &mut recorder)).await;
    let _ = recorder.finish().await;

    let driven = leased_at(run, step).await;
    let mut recorder = fenced_recorder(&driven, &scrubber);
    let mut session = fake(answered_script(), step).await;
    let by_drive = within(drive(
        session.as_mut(),
        &mut recorder,
        None::<&Relay<'_, NoRelay>>,
        &mut Control::never(),
    ))
    .await;
    let _ = recorder.finish().await;

    assert!(
        matches!(&by_pump, Err(DriverError::Transport(message)) if message.contains("is parked")),
        "pump pulls past the park and the transport refuses: {by_pump:?}"
    );
    assert_eq!(by_drive, by_pump, "the same answer");
    assert_eq!(
        log(&driven.store, step).await,
        log(&pumped.store, step).await,
        "the same rows"
    );
    assert!(driven.store.relay_rows().is_empty(), "and no relay row");
}
