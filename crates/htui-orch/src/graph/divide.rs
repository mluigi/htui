//! The `divide` topic of `graph`.

use super::*;

/// `"sha256:"` + hex over `serde_json::to_string` of the typed, borrowed `{ phases, edges }`
/// (MOD-138 D3): the digest a v2 snapshot's `topology` carries. The edges are read in the one
/// snapshot order ([`htui_core::model::edge_sort_key`]) whatever order they are handed in, so the
/// order cannot make two equal graphs differ (F13).
///
/// The rules of [`topology`] hold: never through `serde_json::Value` (finding 4; a predicate is
/// key-sorted by its own serialiser, F5), and the envelope (`v`, `graph`, `source`, `mode`,
/// `settings`, `scope`, `personas`, `memory`) is outside it.
///
/// # Errors
/// [`ResolveError::Store`] carrying the serialiser's own sentence, as [`topology`].
pub fn topology_v2(
    phases: &[SnapshotPhase],
    edges: &[SnapshotEdge],
) -> std::result::Result<String, ResolveError> {
    /// The digested shape; field order is the JSON's.
    #[derive(serde::Serialize)]
    struct TopologyV2<'a> {
        phases: &'a [SnapshotPhase],
        edges: Vec<&'a SnapshotEdge>,
    }
    let mut sorted: Vec<&SnapshotEdge> = edges.iter().collect();
    sorted.sort_by(|a, b| edge_sort_key(a, phases).cmp(&edge_sort_key(b, phases)));
    let json = serde_json::to_string(&TopologyV2 {
        phases: &without_picks(phases),
        edges: sorted,
    })
    .map_err(|err| {
        ResolveError::Store(StoreError::Constraint(format!(
            "the graph's nodes and edges do not serialise: {err}"
        )))
    })?;
    Ok(format!(
        "sha256:{}",
        htui_core::prompt::digest::sha256_hex(&json)
    ))
}

/// MOD-138 D11: each `divide` node `N` at position `p` becomes `N:plan` (role `planner`, position
/// `p`, `N`'s `plan_scope`) and `N` (role `integrate`, `p + 1`, `plan_scope: None`), both
/// carrying `N`'s `divide` block; every later position shifts by one; edges into `N` move to
/// `N:plan`, edges out of `N` stay on `N`, and a synthetic `N:plan → N` `next` joins them. The
/// edges come back in snapshot order. A graph with no `divide` node comes back as it went in.
///
/// `graph` names the graph in the refusal.
///
/// # Errors
/// [`ResolveError::InvalidGraph`] when `N:plan` is already a node's key.
pub fn expand_divide(
    graph: &str,
    phases: Vec<SnapshotPhase>,
    edges: Vec<SnapshotEdge>,
) -> std::result::Result<(Vec<SnapshotPhase>, Vec<SnapshotEdge>), ResolveError> {
    if phases.iter().all(|phase| phase.divide.is_none()) {
        return Ok((phases, edges));
    }
    let mut divided = Vec::new();
    for phase in phases.iter().filter(|phase| phase.divide.is_some()) {
        let planner = format!("{}{PLAN_SUFFIX}", phase.name);
        if phases.iter().any(|other| other.name == planner) {
            return Err(ResolveError::InvalidGraph {
                graph: graph.to_owned(),
                reason: format!(
                    "phase name `{planner}` is taken by the expansion of divide phase `{}`",
                    phase.name
                ),
            });
        }
        divided.push((phase.name.clone(), planner));
    }

    let mut out = Vec::with_capacity(phases.len() + divided.len());
    for phase in phases {
        let at = i32::try_from(out.len()).map_err(|_| {
            StoreError::Constraint(format!("graph `{graph}` has more nodes than i32"))
        })?;
        if phase.divide.is_some() {
            out.push(SnapshotPhase {
                position: at,
                name: format!("{}{PLAN_SUFFIX}", phase.name),
                role: NodeRole::Planner,
                ..phase.clone()
            });
            out.push(SnapshotPhase {
                position: at.saturating_add(1),
                role: NodeRole::Integrate,
                plan_scope: None,
                ..phase
            });
        } else {
            out.push(SnapshotPhase {
                position: at,
                ..phase
            });
        }
    }

    let mut edges: Vec<SnapshotEdge> = edges
        .into_iter()
        .map(|mut edge| {
            if let Some((_, planner)) = divided.iter().find(|(name, _)| *name == edge.to) {
                edge.to.clone_from(planner);
            }
            edge
        })
        .collect();
    edges.extend(divided.into_iter().map(|(name, planner)| SnapshotEdge {
        from: planner,
        to: name,
        kind: EdgeKind::Next,
        predicate: None,
        loop_limit: None,
    }));
    sort_snapshot_edges(&mut edges, &out);
    Ok((out, edges))
}

/// MOD-138 D9 over a snapshot, by node key: [`walk_refusal`] with `palette` from the node. An
/// edge naming a key no node holds is skipped, as [`graph_body_walk_refusal`] skips one.
pub(super) fn snapshot_walk_refusal(
    graph: StepGraphId,
    phases: &[SnapshotPhase],
    edges: &[SnapshotEdge],
) -> Option<String> {
    let nodes: Vec<WalkNode<'_>> = phases
        .iter()
        .map(|phase| WalkNode {
            name: &phase.name,
            palette: phase.palette,
        })
        .collect();
    let index = |key: &str| phases.iter().position(|phase| phase.name == key);
    let edges: Vec<WalkEdge> = edges
        .iter()
        .filter_map(|edge| {
            Some(WalkEdge {
                from: index(&edge.from)?,
                to: index(&edge.to)?,
                kind: edge.kind,
            })
        })
        .collect();
    walk_refusal(graph, &nodes, &edges)
}

/// MOD-26 D9: the name of the persona `row` binds, frozen once into `personas`. A `persona_id`
/// with no row is refused (unreachable under the FK and MemStore's write check) rather than
/// frozen un-narrowed.
pub(super) fn frozen_persona(
    row: &ResolvedPhase,
    personas: &mut Vec<SnapshotPersona>,
) -> std::result::Result<Option<String>, ResolveError> {
    let Some(id) = row.phase.persona_id else {
        return Ok(None);
    };
    let Some(persona) = &row.persona else {
        return Err(ResolveError::Store(StoreError::Constraint(
            references_no_row("step_graph_phase.persona_id", id, "persona"),
        )));
    };
    if !personas.iter().any(|frozen| frozen.name == persona.name) {
        personas.push(SnapshotPersona::freeze(persona).map_err(|err| {
            ResolveError::Store(StoreError::Constraint(format!(
                "persona `{}` does not serialise: {err}",
                persona.name
            )))
        })?);
    }
    Ok(Some(persona.name.clone()))
}
