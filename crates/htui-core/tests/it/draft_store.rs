//! Runs the draft half of the store conformance suite (MOD-112 M5, plan D1-D8) and the requirement
//! draft half (MOD-118 M4, plan D2-D9) over `MemStore`.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use htui_core::store::MemStore;
use htui_core::store::draft::conformance::{DRAFT_CASES, run_all_drafts};
use htui_core::store::draft::requirement_conformance::{
    REQUIREMENT_DRAFT_CASES, run_all_requirement_drafts,
};

#[tokio::test]
async fn draft_cases_pass_on_mem_store() {
    run_all_drafts(|| async { MemStore::demo() }).await;
}

#[test]
fn draft_case_list_is_thirteen() {
    assert_eq!(
        DRAFT_CASES.len(),
        13,
        "MOD-112 M5's eleven draft cases and MOD-135 M3's two"
    );
    assert_eq!(
        DRAFT_CASES.iter().collect::<BTreeSet<_>>().len(),
        DRAFT_CASES.len(),
        "MOD-112 M5's eleven draft cases and MOD-135 M3's two: every name is unique"
    );
}

#[tokio::test]
async fn requirement_draft_cases_pass_on_mem_store() {
    run_all_requirement_drafts(|| async { MemStore::demo() }).await;
}

#[test]
fn requirement_draft_case_list_is_twenty_two() {
    assert_eq!(
        REQUIREMENT_DRAFT_CASES.len(),
        22,
        "MOD-118 M4 T1's twenty cases and the two the kept-parts accept added"
    );
    assert_eq!(
        REQUIREMENT_DRAFT_CASES
            .iter()
            .collect::<BTreeSet<_>>()
            .len(),
        REQUIREMENT_DRAFT_CASES.len(),
        "every requirement draft case name is unique"
    );
    assert!(
        REQUIREMENT_DRAFT_CASES
            .iter()
            .all(|name| !DRAFT_CASES.contains(name)),
        "no requirement draft case shares a name with an item draft case"
    );
}
