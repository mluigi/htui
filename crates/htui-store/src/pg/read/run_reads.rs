//! The `run_reads` topic of `read`.

use super::*;

impl PgStore {
    /// Runs newest first, each with its steps.
    ///
    /// Two statements rather than one `LEFT JOIN` with a row per step: a run with no steps must
    /// still appear, and [`RunSummary`] is a nested shape.
    pub(super) async fn runs_impl(&self, id: ItemId) -> Result<Vec<RunSummary>> {
        let runs = sqlx::query_as!(
            RunRow,
            r#"
            SELECT r.id               AS "id: RunId",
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
             WHERE r.item_id = $1
             ORDER BY r.queued_at DESC
            "#,
            id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if runs.is_empty() {
            return Ok(Vec::new());
        }

        let run_ids: Vec<Uuid> = runs.iter().map(|run| run.id.as_uuid()).collect();
        let steps = self.step_rows(&run_ids).await?;

        Ok(runs
            .into_iter()
            .map(|run| {
                let own: Vec<RunStepSummary> = steps
                    .iter()
                    .filter(|step| step.run_id == run.id)
                    .cloned()
                    .map(StepRow::into_summary)
                    .collect();
                run.into_summary(own)
            })
            .collect())
    }

    /// The step's replay log, `seq` ascending (ANA-9 §7.5). No rows at all is `Ok(None)`, which
    /// §6.1 reads as "not cached" rather than as an error.
    pub(super) async fn step_events_impl(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>> {
        let events = sqlx::query_as!(
            SessionEvent,
            r#"
            SELECT run_step_id AS "run_step_id: StepId",
                   seq,
                   turn,
                   kind         AS "kind: htui_core::model::EventKind",
                   role         AS "role: htui_core::model::EventRole",
                   tool_call_id,
                   payload,
                   raw,
                   at
              FROM session_event WHERE run_step_id = $1 ORDER BY seq
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok((!events.is_empty()).then_some(events))
    }

    /// MOD-43 M2 P3: the step's run and status with its rows from `from` on, in **one
    /// statement**, so the status and the rows share a snapshot and a terminal status never
    /// comes with a row set read before the last flush committed. The `LEFT JOIN` keeps the
    /// step's row when no event matches; its event columns are then all `NULL`, and such a row
    /// carries no event. No `run_step` row at all is `Ok(None)`.
    pub(super) async fn step_tail_impl(&self, step: StepId, from: i32) -> Result<Option<StepTail>> {
        let rows = sqlx::query!(
            r#"
            SELECT s.run_id        AS "run_id!: RunId",
                   s.status        AS "status!: StepStatus",
                   e.seq           AS "seq?",
                   e.turn          AS "turn?",
                   e.kind          AS "kind?: htui_core::model::EventKind",
                   e.role          AS "role?: htui_core::model::EventRole",
                   e.tool_call_id,
                   e.payload       AS "payload?",
                   e.raw,
                   e.at            AS "at?"
              FROM run_step s
              LEFT JOIN session_event e ON e.run_step_id = s.id AND e.seq >= $2
             WHERE s.id = $1
             ORDER BY e.seq
            "#,
            step.as_uuid(),
            from.max(0),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let Some(first) = rows.first() else {
            return Ok(None);
        };
        let (run, status) = (first.run_id, first.status);
        let mut events = Vec::with_capacity(rows.len());
        for row in rows {
            let (Some(seq), Some(turn), Some(kind), Some(role), Some(payload), Some(at)) =
                (row.seq, row.turn, row.kind, row.role, row.payload, row.at)
            else {
                continue; // the step's row with no event joined
            };
            events.push(SessionEvent {
                run_step_id: step,
                seq,
                turn,
                kind,
                role,
                tool_call_id: row.tool_call_id,
                payload,
                raw: row.raw,
                at,
            });
        }
        Ok(Some(StepTail {
            run,
            status,
            events,
        }))
    }

    // ---- ANA-2 §8's five run reads (MOD-4 milestone 1, plan D1) --------------------------------

    /// The whole `run` row, lease columns and all — not [`RunSummary`], which the Runs pane reads
    /// and which carries no lease (blueprint F-S).
    pub(super) async fn run_impl(&self, id: RunId) -> Result<Option<Run>> {
        sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Every step of the run, judge first within its position and attempt: `fanout_index` ascending
    /// puts `-1` before `0` without a special case (ANA-2 §4.5).
    pub(super) async fn run_steps_impl(&self, run: RunId) -> Result<Vec<RunStep>> {
        sqlx::query_as!(
            RunStep,
            r#"
            SELECT id                  AS "id: StepId",
                   run_id              AS "run_id: RunId",
                   position,
                   attempt,
                   fanout_index,
                   phase_name,
                   agent_id            AS "agent_id: AgentId",
                   model,
                   status              AS "status: StepStatus",
                   gate_outcome        AS "gate_outcome: GateOutcome",
                   gate_note,
                   selected,
                   exit_code,
                   prompt_digest,
                   trim_record,
                   usage,
                   isolation_path,
                   started_at,
                   finished_at,
                   verify_outcome      AS "verify_outcome: VerifyOutcome",
                   verify_exit_code,
                   promoted_at,
                   branch,
                   role                AS "role: StepRole",
                   parent_step_id      AS "parent_step_id: StepId",
                   node_key,
                   updated_at
              FROM run_step
             WHERE run_id = $1
             ORDER BY position, attempt, fanout_index
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    pub(super) async fn step_trees_impl(&self, step: StepId) -> Result<Vec<RunStepTree>> {
        sqlx::query_as!(
            RunStepTree,
            r#"
            SELECT run_step_id AS "run_step_id: StepId",
                   repo_id     AS "repo_id: RepoId",
                   mode        AS "mode: Isolation",
                   path,
                   base_ref,
                   dirty,
                   files_changed
              FROM run_step_tree WHERE run_step_id = $1 ORDER BY repo_id
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    pub(super) async fn step_commits_impl(&self, step: StepId) -> Result<Vec<RunStepCommit>> {
        sqlx::query_as!(
            RunStepCommit,
            r#"
            SELECT run_step_id AS "run_step_id: StepId",
                   repo_id     AS "repo_id: RepoId",
                   before_hash,
                   after_hash
              FROM run_step_commit WHERE run_step_id = $1 ORDER BY repo_id
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-72 plan D2, D3: per `(step, tool_kind)`, the item's `tool_call` rows. The kind is
    /// guarded by `jsonb_typeof` (blueprint E3): `->>` alone turns a number into its text, where
    /// `MemStore` and the mirror answer `other`.
    pub(super) async fn tool_call_counts_impl(&self, item: ItemId) -> Result<Vec<ToolCallCount>> {
        let rows = sqlx::query!(
            r#"
            SELECT e.run_step_id AS "step!: StepId",
                   CASE WHEN jsonb_typeof(e.payload->'tool_kind') = 'string'
                        THEN e.payload->>'tool_kind' ELSE 'other' END AS "tool_kind!",
                   COUNT(*) AS "calls!"
              FROM session_event e
              JOIN run_step s ON s.id = e.run_step_id
              JOIN run r      ON r.id = s.run_id
             WHERE r.item_id = $1 AND e.kind = 'tool_call'
             GROUP BY 1, 2
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let mut counts: Vec<ToolCallCount> = rows
            .into_iter()
            .map(|row| ToolCallCount {
                step: row.step,
                tool_kind: row.tool_kind,
                // Blueprint H-5, E4: saturate; an `as` would wrap silently.
                calls: u32::try_from(row.calls).unwrap_or(u32::MAX),
            })
            .collect();
        ToolCallCount::sort_canonical(&mut counts);
        Ok(counts)
    }

    /// MOD-69 plan D1, D2: five reads — the candidate items, their active runs, those runs' steps,
    /// their latest graph run's refused records (MOD-133 M2 E4) and their close-out rows (MOD-135
    /// S1, S2) — grouped and ordered by `WaitingCandidate::assemble`. A display read: the
    /// statements need not share a snapshot (blueprint H-7). The run read's `status IN (...)` is
    /// `LIVE_RUN_STATUSES`' literal (blueprint H-24). A candidate is `blocked`, owns a run at
    /// `awaiting_approval` (MOD-144), is `open` over a latest graph run (`kind = 'graph'`,
    /// `cancelled` skipped, by `(queued_at, id)`) that is `done` and holds a `refused` record
    /// (MOD-133 M2 E4), or waits for its close-out: `open`, no live graph run, and that latest run
    /// `done` with every record `landed | pr_merged | pr_closed` (MOD-135 S1).
    pub(super) async fn waiting_candidates_impl(
        &self,
        scope: &Scope,
    ) -> Result<Vec<WaitingCandidate>> {
        if scope.is_empty() {
            return Ok(Vec::new());
        }
        let projects = project_uuids(scope);
        let items = sqlx::query_as!(
            Item,
            r#"
            SELECT i.id            AS "id: ItemId",
                   i.project_id    AS "project_id: ProjectId",
                   i.kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   i.key_prefix,
                   i.key_number,
                   i.key           AS "key!",
                   i.title,
                   i.body,
                   i.status        AS "status: htui_core::model::Status",
                   i.priority,
                   i.required_tags,
                   i.touched_paths,
                   i.step_graph_id AS "step_graph_id: htui_core::model::StepGraphId",
                   i.target_id     AS "target_id: htui_core::model::TargetId",
                   i.version,
                   i.created_by    AS "created_by: htui_core::model::UserId",
                   i.created_at,
                   i.updated_at,
                   i.closed_at,
                   i.resolution    AS "resolution: htui_core::model::Resolution"
              FROM item i
             WHERE i.project_id = ANY($1)
               AND (i.status = 'blocked'
                    OR EXISTS (SELECT 1 FROM run r
                                WHERE r.item_id = i.id AND r.status = 'awaiting_approval')
                    OR (i.status = 'open'
                        AND EXISTS (
                            SELECT 1 FROM (SELECT r.id, r.status FROM run r
                                            WHERE r.item_id = i.id AND r.kind = 'graph'
                                              AND r.status <> 'cancelled'
                                            ORDER BY r.queued_at DESC, r.id DESC
                                            LIMIT 1) lr
                              JOIN integration g ON g.run_id = lr.id
                             WHERE lr.status = 'done' AND g.state = 'refused'))
                    OR (i.status = 'open'
                        AND NOT EXISTS (
                            SELECT 1 FROM run lv
                             WHERE lv.item_id = i.id AND lv.kind = 'graph'
                               AND lv.status IN ('queued','running','awaiting_approval','stopped','waiting'))
                        AND EXISTS (
                            SELECT 1 FROM (SELECT r.id, r.status FROM run r
                                            WHERE r.item_id = i.id AND r.kind = 'graph'
                                              AND r.status <> 'cancelled'
                                            ORDER BY r.queued_at DESC, r.id DESC
                                            LIMIT 1) lr
                             WHERE lr.status = 'done'
                               AND NOT EXISTS (
                                   SELECT 1 FROM integration g
                                    WHERE g.run_id = lr.id
                                      AND g.state NOT IN ('landed','pr_merged','pr_closed')))))
            "#,
            &projects[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if items.is_empty() {
            return Ok(Vec::new());
        }

        let item_ids: Vec<Uuid> = items.iter().map(|item| item.id.as_uuid()).collect();
        let runs = sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run
             WHERE item_id = ANY($1)
               AND status IN ('queued','running','awaiting_approval','stopped','waiting')
            "#,
            &item_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        let run_ids: Vec<Uuid> = runs.iter().map(|run| run.id.as_uuid()).collect();
        let steps = if run_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as!(
                RunStep,
                r#"
                SELECT id                  AS "id: StepId",
                       run_id              AS "run_id: RunId",
                       position,
                       attempt,
                       fanout_index,
                       phase_name,
                       agent_id            AS "agent_id: AgentId",
                       model,
                       status              AS "status: StepStatus",
                       gate_outcome        AS "gate_outcome: GateOutcome",
                       gate_note,
                       selected,
                       exit_code,
                       prompt_digest,
                       trim_record,
                       usage,
                       isolation_path,
                       started_at,
                       finished_at,
                       verify_outcome      AS "verify_outcome: VerifyOutcome",
                       verify_exit_code,
                       promoted_at,
                       branch,
                       role                AS "role: StepRole",
                       parent_step_id      AS "parent_step_id: StepId",
                       node_key,
                       updated_at
                  FROM run_step
                 WHERE run_id = ANY($1)
                "#,
                &run_ids[..],
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx)?
        };

        // MOD-133 M2 E4: the refused records of each open candidate's latest graph run, when that
        // run is `done` (the item filter's third arm, record by record). `refusal` is non-null
        // on a `refused` record (`chk_integration_refusal`).
        let refused = sqlx::query!(
            r#"
            SELECT i.id            AS "item_id!: ItemId",
                   lr.id           AS "run!: RunId",
                   g.repo_id       AS "repo!: RepoId",
                   rp.name         AS "repo_name!",
                   g.mode          AS "mode!: IntegrateMode",
                   g.target_branch AS "target_branch!",
                   g.refusal       AS "refusal!",
                   g.updated_at    AS "since!",
                   lr.queued_at    AS "run_queued_at!"
              FROM item i
              JOIN LATERAL (
                    SELECT r.id, r.status, r.queued_at FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              JOIN integration g ON g.run_id = lr.id AND g.state = 'refused'
              JOIN repo rp       ON rp.id = g.repo_id
             WHERE i.id = ANY($1) AND i.status = 'open' AND lr.status = 'done'
            "#,
            &item_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(|row| {
            (
                row.item_id,
                RefusedLanding {
                    run: row.run,
                    repo: row.repo,
                    repo_name: row.repo_name,
                    mode: row.mode,
                    target_branch: row.target_branch,
                    refusal: row.refusal,
                    since: row.since,
                    run_queued_at: row.run_queued_at,
                },
            )
        })
        .collect();

        // MOD-135 S1, S2: the close-out row of each candidate the item filter's fourth arm let in,
        // since the later of its latest graph run's `updated_at` and every record's
        // (`GREATEST` ignores the `NULL` of a run with no records).
        let close_outs = sqlx::query!(
            r#"
            SELECT i.id         AS "item_id!: ItemId",
                   lr.id        AS "run!: RunId",
                   lr.queued_at AS "run_queued_at!",
                   GREATEST(lr.updated_at,
                            (SELECT MAX(g.updated_at) FROM integration g WHERE g.run_id = lr.id))
                                AS "since!"
              FROM item i
              JOIN LATERAL (
                    SELECT r.id, r.status, r.queued_at, r.updated_at FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE i.id = ANY($1) AND i.status = 'open' AND lr.status = 'done'
               AND NOT EXISTS (
                   SELECT 1 FROM run lv
                    WHERE lv.item_id = i.id AND lv.kind = 'graph'
                      AND lv.status IN ('queued','running','awaiting_approval','stopped','waiting'))
               AND NOT EXISTS (
                   SELECT 1 FROM integration g
                    WHERE g.run_id = lr.id
                      AND g.state NOT IN ('landed','pr_merged','pr_closed'))
            "#,
            &item_ids[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(|row| {
            (
                row.item_id,
                CloseOutWaiting {
                    run: row.run,
                    run_queued_at: row.run_queued_at,
                    since: row.since,
                },
            )
        })
        .collect();
        Ok(WaitingCandidate::assemble(
            scope, items, runs, steps, refused, close_outs,
        ))
    }

    /// MOD-135 S5: the close-out checklist. Five reads (the item, its runs, their records with
    /// each repo's name, the item's citations, the live `parent` links into it), then
    /// [`CloseOutChecklist::assemble`]. A display read: the statements need not share a snapshot.
    pub(super) async fn close_out_checklist_impl(&self, item: ItemId) -> Result<CloseOutChecklist> {
        let Some(row) = self.item(item).await? else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        };
        let runs = sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run
             WHERE item_id = $1
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let records = sqlx::query!(
            r#"
            SELECT g.run_id        AS "run_id: RunId",
                   g.repo_id       AS "repo_id: RepoId",
                   g.project_id    AS "project_id: ProjectId",
                   g.mode          AS "mode: IntegrateMode",
                   g.remote,
                   g.target_branch,
                   g.state         AS "state: IntegrationState",
                   g.refusal,
                   g.landed_hash,
                   g.pr_ref,
                   g.pr_url,
                   g.created_at,
                   g.updated_at,
                   rp.name         AS "repo_name",
                   r.queued_at     AS "run_queued_at"
              FROM integration g
              JOIN run r  ON r.id = g.run_id
              JOIN repo rp ON rp.id = g.repo_id
             WHERE r.item_id = $1
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(|row| CloseOutRecord {
            record: Integration {
                run_id: row.run_id,
                repo_id: row.repo_id,
                project_id: row.project_id,
                mode: row.mode,
                remote: row.remote,
                target_branch: row.target_branch,
                state: row.state,
                refusal: row.refusal,
                landed_hash: row.landed_hash,
                pr_ref: row.pr_ref,
                pr_url: row.pr_url,
                created_at: row.created_at,
                updated_at: row.updated_at,
            },
            repo_name: row.repo_name,
            run_queued_at: row.run_queued_at,
        })
        .collect();
        let citations = self.item_requirements(item).await?;
        let children = sqlx::query_as!(
            OpenChild,
            r#"
            SELECT c.id         AS "item: ItemId",
                   c.project_id AS "project_id: ProjectId",
                   c.key        AS "key!",
                   c.status     AS "status: Status"
              FROM item_link l
              JOIN item c ON c.id = l.from_item_id
             WHERE l.to_item_id = $1 AND l.kind = 'parent' AND l.deleted_at IS NULL
            "#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(CloseOutChecklist::assemble(CloseOutFacts {
            item: row,
            runs,
            records,
            citations,
            children,
        }))
    }
}
