//! MOD-131 M3 T6: the probe of an ssh_docker target from this box
//! (`htui_agent::ssh::docker_probe`), over the fake ssh with the fake docker on the fake remote's
//! `PATH` (`FakeSsh::docker`).
//!
//! Two helpers stand in for this box's `htui`: a script here, uploaded to the fake remote for
//! the machine step, and the fake docker's `helper`, which an exec of `HELPER_PATH` runs inside
//! the probe container for the image step. Each prints a canned `ChildProbeReport` for
//! `child-probe` after keeping the input it was given, so a case reads which box each step
//! probed and with which agents.
//!
//! The fake ssh's call log holds every call of both steps, docker's included, in the order they
//! were made; the fake docker's holds the docker calls alone.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use htui_agent::box_probe::child::{
    CHILD_PROBE_PROTOCOL, ChildAgentOutcome, ChildProbeInput, ChildProbeReport,
};
use htui_agent::docker::probe::{ChildProbe, ProbeRequest};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{HELPER_PATH, docker_failed, helper_cannot_run, home_volume};
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::docker::SshDockerLocator;
use htui_agent::ssh::docker_probe::{SshDockerProbe, login_command, login_hints_for, probe_target};
use htui_agent::ssh::host::{HelperBinary, SshHost};
use htui_agent::ssh::probe::CANARY;
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{
    SshDest, remote_platform_mismatch, ssh_docker_no_cli, ssh_docker_user_namespace,
    ssh_forwarding_refused,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    Agent, AgentBox, AgentId, Billing, BoxId, BoxProbe, OsFamily, ProbedTool, Target,
    TargetBinding, TargetId, TargetKind, Transport, target_not_bound,
};
use serde_json::json;
use uuid::Uuid;

use crate::write_executable::write_executable;

const HOST: &str = "h";
const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ARCH: &str = std::env::consts::ARCH;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 25, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

fn machine() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0x3a))
}

fn container() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0xc0))
}

fn target_id() -> TargetId {
    TargetId::from_uuid(Uuid::from_u128(0x7))
}

fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
}

/// The ssh_docker target on `HOST` from `IMAGE`, its container box `bound`.
fn binding(bound: Option<BoxId>) -> TargetBinding {
    TargetBinding {
        target: Target {
            id: target_id(),
            name: "remote-dev".to_owned(),
            kind: TargetKind::SshDocker,
            locator: json!({ "host": HOST, "image": IMAGE }),
            box_id: bound,
            probed_at: None,
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: now(),
            updated_at: now(),
        },
        bound: None,
        host: None,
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

/// A helper script that answers `--version` and, for `child-probe`, keeps its input in `input`
/// and prints `report`.
fn helper_script(input: &Path, report: &ChildProbeReport, out: &Path) -> String {
    std::fs::write(
        out,
        serde_json::to_string(report).expect("the report serialises"),
    )
    .expect("write the canned output");
    format!(
        "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9' ;;\n  child-probe) cat >'{}'; \
         cat '{}' ;;\n  *) exit 2 ;;\nesac\n",
        input.display(),
        out.display()
    )
}

/// A fake ssh in a short scratch directory under `/tmp` whose host `h` is Linux on this box's
/// architecture with the fake docker first on its `PATH` and `IMAGE` present; the machine's
/// helper on this box, reporting the machine, and the image's helper, reporting the container.
struct Rig {
    scratch: tempfile::TempDir,
    ssh: FakeSsh,
    docker: FakeDocker,
    helper: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let rig = Self::bare();
        rig.ssh.docker(HOST, &rig.docker.program());
        rig
    }

    /// [`Rig::new`] without the fake docker on `h`'s `PATH`.
    fn bare() -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("s")
            .tempdir_in("/tmp")
            .expect("scratch");
        let ssh = FakeSsh::new(scratch.path().join("f"));
        ssh.platform(HOST, "Linux", ARCH, "machine.example");
        let docker = FakeDocker::new(scratch.path().join("d"));
        docker.add_image(IMAGE, DIGEST);
        let rig = Self {
            helper: scratch.path().join("b").join("htui"),
            scratch,
            ssh,
            docker,
        };
        std::fs::create_dir_all(rig.scratch.path().join("b")).expect("the helper's directory");
        rig.machine_reports(&report(machine(), &["bash", "git"], Vec::new()));
        rig.container_reports(&report(container(), &["git"], Vec::new()));
        rig
    }

    fn path(&self, name: &str) -> PathBuf {
        self.scratch.path().join(name)
    }

    fn machine_reports(&self, report: &ChildProbeReport) {
        write_executable(
            &self.helper,
            helper_script(&self.path("machine.in"), report, &self.path("machine.out")),
        );
    }

    fn container_reports(&self, report: &ChildProbeReport) {
        self.docker.helper(&helper_script(
            &self.path("container.in"),
            report,
            &self.path("container.out"),
        ));
    }

    fn cli(&self) -> SshCli {
        SshCli::at(self.ssh.program()).with_control_dir(self.path("c"))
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

    fn request<'a>(&self, binding: &'a TargetBinding, agents: Vec<Agent>) -> ProbeRequest<'a> {
        ProbeRequest {
            binding,
            spec_overlay: None,
            agents,
            existing: Vec::new(),
            scratch: self.path("p"),
            now: now(),
        }
    }

    fn input(&self, name: &str) -> ChildProbeInput {
        serde_json::from_slice(&std::fs::read(self.path(name)).expect("the helper kept its input"))
            .expect("the input parses")
    }

    /// `h`'s home, as its `$HOME` names it.
    fn home(&self) -> String {
        std::fs::create_dir_all(self.ssh.home(HOST)).expect("the fake home");
        std::fs::canonicalize(self.ssh.home(HOST))
            .expect("the home")
            .to_str()
            .expect("utf-8")
            .to_owned()
    }

    /// Each ssh call as the step it is, in order, the calls of no step left out.
    fn steps(&self) -> Vec<String> {
        let quoted = htui_agent::shell::quote(CANARY);
        self.ssh
            .calls()
            .iter()
            .filter_map(|call| {
                let cmd = call.last().map_or("", String::as_str);
                let step = if cmd.contains("htui-docker") {
                    "docker"
                } else if call.iter().any(|arg| arg == "-R") {
                    "forwarding"
                } else if cmd.contains("uname -s") {
                    "platform"
                } else if cmd.contains(&quoted) {
                    "canary"
                } else if cmd.contains("cat >") {
                    "upload"
                } else if cmd.contains("id -u") {
                    "identity"
                } else if cmd.contains("child-probe") {
                    "child-probe"
                } else if cmd.contains("--version") {
                    "version"
                } else {
                    return None;
                };
                Some(step.to_owned())
            })
            .collect()
    }

    /// Each docker call as its subcommand: one word, two for `image`, `volume` and `container`,
    /// and an exec's command after the container.
    fn docker_steps(&self) -> Vec<String> {
        self.docker
            .calls()
            .iter()
            .map(|call| match call.first().map(String::as_str) {
                Some(group @ ("image" | "volume" | "container")) => {
                    format!("{group} {}", call.get(1).map_or("", String::as_str))
                }
                Some("exec") if call.iter().any(|arg| arg == "chown") => "exec chown".to_owned(),
                Some("exec") => {
                    let verb = call
                        .iter()
                        .position(|arg| arg == HELPER_PATH)
                        .and_then(|at| call.get(at + 1))
                        .map_or("?", String::as_str);
                    format!("exec {verb}")
                }
                Some(first) => first.to_owned(),
                None => String::new(),
            })
            .collect()
    }

    /// The name the probe's `run -d --name <name>` gave its container.
    fn probe_container(&self) -> String {
        self.run_call()
            .iter()
            .skip_while(|arg| *arg != "--name")
            .nth(1)
            .cloned()
            .expect("the probe named its container")
    }

    fn run_call(&self) -> Vec<String> {
        self.docker
            .calls()
            .into_iter()
            .find(|call| call.first().map(String::as_str) == Some("run"))
            .expect("the probe created its container")
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// The image step's docker calls when the image is present.
fn image_step() -> Vec<String> {
    strings(&[
        "info",
        "image inspect",
        "volume create",
        "run",
        "exec chown",
        "exec --version",
        "exec child-probe",
        "rm",
    ])
}

/// `id -<flag>` of this process: the fake remote's login is this box's user.
fn id(flag: &str) -> String {
    let out = std::process::Command::new("id")
        .arg(flag)
        .output()
        .expect("id runs");
    String::from_utf8(out.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

#[tokio::test]
async fn a_good_probe_runs_the_machine_step_then_the_image_step() {
    let rig = Rig::new();
    let ready = agent("first");
    let in_image = report(
        container(),
        &["bash", "git"],
        vec![ChildAgentOutcome::Row(row(&ready, container(), "ready"))],
    );
    rig.container_reports(&in_image);
    let on_machine = report(machine(), &["bash", "git"], Vec::new());
    let bound = binding(Some(container()));
    let host = rig.host().await;

    let probe = probe_target(&host, &rig.request(&bound, vec![ready.clone()]), machine())
        .await
        .expect("the probe succeeds");

    assert_eq!(
        probe,
        SshDockerProbe {
            machine: ChildProbe {
                image_digest: None,
                report: on_machine,
            },
            container: ChildProbe {
                image_digest: Some(DIGEST.to_owned()),
                report: in_image,
            },
        }
    );
    let mut want = strings(&[
        "platform",
        "canary",
        "upload",
        "version",
        "forwarding",
        "child-probe",
        "identity",
    ]);
    want.extend(std::iter::repeat_n("docker".to_owned(), image_step().len()));
    assert_eq!(rig.steps(), want, "{:?}", rig.ssh.calls());
    assert_eq!(rig.docker_steps(), image_step(), "{:?}", rig.docker.calls());

    // The machine step probes the machine with no agent; the image step the container with them.
    let on_machine = rig.input("machine.in");
    assert_eq!(on_machine.box_id, machine());
    assert!(on_machine.agents.is_empty(), "{:?}", on_machine.agents);
    assert!(on_machine.existing.is_empty(), "{:?}", on_machine.existing);
    let in_image = rig.input("container.in");
    assert_eq!(in_image.box_id, container());
    assert_eq!(in_image.agents, vec![ready]);
    assert_eq!(in_image.now, now());

    // The probe container binds the uploaded helper and runs as the remote login.
    let run = rig.run_call();
    let helper = format!("{}/{}", rig.home(), host.helper().remote_path());
    let bind = format!("type=bind,src={helper},dst={HELPER_PATH},readonly");
    assert!(run.contains(&bind), "{run:?}");
    let user = format!("{}:{}", id("-u"), id("-g"));
    assert!(
        run.windows(2)
            .any(|pair| pair[0] == "--user" && pair[1] == user),
        "{run:?}"
    );
    assert!(run.contains(&DIGEST.to_owned()), "{run:?}");
    assert_eq!(rig.docker.status(&rig.probe_container()), None);
    assert_eq!(
        rig.docker.volumes(),
        vec![home_volume(target_id())],
        "the target's home volume stays"
    );
}

#[tokio::test]
async fn an_absent_image_is_pulled_on_the_remote() {
    let rig = Rig::new();
    let other = "example/other:2";
    rig.docker.pullable(other, DIGEST);
    let mut bound = binding(Some(container()));
    bound.target.locator = json!({ "host": HOST, "image": other });
    let host = rig.host().await;

    let probe = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect("the probe succeeds");

    assert_eq!(probe.container.image_digest.as_deref(), Some(DIGEST));
    let mut want = strings(&["info", "image inspect", "pull", "image inspect"]);
    want.extend(image_step().into_iter().skip(2));
    assert_eq!(rig.docker_steps(), want, "{:?}", rig.docker.calls());
}

#[tokio::test]
async fn an_unbound_target_is_refused_before_any_call() {
    let rig = Rig::new();
    let bound = binding(None);
    let host = rig.host().await;

    let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect_err("refused");

    assert_eq!(said, target_not_bound("remote-dev"));
    assert!(rig.ssh.calls().is_empty(), "{:?}", rig.ssh.calls());
}

#[tokio::test]
async fn a_platform_mismatch_is_refused_before_any_upload_or_docker_call() {
    let bound = binding(Some(container()));
    let here = format!("Linux {ARCH}");
    let foreign = if ARCH == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    };
    for (os, arch) in [("Darwin", ARCH), ("Linux", foreign)] {
        let rig = Rig::new();
        rig.ssh.platform(HOST, os, arch, "far");
        let host = rig.host().await;

        let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
            .await
            .expect_err("a mismatch is refused");

        assert_eq!(
            said,
            remote_platform_mismatch("remote-dev", &format!("{os} {arch}"), &here)
        );
        assert_eq!(rig.steps(), strings(&["platform"]), "{:?}", rig.ssh.calls());
        assert!(rig.docker.calls().is_empty(), "{:?}", rig.docker.calls());
    }
}

#[tokio::test]
async fn a_remote_that_will_not_forward_is_refused_before_docker() {
    let rig = Rig::new();
    rig.ssh.refuse_forwarding(HOST);
    let bound = binding(Some(container()));
    let host = rig.host().await;

    let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect_err("refused");

    assert_eq!(said, ssh_forwarding_refused(&dest()));
    assert!(rig.docker.calls().is_empty(), "{:?}", rig.docker.calls());
}

#[tokio::test]
async fn a_rootless_or_userns_daemon_is_refused_after_info() {
    for kind in ["rootless", "userns"] {
        let rig = Rig::new();
        rig.docker.user_namespace(kind);
        let bound = binding(Some(container()));
        let host = rig.host().await;

        let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
            .await
            .expect_err("refused");

        assert_eq!(said, ssh_docker_user_namespace(&dest()), "{kind}");
        assert_eq!(rig.docker_steps(), strings(&["info"]), "{kind}");
    }
}

#[tokio::test]
async fn an_info_that_fails_or_is_not_an_array_is_refused() {
    let rig = Rig::new();
    rig.docker.fail_next("info", 1, "info went wrong\n");
    let bound = binding(Some(container()));
    let host = rig.host().await;

    let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect_err("refused");

    assert_eq!(said, docker_failed("info", "info went wrong"));
    assert_eq!(rig.docker_steps(), strings(&["info"]));

    // An exit 0 that prints no array is no answer.
    rig.docker.fail_next("info", 0, "");
    let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect_err("refused");
    assert!(said.starts_with("docker info failed: "), "{said}");
    assert!(said.contains("not a JSON array"), "{said}");
    assert_eq!(rig.docker_steps(), strings(&["info", "info"]));
}

#[tokio::test]
async fn a_remote_without_docker_is_no_cli_there() {
    let rig = Rig::bare();
    // Only the docker calls run under a PATH without any `docker` (this box may have one).
    let bin = rig.path("nodocker");
    std::fs::create_dir_all(&bin).expect("bin");
    for tool in [
        "sh", "dirname", "mkdir", "sed", "mv", "rm", "cat", "ln", "setsid", "sleep",
    ] {
        let found = on_path(tool).unwrap_or_else(|| panic!("{tool} on PATH"));
        std::os::unix::fs::symlink(found, bin.join(tool)).expect("link the tool");
    }
    let wrapper = rig.path("ssh-nodocker");
    write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\nfor last do :; done\ncase $last in\n  *htui-docker*) PATH='{}' ;;\n\
             esac\nexec '{}' \"$@\"\n",
            bin.display(),
            rig.ssh.program().display()
        ),
    );
    let host = rig
        .host_over(SshCli::at(&wrapper).with_control_dir(rig.path("c")))
        .await;
    let bound = binding(Some(container()));

    let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect_err("refused");

    assert_eq!(said, ssh_docker_no_cli(&dest()));
    assert_eq!(rig.steps().last().map(String::as_str), Some("docker"));
}

#[tokio::test]
async fn a_helper_that_cannot_run_in_the_image_names_it_and_removes_the_container() {
    let rig = Rig::new();
    rig.docker.helper(
        "#!/bin/sh\necho 'htui: /lib/libc.so.6: version GLIBC_2.99 not found' >&2\nexit 1\n",
    );
    let bound = binding(Some(container()));
    let host = rig.host().await;

    let said = probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect_err("refused");

    assert_eq!(
        said,
        helper_cannot_run(IMAGE, "htui: /lib/libc.so.6: version GLIBC_2.99 not found")
    );
    let mut want = image_step();
    want.retain(|step| step != "exec child-probe");
    assert_eq!(rig.docker_steps(), want, "{:?}", rig.docker.calls());
    assert_eq!(rig.docker.status(&rig.probe_container()), None);
}

#[tokio::test]
async fn a_container_report_of_another_box_still_removes_the_container() {
    let rig = Rig::new();
    rig.container_reports(&report(machine(), &["git"], Vec::new()));
    let bound = binding(Some(container()));
    let host = rig.host().await;

    probe_target(&host, &rig.request(&bound, Vec::new()), machine())
        .await
        .expect_err("a report of another box is refused");

    assert_eq!(rig.docker_steps(), image_step(), "{:?}", rig.docker.calls());
    assert_eq!(rig.docker.status(&rig.probe_container()), None);
}

#[test]
fn the_login_command_runs_the_image_on_the_remote_as_the_login() {
    let locator = SshDockerLocator::new(HOST, Some("dev"), Some(2222), IMAGE).expect("a locator");
    let target = target_id();
    assert_eq!(
        login_command(Path::new("ssh"), &locator, target),
        format!(
            "ssh -t -p 2222 -l dev -- h 'docker run --rm -it --user \"$(id -u):$(id -g)\" -e \
             HOME=/home/htui -v htui-home-{target}:/home/htui --entrypoint sh example/dev:1 -l'"
        )
    );
    let bare = SshDockerLocator::new(HOST, None, None, "my image").expect("a locator");
    assert_eq!(
        login_command(Path::new("/usr/bin/ssh"), &bare, target),
        format!(
            "/usr/bin/ssh -t -- h 'docker run --rm -it --user \"$(id -u):$(id -g)\" -e \
             HOME=/home/htui -v htui-home-{target}:/home/htui --entrypoint sh '\\''my image'\\'' \
             -l'"
        )
    );
}

#[test]
fn login_hints_name_each_unauthenticated_agent_with_the_command() {
    let locator = SshDockerLocator::new(HOST, Some("dev"), Some(2222), IMAGE).expect("a locator");
    let (out, ready) = (agent("first"), agent("second"));
    let rows = [
        row(&out, container(), "unauthenticated"),
        row(&ready, container(), "ready"),
    ];
    let hints = login_hints_for(
        Path::new("ssh"),
        &locator,
        target_id(),
        &rows,
        &[out.clone(), ready],
    );
    assert_eq!(hints.len(), 1, "{hints:?}");
    assert_eq!(hints[0].agent, out.id);
    assert_eq!(hints[0].agent_name, "first");
    assert_eq!(
        hints[0].command,
        login_command(Path::new("ssh"), &locator, target_id())
    );
}

/// `name` in a directory of `PATH`, absolute.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}
