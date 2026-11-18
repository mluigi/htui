//! MOD-43 M3 T5 against live Postgres: the Runs pane's liveness labels for a run another box
//! holds, end to end through the store worker's `RelayView` reply.
//!
//! Box A is the store worker's loop, spawned through `store_worker::spawn_with_runtimes` over
//! `Started::detached(Backend::Online { pg: A, cache })`, with the fakes' run runtime so no sweep
//! or walk of A's starts a production session. Box B is a second registered `PgStore` (a copy of
//! `worker_pg.rs`'s `another_box`). The demo's `RUN_2` is set up by SQL as B's: queued for B, or
//! running on B under a lease owner whose lease expires in an hour (M2 P-FC 3), so A's sweep, which
//! adopts only its own box's runs, never takes it. B writes through its own store: fenced appends,
//! permission requests and its executor check-in (`touch_box`).
//!
//! Each case reads the labels the way the pane derives them (`labels` over the reply's `live`
//! and the view's permissions), so what is pinned is the read and the derivation together. Every
//! age is the database clock's, as of the reply's `at`, and is bounded by the wall time the case
//! measured around its write and read (`within`), never by a fixed slack. Every wait is bounded
//! by a deadline; no case sleeps longer than a window plus five seconds. Each case prints
//! `testkit::SKIP` and returns with `HTUI_TEST_DATABASE_URL` unset, and panics instead when `CI`
//! is set.
#![cfg(feature = "testkit")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeDelta, Utc};
use htui::agent_worker::AgentRuntime;
use htui::run_worker::RunRuntime;
use htui::store_worker::{self, Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest};
use htui::ui::tabs::TabId;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{
    EventKind, EventRole, Executor, ItemId, LiveView, Liveness, LivenessRead, OpenPermission,
    PermissionId, QueueSetting, RelayOption, RelayOptionKind, RelaySessionId, RelayView, RunId,
    RunLiveness, SessionEvent, Since, StepId, Why, labels,
};
use htui_core::store::traits::CasOutcome;
use htui_core::store::{QueueTarget, QueueToken, StepFence, WriteStore as _};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_store::{Backend, CacheStore, PgStore, Started, testkit};
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

/// The run B queues or walks: the demo's queued graph run on `htui` `FEAT-3`.
const RUN: RunId = ids::RUN_2;
/// Its one step, `pending` in the demo; a running case sets it `running`.
const STEP: StepId = ids::STEP_R2_PRD;
/// The item the run is on.
const ITEM: ItemId = ids::HTUI_FEAT_3;

/// How long a case waits for a state it is sure to reach.
const PATIENCE: Duration = Duration::from_secs(20);
/// The quiet window the *working then quiet* case sets: the setting's floor (P5).
const QUIET_SECONDS: i64 = 10;
/// What [`within`] allows past the wall time it measured: the database's clock and the test's
/// monotonic one each round a little, and need not tick together.
const GRAIN: TimeDelta = TimeDelta::seconds(1);

/// The origin a Runs pane asks from.
const RUNS: Origin = Origin::Tab(TabId("runs"));

// ---------------------------------------------------------------------------------------------
// The stack
// ---------------------------------------------------------------------------------------------

/// A second store client registered as **another box**; its `box.toml` lives in the returned
/// directory, never the real home (copied from `worker_pg.rs`, not shared).
async fn another_box(db: &testkit::TestDb) -> (PgStore, tempfile::TempDir) {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let identity = htui_store::identity::load_or_mint(root.path()).expect("mint box.toml");
    let client = PgStore::connect(&db.url, &identity)
        .await
        .expect("the second client connects")
        .store;
    assert_ne!(
        client.this_box(),
        ids::BOX,
        "the second client is another box"
    );
    (client, root)
}

/// The database and box B.
struct World {
    db: testkit::TestDb,
    b: PgStore,
    _b_root: tempfile::TempDir,
    /// The lease owner B walks [`RUN`] under, once [`World::running`] set it.
    owner: Uuid,
    _keyring: testkit::KeyringGuard,
}

impl World {
    /// A demo database and box B, nothing moved yet; `None` without a server.
    async fn new() -> Option<Self> {
        let db = testkit::demo_db().await?;
        let keyring = testkit::mock_keyring().await;
        let (b, b_root) = another_box(&db).await;
        Some(Self {
            db,
            b,
            _b_root: b_root,
            owner: Uuid::new_v4(),
            _keyring: keyring,
        })
    }

    /// [`World::new`] with [`RUN`] running on B under [`World::owner`]'s hour-long lease and
    /// [`STEP`] `running`, as B's executor holds them.
    async fn running() -> Option<Self> {
        let world = Self::new().await?;
        sqlx::query(
            "UPDATE run SET status = 'running', executing_box_id = $2, lease_box_id = $2, \
                            lease_owner = $3, lease_expires_at = now() + interval '1 hour', \
                            started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
        )
        .bind(RUN.as_uuid())
        .bind(world.b.this_box().as_uuid())
        .bind(world.owner)
        .execute(&world.db.pool)
        .await
        .expect("B holds the run");
        sqlx::query(
            "UPDATE run_step SET status = 'running', started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
        )
        .bind(STEP.as_uuid())
        .execute(&world.db.pool)
        .await
        .expect("the step runs on B");
        Some(world)
    }

    /// B appends `seqs` to [`STEP`] in one fenced batch, each row stamped `at` by B's clock.
    async fn append(&self, seqs: &[i32], at: chrono::DateTime<Utc>) {
        let rows: Vec<SessionEvent> = seqs.iter().map(|seq| tool_call(*seq, at)).collect();
        let landed = self
            .b
            .append_events(StepFence::Lease(self.owner), &rows)
            .await
            .expect("B's fenced append lands");
        assert_eq!(landed, rows.len(), "every row of B's batch is new");
    }

    /// Sets the app-wide `key` to `seconds`, as Settings › Queue stores it.
    async fn set_window(&self, key: QueueSetting, seconds: i64) {
        let outcome = self
            .db
            .store
            .set_queue_setting(
                QueueTarget::App,
                key,
                json!(seconds),
                QueueToken::Stamp(None),
            )
            .await
            .expect("the window is stored");
        assert!(
            matches!(outcome, CasOutcome::Applied(_)),
            "{key:?} is stored: {outcome:?}"
        );
    }

    async fn finish(self) {
        self.b.close().await;
        self.db.drop_db().await;
    }
}

/// A `read` tool call at `seq` on [`STEP`], stamped `at`.
fn tool_call(seq: i32, at: chrono::DateTime<Utc>) -> SessionEvent {
    SessionEvent {
        run_step_id: STEP,
        seq,
        turn: 0,
        kind: EventKind::ToolCall,
        role: EventRole::Agent,
        tool_call_id: Some(format!("call-{seq}")),
        payload: json!({ "tool_kind": "read", "title": format!("read {seq}") }),
        raw: None,
        at,
    }
}

/// A's store worker loop over [`World`]'s database, and its two channels.
struct Loop {
    requests: mpsc::UnboundedSender<RequestEnvelope>,
    replies: mpsc::UnboundedReceiver<ReplyEnvelope>,
    worker: tokio::task::JoinHandle<()>,
    cache: CacheStore,
    _root: tempfile::TempDir,
    seq: u64,
}

/// One `RelayView` reply: the view and the liveness read it carried.
struct Reply {
    view: RelayView,
    read: LivenessRead,
}

impl Reply {
    /// The run label the pane derives for [`RUN`].
    fn run_label(&self) -> Option<RunLiveness> {
        self.labels().runs.get(&RUN).cloned()
    }

    /// The step label the pane derives for [`STEP`].
    fn step_label(&self) -> Option<Liveness> {
        self.labels().steps.get(&STEP).cloned()
    }

    fn labels(&self) -> htui_core::model::Labels {
        labels(
            &LiveView::Read(Box::new(self.read.clone())),
            &[],
            &self.view.permissions,
        )
    }
}

impl Loop {
    /// The loop over `Backend::Online { pg: A, .. }`, no hint listener.
    async fn spawn(world: &World) -> Self {
        let root = tempfile::tempdir().expect("a throwaway mirror root");
        let cache = CacheStore::open(root.path(), "liveness-pg", PgStore::schema_version())
            .await
            .expect("a fresh mirror");
        let mut started = Started::detached(Backend::Online {
            pg: world.db.store.clone(),
            cache: cache.clone(),
        });
        started.reconnect = None;
        started.hints = false;
        let (requests, rx) = mpsc::unbounded_channel();
        let (tx, replies) = mpsc::unbounded_channel();
        let runs = RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()),
            Arc::new(FakeVerifier::new()),
            DriverFactory::new(),
        );
        let worker = store_worker::spawn_with_runtimes(
            started,
            rx,
            tx,
            AgentRuntime::new(DriverFactory::new()),
            runs,
        );
        Self {
            requests,
            replies,
            worker,
            cache,
            _root: root,
            seq: 0,
        }
    }

    /// The Runs pane's refresh: a `RelayView` request for [`ITEM`] and its reply, which must
    /// carry a read (the loop is online).
    async fn relay_view(&mut self) -> Reply {
        self.seq += 1;
        let seq = self.seq;
        self.requests
            .send(RequestEnvelope {
                seq,
                origin: RUNS,
                request: StoreRequest::RelayView { item: ITEM },
            })
            .expect("the loop is alive");
        let deadline = Instant::now() + PATIENCE;
        loop {
            let reply = tokio::time::timeout_at(deadline.into(), self.replies.recv())
                .await
                .unwrap_or_else(|_| panic!("no RelayView reply within {PATIENCE:?}"))
                .expect("the loop is alive");
            if reply.seq != seq {
                continue;
            }
            match reply.reply {
                StoreReply::RelayView { item, view, live } => {
                    assert_eq!(item, ITEM, "the reply is about the item asked");
                    let LiveView::Read(read) = live else {
                        panic!("an online loop answers with a read, got {live:?}");
                    };
                    return Reply {
                        view: *view,
                        read: *read,
                    };
                }
                other => panic!("RelayView answered {other:?}"),
            }
        }
    }

    async fn finish(self) {
        drop(self.requests);
        tokio::time::timeout(PATIENCE, self.worker)
            .await
            .expect("the loop stops with its channel")
            .expect("the loop did not panic");
        self.cache.close().await;
    }
}

/// `ago`, an age the database measured from a stamp written after `since` to a read before now,
/// is at least `low` and at most `low` plus the wall time since `since` (and [`GRAIN`]). The
/// bound is what the case knows, never a fixed slack: under load the read lands seconds after
/// the write, and the age with it, but never more than the time the test saw pass.
fn within(ago: TimeDelta, low: TimeDelta, since: Instant, what: &str) {
    let passed = TimeDelta::from_std(since.elapsed()).expect("a case's wall time fits");
    let high = low + passed + GRAIN;
    assert!(
        ago >= low && ago <= high,
        "{what}: {ago} is not within {low}..={high} ({passed} passed since the write)"
    );
}

// ---------------------------------------------------------------------------------------------
// The cases
// ---------------------------------------------------------------------------------------------

/// P3, P7 (open question 1): a run queued for a `worker` box whose executor never checked in
/// reads *queued, no worker*, never seen; the TUI's beat on that box does not count as its
/// executor's; the worker's check-in turns it into *queued* on the next reply.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_queued_for_a_silent_worker_box_reads_no_worker() {
    let Some(world) = World::new().await else {
        return;
    };
    let b = world.b.this_box();
    sqlx::query(
        "UPDATE box SET settings = COALESCE(settings, '{}'::jsonb) || '{\"executor\": \"worker\"}' \
          WHERE id = $1",
    )
    .bind(b.as_uuid())
    .execute(&world.db.pool)
    .await
    .expect("B's executor is the worker");
    sqlx::query(
        "UPDATE run SET status = 'queued', target_box_id = $2, executing_box_id = NULL \
          WHERE id = $1",
    )
    .bind(RUN.as_uuid())
    .bind(b.as_uuid())
    .execute(&world.db.pool)
    .await
    .expect("the run is queued for B");
    let host: String = sqlx::query_scalar("SELECT hostname FROM box WHERE id = $1")
        .bind(b.as_uuid())
        .fetch_one(&world.db.pool)
        .await
        .expect("B's hostname reads");
    let mut lp = Loop::spawn(&world).await;

    let never = RunLiveness::NoWorker {
        host: host.clone(),
        executor: Executor::Worker,
        ago: None,
    };
    let first = lp.relay_view().await;
    let evidence = first
        .read
        .runs
        .iter()
        .find(|run| run.run == RUN)
        .expect("the queued run is in the read");
    assert_eq!(evidence.waits_on.box_id, b, "the run waits on B");
    assert_eq!(
        evidence.waits_on.executor_seen_at, None,
        "B never checked in"
    );
    assert_eq!(first.run_label(), Some(never.clone()), "never seen");

    // The TUI's beat on B: the box is seen, its executor is not.
    assert!(
        world
            .b
            .touch_box(b, &Executor::Tui)
            .await
            .expect("the TUI beat lands"),
        "B's row is there"
    );
    assert_eq!(
        lp.relay_view().await.run_label(),
        Some(never),
        "a TUI beat on a worker box is not the executor's check-in"
    );

    // The worker's check-in.
    let since = Instant::now();
    assert!(
        world
            .b
            .touch_box(b, &Executor::Worker)
            .await
            .expect("the worker beat lands"),
        "B's row is there"
    );
    let label = lp.relay_view().await.run_label();
    let Some(RunLiveness::Waiting {
        host: seen_host,
        executor,
        ago,
    }) = label
    else {
        panic!("the checked-in worker reads queued: {label:?}");
    };
    assert_eq!(seen_host, host, "the box waited on");
    assert_eq!(executor, Executor::Worker, "its executor");
    within(ago, TimeDelta::zero(), since, "since the check-in");

    lp.finish().await;
    world.finish().await;
}

/// P2, P4, P6 rules 4 and 5: B's fenced append is stored on the server's clock and reads
/// *working*; with the quiet window at its 10 s floor and nothing more appended, a read more than
/// 11 s after the store on the server's clock is *quiet* since that event.
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_steps_stored_event_reads_working_then_quiet() {
    let Some(world) = World::running().await else {
        return;
    };
    world
        .set_window(QueueSetting::LivenessQuietSeconds, QUIET_SECONDS)
        .await;
    let mut lp = Loop::spawn(&world).await;

    let before = lp.relay_view().await;
    assert_eq!(
        before.read.windows.quiet,
        TimeDelta::seconds(QUIET_SECONDS),
        "the stored window is read"
    );
    assert!(
        matches!(
            before.step_label(),
            Some(Liveness::Quiet(Since::Started { .. }))
        ),
        "no stored event yet: quiet since the start, got {:?}",
        before.step_label()
    );

    let since = Instant::now();
    world.append(&[0, 1], Utc::now()).await;
    let working = lp.relay_view().await;
    let Some(Liveness::Working { ago }) = working.step_label() else {
        panic!(
            "a fresh stored event reads working: {:?}",
            working.step_label()
        );
    };
    within(ago, TimeDelta::zero(), since, "since the stored event");
    let stored = working.read.runs[0].steps[0]
        .last_stored_at
        .expect("the append was stamped on the server");

    // Polled until a read's `at` is 11 s past the store, at most the window plus five seconds.
    let past = TimeDelta::seconds(QUIET_SECONDS + 1);
    let deadline = Instant::now() + Duration::from_secs(u64::try_from(QUIET_SECONDS + 5).unwrap());
    let quiet = loop {
        let reply = lp.relay_view().await;
        let age = reply.read.at - stored;
        if age >= past {
            break reply;
        }
        assert!(
            Instant::now() < deadline,
            "the server's clock did not pass {past} after the store"
        );
        if age <= TimeDelta::seconds(QUIET_SECONDS) {
            assert!(
                matches!(reply.step_label(), Some(Liveness::Working { .. })),
                "within the window it still reads working: {:?}",
                reply.step_label()
            );
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let Some(Liveness::Quiet(Since::LastEvent { ago })) = quiet.step_label() else {
        panic!("past the window it reads quiet: {:?}", quiet.step_label());
    };
    assert_eq!(ago, quiet.read.at - stored, "the age is the server's");
    assert!(ago >= past, "{ago} is past the window");

    lp.finish().await;
    world.finish().await;
}

/// P6 rule 1: a graph step whose lease expired 30 s ago, still held, reads *unknown*, lapsed
/// about 30 s ago.
#[tokio::test(flavor = "multi_thread")]
async fn a_lapsed_lease_reads_unknown() {
    let Some(world) = World::running().await else {
        return;
    };
    world.append(&[0], Utc::now()).await;
    let since = Instant::now();
    sqlx::query("UPDATE run SET lease_expires_at = now() - interval '30 seconds' WHERE id = $1")
        .bind(RUN.as_uuid())
        .execute(&world.db.pool)
        .await
        .expect("B's lease lapses");
    let mut lp = Loop::spawn(&world).await;

    let reply = lp.relay_view().await;
    let Some(Liveness::Unknown(Why::Lapsed { ago })) = reply.step_label() else {
        panic!("a lapsed lease reads unknown: {:?}", reply.step_label());
    };
    within(ago, TimeDelta::seconds(30), since, "since the lease lapsed");

    lp.finish().await;
    world.finish().await;
}

/// P6 rule 2: B's agent parks a permission request under its lease; the step reads *waiting on
/// you*, one request, its tool as stored.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_request_reads_waiting_on_you() {
    let Some(world) = World::running().await else {
        return;
    };
    world.append(&[0], Utc::now()).await;
    let id = PermissionId::new();
    let since = Instant::now();
    let opened = world
        .b
        .open_permission(OpenPermission {
            id,
            run_id: RUN,
            run_step_id: STEP,
            session: RelaySessionId::new(),
            request_id: "req-1".to_owned(),
            tool_call_id: Some("call-0".to_owned()),
            summary: Some("execute: cargo test".to_owned()),
            options: vec![RelayOption {
                id: "allow-once".to_owned(),
                label: "Allow once".to_owned(),
                kind: RelayOptionKind::AllowOnce,
            }],
            owner: world.owner,
        })
        .await
        .expect("B parks the request");
    assert_eq!(opened, id, "the request B minted");
    let mut lp = Loop::spawn(&world).await;

    let reply = lp.relay_view().await;
    let Some(Liveness::WaitingOnYou { count, tool, ago }) = reply.step_label() else {
        panic!(
            "an open request reads waiting on you: {:?}",
            reply.step_label()
        );
    };
    assert_eq!(count, 1, "one open request");
    assert_eq!(tool.as_deref(), Some("execute"), "its tool, as stored");
    within(
        ago,
        TimeDelta::zero(),
        since,
        "since the request was parked",
    );

    lp.finish().await;
    world.finish().await;
}

/// P2, P6: B's clock runs a year ahead and stamps its events so; the label's age is the
/// server's, a few seconds, never negative or a year.
#[tokio::test(flavor = "multi_thread")]
async fn ages_ignore_the_executing_boxs_clock() {
    let Some(world) = World::running().await else {
        return;
    };
    let ahead = Utc::now() + TimeDelta::days(365);
    let since = Instant::now();
    world.append(&[0, 1, 2], ahead).await;
    let mut lp = Loop::spawn(&world).await;

    let reply = lp.relay_view().await;
    let Some(Liveness::Working { ago }) = reply.step_label() else {
        panic!("a fresh store reads working: {:?}", reply.step_label());
    };
    within(
        ago,
        TimeDelta::zero(),
        since,
        "since the store, on the server's clock",
    );
    let stored = reply.read.runs[0].steps[0]
        .last_stored_at
        .expect("the append was stamped on the server");
    assert!(
        stored <= reply.read.at,
        "the server's stamp ({stored}) is not after the read ({})",
        reply.read.at
    );
    assert!(
        stored < ahead - TimeDelta::days(300),
        "the stamp is the server's, not B's ({stored})"
    );

    lp.finish().await;
    world.finish().await;
}
