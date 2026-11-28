//! The `refusals` topic of `graph`.

use super::*;

/// MOD-138 D10, D9: the live graph `resolve` read, judged before a phase is resolved.
///
/// An edge whose end is not a phase of the read is a graph that moved while it was being read
/// (the `override_graph` precedent): a `Constraint` saying so, so the caller starts again. Then
/// the shared validator's topology and walk rules over the same body `replace_graph` judges, so a
/// body the store would refuse at save is refused here with the same sentence.
pub(super) fn live_graph_refusal(
    graph: &StepGraph,
    rows: &[ResolvedPhase],
    edges: &[StepGraphEdge],
) -> std::result::Result<(), ResolveError> {
    let read = |id: PhaseId| rows.iter().any(|row| row.phase.id == id);
    if edges.iter().any(|edge| !read(edge.from) || !read(edge.to)) {
        return Err(ResolveError::Store(StoreError::Constraint(format!(
            "graph `{}` moved while it was being resolved; start the run again",
            graph.name
        ))));
    }
    let body = GraphBody {
        graph: graph.clone(),
        nodes: rows
            .iter()
            .map(|row| NodeBody {
                phase: row.phase.clone(),
                agents: row.agents.clone(),
                parts: row.parts.clone(),
            })
            .collect(),
        edges: edges.to_vec(),
    };
    match graph_body_topology_refusal(graph.id, &body)
        .or_else(|| graph_body_walk_refusal(graph.id, &body))
    {
        Some(reason) => Err(ResolveError::InvalidGraph {
            graph: graph.name.clone(),
            reason,
        }),
        None => Ok(()),
    }
}

/// MOD-138 D6: what M1 freezes but cannot walk, first refusal wins: (0) MOD-139 M2 D17, the first
/// planner node, in position order, whose divided node configures a planner agent (named by the
/// divided node; checked first, so it beats every other divided-node refusal); (1) MOD-139 M3 D10,
/// per planner node in position order, a divided node with no default parts (`NoParts`), then one
/// whose `plan_scope` is neither unset nor `parts` (`PlanScope`); (b) the first palette node. M2
/// lifted (c), the refusal of authored edges (D10): the readiness walker runs them; M3 lifted (a),
/// the refusal of every divided node: a default-parts node runs, refused only by what admission
/// would refuse ([`divide_refusal`]).
pub(super) fn not_yet_runnable(phases: &[SnapshotPhase]) -> std::result::Result<(), ResolveError> {
    let refuse = |node: &str, reason| {
        Err(ResolveError::NotYetRunnable {
            node: node.to_owned(),
            reason,
        })
    };
    if let Some(phase) = phases.iter().find(|phase| {
        phase.role == NodeRole::Planner
            && phase
                .divide
                .as_ref()
                .is_some_and(|divide| divide.planner.agent_id.is_some())
    }) {
        return refuse(
            crate::divide::divided_name(phase),
            NotRunnable::PlannerAgent,
        );
    }
    for phase in phases
        .iter()
        .filter(|phase| phase.role == NodeRole::Planner)
    {
        let name = crate::divide::divided_name(phase);
        if phase
            .divide
            .as_ref()
            .is_none_or(|divide| divide.default_parts.is_empty())
        {
            return refuse(name, NotRunnable::NoParts);
        }
        if !matches!(phase.plan_scope, None | Some(PlanScope::Parts)) {
            return refuse(name, NotRunnable::PlanScope);
        }
    }
    // MOD-143 S8: a guard; the validator refuses both at save.
    if let Some(phase) = phases.iter().find(|phase| {
        phase.role == NodeRole::Subgraph && (phase.split() != Split::None || phase.palette)
    }) {
        return refuse(&phase.name, NotRunnable::SubgraphSplit);
    }
    if let Some(phase) = phases.iter().find(|phase| phase.palette) {
        return refuse(&phase.name, NotRunnable::Palette);
    }
    Ok(())
}

/// MOD-145 P11: what the run's repos refuse, first refusal wins. With no live repo (`repos` is
/// `store.repos`, live only), the first graph row (`rows`) in position order with `needs_repo` set, palette
/// and subgraph rows exempt, and only a row the snapshot still carries (a child graph's rows are
/// read live, C29), is [`ResolveError::NeedsRepo`]. Otherwise each phase of `phases` in
/// position order (subgraph nodes run no tree), against each plain folder of `scope` in scope
/// order: a `shared_serialized` phase is [`ResolveError::FolderNeedsGit`], a `divide` node
/// (planner and integrate rows alike) [`ResolveError::FolderDivide`] named by the divided node,
/// and a phase that fans out over a folder it copies [`ResolveError::FolderFanOut`]. A `local`
/// phase that fans out never gets here: [`ResolveError::LocalFanOut`] refused it first.
pub(super) fn repo_refusal<'a>(
    rows: impl Iterator<Item = &'a StepGraphPhase>,
    phases: &[SnapshotPhase],
    repos: &[Repo],
    scope: &[RepoId],
) -> Option<ResolveError> {
    if repos.is_empty() {
        let mut needs: Vec<&StepGraphPhase> = rows
            .filter(|phase| {
                phase.needs_repo
                    && !phase.palette
                    && phase.subgraph_graph_id.is_none()
                    && phases.iter().any(|node| node.name == phase.name)
            })
            .collect();
        needs.sort_by_key(|phase| phase.position);
        return needs.first().map(|phase| ResolveError::NeedsRepo {
            phase: phase.name.clone(),
        });
    }
    let folders: Vec<&Repo> = scope
        .iter()
        .filter_map(|id| repos.iter().find(|repo| repo.id == *id))
        .filter(|repo| repo.vcs == Vcs::Folder)
        .collect();
    if folders.is_empty() {
        return None;
    }
    let mut nodes: Vec<&SnapshotPhase> = phases
        .iter()
        .filter(|phase| phase.role != NodeRole::Subgraph)
        .collect();
    nodes.sort_by_key(|phase| phase.position);
    for phase in nodes {
        for repo in &folders {
            let Ok(mode) = repo.vcs.isolation_for(phase.isolation) else {
                return Some(ResolveError::FolderNeedsGit {
                    phase: phase.name.clone(),
                    repo: repo.name.clone(),
                });
            };
            if phase.divide.is_some() {
                return Some(ResolveError::FolderDivide {
                    phase: crate::divide::divided_name(phase).to_owned(),
                    repo: repo.name.clone(),
                });
            }
            if phase.fan_out > 1 && mode == Isolation::Copy {
                return Some(ResolveError::FolderFanOut {
                    phase: phase.name.clone(),
                    repo: repo.name.clone(),
                    fan_out: phase.fan_out,
                });
            }
        }
    }
    None
}

/// MOD-139 M3 D10 (blueprint P-11): the first planner node, in position order, whose default
/// parts `divide::admission_refusal` refuses, as [`ResolveError::DivideRefused`] named by the
/// divided node. Run over the frozen snapshot (its settings and expanded phases), so resolve
/// refuses before any run exists what admission would refuse once one did.
pub(super) fn divide_refusal(snapshot: &GraphSnapshot) -> Option<ResolveError> {
    snapshot
        .phases
        .iter()
        .filter(|phase| phase.role == NodeRole::Planner)
        .find_map(|node| {
            let mut parts = node.divide.as_ref()?.default_parts.clone();
            parts.sort_by_key(|part| part.position);
            crate::divide::admission_refusal(snapshot, node, &parts).map(|reason| {
                ResolveError::DivideRefused {
                    node: crate::divide::divided_name(node).to_owned(),
                    reason,
                }
            })
        })
}

/// MOD-138 M2 D10 and blueprint A7, over every fanned-out node in position order, first refusal
/// wins: a node that reads its verdict (an outgoing `changes_requested` edge, the rule
/// `GraphSnapshot::reads_verdict` reads) is [`ResolveError::ReviewFanOut`], the plain error
/// `snapshot_phase`'s name check raises; a node with an outgoing `asks_you` or `fails` edge is
/// [`NotRunnable::FanOutEdge`].
pub(super) fn fan_out_edge_refusal(
    phases: &[SnapshotPhase],
    edges: &[SnapshotEdge],
) -> std::result::Result<(), ResolveError> {
    let mut fanned: Vec<&SnapshotPhase> = phases.iter().filter(|phase| phase.fan_out > 1).collect();
    fanned.sort_by_key(|phase| phase.position);
    for phase in fanned {
        let out = |kinds: &[EdgeKind]| {
            edges
                .iter()
                .any(|edge| edge.from == phase.name && kinds.contains(&edge.kind))
        };
        if out(&[EdgeKind::ChangesRequested]) {
            return Err(ResolveError::ReviewFanOut {
                phase: phase.name.clone(),
                fan_out: phase.fan_out,
            });
        }
        if out(&[EdgeKind::AsksYou, EdgeKind::Fails]) {
            return Err(ResolveError::NotYetRunnable {
                node: phase.name.clone(),
                reason: NotRunnable::FanOutEdge,
            });
        }
    }
    Ok(())
}

/// MOD-138 M3 D7, once the expansion passed the walk checks (so the forward edges are acyclic):
/// the first pair, in position order, of non-palette nodes that both resolved to
/// [`Isolation::Local`] and that neither reaches the other over forward edges (`next`, `if`, a
/// forward `asks_you`: [`forward_mask`], the walker's own split) is
/// [`ResolveError::LocalConcurrent`]. Such nodes can be live together, and `local` is one
/// working tree. The reachability is built here over the snapshot's node keys; an edge naming a
/// palette node or an unknown key is left out, as the walk leaves it out.
pub(super) fn local_concurrent_refusal(
    phases: &[SnapshotPhase],
    edges: &[SnapshotEdge],
) -> std::result::Result<(), ResolveError> {
    // MOD-143 S8: a subgraph node holds no tree of its own.
    let mut local: Vec<usize> = (0..phases.len())
        .filter(|&node| {
            !phases[node].palette
                && phases[node].role != NodeRole::Subgraph
                && phases[node].isolation == Isolation::Local
        })
        .collect();
    if local.len() < 2 {
        return Ok(());
    }
    local.sort_by_key(|&node| (phases[node].position, node));
    let nodes: Vec<WalkNode<'_>> = phases
        .iter()
        .map(|phase| WalkNode {
            name: &phase.name,
            palette: phase.palette,
        })
        .collect();
    let index = |key: &str| phases.iter().position(|phase| phase.name == key);
    let walk: Vec<WalkEdge> = edges
        .iter()
        .filter_map(|edge| {
            Some(WalkEdge {
                from: index(&edge.from)?,
                to: index(&edge.to)?,
                kind: edge.kind,
            })
        })
        .collect();
    let mut forward = vec![Vec::new(); phases.len()];
    for (edge, _) in walk
        .iter()
        .zip(forward_mask(&nodes, &walk))
        .filter(|(_, forward)| *forward)
    {
        forward[edge.from].push(edge.to);
    }
    // Every node each `local` node reaches over forward edges, itself included.
    let reached: Vec<Vec<bool>> = local
        .iter()
        .map(|&from| {
            let mut seen = vec![false; phases.len()];
            let mut queue = vec![from];
            seen[from] = true;
            while let Some(at) = queue.pop() {
                for &next in &forward[at] {
                    if !seen[next] {
                        seen[next] = true;
                        queue.push(next);
                    }
                }
            }
            seen
        })
        .collect();
    for (i, &first) in local.iter().enumerate() {
        for (j, &second) in local.iter().enumerate().skip(i + 1) {
            if !reached[i][second] && !reached[j][first] {
                return Err(ResolveError::LocalConcurrent {
                    first: phases[first].name.clone(),
                    second: phases[second].name.clone(),
                });
            }
        }
    }
    Ok(())
}
