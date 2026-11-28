//! Requirement drafts on Postgres (MOD-118 M4, plan D1-D8; `0058_requirement_drafts.sql`).
//!
//! The seven `DraftStore` methods of a requirement draft, called from `draft.rs`'s `impl
//! DraftStore for PgStore` so that impl stays one block. This module and that one are the only
//! Rust that names `requirement_draft` and `requirement_draft_part` (plan D9): no `ReadStore`
//! read, cache table or index sees a draft.
//!
//! Proposal, acceptance and rejection are each one transaction, and a refusal writes nothing. An
//! acceptance does exactly the draft's operation through `write.rs`'s own statements: `mint_in`
//! per kept part, or `revise_in` for an amend and a withdraw, in `MemStore`'s order. Locks: the
//! draft first (`lock_pending`), then the requirement rows (the parent `FOR SHARE` in `mint_in`,
//! the target `FOR UPDATE` in `revise_in`), and the proposing item's `FOR KEY SHARE` only inside
//! `revise_in`'s citation insert. That is MOD-135 M2's order (the close-out share-locks its
//! requirements before it locks its item), so a close-out of the proposing item cannot close a
//! cycle with this accept; `accept_draft`'s `key_share_item` before the mint is the order this
//! module must not copy. The same close-out also rejects the pending drafts of the amend proposals
//! it rejects (MOD-136 M2 review F1 1) and locks them first, before its requirements, in that
//! same order.

use std::collections::BTreeMap;

use htui_core::model::{
    AcceptRequirementDraft, AcceptedRequirementDraft, BoxId, CitationKind, DraftId, DraftRef,
    DraftStatus, DraftSubject, ItemId, NewRequirement, NewRequirementDraft, Priority, ProjectId,
    REQUIREMENT_DRAFTS_PER_RUN, Requirement, RequirementAreaId, RequirementDraftOp,
    RequirementDraftPart, RequirementDraftText, RequirementId, RequirementState, RequirementUpdate,
    RunId, RunKind, Scope, StepId, StoredRequirementDraft, UserId, WaitingDraft, WorkspaceId,
};
use htui_core::store::draft::{
    RequirementDraftRevision, coordinator_amend_needs_an_item, draft_reason_refusal,
    requirement_draft_revision,
};
use htui_core::store::{
    Result, StepFence, StoreError, accept_requirement_draft_text_refusal,
    accept_requirement_draft_texts_refusal, draft_decided, draft_needs_an_item_run,
    new_requirement_draft_shape_refusal, new_requirement_draft_text_refusal,
    requirement_draft_area_refusal, requirement_draft_cap_reached, requirement_draft_shape,
    requirement_draft_stale, requirement_draft_texts, requirement_draft_title,
};
use sqlx::PgConnection;
use uuid::Uuid;

use super::PgStore;
use super::draft::{coordinator_of, waiting_proposer};
use super::write::{RequirementEdit, advisory_xact_lock, mint_in, revise_in, step_scope};
use crate::error::map_sqlx;

/// A row of `requirement_draft`, before its parts are attached.
struct DraftRow {
    id: DraftId,
    number: i64,
    op: RequirementDraftOp,
    project_id: ProjectId,
    target_id: Option<RequirementId>,
    base_version: Option<i32>,
    body: Option<String>,
    rationale: Option<String>,
    priority: Option<Priority>,
    why: String,
    run_id: RunId,
    step_id: Option<StepId>,
    status: DraftStatus,
    applied_version: Option<i32>,
    decided_by: Option<UserId>,
    decided_at: Option<chrono::DateTime<chrono::Utc>>,
    reason: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
}

/// A row of `requirement_draft_part` joined to its area, which says its project and code.
struct PartRow {
    draft_id: DraftId,
    position: i16,
    area_id: RequirementAreaId,
    project_id: ProjectId,
    area_code: String,
    body: String,
    rationale: String,
    priority: Priority,
    minted_id: Option<RequirementId>,
}

impl DraftRow {
    /// The draft with `parts`, its own, in position order.
    fn with_parts(self, parts: Vec<RequirementDraftPart>) -> StoredRequirementDraft {
        StoredRequirementDraft {
            id: self.id,
            number: self.number,
            op: self.op,
            project_id: self.project_id,
            target_id: self.target_id,
            base_version: self.base_version,
            body: self.body,
            rationale: self.rationale,
            priority: self.priority,
            why: self.why,
            parts,
            run_id: self.run_id,
            step_id: self.step_id,
            status: self.status,
            applied_version: self.applied_version,
            decided_by: self.decided_by,
            decided_at: self.decided_at,
            reason: self.reason,
            created_at: self.created_at,
        }
    }
}

impl From<PartRow> for RequirementDraftPart {
    fn from(row: PartRow) -> Self {
        Self {
            position: row.position,
            area_id: row.area_id,
            project_id: row.project_id,
            area_code: row.area_code,
            body: row.body,
            rationale: row.rationale,
            priority: row.priority,
            minted_id: row.minted_id,
        }
    }
}

/// The parts of `rows`, read in one statement and attached in position order.
async fn attach_parts(
    conn: &mut PgConnection,
    rows: Vec<DraftRow>,
) -> Result<Vec<StoredRequirementDraft>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rows.iter().map(|row| row.id.as_uuid()).collect();
    let parts = sqlx::query_as!(
        PartRow,
        r#"SELECT p.draft_id  AS "draft_id: DraftId",
                  p.position,
                  p.area_id   AS "area_id: RequirementAreaId",
                  a.project_id AS "project_id: ProjectId",
                  a.code      AS area_code,
                  p.body,
                  p.rationale,
                  p.priority  AS "priority: Priority",
                  p.minted_id AS "minted_id: RequirementId"
             FROM requirement_draft_part p
             JOIN requirement_area a ON a.id = p.area_id
            WHERE p.draft_id = ANY($1)
            ORDER BY p.draft_id, p.position"#,
        &ids[..],
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let mut by_draft: BTreeMap<DraftId, Vec<RequirementDraftPart>> = BTreeMap::new();
    for part in parts {
        by_draft.entry(part.draft_id).or_default().push(part.into());
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let parts = by_draft.remove(&row.id).unwrap_or_default();
            row.with_parts(parts)
        })
        .collect())
}

/// Draft `id` on `conn`, with its parts; `None` for an unknown id.
async fn read_on(conn: &mut PgConnection, id: DraftId) -> Result<Option<StoredRequirementDraft>> {
    let row = sqlx::query_as!(
        DraftRow,
        r#"SELECT id           AS "id: DraftId",
                  number,
                  op           AS "op: RequirementDraftOp",
                  project_id   AS "project_id: ProjectId",
                  target_id    AS "target_id: RequirementId",
                  base_version,
                  body,
                  rationale,
                  priority     AS "priority: Priority",
                  why,
                  run_id       AS "run_id: RunId",
                  step_id      AS "step_id: StepId",
                  status       AS "status: DraftStatus",
                  applied_version,
                  decided_by   AS "decided_by: UserId",
                  decided_at,
                  reason,
                  created_at
             FROM requirement_draft
            WHERE id = $1"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    match row {
        Some(row) => Ok(attach_parts(conn, vec![row]).await?.pop()),
        None => Ok(None),
    }
}

/// The requirement draft `id` locked for its decision (`FOR UPDATE OF d`): its reference, its
/// status and the item it was proposed for: the proposing run's item, else the item a
/// coordinator's turn proposed it for (MOD-136 M2 S5). `NotFound requirement_draft` for an unknown id,
/// `draft_decided` for a decided one; the lock is held to the caller's commit, so a second
/// decision waits for the first and then reads it decided.
async fn lock_pending(conn: &mut PgConnection, id: DraftId) -> Result<Option<ItemId>> {
    let row = sqlx::query!(
        r#"SELECT d.number,
                  d.status  AS "status: DraftStatus",
                  COALESCE(r.item_id, d.for_item_id) AS "run_item?: ItemId"
             FROM requirement_draft d JOIN run r ON r.id = d.run_id
            WHERE d.id = $1
              FOR UPDATE OF d"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "requirement_draft",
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

/// A part's area as the propose check reads it.
struct AreaRow {
    id: RequirementAreaId,
    code: String,
    project_id: ProjectId,
    scope_row: bool,
}

/// [`DraftStore::propose_requirement_draft`](htui_core::store::DraftStore::propose_requirement_draft),
/// whose doc is the contract; the checks run in `MemStore`'s order.
pub(super) async fn propose(
    store: &PgStore,
    fence: StepFence,
    new: NewRequirementDraft,
) -> Result<StoredRequirementDraft> {
    let mut tx = store.pool.begin().await.map_err(map_sqlx)?;
    let scope = step_scope(&mut tx, new.step, fence).await?;
    if scope.item.is_none() {
        // A coordinator's turn has no item and may propose a `new` or a `split` (MOD-136 M2 S4);
        // its `amend` and `withdraw` go through a citation of the item it decides.
        if coordinator_of(&mut tx, scope.run).await?.is_none() {
            return Err(StoreError::Constraint(draft_needs_an_item_run()));
        }
        if matches!(
            new.op,
            RequirementDraftOp::Amend | RequirementDraftOp::Withdraw
        ) {
            return Err(StoreError::Constraint(coordinator_amend_needs_an_item()));
        }
    }
    let draft = insert_in(&mut tx, scope.run, new, None).await?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(draft)
}

/// [`propose`]'s checks from the shape on, then the insert, on the caller's transaction `tx` and
/// for the run `run` (whose step and fence the caller has checked): the shape, the texts, every
/// part's area, the run's cap, the draft and its parts, read back. `for_item` is the item a
/// coordinator's amend decides (MOD-136 M2 S3, `for_item_id`): its citation proposal's item.
pub(super) async fn insert_in(
    tx: &mut PgConnection,
    run: RunId,
    new: NewRequirementDraft,
    for_item: Option<ItemId>,
) -> Result<StoredRequirementDraft> {
    if let Some(refusal) = new_requirement_draft_shape_refusal(&new) {
        return Err(StoreError::Constraint(refusal));
    }
    if let Some(refusal) = new_requirement_draft_text_refusal(&new) {
        return Err(StoreError::Constraint(refusal));
    }
    let wanted: Vec<Uuid> = new
        .parts
        .iter()
        .map(|part| part.area_id.as_uuid())
        .collect();
    let areas = sqlx::query_as!(
        AreaRow,
        r#"SELECT a.id         AS "id: RequirementAreaId",
                  a.code,
                  a.project_id AS "project_id: ProjectId",
                  p.owner_workspace_id IS NOT NULL AS "scope_row!"
             FROM requirement_area a JOIN project p ON p.id = a.project_id
            WHERE a.id = ANY($1)"#,
        &wanted[..],
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    for part in &new.parts {
        let area = areas
            .iter()
            .find(|area| area.id == part.area_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "requirement_area",
                id: part.area_id.to_string(),
            })?;
        if let Some(refusal) = requirement_draft_area_refusal(
            new.op,
            &area.code,
            area.project_id,
            new.project_id,
            area.scope_row,
        ) {
            return Err(StoreError::Constraint(refusal));
        }
    }
    // The run's proposals count one at a time: two fanned-out steps of one run proposing at once
    // would otherwise both count nineteen and both insert.
    advisory_xact_lock(tx, format!("requirement_draft:{run}")).await?;
    let proposed: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM requirement_draft WHERE run_id = $1"#,
        run.as_uuid(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    if usize::try_from(proposed).unwrap_or(usize::MAX) >= REQUIREMENT_DRAFTS_PER_RUN {
        return Err(StoreError::Constraint(requirement_draft_cap_reached()));
    }
    sqlx::query!(
        r#"INSERT INTO requirement_draft (id, op, project_id, target_id, base_version, body,
                                          rationale, priority, why, run_id, step_id, for_item_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"#,
        new.id.as_uuid(),
        new.op.as_str(),
        new.project_id.as_uuid(),
        new.target_id.map(RequirementId::as_uuid),
        new.base_version,
        new.body,
        new.rationale,
        new.priority.map(Priority::as_str),
        new.why,
        run.as_uuid(),
        new.step.as_uuid(),
        for_item.map(ItemId::as_uuid),
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    if !new.parts.is_empty() {
        let positions: Vec<i16> = (0..new.parts.len())
            .map(|at| i16::try_from(at).unwrap_or(i16::MAX))
            .collect();
        let bodies: Vec<String> = new.parts.iter().map(|part| part.body.clone()).collect();
        let rationales: Vec<String> = new
            .parts
            .iter()
            .map(|part| part.rationale.clone())
            .collect();
        let priorities: Vec<String> = new
            .parts
            .iter()
            .map(|part| part.priority.as_str().to_owned())
            .collect();
        sqlx::query!(
            r#"INSERT INTO requirement_draft_part (draft_id, position, area_id, body, rationale,
                                                   priority)
               SELECT $1, u.position, u.area_id, u.body, u.rationale, u.priority
                 FROM UNNEST($2::smallint[], $3::uuid[], $4::text[], $5::text[], $6::text[])
                        AS u(position, area_id, body, rationale, priority)"#,
            new.id.as_uuid(),
            &positions[..],
            &wanted[..],
            &bodies[..],
            &rationales[..],
            &priorities[..],
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    }
    let draft = read_on(&mut *tx, new.id).await?.ok_or_else(|| {
        StoreError::Backend(format!(
            "requirement draft `{}` was not found after its insert",
            new.id
        ))
    })?;
    Ok(draft)
}

/// [`DraftStore::run_requirement_drafts`](htui_core::store::DraftStore::run_requirement_drafts).
pub(super) async fn run_drafts(store: &PgStore, run: RunId) -> Result<Vec<StoredRequirementDraft>> {
    let mut conn = store.pool.acquire().await.map_err(map_sqlx)?;
    let rows = sqlx::query_as!(
        DraftRow,
        r#"SELECT id           AS "id: DraftId",
                  number,
                  op           AS "op: RequirementDraftOp",
                  project_id   AS "project_id: ProjectId",
                  target_id    AS "target_id: RequirementId",
                  base_version,
                  body,
                  rationale,
                  priority     AS "priority: Priority",
                  why,
                  run_id       AS "run_id: RunId",
                  step_id      AS "step_id: StepId",
                  status       AS "status: DraftStatus",
                  applied_version,
                  decided_by   AS "decided_by: UserId",
                  decided_at,
                  reason,
                  created_at
             FROM requirement_draft
            WHERE run_id = $1
            ORDER BY number"#,
        run.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    attach_parts(&mut conn, rows).await
}

/// [`DraftStore::requirement_draft`](htui_core::store::DraftStore::requirement_draft).
pub(super) async fn get(store: &PgStore, id: DraftId) -> Result<Option<StoredRequirementDraft>> {
    let mut conn = store.pool.acquire().await.map_err(map_sqlx)?;
    read_on(&mut conn, id).await
}

/// [`DraftStore::pending_requirement_drafts`](htui_core::store::DraftStore::pending_requirement_drafts):
/// `pending_drafts`' query over the new table, plus the target's key and the first part's area
/// code, which one of the two words the row's place.
pub(super) async fn pending(store: &PgStore, scope: &Scope) -> Result<Vec<WaitingDraft>> {
    if scope.is_empty() {
        return Ok(Vec::new());
    }
    let projects: Vec<Uuid> = scope.project_ids.iter().map(|id| id.as_uuid()).collect();
    let rows = sqlx::query!(
        r#"SELECT i.id           AS "item?: ItemId",
                  COALESCE(i.project_id, r.project_id)
                                 AS "project!: ProjectId",
                  i.key          AS "item_key?",
                  i.key_prefix   AS "key_prefix?",
                  i.key_number   AS "key_number?",
                  r.kind         AS "run_kind: RunKind",
                  pj.owner_workspace_id AS "owner_workspace_id?: WorkspaceId",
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
                  d.op           AS "op: RequirementDraftOp",
                  p.slug         AS target_slug,
                  t.key          AS "target_key?",
                  (SELECT a.code
                     FROM requirement_draft_part fp
                     JOIN requirement_area a ON a.id = fp.area_id
                    WHERE fp.draft_id = d.id
                    ORDER BY fp.position
                    LIMIT 1)     AS "first_area_code?",
                  d.why,
                  d.created_at
             FROM requirement_draft d
             JOIN run r       ON r.id = d.run_id
             JOIN project pj  ON pj.id = r.project_id
             LEFT JOIN item i ON i.id = r.item_id
             JOIN run_step s  ON s.id = d.step_id
             JOIN project p   ON p.id = d.project_id
             LEFT JOIN requirement t ON t.id = d.target_id
            WHERE d.status = 'pending'
              AND ((i.id IS NOT NULL AND i.project_id = ANY($1))
                OR (r.kind = 'coordinator' AND r.project_id = ANY($1)))"#,
        &projects[..],
    )
    .fetch_all(&store.pool)
    .await
    .map_err(map_sqlx)?;
    let mut out: Vec<WaitingDraft> = rows
        .into_iter()
        .filter_map(|row| {
            let place = row.target_key.or(row.first_area_code)?;
            let proposer = waiting_proposer(
                (row.item, row.item_key, row.key_prefix, row.key_number),
                row.run_kind,
                row.owner_workspace_id,
                row.project,
            )?;
            Some(WaitingDraft {
                proposer,
                project: row.project,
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
                kind_prefix: None,
                title: requirement_draft_title(&row.why),
                created_at: row.created_at,
                subject: DraftSubject::Requirement { op: row.op, place },
            })
        })
        .collect();
    WaitingDraft::sort_canonical(&mut out);
    Ok(out)
}

/// [`DraftStore::requirement_drafts_touching`](htui_core::store::DraftStore::requirement_drafts_touching).
pub(super) async fn touching(
    store: &PgStore,
    projects: &[ProjectId],
) -> Result<Vec<StoredRequirementDraft>> {
    if projects.is_empty() {
        return Ok(Vec::new());
    }
    let projects: Vec<Uuid> = projects.iter().map(|id| id.as_uuid()).collect();
    let mut conn = store.pool.acquire().await.map_err(map_sqlx)?;
    let rows = sqlx::query_as!(
        DraftRow,
        r#"SELECT d.id         AS "id: DraftId",
                  d.number,
                  d.op         AS "op: RequirementDraftOp",
                  d.project_id AS "project_id: ProjectId",
                  d.target_id  AS "target_id: RequirementId",
                  d.base_version,
                  d.body,
                  d.rationale,
                  d.priority   AS "priority: Priority",
                  d.why,
                  d.run_id     AS "run_id: RunId",
                  d.step_id    AS "step_id: StepId",
                  d.status     AS "status: DraftStatus",
                  d.applied_version,
                  d.decided_by AS "decided_by: UserId",
                  d.decided_at,
                  d.reason,
                  d.created_at
             FROM requirement_draft d
            WHERE d.status = 'pending'
              AND (d.project_id = ANY($1)
                   OR EXISTS (SELECT 1
                                FROM requirement_draft_part p
                                JOIN requirement_area a ON a.id = p.area_id
                               WHERE p.draft_id = d.id AND a.project_id = ANY($1)))
            ORDER BY d.number"#,
        &projects[..],
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    attach_parts(&mut conn, rows).await
}

/// [`DraftStore::accept_requirement_draft`](htui_core::store::DraftStore::accept_requirement_draft),
/// whose doc is the contract. In `MemStore`'s order: the pending check under the draft's row
/// lock, the shape of the texts, each text, then the operation, which refuses before it commits
/// (every refusal drops the transaction, so no row, counter, revision, citation or mark
/// survives), and only then the mark.
pub(super) async fn accept(
    store: &PgStore,
    accept: AcceptRequirementDraft,
) -> Result<AcceptedRequirementDraft> {
    let mut tx = store.pool.begin().await.map_err(map_sqlx)?;
    let proposing = lock_pending(&mut tx, accept.draft).await?;
    let draft = read_on(&mut tx, accept.draft)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement_draft",
            id: accept.draft.to_string(),
        })?;
    if let Some(refusal) = accept_requirement_draft_texts_refusal(&draft, &accept.texts) {
        return Err(StoreError::Constraint(refusal));
    }
    if let Some(refusal) = accept_requirement_draft_text_refusal(draft.op, &accept.texts) {
        return Err(StoreError::Constraint(refusal));
    }
    let AcceptRequirementDraft {
        decided_by,
        box_id,
        mut texts,
        ..
    } = accept;
    texts.sort_by_key(|text| text.position);
    let mut minted = Vec::new();
    let mut revised = None;
    match draft.op {
        RequirementDraftOp::New | RequirementDraftOp::Split => {
            for text in &texts {
                // Found: `accept_requirement_draft_texts_refusal` named only existing parts.
                let part = draft
                    .parts
                    .iter()
                    .find(|part| part.position == text.position)
                    .ok_or_else(|| {
                        StoreError::Constraint(requirement_draft_texts(
                            draft.reference(),
                            &format!("position {} is not a part of this draft", text.position),
                        ))
                    })?;
                let new = NewRequirement {
                    id: RequirementId::new(),
                    body: text.body.clone(),
                    rationale: text.rationale.clone(),
                    priority: text.priority,
                    created_by: decided_by,
                    box_id,
                    refines_id: draft.target_id,
                };
                minted.push(mint_in(&mut tx, part.area_id, new).await?);
            }
        }
        RequirementDraftOp::Amend | RequirementDraftOp::Withdraw => {
            revised = Some(
                revise_for_draft(&mut tx, &draft, &texts, (decided_by, box_id), proposing).await?,
            );
        }
    }
    mark_accepted(
        &mut tx,
        &draft,
        decided_by,
        revised.as_ref().map(|row| row.version),
        &texts,
        &minted,
    )
    .await?;
    let accepted = read_on(&mut tx, draft.id).await?.ok_or_else(|| {
        StoreError::Backend(format!(
            "requirement draft `{}` was not found after its acceptance",
            draft.id
        ))
    })?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(AcceptedRequirementDraft {
        draft: accepted,
        minted,
        revised,
    })
}

/// An accepted `amend` or `withdraw`: the compare-and-set revise of the draft's target at its
/// base version, the proposing run's item the deciding item (the `amends` or `withdraws`
/// citation), authored by the decider. A head that moved is [`requirement_draft_stale`], and so
/// is a base version the head has not reached (which `revise_in` cannot find a revision for).
async fn revise_for_draft(
    conn: &mut PgConnection,
    draft: &StoredRequirementDraft,
    texts: &[RequirementDraftText],
    (decided_by, box_id): (UserId, Option<BoxId>),
    proposing: Option<ItemId>,
) -> Result<Requirement> {
    let (Some(target), Some(base)) = (draft.target_id, draft.base_version) else {
        return Err(StoreError::Constraint(requirement_draft_shape(
            draft.op,
            "needs the requirement it changes and the version it was written against",
        )));
    };
    let proposing = proposing.ok_or_else(|| StoreError::Constraint(draft_needs_an_item_run()))?;
    let edit = match requirement_draft_revision(draft, texts).map_err(StoreError::Constraint)? {
        RequirementDraftRevision::Amend(text) => RequirementEdit {
            body: Some(text.body.clone()),
            rationale: Some(text.rationale.clone()),
            priority: Some(text.priority),
            state: None,
            author_id: decided_by,
            box_id,
            reason: "amended".to_owned(),
            decided_by: proposing,
            kind: CitationKind::Amends,
        },
        RequirementDraftRevision::Withdraw => RequirementEdit {
            body: None,
            rationale: None,
            priority: None,
            state: Some(RequirementState::Withdrawn),
            author_id: decided_by,
            box_id,
            reason: "withdrawn".to_owned(),
            decided_by: proposing,
            kind: CitationKind::Withdraws,
        },
    };
    match revise_in(conn, target, base, edit).await {
        Ok(RequirementUpdate::Updated(row)) => Ok(row),
        Ok(RequirementUpdate::Diverged { head, .. }) => Err(StoreError::Constraint(
            requirement_draft_stale(draft.reference(), &head.key, base, head.version),
        )),
        // A base version the head has not reached has no revision to answer as the ancestor; the
        // row is still locked, so its key and version are the ones the refusal names.
        Err(StoreError::NotFound {
            entity: "requirement_revision",
            ..
        }) => {
            let head = sqlx::query!(
                r#"SELECT key AS "key!", version FROM requirement WHERE id = $1"#,
                target.as_uuid(),
            )
            .fetch_one(&mut *conn)
            .await
            .map_err(map_sqlx)?;
            Err(StoreError::Constraint(requirement_draft_stale(
                draft.reference(),
                &head.key,
                base,
                head.version,
            )))
        }
        Err(other) => Err(other),
    }
}

/// Marks `draft` `accepted` by `by`, with the version an amend or withdraw wrote and the
/// requirement each kept part minted (`texts` and `minted` run in position order).
async fn mark_accepted(
    conn: &mut PgConnection,
    draft: &StoredRequirementDraft,
    by: UserId,
    applied_version: Option<i32>,
    texts: &[RequirementDraftText],
    minted: &[Requirement],
) -> Result<()> {
    sqlx::query!(
        r#"UPDATE requirement_draft
              SET status = 'accepted', decided_by = $2, decided_at = clock_timestamp(),
                  applied_version = $3
            WHERE id = $1"#,
        draft.id.as_uuid(),
        by.as_uuid(),
        applied_version,
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if !minted.is_empty() {
        let positions: Vec<i16> = texts.iter().map(|text| text.position).collect();
        let ids: Vec<Uuid> = minted.iter().map(|row| row.id.as_uuid()).collect();
        sqlx::query!(
            r#"UPDATE requirement_draft_part p
                  SET minted_id = u.minted_id
                 FROM UNNEST($2::smallint[], $3::uuid[]) AS u(position, minted_id)
                WHERE p.draft_id = $1 AND p.position = u.position"#,
            draft.id.as_uuid(),
            &positions[..],
            &ids[..],
        )
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    }
    Ok(())
}

/// [`DraftStore::reject_requirement_draft`](htui_core::store::DraftStore::reject_requirement_draft),
/// in `MemStore`'s order: the pending check under the draft's row lock, then the reason (trimmed,
/// blank as none, refused by [`draft_reason_refusal`]), then the mark; an unknown `by` is the
/// foreign key's refusal.
pub(super) async fn reject(
    store: &PgStore,
    id: DraftId,
    by: UserId,
    reason: Option<String>,
) -> Result<StoredRequirementDraft> {
    let mut tx = store.pool.begin().await.map_err(map_sqlx)?;
    lock_pending(&mut tx, id).await?;
    let reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    if let Some(refusal) = reason.as_deref().and_then(draft_reason_refusal) {
        return Err(StoreError::Constraint(refusal));
    }
    sqlx::query!(
        r#"UPDATE requirement_draft
              SET status = 'rejected', decided_by = $2, decided_at = clock_timestamp(),
                  reason = $3
            WHERE id = $1"#,
        id.as_uuid(),
        by.as_uuid(),
        reason,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    let draft = read_on(&mut tx, id).await?.ok_or_else(|| {
        StoreError::Backend(format!(
            "requirement draft `{id}` was not found after its rejection"
        ))
    })?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(draft)
}
