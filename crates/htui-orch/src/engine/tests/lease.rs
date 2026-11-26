//! The run lease a walk holds: its times, refresh and release, and the guards it gives back.

use super::*;

/// Plan D85: the claim's lease runs `app_setting.lease_ttl_seconds`, not a constant. The walk
/// stalls after `prd`'s session and is dropped there, as a crash would leave it, so nothing
/// released the lease and the row still carries the one the claim wrote. (A walk that raises
/// releases it since plan D127.)
#[tokio::test]
async fn lease_times_come_from_app_settings() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .orch
        .store
        .set_app_setting("lease_ttl_seconds", serde_json::json!(300));
    let stalled = harness.orch.stall_after_done("prd", 1, None, true);
    let claimed_at = harness.orch.clock.now();

    let walk = harness.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    });
    match futures::future::select(Box::pin(walk), Box::pin(stalled.notified())).await {
        futures::future::Either::Left((outcome, _)) => {
            panic!("the walk finished instead of stalling: {outcome:?}")
        }
        futures::future::Either::Right(((), walk)) => drop(walk),
    }
    let summary = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the stalled walk's run exists");
    let run = harness.orch.run(summary.id).await;
    assert_eq!(
        run.lease_expires_at,
        Some(claimed_at + TimeDelta::seconds(300)),
        "the claim's lease is `now + lease_ttl_seconds`"
    );
}

/// Plan D127 (review M2): a walk that raises gives its lease back, best-effort, so any
/// process's sweep may adopt the run once it is seen as expired. Since plan D139 the release
/// also clears the owner, so this process's own sweep adopts the run as well. Plan D88 would
/// otherwise keep it off the run for ever.
#[tokio::test(start_paused = true)]
async fn a_walk_that_raises_releases_its_lease() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let now = harness.orch.clock.now();
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    assert!(
        harness
            .orch
            .store
            .take_lease(run, ids::BOX, harness.orch.owner(), ttl)
            .await
            .expect("MemStore takes the lease")
    );
    harness_engine!(harness.orch, engine);

    let raised = engine
        .walk_leased(run, engine.fresh_until(), async {
            Err::<(), _>(EngineError::Stalled { run, passes: 1 })
        })
        .await
        .expect_err("the walk's own error is raised");
    assert!(matches!(raised, EngineError::Stalled { .. }), "{raised}");
    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Running, "nothing else is written");
    assert_eq!(
        row.lease_expires_at,
        Some(now),
        "the lease is released: it reads as expired at once"
    );

    // Plan D139 (review H-A): the release clears the owner, so this same process's sweep
    // adopts the run. Plan D88 would skip it while the owner stayed on the row.
    let swept = engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [run],
        "the process whose walk raised adopts the run again"
    );
}

/// Plan D129 (review L2): the re-read after a successful walk is only there to decide the
/// release. When it fails, that is warned, the release is still tried, and the walk's `Ok` is
/// what the caller gets. The run is one the store does not hold, so the re-read is
/// `NotFound`.
#[tokio::test(start_paused = true)]
async fn a_failed_re_read_after_the_walk_keeps_its_answer() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let ghost = htui_core::model::RunId::new();
    let walked = engine
        .walk_leased(ghost, engine.fresh_until(), async {
            Ok::<_, EngineError>(7)
        })
        .await
        .expect("the walk succeeded; a failed re-read does not undo it");
    assert_eq!(walked, 7);
}

/// Plan D129's other half: a failed re-read still gives a held lease back. The run is real
/// and leased to this harness while `running`, and the re-read's answer is the error a store
/// that cannot be reached returns, so only the failure path decides the release.
#[tokio::test]
async fn a_failed_re_read_after_the_walk_still_releases_the_lease() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let now = harness.orch.clock.now();
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    assert!(
        harness
            .orch
            .store
            .take_lease(run, ids::BOX, harness.orch.owner(), ttl)
            .await
            .expect("MemStore takes the lease")
    );
    harness_engine!(harness.orch, engine);

    engine
        .release_after_walk(
            run,
            Err(EngineError::Store(
                htui_core::store::StoreError::Unreachable("socket closed".to_owned()),
            )),
        )
        .await;
    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Running, "nothing else is written");
    assert_eq!(
        row.lease_expires_at,
        Some(now),
        "the lease is released although the re-read failed"
    );
}

/// Plan D86/D107: a heartbeat whose refresh touches zero rows abandons the walk. The walk is
/// dropped, the isolator releases the run's guards once, the caller reads `LeaseLost`, and no
/// row moves after the stranger's adoption — the walk writes nothing further.
#[tokio::test(start_paused = true)]
async fn a_walk_whose_lease_is_taken_is_abandoned_and_writes_nothing() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Flags its own drop, so the test can tell the walk future really went away.
    struct Dropped(Arc<AtomicBool>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let now = harness.orch.clock.now();
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    // The parked run, unparked by hand and leased to this harness again: a live walk's rows.
    assert!(
        harness
            .orch
            .store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    assert!(
        harness
            .orch
            .store
            .take_lease(run, ids::BOX, harness.orch.owner(), ttl)
            .await
            .expect("MemStore takes the lease"),
        "the released lease is this harness's to take back"
    );

    let graphs = harness.orch.graphs();
    let driver =
        |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| harness.orch.driver_for_key(key);
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let engine = super::super::Engine::new(
        super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );

    let dropped = Arc::new(AtomicBool::new(false));
    let probe = Dropped(Arc::clone(&dropped));
    let walk = async move {
        let _probe = probe;
        std::future::pending::<Result<crate::command::Rest, EngineError>>().await
    };
    let stranger = uuid::Uuid::now_v7();
    let steal = async {
        // The stranger's clock is past the lease; the walk's heartbeat still reads the
        // harness clock, which has not moved (MOD-40 blueprint F-33, B24).
        let adopted = harness
            .orch
            .store
            .handle_at(now + ttl + TimeDelta::seconds(1))
            .adopt_runs(
                ids::BOX,
                stranger,
                TimeDelta::days(1) - TimeDelta::seconds(1),
            )
            .await
            .expect("MemStore adopts");
        assert_eq!(
            adopted.iter().map(|row| row.id).collect::<Vec<_>>(),
            [run],
            "the stranger adopts the expired lease"
        );
        (harness.orch.run(run).await, harness.orch.steps(run).await)
    };
    let (walked, (run_after_steal, steps_after_steal)) =
        tokio::join!(engine.walk_leased(run, engine.fresh_until(), walk), steal);

    let refused = walked.expect_err("the heartbeat's refresh touched zero rows");
    assert!(
        matches!(refused, EngineError::LeaseLost { run: lost } if lost == run),
        "{refused}"
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "the walk future was dropped"
    );
    assert_eq!(
        harness.orch.isolator.releases(),
        1,
        "plan D99's release, once"
    );
    assert_eq!(
        harness.orch.run(run).await,
        run_after_steal,
        "nothing written to the run"
    );
    assert_eq!(
        harness.orch.steps(run).await,
        steps_after_steal,
        "nothing written to its steps"
    );
    assert!(
        !harness.orch.dead_walks.contains(run),
        "plan D140: an abandoned walk's lease is the stranger's, so it is never a dead walk"
    );
}

/// MOD-143 R1 F5: the walk's own `wait_run` (`running -> waiting`, the lease released) makes
/// the heartbeat's next refresh answer `false`. That is the walk's park, not a taken lease:
/// the walk ends with its own answer, no guard is released, and the run stays `waiting`.
#[tokio::test(start_paused = true)]
async fn a_refresh_refused_after_the_walks_own_wait_does_not_abandon() {
    let harness = Harness::new().await;
    let (run, _) = started(&harness).await;
    let now = harness.orch.clock.now();
    let times = crate::recover::LeaseTimes::from_app(&BTreeMap::new());
    let store = &harness.orch.store;
    let owner = harness.orch.owner();
    assert!(
        store
            .transition_run(run, RunStatus::AwaitingApproval, RunStatus::Running, now)
            .await
            .expect("MemStore takes the move")
    );
    assert!(
        store
            .take_lease(run, ids::BOX, owner, times.ttl)
            .await
            .expect("MemStore takes the lease")
    );
    harness_engine!(harness.orch, engine);

    let walk = async {
        assert!(
            store
                .wait_run(run, owner)
                .await
                .expect("MemStore takes the wait"),
            "the walk's lease is its own"
        );
        // Long enough for the heartbeat to refresh after the wait, and be refused.
        tokio::time::sleep(times.refresh * 3).await;
        Ok::<_, EngineError>(7)
    };
    let walked = engine
        .walk_leased(run, engine.fresh_until(), walk)
        .await
        .expect("the walk's own wait is no abandon");
    assert_eq!(walked, 7);
    assert_eq!(harness.orch.isolator.releases(), 0, "no guard is released");
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Waiting);
    assert!(!harness.orch.dead_walks.contains(run));
}

/// MOD-40 review: a walk whose run another process adopted **mid-session** is refused by the
/// store's fence at its next recorder or settle write, not by its heartbeat. That refusal is
/// a taken lease all the same: the isolator releases the run's guards once and the caller
/// reads `LeaseLost`, so no `shared_serialized` guard outlives the walk. The adopter's lease
/// stands.
#[tokio::test]
async fn a_walk_fenced_mid_session_releases_its_guards() {
    use std::sync::Arc;

    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let stalled = Arc::new(tokio::sync::Notify::new());
    let wake = Arc::new(tokio::sync::Notify::new());
    let graphs = harness.orch.graphs();
    let driver = |_candidate: &SnapshotCandidate,
                  key: &SessionKey<'_>|
     -> Box<dyn htui_agent::driver::AgentDriver> {
        Box::new(SuspendingDriver {
            inner: harness.orch.driver_for_key(key),
            stalled: Arc::clone(&stalled),
            wake: Arc::clone(&wake),
        })
    };
    let scrubber = crate::secrets::RunSecrets::new(harness.orch.secret_source());
    let engine = super::super::Engine::new(
        super::super::fake_parts(&harness.orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );

    let mut walk = Box::pin(engine.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }));
    if let futures::future::Either::Left(_) =
        futures::future::select(walk.as_mut(), Box::pin(stalled.notified())).await
    {
        panic!("the walk finished instead of suspending mid-session");
    }
    let run = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.status == RunStatus::Running)
        .expect("the suspended walk left the run `running`")
        .id;
    let other = harness.orch.restarted();
    assert_eq!(
        super::super::sweep_fake(&other)
            .await
            .expect("the sweep adopts")
            .iter()
            .map(|adopted| adopted.run)
            .collect::<Vec<_>>(),
        [run],
        "the second process adopts the run mid-session"
    );

    wake.notify_one();
    let refused = walk
        .await
        .expect_err("the woken session's writes are fenced");
    assert!(
        matches!(refused, EngineError::LeaseLost { run: lost } if lost == run),
        "{refused}"
    );
    assert_eq!(
        harness.orch.isolator.releases(),
        1,
        "the fenced walk's guards are released, once"
    );
    assert!(
        other
            .store
            .refresh_lease(run, other.owner(), TimeDelta::minutes(1))
            .await
            .expect("MemStore refreshes"),
        "the adopter still holds the lease"
    );
}

/// An [`AgentDriver`](htui_agent::driver::AgentDriver) whose session signals `stalled` at its
/// first pull and waits for `wake` before playing `inner`'s: a walk suspended mid-session.
#[derive(Debug)]
struct SuspendingDriver {
    inner: Box<dyn htui_agent::driver::AgentDriver>,
    stalled: std::sync::Arc<tokio::sync::Notify>,
    wake: std::sync::Arc<tokio::sync::Notify>,
}

impl htui_agent::driver::AgentDriver for SuspendingDriver {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: htui_agent::driver::SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn htui_agent::driver::AgentSession>> {
        Box::pin(async move {
            let inner = self.inner.start(spec, prompt).await?;
            Ok(Box::new(SuspendingSession {
                inner,
                suspend: Some((
                    std::sync::Arc::clone(&self.stalled),
                    std::sync::Arc::clone(&self.wake),
                )),
            }) as Box<dyn htui_agent::driver::AgentSession>)
        })
    }
}

/// [`SuspendingDriver`]'s session: `suspend` is taken by the first pull.
#[derive(Debug)]
struct SuspendingSession {
    inner: Box<dyn htui_agent::driver::AgentSession>,
    suspend: Option<(
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    )>,
}

impl htui_agent::driver::AgentSession for SuspendingSession {
    fn session_ref(&self) -> Option<&htui_agent::driver::AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(
        &'a mut self,
    ) -> htui_agent::driver::DriverFuture<'a, Option<htui_agent::event::DriverEnvelope>> {
        Box::pin(async move {
            if let Some((stalled, wake)) = self.suspend.take() {
                stalled.notify_one();
                wake.notified().await;
            }
            self.inner.next_event().await
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: htui_agent::driver::PermissionRequestId,
        answer: htui_agent::driver::PermissionAnswer,
    ) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(
        &'a mut self,
        grace: std::time::Duration,
    ) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.cancel(grace)
    }
}

/// Plan D122 (review H1): a walk whose every refresh fails stops itself one `refresh` before
/// the lease it holds lapses, so no other box's sweep can adopt a run this walk still writes
/// to. The store cannot answer: `MemFault::RefreshLease` makes every refresh `Unreachable`
/// (plan D152). The walk mirrors tokio's paused time onto the harness clock. The walk is
/// dropped, the isolator releases the run's guards once, and the caller reads `LeaseLost`.
#[tokio::test(start_paused = true)]
async fn a_walk_whose_refresh_keeps_failing_stops_before_the_lease_lapses() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Flags its own drop, so the test can tell the walk future really went away.
    struct Dropped(Arc<AtomicBool>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let times = crate::recover::LeaseTimes::from_app(&BTreeMap::new());
    let leased_at = harness.orch.clock.now();
    let run = leased_run(&harness).await;
    harness.orch.store.set_fault(MemFault::RefreshLease, true);

    let dropped = Arc::new(AtomicBool::new(false));
    let probe = Dropped(Arc::clone(&dropped));
    let clock = &harness.orch.clock;
    let walk = async move {
        let _probe = probe;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            clock.advance(TimeDelta::seconds(1));
        }
        #[allow(unreachable_code)]
        Ok::<(), EngineError>(())
    };
    let walked = tokio::time::timeout(
        std::time::Duration::from_millis(600_500),
        engine.walk_leased(run, engine.fresh_until(), walk),
    )
    .await
    .expect("the walk stops itself instead of writing past its lease");

    let refused = walked.expect_err("no refresh ever succeeded");
    assert!(
        matches!(refused, EngineError::LeaseLost { run: lost } if lost == run),
        "{refused}"
    );
    assert!(
        harness.orch.clock.now() < leased_at + times.ttl,
        "stopped at {}, before the lease lapsed at {}",
        harness.orch.clock.now(),
        leased_at + times.ttl
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "the walk future was dropped"
    );
    assert_eq!(
        harness.orch.isolator.releases(),
        1,
        "plan D99's release, once"
    );
}

/// Plan D140 (review H-A): a walk that fenced itself (D122) could not give its lease back,
/// because the store is what failed. The run enters this process's dead-walk set. Once the
/// store answers again, this same process's sweep gives the lease back first and then adopts
/// the run, although plan D88 keeps it off every lease it still owns.
///
/// The outage is the D122 test's: `MemFault::RefreshLease` makes every refresh of a
/// `running` run this process leased `Unreachable` (plan D152). The store comes back when the
/// fault is switched off, and the row the dead walk left behind is `running`, leased to this
/// process, and expired.
#[tokio::test(start_paused = true)]
async fn an_expired_walk_is_adopted_by_its_own_process_once_the_store_is_back() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    let dead = leased_run(&harness).await;
    harness.orch.store.set_fault(MemFault::RefreshLease, true);

    let clock = &harness.orch.clock;
    let walk = async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            clock.advance(TimeDelta::seconds(1));
        }
        #[allow(unreachable_code)]
        Ok::<(), EngineError>(())
    };
    let walked = tokio::time::timeout(
        std::time::Duration::from_millis(600_500),
        engine.walk_leased(dead, engine.fresh_until(), walk),
    )
    .await
    .expect("the walk stops itself instead of writing past its lease");
    let refused = walked.expect_err("no refresh ever succeeded");
    assert!(
        matches!(refused, EngineError::LeaseLost { run } if run == dead),
        "{refused}"
    );
    assert!(
        harness.orch.dead_walks.contains(dead),
        "the fenced walk's run waits for its lease to be given back"
    );

    harness.orch.store.set_fault(MemFault::RefreshLease, false);
    harness.orch.clock.advance(ttl + TimeDelta::seconds(1));

    let swept = engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [dead],
        "the process whose walk died adopts its run"
    );
    assert!(
        !harness.orch.dead_walks.contains(dead),
        "the release answered, so the run left the set"
    );
}

/// Plan D140 with D88: a run in the dead-walk set that this process takes again leaves the
/// set, so the sweep neither gives back nor adopts the live walk's lease.
///
/// The outage and the store's return are the Expired test's. The take happens while the lease
/// the claim wrote is still live, as a resume would take it.
#[tokio::test(start_paused = true)]
async fn a_dead_walk_taken_again_leaves_the_set_and_keeps_its_lease() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let dead = leased_run(&harness).await;
    harness.orch.store.set_fault(MemFault::RefreshLease, true);

    let clock = &harness.orch.clock;
    let walk = async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            clock.advance(TimeDelta::seconds(1));
        }
        #[allow(unreachable_code)]
        Ok::<(), EngineError>(())
    };
    tokio::time::timeout(
        std::time::Duration::from_millis(600_500),
        engine.walk_leased(dead, engine.fresh_until(), walk),
    )
    .await
    .expect("the walk stops itself instead of writing past its lease")
    .expect_err("no refresh ever succeeded");
    assert!(
        harness.orch.dead_walks.contains(dead),
        "the fenced walk's run waits for its lease to be given back"
    );

    harness.orch.store.set_fault(MemFault::RefreshLease, false);
    engine
        .take_lease(dead)
        .await
        .expect("this process renews its own lease");
    assert!(
        !harness.orch.dead_walks.contains(dead),
        "a run taken again is a live walk's, so it leaves the set"
    );
    let taken = harness.orch.run(dead).await;
    // A second later, so a lease given back and adopted again would carry a later expiry.
    harness.orch.clock.advance(TimeDelta::seconds(1));

    let swept = engine.sweep().await.expect("the sweep runs");
    assert!(
        swept.iter().all(|adopted| adopted.run != dead),
        "plan D88: the sweep does not adopt a live walk's run"
    );
    assert_eq!(
        harness.orch.run(dead).await.lease_expires_at,
        taken.lease_expires_at,
        "the sweep neither gave the lease back nor took it again"
    );
}

/// MOD-41 plan D3: the self-fence is measured on tokio's monotonic clock, so a wall-clock
/// step while a walk holds its lease moves it neither way. Every refresh fails
/// (`MemFault::RefreshLease`, plan D152), and the walk mirrors tokio's paused time onto the
/// harness clock, which also steps +1 h at 10 s and -2 h at 50 s. The heartbeat's 40 s beat
/// therefore sees the wall clock an hour ahead (a fence cut early would trip there) and its
/// 80 s beat an hour behind (a fence extended would not trip there). The walk still ends
/// `LeaseLost` exactly `ttl - refresh` (80 s) after the lease was taken, as with no step.
#[tokio::test(start_paused = true)]
async fn a_stepped_wall_clock_moves_no_fence() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let times = crate::recover::LeaseTimes::from_app(&BTreeMap::new());
    let run = leased_run(&harness).await;
    harness.orch.store.set_fault(MemFault::RefreshLease, true);

    let clock = &harness.orch.clock;
    let walk = async move {
        let mut second = 0_u32;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            clock.advance(TimeDelta::seconds(1));
            second += 1;
            match second {
                10 => clock.advance(TimeDelta::hours(1)),
                50 => clock.advance(TimeDelta::hours(-2)),
                _ => {}
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), EngineError>(())
    };
    let taken = tokio::time::Instant::now();
    let walked = tokio::time::timeout(
        std::time::Duration::from_millis(600_500),
        engine.walk_leased(run, engine.fresh_until(), walk),
    )
    .await
    .expect("the walk stops itself at its fence, whatever the wall clock did");

    let refused = walked.expect_err("no refresh ever succeeded");
    assert!(
        matches!(refused, EngineError::LeaseLost { run: lost } if lost == run),
        "{refused}"
    );
    let ttl = times.ttl.to_std().expect("the default TTL is positive");
    assert_eq!(
        taken.elapsed(),
        ttl - times.refresh,
        "the fence stands one refresh before the lease lapses, on tokio's clock alone"
    );
}

/// MOD-41 plan D3, the forward half: a wall clock stepped a day ahead while every refresh
/// succeeds does not expire the live lease. Three whole intervals later the walk is still
/// running, and the store's lease was renewed from its stepped clock.
///
/// A regression pin, not a red case (blueprint F-3): it held before D3 too, because
/// `MemStore::refresh_lease` answers at the first poll, before the wall-clock fence's zero
/// `timeout` could trip.
#[tokio::test(start_paused = true)]
async fn a_forward_step_does_not_expire_a_live_lease() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let times = crate::recover::LeaseTimes::from_app(&BTreeMap::new());
    let run = leased_run(&harness).await;

    let clock = &harness.orch.clock;
    let walk = async move {
        let mut second = 0_u32;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            clock.advance(TimeDelta::seconds(1));
            second += 1;
            if second == 10 {
                clock.advance(TimeDelta::days(1));
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), EngineError>(())
    };
    let still = tokio::time::timeout(
        times.refresh * 3 + std::time::Duration::from_secs(1),
        engine.walk_leased(run, engine.fresh_until(), walk),
    )
    .await;
    assert!(
        still.is_err(),
        "the walk still holds its lease three intervals after a +1 day step"
    );
    let expires = harness
        .orch
        .run(run)
        .await
        .lease_expires_at
        .expect("a running run carries its lease");
    assert!(
        expires > harness.orch.clock.now(),
        "the last refresh renewed the lease from the stepped clock: {expires}"
    );
    assert!(!harness.orch.dead_walks.contains(run), "no fence tripped");
}

/// Plan D140: a release that fails puts the run in the dead-walk set, and the sweep retries
/// it until the store answers. `MemFault::ReleaseLease` makes every release `Unreachable` at
/// first (plan D152), so the sweep's retry fails too and plan D88 keeps it off the run, whose
/// lease, expired by then, is still this process's. Once the fault is switched off, the next
/// sweep's retry answers and the run leaves the set.
#[tokio::test(start_paused = true)]
async fn a_failed_release_is_retried_by_the_sweep() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let run = leased_run(&harness).await;
    harness.orch.store.set_fault(MemFault::ReleaseLease, true);

    engine.release_lease(run).await;
    assert_eq!(
        harness.orch.dead_walks.runs(),
        [run],
        "the failed release is remembered"
    );
    // Past the lease's expiry, so only plan D88 (it names this process) keeps the sweep off it.
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    harness.orch.clock.advance(ttl + TimeDelta::seconds(1));
    let swept = engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        harness.orch.dead_walks.runs(),
        [run],
        "the sweep retried it, and it failed again"
    );
    assert!(
        swept.iter().all(|adopted| adopted.run != run),
        "plan D88: the expired lease the failed release left is still this process's"
    );

    harness.orch.store.set_fault(MemFault::ReleaseLease, false);
    let swept = engine.sweep().await.expect("the sweep runs");
    assert!(
        harness.orch.dead_walks.runs().is_empty(),
        "the sweep's retry answered, so the run left the set"
    );
    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [run],
        "the lease was given back before adopt_runs, so this process adopts the run"
    );
}

/// Plan D151: a release that answers `NotFound { entity: "run" }` names a row that is gone,
/// so no lease is left to give back and the run leaves the dead-walk set (or never enters
/// it). A release the store cannot answer (`Unreachable`, plan D152) keeps it there.
#[tokio::test(start_paused = true)]
async fn a_release_of_a_gone_run_leaves_the_set_and_an_unreachable_one_stays() {
    let harness = Harness::new().await;
    harness_engine!(harness.orch, engine);
    let run = leased_run(&harness).await;
    let gone = htui_core::model::RunId::new();

    harness.orch.store.set_fault(MemFault::ReleaseLease, true);
    engine.release_lease(run).await;
    engine.release_lease(gone).await;
    assert_eq!(
        harness.orch.dead_walks.runs(),
        {
            let mut both = vec![run, gone];
            both.sort();
            both
        },
        "both releases failed while the store could not answer"
    );

    harness.orch.store.set_fault(MemFault::ReleaseLease, false);
    engine.release_lease(gone).await;
    assert!(
        !harness.orch.dead_walks.contains(gone),
        "the gone run's release answered NotFound, so it left the set"
    );
    assert!(
        harness.orch.dead_walks.contains(run),
        "the unreachable run's release has not been retried, so it stays"
    );

    harness.orch.store.set_fault(MemFault::ReleaseLease, true);
    engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        harness.orch.dead_walks.runs(),
        [run],
        "the sweep's retry was Unreachable again, so the run stays"
    );
}

/// Plan D149 (R-34): a window that raises between its lease take and its walk gives the lease
/// back. The window here writes what a gate answer's does — the step's answer, then the run's
/// unpark — through [`Engine::leased_window`] directly, not `AnswerGate`, and raises a store
/// outage after the run is already `running` again. Without the release, plan D88 would keep
/// this process's sweep off a run nothing walks. (MOD-144: the unpark no longer writes the
/// item, so plan D152's item-transition fault is gone.)
#[tokio::test(start_paused = true)]
async fn a_window_that_raises_releases_the_lease_for_the_sweep() {
    let harness = Harness::new().await;
    let (run, step) = started(&harness).await;
    let row = harness.orch.run(run).await;
    harness_engine!(harness.orch, engine);
    engine
        .take_lease(run)
        .await
        .expect("a parked run holds no lease");

    let now = harness.orch.clock.now();
    let refused = engine
        .leased_window(run, async {
            assert!(
                harness
                    .orch
                    .store
                    .answer_gate(step, GateOutcome::Approved, None, now)
                    .await?,
                "the step is parked"
            );
            assert!(engine.unpark(&row, now).await?, "the run is parked");
            Err::<(), _>(EngineError::Store(
                htui_core::store::StoreError::Unreachable("a blip after the unpark".to_owned()),
            ))
        })
        .await
        .expect_err("the window raised");
    assert!(
        matches!(
            refused,
            EngineError::Store(htui_core::store::StoreError::Unreachable(_))
        ),
        "{refused}"
    );
    assert_eq!(
        harness.orch.run(run).await.status,
        RunStatus::Running,
        "the run's unpark landed before the window raised"
    );

    let swept = engine.sweep().await.expect("the sweep runs");
    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [run],
        "the lease was given back, so this process's sweep adopts the run"
    );
}
