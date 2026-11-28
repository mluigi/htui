//! The `freeze` topic of `graph`.

use super::*;

/// MOD-143 S8: freezes each subgraph node's child graph into `snapshot`, in position order, then
/// recomputes the parent's `topology` (the block is hashed through
/// [`GraphSnapshot::digest_view`]). Per node: a `planner` source is
/// [`NotRunnable::SubgraphPlanner`]; a child graph that is gone is [`ResolveError::InvalidGraph`]
/// ([`subgraph_graph_gone`]); a child graph holding a subgraph node is
/// [`NotRunnable::NestedSubgraph`]; otherwise the child is resolved by [`resolve_with`] for the
/// **parent's item** (its project's templates, default agent, memory and toolbox), a child refusal
/// raised as the parent's, and frozen with `scope: None` and no `integrate`: both are recomputed
/// per child run (S10).
///
/// # Errors
/// As above, and any [`ResolveError`] the child's own resolution raises.
pub(super) async fn freeze_subgraphs<S: htui_core::store::WorkerStore, G: GraphSource>(
    store: &S,
    source: &G,
    item: &Item,
    parent: &str,
    subgraphs: &[SubgraphRef],
    inputs: SubgraphInputs<'_>,
    snapshot: &mut GraphSnapshot,
) -> std::result::Result<(), ResolveError> {
    for node in subgraphs {
        if node.source == Some(SubgraphSource::Planner) {
            return Err(ResolveError::NotYetRunnable {
                node: node.node.clone(),
                reason: NotRunnable::SubgraphPlanner,
            });
        }
        let Some(child) = Box::pin(source.resolve_graph_by_id(node.graph)).await? else {
            return Err(ResolveError::InvalidGraph {
                graph: parent.to_owned(),
                reason: subgraph_graph_gone(&node.node),
            });
        };
        if child
            .phases
            .iter()
            .any(|row| row.phase.subgraph_graph_id.is_some())
        {
            return Err(ResolveError::NotYetRunnable {
                node: node.node.clone(),
                reason: NotRunnable::NestedSubgraph,
            });
        }
        let mut frozen = Box::pin(resolve_with(
            store,
            source,
            item,
            child,
            inputs.mode,
            inputs.app,
            None,
            inputs.box_id,
            inputs.workspace,
        ))
        .await?
        .snapshot;
        frozen.scope = None;
        frozen.integrate = BTreeMap::new();
        if let Some(phase) = snapshot
            .phases
            .iter_mut()
            .find(|phase| phase.name == node.node && phase.role == NodeRole::Subgraph)
        {
            phase.subgraph = Some(SnapshotSubgraph {
                graph: Box::new(frozen),
                source: node.source.unwrap_or(SubgraphSource::Children),
            });
        }
    }
    snapshot.topology = topology_v2(&snapshot.phases, &snapshot.edges)?;
    Ok(())
}

/// MOD-143 S10: the `NewRun` of one child run of `parent`'s subgraph step `step`, for item
/// `child`, over `frozen` (the node's [`SnapshotSubgraph::graph`]). The snapshot is `frozen` with
/// the per-item parts recomputed for the child: its scope (`crate::overlap::resolve` over the
/// child's `touched_paths` and its project's repos) and its `integrate`; `topology` is unchanged,
/// since neither is hashed. Mode, workspace, starter, target and driving box are the parent's
/// (`executing_box_id` in enqueue's shape: `None` when the target box drives); no batch; queued at
/// `now`.
///
/// # Errors
/// What [`crate::overlap::resolve`], [`repo_refusal`] and the `integrate` freeze refuse for the
/// child (an unknown touched repo, a repo-less project under a `needs_repo` phase, a folder a
/// phase cannot run over, a repo that cannot integrate); the store's own failures.
pub(crate) async fn child_run<S: htui_core::store::WorkerStore>(
    store: &S,
    frozen: &GraphSnapshot,
    parent: &htui_core::model::Run,
    step: &htui_core::model::RunStep,
    child: &Item,
    now: chrono::DateTime<chrono::Utc>,
) -> std::result::Result<htui_core::model::NewRun, ResolveError> {
    let repos = store.repos(child.project_id).await?;
    let (repo_scope, scope) = crate::overlap::resolve(child, &repos, &frozen.phases, None)?;
    // MOD-145 P11 (C29): the child graph's rows (for `needs_repo`, which the snapshot does not
    // carry) against the child's own scope; a graph gone since the freeze has no rows to read.
    let rows = store.phases(frozen.graph.id).await?;
    if let Some(refusal) = repo_refusal(rows.iter(), &frozen.phases, &repos, &repo_scope) {
        return Err(refusal);
    }
    let mut snapshot = frozen.clone();
    snapshot.scope = Some(scope);
    snapshot.integrate = Box::pin(frozen_integrate(
        store,
        child.project_id,
        &repo_scope,
        &child.key,
        &snapshot.phases,
    ))
    .await?;
    Ok(htui_core::model::NewRun {
        id: htui_core::model::RunId::new(),
        project_id: child.project_id,
        item_id: child.id,
        mode: parent.mode,
        target_box_id: parent.target_box_id,
        executing_box_id: parent
            .executing_box_id
            .filter(|driver| *driver != parent.target_box_id),
        started_by: parent.started_by,
        graph_snapshot: snapshot,
        repo_scope,
        queued_at: now,
        batch_id: None,
        workspace_id: parent.workspace_id,
        target: parent
            .target_id
            .zip(parent.target_source)
            .map(|(target, source)| htui_core::model::ResolvedTarget { target, source }),
        parent_run_id: Some(parent.id),
        parent_step_id: Some(step.id),
    })
}

/// MOD-127 M2 D6: the MCP servers every frozen node binds, written into `snapshot`: one
/// `GraphSource::bound_mcp_servers` read per live phase, scoped `{workspace, project, item_kind,
/// phase}`, shared by the node's expansion (a divided node's planner and integrate rows) and by
/// its judge (`SnapshotPhase::judge` is no node of its own). Each server is frozen once, by
/// content, ordered by name bytes then id; a node's `mcp` indexes that list and keeps the
/// resolver's order (name bytes), `off` winners included, inactive. MOD-127 M3 D8: the same three
/// reads per live phase freeze the commands (`bound_commands`, into `commands`) and the env
/// presets (`bound_env_presets`, into `env`) by the same rule.
///
/// `snapshot.toolbox` stays `None` when no node resolved a server, a command or a preset, so a
/// run with none serialises as before. The attachment is read; the secrets are not:
/// [`SnapshotMcpServer`] and [`SnapshotEnvPreset`] hold the secret **names**.
///
/// # Errors
/// The store's own failure from a read, as [`ResolveError::Store`]: the run does not start with a
/// silently empty set.
pub(super) async fn freeze_toolbox<G: GraphSource>(
    source: &G,
    item: &Item,
    workspace: Option<WorkspaceId>,
    live: &[(String, PhaseId)],
    snapshot: &mut GraphSnapshot,
) -> std::result::Result<(), ResolveError> {
    // One read of each kind per live phase, however many nodes its expansion made.
    let mut read: Vec<(Option<PhaseId>, PhaseToolbox)> = Vec::new();
    let mut per_node: Vec<usize> = Vec::with_capacity(snapshot.phases.len());
    for node in &snapshot.phases {
        let key = crate::divide::divided_name(node);
        let phase = live.iter().find(|(name, _)| name == key).map(|(_, id)| *id);
        if let Some(at) = read.iter().position(|(seen, _)| *seen == phase) {
            per_node.push(at);
            continue;
        }
        let scope = ResolveScope {
            workspace,
            project: item.project_id,
            item_kind: Some(item.kind_id),
            phase,
        };
        let bound = PhaseToolbox {
            servers: source.bound_mcp_servers(scope).await?,
            commands: source.bound_commands(scope).await?,
            presets: source.bound_env_presets(scope).await?,
        };
        per_node.push(read.len());
        read.push((phase, bound));
    }

    let servers = frozen_list(
        read.iter()
            .flat_map(|(_, bound)| &bound.servers)
            .map(|pick| SnapshotMcpServer::from(&pick.server)),
        |a, b| (a.name.as_bytes(), a.id.as_uuid()).cmp(&(b.name.as_bytes(), b.id.as_uuid())),
    );
    let commands = frozen_list(
        read.iter()
            .flat_map(|(_, bound)| &bound.commands)
            .map(|pick| SnapshotCommand::from(&pick.command)),
        |a, b| (a.name.as_bytes(), a.id.as_uuid()).cmp(&(b.name.as_bytes(), b.id.as_uuid())),
    );
    let presets = frozen_list(
        read.iter()
            .flat_map(|(_, bound)| &bound.presets)
            .map(|pick| SnapshotEnvPreset::from(&pick.preset)),
        |a, b| (a.name.as_bytes(), a.id.as_uuid()).cmp(&(b.name.as_bytes(), b.id.as_uuid())),
    );
    if servers.is_empty() && commands.is_empty() && presets.is_empty() {
        return Ok(());
    }
    for (node, at) in snapshot.phases.iter_mut().zip(per_node) {
        let bound = &read[at].1;
        node.mcp = bound
            .servers
            .iter()
            .filter_map(|pick| {
                let frozen = SnapshotMcpServer::from(&pick.server);
                servers
                    .iter()
                    .position(|server| *server == frozen)
                    .map(|server| McpPick {
                        server,
                        level: pick.level,
                        active: pick.active,
                    })
            })
            .collect();
        node.commands = bound
            .commands
            .iter()
            .filter_map(|pick| {
                let frozen = SnapshotCommand::from(&pick.command);
                commands
                    .iter()
                    .position(|command| *command == frozen)
                    .map(|index| TogglePick {
                        index,
                        level: pick.level,
                        active: pick.active,
                    })
            })
            .collect();
        node.env = bound
            .presets
            .iter()
            .filter_map(|pick| {
                let frozen = SnapshotEnvPreset::from(&pick.preset);
                presets
                    .iter()
                    .position(|preset| *preset == frozen)
                    .map(|index| TogglePick {
                        index,
                        level: pick.level,
                        active: pick.active,
                    })
            })
            .collect();
    }
    snapshot.toolbox = Some(SnapshotToolbox {
        servers,
        commands,
        env_presets: presets,
    });
    Ok(())
}

/// MOD-127 M3 D8: `frozen` deduplicated by content (first seen kept) and sorted by `order`, the
/// toolbox lists' order (name bytes, then id).
pub(super) fn frozen_list<T: PartialEq>(
    frozen: impl Iterator<Item = T>,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
) -> Vec<T> {
    let mut list: Vec<T> = Vec::new();
    for item in frozen {
        if !list.contains(&item) {
            list.push(item);
        }
    }
    list.sort_by(order);
    list
}

/// MOD-133 D3: how each repo of `scope` integrates, frozen for `GraphSnapshot::integrate`: one
/// entry per non-`local` repo, its mode (`repo.integrate`, else the project's default, read only
/// when some repo of the scope needs it) with its `remote_url` and `default_branch`. Scope order
/// decides which refusal is raised first.
///
/// MOD-133 M3 D4: a `pull_request` entry also freezes its run branch, `htui/item/<item_key>`.
/// Every phase prepares the run's whole scope, so every phase of `phases` must isolate
/// (`worktree` or `copy`) for its steps to reconcile into that branch.
///
/// # Errors
/// [`ResolveError::IntegrateRefused`] for an unreadable project default, a non-`local` repo with
/// no remote URL, or a `pull_request` repo with a phase that runs in place or an item key that is
/// no branch name; a missing `project` row is [`StoreError::NotFound`].
pub(super) async fn frozen_integrate<S: htui_core::store::WorkerStore>(
    store: &S,
    project: ProjectId,
    scope: &[RepoId],
    item_key: &str,
    phases: &[SnapshotPhase],
) -> std::result::Result<BTreeMap<RepoId, IntegrateSnapshot>, ResolveError> {
    let mut frozen = BTreeMap::new();
    if scope.is_empty() {
        return Ok(frozen);
    }
    let repos = store.repos(project).await?;
    let mut default: Option<std::result::Result<IntegrateMode, String>> = None;
    // MOD-145 P12: a folder integrates locally only (`chk_repo_git_fields`): no record, no run
    // branch, whatever the project's default says.
    for repo in scope
        .iter()
        .filter_map(|id| repos.iter().find(|repo| repo.id == *id))
        .filter(|repo| repo.vcs.is_git())
    {
        let mode = match repo.integrate {
            Some(mode) => mode,
            None => {
                if default.is_none() {
                    let settings = store
                        .project(project)
                        .await?
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "project",
                            id: project.to_string(),
                        })?
                        .settings;
                    default = Some(IntegrateMode::project_default(&settings));
                }
                match default.clone().unwrap_or(Ok(IntegrateMode::Local)) {
                    Ok(mode) => mode,
                    Err(value) => {
                        return Err(ResolveError::IntegrateRefused {
                            repo: repo.name.clone(),
                            reason: integrate_default_unreadable(&value),
                        });
                    }
                }
            }
        };
        if mode == IntegrateMode::Local {
            continue;
        }
        let Some(remote) = repo
            .remote_url
            .as_deref()
            .map(str::trim)
            .filter(|remote| !remote.is_empty())
        else {
            return Err(ResolveError::IntegrateRefused {
                repo: repo.name.clone(),
                reason: integrate_without_remote(&repo.name, mode),
            });
        };
        let run_branch = if mode == IntegrateMode::PullRequest {
            // MOD-143 S8: a subgraph node runs in no tree, so it never runs in place.
            if let Some(phase) = phases.iter().find(|phase| {
                phase.role != NodeRole::Subgraph
                    && matches!(
                        phase.isolation,
                        Isolation::Local | Isolation::SharedSerialized
                    )
            }) {
                return Err(ResolveError::IntegrateRefused {
                    repo: repo.name.clone(),
                    reason: integrate_pull_request_in_place(
                        &repo.name,
                        &phase.name,
                        phase.isolation,
                    ),
                });
            }
            Some(
                run_branch_name(item_key).map_err(|_| ResolveError::IntegrateRefused {
                    repo: repo.name.clone(),
                    reason: integrate_run_branch_invalid(&repo.name, item_key),
                })?,
            )
        } else {
            None
        };
        frozen.insert(
            repo.id,
            IntegrateSnapshot {
                mode,
                remote: remote.to_owned(),
                target_branch: target_branch(repo)?,
                run_branch,
            },
        );
    }
    Ok(frozen)
}

/// MOD-163 D11, D12: the project's `Active` memory entries, selected under
/// [`MEMORY_TOKEN_CAP`] by the shared pure `select` and frozen with their text — what
/// `GraphSnapshot.memory` holds for the whole run. `None` when the project has no active entry,
/// and when the store answers `None` ("not available here"), which is no entry.
///
/// MOD-167 D7: the selection is marked [`searchable`](SnapshotMemory::searchable) when `app`
/// configures knowledge search ([`url_configured`]), so the left-out line of every step, retry and
/// resume of the run points at `search_concepts` or, as before, names no tool.
pub(super) async fn frozen_memory<S: htui_core::store::WorkerStore>(
    store: &S,
    project: ProjectId,
    app: &BTreeMap<String, Value>,
) -> std::result::Result<Option<SnapshotMemory>, ResolveError> {
    Ok(store
        .memory_entries(project, Some(vec![MemoryState::Active]))
        .await?
        .and_then(|entries| select_memory(&entries, MEMORY_TOKEN_CAP, TokenEstimator::DEFAULT))
        .map(|memory| SnapshotMemory {
            searchable: url_configured(app),
            ..memory
        }))
}

/// MOD-164 D8: the run-end capture `GraphSnapshot.capture` freezes. `None` when the item's
/// project resolves `memory_capture` off; otherwise the `light_model` App setting with its agent's
/// name, or no model when the setting is unset or malformed, or names an agent that is missing or
/// disabled (the capture step is then skipped on its row).
pub(super) async fn frozen_capture<G: GraphSource>(
    source: &G,
    project: &Project,
    app: &BTreeMap<String, Value>,
) -> std::result::Result<Option<SnapshotCapture>, ResolveError> {
    if !resolve_memory_capture(Some(&project.settings), app) {
        return Ok(None);
    }
    let model = match resolve_light_model(app) {
        Some(light) => source
            .agent(light.agent_id)
            .await?
            .filter(|agent| agent.enabled)
            .map(|agent| SnapshotCaptureModel {
                agent_id: agent.id,
                agent_name: agent.name,
                model: light.model,
            }),
        None => None,
    };
    Ok(Some(SnapshotCapture { model }))
}
