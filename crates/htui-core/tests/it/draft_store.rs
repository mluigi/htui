//! Runs the draft half of the store conformance suite (MOD-112 M5, plan D1-D8) over `MemStore`.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use htui_core::store::MemStore;
use htui_core::store::draft::conformance::{DRAFT_CASES, run_all_drafts};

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
