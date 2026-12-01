//! MOD-47 M4 T2 (D9): the database-wide live relay URL, the `app_setting` row `live_relay_url`,
//! read and written by inherent compare-and-set methods on `PgStore`, in the shape of
//! `qdrant_url_pg.rs`. With `HTUI_TEST_DATABASE_URL` unset the case prints `common::SKIP` and passes.

use htui_store::testkit as common;

use htui_core::model::{LIVE_RELAY_URL_KEY, LiveRelayUrl, LiveRelayUrlError, StoredLiveRelayUrl};
use htui_core::store::CasOutcome;
use htui_store::PgStore;
use serde_json::{Value, json};

fn url(text: &str) -> LiveRelayUrl {
    LiveRelayUrl::parse(text).expect("a valid URL")
}

fn applied(
    outcome: CasOutcome<Option<StoredLiveRelayUrl>>,
    what: &str,
) -> Option<StoredLiveRelayUrl> {
    match outcome {
        CasOutcome::Applied(row) => row,
        CasOutcome::Stale(row) => panic!("{what}: expected Applied, got Stale({row:?})"),
    }
}

fn stale(
    outcome: CasOutcome<Option<StoredLiveRelayUrl>>,
    what: &str,
) -> Option<StoredLiveRelayUrl> {
    match outcome {
        CasOutcome::Stale(row) => row,
        CasOutcome::Applied(row) => panic!("{what}: expected Stale, got Applied({row:?})"),
    }
}

async fn stored_value(store: &PgStore) -> Option<Value> {
    store
        .app_settings()
        .await
        .expect("app_settings")
        .remove(LIVE_RELAY_URL_KEY)
}

async fn plant_malformed(store: &PgStore) {
    sqlx::query("INSERT INTO app_setting (key, value) VALUES ('live_relay_url', '42'::jsonb)")
        .execute(store.pool())
        .await
        .expect("plant a malformed live_relay_url row");
}

#[tokio::test]
async fn pg_store_keeps_the_live_relay_url_row() {
    let Some(db) = common::demo_db().await else {
        return;
    };
    let store = &db.store;

    // 1. No row.
    assert_eq!(store.live_relay_url().await.expect("read"), None);

    // 2. Insert expecting none.
    let first = applied(
        store
            .set_live_relay_url(&url("https://first:7433"), None)
            .await
            .expect("insert"),
        "insert expecting none",
    )
    .expect("an applied set answers the row");
    assert_eq!(first.url, Ok(url("https://first:7433")));
    assert_eq!(
        store.live_relay_url().await.expect("read"),
        Some(first.clone())
    );
    assert_eq!(stored_value(store).await, Some(json!("https://first:7433")));

    // 3. A second insert expecting none meets the first.
    let current = stale(
        store
            .set_live_relay_url(&url("https://second:7433"), None)
            .await
            .expect("second insert"),
        "a second insert expecting none",
    );
    assert_eq!(current, Some(first.clone()));

    // 4. Update by token; the spent token is then stale.
    let second = applied(
        store
            .set_live_relay_url(&url("http://localhost:7433"), Some(first.token))
            .await
            .expect("update"),
        "update by token",
    )
    .expect("the row");
    assert_eq!(second.url, Ok(url("http://localhost:7433")));
    assert_ne!(second.token, first.token, "a write moves the token");
    let current = stale(
        store
            .set_live_relay_url(&url("https://third:7433"), Some(first.token))
            .await
            .expect("stale update"),
        "update with a spent token",
    );
    assert_eq!(current, Some(second.clone()));
    let current = stale(
        store
            .clear_live_relay_url(first.token)
            .await
            .expect("stale clear"),
        "clear with a spent token",
    );
    assert_eq!(current, Some(second.clone()));

    // 5. Clear by token, then again, and an update of the gone row.
    let cleared = applied(
        store
            .clear_live_relay_url(second.token)
            .await
            .expect("clear"),
        "clear by token",
    );
    assert_eq!(cleared, None);
    assert_eq!(store.live_relay_url().await.expect("read"), None);
    assert_eq!(
        stale(
            store
                .clear_live_relay_url(second.token)
                .await
                .expect("clear again"),
            "clear of a gone row"
        ),
        None
    );
    assert_eq!(
        stale(
            store
                .set_live_relay_url(&url("https://x:1"), Some(second.token))
                .await
                .expect("update of a gone row"),
            "update of a gone row"
        ),
        None
    );

    // 6. A malformed row reads as an error with a token; an update by that token fixes it.
    plant_malformed(store).await;
    let malformed = store
        .live_relay_url()
        .await
        .expect("a malformed row still reads")
        .expect("the row is there");
    assert_eq!(malformed.url, Err(LiveRelayUrlError::NotAString));
    let fixed = applied(
        store
            .set_live_relay_url(&url("https://fixed:7433"), Some(malformed.token))
            .await
            .expect("fix"),
        "update of a malformed row",
    )
    .expect("the row");
    assert_eq!(fixed.url, Ok(url("https://fixed:7433")));

    // 7. A malformed row is cleared by its token too.
    applied(
        store
            .clear_live_relay_url(fixed.token)
            .await
            .expect("clear"),
        "clear of the fixed row",
    );
    plant_malformed(store).await;
    let malformed = store
        .live_relay_url()
        .await
        .expect("read")
        .expect("the row is there");
    applied(
        store
            .clear_live_relay_url(malformed.token)
            .await
            .expect("clear the malformed row"),
        "clear of a malformed row",
    );
    assert_eq!(store.live_relay_url().await.expect("read"), None);
    assert_eq!(stored_value(store).await, None);

    db.drop_db().await;
}
