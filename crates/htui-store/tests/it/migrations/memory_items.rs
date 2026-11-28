//! The `memory_items` topic of `migrations`.

use super::*;

/// MOD-163 plan D4: `uq_memory_entry_live_subject` folds a subject with `lower(btrim())` among a
/// project's live entries. `' foo '` clashes with `'Foo'`; once `'Foo'` is retired the subject is
/// free again; another project's `'FOO'` never clashes.
#[tokio::test]
async fn migration_0022_folds_live_subjects_per_project() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "memory").await;
    let (other, _) = plant_project_kind(pool, user, "memory-other").await;
    let mut conn = pool.acquire().await.expect("acquire");

    let first = insert_memory_entry(&mut conn, project, user, "Foo")
        .await
        .expect("the first live 'Foo' lands");
    let err = insert_memory_entry(&mut conn, project, user, " foo ")
        .await
        .expect_err("a second live entry with the same folded subject is refused");
    assert_refused_by(
        err,
        "uq_memory_entry_live_subject",
        "a live ' foo ' beside 'Foo'",
    );

    sqlx::query("UPDATE memory_entry SET state = 'retired' WHERE id = $1")
        .bind(first)
        .execute(&mut *conn)
        .await
        .expect("retire 'Foo'");
    insert_memory_entry(&mut conn, project, user, " foo ")
        .await
        .expect("a retired entry frees its subject");
    insert_memory_entry(&mut conn, other, user, "FOO")
        .await
        .expect("another project's 'FOO' never clashes");

    drop(conn);
    db.drop_db().await;
}

/// MOD-163 plan D1, D6 (blueprint P-2, P-3): `superseded_by` is set only on a superseded entry
/// (`chk_memory_entry_superseded_by`), and its FK is deferred, so one transaction can move the
/// old entry first and insert its same-subject successor second. A successor that never appears
/// fails `fk_memory_entry_superseded_by` at `COMMIT`.
#[tokio::test]
async fn migration_0022_ties_superseded_by_to_the_superseded_state() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "memory").await;
    let mut conn = pool.acquire().await.expect("acquire");
    let old = insert_memory_entry(&mut conn, project, user, "Foo")
        .await
        .expect("insert 'Foo'");
    let spare = insert_memory_entry(&mut conn, project, user, "Bar")
        .await
        .expect("insert 'Bar'");
    drop(conn);

    let err = sqlx::query("UPDATE memory_entry SET superseded_by = $2 WHERE id = $1")
        .bind(old)
        .bind(spare)
        .execute(pool)
        .await
        .expect_err("superseded_by on an active entry is refused");
    assert_refused_by(
        err,
        "chk_memory_entry_superseded_by",
        "superseded_by on an active row",
    );

    let new = uuid::Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE memory_entry SET state = 'superseded', superseded_by = $2 WHERE id = $1")
        .bind(old)
        .bind(new)
        .execute(&mut *tx)
        .await
        .expect("the old entry moves first, naming a successor that does not exist yet");
    sqlx::query(
        "INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by) \
         VALUES ($1, $2, 'fact', ' foo ', 'body', $3)",
    )
    .bind(new)
    .bind(project)
    .bind(user)
    .execute(&mut *tx)
    .await
    .expect("the successor reuses the freed subject");
    tx.commit().await.expect("the deferred FK holds at COMMIT");

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE memory_entry SET state = 'superseded', superseded_by = $2 WHERE id = $1")
        .bind(spare)
        .bind(uuid::Uuid::now_v7())
        .execute(&mut *tx)
        .await
        .expect("a deferred FK is not checked at the statement");
    let err = tx
        .commit()
        .await
        .expect_err("a successor that never appears is refused at COMMIT");
    assert_refused_by(
        err,
        "fk_memory_entry_superseded_by",
        "a dangling superseded_by",
    );

    db.drop_db().await;
}

/// MOD-163 plan D1, D5: the text CHECKs count characters, not bytes (`char_length`), and `kind`
/// admits only the four kinds (`memory_entry_kind_check`).
#[tokio::test]
async fn migration_0022_caps_text_in_characters() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "memory").await;
    let mut conn = pool.acquire().await.expect("acquire");

    insert_memory_entry(&mut conn, project, user, &"é".repeat(120))
        .await
        .expect("120 two-byte characters fit the subject");
    let err = insert_memory_entry(&mut conn, project, user, &"é".repeat(121))
        .await
        .expect_err("121 characters do not");
    assert_refused_by(err, "memory_entry_subject_check", "a 121-character subject");

    let err = sqlx::query(
        "INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by) \
         VALUES ($1, $2, 'note', 'kind', 'body', $3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(project)
    .bind(user)
    .execute(&mut *conn)
    .await
    .expect_err("an unknown kind is refused");
    assert_refused_by(err, "memory_entry_kind_check", "kind = 'note'");

    drop(conn);
    db.drop_db().await;
}

/// The smallest FK chain an `item` row needs (project -> step_graph -> item_kind), under the
/// `created_by` the caller names. Returns `(project, kind)`; the kind's prefix is `RES`.
async fn plant_item_kind(pool: &sqlx::PgPool, user: uuid::Uuid) -> (uuid::Uuid, uuid::Uuid) {
    plant_project_kind(pool, user, "res").await
}

/// MOD-38 (ANA-11 §4.2, blueprint F10): `chk_item_resolution_iff_closed` holds both halves. A
/// `closed` row must say how it closed, and a row that is not closed must not claim a resolution.
#[tokio::test]
async fn item_resolution_iff_closed_rejects_both_halves() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let user = db.store.this_user().as_uuid();
    let (project, kind) = plant_item_kind(&db.pool, user).await;

    let insert = |number: i32, status: &'static str, resolution: Option<&'static str>| {
        sqlx::query(
            "INSERT INTO item (project_id, kind_id, key_prefix, key_number, title, status, \
             resolution, created_by) VALUES ($1, $2, 'RES', $3, 'r', $4, $5, $6)",
        )
        .bind(project)
        .bind(kind)
        .bind(number)
        .bind(status)
        .bind(resolution)
        .bind(user)
        .execute(&db.pool)
    };

    for (number, status, resolution, why) in [
        (1, "closed", None, "a closed row with no resolution"),
        (2, "open", Some("done"), "an open row with a resolution"),
    ] {
        let err = insert(number, status, resolution)
            .await
            .expect_err("the CHECK refuses the row");
        let constraint = err
            .as_database_error()
            .and_then(|e| e.constraint())
            .map(str::to_owned);
        assert_eq!(
            constraint.as_deref(),
            Some("chk_item_resolution_iff_closed"),
            "{why} is refused by the iff constraint, got {err}"
        );
    }

    insert(3, "closed", Some("withdrawn"))
        .await
        .expect("a closed row with a resolution is accepted");
    insert(4, "open", None)
        .await
        .expect("an open row without one is accepted");

    db.drop_db().await;
}

/// MOD-38 (plan D8): every item closed before 0006 closed through the old `-> closed` edges, which
/// only a finished item took, so 0006 backfills `done` before it adds the iff constraint, with
/// `trg_item_updated_at` off so no row's `updated_at` moves. Staged like the 0004 case:
/// `run_to(5)`, plant a closed row, then `run_to(6)` applies 0006 (MOD-9 D69: the plain `run`
/// would apply 0007 too).
#[tokio::test]
async fn closed_rows_backfill_to_done() {
    const PLANTED_AT: &str = "2020-01-02T03:04:05Z";
    let Some(db) = common::bare_db().await else {
        return;
    };

    MIGRATOR
        .run_to(5, &db.pool)
        .await
        .expect("apply 0001 through 0005");
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'backfill')")
        .bind(user)
        .execute(&db.pool)
        .await
        .expect("insert app_user");
    let (project, kind) = plant_item_kind(&db.pool, user).await;
    let mut planted = Vec::new();
    for (number, status) in [(1, "closed"), (2, "open"), (3, "done")] {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, status, \
             created_by, updated_at) VALUES ($1, $2, $3, 'RES', $4, 'r', $5, $6, $7::timestamptz)",
        )
        .bind(id)
        .bind(project)
        .bind(kind)
        .bind(number)
        .bind(status)
        .bind(user)
        .bind(PLANTED_AT)
        .execute(&db.pool)
        .await
        .expect("insert a pre-0006 item");
        planted.push((id, status));
    }

    MIGRATOR.run_to(6, &db.pool).await.expect("apply 0006");

    for (id, status) in planted {
        let (resolution, kept): (Option<String>, bool) = sqlx::query_as(
            "SELECT resolution, updated_at = $2::timestamptz FROM item WHERE id = $1",
        )
        .bind(id)
        .bind(PLANTED_AT)
        .fetch_one(&db.pool)
        .await
        .expect("read item.resolution and updated_at");
        let expected = (status == "closed").then(|| "done".to_owned());
        assert_eq!(
            resolution, expected,
            "a pre-0006 `{status}` row backfills to {expected:?}"
        );
        assert!(
            kept,
            "the backfill leaves a pre-0006 `{status}` row's updated_at at {PLANTED_AT}"
        );
    }
    let enabled: String = sqlx::query_scalar(
        "SELECT tgenabled::text FROM pg_trigger \
          WHERE tgrelid = 'item'::regclass AND tgname = 'trg_item_updated_at'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("read trg_item_updated_at");
    assert_eq!(
        enabled, "O",
        "0006 re-enables trg_item_updated_at after the backfill"
    );

    db.drop_db().await;
}
