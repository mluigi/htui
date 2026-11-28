//! The `sync` topic of `tests`.
#![cfg(test)]

use super::*;

/// D12, MOD-159 M3 D4: another owner holds the workspace's lease live: the press asks it for
/// a pass (its next claim finds the request), the reply names it, and nothing is synced.
#[tokio::test]
async fn a_ctrl_r_while_another_owner_holds_the_lease_asks_the_holder_and_syncs_nothing() {
    let (backend, scope) = platform().await;
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let other_box = BoxId::new();
    let other_owner = Uuid::now_v7();
    let taken = backend
        .take_indexer_lease(&collection, other_box, other_owner, TimeDelta::seconds(120))
        .await
        .expect("the memory store takes it");
    assert_eq!(taken, LeaseTake::Taken);
    let index = Arc::new(MemIndex::new());
    let mut runtime = ConceptsRuntime::new(index.clone());

    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            1,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    )
    .await;
    let Ok(IndexOutcome::Requested(lease)) = outcome(&replies[0].reply) else {
        panic!("the other owner was asked: {:?}", replies[0].reply)
    };
    assert_eq!(lease.box_id, Some(other_box));
    assert!(lease.live);
    assert!(
        backend
            .claim_indexer_pass(&collection, other_owner)
            .await
            .expect("the memory store claims it"),
        "the holder finds the request"
    );
    assert!(
        index.store(&collection).points().is_empty(),
        "nothing was synced"
    );
}

/// D12: a free lease is taken for the run, the run syncs, and the lease is let go after:
/// no longer live, and another owner takes it.
#[tokio::test]
async fn a_ctrl_r_on_a_free_lease_syncs_then_lets_the_lease_go() {
    let (backend, scope) = platform().await;
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let index = Arc::new(MemIndex::new());
    let mut runtime = ConceptsRuntime::new(index.clone());

    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            1,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    )
    .await;
    let Ok(IndexOutcome::Synced(report)) = outcome(&replies[0].reply) else {
        panic!("synced: {:?}", replies[0].reply)
    };
    assert!(report.points_upserted > 0, "{report:?}");
    assert_eq!(
        report.points_upserted,
        index.store(&collection).points().len()
    );
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("the run took it");
    assert!(!lease.live, "let go after the run: {lease:?}");
    let other = backend
        .take_indexer_lease(
            &collection,
            BoxId::new(),
            Uuid::now_v7(),
            TimeDelta::seconds(120),
        )
        .await
        .expect("the memory store takes it");
    assert_eq!(other, LeaseTake::Taken);
}

/// D12: a lease this runtime already holds (its own index job's) is used and kept.
#[tokio::test]
async fn a_ctrl_r_under_this_runtimes_own_lease_syncs_and_keeps_it() {
    let (backend, scope) = platform().await;
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let index = Arc::new(MemIndex::new());
    let mut runtime = ConceptsRuntime::new(index.clone());
    let box_id = backend
        .box_info()
        .await
        .expect("the memory store reads it")
        .expect("the demo has a box")
        .box_id;
    backend
        .take_indexer_lease(
            &collection,
            box_id,
            runtime.owner(),
            TimeDelta::seconds(120),
        )
        .await
        .expect("the memory store takes it");

    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            1,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    )
    .await;
    assert!(
        matches!(outcome(&replies[0].reply), Ok(IndexOutcome::Synced(_))),
        "{:?}",
        replies[0].reply
    );
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("held");
    assert!(lease.live, "still held: {lease:?}");
    assert_eq!(lease.box_id, Some(box_id));
    // MOD-159 M1 R2: still the job's: its next renewal finds it.
    assert!(
        backend
            .renew_indexer_lease(&collection, runtime.owner(), TimeDelta::seconds(120))
            .await
            .expect("the memory store renews it"),
        "the job's lease is renewable by the runtime's token after the press"
    );
}

/// MOD-159 M1 R2: a press on a free lease takes it under a token of its own, never the
/// runtime's: the runtime's index job, beating meanwhile, finds it held and leaves it, and the
/// press's release afterwards cannot free anything of the job's.
#[tokio::test(start_paused = true)]
async fn a_ctrl_r_on_a_free_lease_holds_it_under_a_token_of_its_own() {
    let (backend, scope) = platform().await;
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let index = Arc::new(MemIndex::new().delayed(Duration::from_secs(10)));
    let mut runtime = ConceptsRuntime::new(index.clone());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = runtime.serve(
        &backend,
        &tx,
        &envelope(
            1,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    );
    assert!(matches!(served, ConceptsServed::Deferred), "{served:?}");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("the press took it");
    assert!(lease.live, "{lease:?}");
    assert!(
        !backend
            .renew_indexer_lease(&collection, runtime.owner(), TimeDelta::seconds(120))
            .await
            .expect("the memory store answers"),
        "the runtime's token does not hold the press's lease"
    );
    assert_eq!(runtime.settle(Duration::from_secs(60)).await, 0);
    let reply = rx.try_recv().expect("the press answered");
    assert!(
        matches!(outcome(&reply.reply), Ok(IndexOutcome::Synced(_))),
        "{:?}",
        reply.reply
    );
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("taken once");
    assert!(!lease.live, "the press let it go: {lease:?}");
}

/// MOD-159 M3 D7: a press the TUI's exit stopped half-way lets its lease go at
/// `stop_index_job` (no index job runs here), so another owner takes it at once rather than
/// after the TTL.
#[tokio::test(start_paused = true)]
async fn a_ctrl_r_quit_mid_sync_lets_its_lease_go() {
    let (backend, scope) = platform().await;
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let index = Arc::new(MemIndex::new().delayed(Duration::from_secs(3600)));
    let mut runtime = ConceptsRuntime::new(index);
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime.serve(
        &backend,
        &tx,
        &envelope(
            1,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    );
    assert!(matches!(served, ConceptsServed::Deferred), "{served:?}");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("the press took it");
    assert!(lease.live, "held mid-sync: {lease:?}");
    assert!(
        backend
            .renew_indexer_lease(&collection, runtime.press_owner(), TimeDelta::seconds(120))
            .await
            .expect("the memory store answers"),
        "the press token holds it"
    );

    runtime.shutdown();
    runtime.stop_index_job(&backend).await;
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("taken once");
    assert!(!lease.live, "let go at exit: {lease:?}");
    let other = backend
        .take_indexer_lease(
            &collection,
            BoxId::new(),
            Uuid::now_v7(),
            TimeDelta::seconds(120),
        )
        .await
        .expect("the memory store takes it");
    assert_eq!(other, LeaseTake::Taken);
}

/// MOD-159 M3 R1: an aborted task that never ends costs the presses' release only its share
/// of the wait: their lease is still let go at the exit, within `TUI_RELEASE_WAIT`.
#[tokio::test(start_paused = true)]
async fn a_stuck_aborted_task_still_leaves_the_release_its_share() {
    let (backend, scope) = platform().await;
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let mut runtime = ConceptsRuntime::new(Arc::new(MemIndex::new()));
    let taken = backend
        .take_indexer_lease(
            &collection,
            BoxId::new(),
            runtime.press_owner(),
            TimeDelta::seconds(120),
        )
        .await
        .expect("the memory store takes it");
    assert_eq!(taken, LeaseTake::Taken);
    runtime
        .aborted
        .push(tokio::spawn(std::future::pending::<()>()));

    let started = tokio::time::Instant::now();
    runtime.stop_index_job(&backend).await;
    assert!(
        started.elapsed() <= TUI_RELEASE_WAIT,
        "{:?}",
        started.elapsed()
    );
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("taken once");
    assert!(!lease.live, "let go despite the stuck task: {lease:?}");
}

/// MOD-159 M3 D7: a press superseded half-way leaves its lease under the runtime's one press
/// token, so the next press takes it back as its own and syncs (never asking its own box for a
/// pass), then lets it go.
#[tokio::test(start_paused = true)]
async fn a_ctrl_r_after_a_superseded_one_syncs_under_the_same_token() {
    let (backend, scope) = platform().await;
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let index = Arc::new(MemIndex::new().delayed(Duration::from_secs(10)));
    let mut runtime = ConceptsRuntime::new(index);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let press = |seq| {
        envelope(
            seq,
            StoreRequest::IndexConcepts {
                scope: scope.clone(),
                scope_row_of: None,
            },
        )
    };
    let first = runtime.serve(&backend, &tx, &press(1));
    assert!(matches!(first, ConceptsServed::Deferred), "{first:?}");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        backend
            .indexer_lease(&collection)
            .await
            .expect("the memory store reads it")
            .is_some_and(|lease| lease.live),
        "the first press holds it"
    );
    let second = runtime.serve(&backend, &tx, &press(2));
    assert!(matches!(second, ConceptsServed::Deferred), "{second:?}");
    assert_eq!(runtime.settle(Duration::from_secs(60)).await, 0);

    let reply = rx.try_recv().expect("the second press answered");
    assert_eq!(reply.seq, 2, "the superseded press never answers");
    assert!(
        matches!(outcome(&reply.reply), Ok(IndexOutcome::Synced(_))),
        "{:?}",
        reply.reply
    );
    assert!(rx.try_recv().is_err(), "one answer");
    let lease = backend
        .indexer_lease(&collection)
        .await
        .expect("the memory store reads it")
        .expect("taken");
    assert!(!lease.live, "the second press let it go: {lease:?}");
}

/// MOD-159 M1 R2: one failing collection (stale, or another embedder's) is skipped and the
/// others answer, for MCP's `Everywhere` and the TUI's named workspaces alike. A failure is
/// the answer only when no workspace collection answered: the global one, empty on most
/// boxes, never stands in for one.
#[tokio::test]
async fn a_failing_collection_is_skipped_while_the_others_answer() {
    use htui_core::model::ProjectId;
    const WORDS: &str = "lighthouse beacon";
    let (ws_a, ws_b) = (WorkspaceId::new(), WorkspaceId::new());
    let (pa, pb) = (ProjectId::new(), ProjectId::new());
    let seed = |index: MemIndex| async move {
        for (collection, project, key) in [
            (IndexedCollection::Workspace(ws_a), pa, "A-1"),
            (IndexedCollection::Workspace(ws_b), pb, "B-1"),
            (IndexedCollection::Global, pa, "G-1"),
        ] {
            index
                .store(&collection)
                .upsert(vec![point(project, key, WORDS)])
                .await
                .expect("the fake upserts");
        }
        index
    };
    let query = concepts::query(WORDS, vec![pa, pb], false, 10);
    let keys = |hits: Result<Vec<Hit>, String>| {
        let mut keys: Vec<String> = hits
            .expect("the others answer")
            .into_iter()
            .map(|h| h.key)
            .collect();
        keys.sort_unstable();
        keys
    };
    let a_fails = seed(MemIndex::new().failing_in(&IndexedCollection::Workspace(ws_a))).await;
    assert_eq!(
        keys(a_fails.search(SearchIn::Everywhere, query.clone()).await),
        ["B-1", "G-1"]
    );
    assert_eq!(
        keys(
            a_fails
                .search(SearchIn::Workspaces(vec![ws_a, ws_b]), query.clone())
                .await
        ),
        ["B-1", "G-1"]
    );
    let alone = a_fails
        .search(SearchIn::Workspaces(vec![ws_a]), query.clone())
        .await
        .expect_err("its only workspace failed; the global one does not hide it");
    assert!(alone.contains("planted failure"), "{alone}");

    let global_fails = seed(MemIndex::new().failing_in(&IndexedCollection::Global)).await;
    assert_eq!(
        keys(
            global_fails
                .search(SearchIn::Everywhere, query.clone())
                .await
        ),
        ["A-1", "B-1"]
    );
    let every = seed(
        MemIndex::new()
            .failing_in(&IndexedCollection::Workspace(ws_a))
            .failing_in(&IndexedCollection::Workspace(ws_b)),
    )
    .await;
    assert!(
        every.search(SearchIn::Everywhere, query).await.is_err(),
        "every workspace collection failed"
    );
}

/// MOD-112 M4 D10: a partial answer names each failed workspace collection, in first-failure
/// order and once; the global collection is never named. A failure is the answer only when no
/// workspace collection answered.
#[tokio::test]
async fn search_partial_names_a_failing_workspace_and_never_the_global_one() {
    use htui_core::model::ProjectId;
    const WORDS: &str = "lighthouse beacon";
    let (ws_a, ws_b) = (WorkspaceId::new(), WorkspaceId::new());
    let (pa, pb) = (ProjectId::new(), ProjectId::new());
    let seed = |index: MemIndex| async move {
        for (collection, project, key) in [
            (IndexedCollection::Workspace(ws_a), pa, "A-1"),
            (IndexedCollection::Workspace(ws_b), pb, "B-1"),
            (IndexedCollection::Global, pa, "G-1"),
        ] {
            index
                .store(&collection)
                .upsert(vec![point(project, key, WORDS)])
                .await
                .expect("the fake upserts");
        }
        index
    };
    let query = concepts::query(WORDS, vec![pa, pb], false, 10);
    let keys = |hits: &[Hit]| {
        let mut keys: Vec<String> = hits.iter().map(|h| h.key.clone()).collect();
        keys.sort_unstable();
        keys
    };

    let a_fails = seed(MemIndex::new().failing_in(&IndexedCollection::Workspace(ws_a))).await;
    let b_alone = a_fails
        .search(SearchIn::Workspaces(vec![ws_b]), query.clone())
        .await
        .expect("b answers");
    let named = a_fails
        .search_partial(SearchIn::Workspaces(vec![ws_a, ws_b, ws_a]), query.clone())
        .await
        .expect("b answers");
    assert_eq!(named.hits, b_alone, "b's hits and the global one's");
    assert_eq!(keys(&named.hits), ["B-1", "G-1"]);
    assert_eq!(named.unavailable, [ws_a], "named once");
    let everywhere = a_fails
        .search_partial(SearchIn::Everywhere, query.clone())
        .await
        .expect("b answers");
    assert_eq!(keys(&everywhere.hits), ["B-1", "G-1"]);
    assert_eq!(everywhere.unavailable, [ws_a]);

    let global_fails = seed(MemIndex::new().failing_in(&IndexedCollection::Global)).await;
    let answered = global_fails
        .search_partial(SearchIn::Workspaces(vec![ws_a, ws_b]), query.clone())
        .await
        .expect("the workspaces answer");
    assert_eq!(keys(&answered.hits), ["A-1", "B-1"]);
    assert_eq!(
        answered.unavailable,
        [],
        "the global collection is never named"
    );

    let every = seed(
        MemIndex::new()
            .failing_in(&IndexedCollection::Workspace(ws_b))
            .failing_in(&IndexedCollection::Workspace(ws_a)),
    )
    .await;
    let err = every
        .search_partial(SearchIn::Workspaces(vec![ws_a, ws_b]), query)
        .await
        .expect_err("every workspace collection failed");
    assert_eq!(
        err,
        format!(
            "qdrant: {}: planted failure",
            IndexedCollection::Workspace(ws_a).name()
        ),
        "the first cause"
    );
}

/// MOD-112 M4 D10: `search` is `search_partial`'s hits, for named workspaces and everywhere.
#[tokio::test]
async fn search_is_search_partials_hits() {
    use htui_core::model::ProjectId;
    const WORDS: &str = "lighthouse beacon";
    let (ws_a, ws_b) = (WorkspaceId::new(), WorkspaceId::new());
    let (pa, pb) = (ProjectId::new(), ProjectId::new());
    let index = MemIndex::new().failing_in(&IndexedCollection::Workspace(ws_b));
    for (collection, project, key) in [
        (IndexedCollection::Workspace(ws_a), pa, "A-1"),
        (IndexedCollection::Workspace(ws_b), pb, "B-1"),
        (IndexedCollection::Global, pa, "G-1"),
    ] {
        index
            .store(&collection)
            .upsert(vec![point(project, key, WORDS)])
            .await
            .expect("the fake upserts");
    }
    let query = concepts::query(WORDS, vec![pa, pb], false, 10);
    for within in [SearchIn::Workspaces(vec![ws_a, ws_b]), SearchIn::Everywhere] {
        let hits = index
            .search(within.clone(), query.clone())
            .await
            .expect("a answers");
        let partial = index
            .search_partial(within.clone(), query.clone())
            .await
            .expect("a answers");
        assert!(!hits.is_empty(), "{within:?}");
        assert_eq!(hits, partial.hits, "{within:?}");
        assert_eq!(partial.unavailable, [ws_b], "{within:?}");
    }
}

/// MOD-159 M1 R2 (plan D8): the TUI's index job starts when a writable store is published,
/// takes leases under the runtime's token, and `stop_index_job` lets go of them. Its model
/// never loads, so the job holds its first due collection while it waits.
#[tokio::test]
async fn the_runtimes_index_job_runs_under_its_token_and_lets_go_at_the_stop() {
    use crate::concepts::IndexSource as _;
    let Some(db) = htui_store::testkit::fresh_db().await else {
        return;
    };
    let index = Arc::new(
        QdrantIndex::with_loader(|| Box::pin(std::future::pending()))
            .with_source(Arc::new(source(Some("http://127.0.0.1:1"), None, no_key))),
    );
    let mut runtime =
        ConceptsRuntime::new(Arc::new(Recording::default())).with_index_job_over(index);
    let first = db
        .store
        .index_scopes()
        .await
        .expect("the scopes")
        .first()
        .map_or(IndexedCollection::Global, |scope| {
            IndexedCollection::Workspace(scope.workspace_id)
        });
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "concepts-index-job", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Online {
        pg: db.store.clone(),
        cache: cache.clone(),
    };
    runtime.publish(&backend);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !db
        .store
        .indexer_lease(&first)
        .await
        .expect("the lease reads")
        .is_some_and(|lease| lease.live)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the job never took {first}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        db.store
            .renew_indexer_lease(&first, runtime.owner(), TimeDelta::seconds(120))
            .await
            .expect("the lease renews"),
        "taken under the runtime's token"
    );
    runtime.stop_index_job(&backend).await;
    let lease = db
        .store
        .indexer_lease(&first)
        .await
        .expect("the lease reads")
        .expect("taken once");
    assert!(!lease.live, "let go at the stop: {lease:?}");
    cache.close().await;
    db.drop_db().await;
}

/// D12: a backend with no box of its own cannot take a lease: the run says so.
#[tokio::test]
async fn a_ctrl_r_on_a_box_without_identity_is_an_error() {
    let backend = Backend::memory(MemStore::new());
    let mut runtime = ConceptsRuntime::new(Arc::new(MemIndex::new()));
    let scope = Scope {
        workspace_id: WorkspaceId::new(),
        project_ids: vec![htui_core::model::ProjectId::new()],
    };
    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            1,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    )
    .await;
    assert_eq!(indexed(&replies[0].reply), Err(NO_BOX_IDENTITY.to_owned()));
}
