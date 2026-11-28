//! The `items` topic of `tests`.
#![cfg(test)]

use super::*;

#[test]
fn markdown_splits_at_headings_and_length() {
    let text = "intro\n# Title\nbody\n## One\na\n### Deeper stays\nb\n## Two\nc";
    assert_eq!(
        chunk_markdown(text, 1000),
        [
            "intro",
            "# Title\nbody",
            "## One\na\n### Deeper stays\nb",
            "## Two\nc"
        ]
    );
    let long = "line of text\n".repeat(10);
    let parts = chunk_markdown(&long, 40);
    assert!(parts.len() > 1);
    assert!(parts.iter().all(|p| p.chars().count() <= 40));
    assert!(chunk_markdown("\n\n  \n", 100).is_empty());
}

#[tokio::test]
async fn first_sync_indexes_items_and_their_latest_documents() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    let items = read
        .items(&scope(vec![ids::PROJECT_HTUI]), &ItemFilter::default())
        .await
        .unwrap();
    assert_eq!(report.items_rebuilt, items.len());
    assert_eq!(report.items_unchanged, 0);
    let points = store.points();
    assert_eq!(report.points_upserted, points.len());
    assert!(points.iter().all(|p| p.project_id == ids::PROJECT_HTUI));
    assert_eq!(
        points
            .iter()
            .filter(|p| p.point_type() == PointType::Item)
            .count(),
        items.len()
    );
    let with_docs = item_with_documents(&read).await;
    let latest = latest_documents(&read, with_docs.id).await.unwrap();
    let indexed_docs: BTreeSet<DocumentId> = points
        .iter()
        .filter(|p| item_of(p) == Some(with_docs.id))
        .filter_map(|p| p.document.as_ref().map(|d| d.id))
        .collect();
    assert_eq!(indexed_docs, latest);
}

#[tokio::test]
async fn a_second_sync_with_no_change_writes_nothing() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.upserted();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.items_rebuilt, 0);
    assert_eq!(report.points_upserted, 0);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.upserted(), before);
}

#[tokio::test]
async fn an_edited_item_is_rebuilt_alone() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let item = item_with_documents(&read).await;
    read.update_item(
        item.id,
        item.version,
        ItemPatch {
            body: Some("rewritten body about vector search".into()),
            author_id: ids::USER,
            ..ItemPatch::default()
        },
    )
    .await
    .unwrap();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.items_rebuilt, 1);
    let text = store
        .points()
        .into_iter()
        .find(|p| item_of(p) == Some(item.id) && p.point_type() == PointType::Item)
        .unwrap()
        .text;
    assert!(text.contains("rewritten body about vector search"));
}

#[tokio::test]
async fn a_status_move_reaches_the_document_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let item = item_with_documents(&read).await;
    let to = Status::ALL
        .iter()
        .copied()
        .find(|&to| to != item.status && htui_core::store::legal_move(item.status, to).is_ok())
        .expect("the demo item can move");
    assert!(read.transition(item.id, item.status, to).await.unwrap());
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.items_rebuilt, 1);
    assert!(
        store
            .points()
            .iter()
            .filter(|p| item_of(p) == Some(item.id))
            .all(|p| matches!(p.subject, Subject::Item { status, .. } if status == to))
    );
}

#[tokio::test]
async fn a_new_document_version_replaces_the_old_one() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let item = item_with_documents(&read).await;
    let old = read.documents(item.id).await.unwrap().remove(0);
    let new = read
        .write_document(NewDocument {
            id: DocumentId::new(),
            item_id: item.id,
            kind: old.kind.clone(),
            title: "Revised".into(),
            body: "## Verdict\nuse qdrant".into(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .unwrap();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.items_rebuilt, 1);
    let docs: BTreeSet<DocumentId> = store
        .points()
        .iter()
        .filter_map(|p| p.document.as_ref().map(|d| d.id))
        .collect();
    assert!(docs.contains(&new.id));
    assert!(!docs.contains(&old.id));
}

#[tokio::test]
async fn points_of_unlisted_items_are_deleted_and_other_projects_kept() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    Indexer::sync(
        &read,
        &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]),
        &store,
        &Unguarded,
    )
    .await
    .unwrap();
    let agy_before = store
        .points()
        .iter()
        .filter(|p| p.project_id == ids::PROJECT_AGY)
        .count();
    // An item the store does not have, as if it had been removed since the last sync.
    let mut ghost = item_point(&item_with_documents(&read).await);
    let ghost_id = ItemId::new();
    if let Subject::Item { id, .. } = &mut ghost.subject {
        *id = ghost_id;
    }
    store.upsert(vec![ghost.clone()]).await.unwrap();

    let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.points_deleted, 1);
    assert!(store.points().iter().all(|p| item_of(p) != Some(ghost_id)));
    let agy_after = store
        .points()
        .iter()
        .filter(|p| p.project_id == ids::PROJECT_AGY)
        .count();
    assert_eq!(agy_before, agy_after);
}

#[tokio::test]
async fn requirements_get_one_point_each_and_a_second_sync_writes_nothing() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let first = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let rows = read
        .requirements(ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .unwrap();
    assert!(!rows.is_empty(), "the demo fixture has htui requirements");
    assert_eq!(first.requirements_rebuilt, rows.len());
    let points = requirement_points(&store);
    assert_eq!(points.len(), rows.len());
    for row in &rows {
        let p = points
            .iter()
            .find(|p| p.subject.owner().requirement() == Some(row.id))
            .expect("a point per row");
        assert_eq!(p.key, row.key);
        assert!(p.text.starts_with(&format!("{} {}", row.key, row.body)));
        assert!(p.text.contains(&row.rationale));
    }

    let second = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(second.requirements_rebuilt, 0);
    assert_eq!(second.requirements_unchanged, rows.len());
    assert_eq!(second.points_upserted, 0);
    assert_eq!(second.points_deleted, 0);
}

#[tokio::test]
async fn an_amended_requirement_is_rebuilt_alone() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
    read.amend_requirement(
        row.id,
        row.version,
        RequirementPatch {
            body: Some("Search finds requirements by meaning.".into()),
            rationale: None,
            priority: None,
            author_id: ids::USER,
            box_id: Some(ids::BOX),
            reason: "amended".into(),
        },
        ids::HTUI_FEAT_3,
    )
    .await
    .unwrap();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.requirements_rebuilt, 1);
    assert_eq!(report.items_rebuilt, 0);
    assert_eq!(report.points_upserted, 1);
    let p = requirement_points(&store)
        .into_iter()
        .find(|p| p.subject.owner().requirement() == Some(row.id))
        .unwrap();
    assert!(p.text.contains("Search finds requirements by meaning."));
    assert!(
        matches!(p.subject, Subject::Requirement { version, .. } if version == row.version + 1)
    );
}

#[tokio::test]
async fn a_withdrawn_requirement_keeps_its_point_with_its_state() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
    read.withdraw_requirement(
        row.id,
        row.version,
        ids::HTUI_FEAT_3,
        ids::USER,
        Some(ids::BOX),
    )
    .await
    .unwrap();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.requirements_rebuilt, 1);
    let p = requirement_points(&store)
        .into_iter()
        .find(|p| p.subject.owner().requirement() == Some(row.id))
        .expect("a withdrawn requirement stays indexed");
    assert!(matches!(
        p.subject,
        Subject::Requirement {
            state: RequirementState::Withdrawn,
            ..
        }
    ));
}

#[tokio::test]
async fn points_of_requirements_no_longer_listed_are_deleted() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
    let mut ghost = requirement_point(&row);
    if let Subject::Requirement { id, .. } = &mut ghost.subject {
        *id = RequirementId::new();
    }
    store.upsert(vec![ghost.clone()]).await.unwrap();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.points_deleted, 1);
    assert!(store.points().iter().all(|p| p.id() != ghost.id()));
}

/// MOD-147 M4 D4, D5: each kind's newest version only, keyed by the owner's slug, headed
/// `"{slug} {title} ({kind})"`; an empty body is one point.
#[tokio::test]
async fn the_first_sync_indexes_each_kinds_newest_owner_document_keyed_by_the_slug() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    assert!(
        read.owner_documents(ids::PROJECT_HTUI)
            .await
            .unwrap()
            .is_empty(),
        "the demo htui project owns no document"
    );
    let p = ids::PROJECT_HTUI;
    let v1 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## Aim\nfirst").await;
    let v2 = write_owner_document(
        &read,
        p,
        GOALS_KIND,
        "Goals",
        "## Aim\nsecond\n## Next\nmore",
    )
    .await;
    let notes = write_owner_document(&read, p, "notes", "Notes", "").await;
    let report = Indexer::sync(&read, &scope(vec![p]), &store, &Unguarded)
        .await
        .unwrap();

    let points = owner_document_points(&store);
    assert_eq!(
        indexed_documents(&points),
        BTreeSet::from([v2.id, notes.id])
    );
    assert!(!indexed_documents(&points).contains(&v1.id));
    assert_eq!(points.len(), 3, "two goals sections, one empty notes point");
    let slug = read.project(p).await.unwrap().unwrap().slug;
    for point in &points {
        let doc = point
            .document
            .as_ref()
            .expect("an owner document is a document point");
        assert_eq!(point.key, slug);
        assert_eq!(point.project_id, p);
        assert_eq!(point.point_type(), PointType::Document);
        assert_eq!(point.subject.owner(), Owner::Document(doc.id));
        assert_eq!(
            point.id(),
            crate::vector::document_point_id(doc.id, doc.chunk)
        );
    }
    let goals = points
        .iter()
        .find(|q| {
            q.document
                .as_ref()
                .is_some_and(|d| d.id == v2.id && d.chunk == 0)
        })
        .unwrap();
    assert_eq!(
        goals.text,
        format!("{slug} Goals (goals)\n\n## Aim\nsecond")
    );
    assert_eq!(goals.updated_at, v2.created_at);
    assert_eq!(goals.document.as_ref().unwrap().version, 2);
    let empty = points
        .iter()
        .find(|q| q.document.as_ref().is_some_and(|d| d.id == notes.id))
        .unwrap();
    assert_eq!(empty.text, format!("{slug} Notes (notes)"));
    assert_eq!(report.points_upserted, store.points().len());
}

/// MOD-147 M4 D5: an owner document in step is neither rewritten nor deleted.
#[tokio::test]
async fn a_second_sync_writes_and_deletes_no_owner_document_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    write_owner_document(
        &read,
        ids::PROJECT_HTUI,
        GOALS_KIND,
        "Goals",
        "## Aim\nship",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.upserted();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.points_upserted, 0);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.upserted(), before);
    assert_eq!(owner_document_points(&store).len(), 1);
}

/// MOD-147 M4 D5: a new version's points replace the old version's.
#[tokio::test]
async fn a_new_owner_document_version_replaces_the_old_ones_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let p = ids::PROJECT_HTUI;
    let old = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none\n## B\ntwo").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(owner_document_points(&store).len(), 2);
    let new = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\nrewritten").await;
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.items_rebuilt, 0);
    assert_eq!(report.points_upserted, 1, "the new version's one section");
    assert_eq!(report.points_deleted, 2, "the old version's two sections");
    let points = owner_document_points(&store);
    assert_eq!(indexed_documents(&points), BTreeSet::from([new.id]));
    assert!(!indexed_documents(&points).contains(&old.id));
}

/// MOD-147 M4 R1 L1: a newest owner document missing one of its sections' points (a failed
/// upsert on an earlier sync) is not in step: the next sync writes all of its sections again
/// and deletes none of them.
#[tokio::test]
async fn a_half_indexed_owner_document_is_rebuilt_whole() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let goals = write_owner_document(
        &read,
        ids::PROJECT_HTUI,
        GOALS_KIND,
        "Goals",
        "## A\none\n## B\ntwo",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(owner_document_points(&store).len(), 2);
    store
        .delete(vec![crate::vector::document_point_id(goals.id, 1)])
        .await
        .unwrap();
    assert_eq!(owner_document_points(&store).len(), 1);

    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(
        report.points_upserted, 2,
        "both sections, rewritten together"
    );
    assert_eq!(report.points_deleted, 0);
    let points = owner_document_points(&store);
    assert_eq!(points.len(), 2);
    assert_eq!(indexed_documents(&points), BTreeSet::from([goals.id]));

    let again = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(again.points_upserted, 0, "whole again, so in step");
}

/// MOD-147 M4 R1 (fix-round verifier, low): a newest owner document holding more points than
/// it has sections (a chunking change without a payload stamp bump) is rebuilt once and loses
/// the extra points, rather than being rewritten on every sync with the extras kept.
#[tokio::test]
async fn an_owner_document_with_extra_points_loses_them_and_settles() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let goals = write_owner_document(
        &read,
        ids::PROJECT_HTUI,
        GOALS_KIND,
        "Goals",
        "## A\none\n## B\ntwo",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let mut extra = owner_document_points(&store)
        .into_iter()
        .next()
        .expect("an owner-document point");
    if let Some(doc) = extra.document.as_mut() {
        doc.chunk = 5;
    }
    store.upsert(vec![extra]).await.unwrap();
    assert_eq!(owner_document_points(&store).len(), 3);

    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.points_upserted, 2, "its two sections, rewritten");
    assert_eq!(report.points_deleted, 1, "the extra point");
    let points = owner_document_points(&store);
    assert_eq!(points.len(), 2);
    assert_eq!(indexed_documents(&points), BTreeSet::from([goals.id]));

    let again = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(again.points_upserted, 0, "in step from now on");
    assert_eq!(again.points_deleted, 0);
}

/// MOD-147 M4 D5: the item pass never takes an owner-document point for an item orphan.
#[tokio::test]
async fn an_item_sync_leaves_owner_document_points_alone() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    write_owner_document(
        &read,
        ids::PROJECT_HTUI,
        GOALS_KIND,
        "Goals",
        "## Aim\nship",
    )
    .await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let owned = owner_document_points(&store);
    let item = item_with_documents(&read).await;
    read.update_item(
        item.id,
        item.version,
        ItemPatch {
            body: Some("an edit beside an owner document".into()),
            author_id: ids::USER,
            ..ItemPatch::default()
        },
    )
    .await
    .unwrap();
    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.items_rebuilt, 1);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(owner_document_points(&store), owned);
}

fn search(projects: &[ProjectId], text: &str) -> SearchQuery {
    SearchQuery {
        text: text.into(),
        projects: projects.to_vec(),
        types: vec![],
        statuses: vec![],
        resolutions: vec![],
        limit: 100,
    }
}

/// MOD-147 M4 D6: syncing the Platform workspace's search scope indexes its scope row's `WS`
/// items and its goals document, which a search of the widened projects finds and one of the
/// members alone does not.
#[tokio::test]
async fn a_sync_over_the_workspace_search_scope_indexes_the_scope_row() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let ws = read
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
            title: "Cross-project zircon search".into(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .unwrap();
    let goals = write_owner_document(
        &read,
        ids::PROJECT_SCOPE_PLATFORM,
        GOALS_KIND,
        "Goals",
        "## Aim\none zircon search for the platform",
    )
    .await;
    let members = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    let wide = workspace_search_scope(&read, &members).await;
    Indexer::sync(&read, &wide, &store, &Unguarded)
        .await
        .unwrap();

    let points = store.points();
    assert!(
        points
            .iter()
            .any(|p| item_of(p) == Some(ws.id) && p.key == ws.key && ws.key.starts_with("WS-")),
        "the scope row's WS item"
    );
    let goal = points
        .iter()
        .find(|p| p.subject.owner() == Owner::Document(goals.id))
        .expect("the workspace's goals document");
    assert_eq!(goal.key, "@platform");
    assert_eq!(goal.project_id, ids::PROJECT_SCOPE_PLATFORM);

    let found = |hits: &[crate::vector::Hit]| {
        (
            hits.iter().any(|h| h.owner == Owner::Item(ws.id)),
            hits.iter().any(|h| h.owner == Owner::Document(goals.id)),
        )
    };
    let wide_hits = store
        .search(&search(&wide.project_ids, "zircon"))
        .await
        .unwrap();
    assert_eq!(found(&wide_hits), (true, true));
    let member_hits = store
        .search(&search(&members.project_ids, "zircon"))
        .await
        .unwrap();
    assert_eq!(found(&member_hits), (false, false));
}

/// MOD-147 M4 D6: the scope row goes first; a nil workspace and one without a scope row keep
/// the scope as asked.
#[tokio::test]
async fn the_workspace_search_scope_puts_the_scope_row_first_or_keeps_the_scope() {
    let read = MemStore::demo();
    let members = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    let wide = workspace_search_scope(&read, &members).await;
    assert_eq!(
        wide.project_ids,
        [
            ids::PROJECT_SCOPE_PLATFORM,
            ids::PROJECT_HTUI,
            ids::PROJECT_AGY
        ]
    );
    assert_eq!(wide.workspace_id, members.workspace_id);
    let nil = Scope {
        workspace_id: WorkspaceId::from_uuid(Uuid::nil()),
        project_ids: vec![ids::PROJECT_HTUI],
    };
    assert_eq!(workspace_search_scope(&read, &nil).await, nil);
    let rowless = Scope {
        workspace_id: WorkspaceId::from_uuid(Uuid::from_u128(0xdead)),
        project_ids: vec![ids::PROJECT_HTUI],
    };
    assert_eq!(workspace_search_scope(&read, &rowless).await, rowless);
}

/// MOD-159 D6: a guard answering `false` stops the pass before its delete batch: every
/// point stays, and the report says the pass was abandoned.
#[tokio::test]
async fn a_refused_guard_deletes_nothing_and_marks_the_pass_abandoned() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let ghost = plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;
    let before = store.points();

    let guard = CountingGuard::answering(false);
    let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
    assert!(report.abandoned);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(guard.asked(), 1);
    assert_eq!(store.points(), before);
    assert!(store.points().iter().any(|p| item_of(p) == Some(ghost)));

    let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    assert!(!report.abandoned);
    assert_eq!(
        report.points_deleted, 1,
        "the deleted item's point still goes"
    );
    assert!(store.points().iter().all(|p| item_of(p) != Some(ghost)));
}

/// MOD-159 D6: the guard is asked once per project with something to delete, never on a
/// pass that only writes or does nothing, and a refusal stops the pass at once.
#[tokio::test]
async fn the_guard_is_asked_once_per_project_with_something_to_delete() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    let first = CountingGuard::answering(true);
    Indexer::sync(&read, &both, &store, &first).await.unwrap();
    assert_eq!(first.asked(), 0, "a first build deletes nothing");

    let item = item_with_documents(&read).await;
    read.update_item(
        item.id,
        item.version,
        ItemPatch {
            body: Some("an edit that only writes".into()),
            author_id: ids::USER,
            ..ItemPatch::default()
        },
    )
    .await
    .unwrap();
    let writes = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &both, &store, &writes).await.unwrap();
    assert_eq!(report.items_rebuilt, 1);
    assert_eq!(
        writes.asked(),
        0,
        "a rebuild under the same point IDs deletes nothing"
    );

    plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;
    plant_ghost_item(&read, &store, ids::PROJECT_AGY).await;
    let refused = CountingGuard::answering(false);
    let report = Indexer::sync(&read, &both, &store, &refused).await.unwrap();
    assert!(report.abandoned);
    assert_eq!(refused.asked(), 1, "the refusal stops the pass at once");

    let granted = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &both, &store, &granted).await.unwrap();
    assert!(!report.abandoned);
    assert_eq!(granted.asked(), 2);
    assert_eq!(report.points_deleted, 2);

    let idle = CountingGuard::answering(true);
    Indexer::sync(&read, &both, &store, &idle).await.unwrap();
    assert_eq!(idle.asked(), 0, "nothing to delete, nothing asked");
}

/// MOD-159 D6: an item created after the listing, whose points another indexer already
/// wrote, is the project's on a re-listing, so its points stay for the next pass. Nothing
/// else was to go, so the guard is never asked (review R1: it is asked after the
/// confirmation, only for a batch that is not empty).
#[tokio::test]
async fn an_item_created_after_the_listing_keeps_its_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let item = item_with_documents(&read).await;
    let before = store.points();
    assert!(
        before
            .iter()
            .filter(|p| item_of(p) == Some(item.id))
            .count()
            > 1
    );

    let late = Unlisted {
        item: Some(item.id),
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
    assert_eq!(
        guard.asked(),
        0,
        "the re-listing kept its points, so nothing is to go"
    );
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);
}

/// MOD-159 D6: as an item, a requirement created after the listing.
#[tokio::test]
async fn a_requirement_created_after_the_listing_keeps_its_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();
    assert!(
        before
            .iter()
            .any(|p| p.subject.owner().requirement() == Some(ids::REQ_STO_1))
    );

    let late = Unlisted {
        requirement: Some(ids::REQ_STO_1),
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
    assert_eq!(guard.asked(), 0, "nothing is to go");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);
}

/// MOD-159 D6: an owner document that became the newest of its kind after the listing keeps
/// its points; one the re-listing shows superseded loses them.
#[tokio::test]
async fn an_owner_document_newest_after_the_listing_keeps_its_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    let p = ids::PROJECT_HTUI;
    let v1 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none\n## B\ntwo").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let before = store.points();

    let late = Unlisted {
        document: Mutex::new(Some(v1.id)),
        ..Unlisted::over(&read)
    };
    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
    assert_eq!(guard.asked(), 0, "nothing is to go");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(store.points(), before);

    // v2 now exists and v1's points are again unlisted: the re-listing shows v1 superseded.
    let v2 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\nrewritten").await;
    let late = Unlisted {
        document: Mutex::new(Some(v1.id)),
        ..Unlisted::over(&read)
    };
    let report = Indexer::sync(&late, &s, &store, &Unguarded).await.unwrap();
    assert_eq!(report.points_deleted, 2, "v1's two sections");
    let points = owner_document_points(&store);
    assert_eq!(indexed_documents(&points), BTreeSet::from([v2.id]));
}

/// MOD-159 D6 (review R1): a point of a real item held under another project, as when the
/// item moved there, is an orphan of the project it names: that project's listing misses the
/// item, so the point goes.
#[tokio::test]
async fn an_item_moved_to_another_project_loses_its_points() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let item = item_with_documents(&read).await;
    assert_eq!(item.project_id, ids::PROJECT_HTUI);
    let mut moved = item_point(&item);
    moved.project_id = ids::PROJECT_AGY;
    store.upsert(vec![moved]).await.unwrap();

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_AGY]), &store, &guard)
        .await
        .unwrap();
    assert_eq!(guard.asked(), 1);
    assert_eq!(report.points_deleted, 1, "{report:?}");
    assert!(store.points().iter().all(|p| item_of(p) != Some(item.id)));
}

#[tokio::test]
async fn a_closed_item_carries_its_resolution_on_every_point() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let fix = read.item(ids::HTUI_FIX_1).await.unwrap().unwrap();
    assert_eq!(fix.status, Status::Closed);
    // The demo's closed item has no documents; give it one, so the document half is pinned.
    read.write_document(NewDocument {
        id: DocumentId::new(),
        item_id: fix.id,
        kind: "summary".into(),
        title: "Summary".into(),
        body: "## Verdict\nrestore the terminal".into(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    })
    .await
    .unwrap();
    Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
        .await
        .unwrap();
    let points: Vec<_> = store
        .points()
        .into_iter()
        .filter(|p| item_of(p) == Some(fix.id))
        .collect();
    assert!(
        points.iter().any(|p| p.point_type() == PointType::Document),
        "{points:?}"
    );
    assert!(points.iter().all(|p| matches!(
        p.subject,
        Subject::Item {
            resolution: Some(Resolution::Done),
            ..
        }
    )));
    assert!(
        store
            .points()
            .iter()
            .filter(
                |p| matches!(p.subject, Subject::Item { status, .. } if status != Status::Closed)
            )
            .all(|p| matches!(
                p.subject,
                Subject::Item {
                    resolution: None,
                    ..
                }
            ))
    );
}
