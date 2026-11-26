//! MOD-131 M3 T9: an ssh_docker target probed from the TUI, through the agent runtime over the
//! fake ssh CLI (`AgentRuntime::with_ssh_cli`) with the fake docker on the fake remote's `PATH`
//! (`FakeSsh::docker`).
//!
//! Two scripts stand in for this box's `htui`, each answering `--version` and, for
//! `child-probe`, a canned report whose box is the one the probe's input names: the helper
//! uploaded to the remote (`AgentRuntime::with_ssh_helper`), which reports the machine with the
//! `docker` tag, and the fake docker's `helper`, which an exec of the helper's bind runs inside
//! the probe container and which reports the container with its agent rows. A canned helper
//! rather than this build's `htui`: the machine step uploads the helper on every probe, and the
//! debug binary is hundreds of megabytes; the real helper end to end is the live suite's (T11).
//!
//! Any box drives an ssh_docker target (D1): a target bound by another box is probed here, and
//! the probe names this box as its prober. A failure of this box's own is answered and never
//! written (M1 P12).
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use htui::agent_worker::{AgentRuntime, ProbedTarget, Served, TargetProbeReport};
use htui::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest, serve};
use htui::target_settings::child_hostname;
use htui_agent::box_probe::child::{CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeReport};
use htui_agent::box_probe::hardware::{FixedHardware, Hardware};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::probe::{ProbeEnv, platform_key};
use htui_agent::registry::DriverFactory;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::docker::SshDockerLocator;
use htui_agent::ssh::docker_probe::login_command;
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{SshDest, no_ssh_cli, remote_platform_mismatch, ssh_docker_user_namespace};
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    Agent, AgentBox, BoxId, BoxKind, BoxProbe, BoxRecord, NewRemoteContainer, NewTarget, OsFamily,
    ProbedTool, Target, TargetId, TargetKind, TargetProbe, TargetProbeOutcome, TargetStatus,
};
use htui_core::store::{MemStore, ReadStore, WriteStore};
use htui_store::Backend;
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::write_executable::write_executable;

/// The demo's one box, `DESKTOP-HTUI`, which is this box.
const HERE: &str = "DESKTOP-HTUI";
/// The ssh destination every case reaches (M2 P33: a short one).
const DEST: &str = "h";
/// What the remote's `uname -n` answers: the new machine box's hostname.
const MACHINE: &str = "machine.example";
/// The target's name, and so its container box's hostname.
const NAME: &str = "remote-dev";
const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ARCH: &str = std::env::consts::ARCH;
/// Long enough for one probe over the fakes on a loaded box.
const PROBE_LIMIT: Duration = Duration::from_secs(120);
/// The box a canned report names, replaced by the helper with the one its input names.
const PLACEHOLDER: Uuid = Uuid::from_u128(0x0bad_0bad_0bad_4bad_8bad_0bad_0bad_0bad);

/// An architecture this build is not.
fn foreign_arch() -> &'static str {
    if ARCH == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    }
}

fn tool(name: &str) -> ProbedTool {
    ProbedTool {
        name: name.to_owned(),
        version: "2.0".to_owned(),
        path: format!("/usr/bin/{name}"),
    }
}

/// A Linux box's report on [`PLACEHOLDER`] with `tags` and their tools, and `agents` at their
/// statuses.
fn report(tags: &[&str], agents: &[(&Agent, &str)]) -> ChildProbeReport {
    let placeholder = BoxId::from_uuid(PLACEHOLDER);
    let at = Utc::now();
    ChildProbeReport {
        protocol: CHILD_PROBE_PROTOCOL,
        os_family: OsFamily::Linux,
        arch: ARCH.to_owned(),
        htui_version: "9.9.9".to_owned(),
        spec_error: None,
        probe: BoxProbe {
            box_id: placeholder,
            os_version: "Debian 12".to_owned(),
            cpu: "a remote CPU".to_owned(),
            ram_mb: Some(8192),
            gpu_present: false,
            gpu_vendor: None,
            tools: tags.iter().map(|name| tool(name)).collect(),
            probed_tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            htui_version: "9.9.9".to_owned(),
            spec_digest: "ab".repeat(32),
            probed_at: at,
        },
        agents: agents
            .iter()
            .map(|(agent, status)| {
                ChildAgentOutcome::Row(AgentBox {
                    agent_id: agent.id,
                    box_id: placeholder,
                    enabled: *status == "ready",
                    version: Some("1.2.3".to_owned()),
                    path: Some("/usr/local/bin/x".to_owned()),
                    probed_at: Some(at),
                    quota: None,
                    quota_at: None,
                    updated_at: at,
                    probe: Some(json!({ "status": status })),
                })
            })
            .collect(),
    }
}

/// A helper script that answers `--version`, and for `child-probe` prints `report` (kept at
/// `template`) on the box its input names.
fn helper_script(template: &Path, report: &ChildProbeReport) -> String {
    std::fs::write(
        template,
        serde_json::to_string(report).expect("the report serialises"),
    )
    .expect("write the report template");
    format!(
        "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe)\n    \
         id=$(sed -n 's/.*\"box_id\":\"\\([0-9a-f-]*\\)\".*/\\1/p' | head -n 1)\n    \
         sed \"s/{PLACEHOLDER}/$id/g\" '{}' ;;\n  *) exit 2 ;;\nesac\n",
        template.display()
    )
}

/// The fake ssh in a short scratch directory under `/tmp`, whose [`DEST`] is Linux on this box's
/// architecture with the fake docker on its `PATH` and [`IMAGE`] present; the machine's helper
/// reporting `git` and `docker`, and the image's reporting `git` and no agent.
struct Rig {
    scratch: tempfile::TempDir,
    ssh: FakeSsh,
    docker: FakeDocker,
    helper: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("s")
            .tempdir_in("/tmp")
            .expect("scratch");
        let ssh = FakeSsh::new(scratch.path().join("f"));
        ssh.platform(DEST, "Linux", ARCH, MACHINE);
        let docker = FakeDocker::new(scratch.path().join("d"));
        docker.add_image(IMAGE, DIGEST);
        ssh.docker(DEST, &docker.program());
        let helper = scratch.path().join("b").join("htui");
        let rig = Self {
            scratch,
            ssh,
            docker,
            helper,
        };
        write_executable(
            &rig.helper,
            helper_script(
                &rig.scratch.path().join("machine.json"),
                &report(&["git", "docker"], &[]),
            ),
        );
        rig.container_reporting(&[]);
        rig
    }

    /// The image's helper reports `git` and `agents`, each at its status.
    fn container_reporting(&self, agents: &[(&Agent, &str)]) {
        self.docker.helper(&helper_script(
            &self.scratch.path().join("container.json"),
            &report(&["git"], agents),
        ));
    }

    /// A runtime driving the fake as its ssh and the machine's helper as this box's `htui`.
    fn runtime(&self) -> AgentRuntime {
        AgentRuntime::new(DriverFactory::new())
            .with_ssh_cli(
                SshCli::at(self.ssh.program()).with_control_dir(self.scratch.path().join("c")),
            )
            .with_ssh_helper(&self.helper)
    }

    /// A runtime that finds `ssh` on a `PATH` holding nothing: this box has no ssh client.
    fn runtime_without_ssh(&self) -> AgentRuntime {
        let bin = self.scratch.path().join("e");
        std::fs::create_dir_all(&bin).expect("the empty bin");
        let mut vars = BTreeMap::new();
        vars.insert("PATH".to_owned(), bin.to_string_lossy().into_owned());
        let env = ProbeEnv {
            cwd: self.scratch.path().to_path_buf(),
            platform: platform_key(),
            home: None,
            vars,
            versions: true,
            version_timeout: Duration::from_secs(5),
        };
        let hardware = Arc::new(FixedHardware(Hardware {
            os_version: "Test OS 1".to_owned(),
            cpu: "Test CPU".to_owned(),
            ram_mb: Some(2048),
            display_vendors: Vec::new(),
        }));
        AgentRuntime::new(DriverFactory::new())
            .with_probe_env(env, hardware)
            .with_ssh_helper(&self.helper)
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
    let envelope = RequestEnvelope {
        seq: 1,
        origin: Origin::App,
        request: StoreRequest::ProbeTarget(id),
    };
    let served = runtime.serve(backend, &tx, &envelope).await;
    assert!(
        matches!(served, Served::Deferred),
        "the probe is spawned, not answered inline"
    );
    runtime.finish_background(PROBE_LIMIT).await;
    let mut replies = drain(&mut rx);
    assert_eq!(replies.len(), 1, "one reply: {replies:?}");
    match replies.remove(0).reply {
        StoreReply::TargetProbed(report) => *report,
        other => panic!("expected a target probe report: {other:?}"),
    }
}

/// The demo world with a second machine box, `OTHER-BOX`, and its id.
fn with_other_box() -> (MemStore, BoxId) {
    let mut data = demo_data();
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
    (MemStore::from_demo(data), other_id)
}

/// The ssh_docker target [`NAME`] on [`DEST`] from [`IMAGE`], unbound.
async fn ssh_docker_target(store: &MemStore) -> Target {
    store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: NAME.to_owned(),
            kind: TargetKind::SshDocker,
            locator: json!({ "host": DEST, "image": IMAGE }),
        })
        .await
        .expect("an ssh_docker target")
}

/// `target` bound to a new machine `dev-machine` and a container under it, made by `owner`:
/// the machine's id and the container's.
async fn bind(store: &MemStore, target: &Target, owner: BoxId) -> (BoxId, BoxId) {
    let (machine, container) = (BoxId::new(), BoxId::new());
    store
        .bind_remote_container(NewRemoteContainer {
            machine,
            container,
            owner,
            hostname: "dev-machine".to_owned(),
            os_family: OsFamily::Linux,
            arch: std::env::consts::ARCH.to_owned(),
            container_hostname: NAME.to_owned(),
            target: target.id,
        })
        .await
        .expect("the remote container is bound");
    (machine, container)
}

async fn boxes(store: &MemStore) -> Vec<BoxRecord> {
    WriteStore::boxes(store).await.expect("the boxes")
}

async fn box_record(store: &MemStore, id: BoxId) -> BoxRecord {
    boxes(store)
        .await
        .into_iter()
        .find(|record| record.row.id == id)
        .expect("the box is listed")
}

/// The first enabled agent of the demo registry.
async fn an_agent(store: &MemStore) -> Agent {
    store
        .agents()
        .await
        .expect("the demo registry")
        .into_iter()
        .map(|summary| summary.agent)
        .find(|agent| agent.enabled)
        .expect("an enabled agent")
}

/// R1 (F3): a bound target, its last probe a failure recorded by another box.
async fn bound_and_probed_elsewhere(store: &MemStore, other: BoxId) -> Target {
    let target = ssh_docker_target(store).await;
    bind(store, &target, other).await;
    store
        .record_target_probe(&TargetProbe {
            target: target.id,
            at: Utc::now(),
            by: other,
            outcome: TargetProbeOutcome::Failed {
                error: "the remote said no".to_owned(),
            },
        })
        .await
        .expect("the other box's probe");
    store.target(target.id).await.expect("the target")
}

fn flat(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// P43, D1: a probe of an unbound ssh_docker target binds a new machine box named by the
/// remote's `uname -n` and a container box under it named by the target, records the machine's
/// probe (its `docker` tag) and the image's (its digest and agent rows) as this box's, and gives
/// the login command for the agent that is not logged in; the reads and the detail say so, and
/// the machine is never a place to send a run.
#[tokio::test]
async fn a_probe_of_an_unbound_ssh_docker_target_binds_a_machine_and_its_container() {
    let rig = Rig::new();
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let added = serve(
        &backend,
        &StoreRequest::AddSshDockerTarget {
            name: NAME.to_owned(),
            host: DEST.to_owned(),
            user: None,
            port: None,
            image: IMAGE.to_owned(),
        },
    )
    .await;
    let StoreReply::Targets(snapshot) = added else {
        panic!("the add applies: {added:?}");
    };
    let id = snapshot.added.expect("the new row");
    let agent = an_agent(&store).await;
    rig.container_reporting(&[(&agent, "unauthenticated")]);
    let boxes_before = boxes(&store).await.len();
    let mut runtime = rig.runtime();

    let report = probed(&mut runtime, &backend, id).await;
    assert_eq!(report.name, NAME);
    assert_eq!(
        report.outcome,
        Ok(ProbedTarget {
            status: TargetStatus::Ready,
            agents_written: 1,
        })
    );
    let locator = SshDockerLocator::new(DEST, None, None, IMAGE).expect("a locator");
    let command = login_command(Path::new("ssh"), &locator, id);
    assert!(command.starts_with("ssh -t -- h "), "{command}");
    assert_eq!(report.login.len(), 1, "{:?}", report.login);
    assert_eq!(report.login[0].agent, agent.id);
    assert_eq!(report.login[0].command, command);

    // The target: bound to the container, probed by this box, with the image's digest.
    let target = store.target(id).await.expect("the target");
    let container = target.box_id.expect("the target is bound");
    assert_eq!(target.probed_by, Some(ids::BOX));
    assert_eq!(target.probe_error, None);
    assert_eq!(target.image_digest.as_deref(), Some(DIGEST));
    assert_eq!(boxes(&store).await.len(), boxes_before + 2, "two new boxes");
    let container_row = box_record(&store, container).await;
    assert_eq!(container_row.row.hostname, child_hostname(NAME, MACHINE));
    assert_eq!(container_row.row.kind, BoxKind::Container);
    let machine = container_row
        .row
        .parent_box_id
        .expect("the container names its machine");
    assert!(container_row.tools.iter().any(|tool| tool.name == "git"));
    let rows = store
        .agent_boxes(container)
        .await
        .expect("the container's rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].agent_id, agent.id);

    // The machine: named by the remote, no parent, the `docker` tag from its own probe.
    let machine_row = box_record(&store, machine).await;
    assert_eq!(machine_row.row.hostname, MACHINE);
    assert_eq!(machine_row.row.kind, BoxKind::Machine);
    assert_eq!(machine_row.row.parent_box_id, None);
    assert_eq!(machine_row.row.os_family, Some(OsFamily::Linux));
    // F3 (L7): the machine's arch, as its `uname -m` answered; the container's is its probe's.
    assert_eq!(machine_row.row.arch, ARCH);
    assert_eq!(container_row.row.arch, ARCH);
    assert!(
        machine_row
            .row
            .probed_tags
            .iter()
            .any(|tag| tag == "docker"),
        "{:?}",
        machine_row.row.probed_tags
    );
    assert!(
        store
            .agent_boxes(machine)
            .await
            .expect("the machine's rows")
            .is_empty(),
        "the machine step probes no agent"
    );

    // Settings › Targets.
    let StoreReply::Targets(snapshot) = serve(&backend, &StoreRequest::Targets).await else {
        panic!("the read answers");
    };
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.target.id == id)
        .expect("the target is listed");
    assert_eq!(row.status, TargetStatus::Ready);
    assert_eq!(row.probed_from.as_deref(), Some(HERE));
    assert_eq!(row.login.len(), 1);
    assert_eq!(row.login[0].command, command);
    assert!(!row.read_only(snapshot.here));

    // Settings › Boxes names the machine by its ssh_docker target.
    let StoreReply::Boxes(boxes_read) = serve(&backend, &StoreRequest::Boxes).await else {
        panic!("the boxes read answers");
    };
    assert_eq!(
        boxes_read.remote,
        [(machine, TargetKind::SshDocker, NAME.to_owned())]
    );

    // The machine is never offered to a run.
    let reply = serve(
        &backend,
        &StoreRequest::RunOnChoices {
            item: ids::HTUI_ANA_1,
        },
    )
    .await;
    let StoreReply::RunOnChoices { choices, .. } = reply else {
        panic!("the choices answer: {reply:?}");
    };
    assert!(
        choices.boxes.iter().all(|choice| choice.box_id != machine),
        "{choices:?}"
    );
    assert!(choices.boxes.iter().any(|choice| choice.box_id == ids::BOX));

    // The detail names the container, the machine and the prober.
    let bench = htui::testkit::SectionBench::new().await;
    let mut section = htui::ui::tabs::settings::TargetsSection::new();
    let mut snapshot = (*snapshot).clone();
    snapshot.added = Some(id);
    bench.reply(&mut section, &StoreReply::Targets(Box::new(snapshot)));
    let frame = flat(&bench.render_section(&section, 100));
    for line in [
        format!("probed from {HERE}"),
        format!("container {}", child_hostname(NAME, MACHINE)),
        format!("machine {MACHINE}"),
        format!("{} run:", agent.name),
    ] {
        assert!(frame.contains(&line), "{line}: {frame}");
    }
}

/// D1: an ssh_docker target another box bound is probed from this one, twice; each probe names
/// this box and binds no new box, and the boxes keep the hostnames they were bound with.
#[tokio::test]
async fn an_ssh_docker_target_bound_by_another_box_is_probed_here() {
    let rig = Rig::new();
    let (store, other) = with_other_box();
    let backend = Backend::memory(store.clone());
    let target = ssh_docker_target(&store).await;
    let (machine, container) = bind(&store, &target, other).await;
    let boxes_before = boxes(&store).await.len();
    let mut runtime = rig.runtime();

    for _ in 0..2 {
        let report = probed(&mut runtime, &backend, target.id).await;
        assert_eq!(
            report.outcome,
            Ok(ProbedTarget {
                status: TargetStatus::Ready,
                agents_written: 0,
            })
        );
        let target = store.target(target.id).await.expect("the target");
        assert_eq!(target.box_id, Some(container));
        assert_eq!(target.probed_by, Some(ids::BOX));
        assert_eq!(target.image_digest.as_deref(), Some(DIGEST));
    }
    assert_eq!(boxes(&store).await.len(), boxes_before);
    let machine_row = box_record(&store, machine).await;
    assert_eq!(machine_row.row.hostname, "dev-machine");
    assert!(
        machine_row
            .row
            .probed_tags
            .iter()
            .any(|tag| tag == "docker")
    );
    assert_eq!(box_record(&store, container).await.row.hostname, NAME);
}

/// P43: a probe of a bound target that fails on the remote (a daemon that maps container users
/// to other ids) is recorded as its probe error, by this box.
#[tokio::test]
async fn a_failed_probe_of_a_bound_target_is_recorded_here() {
    let rig = Rig::new();
    rig.docker.user_namespace("rootless");
    let (store, other) = with_other_box();
    let backend = Backend::memory(store.clone());
    let before = bound_and_probed_elsewhere(&store, other).await;
    let mut runtime = rig.runtime();

    let report = probed(&mut runtime, &backend, before.id).await;
    let why = report.outcome.expect_err("the probe is refused");
    let dest = SshDest {
        host: DEST.to_owned(),
        user: None,
        port: None,
    };
    assert!(why.contains(&ssh_docker_user_namespace(&dest)), "{why}");
    let after = store.target(before.id).await.expect("the target");
    assert_eq!(after.probe_error.as_deref(), Some(why.as_str()));
    assert_eq!(after.probed_by, Some(ids::BOX));
    assert_eq!(after.image_digest, None);
}

/// P43: an unbound target whose remote is not this box's platform is reported, and nothing is
/// written: no box, no probe.
#[tokio::test]
async fn a_refused_platform_leaves_an_unbound_target_unwritten() {
    let rig = Rig::new();
    rig.ssh.platform(DEST, "Linux", foreign_arch(), MACHINE);
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let target = ssh_docker_target(&store).await;
    let boxes_before = boxes(&store).await.len();
    let mut runtime = rig.runtime();

    let report = probed(&mut runtime, &backend, target.id).await;
    let why = report.outcome.expect_err("the probe is refused");
    let mismatch = remote_platform_mismatch(
        NAME,
        &format!("Linux {}", foreign_arch()),
        &format!("Linux {ARCH}"),
    );
    assert!(why.contains(&mismatch), "{why}");
    let after = store.target(target.id).await.expect("the target");
    assert_eq!(after.box_id, None);
    assert_eq!(after.probed_at, None);
    assert_eq!(after.probe_error, None);
    assert_eq!(boxes(&store).await.len(), boxes_before);
    assert!(rig.docker.calls().is_empty(), "{:?}", rig.docker.calls());
}

/// M1 P12, D1: this box without an ssh client cannot probe, and says so; the shared target is
/// left as the last probe recorded it, since the failure is this box's, not the remote's.
#[tokio::test]
async fn no_ssh_client_here_is_answered_not_recorded() {
    let rig = Rig::new();
    let (store, other) = with_other_box();
    let backend = Backend::memory(store.clone());
    let before = bound_and_probed_elsewhere(&store, other).await;
    let mut runtime = rig.runtime_without_ssh();

    let report = probed(&mut runtime, &backend, before.id).await;
    let why = report.outcome.expect_err("no ssh client here");
    assert!(why.contains(&no_ssh_cli("no `ssh` on PATH")), "{why}");
    let after = store.target(before.id).await.expect("the target");
    assert_eq!(after.probe_error, before.probe_error);
    assert_eq!(after.probed_by, Some(other));
    assert_eq!(after.probed_at, before.probed_at);
    assert!(rig.ssh.calls().is_empty(), "{:?}", rig.ssh.calls());
}
