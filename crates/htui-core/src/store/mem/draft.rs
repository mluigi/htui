//! `impl DraftStore for MemStore` (MOD-112 M5, plan D4-D8): each method one `read` or `write`
//! closure over [`State`], with `PgStore`'s check order and refusal texts. A child module of
//! `mem.rs`, so it reaches `State`'s private `step_scope`, `mint`, `close_out` and `upsert_link`.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};

use super::{MemStore, State, require_author};
use crate::model::item_spec::parse_title;
use crate::model::{
    AcceptDraft, AcceptRequirementDraft, AcceptedDraft, AcceptedRequirementDraft, BoxId,
    CITATION_PROPOSALS_PER_RUN, CitationAction, CitationKind, CitationProposal, CloseOutAccept,
    CloseOutFollowUps, CloseOutWritten, CoordinatorOwner, DRAFTS_PER_RUN, Draft, DraftId,
    DraftStatus, DraftSubject, Item, ItemId, LinkKind, NewCitationProposal, NewDocument, NewDraft,
    NewItem, NewRequirement, NewRequirementDraft, NewStatusRequest, ProjectId,
    REQUIREMENT_DRAFTS_PER_RUN, Requirement, RequirementDraftOp, RequirementDraftPart,
    RequirementDraftText, RequirementId, RequirementPatch, RequirementState, RequirementUpdate,
    Run, RunId, RunKind, RunStep, RunStepCommit, STATUS_REQUESTS_PER_RUN, Scope, Status,
    StatusRequest, StatusRequestId, StoredRequirementDraft, UserId, WaitingDraft,
    WaitingStatusRequest, WaitingSubject,
};
use crate::store::draft::{
    RequirementDraftRevision, citation_not_suspect, citation_proposal_cap_reached,
    citation_proposal_rationale_refusal, citation_proposal_shape, coordinator_amend_needs_an_item,
    coordinator_target_not_below, draft_reason_refusal, proposal_for_needs_a_coordinator,
    requirement_draft_revision, status_request_accept_closed, status_request_cap_reached,
    status_request_decided, status_request_decision_reason_refusal, status_request_item_closed,
    status_request_needs_an_item_run, status_request_reason_refusal,
    status_request_resolution_needs_closed,
};
use crate::store::error::{Result, StoreError};
use crate::store::traits::{reconfirm_saw_another_version, requirement_withdrawn};
use crate::store::{
    DraftStore, StepFence, accept_requirement_draft_text_refusal,
    accept_requirement_draft_texts_refusal, already_exists, citation_key, draft_body_refusal,
    draft_cap_reached, draft_decided, draft_needs_an_item_run, draft_title_refusal,
    follow_up_has_no_kind, follow_up_of_another_item, item_kind_not_in_project,
    new_requirement_draft_shape_refusal, new_requirement_draft_text_refusal, references_no_row,
    requirement_draft_area_refusal, requirement_draft_cap_reached, requirement_draft_shape,
    requirement_draft_stale, requirement_draft_texts, requirement_draft_title,
};

impl DraftStore for MemStore {
    async fn propose_draft(&self, fence: StepFence, new: NewDraft) -> Result<Draft> {
        let now = self.now();
        self.write(|state| state.propose_draft(fence, new, now))
    }

    async fn run_drafts(&self, run: RunId) -> Result<Vec<Draft>> {
        Ok(self.read(|state| {
            let mut rows: Vec<Draft> = state
                .drafts
                .iter()
                .filter(|row| row.run_id == run)
                .cloned()
                .collect();
            rows.sort_by_key(|row| row.number);
            rows
        }))
    }

    async fn draft(&self, id: DraftId) -> Result<Option<Draft>> {
        Ok(self.read(|state| state.drafts.iter().find(|row| row.id == id).cloned()))
    }

    async fn draft_of_item(&self, item: ItemId) -> Result<Option<Draft>> {
        Ok(self.read(|state| {
            state
                .drafts
                .iter()
                .find(|row| row.item_id == Some(item))
                .cloned()
        }))
    }

    async fn pending_drafts(&self, scope: &Scope) -> Result<Vec<WaitingDraft>> {
        Ok(self.read(|state| state.pending_drafts(scope)))
    }

    async fn accept_draft(&self, accept: AcceptDraft) -> Result<AcceptedDraft> {
        let now = self.now();
        self.write(|state| state.accept_draft(accept, now))
    }

    async fn reject_draft(&self, id: DraftId, by: UserId, reason: Option<String>) -> Result<Draft> {
        let now = self.now();
        self.write(|state| state.reject_draft(id, by, reason, now))
    }

    async fn close_out_with_follow_ups(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<CloseOutWritten> {
        let now = self.now();
        self.write(|state| {
            state.close_out_with_follow_ups(item, accept, follow_ups, summary, commits, now)
        })
    }

    async fn propose_follow_up(
        &self,
        fence: StepFence,
        new: NewDraft,
        for_item: ItemId,
    ) -> Result<Draft> {
        let now = self.now();
        self.write(|state| state.propose_follow_up(fence, new, for_item, now))
    }

    async fn propose_resolution(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
        for_item: ItemId,
    ) -> Result<StatusRequest> {
        let now = self.now();
        self.write(|state| state.propose_resolution(fence, new, for_item, now))
    }

    async fn follow_ups_for(&self, item: ItemId) -> Result<Vec<Draft>> {
        Ok(self.read(|state| state.follow_ups_for(item)))
    }

    async fn propose_citation(
        &self,
        fence: StepFence,
        new: NewCitationProposal,
    ) -> Result<CitationProposal> {
        let now = self.now();
        self.write(|state| state.propose_citation(fence, new, now))
    }

    async fn item_citation_proposals(&self, item: ItemId) -> Result<Vec<CitationProposal>> {
        Ok(self.read(|state| state.item_citation_proposals(item)))
    }

    async fn propose_requirement_draft(
        &self,
        fence: StepFence,
        new: NewRequirementDraft,
    ) -> Result<StoredRequirementDraft> {
        let now = self.now();
        self.write(|state| state.propose_requirement_draft(fence, new, now))
    }

    async fn run_requirement_drafts(&self, run: RunId) -> Result<Vec<StoredRequirementDraft>> {
        Ok(self.read(|state| {
            let mut rows: Vec<StoredRequirementDraft> = state
                .requirement_drafts
                .values()
                .filter(|row| row.run_id == run)
                .cloned()
                .collect();
            rows.sort_by_key(|row| row.number);
            rows
        }))
    }

    async fn requirement_draft(&self, id: DraftId) -> Result<Option<StoredRequirementDraft>> {
        Ok(self.read(|state| state.requirement_drafts.get(&id).cloned()))
    }

    async fn pending_requirement_drafts(&self, scope: &Scope) -> Result<Vec<WaitingDraft>> {
        Ok(self.read(|state| state.pending_requirement_drafts(scope)))
    }

    async fn requirement_drafts_touching(
        &self,
        projects: &[ProjectId],
    ) -> Result<Vec<StoredRequirementDraft>> {
        Ok(self.read(|state| {
            let mut rows: Vec<StoredRequirementDraft> = state
                .requirement_drafts
                .values()
                .filter(|row| {
                    row.status == DraftStatus::Pending
                        && (projects.contains(&row.project_id)
                            || row
                                .parts
                                .iter()
                                .any(|part| projects.contains(&part.project_id)))
                })
                .cloned()
                .collect();
            rows.sort_by_key(|row| row.number);
            rows
        }))
    }

    async fn accept_requirement_draft(
        &self,
        accept: AcceptRequirementDraft,
    ) -> Result<AcceptedRequirementDraft> {
        let now = self.now();
        self.write(|state| state.accept_requirement_draft(accept, now))
    }

    async fn reject_requirement_draft(
        &self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<StoredRequirementDraft> {
        let now = self.now();
        self.write(|state| state.reject_requirement_draft(id, by, reason, now))
    }

    async fn propose_status_request(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
    ) -> Result<StatusRequest> {
        let now = self.now();
        self.write(|state| state.propose_status_request(fence, new, now))
    }

    async fn run_status_requests(&self, run: RunId) -> Result<Vec<StatusRequest>> {
        Ok(self.read(|state| {
            let mut rows: Vec<StatusRequest> = state
                .status_requests
                .values()
                .filter(|row| row.run_id == run)
                .cloned()
                .collect();
            rows.sort_by_key(|row| (row.created_at, row.id));
            rows
        }))
    }

    async fn item_pending_status_requests(&self, item: ItemId) -> Result<Vec<StatusRequest>> {
        Ok(self.read(|state| {
            let mut rows: Vec<StatusRequest> = state
                .status_requests
                .values()
                .filter(|row| row.item_id == item && row.status == DraftStatus::Pending)
                .cloned()
                .collect();
            rows.sort_by_key(|row| (row.created_at, row.id));
            rows
        }))
    }

    async fn status_request(&self, id: StatusRequestId) -> Result<Option<StatusRequest>> {
        Ok(self.read(|state| state.status_requests.get(&id).cloned()))
    }

    async fn pending_status_requests(&self, scope: &Scope) -> Result<Vec<WaitingStatusRequest>> {
        Ok(self.read(|state| state.pending_status_requests(scope)))
    }

    async fn accept_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
    ) -> Result<StatusRequest> {
        let now = self.now();
        self.write(|state| state.accept_status_request(id, by, now))
    }

    async fn reject_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
        reason: Option<String>,
    ) -> Result<StatusRequest> {
        let now = self.now();
        self.write(|state| state.reject_status_request(id, by, reason, now))
    }
}

impl State {
    /// Whether `run` is a coordinator's turn (MOD-136 M1): an item-less run of kind
    /// `coordinator`. A chat run has no item either, and is not one.
    fn is_coordinator_turn(&self, run: RunId) -> bool {
        self.runs
            .get(&run)
            .is_some_and(|row| row.kind == RunKind::Coordinator && row.item_id.is_none())
    }

    /// The coordinator that owns the turn `run`: the workspace's when the run's project is its
    /// scope row, else the project's own.
    fn coordinator_owner(&self, run: &Run) -> Option<CoordinatorOwner> {
        Some(
            match self.projects.get(&run.project_id)?.owner_workspace_id {
                Some(workspace) => CoordinatorOwner::Workspace {
                    workspace,
                    scope_row: run.project_id,
                },
                None => CoordinatorOwner::Project(run.project_id),
            },
        )
    }

    /// The item draft or requirement draft `draft`, written by `run`, was proposed for: its
    /// run's item, else (a coordinator's turn has none) the item it is for.
    fn proposing_item(&self, draft: DraftId, run: RunId) -> Option<ItemId> {
        self.runs
            .get(&run)
            .and_then(|row| row.item_id)
            .or_else(|| self.draft_for.get(&draft).copied())
    }

    /// MOD-136 M4 S3: the projects below a coordinator turn that runs in `turn_project`: the
    /// project itself, and, when it is a workspace's scope row, its `workspace_project` members
    /// after it by position.
    fn coordinator_below(&self, turn_project: ProjectId) -> Vec<ProjectId> {
        let mut below = vec![turn_project];
        let Some(workspace) = self
            .projects
            .get(&turn_project)
            .and_then(|project| project.owner_workspace_id)
        else {
            return below;
        };
        let mut members: Vec<_> = self
            .workspace_projects
            .iter()
            .filter(|link| link.workspace_id == workspace)
            .collect();
        members.sort_by_key(|link| link.position);
        below.extend(members.into_iter().map(|link| link.project_id));
        below
    }

    /// MOD-136 M2 S4, in `PgStore`'s order after the step and fence: the run is a coordinator's
    /// turn; `for_item` exists (`NotFound item`), is below the coordinator (the project the turn
    /// runs in, and, for a scope row's turn, the workspace's members: M4 S3) and is not closed.
    fn require_coordinator_target(&self, run: RunId, for_item: ItemId) -> Result<()> {
        let Some(turn) = self
            .runs
            .get(&run)
            .filter(|row| row.kind == RunKind::Coordinator && row.item_id.is_none())
        else {
            return Err(StoreError::Constraint(proposal_for_needs_a_coordinator()));
        };
        let item = self
            .items
            .get(&for_item)
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: for_item.to_string(),
            })?;
        if !self
            .coordinator_below(turn.project_id)
            .contains(&item.project_id)
        {
            let slug = self
                .projects
                .get(&turn.project_id)
                .map(|project| project.slug.as_str())
                .unwrap_or_default();
            return Err(StoreError::Constraint(coordinator_target_not_below(
                &item.key, slug,
            )));
        }
        if item.status == Status::Closed {
            return Err(StoreError::Constraint(status_request_item_closed(
                &item.key,
            )));
        }
        Ok(())
    }

    /// MOD-136 M2 S4: `propose_draft`'s checks after the fence, with the proposing run's item
    /// replaced by a coordinator's turn, which has none and may propose.
    fn propose_follow_up(
        &mut self,
        fence: StepFence,
        new: NewDraft,
        for_item: ItemId,
        now: DateTime<Utc>,
    ) -> Result<Draft> {
        let (run, _, _) = self.step_scope(new.step, fence)?;
        self.require_coordinator_target(run, for_item)?;
        self.write_draft(run, new, Some(for_item), now)
    }

    /// MOD-136 M2 S4: `propose_status_request`'s checks after the fence, for the item a
    /// coordinator's turn names.
    fn propose_resolution(
        &mut self,
        fence: StepFence,
        new: NewStatusRequest,
        for_item: ItemId,
        now: DateTime<Utc>,
    ) -> Result<StatusRequest> {
        let (run, _, _) = self.step_scope(new.step, fence)?;
        self.require_coordinator_target(run, for_item)?;
        self.write_status_request(run, for_item, new, now)
    }

    /// MOD-136 M2 S3: the pending item drafts proposed for `item`, by number.
    fn follow_ups_for(&self, item: ItemId) -> Vec<Draft> {
        let mut rows: Vec<Draft> = self
            .drafts
            .iter()
            .filter(|row| {
                row.status == DraftStatus::Pending && self.draft_for.get(&row.id) == Some(&item)
            })
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.number);
        rows
    }

    /// MOD-136 M2 S4, in `PgStore`'s order after the step and fence: the coordinator and its
    /// target, the live citation, that its requirement is not withdrawn, that it is suspect, read
    /// at its head, the shape, the rationale, an amend's draft, then the caps. Every refusal is decided before the first write, so an amend's requirement
    /// draft and its proposal are written together or not at all.
    fn propose_citation(
        &mut self,
        fence: StepFence,
        new: NewCitationProposal,
        now: DateTime<Utc>,
    ) -> Result<CitationProposal> {
        let (run, _, _) = self.step_scope(new.step, fence)?;
        self.require_coordinator_target(run, new.item)?;
        let stamp = self
            .item_requirements
            .iter()
            .find(|row| {
                row.item_id == new.item
                    && row.requirement_id == new.requirement
                    && row.kind == new.kind
                    && row.deleted_at.is_none()
            })
            .map(|row| row.requirement_version)
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(new.item, new.requirement, new.kind),
            })?;
        let head = self
            .requirements
            .get(&new.requirement)
            .ok_or_else(|| StoreError::NotFound {
                entity: "requirement",
                id: new.requirement.to_string(),
            })?;
        // Review F1 3: nothing can act on a proposal against a withdrawn requirement.
        if head.state == RequirementState::Withdrawn {
            return Err(StoreError::Constraint(requirement_withdrawn(&head.key)));
        }
        if !head.makes_suspect(stamp) {
            return Err(StoreError::Constraint(citation_not_suspect(
                &head.key, new.kind,
            )));
        }
        if head.version != new.version_seen {
            return Err(StoreError::Constraint(reconfirm_saw_another_version(
                &head.key,
                new.kind,
                new.version_seen,
                head.version,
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
            project_id: head.project_id,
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
        if self
            .citation_proposals
            .values()
            .filter(|row| row.run_id == run)
            .count()
            >= CITATION_PROPOSALS_PER_RUN
        {
            return Err(StoreError::Constraint(citation_proposal_cap_reached()));
        }
        if self.citation_proposals.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "citation_proposal",
                new.id,
            )));
        }
        let requirement_draft = match draft {
            Some(draft) => Some(
                self.write_requirement_draft(run, draft, Some(new.item), now)?
                    .reference(),
            ),
            None => None,
        };
        let proposal = CitationProposal {
            id: new.id,
            item_id: new.item,
            requirement_id: new.requirement,
            kind: new.kind,
            version_seen: new.version_seen,
            action: new.action,
            requirement_draft,
            rationale,
            run_id: run,
            step_id: Some(new.step),
            status: DraftStatus::Pending,
            decided_by: None,
            decided_at: None,
            created_at: now,
        };
        self.citation_proposals
            .insert(proposal.id, proposal.clone());
        Ok(proposal)
    }

    /// MOD-136 M2 S3: the pending citation proposals of `item`, by `(created_at, id)`.
    fn item_citation_proposals(&self, item: ItemId) -> Vec<CitationProposal> {
        let mut rows: Vec<CitationProposal> = self
            .citation_proposals
            .values()
            .filter(|row| row.item_id == item && row.status == DraftStatus::Pending)
            .cloned()
            .collect();
        rows.sort_by_key(|row| (row.created_at, row.id));
        rows
    }

    /// Plan D5, in its order: the step and fence, the run's item (a coordinator's turn has none
    /// and may propose), the kind's project, the text, the cap. Every refusal is decided before
    /// the push.
    fn propose_draft(
        &mut self,
        fence: StepFence,
        new: NewDraft,
        now: DateTime<Utc>,
    ) -> Result<Draft> {
        let (run, item, _) = self.step_scope(new.step, fence)?;
        if item.is_none() && !self.is_coordinator_turn(run) {
            return Err(StoreError::Constraint(draft_needs_an_item_run()));
        }
        self.write_draft(run, new, None, now)
    }

    /// [`State::propose_draft`]'s checks from the kind's project on, then the push; `for_item` is
    /// the item a coordinator's follow-up is for.
    fn write_draft(
        &mut self,
        run: RunId,
        new: NewDraft,
        for_item: Option<ItemId>,
        now: DateTime<Utc>,
    ) -> Result<Draft> {
        if self
            .kinds
            .get(&new.kind_id)
            .is_none_or(|kind| kind.project_id != new.project_id)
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
        if self.drafts.iter().filter(|row| row.run_id == run).count() >= DRAFTS_PER_RUN {
            return Err(StoreError::Constraint(draft_cap_reached()));
        }
        if self.drafts.iter().any(|row| row.id == new.id) {
            return Err(StoreError::Constraint(already_exists("item_draft", new.id)));
        }
        self.draft_numbers += 1;
        let draft = Draft {
            id: new.id,
            number: self.draft_numbers,
            project_id: new.project_id,
            kind_id: Some(new.kind_id),
            title,
            body: new.body,
            run_id: run,
            step_id: Some(new.step),
            status: DraftStatus::Pending,
            item_id: None,
            decided_by: None,
            decided_at: None,
            reason: None,
            created_at: now,
        };
        self.drafts.push(draft.clone());
        if let Some(item) = for_item {
            self.draft_for.insert(draft.id, item);
        }
        Ok(draft)
    }

    /// The index of the pending draft `id`: `NotFound item_draft`, then `draft_decided`.
    fn pending_draft(&self, id: DraftId) -> Result<usize> {
        let at = self
            .drafts
            .iter()
            .position(|row| row.id == id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_draft",
                id: id.to_string(),
            })?;
        let draft = &self.drafts[at];
        if draft.status != DraftStatus::Pending {
            return Err(StoreError::Constraint(draft_decided(
                draft.reference(),
                draft.status,
            )));
        }
        Ok(at)
    }

    /// Plan D6: the pending check, the kind's project, the mint (which refuses before it writes),
    /// the mark and the `origin` link, under one lock.
    fn accept_draft(&mut self, accept: AcceptDraft, now: DateTime<Utc>) -> Result<AcceptedDraft> {
        let at = self.pending_draft(accept.draft)?;
        let new = accept.item;
        if let Some(kind) = self.kinds.get(&new.kind_id)
            && kind.project_id != new.project_id
        {
            return Err(StoreError::Constraint(item_kind_not_in_project(
                new.kind_id,
                new.project_id,
            )));
        }
        let decider = new.created_by;
        let item = self.mint(new, now)?;
        Ok(self.mark_accepted(at, item, decider, now))
    }

    /// The draft at `at` is `accepted` by `by` with the minted `item`, and `item --origin--> the
    /// proposing item` is linked as a person's link: the writes after the mint, shared by
    /// [`State::accept_draft`] and [`State::close_out_with_follow_ups`] so both write the same.
    fn mark_accepted(
        &mut self,
        at: usize,
        item: Item,
        by: UserId,
        now: DateTime<Utc>,
    ) -> AcceptedDraft {
        let proposing = self.proposing_item(self.drafts[at].id, self.drafts[at].run_id);
        let draft = &mut self.drafts[at];
        draft.status = DraftStatus::Accepted;
        draft.item_id = Some(item.id);
        draft.decided_by = Some(by);
        draft.decided_at = Some(now);
        let draft = draft.clone();
        let origin = proposing.map(|to| self.upsert_link(item.id, to, LinkKind::Origin, None, now));
        AcceptedDraft {
            item,
            draft,
            origin,
        }
    }

    /// MOD-135 M3 D4: every accepted draft is decided first (pending, proposed by a run of
    /// `item`, with a kind), then the inputs a mint would refuse (an item id repeated or taken, a
    /// nil decider), then [`State::close_out`] decides its own guards before its first write;
    /// only then does anything write: the close-out, and each draft's mint, mark and `origin`
    /// link, in draft-id order. `MemStore::write` has no undo, so nothing may refuse after the
    /// first write.
    fn close_out_with_follow_ups(
        &mut self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
        now: DateTime<Utc>,
    ) -> Result<CloseOutWritten> {
        let mut accepted = Vec::with_capacity(follow_ups.accepted.len());
        for (&draft, &id) in &follow_ups.accepted {
            let at = self.pending_draft(draft)?;
            let row = &self.drafts[at];
            if self.proposing_item(row.id, row.run_id) != Some(item) {
                return Err(StoreError::Constraint(follow_up_of_another_item(
                    row.reference(),
                    item,
                )));
            }
            if row.kind_id.is_none() {
                return Err(StoreError::Constraint(follow_up_has_no_kind(
                    row.reference(),
                )));
            }
            accepted.push((at, id));
        }
        // D4's fact-check amendment: what `State::mint` would refuse on the caller's inputs, so
        // no mint below can refuse after the close-out wrote.
        let mut minted = BTreeSet::new();
        for &id in follow_ups.accepted.values() {
            if !minted.insert(id) || self.items.contains_key(&id) {
                return Err(StoreError::Constraint(already_exists("item", id)));
            }
        }
        if !accepted.is_empty() {
            require_author(follow_ups.decided_by, "item.created_by")?;
        }

        let summary = self.close_out(item, accept, summary, commits, now)?;
        let mut written = Vec::with_capacity(accepted.len());
        for (at, id) in accepted {
            let row = &self.drafts[at];
            let kind_id = row
                .kind_id
                .ok_or_else(|| StoreError::Constraint(follow_up_has_no_kind(row.reference())))?;
            let new = NewItem {
                id,
                project_id: row.project_id,
                kind_id,
                title: row.title.clone(),
                body: row.body.clone(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: follow_ups.decided_by,
                box_id: follow_ups.box_id,
            };
            // Cannot refuse after the checks above: the kind exists (a kind delete sets the
            // draft's `kind_id` to none) and is the draft's project's (MOD-112 D5); the id is
            // fresh and the author is not nil. Still a `Result`, not an `expect`, as MOD-135 R1a
            // F5 keeps the close-out's lookups, so a moved guard refuses but never panics.
            let minted = self.mint(new, now)?;
            written.push(self.mark_accepted(at, minted, follow_ups.decided_by, now));
        }
        Ok(CloseOutWritten {
            summary,
            follow_ups: written,
        })
    }

    /// Plan D7: the pending check, then the reason (trimmed, blank as none, refused by
    /// [`draft_reason_refusal`]), then the mark.
    fn reject_draft(
        &mut self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Draft> {
        let at = self.pending_draft(id)?;
        let reason = reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        if let Some(refusal) = reason.as_deref().and_then(draft_reason_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(by, "item_draft.decided_by")?;
        let draft = &mut self.drafts[at];
        draft.status = DraftStatus::Rejected;
        draft.decided_by = Some(by);
        draft.decided_at = Some(now);
        draft.reason = reason;
        Ok(draft.clone())
    }

    /// MOD-118 M4 D5, in its order: the step and fence, the run's item, the shape, the texts, each
    /// part's area, the cap, then what the foreign keys would refuse. Every refusal is decided
    /// before the insert, and the number is taken only for a draft that is written.
    fn propose_requirement_draft(
        &mut self,
        fence: StepFence,
        new: NewRequirementDraft,
        now: DateTime<Utc>,
    ) -> Result<StoredRequirementDraft> {
        let (run, item, _) = self.step_scope(new.step, fence)?;
        if item.is_none() {
            if !self.is_coordinator_turn(run) {
                return Err(StoreError::Constraint(draft_needs_an_item_run()));
            }
            if matches!(
                new.op,
                RequirementDraftOp::Amend | RequirementDraftOp::Withdraw
            ) {
                return Err(StoreError::Constraint(coordinator_amend_needs_an_item()));
            }
        }
        self.write_requirement_draft(run, new, None, now)
    }

    /// [`State::propose_requirement_draft`]'s checks from the shape on, then the insert;
    /// `for_item` is the item a coordinator's amend decides (MOD-136 M2 S3: its citation
    /// proposal's item).
    fn write_requirement_draft(
        &mut self,
        run: RunId,
        new: NewRequirementDraft,
        for_item: Option<ItemId>,
        now: DateTime<Utc>,
    ) -> Result<StoredRequirementDraft> {
        if let Some(refusal) = new_requirement_draft_shape_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = new_requirement_draft_text_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut parts = Vec::with_capacity(new.parts.len());
        for (at, part) in new.parts.iter().enumerate() {
            let area =
                self.requirement_areas
                    .get(&part.area_id)
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "requirement_area",
                        id: part.area_id.to_string(),
                    })?;
            let scope_row = self
                .projects
                .get(&area.project_id)
                .is_some_and(|row| row.owner_workspace_id.is_some());
            if let Some(refusal) = requirement_draft_area_refusal(
                new.op,
                &area.code,
                area.project_id,
                new.project_id,
                scope_row,
            ) {
                return Err(StoreError::Constraint(refusal));
            }
            parts.push(RequirementDraftPart {
                position: i16::try_from(at).unwrap_or(i16::MAX),
                area_id: area.id,
                project_id: area.project_id,
                area_code: area.code.clone(),
                body: part.body.clone(),
                rationale: part.rationale.clone(),
                priority: part.priority,
                minted_id: None,
            });
        }
        if self
            .requirement_drafts
            .values()
            .filter(|row| row.run_id == run)
            .count()
            >= REQUIREMENT_DRAFTS_PER_RUN
        {
            return Err(StoreError::Constraint(requirement_draft_cap_reached()));
        }
        if !self.projects.contains_key(&new.project_id) {
            return Err(StoreError::Constraint(references_no_row(
                "requirement_draft.project_id",
                new.project_id,
                "project",
            )));
        }
        if let Some(target) = new
            .target_id
            .filter(|target| !self.requirements.contains_key(target))
        {
            return Err(StoreError::Constraint(references_no_row(
                "requirement_draft.target_id",
                target,
                "requirement",
            )));
        }
        if self.requirement_drafts.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "requirement_draft",
                new.id,
            )));
        }
        self.draft_numbers += 1;
        let draft = StoredRequirementDraft {
            id: new.id,
            number: self.draft_numbers,
            op: new.op,
            project_id: new.project_id,
            target_id: new.target_id,
            base_version: new.base_version,
            body: new.body,
            rationale: new.rationale,
            priority: new.priority,
            why: new.why,
            parts,
            run_id: run,
            step_id: Some(new.step),
            status: DraftStatus::Pending,
            applied_version: None,
            decided_by: None,
            decided_at: None,
            reason: None,
            created_at: now,
        };
        self.requirement_drafts.insert(draft.id, draft.clone());
        if let Some(item) = for_item {
            self.draft_for.insert(draft.id, item);
        }
        Ok(draft)
    }

    /// The pending requirement draft `id`: `NotFound requirement_draft`, then `draft_decided`.
    fn pending_requirement_draft(&self, id: DraftId) -> Result<&StoredRequirementDraft> {
        let draft = self
            .requirement_drafts
            .get(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "requirement_draft",
                id: id.to_string(),
            })?;
        if draft.status != DraftStatus::Pending {
            return Err(StoreError::Constraint(draft_decided(
                draft.reference(),
                draft.status,
            )));
        }
        Ok(draft)
    }

    /// MOD-118 M4 D7: the pending check, the shape of the texts, each text, then the operation,
    /// which refuses before it writes (the mints snapshot and restore what they touch; the CAS
    /// revise checks before its first write), and only then the mark, which cannot refuse. So a
    /// refused accept leaves no row, counter, revision, citation or mark behind.
    fn accept_requirement_draft(
        &mut self,
        accept: AcceptRequirementDraft,
        now: DateTime<Utc>,
    ) -> Result<AcceptedRequirementDraft> {
        let draft = self.pending_requirement_draft(accept.draft)?.clone();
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
        let (minted, revised) = match draft.op {
            RequirementDraftOp::New | RequirementDraftOp::Split => {
                let mut batch = Vec::with_capacity(texts.len());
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
                    batch.push((
                        part.area_id,
                        NewRequirement {
                            id: RequirementId::new(),
                            body: text.body.clone(),
                            rationale: text.rationale.clone(),
                            priority: text.priority,
                            created_by: decided_by,
                            box_id,
                            refines_id: draft.target_id,
                        },
                    ));
                }
                (self.mint_requirements(batch, now)?, None)
            }
            RequirementDraftOp::Amend | RequirementDraftOp::Withdraw => (
                Vec::new(),
                Some(self.revise_for_draft(&draft, &texts, (decided_by, box_id), now)?),
            ),
        };
        let proposed = self
            .requirement_drafts
            .get_mut(&draft.id)
            .expect("the draft was read a statement ago under the same lock");
        proposed.status = DraftStatus::Accepted;
        proposed.decided_by = Some(decided_by);
        proposed.decided_at = Some(now);
        proposed.applied_version = revised.as_ref().map(|row| row.version);
        for (text, row) in texts.iter().zip(&minted) {
            if let Some(part) = proposed
                .parts
                .iter_mut()
                .find(|part| part.position == text.position)
            {
                part.minted_id = Some(row.id);
            }
        }
        Ok(AcceptedRequirementDraft {
            draft: proposed.clone(),
            minted,
            revised,
        })
    }

    /// An accepted `amend` or `withdraw`: the compare-and-set revise of the draft's target at its
    /// base version, the item it was proposed for the deciding item (the proposing run's item, or
    /// for a coordinator's amend the item of its citation proposal; the `amends` or `withdraws`
    /// citation), authored by the decider. A head that moved is [`requirement_draft_stale`],
    /// found before the revise so its words do not depend on the revision log.
    fn revise_for_draft(
        &mut self,
        draft: &StoredRequirementDraft,
        texts: &[RequirementDraftText],
        (decided_by, box_id): (UserId, Option<BoxId>),
        now: DateTime<Utc>,
    ) -> Result<Requirement> {
        let (Some(target), Some(base)) = (draft.target_id, draft.base_version) else {
            return Err(StoreError::Constraint(requirement_draft_shape(
                draft.op,
                "needs the requirement it changes and the version it was written against",
            )));
        };
        let proposing = self
            .proposing_item(draft.id, draft.run_id)
            .ok_or_else(|| StoreError::Constraint(draft_needs_an_item_run()))?;
        let head = self
            .requirements
            .get(&target)
            .ok_or_else(|| StoreError::NotFound {
                entity: "requirement",
                id: target.to_string(),
            })?;
        if head.version != base {
            return Err(StoreError::Constraint(requirement_draft_stale(
                draft.reference(),
                &head.key,
                base,
                head.version,
            )));
        }
        let (patch, kind) =
            match requirement_draft_revision(draft, texts).map_err(StoreError::Constraint)? {
                RequirementDraftRevision::Amend(text) => (
                    RequirementPatch {
                        body: Some(text.body.clone()),
                        rationale: Some(text.rationale.clone()),
                        priority: Some(text.priority),
                        author_id: decided_by,
                        box_id,
                        reason: "amended".to_owned(),
                    },
                    CitationKind::Amends,
                ),
                RequirementDraftRevision::Withdraw => (
                    RequirementPatch {
                        author_id: decided_by,
                        box_id,
                        reason: "withdrawn".to_owned(),
                        ..RequirementPatch::default()
                    },
                    CitationKind::Withdraws,
                ),
            };
        match self.revise_requirement(target, base, patch, (proposing, kind), now)? {
            RequirementUpdate::Updated(row) => Ok(row),
            RequirementUpdate::Diverged { head, .. } => Err(StoreError::Constraint(
                requirement_draft_stale(draft.reference(), &head.key, base, head.version),
            )),
        }
    }

    /// MOD-118 M4 D8: the pending check, then the reason (trimmed, blank as none, refused by
    /// [`draft_reason_refusal`]), then the mark.
    fn reject_requirement_draft(
        &mut self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<StoredRequirementDraft> {
        self.pending_requirement_draft(id)?;
        let reason = reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        if let Some(refusal) = reason.as_deref().and_then(draft_reason_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(by, "requirement_draft.decided_by")?;
        let draft = self
            .requirement_drafts
            .get_mut(&id)
            .expect("the draft was read a statement ago under the same lock");
        draft.status = DraftStatus::Rejected;
        draft.decided_by = Some(by);
        draft.decided_at = Some(now);
        draft.reason = reason;
        Ok(draft.clone())
    }

    /// MOD-118 M4 D3: every pending requirement draft with a step whose proposing item's project
    /// is in `scope`, joined as [`State::pending_drafts`] joins an item draft; its target slug is
    /// its project's (the owner's), its place the target's key (a `new` that refines names it) or
    /// its part's area code.
    fn pending_requirement_drafts(&self, scope: &Scope) -> Vec<WaitingDraft> {
        let mut rows: Vec<WaitingDraft> = self
            .requirement_drafts
            .values()
            .filter(|draft| draft.status == DraftStatus::Pending)
            .filter_map(|draft| {
                let run = self.runs.get(&draft.run_id)?;
                let (proposer, project) = self.waiting_proposer(run)?;
                if !scope.contains(project) {
                    return None;
                }
                let step = self.steps.get(&draft.step_id?)?;
                let owner = self.projects.get(&draft.project_id)?;
                let place = match draft.target_id {
                    Some(target) => self.requirements.get(&target)?.key.clone(),
                    None => draft.parts.first()?.area_code.clone(),
                };
                Some(WaitingDraft {
                    proposer,
                    project,
                    run_id: run.id,
                    run_queued_at: run.queued_at,
                    step_id: step.id,
                    step_position: step.position,
                    step_attempt: step.attempt,
                    step_fanout_index: step.fanout_index,
                    step_fanned: self.step_is_fanned(step),
                    phase_name: step.phase_name.clone(),
                    draft: draft.reference(),
                    target_slug: owner.slug.clone(),
                    kind_prefix: None,
                    title: requirement_draft_title(&draft.why),
                    created_at: draft.created_at,
                    subject: DraftSubject::Requirement {
                        op: draft.op,
                        place,
                    },
                })
            })
            .collect();
        WaitingDraft::sort_canonical(&mut rows);
        rows
    }

    /// Who a pending draft's run is on the waiting list, and the project it is listed under: the
    /// item run's item and the item's project, or a coordinator turn's owner and the project the
    /// turn runs in (MOD-136 M2 S6). A chat run proposes no draft, so it is none.
    fn waiting_proposer(&self, run: &Run) -> Option<(WaitingSubject, ProjectId)> {
        match run.item_id {
            Some(item) => {
                let item = self.items.get(&item)?;
                Some((
                    WaitingSubject::Item {
                        item: item.id,
                        item_key: item.key.clone(),
                        key_prefix: item.key_prefix.clone(),
                        key_number: item.key_number,
                    },
                    item.project_id,
                ))
            }
            None if run.kind == RunKind::Coordinator => Some((
                WaitingSubject::Coordinator(self.coordinator_owner(run)?),
                run.project_id,
            )),
            None => None,
        }
    }

    /// The Runs pane's rule, as `open_permissions` applies it: a step of the same run at the same
    /// `(position, attempt)` has a non-zero `fanout_index`.
    fn step_is_fanned(&self, step: &RunStep) -> bool {
        self.steps.values().any(|sibling| {
            sibling.run_id == step.run_id
                && sibling.position == step.position
                && sibling.attempt == step.attempt
                && sibling.fanout_index != 0
        })
    }

    /// Plan D11: every pending draft with a step whose proposing item's project is in `scope`,
    /// joined to its run, item, step, target project and kind.
    fn pending_drafts(&self, scope: &Scope) -> Vec<WaitingDraft> {
        let mut rows: Vec<WaitingDraft> = self
            .drafts
            .iter()
            .filter(|draft| draft.status == DraftStatus::Pending)
            .filter_map(|draft| {
                let run = self.runs.get(&draft.run_id)?;
                let (proposer, project) = self.waiting_proposer(run)?;
                if !scope.contains(project) {
                    return None;
                }
                let step = self.steps.get(&draft.step_id?)?;
                let target = self.projects.get(&draft.project_id)?;
                let step_fanned = self.step_is_fanned(step);
                Some(WaitingDraft {
                    proposer,
                    project,
                    run_id: run.id,
                    run_queued_at: run.queued_at,
                    step_id: step.id,
                    step_position: step.position,
                    step_attempt: step.attempt,
                    step_fanout_index: step.fanout_index,
                    step_fanned,
                    phase_name: step.phase_name.clone(),
                    draft: draft.reference(),
                    target_slug: target.slug.clone(),
                    kind_prefix: draft
                        .kind_id
                        .and_then(|kind| self.kinds.get(&kind))
                        .map(|kind| kind.prefix.clone()),
                    title: draft.title.clone(),
                    created_at: draft.created_at,
                    subject: DraftSubject::Item,
                })
            })
            .collect();
        WaitingDraft::sort_canonical(&mut rows);
        rows
    }

    /// MOD-154 D3: step & fence, run has an item, resolution only with `closed`, trimmed non-blank
    /// `reason`, then cap=20. Every refusal is decided before insert.
    fn propose_status_request(
        &mut self,
        fence: StepFence,
        new: NewStatusRequest,
        now: DateTime<Utc>,
    ) -> Result<StatusRequest> {
        let (run, item, _) = self.step_scope(new.step, fence)?;
        let Some(item_id) = item else {
            return Err(StoreError::Constraint(status_request_needs_an_item_run()));
        };
        self.write_status_request(run, item_id, new, now)
    }

    /// [`State::propose_status_request`]'s checks from the resolution on, then the insert, for
    /// the request on `item_id`: the run's own item, or the one a coordinator's turn names.
    fn write_status_request(
        &mut self,
        run: RunId,
        item_id: ItemId,
        new: NewStatusRequest,
        now: DateTime<Utc>,
    ) -> Result<StatusRequest> {
        if new.resolution.is_some() && new.requested_status != Status::Closed {
            return Err(StoreError::Constraint(
                status_request_resolution_needs_closed(),
            ));
        }
        if let Some(refusal) = status_request_reason_refusal(&new.reason) {
            return Err(StoreError::Constraint(refusal));
        }
        let reason = new.reason.trim().to_owned();
        if self
            .status_requests
            .values()
            .filter(|row| row.run_id == run)
            .count()
            >= STATUS_REQUESTS_PER_RUN
        {
            return Err(StoreError::Constraint(status_request_cap_reached()));
        }
        if self.status_requests.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "status_request",
                new.id,
            )));
        }
        let req = StatusRequest {
            id: new.id,
            item_id,
            run_id: run,
            step_id: Some(new.step),
            requested_status: new.requested_status,
            resolution: new.resolution,
            reason,
            status: DraftStatus::Pending,
            decided_by: None,
            decided_at: None,
            decision_reason: None,
            created_at: now,
        };
        self.status_requests.insert(req.id, req.clone());
        Ok(req)
    }

    /// MOD-154 D3: accepts a pending `open` or `blocked` status request on a non-closed item.
    fn accept_status_request(
        &mut self,
        id: StatusRequestId,
        by: UserId,
        now: DateTime<Utc>,
    ) -> Result<StatusRequest> {
        let (item_id, status, requested_status) = {
            let sr = self
                .status_requests
                .get(&id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "status_request",
                    id: id.to_string(),
                })?;
            (sr.item_id, sr.status, sr.requested_status)
        };
        if status != DraftStatus::Pending {
            return Err(StoreError::Constraint(status_request_decided(status)));
        }
        if requested_status == Status::Closed {
            return Err(StoreError::Constraint(status_request_accept_closed()));
        }
        let item_status = {
            let item = self
                .items
                .get(&item_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "item",
                    id: item_id.to_string(),
                })?;
            if item.status == Status::Closed {
                return Err(StoreError::Constraint(status_request_item_closed(
                    &item.key,
                )));
            }
            item.status
        };
        self.require_user(by, "status_request.decided_by")?;
        if item_status != requested_status
            && let Some(item) = self.items.get_mut(&item_id)
        {
            item.status = requested_status;
            item.updated_at = now;
        }
        let sr = self
            .status_requests
            .get_mut(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "status_request",
                id: id.to_string(),
            })?;
        sr.status = DraftStatus::Accepted;
        sr.decided_by = Some(by);
        sr.decided_at = Some(now);
        Ok(sr.clone())
    }

    /// MOD-154 D3: rejects a pending status request of any `requested_status`.
    fn reject_status_request(
        &mut self,
        id: StatusRequestId,
        by: UserId,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<StatusRequest> {
        let status = self
            .status_requests
            .get(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "status_request",
                id: id.to_string(),
            })?
            .status;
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
        self.require_user(by, "status_request.decided_by")?;
        let sr = self
            .status_requests
            .get_mut(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "status_request",
                id: id.to_string(),
            })?;
        sr.status = DraftStatus::Rejected;
        sr.decided_by = Some(by);
        sr.decided_at = Some(now);
        sr.decision_reason = reason;
        Ok(sr.clone())
    }

    /// MOD-154 D3: pending status requests whose item's project is in `scope`, sorted canonically.
    fn pending_status_requests(&self, scope: &Scope) -> Vec<WaitingStatusRequest> {
        let mut rows: Vec<WaitingStatusRequest> = self
            .status_requests
            .values()
            .filter(|req| req.status == DraftStatus::Pending)
            .filter_map(|req| {
                let run = self.runs.get(&req.run_id)?;
                let item = self.items.get(&req.item_id)?;
                if !scope.contains(item.project_id) {
                    return None;
                }
                let (step_position, step_attempt, step_fanout_index, step_fanned, phase_name) =
                    match req.step_id {
                        Some(step_id) => {
                            let step = self.steps.get(&step_id)?;
                            (
                                Some(step.position),
                                Some(step.attempt),
                                Some(step.fanout_index),
                                self.step_is_fanned(step),
                                step.phase_name.clone(),
                            )
                        }
                        None => (None, None, None, false, String::new()),
                    };
                Some(WaitingStatusRequest {
                    item: item.id,
                    project: item.project_id,
                    item_key: item.key.clone(),
                    key_prefix: item.key_prefix.clone(),
                    key_number: item.key_number,
                    run_id: run.id,
                    run_queued_at: run.queued_at,
                    step_id: req.step_id,
                    step_position,
                    step_attempt,
                    step_fanout_index,
                    step_fanned,
                    phase_name,
                    request: req.id,
                    requested_status: req.requested_status,
                    resolution: req.resolution,
                    reason: req.reason.clone(),
                    created_at: req.created_at,
                })
            })
            .collect();
        WaitingStatusRequest::sort_canonical(&mut rows);
        rows
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::fixtures::ids;
    use crate::model::{NewRun, NewRunStep, RunMode, StepId, StepRole};
    use crate::store::WriteStore;

    /// Reads `store`'s citation proposals back and checks each against what the conformance case
    /// that settled them says it decided (the case reads only what the traits list, which is the
    /// pending ones): every decided proposal has its status and the closer, and another item's
    /// proposal is still pending.
    fn assert_settled(
        store: &MemStore,
        settled: &crate::store::draft::coordinator_conformance::SettledCitationProposals,
    ) {
        let rows = store.read(|state| state.citation_proposals.clone());
        for (id, status) in &settled.decided {
            let row = rows.get(id).expect("the proposal is stored");
            assert_eq!(
                (row.status, row.decided_by, row.decided_at.is_some()),
                (*status, Some(settled.closer), true),
                "proposal {id}: decided by the closer"
            );
        }
        let theirs = rows
            .get(&settled.untouched)
            .expect("the other item's proposal is stored");
        assert_eq!(
            (theirs.status, theirs.decided_by, theirs.decided_at),
            (DraftStatus::Pending, None, None),
            "another item's proposal is left pending"
        );
    }

    /// MOD-136 M2 S5, D6: close-out decides each pending citation proposal of its item by the
    /// closer, and leaves another item's proposal pending.
    #[tokio::test]
    async fn close_out_decides_each_citation_proposal_by_the_closer() {
        use crate::store::draft::coordinator_conformance::settle_an_items_citation_proposals;

        let store = MemStore::demo();
        let settled = settle_an_items_citation_proposals(&store).await;
        assert_settled(&store, &settled);
    }

    /// Review F1 2: close-out accepts a re-confirm proposal only when the person's re-confirm
    /// stamps the version the proposal read.
    #[tokio::test]
    async fn close_out_accepts_a_reconfirm_proposal_only_at_the_version_it_read() {
        use crate::store::draft::coordinator_conformance::settle_reconfirms_by_the_version_they_were_read_at;

        let store = MemStore::demo();
        let settled = settle_reconfirms_by_the_version_they_were_read_at(&store).await;
        assert_settled(&store, &settled);
    }

    /// MOD-136 M4 T2, S3: below a project's coordinator is the project; below a workspace's, its
    /// scope row and its members, never another workspace's project.
    #[test]
    fn coordinator_below_is_the_project_or_the_scope_row_and_its_members() {
        let store = MemStore::demo();
        let below = |project| store.read(|state| state.coordinator_below(project));
        assert_eq!(below(ids::PROJECT_HTUI), vec![ids::PROJECT_HTUI], "htui");
        assert_eq!(
            below(ids::PROJECT_SCOPE_PLATFORM),
            vec![
                ids::PROJECT_SCOPE_PLATFORM,
                ids::PROJECT_HTUI,
                ids::PROJECT_AGY
            ],
            "the scope row, then its members"
        );
        assert_eq!(
            below(ids::PROJECT_VULKAN),
            vec![ids::PROJECT_VULKAN],
            "vulkan-tutorials is a project of the other workspace and below only itself"
        );
    }

    /// Plan D8: a pending draft is not an item, so the scheduler's read never lists one.
    #[tokio::test]
    async fn ready_items_never_list_a_draft() {
        let store = MemStore::demo();
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        let snapshot = store
            .read(|state| {
                state
                    .runs
                    .values()
                    .find_map(|run| run.graph_snapshot.clone())
            })
            .expect("the fixture's runs carry a snapshot");
        let run = WriteStore::create_run(
            &store,
            NewRun {
                id: RunId::new(),
                project_id: ids::PROJECT_HTUI,
                item_id: ids::HTUI_ANA_2,
                mode: RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: None,
                started_by: ids::USER,
                graph_snapshot: serde_json::from_value(snapshot).expect("a snapshot"),
                repo_scope: Vec::new(),
                queued_at: Utc::now(),
                batch_id: None,
                workspace_id: None,
                target: None,
                parent_run_id: None,
                parent_step_id: None,
            },
        )
        .await
        .expect("the run is created")
        .id;
        let step = WriteStore::create_step(
            &store,
            NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: None,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            },
        )
        .await
        .expect("the step is created")
        .id;
        let before = store.ready_items(&scope, ids::BOX).await.expect("ready");
        store
            .propose_draft(
                StepFence::Unleased,
                NewDraft {
                    id: DraftId::new(),
                    project_id: ids::PROJECT_HTUI,
                    kind_id: ids::KIND_HTUI_FEAT,
                    title: "zz-ready-draft".to_owned(),
                    body: String::new(),
                    step,
                },
            )
            .await
            .expect("the draft is proposed");
        let after = store.ready_items(&scope, ids::BOX).await.expect("ready");
        assert_eq!(after, before, "a pending draft adds no ready item");
        assert!(
            after.iter().all(|row| row.title != "zz-ready-draft"),
            "no ready row is the draft: {after:?}"
        );
    }

    #[tokio::test]
    async fn status_request_cases_pass_on_mem_store() {
        crate::store::draft::status_request_conformance::run_all_status_requests(|| async {
            MemStore::demo()
        })
        .await;
    }

    #[test]
    fn status_request_case_list_is_ten() {
        use crate::store::draft::status_request_conformance::STATUS_REQUEST_CASES;
        use std::collections::BTreeSet;
        assert_eq!(STATUS_REQUEST_CASES.len(), 10);
        assert_eq!(
            STATUS_REQUEST_CASES.iter().collect::<BTreeSet<_>>().len(),
            STATUS_REQUEST_CASES.len()
        );
    }
}
