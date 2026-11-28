//! Documents, run end, integrations, collects and close-out: `impl WriteStore for PgStore` bodies
//! and the landing helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    /// The document at `max(version) + 1` for its `(item, kind)`, allocated **under the item's row
    /// lock** (plan D6): two writers arriving together serialise on that lock, so the second one's
    /// `MAX(version)` already sees the first one's row and no version is ever handed out twice.
    ///
    /// The lock is on `item` rather than on `document`, because the row the second writer must wait
    /// for does not exist yet - there is nothing in `document` to lock. `SELECT ... FOR UPDATE` on
    /// the parent is the only row both writers are guaranteed to contend on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }`; [`StoreError::Constraint`] on a duplicate id
    /// or a `created_by` / `produced_by_step_id` that names no row (`23503`).
    pub(super) async fn write_document_impl(&self, new: NewDocument) -> Result<Document> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!(
            "SELECT 1 FROM item WHERE id = $1 FOR UPDATE",
            new.item_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: new.item_id.to_string(),
        })?;

        let written = insert_document(&mut tx, new).await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// MOD-147 D2: the owner document at `max(version) + 1` for its `(project, kind)` among the
    /// project's owner documents, allocated under the project's row lock as
    /// [`write_document`](WriteStore::write_document) allocates under the item's. `FOR NO KEY
    /// UPDATE` serialises two owner-document writers without blocking a concurrent `mint_item`'s
    /// `FOR KEY SHARE` on the same row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "project" }`; [`StoreError::Constraint`] on a duplicate
    /// id (`23505`, any document) or a `created_by` that names no row (`23503`).
    pub(super) async fn write_owner_document_impl(
        &self,
        new: NewOwnerDocument,
    ) -> Result<OwnerDocument> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!(
            "SELECT 1 FROM project WHERE id = $1 FOR NO KEY UPDATE",
            new.project_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: new.project_id.to_string(),
        })?;

        let written = sqlx::query_as!(
            OwnerDocument,
            r#"
            INSERT INTO document (id, project_id, item_id, kind, version, title, body,
                                  produced_by_step_id, created_by, created_at)
            SELECT $1, $2, NULL, $3, COALESCE(MAX(version), 0) + 1, $4, $5, NULL, $6, $7
              FROM document WHERE project_id = $2 AND item_id IS NULL AND kind = $3
            RETURNING id                  AS "id: htui_core::model::DocumentId",
                      project_id          AS "project_id: ProjectId",
                      kind,
                      version,
                      title,
                      body,
                      produced_by_step_id AS "produced_by_step_id: StepId",
                      created_by          AS "created_by: UserId",
                      created_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.kind,
            new.title,
            new.body,
            new.created_by.as_uuid(),
            new.created_at,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// §4.8's promotion, one transaction (plan D6): the step and its run are lifted to
    /// `awaiting_approval` together, so no reader sees a gated step under a running run; the
    /// item's `needs you` is derived from the run (MOD-144).
    ///
    /// The refusal is **this writer's own rule, not §4.3's table**: `running -> awaiting_approval`
    /// is a legal step move, but a step still running has produced nothing to promote. Only `failed`
    /// and `awaiting_approval` promote - the first is `R-ORCH-5`'s "take this one over by hand", the
    /// second is idempotence for a second click. [`step_is_not_promotable`] is the sentence, which
    /// is why [`legal_move`] is not called here.
    ///
    /// The run is moved by compare-and-set rather than unconditionally: a run already at
    /// `awaiting_approval` (a second promotion in the same gate) matches nothing and is left
    /// alone, the same zero-rows-tolerated shape as the `open -> blocked` of
    /// [`claim_run`](WriteStore::claim_run)'s missing-tags branch, the one item write `claim_run`
    /// has left since MOD-144.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] when the step
    /// is at any other status, or its run is terminal. Both are decided under the two row locks and
    /// before the first write.
    pub(super) async fn promote_step_impl(&self, step: StepId, at: DateTime<Utc>) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(row) = sqlx::query!(
            r#"
            SELECT s.status  AS "step_status: StepStatus",
                   r.id      AS "run_id: RunId",
                   r.status  AS "run_status: RunStatus"
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE s.id = $1
               FOR UPDATE OF s, r
            "#,
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        };

        if !matches!(
            row.step_status,
            StepStatus::Failed | StepStatus::AwaitingApproval
        ) {
            return Err(StoreError::Constraint(step_is_not_promotable(
                step,
                row.step_status,
            )));
        }
        if row.run_status.is_terminal() {
            return Err(StoreError::Constraint(run_is_terminal(
                row.run_id,
                row.run_status,
            )));
        }

        sqlx::query!(
            "UPDATE run_step SET status = 'awaiting_approval', promoted_at = $2 WHERE id = $1",
            step.as_uuid(),
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run SET status = 'awaiting_approval' WHERE id = $1 AND status = 'running'",
            row.run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-37 M5: one `UPDATE`; `trg_run_step_updated_at` moves `updated_at`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when no row has that id.
    pub(super) async fn record_opening_impl(
        &self,
        step: StepId,
        opening: StepOpening,
    ) -> Result<()> {
        let written = sqlx::query!(
            "UPDATE run_step SET opening = $2 WHERE id = $1",
            step.as_uuid(),
            opening.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if written == 1 {
            Ok(())
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// MOD-37 R-5: one fenced compare-and-set, `running -> done` with `gate_outcome = 'skipped'`.
    /// `finish_step`'s locking CTE (MOD-77 plan D2), with `status = 'running'` in the CTE, so a
    /// park committed first matches no row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`, then [`StoreError::Fenced`], told apart
    /// from "not running" by `fenced_miss` on a miss.
    pub(super) async fn pass_step_impl(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let moved = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 AND s.status = 'running' \
                    AND r.lease_owner IS NOT DISTINCT FROM $4 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET status = 'done', gate_outcome = 'skipped', \
                    gate_note = COALESCE($2, gate_note), \
                    finished_at = COALESCE(finished_at, $3) \
               FROM locked \
              WHERE run_step.id = locked.id AND run_step.status = 'running'",
            step.as_uuid(),
            note,
            at,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }
        Box::pin(fenced_miss(&self.pool, step, fence)).await
    }

    /// MOD-37 R-5: the gate's park, one transaction in `promote_step`'s shape. The step and its
    /// run are read under `FOR UPDATE`, and every refusal is decided before the first `UPDATE`,
    /// so a refused park rolls back having written nothing. The run statement is
    /// `promote_step`'s; the item is not written (MOD-144: its `needs you` is the run's).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`].
    pub(super) async fn park_step_impl(
        &self,
        fence: StepFence,
        step: StepId,
    ) -> Result<ParkOutcome> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(row) = sqlx::query!(
            r#"
            SELECT s.status      AS "step_status: StepStatus",
                   r.id          AS "run_id: RunId",
                   r.status      AS "run_status: RunStatus",
                   r.lease_owner AS "lease_owner?"
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE s.id = $1
               FOR UPDATE OF s, r
            "#,
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        };

        if row.lease_owner != fence.owner() {
            return Err(StoreError::Fenced { step });
        }
        if row.step_status != StepStatus::Running {
            return Ok(ParkOutcome::StepMoved);
        }
        if row.run_status != RunStatus::Running {
            return Ok(ParkOutcome::RunMoved);
        }

        sqlx::query!(
            "UPDATE run_step SET status = 'awaiting_approval' WHERE id = $1",
            step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run SET status = 'awaiting_approval' WHERE id = $1 AND status = 'running'",
            row.run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(ParkOutcome::Parked)
    }

    /// §4.3's failure row: `queued | running | awaiting_approval | stopped | waiting -> failed`,
    /// with the reason and the caller's instant.
    ///
    /// `finished_at` is `COALESCE`d rather than assigned, so a run that already stamped a finish
    /// (a `cancelled` racing a `failed` is not possible under the law, but a re-`finish` is) keeps
    /// the first instant. `failure` is assigned: the newest reason is the one the pane shows.
    ///
    /// The five statuses in the `WHERE` are exactly [`RunStatus::can_move_to`]'s `-> Failed`
    /// column, so the compare-and-set *is* the law, and like
    /// [`supersede_step`](WriteStore::supersede_step) the follow-up read fetches the **status**
    /// rather than a bare `SELECT 1`: it is what [`illegal_move`] names in the sentence.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] when the run is
    /// already terminal.
    pub(super) async fn fail_run_impl(
        &self,
        run: RunId,
        failure: &str,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let moved = sqlx::query!(
            "UPDATE run SET status = 'failed', failure = $2, \
                            finished_at = COALESCE(finished_at, $3) \
              WHERE id = $1 AND status IN ('queued','running','awaiting_approval','stopped','waiting')",
            run.as_uuid(),
            failure,
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(());
        }

        let current = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1"#,
            run.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match current {
            Some(status) => Err(StoreError::Constraint(illegal_move(
                "run",
                status,
                RunStatus::Failed,
            ))),
            None => Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            }),
        }
    }

    /// Plan M2 D7: the run's terminal move, one transaction (`finish_run_on`).
    ///
    /// [`promote_step`](WriteStore::promote_step) is the template: the run is taken `FOR UPDATE`
    /// and every refusal is decided under the lock and before the `UPDATE`. The item is not
    /// written (MOD-144): its progress is derived from its latest graph run.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] with
    /// [`finish_run_needs_a_terminal_status`] for a non-terminal `to`, with
    /// [`failure_disagrees_with_status`] when `failure` and `to` disagree, and with
    /// [`illegal_move`]'s sentence when the run is already terminal.
    pub(super) async fn finish_run_impl(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        finish_run_on(&mut tx, run, to, failure, at).await?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-133 D6: `run`'s records ordered by `repo_id` (Postgres orders `uuid` by its bytes, as
    /// `MemStore`'s `RepoId` key does).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn integrations_impl(&self, run: RunId) -> Result<Vec<Integration>> {
        sqlx::query_as!(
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
             WHERE run_id = $1
             ORDER BY repo_id
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-133 D6: one statement. Its first CTE locks every takeable record, the run joined for its
    /// `executing_box_id`, in `(run_id, repo_id)` order `FOR UPDATE OF g SKIP LOCKED`; the `UPDATE`
    /// then stamps the lease on exactly the rows it holds. Expiry is judged, and the new one
    /// stamped, by `clock_timestamp()`, as [`take_lease`](WriteStore::take_lease) does.
    ///
    /// A take never waits on a row lock (the sweep rule of blueprint A-5): a record another take
    /// holds is not this take's, so the walk's take of one run and the sweep's take of the whole box
    /// cannot deadlock (`40P01`) over records of one run. A lock taken on a row a concurrent take
    /// has just committed re-checks the `WHERE` against that committed row, so a record freshly
    /// leased to another owner is not leased again: no record goes to two owners.
    ///
    /// MOD-133 M3 D5: a `pull_request` record with a `landed_hash` (its run branch pushed) is never
    /// taken, whatever its lease: it waits for MOD-134 to open the pull request.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read.
    pub(super) async fn take_integrations_impl(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>> {
        let ttl = lease_ttl_micros(ttl)?;
        sqlx::query_as!(
            Integration,
            r#"
            WITH c AS (
                SELECT g.run_id, g.repo_id
                  FROM integration g
                  JOIN run r ON r.id = g.run_id
                 WHERE r.executing_box_id = $1
                   AND g.state = 'pending'
                   AND NOT (g.mode = 'pull_request' AND g.landed_hash IS NOT NULL)
                   AND ($4::uuid IS NULL OR g.run_id = $4)
                   AND (g.lease_owner = $2 OR g.lease_owner IS NULL
                        OR g.lease_expires_at IS NULL OR g.lease_expires_at <= clock_timestamp())
                 ORDER BY g.run_id, g.repo_id
                   FOR UPDATE OF g SKIP LOCKED
            ),
            taken AS (
                UPDATE integration g
                   SET lease_box_id     = $1,
                       lease_owner      = $2,
                       lease_expires_at = clock_timestamp() + $3::bigint * interval '1 microsecond'
                  FROM c
                 WHERE g.run_id = c.run_id
                   AND g.repo_id = c.repo_id
             RETURNING g.*
            )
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
              FROM taken
             ORDER BY run_id, repo_id
            "#,
            box_id.as_uuid(),
            owner,
            ttl,
            run.map(RunId::as_uuid),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-133 D6: one `UPDATE` guarded by `state = 'pending' AND lease_owner = $3`; a row it
    /// does not match (lost lease, settled, unknown) is `Ok(false)` with nothing written.
    ///
    /// MOD-133 M3 D5: [`LandOutcome::Pushed`] keeps the record `pending` with `landed_hash` set,
    /// and its `UPDATE` also requires `mode = 'pull_request'` (`$7`), so a pushed outcome on any
    /// other mode's record is `Ok(false)` too.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn settle_integration_impl(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool> {
        let pushed = matches!(outcome, LandOutcome::Pushed { .. });
        let (state, landed_hash, refusal) = match outcome {
            LandOutcome::Landed { hash } => (IntegrationState::Landed, Some(hash.as_str()), None),
            LandOutcome::Pushed { hash } => (IntegrationState::Pending, Some(hash.as_str()), None),
            LandOutcome::Refused { reason } => {
                (IntegrationState::Refused, None, Some(reason.as_str()))
            }
        };
        let settled = sqlx::query!(
            "UPDATE integration \
                SET state            = $4, \
                    landed_hash      = $5, \
                    refusal          = $6, \
                    lease_box_id     = NULL, \
                    lease_owner      = NULL, \
                    lease_expires_at = NULL \
              WHERE run_id = $1 AND repo_id = $2 \
                AND state = 'pending' AND lease_owner = $3 \
                AND (NOT $7::boolean OR mode = 'pull_request')",
            run.as_uuid(),
            repo.as_uuid(),
            owner,
            state as IntegrationState,
            landed_hash,
            refusal,
            pushed,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(settled == 1)
    }

    /// MOD-133 M2 E5: one `UPDATE` of `run`'s `refused` records back to `pending`, `refusal` and
    /// the lease cleared (`chk_integration_refusal` holds: no `refused` row is left with a null
    /// refusal, no `pending` one with a reason); `trg_integration_updated_at` moves `updated_at`.
    /// A run with nothing refused moves nothing and answers `0`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn retry_landing_impl(&self, run: RunId) -> Result<usize> {
        let moved = sqlx::query!(
            "UPDATE integration \
                SET state            = 'pending', \
                    refusal          = NULL, \
                    lease_box_id     = NULL, \
                    lease_owner      = NULL, \
                    lease_expires_at = NULL \
              WHERE run_id = $1 AND state = 'refused'",
            run.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(usize::try_from(moved).unwrap_or(usize::MAX))
    }

    /// MOD-132 M2 P5: one transaction: the run's fence (`collect_fence`, naming the prepare row),
    /// the repo read `FOR KEY SHARE` (an unknown one is the shared sentence, not the driver's
    /// `23503`), then the insert, `ON CONFLICT DO NOTHING`.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::record_prepared`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    pub(super) async fn record_prepared_impl(
        &self,
        fence: StepFence,
        row: &NewRunCollect,
    ) -> Result<bool> {
        if let Some(refusal) = row.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, row.run_id, PREPARE_KEY).await?;
        let repo = sqlx::query_scalar!(
            r#"SELECT id AS "id: RepoId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
            row.repo_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if repo.is_none() {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.repo_id",
                row.repo_id,
                "repo",
            )));
        }
        let inserted = sqlx::query!(
            "INSERT INTO run_collect (run_id, repo_id, target_dir, run_branch, base, local_branch) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (run_id, repo_id) DO NOTHING",
            row.run_id.as_uuid(),
            row.repo_id.as_uuid(),
            row.target_dir,
            row.run_branch,
            row.base,
            row.local_branch,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(inserted == 1)
    }

    /// MOD-132 M2 P5: `run`'s rows ordered by `repo_id` (Postgres orders `uuid` by its bytes, as
    /// `MemStore`'s `RepoId` key does). Read on the pool.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; [`StoreError::Backend`] for a stored
    /// consent that does not decode.
    pub(super) async fn run_collects_impl(&self, run: RunId) -> Result<Vec<RunCollect>> {
        sqlx::query_as!(
            RunCollectRow,
            r#"
            SELECT run_id         AS "run_id: RunId",
                   repo_id        AS "repo_id: RepoId",
                   target_dir,
                   run_branch,
                   base,
                   local_branch,
                   state          AS "state: CollectState",
                   tip,
                   rewritten_from,
                   local_tip,
                   config_paths,
                   refusal,
                   consent,
                   requested_by   AS "requested_by: UserId",
                   requested_at,
                   updated_at
              FROM run_collect
             WHERE run_id = $1
             ORDER BY repo_id
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(RunCollectRow::into_model)
        .collect()
    }

    /// MOD-132 M2 P8: one transaction: the fence (naming the collect row), then `prepared ->
    /// waiting`, stamped at the store's clock.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::await_collect`] lists, and whatever the driver reports, through
    /// [`map_sqlx`].
    pub(super) async fn await_collect_impl(&self, fence: StepFence, run: RunId) -> Result<usize> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, run, COLLECT_KEY).await?;
        let moved = sqlx::query!(
            "UPDATE run_collect SET state = 'waiting', updated_at = clock_timestamp() \
              WHERE run_id = $1 AND state = 'prepared'",
            run.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(usize::try_from(moved).unwrap_or(usize::MAX))
    }

    /// MOD-132 M2 P10: one transaction in MemStore's order: the run read `FOR SHARE` (a park or
    /// an unpark racing the request waits for it), its status, the user, then the one `UPDATE`.
    /// The consents travel as one JSON object keyed by repo id, the first consent naming a repo
    /// winning; `->` answers `NULL` for a repo with none.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::request_collect`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    pub(super) async fn request_collect_impl(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect> {
        let mut by_repo = serde_json::Map::new();
        for (repo, consent) in consents {
            let key = repo.as_uuid().to_string();
            if !by_repo.contains_key(&key) {
                let value = serde_json::to_value(consent).map_err(|error| {
                    StoreError::Backend(format!("a collect consent does not encode: {error}"))
                })?;
                by_repo.insert(key, value);
            }
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let status = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1 FOR SHARE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if status != RunStatus::AwaitingApproval {
            return Ok(RequestCollect::RunNotWaiting);
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            user.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.requested_by",
                user,
                "app_user",
            )));
        }
        let moved = sqlx::query!(
            "UPDATE run_collect \
                SET state        = 'requested', \
                    refusal      = NULL, \
                    consent      = $2::jsonb -> repo_id::text, \
                    requested_by = $3, \
                    requested_at = $4, \
                    updated_at   = $4 \
              WHERE run_id = $1 AND state IN ('waiting', 'needs_consent', 'refused')",
            run.as_uuid(),
            Value::Object(by_repo),
            user.as_uuid(),
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(if moved == 0 {
            RequestCollect::NothingToCollect
        } else {
            RequestCollect::Requested(usize::try_from(moved).unwrap_or(usize::MAX))
        })
    }

    /// MOD-132 M2 P10: the box's parked runs with a `requested` row, by `(queued_at, id)`; the
    /// first `EXISTS` is served by `idx_run_collect_requested`. R1 F2: also a parked run with at
    /// least one row and every row home (`collected` or `nothing`), read through the primary
    /// key's `run_id` prefix. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn pending_collects_impl(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"
            SELECT r.id AS "id: RunId"
              FROM run r
             WHERE r.status = 'awaiting_approval' AND r.executing_box_id = $1
               AND (EXISTS (SELECT 1 FROM run_collect c
                             WHERE c.run_id = r.id AND c.state = 'requested')
                    OR (EXISTS (SELECT 1 FROM run_collect c WHERE c.run_id = r.id)
                        AND NOT EXISTS (SELECT 1 FROM run_collect c
                                         WHERE c.run_id = r.id
                                           AND c.state NOT IN ('collected', 'nothing'))))
             ORDER BY r.queued_at, r.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-132 M2 P9: one transaction: the fence (naming the collect row), then the `requested`
    /// row's move with every outcome fact overwritten and the consent cleared.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::settle_collect`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    pub(super) async fn settle_collect_impl(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Some(refusal) = outcome.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        let (tip, rewritten_from, config_paths, refusal): (
            Option<&str>,
            Option<&str>,
            &[String],
            Option<&str>,
        ) = match outcome {
            CollectSettle::Collected { tip } => (Some(tip), None, &[], None),
            CollectSettle::Nothing => (None, None, &[], None),
            CollectSettle::NeedsConsent {
                tip,
                rewritten_from,
                config_paths,
                ..
            } => (Some(tip), rewritten_from.as_deref(), config_paths, None),
            CollectSettle::Refused { reason } => (None, None, &[], Some(reason)),
        };
        // MOD-132 M3 P1: only `needs_consent` holds a local tip; every other settle clears it.
        let local_tip = match outcome {
            CollectSettle::NeedsConsent { local_tip, .. } => local_tip.as_deref(),
            CollectSettle::Collected { .. }
            | CollectSettle::Nothing
            | CollectSettle::Refused { .. } => None,
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, run, COLLECT_KEY).await?;
        let moved = sqlx::query!(
            "UPDATE run_collect \
                SET state          = $3, \
                    tip            = $4, \
                    rewritten_from = $5, \
                    local_tip      = $6, \
                    config_paths   = $7, \
                    refusal        = $8, \
                    consent        = NULL, \
                    updated_at     = $9 \
              WHERE run_id = $1 AND repo_id = $2 AND state = 'requested'",
            run.as_uuid(),
            repo.as_uuid(),
            outcome.state().as_str(),
            tip,
            rewritten_from,
            local_tip,
            config_paths,
            refusal,
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(moved == 1)
    }

    /// `R-TUI-9`'s close-out: [`close_out_accepted`](WriteStore::close_out_accepted) with no
    /// re-confirmations (MOD-135 S8), whose body this is.
    ///
    /// # Errors
    ///
    /// Every error of [`close_out_accepted`](WriteStore::close_out_accepted) but its citation
    /// refusals.
    pub(super) async fn close_out_impl(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        Box::pin(self.close_out_accepted(
            item,
            &CloseOutAccept::new(resolution, names),
            summary,
            commits,
        ))
        .await
    }

    /// `R-TUI-9`'s close-out as a person accepted it on the checklist (MOD-135 S8): the summary,
    /// the commits, the link, the re-confirmed citations and the item's move to `closed`, one
    /// transaction (plan D6), refused while any run of the item is still active.
    ///
    /// The item's row is taken `FOR UPDATE` before any read the close-out decides on (after the
    /// named `duplicate`'s advisory lock and, in id order, the named item's `FOR KEY SHARE`:
    /// MOD-150 M2 D4, review L1) and held to the commit, which is what makes the
    /// three effects one act rather than three: it is the lock
    /// [`write_document`](WriteStore::write_document) needs to allocate the summary's version, and
    /// it is also what stops a [`create_run`](WriteStore::create_run) from starting a run of this
    /// item between the live-run probe and the `UPDATE` (MOD-144: `create_run` takes the same
    /// lock), so the latest graph run the law reads cannot move under it either.
    ///
    /// The live-run probe orders by `(queued_at, id)` rather than taking any row, so the run the
    /// sentence names is the same one [`MemStore`](htui_core::store::MemStore) names: with two
    /// live runs the backends would otherwise disagree about which is "in the way".
    ///
    /// Every commit row's step is probed by `step_exists`, because the foreign key would make an
    /// unknown step [`StoreError::Constraint`] where the contract says [`StoreError::NotFound`].
    /// An unknown **repo** is left to the key (`23503`), which [`map_sqlx`] turns into
    /// `Constraint`; it is raised at the insert rather than before it, and the transaction is what
    /// makes the difference unobservable - nothing has been committed when it fires.
    ///
    /// The insert is `insert_document` and not the trait method, which would open a transaction
    /// of its own; the closing `UPDATE` is [`transition`](WriteStore::transition)'s statement with
    /// `closed_at` fixed, since `closed` is terminal by construction here. Its `AND status = $2`
    /// cannot miss under the row lock, and is kept as the assertion that it cannot.
    ///
    /// Guard order, every guard before any write (S8): `NotFound` item, live run, summary kind,
    /// summary item, `closes_from`, landed work (S4: the latest graph run's records, read under
    /// the item lock; nothing moves a record out of `landed`, so they need no lock of their own),
    /// the MOD-150 link rule, each accepted citation in the order given, then the commit steps.
    /// Each citation is read as [`reconfirm`](WriteStore::reconfirm) reads it, the requirement
    /// `FOR SHARE`, so a concurrent amend's `FOR UPDATE` either waits for this commit or commits
    /// first and this answers [`reconfirm_saw_another_version`]. Those share locks are taken in id
    /// order **before** the item row (MOD-135 R1a): an amend decided by this very item holds the
    /// requirement `FOR UPDATE` and then takes `FOR KEY SHARE` on the item for its inserts' foreign
    /// keys, so the item-first order deadlocked against it (`40P01`). Writes, in order: the
    /// document, the commits, the link, the re-stamps (each to the version the person saw) and the
    /// item.
    ///
    /// That order opens a cycle with [`delete_project`](WriteStore::delete_project) (MOD-135 R2a):
    /// it holds the project's items, then its cascade needs the requirements `FOR UPDATE`, and
    /// Postgres aborts the close-out waiting on its item. Up to `CLOSE_OUT_ATTEMPTS` runs of the
    /// whole transaction, which writes nothing before its commit; the next one waits for the
    /// delete and answers `NotFound` for the item. The constant is named rather than linked: it is
    /// private and this doc comment is public.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }`, `{ entity: "item_requirement" }` for an
    /// accepted citation that is not live ([`citation_key`]), or `{ entity: "run_step" }` for a
    /// commit row naming a step that does not exist; [`StoreError::Constraint`] when a run of the
    /// item is live (`queued | running | awaiting_approval | stopped`), when `summary.kind` is not
    /// `summary`, when `summary.item_id` is not `item`, when `resolution` does not close the item
    /// under ANA-35 §7.1's law ([`Resolution::closes_from`]: `done`/`concluded` need an `open`
    /// item whose latest graph run is `done`; [`resolution_not_closable`] names its
    /// [`ItemState`]), when `done`/`concluded` would close over an unlanded record of that run
    /// ([`close_out_landed_refusal`]), on the MOD-150 link rule, for an accepted `addresses` /
    /// `reserves` citation of a withdrawn requirement ([`withdrawn_requirement_cited`]) or of a
    /// requirement now at another version than the one seen
    /// ([`reconfirm_saw_another_version`]), when a commit row names an unknown repo, or when the
    /// summary duplicates a document id or names an unknown `created_by` /
    /// `produced_by_step_id`. No refusal writes anything. [`StoreError::Backend`] with the
    /// driver's `40P01` when every attempt lost a deadlock.
    pub(super) async fn close_out_accepted_impl(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        let mut attempt = 1;
        loop {
            match Box::pin(self.close_out_accepted_once(item, accept, summary.clone(), commits))
                .await?
            {
                Ok(written) => return Ok(written),
                Err(_) if attempt < CLOSE_OUT_ATTEMPTS => attempt += 1,
                Err(err) => return Err(map_sqlx(err)),
            }
        }
    }

    /// One `item_note`: ANA-2 invariant 7's refusal note, and the one thing a refusing gate always
    /// leaves behind.
    ///
    /// No guard of its own. Every refusal [`MemStore`](htui_core::store::MemStore) spells out is a
    /// key of the table - `item_note_pkey` on a repeated id, and the three foreign keys on
    /// `item_id`, `created_by` and `via_step_id` (the last added at `0001_init.sql:591`, which is
    /// what makes a dangling step a `23503` here rather than a silently stored orphan). [`map_sqlx`]
    /// turns all four into [`StoreError::Constraint`].
    ///
    /// `created_at` is the caller's (F-S), so the note a chat writes and the note the pane shows
    /// carry the instant the author wrote at rather than the instant the row landed.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] on an unknown item, author, box or step, or a duplicate id.
    pub(super) async fn add_note_impl(&self, note: NewNote) -> Result<Note> {
        sqlx::query_as!(
            Note,
            r#"
            INSERT INTO item_note (id, item_id, body, created_by, box_id, via_step_id, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id          AS "id: htui_core::model::NoteId",
                      item_id     AS "item_id: ItemId",
                      body,
                      created_by  AS "created_by: UserId",
                      box_id      AS "box_id: BoxId",
                      via_step_id AS "via_step_id: StepId",
                      created_at
            "#,
            note.id.as_uuid(),
            note.item_id.as_uuid(),
            note.body,
            note.created_by.as_uuid(),
            note.box_id.map(BoxId::as_uuid),
            note.via_step_id.map(StepId::as_uuid),
            note.created_at,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One attempt of [`close_out_accepted`](WriteStore::close_out_accepted), whose doc is the
    /// contract (MOD-135 R2a). `Ok(Err(_))` is the driver's `40P01`/`40001` at the item lock: the
    /// transaction was rolled back with nothing written, and the caller may run it again.
    ///
    /// # Errors
    ///
    /// Every refusal and failure of `close_out_accepted` but that one.
    pub(super) async fn close_out_accepted_once(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<std::result::Result<Document, sqlx::Error>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        match Box::pin(Self::close_out_on(&mut tx, item, accept, summary, commits)).await? {
            Ok(written) => {
                tx.commit().await.map_err(map_sqlx)?;
                Ok(Ok(written))
            }
            Err(err) => Ok(Err(err)),
        }
    }

    /// The close-out's statements on the caller's transaction `tx`, from its first lock to the
    /// item's close, without the commit (MOD-135 M3): `close_out_accepted_once` commits it, and
    /// `pg/draft.rs`'s `close_out_with_follow_ups` mints and links the accepted drafts after it in
    /// the same transaction. `Ok(Err(_))` is the driver's `40P01`/`40001` at the item lock, which
    /// the caller rolls back and may run again. A refusal answers before any write, so a caller
    /// that drops `tx` on it writes nothing.
    ///
    /// # Errors
    ///
    /// Every refusal and failure of `close_out_accepted` but the retryable one.
    pub(in crate::pg) async fn close_out_on(
        tx: &mut PgConnection,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<std::result::Result<Document, sqlx::Error>> {
        let (resolution, names) = (accept.resolution, accept.names);

        // MOD-150 M2 D4: a named `duplicate` takes `propose_link`'s per-item advisory lock, so a
        // concurrent agent proposal of another canonical meets the second-canonical check rather
        // than `uq_item_link_one_canonical` (23505). It is taken first, before the item row lock:
        // the proposal takes the advisory lock and then, inserting, a `FOR KEY SHARE` lock on this
        // item row; the other order would deadlock against it.
        if resolution == Resolution::Duplicate && names.is_some() {
            Box::pin(advisory_xact_lock(
                tx,
                format!("item_link:duplicates:{item}"),
            ))
            .await?;
        }

        // MOD-136 M2 S5 (review F1 1): the requirement drafts of this item's pending amend
        // proposals are locked `FOR UPDATE`, in id order, before the requirements and the item row.
        // `requirement_draft::accept` locks its draft first, then its requirement `FOR UPDATE`
        // and only then the item `FOR KEY SHARE`; this close-out rejects those drafts below, and
        // taking them in that order keeps it out of a cycle with such an accept whose requirement is
        // one of the re-confirms locked next. An accept that won commits its draft `accepted`
        // first (the lock waits for it, and the statements below read it so); one that lost finds
        // its draft rejected.
        sqlx::query!(
            "SELECT d.id
               FROM requirement_draft d
              WHERE d.status = 'pending'
                AND d.id IN (SELECT p.requirement_draft_id
                               FROM citation_proposal p
                              WHERE p.item_id = $1 AND p.status = 'pending'
                                AND p.requirement_draft_id IS NOT NULL)
              ORDER BY d.id
                FOR UPDATE",
            item.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-135 R1a (review F1): the accepted requirements are share-locked, in id order,
        // before the item row. `revise_requirement` (amend, withdraw) locks its requirement
        // `FOR UPDATE` and then, inserting its revision and citation, takes `FOR KEY SHARE` on the
        // deciding item; when that item is this one, holding it `FOR UPDATE` while waiting here
        // closed a cycle (`40P01`). Nothing is refused here: an unknown id locks no row, and the
        // guards below still decide each citation in the order given, under these same locks.
        // R2a: this order opens a cycle with `delete_project` instead (it holds the item, then
        // its cascade needs these rows `FOR UPDATE`); that one aborts the close-out at the item
        // lock below, and `close_out_accepted` retries ([`CLOSE_OUT_ATTEMPTS`]).
        let reconfirmed: Vec<Uuid> = accept
            .reconfirm
            .iter()
            .map(|accepted| accepted.requirement.as_uuid())
            .collect();
        if !reconfirmed.is_empty() {
            sqlx::query!(
                "SELECT id FROM requirement WHERE id = ANY($1) ORDER BY id FOR SHARE",
                &reconfirmed[..],
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        // Review L1: with a name, the two item rows are locked in id order, the closing one
        // `FOR UPDATE` and the named one `FOR KEY SHARE` (its link insert's foreign-key lock,
        // taken early). Two close-outs naming each other would otherwise each hold their own row
        // and wait on the other's (`40P01`).
        let named = names.filter(|named| *named != item);
        if let Some(named) = named.filter(|named| named.as_uuid() < item.as_uuid()) {
            Box::pin(key_share_item(tx, named)).await?;
        }
        // MOD-135 R2a: the likeliest wait of this transaction a cycle closes on. A
        // `delete_project` holds the item `FOR NO KEY UPDATE` and its cascade then waits on a
        // requirement locked above; Postgres aborts this side, and `close_out_accepted` runs it
        // again. Narrower windows against the same delete are not retried and surface `40P01`:
        // the requirements' `FOR SHARE` with several re-confirms (the cascade takes them in scan
        // order), the named item's `key_share_item` mid-cascade, and the commit upsert against
        // `release_repo_references`. Each needs a project delete during this close-out. With
        // follow-ups (`pg/draft.rs`, MOD-135 M3 D4), two more: a `delete_project` cascading over
        // a draft this write holds, met at `lock_pending`; a `delete_item_kind` setting an
        // accepted draft's kind `NULL` while the mint waits on that kind.
        let locked = match sqlx::query!(
            r#"SELECT status     AS "status: Status",
                      project_id AS "project_id: ProjectId"
                 FROM item WHERE id = $1 FOR UPDATE"#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(locked) => locked,
            Err(err) if is_serialization_failure(&err) => return Ok(Err(err)),
            Err(err) => return Err(map_sqlx(err)),
        };
        let Some(locked) = locked else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        };
        let status = locked.status;
        if let Some(named) = named.filter(|named| named.as_uuid() > item.as_uuid()) {
            Box::pin(key_share_item(tx, named)).await?;
        }

        if let Some(live) = sqlx::query!(
            r#"
            SELECT id     AS "id: RunId",
                   status AS "status: RunStatus"
              FROM run
             WHERE item_id = $1 AND status IN ('queued','running','awaiting_approval','stopped','waiting')
             ORDER BY queued_at, id
             LIMIT 1
            "#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        {
            return Err(StoreError::Constraint(item_has_a_live_run(
                item,
                live.id,
                live.status,
            )));
        }

        if summary.kind != "summary" {
            return Err(StoreError::Constraint(close_out_needs_a_summary(
                &summary.kind,
            )));
        }
        if summary.item_id != item {
            return Err(StoreError::Constraint(summary_names_another_item(
                item,
                summary.item_id,
            )));
        }
        // MOD-144: `done`/`concluded` need a finished item: its latest graph run, `cancelled`
        // skipped, is `done`. Read under the item lock; no run can go live meanwhile (`create_run`
        // takes the same lock).
        let latest_run = sqlx::query!(
            r#"SELECT id     AS "id: RunId",
                      status AS "status: RunStatus"
                 FROM run
                WHERE item_id = $1 AND kind = 'graph' AND status <> 'cancelled'
                ORDER BY queued_at DESC, id DESC
                LIMIT 1"#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let latest = latest_run.as_ref().map(|run| run.status);
        // ANA-35 §7.1's law, not §4.3's table: close-out is the only way into `closed` (MOD-38
        // PRD D1). `chk_item_resolution_iff_closed` would refuse a missing resolution; this refuses
        // a wrong one, before the first write.
        if !resolution.closes_from(status, latest == Some(RunStatus::Done)) {
            return Err(StoreError::Constraint(resolution_not_closable(
                item,
                ItemState::of(status, latest),
                resolution,
            )));
        }
        // MOD-135 S4: `closes_from` passed, so `done` and `concluded` stand over a `done` run;
        // every record of it must have landed. Only those two ask, so only they read.
        if let Some(run) = latest_run.as_ref().map(|run| run.id)
            && resolution.needs_landed_work()
        {
            let records = sqlx::query!(
                r#"SELECT repo_id AS "repo_id: RepoId",
                          state   AS "state: IntegrationState"
                     FROM integration WHERE run_id = $1"#,
                run.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if let Some(why) = close_out_landed_refusal(
                item,
                resolution,
                run,
                records.into_iter().map(|row| (row.repo_id, row.state)),
            ) {
                return Err(StoreError::Constraint(why));
            }
        }
        // MOD-150 M2 D2: the link a `duplicate` or `superseded` close-out names or needs. Boxed,
        // as are the lock and the upsert, for `propose_link`'s stack reason.
        let link = Box::pin(close_out_link(
            tx,
            item,
            locked.project_id,
            resolution,
            names,
        ))
        .await?;

        // MOD-135 S8: each accepted citation, in the order given, as `reconfirm` decides it (live,
        // then withdrawn), then the stale check against the version the person saw. The
        // requirement is already share-locked (R1a, above); `FOR SHARE OF r` re-takes that lock.
        for accepted in &accept.reconfirm {
            let kind = accepted.kind;
            let cited = sqlx::query!(
                r#"
                SELECT r.key     AS "key!",
                       r.state   AS "state: RequirementState",
                       r.version AS "version!"
                  FROM item_requirement ir
                  JOIN requirement r ON r.id = ir.requirement_id
                 WHERE ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
                   AND ir.deleted_at IS NULL
                   FOR SHARE OF r
                "#,
                item.as_uuid(),
                accepted.requirement.as_uuid(),
                kind.as_str(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, accepted.requirement, kind),
            })?;
            if cited.state == RequirementState::Withdrawn
                && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
            {
                return Err(StoreError::Constraint(withdrawn_requirement_cited(
                    &cited.key, kind,
                )));
            }
            if cited.version != accepted.version {
                return Err(StoreError::Constraint(reconfirm_saw_another_version(
                    &cited.key,
                    kind,
                    accepted.version,
                    cited.version,
                )));
            }
        }

        let mut probed: Vec<StepId> = Vec::new();
        for row in commits {
            if !probed.contains(&row.run_step_id) {
                step_exists(tx, row.run_step_id).await?;
                probed.push(row.run_step_id);
            }
        }

        let written = insert_document(tx, summary).await?;

        for row in commits {
            sqlx::query!(
                "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash, after_hash) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET before_hash = EXCLUDED.before_hash, \
                        after_hash  = EXCLUDED.after_hash",
                row.run_step_id.as_uuid(),
                row.repo_id.as_uuid(),
                row.before_hash,
                row.after_hash,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        if let Some((from, to, kind)) = link {
            Box::pin(upsert_link(tx, from, to, kind, None)).await?;
        }

        // MOD-135 S8: the re-stamps, each to the version the person saw (checked current above,
        // and held so by the `FOR SHARE` lock).
        for accepted in &accept.reconfirm {
            sqlx::query!(
                "UPDATE item_requirement SET requirement_version = $4 \
                  WHERE item_id = $1 AND requirement_id = $2 AND kind = $3 \
                    AND deleted_at IS NULL",
                item.as_uuid(),
                accepted.requirement.as_uuid(),
                accepted.kind.as_str(),
                accepted.version,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        let closed = sqlx::query!(
            "UPDATE item SET status = 'closed', resolution = $3, closed_at = clock_timestamp() \
              WHERE id = $1 AND status = $2",
            item.as_uuid(),
            status.as_str(),
            resolution.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if closed != 1 {
            // Impossible: the item was locked `FOR UPDATE` before any read the close-out was
            // decided on, so the status it was decided against is still the row's.
            return Err(StoreError::Backend(format!(
                "item `{item}` did not move `{status}` -> `closed` under the row lock this \
                 transaction holds: no rule of ANA-2 §4.3 can produce this"
            )));
        }

        // MOD-154 D4: settle every pending status request of `item` atomically with close-out.
        let rejected_reason = format!("item closed as {resolution}");
        sqlx::query!(
            "UPDATE status_request
                SET status = CASE
                        WHEN requested_status = 'closed'
                         AND (resolution IS NULL OR resolution = $3)
                        THEN 'accepted'
                        ELSE 'rejected'
                    END,
                    decided_by = $2,
                    decided_at = clock_timestamp(),
                    decision_reason = CASE
                        WHEN requested_status = 'closed'
                         AND (resolution IS NULL OR resolution = $3)
                        THEN NULL
                        ELSE $4
                    END
              WHERE item_id = $1 AND status = 'pending'",
            item.as_uuid(),
            written.created_by.as_uuid(),
            resolution.as_str(),
            rejected_reason,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-136 M2 S5, D6 (review F1 1): a still-pending requirement draft of an amend proposal
        // this close rejects is rejected with it, by the closer, in the row update
        // `requirement_draft::reject` makes (the status, the decider, the time and the reason). It
        // is the drafts locked above, so no accept has decided one since; one decided before the
        // close keeps its own decision. Before the proposals, which read the drafts' statuses (a
        // pending draft is never accepted).
        sqlx::query!(
            "UPDATE requirement_draft d
                SET status = 'rejected',
                    decided_by = $2,
                    decided_at = clock_timestamp(),
                    reason = $3
               FROM citation_proposal p
              WHERE p.requirement_draft_id = d.id
                AND p.item_id = $1 AND p.status = 'pending'
                AND d.status = 'pending'",
            item.as_uuid(),
            written.created_by.as_uuid(),
            rejected_reason,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-136 M2 S5, D6: settle every pending citation proposal of `item` in the same write,
        // by the closer: a `reconfirm` is accepted when this close re-stamped its
        // `(requirement, kind)` at the version the proposal read (the three arrays are
        // `accept.reconfirm`; review F1 2: a re-confirm of another version, the requirement having
        // moved on since the proposal, decides it `rejected`), an `amend` when its requirement
        // draft is accepted, the rest rejected.
        let reconfirmed_kinds: Vec<String> = accept
            .reconfirm
            .iter()
            .map(|accepted| accepted.kind.as_str().to_owned())
            .collect();
        let reconfirmed_versions: Vec<i32> = accept
            .reconfirm
            .iter()
            .map(|accepted| accepted.version)
            .collect();
        sqlx::query!(
            "UPDATE citation_proposal p
                SET status = CASE
                        WHEN (p.action = 'reconfirm'
                              AND EXISTS (SELECT 1
                                            FROM UNNEST($3::uuid[], $4::text[], $5::int[])
                                                   AS r(requirement_id, kind, version)
                                           WHERE r.requirement_id = p.requirement_id
                                             AND r.kind = p.kind
                                             AND r.version = p.version_seen))
                          OR (p.action = 'amend'
                              AND EXISTS (SELECT 1
                                            FROM requirement_draft d
                                           WHERE d.id = p.requirement_draft_id
                                             AND d.status = 'accepted'))
                        THEN 'accepted'
                        ELSE 'rejected'
                    END,
                    decided_by = $2,
                    decided_at = clock_timestamp()
              WHERE p.item_id = $1 AND p.status = 'pending'",
            item.as_uuid(),
            written.created_by.as_uuid(),
            &reconfirmed[..],
            &reconfirmed_kinds[..],
            &reconfirmed_versions[..],
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        Ok(Ok(written))
    }
}

/// [`WriteStore::finish_run`]'s whole body on `conn`, inside the caller's transaction: the run's
/// terminal move, the run taken `FOR UPDATE`. The item is not written (MOD-144): its progress is
/// the latest graph run's. `finish_run` wraps it in a transaction of its own; MOD-12's
/// [`close_batch`](PgStore::close_batch) runs it for each still-`queued` run of the batch, in the
/// close's transaction (review H2).
pub(super) async fn finish_run_on(
    conn: &mut PgConnection,
    run: RunId,
    to: RunStatus,
    failure: Option<&str>,
    at: DateTime<Utc>,
) -> Result<()> {
    let Some(status) = sqlx::query_scalar!(
        r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1 FOR UPDATE"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        });
    };

    if !to.is_terminal() {
        return Err(StoreError::Constraint(finish_run_needs_a_terminal_status(
            run, to,
        )));
    }
    if failure.is_some() != (to == RunStatus::Failed) {
        return Err(StoreError::Constraint(failure_disagrees_with_status(
            run,
            to,
            failure.is_some(),
        )));
    }
    // A terminal row reaches nothing, so `legal_move` is the whole refusal: `run_is_terminal`
    // would only say the same thing in a second sentence.
    legal_move(status, to)?;
    // MOD-164 D5: the terminal move happens once (the run is held `FOR UPDATE`), so the usage
    // tally does too.
    tally_memory_usage(conn, run).await?;

    sqlx::query!(
        "UPDATE run \
            SET status      = $2, \
                failure     = COALESCE($3, failure), \
                finished_at = COALESCE(finished_at, $4) \
          WHERE id = $1",
        run.as_uuid(),
        to as RunStatus,
        failure,
        at,
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    // MOD-133 D4: a `done` run's integration records, in the same transaction.
    if to == RunStatus::Done {
        write_integrations(conn, run).await?;
    }

    Ok(())
}

/// MOD-133 D4: `finish_run(Done)`'s records, on the caller's transaction with the run held
/// `FOR UPDATE`: one `pending` row per `graph_snapshot.integrate` entry whose mode is not `local`
/// and whose repo has a `run_step_commit` with an `after_hash` in this run, carrying the entry's
/// mode, remote and target and the run's project; an existing row is left (`ON CONFLICT DO
/// NOTHING`). A malformed snapshot is not a path production reaches (the snapshot is serialised
/// from a typed map), and the two stores differ on one: here an `integrate` that is not an object
/// writes nothing, the entries are filtered one by one (one whose `mode` is not `push` or
/// `pull_request`, or whose `remote` or `target_branch` is not a string, is skipped while the
/// others are written), and an otherwise well-formed entry whose key is not a UUID fails the cast
/// `e.key::uuid` and with it `finish_run(Done)`. `MemStore` decodes the whole map at once, so one
/// bad entry, key or field, leaves the run with no records at all.
///
/// MOD-132 M2 P9: a driven run (`Run::is_driven`: a target, and an executing box that is not the
/// target's box) lands what its collect brought home, so only the commits of its `collect` stage
/// row count; its walk's commits do not.
pub(super) async fn write_integrations(conn: &mut PgConnection, run: RunId) -> Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO integration (run_id, repo_id, project_id, mode, remote, target_branch)
        SELECT r.id, e.key::uuid, r.project_id,
               e.value->>'mode', e.value->>'remote', e.value->>'target_branch'
          FROM run r
         CROSS JOIN LATERAL jsonb_each(
                   CASE WHEN jsonb_typeof(r.graph_snapshot->'integrate') = 'object'
                        THEN r.graph_snapshot->'integrate'
                        ELSE '{}'::jsonb END) e
         WHERE r.id = $1
           AND e.value->>'mode' IN ('push', 'pull_request')
           AND jsonb_typeof(e.value->'remote') = 'string'
           AND jsonb_typeof(e.value->'target_branch') = 'string'
           AND EXISTS (SELECT 1 FROM run_step_commit c
                         JOIN run_step s ON s.id = c.run_step_id
                        WHERE s.run_id = r.id
                          AND c.repo_id = e.key::uuid
                          AND c.after_hash IS NOT NULL
                          AND (NOT (r.target_id IS NOT NULL
                                    AND r.executing_box_id IS NOT NULL
                                    AND r.executing_box_id <> r.target_box_id)
                               OR (s.role = 'stage' AND s.node_key = $2)))
         ORDER BY 2
        ON CONFLICT DO NOTHING
        "#,
        run.as_uuid(),
        COLLECT_KEY,
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}
