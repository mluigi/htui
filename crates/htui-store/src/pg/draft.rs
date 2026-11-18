//! Item drafts on Postgres (MOD-112 M5, plan D1-D8; `0050_item_drafts.sql`).
//!
//! The `DraftStore` impl lives here, a child of `pg` as `indexer_lease.rs`'s is, and is the only
//! Rust that names `item_draft` (plan D8): no `ReadStore` read, cache table or index sees a draft.
//! It reuses `write.rs`'s step fence (`step_scope`), mint (`mint_on`, `mint_item`'s statement
//! byte for byte) and link upsert, so a proposal is fenced as every step write is and an
//! acceptance mints and links as `mint_item` and a person's link do. Proposal, acceptance and
//! rejection are each one transaction; a refusal writes nothing, the key counter included.

use htui_core::model::item_spec::parse_title;
use htui_core::model::{
    AcceptDraft, AcceptedDraft, DRAFTS_PER_RUN, Draft, DraftId, DraftRef, DraftStatus, ItemId,
    ItemKindId, LinkKind, NewDraft, ProjectId, RunId, Scope, StepId, UserId, WaitingDraft,
};
use htui_core::store::draft::draft_reason_refusal;
use htui_core::store::{
    DraftStore, Result, StepFence, StoreError, draft_body_refusal, draft_cap_reached,
    draft_decided, draft_needs_an_item_run, draft_title_refusal, item_kind_not_in_project,
};
use uuid::Uuid;

use super::PgStore;
use super::write::{advisory_xact_lock, mint_on, step_scope, upsert_link};
use crate::error::map_sqlx;

/// The draft `id` locked for its decision (`FOR UPDATE OF d`): its reference, its status and
/// the proposing run's item. `NotFound item_draft` for an unknown id, `draft_decided` for a
/// decided one; the lock is held to the caller's commit, so a second decision waits for the
/// first and then reads it decided.
async fn lock_pending(conn: &mut sqlx::PgConnection, id: DraftId) -> Result<Option<ItemId>> {
    let row = sqlx::query!(
        r#"SELECT d.number,
                  d.status  AS "status: DraftStatus",
                  r.item_id AS "run_item?: ItemId"
             FROM item_draft d JOIN run r ON r.id = d.run_id
            WHERE d.id = $1
              FOR UPDATE OF d"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "item_draft",
        id: id.to_string(),
    })?;
    if row.status != DraftStatus::Pending {
        return Err(StoreError::Constraint(draft_decided(
            DraftRef {
                number: row.number,
                id,
            },
            row.status,
        )));
    }
    Ok(row.run_item)
}

/// The project of kind `id`, read on the caller's transaction; `None` for an unknown kind.
///
/// Review R1 M1: never `self.item_kind` on the pool. A draft transaction already holds one
/// connection (and, proposing, a share lock on the run), so a second acquire per call would let
/// as many concurrent proposals as the pool has connections wait on each other until the
/// acquire timeout.
async fn kind_project(conn: &mut sqlx::PgConnection, id: ItemKindId) -> Result<Option<ProjectId>> {
    sqlx::query_scalar!(
        r#"SELECT project_id AS "project_id: ProjectId" FROM item_kind WHERE id = $1"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)
}

impl DraftStore for PgStore {
    async fn propose_draft(&self, fence: StepFence, new: NewDraft) -> Result<Draft> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, new.step, fence).await?;
        if scope.item.is_none() {
            return Err(StoreError::Constraint(draft_needs_an_item_run()));
        }
        if kind_project(&mut tx, new.kind_id)
            .await?
            .is_none_or(|project| project != new.project_id)
        {
            return Err(StoreError::Constraint(item_kind_not_in_project(
                new.kind_id,
                new.project_id,
            )));
        }
        if let Some(refusal) = draft_title_refusal(&new.title) {
            return Err(StoreError::Constraint(refusal));
        }
        let title = parse_title(&new.title).map_err(|e| StoreError::Constraint(e.to_string()))?;
        if let Some(refusal) = draft_body_refusal(&new.body) {
            return Err(StoreError::Constraint(refusal));
        }
        // The run's proposals count one at a time: two fanned-out steps of one run proposing at
        // once would otherwise both count nineteen and both insert.
        advisory_xact_lock(&mut tx, format!("item_draft:{}", scope.run)).await?;
        let proposed: i64 = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM item_draft WHERE run_id = $1"#,
            scope.run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if usize::try_from(proposed).unwrap_or(usize::MAX) >= DRAFTS_PER_RUN {
            return Err(StoreError::Constraint(draft_cap_reached()));
        }
        let draft = sqlx::query_as!(
            Draft,
            r#"INSERT INTO item_draft (id, project_id, kind_id, title, body, run_id, step_id)
               VALUES ($1, $2, $3, $4, $5, $6, $7)
               RETURNING id         AS "id: DraftId",
                         number,
                         project_id AS "project_id: ProjectId",
                         kind_id    AS "kind_id: ItemKindId",
                         title,
                         body,
                         run_id     AS "run_id: RunId",
                         step_id    AS "step_id: StepId",
                         status     AS "status: DraftStatus",
                         item_id    AS "item_id: ItemId",
                         decided_by AS "decided_by: UserId",
                         decided_at,
                         reason,
                         created_at"#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.kind_id.as_uuid(),
            title,
            new.body,
            scope.run.as_uuid(),
            new.step.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(draft)
    }

    async fn run_drafts(&self, run: RunId) -> Result<Vec<Draft>> {
        sqlx::query_as!(
            Draft,
            r#"SELECT id         AS "id: DraftId",
                      number,
                      project_id AS "project_id: ProjectId",
                      kind_id    AS "kind_id: ItemKindId",
                      title,
                      body,
                      run_id     AS "run_id: RunId",
                      step_id    AS "step_id: StepId",
                      status     AS "status: DraftStatus",
                      item_id    AS "item_id: ItemId",
                      decided_by AS "decided_by: UserId",
                      decided_at,
                      reason,
                      created_at
                 FROM item_draft
                WHERE run_id = $1
                ORDER BY number"#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    async fn draft(&self, id: DraftId) -> Result<Option<Draft>> {
        sqlx::query_as!(
            Draft,
            r#"SELECT id         AS "id: DraftId",
                      number,
                      project_id AS "project_id: ProjectId",
                      kind_id    AS "kind_id: ItemKindId",
                      title,
                      body,
                      run_id     AS "run_id: RunId",
                      step_id    AS "step_id: StepId",
                      status     AS "status: DraftStatus",
                      item_id    AS "item_id: ItemId",
                      decided_by AS "decided_by: UserId",
                      decided_at,
                      reason,
                      created_at
                 FROM item_draft
                WHERE id = $1"#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    async fn draft_of_item(&self, item: ItemId) -> Result<Option<Draft>> {
        sqlx::query_as!(
            Draft,
            r#"SELECT id         AS "id: DraftId",
                      number,
                      project_id AS "project_id: ProjectId",
                      kind_id    AS "kind_id: ItemKindId",
                      title,
                      body,
                      run_id     AS "run_id: RunId",
                      step_id    AS "step_id: StepId",
                      status     AS "status: DraftStatus",
                      item_id    AS "item_id: ItemId",
                      decided_by AS "decided_by: UserId",
                      decided_at,
                      reason,
                      created_at
                 FROM item_draft
                WHERE item_id = $1"#,
            item.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Plan D11: `open_permissions`' shape. `step_fanned` is the Runs pane's slot rule, a
    /// sibling at the step's slot with a non-zero index.
    async fn pending_drafts(&self, scope: &Scope) -> Result<Vec<WaitingDraft>> {
        if scope.is_empty() {
            return Ok(Vec::new());
        }
        let projects: Vec<Uuid> = scope.project_ids.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"SELECT i.id           AS "item: ItemId",
                      i.project_id   AS "project: ProjectId",
                      i.key          AS "item_key!",
                      i.key_prefix,
                      i.key_number,
                      r.id           AS "run_id: RunId",
                      r.queued_at    AS run_queued_at,
                      s.id           AS "step_id: StepId",
                      s.position     AS step_position,
                      s.attempt      AS step_attempt,
                      s.fanout_index AS step_fanout_index,
                      EXISTS (SELECT 1 FROM run_step f
                               WHERE f.run_id = s.run_id AND f.position = s.position
                                 AND f.attempt = s.attempt AND f.fanout_index <> 0)
                                     AS "step_fanned!",
                      s.phase_name,
                      d.id           AS "draft_id: DraftId",
                      d.number       AS draft_number,
                      p.slug         AS target_slug,
                      k.prefix       AS "kind_prefix?",
                      d.title,
                      d.created_at
                 FROM item_draft d
                 JOIN run r       ON r.id = d.run_id
                 JOIN item i      ON i.id = r.item_id
                 JOIN run_step s  ON s.id = d.step_id
                 JOIN project p   ON p.id = d.project_id
                 LEFT JOIN item_kind k ON k.id = d.kind_id
                WHERE d.status = 'pending' AND i.project_id = ANY($1)"#,
            &projects[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let mut out: Vec<WaitingDraft> = rows
            .into_iter()
            .map(|row| WaitingDraft {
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
                draft: DraftRef {
                    number: row.draft_number,
                    id: row.draft_id,
                },
                target_slug: row.target_slug,
                kind_prefix: row.kind_prefix,
                title: row.title,
                created_at: row.created_at,
            })
            .collect();
        WaitingDraft::sort_canonical(&mut out);
        Ok(out)
    }

    /// Plan D6, in `MemStore`'s order: the pending check under the draft's row lock, a known kind
    /// of another project, the mint (`mint_item`'s statement), the mark, then the `origin` link
    /// as a person's. A refused mint rolls the transaction back, so no key number is consumed,
    /// and is then explained as `mint_item` explains it.
    async fn accept_draft(&self, accept: AcceptDraft) -> Result<AcceptedDraft> {
        let new = accept.item;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let proposing = lock_pending(&mut tx, accept.draft).await?;
        if let Some(project) = kind_project(&mut tx, new.kind_id).await?
            && project != new.project_id
        {
            return Err(StoreError::Constraint(item_kind_not_in_project(
                new.kind_id,
                new.project_id,
            )));
        }
        let Some(item) = mint_on(&mut tx, &new).await? else {
            tx.rollback().await.map_err(map_sqlx)?;
            return Err(self.mint_refusal(&new).await);
        };
        let draft = sqlx::query_as!(
            Draft,
            r#"UPDATE item_draft
                  SET status = 'accepted', item_id = $2, decided_by = $3,
                      decided_at = clock_timestamp()
                WHERE id = $1
               RETURNING id         AS "id: DraftId",
                         number,
                         project_id AS "project_id: ProjectId",
                         kind_id    AS "kind_id: ItemKindId",
                         title,
                         body,
                         run_id     AS "run_id: RunId",
                         step_id    AS "step_id: StepId",
                         status     AS "status: DraftStatus",
                         item_id    AS "item_id: ItemId",
                         decided_by AS "decided_by: UserId",
                         decided_at,
                         reason,
                         created_at"#,
            accept.draft.as_uuid(),
            item.id.as_uuid(),
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let origin = match proposing {
            Some(to) => Some(upsert_link(&mut tx, item.id, to, LinkKind::Origin, None).await?),
            None => None,
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(AcceptedDraft {
            item,
            draft,
            origin,
        })
    }

    /// Plan D7, in `MemStore`'s order: the pending check under the draft's row lock, then the
    /// reason (trimmed, blank as none, refused by [`draft_reason_refusal`]), then the mark; an
    /// unknown `by` is the foreign key's refusal.
    async fn reject_draft(&self, id: DraftId, by: UserId, reason: Option<String>) -> Result<Draft> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        lock_pending(&mut tx, id).await?;
        let reason = reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        if let Some(refusal) = reason.as_deref().and_then(draft_reason_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        let draft = sqlx::query_as!(
            Draft,
            r#"UPDATE item_draft
                  SET status = 'rejected', decided_by = $2, decided_at = clock_timestamp(),
                      reason = $3
                WHERE id = $1
               RETURNING id         AS "id: DraftId",
                         number,
                         project_id AS "project_id: ProjectId",
                         kind_id    AS "kind_id: ItemKindId",
                         title,
                         body,
                         run_id     AS "run_id: RunId",
                         step_id    AS "step_id: StepId",
                         status     AS "status: DraftStatus",
                         item_id    AS "item_id: ItemId",
                         decided_by AS "decided_by: UserId",
                         decided_at,
                         reason,
                         created_at"#,
            id.as_uuid(),
            by.as_uuid(),
            reason,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(draft)
    }
}
