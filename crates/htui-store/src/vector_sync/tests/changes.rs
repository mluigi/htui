//! The `changes` topic of `tests`.
#![cfg(test)]

use super::*;

/// A hand-built change set: `project` with these rows.
fn listing(
    project: ProjectId,
    items: &[ItemId],
    requirements: &[RequirementId],
    owner_documents: &[DocumentId],
) -> IndexChanges {
    IndexChanges {
        projects: BTreeMap::from([(
            project,
            ProjectChanges {
                items: items.iter().copied().collect(),
                requirements: requirements.iter().copied().collect(),
                owner_documents: owner_documents.iter().copied().collect(),
                ..ProjectChanges::default()
            },
        )]),
    }
}

async fn mint_htui_item(read: &MemStore, title: &str) -> Item {
    read.mint_item(NewItem {
        id: ItemId::new(),
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FEAT,
        title: title.into(),
        body: "a body about incremental indexing".into(),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    })
    .await
    .unwrap()
}

async fn new_version_of(read: &MemStore, item: ItemId, kind: &str, body: &str) -> Document {
    read.write_document(NewDocument {
        id: DocumentId::new(),
        item_id: item,
        kind: kind.into(),
        title: "Revised".into(),
        body: body.into(),
        produced_by_step_id: None,
        created_by: ids::USER,
        created_at: Utc::now(),
    })
    .await
    .unwrap()
}

fn item_text(store: &MemVectorStore, id: ItemId) -> String {
    store
        .points()
        .into_iter()
        .find(|p| item_of(p) == Some(id) && p.point_type() == PointType::Item)
        .expect("the item has its point")
        .text
}

#[tokio::test]
async fn sync_changes_indexes_a_new_item_and_its_documents() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let since = clock(&read).await;
    let item = mint_htui_item(&read, "Incremental index").await;
    let doc = new_version_of(&read, item.id, "summary", "## One\na\n## Two\nb").await;
    let changes = changes_since(&read, &s.project_ids, since).await;

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
        .await
        .unwrap();
    assert_eq!(report.items_rebuilt, 1, "{report:?}");
    assert_eq!(report.points_upserted, 3, "the item and two sections");
    assert_eq!(report.points_deleted, 0);
    assert_eq!(guard.asked(), 0, "nothing is to go");
    let points: Vec<_> = store
        .points()
        .into_iter()
        .filter(|p| item_of(p) == Some(item.id))
        .collect();
    assert_eq!(points.len(), 3);
    assert_eq!(indexed_documents(&points), BTreeSet::from([doc.id]));
}

#[tokio::test]
async fn sync_changes_rebuilds_only_the_listed_items() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let rows = read.items(&s, &ItemFilter::default()).await.unwrap();
    let (listed, unlisted) = (rows[0].id, rows[1].id);
    let unlisted_before = item_text(&store, unlisted);
    edit_body(&read, listed, "the listed edit").await;
    edit_body(&read, unlisted, "the unlisted edit").await;

    let report = Indexer::sync_changes(
        &read,
        &s,
        &listing(ids::PROJECT_HTUI, &[listed], &[], &[]),
        &store,
        &Unguarded,
    )
    .await
    .unwrap();
    assert_eq!(report.items_rebuilt, 1, "{report:?}");
    assert_eq!(report.requirements_rebuilt, 0);
    assert!(item_text(&store, listed).contains("the listed edit"));
    assert_eq!(
        item_text(&store, unlisted),
        unlisted_before,
        "an unlisted stale item waits for its own listing or the full reconcile"
    );
}

#[tokio::test]
async fn a_new_document_version_reaches_the_index_through_its_item() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let item = item_with_documents(&read).await;
    let old = read.documents(item.id).await.unwrap().remove(0);
    let since = clock(&read).await;
    let new = new_version_of(&read, item.id, &old.kind, "## Verdict\nuse qdrant").await;
    let changes = changes_since(&read, &s.project_ids, since).await;
    assert_eq!(
        changes.projects[&ids::PROJECT_HTUI].items,
        BTreeSet::from([item.id]),
        "a document version lists its item"
    );

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
        .await
        .unwrap();
    assert_eq!(report.items_rebuilt, 1);
    assert!(report.points_deleted > 0, "{report:?}");
    assert_eq!(guard.asked(), 1);
    let points: Vec<_> = store
        .points()
        .into_iter()
        .filter(|p| item_of(p) == Some(item.id))
        .collect();
    let docs = indexed_documents(&points);
    assert!(docs.contains(&new.id));
    assert_eq!(docs, latest_documents(&read, item.id).await.unwrap());
}

#[tokio::test]
async fn sync_changes_rebuilds_an_amended_requirement() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
    let since = clock(&read).await;
    read.amend_requirement(
        row.id,
        row.version,
        RequirementPatch {
            body: Some("Search finds requirements incrementally.".into()),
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
    let changes = changes_since(&read, &s.project_ids, since).await;

    let report = Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(report.requirements_rebuilt, 1, "{report:?}");
    assert_eq!(
        report.requirements_unchanged, 0,
        "only the listed row is read"
    );
    let p = requirement_points(&store)
        .into_iter()
        .find(|p| p.subject.owner().requirement() == Some(row.id))
        .unwrap();
    assert!(p.text.contains("Search finds requirements incrementally."));
    assert!(
        matches!(p.subject, Subject::Requirement { version, .. } if version == row.version + 1)
    );
}

#[tokio::test]
async fn sync_changes_replaces_a_superseded_owner_document() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let p = ids::PROJECT_HTUI;
    let s = scope(vec![p]);
    let v1 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none\n## B\ntwo").await;
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    // An owner document the store does not have: an orphan, the full reconcile's to delete.
    let owner = read.project(p).await.unwrap().unwrap();
    let ghost = OwnerDocument {
        id: DocumentId::new(),
        kind: "notes".into(),
        ..v1.clone()
    };
    store
        .upsert(super::super::owner_document_points(&owner, &ghost))
        .await
        .unwrap();
    let since = clock(&read).await;
    let v2 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\nrewritten").await;
    let changes = changes_since(&read, &s.project_ids, since).await;
    assert_eq!(
        changes.projects[&p].owner_documents,
        BTreeSet::from([v2.id])
    );

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
        .await
        .unwrap();
    assert_eq!(report.points_deleted, 2, "v1's two sections, {report:?}");
    assert_eq!(guard.asked(), 1);
    let points = owner_document_points(&store);
    assert_eq!(
        indexed_documents(&points),
        BTreeSet::from([v2.id, ghost.id]),
        "the orphan stays for the full reconcile"
    );
}

#[tokio::test]
async fn sync_changes_leaves_a_deleted_rows_points_to_the_full_reconcile() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let s = scope(vec![ids::PROJECT_HTUI]);
    Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
    let ghost = plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;
    let before = store.points();

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(
        &read,
        &s,
        &listing(ids::PROJECT_HTUI, &[ghost], &[RequirementId::new()], &[]),
        &store,
        &guard,
    )
    .await
    .unwrap();
    assert_eq!(report, SyncReport::default());
    assert_eq!(guard.asked(), 0);
    assert_eq!(store.points(), before);
}

#[tokio::test]
async fn sync_changes_skips_an_item_listed_under_a_project_it_left() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    Indexer::sync(&read, &both, &store, &Unguarded)
        .await
        .unwrap();
    let item = item_with_documents(&read).await;
    let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
    edit_body(&read, item.id, "an edit listed under the wrong project").await;
    let before = store.points();

    let guard = CountingGuard::answering(true);
    let report = Indexer::sync_changes(
        &read,
        &both,
        &listing(ids::PROJECT_AGY, &[item.id], &[row.id], &[]),
        &store,
        &guard,
    )
    .await
    .unwrap();
    assert_eq!(report, SyncReport::default());
    assert_eq!(guard.asked(), 0);
    assert_eq!(store.points(), before);
}

#[tokio::test]
async fn a_refused_guard_stops_sync_changes_with_nothing_deleted() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
    Indexer::sync(&read, &both, &store, &Unguarded)
        .await
        .unwrap();
    let item = item_with_documents(&read).await;
    let old = read.documents(item.id).await.unwrap().remove(0);
    let agy = read
        .items(&scope(vec![ids::PROJECT_AGY]), &ItemFilter::default())
        .await
        .unwrap()[0]
        .id;
    let held = |store: &MemVectorStore| {
        let points: Vec<_> = store
            .points()
            .into_iter()
            .filter(|p| item_of(p) == Some(item.id))
            .collect();
        indexed_documents(&points)
    };
    let before = held(&store);
    let since = clock(&read).await;
    new_version_of(&read, item.id, &old.kind, "## Verdict\nrefused").await;
    edit_body(&read, agy, "an agy edit after the refusal").await;
    let changes = changes_since(&read, &both.project_ids, since).await;
    assert_eq!(changes.projects.len(), 2);

    let guard = CountingGuard::answering(false);
    let report = Indexer::sync_changes(&read, &both, &changes, &store, &guard)
        .await
        .unwrap();
    assert!(report.abandoned);
    assert_eq!(report.points_deleted, 0);
    assert_eq!(guard.asked(), 1);
    let after = held(&store);
    assert!(
        before.is_subset(&after) && after.len() > before.len(),
        "the superseded version's points stay beside the new one's: {before:?} {after:?}"
    );
    assert!(
        !item_text(&store, agy).contains("after the refusal"),
        "no later project is visited"
    );
}

#[tokio::test]
async fn after_sync_changes_a_full_sync_rebuilds_nothing() {
    let read = MemStore::demo();
    let store = MemVectorStore::new();
    let p = ids::PROJECT_HTUI;
    let both = scope(vec![p, ids::PROJECT_AGY]);
    write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none").await;
    Indexer::sync(&read, &both, &store, &Unguarded)
        .await
        .unwrap();
    let since = clock(&read).await;

    mint_htui_item(&read, "Minted after the reconcile").await;
    let item = item_with_documents(&read).await;
    let old = read.documents(item.id).await.unwrap().remove(0);
    new_version_of(&read, item.id, &old.kind, "## Verdict\nnewer").await;
    let fix = read.item(ids::HTUI_FIX_1).await.unwrap().unwrap();
    edit_body(&read, fix.id, "an edited closed item").await;
    let agy = read
        .items(&scope(vec![ids::PROJECT_AGY]), &ItemFilter::default())
        .await
        .unwrap()[0]
        .clone();
    let to = Status::ALL
        .iter()
        .copied()
        .find(|&to| to != agy.status && htui_core::store::legal_move(agy.status, to).is_ok())
        .expect("the agy item can move");
    assert!(read.transition(agy.id, agy.status, to).await.unwrap());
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
    write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\ntwo\n## B\nthree").await;

    let changes = changes_since(&read, &both.project_ids, since).await;
    let report = Indexer::sync_changes(&read, &both, &changes, &store, &Unguarded)
        .await
        .unwrap();
    assert!(report.items_rebuilt >= 4, "{report:?}");
    assert_eq!(report.requirements_rebuilt, 1);

    let full = Indexer::sync(&read, &both, &store, &Unguarded)
        .await
        .unwrap();
    assert_eq!(full.items_rebuilt, 0, "{full:?}");
    assert_eq!(full.requirements_rebuilt, 0);
    assert_eq!(full.points_upserted, 0);
    assert_eq!(full.points_deleted, 0);
}
