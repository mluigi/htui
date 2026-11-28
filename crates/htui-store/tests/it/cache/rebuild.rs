//! The `rebuild` topic of `cache`.

use super::*;

// ------------------------------------------------------------------------------------------------
// Rebuild rules (§4.4, plan D8)
// ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_schema_version_change_rebuilds() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    assert!(mirror_count(cache.pool(), "item").await > 0);
    let built_at = cache.meta().await.expect("meta").built_at;
    cache.close().await;
    drop(cache);

    // Same directory, a newer Postgres schema: the file is thrown away, not migrated.
    let reopened = CacheStore::open(&db.config_root, "fingerprint-under-test", 2)
        .await
        .expect("reopen after a schema bump");
    for table in htui_store::cache::MIRRORED_TABLES {
        assert_eq!(
            mirror_count(reopened.pool(), table).await,
            0,
            "{table} is empty after a rebuild"
        );
    }
    assert_eq!(mirror_count(reopened.pool(), "cache_cursor").await, 0);
    let meta = reopened.meta().await.expect("meta");
    assert_eq!(meta.schema_version, 2, "cache_meta is reset, not patched");
    assert_eq!(meta.last_full_refresh_at, None);
    assert!(meta.built_at >= built_at, "the file was rebuilt");

    teardown(db, &[&reopened]).await;
}

/// The same rule as [`a_schema_version_change_rebuilds`], through `db_fingerprint`.
///
/// The recorded fingerprint is rewritten in place rather than the directory being changed: a
/// different directory would start empty anyway and would prove nothing about the check. This is
/// the case that matters - a file that *is* there but belongs to another server (§4.4).
#[tokio::test]
async fn a_fingerprint_change_rebuilds() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    assert!(mirror_count(cache.pool(), "item").await > 0);

    sqlx::query("UPDATE cache_meta SET value = 'some-other-server' WHERE key = 'db_fingerprint'")
        .execute(cache.pool())
        .await
        .expect("rewrite the recorded fingerprint");
    cache.close().await;
    drop(cache);

    let path = db
        .config_root
        .join("cache")
        .join("fingerprint-under-test")
        .join(htui_store::cache::CACHE_FILE);
    assert!(path.exists(), "the mirror is on disk before the reopen");

    let reopened = open_cache(&db).await;
    for table in htui_store::cache::MIRRORED_TABLES {
        assert_eq!(
            mirror_count(reopened.pool(), table).await,
            0,
            "{table} is empty after a rebuild"
        );
    }
    assert_eq!(mirror_count(reopened.pool(), "cache_cursor").await, 0);
    assert_eq!(
        reopened.meta().await.expect("meta").db_fingerprint,
        "fingerprint-under-test",
        "cache_meta is reset to the server this mirror now belongs to",
    );

    // A reopen that agrees on both keys keeps everything: the rebuild is a mismatch, not a ritual.
    reopened.close().await;
    drop(reopened);
    let again = open_cache(&db).await;
    assert_eq!(mirror_count(again.pool(), "item").await, 0);
    run_pass(&db.pool, &again, &all_projects(), &settings(&db, 20))
        .await
        .expect("refill");
    let refilled = mirror_count(again.pool(), "item").await;
    assert!(refilled > 0);
    again.close().await;
    drop(again);
    let third = open_cache(&db).await;
    assert_eq!(
        mirror_count(third.pool(), "item").await,
        refilled,
        "same fingerprint and same schema version, same content",
    );

    teardown(db, &[&third]).await;
}

#[tokio::test]
async fn rebuild_clears_rows_but_keeps_the_file() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    let before = cache.meta().await.expect("meta");
    assert!(mirror_count(cache.pool(), "item").await > 0);

    cache.rebuild().await.expect("rebuild");

    for table in htui_store::cache::MIRRORED_TABLES {
        assert_eq!(mirror_count(cache.pool(), table).await, 0, "{table}");
    }
    assert_eq!(mirror_count(cache.pool(), "cache_cursor").await, 0);
    let after = cache.meta().await.expect("cache_meta survives a rebuild()");
    assert_eq!(after.schema_version, before.schema_version);
    assert_eq!(after.db_fingerprint, before.db_fingerprint);
    assert_eq!(
        after.built_at, before.built_at,
        "the file was not recreated"
    );
    assert_eq!(
        after.last_full_refresh_at, None,
        "the next pass is a full one"
    );

    teardown(db, &[&cache]).await;
}

#[tokio::test]
async fn a_week_old_full_refresh_clears_the_cursors_without_a_rebuild() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let cache = open_cache(&db).await;
    run_pass(&db.pool, &cache, &all_projects(), &settings(&db, 20))
        .await
        .expect("one pass");
    let items = mirror_count(cache.pool(), "item").await;
    assert!(items > 0);

    // Backdate the last full pull past the seven-day rule (plan D8).
    sqlx::query("UPDATE cache_meta SET value = ? WHERE key = 'last_full_refresh_at'")
        .bind((Utc::now() - TimeDelta::days(8)).to_rfc3339())
        .execute(cache.pool())
        .await
        .expect("backdate");
    cache.close().await;
    drop(cache);

    let reopened = open_cache(&db).await;
    assert_eq!(
        mirror_count(reopened.pool(), "item").await,
        items,
        "the rows survive: a stale full refresh is not a rebuild",
    );
    assert_eq!(
        mirror_count(reopened.pool(), "cache_cursor").await,
        0,
        "every cursor is cleared, so the next pass is a full one",
    );

    teardown(db, &[&reopened]).await;
}
