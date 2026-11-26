//! MOD-44 M1 T8: the docker channel and the run container against **real** docker, the twins of
//! `docker_channel` and `docker_host`, which pin the same behaviour over the fake docker CLI.
//!
//! `#[ignore]` by default: every case needs a docker daemon this box can drive, and pulls its
//! image when it is absent. A box where `docker version` fails **skips** each case with the reason
//! printed. Run them on a host with docker:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^docker_live::/)'
//! ```
//!
//! Under nextest they share the single-thread `live-docker-ssh` group (`.config/nextest.toml`); under
//! `cargo test` the module's `ONE_AT_A_TIME` lock serialises them.
//!
//! The image is `HTUI_TEST_DOCKER_IMAGE` (a glibc image with `git`, by default
//! [`DEFAULT_IMAGE`]), read and never set. Every case makes its own run and target ids under a box
//! id of its own, so it never touches another case's containers or volumes, and a guard removes
//! what it made even when the case fails.
//!
//! What it pins, which the fake can only assume:
//!
//! - plan P6: real docker's messages for a missing and a stopped container, the exec wrapper's
//!   `not found`, and `git`'s own exits passing through;
//! - plan P5: the process `docker exec` starts leads its own group inside the container, so the
//!   kill exec after a deadline leaves nothing of the command running;
//! - plan P3: the run and home volumes, and what an exec writes, belong to this box's UID and GID;
//!   a stopped container is started again;
//! - `remove_run` leaves no container and no volume, and `held_runs` sees both before.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use htui_agent::docker::channel::DockerChannel;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser};
use htui_agent::docker::launch::DockerLauncher;
use htui_agent::docker::{
    RUN_ROOT, container_gone, container_stopped, home_volume, program_not_found, run_name,
};
use htui_agent::launch::{RemoteStop, ResolvedLaunch, Spawned, StopSignal, spawn};
use htui_agent::placement::LaunchDecorator;
use htui_agent::target_channel::{ChannelError, ExecSpec, StdinFrom, StdoutTo, TargetChannel};
use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId, TargetKind};
use serde_json::json;

use crate::write_executable::write_executable;

/// One case at a time under `cargo test`: the cases share the daemon, and the group-kill case
/// reads the processes of a container.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The variable naming the glibc image with `git` the cases run in.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The image when [`IMAGE_VAR`] is unset: Ubuntu 26.04 with `git`. Resolute, not trixie/bookworm:
/// a helper built on Ubuntu 26.04's glibc (2.43) does not run on trixie's 2.41 or bookworm's 2.36,
/// and the `htui` cases mount it, so all three crates use one image.
const DEFAULT_IMAGE: &str = "buildpack-deps:resolute-scm";

/// The deadline of every exec but the one the group-kill case times out.
const EXEC_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a killed command's processes may take to disappear.
const SETTLE: Duration = Duration::from_secs(10);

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

/// `docker <args>` on this box, its output whatever it is.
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

/// `image`'s ID, pulled first when it is absent from this box.
fn image_id(program: &Path, image: &str) -> String {
    let inspect = ["image", "inspect", "--format", "{{.Id}}", image];
    let out = docker(program, &inspect);
    if out.status.success() {
        return String::from_utf8_lossy(&out.stdout).trim().to_owned();
    }
    docker_ok(program, &["pull", "--quiet", image]);
    docker_ok(program, &inspect)
}

fn spec(argv: &[&str]) -> ExecSpec {
    ExecSpec {
        verb: "live",
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: EXEC_TIMEOUT,
    }
}

/// One case's world: a host on a box id of its own, over real docker, and a target probed into
/// the live image. Dropping it removes the run's container, its volume and the target's home
/// volume, whatever state the case left them in.
struct Rig {
    scratch: tempfile::TempDir,
    program: PathBuf,
    host: DockerHost,
    binding: TargetBinding,
    run: RunId,
    name: String,
    user: HostUser,
}

impl Rig {
    fn new(program: PathBuf) -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        // The run container binds a helper at `/opt/htui/bin/htui`; these cases never run it.
        let helper = scratch.path().join("bin").join("htui");
        write_executable(&helper, "#!/bin/sh\necho 'htui stand-in'\n");
        let image = image();
        let digest = image_id(&program, &image);
        let user = HostUser::current().expect("linux");
        let now = Utc::now();
        let binding = TargetBinding {
            target: Target {
                id: TargetId::new(),
                name: "live image".to_owned(),
                kind: TargetKind::Docker,
                locator: json!({ "image": image }),
                box_id: None,
                probed_at: Some(now),
                probed_by: None,
                probe_error: None,
                image_digest: Some(digest),
                retired_at: None,
                created_at: now,
                updated_at: now,
            },
            bound: None,
            host: None,
        };
        let host = DockerHost::new(
            DockerCli::at(&program),
            BoxId::new(),
            "live-server-a",
            user,
            helper,
        );
        let run = RunId::new();
        Self {
            scratch,
            program,
            host,
            binding,
            name: run_name(run),
            run,
            user,
        }
    }

    /// The run's container, made and running.
    async fn up(&self) {
        self.host
            .ensure_run(&self.binding, self.run)
            .await
            .expect("the run container runs");
        assert_eq!(self.status().as_deref(), Some("running"));
    }

    fn channel(&self) -> DockerChannel {
        self.host.channel(self.run)
    }

    /// A session's launcher into the run's container (MOD-44 M2 P21).
    fn launcher(&self) -> DockerLauncher {
        DockerLauncher::new(DockerCli::at(&self.program), self.name.clone(), None)
    }

    /// `launch` wrapped into the container in the run root and spawned on this box; the remote
    /// stop is attached and also handed back, to drive it alone.
    async fn spawn(&self, launch: &ResolvedLaunch, stdin: bool) -> (Spawned, Arc<dyn RemoteStop>) {
        let wrapped = self
            .launcher()
            .wrap(launch, Path::new(RUN_ROOT), stdin)
            .expect("wrap");
        let remote = Arc::clone(&wrapped.remote);
        let spawned = spawn(&wrapped.local, &wrapped.local_cwd)
            .await
            .expect("spawn the client")
            .with_remote(wrapped.remote);
        (spawned, remote)
    }

    /// The container's processes whose command line holds `pattern`.
    fn running(&self, pattern: &str) -> Vec<String> {
        self.processes()
            .into_iter()
            .filter(|line| line.contains(pattern) && !line.contains("/proc/[0-9]"))
            .collect()
    }

    /// Waits until a process holding `pattern` runs in the container (`present`), or none does.
    async fn await_running(&self, pattern: &str, present: bool, why: &str) {
        let deadline = Instant::now() + SETTLE;
        loop {
            if self.running(pattern).is_empty() != present {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{why}: {pattern:?} present={present}; all: {:?}",
                self.processes()
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// The pid files the wrappers left in the container's `/tmp`.
    fn pid_files(&self) -> Vec<String> {
        docker_ok(&self.program, &["exec", &self.name, "ls", "-a", "/tmp"])
            .lines()
            .filter(|name| name.starts_with("htui-exec-") && name.ends_with(".pid"))
            .map(str::to_owned)
            .collect()
    }

    /// The container's state, or `None` when docker has no such container.
    fn status(&self) -> Option<String> {
        let out = docker(
            &self.program,
            &[
                "container",
                "inspect",
                "--format",
                "{{.State.Status}}",
                &self.name,
            ],
        );
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Whether docker has the run's volume.
    fn has_volume(&self) -> bool {
        docker(&self.program, &["volume", "inspect", &self.name])
            .status
            .success()
    }

    /// Every process's command line inside the container, one per line, read from `/proc`
    /// (every image has it; not every image has `ps`).
    fn processes(&self) -> Vec<String> {
        let listing = docker_ok(
            &self.program,
            &[
                "exec",
                &self.name,
                "sh",
                "-c",
                "for f in /proc/[0-9]*/cmdline; do tr '\\000' ' ' < \"$f\" 2>/dev/null; echo; done",
            ],
        );
        listing
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let home = home_volume(self.binding.target.id);
        for args in [
            &["rm", "-f", self.name.as_str()][..],
            &["volume", "rm", "-f", self.name.as_str()],
            &["volume", "rm", "-f", home.as_str()],
        ] {
            let _ = Command::new(&self.program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Plan P6 against real docker: a missing and a stopped container are `Unreachable` and named,
/// a program the image lacks is the wrapper's `Spawn`, `git`'s own exits are answers, and a
/// classified exec removes the stdout file it made. `ensure_run` starts the stopped container
/// again.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn the_messages_and_codes_of_real_docker() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("the_messages_and_codes_of_real_docker") else {
        return;
    };
    let rig = Rig::new(program);

    // No container yet: docker's `No such container`.
    match rig.channel().exec(&spec(&["git", "--version"])).await {
        Err(ChannelError::Unreachable(said)) => assert_eq!(said, container_gone(&rig.name)),
        other => panic!("expected Unreachable, got {other:?}"),
    }

    rig.up().await;
    let channel = rig.channel();

    // `git`'s own exits pass through: 128 outside a repository, 1 for an absent key.
    let out = channel
        .exec(&spec(&["git", "-C", ".", "rev-parse", "--verify", "HEAD"]))
        .await
        .expect("git runs");
    assert_eq!(out.code, Some(128), "{out:?}");
    assert!(out.stderr.contains("not a git repository"), "{out:?}");
    let out = channel
        .exec(&spec(&[
            "git",
            "config",
            "--file",
            "absent.cfg",
            "--get",
            "a.b",
        ]))
        .await
        .expect("git runs");
    assert_eq!(out.code, Some(1), "{out:?}");

    // A program the image lacks: the wrapper's `not found`, naming the container.
    match channel
        .exec(&spec(&["htui-no-such-program-anywhere", "x"]))
        .await
    {
        Err(ChannelError::Spawn(said)) => assert_eq!(
            said,
            program_not_found("htui-no-such-program-anywhere", &rig.name)
        ),
        other => panic!("expected Spawn, got {other:?}"),
    }

    // A stopped container: docker's `is not running`, and the stdout file is removed.
    docker_ok(&rig.program, &["stop", "--time", "1", &rig.name]);
    assert_eq!(rig.status().as_deref(), Some("exited"));
    let out_file = rig.scratch.path().join("out.bin");
    let mut to_file = spec(&["git", "--version"]);
    to_file.stdout = StdoutTo::File {
        path: out_file.clone(),
        cap: 1024,
    };
    match channel.exec(&to_file).await {
        Err(ChannelError::Unreachable(said)) => assert_eq!(said, container_stopped(&rig.name)),
        other => panic!("expected Unreachable, got {other:?}"),
    }
    assert!(!out_file.exists(), "a classified exec removes its file");

    // `ensure_run` starts an exited container again, and it answers.
    rig.up().await;
    let out = channel
        .exec(&spec(&["git", "--version"]))
        .await
        .expect("git runs again");
    assert!(out.ok(), "{out:?}");
}

/// Plan P5 against real docker: a command past its deadline is killed with its whole group
/// inside the container (the process `docker exec` starts leads it), and the pid file goes.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn the_deadline_kills_the_whole_group_inside_the_container() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("the_deadline_kills_the_whole_group_inside_the_container")
    else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;

    let mut sleeper = spec(&["sh", "-c", ": > started; sleep 300 & sleep 300"]);
    sleeper.verb = "sleeper";
    sleeper.timeout = Duration::from_secs(2);
    match rig.channel().exec(&sleeper).await {
        Err(ChannelError::TimedOut {
            verb: "sleeper", ..
        }) => {}
        other => panic!("expected TimedOut, got {other:?}"),
    }
    let out = rig
        .channel()
        .exec(&spec(&["test", "-e", "started"]))
        .await
        .expect("test runs");
    assert!(out.ok(), "the command had started: {out:?}");

    let deadline = Instant::now() + SETTLE;
    loop {
        let left: Vec<String> = rig
            .processes()
            .into_iter()
            .filter(|line| line.contains("sleep 300"))
            .collect();
        if left.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the group kill left {left:?} running; all: {:?}",
            rig.processes()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let pid_files = docker_ok(
        &rig.program,
        &["exec", &rig.name, "sh", "-c", "ls -a \"${TMPDIR:-/tmp}\""],
    );
    assert!(
        !pid_files.contains("htui-exec-"),
        "the kill removed the pid file: {pid_files}"
    );
}

/// Plan P3 against real docker: the run volume at `/htui` and the home volume at `/home/htui`
/// belong to this box's UID and GID after `ensure_run`, and so does a file an exec writes.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn the_volumes_and_what_an_exec_writes_belong_to_this_boxs_user() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) =
        docker_or_skip("the_volumes_and_what_an_exec_writes_belong_to_this_boxs_user")
    else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;
    let channel = rig.channel();

    let out = channel
        .exec(&spec(&["sh", "-c", "echo work > written.txt"]))
        .await
        .expect("sh runs");
    assert!(out.ok(), "{out:?}");
    let out = channel
        .exec(&spec(&[
            "stat",
            "-c",
            "%n %u:%g",
            "/htui",
            "/home/htui",
            "written.txt",
        ]))
        .await
        .expect("stat runs");
    assert!(out.ok(), "{out:?}");
    let owner = rig.user.spec();
    assert_eq!(
        out.stdout.lines().collect::<Vec<_>>(),
        [
            format!("/htui {owner}"),
            format!("/home/htui {owner}"),
            format!("written.txt {owner}"),
        ],
        "{out:?}"
    );
}

/// `held_runs` sees the run's container and volume; `remove_run` leaves neither, and a second
/// `remove_run` is done too.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn remove_run_leaves_no_container_or_volume() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("remove_run_leaves_no_container_or_volume") else {
        return;
    };
    let rig = Rig::new(program);
    assert_eq!(rig.host.held_runs().await.expect("held"), Vec::new());
    rig.up().await;
    assert!(rig.has_volume());
    assert_eq!(rig.host.held_runs().await.expect("held"), [rig.run]);

    rig.host.remove_run(rig.run).await.expect("removed");
    assert_eq!(rig.status(), None, "the container is gone");
    assert!(!rig.has_volume(), "the run volume is gone");
    assert_eq!(rig.host.held_runs().await.expect("held"), Vec::new());
    rig.host.remove_run(rig.run).await.expect("removed twice");
}

/// MOD-44 R1 C-H1: two `DockerHost`s sharing one `BoxId` with different `server_id`s ignore each
/// other's run containers and run volumes in `held_runs`, even when only a container or only a
/// volume remains.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn held_runs_ignores_another_servers_container_and_volume() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("held_runs_ignores_another_servers_container_and_volume")
    else {
        return;
    };
    let rig = Rig::new(program);
    let helper = rig.host.helper().to_path_buf();
    let host_a = &rig.host;
    let host_b = DockerHost::new(
        DockerCli::at(&rig.program),
        host_a.box_id(),
        "live-server-b",
        rig.user,
        helper,
    );
    let run_a_vol_only = RunId::new();
    let run_b = RunId::new();
    struct Cleanup {
        program: PathBuf,
        runs: Vec<RunId>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for run in &self.runs {
                let name = run_name(*run);
                for args in [
                    &["rm", "-f", name.as_str()][..],
                    &["volume", "rm", "-f", name.as_str()],
                ] {
                    let _ = Command::new(&self.program)
                        .args(args)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
        }
    }
    let _cleanup = Cleanup {
        program: rig.program.clone(),
        runs: vec![run_a_vol_only, run_b],
    };

    rig.up().await;
    host_a
        .ensure_run(&rig.binding, run_a_vol_only)
        .await
        .expect("host_a volume-only run");
    // Remove container only so server A holds an orphan run volume as well.
    docker_ok(&rig.program, &["rm", "-f", &run_name(run_a_vol_only)]);
    host_b
        .ensure_run(&rig.binding, run_b)
        .await
        .expect("host_b run");

    let mut want_a = vec![rig.run, run_a_vol_only];
    want_a.sort();
    assert_eq!(host_a.held_runs().await.expect("held a"), want_a);
    assert_eq!(host_b.held_runs().await.expect("held b"), vec![run_b]);

    // Check that the server label is present on both container and volume.
    let ctr_label = docker_ok(
        &rig.program,
        &[
            "container",
            "inspect",
            "-f",
            "{{index .Config.Labels \"htui.server\"}}",
            &rig.name,
        ],
    );
    assert_eq!(ctr_label.trim(), "live-server-a");
    let vol_label = docker_ok(
        &rig.program,
        &[
            "volume",
            "inspect",
            "-f",
            "{{index .Labels \"htui.server\"}}",
            &run_name(run_a_vol_only),
        ],
    );
    assert_eq!(vol_label.trim(), "live-server-a");
}

// ---------------------------------------------------------------------------------------------
// MOD-44 M2 T11: agents in the container, against real docker
// ---------------------------------------------------------------------------------------------

/// A launch of `sh -c <script>` with `env` passed by name and `remove` unset by the wrapper.
fn sh_launch(script: &str, env: &[(&str, &str)], remove: &[&str]) -> ResolvedLaunch {
    ResolvedLaunch {
        command: "sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        env_remove: remove.iter().map(|name| (*name).to_owned()).collect(),
    }
}

/// Kills this box's `docker` client of `spawned` alone, as a crash of htui would.
fn kill_the_client_only(spawned: &Spawned) {
    let pid = spawned.pid().expect("the client runs").to_string();
    let status = Command::new("kill")
        .args(["-KILL", &pid])
        .status()
        .expect("kill the client");
    assert!(status.success(), "kill -KILL {pid}");
}

/// Plan P20 against real docker: `docker exec` proxies no stop to the process it started, so
/// killing the local client leaves it running; the remote signal (an `INT` the process traps)
/// and the remote kill reach it inside the container.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_remote_signal_and_a_remote_kill_reach_the_process_inside() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) =
        docker_or_skip("a_remote_signal_and_a_remote_kill_reach_the_process_inside")
    else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;

    // The signal: the trap writes its file and the loop ends.
    let (spawned, remote) = rig
        .spawn(
            &sh_launch(
                "trap 'echo got-int > sig.txt; exit 0' INT; while :; do sleep 1; done # t11-sig",
                &[],
                &[],
            ),
            true,
        )
        .await;
    rig.await_running("t11-sig", true, "the session started")
        .await;
    kill_the_client_only(&spawned);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !rig.running("t11-sig").is_empty(),
        "killing the client alone stops nothing inside: {:?}",
        rig.processes()
    );
    remote.signal(StopSignal::Interrupt).await.expect("signal");
    rig.await_running("t11-sig", false, "the trapped INT ended it")
        .await;
    let out = rig
        .channel()
        .exec(&spec(&["cat", "sig.txt"]))
        .await
        .expect("cat runs");
    assert_eq!(out.stdout, "got-int\n", "{out:?}");
    // The wrapper shell died of the same INT and left its pid file: the session's end always
    // runs the remote kill too (P20), which removes it.
    remote.kill().await.expect("kill");
    drop(spawned);

    // The kill: the whole group goes, its background process too.
    let (spawned, remote) = rig
        .spawn(
            &sh_launch("sleep 300.21 & sleep 300.21; wait", &[], &[]),
            true,
        )
        .await;
    rig.await_running("sleep 300.21", true, "the session started")
        .await;
    kill_the_client_only(&spawned);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !rig.running("sleep 300.21").is_empty(),
        "killing the client alone stops nothing inside: {:?}",
        rig.processes()
    );
    remote.kill().await.expect("kill");
    rig.await_running("sleep 300.21", false, "the remote kill took the group")
        .await;
    assert_eq!(rig.pid_files(), Vec::<String>::new());
    drop(spawned);
}

/// Plan P21, P22 against real docker: `-e NAME` passes the client's value; a name the wrapper
/// unsets is absent even though it was passed; htui's own names (the store's DSN) never reach
/// the container.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn named_values_pass_and_unset_names_and_the_dsn_do_not() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("named_values_pass_and_unset_names_and_the_dsn_do_not")
    else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;

    let value = format!("v-{}", uuid::Uuid::new_v4());
    let dsn = "postgres://t11-user:t11-password@db.invalid/htui";
    let mut env = vec![("HTUI_T11_VALUE", value.as_str()), ("HTUI_T11_GONE", "x")];
    env.extend(
        htui_core::secret::HTUI_OWN_ENV
            .iter()
            .map(|name| (*name, dsn)),
    );
    let (mut spawned, _) = rig
        .spawn(
            &sh_launch(
                r#"printf '%s|%s\n' "$HTUI_T11_VALUE" "${HTUI_T11_GONE-absent}"; env"#,
                &env,
                &["HTUI_T11_GONE"],
            ),
            false,
        )
        .await;
    let out = spawned.read_stdout_to_end().await.expect("stdout");
    let status = spawned.wait().await.expect("wait");
    assert!(status.success(), "{status:?}: {:?}", spawned.stderr_tail());
    let (first, environment) = out.split_once('\n').expect("two parts");
    assert_eq!(first, format!("{value}|absent"));
    assert!(!environment.contains("t11-password"), "{environment}");
    for name in htui_core::secret::HTUI_OWN_ENV {
        assert!(
            !environment.contains(&format!("{name}=")),
            "{name} reached the container: {environment}"
        );
    }
}

/// Plan P22 against real docker: a secret passed by name is in the exec's own environment while
/// it runs, and in neither `docker inspect` of the container, `docker ps --no-trunc` nor the
/// container's `/proc/1/environ`.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn no_secret_reaches_inspect_ps_or_pid_1() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("no_secret_reaches_inspect_ps_or_pid_1") else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;

    let secret = format!("s3cret-{}", uuid::Uuid::new_v4());
    let (spawned, remote) = rig
        .spawn(
            &sh_launch("sleep 300.31", &[("HTUI_T11_SECRET", secret.as_str())], &[]),
            true,
        )
        .await;
    rig.await_running("sleep 300.31", true, "the session started")
        .await;

    // The exec had it: some process in the container holds the value in its environment.
    let held = rig
        .channel()
        .exec(&spec(&[
            "sh",
            "-c",
            "for f in /proc/[0-9]*/environ; do tr '\\000' '\\n' < \"$f\" 2>/dev/null \
             | sed -n 's/^HTUI_T11_SECRET=//p'; done",
        ]))
        .await
        .expect("the scan runs");
    assert!(
        held.stdout.lines().any(|line| line == secret),
        "the exec's environment holds the secret: {held:?}"
    );

    let inspect = docker_ok(&rig.program, &["inspect", &rig.name]);
    assert!(
        !inspect.contains(&secret),
        "docker inspect shows the secret"
    );
    let ps = docker_ok(&rig.program, &["ps", "--no-trunc", "-a"]);
    assert!(!ps.contains(&secret), "docker ps shows the secret");
    let pid_1 = rig
        .channel()
        .exec(&spec(&["cat", "/proc/1/environ"]))
        .await
        .expect("cat runs");
    assert!(!pid_1.stdout.contains(&secret), "pid 1 holds the secret");
    assert!(!pid_1.stdout.contains("HTUI_T11_SECRET"), "{pid_1:?}");

    remote.kill().await.expect("kill");
    rig.await_running("sleep 300.31", false, "the remote kill took it")
        .await;
    drop(spawned);
}

/// MOD-44 P29a against real docker: a placed `command_run` (no stdin, its stderr merged there)
/// streams its output, and at its budget the remote kill stops the command and its background
/// process inside the container, not only the local client.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_placed_command_past_its_budget_is_stopped_inside() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("a_placed_command_past_its_budget_is_stopped_inside") else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;

    let (mut spawned, _) = rig
        .spawn(
            &sh_launch(
                "exec 2>&1\necho begun; sleep 300.41 & sleep 300.41",
                &[],
                &[],
            ),
            false,
        )
        .await;
    rig.await_running("sleep 300.41", true, "the command started")
        .await;
    // The budget: what `PlacedShell` does on every path, the remote group first.
    spawned.kill_tree().await.ok();
    let _ = spawned.wait().await;
    rig.await_running("sleep 300.41", false, "the budget's kill took the group")
        .await;
    assert_eq!(rig.pid_files(), Vec::<String>::new());
}

/// MOD-44 R1 A-H1 against real docker: a command that prints docker's own daemon-down line (a
/// `docker ps` with no daemon in the container) and exits 1 is the command's answer, on the
/// channel and for the launcher's classification.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_commands_lookalike_of_dockers_messages_is_its_answer() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("a_commands_lookalike_of_dockers_messages_is_its_answer")
    else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;
    let script = "echo 'Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is \
                  the docker daemon running?' >&2; exit 1";

    let out = rig
        .channel()
        .exec(&spec(&["sh", "-c", script]))
        .await
        .expect("the command's answer");
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stderr.starts_with("Cannot connect"), "{out:?}");

    let (mut spawned, _) = rig.spawn(&sh_launch(script, &[], &[]), false).await;
    let status = spawned.wait().await.expect("wait");
    let _ = spawned.read_stdout_to_end().await;
    let stderr = spawned.stderr_tail().join("\n");
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert_eq!(
        rig.launcher().classify(status.code(), &stderr),
        None,
        "{stderr}"
    );
}

/// MOD-44 R1 A-M5 against real docker, which it did not bear out: a command that exits while
/// its background process still holds the exec's stdout. `docker exec` answers the exit at once
/// (it does not wait for the background writer), so no deadline passes and no kill is owed.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_background_process_holding_stdout_does_not_hold_the_exec() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) =
        docker_or_skip("a_background_process_holding_stdout_does_not_hold_the_exec")
    else {
        return;
    };
    let rig = Rig::new(program);
    rig.up().await;

    let mut holder = spec(&["sh", "-c", "sleep 300.51 & echo done"]);
    holder.verb = "holder";
    holder.timeout = Duration::from_secs(30);
    let started = Instant::now();
    let out = rig
        .channel()
        .exec(&holder)
        .await
        .expect("docker exec answers the exit");
    assert!(out.ok(), "{out:?}");
    assert_eq!(out.stdout, "done\n", "{out:?}");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "docker exec did not wait for the background writer: {:?}",
        started.elapsed()
    );
}
