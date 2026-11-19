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
//! Under nextest they share the single-thread `live-docker` group (`.config/nextest.toml`); under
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

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use chrono::Utc;
use htui_agent::docker::channel::DockerChannel;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser};
use htui_agent::docker::{
    container_gone, container_stopped, home_volume, program_not_found, run_name,
};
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

/// The image when [`IMAGE_VAR`] is unset: Debian's with `git`. Trixie, not bookworm: a helper
/// built on this box's glibc (2.39) does not run on bookworm's 2.36, and the `htui` cases mount
/// it, so all three crates use one image.
const DEFAULT_IMAGE: &str = "buildpack-deps:trixie-scm";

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
                probe_error: None,
                image_digest: Some(digest),
                retired_at: None,
                created_at: now,
                updated_at: now,
            },
            bound: None,
            host: None,
        };
        let host = DockerHost::new(DockerCli::at(&program), BoxId::new(), user, helper);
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
