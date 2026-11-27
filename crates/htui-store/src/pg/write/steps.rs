//! Steps and what a run records on them: transitions, gates, fan-out, isolation, commits, plans and
//! command runs: `impl WriteStore for PgStore` bodies and the step helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    /// A `run_step` at `pending` with every settle column `NULL`; `fanout_index = -1` is the judge
    /// and is accepted, because no `CHECK` on that column exists or may be added (ANA-2 risk 12).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] on an unknown run or agent (foreign key), a repeated `id`
    /// (primary key) or a repeated `(run_id, position, attempt, fanout_index)` — the table's own
    /// `UNIQUE`, which is why this writer has no guard of its own. A parent that is no step of the
    /// run (`(run_id, parent_step_id)`'s key, MOD-139 M1 F1) is refused in `MemStore`'s sentence
    /// through `parent_fk_refused`. [`run_step_refusal`] first,
    /// before any statement (MOD-139 blueprint P-7), so both stores refuse a part without its
    /// parent or key, a step that names itself as its parent (MOD-139 M1 R1; 0029's self-parent
    /// CHECK is the database's backstop), or a stage off its reserved positions, in one sentence.
    pub(super) async fn create_step_impl(&self, new: NewRunStep) -> Result<RunStep> {
        if let Some(refusal) = run_step_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let (parent, run) = (new.parent_step_id, new.run_id);
        sqlx::query_as!(
            RunStep,
            r#"
            INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name,
                                  agent_id, model, status, role, parent_step_id, node_key)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9, $10, $11)
            RETURNING id                  AS "id: StepId",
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
            "#,
            new.id.as_uuid(),
            new.run_id.as_uuid(),
            new.position,
            new.attempt,
            new.fanout_index,
            new.phase_name,
            new.agent_id.map(AgentId::as_uuid),
            new.model,
            new.role.as_str(),
            new.parent_step_id.map(StepId::as_uuid),
            new.node_key,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| parent_fk_refused(err, parent, run))
    }

    /// §4.3's compare-and-set on `run.status`, in [`WriteStore::transition`]'s shape with §4.3's
    /// two stamps: `started_at` on the move to `running`, `finished_at` on a move to a terminal
    /// status, both `COALESCE`d so a second arrival never re-stamps.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] for a pair outside
    /// [`RunStatus::can_move_to`], refused before the `UPDATE` (plan D14/D15).
    pub(super) async fn transition_run_impl(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_some();
            return refuse_illegal_move::<RunStatus, _>(exists, run, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE run \
                SET status      = $3, \
                    started_at  = CASE WHEN $3 = 'running' \
                                       THEN COALESCE(started_at, $4) ELSE started_at END, \
                    finished_at = CASE WHEN $3 IN ('done','failed','cancelled') \
                                       THEN COALESCE(finished_at, $4) ELSE finished_at END \
              WHERE id = $1 AND status = $2",
            run.as_uuid(),
            from.as_str(),
            to.as_str(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })
        }
    }

    /// The `run_step` twin of [`transition_run`](WriteStore::transition_run). Its terminal set is
    /// the narrower one of [`StepStatus::is_terminal`]: `failed` is **not** in it, because a
    /// failed step can still be promoted to a gate (§4.8).
    ///
    /// `awaiting_approval -> awaiting_approval` is the one self-move §4.3 sanctions, and it goes
    /// through this compare-and-set unremarkably: the `WHERE` matches the row it is already on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] for a pair
    /// outside [`StepStatus::can_move_to`], refused before the `UPDATE`.
    pub(super) async fn transition_step_impl(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists =
                sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?
                    .is_some();
            return refuse_illegal_move::<StepStatus, _>(exists, step, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE run_step \
                SET status      = $3, \
                    started_at  = CASE WHEN $3 = 'running' \
                                       THEN COALESCE(started_at, $4) ELSE started_at END, \
                    finished_at = CASE WHEN $3 IN ('done','cancelled','superseded') \
                                       THEN COALESCE(finished_at, $4) ELSE finished_at END \
              WHERE id = $1 AND status = $2",
            step.as_uuid(),
            from.as_str(),
            to.as_str(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// The settle columns of [`StepOutcome`], and **never** `status`: a step's status is moved by
    /// [`transition_step`](WriteStore::transition_step), by the gate or by the fan-out, and a
    /// process that merely finished has not decided which of those it was.
    ///
    /// `usage` and `trim_record` are the two columns this writer does not own. The usage summer
    /// ([`set_step_usage`](PgStore::set_step_usage)) and the prompt assembler
    /// ([`set_step_prompt`](PgStore::set_step_prompt)) write them earlier in the step's life, so a
    /// `None` here means "leave what they wrote" - `COALESCE($3, usage)`, the same idiom
    /// `set_step_usage` uses for its digest. Every other field overwrites, `None` included:
    /// `verify_outcome` of a re-run that did not verify is genuinely absent.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when the step does not exist and
    /// [`StoreError::Fenced`] when it does and its run does not carry `fence`'s lease, told apart
    /// by `step_exists`' follow-up read on a miss (`interrupt_step`'s shape). `set_step_usage`'s
    /// locking CTE (MOD-40 blueprint B2, MOD-77 plan D2): the step, then its run.
    pub(super) async fn finish_step_impl(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> Result<()> {
        let updated = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 \
                    AND r.lease_owner IS NOT DISTINCT FROM $8 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET exit_code        = $2, \
                    usage            = COALESCE($3, usage), \
                    trim_record      = COALESCE($4, trim_record), \
                    verify_outcome   = $5, \
                    verify_exit_code = $6, \
                    finished_at      = $7 \
               FROM locked \
              WHERE run_step.id = locked.id",
            step.as_uuid(),
            outcome.exit_code,
            outcome.usage,
            outcome.trim_record,
            outcome.verify_outcome.map(VerifyOutcome::as_str),
            outcome.verify_exit_code,
            outcome.finished_at,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if updated == 1 {
            return Ok(());
        }
        Err(Box::pin(fenced_or_missing(&self.pool, step)).await)
    }

    /// Plan D89: one compare-and-set `UPDATE`, `running -> failed` with the note.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when there is no such step, told apart
    /// from "not running" by `step_exists`' follow-up read.
    pub(super) async fn interrupt_step_impl(
        &self,
        step: StepId,
        note: &str,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let moved = sqlx::query!(
            "UPDATE run_step \
                SET status = 'failed', gate_note = $2, finished_at = COALESCE(finished_at, $3) \
              WHERE id = $1 AND status = 'running'",
            step.as_uuid(),
            note,
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        step_exists(&mut conn, step).await?;
        Ok(false)
    }

    /// `R-ORCH-2`'s four answers, a compare-and-set on `awaiting_approval` rather than on the
    /// caller's idea of the status: the gate is answered from a pane that may have been open a
    /// while, and a step that moved on in the meantime must say `Ok(false)`, not overwrite.
    ///
    /// The status each answer settles the step at is decided in Rust, so §4.3's table and this
    /// mapping stay one sentence each: `Approved | Skipped -> done`, `Rejected -> failed`,
    /// `Retried -> superseded`. `gate_note` is assigned rather than `COALESCE`d - a second answer
    /// carrying no note clears the first one's - while `finished_at` is `COALESCE`d, because a step
    /// that already finished keeps the instant it finished at.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when no row has that id; the "not
    /// awaiting" answer is `Ok(false)`, which is why the miss needs the follow-up read.
    pub(super) async fn answer_gate_impl(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let settled = match outcome {
            GateOutcome::Approved | GateOutcome::Skipped => StepStatus::Done,
            GateOutcome::Rejected => StepStatus::Failed,
            GateOutcome::Retried => StepStatus::Superseded,
        };

        let answered = sqlx::query!(
            "UPDATE run_step \
                SET status       = $2, \
                    gate_outcome = $3, \
                    gate_note    = $4, \
                    finished_at  = COALESCE(finished_at, $5) \
              WHERE id = $1 AND status = 'awaiting_approval'",
            step.as_uuid(),
            settled.as_str(),
            outcome.as_str(),
            note.as_deref(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if answered == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// ANA-2 §4.5's bookkeeping, one transaction (plan D6): the whole slot is locked and validated
    /// before the first candidate is touched, so a refused selection writes nothing at all.
    ///
    /// The lock is taken over the **slot** in `id` order rather than over the winner first: two
    /// selections racing on one `(run, position, attempt)` with different winners would otherwise
    /// each hold the other's row and deadlock. A winner that is not in the slot at all is therefore
    /// looked up by a second, unlocked probe, which is the only way to tell plan D14's two answers
    /// apart - an id that names nothing is [`StoreError::NotFound`], an id that names a step of
    /// another position is [`StoreError::Constraint`].
    ///
    /// The losers' `CASE` is blueprint hazard H-13: `selected = false` is recorded for every
    /// candidate, but only `pending`, `awaiting_approval` and `done` move to `superseded` - a
    /// `failed` or `cancelled` loser keeps the status that says *why* it lost. The judge row
    /// (`fanout_index = -1`) gets the same treatment for the same reason: it is settled directly
    /// rather than through [`legal_move`], because §4.5 makes its `done` part of the winner's
    /// outcome and a judge still at `pending` - a human who answered the fan-out themselves - must
    /// not turn the selection into a refusal; but only `pending`, `running` and
    /// `awaiting_approval` are settled. §4.5's judge-failure path (`docs/ANA-2.md:858-862`) is why:
    /// a failed judge parks the run at `awaiting_approval` with the reason in `gate_note`, and
    /// *this method is the human's pick*, so settling it would be the `failed -> done` §4.3 rejects
    /// over the top of the reason that pick was made from. "Nothing is lost" is that sentence.
    ///
    /// The status set is in the `WHERE` rather than a `CASE` over both columns so an unsettleable
    /// judge is not written at all: `run_step` carries the `set_updated_at` trigger
    /// (`0001_init.sql:564-580`), a no-op `UPDATE` would still bump the column the §4.4 cache
    /// cursor rides on, and `MemStore`'s guard leaves the row whole.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` for an unknown `winner`;
    /// [`StoreError::Constraint`] when `winner` is not a candidate of that `(run, position,
    /// attempt)` - the judge row included, `fanout_index >= 0` being what a candidate is - or is
    /// not yet `awaiting_approval | done`.
    pub(super) async fn select_fanout_impl(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let slot = sqlx::query!(
            r#"
            SELECT id     AS "id: StepId",
                   status AS "status: StepStatus",
                   fanout_index
              FROM run_step
             WHERE run_id = $1 AND position = $2 AND attempt = $3
             ORDER BY id
               FOR UPDATE
            "#,
            run.as_uuid(),
            position,
            attempt,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(row) = slot.iter().find(|row| row.id == winner) else {
            let exists =
                sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", winner.as_uuid())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx)?
                    .is_some();
            return if exists {
                Err(StoreError::Constraint(not_a_fanout_candidate(
                    winner, run, position, attempt,
                )))
            } else {
                Err(StoreError::NotFound {
                    entity: "run_step",
                    id: winner.to_string(),
                })
            };
        };
        if row.fanout_index < 0 {
            return Err(StoreError::Constraint(not_a_fanout_candidate(
                winner, run, position, attempt,
            )));
        }
        if !matches!(row.status, StepStatus::AwaitingApproval | StepStatus::Done) {
            return Err(StoreError::Constraint(winner_is_not_settled(
                winner, row.status,
            )));
        }

        sqlx::query!(
            "UPDATE run_step SET selected = true, status = 'done' WHERE id = $1",
            winner.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run_step \
                SET selected = false, \
                    status   = CASE WHEN status IN ('pending','awaiting_approval','done','stopped') \
                                    THEN 'superseded' ELSE status END \
              WHERE run_id = $1 AND position = $2 AND attempt = $3 \
                AND fanout_index >= 0 AND id <> $4",
            run.as_uuid(),
            position,
            attempt,
            winner.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run_step \
                SET status    = CASE WHEN status = 'stopped' THEN 'superseded' ELSE 'done' END, \
                    gate_note = $4 \
              WHERE run_id = $1 AND position = $2 AND attempt = $3 AND fanout_index < 0 \
                AND status IN ('pending','running','awaiting_approval','stopped')",
            run.as_uuid(),
            position,
            attempt,
            reason.as_deref(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// §4.4's loop half: `pending | awaiting_approval | done -> superseded`, plus M3's
    /// fresh-rerun fallback `stopped -> superseded` (MOD-125 D1), and nothing else: the list is
    /// the law's `-> superseded` column.
    ///
    /// The refusal is the law's table and not a stale compare-and-set, so the follow-up read has
    /// to fetch the *status* rather than a bare `SELECT 1`: it is what
    /// [`illegal_move`] names in the sentence.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] from any
    /// other status.
    pub(super) async fn supersede_step_impl(&self, step: StepId) -> Result<()> {
        let moved = sqlx::query!(
            "UPDATE run_step SET status = 'superseded' \
              WHERE id = $1 AND status IN ('pending','awaiting_approval','stopped','done')",
            step.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(());
        }

        let current = sqlx::query_scalar!(
            r#"SELECT status AS "status: StepStatus" FROM run_step WHERE id = $1"#,
            step.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match current {
            Some(status) => Err(StoreError::Constraint(illegal_move(
                "run_step",
                status,
                StepStatus::Superseded,
            ))),
            None => Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            }),
        }
    }

    /// `run_step_tree` upserted on the table's own `(run_step_id, repo_id)` key (ANA-2 §4.6): a
    /// step re-preparing a tree it already has replaces the row rather than raising `23505`.
    ///
    /// The step is looked up **before** the batch is judged (plan D14: `NotFound` beats
    /// `Constraint`, the row first and legality second), which is the order
    /// [`MemStore`](htui_core::store::MemStore)'s `check_step_batch` uses: an unknown step carrying
    /// a stray row is `NotFound`, not the `Constraint` the row alone would earn.
    ///
    /// The batch is then checked whole before the first insert, [`WriteStore::append_events`]-style:
    /// a row naming another step is refused in Rust, because `run_step_tree.run_step_id` is bound
    /// from `step` and a stray row would otherwise be written *under the argument's key*, silently
    /// re-homing it. An unknown `repo_id` is the foreign key's `23503`, which [`map_sqlx`] turns
    /// into the same [`StoreError::Constraint`]; the transaction is what makes it write nothing.
    ///
    /// One statement per row rather than one `UNNEST`: a batch naming the same repo twice would be
    /// `ON CONFLICT DO UPDATE`'s "cannot affect row a second time", where
    /// [`MemStore`](htui_core::store::MemStore)'s map simply keeps the last. Batches are one row
    /// per repo in scope.
    ///
    /// An empty slice still runs the existence and fence check (`step_fence`) and writes nothing.
    /// The fence takes the step's update lock (`StepLock::Update`, MOD-77 plan D1), because this
    /// transaction may go on to update `run_step.isolation_path`. It is taken before the run's
    /// share lock, `park_step`'s order.
    ///
    /// The transaction also writes `run_step.isolation_path` (ANA-2 `:903`, plan D33), because a
    /// step has many trees and one isolation path and this is the only call that sees both. The
    /// batch's primary repo wins, else its lowest `repo_id`; the `is_primary` flag is read inside
    /// the same transaction, so a repo promoted concurrently cannot change the answer halfway
    /// through. An empty batch names no tree and the `UPDATE` is skipped, which is what keeps
    /// `upsert_step_tree(step, &[])` a check rather than a write.
    ///
    /// `updated_at` is the `trg_run_step_updated_at` trigger's (`0001_init.sql:574-580`); no write
    /// path sets it by hand, because the §4.4 cache cursor rides on it.
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`]
    /// when the step's run has a `lease_owner` other than `fence`'s (MOD-41 plan D1);
    /// [`StoreError::Constraint`] when a row's `run_step_id` is not `step` or names an unknown
    /// repo.
    pub(super) async fn upsert_step_tree_impl(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;

        for row in trees {
            if row.run_step_id != step {
                return Err(StoreError::Constraint(row_names_another_step(
                    "run_step_tree",
                    row.run_step_id,
                    step,
                )));
            }
        }

        for row in trees {
            sqlx::query!(
                "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, dirty) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET mode     = EXCLUDED.mode, \
                        path     = EXCLUDED.path, \
                        base_ref = EXCLUDED.base_ref, \
                        dirty    = EXCLUDED.dirty",
                step.as_uuid(),
                row.repo_id.as_uuid(),
                row.mode.as_str(),
                row.path,
                row.base_ref,
                row.dirty,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        // `run_step.isolation_path` (plan D33). The batch's primary repo wins, else its lowest
        // `repo_id`; both halves of that rule are one sort key, `(not primary, repo_id)`, so a
        // project carrying two primaries - which the schema permits - resolves the same way here
        // as it does on `MemStore` rather than to whichever row the caller listed first.
        if !trees.is_empty() {
            let repo_ids: Vec<Uuid> = trees.iter().map(|row| row.repo_id.as_uuid()).collect();
            let primaries = sqlx::query_scalar!(
                "SELECT id FROM repo WHERE id = ANY($1) AND is_primary",
                &repo_ids,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;

            if let Some(row) = trees
                .iter()
                .min_by_key(|row| (!primaries.contains(&row.repo_id.as_uuid()), row.repo_id))
            {
                sqlx::query!(
                    "UPDATE run_step SET isolation_path = $2 WHERE id = $1",
                    step.as_uuid(),
                    row.path,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-145 P15: the fence of [`upsert_step_tree`](WriteStore::upsert_step_tree) (the step's
    /// update lock, then the run's share lock), then the column, unless the step has a tree
    /// (MOD-145 F1 S-L4: the step's update lock holds off `upsert_step_tree`, so no tree slips
    /// in between); `updated_at` is the trigger's.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::set_isolation_path`].
    pub(super) async fn set_isolation_path_impl(
        &self,
        fence: StepFence,
        step: StepId,
        path: &str,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;
        let written = sqlx::query!(
            "UPDATE run_step SET isolation_path = $2 \
              WHERE id = $1 \
                AND NOT EXISTS (SELECT 1 FROM run_step_tree WHERE run_step_id = $1)",
            step.as_uuid(),
            path,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        // The fence proved the step is here, so no row written is a step with trees.
        if written == 0 {
            return Err(StoreError::Constraint(step_has_trees(step)));
        }
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-145 P8: under the fence (the step's update lock), the count's sign is judged in Rust
    /// (`chk_run_step_tree_files_changed` is the backstop), the `copy` row of a folder repo is
    /// updated (MOD-145 F1 S-L4: a git repo's `copy` row is [`no_folder_copy`]), and the
    /// step row is touched so `trg_run_step_updated_at` moves the mirror's cursor, as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree)'s `isolation_path` write does.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::record_folder_sync`].
    pub(super) async fn record_folder_sync_impl(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;
        if files_changed < 0 {
            return Err(StoreError::Constraint(files_changed_negative(
                files_changed,
            )));
        }
        let written = sqlx::query!(
            "UPDATE run_step_tree SET files_changed = $3 \
              WHERE run_step_id = $1 AND repo_id = $2 AND mode = 'copy' \
                AND repo_id IN (SELECT id FROM repo WHERE vcs = 'folder')",
            step.as_uuid(),
            repo.as_uuid(),
            files_changed,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if written == 0 {
            return Err(StoreError::Constraint(no_folder_copy(step, repo)));
        }
        sqlx::query!(
            "UPDATE run_step SET updated_at = updated_at WHERE id = $1",
            step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// `R-ORCH-11`'s two hashes, on the same key and with the same refusals as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree) - see its doc for why the batch is
    /// checked whole and written row by row.
    ///
    /// `after_hash` is nullable and is assigned rather than `COALESCE`d: the git driver records the
    /// `before` hash when it takes the tree and the `after` hash when it commits, and a second call
    /// carrying `None` means the step produced no commit after all.
    ///
    /// The fence key-share-locks the step and then share-locks its run (`StepLock::KeyShare`,
    /// MOD-77 plan D1, review L1): the lock the inserts' foreign keys take on the step anyway.
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`]
    /// when the step's run has a `lease_owner` other than `fence`'s (MOD-41 plan D1);
    /// [`StoreError::Constraint`] when a row's `run_step_id` is not `step` or names an unknown
    /// repo.
    pub(super) async fn record_commits_impl(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::KeyShare).await?;

        for row in commits {
            if row.run_step_id != step {
                return Err(StoreError::Constraint(row_names_another_step(
                    "run_step_commit",
                    row.run_step_id,
                    step,
                )));
            }
        }

        for row in commits {
            sqlx::query!(
                "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash, after_hash) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET before_hash = EXCLUDED.before_hash, \
                        after_hash  = EXCLUDED.after_hash",
                step.as_uuid(),
                row.repo_id.as_uuid(),
                row.before_hash,
                row.after_hash,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-138 M2 D5: `pass_step`'s one-statement shape. The value is judged in Rust first
    /// (`branch_refusal`, `MemStore`'s words), so `chk_run_step_branch` is only the backstop. The
    /// locking CTE takes the step for update and shares its run (MOD-77's step-then-run order),
    /// matching only a `done` step with no decision under `fence`'s lease; the `UPDATE` repeats
    /// `branch IS NULL`, so of two racing decisions the second matches no row. `updated_at` is the
    /// trigger's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`], then [`StoreError::NotFound`] `{ entity: "run_step" }`, then
    /// [`StoreError::Fenced`], told apart from "not done or already decided" by `fenced_miss` on a
    /// miss.
    pub(super) async fn record_branch_impl(
        &self,
        fence: StepFence,
        step: StepId,
        branch: &Value,
    ) -> Result<bool> {
        if let Some(refusal) = branch_refusal(step, branch) {
            return Err(StoreError::Constraint(refusal));
        }
        let written = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 AND s.status = 'done' AND s.branch IS NULL \
                    AND r.lease_owner IS NOT DISTINCT FROM $3 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step SET branch = $2 \
               FROM locked \
              WHERE run_step.id = locked.id AND run_step.branch IS NULL",
            step.as_uuid(),
            branch,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if written == 1 {
            return Ok(true);
        }
        Box::pin(fenced_miss(&self.pool, step, fence)).await
    }

    /// MOD-139 D4 (blueprint §1, P-8): one transaction. The planner step is read `FOR KEY SHARE`
    /// and then the run `FOR SHARE`, the step → run order of MOD-77 (`step_fence`), so an adoption
    /// cannot commit between the fence check and the insert, and a park holding the step cannot
    /// deadlock it. The decisions are made in MemStore's order on what was read; the two `23505`s
    /// map through `run_plan_insert_refused`.
    pub(super) async fn insert_run_plan_impl(
        &self,
        fence: StepFence,
        plan: NewRunPlan,
    ) -> Result<RunPlan> {
        if let Some(refusal) = run_plan_refusal(&plan) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let planner_run = sqlx::query_scalar!(
            r#"SELECT run_id AS "run_id: RunId" FROM run_step WHERE id = $1 FOR KEY SHARE"#,
            plan.planner_step_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let owner = sqlx::query_scalar!(
            r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
            plan.run_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: plan.run_id.to_string(),
        })?;
        if owner != fence.owner() {
            return Err(StoreError::Fenced {
                step: plan.planner_step_id,
            });
        }
        if planner_run != Some(plan.run_id) {
            return Err(StoreError::Constraint(planner_not_in_run(
                plan.planner_step_id,
                plan.run_id,
            )));
        }
        let row = sqlx::query_as!(
            RunPlan,
            r#"
            INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position,
                                  body, digest)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING id              AS "id: RunPlanId",
                      run_id          AS "run_id: RunId",
                      revision,
                      planner_step_id AS "planner_step_id: StepId",
                      scope           AS "scope: PlanScope",
                      status          AS "status: PlanStatus",
                      base_position,
                      base_refs,
                      body,
                      digest,
                      created_at,
                      updated_at
            "#,
            plan.id.as_uuid(),
            plan.run_id.as_uuid(),
            plan.revision,
            plan.planner_step_id.as_uuid(),
            plan.scope.as_str(),
            plan.base_position,
            &plan.body,
            &plan.digest,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| run_plan_insert_refused(err, &plan))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-139 M2 D9 (blueprint §1.5): one transaction, every refusal before the first write. The
    /// planner is read first and alone under the update lock, then the run under a share lock
    /// (byte-identical to `insert_run_plan`'s run read), so the step → run order holds and the
    /// update lock is taken up front: `pg_criteria.rs::admit_plan_takes_the_step_first` and
    /// `pg_criteria.rs::admit_plan_locks_the_step_for_update_up_front` pin both. The part rows'
    /// foreign key then takes a key-share lock on the planner, which conflicts with nothing this
    /// transaction holds.
    pub(super) async fn admit_plan_impl(
        &self,
        fence: StepFence,
        admission: PlanAdmission,
    ) -> Result<RunPlan> {
        if let Some(refusal) = plan_admission_refusal(&admission) {
            return Err(StoreError::Constraint(refusal));
        }
        let (run, planner) = (admission.run_id, admission.planner_step_id);
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let planner_row = sqlx::query!(
            r#"SELECT run_id AS "run_id: RunId", status AS "status: StepStatus"
                 FROM run_step WHERE id = $1 FOR NO KEY UPDATE"#,
            planner.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let owner = sqlx::query_scalar!(
            r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if owner != fence.owner() {
            return Err(StoreError::Fenced { step: planner });
        }
        let status = match planner_row {
            Some(row) if row.run_id == run => row.status,
            _ => {
                return Err(StoreError::Constraint(planner_not_in_run(planner, run)));
            }
        };
        if status != StepStatus::Running {
            return Err(StoreError::Constraint(planner_not_running(planner, status)));
        }
        if let PlanToAdmit::Proposed(id) = &admission.plan {
            let proposed = sqlx::query!(
                r#"SELECT run_id AS "run_id: RunId", planner_step_id AS "planner_step_id: StepId",
                          status AS "status: PlanStatus"
                     FROM run_plan WHERE id = $1 FOR UPDATE"#,
                id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            match proposed {
                Some(row) if row.run_id == run && row.planner_step_id == planner => {
                    if !row.status.can_move_to(PlanStatus::Admitted) {
                        return Err(StoreError::Constraint(plan_not_proposed(*id, row.status)));
                    }
                }
                _ => {
                    return Err(StoreError::Constraint(plan_not_this_planners(*id, planner)));
                }
            }
        }
        let admitted = sqlx::query_scalar!(
            r#"SELECT MIN(revision) AS "revision" FROM run_plan
                WHERE planner_step_id = $1 AND status = 'admitted'"#,
            planner.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(revision) = admitted {
            return Err(StoreError::Constraint(planner_already_admitted(
                planner, revision,
            )));
        }
        for (i, part) in admission.parts.iter().enumerate() {
            // An earlier part of this admission holds its slot as surely as a stored row does
            // (MemStore's rule); the unique index would refuse it at the insert, worded raw.
            let earlier = admission.parts[..i].iter().any(|row| {
                (row.run_id, row.position, row.attempt, row.fanout_index)
                    == (part.run_id, part.position, part.attempt, part.fanout_index)
            });
            let taken = earlier
                || sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM run_step WHERE run_id = $1 AND position = $2
                                         AND attempt = $3 AND fanout_index = $4) AS "taken!""#,
                    part.run_id.as_uuid(),
                    part.position,
                    part.attempt,
                    part.fanout_index,
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            if taken {
                return Err(StoreError::Constraint(step_slot_is_taken(
                    part.run_id,
                    part.position,
                    part.attempt,
                    part.fanout_index,
                )));
            }
        }

        let row = match admission.plan {
            PlanToAdmit::New(plan) => sqlx::query_as!(
                RunPlan,
                r#"
                INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, status,
                                      base_position, base_refs, body, digest)
                VALUES ($1, $2, $3, $4, $5, 'admitted', $6, $7, $8, $9)
                RETURNING id              AS "id: RunPlanId",
                          run_id          AS "run_id: RunId",
                          revision,
                          planner_step_id AS "planner_step_id: StepId",
                          scope           AS "scope: PlanScope",
                          status          AS "status: PlanStatus",
                          base_position,
                          base_refs,
                          body,
                          digest,
                          created_at,
                          updated_at
                "#,
                plan.id.as_uuid(),
                plan.run_id.as_uuid(),
                plan.revision,
                plan.planner_step_id.as_uuid(),
                plan.scope.as_str(),
                plan.base_position,
                &admission.base_refs,
                &plan.body,
                &plan.digest,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(|err| run_plan_insert_refused(err, &plan))?,
            PlanToAdmit::Proposed(id) => sqlx::query_as!(
                RunPlan,
                r#"
                UPDATE run_plan SET status = 'admitted', base_refs = $2 WHERE id = $1
                RETURNING id              AS "id: RunPlanId",
                          run_id          AS "run_id: RunId",
                          revision,
                          planner_step_id AS "planner_step_id: StepId",
                          scope           AS "scope: PlanScope",
                          status          AS "status: PlanStatus",
                          base_position,
                          base_refs,
                          body,
                          digest,
                          created_at,
                          updated_at
                "#,
                id.as_uuid(),
                &admission.base_refs,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?,
        };
        for new in admission.parts {
            // `create_step`'s statement verbatim, so its offline entry serves both.
            sqlx::query_as!(
                RunStep,
                r#"
            INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name,
                                  agent_id, model, status, role, parent_step_id, node_key)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9, $10, $11)
            RETURNING id                  AS "id: StepId",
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
            "#,
                new.id.as_uuid(),
                new.run_id.as_uuid(),
                new.position,
                new.attempt,
                new.fanout_index,
                new.phase_name,
                new.agent_id.map(AgentId::as_uuid),
                new.model,
                new.role.as_str(),
                new.parent_step_id.map(StepId::as_uuid),
                new.node_key,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        let moved = sqlx::query!(
            "UPDATE run_step SET status = 'done', finished_at = COALESCE(finished_at, $2) \
              WHERE id = $1 AND status = 'running'",
            planner.as_uuid(),
            admission.at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if moved != 1 {
            return Err(StoreError::Backend(format!(
                "planner step {planner} moved under its admission lock"
            )));
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-139 M2 D9, D11: the planner under `step_fence`'s update lock (not found, then fenced),
    /// then one `UPDATE` of its proposed and admitted plans; `trg_run_plan_updated_at` moves each
    /// `updated_at`.
    pub(super) async fn abandon_plans_impl(
        &self,
        fence: StepFence,
        planner_step: StepId,
    ) -> Result<u32> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, planner_step, fence, StepLock::Update).await?;
        let moved = sqlx::query!(
            "UPDATE run_plan SET status = 'abandoned' \
              WHERE planner_step_id = $1 AND status IN ('proposed', 'admitted')",
            planner_step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(u32::try_from(moved).unwrap_or(u32::MAX))
    }

    /// One `command_run` row, every column the caller's (plan D31).
    ///
    /// A transaction for one insert, and not the bare `execute` a single statement would allow,
    /// because the step check is a second statement and the contract orders the two: an unknown
    /// step must be [`StoreError::NotFound`] and not the `23503` the insert alone would raise.
    /// `step_exists` is the same check the two batch upserts run, in the same place and for the
    /// same reason.
    ///
    /// No `RETURNING`: the row has no column the server fills in - `queued_at`'s `DEFAULT now()`
    /// is never reached, because the seam takes that instant from the caller like every other one
    /// (blueprint F-S) - so the stored row *is* the argument. Building it in Rust is both cheaper
    /// than a round trip and the only way to promise that `MemStore` answers identically.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] for an
    /// unknown `box_id` (`23503`) and for an `id` the table already holds (`23505`).
    pub(super) async fn record_command_run_impl(&self, new: NewCommandRun) -> Result<CommandRun> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_exists(&mut tx, new.run_step_id).await?;

        sqlx::query!(
            "INSERT INTO command_run (id, run_step_id, box_id, class, command, cwd, status, \
             exit_code, output, queued_at, started_at, finished_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            new.id.as_uuid(),
            new.run_step_id.as_uuid(),
            new.box_id.as_uuid(),
            new.class,
            new.command,
            new.cwd,
            new.status.as_str(),
            new.exit_code,
            new.output,
            new.queued_at,
            new.started_at,
            new.finished_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(CommandRun::from(new))
    }

    /// A step's `command_run` rows in `(queued_at, id)` order; an unknown step reads empty.
    ///
    /// A `SELECT` in `pg::write` rather than beside its twin `step_trees` in `pg::read`, because
    /// the trait puts it on [`WriteStore`]: `command_run` is not a mirrored table, so there was
    /// nowhere else to carry a read the conformance suite - written against `WriteStore` alone -
    /// can reach.
    ///
    /// The `id` tiebreak is load-bearing. Two verify runs of one step can share a `queued_at`
    /// truncated to microseconds, and ids are UUIDv7, so ordering by `(queued_at, id)` breaks that
    /// tie by mint time rather than by whatever order the heap hands back.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn command_runs_impl(&self, step: StepId) -> Result<Vec<CommandRun>> {
        sqlx::query_as!(
            CommandRun,
            r#"
            SELECT id          AS "id: CommandRunId",
                   run_step_id AS "run_step_id: StepId",
                   box_id      AS "box_id: BoxId",
                   class,
                   command,
                   cwd,
                   status      AS "status: CommandRunStatus",
                   exit_code,
                   output,
                   queued_at,
                   started_at,
                   finished_at
              FROM command_run WHERE run_step_id = $1 ORDER BY queued_at, id
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}

/// The existence check the two batch upserts shared, on **their own transaction** (MOD-4 T2); since
/// MOD-41 plan D1 they run [`step_fence`] instead, and this serves `record_command_run`,
/// `interrupt_step`, `close_out` and [`fenced_or_missing`].
///
/// `run_step_tree` and `run_step_commit` both hang off `run_step` by a foreign key, so an unknown
/// step would already be a `23503` - but that is [`StoreError::Constraint`] where the contract says
/// [`StoreError::NotFound`], and an **empty** batch inserts nothing and so would raise nothing at
/// all. One `SELECT 1` inside the transaction answers both, and answers them the same way for a
/// batch of zero rows as for a batch of ten.
pub(super) async fn step_exists(conn: &mut PgConnection, step: StepId) -> Result<()> {
    sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
        .fetch_optional(conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run_step",
            id: step.to_string(),
        })?;
    Ok(())
}

/// MOD-77 plan D1: the lock [`step_fence`] takes on the step's row. The run's is always
/// `FOR SHARE`, and is always taken **after** the step's.
///
/// `FOR KEY SHARE` (review L1) is the lock an insert's foreign key takes on the step anyway. It
/// still conflicts with a park's `FOR UPDATE OF s`, so the writer queues at the step before it
/// touches the run (the step → run order), and it does not conflict with `FOR NO KEY UPDATE`, so a
/// reader-inserter does not serialise behind the step's own usage, settle and transition writes.
/// [`step_scope`] keeps MOD-11's `FOR SHARE OF s, r`: it is out of MOD-77's scope, and the
/// stronger step lock changes no lock order, only how much it waits.
#[derive(Clone, Copy, Debug)]
pub(super) enum StepLock {
    /// `FOR KEY SHARE OF s FOR SHARE OF r`: the caller reads the step and inserts rows whose
    /// foreign key names it, and never updates it (`record_commits`, [`fenced_miss`]).
    KeyShare,
    /// `FOR NO KEY UPDATE OF s FOR SHARE OF r`: the caller goes on to `UPDATE run_step`
    /// (`upsert_step_tree`'s `isolation_path`), so it takes the update lock up front. A share
    /// lock upgraded later would deadlock two such writers of one step against each other.
    Update,
}

/// MOD-41 plan D1: `step` exists and its run carries `fence`'s lease, read under row locks on the
/// step and then the run, inside the caller's transaction, so an adoption cannot commit between
/// this check and the batch's writes. [`StoreError::NotFound`] first, then
/// [`StoreError::Fenced`]: `append_events`' order. The fenced twin of [`step_exists`], for
/// `upsert_step_tree`, `record_commits` and [`fenced_miss`]; `close_out` keeps the unfenced
/// check (blueprint B-1).
///
/// MOD-77 plan D1: the step is locked **before** the run, `park_step`'s `FOR UPDATE OF s, r`
/// order. MOD-41 locked the run alone (`FOR SHARE OF r`) and left the step to the writes that
/// follow: an insert's foreign key takes `FOR KEY SHARE` on it, and `upsert_step_tree`'s
/// `UPDATE run_step` a row lock. Against a park that held the step and waited for the run, that
/// closed a cycle and Postgres aborted one side (`40P01`). Holding the step first makes
/// whichever of the two reaches it first run to its commit. The clause order is load-bearing:
/// Postgres locks a joined row in the order the locking clauses are written. `lock` chooses the
/// step's mode ([`StepLock`]); `pg_criteria.rs`'s `upsert_step_tree_takes_the_step_first` and
/// `record_commits_takes_the_step_first` pin the order.
pub(super) async fn step_fence(
    conn: &mut PgConnection,
    step: StepId,
    fence: StepFence,
    lock: StepLock,
) -> Result<()> {
    // Two statements, not one with a spliced clause: `query_scalar!` needs literal SQL.
    let owner = match lock {
        StepLock::KeyShare => {
            sqlx::query_scalar!(
                r#"SELECT r.lease_owner AS "lease_owner?"
                     FROM run_step s JOIN run r ON r.id = s.run_id
                    WHERE s.id = $1
                      FOR KEY SHARE OF s FOR SHARE OF r"#,
                step.as_uuid(),
            )
            .fetch_optional(conn)
            .await
        }
        StepLock::Update => {
            sqlx::query_scalar!(
                r#"SELECT r.lease_owner AS "lease_owner?"
                     FROM run_step s JOIN run r ON r.id = s.run_id
                    WHERE s.id = $1
                      FOR NO KEY UPDATE OF s FOR SHARE OF r"#,
                step.as_uuid(),
            )
            .fetch_optional(conn)
            .await
        }
    }
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run_step",
        id: step.to_string(),
    })?;
    if owner == fence.owner() {
        Ok(())
    } else {
        Err(StoreError::Fenced { step })
    }
}

/// MOD-132 M2 P5: the fence of a `run_collect` write, in one transaction with the write. The run
/// is read `FOR SHARE` (`insert_run_plan`'s statement, so an adoption cannot commit between the
/// check and the write); [`StoreError::NotFound`] for an unknown run, and on another owner's lease
/// [`StoreError::Fenced`] naming the run's `key` stage row, or the nil step when it has none
/// (MemStore's `stage_step_or_nil`).
pub(super) async fn collect_fence(
    conn: &mut PgConnection,
    fence: StepFence,
    run: RunId,
    key: &str,
) -> Result<()> {
    let owner = sqlx::query_scalar!(
        r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run",
        id: run.to_string(),
    })?;
    if owner == fence.owner() {
        return Ok(());
    }
    let step = sqlx::query_scalar!(
        r#"SELECT id AS "id: StepId" FROM run_step
            WHERE run_id = $1 AND role = 'stage' AND node_key = $2
            ORDER BY attempt DESC, id
            LIMIT 1"#,
        run.as_uuid(),
        key,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .unwrap_or_else(|| StepId::from_uuid(Uuid::nil()));
    Err(StoreError::Fenced { step })
}

// ------------------------------------------------------------------------------------------------
// MOD-139 helpers (plan D4).
// ------------------------------------------------------------------------------------------------

/// MOD-139 D4: `insert_run_plan`'s two `23505`s in `MemStore`'s sentences: `run_plan_pkey` is the
/// id, `uq_run_plan_revision` the revision; anything else through [`map_sqlx`].
pub(super) fn run_plan_insert_refused(err: sqlx::Error, plan: &NewRunPlan) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("run_plan_pkey") => {
            StoreError::Constraint(already_exists("run_plan", plan.id))
        }
        sqlx::Error::Database(db) if db.constraint() == Some("uq_run_plan_revision") => {
            StoreError::Constraint(plan_revision_taken(plan.run_id, plan.revision))
        }
        _ => map_sqlx(err),
    }
}
