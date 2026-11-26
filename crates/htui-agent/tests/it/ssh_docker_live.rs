//! MOD-131 M3 T11: an ssh_docker target against a **real** `sshd` and a **real** docker daemon,
//! the twins of `ssh_docker_probe` and `ssh_docker_host`, which pin the same over the fake ssh
//! with the fake docker on the fake remote's `PATH`.
//!
//! `#[ignore]` by default: every case starts a user-level `sshd`
//! ([`Sshd`](htui_agent::ssh::testkit::Sshd)) on a free `127.0.0.1` port and reaches it as
//! `localhost`, whose login drives this box's docker daemon through the `docker` CLI on its
//! `PATH`. A box without `sshd`, `ssh` or `ssh-keygen`, or where `docker version` fails, **skips**
//! each case with the reason printed. Run them where both are:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_docker_live::/)'
//! ```
//!
//! (`HTUI_TEST_SSHD` names the `sshd`, read and never set.) Under nextest they share the
//! single-thread `live-docker-ssh` group (`.config/nextest.toml`): they make real containers and
//! volumes on the daemon. Under `cargo test` the module's `ONE_AT_A_TIME` lock serialises them.
//!
//! The image is `HTUI_TEST_DOCKER_IMAGE` (a glibc image with `git`, by default
//! [`DEFAULT_IMAGE`], as `docker_live`'s), pulled when absent. The remote is this box and this
//! user: each run's place is `~/htui-runs/<run>`, the helper lands in `~/.cache/htui/helper`, and
//! each case uses a target of its own; the rig removes the run's container and volume, the
//! target's home volume, the runs and the upload, even when a case fails.
//!
//! What it pins, which the fakes can only assume:
//!
//! - plan P43: the probe end to end, the machine step over real ssh and the image step in a real
//!   probe container on the remote's daemon, each reporting its own box;
//! - plan P40: a session's group in the container dies by its `kill()`, through an exec of its
//!   own, and its forward's socket goes;
//! - plan P41: the local client SIGKILLed leaves the agent running in the container, and the
//!   run's next open kills it and removes its socket, sparing a live session;
//! - plan P23 over the hop: two sessions in a row, and two turns of one, never reuse a token or a
//!   socket path (a real sshd refuses a forward over a path that is there).
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::Utc;
use htui_agent::box_probe::child::{CHILD_PROBE_PROTOCOL, ChildProbeReport};
use htui_agent::docker::probe::ProbeRequest;
use htui_agent::docker::{LABEL_ROLE, LABEL_TARGET, ROLE_PROBE, home_volume, run_name};
use htui_agent::launch::{ResolvedLaunch, Spawned};
use htui_agent::placement::{Wrapped, spawn_wrapped};
use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::docker::SshDockerHost;
use htui_agent::ssh::docker_probe::probe_target;
use htui_agent::ssh::host::{
    HELPER_DIR, HelperBinary, RUNS_DIR, SESSION_DIR, SshHost, SshSessions,
};
use htui_agent::ssh::testkit::{Sshd, write_fake_helper};
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::model::{
    BoxId, BoxProbe, OsFamily, ProbedTool, RunId, Target, TargetBinding, TargetId, TargetKind,
};
use serde_json::json;
use uuid::Uuid;

use crate::write_executable::write_executable;

/// One case at a time under `cargo test`: each starts a daemon, makes containers on the docker
/// daemon, and writes in this user's home.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The variable naming the glibc image with `git` the cases run in.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The image when [`IMAGE_VAR`] is unset: `docker_live`'s.
const DEFAULT_IMAGE: &str = "buildpack-deps:resolute-scm";

/// The server the rig's host runs for: no run of another server is ever touched.
const SERVER: &str = "ssh-docker-live";

/// This box's name, as a host with sessions says it.
const DRIVER: &str = "drv";

/// Long enough for a first open (an upload, a container made) or a probe on a loaded box.
const BUDGET: Duration = Duration::from_secs(600);

/// How long a remote effect is given to land, or a killed process to disappear.
const SETTLE: Duration = Duration::from_secs(15);

fn image() -> String {
    std::env::var(IMAGE_VAR)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_IMAGE.to_owned())
}

/// `docker` on `PATH` when `docker version` answers; `None`, with the reason printed, otherwise.
fn docker_or_skip(case: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(program) = std::env::split_paths(&path)
        .map(|dir| dir.join("docker"))
        .find(|candidate| candidate.is_file())
    else {
        eprintln!("{case}: skipped: no `docker` on PATH");
        return None;
    };
    match Command::new(&program)
        .arg("version")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Some(program),
        Ok(out) => {
            eprintln!(
                "{case}: skipped: `docker version` failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            None
        }
        Err(err) => {
            eprintln!("{case}: skipped: `docker version` did not run: {err}");
            None
        }
    }
}

/// A daemon and this box's docker, or `None` with the reason printed.
fn sshd_and_docker_or_skip(case: &str) -> Option<(tempfile::TempDir, Sshd, PathBuf)> {
    let docker = docker_or_skip(case)?;
    let scratch = tempfile::tempdir().expect("scratch");
    match Sshd::start(scratch.path().join("sshd")) {
        Ok(sshd) => Some((scratch, sshd, docker)),
        Err(why) => {
            eprintln!("{case}: skipped: {why}");
            None
        }
    }
}

/// `docker <args>` on this box (the remote's daemon: the remote is this box), its output
/// whatever it is.
fn docker(program: &Path, args: &[&str]) -> Output {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("docker {args:?} did not run: {err}"))
}

/// `docker <args>`, which must succeed: its stdout, trimmed.
fn docker_ok(program: &Path, args: &[&str]) -> String {
    let out = docker(program, args);
    assert!(
        out.status.success(),
        "docker {args:?} failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `docker <args>` for a removal, its answer ignored.
fn docker_quiet(program: &Path, args: &[&str]) {
    let _ = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// `image`'s ID, pulled first when it is absent.
fn image_id(program: &Path, image: &str) -> String {
    let inspect = ["image", "inspect", "--format", "{{.Id}}", image];
    let out = docker(program, &inspect);
    if out.status.success() {
        return String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    docker_ok(program, &["pull", "--quiet", image]);
    docker_ok(program, &inspect)
}

/// Whether docker has a container, or a volume, `name`.
fn has(program: &Path, what: &str, name: &str) -> bool {
    docker(program, &[what, "inspect", name]).status.success()
}

/// The ids of `target`'s probe containers, by their labels.
fn probe_containers(program: &Path, target: TargetId) -> Vec<String> {
    let out = docker(
        program,
        &[
            "ps",
            "-aq",
            "--filter",
            &format!("label={LABEL_ROLE}={ROLE_PROBE}"),
            "--filter",
            &format!("label={LABEL_TARGET}={target}"),
        ],
    );
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// An ssh_docker target on the daemon (`localhost`) from the live image, its probe's digest
/// `digest`, its container box `bound`.
fn binding(target: TargetId, digest: Option<String>, bound: Option<BoxId>) -> TargetBinding {
    let now = Utc::now();
    TargetBinding {
        target: Target {
            id: target,
            name: "live ssh docker".to_owned(),
            kind: TargetKind::SshDocker,
            locator: json!({ "host": "localhost", "image": image() }),
            box_id: bound,
            probed_at: digest.as_ref().map(|_| now),
            probed_by: None,
            probe_error: None,
            image_digest: digest,
            retired_at: None,
            created_at: now,
            updated_at: now,
        },
        bound: None,
        host: None,
    }
}

/// The daemon's login directory, as `printf %s "$HOME"` answers it there: what the host's open
/// reads.
async fn remote_home(sshd: &Sshd) -> PathBuf {
    let out = SshChannel::new(sshd.cli(), sshd.dest(), ".".to_owned())
        .exec(&ExecSpec {
            verb: "home",
            argv: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "printf %s \"$HOME\"".to_owned(),
            ],
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: Duration::from_secs(60),
        })
        .await
        .unwrap_or_else(|err| panic!("the login directory: {err}\n{}", sshd.log()));
    assert!(out.ok(), "{out:?}");
    PathBuf::from(out.stdout)
}

/// The directories above `file`, innermost first, up to (not with) `~/.cache`, that are not
/// there yet: what the upload makes and the rig removes.
fn made_dirs(home: &Path, file: &Path) -> Vec<PathBuf> {
    let stop = Path::new(HELPER_DIR)
        .components()
        .next()
        .map(|first| home.join(first));
    let mut made = Vec::new();
    let mut dir = file.parent().map(Path::to_path_buf);
    while let Some(at) = dir {
        if at.exists() || Some(&at) == stop.as_ref() || !at.starts_with(home) {
            break;
        }
        made.push(at.clone());
        dir = at.parent().map(Path::to_path_buf);
    }
    made
}

/// What a case leaves in this user's home and on the daemon, removed when dropped: the runs'
/// containers and volumes, the target's home volume and probe containers, the runs' directories,
/// the helper's upload, and `htui-runs` when the case made it.
struct Leftovers {
    docker: PathBuf,
    home: PathBuf,
    target: TargetId,
    runs: Mutex<Vec<RunId>>,
    had_runs_dir: bool,
    helper_dirs: Vec<PathBuf>,
}

impl Leftovers {
    fn new(docker: &Path, home: &Path, target: TargetId, helper: &HelperBinary) -> Self {
        Self {
            docker: docker.to_path_buf(),
            home: home.to_path_buf(),
            target,
            runs: Mutex::default(),
            had_runs_dir: home.join(RUNS_DIR).exists(),
            helper_dirs: made_dirs(home, &home.join(helper.remote_path())),
        }
    }

    /// A new run, remembered.
    fn run(&self) -> RunId {
        let run = RunId::from_uuid(Uuid::new_v4());
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(run);
        run
    }
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        // The containers first: removing one ends every process of it, and frees its volumes.
        let runs = self
            .runs
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for run in &runs {
            let name = run_name(*run);
            docker_quiet(&self.docker, &["rm", "-f", &name]);
            docker_quiet(&self.docker, &["volume", "rm", "-f", &name]);
        }
        for id in probe_containers(&self.docker, self.target) {
            docker_quiet(&self.docker, &["rm", "-f", &id]);
        }
        docker_quiet(
            &self.docker,
            &["volume", "rm", "-f", &home_volume(self.target)],
        );
        for run in &runs {
            let _ = std::fs::remove_dir_all(self.home.join(RUNS_DIR).join(run.to_string()));
        }
        if let Some(first) = self.helper_dirs.first() {
            let _ = std::fs::remove_dir_all(first);
        }
        for dir in self.helper_dirs.iter().skip(1) {
            let _ = std::fs::remove_dir(dir);
        }
        if !self.had_runs_dir {
            let _ = std::fs::remove_dir(self.home.join(RUNS_DIR));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// P43: the probe
// ---------------------------------------------------------------------------------------------

/// A report for `child` with `git` among its tools, as `htui child-probe` prints one.
fn report(child: BoxId, os_version: &str) -> ChildProbeReport {
    let now = Utc::now();
    ChildProbeReport {
        protocol: CHILD_PROBE_PROTOCOL,
        os_family: OsFamily::Linux,
        arch: std::env::consts::ARCH.to_owned(),
        htui_version: "9.9.9".to_owned(),
        spec_error: None,
        probe: BoxProbe {
            box_id: child,
            os_version: os_version.to_owned(),
            cpu: "a live CPU".to_owned(),
            ram_mb: None,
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
            probed_at: now,
        },
        agents: Vec::new(),
    }
}

/// A helper script standing in for `htui`: `--version` answers; `child-probe` reads its input
/// and prints `container` inside a container (where docker made `/.dockerenv`), `machine`
/// elsewhere. Uploaded to the remote for the machine step, and bound into the probe container
/// at `HELPER_PATH` for the image step.
fn probe_helper(machine: &ChildProbeReport, container: &ChildProbeReport) -> String {
    let machine = serde_json::to_string(machine).expect("the report serialises");
    let container = serde_json::to_string(container).expect("the report serialises");
    format!(
        "#!/bin/sh\ncase $1 in\n  --version) echo 'htui 9.9.9'; exit 0 ;;\n  child-probe) ;;\n  \
         *) exit 2 ;;\nesac\ncat >/dev/null\nif [ -e /.dockerenv ]; then\ncat <<'EOF'\n\
         {container}\nEOF\nelse\ncat <<'EOF'\n{machine}\nEOF\nfi\n"
    )
}

/// Plan P43 end to end: the machine step over real ssh (platform, canary, upload, `--version`,
/// the forwarding check, `child-probe` of the machine), the remote login's identity, `docker
/// info` of the daemon, then the image step on that daemon (the image's ID, the home volume, a
/// probe container with the uploaded helper bound, `child-probe` of the container box). Each
/// step reports its own box; no probe container is left.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn the_probe_runs_the_machine_step_then_the_image_step_on_the_remotes_daemon() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let case = "the_probe_runs_the_machine_step_then_the_image_step_on_the_remotes_daemon";
    let Some((scratch, sshd, program)) = sshd_and_docker_or_skip(case) else {
        return;
    };
    let digest = image_id(&program, &image());
    let (machine, container, target) = (BoxId::new(), BoxId::new(), TargetId::new());
    let helper = scratch.path().join("bin").join("htui");
    write_executable(
        &helper,
        probe_helper(
            &report(machine, "the machine"),
            &report(container, "the container"),
        ),
    );
    let helper = HelperBinary::at(&helper).await.expect("the helper hashes");
    let home = remote_home(&sshd).await;
    let _leftovers = Leftovers::new(&program, &home, target, &helper);
    let host = SshHost::new(sshd.cli(), BoxId::new(), SERVER, helper);
    let bound = binding(target, None, Some(container));
    let req = ProbeRequest {
        binding: &bound,
        spec_overlay: None,
        agents: Vec::new(),
        existing: Vec::new(),
        scratch: scratch.path().join("probe"),
        now: Utc::now(),
    };

    let probe = tokio::time::timeout(BUDGET, probe_target(&host, &req, machine))
        .await
        .expect("the probe ends in time")
        .unwrap_or_else(|err| panic!("the probe: {err}\n{}", sshd.log()));
    assert_eq!(
        probe.machine.image_digest, None,
        "the machine runs no image"
    );
    assert_eq!(probe.machine.report.probe.box_id, machine);
    assert_eq!(probe.machine.report.probe.os_version, "the machine");
    assert_eq!(
        probe.container.image_digest.as_deref(),
        Some(digest.as_str())
    );
    assert_eq!(probe.container.report.probe.box_id, container);
    assert_eq!(probe.container.report.probe.os_version, "the container");
    assert!(
        probe_containers(&program, target).is_empty(),
        "the probe container is gone"
    );
    assert!(
        has(&program, "volume", &home_volume(target)),
        "the target's home volume is made"
    );
    assert!(
        home.join(host.helper().remote_path()).is_file(),
        "the helper was uploaded to the login directory"
    );
}

// ---------------------------------------------------------------------------------------------
// P40, P41, P23: sessions in the run's container
// ---------------------------------------------------------------------------------------------

/// `sh -c <script>` as the launch.
fn sh(script: &str) -> ResolvedLaunch {
    ResolvedLaunch {
        command: "sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        env: BTreeMap::new(),
        env_remove: Vec::new(),
    }
}

/// A sleep no other process runs: `sleep 1000.<n>`, found by its command line.
fn unique_sleep() -> String {
    format!("sleep 1000.{}", Uuid::new_v4().as_u128() % 1_000_000_000)
}

/// The token the session wrapper is handed: the word after `htui-session`.
fn token_of(wrapped: &Wrapped) -> String {
    let command = wrapped.local.args.last().expect("a command string");
    let (_, rest) = command
        .split_once(" htui-session ")
        .expect("the session wrapper");
    rest.split(' ').next().expect("a token").to_owned()
}

/// SIGKILL to the local client's whole group: the link drops, the container runs on.
fn sigkill_client(spawned: &Spawned) {
    let pid = spawned.pid().expect("the client runs");
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stderr(Stdio::null())
        .status();
}

/// A real daemon, a host with sessions over it uploading the fake helper, the run container's
/// target, and this box's relay listener, which each session's forward reaches.
struct Rig {
    host: SshDockerHost,
    binding: TargetBinding,
    program: PathBuf,
    home: PathBuf,
    _listener: UnixListener,
    /// Declared before the daemon: it removes the containers first.
    leftovers: Leftovers,
    sshd: Sshd,
    _scratch: tempfile::TempDir,
}

impl Rig {
    /// `None`, with the reason printed, on a box without ssh or docker.
    async fn new(case: &str) -> Option<Self> {
        let (scratch, sshd, program) = sshd_and_docker_or_skip(case)?;
        let digest = image_id(&program, &image());
        let helper = write_fake_helper(&scratch.path().join("b"));
        let helper = HelperBinary::at(&helper)
            .await
            .expect("the fake helper hashes");
        let relay = scratch.path().join("r.sock");
        let listener = UnixListener::bind(&relay).expect("the relay binds");
        let home = remote_home(&sshd).await;
        let target = TargetId::new();
        let leftovers = Leftovers::new(&program, &home, target, &helper);
        let path = relay.to_string_lossy().into_owned();
        let host = SshDockerHost::new(
            SshHost::new(sshd.cli(), BoxId::new(), SERVER, helper).with_sessions(SshSessions {
                relay: Some(std::sync::Arc::new(move || Ok(Some(path.clone())))),
                run_dirs: scratch.path().join("sessions"),
                driver: DRIVER.to_owned(),
            }),
        );
        Some(Self {
            host,
            binding: binding(target, Some(digest), None),
            program,
            home,
            _listener: listener,
            leftovers,
            sshd,
            _scratch: scratch,
        })
    }

    /// A new run, opened: its place on the remote and its container there.
    async fn opened(&self) -> RunId {
        let run = self.leftovers.run();
        self.open(run).await;
        assert!(
            has(&self.program, "container", &run_name(run)),
            "the run's container is made"
        );
        run
    }

    /// `run` opened again (each session's open: the sweep in its container).
    async fn open(&self, run: RunId) {
        tokio::time::timeout(BUDGET, self.host.open(&self.binding, run))
            .await
            .expect("the open ends in time")
            .unwrap_or_else(|err| panic!("the run opens: {err}\n{}", self.sshd.log()));
    }

    /// `<home>/htui-runs/<run>/.htui`, which the container sees at `REMOTE_SESSION_DIR`.
    fn dir(&self, run: RunId) -> PathBuf {
        self.home
            .join(RUNS_DIR)
            .join(run.to_string())
            .join(SESSION_DIR)
    }

    /// The host-side socket of `token`'s forward.
    fn sock(&self, run: RunId, token: &str) -> PathBuf {
        self.dir(run).join(format!("{token}.sock"))
    }

    /// Every `*.sock` under the run's `.htui`.
    fn sockets(&self, run: RunId) -> BTreeSet<PathBuf> {
        std::fs::read_dir(self.dir(run))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "sock"))
            .collect()
    }

    /// The command lines of `run`'s container's processes holding `pattern`, read inside it.
    fn in_container(&self, run: RunId, pattern: &str) -> Vec<String> {
        let out = docker(
            &self.program,
            &[
                "exec",
                &run_name(run),
                "sh",
                "-c",
                "for d in /proc/[0-9]*; do tr '\\000' ' ' <\"$d/cmdline\" 2>/dev/null; echo; done",
            ],
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|line| line.contains(pattern))
            .map(str::to_owned)
            .collect()
    }

    /// Waits until a process holding `pattern` runs in `run`'s container (`present`), or none
    /// does.
    async fn await_in_container(&self, run: RunId, pattern: &str, present: bool, why: &str) {
        let deadline = Instant::now() + SETTLE;
        loop {
            let found = self.in_container(run, pattern);
            if found.is_empty() != present {
                return;
            }
            assert!(Instant::now() < deadline, "{why}: {found:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// A session of `run` running `launch`, wrapped with stdin and spawned as the adapters
    /// spawn it: its token and the client, once `pattern` runs in the container.
    async fn session(
        &self,
        run: RunId,
        launch: &ResolvedLaunch,
        pattern: &str,
    ) -> (String, Spawned) {
        let wrapped = self
            .host
            .session(run)
            .expect("an opened run has a session")
            .decorator
            .wrap(launch, Path::new("."), true)
            .expect("wrap");
        let token = token_of(&wrapped);
        let spawned = spawn_wrapped(wrapped).await.expect("the client spawns");
        self.await_in_container(run, pattern, true, "the agent never started")
            .await;
        (token, spawned)
    }
}

/// Plan P40: `kill()` (an adapter's `kill_tree`) ends the session's whole group in the
/// container, through an exec of its own on the master, and removes its forward's socket.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn a_sessions_group_in_the_container_dies_by_its_kill() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(rig) = Rig::new("a_sessions_group_in_the_container_dies_by_its_kill").await else {
        return;
    };
    let run = rig.opened().await;
    let sleep = unique_sleep();
    let (token, mut spawned) = rig
        .session(run, &sh(&format!("{sleep} & {sleep}; wait")), &sleep)
        .await;
    assert!(
        rig.in_container(run, &sleep).len() >= 2,
        "both sleeps run in the container"
    );
    assert!(
        rig.sock(run, &token).symlink_metadata().is_ok(),
        "sshd made the session's forward"
    );

    spawned.kill_tree().await.expect("the kill");
    rig.await_in_container(run, &sleep, false, "the group outlived its kill")
        .await;
    assert!(
        rig.sock(run, &token).symlink_metadata().is_err(),
        "the kill removed the socket"
    );
    let _ = tokio::time::timeout(SETTLE, spawned.wait()).await;
    drop(spawned);

    rig.host.release(run).await.expect("the run is released");
    assert!(!has(&rig.program, "container", &run_name(run)));
    assert!(!has(&rig.program, "volume", &run_name(run)));
    assert!(!rig.dir(run).exists(), "htui-runs/<run> is gone");
}

/// Plan P41: the local client SIGKILLed (a dropped link) leaves the agent running in the
/// container; the run's next open, through the sweep inside the container, kills its group and
/// removes its socket, while a live session of the same run is spared.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn a_killed_client_leaves_the_agent_in_the_container_until_the_runs_next_open() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(rig) =
        Rig::new("a_killed_client_leaves_the_agent_in_the_container_until_the_runs_next_open")
            .await
    else {
        return;
    };
    let run = rig.opened().await;
    let (dead_sleep, live_sleep) = (unique_sleep(), unique_sleep());
    let (dead, client) = rig.session(run, &sh(&dead_sleep), &dead_sleep).await;
    let (live, mut held) = rig.session(run, &sh(&live_sleep), &live_sleep).await;

    sigkill_client(&client);
    drop(client);
    // Past the pid file's time, so the next open's mark is later than it.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !rig.in_container(run, &dead_sleep).is_empty(),
        "the agent died with its client: plan P41 assumes it does not"
    );
    assert_eq!(
        rig.host.ssh().tokens().live(run),
        std::slice::from_ref(&live)
    );

    rig.open(run).await;
    rig.await_in_container(run, &dead_sleep, false, "the sweep left the dead session")
        .await;
    assert!(
        rig.sock(run, &dead).symlink_metadata().is_err(),
        "the sweep removed its socket"
    );
    assert!(
        !rig.in_container(run, &live_sleep).is_empty(),
        "the live session survives the sweep"
    );
    assert_eq!(
        rig.sockets(run),
        BTreeSet::from([rig.sock(run, &live)]),
        "only the live session's forward is left under .htui"
    );

    held.kill_tree().await.expect("the kill");
    rig.await_in_container(
        run,
        &live_sleep,
        false,
        "the live session outlived its kill",
    )
    .await;
    let _ = tokio::time::timeout(SETTLE, held.wait()).await;
    drop(held);
    rig.host.release(run).await.expect("the run is released");
}

/// Plan P23 over the hop: two sessions in a row on one run, and two turns of one session, never
/// reuse a token or a socket path, and every one of them runs in the container and ends 0.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn two_sessions_in_a_row_in_one_container_never_collide() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(rig) = Rig::new("two_sessions_in_a_row_in_one_container_never_collide").await else {
        return;
    };
    let run = rig.opened().await;
    let first = rig.host.session(run).expect("a session");
    let second = rig.host.session(run).expect("another");
    let mut tokens = BTreeSet::new();
    for (n, session) in [&first, &first, &second].into_iter().enumerate() {
        let wrapped = session
            .decorator
            .wrap(
                &sh("test -e /.dockerenv && echo turn"),
                Path::new("."),
                true,
            )
            .expect("wrap");
        assert!(tokens.insert(token_of(&wrapped)), "turn {n}: a fresh token");
        let mut spawned = spawn_wrapped(wrapped).await.expect("the client spawns");
        drop(spawned.take_stdin());
        let out = tokio::time::timeout(Duration::from_secs(120), spawned.read_stdout_to_end())
            .await
            .expect("the turn ends in time")
            .expect("stdout");
        let status = spawned.wait().await.expect("wait");
        assert!(
            status.success(),
            "turn {n}: {status:?}: {:?}\n{}",
            spawned.stderr_tail(),
            rig.sshd.log()
        );
        assert_eq!(out, "turn\n", "turn {n}: it ran in the container");
        rig.open(run).await;
    }
    assert_eq!(rig.sockets(run).len(), 3, "one forward each, none reused");
    rig.host.release(run).await.expect("the run is released");
    assert!(!has(&rig.program, "container", &run_name(run)));
}
