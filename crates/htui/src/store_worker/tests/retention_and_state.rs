//! Retention sweeps, the box heartbeat and the backend state a store reports.

use super::*;

/// MOD-122 M3 plan D6: the TUI's sweep prunes the activity feed and the worker log with one
/// cut, `log_retention_days` (14 when absent) before now.
#[tokio::test]
async fn sweep_retention_prunes_both_tables_by_the_retention_setting() {
    use htui_core::model::ActivityKind;
    use htui_core::store::{ActivityStore as _, WorkerLogStore as _};

    let now = Utc::now();
    let clock = htui_core::clock::TestClock::at(now - chrono::TimeDelta::days(20));
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    let ancient = store.push_activity(feat_2_event(ActivityKind::RunStarted));
    store
        .append_worker_logs(ids::BOX, &[worker_line("ancient")])
        .await
        .expect("the fixture box takes one");
    clock.set(now - chrono::TimeDelta::days(5));
    let older = store.push_activity(feat_2_event(ActivityKind::RunStarted));
    clock.set(now);
    let newest = store.push_activity(feat_2_event(ActivityKind::RunStarted));
    let backend = Backend::memory(store.clone());
    let held = || async {
        let page = store.activity(None, 500).await.expect("reads");
        page.events.iter().map(|event| event.id).collect::<Vec<_>>()
    };
    assert_eq!(held().await, [ancient, older, newest]);

    let reply = serve(&backend, &StoreRequest::SweepRetention).await;
    assert!(
        matches!(reply, StoreReply::RetentionSwept(2)),
        "the 20-day event and log line: {reply:?}"
    );
    assert_eq!(held().await, [older, newest]);
    assert!(
        store
            .worker_logs(None, 500)
            .await
            .expect("reads")
            .is_empty()
    );

    store.set_app_setting(crate::worker_log::ship::RETENTION_KEY, Value::from(3));
    let reply = serve(&backend, &StoreRequest::SweepRetention).await;
    assert!(
        matches!(reply, StoreReply::RetentionSwept(1)),
        "the 5-day event: {reply:?}"
    );
    assert_eq!(held().await, [newest]);
}

/// MOD-122 M3 review R1 L2: a worker-log prune that fails does not stop the activity prune
/// (`ship.rs`'s sweep runs both too); the sweep then answers the log prune's error.
#[tokio::test]
async fn sweep_retention_prunes_the_events_when_the_log_prune_fails() {
    use htui_core::model::ActivityKind;

    let now = Utc::now();
    let clock = htui_core::clock::TestClock::at(now - chrono::TimeDelta::days(20));
    let store = MemStore::demo().with_clock(Arc::new(clock.clone()));
    store.push_activity(feat_2_event(ActivityKind::RunStarted));
    clock.set(now);
    let newest = store.push_activity(feat_2_event(ActivityKind::RunStarted));
    let backend = Backend::memory(store.clone());

    let swept = sweep_retention(&backend, async |_, _| {
        Err(StoreError::Backend("worker_log gone".into()))
    })
    .await;
    assert!(
        matches!(&swept, Err(StoreError::Backend(why)) if why == "worker_log gone"),
        "{swept:?}"
    );
    let page = store.activity(None, 500).await.expect("reads");
    let held: Vec<i64> = page.events.iter().map(|event| event.id).collect();
    assert_eq!(held, [newest], "the 20-day event went all the same");
}

/// MOD-122 M3 blueprint F6: offline there is no writer, so the sweep answers 0, never a
/// refusal.
#[tokio::test]
async fn sweep_retention_offline_answers_zero() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "sweep-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    let reply = serve(&backend, &StoreRequest::SweepRetention).await;
    assert!(matches!(reply, StoreReply::RetentionSwept(0)), "{reply:?}");
    cache.close().await;
}

#[tokio::test]
async fn serve_reports_an_empty_store_without_failing() {
    let backend = Backend::memory(MemStore::new());
    let StoreReply::Workspaces(workspaces) = serve(&backend, &StoreRequest::Workspaces).await
    else {
        panic!("wrong reply variant")
    };
    assert!(workspaces.is_empty());

    let StoreReply::BoxInfo(info) = serve(&backend, &StoreRequest::BoxInfo).await else {
        panic!("wrong reply variant")
    };
    assert!(info.is_none());
}

#[tokio::test]
async fn spawn_answers_with_the_request_seq_and_origin() {
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn(Started::detached(demo()), req_rx, rep_tx);
    req_tx
        .send(RequestEnvelope {
            seq: 7,
            origin: Origin::App,
            request: StoreRequest::Workspaces,
        })
        .expect("the worker is alive");
    let envelope = rep_rx.recv().await.expect("the worker answers");
    assert_eq!(envelope.seq, 7);
    assert_eq!(envelope.origin, Origin::App);
    assert!(matches!(envelope.reply, StoreReply::Workspaces(_)));
    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
}

/// MOD-43 M3 P9: with a writer the relay read also carries the item's liveness evidence:
/// the demo's `FEAT-3` reads `Read` with its queued `RUN_2`, waiting on the demo box.
#[tokio::test]
async fn a_relay_view_carries_the_items_liveness_read() {
    let (tx, mut rx, worker) = detached(demo());
    let item = ids::HTUI_FEAT_3;
    let StoreReply::RelayView {
        item: asked, live, ..
    } = round_trip(&tx, &mut rx, StoreRequest::RelayView { item }).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(asked, item);
    let LiveView::Read(read) = live else {
        panic!("a writer reads the evidence: {live:?}")
    };
    let run = read
        .runs
        .iter()
        .find(|run| run.run == ids::RUN_2)
        .expect("RUN_2 is FEAT-3's queued run");
    assert_eq!(run.status, RunStatus::Queued);
    assert_eq!(run.waits_on.box_id, ids::BOX);
    assert!(run.steps.is_empty(), "a queued run has no running step");
    drop(tx);
    worker.await.expect("the worker stops with its channel");
}

/// `FEAT-3`'s queued `RUN_2` as one `RelayView` read through the loop sees it: its
/// executor's stamp and its run label.
async fn run_2_seen(
    tx: &mpsc::UnboundedSender<RequestEnvelope>,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
) -> (Option<DateTime<Utc>>, Option<htui_core::model::RunLiveness>) {
    let item = ids::HTUI_FEAT_3;
    let StoreReply::RelayView { live, .. } =
        round_trip(tx, rx, StoreRequest::RelayView { item }).await
    else {
        panic!("wrong reply variant")
    };
    let LiveView::Read(read) = live else {
        panic!("Memory is a writer, so it reads the evidence: {live:?}")
    };
    let run = read
        .runs
        .iter()
        .find(|run| run.run == ids::RUN_2)
        .expect("RUN_2 is FEAT-3's queued run");
    (
        run.waits_on.executor_seen_at,
        htui_core::model::run_liveness(&read, run),
    )
}

/// MOD-43 M3 R1a (P-FC 6): a Memory-backed loop (`--demo`) beats its own box as the `tui`
/// executor at loop start, before it serves the first request, so the demo's queued `RUN_2`
/// reads as waiting on a seen executor, not "no worker" over "tui on … never seen". The demo
/// box has no beat of its own until the loop's.
#[tokio::test]
async fn a_memory_loops_first_beat_shows_the_demo_box_seen() {
    let at = Utc::now().trunc_subsecs(6) - chrono::TimeDelta::days(1);
    let store = MemStore::demo().with_clock(Arc::new(htui_core::clock::TestClock::at(at)));
    let before = WriteStore::liveness(&store, ids::HTUI_FEAT_3)
        .await
        .expect("the demo reads its evidence");
    assert!(
        before
            .runs
            .iter()
            .all(|run| run.waits_on.executor_seen_at.is_none()),
        "the demo box is never seen before a loop beats it"
    );

    let mut started = Started::detached(Backend::memory(store));
    started.box_heartbeat = std::time::Duration::from_secs(3600);
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rx) = mpsc::unbounded_channel();
    let worker = spawn(started, req_rx, rep_tx);

    let (seen, label) = run_2_seen(&req_tx, &mut rx).await;
    assert_eq!(
        seen,
        Some(at),
        "the first beat stamped the executor on the store's clock"
    );
    let Some(htui_core::model::RunLiveness::Waiting { executor, ago, .. }) = label else {
        panic!("RUN_2 waits on a seen executor, not no worker: {label:?}")
    };
    assert_eq!(
        executor,
        Executor::Tui,
        "the demo box's executor is the TUI"
    );
    assert_eq!(ago, chrono::TimeDelta::zero());
    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
}

/// MOD-43 M3 R1a (P-FC 6): the Memory beat repeats every `Started::box_heartbeat`, as the
/// Postgres one does, so a long `--demo` session never lets its own box lapse into "no
/// worker". The store's clock moves an hour; the next beat stamps the new "now".
#[tokio::test]
async fn a_memory_loop_beats_again_every_period() {
    let at = Utc::now().trunc_subsecs(6) - chrono::TimeDelta::days(1);
    let clock = Arc::new(htui_core::clock::TestClock::at(at));
    let store = MemStore::demo().with_clock(clock.clone());
    let mut started = Started::detached(Backend::memory(store));
    started.box_heartbeat = std::time::Duration::from_millis(20);
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rx) = mpsc::unbounded_channel();
    let worker = spawn(started, req_rx, rep_tx);

    assert_eq!(
        run_2_seen(&req_tx, &mut rx).await.0,
        Some(at),
        "the first beat"
    );
    let later = at + chrono::TimeDelta::hours(1);
    clock.set(later);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut seen = run_2_seen(&req_tx, &mut rx).await.0;
    while seen != Some(later) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        seen = run_2_seen(&req_tx, &mut rx).await.0;
    }
    assert_eq!(
        seen,
        Some(later),
        "a later beat stamped the store's new now"
    );
    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
}

#[tokio::test]
async fn store_state_reports_the_backend_label_and_no_pending_count() {
    let (tx, mut rx, worker) = detached(demo());
    let StoreReply::StoreState {
        label,
        migrations_pending,
        below_target,
    } = round_trip(&tx, &mut rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(label, "memory");
    assert_eq!(
        migrations_pending, None,
        "a memory backend has no schema to migrate"
    );
    assert_eq!(below_target, None, "a memory backend has no target");
    drop(tx);
    worker.await.expect("the worker stops with its channel");
}

#[tokio::test]
async fn apply_migrations_without_a_held_store_applies_nothing() {
    let (tx, mut rx, worker) = detached(demo());
    let reply = round_trip(&tx, &mut rx, StoreRequest::ApplyMigrations).await;
    assert!(
        matches!(reply, StoreReply::MigrationsApplied { applied: 0 }),
        "nothing was pending, so nothing was applied: {reply:?}"
    );
    drop(tx);
    worker.await.expect("the worker stops with its channel");
}

#[tokio::test]
async fn every_items_request_publishes_its_scope_to_the_refresher() {
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(demo());
    // The receiver the refresher would hold; `Refresher::spawn` calls `subscribe` the same way.
    let scope_rx = started.projects.subscribe();
    started.settings.interval = std::time::Duration::from_secs(3600);
    let worker = spawn(started, req_rx, rep_tx);

    assert!(
        scope_rx.borrow().is_empty(),
        "no scope before the first read"
    );

    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let reply = round_trip(
        &req_tx,
        &mut rep_rx,
        StoreRequest::Items {
            scope: scope.clone(),
            filter: ItemFilter::default(),
            ready_here: false,
        },
    )
    .await;
    assert!(matches!(reply, StoreReply::Items { .. }));
    assert_eq!(
        *scope_rx.borrow(),
        vec![
            ids::PROJECT_HTUI,
            ids::PROJECT_AGY,
            ids::PROJECT_SCOPE_PLATFORM
        ],
        "the refresher follows what the user is looking at (plan D9), and the workspace's \
             scope row with it (MOD-147 D1)"
    );

    // A workspace with no scope row (none yet in the mirror, or none at all) publishes its
    // projects alone; a later read asks again rather than remembering the absence.
    let rowless = Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: vec![ids::PROJECT_VULKAN],
    };
    let reply = round_trip(
        &req_tx,
        &mut rep_rx,
        StoreRequest::Items {
            scope: rowless.clone(),
            filter: ItemFilter::default(),
            ready_here: false,
        },
    )
    .await;
    assert!(matches!(reply, StoreReply::Items { .. }));
    assert_eq!(*scope_rx.borrow(), rowless.project_ids);

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
}

#[tokio::test]
async fn a_failed_connect_event_turns_connecting_into_an_age() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-test", 1)
        .await
        .expect("open a throwaway mirror");

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(Backend::Offline {
        cache: cache.clone(),
        since: None,
    });
    let events_tx = started.events_tx.clone();
    // A DSN would arm the ticker; `detached` leaves it disarmed, which is what keeps this test
    // from dialling anything.
    started.reconnect = None;
    let worker = spawn(started, req_rx, rep_tx);

    let StoreReply::StoreState { label, .. } =
        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(label, "connecting", "no attempt has answered yet");

    // `LAUNCH_GENERATION`: nothing here ever calls `SetDsn`, so generation zero is current and
    // this injection is delivered (review HIGH-1).
    events_tx
        .send((
            connect::LAUNCH_GENERATION,
            ConnEvent::Failed("no server".to_owned()),
        ))
        .await
        .expect("the worker is alive");

    // The request and the event are both ready; `select!` picks at random, so ask until the
    // event has been taken rather than assuming the first round trip loses the race.
    let mut label = String::new();
    for _ in 0..32 {
        let StoreReply::StoreState { label: seen, .. } =
            round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        label = seen;
        if label != "connecting" {
            break;
        }
    }
    assert!(
        label.starts_with("offline · "),
        "a failed attempt gives up on `connecting`: {label}"
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    cache.close().await;
}

/// The mid-session `Online` → `Offline` transition, driven by an injected unreachable store.
///
/// `PgStore::lazy` opens no socket, so the *first* read is what dials - at a DSN nothing
/// listens on, which is a `StoreError::Unreachable` and therefore exactly the outcome a
/// server that went away mid-session produces. Restarting Postgres under a live pool is not
/// something a unit test can do; this drives the same code path without one.
#[tokio::test]
async fn an_unreachable_read_drops_an_online_backend_onto_the_mirror() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-swap", 1)
        .await
        .expect("open a throwaway mirror");
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        std::time::Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(Backend::Online {
        pg,
        cache: cache.clone(),
    });
    // `detached` leaves the ticker disarmed, so nothing re-dials behind the assertions.
    started.reconnect = None;
    let worker = spawn(started, req_rx, rep_tx);

    let StoreReply::StoreState { label, .. } =
        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(label, "online", "nothing has asked the server yet");

    // The read that notices. It still gets its one reply.
    let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
    assert!(
        matches!(
            &reply,
            StoreReply::Failed {
                request: "workspaces",
                ..
            }
        ),
        "the asking view hears back exactly once, even as the backend swaps: {reply:?}"
    );

    let StoreReply::StoreState { label, .. } =
        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert!(
        label.starts_with("offline · "),
        "an unreachable read drops the backend onto the mirror: {label}"
    );

    // And the next read answers from the mirror instead of failing again.
    let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
    assert!(
        matches!(&reply, StoreReply::Workspaces(rows) if rows.is_empty()),
        "an unfilled mirror is empty, not broken: {reply:?}"
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    cache.close().await;
}

/// MOD-40 plan D9, blueprint B16: the target a connect read travels inside the `PgStore`, and
/// the worker copies it into every `StoreState` it answers over that store.
#[tokio::test(flavor = "multi_thread")]
async fn store_state_carries_below_target_from_an_online_store() {
    let Some(db) = htui_store::testkit::fresh_db().await else {
        return;
    };
    sqlx::query(
        "INSERT INTO app_setting (key, value) VALUES ($1, $2) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(htui_store::TARGET_VERSION_KEY)
    .bind(serde_json::json!("99.0.0"))
    .execute(&db.pool)
    .await
    .expect("plant another box's newer target");
    let pg = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI connects below the target")
        .store;
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "below-target", 1)
        .await
        .expect("open a throwaway mirror");

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(Backend::Online {
        pg,
        cache: cache.clone(),
    });
    started.reconnect = None;
    let worker = spawn(started, req_rx, rep_tx);

    let StoreReply::StoreState {
        label,
        below_target,
        ..
    } = round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(label, "online");
    assert_eq!(
        below_target.as_deref(),
        Some("99.0.0"),
        "the store's target reaches the shell on the reply it re-reads"
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    cache.close().await;
    db.drop_db().await;
}

/// MOD-40 plan D7 (C4), MOD-43 M3 (P3): an `Online` worker stamps its box's `last_seen_at`
/// against a real server, first at loop start (the period here is an hour, so only the
/// first beat can land), and moves no editor's token doing it. On a `tui` box (`settings`
/// `{}`, the registered row) the TUI is the executor, so the beat also stamps
/// `executor_seen_at`; on a `worker` box it does not.
#[tokio::test(flavor = "multi_thread")]
async fn the_box_heartbeat_stamps_last_seen_at_while_online() {
    let Some(db) = htui_store::testkit::fresh_db().await else {
        return;
    };
    let id = db.store.this_box();
    let seen = || async {
        sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(
            "SELECT last_seen_at, executor_seen_at FROM box WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the registered box row")
    };
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "heartbeat", 1)
        .await
        .expect("open a throwaway mirror");

    // (settings, whether the TUI's beat stamps `executor_seen_at`)
    for (settings, stamps) in [
        (serde_json::json!({}), true),
        (serde_json::json!({ "executor": "worker" }), false),
    ] {
        sqlx::query("UPDATE box SET settings = $2, executor_seen_at = NULL WHERE id = $1")
            .bind(id.as_uuid())
            .bind(&settings)
            .execute(&db.pool)
            .await
            .expect("plant the box's executor");
        let (before, _) = seen().await;

        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (rep_tx, _rep_rx) = mpsc::unbounded_channel();
        let mut started = Started::detached(Backend::Online {
            pg: db.store.clone(),
            cache: cache.clone(),
        });
        started.reconnect = None;
        started.box_heartbeat = std::time::Duration::from_secs(3600);
        let worker = spawn(started, req_rx, rep_tx);

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut stamped = seen().await;
        while stamped.0 <= before && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            stamped = seen().await;
        }
        assert!(
            stamped.0 > before,
            "{settings}: the beat at loop start stamped the box: {before} -> {}",
            stamped.0
        );
        assert_eq!(
            stamped.1.is_some(),
            stamps,
            "{settings}: the TUI's beat stamps `executor_seen_at` only on a `tui` box"
        );
        let edit_version: i32 = sqlx::query_scalar("SELECT edit_version FROM box WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the box's editor token");
        assert_eq!(edit_version, 0, "{settings}: no editor token moved");

        drop(req_tx);
        worker.await.expect("the worker stops with its channel");
    }

    cache.close().await;
    db.drop_db().await;
}

/// MOD-40 blueprint B14: a heartbeat against a server that is not there is logged and nothing
/// else. The refresher owns the swap to `Offline`; a beat never makes it.
///
/// The "server" is a listener that hangs up on every connection, so each beat's `touch_box`
/// fails at once and is counted. Beats keep coming, one period after the last ended, and the
/// backend is still `online` after all of them.
#[tokio::test]
async fn a_failed_box_heartbeat_leaves_the_backend_online() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a throwaway port");
    let port = listener.local_addr().expect("a bound port").port();
    let dialled = Arc::new(AtomicU64::new(0));
    let hangups = tokio::spawn({
        let dialled = Arc::clone(&dialled);
        async move {
            while let Ok((socket, _)) = listener.accept().await {
                dialled.fetch_add(1, Ordering::SeqCst);
                drop(socket);
            }
        }
    });

    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "heartbeat-fails", 1)
        .await
        .expect("open a throwaway mirror");
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = PgStore::lazy(
        &format!("postgres://nobody:nothing@127.0.0.1:{port}/none"),
        &identity,
        std::time::Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(Backend::Online {
        pg,
        cache: cache.clone(),
    });
    started.reconnect = None;
    started.box_heartbeat = std::time::Duration::from_millis(20);
    let worker = spawn(started, req_rx, rep_tx);

    // The start-up sweep dials too, once; after it, only beats do (the sweeper's period is
    // the lease's, far past this test). No request is sent meanwhile, so nothing but the
    // beats' own ends wakes the loop to beat again.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let settled = dialled.load(Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let beaten = dialled.load(Ordering::SeqCst);
    assert!(
        beaten >= settled + 3,
        "several failed beats in 300 ms of a 20 ms period: {settled} -> {beaten} dials"
    );
    let StoreReply::StoreState { label, .. } =
        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(
        label, "online",
        "a failed heartbeat is logged, never a backend swap: the refresher owns that"
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    hangups.abort();
    cache.close().await;
}

/// A failure that is *not* a lost connection leaves an online backend alone.
#[tokio::test]
async fn lost_the_server_ignores_a_pass_that_failed_for_another_reason() {
    let (health, watcher) = watch::channel(None);
    let mut backend = demo();
    let mut refresher = None;
    let mut seen = Some(watcher.clone());

    health.send_replace(Some(StoreError::Backend("a bad query".to_owned())));
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(50),
            lost_the_server(Some(watcher.clone())),
        )
        .await
        .is_err(),
        "only StoreError::Unreachable is the signal"
    );

    health.send_replace(Some(StoreError::Unreachable("gone".to_owned())));
    let err = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        lost_the_server(Some(watcher)),
    )
    .await
    .expect("an unreachable pass resolves it");
    assert!(matches!(err, StoreError::Unreachable(_)));

    // A memory backend has no mirror, so the swap is refused.
    assert!(
        !go_offline(
            &mut backend,
            &mut refresher,
            &mut seen,
            &mut HintSlot::off(),
            &err
        ),
        "a memory backend never swaps"
    );
    assert_eq!(backend.label(), "memory");
}
