//! Cancel: while parked, mid-turn, after the park, and the post-cancel drain.

use super::*;

/// I-7: a cancel while parked ends the turn `Cancelled`, records the parked request's
/// `cancelled` answer exactly once, settles the row `cancelled`, and cancels the session with the
/// signal's grace.
#[tokio::test(start_paused = true)]
async fn a_cancel_while_parked_answers_cancelled_once() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, seen) = watched(Some(fake(cancelled_script(), fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let (signal, mut control) = control_channel();
    let grace = Duration::from_secs(3);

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

    assert_eq!(out, Err(DriverError::Cancelled), "a graceful cancel");
    assert!(
        parked.is_some(),
        "the request was relayed before the cancel"
    );
    assert_eq!(
        seen.cancels(),
        vec![grace],
        "one cancel, with the signal's grace"
    );
    assert!(seen.answers().is_empty(), "nothing was selected");
    assert_eq!(
        the_one_row(&fx.store).status,
        PermissionStatus::Cancelled,
        "the row is settled `cancelled` (I-7)"
    );

    let log = log(&fx.store, fx.step).await;
    let answers = answers_in(&log);
    assert_eq!(answers.len(), 1, "I-7's row exactly once: {answers:?}");
    assert_eq!(answers[0]["request_id"], REQUEST);
    assert_eq!(answers[0]["option_id"], Value::Null);
    assert_eq!(answers[0]["by"], "policy");
    assert_eq!(answers[0]["cancelled"], true);
    let last = log.last().expect("a log");
    assert_eq!(
        last.kind,
        EventKind::Done,
        "the log ends at the cancel's `done`"
    );
    assert_eq!(last.payload["stop_reason"], "cancelled");
}

/// R-8 (probe A3b): a cancel sent before `drive` is called is still read, and nothing is parked.
#[tokio::test(start_paused = true)]
async fn a_cancel_sent_before_the_park_still_ends_as_a_cancel() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, seen) = watched(Some(fake(cancelled_script(), fx.step).await), Mode::Forward);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let (signal, mut control) = control_channel();
    let grace = Duration::from_secs(3);
    signal.send_replace(Signal::Cancel { grace });

    let out = within(drive(
        &mut session,
        &mut recorder,
        Some(&relay),
        &mut control,
    ))
    .await;
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled), "the early cancel is read");
    assert!(fx.store.relay_rows().is_empty(), "no request was parked");
    assert_eq!(seen.cancels(), vec![grace]);
    assert!(answers_in(&log(&fx.store, fx.step).await).is_empty());
}

/// B-2: a cancel that arrives while `drive` awaits the next event interrupts the pull and takes
/// the same graceful path.
#[tokio::test(start_paused = true)]
async fn a_cancel_mid_turn_cancels_the_session_gracefully() {
    let fx = leased().await;
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(&fx, &scrubber);
    let (mut session, seen) = watched(None, Mode::Stall);
    let policy = PermissionPolicy::default();
    let relay = relay(&fx, &policy);
    let (signal, mut control) = control_channel();
    let grace = Duration::from_secs(3);

    let (out, ()) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            Some(&relay),
            &mut control
        )),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            signal.send_replace(Signal::Cancel { grace });
        }
    );
    recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled));
    assert_eq!(
        seen.cancels(),
        vec![grace],
        "session.cancel once, with the grace"
    );
    let log = log(&fx.store, fx.step).await;
    assert_eq!(
        log.last().map(|row| row.payload["stop_reason"].clone()),
        Some(json!("cancelled")),
        "the drain recorded the cancel's `done`"
    );
}

/// Drives `session` with a relay and sends `Signal::Cancel { grace }` 50 ms in; answers `drive`'s
/// result and how long the paused clock ran from the cancel to `drive`'s return.
async fn cancel_mid_turn(
    fx: &Leased,
    session: &mut Watched,
    grace: Duration,
) -> (Result<DoneEvent, DriverError>, Duration) {
    let scrubber = scrubber();
    let mut recorder = fenced_recorder(fx, &scrubber);
    let policy = PermissionPolicy::default();
    let relay = relay(fx, &policy);
    let (signal, mut control) = control_channel();

    let (out, sent) = tokio::join!(
        within(drive(session, &mut recorder, Some(&relay), &mut control)),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            signal.send_replace(Signal::Cancel { grace });
            tokio::time::Instant::now()
        }
    );
    let took = sent.elapsed();
    recorder.finish().await.expect("the recorder closes");
    (out, took)
}

/// B-11: a cancelled session that never ends its turn holds `drive` for `grace` plus one second,
/// no longer, and the answer is still `Cancelled`.
#[tokio::test(start_paused = true)]
async fn a_cancelled_session_that_never_ends_its_turn_is_bounded() {
    let fx = leased().await;
    let (mut session, seen) = watched(None, Mode::Hang);
    let grace = Duration::from_secs(3);

    let (out, took) = cancel_mid_turn(&fx, &mut session, grace).await;

    assert_eq!(out, Err(DriverError::Cancelled), "still a graceful cancel");
    assert_eq!(
        seen.cancels(),
        vec![grace],
        "session.cancel once, with the grace"
    );
    assert_eq!(
        took,
        grace + Duration::from_secs(1),
        "the drain waits grace + 1 s for a turn that never ends (B-11)"
    );
}

/// The post-cancel drain stops at the cancel's `done` (`drive`'s doc; a refinement of D6's "drain
/// to the stream's end" that awaits its own §0a entry). A stream that outlives the turn (ACP) does
/// not hold `drive` for B-11's whole bound.
#[tokio::test(start_paused = true)]
async fn the_post_cancel_drain_stops_at_the_turns_done() {
    let fx = leased().await;
    let (mut session, seen) = watched(None, Mode::Linger);
    let grace = Duration::from_secs(3);

    let (out, took) = cancel_mid_turn(&fx, &mut session, grace).await;

    assert_eq!(out, Err(DriverError::Cancelled));
    assert_eq!(seen.cancels(), vec![grace]);
    assert_eq!(took, Duration::ZERO, "no wait past the turn's `done`");
    let log = log(&fx.store, fx.step).await;
    assert_eq!(
        log.last().map(|row| row.payload["stop_reason"].clone()),
        Some(json!("cancelled")),
        "the drain recorded the cancel's `done`"
    );
}

/// A session that, once cancelled, emits `tool_call`/`tool_result` pairs at once and for ever:
/// every `record` of the drain flushes the row before it.
#[derive(Debug, Default)]
struct Chatter {
    cancelled: bool,
    emitted: usize,
}

impl AgentSession for Chatter {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        None
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if !self.cancelled {
                std::future::pending::<()>().await;
            }
            let id = format!("late-{}", self.emitted / 2);
            let event = if self.emitted.is_multiple_of(2) {
                DriverEvent::ToolCall(ToolCallEvent {
                    tool_call_id: id,
                    title: "late".to_owned(),
                    tool_kind: ToolKind::Execute,
                    input: json!({}),
                    locations: Vec::new(),
                })
            } else {
                DriverEvent::ToolResult(ToolResultEvent {
                    tool_call_id: id,
                    status: ToolResultStatus::Failed,
                    output: None,
                    locations: Vec::new(),
                    terminal_reason: None,
                })
            };
            self.emitted += 1;
            Ok(Some(DriverEnvelope {
                event,
                raw: None,
                at: at(),
            }))
        })
    }

    fn send_follow_up<'a>(&'a mut self, _text: String) -> DriverFuture<'a, ()> {
        Box::pin(async { Err(DriverError::Closed) })
    }

    fn answer_permission<'a>(
        &'a mut self,
        _request_id: PermissionRequestId,
        _answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        Box::pin(async { Err(DriverError::Closed) })
    }

    fn cancel<'a>(&'a mut self, _grace: Duration) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            self.cancelled = true;
            Ok(())
        })
    }
}

/// `MemStore`'s recorder surface, except that every `append_events` takes [`SLOW_APPEND`] first.
#[derive(Debug)]
struct SlowAppends<'a>(&'a MemStore);

/// Longer than B-11's slack is short: a drain that times out mid-flush lands inside one.
const SLOW_APPEND: Duration = Duration::from_millis(700);

impl htui_core::store::RecorderStore for SlowAppends<'_> {
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> StoreResult<usize> {
        tokio::time::sleep(SLOW_APPEND).await;
        htui_core::store::RecorderStore::append_events(self.0, fence, events).await
    }

    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> StoreResult<()> {
        htui_core::store::RecorderStore::set_step_usage(self.0, fence, step, usage, prompt_digest)
            .await
    }

    async fn set_agent_box_quota(
        &self,
        agent_id: htui_core::model::AgentId,
        box_id: htui_core::model::BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> StoreResult<bool> {
        htui_core::store::RecorderStore::set_agent_box_quota(
            self.0, agent_id, box_id, quota, quota_at,
        )
        .await
    }
}

/// B-11 bounds the drain's pulls, never a recording: a slow store whose flush is still running
/// when the bound passes loses no row the recorder numbered, so the log holds every `seq`.
#[tokio::test(start_paused = true)]
async fn the_drain_bound_never_drops_a_row_mid_flush() {
    let fx = leased().await;
    let scrubber = scrubber();
    let slow = SlowAppends(&fx.store);
    let mut recorder = Recorder::new(&slow, &scrubber, fx.step, false, None)
        .with_fence(StepFence::Lease(fx.owner));
    let mut session = Chatter::default();
    let (signal, mut control) = control_channel();

    let (out, ()) = tokio::join!(
        within(drive(
            &mut session,
            &mut recorder,
            None::<&Relay<'_, NoRelay>>,
            &mut control
        )),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            signal.send_replace(Signal::Cancel {
                grace: Duration::ZERO,
            });
        }
    );
    let summary = recorder.finish().await.expect("the recorder closes");

    assert_eq!(out, Err(DriverError::Cancelled), "still a graceful cancel");
    let log = log(&fx.store, fx.step).await;
    assert!(log.len() >= 2, "the drain recorded the late rows: {log:?}");
    let seqs: Vec<i32> = log.iter().map(|row| row.seq).collect();
    let numbered: Vec<i32> = (0..summary.seq).collect();
    assert_eq!(seqs, numbered, "every seq the recorder numbered is stored");
    assert_eq!(summary.rows, log.len(), "and the recorder counted each one");
}
