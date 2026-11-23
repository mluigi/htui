//! MOD-44 M2 T3 (plan P20, P21, P22): a session's launch carried into a run's container by
//! `htui_agent::docker::launch::DockerLauncher`, driven over the fake docker CLI.
//!
//! The fake runs every `docker exec` on this box under `setsid -w`, so these cases spawn the real
//! wrapped launch, read what the command saw, and stop it through the real signal and kill
//! scripts, without a docker daemon. Real signal delivery inside a container is the live suite's.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use htui_agent::docker::channel::{KILL_SCRIPT, SIGNAL_SCRIPT};
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::launch::{DockerLauncher, SESSION_WRAPPER};
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{RUN_ROOT, container_gone, env_name_refused, env_name_reserved};
use htui_agent::error::DriverError;
use htui_agent::launch::{ResolvedLaunch, Spawned, StopSignal, spawn};
use htui_agent::placement::{LaunchDecorator, Wrapped};

const CTR: &str = "htui-run-launch";

/// How long a stop is given to land before the case calls it missing.
const WINDOW: Duration = Duration::from_secs(5);

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn launch(command: &str, args: &[&str], env: &[(&str, &str)], remove: &[&str]) -> ResolvedLaunch {
    ResolvedLaunch {
        command: command.to_owned(),
        args: strings(args),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        env_remove: strings(remove),
    }
}

/// `sh -c <script>` as the launch, with `env` passed by name.
fn sh(script: &str, env: &[(&str, &str)], remove: &[&str]) -> ResolvedLaunch {
    launch("sh", &["-c", script], env, remove)
}

/// A fake docker with one running container, `CTR`, and a launcher into it whose local
/// directory is `local`.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeDocker,
    local: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = FakeDocker::new(scratch.path().join("docker"));
        fake.set_status(CTR, "running");
        let local = scratch.path().join("run-dir");
        std::fs::create_dir_all(&local).expect("the run's directory");
        Self {
            scratch,
            fake,
            local,
        }
    }

    fn launcher(&self) -> DockerLauncher {
        DockerLauncher::new(
            DockerCli::at(self.fake.program()),
            CTR.to_owned(),
            Some(self.local.clone()),
        )
    }

    fn program(&self) -> String {
        self.fake.program().to_str().expect("utf-8").to_owned()
    }

    async fn spawn(&self, launch: &ResolvedLaunch, stdin: bool) -> (Spawned, String) {
        let wrapped = self
            .launcher()
            .wrap(launch, Path::new(RUN_ROOT), stdin)
            .expect("wrap");
        let token = token_of(&wrapped);
        let spawned = spawn(&wrapped.local, &wrapped.local_cwd)
            .await
            .expect("spawn the client")
            .with_remote(wrapped.remote);
        (spawned, token)
    }

    fn pid_file(&self, token: &str) -> PathBuf {
        self.fake
            .container_dir(CTR)
            .join("tmp")
            .join(format!("htui-exec-{token}.pid"))
    }

    /// The pid the session wrapper recorded for `token`, waiting for it.
    async fn inner_pid(&self, token: &str) -> u32 {
        let deadline = tokio::time::Instant::now() + WINDOW;
        loop {
            if let Some(pid) = std::fs::read_to_string(self.pid_file(token))
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the wrapper never recorded its pid"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits until the fake logged `call`, failing past [`WINDOW`].
    async fn await_call(&self, call: &[String]) {
        let deadline = tokio::time::Instant::now() + WINDOW;
        while !self.fake.calls().iter().any(|made| made == call) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "never called {call:?}; calls: {:?}",
                self.fake.calls()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// The token the session wrapper is handed: the argument after `htui-session`.
fn token_of(wrapped: &Wrapped) -> String {
    let args = &wrapped.local.args;
    let at = args
        .iter()
        .position(|arg| arg == "htui-session")
        .expect("htui-session");
    args[at + 1].clone()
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
        // After the command: state, ppid, pgrp.
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let running = !matches!(fields.first(), Some(&("Z" | "X")));
        if running && fields.get(2).and_then(|pgrp| pgrp.parse::<u32>().ok()) == Some(pgid) {
            found.push(pid);
        }
    }
    found
}

// ---------------------------------------------------------------------------------------------
// P21: the argv
// ---------------------------------------------------------------------------------------------

#[test]
fn the_session_argv_is_pinned() {
    let rig = Rig::new();
    let own = htui_core::secret::HTUI_OWN_ENV[0];
    let launch = launch(
        "agent",
        &["--flag", "value"],
        &[
            ("HTUI_T3_B", "value-b"),
            ("HTUI_T3_A", "value-a"),
            ("HTUI_SESSION", "1"),
            (own, "postgres://secret@db/htui"),
        ],
        &["HTUI_T3_GONE", "HTUI_T3_ALSO"],
    );
    let wrapped = rig
        .launcher()
        .wrap(&launch, Path::new("/htui/htui-runs/r/repo"), true)
        .expect("wrap");
    let token = token_of(&wrapped);
    uuid::Uuid::parse_str(&token).expect("the token is a uuid");

    assert_eq!(wrapped.local.command, rig.program());
    let want = strings(&[
        "exec",
        "-i",
        "-w",
        "/htui/htui-runs/r/repo",
        "-e",
        "HTUI_SESSION",
        "-e",
        "HTUI_T3_A",
        "-e",
        "HTUI_T3_B",
        CTR,
        "sh",
        "-c",
        SESSION_WRAPPER,
        "htui-session",
        &token,
        "2",
        "HTUI_T3_GONE",
        "HTUI_T3_ALSO",
        "agent",
        "--flag",
        "value",
    ]);
    assert_eq!(wrapped.local.args, want);
    assert!(
        !wrapped.local.args.iter().any(|arg| arg == "--"
            || arg == "-u"
            || arg == "-t"
            || arg.contains("value-")
            || arg.contains("secret")),
        "no `--`, `-u`, `-t` and no value in any argument: {:?}",
        wrapped.local.args
    );
    assert_eq!(
        wrapped.local.env.get("HTUI_T3_A").map(String::as_str),
        Some("value-a")
    );
    assert_eq!(
        wrapped.local.env.get("HTUI_T3_B").map(String::as_str),
        Some("value-b")
    );
    assert!(
        !wrapped.local.env.contains_key(own),
        "htui's own names never reach the client"
    );
    assert!(wrapped.local.env_remove.is_empty());
    assert_eq!(wrapped.local_cwd, rig.local);

    // A command reads end of file: no `-i`.
    let command = rig
        .launcher()
        .wrap(&launch, Path::new("/htui"), false)
        .expect("wrap");
    assert_eq!(command.local.args[..3], strings(&["exec", "-w", "/htui"]));
    assert_ne!(token_of(&command), token, "every wrap has its own token");
    assert!(rig.fake.calls().is_empty(), "a wrap calls nothing");
}

#[test]
fn a_relative_cwd_is_under_the_run_root_and_no_local_dir_is_the_temp_dir() {
    let rig = Rig::new();
    let bare = DockerLauncher::new(DockerCli::at(rig.fake.program()), CTR.to_owned(), None);
    let wrapped = bare
        .wrap(
            &launch("agent", &[], &[], &[]),
            Path::new("htui-runs/r/repo"),
            true,
        )
        .expect("wrap");
    assert_eq!(
        wrapped.local.args[..4],
        strings(&["exec", "-i", "-w", "/htui/htui-runs/r/repo"])
    );
    assert_eq!(wrapped.local_cwd, std::env::temp_dir());
}

#[test]
fn a_bad_environment_name_is_refused_before_any_call() {
    let rig = Rig::new();
    for bad in ["", "HTUI_A=B", "HTUI_\0NUL"] {
        let launch = launch("agent", &[], &[("HTUI_FINE", "1"), (bad, "x")], &[]);
        match rig.launcher().wrap(&launch, Path::new(RUN_ROOT), true) {
            Err(DriverError::Spawn(said)) => assert_eq!(said, env_name_refused(bad)),
            other => panic!("{bad:?}: expected a spawn error, got {other:?}"),
        }
    }
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
    assert!(
        !env_name_refused("A\0B").contains('\0'),
        "the name is escaped"
    );
}

#[test]
fn the_launcher_describes_its_container_and_classifies_dockers_failures() {
    let rig = Rig::new();
    let launcher = rig.launcher();
    assert_eq!(launcher.describe(), format!("container {CTR}"));
    assert_eq!(
        launcher.classify(
            Some(1),
            &format!("Error response from daemon: No such container: {CTR}\n")
        ),
        Some(container_gone(CTR))
    );
    // MOD-44 R1 A-H1: past the wrapper's started line, every line is the process's own.
    assert_eq!(
        launcher.classify(
            Some(1),
            "htui-exec: started\nCannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n"
        ),
        None
    );
    assert_eq!(
        launcher.classify(Some(3), "htui-exec: started\nthe agent's own failure\n"),
        None
    );
    assert_eq!(launcher.classify(Some(0), ""), None);
    // Without it the exec never started, so a line no pattern knows is docker's too.
    assert!(
        launcher
            .classify(
                Some(1),
                "Error response from daemon: Container 3f2a9c is restarting\n"
            )
            .is_some_and(|said| said.contains(CTR))
    );
}

/// MOD-44 R1 A-H1: a placed command that prints docker's own message on its stderr and exits 1
/// is classified as its own: the client's stderr starts with the wrapper's started line.
#[tokio::test]
async fn a_commands_lookalike_on_stderr_is_not_dockers_failure() {
    let rig = Rig::new();
    let launcher = rig.launcher();
    let wrapped = launcher
        .wrap(
            &sh(
                "echo 'Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?' >&2; exit 1",
                &[],
                &[],
            ),
            Path::new(RUN_ROOT),
            false,
        )
        .expect("wrap");
    let mut spawned = spawn(&wrapped.local, &wrapped.local_cwd)
        .await
        .expect("spawn")
        .with_remote(wrapped.remote);
    let status = spawned.wait().await.expect("wait");
    let _ = spawned.read_stdout_to_end().await;
    let stderr = spawned.stderr_tail().join("\n");
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Cannot connect"), "{stderr}");
    assert_eq!(launcher.classify(status.code(), &stderr), None, "{stderr}");
}

/// MOD-44 R1 A-M3: a launch name the local docker client reads for its own configuration is
/// refused, so a launch's environment cannot point the client at another daemon.
#[test]
fn a_name_the_docker_client_reads_is_refused() {
    let rig = Rig::new();
    for name in [
        "DOCKER_HOST",
        "DOCKER_CONTEXT",
        "DOCKER_CONFIG",
        "DOCKER_TLS_VERIFY",
        "DOCKER_CERT_PATH",
        "HOME",
    ] {
        let launch = launch("agent", &[], &[("HTUI_FINE", "1"), (name, "x")], &[]);
        match rig.launcher().wrap(&launch, Path::new(RUN_ROOT), true) {
            Err(DriverError::Spawn(said)) => assert_eq!(said, env_name_reserved(name)),
            other => panic!("{name}: expected a spawn error, got {other:?}"),
        }
    }
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
}

/// MOD-44 R1 A-L2: a name to unset that is no shell identifier is skipped, and the wrapper
/// goes on to the command.
#[tokio::test]
async fn an_unset_name_that_is_no_identifier_is_skipped() {
    let rig = Rig::new();
    let (mut spawned, _) = rig
        .spawn(
            &sh(
                r#"printf '%s' "${HTUI_T3_GONE-unset}""#,
                &[("HTUI_T3_GONE", "x")],
                &["NOT-AN-ID", "HTUI_T3_GONE", "", "9LIVES"],
            ),
            false,
        )
        .await;
    let out = spawned.read_stdout_to_end().await.expect("stdout");
    let status = spawned.wait().await.expect("wait");
    assert!(status.success(), "{status:?}: {:?}", spawned.stderr_tail());
    assert_eq!(out, "unset");
}

/// MOD-44 R1 A-M4: a session given its own `TMPDIR` is still killed: the pid file's place does
/// not follow the exec's environment.
#[tokio::test]
async fn a_session_with_its_own_tmpdir_is_still_killed() {
    let rig = Rig::new();
    let elsewhere = rig.scratch.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("elsewhere");
    let elsewhere = elsewhere.to_str().expect("utf-8").to_owned();
    let (mut spawned, token) = rig
        .spawn(&sh("sleep 1000", &[("TMPDIR", &elsewhere)], &[]), true)
        .await;
    let inner = rig.inner_pid(&token).await;

    spawned.kill_tree().await.expect("kill");
    let _ = spawned.wait().await;
    let deadline = tokio::time::Instant::now() + WINDOW;
    loop {
        let left = running_in_group(inner);
        if left.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "group {inner} still runs {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------------------------------------
// P22: the environment in the container
// ---------------------------------------------------------------------------------------------

/// A named value reaches the command; a name the client holds but does not pass does not; an
/// unset name is unset even when it is passed.
#[tokio::test]
async fn the_command_sees_the_named_values_only() {
    let rig = Rig::new();
    let launch = sh(
        r#"printf '%s|%s|%s' "$HTUI_T3_SECRET" "${HTUI_T3_UNPASSED-absent}" "${HTUI_T3_UNSET-unset}""#,
        &[("HTUI_T3_SECRET", "s3cret value"), ("HTUI_T3_UNSET", "x")],
        &["HTUI_T3_UNSET"],
    );
    let mut wrapped = rig
        .launcher()
        .wrap(&launch, Path::new(RUN_ROOT), false)
        .expect("wrap");
    // The client holds a value it was never asked to pass.
    wrapped
        .local
        .env
        .insert("HTUI_T3_UNPASSED".to_owned(), "leaked".to_owned());
    let mut spawned = spawn(&wrapped.local, &wrapped.local_cwd)
        .await
        .expect("spawn")
        .with_remote(wrapped.remote);

    let out = spawned.read_stdout_to_end().await.expect("stdout");
    let status = spawned.wait().await.expect("wait");
    assert!(status.success(), "{status:?}: {:?}", spawned.stderr_tail());
    assert_eq!(out, "s3cret value|absent|unset");
}

/// A session reads its stdin through `-i`.
#[tokio::test]
async fn a_session_reads_its_stdin() {
    use tokio::io::AsyncWriteExt as _;

    let rig = Rig::new();
    let (mut spawned, _) = rig.spawn(&sh("cat", &[], &[]), true).await;
    let mut stdin = spawned.take_stdin().expect("stdin").into_inner();
    stdin.write_all(b"hello").await.expect("write");
    stdin.shutdown().await.expect("close");
    drop(stdin);
    assert_eq!(spawned.read_stdout_to_end().await.expect("stdout"), "hello");
    assert!(spawned.wait().await.expect("wait").success());
}

// ---------------------------------------------------------------------------------------------
// P20, P21: the remote stop
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_signal_runs_the_signal_script_in_the_container() {
    let rig = Rig::new();
    let (mut spawned, token) = rig.spawn(&sh("sleep 1000", &[], &[]), true).await;
    rig.inner_pid(&token).await;

    spawned.signal(StopSignal::Interrupt).expect("signal");
    rig.await_call(&strings(&[
        "exec",
        CTR,
        "sh",
        "-c",
        SIGNAL_SCRIPT,
        "htui-signal",
        &token,
        "INT",
    ]))
    .await;

    spawned.kill_tree().await.ok();
    let _ = spawned.wait().await;
}

#[tokio::test]
async fn terminate_is_term() {
    let rig = Rig::new();
    let (mut spawned, token) = rig.spawn(&sh("sleep 1000", &[], &[]), true).await;
    rig.inner_pid(&token).await;

    spawned.signal(StopSignal::Terminate).expect("signal");
    rig.await_call(&strings(&[
        "exec",
        CTR,
        "sh",
        "-c",
        SIGNAL_SCRIPT,
        "htui-signal",
        &token,
        "TERM",
    ]))
    .await;

    spawned.kill_tree().await.ok();
    let _ = spawned.wait().await;
}

#[tokio::test]
async fn kill_tree_runs_the_kill_script_and_leaves_no_process_of_the_group() {
    let rig = Rig::new();
    let (mut spawned, token) = rig
        .spawn(&sh("sleep 1000 & sleep 1000; wait", &[], &[]), true)
        .await;
    let inner = rig.inner_pid(&token).await;
    assert!(!running_in_group(inner).is_empty(), "the group runs");

    spawned.kill_tree().await.expect("kill");
    let _ = spawned.wait().await;

    let kill = strings(&["exec", CTR, "sh", "-c", KILL_SCRIPT, "htui-kill", &token]);
    assert!(rig.fake.calls().contains(&kill), "{:?}", rig.fake.calls());
    let deadline = tokio::time::Instant::now() + WINDOW;
    loop {
        let left = running_in_group(inner);
        if left.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "group {inner} still runs {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !rig.pid_file(&token).exists(),
        "the kill removed the pid file"
    );
    drop(rig.scratch);
}
