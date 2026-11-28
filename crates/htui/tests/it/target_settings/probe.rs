//! The `probe` module of `target_settings`.

use std::path::PathBuf;
use std::time::Duration;

use htui::agent_worker::{
    AgentRuntime, ProbedTarget, Served, TARGET_PROBE_RUNNING, TargetProbeReport, probe_kind_refused,
};
use htui::app::Action;
use htui::store_worker::{Origin, ReplyEnvelope, RequestEnvelope};
use htui::testkit::Harness;
use htui_agent::box_probe::child::{CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeReport};
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{no_docker_cli, probe_name};
use htui_agent::registry::DriverFactory;
use htui_core::model::{BoxProbe, OsFamily, ProbedTool};
use htui_store::REGISTRY_ON_SERVER_ONLY;
use tokio::sync::mpsc;

use super::*;

const HTUI: &str = env!("CARGO_BIN_EXE_htui");
const IMAGE: &str = "img:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
/// Long enough for one probe through the real `htui` on a loaded box.
const PROBE_LIMIT: Duration = Duration::from_secs(120);

/// `git` on this box, which the wrapper's `PATH` exposes alone.
fn host_git() -> PathBuf {
    let path = std::env::var_os("PATH").expect("a PATH");
    std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|candidate| candidate.is_file())
        .expect("git is installed on this box")
}

/// The fake docker CLI with [`IMAGE`] present, in `scratch`.
fn fake_in(scratch: &tempfile::TempDir) -> FakeDocker {
    let fake = FakeDocker::new(scratch.path().join("docker"));
    fake.add_image(IMAGE, DIGEST);
    fake
}

/// The helper is this build's `htui`, run with a `PATH` holding only `git`, so the probe
/// finds `git` and spawns none of this box's agents.
fn real_helper(fake: &FakeDocker, scratch: &tempfile::TempDir) {
    let bin = scratch.path().join("path");
    std::fs::create_dir_all(&bin).expect("the PATH directory");
    std::os::unix::fs::symlink(host_git(), bin.join("git")).expect("link git");
    fake.helper(&format!(
        "#!/bin/sh\nPATH='{}'\nexport PATH\nexec '{HTUI}' \"$@\"\n",
        bin.display()
    ));
}

/// The helper answers `--version` and prints `report` for `child-probe`.
fn canned_helper(fake: &FakeDocker, scratch: &tempfile::TempDir, report: &ChildProbeReport) {
    let out = scratch.path().join("report.out");
    std::fs::write(
        &out,
        serde_json::to_string(report).expect("the report serialises"),
    )
    .expect("write the canned report");
    fake.helper(&format!(
        "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe) cat \
             >/dev/null; cat '{}' ;;\n  *) exit 2 ;;\nesac\n",
        out.display()
    ));
}

/// A runtime driving `program` as its docker CLI.
fn runtime_on(program: impl Into<PathBuf>) -> AgentRuntime {
    AgentRuntime::new(DriverFactory::new()).with_docker_cli(DockerCli::at(program))
}

fn envelope(seq: u64, id: TargetId) -> RequestEnvelope {
    RequestEnvelope {
        seq,
        origin: Origin::App,
        request: StoreRequest::ProbeTarget(id),
    }
}

/// Every reply sent so far.
fn drain(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>) -> Vec<ReplyEnvelope> {
    let mut out = Vec::new();
    while let Ok(reply) = rx.try_recv() {
        out.push(reply);
    }
    out
}

/// Serves one `ProbeTarget` of `id`, awaits the task, and answers the one report it sent.
async fn probed(runtime: &mut AgentRuntime, backend: &Backend, id: TargetId) -> TargetProbeReport {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = runtime.serve(backend, &tx, &envelope(1, id)).await;
    assert!(
        matches!(served, Served::Deferred),
        "the probe is spawned, not answered inline"
    );
    runtime.finish_background(PROBE_LIMIT).await;
    let mut replies = drain(&mut rx);
    assert_eq!(replies.len(), 1, "one reply: {replies:?}");
    let reply = replies.remove(0);
    assert_eq!(reply.seq, 1);
    match reply.reply {
        StoreReply::TargetProbed(report) => *report,
        other => panic!("expected a target probe report: {other:?}"),
    }
}

/// The `Failed` a request refused before anything spawned answers inline.
async fn refused(runtime: &mut AgentRuntime, backend: &Backend, id: TargetId) -> String {
    let (tx, mut rx) = mpsc::unbounded_channel();
    match runtime.serve(backend, &tx, &envelope(1, id)).await {
        Served::Reply(reply) => {
            let (request, message) = refusal(reply);
            assert_eq!(request, "probe_target");
            assert!(!runtime.target_probe_running(), "nothing was spawned");
            assert!(drain(&mut rx).is_empty());
            message
        }
        _ => panic!("the probe is refused inline"),
    }
}

/// The `box` row `id`, with its tools.
async fn box_record(store: &MemStore, id: BoxId) -> htui_core::model::BoxRecord {
    WriteStore::boxes(store)
        .await
        .expect("the boxes")
        .into_iter()
        .find(|record| record.row.id == id)
        .expect("the box is listed")
}

/// P39: a probe of a fresh docker target makes it ready, fills its linux child box with
/// `git` among its tools, sets the digest, writes the child's agent rows, removes the probe
/// container last, and replies once with `Ok`.
#[tokio::test]
async fn a_probe_of_a_fresh_docker_target_makes_it_ready() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = fake_in(&scratch);
    real_helper(&fake, &scratch);
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (snapshot, id) = added_dev(&backend).await;
    let child = row(&snapshot, "dev")
        .bound
        .clone()
        .expect("a container box");
    let mut runtime = runtime_on(fake.program());

    let report = probed(&mut runtime, &backend, id).await;
    assert_eq!(report.target, id);
    assert_eq!(report.name, "dev");
    let rows = store.agent_boxes(child.id).await.expect("the child's rows");
    assert!(!rows.is_empty(), "the probe writes the child's agent rows");
    assert_eq!(
        report.outcome,
        Ok(ProbedTarget {
            status: TargetStatus::Ready,
            agents_written: rows.len(),
        })
    );

    let target = store.target(id).await.expect("the target");
    assert_eq!(target.image_digest.as_deref(), Some(DIGEST));
    assert_eq!(target.probe_error, None);
    let record = box_record(&store, child.id).await;
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert!(
        record.tools.iter().any(|tool| tool.name == "git"),
        "{:?}",
        record.tools
    );
    // The probe container is named apart per probe (MOD-44 R1 S-M2) and removed last.
    let last = fake.calls().last().cloned().expect("a docker call");
    let [rm, force, name] = last.as_slice() else {
        panic!("the last call removes the probe container: {last:?}");
    };
    assert_eq!((rm.as_str(), force.as_str()), ("rm", "-f"));
    assert!(name.starts_with(&format!("{}-", probe_name(id))), "{name}");
    assert_eq!(fake.status(name), None);

    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    assert_eq!(row(&snapshot, "dev").status, TargetStatus::Ready);
}

/// P39: one target probe per process; a second is refused and spawns nothing.
#[tokio::test]
async fn a_second_probe_while_one_runs_is_refused() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = fake_in(&scratch);
    real_helper(&fake, &scratch);
    let backend = Backend::memory(docker_box());
    let (_, id) = added_dev(&backend).await;
    let mut runtime = runtime_on(fake.program());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let first = runtime.serve(&backend, &tx, &envelope(1, id)).await;
    assert!(matches!(first, Served::Deferred));
    assert!(runtime.target_probe_running());
    match runtime.serve(&backend, &tx, &envelope(2, id)).await {
        Served::Reply(reply) => {
            let (request, message) = refusal(reply);
            assert_eq!(request, "probe_target");
            assert!(message.contains(TARGET_PROBE_RUNNING), "{message}");
        }
        _ => panic!("the second probe is refused inline"),
    }
    runtime.finish_background(PROBE_LIMIT).await;

    let replies = drain(&mut rx);
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0].seq, 1);
    let inspects = fake
        .calls()
        .iter()
        .filter(|call| call.starts_with(&["image".to_owned(), "inspect".to_owned()]))
        .count();
    assert_eq!(inspects, 1, "one probe ran: {:?}", fake.calls());
}

/// P39: offline, the local target, a target of another box and an unknown id are each refused
/// before anything is spawned, so docker is never called.
#[tokio::test]
async fn refusals_come_before_any_docker_call() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = fake_in(&scratch);
    let mut runtime = runtime_on(fake.program());

    let root = tempfile::tempdir().expect("a throwaway config root");
    let message = refused(&mut runtime, &offline(&root).await, TargetId::new()).await;
    assert!(message.contains(REGISTRY_ON_SERVER_ONLY), "{message}");

    let mut data = demo_data();
    for row in &mut data.boxes {
        if row.id == ids::BOX {
            row.probed_tags.push("docker".to_owned());
        }
    }
    let mut other = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    other.id = BoxId::new();
    other.hostname = "OTHER-BOX".to_owned();
    let other_id = other.id;
    data.boxes.push(other);
    let store = MemStore::from_demo(data);
    let backend = Backend::memory(store.clone());

    let message = refused(&mut runtime, &backend, LOCAL_TARGET_ID).await;
    assert!(
        message.contains(&probe_kind_refused(LOCAL_TARGET_NAME)),
        "{message}"
    );

    let theirs = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "theirs".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({ "image": IMAGE }),
        })
        .await
        .expect("a docker target");
    store
        .attach_child_box(NewChildBox {
            id: BoxId::new(),
            parent: other_id,
            hostname: "theirs".to_owned(),
            target: theirs.id,
        })
        .await
        .expect("attached to the other box");
    let message = refused(&mut runtime, &backend, theirs.id).await;
    assert!(
        message.contains(&target_elsewhere("theirs", "OTHER-BOX")),
        "{message}"
    );

    let message = refused(&mut runtime, &backend, TargetId::new()).await;
    assert!(message.contains("target"), "{message}");

    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

/// P39 step 6: no docker CLI is recorded on the target as its probe error, so the read says
/// `unreachable` with `no_docker_cli`'s sentence.
#[tokio::test]
async fn no_docker_cli_is_recorded_as_the_probe_error() {
    let scratch = tempfile::tempdir().expect("scratch");
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (_, id) = added_dev(&backend).await;
    let mut runtime = runtime_on(scratch.path().join("no-such-docker"));

    let report = probed(&mut runtime, &backend, id).await;
    let why = report.outcome.clone().expect_err("the probe fails");
    let sentence = no_docker_cli("\u{1f}");
    let (head, tail) = sentence.split_once('\u{1f}').expect("the detail's place");
    assert!(why.starts_with(head) && why.ends_with(tail), "{why}");

    let target = store.target(id).await.expect("the target");
    assert_eq!(target.probe_error.as_deref(), Some(why.as_str()));
    let snapshot = targets(serve(&backend, &StoreRequest::Targets).await);
    let dev = row(&snapshot, "dev");
    assert_eq!(dev.status, TargetStatus::Unreachable);
    assert!(dev.why.starts_with(head), "{}", dev.why);
}

/// P39 step 2: a docker target with no container box is attached under this box, then
/// probed.
#[tokio::test]
async fn an_unbound_docker_target_is_attached_then_probed() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = fake_in(&scratch);
    real_helper(&fake, &scratch);
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "loose".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({ "image": IMAGE }),
        })
        .await
        .expect("an unbound docker target");
    assert_eq!(target.box_id, None);
    let mut runtime = runtime_on(fake.program());

    let report = probed(&mut runtime, &backend, target.id).await;
    let probed = report.outcome.expect("the probe succeeds");
    assert_eq!(probed.status, TargetStatus::Ready);
    let target = store.target(target.id).await.expect("the target");
    let child = target.box_id.expect("the target is bound");
    let record = box_record(&store, child).await;
    assert_eq!(record.row.parent_box_id, Some(ids::BOX));
    assert_eq!(record.row.hostname, "loose");
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
}

/// P40: a child report that marks an agent `unauthenticated` gives the reply one login hint.
#[tokio::test]
async fn an_unauthenticated_agent_gives_one_login_hint() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = fake_in(&scratch);
    let store = docker_box();
    let backend = Backend::memory(store.clone());
    let (snapshot, id) = added_dev(&backend).await;
    let child = row(&snapshot, "dev")
        .bound
        .clone()
        .expect("a container box")
        .id;
    let agent = store
        .agents()
        .await
        .expect("the demo registry")
        .into_iter()
        .map(|summary| summary.agent)
        .find(|agent| agent.enabled)
        .expect("an enabled agent");
    let at = Utc::now();
    canned_helper(
        &fake,
        &scratch,
        &ChildProbeReport {
            protocol: CHILD_PROBE_PROTOCOL,
            os_family: OsFamily::Linux,
            arch: "x86_64".to_owned(),
            htui_version: "9.9.9".to_owned(),
            spec_error: None,
            probe: BoxProbe {
                box_id: child,
                os_version: "Debian 12".to_owned(),
                cpu: "a container CPU".to_owned(),
                ram_mb: Some(4096),
                gpu_present: false,
                gpu_vendor: None,
                tools: vec![ProbedTool {
                    name: "git".to_owned(),
                    version: "2.0".to_owned(),
                    path: "/usr/bin/git".to_owned(),
                }],
                probed_tags: vec!["git".to_owned()],
                htui_version: "9.9.9".to_owned(),
                spec_digest: "ab".repeat(32),
                probed_at: at,
            },
            agents: vec![ChildAgentOutcome::Row(AgentBox {
                agent_id: agent.id,
                box_id: child,
                enabled: false,
                version: Some("1.2.3".to_owned()),
                path: Some("/usr/local/bin/x".to_owned()),
                probed_at: Some(at),
                quota: None,
                quota_at: None,
                updated_at: at,
                probe: Some(json!({ "status": "unauthenticated" })),
            })],
        },
    );
    let mut runtime = runtime_on(fake.program());

    let report = probed(&mut runtime, &backend, id).await;
    assert_eq!(
        report.outcome,
        Ok(ProbedTarget {
            status: TargetStatus::Ready,
            agents_written: 1,
        })
    );
    assert_eq!(report.login.len(), 1, "{:?}", report.login);
    assert_eq!(report.login[0].agent, agent.id);
    assert_eq!(report.login[0].agent_name, agent.name);
    assert!(
        report.login[0].command.contains(" run --rm -it"),
        "{}",
        report.login[0].command
    );
}

/// P39: the shell's status line names the target and the outcome, a success and a failure.
#[tokio::test]
async fn the_status_line_names_the_target_and_the_outcome() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = fake_in(&scratch);
    real_helper(&fake, &scratch);
    let store = docker_box();
    let (_, id) = added_dev(&Backend::memory(store.clone())).await;

    for (program, expected) in [
        (fake.program(), "target dev probed: ready"),
        (
            scratch.path().join("no-such-docker"),
            "target dev probe failed: no usable docker CLI on this box",
        ),
    ] {
        let mut harness = Harness::over(store.clone())
            .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
            .with_docker_cli(DockerCli::at(&program));
        harness.drive().await;
        harness
            .app()
            .update(Action::Store(StoreRequest::ProbeTarget(id)));
        harness.drive_to_end().await;
        let status = harness.app().status.clone().unwrap_or_default();
        assert!(status.starts_with(expected), "{status:?}");
    }
}

/// The probe's request is named `probe_target`.
#[test]
fn the_probe_is_named() {
    assert_eq!(
        StoreRequest::ProbeTarget(TargetId::new()).name(),
        "probe_target"
    );
}
