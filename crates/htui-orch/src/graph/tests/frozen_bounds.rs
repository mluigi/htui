//! The `frozen_bounds` topic of `tests`.
#![cfg(test)]

use super::*;

// ---- MOD-138 T4: resolve builds snapshot v2 ----

/// `FEAT-1` re-pointed by `edit`, the rest of the demo fixture as it is.
fn store_with_feat_1(edit: impl Fn(&mut Item)) -> MemStore {
    store_with(|data| {
        for item in &mut data.items {
            if item.id == ids::HTUI_FEAT_1 {
                edit(item);
            }
        }
    })
}

/// MOD-138 D10, D1 (plan acceptance): every seeded kind's default graph resolves to a v2
/// snapshot whose edges are its default edges, carrying the graph's scope and revision and
/// the kind-default source.
#[tokio::test]
async fn every_seeded_kind_resolves_to_its_default_edges() {
    let kinds: Vec<_> = demo_data()
        .kinds
        .into_iter()
        .filter(|kind| kind.project_id == ids::PROJECT_HTUI)
        .collect();
    assert_eq!(
        kinds.len(),
        htui_core::seed::KINDS.len(),
        "one per seed kind"
    );
    for kind in kinds {
        let store = store_with_feat_1(|item| {
            item.kind_id = kind.id;
            item.step_graph_id = None;
        });
        let snapshot = resolve_feat(&store, &TestSource::claude(&store))
            .await
            .unwrap_or_else(|err| panic!("kind `{}` resolves: {err}", kind.name))
            .snapshot;
        assert_eq!(snapshot.v, GraphSnapshot::V, "{}", kind.name);
        assert_eq!(snapshot.graph.id, kind.default_graph_id, "{}", kind.name);
        assert_eq!(
            snapshot.edges,
            default_snapshot_edges(&snapshot.phases),
            "kind `{}` freezes its default edges",
            kind.name
        );
        assert_eq!(
            snapshot.source,
            Some(SnapshotSource {
                how: SourceHow::KindDefault
            }),
            "{}",
            kind.name
        );
        assert_eq!(
            snapshot.graph.scope,
            Some(GraphScope::Project(ids::PROJECT_HTUI)),
            "{}",
            kind.name
        );
        assert_eq!(snapshot.graph.revision, Some(0), "{}", kind.name);
        assert!(
            snapshot
                .phases
                .iter()
                .all(|phase| phase.role == NodeRole::Step && !phase.palette),
            "kind `{}`: every seeded node is a plain step",
            kind.name
        );
        assert_eq!(
            snapshot.topology,
            topology_v2(&snapshot.phases, &snapshot.edges).expect("the snapshot serialises"),
            "{}",
            kind.name
        );
    }
}

/// MOD-138 D13, D1: the bounds are frozen from `app_setting` over their code defaults, and
/// the source says whether the item pinned its graph. Neither is in the digest (D3).
#[tokio::test]
async fn a_snapshot_freezes_the_bounds_and_the_source() {
    let store = MemStore::demo();
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;
    let bounds = |snapshot: &GraphSnapshot| {
        (
            snapshot.settings.max_parallel_sessions,
            snapshot.settings.max_plan_revisions,
            snapshot.settings.max_child_runs,
            snapshot.settings.runtime_changes,
        )
    };
    assert_eq!(
        bounds(&snapshot),
        (4, 3, 8, RuntimeChanges::Ask),
        "defaults"
    );
    assert_eq!(
        snapshot.source,
        Some(SnapshotSource {
            how: SourceHow::KindDefault
        })
    );

    let app: BTreeMap<String, Value> = [
        ("max_parallel_sessions".to_owned(), json!(7)),
        ("max_plan_revisions".to_owned(), json!(2)),
        ("max_child_runs".to_owned(), json!(3)),
        ("runtime_changes".to_owned(), json!("off")),
    ]
    .into_iter()
    .collect();
    let item = feat_1(&store).await;
    let set = resolve(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Manual,
        &app,
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the seeded feature graph resolves")
    .snapshot;
    assert_eq!(bounds(&set), (7, 2, 3, RuntimeChanges::Off), "frozen");
    assert_eq!(set.topology, snapshot.topology, "the bounds are not hashed");

    let pinned = store_with_feat_1(|item| item.step_graph_id = Some(ids::GRAPH_HTUI_FEAT));
    let pin = resolve_feat(&pinned, &TestSource::claude(&pinned))
        .await
        .expect("the pinned graph resolves")
        .snapshot;
    assert_eq!(
        pin.source,
        Some(SnapshotSource {
            how: SourceHow::Pin
        })
    );
    assert_eq!(pin.topology, snapshot.topology, "the source is not hashed");
}

/// Every key [`run_bounds`] reads, each set to a value no code default holds.
/// `max_agents_per_run` stays at or above the four agents `feature` plans, so it resolves.
fn every_bound_set() -> BTreeMap<String, Value> {
    [
        ("max_fan_out".to_owned(), json!(2)),
        ("max_agents_per_run".to_owned(), json!(5)),
        ("max_parallel_sessions".to_owned(), json!(7)),
        ("max_plan_revisions".to_owned(), json!(1)),
        ("max_child_runs".to_owned(), json!(3)),
        ("runtime_changes".to_owned(), json!("off")),
    ]
    .into_iter()
    .collect()
}

/// MOD-141 M2 D4: over no `app_setting` row, every bound is its code default.
#[test]
fn run_bounds_are_the_code_defaults_over_no_row() {
    assert_eq!(
        run_bounds(&BTreeMap::new()),
        RunBounds {
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: 4,
            max_plan_revisions: 3,
            max_child_runs: 8,
            runtime_changes: RuntimeChanges::Ask,
        }
    );
}

/// MOD-141 M2 D4: each key answers for itself, and a silent one (zero, negative, a string, a
/// bool, `null`, too large for `u32`, an unknown word) falls through to its code default.
#[test]
fn run_bounds_read_each_key_and_fall_through_on_silence() {
    assert_eq!(
        run_bounds(&every_bound_set()),
        RunBounds {
            max_fan_out: 2,
            max_agents_per_run: 5,
            max_parallel_sessions: 7,
            max_plan_revisions: 1,
            max_child_runs: 3,
            runtime_changes: RuntimeChanges::Off,
        }
    );

    let silent: BTreeMap<String, Value> = [
        ("max_fan_out".to_owned(), json!(0)),
        ("max_agents_per_run".to_owned(), json!("6")),
        ("max_parallel_sessions".to_owned(), json!(-1)),
        ("max_plan_revisions".to_owned(), json!(true)),
        ("max_child_runs".to_owned(), json!(u64::from(u32::MAX) + 1)),
        ("runtime_changes".to_owned(), json!("maybe")),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        run_bounds(&silent),
        run_bounds(&BTreeMap::new()),
        "every silent key reads as its code default"
    );
    let null: BTreeMap<String, Value> = [("runtime_changes".to_owned(), Value::Null)]
        .into_iter()
        .collect();
    assert_eq!(run_bounds(&null).runtime_changes, RuntimeChanges::Ask);
}

/// MOD-141 M2 D4: what `resolve` freezes into the snapshot's settings is exactly
/// [`run_bounds`] over the same `app_setting` map, so the editor's header cannot disagree.
#[tokio::test]
async fn resolve_freezes_exactly_run_bounds() {
    let store = MemStore::demo();
    let item = feat_1(&store).await;
    for app in [BTreeMap::new(), every_bound_set()] {
        let settings = resolve(
            &store,
            &TestSource::claude(&store),
            &item,
            RunMode::Manual,
            &app,
            None,
            ids::BOX,
            None,
        )
        .await
        .expect("the seeded feature graph resolves")
        .snapshot
        .settings;
        assert_eq!(
            RunBounds {
                max_fan_out: settings.max_fan_out,
                max_agents_per_run: settings.max_agents_per_run,
                max_parallel_sessions: settings.max_parallel_sessions,
                max_plan_revisions: settings.max_plan_revisions,
                max_child_runs: settings.max_child_runs,
                runtime_changes: settings.runtime_changes,
            },
            run_bounds(&app),
            "{app:?}"
        );
    }
}
