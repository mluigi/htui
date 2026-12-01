//! Items, agents and their boxes, and the chat-run and step-prompt writes: `impl WriteStore for
//! PgStore` bodies and their helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    /// Mints an item: counter upsert, key assembly and revision 1 in one statement (ANA-9 §7.1).
    ///
    /// The kind-belongs-to-project guard is folded into the counter CTE's `SELECT`, so an invalid
    /// kind makes `c` empty and nothing is inserted anywhere - no key number is burned by a mint
    /// that never lands (`mint_unknown_kind_rejected`, `nil_author_rejected`). Zero rows out of the
    /// outer `SELECT` is therefore exactly "the guard fired".
    ///
    /// `key_prefix` comes from the kind, never from the caller ([`NewItem`] has no such field), and
    /// `r` is joined into the final `SELECT` so the dependency on the revision insert is written
    /// down rather than implied.
    ///
    /// # Errors
    ///
    /// MOD-130 M1 D11 (blueprint B3): a target that names no row, or a retired one, is a second
    /// conjunct of the same guard, so a refused target burns no key number either; the zero-row
    /// answer reads the kind first, then the target, `MemStore`'s order.
    ///
    /// [`StoreError::Constraint`] for an unknown or cross-project kind, for a target that names no
    /// row or is retired, for a duplicate `item.id` (`23505`) and for a `created_by` that names no
    /// `app_user` row (`23503`, which is what the nil UUID does).
    pub(super) async fn mint_item_impl(&self, new: NewItem) -> Result<Item> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        if let Some(item) = mint_on(&mut conn, &new).await? {
            return Ok(item);
        }
        drop(conn);
        Err(self.mint_refusal(&new).await)
    }

    /// Compare-and-set edit over the eight spec columns of ANA-9 §4.2 (the eighth, `target_id`, is
    /// MOD-130 M1 D11), with `COALESCE` patch semantics (ANA-9 §7.2).
    ///
    /// `step_graph_id` needs **two** parameters rather than a `COALESCE`: the field is a
    /// double-[`Option`], and `None` ("leave it") and `Some(None)` ("clear the override back to the
    /// kind default") would both arrive as SQL `NULL`. `CASE WHEN $9 THEN $10 END` splits them.
    /// `target_id` is split the same way, by `$14` and `$15`, and a target that names no row or is
    /// retired is a second guard beside the kind's (blueprint B3).
    ///
    /// `key_prefix`, `key_number` and `key` are never in the `SET` list, even across a kind change
    /// (§4.1), and `updated_at` is left to the trigger.
    ///
    /// Zero rows means one of four things, disambiguated by follow-up reads rather than by
    /// statements up front: no such item, a lost race, the kind guard or the target guard. The
    /// version still matching after a zero-row compare-and-set can only be a guard, read in
    /// `MemStore`'s order of judgements (compare-and-set first, kind check second, target third).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the item does not exist, or when the ancestor revision a
    /// divergence needs is missing; [`StoreError::Constraint`] when the patched kind belongs to
    /// another project, when the patched target names no row or is retired, or when `author_id`
    /// names no `app_user` row.
    pub(super) async fn update_item_impl(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> Result<UpdateOutcome> {
        let updated = sqlx::query_as!(
            Item,
            r#"
            WITH u AS (
                UPDATE item SET
                    title         = COALESCE($3, title),
                    body          = COALESCE($4, body),
                    kind_id       = COALESCE($5, kind_id),
                    required_tags = COALESCE($6, required_tags),
                    priority      = COALESCE($7, priority),
                    touched_paths = COALESCE($8, touched_paths),
                    step_graph_id = CASE WHEN $9 THEN $10 ELSE step_graph_id END,
                    target_id     = CASE WHEN $14 THEN $15 ELSE target_id END,
                    version       = version + 1
                 WHERE id = $1
                   AND version = $2
                   AND ($5::uuid IS NULL OR EXISTS (
                           SELECT 1 FROM item_kind k
                            WHERE k.id = $5 AND k.project_id = item.project_id))
                   AND ($15::uuid IS NULL OR EXISTS (
                           SELECT 1 FROM target t WHERE t.id = $15 AND t.retired_at IS NULL
                            FOR SHARE))
                RETURNING id, project_id, kind_id, key_prefix, key_number, key, title, body, status,
                          priority, required_tags, touched_paths, step_graph_id, target_id,
                          version, created_by, created_at, updated_at, closed_at, resolution
            ), r AS (
                INSERT INTO item_revision (item_id, version, title, body, required_tags,
                                           author_id, box_id, reason)
                SELECT id, version, title, body, required_tags, $11, $12, $13 FROM u
                RETURNING item_id
            )
            SELECT u.id            AS "id!: ItemId",
                   u.project_id    AS "project_id!: htui_core::model::ProjectId",
                   u.kind_id       AS "kind_id!: htui_core::model::ItemKindId",
                   u.key_prefix    AS "key_prefix!",
                   u.key_number    AS "key_number!",
                   u.key           AS "key!",
                   u.title         AS "title!",
                   u.body          AS "body!",
                   u.status        AS "status!: Status",
                   u.priority      AS "priority!",
                   u.required_tags AS "required_tags!",
                   u.touched_paths AS "touched_paths!",
                   u.step_graph_id AS "step_graph_id?: htui_core::model::StepGraphId",
                   u.target_id     AS "target_id?: htui_core::model::TargetId",
                   u.version       AS "version!",
                   u.created_by    AS "created_by!: htui_core::model::UserId",
                   u.created_at    AS "created_at!",
                   u.updated_at    AS "updated_at!",
                   u.closed_at     AS "closed_at?",
                   u.resolution    AS "resolution?: htui_core::model::Resolution"
              FROM u, r
            "#,
            id.as_uuid(),
            expected_version,
            patch.title,
            patch.body,
            patch.kind_id.map(|id| id.as_uuid()),
            patch.required_tags.as_deref(),
            patch.priority,
            patch.touched_paths.as_deref(),
            patch.step_graph_id.is_some(),
            patch.step_graph_id.flatten().map(|id| id.as_uuid()),
            patch.author_id.as_uuid(),
            patch.box_id.map(|id| id.as_uuid()),
            patch.reason,
            patch.target_id.is_some(),
            patch.target_id.flatten().map(|id| id.as_uuid()),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if let Some(head) = updated {
            return Ok(UpdateOutcome::Updated(head));
        }

        let Some(head) = self.item(id).await? else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        };
        if head.version == expected_version {
            // The compare-and-set matched, so a guard of the `WHERE` refused the row: the kind's,
            // read first, then the target's (MOD-130 M1 D11). Neither fires without its patched
            // field, and `version` never decreases, so a guard that reads clean is reported as a
            // backend fault instead of being dressed up as a rule.
            if let Some(kind) = patch.kind_id
                && self
                    .item_kind(kind)
                    .await?
                    .is_none_or(|row| row.project_id != head.project_id)
            {
                return Err(StoreError::Constraint(kind_not_in_project(
                    kind,
                    head.project_id,
                )));
            }
            if let Some(Some(target)) = patch.target_id
                && let Some(refusal) = self.item_target_refusal(target).await?
            {
                return Err(StoreError::Constraint(refusal));
            }
            return Err(StoreError::Backend(format!(
                "item `{id}` refused a compare-and-set at version {expected_version} that \
                 matched: no rule of §4.2 can produce this"
            )));
        }

        let ancestor = self.revision(id, expected_version).await?;
        Ok(UpdateOutcome::Diverged { head, ancestor })
    }

    /// The status compare-and-set of ANA-9 §4.2: never bumps `version`, never writes a revision,
    /// never touches `closed_at` (MOD-144: only `close_out` stamps it). [`legal_move`] admits
    /// `open ↔ blocked` only; `closed` is close-out's (MOD-38 PRD D1).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the item does not exist. A `from` that does not match the
    /// current status is `Ok(false)`, not an error, exactly as `MemStore` answers.
    ///
    /// [`StoreError::Constraint`] when `(from, to)` is outside the §4.3 table, decided in
    /// `htui-core` by [`legal_move`] and **before** the `UPDATE`, so a refused pair leaves the row
    /// byte-identical (plan D15). The `NotFound` above still wins on an unknown id (plan D14),
    /// which is what the existence probe in that branch is for.
    pub(super) async fn transition_impl(
        &self,
        id: ItemId,
        from: Status,
        to: Status,
    ) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists = sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", id.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_some();
            return refuse_illegal_move::<Status, _>(exists, id, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE item SET status = $3 WHERE id = $1 AND status = $2",
            id.as_uuid(),
            from.as_str(),
            to.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            })
        }
    }

    /// MOD-144 R1: the engine's rung-4 and missing-tags refusal, one transaction that locks the
    /// item first (`FOR UPDATE`, `close_out`'s statement) and only then reads its live graph
    /// runs, as `create_run` does. A `create_run` holding the lock makes this wait, and the read
    /// after the wait sees its run: `Ok(false)`, nothing written (D98). A single
    /// `UPDATE ... WHERE NOT EXISTS (live run)` would not do: Postgres re-checks only the updated
    /// row after a row-lock wait, never the subquery (the R1 probe). Otherwise the note lands and
    /// `open -> blocked`; a `blocked` or `closed` item keeps its status and still gets the note
    /// (invariant 7).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown item; `add_note`'s [`StoreError::Constraint`]s
    /// (a dangling author, box or step, a repeated id), the transaction then rolled back.
    pub(super) async fn block_if_idle_impl(&self, note: NewNote) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let status = sqlx::query_scalar!(
            r#"SELECT status AS "status: Status" FROM item WHERE id = $1 FOR UPDATE"#,
            note.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: note.item_id.to_string(),
        })?;
        // `create_run`'s live-run read, byte for byte, as its own statement after the lock.
        let live = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus"
                 FROM run
                WHERE item_id = $1 AND kind = 'graph'
                  AND status IN ('queued','running','awaiting_approval','stopped','waiting')
                ORDER BY queued_at DESC, id DESC
                LIMIT 1"#,
            note.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if live.is_some() {
            return Ok(false);
        }
        sqlx::query!(
            "INSERT INTO item_note \
                    (id, item_id, body, created_by, box_id, via_step_id, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            note.id.as_uuid(),
            note.item_id.as_uuid(),
            note.body,
            note.created_by.as_uuid(),
            note.box_id.map(BoxId::as_uuid),
            note.via_step_id.map(StepId::as_uuid),
            note.created_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if status == Status::Open {
            sqlx::query!(
                "UPDATE item SET status = 'blocked' WHERE id = $1 AND status = 'open'",
                note.item_id.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// Appends session events in one statement under `fence`, skipping the `(run_step_id, seq)`
    /// pairs already stored (ANA-9 §4.3, plan D3; MOD-40 plan D1).
    ///
    /// The batch is carried as **one** `jsonb` parameter and expanded by `jsonb_to_recordset`,
    /// rather than as nine parallel arrays: `SessionEvent`'s serde form already *is* the row -
    /// field names are the column names verbatim - and nullable `text[]` / `jsonb[]` parameters
    /// are avoided entirely.
    ///
    /// The fence is decided **inside** the statement (MOD-40 blueprint B1, B2). `lease`
    /// key-share-locks each named step and then share-locks its run (`FOR KEY SHARE OF s FOR SHARE
    /// OF r`, MOD-77 plan D3, review L1: `park_step`'s order, so a park holding the step cannot
    /// deadlock against the insert's foreign-key lock on it; `KEY SHARE` is that lock, so the
    /// append does not wait behind the step's own usage, settle or transition writes), so a
    /// `take_lease` or `adopt_runs` either waits for this write or is seen by it; `fenced` is the
    /// lowest step whose run's `lease_owner` is not `$2`. The insert runs only when nothing is
    /// fenced, **or** when a named step does not exist at all, so that such a row still reaches the
    /// foreign key and refuses the batch (`23503`) ahead of the fence. The statement answers both
    /// facts, so no second read is needed and none can race.
    ///
    /// A batch naming two steps of one run may still lock them in either order against a park of
    /// the second (MOD-77 plan D7); the only production caller, `Recorder::flush`, writes one
    /// step per batch.
    ///
    /// `inserted` counts inserts only, because `ON CONFLICT ... DO NOTHING` skips a stored row: that
    /// is the "how many landed" answer §4.1 asks for, and what tells a recorder's replay (short is
    /// fine) from a fresh batch (short is a second writer).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when an event names a `run_step` that does not exist (`23503`)
    /// or a `kind` / `role` outside the §4.3 `CHECK` lists (`23514`); [`StoreError::Fenced`] when a
    /// named step's run does not carry `fence`'s lease. One statement, so a refused batch writes
    /// none of its rows.
    pub(super) async fn append_events_impl(
        &self,
        fence: StepFence,
        events: &[SessionEvent],
    ) -> Result<usize> {
        if events.is_empty() {
            return Ok(0);
        }
        let rows = serde_json::to_value(events).map_err(|err| {
            StoreError::Backend(format!("session_event does not serialise: {err}"))
        })?;

        let answer = sqlx::query!(
            r#"
            WITH e AS (
                SELECT *
                  FROM jsonb_to_recordset($1::jsonb)
                       AS e(run_step_id uuid, seq int, turn int, kind text, role text,
                            tool_call_id text, payload jsonb, raw jsonb, at timestamptz)
            ),
            lease AS (
                SELECT s.id AS run_step_id, r.lease_owner
                  FROM run_step s
                  JOIN run r ON r.id = s.run_id
                 WHERE s.id IN (SELECT run_step_id FROM e)
                   FOR KEY SHARE OF s FOR SHARE OF r
            ),
            fenced AS (
                SELECT run_step_id
                  FROM lease
                 WHERE lease_owner IS DISTINCT FROM $2
                 ORDER BY run_step_id
                 LIMIT 1
            ),
            ins AS (
                INSERT INTO session_event (run_step_id, seq, turn, kind, role, tool_call_id,
                                           payload, raw, at)
                SELECT e.run_step_id, e.seq, e.turn, e.kind, e.role, e.tool_call_id, e.payload,
                       e.raw, e.at
                  FROM e
                 WHERE NOT EXISTS (SELECT 1 FROM fenced)
                    OR EXISTS (SELECT 1 FROM e AS m
                                WHERE NOT EXISTS (SELECT 1 FROM lease l
                                                   WHERE l.run_step_id = m.run_step_id))
                ON CONFLICT (run_step_id, seq) DO NOTHING
                RETURNING 1
            )
            SELECT (SELECT count(*) FROM ins) AS "inserted!",
                   (SELECT run_step_id FROM fenced) AS "fenced_step?"
            "#,
            rows,
            fence.owner(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if let Some(step) = answer.fenced_step {
            return Err(StoreError::Fenced {
                step: StepId::from_uuid(step),
            });
        }
        Ok(usize::try_from(answer.inserted).unwrap_or(0))
    }

    /// `run_step.usage` on every call, `run_step.prompt_digest` only when one is supplied
    /// (`docs/ANA-4.md` §4.1, plan D15(b)).
    ///
    /// `COALESCE($3, prompt_digest)` is what makes `None` mean "leave it": the recorder computes
    /// the digest once, at the prompt, and every later usage write for the same step passes `None`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the step does not exist and [`StoreError::Fenced`] when it
    /// does and its run does not carry `fence`'s lease, told apart by `step_exists`' follow-up read
    /// on a miss (`interrupt_step`'s shape). The fence is a locking CTE (MOD-77 plan D2): the step
    /// `FOR NO KEY UPDATE`, then its run `FOR SHARE`. The run lock is `append_events`' reason
    /// (MOD-40 blueprint B2). Holding the step first is `park_step`'s order, so a park on the same
    /// step cannot deadlock against this write (`40P01`,
    /// `pg_criteria.rs::set_step_usage_takes_the_step_first`), and the step's update lock is taken
    /// up front rather than upgraded. The clause order is load-bearing.
    pub(super) async fn set_step_usage_impl(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()> {
        let updated = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 \
                    AND r.lease_owner IS NOT DISTINCT FROM $4 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET usage = $2, prompt_digest = COALESCE($3, prompt_digest) \
               FROM locked \
              WHERE run_step.id = locked.id",
            step.as_uuid(),
            usage,
            prompt_digest.as_deref(),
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

    /// Creates or edits one `agent` row as a compare-and-set on `updated_at` (`docs/ANA-4.md`
    /// §4.1, ANA-9 §5.7; MOD-40 plan D5).
    ///
    /// Two statements, one per branch, `set_setting`'s `App` rung's shape: `expected: None` is
    /// `INSERT … ON CONFLICT (id) DO NOTHING`, so a stored id is a miss and never an overwrite —
    /// and the `id` arbiter is checked before the name's unique index, so a stored id is `Stale`
    /// even under a held name; `Some(t)` is `UPDATE … WHERE id = $1 AND updated_at = $t`, whose
    /// `SET` list names neither stamp: `created_at` stays the insert's and the `BEFORE UPDATE`
    /// trigger writes `updated_at`, which `RETURNING` sees. A spent token matches no row, so no
    /// unique check runs and a stale rename is `Stale`, not `Constraint` (blueprint P-7). A miss
    /// reads the row once (`cas_miss`): present is `Stale`, absent is `NotFound`.
    ///
    /// The insert keeps the caller's stamps at the column's resolution, microseconds; `Applied`
    /// carries them as stored, which is the token the next edit passes.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for `Some(_)` on an id no row has; [`StoreError::Constraint`]
    /// when another id holds the name (`23505` on `agent_name_key`).
    pub(super) async fn upsert_agent_impl(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Agent>> {
        let landed = match expected {
            None => sqlx::query_as!(
                Agent,
                r#"
                INSERT INTO agent (id, name, transport, launch, models, default_model, billing,
                                   enabled, settings, created_at, updated_at)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                ON CONFLICT (id) DO NOTHING
                RETURNING id            AS "id: AgentId",
                          name,
                          transport     AS "transport: htui_core::model::Transport",
                          launch,
                          models,
                          default_model,
                          billing       AS "billing: htui_core::model::Billing",
                          enabled,
                          settings,
                          created_at,
                          updated_at
                "#,
                agent.id.as_uuid(),
                agent.name,
                agent.transport.as_str(),
                &agent.launch,
                &agent.models[..],
                agent.default_model.as_deref(),
                agent.billing.as_str(),
                agent.enabled,
                &agent.settings,
                agent.created_at,
                agent.updated_at,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            Some(token) => sqlx::query_as!(
                Agent,
                r#"
                UPDATE agent
                   SET name          = $2,
                       transport     = $3,
                       launch        = $4,
                       models        = $5,
                       default_model = $6,
                       billing       = $7,
                       enabled       = $8,
                       settings      = $9
                 WHERE id = $1 AND updated_at = $10
                RETURNING id            AS "id: AgentId",
                          name,
                          transport     AS "transport: htui_core::model::Transport",
                          launch,
                          models,
                          default_model,
                          billing       AS "billing: htui_core::model::Billing",
                          enabled,
                          settings,
                          created_at,
                          updated_at
                "#,
                agent.id.as_uuid(),
                agent.name,
                agent.transport.as_str(),
                &agent.launch,
                &agent.models[..],
                agent.default_model.as_deref(),
                agent.billing.as_str(),
                agent.enabled,
                &agent.settings,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match landed {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.stored_agent(agent.id).await?, "agent", agent.id),
        }
    }

    /// Inserts or updates one `agent_box` row on its composite primary key (`docs/ANA-4.md` §4.1,
    /// ANA-9 §5.7).
    ///
    /// `quota` and `quota_at` are in **neither** list (MOD-2 plan D74): not in the `INSERT`
    /// column list, so a fresh row gets the column default `NULL` - the honest value, since a row
    /// nobody has latched has no observed allowance and a probe handshake reports none (§7) - and
    /// not in the `DO UPDATE SET` list, so an upsert of an existing row cannot touch them.
    /// [`WriteStore::set_agent_box_quota`] is their only writer.
    ///
    /// A `row` carrying either field is therefore accepted and ignored, which is the one sharp
    /// edge this design keeps: it is not an error and it is not a write. That is deliberate.
    /// Before D74 the probe read the row at chat start and handed both columns back to this
    /// statement seconds later, discarding every latch that had landed in between - a lost update
    /// by construction. `COALESCE(EXCLUDED.quota, agent_box.quota)` was considered and rejected:
    /// it would still let an upsert *set* the column, and would make clearing it impossible.
    ///
    /// Since MOD-23 (plan D242) the conflict arm writes `enabled = EXCLUDED.enabled AND NOT
    /// agent_box.user_off`: a row the human switched off on this box stays off whatever the probe
    /// proposes, while every other column the probe owns is still written. The insert is
    /// unchanged, since a fresh row takes `user_off`'s default `false`.
    /// [`WriteStore::set_agent_box_enabled`] is the only writer of `user_off`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the agent or the box does not exist (`23503`).
    pub(super) async fn upsert_agent_box_impl(&self, row: &AgentBox) -> Result<()> {
        Self::upsert_agent_box_on(&mut *self.pool.acquire().await.map_err(map_sqlx)?, row).await
    }

    /// [`PgStore::upsert_agent_box_impl`]'s statement on `conn`, so a caller's transaction can
    /// carry it (MOD-47 M3 D5: an enrolled worker's probe report writes its agent rows beside the
    /// box probe).
    pub(in crate::pg) async fn upsert_agent_box_on(
        conn: &mut PgConnection,
        row: &AgentBox,
    ) -> Result<()> {
        sqlx::query!(
            "INSERT INTO agent_box (agent_id, box_id, enabled, version, path, probed_at, \
                                    updated_at, probe) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (agent_id, box_id) DO UPDATE SET \
                 enabled   = EXCLUDED.enabled AND NOT agent_box.user_off, \
                 version   = EXCLUDED.version, \
                 path      = EXCLUDED.path, \
                 probed_at = EXCLUDED.probed_at, \
                 probe     = EXCLUDED.probe",
            row.agent_id.as_uuid(),
            row.box_id.as_uuid(),
            row.enabled,
            row.version.as_deref(),
            row.path.as_deref(),
            row.probed_at,
            row.updated_at,
            row.probe.as_ref(),
        )
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// The two-column quota latch of `docs/ANA-4.md` §7 (MOD-2 plan D67), keyed on the composite
    /// primary key, newest `quota_at` winning (MOD-40 plan D4).
    ///
    /// Two columns and no more: `probe` and the four discovery columns belong to the probe, which
    /// may be re-running beside this write. `updated_at` is the migration's `BEFORE UPDATE`
    /// trigger's - `agent_box` is in the `0001_init.sql:577` loop, and "no write path may set
    /// `updated_at` by hand" is that loop's own rule.
    ///
    /// One statement answers both facts the trait tells apart (MOD-40 blueprint B11): `written`
    /// from the guarded `UPDATE`, and `present` from the same statement's snapshot, so "absent"
    /// and "a newer quota is stored" can never be confused by a row that appears between two
    /// reads. Under `READ COMMITTED` the `UPDATE` re-checks its `WHERE` on the newest version of
    /// a row a concurrent latch just committed, so of two racing latches the older one loses.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when no `agent_box` row has that key.
    pub(super) async fn set_agent_box_quota_impl(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool> {
        let verdict = sqlx::query!(
            r#"
            WITH latched AS (
                UPDATE agent_box
                   SET quota = $3, quota_at = $4
                 WHERE agent_id = $1 AND box_id = $2
                   AND (quota_at IS NULL OR quota_at <= $4)
                RETURNING 1
            )
            SELECT EXISTS (SELECT 1 FROM latched) AS "written!",
                   EXISTS (SELECT 1 FROM agent_box
                            WHERE agent_id = $1 AND box_id = $2) AS "present!"
            "#,
            agent_id.as_uuid(),
            box_id.as_uuid(),
            &quota,
            quota_at,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if !verdict.present {
            return Err(StoreError::NotFound {
                entity: "agent_box",
                id: format!("{agent_id}/{box_id}"),
            });
        }
        Ok(verdict.written)
    }

    /// The per-box switch (MOD-23 D242, blueprint D249): one statement, keyed on the composite
    /// primary key. `user_off` and `enabled` and nothing else; `updated_at` is the `BEFORE UPDATE`
    /// trigger's on the conflict arm and the column default on the insert.
    ///
    /// Switching on re-derives `enabled` from the stored probe. The `COALESCE` is load-bearing: a
    /// probe document without `status` makes `->>'status'` `NULL`, and `true AND NULL` would
    /// violate `enabled NOT NULL` (blueprint F-1).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the agent or the box does not exist (`23503`).
    pub(super) async fn set_agent_box_enabled_impl(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> Result<()> {
        sqlx::query!(
            "INSERT INTO agent_box (agent_id, box_id, enabled, user_off) \
             VALUES ($1, $2, $3, NOT $3) \
             ON CONFLICT (agent_id, box_id) DO UPDATE SET \
                 user_off = NOT $3, \
                 enabled  = $3 AND (agent_box.probe IS NULL \
                                    OR COALESCE(agent_box.probe->>'status' = 'ready', false))",
            agent_id.as_uuid(),
            box_id.as_uuid(),
            enabled,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// One box probe in one transaction (MOD-7 D10): the nine probe columns of the row, then the
    /// whole `box_tool` set deleted and re-inserted.
    ///
    /// The `UPDATE` names no column a person or registration owns, and not `updated_at`: the
    /// `BEFORE UPDATE` trigger moves it. A tool name listed twice is the `box_tool` primary key's
    /// `23505` and a malformed digest is `0005`'s `CHECK` (`23514`); [`map_sqlx`] makes both a
    /// [`StoreError::Constraint`], and the dropped transaction rolls the row back with them.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] with `entity: "box"` when no row has `probe.box_id`;
    /// [`StoreError::Constraint`] as above.
    pub(super) async fn record_box_probe_impl(&self, probe: &BoxProbe) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        write_box_probe(&mut tx, probe).await?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// Every box of this user, by id, each with its `box_tool` rows in name byte order
    /// (`COLLATE "C"`, the order `MemStore` sorts by) and `probe_spec_digest` (MOD-7 D10, D18).
    ///
    /// Two reads rather than a `query_as!(BoxRow, ..)`: the digest is not a [`BoxRow`] field, so
    /// the rows are mapped by hand.
    ///
    /// Both reads share one snapshot: they run in one `begin_repeatable_read` transaction, so a
    /// box inserted or a probe committed between them cannot hand back a box whose tools are
    /// missing or a tool list from after the box row was read. Read-only, so no `40001` can arise
    /// and nothing is retried.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn boxes_impl(&self) -> Result<Vec<BoxRecord>> {
        let mut tx = begin_repeatable_read(&self.pool).await?;
        let rows = sqlx::query!(
            r#"
            SELECT id AS "id: BoxId", user_id AS "user_id: htui_core::model::UserId", hostname,
                   os_family AS "os_family: htui_core::model::OsFamily", os_version, arch, cpu,
                   ram_mb, gpu_present, gpu_vendor, htui_version, probed_tags, declared_tags,
                   quirks, settings, registered_at, last_seen_at, last_probed_at, updated_at,
                   edit_version, probe_spec_digest, kind AS "kind: htui_core::model::BoxKind",
                   parent_box_id AS "parent_box_id: BoxId"
              FROM box WHERE user_id = $1 ORDER BY id
            "#,
            self.this_user().as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let ids: Vec<Uuid> = rows.iter().map(|row| row.id.as_uuid()).collect();
        let tools = sqlx::query!(
            r#"
            SELECT box_id AS "box_id: BoxId", name, version, path, probed_at
              FROM box_tool WHERE box_id = ANY($1) ORDER BY box_id, name COLLATE "C"
            "#,
            &ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        let mut tools = tools
            .into_iter()
            .map(|tool| BoxTool {
                box_id: tool.box_id,
                name: tool.name,
                version: tool.version,
                path: tool.path,
                probed_at: tool.probed_at,
            })
            .peekable();

        Ok(rows
            .into_iter()
            .map(|row| {
                let mut own = Vec::new();
                while let Some(tool) = tools.next_if(|tool| tool.box_id == row.id) {
                    own.push(tool);
                }
                BoxRecord {
                    row: BoxRow {
                        id: row.id,
                        user_id: row.user_id,
                        hostname: row.hostname,
                        os_family: row.os_family,
                        os_version: row.os_version,
                        arch: row.arch,
                        cpu: row.cpu,
                        ram_mb: row.ram_mb,
                        gpu_present: row.gpu_present,
                        gpu_vendor: row.gpu_vendor,
                        htui_version: row.htui_version,
                        probed_tags: row.probed_tags,
                        declared_tags: row.declared_tags,
                        quirks: row.quirks,
                        settings: row.settings,
                        registered_at: row.registered_at,
                        last_seen_at: row.last_seen_at,
                        last_probed_at: row.last_probed_at,
                        updated_at: row.updated_at,
                        edit_version: row.edit_version,
                        kind: row.kind,
                        parent_box_id: row.parent_box_id,
                    },
                    tools: own,
                    probe_spec_digest: row.probe_spec_digest,
                }
            })
            .collect())
    }

    /// The `run` / `run_step` pair of a free-standing chat, in one transaction, both
    /// `ON CONFLICT (id) DO NOTHING` (plan D4).
    ///
    /// The pair is `kind 'chat'`, `mode 'manual'`, `item_id NULL`, the spec's `phase_name`
    /// (`'chat'`, or `'edit_help'` for a help turn, MOD-55 plan P5), `position 0`, `attempt 1`,
    /// `fanout_index 0`, `executing_box_id` = the target box, both rows
    /// `running` with `finished_at` NULL (which [`WriteStore::finish_chat_run`] closes), `agent_id`
    /// and `model` from the spec, and every stamp `chat.started_at`. The ids are minted
    /// client-side, so a start retried after an answer that never arrived lands on the pair the
    /// first attempt wrote rather than colliding (ANA-9 §4.3). Nothing else inserts the pair: the
    /// offline buffer that once uploaded the same chat is gone (MOD-25, MOD-40), and a step write
    /// the store refuses is re-offered by the recorder itself.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the project, box, user or agent does not exist (`23503`).
    pub(super) async fn start_chat_run_impl(&self, chat: &ChatRunSpec) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query!(
            "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                              executing_box_id, started_by, queued_at, started_at, finished_at) \
             VALUES ($1, $2, NULL, 'chat', 'manual', 'running', $3, $3, $4, $5, $5, NULL) \
             ON CONFLICT (id) DO NOTHING",
            chat.run_id.as_uuid(),
            chat.project_id.as_uuid(),
            chat.target_box_id.as_uuid(),
            chat.started_by.as_uuid(),
            chat.started_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name, \
                                   agent_id, model, status, started_at, finished_at) \
             VALUES ($1, $2, 0, 1, 0, $3, $4, $5, 'running', $6, NULL) \
             ON CONFLICT (id) DO NOTHING",
            chat.step_id.as_uuid(),
            chat.run_id.as_uuid(),
            chat.phase_name.as_str(),
            chat.agent_id.map(AgentId::as_uuid),
            chat.model.as_deref(),
            chat.started_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// A coordinator turn's `run` / `run_step` pair (MOD-136 S4), in one transaction.
    ///
    /// A relayed spec is refused first, before any read ([`relayed_turn_needs_a_lease`]): a relay
    /// is started under its host's lease, by `start_coordinator_turn`.
    ///
    /// The project's `owner_workspace_id` and slug are read first (no row: the `run.project_id`
    /// reference sentence `start_chat_run` answers with) and the owner is checked against them (S3).
    /// Then one read finds whether the box, the user and the agent exist, and the first that does
    /// not is refused in `MemStore`'s words and order, before anything is inserted: a start that
    /// finds the owner's live turn or is a replay inserts nothing, so the foreign keys would never
    /// see its ids (the `23503` stays the backstop for one deleted after that read).
    /// The run is inserted `ON CONFLICT DO NOTHING RETURNING id`, without a conflict target, so the
    /// one statement covers its primary key and `uq_run_coordinator_live`: `kind 'coordinator'`,
    /// `mode 'manual'`, `status 'running'`, `item_id NULL`, `workspace_id` and `project_id` the owner's,
    /// `executing_box_id` = the target box, no lease. With a row back the step follows (position 0,
    /// attempt 1, fanout 0, [`COORDINATOR_PHASE`], the spec's agent and model, `running`) and the
    /// answer is [`CoordinatorStart::Started`]. Without one the same `run_id` already stored is a
    /// replay (the step is inserted `ON CONFLICT (id) DO NOTHING`, so a pair half-written by an
    /// earlier attempt is completed) and answers `Started`; any other conflict is the owner's live
    /// turn, read with its position-0 step and answered as [`CoordinatorStart::Live`]. A live turn
    /// that finished between the two statements leaves nothing to answer with, so the insert is
    /// tried once more (a statement of a `READ COMMITTED` transaction sees what has committed since).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for an owner that is wrong (S3) or a project, box, user or agent
    /// that does not exist (read up front, or `23503` for one deleted since); [`StoreError::Backend`]
    /// if the owner's turns keep ending
    /// under the insert.
    pub(super) async fn start_coordinator_run_impl(
        &self,
        spec: &CoordinatorRunSpec,
    ) -> Result<CoordinatorStart> {
        if spec.relayed_from.is_some() {
            return Err(StoreError::Constraint(relayed_turn_needs_a_lease()));
        }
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

        for _attempt in 0..2 {
            let inserted = sqlx::query!(
                r#"INSERT INTO run (id, project_id, workspace_id, item_id, kind, mode, status,
                                    target_box_id, executing_box_id, started_by, queued_at,
                                    started_at, finished_at)
                   VALUES ($1, $2, $3, NULL, 'coordinator', 'manual', 'running', $4, $4, $5, $6, $6, NULL)
                   ON CONFLICT DO NOTHING
                   RETURNING id AS "id!: RunId""#,
                spec.run_id.as_uuid(),
                project.as_uuid(),
                spec.owner.workspace().map(WorkspaceId::as_uuid),
                spec.target_box_id.as_uuid(),
                spec.started_by.as_uuid(),
                spec.started_at,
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
                return Ok(CoordinatorStart::Started);
            }

            let live = sqlx::query!(
                r#"SELECT r.id AS "run!: RunId", s.id AS "step!: StepId"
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
                return Ok(CoordinatorStart::Live {
                    run: live.run,
                    step: live.step,
                });
            }
        }
        Err(StoreError::Backend(format!(
            "the coordinator turns of project {project} keep ending while a new one starts"
        )))
    }

    /// Closes both rows of a chat run in one transaction (plan D4, assumption A1).
    ///
    /// Without it `active_runs` would count a finished chat forever. The step takes the status of
    /// the same name; the three values `RunStatus` and `StepStatus` share are the only ones
    /// accepted, so a live status is refused before either row is touched rather than leaving the
    /// pair half-closed.
    ///
    /// MOD-77 plan D5: the step is locked `FOR NO KEY UPDATE` before the run is updated. A chat's
    /// `set_step_usage` locks the step and then the run; closing the run first and the step second
    /// would close a cycle against it (`40P01`,
    /// `pg_criteria.rs::finish_chat_run_takes_the_step_first`). Errors keep their order: the run's
    /// `NotFound` before the step's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a non-terminal `status`; [`StoreError::NotFound`] when the
    /// run or the step does not exist.
    pub(super) async fn finish_chat_run_impl(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> Result<()> {
        let step_status = chat_step_status(status)
            .ok_or_else(|| StoreError::Constraint(not_a_terminal_status(status)))?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        // MOD-77 plan D5: the step first, so this close and a usage write on the same chat lock in
        // one order. Absence is remembered, not answered yet: an unknown run is `NotFound { run }`
        // before an unknown step (conformance `start_chat_run_mints_chat_rows`).
        let step_found = sqlx::query_scalar!(
            "SELECT 1 FROM run_step WHERE id = $1 FOR NO KEY UPDATE",
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .is_some();

        let closed_run = sqlx::query!(
            "UPDATE run SET status = $2, finished_at = $3 WHERE id = $1",
            run.as_uuid(),
            status.as_str(),
            finished_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if closed_run == 0 {
            return Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            });
        }
        if !step_found {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        }

        let closed_step = sqlx::query!(
            "UPDATE run_step SET status = $2, finished_at = $3 WHERE id = $1",
            step.as_uuid(),
            step_status.as_str(),
            finished_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        // Unreachable under the up-front step lock (a held row cannot be deleted); kept as a
        // defensive check.
        if closed_step == 0 {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// `run_step.prompt_digest` and `run_step.trim_record`, both, unconditionally
    /// (`docs/ANA-5.md` §4.4): the pre-flight audit of `R-PRM-3`, written at stage 3 before a
    /// session starts.
    ///
    /// No `COALESCE` here, unlike [`set_step_usage`](PgStore::set_step_usage) above: that one's
    /// digest is optional because the chat path writes usage many times and a digest once, while a
    /// caller of this one has just assembled a prompt and always has both values. A re-run of the
    /// same step assembles a new prompt, so overwriting is the behaviour, not a side effect.
    ///
    /// `updated_at` is not in the `SET` list: the migration's `BEFORE UPDATE` trigger owns it.
    ///
    /// Written only while the step's run carries `fence`'s lease: `set_step_usage`'s locking CTE,
    /// verbatim (MOD-41 plan D1, MOD-77 plan D2), the step and then its run.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the step does not exist and [`StoreError::Fenced`] when it
    /// does and its run does not carry `fence`'s lease, told apart by `step_exists`' follow-up
    /// read on a miss.
    pub(super) async fn set_step_prompt_impl(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()> {
        let updated = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 \
                    AND r.lease_owner IS NOT DISTINCT FROM $4 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step SET prompt_digest = $2, trim_record = $3 \
               FROM locked \
              WHERE run_step.id = locked.id",
            step.as_uuid(),
            digest,
            trim,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if updated == 1 {
            return Ok(());
        }
        // Boxed as `set_step_usage`'s miss is: a debug build's worker stack.
        Err(Box::pin(fenced_or_missing(&self.pool, step)).await)
    }

    /// One `agent` row by id, for [`WriteStore::upsert_agent`]'s miss (MOD-40 blueprint B12).
    ///
    /// `agents()` is the registry joined to this box and answers every row; the compare-and-set
    /// needs exactly the one it missed, as stored now.
    pub(super) async fn stored_agent(&self, id: AgentId) -> Result<Option<Agent>> {
        sqlx::query_as!(
            Agent,
            r#"
            SELECT id            AS "id: AgentId",
                   name,
                   transport     AS "transport: htui_core::model::Transport",
                   launch,
                   models,
                   default_model,
                   billing       AS "billing: htui_core::model::Billing",
                   enabled,
                   settings,
                   created_at,
                   updated_at
              FROM agent
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One `item_revision` row: the ancestor a [`UpdateOutcome::Diverged`] answer is rendered
    /// against (ANA-9 §4.2).
    ///
    /// Private because §6.1 exposes revisions only through the divergence answer; MOD-11's history
    /// view will promote it.
    pub(super) async fn revision(&self, id: ItemId, version: i32) -> Result<ItemRevision> {
        sqlx::query_as!(
            ItemRevision,
            r#"
            SELECT item_id   AS "item_id: ItemId",
                   version,
                   title,
                   body,
                   required_tags,
                   author_id AS "author_id: htui_core::model::UserId",
                   box_id    AS "box_id: htui_core::model::BoxId",
                   reason,
                   created_at
              FROM item_revision WHERE item_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            version,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item_revision",
            id: format!("{id}@{version}"),
        })
    }
}

/// MOD-112 M5 D6: `mint_item`'s statement on `conn`, so an acceptance mints in its own
/// transaction with the same SQL (byte-identical, so its `.sqlx` entry is shared). `None` is the
/// zero-row answer, the guard of the `INSERT … SELECT` firing: [`PgStore::mint_refusal`] says
/// which.
pub(in crate::pg) async fn mint_on(conn: &mut PgConnection, new: &NewItem) -> Result<Option<Item>> {
    sqlx::query_as!(
        Item,
        r#"
            WITH c AS (
                INSERT INTO item_key_counter (project_id, prefix, last_value)
                SELECT $2, k.prefix, 1 FROM item_kind k WHERE k.id = $3 AND k.project_id = $2
                   AND ($12::uuid IS NULL OR EXISTS (
                           SELECT 1 FROM target t WHERE t.id = $12 AND t.retired_at IS NULL
                            FOR SHARE))
                ON CONFLICT (project_id, prefix)
                DO UPDATE SET last_value = item_key_counter.last_value + 1
                RETURNING prefix, last_value
            ), i AS (
                INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, body,
                                  priority, required_tags, touched_paths, step_graph_id, created_by,
                                  target_id)
                SELECT $1, $2, $3, c.prefix, c.last_value, $4, $5, $6, $7, $8, $9, $10, $12 FROM c
                RETURNING id, project_id, kind_id, key_prefix, key_number, key, title, body, status,
                          priority, required_tags, touched_paths, step_graph_id, target_id,
                          version, created_by, created_at, updated_at, closed_at, resolution
            ), r AS (
                INSERT INTO item_revision (item_id, version, title, body, required_tags,
                                           author_id, box_id, reason)
                SELECT id, version, title, body, required_tags, $10, $11, 'created' FROM i
                RETURNING item_id
            )
            SELECT i.id            AS "id!: ItemId",
                   i.project_id    AS "project_id!: htui_core::model::ProjectId",
                   i.kind_id       AS "kind_id!: htui_core::model::ItemKindId",
                   i.key_prefix    AS "key_prefix!",
                   i.key_number    AS "key_number!",
                   i.key           AS "key!",
                   i.title         AS "title!",
                   i.body          AS "body!",
                   i.status        AS "status!: Status",
                   i.priority      AS "priority!",
                   i.required_tags AS "required_tags!",
                   i.touched_paths AS "touched_paths!",
                   i.step_graph_id AS "step_graph_id?: htui_core::model::StepGraphId",
                   i.target_id     AS "target_id?: htui_core::model::TargetId",
                   i.version       AS "version!",
                   i.created_by    AS "created_by!: htui_core::model::UserId",
                   i.created_at    AS "created_at!",
                   i.updated_at    AS "updated_at!",
                   i.closed_at     AS "closed_at?",
                   i.resolution    AS "resolution?: htui_core::model::Resolution"
              FROM i, r
            "#,
        new.id.as_uuid(),
        new.project_id.as_uuid(),
        new.kind_id.as_uuid(),
        &new.title,
        &new.body,
        new.priority,
        &new.required_tags[..],
        &new.touched_paths[..],
        new.step_graph_id.map(|id| id.as_uuid()),
        new.created_by.as_uuid(),
        new.box_id.map(|id| id.as_uuid()),
        new.target_id.map(|id| id.as_uuid()),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)
}

impl PgStore {
    /// MOD-112 M5 D6: why [`mint_on`] minted nothing, read after the fact in `MemStore`'s order:
    /// the kind, then the target; a backend fault when both read clean.
    pub(in crate::pg) async fn mint_refusal(&self, new: &NewItem) -> StoreError {
        let kind_held = match self.item_kind(new.kind_id).await {
            Ok(kind) => kind.is_some_and(|kind| kind.project_id == new.project_id),
            Err(err) => return err,
        };
        if !kind_held {
            return StoreError::Constraint(kind_not_in_project(new.kind_id, new.project_id));
        }
        if let Some(target) = new.target_id {
            match self.item_target_refusal(target).await {
                Ok(Some(refusal)) => return StoreError::Constraint(refusal),
                Ok(None) => {}
                Err(err) => return err,
            }
        }
        // The kind and the target both read clean, so no guard of the `INSERT … SELECT` explains
        // the zero rows: a backend fault, not a rule.
        StoreError::Backend(format!(
            "item `{}` refused a mint whose kind and target read clean: no rule of §4.2 can \
             produce this",
            new.id
        ))
    }
}

/// MOD-130 M1 D11 (blueprint B3): the item writers' target refusal, read after their guard fired.
impl PgStore {
    /// Why `item.target_id = target` is refused: [`references_no_row`] when no row has that id,
    /// [`target_retired`] when the row is retired, and `None` when the row is live.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub(super) async fn item_target_refusal(&self, target: TargetId) -> Result<Option<String>> {
        match self.target(target).await {
            Ok(row) => Ok(row.retired_at.map(|_| target_retired(&row.name))),
            Err(StoreError::NotFound { .. }) => {
                Ok(Some(references_no_row("item.target_id", target, "target")))
            }
            Err(other) => Err(other),
        }
    }
}
