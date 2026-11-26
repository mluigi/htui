//! The servers a run froze at `StartRun` are the servers a step launches.

use std::sync::Arc;

use htui_agent::driver::{AgentDriver, AgentSession, DriverCaps, DriverFuture, SessionSpec};
use htui_agent::fake::FakeDriver;
use htui_core::fixtures::ids;
use htui_core::model::{
    Activation, AgentId, Attachment, BindingChange, BindingKey, EnvValue, McpServer, McpServerId,
    McpTransport, NewMcpServer, RunId, RunMode, RunStep, SnapshotCandidate,
};
use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
use htui_core::secret::{INFISICAL, SecretError};
use htui_core::store::{ReadStore as _, WriteStore as _};

use super::Harness;
use crate::command::{Command, CommandOutcome, EngineError, GateAnswer};
use crate::engine::SessionKey;
use crate::fake::{FakeOrchestrator, FakeToolHost};

const SCOPE: &str = r#"{"project_id":"p1","environment":"dev","path":"/"}"#;
/// A sentinel: long, and not pattern-shaped, so a refusal cannot stand in for a mask.
const VALUE: &str = "sentinel-docs-secret-value-4417";

fn key(phase: &str) -> SessionKey<'_> {
    SessionKey {
        phase,
        attempt: 1,
        fanout_index: 0,
        call: 0,
    }
}

/// A harness whose agent carries both transports, with htui's tool host.
fn capable() -> Harness {
    Harness {
        orch: FakeOrchestrator::demo()
            .with_tool_host(Arc::new(FakeToolHost::default()))
            .with_caps(DriverCaps {
                mcp_stdio: true,
                mcp_http: true,
                ..FakeDriver::full_caps()
            }),
    }
}

/// A harness whose agent carries neither (the fake's own default).
fn incapable() -> Harness {
    Harness {
        orch: FakeOrchestrator::demo().with_tool_host(Arc::new(FakeToolHost::default())),
    }
}

async fn attach(harness: &Harness, name: &str, env: Vec<(String, EnvValue)>) -> McpServer {
    let store = &harness.orch.store;
    let server = store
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
    store
        .set_skill_binding(
            BindingKey::project(server.id, ids::PROJECT_HTUI),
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
    server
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

async fn step_named(harness: &Harness, run: RunId, position: i32) -> RunStep {
    harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.position == position && step.fanout_index == 0)
        .expect("the walk created the step")
}

fn names_of(harness: &Harness, phase: &str) -> Vec<String> {
    harness
        .orch
        .spec_for(&key(phase))
        .unwrap_or_else(|| panic!("{phase} started"))
        .mcp
        .iter()
        .map(|server| server.name.clone())
        .collect()
}

/// Approves `prd`'s gate, so the walk starts `plan`.
async fn approve_prd(harness: &Harness, run: RunId) {
    let prd = step_named(harness, run, 0).await;
    Box::pin(harness.dispatch(Command::AnswerGate {
        run,
        step: prd.id,
        answer: GateAnswer::Approved,
    }))
    .await
    .expect("the gate answers");
}

#[tokio::test(start_paused = true)]
async fn a_run_launches_with_exactly_the_frozen_set() {
    let harness = capable();
    harness.free_feat_3().await;
    attach(&harness, "docs", Vec::new()).await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    assert_eq!(
        names_of(&harness, "prd"),
        ["htui", "docs"],
        "htui's own server, then the bound one"
    );
    let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
    assert_eq!(spec.mcp[1].command, "mcp-docs");

    // The record names the choice the launch made.
    let prd = step_named(&harness, run, 0).await;
    let record = prd.trim_record.expect("the prompt record");
    assert_eq!(record["v"], serde_json::json!(7));
    assert_eq!(record["mcp_choices"][0]["name"], serde_json::json!("docs"));
    assert_eq!(
        record["mcp_choices"][0]["outcome"],
        serde_json::json!("rendered")
    );
    assert_eq!(record["mcp_choices"][0]["active"], serde_json::json!(true));

    // A server attached after the run started reaches no later step of it.
    attach(&harness, "late", Vec::new()).await;
    approve_prd(&harness, run).await;
    assert_eq!(
        names_of(&harness, "plan"),
        ["htui", "docs"],
        "`late` is not in the frozen set"
    );
}

#[tokio::test(start_paused = true)]
async fn a_pre_m2_snapshot_launches_with_the_own_server_only() {
    let harness = capable();
    harness.free_feat_3().await;
    // Nothing bound at `StartRun`: the snapshot carries no toolbox, as a run made before
    // M2 does. A server bound afterwards is never resolved live.
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    let frozen = harness.orch.run(run).await.graph_snapshot;
    assert!(
        frozen
            .as_ref()
            .is_some_and(|frozen| frozen.get("toolbox").is_none()),
        "{frozen:?}"
    );
    attach(&harness, "late", Vec::new()).await;
    approve_prd(&harness, run).await;

    assert_eq!(names_of(&harness, "prd"), ["htui"]);
    assert_eq!(names_of(&harness, "plan"), ["htui"]);
    let record = step_named(&harness, run, 1)
        .await
        .trim_record
        .expect("the prompt record");
    assert!(record.get("mcp_choices").is_none(), "{record}");
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_cannot_use_servers_skips_them_and_the_run_starts() {
    let harness = incapable();
    harness.free_feat_3().await;
    attach(&harness, "docs", Vec::new()).await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;

    assert_eq!(names_of(&harness, "prd"), ["htui"]);
    let record = step_named(&harness, run, 0)
        .await
        .trim_record
        .expect("the prompt record");
    assert_eq!(
        record["mcp_choices"][0]["outcome"],
        serde_json::json!({"skipped": "agent_unsupported"})
    );
}

#[tokio::test(start_paused = true)]
async fn a_secret_value_reaches_the_launch_and_no_record() {
    let harness = capable();
    harness.free_feat_3().await;
    harness
        .orch
        .store
        .set_project_secret_columns(ids::PROJECT_HTUI, Some(INFISICAL), Some(SCOPE));
    harness
        .orch
        .set_secret_source(Arc::new(FakeSecretSource::new(Arc::new(
            FakeSecretProvider::resolving(&[("DOCS_TOKEN", VALUE)]),
        ))));
    attach(
        &harness,
        "docs",
        vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("DOCS_TOKEN".to_owned()),
        )],
    )
    .await;
    attach(
        &harness,
        "gap",
        vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("NOT_THERE".to_owned()),
        )],
    )
    .await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;

    let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
    let named: Vec<&str> = spec.mcp.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(
        named,
        ["htui", "docs"],
        "`gap` names a secret nobody supplies"
    );
    assert_eq!(
        spec.mcp[1].env.get("API_TOKEN").map(String::as_str),
        Some(VALUE),
        "the value is substituted for the launch"
    );
    assert!(
        !format!("{:?}", spec.mcp[1]).contains(VALUE),
        "Debug redacts it"
    );

    let row = harness.orch.run(run).await;
    assert!(
        !format!("{:?}", row.graph_snapshot).contains(VALUE),
        "the frozen set"
    );
    let prd = step_named(&harness, run, 0).await;
    let record = prd.trim_record.as_ref().expect("the prompt record");
    assert!(!record.to_string().contains(VALUE), "{record}");
    let choices = record["mcp_choices"].as_array().expect("two choices");
    assert_eq!(choices[1]["name"], serde_json::json!("gap"));
    assert_eq!(
        choices[1]["outcome"],
        serde_json::json!({"skipped": {"secret_missing": "NOT_THERE"}})
    );
    let events = harness
        .orch
        .store
        .step_events(prd.id)
        .await
        .expect("MemStore never fails a read")
        .unwrap_or_default();
    assert!(
        events
            .iter()
            .all(|event| !event.payload.to_string().contains(VALUE)),
        "the step log"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_secret_fetch_fails_the_step_and_launches_nothing() {
    let harness = capable();
    harness.free_feat_3().await;
    harness
        .orch
        .store
        .set_project_secret_columns(ids::PROJECT_HTUI, Some(INFISICAL), Some(SCOPE));
    harness
        .orch
        .set_secret_source(Arc::new(FakeSecretSource::new(Arc::new(
            FakeSecretProvider::failing(SecretError::BadCredentials),
        ))));
    attach(
        &harness,
        "docs",
        vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("DOCS_TOKEN".to_owned()),
        )],
    )
    .await;
    let walked = start(&harness).await;
    assert!(
        matches!(
            &walked,
            Err(EngineError::Secrets(SecretError::BadCredentials))
        ),
        "{walked:?}"
    );
    assert!(
        harness.orch.spec_for(&key("prd")).is_none(),
        "no session started, with no server half-resolved"
    );
    // The record pass reads the same fetch, so it records no choice it could not make.
    let steps = harness.orch.steps(the_run(&harness).await).await;
    assert!(
        steps.iter().all(|step| step
            .trim_record
            .as_ref()
            .is_none_or(|record| record.get("mcp_choices").is_none())),
        "a failed fetch is no `secret_missing`: {steps:?}"
    );
}

// -- MOD-127 M2 R2 -----------------------------------------------------------------------

/// A driver whose caps are `caps`, whatever the fake it wraps was built with.
#[derive(Debug)]
struct Capped {
    inner: Box<dyn AgentDriver>,
    caps: DriverCaps,
}

impl AgentDriver for Capped {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.caps
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> DriverFuture<'a, Box<dyn AgentSession>> {
        self.inner.start(spec, prompt)
    }
}

/// What the real registry says of the two seeded agents: `claude` is a CLI row that takes
/// both transports, `agy` an ACP row that takes stdio only.
fn caps_of(agent: AgentId) -> DriverCaps {
    let http = agent == ids::AGENT_CLAUDE;
    DriverCaps {
        mcp_stdio: true,
        mcp_http: http,
        ..FakeDriver::full_caps()
    }
}

async fn attach_http(harness: &Harness, name: &str) -> McpServer {
    let store = &harness.orch.store;
    let server = store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: name.to_owned(),
            description: String::new(),
            transport: McpTransport::Http,
            command: String::new(),
            args: Vec::new(),
            url: Some(format!("https://{name}.example.test/mcp")),
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the server is legal");
    store
        .set_skill_binding(
            BindingKey::project(server.id, ids::PROJECT_HTUI),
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
    server
}

/// Starts `item` on an engine whose selector spreads a group over its candidates and whose
/// drivers carry the caps of the agent they were built for.
async fn start_spread(harness: &Harness, item: htui_core::model::ItemId) {
    let orch = &harness.orch;
    let graphs = orch.graphs();
    let driver = |candidate: &SnapshotCandidate, key: &SessionKey<'_>| -> Box<dyn AgentDriver> {
        Box::new(Capped {
            inner: orch.driver_for_key(key),
            caps: caps_of(candidate.agent_id),
        })
    };
    let scrubber = crate::secrets::RunSecrets::new(orch.secret_source());
    let selector = super::IndexSelector::default();
    let engine = crate::engine::Engine::new(
        crate::engine::fake_parts_with(orch, &graphs, &driver, &scrubber, &selector)
            .await
            .expect("the harness has a box"),
    );
    let _ = Box::pin(engine.dispatch(Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }))
    .await;
}

/// Review M1: a group's one prompt is assembled for its first member, but each candidate's
/// record names what its own agent's launch did, in either member order.
#[tokio::test(start_paused = true)]
async fn a_fan_out_candidate_s_record_names_its_own_agent_s_choice() {
    for order in [
        [ids::AGENT_CLAUDE, ids::AGENT_AGY],
        [ids::AGENT_AGY, ids::AGENT_CLAUDE],
    ] {
        let harness = capable();
        harness.free_feat_3().await;
        harness
            .repoint(ids::HTUI_FEAT_3, |phase| {
                if phase.name == "prd" {
                    phase.fan_out = 2;
                }
            })
            .await;
        harness.orch.with_candidates(
            "prd",
            order.iter().map(|agent| (*agent, "default")).collect(),
        );
        attach_http(&harness, "docs").await;
        start_spread(&harness, ids::HTUI_FEAT_3).await;

        let run = the_run(&harness).await;
        let steps = harness.orch.steps(run).await;
        assert_eq!(steps.len(), 2, "both candidates ran ({order:?})");
        for step in &steps {
            let record = step.trim_record.as_ref().expect("the prompt record");
            let outcome = &record["mcp_choices"][0]["outcome"];
            let agent = step.agent_id.expect("a candidate names its agent");
            let expected = if agent == ids::AGENT_CLAUDE {
                serde_json::json!("rendered")
            } else {
                serde_json::json!({"skipped": "transport_unsupported"})
            };
            assert_eq!(
                outcome, &expected,
                "member {} on {agent:?} ({order:?})",
                step.fanout_index
            );
        }
        // And the launch agrees with the record.
        for step in &steps {
            let launched = harness
                .orch
                .spec_for(&SessionKey {
                    phase: "prd",
                    attempt: 1,
                    fanout_index: step.fanout_index,
                    call: 0,
                })
                .expect("the candidate started")
                .mcp
                .len();
            let agent = step.agent_id.expect("a candidate names its agent");
            assert_eq!(launched, 1 + usize::from(agent == ids::AGENT_CLAUDE));
        }
    }
}

/// Review L6: the frozen set holds the secret's name, and a provider that supplies a value
/// for that name leaves it out of the run's snapshot, however it is serialised.
#[tokio::test(start_paused = true)]
async fn the_frozen_set_names_the_secret_and_never_its_value() {
    let harness = capable();
    harness.free_feat_3().await;
    harness
        .orch
        .store
        .set_project_secret_columns(ids::PROJECT_HTUI, Some(INFISICAL), Some(SCOPE));
    harness
        .orch
        .set_secret_source(Arc::new(FakeSecretSource::new(Arc::new(
            FakeSecretProvider::resolving(&[("DOCS_TOKEN", VALUE)]),
        ))));
    attach(
        &harness,
        "docs",
        vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("DOCS_TOKEN".to_owned()),
        )],
    )
    .await;
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    let frozen = harness.orch.run(run).await.graph_snapshot;
    let json = serde_json::to_string(&frozen).expect("encodes");
    assert!(json.contains(r#"{"secret":"DOCS_TOKEN"}"#), "{json}");
    // The launch did resolve it, so the value was in reach of the freeze's writer.
    let spec = harness.orch.spec_for(&key("prd")).expect("prd started");
    assert_eq!(
        spec.mcp[1].env.get("API_TOKEN").map(String::as_str),
        Some(VALUE)
    );
    for text in [json, format!("{frozen:?}")] {
        assert!(!text.contains(VALUE), "{text}");
    }
}

/// Review L2: planning the record builds no driver a session needs: a banner scripted for
/// the step is still the one its session reports, with servers bound.
#[tokio::test(start_paused = true)]
async fn a_scripted_banner_survives_the_record_pass() {
    let harness = capable();
    harness.free_feat_3().await;
    attach(&harness, "docs", Vec::new()).await;
    harness
        .orch
        .rename_banner("prd", 1, None, "banner-sentinel-7731");
    start(&harness).await.expect("the walk parks at prd's gate");
    let run = the_run(&harness).await;
    let prd = step_named(&harness, run, 0).await;
    let events = harness
        .orch
        .store
        .step_events(prd.id)
        .await
        .expect("MemStore never fails a read")
        .unwrap_or_default();
    assert!(
        events
            .iter()
            .any(|event| event.payload.to_string().contains("banner-sentinel-7731")),
        "the session reported its scripted banner: {events:?}"
    );
}

/// Review L6: a judge launches the judged phase's servers by its own agent, and its row
/// names them.
#[tokio::test(start_paused = true)]
async fn a_judge_launches_and_records_the_judged_phases_servers() {
    let harness = capable();
    harness
        .repoint(ids::HTUI_ANA_2, |phase| {
            if phase.name == "research" {
                phase.fan_out = 2;
            }
            phase.gate = htui_core::model::Gate::Never;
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
        harness.orch.script_candidate(
            "research",
            1,
            index,
            0,
            crate::fake::ScriptedStep::done_without_output(),
        );
        harness.orch.writes_through_tools(
            &SessionKey {
                phase: "research",
                attempt: 1,
                fanout_index: index,
                call: 0,
            },
            &format!("research by candidate {index}"),
        );
    }
    attach(&harness, "docs", Vec::new()).await;
    let _ = start_item(&harness, ids::HTUI_ANA_2).await;

    let run = harness
        .orch
        .store
        .runs(ids::HTUI_ANA_2)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .find(|run| run.id != ids::RUN_2)
        .expect("the walk created a run")
        .id;
    let judge = harness
        .orch
        .steps(run)
        .await
        .into_iter()
        .find(|step| step.fanout_index == -1)
        .expect("the group was judged");
    let record = judge.trim_record.expect("the judge's prompt record");
    assert_eq!(record["mcp_choices"][0]["name"], serde_json::json!("docs"));
    assert_eq!(
        record["mcp_choices"][0]["outcome"],
        serde_json::json!("rendered")
    );
    let spec = harness
        .orch
        .spec_for(&SessionKey {
            phase: "research:judge",
            attempt: 1,
            fanout_index: -1,
            call: 0,
        })
        .expect("the judge's first call started");
    let named: Vec<&str> = spec.mcp.iter().map(|server| server.name.as_str()).collect();
    assert_eq!(named, ["htui", "docs"], "the judged phase's picks");
}

async fn start_item(
    harness: &Harness,
    item: htui_core::model::ItemId,
) -> Result<CommandOutcome, EngineError> {
    Box::pin(harness.dispatch(Command::StartRun {
        item,
        mode: RunMode::Manual,
        repo_scope: None,
        workspace: None,
        on: None,
    }))
    .await
}
