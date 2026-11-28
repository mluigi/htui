//! The Chat tab, driven end to end through the chat seam (`R-TUI-6`, MOD-2 milestone 3).
//!
//! Every test here runs a **real** chat: the tab issues `ChatStart`, the harness serves it through
//! an `AgentRuntime`, a scripted driver plays a turn, the recorder writes the rows and the frames
//! come back through the reply channel. Nothing is faked at the tab's boundary, which is why the
//! store assertions below are meaningful — the same rows a live `claude` session would write are
//! the ones these produce.
//!
//! The transport is milestone 2's fake, reached through the same registry the ACP one uses, so no
//! snapshot here depends on a process being installed.
#![cfg(feature = "testkit")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use htui::agent_worker::AgentRuntime;
use htui::app::{Action, TabAction, register_all};
use htui::run_worker::{OrchReply, OrchRequest, RunRuntime, StepAuthor};
use htui::store_worker::{Origin, RequestEnvelope, StoreReply, StoreRequest};
use htui::testkit::Harness;
use htui::ui::tabs::ChatTab;
use htui::ui::tabs::backlog::BacklogTab;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, DriverFuture, PermissionAnswer,
    PermissionRequestId, SessionSpec,
};
use htui_agent::event::{
    DoneEvent, DriverEnvelope, DriverEvent, EditProposalEvent, PermissionOption,
    PermissionOptionKind, PermissionRequestEvent, StopReason, TextChunk, ToolCallEvent, ToolKind,
    ToolResultEvent, ToolResultStatus,
};
use htui_agent::fake::{FakeAdapter, FakeDriver};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, DocumentId, EventKind, ItemId, NewDocument, NewRepo, RepoId,
    RunId, RunMode, RunStatus, RunStep, SessionEvent, SnapshotPhase, StepId, StepOpening,
    StepStatus, Transport,
};
use htui_core::store::{MemStore, ReadStore as _, StepFence, WriteStore as _};
use htui_orch::fake::{FakeIsolator, FakeVerifier};
use htui_orch::{Command, GateAnswer};
use serde_json::json;
use tokio::sync::{Notify, mpsc};

/// The fake mints a fresh session id per session, so a snapshot that showed it would differ on
/// every run. The id itself is asserted where it matters (the store's `session_started` row);
/// here it is substituted so the *layout* is what the snapshot pins.
fn stable() -> insta::Settings {
    let mut settings = insta::Settings::clone_current();
    settings.add_filter(r"fake-[0-9a-f-]{36}", "fake-<session>");
    settings
}

/// A registry row the factory reaches by **row data**: `cli` with stream `fake` (plan D12).
fn scripted_row(id: AgentId, caps_via_transport: Transport) -> Agent {
    Agent {
        id,
        name: "scripted".to_owned(),
        transport: caps_via_transport,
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

/// A harness whose Chat tab talks to a scripted transport, and the store behind it.
///
/// The row is `acp`, so `caps_for` gives it the full profile and the tab renders no capability
/// banner: these tests are about what a *capable* session looks like. The degraded profile has its
/// own test below, over a `cli` row.
async fn harness(script: Script) -> (Harness, MemStore) {
    harness_with(script, Transport::Acp).await
}

/// [`harness`] over a chosen transport, so a test can ask for the degraded capability profile.
async fn harness_with(script: Script, transport: Transport) -> (Harness, MemStore) {
    harness_over(script, transport, |harness| harness).await
}

/// [`harness_with`], the harness passed through `shape` (keys, size) before its first drive.
async fn harness_over(
    script: Script,
    transport: Transport,
    shape: impl FnOnce(Harness) -> Harness,
) -> (Harness, MemStore) {
    let store = MemStore::demo();
    // The fixture's own agents are `acp` rows this build has no adapter for; disabling them leaves
    // the tab exactly one agent to talk to, which is what makes the header deterministic and the
    // choice deliberate rather than alphabetical.
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(&store, &row).await.expect("the row is disabled");
    }
    store
        .upsert_agent(&scripted_row(AgentId::new(), transport), None)
        .await
        .expect("the scripted row lands");

    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let mut factory = DriverFactory::new();
    // The fake stands in for whichever transport the row names, and the factory reaches it by row
    // data alone — `acp`, or `cli` plus `settings.cli.stream` — with no entry for the agent's
    // *name*, which is the `R-AGT-5` shape.
    factory.register("acp", Box::new(SharedAdapter(Arc::clone(&adapter))));
    factory.register("cli/fake", Box::new(SharedAdapter(Arc::clone(&adapter))));

    let mut harness = shape(
        Harness::over(store.clone())
            .with_tab(Box::new(ChatTab::new()))
            // `register_all` names the Chat tab as the replay tab (D39); a hand-registered shell
            // has to say so itself, and the replay cases below go through the same
            // `Action::Replay` the Runs pane emits rather than reaching into the tab.
            .with_replay_tab(ChatTab::ID)
            .with_agent_runtime(AgentRuntime::new(factory).with_grace(Duration::from_millis(0))),
    );
    harness.drive().await;
    (harness, store)
}

/// Types `text` into the composer and submits it.
///
/// A space is `"space"`, because `KeyChord::parse` trims its input and a bare `" "` is not a
/// chord — the composer sees the same `KeyCode::Char(' ')` either way.
fn compose(harness: &mut Harness, text: &str) {
    harness.key("i");
    for ch in text.chars() {
        if ch == ' ' {
            harness.key("space");
        } else {
            harness.key(&ch.to_string());
        }
    }
    harness.key("enter");
}

fn chunk(text: &str) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
        text: text.to_owned(),
        message_id: Some("m1".to_owned()),
    }))
}

fn done() -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
        stop_reason: StopReason::EndTurn,
    }))
}

#[tokio::test]
async fn an_unstarted_chat_names_its_agent_and_asks_for_a_prompt() {
    let (mut harness, _) = harness(Script::default()).await;
    let frame = harness.render();
    // MOD-115 M3: the empty state names its next step, the compose key in force.
    assert!(frame.contains("type a prompt to start a chat"), "{frame}");
    assert!(frame.contains("i composes the first prompt"), "{frame}");
    stable().bind(|| insta::assert_snapshot!("chat_empty", frame));
}

#[tokio::test]
async fn a_streamed_turn_renders_text_a_thought_and_a_folded_tool_call() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ThoughtChunk(TextChunk {
            text: "I should read the file first".to_owned(),
            message_id: Some("t1".to_owned()),
        })),
        chunk("Reading it now. "),
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "src/main.rs".to_owned(),
            tool_kind: ToolKind::Read,
            input: json!({ "path": "src/main.rs" }),
            locations: Vec::new(),
        })),
        ScriptEvent::Emit(DriverEvent::ToolResult(ToolResultEvent {
            tool_call_id: "call-1".to_owned(),
            status: ToolResultStatus::Completed,
            output: Some(json!("fn main() {}")),
            locations: Vec::new(),
            terminal_reason: None,
        })),
        chunk("It is empty."),
        done(),
    ]);
    let (mut harness, store) = harness(script).await;

    compose(&mut harness, "what is in main.rs");
    harness.drive().await;
    stable().bind(|| insta::assert_snapshot!("chat_streamed_turn", harness.render()));

    // The rows behind the screen: the same log a live session writes.
    let step = harness.chat_steps()[0];
    let kinds: Vec<EventKind> = store
        .step_events(step)
        .await
        .expect("the log reads")
        .expect("the chat step has a log")
        .iter()
        .map(|row| row.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::Prompt,
            EventKind::Other,
            EventKind::Thought,
            EventKind::AssistantText,
            EventKind::ToolCall,
            EventKind::ToolResult,
            EventKind::AssistantText,
            EventKind::Done,
        ],
        "the prompt, the banner, and then what the agent did"
    );
}

#[tokio::test]
async fn an_edit_proposal_renders_as_a_diff() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::EditProposal(EditProposalEvent {
            tool_call_id: Some("call-1".to_owned()),
            path: "src/lib.rs".to_owned(),
            diff: "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old line\n+new line\n"
                .to_owned(),
            accepted: Some(true),
        })),
        done(),
    ]);
    let (mut harness, _) = harness(script).await;
    compose(&mut harness, "fix it");
    harness.drive().await;
    stable().bind(|| insta::assert_snapshot!("chat_edit_proposal", harness.render()));
}

#[tokio::test]
async fn a_parked_permission_is_answered_with_a_digit_and_recorded_as_the_users() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "rm -rf build".to_owned(),
            tool_kind: ToolKind::Execute,
            input: json!({ "command": "rm -rf build" }),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: Some("call-1".to_owned()),
            options: vec![
                PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow once".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                },
                PermissionOption {
                    id: "reject".to_owned(),
                    label: "Reject".to_owned(),
                    kind: PermissionOptionKind::RejectOnce,
                },
            ],
        }),
        done(),
    ]);
    let (mut harness, store) = harness(script).await;
    compose(&mut harness, "clean the build");
    harness.drive().await;
    stable().bind(|| insta::assert_snapshot!("chat_permission_inline", harness.render()));

    // `2` is the reject option, and the tab consumes the digit rather than letting the global
    // `1`..`9` tab bindings see it.
    harness.key("2");
    harness.drive().await;
    assert_eq!(
        harness.app().tabs.active_id().map(|id| id.0),
        Some("chat"),
        "a digit answering a permission request must not switch tabs"
    );
    stable().bind(|| insta::assert_snapshot!("chat_permission_answered", harness.render()));

    let step = harness.chat_steps()[0];
    let log = store
        .step_events(step)
        .await
        .expect("the log reads")
        .expect("a log");
    let answer = log
        .iter()
        .find(|row| row.kind == EventKind::PermissionAnswer)
        .expect("the answer is recorded");
    assert_eq!(
        answer.payload.get("by").and_then(serde_json::Value::as_str),
        Some("user"),
        "a human typed it, so ANA-9 §4.3's `by` says user, not policy"
    );
    assert_eq!(
        answer
            .payload
            .get("option_id")
            .and_then(serde_json::Value::as_str),
        Some("reject")
    );
    assert!(
        log.iter().any(|row| row.kind == EventKind::ToolResult
            && row
                .payload
                .get("terminal_reason")
                .and_then(serde_json::Value::as_str)
                == Some("rejected")),
        "a rejected call still gets a result, or a replay would spin forever (§4.3)"
    );
}

/// MOD-115 M3 (MOD-81): the Chat at 80 columns, a request parked. The title is fitted to the
/// narrower border, so it drops the `session ` label and cuts the fields before the ref, never
/// the ref itself; the transcript, the permission strip's key chips and the hints all fit.
#[tokio::test]
async fn the_chat_at_eighty_columns() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "rm -rf build".to_owned(),
            tool_kind: ToolKind::Execute,
            input: json!({ "command": "rm -rf build" }),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: Some("call-1".to_owned()),
            options: vec![
                PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow once".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                },
                PermissionOption {
                    id: "always".to_owned(),
                    label: "Allow always".to_owned(),
                    kind: PermissionOptionKind::AllowAlways,
                },
                PermissionOption {
                    id: "reject".to_owned(),
                    label: "Reject".to_owned(),
                    kind: PermissionOptionKind::RejectOnce,
                },
            ],
        }),
        done(),
    ]);
    let (mut harness, _) =
        harness_over(script, Transport::Acp, |harness| harness.size(80, 24)).await;
    compose(&mut harness, "clean the build");
    harness.drive().await;
    let frame = harness.render();
    let shown = frame.split_once("fake-").map(|(_, tail)| {
        tail.chars()
            .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
            .count()
    });
    assert_eq!(shown, Some(36), "the whole session ref: {frame}");
    assert!(
        frame.contains("run rm -rf build  \u{25d0} running"),
        "{frame}"
    );
    assert!(
        frame.contains("answer   1  Allow once   2  Allow always (agent remembers)   3  Reject"),
        "{frame}"
    );
    stable().bind(|| insta::assert_snapshot!("chat_eighty_columns", frame));
}

#[tokio::test]
async fn a_follow_up_opens_a_second_turn() {
    let script = Script::turns(vec![
        vec![chunk("first answer"), done()],
        vec![chunk("second answer"), done()],
    ]);
    let (mut harness, store) = harness(script).await;
    compose(&mut harness, "one");
    harness.drive().await;
    compose(&mut harness, "two");
    harness.drive().await;
    stable().bind(|| insta::assert_snapshot!("chat_follow_up", harness.render()));

    let step = harness.chat_steps()[0];
    let log = store
        .step_events(step)
        .await
        .expect("the log reads")
        .expect("a log");
    let turns: Vec<i32> = log.iter().map(|row| row.turn).collect();
    assert_eq!(
        turns.iter().max(),
        Some(&1),
        "the follow-up opens turn 1 (`docs/ANA-4.md` §4.1)"
    );
    assert_eq!(
        log.iter()
            .filter(|row| row.kind == EventKind::FollowUp)
            .count(),
        1
    );
}

#[tokio::test]
async fn esc_esc_ends_the_chat_and_closes_its_run() {
    let (mut harness, store) =
        harness(Script::one_turn(vec![chunk("done thinking"), done()])).await;
    compose(&mut harness, "hello");
    harness.drive().await;

    // One `Esc` arms, the second ends: an `Esc` that only leaves the composer cannot end a chat.
    harness.key("esc");
    harness.key("esc");
    harness.drive().await;
    stable().bind(|| insta::assert_snapshot!("chat_ended", harness.render()));

    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    assert_eq!(
        store.active_runs(&scope).await.expect("count"),
        3,
        "the chat's run is closed; only the fixture's own runs are still active (MOD-144: \
         RUN_2 queued, RUN_4 running, RUN_5 parked)"
    );
}

/// `DriverCaps` is authoritative, not `agent.transport`: the tab names what this session cannot
/// do without knowing what a CLI session is (`docs/ANA-4.md` §4.3).
#[tokio::test]
async fn a_degraded_transport_banners_what_it_cannot_do() {
    let (mut harness, _) = harness_with(
        Script::one_turn(vec![chunk("no tools here"), done()]),
        Transport::Cli,
    )
    .await;
    compose(&mut harness, "hello");
    harness.drive().await;
    stable().bind(|| insta::assert_snapshot!("chat_capability_banner", harness.render()));
}

// -------------------------------------------------------------------------------------------
// The staleness re-probe (MOD-2 milestone 5, D55): a chat on a stale `agent_box` row refreshes
// it in the background and is never blocked, delayed or failed by it.
// -------------------------------------------------------------------------------------------

/// The scripted row's `agent_box`, as the store holds it now.
async fn on_box(store: &MemStore) -> Option<AgentBox> {
    store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.name == "scripted")
        .expect("the scripted row is registered")
        .on_box
}

/// The scripted row's id.
async fn scripted_id(store: &MemStore) -> AgentId {
    store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.name == "scripted")
        .expect("the scripted row is registered")
        .agent
        .id
}

/// An `agent_box` row for the scripted agent, last probed at `probed_at`.
fn probed(agent_id: AgentId, probed_at: chrono::DateTime<chrono::Utc>) -> AgentBox {
    AgentBox {
        agent_id,
        box_id: ids::BOX,
        enabled: true,
        version: Some("0.48.0".to_owned()),
        path: None,
        probed_at: Some(probed_at),
        quota: None,
        quota_at: None,
        updated_at: probed_at,
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    }
}

/// D55: the row nobody has probed is refreshed behind the chat, and the probe's **failure** —
/// `command: "unused"` will never spawn — leaves the conversation untouched.
#[tokio::test]
async fn a_chat_on_an_unprobed_row_refreshes_agent_box_in_the_background() {
    let (mut harness, store) = harness(Script::one_turn(vec![chunk("It is empty."), done()])).await;
    assert!(
        on_box(&store).await.is_none(),
        "the fixture probes nothing; this is the row the chat makes stale"
    );

    compose(&mut harness, "what is in main.rs");
    harness.drive_to_end().await;

    let row = on_box(&store)
        .await
        .expect("the background re-probe wrote agent_box");
    assert_eq!(
        row.probe
            .as_ref()
            .and_then(|probe| probe.get("status"))
            .and_then(serde_json::Value::as_str),
        Some("failed"),
        "the scripted launch spawns nothing, and the chat ran anyway: {:?}",
        row.probe
    );
    assert!(!row.enabled, "a launch that will not spawn is not enabled");
    let probed_at = row.probed_at.expect("a probe stamps the row it wrote");
    assert!(
        (chrono::Utc::now() - probed_at) < chrono::TimeDelta::minutes(1),
        "the stamp is this run's, not a fixture's: {probed_at}"
    );

    // And the chat itself is whole: the same log the un-probed run wrote.
    let step = harness.chat_steps()[0];
    let kinds: Vec<EventKind> = store
        .step_events(step)
        .await
        .expect("the log reads")
        .expect("the chat step has a log")
        .iter()
        .map(|row| row.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::Prompt,
            EventKind::Other,
            EventKind::AssistantText,
            EventKind::Done,
        ],
        "a failed re-probe never fails the chat"
    );
}

/// The TTL, through the whole shell: a row probed a minute ago is left exactly as it is, and the
/// same row aged past 24 hours is rewritten.
#[tokio::test]
async fn a_fresh_row_is_not_re_probed_and_a_stale_one_is() {
    let (mut shell, store) = harness(Script::one_turn(vec![chunk("hi"), done()])).await;
    let agent_id = scripted_id(&store).await;
    let fresh = chrono::Utc::now() - chrono::TimeDelta::minutes(1);
    store
        .upsert_agent_box(&probed(agent_id, fresh))
        .await
        .expect("the fresh row lands");

    compose(&mut shell, "one");
    shell.drive_to_end().await;

    let row = on_box(&store).await.expect("the row is still there");
    assert_eq!(
        row.probed_at,
        Some(fresh),
        "a row inside the TTL is not touched"
    );
    assert!(row.enabled, "and its verdict is not rewritten");

    // The same row, aged past the window.
    let (mut shell, store) = harness(Script::one_turn(vec![chunk("hi"), done()])).await;
    let agent_id = scripted_id(&store).await;
    let stale = chrono::Utc::now() - chrono::TimeDelta::hours(25);
    store
        .upsert_agent_box(&probed(agent_id, stale))
        .await
        .expect("the stale row lands");

    compose(&mut shell, "one");
    shell.drive_to_end().await;

    let row = on_box(&store).await.expect("the row is still there");
    assert!(
        row.probed_at.is_some_and(|at| at > stale),
        "a stale row is re-probed: {:?}",
        row.probed_at
    );
    assert_eq!(
        row.probe
            .as_ref()
            .and_then(|probe| probe.get("status"))
            .and_then(serde_json::Value::as_str),
        Some("failed"),
        "and the fresh verdict replaces the stale one: {:?}",
        row.probe
    );
}

/// Review L-3: a row switched off on this box (`agent_box.user_off`) is refused at chat start with
/// one sentence, even when its probe says `ready`, and no chat step is minted.
#[tokio::test]
async fn a_row_switched_off_on_this_box_is_refused_at_chat_start() {
    let (mut harness, store) = harness(Script::one_turn(vec![chunk("hi"), done()])).await;
    let agent_id = scripted_id(&store).await;
    store
        .upsert_agent_box(&probed(agent_id, chrono::Utc::now()))
        .await
        .expect("the ready row lands");
    store
        .set_agent_box_enabled(agent_id, ids::BOX, false)
        .await
        .expect("the switch lands");

    compose(&mut harness, "anyone there");
    harness.drive().await;

    assert!(
        harness.chat_steps().is_empty(),
        "a switched-off row starts no chat"
    );
    let frame = harness.render();
    // The body wraps the sentence, so it is read with the border and the line breaks taken out.
    let body = frame
        .lines()
        .map(|line| line.trim_matches(|c: char| c == '\u{2502}' || c.is_whitespace()))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        body.contains(
            "agent `scripted` is switched off on this box; Settings > Agents, t switches it on"
        ),
        "{frame}"
    );
}

/// Review L-3: a row switched off and on again chats as before; a row never switched is every
/// other test in this file.
#[tokio::test]
async fn a_row_switched_back_on_chats_as_before() {
    let (mut harness, store) = harness(Script::one_turn(vec![chunk("hi"), done()])).await;
    let agent_id = scripted_id(&store).await;
    store
        .set_agent_box_enabled(agent_id, ids::BOX, false)
        .await
        .expect("the switch lands");
    store
        .set_agent_box_enabled(agent_id, ids::BOX, true)
        .await
        .expect("the switch lands");

    compose(&mut harness, "anyone there");
    harness.drive_to_end().await;

    assert_eq!(harness.chat_steps().len(), 1, "the chat started");
    assert!(
        !harness.render().contains("switched off"),
        "no refusal on screen"
    );
}

// -------------------------------------------------------------------------------------------
// Replay (MOD-2 milestone 4, T20): the same tab, the same transcript, over persisted rows.
// -------------------------------------------------------------------------------------------

/// [`stable`] plus the step id in the replay header, which is a fresh UUID whenever the step
/// under replay is one a chat in this test just minted.
fn stable_step() -> insta::Settings {
    let mut settings = stable();
    settings.add_filter(r"step …[0-9a-f]{8} ", "step …<step> ");
    settings
}

/// The transcript area of a rendered frame: everything between the pane's top border and its
/// bottom one. Two lines of chrome above (the shell's header row, the top border, which carries
/// the session as the pane's title since MOD-115 M3 D5) and one below (the bottom border, which
/// carries the hints), all fixed by the layout — which is exactly why the live and the replayed
/// body can be compared line for line.
fn body_lines(render: &str) -> Vec<&str> {
    let lines: Vec<&str> = render.lines().collect();
    lines[2..lines.len() - 1].to_vec()
}

/// A shell over the demo fixture with a Chat tab and nothing running in it.
async fn replay_only() -> Harness {
    let mut harness = Harness::demo()
        .with_tab(Box::new(ChatTab::new()))
        .with_replay_tab(ChatTab::ID);
    harness.settle().await;
    harness
}

/// Opens a step's log in the Chat tab through the action the Runs pane emits (D39).
async fn replay(harness: &mut Harness, step_id: StepId) {
    harness.app().update(Action::Replay { step_id });
    harness.drive().await;
}

/// `R-HIS-2`: a step nobody is running renders through the transcript a live one renders
/// through — the prompt, the tool call and its result folded into one row, the plan, the usage
/// line and the end of the turn.
#[tokio::test]
async fn a_recorded_step_replays_through_the_live_transcript() {
    let mut harness = replay_only().await;
    replay(&mut harness, ids::STEP_PLAN).await;

    let rendered = harness.render();
    let id = ids::STEP_PLAN.to_string();
    let tail = &id[id.len() - 8..];
    assert!(
        rendered.contains(&format!("replay · step …{tail} · 7 rows · read-only")),
        "the header names which step is on screen and that it is over: {rendered}"
    );
    insta::assert_snapshot!("replay_fixture_step", rendered);
}

/// D38: a step this box has no rows for is *unknown*, not empty. Rendering it as an empty
/// conversation is the one reading `R-HIS-1` forbids.
#[tokio::test]
async fn a_step_that_is_not_on_this_box_says_so() {
    let mut harness = replay_only().await;
    replay(&mut harness, ids::STEP_PRD).await;
    insta::assert_snapshot!("replay_missing", harness.render());
}

/// `R-TUI-6`, the property the mode exists for: what a replay draws and what the live session
/// drew are the same lines, because they are the same renderer over the same events. Only the
/// header differs, which is what tells the reader they are looking at history.
#[tokio::test]
async fn a_replayed_turn_renders_the_lines_the_live_one_did() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ThoughtChunk(TextChunk {
            text: "I should read the file first".to_owned(),
            message_id: Some("t1".to_owned()),
        })),
        chunk("Reading it now. "),
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "src/main.rs".to_owned(),
            tool_kind: ToolKind::Read,
            input: json!({ "path": "src/main.rs" }),
            locations: Vec::new(),
        })),
        ScriptEvent::Emit(DriverEvent::ToolResult(ToolResultEvent {
            tool_call_id: "call-1".to_owned(),
            status: ToolResultStatus::Completed,
            output: Some(json!("fn main() {}")),
            locations: Vec::new(),
            terminal_reason: None,
        })),
        chunk("It is empty."),
        done(),
    ]);
    let (mut harness, _) = harness(script).await;
    compose(&mut harness, "what is in main.rs");
    harness.drive().await;
    let live = harness.render();

    let step = harness.chat_steps()[0];
    replay(&mut harness, step).await;
    let replayed = harness.render();
    assert_eq!(
        body_lines(&replayed),
        body_lines(&live),
        "the replayed body is the live body; only the header moved"
    );
    stable_step().bind(|| insta::assert_snapshot!("replay_streamed_turn", replayed));

    // D40: leaving puts the live view back exactly as it was — replay never wrote to it.
    harness.key("esc");
    harness.drive().await;
    assert_eq!(harness.render(), live);
}

/// D40 through the shell: every key the live tab acts on is swallowed, so a finished step
/// cannot be prompted, answered or cancelled. The unit test beside `ChatTab` proves the tab
/// emits nothing; this one proves the screen agrees.
#[tokio::test]
async fn replay_takes_no_prompt_and_no_answer() {
    let (mut harness, _) = harness(Script::one_turn(vec![chunk("hello"), done()])).await;
    compose(&mut harness, "hi");
    harness.drive().await;
    let step = harness.chat_steps()[0];
    replay(&mut harness, step).await;
    let opened = harness.render();

    for pressed in ["i", "enter", "1", "9", "a"] {
        harness.key(pressed);
    }
    harness.drive().await;
    assert_eq!(
        harness.render(),
        opened,
        "no composer opened, no turn was sent, nothing moved"
    );
    assert_eq!(
        harness.chat_steps().len(),
        1,
        "and no second chat was started"
    );
}

/// D41: a request and its answer replay resolved, through the very same `resolve_permission`
/// the live path uses — including the answer the user typed and who typed it.
#[tokio::test]
async fn an_answered_permission_replays_resolved() {
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "rm -rf build".to_owned(),
            tool_kind: ToolKind::Execute,
            input: json!({ "command": "rm -rf build" }),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: Some("call-1".to_owned()),
            options: vec![
                PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow once".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                },
                PermissionOption {
                    id: "reject".to_owned(),
                    label: "Reject".to_owned(),
                    kind: PermissionOptionKind::RejectOnce,
                },
            ],
        }),
        done(),
    ]);
    let (mut harness, _) = harness(script).await;
    compose(&mut harness, "clean the build");
    harness.drive().await;
    harness.key("2");
    harness.drive().await;

    let step = harness.chat_steps()[0];
    replay(&mut harness, step).await;
    let rendered = harness.render();
    assert!(
        rendered.contains("permission  Reject (by user)"),
        "the log says who answered and with which option, by its label: {rendered}"
    );
    stable_step().bind(|| insta::assert_snapshot!("replay_answered_permission", rendered));
}

/// D41's other half: a request nobody ever answered — a session that died with it outstanding —
/// is history, so it renders parked-looking and is **not** answerable. No strip is offered, and
/// the digit that would have answered it live does nothing.
#[tokio::test]
async fn an_unanswered_permission_replays_parked_but_answers_nothing() {
    use chrono::TimeZone as _;
    use htui_core::fixtures::ids;
    use htui_core::model::{EventRole, SessionEvent};

    let store = MemStore::demo();
    let row = |seq: i32, kind: EventKind, payload: serde_json::Value| SessionEvent {
        // A fixture step with no log of its own, so these rows are the whole conversation.
        run_step_id: ids::STEP_PRD,
        seq,
        turn: 0,
        kind,
        role: EventRole::Agent,
        tool_call_id: None,
        payload,
        raw: None,
        at: chrono::Utc
            .timestamp_opt(0, 0)
            .single()
            .expect("epoch is a time"),
    };
    store
        .append_events(
            StepFence::Unleased,
            &[
                row(0, EventKind::Prompt, json!({ "text": "clean the build" })),
                row(
                    1,
                    EventKind::PermissionRequest,
                    json!({ "request_id": "req-1", "tool_call_id": "call-1",
                        "options": [{ "id": "allow", "label": "Allow once",
                                      "kind": "allow_once" }] }),
                ),
            ],
        )
        .await
        .expect("the rows land on the fixture's step");

    let mut harness = Harness::over(store)
        .with_tab(Box::new(ChatTab::new()))
        .with_replay_tab(ChatTab::ID);
    harness.settle().await;
    replay(&mut harness, ids::STEP_PRD).await;
    let opened = harness.render();
    assert!(
        opened.contains("permission  waiting on you"),
        "the row says the agent asked and nobody answered: {opened}"
    );
    insta::assert_snapshot!("replay_parked_permission", opened);

    harness.key("1");
    harness.drive().await;
    assert_eq!(
        harness.render(),
        opened,
        "a finished step answers nothing, however parked its last row looks"
    );
}

// -------------------------------------------------------------------------------------------
// A promoted graph step (MOD-4 plan D164, D165, blueprint §10): the Chat tab drives the step the
// walk parked, on that step's own log.
// -------------------------------------------------------------------------------------------

/// The graph walk's transport: every session plays one turn and ends it, unless a stall is armed
/// for the next one.
#[derive(Debug, Default)]
struct Walks {
    stall: Mutex<Option<Stall>>,
}

impl Walks {
    /// The next walk session waits on `stall` before its first event.
    fn stall_next(&self, stall: Stall) {
        *self.stall.lock().expect("the slot") = Some(stall);
    }
}

/// A stalled session's three signals.
#[derive(Debug, Clone, Default)]
struct Stall {
    reached: Arc<Notify>,
    release: Arc<Notify>,
    dropped: Arc<AtomicBool>,
}

/// Lets the test keep the walk transport it arms stalls on.
#[derive(Debug)]
struct SharedWalks(Arc<Walks>);

impl htui_agent::registry::TransportBuilder for SharedWalks {
    fn build(
        &self,
        agent: &Agent,
        _on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        Ok(Box::new(WalkDriver {
            inner: FakeDriver::new(agent.name.clone(), caps, Script::one_turn(vec![done()])),
            stall: self.0.stall.lock().expect("the slot").take(),
        }))
    }
}

/// One walk session's driver.
#[derive(Debug)]
struct WalkDriver {
    inner: FakeDriver,
    stall: Option<Stall>,
}

impl AgentDriver for WalkDriver {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> DriverFuture<'a, Box<dyn AgentSession>> {
        let inner = self.inner.start(spec, prompt);
        let stall = self.stall.clone();
        Box::pin(async move {
            let session = inner.await?;
            Ok(match stall {
                None => session,
                Some(stall) => Box::new(Stalled {
                    inner: session,
                    stall,
                    released: false,
                }) as Box<dyn AgentSession>,
            })
        })
    }
}

/// A session that waits on its [`Stall`] before its first event, and says when it is dropped.
#[derive(Debug)]
struct Stalled {
    inner: Box<dyn AgentSession>,
    stall: Stall,
    released: bool,
}

impl Drop for Stalled {
    fn drop(&mut self) {
        self.stall.dropped.store(true, Ordering::SeqCst);
    }
}

impl AgentSession for Stalled {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(&'a mut self) -> DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if !self.released {
                self.stall.reached.notify_one();
                self.stall.release.notified().await;
                self.released = true;
            }
            self.inner.next_event().await
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> DriverFuture<'a, ()> {
        self.inner.cancel(grace)
    }
}

/// Blueprint D203's author: one document of the phase's `output_kind` per step, so a parked gate
/// has the output an accept needs.
#[derive(Debug)]
struct OutputAuthor;

impl StepAuthor for OutputAuthor {
    fn document(&self, item: ItemId, step: &RunStep, phase: &SnapshotPhase) -> Option<NewDocument> {
        Some(NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: phase.output_kind.clone(),
            title: format!("{} (attempt {})", phase.output_kind, step.attempt),
            body: "authored".to_owned(),
            produced_by_step_id: Some(step.id),
            created_by: ids::USER,
            created_at: chrono::Utc::now(),
        })
    }
}

/// MOD-37 M5 (H-1, H-11): `row` with both of ACP's restore routes off, so its caps say no
/// `resume` and a promotion of its step opens with the handoff prompt.
fn handoff_only(mut row: Agent) -> Agent {
    row.settings["acp"] = json!({ "session": { "load": false, "resume": false } });
    row
}

/// Blueprint F-O: the demo with its own agents disabled, the scripted `acp` row probed ready on
/// the demo box (the candidate chain's rung 3), and a primary repo for the demo project, whose
/// tree the promoted step chats in. The row hands off on promotion ([`handoff_only`]).
async fn graph_store() -> MemStore {
    graph_store_with(handoff_only).await
}

/// MOD-37 M5: [`graph_store`] with the scripted row's default ACP settings, so its caps say
/// `resume` and a promotion of a step with a banner resumes the step's own session.
async fn resumable_graph_store() -> MemStore {
    graph_store_with(|row| row).await
}

/// [`graph_store`]'s body, with the scripted row passed through `row` before it lands.
async fn graph_store_with(row: fn(Agent) -> Agent) -> MemStore {
    let store = MemStore::demo();
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(&store, &row).await.expect("the row is disabled");
    }
    let agent_id = AgentId::new();
    store
        .upsert_agent(&row(scripted_row(agent_id, Transport::Acp)), None)
        .await
        .expect("the scripted row lands");
    store
        .upsert_agent_box(&probed(agent_id, chrono::Utc::now()))
        .await
        .expect("the agent_box row lands");
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
    // MOD-41 OQ-5: the store loop's sweep on a `tui` box claims every queued row of the box, and
    // the demo seeds one (`RUN_2` on `FEAT-3`). Its walk would play the sessions a case scripts
    // for its own run, so the fixture ends it: every run a case sees is one it started.
    store
        .finish_run(ids::RUN_2, RunStatus::Cancelled, None, chrono::Utc::now())
        .await
        .expect("the seeded run is queued and cancellable");
    store
}

/// The run runtime over the fakes, walking with `walks`.
fn run_runtime(walks: &Arc<Walks>) -> RunRuntime {
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(SharedWalks(Arc::clone(walks))));
    RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        factory,
    )
    .with_author(Arc::new(OutputAuthor))
}

/// The chat runtime, whose sessions play `chat`.
fn chat_runtime(chat: Script) -> AgentRuntime {
    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(chat);
    let mut factory = DriverFactory::new();
    factory.register("acp", Box::new(SharedAdapter(adapter)));
    AgentRuntime::new(factory).with_grace(Duration::ZERO)
}

/// A shell with a Chat tab, both runtimes, and the graph fixture behind them.
async fn promotion_harness(chat: Script) -> (Harness, MemStore) {
    promotion_harness_over(graph_store().await, chat).await
}

/// [`promotion_harness`] over `store`.
async fn promotion_harness_over(store: MemStore, chat: Script) -> (Harness, MemStore) {
    let mut harness = Harness::over(store.clone())
        .with_tab(Box::new(ChatTab::new()))
        .with_replay_tab(ChatTab::ID)
        .with_agent_runtime(chat_runtime(chat))
        .with_run_runtime(run_runtime(&Arc::new(Walks::default())));
    harness.drive().await;
    (harness, store)
}

/// `R` for the demo's open `ANA-2`: manual, default scope.
fn start_run() -> StoreRequest {
    StoreRequest::Orch(OrchRequest::Command(Command::StartRun {
        item: ids::HTUI_ANA_2,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }))
}

/// The latest step at `position` of `run`.
async fn step_at(store: &MemStore, run: RunId, position: i32) -> RunStep {
    store
        .run_steps(run)
        .await
        .expect("the read answers")
        .into_iter()
        .filter(|step| step.position == position)
        .max_by_key(|step| step.attempt)
        .expect("a step at the position")
}

/// Starts `ANA-2` through the shell and returns its run and the step the walk parked at.
async fn parked(harness: &mut Harness, store: &MemStore) -> (RunId, RunStep) {
    harness.app().update(Action::Store(start_run()));
    harness.drive().await;
    let runs = store.runs(ids::HTUI_ANA_2).await.expect("the read answers");
    assert_eq!(runs.len(), 1, "one run of the item: {runs:?}");
    let step = step_at(store, runs[0].id, 0).await;
    assert_eq!(
        step.status,
        StepStatus::AwaitingApproval,
        "the first phase gates"
    );
    (runs[0].id, step)
}

/// The Runs pane's `p`, as the shell receives it (D165).
async fn promote(harness: &mut Harness, run: RunId, step: StepId) {
    harness.app().update(Action::Promote { run, step });
    harness.drive().await;
}

/// The step's persisted log.
async fn log_of(store: &MemStore, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("the log reads")
        .expect("the step has a log")
}

/// Plan D165: promoting a parked step opens the Chat tab on **that** step — the session the
/// runtime starts records against the step's own id — and the header says it is a promotion,
/// which phase, and how it opened (this row's settings turn resume off, so it opens with the
/// handoff prompt).
#[tokio::test]
async fn promotion_opens_the_chat_on_the_same_step() {
    let (mut harness, store) = promotion_harness(Script::one_turn(vec![
        chunk("Picking the step back up."),
        done(),
    ]))
    .await;
    let (run, step) = parked(&mut harness, &store).await;

    promote(&mut harness, run, step.id).await;

    assert_eq!(harness.app().status, None, "nothing was refused");
    assert_eq!(
        harness.app().tabs.active_id(),
        Some(ChatTab::ID),
        "the shell focused the tab that drives chats"
    );
    assert_eq!(
        harness.chat_steps(),
        vec![step.id],
        "the chat's session is the promoted step's"
    );
    let rendered = harness.render();
    assert!(
        rendered.contains(&format!(
            "promoted · {} · handoff · scripted · sonnet",
            step.phase_name
        )),
        "the header names the promotion: {rendered}"
    );
    // The session ref is the one field of the header that exists to be read back (a later
    // `session/load`), so it is never the one the border cuts: all 36 characters of the fake's id
    // are on screen, and the snapshot's filter matches the whole of it.
    let shown = rendered.split_once("fake-").map(|(_, tail)| {
        tail.chars()
            .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
            .count()
    });
    assert_eq!(
        shown,
        Some(36),
        "the header shows the whole session ref: {rendered}"
    );
    stable().bind(|| insta::assert_snapshot!("chat_promoted", rendered));
}

/// MOD-37 M5 (R-48): an ACP row whose caps say `resume` resumes a promoted step that has a
/// banner. The header says `resumed`, the opening is the resume sentence, and the step records
/// that it resumed. The fake's banner reports `spec.resume`, which is the step's own
/// `fake-<step>` banner id, so the banner matches.
#[tokio::test]
async fn an_acp_promotion_with_a_banner_resumes_its_session() {
    let (mut harness, store) = promotion_harness_over(
        resumable_graph_store().await,
        Script::one_turn(vec![chunk("Picking the step back up."), done()]),
    )
    .await;
    let (run, step) = parked(&mut harness, &store).await;

    promote(&mut harness, run, step.id).await;

    assert_eq!(harness.app().status, None, "nothing was refused");
    assert_eq!(harness.chat_steps(), vec![step.id]);
    let rendered = harness.render();
    assert!(
        rendered.contains(&format!(
            "promoted · {} · resumed · scripted · sonnet",
            step.phase_name
        )),
        "the header says the session resumed: {rendered}"
    );
    let log = log_of(&store, step.id).await;
    let follow_up = log
        .iter()
        .find(|row| row.kind == EventKind::FollowUp)
        .expect("the opening is recorded");
    assert_eq!(
        follow_up
            .payload
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some(htui_orch::promote::RESUME_OPENING),
        "the opening is the resume sentence"
    );
    let runs = store.runs(ids::HTUI_ANA_2).await.expect("the read answers");
    let summary = runs
        .iter()
        .flat_map(|run| &run.steps)
        .find(|summary| summary.id == step.id)
        .expect("the step is on the item's run");
    assert_eq!(summary.opening, Some(StepOpening::Resumed));
}

/// Review L-3: promoting a step whose agent is switched off on this box (`agent_box.user_off`) is
/// refused with the chat-start sentence, and no session is started.
///
/// Re-review Low-3 pins what the refusal leaves, which is the `agent is disabled` refusal's state:
/// the engine wrote the promotion before the chat runtime refused it, so the step stays
/// `awaiting_approval` **with** `promoted_at` set, the run stays parked with no failure, and the
/// step's log gains nothing. Switching the agent back on and promoting again opens the chat.
#[tokio::test]
async fn promoting_onto_a_row_switched_off_on_this_box_is_refused() {
    let (mut harness, store) =
        promotion_harness(Script::one_turn(vec![chunk("Here."), done()])).await;
    let (run, step) = parked(&mut harness, &store).await;
    // After the walk, so the switch gates the promotion and not the run's own agent choice.
    let agent = scripted_id(&store).await;
    store
        .set_agent_box_enabled(agent, ids::BOX, false)
        .await
        .expect("the switch lands");
    let logged = log_of(&store, step.id).await.len();

    promote(&mut harness, run, step.id).await;

    assert_eq!(
        harness.app().status.as_deref(),
        Some(
            "promote_step: constraint violated: agent `scripted` is switched off on this box; \
             Settings > Agents, t switches it on"
        )
    );
    assert!(harness.chat_steps().is_empty(), "no session was started");
    let after = step_at(&store, run, step.position).await;
    assert_eq!(after.id, step.id, "no new attempt");
    assert_eq!(after.status, StepStatus::AwaitingApproval);
    assert!(
        after.promoted_at.is_some(),
        "the engine's promotion write stands: the step is promoted with no chat"
    );
    let row = store
        .run(run)
        .await
        .expect("the read answers")
        .expect("the run exists");
    assert_eq!(
        row.status,
        RunStatus::AwaitingApproval,
        "the run stays parked"
    );
    assert_eq!(row.failure, None);
    assert_eq!(
        log_of(&store, step.id).await.len(),
        logged,
        "no opening was written to the step's log"
    );

    store
        .set_agent_box_enabled(agent, ids::BOX, true)
        .await
        .expect("the switch lands");
    promote(&mut harness, run, step.id).await;
    assert_eq!(
        harness.chat_steps(),
        vec![step.id],
        "switched back on, the same step promotes into a chat"
    );
}

/// Review L-3: a row switched off and back on promotes as before.
#[tokio::test]
async fn promoting_onto_a_row_switched_back_on_opens_the_chat() {
    let (mut harness, store) =
        promotion_harness(Script::one_turn(vec![chunk("Here."), done()])).await;
    let (run, step) = parked(&mut harness, &store).await;
    let agent_id = scripted_id(&store).await;
    store
        .set_agent_box_enabled(agent_id, ids::BOX, false)
        .await
        .expect("the switch lands");
    store
        .set_agent_box_enabled(agent_id, ids::BOX, true)
        .await
        .expect("the switch lands");

    promote(&mut harness, run, step.id).await;

    assert_eq!(harness.app().status, None, "nothing was refused");
    assert_eq!(harness.chat_steps(), vec![step.id], "the step's session");
}

/// ANA-5 criterion 17: a message composed in the promoted chat is a `follow_up` on the step's own
/// log, and every turn the chat opens comes after the ones the walk wrote.
#[tokio::test]
async fn a_follow_up_lands_at_the_next_turn_of_the_step() {
    let (mut harness, store) = promotion_harness(Script::turns(vec![
        vec![chunk("Picking the step back up."), done()],
        vec![chunk("Done as asked."), done()],
    ]))
    .await;
    let (run, step) = parked(&mut harness, &store).await;
    let walked = log_of(&store, step.id).await;
    let last_turn = walked
        .iter()
        .map(|row| row.turn)
        .max()
        .expect("the walk wrote rows");

    promote(&mut harness, run, step.id).await;
    compose(&mut harness, "tighten the summary");
    harness.drive().await;

    let log = log_of(&store, step.id).await;
    assert!(
        log.iter().all(|row| row.run_step_id == step.id),
        "one log, one step"
    );
    let follow_ups: Vec<i32> = log
        .iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .map(|row| row.turn)
        .collect();
    assert_eq!(
        follow_ups,
        vec![last_turn + 1, last_turn + 2],
        "the opening, then the composed message, each opening the step's next turn"
    );
    let seqs: Vec<i32> = log.iter().map(|row| row.seq).collect();
    assert_eq!(
        seqs,
        (0..i32::try_from(log.len()).expect("a short log")).collect::<Vec<_>>(),
        "the log stays gapless across the promotion"
    );
    assert!(
        log.iter()
            .any(|row| row.kind == EventKind::AssistantText && row.turn == last_turn + 2),
        "the agent's answer is on the composed message's turn"
    );
}

/// Blueprint D205: a promotion mints no `run(kind='chat')`. The run count is the same with the
/// promoted chat live as before it — a fresh chat would have added a running one.
#[tokio::test]
async fn promotion_writes_no_chat_run() {
    let (mut harness, store) =
        promotion_harness(Script::one_turn(vec![chunk("Here."), done()])).await;
    let (run, step) = parked(&mut harness, &store).await;
    let scope = htui_core::model::Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let before = store.active_runs(&scope).await.expect("count");

    promote(&mut harness, run, step.id).await;

    assert_eq!(harness.chat_steps(), vec![step.id], "a chat is live");
    assert_eq!(
        store.active_runs(&scope).await.expect("count"),
        before,
        "and no run was minted for it"
    );
    assert_eq!(
        store
            .runs(ids::HTUI_ANA_2)
            .await
            .expect("the read answers")
            .len(),
        1,
        "the item still has its one graph run"
    );
}

/// Plan D165: ending the promoted chat (`Esc Esc`) ends the session only. The step stays parked
/// and promoted, and the run stays `awaiting_approval`, for the Runs pane's `A`.
#[tokio::test]
async fn a_promoted_session_end_leaves_the_step_awaiting() {
    let (mut harness, store) =
        promotion_harness(Script::one_turn(vec![chunk("Here."), done()])).await;
    let (run, step) = parked(&mut harness, &store).await;
    promote(&mut harness, run, step.id).await;

    harness.key("esc");
    harness.key("esc");
    harness.drive().await;

    let after = step_at(&store, run, 0).await;
    assert_eq!(after.id, step.id);
    assert_eq!(after.status, StepStatus::AwaitingApproval);
    assert!(after.promoted_at.is_some(), "the step is still promoted");
    assert_eq!(
        store
            .run(run)
            .await
            .expect("the read answers")
            .expect("the run")
            .status,
        RunStatus::AwaitingApproval
    );
    assert!(
        harness.render().contains("this chat has ended"),
        "the tab shows the session over"
    );
}

/// ANA-5 criterion 18: the handoff opening is **one** `follow_up` row at the step's next turn —
/// not a second `prompt` — and the step's `prompt_digest` stays the original prompt's.
#[tokio::test]
async fn the_handoff_opening_is_one_follow_up_row() {
    let (mut harness, store) =
        promotion_harness(Script::one_turn(vec![chunk("Here."), done()])).await;
    let (run, step) = parked(&mut harness, &store).await;
    let walked = log_of(&store, step.id).await;
    let last_seq = walked
        .iter()
        .map(|row| row.seq)
        .max()
        .expect("the walk wrote rows");
    let last_turn = walked
        .iter()
        .map(|row| row.turn)
        .max()
        .expect("the walk wrote rows");

    promote(&mut harness, run, step.id).await;

    let log = log_of(&store, step.id).await;
    let prompts: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::Prompt)
        .collect();
    assert_eq!(prompts.len(), 1, "one prompt row: the walk's");
    assert_eq!(prompts[0].seq, 0);
    let follow_ups: Vec<&SessionEvent> = log
        .iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .collect();
    assert_eq!(follow_ups.len(), 1, "one follow_up row: the opening");
    assert_eq!(
        follow_ups[0].seq,
        last_seq + 1,
        "right after the walk's last row"
    );
    assert_eq!(follow_ups[0].turn, last_turn + 1);
    let text = follow_ups[0]
        .payload
        .get("text")
        .and_then(serde_json::Value::as_str)
        .expect("the opening carries its text");
    assert!(
        !text.is_empty() && text != htui_orch::promote::RESUME_OPENING,
        "the handoff prompt, not the resume sentence: {text}"
    );
    assert_eq!(
        step_at(&store, run, 0).await.prompt_digest,
        step.prompt_digest,
        "the step's digest is the walk's prompt's"
    );
}

/// Blueprint D185: the runtime overwrites `chat_live` with what the process knows, so accepting
/// the artefact while its chat is live is refused with `ChatLive(Some)`'s sentence; once the chat
/// has ended the same command accepts, and the walk goes on to the next phase.
#[tokio::test]
async fn accept_is_refused_while_the_promoted_chat_is_live() {
    let (mut harness, store) =
        promotion_harness(Script::one_turn(vec![chunk("Here."), done()])).await;
    let (run, step) = parked(&mut harness, &store).await;
    promote(&mut harness, run, step.id).await;
    let accept = || {
        Action::Store(StoreRequest::Orch(OrchRequest::Command(
            Command::AcceptArtifact {
                run,
                step: step.id,
                chat_live: false,
            },
        )))
    };

    harness.app().update(accept());
    harness.drive().await;
    assert_eq!(
        harness.app().status.as_deref(),
        Some(
            format!(
                "accept_artifact: step {} is being chatted with; end that chat first (Chat tab, \
                 Esc Esc)",
                step.id
            )
            .as_str()
        )
    );

    // The Chat tab kept the focus the promotion gave it: `Esc Esc` ends its session.
    harness.key("esc");
    harness.key("esc");
    harness.drive().await;
    harness.app().status = None;
    harness.app().update(accept());
    harness.drive().await;

    assert_eq!(harness.app().status, None, "the accept went through");
    assert_eq!(
        step_at(&store, run, 0).await.status,
        StepStatus::Done,
        "the promoted step is accepted"
    );
    let next = step_at(&store, run, 1).await;
    assert_ne!(
        next.phase_name, step.phase_name,
        "and the walk moved on: {next:?}"
    );
}

/// Blueprint D212 (review H3): while a step of the run is chatted with, every verb that would move
/// the run under the chat — approve, reject, retry, select and cancel — is refused with
/// `ChatLive(Some)`'s sentence and nothing moves; the chat stays live, because cancel does not end
/// it. Once the chat has ended (`Esc Esc`) the same approve goes through.
#[tokio::test]
async fn the_run_s_verbs_are_refused_while_the_promoted_chat_is_live() {
    let (mut harness, store) =
        promotion_harness(Script::one_turn(vec![chunk("Here."), done()])).await;
    let (run, step) = parked(&mut harness, &store).await;
    promote(&mut harness, run, step.id).await;
    let approve = || {
        Action::Store(StoreRequest::Orch(OrchRequest::Command(
            Command::AnswerGate {
                run,
                step: step.id,
                answer: GateAnswer::Approved,
            },
        )))
    };
    let refusal = format!(
        "step {} is being chatted with; end that chat first (Chat tab, Esc Esc)",
        step.id
    );

    let verbs = [
        ("answer_gate", approve()),
        (
            "answer_gate",
            Action::Store(StoreRequest::Orch(OrchRequest::Command(
                Command::AnswerGate {
                    run,
                    step: step.id,
                    answer: GateAnswer::Rejected {
                        note: "not yet".to_owned(),
                    },
                },
            ))),
        ),
        (
            "retry_step",
            Action::Store(StoreRequest::Orch(OrchRequest::Command(
                Command::RetryStep { run, step: step.id },
            ))),
        ),
        (
            "select_fanout",
            Action::Store(StoreRequest::Orch(OrchRequest::Command(
                Command::SelectFanout {
                    run,
                    position: step.position,
                    attempt: step.attempt,
                    winner: step.id,
                },
            ))),
        ),
        (
            "cancel_run",
            Action::Store(StoreRequest::Orch(OrchRequest::Command(
                Command::CancelRun { run },
            ))),
        ),
    ];
    for (name, verb) in verbs {
        harness.app().status = None;
        harness.app().update(verb);
        harness.drive().await;
        assert_eq!(
            harness.app().status.as_deref(),
            Some(format!("{name}: {refusal}").as_str()),
            "{name} is refused while the chat is live"
        );
    }
    let after = step_at(&store, run, 0).await;
    assert_eq!(
        (after.id, after.status),
        (step.id, StepStatus::AwaitingApproval),
        "the step did not move"
    );
    assert_eq!(
        store
            .run(run)
            .await
            .expect("the read answers")
            .expect("the run")
            .status,
        RunStatus::AwaitingApproval,
        "nor did the run"
    );
    assert_eq!(
        harness.chat_steps(),
        vec![step.id],
        "and the chat is still live: a refused cancel does not end it"
    );

    harness.key("esc");
    harness.key("esc");
    harness.drive().await;
    harness.app().status = None;
    harness.app().update(approve());
    harness.drive().await;

    assert_eq!(harness.app().status, None, "the approve went through");
    assert_eq!(
        step_at(&store, run, 0).await.status,
        StepStatus::Done,
        "the promoted step is approved"
    );
}

/// Blueprint D212, through the Runs pane's keys: the pane greys the run's verbs while the promoted
/// chat is live, and ungreys them once `Esc Esc` has ended it. The pane refuses a greyed key
/// itself and sends nothing, so its verdicts have to be read again when the chat ends: the loop
/// publishes a `Changed` frame for the item then, and the pane re-reads its runs and verdicts.
#[tokio::test]
async fn the_runs_pane_ungreys_the_run_s_verbs_when_the_chat_ends() {
    let store = graph_store().await;
    let mut harness = Harness::over(store.clone())
        .with_tab(Box::new(BacklogTab::new()))
        .with_tab(Box::new(ChatTab::new()))
        .with_replay_tab(ChatTab::ID)
        .with_agent_runtime(chat_runtime(Script::one_turn(vec![chunk("Here."), done()])))
        .with_run_runtime(run_runtime(&Arc::new(Walks::default())));
    harness.drive().await;
    let platform = MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|workspace| workspace.slug == "platform")
        .expect("the demo fixture holds the `platform` workspace");
    harness.app().update(Action::SetScope {
        workspace: platform,
    });
    harness.drive().await;
    // htui `ANA-2`, one row below the arrival row, on the Runs sub-tab.
    harness.key("j");
    harness.drive().await;
    harness.key("l");
    harness.key("R");
    harness.drive().await;
    let runs = store.runs(ids::HTUI_ANA_2).await.expect("the read answers");
    assert_eq!(runs.len(), 1, "`R` started one run: {runs:?}");
    let run = runs[0].id;
    let step = step_at(&store, run, 0).await;
    assert_eq!(
        step.status,
        StepStatus::AwaitingApproval,
        "parked at the gate"
    );

    harness.key("p");
    harness.drive().await;
    assert_eq!(
        harness.chat_steps(),
        vec![step.id],
        "the promoted chat is live"
    );
    let backlog = || Action::Tab(TabAction::Focus(BacklogTab::ID));
    harness.app().update(backlog());
    harness.app().status = None;
    harness.key("a");
    harness.drive().await;
    assert_eq!(
        harness.app().status,
        Some(format!(
            "step {} is being chatted with; end that chat first (Chat tab, Esc Esc)",
            step.id
        )),
        "the pane greys `a` while the chat is live"
    );

    harness
        .app()
        .update(Action::Tab(TabAction::Focus(ChatTab::ID)));
    harness.key("esc");
    harness.key("esc");
    harness.drive().await;
    harness.app().update(backlog());
    harness.app().status = None;
    harness.key("a");
    harness.drive().await;

    assert_eq!(
        harness.app().status,
        None,
        "the pane sent `a` once the chat had ended"
    );
    assert_eq!(
        step_at(&store, run, 0).await.status,
        StepStatus::Done,
        "the promoted step is approved"
    );
}

/// Blueprint D185: the tab holds one session, so a second promotion while a chat is open is
/// refused with `ChatLive(None)`'s sentence.
///
/// The refused request is an `Orch` one from the Chat tab, like the promotion that opened the
/// chat, so it is the newest of that kind in the shell's staleness index. The live chat's frames
/// must go on reaching the tab regardless: the next answer renders, and `Esc Esc` still ends it.
#[tokio::test]
async fn a_second_promotion_is_refused_while_a_chat_is_open() {
    let (mut harness, store) = promotion_harness(Script::turns(vec![
        vec![chunk("Here."), done()],
        vec![chunk("Done as asked."), done()],
    ]))
    .await;
    let (run, step) = parked(&mut harness, &store).await;
    promote(&mut harness, run, step.id).await;

    promote(&mut harness, run, step.id).await;

    assert_eq!(
        harness.app().status.as_deref(),
        Some("promote_step: end the open chat first (Chat tab, Esc Esc)")
    );
    assert_eq!(harness.chat_steps(), vec![step.id], "no second session");

    compose(&mut harness, "tighten the summary");
    harness.drive().await;
    let rendered = harness.render();
    assert!(
        rendered.contains("Done as asked."),
        "the live chat's answer still reaches the tab: {rendered}"
    );

    harness.key("esc");
    harness.key("esc");
    harness.drive().await;
    let rendered = harness.render();
    assert!(
        rendered.contains("this chat has ended"),
        "and its end does too: {rendered}"
    );
}

/// Blueprint D185, for the race the run runtime's guard cannot see: two promotions sent before
/// either is bound both find no chat live, so both pass `chat_open`. The chat runtime is the last
/// place to refuse the second: one session is started on the step, its opening is one
/// `follow_up`, and the tab is left driving it with the refusal on the status line.
#[tokio::test]
async fn two_promotions_before_a_bind_start_one_session() {
    let (mut harness, store) = promotion_harness(Script::one_turn(vec![
        chunk("Picking the step back up."),
        done(),
    ]))
    .await;
    let (run, step) = parked(&mut harness, &store).await;

    harness.app().update(Action::Promote { run, step: step.id });
    harness.app().update(Action::Promote { run, step: step.id });
    harness.drive().await;

    assert_eq!(
        harness.app().status.as_deref(),
        Some("promote_step: end the open chat first (Chat tab, Esc Esc)")
    );
    assert_eq!(harness.chat_steps(), vec![step.id], "one session");
    let openings = log_of(&store, step.id)
        .await
        .into_iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .count();
    assert_eq!(openings, 1, "one session opened the step");
    let rendered = harness.render();
    assert!(
        rendered.contains("Picking the step back up."),
        "the tab drives the one session: {rendered}"
    );

    harness.key("esc");
    harness.key("esc");
    harness.drive().await;
    let rendered = harness.render();
    assert!(
        rendered.contains("this chat has ended"),
        "and can end it: {rendered}"
    );
}

/// Blueprint §10.4 step 4: promoting a step whose walk is live on this process preempts the walk
/// — its session is dropped, which kills the agent — and the chat opens on the same step.
///
/// Through the store loop rather than the harness: the harness settles every walk before it
/// renders (H-5), and this walk only ends by being preempted.
#[tokio::test]
async fn promoting_a_running_step_preempts_its_walk() {
    let store = graph_store().await;
    let walks = Arc::new(Walks::default());
    let stall = Stall::default();
    walks.stall_next(stall.clone());
    let (requests, requests_rx) = mpsc::unbounded_channel();
    let (replies_tx, mut replies) = mpsc::unbounded_channel();
    let _worker = htui::store_worker::spawn_with_runtimes(
        htui_store::Started::detached(htui_store::Backend::memory(store.clone())),
        requests_rx,
        replies_tx,
        chat_runtime(Script::one_turn(vec![chunk("Taking over."), done()])),
        run_runtime(&walks),
    );
    let send = |seq, origin, request| {
        requests
            .send(RequestEnvelope {
                seq,
                origin,
                request,
            })
            .expect("the worker is running");
    };

    send(1, Origin::App, start_run());
    tokio::time::timeout(Duration::from_secs(20), stall.reached.notified())
        .await
        .expect("the walk's session started");
    let runs = store.runs(ids::HTUI_ANA_2).await.expect("the read answers");
    let run = runs[0].id;
    let step = step_at(&store, run, 0).await;
    assert_eq!(step.status, StepStatus::Running, "the walk is mid-session");

    let chat = Origin::Tab(ChatTab::ID);
    send(
        2,
        chat.clone(),
        StoreRequest::Orch(OrchRequest::Command(Command::PromoteStep {
            run,
            step: step.id,
            chat_open: false,
        })),
    );
    let mut at_two = Vec::new();
    while at_two.len() < 2 {
        let envelope = tokio::time::timeout(Duration::from_secs(20), replies.recv())
            .await
            .expect("the worker answers")
            .expect("the worker is running");
        if envelope.seq == 2 {
            at_two.push(envelope.reply);
        }
    }

    assert!(
        matches!(&at_two[0], StoreReply::Orch(OrchReply::Promoted { step: promoted, .. }) if *promoted == step.id),
        "{:?}",
        at_two[0]
    );
    assert!(
        matches!(&at_two[1], StoreReply::ChatAccepted { step_id, .. } if *step_id == step.id),
        "the chat opens on the step the walk was running: {:?}",
        at_two[1]
    );
    assert!(
        stall.dropped.load(Ordering::SeqCst),
        "the walk's session was dropped, and its agent with it"
    );
    let after = step_at(&store, run, 0).await;
    assert_eq!(after.id, step.id);
    assert_eq!(after.status, StepStatus::AwaitingApproval);
    assert!(after.promoted_at.is_some());
}

/// T7 residual window: the `ChatFollow` the tab sends when its promotion answers can be served
/// before the bind has opened the chat. It must be kept for the bind, so that every chat frame,
/// the acceptance included, carries the follow's `seq` and survives the `Orch` requests that
/// supersede the promotion's own.
#[tokio::test]
async fn a_follow_served_before_the_bind_keeps_every_chat_frame_fresh() {
    let store = graph_store().await;
    let walks = Arc::new(Walks::default());
    let stall = Stall::default();
    walks.stall_next(stall.clone());
    let (requests, requests_rx) = mpsc::unbounded_channel();
    let (replies_tx, mut replies) = mpsc::unbounded_channel();
    let _worker = htui::store_worker::spawn_with_runtimes(
        htui_store::Started::detached(htui_store::Backend::memory(store.clone())),
        requests_rx,
        replies_tx,
        chat_runtime(Script::one_turn(vec![chunk("Taking over."), done()])),
        run_runtime(&walks),
    );
    let send = |seq, origin, request| {
        requests
            .send(RequestEnvelope {
                seq,
                origin,
                request,
            })
            .expect("the worker is running");
    };

    send(1, Origin::App, start_run());
    tokio::time::timeout(Duration::from_secs(20), stall.reached.notified())
        .await
        .expect("the walk's session started");
    let runs = store.runs(ids::HTUI_ANA_2).await.expect("the read answers");
    let run = runs[0].id;
    let step = step_at(&store, run, 0).await;

    let chat = Origin::Tab(ChatTab::ID);
    send(
        2,
        chat.clone(),
        StoreRequest::Orch(OrchRequest::Command(Command::PromoteStep {
            run,
            step: step.id,
            chat_open: false,
        })),
    );
    // The window, held open: the tab follows the moment its promotion answers, and two more
    // `Orch` requests from it supersede the promotion's own address. The loop serves all three
    // while the promotion is still preempting the walk, so each is served ahead of the bind.
    send(
        3,
        chat.clone(),
        StoreRequest::ChatFollow { step_id: step.id },
    );
    for seq in [4, 5] {
        send(
            seq,
            chat.clone(),
            StoreRequest::Orch(OrchRequest::CloseOutPreview {
                item: ids::HTUI_ANA_2,
            }),
        );
    }
    let mut chat_replies = Vec::new();
    let mut accepted = false;
    let mut idle = 0;
    while idle < 2 {
        // The promotion preempts a walk, which takes its time; after it, quiet means done.
        let wait = if accepted {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(20)
        };
        let Ok(Some(envelope)) = tokio::time::timeout(wait, replies.recv()).await else {
            idle += 1;
            continue;
        };
        accepted |= matches!(envelope.reply, StoreReply::ChatAccepted { .. });
        if matches!(
            envelope.reply,
            StoreReply::ChatAccepted { .. } | StoreReply::Chat(_)
        ) {
            chat_replies.push(envelope);
        }
    }

    assert!(
        chat_replies
            .iter()
            .any(|envelope| matches!(envelope.reply, StoreReply::ChatAccepted { .. })),
        "the chat was accepted: {chat_replies:?}"
    );
    assert!(
        chat_replies
            .iter()
            .any(|envelope| matches!(envelope.reply, StoreReply::Chat(_))),
        "and streamed: {chat_replies:?}"
    );
    for envelope in &chat_replies {
        assert_eq!(
            envelope.seq, 3,
            "every chat frame follows the follow's address: {envelope:?}"
        );
    }
}

#[tokio::test]
async fn a_harness_without_a_runtime_renders_the_refusal() {
    let store = MemStore::demo();
    store
        .upsert_agent(&scripted_row(AgentId::new(), Transport::Cli), None)
        .await
        .expect("the row lands");
    let mut harness = Harness::over(store).with_tab(Box::new(ChatTab::new()));
    harness.drive().await;
    compose(&mut harness, "anyone there");
    harness.drive().await;
    stable().bind(|| insta::assert_snapshot!("chat_refused", harness.render()));
}

// ---------------------------------------------------------------------------------------------
// MOD-67 M5 (L-D): the Chat dispatches through its stacks, `CHAT_LIVE` (idle, live, parked,
// ended), `CHAT_REPLAY` and, while the composer is open, `CAPTURE` (PA-4).
// ---------------------------------------------------------------------------------------------

/// The keys line the status row listed before MOD-115 (nothing draws it any more).
fn status(harness: &mut Harness) -> String {
    harness.app().keys_line()
}

/// The hints (MOD-67 M6 T2): MOD-115 draws them on the Chat's bottom border, the frame's last
/// line, so this is that line with the rule and the corners trimmed off.
fn hint_row(frame: &str) -> &str {
    frame.lines().last().unwrap_or_default().trim_matches([
        '\u{2514}', '\u{2518}', '\u{2500}', '\u{2570}', '\u{256f}', ' ',
    ])
}

/// The Chat's last row inside its border: the composer's line while it is open, blank otherwise.
fn composer_row(frame: &str) -> &str {
    let lines: Vec<&str> = frame.lines().collect();
    lines[lines.len() - 2]
        .trim_end()
        .trim_start_matches('│')
        .trim_end_matches('│')
        .trim_end()
}

/// MOD-67 M6 T2 (blueprint §1 note 6): the composer's own keys are on screen while it is open,
/// in the shell's hint row, and its row holds the input.
#[tokio::test]
async fn the_composer_hint_shows_while_composing() {
    let (mut harness, _) = harness(Script::default()).await;
    let frame = harness.render();
    assert_eq!(
        composer_row(&frame),
        "",
        "closed, the row is blank: {frame}"
    );
    harness.key("i");
    let frame = harness.render();
    assert_eq!(hint_row(&frame), "Enter send · Esc leave", "{frame}");
    assert_eq!(composer_row(&frame), "> _", "{frame}");
}

/// MOD-115 M3 MD-A: a rebound `[field] cancel` is the composer's way out, as its hint says. The
/// composer reads the canonical `Esc` the shell turns the chord into, so the chord is not passed
/// on to the shell as a CONTROL chord would be.
#[tokio::test]
async fn a_rebound_field_cancel_leaves_the_composer_and_is_named() {
    let keys = htui::keys::load_str("version = 2\n[field]\ncancel = \"ctrl-o\"\n")
        .expect("the key file loads");
    let (mut harness, _) = harness_over(Script::default(), Transport::Acp, |harness| {
        harness.with_keys(keys)
    })
    .await;
    harness.key("i");
    harness.key("h");
    let frame = harness.render();
    assert_eq!(hint_row(&frame), "Enter send · Ctrl+o leave", "{frame}");
    assert_eq!(composer_row(&frame), "> h_", "{frame}");

    harness.key("ctrl-o");
    let frame = harness.render();
    assert_eq!(
        composer_row(&frame),
        "",
        "`ctrl-o` left the composer: {frame}"
    );
    assert_eq!(
        hint_row(&frame),
        "i compose the first prompt · a next agent · c coordinator",
        "{frame}"
    );
}

/// MOD-67 M5 (D12, PA-4): an open composer is `CAPTURE`. The status line drops `q quit`, `?` is
/// text, and `F1` opens the box (the composer used to swallow it) and closes it again over a
/// composer that keeps its text.
#[tokio::test]
async fn the_composer_status_line_and_box() {
    let (mut harness, _) = harness(Script::default()).await;
    harness.key("i");
    assert_eq!(status(&mut harness), "Ctrl+c quit · F1 help · F9 about");

    harness.key("?");
    assert!(!harness.app().help_visible, "`?` is text in the composer");
    let frame = harness.render();
    assert_eq!(composer_row(&frame), "> ?_", "{frame}");

    harness.key("f1");
    assert!(harness.app().help_visible, "`F1` opens the box");
    let frame = harness.render();
    assert_eq!(frame.matches("Global: ").count(), 1, "{frame}");
    assert!(
        frame.contains("Global: Ctrl+c quit · F1 help · F9 about"),
        "{frame}"
    );
    assert!(
        !frame.contains("Chat: "),
        "no Chat line over a capture: {frame}"
    );
    assert!(frame.contains("F1 closes this box"), "{frame}");
    assert!(!frame.contains("?/F1 closes this box"), "{frame}");
    harness.key("f1");
    assert!(!harness.app().help_visible, "`F1` closes it");
    let frame = harness.render();
    assert_eq!(composer_row(&frame), "> ?_", "the text is intact: {frame}");

    // With every view registered, the offered chords join the capture's status line.
    let mut full = Harness::demo().with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    register_all(full.app());
    full.drive_to_end().await;
    full.key("5");
    full.key("i");
    assert_eq!(
        status(&mut full),
        "Ctrl+c quit · F1 help · F9 about · Ctrl+f find · Ctrl+w waiting · Ctrl+q queue"
    );
}

/// MOD-67 M5 (D12): a live chat's `?` box renders `CHAT_LIVE`, one line per layer.
#[tokio::test]
async fn the_live_chat_box_lists_chat_list_and_global() {
    let (mut harness, _) = harness_over(
        Script::one_turn(vec![chunk("hello"), done()]),
        Transport::Acp,
        // Wide enough that the Chat line packs into one row of the box.
        |harness| harness.size(120, 30),
    )
    .await;
    compose(&mut harness, "hi");
    harness.drive().await;
    harness.key("?");
    assert!(harness.app().help_visible, "`?` opens the box");
    let frame = harness.render();
    for line in [
        "Chat: i/Enter compose · a next agent · c coordinator · Esc end chat (twice) · t thoughts · g top · G \
         bottom",
        "List: j/Down down · k/Up up",
        "Global: ",
        "?/F1 closes this box",
    ] {
        assert!(frame.contains(line), "`{line}` is in the box: {frame}");
    }
}

/// MOD-67 M5 (D5): the replay's swallow stays fixed and first, on plain keys only: `2` stays on
/// the replay, and `alt-2` (bound to nothing) neither switches tabs nor closes it. With `alt-2`
/// bound to `global.select_tab_2` beside `2`, the replay still swallows `2` but passes `alt-2`,
/// which the shell then obeys: the replay passed it rather than consuming it.
#[tokio::test]
async fn replay_swallows_plain_digits_and_passes_alt_digits() {
    let mut harness = Harness::demo()
        .with_tab(Box::new(ChatTab::new()))
        .with_tab(Box::new(BacklogTab::new()))
        .with_replay_tab(ChatTab::ID);
    harness.settle().await;
    replay(&mut harness, ids::STEP_PLAN).await;
    assert!(harness.render().contains("read-only"), "the replay is open");
    for pressed in ["2", "alt-2"] {
        harness.key(pressed);
        harness.drive().await;
        assert_eq!(
            harness.app().tabs.active_id().map(|id| id.0),
            Some("chat"),
            "`{pressed}` stays on Chat"
        );
        let frame = harness.render();
        assert!(
            frame.contains("read-only"),
            "`{pressed}` leaves the replay open: {frame}"
        );
    }

    let keys = htui::keys::load_str("version = 1\n[global]\nselect_tab_2 = [\"2\", \"alt-2\"]\n")
        .expect("the keys load");
    let mut harness = Harness::demo()
        .with_keys(keys)
        .with_tab(Box::new(ChatTab::new()))
        .with_tab(Box::new(BacklogTab::new()))
        .with_replay_tab(ChatTab::ID);
    harness.settle().await;
    replay(&mut harness, ids::STEP_PLAN).await;
    assert!(harness.render().contains("read-only"), "the replay is open");
    harness.key("2");
    harness.drive().await;
    assert_eq!(
        harness.app().tabs.active_id().map(|id| id.0),
        Some("chat"),
        "`2` is still swallowed"
    );
    harness.key("alt-2");
    harness.drive().await;
    assert_eq!(
        harness.app().tabs.active_id().map(|id| id.0),
        Some("backlog"),
        "`alt-2` passed the replay and selected tab 2"
    );
}

/// MOD-67 M5 (D7): the CONTROL/ALT guard is gone, and a chord still does not disarm `Esc Esc`
/// (it used to return before the disarm); a plain key does.
#[tokio::test]
async fn a_chord_does_not_disarm_esc_esc() {
    let (mut harness, _) = harness(Script::one_turn(vec![chunk("hello"), done()])).await;
    compose(&mut harness, "hi");
    harness.drive().await;
    let live = "i compose · Esc Esc end · t thoughts · j/k scroll";
    assert_eq!(hint_row(&harness.render()), live);

    for pressed in ["esc", "x", "esc"] {
        harness.key(pressed);
    }
    harness.drive().await;
    let frame = harness.render();
    assert_eq!(
        hint_row(&frame),
        "Esc again ends this chat",
        "`x` disarmed, so the second `Esc` only armed: {frame}"
    );
    harness.key("x");
    assert_eq!(hint_row(&harness.render()), live, "`x` disarms");

    for pressed in ["esc", "alt-x", "esc"] {
        harness.key(pressed);
    }
    harness.drive().await;
    let frame = harness.render();
    assert_eq!(
        hint_row(&frame),
        "this chat has ended · i compose · c coordinator",
        "`alt-x` did not disarm, so the second `Esc` ended the chat: {frame}"
    );
}

/// MOD-67 M5 (D7, D9): `[chat] end = "ctrl-e"` arms on the chord the old guard passed and ends
/// the chat on the second press, and the hint doubles the new label. The armed sentence names the
/// new label too (MOD-67 M6 D4). MOD-115 M2 MD7: `Esc` is never configurable, so it still arms
/// (after the file's chord), and a plain key disarms it.
#[tokio::test]
async fn a_rebound_end_key_arms_and_ends_the_chat() {
    let keys = htui::keys::load_str("version = 1\n[chat]\nend = \"ctrl-e\"\n")
        .expect("the key file loads");
    let (mut harness, _) = harness_over(
        Script::one_turn(vec![chunk("hello"), done()]),
        Transport::Acp,
        |harness| harness.with_keys(keys),
    )
    .await;
    compose(&mut harness, "hi");
    harness.drive().await;
    let live = "i compose · Ctrl+e Ctrl+e end · t thoughts · j/k scroll";
    assert_eq!(hint_row(&harness.render()), live);

    harness.key("esc");
    let frame = harness.render();
    assert_eq!(
        hint_row(&frame),
        "Ctrl+e again ends this chat",
        "`Esc` still arms: {frame}"
    );
    harness.key("j");
    assert_eq!(hint_row(&harness.render()), live, "`j` disarms");

    harness.key("ctrl-e");
    let frame = harness.render();
    assert_eq!(
        hint_row(&frame),
        "Ctrl+e again ends this chat",
        "`ctrl-e` arms: {frame}"
    );
    harness.key("ctrl-e");
    harness.drive().await;
    let frame = harness.render();
    assert_eq!(
        hint_row(&frame),
        "this chat has ended · i compose · c coordinator",
        "the second `ctrl-e` ended the chat: {frame}"
    );
}

/// MOD-67 M5 (D12), L-D's rebinding test: `[chat] thoughts = "T"` folds and unfolds a thought on
/// `T`, leaves `t` inert, and the live hint names the new key. A thought starts folded, so `t`
/// leaves it folded and `T` unfolds it; the folded row says `(T to unfold)` (MOD-67 M6 D4).
#[tokio::test]
async fn a_rebound_thoughts_key_folds_and_t_is_inert() {
    let keys = htui::keys::load_str("version = 1\n[chat]\nthoughts = \"T\"\n")
        .expect("the key file loads");
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ThoughtChunk(TextChunk {
            text: "first\nsecond".to_owned(),
            message_id: Some("t1".to_owned()),
        })),
        chunk("hello"),
        done(),
    ]);
    let (mut harness, _) =
        harness_over(script, Transport::Acp, |harness| harness.with_keys(keys)).await;
    compose(&mut harness, "hi");
    harness.drive().await;
    let frame = harness.render();
    assert_eq!(
        hint_row(&frame),
        "i compose · Esc Esc end · T thoughts · j/k scroll",
        "{frame}"
    );
    let folded =
        |frame: &str| frame.contains("thought  first") && !frame.contains("thought  second");
    assert!(folded(&frame), "a thought starts folded: {frame}");

    harness.key("t");
    let frame = harness.render();
    assert!(folded(&frame), "`t` is inert: {frame}");

    harness.key("T");
    let frame = harness.render();
    assert!(frame.contains("thought  second"), "`T` unfolds: {frame}");
    harness.key("T");
    let frame = harness.render();
    assert!(folded(&frame), "and folds again: {frame}");
}

/// MOD-67 M5 R1 M1 (a): the replay resolves `CHAT_REPLAY` first and swallows a plain `i`, `a`,
/// `Enter` or digit only when no act of the replay's own took it. `[common] back = ["i"]` leaves
/// the replay on `i`, and its hint names that key (MOD-115 M3 D5: the title no longer does).
#[tokio::test]
async fn a_back_rebound_onto_i_leaves_the_replay() {
    // MOD-179 M2: `[common] back = ["i"]` alone now clashes with `settings.boxes.install` in
    // the Boxes code tools list, and MOD-131 M4 with `settings.targets.install` in the Targets
    // agents list, so the file moves both aside.
    let keys = htui::keys::load_str(
        "version = 1\n[common]\nback = [\"i\"]\n[settings.boxes]\ninstall = [\"I\"]\n\
         [settings.targets]\ninstall = [\"I\"]\n",
    )
    .expect("the key file loads");
    let mut harness = Harness::demo()
        .with_keys(keys)
        .with_tab(Box::new(ChatTab::new()))
        .with_replay_tab(ChatTab::ID);
    harness.settle().await;
    replay(&mut harness, ids::STEP_PLAN).await;
    let frame = harness.render();
    assert!(frame.contains("read-only"), "{frame}");
    assert!(hint_row(&frame).starts_with("i leave replay"), "{frame}");

    harness.key("i");
    harness.drive().await;
    let frame = harness.render();
    assert!(!frame.contains("read-only"), "`i` left the replay: {frame}");
}

/// MOD-67 M5 R1 M1 (a): `[chat] thoughts = ["i"]` folds and unfolds a replayed thought on `i`,
/// as the replay's hint says, instead of being swallowed with the live tab's compose key.
#[tokio::test]
async fn a_thoughts_key_rebound_onto_i_folds_in_the_replay() {
    let keys = htui::keys::load_str("version = 1\n[chat]\nthoughts = [\"i\"]\n")
        .expect("the key file loads");
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ThoughtChunk(TextChunk {
            text: "first\nsecond".to_owned(),
            message_id: Some("t1".to_owned()),
        })),
        chunk("hello"),
        done(),
    ]);
    let (mut harness, _) =
        harness_over(script, Transport::Acp, |harness| harness.with_keys(keys)).await;
    // `i` is the thoughts key now, so `Enter` (`chat.compose`'s other default) opens the composer.
    for pressed in ["enter", "h", "i", "enter"] {
        harness.key(pressed);
    }
    harness.drive().await;
    let step = harness.chat_steps()[0];
    replay(&mut harness, step).await;
    let frame = harness.render();
    assert!(hint_row(&frame).contains("i thoughts"), "{frame}");
    assert!(
        frame.contains("thought  first") && !frame.contains("thought  second"),
        "a thought starts folded: {frame}"
    );

    harness.key("i");
    let frame = harness.render();
    assert!(frame.contains("thought  second"), "`i` unfolds: {frame}");
    assert!(
        frame.contains("read-only"),
        "the replay stays open: {frame}"
    );
}

/// MOD-67 M6 D4: the armed sentence doubles the end key in force, and a folded thought names the
/// thoughts key in force, live and in a replay of the same step.
#[tokio::test]
async fn a_rebound_end_and_thoughts_key_are_named() {
    let keys = htui::keys::load_str("version = 1\n[chat]\nend = \"x\"\nthoughts = \"T\"\n")
        .expect("the key file loads");
    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ThoughtChunk(TextChunk {
            text: "first\nsecond".to_owned(),
            message_id: Some("t1".to_owned()),
        })),
        chunk("hello"),
        done(),
    ]);
    let (mut harness, _) =
        harness_over(script, Transport::Acp, |harness| harness.with_keys(keys)).await;
    compose(&mut harness, "hi");
    harness.drive().await;
    let frame = harness.render();
    assert!(frame.contains("thought  first (T to unfold)"), "{frame}");

    harness.key("x");
    let frame = harness.render();
    assert_eq!(hint_row(&frame), "x again ends this chat", "{frame}");
    harness.key("j");

    let step = harness.chat_steps()[0];
    replay(&mut harness, step).await;
    let frame = harness.render();
    assert!(frame.contains("read-only"), "the replay is open: {frame}");
    assert!(frame.contains("thought  first (T to unfold)"), "{frame}");
}
