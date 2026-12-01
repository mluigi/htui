//! The tests of the store worker: its request loop, its reads, its writes and the offline backends.
#![cfg(test)]

use super::*;
use htui_core::fixtures::{DemoData, demo_data, ids};
use htui_core::model::{BoxId, ItemState, NewItem, OsFamily, Status};
use htui_core::store::MemStore;
use htui_store::{CacheStore, Identity};
use htui_worker::{WaitingReason, WaitingRow};

fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// A worker over a backend that never connects, plus the two channel ends the UI holds.
fn detached(
    backend: Backend,
) -> (
    mpsc::UnboundedSender<RequestEnvelope>,
    mpsc::UnboundedReceiver<ReplyEnvelope>,
    tokio::task::JoinHandle<()>,
) {
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, rep_rx) = mpsc::unbounded_channel();
    let worker = spawn(Started::detached(backend), req_rx, rep_tx);
    (req_tx, rep_rx, worker)
}

/// One request through a spawned worker, and its reply.
async fn round_trip(
    tx: &mpsc::UnboundedSender<RequestEnvelope>,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    request: StoreRequest,
) -> StoreReply {
    tx.send(RequestEnvelope {
        seq: 0,
        origin: Origin::App,
        request,
    })
    .expect("the worker is alive");
    rx.recv().await.expect("the worker answers").reply
}

async fn platform_scope(backend: &Backend) -> Scope {
    let StoreReply::Workspaces(workspaces) = serve(backend, &StoreRequest::Workspaces).await else {
        panic!("workspaces answered with the wrong variant")
    };
    let platform = workspaces
        .iter()
        .find(|w| w.slug == "platform")
        .expect("the demo fixture holds the `platform` workspace");
    Scope::from_workspace(platform)
}

/// A `WS` item minted on Platform's scope row, its run (`workspace_id` `None`, filled by the
/// store, MOD-147 D8) claimed and its first step parked at its gate, as the engine leaves one.
async fn park_a_workspace_gate(store: &MemStore) -> (ItemId, StepId) {
    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
            title: "spans the workspace".to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id;
    let snapshot = store
        .run(ids::RUN_1)
        .await
        .expect("run")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    let at = Utc::now();
    let owner = uuid::Uuid::now_v7();
    let run = store
        .create_run(htui_core::model::NewRun {
            id: htui_core::model::RunId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            item_id: item,
            mode: htui_core::model::RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: serde_json::from_value(snapshot).expect("RUN_1's snapshot"),
            repo_scope: Vec::new(),
            queued_at: at,
            batch_id: None,
            workspace_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("create_run")
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, chrono::TimeDelta::minutes(30))
            .await
            .expect("claim_run"),
        htui_core::model::Claim::Admitted
    );
    let step = store
        .create_step(htui_core::model::NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: htui_core::model::StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create_step")
        .id;
    assert!(
        store
            .transition_step(
                step,
                htui_core::model::StepStatus::Pending,
                htui_core::model::StepStatus::Running,
                at
            )
            .await
            .expect("transition_step")
    );
    assert_eq!(
        store
            .park_step(htui_core::store::StepFence::Lease(owner), step)
            .await
            .expect("park_step"),
        htui_core::store::ParkOutcome::Parked
    );
    (item, step)
}

/// One `info` worker line from `htui::worker`.
fn worker_line(text: &str) -> htui_core::model::NewWorkerLog {
    htui_core::model::NewWorkerLog {
        logged_at: Utc::now(),
        level: htui_core::model::WorkerLogLevel::Info,
        target: "htui::worker".to_owned(),
        text: text.to_owned(),
    }
}

/// One activity event of `kind` on `HTUI_FEAT_2` (blocked in the fixture, so an
/// [`ActivityKind::Unblock`](htui_core::model::ActivityKind::Unblock) one is pinned).
fn feat_2_event(kind: htui_core::model::ActivityKind) -> htui_core::model::ActivityEvent {
    htui_core::model::ActivityEvent {
        id: 0,
        at: Utc::now(),
        kind,
        workspace: Some(ids::WORKSPACE_PLATFORM),
        project: Some(ids::PROJECT_HTUI),
        project_slug: "htui".to_owned(),
        item: Some(ids::HTUI_FEAT_2),
        item_key: Some("FEAT-2".to_owned()),
        run: None,
        chat: false,
        step: None,
        step_name: None,
        permission: None,
        text: String::new(),
    }
}

/// A scope for the tool host tests below: no item, no fence, the ACP transport.
fn tool_scope() -> htui_orch::tools::ToolScope {
    htui_orch::tools::ToolScope {
        run_id: htui_core::model::RunId::new(),
        step_id: StepId::new(),
        project_id: ids::PROJECT_HTUI,
        workspace_id: None,
        item_id: None,
        box_id: ids::BOX,
        work_box_id: ids::BOX,
        user: ids::USER,
        fence: htui_core::store::StepFence::Unleased,
        output_kind: None,
        hostname: htui_core::prompt::render::HostnameLine::Omitted,
        command_queue: false,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: htui_core::model::Transport::Acp,
        toolbox_writes: false,
        coordinator: None,
    }
}

mod agent_requests;
mod live_relay;
mod loop_basics;
mod offline;
mod queue_requests;
mod refresher;
mod request_names;
mod retention_and_state;
mod runtime_requests;
mod serve_reads;
mod step_reads;
mod tool_host;
mod waiting;
