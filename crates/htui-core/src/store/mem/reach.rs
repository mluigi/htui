//! `State`'s workspace graphs, reach, and the workspace and project deletes.

use super::*;

impl State {
    /// MOD-137 D3: a workspace's graphs and their phases, which its delete takes
    /// (`fk_step_graph_workspace ... ON DELETE CASCADE`).
    pub(super) fn workspace_graphs(
        &self,
        id: WorkspaceId,
    ) -> (HashSet<StepGraphId>, HashSet<PhaseId>) {
        let graphs: HashSet<StepGraphId> = self
            .graphs
            .values()
            .filter(|row| row.scope == GraphScope::Workspace(id))
            .map(|row| row.id)
            .collect();
        let phases = self
            .phases
            .iter()
            .filter(|row| graphs.contains(&row.graph_id))
            .map(|row| row.id)
            .collect();
        (graphs, phases)
    }

    /// MOD-138 A3: the first kind or item naming one of `graphs`, in (graph name bytes, holder
    /// bytes, project slug bytes) order (holder `item_kind PREFIX` or `item KEY`; the slug breaks
    /// a tie between two projects of the workspace), as [`workspace_graph_is_held`]'s sentence;
    /// `None` while nothing holds them. `PgStore`'s holder query has the same order.
    ///
    /// MOD-147 D7: rows of `except` (the workspace's own scope row, which cascades with it) do not
    /// hold.
    pub(super) fn workspace_graph_holder(
        &self,
        graphs: &HashSet<StepGraphId>,
        except: Option<ProjectId>,
    ) -> Option<String> {
        let slug = |project: ProjectId| {
            self.projects
                .get(&project)
                .map_or_else(|| project.to_string(), |row| row.slug.clone())
        };
        let name = |graph: StepGraphId| self.graphs.get(&graph).map(|row| row.name.clone());
        let held = |project: ProjectId| Some(project) != except;
        let kinds = self.kinds.values().filter_map(|kind| {
            (graphs.contains(&kind.default_graph_id) && held(kind.project_id))
                .then(|| name(kind.default_graph_id))
                .flatten()
                .map(|graph| {
                    (
                        graph,
                        format!("item_kind {}", kind.prefix),
                        slug(kind.project_id),
                    )
                })
        });
        let items = self.items.values().filter_map(|item| {
            let graph = item
                .step_graph_id
                .filter(|graph| graphs.contains(graph) && held(item.project_id))?;
            name(graph).map(|graph| (graph, format!("item {}", item.key), slug(item.project_id)))
        });
        kinds
            .chain(items)
            .min_by(|left, right| {
                left.0
                    .as_bytes()
                    .cmp(right.0.as_bytes())
                    .then_with(|| left.1.as_bytes().cmp(right.1.as_bytes()))
                    .then_with(|| left.2.as_bytes().cmp(right.2.as_bytes()))
            })
            .map(|(graph, holder, project)| workspace_graph_is_held(&graph, &holder, &project))
    }

    /// MOD-143 S6: the first subgraph node naming one of `graphs` from a graph that does not go
    /// with workspace `id` (neither its own graphs nor those of its scope row `except`), in (graph
    /// name bytes, holder graph name bytes, owner bytes) order, as
    /// [`workspace_graph_is_held_by_graph`]'s sentence; `None` while nothing holds them.
    /// `PgStore`'s holder query has the same order.
    pub(super) fn workspace_graph_subgraph_holder(
        &self,
        graphs: &HashSet<StepGraphId>,
        id: WorkspaceId,
        except: Option<ProjectId>,
    ) -> Option<String> {
        let owner = |scope: GraphScope| match scope {
            GraphScope::Project(project) => format!(
                "project `{}`",
                self.projects
                    .get(&project)
                    .map_or_else(|| project.to_string(), |row| row.slug.clone())
            ),
            GraphScope::Workspace(workspace) => format!(
                "workspace `{}`",
                self.workspaces
                    .get(&workspace)
                    .map_or_else(|| workspace.to_string(), |row| row.slug.clone())
            ),
            GraphScope::Library => "library".to_owned(),
        };
        self.phases
            .iter()
            .filter_map(|phase| {
                let child = phase
                    .subgraph_graph_id
                    .filter(|child| graphs.contains(child))?;
                let holder = self.graphs.get(&phase.graph_id)?;
                let goes = holder.scope == GraphScope::Workspace(id)
                    || except.is_some_and(|scope| holder.scope == GraphScope::Project(scope));
                if goes {
                    return None;
                }
                let name = self.graphs.get(&child)?.name.clone();
                Some((name, holder.name.clone(), owner(holder.scope)))
            })
            .min_by(|left, right| {
                left.0
                    .as_bytes()
                    .cmp(right.0.as_bytes())
                    .then_with(|| left.1.as_bytes().cmp(right.1.as_bytes()))
                    .then_with(|| left.2.as_bytes().cmp(right.2.as_bytes()))
            })
            .map(|(graph, holder, owner)| workspace_graph_is_held_by_graph(&graph, &holder, &owner))
    }

    /// What a workspace delete reaches: its links and its box paths, and no project (D4); since
    /// MOD-137 D3 also its graphs, their phases and their candidates (no new `DeleteReach` field:
    /// blueprint §4 item 9), and since MOD-127 its own toolbox attachments.
    pub(super) fn workspace_reach(&self, id: WorkspaceId) -> Option<DeleteReach> {
        if !self.workspaces.contains_key(&id) {
            return None;
        }
        let (graphs, phases) = self.workspace_graphs(id);
        Some(self.workspace_reach_of(id, &graphs, &phases) + self.scope_row_reach(id))
    }

    /// MOD-147 A1: the workspace's scope row's whole project reach, which its delete takes and
    /// counts; zero when it has none.
    pub(super) fn scope_row_reach(&self, id: WorkspaceId) -> DeleteReach {
        self.scope_row_of(id)
            .and_then(|scope| self.project_reach(scope))
            .map(|(reach, _)| reach)
            .unwrap_or_default()
    }

    /// [`Self::workspace_reach`] over [`Self::workspace_graphs`]'s sets, so `delete_workspace`
    /// counts and removes from one computation of them.
    pub(super) fn workspace_reach_of(
        &self,
        id: WorkspaceId,
        graphs: &HashSet<StepGraphId>,
        phases: &HashSet<PhaseId>,
    ) -> DeleteReach {
        DeleteReach {
            step_graphs: rows(graphs.len()),
            phases: rows(phases.len()),
            phase_agents: rows(
                self.phase_agents
                    .keys()
                    .filter(|(phase, _)| phases.contains(phase))
                    .count(),
            ),
            workspace_links: rows(
                self.workspace_projects
                    .iter()
                    .filter(|row| row.workspace_id == id)
                    .count(),
            ),
            workspace_box_paths: rows(
                self.workspace_box_paths
                    .iter()
                    .filter(|row| row.workspace_id == id)
                    .count(),
            ),
            // MOD-127: the workspace's own attachments (`toolbox_binding.workspace_id ... ON
            // DELETE CASCADE`); the scope row's are counted by its project reach.
            skill_bindings: rows(
                self.skill_bindings
                    .iter()
                    .filter(|row| row.workspace_id == Some(id))
                    .count(),
            ),
            ..DeleteReach::default()
        }
    }

    /// What a project delete reaches, counted and identified in one pass (PRD D13).
    ///
    /// The counts and the id sets come out of the same predicates, which is what makes
    /// `delete_reach`'s report and `delete_project`'s act equal by construction rather than by two
    /// lists kept in step by hand. `workspace_box_paths` is `0` because a project is not a
    /// workspace. `run_step_commits` and `run_step_trees` were `0` until MOD-4 milestone 1 gave
    /// this store the two maps (plan D12), `command_runs` until milestone 3 gave it the third
    /// (plan D31), and `phase_agents` until MOD-37 R-6 gave it the fourth. MOD-38's six
    /// requirement counts come from the same pass (blueprint F1, §4.4), and so do MOD-139's
    /// `run_plans` (plan D5).
    pub(super) fn project_reach(&self, id: ProjectId) -> Option<(DeleteReach, ProjectReach)> {
        if !self.projects.contains_key(&id) {
            return None;
        }
        let items: HashSet<ItemId> = self
            .items
            .values()
            .filter(|row| row.project_id == id)
            .map(|row| row.id)
            .collect();
        let runs: HashSet<RunId> = self
            .runs
            .values()
            .filter(|row| {
                row.project_id == id || row.item_id.is_some_and(|item| items.contains(&item))
            })
            .map(|row| row.id)
            .collect();
        let steps: HashSet<StepId> = self
            .steps
            .values()
            .filter(|row| runs.contains(&row.run_id))
            .map(|row| row.id)
            .collect();
        let graphs: HashSet<StepGraphId> = self
            .graphs
            .values()
            .filter(|row| row.scope == GraphScope::Project(id))
            .map(|row| row.id)
            .collect();
        let phases: HashSet<PhaseId> = self
            .phases
            .iter()
            .filter(|row| graphs.contains(&row.graph_id))
            .map(|row| row.id)
            .collect();
        let repos: HashSet<RepoId> = self
            .repos
            .values()
            .filter(|row| row.project_id == id)
            .map(|row| row.id)
            .collect();
        let requirement_areas: HashSet<RequirementAreaId> = self
            .requirement_areas
            .values()
            .filter(|row| row.project_id == id)
            .map(|row| row.id)
            .collect();
        let requirements: HashSet<RequirementId> = self
            .requirements
            .values()
            .filter(|row| row.project_id == id)
            .map(|row| row.id)
            .collect();

        let memory_entries: HashSet<MemoryEntryId> = self
            .memory_entries
            .values()
            .filter(|row| row.project_id == id)
            .map(|row| row.id)
            .collect();

        let reach = DeleteReach {
            workspace_links: rows(
                self.workspace_projects
                    .iter()
                    .filter(|row| row.project_id == id)
                    .count(),
            ),
            workspace_box_paths: 0,
            items: rows(items.len()),
            item_key_counters: rows(
                self.item_key_counter
                    .keys()
                    .filter(|(project, _)| *project == id)
                    .count(),
            ),
            item_kinds: rows(
                self.kinds
                    .values()
                    .filter(|row| row.project_id == id)
                    .count(),
            ),
            step_graphs: rows(graphs.len()),
            phases: rows(phases.len()),
            phase_agents: rows(
                self.phase_agents
                    .keys()
                    .filter(|(phase, _)| phases.contains(phase))
                    .count(),
            ),
            prompt_templates: rows(
                self.templates
                    .iter()
                    .filter(|row| row.project_id == id)
                    .count(),
            ),
            repos: rows(repos.len()),
            repo_box_paths: rows(
                self.repo_box_paths
                    .iter()
                    .filter(|row| repos.contains(&row.repo_id))
                    .count(),
            ),
            skill_bindings: rows(
                self.skill_bindings
                    .iter()
                    .filter(|row| row.project_id == Some(id))
                    .count(),
            ),
            runs: rows(runs.len()),
            run_steps: rows(steps.len()),
            session_events: rows(
                self.events
                    .iter()
                    .filter(|row| steps.contains(&row.run_step_id))
                    .count(),
            ),
            run_step_commits: rows(
                self.step_commits
                    .keys()
                    .filter(|(step, _)| steps.contains(step))
                    .count(),
            ),
            run_step_trees: rows(
                self.step_trees
                    .keys()
                    .filter(|(step, _)| steps.contains(step))
                    .count(),
            ),
            command_runs: rows(
                self.command_runs
                    .values()
                    .filter(|row| steps.contains(&row.run_step_id))
                    .count(),
            ),
            notes: rows(
                self.notes
                    .iter()
                    .filter(|row| items.contains(&row.item_id))
                    .count(),
            ),
            revisions: rows(
                self.revisions
                    .keys()
                    .filter(|(item, _)| items.contains(item))
                    .count(),
            ),
            links: rows(
                self.links
                    .iter()
                    .filter(|row| {
                        items.contains(&row.from_item_id) || items.contains(&row.to_item_id)
                    })
                    .count(),
            ),
            // MOD-147 V7: the project's owner documents go with it too.
            documents: rows(
                self.documents
                    .iter()
                    .filter(|row| items.contains(&row.item_id))
                    .count()
                    + self
                        .owner_documents
                        .iter()
                        .filter(|row| row.project_id == id)
                        .count(),
            ),
            // MOD-150 M3 D8: either end, tombstones included, as `item_requirements` below.
            document_links: rows(self.project_document_links(id, &items)),
            requirement_specs: rows(usize::from(self.requirement_specs.contains_key(&id))),
            requirement_areas: rows(requirement_areas.len()),
            requirement_key_counters: rows(
                self.requirement_key_counter
                    .keys()
                    .filter(|area| requirement_areas.contains(area))
                    .count(),
            ),
            requirement_child_counters: rows(
                self.requirement_child_counter
                    .keys()
                    .filter(|parent| requirements.contains(parent))
                    .count(),
            ),
            requirements: rows(requirements.len()),
            requirement_revisions: rows(
                self.requirement_revisions
                    .iter()
                    .filter(|row| requirements.contains(&row.requirement_id))
                    .count(),
            ),
            // Either end, tombstones included, as `links` above (blueprint §4.4).
            item_requirements: rows(
                self.item_requirements
                    .iter()
                    .filter(|row| {
                        items.contains(&row.item_id) || requirements.contains(&row.requirement_id)
                    })
                    .count(),
            ),
            // MOD-163 plan D8: every state, and the revisions of those entries.
            memory_entries: rows(memory_entries.len()),
            memory_revisions: rows(
                self.memory_revisions
                    .iter()
                    .filter(|row| memory_entries.contains(&row.entry_id))
                    .count(),
            ),
            // MOD-139 plan D5: a plan goes with its run.
            run_plans: rows(
                self.run_plans
                    .iter()
                    .filter(|row| runs.contains(&row.run_id))
                    .count(),
            ),
        };
        Some((
            reach,
            ProjectReach {
                items,
                runs,
                steps,
                graphs,
                phases,
                repos,
                requirement_areas,
                requirements,
                memory_entries,
            },
        ))
    }

    /// Removes a workspace, its links and its box paths, and its scope row with everything the
    /// scope row owns (MOD-147 A1). Member projects survive it (`0001_init.sql:162,174`).
    ///
    /// MOD-125 (blueprint F16) emulates `0019_stop_runs.sql`'s two foreign keys: the stop record
    /// goes with the workspace (`ON DELETE CASCADE`), and its runs and queue entries outlive it
    /// unscoped (`ON DELETE SET NULL`). A run's `updated_at` moves, as Postgres's trigger moves it
    /// on the `SET NULL`; `queue_entry` has no `updated_at`.
    ///
    /// MOD-125 M2 D9 (M1 review M-3): a run of a member project that recorded this workspace and
    /// is `stopped`, or `running` while the workspace has a stop record (DV-2), refuses the
    /// delete ([`workspace_has_stopped_run`]), after A1's scope-row check and before anything
    /// goes.
    pub(super) fn delete_workspace(
        &mut self,
        id: WorkspaceId,
        now: DateTime<Utc>,
    ) -> Result<DeleteReach> {
        if !self.workspaces.contains_key(&id) {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: id.to_string(),
            });
        }
        // MOD-137 D3: its graphs go, with everything that cascades from them.
        let (graphs, phases) = self.workspace_graphs(id);
        let scope = self.scope_row_of(id);
        // MOD-138 A3: but neither `item_kind.default_graph_id` nor `item.step_graph_id` cascades
        // (Postgres answers `23503`), so a held graph refuses the delete before anything goes.
        // MOD-147 D7: the scope row's own holders go with it, so they do not hold.
        if let Some(held) = self.workspace_graph_holder(&graphs, scope) {
            return Err(StoreError::Constraint(held));
        }
        // MOD-143 S6: nor does `step_graph_phase.subgraph_graph_id` (NO ACTION).
        if let Some(held) = self.workspace_graph_subgraph_holder(&graphs, id, scope) {
            return Err(StoreError::Constraint(held));
        }
        // MOD-147 A1: a live run of the scope row (`RunStatus::is_active`: queued, running,
        // awaiting_approval or stopped, R1 M2) refuses; everything else it owns goes with it,
        // counted. The scope row and its rows go first, by `remove_project` (A2's refusal is for
        // a scope row deleted alone).
        if let Some(scope) = scope {
            let live = self
                .runs
                .values()
                .filter(|run| run.project_id == scope && run.status.is_active())
                .count();
            if live > 0 {
                let slug = &self.workspaces[&id].slug;
                return Err(StoreError::Constraint(workspace_has_live_run(
                    slug,
                    rows(live),
                )));
            }
        }
        // MOD-125 M2 D9 (M-3): a stopped run of a member project that recorded this workspace
        // would lose the only resume that reaches it (`ON DELETE SET NULL`). Scope-row runs are
        // A1's above. DV-2: a run still `running` under this workspace's stop is about to be.
        let stopping = self.workspace_stops.contains_key(&id);
        let held = self
            .runs
            .values()
            .filter(|run| {
                run.workspace_id == Some(id)
                    && Some(run.project_id) != scope
                    && (run.status == RunStatus::Stopped
                        || (stopping && run.status == RunStatus::Running))
            })
            .count();
        if held > 0 {
            let slug = &self.workspaces[&id].slug;
            return Err(StoreError::Constraint(workspace_has_stopped_run(
                slug,
                rows(held),
            )));
        }
        let mut reach = self.workspace_reach_of(id, &graphs, &phases);
        if let Some(scope) = scope {
            reach = reach + self.remove_project(scope, now)?;
        }
        self.phase_agents
            .retain(|(phase, _), _| !phases.contains(phase));
        self.phase_parts
            .retain(|(phase, _), _| !phases.contains(phase));
        self.edges
            .retain(|_, edge| !graphs.contains(&edge.graph_id));
        self.skill_bindings
            .retain(|row| row.phase_id.is_none_or(|phase| !phases.contains(&phase)));
        // MOD-127: `toolbox_binding.workspace_id ... ON DELETE CASCADE`.
        self.skill_bindings
            .retain(|row| row.workspace_id != Some(id));
        self.phases.retain(|row| !phases.contains(&row.id));
        self.graphs.retain(|graph, _| !graphs.contains(graph));
        self.workspace_projects.retain(|row| row.workspace_id != id);
        self.workspace_box_paths
            .retain(|row| row.workspace_id != id);
        self.workspace_stops.remove(&id);
        for run in self
            .runs
            .values_mut()
            .filter(|run| run.workspace_id == Some(id))
        {
            run.workspace_id = None;
            run.updated_at = now;
        }
        for entry in self
            .queue_entries
            .values_mut()
            .filter(|entry| entry.workspace_id == Some(id))
        {
            entry.workspace_id = None;
        }
        // MOD-122 M3 plan D7: `activity_event.workspace_id ... ON DELETE SET NULL`, whatever the
        // event's kind.
        for event in self
            .activity
            .iter_mut()
            .map(|row| &mut row.event)
            .filter(|event| event.workspace == Some(id))
        {
            event.workspace = None;
        }
        // MOD-117 M2 plan D4: `component.workspace_id ... ON DELETE CASCADE`.
        self.drop_workspace_components(id);
        self.workspaces.remove(&id);
        Ok(reach)
    }

    /// Removes a project and everything PRD D13 lists, in `0001_init.sql`'s cascade order: leaves
    /// first, so no row is taken before the row that counted it.
    ///
    /// `item_link` goes when **either** end is the project's, tombstones included: that is what
    /// takes the fixture's cross-project edge from `agy:FEAT-1` to `htui:FEAT-2`, which no
    /// per-project predicate would have reached.
    ///
    /// MOD-147 A2: a scope row is refused before anything goes; it goes only with its workspace
    /// ([`Self::delete_workspace`] calls [`Self::remove_project`] directly).
    pub(super) fn delete_project(
        &mut self,
        id: ProjectId,
        now: DateTime<Utc>,
    ) -> Result<DeleteReach> {
        if let Some(scope) = self
            .projects
            .get(&id)
            .filter(|row| row.owner_workspace_id.is_some())
        {
            return Err(StoreError::Constraint(
                scope_row_is_deleted_with_its_workspace(&scope.slug),
            ));
        }
        self.remove_project(id, now)
    }

    /// [`Self::delete_project`]'s act, with no scope-row check: every row the project's reach
    /// counted goes, and the reach is returned.
    pub(super) fn remove_project(
        &mut self,
        id: ProjectId,
        now: DateTime<Utc>,
    ) -> Result<DeleteReach> {
        let (reach, gone) = self.project_reach(id).ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: id.to_string(),
        })?;
        self.events
            .retain(|row| !gone.steps.contains(&row.run_step_id));
        self.step_trees
            .retain(|(step, _), _| !gone.steps.contains(step));
        self.step_commits
            .retain(|(step, _), _| !gone.steps.contains(step));
        self.command_runs
            .retain(|_, row| !gone.steps.contains(&row.run_step_id));
        let command_runs = &self.command_runs;
        self.command_logs
            .retain(|id, _| command_runs.contains_key(id));
        self.command_claims
            .retain(|id, _| command_runs.contains_key(id));
        self.steps.retain(|id, _| !gone.steps.contains(id));
        self.openings.retain(|id, _| !gone.steps.contains(id));
        self.runs.retain(|id, _| !gone.runs.contains(id));
        // MOD-139 plan D5: a plan goes with its run (and its planner step), `ON DELETE CASCADE`.
        self.run_plans
            .retain(|row| !gone.runs.contains(&row.run_id));
        // MOD-133 D5: a record goes with its run and with its project (`ON DELETE CASCADE`).
        self.integrations
            .retain(|(run, _), record| !gone.runs.contains(run) && record.row.project_id != id);
        // MOD-132 M2 P5: a `run_collect` row goes with its run (`ON DELETE CASCADE`).
        self.run_collects
            .retain(|(run, _), _| !gone.runs.contains(run));
        // MOD-47 M3 D3: a collect bundle goes with its run (`ON DELETE CASCADE`).
        self.collect_bundles
            .retain(|(run, _), _| !gone.runs.contains(run));
        // MOD-112 M5 D1: a draft goes with its target project and with its run (both
        // `ON DELETE CASCADE`); one that survives loses a minted item or a kind that did not
        // (`SET NULL`).
        self.drafts
            .retain(|row| row.project_id != id && !gone.runs.contains(&row.run_id));
        let kinds = &self.kinds;
        for row in &mut self.drafts {
            if row.item_id.is_some_and(|item| gone.items.contains(&item)) {
                row.item_id = None;
            }
            if row
                .kind_id
                .is_some_and(|kind| kinds.get(&kind).is_some_and(|k| k.project_id == id))
            {
                row.kind_id = None;
            }
        }
        // MOD-118 M4 D3: a requirement draft goes with its project, its run and its target (all
        // `ON DELETE CASCADE`), a part with its area (`ON DELETE CASCADE`), and one that survives
        // loses a minted requirement that did not (`SET NULL`). The step is the run's, so a gone
        // step means a gone run.
        self.requirement_drafts.retain(|_, row| {
            row.project_id != id
                && !gone.runs.contains(&row.run_id)
                && row
                    .target_id
                    .is_none_or(|target| !gone.requirements.contains(&target))
        });
        for row in self.requirement_drafts.values_mut() {
            row.parts
                .retain(|part| !gone.requirement_areas.contains(&part.area_id));
            // Defensive: a surviving part's area survives, and the requirement it minted lives in
            // that area, so this cannot match here; it mirrors Pg's `ON DELETE SET NULL`.
            for part in &mut row.parts {
                if part
                    .minted_id
                    .is_some_and(|minted| gone.requirements.contains(&minted))
                {
                    part.minted_id = None;
                }
            }
        }
        // MOD-136 M2 S3: a draft proposed for an item goes with that item (`for_item_id ... ON
        // DELETE CASCADE`), of either kind; the `for` map then forgets every draft that is gone.
        let for_gone: Vec<crate::model::DraftId> = self
            .draft_for
            .iter()
            .filter(|(_, item)| gone.items.contains(item))
            .map(|(draft, _)| *draft)
            .collect();
        self.drafts.retain(|row| !for_gone.contains(&row.id));
        self.requirement_drafts
            .retain(|id, _| !for_gone.contains(id));
        let (drafts, requirement_drafts) = (&self.drafts, &self.requirement_drafts);
        self.draft_for.retain(|id, _| {
            requirement_drafts.contains_key(id) || drafts.iter().any(|row| row.id == *id)
        });
        // MOD-136 M2 S3: a citation proposal goes with its item, its run, its step, its cited
        // requirement (the foreign key to the citation cascades) and its requirement draft (all
        // `ON DELETE CASCADE`); the drafts above are already settled.
        let requirement_drafts = &self.requirement_drafts;
        self.citation_proposals.retain(|_, row| {
            !gone.items.contains(&row.item_id)
                && !gone.runs.contains(&row.run_id)
                && !row.step_id.is_some_and(|step| gone.steps.contains(&step))
                && !gone.requirements.contains(&row.requirement_id)
                && row
                    .requirement_draft
                    .is_none_or(|draft| requirement_drafts.contains_key(&draft.id))
        });
        // MOD-154 D1: a status request goes with its item, its run, and its step (`ON DELETE CASCADE`).
        self.status_requests.retain(|_, row| {
            !gone.items.contains(&row.item_id)
                && !gone.runs.contains(&row.run_id)
                && !row.step_id.is_some_and(|step| gone.steps.contains(&step))
        });
        self.lease_owners.retain(|id, _| !gone.runs.contains(id));
        // MOD-136 M3 S1: a checklist turn goes with its graph run, and the other way round.
        self.checklist_turns
            .retain(|graph, turn| !gone.runs.contains(graph) && !gone.runs.contains(turn));
        // MOD-136 M4 S1: a relay link goes with its turn or its origin; the turn stays when only the
        // origin goes (`ON DELETE SET NULL`).
        self.relayed_turns
            .retain(|turn, origin| !gone.runs.contains(turn) && !gone.runs.contains(origin));
        // MOD-42 plan D1: both relay tables go with their run (`ON DELETE CASCADE`, F-18).
        self.permissions
            .retain(|_, p| !gone.runs.contains(&p.row.run_id));
        self.run_commands
            .retain(|_, c| !gone.runs.contains(&c.run_id));
        // MOD-12 D1, D7: an entry goes with its item (`ON DELETE CASCADE`), and `run.batch_id`
        // with its run.
        self.queue_entries
            .retain(|item, _| !gone.items.contains(item));
        self.run_batches.retain(|run, _| !gone.runs.contains(run));
        // MOD-70 plan D1: a window and a follow-up's columns go with their run too.
        self.follow_up_windows
            .retain(|_, w| !gone.runs.contains(&w.run_id));
        let run_commands = &self.run_commands;
        self.follow_up_payloads
            .retain(|id, _| run_commands.contains_key(id));
        // MOD-150 M3 D8: a document link goes with either end (`ON DELETE CASCADE` on both), and
        // one that survives loses a proposing step that did not (`SET NULL`, the trigger moving
        // `updated_at`).
        let documents = self.project_documents(id, &gone.items);
        self.artifact_links.retain(|row| {
            !gone.items.contains(&row.from_item_id)
                && row
                    .to_document_id
                    .is_none_or(|doc| !documents.contains(&doc))
        });
        for row in &mut self.artifact_links {
            if row
                .proposed_by_step_id
                .is_some_and(|step| gone.steps.contains(&step))
            {
                row.proposed_by_step_id = None;
                row.updated_at = now;
            }
        }
        self.documents
            .retain(|row| !gone.items.contains(&row.item_id));
        self.owner_documents.retain(|row| row.project_id != id);
        self.notes.retain(|row| !gone.items.contains(&row.item_id));
        self.revisions
            .retain(|(item, _), _| !gone.items.contains(item));
        self.links.retain(|row| {
            !gone.items.contains(&row.from_item_id) && !gone.items.contains(&row.to_item_id)
        });
        // MOD-38 blueprint §4.4: a citation goes with either end, as a link does, and one that
        // survives loses a proposing step that did not (`proposed_by_step_id ... ON DELETE SET
        // NULL`, whose UPDATE fires `trg_item_requirement_updated_at`); a revision goes with its
        // requirement, and one that survives in another project loses a deciding item that did
        // not (`amended_by_item_id ... ON DELETE SET NULL`).
        self.item_requirements.retain(|row| {
            !gone.items.contains(&row.item_id) && !gone.requirements.contains(&row.requirement_id)
        });
        for row in &mut self.item_requirements {
            if row
                .proposed_by_step_id
                .is_some_and(|step| gone.steps.contains(&step))
            {
                row.proposed_by_step_id = None;
                row.updated_at = now;
            }
        }
        self.requirement_revisions
            .retain(|row| !gone.requirements.contains(&row.requirement_id));
        for row in &mut self.requirement_revisions {
            if row
                .amended_by_item_id
                .is_some_and(|item| gone.items.contains(&item))
            {
                row.amended_by_item_id = None;
            }
        }
        self.requirements
            .retain(|id, _| !gone.requirements.contains(id));
        // MOD-149 D9: a surviving refinement of a gone requirement (a member project's, when a
        // workspace's scope row goes) loses the pointer (`refines_id ... ON DELETE SET NULL`,
        // whose UPDATE fires `trg_requirement_updated_at`) and keeps its key and number. A nested
        // child is always in its parent's project, so it is gone with it.
        for row in self.requirements.values_mut().filter(|row| {
            row.refines_id
                .is_some_and(|parent| gone.requirements.contains(&parent))
        }) {
            row.refines_id = None;
            row.updated_at = now;
        }
        self.requirement_child_counter
            .retain(|parent, _| !gone.requirements.contains(parent));
        // MOD-128 M1 plan D13: a switch goes with its project (`ON DELETE CASCADE`).
        self.bundle_switches
            .retain(|(project, _, _), _| *project != id);
        self.requirement_key_counter
            .retain(|area, _| !gone.requirement_areas.contains(area));
        self.requirement_areas
            .retain(|id, _| !gone.requirement_areas.contains(id));
        self.requirement_specs.remove(&id);
        // MOD-163 plan D8: the entries and their revisions go with the project (`ON DELETE
        // CASCADE`). A surviving entry superseded by a gone one keeps its state and loses the
        // pointer (`ON DELETE SET NULL`, blueprint P-3), and the trigger stamps it; M1 cannot
        // reach that, since a supersede stays inside one project.
        self.memory_revisions
            .retain(|row| !gone.memory_entries.contains(&row.entry_id));
        self.memory_entries
            .retain(|id, _| !gone.memory_entries.contains(id));
        // MOD-167 M2 plan S1: an entry's near-duplicate checks go with it (`ON DELETE CASCADE`). A
        // survivor's check naming a gone neighbour keeps the row: the neighbour id has no foreign
        // key, and the read leaves a gone neighbour out.
        self.memory_neighbour_checks
            .retain(|(entry, _, _), _| !gone.memory_entries.contains(entry));
        for row in self.memory_entries.values_mut().filter(|row| {
            row.superseded_by
                .is_some_and(|by| gone.memory_entries.contains(&by))
        }) {
            row.superseded_by = None;
            row.updated_at = now;
        }
        // MOD-164 D1: a surviving run's entry naming a gone run, step or item loses that pointer
        // (`ON DELETE SET NULL`), and the trigger stamps it. The capture step writes into its
        // run's own project, so today such an entry went with the project above.
        for row in self.memory_entries.values_mut() {
            let Some(provenance) = row.provenance.as_mut() else {
                continue;
            };
            let mut cleared = false;
            if provenance
                .run_id
                .is_some_and(|run| gone.runs.contains(&run))
            {
                provenance.run_id = None;
                cleared = true;
            }
            if provenance
                .step_id
                .is_some_and(|step| gone.steps.contains(&step))
            {
                provenance.step_id = None;
                cleared = true;
            }
            if provenance
                .item_id
                .is_some_and(|item| gone.items.contains(&item))
            {
                provenance.item_id = None;
                cleared = true;
            }
            if cleared {
                row.updated_at = now;
            }
        }
        // MOD-122 M3 plan D7: the feed keeps a gone item's failures, unattributed.
        self.remove_project_activity(id, &gone);
        self.items.retain(|id, _| !gone.items.contains(id));
        self.item_key_counter
            .retain(|(project, _), _| *project != id);
        self.skill_bindings.retain(|row| row.project_id != Some(id));
        self.kinds.retain(|_, row| row.project_id != id);
        self.phase_agents
            .retain(|(phase, _), _| !gone.phases.contains(phase));
        // MOD-137 D6, D8: edges and parts go with their graph and phase (`ON DELETE CASCADE`).
        self.edges
            .retain(|_, edge| !gone.graphs.contains(&edge.graph_id));
        self.phase_parts
            .retain(|(phase, _), _| !gone.phases.contains(phase));
        self.phases.retain(|row| !gone.phases.contains(&row.id));
        self.graphs.retain(|id, _| !gone.graphs.contains(id));
        self.templates.retain(|row| row.project_id != id);
        self.repo_box_paths
            .retain(|row| !gone.repos.contains(&row.repo_id));
        self.repos.retain(|id, _| !gone.repos.contains(id));
        // MOD-117 M2 plan D4: its links go, and their components and uses with them.
        self.drop_member_components(None, id);
        self.workspace_projects.retain(|row| row.project_id != id);
        self.projects.remove(&id);
        Ok(reach)
    }
}
