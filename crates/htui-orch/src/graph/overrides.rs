//! The `overrides` topic of `graph`.

use super::*;

/// `<item.key>-override`: a clone deep over `step_graph_phase` **and** over the source phases'
/// own attachments (ANA-22 §2, MOD-9 D80), written with `is_override` set.
///
/// Every phase-level `skill_binding` of a source phase is copied onto that phase's clone through
/// `set_skill_binding`, so the override's steps bind what the original's would. Project and
/// global attachments are not copied: they apply to the clone already, and a copy would be a
/// second row at the same level.
///
/// A source attachment that writer would refuse (D78's chain: a qualified glob naming a repo the
/// project no longer has (D79), a negative position, a pin naming no version, ...) is caught
/// **before** anything is written (D96): every copy is run through [`check_attachment`] first, so
/// such a row refuses the clone whole and leaves no orphan graph; the user fixes the attachment
/// and clones again.
///
/// Each source phase's `phase_agent` and `phase_part` rows are re-keyed to the cloned phase
/// (MOD-37 R-6), and the source graph's edges are copied, remapped onto the cloned phases with
/// fresh edge ids (MOD-137 D13), so the clone is deep over `step_graph_phase`, `phase_agent`,
/// `phase_part`, `step_graph_edge` and the phase attachments alike. The source may be a graph of
/// any scope the item may use (MOD-138 D12); the clone is always created in the item's project
/// (an override stays project-only), and a workspace or library phase carries no phase
/// attachment to copy. All of it but the attachments
/// is written by one [`WriteStore::replace_graph`] (revision 0 → 1 on a first override), whose
/// pure refusals ([`graph_body_shape_refusal`], [`graph_body_topology_refusal`],
/// [`graph_body_walk_refusal`]) are decided before the graph row is created.
///
/// What a failure after that leaves: the `<key>-override` graph row, which no item names yet —
/// empty when `replace_graph` refused it (a stale revision, a persona or agent row gone),
/// whole when an attachment copy failed or the item moved before its repoint (with the
/// attachments copied so far). Calling again adopts that orphan: a graph of the item's project
/// holding the name, marked `is_override` and named by no item, is the clone's target —
/// `replace_graph` at its revision, fresh phase ids, then the repoint — rather than a second
/// `create_step_graph` the `(scope, name)` unique would refuse for ever. A graph holding the name
/// that is no override, or that an item runs under, refuses with a `Constraint` naming it.
///
/// A second call on an item whose `step_graph_id` already names its override (`is_override`
/// **and** named `<key>-override`; an override by another name refuses) re-clones **from
/// the kind's default graph** (the override is never a source) into the same graph through one
/// `replace_graph`, with fresh phase and edge ids, and leaves `item.step_graph_id` alone (ANA-2
/// `:317-320`, MOD-137 D13). The previous clone's phases go with their candidates, parts, edges
/// and attachments; no `update_item` runs, so `item.version` does not move.
///
/// # Errors
/// [`ResolveError::NoGraph`] when the item resolves to no graph; [`ResolveError::Store`] for the
/// store's own refusals, including a `Constraint` when the item's `version` has moved under the
/// caller, and, before any write, a `Constraint` carrying [`check_attachment`]'s sentence when a
/// source phase attachment would be refused by `set_skill_binding` (for a stale `<repo>:` glob,
/// [`glob_names_unknown_repo`](htui_core::store::glob_names_unknown_repo)'s), or a `NotFound` for
/// an attachment whose skill is gone. Before any write too, a `Constraint` carrying
/// `replace_graph`'s own sentence for a body it would refuse on its face, one for an item running
/// under an override that is not its own, one for a `<key>-override` name already taken (see
/// above), and one when the source graph's edges name a phase its phase rows did not answer (it
/// moved while being read: override again). After the graph row exists, a `Constraint` when the
/// override graph moved between the read and the write (`replace_graph`'s `Stale`) or the item
/// moved before its repoint; both say "override again", which adopts or re-clones the graph.
pub async fn override_graph<S: WriteStore, G: GraphSource>(
    store: &S,
    source: &G,
    item: &Item,
) -> std::result::Result<StepGraph, ResolveError> {
    let resolved = source
        .resolve_graph(item.id)
        .await?
        .ok_or(ResolveError::NoGraph(item.id))?;
    let name = format!("{}-override", item.key);
    // MOD-137 D13: the item already runs under its own override, so this call re-clones it. An
    // override by another name is not the item's own, and re-cloning it would rename and
    // overwrite whatever it is (review C-L1).
    let reclone = resolved.graph.is_override && item.step_graph_id == Some(resolved.graph.id);
    if reclone && resolved.graph.name != name {
        return Err(ResolveError::Store(StoreError::Constraint(format!(
            "item {} runs under override graph `{}`, not its own `{name}`",
            item.key, resolved.graph.name
        ))));
    }

    // The clone's source: the kind's default graph on a re-override (the override is never a
    // source), else the graph the item runs under. Either is read whole through one
    // `graph_body` — rows, candidates, parts and edges together; `resolved` only says which graph
    // (review C-L3).
    let source_graph = if reclone {
        store
            .item_kinds(item.project_id)
            .await?
            .into_iter()
            .find(|kind| kind.id == item.kind_id)
            .ok_or(ResolveError::NoGraph(item.id))?
            .default_graph_id
    } else {
        resolved.graph.id
    };
    let GraphBody {
        graph: source_row,
        nodes: rows,
        edges: source_edges,
    } = store
        .graph_body(source_graph)
        .await?
        .ok_or(ResolveError::NoGraph(item.id))?;
    let source_name = source_row.name;
    // MOD-130 M1 T4 (blueprint B9): the workflow's target, which the clone keeps.
    let source_target = source_row.target_id;

    // D96 (F-H): every source phase attachment must pass `set_skill_binding`'s whole rule chain
    // (D78's `check_attachment`) before the clone writes anything, so a row the writer would refuse
    // (a stale `<repo>:` glob, a negative position, a pin naming no version) refuses the clone
    // whole and leaves no orphan graph.
    let sources: Vec<PhaseId> = rows.iter().map(|node| node.phase.id).collect();
    let phase_rows: Vec<Binding> = store
        .skill_bindings(BindingHome::Project(item.project_id))
        .await?
        .into_iter()
        .filter(|binding| {
            binding
                .phase_id
                .is_some_and(|phase| sources.contains(&phase))
        })
        .collect();
    // MOD-127 M2: `skill_bindings` lists both kinds and each row carries its kind in `target`
    // (M3 D1). A server attachment is copied like a skill's, under its own kind, so a
    // phase-level server attachment follows the phase into the clone (the plan had it left behind:
    // a clone that dropped it would run its phase without a server the source's did); a target
    // found in neither table is the `NotFound` the writer would answer. Commands and env presets
    // (M3 D5) are copied the same way; their tables are read only when a row names one.
    let mut copies: Vec<(Binding, BindingRef)> = Vec::new();
    let mut skills = Vec::new();
    if !phase_rows.is_empty() {
        skills = store.skills().await?;
        let servers = store.mcp_servers().await?;
        let names_kind = |kind: BindingKind| {
            phase_rows
                .iter()
                .any(|binding| binding.target.kind() == kind)
        };
        let commands = if names_kind(BindingKind::Command) {
            store.commands().await?
        } else {
            Vec::new()
        };
        let presets = if names_kind(BindingKind::EnvPreset) {
            store.env_presets().await?
        } else {
            Vec::new()
        };
        for binding in phase_rows {
            let target = binding.target;
            let exists = match target {
                BindingRef::Skill(skill_id) => skills.iter().any(|skill| skill.id == skill_id),
                BindingRef::McpServer(server_id) => {
                    servers.iter().any(|server| server.id == server_id)
                }
                BindingRef::Command(command_id) => {
                    commands.iter().any(|command| command.id == command_id)
                }
                BindingRef::EnvPreset(preset_id) => {
                    presets.iter().any(|preset| preset.id == preset_id)
                }
            };
            if !exists {
                return Err(StoreError::NotFound {
                    entity: "skill",
                    id: target.as_uuid().to_string(),
                }
                .into());
            }
            copies.push((binding, target));
        }
    }
    if !copies.is_empty() {
        let repos: Vec<String> = store
            .repos(item.project_id)
            .await?
            .into_iter()
            .map(|repo| repo.name)
            .collect();
        let project_slug = store
            .project(item.project_id)
            .await?
            .map_or_else(|| item.project_id.to_string(), |project| project.slug);
        for (binding, target) in &copies {
            // A server, command or env preset has no name to quote in a pin sentence and no
            // versions: its chain refuses a pin whole, whatever this says.
            let (skill_name, versions): (&str, Vec<i32>) = match *target {
                BindingRef::Skill(skill_id) => (
                    skills
                        .iter()
                        .find(|skill| skill.id == skill_id)
                        .map_or("", |skill| skill.name.as_str()),
                    store
                        .skill_versions(skill_id)
                        .await?
                        .into_iter()
                        .map(|version| version.version)
                        .collect(),
                ),
                BindingRef::McpServer(_) | BindingRef::Command(_) | BindingRef::EnvPreset(_) => {
                    ("", Vec::new())
                }
            };
            // The copy's key names the cloned phase, which is minted only once the clone is
            // written. The key here names the source phase instead, and `phase_project` is the
            // project the writer will find for the cloned phase: the clone is a graph of
            // `item.project_id`. The phase id only feeds rule 2's sentence, which that fact keeps
            // from firing, exactly as it cannot fire for the copy.
            check_attachment(
                &BindingFacts {
                    key: BindingKey {
                        target: *target,
                        workspace: None,
                        project: Some(item.project_id),
                        item_kind: None,
                        phase: binding.phase_id,
                    },
                    phase_project: Some(item.project_id),
                    workspace_exists: true,
                    kind_project: None,
                    skill_name,
                    versions: &versions,
                    repos: &repos,
                    project_slug: &project_slug,
                    target_exists: true,
                },
                &Attachment::of(binding),
            )
            .map_err(|sentence| ResolveError::Store(StoreError::Constraint(sentence)))?;
        }
    }

    // The graph the clone is written into: the item's own override on a re-clone, else an
    // orphaned `<key>-override` an earlier call left (adopted, review C-M1), else a new graph.
    // The body is built before anything is written, so the target's id is known up front.
    let existing = if reclone {
        Some(resolved.graph.clone())
    } else {
        orphaned_override(store, item, &name).await?
    };
    let target_id = existing
        .as_ref()
        .map_or_else(StepGraphId::new, |graph| graph.id);
    // Old phase id → cloned phase id, in the source's order (D80).
    let cloned: Vec<(PhaseId, PhaseId)> =
        sources.iter().map(|&old| (old, PhaseId::new())).collect();
    let remap = |old: PhaseId| {
        cloned
            .iter()
            .find(|(from, _)| *from == old)
            .map(|&(_, id)| id)
    };
    let nodes: Vec<NodeBody> = rows
        .into_iter()
        .zip(&cloned)
        .map(|(node, &(_, id))| NodeBody {
            phase: StepGraphPhase {
                id,
                graph_id: target_id,
                ..node.phase
            },
            // The source phase's candidates and parts, re-keyed onto the clone (MOD-37 R-6).
            agents: node
                .agents
                .into_iter()
                .map(|agent| PhaseAgent {
                    phase_id: id,
                    ..agent
                })
                .collect(),
            parts: node
                .parts
                .into_iter()
                .map(|part| PhasePart {
                    phase_id: id,
                    ..part
                })
                .collect(),
        })
        .collect();
    // The source's edges, remapped onto the cloned phases with fresh ids (MOD-137 D13).
    let edges = source_edges
        .into_iter()
        .map(|edge| match (remap(edge.from), remap(edge.to)) {
            (Some(from), Some(to)) => Ok(StepGraphEdge {
                id: EdgeId::new(),
                graph_id: target_id,
                from,
                to,
                ..edge
            }),
            _ => Err(ResolveError::Store(StoreError::Constraint(format!(
                "graph `{source_name}` moved while it was being cloned; override again"
            )))),
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let description = format!("Per-item override of `{source_name}` for {}", item.key);
    let mut body = GraphBody {
        graph: existing.clone().unwrap_or_else(|| {
            // Stands in for the row `create_step_graph` answers until it does; the pure rules
            // below read only its id.
            let now = chrono::Utc::now();
            StepGraph {
                id: target_id,
                scope: GraphScope::Project(item.project_id),
                name: name.clone(),
                description: description.clone(),
                is_override: true,
                revision: 0,
                target_id: None,
                created_at: now,
                updated_at: now,
            }
        }),
        nodes,
        edges,
    };
    body.graph.name.clone_from(&name);
    body.graph.description.clone_from(&description);
    // `replace_graph`'s pure refusals (shape, then topology, then MOD-138 D9's walk), decided on
    // the body before the graph row is created, as D96 decides the attachments: a body the store
    // would refuse leaves no orphan behind (review C-M1).
    if let Some(sentence) = graph_body_shape_refusal(target_id, &body)
        .or_else(|| graph_body_topology_refusal(target_id, &body))
        .or_else(|| graph_body_walk_refusal(target_id, &body))
    {
        return Err(ResolveError::Store(StoreError::Constraint(sentence)));
    }
    let target = match existing {
        Some(graph) => graph,
        None => {
            let created = store
                .create_step_graph(NewStepGraph {
                    id: target_id,
                    scope: GraphScope::Project(item.project_id),
                    name: name.clone(),
                    description,
                    is_override: true,
                })
                .await?;
            body.graph = StepGraph {
                name: name.clone(),
                description: body.graph.description,
                ..created.clone()
            };
            created
        }
    };
    let clone = match store
        .replace_graph(target.id, target.revision, body)
        .await?
    {
        CasOutcome::Applied(applied) => applied.graph,
        CasOutcome::Stale(_) => {
            // The graph stays unpointed or the item's own, so a second call re-reads it: it
            // adopts what this one leaves or re-clones the item's own (review C-M1).
            let verb = if reclone { "re-cloned" } else { "cloned" };
            return Err(ResolveError::Store(StoreError::Constraint(format!(
                "override graph `{name}` moved while it was being {verb}; override again"
            ))));
        }
    };

    // MOD-130 M1 T4 (blueprint B9): `replace_graph` never writes `target_id`, so the clone takes
    // the source's target here; without it an override would move the item from the workflow's
    // pinned target to inherit. The clone mirrors the source exactly (R1): a re-clone of a
    // workflow set back to inherit clears the old pin. A refusal (the target was retired
    // meanwhile) leaves the orphan, as every other mid-clone failure does, and the next call
    // adopts it.
    let clone = if clone.target_id == source_target {
        clone
    } else {
        match store
            .set_graph_target(clone.id, clone.updated_at, source_target)
            .await?
        {
            CasOutcome::Applied(row) => row,
            CasOutcome::Stale(_) => {
                return Err(ResolveError::Store(StoreError::Constraint(format!(
                    "override graph `{name}` moved while its target was being copied; \
                     override again"
                ))));
            }
        }
    };

    // Every phase-level attachment of a source phase, onto its clone (D80). Project and global
    // rows apply to the clone already; a copy of them would be a second row at the same level.
    for (binding, target) in &copies {
        let Some(source) = binding.phase_id else {
            continue;
        };
        let Some(&(_, phase)) = cloned.iter().find(|(old, _)| *old == source) else {
            continue;
        };
        let key = BindingKey::phase(*target, item.project_id, phase);
        let copy = BindingChange::Attach(Attachment::of(binding));
        if let CasOutcome::Stale(_) = store.set_skill_binding(key, None, copy).await? {
            // A fresh phase id has no row; a `Stale` here is a store bug, said rather than hidden.
            return Err(ResolveError::Store(StoreError::Constraint(format!(
                "a skill attachment already sits on the cloned phase {phase}"
            ))));
        }
    }

    // A re-clone wrote into the graph the item already names: nothing to repoint, and the item's
    // version stays where it is (MOD-137 D13).
    if reclone {
        return Ok(clone);
    }

    // The item is repointed last, so a failure part-way through leaves an orphan graph rather than
    // an item naming a half-cloned one; the next call adopts that orphan (review C-M1).
    let outcome = store
        .update_item(
            item.id,
            item.version,
            ItemPatch {
                step_graph_id: Some(Some(clone.id)),
                author_id: item.created_by,
                reason: "graph_override".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await?;
    match outcome {
        UpdateOutcome::Updated(_) => Ok(clone),
        UpdateOutcome::Diverged { head, .. } => {
            Err(ResolveError::Store(StoreError::Constraint(format!(
                "item {} moved to version {} while an override graph was being cloned; override \
                 again",
                item.key, head.version
            ))))
        }
    }
}

/// The `<item.key>-override` graph an earlier [`override_graph`] left behind (review C-M1), or
/// `None` while the name is free.
///
/// The graph row is created before the clone's `replace_graph`, its attachment copies and the
/// item's repoint, so a failure in any of those leaves a graph holding the name that no item
/// names; the retry writes into it rather than tripping over the `(scope, name)` unique. A graph
/// holding the name that is no override, or that an item runs under, is not the clone's to write
/// over: a `Constraint` naming it.
///
/// Who runs under it is read item by item, since no seam method answers "the items naming this
/// graph". The scan only runs when the name is already taken — a retry, never the common path.
pub(super) async fn orphaned_override<S: WriteStore>(
    store: &S,
    item: &Item,
    name: &str,
) -> std::result::Result<Option<StepGraph>, ResolveError> {
    let Some(graph) = store
        .step_graphs(item.project_id)
        .await?
        .into_iter()
        .find(|graph| graph.name == name)
    else {
        return Ok(None);
    };
    if !graph.is_override {
        return Err(ResolveError::Store(StoreError::Constraint(format!(
            "graph `{name}` already exists and is not an override; rename it and override again"
        ))));
    }
    // Only an item of the graph's own project can name it: an override is always a project graph
    // and `check_graph` never offers one (MOD-137 D4; MOD-138 D12 kept overrides so), and
    // `items` narrows by `project_ids` alone; no store reads the workspace, so the nil id stands
    // in for the one the project may not even have.
    let scope = Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: vec![item.project_id],
    };
    for summary in store.items(&scope, &ItemFilter::default()).await? {
        let Some(other) = store.item(summary.id).await? else {
            continue;
        };
        if other.step_graph_id == Some(graph.id) && other.id == item.id {
            // The caller's copy of the item is older than the store's, which already runs under
            // this override: a call with the fresh item re-clones it.
            return Err(ResolveError::Store(StoreError::Constraint(format!(
                "item {} already runs under `{name}`; override again",
                item.key
            ))));
        }
        if other.step_graph_id == Some(graph.id) {
            return Err(ResolveError::Store(StoreError::Constraint(format!(
                "graph `{name}` already exists and item {} runs under it; rename it and override \
                 again",
                other.key
            ))));
        }
    }
    Ok(Some(graph))
}

/// Plan D63's two caps, in order: any phase above `max_fan_out` first, then the planned agent
/// count against `max_agents_per_run`. Both are refused before a run row exists (ANA-2
/// `:868-876`, "refused at admission … never silently truncated").
///
/// The planned count is `Σ fan_out` plus one for each *judged* phase, `fan_out > 1` with a judge
/// (OQ-1). A fanned-out phase with no judge is selected by a human and costs no agent. Retry
/// attempts are not counted, which is the recorded deviation from `:871-872`. A divided node
/// (MOD-139 M2 D8) counts its planner node as its planner agent (0 with none) plus its default
/// parts, and its integrate node as 1 ([`crate::divide::planned_sessions`]).
pub(super) fn check_fan_out_caps(
    phases: &[SnapshotPhase],
    settings: &SnapshotSettings,
) -> std::result::Result<(), ResolveError> {
    let max = settings.max_fan_out;
    if let Some(phase) = phases
        .iter()
        .find(|phase| u32::try_from(phase.fan_out).is_ok_and(|fan_out| fan_out > max))
    {
        return Err(ResolveError::FanOutCap {
            phase: phase.name.clone(),
            fan_out: phase.fan_out,
            max,
        });
    }

    let planned = crate::divide::planned_sessions(phases, None);
    let max = settings.max_agents_per_run;
    if planned > max {
        return Err(ResolveError::AgentCap { planned, max });
    }
    Ok(())
}
