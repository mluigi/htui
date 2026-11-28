//! The `queue` topic of `read`.

use super::*;

impl PgStore {
    /// How many runs of the scope are on the top bar's count
    /// ([`RunStatus::on_top_bar`](htui_core::model::RunStatus::on_top_bar), MOD-125 D2). A
    /// coordinator turn (MOD-136 S5) does not count, though a free-standing chat run does:
    /// `WaitingView::working` leaves it out the same way.
    ///
    /// The status list is written out because `query!` needs a literal; the unit test below
    /// asserts it (`TOP_BAR_RUN_STATUSES`) against `RunStatus::ALL`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn active_runs(&self, scope: &Scope) -> Result<usize> {
        if scope.is_empty() {
            return Ok(0);
        }
        let projects = project_uuids(scope);
        let count = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!" FROM run
             WHERE project_id = ANY($1)
               AND status IN ('queued','running','awaiting_approval','waiting')
               AND kind <> 'coordinator'
            "#,
            &projects[..],
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;

        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// The scope's ready items this box can actually take: §7.4's readiness, then `R-ORCH-10`'s
    /// capability half - `required_tags` a subset of the box's `probed_tags ∪ declared_tags`.
    ///
    /// The readiness conjunct is [`items`](ReadStore::items)' own (MOD-144: `open`, no
    /// non-cancelled graph run, every live `blocked_by` target released), so every projected
    /// `latest_run_status` is `None`; copied rather than shared
    /// because `ItemFilter` has no field for a box and this predicate is the machine's vocabulary,
    /// not the caller's; the ordering is the queue's (MOD-12 D4, ANA-2 criterion 22):
    /// `priority DESC, created_at`, the id breaking a tie, and **not** the Backlog's display order.
    /// The Backlog's "ready here" view keeps display order through `items`
    /// (`htui::store_worker::read_items`). The capability half is `NOT EXISTS (... t <> ALL (...))`,
    /// which is `<@` spelled so that the tag list drives it.
    ///
    /// The two `COALESCE`s are the unknown-box case and are **not** decoration: the `LEFT JOIN`
    /// leaves both arrays `NULL` when $2 names no box, `t <> ALL (NULL)` is `NULL` rather than
    /// true, the `WHERE` inside `EXISTS` does not hold, and every item - tagged or not - would come
    /// back ready. With `'{}'` in their place `t <> ALL ('{}')` is true, so a tagged item is
    /// excluded and an untagged one has nothing to unnest. That is `MemStore`'s empty
    /// `box_capabilities` for an unknown box, in SQL, and it is what the parity case caught.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn ready_items(&self, scope: &Scope, box_id: BoxId) -> Result<Vec<ItemSummary>> {
        if scope.is_empty() {
            return Ok(Vec::new()); // `= ANY('{}')` is false for every row; skip the round trip.
        }
        let projects = project_uuids(scope);

        sqlx::query_as!(
            ItemSummary,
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
                   -- A ready item has no non-cancelled graph run, so no landing (MOD-133 M2 E3).
                   NULL::text      AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM item i LEFT JOIN box b ON b.id = $2
              LEFT JOIN LATERAL (
                    SELECT r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
             WHERE i.project_id = ANY($1)
               AND i.status = 'open'
               AND lr.status IS NULL
               AND NOT EXISTS (
                        SELECT 1 FROM item_link l JOIN item t ON t.id = l.to_item_id
                         WHERE l.from_item_id = i.id AND l.kind = 'blocked_by'
                           AND l.deleted_at IS NULL AND t.status <> 'closed'
                           -- MOD-133 D7: released = closed, or a latest graph run `done` with every
                           -- integration record landed (none, every `local` run, counts as landed).
                           AND NOT EXISTS (
                               SELECT 1 FROM (SELECT tr.id, tr.status FROM run tr
                                               WHERE tr.item_id = t.id AND tr.kind = 'graph'
                                                 AND tr.status <> 'cancelled'
                                               ORDER BY tr.queued_at DESC, tr.id DESC
                                               LIMIT 1) lt
                                WHERE lt.status = 'done'
                                  AND NOT EXISTS (
                                       SELECT 1 FROM integration g
                                        WHERE g.run_id = lt.id
                                          AND g.state NOT IN ('landed', 'pr_merged'))))
               AND NOT EXISTS (
                        SELECT 1 FROM UNNEST(i.required_tags) t
                         WHERE t <> ALL (COALESCE(b.probed_tags, '{}')
                                      || COALESCE(b.declared_tags, '{}')))
             ORDER BY i.priority DESC, i.created_at, i.id
            "#,
            &projects[..],
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The `required_tags` of one item the box has neither probed nor declared, in byte order:
    /// what the Backlog renders beside an item it cannot start here (`R-ORCH-10`).
    ///
    /// Unlike [`ready_items`](PgStore::ready_items) this one **refuses** an unknown id, and the
    /// item is looked up first: an empty answer has to mean "this box can take it", so "no such
    /// box" cannot be spelled the same way. The two `SELECT 1` probes run only when the main
    /// statement returns nothing, which is also the answer when every tag is covered - so the cost
    /// falls on the boring path, and `CROSS JOIN` needs no outer-join semantics.
    ///
    /// `COLLATE "C"` because the documented order is bytes: `MemStore` sorts `as_bytes()`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown item (`"item"`) or box (`"box"`), the item first.
    pub async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        let missing = sqlx::query_scalar!(
            r#"
            SELECT DISTINCT t COLLATE "C" AS "tag!"
              FROM item i CROSS JOIN box b, UNNEST(i.required_tags) t
             WHERE i.id = $1 AND b.id = $2
               AND t <> ALL (b.probed_tags || b.declared_tags)
             ORDER BY 1
            "#,
            item.as_uuid(),
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if !missing.is_empty() {
            return Ok(missing);
        }

        if sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", item.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_none()
        {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        }
        if sqlx::query_scalar!("SELECT 1 FROM box WHERE id = $1", box_id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_none()
        {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        }
        Ok(missing)
    }

    /// MOD-12 M3 review R1 M2: [`missing_tags`](PgStore::missing_tags) for many items in one
    /// statement, keyed by item, so the queue overlay's refresh costs one round trip, not one per
    /// row. Each known item maps to exactly what `missing_tags` answers for it: the same predicate
    /// and `COLLATE "C"` order, per item in an `ARRAY` subquery (empty when the box covers every
    /// tag). An unknown item, which `missing_tags` refuses, is left out, so one item deleted under
    /// the overlay costs only its own row. The box probe runs only when the statement returns no
    /// row, which an unknown box always does.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "box" }` for an unknown box; otherwise whatever the
    /// driver reports, through [`map_sqlx`].
    pub async fn missing_tags_of(
        &self,
        items: &[ItemId],
        box_id: BoxId,
    ) -> Result<BTreeMap<ItemId, Vec<String>>> {
        let ids: Vec<Uuid> = items.iter().map(|item| item.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"
            SELECT i.id AS "item_id!: ItemId",
                   ARRAY(SELECT DISTINCT t COLLATE "C"
                           FROM UNNEST(i.required_tags) t
                          WHERE t <> ALL (b.probed_tags || b.declared_tags)
                          ORDER BY 1) AS "tags!"
              FROM item i CROSS JOIN box b
             WHERE i.id = ANY($1) AND b.id = $2
            "#,
            &ids[..],
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if rows.is_empty()
            && sqlx::query_scalar!("SELECT 1 FROM box WHERE id = $1", box_id.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_none()
        {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        }
        Ok(rows
            .into_iter()
            .map(|row| (row.item_id, row.tags))
            .collect())
    }

    /// How many runs hold a slot on one box: §4.7's admission count, which is `running` **and**
    /// `awaiting_approval` and not `queued` - a queued run occupies nothing yet.
    ///
    /// Distinct from [`active_runs`](PgStore::active_runs), which counts a scope's live runs for
    /// the top bar and does count `queued`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn active_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        let count = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM run
             WHERE executing_box_id = $1 AND status IN ('running','awaiting_approval')
            "#,
            box_id.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// The `queued` runs this box drives, `(id, queued_at)` by `(queued_at, id)` (MOD-41 plan
    /// D11; MOD-130 M3 D8: keyed on `COALESCE(executing_box_id, target_box_id)`, so a child-box
    /// run is its driver's). No index covers the predicate; a per-user table scanned every 5 s is
    /// accepted (R-6, MOD-130 M3 P10). MOD-125 M2 D8: less the queued runs of a stopped
    /// workspace (they hold no slot and cannot be claimed until the resume); a run without a
    /// workspace makes the subquery empty, so it stays.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn queued_runs_on_box(&self, box_id: BoxId) -> Result<Vec<(RunId, DateTime<Utc>)>> {
        let rows = sqlx::query!(
            r#"
            SELECT id AS "id: RunId", queued_at
              FROM run
             WHERE COALESCE(executing_box_id, target_box_id) = $1 AND status = 'queued'
               AND NOT EXISTS (SELECT 1 FROM workspace_stop ws WHERE ws.workspace_id = run.workspace_id)
             ORDER BY queued_at, id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| (row.id, row.queued_at))
            .collect())
    }

    /// MOD-12 D4, M3 D2: `box_id`'s queue entries in queue order, `position NULLS LAST, priority
    /// DESC, created_at, id`: `admission_order`'s order over every entry, ready or not. Each
    /// carries its item's project (D5). [`PgStore::move_queue_entry`] re-reads with this literal,
    /// byte for byte, so the two share one `.sqlx` entry.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn queue_entries(&self, box_id: BoxId) -> Result<Vec<QueueEntry>> {
        sqlx::query_as!(
            QueueEntry,
            r#"
            SELECT e.item_id    AS "item_id: ItemId",
                   i.project_id AS "project_id: ProjectId",
                   e.box_id     AS "box_id: BoxId",
                   e.workspace_id AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by  AS "queued_by: UserId"
              FROM queue_entry e JOIN item i ON i.id = e.item_id
             WHERE e.box_id = $1
             ORDER BY e.position NULLS LAST, i.priority DESC, i.created_at, i.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M3 D6: `box_id`'s entries in queue order (D2), each with its item's key, title,
    /// status, priority and `created_at`, its latest graph run (target hostname; driving box,
    /// `COALESCE(executing_box_id, target_box_id)`, and its hostname, MOD-130 M3 P5; parked step),
    /// its latest note and its open `blocked_by` keys. One statement.
    ///
    /// Two latest runs, told apart (MOD-144, PD6). `lr`, the latest `kind = 'graph'` run by
    /// `(queued_at, id)` **cancelled included**, feeds [`QueueRunFact`] (what the queue overlay
    /// shows of the last run, a cancel included); its parked step is its first
    /// `awaiting_approval` step by `(position, attempt, fanout_index)`. `ls`, the same with
    /// `cancelled` skipped, is `latest_run_status`, the run the item's state derives from, and
    /// its `integration` records' `CASE` is `latest_run_landing` (MOD-133 M2 E3). The
    /// blocker clause is [`ready_items`](PgStore::ready_items)' release rule verbatim (a target
    /// not `closed` whose latest graph run is not `done`), so "open blocker" and "not ready for a
    /// blocker" are one rule; `COLLATE "C"` is `MemStore`'s byte order. Keys are unique only
    /// per project and a link may cross projects, so the keys are `DISTINCT`: two open blockers
    /// keyed `FEAT-1` list it once, as `MemStore`'s set does.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn queue_rows(&self, box_id: BoxId) -> Result<Vec<QueueRow>> {
        let rows = sqlx::query!(
            r#"
            SELECT e.item_id         AS "item_id: ItemId",
                   i.project_id      AS "project_id: ProjectId",
                   e.box_id          AS "box_id: BoxId",
                   e.workspace_id    AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by       AS "queued_by: UserId",
                   i.key             AS "key!",
                   i.title,
                   i.status          AS "status: Status",
                   i.priority,
                   i.created_at,
                   lr.id             AS "run_id?: RunId",
                   lr.status         AS "run_status?: RunStatus",
                   lr.mode           AS "run_mode?: RunMode",
                   lr.target_box_id  AS "run_target?: BoxId",
                   lr.hostname       AS "run_hostname?",
                   lr.driver_box_id  AS "run_driver?: BoxId",
                   lr.driver_hostname AS "run_driver_hostname?",
                   lr.failure        AS "run_failure?",
                   lr.parked_step    AS "run_parked_step?: StepId",
                   ln.body           AS "note?",
                   COALESCE(ob.keys, '{}'::text[]) AS "blockers!",
                   ls.status         AS "latest_run_status?: RunStatus",
                   CASE WHEN EXISTS (SELECT 1 FROM integration g
                                        WHERE g.run_id = ls.id AND g.state = 'refused')
                             THEN 'refused'
                        WHEN EXISTS (SELECT 1 FROM integration g
                                      WHERE g.run_id = ls.id
                                        AND g.state NOT IN ('landed', 'pr_merged'))
                             THEN 'pending' END
                                     AS "latest_run_landing?: RunLanding"
              FROM queue_entry e
              JOIN item i ON i.id = e.item_id
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status, r.mode, r.target_box_id, tb.hostname,
                           COALESCE(r.executing_box_id, r.target_box_id) AS driver_box_id,
                           db.hostname AS driver_hostname, r.failure,
                           (SELECT s.id FROM run_step s
                             WHERE s.run_id = r.id AND s.status = 'awaiting_approval'
                             ORDER BY s.position, s.attempt, s.fanout_index
                             LIMIT 1) AS parked_step
                      FROM run r
                      LEFT JOIN box tb ON tb.id = r.target_box_id
                      LEFT JOIN box db ON db.id = COALESCE(r.executing_box_id, r.target_box_id)
                     WHERE r.item_id = i.id AND r.kind = 'graph'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) ls ON true
              LEFT JOIN LATERAL (
                    SELECT n.body FROM item_note n
                     WHERE n.item_id = i.id
                     ORDER BY n.created_at DESC, n.id DESC
                     LIMIT 1
                   ) ln ON true
              LEFT JOIN LATERAL (
                    SELECT array_agg(DISTINCT t.key COLLATE "C" ORDER BY t.key COLLATE "C") AS keys
                      FROM item_link l JOIN item t ON t.id = l.to_item_id
                     WHERE l.from_item_id = i.id AND l.kind = 'blocked_by'
                       AND l.deleted_at IS NULL AND t.status <> 'closed'
                       -- MOD-133 D7: released = closed, or a latest graph run `done` with every
                       -- integration record landed (none, every `local` run, counts as landed).
                       AND NOT EXISTS (
                           SELECT 1 FROM (SELECT tr.id, tr.status FROM run tr
                                           WHERE tr.item_id = t.id AND tr.kind = 'graph'
                                             AND tr.status <> 'cancelled'
                                           ORDER BY tr.queued_at DESC, tr.id DESC
                                           LIMIT 1) lt
                            WHERE lt.status = 'done'
                              AND NOT EXISTS (
                                   SELECT 1 FROM integration g
                                    WHERE g.run_id = lt.id
                                      AND g.state NOT IN ('landed', 'pr_merged')))
                   ) ob ON true
             WHERE e.box_id = $1
             ORDER BY e.position NULLS LAST, i.priority DESC, i.created_at, i.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let latest_run = match (
                    row.run_id,
                    row.run_status,
                    row.run_mode,
                    row.run_target,
                    row.run_driver,
                ) {
                    (
                        Some(id),
                        Some(status),
                        Some(mode),
                        Some(target_box_id),
                        Some(driver_box_id),
                    ) => Some(QueueRunFact {
                        id,
                        status,
                        mode,
                        target_box_id,
                        target_hostname: row.run_hostname,
                        driver_box_id,
                        driver_hostname: row.run_driver_hostname,
                        failure: row.run_failure,
                        parked_step: row.run_parked_step,
                    }),
                    _ => None,
                };
                QueueRow {
                    entry: QueueEntry {
                        item_id: row.item_id,
                        project_id: row.project_id,
                        box_id: row.box_id,
                        workspace_id: row.workspace_id,
                        position: row.position,
                        queued_at: row.queued_at,
                        queued_by: row.queued_by,
                    },
                    key: row.key,
                    title: row.title,
                    status: row.status,
                    priority: row.priority,
                    created_at: row.created_at,
                    latest_run,
                    latest_note: row.note,
                    open_blockers: row.blockers,
                    latest_run_status: row.latest_run_status,
                    latest_run_landing: row.latest_run_landing,
                }
            })
            .collect())
    }

    /// MOD-12 D2: `box_id`'s open batch, if any: whether its queue runs. `uq_queue_batch_open`
    /// keeps it at most one.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn open_batch_of(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        sqlx::query_as!(
            QueueBatch,
            r#"
            SELECT id            AS "id: BatchId",
                   box_id        AS "box_id: BoxId",
                   opened_at,
                   opened_by     AS "opened_by: UserId",
                   closed_at,
                   closed_reason AS "closed_reason: BatchClose"
              FROM queue_batch
             WHERE box_id = $1 AND closed_at IS NULL
            "#,
            box_id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M3 review R1 L4: `box_id`'s most recently closed batch, by `closed_at DESC, id
    /// DESC`, whatever is open now; `None` before any closed. Its `closed_reason` tells the queue
    /// overlay's header why a queue the user resumed reads paused again (a stall's drain).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn last_closed_batch(&self, box_id: BoxId) -> Result<Option<QueueBatch>> {
        sqlx::query_as!(
            QueueBatch,
            r#"
            SELECT id            AS "id: BatchId",
                   box_id        AS "box_id: BoxId",
                   opened_at,
                   opened_by     AS "opened_by: UserId",
                   closed_at,
                   closed_reason AS "closed_reason: BatchClose"
              FROM queue_batch
             WHERE box_id = $1 AND closed_at IS NOT NULL
             ORDER BY closed_at DESC, id DESC
             LIMIT 1
            "#,
            box_id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 D3, D9: the runs admitted under `batch`, `(id, status)` by `(queued_at, id)`.
    /// `run.batch_id` is not a [`Run`] field (D7), so this is the one read of batch membership.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn batch_runs(&self, batch: BatchId) -> Result<Vec<(RunId, RunStatus)>> {
        let rows = sqlx::query!(
            r#"
            SELECT id AS "id: RunId", status AS "status: RunStatus"
              FROM run
             WHERE batch_id = $1
             ORDER BY queued_at, id
            "#,
            batch.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(|row| (row.id, row.status)).collect())
    }

    /// MOD-12 (review H1): the items with a `cancelled` run under `batch`, in uuid order. The
    /// queue runner admits none of them again under that batch: a cancel sticks until a resume.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn batch_cancelled_items(&self, batch: BatchId) -> Result<Vec<ItemId>> {
        sqlx::query_scalar!(
            r#"
            SELECT DISTINCT item_id AS "item_id!: ItemId"
              FROM run
             WHERE batch_id = $1 AND status = 'cancelled' AND item_id IS NOT NULL
             ORDER BY 1
            "#,
            batch.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M2 D1: `Σ run_step.usage->'cost_micros'` over the runs admitted under `batch`;
    /// `None` when no step reports an integer cost. One rule with `MemStore` (review R1 L1):
    ///
    /// - a cost counts when it is a JSON **number** written as an integer within `bigint`, which
    ///   is what `serde_json`'s `as_i64` accepts. A digit string (`"700"`), an integer past
    ///   `bigint` and a float (`1.5`, or `1e3`, which serde sends as `1000.0`) are skipped. The
    ///   `CASE` orders the guards before the `::numeric` cast, so a non-number never reaches it;
    /// - the figure is the exact `numeric` sum clamped into `bigint`, so a sum past `i64::MAX`
    ///   answers `i64::MAX` rather than `22003`, which would fail admission and every batch walk.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn batch_spend(&self, batch: BatchId) -> Result<Option<i64>> {
        sqlx::query_scalar!(
            r#"
            SELECT (CASE WHEN t.total > 9223372036854775807 THEN 9223372036854775807
                         WHEN t.total < -9223372036854775808 THEN -9223372036854775808
                         ELSE t.total
                    END)::bigint AS "spent"
              FROM (SELECT SUM(c.cost) AS total
                      FROM (SELECT CASE WHEN jsonb_typeof(s.usage->'cost_micros') = 'number'
                                         AND (s.usage->>'cost_micros') ~ '^-?[0-9]+$'
                                        THEN (s.usage->>'cost_micros')::numeric
                                   END AS cost
                              FROM run_step s
                              JOIN run r ON r.id = s.run_id
                             WHERE r.batch_id = $1) c
                     WHERE c.cost BETWEEN -9223372036854775808 AND 9223372036854775807) t
            "#,
            batch.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-12 M2 D5: `run`'s `batch_id` and [`PgStore::batch_spend`] of it; `None` for a manual or
    /// chat run (`batch_id IS NULL`) and for an unknown run. Two statements: the second is
    /// `batch_spend`'s, so the two answers cannot drift.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn run_batch_spend(&self, run: RunId) -> Result<Option<(BatchId, Option<i64>)>> {
        let batch = sqlx::query_scalar!(
            r#"SELECT batch_id AS "batch_id: BatchId" FROM run WHERE id = $1"#,
            run.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .flatten();
        match batch {
            Some(batch) => Ok(Some((batch, self.batch_spend(batch).await?))),
            None => Ok(None),
        }
    }

    /// MOD-12 D6 (H-5): `claim_run`'s slot count — `running` runs executing on `box_id`, **not**
    /// `awaiting_approval` (that is [`active_runs_on_box`](PgStore::active_runs_on_box)). The
    /// query text is `claim_run`'s byte for byte, so it shares that `.sqlx` entry.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn running_runs_on_box(&self, box_id: BoxId) -> Result<usize> {
        let count = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM run WHERE executing_box_id = $1 AND status = 'running'",
            box_id.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?
        .unwrap_or(0);
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Every active run whose `repo_scope` intersects `scope`, in `(queued_at, id)` order: what
    /// §4.7's overlap refusal names.
    ///
    /// An empty `scope` intersects nothing (hazard H-10): `'{}' && anything` is false, which is
    /// `MemStore`'s `any(|repo| scope.contains(repo))` over an empty haystack, so the caller that
    /// queues a scopeless run gets no refusal from here.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn overlapping_runs(&self, scope: &[RepoId]) -> Result<Vec<Run>> {
        let repos: Vec<Uuid> = scope.iter().map(|id| id.as_uuid()).collect();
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
             WHERE status IN ('queued','running','awaiting_approval','stopped','waiting')
               AND repo_scope && $1::uuid[]
             ORDER BY queued_at, id
            "#,
            &repos[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-170: [`crate::Backend::waiting_keys`] in one query, for the waiting list's once-a-second
    /// read (it was a scope-row read plus a `project` and a kinds read per scope project). The scope
    /// row is `workspace`'s `owner_workspace_id` row, listed whether or not `ids` names it; each
    /// held project once, its prefixes in `item_kind_rows`' order (`position`, then `prefix`
    /// bytes); an id the store does not hold is left out.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through `map_sqlx`.
    pub async fn waiting_keys(
        &self,
        workspace: Option<WorkspaceId>,
        ids: &[ProjectId],
    ) -> Result<ScopeKeys> {
        if workspace.is_none() && ids.is_empty() {
            return Ok(ScopeKeys::default());
        }
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"
            SELECT p.id   AS "id!: ProjectId",
                   p.slug AS "slug!",
                   COALESCE(p.owner_workspace_id = $2, false) AS "scope_row!",
                   ARRAY(SELECT k.prefix FROM item_kind k
                          WHERE k.project_id = p.id
                          ORDER BY k.position, k.prefix COLLATE "C") AS "prefixes!"
              FROM project p
             WHERE p.id = ANY($1) OR p.owner_workspace_id = $2
            "#,
            &ids[..],
            workspace.map(WorkspaceId::as_uuid),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let scope_row = rows.iter().find(|row| row.scope_row).map(|row| row.id);
        let projects = rows
            .into_iter()
            .map(|row| (row.id, row.slug, row.prefixes))
            .collect();
        Ok(ScopeKeys {
            scope_row,
            projects,
        })
    }
}
