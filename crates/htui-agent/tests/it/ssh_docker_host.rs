//! MOD-131 M3 T5: the ssh_docker host (`htui_agent::ssh::docker::SshDockerHost`) and its
//! locator (`SshDockerLocator`), over the fake ssh with the fake docker on the fake remote's
//! `PATH` (`FakeSsh::docker`).
//!
//! Each case pins what an open leaves on the fake remote (the run's directory, its `.htui`, the
//! uploaded helper) and in the fake docker (the run's container, its binds and user), and which
//! calls it made: the ssh side's, then the container's, then the sweep inside it.
//!
//! The fake container's `/tmp` is this box's: a run's pid directory, `/tmp/pids-htui-run-<run>`,
//! lands in this box's `/tmp` (a real container keeps it inside), and the rig removes it.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use htui_agent::docker::container::{DockerLocator, HostUser, REMOTE_SESSION_DIR, RelaySource};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{
    HELPER_PATH, LABEL_BOX, LABEL_HELPER, LABEL_ROLE, LABEL_RUN, LABEL_SERVER, ROLE_RUN,
    container_gone, container_stopped, no_image, run_name,
};
use htui_agent::launch::{ResolvedLaunch, Spawned};
use htui_agent::placement::{MountedDir, Wrapped, spawn_wrapped};
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::docker::{SshDockerHost, SshDockerLocator};
use htui_agent::ssh::host::{
    HelperBinary, RUN_MARKER, RUNS_DIR, SESSION_DIR, SshHost, SshSessions,
};
use htui_agent::ssh::testkit::{FAKE_HELPER, FakeSsh, write_fake_helper};
use htui_agent::ssh::{
    SshDest, SshLocator, ssh_auth_refused, ssh_docker_daemon_unreachable,
    ssh_docker_identity_unreadable, ssh_host_refused, ssh_port_refused, ssh_run_path_too_long,
    ssh_unreachable, ssh_user_refused, target_unreachable_from,
};
use htui_agent::target_channel::{ChannelError, ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId, TargetKind};
use serde_json::json;
use uuid::Uuid;

use crate::write_executable::write_executable;

const HOST: &str = "h";
const DRIVER: &str = "drv";
const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SERVER_A: &str = "0123456789abcdef";
const SERVER_B: &str = "fedcba9876543210";

/// How long a remote effect is given to land before the case calls it missing.
const WINDOW: Duration = Duration::from_secs(10);

fn box_a() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0xa))
}

fn box_b() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0xb))
}

fn target_id() -> TargetId {
    TargetId::from_uuid(Uuid::from_u128(0x7))
}

fn target_on(locator: serde_json::Value) -> Target {
    let now = Utc::now();
    Target {
        id: target_id(),
        name: "remote-dev".to_owned(),
        kind: TargetKind::SshDocker,
        locator,
        box_id: None,
        probed_at: Some(now),
        probed_by: None,
        probe_error: None,
        image_digest: Some(DIGEST.to_owned()),
        retired_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn binding_on(locator: serde_json::Value) -> TargetBinding {
    TargetBinding {
        target: target_on(locator),
        bound: None,
        host: None,
    }
}

/// The ssh_docker target on `HOST`, probed.
fn h() -> TargetBinding {
    binding_on(json!({ "host": HOST, "image": IMAGE }))
}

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

/// `sh -c <script> [args…]` as the launch.
fn sh(script: &str, args: &[&str]) -> ResolvedLaunch {
    let mut all = strings(&["-c", script]);
    all.extend(strings(args));
    ResolvedLaunch {
        command: "sh".to_owned(),
        args: all,
        env: BTreeMap::new(),
        env_remove: Vec::new(),
    }
}

/// A fake ssh in a short scratch directory under `/tmp` (or below it, in `sub`) whose host `h`
/// has the fake docker first on its `PATH` with the probed image and the fake helper standing in
/// for `HELPER_PATH`; the helper on this box, this box's relay path and its run directories.
struct Rig {
    scratch: tempfile::TempDir,
    ssh: FakeSsh,
    docker: FakeDocker,
    helper: PathBuf,
    relay: PathBuf,
    run_dirs: PathBuf,
    /// The runs whose pid directory under this box's `/tmp` the rig removes.
    runs: Mutex<Vec<RunId>>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let runs = self
            .runs
            .lock()
            .map(|runs| runs.clone())
            .unwrap_or_default();
        for run in runs {
            let _ = std::fs::remove_dir_all(pid_dir(run));
        }
    }
}

/// The pid directory of `run`'s sessions in its container: `/tmp/pids-<container>`.
fn pid_dir(run: RunId) -> PathBuf {
    PathBuf::from(format!("/tmp/pids-{}", run_name(run)))
}

impl Rig {
    fn new() -> Self {
        Self::under("")
    }

    /// The fake ssh in `<scratch>/<sub>`, the scratch itself when `sub` is empty.
    fn under(sub: &str) -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("s")
            .tempdir_in("/tmp")
            .expect("scratch");
        let root = if sub.is_empty() {
            scratch.path().to_path_buf()
        } else {
            scratch.path().join(sub)
        };
        let ssh = FakeSsh::new(root);
        let docker = FakeDocker::new(scratch.path().join("d"));
        docker.add_image(IMAGE, DIGEST);
        docker.helper(FAKE_HELPER);
        ssh.docker(HOST, &docker.program());
        let helper = write_fake_helper(&scratch.path().join("b"));
        Self {
            relay: scratch.path().join("r.sock"),
            run_dirs: scratch.path().join("sessions"),
            helper,
            ssh,
            docker,
            scratch,
            runs: Mutex::new(Vec::new()),
        }
    }

    fn new_run(&self) -> RunId {
        let run = RunId::from_uuid(Uuid::new_v4());
        self.runs.lock().expect("the runs").push(run);
        run
    }

    fn cli(&self) -> SshCli {
        SshCli::at(self.ssh.program()).with_control_dir(self.scratch.path().join("c"))
    }

    async fn helper(&self) -> HelperBinary {
        HelperBinary::at(&self.helper)
            .await
            .expect("the fake helper hashes")
    }

    fn relay_source(&self) -> RelaySource {
        let path = self.relay.to_string_lossy().into_owned();
        Arc::new(move || Ok(Some(path.clone())))
    }

    async fn host_of(&self, box_id: BoxId, server: &str) -> SshDockerHost {
        SshDockerHost::new(
            SshHost::new(self.cli(), box_id, server, self.helper().await).with_sessions(
                SshSessions {
                    relay: Some(self.relay_source()),
                    run_dirs: self.run_dirs.clone(),
                    driver: DRIVER.to_owned(),
                },
            ),
        )
    }

    async fn host(&self) -> SshDockerHost {
        self.host_of(box_a(), SERVER_A).await
    }

    /// `HOST`'s home as the remote's `$HOME` answers it.
    fn home(&self) -> String {
        std::fs::create_dir_all(self.ssh.home(HOST)).expect("the fake home");
        std::fs::canonicalize(self.ssh.home(HOST))
            .expect("the home")
            .to_str()
            .expect("utf-8")
            .to_owned()
    }

    fn run_dir(&self, run: RunId) -> PathBuf {
        self.ssh.home(HOST).join(RUNS_DIR).join(run.to_string())
    }

    /// `<home>/htui-runs/<run>/.htui`.
    fn dir_path(&self, run: RunId) -> PathBuf {
        self.run_dir(run).join(SESSION_DIR)
    }

    /// The `.htui` directory as the remote names it.
    fn dir(&self, run: RunId) -> String {
        format!("{}/{RUNS_DIR}/{run}/{SESSION_DIR}", self.home())
    }

    fn local(&self, run: RunId) -> PathBuf {
        self.run_dirs.join(format!("ssh-{run}"))
    }

    fn pid_file(run: RunId, token: &str) -> PathBuf {
        pid_dir(run).join(format!("htui-exec-{token}.pid"))
    }

    /// The host-side socket of `token`'s forward.
    fn sock(&self, run: RunId, token: &str) -> PathBuf {
        self.dir_path(run).join(format!("{token}.sock"))
    }

    /// How many ssh calls carried `needle` in their command string.
    fn ssh_calls_with(&self, needle: &str) -> usize {
        self.ssh
            .calls()
            .iter()
            .filter(|call| call.last().is_some_and(|command| command.contains(needle)))
            .count()
    }

    /// The fake docker's calls whose first argument is `verb`, in order.
    fn docker_calls(&self, verb: &str) -> Vec<Vec<String>> {
        self.docker
            .calls()
            .into_iter()
            .filter(|call| call.first().map(String::as_str) == Some(verb))
            .collect()
    }

    /// The fake docker's `run` call that made `run`'s container.
    fn made(&self, run: RunId) -> Vec<String> {
        let ctr = run_name(run);
        let made: Vec<Vec<String>> = self
            .docker_calls("run")
            .into_iter()
            .filter(|call| call.contains(&ctr))
            .collect();
        assert_eq!(made.len(), 1, "{made:?}");
        made.into_iter().next().expect("one")
    }

    /// The group the session wrapper recorded for `token` in `run`'s container, waiting for it.
    async fn group(&self, run: RunId, token: &str) -> u32 {
        let deadline = tokio::time::Instant::now() + WINDOW;
        loop {
            if let Some(pid) = std::fs::read_to_string(Self::pid_file(run, token))
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the wrapper never recorded its group; ssh: {:?} docker: {:?}",
                self.ssh.calls(),
                self.docker.calls()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// `docker <args…>` on the fake directly, as another box of the server would have.
    fn docker_raw(&self, args: &[&str]) {
        let out = Command::new(self.docker.program())
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run the fake docker");
        assert!(out.status.success(), "{out:?}");
    }
}

/// The token the session wrapper is handed: the word after `htui-session`.
fn token_of(wrapped: &Wrapped) -> String {
    let command = wrapped.local.args.last().expect("a command string");
    let (_, rest) = command
        .split_once(" htui-session ")
        .expect("the session wrapper");
    rest.split(' ').next().expect("a token").to_owned()
}

/// The processes of group `pgid` that are still running (not zombies).
fn running_in_group(pgid: u32) -> Vec<u32> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")
        .expect("/proc")
        .filter_map(Result::ok)
    {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let running = !matches!(fields.first(), Some(&("Z" | "X")));
        if running && fields.get(2).and_then(|pgrp| pgrp.parse::<u32>().ok()) == Some(pgid) {
            found.push(pid);
        }
    }
    found
}

async fn await_group_gone(pgid: u32) {
    let deadline = tokio::time::Instant::now() + WINDOW;
    loop {
        let left = running_in_group(pgid);
        if left.is_empty() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "group {pgid} still runs {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// SIGKILL to the local client's whole group: the remote runs on.
fn sigkill_client(spawned: &Spawned) {
    let pid = spawned.pid().expect("the client runs");
    let status = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .status()
        .expect("kill");
    assert!(status.success(), "{status:?}");
}

/// Kills group `pgid` by hand, ignoring a group already gone.
fn kill_group(pgid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pgid}")])
        .stderr(Stdio::null())
        .status();
}

/// `path`'s modification time set an hour back: recorded well before an open's sweep mark.
fn backdate(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| {
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        })
        .expect("backdated");
}

/// A session of `host`'s `run` running `sleep 1000` in its container: its token, client and
/// group.
async fn sleeping(rig: &Rig, host: &SshDockerHost, run: RunId) -> (String, Spawned, u32) {
    let session = host.session(run).expect("a session");
    let wrapped = session
        .decorator
        .wrap(&sh("sleep 1000", &[]), Path::new("."), true)
        .expect("wrap");
    let token = token_of(&wrapped);
    let spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let group = rig.group(run, &token).await;
    (token, spawned, group)
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::symlink_metadata(path)
        .expect("there")
        .permissions()
        .mode()
        & 0o777
}

// ---------------------------------------------------------------------------------------------
// P36: the locator
// ---------------------------------------------------------------------------------------------

#[test]
fn the_locator_round_trips_and_both_halves_read_it() {
    let full = SshDockerLocator::new(HOST, Some("dev"), Some(2222), IMAGE).expect("a locator");
    let value = full.to_value();
    assert_eq!(
        value,
        json!({ "host": HOST, "user": "dev", "port": 2222, "image": IMAGE })
    );
    let target = target_on(value);
    assert_eq!(SshDockerLocator::of(&target), Ok(full.clone()));
    assert_eq!(
        SshLocator::of(&target),
        SshLocator::new(HOST, Some("dev"), Some(2222))
    );
    assert_eq!(DockerLocator::of(&target), Ok(DockerLocator::new(IMAGE)));
    assert_eq!(
        full.ssh,
        SshLocator::new(HOST, Some("dev"), Some(2222)).expect("ssh")
    );
    assert_eq!(full.image, IMAGE);

    let bare = SshDockerLocator::new(HOST, None, None, IMAGE).expect("a locator");
    assert_eq!(bare.to_value(), json!({ "host": HOST, "image": IMAGE }));
    assert_eq!(SshDockerLocator::of(&target_on(bare.to_value())), Ok(bare));
}

#[test]
fn the_locator_refuses_as_ssh_then_docker_do() {
    assert_eq!(
        SshDockerLocator::new("-h", None, None, IMAGE),
        Err(ssh_host_refused("-h"))
    );
    assert_eq!(
        SshDockerLocator::new(HOST, Some("a b"), None, IMAGE),
        Err(ssh_user_refused("a b"))
    );
    assert_eq!(
        SshDockerLocator::new(HOST, None, Some(0), IMAGE),
        Err(ssh_port_refused("0"))
    );
    for image in ["", "  "] {
        assert_eq!(
            SshDockerLocator::new(HOST, None, None, image),
            Err(no_image(HOST)),
            "{image:?}"
        );
    }
    // The ssh half is checked first.
    assert_eq!(
        SshDockerLocator::new("-h", None, None, ""),
        Err(ssh_host_refused("-h"))
    );

    let target = target_on(json!({ "host": HOST }));
    assert_eq!(SshDockerLocator::of(&target), Err(no_image(&target.name)));
    let target = target_on(json!({ "host": "-h", "image": IMAGE }));
    assert_eq!(SshDockerLocator::of(&target), Err(ssh_host_refused("-h")));
}

// ---------------------------------------------------------------------------------------------
// P42: open
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_long_home_is_refused_before_anything_is_made() {
    let rig = Rig::under(&"l".repeat(40));
    let host = rig.host().await;
    let run = rig.new_run();
    let err = host.open(&h(), run).await.expect_err("too long a home");
    assert_eq!(err, ssh_run_path_too_long(&dest(), &rig.home(), 36));
    assert!(!rig.ssh.home(HOST).join(RUNS_DIR).exists(), "nothing made");
    assert_eq!(rig.ssh_calls_with("htui-up"), 0, "no upload");
    assert_eq!(
        rig.docker.calls(),
        Vec::<Vec<String>>::new(),
        "no docker call"
    );
    assert!(!rig.local(run).exists());
    assert_eq!(host.held().await, Ok(Vec::new()));
}

#[tokio::test]
async fn the_first_open_makes_the_runs_places_and_its_container_then_sweeps_inside_it() {
    let rig = Rig::new();
    assert!(rig.home().len() <= 36, "{}", rig.home());
    let host = rig.host().await;
    let (one, two) = (rig.new_run(), rig.new_run());
    assert_eq!(
        host.ssh().helper_of(target_id()),
        None,
        "not before an open"
    );
    host.open(&h(), one).await.expect("the run opens");
    host.open(&h(), two).await.expect("another run opens");

    assert_eq!(rig.ssh_calls_with("htui-up"), 1, "{:?}", rig.ssh.calls());
    assert_eq!(
        rig.ssh_calls_with("id -u"),
        1,
        "the identity is asked once per target"
    );
    let helper = format!("{}/{}", rig.home(), rig.helper().await.remote_path());
    assert_eq!(host.ssh().helper_of(target_id()), Some(helper.clone()));
    let user = HostUser::current().expect("this process's user");

    for run in [one, two] {
        let ctr = run_name(run);
        assert_eq!(mode(&rig.dir_path(run)), 0o700);
        assert_eq!(mode(&rig.local(run)), 0o700);
        let marker: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(rig.run_dir(run).join(RUN_MARKER)).expect("marker"),
        )
        .expect("JSON");
        assert_eq!(marker["server"], SERVER_A);
        assert_eq!(marker["run"], run.to_string());

        assert_eq!(rig.docker.status(&ctr).as_deref(), Some("running"));
        let made = rig.made(run);
        let pairs: Vec<(&str, &str)> = made
            .windows(2)
            .map(|pair| (pair[0].as_str(), pair[1].as_str()))
            .collect();
        assert!(
            pairs.contains(&("--user", user.spec().as_str())),
            "{made:?}"
        );
        let helper_bind = format!("type=bind,src={helper},dst={HELPER_PATH},readonly");
        assert!(
            pairs.contains(&("--mount", helper_bind.as_str())),
            "{made:?}"
        );
        let session_bind = format!("type=bind,src={},dst={REMOTE_SESSION_DIR}", rig.dir(run));
        assert!(
            pairs.contains(&("--mount", session_bind.as_str())),
            "{made:?}"
        );
        let labels = rig.docker.labels(&ctr);
        assert!(
            labels.contains(&(LABEL_HELPER.to_owned(), helper.clone())),
            "{labels:?}"
        );
        assert!(
            labels.contains(&(LABEL_BOX.to_owned(), box_a().to_string())),
            "{labels:?}"
        );

        // The sweep inside the container: its mark in the pid directory, then the sweep.
        let pids = pid_dir(run).display().to_string();
        let execs: Vec<Vec<String>> = rig
            .docker_calls("exec")
            .into_iter()
            .filter(|call| call.contains(&ctr))
            .collect();
        let marked = execs.iter().position(|call| {
            call.iter()
                .any(|arg| arg.contains(&format!("{pids}/.sweep-")))
        });
        let swept = execs.iter().position(|call| {
            call.iter().any(|arg| arg == "htui-sweep")
                && call.contains(&pids)
                && call.iter().any(|arg| arg == REMOTE_SESSION_DIR)
        });
        assert!(
            matches!((marked, swept), (Some(m), Some(s)) if m < s),
            "{execs:?}"
        );
        assert!(pid_dir(run).is_dir(), "the pid directory is made");
        let marks: Vec<String> = std::fs::read_dir(pid_dir(run))
            .expect("the pid directory")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".sweep"))
            .collect();
        assert_eq!(marks, Vec::<String>::new(), "no mark left");
    }
    assert_eq!(host.held().await, {
        let mut runs = vec![one, two];
        runs.sort_unstable();
        Ok(runs)
    });
}

#[tokio::test]
async fn a_later_open_is_the_sweep_path_and_the_containers_inspect() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    host.open(&h(), run).await.expect("the run opens");
    let (ssh_before, docker_before) = (rig.ssh.calls().len(), rig.docker.calls().len());

    host.open(&h(), run).await.expect("open again");
    let later: Vec<Vec<String>> = rig.docker.calls().split_off(docker_before);
    let verbs: Vec<String> = later
        .iter()
        .map(|call| call.iter().take(2).cloned().collect::<Vec<_>>().join(" "))
        .collect();
    // The container exists: its state and its helper label are read, nothing is made.
    assert!(
        verbs
            .iter()
            .all(|verb| verb == "container inspect" || verb.starts_with("exec ")),
        "{verbs:?}"
    );
    assert!(
        verbs.iter().any(|verb| verb == "container inspect"),
        "{verbs:?}"
    );
    let execs: Vec<&Vec<String>> = later
        .iter()
        .filter(|call| call.first().map(String::as_str) == Some("exec"))
        .collect();
    assert_eq!(execs.len(), 2, "the mark, then the sweep: {execs:?}");
    assert!(execs[1].iter().any(|arg| arg == "htui-sweep"), "{execs:?}");
    let ssh_later: Vec<String> = rig
        .ssh
        .calls()
        .split_off(ssh_before)
        .into_iter()
        .filter_map(|call| call.last().cloned())
        .collect();
    assert!(
        !ssh_later
            .iter()
            .any(|command| command.contains("id -u") || command.contains("htui-up")),
        "{ssh_later:?}"
    );
}

#[tokio::test]
async fn an_open_that_cannot_reach_the_target_names_this_box() {
    type Setup = Box<dyn Fn(&FakeSsh)>;
    let cases: [(Setup, String); 2] = [
        (
            Box::new(|fake: &FakeSsh| fake.unreachable(HOST)),
            ssh_unreachable(
                &dest(),
                "ssh: connect to host h port 22: Connection refused",
            ),
        ),
        (
            Box::new(|fake: &FakeSsh| {
                fake.fail_next(HOST, 255, "dev@h: Permission denied (publickey).\n");
            }),
            ssh_auth_refused(&dest()),
        ),
    ];
    for (setup, why) in cases {
        let rig = Rig::new();
        let host = rig.host().await;
        setup(&rig.ssh);
        let err = host
            .open(&h(), rig.new_run())
            .await
            .expect_err("not reachable");
        assert_eq!(err, target_unreachable_from(DRIVER, &why));
        assert_eq!(host.held().await, Ok(Vec::new()));
        assert_eq!(rig.docker.calls(), Vec::<Vec<String>>::new());
    }
}

#[tokio::test]
async fn an_identity_that_is_not_two_numbers_and_a_home_is_refused() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    write_executable(
        &rig.ssh
            .root()
            .join("hosts")
            .join(HOST)
            .join("bin")
            .join("id"),
        "#!/bin/sh\necho nobody\n",
    );
    let err = host
        .open(&h(), run)
        .await
        .expect_err("an unreadable identity");
    let head = ssh_docker_identity_unreadable(&dest(), "");
    assert!(err.starts_with(&head), "{err}");
    assert!(err.len() > head.len(), "it says why: {err}");
    assert_eq!(
        rig.docker_calls("run"),
        Vec::<Vec<String>>::new(),
        "no container"
    );
}

// ---------------------------------------------------------------------------------------------
// P42: a session's place (A7: every path the helper's `confine` reads)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_session_runs_in_the_container_with_paths_the_helper_confines() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    assert!(host.session(run).is_none(), "a run not opened has none");
    host.open(&h(), run).await.expect("the run opens");

    let one = host.session(run).expect("a session");
    let two = host.session(run).expect("another");
    let (a, b) = (
        one.relay.clone().expect("a relay"),
        two.relay.clone().expect("a relay"),
    );
    assert_ne!(a.address, b.address, "a fresh address per call");
    for view in [&a, &b] {
        assert_eq!(view.binary, HELPER_PATH);
        let sid = view
            .address
            .strip_prefix(&format!("{REMOTE_SESSION_DIR}/"))
            .and_then(|rest| rest.strip_suffix(".addr"))
            .unwrap_or_else(|| panic!("{} is not under {REMOTE_SESSION_DIR}", view.address));
        assert_eq!(sid.len(), 12, "{sid}");
        assert!(sid.bytes().all(|byte| byte.is_ascii_hexdigit()), "{sid}");
    }
    let mcp_dir = one.mcp_dir.clone().expect("a config directory");
    assert_eq!(
        mcp_dir,
        MountedDir {
            here: rig.local(run),
            there: PathBuf::from(format!("{REMOTE_SESSION_DIR}/cfg")),
        }
    );
    assert_eq!(
        one.decorator.describe(),
        format!("container {} on {} over ssh", run_name(run), dest())
    );

    // A7: the relay address's directory and the config directory's parent are a session
    // directory, and every path the preamble names is under it.
    let session = Path::new(&a.address).parent().expect("a directory");
    assert_eq!(
        session.file_name().and_then(|n| n.to_str()),
        Some(SESSION_DIR)
    );
    assert_eq!(
        mcp_dir
            .there
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str()),
        Some(SESSION_DIR)
    );
    std::fs::write(rig.local(run).join("c.json"), "{}").expect("a staged config");
    let staged = format!("{REMOTE_SESSION_DIR}/cfg/c.json");
    let wrapped = one
        .decorator
        .wrap(
            &sh("true", &[&staged, &format!("--config={staged}")]),
            Path::new("."),
            true,
        )
        .expect("wrap");
    let preamble = wrapped.preamble.clone().expect("a preamble");
    let link = preamble.link.clone().expect("a link");
    assert_eq!(link.address, a.address);
    let mut named = vec![link.socket.clone()];
    named.extend(preamble.files.iter().map(|file| file.there.clone()));
    assert_eq!(named.len(), 2, "{named:?}");
    for path in &named {
        let path = Path::new(path);
        assert!(
            path.starts_with(session) && path != session,
            "{}",
            path.display()
        );
    }
    assert_eq!(preamble.files[0].here, rig.local(run).join("c.json"));

    // It runs: the fake helper in the container keeps the preamble it read.
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let status = tokio::time::timeout(WINDOW, spawned.wait())
        .await
        .expect("the session ends")
        .expect("wait");
    assert!(status.success(), "{status:?} {:?}", spawned.stderr_tail());
    let kept = rig
        .docker
        .container_dir(&run_name(run))
        .join("home/htui/.htui-test-preamble-0.json");
    let kept = std::fs::read_to_string(&kept).expect("the preamble crossed");
    assert!(kept.contains(&link.socket), "{kept}");
}

// ---------------------------------------------------------------------------------------------
// P41: the live-token rule inside the container
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_open_kills_a_dropped_sessions_group_in_the_container_and_spares_a_live_one() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    host.open(&h(), run).await.expect("the run opens");
    let (dead, client, dead_group) = sleeping(&rig, &host, run).await;
    let (live, mut held, live_group) = sleeping(&rig, &host, run).await;
    assert!(
        rig.sock(run, &dead).symlink_metadata().is_ok(),
        "the forward is there"
    );
    // The link drops: the local client dies and its `Spawned` goes, without a kill.
    sigkill_client(&client);
    drop(client);
    backdate(&Rig::pid_file(run, &dead));
    assert!(
        !running_in_group(dead_group).is_empty(),
        "the container runs on"
    );

    host.open(&h(), run).await.expect("open again");
    await_group_gone(dead_group).await;
    assert!(
        rig.sock(run, &dead).symlink_metadata().is_err(),
        "its socket goes"
    );
    assert!(!Rig::pid_file(run, &dead).exists());
    assert!(
        !running_in_group(live_group).is_empty(),
        "the live session survives"
    );
    assert!(rig.sock(run, &live).symlink_metadata().is_ok());

    held.kill_tree().await.expect("kill");
    let _ = held.wait().await;
    kill_group(live_group);
    await_group_gone(live_group).await;
}

// ---------------------------------------------------------------------------------------------
// P42: release, held, channel
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn release_removes_the_container_its_volume_the_run_and_the_local_directory() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    let ctr = run_name(run);
    host.open(&h(), run).await.expect("the run opens");
    assert!(rig.docker.volumes().contains(&ctr));

    host.release(run).await.expect("released");
    assert_eq!(rig.docker.status(&ctr), None, "the container goes");
    assert!(!rig.docker.volumes().contains(&ctr), "its volume goes");
    assert!(!rig.run_dir(run).exists(), "htui-runs/<run> goes");
    assert!(!rig.local(run).exists(), "the local ssh-<run> goes");
    assert_eq!(host.held().await, Ok(Vec::new()));
    assert!(host.session(run).is_none(), "a released run has no session");
    host.release(run).await.expect("released twice");
}

#[tokio::test]
async fn release_that_fails_keeps_the_run_known() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    host.open(&h(), run).await.expect("the run opens");
    rig.docker
        .fail_next("rm", 1, "Error response from daemon: the daemon broke\n");
    host.release(run).await.expect_err("the removal failed");
    assert_eq!(host.held().await, Ok(vec![run]));

    host.release(run).await.expect("released on the retry");
    assert_eq!(rig.docker.status(&run_name(run)), None);
    assert_eq!(host.held().await, Ok(Vec::new()));
}

#[tokio::test]
async fn held_lists_this_servers_run_containers_on_an_opened_target() {
    let rig = Rig::new();
    let (ours, theirs, foreign) = (rig.new_run(), rig.new_run(), rig.new_run());
    let made_by = |run: RunId, box_id: BoxId, server: &str| {
        rig.docker_raw(&[
            "run",
            "-d",
            "--name",
            &run_name(run),
            "--label",
            &format!("{LABEL_BOX}={box_id}"),
            "--label",
            &format!("{LABEL_SERVER}={server}"),
            "--label",
            &format!("{LABEL_ROLE}={ROLE_RUN}"),
            "--label",
            &format!("{LABEL_RUN}={run}"),
            IMAGE,
        ]);
    };
    // Another box of this server made one; another server made another.
    made_by(theirs, box_b(), SERVER_A);
    made_by(foreign, box_b(), SERVER_B);

    let host = rig.host().await;
    assert_eq!(host.held().await, Ok(Vec::new()), "no target opened yet");
    host.open(&h(), ours).await.expect("the run opens");
    let mut want = vec![ours, theirs];
    want.sort_unstable();
    assert_eq!(host.held().await, Ok(want));

    // A found run is released on its target's docker.
    host.release(theirs).await.expect("released");
    assert_eq!(rig.docker.status(&run_name(theirs)), None);
    assert!(rig.docker.status(&run_name(foreign)).is_some(), "not ours");
    assert_eq!(host.held().await, Ok(vec![ours]));
}

/// One target that cannot be reached does not hide the runs the others answer (M3 review
/// A-M2): it is warned about, and the rest are found.
#[tokio::test]
async fn held_answers_the_reachable_targets_when_one_is_not() {
    let rig = Rig::new();
    let other = FakeDocker::new(rig.scratch.path().join("d2"));
    other.add_image(IMAGE, DIGEST);
    other.helper(FAKE_HELPER);
    rig.ssh.docker("g", &other.program());
    let mut g = binding_on(json!({ "host": "g", "image": IMAGE }));
    g.target.id = TargetId::from_uuid(Uuid::from_u128(0x8));
    let (ours, theirs, there) = (rig.new_run(), rig.new_run(), rig.new_run());
    // Another box of this server made a run container on h.
    rig.docker_raw(&[
        "run",
        "-d",
        "--name",
        &run_name(theirs),
        "--label",
        &format!("{LABEL_BOX}={}", box_b()),
        "--label",
        &format!("{LABEL_SERVER}={SERVER_A}"),
        "--label",
        &format!("{LABEL_ROLE}={ROLE_RUN}"),
        "--label",
        &format!("{LABEL_RUN}={theirs}"),
        IMAGE,
    ]);
    let host = rig.host().await;
    host.open(&h(), ours).await.expect("the run opens on h");
    host.open(&g, there).await.expect("the run opens on g");

    rig.ssh.unreachable("g");
    let mut want = vec![ours, theirs, there];
    want.sort_unstable();
    assert_eq!(host.held().await, Ok(want));
}

/// `held` fails only when no target's docker answered and nothing is known at all (A-M2).
#[tokio::test]
async fn held_fails_only_when_no_target_answers_and_no_run_is_known() {
    let rig = Rig::new();
    let host = rig.host().await;
    let (released, run) = (rig.new_run(), rig.new_run());
    host.open(&h(), released).await.expect("the run opens");
    host.release(released).await.expect("released");

    rig.ssh.unreachable(HOST);
    let why = ssh_unreachable(
        &dest(),
        "ssh: connect to host h port 22: Connection refused",
    );
    assert_eq!(
        host.held().await,
        Err(target_unreachable_from(DRIVER, &why)),
        "no target answered and no run is known"
    );

    std::fs::remove_file(rig.ssh.root().join("unreachable").join(HOST)).expect("reachable");
    host.open(&h(), run).await.expect("the run opens");
    rig.ssh.unreachable(HOST);
    assert_eq!(
        host.held().await,
        Ok(vec![run]),
        "the ssh side still knows its run"
    );
}

/// D1 (M3 review A-L1): a transport failure of the run's docker names this box, as the ssh
/// side's does; the container's own rows (gone, stopped) are not the target unreachable.
#[tokio::test]
async fn a_remote_docker_out_of_reach_names_this_box_and_a_gone_container_does_not() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    let ctr = run_name(run);
    let line = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
    rig.docker
        .fail_next("container inspect", 1, &format!("{line}\n"));
    assert_eq!(
        host.open(&h(), run).await,
        Err(target_unreachable_from(
            DRIVER,
            &ssh_docker_daemon_unreachable(&dest(), line)
        ))
    );
    host.open(&h(), run).await.expect("the run opens");

    rig.docker.fail_next(
        "exec",
        1,
        &format!("Error response from daemon: No such container: {ctr}\n"),
    );
    assert_eq!(host.open(&h(), run).await, Err(container_gone(&ctr)));
    rig.docker.fail_next(
        "exec",
        1,
        "Error response from daemon: container 0123456789ab is not running\n",
    );
    assert_eq!(host.open(&h(), run).await, Err(container_stopped(&ctr)));
}

#[tokio::test]
async fn the_channel_reaches_the_runs_container_before_any_open() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = rig.new_run();
    let ctr = run_name(run);
    rig.docker.set_status(&ctr, "running");

    let channel = host.channel(&h(), run).expect("a channel");
    assert_eq!(channel.describe(), format!("container {ctr}"));
    let out = channel
        .exec(&ExecSpec {
            verb: "echo",
            argv: strings(&["sh", "-c", "echo hi"]),
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: WINDOW,
        })
        .await
        .expect("the exec answers");
    assert!(out.ok(), "{out:?}");
    assert_eq!(out.stdout, "hi\n");
    assert_eq!(rig.ssh_calls_with("htui-up"), 0, "no open");

    let bad = binding_on(json!({ "host": "-h", "image": IMAGE }));
    match host.channel(&bad, run) {
        Err(ChannelError::Unreachable(why)) => assert_eq!(why, ssh_host_refused("-h")),
        other => panic!("{other:?}"),
    }
}
