//! The `registry` topic of `cache`.

use super::*;

// ------------------------------------------------------------------------------------------------
// The mirrored `agent` registry and the offline user (MOD-2 milestone 4, plan D31-D33)
// ------------------------------------------------------------------------------------------------

/// `agent` is unscoped, so the pass replaces it whole and names no cursor (D32).
#[tokio::test]
async fn a_pass_mirrors_the_agent_registry() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    let report = run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    assert_eq!(report.rows("agent"), 3, "the fixture's registry rows");

    let mirrored = cache.agents().await.expect("read the mirrored registry");
    assert_eq!(
        mirrored
            .iter()
            .map(|row| row.agent.name.as_str())
            .collect::<Vec<&str>>(),
        vec!["agy", "claude", "claude-cli"],
        "ordered by agent.name, as the Postgres read is",
    );
    assert!(
        mirrored.iter().all(|row| row.on_box.is_none()),
        "`agent_box` is not mirrored, so no row claims a probe it does not have (D31)",
    );
    assert_eq!(
        mirrored,
        MemStore::demo()
            .agents()
            .await
            .expect("the reference registry"),
        "column for column, what the reference store answers",
    );

    // A full replace, not an accumulation - and still no `cache_cursor` row anywhere.
    let second = run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("a second pass");
    assert_eq!(second.rows("agent"), 3);
    assert_eq!(
        mirror_count(cache.pool(), "agent").await,
        3,
        "the second pass replaced the rows rather than duplicating them",
    );
    let cursors: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cache_cursor WHERE table_name = 'agent'")
            .fetch_one(cache.pool())
            .await
            .expect("count the agent cursors");
    assert_eq!(
        cursors, 0,
        "an unscoped table is a full replace and rides no cursor (D32)",
    );
    assert_eq!(
        cache.agents().await.expect("read again"),
        mirrored,
        "and answers the same rows",
    );

    teardown(db, &[&cache]).await;
}

/// MOD-7 blueprint §3.5, R-13: a copied config directory carries a mirror holding the old box's
/// row, and `CacheStore::box_info` reads `ORDER BY id LIMIT 1`. A pass prunes every row but this
/// box's, so the top bar never shows another machine.
#[tokio::test]
async fn a_pass_keeps_only_this_box_in_the_mirror() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    let stray = htui_core::model::BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                          registered_at, last_seen_at, updated_at) \
         VALUES (?, ?, 'another-machine', 'linux', '', 'x86_64', '0.0.0', 0, 0, 0)",
    )
    .bind(stray.as_uuid().to_string())
    .bind(db.store.this_user().as_uuid().to_string())
    .execute(cache.pool())
    .await
    .expect("plant a stray box row in the mirror");
    assert_eq!(
        mirror_count(cache.pool(), "box").await,
        1,
        "only the stray so far"
    );

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    assert_eq!(
        mirror_count(cache.pool(), "box").await,
        1,
        "the pass leaves exactly one box row"
    );
    let id: String = sqlx::query_scalar("SELECT id FROM box")
        .fetch_one(cache.pool())
        .await
        .expect("read the mirrored box id");
    assert_eq!(
        uuid::Uuid::parse_str(&id).expect("a uuid"),
        ids::BOX.as_uuid(),
        "and it is this box's"
    );

    teardown(db, &[&cache]).await;
}

/// The registry read the offline arm answers from the mirror (D31).
#[tokio::test]
async fn an_offline_backend_lists_the_mirrored_registry() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    let listed = backend
        .agents()
        .await
        .expect("an offline registry read answers from the mirror");
    assert_eq!(
        listed
            .iter()
            .map(|row| row.agent.name.as_str())
            .collect::<Vec<&str>>(),
        vec!["agy", "claude", "claude-cli"],
    );
    assert!(listed.iter().all(|row| row.on_box.is_none()));
    assert!(
        !backend.is_writable(),
        "listing the registry did not make the server reachable: the re-dial ticker still fires",
    );

    teardown(db, &[&cache]).await;
}

/// `run.started_by` offline: the OS-derived name against the mirrored `app_user`, or `NotFound`
/// (D33). Never an invented author.
#[tokio::test]
async fn this_user_resolves_the_synced_name_and_refuses_an_unsynced_one() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;

    // This box's OS user, as `PgStore::seed_if_empty` would have named it. `ON CONFLICT` because
    // the fixture user may already carry that name on a maintainer's own machine.
    let os_name = identity::os_user_name();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING")
        .bind(UserId::new().as_uuid())
        .bind(&os_name)
        .execute(&db.pool)
        .await
        .expect("seed an app_user for this OS user");
    let expected: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM app_user WHERE name = $1 ORDER BY created_at, id LIMIT 1",
    )
    .bind(&os_name)
    .fetch_one(&db.pool)
    .await
    .expect("the row is there");

    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");

    let fixture_name = fixtures::demo_data().users[0].name.clone();
    assert_eq!(
        cache
            .user_named(&fixture_name)
            .await
            .expect("the fixture user is mirrored"),
        ids::USER,
    );
    assert_eq!(
        cache.this_user().await.expect("the OS user is mirrored"),
        UserId::from(expected),
        "the same name the online seed derives (D33)",
    );

    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    };
    assert_eq!(
        backend.this_user().await.expect("the offline arm agrees"),
        UserId::from(expected),
    );

    assert!(
        matches!(
            cache.user_named("nobody-this-box-ever-synced").await,
            Err(StoreError::NotFound {
                entity: "app_user",
                ..
            })
        ),
        "a name this box never synced is refused, not invented",
    );

    teardown(db, &[&cache]).await;
}

/// MOD-163 plan D7: `memory_entry` and `memory_entry_revision` are not mirrored, so the cache
/// answers both memory reads `None` ("not available here"). Cache-only rather than a `READ_CASES`
/// entry, because `MemStore` and `PgStore` answer `Some`. No database: a plain temp directory.
#[tokio::test]
async fn memory_is_not_mirrored_so_the_cache_answers_none() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let cache = CacheStore::open(dir.path(), "memory-not-mirrored", 1)
        .await
        .expect("open a fresh mirror");
    assert_eq!(
        cache.memory_entries(ids::PROJECT_HTUI, None).await,
        Ok(None)
    );
    assert_eq!(cache.memory_revisions(MemoryEntryId::new()).await, Ok(None));
    cache.close().await;
}
