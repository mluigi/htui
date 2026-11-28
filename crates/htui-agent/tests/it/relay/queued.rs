//! Requests queued behind a parked one, and a parked poll over failing reads.

use super::*;

/// I-7 over a whole log: the requests and answers are exactly `requests`, each answered once,
/// right after itself, `{option_id: null, by: "policy", cancelled: true}`; the log ends at the
/// cancel's `done`.
fn assert_each_answered_cancelled(log: &[SessionEvent], requests: &[&str]) {
    let rows: Vec<(EventKind, String)> = log
        .iter()
        .filter(|row| {
            matches!(
                row.kind,
                EventKind::PermissionRequest | EventKind::PermissionAnswer
            )
        })
        .map(|row| {
            let id = row.payload["request_id"].as_str().unwrap_or_default();
            (row.kind, id.to_owned())
        })
        .collect();
    let expected: Vec<(EventKind, String)> = requests
        .iter()
        .flat_map(|id| {
            [
                (EventKind::PermissionRequest, (*id).to_owned()),
                (EventKind::PermissionAnswer, (*id).to_owned()),
            ]
        })
        .collect();
    assert_eq!(rows, expected, "each request answered once, after itself");
    for answer in answers_in(log) {
        assert_eq!(answer["option_id"], Value::Null, "{answer}");
        assert_eq!(answer["by"], "policy", "{answer}");
        assert_eq!(answer["cancelled"], true, "{answer}");
    }
    assert_eq!(
        log.last().map(|row| row.payload["stop_reason"].clone()),
        Some(json!("cancelled")),
        "the log ends at the cancel's `done`"
    );
}

/// I-7: a request queued behind the parked one when the cancel lands was answered `cancelled` by
/// the transport with the parked one, so the drain records its answer too.
#[tokio::test(start_paused = true)]
async fn a_request_queued_behind_the_parked_one_is_answered_cancelled_too() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let mut session = Queued::new([
        call_event("run the suite"),
        DriverEvent::PermissionRequest(permission_request(REQUEST, "Allow")),
        DriverEvent::PermissionRequest(permission_request(QUEUED, "Allow")),
    ]);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let (signal, mut control) = control_channel();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            signal.send_replace(Signal::Cancel {
                grace: Duration::from_secs(3),
            });
            Some(row)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled), "a graceful cancel");
    assert_eq!(
        parked.expect("a request was parked").request_id,
        REQUEST,
        "the first request is the parked one"
    );
    assert_each_answered_cancelled(&log(&fx.store, fx.step).await, &[REQUEST, QUEUED]);
}

/// I-7: a cancel that lands while a request is queued but not yet pulled parks nothing, and the
/// drain still records the request's `cancelled` answer. Without a relay (I-8) it records none.
#[tokio::test(start_paused = true)]
async fn a_request_queued_when_the_cancel_lands_is_answered_cancelled() {
    let script = || {
        Queued::new([
            call_event("run the suite"),
            DriverEvent::PermissionRequest(permission_request(REQUEST, "Allow")),
        ])
    };
    let cancel = Signal::Cancel {
        grace: Duration::from_secs(3),
    };
    let scrubber = scrubber();
    let policy = PermissionPolicy::default();

    let fx = leased().await;
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let relay = relay(&fx, &policy);
    let (signal, mut control) = control_channel();
    signal.send_replace(cancel);
    let out = within(drive(
        &mut script(),
        &mut recorder,
        Some(&relay),
        &mut control,
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled), "a graceful cancel");
    assert!(fx.store.relay_rows().is_empty(), "nothing was parked");
    assert_each_answered_cancelled(&log(&fx.store, fx.step).await, &[REQUEST]);

    let fx = leased().await;
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (signal, mut control) = control_channel();
    signal.send_replace(cancel);
    let out = within(drive(
        &mut script(),
        &mut recorder,
        None::<&Relay<'_, NoRelay>>,
        &mut control,
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled), "a graceful cancel");
    let log = log(&fx.store, fx.step).await;
    assert!(
        position(&log, EventKind::PermissionRequest).is_some(),
        "the request is recorded: {log:?}"
    );
    assert!(answers_in(&log).is_empty(), "and no answer without a relay");
}

// ---------------------------------------------------------------------------------------------
// Store blips
// ---------------------------------------------------------------------------------------------

/// I-6: a store blip inside the cancel sequence does not turn the graceful cancel into a failure.
/// The settle and the recordings are best-effort there: the rows a refused flush numbered stay
/// owed and land at the recorder's next flush (MOD-40 D3), and a `pending` row left behind is
/// unanswerable once the lease is gone (D3, D5). Before the fix both ended `Err(Store(..))`.
#[tokio::test(start_paused = true)]
async fn a_store_blip_during_a_cancel_still_ends_it_as_a_cancel() {
    let scrubber = scrubber();
    let policy = PermissionPolicy::default();
    let grace = Duration::from_secs(3);

    // The settle fails.
    let fx = leased().await;
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, _seen) =
        watched(Some(fake(cancelled_script(), fx.step).await), Mode::Forward);
    let failing = FailingSettles(fx.store.clone());
    let relay = relay_over(&failing, &fx, &policy);
    let (signal, mut control) = control_channel();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            signal.send_replace(Signal::Cancel { grace });
            Some(row)
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Err(DriverError::Cancelled),
        "the failed settle is a warn"
    );
    assert!(parked.is_some(), "the request was relayed");
    assert_eq!(
        the_one_row(&fx.store).status,
        PermissionStatus::Pending,
        "the settle did not land"
    );
    assert_each_answered_cancelled(&log(&fx.store, fx.step).await, &[REQUEST]);

    // The log's appends fail from the cancel on.
    let fx = leased().await;
    let flaky = FlakyAppends {
        store: &fx.store,
        down: Arc::new(AtomicBool::new(false)),
    };
    let mut recorder = Recorder::new(&flaky, &scrubber, fx.step, false, None)
        .with_fence(StepFence::Lease(fx.owner));
    let (mut session, _seen) =
        watched(Some(fake(cancelled_script(), fx.step).await), Mode::Forward);
    let relay = relay_over(&fx.store, &fx, &policy);
    let (signal, mut control) = control_channel();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            flaky.down.store(true, Ordering::SeqCst);
            signal.send_replace(Signal::Cancel { grace });
            Some(row)
        }
    );
    flaky.down.store(false, Ordering::SeqCst);
    recorder
        .finish()
        .await
        .expect("the owed rows land at the close");

    assert_eq!(
        out,
        Err(DriverError::Cancelled),
        "the failed appends are a warn"
    );
    assert!(parked.is_some(), "the request was relayed");
    assert_eq!(
        the_one_row(&fx.store).status,
        PermissionStatus::Cancelled,
        "the settle landed"
    );
    // The answer was numbered before its flush was refused, so it was owed and landed at the
    // close; an event the drain pulled while the log was down was refused before it was
    // numbered, and is lost with its `warn`, as it was with the error.
    let answers = answers_in(&log(&fx.store, fx.step).await);
    assert_eq!(answers.len(), 1, "I-7's row once: {answers:?}");
    assert_eq!(answers[0]["request_id"], REQUEST);
    assert_eq!(answers[0]["cancelled"], true);
}

/// A fenced write inside the cancel sequence is still the answer: the lease is another
/// process's, and a fenced writer writes nothing more (MOD-40 D1, A-2).
#[tokio::test(start_paused = true)]
async fn a_cancel_whose_lease_is_gone_is_fenced() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, _seen) =
        watched(Some(fake(cancelled_script(), fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let (signal, mut control) = control_channel();

    let (out, parked) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            let row = parked_row(&fx.store).await?;
            assert!(
                fx.store
                    .release_lease(fx.run, fx.owner)
                    .await
                    .expect("the release is answered"),
                "the executor's lease is released before the cancel"
            );
            signal.send_replace(Signal::Cancel {
                grace: Duration::from_secs(3),
            });
            Some(row)
        }
    );

    assert_eq!(
        out,
        Err(DriverError::Store(StoreError::Fenced { step: fx.step })),
        "the fence is the answer, not the cancel"
    );
    assert!(parked.is_some(), "the request was relayed");
}

/// D8: a parked request's poll survives a few transient read failures (`Unreachable`, `Backend`),
/// as the lease heartbeat does (D123), and resumes on the client's answer.
#[tokio::test(start_paused = true)]
async fn a_parked_poll_survives_a_few_failed_reads() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, seen) = watched(Some(fake(answered_script(), fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let failing = FailingReads::times(fx.store.clone(), 4);
    let relay = relay_over(&failing, &fx, &policy);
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
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(
        out,
        Ok(DoneEvent {
            stop_reason: StopReason::EndTurn
        }),
        "the blips cost nothing"
    );
    assert!(parked.is_some(), "the request was relayed");
    assert_eq!(
        failing.left.load(Ordering::SeqCst),
        0,
        "every blip was read"
    );
    assert_eq!(the_one_row(&fx.store).status, PermissionStatus::Applied);
    assert_eq!(
        seen.answers(),
        vec![(
            PermissionRequestId::new(REQUEST),
            PermissionAnswer::Selected(ALLOW.to_owned())
        )],
        "the live session got the client's option"
    );
}
