//! MOD-137 graph v2, MOD-138 M2 branch recording and M1 per-row writers.

use super::*;

// ---- MOD-137: graph v2 writers and reads (plan D3-D11, blueprint §T3.6) ----------------------

/// A `PROJECT_HTUI` graph named `name` whose phases `names` are created one by one through
/// [`WriteStore::create_phase`], at positions `0..`; the graph id and the phases as stored.
pub(super) async fn scratch_graph<S: WriteStore>(
    case: &str,
    store: &S,
    name: &str,
    names: &[&str],
) -> (StepGraphId, Vec<StepGraphPhase>) {
    let graph = store
        .create_step_graph(NewStepGraph {
            id: StepGraphId::new(),
            scope: GraphScope::Project(ids::PROJECT_HTUI),
            name: name.to_owned(),
            description: String::new(),
            is_override: false,
        })
        .await
        .expect(case);
    let mut phases = Vec::new();
    for (position, phase) in (0..).zip(names) {
        phases.push(
            store
                .create_phase(&new_phase(graph.id, position, phase))
                .await
                .expect(case),
        );
    }
    (graph.id, phases)
}

/// A graph request of `scope` with a fresh id.
pub(super) fn scoped_graph(scope: GraphScope, name: &str, is_override: bool) -> NewStepGraph {
    NewStepGraph {
        id: StepGraphId::new(),
        scope,
        name: name.to_owned(),
        description: String::new(),
        is_override,
    }
}

/// `graph`'s stored body, or a panic naming the case.
pub(super) async fn body_now<S: WriteStore>(
    case: &str,
    store: &S,
    graph: StepGraphId,
) -> GraphBody {
    store
        .graph_body(graph)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: graph {graph} has a body"))
}

/// A node carrying `phase` and no candidates or parts.
pub(super) fn bare_node(phase: StepGraphPhase) -> NodeBody {
    NodeBody {
        phase,
        agents: Vec::new(),
        parts: Vec::new(),
    }
}

/// An edge of `graph` with a fresh id and no predicate; `loop_limit` 2 where the kind needs one
/// (0020's loop-limit CHECK, [`EdgeKind::needs_loop_limit`]).
pub(super) fn graph_edge(
    graph: StepGraphId,
    from: PhaseId,
    to: PhaseId,
    kind: EdgeKind,
) -> StepGraphEdge {
    StepGraphEdge {
        id: EdgeId::new(),
        graph_id: graph,
        from,
        to,
        kind,
        predicate: None,
        loop_limit: kind.needs_loop_limit().then_some(2),
    }
}

/// A `phase_agent` row.
pub(super) fn candidate(phase: PhaseId, position: i32, agent: AgentId) -> PhaseAgent {
    PhaseAgent {
        phase_id: phase,
        position,
        agent_id: agent,
        model: "sonnet".to_owned(),
    }
}

/// A `phase_part` row with only its required columns.
pub(super) fn part_row(phase: PhaseId, position: i32, key: &str) -> PhasePart {
    PhasePart {
        phase_id: phase,
        position,
        key: key.to_owned(),
        title: key.to_uppercase(),
        brief: String::new(),
        owned_paths: Vec::new(),
        acceptance: None,
        agent_id: None,
        model: None,
        persona_id: None,
    }
}

/// An edge without its id: `(from, to, kind, predicate, loop_limit)`.
pub(super) type EdgeShape = (
    PhaseId,
    PhaseId,
    EdgeKind,
    Option<EdgePredicate>,
    Option<i32>,
);

/// Edges without their ids, in their order.
pub(super) fn edge_shape(edges: &[StepGraphEdge]) -> Vec<EdgeShape> {
    edges
        .iter()
        .map(|edge| {
            (
                edge.from,
                edge.to,
                edge.kind,
                edge.predicate.clone(),
                edge.loop_limit,
            )
        })
        .collect()
}

// ---- MOD-138 M2: `record_branch` (plan D5, Q-A; blueprint §1.3) ------------------------------

/// MOD-138 M2: a fresh step of a run `a` holds, driven `pending -> running -> done`.
pub(super) async fn leased_done_step<S: WriteStore>(
    case: &str,
    store: &S,
    a: Uuid,
    at: DateTime<Utc>,
) -> (RunId, StepId) {
    let (run, step) = leased_step(case, store, a, at).await;
    for (from, to) in [
        (StepStatus::Pending, StepStatus::Running),
        (StepStatus::Running, StepStatus::Done),
    ] {
        assert!(
            store.transition_step(step, from, to, at).await.expect(case),
            "{case}: {from} -> {to} is a sanctioned move"
        );
    }
    (run, step)
}

/// MOD-138 M2 D5: [`WriteStore::record_branch`] writes a `done` step's decision once. The value
/// is judged first, before any read, so a value that is not an object of booleans (an array
/// member included, as `chk_run_step_branch`'s strict jsonpath refuses it) is `Constraint` even
/// for an unknown step. The first write is `Ok(true)` and stored as given; a second is
/// `Ok(false)` and the first decision stays; an unknown step is `NotFound`.
pub(super) async fn record_branch_first_write_wins<S: WriteStore>(store: &S) {
    const CASE: &str = "record_branch_first_write_wins";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run, step) = leased_done_step(CASE, store, a, at).await;
    let before = step_row(CASE, store, run, step).await;
    assert_eq!(before.branch, None, "{CASE}: a done step starts undecided");

    for refused in [
        json!(null),
        json!(true),
        json!("deploy"),
        json!(["deploy"]),
        json!({"deploy": 1}),
        json!({"deploy": "true"}),
        json!({"deploy": null}),
        json!({"deploy": {"ok": true}}),
        json!({"deploy": [true]}),
        json!({"deploy": []}),
        json!({"deploy": true, "docs": [false]}),
    ] {
        constraint_exactly(
            CASE,
            store
                .record_branch(StepFence::Lease(a), step, &refused)
                .await,
            &branch_is_not_an_object_of_booleans(step),
            &format!("the branch {refused}"),
        );
    }
    assert_eq!(
        step_row(CASE, store, run, step).await,
        before,
        "{CASE}: the refused values wrote nothing"
    );
    let unknown = StepId::new();
    constraint_exactly(
        CASE,
        store
            .record_branch(StepFence::Unleased, unknown, &json!({"deploy": [true]}))
            .await,
        &branch_is_not_an_object_of_booleans(unknown),
        "an array member on an unknown step (the value is judged before any read)",
    );

    let decision = json!({"deploy": true, "docs": false});
    assert!(
        store
            .record_branch(StepFence::Lease(a), step, &decision)
            .await
            .expect(CASE),
        "{CASE}: the first decision of a done step is written"
    );
    let row = step_row(CASE, store, run, step).await;
    assert_eq!(
        row.branch.as_ref(),
        Some(&decision),
        "{CASE}: the decision is stored as given"
    );
    assert!(
        row.updated_at >= before.updated_at,
        "{CASE}: `updated_at` does not go back"
    );
    assert_eq!(
        RunStep {
            branch: None,
            updated_at: before.updated_at,
            ..row.clone()
        },
        before,
        "{CASE}: no other column moves"
    );

    assert!(
        !store
            .record_branch(StepFence::Lease(a), step, &json!({"deploy": false}))
            .await
            .expect(CASE),
        "{CASE}: a second decision is a replay"
    );
    assert_eq!(
        step_row(CASE, store, run, step).await,
        row,
        "{CASE}: the first decision wins and the replay wrote nothing"
    );

    let missing = store
        .record_branch(StepFence::Lease(a), StepId::new(), &decision)
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {missing:?}"
    );
}

/// MOD-138 M2 D5: only a `done` step takes a decision. Every other status answers `Ok(false)`
/// and writes nothing.
pub(super) async fn record_branch_refuses_a_step_not_done<S: WriteStore>(store: &S) {
    const CASE: &str = "record_branch_refuses_a_step_not_done";
    let a = Uuid::now_v7();
    let at = seam_clock();
    let (run, _) = leased_step(CASE, store, a, at).await;
    let decision = json!({"deploy": true});
    let moves: [(StepStatus, &[StepStatus]); 7] = [
        (StepStatus::Pending, &[]),
        (StepStatus::Running, &[StepStatus::Running]),
        (
            StepStatus::AwaitingApproval,
            &[StepStatus::Running, StepStatus::AwaitingApproval],
        ),
        (
            StepStatus::Stopped,
            &[StepStatus::Running, StepStatus::Stopped],
        ),
        (
            StepStatus::Failed,
            &[StepStatus::Running, StepStatus::Failed],
        ),
        (StepStatus::Superseded, &[]),
        (StepStatus::Cancelled, &[StepStatus::Cancelled]),
    ];
    for (position, (status, path)) in (1..).zip(moves) {
        let step = store
            .create_step(new_run_step(run, position, 1, 0))
            .await
            .expect(CASE)
            .id;
        let mut from = StepStatus::Pending;
        for &to in path {
            assert!(
                store.transition_step(step, from, to, at).await.expect(CASE),
                "{CASE}: {from} -> {to} is a sanctioned move"
            );
            from = to;
        }
        if status == StepStatus::Superseded {
            store.supersede_step(step).await.expect(CASE);
        }
        let before = step_row(CASE, store, run, step).await;
        assert_eq!(before.status, status, "{CASE}: the step is {status}");
        assert!(
            !store
                .record_branch(StepFence::Lease(a), step, &decision)
                .await
                .expect(CASE),
            "{CASE}: a {status} step takes no decision"
        );
        assert_eq!(
            step_row(CASE, store, run, step).await,
            before,
            "{CASE}: the {status} step is unwritten"
        );
    }
}

/// MOD-138 M2 D5: the decision is written under the walk's fence. A lease the run does not carry,
/// or no lease at all, is `Fenced` and writes nothing, checked before the status (as
/// [`WriteStore::pass_step`]'s review L3): a stale writer of a decided step is told it lost the
/// run, not "already decided". An unknown step is `NotFound` before the fence.
pub(super) async fn record_branch_refuses_a_stale_fence<S: WriteStore>(store: &S) {
    const CASE: &str = "record_branch_refuses_a_stale_fence";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let at = seam_clock();
    let (run, step) = leased_done_step(CASE, store, a, at).await;
    let decision = json!({"deploy": false});
    let fenced = |outcome: Result<bool, StoreError>, what: &str| {
        assert!(
            matches!(outcome, Err(StoreError::Fenced { step: s }) if s == step),
            "{CASE}: {what} is fenced, got {outcome:?}"
        );
    };

    let before = step_row(CASE, store, run, step).await;
    for fence in [StepFence::Lease(b), StepFence::Unleased] {
        fenced(
            store.record_branch(fence, step, &decision).await,
            &format!("a decision under {fence:?}"),
        );
    }
    assert_eq!(
        step_row(CASE, store, run, step).await,
        before,
        "{CASE}: the fenced decisions wrote nothing"
    );

    let missing = store
        .record_branch(StepFence::Lease(b), StepId::new(), &decision)
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound before the fence, got {missing:?}"
    );

    assert!(
        store
            .record_branch(StepFence::Lease(a), step, &decision)
            .await
            .expect(CASE),
        "{CASE}: the run's own lease decides"
    );
    let decided = step_row(CASE, store, run, step).await;
    fenced(
        store
            .record_branch(StepFence::Lease(b), step, &json!({"deploy": true}))
            .await,
        "a stale decision of a decided step",
    );
    assert_eq!(
        step_row(CASE, store, run, step).await,
        decided,
        "{CASE}: the stale decision wrote nothing"
    );
}

/// MOD-138 D9 (W2, blueprint F18): `review → plan` `asks_you` is a back edge over the `next`
/// chain, so the default edges plus it are applied and stored as given.
pub(super) async fn replace_graph_accepts_an_asks_you_back_edge<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_accepts_an_asks_you_back_edge";
    let (graph, phases) = scratch_graph(CASE, store, "asked", &["plan", "build", "review"]).await;
    let before = body_now(CASE, store, graph).await;
    let mut written = before.clone();
    written.edges = seed::default_edges(&phases, EdgeId::new);
    written.edges.push(graph_edge(
        graph,
        phases[2].id,
        phases[0].id,
        EdgeKind::AsksYou,
    ));
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written.clone())
            .await
            .expect(CASE),
    );
    assert_eq!(
        answer.graph.revision,
        before.graph.revision + 1,
        "{CASE}: applied"
    );
    assert_eq!(
        answer.edges.len(),
        written.edges.len(),
        "{CASE}: every edge stored"
    );
    for edge in &written.edges {
        assert!(
            answer.edges.contains(edge),
            "{CASE}: {edge:?} is stored as given"
        );
    }
    assert_eq!(
        store.graph_edges(graph).await.expect(CASE),
        answer.edges,
        "{CASE}: the read agrees with the answer"
    );
}

// ---- MOD-138 M1: the per-row writers keep default edges (plan D7, blueprint §T3.1) ----------

/// Edges without their ids, as an order-free multiset (D7 mints fresh ids, blueprint §4.5).
pub(super) fn edge_set(edges: &[StepGraphEdge]) -> Vec<EdgeShape> {
    let mut shapes = edge_shape(edges);
    shapes.sort_by_key(|shape| (shape.0, shape.1, shape.2.as_str(), shape.4));
    shapes
}

/// `graph`'s revision now.
pub(super) async fn revision_now<S: WriteStore>(case: &str, store: &S, graph: StepGraphId) -> i64 {
    body_now(case, store, graph).await.graph.revision
}

/// MOD-138 D7: `graph`'s stored edges are exactly `seed::default_edges` of its stored phases,
/// palette phases left out (a palette node has no edges); the edges, for the caller's further
/// checks.
pub(super) async fn assert_default_edged<S: WriteStore>(
    case: &str,
    store: &S,
    graph: StepGraphId,
    after: &str,
) -> Vec<StepGraphEdge> {
    let mut phases = store.phases(graph).await.expect(case);
    phases.retain(|phase| !phase.palette);
    let edges = store.graph_edges(graph).await.expect(case);
    assert_eq!(
        edge_set(&edges),
        edge_set(&seed::default_edges(&phases, EdgeId::new)),
        "{case}: after {after}, the graph is default-edged"
    );
    edges
}

/// MOD-138 D7: a graph built row by row is default-edged (the empty graph is, and each
/// `create_phase` re-derives); appending a phase re-chains it in the same write, one bump each.
pub(super) async fn create_phase_keeps_a_default_graph_default_edged<S: WriteStore>(store: &S) {
    const CASE: &str = "create_phase_keeps_a_default_graph_default_edged";
    let (graph, phases) =
        scratch_graph(CASE, store, "created", &["plan", "implement", "review"]).await;
    let (plan, implement, review) = (phases[0].id, phases[1].id, phases[2].id);
    let edges = assert_default_edged(CASE, store, graph, "three creates").await;
    assert_eq!(
        edge_set(&edges),
        edge_set(&[
            graph_edge(graph, plan, implement, EdgeKind::Next),
            graph_edge(graph, implement, review, EdgeKind::Next),
            StepGraphEdge {
                loop_limit: Some(phases[1].retry_limit),
                ..graph_edge(graph, review, implement, EdgeKind::ChangesRequested)
            },
        ]),
        "{CASE}: the chain and the review loop, by phase id"
    );
    let revision = revision_now(CASE, store, graph).await;
    let docs = store
        .create_phase(&new_phase(graph, 3, "docs"))
        .await
        .expect(CASE);
    let edges = assert_default_edged(CASE, store, graph, "appending `docs`").await;
    assert!(
        edges
            .iter()
            .any(|edge| (edge.from, edge.to, edge.kind) == (review, docs.id, EdgeKind::Next)),
        "{CASE}: `review → docs` is chained in"
    );
    assert_eq!(
        revision_now(CASE, store, graph).await,
        revision + 1,
        "{CASE}: the create and its edges are one write, one bump"
    );
}

/// MOD-138 D7: moves and renames re-derive the edges in the same write; a rename the rule does
/// not see (the loop keeps its target) leaves the edges as they are. One bump each.
pub(super) async fn update_phase_keeps_a_default_graph_default_edged<S: WriteStore>(store: &S) {
    const CASE: &str = "update_phase_keeps_a_default_graph_default_edged";
    let (graph, phases) =
        scratch_graph(CASE, store, "updated", &["plan", "implement", "review"]).await;
    let (plan, implement, review) = (&phases[0], &phases[1], &phases[2]);
    let patch_of = |name: Option<&str>, position: Option<i32>| PhasePatch {
        name: name.map(str::to_owned),
        position,
        ..PhasePatch::default()
    };

    // `review` to 9: the order is unchanged, and so are the edges.
    let before = store.graph_edges(graph).await.expect(CASE);
    let revision = revision_now(CASE, store, graph).await;
    let review = applied(
        CASE,
        store
            .update_phase(review.id, review.updated_at, patch_of(None, Some(9)))
            .await
            .expect(CASE),
    );
    let edges = assert_default_edged(CASE, store, graph, "moving `review` to 9").await;
    assert_eq!(edges, before, "{CASE}: nothing moved, the edges are kept");
    assert_eq!(
        revision_now(CASE, store, graph).await,
        revision + 1,
        "{CASE}: one bump"
    );

    // `implement` → `build`: the loop now targets the phase before `review`, the same id.
    let revision = revision_now(CASE, store, graph).await;
    applied(
        CASE,
        store
            .update_phase(
                implement.id,
                implement.updated_at,
                patch_of(Some("build"), None),
            )
            .await
            .expect(CASE),
    );
    let edges = assert_default_edged(CASE, store, graph, "renaming `implement`").await;
    assert_eq!(
        edge_set(&edges),
        edge_set(&before),
        "{CASE}: the loop's target is the same phase, so the shape is unchanged"
    );
    assert_eq!(
        revision_now(CASE, store, graph).await,
        revision + 1,
        "{CASE}: one bump"
    );

    // `review` → `check`: no review, no loop.
    let revision = revision_now(CASE, store, graph).await;
    applied(
        CASE,
        store
            .update_phase(review.id, review.updated_at, patch_of(Some("check"), None))
            .await
            .expect(CASE),
    );
    let edges = assert_default_edged(CASE, store, graph, "renaming `review`").await;
    assert!(
        edges
            .iter()
            .all(|edge| edge.kind != EdgeKind::ChangesRequested),
        "{CASE}: the loop edge went with the name"
    );
    assert_eq!(edges.len(), 2, "{CASE}: the `next` chain alone");
    assert_eq!(
        revision_now(CASE, store, graph).await,
        revision + 1,
        "{CASE}: one bump"
    );

    // `plan` to 5: the order is now build, plan, check, and the chain follows it.
    let revision = revision_now(CASE, store, graph).await;
    applied(
        CASE,
        store
            .update_phase(plan.id, plan.updated_at, patch_of(None, Some(5)))
            .await
            .expect(CASE),
    );
    let edges = assert_default_edged(CASE, store, graph, "moving `plan` to 5").await;
    assert_eq!(
        edge_set(&edges),
        edge_set(&[
            graph_edge(graph, implement.id, plan.id, EdgeKind::Next),
            graph_edge(graph, plan.id, review.id, EdgeKind::Next),
        ]),
        "{CASE}: `build → plan → check`"
    );
    assert_eq!(
        revision_now(CASE, store, graph).await,
        revision + 1,
        "{CASE}: one bump"
    );
}

/// MOD-138 D7: deleting the middle phase re-chains `next` around it and re-targets the loop, in
/// the same write.
pub(super) async fn delete_phase_keeps_a_default_graph_default_edged<S: WriteStore>(store: &S) {
    const CASE: &str = "delete_phase_keeps_a_default_graph_default_edged";
    let (graph, phases) =
        scratch_graph(CASE, store, "deleted", &["plan", "implement", "review"]).await;
    let (plan, implement, review) = (&phases[0], phases[1].id, phases[2].id);
    let revision = revision_now(CASE, store, graph).await;
    store.delete_phase(implement).await.expect(CASE);
    let edges = assert_default_edged(CASE, store, graph, "deleting `implement`").await;
    assert_eq!(
        edge_set(&edges),
        edge_set(&[
            graph_edge(graph, plan.id, review, EdgeKind::Next),
            StepGraphEdge {
                loop_limit: Some(plan.retry_limit),
                ..graph_edge(graph, review, plan.id, EdgeKind::ChangesRequested)
            },
        ]),
        "{CASE}: `plan → review`, and the loop falls back to the phase before `review`"
    );
    assert_eq!(
        revision_now(CASE, store, graph).await,
        revision + 1,
        "{CASE}: the delete and its edges are one write, one bump"
    );
}

/// MOD-138 D7: a graph whose edges were authored keeps them through every per-row write; a new
/// phase is an unlinked root, and a delete takes only its own edges (the cascade).
pub(super) async fn per_row_writers_leave_authored_edges_alone<S: WriteStore>(store: &S) {
    const CASE: &str = "per_row_writers_leave_authored_edges_alone";
    let (graph, phases) =
        scratch_graph(CASE, store, "authored", &["plan", "implement", "review"]).await;
    let (plan, review) = (phases[0].id, phases[2].id);
    let mut body = body_now(CASE, store, graph).await;
    body.edges = seed::default_edges(&phases, EdgeId::new);
    body.edges
        .push(graph_edge(graph, review, plan, EdgeKind::AsksYou));
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    // The replace restamps every kept row, so the rename's token is the answer's.
    let implement = &answer.nodes[1].phase;
    assert_eq!(
        implement.id, phases[1].id,
        "{CASE}: nodes in position order"
    );
    let authored = answer.edges.clone();
    let by_id = |mut edges: Vec<StepGraphEdge>| {
        edges.sort_by_key(|edge| edge.id);
        edges
    };
    let stored = || async { by_id(store.graph_edges(graph).await.expect(CASE)) };

    let docs = store
        .create_phase(&new_phase(graph, 3, "docs"))
        .await
        .expect(CASE);
    assert_eq!(
        stored().await,
        by_id(authored.clone()),
        "{CASE}: a create leaves authored edges alone"
    );
    let docs = applied(
        CASE,
        store
            .update_phase(
                docs.id,
                docs.updated_at,
                PhasePatch {
                    position: Some(10),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        stored().await,
        by_id(authored.clone()),
        "{CASE}: a move leaves authored edges alone"
    );
    applied(
        CASE,
        store
            .update_phase(
                implement.id,
                implement.updated_at,
                PhasePatch {
                    name: Some("build".to_owned()),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        stored().await,
        by_id(authored.clone()),
        "{CASE}: a rename leaves authored edges alone"
    );
    store.delete_phase(docs.id).await.expect(CASE);
    assert_eq!(
        stored().await,
        by_id(authored.clone()),
        "{CASE}: deleting an unlinked phase leaves authored edges alone"
    );
    store.delete_phase(implement.id).await.expect(CASE);
    assert_eq!(
        stored().await,
        by_id(
            authored
                .into_iter()
                .filter(|edge| edge.from != implement.id && edge.to != implement.id)
                .collect()
        ),
        "{CASE}: a delete takes its own edges and re-derives nothing"
    );
}

/// MOD-138 D7: a palette node has no edges (MOD-137 rule e), so the default-edge rule leaves it
/// out. Creating one on a default-edged graph links nothing to it, a phase created after it
/// chains past it, and the read-back body saves unchanged.
pub(super) async fn create_phase_leaves_a_palette_phase_unlinked<S: WriteStore>(store: &S) {
    const CASE: &str = "create_phase_leaves_a_palette_phase_unlinked";
    let (graph, phases) = scratch_graph(CASE, store, "palette-row", &["plan", "implement"]).await;
    let implement = phases[1].id;
    let chained = assert_default_edged(CASE, store, graph, "two creates").await;
    let mut row = new_phase(graph, 2, "spare");
    row.palette = true;
    let spare = store.create_phase(&row).await.expect(CASE);
    assert!(spare.palette, "{CASE}: the palette flag is stored");
    assert_eq!(
        edge_set(&store.graph_edges(graph).await.expect(CASE)),
        edge_set(&chained),
        "{CASE}: creating a palette phase moves no edge"
    );
    let docs = store
        .create_phase(&new_phase(graph, 3, "docs"))
        .await
        .expect(CASE);
    let edges = assert_default_edged(CASE, store, graph, "appending `docs` past `spare`").await;
    assert!(
        edges
            .iter()
            .any(|edge| (edge.from, edge.to, edge.kind) == (implement, docs.id, EdgeKind::Next)),
        "{CASE}: `implement → docs` chains past the palette phase"
    );
    assert!(
        edges
            .iter()
            .all(|edge| edge.from != spare.id && edge.to != spare.id),
        "{CASE}: no edge on the palette phase"
    );
    let body = body_now(CASE, store, graph).await;
    applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body)
            .await
            .expect(CASE),
    );
}

/// MOD-137 D11: deleting a phase takes its candidates, parts, edges in and out, and phase
/// bindings, and bumps once; again is `NotFound`; a graph's last phase may go.
pub(super) async fn delete_phase_cascades_edges_candidates_parts_and_bindings<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "delete_phase_cascades_edges_candidates_parts_and_bindings";
    let (graph, phases) = scratch_graph(CASE, store, "cascade", &["plan", "split", "review"]).await;
    let (plan, split, review) = (phases[0].id, phases[1].id, phases[2].id);
    let mut body = body_now(CASE, store, graph).await;
    body.nodes[1].phase.split = Split::Divide;
    body.nodes[1].phase.max_parts = Some(2);
    body.nodes[1].agents = vec![candidate(split, 0, ids::AGENT_CLAUDE)];
    body.nodes[1].parts = vec![part_row(split, 0, "core")];
    let skip = graph_edge(graph, plan, review, EdgeKind::AsksYou);
    body.edges = vec![
        graph_edge(graph, plan, split, EdgeKind::Next),
        graph_edge(graph, split, review, EdgeKind::Next),
        skip.clone(),
    ];
    applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    applied(
        CASE,
        store
            .set_skill_binding(
                key(ids::SKILL_TESTS, Some(ids::PROJECT_HTUI), Some(split)),
                None,
                BindingChange::Attach(attachment(Activation::Always, 1)),
            )
            .await
            .expect(CASE),
    );
    let revision = body_now(CASE, store, graph).await.graph.revision;

    store.delete_phase(split).await.expect(CASE);
    let after = body_now(CASE, store, graph).await;
    assert_eq!(after.graph.revision, revision + 1, "{CASE}: one bump");
    assert_eq!(
        after
            .nodes
            .iter()
            .map(|node| node.phase.id)
            .collect::<Vec<_>>(),
        vec![plan, review],
        "{CASE}: the phase is gone"
    );
    assert_eq!(
        store.graph_edges(graph).await.expect(CASE),
        vec![skip],
        "{CASE}: its edges in and out went with it"
    );
    assert!(
        store.phase_parts(split).await.expect(CASE).is_empty(),
        "{CASE}: its parts went with it"
    );
    assert!(
        store
            .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
            .await
            .expect(CASE)
            .iter()
            .all(|row| row.phase_id != Some(split)),
        "{CASE}: its binding went with it"
    );
    let again = store.delete_phase(split).await;
    assert!(
        matches!(
            again,
            Err(StoreError::NotFound {
                entity: "step_graph_phase",
                ..
            })
        ),
        "{CASE}: a second delete is NotFound, got {again:?}"
    );
    store.delete_phase(plan).await.expect(CASE);
    store.delete_phase(review).await.expect(CASE);
    let empty = body_now(CASE, store, graph).await;
    assert!(
        empty.nodes.is_empty() && empty.edges.is_empty(),
        "{CASE}: a graph's last phase may go"
    );
    assert!(
        store.phases(graph).await.expect(CASE).is_empty(),
        "{CASE}: phases agrees"
    );
}

/// MOD-137 D11: `delete_edge` and `delete_phase_agents` each remove exactly their rows and bump
/// once, `delete_phase_agents` also on a phase with none; unknown ids are `NotFound`.
pub(super) async fn delete_edge_and_delete_phase_agents_bump_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "delete_edge_and_delete_phase_agents_bump_revision";
    let (graph, phases) = scratch_graph(CASE, store, "trim", &["plan", "build", "review"]).await;
    let (plan, build, review) = (phases[0].id, phases[1].id, phases[2].id);
    let mut body = body_now(CASE, store, graph).await;
    body.nodes[0].agents = vec![
        candidate(plan, 0, ids::AGENT_CLAUDE),
        candidate(plan, 1, ids::AGENT_AGY),
    ];
    body.nodes[1].agents = vec![candidate(build, 0, ids::AGENT_CLAUDE)];
    let first = graph_edge(graph, plan, build, EdgeKind::Next);
    let second = graph_edge(graph, build, review, EdgeKind::Next);
    body.edges = vec![first.clone(), second.clone()];
    let revision = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body)
            .await
            .expect(CASE),
    )
    .graph
    .revision;

    store.delete_edge(first.id).await.expect(CASE);
    assert_eq!(
        body_now(CASE, store, graph).await.graph.revision,
        revision + 1,
        "{CASE}: delete_edge bumps"
    );
    assert_eq!(
        store.graph_edges(graph).await.expect(CASE),
        vec![second],
        "{CASE}: exactly the one edge went"
    );
    let again = store.delete_edge(first.id).await;
    assert!(
        matches!(
            again,
            Err(StoreError::NotFound {
                entity: "step_graph_edge",
                ..
            })
        ),
        "{CASE}: an unknown edge is NotFound, got {again:?}"
    );

    store.delete_phase_agents(plan).await.expect(CASE);
    let after = body_now(CASE, store, graph).await;
    assert_eq!(
        after.graph.revision,
        revision + 2,
        "{CASE}: delete_phase_agents bumps"
    );
    assert!(
        after.nodes[0].agents.is_empty(),
        "{CASE}: plan's candidates went"
    );
    assert_eq!(
        after.nodes[1].agents,
        vec![candidate(build, 0, ids::AGENT_CLAUDE)],
        "{CASE}: build's stayed"
    );
    store.delete_phase_agents(review).await.expect(CASE);
    assert_eq!(
        body_now(CASE, store, graph).await.graph.revision,
        revision + 3,
        "{CASE}: a phase with no candidates still bumps"
    );
    let unknown = store.delete_phase_agents(PhaseId::new()).await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "step_graph_phase",
                ..
            })
        ),
        "{CASE}: an unknown phase is NotFound, got {unknown:?}"
    );
    assert_eq!(
        body_now(CASE, store, graph).await.graph.revision,
        revision + 3,
        "{CASE}: the refusals bumped nothing"
    );
}

/// MOD-137 D5 (blueprint §1.4, F1): every write to a graph's content bumps `revision` by one and
/// moves `step_graph.updated_at`; a write that writes nothing, a stale one and a refused one bump
/// nothing.
pub(super) async fn every_graph_write_bumps_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "every_graph_write_bumps_revision";
    let graph = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_HTUI),
            "bumps",
            false,
        ))
        .await
        .expect(CASE);
    assert_eq!(graph.revision, 0, "{CASE}: a fresh graph is at 0");
    let mut last = graph.clone();
    let mut expect = async |revision: i64, what: &str| {
        let now = body_now(CASE, store, graph.id).await.graph;
        assert_eq!(now.revision, revision, "{CASE}: {what}");
        if revision == last.revision {
            assert_eq!(
                now.updated_at, last.updated_at,
                "{CASE}: {what} moved nothing"
            );
        } else {
            // `>=`, not `>`: a frozen clock (`MemStore::with_clock`) stamps every write alike.
            assert!(
                now.updated_at >= last.updated_at,
                "{CASE}: {what} moved step_graph.updated_at"
            );
        }
        last = now;
    };

    applied(
        CASE,
        store
            .update_step_graph(
                graph.id,
                graph.updated_at,
                StepGraphPatch {
                    name: Some("bumped".to_owned()),
                    ..StepGraphPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    expect(1, "update_step_graph").await;
    let phase = store
        .create_phase(&new_phase(graph.id, 0, "plan"))
        .await
        .expect(CASE);
    expect(2, "create_phase").await;
    store
        .create_phase_agents(phase.id, &[candidate(phase.id, 0, ids::AGENT_CLAUDE)])
        .await
        .expect(CASE);
    expect(3, "create_phase_agents").await;
    let edited = applied(
        CASE,
        store
            .update_phase(
                phase.id,
                phase.updated_at,
                PhasePatch {
                    gate_hard: Some(true),
                    ..PhasePatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    expect(4, "update_phase").await;
    let rung = SettingRung::Phase(phase.id);
    let written = applied(
        CASE,
        store
            .set_setting(
                rung,
                SettingKey::TokenBudget,
                json!(50_000),
                Some(edited.updated_at),
            )
            .await
            .expect(CASE),
    );
    expect(5, "set_setting on the Phase rung").await;
    applied(
        CASE,
        store
            .clear_setting(rung, SettingKey::TokenBudget, written.updated_at)
            .await
            .expect(CASE),
    );
    expect(6, "clear_setting on the Phase rung (F1)").await;

    store.create_phase_agents(phase.id, &[]).await.expect(CASE);
    expect(6, "an empty create_phase_agents").await;
    stale(
        CASE,
        store
            .update_phase(phase.id, phase.updated_at, PhasePatch::default())
            .await
            .expect(CASE),
    );
    expect(6, "a stale update_phase").await;
    let refused = store.create_phase(&new_phase(graph.id, 1, "judge")).await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "{CASE}: a reserved name is refused, got {refused:?}"
    );
    expect(6, "a refused create_phase").await;

    // Review R1 B-L3: `replace_graph` and the three deleters move it too. Boxed, so this case's
    // future stays within the Postgres run's 2 MiB debug test stack.
    let mut body = body_now(CASE, store, graph.id).await;
    let build = new_phase(graph.id, 1, "build");
    let build_id = build.id;
    body.nodes.push(bare_node(build));
    let edge = graph_edge(graph.id, phase.id, build_id, EdgeKind::Next);
    let edge_id = edge.id;
    body.edges = vec![edge];
    applied(
        CASE,
        Box::pin(store.replace_graph(graph.id, body.graph.revision, body))
            .await
            .expect(CASE),
    );
    expect(7, "replace_graph").await;
    Box::pin(store.delete_edge(edge_id)).await.expect(CASE);
    expect(8, "delete_edge").await;
    Box::pin(store.delete_phase_agents(phase.id))
        .await
        .expect(CASE);
    expect(9, "delete_phase_agents").await;
    Box::pin(store.delete_phase(build_id)).await.expect(CASE);
    expect(10, "delete_phase").await;
    // MOD-130 M1 T4 (D11): the workflow's target is graph content too.
    let token = body_now(CASE, store, graph.id).await.graph.updated_at;
    applied(
        CASE,
        Box::pin(store.set_graph_target(graph.id, token, Some(seed::LOCAL_TARGET_ID)))
            .await
            .expect(CASE),
    );
    expect(11, "set_graph_target").await;
    stale(
        CASE,
        Box::pin(store.set_graph_target(graph.id, token, None))
            .await
            .expect(CASE),
    );
    expect(11, "a stale set_graph_target").await;
}

/// MOD-137 D3: a name is unique per scope: the library, a workspace and a project may each hold
/// `lib`; an owner that names no row is refused; `graph_body` is the one reader of a non-project
/// graph, and `step_graphs` lists only the project's.
pub(super) async fn graph_scopes_are_unique_per_scope<S: WriteStore>(store: &S) {
    const CASE: &str = "graph_scopes_are_unique_per_scope";
    let workspace = GraphScope::Workspace(ids::WORKSPACE_PLATFORM);
    let lib = store
        .create_step_graph(scoped_graph(GraphScope::Library, "lib", false))
        .await
        .expect(CASE);
    assert_eq!(
        (lib.scope, lib.revision),
        (GraphScope::Library, 0),
        "{CASE}: a library graph at revision 0"
    );
    // Review R1 B-L5: both create refusals in their exact sentences.
    constraint_exactly(
        CASE,
        store
            .create_step_graph(scoped_graph(GraphScope::Library, "lib", false))
            .await,
        &graph_name_is_taken("lib", GraphScope::Library),
        "the library holds `lib` once",
    );
    let in_workspace = store
        .create_step_graph(scoped_graph(workspace, "lib", false))
        .await
        .expect(CASE);
    assert_eq!(in_workspace.scope, workspace, "{CASE}: the workspace's own");
    let in_project = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_HTUI),
            "lib",
            false,
        ))
        .await
        .expect(CASE);
    let nowhere = WorkspaceId::new();
    constraint_exactly(
        CASE,
        store
            .create_step_graph(scoped_graph(GraphScope::Workspace(nowhere), "lib", false))
            .await,
        &references_no_row("step_graph.workspace_id", nowhere, "workspace"),
        "a workspace that names no row",
    );
    let body = body_now(CASE, store, lib.id).await;
    assert_eq!(body.graph, lib, "{CASE}: graph_body reads the library row");
    assert!(
        body.nodes.is_empty() && body.edges.is_empty(),
        "{CASE}: an empty graph"
    );
    assert_eq!(
        store
            .step_graphs(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .into_iter()
            .filter(|graph| graph.name == "lib")
            .map(|graph| graph.id)
            .collect::<Vec<_>>(),
        vec![in_project.id],
        "{CASE}: step_graphs lists the project's graphs only"
    );

    let second = store
        .create_step_graph(scoped_graph(workspace, "lib-two", false))
        .await
        .expect(CASE);
    let mut renamed = body_now(CASE, store, second.id).await;
    renamed.graph.name = "lib".to_owned();
    constraint_exactly(
        CASE,
        store
            .replace_graph(second.id, renamed.graph.revision, renamed)
            .await,
        &graph_name_is_taken("lib", workspace),
        "a rename into a name the workspace holds",
    );
}

/// MOD-137 D3: an override is a per-item clone and belongs to a project (0020's override CHECK),
/// worded once for both stores.
pub(super) async fn an_override_is_project_scoped<S: WriteStore>(store: &S) {
    const CASE: &str = "an_override_is_project_scoped";
    for scope in [
        GraphScope::Library,
        GraphScope::Workspace(ids::WORKSPACE_PLATFORM),
    ] {
        let new = scoped_graph(scope, "override-copy", true);
        let id = new.id;
        constraint_exactly(
            CASE,
            store.create_step_graph(new).await,
            &override_outside_project(scope),
            "an override outside a project",
        );
        assert_eq!(
            store.graph_body(id).await.expect(CASE),
            None,
            "{CASE}: no row for {scope}"
        );
    }
    let kept = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_HTUI),
            "override-copy",
            true,
        ))
        .await
        .expect(CASE);
    assert!(
        kept.is_override && kept.scope == GraphScope::Project(ids::PROJECT_HTUI),
        "{CASE}: a project override is stored"
    );
}

/// MOD-137 D3: a workspace's graphs go with it; the reach counts them into the existing
/// `step_graphs`, `phases` and `phase_agents` (blueprint §4 item 9), and project graphs stay.
pub(super) async fn delete_workspace_takes_its_graphs<S: WriteStore>(store: &S) {
    const CASE: &str = "delete_workspace_takes_its_graphs";
    let workspace = store
        .create_workspace(new_workspace("scratch-graphs"))
        .await
        .expect(CASE);
    let graph = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(workspace.id),
            "ws-graph",
            false,
        ))
        .await
        .expect(CASE);
    let phase = store
        .create_phase(&new_phase(graph.id, 0, "plan"))
        .await
        .expect(CASE);
    store
        .create_phase_agents(
            phase.id,
            &[
                candidate(phase.id, 0, ids::AGENT_CLAUDE),
                candidate(phase.id, 1, ids::AGENT_AGY),
            ],
        )
        .await
        .expect(CASE);
    // Review R1 B-L4: parts and an edge too, so the delete's edge and part drop has rows to take.
    let mut body = body_now(CASE, store, graph.id).await;
    body.nodes[0].phase.split = Split::Divide;
    body.nodes[0].parts = vec![part_row(phase.id, 0, "core")];
    let ship = new_phase(graph.id, 1, "ship");
    let ship_id = ship.id;
    body.nodes.push(bare_node(ship));
    body.edges = vec![graph_edge(graph.id, phase.id, ship_id, EdgeKind::Next)];
    applied(
        CASE,
        store
            .replace_graph(graph.id, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store.graph_edges(graph.id).await.expect(CASE).len(),
        1,
        "{CASE}: the workspace graph has its edge"
    );
    let project_graphs = store.step_graphs(ids::PROJECT_HTUI).await.expect(CASE);

    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace.id))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the workspace exists"));
    // MOD-147 A1: plus the scope row's own graph and its two phases.
    assert_eq!(
        (reach.step_graphs, reach.phases, reach.phase_agents),
        (2, 4, 2),
        "{CASE}: the reach counts the graph, its phases and its candidates, and the scope row's"
    );
    let done = store.delete_workspace(workspace.id).await.expect(CASE);
    assert_eq!(
        (done.step_graphs, done.phases, done.phase_agents),
        (2, 4, 2),
        "{CASE}: the delete reports what the reach said"
    );
    assert!(
        store.graph_edges(graph.id).await.expect(CASE).is_empty(),
        "{CASE}: the graph's edges went with it"
    );
    assert!(
        store.phase_parts(phase.id).await.expect(CASE).is_empty(),
        "{CASE}: and its parts"
    );
    assert_eq!(
        store.graph_body(graph.id).await.expect(CASE),
        None,
        "{CASE}: the graph went with its workspace"
    );
    assert!(
        store.phases(graph.id).await.expect(CASE).is_empty(),
        "{CASE}: and its phases"
    );
    assert_eq!(
        store.step_graphs(ids::PROJECT_HTUI).await.expect(CASE),
        project_graphs,
        "{CASE}: project graphs untouched"
    );
}

/// MOD-138 D12: a fresh workspace linked to `project`, so its graphs are the project's to use.
pub(super) async fn linked_workspace<S: WriteStore>(
    case: &str,
    store: &S,
    slug: &str,
    project: ProjectId,
) -> WorkspaceId {
    let workspace = store
        .create_workspace(new_workspace(slug))
        .await
        .expect(case);
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: workspace.id,
            project_id: project,
            position: 0,
        })
        .await
        .expect(case);
    workspace.id
}

/// MOD-138 D12: a kind takes its project's graph, a library graph, or a graph of a workspace that
/// holds its project, on create and on update; another workspace's graph is refused with
/// [`graph_not_usable`], and the refused update leaves the row as it was.
pub(super) async fn item_kind_takes_usable_graphs_only<S: WriteStore>(store: &S) {
    const CASE: &str = "item_kind_takes_usable_graphs_only";
    let ours = linked_workspace(CASE, store, "kinds-ours", ids::PROJECT_HTUI).await;
    let theirs = linked_workspace(CASE, store, "kinds-theirs", ids::PROJECT_AGY).await;
    let library = store
        .create_step_graph(scoped_graph(GraphScope::Library, "libflow", false))
        .await
        .expect(CASE);
    let shared = store
        .create_step_graph(scoped_graph(GraphScope::Workspace(ours), "wsflow", false))
        .await
        .expect(CASE);
    let foreign = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(theirs),
            "otherws",
            false,
        ))
        .await
        .expect(CASE);

    for (prefix, graph) in [("LIBK", library.id), ("WSK", shared.id)] {
        let kind = store
            .create_item_kind(new_item_kind(
                ids::PROJECT_HTUI,
                prefix,
                &format!("kind {prefix}"),
                graph,
            ))
            .await
            .unwrap_or_else(|err| panic!("{CASE}: a kind on {graph} is created: {err:?}"));
        assert_eq!(kind.default_graph_id, graph, "{CASE}: {prefix}'s graph");
    }
    let refused = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "OTHK",
            "other workspace",
            foreign.id,
        ))
        .await;
    assert_eq!(
        refused,
        Err(StoreError::Constraint(graph_not_usable(
            foreign.id,
            ids::PROJECT_HTUI
        ))),
        "{CASE}: another workspace's graph is not the project's to use"
    );

    let mut kind = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "MOVK",
            "moving",
            ids::GRAPH_HTUI_ANA,
        ))
        .await
        .expect(CASE);
    for graph in [library.id, shared.id, ids::GRAPH_HTUI_ANA] {
        kind = applied(
            CASE,
            store
                .update_item_kind(
                    kind.id,
                    kind.updated_at,
                    ItemKindPatch {
                        default_graph_id: Some(graph),
                        ..ItemKindPatch::default()
                    },
                )
                .await
                .expect(CASE),
        );
        assert_eq!(
            kind.default_graph_id, graph,
            "{CASE}: the update to {graph}"
        );
    }
    let refused = store
        .update_item_kind(
            kind.id,
            kind.updated_at,
            ItemKindPatch {
                default_graph_id: Some(foreign.id),
                ..ItemKindPatch::default()
            },
        )
        .await;
    assert!(
        matches!(
            &refused,
            Err(StoreError::Constraint(text))
                if *text == graph_not_usable(foreign.id, ids::PROJECT_HTUI)
        ),
        "{CASE}: an update to another workspace's graph is refused, got {refused:?}"
    );
    let kept = store
        .item_kinds(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .into_iter()
        .find(|row| row.id == kind.id)
        .unwrap_or_else(|| panic!("{CASE}: the kind is there"));
    assert_eq!(kept, kind, "{CASE}: the refused update wrote nothing");
}

/// MOD-138 A7 (review R1): a kind's graph is checked against the usable-graphs rule only when an
/// update changes it, as an item's is. A kind kept on a workspace graph after its project left the
/// workspace takes a rename that resends the graph unchanged, and one that leaves it out; an
/// update that changes the graph to one the project may not use is still refused with
/// [`graph_not_usable`], whether that graph is another workspace's or the one the project left.
pub(super) async fn item_kind_keeps_a_graph_its_project_left<S: WriteStore>(store: &S) {
    const CASE: &str = "item_kind_keeps_a_graph_its_project_left";
    let ours = linked_workspace(CASE, store, "kept-ours", ids::PROJECT_HTUI).await;
    let theirs = linked_workspace(CASE, store, "kept-theirs", ids::PROJECT_AGY).await;
    let shared = store
        .create_step_graph(scoped_graph(GraphScope::Workspace(ours), "keptflow", false))
        .await
        .expect(CASE);
    let foreign = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(theirs),
            "keptother",
            false,
        ))
        .await
        .expect(CASE);
    let mut kind = store
        .create_item_kind(new_item_kind(ids::PROJECT_HTUI, "KEPK", "kept", shared.id))
        .await
        .expect(CASE);
    let mut moved = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "MOVEK",
            "moved",
            ids::GRAPH_HTUI_ANA,
        ))
        .await
        .expect(CASE);
    store
        .remove_workspace_project(ours, ids::PROJECT_HTUI)
        .await
        .expect(CASE);

    for (graph, name) in [(Some(shared.id), "kept again"), (None, "kept once more")] {
        kind = applied(
            CASE,
            store
                .update_item_kind(
                    kind.id,
                    kind.updated_at,
                    ItemKindPatch {
                        name: Some(name.to_owned()),
                        default_graph_id: graph,
                        ..ItemKindPatch::default()
                    },
                )
                .await
                .expect(CASE),
        );
        assert_eq!(
            kind.name, name,
            "{CASE}: the rename with graph {graph:?} lands"
        );
        assert_eq!(
            kind.default_graph_id, shared.id,
            "{CASE}: an unchanged graph is not re-checked, so the kind keeps it"
        );
    }

    for (row, graph) in [(&kind, foreign.id), (&moved, shared.id)] {
        let refused = store
            .update_item_kind(
                row.id,
                row.updated_at,
                ItemKindPatch {
                    name: Some("renamed too".to_owned()),
                    default_graph_id: Some(graph),
                    ..ItemKindPatch::default()
                },
            )
            .await;
        assert!(
            matches!(
                &refused,
                Err(StoreError::Constraint(text))
                    if *text == graph_not_usable(graph, ids::PROJECT_HTUI)
            ),
            "{CASE}: a change to {graph}, which the project may not use, is refused, got \
             {refused:?}"
        );
    }
    let rows = store.item_kinds(ids::PROJECT_HTUI).await.expect(CASE);
    let reread = |id| {
        rows.iter()
            .find(|row| row.id == id)
            .cloned()
            .unwrap_or_else(|| panic!("{CASE}: the kind is there"))
    };
    assert_eq!(
        reread(kind.id),
        kind,
        "{CASE}: the refused change wrote nothing"
    );
    moved = reread(moved.id);
    assert_eq!(
        moved.default_graph_id,
        ids::GRAPH_HTUI_ANA,
        "{CASE}: the refused move wrote nothing"
    );
    assert_eq!(moved.name, "moved", "{CASE}: nor the rename beside it");
}

/// MOD-138 D12 (A4): `usable_graphs` lists the project's graphs (an override included), then the
/// graphs of every workspace holding the project, then the library's, by name within each scope;
/// a workspace that does not hold the project lends nothing, and unlinking it takes its graphs off
/// the list.
pub(super) async fn usable_graphs_lists_project_workspace_library<S: WriteStore>(store: &S) {
    const CASE: &str = "usable_graphs_lists_project_workspace_library";
    let extra = linked_workspace(CASE, store, "usable-extra", ids::PROJECT_HTUI).await;
    let graph = |scope: GraphScope, name: &'static str, is_override: bool| {
        store.create_step_graph(scoped_graph(scope, name, is_override))
    };
    let clone = graph(
        GraphScope::Project(ids::PROJECT_HTUI),
        "HTUI-9-override",
        true,
    )
    .await
    .expect(CASE);
    let b_flow = graph(
        GraphScope::Workspace(ids::WORKSPACE_PLATFORM),
        "b-flow",
        false,
    )
    .await
    .expect(CASE);
    let a_flow = graph(GraphScope::Workspace(extra), "a-flow", false)
        .await
        .expect(CASE);
    let elsewhere = graph(
        GraphScope::Workspace(ids::WORKSPACE_GRAPHICS),
        "c-flow",
        false,
    )
    .await
    .expect(CASE);
    let lib_b = graph(GraphScope::Library, "lib-b", false)
        .await
        .expect(CASE);
    let lib_a = graph(GraphScope::Library, "lib-a", false)
        .await
        .expect(CASE);

    let project: Vec<StepGraphId> = store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .iter()
        .map(|row| row.id)
        .collect();
    assert!(
        project.contains(&clone.id) && project.contains(&ids::GRAPH_HTUI_FEAT),
        "{CASE}: the project's own graphs, the override among them"
    );
    let mut expected = project.clone();
    expected.extend([a_flow.id, b_flow.id, lib_a.id, lib_b.id]);
    let listed = store.usable_graphs(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        listed.iter().map(|row| row.id).collect::<Vec<_>>(),
        expected,
        "{CASE}: project, then workspace, then library, by name within each"
    );
    assert!(
        !listed.iter().any(|row| row.id == elsewhere.id),
        "{CASE}: a workspace that does not hold the project lends nothing"
    );
    assert!(
        !listed
            .iter()
            .any(|row| row.scope == GraphScope::Project(ids::PROJECT_AGY)),
        "{CASE}: nor does another project"
    );
    let a_row = listed
        .iter()
        .find(|row| row.id == a_flow.id)
        .unwrap_or_else(|| panic!("{CASE}: a-flow is listed"));
    assert_eq!(a_row, &a_flow, "{CASE}: the row as created");

    store
        .remove_workspace_project(extra, ids::PROJECT_HTUI)
        .await
        .expect(CASE);
    let mut expected = project;
    expected.extend([b_flow.id, lib_a.id, lib_b.id]);
    assert_eq!(
        store
            .usable_graphs(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        expected,
        "{CASE}: unlinked, the workspace's graphs leave the list"
    );
}

/// MOD-138 A3: `delete_workspace` refuses while a kind or an item names one of its graphs (neither
/// reference cascades), naming the first holder in (graph, holder, project slug) order, and
/// deletes nothing; once nothing holds the graph the delete applies.
pub(super) async fn delete_workspace_refuses_a_held_graph<S: WriteStore>(store: &S) {
    const CASE: &str = "delete_workspace_refuses_a_held_graph";
    let workspace = linked_workspace(CASE, store, "held-ws", ids::PROJECT_HTUI).await;
    let graph = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(workspace),
            "held-flow",
            false,
        ))
        .await
        .expect(CASE);
    store
        .create_phase(&new_phase(graph.id, 0, "plan"))
        .await
        .expect(CASE);
    let slug = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project"))
        .slug;
    let kind = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_HTUI,
            "WSK",
            "workspace kind",
            graph.id,
        ))
        .await
        .expect(CASE);
    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace))
        .await
        .expect(CASE);

    let refused = store.delete_workspace(workspace).await;
    assert_eq!(
        refused,
        Err(StoreError::Constraint(workspace_graph_is_held(
            "held-flow",
            "item_kind WSK",
            &slug
        ))),
        "{CASE}: a kind holds the graph"
    );
    assert_eq!(
        store
            .delete_reach(DeleteTarget::Workspace(workspace))
            .await
            .expect(CASE),
        reach,
        "{CASE}: nothing was deleted"
    );
    assert!(
        store.graph_body(graph.id).await.expect(CASE).is_some(),
        "{CASE}: the graph is still there"
    );

    // Prefixes are unique per project only, so a second project in the workspace can hold the
    // graph under the same holder text; the project slug breaks that tie (`agy` before `htui`).
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: workspace,
            project_id: ids::PROJECT_AGY,
            position: 1,
        })
        .await
        .expect(CASE);
    let agy = store
        .project(ids::PROJECT_AGY)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the second fixture project"))
        .slug;
    let twin = store
        .create_item_kind(new_item_kind(
            ids::PROJECT_AGY,
            "WSK",
            "workspace kind",
            graph.id,
        ))
        .await
        .expect(CASE);
    assert_eq!(
        store.delete_workspace(workspace).await,
        Err(StoreError::Constraint(workspace_graph_is_held(
            "held-flow",
            "item_kind WSK",
            core::cmp::min(&agy, &slug)
        ))),
        "{CASE}: the project slug breaks a tie"
    );

    // An item on the graph holds it too, and `item KEY` sorts before `item_kind PREFIX`.
    let mut item = new_item(
        ids::PROJECT_HTUI,
        ids::KIND_HTUI_ANA,
        "on the workspace graph",
    );
    item.step_graph_id = Some(graph.id);
    let item = store.mint_item(item).await.expect(CASE);
    assert_eq!(
        store.delete_workspace(workspace).await,
        Err(StoreError::Constraint(workspace_graph_is_held(
            "held-flow",
            &format!("item {}", item.key),
            &slug
        ))),
        "{CASE}: the item is named first"
    );

    applied(
        CASE,
        store
            .update_item_kind(
                kind.id,
                kind.updated_at,
                ItemKindPatch {
                    default_graph_id: Some(ids::GRAPH_HTUI_ANA),
                    ..ItemKindPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    applied(
        CASE,
        store
            .update_item_kind(
                twin.id,
                twin.updated_at,
                ItemKindPatch {
                    default_graph_id: Some(ids::GRAPH_AGY_ANA),
                    ..ItemKindPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    let repointed = store
        .update_item(
            item.id,
            item.version,
            ItemPatch {
                step_graph_id: Some(None),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "off the workspace graph".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect(CASE);
    assert!(
        matches!(repointed, UpdateOutcome::Updated(_)),
        "{CASE}: the item lets go, got {repointed:?}"
    );
    let done = store.delete_workspace(workspace).await.expect(CASE);
    assert_eq!(
        done.step_graphs, 2,
        "{CASE}: the delete takes the graph, and the scope row's (MOD-147 A1)"
    );
    assert_eq!(
        store.graph_body(graph.id).await.expect(CASE),
        None,
        "{CASE}: the graph went with its workspace"
    );
}

/// MOD-137 D9: a new project's five graphs carry [`seed::default_edges`] of their phases, in
/// §1.3's order: fourteen edges, `bug`'s loop falling back to `fix`.
pub(super) async fn project_create_seeds_default_edges<S: WriteStore>(store: &S) {
    const CASE: &str = "project_create_seeds_default_edges";
    let project = store
        .create_project(new_project("edged"))
        .await
        .expect(CASE);
    let graphs = store.step_graphs(project.id).await.expect(CASE);
    assert_eq!(graphs.len(), 5, "{CASE}: five default graphs");
    let mut total = 0;
    for graph in &graphs {
        let phases = store.phases(graph.id).await.expect(CASE);
        let stored = store.graph_edges(graph.id).await.expect(CASE);
        assert_eq!(
            edge_shape(&stored),
            edge_shape(&seed::default_edges(&phases, EdgeId::new)),
            "{CASE}: `{}` carries its default edges, in order",
            graph.name
        );
        assert!(
            stored.iter().all(|edge| edge.graph_id == graph.id),
            "{CASE}: `{}`'s edges are its own",
            graph.name
        );
        total += stored.len();
    }
    assert_eq!(total, 14, "{CASE}: ten next edges and four review loops");

    let bug = graphs
        .iter()
        .find(|graph| graph.name == "bug")
        .unwrap_or_else(|| panic!("{CASE}: a bug graph"));
    let fix = phase_named(CASE, store, bug.id, "fix").await;
    let review = phase_named(CASE, store, bug.id, "review").await;
    assert!(
        edge_shape(&store.graph_edges(bug.id).await.expect(CASE)).contains(&(
            review.id,
            fix.id,
            EdgeKind::ChangesRequested,
            None,
            Some(fix.retry_limit),
        )),
        "{CASE}: bug's review loops back to fix, bounded by fix's retry_limit"
    );
}

/// MOD-137 D7, D8 (blueprint F8): a persona held by a divide column or a part is not deleted;
/// the holder of a library graph is named `library/<graph>/<phase>`. Cleared through
/// `replace_graph`, the delete goes through.
pub(super) async fn a_persona_held_by_divide_columns_or_parts_is_not_deleted<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "a_persona_held_by_divide_columns_or_parts_is_not_deleted";
    let planner = store
        .create_persona(new_persona("planner", "Plans the parts."))
        .await
        .expect(CASE);
    let library = store
        .create_step_graph(scoped_graph(GraphScope::Library, "held-lib", false))
        .await
        .expect(CASE);
    let mut node = new_phase(library.id, 0, "divide");
    node.split = Split::Divide;
    node.planner_persona_id = Some(planner.id);
    let mut body = body_now(CASE, store, library.id).await;
    body.nodes = vec![bare_node(node)];
    let held_lib = applied(
        CASE,
        store
            .replace_graph(library.id, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    constraint_exactly(
        CASE,
        store.delete_persona(planner.id).await,
        &persona_is_bound(
            "planner",
            &[(
                "library".to_owned(),
                "held-lib".to_owned(),
                "divide".to_owned(),
            )],
        ),
        "a library graph's planner persona",
    );

    let splitter = store
        .create_persona(new_persona("splitter", "Owns a part."))
        .await
        .expect(CASE);
    let (graph, phases) = scratch_graph(CASE, store, "held-proj", &["split"]).await;
    let mut body = body_now(CASE, store, graph).await;
    body.nodes[0].phase.split = Split::Divide;
    let mut part = part_row(phases[0].id, 0, "core");
    part.persona_id = Some(splitter.id);
    body.nodes[0].parts = vec![part];
    let held_proj = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    constraint_exactly(
        CASE,
        store.delete_persona(splitter.id).await,
        &persona_is_bound(
            "splitter",
            &[(
                "htui".to_owned(),
                "held-proj".to_owned(),
                "split".to_owned(),
            )],
        ),
        "a part's persona",
    );
    let names = persona_names(CASE, store).await;
    assert!(
        names.contains(&"planner".to_owned()) && names.contains(&"splitter".to_owned()),
        "{CASE}: both rows survive, got {names:?}"
    );

    let mut cleared = held_lib;
    cleared.nodes[0].phase.planner_persona_id = None;
    applied(
        CASE,
        store
            .replace_graph(library.id, cleared.graph.revision, cleared)
            .await
            .expect(CASE),
    );
    let mut cleared = held_proj;
    cleared.nodes[0].parts[0].persona_id = None;
    applied(
        CASE,
        store
            .replace_graph(graph, cleared.graph.revision, cleared)
            .await
            .expect(CASE),
    );
    store.delete_persona(planner.id).await.expect(CASE);
    store.delete_persona(splitter.id).await.expect(CASE);
    let names = persona_names(CASE, store).await;
    assert!(
        !names.contains(&"planner".to_owned()) && !names.contains(&"splitter".to_owned()),
        "{CASE}: once cleared, both are deleted, got {names:?}"
    );
}

/// MOD-137 D7 (blueprint §1.2, F13): every phase column, MOD-141 M2's deadline and judge
/// included, on a kept node (the replace's `UPDATE`) and on a new one (the shared insert), and an
/// `if` edge's JSON predicate read back field for field: the struct-order guard for the Postgres
/// lists. A kept node's deadline and judge then clear back to none (D1 replaced F14's keep).
pub(super) async fn replace_graph_round_trips_every_node_field<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_round_trips_every_node_field";
    let (graph, phases) = scratch_graph(CASE, store, "every-field", &["plan", "split"]).await;
    let full = |mut row: StepGraphPhase| {
        row.fan_out = 1;
        row.gate = Gate::OnFailure;
        row.gate_hard = true;
        row.retry_limit = 4;
        row.input_kinds = vec!["plan".to_owned()];
        row.output_kind = "parts".to_owned();
        row.isolation = Some(Isolation::Worktree);
        row.command_queue = CommandQueue::Always;
        row.verify_command = Some("cargo test".to_owned());
        row.template_name = "implement".to_owned();
        row.template_version = Some(3);
        row.token_budget = Some(64_000);
        row.persona_id = Some(ids::PERSONA_ARCHITECT);
        row.split = Split::Divide;
        row.palette = false;
        row.plan_scope = Some(PlanScope::Graph);
        row.planner_persona_id = Some(ids::PERSONA_REVIEWER);
        row.planner_agent_id = Some(ids::AGENT_CLAUDE);
        row.planner_model = Some("opus".to_owned());
        row.integrate_persona_id = Some(ids::PERSONA_ARCHITECT);
        row.integrate_agent_id = Some(ids::AGENT_AGY);
        row.integrate_model = Some("sonnet".to_owned());
        row.max_parts = Some(2);
        row.deadline_seconds = Some(900);
        // Review R1 A-L1: an agent and a model no other column of the row holds, so a judge
        // bound in the planner's or the integrator's place reads back wrong.
        row.judge_agent_id = Some(ids::AGENT_CLAUDE_CLI);
        row.judge_model = Some("haiku".to_owned());
        // MOD-145 P9: written by the replace, read back by every phase read.
        row.needs_repo = true;
        row
    };
    let mut body = body_now(CASE, store, graph).await;
    body.nodes[1].phase = full(body.nodes[1].phase.clone());
    let fresh = full(new_phase(graph, 2, "merge"));
    let fresh_id = fresh.id;
    body.nodes.push(bare_node(fresh));
    let mut when = graph_edge(graph, phases[0].id, phases[1].id, EdgeKind::If);
    when.predicate = Some(EdgePredicate(
        json!({"all": [{"verify": "passed"}, {"item_kind": "HTUI"}]}),
    ));
    body.edges = vec![
        when,
        graph_edge(graph, phases[1].id, fresh_id, EdgeKind::Next),
    ];
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body.clone())
            .await
            .expect(CASE),
    );
    for (got, want) in answer.nodes.iter().zip(&body.nodes) {
        let want = StepGraphPhase {
            updated_at: got.phase.updated_at,
            ..want.phase.clone()
        };
        assert_eq!(
            got.phase, want,
            "{CASE}: `{}` round-trips field for field",
            want.name
        );
    }
    assert_eq!(
        answer.edges, body.edges,
        "{CASE}: the edges and the predicate"
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        answer,
        "{CASE}: graph_body reads the same"
    );
    let needs_repo: Vec<(String, bool)> = store
        .phases(graph)
        .await
        .expect(CASE)
        .into_iter()
        .map(|phase| (phase.name, phase.needs_repo))
        .collect();
    assert_eq!(
        needs_repo,
        vec![
            ("plan".to_owned(), false),
            ("split".to_owned(), true),
            ("merge".to_owned(), true),
        ],
        "{CASE}: `needs_repo` round-trips on a kept node and a new one (MOD-145 P9)"
    );

    // Review R1 B-L1: a JSON `null` predicate is no predicate. An `if` edge carrying one is
    // refused (Postgres would store `jsonb 'null'` and serde read it back as none); any other
    // edge carrying one is stored with none.
    let mut nulled = answer.clone();
    let mut when = graph_edge(graph, phases[0].id, phases[1].id, EdgeKind::If);
    when.predicate = Some(EdgePredicate(Value::Null));
    let when_id = when.id;
    nulled.edges = vec![when];
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, answer.graph.revision, nulled.clone())
            .await,
        &edge_predicate_mismatch(when_id, EdgeKind::If),
        "an `if` edge whose predicate is JSON null",
    );
    let mut next = graph_edge(graph, phases[0].id, phases[1].id, EdgeKind::Next);
    next.predicate = Some(EdgePredicate(Value::Null));
    nulled.edges = vec![next.clone()];
    let stored = applied(
        CASE,
        store
            .replace_graph(graph, answer.graph.revision, nulled)
            .await
            .expect(CASE),
    );
    assert_eq!(
        stored.edges,
        vec![StepGraphEdge {
            predicate: None,
            ..next
        }],
        "{CASE}: a `next` edge's JSON null predicate is stored as none"
    );

    // MOD-141 M2 D1 replaced F14's keep: a kept node takes the body's `None` too. A write that
    // kept the stored deadline or judge when the body clears them reads the old values back here;
    // the other kept node keeps its own.
    let mut cleared = stored.clone();
    cleared.nodes[1].phase.deadline_seconds = None;
    cleared.nodes[1].phase.judge_agent_id = None;
    cleared.nodes[1].phase.judge_model = None;
    let back = applied(
        CASE,
        store
            .replace_graph(graph, stored.graph.revision, cleared)
            .await
            .expect(CASE),
    );
    assert_eq!(
        back.nodes
            .iter()
            .map(|node| (
                node.phase.name.as_str(),
                node.phase.deadline_seconds,
                node.phase.judge_agent_id,
                node.phase.judge_model.as_deref(),
            ))
            .collect::<Vec<_>>(),
        [
            ("plan", None, None, None),
            ("split", None, None, None),
            (
                "merge",
                Some(900),
                Some(ids::AGENT_CLAUDE_CLI),
                Some("haiku")
            ),
        ],
        "{CASE}: a kept node's deadline and judge clear to none; the other kept node keeps its own"
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        back,
        "{CASE}: graph_body reads the cleared node back"
    );
}

/// MOD-137 D7 (blueprint §T2.2): `create_phase` keeps `split` in step with `fan_out`, keeps the
/// divide columns on a `divide` node, and names an unknown planner persona, each in its exact
/// sentence.
pub(super) async fn create_phase_keeps_split_in_step_with_fan_out<S: WriteStore>(store: &S) {
    const CASE: &str = "create_phase_keeps_split_in_step_with_fan_out";
    let (graph, _) = scratch_graph(CASE, store, "split-rules", &[]).await;
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                fan_out: 2,
                ..new_phase(graph, 0, "race")
            })
            .await,
        &split_fan_out_mismatch("race", Split::None, 2),
        "fan_out 2 that is not compete",
    );
    let raced = store
        .create_phase(&StepGraphPhase {
            fan_out: 2,
            split: Split::Compete,
            ..new_phase(graph, 0, "race")
        })
        .await
        .expect(CASE);
    assert_eq!(
        raced.split,
        Split::Compete,
        "{CASE}: compete with fan_out 2"
    );
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                max_parts: Some(2),
                ..new_phase(graph, 1, "parts")
            })
            .await,
        &divide_columns_off_divide("parts", Split::None),
        "max_parts off a divide node",
    );
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                fan_out: 0,
                ..new_phase(graph, 1, "idle")
            })
            .await,
        &fan_out_below_one("idle", 0),
        "fan_out 0 (0001's CHECK, which ck_phase_split_fan_out lets through)",
    );
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                retry_limit: -1,
                ..new_phase(graph, 1, "eager")
            })
            .await,
        &retry_limit_negative("eager", -1),
        "a negative retry_limit (0001's CHECK)",
    );
    // Review R1 B-L2: `set_setting`'s `Phase` rung refuses a budget below 1, so the whole-row
    // writers do too, in its words.
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                token_budget: Some(0),
                ..new_phase(graph, 1, "broke")
            })
            .await,
        &phase_token_budget_refusal(0).expect("a budget of 0 is refused"),
        "a token_budget below 1 (set_setting's Phase rung refuses it)",
    );
    let ghost = PersonaId::new();
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                split: Split::Divide,
                planner_persona_id: Some(ghost),
                ..new_phase(graph, 1, "parts")
            })
            .await,
        &references_no_row("step_graph_phase.planner_persona_id", ghost, "persona"),
        "an unknown planner persona",
    );
    // Review R1 A-L4: an id any graph's phase holds is refused before the persona is looked up.
    constraint_exactly(
        CASE,
        store
            .create_phase(&StepGraphPhase {
                id: ids::PHASE_HTUI_IMPLEMENT,
                persona_id: Some(ghost),
                ..new_phase(graph, 1, "borrowed")
            })
            .await,
        &already_exists("step_graph_phase", ids::PHASE_HTUI_IMPLEMENT),
        "a phase id another graph holds, before an unknown persona",
    );
    assert_eq!(
        store.phases(graph).await.expect(CASE),
        vec![raced],
        "{CASE}: only the valid row was written"
    );
}
