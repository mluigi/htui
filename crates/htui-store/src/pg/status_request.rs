//! Typed item status requests on Postgres (MOD-154 D1-D4; `0059_status_requests.sql`).
//!
//! The seven `DraftStore` methods for `status_request`, called from `draft.rs`'s
//! `impl DraftStore for PgStore`. Online-only (`R-ID-6`): no `ReadStore` read, cache table, or
//! index sees `status_request`.
//!
//! Lock order (deadlock-free against `close_out_on`):
//! `accept_status_request` looks up `item_id`, locks `item FOR UPDATE`, then locks
//! `status_request FOR UPDATE`. `close_out_on` also locks `item FOR UPDATE` before updating
//! `status_request`, so the two never form a cycle.

use htui_core::model::{
    DraftStatus, ItemId, NewStatusRequest, ProjectId, Resolution, RunId, STATUS_REQUESTS_PER_RUN,
    Scope, Status, StatusRequest, StatusRequestId, StepId, UserId, WaitingStatusRequest,
};
use htui_core::store::draft::{
    status_request_accept_closed, status_request_cap_reached, status_request_decided,
    status_request_decision_reason_refusal, status_request_item_closed,
    status_request_needs_an_item_run, status_request_reason_refusal,
    status_request_resolution_needs_closed,
};
use htui_core::store::{Result, StepFence, StoreError};
use uuid::Uuid;

use super::PgStore;
use super::draft::require_coordinator_target;
use super::write::{advisory_xact_lock, step_scope};
use crate::error::map_sqlx;

/// [`DraftStore::propose_status_request`](htui_core::store::DraftStore::propose_status_request),
/// and, with a `target`, [`DraftStore::propose_resolution`](htui_core::store::DraftStore::propose_resolution):
/// a coordinator's turn writes the request on the item it names (MOD-136 M2 S4), after the
/// coordinator and target checks; without one the request is the run's own item's.
pub(super) async fn propose(
    store: &PgStore,
    fence: StepFence,
    new: NewStatusRequest,
    target: Option<ItemId>,
) -> Result<StatusRequest> {
    let mut tx = store.pool.begin().await.map_err(map_sqlx)?;
    let scope = step_scope(&mut tx, new.step, fence).await?;
    let item_id = match target {
        Some(for_item) => {
            require_coordinator_target(&mut tx, scope.run, for_item).await?;
            for_item
        }
        None => scope
            .item
            .ok_or_else(|| StoreError::Constraint(status_request_needs_an_item_run()))?,
    };
    if new.resolution.is_some() && new.requested_status != Status::Closed {
        return Err(StoreError::Constraint(
            status_request_resolution_needs_closed(),
        ));
    }
    if let Some(refusal) = status_request_reason_refusal(&new.reason) {
        return Err(StoreError::Constraint(refusal));
    }
    let reason = new.reason.trim().to_owned();
    advisory_xact_lock(&mut tx, format!("status_request:{}", scope.run)).await?;
    let proposed: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM status_request WHERE run_id = $1"#,
        scope.run.as_uuid(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    if usize::try_from(proposed).unwrap_or(usize::MAX) >= STATUS_REQUESTS_PER_RUN {
        return Err(StoreError::Constraint(status_request_cap_reached()));
    }
    let row = sqlx::query_as!(
        StatusRequest,
        r#"INSERT INTO status_request (id, item_id, run_id, step_id, requested_status, resolution, reason)
           VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id               AS "id: StatusRequestId",
                  item_id          AS "item_id: ItemId",
                  run_id           AS "run_id: RunId",
                  step_id          AS "step_id: StepId",
                  requested_status AS "requested_status: Status",
                  resolution       AS "resolution: Resolution",
                  reason,
                  status           AS "status: DraftStatus",
                  decided_by       AS "decided_by: UserId",
                  decided_at,
                  decision_reason,
                  created_at"#,
        new.id.as_uuid(),
        item_id.as_uuid(),
        scope.run.as_uuid(),
        new.step.as_uuid(),
        new.requested_status.as_str(),
        new.resolution.map(Resolution::as_str),
        reason,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(row)
}

/// [`DraftStore::run_status_requests`](htui_core::store::DraftStore::run_status_requests).
pub(super) async fn run_requests(store: &PgStore, run: RunId) -> Result<Vec<StatusRequest>> {
    sqlx::query_as!(
        StatusRequest,
        r#"SELECT id               AS "id: StatusRequestId",
                  item_id          AS "item_id: ItemId",
                  run_id           AS "run_id: RunId",
                  step_id          AS "step_id: StepId",
                  requested_status AS "requested_status: Status",
                  resolution       AS "resolution: Resolution",
                  reason,
                  status           AS "status: DraftStatus",
                  decided_by       AS "decided_by: UserId",
                  decided_at,
                  decision_reason,
                  created_at
             FROM status_request
            WHERE run_id = $1
            ORDER BY created_at, id"#,
        run.as_uuid(),
    )
    .fetch_all(&store.pool)
    .await
    .map_err(map_sqlx)
}

/// [`DraftStore::item_pending_status_requests`](htui_core::store::DraftStore::item_pending_status_requests).
pub(super) async fn item_pending(store: &PgStore, item: ItemId) -> Result<Vec<StatusRequest>> {
    sqlx::query_as!(
        StatusRequest,
        r#"SELECT id               AS "id: StatusRequestId",
                  item_id          AS "item_id: ItemId",
                  run_id           AS "run_id: RunId",
                  step_id          AS "step_id: StepId",
                  requested_status AS "requested_status: Status",
                  resolution       AS "resolution: Resolution",
                  reason,
                  status           AS "status: DraftStatus",
                  decided_by       AS "decided_by: UserId",
                  decided_at,
                  decision_reason,
                  created_at
             FROM status_request
            WHERE item_id = $1 AND status = 'pending'
            ORDER BY created_at, id"#,
        item.as_uuid(),
    )
    .fetch_all(&store.pool)
    .await
    .map_err(map_sqlx)
}

/// [`DraftStore::status_request`](htui_core::store::DraftStore::status_request).
pub(super) async fn get(store: &PgStore, id: StatusRequestId) -> Result<Option<StatusRequest>> {
    sqlx::query_as!(
        StatusRequest,
        r#"SELECT id               AS "id: StatusRequestId",
                  item_id          AS "item_id: ItemId",
                  run_id           AS "run_id: RunId",
                  step_id          AS "step_id: StepId",
                  requested_status AS "requested_status: Status",
                  resolution       AS "resolution: Resolution",
                  reason,
                  status           AS "status: DraftStatus",
                  decided_by       AS "decided_by: UserId",
                  decided_at,
                  decision_reason,
                  created_at
             FROM status_request
            WHERE id = $1"#,
        id.as_uuid(),
    )
    .fetch_optional(&store.pool)
    .await
    .map_err(map_sqlx)
}

/// [`DraftStore::pending_status_requests`](htui_core::store::DraftStore::pending_status_requests).
pub(super) async fn pending(store: &PgStore, scope: &Scope) -> Result<Vec<WaitingStatusRequest>> {
    if scope.is_empty() {
        return Ok(Vec::new());
    }
    let projects: Vec<Uuid> = scope.project_ids.iter().map(|id| id.as_uuid()).collect();
    let rows = sqlx::query!(
        r#"SELECT i.id               AS "item: ItemId",
                  i.project_id       AS "project: ProjectId",
                  i.key              AS "item_key!",
                  i.key_prefix,
                  i.key_number,
                  r.id               AS "run_id: RunId",
                  r.queued_at        AS run_queued_at,
                  sr.step_id         AS "step_id?: StepId",
                  s.position         AS "step_position?",
                  s.attempt          AS "step_attempt?",
                  s.fanout_index     AS "step_fanout_index?",
                  EXISTS (SELECT 1 FROM run_step f
                           WHERE f.run_id = s.run_id AND f.position = s.position
                             AND f.attempt = s.attempt AND f.fanout_index <> 0)
                                     AS "step_fanned!",
                  COALESCE(s.phase_name, '') AS "phase_name!",
                  sr.id              AS "request: StatusRequestId",
                  sr.requested_status AS "requested_status: Status",
                  sr.resolution      AS "resolution?: Resolution",
                  sr.reason,
                  sr.created_at
             FROM status_request sr
             JOIN item i          ON i.id = sr.item_id
             JOIN run r           ON r.id = sr.run_id
             LEFT JOIN run_step s ON s.id = sr.step_id
            WHERE sr.status = 'pending' AND i.project_id = ANY($1)"#,
        &projects[..],
    )
    .fetch_all(&store.pool)
    .await
    .map_err(map_sqlx)?;
    let mut out: Vec<WaitingStatusRequest> = rows
        .into_iter()
        .map(|row| WaitingStatusRequest {
            item: row.item,
            project: row.project,
            item_key: row.item_key,
            key_prefix: row.key_prefix,
            key_number: row.key_number,
            run_id: row.run_id,
            run_queued_at: row.run_queued_at,
            step_id: row.step_id,
            step_position: row.step_position,
            step_attempt: row.step_attempt,
            step_fanout_index: row.step_fanout_index,
            step_fanned: row.step_fanned,
            phase_name: row.phase_name,
            request: row.request,
            requested_status: row.requested_status,
            resolution: row.resolution,
            reason: row.reason,
            created_at: row.created_at,
        })
        .collect();
    WaitingStatusRequest::sort_canonical(&mut out);
    Ok(out)
}

/// [`DraftStore::accept_status_request`](htui_core::store::DraftStore::accept_status_request).
pub(super) async fn accept(
    store: &PgStore,
    id: StatusRequestId,
    by: UserId,
) -> Result<StatusRequest> {
    let mut tx = store.pool.begin().await.map_err(map_sqlx)?;
    let item_id: ItemId = sqlx::query_scalar!(
        r#"SELECT item_id AS "item_id: ItemId" FROM status_request WHERE id = $1"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "status_request",
        id: id.to_string(),
    })?;

    // Lock item first, then status_request — matches close_out_on's lock order.
    let item = sqlx::query!(
        r#"SELECT status AS "status: Status", key AS "key!" FROM item WHERE id = $1 FOR UPDATE"#,
        item_id.as_uuid(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "status_request",
        id: id.to_string(),
    })?;

    let sr = sqlx::query!(
        r#"SELECT status           AS "status: DraftStatus",
                  requested_status AS "requested_status: Status"
             FROM status_request
            WHERE id = $1
              FOR UPDATE"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "status_request",
        id: id.to_string(),
    })?;

    if sr.status != DraftStatus::Pending {
        return Err(StoreError::Constraint(status_request_decided(sr.status)));
    }
    if sr.requested_status == Status::Closed {
        return Err(StoreError::Constraint(status_request_accept_closed()));
    }
    if item.status == Status::Closed {
        return Err(StoreError::Constraint(status_request_item_closed(
            &item.key,
        )));
    }

    if item.status != sr.requested_status {
        sqlx::query!(
            "UPDATE item SET status = $2 WHERE id = $1",
            item_id.as_uuid(),
            sr.requested_status.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    }

    let updated = sqlx::query_as!(
        StatusRequest,
        r#"UPDATE status_request
              SET status = 'accepted',
                  decided_by = $2,
                  decided_at = clock_timestamp()
            WHERE id = $1
        RETURNING id               AS "id: StatusRequestId",
                  item_id          AS "item_id: ItemId",
                  run_id           AS "run_id: RunId",
                  step_id          AS "step_id: StepId",
                  requested_status AS "requested_status: Status",
                  resolution       AS "resolution: Resolution",
                  reason,
                  status           AS "status: DraftStatus",
                  decided_by       AS "decided_by: UserId",
                  decided_at,
                  decision_reason,
                  created_at"#,
        id.as_uuid(),
        by.as_uuid(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(updated)
}

/// [`DraftStore::reject_status_request`](htui_core::store::DraftStore::reject_status_request).
pub(super) async fn reject(
    store: &PgStore,
    id: StatusRequestId,
    by: UserId,
    reason: Option<String>,
) -> Result<StatusRequest> {
    let mut tx = store.pool.begin().await.map_err(map_sqlx)?;
    let status = sqlx::query_scalar!(
        r#"SELECT status AS "status: DraftStatus" FROM status_request WHERE id = $1 FOR UPDATE"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "status_request",
        id: id.to_string(),
    })?;
    if status != DraftStatus::Pending {
        return Err(StoreError::Constraint(status_request_decided(status)));
    }
    let reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    if let Some(refusal) = reason
        .as_deref()
        .and_then(status_request_decision_reason_refusal)
    {
        return Err(StoreError::Constraint(refusal));
    }
    let updated = sqlx::query_as!(
        StatusRequest,
        r#"UPDATE status_request
              SET status = 'rejected',
                  decided_by = $2,
                  decided_at = clock_timestamp(),
                  decision_reason = $3
            WHERE id = $1
        RETURNING id               AS "id: StatusRequestId",
                  item_id          AS "item_id: ItemId",
                  run_id           AS "run_id: RunId",
                  step_id          AS "step_id: StepId",
                  requested_status AS "requested_status: Status",
                  resolution       AS "resolution: Resolution",
                  reason,
                  status           AS "status: DraftStatus",
                  decided_by       AS "decided_by: UserId",
                  decided_at,
                  decision_reason,
                  created_at"#,
        id.as_uuid(),
        by.as_uuid(),
        reason,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(updated)
}
