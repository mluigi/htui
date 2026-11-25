//! MOD-131 M1 T5: an ssh target probed from the TUI, through the agent runtime over the fake ssh
//! CLI (`AgentRuntime::with_ssh_cli`), with a helper script standing in for this box's `htui`
//! (`AgentRuntime::with_ssh_helper`).
//!
//! The helper answers `--version`, and for `child-probe` prints a canned report whose box is the
//! one the probe's input names, so an unbound target's new remote box is reported as itself. Any
//! box drives an ssh target (D1): a target bound by another box is probed here, and the probe
//! names this box as its prober.
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use htui::agent_worker::{
    AgentRuntime, ProbedTarget, Served, TargetProbeReport, probe_kind_refused,
};
use htui::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest, serve};
use htui::target_settings::TargetsSnapshot;
use htui::testkit::SectionBench;
use htui::ui::tabs::settings::TargetsSection;
use htui_agent::box_probe::child::{CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeReport};
use htui_agent::box_probe::hardware::{FixedHardware, Hardware};
use htui_agent::docker::no_helper;
use htui_agent::probe::{ProbeEnv, platform_key};
use htui_agent::registry::DriverFactory;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::probe::login_command;
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{SshLocator, no_ssh_cli, remote_platform_mismatch};
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::{
    Agent, AgentBox, BoxId, BoxKind, BoxProbe, BoxRecord, NewRemoteBox, NewTarget, OsFamily,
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
/// The ssh destination every case reaches.
const DEST: &str = "devbox";
/// What the remote's `uname -n` answers: the new remote box's hostname.
const REMOTE: &str = "devbox.example";
const ARCH: &str = std::env::consts::ARCH;
/// Long enough for one probe over the fake on a loaded box.
const PROBE_LIMIT: Duration = Duration::from_secs(120);
/// The box the canned report names, replaced by the helper with the one its input names.
const PLACEHOLDER: Uuid = Uuid::from_u128(0x0bad_0bad_0bad_4bad_8bad_0bad_0bad_0bad);

/// An architecture this build is not.
fn foreign_arch() -> &'static str {
    if ARCH == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    }
}

/// The fake ssh, whose [`DEST`] is Linux on this box's architecture, and the helper script.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeSsh,
    helper: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = FakeSsh::new(scratch.path().join("ssh"));
        fake.platform(DEST, "Linux", ARCH, REMOTE);
        let helper = scratch.path().join("bin").join("htui");
        let rig = Self {
            scratch,
            fake,
            helper,
        };
        rig.reporting(&[]);
        rig
    }

    /// The helper answers `--version`, and for `child-probe` a report of a Linux box with `git`
    /// whose agent rows are `agents`, each at its status, on the box its input names.
    fn reporting(&self, agents: &[(&Agent, &str)]) {
        let placeholder = BoxId::from_uuid(PLACEHOLDER);
        let at = Utc::now();
        let report = ChildProbeReport {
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
        };
        let template = self.scratch.path().join("report.json");
        std::fs::write(
            &template,
            serde_json::to_string(&report).expect("the report serialises"),
        )
        .expect("write the report template");
        write_executable(
            &self.helper,
            format!(
                "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe)\n    \
                 id=$(sed -n 's/.*\"box_id\":\"\\([0-9a-f-]*\\)\".*/\\1/p' | head -n 1)\n    \
                 sed \"s/{PLACEHOLDER}/$id/g\" '{}' ;;\n  *) exit 2 ;;\nesac\n",
                template.display()
            ),
        );
    }

    /// A runtime that finds `ssh` on a `PATH` holding nothing, with the helper as this box's
    /// `htui`: this box has no ssh client.
    fn runtime_without_ssh(&self) -> AgentRuntime {
        let bin = self.scratch.path().join("empty-bin");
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

    /// A runtime driving the fake as its ssh and the helper as this box's `htui`.
    fn runtime(&self) -> AgentRuntime {
        AgentRuntime::new(DriverFactory::new())
            .with_ssh_cli(
                SshCli::at(self.fake.program()).with_control_dir(self.scratch.path().join("ctl")),
            )
            .with_ssh_helper(&self.helper)
    }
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
    match replies.remove(0).reply {
        StoreReply::TargetProbed(report) => *report,
        other => panic!("expected a target probe report: {other:?}"),
    }
}

/// The `Failed` a request refused before anything spawned answers inline.
async fn refused(runtime: &mut AgentRuntime, backend: &Backend, id: TargetId) -> String {
    let (tx, mut rx) = mpsc::unbounded_channel();
    match runtime.serve(backend, &tx, &envelope(1, id)).await {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_target");
            assert!(!runtime.target_probe_running(), "nothing was spawned");
            assert!(drain(&mut rx).is_empty());
            message
        }
        _ => panic!("the probe is refused inline"),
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

/// An ssh target `devbox` reaching [`DEST`], unbound.
async fn ssh_target(store: &MemStore) -> Target {
    store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "devbox".to_owned(),
            kind: TargetKind::Ssh,
            locator: json!({ "host": DEST }),
        })
        .await
        .expect("an ssh target")
}

/// `target` bound to a new remote box made by `owner`; the box's id.
async fn bind(store: &MemStore, target: &Target, owner: BoxId) -> BoxId {
    store
        .bind_remote_box(NewRemoteBox {
            id: BoxId::new(),
            owner,
            hostname: "dev-remote".to_owned(),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect("the remote box is bound")
        .child
        .id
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

fn flat(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The Targets section's frame over `snapshot`, `devbox` selected.
async fn detail(snapshot: &TargetsSnapshot) -> String {
    let bench = SectionBench::new().await;
    let mut section = TargetsSection::new();
    let mut snapshot = snapshot.clone();
    snapshot.added = snapshot
        .rows
        .iter()
        .find(|row| row.target.name == "devbox")
        .map(|row| row.target.id);
    bench.reply(&mut section, &StoreReply::Targets(Box::new(snapshot)));
    bench.render_section(&section, 100)
}

/// P12, D1: a probe of an unbound ssh target binds a new machine box named by the remote's
/// `uname -n`, owned by this box's user and with no parent, records the probe as this box's, and
/// gives the ssh login command for the agent that is not logged in; the read and the detail say
/// so.
#[tokio::test]
async fn a_probe_of_an_unbound_ssh_target_binds_a_remote_box() {
    let rig = Rig::new();
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let added = serve(
        &backend,
        &StoreRequest::AddSshTarget {
            name: "devbox".to_owned(),
            host: DEST.to_owned(),
            user: None,
            port: None,
        },
    )
    .await;
    let StoreReply::Targets(snapshot) = added else {
        panic!("the add applies: {added:?}");
    };
    let id = snapshot.added.expect("the new row");
    let agent = an_agent(&store).await;
    rig.reporting(&[(&agent, "unauthenticated")]);
    let boxes_before = boxes(&store).await.len();
    let mut runtime = rig.runtime();

    let report = probed(&mut runtime, &backend, id).await;
    assert_eq!(report.name, "devbox");
    assert_eq!(
        report.outcome,
        Ok(ProbedTarget {
            status: TargetStatus::Planned,
            agents_written: 1,
        })
    );
    let command = login_command(
        Path::new("ssh"),
        &SshLocator::new(DEST, None, None).expect("a locator"),
    );
    assert_eq!(command, "ssh -t -- devbox");
    assert_eq!(report.login.len(), 1, "{:?}", report.login);
    assert_eq!(report.login[0].agent, agent.id);
    assert_eq!(report.login[0].command, command);

    let target = store.target(id).await.expect("the target");
    let remote = target.box_id.expect("the target is bound");
    assert_eq!(target.probed_by, Some(ids::BOX));
    assert_eq!(target.probe_error, None);
    assert_eq!(target.image_digest, None);
    assert_eq!(boxes(&store).await.len(), boxes_before + 1, "one new box");
    let record = box_record(&store, remote).await;
    assert_eq!(record.row.hostname, REMOTE);
    assert_eq!(record.row.kind, BoxKind::Machine);
    assert_eq!(record.row.parent_box_id, None);
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert!(record.tools.iter().any(|tool| tool.name == "git"));
    let rows = store.agent_boxes(remote).await.expect("the remote's rows");
    assert_eq!(rows.len(), 1);

    let StoreReply::Targets(snapshot) = serve(&backend, &StoreRequest::Targets).await else {
        panic!("the read answers");
    };
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.target.id == id)
        .expect("devbox is listed");
    assert_eq!(row.probed_from.as_deref(), Some(HERE));
    assert_eq!(row.login.len(), 1);
    assert_eq!(row.login[0].command, command);
    assert!(!row.read_only(snapshot.here));

    // Settings › Boxes names the remote box's ssh target.
    let StoreReply::Boxes(boxes) = serve(&backend, &StoreRequest::Boxes).await else {
        panic!("the boxes read answers");
    };
    assert_eq!(boxes.remote, [(remote, "devbox".to_owned())]);

    let frame = flat(&detail(&snapshot).await);
    assert!(frame.contains(&format!("probed from {HERE}")), "{frame}");
    assert!(frame.contains(&format!("box {REMOTE}")), "{frame}");
    assert!(
        frame.contains(&format!("{} run: {command}", agent.name)),
        "{frame}"
    );
}

/// D1: an ssh target another box bound is probed from this one, not refused, and probed again;
/// each probe names this box and binds no new box.
#[tokio::test]
async fn an_ssh_target_bound_by_another_box_is_probed_here() {
    let rig = Rig::new();
    let (store, other) = with_other_box();
    let backend = Backend::memory(store.clone());
    let target = ssh_target(&store).await;
    let remote = bind(&store, &target, other).await;
    let boxes_before = boxes(&store).await.len();
    let mut runtime = rig.runtime();

    for _ in 0..2 {
        let report = probed(&mut runtime, &backend, target.id).await;
        assert_eq!(
            report.outcome,
            Ok(ProbedTarget {
                status: TargetStatus::Planned,
                agents_written: 0,
            })
        );
        let target = store.target(target.id).await.expect("the target");
        assert_eq!(target.box_id, Some(remote));
        assert_eq!(target.probed_by, Some(ids::BOX));
        assert!(target.probed_at.is_some());
    }
    assert_eq!(boxes(&store).await.len(), boxes_before);
    // The remote box keeps the hostname it was bound with; the probe fills its facts.
    let record = box_record(&store, remote).await;
    assert_eq!(record.row.hostname, "dev-remote");
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
}

/// P12: an unbound target whose remote is not this box's platform is reported, and nothing is
/// written: no box, no probe.
#[tokio::test]
async fn a_refused_platform_leaves_an_unbound_target_unwritten() {
    let rig = Rig::new();
    rig.fake.platform(DEST, "Linux", foreign_arch(), REMOTE);
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let target = ssh_target(&store).await;
    let boxes_before = boxes(&store).await.len();
    let mut runtime = rig.runtime();

    let report = probed(&mut runtime, &backend, target.id).await;
    let why = report.outcome.expect_err("the probe is refused");
    let mismatch = remote_platform_mismatch(
        "devbox",
        &format!("Linux {}", foreign_arch()),
        &format!("Linux {ARCH}"),
    );
    assert!(why.contains(&mismatch), "{why}");
    let after = store.target(target.id).await.expect("the target");
    assert_eq!(after.box_id, None);
    assert_eq!(after.probed_at, None);
    assert_eq!(after.probe_error, None);
    assert_eq!(after.probed_by, None);
    assert_eq!(boxes(&store).await.len(), boxes_before);
}

/// P12: a bound target whose remote is not this box's platform has the refusal recorded as its
/// probe error, by this box.
#[tokio::test]
async fn a_refused_platform_is_recorded_on_a_bound_target() {
    let rig = Rig::new();
    rig.fake.platform(DEST, "Linux", foreign_arch(), REMOTE);
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let target = ssh_target(&store).await;
    bind(&store, &target, ids::BOX).await;
    let mut runtime = rig.runtime();

    let report = probed(&mut runtime, &backend, target.id).await;
    let why = report.outcome.expect_err("the probe is refused");
    let after = store.target(target.id).await.expect("the target");
    assert_eq!(after.probe_error.as_deref(), Some(why.as_str()));
    assert_eq!(after.probed_by, Some(ids::BOX));
}

/// P12: `ssh_docker` and `enrolled` targets are still refused before anything is spawned, and
/// ssh is never called.
#[tokio::test]
async fn ssh_docker_and_enrolled_probes_are_still_refused() {
    let rig = Rig::new();
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let mut runtime = rig.runtime();
    for (name, kind, locator) in [
        (
            "remote-docker",
            TargetKind::SshDocker,
            json!({ "host": DEST, "image": "img:1" }),
        ),
        ("enrolled", TargetKind::Enrolled, json!({})),
    ] {
        let target = store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: name.to_owned(),
                kind,
                locator,
            })
            .await
            .expect("a target of a kind no probe takes");
        let message = refused(&mut runtime, &backend, target.id).await;
        assert!(message.contains(&probe_kind_refused(name)), "{message}");
    }
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
}

/// R1 (F3): a bound target, its last probe a failure recorded by another box.
async fn bound_and_probed_elsewhere(store: &MemStore, other: BoxId) -> Target {
    let target = ssh_target(store).await;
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

/// R1 (F3), D1: this box without an ssh client cannot probe, and says so; the shared target is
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
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
}

/// R1 (F3), D1: a helper this box cannot read is this box's failure: answered, not recorded on
/// the shared target.
#[tokio::test]
async fn a_missing_helper_here_is_answered_not_recorded() {
    let rig = Rig::new();
    let (store, other) = with_other_box();
    let backend = Backend::memory(store.clone());
    let before = bound_and_probed_elsewhere(&store, other).await;
    let mut runtime = rig
        .runtime()
        .with_ssh_helper(rig.scratch.path().join("no-such-htui"));

    let report = probed(&mut runtime, &backend, before.id).await;
    let why = report.outcome.expect_err("no helper here");
    let sentence = no_helper("\u{0}");
    let (head, tail) = sentence.split_once('\u{0}').expect("the detail's place");
    assert!(why.starts_with(head) && why.ends_with(tail), "{why}");
    let after = store.target(before.id).await.expect("the target");
    assert_eq!(after.probe_error, before.probe_error);
    assert_eq!(after.probed_by, Some(other));
    assert_eq!(after.probed_at, before.probed_at);
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
}
