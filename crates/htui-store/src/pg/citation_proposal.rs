//! Citation proposals on Postgres (MOD-136 M2 S3-S5, D6; `0063_coordinator_proposals.sql`).
//!
//! The two `DraftStore` methods for `citation_proposal`, called from `draft.rs`'s `impl
//! DraftStore for PgStore` as `status_request.rs`'s are. Online-only (`R-ID-6`): no `ReadStore`
//! read, cache table or index sees a proposal; the close-out preview reads the pending ones, and
//! `write/landing.rs`'s `close_out_on` settles them in the close's own transaction.
//!
//! A proposal is one transaction: the step and fence, the coordinator and its target
//! (`require_coordinator_target`, the item `FOR SHARE`), the cited requirement `FOR SHARE` with
//! the live citation, then, in `MemStore`'s order, S4's checks; an `amend` writes its requirement
//! draft through `requirement_draft::insert_in` before the proposal that names it, so a refusal
//! writes neither. Locks: the item (share), the requirement (share), the run's advisory lock
//! `citation_proposal:<run>`, then the run's `requirement_draft:<run>`; nothing takes them the
//! other way round, and a close-out's `FOR UPDATE` on the item only waits for this share.

use chrono::{DateTime, Utc};
use htui_core::model::{
    CITATION_PROPOSALS_PER_RUN, CitationAction, CitationKind, CitationProposal, CitationProposalId,
    DraftId, DraftRef, DraftStatus, ItemId, NewCitationProposal, NewRequirementDraft, ProjectId,
    RequirementDraftOp, RequirementId, RequirementState, RunId, StepId, UserId,
};
use htui_core::store::draft::{
    citation_not_suspect, citation_proposal_cap_reached, citation_proposal_rationale_refusal,
    citation_proposal_shape,
};
use htui_core::store::traits::{reconfirm_saw_another_version, requirement_withdrawn};
use htui_core::store::{
    Result, StepFence, StoreError, citation_key, new_requirement_draft_shape_refusal,
    new_requirement_draft_text_refusal,
};
use sqlx::PgConnection;

use super::PgStore;
use super::draft::require_coordinator_target;
use super::requirement_draft;
use super::write::{advisory_xact_lock, step_scope};
use crate::error::map_sqlx;

/// A row of `citation_proposal` with its requirement draft's number, before it is a
/// [`CitationProposal`].
struct ProposalRow {
    id: CitationProposalId,
    item_id: ItemId,
    requirement_id: RequirementId,
    kind: CitationKind,
    version_seen: i32,
    action: CitationAction,
    requirement_draft_id: Option<DraftId>,
    draft_number: Option<i64>,
    rationale: String,
    run_id: RunId,
    step_id: Option<StepId>,
    status: DraftStatus,
    decided_by: Option<UserId>,
    decided_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

impl ProposalRow {
    fn into_proposal(self) -> CitationProposal {
        CitationProposal {
            id: self.id,
            item_id: self.item_id,
            requirement_id: self.requirement_id,
            kind: self.kind,
            version_seen: self.version_seen,
            action: self.action,
            requirement_draft: self
                .requirement_draft_id
                .zip(self.draft_number)
                .map(|(id, number)| DraftRef { number, id }),
            rationale: self.rationale,
            run_id: self.run_id,
            step_id: self.step_id,
            status: self.status,
            decided_by: self.decided_by,
            decided_at: self.decided_at,
            created_at: self.created_at,
        }
    }
}

/// The proposal `id`, or `None`.
async fn read_on(
    conn: &mut PgConnection,
    id: CitationProposalId,
) -> Result<Option<CitationProposal>> {
    let row = sqlx::query_as!(
        ProposalRow,
        r#"SELECT p.id                   AS "id: CitationProposalId",
                  p.item_id              AS "item_id: ItemId",
                  p.requirement_id       AS "requirement_id: RequirementId",
                  p.kind                 AS "kind: CitationKind",
                  p.version_seen,
                  p.action               AS "action: CitationAction",
                  p.requirement_draft_id AS "requirement_draft_id: DraftId",
                  d.number               AS "draft_number?",
                  p.rationale,
                  p.run_id               AS "run_id: RunId",
                  p.step_id              AS "step_id: StepId",
                  p.status               AS "status: DraftStatus",
                  p.decided_by           AS "decided_by: UserId",
                  p.decided_at,
                  p.created_at
             FROM citation_proposal p
             LEFT JOIN requirement_draft d ON d.id = p.requirement_draft_id
            WHERE p.id = $1"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(row.map(ProposalRow::into_proposal))
}

/// [`DraftStore::propose_citation`](htui_core::store::DraftStore::propose_citation), whose doc is
/// the contract; the checks run in `MemStore`'s order.
pub(super) async fn propose(
    store: &PgStore,
    fence: StepFence,
    new: NewCitationProposal,
) -> Result<CitationProposal> {
    let mut tx = store.pool.begin().await.map_err(map_sqlx)?;
    let scope = step_scope(&mut tx, new.step, fence).await?;
    require_coordinator_target(&mut tx, scope.run, new.item).await?;
    let cited = sqlx::query!(
        r#"SELECT r.key                 AS "key!",
                  r.version             AS "version!",
                  r.state               AS "state: RequirementState",
                  r.project_id          AS "project_id: ProjectId",
                  ir.requirement_version AS "stamp!"
             FROM item_requirement ir
             JOIN requirement r ON r.id = ir.requirement_id
            WHERE ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
              AND ir.deleted_at IS NULL
              FOR SHARE OF r"#,
        new.item.as_uuid(),
        new.requirement.as_uuid(),
        new.kind.as_str(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "item_requirement",
        id: citation_key(new.item, new.requirement, new.kind),
    })?;
    // Review F1 3: nothing can act on a proposal against a withdrawn requirement.
    if cited.state == RequirementState::Withdrawn {
        return Err(StoreError::Constraint(requirement_withdrawn(&cited.key)));
    }
    if cited.version <= cited.stamp {
        return Err(StoreError::Constraint(citation_not_suspect(
            &cited.key, new.kind,
        )));
    }
    if cited.version != new.version_seen {
        return Err(StoreError::Constraint(reconfirm_saw_another_version(
            &cited.key,
            new.kind,
            new.version_seen,
            cited.version,
        )));
    }
    if new.amend.is_some() != (new.action == CitationAction::Amend) {
        return Err(StoreError::Constraint(citation_proposal_shape()));
    }
    let rationale = new.rationale.trim().to_owned();
    // Review F1 4: an amend's bad rationale is the proposal's refusal, before its draft's.
    if let Some(refusal) = citation_proposal_rationale_refusal(&rationale) {
        return Err(StoreError::Constraint(refusal));
    }
    let draft = new.amend.as_ref().map(|(id, amend)| NewRequirementDraft {
        id: *id,
        op: RequirementDraftOp::Amend,
        project_id: cited.project_id,
        target_id: Some(new.requirement),
        base_version: Some(new.version_seen),
        body: amend.body.clone(),
        rationale: amend.rationale.clone(),
        priority: amend.priority,
        why: rationale.clone(),
        parts: Vec::new(),
        step: new.step,
    });
    if let Some(draft) = &draft {
        if let Some(refusal) = new_requirement_draft_shape_refusal(draft) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = new_requirement_draft_text_refusal(draft) {
            return Err(StoreError::Constraint(refusal));
        }
    }
    // The run's proposals count one at a time: two fanned-out steps of one run proposing at once
    // would otherwise both count nineteen and both insert.
    advisory_xact_lock(&mut tx, format!("citation_proposal:{}", scope.run)).await?;
    let proposed: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM citation_proposal WHERE run_id = $1"#,
        scope.run.as_uuid(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    if usize::try_from(proposed).unwrap_or(usize::MAX) >= CITATION_PROPOSALS_PER_RUN {
        return Err(StoreError::Constraint(citation_proposal_cap_reached()));
    }
    let requirement_draft = match draft {
        Some(draft) => {
            Some(requirement_draft::insert_in(&mut tx, scope.run, draft, Some(new.item)).await?)
        }
        None => None,
    };
    sqlx::query!(
        r#"INSERT INTO citation_proposal (id, item_id, requirement_id, kind, version_seen, action,
                                          requirement_draft_id, rationale, run_id, step_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"#,
        new.id.as_uuid(),
        new.item.as_uuid(),
        new.requirement.as_uuid(),
        new.kind.as_str(),
        new.version_seen,
        new.action.as_str(),
        requirement_draft.as_ref().map(|draft| draft.id.as_uuid()),
        rationale,
        scope.run.as_uuid(),
        new.step.as_uuid(),
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    let proposal = read_on(&mut tx, new.id).await?.ok_or_else(|| {
        StoreError::Backend(format!(
            "citation proposal `{}` was not found after its insert",
            new.id
        ))
    })?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(proposal)
}

/// [`DraftStore::item_citation_proposals`](htui_core::store::DraftStore::item_citation_proposals).
pub(super) async fn item_pending(store: &PgStore, item: ItemId) -> Result<Vec<CitationProposal>> {
    let rows = sqlx::query_as!(
        ProposalRow,
        r#"SELECT p.id                   AS "id: CitationProposalId",
                  p.item_id              AS "item_id: ItemId",
                  p.requirement_id       AS "requirement_id: RequirementId",
                  p.kind                 AS "kind: CitationKind",
                  p.version_seen,
                  p.action               AS "action: CitationAction",
                  p.requirement_draft_id AS "requirement_draft_id: DraftId",
                  d.number               AS "draft_number?",
                  p.rationale,
                  p.run_id               AS "run_id: RunId",
                  p.step_id              AS "step_id: StepId",
                  p.status               AS "status: DraftStatus",
                  p.decided_by           AS "decided_by: UserId",
                  p.decided_at,
                  p.created_at
             FROM citation_proposal p
             LEFT JOIN requirement_draft d ON d.id = p.requirement_draft_id
            WHERE p.item_id = $1 AND p.status = 'pending'
            ORDER BY p.created_at, p.id"#,
        item.as_uuid(),
    )
    .fetch_all(&store.pool)
    .await
    .map_err(map_sqlx)?;
    Ok(rows.into_iter().map(ProposalRow::into_proposal).collect())
}
