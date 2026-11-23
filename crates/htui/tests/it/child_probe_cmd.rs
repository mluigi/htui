//! `htui child-probe` end to end (MOD-44 M1 P13): the real binary, started as the probe container
//! starts it, with one JSON input on stdin and nothing in its environment but `PATH` and `HOME`.
//!
//! `PATH` is a throwaway directory, so the probe finds no host tool and spawns nothing of this
//! box's. `HOME` is a throwaway directory too, so the test can see that nothing was written there.
#![cfg(unix)]

use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;

use chrono::Utc;
use htui_agent::box_probe::child::{
    CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeInput, ChildProbeReport,
};
use htui_core::model::{Agent, AgentId, Billing, BoxId, OsFamily, Transport};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const HTUI: &str = env!("CARGO_BIN_EXE_htui");
const BUDGET: Duration = Duration::from_secs(60);

/// `htui child-probe` in `dir`, fed `stdin`, to its end.
async fn child_probe(dir: &Path, stdin: &[u8]) -> Output {
    for sub in ["bin", "home", "cwd"] {
        std::fs::create_dir_all(dir.join(sub)).expect("fixture directory");
    }
    let mut child = Command::new(HTUI)
        .arg("child-probe")
        .env_clear()
        .env("PATH", dir.join("bin"))
        .env("HOME", dir.join("home"))
        .current_dir(dir.join("cwd"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("htui child-probe spawns");
    let mut pipe = child.stdin.take().expect("a piped stdin");
    pipe.write_all(stdin).await.expect("the input is written");
    drop(pipe);
    tokio::time::timeout(BUDGET, child.wait_with_output())
        .await
        .expect("htui child-probe ends within the budget")
        .expect("htui child-probe is waited on")
}

fn input(protocol: u32, agents: Vec<Agent>) -> ChildProbeInput {
    ChildProbeInput {
        protocol,
        box_id: BoxId::new(),
        spec_overlay: None,
        agents,
        existing: Vec::new(),
        now: Utc::now(),
    }
}

/// A `cli` registry row over a literal command: resolution is the whole probe, nothing spawns.
fn cli_row(command: &Path) -> Agent {
    Agent {
        id: AgentId::new(),
        name: "cli-fixture".to_owned(),
        transport: Transport::Cli,
        launch: json!({ "command": command.to_string_lossy(), "args": [], "env": {} }),
        models: Vec::new(),
        default_model: None,
        billing: Billing::Subscription,
        enabled: true,
        settings: json!({}),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn files_under(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).expect("readable") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else {
            found.push(path.to_string_lossy().into_owned());
        }
    }
    found
}

#[tokio::test]
async fn an_input_on_stdin_gives_exactly_one_report_on_stdout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let tool = tmp.path().join("bin/htui-fixture-agent");
    crate::write_executable::write_executable(&tool, "#!/bin/sh\nexit 0\n");
    let sent = input(CHILD_PROBE_PROTOCOL, vec![cli_row(&tool)]);
    let text = serde_json::to_vec(&sent).expect("the input serialises");

    let out = child_probe(tmp.path(), &text).await;

    let stdout = String::from_utf8(out.stdout).expect("UTF-8 stdout");
    assert!(
        out.status.success(),
        "{}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one line: {stdout:?}");
    let report: ChildProbeReport = serde_json::from_str(lines[0]).expect("one JSON report");
    assert_eq!(report.protocol, CHILD_PROBE_PROTOCOL);
    #[cfg(target_os = "linux")]
    assert_eq!(report.os_family, OsFamily::Linux);
    #[cfg(target_os = "macos")]
    assert_eq!(report.os_family, OsFamily::Macos);
    assert_eq!(report.arch, std::env::consts::ARCH);
    assert_eq!(report.htui_version, htui_store::HTUI_VERSION);
    assert_eq!(report.probe.htui_version, htui_store::HTUI_VERSION);
    assert_eq!(report.probe.box_id, sent.box_id);
    assert_eq!(report.agents.len(), 1);
    match &report.agents[0] {
        ChildAgentOutcome::Row(row) => {
            assert_eq!(row.box_id, sent.box_id);
            assert_eq!(row.agent_id, sent.agents[0].id);
        }
        ChildAgentOutcome::Kept { .. } => panic!("a probed row: {:?}", report.agents),
    }
    assert!(
        files_under(&tmp.path().join("home")).is_empty(),
        "nothing is written under HOME"
    );
    assert!(
        files_under(&tmp.path().join("cwd")).is_empty(),
        "nothing is written in the working directory"
    );
}

#[tokio::test]
async fn bad_json_exits_2_with_an_empty_stdout() {
    let tmp = tempfile::tempdir().expect("tempdir");

    let out = child_probe(tmp.path(), b"{ this is not json").await;

    assert_eq!(out.status.code(), Some(2), "{}", out.status);
    assert!(
        out.stdout.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("htui: "), "{stderr}");
}

#[tokio::test]
async fn another_protocol_exits_2_with_an_empty_stdout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let text = serde_json::to_vec(&input(CHILD_PROBE_PROTOCOL + 1, Vec::new()))
        .expect("the input serialises");

    let out = child_probe(tmp.path(), &text).await;

    assert_eq!(out.status.code(), Some(2), "{}", out.status);
    assert!(
        out.stdout.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("protocol"), "{stderr}");
}

#[tokio::test]
async fn the_verb_is_absent_from_help() {
    let out = Command::new(HTUI)
        .arg("--help")
        .output()
        .await
        .expect("htui --help runs");
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("worker"), "the verbs are listed: {help}");
    assert!(!help.contains("child-probe"), "{help}");
}
