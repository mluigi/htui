//! The `live_graph` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-138 blueprint A6: `resolve_or_refused` hands D6's refusal back beside the live phases
/// it built first, in position order, which a v1 run's resume compares on its v1 digest.
#[tokio::test]
async fn a_refusal_carries_the_live_phases() {
    let store = store_with(|data| {
        let prd = feature_phase(data, "prd");
        for phase in &mut data.phases {
            if phase.id == prd {
                phase.palette = true;
            }
        }
        data.edges.retain(|edge| edge.from != prd && edge.to != prd);
    });
    let item = feat_1(&store).await;
    let resolution = super::super::resolve_or_refused(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
    )
    .await
    .expect("only D6 refuses the graph");
    let super::super::Resolution::Refused { phases, refusal } = resolution else {
        panic!("a palette node is refused");
    };
    assert_eq!(
        refusal,
        ResolveError::NotYetRunnable {
            node: "prd".to_owned(),
            reason: NotRunnable::Palette,
        }
    );
    let names: Vec<(i32, &str, bool)> = phases
        .iter()
        .map(|phase| (phase.position, phase.name.as_str(), phase.palette))
        .collect();
    assert_eq!(
        names,
        [
            (0, "prd", true),
            (1, "plan", false),
            (2, "implement", false),
            (3, "review", false),
        ]
    );
}

/// MOD-138 M2 D10 (A8, replacing D6(c)'s `non_default_edges_are_refused`): a graph with
/// authored edges resolves, and its snapshot carries them.
#[tokio::test]
async fn a_graph_with_authored_edges_resolves() {
    let store = MemStore::demo();
    replace_feature(&store, |body| {
        let id = |name: &str| {
            body.nodes
                .iter()
                .find(|node| node.phase.name == name)
                .map(|node| node.phase.id)
                .expect("the feature graph has the phase")
        };
        let (review, plan) = (id("review"), id("plan"));
        body.edges.push(StepGraphEdge {
            id: EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from: review,
            to: plan,
            kind: EdgeKind::AsksYou,
            predicate: None,
            loop_limit: None,
        });
    })
    .await;
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the readiness walker runs authored edges")
        .snapshot;
    assert!(
        snapshot
            .edges
            .iter()
            .any(|edge| (edge.from.as_str(), edge.to.as_str(), edge.kind)
                == ("review", "plan", EdgeKind::AsksYou)),
        "{:?}",
        snapshot.edges
    );
}

/// MOD-138 M2 D10: `ReviewFanOut` is widened from the name to the rule. A node that reads its
/// verdict (an outgoing `changes_requested` edge) may not fan out, whatever it is called.
#[tokio::test]
async fn a_verdict_reading_node_may_not_fan_out() {
    let store = store_with(|data| {
        let review = feature_phase(data, "review");
        for phase in &mut data.phases {
            if phase.id == review {
                phase.name = "audit".to_owned();
                phase.fan_out = 2;
                phase.split = Split::for_fan_out(2);
            }
        }
    });
    store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({ "judge_agent_id": ids::AGENT_AGY }),
    );
    let error = resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
        .await
        .expect_err("`audit` reads its verdict, so it cannot fan out");
    assert_eq!(
        error,
        ResolveError::ReviewFanOut {
            phase: "audit".to_owned(),
            fan_out: 2,
        }
    );
}

/// Blueprint A7: group routing never runs the `asks_you` stop or the `fails` loop, so a
/// fanned-out node with either edge is refused as not yet runnable (M3 or MOD-139 lifts it).
#[tokio::test]
async fn an_asks_you_or_fails_node_may_not_fan_out() {
    for kind in [EdgeKind::AsksYou, EdgeKind::Fails] {
        let store = store_fanned(ids::GRAPH_HTUI_FEAT, "implement", 2);
        replace_feature(&store, |body| {
            let id = |name: &str| {
                body.nodes
                    .iter()
                    .find(|node| node.phase.name == name)
                    .map(|node| node.phase.id)
                    .expect("the feature graph has the phase")
            };
            let (implement, plan) = (id("implement"), id("plan"));
            body.edges.push(StepGraphEdge {
                id: EdgeId::new(),
                graph_id: ids::GRAPH_HTUI_FEAT,
                from: implement,
                to: plan,
                kind,
                predicate: None,
                loop_limit: kind.needs_loop_limit().then_some(1),
            });
        })
        .await;
        let error = resolve_item(&store, ids::HTUI_FEAT_1, &BTreeMap::new())
            .await
            .expect_err("a fanned-out node's `asks_you` or `fails` edge cannot run yet");
        assert_eq!(
            error,
            ResolveError::NotYetRunnable {
                node: "implement".to_owned(),
                reason: NotRunnable::FanOutEdge,
            },
            "{kind}"
        );
        assert!(error.to_string().contains("MOD-138 M3"), "{error}");
    }
}

/// The feature graph with `asks_you` edges `(from, to)` added (no `loop_limit`), resolved
/// for FEAT-1.
async fn resolve_with_asks_you(
    edges: &[(&str, &str)],
) -> std::result::Result<Resolved, ResolveError> {
    let store = MemStore::demo();
    replace_feature(&store, |body| with_asks_you(body, edges)).await;
    resolve_feat(&store, &TestSource::claude(&store)).await
}

/// `asks_you` edges `(from, to)` (no `loop_limit`) on the seeded feature graph's edges.
fn with_asks_you(body: &mut GraphBody, edges: &[(&str, &str)]) {
    let id = |name: &str| {
        body.nodes
            .iter()
            .find(|node| node.phase.name == name)
            .map(|node| node.phase.id)
            .expect("the feature graph has the phase")
    };
    let ends: Vec<(PhaseId, PhaseId)> = edges.iter().map(|(from, to)| (id(from), id(to))).collect();
    for (from, to) in ends {
        body.edges.push(StepGraphEdge {
            id: EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from,
            to,
            kind: EdgeKind::AsksYou,
            predicate: None,
            loop_limit: None,
        });
    }
}

/// The two mixed shapes of MOD-138 M3 D8 (W5) on the feature graph, with the node each names:
/// forward plus back, and back plus back.
const MIXED_ASKS_YOU: [(&str, [(&str, &str); 2]); 2] = [
    ("plan", [("plan", "review"), ("plan", "prd")]),
    ("review", [("review", "plan"), ("review", "prd")]),
];

/// MOD-138 M3 D8 (W5, Q-3; was R1's resolve-only `MixedAsksYou`): a node with two or more
/// outgoing `asks_you` edges, one of them back, is refused at save for good, naming the node.
/// One answer cannot take every edge: the back edge loops and retires the node. Nothing is
/// written.
#[tokio::test]
async fn a_node_with_a_back_asks_you_beside_another_asks_you_is_refused() {
    for (node, edges) in MIXED_ASKS_YOU {
        let store = MemStore::demo();
        let before = store
            .graph_body(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("MemStore never fails a read")
            .expect("the seeded feature graph is there");
        let mut body = before.clone();
        with_asks_you(&mut body, &edges);
        let outcome = store
            .replace_graph(ids::GRAPH_HTUI_FEAT, before.graph.revision, body)
            .await;
        let sentence = back_asks_you_beside_another_asks_you(node, ids::GRAPH_HTUI_FEAT);
        assert!(
            matches!(&outcome, Err(StoreError::Constraint(said)) if *said == sentence),
            "{edges:?}: {outcome:?}"
        );
        let after = store
            .graph_body(ids::GRAPH_HTUI_FEAT)
            .await
            .expect("MemStore never fails a read")
            .expect("the seeded feature graph is there");
        assert_eq!(after, before, "{edges:?}: nothing written");
    }
}

/// MOD-138 M3 D8: a live graph holding the mixed shape (planted under `replace_graph`) is
/// refused at resolve as an invalid graph with the store's sentence, no longer as a graph
/// that cannot run yet.
#[tokio::test]
async fn a_live_mixed_asks_you_graph_is_refused_as_invalid() {
    for (node, edges) in MIXED_ASKS_YOU {
        let store = store_with(|data| {
            for (from, to) in edges {
                let (from, to) = (feature_phase(data, from), feature_phase(data, to));
                data.edges.push(StepGraphEdge {
                    id: EdgeId::new(),
                    graph_id: ids::GRAPH_HTUI_FEAT,
                    from,
                    to,
                    kind: EdgeKind::AsksYou,
                    predicate: None,
                    loop_limit: None,
                });
            }
        });
        let error = resolve_feat(&store, &TestSource::claude(&store))
            .await
            .expect_err("a mixed `asks_you` node is refused");
        assert_eq!(
            error,
            ResolveError::InvalidGraph {
                graph: "feature".to_owned(),
                reason: back_asks_you_beside_another_asks_you(node, ids::GRAPH_HTUI_FEAT),
            },
            "{edges:?}"
        );
    }
}

/// MOD-138 M3 D8 (V8): W5 lives in `walk_refusal`, so resolve's post-expansion check refuses
/// a divide-expanded graph whose integrate node keeps the mixed shape.
#[tokio::test]
async fn a_divide_expanded_mixed_asks_you_is_refused_after_expansion() {
    let (mut phases, mut edges) = feature_phases_and_edges().await;
    phases[2].divide = Some(SnapshotDivide {
        max_parts: Some(2),
        ..SnapshotDivide::default()
    });
    for to in ["plan", "review"] {
        edges.push(SnapshotEdge {
            from: "implement".to_owned(),
            to: to.to_owned(),
            kind: EdgeKind::AsksYou,
            predicate: None,
            loop_limit: None,
        });
    }
    let (phases, edges) = expand_divide("feature", phases, edges).expect("no key is taken");
    assert!(
        phases.iter().any(|phase| phase.name == "implement:plan"),
        "expanded"
    );
    assert_eq!(
        snapshot_walk_refusal(ids::GRAPH_HTUI_FEAT, &phases, &edges),
        Some(back_asks_you_beside_another_asks_you(
            "implement",
            ids::GRAPH_HTUI_FEAT
        ))
    );
}

// ---- MOD-138 M3 D7: `local` on two nodes that can be live together ----

/// The feature graph as a diamond, `prd → {plan, implement} → review` over `next` edges (its
/// review loop kept), with `isolation` set per named node.
fn diamond(body: &mut GraphBody, isolation: &[(&str, Isolation)]) {
    let id = |name: &str| {
        body.nodes
            .iter()
            .find(|node| node.phase.name == name)
            .map(|node| node.phase.id)
            .expect("the feature graph has the phase")
    };
    let next: Vec<(PhaseId, PhaseId)> = [
        ("prd", "plan"),
        ("prd", "implement"),
        ("plan", "review"),
        ("implement", "review"),
    ]
    .iter()
    .map(|(from, to)| (id(from), id(to)))
    .collect();
    body.edges.retain(|edge| edge.kind != EdgeKind::Next);
    for (from, to) in next {
        body.edges.push(StepGraphEdge {
            id: EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from,
            to,
            kind: EdgeKind::Next,
            predicate: None,
            loop_limit: None,
        });
    }
    for (name, mode) in isolation {
        for node in &mut body.nodes {
            if node.phase.name == *name {
                node.phase.isolation = Some(*mode);
            }
        }
    }
}

/// The feature graph under `settings`, made a diamond with `isolation`, resolved for FEAT-1.
async fn resolve_diamond(
    settings: Value,
    isolation: &[(&str, Isolation)],
) -> std::result::Result<Resolved, ResolveError> {
    let store = store_with_settings(settings);
    replace_feature(&store, |body| diamond(body, isolation)).await;
    resolve_feat(&store, &TestSource::claude(&store)).await
}

/// D7: `local` on a diamond's two arms, which neither reaches the other over forward edges,
/// is refused naming both nodes (first pair in position order) and the per-phase `worktree`
/// remedy.
#[tokio::test]
async fn local_on_a_diamonds_two_arms_is_refused() {
    let error = resolve_diamond(
        json!({}),
        &[("plan", Isolation::Local), ("implement", Isolation::Local)],
    )
    .await
    .expect_err("two `local` nodes that can be live together");
    assert_eq!(
        error,
        ResolveError::LocalConcurrent {
            first: "plan".to_owned(),
            second: "implement".to_owned(),
        }
    );
    assert_eq!(
        error.to_string(),
        "phases `plan` and `implement` are both `local` and can run at the same time (neither \
             reaches the other over forward edges), and `local` shares one working tree; set \
             `worktree` isolation on one of them (MOD-138 M3 D7)"
    );

    // A `local` project: every node is `local`, and the arms are still the first pair.
    let error = resolve_diamond(json!({"default_isolation": "local"}), &[])
        .await
        .expect_err("a `local` project's diamond");
    assert_eq!(
        error,
        ResolveError::LocalConcurrent {
            first: "plan".to_owned(),
            second: "implement".to_owned(),
        }
    );
}

/// D7, blueprint A6: `resolve_or_refused` hands `LocalConcurrent` back beside the live
/// phases it built, unexpanded and in position order, so a v1 run's resume compares them on
/// the v1 digest and walks on when they match, as it did before M3 refused a `local` diamond.
#[tokio::test]
async fn local_concurrent_carries_the_live_phases() {
    let store = store_with_settings(json!({"default_isolation": "local"}));
    replace_feature(&store, |body| diamond(body, &[])).await;
    let item = feat_1(&store).await;
    let resolution = super::super::resolve_or_refused(
        &store,
        &TestSource::claude(&store),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
    )
    .await
    .expect("D7 refuses the graph once its phases are built");
    let super::super::Resolution::Refused { phases, refusal } = resolution else {
        panic!("a `local` project's diamond is refused");
    };
    assert_eq!(
        refusal,
        ResolveError::LocalConcurrent {
            first: "plan".to_owned(),
            second: "implement".to_owned(),
        }
    );
    let names: Vec<(i32, &str)> = phases
        .iter()
        .map(|phase| (phase.position, phase.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [(0, "prd"), (1, "plan"), (2, "implement"), (3, "review")]
    );
}

/// D7's remedy and its edges: a `local` project resolves its chain, and its diamond once one
/// arm says `worktree`; a diamond in `worktree`, or in `shared_serialized` on both arms,
/// resolves; one `local` arm beside a `worktree` one resolves.
#[tokio::test]
async fn local_on_a_chain_or_off_the_diamonds_arms_resolves() {
    let store = store_with_settings(json!({"default_isolation": "local"}));
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("a `local` chain is one node at a time")
        .snapshot;
    assert!(
        snapshot
            .phases
            .iter()
            .all(|phase| phase.isolation == Isolation::Local),
        "{:?}",
        snapshot.phases
    );

    for (settings, isolation, what) in [
        (
            json!({"default_isolation": "local"}),
            &[("implement", Isolation::Worktree)][..],
            "a `local` project, one arm `worktree`",
        ),
        (json!({}), &[][..], "the default `worktree`"),
        (
            json!({}),
            &[
                ("plan", Isolation::SharedSerialized),
                ("implement", Isolation::SharedSerialized),
            ][..],
            "`shared_serialized` on both arms",
        ),
        (
            json!({}),
            &[("plan", Isolation::Local)][..],
            "one `local` arm",
        ),
    ] {
        let snapshot = resolve_diamond(settings, isolation)
            .await
            .unwrap_or_else(|error| panic!("{what} resolves: {error}"))
            .snapshot;
        assert_eq!(
            snapshot
                .edges
                .iter()
                .filter(|edge| edge.kind == EdgeKind::Next)
                .count(),
            4,
            "{what}: the diamond is frozen"
        );
    }
}

/// R1 (E1): the shapes the `asks_you` stop can answer still resolve: two forward `asks_you`
/// edges out of one node, and a single back one.
#[tokio::test]
async fn forward_asks_you_edges_or_a_single_back_one_resolve() {
    for edges in [
        &[("prd", "implement"), ("prd", "review")][..],
        &[("review", "plan")][..],
    ] {
        let snapshot = resolve_with_asks_you(edges)
            .await
            .unwrap_or_else(|error| panic!("{edges:?} resolves: {error}"))
            .snapshot;
        let asks = snapshot
            .edges
            .iter()
            .filter(|edge| edge.kind == EdgeKind::AsksYou)
            .count();
        assert_eq!(asks, edges.len(), "{:?}", snapshot.edges);
    }
}

/// MOD-138 D9: a live graph the validator refuses (a forward cycle, planted under
/// `replace_graph`) is refused at resolve with the very sentence the store gives at save.
#[tokio::test]
async fn an_invalid_live_graph_is_refused_with_the_validators_sentence() {
    let store = store_with(|data| {
        let (implement, plan) = (
            feature_phase(data, "implement"),
            feature_phase(data, "plan"),
        );
        data.edges.push(StepGraphEdge {
            id: EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from: implement,
            to: plan,
            kind: EdgeKind::Next,
            predicate: None,
            loop_limit: None,
        });
    });
    let body = store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read")
        .expect("the seeded feature graph is there");
    let sentence =
        graph_body_walk_refusal(ids::GRAPH_HTUI_FEAT, &body).expect("the store refuses it");
    assert_eq!(
        sentence,
        forward_edges_form_a_cycle(&["plan", "implement", "plan"], ids::GRAPH_HTUI_FEAT)
    );
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("an invalid graph is refused");
    assert_eq!(
        error,
        ResolveError::InvalidGraph {
            graph: "feature".to_owned(),
            reason: sentence,
        }
    );
}

/// MOD-138 D10: an edge naming a phase the read did not return is a graph that moved while
/// it was being resolved (the `override_graph` precedent).
#[tokio::test]
async fn an_edge_outside_the_read_is_refused_as_moved() {
    let store = MemStore::demo();
    let source = TestSource {
        dropped: Some("plan"),
        ..TestSource::claude(&store)
    };
    let error = resolve_feat(&store, &source)
        .await
        .expect_err("a torn read is refused");
    assert_eq!(
        error,
        ResolveError::Store(StoreError::Constraint(
            "graph `feature` moved while it was being resolved; start the run again".to_owned()
        ))
    );
}

/// MOD-138 D3: the v2 digest reads the edges in snapshot order whatever order it is handed,
/// moves with any node or edge field, and does not depend on a predicate's key order (F5).
#[tokio::test]
async fn topology_v2_ignores_edge_order() {
    let (phases, edges) = feature_phases_and_edges().await;
    let digest = topology_v2(&phases, &edges).expect("the snapshot serialises");
    let mut reversed = edges.clone();
    reversed.reverse();
    assert_ne!(reversed, edges, "the reversal moves something");
    assert_eq!(topology_v2(&phases, &reversed).expect("serialises"), digest);

    let mut limited = edges.clone();
    let review_loop = limited
        .iter_mut()
        .find(|edge| edge.kind == EdgeKind::ChangesRequested)
        .expect("the seeded loop");
    review_loop.loop_limit = Some(9);
    assert_ne!(
        topology_v2(&phases, &limited).expect("serialises"),
        digest,
        "a loop limit"
    );
    let mut kinded = edges.clone();
    kinded[0].kind = EdgeKind::AsksYou;
    assert_ne!(
        topology_v2(&phases, &kinded).expect("serialises"),
        digest,
        "an edge kind"
    );
    let mut retried = phases.clone();
    retried[0].retry_limit += 1;
    assert_ne!(
        topology_v2(&retried, &edges).expect("serialises"),
        digest,
        "a node field"
    );

    let with_predicate = |pairs: &[(&str, Value)]| {
        let mut map = serde_json::Map::new();
        for (key, value) in pairs {
            map.insert((*key).to_owned(), value.clone());
        }
        let mut edges = edges.clone();
        edges.push(SnapshotEdge {
            from: "plan".to_owned(),
            to: "review".to_owned(),
            kind: EdgeKind::If,
            predicate: Some(EdgePredicate(Value::Object(map))),
            loop_limit: None,
        });
        topology_v2(&phases, &edges).expect("serialises")
    };
    let one = with_predicate(&[("verdict", json!("approve")), ("min", json!(2))]);
    let other = with_predicate(&[("min", json!(2)), ("verdict", json!("approve"))]);
    assert_eq!(one, other, "a predicate's key order is not hashed");
    assert_ne!(one, digest, "a predicate is");
}
