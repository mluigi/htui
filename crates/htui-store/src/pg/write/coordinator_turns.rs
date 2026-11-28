//! Coordinator turns under their host's lease (MOD-136 M3 S2, S3): `impl WriteStore for PgStore`
//! bodies for the start, the fenced finish, the sweep, the checklists due and the last turn.

use super::*;
use htui_core::model::{CoordinatorGroup, RELAYED_TURNS_MAX, RelayedTurn};
use htui_core::store::traits::{
    CHECKLIST_TURNS_DUE_MAX, checklist_turn_needs_a_graph_run, coordinator_turn_interrupted,
    relay_is_one_hop, relay_needs_a_workspace_turn, relay_target_not_below,
    relayed_turn_is_not_a_checklist,
};

/// The statuses of a turn that can hold a lease and that a dead host leaves behind.
const REAPABLE: [&str; 2] = ["running", "awaiting_approval"];

impl PgStore {
    /// A coordinator turn's `run` / `run_step` pair under its host's lease, in one transaction
    /// (MOD-136 M3 S2, S3).
    ///
    /// In `MemStore`'s order: the TTL (before anything is read), the spec's checks (the project, the
    /// owner, the box, the author, the agent: [`start_coordinator_run_impl`]'s sentences),
    /// `checklist_of` (one read: a `graph` run of the owner's project, else
    /// [`checklist_turn_needs_a_graph_run`]), then the reaping of the owner's live turn whose lease
    /// expired (one statement: the run `failed` with [`coordinator_turn_interrupted`]'s words and
    /// its lease released, its running step `failed`; the spec's own run is never the one reaped).
    /// The run is then inserted `ON CONFLICT DO NOTHING RETURNING id`, without a conflict target,
    /// so the one statement covers the primary key, `uq_run_coordinator_live` and
    /// `uq_run_checklist_of`, with the lease columns written from the database's clock. A row back
    /// (or the same `run_id` already stored, a replay) is `Started`, the step inserted `ON CONFLICT
    /// (id) DO NOTHING`. Else the turn that names `checklist_of` is `Checklisted`, else the owner's
    /// live turn, read with its position-0 step and its `lease_box_id`, is `Live`; a live turn
    /// that ended between the two statements is tried once more.
    ///
    /// A relayed spec (MOD-136 M4 S2) is checked after `checklist_of` and before the reaping, in
    /// [`check_relay`]'s order, and its run is inserted with `relayed_from`.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::start_coordinator_turn`]; [`StoreError::Backend`] if the owner's turns keep
    /// ending under the insert.
    pub(super) async fn start_coordinator_turn_impl(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> Result<TurnStart> {
        let ttl = lease_ttl_micros(lease.ttl)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let project = spec.owner.project();

        let owner = sqlx::query!(
            r#"SELECT slug,
                      owner_workspace_id AS "owner_workspace_id: WorkspaceId"
                 FROM project WHERE id = $1"#,
            project.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| {
            StoreError::Constraint(format!("run.project_id `{project}` references no project"))
        })?;
        match spec.owner {
            CoordinatorOwner::Project(_) if owner.owner_workspace_id.is_some() => {
                return Err(StoreError::Constraint(coordinator_owner_is_a_scope_row(
                    &owner.slug,
                )));
            }
            CoordinatorOwner::Workspace { workspace, .. }
                if owner.owner_workspace_id != Some(workspace) =>
            {
                return Err(StoreError::Constraint(coordinator_owner_not_the_scope_row(
                    &owner.slug,
                    workspace,
                )));
            }
            CoordinatorOwner::Project(_) | CoordinatorOwner::Workspace { .. } => {}
        }

        let known = sqlx::query!(
            r#"SELECT EXISTS (SELECT 1 FROM box WHERE id = $1) AS "box_known!",
                      EXISTS (SELECT 1 FROM app_user WHERE id = $2) AS "user_known!",
                      EXISTS (SELECT 1 FROM agent WHERE id = $3) AS "agent_known!""#,
            spec.target_box_id.as_uuid(),
            spec.started_by.as_uuid(),
            spec.agent_id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known.box_known {
            return Err(StoreError::Constraint(format!(
                "run.target_box_id `{}` references no box",
                spec.target_box_id
            )));
        }
        if !known.user_known {
            return Err(StoreError::Constraint(unknown_author(
                "run.started_by",
                spec.started_by,
            )));
        }
        if !known.agent_known {
            return Err(StoreError::Constraint(format!(
                "run_step.agent_id `{}` references no agent",
                spec.agent_id
            )));
        }

        if let Some(graph) = checklist_of {
            let named = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM run
                    WHERE id = $1 AND kind = 'graph' AND project_id = $2"#,
                graph.as_uuid(),
                project.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if named.is_none() {
                return Err(StoreError::Constraint(checklist_turn_needs_a_graph_run()));
            }
        }
        if let Some(origin) = spec.relayed_from {
            check_relay(&mut tx, spec, &owner.slug, origin, checklist_of).await?;
        }

        // A dead host's turn: the owner's live turn whose lease expired, never the spec's own run.
        sqlx::query!(
            "WITH dead AS ( \
                 UPDATE run SET status = 'failed', finished_at = clock_timestamp(), \
                                failure = $3, lease_owner = NULL, \
                                lease_expires_at = clock_timestamp() \
                  WHERE project_id = $1 AND kind = 'coordinator' AND id <> $2 \
                    AND status = ANY($4) \
                    AND lease_expires_at IS NOT NULL AND lease_expires_at <= clock_timestamp() \
                  RETURNING id) \
             UPDATE run_step SET status = 'failed', finished_at = clock_timestamp() \
              WHERE status = 'running' AND run_id IN (SELECT id FROM dead)",
            project.as_uuid(),
            spec.run_id.as_uuid(),
            coordinator_turn_interrupted(),
            &REAPABLE.map(str::to_owned)[..],
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        for _attempt in 0..2 {
            let inserted = sqlx::query!(
                r#"INSERT INTO run (id, project_id, workspace_id, item_id, kind, mode, status,
                                    target_box_id, executing_box_id, started_by, queued_at,
                                    started_at, finished_at, lease_owner, lease_box_id,
                                    lease_expires_at, checklist_of, relayed_from)
                   VALUES ($1, $2, $3, NULL, 'coordinator', 'manual', 'running', $4, $4, $5, $6,
                           $6, NULL, $7, $8,
                           clock_timestamp() + $9::bigint * interval '1 microsecond', $10, $11)
                   ON CONFLICT DO NOTHING
                   RETURNING id AS "id!: RunId""#,
                spec.run_id.as_uuid(),
                project.as_uuid(),
                spec.owner.workspace().map(WorkspaceId::as_uuid),
                spec.target_box_id.as_uuid(),
                spec.started_by.as_uuid(),
                spec.started_at,
                lease.owner,
                lease.box_id.as_uuid(),
                ttl,
                checklist_of.map(RunId::as_uuid),
                spec.relayed_from.map(RunId::as_uuid),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let stored = inserted.is_some()
                || sqlx::query_scalar!(
                    r#"SELECT 1 AS "one!" FROM run WHERE id = $1"#,
                    spec.run_id.as_uuid(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .is_some();
            if stored {
                sqlx::query!(
                    "INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name, \
                                           agent_id, model, status, started_at, finished_at) \
                     VALUES ($1, $2, 0, 1, 0, $3, $4, $5, 'running', $6, NULL) \
                     ON CONFLICT (id) DO NOTHING",
                    spec.step_id.as_uuid(),
                    spec.run_id.as_uuid(),
                    COORDINATOR_PHASE,
                    spec.agent_id.as_uuid(),
                    spec.model.as_str(),
                    spec.started_at,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(TurnStart::Started);
            }

            if let Some(graph) = checklist_of {
                let turn = sqlx::query_scalar!(
                    r#"SELECT id AS "id!: RunId" FROM run WHERE checklist_of = $1"#,
                    graph.as_uuid(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                if let Some(run) = turn {
                    tx.commit().await.map_err(map_sqlx)?;
                    return Ok(TurnStart::Checklisted { run });
                }
            }

            let live = sqlx::query!(
                r#"SELECT r.id AS "run!: RunId", s.id AS "step!: StepId",
                          r.lease_box_id AS "box_id?: BoxId"
                     FROM run r
                     JOIN run_step s ON s.run_id = r.id AND s.position = 0
                    WHERE r.project_id = $1
                      AND r.kind = 'coordinator'
                      AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
                    ORDER BY r.queued_at, r.id, s.attempt, s.fanout_index
                    LIMIT 1"#,
                project.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if let Some(live) = live {
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(TurnStart::Live {
                    run: live.run,
                    step: live.step,
                    box_id: live.box_id,
                });
            }
        }
        Err(StoreError::Backend(format!(
            "the coordinator turns of project {project} keep ending while a new one starts"
        )))
    }

    /// Ends a coordinator turn its host leased, in one transaction (MOD-136 M3 S2): the turn's
    /// running steps are locked first and the run second, the order `finish_chat_run` keeps against
    /// a usage write on the same step (MOD-77 D5). The run moves `WHERE lease_owner = owner` and
    /// not terminal; with no row moved, a run that exists is `false` and one that does not is
    /// `NotFound`. Then the running steps follow.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a status that is not `done`, `failed` or `cancelled`;
    /// [`StoreError::NotFound`] for no such run.
    pub(super) async fn finish_coordinator_turn_impl(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> Result<bool> {
        let step_status = chat_step_status(status)
            .ok_or_else(|| StoreError::Constraint(not_a_terminal_status(status)))?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query!(
            "SELECT id FROM run_step WHERE run_id = $1 AND status = 'running' \
              ORDER BY id FOR NO KEY UPDATE",
            run.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let moved = sqlx::query!(
            "UPDATE run SET status = $3, finished_at = clock_timestamp(), failure = $4, \
                            lease_owner = NULL, lease_expires_at = clock_timestamp() \
              WHERE id = $1 AND kind = 'coordinator' AND lease_owner = $2 \
                AND status NOT IN ('done', 'failed', 'cancelled')",
            run.as_uuid(),
            owner,
            status.as_str(),
            failure,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if moved == 0 {
            let exists = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM run WHERE id = $1"#,
                run.as_uuid()
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
            return if exists {
                Ok(false)
            } else {
                Err(StoreError::NotFound {
                    entity: "run",
                    id: run.to_string(),
                })
            };
        }

        sqlx::query!(
            "UPDATE run_step SET status = $2, finished_at = clock_timestamp() \
              WHERE run_id = $1 AND status = 'running'",
            run.as_uuid(),
            step_status.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// The sweep of a box's dead turns (MOD-136 M3 S2, S3): one statement fails every `running`
    /// coordinator turn of `box_id` with no lease or one expired by `now`, with its running steps.
    /// The runs it moved come back oldest first by `(queued_at, id)`.
    pub(super) async fn reap_coordinator_turns_impl(
        &self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"WITH dead AS (
                   UPDATE run SET status = 'failed', finished_at = $2, failure = $3,
                                  lease_owner = NULL, lease_expires_at = $2
                    WHERE kind = 'coordinator' AND status = 'running' AND executing_box_id = $1
                      AND (lease_expires_at IS NULL OR lease_expires_at <= $2)
                    RETURNING id, queued_at),
               steps AS (
                   UPDATE run_step SET status = 'failed', finished_at = $2
                    WHERE status = 'running' AND run_id IN (SELECT id FROM dead))
               SELECT id AS "id!: RunId" FROM dead ORDER BY queued_at, id"#,
            box_id.as_uuid(),
            now,
            coordinator_turn_interrupted(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The checklists waiting for a turn on `box_id` (MOD-136 M3 S2, S7): the `items` projection's
    /// own `done` rule (`open`, the latest non-cancelled graph run `done`, every record of that run
    /// `landed` or `pr_merged`: `latest_run_landing`'s) over the runs `box_id` drove, in a project
    /// whose `settings` hold a non-null `coordinator`, whose run no turn names; by
    /// `(run.finished_at, item.id)`, at most [`CHECKLIST_TURNS_DUE_MAX`].
    pub(super) async fn checklist_turns_due_impl(
        &self,
        box_id: BoxId,
    ) -> Result<Vec<ChecklistDue>> {
        let limit = i64::try_from(CHECKLIST_TURNS_DUE_MAX).unwrap_or(i64::MAX);
        let rows = sqlx::query!(
            r#"SELECT i.id         AS "item: ItemId",
                      i.key        AS "item_key!",
                      i.project_id AS "project: ProjectId",
                      lr.id        AS "run: RunId",
                      lr.started_by AS "started_by: UserId"
                 FROM item i
                 JOIN project p ON p.id = i.project_id
                 JOIN LATERAL (
                       SELECT r.id, r.status, r.started_by, r.executing_box_id, r.finished_at
                         FROM run r
                        WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                        ORDER BY r.queued_at DESC, r.id DESC
                        LIMIT 1
                      ) lr ON true
                WHERE i.status = 'open'
                  AND lr.status = 'done'
                  AND lr.executing_box_id = $1
                  AND NOT EXISTS (SELECT 1 FROM integration g
                                   WHERE g.run_id = lr.id
                                     AND g.state NOT IN ('landed', 'pr_merged'))
                  AND jsonb_typeof(p.settings -> 'coordinator') <> 'null'
                  AND NOT EXISTS (SELECT 1 FROM run t WHERE t.checklist_of = lr.id)
                ORDER BY lr.finished_at, i.id
                LIMIT $2"#,
            box_id.as_uuid(),
            limit,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| ChecklistDue {
                item: row.item,
                item_key: row.item_key,
                project: row.project,
                owner: CoordinatorOwner::Project(row.project),
                run: row.run,
                started_by: row.started_by,
            })
            .collect())
    }

    /// The turns whose `relayed_from` names a coordinator turn of `project`, newest first by
    /// `(started_at, id)`, with their position-0 step (MOD-136 M4 S2).
    pub(super) async fn relayed_turns_impl(
        &self,
        project: ProjectId,
        limit: u8,
    ) -> Result<Vec<RelayedTurn>> {
        let rows = sqlx::query!(
            r#"SELECT t.id          AS "run!: RunId",
                      s.id          AS "step!: StepId",
                      t.project_id  AS "project!: ProjectId",
                      t.relayed_from AS "origin!: RunId",
                      t.status      AS "status!: RunStatus",
                      t.started_at  AS "started_at!",
                      t.finished_at,
                      t.failure
                 FROM run t
                 JOIN run o ON o.id = t.relayed_from
                 JOIN LATERAL (SELECT id FROM run_step
                                WHERE run_id = t.id AND position = 0
                                ORDER BY attempt, fanout_index LIMIT 1) s ON true
                WHERE o.project_id = $1
                  AND o.kind = 'coordinator'
                ORDER BY t.started_at DESC, t.id DESC
                LIMIT $2"#,
            project.as_uuid(),
            i64::from(limit.min(RELAYED_TURNS_MAX)),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| RelayedTurn {
                run: row.run,
                step: row.step,
                project: row.project,
                origin: row.origin,
                status: row.status,
                started_at: row.started_at,
                finished_at: row.finished_at,
                failure: row.failure,
            })
            .collect())
    }

    /// The coordinator conversations of `workspace` (MOD-136 M4 S9), in one statement: the
    /// workspace's scope row first, then its member projects by `(position, slug)`, each
    /// left-joined to a count of its coordinator runs and to its newest by `(started_at, id)`.
    /// A workspace always has its scope row, so no row at all is an unknown workspace.
    pub(super) async fn coordinator_groups_impl(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<CoordinatorGroup>> {
        let rows = sqlx::query!(
            r#"WITH owners AS (
                   SELECT p.id AS project_id, p.slug, true AS is_scope, 0::int4 AS position
                     FROM project p
                    WHERE p.owner_workspace_id = $1
                   UNION ALL
                   SELECT p.id, p.slug, false, wp.position
                     FROM workspace_project wp
                     JOIN project p ON p.id = wp.project_id
                    WHERE wp.workspace_id = $1)
               SELECT o.project_id AS "project_id!: ProjectId",
                      o.slug       AS "slug!",
                      o.is_scope   AS "is_scope!",
                      c.turns      AS "turns!",
                      l.run        AS "run?: RunId",
                      l.step       AS "step?: StepId",
                      l.status     AS "status?: RunStatus",
                      l.agent_id   AS "agent_id?: AgentId",
                      l.executing_box AS "executing_box?: BoxId",
                      l.started_at,
                      l.finished_at
                 FROM owners o
                 CROSS JOIN LATERAL (SELECT count(*) AS turns FROM run r
                                      WHERE r.project_id = o.project_id
                                        AND r.kind = 'coordinator') c
                 LEFT JOIN LATERAL (
                      SELECT r.id AS run, s.id AS step, r.status, s.agent_id,
                             r.executing_box_id AS executing_box, r.started_at, r.finished_at
                        FROM run r
                        JOIN run_step s ON s.run_id = r.id AND s.position = 0
                       WHERE r.project_id = o.project_id
                         AND r.kind = 'coordinator'
                       ORDER BY r.started_at DESC NULLS LAST, r.id DESC, s.attempt, s.fanout_index
                       LIMIT 1) l ON true
                ORDER BY o.is_scope DESC, o.position, o.slug"#,
            workspace.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if rows.is_empty() {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            });
        }
        Ok(rows
            .into_iter()
            .map(|row| {
                let owner = if row.is_scope {
                    CoordinatorOwner::Workspace {
                        workspace,
                        scope_row: row.project_id,
                    }
                } else {
                    CoordinatorOwner::Project(row.project_id)
                };
                let latest = match (row.run, row.step, row.status) {
                    (Some(run), Some(step), Some(status)) => Some(CoordinatorTurn {
                        run,
                        step,
                        status,
                        agent_id: row.agent_id,
                        executing_box: row.executing_box,
                        finished_at: row.finished_at,
                    }),
                    _ => None,
                };
                CoordinatorGroup {
                    owner,
                    slug: row.slug,
                    turns: u32::try_from(row.turns).unwrap_or(u32::MAX),
                    latest,
                    latest_started_at: row.started_at,
                }
            })
            .collect())
    }

    /// The owner's newest terminal coordinator turn by `(started_at, id)`, with its position-0 step
    /// (MOD-136 M3 S2, S5).
    pub(super) async fn last_coordinator_turn_impl(
        &self,
        project: ProjectId,
    ) -> Result<Option<CoordinatorTurn>> {
        let row = sqlx::query!(
            r#"SELECT r.id        AS "run: RunId",
                      s.id        AS "step: StepId",
                      r.status    AS "status: RunStatus",
                      s.agent_id  AS "agent_id?: AgentId",
                      r.executing_box_id AS "executing_box?: BoxId",
                      r.finished_at
                 FROM run r
                 JOIN run_step s ON s.run_id = r.id AND s.position = 0
                WHERE r.project_id = $1
                  AND r.kind = 'coordinator'
                  AND r.status IN ('done', 'failed', 'cancelled')
                ORDER BY r.started_at DESC NULLS LAST, r.id DESC, s.attempt, s.fanout_index
                LIMIT 1"#,
            project.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| CoordinatorTurn {
            run: row.run,
            step: row.step,
            status: row.status,
            agent_id: row.agent_id,
            executing_box: row.executing_box,
            finished_at: row.finished_at,
        }))
    }
}

/// MOD-136 M4 S2: the relay checks of a relayed spec, in `MemStore`'s order: the origin is a live
/// `coordinator` run, else [`relay_needs_a_workspace_turn`]; it is not itself relayed, else
/// [`relay_is_one_hop`]; its project is a scope row, else [`relay_needs_a_workspace_turn`]; the spec's
/// owner is a `workspace_project` member of that workspace (a `Project` owner, never the scope row),
/// else [`relay_target_not_below`] naming the owner's `slug` and the origin's scope row; and
/// `checklist_of` is none, else [`relayed_turn_is_not_a_checklist`]. One read of the origin with its
/// project, one of the membership.
async fn check_relay(
    tx: &mut PgConnection,
    spec: &CoordinatorRunSpec,
    slug: &str,
    origin: RunId,
    checklist_of: Option<RunId>,
) -> Result<()> {
    let row = sqlx::query!(
        r#"SELECT r.relayed_from IS NOT NULL AS "relayed!",
                  p.owner_workspace_id AS "workspace: WorkspaceId",
                  p.slug AS "scope_slug!"
             FROM run r
             JOIN project p ON p.id = r.project_id
            WHERE r.id = $1
              AND r.kind = 'coordinator'
              AND r.status IN ('running', 'awaiting_approval')"#,
        origin.as_uuid(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::Constraint(relay_needs_a_workspace_turn()))?;
    if row.relayed {
        return Err(StoreError::Constraint(relay_is_one_hop()));
    }
    let workspace = row
        .workspace
        .ok_or_else(|| StoreError::Constraint(relay_needs_a_workspace_turn()))?;
    let member = match spec.owner {
        CoordinatorOwner::Project(project) => sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM workspace_project
                               WHERE workspace_id = $1 AND project_id = $2) AS "member!""#,
            workspace.as_uuid(),
            project.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?,
        CoordinatorOwner::Workspace { .. } => false,
    };
    if !member {
        return Err(StoreError::Constraint(relay_target_not_below(
            slug,
            &row.scope_slug,
        )));
    }
    if checklist_of.is_some() {
        return Err(StoreError::Constraint(relayed_turn_is_not_a_checklist()));
    }
    Ok(())
}
