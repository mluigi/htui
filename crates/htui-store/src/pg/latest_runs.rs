//! `WorkerStore::latest_graph_runs` on Postgres (MOD-136 M4 S2): the runs below a coordinator in
//! three reads instead of two per item.
//!
//! Inherent on [`PgStore`], as `workspace_reads` are: `htui_store::worker` forwards to it. The run
//! statement repeats [`ReadStore::runs`]' projection and `latest_graph_run`'s rule (`kind =
//! 'graph'`, not `cancelled`, newest by `(queued_at, id)`); the steps are [`PgStore::step_rows`], the
//! statement `runs` reads them with, so the two answer a run the same way.

use std::collections::{HashMap, HashSet};

use htui_core::model::{
    IntegrateMode, Integration, IntegrationState, ItemId, LATEST_GRAPH_RUNS_MAX, LatestGraphRun,
    ProjectId, RepoId, RunId, RunStepSummary, RunSummary, StepId, TargetId, TargetSource,
    latest_graph_runs_too_many,
};
use htui_core::store::{Result, StoreError};
use uuid::Uuid;

use super::PgStore;
use super::rows::RunRow;
use crate::error::map_sqlx;

impl PgStore {
    /// `WorkerStore::latest_graph_runs`: each of `items`' newest non-cancelled graph run with its
    /// steps and integration records, in the order of `items` (a repeat once); an item with no
    /// such run is left out. The three reads are not one snapshot: a run that finishes between
    /// them answers with the records it had when the last read ran, as `runs` then `integrations`
    /// would.
    ///
    /// # Errors
    /// [`StoreError::Constraint`] with [`latest_graph_runs_too_many`] for more than
    /// [`LATEST_GRAPH_RUNS_MAX`] items, before anything is read; the database's own failures,
    /// through [`map_sqlx`].
    pub(crate) async fn latest_graph_runs_impl(
        &self,
        items: &[ItemId],
    ) -> Result<Vec<LatestGraphRun>> {
        if items.len() > LATEST_GRAPH_RUNS_MAX {
            return Err(StoreError::Constraint(latest_graph_runs_too_many()));
        }
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let item_ids: Vec<Uuid> = items.iter().map(|item| item.as_uuid()).collect();
        let runs = sqlx::query_as!(
            RunRow,
            r#"
            SELECT DISTINCT ON (r.item_id)
                   r.id               AS "id: RunId",
                   r.item_id          AS "item_id: ItemId",
                   r.project_id       AS "project_id: ProjectId",
                   r.kind             AS "kind: htui_core::model::RunKind",
                   r.mode             AS "mode: htui_core::model::RunMode",
                   r.status           AS "status: htui_core::model::RunStatus",
                   r.target_box_id    AS "target_box_id: htui_core::model::BoxId",
                   r.target_id        AS "target_id?: TargetId",
                   t.name             AS "target_name?",
                   r.target_source    AS "target_source?: TargetSource",
                   r.executing_box_id AS "executing_box_id: htui_core::model::BoxId",
                   COALESCE(b.hostname, '') AS "box_hostname!",
                   r.queued_at,
                   r.started_at,
                   r.finished_at,
                   r.failure,
                   r.parent_run_id    AS "parent_run_id: RunId",
                   r.parent_step_id   AS "parent_step_id: StepId"
              FROM run r
              LEFT JOIN box b ON b.id = COALESCE(r.executing_box_id, r.target_box_id)
              LEFT JOIN target t ON t.id = r.target_id
             WHERE r.kind = 'graph' AND r.status <> 'cancelled' AND r.item_id = ANY($1)
             ORDER BY r.item_id, r.queued_at DESC, r.id DESC
            "#,
            &item_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if runs.is_empty() {
            return Ok(Vec::new());
        }

        let run_ids: Vec<Uuid> = runs.iter().map(|run| run.id.as_uuid()).collect();
        let step_rows = self.step_rows(&run_ids).await?;
        let records = sqlx::query_as!(
            Integration,
            r#"
            SELECT run_id        AS "run_id: RunId",
                   repo_id       AS "repo_id: RepoId",
                   project_id    AS "project_id: ProjectId",
                   mode          AS "mode: IntegrateMode",
                   remote,
                   target_branch,
                   state         AS "state: IntegrationState",
                   refusal,
                   landed_hash,
                   pr_ref,
                   pr_url,
                   created_at,
                   updated_at
              FROM integration
             WHERE run_id = ANY($1)
             ORDER BY run_id, repo_id
            "#,
            &run_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut steps: HashMap<RunId, Vec<RunStepSummary>> = HashMap::new();
        for step in step_rows {
            steps
                .entry(step.run_id)
                .or_default()
                .push(step.into_summary());
        }
        let mut integrations: HashMap<RunId, Vec<Integration>> = HashMap::new();
        for record in records {
            integrations.entry(record.run_id).or_default().push(record);
        }
        let mut latest: HashMap<ItemId, RunSummary> = HashMap::new();
        for run in runs {
            if let Some(item) = run.item_id {
                let own = steps.remove(&run.id).unwrap_or_default();
                latest.insert(item, run.into_summary(own));
            }
        }

        let mut seen = HashSet::new();
        Ok(items
            .iter()
            .filter(|item| seen.insert(**item))
            .filter_map(|item| {
                let run = latest.remove(item)?;
                Some(LatestGraphRun {
                    item: *item,
                    integrations: integrations.remove(&run.id).unwrap_or_default(),
                    run,
                })
            })
            .collect())
    }
}
