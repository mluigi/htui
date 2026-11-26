//! MOD-131 M3 T1: the docker CLI over ssh (`htui_agent::docker::cli::DockerCli::over_ssh`,
//! `htui_agent::ssh::remote_docker`), driven over the fake ssh CLI with the fake docker CLI on
//! the fake remote's `PATH` (`FakeSsh::docker`).
//!
//! Every docker call crosses the fake ssh as one `-- h <command string>` through the shared
//! master's options, and reaches the fake docker with its argv unchanged, so these cases
//! exercise the real remote wrapper, the real transport classification and MOD-44's container
//! host and channel without an sshd or a docker daemon.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use htui_agent::docker::channel::{DockerChannel, KILL_TIMEOUT};
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{RUN_ROOT, container_gone, run_name};
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::remote_docker::{
    DOCKER_RUNS, REMOTE_DOCKER_WRAPPER, remote_docker_command, transport_failure,
};
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{
    SshDest, ssh_auth_refused, ssh_docker_compose_refused, ssh_docker_daemon_unreachable,
    ssh_docker_no_cli, ssh_docker_permission_denied, ssh_host_key_unknown, ssh_link_lost,
    ssh_unreachable,
};
use htui_agent::target_channel::{
    ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel,
};
use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId, TargetKind};
use serde_json::json;
use uuid::Uuid;

const SHORT: Duration = Duration::from_secs(60);
const HOST: &str = "h";
const CTR: &str = "htui-run-test";
const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SERVER: &str = "0123456789abcdef";
const USER: HostUser = HostUser {
    uid: 1000,
    gid: 1001,
};

fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn spec(argv: &[&str]) -> ExecSpec {
    ExecSpec {
        verb: "probe",
        argv: strings(argv),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SHORT,
    }
}

fn probed() -> TargetBinding {
    let now = Utc::now();
    TargetBinding {
        target: Target {
            id: TargetId::from_uuid(Uuid::from_u128(0x7)),
            name: "remote-image".to_owned(),
            kind: TargetKind::SshDocker,
            locator: json!({ "host": HOST, "image": IMAGE }),
            box_id: None,
            probed_at: Some(now),
            probed_by: None,
            probe_error: None,
            image_digest: Some(DIGEST.to_owned()),
            retired_at: None,
            created_at: now,
            updated_at: now,
        },
        bound: None,
        host: None,
    }
}

/// A fake ssh whose host `h` has the fake docker first on its `PATH`, the probed image present,
/// and a control directory of the test's own.
struct Rig {
    scratch: tempfile::TempDir,
    ssh: FakeSsh,
    docker: FakeDocker,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let ssh = FakeSsh::new(scratch.path().join("ssh"));
        let docker = FakeDocker::new(scratch.path().join("docker"));
        docker.add_image(IMAGE, DIGEST);
        ssh.docker(HOST, &docker.program());
        Self {
            scratch,
            ssh,
            docker,
        }
    }

    fn scratch(&self) -> &Path {
        self.scratch.path()
    }

    fn ssh_cli(&self) -> SshCli {
        SshCli::at(self.ssh.program()).with_control_dir(self.scratch().join("ctl"))
    }

    fn cli(&self) -> DockerCli {
        DockerCli::over_ssh(self.ssh_cli(), dest())
    }

    fn host(&self) -> DockerHost {
        DockerHost::new(
            self.cli(),
            BoxId::from_uuid(Uuid::from_u128(0xa)),
            SERVER,
            USER,
            self.scratch().join("bin").join("htui"),
        )
    }

    /// A channel into `CTR`, made running in the fake.
    fn channel(&self) -> DockerChannel {
        self.docker.set_status(CTR, "running");
        DockerChannel::new(self.cli(), CTR.to_owned(), RUN_ROOT.to_owned())
    }

    async fn ps(&self) -> Result<ExecOutput, ChannelError> {
        self.cli().run("ps", &strings(&["ps", "-a"]), SHORT).await
    }

    /// The token of the last exec the channel made through its wrapper, from the docker argv.
    fn last_token(&self) -> String {
        let calls = self.docker.calls();
        let exec = calls
            .iter()
            .rev()
            .find(|call| call.iter().any(|arg| arg == "htui-exec"))
            .expect("an exec through the wrapper");
        let at = exec
            .iter()
            .position(|arg| arg == "htui-exec")
            .expect("htui-exec");
        exec[at + 1].clone()
    }

    /// Whether the kill exec for `token` reached the fake docker (its script as the fake ssh
    /// passed it on).
    fn killed(&self, token: &str) -> bool {
        self.docker.calls().iter().any(|call| {
            call.len() == 7
                && call[..4] == strings(&["exec", CTR, "sh", "-c"])[..]
                && call[5] == "htui-kill"
                && call[6] == token
        })
    }

    /// Runs the fake docker directly, as the remote would.
    fn docker_raw(&self, args: &[&str]) -> std::process::Output {
        std::process::Command::new(self.docker.program())
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run the fake docker")
    }
}

fn unreachable(answer: Result<ExecOutput, ChannelError>) -> String {
    match answer {
        Err(ChannelError::Unreachable(said)) => said,
        other => panic!("expected Unreachable, got {other:?}"),
    }
}

#[tokio::test]
async fn a_container_host_over_ssh_makes_execs_in_and_removes_a_run() {
    let rig = Rig::new();
    let host = rig.host();
    assert_eq!(host.cli().remote(), Some(&dest()));
    assert_eq!(host.cli().program(), Path::new("docker"));
    let run = RunId::from_uuid(Uuid::from_u128(0x101));
    let name = run_name(run);

    host.ensure_run(&probed(), run).await.expect("ensure");
    assert_eq!(rig.docker.status(&name).as_deref(), Some("running"));
    assert!(
        rig.docker.volumes().contains(&name),
        "{:?}",
        rig.docker.volumes()
    );

    let input = rig.scratch().join("in");
    std::fs::write(&input, b"skip-hello from stdin\n").expect("input");
    let output = rig.scratch().join("out");
    let cat = ExecSpec {
        verb: "cat",
        argv: strings(&["cat"]),
        stdin: StdinFrom::File {
            path: input,
            offset: 5,
        },
        stdout: StdoutTo::File {
            path: output.clone(),
            cap: 1024,
        },
        timeout: SHORT,
    };
    let out = host.channel(run).exec(&cat).await.expect("exec");
    assert_eq!(out.code, Some(0), "{out:?}");
    assert_eq!(out.stderr, "", "neither wrapper's line reaches the answer");
    assert_eq!(out.stdout_bytes, 17);
    assert_eq!(
        std::fs::read_to_string(&output).expect("the output"),
        "hello from stdin\n"
    );

    host.remove_run(run).await.expect("remove");
    assert_eq!(rig.docker.status(&name), None);
    assert!(!rig.docker.volumes().contains(&name));

    // One ssh call per docker call, each `-- h <command string>` through the shared master,
    // its command string the docker argv under the remote wrapper.
    let ssh_calls = rig.ssh.calls();
    let docker_calls = rig.docker.calls();
    assert_eq!(ssh_calls.len(), docker_calls.len(), "{ssh_calls:?}");
    assert!(
        docker_calls
            .iter()
            .any(|call| call.first().is_some_and(|verb| verb == "exec")
                && call.iter().any(|arg| arg == "-i")
                && call.last().is_some_and(|arg| arg == "cat")),
        "{docker_calls:?}"
    );
    // The fake ssh moved every `/tmp/htui-` the command named into its host's tmp; undone, the
    // docker argv is what the client sent.
    let moved = format!("{}/htui-", rig.ssh.tmp(HOST).display());
    for (ssh, docker) in ssh_calls.iter().zip(&docker_calls) {
        let sent: Vec<String> = docker
            .iter()
            .map(|arg| arg.replace(&moved, "/tmp/htui-"))
            .collect();
        let command = remote_docker_command(&sent);
        assert_eq!(*ssh, rig.ssh_cli().exec_argv(&dest(), &[], &command));
        assert_eq!(
            ssh[ssh.len() - 3..],
            ["--".to_owned(), HOST.to_owned(), command]
        );
        assert!(
            ssh.iter().any(|arg| arg == "ControlMaster=auto"),
            "through the master: {ssh:?}"
        );
    }
}

#[test]
fn the_remote_command_is_the_argv_under_the_wrapper() {
    assert_eq!(
        remote_docker_command(&strings(&["ps", "-a", "it's"])),
        format!(
            "sh -c '{}' htui-docker ps -a 'it'\\''s'",
            REMOTE_DOCKER_WRAPPER.replace('\'', "'\\''")
        )
    );
}

#[tokio::test]
async fn every_argument_reaches_the_remote_docker_unchanged() {
    let rig = Rig::new();
    let weird = "it's \"q\" $x `b` a  b\nnext\\";
    let out = rig
        .cli()
        .run("ps", &strings(&["ps", "--filter", weird]), SHORT)
        .await
        .expect("ps");
    assert_eq!(out.code, Some(0), "{out:?}");
    assert_eq!(
        rig.docker.calls().last(),
        Some(&strings(&["ps", "--filter", weird]))
    );
}

#[tokio::test]
async fn ssh_failures_are_their_m1_sentences() {
    let rig = Rig::new();

    rig.ssh.fail_next(
        HOST,
        255,
        "Warning: Permanently added 'h' to the list of known hosts.\nme@h: Permission denied (publickey).\n",
    );
    assert_eq!(unreachable(rig.ps().await), ssh_auth_refused(&dest()));

    rig.ssh.fail_next(
        HOST,
        255,
        "No ED25519 host key is known for h and you have requested strict checking.\nHost key verification failed.\n",
    );
    assert_eq!(unreachable(rig.ps().await), ssh_host_key_unknown(&dest()));

    rig.ssh.unreachable(HOST);
    assert_eq!(
        unreachable(rig.ps().await),
        ssh_unreachable(
            &dest(),
            "ssh: connect to host h port 22: Connection refused"
        )
    );
    assert!(
        rig.docker.calls().is_empty(),
        "no call reached the remote docker"
    );
}

/// A link lost once the wrapper had reached `docker` but before anything ran in a container:
/// ssh says nothing of its own, and the wrapper's [`DOCKER_RUNS`] line (and a login's line
/// before it) is not ssh's line to quote.
#[test]
fn a_link_lost_after_the_wrapper_reached_docker_quotes_no_wrapper_line() {
    for stderr in [
        format!("{DOCKER_RUNS}\n"),
        format!("stty: standard input: Inappropriate ioctl for device\n{DOCKER_RUNS}\n"),
    ] {
        match transport_failure(Some(255), &stderr, &dest()) {
            Some(ChannelError::Unreachable(why)) => {
                assert_eq!(why, ssh_unreachable(&dest(), ""), "{stderr:?}");
            }
            other => panic!("{stderr:?}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_remote_without_docker_is_no_cli_there() {
    let rig = Rig::new();
    // A host of its own, its PATH without any `docker` (this box may have one).
    let bin = rig.scratch().join("nodocker");
    std::fs::create_dir_all(&bin).expect("bin");
    for tool in [
        "sh", "dirname", "mkdir", "sed", "mv", "rm", "cat", "ln", "setsid", "sleep",
    ] {
        let found = on_path(tool).unwrap_or_else(|| panic!("{tool} on PATH"));
        std::os::unix::fs::symlink(found, bin.join(tool)).expect("link the tool");
    }
    let wrapper = rig.scratch().join("ssh-nodocker");
    crate::write_executable::write_executable(
        &wrapper,
        format!(
            "#!/bin/sh\nPATH='{}' exec '{}' \"$@\"\n",
            bin.display(),
            rig.ssh.program().display()
        ),
    );
    let other = SshDest {
        host: "bare".to_owned(),
        user: None,
        port: None,
    };
    let cli = DockerCli::over_ssh(
        SshCli::at(wrapper).with_control_dir(rig.scratch().join("ctl")),
        other.clone(),
    );
    let answer = cli.run("ps", &strings(&["ps"]), SHORT).await;
    assert_eq!(unreachable(answer), ssh_docker_no_cli(&other));
}

#[tokio::test]
async fn a_remote_daemon_that_is_down_or_refuses_the_login_is_its_sentence() {
    let rig = Rig::new();
    let line = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
    rig.docker.fail_next("ps", 1, &format!("{line}\n"));
    assert_eq!(
        unreachable(rig.ps().await),
        ssh_docker_daemon_unreachable(&dest(), line)
    );

    for said in [
        "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock: Get \"http://%2Fvar%2Frun%2Fdocker.sock/v1.47/containers/json\": dial unix /var/run/docker.sock: connect: permission denied\n",
        "Got permission denied while trying to connect to the docker API at unix:///var/run/docker.sock\n",
    ] {
        rig.docker.fail_next("ps", 1, said);
        assert_eq!(
            unreachable(rig.ps().await),
            ssh_docker_permission_denied(&dest()),
            "{said}"
        );
    }
}

#[tokio::test]
async fn dockers_own_answers_read_as_they_do_on_this_box() {
    let rig = Rig::new();
    let inspect = strings(&["container", "inspect", "-f", "{{.State.Status}}", "nope"]);
    assert_eq!(
        unreachable(rig.cli().run("inspect", &inspect, SHORT).await),
        container_gone("nope")
    );

    let channel = DockerChannel::new(rig.cli(), "gone".to_owned(), RUN_ROOT.to_owned());
    assert_eq!(
        unreachable(channel.exec(&spec(&["true"])).await),
        container_gone("gone")
    );
}

#[tokio::test]
async fn a_command_that_exits_255_inside_a_started_exec_is_its_answer() {
    let rig = Rig::new();
    let out = rig
        .channel()
        .exec(&spec(&["sh", "-c", "echo said >&2; exit 255"]))
        .await
        .expect("the command's answer");
    assert_eq!(out.code, Some(255));
    assert_eq!(out.stderr, "said\n");
}

#[tokio::test]
async fn a_link_lost_during_an_exec_is_link_lost() {
    let rig = Rig::new();
    let channel = rig.channel();
    rig.ssh.lose_link_next(HOST);
    assert_eq!(
        unreachable(channel.exec(&spec(&["sh", "-c", "echo hi; sleep 1"])).await),
        ssh_link_lost(&dest())
    );
}

/// A link lost once the exec had started (M3 review A-M3) leaves the command running in the
/// container unless the channel kills its group there, as a deadline does.
#[tokio::test]
async fn a_link_lost_after_an_exec_started_kills_its_group_in_the_container() {
    let rig = Rig::new();
    let channel = rig.channel();
    let group_file = rig.scratch().join("group");
    let script = format!(
        "echo $PPID > '{group}'; echo hi; sleep 300",
        group = group_file.display()
    );
    rig.ssh.lose_link_next(HOST);
    assert_eq!(
        unreachable(channel.exec(&spec(&["sh", "-c", &script])).await),
        ssh_link_lost(&dest())
    );
    let token = rig.last_token();
    assert!(
        rig.killed(&token),
        "the kill exec crossed ssh: {:?}",
        rig.docker.calls()
    );
    let group = std::fs::read_to_string(&group_file).expect("the group was written");
    assert_group_gone(group.trim()).await;
}

/// A login whose rc talks on stderr (M3 review A-M1) puts its lines before docker's: docker's
/// own answers, the daemon's and the container's, still read as they do without it, and the
/// login's line reaches no answer.
#[tokio::test]
async fn a_login_that_talks_on_stderr_leaves_dockers_answers_as_they_are() {
    let rig = Rig::new();
    rig.ssh.login_says(
        HOST,
        "stty: standard input: Inappropriate ioctl for device\n",
    );
    let host = rig.host();
    let run = RunId::from_uuid(Uuid::from_u128(0x102));
    host.ensure_run(&probed(), run)
        .await
        .expect("a missing container is made");
    assert_eq!(
        rig.docker.status(&run_name(run)).as_deref(),
        Some("running")
    );

    let inspect = strings(&["container", "inspect", "-f", "{{.State.Status}}", "nope"]);
    assert_eq!(
        unreachable(rig.cli().run("inspect", &inspect, SHORT).await),
        container_gone("nope")
    );
    let gone = DockerChannel::new(rig.cli(), "gone".to_owned(), RUN_ROOT.to_owned());
    assert_eq!(
        unreachable(gone.exec(&spec(&["true"])).await),
        container_gone("gone")
    );

    let line = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
    rig.docker.fail_next("ps", 1, &format!("{line}\n"));
    assert_eq!(
        unreachable(rig.ps().await),
        ssh_docker_daemon_unreachable(&dest(), line)
    );
    rig.docker.fail_next(
        "ps",
        1,
        "Got permission denied while trying to connect to the docker API at unix:///var/run/docker.sock\n",
    );
    assert_eq!(
        unreachable(rig.ps().await),
        ssh_docker_permission_denied(&dest())
    );

    let out = rig.ps().await.expect("ps answers");
    assert_eq!(out.stderr, "", "the login's line is not docker's");
    let out = rig
        .channel()
        .exec(&spec(&["sh", "-c", "echo said >&2"]))
        .await
        .expect("the command's answer");
    assert_eq!(
        out.stderr, "said\n",
        "the login's line is not the command's"
    );
    host.remove_run(run).await.expect("remove");
}

#[tokio::test]
async fn the_deadline_kills_the_whole_group_inside_the_remote_container() {
    let rig = Rig::new();
    let channel = rig.channel();
    let pid_file = rig.scratch().join("pid");
    let group_file = rig.scratch().join("group");
    let script = format!(
        "echo $PPID > '{group}'; sleep 300 & echo $! > '{pid}.tmp'; mv '{pid}.tmp' '{pid}'; \
         sleep 300",
        group = group_file.display(),
        pid = pid_file.display()
    );
    let mut sleeper = spec(&["sh", "-c", &script]);
    sleeper.verb = "sleeper";
    sleeper.timeout = Duration::from_secs(2);
    let started = Instant::now();
    let err = channel.exec(&sleeper).await.expect_err("timed out");
    assert!(
        matches!(err, ChannelError::TimedOut { verb: "sleeper", after } if after == Duration::from_secs(2)),
        "{err:?}"
    );
    let bound = Duration::from_secs(2) + Duration::from_secs(5) + KILL_TIMEOUT;
    assert!(started.elapsed() < bound, "{:?}", started.elapsed());
    let token = rig.last_token();
    assert!(
        rig.killed(&token),
        "the kill exec crossed ssh: {:?}",
        rig.docker.calls()
    );
    assert!(
        rig.ssh.calls().iter().any(|call| call
            .last()
            .is_some_and(|cmd| cmd.contains("htui-kill") && cmd.contains(&token))),
        "{:?}",
        rig.ssh.calls()
    );
    // The fake ssh moved the pid file into its host's tmp, and the fake docker left it there.
    assert!(
        !rig.ssh
            .tmp(HOST)
            .join(format!("htui-exec-{token}.pid"))
            .exists(),
        "the kill removed the pid file"
    );
    assert_gone(&pid_file).await;
    let group = std::fs::read_to_string(&group_file).expect("the group was written");
    assert_group_gone(group.trim()).await;
}

#[tokio::test]
async fn compose_over_ssh_is_refused_before_anything_spawns() {
    let rig = Rig::new();
    let err = rig
        .cli()
        .run_in(
            "compose up",
            &strings(&["compose", "up"]),
            Path::new("/srv"),
            &[],
            &[],
            SHORT,
        )
        .await
        .expect_err("refused");
    assert!(
        matches!(&err, ChannelError::Unreachable(said) if *said == ssh_docker_compose_refused(&dest())),
        "{err:?}"
    );
    assert!(rig.ssh.calls().is_empty());
    assert!(rig.docker.calls().is_empty());
}

#[tokio::test]
async fn an_ssh_client_that_cannot_start_is_no_ssh_cli() {
    let cli = DockerCli::over_ssh(SshCli::at("/no/ssh"), dest());
    let said = unreachable(cli.run("ps", &strings(&["ps"]), SHORT).await);
    assert!(said.contains("no usable ssh client on this box"), "{said}");
    assert!(said.contains("cannot run /no/ssh"), "{said}");
    assert!(!said.contains("docker CLI"), "{said}");
}

#[test]
fn the_fake_docker_leaves_a_path_the_fake_ssh_moved_and_maps_the_session_dir() {
    let rig = Rig::new();
    rig.docker.set_status(CTR, "running");
    let echo = |arg: &str| {
        let out = rig.docker_raw(&["exec", CTR, "sh", "-c", "printf %s \"$1\"", "x", arg]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).expect("utf-8")
    };
    let ctr = rig.docker.container_dir(CTR);

    let moved = format!("{}/htui-exec-a.pid", rig.ssh.tmp(HOST).display());
    assert_eq!(echo(&moved), moved, "a path the fake ssh moved stays");
    assert_eq!(
        echo("/tmp/htui-exec-a.pid"),
        format!("{}/tmp/htui-exec-a.pid", ctr.display())
    );
    assert_eq!(
        echo("p=/tmp/htui-exec-a.pid"),
        format!("p={}/tmp/htui-exec-a.pid", ctr.display())
    );
    assert_eq!(
        echo("/opt/htui/.htui/x.addr"),
        format!("{}/opt/htui/.htui/x.addr", ctr.display())
    );
    assert_eq!(
        echo("/opt/htui/.htui"),
        format!("{}/opt/htui/.htui", ctr.display())
    );
    assert_eq!(echo("/opt/htui/.htuix"), "/opt/htui/.htuix");

    // The bind `run -d` made is where the mapped path lands.
    let session = rig.scratch().join("session");
    std::fs::create_dir_all(&session).expect("session dir");
    std::fs::write(session.join("x"), "via the bind").expect("x");
    let mount = format!("type=bind,src={},dst=/opt/htui/.htui", session.display());
    let made = rig.docker_raw(&["run", "-d", "--name", "bound", "--mount", &mount, IMAGE]);
    assert!(made.status.success(), "{made:?}");
    let out = rig.docker_raw(&["exec", "bound", "cat", "/opt/htui/.htui/x"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"via the bind");
}

#[test]
fn the_fake_docker_answers_info_in_both_shapes() {
    let rig = Rig::new();
    let options = |rig: &Rig| -> Vec<String> {
        let out = rig.docker_raw(&["info", "--format", "{{json .SecurityOptions}}"]);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).expect("a JSON array of strings")
    };
    assert_eq!(options(&rig), ["name=seccomp,profile=builtin"]);
    let plain = rig.docker_raw(&["info", "--format", "{{.SecurityOptions}}"]);
    assert_eq!(plain.stdout, b"[name=seccomp,profile=builtin]\n");

    for kind in ["rootless", "userns"] {
        let rig = Rig::new();
        rig.docker.user_namespace(kind);
        let said = options(&rig);
        assert!(said.contains(&format!("name={kind}")), "{said:?}");
    }
}

/// `name` in a directory of `PATH`, absolute.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The process whose pid `pid_file` holds is dead (gone, or a zombie) within a few seconds.
async fn assert_gone(pid_file: &Path) {
    let pid = std::fs::read_to_string(pid_file).expect("the pid was written");
    let pid = pid.trim();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let alive = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            !stat
                .rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
        });
        if !alive {
            return;
        }
        assert!(Instant::now() < deadline, "pid {pid} outlived the kill");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// No live (non-zombie) process is left in process group `group` within a few seconds.
async fn assert_group_gone(group: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left: Vec<String> = std::fs::read_dir("/proc")
            .expect("/proc")
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_to_string(entry.path().join("stat")).ok())
            .filter_map(|stat| {
                let (head, rest) = stat.rsplit_once(')')?;
                let mut fields = rest.split_whitespace();
                let state = fields.next()?;
                let pgrp = fields.nth(1)?;
                (pgrp == group && state != "Z").then(|| head.to_owned())
            })
            .collect();
        if left.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "group {group} outlived the kill: {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
