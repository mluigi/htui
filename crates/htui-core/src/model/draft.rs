//! Item drafts (MOD-112 M5, plan D1-D7; ANA-36 §7.2, §7.4 rules 2-4; `R-ID-6`): an item an
//! agent proposes through `item_create`, which a person accepts (minting the item) or rejects.
//!
//! A draft is not an item: it has no key, sits in its own table (`item_draft`, online only, not
//! mirrored), and no item read, prompt section, index or scheduler sees it. People and documents
//! name it by its [`DraftRef`] (`draft:7`), never by its row id.

use core::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::ids::{DraftId, ItemId, ItemKindId, ProjectId, RunId, StepId, UserId};
use crate::model::item::{Item, NewItem};
use crate::model::link::ItemLink;

/// `item_draft.title`'s cap in bytes (`octet_length`), the CHECK's upper bound (plan D1).
pub const DRAFT_TITLE_MAX: usize = 256;

/// `item_draft.body`'s cap in bytes (plan D1).
pub const DRAFT_BODY_MAX: usize = 16 * 1024;

/// How many drafts one run may propose, of every status (plan D5).
pub const DRAFTS_PER_RUN: usize = 20;

/// `item_draft.reason`'s cap in bytes, judged on the trimmed text (MOD-112 M5 R1 L6): the
/// CHECK's upper bound, so a run's twenty rejections stay within an item read's budget.
pub const DRAFT_REASON_MAX: usize = 1024;

str_enum!(
    /// `item_draft.status` (plan D1).
    DraftStatus {
        /// Proposed and not yet decided: on the waiting list.
        Pending => "pending",
        /// A person accepted it and an item was minted.
        Accepted => "accepted",
        /// A person rejected it; it stays in its run's listing as history.
        Rejected => "rejected",
    }
);

/// What every surface prints for a draft (plan D2): `draft:<number>`, with the row id beside it
/// for the code that acts on it. Ordered by number first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DraftRef {
    /// `item_draft.number`: short, unique, never reused.
    pub number: i64,
    /// `item_draft.id`.
    pub id: DraftId,
}

impl DraftRef {
    /// The number of a `draft:<digits>` reference, exactly that spelling; `None` for anything
    /// else (`Draft:7`, `draft:`, `draft:x`, a sign, a number past `i64`).
    #[must_use]
    pub fn parse(text: &str) -> Option<i64> {
        let digits = text.strip_prefix("draft:")?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    }
}

impl fmt::Display for DraftRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "draft:{}", self.number)
    }
}

/// A row of `item_draft` (plan D1).
///
/// `Debug` is hand-written (review R1 L3): see the impl.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    /// `item_draft.id`.
    pub id: DraftId,
    /// `item_draft.number`, the `draft:<n>` reference.
    pub number: i64,
    /// `item_draft.project_id`: the target project.
    pub project_id: ProjectId,
    /// `item_draft.kind_id`: the proposed kind; `None` once that kind is deleted.
    pub kind_id: Option<ItemKindId>,
    /// `item_draft.title`, trimmed.
    pub title: String,
    /// `item_draft.body`.
    pub body: String,
    /// `item_draft.run_id`: the proposing run.
    pub run_id: RunId,
    /// `item_draft.step_id`: the proposing step.
    pub step_id: Option<StepId>,
    /// `item_draft.status`.
    pub status: DraftStatus,
    /// `item_draft.item_id`: the item an acceptance minted; `None` before, or once it is gone.
    pub item_id: Option<ItemId>,
    /// `item_draft.decided_by`: who accepted or rejected it.
    pub decided_by: Option<UserId>,
    /// `item_draft.decided_at`.
    pub decided_at: Option<DateTime<Utc>>,
    /// `item_draft.reason`: a rejection's, trimmed.
    pub reason: Option<String>,
    /// `item_draft.created_at`, the store's clock.
    pub created_at: DateTime<Utc>,
}

/// Ids, the reference, the status and the lengths of the title, body and reason, never their
/// text (review R1 L3): an agent's proposal is model text, and a `Draft` rides in the TUI's
/// `StoreReply`, which a trace may print.
impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("id", &self.id)
            .field("reference", &self.reference().to_string())
            .field("project_id", &self.project_id)
            .field("kind_id", &self.kind_id)
            .field("title_len", &self.title.len())
            .field("body_len", &self.body.len())
            .field("run_id", &self.run_id)
            .field("step_id", &self.step_id)
            .field("status", &self.status)
            .field("item_id", &self.item_id)
            .field("decided_by", &self.decided_by)
            .field("decided_at", &self.decided_at)
            .field("reason_len", &self.reason.as_ref().map(String::len))
            .field("created_at", &self.created_at)
            .finish()
    }
}

impl Draft {
    /// The reference every surface prints.
    #[must_use]
    pub const fn reference(&self) -> DraftRef {
        DraftRef {
            number: self.number,
            id: self.id,
        }
    }
}

/// Arguments of [`DraftStore::propose_draft`](crate::store::DraftStore::propose_draft) (plan D5).
/// No timestamp: the store's clock stamps `created_at`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewDraft {
    /// `item_draft.id`, minted by the caller as a UUIDv7.
    pub id: DraftId,
    /// The target project.
    pub project_id: ProjectId,
    /// The proposed kind, which must belong to `project_id`.
    pub kind_id: ItemKindId,
    /// The title as written; the store trims it.
    pub title: String,
    /// The body.
    pub body: String,
    /// The proposing step, whose run must be an item's.
    pub step: StepId,
}

/// Arguments of [`DraftStore::accept_draft`](crate::store::DraftStore::accept_draft) (plan D6):
/// the draft and the item as the person edited it; `item.created_by` is the decider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcceptDraft {
    /// The pending draft.
    pub draft: DraftId,
    /// The item to mint.
    pub item: NewItem,
}

/// What an acceptance wrote (plan D6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcceptedDraft {
    /// The minted item.
    pub item: Item,
    /// The draft, now `accepted`.
    pub draft: Draft,
    /// `item --origin--> proposing item`, a person's link; `None` when the run has no item.
    pub origin: Option<ItemLink>,
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    fn draft_ref(number: i64, id: u128) -> DraftRef {
        DraftRef {
            number,
            id: DraftId::from_uuid(Uuid::from_u128(id)),
        }
    }

    #[test]
    fn draft_ref_displays_and_parses() {
        assert_eq!(draft_ref(7, 1).to_string(), "draft:7");
        assert_eq!(DraftRef::parse("draft:7"), Some(7));
        assert_eq!(DraftRef::parse("draft:120"), Some(120));
        for refused in [
            "draft:x",
            "draft:",
            "Draft:7",
            "draft:+7",
            "draft:-7",
            "draft: 7",
            "draft:99999999999999999999",
        ] {
            assert_eq!(
                DraftRef::parse(refused),
                None,
                "`{refused}` is no reference"
            );
        }
    }

    /// Review R1 L3: `{:?}` names the draft and measures its texts, and holds none of them.
    #[test]
    fn a_drafts_debug_holds_no_text() {
        let draft = Draft {
            id: DraftId::from_uuid(Uuid::from_u128(1)),
            number: 7,
            project_id: ProjectId::from_uuid(Uuid::from_u128(2)),
            kind_id: None,
            title: "secret-title-words".to_owned(),
            body: "secret-body-words".to_owned(),
            run_id: RunId::from_uuid(Uuid::from_u128(3)),
            step_id: None,
            status: DraftStatus::Rejected,
            item_id: None,
            decided_by: None,
            decided_at: None,
            reason: Some("secret-reason-words".to_owned()),
            created_at: DateTime::UNIX_EPOCH,
        };
        let printed = format!("{draft:?}");
        for text in [
            "secret-title-words",
            "secret-body-words",
            "secret-reason-words",
        ] {
            assert!(!printed.contains(text), "`{text}` leaked: {printed}");
        }
        for shown in [
            "draft:7",
            "title_len: 18",
            "body_len: 17",
            "reason_len: Some(19)",
        ] {
            assert!(printed.contains(shown), "`{shown}` missing: {printed}");
        }
    }

    #[test]
    fn draft_refs_order_by_number() {
        let mut refs = [draft_ref(10, 1), draft_ref(2, 3), draft_ref(7, 2)];
        refs.sort();
        assert_eq!(
            refs.iter().map(|r| r.number).collect::<Vec<_>>(),
            vec![2, 7, 10],
            "the number orders, not the id"
        );
    }
}
