//! The item draft store (MOD-112 M5, plan D4): one narrow trait beside [`WriteStore`], as
//! [`IndexerLeaseStore`] is, so the five `WriteStore` implementors do not each grow eight methods
//! for one online-only table.
//!
//! An agent proposes a draft from a step of an item run ([`DraftStore::propose_draft`], fenced
//! as every step write is); a person accepts it, minting the item in one write
//! ([`DraftStore::accept_draft`]), or rejects it ([`DraftStore::reject_draft`]). A person closing
//! the proposing item may accept its pending drafts in the close-out's own write
//! ([`DraftStore::close_out_with_follow_ups`], MOD-135 M3). Implementors:
//! `MemStore` (`mem/draft.rs`), `htui-store`'s `PgStore`, and the TUI's `Writer`. Every method is
//! declared `fn … -> impl Future<Output = Result<T>> + Send`, and an implementor writes
//! `async fn`.
//!
//! Who reads a draft is closed (plan D8, `R-ID-6`): the proposing run ([`DraftStore::run_drafts`]),
//! an accepted item's provenance ([`DraftStore::draft_of_item`]), persons
//! ([`DraftStore::draft`], [`DraftStore::pending_drafts`]) and the close-out checklist (a person,
//! MOD-135 M3, through [`DraftStore::run_drafts`] and, for a coordinator's follow-up,
//! [`DraftStore::follow_ups_for`]). No `ReadStore` read names the table,
//! so the offline mirror, the index and the prompt never see one.
//!
//! A coordinator's turn (MOD-136 M2, S3 and S4) proposes too: an untargeted draft through
//! [`DraftStore::propose_draft`], a follow-up for an item below it through
//! [`DraftStore::propose_follow_up`] and a resolution for one through
//! [`DraftStore::propose_resolution`], and a proposal about a suspect citation of one
//! ([`DraftStore::propose_citation`]: re-confirm it, or amend the requirement through a
//! requirement draft written with it). Who reads a coordinator's proposal is the same closed
//! list (`R-ID-6`): the close-out checklist of the item it is for
//! ([`DraftStore::follow_ups_for`], [`DraftStore::item_pending_status_requests`],
//! [`DraftStore::item_citation_proposals`]), which the item's close-out then settles, and the
//! waiting list (a citation proposal is never a waiting row).
//!
//! Requirement drafts (MOD-118 M4, plan D2-D9) ride the same trait: an agent proposes a change to
//! the requirements ([`DraftStore::propose_requirement_draft`]: new, amend, withdraw or split),
//! and a person accepts it, which does exactly the draft's operation in one write
//! ([`DraftStore::accept_requirement_draft`]), or rejects it
//! ([`DraftStore::reject_requirement_draft`]). They live in their own table with their own cap, in
//! the item drafts' `draft:<n>` number space. Who reads one is as closed as for an item draft
//! (D9): the proposing run ([`DraftStore::run_requirement_drafts`]) and persons
//! ([`DraftStore::requirement_draft`], [`DraftStore::pending_requirement_drafts`],
//! [`DraftStore::requirement_drafts_touching`]); no requirement read, coverage, prompt, index or
//! status move names the table.
//!
//! The refusal texts below are shared by both stores, so a refusal reads the same on each.
//!
//! [`WriteStore`]: crate::store::WriteStore
//! [`IndexerLeaseStore`]: crate::store::IndexerLeaseStore

use std::future::Future;

use crate::model::draft::DRAFT_REASON_MAX;
use crate::model::{
    AcceptDraft, AcceptRequirementDraft, AcceptedDraft, AcceptedRequirementDraft,
    CITATION_PROPOSAL_RATIONALE_MAX, CITATION_PROPOSALS_PER_RUN, CitationKind, CitationProposal,
    CloseOutAccept, CloseOutFollowUps, CloseOutWritten, DRAFT_BODY_MAX, DRAFT_TITLE_MAX,
    DRAFTS_PER_RUN, Draft, DraftId, DraftRef, DraftStatus, ItemId, NewCitationProposal,
    NewDocument, NewDraft, NewRequirementDraft, NewStatusRequest, ProjectId,
    REQUIREMENT_DRAFT_PARTS_MAX, REQUIREMENT_DRAFT_TEXT_MAX, REQUIREMENT_DRAFT_WHY_MAX,
    REQUIREMENT_DRAFTS_PER_RUN, RequirementDraftOp, RequirementDraftText, RunId, RunStepCommit,
    STATUS_REQUEST_REASON_MAX, STATUS_REQUESTS_PER_RUN, Scope, StatusRequest, StatusRequestId,
    StoredRequirementDraft, UserId, WaitingDraft, WaitingStatusRequest,
};
use crate::store::StepFence;
use crate::store::error::Result;
use crate::store::has_nul;

#[cfg(feature = "test-support")]
pub mod conformance;
#[cfg(feature = "test-support")]
pub mod coordinator_conformance;
#[cfg(feature = "test-support")]
pub mod requirement_conformance;
#[cfg(feature = "test-support")]
pub mod status_request_conformance;

/// `item_draft` rows (MOD-112 M5 plan D1-D8).
pub trait DraftStore: Send + Sync {
    /// Writes a pending draft proposed by `new.step` (plan D5), numbered after every draft
    /// before it and stamped by the store's clock. Checked in order: the step and `fence`, the
    /// run's item, the kind's project, the title and body, then the run's cap. A coordinator's
    /// turn (MOD-136 M2 S4) has no item and may propose: its draft names no target item and is
    /// listed by [`DraftStore::pending_drafts`] under the coordinator; a chat run still may not.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`run_step`) for an unknown
    /// step; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run does not carry
    /// `fence`'s lease; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`draft_needs_an_item_run`], `item_kind_not_in_project`, [`draft_title_refusal`],
    /// [`draft_body_refusal`] or [`draft_cap_reached`]; whatever the backend reports. A refusal
    /// writes nothing.
    fn propose_draft(
        &self,
        fence: StepFence,
        new: NewDraft,
    ) -> impl Future<Output = Result<Draft>> + Send;

    /// The drafts of `run`, of every status, by number (plan D8). Only the run's own sessions and
    /// a person's close-out checklist (MOD-135 M3 D1) read it.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn run_drafts(&self, run: RunId) -> impl Future<Output = Result<Vec<Draft>>> + Send;

    /// One draft, for the accept form (plan D12); `None` for an unknown id.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn draft(&self, id: DraftId) -> impl Future<Output = Result<Option<Draft>>> + Send;

    /// The accepted draft that minted `item` (plan D10); `None` for an item no draft minted.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn draft_of_item(&self, item: ItemId) -> impl Future<Output = Result<Option<Draft>>> + Send;

    /// Every pending draft with a step whose proposing item's project is in `scope`, and every
    /// one a coordinator turn of a project in `scope` proposed (MOD-136 M2 S6, its proposer
    /// [`WaitingSubject::Coordinator`](crate::model::WaitingSubject::Coordinator)), with its slot
    /// and target (plan D11), in [`WaitingDraft::sort_canonical`]'s order.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn pending_drafts(
        &self,
        scope: &Scope,
    ) -> impl Future<Output = Result<Vec<WaitingDraft>>> + Send;

    /// Accepts a pending draft in one write (plan D6): mints `accept.item` as `mint_item` does,
    /// marks the draft `accepted` by `accept.item.created_by` with the item's id, and links
    /// `item --origin--> the proposing item` as a person's link. For a coordinator's follow-up
    /// the proposing item is the one it is for ([`DraftStore::propose_follow_up`]); a
    /// coordinator's untargeted draft links none.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`item_draft`) for an unknown
    /// draft; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`draft_decided`] for a decided one, `item_kind_not_in_project` for a kind of another
    /// project, or whatever `mint_item` refuses; whatever the backend reports. A refusal writes
    /// nothing: no item, no key number, no link.
    fn accept_draft(
        &self,
        accept: AcceptDraft,
    ) -> impl Future<Output = Result<AcceptedDraft>> + Send;

    /// Rejects a pending draft (plan D7): `rejected`, by `by`, now, with `reason` trimmed
    /// (`None` when blank). The draft stays in its run's listing.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`item_draft`) for an unknown
    /// draft; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`draft_decided`] for a decided one, or [`draft_reason_refusal`] for a reason holding a NUL
    /// or over [`DRAFT_REASON_MAX`] bytes; whatever the backend reports.
    fn reject_draft(
        &self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
    ) -> impl Future<Output = Result<Draft>> + Send;

    /// MOD-135 M3 D3: closes `item` as
    /// [`WriteStore::close_out_accepted`](crate::store::WriteStore::close_out_accepted) does
    /// (the close, the summary, the re-confirmations, the commits) and accepts each draft of
    /// `follow_ups.accepted` in the same write. Each is minted as proposed (its project, kind,
    /// title and body; priority 0, no tags, no paths, the kind's default graph, no target) under
    /// the id the map gives it, by `follow_ups.decided_by` from `follow_ups.box_id`; then marked
    /// `accepted` as [`DraftStore::accept_draft`] marks it; then linked
    /// `item --origin--> the closing item` as a person's link. With an empty map it writes what
    /// `close_out_accepted` writes.
    ///
    /// The close also settles what a coordinator proposed for `item` (MOD-136 M2 S5, D6), as it
    /// settles its status requests: every pending citation proposal of the item is decided by the
    /// closer, a `reconfirm` `accepted` when `accept.reconfirm` re-stamps its
    /// `(requirement, kind)` at the version the proposal read (`version_seen`) and `rejected`
    /// otherwise, an `amend` `accepted` when its requirement draft is `accepted` and `rejected`
    /// otherwise; the requirement draft of an `amend` it rejects, when still pending, is rejected
    /// with it, by the closer, so it leaves the waiting list and cannot be accepted afterwards.
    ///
    /// Decided in this order (D4), every refusal before any write:
    /// 1. each accepted draft, in draft-id order: unknown, not pending, proposed by a run of
    ///    another item (for a coordinator's, proposed for another item), then with no kind;
    /// 2. the close-out's own guards, in `close_out_accepted`'s order;
    /// 3. each mint, the mark, then the `origin` link.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`item_draft`) for an unknown
    /// draft; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`draft_decided`], [`follow_up_of_another_item`] or [`follow_up_has_no_kind`]; every error
    /// of `close_out_accepted`; whatever `mint_item` refuses; whatever the backend reports. A
    /// refusal writes nothing: no close, no re-stamp, no item, no key number, no mark, no link.
    fn close_out_with_follow_ups(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<CloseOutWritten>> + Send;

    /// MOD-136 M2 S3, S4: a coordinator's turn writes a pending follow-up draft for `for_item`,
    /// an item below the coordinator, as [`DraftStore::propose_draft`] writes one. A person
    /// accepts it on `for_item`'s close-out checklist or from the waiting list; accepting it
    /// links the minted item `--origin-->` `for_item`.
    ///
    /// Checked in order: the step and `fence`; that the run is a coordinator's turn; that
    /// `for_item` exists, is below the coordinator (in M2 its project is the turn's project) and
    /// is not closed; then `propose_draft`'s own checks (the kind's project, the title and body,
    /// the run's cap).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`run_step`) for an unknown
    /// step, (`item`) for an unknown `for_item`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run does not carry
    /// `fence`'s lease; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`proposal_for_needs_a_coordinator`], [`coordinator_target_not_below`],
    /// [`status_request_item_closed`] or one of `propose_draft`'s; whatever the backend
    /// reports. A refusal writes nothing.
    fn propose_follow_up(
        &self,
        fence: StepFence,
        new: NewDraft,
        for_item: ItemId,
    ) -> impl Future<Output = Result<Draft>> + Send;

    /// MOD-136 M2 S3, S4: a coordinator's turn writes a pending status request for `for_item`,
    /// an item below the coordinator, as [`DraftStore::propose_status_request`] writes one; the
    /// request's `item_id` is `for_item`, so the item's close-out checklist shows it as the
    /// proposed resolution and close-out settles it as it settles any.
    ///
    /// Checked in order: the step and `fence`; that the run is a coordinator's turn; that
    /// `for_item` exists, is below the coordinator and is not closed; then
    /// `propose_status_request`'s own checks (a resolution only with `closed`, the reason, the
    /// run's cap).
    ///
    /// # Errors
    ///
    /// As [`DraftStore::propose_follow_up`] for the first three checks, then
    /// [`status_request_resolution_needs_closed`], [`status_request_reason_refusal`] or
    /// [`status_request_cap_reached`]; whatever the backend reports. A refusal writes nothing.
    fn propose_resolution(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
        for_item: ItemId,
    ) -> impl Future<Output = Result<StatusRequest>> + Send;

    /// MOD-136 M2 S3: the pending item drafts a coordinator proposed for `item`
    /// ([`DraftStore::propose_follow_up`]), by number. The close-out preview reads it and no
    /// one else does (`R-ID-6`).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn follow_ups_for(&self, item: ItemId) -> impl Future<Output = Result<Vec<Draft>>> + Send;

    /// MOD-136 M2 S3, S4: a coordinator's turn proposes, for a person to decide at the close-out
    /// of `new.item`, either to re-confirm one of its **suspect** citations
    /// ([`CitationAction::Reconfirm`](crate::model::CitationAction::Reconfirm): the person's
    /// re-confirm stays the only write) or to amend the requirement
    /// ([`CitationAction::Amend`](crate::model::CitationAction::Amend)). An `Amend` writes its
    /// requirement draft (op `amend`, the target the requirement, `base_version`
    /// `version_seen`, the fields of `CitationAmend`, `why` the rationale, proposed for
    /// `new.item`) and the proposal in one write. Accepting that draft revises the requirement
    /// with `new.item` the deciding item ([`DraftStore::accept_requirement_draft`]).
    ///
    /// Checked in order: the step and `fence`; that the run is a coordinator's turn; that
    /// `new.item` exists, is below the coordinator and is not closed (as
    /// [`DraftStore::propose_follow_up`]); the live citation of `(item, requirement, kind)`
    /// (`NotFound item_requirement`; a tombstoned one is none); that its requirement is not
    /// withdrawn ([`requirement_withdrawn`](crate::store::traits::requirement_withdrawn): nothing
    /// could act on the proposal); that it is suspect ([`citation_not_suspect`]); that
    /// `version_seen` is the requirement's head
    /// ([`reconfirm_saw_another_version`](crate::store::traits::reconfirm_saw_another_version)); the
    /// shape (`amend` is `Some` exactly for `Amend`, [`citation_proposal_shape`]); the rationale
    /// ([`citation_proposal_rationale_refusal`], for an `Amend` too, before the draft's own
    /// checks); an amend's fields ([`new_requirement_draft_shape_refusal`] and
    /// [`new_requirement_draft_text_refusal`]); then the run's cap
    /// ([`citation_proposal_cap_reached`]; an amend's requirement draft also counts against
    /// [`requirement_draft_cap_reached`]'s).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`run_step`) for an unknown
    /// step, (`item`) for an unknown `new.item`, (`item_requirement`) for no live citation;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run does not carry
    /// `fence`'s lease; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// one of the sentences above, [`proposal_for_needs_a_coordinator`],
    /// [`coordinator_target_not_below`] or [`status_request_item_closed`]; whatever the backend
    /// reports. A refusal writes nothing, the requirement draft of an `Amend` included.
    fn propose_citation(
        &self,
        fence: StepFence,
        new: NewCitationProposal,
    ) -> impl Future<Output = Result<CitationProposal>> + Send;

    /// MOD-136 M2 S3: the pending citation proposals of `item`, by `(created_at, id)`. The
    /// close-out preview reads it and no one else does (`R-ID-6`).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn item_citation_proposals(
        &self,
        item: ItemId,
    ) -> impl Future<Output = Result<Vec<CitationProposal>>> + Send;

    /// MOD-118 M4 D5: writes a pending requirement draft proposed by `new.step`, numbered in the
    /// item drafts' space after every draft before it and stamped by the store's clock. Checked
    /// in order: the step and `fence`, the run's item (a coordinator's turn has none and may
    /// propose a `new` or a `split`; its `amend` or `withdraw` is refused with
    /// [`coordinator_amend_needs_an_item`], MOD-136 M2 S4), the shape
    /// ([`new_requirement_draft_shape_refusal`]), the texts
    /// ([`new_requirement_draft_text_refusal`]), every part's area (it exists; for a `new` it is
    /// in `new.project_id`; for a `split` it is in a project that is not a scope row), then the
    /// run's cap ([`requirement_draft_cap_reached`]). The store does **not** re-derive reach,
    /// staleness or the refinement rules: the accept re-runs the real mint or amend, which
    /// refuse, and a person decides.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`run_step`) for an unknown
    /// step, (`requirement_area`) for an unknown part area;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run does not carry
    /// `fence`'s lease; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`draft_needs_an_item_run`] or one of the refusals above; whatever the backend reports. A
    /// refusal writes nothing.
    fn propose_requirement_draft(
        &self,
        fence: StepFence,
        new: NewRequirementDraft,
    ) -> impl Future<Output = Result<StoredRequirementDraft>> + Send;

    /// The requirement drafts of `run`, of every status, by number (D9). Only the run's own
    /// sessions read it, through `item_read`.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn run_requirement_drafts(
        &self,
        run: RunId,
    ) -> impl Future<Output = Result<Vec<StoredRequirementDraft>>> + Send;

    /// One requirement draft, for the review form; `None` for an unknown id.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn requirement_draft(
        &self,
        id: DraftId,
    ) -> impl Future<Output = Result<Option<StoredRequirementDraft>>> + Send;

    /// Every pending requirement draft with a step whose proposing item's project is in `scope`
    /// or that a coordinator turn of a project in `scope` proposed, as
    /// [`DraftStore::pending_drafts`] lists item drafts, in [`WaitingDraft::sort_canonical`]'s
    /// order, each with the subject [`DraftSubject::Requirement`].
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    ///
    /// [`DraftSubject::Requirement`]: crate::model::DraftSubject::Requirement
    fn pending_requirement_drafts(
        &self,
        scope: &Scope,
    ) -> impl Future<Output = Result<Vec<WaitingDraft>>> + Send;

    /// The pending requirement drafts whose `project_id`, or whose any part's project, is in
    /// `projects`, by number: what the requirements sub-tab lists per project (D13).
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn requirement_drafts_touching(
        &self,
        projects: &[ProjectId],
    ) -> impl Future<Output = Result<Vec<StoredRequirementDraft>>> + Send;

    /// MOD-118 M4 D7: accepts a pending requirement draft in one write: exactly its operation,
    /// on the kept parts only, authored by `accept.decided_by` from `accept.box_id`. A `new`
    /// mints its one part and a `split` mints each kept part (in position order, each refining
    /// the draft's target), all or none; an `amend` revises the target at the draft's base
    /// version with the item the draft was proposed for as the deciding item (the proposing run's
    /// item, or for a coordinator's amend the item its citation proposal is for,
    /// [`DraftStore::propose_citation`]; its `amends` citation, reason `amended`); a `withdraw` withdraws it the same way (its `withdraws` citation, reason
    /// `withdrawn`). The text is the person's (`accept.texts`, one per kept part), the draft keeps
    /// what the agent proposed. Then the draft is marked `accepted`, with `applied_version` for an
    /// `amend` or `withdraw` and `minted_id` on each kept part.
    ///
    /// Decided in this order, every refusal before any write: unknown, decided, the shape of
    /// `accept.texts` ([`requirement_draft_texts`]), each text, then the operation's own refusals
    /// in the mint's and the amend's order. A compare-and-set that finds the head moved is a
    /// [`requirement_draft_stale`] refusal, never an `Ok`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`requirement_draft`) for an
    /// unknown draft; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`draft_decided`], [`requirement_draft_texts`], a text refusal, [`requirement_draft_stale`]
    /// or whatever the mint or the amend refuses; whatever the backend reports. A refusal writes
    /// nothing: no row, no counter, no revision, no citation, no mark. Dropping every part of a
    /// `split` is a rejection, never an accept.
    fn accept_requirement_draft(
        &self,
        accept: AcceptRequirementDraft,
    ) -> impl Future<Output = Result<AcceptedRequirementDraft>> + Send;

    /// MOD-118 M4 D8: rejects a pending requirement draft: `rejected`, by `by`, now, with
    /// `reason` trimmed (`None` when blank). The draft stays in its run's listing.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`requirement_draft`) for an
    /// unknown draft; [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`draft_decided`] for a decided one, or [`draft_reason_refusal`]; whatever the backend
    /// reports.
    fn reject_requirement_draft(
        &self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
    ) -> impl Future<Output = Result<StoredRequirementDraft>> + Send;

    /// MOD-154 D3: writes a pending status request proposed by `new.step` (fenced by `fence`),
    /// stamped by the store's clock. Guard order: step & `fence`, run has an item, resolution only
    /// with `closed`, trimmed non-blank `reason` (no NUL, <= [`STATUS_REQUEST_REASON_MAX`] bytes),
    /// then run cap ([`STATUS_REQUESTS_PER_RUN`]). Never mutates `item` or `item_note`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`run_step`),
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced),
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`status_request_needs_an_item_run`], [`status_request_resolution_needs_closed`],
    /// [`status_request_reason_refusal`] or [`status_request_cap_reached`]; whatever the backend
    /// reports.
    fn propose_status_request(
        &self,
        fence: StepFence,
        new: NewStatusRequest,
    ) -> impl Future<Output = Result<StatusRequest>> + Send;

    /// MOD-154 D3: every status request of `run` (all statuses), ordered by `(created_at, id)`.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn run_status_requests(
        &self,
        run: RunId,
    ) -> impl Future<Output = Result<Vec<StatusRequest>>> + Send;

    /// MOD-154 D3: pending status requests of `item`, ordered by `(created_at, id)`.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn item_pending_status_requests(
        &self,
        item: ItemId,
    ) -> impl Future<Output = Result<Vec<StatusRequest>>> + Send;

    /// MOD-154 D3: one status request, or `None` for an unknown id.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn status_request(
        &self,
        id: StatusRequestId,
    ) -> impl Future<Output = Result<Option<StatusRequest>>> + Send;

    /// MOD-154 D3: pending status requests whose `item.project_id` is in `scope.project_ids`, in
    /// [`WaitingStatusRequest::sort_canonical`] order.
    ///
    /// # Errors
    ///
    /// Whatever the backend reports.
    fn pending_status_requests(
        &self,
        scope: &Scope,
    ) -> impl Future<Output = Result<Vec<WaitingStatusRequest>>> + Send;

    /// MOD-154 D3: accepts a pending `open` or `blocked` status request in one transaction
    /// (deadlock-free against `close_out_on`: locks `item FOR UPDATE`, then `status_request FOR UPDATE`).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`status_request`),
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`status_request_decided`], [`status_request_accept_closed`], or
    /// [`status_request_item_closed`]; whatever the backend reports.
    fn accept_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
    ) -> impl Future<Output = Result<StatusRequest>> + Send;

    /// MOD-154 D3: rejects a pending status request of any `requested_status`, with optional
    /// trimmed `reason`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`status_request`),
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`status_request_decided`] or [`status_request_decision_reason_refusal`]; whatever the
    /// backend reports.
    fn reject_status_request(
        &self,
        id: StatusRequestId,
        by: UserId,
        reason: Option<String>,
    ) -> impl Future<Output = Result<StatusRequest>> + Send;
}

/// Plan D5: the proposing step's run has no item (a free-standing chat).
#[must_use]
pub fn draft_needs_an_item_run() -> String {
    "a draft is proposed by a step of an item's run".to_owned()
}

/// MOD-136 M2 S4: a proposal that names another item (a follow-up, a resolution, a citation) is
/// made by a coordinator's turn; the proposing run is an item's or a chat.
#[must_use]
pub fn proposal_for_needs_a_coordinator() -> String {
    "a proposal for another item is made by a coordinator's turn".to_owned()
}

/// MOD-136 M2 S4: the item a coordinator's proposal is for is not below the coordinator:
/// `owner_slug` is the slug of the project the turn runs in (a workspace's scope row for a
/// workspace's coordinator).
#[must_use]
pub fn coordinator_target_not_below(key: &str, owner_slug: &str) -> String {
    format!("`{key}` is not below the `{owner_slug}` coordinator")
}

/// MOD-136 M2 S4: a coordinator's turn proposes an `amend` or a `withdraw` of a requirement only
/// through a citation of the item it decides, never as a requirement draft of its own.
#[must_use]
pub fn coordinator_amend_needs_an_item() -> String {
    "a coordinator proposes an amend or a withdraw through a citation of the item it decides"
        .to_owned()
}

/// MOD-136 M2 S4: the citation `kind` of the requirement `key` is not suspect (its stamp is the
/// requirement's current version), so a proposal to re-confirm or amend it has nothing to say.
#[must_use]
pub fn citation_not_suspect(key: &str, kind: CitationKind) -> String {
    format!("`{key}` `{kind}` is not suspect: nothing to re-confirm")
}

/// MOD-136 M2 S4: the amend of a citation proposal does not fit its action: `amend` is `Some`
/// exactly for `Amend`.
#[must_use]
pub fn citation_proposal_shape() -> String {
    "an amend proposal carries the amend, a re-confirm none".to_owned()
}

/// MOD-136 M2 S4: why a citation proposal's `rationale` may not be stored, judged on the trimmed
/// text: blank, a NUL, or over [`CITATION_PROPOSAL_RATIONALE_MAX`] bytes. `None` when it may.
#[must_use]
pub fn citation_proposal_rationale_refusal(rationale: &str) -> Option<String> {
    let rationale = rationale.trim();
    if rationale.is_empty() {
        return Some("a citation proposal needs a rationale".to_owned());
    }
    if rationale.contains('\0') {
        return Some(has_nul("citation_proposal.rationale"));
    }
    (rationale.len() > CITATION_PROPOSAL_RATIONALE_MAX).then(|| {
        format!(
            "a citation proposal's rationale is at most {CITATION_PROPOSAL_RATIONALE_MAX} bytes, \
             this one is {}",
            rationale.len()
        )
    })
}

/// MOD-136 M2 S4: the run already proposed [`CITATION_PROPOSALS_PER_RUN`] citation proposals, of
/// any status.
#[must_use]
pub fn citation_proposal_cap_reached() -> String {
    format!(
        "this run has proposed {CITATION_PROPOSALS_PER_RUN} citation proposals, the most a run may"
    )
}

/// Plan D5: the run already proposed [`DRAFTS_PER_RUN`] drafts, of any status.
#[must_use]
pub fn draft_cap_reached() -> String {
    format!("this run has proposed {DRAFTS_PER_RUN} drafts, the most a run may")
}

/// Plan D6, D7: the draft was already accepted or rejected.
#[must_use]
pub fn draft_decided(draft: DraftRef, status: DraftStatus) -> String {
    format!("{draft} is already {status}")
}

/// MOD-135 M3 D4: a follow-up accepted on a close-out checklist was proposed by a run of another
/// item than the one closing.
#[must_use]
pub fn follow_up_of_another_item(draft: DraftRef, item: ItemId) -> String {
    format!("{draft} was not proposed by a run of item `{item}`")
}

/// MOD-135 M3 D4: a follow-up accepted on a close-out checklist lost its kind to a kind delete.
#[must_use]
pub fn follow_up_has_no_kind(draft: DraftRef) -> String {
    format!("{draft}'s kind was deleted: accept it from the waiting list, which picks another kind")
}

/// Plan D5: why a draft title may not be stored, judged on the trimmed text: blank, a NUL, or
/// over [`DRAFT_TITLE_MAX`] bytes. `None` when it may.
#[must_use]
pub fn draft_title_refusal(title: &str) -> Option<String> {
    let title = title.trim();
    if title.is_empty() {
        return Some("a draft needs a title".to_owned());
    }
    if title.contains('\0') {
        return Some(has_nul("item_draft.title"));
    }
    (title.len() > DRAFT_TITLE_MAX).then(|| {
        format!(
            "a draft title is at most {DRAFT_TITLE_MAX} bytes, this one is {}",
            title.len()
        )
    })
}

/// Plan D5: why a draft body may not be stored: a NUL, or over [`DRAFT_BODY_MAX`] bytes. `None`
/// when it may; an empty body may.
#[must_use]
pub fn draft_body_refusal(body: &str) -> Option<String> {
    if body.contains('\0') {
        return Some(has_nul("item_draft.body"));
    }
    (body.len() > DRAFT_BODY_MAX).then(|| {
        format!(
            "a draft body is at most {DRAFT_BODY_MAX} bytes, this one is {}",
            body.len()
        )
    })
}

/// MOD-118 M4 D5: the run already proposed [`REQUIREMENT_DRAFTS_PER_RUN`] requirement drafts, of
/// any status. Item drafts count apart.
#[must_use]
pub fn requirement_draft_cap_reached() -> String {
    format!(
        "this run has proposed {REQUIREMENT_DRAFTS_PER_RUN} requirement drafts, the most a run may"
    )
}

/// MOD-118 M4 D5: `what` is wrong with the shape of a `op` draft (its target, base version,
/// fields or parts), e.g. `a split draft needs 1 to 8 parts`.
#[must_use]
pub fn requirement_draft_shape(op: RequirementDraftOp, what: &str) -> String {
    let article = if op == RequirementDraftOp::Amend {
        "an"
    } else {
        "a"
    };
    format!("{article} {op} draft {what}")
}

/// MOD-118 M4 D7: the requirement `key` moved on after `draft` was proposed against `base`, so the
/// accept's compare-and-set found `head`.
#[must_use]
pub fn requirement_draft_stale(draft: DraftRef, key: &str, base: i32, head: i32) -> String {
    format!("{key} is at version {head}; {draft} was proposed against version {base}")
}

/// MOD-118 M4 D7: the texts an accept names do not fit `draft`: `what` is wrong with them (their
/// number, or the positions they name).
#[must_use]
pub fn requirement_draft_texts(draft: DraftRef, what: &str) -> String {
    format!("the texts given for {draft} do not fit it: {what}")
}

/// MOD-118 M4 D4: why a requirement draft's `why` may not be stored: blank, a NUL, or over
/// [`REQUIREMENT_DRAFT_WHY_MAX`] bytes. `None` when it may.
#[must_use]
pub fn requirement_draft_why_refusal(why: &str) -> Option<String> {
    if why.contains('\0') {
        return Some(has_nul("requirement_draft.why"));
    }
    if why.len() > REQUIREMENT_DRAFT_WHY_MAX {
        return Some(format!(
            "a requirement draft's why is at most {REQUIREMENT_DRAFT_WHY_MAX} bytes, this one is {}",
            why.len()
        ));
    }
    why.trim()
        .is_empty()
        .then(|| "a requirement draft needs a why".to_owned())
}

/// MOD-118 M4 D4: why a requirement draft's text `field` (`body`, or `part 1 body`) may not be
/// stored: blank, a NUL, or over [`REQUIREMENT_DRAFT_TEXT_MAX`] bytes. `None` when it may.
#[must_use]
pub fn requirement_draft_text_refusal(field: &str, text: &str) -> Option<String> {
    text_refusal(field, text, true)
}

/// MOD-118 M4 D4: [`requirement_draft_text_refusal`] for a rationale, which may be empty: a NUL
/// or more than [`REQUIREMENT_DRAFT_TEXT_MAX`] bytes only.
#[must_use]
pub fn requirement_draft_rationale_refusal(field: &str, text: &str) -> Option<String> {
    text_refusal(field, text, false)
}

fn text_refusal(field: &str, text: &str, required: bool) -> Option<String> {
    if text.contains('\0') {
        return Some(has_nul(&format!("requirement_draft.{field}")));
    }
    if text.len() > REQUIREMENT_DRAFT_TEXT_MAX {
        return Some(format!(
            "a requirement draft's {field} is at most {REQUIREMENT_DRAFT_TEXT_MAX} bytes, this \
             one is {}",
            text.len()
        ));
    }
    (required && text.trim().is_empty())
        .then(|| format!("a requirement draft's {field} must not be blank"))
}

/// MOD-118 M4 D5: why `new` has the wrong shape for its operation, as
/// [`requirement_draft_shape`] words it: `new` takes one part and, when it refines, the target;
/// `amend` takes the target, the base version and at least one of body, rationale and priority;
/// `withdraw` takes the target and the base version; `split` takes the target and one to
/// [`REQUIREMENT_DRAFT_PARTS_MAX`] parts. `None` when it fits. Shared by both stores.
#[must_use]
pub fn new_requirement_draft_shape_refusal(new: &NewRequirementDraft) -> Option<String> {
    let op = new.op;
    let refuse = |what: &str| Some(requirement_draft_shape(op, what));
    let parts = new.parts.len();
    let has_fields = new.body.is_some() || new.rationale.is_some() || new.priority.is_some();
    if new.base_version.is_some_and(|version| version < 1) {
        return refuse("takes a base version of 1 or more");
    }
    match op {
        RequirementDraftOp::New => {
            if parts != 1 {
                return refuse("needs exactly 1 part");
            }
            if new.base_version.is_some() {
                return refuse("takes no base version");
            }
            if has_fields {
                return refuse("keeps its text in its part, not beside it");
            }
        }
        RequirementDraftOp::Split => {
            if parts == 0 || parts > REQUIREMENT_DRAFT_PARTS_MAX {
                return refuse(&format!("needs 1 to {REQUIREMENT_DRAFT_PARTS_MAX} parts"));
            }
            if new.target_id.is_none() {
                return refuse("needs the requirement it splits");
            }
            if new.base_version.is_some() {
                return refuse("takes no base version");
            }
            if has_fields {
                return refuse("keeps its text in its parts, not beside them");
            }
        }
        RequirementDraftOp::Amend | RequirementDraftOp::Withdraw => {
            if parts != 0 {
                return refuse("takes no parts");
            }
            if new.target_id.is_none() {
                return refuse(if op == RequirementDraftOp::Amend {
                    "needs the requirement it amends"
                } else {
                    "needs the requirement it withdraws"
                });
            }
            if new.base_version.is_none() {
                return refuse("needs the version it was written against");
            }
            if op == RequirementDraftOp::Amend && !has_fields {
                return refuse("needs a body, a rationale or a priority to change");
            }
            if op == RequirementDraftOp::Withdraw && has_fields {
                return refuse("takes no body, rationale or priority");
            }
        }
    }
    None
}

/// MOD-118 M4 D5: why a text of `new` may not be stored, in the order the fields are written: the
/// `why`, an `amend`'s body and rationale, then each part's body and rationale. `None` when every
/// one may. Shared by both stores.
#[must_use]
pub fn new_requirement_draft_text_refusal(new: &NewRequirementDraft) -> Option<String> {
    if let Some(refusal) = requirement_draft_why_refusal(&new.why) {
        return Some(refusal);
    }
    if let Some(refusal) = new
        .body
        .as_deref()
        .and_then(|body| requirement_draft_text_refusal("body", body))
    {
        return Some(refusal);
    }
    if let Some(refusal) = new
        .rationale
        .as_deref()
        .and_then(|text| requirement_draft_rationale_refusal("rationale", text))
    {
        return Some(refusal);
    }
    new.parts.iter().enumerate().find_map(|(at, part)| {
        requirement_draft_text_refusal(&format!("part {at} body"), &part.body).or_else(|| {
            requirement_draft_rationale_refusal(&format!("part {at} rationale"), &part.rationale)
        })
    })
}

/// MOD-118 M4 D5: why a part of a `new` or `split` draft sits in the wrong area: a `new` writes
/// its part in an area of `draft_project`, the project it is written under; a `split` writes its
/// parts in projects, never in a workspace's scope row (`area_project_is_scope_row`), since a
/// scope row's requirements are what a split refines. `area_code` and `area_project` are the
/// part's area's. `None` when it sits right; `amend` and `withdraw` have no parts. Shared by both
/// stores.
#[must_use]
pub fn requirement_draft_area_refusal(
    op: RequirementDraftOp,
    area_code: &str,
    area_project: ProjectId,
    draft_project: ProjectId,
    area_project_is_scope_row: bool,
) -> Option<String> {
    match op {
        RequirementDraftOp::New => (area_project != draft_project).then(|| {
            requirement_draft_shape(
                op,
                &format!(
                    "needs its part in an area of the project it is written under; {area_code} \
                     is another project's"
                ),
            )
        }),
        RequirementDraftOp::Split => area_project_is_scope_row.then(|| {
            requirement_draft_shape(
                op,
                &format!(
                    "needs its parts in projects, not in a workspace's scope row; {area_code} is \
                     the scope row's"
                ),
            )
        }),
        RequirementDraftOp::Amend | RequirementDraftOp::Withdraw => None,
    }
}

/// MOD-118 M4 D7: why the `texts` of an accept do not fit `draft`, as [`requirement_draft_texts`]
/// words it: a `new` and an `amend` take one text, for position 0; a `withdraw` none; a `split` a
/// non-empty set of distinct existing positions (the parts the person keeps), in any order.
/// `None` when they fit. Shared by both stores.
#[must_use]
pub fn accept_requirement_draft_texts_refusal(
    draft: &StoredRequirementDraft,
    texts: &[RequirementDraftText],
) -> Option<String> {
    let refuse = |what: &str| Some(requirement_draft_texts(draft.reference(), what));
    match draft.op {
        RequirementDraftOp::New | RequirementDraftOp::Amend => {
            if matches!(texts, [text] if text.position == 0) {
                None
            } else if draft.op == RequirementDraftOp::New {
                refuse("a new draft takes one text, for position 0")
            } else {
                refuse("an amend draft takes one text, for position 0")
            }
        }
        RequirementDraftOp::Withdraw => {
            if texts.is_empty() {
                None
            } else {
                refuse("a withdraw draft takes no text")
            }
        }
        RequirementDraftOp::Split => {
            if texts.is_empty() {
                return refuse("a split draft takes a text for each part it keeps, at least one");
            }
            let mut seen: Vec<i16> = Vec::with_capacity(texts.len());
            for text in texts {
                if !draft
                    .parts
                    .iter()
                    .any(|part| part.position == text.position)
                {
                    return refuse(&format!(
                        "position {} is not a part of this draft",
                        text.position
                    ));
                }
                if seen.contains(&text.position) {
                    return refuse(&format!("position {} is given twice", text.position));
                }
                seen.push(text.position);
            }
            None
        }
    }
}

/// What an accepted `amend` or `withdraw` writes on its target (MOD-118 M4 D7), as
/// [`requirement_draft_revision`] reads it off the draft's operation and the texts accepted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RequirementDraftRevision<'a> {
    /// An `amend`: the body, rationale and priority of its one text, reason `amended`, citing the
    /// proposing item with `amends`.
    Amend(&'a RequirementDraftText),
    /// A `withdraw`: no text, reason `withdrawn`, citing the proposing item with `withdraws`.
    Withdraw,
}

/// MOD-118 M4 D7: the revision an accepted `amend` (one text, for position 0) or `withdraw` (no
/// text) writes. Every other pairing of an operation and its texts is the
/// [`requirement_draft_texts`] refusal, which is also what
/// [`accept_requirement_draft_texts_refusal`] answers upstream: the arms are named so that no
/// malformed amend, nor a `new` or a `split` that should never get here, can be written as a
/// withdraw if that guard is ever loosened. Shared by both stores.
///
/// # Errors
///
/// The refusal sentence, for the store to wrap in its constraint error.
pub fn requirement_draft_revision<'a>(
    draft: &StoredRequirementDraft,
    texts: &'a [RequirementDraftText],
) -> std::result::Result<RequirementDraftRevision<'a>, String> {
    let refuse = |what: &str| Err(requirement_draft_texts(draft.reference(), what));
    match (draft.op, texts) {
        (RequirementDraftOp::Amend, [text]) if text.position == 0 => {
            Ok(RequirementDraftRevision::Amend(text))
        }
        (RequirementDraftOp::Withdraw, []) => Ok(RequirementDraftRevision::Withdraw),
        (RequirementDraftOp::Amend, _) => refuse("an amend draft takes one text, for position 0"),
        (RequirementDraftOp::Withdraw, _) => refuse("a withdraw draft takes no text"),
        (op @ (RequirementDraftOp::New | RequirementDraftOp::Split), _) => {
            refuse(&format!("a {op} draft revises no requirement"))
        }
    }
}

/// MOD-118 M4 D7: why a person's text in an accept may not be written: its body (blank, a NUL or
/// over [`REQUIREMENT_DRAFT_TEXT_MAX`] bytes) or its rationale (a NUL or over the cap), the first
/// in `texts`' order. The field names the part (`part 2 body`), except an `amend`'s (`body`), as
/// [`new_requirement_draft_text_refusal`] does. `None` when every text may be. Shared by both
/// stores.
#[must_use]
pub fn accept_requirement_draft_text_refusal(
    op: RequirementDraftOp,
    texts: &[RequirementDraftText],
) -> Option<String> {
    texts.iter().find_map(|text| {
        let field = |name: &str| {
            if op == RequirementDraftOp::Amend {
                name.to_owned()
            } else {
                format!("part {} {name}", text.position)
            }
        };
        requirement_draft_text_refusal(&field("body"), &text.body)
            .or_else(|| requirement_draft_rationale_refusal(&field("rationale"), &text.rationale))
    })
}

/// MOD-118 M4 D3: the title of a requirement draft's waiting row: the first line of its `why`
/// (trimmed), cut at [`DRAFT_TITLE_MAX`] bytes on a char boundary. Shared by both stores.
#[must_use]
pub fn requirement_draft_title(why: &str) -> String {
    let line = why.trim().lines().next().unwrap_or_default().trim_end();
    if line.len() <= DRAFT_TITLE_MAX {
        return line.to_owned();
    }
    let mut end = DRAFT_TITLE_MAX;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_owned()
}

/// Plan D7, review R1 L6: why a rejection's reason may not be stored, judged on the trimmed
/// text: a NUL, or over [`DRAFT_REASON_MAX`] bytes. `None` when it may; a blank reason may (it
/// is stored as none).
#[must_use]
pub fn draft_reason_refusal(reason: &str) -> Option<String> {
    let reason = reason.trim();
    if reason.contains('\0') {
        return Some(has_nul("item_draft.reason"));
    }
    (reason.len() > DRAFT_REASON_MAX).then(|| {
        format!(
            "a rejection's reason is at most {DRAFT_REASON_MAX} bytes, this one is {}",
            reason.len()
        )
    })
}

/// MOD-154 D3: the proposing step's run has no item (a free-standing chat).
#[must_use]
pub fn status_request_needs_an_item_run() -> String {
    "a status request is proposed by a step of an item's run".to_owned()
}

/// MOD-154 D3: a resolution was supplied for a status other than `closed`.
#[must_use]
pub fn status_request_resolution_needs_closed() -> String {
    "a resolution goes with closed only".to_owned()
}

/// MOD-154 D3: why a status request's `reason` may not be stored, judged on the trimmed text:
/// blank, a NUL, or over [`STATUS_REQUEST_REASON_MAX`] bytes. `None` when it may.
#[must_use]
pub fn status_request_reason_refusal(reason: &str) -> Option<String> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Some("a status request needs a reason".to_owned());
    }
    if reason.contains('\0') {
        return Some(has_nul("status_request.reason"));
    }
    (reason.len() > STATUS_REQUEST_REASON_MAX).then(|| {
        format!(
            "a status request's reason is at most {STATUS_REQUEST_REASON_MAX} bytes, this one is \
             {}",
            reason.len()
        )
    })
}

/// MOD-154 D3: the run already proposed [`STATUS_REQUESTS_PER_RUN`] status requests, of any status.
#[must_use]
pub fn status_request_cap_reached() -> String {
    format!("this run has proposed {STATUS_REQUESTS_PER_RUN} status requests, the most a run may")
}

/// MOD-154 D3: the status request was already accepted or rejected.
#[must_use]
pub fn status_request_decided(status: DraftStatus) -> String {
    format!("status request is already {status}")
}

/// MOD-154 D3: a `closed` status request can only be settled through close-out.
#[must_use]
pub fn status_request_accept_closed() -> String {
    "a closed status request is accepted through close-out".to_owned()
}

/// MOD-154 D3: `accept_status_request` cannot reopen or move an already-closed item.
#[must_use]
pub fn status_request_item_closed(key: &str) -> String {
    format!("item {key} is closed")
}

/// MOD-154 D3: why a status request rejection's `decision_reason` may not be stored, judged on the
/// trimmed text: a NUL, or over [`DRAFT_REASON_MAX`] bytes. `None` when it may; a blank reason may
/// (stored as none).
#[must_use]
pub fn status_request_decision_reason_refusal(reason: &str) -> Option<String> {
    let reason = reason.trim();
    if reason.contains('\0') {
        return Some(has_nul("status_request.decision_reason"));
    }
    (reason.len() > DRAFT_REASON_MAX).then(|| {
        format!(
            "a status request decision's reason is at most {DRAFT_REASON_MAX} bytes, this one is \
             {}",
            reason.len()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        NewRequirementDraftPart, Priority, RequirementAreaId, RequirementId, StepId,
    };

    #[test]
    fn draft_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            draft_cap_reached(),
            "this run has proposed 20 drafts, the most a run may"
        );
        let draft = DraftRef {
            number: 7,
            id: DraftId::new(),
        };
        assert_eq!(
            draft_decided(draft, DraftStatus::Accepted),
            "draft:7 is already accepted"
        );
        let item = ItemId::new();
        assert_eq!(
            follow_up_of_another_item(draft, item),
            format!("draft:7 was not proposed by a run of item `{item}`")
        );
        assert_eq!(
            follow_up_has_no_kind(draft),
            "draft:7's kind was deleted: accept it from the waiting list, which picks another kind"
        );
        assert_eq!(draft_title_refusal("  a title  "), None);
        assert!(draft_title_refusal(" \t ").is_some());
        assert!(draft_title_refusal("a\0b").is_some());
        assert_eq!(draft_title_refusal(&"x".repeat(DRAFT_TITLE_MAX)), None);
        assert!(draft_title_refusal(&"x".repeat(DRAFT_TITLE_MAX + 1)).is_some());
        assert_eq!(draft_body_refusal(""), None);
        assert!(draft_body_refusal("a\0b").is_some());
        assert!(draft_body_refusal(&"x".repeat(DRAFT_BODY_MAX + 1)).is_some());
        assert_eq!(draft_reason_refusal(" \t "), None);
        assert_eq!(
            draft_reason_refusal(&format!(" {} ", "x".repeat(DRAFT_REASON_MAX))),
            None
        );
        assert_eq!(
            draft_reason_refusal(&"x".repeat(DRAFT_REASON_MAX + 1)).as_deref(),
            Some("a rejection's reason is at most 1024 bytes, this one is 1025")
        );
        assert!(draft_reason_refusal("a\0b").is_some());
    }

    fn new_draft(op: RequirementDraftOp, parts: usize) -> NewRequirementDraft {
        NewRequirementDraft {
            id: DraftId::new(),
            op,
            project_id: ProjectId::new(),
            target_id: None,
            base_version: None,
            body: None,
            rationale: None,
            priority: None,
            why: "because".to_owned(),
            parts: (0..parts)
                .map(|_| NewRequirementDraftPart {
                    area_id: RequirementAreaId::new(),
                    body: "a body".to_owned(),
                    rationale: String::new(),
                    priority: Priority::Must,
                })
                .collect(),
            step: StepId::new(),
        }
    }

    #[test]
    fn requirement_draft_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            requirement_draft_cap_reached(),
            "this run has proposed 20 requirement drafts, the most a run may"
        );
        assert_eq!(
            requirement_draft_shape(RequirementDraftOp::Split, "needs 1 to 8 parts"),
            "a split draft needs 1 to 8 parts"
        );
        assert_eq!(
            requirement_draft_shape(RequirementDraftOp::Amend, "takes no parts"),
            "an amend draft takes no parts"
        );
        let draft = DraftRef {
            number: 9,
            id: DraftId::new(),
        };
        assert_eq!(
            requirement_draft_stale(draft, "W-PLT-1", 2, 3),
            "W-PLT-1 is at version 3; draft:9 was proposed against version 2"
        );
        assert_eq!(
            requirement_draft_texts(draft, "a split draft takes a text for each part it keeps"),
            "the texts given for draft:9 do not fit it: a split draft takes a text for each part \
             it keeps"
        );

        assert_eq!(requirement_draft_why_refusal("a reason"), None);
        assert!(requirement_draft_why_refusal(" \t ").is_some());
        assert!(requirement_draft_why_refusal("a\0b").is_some());
        assert_eq!(
            requirement_draft_why_refusal(&"x".repeat(REQUIREMENT_DRAFT_WHY_MAX)),
            None
        );
        assert_eq!(
            requirement_draft_why_refusal(&"x".repeat(REQUIREMENT_DRAFT_WHY_MAX + 1)).as_deref(),
            Some("a requirement draft's why is at most 2048 bytes, this one is 2049")
        );
        assert_eq!(requirement_draft_text_refusal("body", "a body"), None);
        assert_eq!(
            requirement_draft_text_refusal("body", "  ").as_deref(),
            Some("a requirement draft's body must not be blank")
        );
        assert!(requirement_draft_text_refusal("body", "a\0b").is_some());
        assert_eq!(
            requirement_draft_text_refusal(
                "part 1 body",
                &"x".repeat(REQUIREMENT_DRAFT_TEXT_MAX + 1)
            )
            .as_deref(),
            Some("a requirement draft's part 1 body is at most 16384 bytes, this one is 16385")
        );
        assert_eq!(requirement_draft_rationale_refusal("rationale", ""), None);
        assert!(requirement_draft_rationale_refusal("rationale", "a\0b").is_some());
        assert!(
            requirement_draft_rationale_refusal(
                "rationale",
                &"x".repeat(REQUIREMENT_DRAFT_TEXT_MAX + 1)
            )
            .is_some()
        );
    }

    #[test]
    fn a_requirement_draft_shape_fits_its_operation() {
        let target = RequirementId::new();
        let mut new = new_draft(RequirementDraftOp::New, 1);
        assert_eq!(new_requirement_draft_shape_refusal(&new), None);
        new.target_id = Some(target);
        assert_eq!(
            new_requirement_draft_shape_refusal(&new),
            None,
            "a new may refine"
        );
        assert_eq!(
            new_requirement_draft_shape_refusal(&new_draft(RequirementDraftOp::New, 2)).as_deref(),
            Some("a new draft needs exactly 1 part")
        );

        let mut split = new_draft(RequirementDraftOp::Split, 3);
        assert_eq!(
            new_requirement_draft_shape_refusal(&split).as_deref(),
            Some("a split draft needs the requirement it splits")
        );
        split.target_id = Some(target);
        assert_eq!(new_requirement_draft_shape_refusal(&split), None);
        for parts in [0, REQUIREMENT_DRAFT_PARTS_MAX + 1] {
            let mut bad = new_draft(RequirementDraftOp::Split, parts);
            bad.target_id = Some(target);
            assert_eq!(
                new_requirement_draft_shape_refusal(&bad).as_deref(),
                Some("a split draft needs 1 to 8 parts")
            );
        }

        let mut amend = new_draft(RequirementDraftOp::Amend, 0);
        amend.target_id = Some(target);
        amend.base_version = Some(2);
        assert_eq!(
            new_requirement_draft_shape_refusal(&amend).as_deref(),
            Some("an amend draft needs a body, a rationale or a priority to change")
        );
        amend.priority = Some(Priority::Later);
        assert_eq!(new_requirement_draft_shape_refusal(&amend), None);
        amend.base_version = Some(0);
        assert!(new_requirement_draft_shape_refusal(&amend).is_some());

        let mut withdraw = new_draft(RequirementDraftOp::Withdraw, 0);
        withdraw.target_id = Some(target);
        assert_eq!(
            new_requirement_draft_shape_refusal(&withdraw).as_deref(),
            Some("a withdraw draft needs the version it was written against")
        );
        withdraw.base_version = Some(1);
        assert_eq!(new_requirement_draft_shape_refusal(&withdraw), None);
        withdraw.body = Some("x".to_owned());
        assert_eq!(
            new_requirement_draft_shape_refusal(&withdraw).as_deref(),
            Some("a withdraw draft takes no body, rationale or priority")
        );
    }

    fn stored_draft(op: RequirementDraftOp) -> StoredRequirementDraft {
        StoredRequirementDraft {
            id: DraftId::new(),
            number: 9,
            op,
            project_id: ProjectId::new(),
            target_id: Some(RequirementId::new()),
            base_version: Some(1),
            body: None,
            rationale: None,
            priority: None,
            why: "because".to_owned(),
            parts: Vec::new(),
            run_id: RunId::new(),
            step_id: None,
            status: DraftStatus::Pending,
            applied_version: None,
            decided_by: None,
            decided_at: None,
            reason: None,
            created_at: chrono::DateTime::UNIX_EPOCH,
        }
    }

    fn text_at(position: i16) -> RequirementDraftText {
        RequirementDraftText {
            position,
            body: "a body".to_owned(),
            rationale: String::new(),
            priority: Priority::Must,
        }
    }

    /// Review R1 M1: an accepted revise names its two shapes, and every other pairing of an
    /// operation and its texts is the shape refusal, so a loosened guard upstream can never turn
    /// a malformed amend into a withdraw.
    #[test]
    fn an_accepted_revision_is_an_amend_with_its_text_or_a_bare_withdraw() {
        let amend = stored_draft(RequirementDraftOp::Amend);
        let withdraw = stored_draft(RequirementDraftOp::Withdraw);
        let one = [text_at(0)];
        assert_eq!(
            requirement_draft_revision(&amend, &one),
            Ok(RequirementDraftRevision::Amend(&one[0]))
        );
        assert_eq!(
            requirement_draft_revision(&withdraw, &[]),
            Ok(RequirementDraftRevision::Withdraw)
        );

        let refused =
            |draft: &StoredRequirementDraft, texts: &[RequirementDraftText], what: &str| {
                assert_eq!(
                    requirement_draft_revision(draft, texts),
                    Err(requirement_draft_texts(draft.reference(), what)),
                    "{} with {} texts",
                    draft.op,
                    texts.len()
                );
            };
        let amend_words = "an amend draft takes one text, for position 0";
        refused(&amend, &[], amend_words);
        refused(&amend, &[text_at(1)], amend_words);
        refused(&amend, &[text_at(0), text_at(1)], amend_words);
        refused(&withdraw, &one, "a withdraw draft takes no text");
        for op in [RequirementDraftOp::New, RequirementDraftOp::Split] {
            let draft = stored_draft(op);
            let what = format!("a {op} draft revises no requirement");
            refused(&draft, &[], &what);
            refused(&draft, &one, &what);
        }
    }

    #[test]
    fn a_requirement_draft_title_is_its_first_line_cut_on_a_char() {
        assert_eq!(requirement_draft_title("  one line  "), "one line");
        assert_eq!(requirement_draft_title("\n first\nsecond"), "first");
        assert_eq!(requirement_draft_title(""), "");
        let long = "é".repeat(DRAFT_TITLE_MAX);
        let title = requirement_draft_title(&long);
        assert_eq!(
            title.len(),
            DRAFT_TITLE_MAX,
            "128 two-byte chars fit exactly"
        );
        let odd = format!("a{}", "é".repeat(DRAFT_TITLE_MAX));
        let cut = requirement_draft_title(&odd);
        assert!(cut.len() <= DRAFT_TITLE_MAX && cut.is_char_boundary(cut.len()));
        assert_eq!(
            cut.len(),
            DRAFT_TITLE_MAX - 1,
            "the cut falls back to a boundary"
        );
    }

    #[test]
    fn status_request_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            status_request_needs_an_item_run(),
            "a status request is proposed by a step of an item's run"
        );
        assert_eq!(
            status_request_resolution_needs_closed(),
            "a resolution goes with closed only"
        );
        assert_eq!(
            status_request_cap_reached(),
            "this run has proposed 20 status requests, the most a run may"
        );
        assert_eq!(
            status_request_decided(DraftStatus::Accepted),
            "status request is already accepted"
        );
        assert_eq!(
            status_request_decided(DraftStatus::Rejected),
            "status request is already rejected"
        );
        assert_eq!(
            status_request_accept_closed(),
            "a closed status request is accepted through close-out"
        );
        assert_eq!(
            status_request_item_closed("FEAT-1"),
            "item FEAT-1 is closed"
        );
        assert!(status_request_reason_refusal("   ").is_some());
        assert!(status_request_reason_refusal("a\0b").is_some());
        assert_eq!(
            status_request_reason_refusal(&format!(" {} ", "x".repeat(STATUS_REQUEST_REASON_MAX))),
            None
        );
        assert!(
            status_request_reason_refusal(&"x".repeat(STATUS_REQUEST_REASON_MAX + 1)).is_some()
        );
        assert_eq!(status_request_decision_reason_refusal("   "), None);
        assert!(status_request_decision_reason_refusal("a\0b").is_some());
        assert_eq!(
            status_request_decision_reason_refusal(&format!(" {} ", "x".repeat(DRAFT_REASON_MAX))),
            None
        );
        assert!(
            status_request_decision_reason_refusal(&"x".repeat(DRAFT_REASON_MAX + 1)).is_some()
        );
    }

    #[test]
    fn citation_proposal_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            citation_not_suspect("R-ENT-1", CitationKind::Addresses),
            "`R-ENT-1` `addresses` is not suspect: nothing to re-confirm"
        );
        assert_eq!(
            citation_proposal_shape(),
            "an amend proposal carries the amend, a re-confirm none"
        );
        assert_eq!(
            citation_proposal_cap_reached(),
            "this run has proposed 20 citation proposals, the most a run may"
        );
    }

    #[test]
    fn a_citation_proposal_rationale_is_judged_trimmed() {
        assert_eq!(
            citation_proposal_rationale_refusal("  "),
            Some("a citation proposal needs a rationale".to_owned())
        );
        assert!(citation_proposal_rationale_refusal("a\0b").is_some());
        assert!(
            citation_proposal_rationale_refusal(&format!(
                " {} ",
                "x".repeat(CITATION_PROPOSAL_RATIONALE_MAX)
            ))
            .is_none(),
            "the cap is on the trimmed text"
        );
        assert_eq!(
            citation_proposal_rationale_refusal(&"x".repeat(CITATION_PROPOSAL_RATIONALE_MAX + 1)),
            Some(format!(
                "a citation proposal's rationale is at most {CITATION_PROPOSAL_RATIONALE_MAX} \
                 bytes, this one is {}",
                CITATION_PROPOSAL_RATIONALE_MAX + 1
            ))
        );
    }

    #[test]
    fn coordinator_proposal_refusals_read_as_the_plan_words_them() {
        assert_eq!(
            proposal_for_needs_a_coordinator(),
            "a proposal for another item is made by a coordinator's turn"
        );
        assert_eq!(
            coordinator_target_not_below("FEAT-7", "htui"),
            "`FEAT-7` is not below the `htui` coordinator"
        );
        assert_eq!(
            coordinator_amend_needs_an_item(),
            "a coordinator proposes an amend or a withdraw through a citation of the item it decides"
        );
    }
}
