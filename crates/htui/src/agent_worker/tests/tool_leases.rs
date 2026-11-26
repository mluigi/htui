//! The tool lease of a chat: the tools it is offered, how its calls are answered, its end.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use htui_agent::conformance::Script;
use htui_agent::event::StopReason;
use htui_core::fixtures::ids;
use htui_core::model::EventKind;
use htui_core::store::ReadStore as _;
use htui_mcp::{McpClient, McpHost};
use htui_orch::OpeningPath;
use htui_store::Backend;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{
    SpecSlot, ends, envelope, fixture_over, fixture_with_spec_spy, help, promote_addr, promoted,
    start,
};
use crate::agent_worker::{AgentRuntime, Served};
use crate::store_worker::{ReplyEnvelope, StoreReply, StoreRequest};

/// A live chat: its step, its task, a client on its token and the spec it started with.
struct Live {
    step_id: htui_core::model::StepId,
    task: tokio::task::JoinHandle<()>,
    client: McpClient,
    tools: Vec<String>,
    spec: htui_agent::driver::SessionSpec,
    replies: mpsc::UnboundedSender<ReplyEnvelope>,
    /// The step's log length before the task was spawned: 0 for a fresh chat, the tail
    /// for a promoted step. [`end`] waits for a `done` row past it.
    rows_before: usize,
}

fn hosted(runtime: AgentRuntime, backend: &Backend) -> (AgentRuntime, McpHost<Backend>) {
    let host = McpHost::new(backend.clone()).expect("an absolute binary path");
    let runtime = runtime.with_tool_host(Arc::new(host.clone()));
    (runtime, host)
}

/// The kind of every row in `step`'s log, in order, as `backend`'s writer reads it.
async fn rows_of(backend: &Backend, step: htui_core::model::StepId) -> Vec<EventKind> {
    backend
        .writer()
        .expect("an online backend")
        .step_events(step)
        .await
        .expect("the log reads")
        .unwrap_or_default()
        .iter()
        .map(|row| row.kind)
        .collect()
}

/// Runs `served`'s task on its own, waits for the driver's start, and lists the tools
/// the session's token is advertised.
async fn live(
    served: Served,
    replies: mpsc::UnboundedSender<ReplyEnvelope>,
    host: &McpHost<Backend>,
    slot: &SpecSlot,
    backend: &Backend,
) -> Live {
    let Served::Start { step_id, task } = served else {
        panic!("the chat opens a session: {served:?}")
    };
    let rows_before = rows_of(backend, step_id).await.len();
    let task = tokio::spawn(task);
    let spec = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let seen = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(spec) = seen {
                return spec;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the driver starts");
    assert_eq!(spec.mcp.len(), 1, "one server: {:?}", spec.mcp);
    assert_eq!(spec.mcp[0].name, "htui");
    let token = spec.mcp[0]
        .env
        .get(htui_mcp::ENV_TOKEN)
        .expect("the lease's token")
        .clone();
    let mut client = host.client(&token).expect("the session is live");
    client.initialize().await.expect("initialize");
    let tools = client.tool_names().await.expect("tools/list");
    Live {
        step_id,
        task,
        client,
        tools,
        spec,
        replies,
        rows_before,
    }
}

/// The user's `Esc Esc` once the first turn's `done` row is stored, then the task's end.
/// The case owns the reply receiver, so the turn's end is read off the log: once its
/// `done` row is in, the `Done` was pulled and the turn reads no more commands (MOD-87 D1).
async fn end(runtime: &mut AgentRuntime, backend: &Backend, live: &mut Live) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let rows = rows_of(backend, live.step_id).await;
            if rows.len() > live.rows_before && rows.last() == Some(&EventKind::Done) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first turn ends");
    let cancel = runtime
        .serve(
            backend,
            &live.replies,
            &envelope(
                8,
                StoreRequest::ChatCancel {
                    step_id: live.step_id,
                },
            ),
        )
        .await;
    assert!(matches!(cancel, Served::Deferred), "{cancel:?}");
    (&mut live.task).await.expect("the chat task ends");
}

fn one_turn() -> Script {
    Script::one_turn(vec![ends(StopReason::EndTurn)])
}

fn handoff() -> OpeningPath {
    OpeningPath::Handoff {
        text: "pick up where the step stopped".to_owned(),
        digest: "d-handoff".to_owned(),
    }
}

/// OQ-8, as far as T6 can pin it: a fresh chat has no item, so it sees `box_profile`
/// alone (T7 adds `search_concepts`) — plus, because the fake row is `cli`, MOD-11 D18's
/// `permission_prompt`, which the CLI hides from the model and `run_turn` answers, and
/// MOD-112's workspace reads offered to every session (`transcript_read` needs an item).
#[tokio::test]
async fn a_fresh_chat_sees_box_profile_permission_prompt_and_the_reads() {
    let (_store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(one_turn(), None).await;
    let (mut runtime, host) = hosted(runtime, &backend);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    let mut live = live(served, tx, &host, &slot, &backend).await;

    assert_eq!(
        live.tools,
        [
            "box_profile",
            "permission_prompt",
            "item_query",
            "item_read",
            "document_read",
            "requirement_query",
            "requirement_read",
        ]
    );
    assert!(
        live.spec.prompt.is_some(),
        "the CLI chat's lease lends a port"
    );
    // T9-ADV-3: the tab hears it, so its banner does not deny what the session does.
    let accepted = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let reply = rx.recv().await.expect("the chat answers").reply;
            if let StoreReply::ChatAccepted { prompts, .. } = reply {
                return prompts;
            }
        }
    })
    .await
    .expect("the chat is accepted");
    assert!(accepted, "ChatAccepted reports the prompt port");
    let profile = live
        .client
        .call("box_profile", json!({}))
        .await
        .expect("the call is answered");
    assert!(!profile.is_error, "{}", profile.text);
    assert_eq!(live.spec.step_id, live.step_id);
    end(&mut runtime, &backend, &mut live).await;
}

/// MOD-127 M3 D13, R1: neither chat open (a fresh chat, a promoted step's chat) sets its
/// scope's `toolbox_writes`, the one field `toolbox_add`'s `advertised` reads, so no chat
/// is offered the tool.
#[tokio::test]
async fn a_chat_scope_never_writes_the_toolbox() {
    let (_store, backend, runtime, agent_id, _slot) = fixture_with_spec_spy(one_turn(), None).await;
    let tools = Arc::new(htui_orch::fake::FakeToolHost::default());
    let mut runtime = runtime.with_tool_host(tools.clone());
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await
    else {
        panic!("a chat start opens a session")
    };
    super::end_after_turn(&mut runtime, &backend, (tx, rx), step_id, task).await;

    let (_store, backend, runtime, agent_id, _slot) = fixture_with_spec_spy(one_turn(), None).await;
    let mut runtime = runtime.with_tool_host(tools.clone());
    super::attach_and_end(
        &mut runtime,
        &backend,
        promoted(agent_id, handoff()),
        async |_| {},
    )
    .await;

    let opened = tools.opened();
    assert_eq!(
        opened
            .iter()
            .map(|scope| scope.item_id.is_some())
            .collect::<Vec<_>>(),
        [false, true],
        "a fresh chat's scope, then the promoted step's: {opened:?}"
    );
    assert!(
        opened.iter().all(|scope| !scope.toolbox_writes),
        "{opened:?}"
    );
    // MOD-112 M1 D1: a chat, fresh or promoted, reads every workspace of its project.
    assert!(
        opened.iter().all(|scope| scope.workspace_id.is_none()),
        "{opened:?}"
    );
}

/// MOD-55 T3-c2 (P3): a help on a runtime that hosts tools opens no lease: no server, no
/// prompt port. A chat on the same runtime gets its server, which is the control.
#[tokio::test]
async fn a_help_session_opens_no_tool_lease_on_a_hosted_runtime() {
    let (_store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(one_turn(), None).await;
    let (mut runtime, _host) = hosted(runtime, &backend);

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, help(agent_id, "old\n", "new")))
        .await;
    let Served::Start { task, .. } = served else {
        panic!("a help turn opens a session: {served:?}")
    };
    tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .expect("a help ends itself");
    let spec = slot
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .expect("the help's driver started");
    assert!(spec.mcp.is_empty(), "no server: {:?}", spec.mcp);
    assert!(spec.prompt.is_none(), "no prompt port");

    // The control, on a hosted runtime of its own (the fake plays one script per load):
    // `live` asserts the one `htui` server.
    let (_store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(one_turn(), None).await;
    let (mut runtime, host) = hosted(runtime, &backend);
    let served = runtime
        .serve(&backend, &tx, &envelope(9, start(agent_id, "hello")))
        .await;
    let mut live = live(served, tx, &host, &slot, &backend).await;
    end(&mut runtime, &backend, &mut live).await;
}

/// MOD-11 R1 M2: an agent row whose default is `deny` gets no pre-approval in a chat —
/// htui's tools stay rejected by its default, never widened — while one whose default
/// asks does.
#[test]
fn a_chat_under_a_deny_default_pre_approves_nothing() {
    use htui_agent::driver::{McpServerSpec, PermissionDefault, PermissionPolicy};
    use htui_orch::tools::ToolLease;

    let lease = || {
        ToolLease::new(
            McpServerSpec {
                name: "htui".to_owned(),
                command: "/proc/1/exe".to_owned(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                ..McpServerSpec::default()
            },
            None,
            || {},
        )
        .with_tools(vec!["box_profile".to_owned(), "note_add".to_owned()])
    };
    let deny = PermissionPolicy {
        default: PermissionDefault::Deny,
        ..PermissionPolicy::default()
    };
    assert_eq!(
        super::super::chat_policy(deny.clone(), Some(&lease())),
        deny,
        "a deny default is left alone"
    );
    assert_eq!(
        super::super::chat_policy(PermissionPolicy::default(), Some(&lease()))
            .rules
            .len(),
        2,
        "an asking default is pre-approved"
    );
}

/// MOD-11 R1 M2: a chat's policy pre-approves every htui tool its scope advertises —
/// after the agent's own rules — except `permission_prompt` (and `command_run`, which no
/// chat is offered); a fresh chat's is `box_profile` and MOD-112's five item-less reads, a
/// promoted chat's adds the item's tools, `transcript_read`, M5's `item_create` and M4's
/// `requirement_propose`.
#[tokio::test]
async fn a_chat_pre_approves_the_htui_tools_it_is_offered() {
    let allowed = |spec: &htui_agent::driver::SessionSpec| -> Vec<String> {
        spec.permission
            .rules
            .iter()
            .filter(|rule| rule.answer == htui_agent::event::PermissionOptionKind::AllowOnce)
            .filter_map(|rule| rule.matcher.tool_name.clone())
            .collect()
    };

    let (_store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(one_turn(), None).await;
    let (mut runtime, host) = hosted(runtime, &backend);
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    let mut fresh = live(served, tx, &host, &slot, &backend).await;
    assert_eq!(
        allowed(&fresh.spec),
        [
            "mcp__htui__box_profile",
            "mcp__htui__item_query",
            "mcp__htui__item_read",
            "mcp__htui__document_read",
            "mcp__htui__requirement_query",
            "mcp__htui__requirement_read",
        ]
    );
    end(&mut runtime, &backend, &mut fresh).await;

    let (_store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(one_turn(), None).await;
    let (mut runtime, host) = hosted(runtime, &backend);
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .attach_promoted(&backend, &tx, promote_addr(), promoted(agent_id, handoff()))
        .await;
    let mut attached = live(served, tx, &host, &slot, &backend).await;
    assert_eq!(
        allowed(&attached.spec),
        [
            "mcp__htui__box_profile",
            "mcp__htui__document_write",
            "mcp__htui__note_add",
            "mcp__htui__item_status",
            "mcp__htui__item_link",
            "mcp__htui__item_query",
            "mcp__htui__item_read",
            "mcp__htui__document_read",
            "mcp__htui__requirement_query",
            "mcp__htui__requirement_read",
            "mcp__htui__transcript_read",
            "mcp__htui__item_create",
            "mcp__htui__requirement_propose",
        ]
    );
    end(&mut runtime, &backend, &mut attached).await;
}

/// MOD-11 R1 M2 on the chat path (`claude-cli`, whose prompt tool titles a call by its
/// raw name): htui's own `box_profile` is answered by policy under a default that asks.
#[tokio::test]
async fn a_chat_s_htui_tool_call_is_answered_by_policy() {
    use htui_agent::conformance::ScriptEvent;
    use htui_agent::driver::PermissionRequestId;
    use htui_agent::event::{
        DoneEvent, DriverEvent, PermissionOption, PermissionOptionKind, PermissionRequestEvent,
        ToolCallEvent,
    };
    use htui_core::model::EventKind;
    use htui_core::store::ReadStore as _;

    let script = Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "mcp__htui__box_profile".to_owned(),
            tool_kind: htui_agent::cli::claude::tool_kind("mcp__htui__box_profile"),
            input: json!({}),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(PermissionRequestEvent {
            request_id: PermissionRequestId::new("req-1"),
            tool_call_id: Some("call-1".to_owned()),
            options: vec![
                PermissionOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
                    kind: PermissionOptionKind::AllowOnce,
                },
                PermissionOption {
                    id: "reject".to_owned(),
                    label: "Reject".to_owned(),
                    kind: PermissionOptionKind::RejectOnce,
                },
            ],
        }),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]);
    let (store, backend, runtime, agent_id, _slot) = fixture_with_spec_spy(script, None).await;
    let (mut runtime, _host) = hosted(runtime, &backend);

    let (step_id, _replies) = super::run(&mut runtime, &backend, start(agent_id, "profile")).await;

    let log = store
        .step_events(step_id)
        .await
        .expect("the log reads")
        .expect("a log");
    let answer = log
        .iter()
        .find(|row| row.kind == EventKind::PermissionAnswer)
        .expect("the request was answered");
    assert_eq!(
        answer.payload.get("by").and_then(Value::as_str),
        Some("policy"),
        "{answer:?}"
    );
    assert_eq!(
        answer.payload.get("option_id").and_then(Value::as_str),
        Some("allow")
    );
}

/// OQ-8: a promoted chat sees the item tools, and `document_write` writes the kind its
/// run's snapshot names for the step's position.
#[tokio::test]
async fn a_promoted_chat_sees_the_item_tools_with_the_snapshot_kind() {
    let (store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(one_turn(), None).await;
    let (mut runtime, host) = hosted(runtime, &backend);
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .attach_promoted(&backend, &tx, promote_addr(), promoted(agent_id, handoff()))
        .await;
    let mut live = live(served, tx, &host, &slot, &backend).await;

    for tool in [
        "box_profile",
        "document_write",
        "note_add",
        "item_status",
        "item_link",
    ] {
        assert!(
            live.tools.iter().any(|name| name == tool),
            "{tool}: {:?}",
            live.tools
        );
    }
    let written = live
        .client
        .call("document_write", json!({ "body": "the plan, continued" }))
        .await
        .expect("the call is answered");
    assert!(!written.is_error, "{}", written.text);
    let answer: Value = serde_json::from_str(&written.text).expect("JSON");
    assert_eq!(
        answer["kind"], "plan",
        "the snapshot's kind at the step's position"
    );
    let heads = htui_core::store::ReadStore::documents(&store, ids::HTUI_FEAT_1)
        .await
        .expect("MemStore reads");
    assert!(
        heads.iter().any(|head| head.kind == "plan"
            && head.produced_by_step_id == Some(ids::STEP_PLAN)
            && head.version > 2),
        "a new `plan` version of the promoted step: {heads:?}"
    );
    end(&mut runtime, &backend, &mut live).await;
}

/// D11: a snapshot that does not decode withholds `document_write` and never fails the
/// chat; the item tools stay.
#[tokio::test]
async fn a_promoted_chat_with_an_undecodable_snapshot_withholds_document_write() {
    let mut data = htui_core::fixtures::demo_data();
    for run in &mut data.runs {
        if run.id == ids::RUN_1 {
            run.graph_snapshot = Some(json!({ "not": "a snapshot" }));
        }
    }
    let (_store, backend, runtime, agent_id, slot) = fixture_over(one_turn(), data).await;
    let (mut runtime, host) = hosted(runtime, &backend);
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .attach_promoted(&backend, &tx, promote_addr(), promoted(agent_id, handoff()))
        .await;
    let mut live = live(served, tx, &host, &slot, &backend).await;

    assert!(
        !live.tools.iter().any(|name| name == "document_write"),
        "{:?}",
        live.tools
    );
    assert!(
        live.tools.iter().any(|name| name == "note_add"),
        "{:?}",
        live.tools
    );
    end(&mut runtime, &backend, &mut live).await;
}

/// I-6: the lease dies with the chat task; a call after it answers `session ended`.
#[tokio::test]
async fn the_chat_lease_ends_with_the_chat() {
    let (_store, backend, runtime, agent_id, slot) = fixture_with_spec_spy(one_turn(), None).await;
    let (mut runtime, host) = hosted(runtime, &backend);
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(7, start(agent_id, "hello")))
        .await;
    let mut live = live(served, tx, &host, &slot, &backend).await;
    end(&mut runtime, &backend, &mut live).await;

    let after = live
        .client
        .call("box_profile", json!({}))
        .await
        .expect("the call is answered");
    assert!(after.is_error);
    assert_eq!(after.text, "session ended");
}
