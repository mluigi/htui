//! The engine over `drive`: the agent's own policy, the relay of a stage-3 request and a run's control.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::TimeDelta;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{PermissionDefault, PermissionPolicy, PermissionRequestId};
use htui_agent::event::{
    DoneEvent, DriverEvent, PermissionOption, PermissionOptionKind, PermissionRequestEvent,
    StopReason, TextChunk,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    EventKind, FOLLOW_UP_RUN_CANCELLED, FOLLOW_UP_SESSION_CANCELLED, FOLLOW_UP_SESSION_ENDED,
    FollowUpRefusal, FollowUpRequest, FollowUpText, Gate, ItemId, NewFollowUp, PermissionStatus,
    RunCommandId, RunCommandStatus, RunId, RunMode, RunStatus, SessionEvent, SnapshotCandidate,
    Status, StepId, StepPermission, StepStatus,
};
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use serde_json::Value;

use super::Harness;
use crate::command::{Command, CommandOutcome, EngineError};
use crate::engine::{Engine, SessionKey, failure_text, fake_parts};
use crate::fake::{FakeOrchestrator, ScriptedStep};
use crate::isolate::Clock as _;
use crate::status::RunFailure;

/// How long a client waits, in paused time, for a row that never comes.
const CLIENT_LIMIT: Duration = Duration::from_secs(30);
/// The grace a case's cancel carries.
const GRACE: Duration = Duration::from_secs(2);

/// `walk` bounded in paused time: a relay row nobody lists or a policy nobody reads
/// leaves the walk polling forever, so the case fails here instead of hanging. The
/// bound outlasts [`CLIENT_LIMIT`], so a client that gave up has spoken first.
async fn walked<T>(walk: impl Future<Output = T>) -> T {
    tokio::time::timeout(CLIENT_LIMIT * 2, walk)
        .await
        .expect("the walk ends within its bound")
}

/// The request every parked script asks: one allow and one reject option over `call-1`.
fn request() -> PermissionRequestEvent {
    PermissionRequestEvent {
        request_id: PermissionRequestId::new("req-1"),
        tool_call_id: Some("call-1".to_owned()),
        options: vec![
            PermissionOption {
                id: "allow-once".to_owned(),
                label: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                id: "reject-once".to_owned(),
                label: "Reject".to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ],
    }
}

fn parks(body: &str) -> ScriptedStep {
    ScriptedStep::parks(request(), body)
}

/// The first row `relay_view(item)` lists, polled every 100 ms; `None` after
/// [`CLIENT_LIMIT`].
async fn parked_row(store: &MemStore, item: ItemId) -> Option<StepPermission> {
    let poll = async {
        loop {
            let view = store.relay_view(item).await.expect("the relay view reads");
            if let Some(row) = view.permissions.into_iter().next() {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(CLIENT_LIMIT, poll).await.ok()
}

/// The first `pending` relay row of any item, polled every 100 ms; `None` after
/// [`CLIENT_LIMIT`].
async fn pending_row(store: &MemStore) -> Option<StepPermission> {
    let poll = async {
        loop {
            if let Some(row) = store
                .relay_rows()
                .into_iter()
                .find(|row| row.status == PermissionStatus::Pending)
            {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(CLIENT_LIMIT, poll).await.ok()
}

/// The second client: a spawned task over the same rows that answers the first parked
/// request of `item` with its first (allow) option, as the demo user from the demo box.
fn answering_client(
    store: MemStore,
    item: ItemId,
) -> tokio::task::JoinHandle<Option<StepPermission>> {
    tokio::spawn(async move {
        let row = parked_row(&store, item).await?;
        let answered = store
            .answer_permission(row.id, &row.options[0].id, ids::USER, ids::BOX)
            .await
            .expect("the answer is read");
        assert_eq!(
            answered,
            htui_core::model::AnswerOutcome::Answered,
            "the client's answer wins"
        );
        Some(row)
    })
}

/// A client that cancels every walk of `orch` once a request is parked.
async fn cancelling_client(orch: &FakeOrchestrator) -> Option<StepPermission> {
    let row = pending_row(&orch.store).await?;
    orch.cancel_walks(GRACE);
    Some(row)
}

/// A client that answers the first parked request of `item`, then, before the walk's
/// next poll, lapses `orch`'s lease and takes it as a stranger: the executor's apply is
/// fenced (D4).
fn stealing_client(
    orch: &FakeOrchestrator,
    item: ItemId,
) -> tokio::task::JoinHandle<Option<StepPermission>> {
    let store = orch.store.clone();
    let owner = orch.owner();
    let stranger = uuid::Uuid::now_v7();
    let ttl = crate::recover::LeaseTimes::from_app(&BTreeMap::new()).ttl;
    tokio::spawn(async move {
        let row = parked_row(&store, item).await?;
        store
            .answer_permission(row.id, &row.options[0].id, ids::USER, ids::BOX)
            .await
            .expect("the answer is read");
        assert!(
            store
                .refresh_lease(row.run_id, owner, TimeDelta::zero())
                .await
                .expect("the refresh is read"),
            "the executor's lease is refreshed to lapse now"
        );
        assert!(
            store
                .take_lease(row.run_id, ids::BOX, stranger, ttl)
                .await
                .expect("the take is read"),
            "a stranger takes the lapsed lease"
        );
        Some(row)
    })
}

async fn log(store: &MemStore, step: StepId) -> Vec<SessionEvent> {
    store
        .step_events(step)
        .await
        .expect("MemStore never fails a read")
        .unwrap_or_default()
}

fn answers_in(log: &[SessionEvent]) -> Vec<Value> {
    log.iter()
        .filter(|row| row.kind == EventKind::PermissionAnswer)
        .map(|row| row.payload.clone())
        .collect()
}

async fn note_count(orch: &FakeOrchestrator, item: ItemId) -> usize {
    orch.store
        .notes(item)
        .await
        .expect("MemStore never fails a read")
        .len()
}

/// `FEAT-3` freed, with `prd` ungated so its step settles `done` and the walk parks at
/// `plan`'s `always` gate.
async fn feat_3_with_prd_ungated(harness: &Harness) {
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
}

/// `ANA-2` ungated, `research` fanned out to two candidates that both finish, judged by
/// `agy`, whose call 0 parks.
async fn ana_2_judged_with_a_parked_call(harness: &Harness) {
    harness
        .repoint(ids::HTUI_ANA_2, |phase| {
            if phase.name == "research" {
                phase.fan_out = 2;
            }
            phase.gate = Gate::Never;
        })
        .await;
    let project = harness.orch.item(ids::HTUI_ANA_2).await.project_id;
    let mut settings = harness
        .orch
        .store
        .project_settings(project)
        .await
        .expect("MemStore never fails a read")
        .filter(Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings["judge_agent_id"] = serde_json::json!(ids::AGENT_AGY);
    harness.orch.store.set_project_settings(project, settings);
    for index in 0..2 {
        harness.orch.script_candidate(
            "research",
            1,
            index,
            0,
            ScriptedStep::done_with_output(&format!("research by candidate {index}")),
        );
    }
    harness.orch.script_candidate(
        "research:judge",
        1,
        -1,
        0,
        ScriptedStep::parks(request(), "candidate 0 wins"),
    );
}

fn start_ana_2() -> Command {
    Command::StartRun {
        item: ids::HTUI_ANA_2,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }
}

/// I-7 after a cancel reached a parked request: the step's log holds one
/// `permission_answer {cancelled: true}` and the one relay row reads `cancelled`.
async fn assert_cancel_answered_once(orch: &FakeOrchestrator, step: StepId) {
    let answers = answers_in(&log(&orch.store, step).await);
    assert_eq!(answers.len(), 1, "I-7's row exactly once: {answers:?}");
    assert_eq!(answers[0]["cancelled"], true);
    assert_eq!(
        orch.store
            .relay_rows()
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        [PermissionStatus::Cancelled]
    );
}

fn start_feat_3() -> Command {
    Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }
}

/// The one step at `(position, fanout_index)` of `run`'s first attempt.
async fn step_at(
    orch: &FakeOrchestrator,
    run: RunId,
    position: i32,
    fanout_index: i32,
) -> htui_core::model::RunStep {
    orch.steps(run)
        .await
        .into_iter()
        .find(|step| step.position == position && step.fanout_index == fanout_index)
        .expect("the walk created the step")
}

/// D3/D4 end to end: stage 3 relays the request, another client answers it, the walk
/// applies the answer under its lease and walks on.
#[tokio::test(start_paused = true)]
async fn a_parked_step_resumes_on_an_answer_from_another_client() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, parks("the prd"));
    let client = answering_client(harness.orch.store.clone(), ids::HTUI_FEAT_3);

    let walked = walked(harness.dispatch(start_feat_3())).await;
    let parked = client.await.expect("the client task ends");

    let Ok(CommandOutcome::Started { run, rest }) = walked else {
        panic!("the walk resumed and started: {walked:?}");
    };
    assert!(parked.is_some(), "the client saw the parked request");
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the claim walked on to `plan`'s gate"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(
        prd.status,
        StepStatus::Done,
        "the answered step settled `done`"
    );
    let log = log(&harness.orch.store, prd.id).await;
    let request = log
        .iter()
        .position(|row| row.kind == EventKind::PermissionRequest)
        .expect("the request is recorded");
    let answer = log
        .iter()
        .position(|row| row.kind == EventKind::PermissionAnswer)
        .expect("the answer is recorded");
    assert!(request < answer, "the echo follows its request");
    let answers = answers_in(&log);
    assert_eq!(answers.len(), 1, "one recorded answer: {answers:?}");
    assert_eq!(answers[0]["by"], "user");
    assert_eq!(answers[0]["option_id"], "allow-once");
    let rows = harness.orch.store.relay_rows();
    assert_eq!(
        rows.iter().map(|row| row.status).collect::<Vec<_>>(),
        [PermissionStatus::Applied],
        "one row, applied by the executor (D4)"
    );
}

/// D9 stages 1-2 and R-7: the agent's own policy answers at once — no relay row, the
/// recorded answer is `by: policy`.
#[tokio::test(start_paused = true)]
async fn an_allow_policy_answers_without_a_relay_row() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, parks("the prd"));
    harness.orch.set_policy(
        ids::AGENT_CLAUDE,
        PermissionPolicy {
            default: PermissionDefault::Allow,
            ..PermissionPolicy::default()
        },
    );

    let walked = walked(harness.dispatch(start_feat_3())).await;

    let Ok(CommandOutcome::Started { run, .. }) = walked else {
        panic!("the walk started: {walked:?}");
    };
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(
        prd.agent_id,
        Some(ids::AGENT_CLAUDE),
        "the policy's agent drove"
    );
    assert_eq!(
        prd.status,
        StepStatus::Done,
        "the policy's answer resumed the turn"
    );
    assert!(
        harness.orch.store.relay_rows().is_empty(),
        "a policy answer is never relayed"
    );
    let answers = answers_in(&log(&harness.orch.store, prd.id).await);
    assert_eq!(answers.len(), 1, "one recorded answer: {answers:?}");
    assert_eq!(answers[0]["by"], "policy");
    assert_eq!(answers[0]["option_id"], "allow-once");
}

/// MOD-26 B-13, D10: a persona denying `execute` answers the parked `execute` request
/// reject **by policy**, under an agent policy that would have relayed it: no relay row,
/// one recorded answer `by: policy`.
#[tokio::test(start_paused = true)]
async fn the_relay_rejects_a_kind_the_persona_denies() {
    use htui_core::model::{NewPersona, PersonaId, PersonaPermission, PersonaTools};

    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    let persona = harness
        .orch
        .store
        .create_persona(NewPersona {
            id: PersonaId::new(),
            name: "no-shell".to_owned(),
            description: "never runs a command".to_owned(),
            body: "You never run shell commands.\n".to_owned(),
            tools: PersonaTools {
                deny_kinds: vec!["execute".to_owned()],
                ..PersonaTools::default()
            },
            permission: PersonaPermission::default(),
        })
        .await
        .expect("a valid persona");
    super::bind_persona(&harness.orch, ids::HTUI_FEAT_3, "prd", persona.id).await;
    harness.orch.set_policy(
        ids::AGENT_CLAUDE,
        PermissionPolicy {
            default: PermissionDefault::Ask,
            ..PermissionPolicy::default()
        },
    );
    harness.orch.script("prd", 1, parks("the prd"));

    let walked = walked(harness.dispatch(start_feat_3())).await;

    let Ok(CommandOutcome::Started { run, .. }) = walked else {
        panic!("the walk started: {walked:?}");
    };
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert!(
        harness.orch.store.relay_rows().is_empty(),
        "a persona's reject is never relayed"
    );
    let answers = answers_in(&log(&harness.orch.store, prd.id).await);
    assert_eq!(answers.len(), 1, "one recorded answer: {answers:?}");
    assert_eq!(answers[0]["by"], "policy");
    assert_eq!(answers[0]["option_id"], "reject-once");
}

/// MOD-11 R1 M2: a harness whose engines carry a tool host advertising `box_profile`,
/// `document_write`, `note_add` and `command_run` — and so not `item_link`.
fn htui_hosted() -> Harness {
    Harness {
        orch: FakeOrchestrator::demo().with_tool_host(Arc::new(
            crate::fake::FakeToolHost::default().advertising(&[
                "box_profile",
                "document_write",
                "note_add",
                "command_run",
            ]),
        )),
    }
}

/// A turn that calls htui's `tool`, titled as both transports title it, with `kind`,
/// and parks on its permission request.
fn parks_on_htui(tool: &str, kind: htui_agent::event::ToolKind) -> ScriptedStep {
    ScriptedStep::parks_on(
        htui_agent::event::ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: format!("mcp__htui__{tool}"),
            tool_kind: kind,
            input: serde_json::json!({ "body": "the prd" }),
            locations: Vec::new(),
        },
        request(),
        "the prd",
    )
}

/// The walk settled `prd` on one `by: policy` answer `option`, and nothing was relayed.
async fn assert_answered_by_policy(harness: &Harness, option: &str) {
    let walked = walked(harness.dispatch(start_feat_3())).await;
    let Ok(CommandOutcome::Started { run, .. }) = walked else {
        panic!("the walk started: {walked:?}");
    };
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert!(
        harness.orch.store.relay_rows().is_empty(),
        "a policy answer is never relayed"
    );
    let answers = answers_in(&log(&harness.orch.store, prd.id).await);
    assert_eq!(answers.len(), 1, "one recorded answer: {answers:?}");
    assert_eq!(answers[0]["by"], "policy");
    assert_eq!(answers[0]["option_id"], option);
}

/// MOD-11 R1 M2 on ACP: `claude-agent-acp` titles an MCP call by its raw name with kind
/// `other`, and the step's policy pre-approves htui's own `document_write` — under an
/// agent policy whose default asks — so it needs no human.
#[tokio::test(start_paused = true)]
async fn htui_s_own_tool_is_answered_by_policy_on_acp() {
    let harness = htui_hosted();
    feat_3_with_prd_ungated(&harness).await;
    harness
        .orch
        .set_policy(ids::AGENT_CLAUDE, PermissionPolicy::default());
    harness.orch.script(
        "prd",
        1,
        parks_on_htui("document_write", htui_agent::event::ToolKind::Other),
    );
    assert_answered_by_policy(&harness, "allow-once").await;
}

/// MOD-11 R1 M2 on `claude-cli`: the prompt tool's call is titled by the CLI's tool name,
/// with the kind the CLI dialect maps it to; the same pre-approval answers it.
#[tokio::test(start_paused = true)]
async fn htui_s_own_tool_is_answered_by_policy_on_claude_cli() {
    let harness = htui_hosted();
    feat_3_with_prd_ungated(&harness).await;
    harness
        .orch
        .with_candidates("prd", vec![(ids::AGENT_CLAUDE_CLI, "default")]);
    harness
        .orch
        .set_policy(ids::AGENT_CLAUDE_CLI, PermissionPolicy::default());
    harness.orch.script(
        "prd",
        1,
        parks_on_htui(
            "document_write",
            htui_agent::cli::claude::tool_kind("mcp__htui__document_write"),
        ),
    );
    assert_answered_by_policy(&harness, "allow-once").await;
}

/// MOD-11 R1 M2, MOD-26 I-1: a persona that rejects kind `other` still rejects htui's own
/// tool on ACP — the pre-approval follows the persona's rules, it never widens them. (A
/// `deny_kinds` entry cannot name `other` (D3); its kind rule is the same reject, which
/// `tools.rs` pins.)
#[tokio::test(start_paused = true)]
async fn a_persona_denying_other_still_rejects_htui_s_own_tool() {
    use htui_core::model::{
        NewPersona, PersonaAnswer, PersonaId, PersonaMatch, PersonaPermission, PersonaRule,
        PersonaTools,
    };

    let harness = htui_hosted();
    feat_3_with_prd_ungated(&harness).await;
    let persona = harness
        .orch
        .store
        .create_persona(NewPersona {
            id: PersonaId::new(),
            name: "no-other".to_owned(),
            description: "uses no other tool".to_owned(),
            body: "You use no other tool.\n".to_owned(),
            tools: PersonaTools::default(),
            permission: PersonaPermission {
                default: None,
                rules: vec![PersonaRule {
                    matcher: PersonaMatch {
                        tool_kind: Some("other".to_owned()),
                        ..PersonaMatch::default()
                    },
                    answer: PersonaAnswer::RejectOnce,
                    reason: "no other tool".to_owned(),
                }],
            },
        })
        .await
        .expect("a valid persona");
    super::bind_persona(&harness.orch, ids::HTUI_FEAT_3, "prd", persona.id).await;
    harness
        .orch
        .set_policy(ids::AGENT_CLAUDE, PermissionPolicy::default());
    harness.orch.script(
        "prd",
        1,
        parks_on_htui("document_write", htui_agent::event::ToolKind::Other),
    );
    assert_answered_by_policy(&harness, "reject-once").await;
}

/// MOD-11 R1 M2, MOD-26 I-1: a persona whose `permission-default` is `deny` still rejects
/// htui's own tool on ACP — by its default, since the pre-approval only replaces an `ask`
/// default and so adds no rule here.
#[tokio::test(start_paused = true)]
async fn a_persona_defaulting_to_deny_still_rejects_htui_s_own_tool() {
    use htui_core::model::{
        NewPersona, PersonaDefault, PersonaId, PersonaPermission, PersonaTools,
    };

    let harness = htui_hosted();
    feat_3_with_prd_ungated(&harness).await;
    let persona = harness
        .orch
        .store
        .create_persona(NewPersona {
            id: PersonaId::new(),
            name: "deny-all".to_owned(),
            description: "is asked nothing".to_owned(),
            body: "You are denied every tool no rule allows.\n".to_owned(),
            tools: PersonaTools::default(),
            permission: PersonaPermission {
                default: Some(PersonaDefault::Deny),
                rules: Vec::new(),
            },
        })
        .await
        .expect("a valid persona");
    super::bind_persona(&harness.orch, ids::HTUI_FEAT_3, "prd", persona.id).await;
    harness
        .orch
        .set_policy(ids::AGENT_CLAUDE, PermissionPolicy::default());
    harness.orch.script(
        "prd",
        1,
        parks_on_htui("document_write", htui_agent::event::ToolKind::Other),
    );
    assert_answered_by_policy(&harness, "reject-once").await;
    let spec = harness
        .orch
        .spec_for(&SessionKey {
            phase: "prd",
            attempt: 1,
            fanout_index: 0,
            call: 0,
        })
        .expect("the prd session started");
    assert!(
        spec.permission.rules.iter().all(|rule| rule
            .matcher
            .tool_name
            .as_deref()
            .is_none_or(|name| !name.starts_with("mcp__htui__"))),
        "no pre-approval under a deny default: {:?}",
        spec.permission.rules
    );
}

/// MOD-11 R1 M2: `command_run` is never pre-approved (it runs anything; under the default
/// `ask` it asks), nor is a tool the scope does not advertise; the pre-approvals close
/// the rules, after the agent's own.
#[tokio::test(start_paused = true)]
async fn command_run_and_unadvertised_tools_still_ask() {
    use htui_agent::event::{ToolCallEvent, ToolKind};

    let harness = htui_hosted();
    feat_3_with_prd_ungated(&harness).await;
    harness
        .orch
        .set_policy(ids::AGENT_CLAUDE, PermissionPolicy::default());
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_with_output("the prd"));
    let _ = walked(harness.dispatch(start_feat_3())).await;
    let spec = harness
        .orch
        .spec_for(&SessionKey {
            phase: "prd",
            attempt: 1,
            fanout_index: 0,
            call: 0,
        })
        .expect("the prd session started");
    let answer = |tool: &str| {
        let call = ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: format!("mcp__htui__{tool}"),
            tool_kind: ToolKind::Other,
            input: serde_json::json!({}),
            locations: Vec::new(),
        };
        htui_agent::permission::evaluate(&spec.permission, Some(&call), &request().options)
            .map(|answer| answer.option_id)
    };
    assert_eq!(answer("box_profile").as_deref(), Some("allow-once"));
    assert_eq!(answer("note_add").as_deref(), Some("allow-once"));
    assert_eq!(answer("command_run"), None, "command_run asks");
    assert_eq!(answer("item_link"), None, "an unadvertised tool asks");
    assert_eq!(answer("permission_prompt"), None);
}

/// D10, I-6, I-7: a cancel reaching a parked single step ends the walk with
/// `Cancelled`, answers the parked request `cancelled` once, and settles nothing:
/// `cancel_run` owns every terminal status.
#[tokio::test(start_paused = true)]
async fn a_cancel_reaches_a_parked_single_step_and_settles_nothing() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, parks("the prd"));
    let notes = note_count(&harness.orch, ids::HTUI_FEAT_3).await;

    let (walked, parked) = tokio::join!(
        walked(harness.dispatch(start_feat_3())),
        cancelling_client(&harness.orch)
    );

    let parked = parked.expect("the request was relayed before the cancel");
    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {walked:?}"
    );
    let row = harness.orch.run(run).await;
    assert_eq!(row.status, RunStatus::Running, "the run is not settled");
    assert_eq!(row.failure, None);
    assert_eq!(
        row.lease_expires_at,
        Some(harness.orch.clock.now()),
        "the lease is given back"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.id, parked.run_step_id);
    assert_eq!(
        prd.status,
        StepStatus::Running,
        "no `fail_hard` for a cancel"
    );
    assert_eq!(prd.finished_at, None, "no `finish_step`");
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
        notes,
        "no failure note"
    );
    assert_cancel_answered_once(&harness.orch, prd.id).await;

    let cancelled = harness
        .dispatch(Command::CancelRun { run })
        .await
        .expect("the cancel takes the released lease");
    assert!(
        matches!(cancelled, CommandOutcome::Cancelled { .. }),
        "{cancelled:?}"
    );
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Cancelled);
    assert!(
        harness
            .orch
            .steps(run)
            .await
            .iter()
            .all(|step| step.status == StepStatus::Cancelled),
        "`cancel_run` settles every step"
    );
}

/// I-6 across a group: the parked candidate is not failed, the group is not selected,
/// and `cancel_run` settles both members afterwards.
#[tokio::test(start_paused = true)]
async fn a_cancel_reaches_a_parked_fanout_candidate_and_settles_nothing() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
                phase.gate = Gate::Never;
            }
        })
        .await;
    harness
        .orch
        .script_candidate("prd", 1, 0, 0, parks("candidate 0"));
    harness.orch.script_candidate(
        "prd",
        1,
        1,
        0,
        ScriptedStep::done_with_output("candidate 1"),
    );
    let notes = note_count(&harness.orch, ids::HTUI_FEAT_3).await;

    let (walked, parked) = tokio::join!(
        walked(harness.dispatch(start_feat_3())),
        cancelling_client(&harness.orch)
    );

    let parked = parked.expect("candidate 0's request was relayed");
    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {walked:?}"
    );
    let first = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(first.id, parked.run_step_id);
    assert_eq!(
        (first.status, first.finished_at),
        (StepStatus::Running, None),
        "no `fail_candidate` for a cancel"
    );
    assert_cancel_answered_once(&harness.orch, first.id).await;
    let second = step_at(&harness.orch, run, 0, 1).await;
    assert_eq!(second.selected, None, "no `select_fanout`");
    let steps = harness.orch.steps(run).await;
    assert!(
        steps.iter().all(|step| step.position == 0),
        "the walk never went past the group: {steps:?}"
    );
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Running);
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
        notes,
        "no failure note"
    );

    let cancelled = harness
        .dispatch(Command::CancelRun { run })
        .await
        .expect("the cancel takes the released lease");
    assert!(
        matches!(cancelled, CommandOutcome::Cancelled { .. }),
        "{cancelled:?}"
    );
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Cancelled);
    assert_eq!(
        step_at(&harness.orch, run, 0, 0).await.status,
        StepStatus::Cancelled,
        "`cancel_run` settles the parked candidate"
    );
    assert!(
        harness
            .orch
            .steps(run)
            .await
            .iter()
            .all(|step| !matches!(step.status, StepStatus::Running | StepStatus::Pending)),
        "no member is left live"
    );
}

/// The app rung of `deadline_seconds` (plan D8), the one a test can plant: every phase's
/// step deadline becomes `seconds`.
fn step_deadline(harness: &Harness, seconds: u32) {
    harness
        .orch
        .store
        .set_app_setting("step_deadline_seconds", serde_json::json!(seconds));
}

/// The item's note bodies that name the deadline.
async fn deadline_notes(orch: &FakeOrchestrator, item: ItemId) -> Vec<String> {
    orch.store
        .notes(item)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .map(|note| note.body)
        .filter(|body| body.contains("deadline elapsed"))
        .collect()
}

/// MOD-37 M4 D1 (ANA-27 T4): a session that never sends `done` (a stage-3 request
/// nobody answers) is cut when the step deadline's timer fires: the graceful cancel
/// reaches it (I-7), the walk is not `Cancelled`, and the step settles `DeadlineElapsed`,
/// which `prd`'s `always` gate parks. The `TestClock` never moves, so the settle reads
/// the cut flag, not the engine clock.
#[tokio::test(start_paused = true)]
async fn a_hung_session_is_cut_at_the_step_deadline_and_settles_deadline_elapsed() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    // Review L5: a `verify_command`, so the cut session's verify is asked for at all.
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.verify_command = Some("cargo test".to_owned());
            }
        })
        .await;
    step_deadline(&harness, 1);
    harness.orch.script("prd", 1, parks("the prd"));
    let t0 = tokio::time::Instant::now();

    let walked = walked(harness.dispatch(start_feat_3())).await;

    let elapsed = t0.elapsed();
    let Ok(CommandOutcome::Started { run, rest }) = walked else {
        panic!("the cut walk answers `Started`, not `Cancelled`: {walked:?}");
    };
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "`always` parks the failure"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.status, StepStatus::AwaitingApproval);
    let notes = deadline_notes(&harness.orch, ids::HTUI_FEAT_3).await;
    assert!(!notes.is_empty(), "the settle's reason is the deadline");
    assert_cancel_answered_once(&harness.orch, prd.id).await;
    assert!(
        elapsed >= Duration::from_secs(1) && elapsed < CLIENT_LIMIT,
        "cut at the deadline: {elapsed:?}"
    );
    assert_eq!(
        harness.orch.verifier.remaining(),
        [(prd.id, Some(Duration::ZERO))],
        "the cut session's verify is left no time (`deadline_cut`)"
    );
}

/// D1 for one fan-out candidate: the hung candidate is cut at its own deadline and fails
/// alone; its sibling's `done` stands and the group resolves.
#[tokio::test(start_paused = true)]
async fn a_hung_fanout_candidate_is_cut_at_its_deadline_and_fails_alone() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
                phase.gate = Gate::Never;
            }
        })
        .await;
    step_deadline(&harness, 1);
    harness
        .orch
        .script_candidate("prd", 1, 0, 0, parks("candidate 0"));
    harness.orch.script_candidate(
        "prd",
        1,
        1,
        0,
        ScriptedStep::done_with_output("candidate 1"),
    );

    let walked = walked(harness.dispatch(start_feat_3())).await;

    let Ok(CommandOutcome::Started { run, rest }) = walked else {
        panic!("the cut candidate does not cancel the walk: {walked:?}");
    };
    // The group resolved: a group with one survivor parks for a human, as any failed
    // candidate's does (`a_stale_group_retry_stops_and_gives_the_lease_back`).
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(0)),
        "the group with one survivor parks for a human"
    );
    let first = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(first.status, StepStatus::Failed, "the hung candidate fails");
    let notes = deadline_notes(&harness.orch, ids::HTUI_FEAT_3).await;
    assert!(!notes.is_empty(), "its reason is the deadline");
    assert_cancel_answered_once(&harness.orch, first.id).await;
    let second = step_at(&harness.orch, run, 0, 1).await;
    assert_eq!(second.status, StepStatus::Done, "the sibling is not cut");
}

/// D1 keeps MOD-42: a run cancel that lands before the deadline still ends the walk as
/// `Cancelled` and settles nothing.
#[tokio::test(start_paused = true)]
async fn a_run_cancel_before_the_deadline_still_ends_cancelled() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    step_deadline(&harness, 5);
    harness.orch.script("prd", 1, parks("the prd"));
    let notes = note_count(&harness.orch, ids::HTUI_FEAT_3).await;

    let (walked, parked) = tokio::join!(
        walked(harness.dispatch(start_feat_3())),
        cancelling_client(&harness.orch)
    );

    let parked = parked.expect("the request was relayed before the cancel");
    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {walked:?}"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(
        (prd.status, prd.finished_at),
        (StepStatus::Running, None),
        "a cancel settles nothing"
    );
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
        notes,
        "no failure note"
    );
    assert_cancel_answered_once(&harness.orch, prd.id).await;
}

/// An [`AgentDriver`](htui_agent::driver::AgentDriver) whose session is deaf to its
/// cancel until the grace runs out: a transport whose agent ignores `session/cancel`.
#[derive(Debug)]
struct DeafDriver {
    inner: Box<dyn htui_agent::driver::AgentDriver>,
}

impl htui_agent::driver::AgentDriver for DeafDriver {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> htui_agent::driver::DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: htui_agent::driver::SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn htui_agent::driver::AgentSession>> {
        Box::pin(async move {
            let inner = self.inner.start(spec, prompt).await?;
            Ok(Box::new(DeafSession { inner, deaf: None })
                as Box<dyn htui_agent::driver::AgentSession>)
        })
    }
}

/// [`DeafDriver`]'s session: `cancel` only notes its grace, and the next pull waits the
/// grace out before the inner session's own cancel ends the turn, so `drive`'s
/// post-cancel drain stays open for the whole grace.
#[derive(Debug)]
struct DeafSession {
    inner: Box<dyn htui_agent::driver::AgentSession>,
    deaf: Option<Duration>,
}

impl htui_agent::driver::AgentSession for DeafSession {
    fn session_ref(&self) -> Option<&htui_agent::driver::AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(
        &'a mut self,
    ) -> htui_agent::driver::DriverFuture<'a, Option<htui_agent::event::DriverEnvelope>> {
        Box::pin(async move {
            if let Some(grace) = self.deaf {
                tokio::time::sleep(grace).await;
                self.deaf = None;
                self.inner.cancel(grace).await?;
            }
            self.inner.next_event().await
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: htui_agent::driver::PermissionAnswer,
    ) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.deaf = Some(grace);
        Box::pin(async { Ok(()) })
    }
}

/// MOD-37 M4 D1 (review M2): a run cancel that lands while the cut's drain is still open
/// ends the walk `Cancelled` and settles nothing. The deadline cuts at 1 s, the deaf
/// session holds the drain open until `1 s + RELAY_GRACE`, and the run's cancel arrives
/// at 1.5 s, after the deadline's own cancel: only `drive_once`'s read of the run control
/// after `drive` can tell it from a plain cut.
#[tokio::test(start_paused = true)]
async fn a_run_cancel_during_the_cuts_drain_still_ends_cancelled() {
    let harness = Harness::new().await;
    // `prd`'s `always` gate: a cut settle would park and answer `Started`.
    harness.free_feat_3().await;
    step_deadline(&harness, 1);
    harness.orch.script("prd", 1, parks("the prd"));
    let notes = note_count(&harness.orch, ids::HTUI_FEAT_3).await;
    let orch = &harness.orch;
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate,
                  key: &SessionKey<'_>|
     -> Box<dyn htui_agent::driver::AgentDriver> {
        Box::new(DeafDriver {
            inner: orch.driver_for_key(key),
        })
    };
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = Engine::new(
        fake_parts(orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );
    let t0 = tokio::time::Instant::now();
    let late_cancel = async {
        tokio::time::sleep_until(t0 + Duration::from_millis(1500)).await;
        orch.cancel_walks(GRACE);
    };

    let (walked, ()) = tokio::join!(walked(engine.dispatch(start_feat_3())), late_cancel);

    let elapsed = t0.elapsed();
    let rows = orch.store.relay_rows();
    let run = rows.first().expect("the prd's request was relayed").run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the run's cancel wins over the cut: {walked:?}"
    );
    assert!(
        elapsed >= Duration::from_secs(1) + htui_agent::record::RELAY_GRACE,
        "the drain was open when the run's cancel landed: {elapsed:?}"
    );
    let prd = step_at(orch, run, 0, 0).await;
    assert_eq!(
        (prd.status, prd.finished_at),
        (StepStatus::Running, None),
        "a cancel settles nothing"
    );
    assert!(
        deadline_notes(orch, ids::HTUI_FEAT_3).await.is_empty(),
        "no deadline elapsed note"
    );
    assert_eq!(
        note_count(orch, ids::HTUI_FEAT_3).await,
        notes,
        "no failure note"
    );
    assert_cancel_answered_once(orch, prd.id).await;
}

/// D1: a session that ends inside its deadline is not cut, and the dropped timer does
/// nothing after the walk.
#[tokio::test(start_paused = true)]
async fn a_session_that_ends_inside_its_deadline_is_not_cut() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    step_deadline(&harness, 1);

    let walked = walked(harness.dispatch(start_feat_3())).await;

    let Ok(CommandOutcome::Started { run, rest }) = walked else {
        panic!("the walk starts: {walked:?}");
    };
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert!(
        deadline_notes(&harness.orch, ids::HTUI_FEAT_3)
            .await
            .is_empty(),
        "nothing was cut"
    );
    let before = (
        format!("{:?}", harness.orch.run(run).await),
        format!("{:?}", harness.orch.steps(run).await),
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    let after = (
        format!("{:?}", harness.orch.run(run).await),
        format!("{:?}", harness.orch.steps(run).await),
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
    );
    assert_eq!(before, after, "the dropped timer changed nothing");
}

/// A request whose option label the scrubber refuses (R-SEC-3): its `permission_request`
/// row is replaced by a `scrub_residue` row, so the recorder holds a residue while the
/// request is parked.
fn parks_with_residue(body: &str) -> ScriptedStep {
    let mut request = request();
    request.options[0].label = "Allow sk-ant-api03-abcdefghijklmnopqrstuvwx".to_owned();
    ScriptedStep::parks(request, body)
}

/// The step's log carries the recorder's `scrub_residue` verdict: the precondition of the
/// residue cases below.
async fn assert_residue_recorded(store: &MemStore, step: StepId) {
    assert!(
        log(store, step)
            .await
            .iter()
            .any(|row| { row.kind == EventKind::Error && row.payload["code"] == "scrub_residue" }),
        "the refused request left a scrub_residue row"
    );
}

/// M-2, I-6: a cancel reaching a parked single step whose recorder holds a scrub residue
/// is still `Cancelled` — `finish`'s `Unmasked` does not mask it into a `fail_hard`.
#[tokio::test(start_paused = true)]
async fn a_cancel_over_a_scrub_residue_still_settles_nothing() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, parks_with_residue("the prd"));
    let notes = note_count(&harness.orch, ids::HTUI_FEAT_3).await;

    let (walked, parked) = tokio::join!(
        walked(harness.dispatch(start_feat_3())),
        cancelling_client(&harness.orch)
    );

    let parked = parked.expect("the request was relayed before the cancel");
    let run = parked.run_id;
    assert_residue_recorded(&harness.orch.store, parked.run_step_id).await;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`, not the residue: {walked:?}"
    );
    let row = harness.orch.run(run).await;
    assert_eq!((row.status, row.failure), (RunStatus::Running, None));
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(
        (prd.status, prd.finished_at),
        (StepStatus::Running, None),
        "no `fail_hard` for a cancel"
    );
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
        notes,
        "no failure note"
    );
}

/// M-2 across a group: a parked candidate holding a scrub residue is not failed by a
/// cancel either.
#[tokio::test(start_paused = true)]
async fn a_cancel_over_a_candidate_scrub_residue_still_settles_nothing() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
                phase.gate = Gate::Never;
            }
        })
        .await;
    harness
        .orch
        .script_candidate("prd", 1, 0, 0, parks_with_residue("candidate 0"));
    harness.orch.script_candidate(
        "prd",
        1,
        1,
        0,
        ScriptedStep::done_with_output("candidate 1"),
    );
    let notes = note_count(&harness.orch, ids::HTUI_FEAT_3).await;

    let (walked, parked) = tokio::join!(
        walked(harness.dispatch(start_feat_3())),
        cancelling_client(&harness.orch)
    );

    let parked = parked.expect("candidate 0's request was relayed");
    let run = parked.run_id;
    assert_residue_recorded(&harness.orch.store, parked.run_step_id).await;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`, not the residue: {walked:?}"
    );
    let first = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(
        (first.status, first.finished_at),
        (StepStatus::Running, None),
        "no `fail_candidate` for a cancel"
    );
    let row = harness.orch.run(run).await;
    assert_eq!((row.status, row.failure), (RunStatus::Running, None));
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
        notes,
        "no failure note"
    );
}

/// M-2, A-7: a fenced apply on a session holding a scrub residue is still a lost lease;
/// `finish`'s `Unmasked` does not turn it into an unfenced `fail_hard` on the stranger's
/// run.
#[tokio::test(start_paused = true)]
async fn a_fenced_apply_over_a_scrub_residue_writes_nothing() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, parks_with_residue("the prd"));
    let client = stealing_client(&harness.orch, ids::HTUI_FEAT_3);

    let walked = walked(harness.dispatch(start_feat_3())).await;
    let parked = client
        .await
        .expect("the client task ends")
        .expect("the client saw the parked request");

    assert_residue_recorded(&harness.orch.store, parked.run_step_id).await;
    assert!(
        matches!(walked, Err(EngineError::LeaseLost { run }) if run == parked.run_id),
        "the fenced apply is a lost lease, not the residue: {walked:?}"
    );
    let step = step_at(&harness.orch, parked.run_id, 0, 0).await;
    assert_eq!(
        (step.status, step.finished_at),
        (StepStatus::Running, None),
        "no `fail_hard` for a lost fence"
    );
    let row = harness.orch.run(parked.run_id).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Running, None),
        "the stranger's run is not failed"
    );
}

/// MOD-10 D5: one turn whose assistant text the scrubber refuses, so the recorder writes a
/// `scrub_residue` row and its `finish` answers `Unmasked`; then a document with `body`.
/// The key matches under both the bare-prefix and the whole-token rules (blueprint H-7).
fn leaks(body: &str) -> ScriptedStep {
    ScriptedStep {
        script: Script::one_turn(vec![
            ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
                text: "the key is sk-ant-api03-abcdefghijklmnopqrstuvwx".into(),
                message_id: None,
            })),
            ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
                stop_reason: StopReason::EndTurn,
            })),
        ]),
        output: Some(body.into()),
        spawn_failure: None,
    }
}

/// The `FEAT-3` run the walk started: the one that is not the seeded, cancelled `RUN_2`.
async fn started_run(orch: &FakeOrchestrator) -> RunId {
    orch.store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the walk created a run")
        .id
}

/// The `ScrubRefused` sentence for an Anthropic key at `phase`, built from the variant so
/// the bytes are pinned once, in `status.rs` (blueprint H-12).
fn scrub_sentence(phase: &str) -> String {
    RunFailure::ScrubRefused {
        phase: phase.to_owned(),
        rule: "anthropic_api_key".to_owned(),
    }
    .to_string()
}

/// MOD-10 D5: only a scrub refusal is typed; every other error keeps its own `Display`.
#[test]
fn failure_text_types_only_a_scrub_refusal() {
    let unmasked = htui_core::scrub::Unmasked {
        path: "/payload/output".into(),
        rule: "anthropic_api_key",
    };
    assert_eq!(
        failure_text(
            "prd",
            &EngineError::Record(htui_agent::RecordError::Unmasked(unmasked))
        ),
        scrub_sentence("prd")
    );
    let encode = EngineError::Record(htui_agent::RecordError::Encode("x".into()));
    assert_eq!(failure_text("prd", &encode), encode.to_string());
    let stalled = EngineError::Stalled {
        run: RunId::new(),
        passes: 3,
    };
    assert_eq!(failure_text("prd", &stalled), stalled.to_string());
}

/// MOD-10 D5, plain-step path: a recorder whose `finish` refuses fails the run with the
/// typed scrub sentence, and the item reads `failed`, not `blocked` (MOD-32 D8).
#[tokio::test(start_paused = true)]
async fn a_recorder_refusal_fails_the_run_with_the_scrub_sentence() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, leaks("the prd"));

    let walked = walked(Box::pin(harness.dispatch(start_feat_3()))).await;

    assert!(
        matches!(walked, Err(EngineError::Record(_))),
        "the walk answers the recorder's refusal: {walked:?}"
    );
    let run = started_run(&harness.orch).await;
    let row = harness.orch.run(run).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Failed, Some(scrub_sentence("prd")))
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.status, StepStatus::Failed);
    assert_residue_recorded(&harness.orch.store, prd.id).await;
    assert_ne!(
        harness.orch.item(ids::HTUI_FEAT_3).await.status,
        Status::Blocked,
        "`fail_hard` never blocks the item"
    );
}

/// MOD-10 D5, plain-step path: a credential-shaped repo name reaches the trim record's
/// `excerpts.roots[].repo`, so `TrimRecord::to_value` refuses it and the run fails with the
/// typed scrub sentence.
#[tokio::test(start_paused = true)]
async fn a_trim_record_refusal_fails_the_run_with_the_scrub_sentence() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .add_primary_repo_named("sk-ant-api03-abcdefghijklmnopqrstuvwx")
        .await;
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_with_output("the prd"));

    let walked = walked(Box::pin(harness.dispatch(start_feat_3()))).await;

    let run = started_run(&harness.orch).await;
    let row = harness.orch.run(run).await;
    let failure = row.failure.clone().unwrap_or_default();
    assert!(
        !failure.starts_with("prompt refused"),
        "blueprint H-15: the slug reached a rendered section, so the assembler refused \
                 first; the trim path was not exercised: {failure}"
    );
    assert!(
        matches!(walked, Err(EngineError::Record(_))),
        "the walk answers the record's refusal: {walked:?}"
    );
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Failed, Some(scrub_sentence("prd")))
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.status, StepStatus::Failed);
    assert_eq!(
        prd.trim_record, None,
        "the refused record was never written"
    );
}

/// `FEAT-3` started with `prd` parked, and its walk dropped there — neither `drive`'s
/// settle nor any release arm runs, as after a panic or a preempt past its grace. Answers
/// the parked row, still `pending`.
async fn dropped_while_parked(harness: &Harness) -> StepPermission {
    feat_3_with_prd_ungated(harness).await;
    harness.orch.script("prd", 1, parks("the prd"));
    let walk = harness.dispatch(start_feat_3());
    let parked = pending_row(&harness.orch.store);
    match futures::future::select(Box::pin(walk), Box::pin(parked)).await {
        futures::future::Either::Left((outcome, _)) => {
            panic!("the walk ended instead of parking: {outcome:?}")
        }
        futures::future::Either::Right((row, walk)) => {
            drop(walk);
            row.expect("the request was relayed")
        }
    }
}

/// L-1: the dropped session's row is `stale`, unlisted and unanswerable once this
/// process holds the run's lease again.
async fn assert_ghost_staled(orch: &FakeOrchestrator, ghost: &StepPermission) {
    assert!(
        orch.store
            .relay_view(ids::HTUI_FEAT_3)
            .await
            .expect("the relay view reads")
            .permissions
            .is_empty(),
        "no relay row of a dropped session is listed"
    );
    assert_eq!(
        orch.store
            .relay_rows()
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        [PermissionStatus::Stale],
        "the dropped session's row is staled"
    );
    let answered = orch
        .store
        .answer_permission(ghost.id, &ghost.options[0].id, ids::USER, ids::BOX)
        .await
        .expect("the answer is read");
    assert_ne!(
        answered,
        htui_core::model::AnswerOutcome::Answered,
        "no client answers a request no session will apply"
    );
}

/// L-1 (extends D5): a walk dropped while parked whose run this process's own sweep
/// re-adopts — the dead-walk pre-pass gives the lease back and `adopt_runs` hands it to
/// the same owner — leaves no answerable ghost behind.
#[tokio::test(start_paused = true)]
async fn a_dead_walks_parked_request_is_staled_when_its_sweep_readopts_the_run() {
    let harness = Harness::new().await;
    let ghost = dropped_while_parked(&harness).await;
    harness.orch.dead_walks.mark(ghost.run_id);
    harness_engine!(harness.orch, engine);

    let swept = engine.sweep().await.expect("the sweep runs");

    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [ghost.run_id],
        "the same owner re-adopted the run"
    );
    assert_ghost_staled(&harness.orch, &ghost).await;
}

/// L-1 at a command's take: a dead walk's run taken back by a command of this process
/// before any sweep.
#[tokio::test(start_paused = true)]
async fn a_dead_walks_parked_request_is_staled_when_a_command_retakes_the_lease() {
    let harness = Harness::new().await;
    let ghost = dropped_while_parked(&harness).await;
    harness.orch.dead_walks.mark(ghost.run_id);
    harness_engine!(harness.orch, engine);

    engine
        .take_lease(ghost.run_id)
        .await
        .expect("this owner's lease renews");

    assert_ghost_staled(&harness.orch, &ghost).await;
}

/// L-1 at `abandoned`: a walk the worker dropped while parked (a preempt past its grace)
/// leaves no ghost for the preempting command's take of the released lease.
#[tokio::test(start_paused = true)]
async fn an_abandoned_walks_parked_request_is_staled_before_the_lease_goes_back() {
    let harness = Harness::new().await;
    let ghost = dropped_while_parked(&harness).await;
    harness_engine!(harness.orch, engine);

    engine.abandoned(ghost.run_id).await;
    engine
        .take_lease(ghost.run_id)
        .await
        .expect("the released lease is takeable");

    assert_ghost_staled(&harness.orch, &ghost).await;
}

/// I-6 at the judge (F-4): a cancel reaching a parked judge call fails no judge and
/// parks nothing for a human.
#[tokio::test(start_paused = true)]
async fn a_cancel_reaches_a_parked_judge_call_and_settles_nothing() {
    let harness = Harness::new().await;
    ana_2_judged_with_a_parked_call(&harness).await;
    let notes = note_count(&harness.orch, ids::HTUI_ANA_2).await;

    let (walked, parked) = tokio::join!(
        walked(harness.dispatch(start_ana_2())),
        cancelling_client(&harness.orch)
    );

    let parked = parked.expect("the judge's request was relayed");
    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {walked:?}"
    );
    let judge = step_at(&harness.orch, run, 0, -1).await;
    assert_eq!(judge.id, parked.run_step_id, "the judge call parked");
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Running, None),
        "no `fail_judge` for a cancel"
    );
    assert_cancel_answered_once(&harness.orch, judge.id).await;
    let row = harness.orch.run(run).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Running, None),
        "nothing parked for a human"
    );
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_ANA_2).await,
        notes,
        "no note"
    );
}

/// D4: an answer the client gave while the executor still held the lease, applied after
/// the lease moved, is a lost lease — the session gets no answer and the row stays
/// `answered` (A-2).
#[tokio::test(start_paused = true)]
async fn an_answer_applied_after_the_lease_moved_is_lease_lost() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness.orch.script("prd", 1, parks("the prd"));
    let client = stealing_client(&harness.orch, ids::HTUI_FEAT_3);

    let walked = walked(harness.dispatch(start_feat_3())).await;
    let parked = client
        .await
        .expect("the client task ends")
        .expect("the client saw the parked request");

    assert!(
        matches!(walked, Err(EngineError::LeaseLost { run }) if run == parked.run_id),
        "the fenced apply is a lost lease: {walked:?}"
    );
    assert!(
        answers_in(&log(&harness.orch.store, parked.run_step_id).await).is_empty(),
        "the session got no answer"
    );
    assert_eq!(
        harness
            .orch
            .store
            .relay_rows()
            .iter()
            .map(|row| row.status)
            .collect::<Vec<_>>(),
        [PermissionStatus::Answered],
        "a fenced executor writes nothing more"
    );
    // MOD-40 D1 / plan D86: the run is the stranger's now, so no `fail_hard` settles it.
    let step = step_at(&harness.orch, parked.run_id, 0, 0).await;
    assert_eq!(
        (step.status, step.finished_at),
        (StepStatus::Running, None),
        "no `fail_hard` for a lost fence"
    );
    let row = harness.orch.run(parked.run_id).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Running, None),
        "the stranger's run is not failed"
    );
}

/// D4 across a group: a candidate whose answer is applied after the lease moved fails
/// nothing (no `fail_candidate`), and the group is neither selected nor walked on.
#[tokio::test(start_paused = true)]
async fn a_fanout_candidate_applied_after_the_lease_moved_writes_nothing() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.fan_out = 2;
                phase.gate = Gate::Never;
            }
        })
        .await;
    harness
        .orch
        .script_candidate("prd", 1, 0, 0, parks("candidate 0"));
    harness.orch.script_candidate(
        "prd",
        1,
        1,
        0,
        ScriptedStep::done_with_output("candidate 1"),
    );
    let notes = note_count(&harness.orch, ids::HTUI_FEAT_3).await;
    let client = stealing_client(&harness.orch, ids::HTUI_FEAT_3);

    let walked = walked(harness.dispatch(start_feat_3())).await;
    let parked = client
        .await
        .expect("the client task ends")
        .expect("the client saw the parked request");

    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::LeaseLost { run: lost }) if lost == run),
        "the fenced apply is a lost lease: {walked:?}"
    );
    let first = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(first.id, parked.run_step_id);
    assert_eq!(
        (first.status, first.finished_at),
        (StepStatus::Running, None),
        "no `fail_candidate` for a lost fence"
    );
    assert_eq!(
        step_at(&harness.orch, run, 0, 1).await.selected,
        None,
        "no `select_fanout`"
    );
    let row = harness.orch.run(run).await;
    assert_eq!((row.status, row.failure), (RunStatus::Running, None));
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_FEAT_3).await,
        notes,
        "no failure note"
    );
}

/// D4 at the judge: a judge call whose answer is applied after the lease moved fails no
/// judge and parks nothing for a human on the stranger's run.
#[tokio::test(start_paused = true)]
async fn a_judge_call_applied_after_the_lease_moved_writes_nothing() {
    let harness = Harness::new().await;
    ana_2_judged_with_a_parked_call(&harness).await;
    let notes = note_count(&harness.orch, ids::HTUI_ANA_2).await;
    let client = stealing_client(&harness.orch, ids::HTUI_ANA_2);

    let walked = walked(harness.dispatch(start_ana_2())).await;
    let parked = client
        .await
        .expect("the client task ends")
        .expect("the client saw the parked request");

    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::LeaseLost { run: lost }) if lost == run),
        "the fenced apply is a lost lease: {walked:?}"
    );
    let judge = step_at(&harness.orch, run, 0, -1).await;
    assert_eq!(judge.id, parked.run_step_id, "the judge call parked");
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Running, None),
        "no `fail_judge` for a lost fence"
    );
    let row = harness.orch.run(run).await;
    assert_eq!(
        (row.status, row.failure),
        (RunStatus::Running, None),
        "nothing parked for a human"
    );
    assert_eq!(
        note_count(&harness.orch, ids::HTUI_ANA_2).await,
        notes,
        "no note"
    );
}

/// I-6 and D4 at a group's `join_all`: whatever order the candidates settled in, a cancel
/// is raised over a lost fence and both over a failure write's error, so the walk's
/// catch-all settles nothing; with neither, the first error is raised.
#[test]
fn a_group_raises_a_cancel_then_a_lost_fence_then_the_first_error() {
    use htui_core::store::StoreError;

    let run = RunId::new();
    let cancel = || Err(EngineError::Cancelled { run });
    let fence = || {
        Err(EngineError::Store(StoreError::Fenced {
            step: StepId::new(),
        }))
    };
    let failed = |reason: &str| Err(EngineError::Store(StoreError::Backend(reason.into())));

    assert!(crate::engine::group_error(run, [Ok(()), Ok(())]).is_none());
    assert!(matches!(
        crate::engine::group_error(run, [failed("write"), cancel()]),
        Some(EngineError::Cancelled { run: raised }) if raised == run
    ));
    assert!(matches!(
        crate::engine::group_error(run, [fence(), Ok(()), cancel()]),
        Some(EngineError::Cancelled { .. })
    ));
    assert!(matches!(
        crate::engine::group_error(run, [failed("write"), fence()]),
        Some(EngineError::Store(StoreError::Fenced { .. }))
    ));
    assert!(matches!(
        crate::engine::group_error(run, [Ok(()), failed("first"), failed("second")]),
        Some(EngineError::Store(StoreError::Backend(reason))) if reason == "first"
    ));
}

/// B-17: a cancel that reached the walk before its session spawns nothing.
#[tokio::test(start_paused = true)]
async fn a_cancel_before_the_session_spawns_nothing() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    let orch = &harness.orch;
    let built = Arc::new(AtomicUsize::new(0));
    let graphs = orch.graphs();
    let driver = |_candidate: &SnapshotCandidate, key: &SessionKey<'_>| {
        built.fetch_add(1, Ordering::SeqCst);
        orch.driver_for_key(key)
    };
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let engine = Engine::new(
        fake_parts(orch, &graphs, &driver, &scrubber)
            .await
            .expect("the harness has a box"),
    );
    let run = engine
        .enqueue(ids::HTUI_FEAT_3, RunMode::Manual, None, None)
        .await
        .expect("the graph resolves");

    orch.cancel_walks(GRACE);
    let claimed = walked(engine.claim(run)).await;

    assert!(
        matches!(claimed, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {claimed:?}"
    );
    assert_eq!(
        built.load(Ordering::SeqCst),
        0,
        "no driver was built or started"
    );
    assert!(orch.store.relay_rows().is_empty());
}

// -- MOD-70 T3: follow-ups for engine steps (plan D8, D9; blueprint §7.4) ------------

/// The text every case's client queues first.
const FOLLOW_UP: &str = "also cover the edge cases";

/// The second turn a follow-up starts: a line of text, then `Done { EndTurn }`.
fn a_second_turn() -> Vec<ScriptEvent> {
    vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "the edge cases are covered".into(),
            message_id: None,
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]
}

/// MOD-70 B-9: turn 0 is [`parks`]' (the client's rendezvous, finished once answered);
/// turn 1 is `turn1`, what a follow-up starts. A document with `body`.
fn parks_then(turn1: Vec<ScriptEvent>, body: &str) -> ScriptedStep {
    let mut step = parks(body);
    step.script = Script::turns(vec![step.script.turns[0].events.clone(), turn1]);
    step
}

/// A judge call that parks on [`request`] and, once answered, writes a verdict naming
/// candidate `winner`.
fn judge_parks(winner: i32) -> ScriptedStep {
    ScriptedStep {
        output: ScriptedStep::judge(winner, &[]).output,
        ..parks("")
    }
}

/// The client queues `text` for `step` as the demo user from the demo box (D3).
async fn request_follow_up(store: &MemStore, step: StepId, text: &str) -> FollowUpRequest {
    store
        .request_follow_up(NewFollowUp {
            id: RunCommandId::new(),
            run_step_id: step,
            text: FollowUpText::new(text.to_owned()).expect("the client accepts the text"),
            issued_by: ids::USER,
            issued_box: ids::BOX,
        })
        .await
        .expect("the enqueue is answered")
}

/// [`request_follow_up`], which must be queued; the row's id.
async fn queued(store: &MemStore, step: StepId, text: &str) -> RunCommandId {
    match request_follow_up(store, step, text).await {
        FollowUpRequest::Queued(id) => id,
        refused @ FollowUpRequest::Refused(_) => {
            panic!("the follow-up was not queued: {refused:?}")
        }
    }
}

/// The client answers `row` with its first (allow) option.
async fn answer(store: &MemStore, row: &StepPermission) {
    let answered = store
        .answer_permission(row.id, &row.options[0].id, ids::USER, ids::BOX)
        .await
        .expect("the answer is read");
    assert_eq!(
        answered,
        htui_core::model::AnswerOutcome::Answered,
        "the client's answer wins"
    );
}

/// B-9: [`answering_client`] that queues a follow-up for the parked row's step **before**
/// it answers, so the row is pending at the turn's `done`. Answers the parked row and the
/// follow-up's id.
fn following_client(
    store: MemStore,
    item: ItemId,
    text: &'static str,
) -> tokio::task::JoinHandle<Option<(StepPermission, RunCommandId)>> {
    tokio::spawn(async move {
        let row = parked_row(&store, item).await?;
        let id = queued(&store, row.run_step_id, text).await;
        answer(&store, &row).await;
        Some((row, id))
    })
}

/// Follow-up `id`'s status, resolution and whether its text is still stored (B-1).
fn the_follow_up(store: &MemStore, id: RunCommandId) -> (RunCommandStatus, Option<String>, bool) {
    store
        .follow_up_rows()
        .into_iter()
        .find(|(row, _)| row.id == id)
        .map(|(row, text)| (row.status, row.resolution, text))
        .expect("the follow-up row exists")
}

/// Polls every 100 ms until follow-up `id` was taken for a turn; `None` after
/// [`CLIENT_LIMIT`].
async fn applied(store: &MemStore, id: RunCommandId) -> Option<()> {
    let poll = async {
        while the_follow_up(store, id).0 != RunCommandStatus::Applied {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(CLIENT_LIMIT, poll).await.ok()
}

/// The turns of a log's `follow_up` rows, in `seq` order.
fn follow_up_turns(log: &[SessionEvent]) -> Vec<i32> {
    log.iter()
        .filter(|row| row.kind == EventKind::FollowUp)
        .map(|row| row.turn)
        .collect()
}

/// Whether a log's `follow_up` rows include the one [`FOLLOW_UP`] sent.
fn carries_the_follow_up(log: &[SessionEvent]) -> bool {
    log.iter()
        .any(|row| row.kind == EventKind::FollowUp && row.payload["text"] == FOLLOW_UP)
}

/// How many `done` rows a log holds: one per turn.
fn dones_in(log: &[SessionEvent]) -> usize {
    log.iter().filter(|row| row.kind == EventKind::Done).count()
}

/// `step` has exactly one follow-up window, and it is closed.
fn assert_window_closed(store: &MemStore, step: StepId) {
    let windows: Vec<_> = store
        .follow_up_windows()
        .into_iter()
        .filter(|window| window.run_step_id == step)
        .collect();
    assert_eq!(windows.len(), 1, "one window for the step: {windows:?}");
    assert!(
        windows[0].closed_at.is_some(),
        "the session's exit closed it: {windows:?}"
    );
}

/// `ANA-2` as [`ana_2_judged_with_a_parked_call`] sets it up, with candidate 0's session
/// and judge call 0 replaced, and judge call 1 agreeing on candidate 0.
async fn ana_2_judged_with(harness: &Harness, candidate: ScriptedStep, judge: ScriptedStep) {
    ana_2_judged_with_a_parked_call(harness).await;
    harness
        .orch
        .script_candidate("research", 1, 0, 0, candidate);
    harness
        .orch
        .script_candidate("research:judge", 1, -1, 0, judge);
    harness
        .orch
        .script_candidate("research:judge", 1, -1, 1, ScriptedStep::judge(0, &[]));
}

/// MOD-70 D8 end to end: a follow-up queued while `prd`'s main session is parked is sent
/// when that turn ends and runs a second turn; the step settles `done` and the walk rests
/// at `plan`'s gate.
#[tokio::test(start_paused = true)]
async fn a_follow_up_queued_while_parked_runs_a_second_turn_before_the_gate() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness
        .orch
        .script("prd", 1, parks_then(a_second_turn(), "the prd"));
    let client = following_client(harness.orch.store.clone(), ids::HTUI_FEAT_3, FOLLOW_UP);

    let walked = walked(Box::pin(harness.dispatch(start_feat_3()))).await;
    let (parked, id) = client
        .await
        .expect("the client task ends")
        .expect("the client saw the parked request");

    let Ok(CommandOutcome::Started { run, rest }) = walked else {
        panic!("the walk resumed and started: {walked:?}");
    };
    assert_eq!(
        (rest.run, rest.position),
        (RunStatus::AwaitingApproval, Some(1)),
        "the claim walked on to `plan`'s gate"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.id, parked.run_step_id, "the client queued for `prd`");
    assert_eq!(prd.status, StepStatus::Done, "the step settled `done`");
    let log = log(&harness.orch.store, prd.id).await;
    assert_eq!(follow_up_turns(&log), [1], "one follow-up, sent as turn 1");
    assert_eq!(dones_in(&log), 2, "two turns, two `done`s");
    assert_eq!(
        the_follow_up(&harness.orch.store, id),
        (RunCommandStatus::Applied, None, false),
        "applied, its text gone (I-5)"
    );
    assert_window_closed(&harness.orch.store, prd.id);
}

/// MOD-70 D8: a fan-out candidate's session takes a follow-up; it lands on that
/// candidate's log only, and the judge still picks a winner.
#[tokio::test(start_paused = true)]
async fn a_fan_out_candidate_takes_a_follow_up() {
    let harness = Harness::new().await;
    ana_2_judged_with(
        &harness,
        parks_then(a_second_turn(), "research by candidate 0"),
        ScriptedStep::judge(0, &[(0, "it covered the edge cases")]),
    )
    .await;
    let client = following_client(harness.orch.store.clone(), ids::HTUI_ANA_2, FOLLOW_UP);

    let walked = walked(Box::pin(harness.dispatch(start_ana_2()))).await;
    let (parked, id) = client
        .await
        .expect("the client task ends")
        .expect("the client saw the parked request");

    let Ok(CommandOutcome::Started { run, .. }) = walked else {
        panic!("the walk resumed and started: {walked:?}");
    };
    let first = step_at(&harness.orch, run, 0, 0).await;
    let second = step_at(&harness.orch, run, 0, 1).await;
    let judge = step_at(&harness.orch, run, 0, -1).await;
    assert_eq!(first.id, parked.run_step_id, "candidate 0 parked");
    assert_eq!(
        follow_up_turns(&log(&harness.orch.store, first.id).await),
        [1],
        "the follow-up is candidate 0's turn 1"
    );
    // The judge's own `follow_up` row is its reversed call's prompt (call 1), not ours.
    for (step, sent) in [(first.id, true), (second.id, false), (judge.id, false)] {
        assert_eq!(
            carries_the_follow_up(&log(&harness.orch.store, step).await),
            sent,
            "the follow-up lands on candidate 0's log only"
        );
    }
    assert_eq!(
        (first.status, second.status, judge.status),
        (StepStatus::Done, StepStatus::Superseded, StepStatus::Done),
        "candidate 0 won, its sibling lost, the judge decided"
    );
    assert_eq!(
        (first.selected, second.selected),
        (Some(true), Some(false)),
        "the judge picked candidate 0"
    );
    assert_eq!(
        the_follow_up(&harness.orch.store, id),
        (RunCommandStatus::Applied, None, false)
    );
    assert_window_closed(&harness.orch.store, first.id);
    assert_window_closed(&harness.orch.store, second.id);
}

/// MOD-70 D8, PRD Q2: a judge call opens no window; a follow-up for the judge step is
/// refused `Judge` while the call is live.
#[tokio::test(start_paused = true)]
async fn a_judge_step_opens_no_window() {
    let harness = Harness::new().await;
    ana_2_judged_with(
        &harness,
        ScriptedStep::done_with_output("research by candidate 0"),
        judge_parks(0),
    )
    .await;
    let store = harness.orch.store.clone();
    let client = tokio::spawn(async move {
        let row = parked_row(&store, ids::HTUI_ANA_2).await?;
        let refused = request_follow_up(&store, row.run_step_id, FOLLOW_UP).await;
        answer(&store, &row).await;
        Some((row, refused))
    });

    let walked = walked(Box::pin(harness.dispatch(start_ana_2()))).await;
    let (parked, refused) = client
        .await
        .expect("the client task ends")
        .expect("the judge's request was relayed");

    let Ok(CommandOutcome::Started { run, .. }) = walked else {
        panic!("the walk resumed and started: {walked:?}");
    };
    let judge = step_at(&harness.orch, run, 0, -1).await;
    assert_eq!(judge.id, parked.run_step_id, "the judge call parked");
    assert_eq!(
        refused,
        FollowUpRequest::Refused(FollowUpRefusal::Judge),
        "a judge session takes no follow-up"
    );
    assert_eq!(
        judge.status,
        StepStatus::Done,
        "the judge decided: {:?}",
        judge.gate_note
    );
    let windows = harness.orch.store.follow_up_windows();
    assert!(
        windows.iter().all(|window| window.run_step_id != judge.id),
        "no window for the judge step: {windows:?}"
    );
    assert_window_closed(
        &harness.orch.store,
        step_at(&harness.orch, run, 0, 0).await.id,
    );
    assert!(harness.orch.store.follow_up_rows().is_empty());
}

/// A follow-up turn that hangs: a second call parks on a request nobody answers, and the
/// turn ends only by a cancel. (A bare `ExpectCancel` fails the turn at once: the fake
/// session answers an uncancelled marker with a transport error.)
fn hangs_on_a_second_request() -> Vec<ScriptEvent> {
    let mut second = request();
    second.request_id = PermissionRequestId::new("req-2");
    second.tool_call_id = Some("call-2".to_owned());
    vec![
        ScriptEvent::Emit(DriverEvent::ToolCall(htui_agent::event::ToolCallEvent {
            tool_call_id: "call-2".to_owned(),
            title: "run the suite again".to_owned(),
            tool_kind: htui_agent::event::ToolKind::Execute,
            input: serde_json::json!({ "command": "cargo test" }),
            locations: Vec::new(),
        })),
        ScriptEvent::ParkPermission(second),
        ScriptEvent::ExpectCancel,
    ]
}

/// A client that queues [`FOLLOW_UP`] for `item`'s parked step and answers, waits until
/// the walk took it for turn 1 and turn 1 parked ([`hangs_on_a_second_request`]), then
/// queues a second one. Answers the first parked row and both ids.
async fn queues_into_turn_1(
    store: &MemStore,
    item: ItemId,
) -> Option<(StepPermission, RunCommandId, RunCommandId)> {
    let row = parked_row(store, item).await?;
    let first = queued(store, row.run_step_id, FOLLOW_UP).await;
    answer(store, &row).await;
    applied(store, first).await?;
    pending_row(store).await?;
    let second = queued(store, row.run_step_id, "and the docs").await;
    Some((row, first, second))
}

/// MOD-70 D8 with MOD-37's step deadline (OQ-3): the deadline covers the follow-up turn.
/// The cut settles the step `DeadlineElapsed` after turn 1 ran, and the cut's close
/// refuses a row queued during turn 1 with the cancelled sentence (D6 step 8).
#[tokio::test(start_paused = true)]
async fn a_follow_up_turn_cut_by_the_deadline_settles_deadline_elapsed() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    step_deadline(&harness, 5);
    harness
        .orch
        .script("prd", 1, parks_then(hangs_on_a_second_request(), "the prd"));
    let store = harness.orch.store.clone();

    let (walked, client) = tokio::join!(
        walked(Box::pin(harness.dispatch(start_feat_3()))),
        queues_into_turn_1(&store, ids::HTUI_FEAT_3)
    );

    let (parked, first, second) = client.expect("the client saw turn 1 start");
    let Ok(CommandOutcome::Started { run, rest }) = walked else {
        panic!("the cut walk answers `Started`, not `Cancelled`: {walked:?}");
    };
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "`always` parks the failure"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.id, parked.run_step_id);
    assert_eq!(prd.status, StepStatus::AwaitingApproval);
    let notes = deadline_notes(&harness.orch, ids::HTUI_FEAT_3).await;
    assert!(!notes.is_empty(), "the settle's reason is the deadline");
    assert_eq!(
        follow_up_turns(&log(&store, prd.id).await),
        [1],
        "turn 1 ran before the cut"
    );
    assert_eq!(
        the_follow_up(&store, first),
        (RunCommandStatus::Applied, None, false),
        "the first was sent"
    );
    assert_eq!(
        the_follow_up(&store, second),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_CANCELLED.to_owned()),
            false
        ),
        "the cut's close refused the second with the cancelled sentence"
    );
    assert_window_closed(&store, prd.id);
}

/// MOD-70 D8, I-6: a run cancel during a follow-up turn ends the walk `Cancelled` and
/// finishes no step; the close refuses a row queued during that turn.
#[tokio::test(start_paused = true)]
async fn a_cancel_during_a_follow_up_turn_finishes_no_step() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness
        .orch
        .script("prd", 1, parks_then(hangs_on_a_second_request(), "the prd"));
    let orch = &harness.orch;

    let (walked, client) =
        tokio::join!(walked(Box::pin(harness.dispatch(start_feat_3()))), async {
            let queued = queues_into_turn_1(&orch.store, ids::HTUI_FEAT_3).await;
            orch.cancel_walks(GRACE);
            queued
        });

    let (parked, first, second) = client.expect("the client saw turn 1 start");
    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {walked:?}"
    );
    let prd = step_at(orch, run, 0, 0).await;
    assert_eq!(
        (prd.status, prd.finished_at),
        (StepStatus::Running, None),
        "a cancel settles nothing"
    );
    assert_eq!(
        the_follow_up(&orch.store, first),
        (RunCommandStatus::Applied, None, false)
    );
    assert_eq!(
        the_follow_up(&orch.store, second),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_CANCELLED.to_owned()),
            false
        ),
        "the cancel's close refused the second"
    );
    assert_window_closed(&orch.store, prd.id);
}

/// MOD-125 M2 D2, D3: a stop's cancel reaching a parked turn: the walk answers
/// `Cancelled`, `abandoned` runs as the runtime runs it, and `settle_stop` settles the run
/// and its step `stopped`. Every event the turn played before the cancel has its row, and
/// the turn's one `done` row, `cancelled`, is the last (the recorder flushed on it).
#[tokio::test(start_paused = true)]
async fn a_stop_records_the_turns_cancelled_done() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    let mut scripted = parks("the prd");
    let chunk = |text: &str| {
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: text.into(),
            message_id: None,
        }))
    };
    scripted.script.turns[0]
        .events
        .splice(0..0, [chunk("first"), chunk("second")]);
    harness.orch.script("prd", 1, scripted);

    let (walked, parked) = tokio::join!(
        walked(harness.dispatch(start_feat_3())),
        cancelling_client(&harness.orch)
    );

    let parked = parked.expect("the request was relayed before the cancel");
    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {walked:?}"
    );
    harness_engine!(harness.orch, engine);
    engine.abandoned(run).await;
    assert!(
        engine.settle_stop(run).await.expect("the stop settles"),
        "the stop is this process's to write"
    );
    assert_eq!(harness.orch.run(run).await.status, RunStatus::Stopped);
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.status, StepStatus::Stopped);
    let log = log(&harness.orch.store, prd.id).await;
    let kinds: Vec<EventKind> = log
        .iter()
        .filter(|row| row.kind != EventKind::Prompt)
        .map(|row| row.kind)
        .collect();
    // The banner (`other`, `session_started`) the resume reads, both chunks (merged
    // into one text row), the call, its request, I-7's cancelled answer, the call's
    // cancelled result, then the `done`.
    assert_eq!(
        kinds,
        [
            EventKind::Other,
            EventKind::AssistantText,
            EventKind::ToolCall,
            EventKind::PermissionRequest,
            EventKind::PermissionAnswer,
            EventKind::ToolResult,
            EventKind::Done,
        ],
        "every event before the `done` has its row, the `done` last: {log:?}"
    );
    assert!(
        log.iter()
            .any(|row| row.kind == EventKind::Other && row.payload["update"] == "session_started"),
        "the session banner stays: {log:?}"
    );
    assert!(
        log.iter().any(|row| row.kind == EventKind::AssistantText
            && row.payload["text"] == "firstsecond"),
        "both chunks were recorded: {log:?}"
    );
    let done = log.last().expect("the log holds the `done`");
    assert_eq!(
        done.payload["stop_reason"], "cancelled",
        "the turn's `done` is the cancel's: {done:?}"
    );
    assert_cancel_answered_once(&harness.orch, prd.id).await;
}

/// MOD-125 M2 D12: a stop's cancel during a follow-up turn refuses the follow-up queued
/// during the turn with the cancelled sentence (the relay's close, as on a cancel), and
/// `settle_stop`'s own close keeps it so: the person re-sends after the resume.
#[tokio::test(start_paused = true)]
async fn a_stopped_steps_pending_follow_up_is_refused_session_cancelled() {
    let harness = Harness::new().await;
    feat_3_with_prd_ungated(&harness).await;
    harness
        .orch
        .script("prd", 1, parks_then(hangs_on_a_second_request(), "the prd"));
    let orch = &harness.orch;
    let (walked, client) =
        tokio::join!(walked(Box::pin(harness.dispatch(start_feat_3()))), async {
            let queued = queues_into_turn_1(&orch.store, ids::HTUI_FEAT_3).await;
            orch.cancel_walks(GRACE);
            queued
        });
    let (parked, first, second) = client.expect("the client saw turn 1 start");
    let run = parked.run_id;
    assert!(
        matches!(walked, Err(EngineError::Cancelled { run: stopped }) if stopped == run),
        "the walk answers `Cancelled`: {walked:?}"
    );
    harness_engine!(harness.orch, engine);
    engine.abandoned(run).await;

    assert!(
        engine.settle_stop(run).await.expect("the stop settles"),
        "the stop is this process's to write"
    );

    assert_eq!(orch.run(run).await.status, RunStatus::Stopped);
    let prd = step_at(orch, run, 0, 0).await;
    assert_eq!((prd.status, prd.finished_at), (StepStatus::Stopped, None));
    assert_eq!(
        the_follow_up(&orch.store, first),
        (RunCommandStatus::Applied, None, false)
    );
    assert_eq!(
        the_follow_up(&orch.store, second),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_CANCELLED.to_owned()),
            false
        ),
        "the stopped step's pending follow-up is refused, its text gone"
    );
    assert_window_closed(&orch.store, prd.id);
}

/// MOD-70 B-18: [`dropped_while_parked`] with a follow-up queued before the drop, so the
/// dropped walk leaves its window open over a pending row. Answers the parked row and
/// the follow-up's id.
async fn dropped_with_a_follow_up(harness: &Harness) -> (StepPermission, RunCommandId) {
    feat_3_with_prd_ungated(harness).await;
    harness
        .orch
        .script("prd", 1, parks_then(a_second_turn(), "the prd"));
    let walk = harness.dispatch(start_feat_3());
    let parked = pending_row(&harness.orch.store);
    match futures::future::select(Box::pin(walk), Box::pin(parked)).await {
        futures::future::Either::Left((outcome, _)) => {
            panic!("the walk ended instead of parking: {outcome:?}")
        }
        futures::future::Either::Right((row, walk)) => {
            let row = row.expect("the request was relayed");
            let id = queued(&harness.orch.store, row.run_step_id, FOLLOW_UP).await;
            drop(walk);
            (row, id)
        }
    }
}

/// MOD-70 D9: the dropped walk's window is closed and its pending follow-up refused with
/// the session-ended sentence, its text gone.
fn assert_dropped_follow_up_refused(
    orch: &FakeOrchestrator,
    ghost: &StepPermission,
    id: RunCommandId,
) {
    assert_window_closed(&orch.store, ghost.run_step_id);
    assert_eq!(
        the_follow_up(&orch.store, id),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_SESSION_ENDED.to_owned()),
            false
        ),
        "a follow-up for a session nobody drives is refused, not stranded"
    );
}

/// MOD-70 D9 at the sweep: the same owner's re-adoption closes the dropped walk's window.
#[tokio::test(start_paused = true)]
async fn a_dead_walks_follow_up_is_refused_when_its_sweep_readopts_the_run() {
    let harness = Harness::new().await;
    let (ghost, id) = dropped_with_a_follow_up(&harness).await;
    harness.orch.dead_walks.mark(ghost.run_id);
    harness_engine!(harness.orch, engine);

    let swept = engine.sweep().await.expect("the sweep runs");

    assert_eq!(
        swept.iter().map(|adopted| adopted.run).collect::<Vec<_>>(),
        [ghost.run_id],
        "the same owner re-adopted the run"
    );
    assert_dropped_follow_up_refused(&harness.orch, &ghost, id);
    assert_ghost_staled(&harness.orch, &ghost).await;
}

/// MOD-70 D9 at a command's take of a dead walk's run.
#[tokio::test(start_paused = true)]
async fn a_dead_walks_follow_up_is_refused_when_a_command_retakes_the_lease() {
    let harness = Harness::new().await;
    let (ghost, id) = dropped_with_a_follow_up(&harness).await;
    harness.orch.dead_walks.mark(ghost.run_id);
    harness_engine!(harness.orch, engine);

    engine
        .take_lease(ghost.run_id)
        .await
        .expect("this owner's lease renews");

    assert_dropped_follow_up_refused(&harness.orch, &ghost, id);
    assert_ghost_staled(&harness.orch, &ghost).await;
}

/// MOD-70 D9 at `abandoned`: the window closes before the lease goes back.
#[tokio::test(start_paused = true)]
async fn an_abandoned_walks_follow_up_is_refused_before_the_lease_goes_back() {
    let harness = Harness::new().await;
    let (ghost, id) = dropped_with_a_follow_up(&harness).await;
    harness_engine!(harness.orch, engine);

    engine.abandoned(ghost.run_id).await;
    engine
        .take_lease(ghost.run_id)
        .await
        .expect("the released lease is takeable");

    assert_dropped_follow_up_refused(&harness.orch, &ghost, id);
    assert_ghost_staled(&harness.orch, &ghost).await;
}

/// MOD-70 review M-3: [`dropped_with_a_follow_up`] leaves the rows a failed close leaves
/// (D6 step 8 gave up after its retries, R-3): the step's window open over a pending
/// follow-up, the run `running` under this owner's lease and not in `DeadWalks`. A walk
/// that then settles the run terminal closes the run's windows before it gives the lease
/// back, so the row is refused with its text gone rather than kept for ever.
#[tokio::test(start_paused = true)]
async fn a_stranded_follow_up_is_refused_when_its_run_finishes() {
    let harness = Harness::new().await;
    let (ghost, id) = dropped_with_a_follow_up(&harness).await;
    assert_eq!(
        the_follow_up(&harness.orch.store, id).0,
        RunCommandStatus::Pending,
        "the stranded follow-up is pending, its window open"
    );
    harness_engine!(harness.orch, engine);
    let (store, now) = (&harness.orch.store, harness.orch.clock.now());

    engine
        .walk_leased(ghost.run_id, engine.fresh_until(), async {
            store
                .finish_run(ghost.run_id, RunStatus::Failed, Some("it gave up"), now)
                .await?;
            Ok::<_, EngineError>(())
        })
        .await
        .expect("the walk finished the run");

    assert_eq!(
        harness.orch.run(ghost.run_id).await.status,
        RunStatus::Failed
    );
    assert_dropped_follow_up_refused(&harness.orch, &ghost, id);
}

/// MOD-70 review R2 P-1: [`dropped_with_a_follow_up`]'s stranded follow-up (the window
/// close gave up, R-3) on a run the walk then parks at a gate. The walk gives the lease
/// back with no live session, and no later re-take of a parked run closes anything (D9
/// runs only for `DeadWalks`), so the run's windows close before the lease goes back,
/// as for a run that finished.
#[tokio::test(start_paused = true)]
async fn a_stranded_follow_up_is_refused_when_its_run_parks() {
    let harness = Harness::new().await;
    let (ghost, id) = dropped_with_a_follow_up(&harness).await;
    assert_eq!(
        the_follow_up(&harness.orch.store, id).0,
        RunCommandStatus::Pending,
        "the stranded follow-up is pending, its window open"
    );
    harness_engine!(harness.orch, engine);
    let (store, now) = (&harness.orch.store, harness.orch.clock.now());

    engine
        .walk_leased(ghost.run_id, engine.fresh_until(), async {
            assert!(
                store
                    .transition_run(
                        ghost.run_id,
                        RunStatus::Running,
                        RunStatus::AwaitingApproval,
                        now,
                    )
                    .await?,
                "the walk parked the run"
            );
            Ok::<_, EngineError>(())
        })
        .await
        .expect("the walk parked the run");

    let row = harness.orch.run(ghost.run_id).await;
    assert_eq!(row.status, RunStatus::AwaitingApproval);
    assert_eq!(
        row.lease_expires_at,
        Some(now),
        "the parked run's lease went back"
    );
    assert_dropped_follow_up_refused(&harness.orch, &ghost, id);
}

/// MOD-70 review M-3 at a cancel command: the run's stranded follow-up is refused with
/// the run-cancelled sentence before the cancel gives the lease back.
#[tokio::test(start_paused = true)]
async fn a_stranded_follow_up_is_refused_when_its_run_is_cancelled() {
    let harness = Harness::new().await;
    let (ghost, id) = dropped_with_a_follow_up(&harness).await;

    let cancelled = harness
        .dispatch(Command::CancelRun { run: ghost.run_id })
        .await;

    assert!(
        matches!(cancelled, Ok(CommandOutcome::Cancelled { .. })),
        "the cancel lands: {cancelled:?}"
    );
    assert_window_closed(&harness.orch.store, ghost.run_step_id);
    assert_eq!(
        the_follow_up(&harness.orch.store, id),
        (
            RunCommandStatus::Refused,
            Some(FOLLOW_UP_RUN_CANCELLED.to_owned()),
            false
        ),
        "a cancelled run's follow-up is refused, not stranded"
    );
}
