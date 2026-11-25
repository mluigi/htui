//! MOD-131 M1 T4: the probe of an ssh target from this box (`htui_agent::ssh::probe`), driven
//! over the fake ssh CLI with a `helper` script standing in for this box's `htui`.
//!
//! The helper is uploaded for real (the fake's remote is a directory on this box), answers
//! `--version` and prints a canned `ChildProbeReport` for `child-probe`, after copying the input
//! it was given beside the rig. Each case pins which step refused, and from the fake's call log
//! that nothing past it ran: a platform mismatch uploads nothing.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use htui_agent::box_probe::child::{
    CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeInput, ChildProbeReport, lacks_git,
};
use htui_agent::docker::probe::{ChildProbe, ProbeRequest, record_probe};
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::host::{HelperBinary, SshHost};
use htui_agent::ssh::probe::{
    CANARY, RemotePlatform, login_command, login_hints_for, platform, probe_target,
};
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{
    SshDest, SshLocator, login_shell_not_posix, remote_platform_mismatch, ssh_forwarding_refused,
    ssh_helper_cannot_run, ssh_not_linux, ssh_probe_output_unreadable,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, BoxId, BoxProbe, BoxRow, NewRemoteBox, NewTarget, OsFamily,
    ProbedTool, TargetBinding, TargetId, TargetKind, Transport,
};
use htui_core::store::{MemStore, WriteStore};
use serde_json::json;

use crate::write_executable::write_executable;

const HOST: &str = "devbox";
const ARCH: &str = std::env::consts::ARCH;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 24, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
}

/// An architecture this build is not.
fn foreign_arch() -> &'static str {
    if ARCH == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    }
}

fn agent(name: &str) -> Agent {
    Agent {
        id: AgentId::new(),
        name: name.to_owned(),
        transport: Transport::Acp,
        launch: json!({ "command": "x", "args": [], "env": {} }),
        models: Vec::new(),
        default_model: None,
        billing: Billing::Subscription,
        enabled: true,
        settings: json!({}),
        created_at: now(),
        updated_at: now(),
    }
}

/// A row the child would report for `agent` on `child`, its snapshot's status `status`.
fn row(agent: &Agent, child: BoxId, status: &str) -> AgentBox {
    AgentBox {
        agent_id: agent.id,
        box_id: child,
        enabled: status == "ready",
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/local/bin/x".to_owned()),
        probed_at: Some(now()),
        quota: None,
        quota_at: None,
        updated_at: now(),
        probe: Some(json!({ "status": status })),
    }
}

fn tool(name: &str) -> ProbedTool {
    ProbedTool {
        name: name.to_owned(),
        version: "2.0".to_owned(),
        path: format!("/usr/bin/{name}"),
    }
}

fn report(child: BoxId, tools: &[&str], agents: Vec<ChildAgentOutcome>) -> ChildProbeReport {
    ChildProbeReport {
        protocol: CHILD_PROBE_PROTOCOL,
        os_family: OsFamily::Linux,
        arch: ARCH.to_owned(),
        htui_version: "9.9.9".to_owned(),
        spec_error: None,
        probe: BoxProbe {
            box_id: child,
            os_version: "Debian 12".to_owned(),
            cpu: "a remote CPU".to_owned(),
            ram_mb: Some(8192),
            gpu_present: false,
            gpu_vendor: None,
            tools: tools.iter().map(|name| tool(name)).collect(),
            probed_tags: vec!["git".to_owned()],
            htui_version: "9.9.9".to_owned(),
            spec_digest: "ab".repeat(32),
            probed_at: now(),
        },
        agents,
    }
}

/// A store with an `ssh` target on `HOST` bound to a remote box registered under the fixture
/// box; and that target's binding.
struct Bound {
    store: MemStore,
    binding: TargetBinding,
}

impl Bound {
    async fn new(locator: serde_json::Value) -> Self {
        let store = MemStore::demo();
        let target = store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: "devbox".to_owned(),
                kind: TargetKind::Ssh,
                locator,
            })
            .await
            .expect("the target is created");
        let attached = store
            .bind_remote_box(NewRemoteBox {
                id: BoxId::new(),
                owner: ids::BOX,
                hostname: "devbox".to_owned(),
                os_family: OsFamily::Linux,
                target: target.id,
            })
            .await
            .expect("the remote box is bound");
        let binding = TargetBinding {
            target: attached.target,
            bound: Some(attached.child),
            host: None,
        };
        Self { store, binding }
    }

    async fn devbox() -> Self {
        Self::new(json!({ "host": HOST })).await
    }

    fn child(&self) -> BoxId {
        self.binding.target.box_id.expect("bound")
    }
}

async fn box_row(store: &MemStore, id: BoxId) -> BoxRow {
    store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == id)
        .expect("the box is listed")
        .row
}

/// A fake ssh whose `HOST` is Linux on this box's architecture, and a helper script on this box.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeSsh,
    helper: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = FakeSsh::new(scratch.path().join("ssh"));
        fake.platform(HOST, "Linux", ARCH, "devbox.example");
        let helper = scratch.path().join("bin").join("htui");
        Self {
            scratch,
            fake,
            helper,
        }
    }

    fn cli(&self) -> SshCli {
        SshCli::at(self.fake.program()).with_control_dir(self.scratch.path().join("ctl"))
    }

    async fn host_over(&self, cli: SshCli) -> SshHost {
        let helper = HelperBinary::at(&self.helper)
            .await
            .expect("the fake helper hashes");
        SshHost::new(cli, ids::BOX, "probe-server", helper)
    }

    async fn host(&self) -> SshHost {
        self.host_over(self.cli()).await
    }

    fn input_copy(&self) -> PathBuf {
        self.scratch.path().join("input.json")
    }

    /// A helper that answers `--version` and prints `stdout` for `child-probe`, keeping its
    /// input.
    fn helper_printing(&self, stdout: &str) {
        let out = self.scratch.path().join("report.out");
        std::fs::write(&out, stdout).expect("write the canned output");
        write_executable(
            &self.helper,
            format!(
                "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe) cat \
                 >'{}'; cat '{}' ;;\n  *) exit 2 ;;\nesac\n",
                self.input_copy().display(),
                out.display()
            ),
        );
    }

    fn helper_reporting(&self, report: &ChildProbeReport) {
        self.helper_printing(&serde_json::to_string(report).expect("the report serialises"));
    }

    fn probe_scratch(&self) -> PathBuf {
        self.scratch.path().join("probe")
    }

    fn request<'a>(&self, bound: &'a Bound, agents: Vec<Agent>) -> ProbeRequest<'a> {
        ProbeRequest {
            binding: &bound.binding,
            spec_overlay: None,
            agents,
            existing: Vec::new(),
            scratch: self.probe_scratch(),
            now: now(),
        }
    }

    /// The calls whose command string runs the helper upload (`cat >`).
    fn uploads(&self) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|call| call.last().is_some_and(|cmd| cmd.contains("cat >")))
            .count()
    }

    /// What the probe left in its scratch directory: no forwarding directory, no scratch file.
    fn leftovers(&self) -> Vec<String> {
        match std::fs::read_dir(self.probe_scratch()) {
            Ok(entries) => entries
                .map(|entry| {
                    entry
                        .expect("an entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => panic!("read the probe's scratch: {err}"),
        }
    }
}

#[tokio::test]
async fn a_good_probe_answers_the_report_and_uploads_the_helper_once() {
    let rig = Rig::new();
    let bound = Bound::devbox().await;
    let expected = report(bound.child(), &["bash", "git"], Vec::new());
    rig.helper_reporting(&expected);
    let host = rig.host().await;

    let probe = probe_target(&host, &rig.request(&bound, Vec::new()))
        .await
        .expect("the probe succeeds");

    assert_eq!(
        probe,
        ChildProbe {
            image_digest: None,
            report: expected.clone(),
        }
    );
    let input: ChildProbeInput = serde_json::from_slice(
        &std::fs::read(rig.input_copy()).expect("the helper kept its input"),
    )
    .expect("the input parses");
    assert_eq!(input.protocol, CHILD_PROBE_PROTOCOL);
    assert_eq!(input.box_id, bound.child());
    assert_eq!(input.now, now());
    assert_eq!(rig.uploads(), 1, "{:?}", rig.fake.calls());
    let helper = rig.fake.home(HOST).join(host.helper().remote_path());
    assert_eq!(
        std::fs::read(&helper).expect("the helper is on the remote"),
        std::fs::read(&rig.helper).expect("the helper here")
    );

    // The forwarding check: one call with a `-R /tmp/htui-fwd-<token>.sock:<local>`, gone after.
    let calls = rig.fake.calls();
    let forwards: Vec<&String> = calls
        .iter()
        .filter_map(|call| {
            let at = call.iter().position(|arg| arg == "-R")?;
            call.get(at + 1)
        })
        .collect();
    assert_eq!(forwards.len(), 1, "{calls:?}");
    assert!(forwards[0].starts_with("/tmp/htui-fwd-"), "{}", forwards[0]);
    let local = Path::new(forwards[0].split_once(':').expect("remote:local").1);
    assert!(
        !local.exists(),
        "the local socket is gone: {}",
        local.display()
    );
    assert!(rig.leftovers().is_empty(), "{:?}", rig.leftovers());

    // A second probe finds the helper in place and uploads nothing.
    probe_target(&host, &rig.request(&bound, Vec::new()))
        .await
        .expect("the second probe succeeds");
    assert_eq!(rig.uploads(), 1, "{:?}", rig.fake.calls());
}

#[tokio::test]
async fn platform_answers_the_remote_os_arch_and_hostname() {
    let rig = Rig::new();
    let bound = Bound::devbox().await;
    rig.helper_printing("{}");
    let host = rig.host().await;

    let answer = platform(&host, &bound.binding)
        .await
        .expect("a Linux remote");

    assert_eq!(
        answer,
        RemotePlatform {
            os: "Linux".to_owned(),
            arch: ARCH.to_owned(),
            hostname: "devbox.example".to_owned(),
        }
    );
    assert_eq!(
        rig.fake.calls().len(),
        1,
        "one exec: {:?}",
        rig.fake.calls()
    );
}

#[tokio::test]
async fn a_platform_mismatch_is_refused_before_any_upload() {
    let bound = Bound::devbox().await;
    let here = format!("Linux {ARCH}");
    for (os, arch) in [("Darwin", ARCH), ("Linux", foreign_arch())] {
        let rig = Rig::new();
        rig.fake.platform(HOST, os, arch, "far");
        rig.helper_reporting(&report(bound.child(), &["git"], Vec::new()));
        let host = rig.host().await;

        let said = probe_target(&host, &rig.request(&bound, Vec::new()))
            .await
            .expect_err("a mismatch is refused");

        assert_eq!(
            said,
            remote_platform_mismatch("devbox", &format!("{os} {arch}"), &here)
        );
        assert_eq!(
            platform(&host, &bound.binding).await.expect_err("refused"),
            said
        );
        assert_eq!(rig.uploads(), 0, "{:?}", rig.fake.calls());
    }
}

#[tokio::test]
async fn a_login_shell_that_mangles_the_canary_is_not_posix() {
    let rig = Rig::new();
    let bound = Bound::devbox().await;
    rig.helper_reporting(&report(bound.child(), &["git"], Vec::new()));
    // A login shell that answers the canary's printf with its quoting lost.
    let mangler = rig.scratch.path().join("mangling-ssh");
    write_executable(
        &mangler,
        format!(
            "#!/bin/sh\nfor last do :; done\ncase $last in\n  *'$d `e`'*) printf '%s' 'ab c  \
             f'; exit 0 ;;\nesac\nexec '{}' \"$@\"\n",
            rig.fake.program().display()
        ),
    );
    let host = rig
        .host_over(SshCli::at(&mangler).with_control_dir(rig.scratch.path().join("ctl")))
        .await;

    let said = probe_target(&host, &rig.request(&bound, Vec::new()))
        .await
        .expect_err("refused");

    assert_eq!(said, login_shell_not_posix(&dest()));
    assert_eq!(rig.uploads(), 0, "{:?}", rig.fake.calls());
}

#[tokio::test]
async fn the_canary_comes_back_unchanged_through_the_fake() {
    // The fake's login shell is sh: the canary of a good probe must be what it sent.
    let rig = Rig::new();
    let bound = Bound::devbox().await;
    rig.helper_reporting(&report(bound.child(), &["git"], Vec::new()));
    probe_target(&rig.host().await, &rig.request(&bound, Vec::new()))
        .await
        .expect("the probe succeeds");
    let quoted = htui_agent::shell::quote(CANARY);
    let calls = rig.fake.calls();
    assert!(
        calls
            .iter()
            .any(|call| call.last().is_some_and(|cmd| cmd.contains(&quoted))),
        "{calls:?}"
    );
}

#[tokio::test]
async fn a_helper_whose_version_fails_cannot_run() {
    let rig = Rig::new();
    let bound = Bound::devbox().await;
    write_executable(
        &rig.helper,
        "#!/bin/sh\necho 'htui: /lib/libc.so.6: version GLIBC_2.99 not found' >&2\nexit 1\n",
    );
    let host = rig.host().await;

    let said = probe_target(&host, &rig.request(&bound, Vec::new()))
        .await
        .expect_err("refused");

    assert_eq!(
        said,
        ssh_helper_cannot_run(
            &dest(),
            "htui: /lib/libc.so.6: version GLIBC_2.99 not found"
        )
    );
}

#[tokio::test]
async fn refused_forwarding_is_named_and_leaves_no_local_directory() {
    let rig = Rig::new();
    let bound = Bound::devbox().await;
    rig.helper_reporting(&report(bound.child(), &["git"], Vec::new()));
    rig.fake.refuse_forwarding(HOST);
    let host = rig.host().await;

    let said = probe_target(&host, &rig.request(&bound, Vec::new()))
        .await
        .expect_err("refused");

    assert_eq!(said, ssh_forwarding_refused(&dest()));
    assert!(said.contains("AllowStreamLocalForwarding"), "{said}");
    assert!(rig.leftovers().is_empty(), "{:?}", rig.leftovers());
    let child_probes = rig
        .fake
        .calls()
        .iter()
        .filter(|call| call.last().is_some_and(|cmd| cmd.contains("child-probe")))
        .count();
    assert_eq!(child_probes, 0, "nothing runs past the refusal");
}

#[tokio::test]
async fn reports_are_refused_as_dockers_are() {
    let bound = Bound::devbox().await;
    let place = dest().to_string();
    let other = BoxId::new();
    let mut macos = report(bound.child(), &["git"], Vec::new());
    macos.os_family = OsFamily::Macos;
    let cases = [
        (
            report(bound.child(), &["bash"], Vec::new()),
            lacks_git(&place),
        ),
        (
            report(other, &["git"], Vec::new()),
            ssh_probe_output_unreadable(
                &dest(),
                &format!(
                    "it reports box {other}, and the target's box is {}",
                    bound.child()
                ),
            ),
        ),
        (
            macos,
            format!("{} (the probe in {place} reports macos)", ssh_not_linux()),
        ),
    ];
    for (canned, expected) in cases {
        let rig = Rig::new();
        rig.helper_reporting(&canned);
        let said = probe_target(&rig.host().await, &rig.request(&bound, Vec::new()))
            .await
            .expect_err("refused");
        assert_eq!(said, expected);
    }
    assert_eq!(
        lacks_git(&place),
        "devbox has no git on its PATH: a run prepares its clone with git"
    );
}

#[tokio::test]
async fn an_unbound_target_is_refused_before_any_call() {
    let rig = Rig::new();
    let mut bound = Bound::devbox().await;
    bound.binding.target.box_id = None;
    rig.helper_printing("{}");
    let said = probe_target(&rig.host().await, &rig.request(&bound, Vec::new()))
        .await
        .expect_err("refused");
    assert_eq!(said, htui_core::model::target_not_bound("devbox"));
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
}

#[tokio::test]
async fn record_probe_of_an_ssh_target_writes_rows_then_the_probe_without_a_digest() {
    let bound = Bound::devbox().await;
    let ready = agent("first");
    let locked = agent("second");
    let agents = vec![ready.clone(), locked.clone()];
    for agent in &agents {
        bound
            .store
            .upsert_agent(agent, None)
            .await
            .expect("the agent is registered");
    }
    let outcome = Ok(ChildProbe {
        image_digest: None,
        report: report(
            bound.child(),
            &["bash", "git"],
            vec![
                ChildAgentOutcome::Row(row(&ready, bound.child(), "ready")),
                ChildAgentOutcome::Row(row(&locked, bound.child(), "unauthenticated")),
            ],
        ),
    });
    let locator = SshLocator::of(&bound.binding.target).expect("an ssh locator");
    let at = now();

    let summary = record_probe(
        &bound.store,
        ids::BOX,
        &bound.binding,
        &outcome,
        at,
        |rows| login_hints_for(Path::new("ssh"), &locator, rows, &agents),
    )
    .await
    .expect("recorded");

    assert_eq!(summary.agents_written, 2);
    assert_eq!(summary.target.probed_at, Some(at));
    assert_eq!(summary.target.probed_by, Some(ids::BOX));
    assert_eq!(summary.target.image_digest, None);
    assert_eq!(summary.target.probe_error, None);
    let child = box_row(&bound.store, bound.child()).await;
    assert_eq!(child.os_family, Some(OsFamily::Linux));
    assert_eq!(child.arch, ARCH);
    let rows = bound
        .store
        .agent_boxes(bound.child())
        .await
        .expect("agents on the remote box");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(summary.login.len(), 1, "{:?}", summary.login);
    assert_eq!(summary.login[0].agent, locked.id);
    assert_eq!(summary.login[0].agent_name, "second");
    assert_eq!(summary.login[0].command, "ssh -t -- devbox");
}

#[tokio::test]
async fn login_hints_name_the_port_and_user_when_set() {
    let child = BoxId::new();
    let ready = agent("first");
    let locked = agent("second");
    let rows = vec![
        row(&ready, child, "ready"),
        row(&locked, child, "unauthenticated"),
    ];
    let agents = vec![ready, locked.clone()];
    let program = Path::new("/opt/my ssh/ssh");

    let bare = SshLocator::new(HOST, None, None).expect("a locator");
    let hints = login_hints_for(program, &bare, &rows, &agents);
    assert_eq!(hints.len(), 1, "{hints:?}");
    assert_eq!(hints[0].agent, locked.id);
    assert_eq!(hints[0].command, "'/opt/my ssh/ssh' -t -- devbox");
    assert_eq!(hints[0].command, login_command(program, &bare));

    let full = SshLocator::new("dev box.example", Some("dev.ops"), Some(2222));
    assert!(full.is_err(), "a host with a space is refused");
    assert!(
        SshLocator::new("dev.example", Some("o'neil"), Some(2222)).is_err(),
        "a user with a quote is refused"
    );
    let full = SshLocator::new("dev.example", Some("dev.ops"), Some(2222)).expect("a locator");
    let hints = login_hints_for(Path::new("ssh"), &full, &rows, &agents);
    assert_eq!(hints.len(), 1, "{hints:?}");
    assert_eq!(hints[0].command, "ssh -t -p 2222 -l dev.ops -- dev.example");
}

/// The agent worker spawns the probe (T5), so its future must be `Send`.
#[tokio::test]
async fn the_probe_future_is_send() {
    fn send<T: Send>(_: &T) {}
    let rig = Rig::new();
    let bound = Bound::devbox().await;
    rig.helper_printing("{}");
    let host = rig.host().await;
    let request = rig.request(&bound, Vec::new());
    let probe = probe_target(&host, &request);
    send(&probe);
    let platform = platform(&host, &bound.binding);
    send(&platform);
}
