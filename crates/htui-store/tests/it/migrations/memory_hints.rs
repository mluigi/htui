//! The `memory_hints` topic of `migrations`.

use super::*;

/// Inserts one `memory_entry_revision` of `entry` at `version` (`kind = 'fact'`), written by
/// `author` (NULL when `None`) for `reason`; the result is the statement's, so a refusal can be
/// asserted (MOD-166 plan D1, Q1).
async fn insert_memory_revision(
    pool: &sqlx::PgPool,
    entry: uuid::Uuid,
    version: i32,
    author: Option<uuid::Uuid>,
    reason: &str,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO memory_entry_revision \
             (entry_id, version, kind, subject, body, state, author_id, reason) \
         VALUES ($1, $2, 'fact', 'subject', 'body', 'active', $3, $4)",
    )
    .bind(entry)
    .bind(version)
    .bind(author)
    .bind(reason)
    .execute(pool)
    .await
}

/// MOD-166 plan D1, Q1: `0046_memory_freshness.sql`'s rules. A new entry reads back unflagged,
/// unpinned, with no stamps and zero baselines. `chk_memory_entry_suspect_reason` takes the three
/// reasons only; `chk_memory_entry_suspect` sets the reason and its time together, requires them
/// on a suspect entry, refuses them on an active one and keeps them on a closed one;
/// `chk_memory_entry_pin` sets the commit and 1 to 5 non-NULL paths together and a repo or a box
/// only beside them, and a deleted repo or box leaves the commit; `chk_memory_entry_stamps` takes
/// an array of at most 5 objects, each with a string `requirement_id` and `key` and a number
/// `version` (review L4); `chk_memory_entry_baseline` holds each baseline within its counter; and
/// `chk_memory_entry_revision_author` takes a NULL author only for the sweep's four reasons (and,
/// from 0051, the three a re-validation turn writes). The
/// two pin columns have partial indexes behind their `ON DELETE SET NULL`.
#[tokio::test]
async fn the_0046_memory_freshness_checks_refuse_what_they_name() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "mod166").await;
    let box_id = insert_box(pool, user).await;
    let repo = async || -> uuid::Uuid {
        sqlx::query_scalar(
            "INSERT INTO repo (project_id, name, remote_url, is_primary) \
             VALUES ($1, $2, 'git@example.invalid:core.git', \
                     NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) \
             RETURNING id",
        )
        .bind(project)
        .bind(format!("core-{}", uuid::Uuid::now_v7().simple()))
        .fetch_one(pool)
        .await
        .expect("plant a repo")
    };
    let mut conn = pool.acquire().await.expect("acquire");
    let entry = insert_memory_entry(&mut conn, project, user, "Freshness")
        .await
        .expect("an entry lands");
    drop(conn);

    let defaults: (
        bool,
        bool,
        Option<String>,
        Option<String>,
        serde_json::Value,
        i32,
        i32,
    ) = sqlx::query_as(
        "SELECT trusted, person_touched, suspect_reason, pin_commit, requirement_stamps, \
                    baseline_shown, baseline_failed \
               FROM memory_entry WHERE id = $1",
    )
    .bind(entry)
    .fetch_one(pool)
    .await
    .expect("read the new entry");
    assert_eq!(
        defaults,
        (false, false, None, None, json!([]), 0, 0),
        "a new entry is untrusted, untouched, unflagged, unpinned and unstamped"
    );

    let update = async |set: &str| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE memory_entry SET {set} WHERE id = $1"
        )))
        .bind(entry)
        .execute(pool)
        .await
    };
    for (set, constraint) in [
        (
            "state = 'suspect', suspect_reason = 'stale', suspect_since = now()",
            "chk_memory_entry_suspect_reason",
        ),
        ("suspect_reason = 'pin'", "chk_memory_entry_suspect"),
        ("suspect_since = now()", "chk_memory_entry_suspect"),
        ("state = 'suspect'", "chk_memory_entry_suspect"),
        (
            "suspect_reason = 'usage', suspect_since = now()",
            "chk_memory_entry_suspect",
        ),
        ("pin_commit = 'abc'", "chk_memory_entry_pin"),
        ("pin_paths = ARRAY['src/lib.rs']", "chk_memory_entry_pin"),
        (
            "pin_commit = 'abc', pin_paths = ARRAY[]::text[]",
            "chk_memory_entry_pin",
        ),
        (
            "pin_commit = 'abc', pin_paths = ARRAY['a','b','c','d','e','f']",
            "chk_memory_entry_pin",
        ),
        (
            "requirement_stamps = '{}'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = '[1,2,3,4,5]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = '[null]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = '[{\"key\": \"R-A-1\", \"version\": 1}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[{\"requirement_id\": 7, \"key\": \"R-A-1\", \"version\": 1}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[{\"requirement_id\": \"x\", \"key\": [\"R-A-1\"], \"version\": 1}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[{\"requirement_id\": \"x\", \"key\": \"R-A-1\", \"version\": \"1\"}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[[{\"requirement_id\": \"x\", \"key\": \"R-A-1\", \"version\": 1}]]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "pin_commit = 'abc', pin_paths = ARRAY['src/lib.rs', NULL]",
            "chk_memory_entry_pin",
        ),
        (
            "pin_commit = 'abc', pin_paths = ARRAY[NULL]::text[]",
            "chk_memory_entry_pin",
        ),
        ("baseline_shown = 1", "chk_memory_entry_baseline"),
        ("baseline_failed = -1", "chk_memory_entry_baseline"),
    ] {
        assert_refused(update(set).await, "23514", constraint, set);
    }
    let pin_repo = repo().await;
    for (column, value) in [("pin_repo_id", pin_repo), ("pin_box_id", box_id)] {
        let set = format!("{column} = '{value}'");
        assert_refused(
            update(&set).await,
            "23514",
            "chk_memory_entry_pin",
            "a repo or a box with no pinned commit",
        );
    }

    let stamps = |count: usize| {
        let stamp = r#"{"requirement_id": "0190a000-0000-7000-8000-000000000001", "key": "R-A-1", "version": 2}"#;
        format!(
            "requirement_stamps = '[{}]'::jsonb",
            vec![stamp; count].join(",")
        )
    };
    assert_refused(
        update(&stamps(6)).await,
        "23514",
        "chk_memory_entry_stamps",
        "six well-formed stamps",
    );
    let five_stamps = stamps(5);
    for set in [
        "state = 'suspect', suspect_reason = 'pin', suspect_since = now()",
        "state = 'retired'",
        "pin_commit = 'abc', pin_paths = ARRAY['a','b','c','d','e']",
        five_stamps.as_str(),
        "shown_steps = 2, shown_failed = 1, baseline_shown = 2, baseline_failed = 1",
    ] {
        update(set)
            .await
            .unwrap_or_else(|err| panic!("`{set}` is admitted: {err}"));
    }
    let suspicion: (String, Option<String>) =
        sqlx::query_as("SELECT state, suspect_reason FROM memory_entry WHERE id = $1")
            .bind(entry)
            .fetch_one(pool)
            .await
            .expect("read the retired entry");
    assert_eq!(
        suspicion,
        ("retired".to_owned(), Some("pin".to_owned())),
        "a closed entry keeps why it was doubted, for audit"
    );

    update(&format!(
        "pin_repo_id = '{pin_repo}', pin_box_id = '{box_id}', pin_paths = ARRAY['src/lib.rs']"
    ))
    .await
    .expect("a pin naming its repo and box");
    sqlx::query("DELETE FROM repo WHERE id = $1")
        .bind(pin_repo)
        .execute(pool)
        .await
        .expect("delete the pin's repo");
    sqlx::query("DELETE FROM box WHERE id = $1")
        .bind(box_id)
        .execute(pool)
        .await
        .expect("delete the pin's box");
    let pin: (
        Option<uuid::Uuid>,
        Option<uuid::Uuid>,
        Option<String>,
        Option<Vec<String>>,
    ) = sqlx::query_as(
        "SELECT pin_repo_id, pin_box_id, pin_commit, pin_paths FROM memory_entry WHERE id = $1",
    )
    .bind(entry)
    .fetch_one(pool)
    .await
    .expect("read the pin");
    assert_eq!(
        pin,
        (
            None,
            None,
            Some("abc".to_owned()),
            Some(vec!["src/lib.rs".to_owned()])
        ),
        "a deleted repo or box clears its id and keeps the pinned commit and paths"
    );

    for (version, reason) in [(2, "created"), (3, "amended"), (4, "reconfirmed")] {
        assert_refused(
            insert_memory_revision(pool, entry, version, None, reason).await,
            "23514",
            "chk_memory_entry_revision_author",
            reason,
        );
    }
    for (version, reason) in [
        (2, "suspect_pin"),
        (3, "suspect_requirement"),
        (4, "suspect_usage"),
        (5, "auto_retired"),
        (6, "revalidated"),
        (7, "revalidation_retired"),
        (8, "revalidation_declined"),
    ] {
        insert_memory_revision(pool, entry, version, None, reason)
            .await
            .unwrap_or_else(|err| {
                panic!("a sweep's or a re-validation's `{reason}` revision has no author: {err}")
            });
    }
    assert_refused(
        insert_memory_revision(pool, entry, 9, None, "revalidation_other").await,
        "23514",
        "chk_memory_entry_revision_author",
        "an authorless revision of a reason 0051 does not name",
    );
    insert_memory_revision(pool, entry, 9, Some(user), "reconfirmed")
        .await
        .expect("a person's revision names its author");

    for (name, definition) in [
        (
            "idx_memory_entry_pin_repo",
            "CREATE INDEX idx_memory_entry_pin_repo ON public.memory_entry USING btree \
             (pin_repo_id) WHERE (pin_repo_id IS NOT NULL)",
        ),
        (
            "idx_memory_entry_pin_box",
            "CREATE INDEX idx_memory_entry_pin_box ON public.memory_entry USING btree \
             (pin_box_id) WHERE (pin_box_id IS NOT NULL)",
        ),
    ] {
        let actual: Option<String> = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap_or_else(|err| panic!("read `{name}`'s definition: {err}"));
        assert_eq!(actual.as_deref(), Some(definition), "0046's `{name}`");
    }

    db.drop_db().await;
}

/// MOD-166 plan D3: `0046_memory_freshness.sql` over a v45 schema. Before 0046 only a person's
/// amend moved a live run entry past version 1, so the backfill marks `person_touched` on exactly
/// the run entries with an `amended` revision: not a run entry with only its `created` revision or
/// a `superseded` one, and not a person's entry, amended or not. Every entry's usage baseline is
/// set to its counters, so demotion judges usage from the deploy on (engine review M2).
/// `author_id` turns nullable.
#[tokio::test]
async fn the_0046_backfill_marks_run_entries_a_person_amended() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(45, &db.pool)
        .await
        .expect("apply 0001 through 0045");
    let pool = &db.pool;
    let user = insert_user(pool, "mod166").await;
    let (project, _) = plant_project_kind(pool, user, "backfill").await;
    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    let plant = async |subject: &str, source: &str, revisions: &[(&str, &str)]| -> uuid::Uuid {
        let version = i32::try_from(revisions.len()).expect("a handful of revisions");
        let (state, _) = revisions.last().copied().expect("at least revision 1");
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO memory_entry \
                 (id, project_id, kind, subject, body, created_by, source, run_id, version, \
                  state, shown_steps, shown_done, shown_failed) \
             VALUES ($1, $2, 'fact', $3, 'body', $4, $5, \
                     CASE WHEN $5 = 'run' THEN $6 END, $7, $8, $7 + 6, 2, $7 + 1)",
        )
        .bind(id)
        .bind(project)
        .bind(subject)
        .bind(user)
        .bind(source)
        .bind(run)
        .bind(version)
        .bind(state)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("plant a v45 {source} entry `{subject}`: {err}"));
        for (n, (state, reason)) in (1..).zip(revisions) {
            sqlx::query(
                "INSERT INTO memory_entry_revision \
                     (entry_id, version, kind, subject, body, state, author_id, reason) \
                 VALUES ($1, $2, 'fact', $3, 'body', $4, $5, $6)",
            )
            .bind(id)
            .bind(n)
            .bind(subject)
            .bind(*state)
            .bind(user)
            .bind(*reason)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("plant `{subject}`'s revision {n}: {err}"));
        }
        id
    };
    let amended_run = plant(
        "amended run",
        "run",
        &[("active", "created"), ("active", "amended")],
    )
    .await;
    let amended_then_retired = plant(
        "amended then retired run",
        "run",
        &[
            ("active", "created"),
            ("active", "amended"),
            ("retired", "retired"),
        ],
    )
    .await;
    let created_run = plant("created run", "run", &[("active", "created")]).await;
    let superseded_run = plant(
        "superseded run",
        "run",
        &[("active", "created"), ("superseded", "superseded")],
    )
    .await;
    let amended_person = plant(
        "amended person",
        "person",
        &[("active", "created"), ("active", "amended")],
    )
    .await;
    let created_person = plant("created person", "person", &[("active", "created")]).await;
    let stamped = async || -> Vec<(uuid::Uuid, chrono::DateTime<chrono::Utc>)> {
        sqlx::query_as("SELECT id, updated_at FROM memory_entry ORDER BY id")
            .fetch_all(pool)
            .await
            .expect("read updated_at")
    };
    let before = stamped().await;

    MIGRATOR.run_to(46, pool).await.expect("apply 0046");
    assert_eq!(
        stamped().await,
        before,
        "the backfills leave updated_at alone, so a deploy does not reorder the lists"
    );

    let touched: BTreeSet<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM memory_entry WHERE person_touched")
            .fetch_all(pool)
            .await
            .expect("read the person-touched entries")
            .into_iter()
            .collect();
    assert_eq!(
        touched,
        BTreeSet::from([amended_run, amended_then_retired]),
        "only the run entries a person amended are person-touched; not {:?}",
        [created_run, superseded_run, amended_person, created_person]
    );

    let off_baseline: Vec<String> = sqlx::query_scalar(
        "SELECT subject FROM memory_entry \
          WHERE (baseline_shown, baseline_failed) IS DISTINCT FROM (shown_steps, shown_failed) \
             OR shown_steps < 7",
    )
    .fetch_all(pool)
    .await
    .expect("read the baselines");
    assert!(
        off_baseline.is_empty(),
        "the backfill sets every entry's baseline to its counters, so usage counts from the \
         deploy (engine review M2): {off_baseline:?}"
    );

    let author: String = sqlx::query_scalar(
        "SELECT is_nullable::text FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'memory_entry_revision' \
            AND column_name = 'author_id'",
    )
    .fetch_one(pool)
    .await
    .expect("read memory_entry_revision.author_id");
    assert_eq!(author, "YES", "0046 drops author_id's NOT NULL");

    db.drop_db().await;
}

/// MOD-43 M1 (P1, P3): `0047_box_local_target.sql` over a v46 schema holding the seeded `local`
/// row. A `local` row may be bound to a machine, one per box and one unbound
/// (`uq_target_local_box`); a bound one still carries no locator (`chk_target_local_shape`); and
/// `run.target_source` takes `picked`.
#[tokio::test]
async fn migration_0047_lets_each_box_hold_one_local_target() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(46, &db.pool)
        .await
        .expect("apply 0001 through 0046");
    let pool = &db.pool;
    let user = insert_user(pool, "mod43m1").await;
    let (project, _) = plant_project_kind(pool, user, "picked").await;
    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    MIGRATOR.run_to(47, pool).await.expect("apply 0047");

    let seeded: (uuid::Uuid, Option<uuid::Uuid>) =
        sqlx::query_as("SELECT id, box_id FROM target WHERE kind = 'local'")
            .fetch_one(pool)
            .await
            .expect("the seeded local target survives");
    assert_eq!(
        seeded,
        (htui_core::seed::LOCAL_TARGET_ID.0, None),
        "the seeded row stays the one unbound local target"
    );
    let insert_local = async |name: &str, bound: Option<uuid::Uuid>, locator: serde_json::Value| {
        sqlx::query("INSERT INTO target (name, kind, box_id, locator) VALUES ($1, 'local', $2, $3)")
            .bind(name)
            .bind(bound)
            .bind(locator)
            .execute(pool)
            .await
    };
    let refused = |result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
                   state: &str,
                   constraint: &str,
                   what: &str| {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            (state.to_owned(), constraint.to_owned()),
            "{what} is refused by {constraint} ({state})"
        );
    };

    insert_local("bound", Some(box_id), json!({}))
        .await
        .expect("a local row bound to a machine inserts");
    refused(
        insert_local("bound again", Some(box_id), json!({})).await,
        "23505",
        "uq_target_local_box",
        "a second local row for the same box",
    );
    refused(
        insert_local("unbound again", None, json!({})).await,
        "23505",
        "uq_target_local_box",
        "a second unbound local row",
    );
    let other_box = insert_box(pool, user).await;
    refused(
        insert_local("with a locator", Some(other_box), json!({"context": "c"})).await,
        "23514",
        "chk_target_local_shape",
        "a bound local row with a locator",
    );

    let set_source = async |source: &str| {
        sqlx::query("UPDATE run SET target_id = $2, target_source = $3 WHERE id = $1")
            .bind(run)
            .bind(htui_core::seed::LOCAL_TARGET_ID.0)
            .bind(source)
            .execute(pool)
            .await
    };
    set_source("picked")
        .await
        .expect("run.target_source = 'picked' inserts");
    refused(
        set_source("bogus").await,
        "23514",
        "chk_run_target_source",
        "an unknown target source",
    );

    let index: String =
        sqlx::query_scalar("SELECT pg_get_indexdef('uq_target_local_box'::regclass)")
            .fetch_one(pool)
            .await
            .expect("read uq_target_local_box");
    assert_eq!(
        index,
        "CREATE UNIQUE INDEX uq_target_local_box ON public.target USING btree (box_id) \
         NULLS NOT DISTINCT WHERE (kind = 'local'::text)"
    );
    let old: Option<String> = sqlx::query_scalar("SELECT to_regclass('uq_target_one_local')::text")
        .fetch_one(pool)
        .await
        .expect("look for uq_target_one_local");
    assert_eq!(
        old, None,
        "uq_target_local_box replaces uq_target_one_local"
    );

    db.drop_db().await;
}

/// MOD-43 M2 (P1, R1a): `0048_run_hints.sql` over a v47 schema. Nine triggers notify `htui_hint`:
/// `trg_session_event_hint` once per statement over its `NEW TABLE` transition, and the eight on
/// the run's other rows once per inserted or updated row, after the write.
#[tokio::test]
async fn migration_0048_adds_the_hint_triggers() {
    /// `pg_trigger.tgtype` bits (`catalog/pg_trigger.h`).
    const ROW: i16 = 1;
    const INSERT: i16 = 4;
    const UPDATE: i16 = 16;

    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(47, &db.pool)
        .await
        .expect("apply 0001 through 0047");
    let pool = &db.pool;
    let triggers = async || -> Vec<(String, String, i16, Option<String>, String)> {
        sqlx::query_as(
            "SELECT c.relname::text, t.tgname::text, t.tgtype, t.tgnewtable::text, \
                    p.proname::text \
               FROM pg_trigger t \
               JOIN pg_class c ON c.oid = t.tgrelid \
               JOIN pg_proc p ON p.oid = t.tgfoid \
              WHERE NOT t.tgisinternal AND t.tgname LIKE '%\\_hint' \
              ORDER BY t.tgname",
        )
        .fetch_all(pool)
        .await
        .expect("read pg_trigger")
    };
    assert_eq!(triggers().await, vec![], "no hint trigger before 0048");

    MIGRATOR.run_to(48, pool).await.expect("apply 0048");

    let row = |table: &str| {
        (
            table.to_owned(),
            format!("trg_{table}_hint"),
            ROW | INSERT | UPDATE,
            None,
            "htui_hint_row".to_owned(),
        )
    };
    assert_eq!(
        triggers().await,
        vec![
            row("follow_up_window"),
            row("integration"),
            row("run_collect"),
            row("run_command"),
            row("run"),
            row("run_plan"),
            row("run_step"),
            (
                "session_event".to_owned(),
                "trg_session_event_hint".to_owned(),
                INSERT,
                Some("new_rows".to_owned()),
                "htui_hint_events".to_owned(),
            ),
            row("step_permission"),
        ],
        "session_event's is statement-level AFTER INSERT over a NEW TABLE; the other eight are \
         row-level AFTER INSERT OR UPDATE"
    );

    db.drop_db().await;
}

/// MOD-166 M2 D3: `0051_memory_revalidation.sql`'s `chk_memory_entry_suspect_note`. A note is set
/// on a suspect entry only, 1 to 300 characters (counted in characters, not bytes), and leaves
/// with the suspicion's state: closing the entry while the note stays is refused, closing it
/// with the note cleared is admitted. A new entry has none.
#[tokio::test]
async fn the_0051_suspect_note_check_refuses_what_it_names() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "mod166m2").await;
    let mut conn = pool.acquire().await.expect("acquire");
    let entry = insert_memory_entry(&mut conn, project, user, "Noted")
        .await
        .expect("an entry lands");
    drop(conn);

    let note: Option<String> =
        sqlx::query_scalar("SELECT suspect_note FROM memory_entry WHERE id = $1")
            .bind(entry)
            .fetch_one(pool)
            .await
            .expect("read the new entry");
    assert_eq!(note, None, "a new entry has no note");

    let update = async |set: &str, note: Option<String>| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE memory_entry SET {set} WHERE id = $1"
        )))
        .bind(entry)
        .bind(note)
        .execute(pool)
        .await
    };
    assert_refused(
        update("suspect_note = $2", Some("why".to_owned())).await,
        "23514",
        "chk_memory_entry_suspect_note",
        "a note on an active entry",
    );
    let suspect = "state = 'suspect', suspect_reason = 'pin', suspect_since = now(), \
                   suspect_note = $2";
    for (note, what) in [
        (String::new(), "an empty note"),
        ("é".repeat(301), "a note of 301 characters"),
    ] {
        assert_refused(
            update(suspect, Some(note)).await,
            "23514",
            "chk_memory_entry_suspect_note",
            what,
        );
    }
    update(suspect, Some("é".repeat(300)))
        .await
        .expect("a note of 300 characters on a suspect entry");
    assert_refused(
        update(
            "state = 'retired', suspect_note = $2",
            Some("kept".to_owned()),
        )
        .await,
        "23514",
        "chk_memory_entry_suspect_note",
        "a note kept on a retired entry",
    );
    update("state = 'retired', suspect_note = $2", None)
        .await
        .expect("a retired entry with its note cleared");

    db.drop_db().await;
}

/// MOD-43 M3 (P2): `0049_liveness_evidence.sql` over a v48 schema. `session_event.stored_at` and
/// `box.executor_seen_at` are nullable `TIMESTAMPTZ` columns, both commented. `stored_at`'s
/// default (`clock_timestamp()`) is set after the `ADD COLUMN`, so the table is not rewritten
/// (`relfilenode` unchanged), every row written before 48 stays `NULL` ("no stored event"), and a
/// row `append_events` writes after it is stamped by the server.
#[tokio::test]
async fn migration_0049_adds_the_liveness_columns() {
    use htui_core::store::{StepFence, WriteStore as _};

    let Some(mut db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(48, &db.pool)
        .await
        .expect("apply 0001 through 0048");
    let data = htui_core::fixtures::demo_data();
    db.store
        .load_demo(&data)
        .await
        .expect("load the demo fixture over a v48 schema");
    let pool = db.pool.clone();
    let planted = common::count(&pool, "session_event").await;
    assert!(planted > 0, "the fixture stores session events before 48");
    let relfilenode = async || -> i64 {
        sqlx::query_scalar(
            "SELECT relfilenode::bigint FROM pg_class \
              WHERE relnamespace = 'public'::regnamespace AND relname = 'session_event'",
        )
        .fetch_one(&pool)
        .await
        .expect("read session_event's relfilenode")
    };
    let before = relfilenode().await;

    MIGRATOR.run_to(49, &pool).await.expect("apply 0049");

    assert_eq!(
        relfilenode().await,
        before,
        "the default is set after the ADD COLUMN, so session_event is not rewritten"
    );
    let columns: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' \
            AND ((table_name = 'session_event' AND column_name = 'stored_at') \
              OR (table_name = 'box' AND column_name = 'executor_seen_at')) \
          ORDER BY table_name",
    )
    .fetch_all(&pool)
    .await
    .expect("read the two columns");
    let column = |table: &str, name: &str| {
        (
            table.to_owned(),
            name.to_owned(),
            "timestamp with time zone".to_owned(),
            "YES".to_owned(),
        )
    };
    assert_eq!(
        columns,
        vec![
            column("box", "executor_seen_at"),
            column("session_event", "stored_at"),
        ],
        "0049 adds two nullable TIMESTAMPTZ columns"
    );
    for (table, name) in [("session_event", "stored_at"), ("box", "executor_seen_at")] {
        let (comment, default): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pg_catalog.col_description(c.oid, a.attnum), \
                    pg_catalog.pg_get_expr(d.adbin, d.adrelid) \
               FROM pg_class c \
               JOIN pg_attribute a ON a.attrelid = c.oid \
               LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum \
              WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
                AND c.relname = $1 AND a.attname = $2",
        )
        .bind(table)
        .bind(name)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|err| panic!("read {table}.{name}'s comment and default: {err}"));
        assert!(
            comment
                .as_deref()
                .is_some_and(|text| text.contains("MOD-43 M3")),
            "{table}.{name} is commented with its milestone, got {comment:?}"
        );
        let expected = (table == "session_event").then(|| "clock_timestamp()".to_owned());
        assert_eq!(
            default, expected,
            "stored_at defaults to the server's clock; executor_seen_at has no default"
        );
    }

    let stamped = async || -> (i64, i64) {
        sqlx::query_as(
            "SELECT count(*) FILTER (WHERE stored_at IS NULL), \
                    count(*) FILTER (WHERE stored_at IS NOT NULL) \
               FROM session_event",
        )
        .fetch_one(&pool)
        .await
        .expect("count stamped rows")
    };
    assert_eq!(
        stamped().await,
        (planted, 0),
        "every row stored before 48 reads as \"no stored event\""
    );

    let step = data
        .events
        .first()
        .expect("the fixture has an event")
        .run_step_id;
    let owner: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT r.lease_owner FROM run r JOIN run_step s ON s.run_id = r.id WHERE s.id = $1",
    )
    .bind(step.as_uuid())
    .fetch_one(&pool)
    .await
    .expect("read the step's lease");
    let fence = owner.map_or(StepFence::Unleased, StepFence::Lease);
    let mut event = data
        .events
        .last()
        .expect("the fixture has an event")
        .clone();
    event.seq = data.events.iter().map(|e| e.seq).max().unwrap_or(0) + 1;
    let server: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .expect("read the server's clock");
    assert_eq!(
        db.store
            .append_events(fence, &[event])
            .await
            .expect("append one event after 48"),
        1
    );
    assert_eq!(
        stamped().await,
        (planted, 1),
        "append_events names its columns, and the default still stamps the new row"
    );
    let stored: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT max(stored_at) FROM session_event")
            .fetch_one(&pool)
            .await
            .expect("read the stamp");
    assert!(
        stored.is_some_and(|at| at >= server),
        "the stamp is the server's, taken at the insert: {stored:?} vs {server}"
    );

    db.drop_db().await;
}
