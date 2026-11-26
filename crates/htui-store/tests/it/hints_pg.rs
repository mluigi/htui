//! MOD-43 M2 (plan P1, P2): `0048_run_hints.sql`'s triggers, heard through a `HintListener`.
//!
//! Every case takes a `demo_db()`; with `HTUI_TEST_DATABASE_URL` unset it prints `common::SKIP`
//! and passes. The listener runs over `db.store` on its own connection, and the writes stand in
//! for another box: raw SQL over `db.pool`, or a second `PgStore` registered as the fixture box.
//! Every wait is bounded by a real-time deadline; "no hint" is the absence of one for [`QUIET`].
//! The probe cases (R1a) listen with a [`PROBE`] interval far below the production 30 s, and the
//! one that loses its connection does so through a [`Relay`] that goes quiet without a FIN, or
//! closes it and answers the reconnect only after the probe interval.
#![cfg(feature = "test-support")]

use htui_store::testkit as common;

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use htui_core::fixtures::ids;
use htui_core::model::{EventKind, EventRole, ItemId, RunId, SessionEvent, StepId};
use htui_core::store::{StepFence, StoreError, WriteStore as _};
use htui_store::{Heard, Hint, HintListener, Identity, PgStore, hints};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions as _, PgPool};
use tokio::sync::mpsc;

/// How long a case waits for a hint it expects.
const HEARD_WITHIN: Duration = Duration::from_secs(10);

/// How long a case listens for a hint it expects not to come.
const QUIET: Duration = Duration::from_millis(500);

/// The probe interval of the probe cases: a few probes fit in one [`QUIET`].
const PROBE: Duration = Duration::from_millis(200);

/// The next thing `listener` hears, or a panic after [`HEARD_WITHIN`].
async fn heard(listener: &mut HintListener) -> Heard {
    tokio::time::timeout(HEARD_WITHIN, listener.next())
        .await
        .expect("a hint within the deadline")
        .expect("the listener keeps its connection")
}

/// The next hint, which must be one.
async fn hint(listener: &mut HintListener) -> Hint {
    match heard(listener).await {
        Heard::Hint(hint) => hint,
        other => panic!("expected a hint, heard {other:?}"),
    }
}

/// Nothing is heard for [`QUIET`].
async fn silent(listener: &mut HintListener, what: &str) {
    if let Ok(heard) = tokio::time::timeout(QUIET, listener.next()).await {
        panic!("{what} sends nothing, heard {heard:?}");
    }
}

/// `run`'s item, `None` for a free-standing chat.
async fn item_of(pool: &PgPool, run: RunId) -> Option<ItemId> {
    sqlx::query_scalar::<_, Option<uuid::Uuid>>("SELECT item_id FROM run WHERE id = $1")
        .bind(run.as_uuid())
        .fetch_one(pool)
        .await
        .expect("read the run's item")
        .map(ItemId::from_uuid)
}

/// Runs one statement over `pool`, asserting it touched a row.
async fn exec(pool: &PgPool, sql: &'static str, run: RunId) {
    let done = sqlx::query(sql)
        .bind(run.as_uuid())
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
    assert!(done.rows_affected() > 0, "{sql} touched no row");
}

/// One synthetic event row of `step`.
fn event(step: StepId, seq: i32) -> SessionEvent {
    SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": format!("hinted line {seq}") }),
        raw: None,
        at: Utc::now(),
    }
}

/// A free-standing chat run with no item, beside `like`'s project, box and user.
async fn chat_run(pool: &PgPool, like: RunId) -> RunId {
    let id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO run (project_id, item_id, kind, mode, target_box_id, started_by) \
         SELECT project_id, NULL, 'chat', 'manual', target_box_id, started_by \
           FROM run WHERE id = $1 RETURNING id",
    )
    .bind(like.as_uuid())
    .fetch_one(pool)
    .await
    .expect("insert a free-standing chat run");
    RunId::from_uuid(id)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorder_batch_is_one_hint_per_step() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = ids::RUN_3;
    let (a, b) = (ids::STEP_R3_RESEARCH_A, ids::STEP_R3_RESEARCH_B);
    let item = item_of(&db.pool, run).await;
    assert!(item.is_some(), "the fan-out run has an item");
    let box_b = common::fixture_box_store(&db.url).await;
    let mut listener = HintListener::connect(&db.store, hints::HINT_PROBE)
        .await
        .expect("listen");

    let batch = [event(a, 900), event(b, 900), event(a, 901), event(b, 901)];
    let written = box_b
        .append_events(StepFence::Unleased, &batch)
        .await
        .expect("the batch lands");
    assert_eq!(written, 4);
    let mut both = vec![hint(&mut listener).await, hint(&mut listener).await];
    both.sort_by_key(|hint| match hint {
        Hint::Events { step, .. } => Some(*step),
        Hint::Rows { .. } => None,
    });
    let mut expected = vec![
        Hint::Events { item, run, step: a },
        Hint::Events { item, run, step: b },
    ];
    expected.sort_by_key(|hint| match hint {
        Hint::Events { step, .. } => Some(*step),
        Hint::Rows { .. } => None,
    });
    assert_eq!(
        both, expected,
        "one hint per step the statement inserted rows for"
    );
    silent(&mut listener, "a batch already heard").await;

    let replayed = box_b
        .append_events(StepFence::Unleased, &batch)
        .await
        .expect("a replay answers");
    assert_eq!(replayed, 0, "every row of the replay conflicts");
    silent(&mut listener, "a fully conflicting replay").await;

    box_b.close().await;
    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fenced_batch_sends_nothing() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (owner, other) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    sqlx::query("UPDATE run SET lease_owner = $2 WHERE id = $1")
        .bind(ids::RUN_3.as_uuid())
        .bind(owner)
        .execute(&db.pool)
        .await
        .expect("lease the run");
    let mut listener = HintListener::connect(&db.store, hints::HINT_PROBE)
        .await
        .expect("listen");

    let answer = db
        .store
        .append_events(
            StepFence::Lease(other),
            &[event(ids::STEP_R3_RESEARCH_A, 900)],
        )
        .await;
    assert!(
        matches!(answer, Err(StoreError::Fenced { .. })),
        "another owner's batch is fenced, got {answer:?}"
    );
    silent(&mut listener, "a fenced batch").await;

    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_row_table_hints_its_run() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    let run = ids::RUN_3;
    let item = item_of(pool, run).await;
    assert!(item.is_some(), "the fan-out run has an item");
    exec(
        pool,
        "INSERT INTO step_permission (id, run_id, run_step_id, session, request_id, options, owner) \
         SELECT gen_random_uuid(), r.id, s.id, gen_random_uuid(), 'req', '[]'::jsonb, \
                gen_random_uuid() \
           FROM run r JOIN run_step s ON s.run_id = r.id WHERE r.id = $1 LIMIT 1",
        run,
    )
    .await;
    exec(
        pool,
        "INSERT INTO run_command (id, run_id, kind, issued_by, issued_box) \
         SELECT gen_random_uuid(), id, 'cancel', started_by, target_box_id FROM run WHERE id = $1",
        run,
    )
    .await;
    exec(
        pool,
        "INSERT INTO follow_up_window (run_step_id, run_id, session, owner) \
         SELECT s.id, r.id, gen_random_uuid(), gen_random_uuid() \
           FROM run r JOIN run_step s ON s.run_id = r.id WHERE r.id = $1 LIMIT 1",
        run,
    )
    .await;
    exec(
        pool,
        "INSERT INTO repo (project_id, name, is_primary) \
         SELECT project_id, 'hinted', \
                NOT EXISTS (SELECT 1 FROM repo r WHERE r.project_id = run.project_id AND r.is_primary) \
           FROM run WHERE id = $1",
        run,
    )
    .await;
    exec(
        pool,
        "INSERT INTO run_collect (run_id, repo_id, target_dir, run_branch, base, local_branch) \
         SELECT r.id, p.id, '/tmp/hinted', 'htui/hinted', repeat('a', 40), 'hinted' \
           FROM run r JOIN repo p ON p.project_id = r.project_id WHERE r.id = $1 LIMIT 1",
        run,
    )
    .await;
    exec(
        pool,
        "INSERT INTO integration (run_id, repo_id, project_id, mode, remote, target_branch) \
         SELECT r.id, p.id, r.project_id, 'push', 'origin', 'main' \
           FROM run r JOIN repo p ON p.project_id = r.project_id WHERE r.id = $1 LIMIT 1",
        run,
    )
    .await;
    exec(
        pool,
        "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position, \
                               body, digest) \
         SELECT gen_random_uuid(), r.id, 900, s.id, 'parts', 0, '{}'::jsonb, 'hinted' \
           FROM run r JOIN run_step s ON s.run_id = r.id WHERE r.id = $1 LIMIT 1",
        run,
    )
    .await;
    let chat = chat_run(pool, run).await;
    let mut listener = HintListener::connect(&db.store, hints::HINT_PROBE)
        .await
        .expect("listen");

    for sql in [
        "UPDATE run SET failure = failure WHERE id = $1",
        "UPDATE run_step SET gate_note = gate_note WHERE run_id = $1",
        "UPDATE step_permission SET summary = 'moved' WHERE run_id = $1",
        "UPDATE run_command SET status = 'refused', resolved_at = now() WHERE run_id = $1",
        "UPDATE follow_up_window SET closed_at = now() WHERE run_id = $1",
        "UPDATE run_collect SET target_dir = target_dir WHERE run_id = $1",
        "UPDATE integration SET remote = remote WHERE run_id = $1",
        "UPDATE run_plan SET digest = digest WHERE run_id = $1",
    ] {
        exec(pool, sql, run).await;
        assert_eq!(hint(&mut listener).await, Hint::Rows { item, run }, "{sql}");
        silent(&mut listener, sql).await;
    }

    exec(pool, "UPDATE run SET failure = 'x' WHERE id = $1", chat).await;
    assert_eq!(
        hint(&mut listener).await,
        Hint::Rows {
            item: None,
            run: chat
        },
        "a chat run with no item"
    );
    exec(
        pool,
        "INSERT INTO run_step (run_id, position, phase_name) VALUES ($1, 0, 'chat')",
        chat,
    )
    .await;
    assert_eq!(
        hint(&mut listener).await,
        Hint::Rows {
            item: None,
            run: chat
        },
        "a row of a chat run with no item, looked up through run"
    );

    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_updates_of_one_run_in_one_transaction_are_one_hint() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = ids::RUN_3;
    let item = item_of(&db.pool, run).await;
    let mut listener = HintListener::connect(&db.store, hints::HINT_PROBE)
        .await
        .expect("listen");

    let mut tx = db.pool.begin().await.expect("begin");
    for sql in [
        "UPDATE run SET failure = 'one' WHERE id = $1",
        "UPDATE run SET failure = 'two' WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(run.as_uuid())
            .execute(&mut *tx)
            .await
            .expect(sql);
    }
    silent(&mut listener, "an uncommitted transaction").await;
    tx.commit().await.expect("commit");

    assert_eq!(hint(&mut listener).await, Hint::Rows { item, run });
    silent(&mut listener, "the second update of the same run").await;

    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_killed_listener_reports_listening_again() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = ids::RUN_3;
    let item = item_of(&db.pool, run).await;
    let mut listener = HintListener::connect(&db.store, hints::HINT_PROBE)
        .await
        .expect("listen");

    let killed: Vec<bool> = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
          WHERE datname = current_database() AND pid <> pg_backend_pid() \
            AND query LIKE 'LISTEN \"htui_hint\"%'",
    )
    .fetch_all(&db.pool)
    .await
    .expect("terminate the listener's backend");
    assert_eq!(killed, vec![true], "exactly the listener's backend");

    assert_eq!(
        heard(&mut listener).await,
        Heard::Listening,
        "the lost connection is re-established and says so"
    );
    exec(
        &db.pool,
        "UPDATE run SET failure = 'later' WHERE id = $1",
        run,
    )
    .await;
    assert_eq!(hint(&mut listener).await, Hint::Rows { item, run });

    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listener_holds_no_pool_connection() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let before = db.store.pool().size();
    let mut listener = HintListener::connect(&db.store, hints::HINT_PROBE)
        .await
        .expect("listen");
    assert_eq!(db.store.pool().size(), before, "connect takes no pool slot");

    exec(
        &db.pool,
        "UPDATE run SET failure = 'x' WHERE id = $1",
        ids::RUN_3,
    )
    .await;
    assert!(matches!(hint(&mut listener).await, Hint::Rows { .. }));
    assert!(
        db.store.pool().size() <= before.max(1),
        "hearing takes no pool slot either; the write took at most one"
    );

    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn listen_sends_listening_first_and_ends_with_its_channel() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = ids::RUN_3;
    let item = item_of(&db.pool, run).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(hints::listen(db.store.clone(), tx, hints::HINT_PROBE));

    let first = tokio::time::timeout(HEARD_WITHIN, rx.recv()).await;
    assert_eq!(first, Ok(Some(Heard::Listening)), "Listening comes first");
    exec(&db.pool, "UPDATE run SET failure = 'x' WHERE id = $1", run).await;
    let next = tokio::time::timeout(HEARD_WITHIN, rx.recv()).await;
    assert_eq!(next, Ok(Some(Heard::Hint(Hint::Rows { item, run }))));

    drop(rx);
    tokio::time::timeout(HEARD_WITHIN, task)
        .await
        .expect("the task ends once its channel is closed")
        .expect("the task does not panic");

    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_listener_probes_and_keeps_its_connection() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let run = ids::RUN_3;
    let item = item_of(&db.pool, run).await;
    let mut listener = HintListener::connect(&db.store, PROBE)
        .await
        .expect("listen");

    silent(&mut listener, "a healthy connection's probes").await;
    let probed: Vec<String> = sqlx::query_scalar(
        "SELECT query FROM pg_stat_activity \
          WHERE datname = current_database() AND pid <> pg_backend_pid() \
            AND query IN ('SELECT 1', 'LISTEN \"htui_hint\"')",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read pg_stat_activity");
    assert_eq!(
        probed,
        vec!["SELECT 1".to_owned()],
        "the listener's backend last ran the probe"
    );

    exec(&db.pool, "UPDATE run SET failure = 'x' WHERE id = $1", run).await;
    assert_eq!(
        hint(&mut listener).await,
        Hint::Rows { item, run },
        "a probed connection still hears"
    );

    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_gone_quiet_is_probed_lost_and_listened_again() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let upstream = PgConnectOptions::from_str(&db.url).expect("the test DSN parses");
    if upstream.get_socket().is_some() {
        println!("skipped: the test DSN is a Unix socket, which the relay cannot carry");
        db.drop_db().await;
        return;
    }
    let relay = Relay::start(upstream.get_host().to_owned(), upstream.get_port());
    let relayed = upstream.host("127.0.0.1").port(relay.port).to_url_lossy();
    let identity = Identity {
        box_id: ids::BOX,
        hostname: "DESKTOP-HTUI".to_owned(),
    };
    let store = PgStore::lazy(relayed.as_str(), &identity, htui_store::pg::CONNECT_TIMEOUT)
        .expect("a store over the relay");
    let run = ids::RUN_3;
    let item = item_of(&db.pool, run).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(hints::listen(store, tx, PROBE));
    let mut next = async || {
        tokio::time::timeout(HEARD_WITHIN, rx.recv())
            .await
            .expect("heard within the deadline")
            .expect("the task keeps its channel")
    };

    assert_eq!(next().await, Heard::Listening, "listening over the relay");
    exec(&db.pool, "UPDATE run SET failure = 'x' WHERE id = $1", run).await;
    assert_eq!(next().await, Heard::Hint(Hint::Rows { item, run }));

    relay.go_quiet();
    let lost = next().await;
    assert!(
        matches!(lost, Heard::Lost(_)),
        "a probe with no answer loses the connection, heard {lost:?}"
    );
    assert_eq!(
        next().await,
        Heard::Listening,
        "a new connection through the relay listens again, so the hearer catches up"
    );
    exec(&db.pool, "UPDATE run SET failure = 'y' WHERE id = $1", run).await;
    assert_eq!(next().await, Heard::Hint(Hint::Rows { item, run }));

    drop(rx);
    tokio::time::timeout(HEARD_WITHIN, task)
        .await
        .expect("the task ends once its channel is closed")
        .expect("the task does not panic");
    drop(relay);
    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_connection_reconnected_past_the_probe_says_listening() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let upstream = PgConnectOptions::from_str(&db.url).expect("the test DSN parses");
    if upstream.get_socket().is_some() {
        println!("skipped: the test DSN is a Unix socket, which the relay cannot carry");
        db.drop_db().await;
        return;
    }
    let relay = Relay::start(upstream.get_host().to_owned(), upstream.get_port());
    let relayed = upstream.host("127.0.0.1").port(relay.port).to_url_lossy();
    let identity = Identity {
        box_id: ids::BOX,
        hostname: "DESKTOP-HTUI".to_owned(),
    };
    let store = PgStore::lazy(relayed.as_str(), &identity, htui_store::pg::CONNECT_TIMEOUT)
        .expect("a store over the relay");
    let run = ids::RUN_3;
    let item = item_of(&db.pool, run).await;
    // The reconnect is answered 1.5 s after the close, past this 1 s probe interval but within
    // one probe's own time after it: a reconnect cut short by the probe interval and finished by
    // the probe would be silent.
    let mut listener = HintListener::connect(&store, Duration::from_secs(1))
        .await
        .expect("listen over the relay");
    exec(&db.pool, "UPDATE run SET failure = 'x' WHERE id = $1", run).await;
    assert_eq!(hint(&mut listener).await, Hint::Rows { item, run });

    let (first, ()) = tokio::join!(heard(&mut listener), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        relay.close_and_hold(Duration::from_millis(1500));
        tokio::time::sleep(Duration::from_millis(2500)).await;
        exec(&db.pool, "UPDATE run SET failure = 'y' WHERE id = $1", run).await;
    });
    assert_eq!(
        first,
        Heard::Listening,
        "a closed connection, however slow its reconnect, says so before the next hint"
    );
    assert_eq!(hint(&mut listener).await, Hint::Rows { item, run });

    drop(listener);
    drop(relay);
    db.drop_db().await;
}

/// A TCP relay to Postgres that can go quiet the way a dropped NAT mapping or a sleeping laptop
/// does: after [`Relay::go_quiet`] the connections it carries forward no byte in either
/// direction, and it sends no FIN or RST and keeps their sockets open. A connection made after
/// that is relayed as before. After [`Relay::close_and_hold`] they close (a FIN each way) and a new
/// connection is relayed only once the hold has passed. Dropping it shuts every socket.
struct Relay {
    port: u16,
    links: Arc<Mutex<Vec<Link>>>,
    stop: Arc<AtomicBool>,
    hold: Arc<Mutex<Option<Instant>>>,
}

/// One relayed connection: its two sockets and whether it went quiet.
struct Link {
    quiet: Arc<AtomicBool>,
    sockets: [TcpStream; 2],
}

impl Relay {
    /// Listens on a free loopback port and relays each connection to `host:port`.
    fn start(host: String, port: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the relay");
        let relay = Self {
            port: listener.local_addr().expect("the relay's address").port(),
            links: Arc::default(),
            stop: Arc::default(),
            hold: Arc::default(),
        };
        let (links, stop) = (Arc::clone(&relay.links), Arc::clone(&relay.stop));
        let hold = Arc::clone(&relay.hold);
        std::thread::spawn(move || {
            for client in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(client) = client else { continue };
                let until = *hold.lock().unwrap();
                if let Some(until) = until {
                    std::thread::sleep(until.saturating_duration_since(Instant::now()));
                }
                let Ok(server) = TcpStream::connect((host.as_str(), port)) else {
                    continue;
                };
                let quiet = Arc::new(AtomicBool::new(false));
                for (from, to) in [(&client, &server), (&server, &client)] {
                    let (from, to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                    let quiet = Arc::clone(&quiet);
                    std::thread::spawn(move || pump(from, to, &quiet));
                }
                links.lock().unwrap().push(Link {
                    quiet,
                    sockets: [client, server],
                });
            }
        });
        relay
    }

    /// Every connection carried so far forwards nothing more, and closes nothing.
    fn go_quiet(&self) {
        for link in self.links.lock().unwrap().iter() {
            link.quiet.store(true, Ordering::SeqCst);
        }
    }

    /// Every connection carried so far closes both ways, and a connection made in the next
    /// `hold` reaches Postgres only once it has passed.
    fn close_and_hold(&self, hold: Duration) {
        *self.hold.lock().unwrap() = Some(Instant::now() + hold);
        for link in self.links.lock().unwrap().iter() {
            for socket in &link.sockets {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        for link in self.links.lock().unwrap().iter() {
            for socket in &link.sockets {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

/// Copies `from` to `to` until either ends; once `quiet`, swallows what it reads and passes no
/// end on.
fn pump(mut from: TcpStream, mut to: TcpStream, quiet: &AtomicBool) {
    let mut buf = [0u8; 8192];
    loop {
        let read = match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        if quiet.load(Ordering::SeqCst) {
            continue;
        }
        if to.write_all(&buf[..read]).is_err() {
            break;
        }
    }
    if !quiet.load(Ordering::SeqCst) {
        let _ = to.shutdown(Shutdown::Write);
    }
}
