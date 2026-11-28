//! Typed item status requests (MOD-154 D1, D2; `0059_status_requests.sql`): an agent proposes
//! moving the run's item to `open`, `blocked`, or `closed` (optionally with a resolution), and a
//! person accepts or rejects it (or close-out settles it atomically).
//!
//! Online-only (`R-ID-6`): no `ReadStore` read, cache table, prompt section, or scheduler sees a
//! status request.

use core::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::draft::DraftStatus;
use crate::model::ids::{ItemId, RunId, StatusRequestId, StepId, UserId};
use crate::model::item::{Resolution, Status};

/// `status_request.reason`'s cap in bytes (`octet_length`), the CHECK's upper bound (MOD-154 D2).
pub const STATUS_REQUEST_REASON_MAX: usize = 2048;

/// How many status requests one run may propose, of every status (MOD-154 D2).
pub const STATUS_REQUESTS_PER_RUN: usize = 20;

/// A row of `status_request` (MOD-154 D1, D2).
///
/// `Debug` is hand-written (`StoreReply` redaction invariant): see the impl.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusRequest {
    /// `status_request.id`.
    pub id: StatusRequestId,
    /// `status_request.item_id`: the item whose status move is requested.
    pub item_id: ItemId,
    /// `status_request.run_id`: the proposing run.
    pub run_id: RunId,
    /// `status_request.step_id`: the proposing step; `None` is reserved for MOD-136 coordinator.
    pub step_id: Option<StepId>,
    /// `status_request.requested_status`: `open`, `blocked`, or `closed`.
    pub requested_status: Status,
    /// `status_request.resolution`: optional close-out resolution when `requested_status` is `closed`.
    pub resolution: Option<Resolution>,
    /// `status_request.reason`: trimmed, non-blank; at most [`STATUS_REQUEST_REASON_MAX`] bytes.
    pub reason: String,
    /// `status_request.status`: `pending`, `accepted`, or `rejected`.
    pub status: DraftStatus,
    /// `status_request.decided_by`: who accepted or rejected it.
    pub decided_by: Option<UserId>,
    /// `status_request.decided_at`: when it was decided, by the store clock.
    pub decided_at: Option<DateTime<Utc>>,
    /// `status_request.decision_reason`: optional rejection reason, trimmed; at most 1 KiB.
    pub decision_reason: Option<String>,
    /// `status_request.created_at`: when it was proposed, by the store clock.
    pub created_at: DateTime<Utc>,
}

/// Ids, statuses, resolution, and byte lengths of `reason` and `decision_reason` — NEVER the text
/// itself (`StoreReply` redaction invariant, MOD-154 D2).
impl fmt::Debug for StatusRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusRequest")
            .field("id", &self.id)
            .field("item_id", &self.item_id)
            .field("run_id", &self.run_id)
            .field("step_id", &self.step_id)
            .field("requested_status", &self.requested_status)
            .field("resolution", &self.resolution)
            .field("reason_len", &self.reason.len())
            .field("status", &self.status)
            .field("decided_by", &self.decided_by)
            .field("decided_at", &self.decided_at)
            .field(
                "decision_reason_len",
                &self.decision_reason.as_ref().map(String::len),
            )
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// Arguments of [`DraftStore::propose_status_request`](crate::store::DraftStore::propose_status_request)
/// (MOD-154 D2). No timestamp: the store's clock stamps `created_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewStatusRequest {
    /// `status_request.id`, minted by the caller as a UUIDv7.
    pub id: StatusRequestId,
    /// The requested target status (`open`, `blocked`, or `closed`).
    pub requested_status: Status,
    /// Optional resolution (allowed only when `requested_status` is `closed`).
    pub resolution: Option<Resolution>,
    /// Why the step proposes this status change; the store trims it.
    pub reason: String,
    /// The proposing step. `propose_status_request` takes an item run's step; a coordinator
    /// turn's step proposes through
    /// [`DraftStore::propose_resolution`](crate::store::DraftStore::propose_resolution).
    pub step: StepId,
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    /// MOD-154 D2: `{:?}` prints ids, statuses, resolution, and byte lengths, never the text.
    #[test]
    fn a_status_requests_debug_holds_no_text() {
        let req = StatusRequest {
            id: StatusRequestId::from_uuid(Uuid::from_u128(1)),
            item_id: ItemId::from_uuid(Uuid::from_u128(2)),
            run_id: RunId::from_uuid(Uuid::from_u128(3)),
            step_id: Some(StepId::from_uuid(Uuid::from_u128(4))),
            requested_status: Status::Closed,
            resolution: Some(Resolution::Done),
            reason: "secret-request-reason".to_owned(),
            status: DraftStatus::Rejected,
            decided_by: Some(UserId::from_uuid(Uuid::from_u128(5))),
            decided_at: Some(DateTime::UNIX_EPOCH),
            decision_reason: Some("secret-decision-reason".to_owned()),
            created_at: DateTime::UNIX_EPOCH,
        };
        let printed = format!("{req:?}");
        for text in ["secret-request-reason", "secret-decision-reason"] {
            assert!(!printed.contains(text), "`{text}` leaked: {printed}");
        }
        for shown in [
            "requested_status: Closed",
            "resolution: Some(Done)",
            "reason_len: 21",
            "status: Rejected",
            "decision_reason_len: Some(22)",
        ] {
            assert!(printed.contains(shown), "`{shown}` missing: {printed}");
        }
    }
}
