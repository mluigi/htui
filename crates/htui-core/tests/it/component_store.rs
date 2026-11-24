//! Runs the workspace components half of the store conformance suite (MOD-117 M2, plan D2-D7)
//! over `MemStore`, the demo fixture with the bundled catalogue applied.
#![cfg(feature = "test-support")]

use std::collections::BTreeSet;

use chrono::Utc;
use htui_core::fixtures::ids;
use htui_core::model::WorkspaceBoxPath;
use htui_core::store::component::ComponentStore;
use htui_core::store::component::conformance::{COMPONENT_CASES, run_all_components};
use htui_core::store::{MemStore, WorkerStore, WriteStore};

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

/// MOD-117 M3 (plan D9): the engine reads a workspace's components and this box's folder through
/// `WorkerStore`. Both by path: method syntax under `WorkerStore` and `ComponentStore` (or
/// `WriteStore`) together is ambiguous (E0034).
#[tokio::test]
async fn worker_store_reads_box_paths_and_components() {
    let store = MemStore::demo();
    let workspace = ids::WORKSPACE_PLATFORM;
    assert!(
        WorkerStore::workspace_box_paths(&store, workspace)
            .await
            .expect("a read")
            .is_empty(),
        "the demo roots no workspace by a row"
    );
    WriteStore::upsert_workspace_box_path(
        &store,
        &WorkspaceBoxPath {
            workspace_id: workspace,
            box_id: ids::BOX,
            folder_path: "/srv/platform".to_owned(),
            updated_at: Utc::now(),
        },
    )
    .await
    .expect("a write");
    let paths = WorkerStore::workspace_box_paths(&store, workspace)
        .await
        .expect("a read");
    assert_eq!(
        paths
            .iter()
            .map(|row| (row.box_id, row.folder_path.as_str()))
            .collect::<Vec<_>>(),
        vec![(ids::BOX, "/srv/platform")],
        "WriteStore's rows, forwarded"
    );
    let set = ComponentStore::workspace_components(&store, workspace)
        .await
        .expect("a read");
    assert_eq!(set.workspace_id, workspace);
    let rows = component_set(&store, workspace).await;
    assert_eq!(rows, set, "reached through the `WorkerStore` bound");
}

/// The engine's view: `S: WorkerStore` alone reaches `ComponentStore` (the supertrait).
async fn component_set<S: WorkerStore>(
    store: &S,
    workspace: htui_core::model::WorkspaceId,
) -> htui_core::model::WorkspaceComponents {
    ComponentStore::workspace_components(store, workspace)
        .await
        .expect("a read")
}
