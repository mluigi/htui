//! The `publish` topic of `tests`.
#![cfg(test)]

use super::*;

impl ConceptIndex for Recording {
    fn search(&self, _: SearchIn, _: SearchQuery) -> BoxFuture<'_, Result<Vec<Hit>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn sync(
        &self,
        _: Backend,
        _: IndexedCollection,
        _: Scope,
        _: Box<dyn DeleteGuardDyn>,
    ) -> BoxFuture<'_, Result<SyncReport, String>> {
        Box::pin(async { Ok(SyncReport::default()) })
    }
    fn publish(&self, store: Option<Arc<dyn UrlRow>>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(store.is_some());
    }
    fn url_changed(&self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

/// MOD-158 D6: only a writable Postgres is published; memory and the mirror are `None`.
#[tokio::test]
async fn the_runtime_publishes_the_writable_store_only() {
    let index = Arc::new(Recording::default());
    let mut runtime = ConceptsRuntime::new(index.clone());
    runtime.publish(&Backend::memory(MemStore::demo()));

    let identity = htui_store::Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "concepts-publish", 1)
        .await
        .expect("open a throwaway mirror");
    let mut backend = Backend::Online {
        pg,
        cache: cache.clone(),
    };
    runtime.publish(&backend);
    assert!(backend.went_offline());
    runtime.publish(&backend);
    assert_eq!(
        *index.0.lock().unwrap_or_else(PoisonError::into_inner),
        [false, true, false]
    );
    cache.close().await;
}

/// MOD-158 R1 (B-L2): the store loop publishes at the top of every iteration, but the index
/// is handed a store only when the backend's writable store changed: a repeat is skipped, while
/// a lost server, a reconnect and another server (a new pool, as `SetDsn` then `go_online`
/// make) are each published.
#[tokio::test]
async fn the_runtime_publishes_only_a_changed_store() {
    let index = Arc::new(Recording::default());
    let mut runtime = ConceptsRuntime::new(index.clone());
    let published = || {
        index
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    };
    let memory = Backend::memory(MemStore::demo());
    runtime.publish(&memory);
    runtime.publish(&memory);
    assert_eq!(published(), [false], "the first publish, then nothing new");

    let identity = htui_store::Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let lazy = || {
        PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket")
    };
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "concepts-publish-once", 1)
        .await
        .expect("open a throwaway mirror");
    let mut backend = Backend::Online {
        pg: lazy(),
        cache: cache.clone(),
    };
    runtime.publish(&backend);
    runtime.publish(&backend);
    assert_eq!(published(), [false, true], "online once");
    assert!(backend.went_offline());
    runtime.publish(&backend);
    runtime.publish(&backend);
    assert_eq!(published(), [false, true, false], "offline once");

    let first = lazy();
    let online = Backend::Online {
        pg: first.clone(),
        cache: cache.clone(),
    };
    runtime.publish(&online);
    runtime.publish(&Backend::Online {
        pg: first,
        cache: cache.clone(),
    });
    assert_eq!(
        published(),
        [false, true, false, true],
        "a clone of the same pool is the same store"
    );
    runtime.publish(&Backend::Online {
        pg: lazy(),
        cache: cache.clone(),
    });
    assert_eq!(
        published(),
        [false, true, false, true, true],
        "another pool is published"
    );
    cache.close().await;
}

/// MOD-158 D8: a published store without a row is "no URL", naming both places to set one,
/// read before the model and without any keyring.
#[tokio::test]
async fn qdrant_index_without_a_stored_url_names_where_to_set_it() {
    let (backend, scope) = platform().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let settings = Arc::new(source(None, None, no_key));
    settings.publish(Some(Arc::new(MemStore::new())));
    let index = QdrantIndex::with_loader({
        let attempts = Arc::clone(&attempts);
        move || {
            attempts.fetch_add(1, Ordering::SeqCst);
            load_model()
        }
    })
    .with_source(settings);
    let query = concepts::query("anything", scope.project_ids.clone(), false, 10);

    let searched = index
        .search(SearchIn::Workspaces(vec![scope.workspace_id]), query)
        .await
        .expect_err("no URL is stored");
    for place in ["Settings > Qdrant", "htui --set-qdrant-url"] {
        assert!(searched.contains(place), "{searched}");
    }
    let synced = index
        .sync(
            backend,
            IndexedCollection::Workspace(scope.workspace_id),
            scope,
            Box::new(Unguarded),
        )
        .await
        .expect_err("no URL is stored");
    assert_eq!(synced, searched);
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        0,
        "the settings are read before the model: nothing was loaded"
    );
}

/// MOD-158 D6: the index reads through what is published to it.
#[tokio::test]
async fn the_index_reads_the_store_published_to_it() {
    let index = QdrantIndex::with_loader(|| Box::pin(std::future::pending()))
        .with_source(Arc::new(source(None, None, no_key)));
    let query = concepts::query(
        "anything",
        vec![htui_core::model::ProjectId::new()],
        false,
        1,
    );
    assert_eq!(
        index
            .search(SearchIn::Everywhere, query.clone())
            .await
            .expect_err("offline"),
        URL_OFFLINE
    );
    ConceptIndex::publish(&index, Some(Arc::new(MemStore::new())));
    assert_eq!(
        index
            .search(SearchIn::Everywhere, query)
            .await
            .expect_err("no row"),
        concepts::NO_QDRANT_URL
    );
}
