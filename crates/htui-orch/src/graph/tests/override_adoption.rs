//! The `override_adoption` topic of `tests`.
#![cfg(test)]

use super::*;

/// The `<key>-override` graph's phase names, by position: what a clone of the feature default
/// holds.
async fn phase_names(store: &MemStore, graph: StepGraphId) -> Vec<String> {
    store
        .phases(graph)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|phase| phase.name)
        .collect()
}

/// MOD-137 R1b (review C-M1): a first override `replace_graph` refuses after the graph row is
/// created leaves that row, which no item names. Calling again adopts it — `replace_graph` at
/// its revision, then the repoint — instead of tripping over `(scope, name)` for ever.
#[tokio::test]
async fn a_first_override_refused_by_replace_graph_is_adopted_on_retry() {
    // A source phase naming a persona with no row: the store refuses it (an FK, so no pure
    // pre-check catches it), and only once the graph row exists.
    let ghost = PersonaId::new();
    let store = store_with(|data| {
        data.phases
            .iter_mut()
            .find(|phase| phase.id == ids::PHASE_HTUI_IMPLEMENT)
            .expect("the feature graph has an implement phase")
            .persona_id = Some(ghost);
    });
    let source = TestSource::claude(&store);
    let item = feat_1(&store).await;

    let error = override_graph(&store, &source, &item)
        .await
        .expect_err("the clone names a persona with no row");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(references_no_row(
            "step_graph_phase.persona_id",
            ghost,
            "persona",
        )))
    );
    let orphans = overrides(&store).await;
    assert_eq!(
        orphans.len(),
        1,
        "the refused clone left its row: {orphans:?}"
    );
    let orphan = orphans[0].clone();
    assert_eq!(orphan.name, format!("{}-override", item.key));
    assert!(phase_names(&store, orphan.id).await.is_empty());
    assert_eq!(feat_1(&store).await, item, "and the item is untouched");

    // The user fixes the source phase and overrides again.
    let implement = store
        .phases(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|phase| phase.id == ids::PHASE_HTUI_IMPLEMENT)
        .expect("the feature graph has an implement phase");
    let fixed = store
        .update_phase(
            implement.id,
            implement.updated_at,
            PhasePatch {
                persona: Some(None),
                ..PhasePatch::default()
            },
        )
        .await
        .expect("the phase drops its persona");
    assert!(matches!(fixed, CasOutcome::Applied(_)), "{fixed:?}");

    let clone = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the retry adopts the orphan");
    assert_eq!(
        clone.id, orphan.id,
        "the orphan is adopted, not created beside"
    );
    assert_eq!(
        clone.revision,
        orphan.revision + 1,
        "through one replace_graph"
    );
    assert_eq!(overrides(&store).await.len(), 1, "no second override graph");
    assert_eq!(
        phase_names(&store, clone.id).await,
        phase_names(&store, ids::GRAPH_HTUI_FEAT).await
    );
    assert_eq!(feat_1(&store).await.step_graph_id, Some(clone.id));
}

/// MOD-137 R1b (review C-M1): a body `replace_graph` refuses on its face — here a phase whose
/// `split` disagrees with its `fan_out` — is refused by the same pure rules before the graph
/// row is created, so it leaves no orphan.
#[tokio::test]
async fn a_body_the_store_refuses_on_its_face_leaves_no_orphan() {
    let store = store_with(|data| {
        data.phases
            .iter_mut()
            .find(|phase| phase.id == ids::PHASE_HTUI_IMPLEMENT)
            .expect("the feature graph has an implement phase")
            .fan_out = 2;
    });
    let item = feat_1(&store).await;
    let graphs_before = store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");

    let error = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect_err("`fan_out` 2 under `split` none is refused");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(split_fan_out_mismatch(
            "implement",
            Split::None,
            2
        )))
    );
    assert_eq!(
        store
            .step_graphs(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read"),
        graphs_before,
        "no graph row is created"
    );
    assert_eq!(feat_1(&store).await, item, "and the item is untouched");
}

/// MOD-137 R1b (review C-M1): an item that moved while its override was being cloned leaves
/// a whole clone no item names — phases, edges and the copied attachment. Overriding again
/// adopts it, re-clones it with fresh phase ids (the stale attachment copy goes with the old
/// phases) and repoints the item.
#[tokio::test]
async fn a_diverged_repoint_is_adopted_on_retry() {
    let store = MemStore::demo();
    let source = TestSource::claude(&store);
    let stale = feat_1(&store).await;
    let moved = store
        .update_item(
            stale.id,
            stale.version,
            ItemPatch {
                title: Some("moved under the clone".to_owned()),
                author_id: stale.created_by,
                reason: "edit".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item takes an edit");
    assert!(matches!(moved, UpdateOutcome::Updated(_)), "{moved:?}");

    let error = override_graph(&store, &source, &stale)
        .await
        .expect_err("the repoint diverges");
    let head = feat_1(&store).await;
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(format!(
            "item {} moved to version {} while an override graph was being cloned; override \
                 again",
            stale.key, head.version
        )))
    );
    let orphans = overrides(&store).await;
    assert_eq!(orphans.len(), 1, "the clone is left whole: {orphans:?}");
    let orphan = orphans[0].clone();
    let orphan_phases: Vec<PhaseId> = store
        .phases(orphan.id)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|phase| phase.id)
        .collect();
    assert!(!orphan_phases.is_empty(), "with its phases");
    assert_eq!(
        head.step_graph_id, stale.step_graph_id,
        "and no item names it"
    );

    let clone = override_graph(&store, &source, &head)
        .await
        .expect("the retry adopts the orphan");
    assert_eq!(
        clone.id, orphan.id,
        "the orphan is adopted, not created beside"
    );
    assert_eq!(clone.revision, 2, "clone 1, re-clone 2");
    assert_eq!(overrides(&store).await.len(), 1, "no second override graph");
    assert_eq!(feat_1(&store).await.step_graph_id, Some(clone.id));

    let phases = store
        .phases(clone.id)
        .await
        .expect("MemStore never fails a read");
    assert!(
        phases
            .iter()
            .all(|phase| !orphan_phases.contains(&phase.id)),
        "fresh phase ids"
    );
    let copies: Vec<Binding> = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .filter(|row| {
            row.phase_id.is_some_and(|phase| {
                phases.iter().any(|clone| clone.id == phase) || orphan_phases.contains(&phase)
            })
        })
        .collect();
    assert_eq!(
        copies.len(),
        1,
        "the source's one phase-level row, once, on the fresh clone: {copies:?}"
    );
}

/// MOD-137 R1b (review C-M1): a graph holding the `<key>-override` name that an item runs
/// under is not an orphan, so the clone refuses rather than writing over it.
#[tokio::test]
async fn an_override_name_another_item_runs_under_is_not_adopted() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let taken = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: format!("{}-override", item.key),
            description: String::new(),
            is_override: true,
        })
        .await
        .expect("the graph is written");
    let other = store
        .items(
            &Scope {
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_ids: vec![ids::PROJECT_HTUI],
            },
            &ItemFilter::default(),
        )
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|row| row.id != item.id)
        .expect("htui holds a second item");
    let other = store
        .item(other.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the item is there");
    let pointed = store
        .update_item(
            other.id,
            other.version,
            ItemPatch {
                step_graph_id: Some(Some(taken.id)),
                author_id: other.created_by,
                reason: "graph_override".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the other item takes the graph");
    assert!(matches!(pointed, UpdateOutcome::Updated(_)), "{pointed:?}");

    let error = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect_err("the name is in use");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(format!(
            "graph `{}-override` already exists and item {} runs under it; rename it and \
                 override again",
            item.key, other.key
        )))
    );
    assert!(
        phase_names(&store, taken.id).await.is_empty(),
        "nothing is written into it"
    );
    assert_eq!(feat_1(&store).await, item, "and the item is untouched");
}

/// MOD-137 R1b (review C-M1): a caller holding the item from before its override landed is
/// not told someone else holds the name: the item itself runs under it, and a call with the
/// fresh item re-clones it.
#[tokio::test]
async fn a_stale_copy_of_an_overridden_item_is_told_to_override_again() {
    let store = MemStore::demo();
    let source = TestSource::claude(&store);
    let stale = feat_1(&store).await;
    let first = override_graph(&store, &source, &stale)
        .await
        .expect("the item takes an override");

    let error = override_graph(&store, &source, &stale)
        .await
        .expect_err("the copy predates the override");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(format!(
            "item {} already runs under `{}-override`; override again",
            stale.key, stale.key
        )))
    );
    let again = override_graph(&store, &source, &feat_1(&store).await)
        .await
        .expect("the fresh item re-clones");
    assert_eq!((again.id, again.revision), (first.id, 2));
}

/// MOD-137 R1b (review C-M1): a plain graph holding the `<key>-override` name is never
/// adopted: an override is only ever written over an override.
#[tokio::test]
async fn a_plain_graph_holding_the_override_name_is_not_adopted() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let plain = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: format!("{}-override", item.key),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("the graph is written");

    let error = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect_err("the name is in use");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(format!(
            "graph `{}-override` already exists and is not an override; rename it and \
                 override again",
            item.key
        )))
    );
    assert!(
        phase_names(&store, plain.id).await.is_empty(),
        "nothing is written into it"
    );
    assert_eq!(feat_1(&store).await, item, "and the item is untouched");
}

/// MOD-137 R1b (review C-L1): re-override trusts `is_override` *and* the name. An item
/// running under an override that is not its own `<key>-override` is refused, naming the
/// graph, and nothing is written.
#[tokio::test]
async fn re_override_refuses_an_override_that_is_not_the_items_own() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    let foreign = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: "someone-else-override".to_owned(),
            description: String::new(),
            is_override: true,
        })
        .await
        .expect("the graph is written");
    let pointed = store
        .update_item(
            item.id,
            item.version,
            ItemPatch {
                step_graph_id: Some(Some(foreign.id)),
                author_id: item.created_by,
                reason: "graph_override".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("the item takes the graph");
    assert!(matches!(pointed, UpdateOutcome::Updated(_)), "{pointed:?}");
    let pointed = feat_1(&store).await;

    let error = override_graph(&store, &TestSource::claude(&store), &pointed)
        .await
        .expect_err("the override is not the item's own");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(format!(
            "item {} runs under override graph `someone-else-override`, not its own `{}-override`",
            pointed.key, pointed.key
        )))
    );
    let after = store
        .graph_body(foreign.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the graph is there");
    assert_eq!(after.graph.revision, 0, "nothing is written into it");
    assert_eq!(overrides(&store).await.len(), 1, "nor beside it");
    assert_eq!(feat_1(&store).await, pointed, "and the item is untouched");
}

/// MOD-137 R1b (review C-L4): an edit to the override between the re-clone's read and its
/// `replace_graph` answers `Stale`, which refuses the re-override and writes nothing; the
/// "override again" it says holds.
#[tokio::test]
async fn re_override_refuses_an_override_edited_under_it() {
    let store = MemStore::demo();
    let first = override_graph(&store, &TestSource::claude(&store), &feat_1(&store).await)
        .await
        .expect("the item takes an override");
    let pointed = feat_1(&store).await;
    let before = store
        .graph_body(first.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the override is there");

    let racing = TestSource {
        race: Some(first.id),
        ..TestSource::claude(&store)
    };
    let error = override_graph(&store, &racing, &pointed)
        .await
        .expect_err("the override moved under the re-clone");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(format!(
            "override graph `{}-override` moved while it was being re-cloned; override again",
            pointed.key
        )))
    );
    let after = store
        .graph_body(first.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the override is there");
    assert_eq!(
        after.graph.revision, 2,
        "the racing edit's bump, and no re-clone"
    );
    let ids_of = |body: &GraphBody| -> Vec<PhaseId> {
        body.nodes.iter().map(|node| node.phase.id).collect()
    };
    assert_eq!(
        ids_of(&after),
        ids_of(&before),
        "the first clone's phases stay"
    );
    assert_eq!(feat_1(&store).await, pointed, "and the item is untouched");

    let again = override_graph(&store, &TestSource::claude(&store), &pointed)
        .await
        .expect("overriding again re-clones");
    assert_eq!((again.id, again.revision), (first.id, 3));
}

/// MOD-137 R1b (review C-L4): a source edge naming a phase the source read did not answer
/// (a torn read: Postgres reads the body statement by statement) refuses the clone before
/// anything is written.
#[tokio::test]
async fn an_edge_outside_the_source_read_refuses_the_clone_before_writing() {
    let store = store_with(|data| {
        data.edges.push(StepGraphEdge {
            id: EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from: ids::PHASE_HTUI_IMPLEMENT,
            to: PhaseId::new(),
            kind: EdgeKind::Next,
            predicate: None,
            loop_limit: None,
        });
    });
    let item = feat_1(&store).await;
    let graphs_before = store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read");
    let source_name = graphs_before
        .iter()
        .find(|graph| graph.id == ids::GRAPH_HTUI_FEAT)
        .expect("the feature graph")
        .name
        .clone();

    let error = override_graph(&store, &TestSource::claude(&store), &item)
        .await
        .expect_err("the edge's endpoint is no phase of the read");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(format!(
            "graph `{source_name}` moved while it was being cloned; override again"
        )))
    );
    assert_eq!(
        store
            .step_graphs(ids::PROJECT_HTUI)
            .await
            .expect("MemStore never fails a read"),
        graphs_before,
        "no graph is written"
    );
    assert_eq!(feat_1(&store).await, item, "and the item is untouched");
}

/// An item whose kind names no graph and which names none itself cannot be run.
#[tokio::test]
async fn an_item_with_no_graph_is_refused() {
    let store = store_with(|data| data.graphs.retain(|graph| graph.id != ids::GRAPH_HTUI_FEAT));
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("the kind's default graph is gone");
    assert_eq!(error, ResolveError::NoGraph(ids::HTUI_FEAT_1));
}

/// MOD-130 M3 P3: `read_graph` answers [`ResolveError::NoGraph`] for an item that resolves to
/// no graph, the same error `resolve` raises (`an_item_with_no_graph_is_refused`).
#[tokio::test]
async fn read_graph_refuses_an_item_with_no_graph() {
    let store = store_with(|data| data.graphs.retain(|graph| graph.id != ids::GRAPH_HTUI_FEAT));
    let item = feat_1(&store).await;
    let error = read_graph(&TestSource::claude(&store), &item)
        .await
        .expect_err("the kind's default graph is gone");
    assert_eq!(error, ResolveError::NoGraph(ids::HTUI_FEAT_1));
    assert_eq!(
        resolve_feat(&store, &TestSource::claude(&store))
            .await
            .expect_err("resolve reads the same graph"),
        error,
        "`resolve` answers what `read_graph` does"
    );
}

/// MOD-130 M3 P3: resolving a pre-read graph answers what `resolve` does, field for field, so
/// the engine can read the graph once for its workflow level and its snapshot.
#[tokio::test]
async fn resolve_with_a_pre_read_graph_answers_as_resolve() {
    let store = MemStore::demo();
    let source = TestSource::claude(&store);
    let item = feat_1(&store).await;
    let graph = read_graph(&source, &item)
        .await
        .expect("the seeded feature graph is read");
    let workflow_target = graph.graph.target_id;
    let pre_read = resolve_with(
        &store,
        &source,
        &item,
        graph,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the pre-read graph resolves");
    let resolved = resolve_feat(&store, &source)
        .await
        .expect("the seeded feature graph resolves");
    assert_eq!(pre_read.snapshot, resolved.snapshot, "the same snapshot");
    assert_eq!(
        pre_read.repo_scope, resolved.repo_scope,
        "the same repo scope"
    );
    assert_eq!(
        pre_read.workflow_target, resolved.workflow_target,
        "the same workflow target"
    );
    assert_eq!(
        pre_read.workflow_target, workflow_target,
        "the workflow target is the pre-read graph's"
    );
    assert_eq!(pre_read, resolved, "and every other field");
}
