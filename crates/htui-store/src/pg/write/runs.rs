//! Runs, their leases, stops, resumes, waits and fan-out children: `impl WriteStore for PgStore`
//! bodies and the run helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    // -------------------------------------------------------------------------------------------
    // ANA-2 §8's eighteen run writers (MOD-4 milestone 1, plan D1).
    //
    // Declared here from the commit that makes the crate compile again (blueprint H-8): the trait
    // has no default bodies, so `PgStore` cannot satisfy `WriteStore` without them, and the SQL of
    // each lands in the blueprint §3.11 commit that owns it — creation, admission, lease and CAS
    // in 4; settle, gates, fan-out, trees and commits in 5; documents, close-out and failure in 6.
    // The conformance cases that call the still-unwritten ones are red until then, which is what
    // `EXPECTED_CASES` still saying 36 records.
    // -------------------------------------------------------------------------------------------

    /// The `run` row, refused while the item is not `open` or has a live graph run
    /// ([`startable`], MOD-144; plan D6, ANA-2 §5.1). The item is not written: its `queued` is
    /// the run's.
    ///
    /// The item is locked `FOR UPDATE` before the live-run read and the law, so no other
    /// `create_run` (nor `close_out`) can slip a run in between: "one live graph run per item" is
    /// this check, backed by `uq_run_item_live` (0024). A racing insert that slipped the lock
    /// would be that index's `23505`, a [`StoreError::Constraint`] through [`map_sqlx`]
    /// (unreachable under the lock).
    ///
    /// Every other rule is the schema's: `project_id`, `target_box_id`, `executing_box_id`,
    /// `started_by` and each `repo_scope` entry are foreign keys, a repeated `id` is the primary
    /// key, and a `graph` run without a snapshot is `ck_run_graph_snapshot` — all `23xxx`, all
    /// [`StoreError::Constraint`] through [`map_sqlx`], which is the same answer `MemStore` spells
    /// out by hand.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }` for an unknown item;
    /// [`StoreError::Constraint`] with [`startable`]'s sentence when the item is not `open` or
    /// already has a live graph run (`` item HTUI-1 is `running`: a live run holds it ``), when
    /// the item is not in `new.project_id`, when a scope row's run names another workspace than
    /// its own ([`scope_row_run_workspace`], MOD-147 D8; `None` is filled with it), when the id
    /// is taken, or on any of the keys above.
    /// Nothing is written on any of them. `NotFound { entity: "queue_batch" }` / `Constraint` for
    /// an unknown or closed `new.batch_id` (MOD-12 D7). An unknown workspace is
    /// [`workspace_gone`]'s sentence (`fk_run_workspace`, MOD-125 M2 D10). MOD-130 M2 P8: a
    /// `new.target` naming no row is `Constraint(`[`references_no_row`]`("run.target_id", ..))`,
    /// a retired one `Constraint(`[`target_retired`]`)`, checked after `repo_scope` and before
    /// the batch; the row is read `FOR SHARE`, so a racing retire or delete serialises with it.
    pub(super) async fn create_run_impl(&self, new: NewRun) -> Result<Run> {
        let snapshot = serde_json::to_value(&new.graph_snapshot).map_err(|error| {
            StoreError::Constraint(format!("run.graph_snapshot does not serialise: {error}"))
        })?;
        let scope: Vec<Uuid> = new
            .repo_scope
            .iter()
            .copied()
            .map(RepoId::as_uuid)
            .collect();

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let item = sqlx::query!(
            r#"SELECT status     AS "status: Status",
                      project_id AS "project_id: ProjectId",
                      key        AS "key!"
                 FROM item WHERE id = $1 FOR UPDATE"#,
            new.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: new.item_id.to_string(),
        })?;
        // MOD-144: "one live graph run per item" is this check under the item's FOR UPDATE, backed
        // by `uq_run_item_live` (0024). The newest live run is named, so the refusal says what
        // holds it.
        let live = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus"
                 FROM run
                WHERE item_id = $1 AND kind = 'graph'
                  AND status IN ('queued','running','awaiting_approval','stopped','waiting')
                ORDER BY queued_at DESC, id DESC
                LIMIT 1"#,
            new.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        startable(&item.key, item.status, live)?;
        // `run.project_id` and `item.project_id` are independent foreign keys, so the schema
        // cannot refuse a run filed under project A for project B's item - and `delete_project`,
        // which counts by `run.project_id`, would then take it with the wrong project. The row is
        // already locked and read, so the comparison costs nothing.
        if item.project_id != new.project_id {
            return Err(StoreError::Constraint(item_not_in_project(
                new.item_id,
                new.project_id,
            )));
        }
        // MOD-147 D8: a scope row's run carries its own workspace (`None` is filled), so
        // `claim_run`'s workspace-stop gate sees it; any other workspace is refused here, before
        // the workspace FK. The project exists: the locked item references it.
        let project = sqlx::query!(
            r#"SELECT slug,
                      owner_workspace_id AS "owner_workspace_id: WorkspaceId"
                 FROM project WHERE id = $1"#,
            new.project_id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let workspace_id = run_workspace_for(project.owner_workspace_id, new.workspace_id)
            .map_err(|asked| {
                StoreError::Constraint(scope_row_run_workspace(&project.slug, asked))
            })?;

        // `run.repo_scope` is a `UUID[]`, and an array element cannot carry a `REFERENCES` clause,
        // so the schema cannot refuse a scope naming a repo that does not exist - this writer has
        // to, because `MemStore` does (`references_no_row("run.repo_scope", ...)`) and because
        // `claim_run`'s overlap test `repo_scope && $2::uuid[]` would otherwise compare against a
        // phantom id for the rest of the run's life. Inside the transaction and before the first
        // write, so a refusal leaves nothing behind.
        //
        // MOD-106 P4: an archived repo is refused like an unknown one. The scope's rows are read
        // `FOR SHARE` first, so an `archive_repo` (which holds the row `FOR UPDATE` and counts
        // the live runs scoping it) and this enqueue serialise: either the archive sees this run,
        // or this check sees the archived row.
        //
        // MOD-145 F1 S-M1: the project row is share-locked before them, so this path locks
        // project then repo as every repo write does (`lock_repo_project`'s `FOR NO KEY UPDATE`
        // conflicts with it). Without it a two-repo scope could share-lock the heir an
        // `archive_repo` promotes (or the sibling an `update_repo` demotes) while waiting on the
        // row that writer holds: a deadlock (`40P01`).
        if !scope.is_empty() {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM project WHERE id = $1 FOR SHARE"#,
                new.project_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        sqlx::query_scalar!(
            "SELECT id FROM repo WHERE id = ANY($1) ORDER BY id FOR SHARE",
            &scope,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let phantom = sqlx::query_scalar!(
            r#"SELECT scoped.id AS "id!: RepoId"
                 FROM unnest($1::uuid[]) AS scoped(id)
                WHERE NOT EXISTS (SELECT 1 FROM repo
                                   WHERE repo.id = scoped.id AND repo.archived_at IS NULL)
                LIMIT 1"#,
            &scope,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(missing) = phantom {
            return Err(StoreError::Constraint(references_no_row(
                "run.repo_scope",
                missing,
                "repo",
            )));
        }

        // MOD-130 M2 P8: the target is read `FOR SHARE`, so a `retire_target` or `delete_target`
        // racing the enqueue serialises with it; no row and a retired row are the readable
        // refusals, never a raw SQLSTATE.
        share_level_target(&mut tx, "run.target_id", new.target.map(|t| t.target)).await?;

        // MOD-143 S5: a child run names a subgraph step of its parent run, at most once per item.
        // The step is read `FOR SHARE`, so it cannot go while the child is written.
        match (new.parent_run_id, new.parent_step_id) {
            (None, None) => {}
            (Some(parent), Some(step)) => {
                let row = sqlx::query!(
                    r#"SELECT run_id AS "run_id: RunId",
                              role   AS "role: StepRole"
                         FROM run_step WHERE id = $1 FOR SHARE"#,
                    step.as_uuid(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .ok_or_else(|| {
                    StoreError::Constraint(references_no_row(
                        "run.parent_step_id",
                        step,
                        "run_step",
                    ))
                })?;
                if row.run_id != parent {
                    return Err(StoreError::Constraint(child_run_step_elsewhere(
                        step, parent,
                    )));
                }
                if row.role != StepRole::Subgraph {
                    return Err(StoreError::Constraint(child_run_not_subgraph(step)));
                }
                let exists = sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM run WHERE parent_step_id = $1 AND item_id = $2)
                           AS "exists!""#,
                    step.as_uuid(),
                    new.item_id.as_uuid(),
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                if exists {
                    return Err(StoreError::Constraint(child_run_exists(step, new.item_id)));
                }
            }
            _ => return Err(StoreError::Constraint(child_run_half_linked())),
        }

        // MOD-12 D7, H-6: a run joins only an open batch. `FOR SHARE` conflicts with
        // `close_batch`'s UPDATE, so a pause and an admission serialise on the batch row and a run
        // never joins a batch that has already closed. The lock order here is item, then batch;
        // `close_batch` locks batch, then the batch's `queued` runs, and no item since MOD-144, so
        // the two never wait on each other in opposite orders.
        if let Some(batch) = new.batch_id {
            let open = sqlx::query_scalar!(
                r#"SELECT closed_at IS NULL AS "open!" FROM queue_batch WHERE id = $1 FOR SHARE"#,
                batch.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "queue_batch",
                id: batch.to_string(),
            })?;
            if !open {
                return Err(StoreError::Constraint(batch_is_closed(batch)));
            }
        }

        let run = sqlx::query_as!(
            Run,
            r#"
            INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id,
                             executing_box_id, graph_snapshot, started_by, queued_at, repo_scope,
                             batch_id, workspace_id, target_id, target_source, parent_run_id,
                             parent_step_id)
            VALUES ($1, $2, $3, 'graph', $4, 'queued', $5, $14, $6, $7, $8, $9::uuid[], $10, $11,
                    $12, $13, $15, $16)
            RETURNING id               AS "id: RunId",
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
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.item_id.as_uuid(),
            new.mode.as_str(),
            new.target_box_id.as_uuid(),
            snapshot,
            new.started_by.as_uuid(),
            new.queued_at,
            &scope,
            new.batch_id.map(BatchId::as_uuid),
            workspace_id.map(WorkspaceId::as_uuid),
            new.target.map(|t| t.target.as_uuid()),
            new.target.map(|t| t.source.as_str()),
            // MOD-130 M3 P6: the driving box; a phantom one is the column's foreign key.
            new.executing_box_id.map(BoxId::as_uuid),
            new.parent_run_id.map(RunId::as_uuid),
            new.parent_step_id.map(StepId::as_uuid),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| create_run_refused(err, &new))?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(run)
    }

    /// ANA-2 §4.7's admission, one transaction with the box row locked for its whole length.
    ///
    /// The lease's expiry is `clock_timestamp()` plus the TTL, in the statement that admits the
    /// run, so no process's clock enters a lease (MOD-40 plan D10); `started_at` and a
    /// `MissingTags` `finished_at` are the caller's `at` (blueprint B25). The product
    /// `$5 * interval '1 microsecond'` keeps the span in the interval's time field, so the sum is
    /// absolute in any session `TimeZone` (P-13).
    ///
    /// `SELECT ... FOR UPDATE` on `box` is the critical section (§4.7, `docs/ANA-2.md:1094`): the
    /// slot count and the overlap check are read-then-write decisions, and without the lock two
    /// claimers can both read "one slot free" and both take it. The Postgres-only pin is
    /// `pg_criteria.rs::admission_is_serialised_by_the_box_row_lock`.
    ///
    /// **Two predicates over two sets**, which §4.7 draws apart on purpose. The slot count is
    /// `status = 'running'` alone — "an `awaiting_approval` run consumes no compute and must not
    /// hold a slot" (`docs/ANA-2.md:1110`) — while the overlap predicate ranges over the
    /// non-terminal set, `awaiting_approval` included, because a parked run still owns its trees
    /// and its unmerged branch (invariant 6). A `queued` run is in neither, excluded by its
    /// status: it may already name its driver in `executing_box_id` (MOD-130 M3 D8).
    ///
    /// The overlap check reads the live rows that share a repo (`repo_scope && $2`) in
    /// `(queued_at, id)` order and decides §4.7's rules L, I, P in Rust with the predicate
    /// `MemStore` shares, each side's scope decoded from its `graph_snapshot` by `scope_of`
    /// (plan D80, D111). An empty `repo_scope` intersects nothing — `'{}' && anything` is false
    /// — so a run that declared no scope is never refused for overlap (hazard H-10).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL outside [`lease_ttl_micros`]'s range, before the
    /// transaction opens. [`StoreError::NotFound`] `{ entity: "run" }` or `{ entity: "box" }`, the
    /// run looked up first. Every refusal that is not an error is an `Ok` [`Claim`] other than
    /// [`Claim::Admitted`], with nothing written ([`Claim::WorkspaceStopped`], MOD-125 D5, decided
    /// right after `NotClaimable` under a `FOR SHARE` on the `workspace_stop` row, included),
    /// except [`Claim::MissingTags`]: the run is failed
    /// and its item blocked in this same transaction, which is then committed (MOD-7 milestone 3,
    /// D80). The run row and the claiming box's row are both locked `FOR UPDATE`, and the run's
    /// target box row, the box whose tags are read, `FOR SHARE` when it is another box (MOD-130
    /// M3, P4, fact-check C24: the driver first, then its child), all before the tag read, so a
    /// concurrent `record_box_probe` or `edit_box` of either box waits for the decision and the
    /// check cannot race a re-probe.
    ///
    /// The item row is **not** locked. A concurrent `update_item` of `required_tags` is ordered
    /// after the claim: the claim decides on the tags it read, the same end state `MemStore`
    /// reaches when the edit lands just after it. No lock, because `create_run` locks the item
    /// and then the boxes (through the foreign keys of `run.target_box_id` and
    /// `run.executing_box_id`); an item lock taken here after the box locks would take them in
    /// the opposite order and could deadlock.
    pub(super) async fn claim_run_impl(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let claimed = sqlx::query!(
            r#"
            SELECT status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   executing_box_id AS "executing_box_id: BoxId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   repo_scope     AS "repo_scope: Vec<RepoId>",
                   graph_snapshot,
                   parent_run_id  AS "parent_run_id: RunId"
              FROM run WHERE id = $1 FOR UPDATE
            "#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;

        let settings = sqlx::query_scalar!(
            "SELECT settings FROM box WHERE id = $1 FOR UPDATE",
            box_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "box",
            id: box_id.to_string(),
        })?;

        // MOD-130 M3 (D8, P4): the driver claims, `COALESCE(executing_box_id, target_box_id)`.
        if claimed.status != RunStatus::Queued
            || claimed.executing_box_id.unwrap_or(claimed.target_box_id) != box_id
        {
            return Ok(Claim::NotClaimable);
        }

        // MOD-130 M3 (P4, fact-check C24): the box the work runs on is read `FOR SHARE` when it is
        // not the claiming box, after the claiming box (parent before child for a container run)
        // and before the tag read, so its re-probe or tag edit waits for this decision. A local
        // run takes no extra lock. No box writer locks a child row before its parent's.
        if claimed.target_box_id != box_id {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM box WHERE id = $1 FOR SHARE"#,
                claimed.target_box_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: claimed.target_box_id.to_string(),
            })?;
        }

        // MOD-125 D5: run, then box (and the target box, above), then the stop row.
        // resume_workspace locks only workspace_stop; stop_workspace also takes FOR KEY SHARE on
        // workspace and app_user through its foreign keys, neither of which a claim locks;
        // delete_workspace locks run rows before the stop row, the claim's own order. So no cycle.
        // FOR SHARE makes a racing resume (DELETE) or escalation wait for this decision; a stop
        // inserted after this read is ordered after the claim, and M2's executor stops the run it
        // admitted. The early return drops `tx`, which rolls back.
        if let Some(workspace) = claimed.workspace_id {
            let stopped = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM workspace_stop WHERE workspace_id = $1 FOR SHARE"#,
                workspace.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
            if stopped {
                return Ok(Claim::WorkspaceStopped { workspace });
            }
        }

        // R-ORCH-10 at claim (MOD-7 milestone 3, D80, D81): inside the admission transaction,
        // after claimability and before the slot and the overlap. The shipped read's form
        // (`pg/read.rs`'s `missing_tags`), joined through the run; a chat run joins no item and is
        // never refused. The tags are the run's target box's, the box the work runs on, not the
        // driver's (MOD-130 M3, D9, P4).
        let missing = sqlx::query_scalar!(
            r#"
            SELECT DISTINCT t COLLATE "C" AS "tag!"
              FROM run r
              JOIN item i ON i.id = r.item_id
              JOIN box b ON b.id = r.target_box_id
             CROSS JOIN UNNEST(i.required_tags) t
             WHERE r.id = $1
               AND t <> ALL (b.probed_tags || b.declared_tags)
             ORDER BY 1
            "#,
            run.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !missing.is_empty() {
            sqlx::query!(
                "UPDATE run \
                    SET status      = 'failed', \
                        failure     = $2, \
                        finished_at = COALESCE(finished_at, $3) \
                  WHERE id = $1 AND status = 'queued'",
                run.as_uuid(),
                missing_tags_failure(&missing),
                at,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            // A stale item status is not a refusal: an item no longer `open` (blocked by hand) is
            // left as it is (MOD-144: `open → blocked`, the run's `failed` is its own).
            sqlx::query!(
                "UPDATE item SET status = 'blocked' \
                  WHERE id = (SELECT item_id FROM run WHERE id = $1) AND status = 'open'",
                run.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(Claim::MissingTags { missing });
        }

        if let Some(full) = slot_full(&mut tx, box_id, settings).await? {
            return Ok(full);
        }

        let scope: Vec<Uuid> = claimed
            .repo_scope
            .iter()
            .copied()
            .map(RepoId::as_uuid)
            .collect();
        // The live rows sharing a repo with the claim, in `(queued_at, id)` order, read while the
        // box row is still locked; §4.7's rules are decided here in Rust by the one predicate both
        // stores share (plan D80, D111). A scope-less snapshot reads conservatively.
        let live = sqlx::query!(
            r#"
            SELECT id AS "id: RunId", graph_snapshot, repo_scope AS "repo_scope: Vec<RepoId>"
              FROM run
             WHERE executing_box_id = $1 AND status IN ('running','awaiting_approval','stopped','waiting')
               AND repo_scope && $2::uuid[]
             ORDER BY queued_at, id
            "#,
            box_id.as_uuid(),
            &scope,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let mine = scope_of(
            claimed.graph_snapshot.as_ref().unwrap_or(&Value::Null),
            &claimed.repo_scope,
        );
        // MOD-143 S9: a waiting parent never refuses its own child.
        if let Some(verdict) = live
            .iter()
            .filter(|row| Some(row.id) != claimed.parent_run_id)
            .find_map(|row| {
                let theirs = scope_of(
                    row.graph_snapshot.as_ref().unwrap_or(&Value::Null),
                    &row.repo_scope,
                );
                overlaps(&mine, &theirs).map(|rule| Claim::Overlaps { with: row.id, rule })
            })
        {
            return Ok(verdict);
        }

        sqlx::query!(
            "UPDATE run \
                SET status           = 'running', \
                    executing_box_id = $2, \
                    started_at       = COALESCE(started_at, $4), \
                    lease_box_id     = $2, \
                    lease_owner      = $3, \
                    lease_expires_at = clock_timestamp() + $5::bigint * interval '1 microsecond' \
              WHERE id = $1 AND status = 'queued'",
            run.as_uuid(),
            box_id.as_uuid(),
            owner,
            at,
            ttl,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-144: the item is not written; its `running` is the run's.
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Claim::Admitted)
    }

    /// ANA-2 §4.9's heartbeat: a compare-and-set on `lease_owner`, not on the expiry.
    ///
    /// Zero rows is the abandon signal, and it is `Ok(false)` rather than an error — the caller is
    /// meant to stop working, not to crash. `lease_owner` is not a [`Run`] field (blueprint F-S),
    /// so this answer is the only way ownership is observable. The new expiry is
    /// `clock_timestamp()` plus the TTL (MOD-40 plan D10).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read.
    /// [`StoreError::NotFound`] `{ entity: "run" }` when there is no such run at all, told apart
    /// from "not ours" by the one follow-up read [`WriteStore::transition`] has always used.
    pub(super) async fn refresh_lease_impl(
        &self,
        run: RunId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = lease_ttl_micros(ttl)?;
        let moved = sqlx::query!(
            "UPDATE run \
                SET lease_expires_at = clock_timestamp() + $3::bigint * interval '1 microsecond' \
              WHERE id = $1 AND lease_owner = $2",
            run.as_uuid(),
            owner,
            ttl,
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

    /// ANA-2 §4.9's sweep: every `running` **graph** run on the box whose lease is `NULL` or
    /// expired by `clock_timestamp()`, and is not already `owner`'s (plan D88), becomes `owner`'s,
    /// in one transaction, its lease `clock_timestamp()` plus the TTL (MOD-40 plan D10).
    ///
    /// A chat run (`kind = 'chat'`, `running` with no lease, `start_chat_run`) is never the
    /// sweep's: the engine cannot recover it, and leasing it fenced the chat's own unleased writes
    /// until `unrecovered` gave it back (MOD-24 D3b).
    ///
    /// MOD-125 D6: a candidate whose workspace has a `workspace_stop` row is **settled, not
    /// adopted**: `running -> stopped` with its running steps, the lease released as
    /// [`WriteStore::release_lease`] releases it, and left out of the answer (blueprint F5, as
    /// amended by review round R1):
    ///
    /// 1. the candidates are locked in `(queued_at, id)` order, `FOR UPDATE SKIP LOCKED`;
    /// 2. the stop rows of their workspaces are read `FOR SHARE` (the decision `claim_run` makes);
    /// 3. only when a candidate's workspace is stopped, its running steps are read twice: once
    ///    plainly, then locked `FOR NO KEY UPDATE SKIP LOCKED`. A stopped candidate whose every
    ///    running step the second read locked is settled; one with a running step the first read
    ///    saw and the second skipped (another transaction holds it) is **deferred** to a later
    ///    sweep, neither settled nor adopted
    ///    (`pg_criteria.rs::adopt_runs_defers_a_stopped_run_whose_step_is_held`); every other
    ///    candidate is adopted. One `SKIP LOCKED` read alone cannot tell a held step from no step,
    ///    and would settle a run whose step another transaction is writing;
    /// 4. the settlement writes the steps, then the runs;
    /// 5. the adoption is today's update, over the adopted ids.
    ///
    /// Every lock this sweep takes on `run` and `run_step` is `SKIP LOCKED` (blueprint A-5), and
    /// every `UPDATE` touches only rows it already holds, so the sweep never waits on a run or step
    /// lock: two concurrent sweeps cannot deadlock, a row one sweep holds is simply not the
    /// other's, no sweep waits on a stalled former owner, and MOD-77's step → run order is
    /// irrelevant here. The only waiting lock is `FOR SHARE` on `workspace_stop`, taken while the
    /// sweep holds run locks but no step lock. Its writers hold the row lock briefly and wait on
    /// nothing else while holding it: `resume_workspace` is one autocommit `DELETE`;
    /// `stop_workspace` holds it from its upsert through at most one read-back `SELECT` and the
    /// `COMMIT`; `delete_workspace`'s cascade reaches it last, right before its `COMMIT`.
    ///
    /// `RETURNING` cannot carry an `ORDER BY`, so the adoption is a CTE and the ordering is the
    /// `SELECT` over it — `queued_at`, as the contract says. A box that does not exist matches
    /// nothing and adopts nothing, which is an empty vector rather than a refusal.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read; otherwise the
    /// backend's own failures only.
    pub(super) async fn adopt_runs_impl(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Vec<Run>> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        // 1. The candidates: today's predicate and order.
        let candidates = sqlx::query!(
            r#"
            SELECT id           AS "id: RunId",
                   workspace_id AS "workspace_id: WorkspaceId"
              FROM run
             WHERE executing_box_id = $1
               AND status = 'running'
               AND kind = 'graph'
               AND (lease_expires_at IS NULL OR lease_expires_at <= clock_timestamp())
               AND lease_owner IS DISTINCT FROM $2
             ORDER BY queued_at, id
               FOR UPDATE SKIP LOCKED
            "#,
            box_id.as_uuid(),
            owner,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // 2. The stops held, for the candidates' workspaces.
        let workspaces: Vec<Uuid> = candidates
            .iter()
            .filter_map(|row| row.workspace_id.map(|id| id.as_uuid()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let stopped: BTreeSet<Uuid> = if workspaces.is_empty() {
            BTreeSet::new()
        } else {
            sqlx::query_scalar!(
                r#"
                SELECT workspace_id AS "workspace_id: WorkspaceId"
                  FROM workspace_stop WHERE workspace_id = ANY($1::uuid[]) FOR SHARE
                "#,
                &workspaces,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .into_iter()
            .map(|id| id.as_uuid())
            .collect()
        };

        let mut stopping: Vec<Uuid> = Vec::new();
        let mut adopt: Vec<Uuid> = Vec::new();
        for row in &candidates {
            if row
                .workspace_id
                .is_some_and(|id| stopped.contains(&id.as_uuid()))
            {
                stopping.push(row.id.as_uuid());
            } else {
                adopt.push(row.id.as_uuid());
            }
        }

        if !stopping.is_empty() {
            // 3. The stopped candidates' running steps, read under the run locks: (a) every one
            // plainly, then (b) the ones no other transaction holds, locked. A step (a) saw and
            // (b) skipped is held elsewhere, and defers its run.
            let running = sqlx::query!(
                r#"
                SELECT id     AS "id: StepId",
                       run_id AS "run_id: RunId"
                  FROM run_step WHERE run_id = ANY($1::uuid[]) AND status = 'running'
                "#,
                &stopping,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let held: BTreeSet<Uuid> = sqlx::query_scalar!(
                r#"
                SELECT id AS "id: StepId"
                  FROM run_step WHERE run_id = ANY($1::uuid[]) AND status = 'running'
                 ORDER BY run_id, id
                   FOR NO KEY UPDATE SKIP LOCKED
                "#,
                &stopping,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .into_iter()
            .map(|step| step.as_uuid())
            .collect();
            let deferred: BTreeSet<Uuid> = running
                .iter()
                .filter(|step| !held.contains(&step.id.as_uuid()))
                .map(|step| step.run_id.as_uuid())
                .collect();
            for run in &deferred {
                tracing::debug!(
                    run = %run,
                    "a stopped workspace's run is deferred: a step is locked"
                );
            }
            let settle: Vec<Uuid> = stopping
                .into_iter()
                .filter(|run| !deferred.contains(run))
                .collect();
            let steps: Vec<Uuid> = running
                .iter()
                .filter(|step| settle.contains(&step.run_id.as_uuid()))
                .map(|step| step.id.as_uuid())
                .collect();

            // 4. Settle: the steps, then the runs.
            if !steps.is_empty() {
                sqlx::query!(
                    "UPDATE run_step SET status = 'stopped' WHERE id = ANY($1::uuid[]) AND status = 'running'",
                    &steps,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
            if !settle.is_empty() {
                sqlx::query!(
                    "UPDATE run SET status = 'stopped', lease_owner = NULL, lease_expires_at = clock_timestamp() \
                      WHERE id = ANY($1::uuid[]) AND status = 'running'",
                    &settle,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
        }

        // 5. Adopt.
        let adopted = if adopt.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as!(
                Run,
                r#"
                WITH swept AS (
                    UPDATE run r
                       SET lease_owner      = $2,
                           lease_box_id     = $1,
                           lease_expires_at = clock_timestamp() + $3::bigint * interval '1 microsecond'
                     WHERE r.id = ANY($4::uuid[])
                 RETURNING r.*
                )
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
                  FROM swept
                 ORDER BY queued_at, id
                "#,
                box_id.as_uuid(),
                owner,
                ttl,
                &adopt,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
        };

        // 6. Commit.
        tx.commit().await.map_err(map_sqlx)?;
        Ok(adopted)
    }

    /// Plan D87: the lease of a run that is ours or free, in one compare-and-set `UPDATE`.
    ///
    /// Expiry is judged, and the new one stamped, by `clock_timestamp()` (MOD-40 plan D10). Under
    /// READ COMMITTED a take that waits on another's row lock re-evaluates its `WHERE` against the
    /// committed row, and `clock_timestamp()` is volatile, so the re-check reads the clock after
    /// the wait (`pg_criteria.rs::two_takes_of_one_released_lease_admit_one`).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read.
    /// [`StoreError::NotFound`] `{ entity: "run" }` when there is no such run at all, told apart
    /// from "not takeable" by the follow-up read [`WriteStore::refresh_lease`] uses.
    pub(super) async fn take_lease_impl(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = lease_ttl_micros(ttl)?;
        let moved = sqlx::query!(
            "UPDATE run \
                SET lease_owner      = $3, \
                    lease_box_id     = $2, \
                    lease_expires_at = clock_timestamp() + $4::bigint * interval '1 microsecond' \
              WHERE id = $1 \
                AND status IN ('running','awaiting_approval') \
                AND executing_box_id = $2 \
                AND (lease_owner = $3 OR lease_owner IS NULL \
                     OR lease_expires_at IS NULL OR lease_expires_at <= clock_timestamp())",
            run.as_uuid(),
            box_id.as_uuid(),
            owner,
            ttl,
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

    /// Plan D139: gives a lease back, in one compare-and-set `UPDATE` that clears the owner.
    ///
    /// Clearing `lease_owner` is what lets this process's own sweep adopt the run (plan D88 skips
    /// only a row whose owner is the sweeper). A heartbeat `UPDATE` that commits after this one
    /// filters on `lease_owner = $2` and so matches no row. The expiry is `clock_timestamp()`, so
    /// the lease reads as lapsed at once by every process's comparison (MOD-40 plan D10).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }` when there is no such run at all, told apart
    /// from "not ours" by the follow-up read [`WriteStore::refresh_lease`] uses.
    pub(super) async fn release_lease_impl(&self, run: RunId, owner: Uuid) -> Result<bool> {
        let moved = sqlx::query!(
            "UPDATE run SET lease_owner = NULL, lease_expires_at = clock_timestamp() \
              WHERE id = $1 AND lease_owner = $2",
            run.as_uuid(),
            owner,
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

    /// MOD-125 D4: the upsert on `workspace_stop`'s key that only escalates `graceful -> forced`,
    /// in one transaction.
    ///
    /// The workspace and the user are read first, explicitly: the no-op conflict path writes no
    /// row and so takes no foreign-key check, and without the user read an unknown `by` over a
    /// stored row would be answered `Ok` here and `Constraint` by `MemStore`. `ON CONFLICT DO
    /// UPDATE ... WHERE` returns no row when its `WHERE` is false, so the stored row is then read
    /// back; the conflict locked it, so the read sees what the upsert decided on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "workspace" }`; [`StoreError::Constraint`] for an
    /// unknown user.
    pub(super) async fn stop_workspace_impl(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<WorkspaceStop> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let known = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM workspace WHERE id = $1"#,
            workspace.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .is_some();
        if !known {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            });
        }
        let user = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM app_user WHERE id = $1"#,
            by.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .is_some();
        if !user {
            return Err(StoreError::Constraint(references_no_row(
                "workspace_stop.requested_by",
                by,
                "app_user",
            )));
        }

        let written = sqlx::query_as!(
            WorkspaceStop,
            r#"
            INSERT INTO workspace_stop AS ws (workspace_id, mode, requested_by, requested_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (workspace_id) DO UPDATE
               SET mode         = 'forced',
                   requested_by = EXCLUDED.requested_by,
                   requested_at = EXCLUDED.requested_at
             WHERE ws.mode = 'graceful' AND EXCLUDED.mode = 'forced'
            RETURNING workspace_id AS "workspace_id: WorkspaceId",
                      mode         AS "mode: StopMode",
                      requested_by AS "requested_by: UserId",
                      requested_at
            "#,
            workspace.as_uuid(),
            mode.as_str(),
            by.as_uuid(),
            at,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stored = match written {
            Some(row) => row,
            None => sqlx::query_as!(
                WorkspaceStop,
                r#"
                    SELECT workspace_id AS "workspace_id: WorkspaceId",
                           mode         AS "mode: StopMode",
                           requested_by AS "requested_by: UserId",
                           requested_at
                      FROM workspace_stop WHERE workspace_id = $1
                    "#,
                workspace.as_uuid(),
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?,
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(stored)
    }

    /// MOD-125 D4: the workspace's stop record, read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn workspace_stop_impl(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Option<WorkspaceStop>> {
        sqlx::query_as!(
            WorkspaceStop,
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId",
                   mode         AS "mode: StopMode",
                   requested_by AS "requested_by: UserId",
                   requested_at
              FROM workspace_stop WHERE workspace_id = $1
            "#,
            workspace.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-125 M4 D4: the workspace's runs that are not terminal, whole rows as
    /// [`ReadStore::run`](htui_core::store::ReadStore::run) reads them, in `(queued_at, id)` order,
    /// served by `idx_run_workspace_status` (`0019_stop_runs.sql`). Read on the pool.
    ///
    /// MOD-136 S5: not a coordinator turn. A workspace stop never stops one, so neither
    /// `htui stop --wait` nor the stop report has any business listing it.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn workspace_live_runs_impl(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<Run>> {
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
              FROM run
             WHERE workspace_id = $1
               AND status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
               AND kind <> 'coordinator'
             ORDER BY queued_at, id
            "#,
            workspace.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-116 M1 D3: one query on the pool, every `workspace` row `LEFT JOIN`ed to its unfinished
    /// runs (served by `idx_run_workspace_status`, `0019_stop_runs.sql`, or one scan of `run`) and
    /// its `workspace_stop` row (its primary key, so `s.*` depends on the `GROUP BY`). A stop is read
    /// only when its three columns are all present. MOD-136 S5: a coordinator turn is not counted
    /// (see [`Self::workspace_live_runs_impl`]).
    ///
    /// # Errors
    ///
    /// The backend's own failures; [`StoreError::Backend`] for a count past `u32::MAX`.
    pub(super) async fn workspace_run_counts_impl(&self) -> Result<Vec<WorkspaceRunCounts>> {
        let rows = sqlx::query!(
            r#"
            SELECT w.id AS "workspace_id!: WorkspaceId",
                   COUNT(r.id) FILTER (WHERE r.status = 'queued')            AS "queued!",
                   COUNT(r.id) FILTER (WHERE r.status = 'running')           AS "running!",
                   COUNT(r.id) FILTER (WHERE r.status = 'awaiting_approval') AS "awaiting_approval!",
                   COUNT(r.id) FILTER (WHERE r.status = 'stopped')           AS "stopped!",
                   COUNT(r.id) FILTER (WHERE r.status = 'waiting')           AS "waiting!",
                   s.mode         AS "mode?: StopMode",
                   s.requested_by AS "requested_by?: UserId",
                   s.requested_at AS "requested_at?"
              FROM workspace w
              LEFT JOIN run r ON r.workspace_id = w.id
                             AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
                             AND r.kind <> 'coordinator'
              LEFT JOIN workspace_stop s ON s.workspace_id = w.id
             GROUP BY w.id, s.workspace_id
             ORDER BY w.id
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let count = |value: i64, status: &str| {
            u32::try_from(value).map_err(|_| {
                StoreError::Backend(format!(
                    "workspace_run_counts: {value} {status} runs do not fit a u32"
                ))
            })
        };
        rows.into_iter()
            .map(|row| {
                let stop = match (row.mode, row.requested_by, row.requested_at) {
                    (Some(mode), Some(requested_by), Some(requested_at)) => Some(WorkspaceStop {
                        workspace_id: row.workspace_id,
                        mode,
                        requested_by,
                        requested_at,
                    }),
                    _ => None,
                };
                Ok(WorkspaceRunCounts {
                    workspace_id: row.workspace_id,
                    queued: count(row.queued, "queued")?,
                    running: count(row.running, "running")?,
                    awaiting_approval: count(row.awaiting_approval, "awaiting_approval")?,
                    stopped: count(row.stopped, "stopped")?,
                    waiting: count(row.waiting, "waiting")?,
                    stop,
                })
            })
            .collect()
    }

    /// MOD-125 D4: one `DELETE`; zero rows are told apart from an unknown workspace by one
    /// follow-up read, as [`WriteStore::refresh_lease`] tells its zero rows apart.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "workspace" }`.
    pub(super) async fn resume_workspace_impl(&self, workspace: WorkspaceId) -> Result<bool> {
        let deleted = sqlx::query!(
            "DELETE FROM workspace_stop WHERE workspace_id = $1",
            workspace.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if deleted == 1 {
            return Ok(true);
        }
        let exists = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM workspace WHERE id = $1"#,
            workspace.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .is_some();
        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            })
        }
    }

    /// MOD-125 D7: the compare-and-set `running -> stopped`, in one transaction that locks the
    /// run's `running` steps **before** the run (MOD-77 D1's step → run order, which `park_step`
    /// and `upsert_step_tree` take; the reverse could deadlock against them,
    /// `pg_criteria.rs::stop_run_takes_the_steps_first`).
    ///
    /// The first read is unlocked and only decides the early exit (unknown run, not running, not
    /// ours), which takes no lock. The steps are then locked `FOR NO KEY UPDATE`, which waits,
    /// since the run is ours; the run is re-checked under its own lock, and a run that is no
    /// longer running or ours rolls back as `false`, and so does one with a pending cancel
    /// (MOD-125 M2 R1). The lease is released as [`WriteStore::release_lease`] releases it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    pub(super) async fn stop_run_impl(&self, run: RunId, owner: Uuid) -> Result<bool> {
        // MOD-125 M2 R1 (review M-1): pinned at `READ COMMITTED`, so the pending-cancel read
        // after the run's lock sees a `request_cancel` that committed while this waited on it.
        let mut tx = super::super::relay::begin_read_committed(&self.pool).await?;
        let seen = sqlx::query!(
            r#"SELECT status AS "status: RunStatus", lease_owner AS "lease_owner?" FROM run WHERE id = $1"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if seen.status != RunStatus::Running || seen.lease_owner != Some(owner) {
            return Ok(false);
        }

        let steps = sqlx::query_scalar!(
            r#"SELECT id AS "id: StepId" FROM run_step WHERE run_id = $1 AND status = 'running' ORDER BY id FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let locked = sqlx::query!(
            r#"SELECT status AS "status: RunStatus", lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if locked.status != RunStatus::Running || locked.lease_owner != Some(owner) {
            return Ok(false);
        }
        // MOD-125 M2 R1 (review M-1): a pending cancel wins (D4). `request_cancel` share-locks
        // the run, so its row is either committed before the lock above was granted (and read
        // here) or written once this commits, on the stopped run (MOD-125 M3 D6).
        let cancel_pending = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if cancel_pending {
            return Ok(false);
        }

        let steps: Vec<Uuid> = steps.into_iter().map(|id| id.as_uuid()).collect();
        sqlx::query!(
            "UPDATE run_step SET status = 'stopped' WHERE id = ANY($1::uuid[]) AND status = 'running'",
            &steps,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        sqlx::query!(
            "UPDATE run SET status = 'stopped', lease_owner = NULL, lease_expires_at = clock_timestamp() WHERE id = $1",
            run.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-125 M3 D1: the box's stopped runs with no `workspace_stop` row for their workspace;
    /// `NOT EXISTS` over a `NULL` workspace matches nothing, so a run without one is listed.
    /// Served by `idx_run_stopped_box` (`0037_stopped_run_index.sql`, M4), partial on this read's
    /// `status = 'stopped'` and keyed on `executing_box_id`. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn pending_resumes_impl(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"
            SELECT r.id AS "id: RunId"
              FROM run r
             WHERE r.status = 'stopped' AND r.executing_box_id = $1
               AND NOT EXISTS (SELECT 1 FROM workspace_stop ws
                                WHERE ws.workspace_id = r.workspace_id)
             ORDER BY r.queued_at, r.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-125 M3 D2: the compare-and-set `stopped -> running` that takes the lease, in one
    /// `READ COMMITTED` transaction in `claim_run`'s order: the run `FOR NO KEY UPDATE` (status and
    /// box), then the stop row `FOR SHARE`, so a racing `resume_workspace` (`DELETE`) or
    /// escalation waits for this decision and a stop inserted after the read is ordered after the
    /// resume (the run is then `running` under `owner`'s lease, and `pending_stops` lists it);
    /// then the pending-cancel read, which sees a `request_cancel` that committed while this
    /// waited on the run (its `FOR SHARE` of the run conflicts with this lock). No step moves.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read;
    /// [`StoreError::NotFound`] `{ entity: "run" }`, the first read.
    pub(super) async fn resume_run_impl(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = super::super::relay::begin_read_committed(&self.pool).await?;
        let locked = sqlx::query!(
            r#"SELECT status           AS "status: RunStatus",
                      executing_box_id AS "executing_box_id: BoxId",
                      workspace_id     AS "workspace_id: WorkspaceId"
                 FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        // An early return drops `tx`, which rolls back: nothing was written.
        if locked.status != RunStatus::Stopped || locked.executing_box_id != Some(box_id) {
            return Ok(false);
        }
        if let Some(workspace) = locked.workspace_id {
            let stopped = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM workspace_stop WHERE workspace_id = $1 FOR SHARE"#,
                workspace.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
            if stopped {
                return Ok(false);
            }
        }
        let cancel_pending = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if cancel_pending {
            return Ok(false);
        }
        sqlx::query!(
            "UPDATE run \
                SET status           = 'running', \
                    lease_owner      = $2, \
                    lease_box_id     = $3, \
                    lease_expires_at = clock_timestamp() + $4::bigint * interval '1 microsecond' \
              WHERE id = $1",
            run.as_uuid(),
            owner,
            box_id.as_uuid(),
            ttl,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-125 M3 D2, D6: the compare-and-set `stopped -> cancelled` in one `READ COMMITTED`
    /// transaction, in `stop_run`'s order: an unlocked read decides `NotFound` and the early exit;
    /// the run's unsettled steps are locked `FOR NO KEY UPDATE` before the run; the run is
    /// re-checked under its own lock (a racing `resume_run` that committed first is seen as
    /// `running`, and answers `false`); then the steps and the run move, the run's pending cancel
    /// is applied, its open windows close and its pending follow-ups are refused with
    /// [`FOLLOW_UP_RUN_CANCELLED`](htui_core::model::FOLLOW_UP_RUN_CANCELLED).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    pub(super) async fn cancel_stopped_run_impl(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        cancel_parked_run(&self.pool, run, RunStatus::Stopped, box_id, at).await
    }

    /// MOD-143 T3: the live `parent` links into `parent` (`close_out_checklist`'s join), each
    /// child projected as [`ReadStore::items`](htui_core::store::ReadStore::items) projects it
    /// (`lr` its latest non-cancelled graph run, `ll` that run's landing), by `item.id`. Read on
    /// the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn item_children_impl(
        &self,
        parent: ItemId,
    ) -> Result<Vec<htui_core::model::ItemSummary>> {
        sqlx::query_as!(
            htui_core::model::ItemSummary,
            r#"
            SELECT i.id            AS "id: ItemId",
                   i.project_id    AS "project_id: ProjectId",
                   i.kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   i.key           AS "key!",
                   i.key_prefix,
                   i.key_number,
                   i.title,
                   i.status        AS "status: htui_core::model::Status",
                   i.priority,
                   i.required_tags,
                   i.updated_at,
                   i.touched_paths,
                   lr.status       AS "latest_run_status?: htui_core::model::RunStatus",
                   ll.landing      AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM item_link l
              JOIN item i ON i.id = l.from_item_id
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              LEFT JOIN LATERAL (
                    SELECT CASE WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id AND g.state = 'refused')
                                THEN 'refused'
                                WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id
                                                AND g.state NOT IN ('landed', 'pr_merged'))
                                THEN 'pending' END AS landing
                   ) ll ON true
             WHERE l.to_item_id = $1 AND l.kind = 'parent' AND l.deleted_at IS NULL
             ORDER BY i.id
            "#,
            parent.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-143 T3: every run whose `parent_run_id` is `parent`, whole rows as
    /// [`ReadStore::run`](htui_core::store::ReadStore::run) reads them, in `(queued_at, id)`
    /// order, served by `idx_run_parent_run` (`0052_subgraph_nodes.sql`). Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn child_runs_impl(&self, parent: RunId) -> Result<Vec<Run>> {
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
              FROM run
             WHERE parent_run_id = $1
             ORDER BY queued_at, id
            "#,
            parent.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-143 T3: the compare-and-set `running -> waiting` in one `READ COMMITTED` transaction.
    /// The run is locked `FOR NO KEY UPDATE` first (no step moves, so no step lock comes before
    /// it); `request_cancel` share-locks the run, so the pending-cancel read after the lock sees a
    /// cancel that committed while this waited (the cancel wins, as in `stop_run`). The lease is
    /// released as [`WriteStore::release_lease`] releases it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    pub(super) async fn wait_run_impl(&self, run: RunId, owner: Uuid) -> Result<bool> {
        let mut tx = super::super::relay::begin_read_committed(&self.pool).await?;
        let locked = sqlx::query!(
            r#"SELECT status AS "status: RunStatus", lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        // An early return drops `tx`, which rolls back: nothing was written.
        if locked.status != RunStatus::Running || locked.lease_owner != Some(owner) {
            return Ok(false);
        }
        let cancel_pending = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if cancel_pending {
            return Ok(false);
        }
        sqlx::query!(
            "UPDATE run SET status = 'waiting', lease_owner = NULL, lease_expires_at = clock_timestamp() WHERE id = $1",
            run.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-143 T3: the box's waiting runs with no live child and no `workspace_stop` row for
    /// their workspace (`NOT EXISTS` over a `NULL` workspace matches nothing, so a run without
    /// one passes), in `(queued_at, id)` order. Served by `idx_run_waiting_box`
    /// (`0052_subgraph_nodes.sql`), partial on `status = 'waiting'` and keyed on
    /// `executing_box_id`; the child probe by `idx_run_parent_run`. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn pending_wakes_impl(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"
            SELECT r.id AS "id: RunId"
              FROM run r
             WHERE r.status = 'waiting' AND r.executing_box_id = $1
               AND NOT EXISTS (SELECT 1 FROM run c
                                WHERE c.parent_run_id = r.id
                                  AND c.status NOT IN ('done', 'failed', 'cancelled'))
               AND NOT EXISTS (SELECT 1 FROM workspace_stop ws
                                WHERE ws.workspace_id = r.workspace_id)
             ORDER BY r.queued_at, r.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-143 T3: the wake's admission in one `READ COMMITTED` transaction: the run `FOR NO KEY
    /// UPDATE`, then the box `FOR UPDATE` (as `claim_run` locks it, so two wakes, or a wake and a
    /// claim, of one box count its slots one after the other), then the claimability reads (the
    /// live-child probe and the pending cancel), then the stop row `FOR SHARE` (as `resume_run`),
    /// then `claim_run`'s slot rule. Only `Admitted` writes: `waiting -> running` with the lease
    /// as `take_lease` writes it.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read;
    /// [`StoreError::NotFound`] for an unknown run (`"run"`), then box (`"box"`).
    pub(super) async fn wake_run_impl(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = super::super::relay::begin_read_committed(&self.pool).await?;
        let locked = sqlx::query!(
            r#"SELECT status           AS "status: RunStatus",
                      executing_box_id AS "executing_box_id: BoxId",
                      workspace_id     AS "workspace_id: WorkspaceId"
                 FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        let settings = sqlx::query_scalar!(
            "SELECT settings FROM box WHERE id = $1 FOR UPDATE",
            box_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "box",
            id: box_id.to_string(),
        })?;
        // An early return drops `tx`, which rolls back: nothing was written.
        if locked.status != RunStatus::Waiting || locked.executing_box_id != Some(box_id) {
            return Ok(Claim::NotClaimable);
        }
        let blocked = sqlx::query!(
            r#"SELECT EXISTS (SELECT 1 FROM run
                               WHERE parent_run_id = $1
                                 AND status NOT IN ('done', 'failed', 'cancelled'))
                      AS "child_live!",
                      EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "cancel_pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if blocked.child_live || blocked.cancel_pending {
            return Ok(Claim::NotClaimable);
        }
        if let Some(workspace) = locked.workspace_id {
            let stopped = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM workspace_stop WHERE workspace_id = $1 FOR SHARE"#,
                workspace.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
            if stopped {
                return Ok(Claim::WorkspaceStopped { workspace });
            }
        }
        if let Some(full) = slot_full(&mut tx, box_id, settings).await? {
            return Ok(full);
        }
        sqlx::query!(
            "UPDATE run \
                SET status           = 'running', \
                    lease_owner      = $2, \
                    lease_box_id     = $3, \
                    lease_expires_at = clock_timestamp() + $4::bigint * interval '1 microsecond' \
              WHERE id = $1",
            run.as_uuid(),
            owner,
            box_id.as_uuid(),
            ttl,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Claim::Admitted)
    }

    /// MOD-143 T3: [`WriteStore::cancel_stopped_run`]'s body over `waiting` (`cancel_parked_run`).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    pub(super) async fn cancel_waiting_run_impl(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        cancel_parked_run(&self.pool, run, RunStatus::Waiting, box_id, at).await
    }

    /// MOD-125 M2 D1: starts from `workspace_stop` (one row per stopped workspace) and joins
    /// `run` on `idx_run_workspace_status` (`0019_stop_runs.sql:37`); no index covers
    /// `lease_owner`, so the stop rows are the narrow side. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    pub(super) async fn pending_stops_impl(&self, owner: Uuid) -> Result<Vec<PendingStop>> {
        sqlx::query_as!(
            PendingStop,
            r#"
            SELECT r.id    AS "run: RunId",
                   ws.mode AS "mode: StopMode"
              FROM workspace_stop ws
              JOIN run r ON r.workspace_id = ws.workspace_id
             WHERE r.status = 'running' AND r.lease_owner = $1
             ORDER BY r.queued_at, r.id
            "#,
            owner,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }
}

/// `claim_run`'s slot rule (§4.7), which `wake_run` shares (MOD-143 T3): the box's
/// `max_concurrent_items` (its own setting, else the app row, else the default) against its
/// `running` runs alone. `Some(SlotFull)` when no slot is free. Read inside the caller's
/// transaction, after it locked the box row.
pub(super) async fn slot_full(
    conn: &mut PgConnection,
    box_id: BoxId,
    settings: Value,
) -> Result<Option<Claim>> {
    let limit = match serde_json::from_value::<BoxSettings>(settings)
        .ok()
        .and_then(|settings| settings.max_concurrent_items)
    {
        Some(limit) => limit,
        None => {
            sqlx::query_scalar!("SELECT value FROM app_setting WHERE key = 'max_concurrent_items'")
                .fetch_optional(&mut *conn)
                .await
                .map_err(map_sqlx)?
                .and_then(|value| value.as_u64())
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(DEFAULT_MAX_CONCURRENT_ITEMS)
        }
    };
    let running = sqlx::query_scalar!(
        "SELECT COUNT(*) FROM run WHERE executing_box_id = $1 AND status = 'running'",
        box_id.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .unwrap_or(0);
    let running = rows(running);
    Ok((running >= u64::from(limit)).then_some(Claim::SlotFull { running, limit }))
}

/// MOD-125 M3 D2, D6 and MOD-143 T3: the compare-and-set `from -> cancelled` of a parked,
/// lease-less run (`stopped` or `waiting`) that [`WriteStore::cancel_stopped_run`] and
/// [`WriteStore::cancel_waiting_run`] share, in one `READ COMMITTED` transaction in `stop_run`'s
/// order: an unlocked read decides `NotFound` and the early exit; the run's unsettled steps are
/// locked `FOR NO KEY UPDATE` before the run; the run is re-checked under its own lock (a racing
/// `resume_run` or `wake_run` that committed first is seen as `running`, and answers `false`);
/// then the steps and the run move, the run's pending cancel is applied, its open windows close
/// and its pending follow-ups are refused with
/// [`FOLLOW_UP_RUN_CANCELLED`](htui_core::model::FOLLOW_UP_RUN_CANCELLED).
///
/// # Errors
///
/// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
pub(super) async fn cancel_parked_run(
    pool: &sqlx::PgPool,
    run: RunId,
    from: RunStatus,
    box_id: Option<BoxId>,
    at: DateTime<Utc>,
) -> Result<bool> {
    let mut tx = super::super::relay::begin_read_committed(pool).await?;
    let seen = sqlx::query!(
        r#"SELECT status AS "status: RunStatus", executing_box_id AS "executing_box_id: BoxId" FROM run WHERE id = $1"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run",
        id: run.to_string(),
    })?;
    if seen.status != from || seen.executing_box_id != box_id {
        return Ok(false);
    }

    let steps = sqlx::query_scalar!(
        r#"SELECT id AS "id: StepId" FROM run_step
            WHERE run_id = $1 AND status NOT IN ('done', 'cancelled', 'superseded')
            ORDER BY id FOR NO KEY UPDATE"#,
        run.as_uuid(),
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(map_sqlx)?;

    let locked = sqlx::query!(
        r#"SELECT status AS "status: RunStatus", executing_box_id AS "executing_box_id: BoxId" FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
        run.as_uuid(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    if locked.status != from || locked.executing_box_id != box_id {
        return Ok(false);
    }

    let steps: Vec<Uuid> = steps.into_iter().map(|id| id.as_uuid()).collect();
    sqlx::query!(
        "UPDATE run_step SET status = 'cancelled', finished_at = COALESCE(finished_at, $2) \
          WHERE id = ANY($1::uuid[]) AND status NOT IN ('done', 'cancelled', 'superseded')",
        &steps,
        at,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    sqlx::query!(
        "UPDATE run SET status = 'cancelled', finished_at = COALESCE(finished_at, $2) \
          WHERE id = $1",
        run.as_uuid(),
        at,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    super::super::relay::close_cancelled_run_relay(&mut tx, run).await?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(true)
}
