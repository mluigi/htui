//! MOD-166 M1 T3: the freshness judge (blueprint D5), pure. Which live entry the sweep flags and
//! why, which suspect entry it retires, and the demotion and stamp checks it rests on.
#![cfg(feature = "test-support")]

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use htui_core::freshness::{
    MEMORY_DEMOTE_FAILED_PERCENT, MEMORY_DEMOTE_MIN_SHOWN, MEMORY_SWEEP_EVERY, PinVerdict, Verdict,
    demoted, judge, stale_stamp,
};
use htui_core::model::memory::{
    MemoryEntry, MemoryKind, MemoryPin, MemorySource, MemoryState, MemorySuspicion, MemoryUsage,
    RequirementStamp, SuspectReason,
};
use htui_core::model::{RepoId, RequirementId};
use htui_core::prompt::fixtures;
use uuid::Uuid;

fn at() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-11-17T10:00:00Z")
        .expect("a fixed instant")
        .with_timezone(&Utc)
}

fn retire_after() -> TimeDelta {
    TimeDelta::days(30)
}

fn req(n: u128) -> RequirementId {
    RequirementId::from_uuid(Uuid::from_u128(0x7000 + n))
}

fn stamp(n: u128, version: i32) -> RequirementStamp {
    RequirementStamp {
        requirement_id: req(n),
        key: format!("R-MEM-{n}"),
        version,
    }
}

fn pin() -> MemoryPin {
    MemoryPin {
        repo_id: Some(RepoId::from_uuid(Uuid::from_u128(0x5000))),
        commit: "abc123".to_owned(),
        paths: vec!["src/lib.rs".to_owned()],
        box_id: None,
    }
}

fn usage(shown: i32, failed: i32) -> MemoryUsage {
    MemoryUsage {
        shown,
        done: shown - failed,
        failed,
    }
}

/// A run's active entry: pinned, stamped at version 1 of requirement 1, never shown.
fn run_entry() -> MemoryEntry {
    let mut entry = fixtures::memory_entry(1, MemoryKind::Gotcha, "Subject", "Body.", at());
    entry.source = MemorySource::Run;
    entry.freshness.pin = Some(pin());
    entry.freshness.stamps = vec![stamp(1, 1)];
    entry
}

fn current() -> BTreeMap<RequirementId, i32> {
    BTreeMap::from([(req(1), 1)])
}

fn suspect(mut entry: MemoryEntry, since: DateTime<Utc>) -> MemoryEntry {
    entry.state = MemoryState::Suspect;
    entry.freshness.suspect = Some(MemorySuspicion {
        reason: SuspectReason::Pin,
        since,
    });
    entry
}

fn verdict(
    entry: &MemoryEntry,
    current: &BTreeMap<RequirementId, i32>,
    pin: PinVerdict,
) -> Verdict {
    judge(entry, current, pin, retire_after(), at())
}

// ---- Constants ---------------------------------------------------------------------------------

#[test]
fn the_tunables_are_pinned() {
    assert_eq!(MEMORY_DEMOTE_MIN_SHOWN, 5);
    assert_eq!(MEMORY_DEMOTE_FAILED_PERCENT, 60);
    assert_eq!(MEMORY_SWEEP_EVERY, std::time::Duration::from_secs(3600));
}

// ---- demoted ------------------------------------------------------------------------------------

#[test]
fn demotion_needs_five_shown_and_sixty_percent_failed_since_the_baseline() {
    let zero = MemoryUsage::default();
    assert!(!demoted(usage(4, 4), zero), "four shown is too few");
    assert!(demoted(usage(5, 3), zero), "3 of 5 is 60%");
    assert!(!demoted(usage(5, 2), zero), "2 of 5 is 40%");
    assert!(demoted(usage(10, 6), zero));
    assert!(!demoted(usage(10, 5), zero));
    assert!(!demoted(zero, zero));
}

#[test]
fn demotion_counts_from_the_baseline() {
    // 20 shown, 15 failed in all, but since the baseline only 4 shown: too few.
    assert!(!demoted(usage(20, 15), usage(16, 11)));
    // Since the baseline: 5 shown, 3 failed.
    assert!(demoted(usage(20, 13), usage(15, 10)));
    // Since the baseline: 5 shown, 2 failed.
    assert!(!demoted(usage(20, 12), usage(15, 10)));
    // A baseline ahead of the counters (never written so) is not a demotion.
    assert!(!demoted(usage(5, 5), usage(10, 10)));
}

// ---- stale_stamp --------------------------------------------------------------------------------

#[test]
fn a_stamp_is_stale_when_its_requirement_moved_or_went() {
    let stamps = [stamp(1, 2), stamp(2, 1)];
    let same = BTreeMap::from([(req(1), 2), (req(2), 1)]);
    assert!(!stale_stamp(&stamps, &same));
    let newer = BTreeMap::from([(req(1), 3), (req(2), 1)]);
    assert!(stale_stamp(&stamps, &newer));
    let missing = BTreeMap::from([(req(1), 2)]);
    assert!(stale_stamp(&stamps, &missing), "a deleted requirement");
    let older = BTreeMap::from([(req(1), 1), (req(2), 1)]);
    assert!(
        !stale_stamp(&stamps, &older),
        "only a newer version is stale"
    );
    assert!(
        !stale_stamp(&[], &BTreeMap::new()),
        "no stamps, nothing stale"
    );
}

// ---- judge: active entries -----------------------------------------------------------------------

#[test]
fn a_fresh_active_entry_is_kept() {
    let entry = run_entry();
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Fresh),
        Verdict::Keep
    );
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Unknown),
        Verdict::Keep
    );
}

#[test]
fn an_active_entry_is_flagged_requirement_then_pin_then_usage() {
    let mut entry = run_entry();
    entry.usage = usage(5, 5);
    let moved = BTreeMap::from([(req(1), 2)]);
    assert_eq!(
        verdict(&entry, &moved, PinVerdict::Stale),
        Verdict::Flag(SuspectReason::Requirement)
    );
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Stale),
        Verdict::Flag(SuspectReason::Pin)
    );
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Fresh),
        Verdict::Flag(SuspectReason::Usage)
    );
}

#[test]
fn a_missing_stamp_id_flags_requirement() {
    let entry = run_entry();
    assert_eq!(
        verdict(&entry, &BTreeMap::new(), PinVerdict::Fresh),
        Verdict::Flag(SuspectReason::Requirement)
    );
}

#[test]
fn a_pin_whose_repo_went_is_stale_whatever_the_check_says() {
    let mut entry = run_entry();
    entry.freshness.pin.as_mut().unwrap().repo_id = None;
    for check in [PinVerdict::Fresh, PinVerdict::Unknown, PinVerdict::Stale] {
        assert_eq!(
            verdict(&entry, &current(), check),
            Verdict::Flag(SuspectReason::Pin),
            "{check:?}"
        );
    }
}

#[test]
fn an_unpinned_entry_is_never_flagged_on_the_pin() {
    let mut entry = run_entry();
    entry.freshness.pin = None;
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Stale),
        Verdict::Keep
    );
}

#[test]
fn an_unknown_pin_is_not_stale() {
    let entry = run_entry();
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Unknown),
        Verdict::Keep
    );
}

#[test]
fn a_trusted_entry_is_exempt_from_demotion_only() {
    let mut entry = run_entry();
    entry.freshness.trusted = true;
    entry.usage = usage(5, 5);
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Fresh),
        Verdict::Keep
    );
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Stale),
        Verdict::Flag(SuspectReason::Pin)
    );
    assert_eq!(
        verdict(&entry, &BTreeMap::from([(req(1), 2)]), PinVerdict::Fresh),
        Verdict::Flag(SuspectReason::Requirement)
    );
}

#[test]
fn a_person_entry_is_demoted_like_a_run_entry() {
    let mut entry = run_entry();
    entry.source = MemorySource::Person;
    entry.usage = usage(5, 3);
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Fresh),
        Verdict::Flag(SuspectReason::Usage)
    );
}

#[test]
fn a_closed_entry_is_kept() {
    for state in [MemoryState::Superseded, MemoryState::Retired] {
        let mut entry = run_entry();
        entry.state = state;
        entry.usage = usage(5, 5);
        entry.freshness.suspect = Some(MemorySuspicion {
            reason: SuspectReason::Usage,
            since: at() - TimeDelta::days(365),
        });
        assert_eq!(
            verdict(&entry, &BTreeMap::new(), PinVerdict::Stale),
            Verdict::Keep,
            "{state:?}"
        );
    }
}

// ---- judge: suspect entries ----------------------------------------------------------------------

#[test]
fn a_suspect_run_entry_retires_exactly_at_the_period() {
    let due = suspect(run_entry(), at() - retire_after());
    assert_eq!(
        verdict(&due, &current(), PinVerdict::Fresh),
        Verdict::Retire
    );
    let early = suspect(run_entry(), at() - retire_after() + TimeDelta::seconds(1));
    assert_eq!(
        verdict(&early, &current(), PinVerdict::Stale),
        Verdict::Keep
    );
    let late = suspect(run_entry(), at() - retire_after() - TimeDelta::days(3));
    assert_eq!(
        verdict(&late, &current(), PinVerdict::Fresh),
        Verdict::Retire
    );
}

#[test]
fn a_suspect_entry_is_never_flagged_again() {
    let mut entry = suspect(run_entry(), at());
    entry.usage = usage(5, 5);
    assert_eq!(
        verdict(&entry, &BTreeMap::new(), PinVerdict::Stale),
        Verdict::Keep
    );
}

#[test]
fn trusted_person_and_person_touched_entries_never_retire() {
    let long_ago = at() - retire_after() - TimeDelta::days(100);

    let mut person = suspect(run_entry(), long_ago);
    person.source = MemorySource::Person;
    assert_eq!(
        verdict(&person, &current(), PinVerdict::Fresh),
        Verdict::Keep
    );

    let mut trusted = suspect(run_entry(), long_ago);
    trusted.freshness.trusted = true;
    assert_eq!(
        verdict(&trusted, &current(), PinVerdict::Fresh),
        Verdict::Keep
    );

    let mut touched = suspect(run_entry(), long_ago);
    touched.freshness.person_touched = true;
    assert_eq!(
        verdict(&touched, &current(), PinVerdict::Fresh),
        Verdict::Keep
    );
}

#[test]
fn a_suspect_entry_without_a_suspicion_is_kept() {
    let mut entry = suspect(run_entry(), at() - TimeDelta::days(365));
    entry.freshness.suspect = None;
    assert_eq!(
        verdict(&entry, &current(), PinVerdict::Fresh),
        Verdict::Keep
    );
}
