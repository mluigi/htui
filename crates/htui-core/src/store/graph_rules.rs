//! MOD-137's pure graph rules (blueprint §T3.2): the store checks both `MemStore` and `PgStore`
//! decide before any write, so they refuse the same input with the same sentence (F6). The seed of
//! MOD-138's shared graph validator.

use std::collections::{HashMap, HashSet};

use crate::model::{
    AgentId, EdgeId, EdgeKind, EdgePredicate, GraphBody, GraphScope, IfPredicate, PersonaId,
    PhaseId, ProjectId, Split, StepGraphEdge, StepGraphId, StepGraphPhase, WorkspaceId,
};
use crate::seed::{default_edge_plan, default_edges};
use crate::store::traits::{
    already_exists, back_asks_you_beside_another_asks_you, deadline_below_one,
    divide_columns_off_divide, edge_endpoint_outside_graph, edge_is_taken,
    edge_loop_limit_negative, edge_loops_to_itself, edge_needs_loop_limit, edge_predicate_mismatch,
    fan_out_below_one, forward_edges_form_a_cycle, if_predicate_outside_the_closed_set,
    judge_model_without_agent, loop_edge_runs_forward, max_parts_below_one,
    palette_phase_has_edges, parts_off_divide, phase_name_is_taken, phase_name_refusal,
    phase_part_key_is_taken, phase_position_is_taken, phase_token_budget_refusal,
    retry_limit_negative, row_names_another_graph, row_names_another_phase, split_fan_out_mismatch,
    subgraph_half_set, subgraph_names_its_own_graph, subgraph_with_split,
};

/// D7's node CHECKs on one row: `ck_phase_split_fan_out`, then `ck_phase_divide_columns`, then
/// `ck_phase_max_parts`; then 0001's column CHECKs `fan_out >= 1` and `retry_limit >= 0`, so
/// `MemStore` never stores a row Postgres refuses (`Split::None` with `fan_out 0` passes
/// `ck_phase_split_fan_out`); then a `token_budget` below 1, which no CHECK refuses but
/// `set_setting`'s `Phase` rung does ([`phase_token_budget_refusal`], review R1 B-L2); then 0003's
/// `ck_phase_judge_model` (a `judge_model` with no `judge_agent_id`) and its
/// `deadline_seconds > 0` CHECK (MOD-141 M2 D2); then 0052's `ck_phase_subgraph_pair`,
/// `ck_phase_subgraph_split` and `ck_phase_subgraph_not_self` (MOD-143 S6). `None` when the row
/// passes. `create_phase` and `replace_graph` call it.
#[must_use]
pub fn phase_row_refusal(phase: &StepGraphPhase) -> Option<String> {
    if (phase.split == Split::Compete) != (phase.fan_out > 1) {
        return Some(split_fan_out_mismatch(
            &phase.name,
            phase.split,
            phase.fan_out,
        ));
    }
    let divide_columns = phase.planner_persona_id.is_some()
        || phase.planner_agent_id.is_some()
        || phase.planner_model.is_some()
        || phase.integrate_persona_id.is_some()
        || phase.integrate_agent_id.is_some()
        || phase.integrate_model.is_some()
        || phase.max_parts.is_some();
    if phase.split != Split::Divide && divide_columns {
        return Some(divide_columns_off_divide(&phase.name, phase.split));
    }
    if let Some(max_parts) = phase.max_parts.filter(|max_parts| *max_parts < 1) {
        return Some(max_parts_below_one(&phase.name, max_parts));
    }
    if phase.fan_out < 1 {
        return Some(fan_out_below_one(&phase.name, phase.fan_out));
    }
    if phase.retry_limit < 0 {
        return Some(retry_limit_negative(&phase.name, phase.retry_limit));
    }
    if let Some(refusal) = phase.token_budget.and_then(phase_token_budget_refusal) {
        return Some(refusal);
    }
    if phase.judge_model.is_some() && phase.judge_agent_id.is_none() {
        return Some(judge_model_without_agent(&phase.name));
    }
    if let Some(seconds) = phase.deadline_seconds.filter(|seconds| *seconds < 1) {
        return Some(deadline_below_one(&phase.name, seconds));
    }
    subgraph_row_refusal(phase)
}

/// MOD-143 S6: 0052's three subgraph CHECKs on one row, in their order.
fn subgraph_row_refusal(phase: &StepGraphPhase) -> Option<String> {
    if phase.subgraph_graph_id.is_some() != phase.subgraph_source.is_some() {
        return Some(subgraph_half_set(&phase.name));
    }
    let graph = phase.subgraph_graph_id?;
    if phase.split != Split::None || phase.palette {
        return Some(subgraph_with_split(&phase.name, phase.split));
    }
    (graph == phase.graph_id).then(|| subgraph_names_its_own_graph(&phase.name))
}

/// The predicate an edge carries, a JSON `null` read as none (review R1 B-L1): serde reads
/// `Some(EdgePredicate(Value::Null))` back as `None`, so the topology rule judges an edge by this
/// and both stores write this, never `jsonb 'null'`.
#[must_use]
pub fn edge_predicate(edge: &StepGraphEdge) -> Option<&EdgePredicate> {
    edge.predicate
        .as_ref()
        .filter(|predicate| !predicate.0.is_null())
}

/// D10 step 3 (blueprint §T3.2): the body's own shape, before any store row is read. The first
/// failure, in this order:
///
/// - a. `body.graph.id` is not `graph` ([`row_names_another_graph`] `"step_graph.id"`);
/// - b. per node in body order, its `graph_id` (`"step_graph_phase.graph_id"`), then each of its
///   candidates and parts naming another phase ([`row_names_another_phase`] `"phase_agent"` /
///   `"phase_part"`); then each edge's `graph_id` (`"step_graph_edge.graph_id"`);
/// - c. per node, a name [`phase_name_refusal`] refuses (a reserved template name, or the `:plan`
///   suffix, MOD-139 D6);
/// - d. per node, an id, then a position, then a name an earlier node already holds
///   ([`already_exists`] `"step_graph_phase"`, [`phase_position_is_taken`],
///   [`phase_name_is_taken`]);
/// - e. per node, a candidate position, then a part position, then a part key taken by an
///   earlier row of the node ([`already_exists`] `"phase_agent"` / `"phase_part"`
///   `"({phase}, {position})"`, [`phase_part_key_is_taken`]);
/// - f. an edge id an earlier edge holds ([`already_exists`] `"step_graph_edge"`).
#[must_use]
pub fn graph_body_shape_refusal(graph: StepGraphId, body: &GraphBody) -> Option<String> {
    if body.graph.id != graph {
        return Some(row_names_another_graph(
            "step_graph.id",
            body.graph.id,
            graph,
        ));
    }
    for node in &body.nodes {
        let phase = &node.phase;
        if phase.graph_id != graph {
            return Some(row_names_another_graph(
                "step_graph_phase.graph_id",
                phase.graph_id,
                graph,
            ));
        }
        if let Some(row) = node.agents.iter().find(|row| row.phase_id != phase.id) {
            return Some(row_names_another_phase(
                "phase_agent",
                row.phase_id,
                phase.id,
            ));
        }
        if let Some(row) = node.parts.iter().find(|row| row.phase_id != phase.id) {
            return Some(row_names_another_phase(
                "phase_part",
                row.phase_id,
                phase.id,
            ));
        }
    }
    if let Some(edge) = body.edges.iter().find(|edge| edge.graph_id != graph) {
        return Some(row_names_another_graph(
            "step_graph_edge.graph_id",
            edge.graph_id,
            graph,
        ));
    }
    if let Some(refusal) = body
        .nodes
        .iter()
        .find_map(|node| phase_name_refusal(&node.phase.name))
    {
        return Some(refusal);
    }
    let (mut ids, mut positions, mut names) = (HashSet::new(), HashSet::new(), HashSet::new());
    for node in &body.nodes {
        let phase = &node.phase;
        if !ids.insert(phase.id) {
            return Some(already_exists("step_graph_phase", phase.id));
        }
        if !positions.insert(phase.position) {
            return Some(phase_position_is_taken(phase.position, graph));
        }
        if !names.insert(phase.name.as_str()) {
            return Some(phase_name_is_taken(&phase.name, graph));
        }
    }
    for node in &body.nodes {
        let phase = node.phase.id;
        let mut slots = HashSet::new();
        if let Some(row) = node.agents.iter().find(|row| !slots.insert(row.position)) {
            return Some(already_exists(
                "phase_agent",
                format!("({phase}, {})", row.position),
            ));
        }
        let mut slots = HashSet::new();
        if let Some(row) = node.parts.iter().find(|row| !slots.insert(row.position)) {
            return Some(already_exists(
                "phase_part",
                format!("({phase}, {})", row.position),
            ));
        }
        let mut keys = HashSet::new();
        if let Some(row) = node.parts.iter().find(|row| !keys.insert(row.key.as_str())) {
            return Some(phase_part_key_is_taken(&row.key, phase));
        }
    }
    let mut edges = HashSet::new();
    body.edges
        .iter()
        .find(|edge| !edges.insert(edge.id))
        .map(|edge| already_exists("step_graph_edge", edge.id))
}

/// D10 step 7 (blueprint §T3.2): the body's topology and node CHECKs, once every row it names
/// is known to exist. The first failure, in this order:
///
/// - a. per edge, `from`, then `to`, not a node of the body ([`edge_endpoint_outside_graph`]
///   `"from_phase_id"` / `"to_phase_id"`);
/// - b. per edge: [`edge_loops_to_itself`], [`edge_predicate_mismatch`] (a JSON `null`
///   predicate is none, [`edge_predicate`]),
///   [`edge_loop_limit_negative`], [`edge_needs_loop_limit`];
/// - c. an edge whose `(from, to, kind)` an earlier edge holds ([`edge_is_taken`]);
/// - d. per node, [`phase_row_refusal`];
/// - e. per edge, an endpoint (`from` first) on a `palette` node ([`palette_phase_has_edges`]);
/// - f. per node, parts on a node whose split is not `divide` ([`parts_off_divide`]).
#[must_use]
pub fn graph_body_topology_refusal(graph: StepGraphId, body: &GraphBody) -> Option<String> {
    let node = |id| body.nodes.iter().find(|node| node.phase.id == id);
    for edge in &body.edges {
        for (column, end) in [("from_phase_id", edge.from), ("to_phase_id", edge.to)] {
            if node(end).is_none() {
                return Some(edge_endpoint_outside_graph(column, end, graph));
            }
        }
    }
    for edge in &body.edges {
        if edge.from == edge.to {
            return Some(edge_loops_to_itself(edge.id));
        }
        if edge_predicate(edge).is_some() != edge.kind.takes_predicate() {
            return Some(edge_predicate_mismatch(edge.id, edge.kind));
        }
        match edge.loop_limit {
            Some(limit) if limit < 0 => return Some(edge_loop_limit_negative(edge.id, limit)),
            None if edge.kind.needs_loop_limit() => {
                return Some(edge_needs_loop_limit(edge.id, edge.kind));
            }
            _ => {}
        }
    }
    let mut triples = HashSet::new();
    if let Some(edge) = body
        .edges
        .iter()
        .find(|edge| !triples.insert((edge.from, edge.to, edge.kind)))
    {
        return Some(edge_is_taken(edge.from, edge.to, edge.kind, graph));
    }
    if let Some(refusal) = body
        .nodes
        .iter()
        .find_map(|node| phase_row_refusal(&node.phase))
    {
        return Some(refusal);
    }
    for edge in &body.edges {
        for end in [edge.from, edge.to] {
            if let Some(palette) = node(end).filter(|node| node.phase.palette) {
                return Some(palette_phase_has_edges(&palette.phase.name, edge.id));
            }
        }
    }
    body.nodes
        .iter()
        .find(|node| !node.parts.is_empty() && node.phase.split != Split::Divide)
        .map(|node| parts_off_divide(&node.phase.name, node.phase.split))
}

/// D10 step 6's walk, personas first: per node in body order, `persona_id`,
/// `planner_persona_id`, `integrate_persona_id`, then its parts' `persona_id`, each as the
/// `(column, id)` [`references_no_row`](crate::store::references_no_row) words against
/// `"persona"`.
#[must_use]
pub fn body_persona_refs(body: &GraphBody) -> Vec<(&'static str, PersonaId)> {
    let mut refs = Vec::new();
    for node in &body.nodes {
        let phase = &node.phase;
        refs.extend(
            [
                ("step_graph_phase.persona_id", phase.persona_id),
                (
                    "step_graph_phase.planner_persona_id",
                    phase.planner_persona_id,
                ),
                (
                    "step_graph_phase.integrate_persona_id",
                    phase.integrate_persona_id,
                ),
            ]
            .into_iter()
            .filter_map(|(column, id)| id.map(|id| (column, id))),
        );
        refs.extend(
            node.parts
                .iter()
                .filter_map(|part| part.persona_id.map(|id| ("phase_part.persona_id", id))),
        );
    }
    refs
}

/// D10 step 6's walk after the personas: per node in body order, `planner_agent_id`,
/// `integrate_agent_id`, `judge_agent_id` (MOD-141 M2 D2), its candidates' `agent_id`, then its
/// parts' `agent_id`, each as the
/// `(column, id)` [`references_no_row`](crate::store::references_no_row) words against
/// `"agent"`.
#[must_use]
pub fn body_agent_refs(body: &GraphBody) -> Vec<(&'static str, AgentId)> {
    let mut refs = Vec::new();
    for node in &body.nodes {
        let phase = &node.phase;
        refs.extend(
            [
                ("step_graph_phase.planner_agent_id", phase.planner_agent_id),
                (
                    "step_graph_phase.integrate_agent_id",
                    phase.integrate_agent_id,
                ),
                ("step_graph_phase.judge_agent_id", phase.judge_agent_id),
            ]
            .into_iter()
            .filter_map(|(column, id)| id.map(|id| (column, id))),
        );
        refs.extend(
            node.agents
                .iter()
                .map(|row| ("phase_agent.agent_id", row.agent_id)),
        );
        refs.extend(
            node.parts
                .iter()
                .filter_map(|part| part.agent_id.map(|id| ("phase_part.agent_id", id))),
        );
    }
    refs
}

/// MOD-143 S6: per node in body order, its `subgraph_graph_id`, as the `(column, id)`
/// [`references_no_row`](crate::store::references_no_row) words against `"step_graph"`.
#[must_use]
pub fn graph_body_graph_refs(body: &GraphBody) -> Vec<(&'static str, StepGraphId)> {
    body.nodes
        .iter()
        .filter_map(|node| {
            node.phase
                .subgraph_graph_id
                .map(|id| ("step_graph_phase.subgraph_graph_id", id))
        })
        .collect()
}

// ---- MOD-138 D9: the walk validator (blueprint §1.4) ----

/// One node the walk validator sees (MOD-138 D9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkNode<'a> {
    /// The phase name, or the snapshot node key; the refusals name it.
    pub name: &'a str,
    /// A palette node is not counted (D9).
    pub palette: bool,
}

/// One edge the walk validator sees, by index into the node slice (MOD-138 D9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkEdge {
    /// Index of the source node.
    pub from: usize,
    /// Index of the target node.
    pub to: usize,
    /// The edge kind; it decides forward or back.
    pub kind: EdgeKind,
}

/// MOD-138 D9: the first refusal, in this order, else `None`:
///
/// - W1/W2: let N = the `next` and `if` edges. An `asks_you` edge is a **back** edge iff its
///   target reaches its source over N (blueprint F18), else forward. The forward edges (N plus
///   the forward `asks_you`) must be acyclic: [`forward_edges_form_a_cycle`] naming the cycle
///   (a depth-first walk from nodes in slice order, edges in slice order; the path from the
///   re-entered node round to it again).
/// - W3: per edge in slice order, a `changes_requested` or `fails` edge must be a back edge: its
///   target reaches its source over the forward edges, else [`loop_edge_runs_forward`].
/// - W5 (MOD-138 M3 D8, Q-3): per node in slice order, two or more outgoing `asks_you` edges with
///   at least one of them back, [`back_asks_you_beside_another_asks_you`]. It sits here rather
///   than in [`graph_body_walk_refusal`] so resolve's post-expansion check, which calls this
///   directly, refuses it too; it therefore fires before the wrapper's W4.
///
/// "Every cycle is closed by a `changes_requested`, `fails` or `asks_you` edge" is a
/// consequence: with the forward edges acyclic, every cycle holds a non-forward edge, and the
/// non-forward edges are exactly those kinds. Palette nodes, and every edge touching one, are
/// left out of the walk. MOD-137's rule (e) already refuses any edge on a palette node, so that is
/// a no-op kept for M2's reachability. An edge naming an index outside `nodes` is skipped.
#[must_use]
pub fn walk_refusal(
    graph: StepGraphId,
    nodes: &[WalkNode<'_>],
    edges: &[WalkEdge],
) -> Option<String> {
    let counted = |end: usize| nodes.get(end).is_some_and(|node| !node.palette);
    let mask = forward_mask(nodes, edges);
    let forward = adjacency(
        nodes.len(),
        edges
            .iter()
            .zip(&mask)
            .filter_map(|(edge, &forward)| forward.then_some(edge)),
    );
    if let Some(cycle) = first_cycle(&forward) {
        let path: Vec<&str> = cycle.into_iter().map(|index| nodes[index].name).collect();
        return Some(forward_edges_form_a_cycle(&path, graph));
    }
    edges
        .iter()
        .filter(|edge| counted(edge.from) && counted(edge.to))
        .filter(|edge| matches!(edge.kind, EdgeKind::ChangesRequested | EdgeKind::Fails))
        .find(|edge| !reaches(&forward, edge.to, edge.from))
        .map(|edge| {
            loop_edge_runs_forward(edge.kind, nodes[edge.from].name, nodes[edge.to].name, graph)
        })
        .or_else(|| mixed_asks_you_refusal(graph, nodes, edges, &mask))
}

/// MOD-138 M3 D8 (W5), after W1 to W3: the first counted node in slice order with two or more
/// outgoing `asks_you` edges, at least one of them back by `mask` ([`forward_mask`]). One answer
/// cannot take both: the back edge loops and retires the node, so the other is never taken. An
/// edge on a palette node, or naming an index outside `nodes`, is not counted.
fn mixed_asks_you_refusal(
    graph: StepGraphId,
    nodes: &[WalkNode<'_>],
    edges: &[WalkEdge],
    mask: &[bool],
) -> Option<String> {
    let counted = |end: usize| nodes.get(end).is_some_and(|node| !node.palette);
    (0..nodes.len())
        .filter(|&node| counted(node))
        .find(|&node| {
            let (asks, back) = edges
                .iter()
                .zip(mask)
                .filter(|(edge, _)| {
                    edge.from == node && edge.kind == EdgeKind::AsksYou && counted(edge.to)
                })
                .fold((0_usize, false), |(asks, back), (_, &forward)| {
                    (asks + 1, back || !forward)
                });
            asks >= 2 && back
        })
        .map(|node| back_asks_you_beside_another_asks_you(nodes[node].name, graph))
}

/// MOD-138 M2 D2: per edge, whether it is forward: `next`, `if`, and an `asks_you` whose target
/// does not reach its source over `next`/`if` (W2, F18 of M1). An edge on a palette node, or
/// naming an index outside `nodes`, is `false`. [`walk_refusal`] is written over it, so the
/// validator and the walker cannot disagree.
#[must_use]
pub fn forward_mask(nodes: &[WalkNode<'_>], edges: &[WalkEdge]) -> Vec<bool> {
    let counted = |edge: &WalkEdge| {
        [edge.from, edge.to]
            .iter()
            .all(|&end| nodes.get(end).is_some_and(|node| !node.palette))
    };
    let guided = adjacency(
        nodes.len(),
        edges
            .iter()
            .filter(|edge| counted(edge) && matches!(edge.kind, EdgeKind::Next | EdgeKind::If)),
    );
    edges
        .iter()
        .map(|edge| {
            counted(edge)
                && match edge.kind {
                    EdgeKind::Next | EdgeKind::If => true,
                    EdgeKind::AsksYou => !reaches(&guided, edge.to, edge.from),
                    EdgeKind::ChangesRequested | EdgeKind::Fails => false,
                }
        })
        .collect()
}

/// Successor lists over `len` nodes, each in edge slice order.
fn adjacency<'e>(len: usize, edges: impl Iterator<Item = &'e WalkEdge>) -> Vec<Vec<usize>> {
    let mut next = vec![Vec::new(); len];
    for edge in edges {
        next[edge.from].push(edge.to);
    }
    next
}

/// Whether `to` is reachable from `from` (itself included) over `next`.
fn reaches(next: &[Vec<usize>], from: usize, to: usize) -> bool {
    let mut seen = vec![false; next.len()];
    let mut queue = vec![from];
    seen[from] = true;
    while let Some(at) = queue.pop() {
        if at == to {
            return true;
        }
        for &successor in &next[at] {
            if !seen[successor] {
                seen[successor] = true;
                queue.push(successor);
            }
        }
    }
    false
}

/// The first cycle a depth-first walk meets, roots in node order and successors in list order:
/// the path from the re-entered node round to it again (its first index repeated last).
/// Iterative, so a long chain cannot exhaust the stack.
fn first_cycle(next: &[Vec<usize>]) -> Option<Vec<usize>> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Unseen,
        OnPath,
        Done,
    }
    let mut mark = vec![Mark::Unseen; next.len()];
    for root in 0..next.len() {
        if mark[root] != Mark::Unseen {
            continue;
        }
        mark[root] = Mark::OnPath;
        let mut path: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&mut (at, ref mut child)) = path.last_mut() {
            let Some(&successor) = next[at].get(*child) else {
                mark[at] = Mark::Done;
                path.pop();
                continue;
            };
            *child += 1;
            match mark[successor] {
                Mark::OnPath => {
                    let start = path
                        .iter()
                        .position(|&(node, _)| node == successor)
                        .unwrap_or_default();
                    let mut cycle: Vec<usize> =
                        path[start..].iter().map(|&(node, _)| node).collect();
                    cycle.push(successor);
                    return Some(cycle);
                }
                Mark::Unseen => {
                    mark[successor] = Mark::OnPath;
                    path.push((successor, 0));
                }
                Mark::Done => {}
            }
        }
    }
    None
}

/// MOD-138 D9 over a body: nodes in body order, edges in body order, by phase name; an edge
/// naming a phase the body lacks is skipped (rule (a) of [`graph_body_topology_refusal`] refuses
/// it first); W5 (MOD-138 M3 D8) is part of that walk. Then MOD-138 M2's W4: an `if` predicate
/// outside the closed set. Both stores' `replace_graph` call it straight after the topology
/// rules, resolve reads a live graph through it, and `htui_orch::graph::override_graph`
/// pre-checks a clone with it.
#[must_use]
pub fn graph_body_walk_refusal(graph: StepGraphId, body: &GraphBody) -> Option<String> {
    let index: HashMap<PhaseId, usize> = body
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.phase.id, index))
        .collect();
    let nodes: Vec<WalkNode<'_>> = body
        .nodes
        .iter()
        .map(|node| WalkNode {
            name: &node.phase.name,
            palette: node.phase.palette,
        })
        .collect();
    let edges: Vec<WalkEdge> = body
        .edges
        .iter()
        .filter_map(|edge| {
            Some(WalkEdge {
                from: *index.get(&edge.from)?,
                to: *index.get(&edge.to)?,
                kind: edge.kind,
            })
        })
        .collect();
    walk_refusal(graph, &nodes, &edges).or_else(|| if_predicate_refusal(graph, body))
}

/// MOD-138 M2 D4 (W4), after W1 to W3: per body edge in order, an `if` edge whose predicate
/// (a JSON `null` read as none, [`edge_predicate`]; rule (b) refuses a missing one first) is
/// outside the closed set, [`if_predicate_outside_the_closed_set`] with the parse refusal. An edge
/// naming a phase the body lacks is skipped, as the walk skips it.
fn if_predicate_refusal(graph: StepGraphId, body: &GraphBody) -> Option<String> {
    let name = |id: PhaseId| {
        body.nodes
            .iter()
            .find(|node| node.phase.id == id)
            .map(|node| node.phase.name.as_str())
    };
    body.edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::If)
        .find_map(|edge| {
            let predicate = edge_predicate(edge)?;
            let (from, to) = (name(edge.from)?, name(edge.to)?);
            IfPredicate::parse(&predicate.0).err().map(|reason| {
                if_predicate_outside_the_closed_set(from, to, graph, &reason.to_string())
            })
        })
}

// ---- MOD-138 D7: the default-edge rule (blueprint §1.5) ----

/// MOD-138 D7: after a per-row write, the edges the graph must now hold. Its callers are both
/// stores' `create_phase`, `update_phase` and `delete_phase`, inside the same write.
///
/// `Some(edges)` exactly when the graph was default-edged before the write (`before_edges` equal
/// [`default_edges`] of `before_phases` as a multiset of `(from, to, kind, loop_limit, predicate
/// is none)`) **and** `default_edges(after_phases)` differs from `before_edges` by that shape. The
/// new edges are minted by `mint` in `default_edges` order. `None`: authored edges (left alone; a
/// new phase is an unlinked root, which D9 accepts), or nothing moved (blueprint F12). A cascade
/// (`delete_phase`) needs no special case: an edge on the deleted phase is in `before_edges` but
/// cannot be in `default_edges(after)`, so the shapes differ. Palette phases are left out of both
/// sides (`linear`): a palette node has no edges, so creating or deleting one moves nothing.
///
/// `after_phases` is computed purely from `before_phases` plus the writer's own result (the
/// inserted row, the returned updated row, or `before` minus the deleted id), never re-read.
#[must_use]
pub fn default_edges_follow(
    before_phases: &[StepGraphPhase],
    before_edges: &[StepGraphEdge],
    after_phases: &[StepGraphPhase],
    mint: impl FnMut() -> EdgeId,
) -> Option<Vec<StepGraphEdge>> {
    let stored = edge_shapes(before_edges.iter().map(|edge| {
        (
            edge.from,
            edge.to,
            edge.kind,
            edge.loop_limit,
            edge_predicate(edge).is_none(),
        )
    }));
    let (before_phases, after_phases) = (linear(before_phases), linear(after_phases));
    if stored != default_shapes(&before_phases) || stored == default_shapes(&after_phases) {
        return None;
    }
    Some(default_edges(&after_phases, mint))
}

/// The phases [`default_edges_follow`]' rule reads: every one but the palette nodes. A palette
/// node has no edges (MOD-137 rule e, [`palette_phase_has_edges`]), so the default chain runs past
/// it and no `changes_requested` loop names it; `seed::default_edges` over the full list would
/// link it, and `replace_graph` would then refuse the graph's own read-back body.
fn linear(phases: &[StepGraphPhase]) -> Vec<StepGraphPhase> {
    phases
        .iter()
        .filter(|phase| !phase.palette)
        .cloned()
        .collect()
}

/// D7's edge shape: `(from, to, kind, loop_limit, predicate is none)`.
type EdgeShape = (PhaseId, PhaseId, EdgeKind, Option<i32>, bool);

/// A multiset of edge shapes, as counts.
fn edge_shapes(shapes: impl Iterator<Item = EdgeShape>) -> HashMap<EdgeShape, usize> {
    let mut counts = HashMap::new();
    for shape in shapes {
        *counts.entry(shape).or_insert(0) += 1;
    }
    counts
}

/// [`default_edges`]' shapes over `phases`, without minting ids.
fn default_shapes(phases: &[StepGraphPhase]) -> HashMap<EdgeShape, usize> {
    let projection: Vec<(i32, &str, i32)> = phases
        .iter()
        .map(|phase| (phase.position, phase.name.as_str(), phase.retry_limit))
        .collect();
    edge_shapes(default_edge_plan(&projection).into_iter().map(|edge| {
        (
            phases[edge.from].id,
            phases[edge.to].id,
            edge.kind,
            edge.loop_limit,
            true,
        )
    }))
}

// ---- MOD-138 D12: who may name a graph (blueprint §T6.1) ----

/// MOD-138 D12 (MOD-137 D4): may a kind or item of `project` name a graph of `scope`? Its
/// project's (an override included: the item check refuses overrides itself), a workspace's that
/// holds `project` (`workspaces` = the `workspace_id`s of its `workspace_project` rows), or the
/// library's.
///
/// The rule is checked when a kind or item is **written**, never re-checked behind it: removing
/// a project from a workspace (`remove_workspace_project`) is not refused, and a kind already on
/// that workspace's graph keeps it and still resolves. Its next edit that leaves the graph alone
/// still lands (A7: an update checks the graph only when it changes it); an edit that changes the
/// graph must name a usable one. Deleting the workspace is what is refused while a kind or item
/// holds one of its graphs (blueprint A3).
#[must_use]
pub fn graph_usable_by(scope: GraphScope, project: ProjectId, workspaces: &[WorkspaceId]) -> bool {
    match scope {
        GraphScope::Project(owner) => owner == project,
        GraphScope::Workspace(owner) => workspaces.contains(&owner),
        GraphScope::Library => true,
    }
}

/// MOD-143 S6: whether a subgraph node of a graph scoped `parent` may name a graph scoped
/// `child`. A project graph reaches what [`graph_usable_by`] allows its project (`workspaces`,
/// that project's workspaces; unread otherwise); a workspace graph reaches its own workspace's
/// graphs and the library; a library graph reaches the library.
#[must_use]
pub fn subgraph_scope_reaches(
    parent: GraphScope,
    child: GraphScope,
    workspaces: &[WorkspaceId],
) -> bool {
    match parent {
        GraphScope::Project(project) => graph_usable_by(child, project, workspaces),
        GraphScope::Workspace(owner) => {
            matches!(child, GraphScope::Library) || child == GraphScope::Workspace(owner)
        }
        GraphScope::Library => matches!(child, GraphScope::Library),
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::{
        WalkEdge, WalkNode, body_agent_refs, body_persona_refs, default_edges_follow,
        edge_predicate, forward_mask, graph_body_graph_refs, graph_body_shape_refusal,
        graph_body_topology_refusal, graph_body_walk_refusal, graph_usable_by, phase_row_refusal,
        walk_refusal,
    };
    use crate::model::{
        AgentId, CommandQueue, EdgeId, EdgeKind, EdgePredicate, Gate, GraphBody, GraphScope,
        NodeBody, PersonaId, PhaseAgent, PhaseId, PhasePart, PredicateError, ProjectId, Split,
        StepGraph, StepGraphEdge, StepGraphId, StepGraphPhase, WorkspaceId,
    };
    use crate::seed::{self, default_edges};
    use crate::store::traits::{
        already_exists, divide_columns_off_divide, edge_endpoint_outside_graph, edge_is_taken,
        edge_loop_limit_negative, edge_loops_to_itself, edge_needs_loop_limit,
        edge_predicate_mismatch, palette_phase_has_edges, parts_off_divide, phase_name_is_taken,
        phase_part_key_is_taken, phase_position_is_taken, reserved_phase_name,
        row_names_another_graph, row_names_another_phase, split_fan_out_mismatch,
    };
    use crate::store::traits::{
        back_asks_you_beside_another_asks_you, deadline_below_one, fan_out_below_one,
        forward_edges_form_a_cycle, if_predicate_outside_the_closed_set, judge_model_without_agent,
        loop_edge_runs_forward, phase_token_budget_refusal, plan_suffix_phase_name,
        retry_limit_negative,
    };

    fn phase(split: Split, fan_out: i32) -> StepGraphPhase {
        StepGraphPhase {
            id: PhaseId::new(),
            graph_id: StepGraphId::new(),
            position: 0,
            name: "implement".to_owned(),
            fan_out,
            gate: Gate::Never,
            gate_hard: false,
            retry_limit: 0,
            input_kinds: Vec::new(),
            output_kind: "diff".to_owned(),
            isolation: None,
            command_queue: CommandQueue::Off,
            verify_command: None,
            template_name: "implement".to_owned(),
            template_version: None,
            token_budget: None,
            persona_id: None,
            split,
            palette: false,
            plan_scope: None,
            planner_persona_id: None,
            planner_agent_id: None,
            planner_model: None,
            integrate_persona_id: None,
            integrate_agent_id: None,
            integrate_model: None,
            max_parts: None,
            deadline_seconds: None,
            judge_agent_id: None,
            judge_model: None,
            subgraph_graph_id: None,
            subgraph_source: None,
            updated_at: Utc::now(),
            needs_repo: false,
        }
    }

    /// `ck_phase_split_fan_out`: `compete` is exactly `fan_out > 1`, both ways.
    #[test]
    fn split_must_follow_fan_out() {
        assert_eq!(phase_row_refusal(&phase(Split::None, 1)), None);
        assert_eq!(phase_row_refusal(&phase(Split::Compete, 2)), None);
        assert_eq!(phase_row_refusal(&phase(Split::Divide, 1)), None);
        assert_eq!(
            phase_row_refusal(&phase(Split::None, 2)).as_deref(),
            Some(
                "phase `implement` is split `none` with fan_out 2; `compete` is exactly \
                 fan_out > 1"
            )
        );
        assert_eq!(
            phase_row_refusal(&phase(Split::Compete, 1)).as_deref(),
            Some(
                "phase `implement` is split `compete` with fan_out 1; `compete` is exactly \
                 fan_out > 1"
            )
        );
        assert!(phase_row_refusal(&phase(Split::Divide, 3)).is_some());
    }

    /// MOD-138 D12: a project in one workspace may use its own graphs (an override included),
    /// that workspace's and the library's; never another project's or another workspace's.
    #[test]
    fn graph_usable_by_project_workspace_library() {
        let project = ProjectId::new();
        let held_by = WorkspaceId::new();
        let workspaces = [held_by];
        assert!(graph_usable_by(
            GraphScope::Project(project),
            project,
            &workspaces
        ));
        assert!(graph_usable_by(
            GraphScope::Workspace(held_by),
            project,
            &workspaces
        ));
        assert!(graph_usable_by(GraphScope::Library, project, &workspaces));
        assert!(!graph_usable_by(
            GraphScope::Project(ProjectId::new()),
            project,
            &workspaces
        ));
        assert!(!graph_usable_by(
            GraphScope::Workspace(WorkspaceId::new()),
            project,
            &workspaces
        ));
        assert!(
            !graph_usable_by(GraphScope::Workspace(held_by), project, &[]),
            "a workspace that no longer holds the project lends it nothing"
        );
        // An override is a project graph: the scope rule passes it, and the item check (which
        // filters `is_override`) is what refuses it as an item's choice.
        let override_scope = GraphScope::Project(project);
        assert!(graph_usable_by(override_scope, project, &[]));
    }

    /// `ck_phase_divide_columns`: each of the seven columns alone refuses off a `divide` node.
    #[test]
    fn divide_columns_belong_to_a_divide_phase() {
        let setters: [fn(&mut StepGraphPhase); 7] = [
            |p| p.planner_persona_id = Some(PersonaId::new()),
            |p| p.planner_agent_id = Some(AgentId::new()),
            |p| p.planner_model = Some("m".to_owned()),
            |p| p.integrate_persona_id = Some(PersonaId::new()),
            |p| p.integrate_agent_id = Some(AgentId::new()),
            |p| p.integrate_model = Some("m".to_owned()),
            |p| p.max_parts = Some(2),
        ];
        for set in setters {
            let mut row = phase(Split::None, 1);
            set(&mut row);
            assert_eq!(
                phase_row_refusal(&row).as_deref(),
                Some(
                    "phase `implement` is split `none`; planner_*, integrate_* and max_parts \
                     belong to a `divide` phase"
                )
            );
            let mut row = phase(Split::Divide, 1);
            set(&mut row);
            assert_eq!(phase_row_refusal(&row), None, "a divide phase takes it");
        }
    }

    /// `ck_phase_max_parts`: a divide phase takes at least one part.
    #[test]
    fn max_parts_is_at_least_one() {
        let mut row = phase(Split::Divide, 1);
        row.max_parts = Some(0);
        assert_eq!(
            phase_row_refusal(&row).as_deref(),
            Some("phase `implement` has max_parts 0; a divide phase takes at least 1")
        );
        row.max_parts = Some(1);
        assert_eq!(phase_row_refusal(&row), None);
    }

    /// The order: the split rule first, then the divide columns, then `max_parts`.
    #[test]
    fn the_node_rules_fire_in_order() {
        let mut row = phase(Split::None, 2);
        row.max_parts = Some(0);
        assert!(
            phase_row_refusal(&row)
                .expect("refused")
                .contains("fan_out 2")
        );
        row.fan_out = 1;
        assert!(
            phase_row_refusal(&row)
                .expect("refused")
                .contains("belong to a `divide` phase")
        );
        row.split = Split::Divide;
        assert!(
            phase_row_refusal(&row)
                .expect("refused")
                .contains("max_parts 0")
        );
        row.max_parts = None;
        row.split = Split::None;
        row.fan_out = 0;
        row.retry_limit = -1;
        assert_eq!(
            phase_row_refusal(&row),
            Some(fan_out_below_one("implement", 0)),
            "0001's fan_out CHECK after the D7 ones"
        );
        row.fan_out = 1;
        assert_eq!(
            phase_row_refusal(&row),
            Some(retry_limit_negative("implement", -1)),
            "then 0001's retry_limit CHECK"
        );
        // MOD-141 M2 D2: the token budget, then 0003's judge model, then its deadline.
        row.retry_limit = 0;
        row.token_budget = Some(0);
        row.judge_model = Some("m".to_owned());
        row.deadline_seconds = Some(0);
        assert_eq!(
            phase_row_refusal(&row),
            phase_token_budget_refusal(0),
            "then the token budget"
        );
        row.token_budget = None;
        assert_eq!(
            phase_row_refusal(&row),
            Some(judge_model_without_agent("implement")),
            "then 0003's ck_phase_judge_model"
        );
        row.judge_model = None;
        assert_eq!(
            phase_row_refusal(&row),
            Some(deadline_below_one("implement", 0)),
            "then 0003's deadline CHECK"
        );
    }

    /// MOD-141 M2 D2: 0003's `ck_phase_judge_model`: a judge model needs its judge agent, on any
    /// split (the store ties the judge to no split).
    #[test]
    fn judge_model_needs_a_judge_agent() {
        for (split, fan_out) in [(Split::Compete, 2), (Split::None, 1)] {
            let mut row = phase(split, fan_out);
            row.judge_model = Some("m".to_owned());
            assert_eq!(
                phase_row_refusal(&row),
                Some(judge_model_without_agent("implement")),
                "{split}: a judge model alone"
            );
            row.judge_agent_id = Some(AgentId::new());
            assert_eq!(phase_row_refusal(&row), None, "{split}: with its agent");
        }
    }

    /// MOD-141 M2 D2: 0003's `deadline_seconds > 0` CHECK.
    #[test]
    fn deadline_is_at_least_one_second() {
        for seconds in [0, -5] {
            let mut row = phase(Split::None, 1);
            row.deadline_seconds = Some(seconds);
            assert_eq!(
                phase_row_refusal(&row),
                Some(deadline_below_one("implement", seconds)),
                "{seconds}"
            );
        }
        for seconds in [Some(1), None] {
            let mut row = phase(Split::None, 1);
            row.deadline_seconds = seconds;
            assert_eq!(phase_row_refusal(&row), None, "{seconds:?}");
        }
    }

    /// 0001's `fan_out >= 1`: `Split::None` with `fan_out 0` passes `ck_phase_split_fan_out`
    /// (both sides false), so the column CHECK must be a rule of its own (MemStore would store
    /// a row Postgres refuses).
    #[test]
    fn fan_out_is_at_least_one() {
        assert_eq!(
            phase_row_refusal(&phase(Split::None, 0)).as_deref(),
            Some("phase `implement` has fan_out 0; a phase runs at least 1 candidate")
        );
        assert!(phase_row_refusal(&phase(Split::Divide, -3)).is_some());
        assert_eq!(phase_row_refusal(&phase(Split::None, 1)), None);
    }

    /// 0001's `retry_limit >= 0`.
    #[test]
    fn retry_limit_is_never_negative() {
        let mut row = phase(Split::None, 1);
        row.retry_limit = -1;
        assert_eq!(
            phase_row_refusal(&row).as_deref(),
            Some("phase `implement` has retry_limit -1; a retry limit is 0 or more")
        );
        row.retry_limit = 0;
        assert_eq!(phase_row_refusal(&row), None);
    }

    /// Review R1 B-L2: a `token_budget` below 1 is refused in `set_setting`'s `Phase`-rung
    /// sentence, after the CHECK rules; none, or 1 and up, passes.
    #[test]
    fn token_budget_is_at_least_one() {
        assert_eq!(
            phase_token_budget_refusal(0).as_deref(),
            Some("`token_budget` = 0 is outside 1..=2147483647 tokens"),
            "set_setting's Phase rung words it so"
        );
        assert_eq!(phase_token_budget_refusal(1), None);
        assert_eq!(phase_token_budget_refusal(i32::MAX), None);
        let mut row = phase(Split::None, 1);
        row.token_budget = Some(-1);
        assert_eq!(phase_row_refusal(&row), phase_token_budget_refusal(-1));
        row.retry_limit = -1;
        assert_eq!(
            phase_row_refusal(&row),
            Some(retry_limit_negative("implement", -1)),
            "after 0001's CHECKs"
        );
        row.retry_limit = 0;
        row.token_budget = Some(1);
        assert_eq!(phase_row_refusal(&row), None);
        row.token_budget = None;
        assert_eq!(phase_row_refusal(&row), None);
    }

    /// MOD-143 S6: 0052's subgraph CHECKs, each sentence verbatim, after every older rule.
    #[test]
    fn subgraph_rows_mirror_the_checks() {
        use crate::model::SubgraphSource;
        let child = StepGraphId::new();
        let mut row = phase(Split::None, 1);
        row.name = "children".to_owned();
        row.subgraph_graph_id = Some(child);
        row.subgraph_source = Some(SubgraphSource::Children);
        assert_eq!(
            phase_row_refusal(&row),
            None,
            "a whole subgraph node passes"
        );

        let mut half = row.clone();
        half.subgraph_source = None;
        assert_eq!(
            phase_row_refusal(&half).as_deref(),
            Some(
                "phase `children` sets only one of subgraph_graph_id and subgraph_source; a \
                 subgraph node sets both"
            )
        );
        let mut half = row.clone();
        half.subgraph_graph_id = None;
        assert!(
            phase_row_refusal(&half).is_some(),
            "the source alone is half set"
        );

        let mut compete = row.clone();
        compete.split = Split::Compete;
        compete.fan_out = 2;
        assert_eq!(
            phase_row_refusal(&compete).as_deref(),
            Some(
                "subgraph node `children` (split `compete`) splits or is a palette node; a \
                 subgraph node runs with split `none` and is never a palette node"
            )
        );
        let mut palette = row.clone();
        palette.palette = true;
        assert_eq!(
            phase_row_refusal(&palette).as_deref(),
            Some(
                "subgraph node `children` (split `none`) splits or is a palette node; a subgraph \
                 node runs with split `none` and is never a palette node"
            )
        );

        let mut own = row.clone();
        own.subgraph_graph_id = Some(own.graph_id);
        assert_eq!(
            phase_row_refusal(&own).as_deref(),
            Some(
                "subgraph node `children` names its own graph; a subgraph node runs another graph"
            )
        );

        let mut late = own;
        late.deadline_seconds = Some(0);
        assert_eq!(
            phase_row_refusal(&late),
            Some(deadline_below_one("children", 0)),
            "the subgraph CHECKs come last"
        );
    }

    /// MOD-143 S6: one `subgraph_graph_id` per subgraph node, in body order.
    #[test]
    fn graph_refs_walk_subgraph_nodes_in_body_order() {
        use crate::model::SubgraphSource;
        let (_, mut body) = body();
        assert!(graph_body_graph_refs(&body).is_empty());
        let (first, second) = (StepGraphId::new(), StepGraphId::new());
        body.nodes[2].phase.subgraph_graph_id = Some(second);
        body.nodes[2].phase.subgraph_source = Some(SubgraphSource::Planner);
        body.nodes[0].phase.subgraph_graph_id = Some(first);
        body.nodes[0].phase.subgraph_source = Some(SubgraphSource::Children);
        assert_eq!(
            graph_body_graph_refs(&body),
            vec![
                ("step_graph_phase.subgraph_graph_id", first),
                ("step_graph_phase.subgraph_graph_id", second),
            ]
        );
    }

    // ---- graph bodies (§T3.2) ----

    fn node(graph: StepGraphId, position: i32, name: &str) -> NodeBody {
        let mut row = phase(Split::None, 1);
        row.graph_id = graph;
        row.position = position;
        row.name = name.to_owned();
        NodeBody {
            phase: row,
            agents: Vec::new(),
            parts: Vec::new(),
        }
    }

    fn agent(phase: PhaseId, position: i32) -> PhaseAgent {
        PhaseAgent {
            phase_id: phase,
            position,
            agent_id: AgentId::new(),
            model: "m".to_owned(),
        }
    }

    fn part(phase: PhaseId, position: i32, key: &str) -> PhasePart {
        PhasePart {
            phase_id: phase,
            position,
            key: key.to_owned(),
            title: key.to_owned(),
            brief: String::new(),
            owned_paths: Vec::new(),
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        }
    }

    fn edge(graph: StepGraphId, from: PhaseId, to: PhaseId, kind: EdgeKind) -> StepGraphEdge {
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

    /// A valid three-node body: `plan@0 -> implement@1 -> review@2`, a review loop, one
    /// candidate on `implement`.
    fn body() -> (StepGraphId, GraphBody) {
        let graph = StepGraphId::new();
        let now = Utc::now();
        let nodes = vec![
            node(graph, 0, "plan"),
            node(graph, 1, "implement"),
            node(graph, 2, "review"),
        ];
        let (plan, implement, review) = (nodes[0].phase.id, nodes[1].phase.id, nodes[2].phase.id);
        let mut body = GraphBody {
            graph: StepGraph {
                id: graph,
                scope: GraphScope::Project(ProjectId::new()),
                name: "feature".to_owned(),
                description: String::new(),
                is_override: false,
                revision: 0,
                target_id: None,
                created_at: now,
                updated_at: now,
            },
            nodes,
            edges: vec![
                edge(graph, plan, implement, EdgeKind::Next),
                edge(graph, implement, review, EdgeKind::Next),
                edge(graph, review, implement, EdgeKind::ChangesRequested),
            ],
        };
        body.nodes[1].agents.push(agent(implement, 0));
        (graph, body)
    }

    #[test]
    fn a_valid_body_passes_both_rule_sets() {
        let (graph, body) = body();
        assert_eq!(graph_body_shape_refusal(graph, &body), None);
        assert_eq!(graph_body_topology_refusal(graph, &body), None);
    }

    /// Rule a: the body is the graph being written.
    #[test]
    fn shape_a_the_body_names_the_graph() {
        let (graph, mut body) = body();
        let other = StepGraphId::new();
        body.graph.id = other;
        assert_eq!(
            graph_body_shape_refusal(graph, &body),
            Some(row_names_another_graph("step_graph.id", other, graph))
        );
    }

    /// Rule b: every row names its graph or its node.
    #[test]
    fn shape_b_rows_name_their_graph_and_node() {
        let (graph, body) = body();
        let other = StepGraphId::new();
        let stray = PhaseId::new();

        let mut nodes = body.clone();
        nodes.nodes[2].phase.graph_id = other;
        assert_eq!(
            graph_body_shape_refusal(graph, &nodes),
            Some(row_names_another_graph(
                "step_graph_phase.graph_id",
                other,
                graph
            ))
        );

        let mut agents = body.clone();
        agents.nodes[0].agents.push(agent(stray, 0));
        assert_eq!(
            graph_body_shape_refusal(graph, &agents),
            Some(row_names_another_phase(
                "phase_agent",
                stray,
                agents.nodes[0].phase.id
            ))
        );

        let mut parts = body.clone();
        parts.nodes[1].parts.push(part(stray, 0, "a"));
        assert_eq!(
            graph_body_shape_refusal(graph, &parts),
            Some(row_names_another_phase(
                "phase_part",
                stray,
                parts.nodes[1].phase.id
            ))
        );

        let mut edges = body;
        edges.edges[1].graph_id = other;
        assert_eq!(
            graph_body_shape_refusal(graph, &edges),
            Some(row_names_another_graph(
                "step_graph_edge.graph_id",
                other,
                graph
            ))
        );
    }

    /// Rule c: `judge` and `handoff` are template roles, not phase names.
    #[test]
    fn shape_c_reserved_names() {
        let (graph, mut body) = body();
        body.nodes[1].phase.name = "judge".to_owned();
        assert_eq!(
            graph_body_shape_refusal(graph, &body),
            Some(reserved_phase_name("judge"))
        );
    }

    /// Rule c, MOD-139 D6: a name ending in `:plan` would collide with a divided phase's planner;
    /// a reserved template name is still refused first.
    #[test]
    fn shape_c_plan_suffix() {
        let (graph, mut body) = body();
        body.nodes[1].phase.name = "implement:plan".to_owned();
        assert_eq!(
            graph_body_shape_refusal(graph, &body),
            Some(plan_suffix_phase_name("implement:plan"))
        );
        body.nodes[1].phase.name = "judge".to_owned();
        assert_eq!(
            graph_body_shape_refusal(graph, &body),
            Some(reserved_phase_name("judge"))
        );
    }

    /// Rule d: the second node holding an id, a position or a name is refused.
    #[test]
    fn shape_d_node_ids_positions_and_names_are_unique() {
        let (graph, body) = body();

        let mut ids = body.clone();
        ids.nodes[2].phase.id = ids.nodes[0].phase.id;
        assert_eq!(
            graph_body_shape_refusal(graph, &ids),
            Some(already_exists("step_graph_phase", ids.nodes[0].phase.id))
        );

        let mut positions = body.clone();
        positions.nodes[2].phase.position = 0;
        assert_eq!(
            graph_body_shape_refusal(graph, &positions),
            Some(phase_position_is_taken(0, graph))
        );

        let mut names = body;
        names.nodes[2].phase.name = "plan".to_owned();
        assert_eq!(
            graph_body_shape_refusal(graph, &names),
            Some(phase_name_is_taken("plan", graph))
        );
    }

    /// Rule e: candidate and part positions, and part keys, are unique within the node.
    #[test]
    fn shape_e_candidate_and_part_slots_are_unique() {
        let (graph, body) = body();
        let implement = body.nodes[1].phase.id;

        let mut agents = body.clone();
        agents.nodes[1].agents.push(agent(implement, 0));
        assert_eq!(
            graph_body_shape_refusal(graph, &agents),
            Some(already_exists("phase_agent", format!("({implement}, 0)")))
        );

        let mut parts = body.clone();
        parts.nodes[1].parts = vec![part(implement, 3, "a"), part(implement, 3, "b")];
        assert_eq!(
            graph_body_shape_refusal(graph, &parts),
            Some(already_exists("phase_part", format!("({implement}, 3)")))
        );

        let mut keys = body;
        keys.nodes[1].parts = vec![part(implement, 0, "a"), part(implement, 1, "a")];
        assert_eq!(
            graph_body_shape_refusal(graph, &keys),
            Some(phase_part_key_is_taken("a", implement))
        );
    }

    /// Rule f: edge ids are unique within the body.
    #[test]
    fn shape_f_edge_ids_are_unique() {
        let (graph, mut body) = body();
        body.edges[2].id = body.edges[0].id;
        assert_eq!(
            graph_body_shape_refusal(graph, &body),
            Some(already_exists("step_graph_edge", body.edges[0].id))
        );
    }

    /// One body breaking every shape rule, mended one rule at a time.
    #[test]
    fn the_shape_rules_fire_in_order() {
        let (graph, mut body) = body();
        let other = StepGraphId::new();
        let real = body.graph.id;
        let implement = body.nodes[1].phase.id;
        let stray = PhaseId::new();
        body.graph.id = other;
        body.edges[0].graph_id = other;
        body.nodes[0].phase.name = "handoff".to_owned();
        body.nodes[2].phase.position = 1;
        body.nodes[1].agents.push(agent(implement, 0));
        body.edges[2].id = body.edges[1].id;
        body.nodes[1].parts.push(part(stray, 0, "a"));
        let edge = body.edges[1].id;

        let mut expect = |mend: &mut dyn FnMut(&mut GraphBody), refusal: Option<String>| {
            assert_eq!(graph_body_shape_refusal(graph, &body), refusal);
            mend(&mut body);
        };
        expect(
            &mut |b| b.graph.id = real,
            Some(row_names_another_graph("step_graph.id", other, graph)),
        );
        expect(
            &mut |b| b.nodes[1].parts.clear(),
            Some(row_names_another_phase("phase_part", stray, implement)),
        );
        expect(
            &mut |b| b.edges[0].graph_id = graph,
            Some(row_names_another_graph(
                "step_graph_edge.graph_id",
                other,
                graph,
            )),
        );
        expect(
            &mut |b| b.nodes[0].phase.name = "plan".to_owned(),
            Some(reserved_phase_name("handoff")),
        );
        expect(
            &mut |b| b.nodes[2].phase.position = 2,
            Some(phase_position_is_taken(1, graph)),
        );
        expect(
            &mut |b| {
                b.nodes[1].agents.pop();
            },
            Some(already_exists("phase_agent", format!("({implement}, 0)"))),
        );
        expect(
            &mut |b| b.edges[2].id = EdgeId::new(),
            Some(already_exists("step_graph_edge", edge)),
        );
        assert_eq!(graph_body_shape_refusal(graph, &body), None);
    }

    /// Rule a: both endpoints are nodes of the body, `from` first.
    #[test]
    fn topology_a_endpoints_are_nodes() {
        let (graph, body) = body();
        let stray = PhaseId::new();

        let mut from = body.clone();
        from.edges[1].from = stray;
        assert_eq!(
            graph_body_topology_refusal(graph, &from),
            Some(edge_endpoint_outside_graph("from_phase_id", stray, graph))
        );

        let mut to = body;
        to.edges[1].to = stray;
        assert_eq!(
            graph_body_topology_refusal(graph, &to),
            Some(edge_endpoint_outside_graph("to_phase_id", stray, graph))
        );
    }

    /// Rule b: the edge CHECKs, in their order.
    #[test]
    fn topology_b_edge_checks() {
        let (graph, body) = body();
        let review = body.nodes[2].phase.id;

        let mut own = body.clone();
        own.edges[0].to = own.edges[0].from;
        assert_eq!(
            graph_body_topology_refusal(graph, &own),
            Some(edge_loops_to_itself(own.edges[0].id))
        );

        let mut no_predicate = body.clone();
        no_predicate.edges[0].kind = EdgeKind::If;
        assert_eq!(
            graph_body_topology_refusal(graph, &no_predicate),
            Some(edge_predicate_mismatch(
                no_predicate.edges[0].id,
                EdgeKind::If
            ))
        );

        let mut stray_predicate = body.clone();
        stray_predicate.edges[0].predicate = Some(EdgePredicate(serde_json::json!({"x": 1})));
        assert_eq!(
            graph_body_topology_refusal(graph, &stray_predicate),
            Some(edge_predicate_mismatch(
                stray_predicate.edges[0].id,
                EdgeKind::Next
            ))
        );

        // Review R1 B-L1: a JSON `null` predicate is none, on an `if` edge and on any other.
        let mut null_if = body.clone();
        null_if.edges[0].kind = EdgeKind::If;
        null_if.edges[0].predicate = Some(EdgePredicate(serde_json::Value::Null));
        assert_eq!(edge_predicate(&null_if.edges[0]), None);
        assert_eq!(
            graph_body_topology_refusal(graph, &null_if),
            Some(edge_predicate_mismatch(null_if.edges[0].id, EdgeKind::If))
        );
        let mut null_next = body.clone();
        null_next.edges[0].predicate = Some(EdgePredicate(serde_json::Value::Null));
        assert_eq!(graph_body_topology_refusal(graph, &null_next), None);

        let mut negative = body.clone();
        negative.edges[2].loop_limit = Some(-1);
        assert_eq!(
            graph_body_topology_refusal(graph, &negative),
            Some(edge_loop_limit_negative(negative.edges[2].id, -1))
        );

        let mut missing = body.clone();
        missing.edges[2].loop_limit = None;
        assert_eq!(
            graph_body_topology_refusal(graph, &missing),
            Some(edge_needs_loop_limit(
                missing.edges[2].id,
                EdgeKind::ChangesRequested
            ))
        );

        let mut asks = body;
        asks.edges.push(edge(
            graph,
            review,
            asks.nodes[0].phase.id,
            EdgeKind::AsksYou,
        ));
        assert_eq!(
            graph_body_topology_refusal(graph, &asks),
            None,
            "asks_you takes no limit here"
        );
    }

    /// Rule c: `(from, to, kind)` is unique.
    #[test]
    fn topology_c_edges_are_unique() {
        let (graph, mut body) = body();
        let twin = edge(graph, body.edges[0].from, body.edges[0].to, EdgeKind::Next);
        body.edges.push(twin.clone());
        assert_eq!(
            graph_body_topology_refusal(graph, &body),
            Some(edge_is_taken(twin.from, twin.to, EdgeKind::Next, graph))
        );
        body.edges.last_mut().expect("pushed").kind = EdgeKind::AsksYou;
        assert_eq!(graph_body_topology_refusal(graph, &body), None);
    }

    /// Rule d: each node passes `phase_row_refusal`.
    #[test]
    fn topology_d_node_checks() {
        let (graph, mut body) = body();
        body.nodes[1].phase.fan_out = 2;
        assert_eq!(
            graph_body_topology_refusal(graph, &body),
            Some(split_fan_out_mismatch("implement", Split::None, 2))
        );
    }

    /// Rule e: a palette node has no edges, in or out.
    #[test]
    fn topology_e_palette_nodes_have_no_edges() {
        let (graph, mut body) = body();
        body.nodes[0].phase.palette = true;
        assert_eq!(
            graph_body_topology_refusal(graph, &body),
            Some(palette_phase_has_edges("plan", body.edges[0].id))
        );
        body.edges.remove(0);
        assert_eq!(graph_body_topology_refusal(graph, &body), None);
        body.nodes[2].phase.palette = true;
        assert_eq!(
            graph_body_topology_refusal(graph, &body),
            Some(palette_phase_has_edges("review", body.edges[0].id)),
            "an incoming edge counts"
        );
    }

    /// Rule f: only a `divide` node has parts.
    #[test]
    fn topology_f_parts_need_a_divide_node() {
        let (graph, mut body) = body();
        let implement = body.nodes[1].phase.id;
        body.nodes[1].parts.push(part(implement, 0, "a"));
        assert_eq!(
            graph_body_topology_refusal(graph, &body),
            Some(parts_off_divide("implement", Split::None))
        );
        body.nodes[1].phase.split = Split::Divide;
        assert_eq!(graph_body_topology_refusal(graph, &body), None);
    }

    /// One body breaking every topology rule, mended one rule at a time.
    #[test]
    fn the_topology_rules_fire_in_order() {
        let (graph, mut body) = body();
        let (implement, review) = (body.nodes[1].phase.id, body.nodes[2].phase.id);
        let stray = PhaseId::new();
        body.edges[0].to = stray;
        body.edges[1].kind = EdgeKind::If;
        let twin = edge(graph, review, implement, EdgeKind::ChangesRequested);
        body.edges.push(twin.clone());
        body.nodes[2].phase.max_parts = Some(2);
        body.nodes[0].phase.palette = true;
        body.nodes[1].parts.push(part(implement, 0, "a"));
        let (first, second) = (body.edges[0].id, body.edges[1].id);

        let mut expect = |mend: &mut dyn FnMut(&mut GraphBody), refusal: Option<String>| {
            assert_eq!(graph_body_topology_refusal(graph, &body), refusal);
            mend(&mut body);
        };
        expect(
            &mut |b| b.edges[0].to = implement,
            Some(edge_endpoint_outside_graph("to_phase_id", stray, graph)),
        );
        expect(
            &mut |b| b.edges[1].kind = EdgeKind::Next,
            Some(edge_predicate_mismatch(second, EdgeKind::If)),
        );
        expect(
            &mut |b| {
                b.edges.pop();
            },
            Some(edge_is_taken(
                review,
                implement,
                EdgeKind::ChangesRequested,
                graph,
            )),
        );
        expect(
            &mut |b| b.nodes[2].phase.max_parts = None,
            Some(divide_columns_off_divide("review", Split::None)),
        );
        expect(
            &mut |b| b.nodes[0].phase.palette = false,
            Some(palette_phase_has_edges("plan", first)),
        );
        expect(
            &mut |b| b.nodes[1].parts.clear(),
            Some(parts_off_divide("implement", Split::None)),
        );
        assert_eq!(graph_body_topology_refusal(graph, &body), None);
    }

    /// Personas first, per node: the three phase columns, then its parts.
    #[test]
    fn body_refs_walk_personas_then_agents_in_body_order() {
        let (_, mut body) = body();
        let ids: Vec<PersonaId> = (0..5).map(|_| PersonaId::new()).collect();
        let agents: Vec<AgentId> = (0..5).map(|_| AgentId::new()).collect();
        let plan = body.nodes[0].phase.id;
        body.nodes[0].phase.split = Split::Divide;
        body.nodes[0].phase.persona_id = Some(ids[0]);
        body.nodes[0].phase.planner_persona_id = Some(ids[1]);
        body.nodes[0].phase.integrate_persona_id = Some(ids[2]);
        body.nodes[0].phase.planner_agent_id = Some(agents[0]);
        body.nodes[0].phase.integrate_agent_id = Some(agents[1]);
        body.nodes[0].phase.judge_agent_id = Some(agents[4]);
        let mut p = part(plan, 0, "a");
        p.persona_id = Some(ids[3]);
        p.agent_id = Some(agents[3]);
        body.nodes[0].parts.push(p);
        body.nodes[0].agents.push(PhaseAgent {
            phase_id: plan,
            position: 0,
            agent_id: agents[2],
            model: "m".to_owned(),
        });
        body.nodes[2].phase.persona_id = Some(ids[4]);
        let implement_agent = body.nodes[1].agents[0].agent_id;

        assert_eq!(
            body_persona_refs(&body),
            vec![
                ("step_graph_phase.persona_id", ids[0]),
                ("step_graph_phase.planner_persona_id", ids[1]),
                ("step_graph_phase.integrate_persona_id", ids[2]),
                ("phase_part.persona_id", ids[3]),
                ("step_graph_phase.persona_id", ids[4]),
            ]
        );
        assert_eq!(
            body_agent_refs(&body),
            vec![
                ("step_graph_phase.planner_agent_id", agents[0]),
                ("step_graph_phase.integrate_agent_id", agents[1]),
                ("step_graph_phase.judge_agent_id", agents[4]),
                ("phase_agent.agent_id", agents[2]),
                ("phase_part.agent_id", agents[3]),
                ("phase_agent.agent_id", implement_agent),
            ]
        );
    }

    // ---- MOD-138 D9: the walk validator (blueprint §1.4) ----

    /// A body of `names` at positions 0.., no edges, over `body()`'s graph row.
    fn bare(names: &[&str]) -> (StepGraphId, GraphBody) {
        let (graph, mut body) = body();
        body.nodes = names
            .iter()
            .zip(0..)
            .map(|(name, position)| node(graph, position, name))
            .collect();
        body.edges = Vec::new();
        (graph, body)
    }

    fn id_of(body: &GraphBody, name: &str) -> PhaseId {
        body.nodes
            .iter()
            .find(|node| node.phase.name == name)
            .expect("a node of the body")
            .phase
            .id
    }

    /// `body()` passes, and so does every seeded graph under its default edges.
    #[test]
    fn walk_the_valid_body_passes() {
        let (graph, body) = body();
        assert_eq!(graph_body_walk_refusal(graph, &body), None);
        for kind in &seed::KINDS {
            let (graph, mut seeded) = bare(&[]);
            seeded.nodes = kind
                .phases
                .iter()
                .zip(0..)
                .map(|(phase, position)| NodeBody {
                    phase: seed::phase_row(PhaseId::new(), graph, position, phase, Utc::now()),
                    agents: Vec::new(),
                    parts: Vec::new(),
                })
                .collect();
            let phases: Vec<StepGraphPhase> =
                seeded.nodes.iter().map(|node| node.phase.clone()).collect();
            seeded.edges = default_edges(&phases, EdgeId::new);
            assert_eq!(
                graph_body_topology_refusal(graph, &seeded),
                None,
                "{}",
                kind.name
            );
            assert_eq!(
                graph_body_walk_refusal(graph, &seeded),
                None,
                "{}",
                kind.name
            );
        }
    }

    /// W1: a `next` or an `if` edge closing the chain is a forward cycle, named from the node
    /// the walk re-enters.
    #[test]
    fn walk_a_forward_next_or_if_cycle_is_refused() {
        let (graph, mut body) = body();
        let (plan, review) = (id_of(&body, "plan"), id_of(&body, "review"));
        let cycle = forward_edges_form_a_cycle(&["plan", "implement", "review", "plan"], graph);
        body.edges.push(edge(graph, review, plan, EdgeKind::Next));
        assert_eq!(graph_body_walk_refusal(graph, &body), Some(cycle.clone()));
        body.edges.pop();
        let mut guarded = edge(graph, review, plan, EdgeKind::If);
        guarded.predicate = Some(EdgePredicate(serde_json::json!({"verify": "passed"})));
        body.edges.push(guarded);
        assert_eq!(graph_body_topology_refusal(graph, &body), None);
        assert_eq!(graph_body_walk_refusal(graph, &body), Some(cycle));
    }

    /// W2: an `asks_you` edge whose target reaches its source over `next` is a back edge.
    #[test]
    fn walk_an_asks_you_back_edge_is_accepted() {
        let (graph, mut body) = body();
        let (plan, review) = (id_of(&body, "plan"), id_of(&body, "review"));
        body.edges
            .push(edge(graph, review, plan, EdgeKind::AsksYou));
        assert_eq!(graph_body_walk_refusal(graph, &body), None);
    }

    /// F18: with no `next` or `if` path back, both `asks_you` edges are forward, and they
    /// close a forward cycle.
    #[test]
    fn walk_an_asks_you_with_no_next_path_back_is_forward() {
        let (graph, mut body) = bare(&["a", "b"]);
        let (a, b) = (id_of(&body, "a"), id_of(&body, "b"));
        body.edges = vec![
            edge(graph, a, b, EdgeKind::AsksYou),
            edge(graph, b, a, EdgeKind::AsksYou),
        ];
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(forward_edges_form_a_cycle(&["a", "b", "a"], graph))
        );
    }

    /// W3: a `changes_requested` edge whose target does not reach its source runs forward.
    #[test]
    fn walk_changes_requested_must_loop_back() {
        let (graph, mut body) = body();
        let (plan, review) = (id_of(&body, "plan"), id_of(&body, "review"));
        body.edges
            .push(edge(graph, plan, review, EdgeKind::ChangesRequested));
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(loop_edge_runs_forward(
                EdgeKind::ChangesRequested,
                "plan",
                "review",
                graph
            ))
        );
    }

    /// W3: the same for `fails`.
    #[test]
    fn walk_fails_must_loop_back() {
        let (graph, mut body) = body();
        let (plan, review) = (id_of(&body, "plan"), id_of(&body, "review"));
        body.edges.push(edge(graph, plan, review, EdgeKind::Fails));
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(loop_edge_runs_forward(
                EdgeKind::Fails,
                "plan",
                "review",
                graph
            ))
        );
    }

    /// W3 reaches over the forward edges, a forward `asks_you` included.
    #[test]
    fn walk_a_back_edge_may_close_over_a_forward_asks_you() {
        let (graph, mut body) = bare(&["a", "b"]);
        let (a, b) = (id_of(&body, "a"), id_of(&body, "b"));
        body.edges = vec![
            edge(graph, a, b, EdgeKind::AsksYou),
            edge(graph, b, a, EdgeKind::ChangesRequested),
        ];
        assert_eq!(graph_body_walk_refusal(graph, &body), None);
    }

    /// A palette node and every edge on it are left out; so is an edge naming no node of the
    /// body (index form: past the slice).
    #[test]
    fn walk_skips_palette_nodes_and_stray_edges() {
        let graph = StepGraphId::new();
        let nodes = [
            WalkNode {
                name: "a",
                palette: false,
            },
            WalkNode {
                name: "b",
                palette: true,
            },
        ];
        let edges = [
            WalkEdge {
                from: 0,
                to: 1,
                kind: EdgeKind::Next,
            },
            WalkEdge {
                from: 1,
                to: 0,
                kind: EdgeKind::Next,
            },
            WalkEdge {
                from: 0,
                to: 7,
                kind: EdgeKind::Fails,
            },
        ];
        assert_eq!(walk_refusal(graph, &nodes, &edges), None);
        let (graph, mut body) = body();
        let review = id_of(&body, "review");
        body.edges
            .push(edge(graph, review, PhaseId::new(), EdgeKind::Fails));
        assert_eq!(graph_body_walk_refusal(graph, &body), None);
    }

    /// One body with a forward cycle and a forward `fails`: the cycle first.
    #[test]
    fn the_walk_rules_fire_in_order() {
        let (graph, mut body) = body();
        let (plan, review) = (id_of(&body, "plan"), id_of(&body, "review"));
        body.edges.push(edge(graph, review, plan, EdgeKind::Next));
        body.edges.push(edge(graph, plan, review, EdgeKind::Fails));
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(forward_edges_form_a_cycle(
                &["plan", "implement", "review", "plan"],
                graph
            ))
        );
        body.edges.remove(3);
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(loop_edge_runs_forward(
                EdgeKind::Fails,
                "plan",
                "review",
                graph
            ))
        );
        body.edges.pop();
        assert_eq!(graph_body_walk_refusal(graph, &body), None);
    }

    // ---- MOD-138 M2: forward_mask (D2) and W4 (D4) ----

    /// D2: the mask is the validator's own split: `next`/`if` forward, an `asks_you` forward
    /// unless its target reaches its source over `next`/`if`, loop kinds never; an edge on a
    /// palette node or past the slice is never forward.
    #[test]
    fn forward_mask_is_the_validators_classification() {
        let walk_node = |name, palette| WalkNode { name, palette };
        let nodes = [
            walk_node("a", false),
            walk_node("b", false),
            walk_node("c", false),
            walk_node("p", true),
        ];
        let walk_edge = |from, to, kind| WalkEdge { from, to, kind };
        let edges = [
            walk_edge(0, 1, EdgeKind::Next),
            walk_edge(1, 2, EdgeKind::If),
            walk_edge(2, 0, EdgeKind::AsksYou),
            walk_edge(0, 2, EdgeKind::AsksYou),
            walk_edge(2, 1, EdgeKind::ChangesRequested),
            walk_edge(2, 0, EdgeKind::Fails),
            walk_edge(0, 3, EdgeKind::Next),
            walk_edge(3, 0, EdgeKind::Next),
            walk_edge(0, 9, EdgeKind::Next),
        ];
        assert_eq!(
            forward_mask(&nodes, &edges),
            vec![true, true, false, true, false, false, false, false, false]
        );
        assert!(forward_mask(&nodes, &[]).is_empty());
        // The palette edges would close `a → p → a`; left out, the walk accepts the graph.
        assert_eq!(walk_refusal(StepGraphId::new(), &nodes, &edges), None);
    }

    /// D4 (W4): an `if` predicate outside the closed set is refused, naming the edge and the
    /// parse refusal; a closed-set one passes.
    #[test]
    fn walk_refuses_an_if_predicate_outside_the_closed_set() {
        let (graph, mut body) = body();
        let (plan, review) = (id_of(&body, "plan"), id_of(&body, "review"));
        let mut guarded = edge(graph, plan, review, EdgeKind::If);
        guarded.predicate = Some(EdgePredicate(
            serde_json::json!({"all": [{"verify": "passed"}, {"item_kind": "HTUI"}]}),
        ));
        body.edges.push(guarded);
        assert_eq!(graph_body_topology_refusal(graph, &body), None);
        assert_eq!(graph_body_walk_refusal(graph, &body), None);

        body.edges[3].predicate = Some(EdgePredicate(serde_json::json!({"verdict": "approve"})));
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(if_predicate_outside_the_closed_set(
                "plan",
                "review",
                graph,
                &PredicateError::Unknown("verdict".to_owned()).to_string(),
            ))
        );
        assert_eq!(
            graph_body_walk_refusal(graph, &body).as_deref(),
            Some(
                format!(
                    "the `if` edge from `plan` to `review` in graph `{graph}` has a predicate \
                     outside the closed set: `verdict` is not in the closed set \
                     (all_changed_paths_match, any_changed_path_matches, verify, item_kind, \
                     item_tag, all, any, not)"
                )
                .as_str()
            )
        );
    }

    /// W4 fires after W1 to W3: a forward `fails` is named first; once mended, the predicate.
    #[test]
    fn w4_fires_after_the_loop_rules() {
        let (graph, mut body) = body();
        let (plan, review) = (id_of(&body, "plan"), id_of(&body, "review"));
        let mut guarded = edge(graph, plan, review, EdgeKind::If);
        guarded.predicate = Some(EdgePredicate(serde_json::json!({"verify": "maybe"})));
        body.edges.push(guarded);
        body.edges.push(edge(graph, plan, review, EdgeKind::Fails));
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(loop_edge_runs_forward(
                EdgeKind::Fails,
                "plan",
                "review",
                graph
            ))
        );
        body.edges.pop();
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(if_predicate_outside_the_closed_set(
                "plan",
                "review",
                graph,
                &PredicateError::BadValue {
                    key: "verify",
                    want: "\"passed\" or \"failed\""
                }
                .to_string(),
            ))
        );
    }

    // ---- MOD-138 M3: W5, a back `asks_you` beside another `asks_you` (plan D8, Q-3) ----

    /// D8 (W5): a node with a back `asks_you` edge beside a forward one, or beside a second back
    /// one, is refused naming the node.
    #[test]
    fn w5_a_back_asks_you_beside_another_asks_you_is_refused() {
        let (graph, mut body) = bare(&["a", "b", "c"]);
        let (a, b, c) = (id_of(&body, "a"), id_of(&body, "b"), id_of(&body, "c"));
        let chain = vec![
            edge(graph, a, b, EdgeKind::Next),
            edge(graph, b, c, EdgeKind::Next),
        ];
        for (node, asks) in [("b", [(b, a), (b, c)]), ("c", [(c, a), (c, b)])] {
            body.edges.clone_from(&chain);
            body.edges.extend(
                asks.iter()
                    .map(|&(from, to)| edge(graph, from, to, EdgeKind::AsksYou)),
            );
            assert_eq!(
                graph_body_walk_refusal(graph, &body),
                Some(back_asks_you_beside_another_asks_you(node, graph)),
                "{node}: forward plus back, then back plus back"
            );
        }
        assert_eq!(
            graph_body_walk_refusal(graph, &body).as_deref(),
            Some(
                format!(
                    "phase `c` in graph `{graph}` has a back `asks_you` edge beside another \
                     `asks_you` edge; one answer cannot take both, so a back `asks_you` edge \
                     must be its node's only `asks_you` edge: split the node"
                )
                .as_str()
            )
        );
    }

    /// W5 leaves alone what the `asks_you` stop answers: two forward `asks_you` edges out of one
    /// node, and a single back one.
    #[test]
    fn w5_forward_asks_you_edges_or_a_single_back_one_pass() {
        let (graph, mut body) = bare(&["a", "b", "c"]);
        let (a, b, c) = (id_of(&body, "a"), id_of(&body, "b"), id_of(&body, "c"));
        body.edges = vec![
            edge(graph, a, b, EdgeKind::AsksYou),
            edge(graph, a, c, EdgeKind::AsksYou),
        ];
        assert_eq!(graph_body_walk_refusal(graph, &body), None, "two forward");
        body.edges = vec![
            edge(graph, a, b, EdgeKind::Next),
            edge(graph, b, c, EdgeKind::Next),
            edge(graph, c, a, EdgeKind::AsksYou),
        ];
        assert_eq!(graph_body_walk_refusal(graph, &body), None, "one back");
    }

    /// W5 counts no `asks_you` edge on a palette node or past the slice, as the walk counts none.
    #[test]
    fn w5_skips_palette_and_stray_asks_you_edges() {
        let walk_node = |name, palette| WalkNode { name, palette };
        let nodes = [
            walk_node("a", false),
            walk_node("b", false),
            walk_node("p", true),
        ];
        let walk_edge = |from, to, kind| WalkEdge { from, to, kind };
        let edges = [
            walk_edge(0, 1, EdgeKind::Next),
            walk_edge(1, 0, EdgeKind::AsksYou),
            walk_edge(1, 2, EdgeKind::AsksYou),
            walk_edge(1, 9, EdgeKind::AsksYou),
        ];
        let graph = StepGraphId::new();
        assert_eq!(walk_refusal(graph, &nodes, &edges), None);
        let mut mixed = edges.to_vec();
        mixed.push(walk_edge(1, 0, EdgeKind::AsksYou));
        assert_eq!(
            walk_refusal(graph, &nodes, &mixed),
            Some(back_asks_you_beside_another_asks_you("b", graph)),
            "two back edges to one target still count twice"
        );
    }

    /// W5 fires after W1 to W3 and before W4: a forward `fails` is named first; once mended, the
    /// mixed node; once split, the `if` predicate.
    #[test]
    fn w5_fires_after_the_loop_rules_and_before_w4() {
        let (graph, mut body) = body();
        let (plan, implement, review) = (
            id_of(&body, "plan"),
            id_of(&body, "implement"),
            id_of(&body, "review"),
        );
        let mut guarded = edge(graph, plan, review, EdgeKind::If);
        guarded.predicate = Some(EdgePredicate(serde_json::json!({"verify": "maybe"})));
        body.edges.push(guarded);
        body.edges
            .push(edge(graph, review, plan, EdgeKind::AsksYou));
        body.edges
            .push(edge(graph, review, implement, EdgeKind::AsksYou));
        body.edges.push(edge(graph, plan, review, EdgeKind::Fails));
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(loop_edge_runs_forward(
                EdgeKind::Fails,
                "plan",
                "review",
                graph
            ))
        );
        body.edges.pop();
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(back_asks_you_beside_another_asks_you("review", graph))
        );
        body.edges.pop();
        assert_eq!(
            graph_body_walk_refusal(graph, &body),
            Some(if_predicate_outside_the_closed_set(
                "plan",
                "review",
                graph,
                &PredicateError::BadValue {
                    key: "verify",
                    want: "\"passed\" or \"failed\""
                }
                .to_string(),
            ))
        );
    }

    // ---- MOD-138 D7: default_edges_follow (blueprint §1.5) ----

    type Shape = (PhaseId, PhaseId, EdgeKind, Option<i32>, bool);

    fn shapes(edges: &[StepGraphEdge]) -> Vec<Shape> {
        edges
            .iter()
            .map(|edge| {
                (
                    edge.from,
                    edge.to,
                    edge.kind,
                    edge.loop_limit,
                    edge.predicate.is_none(),
                )
            })
            .collect()
    }

    /// `body()`'s phases (`plan@0`, `implement@1`, `review@2`) under their default edges.
    fn defaulted() -> (Vec<StepGraphPhase>, Vec<StepGraphEdge>) {
        let (_, body) = body();
        let phases: Vec<StepGraphPhase> = body.nodes.into_iter().map(|node| node.phase).collect();
        let edges = default_edges(&phases, EdgeId::new);
        (phases, edges)
    }

    /// The writes a per-row writer makes, each as its `after_phases`: append `docs@3`, move
    /// `plan` to 5, rename `review`, delete `implement`, and change `implement`'s retry limit.
    fn writes(before: &[StepGraphPhase]) -> Vec<(&'static str, Vec<StepGraphPhase>)> {
        let mut append = before.to_vec();
        let mut docs = before[0].clone();
        docs.id = PhaseId::new();
        docs.position = 3;
        docs.name = "docs".to_owned();
        append.push(docs);
        let mut moved = before.to_vec();
        moved[0].position = 5;
        let mut renamed = before.to_vec();
        renamed[2].name = "check".to_owned();
        let deleted: Vec<StepGraphPhase> = before
            .iter()
            .filter(|phase| phase.name != "implement")
            .cloned()
            .collect();
        let mut retried = before.to_vec();
        retried[1].retry_limit = 4;
        vec![
            ("append", append),
            ("move", moved),
            ("rename review", renamed),
            ("delete implement", deleted),
            ("retry limit", retried),
        ]
    }

    /// A default-edged graph is default-edged after each write, under fresh ids.
    #[test]
    fn follow_rederives_a_default_graph() {
        let (before, edges) = defaulted();
        for (write, after) in writes(&before) {
            let followed = default_edges_follow(&before, &edges, &after, EdgeId::new).expect(write);
            assert_eq!(
                shapes(&followed),
                shapes(&default_edges(&after, EdgeId::new)),
                "{write}"
            );
            assert!(
                followed
                    .iter()
                    .all(|edge| edges.iter().all(|old| old.id != edge.id)),
                "{write}: minted"
            );
        }
    }

    /// Authored edges (the default ones plus an `asks_you`) are left alone on every write.
    #[test]
    fn follow_leaves_an_authored_graph_alone() {
        let (before, mut edges) = defaulted();
        let graph = before[0].graph_id;
        edges.push(edge(graph, before[2].id, before[0].id, EdgeKind::AsksYou));
        for (write, after) in writes(&before) {
            assert_eq!(
                default_edges_follow(&before, &edges, &after, EdgeId::new),
                None,
                "{write}"
            );
        }
        let mut limited = defaulted();
        limited.1[2].loop_limit = Some(9);
        assert_eq!(
            default_edges_follow(&limited.0, &limited.1, &limited.0, EdgeId::new),
            None,
            "a hand-set loop limit is authored"
        );
    }

    /// F12: a write that moves no default edge (renaming `implement` while `review` still loops
    /// to that phase id; a column the rule does not read) answers `None`.
    #[test]
    fn follow_is_none_when_nothing_moves() {
        let (before, edges) = defaulted();
        let mut renamed = before.clone();
        renamed[1].name = "build".to_owned();
        assert_eq!(
            default_edges_follow(&before, &edges, &renamed, EdgeId::new),
            None
        );
        let mut widened = before.clone();
        widened[1].fan_out = 3;
        widened[1].split = Split::Compete;
        assert_eq!(
            default_edges_follow(&before, &edges, &widened, EdgeId::new),
            None
        );
        let mut reordered = edges.clone();
        reordered.reverse();
        assert_eq!(
            default_edges_follow(&before, &reordered, &renamed, EdgeId::new),
            None,
            "a multiset: the stored order is not the rule's"
        );
    }

    /// A palette node has no edges (MOD-137 rule e), so the rule leaves it out: appending one
    /// moves nothing, a graph holding one is still default-edged, and a phase after it chains
    /// past it.
    #[test]
    fn follow_leaves_palette_phases_out() {
        let (before, edges) = defaulted();
        let phase_at = |position: i32, name: &str| {
            let mut phase = before[0].clone();
            phase.id = PhaseId::new();
            phase.position = position;
            phase.name = name.to_owned();
            phase
        };
        let mut spare = phase_at(3, "spare");
        spare.palette = true;
        let mut with_spare = before.clone();
        with_spare.push(spare.clone());
        assert_eq!(
            default_edges_follow(&before, &edges, &with_spare, EdgeId::new),
            None,
            "appending a palette phase moves no edge"
        );
        let docs = phase_at(4, "docs");
        let mut with_docs = with_spare.clone();
        with_docs.push(docs.clone());
        let followed = default_edges_follow(&with_spare, &edges, &with_docs, EdgeId::new)
            .expect("a graph holding a palette phase is still default-edged");
        let mut linear = before.clone();
        linear.push(docs.clone());
        assert_eq!(
            shapes(&followed),
            shapes(&default_edges(&linear, EdgeId::new)),
            "`review → docs` chains past `spare`"
        );
        assert!(
            followed
                .iter()
                .all(|edge| edge.from != spare.id && edge.to != spare.id),
            "no edge on the palette phase"
        );
        let mut flipped = with_spare.clone();
        flipped[3].palette = false;
        assert_eq!(
            default_edges_follow(&with_spare, &edges, &flipped, EdgeId::new).map(|e| shapes(&e)),
            Some(shapes(&default_edges(&flipped, EdgeId::new))),
            "a phase leaving the palette is chained in"
        );
    }
}
