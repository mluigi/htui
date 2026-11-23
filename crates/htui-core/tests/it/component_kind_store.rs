//! Runs the component catalogue half of the store conformance suite (MOD-117 M1, plan D4-D11)
//! over `MemStore`, seeded as Postgres is at connect.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use htui_core::store::MemStore;
use htui_core::store::component_kind::conformance::{
    COMPONENT_KIND_CASES, run_all_component_kinds,
};

#[tokio::test]
async fn component_kind_cases_pass_on_mem_store() {
    run_all_component_kinds(|| async { MemStore::demo() }).await;
}

#[test]
fn component_kind_case_list_is_ten() {
    assert_eq!(
        COMPONENT_KIND_CASES.len(),
        10,
        "MOD-117 M1's ten component catalogue cases"
    );
    assert_eq!(
        COMPONENT_KIND_CASES.iter().collect::<BTreeSet<_>>().len(),
        COMPONENT_KIND_CASES.len(),
        "MOD-117 M1's ten component catalogue cases: every name is unique"
    );
}
