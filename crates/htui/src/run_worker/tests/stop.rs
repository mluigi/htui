//! The `stop` topic of `tests`.
#![cfg(test)]

use super::*;

/// D2, D4: a graceful stop of a run this process walks while its session is parked: the poll
/// preempts the walk through the cancel seam with the runtime's grace, the parked request is
/// answered `cancelled` once (I-7), and `settle_stop` leaves the run and its step `stopped`,
/// unfinished, with no cancel row; the walk's own requester hears it was preempted.
#[tokio::test]
async fn the_command_poll_stops_a_live_walk_gracefully() {
    let fixture = Fixture::new().await;
    let park = Park::new();
    fixture.sessions.push(Play::Park(park.clone()));
    let runtime = fixture.runtime().with_cancel_grace(Duration::from_secs(3));
    let mut worker = Worker::spawn(&fixture.store, runtime);

    let start = worker.send(
        Origin::App,
        start_run_in(ids::HTUI_ANA_2, ids::WORKSPACE_PLATFORM),
    );
    let parked = a_pending_request(&fixture).await;
    let run = parked.run_id;
    assert_eq!(
        fixture.run(run).await.workspace_id,
        Some(ids::WORKSPACE_PLATFORM)
    );
    stop_platform(&fixture, StopMode::Graceful).await;

    rests_at(&fixture, run, RunStatus::Stopped).await;
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED),
        "the walk's own requester is answered once, as preempted"
    );
    assert_answered_cancelled_once(&fixture, &parked).await;
    assert_eq!(
        park.grace(),
        Some(Duration::from_secs(3)),
        "a graceful stop gives the session the runtime's grace"
    );
    let step = fixture
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.id == parked.run_step_id)
        .expect("the parked step");
    assert_eq!(step.status, StepStatus::Stopped);
    assert_eq!(
        fixture.run(run).await.finished_at,
        None,
        "stopped, not ended"
    );
    assert!(
        commands_of(&fixture, run).is_empty(),
        "a stop writes no row"
    );
    assert_eq!(
        fixture.item(ids::HTUI_ANA_2).await.status,
        Status::Open,
        "the item row stays open"
    );
    assert_eq!(
        item_state(&fixture, ids::HTUI_ANA_2).await,
        htui_core::model::ItemState::Stopped,
        "its item shows it stopped"
    );
}

/// `item`'s derived state, as the Backlog lists it in `PLATFORM`'s `htui` project.
async fn item_state(fixture: &Fixture, item: ItemId) -> htui_core::model::ItemState {
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    fixture
        .store
        .items(&scope, &htui_core::model::ItemFilter::default())
        .await
        .expect("the read answers")
        .into_iter()
        .find(|row| row.id == item)
        .expect("the item is listed")
        .state()
}

/// D2: a forced stop interrupts the session with zero grace; the run and step settle
/// `stopped` all the same, and the parked request is still answered `cancelled`.
#[tokio::test]
async fn a_forced_stop_cancels_with_zero_grace() {
    let fixture = Fixture::new().await;
    let park = Park::new();
    fixture.sessions.push(Play::Park(park.clone()));
    let runtime = fixture.runtime().with_cancel_grace(Duration::from_secs(3));
    let mut worker = Worker::spawn(&fixture.store, runtime);

    let start = worker.send(
        Origin::App,
        start_run_in(ids::HTUI_ANA_2, ids::WORKSPACE_PLATFORM),
    );
    let parked = a_pending_request(&fixture).await;
    let run = parked.run_id;
    stop_platform(&fixture, StopMode::Forced).await;

    rests_at(&fixture, run, RunStatus::Stopped).await;
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED)
    );
    assert_eq!(park.grace(), Some(Duration::ZERO), "a forced stop");
    assert_answered_cancelled_once(&fixture, &parked).await;
    let step = step_at(&fixture, run, 0).await;
    assert_eq!(
        (step.id, step.status),
        (parked.run_step_id, StepStatus::Stopped)
    );
}

/// The `Deaf` walk of `ANA-2` in `PLATFORM`, started under a 60 s grace and live in its
/// session, then stopped gracefully: the worker, the start's seq, the run, the session and a
/// probe on the runtime.
async fn deaf_walk_stopped_gracefully(
    fixture: &Fixture,
) -> (Worker, u64, RunId, Deaf, testing::Probe<TuiReplies>) {
    let deaf = Deaf::default();
    fixture.sessions.push(Play::Deaf(deaf.clone()));
    let runtime = fixture.runtime().with_cancel_grace(Duration::from_secs(60));
    let probe = testing::probe(&runtime);
    let mut worker = Worker::spawn(&fixture.store, runtime);
    let start = worker.send(
        Origin::App,
        start_run_in(ids::HTUI_ANA_2, ids::WORKSPACE_PLATFORM),
    );
    within("the session starting", deaf.started.notified()).await;
    let run = within("the run being read", async {
        loop {
            if let Some(run) = fixture
                .store
                .runs(ids::HTUI_ANA_2)
                .await
                .expect("the read answers")
                .into_iter()
                .find(|run| run.status == RunStatus::Running)
            {
                return run.id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    stop_platform(fixture, StopMode::Graceful).await;
    within("the graceful cancel reaching the session", async {
        while deaf.graces().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(deaf.graces(), [Duration::from_secs(60)], "a graceful stop");
    (worker, start, run, deaf, probe)
}

/// D2: the relay does not re-read its control inside `cancel`, so a forced stop over a
/// graceful one in flight is the token drop, now: the run settles `stopped` long before the
/// 60 s grace and its 5 s slack. No `Done(Cancelled)` row is asserted: the drop path's cleanup
/// is `abandoned`.
/// The escalation itself is pinned by state: the run rests `stopped` inside [`ESCALATED`], with
/// the session's one 60 s cancel. The stop's info line names the mode applied: `forced` once
/// escalated (plan D3: the line is the only record of a stop's mode).
#[tokio::test]
async fn a_forced_poll_escalates_a_graceful_stop() {
    let (logs, _logging) = LogBuffer::capture();
    let fixture = Fixture::new().await;
    let (mut worker, start, run, deaf, _probe) = deaf_walk_stopped_gracefully(&fixture).await;

    stop_platform(&fixture, StopMode::Forced).await;
    rests_within(&fixture, run, RunStatus::Stopped, ESCALATED).await;
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED)
    );
    assert_eq!(
        deaf.graces(),
        [Duration::from_secs(60)],
        "the escalation sent no second cancel: it dropped the walk"
    );
    assert_eq!(step_at(&fixture, run, 0).await.status, StepStatus::Stopped);
    let text = logs.text();
    assert!(
        text.contains(&format!("run {run} stopped (forced)"))
            && !text.contains(&format!("run {run} stopped (graceful)")),
        "the escalated stop is logged forced: {text}"
    );
}

/// A `tracing` writer into a shared buffer, for a case that asserts a line was logged.
#[derive(Clone, Default)]
struct LogBuffer(Arc<std::sync::Mutex<Vec<u8>>>);

/// [`LogBuffer::capture`]'s guard: the thread's default, then the peer dispatcher, drop in
/// this order.
struct LogCapture {
    _guard: tracing::subscriber::DefaultGuard,
    _peer: tracing::Dispatch,
}

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuffer {
    /// A buffer capturing this thread's `INFO` lines until the guard drops, robust to tests on
    /// other threads. With one dispatcher registered, `tracing-core` computes a new callsite's
    /// interest against the default of whichever thread hits it first: a parallel test with no
    /// subscriber caches `never` for a line this case asserts, and the line is lost. A second
    /// live dispatcher, registered first, makes every interest computation read all of them.
    fn capture() -> (Self, LogCapture) {
        let logs = Self::default();
        let peer = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let subscriber = tracing_subscriber::fmt()
            .with_writer({
                let logs = logs.clone();
                move || logs.clone()
            })
            .with_ansi(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        (
            logs,
            LogCapture {
                _guard: guard,
                _peer: peer,
            },
        )
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(
            &self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .into_owned()
    }
}

/// D4.1: a stop in flight is not applied again: later polls list the same stop, spawn no
/// second stop task of the run, and the session still received exactly one cancel. An
/// escalation then ends the walk at once.
#[tokio::test]
async fn a_second_poll_does_not_restop() {
    let fixture = Fixture::new().await;
    let (_worker, _start, run, deaf, probe) = deaf_walk_stopped_gracefully(&fixture).await;
    let tasks = probe.tasks_on(run);
    assert_eq!(tasks, 2, "the walk and its stop");

    tokio::time::sleep(2 * htui_worker::worker::COMMAND_POLL + Duration::from_millis(200)).await;
    assert_eq!(probe.tasks_on(run), tasks, "no second stop task");
    assert_eq!(deaf.graces().len(), 1, "one cancel: {:?}", deaf.graces());
    assert_eq!(
        fixture.run(run).await.status,
        RunStatus::Running,
        "still waiting out its grace"
    );

    stop_platform(&fixture, StopMode::Forced).await;
    rests_within(&fixture, run, RunStatus::Stopped, ESCALATED).await;
    assert_eq!(deaf.graces().len(), 1, "{:?}", deaf.graces());
}

/// D7, Q1: `p` on a run whose workspace's stop is still waiting out the session's grace is
/// refused before it preempts anything: the session gets no second cancel, the walk is not
/// cut short at the cancel path's slack, and the run is `running` until the stop settles it.
#[tokio::test]
async fn a_promote_during_a_stop_is_refused_before_it_preempts() {
    let fixture = Fixture::new().await;
    let (mut worker, _start, run, deaf, _probe) = deaf_walk_stopped_gracefully(&fixture).await;
    let step = step_at(&fixture, run, 0).await;

    let asked = worker.send(
        Origin::App,
        StoreRequest::Orch(OrchRequest::Command(Command::PromoteStep {
            run,
            step: step.id,
            chat_open: false,
        })),
    );
    let reply = worker
        .envelope_within(asked, Duration::from_secs(5))
        .await
        .reply;
    assert!(
        matches!(&reply, StoreReply::Failed { request: "promote_step", message } if *message == workspace_is_stopped("platform")),
        "{reply:?}"
    );
    assert_eq!(deaf.graces(), [Duration::from_secs(60)], "no second cancel");
    assert_eq!(fixture.run(run).await.status, RunStatus::Running);

    stop_platform(&fixture, StopMode::Forced).await;
    rests_within(&fixture, run, RunStatus::Stopped, ESCALATED).await;
}

/// D2: `stop_walk` waits a session out for [`htui_worker::STOP_SLACK`] past the grace, not the
/// cancel path's 1 s, so a session flushing its last rows is not cut off mid-flush. A forced
/// stop's session that ends its turn [`STOP_LAG`] after the zero-grace cancel — past the cancel
/// slack, inside the stop's — ends the walk on its own: its `done` row is recorded, where a
/// token drop at the cancel slack would have lost it.
#[tokio::test(start_paused = true)]
async fn a_stop_waits_out_its_own_slack() {
    let fixture = Fixture::new().await;
    let park = Park::lagging(STOP_LAG);
    fixture.sessions.push(Play::Park(park.clone()));
    let mut worker = Worker::spawn(&fixture.store, fixture.runtime());
    let start = worker.send(
        Origin::App,
        start_run_in(ids::HTUI_ANA_2, ids::WORKSPACE_PLATFORM),
    );
    let parked = a_pending_request(&fixture).await;
    let run = parked.run_id;

    let stopped = tokio::time::Instant::now();
    stop_platform(&fixture, StopMode::Forced).await;
    rests_at(&fixture, run, RunStatus::Stopped).await;
    let dones: Vec<serde_json::Value> = fixture
        .store
        .step_events(parked.run_step_id)
        .await
        .expect("the read answers")
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.kind == EventKind::Done)
        .map(|row| row.payload)
        .collect();
    assert_eq!(
        dones,
        [json!({ "stop_reason": "cancelled" })],
        "the session's own `done` is recorded: the walk ended on its own"
    );
    assert!(
        stopped.elapsed() >= STOP_LAG,
        "the stop waited the session out: {:?}",
        stopped.elapsed()
    );
    assert_eq!(park.grace(), Some(Duration::ZERO), "a forced stop");
    assert!(
        matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED),
        "the walk's own requester hears it preempted"
    );
}

/// D4: a cancel of the run requested while its stop is still inside the session's grace wins
/// too, whichever task takes the run's lock first. Its B-5 guard is held until the stop task
/// has ended, so the stop task meets the pending row under the lock and leaves the run to it.
#[tokio::test]
async fn a_cancel_requested_during_a_stop_wins() {
    let fixture = Fixture::new().await;
    let park = Park::lagging(Duration::from_secs(2));
    fixture.sessions.push(Play::Park(park.clone()));
    let runtime = fixture.runtime().with_cancel_grace(Duration::from_secs(60));
    let probe = testing::probe(&runtime);
    let mut worker = Worker::spawn(&fixture.store, runtime);
    let start = worker.send(
        Origin::App,
        start_run_in(ids::HTUI_ANA_2, ids::WORKSPACE_PLATFORM),
    );
    let parked = a_pending_request(&fixture).await;
    let run = parked.run_id;
    stop_platform(&fixture, StopMode::Graceful).await;
    within("the stop's cancel reaching the session", async {
        while park.grace().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;

    let id = requested(&fixture, run).await;
    {
        let _held = probe
            .hold_applying(id)
            .expect("nothing applies the row yet");
        assert!(
            matches!(worker.reply(start).await, StoreReply::Failed { request: "start_run", ref message } if message == PREEMPTED),
            "the walk ended"
        );
        within("the stop task ending", async {
            while probe.tasks_on(run) > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert_eq!(
            fixture.run(run).await.status,
            RunStatus::Running,
            "the stop left the run to the pending cancel"
        );
    }

    rests_at(&fixture, run, RunStatus::Cancelled).await;
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        [(id, RunCommandStatus::Applied)]
    );
}

/// MOD-125 M2 R1 (review M-2): a cancel that lands during a graceful stop and whose own
/// graceful preempt ends first mints a fresh parent for its lock wait; the stop's preempt,
/// ending later, must not cancel that parent, or the user's cancel is answered `PREEMPTED`.
/// Deterministic: the test's child token stands in for the walk and keeps the stop's wait
/// (grace + `STOP_SLACK`) open past the cancel's (grace + 1 s); the test holds the run's lock,
/// so the cancel's `Waiting` frame says its fresh parent exists; only then does the "walk"
/// end, which ends the stop's wait.
#[tokio::test]
async fn a_cancel_during_a_graceful_stop_is_not_preempted_by_it() {
    let fixture = Fixture::new().await;
    let runtime = fixture
        .runtime()
        .with_cancel_grace(Duration::from_millis(100));
    let run = held_here(&fixture, &runtime, ids::HTUI_ANA_2).await;
    let probe = testing::probe(&runtime);
    let walk = probe.walk_child(run);
    let lock = probe.try_lock(run).expect("nobody holds the run's lock");
    stop_platform(&fixture, StopMode::Graceful).await;
    let mut worker = Worker::spawn(&fixture.store, runtime);
    worker.send_at(
        Origin::Tab(TabId("backlog")),
        1,
        StoreRequest::RunStream {
            item: ids::HTUI_ANA_2,
        },
    );
    within("the stop task waiting on the walk", async {
        while probe.tasks_on(run) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    frames(&mut worker);
    let asked = worker.send(Origin::App, cancel(run));
    within("the cancel's own preempt ending and its lock wait", async {
        loop {
            if frames(&mut worker).iter().any(|(_, _, frame)| {
                frame.run == Some(run) && matches!(frame.kind, FrameKind::Waiting)
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    drop(walk);
    // The stop's wait polls every 10 ms: it ends, and its preempt runs, well within this.
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(lock);
    assert!(
        matches!(
            outcome(worker.reply(asked).await),
            CommandOutcome::Cancelled { .. }
        ),
        "the user's cancel is applied, not answered as preempted"
    );
    rests_at(&fixture, run, RunStatus::Cancelled).await;
    within("the stop task ending", async {
        while probe.tasks_on(run) > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
}

/// D4 (blueprint F9): a pending cancel of a run in a stopped workspace wins: the poll leaves
/// the stop to it, the run is `cancelled` and the row `applied`, whichever task runs first.
/// Over a first poll the cancel's B-5 guard and the run's lock are held: a stop task would
/// wait on that lock and the poll would never settle, so only the poll's own skip lets it
/// settle with the run still `running`. (`stop_walk`'s re-read of the pending cancels under
/// the lock is the second guard, pinned by `a_cancel_requested_during_a_stop_wins`.)
#[tokio::test]
async fn a_pending_cancel_beats_a_stop() {
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let run = held_here(&fixture, &runtime, ids::HTUI_ANA_2).await;
    let id = requested(&fixture, run).await;
    stop_platform(&fixture, StopMode::Graceful).await;

    {
        let probe = testing::probe(&runtime);
        let _held = probe
            .hold_applying(id)
            .expect("nothing applies the row yet");
        let _locked = probe.try_lock(run).expect("nobody holds the run's lock");
        polled(&mut runtime, &fixture).await;
    }
    assert_eq!(
        fixture.run(run).await.status,
        RunStatus::Running,
        "the stop was left to the pending cancel"
    );

    polled(&mut runtime, &fixture).await;
    assert_eq!(fixture.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(
        commands_of(&fixture, run)
            .iter()
            .map(|row| (row.id, row.status))
            .collect::<Vec<_>>(),
        [(id, RunCommandStatus::Applied)]
    );
}

/// D4: a run this process leases with no live walk (a sweep adoption before its child, a dead
/// walk) goes straight to `settle_stop`: `stopped`, its lease given back.
#[tokio::test]
async fn a_leased_run_with_no_walk_is_settled_directly() {
    let fixture = Fixture::new().await;
    let mut runtime = fixture.runtime();
    let run = held_here(&fixture, &runtime, ids::HTUI_ANA_2).await;
    let owner = testing::probe(&runtime).owner();
    stop_platform(&fixture, StopMode::Forced).await;

    polled(&mut runtime, &fixture).await;
    let row = fixture.run(run).await;
    assert_eq!((row.status, row.finished_at), (RunStatus::Stopped, None));
    assert!(
        !fixture
            .store
            .refresh_lease(run, owner, TimeDelta::days(1))
            .await
            .expect("the refresh answers"),
        "the stop gave the lease back"
    );
    assert!(commands_of(&fixture, run).is_empty());
}

/// D4: the TUI's store loop ticks the command poll, so a stop of a run this process holds is
/// applied without any request (twin of `the_store_loop_applies_a_pending_cancel_on_its_own`).
#[tokio::test]
async fn the_store_loop_applies_a_workspace_stop_on_its_own() {
    let fixture = Fixture::new().await;
    let runtime = fixture.runtime();
    let run = held_here(&fixture, &runtime, ids::HTUI_ANA_2).await;
    stop_platform(&fixture, StopMode::Graceful).await;

    let _worker = Worker::spawn(&fixture.store, runtime);
    rests_at(&fixture, run, RunStatus::Stopped).await;
    assert!(commands_of(&fixture, run).is_empty());
}
