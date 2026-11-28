//! The `merge` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-112 M3 D12: two events of one step with the same snippet are two hits; the same event
/// from two collections is still one.
#[test]
fn merge_keeps_two_events_with_one_snippet_apart() {
    use htui_core::model::{EventKind, EventRole, ItemId, RunId, StepId};
    use htui_store::vector::HitAbout;

    let (item, run, step) = (ItemId::new(), RunId::new(), StepId::new());
    let event = |seq: i32, score: f32| Hit {
        point_type: PointType::Transcript,
        owner: Owner::Step(step),
        about: Some(HitAbout::Transcript {
            item,
            run,
            step,
            phase: "implement".to_owned(),
            seq,
            kind: EventKind::FollowUp,
            role: EventRole::User,
        }),
        ..hit("HTUI-1", "go on", score)
    };
    let merged = merge_hits(
        vec![vec![event(3, 0.9), event(5, 0.8)], vec![event(3, 0.7)]],
        10,
    );
    let seqs: Vec<i32> = merged
        .iter()
        .filter_map(|h| match &h.about {
            Some(HitAbout::Transcript { seq, .. }) => Some(*seq),
            _ => None,
        })
        .collect();
    assert_eq!(seqs, [3, 5]);
}

/// D9: hits merge best first, a hit two collections hold is kept once (its best), and the
/// merged list is cut to the limit.
#[test]
fn merged_hits_are_best_first_deduplicated_and_cut_to_the_limit() {
    let shared = hit("SHARED-1", "in two workspaces", 0.5);
    let lower_copy = Hit {
        score: 0.25,
        ..shared.clone()
    };
    let a = vec![hit("A-1", "a one", 0.9), shared.clone()];
    let b = vec![
        hit("B-1", "b one", 0.7),
        lower_copy,
        hit("B-2", "b two", 0.1),
    ];

    let merged = merge_hits(vec![a.clone(), b.clone()], 10);
    let keys: Vec<&str> = merged.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(keys, ["A-1", "B-1", "SHARED-1", "B-2"]);
    assert!(
        (merged[2].score - 0.5).abs() < f32::EPSILON,
        "the best copy is kept"
    );

    let cut = merge_hits(vec![a, b], 2);
    let keys: Vec<&str> = cut.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(keys, ["A-1", "B-1"]);
    assert!(merge_hits(Vec::new(), 10).is_empty());
}

/// D9: each workspace's collection is searched only when that workspace is named; the global
/// one always; `Everywhere` searches every collection and finds a project two workspaces
/// share once.
#[tokio::test]
async fn a_search_reads_the_named_workspaces_collections_and_the_global_one() {
    use htui_core::model::ProjectId;
    const WORDS: &str = "lighthouse beacon";
    let (ws_a, ws_b) = (WorkspaceId::new(), WorkspaceId::new());
    let (pa, pb, shared) = (ProjectId::new(), ProjectId::new(), ProjectId::new());
    let index = MemIndex::new();
    let both = point(shared, "SHARED-1", WORDS);
    index
        .store(&IndexedCollection::Workspace(ws_a))
        .upsert(vec![point(pa, "A-1", WORDS), both.clone()])
        .await
        .expect("the fake upserts");
    index
        .store(&IndexedCollection::Workspace(ws_b))
        .upsert(vec![point(pb, "B-1", WORDS), both])
        .await
        .expect("the fake upserts");
    index
        .store(&IndexedCollection::Global)
        .upsert(vec![point(pa, "G-1", WORDS)])
        .await
        .expect("the fake upserts");
    let query = concepts::query(WORDS, vec![pa, pb, shared], false, 10);
    let keys = |hits: Result<Vec<Hit>, String>| {
        let mut keys: Vec<String> = hits
            .expect("the fake answers")
            .into_iter()
            .map(|h| h.key)
            .collect();
        keys.sort_unstable();
        keys
    };

    let only_a = index
        .search(SearchIn::Workspaces(vec![ws_a]), query.clone())
        .await;
    assert_eq!(keys(only_a), ["A-1", "G-1", "SHARED-1"]);
    let only_b = index
        .search(SearchIn::Workspaces(vec![ws_b]), query.clone())
        .await;
    assert_eq!(keys(only_b), ["B-1", "G-1", "SHARED-1"]);
    let neither = index
        .search(
            SearchIn::Workspaces(vec![WorkspaceId::new()]),
            query.clone(),
        )
        .await;
    assert_eq!(keys(neither), ["G-1"], "a missing collection adds nothing");
    let everywhere = index.search(SearchIn::Everywhere, query.clone()).await;
    assert_eq!(keys(everywhere), ["A-1", "B-1", "G-1", "SHARED-1"]);
    let named_both = index
        .search(SearchIn::Workspaces(vec![ws_a, ws_b]), query)
        .await;
    assert_eq!(keys(named_both), ["A-1", "B-1", "G-1", "SHARED-1"]);
}

/// D9: the overlay's search reads its workspace's collection: a point indexed into another
/// workspace's is not found.
#[tokio::test]
async fn the_overlays_search_reads_its_own_workspaces_collection() {
    let (backend, scope) = platform().await;
    let elsewhere = IndexedCollection::Workspace(WorkspaceId::new());
    let index = Arc::new(MemIndex::new());
    index.seed(&elsewhere, &backend, &scope).await;
    let mut runtime = ConceptsRuntime::new(index.clone());
    let query = concepts::query(
        &feat_1_title(&backend).await,
        scope.project_ids.clone(),
        false,
        10,
    );
    let request = StoreRequest::SearchConcepts {
        query: query.clone(),
        scope_row_of: None,
        workspace: scope.workspace_id,
    };
    let replies = serve_one(&mut runtime, &backend, &envelope(1, request.clone())).await;
    assert_eq!(hits(&replies[0].reply).1, &Ok(Vec::new()));

    index
        .seed(
            &IndexedCollection::Workspace(scope.workspace_id),
            &backend,
            &scope,
        )
        .await;
    let replies = serve_one(&mut runtime, &backend, &envelope(2, request)).await;
    assert!(
        !hits(&replies[0].reply)
            .1
            .as_ref()
            .expect("no failure")
            .is_empty(),
        "its own collection answers"
    );
}

/// D9: a nil workspace (the startup one) is no search.
#[tokio::test]
async fn a_search_in_the_nil_workspace_answers_empty_without_the_index() {
    let (backend, scope) = platform().await;
    let mut runtime = ConceptsRuntime::new(Arc::new(MemIndex::new().failing("boom")));
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime.serve(
        &backend,
        &tx,
        &envelope(
            1,
            StoreRequest::SearchConcepts {
                query: concepts::query("anything", scope.project_ids, false, 10),
                scope_row_of: None,
                workspace: WorkspaceId::from_uuid(Uuid::nil()),
            },
        ),
    );
    let ConceptsServed::Reply(reply) = served else {
        panic!("answered at once, got {served:?}")
    };
    assert_eq!(hits(&reply).1, &Ok(Vec::new()));
}
