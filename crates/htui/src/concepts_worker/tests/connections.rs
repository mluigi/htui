//! The `connections` topic of `tests`.
#![cfg(test)]

use super::*;

/// The collection the connection-cache cases cache under.
const NAME: &str = "htui_global";

/// Review 3: a connection is reused for the URL and key it was made with, and only for them.
#[test]
fn a_connection_is_reused_for_its_own_settings_until_it_is_forgotten() {
    let connections = Connections::<u32>::default();
    let made_for = settings("http://qdrant:6334", Some("key"));
    assert!(
        connections.get(NAME, &made_for, Made::ReadOnly).is_none(),
        "nothing connected yet"
    );

    let first = Arc::new(1);
    connections.put(NAME, made_for.clone(), Made::Ensured, Arc::clone(&first));
    let reused = connections
        .get(NAME, &made_for, Made::Ensured)
        .expect("the same settings reuse it");
    assert!(Arc::ptr_eq(&reused, &first));
    for moved in [
        settings("http://qdrant:6334", Some("other")),
        settings("http://qdrant:6334", None),
        settings("http://elsewhere:6334", Some("key")),
    ] {
        for need in [Made::Ensured, Made::ReadOnly] {
            assert!(connections.get(NAME, &moved, need).is_none(), "{moved:?}");
        }
    }

    // An error on a connection another request has already replaced leaves the new one.
    let second = Arc::new(2);
    connections.put(NAME, made_for.clone(), Made::Ensured, Arc::clone(&second));
    connections.forget(&first);
    let kept = connections
        .get(NAME, &made_for, Made::Ensured)
        .expect("the replacement stays");
    assert!(Arc::ptr_eq(&kept, &second));

    connections.forget(&second);
    assert!(
        connections.get(NAME, &made_for, Made::ReadOnly).is_none(),
        "after an error the next request reconnects"
    );
}

/// MOD-160 D4: a store a search opened read-only (no payload indexes, no stamp, no MOD-144
/// rebuild) serves later searches but never a sync, and never displaces an ensured one.
#[test]
fn a_read_only_connection_never_serves_a_sync() {
    let connections = Connections::<u32>::default();
    let made_for = settings("http://qdrant:6334", None);

    let read_only = Arc::new(1);
    connections.put(
        NAME,
        made_for.clone(),
        Made::ReadOnly,
        Arc::clone(&read_only),
    );
    let searched = connections
        .get(NAME, &made_for, Made::ReadOnly)
        .expect("a search takes it");
    assert!(Arc::ptr_eq(&searched, &read_only));
    assert!(
        connections.get(NAME, &made_for, Made::Ensured).is_none(),
        "a sync connects instead"
    );

    let ensured = Arc::new(2);
    connections.put(NAME, made_for.clone(), Made::Ensured, Arc::clone(&ensured));
    for need in [Made::Ensured, Made::ReadOnly] {
        let served = connections
            .get(NAME, &made_for, need)
            .expect("an ensured store");
        assert!(Arc::ptr_eq(&served, &ensured), "{need:?}");
    }

    // A search that opened read-only while an index run connected keeps the better one.
    connections.put(NAME, made_for.clone(), Made::ReadOnly, Arc::new(3));
    let kept = connections
        .get(NAME, &made_for, Made::Ensured)
        .expect("the ensured store stays");
    assert!(Arc::ptr_eq(&kept, &ensured));

    // A read-only store for other settings replaces it: the slot holds one connection.
    let elsewhere = settings("http://elsewhere:6334", None);
    connections.put(NAME, elsewhere.clone(), Made::ReadOnly, Arc::new(4));
    assert!(connections.get(NAME, &made_for, Made::ReadOnly).is_none());
    assert!(connections.get(NAME, &elsewhere, Made::ReadOnly).is_some());
}

/// MOD-158 R1 (B-L6): an unusable `HTUI_QDRANT_URL` is a `warn` line, never its value; a
/// usable one stays the `info` line D3 asks for.
#[test]
fn an_unusable_env_url_is_a_warning_without_its_value() {
    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let logged = |url: &str| {
        let buffer = Buffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer({
                let buffer = buffer.clone();
                move || buffer.clone()
            })
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            drop(QdrantSource::new(
                QdrantEnv::new(Some(url.to_owned()), None),
                KeySource::Interactive,
            ));
        });
        let bytes = buffer
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        String::from_utf8(bytes).expect("utf-8 logs")
    };
    let bad = logged("http://u:SENTINEL@q:6334");
    assert!(bad.contains(" WARN "), "{bad}");
    assert!(!bad.contains("SENTINEL"), "{bad}");
    let good = logged("http://q:6334");
    assert!(good.contains(" INFO "), "{good}");
}

/// MOD-158 R1 (B-L1): settings that stop resolving drop the cached connection, and the key it
/// was made with; settings that resolve keep it.
#[test]
fn unresolved_settings_drop_the_cached_connection() {
    let connections = Connections::<u32>::default();
    let made_for = settings("http://qdrant:6334", Some("key"));
    connections.put(NAME, made_for.clone(), Made::Ensured, Arc::new(1));
    assert!(connections.resolved(Ok(made_for.clone())).is_ok());
    assert!(
        connections.get(NAME, &made_for, Made::Ensured).is_some(),
        "resolving keeps it"
    );
    for (why, made) in [
        (Unresolved::NoUrl, Made::Ensured),
        (Unresolved::Offline, Made::ReadOnly),
    ] {
        connections.put(NAME, made_for.clone(), made, Arc::new(2));
        assert!(connections.resolved(Err(why)).is_err());
        assert!(
            connections
                .slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "nothing cached once the settings stop resolving"
        );
    }
}

/// Review 2: every search that overlaps a load waits on that one load, superseded ones
/// included, and a failed load is retried once, by the next search, not once per waiter.
#[tokio::test(start_paused = true)]
async fn superseded_searches_share_one_failing_load_and_the_next_search_retries_once() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let index = Arc::new(QdrantIndex::with_loader({
        let attempts = Arc::clone(&attempts);
        move || {
            attempts.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Err("no network".to_owned())
            })
        }
    }));

    // Five searches, each superseded (aborted) while the model loads, then one that waits.
    for _ in 0..5 {
        let index = Arc::clone(&index);
        let search = tokio::spawn(async move { index.embedder().await.map(drop) });
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        search.abort();
    }
    let waited = index.embedder().await.map(drop);
    assert_eq!(waited, Err("no network".to_owned()));
    // Long past any load a waiter could still start.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "one load for every search that overlapped it"
    );

    let again = index.embedder().await.map(drop);
    assert_eq!(again, Err("no network".to_owned()));
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "the search after the failure retried, once"
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_aborts_every_task() {
    let (backend, scope) = platform().await;
    let index = Arc::new(MemIndex::new().delayed(Duration::from_secs(3600)));
    let mut runtime = ConceptsRuntime::new(index);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let query = concepts::query("anything", scope.project_ids.clone(), false, 10);

    runtime.serve(
        &backend,
        &tx,
        &envelope(
            1,
            StoreRequest::SearchConcepts {
                query,
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    );
    runtime.serve(
        &backend,
        &tx,
        &envelope(
            2,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    );
    runtime.shutdown();
    assert_eq!(
        runtime.settle(Duration::from_millis(1)).await,
        0,
        "nothing left"
    );
    tokio::time::sleep(Duration::from_secs(7200)).await;
    assert!(rx.try_recv().is_err(), "no aborted task answered");
}
