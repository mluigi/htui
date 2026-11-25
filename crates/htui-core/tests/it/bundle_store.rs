//! Runs the tools half of the store conformance suite (MOD-128 M1, plan D5-D8) over `MemStore`.
//! The demo store starts seeded with the tools catalogue; every case seeds it again, a no-op
//! there, so a store the factory hands over unseeded runs the same cases.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use htui_core::store::MemStore;
use htui_core::store::bundle::conformance::{BUNDLE_CASES, run_all_bundles};

#[tokio::test]
async fn bundle_cases_pass_on_mem_store() {
    run_all_bundles(|| async { MemStore::demo() }).await;
}

#[test]
fn bundle_case_list_is_eleven() {
    assert_eq!(BUNDLE_CASES.len(), 11, "MOD-128 M1's eleven tools cases");
    assert_eq!(
        BUNDLE_CASES.iter().collect::<BTreeSet<_>>().len(),
        BUNDLE_CASES.len(),
        "MOD-128 M1's eleven tools cases: every name is unique"
    );
}
