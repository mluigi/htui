//! The status transition law and the start refusals.

use super::*;

/// The `run_step.status` a terminal [`RunStatus`] closes a chat step with, or `None` when the
/// status is still live (plan D4).
///
/// Shared by every [`WriteStore`] implementation so the two backends cannot disagree about which
/// three values are terminal; the text is the same in both tables' `CHECK` lists.
#[must_use]
pub fn chat_step_status(status: RunStatus) -> Option<StepStatus> {
    match status {
        RunStatus::Done => Some(StepStatus::Done),
        RunStatus::Failed => Some(StepStatus::Failed),
        RunStatus::Cancelled => Some(StepStatus::Cancelled),
        RunStatus::Queued
        | RunStatus::Running
        | RunStatus::AwaitingApproval
        | RunStatus::Stopped
        | RunStatus::Waiting => None,
    }
}

/// `Ok(())` when `from -> to` is in the table, else the
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) every compare-and-set returns
/// **before** touching the row.
///
/// Precedence (plan D14): the caller looks the row up first, so a missing row is
/// [`StoreError::NotFound`](crate::store::StoreError::NotFound) even when the pair is also
/// illegal — telling a caller its pair is wrong when the real problem is that its id is would be
/// the wrong sentence, and `pg_criteria` already pins the other order.
///
/// The order every compare-and-set honours, on both stores: row lookup → `NotFound`; this call →
/// `Constraint` with no write; `from` mismatch → `Ok(false)` with no write; update → `Ok(true)`.
///
/// # Errors
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`illegal_move`]'s
/// sentence when the pair is outside the table.
pub fn legal_move<T: TransitionLaw>(from: T, to: T) -> Result<()> {
    if from.is_legal_move(to) {
        Ok(())
    } else {
        Err(crate::store::StoreError::Constraint(illegal_move(
            T::ENTITY,
            from,
            to,
        )))
    }
}

/// MOD-144 Δ2: a live graph run (`RunStatus::is_active`), the set `uq_run_item_live` indexes
/// (`waiting` since MOD-143 S1).
pub const LIVE_RUN_STATUSES: [RunStatus; 5] = [
    RunStatus::Queued,
    RunStatus::Running,
    RunStatus::AwaitingApproval,
    RunStatus::Stopped,
    RunStatus::Waiting,
];

/// MOD-144 Δ8: `create_run`'s check under the item lock, shared with `start_enabled` and
/// `enqueue_with`: an `open` item with no live graph run. `item` names the item in the refusal
/// (its key); `live` is the newest live graph run's status.
///
/// # Errors
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`not_startable`]'s
/// sentence over `ItemState::of(status, live)`, e.g. `` item HTUI-1 is `running`: a live run
/// holds it ``.
pub fn startable(
    item: impl std::fmt::Display,
    status: Status,
    live: Option<RunStatus>,
) -> Result<()> {
    if matches!(status, Status::Open) && live.is_none() {
        return Ok(());
    }
    Err(crate::store::StoreError::Constraint(not_startable(
        item,
        ItemState::of(status, live),
    )))
}

/// MOD-144: [`startable`]'s refusal, naming the item's derived state by its word (the item's
/// stored status is only `open`, `blocked` or `closed`; the state is the run's).
#[must_use]
pub fn not_startable(item: impl std::fmt::Display, state: ItemState) -> String {
    match state {
        ItemState::Closed => format!("item {item} is `closed`"),
        ItemState::Blocked => format!("item {item} is `blocked`: unblock it first"),
        state => format!("item {item} is `{}`: a live run holds it", state.word()),
    }
}

/// The refusal text of an illegal move, one sentence for the three tables.
#[must_use]
pub fn illegal_move(
    entity: &'static str,
    from: impl std::fmt::Display,
    to: impl std::fmt::Display,
) -> String {
    format!("{entity}.status `{from}` cannot move to `{to}` (ANA-2 §4.3)")
}

/// The refusal text a non-terminal [`finish_chat_run`](WriteStore::finish_chat_run) status gets.
#[must_use]
pub fn not_a_terminal_status(status: RunStatus) -> String {
    format!("run.status `{status}` is not a terminal status a chat step can be closed with")
}
