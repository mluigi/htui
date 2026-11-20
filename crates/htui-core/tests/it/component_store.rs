//! Runs the workspace components half of the store conformance suite (MOD-117 M2, plan D2-D7)
//! over `MemStore`, the demo fixture with the bundled catalogue applied.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use htui_core::store::MemStore;
use htui_core::store::component::conformance::{COMPONENT_CASES, run_all_components};

#[tokio::test]
async fn component_cases_pass_on_mem_store() {
    run_all_components(|| async { MemStore::demo() }).await;
}

#[test]
fn component_case_list_is_thirteen() {
    assert_eq!(
        COMPONENT_CASES.len(),
        13,
        "MOD-117 M2's thirteen workspace component cases"
    );
    assert_eq!(
        COMPONENT_CASES.iter().collect::<BTreeSet<_>>().len(),
        COMPONENT_CASES.len(),
        "MOD-117 M2's thirteen workspace component cases: every name is unique"
    );
}
