//! Step documents and notes, links, and the command queue with its logs: `impl WriteStore for
//! PgStore` bodies and the link helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    // ---- MOD-11 (D13) ----

    /// D13: [`write_document`](WriteStore::write_document) for the step's own item, one
    /// transaction: `step_scope` (the step and its run, `FOR SHARE OF s, r`), the own-item
    /// check, then the item `FOR UPDATE` and `insert_document` — `park_step`'s step → run → item
    /// order, so the two never deadlock
    /// (`pg_criteria.rs::a_step_document_racing_a_park_never_deadlocks`).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::write_step_document`].
    pub(super) async fn write_step_document_impl(
        &self,
        fence: StepFence,
        new: NewDocument,
    ) -> Result<Document> {
        let Some(step) = new.produced_by_step_id else {
            return Err(StoreError::Constraint(document_needs_a_step()));
        };
        if let Some(refusal) = step_document_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        if scope.item != Some(new.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                new.item_id,
            )));
        }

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

    /// D13: [`add_note`](WriteStore::add_note)'s insert after `step_scope` and the own-item
    /// check, one transaction. No explicit item lock: the foreign key's `FOR KEY SHARE` on `item`
    /// comes after the run, which keeps the order.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::add_step_note`].
    pub(super) async fn add_step_note_impl(&self, fence: StepFence, note: NewNote) -> Result<Note> {
        let Some(step) = note.via_step_id else {
            return Err(StoreError::Constraint(note_needs_a_step()));
        };
        if let Some(refusal) = step_note_refusal(&note) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        if scope.item != Some(note.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                note.item_id,
            )));
        }

        let row = sqlx::query_as!(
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
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// D13, B-6: the upsert, one transaction after `step_scope`, the own-item check and `to`'s
    /// reach (MOD-147 D3: the step's project, its workspaces' scope rows and members), then the
    /// MOD-150 link rules (D4, under D3's advisory locks: one database-wide key for `parent`, one
    /// key per proposing item for `duplicates`, review R1). A live row keeps its
    /// proposer; a tombstone revives with the step as proposer.
    /// `updated_at` is the `BEFORE UPDATE` trigger's.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::propose_link`].
    pub(super) async fn propose_link_impl(
        &self,
        fence: StepFence,
        link: ProposeLink,
    ) -> Result<ItemLink> {
        if link.from == link.to {
            return Err(StoreError::Constraint(self_link(link.from)));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        // MOD-147 D3: `to` is reachable from the step's project. The shared link queries are
        // boxed here and in `close_out`: inline they grow both futures, and with them every
        // conformance case's poll on the 2 MiB debug test stack (MOD-137).
        if !Box::pin(link_reaches(&mut tx, link.to, scope.project)).await? {
            return Err(StoreError::Constraint(link_outside_reach(link.to)));
        }
        // MOD-150 D3: parent writes are serialised database-wide (one key: parent writes are rare
        // and cycles cross projects), so the walks below see every committed parent link.
        // `duplicates` writes are serialised per proposing item (review R1): the upsert's
        // `ON CONFLICT` absorbs only a primary-key conflict, so without the lock a concurrent
        // identical first-time proposal trips uq_item_link_one_canonical (23505) instead of
        // upserting. Under READ COMMITTED each statement after the lock reads a fresh snapshot.
        // This is `claim_command`'s statement text verbatim, so it reuses that query's `.sqlx`
        // entry; the key is built here.
        let lock_key = match link.kind {
            LinkKind::Parent => Some("item_link:parent".to_owned()),
            LinkKind::Duplicates => Some(format!("item_link:duplicates:{}", link.from)),
            _ => None,
        };
        if let Some(lock_key) = lock_key {
            Box::pin(advisory_xact_lock(&mut tx, lock_key)).await?;
        }
        // MOD-150 D4: one live parent, one live canonical. A live row with the same `to` is the
        // upsert below; a tombstone's revival is checked like an insert. uq_item_link_one_parent
        // and uq_item_link_one_canonical back both checks (D5).
        if matches!(link.kind, LinkKind::Parent | LinkKind::Duplicates) {
            let current = Box::pin(live_other_link(&mut tx, link.from, link.kind, link.to)).await?;
            if let Some(current) = current {
                return Err(StoreError::Constraint(if link.kind == LinkKind::Parent {
                    second_parent(link.from, current)
                } else {
                    second_canonical(link.from, current)
                }));
            }
        }
        if link.kind == LinkKind::Parent {
            // Each walk stops at MAX_PARENT_DEPTH + 1 levels, as MemStore's does: the guard ends a
            // cycle another writer left behind, and both stores report the same depth.
            let levels = i32::from(MAX_PARENT_DEPTH) + 1;
            // `to` and its ancestors (level 1 is `to`); `cycle` when `from` is among them.
            let above = sqlx::query!(
                r#"
                WITH RECURSIVE up(item_id, n) AS (
                        SELECT $1::uuid, 1
                    UNION ALL
                        SELECT l.to_item_id, up.n + 1
                          FROM up
                          JOIN item_link l ON l.from_item_id = up.item_id
                         WHERE l.kind = 'parent' AND l.deleted_at IS NULL AND up.n < $3
                )
                SELECT COALESCE(bool_or(item_id = $2), FALSE) AS "cycle!",
                       MAX(n)                                AS "levels!"
                  FROM up
                "#,
                link.to.as_uuid(),
                link.from.as_uuid(),
                levels,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if above.cycle {
                return Err(StoreError::Constraint(parent_cycle(link.from, link.to)));
            }
            // The height of `from`'s subtree (level 1 is `from`): live parent links pointing at it.
            let below = sqlx::query_scalar!(
                r#"
                WITH RECURSIVE down(item_id, n) AS (
                        SELECT $1::uuid, 1
                    UNION ALL
                        SELECT l.from_item_id, down.n + 1
                          FROM down
                          JOIN item_link l ON l.to_item_id = down.item_id
                         WHERE l.kind = 'parent' AND l.deleted_at IS NULL AND down.n < $2
                )
                SELECT MAX(n) AS "levels!" FROM down
                "#,
                link.from.as_uuid(),
                levels,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let depth = usize::try_from(above.levels + below).unwrap_or(usize::MAX);
            if depth > usize::from(MAX_PARENT_DEPTH) {
                return Err(StoreError::Constraint(parent_too_deep(depth)));
            }
        }

        let row = Box::pin(upsert_link(
            &mut tx,
            link.from,
            link.to,
            link.kind,
            Some(link.step),
        ))
        .await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// D13, B-5: tombstones the live link when a step of `link.step`'s run proposed it, one
    /// transaction after `step_scope` and the own-item check; a miss is told apart by one
    /// re-read of the live row.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::withdraw_link`].
    pub(super) async fn withdraw_link_impl(
        &self,
        fence: StepFence,
        link: WithdrawLink,
    ) -> Result<ItemLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }

        let row = sqlx::query_as!(
            ItemLink,
            r#"
            UPDATE item_link SET deleted_at = clock_timestamp()
             WHERE from_item_id = $1 AND to_item_id = $2 AND kind = $3 AND deleted_at IS NULL
               AND proposed_by_step_id IN (SELECT id FROM run_step WHERE run_id = $4)
            RETURNING from_item_id        AS "from_item_id: ItemId",
                      to_item_id          AS "to_item_id: ItemId",
                      kind                AS "kind: LinkKind",
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
            link.from.as_uuid(),
            link.to.as_uuid(),
            link.kind.as_str(),
            scope.run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(row) = row else {
            let live = sqlx::query_scalar!(
                "SELECT 1 FROM item_link \
                  WHERE from_item_id = $1 AND to_item_id = $2 AND kind = $3 AND deleted_at IS NULL",
                link.from.as_uuid(),
                link.to.as_uuid(),
                link.kind.as_str(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let key = link_key(link.from, link.to, link.kind);
            return Err(if live.is_some() {
                StoreError::Constraint(link_not_proposed_by_run(&key))
            } else {
                StoreError::NotFound {
                    entity: "item_link",
                    id: key,
                }
            });
        };

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-150 M3 D4: one transaction: `step_scope`, the own item, then
    /// `propose_document_link_in` (the owner and its reach, the kind and version, the item's
    /// advisory lock, the pin check, the upsert on `uq_item_artifact_link`).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::propose_document_link`].
    pub(super) async fn propose_document_link_impl(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let written = Box::pin(propose_document_link_in(&mut tx, &scope, &link)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// MOD-150 M3 D4: one transaction: `step_scope`, the own item, then
    /// `withdraw_document_link_in` (the owner, the item's advisory lock, the live link, its
    /// proposer, the tombstone).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::withdraw_document_link`].
    pub(super) async fn withdraw_document_link_impl(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let withdrawn = Box::pin(withdraw_document_link_in(&mut tx, &scope, &link)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(withdrawn)
    }

    /// B-4: the item of `project` keyed `key`, on the pool. A key holding a NUL is `None` before
    /// the query, which Postgres would fail on the parameter (`22021`). MOD-147 D2: a qualified
    /// `slug:KEY` (split at the last `:`) is looked up by slug instead, `@workspace` naming the
    /// workspace's scope row; an unknown slug or an empty half is `None`.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn item_by_key_impl(
        &self,
        project: ProjectId,
        key: &str,
    ) -> Result<Option<ItemId>> {
        if key.contains('\0') {
            return Ok(None);
        }
        // MOD-147 D2: a qualified `slug:KEY` names its project by slug, and `project` is ignored.
        match split_qualified(key) {
            (None, key) => sqlx::query_scalar!(
                r#"SELECT id AS "id: ItemId" FROM item WHERE project_id = $1 AND key = $2"#,
                project.as_uuid(),
                key,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx),
            (Some(slug), key) => sqlx::query_scalar!(
                r#"
                SELECT i.id AS "id: ItemId"
                  FROM item i JOIN project p ON p.id = i.project_id
                 WHERE p.slug = $1 AND i.key = $2
                "#,
                slug,
                key,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx),
        }
    }

    /// MOD-78 D1: one plain read on the pool. There is no `FOR SHARE`: the answer is a snapshot
    /// either way, and a lock would queue behind `claim_run`'s and the fenced writes' row locks.
    /// The predicate is the fenced writes' `IS NOT DISTINCT FROM`.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "run" }` when no row matches; the backend's own failures.
    pub(super) async fn lease_holds_impl(&self, run: RunId, fence: StepFence) -> Result<bool> {
        sqlx::query_scalar!(
            r#"SELECT lease_owner IS NOT DISTINCT FROM $2 AS "holds!" FROM run WHERE id = $1"#,
            run.as_uuid(),
            fence.owner(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })
    }

    /// D14, B-16: the shape refusal, then [`WriteStore::record_command_run`]'s check and insert
    /// with the heartbeat stamped `clock_timestamp()` in the same statement (R-3: a waiter that
    /// dies before its first claim is reaped like one that dies later). Like
    /// `record_command_run`, it takes no lock on `run` or `run_step` beyond the foreign key's
    /// `FOR KEY SHARE`, so no `park_step` cycle (T1's 40P01).
    ///
    /// # Errors
    ///
    /// `Constraint(command_not_queued())`, then `record_command_run`'s.
    pub(super) async fn enqueue_command_impl(&self, new: NewCommandRun) -> Result<CommandRun> {
        if new.status != CommandRunStatus::Queued
            || new.started_at.is_some()
            || new.finished_at.is_some()
            || new.exit_code.is_some()
            || new.output.is_some()
        {
            return Err(StoreError::Constraint(command_not_queued()));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_exists(&mut tx, new.run_step_id).await?;
        sqlx::query!(
            "INSERT INTO command_run (id, run_step_id, box_id, class, command, cwd, status, \
             queued_at, heartbeat_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, clock_timestamp())",
            new.id.as_uuid(),
            new.run_step_id.as_uuid(),
            new.box_id.as_uuid(),
            new.class,
            new.command,
            new.cwd,
            new.status.as_str(),
            new.queued_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CommandRun::from(new))
    }

    /// D14 (blueprint §2.4): one transaction. The row `FOR UPDATE` decides `NotFound` and the
    /// not-`queued` refusal, and is beaten (R-3: its waiter is alive); then
    /// `pg_advisory_xact_lock` on the `(box, class)` pair, so two claimants of one pair count and
    /// admit one at a time across processes; then the pair's stale `running` rows are failed
    /// (OQ-3) and its stale `queued` rows cancelled (R-3), and the row is admitted when fewer
    /// than `limit` run and it is the oldest `queued`. A claim locks no `run` or `item` row; two
    /// claimants of different rows of one pair each hold only their own row when they meet on
    /// the advisory lock, so there is no cycle — and the `queued` reap skips a row another
    /// claimant holds (`SKIP LOCKED`: that waiter is alive), so it never waits on one. The reap
    /// commits whether or not the row is admitted.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`; `Constraint(command_not_claimable(status))`.
    pub(super) async fn claim_command_impl(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query!(
            r#"SELECT box_id AS "box_id: BoxId", class, status AS "status: CommandRunStatus"
                 FROM command_run WHERE id = $1 FOR UPDATE"#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "command_run",
            id: id.to_string(),
        })?;
        if row.status != CommandRunStatus::Queued {
            return Err(StoreError::Constraint(command_not_claimable(row.status)));
        }
        // R-3: asking is the queued row's beat.
        sqlx::query!(
            "UPDATE command_run SET heartbeat_at = clock_timestamp() WHERE id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            format!("{}/{}", row.box_id, row.class),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let stale_after = COMMAND_STALE_AFTER.num_microseconds().unwrap_or(i64::MAX);
        sqlx::query!(
            "UPDATE command_run \
                SET status = 'failed', finished_at = clock_timestamp(), \
                    output = COALESCE(output || E'\\n', '') || $3 \
              WHERE box_id = $1 AND class = $2 AND status = 'running' \
                AND COALESCE(heartbeat_at, started_at, queued_at) \
                    < clock_timestamp() - $4::bigint * interval '1 microsecond'",
            row.box_id.as_uuid(),
            row.class,
            reaped_note(),
            stale_after,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // R-3: the pair's `queued` rows whose waiter stopped asking. A `NULL` heartbeat (a row
        // `record_command_run` wrote `queued`) is never stale.
        sqlx::query!(
            "UPDATE command_run \
                SET status = 'cancelled', finished_at = clock_timestamp(), \
                    output = COALESCE(output || E'\\n', '') || $3 \
              WHERE id IN (SELECT id FROM command_run \
                            WHERE box_id = $1 AND class = $2 AND status = 'queued' \
                              AND heartbeat_at \
                                  < clock_timestamp() - $4::bigint * interval '1 microsecond' \
                              FOR UPDATE SKIP LOCKED)",
            row.box_id.as_uuid(),
            row.class,
            reaped_note(),
            stale_after,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let running = sqlx::query_scalar!(
            r#"SELECT count(*) AS "running!" FROM command_run
                WHERE box_id = $1 AND class = $2 AND status = 'running'"#,
            row.box_id.as_uuid(),
            row.class,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let oldest = sqlx::query_scalar!(
            r#"SELECT id AS "id: CommandRunId" FROM command_run
                WHERE box_id = $1 AND class = $2 AND status = 'queued'
                ORDER BY queued_at, id LIMIT 1"#,
            row.box_id.as_uuid(),
            row.class,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if running >= i64::from(limit.max(1)) || oldest != Some(id) {
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(None);
        }

        let admitted = sqlx::query_as!(
            CommandRun,
            r#"
            UPDATE command_run
               SET status = 'running', claimed_by = $2, started_at = clock_timestamp(),
                   heartbeat_at = clock_timestamp()
             WHERE id = $1
            RETURNING id          AS "id: CommandRunId",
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
            "#,
            id.as_uuid(),
            claimant,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(admitted))
    }

    /// D14: the claimant's beat, one statement on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn beat_command_impl(&self, id: CommandRunId, claimant: Uuid) -> Result<bool> {
        let done = sqlx::query!(
            "UPDATE command_run SET heartbeat_at = clock_timestamp() \
              WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
            id.as_uuid(),
            claimant,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// D14: the claimant's end of a row, one statement on the pool; the status is refused first.
    ///
    /// # Errors
    ///
    /// `Constraint(command_finish_status(status))` for `queued | running`.
    pub(super) async fn finish_command_impl(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        if matches!(status, CommandRunStatus::Queued | CommandRunStatus::Running) {
            return Err(StoreError::Constraint(command_finish_status(status)));
        }
        let done = sqlx::query!(
            "UPDATE command_run \
                SET status = $3, exit_code = $4, output = $5, finished_at = clock_timestamp() \
              WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
            id.as_uuid(),
            claimant,
            status.as_str(),
            exit_code,
            output,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// D14: `queued | running → cancelled`; zero rows re-read the id to tell `NotFound` from a
    /// terminal row.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`.
    pub(super) async fn cancel_command_impl(&self, id: CommandRunId) -> Result<bool> {
        let done = sqlx::query!(
            "UPDATE command_run SET status = 'cancelled', finished_at = clock_timestamp() \
              WHERE id = $1 AND status IN ('queued', 'running')",
            id.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if done.rows_affected() == 1 {
            return Ok(true);
        }
        sqlx::query_scalar!("SELECT 1 FROM command_run WHERE id = $1", id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "command_run",
                id: id.to_string(),
            })?;
        Ok(false)
    }

    /// MOD-152 D5: the log upserted by its row id; the text is refused over
    /// [`COMMAND_LOG_STORE_MAX`] before any write, and an unknown row is `NotFound` (the
    /// `INSERT ... SELECT` from `command_run` writes no row for it).
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`; `Constraint(command_log_too_large)`.
    pub(super) async fn put_command_log_impl(&self, log: CommandLog) -> Result<()> {
        if log.text.len() > COMMAND_LOG_STORE_MAX {
            return Err(StoreError::Constraint(command_log_too_large(
                log.text.len(),
            )));
        }
        let total_bytes = i64::try_from(log.total_bytes).unwrap_or(i64::MAX);
        let done = sqlx::query!(
            "INSERT INTO command_log (command_run_id, text, truncated, total_bytes, written_at) \
             SELECT id, $2, $3, $4, $5 FROM command_run WHERE id = $1 \
             ON CONFLICT (command_run_id) DO UPDATE \
                SET text = EXCLUDED.text, truncated = EXCLUDED.truncated, \
                    total_bytes = EXCLUDED.total_bytes, written_at = EXCLUDED.written_at",
            log.command_run_id.as_uuid(),
            log.text,
            log.truncated,
            total_bytes,
            log.written_at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if done.rows_affected() == 1 {
            return Ok(());
        }
        Err(StoreError::NotFound {
            entity: "command_run",
            id: log.command_run_id.to_string(),
        })
    }

    /// MOD-152 D5: a row of `run` (through `run_step.run_id`) and its log. `id: None` is the latest
    /// by `(queued_at, id)`, the order `command_runs` reads in.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn command_log_of_run_impl(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>> {
        let row = sqlx::query!(
            r#"
            SELECT c.id          AS "id: CommandRunId",
                   c.run_step_id AS "run_step_id: StepId",
                   c.box_id      AS "box_id: BoxId",
                   c.class,
                   c.command,
                   c.cwd,
                   c.status      AS "status: CommandRunStatus",
                   c.exit_code,
                   c.output,
                   c.queued_at,
                   c.started_at,
                   c.finished_at,
                   l.text        AS "log_text?",
                   l.truncated   AS "log_truncated?",
                   l.total_bytes AS "log_total_bytes?",
                   l.written_at  AS "log_written_at?"
              FROM command_run c
              JOIN run_step s ON s.id = c.run_step_id
              LEFT JOIN command_log l ON l.command_run_id = c.id
             WHERE s.run_id = $1 AND ($2::uuid IS NULL OR c.id = $2)
             ORDER BY c.queued_at DESC, c.id DESC
             LIMIT 1
            "#,
            run.as_uuid(),
            id.map(CommandRunId::as_uuid),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredCommandLog {
            log: match (
                row.log_text,
                row.log_truncated,
                row.log_total_bytes,
                row.log_written_at,
            ) {
                (Some(text), Some(truncated), Some(total_bytes), Some(written_at)) => {
                    Some(CommandLog {
                        command_run_id: row.id,
                        text,
                        truncated,
                        total_bytes: u64::try_from(total_bytes).unwrap_or(0),
                        written_at,
                    })
                }
                _ => None,
            },
            row: CommandRun {
                id: row.id,
                run_step_id: row.run_step_id,
                box_id: row.box_id,
                class: row.class,
                command: row.command,
                cwd: row.cwd,
                status: row.status,
                exit_code: row.exit_code,
                output: row.output,
                queued_at: row.queued_at,
                started_at: row.started_at,
                finished_at: row.finished_at,
            },
        }))
    }
}

/// MOD-147 D3: whether `to` is reachable from an item of `project`: `to` is in `project`, or in
/// the scope row or a member of a workspace holding `project` (its memberships, plus its owner
/// workspace when `project` is itself a scope row). A snapshot read: membership racing the link
/// is not locked, a link not being structural. [`StoreError::NotFound`] when `to` does not exist.
/// `propose_link` measures from the step's project, `close_out` (MOD-150 M2 D2) from the closing
/// item's. The SQL is the text `propose_link` held inline, indentation included, so its `.sqlx`
/// entry is unchanged; so are [`live_other_link`]'s and [`upsert_link`]'s.
pub(super) async fn link_reaches(
    conn: &mut PgConnection,
    to: ItemId,
    project: ProjectId,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
            SELECT (i.project_id = $2
                    OR EXISTS (
                         SELECT 1 FROM workspace w
                          WHERE (w.id IN (SELECT wp.workspace_id FROM workspace_project wp
                                           WHERE wp.project_id = $2)
                                 OR w.id = (SELECT p.owner_workspace_id FROM project p
                                             WHERE p.id = $2))
                            AND (w.id = (SELECT t.owner_workspace_id FROM project t
                                          WHERE t.id = i.project_id)
                                 OR EXISTS (SELECT 1 FROM workspace_project m
                                             WHERE m.workspace_id = w.id
                                               AND m.project_id = i.project_id))))
                   AS "reachable!"
              FROM item i
             WHERE i.id = $1
            "#,
        to.as_uuid(),
        project.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "item",
        id: to.to_string(),
    })
}

/// MOD-150 M3 D5: [`link_reaches`] measured on projects: whether a document of `target` is within
/// the reach of a step of `project`. The SQL is `link_reaches`' text with the `item i` join
/// replaced by the `target` parameter; `link_reaches` itself is unchanged, so its `.sqlx` entry
/// keeps its hash.
pub(super) async fn project_reaches(
    conn: &mut PgConnection,
    target: ProjectId,
    project: ProjectId,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
            SELECT ($1::uuid = $2::uuid
                    OR EXISTS (
                         SELECT 1 FROM workspace w
                          WHERE (w.id IN (SELECT wp.workspace_id FROM workspace_project wp
                                           WHERE wp.project_id = $2)
                                 OR w.id = (SELECT p.owner_workspace_id FROM project p
                                             WHERE p.id = $2))
                            AND (w.id = (SELECT t.owner_workspace_id FROM project t
                                          WHERE t.id = $1)
                                 OR EXISTS (SELECT 1 FROM workspace_project m
                                             WHERE m.workspace_id = w.id
                                               AND m.project_id = $1))))
                   AS "reachable!"
            "#,
        target.as_uuid(),
        project.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M3 D3, in the caller's transaction: `owner` as an item key first (`item_by_key`'s
/// rules: bare in `project`, a qualified key by its slug), else as an exact project slug (scope
/// rows included). `None` when it names neither; the callers answer that as
/// [`document_outside_reach`], so it reads as an owner outside the reach (R1 M1). A NUL names
/// nothing before a query sees it (Postgres would fail the parameter, `22021`).
pub(super) async fn resolve_owner(
    conn: &mut PgConnection,
    project: ProjectId,
    owner: &str,
) -> Result<Option<DocOwner>> {
    if owner.contains('\0') {
        return Ok(None);
    }
    let item = match split_qualified(owner) {
        (None, key) => sqlx::query_scalar!(
            r#"SELECT id AS "id: ItemId" FROM item WHERE project_id = $1 AND key = $2"#,
            project.as_uuid(),
            key,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .map(|id| (id, project)),
        (Some(slug), key) => sqlx::query!(
            r#"
                SELECT i.id         AS "id: ItemId",
                       i.project_id AS "project_id: ProjectId"
                  FROM item i JOIN project p ON p.id = i.project_id
                 WHERE p.slug = $1 AND i.key = $2
                "#,
            slug,
            key,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .map(|row| (row.id, row.project_id)),
    };
    if let Some((item, project)) = item {
        return Ok(Some(DocOwner {
            project,
            item: Some(item),
        }));
    }
    Ok(sqlx::query_scalar!(
        r#"SELECT id AS "id: ProjectId" FROM project WHERE slug = $1"#,
        owner,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .map(|project| DocOwner {
        project,
        item: None,
    }))
}

/// MOD-150 M3 D3, in the caller's transaction so "latest" is read at write time: `owner`'s
/// document of `to.kind`, the named version or the latest. `NotFound { entity: "document" }`
/// when it has none, a kind holding a NUL included; asked only once the owner is in reach.
pub(super) async fn resolve_document(
    conn: &mut PgConnection,
    owner: DocOwner,
    to: &DocumentRef,
) -> Result<DocumentId> {
    let missing = || StoreError::NotFound {
        entity: "document",
        id: document_ref_label(to),
    };
    if to.kind.contains('\0') {
        return Err(missing());
    }
    let owner_project = owner.item.is_none().then_some(owner.project);
    let row = sqlx::query!(
        r#"
        SELECT id         AS "id: DocumentId",
               project_id AS "project_id: ProjectId",
               item_id    AS "item_id: ItemId"
          FROM document
         WHERE kind = $3
           AND (item_id = $2::uuid
                OR ($2::uuid IS NULL AND item_id IS NULL AND project_id = $1::uuid))
           AND ($4::int IS NULL OR version = $4::int)
         ORDER BY version DESC
         LIMIT 1
        "#,
        owner_project.map(ProjectId::as_uuid),
        owner.item.map(ItemId::as_uuid),
        to.kind,
        to.version,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(missing)?;
    Ok(row.id)
}

/// MOD-150 M3 D2: the read shape of the document `item_artifact_link` row `link` pins, the
/// latest version of its owner and kind read now.
pub(super) async fn linked_document_of(
    conn: &mut PgConnection,
    link: ArtifactLinkId,
) -> Result<LinkedDocument> {
    sqlx::query_as!(
        LinkedDocument,
        r#"
        SELECT l.from_item_id AS "from_item_id: ItemId",
               l.kind         AS "kind: ArtifactLinkKind",
               d.id           AS "document_id: DocumentId",
               d.project_id   AS "project_id: ProjectId",
               p.slug         AS project_slug,
               d.item_id      AS "owner_item: ItemId",
               i.key          AS "owner_key?",
               d.kind         AS doc_kind,
               d.version,
               (SELECT MAX(x.version) FROM document x
                 WHERE x.project_id = d.project_id
                   AND x.item_id IS NOT DISTINCT FROM d.item_id
                   AND x.kind = d.kind) AS "latest_version!",
               d.title
          FROM item_artifact_link l
          JOIN document d    ON d.id = l.to_document_id
          JOIN project p     ON p.id = d.project_id
          LEFT JOIN item i   ON i.id = d.item_id
         WHERE l.id = $1
        "#,
        link.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M3 D4: [`WriteStore::propose_document_link`]'s refusals and upsert, in `conn`'s
/// transaction after `step_scope`: the owner and its reach (one answer for an owner that names
/// nothing, R1 M1), then the kind and version. Boxed by its caller for `propose_link`'s stack
/// reason.
pub(super) async fn propose_document_link_in(
    conn: &mut PgConnection,
    scope: &StepScope,
    link: &ProposeDocumentLink,
) -> Result<DocumentLink> {
    let label = document_ref_label(&link.to);
    let owner = match resolve_owner(conn, scope.project, &link.to.owner).await? {
        Some(owner) if project_reaches(conn, owner.project, scope.project).await? => owner,
        _ => return Err(StoreError::Constraint(document_outside_reach(&label))),
    };
    let document = resolve_document(conn, owner, &link.to).await?;
    // D6: proposals and withdrawals from one item are serialised, so two versions proposed at
    // once cannot both pass the pin check (they differ in `to_document_id`, so the unique would
    // not stop the second). `claim_command`'s statement text, as `propose_link`'s locks.
    advisory_xact_lock(conn, format!("item_artifact_link:{}", link.from)).await?;
    let pinned = sqlx::query_scalar!(
        r#"
        SELECT d.version
          FROM item_artifact_link l
          JOIN document d ON d.id = l.to_document_id
         WHERE l.from_item_id = $1 AND l.kind = $2 AND l.deleted_at IS NULL
           AND d.project_id = $3 AND d.item_id IS NOT DISTINCT FROM $4::uuid AND d.kind = $5
           AND d.id <> $6
         ORDER BY d.version
         LIMIT 1
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        owner.project.as_uuid(),
        owner.item.map(ItemId::as_uuid),
        link.to.kind,
        document.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if let Some(pinned) = pinned {
        return Err(StoreError::Constraint(document_already_pinned(
            link.from, link.kind, pinned,
        )));
    }
    let row = sqlx::query_as!(
        ItemArtifactLink,
        r#"
        INSERT INTO item_artifact_link (from_item_id, kind, to_document_id, proposed_by_step_id)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT ON CONSTRAINT uq_item_artifact_link DO UPDATE
           SET proposed_by_step_id = CASE WHEN item_artifact_link.deleted_at IS NULL
                                          THEN item_artifact_link.proposed_by_step_id
                                          ELSE EXCLUDED.proposed_by_step_id END,
               deleted_at          = NULL
        RETURNING id                  AS "id: ArtifactLinkId",
                  from_item_id        AS "from_item_id: ItemId",
                  kind                AS "kind: ArtifactLinkKind",
                  to_document_id      AS "to_document_id: DocumentId",
                  to_attachment_id,
                  proposed_by_step_id AS "proposed_by_step_id: StepId",
                  created_at,
                  updated_at,
                  deleted_at
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        document.as_uuid(),
        link.step.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let document = linked_document_of(conn, row.id).await?;
    Ok(DocumentLink {
        link: row,
        document,
    })
}

/// MOD-150 M3 D4: [`WriteStore::withdraw_document_link`] after `step_scope`, in `conn`'s
/// transaction: the owner only (no reach check, as in `withdraw_link`; neither the kind nor the
/// version is resolved, so one that does not exist is no live link, R1 M1). Boxed by its caller,
/// as [`propose_document_link_in`] is.
pub(super) async fn withdraw_document_link_in(
    conn: &mut PgConnection,
    scope: &StepScope,
    link: &WithdrawDocumentLink,
) -> Result<DocumentLink> {
    let label = document_ref_label(&link.to);
    let Some(owner) = resolve_owner(conn, scope.project, &link.to.owner).await? else {
        return Err(StoreError::Constraint(document_outside_reach(&label)));
    };
    let no_live_link = || StoreError::NotFound {
        entity: "item_artifact_link",
        id: label.clone(),
    };
    if link.to.kind.contains('\0') {
        // No kind holds one, and Postgres would fail the parameter (`22021`).
        return Err(no_live_link());
    }
    advisory_xact_lock(conn, format!("item_artifact_link:{}", link.from)).await?;
    // At most one live link of this kind to the owner's kind: the single pin (D4).
    let live = sqlx::query!(
        r#"
        SELECT l.id      AS "id: ArtifactLinkId",
               d.version,
               EXISTS (SELECT 1 FROM run_step s
                        WHERE s.id = l.proposed_by_step_id AND s.run_id = $6) AS "ours!"
          FROM item_artifact_link l
          JOIN document d ON d.id = l.to_document_id
         WHERE l.from_item_id = $1 AND l.kind = $2 AND l.deleted_at IS NULL
           AND d.project_id = $3 AND d.item_id IS NOT DISTINCT FROM $4::uuid AND d.kind = $5
         ORDER BY d.version
         LIMIT 1
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        owner.project.as_uuid(),
        owner.item.map(ItemId::as_uuid),
        link.to.kind,
        scope.run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let Some(live) = live.filter(|live| link.to.version.is_none_or(|v| v == live.version)) else {
        return Err(no_live_link());
    };
    if !live.ours {
        return Err(StoreError::Constraint(link_not_proposed_by_run(&label)));
    }
    let row = sqlx::query_as!(
        ItemArtifactLink,
        r#"
        UPDATE item_artifact_link SET deleted_at = clock_timestamp()
         WHERE id = $1
        RETURNING id                  AS "id: ArtifactLinkId",
                  from_item_id        AS "from_item_id: ItemId",
                  kind                AS "kind: ArtifactLinkKind",
                  to_document_id      AS "to_document_id: DocumentId",
                  to_attachment_id,
                  proposed_by_step_id AS "proposed_by_step_id: StepId",
                  created_at,
                  updated_at,
                  deleted_at
        "#,
        live.id.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let document = linked_document_of(conn, row.id).await?;
    Ok(DocumentLink {
        link: row,
        document,
    })
}

/// MOD-150 M2 review L1: `FOR KEY SHARE` on the item `id` names, the lock its link insert's
/// foreign key takes anyway, taken early so `close_out` holds its two item rows in id order. A
/// missing row locks nothing and answers nothing here: `close_out_link` refuses it at its place
/// in D2's order.
pub(in crate::pg) async fn key_share_item(conn: &mut PgConnection, id: ItemId) -> Result<()> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "one!" FROM item WHERE id = $1 FOR KEY SHARE"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-128 M1 plan D7: the entry whose `bundle_part` owns `server`, and the server's name, if
/// one does. A link is only ever made with its row and the row goes only with its link, so a
/// read outside the caller's transaction cannot miss an owner.
pub(super) async fn bundle_owner(
    pool: &sqlx::PgPool,
    server: McpServerId,
) -> Result<Option<(String, String)>> {
    let owner = sqlx::query!(
        "SELECT p.entry, s.name FROM bundle_part p \
           JOIN mcp_server s ON s.id = p.mcp_server_id \
          WHERE p.mcp_server_id = $1",
        server.as_uuid(),
    )
    .fetch_optional(pool)
    .await
    .map_err(map_sqlx)?;
    Ok(owner.map(|row| (row.entry, row.name)))
}

/// Whether `err` is `fk_bundle_part_server`'s `ON DELETE RESTRICT` (Postgres 18 answers `23001`).
pub(super) fn is_owned_restrict(err: &sqlx::Error) -> bool {
    err.as_database_error().is_some_and(|db| {
        db.code().as_deref() == Some("23001") && db.constraint() == Some("fk_bundle_part_server")
    })
}

/// MOD-150 D3: the transaction-scoped advisory lock on `key`. This is `claim_command`'s statement
/// text verbatim, so it reuses that query's `.sqlx` entry.
pub(in crate::pg) async fn advisory_xact_lock(conn: &mut PgConnection, key: String) -> Result<()> {
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", key)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-150 D4: the `to` of `from`'s live `kind` link other than `to`, if any (the least, should
/// a backstop-skipping writer have left two).
pub(super) async fn live_other_link(
    conn: &mut PgConnection,
    from: ItemId,
    kind: LinkKind,
    to: ItemId,
) -> Result<Option<ItemId>> {
    sqlx::query_scalar!(
        r#"
                SELECT to_item_id AS "to_item_id: ItemId"
                  FROM item_link
                 WHERE from_item_id = $1 AND kind = $2 AND to_item_id <> $3
                   AND deleted_at IS NULL
                 ORDER BY to_item_id
                 LIMIT 1
                "#,
        from.as_uuid(),
        kind.as_str(),
        to.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// D13, B-6's upsert on the primary key `(from, to, kind)`: a new row is `proposer`'s, a live
/// row keeps its proposer, a tombstone revives as `proposer`'s. `None` is a person (MOD-150 M2
/// D3). `updated_at` is the `BEFORE UPDATE` trigger's.
pub(in crate::pg) async fn upsert_link(
    conn: &mut PgConnection,
    from: ItemId,
    to: ItemId,
    kind: LinkKind,
    proposer: Option<StepId>,
) -> Result<ItemLink> {
    sqlx::query_as!(
        ItemLink,
        r#"
            INSERT INTO item_link (from_item_id, to_item_id, kind, proposed_by_step_id)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (from_item_id, to_item_id, kind) DO UPDATE
               SET proposed_by_step_id = CASE WHEN item_link.deleted_at IS NULL
                                              THEN item_link.proposed_by_step_id
                                              ELSE EXCLUDED.proposed_by_step_id END,
                   deleted_at          = NULL
            RETURNING from_item_id        AS "from_item_id: ItemId",
                      to_item_id          AS "to_item_id: ItemId",
                      kind                AS "kind: LinkKind",
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
        from.as_uuid(),
        to.as_uuid(),
        kind.as_str(),
        proposer.map(StepId::as_uuid),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M2 D2: close-out's link rule, decided before any write, in the closing item's
/// transaction (its row locked, and for a named `duplicate` the item's `duplicates` advisory
/// lock already held). Answers the link a named item makes (`item -duplicates-> named`,
/// `named -supersedes-> item`), or `None` when no name was given and the live link the
/// resolution needs is there. That link's row is then held `FOR SHARE` to the commit (review
/// M1): a step of a finished run can still withdraw it (the unleased fence), and its `UPDATE`
/// now waits for the close-out to commit, so the item never closes on a link withdrawn under
/// it. One live row is enough to hold (`LIMIT 1`): the rule needs one. Under READ COMMITTED a
/// row whose withdrawal commits while the lock waits is skipped and the next one locked.
pub(super) async fn close_out_link(
    conn: &mut PgConnection,
    item: ItemId,
    project: ProjectId,
    resolution: Resolution,
    names: Option<ItemId>,
) -> Result<Option<(ItemId, ItemId, LinkKind)>> {
    let kind = match resolution {
        Resolution::Duplicate => LinkKind::Duplicates,
        Resolution::Superseded => LinkKind::Supersedes,
        _ => {
            return match names {
                Some(_) => Err(StoreError::Constraint(close_out_names_no_link(resolution))),
                None => Ok(None),
            };
        }
    };
    let Some(named) = names else {
        let live = if kind == LinkKind::Duplicates {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM item_link
                    WHERE from_item_id = $1 AND kind = 'duplicates' AND deleted_at IS NULL
                    LIMIT 1
                      FOR SHARE"#,
                item.as_uuid(),
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sqlx)?
        } else {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM item_link
                    WHERE to_item_id = $1 AND kind = 'supersedes' AND deleted_at IS NULL
                    LIMIT 1
                      FOR SHARE"#,
                item.as_uuid(),
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sqlx)?
        };
        return if live.is_some() {
            Ok(None)
        } else {
            Err(StoreError::Constraint(close_out_needs_a_link(
                item, resolution,
            )))
        };
    };
    if named == item {
        return Err(StoreError::Constraint(self_link(item)));
    }
    if !link_reaches(&mut *conn, named, project).await? {
        return Err(StoreError::Constraint(link_outside_reach(named)));
    }
    if kind == LinkKind::Supersedes {
        // Multi-valued and backed by no partial unique: a live `supersedes` from another item
        // refuses nothing, and a concurrent identical insert meets the primary-key upsert.
        return Ok(Some((named, item, kind)));
    }
    if let Some(current) = live_other_link(&mut *conn, item, kind, named).await? {
        return Err(StoreError::Constraint(second_canonical(item, current)));
    }
    Ok(Some((item, named, kind)))
}

/// MOD-11 F-21: [`step_fence`] that also answers the run's id, item and project, read in the
/// caller's transaction. [`StoreError::NotFound`] first, then [`StoreError::Fenced`]:
/// `step_fence`'s order.
///
/// It locks the **step** as well as the run (`FOR SHARE OF s, r`, the order of `park_step`'s
/// `FOR UPDATE OF s, r`, which [`step_fence`] has taken too since MOD-77). The writes that follow
/// insert a row whose foreign key takes `FOR KEY SHARE` on the step; with the run alone held, a
/// park that had locked the step and was waiting for the run made that key lock wait on the park,
/// and the two deadlocked (`40P01`, round 0 of
/// `pg_criteria.rs::a_step_document_racing_a_park_never_deadlocks`). Holding the step first
/// makes whichever of the two reaches it first run to its commit.
pub(in crate::pg) async fn step_scope(
    conn: &mut PgConnection,
    step: StepId,
    fence: StepFence,
) -> Result<StepScope> {
    let row = sqlx::query!(
        r#"SELECT r.id          AS "run_id: RunId",
                  r.item_id     AS "item_id: ItemId",
                  r.project_id  AS "project_id: ProjectId",
                  r.lease_owner AS "lease_owner?"
             FROM run_step s JOIN run r ON r.id = s.run_id
            WHERE s.id = $1
              FOR SHARE OF s, r"#,
        step.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run_step",
        id: step.to_string(),
    })?;
    if row.lease_owner != fence.owner() {
        return Err(StoreError::Fenced { step });
    }
    Ok(StepScope {
        run: row.run_id,
        item: row.item_id,
        project: row.project_id,
    })
}

/// MOD-40 plan D1: why a fenced `UPDATE` of `step` matched no row. [`StoreError::NotFound`] when
/// the step does not exist, else [`StoreError::Fenced`]: `step_exists`' follow-up read on a miss,
/// `interrupt_step`'s shape.
///
/// Its callers box it: it is the rare branch, and inline it would add an acquire and a query to
/// every settle's future, which the engine nests deep enough that a debug build's worker stack
/// overflows (`htui/tests/runs_pg.rs`).
pub(super) async fn fenced_or_missing(pool: &sqlx::PgPool, step: StepId) -> StoreError {
    let exists = async {
        let mut conn = pool.acquire().await.map_err(map_sqlx)?;
        step_exists(&mut conn, step).await
    };
    match exists.await {
        Ok(()) => StoreError::Fenced { step },
        Err(err) => err,
    }
}

/// MOD-37 R-5: why a fenced compare-and-set of `step` matched no row. [`step_fence`] answers
/// [`StoreError::NotFound`] and then [`StoreError::Fenced`]; a step that passes both is simply not
/// at the status the write wanted, `Ok(false)`. Boxed by its callers for [`fenced_or_missing`]'s
/// stack reason.
///
/// [`StepLock::KeyShare`] (MOD-77 plan D1, review L1): it runs on a pooled connection outside any
/// transaction, so the lock lasts one statement and only makes this read wait for a park holding
/// the step or a lease writer holding its run; no `UPDATE` follows that would need the step's
/// update lock.
pub(super) async fn fenced_miss(
    pool: &sqlx::PgPool,
    step: StepId,
    fence: StepFence,
) -> Result<bool> {
    let mut conn = pool.acquire().await.map_err(map_sqlx)?;
    step_fence(&mut conn, step, fence, StepLock::KeyShare).await?;
    Ok(false)
}

/// The `document` insert [`WriteStore::write_document`] and [`WriteStore::close_out`] share, on
/// **their own transaction** and under a lock the caller has already taken on the item (MOD-4 T2).
///
/// The version is allocated by the statement itself - `COALESCE(MAX(version), 0) + 1` over the
/// `(item, kind)` the row is about to join - so the read and the write are one snapshot. What makes
/// that safe against a second writer is the caller's `SELECT ... FOR UPDATE` on the **item**: the
/// row the second writer would have to wait for does not exist in `document` yet, so the parent is
/// the only row both are guaranteed to contend on.
///
/// `close_out` cannot call [`WriteStore::write_document`] for this, because that method opens a
/// transaction of its own and close-out's three effects are one (the same reason `seed_project`
/// does not reuse `create_step_graph`).
///
/// # Errors
///
/// [`StoreError::Constraint`] on a duplicate id (`23505`) or a `created_by` /
/// `produced_by_step_id` that names no row (`23503`); the item's own key cannot fail here, because
/// the caller has just read the row.
pub(super) async fn insert_document(conn: &mut PgConnection, new: NewDocument) -> Result<Document> {
    sqlx::query_as!(
        Document,
        r#"
        INSERT INTO document (id, project_id, item_id, kind, version, title, body,
                              produced_by_step_id, created_by, created_at)
        SELECT $1, (SELECT project_id FROM item WHERE id = $2), $2, $3,
               COALESCE(MAX(version), 0) + 1, $4, $5, $6, $7, $8
          FROM document WHERE item_id = $2 AND kind = $3
        RETURNING id                  AS "id: htui_core::model::DocumentId",
                  item_id             AS "item_id!: ItemId",
                  kind,
                  version,
                  title,
                  body,
                  produced_by_step_id AS "produced_by_step_id: StepId",
                  created_by          AS "created_by: UserId",
                  created_at
        "#,
        new.id.as_uuid(),
        new.item_id.as_uuid(),
        new.kind,
        new.title,
        new.body,
        new.produced_by_step_id.map(StepId::as_uuid),
        new.created_by.as_uuid(),
        new.created_at,
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}
