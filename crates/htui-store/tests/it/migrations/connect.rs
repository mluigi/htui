//! The `connect` topic of `migrations`.

use super::*;

/// The `connect_timeout` every headless connect here passes.
const HEADLESS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

#[tokio::test]
async fn connect_reports_up_to_date_after_apply() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("connect to the migrated database");
    assert_eq!(connected.migrations, MigrationState::UpToDate);

    db.drop_db().await;
}

#[tokio::test]
async fn connect_reports_pending_on_a_bare_database() {
    let Some(db) = common::bare_db().await else {
        return;
    };

    assert_eq!(
        db.migrations_at_connect,
        MigrationState::Pending(67),
        "sixty-seven embedded migrations, none applied (through MOD-47 M3's 0067_run_collect_bundle.sql)"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn a_newer_applied_version_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from a newer htui', true, '\\x00'::bytea, 0)",
    )
    .execute(&db.pool)
    .await
    .expect("plant a newer applied migration");

    let err = PgStore::connect(&db.url, &db.identity)
        .await
        .expect_err("a newer schema is refused, not adopted");
    match &err {
        StoreError::Backend(text) => assert!(
            text.contains("schema is newer"),
            "the refusal names the reason, got {text}"
        ),
        other => panic!("expected StoreError::Backend, got {other:?}"),
    }

    db.drop_db().await;
}

#[tokio::test]
async fn a_checksum_mismatch_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\xdeadbeef'::bytea WHERE version = 1")
        .execute(&db.pool)
        .await
        .expect("corrupt the recorded checksum");

    let err = PgStore::connect(&db.url, &db.identity)
        .await
        .expect_err("a modified migration is refused");
    match &err {
        StoreError::Backend(text) => assert!(
            text.contains("checksum"),
            "the refusal names the reason, got {text}"
        ),
        other => panic!("expected StoreError::Backend, got {other:?}"),
    }

    db.drop_db().await;
}

/// Plants `value` as the target, over whatever is stored: another box's newer build, or a hand
/// edit.
async fn plant_target(pool: &sqlx::PgPool, value: serde_json::Value) {
    sqlx::query(
        "INSERT INTO app_setting (key, value) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(TARGET_VERSION_KEY)
    .bind(value)
    .execute(pool)
    .await
    .expect("plant a target version");
}

/// How many tables the `public` schema holds.
async fn public_tables(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")
        .fetch_one(pool)
        .await
        .expect("count the public tables")
}

/// MOD-40 plan D8, `R-STO-5` as amended: a headless connect over a pending schema refuses with
/// the count and applies nothing, and over a database with no migrations table it does not even
/// create one (blueprint F-22: a role without `CREATE` could not).
#[tokio::test]
async fn a_headless_connect_never_migrates() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    assert_eq!(
        db.migrations_at_connect,
        MigrationState::Pending(67),
        "sixty-seven embedded migrations, through MOD-47 M3's 0067_run_collect_bundle.sql"
    );

    let refused = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect_err("a pending schema is refused");
    assert_eq!(
        refused,
        HeadlessError::MigrationsPending(67),
        "every one of the sixty-seven, through MOD-47 M3's 0067_run_collect_bundle.sql, is pending"
    );
    assert_eq!(
        common::count(&db.pool, "_sqlx_migrations").await,
        0,
        "a headless connect applies nothing"
    );
    assert_eq!(
        public_tables(&db.pool).await,
        1,
        "a headless connect applies nothing: the bookkeeping table the TUI's connect made is all"
    );

    sqlx::query("DROP TABLE _sqlx_migrations")
        .execute(&db.pool)
        .await
        .expect("drop the bookkeeping table");
    let refused = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect_err("no migrations table is every migration pending");
    assert_eq!(
        refused,
        HeadlessError::MigrationsPending(67),
        "every one of the sixty-seven, through MOD-47 M3's 0067_run_collect_bundle.sql, is pending"
    );
    let absent: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NULL")
        .fetch_one(&db.pool)
        .await
        .expect("ask for the bookkeeping table");
    assert!(
        absent,
        "it does not even create the bookkeeping table (blueprint F-22)"
    );
    assert_eq!(
        public_tables(&db.pool).await,
        0,
        "the schema is still empty"
    );

    db.drop_db().await;
}

/// MOD-40 plan D8: a headless connect refuses what `PgStore::connect` refuses, a newer, dirty or
/// drifted schema, and refuses it before the bootstrap writes anything (blueprint B19).
#[tokio::test]
async fn a_headless_connect_refuses_a_newer_schema() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let boxes = common::count(&db.pool, "box").await;
    let stranger = identity::Identity {
        box_id: BoxId::new(),
        hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
    };
    let refusal = |why: &'static str| {
        let (url, stranger) = (db.url.clone(), stranger.clone());
        async move {
            match PgStore::connect_headless(&url, &stranger, HEADLESS_WAIT, PoolSize::TUI).await {
                Err(HeadlessError::Store(StoreError::Backend(text))) => text,
                other => panic!("expected a store refusal ({why}), got {other:?}"),
            }
        }
    };

    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from a newer htui', true, '\\x00'::bytea, 0)",
    )
    .execute(&db.pool)
    .await
    .expect("plant a newer applied migration");
    let text = refusal("newer").await;
    assert!(text.contains("schema is newer"), "got {text}");
    assert_eq!(
        common::count(&db.pool, "box").await,
        boxes,
        "refused before the bootstrap"
    );
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 9999")
        .execute(&db.pool)
        .await
        .expect("remove the newer migration");

    sqlx::query("UPDATE _sqlx_migrations SET success = false WHERE version = 7")
        .execute(&db.pool)
        .await
        .expect("mark the last migration dirty");
    let text = refusal("dirty").await;
    assert!(text.contains("partially applied"), "got {text}");
    assert_eq!(
        common::count(&db.pool, "box").await,
        boxes,
        "refused before the bootstrap"
    );
    sqlx::query("UPDATE _sqlx_migrations SET success = true WHERE version = 7")
        .execute(&db.pool)
        .await
        .expect("mark it clean again");

    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\xdeadbeef'::bytea WHERE version = 1")
        .execute(&db.pool)
        .await
        .expect("corrupt the recorded checksum");
    let text = refusal("drifted").await;
    assert!(text.contains("checksum"), "got {text}");
    assert_eq!(
        common::count(&db.pool, "box").await,
        boxes,
        "refused before the bootstrap"
    );

    db.drop_db().await;
}

/// MOD-40 plan D9, blueprint B17, B18: every `apply_migrations` raises the target to this build
/// and never lowers it; a malformed or deleted target is written afresh.
#[tokio::test]
async fn applying_migrations_raises_the_target_and_never_lowers_it() {
    let Some(mut db) = common::bare_db().await else {
        return;
    };

    db.store
        .apply_migrations()
        .await
        .expect("apply the embedded migrations");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "the first migrator writes its version"
    );
    assert_eq!(db.store.below_target(), None);

    plant_target(&db.pool, json!("0.0.1")).await;
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(target(&db.pool).await, Some(json!(HTUI_VERSION)), "raised");
    assert_eq!(db.store.below_target(), None);

    plant_target(&db.pool, json!("99.0.0")).await;
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(
        target(&db.pool).await,
        Some(json!("99.0.0")),
        "never lowered"
    );
    assert_eq!(
        db.store.below_target(),
        Some("99.0.0"),
        "a migrator below the target knows it"
    );

    plant_target(&db.pool, json!(42)).await;
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "a malformed target is replaced (blueprint B18)"
    );
    assert_eq!(db.store.below_target(), None);

    sqlx::query("DELETE FROM app_setting WHERE key = $1")
        .bind(TARGET_VERSION_KEY)
        .execute(&db.pool)
        .await
        .expect("delete the target by hand");
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "re-inserted"
    );

    assert_eq!(
        common::count(&db.pool, "_sqlx_migrations").await,
        67,
        "the later applies migrate nothing: the sixty-seven embedded migrations (through MOD-47 M3's 0067_run_collect_bundle.sql) are applied once"
    );

    db.drop_db().await;
}

/// MOD-125 M4 plan D9 (M2 review H1): applying `0037` raises a `0.1.0` target to this build, so a
/// `0.1.0` worker meets `BelowTarget` from then on.
///
/// The target rises only in `apply_migrations`, which the TUI runs only over a pending schema, so
/// a database is raised to `0.2.0` only by applying a migration with a `0.2.0` build: `0033` to
/// `0036` did on `main`, `0037` does on any database still below. The version bump alone refused
/// no `0.1.0` worker.
#[tokio::test]
async fn migration_0037_raises_a_0_1_0_target_so_an_old_worker_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // A database a `0.1.0` build migrated through `0036`: its target, and `0037` not applied.
    plant_target(&db.pool, json!("0.1.0")).await;
    sqlx::query("DROP INDEX idx_run_stopped_box")
        .execute(&db.pool)
        .await
        .expect("roll 0037's index back by hand");
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 37")
        .execute(&db.pool)
        .await
        .expect("roll 0037's bookkeeping row back by hand");

    let mut connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI connect over the rolled-back schema");
    assert_eq!(
        connected.migrations,
        MigrationState::Pending(1),
        "0037_stopped_run_index.sql alone is pending"
    );
    assert_eq!(
        connected.store.below_target(),
        None,
        "this build is above a 0.1.0 target"
    );
    assert_eq!(
        target(&db.pool).await,
        Some(json!("0.1.0")),
        "a connect raises nothing"
    );

    connected
        .store
        .apply_migrations()
        .await
        .expect("apply 0037");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "applying 0037 raises the target to this build"
    );
    let version = |text: &str| -> Vec<u64> {
        text.split('.')
            .map(|part| part.parse().expect("a numeric version part"))
            .collect()
    };
    assert!(
        version(HTUI_VERSION) > version("0.1.0"),
        "this build ({HTUI_VERSION}) is above 0.1.0, so a 0.1.0 headless process now meets \
         BelowTarget (headless_checks refuses below the target)"
    );

    let headless = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect("a headless connect at this build still connects");
    assert_eq!(headless.below_target(), None);

    headless.pool().close().await;
    connected.store.pool().close().await;
    db.drop_db().await;
}

/// MOD-40 plan D9, PRD D3: a headless process below the target refuses before it registers, and
/// refuses a target that is not a version; at or above it, it connects as `connect` does.
#[tokio::test]
async fn a_headless_connect_below_the_target_refuses() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let stranger = identity::Identity {
        box_id: BoxId::new(),
        hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
    };
    let registered = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM box WHERE id = $1")
            .bind(stranger.box_id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("count the stranger's box rows")
    };

    plant_target(&db.pool, json!("99.0.0")).await;
    let refused = PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect_err("a build below the target is refused");
    assert_eq!(
        refused,
        HeadlessError::BelowTarget {
            ours: HTUI_VERSION.into(),
            target: "99.0.0".into(),
        }
    );
    assert_eq!(
        registered().await,
        0,
        "refused before the bootstrap: nothing registered"
    );

    plant_target(&db.pool, json!("banana")).await;
    match PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI).await {
        Err(HeadlessError::Store(StoreError::Backend(text))) => assert!(
            text.contains("htui_target_version") && text.contains("not a version"),
            "the refusal names the key and the reason, got {text}"
        ),
        other => panic!("a headless process never guesses a malformed target, got {other:?}"),
    }
    assert_eq!(registered().await, 0, "refused before the bootstrap");

    plant_target(&db.pool, json!(HTUI_VERSION)).await;
    let store = PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect("at the target a headless process connects");
    assert_eq!(
        store.this_box(),
        stranger.box_id,
        "at the target it connects and registers as `connect` does"
    );
    assert_eq!(store.below_target(), None);

    plant_target(&db.pool, json!("0.0.1")).await;
    PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect("above the target a headless process connects");

    db.drop_db().await;
}

/// MOD-41 PRD D7: a headless pool holds exactly the connections its caller asked for, not the
/// TUI's eight (blueprint §13.4).
#[tokio::test]
async fn a_headless_pool_honours_its_size() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let store =
        PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::clamped(3))
            .await
            .expect("a headless connect over an up-to-date schema");
    assert_eq!(
        store.pool().options().get_max_connections(),
        3,
        "the pool is the size `--pool-size` asked for"
    );
    store.pool().close().await;

    db.drop_db().await;
}

/// MOD-41 PRD D7: `--pool-size` is clamped to `2..=8` before the pool is built, so a real connect
/// never holds fewer than two connections or more than the TUI's eight (blueprint §13.4).
#[tokio::test]
async fn a_headless_pool_is_clamped() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    for (requested, used) in [(1, PoolSize::MIN), (64, PoolSize::MAX)] {
        let size = PoolSize::clamped(requested);
        assert_eq!(size.get(), used, "{requested} is clamped to {used}");
        let store = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, size)
            .await
            .expect("a headless connect over an up-to-date schema");
        assert_eq!(
            store.pool().options().get_max_connections(),
            used,
            "a pool of {requested} is built with {used} connections"
        );
        store.pool().close().await;
    }

    db.drop_db().await;
}

/// MOD-40 plan D9, PRD D3: a TUI below the target connects, runs and records the target; at it,
/// or over a malformed one, there is nothing to say (blueprint B18).
#[tokio::test]
async fn a_tui_connect_below_the_target_reports_it() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    plant_target(&db.pool, json!("99.0.0")).await;
    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI below the target connects");
    assert_eq!(connected.migrations, MigrationState::UpToDate);
    assert_eq!(
        connected.store.below_target(),
        Some("99.0.0"),
        "a TUI runs below the target and knows it (PRD D3)"
    );

    plant_target(&db.pool, json!(HTUI_VERSION)).await;
    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI at the target connects");
    assert_eq!(connected.store.below_target(), None);

    plant_target(&db.pool, json!(42)).await;
    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI over a malformed target connects");
    assert_eq!(
        connected.store.below_target(),
        None,
        "a TUI ignores a malformed target (blueprint B18)"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn the_trigger_bumps_updated_at_on_update_only() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // The smallest FK chain that reaches `item`: project -> step_graph -> item_kind -> item.
    let user = db.store.this_user().as_uuid();
    let project = uuid::Uuid::now_v7();
    let graph = uuid::Uuid::now_v7();
    let kind = uuid::Uuid::now_v7();
    let item = uuid::Uuid::now_v7();
    let stamp = chrono::DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
        .expect("a literal RFC-3339 timestamp")
        .with_timezone(&chrono::Utc);

    sqlx::query("INSERT INTO project (id, slug, name, created_by) VALUES ($1, 'trg', 'Trg', $2)")
        .bind(project)
        .bind(user)
        .execute(&db.pool)
        .await
        .expect("insert project");
    sqlx::query("INSERT INTO step_graph (id, project_id, name) VALUES ($1, $2, 'default')")
        .bind(graph)
        .bind(project)
        .execute(&db.pool)
        .await
        .expect("insert step_graph");
    sqlx::query(
        "INSERT INTO item_kind (id, project_id, prefix, name, default_graph_id) \
         VALUES ($1, $2, 'TRG', 'trigger', $3)",
    )
    .bind(kind)
    .bind(project)
    .bind(graph)
    .execute(&db.pool)
    .await
    .expect("insert item_kind");
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, created_by, \
         created_at, updated_at) VALUES ($1, $2, $3, 'TRG', 1, 'before', $4, $5, $5)",
    )
    .bind(item)
    .bind(project)
    .bind(kind)
    .bind(user)
    .bind(stamp)
    .execute(&db.pool)
    .await
    .expect("insert item");

    let inserted: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item WHERE id = $1")
            .bind(item)
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");
    assert_eq!(
        inserted, stamp,
        "the BEFORE UPDATE trigger leaves an explicit INSERT timestamp alone"
    );

    sqlx::query("UPDATE item SET title = 'after' WHERE id = $1")
        .bind(item)
        .execute(&db.pool)
        .await
        .expect("update item");
    let updated: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item WHERE id = $1")
            .bind(item)
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");
    assert!(
        updated > inserted,
        "every UPDATE gets clock_timestamp(), which is what the cache cursor rides on"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn seed_is_idempotent() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // `apply_migrations` already seeded once; this is the second and third pass.
    let first = db.store.seed_if_empty().await.expect("seed once more");
    let second = db.store.seed_if_empty().await.expect("and again");
    assert_eq!(first, second, "seeding twice yields the same app_user");
    assert_eq!(
        first,
        db.store.this_user(),
        "the store points at the seeded user"
    );

    assert_eq!(common::count(&db.pool, "app_user").await, 1, "one app_user");
    assert_eq!(
        common::count(&db.pool, "capability_tag").await,
        10,
        "the ten seeded capability tags of §5.10"
    );
    assert_eq!(
        common::count(&db.pool, "app_setting").await,
        25,
        "cache_refresh_seconds, cache_overlap_seconds and ANA-5's ten, plus the twelve ANA-2 §5.4 \
         defaults `0003_orchestration.sql` seeds — none of which collides with the twelve before \
         it, and all of which survive the second and third seed pass unchanged — plus the \
         `htui_target_version` row `apply_migrations` writes (MOD-40 plan D9; moved from 24), \
         which no seed pass touches"
    );
    // MOD-6 left this at zero because `agent.launch`'s shape was still ANA-4's to settle. It is
    // settled (§5.1, §5.3), so MOD-2 seeds the rows and this asserts they arrive exactly once.
    assert_eq!(
        common::count(&db.pool, "agent").await,
        3,
        "the ANA-4 §5.3 agent rows as MOD-2 amended them, and no duplicate from the second and \
         third seed passes"
    );

    let agents = db.store.agents().await.expect("the registry reads");
    let names: Vec<&str> = agents
        .iter()
        .map(|summary| summary.agent.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["agy", "claude", "claude-cli"],
        "every seed, ordered by name"
    );
    for summary in &agents {
        assert!(
            summary.on_box.is_none(),
            "{}: nothing is probed until milestone 5",
            summary.agent.name
        );
        assert!(summary.agent.enabled, "{}", summary.agent.name);
        assert_eq!(
            summary.agent.launch["command"].as_str().map(str::is_empty),
            Some(false),
            "{}: the launch row survives the JSONB round trip",
            summary.agent.name
        );
    }

    let seeded: bool = sqlx::query_scalar("SELECT bool_and(seeded) FROM capability_tag")
        .fetch_one(&db.pool)
        .await
        .expect("read capability_tag.seeded");
    assert!(seeded, "every seeded tag is marked as such");

    db.drop_db().await;
}

/// MOD-2 D88: a database that was seeded before a row existed gains it on the next pass, and an
/// operator's edit to a row that is already there survives.
///
/// The guard `seed_if_empty_as` used to carry was "insert nothing unless the `agent` table is
/// empty", which meant every box that had ever launched — which is every real box — would never
/// see a row added by a later milestone, and the feature would be verifiable only on a fresh
/// database. The guard is now `ON CONFLICT (name) DO NOTHING` alone, which is a *name*-keyed
/// top-up: it adds the names the table lacks and touches nothing it already holds. That is what
/// the second half asserts, because it is the reason the empty-table guard existed — a maintainer
/// who disabled a row has decided something, and a later seed pass must not undo it.
///
/// The price, accepted at CONFIRM: a row the maintainer *deleted* comes back. MOD-23's model is
/// `enabled = false`, not deletion, so the exposure is one row on a screen that can disable it.
#[tokio::test]
async fn a_seeded_database_gains_a_later_row_and_keeps_an_operator_edit() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // The state every real box is in: seeded once, under an older `seed_rows` that knew two names,
    // and then edited. `enabled = false` is MOD-23's disable, written here in SQL because the
    // editor is not built yet.
    sqlx::query("DELETE FROM agent WHERE name = 'claude-cli'")
        .execute(&db.pool)
        .await
        .expect("wind the registry back to the two rows an older build seeded");
    sqlx::query("UPDATE agent SET enabled = false WHERE name = 'agy'")
        .execute(&db.pool)
        .await
        .expect("an operator disables a row");
    assert_eq!(
        common::count(&db.pool, "agent").await,
        2,
        "two rows, one off"
    );

    db.store.seed_if_empty().await.expect("the next seed pass");

    let agents = db.store.agents().await.expect("the registry reads");
    let names: Vec<&str> = agents
        .iter()
        .map(|summary| summary.agent.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["agy", "claude", "claude-cli"],
        "a non-empty table still gains the name it lacks"
    );

    let disabled = agents
        .iter()
        .find(|summary| summary.agent.name == "agy")
        .expect("the disabled row is still there");
    assert!(
        !disabled.agent.enabled,
        "`ON CONFLICT (name) DO NOTHING`: a row the operator edited is not re-seeded over"
    );

    // And it is still idempotent: a third pass adds nothing.
    db.store.seed_if_empty().await.expect("and once more");
    assert_eq!(common::count(&db.pool, "agent").await, 3);

    db.drop_db().await;
}

/// MOD-26 plan D7: the persona seeds are the agent loop's name-keyed top-up. A fresh database
/// holds `architect` and `reviewer`; a later pass brings back a deleted seed and leaves an
/// operator's edit to the other alone (`ON CONFLICT (name) DO NOTHING`).
#[tokio::test]
async fn seeding_adds_both_personas_once_and_keeps_an_operator_edit() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let rows = |pool: sqlx::PgPool| async move {
        sqlx::query_as::<_, (String, String)>(
            "SELECT name, body FROM persona ORDER BY name COLLATE \"C\"",
        )
        .fetch_all(&pool)
        .await
        .expect("read the persona registry")
    };

    let seeded = rows(db.pool.clone()).await;
    assert_eq!(
        seeded
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["architect", "reviewer"],
        "a fresh database holds both seed personas"
    );

    sqlx::query("UPDATE persona SET body = 'You review, briefly.' WHERE name = 'reviewer'")
        .execute(&db.pool)
        .await
        .expect("an operator edits a seed");
    sqlx::query("DELETE FROM persona WHERE name = 'architect'")
        .execute(&db.pool)
        .await
        .expect("an operator deletes the other");

    db.store.seed_if_empty().await.expect("the next seed pass");
    let again = rows(db.pool.clone()).await;
    assert_eq!(
        again
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["architect", "reviewer"],
        "the deleted seed is back, and nothing is doubled"
    );
    assert_eq!(
        again[0].1, seeded[0].1,
        "the returning seed carries its file's body"
    );
    assert_eq!(
        again[1].1, "You review, briefly.",
        "`ON CONFLICT (name) DO NOTHING`: the operator's edit survives"
    );

    db.drop_db().await;
}

/// `R-USR-2`: one `app_user`, however many boxes and whatever their OS user is called.
///
/// The seed name is injected rather than pushed through `USERNAME` / `USER` so the case does not
/// mutate the process environment other tests read.
#[tokio::test]
async fn a_second_box_under_another_os_user_name_seeds_no_second_app_user() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let seeded = db.store.this_user();

    // Another box: another `box.toml` identity, another hostname, another OS user name.
    let elsewhere = identity::Identity {
        box_id: BoxId::new(),
        hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
    };
    let second = PgStore::connect(&db.url, &elsewhere)
        .await
        .expect("a second box connects to the same database")
        .store;
    let adopted = second
        .seed_if_empty_as("another-os-user")
        .await
        .expect("seed from the second box");

    assert_eq!(
        common::count(&db.pool, "app_user").await,
        1,
        "a differently named OS user must not seed a second app_user (R-USR-2)"
    );
    assert_eq!(
        adopted, seeded,
        "the second box adopts the row the first one seeded"
    );
    assert_eq!(
        second.this_user(),
        seeded,
        "and both stores answer the same app_user"
    );

    db.drop_db().await;
}

/// `R-USR-2` again, with the two first-ever connects *overlapping* rather than ordered.
///
/// `INSERT ... WHERE NOT EXISTS` does not serialise under READ COMMITTED: both statements read a
/// snapshot taken when they started, both find `app_user` empty and both insert, and two differing
/// names slip past `ON CONFLICT (name)`. `seed_if_empty_as` therefore locks `app_user` in SHARE
/// ROW EXCLUSIVE as its transaction's first statement. Each round empties `app_user` - and the
/// `box` rows that reference it - so both seeds race for a genuinely first-ever database; ten of
/// them, because one round losing the race is luck and ten is not.
#[tokio::test]
async fn two_overlapping_first_connects_seed_one_app_user() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let timeout = std::time::Duration::from_secs(10);
    let one = PgStore::connect_with(
        &db.url,
        &identity::Identity {
            box_id: BoxId::new(),
            hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
        },
        timeout,
    )
    .await
    .expect("the first box connects")
    .store;
    let two = PgStore::connect_with(
        &db.url,
        &identity::Identity {
            box_id: BoxId::new(),
            hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
        },
        timeout,
    )
    .await
    .expect("the second box connects")
    .store;

    for round in 0..10 {
        // `box.user_id` references `app_user`, so the boxes the two connects registered go first,
        // and so do the `mcp_server` rows the connects' tools seed authored (MOD-128 M1), their
        // links before them.
        sqlx::query("DELETE FROM box")
            .execute(&db.pool)
            .await
            .expect("clear box");
        sqlx::query("DELETE FROM bundle_entry")
            .execute(&db.pool)
            .await
            .expect("clear bundle_entry and its links");
        sqlx::query("DELETE FROM mcp_server")
            .execute(&db.pool)
            .await
            .expect("clear mcp_server");
        sqlx::query("DELETE FROM app_user")
            .execute(&db.pool)
            .await
            .expect("clear app_user");

        let (first, second) = tokio::join!(
            one.seed_if_empty_as("os-user-one"),
            two.seed_if_empty_as("os-user-two"),
        );
        let first = first.expect("the first seed succeeds");
        let second = second.expect("the second seed succeeds");

        assert_eq!(
            common::count(&db.pool, "app_user").await,
            1,
            "round {round}: two overlapping first connects must seed one app_user (R-USR-2)"
        );
        assert_eq!(
            first, second,
            "round {round}: whichever seed lost the race adopts the row the other one wrote"
        );
    }

    one.pool().close().await;
    two.pool().close().await;
    db.drop_db().await;
}

/// MOD-7 D2: the row is keyed on the `box.toml` id. The hostname is a display field, so a second
/// id on the same hostname is a second box rather than the first one's row (ANA-16 C4).
#[tokio::test]
async fn register_box_keys_on_the_id() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let hostname = format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple());
    let first = identity::Identity {
        box_id: BoxId::new(),
        hostname: hostname.clone(),
    };
    let registered = db
        .store
        .register_box(&first, None)
        .await
        .expect("register a new box");
    assert_eq!(
        registered,
        Registration::New,
        "a first registration inserts"
    );
    assert_eq!(
        registered.box_id(first.box_id),
        first.box_id,
        "and keeps its id"
    );

    let second = identity::Identity {
        box_id: BoxId::new(),
        hostname: hostname.clone(),
    };
    let again = db
        .store
        .register_box(&second, None)
        .await
        .expect("register the same hostname under another id");
    assert_eq!(
        again,
        Registration::New,
        "another id is another box, whatever its hostname (MOD-7 D2)"
    );

    assert_eq!(
        db.store.identity().box_id,
        db.store.this_box(),
        "the store carries the id registration answered"
    );

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM box WHERE hostname = $1")
        .bind(&hostname)
        .fetch_one(&db.pool)
        .await
        .expect("count box rows");
    assert_eq!(rows, 2, "two ids on one hostname are two rows");

    let family: String = sqlx::query("SELECT os_family, htui_version FROM box WHERE id = $1")
        .bind(second.box_id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the box row")
        .get("os_family");
    assert!(
        OsFamily::ALL.iter().any(|f| f.as_str() == family),
        "os_family is one of the three CHECK values, got {family}"
    );

    // The caller-side half: `box.toml` is rewritten to the id registration answered.
    let root = tempfile::tempdir().expect("a temp config root");
    let answered = again.box_id(second.box_id);
    identity::store(
        root.path(),
        &identity::Identity {
            box_id: answered,
            hostname,
        },
    )
    .expect("write box.toml");
    assert_eq!(
        identity::load_or_mint(root.path())
            .expect("read box.toml")
            .box_id,
        answered,
        "the answered id is what the next launch reads"
    );

    db.drop_db().await;
}

/// MOD-7 blueprint §3.1: `0005_box_identity.sql` drops the hostname key and adds three columns,
/// the two hashes guarded by a lowercase-hex `CHECK`.
#[tokio::test]
async fn the_0005_migration_drops_the_hostname_key_and_adds_three_columns() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let key: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_constraint WHERE conname = 'box_user_id_hostname_key'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("read pg_constraint");
    assert_eq!(key, 0, "the (user_id, hostname) key is gone");

    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'box' \
           AND column_name IN ('machine_fingerprint', 'edit_version', 'probe_spec_digest') \
         ORDER BY 1",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read information_schema.columns");
    assert_eq!(
        columns,
        vec!["edit_version", "machine_fingerprint", "probe_spec_digest"],
        "the three MOD-7 columns exist"
    );

    for column in ["machine_fingerprint", "probe_spec_digest"] {
        let err = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE box SET {column} = 'RAW' WHERE id = $1"
        )))
        .bind(db.store.this_box().as_uuid())
        .execute(&db.pool)
        .await
        .expect_err("a value that is not 64 lowercase hex is refused");
        let code = err
            .as_database_error()
            .and_then(|e| e.code())
            .map(|c| c.into_owned());
        assert_eq!(
            code.as_deref(),
            Some("23514"),
            "{column}'s CHECK refuses it: {err}"
        );
    }

    let edit_version: i32 = sqlx::query_scalar("SELECT edit_version FROM box WHERE id = $1")
        .bind(db.store.this_box().as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read edit_version");
    assert_eq!(edit_version, 0, "edit_version defaults to 0");

    db.drop_db().await;
}

#[cfg(feature = "demo")]
#[tokio::test]
async fn load_demo_round_trips_a_count_per_table() {
    let Some(mut db) = common::fresh_db().await else {
        return;
    };

    // `fresh_db` already seeded one `app_user` and registered this box, so the assertion is on the
    // delta the fixture adds, table by table - which is what "a count per table" has to mean once
    // seeding runs first (§5.10 before §G).
    let tables = [
        "app_user",
        "box",
        "workspace",
        "project",
        "workspace_project",
        "agent",
        "persona",
        "step_graph",
        "step_graph_phase",
        "step_graph_edge",
        "prompt_template",
        "item_kind",
        "item_key_counter",
        "item",
        "item_revision",
        "item_link",
        "item_note",
        "document",
        "run",
        "run_step",
        "session_event",
        "requirement_spec",
        "requirement_area",
        "requirement_key_counter",
        "requirement",
        "requirement_child_counter",
        "requirement_revision",
        "item_requirement",
    ];
    let mut before = Vec::new();
    for table in tables {
        before.push(common::count(&db.pool, table).await);
    }

    let data = htui_core::fixtures::demo_data();
    db.store.load_demo(&data).await.expect("load the fixture");

    assert_eq!(
        data.edges.len(),
        46,
        "fourteen default edges per project (MOD-137 D9), two per scope row (MOD-147 D5)"
    );
    let expected: [(&str, usize); 28] = [
        ("app_user", data.users.len()),
        ("box", data.boxes.len()),
        ("workspace", data.workspaces.len()),
        ("project", data.projects.len()),
        ("workspace_project", data.workspace_projects.len()),
        ("agent", data.agents.len()),
        ("persona", data.personas.len()),
        ("step_graph", data.graphs.len()),
        ("step_graph_phase", data.phases.len()),
        ("step_graph_edge", data.edges.len()),
        ("prompt_template", data.templates.len()),
        ("item_kind", data.kinds.len()),
        ("item_key_counter", data.item_key_counter.len()),
        ("item", data.items.len()),
        ("item_revision", data.revisions.len()),
        ("item_link", data.links.len()),
        ("item_note", data.notes.len()),
        ("document", data.documents.len()),
        ("run", data.runs.len()),
        ("run_step", data.steps.len()),
        ("session_event", data.events.len()),
        ("requirement_spec", data.requirement_specs.len()),
        ("requirement_area", data.requirement_areas.len()),
        (
            "requirement_key_counter",
            data.requirement_key_counter.len(),
        ),
        ("requirement", data.requirements.len()),
        (
            "requirement_child_counter",
            data.requirement_child_counter.len(),
        ),
        ("requirement_revision", data.requirement_revisions.len()),
        ("item_requirement", data.item_requirements.len()),
    ];
    // MOD-38 blueprint §8: the requirement set's own sizes, pinned so a fixture edit that drops a
    // row is loud here and not only a smaller delta. The citation tombstone is a row too.
    assert_eq!(
        [
            data.requirement_specs.len(),
            data.requirement_areas.len(),
            data.requirement_key_counter.len(),
            data.requirements.len(),
            data.requirement_child_counter.len(),
            data.requirement_revisions.len(),
            data.item_requirements.len(),
        ],
        [1, 4, 4, 8, 2, 9, 6],
        "spec, areas, counters, requirements, child counters (MOD-118 M1 D15), revisions, \
         citations"
    );

    for (i, (table, len)) in expected.iter().enumerate() {
        let after = common::count(&db.pool, table).await;
        let expected_rows = i64::try_from(*len).expect("a fixture vector fits in i64");

        if *table == "agent" || *table == "persona" {
            // `agent` and `persona` are the two tables the fixture *replaces* rather than adds
            // to: `seed_if_empty_as` has already put the seed rows there (MOD-2's agents, MOD-26
            // D7's `reviewer` and `architect`), and the fixture carries the same names under its
            // own ids, so `load_demo` deletes them by name first. The delta is therefore zero and
            // the absolute count is what carries meaning.
            assert_eq!(before[i], expected_rows, "the seed put `{table}`'s rows in");
            assert_eq!(
                after, expected_rows,
                "`{table}` holds the fixture's rows, not the seed's plus the fixture's"
            );
            continue;
        }

        assert_eq!(
            after - before[i],
            expected_rows,
            "`{table}` holds one row per DemoData entry"
        );
    }

    assert_eq!(
        db.store.this_box(),
        data.this_box.expect("the fixture names a box"),
        "load_demo points the store at the fixture's box, as MemStore::from_demo does"
    );
    assert_eq!(
        db.store.this_user(),
        data.users.first().expect("the fixture has a user").id,
        "and at the fixture's author"
    );

    // The generated column is computed, never inserted (blueprint C.5).
    let mismatched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM item WHERE key <> key_prefix || '-' || key_number::text",
    )
    .fetch_one(&db.pool)
    .await
    .expect("check the generated key column");
    assert_eq!(mismatched, 0, "item.key is GENERATED ALWAYS");

    db.drop_db().await;
}

#[test]
fn box_toml_mint_is_stable_across_two_reads() {
    let root = tempfile::tempdir().expect("a temp config root");

    let first = identity::load_or_mint(root.path()).expect("mint box.toml");
    let second = identity::load_or_mint(root.path()).expect("read it back");

    assert_eq!(
        first, second,
        "the box identity is minted once and never re-minted (D6)"
    );
    assert!(
        root.path().join("box.toml").is_file(),
        "minting writes the file"
    );
    assert!(
        !first.hostname.is_empty(),
        "the hostname is recorded alongside the id"
    );
}

#[test]
fn db_fingerprint_is_stable_and_credential_free() {
    let a = identity::db_fingerprint("postgres://alice:secret@db.example:5433/htui");
    let b = identity::db_fingerprint("postgres://bob:other@db.example:5433/htui");
    let c = identity::db_fingerprint("postgres://alice:secret@db.example:5433/other");

    assert_eq!(a, b, "only host, port and dbname are hashed (ANA-9 §4.4)");
    assert_ne!(
        a, c,
        "a different database gets a different cache directory"
    );
    assert_eq!(a.len(), 64, "lowercase hex sha256");
    assert!(
        a.chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_uppercase())
    );
    assert!(
        !identity::db_fingerprint("not a dsn").is_empty(),
        "a DSN that does not parse still gets a stable directory instead of a panic"
    );
}

/// Blueprint H.8 and A.6: the derives `htui-core`'s `sqlx` feature adds are a run-time contract,
/// not a compile-time one - a missing `#[sqlx(type_name = "text")]` compiles and then fails to
/// decode. T2 leans on both, so T1 proves them.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_core_sqlx_derives_decode_against_text_and_uuid_columns() {
    use htui_core::model::{ItemId, Status};

    let Some(db) = common::demo_db().await else {
        return;
    };

    let statuses: Vec<Status> =
        sqlx::query_scalar("SELECT status FROM item ORDER BY key_prefix, key_number")
            .fetch_all(&db.pool)
            .await
            .expect("a str_enum! enum decodes from a TEXT column (H.8)");
    assert!(!statuses.is_empty(), "the fixture has items");

    let ids: Vec<ItemId> = sqlx::query_scalar("SELECT id FROM item")
        .fetch_all(&db.pool)
        .await
        .expect("a transparent ID newtype decodes from a UUID column (A.6)");
    assert_eq!(ids.len(), statuses.len());

    db.drop_db().await;
}

/// MOD-37 milestone 5 (R-48): `0014_run_step_opening.sql`'s `run_step.opening` admits exactly
/// `resumed`, `handoff` and `resume_failed`, and `NULL`; anything else trips its CHECK.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_opening_column_admits_three_values_and_null() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let set = |opening: Option<&'static str>| {
        sqlx::query("UPDATE run_step SET opening = $2 WHERE id = $1")
            .bind(ids::STEP_IMPL.as_uuid())
            .bind(opening)
            .execute(&db.pool)
    };

    for opening in ["resumed", "handoff", "resume_failed"] {
        let done = set(Some(opening))
            .await
            .unwrap_or_else(|err| panic!("`{opening}` is admitted: {err}"));
        assert_eq!(done.rows_affected(), 1, "`{opening}` lands on the step");
    }
    let err = set(Some("bogus"))
        .await
        .expect_err("a value outside the three is refused");
    let code = err
        .as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.into_owned());
    assert_eq!(
        code.as_deref(),
        Some("23514"),
        "the opening CHECK refuses it: {err}"
    );
    set(None).await.expect("NULL is admitted");

    db.drop_db().await;
}

/// MOD-138 M2 D5 (`0025_run_step_branch.sql`): `run_step.branch` admits `NULL` and a JSON object
/// whose every member is a boolean (the empty object included); `chk_run_step_branch` refuses
/// any other shape.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_branch_column_admits_an_object_of_booleans_and_null() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let set = |branch: Option<serde_json::Value>| {
        sqlx::query("UPDATE run_step SET branch = $2 WHERE id = $1")
            .bind(ids::STEP_IMPL.as_uuid())
            .bind(branch)
            .execute(&db.pool)
    };

    for branch in [
        json!({"deploy": true, "docs": false}),
        json!({"deploy": false}),
        json!({}),
    ] {
        let done = set(Some(branch.clone()))
            .await
            .unwrap_or_else(|err| panic!("`{branch}` is admitted: {err}"));
        assert_eq!(done.rows_affected(), 1, "`{branch}` lands on the step");
        let stored: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT branch FROM run_step WHERE id = $1")
                .bind(ids::STEP_IMPL.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("read the branch back");
        assert_eq!(stored, Some(branch.clone()), "`{branch}` reads back");
    }
    for branch in [
        json!({"deploy": 1}),
        json!({"deploy": null}),
        json!({"deploy": "true"}),
        json!({"deploy": {"nested": true}}),
        // A lax jsonpath unwraps an array member before its filter runs, so these two would pass
        // a CHECK written without `strict`.
        json!({"deploy": [true]}),
        json!({"deploy": []}),
        json!([true]),
        json!(true),
        json!("deploy"),
        json!(null),
    ] {
        let err = set(Some(branch.clone()))
            .await
            .expect_err("a value that is not an object of booleans is refused");
        let database = err.as_database_error();
        assert_eq!(
            database.and_then(|e| e.code()).as_deref(),
            Some("23514"),
            "`{branch}`: the branch CHECK refuses it: {err}"
        );
        assert_eq!(
            database.and_then(|e| e.constraint()),
            Some("chk_run_step_branch"),
            "`{branch}`: named by its constraint"
        );
    }
    set(None).await.expect("NULL is admitted");

    db.drop_db().await;
}

/// `PgStore::connect` takes its identity from the caller and does no file I/O of its own, so a test
/// never writes to the user's real config directory.
#[tokio::test]
async fn connect_writes_no_files_of_its_own() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let mut entries: Vec<String> = std::fs::read_dir(&db.config_root)
        .expect("the throwaway config root exists")
        .map(|e| {
            e.expect("a readable entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec![identity::BOX_FILE.to_owned()],
        "only the box.toml the harness minted; connect wrote nothing"
    );
    assert_eq!(
        db.store.this_box(),
        db.identity.box_id,
        "a first registration keeps the caller's id"
    );

    let root = db.config_root.clone();
    db.drop_db().await;
    assert!(!root.exists(), "drop_db removes the throwaway config root");
}
