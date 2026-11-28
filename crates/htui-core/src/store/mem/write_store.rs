//! `impl WriteStore for MemStore`: each trait member locks the state and calls `State`.

use super::*;
use crate::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorTurn, RelayedTurn, TurnLease, TurnStart,
};

impl WriteStore for MemStore {
    async fn mint_item(&self, new: NewItem) -> Result<Item> {
        let now = self.now();
        self.write(|state| state.mint(new, now))
    }

    async fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> Result<UpdateOutcome> {
        let now = self.now();
        self.write(|state| state.update(id, expected_version, patch, now))
    }

    async fn transition(&self, id: ItemId, from: Status, to: Status) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.transition(id, from, to, now))
    }

    async fn block_if_idle(&self, note: NewNote) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.block_if_idle(note, now))
    }

    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> Result<usize> {
        let now = self.now();
        self.write(|state| state.append_events(fence, events, now))
    }

    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.set_step_usage(fence, step, usage, prompt_digest, now))
    }

    async fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Agent>> {
        let now = self.now();
        self.write(|state| state.upsert_agent(agent, expected, now))
    }

    async fn upsert_agent_box(&self, row: &AgentBox) -> Result<()> {
        let now = self.now();
        self.write(|state| state.upsert_agent_box(row, now))
    }

    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.set_agent_box_quota(agent_id, box_id, quota, quota_at, now))
    }

    async fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.set_agent_box_enabled(agent_id, box_id, enabled, now))
    }

    async fn record_box_probe(&self, probe: &BoxProbe) -> Result<()> {
        let now = self.now();
        self.write(|state| state.record_box_probe(probe, now))
    }

    async fn boxes(&self) -> Result<Vec<BoxRecord>> {
        let user = self.this_user();
        Ok(self.read(|state| state.box_records(user)))
    }

    async fn edit_box(
        &self,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
    ) -> Result<CasOutcome<BoxRow>> {
        // Both before the write lock: `this_user` takes the read lock (blueprint F-K).
        let user = self.this_user();
        let now = self.now();
        self.write(|state| state.edit_box(user, id, expected, edit, now))
    }

    async fn box_probe_spec(&self) -> Result<Option<StoredSetting>> {
        Ok(self.read(State::box_probe_spec))
    }

    async fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredSetting>>> {
        let now = self.now();
        self.write(|state| state.set_box_probe_spec(overlay, expected, now))
    }

    async fn start_chat_run(&self, chat: &ChatRunSpec) -> Result<()> {
        self.write(|state| state.start_chat_run(chat))
    }

    async fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.finish_chat_run(run, step, status, finished_at, now))
    }

    async fn start_coordinator_run(&self, spec: &CoordinatorRunSpec) -> Result<CoordinatorStart> {
        self.write(|state| state.start_coordinator_run(spec))
    }

    async fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> Result<TurnStart> {
        let now = self.now();
        self.write(|state| state.start_coordinator_turn(spec, lease, checklist_of, now))
    }

    async fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.finish_coordinator_turn(run, owner, status, failure, now))
    }

    async fn reap_coordinator_turns(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<Vec<RunId>> {
        self.write(|state| Ok(state.reap_coordinator_turns(box_id, now)))
    }

    async fn checklist_turns_due(&self, box_id: BoxId) -> Result<Vec<ChecklistDue>> {
        Ok(self.read(|state| state.checklist_turns_due(box_id)))
    }

    async fn last_coordinator_turn(&self, project: ProjectId) -> Result<Option<CoordinatorTurn>> {
        Ok(self.read(|state| state.last_coordinator_turn(project)))
    }

    async fn relayed_turns(&self, project: ProjectId, limit: u8) -> Result<Vec<RelayedTurn>> {
        Ok(self.read(|state| state.relayed_turns(project, limit)))
    }

    async fn coordinator_groups(&self, workspace: WorkspaceId) -> Result<Vec<CoordinatorGroup>> {
        self.read(|state| state.coordinator_groups(workspace))
    }

    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.set_step_prompt(fence, step, digest, trim, now))
    }

    // MOD-15 milestone 1. Each arm takes the lock and hands one `State` method the store's clock;
    // every rule that can refuse is in `impl State`, so nothing here can disagree with `PgStore`
    // about what is legal, only about how it is stored.

    async fn create_workspace(&self, new: NewWorkspace) -> Result<Workspace> {
        let now = self.now();
        self.write(|state| state.create_workspace(new, now))
    }

    async fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> Result<CasOutcome<Workspace>> {
        let now = self.now();
        self.write(|state| state.update_workspace(id, expected, patch, now))
    }

    async fn workspace(&self, id: WorkspaceId) -> Result<Option<Workspace>> {
        Ok(self.read(|state| state.workspaces.get(&id).cloned()))
    }

    async fn upsert_workspace_project(&self, link: &WorkspaceProject) -> Result<()> {
        self.write(|state| state.upsert_workspace_project(link))
    }

    async fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> Result<()> {
        self.write(|state| state.remove_workspace_project(workspace, project))
    }

    async fn workspace_projects(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceProject>> {
        Ok(self.read(|state| state.workspace_project_rows(workspace)))
    }

    async fn upsert_workspace_box_path(&self, path: &WorkspaceBoxPath) -> Result<()> {
        let now = self.now();
        self.write(|state| state.upsert_workspace_box_path(path, now))
    }

    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>> {
        Ok(self.read(|state| state.workspace_box_path_rows(workspace)))
    }

    async fn create_project(&self, new: NewProject) -> Result<Project> {
        let now = self.now();
        self.write(|state| state.create_project(new, now))
    }

    async fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> Result<CasOutcome<Project>> {
        let now = self.now();
        self.write(|state| state.update_project(id, expected, patch, now))
    }

    async fn create_repo(&self, new: NewRepo) -> Result<Repo> {
        let now = self.now();
        self.write(|state| state.create_repo(new, now))
    }

    async fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> Result<CasOutcome<Repo>> {
        let now = self.now();
        self.write(|state| state.update_repo(id, expected, patch, now))
    }

    async fn repos(&self, project: ProjectId) -> Result<Vec<Repo>> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::Repos)?;
        Ok(self.read(|state| state.repo_rows(project)))
    }

    async fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> Result<CasOutcome<Repo>> {
        let now = self.now();
        self.write(|state| state.archive_repo(id, expected, successor, now))
    }

    async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>> {
        Ok(self.read(|state| state.repo_rows_with_archived(project)))
    }

    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> Result<()> {
        let now = self.now();
        self.write(|state| state.upsert_repo_box_path(path, now))
    }

    async fn infer_repo_box_path(&self, path: &RepoBoxPath) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.infer_repo_box_path(path, now))
    }

    async fn repo_box_paths(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        Ok(self.read(|state| state.repo_box_path_rows(repo)))
    }

    async fn create_item_kind(&self, new: NewItemKind) -> Result<ItemKind> {
        let now = self.now();
        self.write(|state| state.create_item_kind(new, now))
    }

    async fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> Result<CasOutcome<ItemKind>> {
        let now = self.now();
        self.write(|state| state.update_item_kind(id, expected, patch, now))
    }

    async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        Ok(self.read(|state| state.item_kind_rows(project)))
    }

    async fn delete_item_kind(&self, id: ItemKindId) -> Result<()> {
        self.write(|state| state.delete_item_kind(id))
    }

    async fn create_step_graph(&self, new: NewStepGraph) -> Result<StepGraph> {
        let now = self.now();
        self.write(|state| state.create_step_graph(new, now))
    }

    async fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> Result<CasOutcome<StepGraph>> {
        let now = self.now();
        self.write(|state| state.update_step_graph(id, expected, patch, now))
    }

    async fn step_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        Ok(self.read(|state| state.step_graph_rows(project)))
    }

    async fn usable_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        Ok(self.read(|state| state.usable_graph_rows(project)))
    }

    async fn create_phase(&self, phase: &StepGraphPhase) -> Result<StepGraphPhase> {
        let now = self.now();
        self.write(|state| state.create_phase(phase, now))
    }

    async fn create_phase_agents(&self, phase: PhaseId, agents: &[PhaseAgent]) -> Result<()> {
        let now = self.now();
        self.write(|state| state.create_phase_agents(phase, agents, now))
    }

    async fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> Result<CasOutcome<StepGraphPhase>> {
        let now = self.now();
        self.write(|state| state.update_phase(id, expected, patch, now))
    }

    async fn phases(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        Ok(self.read(|state| state.phase_rows(graph)))
    }

    async fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> Result<CasOutcome<GraphBody>> {
        let now = self.now();
        self.write(|state| state.replace_graph(graph, expected_revision, body, now))
    }

    async fn delete_phase(&self, id: PhaseId) -> Result<()> {
        let now = self.now();
        self.write(|state| state.delete_phase(id, now))
    }

    async fn delete_edge(&self, id: EdgeId) -> Result<()> {
        let now = self.now();
        self.write(|state| state.delete_edge(id, now))
    }

    async fn delete_phase_agents(&self, phase: PhaseId) -> Result<()> {
        let now = self.now();
        self.write(|state| state.delete_phase_agents(phase, now))
    }

    async fn graph_edges(&self, graph: StepGraphId) -> Result<Vec<StepGraphEdge>> {
        Ok(self.read(|state| state.graph_edge_rows(graph)))
    }

    async fn phase_parts(&self, phase: PhaseId) -> Result<Vec<PhasePart>> {
        Ok(self.read(|state| state.phase_parts_of(phase)))
    }

    async fn graph_body(&self, graph: StepGraphId) -> Result<Option<GraphBody>> {
        Ok(self.read(|state| state.graph_body(graph)))
    }

    async fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> Result<CasOutcome<PromptTemplate>> {
        let now = self.now();
        self.write(|state| state.append_prompt_template(new, expected, now))
    }

    async fn skills(&self) -> Result<Vec<Skill>> {
        Ok(self.read(State::skill_rows))
    }

    async fn skill_versions(&self, skill: SkillId) -> Result<Vec<SkillVersion>> {
        Ok(self.read(|state| state.skill_version_rows(skill)))
    }

    async fn skill_bindings(&self, home: BindingHome) -> Result<Vec<Binding>> {
        Ok(self.read(|state| state.skill_binding_rows(home)))
    }

    async fn create_skill(&self, new: NewSkill) -> Result<(Skill, SkillVersion)> {
        let now = self.now();
        self.write(|state| state.create_skill(new, now))
    }

    async fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> Result<CasOutcome<Skill>> {
        let now = self.now();
        self.write(|state| state.update_skill(id, expected, patch, now))
    }

    async fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> Result<CasOutcome<SkillVersion>> {
        let now = self.now();
        self.write(|state| state.add_skill_version(skill, expected, new, now))
    }

    async fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> Result<CasOutcome<Option<Binding>>> {
        let now = self.now();
        self.write(|state| state.set_skill_binding(key, expected, change, now))
    }

    async fn mcp_servers(&self) -> Result<Vec<McpServer>> {
        Ok(self.read(State::mcp_server_rows))
    }

    async fn create_mcp_server(&self, new: NewMcpServer) -> Result<McpServer> {
        let now = self.now();
        self.write(|state| state.create_mcp_server(new, now))
    }

    async fn update_mcp_server(
        &self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
    ) -> Result<CasOutcome<McpServer>> {
        let now = self.now();
        self.write(|state| state.update_mcp_server(id, expected, patch, now))
    }

    async fn delete_mcp_server(&self, id: McpServerId) -> Result<u64> {
        self.write(|state| state.delete_mcp_server(id))
    }

    // command (MOD-127 M3 D3)

    async fn commands(&self) -> Result<Vec<Command>> {
        Ok(self.read(State::command_rows))
    }

    async fn create_command(&self, new: NewCommand) -> Result<Command> {
        let now = self.now();
        self.write(|state| state.create_command(new, now))
    }

    async fn update_command(
        &self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
    ) -> Result<CasOutcome<Command>> {
        let now = self.now();
        self.write(|state| state.update_command(id, expected, patch, now))
    }

    async fn delete_command(&self, id: CommandId) -> Result<u64> {
        self.write(|state| state.delete_command(id))
    }

    // env_preset (MOD-127 M3 D4)

    async fn env_presets(&self) -> Result<Vec<EnvPreset>> {
        Ok(self.read(State::env_preset_rows))
    }

    async fn create_env_preset(&self, new: NewEnvPreset) -> Result<EnvPreset> {
        let now = self.now();
        self.write(|state| state.create_env_preset(new, now))
    }

    async fn update_env_preset(
        &self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
    ) -> Result<CasOutcome<EnvPreset>> {
        let now = self.now();
        self.write(|state| state.update_env_preset(id, expected, patch, now))
    }

    async fn delete_env_preset(&self, id: EnvPresetId) -> Result<u64> {
        self.write(|state| state.delete_env_preset(id))
    }

    async fn personas(&self) -> Result<Vec<Persona>> {
        Ok(self.read(State::persona_rows))
    }

    async fn create_persona(&self, new: NewPersona) -> Result<Persona> {
        let now = self.now();
        self.write(|state| state.create_persona(new, now))
    }

    async fn update_persona(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> Result<CasOutcome<Persona>> {
        let now = self.now();
        self.write(|state| state.update_persona(id, expected, patch, now))
    }

    async fn delete_persona(&self, id: PersonaId) -> Result<()> {
        self.write(|state| state.delete_persona(id))
    }

    async fn project_types(&self) -> Result<Vec<ProjectType>> {
        // No writer exists, so no state is read; the epoch keeps the rows identical across calls.
        Ok(seed::PROJECT_TYPES
            .iter()
            .map(|builtin| seed::project_type_row(builtin, DateTime::UNIX_EPOCH))
            .collect())
    }

    async fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<StoredSetting>> {
        let now = self.now();
        self.write(|state| state.set_setting(rung, key, value, expected, now))
    }

    async fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>> {
        let now = self.now();
        self.write(|state| state.clear_setting(rung, key, expected, now))
    }

    async fn setting(&self, rung: SettingRung, key: SettingKey) -> Result<Option<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }
        Ok(self.read(|state| state.stored_setting(rung, key)))
    }

    async fn queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        let user = self.this_user();
        Ok(self.read(|state| state.queue_setting(user, target, key)))
    }

    async fn set_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        // Both before the write lock: `this_user` takes the read lock (blueprint F-K).
        let user = self.this_user();
        let now = self.now();
        self.write(|state| state.write_queue_setting(user, target, key, Some(value), expected, now))
    }

    async fn clear_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        let user = self.this_user();
        let now = self.now();
        self.write(|state| state.write_queue_setting(user, target, key, None, expected, now))
    }

    async fn delete_reach(&self, target: DeleteTarget) -> Result<Option<DeleteReach>> {
        Ok(self.read(|state| match target {
            DeleteTarget::Workspace(id) => state.workspace_reach(id),
            DeleteTarget::Project(id) => state.project_reach(id).map(|(reach, _)| reach),
        }))
    }

    async fn delete_workspace(&self, id: WorkspaceId) -> Result<DeleteReach> {
        let now = self.now();
        self.write(|state| state.delete_workspace(id, now))
    }

    async fn delete_project(&self, id: ProjectId) -> Result<DeleteReach> {
        let now = self.now();
        self.write(|state| state.delete_project(id, now))
    }

    // MOD-4 milestones 1 and 2, in ANA-2 §8's order. `create_run`, `claim_run`, `select_fanout`,
    // `write_document`, `promote_step`, `finish_run` and `close_out` are each a **single** `write`
    // closure, so plan M1 D6's and M2 D7's seven transactions are atomic here by construction and
    // not by discipline.

    async fn create_run(&self, new: NewRun) -> Result<Run> {
        let now = self.now();
        self.write(|state| state.create_run(new, now))
    }

    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        self.write(|state| state.claim_run(run, box_id, owner, at, ttl, now))
    }

    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> Result<bool> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::RefreshLease)?;
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        self.write(|state| state.refresh_lease(run, owner, ttl, now))
    }

    async fn adopt_runs(&self, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Vec<Run>> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        Ok(self.write(|state| state.adopt_runs(box_id, owner, ttl, now)))
    }

    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        self.write(|state| state.take_lease(run, box_id, owner, ttl, now))
    }

    async fn release_lease(&self, run: RunId, owner: Uuid) -> Result<bool> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::ReleaseLease)?;
        let now = self.now();
        self.write(|state| state.release_lease(run, owner, now))
    }

    async fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<WorkspaceStop> {
        self.write(|state| state.stop_workspace(workspace, mode, by, at))
    }

    async fn workspace_stop(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceStop>> {
        Ok(self.read(|state| state.workspace_stops.get(&workspace).cloned()))
    }

    async fn resume_workspace(&self, workspace: WorkspaceId) -> Result<bool> {
        self.write(|state| state.resume_workspace(workspace))
    }

    async fn workspace_live_runs(&self, workspace: WorkspaceId) -> Result<Vec<Run>> {
        Ok(self.read(|state| {
            let mut rows: Vec<Run> = state
                .runs
                .values()
                .filter(|row| {
                    row.workspace_id == Some(workspace)
                        && !row.status.is_terminal()
                        && row.kind != RunKind::Coordinator
                })
                .cloned()
                .collect();
            rows.sort_unstable_by_key(|row| (row.queued_at, row.id));
            rows
        }))
    }

    async fn workspace_run_counts(&self) -> Result<Vec<WorkspaceRunCounts>> {
        Ok(self.read(|state| {
            let mut rows: Vec<WorkspaceRunCounts> = state
                .workspaces
                .keys()
                .map(|&workspace| {
                    WorkspaceRunCounts::tally(
                        workspace,
                        state
                            .runs
                            .values()
                            .filter(|run| {
                                run.workspace_id == Some(workspace)
                                    && run.kind != RunKind::Coordinator
                            })
                            .map(|run| run.status),
                        state.workspace_stops.get(&workspace).cloned(),
                    )
                })
                .collect();
            rows.sort_unstable_by_key(|row| row.workspace_id);
            rows
        }))
    }

    async fn stop_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.stop_run(run, owner, now))
    }

    async fn pending_resumes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        Ok(self.read(|state| state.pending_resumes(box_id)))
    }

    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        self.write(|state| state.resume_run(run, box_id, owner, ttl, now))
    }

    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.cancel_parked_run(run, RunStatus::Stopped, box_id, at, now))
    }

    async fn item_children(&self, parent: ItemId) -> Result<Vec<ItemSummary>> {
        Ok(self.read(|state| state.item_children(parent)))
    }

    async fn child_runs(&self, parent: RunId) -> Result<Vec<Run>> {
        Ok(self.read(|state| state.child_runs(parent)))
    }

    async fn wait_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.wait_run(run, owner, now))
    }

    async fn pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        Ok(self.read(|state| state.pending_wakes(box_id)))
    }

    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        self.write(|state| state.wake_run(run, box_id, owner, ttl, now))
    }

    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.cancel_parked_run(run, RunStatus::Waiting, box_id, at, now))
    }

    async fn create_step(&self, new: NewRunStep) -> Result<RunStep> {
        let now = self.now();
        self.write(|state| state.create_step(new, now))
    }

    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.transition_run(run, from, to, at, now))
    }

    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::TransitionStep(step))?;
        let now = self.now();
        self.write(|state| state.transition_step(step, from, to, at, now))
    }

    async fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.finish_step(fence, step, outcome, now))
    }

    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.interrupt_step(step, note, at, now))
    }

    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.answer_gate(step, outcome, note, at, now))
    }

    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.select_fanout(run, position, attempt, winner, reason, now))
    }

    async fn supersede_step(&self, step: StepId) -> Result<()> {
        let now = self.now();
        self.write(|state| state.supersede_step(step, now))
    }

    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.upsert_step_tree(fence, step, trees, now))
    }

    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()> {
        let now = self.now();
        self.write(|state| state.set_isolation_path(fence, step, path, now))
    }

    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.record_folder_sync(fence, step, repo, files_changed, now))
    }

    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        self.write(|state| state.record_commits(fence, step, commits))
    }

    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.record_branch(fence, step, branch, now))
    }

    async fn insert_run_plan(&self, fence: StepFence, plan: NewRunPlan) -> Result<RunPlan> {
        let now = self.now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
        self.write(|state| state.insert_run_plan(fence, plan, now))
    }

    async fn admit_plan(&self, fence: StepFence, admission: PlanAdmission) -> Result<RunPlan> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::AdmitPlan)?;
        let now = self.now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
        self.write(|state| state.admit_plan(fence, admission, now))
    }

    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32> {
        let now = self.now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
        self.write(|state| state.abandon_plans(fence, planner_step, now))
    }

    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun> {
        self.write(|state| state.record_command_run(new))
    }

    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>> {
        Ok(self.read(|state| state.command_runs(step)))
    }

    async fn write_document(&self, new: NewDocument) -> Result<Document> {
        self.write(|state| state.write_document(new))
    }

    async fn write_owner_document(&self, new: NewOwnerDocument) -> Result<OwnerDocument> {
        self.write(|state| state.write_owner_document(new))
    }

    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()> {
        let now = self.now();
        self.write(|state| state.promote_step(step, at, now))
    }

    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::RecordOpening)?;
        let now = self.now();
        self.write(|state| state.record_opening(step, opening, now))
    }

    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.pass_step(fence, step, note, at, now))
    }

    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome> {
        let now = self.now();
        self.write(|state| state.park_step(fence, step, now))
    }

    async fn fail_run(&self, run: RunId, failure: &str, at: DateTime<Utc>) -> Result<()> {
        let now = self.now();
        self.write(|state| state.fail_run(run, failure, at, now))
    }

    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.finish_run(run, to, failure, at, now))
    }

    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>> {
        Ok(self.read(|state| state.integration_rows(run)))
    }

    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(ttl)?);
        let now = self.now();
        Ok(self.write(|state| state.take_integrations(box_id, owner, ttl, run, now)))
    }

    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool> {
        let now = self.now();
        Ok(self.write(|state| state.settle_integration(run, repo, owner, outcome, now)))
    }

    async fn retry_landing(&self, run: RunId) -> Result<usize> {
        let now = self.now();
        Ok(self.write(|state| state.retry_landing(run, now)))
    }

    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.record_prepared(fence, row, now))
    }

    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>> {
        Ok(self.read(|state| state.run_collect_rows(run)))
    }

    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize> {
        let now = self.now();
        self.write(|state| state.await_collect(fence, run, now))
    }

    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect> {
        self.write(|state| state.request_collect(run, consents, user, at))
    }

    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        Ok(self.read(|state| state.pending_collects(box_id)))
    }

    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        self.write(|state| state.settle_collect(fence, run, repo, outcome, at))
    }

    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        let accept = CloseOutAccept::new(resolution, names);
        let now = self.now();
        self.write(|state| state.close_out(item, &accept, summary, commits, now))
    }

    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        let now = self.now();
        self.write(|state| state.close_out(item, accept, summary, commits, now))
    }

    async fn add_note(&self, note: NewNote) -> Result<Note> {
        self.write(|state| state.add_note(note))
    }

    // ---- MOD-11 (plan D13, B-4..B-6): the agent writes, one `write` closure each ----

    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document> {
        self.write(|state| state.write_step_document(fence, new))
    }

    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note> {
        self.write(|state| state.add_step_note(fence, note))
    }

    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink> {
        let now = self.now();
        self.write(|state| state.propose_link(fence, link, now))
    }

    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink> {
        let now = self.now();
        self.write(|state| state.withdraw_link(fence, link, now))
    }

    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink> {
        let now = self.now();
        self.write(|state| state.propose_document_link(fence, link, now))
    }

    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink> {
        let now = self.now();
        self.write(|state| state.withdraw_document_link(fence, link, now))
    }

    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>> {
        Ok(self.read(|state| state.item_by_key(project, key)))
    }

    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool> {
        #[cfg(feature = "test-support")]
        self.check_fault(MemFault::LeaseHolds)?;
        self.read(|state| state.lease_holds(run, fence))
    }

    // ---- MOD-11 M4 (plan D14, B-16): the command queue, one `write` closure each ----

    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun> {
        let now = self.now();
        self.write(|state| state.enqueue_command(new, now))
    }

    async fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        let now = self.now();
        self.write(|state| state.claim_command(id, claimant, limit, now))
    }

    async fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> Result<bool> {
        let now = self.now();
        Ok(self.write(|state| state.beat_command(id, claimant, now)))
    }

    async fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.finish_command(id, claimant, status, exit_code, output, now))
    }

    async fn cancel_command(&self, id: CommandRunId) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.cancel_command(id, now))
    }
    async fn put_command_log(&self, log: CommandLog) -> Result<()> {
        self.write(|state| state.put_command_log(log))
    }
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>> {
        Ok(self.read(|state| state.command_log_of_run(run, id)))
    }

    // ---- ANA-11 §5.1 (MOD-38): requirements and citations, one `write` closure each ----

    async fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> Result<CasOutcome<RequirementSpec>> {
        let now = self.now();
        self.write(|state| {
            state.set_requirement_spec(project, expected_version, owner_id, preamble, now)
        })
    }

    async fn create_requirement_area(&self, new: NewRequirementArea) -> Result<RequirementArea> {
        let now = self.now();
        self.write(|state| state.create_requirement_area(new, now))
    }

    async fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> Result<Requirement> {
        let now = self.now();
        self.write(|state| state.mint_requirement(area, new, now))
    }

    async fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> Result<Vec<Requirement>> {
        let now = self.now();
        self.write(|state| state.mint_requirements(batch, now))
    }

    async fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> Result<RequirementUpdate> {
        let now = self.now();
        self.write(|state| {
            state.revise_requirement(
                id,
                expected_version,
                patch,
                (amended_by, CitationKind::Amends),
                now,
            )
        })
    }

    async fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<RequirementUpdate> {
        let now = self.now();
        let patch = RequirementPatch {
            author_id,
            box_id,
            reason: "withdrawn".to_owned(),
            ..RequirementPatch::default()
        };
        self.write(|state| {
            state.revise_requirement(
                id,
                expected_version,
                patch,
                (withdrawn_by, CitationKind::Withdraws),
                now,
            )
        })
    }

    async fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> Result<ItemRequirement> {
        let now = self.now();
        self.write(|state| state.cite(item, requirement, kind, proposed_by, now))
    }

    async fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<()> {
        let now = self.now();
        self.write(|state| state.uncite(item, requirement, kind, now))
    }

    async fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<ItemRequirement> {
        let now = self.now();
        self.write(|state| state.reconfirm(item, requirement, kind, now))
    }

    // -- MOD-42: the permission and control relay (plan D1-D5, D12-D14)

    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId> {
        let now = self.now();
        self.write(|state| state.open_permission(open, now))
    }

    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>> {
        Ok(self.read(|state| state.permissions.get(&id).map(|p| p.row.clone())))
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>> {
        let now = self.now();
        self.write(|state| state.apply_permission(id, owner, now))
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64> {
        let now = self.now();
        self.write(|state| state.settle_permissions(session, to, now))
    }

    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest> {
        let now = self.now();
        self.write(|state| state.request_cancel(run, user, box_id, now))
    }

    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>> {
        let now = self.now();
        Ok(self.read(|state| state.pending_commands(owner, box_id, now)))
    }

    async fn pending_stops(&self, owner: Uuid) -> Result<Vec<PendingStop>> {
        Ok(self.read(|state| state.pending_stops(owner)))
    }

    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.resolve_command(id, to, resolution, now))
    }

    async fn relay_view(&self, item: ItemId) -> Result<RelayView> {
        let now = self.now();
        Ok(self.read(|state| state.relay_view(item, now)))
    }

    async fn answer_permission(
        &self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
    ) -> Result<AnswerOutcome> {
        let now = self.now();
        self.write(|state| state.answer_permission(id, option_id, user, box_id, now))
    }

    async fn open_permissions(&self, scope: &Scope) -> Result<Vec<WaitingPermission>> {
        let now = self.now();
        Ok(self.read(|state| state.open_permissions(scope, now)))
    }

    // -- MOD-163 M1: project memory entries (plan D3-D6)

    async fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> Result<MemoryEntry> {
        let now = self.now();
        self.write(|state| state.create_memory_entry(project, new, now))
    }

    async fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> Result<MemoryUpdate> {
        let now = self.now();
        self.write(|state| {
            state.revise_memory_entry(id, expected_version, MemoryEdit::amend(patch), now)
        })
    }

    async fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let now = self.now();
        self.write(|state| {
            state.revise_memory_entry(
                id,
                expected_version,
                MemoryEdit::retire(author_id, box_id),
                now,
            )
        })
    }

    async fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> Result<MemorySupersede> {
        let now = self.now();
        self.write(|state| state.supersede_memory_entry(old, expected_version, new, now))
    }
    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite> {
        let now = self.now();
        self.write(|state| state.write_run_memory(fence, step, new, now))
    }

    // -- MOD-166 M1: memory freshness (blueprint D4)

    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>> {
        Ok(self.read(|state| {
            ids.iter()
                .filter_map(|id| Some((*id, state.requirements.get(id)?.version)))
                .collect()
        }))
    }

    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let now = self.now();
        self.write(|state| {
            state.revise_memory_entry(
                id,
                expected_version,
                MemoryEdit::flag(reason, box_id, at),
                now,
            )
        })
    }

    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let now = self.now();
        self.write(|state| {
            state.revise_memory_entry(
                id,
                expected_version,
                MemoryEdit::auto_retire(period, box_id, at),
                now,
            )
        })
    }

    async fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> Result<MemoryUpdate> {
        let pin_commit = match reconfirm.pin_commit.as_deref() {
            Some(raw) => Some(
                memory_pin_commit(raw)
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned(),
            ),
            None => None,
        };
        let reconfirm = MemoryReconfirm {
            pin_commit,
            ..reconfirm
        };
        let now = self.now();
        self.write(|state| {
            state.revise_memory_entry(id, expected_version, MemoryEdit::reconfirm(reconfirm), now)
        })
    }

    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate> {
        let answer = match answer {
            MemoryRevalidation::Reconfirm {
                pin_commit: Some(raw),
            } => MemoryRevalidation::Reconfirm {
                pin_commit: Some(
                    memory_pin_commit(&raw)
                        .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                        .to_owned(),
                ),
            },
            other => other,
        };
        let now = self.now();
        self.write(|state| {
            state.revalidate_memory_entry(fence, step, id, expected_version, answer, now)
        })
    }

    async fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let now = self.now();
        self.write(|state| {
            state.revise_memory_entry(
                id,
                expected_version,
                MemoryEdit::trust(trusted, author_id, box_id),
                now,
            )
        })
    }

    async fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let now = self.now();
        self.write(|state| {
            state.set_memory_facts(id, expected_version, facts, author_id, box_id, now)
        })
    }

    async fn memory_showings(&self, id: MemoryEntryId) -> Result<Vec<MemoryShowing>> {
        Ok(self.read(|state| state.memory_showings(id)))
    }

    // -- MOD-70: follow-ups for engine steps (plan D1-D5, D9)

    async fn request_follow_up(&self, new: NewFollowUp) -> Result<FollowUpRequest> {
        let now = self.now();
        self.write(|state| state.request_follow_up(new, now))
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool> {
        let now = self.now();
        self.write(|state| state.open_follow_ups(run, step, session, owner, now))
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>> {
        Ok(self.read(|state| state.next_follow_up(step, session)))
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome> {
        let now = self.now();
        self.write(|state| state.settle_follow_up(id, owner, to, now))
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64> {
        let now = self.now();
        Ok(self.write(|state| state.close_follow_ups(step, session, reason, now)))
    }

    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64> {
        let now = self.now();
        Ok(self.write(|state| state.close_dropped_follow_ups(run, owner, reason, now)))
    }

    async fn create_target(&self, new: NewTarget) -> Result<Target> {
        let now = self.now();
        self.write(|state| state.create_target(new, now))
    }

    async fn edit_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
        edit: TargetEdit,
    ) -> Result<CasOutcome<Target>> {
        let now = self.now();
        self.write(|state| state.edit_target(id, expected, edit, now))
    }

    async fn attach_child_box(&self, new: NewChildBox) -> Result<AttachedBox> {
        let now = self.now();
        self.write(|state| state.attach_child_box(new, now))
    }

    async fn bind_remote_box(&self, new: NewRemoteBox) -> Result<AttachedBox> {
        let now = self.now();
        self.write(|state| state.bind_remote_box(new, now))
    }

    async fn bind_remote_container(&self, new: NewRemoteContainer) -> Result<AttachedBox> {
        let now = self.now();
        self.write(|state| state.bind_remote_container(new, now))
    }

    async fn record_target_probe(&self, probe: &TargetProbe) -> Result<Target> {
        let now = self.now();
        self.write(|state| state.record_target_probe(probe, now))
    }

    async fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> Result<CasOutcome<Project>> {
        let now = self.now();
        self.write(|state| state.set_project_target(project, expected, target, now))
    }

    async fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> Result<CasOutcome<StepGraph>> {
        let now = self.now();
        self.write(|state| state.set_graph_target(graph, expected, target, now))
    }

    async fn default_target(&self) -> Result<Option<DefaultTarget>> {
        self.read(State::default_target)
    }

    async fn set_default_target(
        &self,
        target: Option<TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<DefaultTarget>>> {
        let now = self.now();
        self.write(|state| state.set_default_target(target, expected, now))
    }

    async fn retire_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<Target>> {
        let now = self.now();
        self.write(|state| state.retire_target(id, expected, now))
    }

    async fn delete_target(&self, id: TargetId) -> Result<()> {
        self.write(|state| state.delete_target(id))
    }

    async fn box_target(&self, box_id: BoxId) -> Result<Target> {
        // Both before the write lock: `this_user` takes the read lock (blueprint F-K).
        let user = self.this_user();
        let now = self.now();
        self.write(|state| state.box_target(user, box_id, now))
    }

    async fn box_choices(&self, item: ItemId) -> Result<BoxChoices> {
        let user = self.this_user();
        let at = self.now();
        self.read(|state| state.box_choices(user, item, at))
    }

    async fn liveness(&self, item: ItemId) -> Result<LivenessRead> {
        let at = self.now();
        Ok(self.read(|state| state.liveness(item, at)))
    }
}
