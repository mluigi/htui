//! MOD-43 M2 T5 against live Postgres: following a run another box walks.
//!
//! Box A is the store worker's loop, spawned through `store_worker::spawn_with_runtimes` over
//! `Started::detached(Backend::Online { pg: A, cache })` with `hints` set, so it keeps a hint
//! listener on `htui_hint` beside its pool. Its run runtime is the fakes', so no sweep or walk of
//! A's ever starts a production session. Box B is a second registered `PgStore` (a copy of
//! `worker_pg.rs`'s `another_box`), holding the demo's `RUN_2` the way its executor would: the
//! case sets the run `running` on B with a lease owner whose lease expires in an hour (P-FC 3, so
//! A's sweep never adopts it), and B writes through its own `append_events(StepFence::Lease(..))`,
//! so the real fenced statement fires the trigger.
//!
//! The cases measure PRD metrics 2 (a remote event reaches the Runs pane within a second) and 3
//! (a replay of a remote step follows it within a second), the backstops with no listener, and
//! the lost-`NOTIFY` risk: a listener whose backend is killed reconnects and catches up.
//!
//! Every wait is bounded by a deadline. Each case prints `testkit::SKIP` and returns with
//! `HTUI_TEST_DATABASE_URL` unset, and panics instead when `CI` is set.
#![cfg(feature = "testkit")]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use htui::agent_worker::AgentRuntime;
use htui::app::Action;
use htui::run_worker::{FrameKind, RunRuntime};
use htui::store_worker::{self, Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest};
use htui::testkit::Harness;
use htui::ui::tabs::{BacklogTab, TabId};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{EventKind, EventRole, SessionEvent, StepId, StepStatus};
use htui_core::store::{StepFence, WriteStore as _};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_store::{Backend, CacheStore, PgStore, Started, testkit};
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

/// The run box B walks: the demo's queued graph run on `htui` `FEAT-3`.
const RUN: htui_core::model::RunId = ids::RUN_2;
/// Its one step, `pending` in the demo; the case sets it `running`.
const STEP: StepId = ids::STEP_R2_PRD;
/// The item the run is on.
const ITEM: htui_core::model::ItemId = ids::HTUI_FEAT_3;

/// Rows down from Platform's first item, htui `ANA-1`, to `FEAT-3`.
const TO_FEAT_3: usize = 5;

/// PRD metrics 2 and 3: the p95 of a hint's way from B's write to A's frame.
const WITHIN: Duration = Duration::from_secs(1);
/// No sample may take longer than this, the backstop's own bound.
const AT_MOST: Duration = Duration::from_secs(5);
/// How many samples a metric takes.
const SAMPLES: i32 = 20;
/// How long a case waits for a state it is sure to reach.
const PATIENCE: Duration = Duration::from_secs(20);
/// A quiet spell that drains the frames a setup caused: longer than the hint throttle's window
/// (250 ms) and a catch-up's way through the loop.
const QUIET: Duration = Duration::from_millis(400);

/// The pause before each timed write of a sampled metric: past the hint throttle's window
/// (250 ms), so the write's hint flushes on the leading edge.
const SPACING: Duration = Duration::from_millis(300);

/// The origin a Runs pane subscribes from.
const RUNS: Origin = Origin::Tab(TabId("runs"));
/// The origin a replay opens from.
const CHAT: Origin = Origin::Tab(TabId("chat"));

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

/// The database, box B and the lease B walks [`RUN`] under.
struct World {
    db: testkit::TestDb,
    b: PgStore,
    _b_root: tempfile::TempDir,
    owner: Uuid,
    _keyring: testkit::KeyringGuard,
}

impl World {
    /// A demo database whose [`RUN`] B executes, its [`STEP`] `running`; `None` without a server.
    async fn new() -> Option<Self> {
        let db = testkit::demo_db().await?;
        let keyring = testkit::mock_keyring().await;
        let (b, b_root) = another_box(&db).await;
        let owner = Uuid::new_v4();
        // As B's executor holds it; the lease runs an hour so A's sweep never adopts it (P-FC 3).
        sqlx::query(
            "UPDATE run SET status = 'running', executing_box_id = $2, lease_box_id = $2, \
                            lease_owner = $3, lease_expires_at = now() + interval '1 hour', \
                            started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
        )
        .bind(RUN.as_uuid())
        .bind(b.this_box().as_uuid())
        .bind(owner)
        .execute(&db.pool)
        .await
        .expect("B holds the run");
        sqlx::query(
            "UPDATE run_step SET status = 'running', started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
        )
        .bind(STEP.as_uuid())
        .execute(&db.pool)
        .await
        .expect("the step runs on B");
        Some(Self {
            db,
            b,
            _b_root: b_root,
            owner,
            _keyring: keyring,
        })
    }

    /// B appends `seqs` to [`STEP`] in one fenced batch, every row a `read` tool call.
    async fn append(&self, seqs: &[i32]) {
        let rows: Vec<SessionEvent> = seqs.iter().map(|seq| tool_call(*seq)).collect();
        let landed = self
            .b
            .append_events(StepFence::Lease(self.owner), &rows)
            .await
            .expect("B's fenced append lands");
        assert_eq!(landed, rows.len(), "every row of B's batch is new");
    }

    /// The pid of A's listener connection, once it has run `LISTEN` (P-FC 4: after a reconnect
    /// the text ends in `;`). A reconnect (`other_than` names the old pid) ends with the
    /// `SELECT 1` that drove it (M2-R1a), so its last query is that one; the first listener's is
    /// `LISTEN` alone.
    async fn listener_pid(&self, other_than: Option<i32>) -> i32 {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let pids: Vec<i32> = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity \
                  WHERE datname = current_database() \
                    AND (query LIKE 'LISTEN \"htui_hint\"%' OR ($1 AND query = 'SELECT 1'))",
            )
            .bind(other_than.is_some())
            .fetch_all(&self.db.pool)
            .await
            .expect("pg_stat_activity reads");
            if let Some(pid) = pids.into_iter().find(|pid| Some(*pid) != other_than) {
                return pid;
            }
            assert!(
                Instant::now() < deadline,
                "no listener ran LISTEN within {PATIENCE:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn finish(self) {
        self.b.close().await;
        self.db.drop_db().await;
    }
}

/// A `read` tool call at `seq` on [`STEP`].
fn tool_call(seq: i32) -> SessionEvent {
    SessionEvent {
        run_step_id: STEP,
        seq,
        turn: 0,
        kind: EventKind::ToolCall,
        role: EventRole::Agent,
        tool_call_id: Some(format!("call-{seq}")),
        payload: json!({ "tool_kind": "read", "title": format!("read {seq}") }),
        raw: None,
        at: Utc::now(),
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

impl Loop {
    /// The loop over `Backend::Online { pg: A, .. }`, with a hint listener when `hints`.
    async fn spawn(world: &World, hints: bool) -> Self {
        let root = tempfile::tempdir().expect("a throwaway mirror root");
        let cache = CacheStore::open(root.path(), "follow-pg", PgStore::schema_version())
            .await
            .expect("a fresh mirror");
        let mut started = Started::detached(Backend::Online {
            pg: world.db.store.clone(),
            cache: cache.clone(),
        });
        started.reconnect = None;
        started.hints = hints;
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

    /// Sends `request` from `origin` at a new `seq`, which it returns.
    fn send(&mut self, origin: Origin, request: StoreRequest) -> u64 {
        self.seq += 1;
        self.requests
            .send(RequestEnvelope {
                seq: self.seq,
                origin,
                request,
            })
            .expect("the loop is alive");
        self.seq
    }

    /// The next reply, or `None` once `deadline` passes.
    async fn next_by(&mut self, deadline: Instant) -> Option<ReplyEnvelope> {
        tokio::time::timeout_at(deadline.into(), self.replies.recv())
            .await
            .ok()
            .map(|reply| reply.expect("the loop is alive"))
    }

    /// Every reply until none comes for [`QUIET`].
    async fn drain(&mut self) -> Vec<ReplyEnvelope> {
        let mut seen = Vec::new();
        while let Some(reply) = self.next_by(Instant::now() + QUIET).await {
            seen.push(reply);
        }
        seen
    }

    /// The first reply `wanted` picks, skipping every other; panics after `within`.
    async fn wait_for<T>(
        &mut self,
        what: &str,
        within: Duration,
        mut wanted: impl FnMut(&ReplyEnvelope) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + within;
        loop {
            let Some(reply) = self.next_by(deadline).await else {
                panic!("{what}: nothing within {within:?}");
            };
            if let Some(found) = wanted(&reply) {
                return found;
            }
        }
    }

    /// Subscribes the Runs pane to [`ITEM`] and waits for the acknowledgement.
    async fn subscribe(&mut self) -> u64 {
        let seq = self.send(RUNS, StoreRequest::RunStream { item: ITEM });
        self.wait_for("the subscription", PATIENCE, |reply| {
            matches!(&reply.reply, StoreReply::RunStream(frame)
                if matches!(frame.kind, FrameKind::Subscribed))
            .then_some(())
        })
        .await;
        seq
    }

    /// Opens a replay of [`STEP`] from [`CHAT`]: its `StepEvents`, then the follow's first
    /// `StepTail { live: true }` (P-FC 2). Returns the replay's `seq` and that tail's rows.
    async fn open_replay(&mut self) -> (u64, Vec<i32>) {
        let seq = self.send(CHAT, StoreRequest::StepEvents(STEP));
        self.wait_for("the replay's StepEvents", PATIENCE, |reply| {
            (reply.seq == seq && matches!(&reply.reply, StoreReply::StepEvents { step_id, .. } if *step_id == STEP))
                .then_some(())
        })
        .await;
        let first = self
            .wait_for("the follow's first tail", PATIENCE, |reply| {
                tail_of(reply, seq)
            })
            .await;
        assert!(first.1, "the first tail of a running step is live");
        (seq, first.0)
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

/// `reply`'s rows and liveness when it is a `StepTail` of [`STEP`] at the replay's `seq`.
fn tail_of(reply: &ReplyEnvelope, seq: u64) -> Option<(Vec<i32>, bool)> {
    match &reply.reply {
        StoreReply::StepTail {
            step_id,
            events,
            live,
        } if reply.seq == seq && reply.origin == CHAT && *step_id == STEP => {
            Some((events.iter().map(|row| row.seq).collect(), *live))
        }
        _ => None,
    }
}

/// Counts each of `rows` once more in `got`.
fn note(rows: &[i32], got: &mut BTreeMap<i32, usize>) {
    for row in rows {
        *got.entry(*row).or_default() += 1;
    }
}

/// The 95th percentile of `samples`, nearest rank.
fn p95(samples: &[Duration]) -> Duration {
    let mut sorted = samples.to_vec();
    sorted.sort();
    let rank = (sorted.len() * 95).div_ceil(100);
    sorted[rank.saturating_sub(1)]
}

// ---------------------------------------------------------------------------------------------
// PRD metric 2: the Runs pane
// ---------------------------------------------------------------------------------------------

/// PRD metric 2: each of B's appends reaches A's subscriber as an `Events` frame, p95 within a
/// second and none past five.
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_event_wakes_the_runs_pane_within_a_second() {
    let Some(world) = World::new().await else {
        return;
    };
    let mut lp = Loop::spawn(&world, true).await;
    lp.subscribe().await;
    world.listener_pid(None).await;
    lp.drain().await;

    let mut samples = Vec::new();
    for seq in 0..SAMPLES {
        world.append(&[seq]).await;
        let sent = Instant::now();
        lp.wait_for("an Events frame", AT_MOST, |reply| {
            matches!(&reply.reply, StoreReply::RunStream(frame)
                if frame.item == ITEM && matches!(frame.kind, FrameKind::Events { step } if step == STEP))
            .then_some(())
        })
        .await;
        samples.push(sent.elapsed());
    }
    let p95 = p95(&samples);
    assert!(p95 <= WITHIN, "p95 {p95:?} over {WITHIN:?}: {samples:?}");
    let worst = samples.iter().max().copied().unwrap_or_default();
    assert!(worst <= AT_MOST, "a sample took {worst:?}: {samples:?}");

    lp.finish().await;
    world.finish().await;
}

/// P7: each of B's `run_step` updates is a rows-changed hint, a `Hinted` frame naming the run,
/// p95 within a second and none past five (R1b: a single sample bounded at one second was a
/// flake waiting to happen).
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_status_change_re_reads_the_runs() {
    let Some(world) = World::new().await else {
        return;
    };
    let mut lp = Loop::spawn(&world, true).await;
    lp.subscribe().await;
    world.listener_pid(None).await;
    lp.drain().await;

    let mut samples = Vec::new();
    for n in 0..SAMPLES {
        // Past the throttle's window (250 ms), so each write is a leading edge, and whatever the
        // last one caused is gone before the next is timed.
        tokio::time::sleep(SPACING).await;
        while lp.replies.try_recv().is_ok() {}
        world
            .b
            .set_step_usage(
                StepFence::Lease(world.owner),
                STEP,
                json!({ "input_tokens": n + 1 }),
                None,
            )
            .await
            .expect("B writes its step's usage");
        let sent = Instant::now();
        lp.wait_for("a Hinted frame for the run", AT_MOST, |reply| {
            matches!(&reply.reply, StoreReply::RunStream(frame)
                if frame.item == ITEM && frame.run == Some(RUN) && matches!(frame.kind, FrameKind::Hinted))
            .then_some(())
        })
        .await;
        samples.push(sent.elapsed());
    }
    let p95 = p95(&samples);
    assert!(p95 <= WITHIN, "p95 {p95:?} over {WITHIN:?}: {samples:?}");
    let worst = samples.iter().max().copied().unwrap_or_default();
    assert!(worst <= AT_MOST, "a sample took {worst:?}: {samples:?}");

    lp.finish().await;
    world.finish().await;
}

// ---------------------------------------------------------------------------------------------
// PRD metric 3: the replay
// ---------------------------------------------------------------------------------------------

/// PRD metric 3 and P8: a replay of B's running step follows it. B's appends arrive as tails,
/// p95 within a second; a late row in a gap arrives once; the step's rest ends the follow with
/// `live: false`, and nothing comes after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_replay_of_a_remote_step_follows_it() {
    let Some(world) = World::new().await else {
        return;
    };
    let mut lp = Loop::spawn(&world, true).await;
    world.listener_pid(None).await;
    let (seq, first) = lp.open_replay().await;
    assert!(first.is_empty(), "the step has no rows yet: {first:?}");
    let mut got: BTreeMap<i32, usize> = BTreeMap::new();

    let mut samples = Vec::new();
    for n in 0..SAMPLES {
        world.append(&[n]).await;
        let sent = Instant::now();
        loop {
            let (rows, live) = lp
                .wait_for("a tail", AT_MOST, |reply| tail_of(reply, seq))
                .await;
            assert!(live, "the step still runs");
            note(&rows, &mut got);
            if got.contains_key(&n) {
                break;
            }
        }
        samples.push(sent.elapsed());
    }
    let p95 = p95(&samples);
    assert!(p95 <= WITHIN, "p95 {p95:?} over {WITHIN:?}: {samples:?}");

    // A reserved gap: B writes three rows, then the one past the gap, then the late one.
    let base = SAMPLES;
    for batch in [
        vec![base, base + 1, base + 2],
        vec![base + 4],
        vec![base + 3],
    ] {
        world.append(&batch).await;
        let last = batch[batch.len() - 1];
        while !got.contains_key(&last) {
            let (rows, live) = lp
                .wait_for("a tail", AT_MOST, |reply| tail_of(reply, seq))
                .await;
            assert!(live, "the step still runs");
            note(&rows, &mut got);
        }
    }
    // One backstop poll and more: the rows past the gap are re-read, never re-sent.
    let settle = Instant::now() + Duration::from_millis(2_500);
    while let Some(reply) = lp.next_by(settle).await {
        if let Some((rows, _)) = tail_of(&reply, seq) {
            note(&rows, &mut got);
        }
    }
    let expected: BTreeMap<i32, usize> = (0..=base + 4).map(|n| (n, 1)).collect();
    assert_eq!(got, expected, "every row arrives exactly once");

    // B settles the step: the follow's last frame, and silence after it.
    assert!(
        world
            .b
            .transition_step(STEP, StepStatus::Running, StepStatus::Done, Utc::now())
            .await
            .expect("B settles its step"),
        "the step moved"
    );
    let (rows, live) = lp
        .wait_for("the last tail", AT_MOST, |reply| tail_of(reply, seq))
        .await;
    assert!(!live, "a done step is no longer followed");
    assert!(rows.is_empty(), "no row is new: {rows:?}");
    let after = Instant::now() + Duration::from_secs(3);
    while let Some(reply) = lp.next_by(after).await {
        assert!(
            reply.origin != CHAT,
            "nothing comes after the follow's last frame: {reply:?}"
        );
    }

    lp.finish().await;
    world.finish().await;
}

// ---------------------------------------------------------------------------------------------
// The backstops
// ---------------------------------------------------------------------------------------------

/// P8's backstop: with no listener, B's append still reaches the replay within five seconds.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_listener_a_replay_follows_by_the_backstop() {
    let Some(world) = World::new().await else {
        return;
    };
    let mut lp = Loop::spawn(&world, false).await;
    let (seq, _) = lp.open_replay().await;

    world.append(&[0]).await;
    let sent = Instant::now();
    loop {
        let (rows, live) = lp
            .wait_for("the backstop's tail", AT_MOST, |reply| tail_of(reply, seq))
            .await;
        assert!(live, "the step still runs");
        if rows.contains(&0) {
            break;
        }
    }
    assert!(sent.elapsed() < AT_MOST, "took {:?}", sent.elapsed());
    let listening: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity \
          WHERE datname = current_database() AND query LIKE 'LISTEN \"htui_hint\"%'",
    )
    .fetch_one(&world.db.pool)
    .await
    .expect("pg_stat_activity reads");
    assert_eq!(listening, 0, "the loop without hints opens no listener");

    lp.finish().await;
    world.finish().await;
}

/// P9: a shell over `Online` with no store loop (so no listener) still draws B's tool call on
/// the item's flow by the fourth refresh, the Runs poll every 4 s.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_listener_the_runs_pane_sees_a_remote_tool_call_by_the_fourth_refresh() {
    let Some(world) = World::new().await else {
        return;
    };
    let root = tempfile::tempdir().expect("a throwaway mirror root");
    let cache = CacheStore::open(root.path(), "follow-pg-pane", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let backend = Backend::Online {
        pg: world.db.store.clone(),
        cache: cache.clone(),
    };
    let runs = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    );
    let mut harness = Harness::over_backend(backend)
        .size(120, 40)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_run_runtime(runs);
    harness.drive_to_end().await;
    let platform = world
        .db
        .store
        .workspaces()
        .await
        .expect("the workspaces read")
        .into_iter()
        .find(|workspace| workspace.slug == "platform")
        .expect("the demo holds Platform");
    harness.app().update(Action::SetScope {
        workspace: platform,
    });
    harness.drive_to_end().await;
    // Platform's Backlog opens on htui `ANA-1`; `FEAT-3` is five rows down.
    for _ in 0..TO_FEAT_3 {
        harness.key("j");
        harness.drive_to_end().await;
    }
    harness.key("l");
    harness.drive_to_end().await;
    harness.key("v");
    harness.drive_to_end().await;
    let chip = "\u{2692} read\u{d7}1";
    let before = harness.render();
    assert!(
        before.contains("\u{256d}\u{2500} FEAT-3 ")
            && before.contains("prd")
            && !before.contains(chip),
        "FEAT-3's flow, no chip yet:\n{before}"
    );

    world.append(&[0]).await;
    for tick in 1..=16 {
        harness.app().update(Action::Tick);
        harness.drive().await;
        if tick == 12 {
            let third = harness.render();
            assert!(
                !third.contains(chip),
                "nothing re-reads the runs before the fourth refresh:\n{third}"
            );
        }
    }
    harness.drive_to_end().await;
    let after = harness.render();
    assert!(
        after.contains(chip),
        "the fourth refresh's Runs poll drew B's tool call:\n{after}"
    );

    cache.close().await;
    world.finish().await;
}

// ---------------------------------------------------------------------------------------------
// The lost NOTIFY
// ---------------------------------------------------------------------------------------------

/// The lost-`NOTIFY` risk: B appends while the listener's backend is killed. The listener
/// reconnects, the Runs pane gets a `Hinted` catch-up frame, and the replay's tails hold every
/// row B wrote, in order, with no gap.
#[tokio::test(flavor = "multi_thread")]
async fn a_killed_listener_catches_up() {
    let Some(world) = World::new().await else {
        return;
    };
    let mut lp = Loop::spawn(&world, true).await;
    lp.subscribe().await;
    let pid = world.listener_pid(None).await;
    let (seq, first) = lp.open_replay().await;
    assert!(first.is_empty(), "the step has no rows yet: {first:?}");
    lp.drain().await;

    const ROWS: i32 = 10;
    let mut killed = None;
    for n in 0..ROWS {
        if n == 3 {
            let done: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
                .bind(pid)
                .fetch_one(&world.db.pool)
                .await
                .expect("pg_terminate_backend runs");
            assert!(done, "the listener's backend was terminated");
            killed = Some(Instant::now());
        }
        world.append(&[n]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let killed = killed.expect("the kill ran");
    world.listener_pid(Some(pid)).await;

    let mut rows = Vec::new();
    let mut caught_up = false;
    let deadline = killed + PATIENCE;
    while !(caught_up && rows.len() >= usize::try_from(ROWS).expect("a small count")) {
        let Some(reply) = lp.next_by(deadline).await else {
            panic!("no catch-up within {PATIENCE:?}: hinted {caught_up}, rows {rows:?}");
        };
        if let Some((tail, live)) = tail_of(&reply, seq) {
            assert!(live, "the step still runs");
            rows.extend(tail);
        } else if matches!(&reply.reply, StoreReply::RunStream(frame)
            if frame.item == ITEM && frame.run.is_none() && matches!(frame.kind, FrameKind::Hinted))
        {
            caught_up = true;
        }
    }
    assert_eq!(
        rows,
        (0..ROWS).collect::<Vec<_>>(),
        "every row, once, in order"
    );

    lp.finish().await;
    world.finish().await;
}
