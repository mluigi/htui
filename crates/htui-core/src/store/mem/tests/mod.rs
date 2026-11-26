//! Unit tests of `MemStore`, by topic.
#![cfg(all(test, feature = "test-support"))]

use std::sync::Arc;

use super::{FollowUpPayload, MemStore};
use crate::clock::{Clock as _, TestClock};
use crate::fixtures::ids;
use crate::model::{ACTIVITY_PAGE, ActivityClass, ActivityEvent, ActivityKind};
use crate::model::{
    AgentBox, AgentId, AnswerOutcome, BatchClose, BoxId, BoxProbe, CancelRequest, ChatRunSpec,
    CitationKind, Claim, CommandRunId, CommandRunStatus, DocumentId, FOLLOW_UP_SESSION_ENDED,
    FollowUpRequest, FollowUpSettle, FollowUpText, FollowUpWindow, GateOutcome, GraphSnapshot,
    Isolation, ItemId, ItemKindPatch, NewCommandRun, NewDocument, NewFollowUp, NewItem, NewNote,
    NewProject, NewRepo, NewRequirement, NewRequirementArea, NewRun, NewRunStep, NoteId,
    OpenPermission, OverlapRule, PermissionId, PhaseAgent, Priority, ProbedTool, ProjectId,
    ProjectPatch, RelayOption, RelayOptionKind, RelaySessionId, RepoId, RequirementAreaId,
    RequirementId, RequirementPatch, RequirementUpdate, Resolution, RunCommand, RunCommandKind,
    RunCommandStatus, RunId, RunKind, RunMode, RunStatus, RunStepCommit, RunStepTree, Scope,
    SettleOutcome, SnapshotGraph, SnapshotSettings, Status, StepId, StepOutcome, StepRole,
    StepStatus, TIMESTAMPTZ_DIGITS, UserId, VerifyOutcome, executor_scrub_refusal,
};
use crate::model::{EdgeId, EdgeKind, GraphScope, PhasePart, StepGraphEdge};
use crate::model::{ResolveScope, Vcs};
use crate::prompt::settings::SettingKey;
use crate::prompt::{DEFAULT_TEMPLATES, body_of};
use crate::store::ActivityStore as _;
use crate::store::error::StoreError;
use crate::store::{
    CasOutcome, DeleteTarget, ReadStore as _, SettingRung, StepFence, WriteStore as _,
};
use chrono::{SubsecRound as _, TimeDelta, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

fn graph_run(item: ItemId, project: ProjectId, scope: Vec<RepoId>) -> NewRun {
    NewRun {
        workspace_id: None,
        id: RunId::new(),
        project_id: project,
        item_id: item,
        mode: RunMode::Manual,
        target_box_id: ids::BOX,
        executing_box_id: None,
        started_by: ids::USER,
        graph_snapshot: test_snapshot(),
        repo_scope: scope,
        queued_at: Utc::now(),
        batch_id: None,
        target: None,
        parent_run_id: None,
        parent_step_id: None,
    }
}

fn new_step(run: RunId, position: i32, attempt: i32, fanout_index: i32) -> NewRunStep {
    NewRunStep {
        id: StepId::new(),
        run_id: run,
        position,
        attempt,
        fanout_index,
        phase_name: "implement".to_owned(),
        agent_id: Some(ids::AGENT_CLAUDE),
        model: Some("opus".to_owned()),
        role: StepRole::Step,
        parent_step_id: None,
        node_key: None,
    }
}

async fn a_repo(store: &MemStore, name: &str) -> RepoId {
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: false,
            vcs: Vcs::Git,
        })
        .await
        .expect("the repo lands")
        .id
}

/// A docker target and a child box of the fixture machine bound to it, hostname `hostname`
/// (MOD-130 M3 T3): a box whose work the machine drives.
async fn child_box_of_the_fixture(store: &MemStore, hostname: &str) -> BoxId {
    use crate::model::{NewChildBox, NewTarget, TargetId, TargetKind};

    let docker = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: format!("{hostname} docker"),
            kind: TargetKind::Docker,
            locator: json!({}),
        })
        .await
        .expect("the target is created");
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: hostname.to_owned(),
            target: docker.id,
        })
        .await
        .expect("the child box is attached");
    child
}

/// A ready, untagged FEAT in `htui` at `priority`, minted through `store`'s own clock.
async fn ready_feat(store: &MemStore, id: ItemId, priority: i16) -> ItemId {
    store
        .mint_item(NewItem {
            id,
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: format!("queue order at priority {priority}"),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands")
        .id
}

// ---- MOD-12 M1: the queue store surface (blueprint §C.3) ---------------------------------

/// A graph run of `item` admitted under `batch`.
fn batch_run(item: ItemId, batch: Option<crate::model::BatchId>) -> NewRun {
    NewRun {
        batch_id: batch,
        ..graph_run(item, ids::PROJECT_HTUI, Vec::new())
    }
}

// ---- MOD-12 M3: D2 order, queue_rows, move_queue_entry (blueprint §C.3) -------------------

use crate::model::{LinkKind, QueueMove};

/// The demo store plus a second box, `LAPTOP-B`, and five edges out of `HTUI_ANA_2` (which has
/// none in the fixture): `blocked_by` to `TOOL-1` (needs you) and `FEAT-1` (running), the two
/// open blockers; `blocked_by` to `ANA-1` (done: released) and, tombstoned, to `FEAT-3`
/// (queued); `relates` to `FEAT-2` (blocked).
fn queue_rows_store() -> (MemStore, BoxId) {
    let mut data = crate::fixtures::demo_data();
    let mut laptop = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the demo box")
        .clone();
    laptop.id = BoxId::new();
    laptop.hostname = "LAPTOP-B".to_owned();
    let laptop_id = laptop.id;
    data.boxes.push(laptop);
    let at = Utc::now().trunc_subsecs(TIMESTAMPTZ_DIGITS);
    for (to, kind, tombstoned) in [
        (ids::HTUI_TOOL_1, LinkKind::BlockedBy, false),
        (ids::HTUI_FEAT_1, LinkKind::BlockedBy, false),
        (ids::HTUI_ANA_1, LinkKind::BlockedBy, false),
        (ids::HTUI_FEAT_3, LinkKind::BlockedBy, true),
        (ids::HTUI_FEAT_2, LinkKind::Relates, false),
    ] {
        data.links.push(crate::model::ItemLink {
            from_item_id: ids::HTUI_ANA_2,
            to_item_id: to,
            kind,
            proposed_by_step_id: None,
            created_at: at,
            updated_at: at,
            deleted_at: tombstoned.then_some(at),
        });
    }
    (MemStore::from_demo(data), laptop_id)
}

// ---- MOD-4 milestone 1: the run seam (blueprint §2.8, §2.9) -------------------------------
//
// The fourteen conformance cases are the next commit's and pin these rules on every backend.
// What follows is the narrowest per-method coverage this commit needs: the outcome, the
// refusal and — for the five transactions of plan D6 — that a refusal leaves no half-written
// row behind.

/// A snapshot with no phases: enough to prove the column is written and decodes at `GraphSnapshot::V`.
fn test_snapshot() -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "FEAT".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:test".to_owned(),
        mode: RunMode::Manual,
        phases: Vec::new(),
        settings: SnapshotSettings {
            default_isolation: Isolation::Worktree,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 4,
            max_agents_per_run: 6,
            max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: crate::model::RuntimeChanges::Ask,
        },
        scope: None,
        personas: Vec::new(),
        memory: None,
        capture: None,
        source: None,
        edges: Vec::new(),
        integrate: std::collections::BTreeMap::new(),
        toolbox: None,
    }
}

mod activity_events;
mod agents;
mod basics;
mod batch_spend;
mod box_machines;
mod boxes_and_settings;
mod chat_runs;
mod claims;
mod delete_project;
mod follow_ups;
mod liveness;
mod queue_order;
mod queue_overlay;
mod queue_surface;
mod reads;
mod refusals;
mod run_seam;
mod seeding;
mod step_columns;
mod step_law;
