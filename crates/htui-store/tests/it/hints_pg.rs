//! MOD-43 M2 (plan P1, P2): `0047_run_hints.sql`'s triggers, heard through a `HintListener`.
//!
//! Every case takes a `demo_db()`; with `HTUI_TEST_DATABASE_URL` unset it prints `common::SKIP`
//! and passes. The listener runs over `db.store` on its own connection, and the writes stand in
//! for another box: raw SQL over `db.pool`, or a second `PgStore` registered as the fixture box.
//! Every wait is bounded by a real-time deadline; "no hint" is the absence of one for [`QUIET`].
#![cfg(feature = "test-support")]

use htui_store::testkit as common;

use std::time::Duration;

use chrono::Utc;
use htui_core::fixtures::ids;
use htui_core::model::{EventKind, EventRole, ItemId, RunId, SessionEvent, StepId};
use htui_core::store::{StepFence, StoreError, WriteStore as _};
use htui_store::{Heard, Hint, HintListener, hints};
use sqlx::PgPool;
use tokio::sync::mpsc;

/// How long a case waits for a hint it expects.
const HEARD_WITHIN: Duration = Duration::from_secs(10);

/// How long a case listens for a hint it expects not to come.
const QUIET: Duration = Duration::from_millis(500);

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
    let mut listener = HintListener::connect(&db.store).await.expect("listen");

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
    let mut listener = HintListener::connect(&db.store).await.expect("listen");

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
    let chat = chat_run(pool, run).await;
    let mut listener = HintListener::connect(&db.store).await.expect("listen");

    for sql in [
        "UPDATE run SET failure = failure WHERE id = $1",
        "UPDATE run_step SET gate_note = gate_note WHERE run_id = $1",
        "UPDATE step_permission SET summary = 'moved' WHERE run_id = $1",
        "UPDATE run_command SET status = 'refused', resolved_at = now() WHERE run_id = $1",
        "UPDATE follow_up_window SET closed_at = now() WHERE run_id = $1",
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
    let mut listener = HintListener::connect(&db.store).await.expect("listen");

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
    let mut listener = HintListener::connect(&db.store).await.expect("listen");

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
    let mut listener = HintListener::connect(&db.store).await.expect("listen");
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
    let task = tokio::spawn(hints::listen(db.store.clone(), tx));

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
