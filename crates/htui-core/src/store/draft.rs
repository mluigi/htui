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
//! MOD-135 M3, through [`DraftStore::run_drafts`]). No `ReadStore` read names the table,
//! so the offline mirror, the index and the prompt never see one.
//!
//! The refusal texts below are shared by both stores, so a refusal reads the same on each.
//!
//! [`WriteStore`]: crate::store::WriteStore
//! [`IndexerLeaseStore`]: crate::store::IndexerLeaseStore

use std::future::Future;

use crate::model::draft::DRAFT_REASON_MAX;
use crate::model::{
    AcceptDraft, AcceptedDraft, CloseOutAccept, CloseOutFollowUps, CloseOutWritten, DRAFT_BODY_MAX,
    DRAFT_TITLE_MAX, DRAFTS_PER_RUN, Draft, DraftId, DraftRef, DraftStatus, ItemId, NewDocument,
    NewDraft, RunId, RunStepCommit, Scope, UserId, WaitingDraft,
};
use crate::store::StepFence;
use crate::store::error::Result;
use crate::store::has_nul;

#[cfg(feature = "test-support")]
pub mod conformance;

/// `item_draft` rows (MOD-112 M5 plan D1-D8).
pub trait DraftStore: Send + Sync {
    /// Writes a pending draft proposed by `new.step` (plan D5), numbered after every draft
    /// before it and stamped by the store's clock. Checked in order: the step and `fence`, the
    /// run's item, the kind's project, the title and body, then the run's cap.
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

    /// Every pending draft with a step whose proposing item's project is in `scope`, with its
    /// slot and target (plan D11), in [`WaitingDraft::sort_canonical`]'s order.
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
    /// `item --origin--> the proposing item` as a person's link.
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
    /// Decided in this order (D4), every refusal before any write:
    /// 1. each accepted draft, in draft-id order: unknown, not pending, proposed by a run of
    ///    another item, then with no kind;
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
}

/// Plan D5: the proposing step's run has no item (a free-standing chat).
#[must_use]
pub fn draft_needs_an_item_run() -> String {
    "a draft is proposed by a step of an item's run".to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
