//! MOD-44 M3 T7 (plan P46): the target cascade the pre-enqueue tag filters read.
//!
//! [`target_boxes`] answers, per item, the box its work runs on: `runs_on` of the target
//! `enqueue_with` would resolve. Each level case sets one level of the cascade to
//! [`FakeOrchestrator::driven`]'s `docker` target (bound to a child box of this one) and compares
//! the answer with the `target_box_id` an engine's `enqueue` records for the same item and
//! workspace.

use std::collections::BTreeMap;
use std::sync::Mutex;

use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, Item, ItemId, ItemPatch, Project, ProjectId, RunMode, RunStatus, SnapshotCandidate,
    TargetBinding, TargetId, TargetKind, WorkspaceId,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{
    CasOutcome, MemStore, ReadStore as _, Result as StoreResult, WriteStore as _,
};
use htui_orch::engine::{DeadWalks, Engine, EngineParts, FirstCandidate, SessionKey};
use htui_orch::fake::{FakeIsolator, FakeOrchestrator, FakeVerifier};
use htui_orch::isolate::Clock as _;
use htui_orch::secrets::RunSecrets;
use htui_orch::target::resolve::{cascade, target_boxes};

/// The demo with `RUN_2` cancelled, so `FEAT-3` is startable, and the driven `docker` target
/// seeded: answers the orchestrator, the child box and the target.
async fn fixture() -> (FakeOrchestrator, BoxId, TargetId) {
    let orch = FakeOrchestrator::demo();
    orch.store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, orch.clock.now())
        .await
        .expect("the seeded run is queued and cancellable");
    let (child, docker) = orch.driven().await;
    (orch, child, docker)
}

/// The box `enqueue` records for `item` started from `workspace`, through an engine over `orch`
/// whose runnable set is every kind.
async fn enqueued_on(
    orch: &FakeOrchestrator,
    item: ItemId,
    workspace: Option<WorkspaceId>,
) -> BoxId {
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| orch.driver_for_key(key);
    let scrubber = MinimalScrubber::new([]);
    let secrets = RunSecrets::none();
    let dead_walks = DeadWalks::new();
    let isolator = FakeIsolator::new();
    let verifier = FakeVerifier::new();
    let app = orch
        .store
        .app_settings()
        .await
        .expect("MemStore never fails a read");
    let box_profile = orch
        .store
        .box_profile(orch.box_id())
        .await
        .expect("MemStore never fails a read")
        .expect("the demo fixture seeds this box");
    let engine = Engine::new(EngineParts {
        store: &orch.store,
        graphs: &graphs,
        isolator: &isolator,
        verifier: &verifier,
        clock: &orch.clock,
        selector: &FirstCandidate,
        sink: orch,
        driver: &driver,
        policy: &htui_orch::ask_policy,
        control: &htui_orch::never_cancelled,
        scrubber: &scrubber,
        secrets: &secrets,
        app,
        box_profile,
        box_id: orch.box_id(),
        owner: orch.owner(),
        dead_walks: &dead_walks,
        user: orch.user(),
        tails: htui_orch::Tails::Walk,
        tools: None,
        targets: None,
    })
    .with_runnable_kinds(TargetKind::ALL);
    let run = Box::pin(engine.enqueue(item, RunMode::Manual, None, workspace))
        .await
        .expect("the item enqueues");
    orch.store
        .run(run)
        .await
        .expect("MemStore never fails a read")
        .expect("enqueue wrote the run")
        .target_box_id
}

/// What [`target_boxes`] answers for `item` alone, started from `workspace`.
async fn resolved_on(
    orch: &FakeOrchestrator,
    item: ItemId,
    workspace: Option<WorkspaceId>,
) -> BoxId {
    let app = orch
        .store
        .app_settings()
        .await
        .expect("MemStore never fails a read");
    let boxes = target_boxes(
        &orch.store,
        &orch.graphs(),
        &app,
        orch.box_id(),
        workspace,
        &[item],
    )
    .await
    .expect("the resolver answers");
    assert_eq!(boxes.len(), 1, "one answer per item: {boxes:?}");
    boxes[&item]
}

/// Sets `project`'s target at its current `updated_at`.
async fn set_project_target(store: &MemStore, project: ProjectId, target: TargetId) {
    let row = store
        .project(project)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the project");
    let set = store
        .set_project_target(project, row.updated_at, Some(target))
        .await
        .expect("the project accepts the target");
    assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
}

/// P46: for every level of the cascade, set alone, `target_boxes` answers the box `enqueue`
/// records for the same item and workspace; with no level set, this box.
#[tokio::test]
async fn every_level_answers_the_box_enqueue_records() {
    let platform = Some(ids::WORKSPACE_PLATFORM);
    // (level, the workspace the start is made from)
    let levels: [(&str, Option<WorkspaceId>); 6] = [
        ("item", None),
        ("workflow", None),
        ("project", platform),
        ("workspace", platform),
        ("settings", None),
        ("none", platform),
    ];
    for (level, workspace) in levels {
        let (orch, child, docker) = fixture().await;
        match level {
            "item" => {
                let row = orch.item(ids::HTUI_FEAT_3).await;
                orch.store
                    .update_item(
                        row.id,
                        row.version,
                        ItemPatch {
                            target_id: Some(Some(docker)),
                            author_id: row.created_by,
                            reason: "a test's target".to_owned(),
                            ..ItemPatch::default()
                        },
                    )
                    .await
                    .expect("the item's version is current");
            }
            "workflow" => {
                let graph = orch
                    .store
                    .resolve_graph(ids::HTUI_FEAT_3)
                    .await
                    .expect("MemStore never fails a read")
                    .expect("FEAT-3 resolves to a graph")
                    .graph;
                let set = orch
                    .store
                    .set_graph_target(graph.id, graph.updated_at, Some(docker))
                    .await
                    .expect("the graph accepts the target");
                assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
            }
            "project" => set_project_target(&orch.store, ids::PROJECT_HTUI, docker).await,
            "workspace" => {
                set_project_target(&orch.store, ids::PROJECT_SCOPE_PLATFORM, docker).await;
            }
            "settings" => {
                let set = orch
                    .store
                    .set_default_target(Some(docker), None)
                    .await
                    .expect("the default is set");
                assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
            }
            _ => {}
        }
        let resolved = resolved_on(&orch, ids::HTUI_FEAT_3, workspace).await;
        let expected = if level == "none" {
            orch.box_id()
        } else {
            child
        };
        assert_eq!(resolved, expected, "{level}: the box the work runs on");
        assert_eq!(
            enqueued_on(&orch, ids::HTUI_FEAT_3, workspace).await,
            resolved,
            "{level}: what enqueue records"
        );
    }
}

/// P46: without a workspace the scope row's level is skipped, as `enqueue` skips it.
#[tokio::test]
async fn the_workspace_level_needs_a_workspace() {
    let (orch, _, docker) = fixture().await;
    set_project_target(&orch.store, ids::PROJECT_SCOPE_PLATFORM, docker).await;
    assert_eq!(
        resolved_on(&orch, ids::HTUI_FEAT_3, None).await,
        orch.box_id()
    );
    assert_eq!(
        enqueued_on(&orch, ids::HTUI_FEAT_3, None).await,
        orch.box_id()
    );
}

/// P46: a `docker` target bound to a child box answers the child, and `cascade` names the level.
#[tokio::test]
async fn a_docker_target_bound_to_a_child_answers_the_child() {
    let (orch, child, docker) = fixture().await;
    set_project_target(&orch.store, ids::PROJECT_HTUI, docker).await;
    let item = orch.item(ids::HTUI_FEAT_3).await;
    let project = orch
        .store
        .project(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the project");
    let app = orch
        .store
        .app_settings()
        .await
        .expect("MemStore never fails a read");
    let chosen = cascade(&orch.store, &app, &item, &project, None, None)
        .await
        .expect("the cascade reads");
    assert_eq!(
        (chosen.target, chosen.source),
        (docker, htui_core::model::TargetSource::Project)
    );
    assert_eq!(resolved_on(&orch, ids::HTUI_FEAT_3, None).await, child);
}

/// [`TargetReads`](htui_orch::target::resolve::TargetReads) over a `MemStore` that counts its `target_binding` reads by target.
struct Counting {
    store: MemStore,
    bindings: Mutex<BTreeMap<TargetId, usize>>,
}

impl htui_orch::target::resolve::TargetReads for Counting {
    async fn item(&self, id: ItemId) -> StoreResult<Option<Item>> {
        htui_core::store::ReadStore::item(&self.store, id).await
    }

    async fn project(&self, id: ProjectId) -> StoreResult<Option<Project>> {
        htui_core::store::ReadStore::project(&self.store, id).await
    }

    async fn scope_project(&self, workspace: WorkspaceId) -> StoreResult<Option<ProjectId>> {
        htui_core::store::WorkerStore::scope_project(&self.store, workspace).await
    }

    async fn target_binding(&self, id: TargetId) -> StoreResult<Option<TargetBinding>> {
        *self
            .bindings
            .lock()
            .expect("no case panics holding the count")
            .entry(id)
            .or_default() += 1;
        htui_core::store::WorkerStore::target_binding(&self.store, id).await
    }
}

/// P46: a backlog of local items answers this box, and the local target's binding is read once.
#[tokio::test]
async fn a_backlog_of_local_items_reads_the_local_binding_once() {
    let orch = FakeOrchestrator::demo();
    let items = [
        ids::HTUI_ANA_1,
        ids::HTUI_ANA_2,
        ids::HTUI_FEAT_3,
        ids::AGY_FEAT_1,
        ids::AGY_FIX_1,
    ];
    let counting = Counting {
        store: orch.store.clone(),
        bindings: Mutex::default(),
    };
    let app = orch
        .store
        .app_settings()
        .await
        .expect("MemStore never fails a read");
    let boxes = target_boxes(
        &counting,
        &orch.graphs(),
        &app,
        orch.box_id(),
        Some(ids::WORKSPACE_PLATFORM),
        &items,
    )
    .await
    .expect("the resolver answers");
    assert_eq!(
        boxes,
        items
            .iter()
            .map(|item| (*item, orch.box_id()))
            .collect::<BTreeMap<_, _>>()
    );
    assert_eq!(
        *counting.bindings.lock().expect("no case panics"),
        BTreeMap::from([(htui_core::seed::LOCAL_TARGET_ID, 1)]),
        "one binding read for the whole backlog"
    );
}

/// P46: an item the cascade cannot read (here, one no row has) answers this box.
#[tokio::test]
async fn an_unreadable_item_answers_here() {
    let (orch, child, docker) = fixture().await;
    set_project_target(&orch.store, ids::PROJECT_HTUI, docker).await;
    let gone = ItemId::new();
    let app = orch
        .store
        .app_settings()
        .await
        .expect("MemStore never fails a read");
    let boxes = target_boxes(
        &orch.store,
        &orch.graphs(),
        &app,
        orch.box_id(),
        None,
        &[gone, ids::HTUI_FEAT_3],
    )
    .await
    .expect("the resolver answers");
    assert_eq!(
        boxes,
        BTreeMap::from([(gone, orch.box_id()), (ids::HTUI_FEAT_3, child)])
    );
}
