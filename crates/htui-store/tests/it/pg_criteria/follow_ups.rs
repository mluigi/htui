//! The `follow_ups` topic of `pg_criteria`.

use super::*;

/// MOD-70 B-16: waits until a backend of this database is blocked on a lock `holder_pid` holds,
/// then asserts the spawned store call has not answered.
async fn wait_until_blocked_on<T>(
    db: &common::TestDb,
    holder_pid: i32,
    handle: &tokio::task::JoinHandle<T>,
) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder_pid)
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the store call never waited on the held window row"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // A little longer, as the blueprint's 300 ms timeout: still blocked, still unanswered.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !handle.is_finished(),
        "the store call answered while the window row was held"
    );
}

/// MOD-70 D3, D4, I-1, PRD metric 3: B queues a follow-up for a step A walks; only A reads and
/// applies it, the applied row keeps no text, and B wrote no `session_event`.
#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_from_another_box_is_applied_by_the_executor() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (_run, step, a, session) = follow_up_window(&db).await;
    let events_before = common::count(&db.pool, "session_event").await;

    let new = follow_up_from(&b, step, "use the smaller fixture");
    let id = new.id;
    assert_eq!(
        b.request_follow_up(new)
            .await
            .expect("B's enqueue is answered"),
        FollowUpRequest::Queued(id),
        "B queues the follow-up"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, session)
            .await
            .expect("A's read is answered"),
        Some(QueuedFollowUp {
            id,
            text: "use the smaller fixture".to_owned(),
        }),
        "A reads B's text at its turn end"
    );
    assert_eq!(
        db.store
            .settle_follow_up(id, a, FollowUpSettle::Applied)
            .await
            .expect("A's settle is answered"),
        SettleOutcome::Settled,
        "A claims the follow-up"
    );

    let (cleared, issued_box): (bool, uuid::Uuid) =
        sqlx::query_as("SELECT text IS NULL, issued_box FROM run_command WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the row");
    assert!(cleared, "I-5: an applied follow-up keeps no text");
    assert_eq!(issued_box, b.this_box().as_uuid(), "the issuing box is B");
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_command \
          WHERE kind = 'follow_up' AND text IS NOT NULL AND status <> 'pending'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("count resolved rows holding text");
    assert_eq!(leaked, 0, "PRD metric 3: no resolved follow-up holds text");
    assert_eq!(
        common::count(&db.pool, "session_event").await,
        events_before,
        "I-1: the enqueueing box wrote no session_event"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 B-6, B-15, B-16, enqueue first: an enqueue that holds the window row `FOR SHARE` and
/// commits while the close waits is refused by the close's second statement, which reads a fresh
/// `READ COMMITTED` snapshot. One CTE would answer 0 and leave the row pending.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_waits_for_an_enqueue_holding_the_window_and_refuses_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, _a, session) = follow_up_window(&db).await;

    let mut holder = db.pool.begin().await.expect("begin the enqueue");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM follow_up_window WHERE run_step_id = $1 FOR SHARE")
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the enqueue share-locks the window row");
    let id = RunCommandId::new();
    sqlx::query(
        "INSERT INTO run_command (id, run_id, kind, run_step_id, text, issued_by, issued_box) \
         VALUES ($1, $2, 'follow_up', $3, 'by hand', $4, $5)",
    )
    .bind(id.as_uuid())
    .bind(run.as_uuid())
    .bind(step.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(ids::BOX.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the enqueue inserts its pending row");

    let store = db.store.clone();
    let close = tokio::spawn(async move {
        store
            .close_follow_ups(step, session, FOLLOW_UP_SESSION_ENDED)
            .await
    });
    wait_until_blocked_on(&db, holder_pid, &close).await;
    holder.commit().await.expect("the enqueue commits");

    let refused = tokio::time::timeout(std::time::Duration::from_secs(10), close)
        .await
        .expect("the close lands once the window row is free")
        .expect("the close task must not panic")
        .expect("the close is answered");
    assert_eq!(refused, 1, "the close refuses the enqueue it waited for");
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            true
        )],
        "the row is refused with the session-ended sentence and its text is gone"
    );

    db.drop_db().await;
}

/// MOD-70 D3, B-16, close first: an enqueue that arrives while a close holds the window row waits
/// on its `FOR SHARE OF w`, then reads the window closed and is refused `SessionEnded`. Without the
/// lock it would be `Queued` at once into a window nobody reads.
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_behind_a_close_reads_the_window_closed() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (_run, step, _a, _session) = follow_up_window(&db).await;

    let mut holder = db.pool.begin().await.expect("begin the close");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    let closed = sqlx::query(
        "UPDATE follow_up_window SET closed_at = clock_timestamp() WHERE run_step_id = $1",
    )
    .bind(step.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the close updates the window row")
    .rows_affected();
    assert_eq!(closed, 1, "the window row is held");

    let new = follow_up_from(&b, step, "one more thing");
    let enqueuer = b.clone();
    let enqueue = tokio::spawn(async move { enqueuer.request_follow_up(new).await });
    wait_until_blocked_on(&db, holder_pid, &enqueue).await;
    holder.commit().await.expect("the close commits");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), enqueue)
        .await
        .expect("the enqueue lands once the window row is free")
        .expect("the enqueue task must not panic")
        .expect("the enqueue is answered");
    assert_eq!(
        answer,
        FollowUpRequest::Refused(FollowUpRefusal::SessionEnded),
        "the enqueue reads the committed close"
    );
    assert!(
        follow_up_rows_of(&db.pool, step).await.is_empty(),
        "a refusal writes nothing"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 review M-2 (F-18): the race of [`a_close_waits_for_an_enqueue_holding_the_window_and_refuses_it`]
/// on a database whose `default_transaction_isolation` is `repeatable read`. The closes pin
/// `READ COMMITTED` themselves: an inherited `REPEATABLE READ` would give the second statement the
/// first's snapshot, taken before the enqueue committed, and leave the row pending with its text.
/// `dropped` races [`close_dropped_follow_ups`](htui_core::store::WriteStore::close_dropped_follow_ups)
/// instead of `close_follow_ups`.
async fn a_close_under_a_repeatable_read_default_refuses_a_racing_enqueue(dropped: bool) {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, a, session) = follow_up_window(&db).await;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "ALTER DATABASE \"{}\" SET default_transaction_isolation = 'repeatable read'",
        db.name
    )))
    .execute(&db.pool)
    .await
    .expect("set the database's default isolation");
    // A store connected after the ALTER: every connection of its pool starts at the new default.
    let (closer, _root) = second_box(&db).await;
    let default: String = sqlx::query_scalar("SHOW default_transaction_isolation")
        .fetch_one(closer.pool())
        .await
        .expect("read the closer's default isolation");
    assert_eq!(
        default, "repeatable read",
        "the closer inherits the default"
    );

    let mut holder = db.pool.begin().await.expect("begin the enqueue");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    sqlx::query("SELECT 1 FROM follow_up_window WHERE run_step_id = $1 FOR SHARE")
        .bind(step.as_uuid())
        .fetch_one(&mut *holder)
        .await
        .expect("the enqueue share-locks the window row");
    sqlx::query(
        "INSERT INTO run_command (id, run_id, kind, run_step_id, text, issued_by, issued_box) \
         VALUES ($1, $2, 'follow_up', $3, 'by hand', $4, $5)",
    )
    .bind(RunCommandId::new().as_uuid())
    .bind(run.as_uuid())
    .bind(step.as_uuid())
    .bind(ids::USER.as_uuid())
    .bind(ids::BOX.as_uuid())
    .execute(&mut *holder)
    .await
    .expect("the enqueue inserts its pending row");

    let store = closer.clone();
    let close = tokio::spawn(async move {
        if dropped {
            store
                .close_dropped_follow_ups(run, a, FOLLOW_UP_SESSION_ENDED)
                .await
        } else {
            store
                .close_follow_ups(step, session, FOLLOW_UP_SESSION_ENDED)
                .await
        }
    });
    wait_until_blocked_on(&db, holder_pid, &close).await;
    holder.commit().await.expect("the enqueue commits");

    let refused = tokio::time::timeout(std::time::Duration::from_secs(10), close)
        .await
        .expect("the close lands once the window row is free")
        .expect("the close task must not panic")
        .expect("the close is answered");
    assert_eq!(
        refused, 1,
        "the close reads committed rows whatever the database's default isolation"
    );
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await,
        vec![(
            "refused".to_owned(),
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            true
        )],
        "the row is refused and its text is gone"
    );

    closer.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 review M-2: `close_follow_ups` under a `repeatable read` default.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_under_a_repeatable_read_default_still_refuses_a_racing_enqueue() {
    a_close_under_a_repeatable_read_default_refuses_a_racing_enqueue(false).await;
}

/// MOD-70 review M-2: `close_dropped_follow_ups` under a `repeatable read` default.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_close_under_a_repeatable_read_default_still_refuses_a_racing_enqueue() {
    a_close_under_a_repeatable_read_default_refuses_a_racing_enqueue(true).await;
}

/// MOD-70 review L-3, open first: an enqueue that arrives while a re-open holds the window row
/// (its upsert's row lock, as `open_follow_ups` takes it) **over a window still open** waits on
/// its `FOR SHARE OF w`, then re-checks the committed row: open, under the lease owner, so the
/// follow-up is admitted to the **new** window. The open's own refusal ran before the insert and
/// does not touch it; the new session reads it at its next turn end, the old one never does. A
/// re-open over a window already closed does not make the enqueue wait:
/// [`an_enqueue_during_a_reopen_of_a_closed_window_is_refused_session_ended`].
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_behind_a_reopen_is_admitted_to_the_new_window() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (run, step, a, old) = follow_up_window(&db).await;
    let new_session = RelaySessionId::new();

    let mut holder = db.pool.begin().await.expect("begin the open");
    let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .expect("read the holder's pid");
    let upserted = sqlx::query(
        "INSERT INTO follow_up_window (run_step_id, run_id, session, owner) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (run_step_id) DO UPDATE \
            SET session = EXCLUDED.session, owner = EXCLUDED.owner, \
                opened_at = clock_timestamp(), closed_at = NULL",
    )
    .bind(step.as_uuid())
    .bind(run.as_uuid())
    .bind(new_session.as_uuid())
    .bind(a)
    .execute(&mut *holder)
    .await
    .expect("the open upserts the window row")
    .rows_affected();
    assert_eq!(upserted, 1, "the window row is held");

    let new = follow_up_from(&b, step, "after the re-open");
    let id = new.id;
    let enqueuer = b.clone();
    let enqueue = tokio::spawn(async move { enqueuer.request_follow_up(new).await });
    wait_until_blocked_on(&db, holder_pid, &enqueue).await;
    holder.commit().await.expect("the open commits");

    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), enqueue)
        .await
        .expect("the enqueue lands once the window row is free")
        .expect("the enqueue task must not panic")
        .expect("the enqueue is answered");
    assert_eq!(
        answer,
        FollowUpRequest::Queued(id),
        "the enqueue re-checks the committed, open window and is admitted to it"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, old)
            .await
            .expect("the old session's read is answered"),
        None,
        "the superseded session never reads it"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, new_session)
            .await
            .expect("the new session's read is answered"),
        Some(QueuedFollowUp {
            id,
            text: "after the re-open".to_owned(),
        }),
        "the new session reads it at its next turn end"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 review R2 P-3, closed first: the old window is closed (its session ended) when a
/// re-open holds the window row. The enqueue's `INSERT .. SELECT` reads the committed version,
/// which `w.closed_at IS NULL` filters out before `FOR SHARE OF w` would lock it, so it does
/// **not** wait on the upsert: it inserts nothing, its re-read sees the committed closed window,
/// and it is refused `SessionEnded` while the re-open is still uncommitted. Nothing is written;
/// once the re-open commits, the same text is admitted to the new window.
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_during_a_reopen_of_a_closed_window_is_refused_session_ended() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (run, step, a, old) = follow_up_window(&db).await;
    let new_session = RelaySessionId::new();
    assert_eq!(
        db.store
            .close_follow_ups(step, old, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("the old session's close is answered"),
        0,
        "the old window closes over nothing"
    );

    let mut holder = db.pool.begin().await.expect("begin the open");
    let upserted = sqlx::query(
        "INSERT INTO follow_up_window (run_step_id, run_id, session, owner) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (run_step_id) DO UPDATE \
            SET session = EXCLUDED.session, owner = EXCLUDED.owner, \
                opened_at = clock_timestamp(), closed_at = NULL",
    )
    .bind(step.as_uuid())
    .bind(run.as_uuid())
    .bind(new_session.as_uuid())
    .bind(a)
    .execute(&mut *holder)
    .await
    .expect("the open upserts the window row")
    .rows_affected();
    assert_eq!(upserted, 1, "the window row is held");

    let during = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        b.request_follow_up(follow_up_from(&b, step, "during the re-open")),
    )
    .await
    .expect("the enqueue does not wait on the held window row")
    .expect("the enqueue is answered");
    assert_eq!(
        during,
        FollowUpRequest::Refused(FollowUpRefusal::SessionEnded),
        "the enqueue reads the committed, closed window"
    );
    assert!(
        follow_up_rows_of(&db.pool, step).await.is_empty(),
        "the refused enqueue wrote nothing"
    );

    holder.commit().await.expect("the open commits");
    let after = follow_up_from(&b, step, "during the re-open");
    let id = after.id;
    assert_eq!(
        b.request_follow_up(after)
            .await
            .expect("the retry is answered"),
        FollowUpRequest::Queued(id),
        "once the re-open commits, the retry is admitted to the new window"
    );
    assert_eq!(
        db.store
            .next_follow_up(step, new_session)
            .await
            .expect("the new session's read is answered"),
        Some(QueuedFollowUp {
            id,
            text: "during the re-open".to_owned(),
        }),
        "the new session reads it at its next turn end"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 D3 step 7, B-4: a lapsed lease, and then a lease taken by another owner while the
/// window is still the dead walk's, both refuse an enqueue `ExecutorGone`.
#[tokio::test(flavor = "multi_thread")]
async fn an_enqueue_without_a_live_executor_is_refused_executor_gone() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (run, step, a, _session) = follow_up_window(&db).await;

    assert!(
        db.store
            .refresh_lease(run, a, TimeDelta::zero())
            .await
            .expect("the refresh is answered"),
        "A's lease lapses"
    );
    assert_eq!(
        b.request_follow_up(follow_up_from(&b, step, "still there?"))
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Refused(FollowUpRefusal::ExecutorGone),
        "a lapsed lease takes no follow-up"
    );

    let x = uuid::Uuid::now_v7();
    assert!(
        db.store
            .take_lease(run, ids::BOX, x, TimeDelta::minutes(5))
            .await
            .expect("the take is answered"),
        "X takes the lapsed run"
    );
    assert_eq!(
        b.request_follow_up(follow_up_from(&b, step, "still there?"))
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Refused(FollowUpRefusal::ExecutorGone),
        "B-4: a live lease under another owner than the window's takes no follow-up"
    );
    assert!(
        follow_up_rows_of(&db.pool, step).await.is_empty(),
        "a refusal writes nothing"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// The SQLSTATE `sql` fails with on `pool`, bound to `binds` in order.
async fn sqlstate_of(pool: &PgPool, sql: &'static str, binds: &[uuid::Uuid]) -> Option<String> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.execute(pool).await.err().and_then(|err| {
        err.as_database_error()
            .and_then(|e| e.code())
            .map(Into::into)
    })
}

/// MOD-70 D1, I-5: `chk_run_command_follow_up` keeps a follow-up's text exactly while it is
/// pending, demands its step, and refuses text on a cancel; `resolve_command` still resolves a
/// cancel.
#[tokio::test(flavor = "multi_thread")]
async fn the_check_keeps_text_only_while_pending() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, step, _a, _session) = follow_up_window(&db).await;
    let new = follow_up_from(&db.store, step, "keep it short");
    let id = new.id;
    assert_eq!(
        db.store.request_follow_up(new).await.expect("enqueue"),
        FollowUpRequest::Queued(id)
    );
    let user = ids::USER.as_uuid();
    let box_id = ids::BOX.as_uuid();

    assert_eq!(
        sqlstate_of(
            &db.pool,
            "UPDATE run_command SET status = 'applied', resolved_at = clock_timestamp() \
              WHERE id = $1",
            &[id.as_uuid()],
        )
        .await
        .as_deref(),
        Some("23514"),
        "a resolved follow-up cannot keep its text"
    );
    assert_eq!(
        sqlstate_of(
            &db.pool,
            "INSERT INTO run_command (id, run_id, kind, text, issued_by, issued_box) \
             VALUES ($1, $2, 'follow_up', 'no step', $3, $4)",
            &[uuid::Uuid::now_v7(), run.as_uuid(), user, box_id],
        )
        .await
        .as_deref(),
        Some("23514"),
        "a follow-up names its step"
    );
    assert_eq!(
        sqlstate_of(
            &db.pool,
            "INSERT INTO run_command (id, run_id, kind, text, issued_by, issued_box) \
             VALUES ($1, $2, 'cancel', 'why', $3, $4)",
            &[uuid::Uuid::now_v7(), run.as_uuid(), user, box_id],
        )
        .await
        .as_deref(),
        Some("23514"),
        "a cancel carries no text"
    );

    let CancelRequest::Inserted(cancel) = db
        .store
        .request_cancel(run, ids::USER, ids::BOX)
        .await
        .expect("request")
    else {
        panic!("a first cancel request inserts");
    };
    assert!(
        db.store
            .resolve_command(cancel, RunCommandStatus::Applied, None)
            .await
            .expect("the resolve is answered"),
        "a cancel still resolves under the new CHECK"
    );
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT status, text IS NULL FROM run_command WHERE run_id = $1 ORDER BY kind",
    )
    .bind(run.as_uuid())
    .fetch_all(&db.pool)
    .await
    .expect("read the run's commands");
    assert_eq!(
        rows,
        vec![("applied".to_owned(), true), ("refused".to_owned(), true)],
        "the cancel applied; the follow-up the cancel refused lost its text"
    );

    db.drop_db().await;
}

/// MOD-70 D1, I-3: two boxes queueing a follow-up for one step at once queue one, twenty rounds;
/// the other is told one is already queued, and the step never holds two pending rows.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_follow_ups_on_one_step_queue_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (b, _root) = second_box(&db).await;
    let (_run, step, a, _session) = follow_up_window(&db).await;
    for round in 0..20 {
        let (left, right) = tokio::join!(
            db.store
                .request_follow_up(follow_up_from(&db.store, step, &format!("a{round}"))),
            b.request_follow_up(follow_up_from(&b, step, &format!("b{round}"))),
        );
        let (left, right) = (left.expect("A's enqueue"), right.expect("B's enqueue"));
        let id = match (left, right) {
            (
                FollowUpRequest::Queued(x),
                FollowUpRequest::Refused(FollowUpRefusal::AlreadyQueued),
            )
            | (
                FollowUpRequest::Refused(FollowUpRefusal::AlreadyQueued),
                FollowUpRequest::Queued(x),
            ) => x,
            other => panic!("round {round}: one queued, one already queued, got {other:?}"),
        };
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM run_command \
              WHERE run_step_id = $1 AND kind = 'follow_up' AND status = 'pending'",
        )
        .bind(step.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("count the pending rows");
        assert_eq!(pending, 1, "round {round}: one pending row");
        assert_eq!(
            db.store
                .settle_follow_up(id, a, FollowUpSettle::Applied)
                .await
                .expect("the settle is answered"),
            SettleOutcome::Settled,
            "round {round}: the executor takes it"
        );
    }
    assert_eq!(
        follow_up_rows_of(&db.pool, step).await.len(),
        20,
        "one row per round"
    );

    b.pool().close().await;
    db.drop_db().await;
}

/// MOD-70 I-4: every follow-up instant is the database's clock, between two `clock_timestamp()`
/// readings taken around the writes.
#[tokio::test(flavor = "multi_thread")]
async fn follow_up_times_are_the_databases() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let clock = || async {
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
            .fetch_one(&db.pool)
            .await
            .expect("read the database clock")
    };
    let before = clock().await;
    let (_run, step, a, session) = follow_up_window(&db).await;
    let applied = follow_up_from(&db.store, step, "first");
    let applied_id = applied.id;
    db.store.request_follow_up(applied).await.expect("enqueue");
    assert_eq!(
        db.store
            .settle_follow_up(applied_id, a, FollowUpSettle::Applied)
            .await
            .expect("settle"),
        SettleOutcome::Settled
    );
    let closed = follow_up_from(&db.store, step, "second");
    let closed_id = closed.id;
    db.store.request_follow_up(closed).await.expect("enqueue");
    assert_eq!(
        db.store
            .close_follow_ups(step, session, FOLLOW_UP_SESSION_ENDED)
            .await
            .expect("close"),
        1
    );
    let after = clock().await;

    let (opened_at, closed_at): (DateTime<Utc>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT opened_at, closed_at FROM follow_up_window WHERE run_step_id = $1")
            .bind(step.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("read the window");
    let mut stamps = vec![
        ("opened_at".to_owned(), Some(opened_at)),
        ("closed_at".to_owned(), closed_at),
    ];
    for id in [applied_id, closed_id] {
        let (issued_at, resolved_at): (DateTime<Utc>, Option<DateTime<Utc>>) =
            sqlx::query_as("SELECT issued_at, resolved_at FROM run_command WHERE id = $1")
                .bind(id.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("read the follow-up");
        stamps.push((format!("{id} issued_at"), Some(issued_at)));
        stamps.push((format!("{id} resolved_at"), resolved_at));
    }
    for (name, stamp) in stamps {
        let stamp = stamp.unwrap_or_else(|| panic!("{name} is set"));
        assert!(
            before <= stamp && stamp <= after,
            "{name} {stamp} lies between the database's {before} and {after}"
        );
    }

    db.drop_db().await;
}

/// MOD-70 D1: the window and the follow-up go with their run and step (`ON DELETE CASCADE`),
/// which `delete_project` relies on.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_project_holding_follow_ups_succeeds() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (_run, step, _a, _session) = follow_up_window(&db).await;
    let new = follow_up_from(&db.store, step, "pending at the delete");
    let id = new.id;
    assert_eq!(
        db.store.request_follow_up(new).await.expect("enqueue"),
        FollowUpRequest::Queued(id)
    );
    assert_eq!(common::count(&db.pool, "follow_up_window").await, 1);
    assert_eq!(common::count(&db.pool, "run_command").await, 1);

    db.store
        .delete_project(ids::PROJECT_HTUI)
        .await
        .expect("the delete takes the follow-up rows with its runs");
    assert_eq!(common::count(&db.pool, "follow_up_window").await, 0);
    assert_eq!(common::count(&db.pool, "run_command").await, 0);

    db.drop_db().await;
}

/// MOD-70 D3, MOD-42 A-1's order: an unknown user or box on a step that is not running is a
/// `Constraint`, never `NotRunning`; a known actor is told `NotRunning`. Nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_actor_on_a_follow_up_is_refused_before_the_status() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (run, _running, _a, _session) = follow_up_window(&db).await;
    let pending = db
        .store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 1,
            attempt: 1,
            fanout_index: 0,
            phase_name: "review".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create a pending step")
        .id;
    let with = |user: UserId, box_id: BoxId| NewFollowUp {
        id: RunCommandId::new(),
        run_step_id: pending,
        text: FollowUpText::new("too early".to_owned()).expect("a plain text"),
        issued_by: user,
        issued_box: box_id,
    };
    for (what, new) in [
        ("an unknown user", with(UserId::new(), ids::BOX)),
        ("an unknown box", with(ids::USER, BoxId::new())),
    ] {
        let got = db.store.request_follow_up(new).await;
        assert!(
            matches!(got, Err(htui_core::store::StoreError::Constraint(_))),
            "{what}: the actor is checked before the status, got {got:?}"
        );
    }
    assert_eq!(
        db.store
            .request_follow_up(with(ids::USER, ids::BOX))
            .await
            .expect("the enqueue is answered"),
        FollowUpRequest::Refused(FollowUpRefusal::NotRunning),
        "a known actor is told the step is not running"
    );
    assert_eq!(
        common::count(&db.pool, "run_command").await,
        0,
        "nothing was written"
    );

    db.drop_db().await;
}
