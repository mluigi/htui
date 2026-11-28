//! Citation proposals (MOD-136 M2 S2; `0063_coordinator_proposals.sql`): what a coordinator's
//! turn proposes about a **suspect** citation of an item below it, for a person to decide at that
//! item's close-out. Either re-confirm it (the person's re-confirm stays the only write, D6) or
//! amend the requirement (a requirement draft of op `amend` the proposal points at, which a person
//! accepts as any other).
//!
//! Online-only (`R-ID-6`): no `ReadStore` read, cache table, prompt section, scheduler or status move
//! sees a proposal. Only the close-out preview and the accept forms do.

use core::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::draft::{DraftRef, DraftStatus};
use crate::model::ids::{
    CitationProposalId, DraftId, ItemId, RequirementId, RunId, StepId, UserId,
};
use crate::model::requirement::{CitationKind, Priority};

/// `citation_proposal.rationale`'s cap in bytes (`octet_length`), the CHECK's upper bound.
pub const CITATION_PROPOSAL_RATIONALE_MAX: usize = 2048;

/// How many citation proposals one run may propose, of every status.
pub const CITATION_PROPOSALS_PER_RUN: usize = 20;

str_enum!(
    /// `citation_proposal.action`.
    CitationAction {
        /// Keep the requirement as it is: a person re-confirms the citation at the close-out.
        Reconfirm => "reconfirm",
        /// Change the requirement: the proposal carries a requirement draft of op `amend`.
        Amend => "amend",
    }
);

/// The fields an `amend` proposal would change on its requirement (a `NULL` leaves a column as it
/// is, as `requirement_draft`'s own do): `body`, `rationale` and `priority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationAmend {
    /// The requirement's new body.
    pub body: Option<String>,
    /// The requirement's new rationale.
    pub rationale: Option<String>,
    /// The requirement's new priority.
    pub priority: Option<Priority>,
}

/// Arguments of [`DraftStore::propose_citation`](crate::store::DraftStore::propose_citation). No
/// timestamp: the store's clock stamps `created_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewCitationProposal {
    /// `citation_proposal.id`, minted by the caller as a UUIDv7.
    pub id: CitationProposalId,
    /// The item whose citation it is: the item the coordinator decides.
    pub item: ItemId,
    /// The cited requirement.
    pub requirement: RequirementId,
    /// The citation's kind.
    pub kind: CitationKind,
    /// The requirement's version the proposer read; the store refuses it unless it is the head.
    pub version_seen: i32,
    /// Re-confirm or amend.
    pub action: CitationAction,
    /// `Some` exactly for `Amend`: the requirement draft's id and the fields it carries.
    pub amend: Option<(DraftId, CitationAmend)>,
    /// Why the coordinator proposes this; the store trims it.
    pub rationale: String,
    /// The proposing step, whose run must be a coordinator's.
    pub step: StepId,
}

/// A row of `citation_proposal`.
///
/// `Debug` is hand-written (`StoreReply` redaction invariant): see the impl.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationProposal {
    /// `citation_proposal.id`.
    pub id: CitationProposalId,
    /// `citation_proposal.item_id`: the item whose citation it is.
    pub item_id: ItemId,
    /// `citation_proposal.requirement_id`.
    pub requirement_id: RequirementId,
    /// `citation_proposal.kind`.
    pub kind: CitationKind,
    /// `citation_proposal.version_seen`: the requirement's version the proposer read.
    pub version_seen: i32,
    /// `citation_proposal.action`.
    pub action: CitationAction,
    /// The requirement draft of an `amend` (`citation_proposal.requirement_draft_id` and its
    /// number); `None` for a `reconfirm`.
    pub requirement_draft: Option<DraftRef>,
    /// `citation_proposal.rationale`: trimmed, non-blank; at most
    /// [`CITATION_PROPOSAL_RATIONALE_MAX`] bytes.
    pub rationale: String,
    /// `citation_proposal.run_id`: the proposing coordinator turn.
    pub run_id: RunId,
    /// `citation_proposal.step_id`: the proposing step.
    pub step_id: Option<StepId>,
    /// `citation_proposal.status`: `pending`, `accepted` or `rejected`.
    pub status: DraftStatus,
    /// `citation_proposal.decided_by`: who closed the item, deciding it.
    pub decided_by: Option<UserId>,
    /// `citation_proposal.decided_at`: when it was decided, by the store clock.
    pub decided_at: Option<DateTime<Utc>>,
    /// `citation_proposal.created_at`: when it was proposed, by the store clock.
    pub created_at: DateTime<Utc>,
}

/// Ids, action, status and the byte length of `rationale` - NEVER the text itself (`StoreReply`
/// redaction invariant, as `StatusRequest`'s).
impl fmt::Debug for CitationProposal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CitationProposal")
            .field("id", &self.id)
            .field("item_id", &self.item_id)
            .field("requirement_id", &self.requirement_id)
            .field("kind", &self.kind)
            .field("version_seen", &self.version_seen)
            .field("action", &self.action)
            .field("requirement_draft", &self.requirement_draft)
            .field("rationale_len", &self.rationale.len())
            .field("run_id", &self.run_id)
            .field("step_id", &self.step_id)
            .field("status", &self.status)
            .field("decided_by", &self.decided_by)
            .field("decided_at", &self.decided_at)
            .field("created_at", &self.created_at)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use core::str::FromStr;

    use uuid::Uuid;

    use super::*;

    fn proposal(rationale: &str) -> CitationProposal {
        CitationProposal {
            id: CitationProposalId::from_uuid(Uuid::from_u128(1)),
            item_id: ItemId::from_uuid(Uuid::from_u128(2)),
            requirement_id: RequirementId::from_uuid(Uuid::from_u128(3)),
            kind: CitationKind::Addresses,
            version_seen: 4,
            action: CitationAction::Amend,
            requirement_draft: Some(DraftRef {
                number: 7,
                id: DraftId::from_uuid(Uuid::from_u128(5)),
            }),
            rationale: rationale.to_owned(),
            run_id: RunId::from_uuid(Uuid::from_u128(6)),
            step_id: Some(StepId::from_uuid(Uuid::from_u128(8))),
            status: DraftStatus::Pending,
            decided_by: None,
            decided_at: None,
            created_at: DateTime::UNIX_EPOCH,
        }
    }

    /// `CitationAction` spells both words as the CHECK does, and no other.
    #[test]
    fn a_citation_action_round_trips_both_words() {
        for (action, word) in [
            (CitationAction::Reconfirm, "reconfirm"),
            (CitationAction::Amend, "amend"),
        ] {
            assert_eq!(action.as_str(), word);
            assert_eq!(CitationAction::from_str(word), Ok(action));
            assert_eq!(
                serde_json::to_string(&action).expect("serialize"),
                format!("\"{word}\"")
            );
        }
        assert_eq!(CitationAction::ALL.len(), 2);
        assert!(CitationAction::from_str("withdraw").is_err());
    }

    /// `{:?}` prints ids, the action, the status and the rationale's length, never its text.
    #[test]
    fn a_citation_proposals_debug_holds_no_rationale() {
        let printed = format!("{:?}", proposal("secret-rationale-text"));
        assert!(
            !printed.contains("secret-rationale-text"),
            "the rationale leaked: {printed}"
        );
        assert!(
            printed.contains("rationale_len: 21"),
            "the rationale's length is printed: {printed}"
        );
        assert!(
            printed.contains("Amend"),
            "the action is printed: {printed}"
        );
    }
}
