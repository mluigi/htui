//! MOD-136 M3 T4: the executor hosts checklist turns, and the production run starter.
//!
//! A worker-role runtime over `MemStore::demo()`, a fake driver factory, a fake tool host and a
//! tempdir coordinator root. A settled item of a project whose `coordinator` setting is planted gets
//! exactly one checklist turn from the sweep of the box that drove its run (S7, D2); the starter
//! (S9) enqueues and walks nothing.
//!
//! The ticker is one hour, so every sweep a case sees is an explicit `sweep_with`.

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk, ToolCallEvent, ToolKind};
use htui_agent::fake::FakeAdapter;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{demo_at, demo_data, edit_agent, ids};
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, BoxEdit, BoxId, Claim, CoordinatorOwner, CoordinatorRunSpec,
    CoordinatorTurn, EventKind, Executor, ItemId, NewRepo, NewRun, RepoId, RunId, RunMode,
    RunStatus, Transport, TurnLease, TurnStart, Vcs,
};
use htui_core::prompt::settings::SettingKey;
use htui_core::store::traits::coordinator_turn_interrupted;
use htui_core::store::{CasOutcome, MemStore, ReadStore as _, SettingRung, WriteStore as _};
use htui_orch::Isolator;
use htui_orch::fake::{FakeIsolator, FakeToolHost, FakeVerifier};
use htui_orch::tools::ToolHost;
use htui_store::Backend;
use htui_worker::{ReplySink, Role, RunReply, RunRuntime, STARTER_SERVER_MOVED};
use serde_json::{Value, json};
use uuid::Uuid;

/// How long a case waits for the runtime to settle.
pub(super) const PATIENCE: Duration = Duration::from_secs(20);

/// The answers nobody reads: the sweep is unaddressed.
#[derive(Debug, Clone, Default)]
pub(super) struct TestSink(Arc<StdMutex<Vec<(u64, RunReply)>>>);

impl ReplySink for TestSink {
    type Addr = u64;
    type Subscriber = u64;

    fn subscriber(addr: &u64) -> u64 {
        *addr
    }

    fn send(&self, to: &u64, reply: RunReply) {
        self.0.lock().expect("the sink").push((*to, reply));
    }
}

fn done() -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

/// A turn that proposes a follow-up through the tool host, says so and ends.
pub(super) fn proposing() -> Script {
    Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "mcp__htui__follow_up_propose".to_owned(),
            tool_kind: ToolKind::Other,
            input: json!({ "title": "tidy the follow-up" }),
            locations: Vec::new(),
        })),
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "proposed".to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        done(),
    ])
}

/// The demo with its queued `RUN_2` cancelled, so no sweep claims it, and this box a worker's.
pub(super) struct Harness {
    pub(super) store: MemStore,
    /// A second box of the same user: it drives the runs this box must leave alone.
    other: BoxId,
    pub(super) adapter: FakeAdapter,
    pub(super) tools: Arc<FakeToolHost>,
    root: tempfile::TempDir,
}

impl Harness {
    pub(super) async fn new() -> Self {
        let mut data = demo_data();
        let other = BoxId::new();
        let mut row = data
            .boxes
            .iter()
            .find(|row| row.id == ids::BOX)
            .expect("the fixture box")
            .clone();
        row.id = other;
        row.hostname = "SECOND".to_owned();
        data.boxes.push(row);
        let store = MemStore::from_demo(data);
        store
            .finish_run(ids::RUN_2, RunStatus::Cancelled, None, Utc::now())
            .await
            .expect("the seeded run is queued and cancellable");
        let harness = Self {
            store,
            other,
            adapter: FakeAdapter::new(),
            tools: Arc::new(FakeToolHost::default().advertising(&["follow_up_propose"])),
            root: tempfile::tempdir().expect("a coordinator root"),
        };
        harness.executor(Executor::Worker).await;
        // The demo's `ANA-1` shows done on this box: a later run of another box's, still queued,
        // takes it out of the sweep's reach, so each case sees only the rows it makes.
        harness.new_run(ids::HTUI_ANA_1, Some(other)).await;
        harness
    }

    /// A runtime of `role` over the fakes, its ticker an hour, with a tool host and a root.
    pub(super) fn runtime(&self, role: Role) -> RunRuntime<Backend, TestSink> {
        let mut factory = DriverFactory::new();
        factory.register("acp", Box::new(self.adapter.clone()));
        RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
            Arc::new(FakeVerifier::new()),
            factory,
        )
        .with_sweep_every(Duration::from_secs(3600))
        .with_role(role)
        .with_tool_host(Arc::clone(&self.tools) as Arc<dyn ToolHost>)
        .with_coordinator_root(self.root.path().to_owned())
    }

    pub(super) fn backend(&self) -> Backend {
        Backend::memory(self.store.clone())
    }

    /// One explicit sweep of `runtime`, settled.
    pub(super) async fn sweep(&self, runtime: &mut RunRuntime<Backend, TestSink>) {
        runtime.sweep_with(&self.backend(), &TestSink::default());
        assert!(
            runtime.settle(PATIENCE).await.is_empty(),
            "no task is stuck"
        );
    }

    pub(super) async fn executor(&self, executor: Executor) {
        let row = self
            .store
            .box_row(ids::BOX)
            .await
            .expect("the read answers")
            .expect("the demo box");
        let edited = self
            .store
            .edit_box(
                ids::BOX,
                row.edit_version,
                BoxEdit {
                    executor: Some(executor),
                    ..BoxEdit::default()
                },
            )
            .await
            .expect("the edit answers");
        assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");
    }

    /// The htui project's coordinator setting, `value`.
    pub(super) async fn coordinator(&self, value: Value) {
        let project = self
            .store
            .project(ids::PROJECT_HTUI)
            .await
            .expect("the read answers")
            .expect("the demo project");
        let set = self
            .store
            .set_setting(
                SettingRung::Project(ids::PROJECT_HTUI),
                SettingKey::Coordinator,
                value,
                Some(project.updated_at),
            )
            .await
            .expect("the setting is written");
        assert!(matches!(set, CasOutcome::Applied(_)), "{set:?}");
    }

    pub(super) async fn coordinated(&self) {
        self.coordinator(
            json!({"agent_id": ids::AGENT_CLAUDE.as_uuid().to_string(), "model": "sonnet"}),
        )
        .await;
    }

    /// A queued graph run of `item`, driven by `driver` when it names one.
    async fn new_run(&self, item: ItemId, driver: Option<BoxId>) -> RunId {
        let snapshot = self
            .store
            .run(ids::RUN_1)
            .await
            .expect("MemStore never fails a read")
            .and_then(|run| run.graph_snapshot)
            .expect("RUN_1 carries a snapshot");
        let row = self
            .store
            .item(item)
            .await
            .expect("the read answers")
            .expect("the item");
        let run = RunId::new();
        self.store
            .create_run(NewRun {
                id: run,
                project_id: row.project_id,
                item_id: item,
                mode: RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: driver,
                started_by: ids::USER,
                graph_snapshot: serde_json::from_value(snapshot).expect("the snapshot decodes"),
                repo_scope: Vec::new(),
                queued_at: Utc::now(),
                batch_id: None,
                workspace_id: None,
                target: None,
                parent_run_id: None,
                parent_step_id: None,
            })
            .await
            .expect("the run is created");
        run
    }

    /// A graph run of `item` over `driver` (this box when `None`), finished `done`: the item
    /// shows done.
    async fn settled(&self, item: ItemId, driver: Option<BoxId>) -> RunId {
        let run = self.new_run(item, driver).await;
        assert_eq!(
            self.store
                .claim_run(
                    run,
                    driver.unwrap_or(ids::BOX),
                    Uuid::now_v7(),
                    Utc::now(),
                    TimeDelta::minutes(5)
                )
                .await
                .expect("the claim answers"),
            Claim::Admitted
        );
        self.store
            .finish_run(run, RunStatus::Done, None, Utc::now())
            .await
            .expect("the run finishes");
        run
    }

    /// One enabled, probed agent and a primary repo on this box, the demo's agents off: an item
    /// resolves a graph (the engine's start checks).
    async fn candidate(&self) {
        for summary in self.store.agents().await.expect("the agents read") {
            let mut row = summary.agent;
            row.enabled = false;
            edit_agent(&self.store, &row)
                .await
                .expect("the row is disabled");
        }
        let agent = AgentId::new();
        self.store
            .upsert_agent(
                &Agent {
                    id: agent,
                    name: "scripted".to_owned(),
                    transport: Transport::Acp,
                    billing: Billing::Subscription,
                    models: Vec::new(),
                    default_model: Some("sonnet".to_owned()),
                    launch: json!({ "command": "unused", "args": [] }),
                    settings: json!({}),
                    enabled: true,
                    created_at: demo_at(0, 0),
                    updated_at: demo_at(0, 0),
                },
                None,
            )
            .await
            .expect("the scripted row lands");
        self.store
            .upsert_agent_box(&AgentBox {
                agent_id: agent,
                box_id: ids::BOX,
                enabled: true,
                version: Some("0.0.0-fake".to_owned()),
                path: None,
                probed_at: Some(demo_at(0, 0)),
                quota: None,
                quota_at: None,
                updated_at: demo_at(0, 0),
                probe: Some(json!({ "status": "ready", "source": "probe" })),
            })
            .await
            .expect("the agent_box row lands");
        self.store
            .create_repo(NewRepo {
                id: RepoId::new(),
                project_id: ids::PROJECT_HTUI,
                name: "htui".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: true,
                vcs: Vcs::Git,
            })
            .await
            .expect("the demo project has no repo yet");
    }

    pub(super) async fn last(&self) -> Option<CoordinatorTurn> {
        self.store
            .last_coordinator_turn(ids::PROJECT_HTUI)
            .await
            .expect("the read answers")
    }

    /// A person's turn of the htui coordinator, live under a lease of `ttl`.
    pub(super) async fn live_turn(&self, ttl: TimeDelta) -> (CoordinatorRunSpec, TurnLease) {
        let spec = CoordinatorRunSpec::mint(
            CoordinatorOwner::Project(ids::PROJECT_HTUI),
            ids::BOX,
            ids::USER,
            ids::AGENT_CLAUDE,
            "sonnet".to_owned(),
        );
        let lease = TurnLease {
            owner: Uuid::now_v7(),
            box_id: ids::BOX,
            ttl,
        };
        assert_eq!(
            self.store
                .start_coordinator_turn(&spec, lease, None)
                .await
                .expect("the turn starts"),
            TurnStart::Started
        );
        (spec, lease)
    }
}

/// What the turn's step recorded, as text.
pub(super) async fn recorded(store: &MemStore, turn: &CoordinatorTurn) -> Vec<(EventKind, String)> {
    store
        .step_events(turn.step)
        .await
        .expect("the events read")
        .unwrap_or_default()
        .into_iter()
        .map(|event| (event.kind, event.payload.to_string()))
        .collect()
}

#[tokio::test]
async fn a_done_item_gets_exactly_one_checklist_turn() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    let run = harness.settled(ids::HTUI_ANA_2, None).await;
    let key = harness
        .store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("the read answers")
        .expect("the item")
        .key;
    assert!(
        harness
            .store
            .checklist_turns_due(ids::BOX)
            .await
            .expect("the read answers")
            .iter()
            .any(|due| due.run == run),
        "the settled run is due before the sweep"
    );
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);

    harness.sweep(&mut runtime).await;

    let turn = harness.last().await.expect("a turn was opened");
    assert_eq!(turn.status, RunStatus::Done);
    assert_eq!(turn.executing_box, Some(ids::BOX));
    let rows = recorded(&harness.store, &turn).await;
    assert!(
        rows.iter()
            .any(|(kind, text)| *kind == EventKind::Prompt && text.contains(&key)),
        "the opening names the item key {key}: {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|(kind, text)| *kind == EventKind::ToolCall && text.contains("follow_up_propose")),
        "the turn proposed through the tool host: {rows:?}"
    );
    let opened = harness.tools.opened();
    assert_eq!(opened.len(), 1, "one tool lease: {opened:?}");
    assert_eq!(
        opened[0].coordinator,
        Some(CoordinatorOwner::Project(ids::PROJECT_HTUI))
    );
    assert_eq!(opened[0].item_id, None);
    assert!(
        harness
            .store
            .checklist_turns_due(ids::BOX)
            .await
            .expect("the read answers")
            .iter()
            .all(|due| due.run != run),
        "a turn names the run: it is not due again"
    );

    harness.adapter.load(proposing());
    harness.sweep(&mut runtime).await;
    assert_eq!(
        harness.last().await.map(|again| again.run),
        Some(turn.run),
        "the next sweep opens none"
    );
    assert_eq!(harness.tools.opened().len(), 1);
}

#[tokio::test]
async fn no_setting_a_malformed_one_a_disabled_agent_or_another_boxs_run_opens_no_turn() {
    // No setting.
    let harness = Harness::new().await;
    harness.settled(ids::HTUI_ANA_2, None).await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    harness.sweep(&mut runtime).await;
    assert!(harness.last().await.is_none(), "no coordinator setting");

    // A malformed one: no agent part.
    let harness = Harness::new().await;
    harness.settled(ids::HTUI_ANA_2, None).await;
    harness.store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({"coordinator": {"agent_id": ids::AGENT_CLAUDE.as_uuid().to_string()}}),
    );
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    harness.sweep(&mut runtime).await;
    assert!(harness.last().await.is_none(), "a setting with no model");

    // A disabled agent.
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.settled(ids::HTUI_ANA_2, None).await;
    let mut row = harness
        .store
        .agents()
        .await
        .expect("the agents read")
        .into_iter()
        .find(|summary| summary.agent.id == ids::AGENT_CLAUDE)
        .expect("the demo has claude")
        .agent;
    row.enabled = false;
    edit_agent(&harness.store, &row)
        .await
        .expect("the row is disabled");
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    harness.sweep(&mut runtime).await;
    assert!(harness.last().await.is_none(), "a disabled agent");
    assert!(harness.tools.opened().is_empty());

    // A run another box drove.
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.settled(ids::HTUI_ANA_2, Some(harness.other)).await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);
    harness.sweep(&mut runtime).await;
    assert!(harness.last().await.is_none(), "another box's run");
    assert!(harness.tools.opened().is_empty());
}

#[tokio::test]
async fn a_persons_live_turn_leaves_the_row_for_a_later_sweep() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    let run = harness.settled(ids::HTUI_ANA_2, None).await;
    let (spec, lease) = harness.live_turn(TimeDelta::minutes(10)).await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Worker);

    harness.sweep(&mut runtime).await;

    assert!(
        harness
            .store
            .checklist_turns_due(ids::BOX)
            .await
            .expect("the read answers")
            .iter()
            .any(|due| due.run == run),
        "the row is left"
    );
    assert!(harness.tools.opened().is_empty(), "nothing was hosted");
    assert!(
        harness
            .store
            .finish_coordinator_turn(spec.run_id, lease.owner, RunStatus::Done, None)
            .await
            .expect("the person's turn ends")
    );

    harness.adapter.load(proposing());
    harness.sweep(&mut runtime).await;

    let turn = harness.last().await.expect("the checklist turn opened");
    assert_ne!(turn.run, spec.run_id);
    assert_eq!(turn.status, RunStatus::Done);
}

#[tokio::test]
async fn an_expired_turn_of_this_box_is_reaped_failed() {
    let harness = Harness::new().await;
    let (spec, _) = harness.live_turn(TimeDelta::milliseconds(1)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut runtime = harness.runtime(Role::Worker);

    harness.sweep(&mut runtime).await;

    let run = harness
        .store
        .run(spec.run_id)
        .await
        .expect("the read answers")
        .expect("the turn");
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.failure, Some(coordinator_turn_interrupted()));
}

/// Reaping needs neither tools nor a coordinator root: a runtime with neither still moves its box's
/// expired turn to `failed`, though it opens no checklist turn.
#[tokio::test]
async fn an_expired_turn_is_reaped_by_a_runtime_with_no_tools_and_no_root() {
    let harness = Harness::new().await;
    let (spec, _) = harness.live_turn(TimeDelta::milliseconds(1)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(harness.adapter.clone()));
    let mut runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()) as Arc<dyn Isolator>,
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_sweep_every(Duration::from_secs(3600))
    .with_role(Role::Worker);

    harness.sweep(&mut runtime).await;

    let run = harness
        .store
        .run(spec.run_id)
        .await
        .expect("the read answers")
        .expect("the turn");
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.failure, Some(coordinator_turn_interrupted()));
}

#[tokio::test]
async fn a_tui_runtime_on_a_worker_box_opens_none() {
    let harness = Harness::new().await;
    harness.coordinated().await;
    harness.settled(ids::HTUI_ANA_2, None).await;
    harness.adapter.load(proposing());
    let mut runtime = harness.runtime(Role::Tui);

    harness.sweep(&mut runtime).await;

    assert!(harness.last().await.is_none(), "I-1: not this process's");
    assert!(harness.tools.opened().is_empty());
}

#[tokio::test]
async fn the_starter_queues_a_manual_run_walks_nothing_and_stops_after_a_server_swap() {
    let harness = Harness::new().await;
    harness.candidate().await;
    let mut runtime = harness.runtime(Role::Worker);
    let starter = runtime.run_starter(harness.backend());

    let queued = starter
        .start_run(ids::HTUI_ANA_2, Some(ids::WORKSPACE_PLATFORM))
        .await
        .expect("an open item starts");
    assert!(runtime.settle(PATIENCE).await.is_empty());
    let row = harness
        .store
        .run(queued)
        .await
        .expect("the read answers")
        .expect("the run");
    assert_eq!(row.status, RunStatus::Queued, "the starter walks nothing");
    assert_eq!(row.mode, RunMode::Manual);

    let refused = starter
        .start_run(ids::HTUI_ANA_2, Some(ids::WORKSPACE_PLATFORM))
        .await
        .expect_err("the item has a live run now");
    assert!(!refused.is_empty());
    assert_ne!(refused, STARTER_SERVER_MOVED);

    let before = harness
        .store
        .runs(ids::HTUI_ANA_2)
        .await
        .expect("the read answers")
        .len();
    runtime.forget_server();
    assert_eq!(
        starter
            .start_run(ids::HTUI_ANA_2, Some(ids::WORKSPACE_PLATFORM))
            .await,
        Err(STARTER_SERVER_MOVED.to_owned())
    );
    assert_eq!(
        harness
            .store
            .runs(ids::HTUI_ANA_2)
            .await
            .expect("the read answers")
            .len(),
        before,
        "nothing was queued"
    );
}
