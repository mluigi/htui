//! A run's frozen commands and env presets reach its phase prompts and its agents.

use std::sync::Arc;

use htui_core::fixtures::ids;
use htui_core::model::{
    Activation, Attachment, BindingChange, BindingKey, BindingRef, CommandId, EnvPresetId,
    EnvValue, McpServerId, McpTransport, NewCommand, NewEnvPreset, NewMcpServer, RunId, RunMode,
    RunStep, SnapshotCandidate,
};
use htui_core::store::{ReadStore as _, WriteStore as _};

use super::{Harness, snapshot_of};
use crate::command::{Command, CommandOutcome, EngineError, GateAnswer};
use crate::engine::SessionKey;
use crate::fake::{FakeOrchestrator, FakeToolHost};
use crate::graph::GraphSource as _;

fn key(phase: &str) -> SessionKey<'_> {
    SessionKey {
        phase,
        attempt: 1,
        fanout_index: 0,
        call: 0,
    }
}

fn harness() -> Harness {
    Harness {
        orch: FakeOrchestrator::demo().with_tool_host(Arc::new(FakeToolHost::default())),
    }
}

async fn bind(harness: &Harness, target: impl Into<BindingRef>) {
    harness
        .orch
        .store
        .set_skill_binding(
            BindingKey::project(target, ids::PROJECT_HTUI),
            None,
            BindingChange::Attach(Attachment {
                pinned_version: None,
                position: 0,
                activation: Activation::Always,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("the attach is legal");
}

async fn attach_preset(harness: &Harness, name: &str, entries: Vec<(&str, EnvValue)>) {
    let preset = harness
        .orch
        .store
        .create_env_preset(NewEnvPreset {
            id: EnvPresetId::new(),
            name: name.to_owned(),
            description: String::new(),
            entries: entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
            created_by: ids::USER,
        })
        .await
        .expect("the preset is legal");
    bind(harness, preset.id).await;
}

async fn attach_command(harness: &Harness, name: &str, body: &str) {
    let command = harness
        .orch
        .store
        .create_command(NewCommand {
            id: CommandId::new(),
            name: name.to_owned(),
            description: String::new(),
            body: body.to_owned(),
            created_by: ids::USER,
        })
        .await
        .expect("the command is legal");
    bind(harness, command.id).await;
}

async fn attach_server(harness: &Harness, name: &str, env: Vec<(String, EnvValue)>) {
    let server = harness
        .orch
        .store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: name.to_owned(),
            description: String::new(),
            transport: McpTransport::Stdio,
            command: format!("mcp-{name}"),
            args: Vec::new(),
            url: None,
            headers: Vec::new(),
            env,
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the server is legal");
    bind(harness, server.id).await;
}

fn literal(text: &str) -> EnvValue {
    EnvValue::Literal(text.to_owned())
}

async fn start(harness: &Harness) -> Result<CommandOutcome, EngineError> {
    Box::pin(harness.dispatch(Command::StartRun {
        item: ids::HTUI_FEAT_3,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }))
    .await
}

async fn the_run(harness: &Harness) -> RunId {
    harness
        .orch
        .store
        .runs(ids::HTUI_FEAT_3)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the walk created a run")
        .id
}

async fn step_at(harness: &Harness, run: RunId, position: i32) -> RunStep {
    harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.position == position && step.fanout_index == 0)
        .expect("the walk created the step")
}

async fn approve_prd(harness: &Harness, run: RunId) {
    let prd = step_at(harness, run, 0).await;
    Box::pin(harness.dispatch(Command::AnswerGate {
        run,
        step: prd.id,
        answer: GateAnswer::Approved,
    }))
    .await
    .expect("the gate answers");
}

fn env_of(harness: &Harness, phase: &str) -> std::collections::BTreeMap<String, String> {
    harness
        .orch
        .spec_for(&key(phase))
        .unwrap_or_else(|| panic!("{phase} started"))
        .env
}

#[tokio::test(start_paused = true)]
async fn a_run_launches_with_the_frozen_presets_in_its_env() {
    let harness = harness();
    harness.free_feat_3().await;
    attach_preset(
        &harness,
        "build",
        vec![
            ("BUILD_MODE", literal("release")),
            ("BUILD_JOBS", literal("4")),
        ],
    )
    .await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;

    let env = env_of(&harness, "prd");
    assert_eq!(env.get("BUILD_MODE").map(String::as_str), Some("release"));
    assert_eq!(env.get("BUILD_JOBS").map(String::as_str), Some("4"));

    let record = step_at(&harness, run, 0)
        .await
        .trim_record
        .expect("the prompt record");
    let choice = &record["env_choices"][0];
    assert_eq!(choice["name"], serde_json::json!("build"));
    assert_eq!(choice["outcome"], serde_json::json!("applied"));
    assert_eq!(choice["keys"][0]["key"], serde_json::json!("BUILD_MODE"));
    assert_eq!(choice["keys"][0]["from"], serde_json::json!("literal"));
    assert!(
        !record.to_string().contains("release"),
        "no value: {record}"
    );

    // A preset attached after the run started reaches no later step of it.
    attach_preset(&harness, "late", vec![("LATE_FLAG", literal("on"))]).await;
    approve_prd(&harness, run).await;
    let plan = env_of(&harness, "plan");
    assert_eq!(plan.get("BUILD_MODE").map(String::as_str), Some("release"));
    assert!(!plan.contains_key("LATE_FLAG"), "{plan:?}");
}

#[tokio::test(start_paused = true)]
async fn a_run_renders_its_frozen_commands() {
    let harness = harness();
    harness.free_feat_3().await;
    attach_command(&harness, "review", "Read the diff twice before you answer.").await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    let prd = step_at(&harness, run, 0).await;
    let record = prd.trim_record.as_ref().expect("the prompt record");
    assert_eq!(
        record["command_choices"][0]["name"],
        serde_json::json!("review")
    );
    assert_eq!(
        record["command_choices"][0]["outcome"],
        serde_json::json!("rendered"),
        "{record}"
    );

    // The step's prompt, assembled again, carries the body as the record says.
    let snapshot = snapshot_of(&harness, run).await;
    let row = harness.orch.run(run).await;
    harness_engine!(harness.orch, engine);
    let prompt = engine
        .assemble_prompt(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            None,
            false,
            None,
        )
        .await
        .expect("no store fault")
        .expect("the `prd` prompt assembles");
    assert!(
        prompt.text.contains(
            "<command name=\"review\">\nRead the diff twice before you answer.\n</command>"
        ),
        "{}",
        prompt.text
    );

    // A handoff of the same step opens with no command (D9: phase role only).
    let handoff = engine
        .handoff_opening(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            &[],
            &[],
            &[],
            None,
        )
        .await
        .expect("the handoff assembles")
        .0;
    assert!(!handoff.contains("<command"), "{handoff}");
}

#[tokio::test(start_paused = true)]
async fn a_handoff_prompt_carries_no_commands() {
    let harness = harness();
    harness.free_feat_3().await;
    attach_command(&harness, "review", "Read the diff twice.").await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    let prd = step_at(&harness, run, 0).await;
    let snapshot = snapshot_of(&harness, run).await;
    let row = harness.orch.run(run).await;
    harness_engine!(harness.orch, engine);
    let spec = engine
        .phase_spec(
            &row,
            &snapshot,
            &prd,
            &snapshot.phases[0],
            ids::HTUI_FEAT_3,
            false,
            false,
        )
        .await
        .expect("the spec is built")
        .expect("not strict");
    assert!(
        spec.commands.is_empty(),
        "`phase_spec` is the handoff's builder too: {:?}",
        spec.commands
    );
    let template = harness
        .orch
        .graphs()
        .prompt_template(ids::PROJECT_HTUI, "handoff", None)
        .await
        .expect("the fake graph source never fails")
        .expect("the demo project has a `handoff` template");
    let spec = crate::promote::handoff_spec(
        htui_core::prompt::PromptSpec {
            commands: crate::tools::frozen_commands(
                snapshot.toolbox.as_ref(),
                &snapshot.phases[0].commands,
            ),
            ..spec
        },
        &template,
        &[],
        &[],
        None,
        "why".to_owned(),
    );
    assert!(spec.commands.is_empty(), "{:?}", spec.commands);
}

/// MOD-127 M3 D10, R1: a judge's record names its judged phase's commands as it names
/// the phase's servers and presets. Its template cannot place `{{commands}}`, so each is
/// `not_placed` and the judge's prompt is, byte for byte, the one without them.
#[tokio::test(start_paused = true)]
async fn a_judge_records_the_phases_commands_not_placed() {
    use htui_core::prompt::trim::{CommandOutcome, SkipReason};

    let harness = harness();
    harness.free_feat_3().await;
    attach_command(&harness, "review", "Read the diff twice.").await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    let prd = step_at(&harness, run, 0).await;
    let snapshot = snapshot_of(&harness, run).await;
    let row = harness.orch.run(run).await;
    let phase = &snapshot.phases[0];
    assert_eq!(phase.commands.len(), 1, "prd froze the bound command");
    let bare = htui_core::model::SnapshotPhase {
        commands: Vec::new(),
        ..phase.clone()
    };
    harness_engine!(harness.orch, engine);
    let with = engine
        .judge_prompts(&row, &snapshot, phase, 1, &[&prd])
        .await
        .expect("the judge's inputs are read")
        .expect("the judge assembles");
    let without = engine
        .judge_prompts(&row, &snapshot, &bare, 1, &[&prd])
        .await
        .expect("the judge's inputs are read")
        .expect("the judge assembles");
    for (with, without) in [
        (&with.forward, &without.forward),
        (&with.reversed, &without.reversed),
    ] {
        assert_eq!(with.text, without.text, "the command changes no byte");
        let choices: Vec<(&str, &CommandOutcome)> = with
            .trim
            .command_choices
            .iter()
            .map(|choice| (choice.name.as_str(), &choice.outcome))
            .collect();
        assert_eq!(
            choices,
            [("review", &CommandOutcome::Skipped(SkipReason::NotPlaced))]
        );
        assert!(without.trim.command_choices.is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn an_m2_snapshot_launches_with_no_preset() {
    let harness = harness();
    harness.free_feat_3().await;
    // Only a server is bound at `StartRun`, so the toolbox is what M2 wrote: no
    // `commands`, no `env_presets`. A preset bound afterwards is never resolved live.
    attach_server(&harness, "docs", Vec::new()).await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    let frozen = harness
        .orch
        .run(run)
        .await
        .graph_snapshot
        .expect("a snapshot");
    assert!(frozen["toolbox"]["servers"].is_array(), "{frozen}");
    assert!(frozen["toolbox"].get("env_presets").is_none(), "{frozen}");
    assert!(frozen["toolbox"].get("commands").is_none(), "{frozen}");
    attach_preset(&harness, "late", vec![("LATE_FLAG", literal("on"))]).await;
    attach_command(&harness, "late-command", "Too late.").await;
    approve_prd(&harness, run).await;

    assert!(!env_of(&harness, "plan").contains_key("LATE_FLAG"));
    let record = step_at(&harness, run, 1)
        .await
        .trim_record
        .expect("the prompt record");
    assert!(record.get("env_choices").is_none(), "{record}");
    assert!(record.get("command_choices").is_none(), "{record}");
}

#[tokio::test(start_paused = true)]
async fn a_preset_key_never_satisfies_an_mcp_servers_secret() {
    let harness = Harness {
        orch: FakeOrchestrator::demo()
            .with_tool_host(Arc::new(FakeToolHost::default()))
            .with_caps(htui_agent::driver::DriverCaps {
                mcp_stdio: true,
                mcp_http: true,
                ..htui_agent::fake::FakeDriver::full_caps()
            }),
    };
    harness.free_feat_3().await;
    attach_preset(
        &harness,
        "hosts",
        vec![("DOCS_HOST", literal("docs.internal"))],
    )
    .await;
    attach_server(
        &harness,
        "docs",
        vec![("HOST".to_owned(), EnvValue::Secret("DOCS_HOST".to_owned()))],
    )
    .await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;

    let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
    let named: Vec<&str> = spec.mcp.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(named, ["htui"], "the preset's key is no project secret");
    assert_eq!(
        spec.env.get("DOCS_HOST").map(String::as_str),
        Some("docs.internal"),
        "the preset still reaches the agent"
    );
    let record = step_at(&harness, run, 0)
        .await
        .trim_record
        .expect("the prompt record");
    assert_eq!(
        record["mcp_choices"][0]["outcome"],
        serde_json::json!({"skipped": {"secret_missing": "DOCS_HOST"}})
    );
    assert_eq!(
        record["env_choices"][0]["outcome"],
        serde_json::json!("applied")
    );
}

#[tokio::test(start_paused = true)]
async fn a_missing_secret_skips_the_preset_and_the_run_starts() {
    let harness = harness();
    harness.free_feat_3().await;
    attach_preset(
        &harness,
        "team",
        vec![
            ("TEAM_MODE", literal("on")),
            ("TEAM_KEY", EnvValue::Secret("NOT_THERE".to_owned())),
        ],
    )
    .await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    assert!(!env_of(&harness, "prd").contains_key("TEAM_MODE"));
    let record = step_at(&harness, run, 0)
        .await
        .trim_record
        .expect("the prompt record");
    assert_eq!(
        record["env_choices"][0]["outcome"],
        serde_json::json!({"skipped": {"secret_missing": "NOT_THERE"}})
    );
}
