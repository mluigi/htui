//! The `leases` topic of `pg_criteria`.

use super::*;

/// ANA-2 §4.7's critical section, and the one thing about it no `MemStore` case can show: two
/// concurrent `claim_run`s against a box with a single free slot, and exactly one `true`.
///
/// The rules of admission are decided by `conformance.rs::claim_run_admits_one_and_refuses_the_second`
/// and `mem.rs::claim_run_refuses_an_overlapping_scope_and_a_full_box`. What is decided *here* is
/// that the decision is **serialised**: the slot count is a read followed by a write, and under
/// `READ COMMITTED` without the `SELECT ... FOR UPDATE` on the `box` row (§4.7,
/// `docs/ANA-2.md:1094`) both claimers count zero `running` runs — neither has committed one yet —
/// and both take the last slot. The lock is what makes the second claimer block until the first
/// commits and then count the run the first started.
///
/// Two independent pools, as §11.3's race cases use: one pool would only serialise the claims if
/// it happened to be size 1, which is not a property this case may lean on.
#[tokio::test(flavor = "multi_thread")]
async fn admission_is_serialised_by_the_box_row_lock() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    // One slot, so "both won" and "one won" are answers that differ. The fixture box seeds two.
    sqlx::query!(
        r#"UPDATE box SET settings = '{"max_concurrent_items": 1}'::jsonb WHERE id = $1"#,
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("narrow the box to one slot");

    // Empty `repo_scope` on both, so the only thing that can refuse the second claim is the slot
    // count: a scope overlap would make the case pass for the wrong reason (hazard H-10).
    let mut queued = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        queued.push(
            db.store
                .create_run(race_run(item))
                .await
                .expect("queue a graph run")
                .id,
        );
    }
    let [first, second] = queued[..] else {
        panic!("two runs were queued")
    };

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let at = Utc::now();
    let ttl = TimeDelta::minutes(5);
    let (one, two) = tokio::join!(
        db.store
            .claim_run(first, ids::BOX, uuid::Uuid::now_v7(), at, ttl),
        other.claim_run(second, ids::BOX, uuid::Uuid::now_v7(), at, ttl),
    );
    let one = one.expect("the first claim must not fail");
    let two = two.expect("the second claim must not fail");

    assert_eq!(
        usize::from(one.is_admitted()) + usize::from(two.is_admitted()),
        1,
        "exactly one claim may take the last slot, got ({one}, {two})"
    );
    let refusal = if one.is_admitted() { &two } else { &one };
    assert_eq!(
        refusal,
        &Claim::SlotFull {
            running: 1,
            limit: 1
        },
        "the loser counted the winner's run against the one slot"
    );
    assert_eq!(
        count_running_on_box(&db.pool, ids::BOX).await,
        1,
        "the box that was allowed one concurrent run holds one"
    );

    let loser = if one.is_admitted() { second } else { first };
    let refused = db
        .store
        .run(loser)
        .await
        .expect("read must not fail")
        .expect("the refused run still exists");
    assert_eq!(
        refused.status,
        RunStatus::Queued,
        "the refused claim left its run queued"
    );
    assert_eq!(
        (
            refused.executing_box_id,
            refused.started_at,
            refused.lease_expires_at
        ),
        (None, None, None),
        "and wrote neither the box, the start nor the lease"
    );

    db.drop_db().await;
}

/// MOD-144 R1 (M1): `block_if_idle` takes the item lock before it reads the live runs, so it
/// cannot block an item whose run another box is creating. Session A plays `create_run`'s
/// transaction (the item's `FOR UPDATE`, then the `run` insert) and holds it open; session B's
/// `block_if_idle`, on its own pool, must wait on that lock, and once A commits it must read A's
/// run and answer `false` with nothing written. A single
/// `UPDATE item ... WHERE status = 'open' AND NOT EXISTS (live run)` fails this: Postgres
/// re-checks only the row after the wait, not the subquery, and blocks the item.
#[tokio::test(flavor = "multi_thread")]
async fn block_if_idle_waits_for_a_create_run_and_then_blocks_nothing() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let item = ids::HTUI_ANA_2;

    let mut a = db.pool.begin().await.expect("session A");
    sqlx::query("SELECT status FROM item WHERE id = $1 FOR UPDATE")
        .bind(item.as_uuid())
        .execute(&mut *a)
        .await
        .expect("A locks the item, as create_run does first");
    let run = RunId::new();
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
         graph_snapshot, started_by, queued_at, repo_scope) \
         SELECT $1, project_id, $2, 'graph', 'manual', 'queued', target_box_id, graph_snapshot, \
                started_by, clock_timestamp(), '{}'::uuid[] \
           FROM run WHERE id = $3",
    )
    .bind(run.as_uuid())
    .bind(item.as_uuid())
    .bind(ids::RUN_1.as_uuid())
    .execute(&mut *a)
    .await
    .expect("A inserts its queued graph run");

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let note = htui_core::model::NewNote {
        id: htui_core::model::NoteId::new(),
        item_id: item,
        body: "no_candidate_agent: phase `implement`".to_owned(),
        created_by: ids::USER,
        box_id: Some(ids::BOX),
        via_step_id: None,
        created_at: Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS),
    };
    let note_id = note.id;
    let b = tokio::spawn(async move { other.block_if_idle(note).await });

    // B is parked on A's row lock, not merely slow: wait until Postgres says so.
    lock_waiters(&db.pool, 1).await;
    assert!(!b.is_finished(), "and must not answer while A holds it");

    a.commit().await.expect("A commits its run");
    let blocked = b
        .await
        .expect("B's task")
        .expect("block_if_idle must not fail");
    assert!(
        !blocked,
        "after the wait B reads A's live run and blocks nothing"
    );
    let row = db
        .store
        .item(item)
        .await
        .expect("read the item")
        .expect("the item exists");
    assert_eq!(
        row.status,
        Status::Open,
        "the item stays open under its queued run"
    );
    assert!(
        db.store
            .notes(item)
            .await
            .expect("read the notes")
            .iter()
            .all(|n| n.id != note_id),
        "and no note is written over a live run (D98)"
    );

    db.drop_db().await;
}

/// ANA-2 §4.9's sweep, raced: two processes sweeping one box at once adopt every expired run
/// exactly once between them.
///
/// `adopt_runs` locks its candidates in `(queued_at, id)` order with `FOR UPDATE SKIP LOCKED`
/// (blueprint A-5), so neither sweep waits on the other's row locks, and a row the other already
/// took is re-checked against its new, live lease rather than adopted a second time. Two pools, as
/// in [`admission_is_serialised_by_the_box_row_lock`].
#[tokio::test(flavor = "multi_thread")]
async fn two_sweeps_adopt_each_expired_run_once() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let crashed = uuid::Uuid::now_v7();
    let mut expired = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        let run = db
            .store
            .create_run(race_run(item))
            .await
            .expect("queue a graph run")
            .id;
        assert_eq!(
            db.store
                .claim_run(run, ids::BOX, crashed, at, TimeDelta::zero())
                .await
                .expect("the claim must not fail"),
            Claim::Admitted,
            "both runs fit the fixture box's two slots, under a lease that lapses at once"
        );
        expired.push(run);
    }

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let (a, b) = tokio::join!(
        db.store
            .adopt_runs(ids::BOX, uuid::Uuid::now_v7(), TimeDelta::minutes(5)),
        other.adopt_runs(ids::BOX, uuid::Uuid::now_v7(), TimeDelta::minutes(5)),
    );
    let a: Vec<RunId> = a
        .expect("the first sweep must not fail")
        .iter()
        .map(|row| row.id)
        .collect();
    let b: Vec<RunId> = b
        .expect("the second sweep must not fail")
        .iter()
        .map(|row| row.id)
        .collect();

    assert_eq!(
        a.len() + b.len(),
        2,
        "two expired runs are adopted twice in all, got {a:?} and {b:?}"
    );
    assert!(
        a.iter().all(|run| !b.contains(run)),
        "no run is adopted by both sweeps, got {a:?} and {b:?}"
    );
    let mut union: Vec<RunId> = a.into_iter().chain(b).collect();
    union.sort_unstable();
    expired.sort_unstable();
    assert_eq!(
        union, expired,
        "and between them every expired run is adopted"
    );

    db.drop_db().await;
}

/// Plan D87's take, raced (blueprint F-F): two processes answering one parked run whose lease was
/// released both try to take it, and exactly one does.
///
/// `take_lease` is one compare-and-set `UPDATE`. The loser blocks on the winner's row lock, and
/// READ COMMITTED re-checks its `WHERE` against the committed row, which by then carries the
/// winner's live lease.
#[tokio::test(flavor = "multi_thread")]
async fn two_takes_of_one_released_lease_admit_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };

    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let first_owner = uuid::Uuid::now_v7();
    let run = db
        .store
        .create_run(race_run(ids::HTUI_ANA_2))
        .await
        .expect("queue a graph run")
        .id;
    assert_eq!(
        db.store
            .claim_run(run, ids::BOX, first_owner, at, TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "the run is admitted"
    );
    assert!(
        db.store
            .transition_run(run, RunStatus::Running, RunStatus::AwaitingApproval, at)
            .await
            .expect("the park must not fail"),
        "the run parks at a gate"
    );
    assert!(
        db.store
            .release_lease(run, first_owner)
            .await
            .expect("the release must not fail"),
        "the walk that parked it releases its lease (owner cleared, lease_expires_at = now: plan D139)"
    );

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let (one_ttl, two_ttl) = (TimeDelta::minutes(10), TimeDelta::minutes(20));
    let (one, two) = tokio::join!(
        db.store
            .take_lease(run, ids::BOX, uuid::Uuid::now_v7(), one_ttl),
        other.take_lease(run, ids::BOX, uuid::Uuid::now_v7(), two_ttl),
    );
    let one = one.expect("the first take must not fail");
    let two = two.expect("the second take must not fail");

    assert_eq!(
        usize::from(one) + usize::from(two),
        1,
        "exactly one take may win a released lease, got ({one}, {two})"
    );
    // The two TTLs are ten minutes apart, so the helper's one-second window tells them apart.
    let winner = if one { one_ttl } else { two_ttl };
    assert_leased_for(
        "two_takes_of_one_released_lease_admit_one",
        &db.store
            .run(run)
            .await
            .expect("read must not fail")
            .expect("the run exists"),
        winner,
        "the stored expiry is the winner's",
    );

    db.drop_db().await;
}

/// MOD-40 plan D10 (C2): every lease a lease method writes, and every expiry one compares, is
/// the database's `clock_timestamp()`. The caller's clock is a day slow and enters nothing but
/// `started_at` (blueprint B25). Each expiry lies between two `clock_timestamp()` reads taken
/// around its write, plus the TTL.
#[tokio::test(flavor = "multi_thread")]
async fn lease_times_are_the_databases() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (a, b) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let slow = (Utc::now() - TimeDelta::days(1)).trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let (pool, store) = (&db.pool, &db.store);
    let db_now = || async move {
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT clock_timestamp()")
            .fetch_one(pool)
            .await
            .expect("read the database's clock")
    };
    let row = || async move {
        store
            .run(ids::RUN_2)
            .await
            .expect("read must not fail")
            .expect("the run exists")
    };
    let bracketed = |lease: Option<DateTime<Utc>>,
                     from: DateTime<Utc>,
                     to: DateTime<Utc>,
                     ttl: TimeDelta,
                     what: &str| {
        let lease = lease.unwrap_or_else(|| panic!("{what}: no lease"));
        assert!(
            from + ttl <= lease && lease <= to + ttl,
            "{what}: {lease} is not the database's clock plus {ttl} (read {from} .. {to})"
        );
    };

    let from = db_now().await;
    assert_eq!(
        store
            .claim_run(ids::RUN_2, ids::BOX, a, slow, TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "A claims the queued fixture run"
    );
    let to = db_now().await;
    let claimed = row().await;
    assert_eq!(
        claimed.started_at,
        Some(slow),
        "started_at is the caller's clock (B25)"
    );
    bracketed(
        claimed.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(5),
        "the claim",
    );

    let from = db_now().await;
    assert!(
        store
            .refresh_lease(ids::RUN_2, a, TimeDelta::minutes(10))
            .await
            .expect("the refresh must not fail"),
        "A refreshes its own lease"
    );
    let to = db_now().await;
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(10),
        "the refresh",
    );

    let from = db_now().await;
    assert!(
        store
            .take_lease(ids::RUN_2, ids::BOX, a, TimeDelta::minutes(15))
            .await
            .expect("the take must not fail"),
        "A renews its own lease"
    );
    let to = db_now().await;
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(15),
        "the renewal",
    );

    let from = db_now().await;
    assert!(
        store
            .release_lease(ids::RUN_2, a)
            .await
            .expect("the release must not fail"),
        "A gives its lease back"
    );
    let to = db_now().await;
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::zero(),
        "the release",
    );

    let from = db_now().await;
    let adopted = store
        .adopt_runs(ids::BOX, b, TimeDelta::minutes(7))
        .await
        .expect("the sweep must not fail");
    let to = db_now().await;
    assert_eq!(
        adopted.iter().map(|run| run.id).collect::<Vec<_>>(),
        [ids::RUN_2],
        "B's sweep adopts the released run"
    );
    bracketed(
        row().await.lease_expires_at,
        from,
        to,
        TimeDelta::minutes(7),
        "the adoption",
    );

    // Expiry is compared on the database's clock too: a lease planted 1 s in the past is a
    // stranger's to take, one planted an hour ahead is not, whatever the caller's clock says.
    let plant = |seconds: i64, owner: uuid::Uuid| async move {
        sqlx::query(
            "UPDATE run SET lease_owner = $1, \
                            lease_expires_at = clock_timestamp() + $2 * interval '1 second' \
              WHERE id = $3",
        )
        .bind(owner)
        .bind(seconds)
        .bind(ids::RUN_2.as_uuid())
        .execute(pool)
        .await
        .expect("plant a lease");
    };
    plant(-1, b).await;
    assert!(
        store
            .take_lease(ids::RUN_2, ids::BOX, a, TimeDelta::minutes(5))
            .await
            .expect("the take must not fail"),
        "a lease lapsed by the database's clock is taken"
    );
    plant(60 * 60, b).await;
    assert!(
        !store
            .take_lease(ids::RUN_2, ids::BOX, a, TimeDelta::minutes(5))
            .await
            .expect("the take must not fail"),
        "a lease live by the database's clock is refused"
    );
    assert!(
        store
            .adopt_runs(ids::BOX, a, TimeDelta::minutes(5))
            .await
            .expect("the sweep must not fail")
            .is_empty(),
        "and not swept"
    );

    db.drop_db().await;
}

/// MOD-143 T3: `wake_run` counts the box's slots under the box row's lock, as `claim_run` does.
/// The box has one slot and two `waiting` runs (a waiting run holds none, so both were claimed
/// one after the other); woken at once from two pools, exactly one is `Admitted` and the other
/// is `SlotFull` and stays `waiting`.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_wakes_take_one_slot() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    sqlx::query!(
        r#"UPDATE box SET settings = '{"max_concurrent_items": 1}'::jsonb WHERE id = $1"#,
        ids::BOX.as_uuid(),
    )
    .execute(&db.pool)
    .await
    .expect("narrow the box to one slot");

    let owner = uuid::Uuid::now_v7();
    let ttl = TimeDelta::minutes(5);
    let mut waiting = Vec::new();
    for item in [ids::HTUI_ANA_2, ids::HTUI_CLEAN_1] {
        let run = db
            .store
            .create_run(race_run(item))
            .await
            .expect("queue a graph run")
            .id;
        assert_eq!(
            db.store
                .claim_run(run, ids::BOX, owner, Utc::now(), ttl)
                .await
                .expect("the claim must not fail"),
            Claim::Admitted,
            "the run takes the one slot"
        );
        assert!(
            db.store
                .wait_run(run, owner)
                .await
                .expect("wait_run must not fail"),
            "the run waits, and frees the slot"
        );
        waiting.push(run);
    }
    let [first, second] = waiting[..] else {
        panic!("two runs wait")
    };

    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("second pool")
        .store;
    let (one, two) = tokio::join!(
        db.store
            .wake_run(first, ids::BOX, uuid::Uuid::now_v7(), ttl),
        other.wake_run(second, ids::BOX, uuid::Uuid::now_v7(), ttl),
    );
    let one = one.expect("the first wake must not fail");
    let two = two.expect("the second wake must not fail");
    assert_eq!(
        usize::from(one.is_admitted()) + usize::from(two.is_admitted()),
        1,
        "exactly one wake may take the one slot, got ({one}, {two})"
    );
    let refusal = if one.is_admitted() { &two } else { &one };
    assert_eq!(
        refusal,
        &Claim::SlotFull {
            running: 1,
            limit: 1
        },
        "the loser counted the winner's run against the one slot"
    );
    assert_eq!(
        count_running_on_box(&db.pool, ids::BOX).await,
        1,
        "the box that was allowed one concurrent run holds one"
    );
    let loser = if one.is_admitted() { second } else { first };
    assert_eq!(
        db.store
            .run(loser)
            .await
            .expect("read must not fail")
            .expect("the loser still exists")
            .status,
        RunStatus::Waiting,
        "the refused wake left its run waiting"
    );

    db.drop_db().await;
}

/// The `running` runs of one box, counted straight from the table so the assertion does not rest
/// on the reader under test.
async fn count_running_on_box(pool: &PgPool, box_id: BoxId) -> i64 {
    sqlx::query_scalar!(
        "SELECT COUNT(*) FROM run WHERE executing_box_id = $1 AND status = 'running'",
        box_id.as_uuid(),
    )
    .fetch_one(pool)
    .await
    .expect("count the running runs")
    .unwrap_or(0)
}

/// §11.4, Postgres half: 5 000 events inserted out of order replay in `seq` order, content equal.
#[tokio::test(flavor = "multi_thread")]
async fn five_thousand_events_replay_in_seq_order() {
    const COUNT: i32 = 5_000;
    /// Coprime with [`COUNT`] (5 000 = 2^3 * 5^4), so `n * STRIDE mod COUNT` is a permutation.
    const STRIDE: i64 = 2_777;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let step = ids::STEP_IMPL;
    assert!(
        db.store
            .step_events(step)
            .await
            .expect("read must not fail")
            .is_none(),
        "the fixture caches no log for the implement step"
    );

    let shuffled: Vec<i32> = (0..i64::from(COUNT))
        .map(|n| i32::try_from(n * STRIDE % i64::from(COUNT)).expect("in range"))
        .collect();
    sqlx::query!(
        "INSERT INTO session_event (run_step_id, seq, turn, kind, role, tool_call_id, payload, at) \
         SELECT $1, s, s / 100, 'assistant_text', 'agent', NULL, \
                jsonb_build_object('seq', s, 'text', 'event ' || s), now() \
           FROM UNNEST($2::int[]) AS s",
        step.as_uuid(),
        &shuffled[..],
    )
    .execute(&db.pool)
    .await
    .expect("insert 5 000 session_event rows");

    let events = db
        .store
        .step_events(step)
        .await
        .expect("read must not fail")
        .expect("the step now has a cached log");
    assert_eq!(
        events.len(),
        usize::try_from(COUNT).expect("in range"),
        "every inserted event comes back (§11.4)"
    );
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<i32>>(),
        (0..COUNT).collect::<Vec<i32>>(),
        "events replay in seq order regardless of insert order (§11.4)"
    );
    for event in &events {
        assert_eq!(
            event.payload,
            serde_json::json!({ "seq": event.seq, "text": format!("event {}", event.seq) }),
            "payload content survives the round trip (§11.4)"
        );
        assert_eq!(event.run_step_id, step, "only the step's own events");
        assert_eq!(event.turn, event.seq / 100, "turn survives too");
        assert!(event.raw.is_none(), "raw is off");
    }

    db.drop_db().await;
}

/// MOD-40 blueprint B2: `a` claims the queued fixture run, then `b`'s take of its lease is written
/// in a transaction left open, standing in for a `take_lease` or `adopt_runs` whose commit has not
/// landed yet. The caller commits it once its racing write is seen waiting.
async fn an_uncommitted_take(
    db: &common::TestDb,
    a: uuid::Uuid,
    b: uuid::Uuid,
    now: DateTime<Utc>,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    assert_eq!(
        db.store
            .claim_run(ids::RUN_2, ids::BOX, a, now, TimeDelta::minutes(5))
            .await
            .expect("the claim must not fail"),
        Claim::Admitted,
        "A claims the queued fixture run"
    );
    let mut tx = db.pool.begin().await.expect("begin");
    sqlx::query("UPDATE run SET lease_owner = $1 WHERE id = $2")
        .bind(b)
        .bind(ids::RUN_2.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("B's take, uncommitted");
    tx
}

/// Waits until a backend of this database waits on a lock, bounded, then checks `write` has not
/// answered: the proof that it is blocked on the take's row lock (`FOR SHARE`) and not merely
/// slow.
async fn wait_for_the_take<T>(db: &common::TestDb, write: &mut tokio::task::JoinHandle<T>) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("read pg_stat_activity");
        if waiting > 0 {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the write never waited on the take's row lock"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut *write)
            .await
            .is_err(),
        "the write answered while the take was uncommitted"
    );
}

/// MOD-40 blueprint B2: a step write racing an uncommitted lease take waits for it, then answers
/// `Fenced`, and writes nothing.
///
/// Under `READ COMMITTED` a join reads `run` and does not lock it, so without the `FOR SHARE` in
/// the append's `lease` CTE the write would see the pre-take row and commit after the take. The
/// write must still be waiting on its row lock when checked, and must re-read the committed owner
/// once the take commits.
#[tokio::test(flavor = "multi_thread")]
async fn a_lease_take_committed_mid_write_fences_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (a, b) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let now = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let tx = an_uncommitted_take(&db, a, b, now).await;

    let store = db.store.clone();
    let row = SessionEvent {
        run_step_id: ids::STEP_R2_PRD,
        seq: 0,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "A, asleep through its lease" }),
        raw: None,
        at: now,
    };
    let mut handle =
        tokio::spawn(async move { store.append_events(StepFence::Lease(a), &[row]).await });
    wait_for_the_take(&db, &mut handle).await;

    tx.commit().await.expect("B's take commits");
    let answer = handle.await.expect("the write task must not panic");
    assert!(
        matches!(answer, Err(htui_core::store::StoreError::Fenced { step }) if step == ids::STEP_R2_PRD),
        "the write re-reads the committed owner and is fenced, got {answer:?}"
    );
    assert!(
        db.store
            .step_events(ids::STEP_R2_PRD)
            .await
            .expect("read must not fail")
            .is_none(),
        "the fenced write left no row"
    );

    db.drop_db().await;
}

/// MOD-40 blueprint B2, the settle's shape: `finish_step`'s fence is a locking CTE (`FOR NO KEY
/// UPDATE OF s FOR SHARE OF r`, MOD-77) rather than the append's `lease` CTE, and a take committed
/// while it waits fences it the same way. The step's settle columns are left as they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_lease_take_committed_mid_settle_fences_it() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let (a, b) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let now = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    let settle_columns = || async {
        sqlx::query_as::<_, (Option<DateTime<Utc>>, Option<i32>)>(
            "SELECT finished_at, verify_exit_code FROM run_step WHERE id = $1",
        )
        .bind(ids::STEP_R2_PRD.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the step's settle columns")
    };
    let before = settle_columns().await;
    let tx = an_uncommitted_take(&db, a, b, now).await;

    let store = db.store.clone();
    let outcome = StepOutcome {
        exit_code: None,
        usage: None,
        trim_record: None,
        verify_outcome: None,
        verify_exit_code: Some(0),
        finished_at: now,
    };
    let mut handle = tokio::spawn(async move {
        store
            .finish_step(StepFence::Lease(a), ids::STEP_R2_PRD, outcome)
            .await
    });
    wait_for_the_take(&db, &mut handle).await;

    tx.commit().await.expect("B's take commits");
    let answer = handle.await.expect("the settle task must not panic");
    assert!(
        matches!(answer, Err(htui_core::store::StoreError::Fenced { step }) if step == ids::STEP_R2_PRD),
        "the settle re-reads the committed owner and is fenced, got {answer:?}"
    );
    assert_eq!(
        settle_columns().await,
        before,
        "the fenced settle wrote nothing"
    );

    db.drop_db().await;
}
