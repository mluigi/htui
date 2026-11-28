//! Backlog tab tests (blueprint §E, T4).
//!
//! Everything runs against `Harness::demo()` and the tab's own public surface, so no T3 or T5
//! file is touched and the T6 registration does not have to exist yet. Frames are 100x30, the
//! size the whole snapshot suite is pinned to (plan risk row).
#![cfg(feature = "testkit")]

use std::sync::Arc;

use chrono::{DateTime, Utc};
use crossterm::event::{MouseButton, MouseEventKind};
use htui::agent_worker::AgentRuntime;
use htui::app::{Action, RevealKind};
use htui::editor::{ExternalEdit, ExternalEditOutcome};
use htui::requirements::decision_citation_stays;
use htui::run_worker::{self, LiveChats, RunRuntime, StepAuthor};
use htui::store_worker::StoreRequest;
use htui::testkit::Harness;
use htui::ui::shell::{Preset, TabLayout};
use htui::ui::state_file::{UiState, UiStore};
use htui::ui::tabs::backlog::{BACKLOG_LAYOUT, BacklogTab};
use htui::ui::tabs::registry::Tab;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::event::{DoneEvent, DriverEvent, StopReason};
use htui_agent::fake::FakeAdapter;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{demo_at, edit_agent, ids};
use htui_core::model::{
    Agent, AgentBox, AgentId, BatchClose, Billing, CitationKind, Claim, DocumentHead, DocumentId,
    Draft, DraftId, DraftStatus, EXECUTOR_GONE, FOLLOW_UP_QUEUED, FOLLOW_UP_SESSION_ENDED,
    FollowUpRequest, FollowUpText, GraphSnapshot, Isolation, Item, ItemFilter, ItemId, ItemPatch,
    LinkKind, NewDocument, NewDraft, NewFollowUp, NewItem, NewRepo, NewRun, NewRunStep, Note,
    OpenPermission, PermissionId, PermissionStatus, RelayOption, RelayOptionKind, RelaySessionId,
    RepoId, Resolution, RunCommandId, RunCommandStatus, RunId, RunMode, RunStatus, RunStep, Scope,
    SnapshotGraph, SnapshotPhase, SnapshotSettings, Status, StepId, StepRole, StepStatus,
    Transport, WorkspaceSummary,
};
use htui_core::store::{
    DraftStore, MAX_LEASE_TTL, MemStore, ReadStore as _, StepFence, UpdateOutcome, WriteStore as _,
};
use htui_orch::Clock;
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use serde_json::json;

/// The workspace of the demo fixture with this slug.
///
/// Read out of a throw-away `MemStore::demo()` rather than written by hand, so the row is exactly
/// the one the harness's own store answers with.
async fn workspace(slug: &str) -> WorkspaceSummary {
    MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|workspace| workspace.slug == slug)
        .unwrap_or_else(|| panic!("the demo fixture holds the `{slug}` workspace"))
}

/// A settled Backlog tab scoped to `Platform`: two projects, eleven items, all three statuses and
/// (MOD-144) every derived state but `stopped`.
///
/// `Harness::demo()` starts in `Graphics` (workspaces are ordered by name), so the scope is moved
/// the only way it ever moves: an `Action::SetScope` (plan D10).
async fn backlog() -> Harness {
    let mut harness = Harness::demo()
        .with_tab(Box::new(BacklogTab::new()))
        // MOD-2 milestone 9: the sixth read is the prompt preview, which the agent runtime owns
        // and `store_worker::spawn` always has. Without one here every selection would answer
        // `Failed` and take the status line, which is a harness artefact and not a shell state.
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    harness
}

/// [`backlog`] laid out `ide` (the list beside the detail, no activity pane): for a frame whose
/// subject the default `ide_activity` layout's shorter detail pane cuts off (MOD-122 M3 review).
async fn backlog_ide() -> Harness {
    let store = UiStore::memory();
    let mut state = UiState::default();
    state.layouts.insert(
        BacklogTab::ID.0.to_owned(),
        TabLayout {
            preset: Preset::Ide,
            ..BACKLOG_LAYOUT
        },
    );
    store.save(&state).expect("a memory store saves");
    let mut harness = Harness::demo()
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_ui_store(store);
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    harness
}

/// [`backlog`] on a `width` x `height` terminal (MOD-81's 80-column case).
async fn backlog_at(width: u16, height: u16) -> Harness {
    let mut harness = Harness::demo()
        .size(width, height)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    harness
}

/// Moves the selection down `n` rows, serving what each move asks the store for.
async fn down(harness: &mut Harness, n: usize) {
    for _ in 0..n {
        harness.key("j");
        harness.drive_to_end().await;
    }
}

/// Cycles to the sub-tab `n` steps to the right of Body.
fn sub_tab(harness: &mut Harness, n: usize) {
    for _ in 0..n {
        harness.key("l");
    }
}

/// MOD-144: `FEAT-1`'s Runs pane opens on its newest run, the stepless rework `RUN_4` (the demo's
/// `running` state for `FEAT-1`); one `J` steps past it to `RUN_1`'s `prd`, the walk these cases
/// drive. It checks it landed there, so a demo that lists another run first fails here, not in
/// the case.
fn past_the_rework_run(harness: &mut Harness) {
    harness.key("J");
    let frame = harness.render();
    assert!(
        runs_cursor_row(&frame).contains("prd"),
        "`J` steps past RUN_4 onto RUN_1's `prd`:\n{frame}"
    );
}

/// The Runs pane's row the step cursor (`▸`) is on: the pane right of the list's `││`.
fn runs_cursor_row(frame: &str) -> String {
    frame
        .lines()
        .filter_map(|row| row.rsplit_once("││").map(|(_, pane)| pane))
        .find(|pane| pane.contains('▸'))
        .unwrap_or_else(|| panic!("the Runs pane has a step cursor:\n{frame}"))
        .trim_end_matches('│')
        .trim_end()
        .to_owned()
}

/// Rows down from the arrival row to htui `FEAT-1`, the item every sub-tab has data for.
///
/// The list is `htui` (header), `ANA-1`, `ANA-2`, `CLEAN-1`, `FEAT-1`, ... and the cursor arrives
/// on `ANA-1`: inside a project the rows are ordered by key prefix and then by number, which is
/// `MemStore`'s own order.
const TO_FEAT_1: usize = 3;

/// Rows down to htui `ANA-2`, the item nothing in the fixture attaches to.
const TO_ANA_2: usize = 1;

/// Whether the Backlog's detail pane is on `key` (MOD-115 M4 B1): its title on the rounded
/// top border is `KEY · title` (`╭─ KEY ·`), or the bare `Detail` with no item selected.
fn on_item(frame: &str, key: &str) -> bool {
    frame.contains(&format!("\u{256d}\u{2500} {key} "))
        || frame.contains(&format!("\u{2500} {key} \u{b7}"))
}

// ---------------------------------------------------------------------------------------------
// The Runs pane driving a run (MOD-4 plan D166-D173, blueprint §9.6, §9.7).
// ---------------------------------------------------------------------------------------------

/// The one instant the engine writes in these cases, so a run's timestamps are byte-stable.
#[derive(Debug)]
struct Fixed;

/// Blueprint F-O: the demo with its own agents disabled and one scripted `acp` row ready on the
/// demo box, so a walk's candidate chain names exactly it.
async fn seeded_store() -> MemStore {
    let store = MemStore::demo();
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(&store, &row).await.expect("the row is disabled");
    }
    let agent = AgentId::new();
    store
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
    store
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
    store
}

/// One `done` turn: the session the research step's walk runs.
fn one_turn() -> Script {
    Script::one_turn(vec![ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))])
}

/// htui `ANA-2` on the Runs pane, its run started with `R` and parked at `research`.
async fn parked() -> Harness {
    let adapter = FakeAdapter::new();
    let mut harness = driving(seeded_store().await, &adapter).await;
    for _ in 0..TO_ANA_2 {
        harness.key("j");
        harness.drive().await;
    }
    sub_tab(&mut harness, 1);
    adapter.load(one_turn());
    harness.key("R");
    harness.drive().await;
    let frame = harness.render();
    // The Runs pane's half only: the list's `TOOL-1` row reads `⚠ needs you` in every frame.
    let pane = detail_pane(&frame);
    assert!(
        pane.contains("\u{26a0} needs you") && pane.contains("research"),
        "`R` started a run that parked at `research`:\n{frame}"
    );
    assert_eq!(harness.app().status, None, "and nothing failed");
    harness
}

/// Types `text`, a space as `space`.
fn type_text(harness: &mut Harness, text: &str) {
    for c in text.chars() {
        if c == ' ' {
            harness.key("space");
        } else {
            harness.key(&c.to_string());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Filters (MOD-13 milestone 1, plan D1-D6, blueprint §4).
// ---------------------------------------------------------------------------------------------

/// [`backlog`] over `store` instead of the plain demo.
async fn backlog_over(store: MemStore) -> Harness {
    let mut harness = Harness::over(store)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    harness
}

/// Presses each of `keys`, then serves what they asked for.
async fn keys(harness: &mut Harness, keys: &[&str]) {
    for key in keys {
        harness.key(key);
    }
    harness.drive_to_end().await;
}

/// The smallest snapshot `create_run` accepts (`htui-agent/tests/relay.rs`).
fn bare_snapshot() -> GraphSnapshot {
    GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: ids::GRAPH_HTUI_FEAT,
            name: "feature".to_owned(),
            is_override: false,
            scope: None,
            revision: None,
        },
        topology: "sha256:flow".to_owned(),
        mode: RunMode::Manual,
        phases: Vec::new(),
        settings: SnapshotSettings {
            default_isolation: Isolation::Worktree,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: htui_core::model::RuntimeChanges::Ask,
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

/// A11: the demo's items in the mirror's `item` table, with its encodings (TEXT uuids, JSON
/// arrays, microsecond stamps, `0001_mirror.sql`'s `item` plus `0004`'s `resolution`).
async fn seed_mirror_items(cache: &CacheStore, items: &[Item]) {
    for item in items {
        sqlx::query(
            "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, key, title, body, \
                               status, priority, required_tags, touched_paths, step_graph_id, \
                               version, created_by, created_at, updated_at, closed_at, resolution) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(item.id.to_string())
        .bind(item.project_id.to_string())
        .bind(item.kind_id.to_string())
        .bind(&item.key_prefix)
        .bind(i64::from(item.key_number))
        .bind(&item.key)
        .bind(&item.title)
        .bind(&item.body)
        .bind(item.status.as_str())
        .bind(i64::from(item.priority))
        .bind(serde_json::to_string(&item.required_tags).expect("tags serialise"))
        .bind(serde_json::to_string(&item.touched_paths).expect("paths serialise"))
        .bind(item.step_graph_id.map(|id| id.to_string()))
        .bind(i64::from(item.version))
        .bind(item.created_by.to_string())
        .bind(item.created_at.timestamp_micros())
        .bind(item.updated_at.timestamp_micros())
        .bind(item.closed_at.map(|at| at.timestamp_micros()))
        .bind(item.resolution.map(Resolution::as_str))
        .execute(cache.pool())
        .await
        .expect("a mirror item row");
    }
}

/// A Backlog scoped to `Platform` over an offline mirror under `root`, seeded with the demo and
/// its items. The caller holds the keyring guard and the temp dir.
async fn offline_backlog(root: &std::path::Path) -> (Harness, CacheStore) {
    let cache = CacheStore::open(root, "backlog-items-offline", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let demo = htui_core::fixtures::demo_data();
    htui_store::testkit::seed_mirror(&cache, &demo)
        .await
        .expect("the mirror is seeded");
    seed_mirror_items(&cache, &demo.items).await;
    let mut harness = Harness::over_backend(Backend::Offline {
        cache: cache.clone(),
        since: Some(Utc::now()),
    })
    .with_tab(Box::new(BacklogTab::new()))
    .with_store_state("offline \u{b7} 0s", None);
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    (harness, cache)
}

/// Presses each of `keys`, serving and drawing a frame after each as the app does, so the focus
/// cycle reads the panes on screen.
async fn press(harness: &mut Harness, keys: &[&str]) {
    for key in keys {
        harness.key(key);
        harness.drive_to_end().await;
        harness.render();
    }
}

/// A settled Backlog tab over `store`, scoped to `Platform`, with no run runtime: nothing but the
/// poll can tell the pane that a run moved, because no process here walks it and so no
/// `RunStream` frame is ever sent (the store worker only acknowledges the subscription).
async fn polled(store: MemStore) -> Harness {
    let mut harness = Harness::over(store)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    harness
}

/// The detail pane's half of a frame: every row from inside the pane's left border, so the list's
/// item states (`needs you` is one of them) are not read as a run's.
fn detail_pane(frame: &str) -> String {
    frame
        .lines()
        .map(|line| line.chars().skip(DETAIL_INSIDE).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A settled Backlog tab over `store`, scoped to `Platform`, with a run runtime whose sessions
/// each play one `done` turn from `adapter`.
async fn driving(store: MemStore, adapter: &FakeAdapter) -> Harness {
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(adapter.clone()));
    let runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_clock(Arc::new(Fixed))
    .with_author(Arc::new(Author));
    let mut harness = Harness::over(store)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_run_runtime(runtime);
    harness.drive().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive().await;
    harness
}

/// Columns left of the detail pane's contents at 100x30: the list's 55 (its `LIST_PERCENT`) and
/// the detail pane's own left border.
const DETAIL_INSIDE: usize = 56;

/// D203's author: every step writes one document of its phase's `output_kind`.
#[derive(Debug)]
struct Author;

mod close_out;
mod documents;
mod filter;
mod flow;
mod item_form;
mod list;
mod queue;
mod runs_pane;
