//! Refusals and rules for memory entries and run memory stamps.

use super::*;

// ---- MOD-163: the memory writers' refusals (plan D4, D6) ----

/// Plan D4: a live entry of the same project already holds this folded subject. `subject` is
/// **that entry's** stored subject, and `existing` its id, so both stores spell the refusal alike
/// and M3 can offer "edit it, or replace it".
#[must_use]
pub fn memory_subject_taken(subject: &str, existing: MemoryEntryId) -> String {
    format!("memory subject `{subject}` is taken by live entry {existing}")
}

/// Plan D6: only a live (`active | suspect`) entry is amended, retired or superseded.
#[must_use]
pub fn memory_entry_closed(id: MemoryEntryId, state: MemoryState) -> String {
    format!("memory entry {id} is `{state}`; only an active or suspect entry changes")
}

/// MOD-164 D4: [`WriteStore::write_run_memory`] writes for a run's capture stage only (`role =
/// stage`, `node_key = capture`); MOD-166 M2 D5 admits the revalidate stage (`node_key =
/// revalidate`) too, and the code word, a stable one so the engine can tell it apart, is kept
/// as it was.
pub const MEMORY_NEEDS_A_CAPTURE_STEP: &str = "memory_needs_a_capture_step";

/// MOD-166 M2 D4: [`WriteStore::revalidate_memory_entry`] answers for a run's revalidate stage
/// only (`role = stage`, `node_key = revalidate`). A stable code word.
pub const MEMORY_NEEDS_A_REVALIDATE_STEP: &str = "memory_needs_a_revalidate_step";

/// MOD-166 M2 D3, D5: [`WriteStore::write_run_memory`] with
/// [`NewRunMemory::supersedes`](crate::model::NewRunMemory::supersedes) `Some((id, version))`
/// found the subject's live holder is not `id` at `version` (it moved on, it was retired or
/// superseded, or there is none), so the amend writes nothing. A stable code word.
pub const MEMORY_SUPERSEDE_MOVED: &str = "memory_supersede_moved";

/// MOD-166 M2 D4: [`WriteStore::revalidate_memory_entry`] retires, or declines, a `suspect`
/// entry only. A stable code word.
pub const MEMORY_ENTRY_NOT_SUSPECT: &str = "memory_entry_not_suspect";

/// MOD-166 M2 D4 (D3's person rule, plan addition D4): [`WriteStore::revalidate_memory_entry`]
/// never retires a person's entry, a person-touched one or a trusted one, since that is a
/// person's call ([`memory_model_retirable`]). A stable code word.
pub const MEMORY_NOT_MODEL_RETIRABLE: &str = "memory_not_model_retirable";

/// MOD-164 D4 (review L4): a run's entry rests on quotes of its own run.
/// [`WriteStore::write_run_memory`] refuses an empty `evidence.citations` and a citation whose
/// `step_id` is not a step of the capture step's run. A stable code word, as
/// [`MEMORY_NEEDS_A_CAPTURE_STEP`].
pub const MEMORY_EVIDENCE_OUTSIDE_THE_RUN: &str = "memory_evidence_outside_the_run";

/// MOD-166 D4: [`WriteStore::flag_memory_suspect`] doubts an `active` entry only. A stable
/// code word.
pub const MEMORY_ENTRY_NOT_ACTIVE: &str = "memory_entry_not_active";

/// MOD-166 D4, D5 (review L7): [`WriteStore::flag_memory_suspect`] never doubts a trusted entry
/// for its usage, since trust exempts an entry from demotion. A stable code word.
pub const MEMORY_ENTRY_TRUSTED: &str = "memory_entry_trusted";

/// MOD-166 D4, D5: [`WriteStore::auto_retire_memory`] retires only a `suspect`, run-written
/// entry no person trusted or touched, suspect for at least the period. A stable code word.
pub const MEMORY_NOT_AUTO_RETIRABLE: &str = "memory_not_auto_retirable";

/// MOD-166 D4: [`WriteStore::reconfirm_memory_entry`] moves the commit of a pin the entry has;
/// an unpinned entry is refused. A stable code word.
pub const MEMORY_ENTRY_HAS_NO_PIN: &str = "memory_entry_has_no_pin";

/// MOD-166 D4 step 3a: [`WriteStore::write_run_memory`]'s pin has a blank commit, no path, more
/// than [`MEMORY_PIN_PATHS_MAX`](crate::model::MEMORY_PIN_PATHS_MAX) paths, a repeated path, or a
/// path [`normalise_pin_path`](crate::model::normalise_pin_path) refuses or changes; or
/// [`WriteStore::reconfirm_memory_entry`]'s commit is blank. A stable code word.
pub const MEMORY_PIN_REFUSED: &str = "memory_pin_refused";

/// MOD-166 D4 step 3a: [`WriteStore::write_run_memory`]'s pin names a repo that is not the run's
/// project's. A stable code word.
pub const MEMORY_PIN_OUTSIDE_THE_PROJECT: &str = "memory_pin_outside_the_project";

/// MOD-166 M3 D3, D4: [`WriteStore::set_memory_facts`] sets the pin and keys of a person's entry
/// only; a run's entry keeps the pin and keys its run wrote. A stable code word.
pub const MEMORY_FACTS_PERSON_ONLY: &str = "memory_facts_person_only";

/// MOD-166 M3 D3: [`WriteStore::set_memory_facts`] names more than
/// [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) distinct requirement keys.
#[must_use]
pub fn memory_stamps_too_many() -> String {
    format!(
        "a memory entry rests on at most {} requirements",
        crate::model::MEMORY_STAMPS_MAX
    )
}

/// MOD-166 M3 D3: [`WriteStore::set_memory_facts`] names `key`, which no requirement of the
/// entry's project has.
#[must_use]
pub fn memory_stamp_unknown(key: &str) -> String {
    format!("no requirement of this project has the key `{key}`")
}

/// MOD-166 M3 D3: [`WriteStore::set_memory_facts`]'s keys, each trimmed, a blank one and a
/// repeat dropped, in the order named; more than
/// [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) distinct is
/// [`memory_stamps_too_many`]'s refusal, answered as soon as the count passes the bound (R1a L3:
/// a huge list costs no more than the bound's worth of comparisons per key). Shared so the two
/// stores cannot disagree.
///
/// # Errors
/// [`memory_stamps_too_many`]'s text, for the caller to wrap as a `Constraint`.
pub fn memory_fact_keys(raw: &[String]) -> core::result::Result<Vec<String>, String> {
    let mut keys: Vec<String> = Vec::new();
    for key in raw.iter().map(|key| key.trim()) {
        if key.is_empty() || keys.iter().any(|kept| kept == key) {
            continue;
        }
        if keys.len() == crate::model::MEMORY_STAMPS_MAX {
            return Err(memory_stamps_too_many());
        }
        keys.push(key.to_owned());
    }
    Ok(keys)
}

/// MOD-166 D4 step 3a: whether `pin`'s commit and paths are well-formed for a run's write: a
/// non-blank commit ([`memory_pin_commit`]), 1 to
/// [`MEMORY_PIN_PATHS_MAX`](crate::model::MEMORY_PIN_PATHS_MAX) distinct paths, each a fixed
/// point of [`normalise_pin_path`](crate::model::normalise_pin_path). Shared so the two stores
/// cannot disagree.
#[must_use]
pub fn memory_pin_is_well_formed(pin: &crate::model::NewMemoryPin) -> bool {
    memory_pin_commit(&pin.commit).is_some()
        && (1..=crate::model::MEMORY_PIN_PATHS_MAX).contains(&pin.paths.len())
        && pin.paths.iter().enumerate().all(|(at, path)| {
            crate::model::normalise_pin_path(path).as_deref() == Some(path.as_str())
                && !pin.paths[..at].contains(path)
        })
}

/// MOD-166 D4 (review M3): `raw` as a pin's commit, trimmed, or `None` when it is blank. Every
/// write path stores a pin's commit through it ([`WriteStore::write_run_memory`],
/// [`WriteStore::reconfirm_memory_entry`]). Shared so the two stores cannot disagree.
#[must_use]
pub fn memory_pin_commit(raw: &str) -> Option<&str> {
    let commit = raw.trim();
    (!commit.is_empty()).then_some(commit)
}

/// MOD-166 D4, D5, Q4: whether the freshness sweep may retire `head` at `at` after `period`:
/// a `suspect`, run-written entry no person trusted or touched, suspect since at least
/// `period` before `at`. Shared so the two stores cannot disagree.
#[must_use]
pub fn memory_auto_retirable(head: &MemoryEntry, period: TimeDelta, at: DateTime<Utc>) -> bool {
    head.state == MemoryState::Suspect
        && head.source == MemorySource::Run
        && !head.freshness.trusted
        && !head.freshness.person_touched
        && head.freshness.suspect.is_some_and(|suspicion| {
            suspicion
                .since
                .checked_add_signed(period)
                .is_some_and(|due| due <= at)
        })
}

/// MOD-166 M2 D4: whether a re-validation turn may retire `head`: a `run`-written entry no person
/// touched or trusted. (A trust mark touches the entry, but the rule names both.) Shared so the
/// two stores cannot disagree.
#[must_use]
pub fn memory_model_retirable(head: &MemoryEntry) -> bool {
    head.source == MemorySource::Run && !head.freshness.person_touched && !head.freshness.trusted
}

/// MOD-166 M2 A2: `stamps` ([`run_memory_stamps`]'s) followed by `carried`, the requirements an
/// amended entry rested on, each at its current key and version, in the order the capture named
/// them. A carried stamp whose requirement or key `stamps` already holds, and a repeat, are
/// dropped, and at most [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) are kept. Shared so
/// the two stores cannot disagree.
#[must_use]
pub fn run_memory_carried_stamps(
    mut stamps: Vec<crate::model::RequirementStamp>,
    carried: &[crate::model::RequirementStamp],
) -> Vec<crate::model::RequirementStamp> {
    for stamp in carried {
        if stamps.len() >= crate::model::MEMORY_STAMPS_MAX {
            break;
        }
        if stamps
            .iter()
            .any(|kept| kept.requirement_id == stamp.requirement_id || kept.key == stamp.key)
        {
            continue;
        }
        stamps.push(stamp.clone());
    }
    stamps
}

/// MOD-166 D4 step 3b: the stamps a run's entry carries. `requested` are the capture's keys,
/// `cited` the requirements the run's item cites live, at their current key and version (a
/// requirement cited twice, under two kinds, may appear twice). Kept in `requested`'s order: a
/// key no cited requirement has, a key two distinct cited requirements share, and a repeat of a
/// key already kept are dropped, and at most [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX)
/// are kept. Shared so the two stores cannot disagree.
#[must_use]
pub fn run_memory_stamps(
    requested: &[String],
    cited: &[crate::model::RequirementStamp],
) -> Vec<crate::model::RequirementStamp> {
    let mut stamps: Vec<crate::model::RequirementStamp> = Vec::new();
    for key in requested {
        if stamps.len() == crate::model::MEMORY_STAMPS_MAX {
            break;
        }
        if stamps.iter().any(|kept| &kept.key == key) {
            continue;
        }
        let mut matching = cited.iter().filter(|row| &row.key == key);
        let Some(first) = matching.next() else {
            continue;
        };
        if matching.any(|other| other.requirement_id != first.requirement_id) {
            continue;
        }
        stamps.push(first.clone());
    }
    stamps
}

/// MOD-164 D4 (review M1), MOD-166 D3: whether a live entry holding a capture write's subject is
/// a person's, so the run leaves it alone ([`RunMemoryWrite::PersonHolds`]). A `person` entry
/// is; so is a `run` entry a person amended, re-confirmed or trusted (`person_touched`), since
/// the text is theirs now. The version no longer tells: the freshness sweep writes revisions too,
/// so a run entry it flagged sits past version 1 untouched by any person. Shared so the two
/// stores cannot disagree.
#[must_use]
pub fn run_memory_held_by_a_person(source: MemorySource, person_touched: bool) -> bool {
    source == MemorySource::Person || person_touched
}
