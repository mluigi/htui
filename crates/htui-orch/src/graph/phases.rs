//! The `phases` topic of `graph`.

use super::*;

/// One phase of the live graph, with every §4.1 chain walked (`docs/ANA-2.md:281-288`).
#[expect(
    clippy::too_many_arguments,
    reason = "every one of them is a rung some chain reads; a struct for them would be named once \
              and read once"
)]
pub(super) async fn snapshot_phase<G: GraphSource>(
    source: &G,
    row: &ResolvedPhase,
    position: i32,
    project: ProjectId,
    settings: &ProjectSettings,
    app: &BTreeMap<String, Value>,
    box_id: BoxId,
    mode: RunMode,
) -> std::result::Result<SnapshotPhase, ResolveError> {
    let (phase, rung_one) = (&row.phase, row.agents.as_slice());
    let isolation = phase.isolation.unwrap_or(settings.default_isolation);
    if isolation == Isolation::Local && phase.fan_out > 1 {
        return Err(ResolveError::LocalFanOut {
            phase: phase.name.clone(),
            fan_out: phase.fan_out,
        });
    }
    if phase.name == "review" && phase.fan_out > 1 {
        return Err(ResolveError::ReviewFanOut {
            phase: phase.name.clone(),
            fan_out: phase.fan_out,
        });
    }

    // MOD-143 S8: a subgraph node runs no session: no candidate, no judge, and no template read.
    // Its child graph is frozen by `freeze_subgraphs` once the parent resolved.
    let subgraph = phase.subgraph_graph_id.is_some();
    let version = match phase.template_version {
        _ if subgraph => 0,
        Some(pinned) => pinned,
        None => {
            source
                .prompt_template(project, &phase.template_name, None)
                .await?
                .ok_or_else(|| ResolveError::NoTemplate {
                    phase: phase.name.clone(),
                    name: phase.template_name.clone(),
                    project,
                })?
                .version
        }
    };

    Ok(SnapshotPhase {
        position,
        name: phase.name.clone(),
        fan_out: phase.fan_out,
        gate: phase.gate,
        gate_effective: effective_gate(mode, phase.gate, phase.gate_hard),
        gate_hard: phase.gate_hard,
        retry_limit: phase.retry_limit,
        input_kinds: phase.input_kinds.clone(),
        output_kind: phase.output_kind.clone(),
        isolation,
        command_queue: phase.command_queue,
        verify_command: phase.verify_command.clone(),
        // MOD-141 M2 D3: the phase rung first (a positive column), then the project, the app and
        // two hours. A NULL column resolves exactly as before, so no digest moves.
        deadline_seconds: Some(
            phase
                .deadline_seconds
                .filter(|seconds| *seconds > 0)
                .and_then(|seconds| u32::try_from(seconds).ok())
                .or(settings.step_deadline_seconds)
                .or_else(|| app_u32(app, "step_deadline_seconds"))
                .unwrap_or(DEFAULT_DEADLINE_SECONDS),
        ),
        template: SnapshotTemplate {
            name: phase.template_name.clone(),
            version,
        },
        token_budget: phase
            .token_budget
            .filter(|n| *n > 0)
            .or_else(|| settings.token_budget.filter(|n| *n > 0))
            .or_else(|| app_i32(app, "token_budget")),
        candidates: if subgraph {
            Vec::new()
        } else {
            candidates(source, phase, rung_one, settings, box_id).await?
        },
        // MOD-141 M2 D3: the phase's judge with its own model, else the project's with none;
        // `None` means human selection (§4.5).
        judge: match phase
            .judge_agent_id
            .map(|id| (id, phase.judge_model.clone()))
            .or_else(|| settings.judge_agent_id.map(|id| (id, None)))
        {
            _ if subgraph => None,
            None => None,
            Some((id, model)) => Some(SnapshotJudge {
                agent_id: id,
                agent_name: agent_name(source, &phase.name, id).await?,
                model,
                template: judge_template(source, project).await?,
            }),
        },
        // MOD-26 D9 (B-18): `resolve` binds the persona after this call, where the snapshot's
        // persona list is built.
        persona: None,
        // MOD-138 D1: a live row is a `step`; `expand_divide` assigns `planner` and `integrate`.
        // MOD-143 S8: a row naming a subgraph graph is a `subgraph` node.
        role: if subgraph {
            NodeRole::Subgraph
        } else {
            NodeRole::Step
        },
        palette: phase.palette,
        plan_scope: phase.plan_scope,
        divide: (phase.split == Split::Divide).then(|| divide_block(phase, &row.parts)),
        subgraph: None,
        mcp: Vec::new(),
        commands: Vec::new(),
        env: Vec::new(),
    })
}

/// MOD-138 D1, D11: a `divide` row's frozen block, its seven columns as stored and its
/// `phase_part` rows by `position`.
pub(super) fn divide_block(phase: &StepGraphPhase, parts: &[PhasePart]) -> SnapshotDivide {
    let mut parts: Vec<&PhasePart> = parts.iter().collect();
    parts.sort_by_key(|part| part.position);
    SnapshotDivide {
        planner: SnapshotSeat {
            agent_id: phase.planner_agent_id,
            model: phase.planner_model.clone(),
            persona_id: phase.planner_persona_id,
        },
        integrate: SnapshotSeat {
            agent_id: phase.integrate_agent_id,
            model: phase.integrate_model.clone(),
            persona_id: phase.integrate_persona_id,
        },
        max_parts: phase.max_parts,
        default_parts: parts
            .into_iter()
            .map(|part| SnapshotPart {
                position: part.position,
                key: part.key.clone(),
                title: part.title.clone(),
                brief: part.brief.clone(),
                owned_paths: part.owned_paths.clone(),
                acceptance: part.acceptance.clone(),
                agent_id: part.agent_id,
                model: part.model.clone(),
                persona_id: part.persona_id,
            })
            .collect(),
    }
}

/// ANA-2 §4.1's candidate chain (`docs/ANA-2.md:288`), all four rungs.
///
/// Rung 1 is `phase_agent` in `position` order; rung 2 is `project.settings.default_agent_id`;
/// rung 3 is "the single enabled agent on the box" — exactly one `agent` with `enabled` whose
/// `agent_box` row on `box_id` is `enabled` (plan D62) — read through
/// [`GraphSource::agent_boxes`], and asked only when rung 2 is silent, so a project default is never
/// overridden by the box. Rung 4 is the refusal. Rungs 2 and 3 model the candidate on the agent's
/// `default_model`, else its first `models` entry; an agent that names neither is not a candidate.
/// A phase that reaches rung 4 is a named refusal and never a silent empty walk.
pub(super) async fn candidates<G: GraphSource>(
    source: &G,
    phase: &StepGraphPhase,
    rung_one: &[PhaseAgent],
    settings: &ProjectSettings,
    box_id: BoxId,
) -> std::result::Result<Vec<SnapshotCandidate>, ResolveError> {
    // `ResolvedGraph` already carries the phase's `phase_agent` rows on backends that hold the
    // table; asking the source again is how a backend that answers them separately (or a fake that
    // stands them in) gets its say.
    let mut rows = source.phase_agents(phase.id).await?;
    if rows.is_empty() {
        rows = rung_one.to_vec();
    }
    rows.sort_by_key(|row| row.position);

    if !rows.is_empty() {
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(SnapshotCandidate {
                agent_id: row.agent_id,
                agent_name: agent_name(source, &phase.name, row.agent_id).await?,
                model: row.model,
            });
        }
        return Ok(out);
    }

    let Some(id) = settings.default_agent_id else {
        return rung_three(source, phase, box_id).await;
    };
    let agent = source
        .agent(id)
        .await?
        .ok_or_else(|| ResolveError::NoAgentRow {
            phase: phase.name.clone(),
            agent: id,
        })?;
    // `SnapshotCandidate.model` is not nullable: a candidate the engine cannot name a model for is
    // not a candidate, so the project default falls through to rung 4 rather than to an empty
    // string the driver would then be handed.
    let model = agent
        .default_model
        .clone()
        .or_else(|| agent.models.first().cloned())
        .ok_or_else(|| ResolveError::NoCandidate {
            phase: phase.name.clone(),
        })?;
    Ok(vec![SnapshotCandidate {
        agent_id: agent.id,
        agent_name: agent.name,
        model,
    }])
}

/// Rung 3 (plan D62): the one enabled agent whose `agent_box` row on `box_id` is enabled, else
/// rung 4's [`ResolveError::NoCandidate`].
///
/// "Single" is literal: two enabled agents on the box are ambiguous and nothing is guessed. A box
/// row naming an agent the registry does not hold, or one that is disabled, is not counted.
pub(super) async fn rung_three<G: GraphSource>(
    source: &G,
    phase: &StepGraphPhase,
    box_id: BoxId,
) -> std::result::Result<Vec<SnapshotCandidate>, ResolveError> {
    let refused = || ResolveError::NoCandidate {
        phase: phase.name.clone(),
    };
    let mut enabled = Vec::new();
    for row in source.agent_boxes(box_id).await? {
        if !row.enabled {
            continue;
        }
        if let Some(agent) = source.agent(row.agent_id).await?
            && agent.enabled
        {
            enabled.push(agent);
        }
    }
    let [agent] = <[Agent; 1]>::try_from(enabled).map_err(|_| refused())?;
    let model = agent
        .default_model
        .clone()
        .or_else(|| agent.models.first().cloned())
        .ok_or_else(refused)?;
    Ok(vec![SnapshotCandidate {
        agent_id: agent.id,
        agent_name: agent.name,
        model,
    }])
}

/// The latest `judge` template of the project, pinned beside the judged phase at run creation
/// (plan D53; ANA-5's table, `:1862`). `None` when the project holds no `judge` template: that is
/// not a refusal, because `None` already means "the latest at judge time" for a snapshot written
/// before milestone 4.
pub(super) async fn judge_template<G: GraphSource>(
    source: &G,
    project: ProjectId,
) -> std::result::Result<Option<SnapshotTemplate>, ResolveError> {
    Ok(source
        .prompt_template(project, "judge", None)
        .await?
        .map(|row| SnapshotTemplate {
            name: row.name,
            version: row.version,
        }))
}

/// `agent.name`, denormalised onto the snapshot so an offline reader needs no registry (§5.1).
pub(super) async fn agent_name<G: GraphSource>(
    source: &G,
    phase: &str,
    id: AgentId,
) -> std::result::Result<String, ResolveError> {
    source
        .agent(id)
        .await?
        .map(|agent| agent.name)
        .ok_or_else(|| ResolveError::NoAgentRow {
            phase: phase.to_owned(),
            agent: id,
        })
}
