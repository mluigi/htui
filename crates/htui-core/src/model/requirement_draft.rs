//! Requirement drafts (MOD-118 M4, plan D2, D3; ANA-36 §5 #15, §7.2; `R-ID-6`): a change to the
//! requirements an agent proposes through `requirement_propose`, which a person accepts or
//! rejects. Four operations: **new** (under a scope, optionally refining a requirement),
//! **amend** (body, rationale or priority of an existing requirement, against its version),
//! **withdraw**, and **split** (new project requirements refining an existing workspace one).
//!
//! A requirement draft is not a requirement: it sits in its own table (`requirement_draft`, online
//! only, not mirrored) and no requirement read, coverage, prompt, index or status move sees it.
//! It is numbered in the item drafts' `draft:<n>` space (D2), so `draft:12` names exactly one
//! draft of either kind, and its row id is a [`DraftId`] like theirs.

use core::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::draft::{DraftRef, DraftStatus};
use crate::model::ids::{
    BoxId, DraftId, ProjectId, RequirementAreaId, RequirementId, RunId, StepId, UserId,
};
use crate::model::requirement::{Priority, Requirement};

/// How many requirement drafts one run may propose, of every status (D5): its own cap, apart from
/// [`DRAFTS_PER_RUN`](crate::model::DRAFTS_PER_RUN)'s.
pub const REQUIREMENT_DRAFTS_PER_RUN: usize = 20;

/// The most parts a `split` draft carries.
pub const REQUIREMENT_DRAFT_PARTS_MAX: usize = 8;

/// A draft's body or rationale cap in bytes, per field and per part.
pub const REQUIREMENT_DRAFT_TEXT_MAX: usize = 16 * 1024;

/// A draft's `why` cap in bytes.
pub const REQUIREMENT_DRAFT_WHY_MAX: usize = 2048;

str_enum!(
    /// `requirement_draft.op` (D3).
    RequirementDraftOp {
        /// A new requirement under a scope, optionally refining one.
        New => "new",
        /// A change to the body, rationale or priority of an existing requirement.
        Amend => "amend",
        /// The retirement of an existing requirement.
        Withdraw => "withdraw",
        /// New project requirements refining one existing workspace requirement.
        Split => "split",
    }
);

/// One new requirement a `new` or `split` draft proposes (D3). `Debug` is hand-written: see the
/// impl.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct RequirementDraftPart {
    /// `requirement_draft_part.position`: 0-based, in the order the agent wrote the parts.
    pub position: i16,
    /// The area the requirement is minted in.
    pub area_id: RequirementAreaId,
    /// `area_id`'s project: where the requirement lives.
    pub project_id: ProjectId,
    /// `area_id`'s code, copied at proposal, so a listing words the part without a join.
    pub area_code: String,
    /// The proposed body.
    pub body: String,
    /// The proposed rationale.
    pub rationale: String,
    /// The proposed priority.
    pub priority: Priority,
    /// The requirement an acceptance minted from this part; `None` before, for a part a person
    /// dropped, and once that requirement is gone.
    pub minted_id: Option<RequirementId>,
}

/// Ids, the position, the area and the lengths of the texts, never their text: an agent's
/// proposal is model text (as [`Draft`](crate::model::Draft)'s review R1 L3).
impl fmt::Debug for RequirementDraftPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequirementDraftPart")
            .field("position", &self.position)
            .field("area_id", &self.area_id)
            .field("project_id", &self.project_id)
            .field("area_code", &self.area_code)
            .field("body_len", &self.body.len())
            .field("rationale_len", &self.rationale.len())
            .field("priority", &self.priority)
            .field("minted_id", &self.minted_id)
            .finish()
    }
}

/// A row of `requirement_draft` with its parts (D3).
///
/// `Debug` is hand-written, as [`Draft`](crate::model::Draft)'s is: see the impl.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredRequirementDraft {
    /// `requirement_draft.id`.
    pub id: DraftId,
    /// `requirement_draft.number`, the `draft:<n>` reference, shared with the item drafts.
    pub number: i64,
    /// `requirement_draft.op`.
    pub op: RequirementDraftOp,
    /// `requirement_draft.project_id`: the scope a `new` lives under, the owner of an `amend`'s or
    /// a `withdraw`'s target, the parent's owner of a `split`.
    pub project_id: ProjectId,
    /// `requirement_draft.target_id`: what an `amend` or `withdraw` changes, what a `split` splits,
    /// what a `new` refines (when it does).
    pub target_id: Option<RequirementId>,
    /// `requirement_draft.base_version`: the version of `target_id` the agent read; an `amend`'s
    /// and a `withdraw`'s compare-and-set token.
    pub base_version: Option<i32>,
    /// An `amend`'s proposed body; `None` leaves the body as it is.
    pub body: Option<String>,
    /// An `amend`'s proposed rationale.
    pub rationale: Option<String>,
    /// An `amend`'s proposed priority.
    pub priority: Option<Priority>,
    /// Why the agent proposes it.
    pub why: String,
    /// A `new`'s one part, a `split`'s one to eight; none for an `amend` or a `withdraw`.
    pub parts: Vec<RequirementDraftPart>,
    /// `requirement_draft.run_id`: the proposing run.
    pub run_id: RunId,
    /// `requirement_draft.step_id`: the proposing step; `None` once that step is gone.
    pub step_id: Option<StepId>,
    /// `requirement_draft.status`.
    pub status: DraftStatus,
    /// The version an accepted `amend` or `withdraw` wrote.
    pub applied_version: Option<i32>,
    /// `requirement_draft.decided_by`: who accepted or rejected it.
    pub decided_by: Option<UserId>,
    /// `requirement_draft.decided_at`.
    pub decided_at: Option<DateTime<Utc>>,
    /// `requirement_draft.reason`: a rejection's, trimmed.
    pub reason: Option<String>,
    /// `requirement_draft.created_at`, the store's clock.
    pub created_at: DateTime<Utc>,
}

/// Ids, the reference, the status and the lengths of every text, never the text itself: a
/// `StoredRequirementDraft` rides in the TUI's `StoreReply`, which a trace may print.
impl fmt::Debug for StoredRequirementDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredRequirementDraft")
            .field("id", &self.id)
            .field("reference", &self.reference().to_string())
            .field("op", &self.op)
            .field("project_id", &self.project_id)
            .field("target_id", &self.target_id)
            .field("base_version", &self.base_version)
            .field("body_len", &self.body.as_ref().map(String::len))
            .field("rationale_len", &self.rationale.as_ref().map(String::len))
            .field("priority", &self.priority)
            .field("why_len", &self.why.len())
            .field("parts", &self.parts)
            .field("run_id", &self.run_id)
            .field("step_id", &self.step_id)
            .field("status", &self.status)
            .field("applied_version", &self.applied_version)
            .field("decided_by", &self.decided_by)
            .field("decided_at", &self.decided_at)
            .field("reason_len", &self.reason.as_ref().map(String::len))
            .field("created_at", &self.created_at)
            .finish()
    }
}

impl StoredRequirementDraft {
    /// The reference every surface prints.
    #[must_use]
    pub const fn reference(&self) -> DraftRef {
        DraftRef {
            number: self.number,
            id: self.id,
        }
    }
}

/// One part of a [`NewRequirementDraft`]: the area it is minted in and its text. The part's
/// position is its index; its project and area code come from the area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewRequirementDraftPart {
    /// The area the requirement is minted in.
    pub area_id: RequirementAreaId,
    /// The proposed body.
    pub body: String,
    /// The proposed rationale.
    pub rationale: String,
    /// The proposed priority.
    pub priority: Priority,
}

/// Arguments of
/// [`DraftStore::propose_requirement_draft`](crate::store::DraftStore::propose_requirement_draft)
/// (D4, D5). No timestamp: the store's clock stamps `created_at`.
///
/// Which fields an operation takes: `new` one part, the target when it refines one, nothing else;
/// `amend` the target, the base version and at least one of `body`, `rationale` and `priority`;
/// `withdraw` the target and the base version; `split` the target and one to
/// [`REQUIREMENT_DRAFT_PARTS_MAX`] parts. Any other field is refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewRequirementDraft {
    /// `requirement_draft.id`, minted by the caller as a UUIDv7.
    pub id: DraftId,
    /// The operation.
    pub op: RequirementDraftOp,
    /// The scope or project the draft is about; see [`StoredRequirementDraft::project_id`].
    pub project_id: ProjectId,
    /// The requirement refined, amended, withdrawn or split.
    pub target_id: Option<RequirementId>,
    /// The version of `target_id` the agent read.
    pub base_version: Option<i32>,
    /// An `amend`'s body.
    pub body: Option<String>,
    /// An `amend`'s rationale.
    pub rationale: Option<String>,
    /// An `amend`'s priority.
    pub priority: Option<Priority>,
    /// Why the agent proposes it.
    pub why: String,
    /// The new requirements, in order.
    pub parts: Vec<NewRequirementDraftPart>,
    /// The proposing step, whose run must be an item's.
    pub step: StepId,
}

/// The text a person accepts for one part, `position` naming the draft part it edits: a `new`'s
/// one part (position 0); a `split`'s kept subset, in any order, distinct, each an existing part,
/// minted in position order; an `amend`'s one text (position 0, all three fields, prefilled from
/// the head overlaid with the draft's); a `withdraw` takes none. A dropped `split` part has no
/// text, is never minted and keeps `minted_id` NULL (OQ2: keep or drop each part).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct RequirementDraftText {
    /// The draft part this text edits.
    pub position: i16,
    /// The body to write.
    pub body: String,
    /// The rationale to write.
    pub rationale: String,
    /// The priority to write.
    pub priority: Priority,
}

/// The position, the priority and the lengths of the body and the rationale, never the words: a
/// text rides in the TUI's `StoreRequest`, which a trace may print.
impl fmt::Debug for RequirementDraftText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequirementDraftText")
            .field("position", &self.position)
            .field("body_len", &self.body.len())
            .field("rationale_len", &self.rationale.len())
            .field("priority", &self.priority)
            .finish()
    }
}

/// Arguments of
/// [`DraftStore::accept_requirement_draft`](crate::store::DraftStore::accept_requirement_draft)
/// (D7): the draft and the texts as the person edited them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcceptRequirementDraft {
    /// The pending draft.
    pub draft: DraftId,
    /// The person accepting: the author of every new row and revision.
    pub decided_by: UserId,
    /// The box the person accepts from.
    pub box_id: Option<BoxId>,
    /// The kept parts' texts; see [`RequirementDraftText`].
    pub texts: Vec<RequirementDraftText>,
}

/// What an acceptance wrote (D7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcceptedRequirementDraft {
    /// The draft, now `accepted`.
    pub draft: StoredRequirementDraft,
    /// The requirements a `new` or a `split` minted, in part order.
    pub minted: Vec<Requirement>,
    /// The requirement an `amend` or a `withdraw` revised, as it is now.
    pub revised: Option<Requirement>,
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use uuid::Uuid;

    use super::*;

    /// `{:?}` names the draft and measures its texts, and holds none of them (as
    /// `Draft`'s review R1 L3).
    #[test]
    fn a_requirement_draft_s_debug_holds_no_text() {
        let draft = StoredRequirementDraft {
            id: DraftId::from_uuid(Uuid::from_u128(1)),
            number: 9,
            op: RequirementDraftOp::Split,
            project_id: ProjectId::from_uuid(Uuid::from_u128(2)),
            target_id: None,
            base_version: None,
            body: Some("secret-body-words".to_owned()),
            rationale: Some("secret-rationale-words".to_owned()),
            priority: Some(Priority::Must),
            why: "secret-why-words".to_owned(),
            parts: vec![RequirementDraftPart {
                position: 0,
                area_id: RequirementAreaId::from_uuid(Uuid::from_u128(3)),
                project_id: ProjectId::from_uuid(Uuid::from_u128(4)),
                area_code: "DRV".to_owned(),
                body: "secret-part-body-words".to_owned(),
                rationale: "secret-part-rationale-words".to_owned(),
                priority: Priority::Later,
                minted_id: None,
            }],
            run_id: RunId::from_uuid(Uuid::from_u128(5)),
            step_id: None,
            status: DraftStatus::Rejected,
            applied_version: None,
            decided_by: None,
            decided_at: None,
            reason: Some("secret-reason-words".to_owned()),
            created_at: DateTime::UNIX_EPOCH,
        };
        let printed = format!("{draft:?}");
        for text in [
            "secret-body-words",
            "secret-rationale-words",
            "secret-why-words",
            "secret-part-body-words",
            "secret-part-rationale-words",
            "secret-reason-words",
        ] {
            assert!(!printed.contains(text), "`{text}` leaked: {printed}");
        }
        for shown in [
            "draft:9",
            "Split",
            "body_len: Some(17)",
            "rationale_len: Some(22)",
            "why_len: 16",
            "reason_len: Some(19)",
            "area_code: \"DRV\"",
            "body_len: 22",
        ] {
            assert!(printed.contains(shown), "`{shown}` missing: {printed}");
        }
    }

    /// An accept's texts ride in `StoreRequest`, whose `{:?}` a trace may print: `{:?}` of a text
    /// names the position and the priority and measures the body and the rationale (review R1 L5).
    #[test]
    fn a_requirement_draft_text_s_debug_holds_no_text() {
        let text = RequirementDraftText {
            position: 3,
            body: "secret-body-words".to_owned(),
            rationale: "secret-rationale-words".to_owned(),
            priority: Priority::Must,
        };
        let accept = AcceptRequirementDraft {
            draft: DraftId::from_uuid(Uuid::from_u128(7)),
            decided_by: UserId::from_uuid(Uuid::from_u128(8)),
            box_id: None,
            texts: vec![text.clone()],
        };
        for printed in [format!("{text:?}"), format!("{accept:?}")] {
            for words in ["secret-body-words", "secret-rationale-words"] {
                assert!(!printed.contains(words), "`{words}` leaked: {printed}");
            }
            for shown in [
                "position: 3",
                "body_len: 17",
                "rationale_len: 22",
                "priority: Must",
            ] {
                assert!(printed.contains(shown), "`{shown}` missing: {printed}");
            }
        }
    }

    #[test]
    fn a_requirement_draft_refers_by_number_and_id() {
        let id = DraftId::from_uuid(Uuid::from_u128(7));
        let draft = StoredRequirementDraft {
            id,
            number: 12,
            op: RequirementDraftOp::Withdraw,
            project_id: ProjectId::from_uuid(Uuid::from_u128(2)),
            target_id: None,
            base_version: Some(1),
            body: None,
            rationale: None,
            priority: None,
            why: String::new(),
            parts: Vec::new(),
            run_id: RunId::from_uuid(Uuid::from_u128(5)),
            step_id: None,
            status: DraftStatus::Pending,
            applied_version: None,
            decided_by: None,
            decided_at: None,
            reason: None,
            created_at: DateTime::UNIX_EPOCH,
        };
        assert_eq!(draft.reference(), DraftRef { number: 12, id });
        assert_eq!(draft.reference().to_string(), "draft:12");
    }
}
