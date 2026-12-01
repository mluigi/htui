//! Runs the [`ServerStore`](htui_core::store::ServerStore) conformance suite (MOD-47 M1) over `MemStore`.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use htui_core::store::MemStore;
use htui_core::store::server::conformance::{
    LIVE_TICKET_CASES, SERVER_CASES, run_all_live_tickets, run_all_server,
};

#[tokio::test]
async fn server_cases_pass_on_mem_store() {
    run_all_server(|| async { MemStore::demo() }).await;
}

#[test]
fn server_case_list_has_unique_names() {
    assert_eq!(SERVER_CASES.len(), 17);
    assert_eq!(
        SERVER_CASES.iter().collect::<BTreeSet<_>>().len(),
        SERVER_CASES.len()
    );
}

#[tokio::test]
async fn live_ticket_cases_pass_on_mem_store() {
    run_all_live_tickets(|| async { MemStore::demo() }).await;
}

#[test]
fn live_ticket_case_list_has_unique_names() {
    assert_eq!(LIVE_TICKET_CASES.len(), 5);
    assert_eq!(
        LIVE_TICKET_CASES.iter().collect::<BTreeSet<_>>().len(),
        LIVE_TICKET_CASES.len()
    );
}
