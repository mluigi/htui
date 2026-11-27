//! The waiting-on-you list (MOD-69 plan D5-D8), end to end through a `Harness` over the demo
//! world: the top bar's two counts, `Ctrl+W` from every tab, a list that follows the store on the
//! refresh tick, and `Enter` onto the row's step in the Runs pane.
//!
//! The Harness enters the Graphics workspace at startup, which owes nothing; the demo's waiting
//! rows are Platform's, so most cases move there first (the `tests/reveal.rs` walk). The agent
//! runtime is installed because a Backlog selection sends a `PromptPreview`, which `settle` would
//! answer `Failed` onto the status line. Over the untouched demo, Platform holds one row (`htui`
//! FEAT-2, blocked with no run: Reopen) and one active run (`RUN_2`, queued), blueprint H-5.
#![cfg(feature = "testkit")]

use std::sync::Arc;

use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use htui::agent_worker::AgentRuntime;
use htui::app::{Action, register_all};
use htui::run_worker::RunRuntime;
use htui::testkit::Harness;
use htui::ui::overlay::WaitingList;
use htui::ui::tabs::BacklogTab;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{demo_at, ids};
use htui_core::model::{
    Claim, GraphSnapshot, ItemId, NewItem, NewRun, NewRunStep, OpenPermission, PermissionId,
    RelayOption, RelayOptionKind, RelaySessionId, RunId, RunMode, Status, StepId, StepRole,
    StepStatus,
};
use htui_core::store::{MemStore, ParkOutcome, ReadStore as _, StepFence, WriteStore as _};
use htui_orch::Clock;
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_worker::WaitingReason;
use uuid::Uuid;

/// Whether the Backlog's detail pane is on `key` (MOD-115 M4 B1): its title on the rounded
/// top border is `KEY · title` (`╭─ KEY ·`), or the bare `Detail` with no item selected.
fn on_item(frame: &str, key: &str) -> bool {
    frame.contains(&format!("\u{256d}\u{2500} {key} "))
        || frame.contains(&format!("\u{2500} {key} \u{b7}"))
}

/// The top bar over Graphics, which owes nothing.
const GRAPHICS: &str = "0 working · 0 waiting · memory";

/// The demo shell over `store`, settled in its startup workspace (Graphics).
async fn graphics(store: &MemStore) -> Harness {
    settled(
        Harness::over(store.clone()).with_agent_runtime(AgentRuntime::new(DriverFactory::new())),
    )
    .await
}

/// `harness` with every tab registered, settled in its startup workspace (Graphics).
async fn settled(mut harness: Harness) -> Harness {
    register_all(harness.app());
    harness.drive_to_end().await;
    assert_eq!(harness.app().top_bar.workspace, "Graphics");
    harness
}

/// The demo shell over `store`, moved to Platform, on the Backlog, everything served.
async fn platform(store: &MemStore) -> Harness {
    to_platform(graphics(store).await).await
}

/// The one instant the engine writes in these cases, so a close-out's timestamps are byte-stable.
#[derive(Debug)]
struct Fixed;

impl Clock for Fixed {
    fn now(&self) -> DateTime<Utc> {
        demo_at(23, 9)
    }
}

/// [`platform`] with a run runtime (the `tests/backlog.rs` `driving` one), so the Runs pane's
/// `Orch` requests are served: a close-out's preview and its command.
async fn platform_driving(store: &MemStore) -> Harness {
    let runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    )
    .with_clock(Arc::new(Fixed));
    let harness = Harness::over(store.clone())
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_run_runtime(runtime);
    to_platform(settled(harness).await).await
}

/// `harness` moved from Graphics to Platform, on the Backlog, everything served.
async fn to_platform(mut harness: Harness) -> Harness {
    harness.key("w");
    harness.drive_to_end().await;
    // MOD-116 M1: the Workspaces tab lists Graphics, its overview, Vulkan Tutorials, then
    // Platform; `o` opens the row's workspace and the focus stays on the tab.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("o");
    harness.drive_to_end().await;
    harness.key("2");
    harness.drive_to_end().await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    harness
}

/// One shell refresh (`update.rs`'s private `TICKS_PER_REFRESH` is 4), everything served.
async fn refresh(harness: &mut Harness) {
    for _ in 0..4 {
        harness.app().update(Action::Tick);
    }
    harness.drive_to_end().await;
}

/// The right side of the frame's first line, the header (MOD-115): `N working · M waiting ·
/// store`, the part after the workspace and the tab chips (which are separated by two spaces).
///
/// Read at 160 columns: at the default 100 the five tab chips and `? keys` leave no room for the
/// working count and the store.
fn top_bar(harness: &mut Harness) -> String {
    harness.resize(160, 30);
    let frame = harness.render();
    let header = frame.lines().next().unwrap_or_default();
    // The counts and the store sit between double spaces; the box name and the key chips follow.
    header
        .split("  ")
        .find(|part| part.contains(" working \u{b7} "))
        .and_then(|part| part.split(" \u{b7} DESKTOP-HTUI").next())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Whether the waiting list is the top overlay.
fn list_is_open(harness: &mut Harness) -> bool {
    harness.app().overlays.top().map(|top| top.id()) == Some(WaitingList::ID)
}

/// A gate park on `htui` ANA-2, as the engine leaves one: a claimed run whose `prd` step at slot
/// `0.1` is `done` and whose `plan` step at slot `1.1` ran and parked at `awaiting_approval`. Two
/// steps, so a reveal that lands on the run's first step instead of the parked one is caught
/// (review T1). The run carries the demo `RUN_1`'s snapshot, decoded, so the classifier reads the
/// `feature` phases. Answers the run, the parked step and the claim's owner, which still holds the
/// lease (a park keeps it).
async fn park_ana_2(store: &MemStore) -> (RunId, StepId, Uuid) {
    park_ana_2_leased(store, TimeDelta::minutes(30)).await
}

/// [`park_ana_2`] with a lease of `ttl` from `store`'s clock: a [`seeding`] handle's is frozen in
/// the past, so its claim needs one that lasts past the wall clock's now.
async fn park_ana_2_leased(store: &MemStore, ttl: TimeDelta) -> (RunId, StepId, Uuid) {
    let snapshot = store
        .run(ids::RUN_1)
        .await
        .expect("run")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    let snapshot: GraphSnapshot = serde_json::from_value(snapshot).expect("RUN_1's snapshot");
    let owner = Uuid::now_v7();
    let at = Utc::now();
    let run = store
        .create_run(NewRun {
            workspace_id: None,
            id: RunId::new(),
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_ANA_2,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: snapshot,
            repo_scope: Vec::new(),
            queued_at: at,
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("create_run")
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, ttl)
            .await
            .expect("claim_run"),
        Claim::Admitted
    );
    let running = |position: i32, phase: &'static str| async move {
        let step = store
            .create_step(NewRunStep {
                id: StepId::new(),
                run_id: run,
                position,
                attempt: 1,
                fanout_index: 0,
                phase_name: phase.to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: Some("opus".to_owned()),
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            })
            .await
            .expect("create_step")
            .id;
        assert!(
            store
                .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
                .await
                .expect("transition_step"),
            "pending -> running"
        );
        step
    };
    let prd = running(0, "prd").await;
    assert!(
        store
            .transition_step(prd, StepStatus::Running, StepStatus::Done, at)
            .await
            .expect("transition_step"),
        "running -> done"
    );
    let step = running(1, "plan").await;
    assert_eq!(
        store
            .park_step(StepFence::Lease(owner), step)
            .await
            .expect("park_step"),
        ParkOutcome::Parked
    );
    (run, step, owner)
}

/// MOD-147 D10: a `WS-1` minted on Platform's scope row, its run (`workspace_id` `None`, filled
/// by the store) claimed and its `prd` step parked at the gate.
async fn park_ws_1(store: &MemStore) {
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
        .expect("mint_item");
    assert_eq!(item.key, "WS-1");
    let snapshot = store
        .run(ids::RUN_1)
        .await
        .expect("run")
        .and_then(|run| run.graph_snapshot)
        .expect("RUN_1 carries a snapshot");
    let owner = Uuid::now_v7();
    let at = Utc::now();
    let run = store
        .create_run(NewRun {
            workspace_id: None,
            id: RunId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            item_id: item.id,
            mode: RunMode::Manual,
            target_box_id: ids::BOX,
            executing_box_id: None,
            started_by: ids::USER,
            graph_snapshot: serde_json::from_value(snapshot).expect("RUN_1's snapshot"),
            repo_scope: Vec::new(),
            queued_at: at,
            batch_id: None,
            target: None,
            parent_run_id: None,
            parent_step_id: None,
        })
        .await
        .expect("create_run")
        .id;
    assert_eq!(
        store
            .claim_run(run, ids::BOX, owner, at, TimeDelta::minutes(30))
            .await
            .expect("claim_run"),
        Claim::Admitted
    );
    let step = store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: run,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("create_step")
        .id;
    assert!(
        store
            .transition_step(step, StepStatus::Pending, StepStatus::Running, at)
            .await
            .expect("transition_step")
    );
    assert_eq!(
        store
            .park_step(StepFence::Lease(owner), step)
            .await
            .expect("park_step"),
        ParkOutcome::Parked
    );
}

/// An open `edit: src/lib.rs` permission request on `step`, under the claim's `owner`.
async fn ask_permission(store: &MemStore, run: RunId, step: StepId, owner: Uuid) {
    let id = PermissionId::new();
    assert_eq!(
        store
            .open_permission(OpenPermission {
                id,
                run_id: run,
                run_step_id: step,
                session: RelaySessionId::new(),
                request_id: "req-1".to_owned(),
                tool_call_id: Some("call-1".to_owned()),
                summary: Some("edit: src/lib.rs".to_owned()),
                options: vec![RelayOption {
                    id: "allow-once".to_owned(),
                    label: "Allow once".to_owned(),
                    kind: RelayOptionKind::AllowOnce,
                }],
                owner,
            })
            .await
            .expect("open_permission"),
        id
    );
}

/// The Runs pane's cursor line: the detail pane's row that starts with the pane's `▸`, past the
/// list's right border and the detail's left one (the `tests/reveal.rs` reading).
fn cursor_line(frame: &str) -> String {
    let rows: Vec<&str> = frame
        .lines()
        .filter_map(|line| {
            line.split_once("\u{2502}\u{2502}")
                .map(|(_, detail)| detail)
        })
        .filter(|detail| detail.starts_with('\u{25b8}'))
        .collect();
    match rows.as_slice() {
        [row] => (*row).to_owned(),
        _ => panic!("expected one cursor line in the detail pane, got {rows:?}:\n{frame}"),
    }
}

/// The index of the one frame line holding `columns`, a row of the list read column by column.
fn row_at(frame: &str, columns: &str) -> usize {
    let at: Vec<usize> = frame
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(columns))
        .map(|(index, _)| index)
        .collect();
    match at.as_slice() {
        [index] => *index,
        _ => panic!("expected one row reading {columns:?}, got {at:?}:\n{frame}"),
    }
}

#[tokio::test]
async fn the_top_bar_counts_working_and_waiting() {
    let store = MemStore::demo();
    let mut harness = graphics(&store).await;
    assert_eq!(top_bar(&mut harness), GRAPHICS);

    let mut harness = platform(&store).await;
    // MOD-144's demo: RUN_2 (FEAT-3) and RUN_4 (FEAT-1) work; FEAT-2 (blocked) and TOOL-1 (its
    // parked RUN_5) wait, and so do MOD-135 S11's `htui` and `agy` ANA-1 (their close-out).
    assert_eq!(top_bar(&mut harness), "2 working · 4 waiting · memory");
}

/// Plan D5: the parked run moves from working to waiting, and the list grows by its gate row.
#[tokio::test]
async fn a_park_shows_on_the_next_refresh_tick() {
    let store = MemStore::demo();
    let mut harness = platform(&store).await;
    park_ana_2(&store).await;
    refresh(&mut harness).await;
    assert_eq!(top_bar(&mut harness), "2 working · 5 waiting · memory");
    assert_eq!(harness.app().status, None);
}

#[tokio::test]
async fn ctrl_w_opens_the_list_from_every_tab_and_esc_closes_it() {
    let store = MemStore::demo();
    let mut harness = platform(&store).await;
    for tab in ["1", "2", "3", "4", "5"] {
        harness.key(tab);
        harness.drive_to_end().await;
        harness.key("ctrl-w");
        assert!(list_is_open(&mut harness), "Ctrl+W from tab {tab}");
        harness.key("esc");
        assert!(harness.app().overlays.is_empty(), "Esc closes it");
    }
}

/// Plan D6: the open list reads the shell's last reply, so a refresh redraws it with no request
/// of its own and no reopening. Review R1: the row highlighted on open stays highlighted when the
/// park sorts a new row above it, before any key.
#[tokio::test]
async fn the_open_list_follows_a_park_without_reopening() {
    let store = MemStore::demo();
    let mut harness = platform(&store).await;
    harness.key("ctrl-w");
    // MOD-135 S11: `htui:ANA-1`'s close-out row is first; highlight the `FEAT-2` row below it,
    // which the park's `ANA-2` row sorts above.
    harness.key("j");
    let before = harness.render();
    // MOD-147 D11: Platform's members are seeded alike, so every key prints qualified.
    assert!(before.contains("\u{258c} htui:FEAT-2"), "{before}");
    assert!(!before.contains("plan 1.1"), "{before}");

    park_ana_2(&store).await;
    refresh(&mut harness).await;
    assert!(list_is_open(&mut harness), "the same list stays open");
    let after = harness.render();
    assert!(after.contains("  htui:ANA-2"), "{after}");
    assert!(after.contains("plan 1.1"), "{after}");
    assert!(after.contains("\u{258c} htui:FEAT-2  \u{2014}"), "{after}");
}

/// Plan D8: `Enter` closes the list and lands on the row's step in the Runs pane.
#[tokio::test]
async fn enter_opens_the_rows_step_in_the_runs_pane() {
    let store = MemStore::demo();
    let mut harness = platform(&store).await;
    park_ana_2(&store).await;
    refresh(&mut harness).await;

    harness.key("ctrl-w");
    // MOD-135 S11: `htui:ANA-1`'s close-out row sorts first; the gate row is the second.
    harness.key("j");
    harness.key("enter");
    harness.drive_to_end().await;
    assert!(harness.app().overlays.is_empty());
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    let frame = harness.render();
    assert!(on_item(&frame, "ANA-2"), "{frame}");
    // Review T1: the parked `plan`, not the run's first step `prd`.
    let line = cursor_line(&frame);
    assert!(line.contains("plan"), "{line}\n{frame}");
    assert!(!line.contains("prd"), "{line}\n{frame}");
    assert_eq!(harness.app().status, None);
}

/// MOD-135 M2 D7: `Enter` on a `close-out` row closes the list and opens the item's close-out
/// checklist on its Runs pane; `y` and the key typed back close the item, and the next refresh
/// lists its row no more.
#[tokio::test]
async fn enter_on_a_close_out_row_opens_its_checklist() {
    let store = MemStore::demo();
    let mut harness = platform_driving(&store).await;
    harness.key("ctrl-w");
    // The cursor onto `htui:ANA-1`'s row, found by its key wherever it sorts.
    let mut frame = harness.render();
    let row = row_at(&frame, "htui:ANA-1");
    let mut moves = 0;
    while !frame
        .lines()
        .nth(row)
        .unwrap_or_default()
        .contains('\u{258c}')
    {
        assert!(moves < 8, "the cursor reaches `htui:ANA-1`:\n{frame}");
        harness.key("j");
        moves += 1;
        frame = harness.render();
    }
    let line = frame.lines().nth(row).unwrap_or_default();
    assert!(line.contains("close-out"), "{line}\n{frame}");

    harness.key("enter");
    harness.drive_to_end().await;
    assert!(harness.app().overlays.is_empty(), "the list closed");
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    let frame = harness.render();
    assert!(on_item(&frame, "ANA-1"), "{frame}");
    assert!(
        frame.contains("\u{256d} Close out"),
        "the checklist:\n{frame}"
    );
    assert!(frame.contains("close ANA-1"), "{frame}");
    assert!(
        frame.contains("R-ENT-1 addresses v1\u{2192}v2: leave"),
        "the suspect citation is a row, on `leave`:\n{frame}"
    );
    assert_eq!(harness.app().status, None);
    insta::assert_snapshot!("close_out_row_opens_its_checklist", frame);

    harness.key("y");
    for key in ["A", "N", "A", "-", "1"] {
        harness.key(key);
    }
    harness.key("enter");
    harness.drive_to_end().await;
    assert_eq!(harness.app().status, None, "the close-out was accepted");
    let item = store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails")
        .expect("the demo holds ANA-1");
    assert_eq!(item.status, Status::Closed, "ANA-1 is closed");

    refresh(&mut harness).await;
    let rows = &harness
        .app()
        .top_bar
        .waiting
        .as_ref()
        .expect("a Waiting reply")
        .rows;
    assert!(
        !rows
            .iter()
            .any(|row| row.item() == Some(ids::HTUI_ANA_1) && row.reason == WaitingReason::CloseOut),
        "its close-out row is gone: {rows:?}"
    );
}

#[tokio::test]
async fn the_list_over_graphics_says_nothing_is_waiting() {
    let store = MemStore::demo();
    let mut harness = graphics(&store).await;
    harness.key("ctrl-w");
    let frame = harness.render();
    assert!(frame.contains("nothing is waiting on you"), "{frame}");
    insta::assert_snapshot!("graphics_empty", frame);
}

/// A handle on `store`'s rows whose clock is frozen a day before any run of these tests (review
/// L5): the events its writes record are stamped then, so the activity pane below the Backlog
/// (its `ide_activity` default, MOD-122 M3 D11), whose times the harness prints in UTC, reads
/// `11-02 09:41` on every machine.
fn seeding(store: &MemStore) -> MemStore {
    store.handle_at(seeded_at())
}

/// The instant a [`seeding`] handle's clock is frozen at.
fn seeded_at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 2, 9, 41, 0)
        .single()
        .expect("a valid instant")
}

/// Plan D9: the rows in project, key, run and step order, a run's gate before its permission and
/// the item's Reopen row last of all.
#[tokio::test]
async fn the_list_over_platform_holds_a_gate_a_permission_and_a_reopen() {
    let store = MemStore::demo();
    let mut harness = platform(&store).await;
    // The lease lasts to half an hour past now, as `park_ana_2`'s, so the permission is live.
    let lease = Utc::now() - seeded_at() + TimeDelta::minutes(30);
    let (run, step, owner) = park_ana_2_leased(&seeding(&store), lease).await;
    ask_permission(&seeding(&store), run, step, owner).await;
    refresh(&mut harness).await;

    harness.key("ctrl-w");
    let frame = harness.render();
    // Review T2: each row matched on its key, step and reason columns (padded to the widest
    // value of each: `htui:FEAT-2`, `plan 1.1`, `permission`), not on a bare substring. MOD-147
    // D11: `agy` holds every prefix `htui` does, so the keys print qualified.
    let gate = row_at(&frame, "htui:ANA-2   plan 1.1  gate        gate");
    let permission = row_at(
        &frame,
        "htui:ANA-2   plan 1.1  permission  edit: src/lib.rs",
    );
    let reopen = row_at(
        &frame,
        "htui:FEAT-2  \u{2014}         unblock     blocked, no active run: u reopens it",
    );
    assert!(gate < permission && permission < reopen, "{frame}");
    insta::assert_snapshot!("platform_mixed", frame);
}

/// MOD-147 D10: a workspace's own item parked at its gate waits on a person too, listed first and
/// counted; `WS` is the scope row's alone, so its key prints bare. M3 D6: `Enter` on it closes the
/// list and reveals it in the Backlog's workspace group, on its parked step.
#[tokio::test]
async fn a_workspace_items_gate_is_listed_first() {
    let store = MemStore::demo();
    let mut harness = platform(&store).await;
    park_ws_1(&store).await;
    refresh(&mut harness).await;
    assert_eq!(top_bar(&mut harness), "2 working · 5 waiting · memory");

    harness.key("ctrl-w");
    let frame = harness.render();
    let ws = row_at(&frame, "\u{258c} WS-1         prd 0.1  gate");
    let feat_2 = row_at(&frame, "htui:FEAT-2");
    assert!(ws < feat_2, "{frame}");

    harness.key("enter");
    harness.drive_to_end().await;
    assert!(harness.app().overlays.is_empty(), "the list closed");
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    let frame = harness.render();
    assert!(on_item(&frame, "WS-1"), "{frame}");
    assert!(frame.contains("\u{25be} Platform (1)"), "{frame}");
    let line = cursor_line(&frame);
    assert!(line.contains("prd"), "the parked step: {line}\n{frame}");
    assert_eq!(harness.app().status, None);
}
