//! Runs the tools half of the store conformance suite (MOD-128 M1, plan D5-D8) over `MemStore`.
//! The demo store is not seeded with the tools catalogue yet; every case seeds it first.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use htui_core::store::MemStore;
use htui_core::store::bundle::conformance::{BUNDLE_CASES, run_all_bundles};

#[tokio::test]
async fn bundle_cases_pass_on_mem_store() {
    run_all_bundles(|| async { MemStore::demo() }).await;
}

#[test]
fn bundle_case_list_is_ten() {
    assert_eq!(BUNDLE_CASES.len(), 10, "MOD-128 M1's ten tools cases");
    assert_eq!(
        BUNDLE_CASES.iter().collect::<BTreeSet<_>>().len(),
        BUNDLE_CASES.len(),
        "MOD-128 M1's ten tools cases: every name is unique"
    );
}
