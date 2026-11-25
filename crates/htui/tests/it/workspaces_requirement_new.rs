//! The new-requirement modal on the Workspaces tab's requirements sub-tab (MOD-118 M3 T5,
//! `R-TUI-17`), through a `Harness` over the demo world registered as the shell registers it, with
//! the real agent runtime driving a scripted agent (`tests/it/templates.rs`'s setup).
//!
//! Each case opens Platform from the Workspaces tab (`1`, three rows down, `o`), switches the
//! detail to the requirements sub-tab (`l`, `l`), moves the list to the entry it is about (`agy`
//! is three rows below Platform's group row) and focuses the tree (`tab`). The light model, when a
//! case sets one, is the scripted agent; without one the rewrite is skipped and the text reviewed
//! as typed (D9).
#![cfg(feature = "testkit")]

use std::sync::Arc;
use std::time::Duration;

use htui::agent_worker::AgentRuntime;
use htui::app::{Action, register_all};
use htui::testkit::Harness;
use htui::ui::state_file::UiStore;
use htui::ui::tabs::WorkspacesTab;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{AgentDriver, DriverCaps};
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk};
use htui_agent::fake::FakeAdapter;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, ProjectId, Requirement, RequirementFilter, Scope, Transport,
};
use htui_core::prompt::settings::LightModel;
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use serde_json::json;

/// A registry row the factory reaches by row data alone: `cli` with stream `fake`.
fn scripted_row() -> Agent {
    Agent {
        id: AgentId::new(),
        name: "scripted".to_owned(),
        transport: Transport::Cli,
        billing: Billing::Subscription,
        models: Vec::new(),
        default_model: Some("sonnet".to_owned()),
        launch: json!({ "command": "unused", "args": [] }),
        settings: json!({ "cli": { "stream": "fake", "permission_mode": "ask",
                                   "extra_args": [] } }),
        enabled: true,
        created_at: htui_core::fixtures::demo_at(0, 0),
        updated_at: htui_core::fixtures::demo_at(0, 0),
    }
}

/// Lets the test keep the adapter it loaded a script into.
#[derive(Debug)]
struct SharedAdapter(Arc<FakeAdapter>);

impl htui_agent::registry::TransportBuilder for SharedAdapter {
    fn build(
        &self,
        agent: &Agent,
        on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        self.0.build(agent, on_box, caps)
    }
}

/// The demo world with its agents disabled and `scripted` enabled; with `light`, the
/// `light_model` setting names it.
async fn world(light: bool) -> MemStore {
    let store = MemStore::demo();
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(&store, &row).await.expect("the row is disabled");
    }
    let row = scripted_row();
    store
        .upsert_agent(&row, None)
        .await
        .expect("the scripted row lands");
    if light {
        store.set_app_setting(
            "light_model",
            LightModel {
                agent_id: row.id,
                model: "haiku".to_owned(),
            }
            .to_value(),
        );
    }
    store
}

/// How a case opens: its store, the script the agent plays, its size, the entry (`down` rows
/// below Platform's group row) and the UI-state store.
struct Opening {
    store: MemStore,
    script: Script,
    width: u16,
    height: u16,
    down: usize,
    ui: UiStore,
}

impl Opening {
    fn new(store: MemStore, script: Script) -> Self {
        Self {
            store,
            script,
            width: 100,
            height: 34,
            down: 0,
            ui: UiStore::memory(),
        }
    }
}

/// The registered shell on Platform's requirements sub-tab, the tree focused. Only `drive`: a
/// `drive_to_end` shuts the agent runtime down.
async fn open(opening: Opening) -> Harness {
    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(opening.script);
    let mut factory = DriverFactory::new();
    factory.register("cli/fake", Box::new(SharedAdapter(Arc::clone(&adapter))));
    let mut harness = Harness::over(opening.store)
        .size(opening.width, opening.height)
        .with_ui_store(opening.ui)
        .with_agent_runtime(AgentRuntime::new(factory).with_grace(Duration::from_millis(0)));
    register_all(harness.app());
    harness.drive().await;
    harness.key("1");
    harness.drive().await;
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("o");
    harness.drive().await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    harness.key("l");
    harness.key("l");
    for _ in 0..opening.down {
        harness.key("j");
    }
    harness.drive().await;
    let _ = harness.render();
    harness.key("tab");
    harness.drive().await;
    harness
}

/// One turn answering `text`.
fn reply(text: &str) -> Script {
    Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ])
}

/// The model's draft for Platform: refines `W-PLT-1`, area `PLT`, one `agy` split.
const SPLIT_REPLY: &str = "Here is the rewrite:\n```json\n{\"must\": \"A run can be paused \
    from any screen of the workspace.\", \"how_to_check\": [\"Pause a run from the Backlog\"], \
    \"open_questions\": [\"Does a pause survive a restart?\"], \"refines\": \"W-PLT-1\", \
    \"area\": \"PLT\", \"splits\": [{\"project\": \"agy\", \"area\": \"DRV\", \"must\": \"The \
    driver pauses a session on request.\", \"how_to_check\": [\"Pause one session\"], \
    \"open_questions\": []}]}\n```\n";

/// Types `text` one key at a time: a space is `space`.
fn type_text(harness: &mut Harness, text: &str) {
    for c in text.chars() {
        match c {
            ' ' => harness.key("space"),
            c => harness.key(&c.to_string()),
        }
    }
}

/// `n`, `text` and `Enter`: the rewrite asked for and its turn played.
async fn describe(harness: &mut Harness, text: &str) {
    harness.key("n");
    type_text(harness, text);
    harness.key("enter");
    harness.drive().await;
}

/// Every requirement of `project`.
async fn requirements(store: &MemStore, project: ProjectId) -> Vec<Requirement> {
    store
        .requirements(project, &RequirementFilter::default())
        .await
        .expect("the memory store never fails")
}

/// `key` among `rows`.
fn row<'a>(rows: &'a [Requirement], key: &str) -> &'a Requirement {
    rows.iter()
        .find(|row| row.key == key)
        .unwrap_or_else(|| panic!("{key}: {rows:?}"))
}

/// The tree's selected row: the detail pane's row that opens with the kit cursor `▌`.
fn tree_cursor(frame: &str) -> String {
    frame
        .lines()
        .filter_map(|line| {
            line.split_once("\u{2502}\u{2502}")
                .map(|(_, detail)| detail)
        })
        .find(|detail| detail.starts_with('\u{258c}'))
        .unwrap_or_else(|| panic!("no tree cursor:\n{frame}"))
        .to_owned()
}

/// The column the modal's title starts at, on its top border.
fn title_column(frame: &str) -> usize {
    frame
        .lines()
        .find_map(|line| {
            line.find("new requirement \u{b7} Platform")
                .map(|at| line[..at].chars().count())
        })
        .unwrap_or_else(|| panic!("the modal is drawn:\n{frame}"))
}

/// Platform's scope, its scope row included, for its runs.
fn platform_scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![
            ids::PROJECT_SCOPE_PLATFORM,
            ids::PROJECT_HTUI,
            ids::PROJECT_AGY,
        ],
    }
}

#[tokio::test]
async fn n_opens_the_modal_preset_to_the_workspace() {
    let mut harness = open(Opening::new(world(true).await, Script::default())).await;
    harness.key("n");
    let frame = harness.render();
    assert!(
        frame.contains("What must be true across the workspace?"),
        "{frame}"
    );
    assert!(
        frame.contains("for \u{2039} workspace-wide \u{203a}"),
        "{frame}"
    );
    assert!(
        frame.contains("describe \u{203a} rewrite \u{203a} review"),
        "{frame}"
    );
    insta::assert_snapshot!("describe_100", frame);
}

#[tokio::test]
async fn a_rewrite_reviews_the_model_s_draft_with_its_split() {
    let mut harness = open(Opening::new(world(true).await, reply(SPLIT_REPLY))).await;
    describe(&mut harness, "pause runs anywhere").await;
    let frame = harness.render();
    assert!(
        frame.contains("\u{25c7} new W-PLT-1.? A run can be paused"),
        "the head under its parent: {frame}"
    );
    assert!(
        frame.contains("A run can be paused from any screen"),
        "{frame}"
    );
    assert!(frame.contains("Refines \u{2191} W-PLT-1"), "{frame}");
    assert!(frame.contains("1 of 1 kept"), "{frame}");
    assert!(
        frame.contains("[x] agy DRV The driver pauses a session"),
        "{frame}"
    );
    insta::assert_snapshot!("review_split_100", frame);
}

#[tokio::test]
async fn enter_creates_the_head_and_the_kept_split_and_lands_on_it() {
    let store = world(true).await;
    let mut harness = open(Opening::new(store.clone(), reply(SPLIT_REPLY))).await;
    describe(&mut harness, "pause runs anywhere").await;
    harness.key("enter");
    harness.drive().await;
    let frame = harness.render();
    assert!(
        frame.contains("created W-PLT-1.2 \u{b7} split into R-DRV-2"),
        "{frame}"
    );
    assert!(
        !frame.contains("new requirement \u{b7} Platform"),
        "the modal closed: {frame}"
    );
    assert!(tree_cursor(&frame).contains("W-PLT-1.2"), "{frame}");
    let scope_row = requirements(&store, ids::PROJECT_SCOPE_PLATFORM).await;
    let head = row(&scope_row, "W-PLT-1.2");
    assert_eq!(head.refines_id, Some(ids::REQ_PLT_1));
    assert!(
        head.body.starts_with("# Must\nA run can be paused"),
        "{head:?}"
    );
    assert_eq!(head.rationale, "pause runs anywhere");
    let agy = requirements(&store, ids::PROJECT_AGY).await;
    let split = row(&agy, "R-DRV-2");
    assert_eq!(split.refines_id, Some(head.id));
    assert_eq!(split.area_id, ids::AREA_DRV);
}

#[tokio::test]
async fn a_dropped_split_is_not_created() {
    let store = world(true).await;
    let mut harness = open(Opening::new(store.clone(), reply(SPLIT_REPLY))).await;
    describe(&mut harness, "pause runs anywhere").await;
    harness.key("j");
    harness.key("space");
    assert!(harness.render().contains("0 of 1 kept"));
    harness.key("enter");
    harness.drive().await;
    let frame = harness.render();
    assert!(frame.contains("created W-PLT-1.2"), "{frame}");
    assert!(!frame.contains("created W-PLT-1.2 \u{b7} split"), "{frame}");
    let agy = requirements(&store, ids::PROJECT_AGY).await;
    assert!(
        agy.iter().all(|row| row.key != "R-DRV-2"),
        "nothing was split: {agy:?}"
    );
}

/// The PRD's "works without a model": no light model, the text is reviewed and created as typed.
#[tokio::test]
async fn without_a_light_model_the_text_is_reviewed_as_typed() {
    let store = world(false).await;
    let mut harness = open(Opening::new(store.clone(), Script::default())).await;
    describe(&mut harness, "Runs pause").await;
    let frame = harness.render();
    assert!(
        frame.contains(
            "no light model is set (Settings \u{203a} Prompt \u{203a} Light model): your"
        ),
        "{frame}"
    );
    assert!(
        frame.contains("\u{25c7} new W-PLT-1.? Runs pause"),
        "{frame}"
    );
    assert!(frame.contains("0 of 2 kept"), "{frame}");
    insta::assert_snapshot!("fallback_no_model_100", frame);
    harness.key("enter");
    harness.drive().await;
    assert!(harness.render().contains("created W-PLT-1.2"));
    let head = requirements(&store, ids::PROJECT_SCOPE_PLATFORM).await;
    let head = row(&head, "W-PLT-1.2");
    assert_eq!(head.body, "Runs pause");
    assert_eq!(head.rationale, "", "no rewrite, no rationale");
    assert!(harness.chat_steps().is_empty(), "no turn ran");
}

/// D9: a rewrite the runtime has not answered by the 60th refresh (240 ticks; the shell is not
/// driven meanwhile, so its turn never starts) is cancelled and the text reviewed as typed. Its
/// acceptance, when it comes, is cancelled at once (MOD-55 A-2); its late reply changes nothing,
/// and its run is closed.
#[tokio::test]
async fn a_rewrite_that_never_answers_times_out_after_sixty_refreshes() {
    let store = world(true).await;
    let active = store.active_runs(&platform_scope()).await.expect("count");
    let mut harness = open(Opening::new(store.clone(), reply(SPLIT_REPLY))).await;
    harness.key("n");
    type_text(&mut harness, "Runs pause");
    harness.key("enter");
    assert!(
        harness
            .render()
            .contains("the light model is rewriting your description\u{2026} 0 s"),
        "{}",
        harness.render()
    );
    for _ in 0..239 {
        harness.app().update(Action::Tick);
    }
    let frame = harness.render();
    assert!(
        frame.contains("the light model is rewriting your description\u{2026} 59 s"),
        "not before the 60th refresh: {frame}"
    );
    harness.app().update(Action::Tick);
    let frame = harness.render();
    assert!(
        frame.contains("the rewrite took over 60 s: your text as typed"),
        "{frame}"
    );
    assert!(
        frame.contains("\u{25c7} new W-PLT-1.? Runs pause"),
        "{frame}"
    );
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("\u{25c7} new W-PLT-1.? Runs pause"),
        "the late reply changes nothing: {frame}"
    );
    assert!(!frame.contains("# Must"), "{frame}");
    assert_eq!(harness.chat_steps().len(), 1, "one turn");
    assert_eq!(
        store.active_runs(&platform_scope()).await.expect("count"),
        active,
        "the cancelled turn's run is closed"
    );
}

#[tokio::test]
async fn an_unreadable_reply_falls_back() {
    let mut harness = open(Opening::new(world(true).await, reply("No block, sorry."))).await;
    describe(&mut harness, "Runs pause").await;
    let frame = harness.render();
    assert!(
        frame.contains("the rewrite could not be read: your text as typed"),
        "{frame}"
    );
    assert!(
        frame.contains("\u{25c7} new W-PLT-1.? Runs pause"),
        "{frame}"
    );
}

/// D14: the size is saved under `compose`, and a second shell over the same UI state opens the
/// modal at it.
#[tokio::test]
async fn the_size_persists_across_a_restart() {
    let ui = UiStore::memory();
    let mut first = open(Opening {
        width: 120,
        height: 40,
        ui: ui.clone(),
        ..Opening::new(world(true).await, Script::default())
    })
    .await;
    first.key("n");
    let before = title_column(&first.render());
    first.key("ctrl-right");
    first.key("ctrl-right");
    let wider = title_column(&first.render());
    assert_eq!(before - wider, 4, "8 columns wider, centred");
    first.key("esc");
    assert_eq!(ui.load().state.modals.get("compose"), Some(&(104, 28)));

    let mut second = open(Opening {
        width: 120,
        height: 40,
        ui: ui.clone(),
        ..Opening::new(world(true).await, Script::default())
    })
    .await;
    second.key("n");
    assert_eq!(
        title_column(&second.render()),
        wider,
        "opens at the saved size"
    );
}

#[tokio::test]
async fn f11_maximises() {
    let mut harness = open(Opening {
        width: 80,
        height: 24,
        ..Opening::new(world(true).await, Script::default())
    })
    .await;
    harness.key("n");
    type_text(&mut harness, "Runs pause");
    // The default size is wider than an 80-column body: the box is clamped to it.
    let before = harness.render();
    harness.key("f11");
    let frame = harness.render();
    assert!(
        frame.contains("What must be true across the workspace?"),
        "{frame}"
    );
    assert_eq!(
        title_column(&frame),
        title_column(&before),
        "the body less a one-cell margin: {frame}"
    );
    insta::assert_snapshot!("maximised_80", frame);
    harness.key("f11");
    assert_eq!(harness.render(), before, "and back to the last size");
}

/// D10: on a project's entry the scope is the project and the parent the cursor's requirement.
#[tokio::test]
async fn a_project_requirement_from_the_project_row() {
    let store = world(false).await;
    let mut harness = open(Opening {
        down: 3,
        ..Opening::new(store.clone(), Script::default())
    })
    .await;
    harness.key("n");
    let frame = harness.render();
    assert!(frame.contains("What must this project do?"), "{frame}");
    assert!(frame.contains("for \u{2039} agy \u{203a}"), "{frame}");
    type_text(&mut harness, "A third way to halt");
    harness.key("enter");
    harness.drive().await;
    let frame = harness.render();
    assert!(frame.contains("Refines \u{2191} R-DRV-1 "), "{frame}");
    harness.key("enter");
    harness.drive().await;
    let frame = harness.render();
    assert!(frame.contains("created R-DRV-1.3"), "{frame}");
    let agy = requirements(&store, ids::PROJECT_AGY).await;
    let created = row(&agy, "R-DRV-1.3");
    assert_eq!(created.refines_id, Some(ids::REQ_DRV_1));
    assert_eq!(created.body, "A third way to halt");
}

#[tokio::test]
async fn esc_closes_and_nothing_is_written() {
    let store = world(true).await;
    let before = (
        requirements(&store, ids::PROJECT_SCOPE_PLATFORM).await,
        requirements(&store, ids::PROJECT_AGY).await,
        requirements(&store, ids::PROJECT_HTUI).await,
    );
    let mut harness = open(Opening::new(store.clone(), Script::default())).await;
    harness.key("n");
    type_text(&mut harness, "half a thought");
    harness.key("esc");
    assert!(harness.render().contains("discard this draft?"));
    harness.key("y");
    harness.drive().await;
    let frame = harness.render();
    assert!(
        !frame.contains("new requirement \u{b7} Platform"),
        "the modal closed: {frame}"
    );
    let after = (
        requirements(&store, ids::PROJECT_SCOPE_PLATFORM).await,
        requirements(&store, ids::PROJECT_AGY).await,
        requirements(&store, ids::PROJECT_HTUI).await,
    );
    assert_eq!(after, before, "nothing was written");
    assert!(harness.chat_steps().is_empty(), "no turn ran");
}

/// The model's draft with three checks, two questions and two splits (`htui`, `agy`).
const LONG_REPLY: &str = "```json\n{\"must\": \"A run can be paused from any screen.\", \
    \"how_to_check\": [\"Pause from the Backlog\", \"Pause from the Runs tab\", \"Resume it\"], \
    \"open_questions\": [\"Does a pause survive a restart?\", \"Who may pause?\"], \"refines\": \
    \"W-PLT-1\", \"area\": \"PLT\", \"splits\": [{\"project\": \"htui\", \"area\": \"ENT\", \
    \"must\": \"The TUI offers a pause key.\"}, {\"project\": \"agy\", \"area\": \"DRV\", \
    \"must\": \"The driver pauses a session.\"}]}\n```\n";

/// R3 D-M2: on a 24-row terminal the review scrolls with its cursor: on the last split, that
/// split is drawn.
#[tokio::test]
async fn the_review_scrolls_to_its_cursor_at_80x24() {
    let mut harness = open(Opening {
        width: 80,
        height: 24,
        ..Opening::new(world(true).await, reply(LONG_REPLY))
    })
    .await;
    describe(&mut harness, "pause runs").await;
    let frame = harness.render();
    assert!(
        !frame.contains("[x] agy DRV"),
        "the last split is below the fold: {frame}"
    );
    harness.key("j");
    harness.key("j");
    let frame = harness.render();
    assert!(
        frame.contains("\u{258c}[x] agy DRV The driver pauses a session."),
        "the cursor's row is in view: {frame}"
    );
    insta::assert_snapshot!("review_cursor_80x24", frame);
    // `k` back to the head scrolls up to it.
    harness.key("k");
    harness.key("k");
    let frame = harness.render();
    assert!(
        frame.contains("\u{258c}\u{25c7} new W-PLT-1.?"),
        "the head's row is in view: {frame}"
    );
}

/// R3 D-M1: a rewrite stopped before its acceptance and its modal discarded is still followed
/// after the modal closed: its acceptance cancels it, so the next modal's rewrite goes at once
/// instead of waiting on it.
#[tokio::test]
async fn a_discarded_stopped_rewrite_does_not_hold_the_next_one() {
    let mut harness = open(Opening::new(world(true).await, reply(SPLIT_REPLY))).await;
    harness.key("n");
    type_text(&mut harness, "Runs pause");
    harness.key("enter");
    harness.key("esc");
    harness.key("esc");
    harness.key("esc");
    harness.key("y");
    assert!(
        !harness.render().contains("new requirement \u{b7} Platform"),
        "the modal closed"
    );
    harness.drive().await;
    harness.key("n");
    type_text(&mut harness, "Runs pause");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("the light model is rewriting your description"),
        "the acceptance reached the closed modal's turn and freed the next: {frame}"
    );
    assert!(!frame.contains("stopping the last rewrite"), "{frame}");
}
