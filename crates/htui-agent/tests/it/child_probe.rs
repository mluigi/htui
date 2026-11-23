//! The probe inside a container (MOD-44 M1 P13): [`probe_here`], the half `htui child-probe` runs.
//!
//! Every case runs against a throwaway `bin` handed to the probe as its only `PATH`, through an
//! injected [`ProbeEnv`] (`home: None`), with [`FixedHardware`] and a tier 2 that answers without a
//! process: nothing here spawns a real host tool or agent.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{TimeDelta, TimeZone, Utc};
use htui_agent::acp::Handshake;
use htui_agent::box_probe::child::{
    CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeInput, ChildProbeReport, probe_here,
};
use htui_agent::box_probe::hardware::{FixedHardware, Hardware};
use htui_agent::box_probe::probe_box;
use htui_agent::box_probe::spec::{effective, seed};
use htui_agent::driver::DriverFuture;
use htui_agent::error::DriverError;
use htui_agent::launch::{AcpSettings, ResolvedLaunch};
use htui_agent::probe::{ProbeEnv, Tier2};
use htui_core::model::{Agent, AgentBox, AgentId, Billing, BoxId, OsFamily, Transport};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

const VERSION: &str = "9.8.7";

/// A box made of directories under `tmp`: `cwd`, and `bin` as the whole `PATH`.
fn env(tmp: &Path) -> ProbeEnv {
    for dir in ["cwd", "bin"] {
        std::fs::create_dir_all(tmp.join(dir)).expect("fixture directory");
    }
    let mut vars = BTreeMap::new();
    vars.insert(
        "PATH".to_owned(),
        tmp.join("bin").to_string_lossy().into_owned(),
    );
    ProbeEnv {
        cwd: tmp.join("cwd"),
        platform: "linux-x86_64".to_owned(),
        home: None,
        vars,
        versions: true,
        version_timeout: Duration::from_secs(5),
    }
}

/// An executable `sh` script named `name` in `tmp/bin`.
fn script(tmp: &Path, name: &str, body: &str) -> PathBuf {
    let path = tmp.join("bin").join(name);
    crate::write_executable::write_executable(&path, format!("#!/bin/sh\n{body}\n"));
    path
}

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 19, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

fn hardware() -> FixedHardware {
    FixedHardware(Hardware {
        os_version: "Container Linux 1".to_owned(),
        cpu: "a fixture CPU".to_owned(),
        ram_mb: Some(2048),
        ..Hardware::default()
    })
}

fn input(box_id: BoxId, agents: Vec<Agent>, existing: Vec<AgentBox>) -> ChildProbeInput {
    ChildProbeInput {
        protocol: CHILD_PROBE_PROTOCOL,
        box_id,
        spec_overlay: None,
        agents,
        existing,
        now: now(),
    }
}

/// A registry row with `launch` and nothing else of note.
fn row(name: &str, transport: Transport, launch: Value) -> Agent {
    Agent {
        id: AgentId::new(),
        name: name.to_owned(),
        transport,
        launch,
        models: Vec::new(),
        default_model: None,
        billing: Billing::Subscription,
        enabled: true,
        settings: json!({}),
        created_at: now(),
        updated_at: now(),
    }
}

/// A row whose only tool is on no `PATH` anywhere: the probe resolves nothing for it.
fn unresolvable(name: &str) -> Agent {
    row(
        name,
        Transport::Acp,
        json!({
            "command": "${first}",
            "args": [],
            "env": {},
            "discovery": {
                "tools": { "first": { "kind": "path", "names": ["htui-no-such-binary-44"] } },
                "handshake": false,
            },
        }),
    )
}

/// A hand-written row for `agent` on `box_id` that resolved nothing.
fn manual_row(agent: &Agent, box_id: BoxId) -> AgentBox {
    let old = now() - TimeDelta::days(3);
    AgentBox {
        agent_id: agent.id,
        box_id,
        enabled: true,
        version: Some("hand-written".to_owned()),
        path: Some("/opt/somewhere".to_owned()),
        probed_at: Some(old),
        quota: None,
        quota_at: None,
        updated_at: old,
        probe: Some(json!({
            "transport": "acp",
            "resolved": null,
            "tools": {},
            "handshake": null,
            "status": "ready",
            "stderr_tail": null,
            "source": "manual",
        })),
    }
}

/// A tier 2 that never spawns: it answers a transport fault and counts its calls.
#[derive(Default)]
struct CountingTier2(AtomicUsize);

impl Tier2 for CountingTier2 {
    fn handshake<'a>(
        &'a self,
        _launch: &'a ResolvedLaunch,
        _settings: &'a AcpSettings,
        _env: &'a ProbeEnv,
    ) -> DriverFuture<'a, Handshake> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(DriverError::Transport("canned handshake fault".to_owned()))
        })
    }
}

async fn probe(input: &ChildProbeInput, env: &ProbeEnv) -> ChildProbeReport {
    probe_here(input, env, &hardware(), &CountingTier2::default(), VERSION)
        .await
        .expect("protocol 1 is answered")
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_report_echoes_the_box_and_names_this_build() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let env = env(tmp.path());
    let box_id = BoxId::new();

    let report = probe(&input(box_id, Vec::new(), Vec::new()), &env).await;

    assert_eq!(report.protocol, CHILD_PROBE_PROTOCOL);
    assert_eq!(CHILD_PROBE_PROTOCOL, 1);
    assert_eq!(report.probe.box_id, box_id, "the child box id is echoed");
    assert_eq!(
        report.probe.probed_at,
        now(),
        "stamped with the input's `now`"
    );
    assert_eq!(report.htui_version, VERSION);
    assert_eq!(report.probe.htui_version, VERSION);
    assert_eq!(report.arch, std::env::consts::ARCH);
    #[cfg(target_os = "linux")]
    assert_eq!(report.os_family, OsFamily::Linux);
    #[cfg(target_os = "macos")]
    assert_eq!(report.os_family, OsFamily::Macos);
    assert_eq!(report.probe.os_version, "Container Linux 1");
    assert_eq!(report.probe.ram_mb, Some(2048));
    assert_eq!(report.spec_error, None);
    assert!(report.agents.is_empty());
}

#[tokio::test]
async fn tools_and_tags_follow_the_spec_as_a_probe_on_this_box_would() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let env = env(tmp.path());
    script(tmp.path(), "htui-fixture-tool", "echo 4.2");
    let overlay = json!({
        "tools": {
            "htui-fixture-tool": {
                "kind": "path",
                "names": ["htui-fixture-tool"],
                "version": { "args": [], "pattern": "^(\\d+\\.\\d+)$" },
            },
        },
        "tags": [{ "tag": "fixture-tag", "any_tool": ["htui-fixture-tool"] }],
    });
    let box_id = BoxId::new();
    let mut with = input(box_id, Vec::new(), Vec::new());
    with.spec_overlay = Some(overlay.clone());

    let report = probe(&with, &env).await;

    assert!(
        report
            .probe
            .tools
            .iter()
            .any(|tool| tool.name == "htui-fixture-tool" && tool.version == "4.2"),
        "{:?}",
        report.probe.tools
    );
    assert!(
        report.probe.probed_tags.contains(&"fixture-tag".to_owned()),
        "{:?}",
        report.probe.probed_tags
    );

    // The same spec and box, probed the way this box probes itself, give the same `BoxProbe`.
    let spec = effective(seed(), Some(&overlay));
    let here = probe_box(box_id, &env, &hardware(), &spec, VERSION, now()).await;
    assert_eq!(report.probe, here);
}

#[tokio::test]
async fn an_overlay_changes_the_digest_as_it_does_on_this_box() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let env = env(tmp.path());
    let plain = probe(&input(BoxId::new(), Vec::new(), Vec::new()), &env).await;
    assert_eq!(plain.probe.spec_digest, effective(seed(), None).digest);

    let overlay = json!({ "tags": [{ "tag": "fixture-tag", "any_tool": ["cmake"] }] });
    let mut with = input(BoxId::new(), Vec::new(), Vec::new());
    with.spec_overlay = Some(overlay.clone());
    let merged = probe(&with, &env).await;
    assert_ne!(merged.probe.spec_digest, plain.probe.spec_digest);
    assert_eq!(
        merged.probe.spec_digest,
        effective(seed(), Some(&overlay)).digest
    );
    assert_eq!(merged.spec_error, None);

    // A refused overlay probes the seed and says so, as on this box.
    let mut refused = input(BoxId::new(), Vec::new(), Vec::new());
    refused.spec_overlay = Some(json!({ "tools": [] }));
    let report = probe(&refused, &env).await;
    assert_eq!(report.probe.spec_digest, plain.probe.spec_digest);
    assert_eq!(
        report.spec_error,
        effective(seed(), refused.spec_overlay.as_ref()).error
    );
    assert!(report.spec_error.is_some());
}

#[tokio::test]
async fn each_agent_yields_a_row_on_the_child_box_or_a_kept_manual_row() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let env = env(tmp.path());
    let tool = script(tmp.path(), "htui-fixture-agent", "exit 0");
    let box_id = BoxId::new();

    let plain = row(
        "plain-fixture",
        Transport::Cli,
        json!({ "command": tool.to_string_lossy(), "args": [], "env": {} }),
    );
    let shaking = row(
        "shaking-fixture",
        Transport::Acp,
        json!({
            "command": tool.to_string_lossy(),
            "args": [],
            "env": {},
            "discovery": { "tools": {}, "handshake": true },
        }),
    );
    let missing = unresolvable("missing-fixture");
    let kept = unresolvable("kept-fixture");
    let mut off = unresolvable("off-fixture");
    off.enabled = false;
    let existing = vec![manual_row(&kept, box_id)];
    let agents = vec![
        plain.clone(),
        shaking.clone(),
        missing.clone(),
        kept.clone(),
        off,
    ];
    let tier2 = CountingTier2::default();

    let report = probe_here(
        &input(box_id, agents, existing),
        &env,
        &hardware(),
        &tier2,
        VERSION,
    )
    .await
    .expect("protocol 1 is answered");

    assert_eq!(
        report.agents.len(),
        4,
        "one outcome per enabled agent, in order: {:?}",
        report.agents
    );
    let status = |outcome: &ChildAgentOutcome, agent: &Agent| -> Value {
        match outcome {
            ChildAgentOutcome::Row(row) => {
                assert_eq!(row.agent_id, agent.id);
                assert_eq!(row.box_id, box_id, "the row is the child box's");
                assert_eq!(row.probed_at, Some(now()));
                row.probe.as_ref().expect("a probed row")["status"].clone()
            }
            ChildAgentOutcome::Kept { .. } => panic!("expected a row for {}", agent.name),
        }
    };
    assert_eq!(status(&report.agents[0], &plain), json!("ready"));
    assert_eq!(
        status(&report.agents[1], &shaking),
        json!("failed"),
        "the handshake went through the tier 2 it was handed"
    );
    assert_eq!(tier2.0.load(Ordering::SeqCst), 1);
    assert_eq!(status(&report.agents[2], &missing), json!("missing"));
    match &report.agents[3] {
        ChildAgentOutcome::Kept { agent, reason } => {
            assert_eq!(*agent, kept.id);
            assert!(reason.contains("manual"), "{reason}");
        }
        ChildAgentOutcome::Row(row) => panic!("a manual row was overwritten: {row:?}"),
    }
}

#[tokio::test]
async fn another_protocol_is_refused() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let env = env(tmp.path());
    let mut wrong = input(BoxId::new(), Vec::new(), Vec::new());
    wrong.protocol = 2;

    let error = probe_here(
        &wrong,
        &env,
        &hardware(),
        &CountingTier2::default(),
        VERSION,
    )
    .await
    .expect_err("protocol 2 is not this build's");
    assert!(error.contains('2'), "{error}");
    assert!(error.contains('1'), "names the protocol it speaks: {error}");
}

#[tokio::test]
async fn input_and_report_round_trip_through_json() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let env = env(tmp.path());
    let box_id = BoxId::new();
    let kept = unresolvable("kept-fixture");
    let tool = script(tmp.path(), "htui-fixture-agent", "exit 0");
    let plain = row(
        "plain-fixture",
        Transport::Cli,
        json!({ "command": tool.to_string_lossy(), "args": [], "env": {} }),
    );
    let mut sent = input(
        box_id,
        vec![plain, kept.clone()],
        vec![manual_row(&kept, box_id)],
    );
    sent.spec_overlay = Some(json!({ "tags": [{ "tag": "fixture-tag", "any_tool": ["cmake"] }] }));

    let text = serde_json::to_string(&sent).expect("the input serialises");
    let back: ChildProbeInput = serde_json::from_str(&text).expect("the input parses back");
    assert_eq!(back, sent);

    let report = probe(&back, &env).await;
    assert!(
        report
            .agents
            .iter()
            .any(|outcome| matches!(outcome, ChildAgentOutcome::Row(_)))
    );
    assert!(
        report
            .agents
            .iter()
            .any(|outcome| matches!(outcome, ChildAgentOutcome::Kept { .. }))
    );
    let text = serde_json::to_string(&report).expect("the report serialises");
    assert!(!text.contains('\n'), "one line");
    let back: ChildProbeReport = serde_json::from_str(&text).expect("the report parses back");
    assert_eq!(back, report);
}
