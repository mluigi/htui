//! The `auto_queue` topic of `migrations`.

use super::*;

/// Inserts an open `queue_batch` for `box_id`, opened by `user`, and answers its id.
async fn open_batch_row(
    pool: &sqlx::PgPool,
    box_id: uuid::Uuid,
    user: uuid::Uuid,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO queue_batch (id, box_id, opened_at, opened_by) VALUES ($1, $2, now(), $3)",
    )
    .bind(id)
    .bind(box_id)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(id)
}

/// MOD-12 plan D1, D2, D7: `0016_auto_queue.sql` creates `queue_batch` and `queue_entry` with
/// exactly blueprint B.0's columns, adds the nullable `run.batch_id`, and builds its three
/// indexes. `pg_indexes` prints the definitions Postgres normalised.
#[tokio::test]
async fn the_auto_queue_tables_and_column_exist() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let columns: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text \
         FROM information_schema.columns \
         WHERE table_schema = 'public' \
           AND (table_name IN ('queue_batch', 'queue_entry') \
                OR (table_name = 'run' AND column_name = 'batch_id')) \
         ORDER BY table_name, ordinal_position",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read the auto-queue columns");
    let expected: Vec<(String, String, String, String)> = [
        ("queue_batch", "id", "uuid", "NO"),
        ("queue_batch", "box_id", "uuid", "NO"),
        ("queue_batch", "opened_at", "timestamp with time zone", "NO"),
        ("queue_batch", "opened_by", "uuid", "NO"),
        (
            "queue_batch",
            "closed_at",
            "timestamp with time zone",
            "YES",
        ),
        ("queue_batch", "closed_reason", "text", "YES"),
        ("queue_entry", "item_id", "uuid", "NO"),
        ("queue_entry", "box_id", "uuid", "NO"),
        ("queue_entry", "position", "integer", "YES"),
        ("queue_entry", "queued_at", "timestamp with time zone", "NO"),
        ("queue_entry", "queued_by", "uuid", "NO"),
        // 0019_stop_runs.sql (MOD-125 plan D3) appends it, nullable.
        ("queue_entry", "workspace_id", "uuid", "YES"),
        ("run", "batch_id", "uuid", "YES"),
    ]
    .into_iter()
    .map(|(t, c, ty, null)| (t.to_owned(), c.to_owned(), ty.to_owned(), null.to_owned()))
    .collect();
    assert_eq!(
        columns, expected,
        "0016 creates queue_batch and queue_entry as blueprint B.0 lists them and adds the \
         nullable run.batch_id; 0019 appends the nullable queue_entry.workspace_id"
    );

    let indexes: Vec<(String, String)> = sqlx::query_as(
        "SELECT indexname::text, indexdef FROM pg_indexes WHERE schemaname = 'public' \
         AND indexname IN ('uq_queue_batch_open', 'idx_queue_entry_box', 'idx_run_batch') \
         ORDER BY indexname",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read pg_indexes");
    let expected: Vec<(String, String)> = [
        (
            "idx_queue_entry_box",
            "CREATE INDEX idx_queue_entry_box ON public.queue_entry USING btree (box_id)",
        ),
        (
            "idx_run_batch",
            "CREATE INDEX idx_run_batch ON public.run USING btree (batch_id) \
             WHERE (batch_id IS NOT NULL)",
        ),
        (
            "uq_queue_batch_open",
            "CREATE UNIQUE INDEX uq_queue_batch_open ON public.queue_batch USING btree (box_id) \
             WHERE (closed_at IS NULL)",
        ),
    ]
    .into_iter()
    .map(|(name, def)| (name.to_owned(), def.to_owned()))
    .collect();
    assert_eq!(
        indexes, expected,
        "0016's partial unique open-batch index, the entry box index and the partial run batch index"
    );

    db.drop_db().await;
}

/// MOD-12 plan D2: at most one open batch per box. `uq_queue_batch_open` refuses a second, and
/// once the first is closed the second lands; closed batches coexist without limit.
#[tokio::test]
async fn a_second_open_batch_on_one_box_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let box_id = db.store.this_box().as_uuid();
    let user = db.store.this_user().as_uuid();

    let first = open_batch_row(&db.pool, box_id, user)
        .await
        .expect("the first open batch on the box lands");
    let err = open_batch_row(&db.pool, box_id, user)
        .await
        .expect_err("a second open batch on the same box is refused");
    assert_refused_by(err, "uq_queue_batch_open", "a second open batch");

    sqlx::query("UPDATE queue_batch SET closed_at = now(), closed_reason = 'paused' WHERE id = $1")
        .bind(first)
        .execute(&db.pool)
        .await
        .expect("pause closes the first batch");
    let second = open_batch_row(&db.pool, box_id, user)
        .await
        .expect("with the first closed, a new open batch lands");
    sqlx::query(
        "UPDATE queue_batch SET closed_at = now(), closed_reason = 'drained' WHERE id = $1",
    )
    .bind(second)
    .execute(&db.pool)
    .await
    .expect("drain closes the second batch");
    let closed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM queue_batch WHERE box_id = $1 AND closed_at IS NOT NULL",
    )
    .bind(box_id)
    .fetch_one(&db.pool)
    .await
    .expect("count the closed batches");
    assert_eq!(closed, 2, "two closed batches coexist on one box");

    db.drop_db().await;
}

/// MOD-12 plan D2, D3: a batch is open (neither `closed_at` nor `closed_reason`) or closed (both),
/// never half-closed, and it closes only as `paused` or `drained`.
#[tokio::test]
async fn a_batch_closes_with_its_reason_and_only_with_it() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let batch = open_batch_row(
        &db.pool,
        db.store.this_box().as_uuid(),
        db.store.this_user().as_uuid(),
    )
    .await
    .expect("an open batch lands");
    let close = |closed_at: bool, reason: Option<&'static str>| {
        sqlx::query(
            "UPDATE queue_batch \
             SET closed_at = CASE WHEN $2 THEN now() END, closed_reason = $3 WHERE id = $1",
        )
        .bind(batch)
        .bind(closed_at)
        .bind(reason)
        .execute(&db.pool)
    };

    let err = close(true, None)
        .await
        .expect_err("closed_at without a reason is refused");
    assert_refused_by(err, "chk_queue_batch_closed", "closed_at without a reason");
    let err = close(false, Some("paused"))
        .await
        .expect_err("a reason without closed_at is refused");
    assert_refused_by(err, "chk_queue_batch_closed", "a reason without closed_at");
    let err = close(true, Some("cancelled"))
        .await
        .expect_err("a reason outside paused and drained is refused");
    assert_refused_by(
        err,
        "chk_queue_batch_closed_reason",
        "closed_reason = 'cancelled'",
    );

    for reason in ["paused", "drained"] {
        let done = close(true, Some(reason))
            .await
            .unwrap_or_else(|err| panic!("closing as `{reason}` is admitted: {err}"));
        assert_eq!(done.rows_affected(), 1, "the batch closes as `{reason}`");
    }
    close(false, None)
        .await
        .expect("an open batch carries neither column");

    db.drop_db().await;
}

/// MOD-12 plan D1: a `queue_entry` goes with its item (`ON DELETE CASCADE`), which is what lets
/// `delete_project` remove a project whose items are queued.
#[cfg(feature = "demo")]
#[tokio::test]
async fn a_queue_entry_goes_with_its_item() {
    use htui_core::fixtures::ids;
    use htui_core::store::WriteStore;

    let Some(db) = common::demo_db().await else {
        return;
    };
    sqlx::query(
        "INSERT INTO queue_entry (item_id, box_id, queued_at, queued_by) \
         VALUES ($1, $2, now(), $3)",
    )
    .bind(ids::HTUI_ANA_2.as_uuid())
    .bind(ids::BOX.as_uuid())
    .bind(ids::USER.as_uuid())
    .execute(&db.pool)
    .await
    .expect("queue HTUI ANA-2 on the fixture box");
    assert_eq!(common::count(&db.pool, "queue_entry").await, 1);

    WriteStore::delete_project(&db.store, ids::PROJECT_HTUI)
        .await
        .expect("a project whose item is queued deletes");
    assert_eq!(
        common::count(&db.pool, "queue_entry").await,
        0,
        "the entry went with its item"
    );

    db.drop_db().await;
}

/// MOD-12 plan D1: an item is queued on at most one box. `queue_entry.item_id` is the whole primary
/// key, so a second entry for the same item is refused on another box as well as on the same one.
#[cfg(feature = "demo")]
#[tokio::test]
async fn an_item_is_queued_on_at_most_one_box() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let other_box = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, $2, 'elsewhere', 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other_box)
    .bind(ids::USER.as_uuid())
    .execute(&db.pool)
    .await
    .expect("register a second box");
    let queue_on = |box_id: uuid::Uuid| {
        sqlx::query(
            "INSERT INTO queue_entry (item_id, box_id, queued_at, queued_by) \
             VALUES ($1, $2, now(), $3)",
        )
        .bind(ids::HTUI_ANA_2.as_uuid())
        .bind(box_id)
        .bind(ids::USER.as_uuid())
        .execute(&db.pool)
    };

    queue_on(ids::BOX.as_uuid())
        .await
        .expect("queue HTUI ANA-2 on the fixture box");
    let err = queue_on(other_box)
        .await
        .expect_err("the same item on a second box is refused");
    assert_refused_by(err, "queue_entry_pkey", "the same item on a second box");
    let err = queue_on(ids::BOX.as_uuid())
        .await
        .expect_err("the same item twice on one box is refused");
    assert_refused_by(err, "queue_entry_pkey", "the same item twice on one box");
    assert_eq!(common::count(&db.pool, "queue_entry").await, 1);

    db.drop_db().await;
}

/// MOD-12 plan D7: `run.batch_id` names an existing `queue_batch` or nothing (`fk_run_batch`).
#[cfg(feature = "demo")]
#[tokio::test]
async fn a_run_names_only_an_existing_batch() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let set = |batch: uuid::Uuid| {
        sqlx::query("UPDATE run SET batch_id = $2 WHERE id = $1")
            .bind(ids::RUN_2.as_uuid())
            .bind(batch)
            .execute(&db.pool)
    };

    let err = set(uuid::Uuid::now_v7())
        .await
        .expect_err("a batch id no queue_batch carries is refused");
    assert_refused_by(err, "fk_run_batch", "an unknown batch id");

    let batch = open_batch_row(&db.pool, ids::BOX.as_uuid(), ids::USER.as_uuid())
        .await
        .expect("open a batch on the fixture box");
    let done = set(batch).await.expect("an existing batch id is admitted");
    assert_eq!(done.rows_affected(), 1, "RUN_2 records the batch");

    db.drop_db().await;
}

/// The note 0024 writes on a `done` item no finished run explains (no run, or a latest run that
/// did not finish `done`).
const NOTE_0024_DONE: &str =
    "closed by the status migration: marked done, but its latest run did not finish";

/// The note 0024 writes on a `failed` item no failed run explains.
const NOTE_0024_FAILED: &str =
    "failed outside a run before the status migration; clear to run it again";

/// MOD-144 (ANA-35 §7.1, §7.10 row 1): `0024_item_status.sql` maps the five removed statuses. A
/// value the item's latest graph run (`cancelled` skipped, chat runs ignored) explains becomes
/// `open`; an unexplained `done` closes as `done` and an unexplained `failed` is `blocked`, each
/// with a note written as the item's author. A `done` or `failed` item whose latest graph run is
/// live (R1) is `open`: the run holds it, and its state reads from that run. `open`, `blocked` and
/// `closed` stay. `closed_at` is cleared on every row that is not closed, no `updated_at` moves
/// (the trigger is off and on again), and the CHECK admits the three values only.
///
/// Staged at v23 through [`MIGRATOR`] so the rows exist before 0024 runs, as on a real box.
#[tokio::test]
async fn migration_0024_maps_every_removed_status() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(23, &db.pool)
        .await
        .expect("apply 0001 through 0022");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'mod144')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let box_id = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "mod144").await;
    let at = |second: u32| format!("2020-01-01T00:00:{second:02}Z");

    // (number, planted status, planted closed_at, runs as (kind, status) in queue order)
    type Planted<'a> = (i32, &'a str, Option<&'a str>, &'a [(&'a str, &'a str)]);
    let rows: &[Planted<'_>] = &[
        (1, "queued", None, &[("graph", "queued")]),
        (2, "in_progress", None, &[("graph", "running")]),
        (
            3,
            "awaiting_approval",
            None,
            &[("graph", "awaiting_approval")],
        ),
        (4, "in_progress", None, &[("graph", "stopped")]),
        (5, "queued", None, &[]),
        (6, "failed", None, &[("graph", "failed")]),
        (7, "failed", None, &[]),
        (8, "failed", None, &[("graph", "cancelled")]),
        (9, "done", Some(PLANTED_0024_AT), &[("graph", "done")]),
        (10, "done", None, &[]),
        (
            11,
            "done",
            Some(PLANTED_0024_AT),
            &[("graph", "done"), ("graph", "failed")],
        ),
        (
            12,
            "done",
            None,
            &[("graph", "done"), ("graph", "cancelled")],
        ),
        (13, "done", None, &[("chat", "done")]),
        (14, "open", None, &[]),
        (15, "blocked", Some(PLANTED_0024_AT), &[]),
        (16, "closed", Some(PLANTED_0024_AT), &[]),
        (17, "done", None, &[("graph", "done"), ("graph", "running")]),
        (18, "failed", None, &[("graph", "stopped")]),
    ];
    let mut second = 0;
    let mut planted = Vec::new();
    for (number, status, closed_at, runs) in rows {
        let item = plant_item(pool, pk, *number, status, *closed_at, user).await;
        for (kind, run_status) in *runs {
            second += 1;
            insert_item_run(
                pool,
                pk.0,
                item,
                kind,
                run_status,
                &at(second),
                box_id,
                user,
            )
            .await
            .unwrap_or_else(|err| panic!("plant a {run_status} {kind} run: {err}"));
        }
        planted.push((*number, item));
    }

    MIGRATOR.run_to(24, pool).await.expect("apply 0024");

    // (number, status, resolution, closed_at kept as planted / NULL / set, note)
    #[derive(Debug, PartialEq)]
    enum Closed {
        Null,
        Planted,
        Stamped,
    }
    type Mapped<'a> = (i32, &'a str, Option<&'a str>, Closed, Option<&'a str>);
    let expected: &[Mapped<'_>] = &[
        (1, "open", None, Closed::Null, None),
        (2, "open", None, Closed::Null, None),
        (3, "open", None, Closed::Null, None),
        (4, "open", None, Closed::Null, None),
        (5, "open", None, Closed::Null, None),
        (6, "open", None, Closed::Null, None),
        (7, "blocked", None, Closed::Null, Some(NOTE_0024_FAILED)),
        (8, "blocked", None, Closed::Null, Some(NOTE_0024_FAILED)),
        (9, "open", None, Closed::Null, None),
        (
            10,
            "closed",
            Some("done"),
            Closed::Stamped,
            Some(NOTE_0024_DONE),
        ),
        (
            11,
            "closed",
            Some("done"),
            Closed::Planted,
            Some(NOTE_0024_DONE),
        ),
        (12, "open", None, Closed::Null, None),
        (
            13,
            "closed",
            Some("done"),
            Closed::Stamped,
            Some(NOTE_0024_DONE),
        ),
        (14, "open", None, Closed::Null, None),
        (15, "blocked", None, Closed::Null, None),
        (16, "closed", Some("withdrawn"), Closed::Planted, None),
        (17, "open", None, Closed::Null, None),
        (18, "open", None, Closed::Null, None),
    ];
    for ((number, status, resolution, closed, note), (planted_number, item)) in
        expected.iter().zip(&planted)
    {
        assert_eq!(number, planted_number, "the tables line up");
        let (got_status, got_resolution, closed_at_null, closed_at_kept, kept): (
            String,
            Option<String>,
            bool,
            bool,
            bool,
        ) = sqlx::query_as(
            "SELECT status, resolution, closed_at IS NULL, \
                    closed_at IS NOT DISTINCT FROM $2::timestamptz, \
                    updated_at = $2::timestamptz \
               FROM item WHERE id = $1",
        )
        .bind(item)
        .bind(PLANTED_0024_AT)
        .fetch_one(pool)
        .await
        .expect("read the migrated item");
        assert_eq!(got_status, *status, "RES-{number}'s status");
        assert_eq!(
            got_resolution.as_deref(),
            *resolution,
            "RES-{number}'s resolution"
        );
        let got_closed = match (closed_at_null, closed_at_kept) {
            (true, _) => Closed::Null,
            (false, true) => Closed::Planted,
            (false, false) => Closed::Stamped,
        };
        assert_eq!(got_closed, *closed, "RES-{number}'s closed_at");
        assert!(
            kept,
            "RES-{number}'s updated_at stays {PLANTED_0024_AT}: 0024 runs with the trigger off"
        );
        let notes: Vec<(String, bool)> = sqlx::query_as(
            "SELECT n.body, n.created_by = i.created_by \
               FROM item_note n JOIN item i ON i.id = n.item_id \
              WHERE n.item_id = $1",
        )
        .bind(item)
        .fetch_all(pool)
        .await
        .expect("read the item's notes");
        match note {
            None => assert!(notes.is_empty(), "RES-{number} gets no note, got {notes:?}"),
            Some(body) => assert_eq!(
                notes,
                vec![((*body).to_owned(), true)],
                "RES-{number} gets one note, verbatim, written as the item's author"
            ),
        }
    }
    assert_eq!(
        common::count(pool, "item_note").await,
        5,
        "two unexplained `failed` items and three unexplained `done` ones get a note each"
    );

    let enabled: String = sqlx::query_scalar(
        "SELECT tgenabled::text FROM pg_trigger \
          WHERE tgrelid = 'item'::regclass AND tgname = 'trg_item_updated_at'",
    )
    .fetch_one(pool)
    .await
    .expect("read trg_item_updated_at");
    assert_eq!(enabled, "O", "0024 re-enables trg_item_updated_at");
    let constraints: Vec<(String, bool)> = sqlx::query_as(
        "SELECT conname::text, convalidated FROM pg_constraint \
          WHERE conrelid = 'item'::regclass \
            AND conname IN ('item_status_check', 'chk_item_status')",
    )
    .fetch_all(pool)
    .await
    .expect("read item's status constraints");
    assert_eq!(
        constraints,
        vec![("chk_item_status".to_owned(), true)],
        "0001's item_status_check is gone and chk_item_status is validated"
    );

    db.drop_db().await;
}

/// MOD-144: an item that already has two live graph runs (`stopped` is live, MOD-125) would make
/// `uq_run_item_live` fail with a bare 23505, so 0024 refuses first, naming the items, and the
/// transaction leaves the database at v23. A live chat run beside a live graph run is not two.
#[tokio::test]
async fn migration_0024_refuses_two_live_graph_runs_naming_the_items() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(23, &db.pool)
        .await
        .expect("apply 0001 through 0022");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'mod144')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let box_id = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "mod144").await;

    // (number, planted status, two runs as (kind, status) in queue order)
    type Planted<'a> = (i32, &'a str, [(&'a str, &'a str); 2]);
    let rows: &[Planted<'_>] = &[
        (
            1,
            "in_progress",
            [("graph", "running"), ("graph", "stopped")],
        ),
        (
            2,
            "queued",
            [("graph", "queued"), ("graph", "awaiting_approval")],
        ),
        (
            3,
            "in_progress",
            [("graph", "running"), ("chat", "running")],
        ),
    ];
    let mut second = 0;
    let mut first = None;
    for (number, status, runs) in rows {
        let item = plant_item(pool, pk, *number, status, None, user).await;
        first.get_or_insert(item);
        for (kind, run_status) in runs {
            second += 1;
            insert_item_run(
                pool,
                pk.0,
                item,
                kind,
                run_status,
                &format!("2020-01-01T00:00:{second:02}Z"),
                box_id,
                user,
            )
            .await
            .expect("plant a live run");
        }
    }

    let err = MIGRATOR
        .run_to(24, pool)
        .await
        .expect_err("two live graph runs on one item refuse 0024");
    let text = err.to_string();
    assert!(
        text.contains("mod144:RES-1") && text.contains("mod144:RES-2"),
        "the refusal names both items, got {text}"
    );
    assert!(
        !text.contains("RES-3"),
        "a live chat run beside a live graph run is not two live graph runs, got {text}"
    );
    assert_eq!(
        common::count(pool, "_sqlx_migrations").await,
        23,
        "the refused migration is not recorded"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM item WHERE id = $1")
        .bind(first.expect("RES-1 planted"))
        .fetch_one(pool)
        .await
        .expect("read RES-1");
    assert_eq!(status, "in_progress", "nothing of 0024 applied");
    let indexes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE indexname = 'uq_run_item_live'")
            .fetch_one(pool)
            .await
            .expect("read pg_indexes");
    assert_eq!(indexes, 0, "uq_run_item_live was rolled back with the rest");

    db.drop_db().await;
}

/// MOD-144: after 0024 the database itself holds "one live graph run per item"
/// (`uq_run_item_live`, every pair of live statuses including `stopped`), while a live chat run
/// and any number of finished or cancelled graph runs sit beside the live one; and an item can
/// no longer be stored at a removed status (`chk_item_status`).
#[tokio::test]
async fn migration_0024_backs_one_live_graph_run_per_item() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let pk = plant_project_kind(pool, user, "mod144").await;
    let live = ["queued", "running", "awaiting_approval", "stopped"];

    let mut number = 0;
    for first in live {
        for second in live {
            number += 1;
            let item = plant_item(pool, pk, number, "open", None, user).await;
            insert_item_run(
                pool,
                pk.0,
                item,
                "graph",
                first,
                "2020-01-01T00:00:01Z",
                box_id,
                user,
            )
            .await
            .expect("the first live graph run is admitted");
            let err = insert_item_run(
                pool,
                pk.0,
                item,
                "graph",
                second,
                "2020-01-01T00:00:02Z",
                box_id,
                user,
            )
            .await
            .expect_err("a second live graph run is refused");
            assert_eq!(
                err.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("23505"),
                "a {second} graph run beside a {first} one is a unique violation"
            );
            assert_refused_by(
                err,
                "uq_run_item_live",
                &format!("a {second} graph run beside a {first} one"),
            );
        }
    }

    number += 1;
    let item = plant_item(pool, pk, number, "open", None, user).await;
    for (second, (kind, status)) in [
        ("graph", "done"),
        ("graph", "failed"),
        ("graph", "cancelled"),
        ("graph", "running"),
        ("chat", "running"),
    ]
    .into_iter()
    .enumerate()
    {
        insert_item_run(
            pool,
            pk.0,
            item,
            kind,
            status,
            &format!("2020-01-01T00:00:{:02}Z", second + 1),
            box_id,
            user,
        )
        .await
        .unwrap_or_else(|err| panic!("a {status} {kind} run beside the others: {err}"));
    }

    number += 1;
    let err = sqlx::query(
        "INSERT INTO item (project_id, kind_id, key_prefix, key_number, title, status, \
         created_by) VALUES ($1, $2, 'RES', $3, 'r', 'queued', $4)",
    )
    .bind(pk.0)
    .bind(pk.1)
    .bind(number)
    .bind(user)
    .execute(pool)
    .await
    .expect_err("a removed status is refused");
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23514"),
        "a removed status is a check violation"
    );
    assert_refused_by(err, "chk_item_status", "item.status = 'queued'");

    db.drop_db().await;
}

/// MOD-144 Δ2: `uq_run_item_live` indexes exactly the live run statuses, `RunStatus::is_active`
/// (`stopped` included), so the index, `create_run`'s check and the Rust law cannot drift apart.
#[tokio::test]
async fn uq_run_item_live_matches_run_status_is_active() {
    use htui_core::model::RunStatus;

    let Some(db) = common::fresh_db().await else {
        return;
    };
    let def: String = sqlx::query_scalar("SELECT pg_get_indexdef('uq_run_item_live'::regclass)")
        .fetch_one(&db.pool)
        .await
        .expect("read uq_run_item_live");
    assert!(
        def.starts_with("CREATE UNIQUE INDEX uq_run_item_live ON public.run USING btree (item_id)"),
        "one row per item, got {def}"
    );
    let quoted: BTreeSet<&str> = def.split('\'').skip(1).step_by(2).collect();
    let expected: BTreeSet<&str> = RunStatus::ALL
        .iter()
        .filter(|s| s.is_active())
        .map(|s| s.as_str())
        .chain(["graph"])
        .collect();
    assert_eq!(
        quoted, expected,
        "the index covers graph runs at exactly the live statuses, got {def}"
    );

    db.drop_db().await;
}
