//! The `subgraph_nodes` module of `tests`.
#![cfg(test)]

use htui_core::fixtures::ids;
use htui_core::model::{
    GraphBody, GraphScope, IntegrateMode, NewRepo, NewStepGraph, NodeBody, NodeRole, RepoId, Split,
    StepGraphEdge, SubgraphSource,
};
use htui_core::store::{MemStore, ReadStore as _};
use serde_json::json;

use super::super::{
    NotRunnable, ResolveError, Resolved, ResolvedGraph, RunMode, StepGraphId, StepGraphPhase,
    WriteStore, child_run, not_yet_runnable, resolve, resolve_with, subgraph_graph_gone,
    topology_v2,
};
use super::{
    BTreeMap, CasOutcome, FEATURE_TOPOLOGY_V2, TOPOLOGY_MOVED, TestSource, feat_1,
    integrating_repo, replace_feature, resolve_feat, store_with_settings,
};

/// The feature graph's `name` row, for a template a new row can copy.
async fn feature_row(store: &MemStore, name: &str) -> StepGraphPhase {
    store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read")
        .expect("the seeded feature graph is there")
        .nodes
        .into_iter()
        .find(|node| node.phase.name == name)
        .map(|node| node.phase)
        .expect("the feature graph has the phase")
}

/// A project graph of `htui` called `name` with one `implement`-shaped node per name.
async fn child_graph(store: &MemStore, name: &str, nodes: &[&str]) -> StepGraphId {
    let graph = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: name.to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect("the fixture project takes a graph");
    let template = feature_row(store, "implement").await;
    for (position, node) in (0..).zip(nodes) {
        store
            .create_phase(&StepGraphPhase {
                id: htui_core::model::PhaseId::new(),
                graph_id: graph.id,
                position,
                name: (*node).to_owned(),
                ..template.clone()
            })
            .await
            .expect("the graph takes the phase");
    }
    graph.id
}

/// `graph`'s stored body, edited, written back.
async fn rewrite(store: &MemStore, graph: StepGraphId, edit: impl FnOnce(&mut GraphBody)) {
    let mut body = store
        .graph_body(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("the graph is there");
    edit(&mut body);
    let outcome = store
        .replace_graph(graph, body.graph.revision, body)
        .await
        .expect("the store takes the edited graph");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// The feature graph with a `children` node after `review` (a `next` edge), running
/// `child` from `source`.
async fn add_children_node(
    store: &MemStore,
    child: StepGraphId,
    source: SubgraphSource,
) -> htui_core::model::PhaseId {
    let review = feature_row(store, "review").await;
    let node = StepGraphPhase {
        id: htui_core::model::PhaseId::new(),
        position: 4,
        name: "children".to_owned(),
        fan_out: 1,
        split: Split::None,
        palette: false,
        subgraph_graph_id: Some(child),
        subgraph_source: Some(source),
        ..review.clone()
    };
    let id = node.id;
    replace_feature(store, |body| {
        body.nodes.push(NodeBody {
            phase: node,
            agents: Vec::new(),
            parts: Vec::new(),
        });
        body.edges.push(StepGraphEdge {
            id: htui_core::model::EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from: review.id,
            to: id,
            kind: htui_core::model::EdgeKind::Next,
            predicate: None,
            loop_limit: None,
        });
    })
    .await;
    id
}

/// `FEAT-1` resolved against `graph` read by id, as the parent freezes a child.
async fn resolve_alone(store: &MemStore, graph: StepGraphId) -> Resolved {
    let item = feat_1(store).await;
    let read: ResolvedGraph = store
        .resolve_graph_by_id(graph)
        .await
        .expect("MemStore never fails a read")
        .expect("the graph is there");
    resolve_with(
        store,
        &TestSource::claude(store),
        &item,
        read,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("the child graph resolves alone")
}

/// S8: the parent snapshot's node is a `subgraph` node with no candidates, no judge and no
/// template read, and its block holds the child graph exactly as it resolves alone for the
/// same item, less the per-item scope and `integrate`.
#[tokio::test]
async fn a_subgraph_node_freezes_its_child_graph() {
    let store = MemStore::demo();
    let child = child_graph(&store, "per-child", &["implement", "verify"]).await;
    add_children_node(&store, child, SubgraphSource::Children).await;
    let resolved = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("a graph with a subgraph node resolves");
    let node = resolved
        .snapshot
        .phases
        .iter()
        .find(|phase| phase.name == "children")
        .expect("the node is frozen");
    assert_eq!(node.role, NodeRole::Subgraph);
    assert!(
        node.candidates.is_empty(),
        "a subgraph node runs no session"
    );
    assert_eq!(node.judge, None);
    assert_eq!(node.template.version, 0, "no template is read");
    let block = node.subgraph.as_ref().expect("the child graph is frozen");
    assert_eq!(block.source, SubgraphSource::Children);
    let alone = resolve_alone(&store, child).await;
    assert_eq!(block.graph.phases, alone.snapshot.phases);
    assert_eq!(block.graph.edges, alone.snapshot.edges);
    assert_eq!(block.graph.topology, alone.snapshot.topology);
    assert_eq!(block.graph.scope, None, "recomputed per child (S10)");
    assert!(
        block.graph.integrate.is_empty(),
        "recomputed per child (S10)"
    );
    assert_eq!(
        resolved.snapshot.topology,
        topology_v2(&resolved.snapshot.phases, &resolved.snapshot.edges).expect("serialises"),
        "the parent's digest covers the frozen block"
    );
}

/// S7: a child phase moves the parent's digest; the child's envelope (memory, toolbox,
/// settings, graph revision) does not. A graph with no subgraph node keeps its digest.
#[tokio::test]
async fn the_subgraph_block_is_hashed_but_its_envelope_is_not() {
    let store = MemStore::demo();
    let plain = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves");
    assert_eq!(
        plain.snapshot.topology, FEATURE_TOPOLOGY_V2,
        "{TOPOLOGY_MOVED}"
    );

    let child = child_graph(&store, "per-child", &["implement"]).await;
    add_children_node(&store, child, SubgraphSource::Children).await;
    let before = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("resolves")
        .snapshot;

    // A no-op rewrite bumps the child's revision only.
    rewrite(&store, child, |_| {}).await;
    let bumped = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("resolves")
        .snapshot;
    let block = |snapshot: &htui_core::model::GraphSnapshot| {
        snapshot
            .phases
            .iter()
            .find_map(|phase| phase.subgraph.clone())
            .expect("the block is frozen")
    };
    assert_ne!(
        block(&bumped).graph.graph.revision,
        block(&before).graph.graph.revision
    );
    assert_eq!(bumped.topology, before.topology, "the revision is envelope");

    let mut enveloped = before.clone();
    for phase in &mut enveloped.phases {
        if let Some(block) = phase.subgraph.as_mut() {
            block.graph.settings.max_parallel_sessions = 1;
            block.graph.memory = Some(htui_core::model::SnapshotMemory {
                estimator: "chars-v2".to_owned(),
                total: 0,
                entries: Vec::new(),
                searchable: false,
            });
            block.graph.toolbox = Some(htui_core::model::SnapshotToolbox {
                servers: Vec::new(),
                commands: Vec::new(),
                env_presets: Vec::new(),
            });
            block.graph.graph.revision = Some(99);
        }
    }
    assert_eq!(
        topology_v2(&enveloped.phases, &enveloped.edges).expect("serialises"),
        before.topology,
        "the child's envelope is outside the parent's digest"
    );

    rewrite(&store, child, |body| body.nodes[0].phase.retry_limit += 1).await;
    let moved = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("resolves")
        .snapshot;
    assert_ne!(moved.topology, before.topology, "a child phase is hashed");
}

/// S8: a `planner` source is stored but not yet runnable (MOD-140).
#[tokio::test]
async fn a_planner_source_is_not_yet_runnable() {
    let store = MemStore::demo();
    let child = child_graph(&store, "per-child", &["implement"]).await;
    add_children_node(&store, child, SubgraphSource::Planner).await;
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("a planner source cannot run yet");
    assert_eq!(
        error,
        ResolveError::NotYetRunnable {
            node: "children".to_owned(),
            reason: NotRunnable::SubgraphPlanner,
        }
    );
    assert_eq!(
        error.to_string(),
        "phase `children` cannot run yet: a subgraph node that runs the items a planner \
                 names runs from MOD-140 on"
    );
}

/// S8: subgraphs nest one level deep.
#[tokio::test]
async fn a_nested_subgraph_is_refused() {
    let store = MemStore::demo();
    let grandchild = child_graph(&store, "grandchild", &["implement"]).await;
    let child = child_graph(&store, "per-child", &["implement"]).await;
    rewrite(&store, child, |body| {
        body.nodes[0].phase.subgraph_graph_id = Some(grandchild);
        body.nodes[0].phase.subgraph_source = Some(SubgraphSource::Children);
    })
    .await;
    add_children_node(&store, child, SubgraphSource::Children).await;
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("depth 2 is refused");
    assert_eq!(
        error,
        ResolveError::NotYetRunnable {
            node: "children".to_owned(),
            reason: NotRunnable::NestedSubgraph,
        }
    );
    assert_eq!(
        error.to_string(),
        "phase `children` cannot run yet: a subgraph node's graph holds a subgraph node; \
                 subgraphs nest one level deep"
    );
}

/// S8: a subgraph row that splits, built past the validator, is refused: by the shared
/// validator over the live graph, and by `not_yet_runnable`'s guard over frozen phases.
#[tokio::test]
async fn a_subgraph_with_split_is_refused() {
    let store = MemStore::demo();
    let child = child_graph(&store, "per-child", &["implement"]).await;
    add_children_node(&store, child, SubgraphSource::Children).await;
    let source = TestSource {
        tamper: Some(|graph| {
            for row in &mut graph.phases {
                if row.phase.name == "children" {
                    row.phase.split = Split::Compete;
                    row.phase.fan_out = 2;
                }
            }
        }),
        ..TestSource::claude(&store)
    };
    let error = resolve_feat(&store, &source)
        .await
        .expect_err("a split subgraph node is refused");
    assert_eq!(
        error,
        ResolveError::InvalidGraph {
            graph: "feature".to_owned(),
            reason: htui_core::store::subgraph_with_split("children", Split::Compete),
        }
    );

    let mut phases = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the stored graph resolves")
        .snapshot
        .phases;
    let node = phases
        .iter_mut()
        .find(|phase| phase.role == NodeRole::Subgraph)
        .expect("the node is frozen");
    node.fan_out = 2;
    let refused = ResolveError::NotYetRunnable {
        node: "children".to_owned(),
        reason: NotRunnable::SubgraphSplit,
    };
    assert_eq!(not_yet_runnable(&phases), Err(refused.clone()));
    assert_eq!(
        refused.to_string(),
        "phase `children` cannot run yet: a subgraph node runs with split `none` and is \
                 never a palette node"
    );
    for phase in &mut phases {
        if phase.role == NodeRole::Subgraph {
            phase.fan_out = 1;
            phase.palette = true;
        }
    }
    assert_eq!(not_yet_runnable(&phases), Err(refused));
}

/// S8: a child graph gone between the parent's read and its own is an invalid graph.
#[tokio::test]
async fn a_gone_child_graph_is_invalid() {
    let store = MemStore::demo();
    let child = child_graph(&store, "per-child", &["implement"]).await;
    add_children_node(&store, child, SubgraphSource::Children).await;
    let source = TestSource {
        tamper: Some(|graph| {
            for row in &mut graph.phases {
                if row.phase.name == "children" {
                    row.phase.subgraph_graph_id = Some(StepGraphId::new());
                }
            }
        }),
        ..TestSource::claude(&store)
    };
    assert_eq!(
        resolve_feat(&store, &source).await,
        Err(ResolveError::InvalidGraph {
            graph: "feature".to_owned(),
            reason: subgraph_graph_gone("children"),
        })
    );
}

/// S8: a subgraph node runs no session and holds no tree: in a `local` project, a
/// subgraph node that can be live beside a `local` step resolves, and the agent cap
/// counts the four steps only.
#[tokio::test]
async fn a_subgraph_node_counts_no_session_and_no_local_tree() {
    let store = store_with_settings(json!({"default_isolation": "local"}));
    let child = child_graph(&store, "per-child", &["implement"]).await;
    let node = add_children_node(&store, child, SubgraphSource::Children).await;
    let prd = feature_row(&store, "prd").await.id;
    replace_feature(&store, |body| {
        body.edges.push(StepGraphEdge {
            id: htui_core::model::EdgeId::new(),
            graph_id: ids::GRAPH_HTUI_FEAT,
            from: prd,
            to: node,
            kind: htui_core::model::EdgeKind::Next,
            predicate: None,
            loop_limit: None,
        });
    })
    .await;
    let item = feat_1(&store).await;
    let app = BTreeMap::from([("max_agents_per_run".to_owned(), json!(4))]);
    let resolved = resolve(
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
    .expect("a subgraph node beside a `local` step resolves");
    assert_eq!(
        crate::divide::planned_sessions(&resolved.snapshot.phases, None),
        4,
        "the subgraph node plans no session"
    );
}

/// S10: two children with different `touched_paths` get their own scope and
/// `integrate` over the same frozen graph; a child touching an unknown repo is refused.
#[tokio::test]
async fn child_run_recomputes_scope_and_integrate_per_child() {
    let store = MemStore::demo();
    let core = integrating_repo(&store, IntegrateMode::Push).await;
    let web = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "web".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the fixture project takes a second repo");
    let child = child_graph(&store, "per-child", &["implement"]).await;
    let frozen = resolve_alone(&store, child).await.snapshot;
    let mut parent = store
        .run(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture run");
    parent.executing_box_id = Some(parent.target_box_id);
    let step = store
        .run_steps(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .next()
        .expect("the fixture run has a step");
    let now = chrono::Utc::now();
    let mut first = feat_1(&store).await;
    first.touched_paths = vec!["src/**".to_owned()];
    let mut second = first.clone();
    second.id = htui_core::model::ItemId::new();
    second.key = "HTUI_FEAT-99".to_owned();
    second.touched_paths = vec!["web:app/**".to_owned()];

    let a = child_run(&store, &frozen, &parent, &step, &first, now)
        .await
        .expect("the first child resolves");
    let b = child_run(&store, &frozen, &parent, &step, &second, now)
        .await
        .expect("the second child resolves");
    assert_eq!(a.repo_scope, vec![core]);
    assert_eq!(b.repo_scope, vec![web.id]);
    assert_ne!(a.graph_snapshot.scope, b.graph_snapshot.scope);
    assert_eq!(
        a.graph_snapshot
            .integrate
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![core],
        "`core` pushes"
    );
    assert!(b.graph_snapshot.integrate.is_empty(), "`web` is local");
    for run in [&a, &b] {
        assert_eq!(run.graph_snapshot.topology, frozen.topology);
        assert_eq!(run.graph_snapshot.phases, frozen.phases);
        assert_eq!(run.graph_snapshot.settings, frozen.settings);
        assert_eq!(run.mode, parent.mode);
        assert_eq!(run.target_box_id, parent.target_box_id);
        assert_eq!(run.executing_box_id, None, "the target box drives");
        assert_eq!(run.started_by, parent.started_by);
        assert_eq!(run.workspace_id, parent.workspace_id);
        assert_eq!(run.batch_id, None);
        assert_eq!(run.queued_at, now);
        assert_eq!(run.parent_run_id, Some(parent.id));
        assert_eq!(run.parent_step_id, Some(step.id));
    }
    assert_eq!((a.project_id, a.item_id), (first.project_id, first.id));
    assert_eq!(b.item_id, second.id);
    assert_ne!(a.id, b.id);

    let mut stray = first.clone();
    stray.touched_paths = vec!["docs:guide/**".to_owned()];
    assert_eq!(
        child_run(&store, &frozen, &parent, &step, &stray, now).await,
        Err(ResolveError::UnknownTouchedRepo {
            item: stray.id,
            name: "docs".to_owned(),
        })
    );
}

/// RUN_1 as a parent whose target box drives, and its first step.
async fn parent_and_step(store: &MemStore) -> (htui_core::model::Run, htui_core::model::RunStep) {
    let mut parent = store
        .run(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture run");
    parent.executing_box_id = Some(parent.target_box_id);
    let step = store
        .run_steps(ids::RUN_1)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .next()
        .expect("the fixture run has a step");
    (parent, step)
}

/// MOD-145 P11 (C29): `child_run` checks the child graph's rows against the child's own
/// scope. A repo-less project under a `needs_repo` child phase is the child's refusal.
#[tokio::test]
async fn child_run_refuses_a_needs_repo_phase_on_a_repo_less_project() {
    let store = MemStore::demo();
    let child = child_graph(&store, "needs", &["implement"]).await;
    let frozen = resolve_alone(&store, child).await.snapshot;
    rewrite(&store, child, |body| body.nodes[0].phase.needs_repo = true).await;
    let (parent, step) = parent_and_step(&store).await;
    let item = feat_1(&store).await;
    assert_eq!(
        child_run(&store, &frozen, &parent, &step, &item, chrono::Utc::now()).await,
        Err(ResolveError::NeedsRepo {
            phase: "implement".to_owned(),
        })
    );
}

/// MOD-145 P11 (C29): a plain folder of the child's scope under a `shared_serialized`
/// child phase is the child's refusal.
#[tokio::test]
async fn child_run_refuses_a_folder_under_a_shared_serialized_phase() {
    let store = MemStore::demo();
    let child = child_graph(&store, "shared", &["implement"]).await;
    rewrite(&store, child, |body| {
        body.nodes[0].phase.isolation = Some(htui_core::model::Isolation::SharedSerialized);
    })
    .await;
    let frozen = resolve_alone(&store, child).await.snapshot;
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "notes".to_owned(),
            remote_url: None,
            default_branch: None,
            is_primary: true,
            vcs: htui_core::model::Vcs::Folder,
        })
        .await
        .expect("the fixture project takes a folder");
    let (parent, step) = parent_and_step(&store).await;
    let item = feat_1(&store).await;
    assert_eq!(
        child_run(&store, &frozen, &parent, &step, &item, chrono::Utc::now()).await,
        Err(ResolveError::FolderNeedsGit {
            phase: "implement".to_owned(),
            repo: "notes".to_owned(),
        })
    );
}
