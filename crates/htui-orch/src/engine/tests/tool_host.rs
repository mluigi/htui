//! The engine's tool seam over a `FakeToolHost`.

use std::sync::Arc;

use htui_agent::error::DriverError;
use htui_core::fixtures::ids;
use htui_core::model::{Gate, ItemId, RunId, RunMode, RunStatus, RunStep, StepStatus, Transport};
use htui_core::prompt::render::HostnameLine;
use htui_core::store::{ReadStore as _, StepFence, StoreError};

use super::Harness;
use crate::command::{Command, CommandOutcome, EngineError};
use crate::engine::SessionKey;
use crate::fake::{FakeOrchestrator, FakeToolHost, ScriptedStep};
use crate::status::RunFailure;
use crate::tools::ToolHostError;

/// A harness whose engines carry `host`.
fn hosted(host: &Arc<FakeToolHost>) -> Harness {
    Harness {
        orch: FakeOrchestrator::demo().with_tool_host(Arc::clone(host)),
    }
}

fn key<'k>(phase: &'k str, fanout_index: i32, call: u32) -> SessionKey<'k> {
    SessionKey {
        phase,
        attempt: 1,
        fanout_index,
        call,
    }
}

/// `FEAT-3` freed, `prd` ungated so the walk settles it and parks at `plan`'s gate.
async fn feat_3_prd_ungated(harness: &Harness) {
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.gate = Gate::Never;
            }
        })
        .await;
}

async fn start(harness: &Harness, item: ItemId) -> Result<CommandOutcome, EngineError> {
    harness
        .dispatch(Command::StartRun {
            item,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
}

async fn started(harness: &Harness, item: ItemId) -> (RunId, crate::command::Rest) {
    match start(harness, item).await {
        Ok(CommandOutcome::Started { run, rest }) => (run, rest),
        other => panic!("`StartRun` answers `Started`: {other:?}"),
    }
}

async fn step_at(orch: &FakeOrchestrator, run: RunId, position: i32, fanout_index: i32) -> RunStep {
    orch.steps(run)
        .await
        .into_iter()
        .find(|step| step.position == position && step.fanout_index == fanout_index)
        .expect("the walk created the step")
}

/// The seq-0 prompt text the recorder stored for `step`.
async fn prompt_of(orch: &FakeOrchestrator, step: &RunStep) -> String {
    orch.store
        .step_events(step.id)
        .await
        .expect("MemStore never fails a read")
        .expect("the step recorded its session")
        .iter()
        .find(|event| event.seq == 0)
        .expect("seq 0 is the prompt")
        .payload["text"]
        .as_str()
        .expect("the prompt payload carries its text")
        .to_owned()
}

/// `ANA-2` with `research` fanned out two ways, every phase ungated and `agy` judging.
async fn ana_2_fanned_and_judged(harness: &Harness) {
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
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    settings["judge_agent_id"] = serde_json::json!(ids::AGENT_AGY);
    harness.orch.store.set_project_settings(project, settings);
    for index in 0..2 {
        harness
            .orch
            .script_candidate("research", 1, index, 0, ScriptedStep::done_without_output());
        harness.orch.writes_through_tools(
            &key("research", index, 0),
            &format!("research by candidate {index}"),
        );
    }
    for call in 0..2 {
        harness.orch.script_candidate(
            "research:judge",
            1,
            -1,
            call,
            ScriptedStep::done_without_output(),
        );
    }
}

/// The verdict body a judge call writes through the tool.
fn verdict(winner: i32, reason: &str) -> String {
    let json = serde_json::json!({ "winner": winner, "reasons": { winner.to_string(): reason } });
    format!("Compared.\n\n```json\n{json}\n```")
}

#[tokio::test(start_paused = true)]
async fn without_a_tool_host_the_spec_has_no_server_and_no_port() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    let _ = started(&harness, ids::HTUI_FEAT_3).await;
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the prd session started");
    assert!(spec.mcp.is_empty(), "{:?}", spec.mcp);
    assert_eq!(spec.prompt, None);
    assert!(harness.orch.tool_host().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_phase_session_registers_its_scope() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    // MOD-112 M1 D1: a run queued from a workspace, so the scope's copy is observable.
    let run = match harness
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: Some(ids::WORKSPACE_PLATFORM),
            on: None,
        })
        .await
    {
        Ok(CommandOutcome::Started { run, .. }) => run,
        other => panic!("`StartRun` answers `Started`: {other:?}"),
    };
    assert_eq!(
        harness.orch.run(run).await.workspace_id,
        Some(ids::WORKSPACE_PLATFORM)
    );
    let step = step_at(&harness.orch, run, 0, 0).await;
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the prd session started");
    let project = harness
        .orch
        .store
        .project(harness.orch.run(run).await.project_id)
        .await
        .expect("MemStore never fails a read")
        .expect("the run's project");
    let hostname = if htui_core::prompt::settings::resolve_box_hostname(Some(&project.settings)) {
        HostnameLine::Shown
    } else {
        HostnameLine::Omitted
    };

    assert_eq!(
        host.opened(),
        [crate::tools::ToolScope {
            run_id: run,
            step_id: step.id,
            project_id: project.id,
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            item_id: Some(ids::HTUI_FEAT_3),
            box_id: harness.orch.box_id(),
            work_box_id: harness.orch.box_id(),
            user: harness.orch.user(),
            fence: StepFence::Lease(harness.orch.owner()),
            output_kind: Some("prd".to_owned()),
            hostname,
            command_queue: false,
            cwd: spec.cwd.clone(),
            extra_dirs: Vec::new(),
            transport: Transport::Acp,
            toolbox_writes: false,
            coordinator: None,
        }]
    );
}

/// MOD-127 M3 D13, R1: the lease an item step opens never sets `toolbox_writes`, the one
/// field `toolbox_add`'s `advertised` reads, so an item step is never offered the tool.
#[tokio::test(start_paused = true)]
async fn an_item_step_s_scope_is_not_offered_toolbox_add() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    let (run, _) = started(&harness, ids::HTUI_FEAT_3).await;
    let opened = host.opened();
    assert!(!opened.is_empty(), "the prd step opened its lease");
    for scope in opened {
        assert_eq!(scope.run_id, run);
        assert_eq!(scope.item_id, Some(ids::HTUI_FEAT_3));
        assert!(matches!(scope.fence, StepFence::Lease(_)), "{scope:?}");
        assert!(!scope.toolbox_writes, "{scope:?}");
    }
}

/// MOD-152 D11: the scope carries the isolator's `extra_dirs`, the same list the session
/// itself is started with, so `command_run`'s `repo` argument names what the agent can read.
#[tokio::test(start_paused = true)]
async fn a_phase_session_s_scope_carries_the_isolator_s_extra_dirs() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    harness
        .orch
        .isolator
        .script_extra_dirs(vec![std::path::PathBuf::from("/fake/elsewhere/docs")]);
    let _ = started(&harness, ids::HTUI_FEAT_3).await;
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the prd session started");
    let elsewhere = std::path::PathBuf::from("/fake/elsewhere/docs");
    assert_eq!(spec.extra_dirs, vec![elsewhere.clone()]);
    assert_eq!(
        host.opened()
            .iter()
            .map(|scope| scope.extra_dirs.clone())
            .collect::<Vec<_>>(),
        [vec![elsewhere]],
    );
}

/// MOD-11 D16: the scope's `command_queue` is the exposure `drive_once` resolved — on for
/// an `always` phase, and the spec agrees.
#[tokio::test(start_paused = true)]
async fn an_exposed_phase_s_scope_carries_the_command_queue() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.command_queue = htui_core::model::CommandQueue::Always;
            }
        })
        .await;
    let _ = started(&harness, ids::HTUI_FEAT_3).await;
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the prd session started");
    assert!(spec.tools.command_run, "the exposure");
    assert_eq!(
        host.opened()
            .iter()
            .map(|scope| scope.command_queue)
            .collect::<Vec<_>>(),
        [true],
        "the scope advertises `command_run`"
    );
}

/// MOD-11 R1 C: with no tool host nothing can serve `command_run`, so an exposed phase's
/// step gets neither the tool nor the R-MCP-4 denials nor the prompt's `command_queue`
/// section (D19's `document_tool` precedent).
#[tokio::test]
async fn a_host_less_exposed_step_gets_no_command_run_no_denials_no_section() {
    let harness = Harness::new().await;
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.command_queue = htui_core::model::CommandQueue::Always;
            }
        })
        .await;
    assert!(harness.orch.tool_host().is_none(), "the premise");

    let (spec, prompt) = super::spied_start(&harness.orch).await;

    assert!(!spec.tools.command_run, "no host, no tool");
    assert!(
        !spec
            .permission
            .rules
            .iter()
            .any(|rule| rule.reason.ends_with("(R-MCP-4)")),
        "no denials: {:?}",
        spec.permission.rules
    );
    assert!(
        !prompt.contains("<section name=\"command_queue\""),
        "no section:\n{prompt}"
    );
}

/// MOD-11 R1 H1 (amends D16): a persona that denies `execute` on an exposed phase gets
/// no `command_run`, no R-MCP-4 denial and no `command_queue` section — the prompt never
/// names a tool the session lacks.
#[tokio::test]
async fn an_execute_denying_persona_loses_command_run_and_its_section() {
    use htui_core::model::{NewPersona, PersonaId, PersonaPermission, PersonaTools};
    use htui_core::store::WriteStore as _;

    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.command_queue = htui_core::model::CommandQueue::Always;
            }
        })
        .await;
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

    let (spec, prompt) = super::spied_start(&harness.orch).await;

    assert!(!spec.tools.command_run, "an execute denial drops the tool");
    assert!(
        !spec
            .permission
            .rules
            .iter()
            .any(|rule| rule.reason.ends_with("(R-MCP-4)")),
        "and the denials: {:?}",
        spec.permission.rules
    );
    assert!(
        !prompt.contains("<section name=\"command_queue\""),
        "and the section:\n{prompt}"
    );
    assert_eq!(
        host.opened()
            .iter()
            .map(|scope| scope.command_queue)
            .collect::<Vec<_>>(),
        [false],
        "the scope advertises no `command_run`"
    );
}

/// MOD-11 R1 L4: the R-MCP-4 denials end at a word — `make` and `make -j8` are refused,
/// `makepkg` and `cargo build-sbf` are not.
#[tokio::test(start_paused = true)]
async fn the_heavy_denials_match_whole_command_words() {
    use htui_agent::event::{PermissionOption, PermissionOptionKind, ToolCallEvent};

    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    harness
        .repoint(ids::HTUI_FEAT_3, |phase| {
            if phase.name == "prd" {
                phase.command_queue = htui_core::model::CommandQueue::Always;
            }
        })
        .await;
    let _ = started(&harness, ids::HTUI_FEAT_3).await;
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the prd session started");
    let options = [PermissionOption {
        id: "reject-once".to_owned(),
        label: "Reject".to_owned(),
        kind: PermissionOptionKind::RejectOnce,
    }];
    let refused = |command: &str| {
        let call = ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "Bash".to_owned(),
            tool_kind: htui_agent::event::ToolKind::Execute,
            input: serde_json::json!({ "command": command }),
            locations: Vec::new(),
        };
        htui_agent::permission::evaluate(&spec.permission, Some(&call), &options)
            .is_some_and(|answer| answer.reason.ends_with("(R-MCP-4)"))
    };
    assert!(refused("make"), "the bare word");
    assert!(refused("make -j8"));
    assert!(refused("cargo build --release"));
    assert!(!refused("makepkg -si"), "another word");
    assert!(!refused("cargo build-sbf"), "another subcommand");
}

#[tokio::test(start_paused = true)]
async fn the_spec_carries_the_leases_server() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    let _ = started(&harness, ids::HTUI_FEAT_3).await;
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the prd session started");
    assert_eq!(spec.mcp.len(), 1, "one server: htui");
    assert_eq!(spec.mcp[0].name, "htui");
    assert_eq!(spec.mcp[0].args, ["mcp"]);
    let token = spec.mcp[0]
        .env
        .get("HTUI_MCP_TOKEN")
        .expect("the lease's token");
    assert_eq!(
        host.scope_for_token(token).map(|scope| scope.step_id),
        Some(spec.step_id),
        "the token names this session's scope"
    );
    assert_eq!(spec.prompt, None, "an ACP scope gets no prompt port");
}

#[tokio::test(start_paused = true)]
async fn a_cli_candidate_s_spec_carries_the_leases_prompt_port() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    feat_3_prd_ungated(&harness).await;
    harness
        .orch
        .with_candidates("prd", vec![(ids::AGENT_CLAUDE_CLI, "default")]);
    let _ = started(&harness, ids::HTUI_FEAT_3).await;
    let opened = host.opened();
    assert_eq!(opened[0].transport, Transport::Cli, "B-18: the agent row's");
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the prd session started");
    assert!(
        spec.prompt.is_some(),
        "B-21: a CLI scope's lease lends a port"
    );
}

/// MOD-11 D18: a host that lends prompt ports admits a CLI agent to a gated phase
/// (`inline_prompt`), and its session starts with the lease's port.
#[tokio::test(start_paused = true)]
async fn a_gated_cli_step_with_a_port_starts() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    harness
        .orch
        .with_candidates("prd", vec![(ids::AGENT_CLAUDE_CLI, "default")]);
    let (run, rest) = started(&harness, ids::HTUI_FEAT_3).await;
    assert_ne!(
        rest.failure,
        Some(RunFailure::MissingCapability),
        "the interlock admits a CLI agent with a prompt port"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.phase_name, "prd");
    let opened = host.opened();
    assert_eq!(opened[0].transport, Transport::Cli);
    let spec = harness
        .orch
        .spec_for(&key("prd", 0, 0))
        .expect("the gated prd session started");
    assert!(spec.prompt.is_some(), "the session carries the port");
}

/// MOD-11 D18: the start-time guard. A gated CLI step whose lease came back without a
/// prompt port is refused before its agent starts, so the interlock cannot be bypassed.
#[tokio::test(start_paused = true)]
async fn a_gated_cli_step_without_a_prompt_port_is_refused_at_start() {
    let host = Arc::new(FakeToolHost::default().without_prompt_ports());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    harness
        .orch
        .with_candidates("prd", vec![(ids::AGENT_CLAUDE_CLI, "default")]);
    let refused = start(&harness, ids::HTUI_FEAT_3)
        .await
        .expect_err("the guard refuses the step");
    assert!(
        matches!(
            &refused,
            EngineError::Driver(DriverError::Spawn(why))
                if why.starts_with("missing_capability: inline_approval")
        ),
        "{refused}"
    );
    assert!(
        harness.orch.spec_for(&key("prd", 0, 0)).is_none(),
        "no session started"
    );
    assert_eq!(host.live(), 0, "the portless lease was dropped");
}

#[tokio::test(start_paused = true)]
async fn the_lease_ends_with_the_session() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    harness.free_feat_3().await;
    let _ = started(&harness, ids::HTUI_FEAT_3).await;
    assert_eq!(host.opened().len(), 1);
    assert_eq!(host.live(), 0, "B-17: dropped when `drive_once` returns");
}

#[tokio::test(start_paused = true)]
async fn a_tool_written_document_is_the_candidates_output() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    feat_3_prd_ungated(&harness).await;
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_without_output());
    harness
        .orch
        .writes_through_tools(&key("prd", 0, 0), "the prd, through the tool");

    let (run, rest) = started(&harness, ids::HTUI_FEAT_3).await;
    assert_eq!(
        rest.run,
        RunStatus::AwaitingApproval,
        "parked at `plan`'s gate"
    );
    let prd = step_at(&harness.orch, run, 0, 0).await;
    assert_eq!(prd.status, StepStatus::Done);
    let writes = harness.orch.tool_writes();
    assert_eq!(writes.len(), 1);
    let written = writes[0].clone().expect("the fenced write landed");
    assert_eq!(
        (
            written.kind.as_str(),
            written.body.as_str(),
            written.produced_by_step_id
        ),
        ("prd", "the prd, through the tool", Some(prd.id))
    );
    let plan = step_at(&harness.orch, run, 1, 0).await;
    assert_eq!(plan.phase_name, "plan", "the walk went on to `plan`");
}

#[tokio::test(start_paused = true)]
async fn the_judge_opens_two_leases_and_resolves_on_two_tool_documents() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    ana_2_fanned_and_judged(&harness).await;
    for call in 0..2 {
        harness
            .orch
            .writes_through_tools(&key("research:judge", -1, call), &verdict(1, "deeper"));
    }

    let (run, _rest) = started(&harness, ids::HTUI_ANA_2).await;
    let judge = step_at(&harness.orch, run, 0, -1).await;
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Done, Some("deeper")),
        "both tool-written verdicts agree"
    );
    let winner = step_at(&harness.orch, run, 0, 1).await;
    assert_eq!(winner.selected, Some(true));
    let judge_scopes: Vec<_> = host
        .opened()
        .into_iter()
        .filter(|scope| scope.step_id == judge.id)
        .collect();
    assert_eq!(judge_scopes.len(), 2, "one lease per judge call");
    assert!(
        judge_scopes
            .iter()
            .all(|scope| scope.output_kind.as_deref() == Some("judge")),
        "{judge_scopes:?}"
    );
    assert_eq!(host.live(), 0);
    assert!(
        harness.orch.tool_writes().iter().all(Result::is_ok),
        "every write landed"
    );
}

/// D19: the judge's replayed `{{task}}` is the candidate's prompt less the candidate's own
/// `output` trailer, so the hosted judge prompt carries exactly one, naming `judge`.
#[tokio::test(start_paused = true)]
async fn a_hosted_judge_prompt_has_one_output_trailer_naming_judge() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    ana_2_fanned_and_judged(&harness).await;
    for call in 0..2 {
        harness
            .orch
            .writes_through_tools(&key("research:judge", -1, call), &verdict(1, "deeper"));
    }

    let (run, _rest) = started(&harness, ids::HTUI_ANA_2).await;
    let candidate = prompt_of(&harness.orch, &step_at(&harness.orch, run, 0, 0).await).await;
    assert!(
        candidate.contains("Write your `research` document"),
        "the candidate's own trailer: {candidate}"
    );
    let judge = prompt_of(&harness.orch, &step_at(&harness.orch, run, 0, -1).await).await;
    assert_eq!(
        judge.matches("<section name=\"output\">").count(),
        1,
        "{judge}"
    );
    assert!(
        !judge.contains("Write your `research` document"),
        "the replayed task drops the candidate's trailer: {judge}"
    );
    assert!(
        judge.trim_end().ends_with(
            "<section name=\"output\">\nWrite your `judge` document by calling the \
                     `document_write` tool of the `htui` MCP server; text left only in your \
                     reply is not recorded.\n</section>"
        ),
        "{judge}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tool_write_after_the_lease_moved_is_fenced_and_the_walk_loses_its_lease() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    feat_3_prd_ungated(&harness).await;
    harness
        .orch
        .script("prd", 1, ScriptedStep::done_without_output());
    harness
        .orch
        .writes_through_tools(&key("prd", 0, 0), "too late");
    harness.orch.take_lease_before_tool_writes();
    let prd_documents = || async {
        harness
            .orch
            .store
            .documents(ids::HTUI_FEAT_3)
            .await
            .expect("MemStore never fails a read")
            .into_iter()
            .filter(|head| head.kind == "prd")
            .count()
    };
    let before = prd_documents().await;

    let walked = start(&harness, ids::HTUI_FEAT_3).await;
    assert!(
        matches!(walked, Err(EngineError::LeaseLost { .. })),
        "{walked:?}"
    );
    let writes = harness.orch.tool_writes();
    assert!(
        matches!(writes.as_slice(), [Err(StoreError::Fenced { .. })]),
        "{writes:?}"
    );
    assert_eq!(prd_documents().await, before, "I-3: nothing written");
}

#[tokio::test(start_paused = true)]
async fn no_tool_document_still_fails_missing_output() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    feat_3_prd_ungated(&harness).await;
    for attempt in 1..=2 {
        harness
            .orch
            .script("prd", attempt, ScriptedStep::done_without_output());
    }
    let (_, rest) = started(&harness, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::Failed);
    assert_eq!(
        rest.failure,
        Some(RunFailure::MissingOutput),
        "OQ-9: no fallback"
    );
    assert_eq!(host.opened().len(), 2, "one lease per attempt");
}

#[tokio::test(start_paused = true)]
async fn a_judge_without_tool_documents_is_missing_document() {
    let host = Arc::new(FakeToolHost::default());
    let harness = hosted(&host);
    ana_2_fanned_and_judged(&harness).await;

    let (run, rest) = started(&harness, ids::HTUI_ANA_2).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    let judge = step_at(&harness.orch, run, 0, -1).await;
    assert_eq!(
        (judge.status, judge.gate_note.as_deref()),
        (StepStatus::Failed, Some("judge_missing_document: call 0"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_tool_host_error_fails_the_step_as_a_spawn_failure() {
    let host =
        Arc::new(FakeToolHost::default().failing(ToolHostError::Listener("no socket".to_owned())));
    let harness = hosted(&host);
    harness.free_feat_3().await;
    let refused = start(&harness, ids::HTUI_FEAT_3)
        .await
        .expect_err("the lease could not open");
    assert!(
        matches!(
            &refused,
            EngineError::Driver(DriverError::Spawn(why)) if why.contains("no socket")
        ),
        "{refused}"
    );
    assert!(
        harness.orch.spec_for(&key("prd", 0, 0)).is_none(),
        "no session started"
    );
    let summary = harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the walk created its run before the lease refused");
    let prd = step_at(&harness.orch, summary.id, 0, 0).await;
    assert_eq!(
        prd.status,
        StepStatus::Failed,
        "a spawn failure, not a park"
    );
    let row = harness.orch.run(summary.id).await;
    assert_eq!(row.status, RunStatus::Failed);
    assert!(
        row.failure
            .as_deref()
            .is_some_and(|failure| failure.starts_with("agent spawn failed: ")
                && failure.contains("no socket")),
        "{:?}",
        row.failure
    );
}

#[tokio::test(start_paused = true)]
async fn the_output_trailer_appears_only_with_a_tool_host() {
    let trailer = "<section name=\"output\">\nWrite your `prd` document by calling the \
                           `document_write` tool of the `htui` MCP server; text left only in \
                           your reply is not recorded.\n</section>";

    let host = Arc::new(FakeToolHost::default());
    let with = hosted(&host);
    with.free_feat_3().await;
    let (run, _) = started(&with, ids::HTUI_FEAT_3).await;
    let text = prompt_of(&with.orch, &step_at(&with.orch, run, 0, 0).await).await;
    assert!(text.ends_with(&format!("{trailer}\n")), "{text}");

    let without = Harness::new().await;
    without.free_feat_3().await;
    let (run, _) = started(&without, ids::HTUI_FEAT_3).await;
    let text = prompt_of(&without.orch, &step_at(&without.orch, run, 0, 0).await).await;
    assert!(!text.contains("name=\"output\""), "{text}");
    assert!(!text.contains("document_write"), "{text}");
}
