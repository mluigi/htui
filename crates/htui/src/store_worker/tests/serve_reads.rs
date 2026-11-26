//! The scope and item reads the worker serves: workspaces, box info, items, ready-here, item and links.

use super::*;

#[tokio::test]
async fn serve_workspaces_lists_the_demo_hierarchy() {
    let backend = demo();
    let StoreReply::Workspaces(workspaces) = serve(&backend, &StoreRequest::Workspaces).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(workspaces.len(), 2);
    assert_eq!(workspaces[0].name, "Graphics");
    assert_eq!(workspaces[1].name, "Platform");
    assert_eq!(workspaces[1].projects.len(), 2);
}

#[tokio::test]
async fn serve_box_info_answers_this_box() {
    let backend = demo();
    let StoreReply::BoxInfo(info) = serve(&backend, &StoreRequest::BoxInfo).await else {
        panic!("wrong reply variant")
    };
    assert_eq!(
        info.expect("the demo fixture registers this box").hostname,
        "DESKTOP-HTUI"
    );
}

#[tokio::test]
async fn serve_items_returns_the_scope_in_store_order() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let StoreReply::Items { items, scope_row } = serve(
        &backend,
        &StoreRequest::Items {
            scope,
            filter: ItemFilter::default(),
            ready_here: false,
        },
    )
    .await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(
        items.len(),
        11,
        "eight htui items plus three agy items; the demo seeds no scope-row item"
    );
    assert_eq!(items[0].key, "ANA-1");
    assert_eq!(
        scope_row.map(|row| row.project_id),
        Some(ids::PROJECT_SCOPE_PLATFORM)
    );
}

/// The scope row as the Backlog's group: `@platform`, the workspace's name, position 0.
fn platform_row() -> ProjectRef {
    ProjectRef {
        project_id: ids::PROJECT_SCOPE_PLATFORM,
        slug: "@platform".to_owned(),
        name: "Platform".to_owned(),
        position: 0,
    }
}

/// One `Items` read through `serve`, unwrapped with its scope row.
async fn items_and_row(
    backend: &Backend,
    scope: Scope,
    filter: ItemFilter,
) -> (Vec<ItemSummary>, Option<ProjectRef>) {
    let reply = serve(
        backend,
        &StoreRequest::Items {
            scope,
            filter,
            ready_here: false,
        },
    )
    .await;
    let StoreReply::Items { items, scope_row } = reply else {
        panic!("wrong reply variant: {reply:?}")
    };
    (items, scope_row)
}

/// MOD-147 M3 D1, D2: the read covers the workspace's scope row, its items listed first, and
/// the reply names the row, while the asked scope never holds it.
#[tokio::test]
async fn items_cover_the_scope_row_first_and_name_it() {
    let store = MemStore::demo();
    let (ws_1, _) = park_a_workspace_gate(&store).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    assert!(!scope.contains(ids::PROJECT_SCOPE_PLATFORM));
    let (items, scope_row) = items_and_row(&backend, scope, ItemFilter::default()).await;
    assert_eq!(items.len(), 12, "the eleven members' items and WS-1");
    assert_eq!((items[0].id, items[0].key.as_str()), (ws_1, "WS-1"));
    assert_eq!(scope_row, Some(platform_row()));
}

/// D1: a project facet without the scope row leaves its items out (every backend intersects
/// the facet with the scope); the reply still names the row, so the group is drawn.
#[tokio::test]
async fn a_project_facet_leaves_the_scope_rows_items_out() {
    let store = MemStore::demo();
    park_a_workspace_gate(&store).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    let (items, scope_row) = items_and_row(
        &backend,
        scope,
        ItemFilter {
            project_ids: Some(vec![ids::PROJECT_HTUI]),
            ..ItemFilter::default()
        },
    )
    .await;
    assert!(!items.is_empty());
    assert!(
        items
            .iter()
            .all(|item| item.project_id == ids::PROJECT_HTUI),
        "{items:?}"
    );
    assert_eq!(scope_row, Some(platform_row()));
}

/// D1: the nil startup scope asks for no scope row and answers none.
#[tokio::test]
async fn a_nil_workspace_answers_no_scope_row() {
    let backend = demo();
    let nil = Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let (items, scope_row) = items_and_row(&backend, nil, ItemFilter::default()).await;
    assert!(!items.is_empty());
    assert_eq!(scope_row, None);
}

/// D1, D2 offline: the mirror answers the same scope row (`seed_mirror` writes `project` with
/// its `owner_workspace_id`, no item), so the empty workspace group is still drawn.
#[tokio::test]
async fn offline_items_name_the_mirrored_scope_row() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "items-scope-row-offline", 1)
        .await
        .expect("open a throwaway mirror");
    htui_store::testkit::seed_mirror(&cache, &demo_data())
        .await
        .expect("the mirror is seeded");
    let backend = Backend::Offline { cache, since: None };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    let (items, scope_row) = items_and_row(&backend, scope, ItemFilter::default()).await;
    assert!(items.is_empty(), "the mirror holds no item");
    assert_eq!(scope_row, Some(platform_row()));
}

/// MOD-147 M3 review L5: a refused scope-row lookup (here the mirrored row's id is not a
/// uuid) costs the group, not the Backlog: the members are read alone (the demo's member items,
/// seeded into the mirror, all come back) and no row is named.
#[tokio::test]
async fn a_refused_scope_row_lookup_still_lists_the_members() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "items-scope-row-refused", 1)
        .await
        .expect("open a throwaway mirror");
    htui_store::testkit::seed_mirror(&cache, &demo_data())
        .await
        .expect("the mirror is seeded");
    let file = cache.dir().join(htui_store::cache::CACHE_FILE);
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", file.display()))
        .await
        .expect("open the mirror's file");
    sqlx::query("UPDATE project SET id = 'not-a-uuid' WHERE owner_workspace_id = ?")
        .bind(ids::WORKSPACE_PLATFORM.to_string())
        .execute(&pool)
        .await
        .expect("break the scope row");
    let demo = demo_data();
    for item in &demo.items {
        sqlx::query(
            "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, key, title, body, \
                                   status, priority, required_tags, touched_paths, step_graph_id, \
                                   version, created_by, created_at, updated_at, closed_at, resolution) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(item.id.to_string())
        .bind(item.project_id.to_string())
        .bind(item.kind_id.to_string())
        .bind(&item.key_prefix)
        .bind(i64::from(item.key_number))
        .bind(&item.key)
        .bind(&item.title)
        .bind(&item.body)
        .bind(item.status.as_str())
        .bind(i64::from(item.priority))
        .bind(serde_json::to_string(&item.required_tags).expect("tags serialise"))
        .bind(serde_json::to_string(&item.touched_paths).expect("paths serialise"))
        .bind(item.step_graph_id.map(|id| id.to_string()))
        .bind(i64::from(item.version))
        .bind(item.created_by.to_string())
        .bind(item.created_at.timestamp_micros())
        .bind(item.updated_at.timestamp_micros())
        .bind(item.closed_at.map(|at| at.timestamp_micros()))
        .bind(item.resolution.map(|r| r.as_str()))
        .execute(&pool)
        .await
        .expect("a mirror item row");
    }
    pool.close().await;
    let backend = Backend::Offline { cache, since: None };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    assert!(
        backend.scope_project(scope.workspace_id).await.is_err(),
        "the lookup is refused"
    );
    let (items, scope_row) = items_and_row(&backend, scope, ItemFilter::default()).await;
    let members = [ids::PROJECT_HTUI, ids::PROJECT_AGY];
    assert_eq!(
        items.len(),
        demo.items
            .iter()
            .filter(|i| members.contains(&i.project_id))
            .count(),
        "every member item is still listed"
    );
    assert!(!items.is_empty(), "the demo's member items are mirrored");
    assert!(items.iter().all(|i| members.contains(&i.project_id)));
    assert_eq!(scope_row, None);
}

/// The demo plus one open htui item needing `cuda`, a tag the demo box has neither probed nor
/// declared (MOD-13 blueprint E1: no demo item exercises the capability half on its own). The
/// mint is `mem.rs`'s `the_eleven_inherent_reads_answer_from_the_fixture`'s. Clones share
/// state, so the returned store sees what a `Backend` over its clone reads.
async fn with_cuda(store: MemStore) -> (MemStore, ItemId) {
    let id = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "needs a GPU toolchain".to_owned(),
            body: String::new(),
            required_tags: vec!["cuda".to_owned()],
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id;
    (store, id)
}

/// One `Items` read through `serve`, unwrapped.
async fn items_of(
    backend: &Backend,
    scope: &Scope,
    filter: ItemFilter,
    ready_here: bool,
) -> Vec<ItemSummary> {
    let reply = serve(
        backend,
        &StoreRequest::Items {
            scope: scope.clone(),
            filter,
            ready_here,
        },
    )
    .await;
    let StoreReply::Items { items, .. } = reply else {
        panic!("wrong reply variant: {reply:?}")
    };
    items
}

fn ids_of(rows: &[ItemSummary]) -> Vec<ItemId> {
    rows.iter().map(|row| row.id).collect()
}

/// `rows` as a set: sorted by id, so two reads in different orders compare by membership.
fn by_id(mut rows: Vec<ItemSummary>) -> Vec<ItemSummary> {
    rows.sort_by_key(|row| row.id);
    rows
}

/// MOD-13 D2: `ready_here` is ANA-9 §7.4 for this box, the same rows as
/// `MemStore::ready_items` (which `pg_criteria.rs` pins against `PgStore`); `ready_here` keeps
/// the Backlog's display order, `ready_items` is queue order (MOD-12 D4).
#[tokio::test]
async fn ready_here_equals_ready_items_for_this_box() {
    let (store, needs_cuda) = with_cuda(MemStore::demo()).await;
    let backend = Backend::memory(store.clone());
    let scope = platform_scope(&backend).await;

    let open = items_of(
        &backend,
        &scope,
        ItemFilter {
            ready: Some(true),
            ..ItemFilter::default()
        },
        false,
    )
    .await;
    assert!(
        ids_of(&open).contains(&needs_cuda),
        "the store-side half alone keeps the cuda item, so the capability half is exercised"
    );

    let ready = items_of(&backend, &scope, ItemFilter::default(), true).await;
    assert_eq!(
        by_id(ready.clone()),
        by_id(
            store
                .ready_items(&scope, ids::BOX)
                .await
                .expect("the read is total")
        )
    );
    let ready = ids_of(&ready);
    assert_eq!(
        ready,
        ids_of(&open)
            .into_iter()
            .filter(|id| ready.contains(id))
            .collect::<Vec<_>>(),
        "display order: the `items` rows, filtered"
    );
    for id in [ids::HTUI_ANA_2, ids::AGY_FEAT_1, ids::AGY_FIX_1] {
        assert!(ready.contains(&id), "{id:?} is ready on this box");
    }
    assert!(!ready.contains(&needs_cuda), "this box has no `cuda`");
}

/// MOD-13 D2: an unregistered box (`box_info()` is `None`) has no tags, as §7.4's
/// `LEFT JOIN … COALESCE`: only the untagged ready items stay.
#[tokio::test]
async fn ready_here_with_an_unregistered_box_keeps_only_untagged_items() {
    let store = MemStore::from_demo(DemoData {
        this_box: None,
        ..demo_data()
    });
    let backend = Backend::memory(store.clone());
    let scope = platform_scope(&backend).await;
    let ready = items_of(&backend, &scope, ItemFilter::default(), true).await;
    assert_eq!(
        by_id(ready.clone()),
        by_id(
            store
                .ready_items(&scope, BoxId::new())
                .await
                .expect("the read is total")
        )
    );
    assert_eq!(
        ids_of(&ready),
        [ids::HTUI_ANA_2, ids::AGY_FIX_1],
        "display order"
    );
}

/// MOD-13 D2: readiness stays one conjunct among the others.
#[tokio::test]
async fn ready_here_is_conjunctive_with_projects_tags_and_statuses() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let agy = items_of(
        &backend,
        &scope,
        ItemFilter {
            project_ids: Some(vec![ids::PROJECT_AGY]),
            ..ItemFilter::default()
        },
        true,
    )
    .await;
    assert_eq!(ids_of(&agy), [ids::AGY_FEAT_1, ids::AGY_FIX_1]);
    let rust = items_of(
        &backend,
        &scope,
        ItemFilter {
            tags: Some(vec!["rust".to_owned()]),
            ..ItemFilter::default()
        },
        true,
    )
    .await;
    assert_eq!(ids_of(&rust), [ids::AGY_FEAT_1]);
    let done = items_of(
        &backend,
        &scope,
        ItemFilter {
            states: Some(vec![ItemState::Done]),
            ..ItemFilter::default()
        },
        true,
    )
    .await;
    assert!(done.is_empty(), "a done item is never ready: {done:?}");
}

/// MOD-13 D2: without `ready_here` the read is the store's plain `items`, row for row, even
/// over a store with no box row.
#[tokio::test]
async fn ready_here_false_is_the_plain_read() {
    let backend = Backend::memory(MemStore::from_demo(DemoData {
        this_box: None,
        ..demo_data()
    }));
    let scope = platform_scope(&backend).await;
    let items = items_of(&backend, &scope, ItemFilter::default(), false).await;
    assert_eq!(
        items,
        backend
            .items(&scope, &ItemFilter::default())
            .await
            .expect("the memory store never fails")
    );
    assert_eq!(items.len(), 11, "the whole Platform scope");
}

/// MOD-13 D2's reason for not calling `Backend::ready_items`: offline, that refuses, while an
/// `Items` read with `ready_here` answers from the mirror (MOD-25: an offline box still
/// browses). `seed_mirror` mirrors this box's row but no item, so the answer is an empty
/// list — an answer, not `Failed`.
#[tokio::test]
async fn ready_here_answers_offline_where_ready_items_refuses() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "ready-here-offline", 1)
        .await
        .expect("open a throwaway mirror");
    htui_store::testkit::seed_mirror(&cache, &demo_data())
        .await
        .expect("the mirror is seeded");
    let backend = Backend::Offline { cache, since: None };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };
    assert!(
        backend.ready_items(&scope, ids::BOX).await.is_err(),
        "`ready_items` is refused offline"
    );
    let reply = serve(
        &backend,
        &StoreRequest::Items {
            scope,
            filter: ItemFilter::default(),
            ready_here: true,
        },
    )
    .await;
    assert!(
        matches!(&reply, StoreReply::Items { items, .. } if items.is_empty()),
        "answered from the mirror: {reply:?}"
    );
}

/// MOD-13 D2: the capability half keeps the store's order, and no box row means no tags.
#[test]
fn runnable_here_keeps_order_and_treats_none_as_no_tags() {
    let row = |key: &str, tags: &[&str]| ItemSummary {
        id: ItemId::new(),
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FEAT,
        key: key.to_owned(),
        key_prefix: "FEAT".to_owned(),
        key_number: 1,
        title: key.to_owned(),
        status: Status::Open,
        priority: 0,
        required_tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        updated_at: Utc::now(),
        touched_paths: Vec::new(),
        latest_run_status: None,
        latest_run_landing: None,
    };
    let rows = vec![
        row("C", &["gpu"]),
        row("A", &[]),
        row("B", &["rust", "gpu"]),
        row("D", &["cuda"]),
    ];
    let keys =
        |rows: Vec<ItemSummary>| -> Vec<String> { rows.into_iter().map(|row| row.key).collect() };
    let info = BoxInfo {
        box_id: ids::BOX,
        hostname: "DESKTOP-HTUI".to_owned(),
        os_family: OsFamily::Linux,
        probed_tags: vec!["gpu".to_owned()],
        declared_tags: vec!["rust".to_owned()],
        settings: Value::Null,
    };
    let here = HashMap::new();
    assert_eq!(
        keys(runnable_here(rows.clone(), Some(&info), &here)),
        ["C", "A", "B"],
        "probed and declared tags both count; store order is kept"
    );
    assert_eq!(keys(runnable_here(rows.clone(), None, &here)), ["A"]);
    // MOD-44 M3 P46: a row whose work runs on another box is judged on the tags that box
    // lacks (M3 review R1 E-L1: `missing_tags_of`'s answer).
    let elsewhere = HashMap::from([
        (rows[0].id, vec!["gpu".to_owned()]),
        (rows[3].id, Vec::new()),
    ]);
    assert_eq!(
        keys(runnable_here(rows.clone(), Some(&info), &elsewhere)),
        ["A", "B", "D"],
        "C's box lacks `gpu`, D's has `cuda`"
    );
    assert_eq!(keys(runnable_here(rows, None, &elsewhere)), ["A", "D"]);
}

#[tokio::test]
async fn serve_item_returns_the_body() {
    let backend = demo();
    let StoreReply::Item(item) = serve(&backend, &StoreRequest::Item(ids::HTUI_FEAT_1)).await
    else {
        panic!("wrong reply variant")
    };
    let item = item.expect("FEAT-1 is in the fixture");
    assert_eq!(item.key, "FEAT-1");
    assert!(!item.body.is_empty());
}

#[tokio::test]
async fn serve_links_walks_one_hop() {
    let backend = demo();
    let StoreReply::Links(graph) = serve(
        &backend,
        &StoreRequest::Links {
            id: ids::HTUI_FEAT_2,
            hops: 1,
        },
    )
    .await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(graph.root, ids::HTUI_FEAT_2);
    assert_eq!(
        graph.nodes.len(),
        3,
        "FEAT-2, the FEAT-1 it is blocked by, and the cross-project agy FEAT-1"
    );
}
