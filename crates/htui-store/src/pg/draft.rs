//! Item drafts on Postgres (MOD-112 M5, plan D1-D8; `0050_item_drafts.sql`).
//!
//! The `DraftStore` impl lives here, a child of `pg` as `indexer_lease.rs`'s is, and is the only
//! Rust that names `item_draft` (plan D8): no `ReadStore` read, cache table or index sees a draft.
//! It reuses `write.rs`'s step fence (`step_scope`), mint (`mint_on`, `mint_item`'s statement
//! byte for byte) and link upsert, so a proposal is fenced as every step write is and an
//! acceptance mints and links as `mint_item` and a person's link do. Proposal, acceptance and
//! rejection are each one transaction; a refusal writes nothing, the key counter included. A
//! close-out with follow-ups (MOD-135 M3) runs `write.rs`'s close-out statements (`close_out_on`)
//! and the acceptance's mint, mark and link in one transaction, the drafts locked first.

use htui_core::model::item_spec::parse_title;
use htui_core::model::{
    AcceptDraft, AcceptRequirementDraft, AcceptedDraft, AcceptedRequirementDraft, CitationProposal,
    CloseOutAccept, CloseOutFollowUps, CloseOutWritten, CoordinatorOwner, DRAFTS_PER_RUN, Draft,
    DraftId, DraftRef, DraftStatus, DraftSubject, ItemId, ItemKindId, LinkKind,
    NewCitationProposal, NewDocument, NewDraft, NewItem, NewRequirementDraft, NewStatusRequest,
    ProjectId, RunId, RunKind, RunStepCommit, Scope, Status, StatusRequest, StatusRequestId,
    StepId, StoredRequirementDraft, UserId, WaitingDraft, WaitingStatusRequest, WaitingSubject,
    WorkspaceId,
};
use htui_core::store::draft::{
    coordinator_target_not_below, draft_reason_refusal, proposal_for_needs_a_coordinator,
    status_request_item_closed,
};
use htui_core::store::{
    DraftStore, Result, StepFence, StoreError, draft_body_refusal, draft_cap_reached,
    draft_decided, draft_needs_an_item_run, draft_title_refusal, follow_up_has_no_kind,
    follow_up_of_another_item, item_kind_not_in_project,
};
use uuid::Uuid;

use super::PgStore;
use super::citation_proposal;
use super::requirement_draft;
use super::status_request;
use super::write::{
    CLOSE_OUT_ATTEMPTS, advisory_xact_lock, key_share_item, mint_on, step_scope, upsert_link,
};
use crate::error::map_sqlx;

/// The draft `id` locked for its decision (`FOR UPDATE OF d`): its reference, its status and
/// the item it was proposed for: the proposing run's item, else the item a coordinator's turn
/// proposed it for (MOD-136 M2 S5). `NotFound item_draft` for an unknown id, `draft_decided` for a
/// decided one; the lock is held to the caller's commit, so a second decision waits for the
/// first and then reads it decided.
async fn lock_pending(conn: &mut sqlx::PgConnection, id: DraftId) -> Result<Option<ItemId>> {
    let row = sqlx::query!(
        r#"SELECT d.number,
                  d.status  AS "status: DraftStatus",
                  COALESCE(r.item_id, d.for_item_id) AS "run_item?: ItemId"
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

/// MOD-136 M2 S4: the coordinator whose turn `run` is, and the project it runs in: `run.kind`,
/// `run.project_id` and the project's `owner_workspace_id`, read on the caller's transaction
/// (`step_scope` answers no kind). `None` for an item run and for a chat run.
pub(super) async fn coordinator_of(
    conn: &mut sqlx::PgConnection,
    run: RunId,
) -> Result<Option<(CoordinatorOwner, ProjectId)>> {
    let row = sqlx::query!(
        r#"SELECT r.kind                 AS "kind: RunKind",
                  r.item_id              AS "item_id?: ItemId",
                  r.project_id           AS "project_id: ProjectId",
                  p.owner_workspace_id   AS "owner_workspace_id?: WorkspaceId"
             FROM run r JOIN project p ON p.id = r.project_id
            WHERE r.id = $1"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(row
        .filter(|row| row.kind == RunKind::Coordinator && row.item_id.is_none())
        .map(|row| {
            let owner = match row.owner_workspace_id {
                Some(workspace) => CoordinatorOwner::Workspace {
                    workspace,
                    scope_row: row.project_id,
                },
                None => CoordinatorOwner::Project(row.project_id),
            };
            (owner, row.project_id)
        }))
}

/// MOD-136 M4 S3: the projects below a coordinator turn that runs in `turn_project`: the
/// project itself, and, when it is a workspace's scope row, its `workspace_project` members after
/// it, by position (ties by slug). Mem's `State::coordinator_below` is the same set.
pub(super) async fn coordinator_below(
    conn: &mut sqlx::PgConnection,
    turn_project: ProjectId,
) -> Result<Vec<ProjectId>> {
    let rows = sqlx::query!(
        r#"SELECT q.project_id AS "project_id!: ProjectId"
             FROM (SELECT s.id AS project_id, 0 AS grp, 0 AS position, ''::text AS slug
                     FROM project s
                    WHERE s.id = $1
                   UNION ALL
                   SELECT wp.project_id, 1, wp.position, m.slug
                     FROM project s
                     JOIN workspace_project wp ON wp.workspace_id = s.owner_workspace_id
                     JOIN project m            ON m.id = wp.project_id
                    WHERE s.id = $1) q
            ORDER BY q.grp, q.position, q.slug"#,
        turn_project.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(rows.into_iter().map(|row| row.project_id).collect())
}

/// MOD-136 M2 S4, after the step and fence: the run is a coordinator's turn
/// ([`proposal_for_needs_a_coordinator`]), and `for_item` exists (`NotFound item`), is below the
/// coordinator (the project the turn runs in and, for a scope row's turn, the workspace's members,
/// [`coordinator_below`]; else [`coordinator_target_not_below`]) and is
/// not closed ([`status_request_item_closed`]). The item is read `FOR SHARE`, so it cannot be
/// deleted before the proposal commits.
pub(super) async fn require_coordinator_target(
    conn: &mut sqlx::PgConnection,
    run: RunId,
    for_item: ItemId,
) -> Result<()> {
    let Some((_, turn_project)) = coordinator_of(&mut *conn, run).await? else {
        return Err(StoreError::Constraint(proposal_for_needs_a_coordinator()));
    };
    let item = sqlx::query!(
        r#"SELECT i.key        AS "key!",
                  i.project_id AS "project_id: ProjectId",
                  i.status     AS "status: Status"
             FROM item i
            WHERE i.id = $1
              FOR SHARE OF i"#,
        for_item.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "item",
        id: for_item.to_string(),
    })?;
    if !coordinator_below(&mut *conn, turn_project)
        .await?
        .contains(&item.project_id)
    {
        let slug = sqlx::query_scalar!(
            r#"SELECT slug FROM project WHERE id = $1"#,
            turn_project.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        return Err(StoreError::Constraint(coordinator_target_not_below(
            &item.key, &slug,
        )));
    }
    if item.status == Status::Closed {
        return Err(StoreError::Constraint(status_request_item_closed(
            &item.key,
        )));
    }
    Ok(())
}

/// MOD-136 M2 S6: who a pending draft's run is on the waiting list: the item run's item (with the
/// key parts the list sorts by), or a coordinator turn's owner (`owner_workspace_id` is its
/// project's, so a scope row's turn is the workspace's). A run of neither kind is none.
pub(super) fn waiting_proposer(
    item: (Option<ItemId>, Option<String>, Option<String>, Option<i32>),
    run_kind: RunKind,
    owner_workspace_id: Option<WorkspaceId>,
    project: ProjectId,
) -> Option<WaitingSubject> {
    match item {
        (Some(item), Some(item_key), Some(key_prefix), Some(key_number)) => {
            Some(WaitingSubject::Item {
                item,
                item_key,
                key_prefix,
                key_number,
            })
        }
        (None, ..) if run_kind == RunKind::Coordinator => {
            Some(WaitingSubject::Coordinator(match owner_workspace_id {
                Some(workspace) => CoordinatorOwner::Workspace {
                    workspace,
                    scope_row: project,
                },
                None => CoordinatorOwner::Project(project),
            }))
        }
        _ => None,
    }
}

/// MOD-135 M3: the draft reads and writes `accept_draft` and `close_out_with_follow_ups` share,
/// on the caller's connection. Associated fns at the trait impl's depth, so each `r#"…"#` keeps
/// its statement's bytes and with them its `.sqlx` entry (D10).
impl PgStore {
    /// Draft `id` on `conn`, as [`DraftStore::draft`] reads it; `None` for an unknown id.
    async fn draft_on(conn: &mut sqlx::PgConnection, id: DraftId) -> Result<Option<Draft>> {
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
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)
    }

    /// `propose_draft`'s checks from the kind's project on, then its insert, on the caller's
    /// transaction: the kind's project, the title and body, the run's cap, then the row.
    /// `for_item` is the item a coordinator's follow-up is for (MOD-136 M2 S3).
    async fn insert_draft(
        conn: &mut sqlx::PgConnection,
        run: RunId,
        new: NewDraft,
        for_item: Option<ItemId>,
    ) -> Result<Draft> {
        if kind_project(&mut *conn, new.kind_id)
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
        advisory_xact_lock(&mut *conn, format!("item_draft:{run}")).await?;
        let proposed: i64 = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM item_draft WHERE run_id = $1"#,
            run.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        if usize::try_from(proposed).unwrap_or(usize::MAX) >= DRAFTS_PER_RUN {
            return Err(StoreError::Constraint(draft_cap_reached()));
        }
        sqlx::query_as!(
            Draft,
            r#"INSERT INTO item_draft (id, project_id, kind_id, title, body, run_id, step_id,
                                       for_item_id)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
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
            run.as_uuid(),
            new.step.as_uuid(),
            for_item.map(ItemId::as_uuid),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)
    }

    /// Marks draft `draft` `accepted` by `by` with the minted `item`, as
    /// [`DraftStore::accept_draft`] does, and answers the row as stored.
    async fn mark_accepted(
        conn: &mut sqlx::PgConnection,
        draft: DraftId,
        item: ItemId,
        by: UserId,
    ) -> Result<Draft> {
        sqlx::query_as!(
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
            draft.as_uuid(),
            item.as_uuid(),
            by.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)
    }

    /// One attempt of [`DraftStore::close_out_with_follow_ups`], whose doc is the contract.
    /// `Ok(Err(_))` is the driver's `40P01`/`40001` at the close-out's item lock: the
    /// transaction is rolled back with nothing written, and the caller may run it again.
    ///
    /// # Errors
    ///
    /// Every refusal and failure of `close_out_with_follow_ups` but that one.
    async fn close_out_with_follow_ups_once(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<std::result::Result<CloseOutWritten, sqlx::Error>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        // D4 step 1, under each draft's row lock, in draft-id order: unknown or decided
        // (`lock_pending`), proposed by a run of another item, then with no kind.
        let mut decided = Vec::with_capacity(follow_ups.accepted.len());
        for (&id, &minted) in &follow_ups.accepted {
            let proposing = lock_pending(&mut tx, id).await?;
            let row = Self::draft_on(&mut tx, id)
                .await?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "item_draft",
                    id: id.to_string(),
                })?;
            if proposing != Some(item) {
                return Err(StoreError::Constraint(follow_up_of_another_item(
                    row.reference(),
                    item,
                )));
            }
            let Some(kind_id) = row.kind_id else {
                return Err(StoreError::Constraint(follow_up_has_no_kind(
                    row.reference(),
                )));
            };
            decided.push((row, kind_id, minted));
        }
        // D4 step 2: the close-out's own guards and writes, unchanged.
        let summary = match Box::pin(PgStore::close_out_on(
            &mut tx, item, accept, summary, commits,
        ))
        .await?
        {
            Ok(summary) => summary,
            Err(err) => return Ok(Err(err)),
        };
        // D4 step 3: each mint, the mark, then the `origin` link as a person's.
        let mut written = Vec::with_capacity(decided.len());
        for (row, kind_id, minted) in decided {
            let new = NewItem {
                id: minted,
                project_id: row.project_id,
                kind_id,
                title: row.title,
                body: row.body,
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: follow_ups.decided_by,
                box_id: follow_ups.box_id,
            };
            // `None` means `mint_on`'s kind or target guard fired, which step 1 already ruled
            // out (the kind exists and is the draft's project's, MOD-112 D5); explained as
            // `accept_draft` explains it. A caller's duplicate item id or unknown author fails
            // the statement itself, comes back through `?`, and the transaction rolls back.
            let Some(new_item) = Box::pin(mint_on(&mut tx, &new)).await? else {
                tx.rollback().await.map_err(map_sqlx)?;
                return Err(self.mint_refusal(&new).await);
            };
            let draft =
                Self::mark_accepted(&mut tx, row.id, new_item.id, follow_ups.decided_by).await?;
            let origin = Box::pin(upsert_link(
                &mut tx,
                new_item.id,
                item,
                LinkKind::Origin,
                None,
            ))
            .await?;
            written.push(AcceptedDraft {
                item: new_item,
                draft,
                origin: Some(origin),
            });
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Ok(CloseOutWritten {
            summary,
            follow_ups: written,
        }))
    }
}

impl DraftStore for PgStore {
    async fn propose_draft(&self, fence: StepFence, new: NewDraft) -> Result<Draft> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, new.step, fence).await?;
        // A coordinator's turn has no item and may propose (MOD-136 M2 S4); a chat run may not.
        if scope.item.is_none() && coordinator_of(&mut tx, scope.run).await?.is_none() {
            return Err(StoreError::Constraint(draft_needs_an_item_run()));
        }
        let draft = Self::insert_draft(&mut tx, scope.run, new, None).await?;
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
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        Self::draft_on(&mut conn, id).await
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
                      p.slug         AS target_slug,
                      k.prefix       AS "kind_prefix?",
                      d.title,
                      d.created_at
                 FROM item_draft d
                 JOIN run r       ON r.id = d.run_id
                 JOIN project pj  ON pj.id = r.project_id
                 LEFT JOIN item i ON i.id = r.item_id
                 JOIN run_step s  ON s.id = d.step_id
                 JOIN project p   ON p.id = d.project_id
                 LEFT JOIN item_kind k ON k.id = d.kind_id
                WHERE d.status = 'pending'
                  AND ((i.id IS NOT NULL AND i.project_id = ANY($1))
                    OR (r.kind = 'coordinator' AND r.project_id = ANY($1)))"#,
            &projects[..],
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let mut out: Vec<WaitingDraft> = rows
            .into_iter()
            .filter_map(|row| {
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
                    kind_prefix: row.kind_prefix,
                    title: row.title,
                    created_at: row.created_at,
                    subject: DraftSubject::Item,
                })
            })
            .collect();
        WaitingDraft::sort_canonical(&mut out);
        Ok(out)
    }

    /// Plan D6, in `MemStore`'s order: the pending check under the draft's row lock, a known kind
    /// of another project, the mint (`mint_item`'s statement), the mark, then the `origin` link
    /// as a person's. A refused mint rolls the transaction back, so no key number is consumed,
    /// and is then explained as `mint_item` explains it. Locks: the draft, then the proposing
    /// item `FOR KEY SHARE` (MOD-135 M3 D4), then the key counter.
    async fn accept_draft(&self, accept: AcceptDraft) -> Result<AcceptedDraft> {
        let new = accept.item;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let proposing = lock_pending(&mut tx, accept.draft).await?;
        // MOD-135 M3 D4: the `origin` insert's foreign-key lock on the proposing item, taken
        // before the mint holds the key counter. A close-out accepting a sibling draft of the
        // same `(project, prefix)` holds the item `FOR UPDATE` and then mints; had this accept
        // held the counter while it waited on the item, the two would close a cycle (`40P01`).
        if let Some(to) = proposing {
            key_share_item(&mut tx, to).await?;
        }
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
        let draft = Self::mark_accepted(&mut tx, accept.draft, item.id, new.created_by).await?;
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

    /// MOD-135 M3 D3, D4: the drafts are locked `FOR UPDATE` first, in id order
    /// (`lock_pending`), then the close-out takes its advisory lock, requirement locks and item
    /// lock (`close_out_on`), then each draft is minted, marked and linked; one transaction, so
    /// a refusal anywhere writes nothing. Drafts come before the item because `accept_draft`
    /// locks its draft and only then the proposing item (`FOR KEY SHARE`, the `origin` insert's
    /// foreign key): the other order would hold the item while waiting on a draft an accept
    /// holds while it waits on the item. With drafts first, whichever transaction reaches a draft
    /// first runs to its commit and the other reads it decided. A `40P01` at the close-out's item
    /// lock re-runs the whole write, as `close_out_accepted` does (`CLOSE_OUT_ATTEMPTS`).
    async fn close_out_with_follow_ups(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<CloseOutWritten> {
        let mut attempt = 1;
        loop {
            match Box::pin(self.close_out_with_follow_ups_once(
                item,
                accept,
                follow_ups,
                summary.clone(),
                commits,
            ))
            .await?
            {
                Ok(written) => return Ok(written),
                Err(_) if attempt < CLOSE_OUT_ATTEMPTS => attempt += 1,
                Err(err) => return Err(map_sqlx(err)),
            }
        }
    }

    /// MOD-136 M2 S4: the fence, the coordinator and its target (read `FOR SHARE`), then
    /// `propose_draft`'s own checks, in `MemStore`'s order.
    async fn propose_follow_up(
        &self,
        fence: StepFence,
        new: NewDraft,
        for_item: ItemId,
    ) -> Result<Draft> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, new.step, fence).await?;
        require_coordinator_target(&mut tx, scope.run, for_item).await?;
        let draft = Self::insert_draft(&mut tx, scope.run, new, Some(for_item)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(draft)
    }

    async fn propose_resolution(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
        for_item: ItemId,
    ) -> Result<StatusRequest> {
        status_request::propose(self, fence, new, Some(for_item)).await
    }

    async fn follow_ups_for(&self, item: ItemId) -> Result<Vec<Draft>> {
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
                WHERE for_item_id = $1 AND status = 'pending'
                ORDER BY number"#,
            item.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // -- MOD-136 M2: citation proposals, in `citation_proposal.rs`.

    async fn propose_citation(
        &self,
        fence: StepFence,
        new: NewCitationProposal,
    ) -> Result<CitationProposal> {
        citation_proposal::propose(self, fence, new).await
    }

    async fn item_citation_proposals(&self, item: ItemId) -> Result<Vec<CitationProposal>> {
        citation_proposal::item_pending(self, item).await
    }

    // -- MOD-118 M4: requirement drafts, in `requirement_draft.rs` so this impl stays one block.

    async fn propose_requirement_draft(
        &self,
        fence: StepFence,
        new: NewRequirementDraft,
    ) -> Result<StoredRequirementDraft> {
        requirement_draft::propose(self, fence, new).await
    }

    async fn run_requirement_drafts(&self, run: RunId) -> Result<Vec<StoredRequirementDraft>> {
        requirement_draft::run_drafts(self, run).await
    }

    async fn requirement_draft(&self, id: DraftId) -> Result<Option<StoredRequirementDraft>> {
        requirement_draft::get(self, id).await
    }

    async fn pending_requirement_drafts(&self, scope: &Scope) -> Result<Vec<WaitingDraft>> {
        requirement_draft::pending(self, scope).await
    }

    async fn requirement_drafts_touching(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<StoredRequirementDraft>> {
        requirement_draft::touching(self, projects).await
    }

    async fn accept_requirement_draft(
        &self,
        accept: AcceptRequirementDraft,
    ) -> Result<AcceptedRequirementDraft> {
        requirement_draft::accept(self, accept).await
    }

    async fn reject_requirement_draft(
        &self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<StoredRequirementDraft> {
        requirement_draft::reject(self, id, by, reason).await
    }

    // -- MOD-154: typed status requests, in `status_request.rs`.

    async fn propose_status_request(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
    ) -> Result<StatusRequest> {
        status_request::propose(self, fence, new, None).await
    }

    async fn run_status_requests(&self, run: RunId) -> Result<Vec<StatusRequest>> {
        status_request::run_requests(self, run).await
    }

    async fn item_pending_status_requests(&self, item: ItemId) -> Result<Vec<StatusRequest>> {
        status_request::item_pending(self, item).await
    }

    async fn status_request(&self, id: StatusRequestId) -> Result<Option<StatusRequest>> {
        status_request::get(self, id).await
    }

    async fn pending_status_requests(&self, scope: &Scope) -> Result<Vec<WaitingStatusRequest>> {
        status_request::pending(self, scope).await
    }

    async fn accept_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
    ) -> Result<StatusRequest> {
        status_request::accept(self, id, by).await
    }

    async fn reject_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<StatusRequest> {
        status_request::reject(self, id, by, reason).await
    }
}
