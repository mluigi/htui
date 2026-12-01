//! `Settings > Live relay`, the worker half on **Postgres** (MOD-47 M4 T6c; D9): the database-wide
//! `live_relay_url` row read and written by compare-and-set through `live_relay_settings::serve`'s
//! entry as the store loop runs it (`store_worker::serve`). The cases print `testkit::SKIP` and return
//! with `HTUI_TEST_DATABASE_URL` unset.
#![cfg(feature = "testkit")]

use htui::live_relay::LiveLink;
use htui::live_relay_settings::LiveRelaySnapshot;
use htui::store_worker::{StoreReply, StoreRequest, serve};
use htui_core::model::LiveRelayUrl;
use htui_store::{Backend, testkit};

const URL: &str = "https://relay.example:7433";
const OTHER: &str = "https://other.example:7433";

fn url(text: &str) -> LiveRelayUrl {
    LiveRelayUrl::parse(text).expect("a valid URL")
}

fn snapshot(reply: StoreReply) -> LiveRelaySnapshot {
    match reply {
        StoreReply::LiveRelay(snapshot) => snapshot,
        other => panic!("expected a LiveRelay reply, got {other:?}"),
    }
}

fn stale(reply: StoreReply) -> LiveRelaySnapshot {
    match reply {
        StoreReply::LiveRelayStale(snapshot) => *snapshot,
        other => panic!("expected a LiveRelayStale reply, got {other:?}"),
    }
}

#[tokio::test]
async fn serve_sets_reads_and_clears_the_row() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let backend = Backend::Memory(htui_core::store::MemStore::new());
    // The demo backend is not applicable and refuses writes.
    let demo = snapshot(serve(&backend, &StoreRequest::LiveRelayInfo).await);
    assert!(!demo.applicable && !demo.writable && demo.url.is_none());
    match serve(
        &backend,
        &StoreRequest::SetLiveRelayUrl {
            url: url(URL),
            expected: None,
        },
    )
    .await
    {
        StoreReply::Failed { request, .. } => assert_eq!(request, "set_live_relay_url"),
        other => panic!("a demo write is refused, got {other:?}"),
    }
    drop(backend);

    let dir = tempfile::tempdir().expect("a throwaway config root");
    let cache = htui_store::CacheStore::open(
        dir.path(),
        "live-relay-serve",
        htui_store::PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    let backend = Backend::Online {
        pg: db.store.clone(),
        cache: cache.clone(),
    };

    let read = snapshot(serve(&backend, &StoreRequest::LiveRelayInfo).await);
    assert!(read.applicable && read.writable);
    assert_eq!(read.url, None);
    assert_eq!(read.link, LiveLink::Off);

    let set = snapshot(
        serve(
            &backend,
            &StoreRequest::SetLiveRelayUrl {
                url: url(URL),
                expected: None,
            },
        )
        .await,
    );
    let row = set.url.expect("the row is set");
    assert_eq!(row.url, Ok(url(URL)));
    let stored = db
        .store
        .live_relay_url()
        .await
        .expect("the row reads")
        .expect("the row is there");
    assert_eq!(
        stored.token, row.token,
        "the snapshot carries the row's token"
    );

    let cleared = snapshot(
        serve(
            &backend,
            &StoreRequest::ClearLiveRelayUrl {
                expected: row.token,
            },
        )
        .await,
    );
    assert_eq!(cleared.url, None);
    assert_eq!(db.store.live_relay_url().await.expect("reads"), None);
    cache.close().await;
    db.drop_db().await;
}

#[tokio::test]
async fn a_second_writer_gets_stale() {
    let Some(db) = testkit::demo_db().await else {
        return;
    };
    let dir = tempfile::tempdir().expect("a throwaway config root");
    let cache = htui_store::CacheStore::open(
        dir.path(),
        "live-relay-stale",
        htui_store::PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    let backend = Backend::Online {
        pg: db.store.clone(),
        cache: cache.clone(),
    };
    let first = snapshot(
        serve(
            &backend,
            &StoreRequest::SetLiveRelayUrl {
                url: url(URL),
                expected: None,
            },
        )
        .await,
    );
    let spent = first.url.expect("set").token;

    // Another writer moves the row; the first writer's token is spent.
    let second = snapshot(
        serve(
            &backend,
            &StoreRequest::SetLiveRelayUrl {
                url: url(OTHER),
                expected: Some(spent),
            },
        )
        .await,
    );
    let moved = second.url.expect("set").token;
    let missed = stale(
        serve(
            &backend,
            &StoreRequest::SetLiveRelayUrl {
                url: url(URL),
                expected: Some(spent),
            },
        )
        .await,
    );
    let now = missed.url.expect("the row now");
    assert_eq!(now.url, Ok(url(OTHER)));
    assert_eq!(now.token, moved, "the fresh token is the row's now");

    // Expecting no row over one is a miss too, and so is a clear by the spent token.
    assert!(matches!(
        serve(
            &backend,
            &StoreRequest::SetLiveRelayUrl {
                url: url(URL),
                expected: None,
            },
        )
        .await,
        StoreReply::LiveRelayStale(_)
    ));
    assert!(matches!(
        serve(
            &backend,
            &StoreRequest::ClearLiveRelayUrl { expected: spent }
        )
        .await,
        StoreReply::LiveRelayStale(_)
    ));
    cache.close().await;
    db.drop_db().await;
}

/// Offline the row cannot be read and a write is refused in words.
#[tokio::test]
async fn offline_refuses_writes_in_words() {
    let dir = tempfile::tempdir().expect("a throwaway config root");
    let cache = htui_store::CacheStore::open(
        dir.path(),
        "live-relay-offline",
        htui_store::PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: Some(chrono::Utc::now()),
    };
    let read = snapshot(serve(&backend, &StoreRequest::LiveRelayInfo).await);
    assert!(read.applicable && !read.writable && read.url.is_none());
    match serve(
        &backend,
        &StoreRequest::SetLiveRelayUrl {
            url: url(URL),
            expected: None,
        },
    )
    .await
    {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "set_live_relay_url");
            assert_eq!(message, htui::live_relay_settings::OFFLINE_WRITE);
        }
        other => panic!("an offline write is refused, got {other:?}"),
    }
    cache.close().await;
}
