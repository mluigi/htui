//! MOD-163 M1 memory entries, and MOD-164 capture and the usage tally of finish run.

use super::*;

// ---- MOD-163 M1: project memory entries (plan D3-D6, D8) ---------------------------------------

/// The scrubber a person's write uses (plan D5): no secret to mask, credential-shaped text still
/// refused.
pub(super) fn memory_scrubber() -> MinimalScrubber {
    MinimalScrubber::new(Vec::<String>::new())
}

/// A create request with a fresh id, written by the fixture user on the fixture box.
pub(super) fn memory_new(
    case: &str,
    kind: MemoryKind,
    subject: &str,
    body: &str,
) -> NewMemoryEntry {
    let scrubber = memory_scrubber();
    NewMemoryEntry {
        id: MemoryEntryId::new(),
        kind,
        subject: MemorySubject::new(subject, &scrubber).expect(case),
        body: MemoryBody::new(body, &scrubber).expect(case),
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// A patch that moves the subject and/or the body, by the fixture user on the fixture box.
pub(super) fn memory_patch(case: &str, subject: Option<&str>, body: Option<&str>) -> MemoryPatch {
    let scrubber = memory_scrubber();
    MemoryPatch {
        kind: None,
        subject: subject.map(|text| MemorySubject::new(text, &scrubber).expect(case)),
        body: body.map(|text| MemoryBody::new(text, &scrubber).expect(case)),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// The head an amend or a retire landed, or a panic naming the case.
pub(super) fn memory_updated(case: &str, outcome: MemoryUpdate) -> MemoryEntry {
    match outcome {
        MemoryUpdate::Updated(row) => row,
        MemoryUpdate::Diverged { head, ancestor } => {
            panic!(
                "{case}: expected Updated, got Diverged {{ head: {head:?}, ancestor: {ancestor:?} }}"
            )
        }
    }
}

/// The `(old, new)` heads a supersede landed, or a panic naming the case.
pub(super) fn memory_superseded(
    case: &str,
    outcome: MemorySupersede,
) -> (MemoryEntry, MemoryEntry) {
    match outcome {
        MemorySupersede::Superseded { old, new } => (old, new),
        MemorySupersede::Diverged { head, ancestor } => {
            panic!(
                "{case}: expected Superseded, got Diverged {{ head: {head:?}, ancestor: {ancestor:?} }}"
            )
        }
    }
}

/// Creates one entry in `project` through the trait, or panics naming the case.
pub(super) async fn memory_create<S: WriteStore>(
    case: &str,
    store: &S,
    project: ProjectId,
    subject: &str,
    body: &str,
) -> MemoryEntry {
    store
        .create_memory_entry(project, memory_new(case, MemoryKind::Fact, subject, body))
        .await
        .expect(case)
}

/// The project's entries in `states` on a store that keeps them (`MemStore`, `PgStore`).
pub(super) async fn memory_list<S: ReadStore>(
    case: &str,
    store: &S,
    project: ProjectId,
    states: Option<Vec<MemoryState>>,
) -> Vec<MemoryEntry> {
    store
        .memory_entries(project, states)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: a writable store keeps the memory entries of {project}"))
}

/// An entry's revisions on a store that keeps them (`MemStore`, `PgStore`).
pub(super) async fn memory_history<S: ReadStore>(
    case: &str,
    store: &S,
    id: MemoryEntryId,
) -> Vec<MemoryRevision> {
    store
        .memory_revisions(id)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: a writable store keeps the revisions of {id}"))
}

/// `(version, reason, state, body)` of every revision, in the order the store answered.
pub(super) fn memory_history_view(rows: &[MemoryRevision]) -> Vec<(i32, &str, MemoryState, &str)> {
    rows.iter()
        .map(|row| {
            (
                row.version,
                row.reason.as_str(),
                row.state,
                row.body.as_str(),
            )
        })
        .collect()
}

/// One step of a refusal-order walk: the exact sentence expected, then the mend that clears it.
pub(super) type Mend = (String, Box<dyn Fn(&mut GraphBody) + Send + Sync>);

/// MOD-137 D10: one call replaces the graph's name, nodes (kept by id, dropped, new),
/// candidates and edges, and bumps `revision` once. The answer is the stored body, nodes and
/// candidates by position and edges by (from position, to position, kind), whatever order the
/// body came in; `scope` and `revision` of the body are ignored.
pub(super) async fn replace_graph_applies_nodes_edges_and_bumps_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_applies_nodes_edges_and_bumps_revision";
    let (graph, phases) =
        scratch_graph(CASE, store, "replace-me", &["plan", "implement", "review"]).await;
    let before = body_now(CASE, store, graph).await;
    let r0 = before.graph.revision;
    assert_eq!(
        r0, 3,
        "{CASE}: three create_phase bumps on a fresh graph (D5)"
    );
    let (plan, implement, review) = (phases[0].clone(), phases[1].clone(), phases[2].clone());
    let build = new_phase(graph, 1, "build");

    let mut written = before.clone();
    written.graph.name = "replaced".to_owned();
    written.graph.description = "Rewritten in one call".to_owned();
    written.graph.scope = GraphScope::Library;
    written.graph.revision = 99;
    let mut edited = plan.clone();
    edited.gate_hard = true;
    edited.retry_limit = 2;
    written.nodes = vec![
        bare_node(review.clone()),
        NodeBody {
            phase: edited,
            agents: vec![candidate(plan.id, 0, ids::AGENT_CLAUDE)],
            parts: Vec::new(),
        },
        NodeBody {
            phase: build.clone(),
            agents: vec![
                candidate(build.id, 1, ids::AGENT_CLAUDE),
                candidate(build.id, 0, ids::AGENT_AGY),
            ],
            parts: Vec::new(),
        },
    ];
    let first = graph_edge(graph, plan.id, build.id, EdgeKind::Next);
    let second = graph_edge(graph, build.id, review.id, EdgeKind::Next);
    let mut asks = graph_edge(graph, review.id, build.id, EdgeKind::AsksYou);
    asks.loop_limit = Some(1);
    written.edges = vec![asks.clone(), second.clone(), first.clone()];

    let answer = applied(
        CASE,
        store.replace_graph(graph, r0, written).await.expect(CASE),
    );
    assert_eq!(
        answer.graph.revision,
        r0 + 1,
        "{CASE}: one replace is one bump"
    );
    assert_eq!(
        (
            answer.graph.id,
            answer.graph.name.as_str(),
            answer.graph.description.as_str(),
            answer.graph.scope,
            answer.graph.is_override,
        ),
        (
            graph,
            "replaced",
            "Rewritten in one call",
            GraphScope::Project(ids::PROJECT_HTUI),
            false
        ),
        "{CASE}: name and description written, scope and is_override not editable"
    );
    assert_eq!(
        answer
            .nodes
            .iter()
            .map(|node| (node.phase.id, node.phase.position, node.phase.name.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (plan.id, 0, "plan"),
            (build.id, 1, "build"),
            (review.id, 2, "review")
        ],
        "{CASE}: nodes by position; the kept ids kept, the new one in"
    );
    assert!(
        answer
            .nodes
            .iter()
            .all(|node| node.phase.id != implement.id),
        "{CASE}: the dropped node is gone"
    );
    assert_eq!(
        (
            answer.nodes[0].phase.gate_hard,
            answer.nodes[0].phase.retry_limit
        ),
        (true, 2),
        "{CASE}: the kept node is edited in place"
    );
    assert_eq!(
        answer.nodes[0].agents,
        vec![candidate(plan.id, 0, ids::AGENT_CLAUDE)],
        "{CASE}: the kept node's candidates"
    );
    assert_eq!(
        answer.nodes[1].agents,
        vec![
            candidate(build.id, 0, ids::AGENT_AGY),
            candidate(build.id, 1, ids::AGENT_CLAUDE),
        ],
        "{CASE}: candidates by position"
    );
    assert!(answer.nodes[2].agents.is_empty(), "{CASE}: none on review");
    assert_eq!(
        answer.edges,
        vec![first, second, asks],
        "{CASE}: edges by from position, to position, kind"
    );
    assert_eq!(
        store.graph_body(graph).await.expect(CASE),
        Some(answer.clone()),
        "{CASE}: graph_body reads back the answer"
    );
    assert_eq!(
        store.phases(graph).await.expect(CASE),
        answer
            .nodes
            .iter()
            .map(|node| node.phase.clone())
            .collect::<Vec<_>>(),
        "{CASE}: phases agrees"
    );
    assert_eq!(
        store.graph_edges(graph).await.expect(CASE),
        answer.edges,
        "{CASE}: graph_edges agrees"
    );
}

/// MOD-137 D10: a spent `revision` answers `Stale` with the body as it is now, before any check
/// of the body, and writes nothing; an unknown graph is `NotFound`.
pub(super) async fn replace_graph_refuses_a_stale_revision_and_writes_nothing<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "replace_graph_refuses_a_stale_revision_and_writes_nothing";
    let (graph, phases) = scratch_graph(CASE, store, "stale-me", &["plan", "review"]).await;
    let before = body_now(CASE, store, graph).await;
    let r0 = before.graph.revision;
    let mut written = before.clone();
    written.nodes[0].agents = vec![candidate(phases[0].id, 0, ids::AGENT_CLAUDE)];
    written.edges = vec![graph_edge(
        graph,
        phases[0].id,
        phases[1].id,
        EdgeKind::Next,
    )];
    let current = applied(
        CASE,
        store
            .replace_graph(graph, r0, written.clone())
            .await
            .expect(CASE),
    );
    assert_eq!(current.graph.revision, r0 + 1, "{CASE}: the first lands");

    let mut again = written;
    again.graph.name = "never-written".to_owned();
    again.nodes.pop();
    again.edges.clear();
    let spent = stale(
        CASE,
        store
            .replace_graph(graph, r0, again.clone())
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, current,
        "{CASE}: Stale carries the body as it is now"
    );
    again.nodes[0].phase.name = "judge".to_owned();
    let spent = stale(
        CASE,
        store.replace_graph(graph, r0, again).await.expect(CASE),
    );
    assert_eq!(
        spent, current,
        "{CASE}: a spent token answers Stale even for a body that would be refused"
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        current,
        "{CASE}: name, revision, phases, candidates and edges unchanged"
    );
    let unknown = store.replace_graph(StepGraphId::new(), 0, current).await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "step_graph",
                ..
            })
        ),
        "{CASE}: an unknown graph is NotFound, got {unknown:?}"
    );
}

/// MOD-137 D10: a kept node is updated in place, so its phase-level `skill_binding` survives; a
/// dropped node takes its binding with it.
pub(super) async fn replace_graph_keeps_bindings_of_kept_phases<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_keeps_bindings_of_kept_phases";
    let (graph, phases) = scratch_graph(CASE, store, "bound", &["keep", "drop"]).await;
    let (kept, dropped) = (phases[0].id, phases[1].id);
    for phase in [kept, dropped] {
        applied(
            CASE,
            store
                .set_skill_binding(
                    key(ids::SKILL_TESTS, Some(ids::PROJECT_HTUI), Some(phase)),
                    None,
                    BindingChange::Attach(attachment(Activation::Always, 1)),
                )
                .await
                .expect(CASE),
        );
    }
    let bound = |rows: Vec<Binding>| -> Vec<PhaseId> {
        let mut phases: Vec<PhaseId> = rows
            .into_iter()
            .filter_map(|row| row.phase_id)
            .filter(|phase| *phase == kept || *phase == dropped)
            .collect();
        phases.sort_unstable();
        phases
    };
    let mut both = vec![kept, dropped];
    both.sort_unstable();
    assert_eq!(
        bound(
            store
                .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
                .await
                .expect(CASE)
        ),
        both,
        "{CASE}: precondition, both phases bound"
    );

    let mut written = body_now(CASE, store, graph).await;
    written.nodes.retain(|node| node.phase.id == kept);
    written.nodes[0].phase.name = "kept".to_owned();
    // MOD-138 D7 (blueprint F17): the scratch graph is default-edged now, and its `next` edge
    // names the dropped phase; the body drops it with the node.
    written.edges.clear();
    applied(
        CASE,
        store
            .replace_graph(graph, written.graph.revision, written)
            .await
            .expect(CASE),
    );
    assert_eq!(
        bound(
            store
                .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
                .await
                .expect(CASE)
        ),
        vec![kept],
        "{CASE}: the kept phase keeps its binding, the dropped one's went with it"
    );
}

/// MOD-137 D10: two nodes trade position and name in one call; each id keeps its own row. On
/// Postgres this is the deferred-unique case.
pub(super) async fn replace_graph_swaps_positions_and_names<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_swaps_positions_and_names";
    let (graph, phases) = scratch_graph(CASE, store, "swap", &["a", "b"]).await;
    let (a, b) = (phases[0].id, phases[1].id);
    let mut written = body_now(CASE, store, graph).await;
    written.nodes[0].phase.position = 1;
    written.nodes[0].phase.name = "b".to_owned();
    written.nodes[0].phase.gate_hard = true;
    written.nodes[1].phase.position = 0;
    written.nodes[1].phase.name = "a".to_owned();
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, written.graph.revision, written)
            .await
            .expect(CASE),
    );
    let view = |rows: Vec<StepGraphPhase>| {
        rows.into_iter()
            .map(|row| (row.id, row.position, row.name, row.gate_hard))
            .collect::<Vec<_>>()
    };
    let expected = vec![(b, 0, "a".to_owned(), false), (a, 1, "b".to_owned(), true)];
    assert_eq!(
        view(answer.nodes.into_iter().map(|node| node.phase).collect()),
        expected,
        "{CASE}: the swap lands, each id with its own row"
    );
    assert_eq!(
        view(store.phases(graph).await.expect(CASE)),
        expected,
        "{CASE}: and reads back"
    );
}

/// MOD-137 D6: an edge cannot point into another graph; the sentence is exact and nothing is
/// written.
pub(super) async fn replace_graph_refuses_an_edge_into_another_graph<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_refuses_an_edge_into_another_graph";
    let (graph, phases) = scratch_graph(CASE, store, "fenced", &["plan", "review"]).await;
    let before = body_now(CASE, store, graph).await;
    let foreign = ids::PHASE_HTUI_IMPLEMENT;
    let mut written = before.clone();
    written.edges = vec![graph_edge(graph, phases[0].id, foreign, EdgeKind::Next)];
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written)
            .await,
        &edge_endpoint_outside_graph("to_phase_id", foreign, graph),
        "an edge into GRAPH_HTUI_FEAT",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: nothing written"
    );
}

/// MOD-137 D6: a palette node has no edges, in or out; without them it is stored.
pub(super) async fn replace_graph_refuses_edges_on_a_palette_node<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_refuses_edges_on_a_palette_node";
    let (graph, phases) = scratch_graph(CASE, store, "palette", &["plan", "spare"]).await;
    let before = body_now(CASE, store, graph).await;
    let mut written = before.clone();
    written.nodes[1].phase.palette = true;
    let edge = graph_edge(graph, phases[0].id, phases[1].id, EdgeKind::Next);
    written.edges = vec![edge.clone()];
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written.clone())
            .await,
        &palette_phase_has_edges("spare", edge.id),
        "an edge into a palette node",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: nothing written"
    );
    written.edges.clear();
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written)
            .await
            .expect(CASE),
    );
    assert!(
        answer.nodes[1].phase.palette && answer.edges.is_empty(),
        "{CASE}: a palette node without edges is stored"
    );
}

/// MOD-137 D8: parts belong to a `divide` node; on one, every part column round-trips through
/// [`WriteStore::phase_parts`].
pub(super) async fn replace_graph_refuses_parts_on_a_non_divide_node<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_refuses_parts_on_a_non_divide_node";
    let (graph, phases) = scratch_graph(CASE, store, "divided", &["plan", "split"]).await;
    let before = body_now(CASE, store, graph).await;
    let split = phases[1].id;
    let mut core = part_row(split, 0, "core");
    core.title = "Core crate".to_owned();
    core.brief = "The store seam".to_owned();
    core.owned_paths = vec!["crates/htui-core/".to_owned(), "docs/".to_owned()];
    core.acceptance = Some("cargo test passes".to_owned());
    core.agent_id = Some(ids::AGENT_CLAUDE);
    core.model = Some("opus".to_owned());
    core.persona_id = Some(ids::PERSONA_REVIEWER);
    let parts = vec![core, part_row(split, 1, "docs")];
    let mut written = before.clone();
    written.nodes[1].parts = parts.clone();
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written.clone())
            .await,
        &parts_off_divide("split", Split::None),
        "parts on a `none` node",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: nothing written"
    );

    written.nodes[1].phase.split = Split::Divide;
    written.nodes[1].phase.max_parts = Some(3);
    written.nodes[1].phase.planner_model = Some("opus".to_owned());
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written)
            .await
            .expect(CASE),
    );
    let node = &answer.nodes[1];
    assert_eq!(
        (
            node.phase.split,
            node.phase.max_parts,
            node.phase.planner_model.as_deref()
        ),
        (Split::Divide, Some(3), Some("opus")),
        "{CASE}: the divide columns"
    );
    assert_eq!(node.parts, parts, "{CASE}: the answer carries the parts");
    assert_eq!(
        store.phase_parts(split).await.expect(CASE),
        parts,
        "{CASE}: every part column round-trips"
    );
    assert!(
        store
            .phase_parts(PhaseId::new())
            .await
            .expect(CASE)
            .is_empty(),
        "{CASE}: an unknown phase has no parts"
    );
}

/// MOD-137 D10: the refusal order, both stores, one sentence each (blueprint §T3.1, §T3.2). One
/// body breaks every rule, the graph name and a foreign phase and edge id among them, so shape <
/// name < foreign id < persona < agent < topology < walk (MOD-138 D9, blueprint §T2) is pinned;
/// each call mends one and expects exactly the next sentence. Then the node CHECKs a kept node
/// trips alone. The revision never moves until the mended body is applied.
pub(super) async fn replace_graph_refusal_order<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_refusal_order";
    let (graph, phases) = scratch_graph(CASE, store, "ordered", &["plan", "build", "review"]).await;
    let before = body_now(CASE, store, graph).await;
    let revision = before.graph.revision;
    let (plan, build) = (phases[0].id, phases[1].id);
    let ghost_persona = PersonaId::new();
    let ghost_agent = AgentId::new();
    let stray = PhaseId::new();
    let dangling = graph_edge(graph, plan, stray, EdgeKind::Next);
    let into_palette = graph_edge(graph, plan, build, EdgeKind::Next);
    let foreign_edge = store
        .graph_edges(ids::GRAPH_HTUI_FEAT)
        .await
        .expect(CASE)
        .first()
        .map(|edge| edge.id)
        .unwrap_or_else(|| panic!("{CASE}: the fixture's feature graph has edges"));
    let taken = GraphScope::Project(ids::PROJECT_HTUI);

    // Review R1 B-M1: the body breaks every step at once, D10's steps 3 (shape), 4 (the graph's
    // name), 5 (a phase id, then an edge id, another graph holds), 6 (personas, then agents),
    // 7 (topology) and 8 (MOD-138 D9's walk), so each mend proves the next sentence outranks
    // everything after it.
    let mut body = before.clone();
    body.graph.name = "analysis".to_owned();
    body.nodes.push(bare_node(StepGraphPhase {
        id: ids::PHASE_HTUI_IMPLEMENT,
        ..new_phase(graph, 7, "borrowed")
    }));
    body.nodes[1].phase.name = "judge".to_owned();
    body.nodes[2].phase.position = 0;
    body.nodes[0].phase.persona_id = Some(ghost_persona);
    body.nodes[0].agents = vec![candidate(plan, 0, ghost_agent)];
    body.edges = vec![
        dangling.clone(),
        into_palette.clone(),
        StepGraphEdge {
            id: foreign_edge,
            ..graph_edge(graph, build, plan, EdgeKind::AsksYou)
        },
    ];
    // MOD-138 D9: a forward cycle (W1) and a forward `fails` (W3), after `into_palette` in body
    // order, so the palette rule (topology e) still names `into_palette` first.
    let cycle = graph_edge(graph, build, plan, EdgeKind::Next);
    let forward_fails = graph_edge(graph, plan, phases[2].id, EdgeKind::Fails);
    let (cycle_id, forward_fails_id) = (cycle.id, forward_fails.id);
    body.edges.extend([cycle, forward_fails]);
    body.nodes[2].phase.fan_out = 2;
    body.nodes[2].phase.retry_limit = -1;
    body.nodes[1].phase.palette = true;
    body.nodes[0].parts = vec![part_row(plan, 0, "core")];

    let dangling_id = dangling.id;
    let steps: Vec<Mend> = vec![
        (
            reserved_phase_name("judge"),
            Box::new(|b: &mut GraphBody| b.nodes[1].phase.name = "build".to_owned()),
        ),
        (
            phase_position_is_taken(0, graph),
            Box::new(|b: &mut GraphBody| b.nodes[2].phase.position = 2),
        ),
        (
            graph_name_is_taken("analysis", taken),
            Box::new(|b: &mut GraphBody| b.graph.name = "ordered".to_owned()),
        ),
        (
            already_exists("step_graph_phase", ids::PHASE_HTUI_IMPLEMENT),
            Box::new(|b: &mut GraphBody| {
                b.nodes
                    .retain(|node| node.phase.id != ids::PHASE_HTUI_IMPLEMENT);
            }),
        ),
        (
            already_exists("step_graph_edge", foreign_edge),
            Box::new(move |b: &mut GraphBody| b.edges.retain(|edge| edge.id != foreign_edge)),
        ),
        (
            references_no_row("step_graph_phase.persona_id", ghost_persona, "persona"),
            Box::new(|b: &mut GraphBody| b.nodes[0].phase.persona_id = None),
        ),
        (
            references_no_row("phase_agent.agent_id", ghost_agent, "agent"),
            Box::new(move |b: &mut GraphBody| {
                b.nodes[0].agents = vec![candidate(plan, 0, ids::AGENT_CLAUDE)]
            }),
        ),
        (
            edge_endpoint_outside_graph("to_phase_id", stray, graph),
            Box::new(move |b: &mut GraphBody| b.edges.retain(|edge| edge.id != dangling_id)),
        ),
        (
            split_fan_out_mismatch("review", Split::None, 2),
            Box::new(|b: &mut GraphBody| b.nodes[2].phase.split = Split::Compete),
        ),
        (
            retry_limit_negative("review", -1),
            Box::new(|b: &mut GraphBody| b.nodes[2].phase.retry_limit = 0),
        ),
        (
            palette_phase_has_edges("build", into_palette.id),
            Box::new(|b: &mut GraphBody| b.nodes[1].phase.palette = false),
        ),
        (
            parts_off_divide("plan", Split::None),
            Box::new(|b: &mut GraphBody| b.nodes[0].parts.clear()),
        ),
        (
            forward_edges_form_a_cycle(&["plan", "build", "plan"], graph),
            Box::new(move |b: &mut GraphBody| b.edges.retain(|edge| edge.id != cycle_id)),
        ),
        (
            loop_edge_runs_forward(EdgeKind::Fails, "plan", "review", graph),
            Box::new(move |b: &mut GraphBody| b.edges.retain(|edge| edge.id != forward_fails_id)),
        ),
    ];
    for (sentence, mend) in steps {
        constraint_exactly(
            CASE,
            store.replace_graph(graph, revision, body.clone()).await,
            &sentence,
            "the next rule in order",
        );
        mend(&mut body);
    }

    body.nodes[1].phase.fan_out = 0;
    constraint_exactly(
        CASE,
        store.replace_graph(graph, revision, body.clone()).await,
        &fan_out_below_one("build", 0),
        "fan_out 0 on a kept node (0001's CHECK)",
    );
    body.nodes[1].phase.fan_out = 1;

    body.nodes[1].phase.token_budget = Some(-5);
    constraint_exactly(
        CASE,
        store.replace_graph(graph, revision, body.clone()).await,
        &phase_token_budget_refusal(-5).expect("a negative budget is refused"),
        "a token_budget below 1 on a kept node (set_setting's Phase rung refuses it)",
    );
    body.nodes[1].phase.token_budget = None;

    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: no refusal wrote anything or moved the revision"
    );
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, revision, body)
            .await
            .expect(CASE),
    );
    assert_eq!(
        answer.graph.revision,
        revision + 1,
        "{CASE}: the mended body was the last refusal"
    );
}

/// MOD-138 D9 (W1): `next` edges closing `plan → build → review` back to `plan` are a forward
/// cycle; nothing is written and the revision does not move.
pub(super) async fn replace_graph_refuses_a_forward_cycle<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_refuses_a_forward_cycle";
    let (graph, phases) = scratch_graph(CASE, store, "cyclic", &["plan", "build", "review"]).await;
    let before = body_now(CASE, store, graph).await;
    let (plan, build, review) = (phases[0].id, phases[1].id, phases[2].id);
    let mut written = before.clone();
    written.edges = vec![
        graph_edge(graph, plan, build, EdgeKind::Next),
        graph_edge(graph, build, review, EdgeKind::Next),
        graph_edge(graph, review, plan, EdgeKind::Next),
    ];
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written)
            .await,
        &forward_edges_form_a_cycle(&["plan", "build", "review", "plan"], graph),
        "a cycle of `next` edges",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: nothing written, the revision unchanged"
    );
}

/// MOD-138 D9 (W3): a `kind` edge `plan → review` with no forward path from `review` back to
/// `plan` runs forward; nothing is written.
pub(super) async fn refuse_a_forward_loop_edge<S: WriteStore>(
    case: &str,
    store: &S,
    kind: EdgeKind,
) {
    let (graph, phases) = scratch_graph(case, store, "forward", &["plan", "build", "review"]).await;
    let before = body_now(case, store, graph).await;
    let (plan, build, review) = (phases[0].id, phases[1].id, phases[2].id);
    let mut written = before.clone();
    written.edges = vec![
        graph_edge(graph, plan, build, EdgeKind::Next),
        graph_edge(graph, build, review, EdgeKind::Next),
        graph_edge(graph, plan, review, kind),
    ];
    constraint_exactly(
        case,
        store
            .replace_graph(graph, before.graph.revision, written)
            .await,
        &loop_edge_runs_forward(kind, "plan", "review", graph),
        "a loop edge that runs forward",
    );
    assert_eq!(
        body_now(case, store, graph).await,
        before,
        "{case}: nothing written, the revision unchanged"
    );
}

/// MOD-138 D9 (W3): a forward `changes_requested` edge.
pub(super) async fn replace_graph_refuses_a_forward_changes_requested<S: WriteStore>(store: &S) {
    Box::pin(refuse_a_forward_loop_edge(
        "replace_graph_refuses_a_forward_changes_requested",
        store,
        EdgeKind::ChangesRequested,
    ))
    .await;
}

/// MOD-138 D9 (W3): a forward `fails` edge.
pub(super) async fn replace_graph_refuses_a_forward_fails<S: WriteStore>(store: &S) {
    Box::pin(refuse_a_forward_loop_edge(
        "replace_graph_refuses_a_forward_fails",
        store,
        EdgeKind::Fails,
    ))
    .await;
}

/// MOD-138 M2 D4 (W4): an `if` edge whose predicate is outside the closed set is refused naming
/// the edge and the parse refusal; nothing is written. The same edge with a closed-set predicate
/// is applied and stored as given.
pub(super) async fn replace_graph_refuses_an_if_predicate_outside_the_closed_set<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "replace_graph_refuses_an_if_predicate_outside_the_closed_set";
    let (graph, phases) = scratch_graph(CASE, store, "guarded", &["plan", "build", "review"]).await;
    let before = body_now(CASE, store, graph).await;
    let mut written = before.clone();
    written.edges = seed::default_edges(&phases, EdgeId::new);
    let mut guarded = graph_edge(graph, phases[0].id, phases[2].id, EdgeKind::If);
    guarded.predicate = Some(EdgePredicate(json!({"verdict": "approve"})));
    written.edges.push(guarded);
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written.clone())
            .await,
        &if_predicate_outside_the_closed_set(
            "plan",
            "review",
            graph,
            &PredicateError::Unknown("verdict".to_owned()).to_string(),
        ),
        "an `if` predicate outside the closed set",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: nothing written, the revision unchanged"
    );

    let last = written.edges.len() - 1;
    written.edges[last].predicate = Some(EdgePredicate(
        json!({"any_changed_path_matches": ["docs/**"]}),
    ));
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written.clone())
            .await
            .expect(CASE),
    );
    assert!(
        answer.edges.contains(&written.edges[last]),
        "{CASE}: a closed-set predicate is stored as given"
    );
}

/// MOD-138 M3 D8 (W5, Q-3): a node with a back `asks_you` edge beside a forward one, and one with
/// two back ones, is refused at save naming the node; nothing is written. Left with its single
/// back edge, the body is applied and stored as given.
pub(super) async fn replace_graph_refuses_a_back_asks_you_beside_another_asks_you<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "replace_graph_refuses_a_back_asks_you_beside_another_asks_you";
    let (graph, phases) =
        scratch_graph(CASE, store, "asking", &["plan", "build", "review", "docs"]).await;
    let before = body_now(CASE, store, graph).await;
    let (plan, build, review, docs) = (phases[0].id, phases[1].id, phases[2].id, phases[3].id);
    let chain = vec![
        graph_edge(graph, plan, build, EdgeKind::Next),
        graph_edge(graph, build, review, EdgeKind::Next),
    ];
    let back = graph_edge(graph, review, plan, EdgeKind::AsksYou);
    for (other, shape) in [
        (
            graph_edge(graph, review, docs, EdgeKind::AsksYou),
            "forward plus back",
        ),
        (
            graph_edge(graph, review, build, EdgeKind::AsksYou),
            "back plus back",
        ),
    ] {
        let mut written = before.clone();
        written.edges.clone_from(&chain);
        written.edges.push(back.clone());
        written.edges.push(other);
        constraint_exactly(
            CASE,
            store
                .replace_graph(graph, before.graph.revision, written)
                .await,
            &back_asks_you_beside_another_asks_you("review", graph),
            shape,
        );
        assert_eq!(
            body_now(CASE, store, graph).await,
            before,
            "{CASE}: {shape}: nothing written, the revision unchanged"
        );
    }

    let mut written = before.clone();
    written.edges.clone_from(&chain);
    written.edges.push(back.clone());
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, written)
            .await
            .expect(CASE),
    );
    assert!(
        answer.edges.contains(&back),
        "{CASE}: a single back `asks_you` edge is stored as given"
    );
}

// ---- MOD-164: a run's capture step writes memory, and `finish_run` tallies its use (D4, D5) ---

/// The commit a capture write carries: the engine's, never the model's (MOD-164 D4).
pub(super) const CAPTURE_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// The model a capture step runs on, distinct from [`new_run_step`]'s `opus`, so the stamp is
/// seen to come from the step row.
pub(super) const CAPTURE_MODEL: &str = "light";

/// A fresh run of `HTUI_ANA_2` claimed by `owner` on the fixture box (with
/// [`leased_step`]'s ordinary step at 0), and its capture stage at `attempt` on
/// [`CAPTURE_POSITION`].
pub(super) async fn capture_step<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
) -> (RunId, StepId, StepId) {
    let (run, ordinary) = leased_step(case, store, owner, seam_clock()).await;
    let step = store.create_step(capture_row(run, 1)).await.expect(case).id;
    (run, ordinary, step)
}

/// The capture stage row of `run` at `attempt`, on the light model.
pub(super) fn capture_row(run: RunId, attempt: i32) -> NewRunStep {
    NewRunStep {
        attempt,
        model: Some(CAPTURE_MODEL.to_owned()),
        ..role_step(
            run,
            CAPTURE_POSITION,
            StepRole::Stage,
            None,
            Some(CAPTURE_KEY),
        )
    }
}

/// A capture write with a fresh id, citing `step`, carrying [`CAPTURE_COMMIT`].
pub(super) fn run_memory_new(case: &str, step: StepId, subject: &str, body: &str) -> NewRunMemory {
    let scrubber = memory_scrubber();
    NewRunMemory {
        id: MemoryEntryId::new(),
        kind: MemoryKind::Gotcha,
        subject: MemorySubject::new(subject, &scrubber).expect(case),
        body: MemoryBody::new(body, &scrubber).expect(case),
        evidence: MemoryEvidence {
            citations: vec![MemoryCitation {
                step_id: step,
                quote: "error: linker `cc` not found".to_owned(),
            }],
        },
        commit: Some(CAPTURE_COMMIT.to_owned()),
        pin: None,
        requirements: Vec::new(),
        carry_stamps: Vec::new(),
        supersedes: None,
    }
}

/// The entry a capture write created, or a panic naming the case.
pub(super) fn run_memory_created(case: &str, outcome: RunMemoryWrite) -> MemoryEntry {
    match outcome {
        RunMemoryWrite::Created(row) => row,
        other => panic!("{case}: expected Created, got {other:?}"),
    }
}

/// The provenance [`capture_step`]'s rows stamp on `run`'s entries.
pub(super) fn capture_provenance(run: RunId, step: StepId) -> Option<RunProvenance> {
    Some(RunProvenance {
        run_id: Some(run),
        step_id: Some(step),
        item_id: Some(ids::HTUI_ANA_2),
        agent_id: Some(ids::AGENT_CLAUDE),
        model: Some(CAPTURE_MODEL.to_owned()),
        commit: Some(CAPTURE_COMMIT.to_owned()),
    })
}

/// MOD-164 D4: with no live entry on its folded subject, a capture write creates a live `run`
/// entry stamped from the step's and the run's rows (run, step, item, agent, model; the run's
/// starter as author, its lease box on the revision), carrying the caller's commit and evidence,
/// at version 1 with revision 1 `created` and no usage yet.
pub(super) async fn run_memory_creates_a_run_entry_with_stamped_provenance<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "run_memory_creates_a_run_entry_with_stamped_provenance";
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;

    let new = run_memory_new(
        CASE,
        step,
        " Linker ",
        "Install a C toolchain before building.",
    );
    let (id, evidence) = (new.id, new.evidence.clone());
    let row = run_memory_created(
        CASE,
        store
            .write_run_memory(StepFence::Lease(a), step, new)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            row.id,
            row.project_id,
            row.kind,
            row.subject.as_str(),
            row.body.as_str(),
            row.state,
            row.version,
            row.superseded_by,
            row.created_by,
            row.source,
        ),
        (
            id,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "Linker",
            "Install a C toolchain before building.",
            MemoryState::Active,
            1,
            None,
            ids::USER,
            MemorySource::Run,
        ),
        "{CASE}: a live run entry at version 1 in the run's project, written by its starter"
    );
    assert_eq!(
        row.provenance,
        capture_provenance(run, step),
        "{CASE}: the provenance is the step's and the run's, the commit the caller's"
    );
    assert_eq!(row.evidence, Some(evidence), "{CASE}: the evidence is kept");
    assert_eq!(
        row.usage,
        MemoryUsage::default(),
        "{CASE}: no step has shown it yet"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![row.clone()],
        "{CASE}: the list reads the entry back as the write returned it"
    );
    assert_eq!(
        memory_history(CASE, store, id).await,
        vec![MemoryRevision {
            entry_id: id,
            version: 1,
            kind: MemoryKind::Gotcha,
            subject: "Linker".to_owned(),
            body: "Install a C toolchain before building.".to_owned(),
            state: MemoryState::Active,
            author_id: Some(ids::USER),
            box_id: Some(ids::BOX),
            reason: "created".to_owned(),
            created_at: row.created_at,
        }],
        "{CASE}: revision 1 is `created`, by the run's starter on its lease box"
    );
}

/// MOD-164 D4: a capture write whose subject folds to a live run entry's supersedes it as
/// `supersede_memory_entry` does: the old entry moves to `superseded` naming the new one, with a
/// `superseded` revision by the run's starter on its lease box; the new entry is live.
pub(super) async fn run_memory_supersedes_a_live_run_entry_on_the_folded_subject<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "run_memory_supersedes_a_live_run_entry_on_the_folded_subject";
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;

    let first = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_new(CASE, step, "Linker", "Install cc."),
            )
            .await
            .expect(CASE),
    );
    let second = run_memory_new(CASE, step, "  LINKER ", "Install a C toolchain first.");
    let second_id = second.id;
    let outcome = store
        .write_run_memory(StepFence::Lease(a), step, second)
        .await
        .expect(CASE);
    let RunMemoryWrite::Superseded { old, new } = outcome else {
        panic!("{CASE}: expected Superseded, got {outcome:?}");
    };
    assert_eq!(
        (
            old.id,
            old.state,
            old.superseded_by,
            old.version,
            old.source,
            old.subject.as_str(),
            old.body.as_str(),
        ),
        (
            first.id,
            MemoryState::Superseded,
            Some(second_id),
            2,
            MemorySource::Run,
            "Linker",
            "Install cc.",
        ),
        "{CASE}: the old entry is superseded by the new one, its text kept"
    );
    assert_eq!(
        old.provenance, first.provenance,
        "{CASE}: the old entry keeps its provenance"
    );
    assert_eq!(
        (
            new.id,
            new.state,
            new.version,
            new.source,
            new.subject.as_str(),
            new.body.as_str(),
        ),
        (
            second_id,
            MemoryState::Active,
            1,
            MemorySource::Run,
            "LINKER",
            "Install a C toolchain first.",
        ),
        "{CASE}: the new entry is live at version 1"
    );
    assert_eq!(
        new.provenance,
        capture_provenance(run, step),
        "{CASE}: the new entry is stamped from the rows"
    );
    let history = memory_history(CASE, store, first.id).await;
    assert_eq!(
        memory_history_view(&history),
        vec![
            (1, "created", MemoryState::Active, "Install cc."),
            (2, "superseded", MemoryState::Superseded, "Install cc."),
        ],
        "{CASE}: the old entry's history ends in a `superseded` revision"
    );
    assert_eq!(
        (history[1].author_id, history[1].box_id),
        (Some(ids::USER), Some(ids::BOX)),
        "{CASE}: the `superseded` revision is the run's starter's, on its lease box"
    );
    assert_eq!(
        memory_list(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(vec![MemoryState::Active, MemoryState::Suspect])
        )
        .await,
        vec![new],
        "{CASE}: one live entry holds the subject"
    );
}

/// MOD-164 D4: a run never replaces a person's entry. A capture write whose subject folds to a
/// live person entry's answers `PersonHolds` naming it, and writes nothing.
pub(super) async fn run_memory_never_replaces_a_person_entry<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_never_replaces_a_person_entry";
    let person = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Default branch",
        "The default branch is main.",
    )
    .await;
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;

    assert_eq!(
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_new(CASE, step, "default BRANCH", "The default branch is trunk."),
            )
            .await
            .expect(CASE),
        RunMemoryWrite::PersonHolds {
            existing: person.id
        },
        "{CASE}: the person's entry holds the subject"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![person.clone()],
        "{CASE}: no entry was written, and the person's is as it was"
    );
    assert_eq!(
        memory_history(CASE, store, person.id).await.len(),
        1,
        "{CASE}: the person's entry gained no revision"
    );
}

/// MOD-164 D4 (review M1), MOD-166 D3: a run entry a person amended is the person's. The amend
/// marks it `person_touched`, so a later capture write on its folded subject answers `PersonHolds`
/// naming it, writes nothing, and the person's text stays.
pub(super) async fn run_memory_keeps_a_run_entry_a_person_amended<S: WriteStore>(store: &S) {
    const CASE: &str = "run_memory_keeps_a_run_entry_a_person_amended";
    let a = Uuid::now_v7();
    let (run, _, step) = capture_step(CASE, store, a).await;

    let written = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_new(CASE, step, "Linker", "Install cc."),
            )
            .await
            .expect(CASE),
    );
    let amended = memory_updated(
        CASE,
        store
            .amend_memory_entry(
                written.id,
                1,
                memory_patch(CASE, None, Some("Install the mingw toolchain.")),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (amended.source, amended.version),
        (MemorySource::Run, 2),
        "{CASE}: the amend keeps the run's source and moves the version"
    );
    assert!(
        !written.freshness.person_touched && amended.freshness.person_touched,
        "{CASE}: the amend, a person's verb, marks the run's entry person-touched (D3)"
    );

    let retry = store.create_step(capture_row(run, 2)).await.expect(CASE).id;
    assert_eq!(
        store
            .write_run_memory(
                StepFence::Lease(a),
                retry,
                run_memory_new(CASE, retry, " LINKER", "Install cc again."),
            )
            .await
            .expect(CASE),
        RunMemoryWrite::PersonHolds {
            existing: written.id
        },
        "{CASE}: the amended entry holds the subject as a person's does"
    );
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_HTUI, None).await,
        vec![amended.clone()],
        "{CASE}: nothing was written, and the person's text is kept"
    );
    assert_eq!(
        memory_history(CASE, store, written.id).await.len(),
        2,
        "{CASE}: the amended entry gained no revision"
    );
}

/// MOD-166 D1-D3: a person's entry and a run's entry are written untrusted, untouched, unflagged,
/// unpinned, unstamped and with a zero baseline, and read back so. A person's amend of a person's
/// entry marks nothing (its baseline moves to the counters, still zero; review L5), and a retire
/// and a supersede leave the freshness as it was. Every revision those writers wrote names its
/// author.
pub(super) async fn memory_freshness_starts_empty<S: WriteStore>(store: &S) {
    const CASE: &str = "memory_freshness_starts_empty";
    let empty = MemoryFreshness::default();
    let a = Uuid::now_v7();
    let (_, _, step) = capture_step(CASE, store, a).await;

    let person = memory_create(CASE, store, ids::PROJECT_HTUI, "Fresh person", "Kept.").await;
    let run = run_memory_created(
        CASE,
        store
            .write_run_memory(
                StepFence::Lease(a),
                step,
                run_memory_new(CASE, step, "Fresh run", "Kept too."),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (&person.freshness, &run.freshness),
        (&empty, &empty),
        "{CASE}: both writers start an entry with an empty freshness"
    );
    let listed = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    assert!(
        listed.iter().all(|row| row.freshness == empty),
        "{CASE}: and the store reads it back empty: {listed:?}"
    );

    let amended = memory_updated(
        CASE,
        store
            .amend_memory_entry(person.id, 1, memory_patch(CASE, None, Some("Amended.")))
            .await
            .expect(CASE),
    );
    let retired = memory_updated(
        CASE,
        store
            .retire_memory_entry(run.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    let (old, new) = memory_superseded(
        CASE,
        store
            .supersede_memory_entry(
                amended.id,
                2,
                memory_new(CASE, MemoryKind::Fact, "Fresh person", "Replaced."),
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        [
            &amended.freshness,
            &retired.freshness,
            &old.freshness,
            &new.freshness
        ],
        [&empty, &empty, &empty, &empty],
        "{CASE}: a person's amend of their own entry, a retire and a supersede move no freshness"
    );
    let mut listed = memory_list(CASE, store, ids::PROJECT_HTUI, None).await;
    listed.sort_by_key(|row| row.id);
    let mut expected = vec![retired, old, new];
    expected.sort_by_key(|row| row.id);
    assert_eq!(listed, expected, "{CASE}: the store reads the heads back");

    for row in &expected {
        let history = memory_history(CASE, store, row.id).await;
        assert!(
            history.iter().all(|rev| rev.author_id.is_some()),
            "{CASE}: a person's or a run's revision names its author: {history:?}"
        );
    }
}

/// `trim_record` as the assembler writes it when the prompt showed `shown` (MOD-163 D17).
pub(super) fn trim_showing(shown: &[Value]) -> Value {
    json!({
        "v": 7,
        "sections": [],
        "memory": { "shown": shown, "total": 3 },
    })
}

/// One `trim_record.memory.shown[]` row of `entry`.
pub(super) fn shown_row(entry: MemoryEntryId) -> Value {
    json!({ "id": entry.to_string(), "version": 1 })
}

/// A step of `run` at `position` whose prompt record is `trim`, moved `pending -> running ->
/// to` (`None` leaves it pending).
pub(super) async fn shown_step<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
    run: RunId,
    position: i32,
    trim: Option<&Value>,
    to: Option<StepStatus>,
) -> StepId {
    let at = seam_clock();
    let step = store
        .create_step(new_run_step(run, position, 1, 0))
        .await
        .expect(case)
        .id;
    if let Some(trim) = trim {
        store
            .set_step_prompt(StepFence::Lease(owner), step, "sha256:shown", trim)
            .await
            .expect(case);
    }
    if let Some(to) = to {
        for (from, next) in [
            (StepStatus::Pending, StepStatus::Running),
            (StepStatus::Running, to),
        ] {
            assert!(
                store
                    .transition_step(step, from, next, at)
                    .await
                    .expect(case),
                "{case}: {from} -> {next} is a sanctioned move"
            );
        }
    }
    step
}

/// The usage of `id` as the list reads it.
pub(super) async fn usage_of<S: ReadStore>(
    case: &str,
    store: &S,
    id: MemoryEntryId,
) -> MemoryUsage {
    memory_list(case, store, ids::PROJECT_HTUI, None)
        .await
        .into_iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("{case}: {id} is listed"))
        .usage
}

/// MOD-164 D5: `finish_run` counts, for each step of the run whose prompt record lists an entry,
/// one showing, and one done or one failed by the step's status. The run's terminal move happens
/// once, so a second `finish_run` is refused and the counts stay. The entry's version and history
/// do not move, and neither does its `updated_at`: the prompt's memory section and the Settings
/// list walk entries newest first by `updated_at` (D6), so a tally that moved it would reorder
/// them on every run end.
pub(super) async fn finish_run_counts_memory_usage_once<S: WriteStore>(store: &S) {
    const CASE: &str = "finish_run_counts_memory_usage_once";
    let older = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Toolchain",
        "Pin the toolchain in rust-toolchain.toml.",
    )
    .await;
    let entry = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Linker",
        "Install a C toolchain before building.",
    )
    .await;
    let a = Uuid::now_v7();
    let (run, _) = leased_step(CASE, store, a, seam_clock()).await;
    let trim = trim_showing(&[shown_row(older.id), shown_row(entry.id)]);
    shown_step(CASE, store, a, run, 1, Some(&trim), Some(StepStatus::Done)).await;
    shown_step(
        CASE,
        store,
        a,
        run,
        2,
        Some(&trim),
        Some(StepStatus::Failed),
    )
    .await;
    assert_eq!(
        usage_of(CASE, store, entry.id).await,
        MemoryUsage::default(),
        "{CASE}: nothing is counted before the run ends"
    );
    let walk = |rows: Vec<MemoryEntry>| {
        rows.into_iter()
            .filter(|row| row.id == older.id || row.id == entry.id)
            .map(|row| (row.id, row.updated_at))
            .collect::<Vec<_>>()
    };
    let before = walk(memory_list(CASE, store, ids::PROJECT_HTUI, None).await);

    store
        .finish_run(run, RunStatus::Done, None, seam_clock())
        .await
        .expect(CASE);
    let tallied = MemoryUsage {
        shown: 2,
        done: 1,
        failed: 1,
    };
    assert_eq!(
        usage_of(CASE, store, entry.id).await,
        tallied,
        "{CASE}: two steps showed it, one done and one failed"
    );
    assert_eq!(
        walk(memory_list(CASE, store, ids::PROJECT_HTUI, None).await),
        before,
        "{CASE}: the tally moved no updated_at, so the newest-first order stands"
    );

    let again = store
        .finish_run(run, RunStatus::Failed, Some("again"), seam_clock())
        .await;
    assert!(
        matches!(again, Err(StoreError::Constraint(_))),
        "{CASE}: a finished run is not finished again, got {again:?}"
    );
    let row = memory_list(CASE, store, ids::PROJECT_HTUI, None)
        .await
        .into_iter()
        .find(|row| row.id == entry.id)
        .unwrap_or_else(|| panic!("{CASE}: the entry is listed"));
    assert_eq!(
        (row.usage, row.version, row.state),
        (tallied, 1, MemoryState::Active),
        "{CASE}: the refusal counted nothing, and the tally moved no version"
    );
    assert_eq!(
        memory_history(CASE, store, entry.id).await.len(),
        1,
        "{CASE}: the tally wrote no revision"
    );
}

/// MOD-164 D5: the tally takes only listed ids that still exist. An id with no row (a deleted
/// entry), a row id that is not a UUID, a step with no record or a record with no memory audit
/// count nothing and refuse nothing; an entry no step listed stays at zero; a listed entry on a
/// step that ended neither done nor failed counts as shown only; and a step that lists an entry
/// twice counts it once.
pub(super) async fn finish_run_skips_deleted_or_unlisted_entries<S: WriteStore>(store: &S) {
    const CASE: &str = "finish_run_skips_deleted_or_unlisted_entries";
    let shown = memory_create(CASE, store, ids::PROJECT_HTUI, "Shown", "Listed once.").await;
    let unlisted = memory_create(CASE, store, ids::PROJECT_HTUI, "Unlisted", "Never shown.").await;
    let a = Uuid::now_v7();
    let (run, _) = leased_step(CASE, store, a, seam_clock()).await;

    let listed = trim_showing(&[
        shown_row(MemoryEntryId::new()),
        json!({ "id": "not-a-uuid", "version": 1 }),
        shown_row(shown.id),
        shown_row(shown.id),
    ]);
    shown_step(
        CASE,
        store,
        a,
        run,
        1,
        Some(&listed),
        Some(StepStatus::Cancelled),
    )
    .await;
    shown_step(CASE, store, a, run, 2, None, Some(StepStatus::Done)).await;
    let bare = json!({ "v": 4, "sections": [] });
    shown_step(
        CASE,
        store,
        a,
        run,
        3,
        Some(&bare),
        Some(StepStatus::Failed),
    )
    .await;
    let odd = json!({ "memory": { "shown": "not a list", "total": 0 } });
    shown_step(CASE, store, a, run, 4, Some(&odd), Some(StepStatus::Done)).await;

    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        usage_of(CASE, store, shown.id).await,
        MemoryUsage {
            shown: 1,
            done: 0,
            failed: 0,
        },
        "{CASE}: one cancelled step showed it, once"
    );
    assert_eq!(
        usage_of(CASE, store, unlisted.id).await,
        MemoryUsage::default(),
        "{CASE}: an entry no step listed is not counted"
    );
}

/// Plan D8: a project delete takes its memory entries and their revisions, every state, counts
/// both in the reach it shows first, and leaves another project's entries alone.
pub(super) async fn project_delete_counts_memory<S: WriteStore>(store: &S) {
    const CASE: &str = "project_delete_counts_memory";

    let e1 = memory_create(CASE, store, ids::PROJECT_HTUI, "Entry one", "First.").await;
    memory_updated(
        CASE,
        store
            .amend_memory_entry(e1.id, 1, memory_patch(CASE, None, Some("First, amended.")))
            .await
            .expect(CASE),
    );
    let e2 = memory_create(CASE, store, ids::PROJECT_HTUI, "Entry two", "Second.").await;
    let e3 = memory_new(
        CASE,
        MemoryKind::Fact,
        "Entry three",
        "Third, replaces two.",
    );
    let e3_id = e3.id;
    memory_superseded(
        CASE,
        store
            .supersede_memory_entry(e2.id, 1, e3)
            .await
            .expect(CASE),
    );
    let agy = memory_create(
        CASE,
        store,
        ids::PROJECT_AGY,
        "Entry one",
        "Another project.",
    )
    .await;

    let reach = store
        .delete_reach(DeleteTarget::Project(ids::PROJECT_HTUI))
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: fixture project reach"));
    let report = store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        report, reach,
        "{CASE}: the counts shown before are the counts the delete took (PRD D13)"
    );
    assert_eq!(
        (report.memory_entries, report.memory_revisions),
        (3, 5),
        "{CASE}: three entries of every state, with 2 + 2 + 1 revisions"
    );

    assert_eq!(
        store
            .memory_entries(ids::PROJECT_HTUI, None)
            .await
            .expect(CASE),
        Some(Vec::new()),
        "{CASE}: the project's entries went with it"
    );
    for id in [e1.id, e2.id, e3_id] {
        assert_eq!(
            memory_history(CASE, store, id).await,
            Vec::new(),
            "{CASE}: the revisions of {id} went with it"
        );
    }
    assert_eq!(
        memory_list(CASE, store, ids::PROJECT_AGY, None).await,
        vec![agy.clone()],
        "{CASE}: another project's entry stays"
    );
    assert_eq!(
        memory_history(CASE, store, agy.id).await.len(),
        1,
        "{CASE}: and so does its revision"
    );
}
