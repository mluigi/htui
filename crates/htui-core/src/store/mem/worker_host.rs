//! `impl WorkerHost for MemStore` and `impl BoxHeartbeat for MemStore` (MOD-47 M2).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::model::{
    AgentBox, AgentSummary, BatchId, BoundCommand, BoundEnvPreset, BoundMcp, BoundSkill, BoxId,
    BoxInfo, BoxProfile, BoxRow, DocumentHead, Executor, Item, ItemId, ItemSummary, PhaseAgent,
    PhaseId, ProjectId, PromptTemplate, QueueBatch, QueueEntry, RepoBoxPath, ResolveScope,
    ResolvedGraph, Run, RunId, RunStep, RunSummary, Scope, StepGraphId, UserId, WorkspaceSummary,
};
use crate::store::error::{Result, StoreError};
use crate::store::{BoxHeartbeat, MemStore, ReadStore, WorkerHost};

impl WorkerHost for MemStore {
    type Store = Self;

    fn writer(&self) -> Option<Self::Store> {
        Some(self.clone())
    }

    async fn box_info(&self) -> Result<Option<BoxInfo>> {
        Self::box_info(self).await
    }

    async fn this_user(&self) -> Result<UserId> {
        Self::this_user(self).ok_or_else(|| StoreError::NotFound {
            entity: "app_user",
            id: "default".to_owned(),
        })
    }

    async fn app_settings(&self) -> Result<BTreeMap<String, Value>> {
        Self::app_settings(self).await
    }

    async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> {
        Self::box_profile(self, id).await
    }

    async fn agents(&self) -> Result<Vec<AgentSummary>> {
        Self::agents(self).await
    }

    async fn box_row(&self, id: BoxId) -> Result<Option<BoxRow>> {
        Self::box_row(self, id).await
    }

    async fn repo_paths(&self, box_id: BoxId) -> Result<Vec<RepoBoxPath>> {
        Self::repo_paths(self, box_id).await
    }

    async fn workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        Self::workspaces(self).await
    }

    async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        Self::active_runs_on_box(self, box_id).await
    }

    async fn item(&self, id: ItemId) -> Result<Option<Item>> {
        ReadStore::item(self, id).await
    }

    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>> {
        ReadStore::documents(self, id).await
    }

    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        ReadStore::runs(self, id).await
    }

    async fn run(&self, id: RunId) -> Result<Option<Run>> {
        ReadStore::run(self, id).await
    }

    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>> {
        ReadStore::run_steps(self, run).await
    }

    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        Self::resolve_graph(self, item).await
    }

    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        Self::resolve_graph_by_id(self, graph).await
    }

    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        Self::phase_agents(self, phase).await
    }

    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        Self::prompt_template(self, project, name, version).await
    }

    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        Self::agent_boxes(self, box_id).await
    }

    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        Self::bound_skills(self, scope).await
    }

    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        Self::bound_mcp_servers(self, scope).await
    }

    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        Self::bound_commands(self, scope).await
    }

    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        Self::bound_env_presets(self, scope).await
    }

    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        Self::missing_tags(self, item, box_id).await
    }

    async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        Self::queued_runs_on_box(self, box_id).await
    }

    async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        Self::ready_items(self, scope, box_id).await
    }

    async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        Self::running_runs_on_box(self, box_id).await
    }

    async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        Self::queue_entries(self, box_id).await
    }

    async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        Self::open_batch_of(self, box_id).await
    }

    async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        Self::batch_cancelled_items(self, batch).await
    }

    async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        Self::prune_finished_entries(self, box_id).await
    }

    async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        Self::close_drained_batch(self, batch, seen, at).await
    }

    async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        Self::batch_spend(self, batch).await
    }

    async fn project_settings(&self, project: ProjectId) -> Result<Option<Value>> {
        Self::project_settings(self, project).await
    }
}

impl BoxHeartbeat for MemStore {
    fn box_id(&self) -> BoxId {
        self.read(|state| state.this_box).unwrap_or_default()
    }

    async fn touch_box(&self, role: &Executor) -> Result<bool> {
        let Some(id) = self.read(|state| state.this_box) else {
            return Ok(false);
        };
        Ok(Self::touch_box(self, id, role))
    }
}
