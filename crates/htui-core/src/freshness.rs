//! MOD-166 D5: the freshness judge, pure. Given one memory entry, the current version of every
//! requirement its stamps name, and what the sweep's git check said of its pin, [`judge`] answers
//! whether the sweep keeps the entry, flags it suspect (and why), or retires it.
//!
//! Nothing here touches a store, a clock or a clone: the sweep runner reads the entries, the
//! requirement versions and the pin's diff, hands them in, and writes the [`Verdict`].

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use crate::model::RequirementId;
use crate::model::memory::{
    MemoryEntry, MemorySource, MemoryState, MemoryUsage, RequirementStamp, SuspectReason,
};

/// D5: how many prompts must have shown an entry since its baseline before [`demoted`] judges it.
/// MOD-169 tunes it.
pub const MEMORY_DEMOTE_MIN_SHOWN: i32 = 5;

/// D5: the share, in percent, of those prompts that must have failed for [`demoted`] to answer
/// `true`. MOD-169 tunes it.
pub const MEMORY_DEMOTE_FAILED_PERCENT: i32 = 60;

/// D8: how often the freshness sweep runs. MOD-169 tunes it.
pub const MEMORY_SWEEP_EVERY: Duration = Duration::from_secs(3600);

/// What the sweep's git check said of an entry's pin (D7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinVerdict {
    /// No pinned path changed between the pinned commit and the default branch head.
    Fresh,
    /// A pinned path changed, or the pinned commit is gone from the pinning box's clone.
    Stale,
    /// The check could not answer: no clone, no pin, or the commit is missing on another box.
    Unknown,
}

/// What the sweep does with one entry (D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// Leave the entry as it is.
    Keep,
    /// Mark the active entry suspect, for this reason.
    Flag(SuspectReason),
    /// Retire the suspect entry: it stayed suspect for the whole retire period.
    Retire,
}

/// D5: whether the prompts that showed the entry since its `baseline` failed too often: at least
/// [`MEMORY_DEMOTE_MIN_SHOWN`] shown, and at least [`MEMORY_DEMOTE_FAILED_PERCENT`] percent of
/// them failed. `done` plays no part.
#[must_use]
pub fn demoted(usage: MemoryUsage, baseline: MemoryUsage) -> bool {
    let shown = i64::from(usage.shown) - i64::from(baseline.shown);
    let failed = i64::from(usage.failed) - i64::from(baseline.failed);
    shown >= i64::from(MEMORY_DEMOTE_MIN_SHOWN)
        && failed * 100 >= i64::from(MEMORY_DEMOTE_FAILED_PERCENT) * shown
}

/// D5: whether any stamp's requirement is missing from `current` (it was deleted) or now stands
/// at a newer version than the stamp's.
#[must_use]
pub fn stale_stamp(stamps: &[RequirementStamp], current: &BTreeMap<RequirementId, i32>) -> bool {
    stamps.iter().any(|stamp| {
        current
            .get(&stamp.requirement_id)
            .is_none_or(|version| *version > stamp.version)
    })
}

/// D5: the sweep's verdict on one entry.
///
/// - A closed entry (`superseded`, `retired`) is [`Verdict::Keep`].
/// - A suspect entry is [`Verdict::Retire`] iff it is a run's, neither trusted nor
///   person-touched, and has been suspect for at least `retire_after` at `now`; otherwise it is
///   kept. A person's entry is never retired.
/// - An active entry is flagged with the first reason that holds, in this order:
///   [`SuspectReason::Requirement`] when a stamp is stale ([`stale_stamp`]),
///   [`SuspectReason::Pin`] when it is pinned and the pin's repo is gone or `pin` is
///   [`PinVerdict::Stale`], and [`SuspectReason::Usage`] when it is [`demoted`] and not trusted.
///   Otherwise it is kept. Trust exempts an entry from demotion only.
///
/// `current` holds the current version of every live requirement the stamps may name.
#[must_use]
pub fn judge(
    entry: &MemoryEntry,
    current: &BTreeMap<RequirementId, i32>,
    pin: PinVerdict,
    retire_after: TimeDelta,
    now: DateTime<Utc>,
) -> Verdict {
    let freshness = &entry.freshness;
    match entry.state {
        MemoryState::Superseded | MemoryState::Retired => Verdict::Keep,
        MemoryState::Suspect => {
            let retirable = entry.source == MemorySource::Run
                && !freshness.trusted
                && !freshness.person_touched;
            let due = freshness.suspect.is_some_and(|suspicion| {
                suspicion
                    .since
                    .checked_add_signed(retire_after)
                    .is_some_and(|deadline| deadline <= now)
            });
            if retirable && due {
                Verdict::Retire
            } else {
                Verdict::Keep
            }
        }
        MemoryState::Active => {
            if stale_stamp(&freshness.stamps, current) {
                Verdict::Flag(SuspectReason::Requirement)
            } else if freshness
                .pin
                .as_ref()
                .is_some_and(|held| held.repo_id.is_none() || pin == PinVerdict::Stale)
            {
                Verdict::Flag(SuspectReason::Pin)
            } else if !freshness.trusted && demoted(entry.usage, freshness.baseline.into()) {
                Verdict::Flag(SuspectReason::Usage)
            } else {
                Verdict::Keep
            }
        }
    }
}
