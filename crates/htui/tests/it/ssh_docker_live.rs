//! MOD-131 M3 T11: agent sessions in an ssh_docker target's container against a **real** `sshd`
//! and a **real** docker daemon, with this build's `htui` as the helper uploaded to the remote
//! and bound into the container at `HELPER_PATH`: the twins of `ssh_live`'s sessions (on the
//! remote machine) and `docker_live`'s relay cases (in a container here).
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
//! single-thread `live-docker-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
//! `ONE_AT_A_TIME` lock serialises them.
//!
//! The image is `HTUI_TEST_DOCKER_IMAGE`, a glibc image with `git` whose glibc is at least the one
//! this build links (by default [`DEFAULT_IMAGE`], as `docker_live`'s). The remote is this box and
//! this user: the helper lands in `~/.cache/htui/helper`, each run in `~/htui-runs/<run>`, and
//! every process in the container is a process of this box, which `ps` here lists. The rig
//! removes the runs' containers and volumes, the target's home volume, the runs and the upload,
//! even when a case fails.
//!
//! What it pins, which the fake helper cannot (plan P49, amendment A1): the real helper's
//! `target-session` accepts the container's session paths under `/opt/htui/.htui`, links the
//! relay address to the session's forward, and keeps the CLI config in a memfd.
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, ExitStatus, Output, Stdio};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use chrono::Utc;
use htui_agent::docker::container::{REMOTE_SESSION_DIR, RelaySource};
use htui_agent::docker::{HELPER_PATH, HOME_DIR, home_volume, run_name};
use htui_agent::launch::ResolvedLaunch;
use htui_agent::placement::{TargetSession, Wrapped};
use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::docker::SshDockerHost;
use htui_agent::ssh::host::{
    HELPER_DIR, HelperBinary, RUNS_DIR, SESSION_DIR, SshHost, SshSessions,
};
use htui_agent::ssh::testkit::Sshd;
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, RunId, StepId, Target, TargetBinding, TargetId, TargetKind, Transport,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::store::{MemStore, StepFence};
use htui_mcp::channel::{HandshakeLine, HandshakeReply};
use htui_mcp::{ENV_ADDR, ENV_TOKEN, McpHost, RELAY_VERSION, Refusal, Token};
use htui_orch::target::docker::relay_source;
use htui_orch::tools::{ToolHost, ToolScope};
use htui_store::Backend;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt as _, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use uuid::Uuid;

/// One case at a time under `cargo test`: each starts a daemon, makes containers on the docker
/// daemon, and writes in this user's home.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// This build's `htui`: the helper the open uploads and the container binds.
const HTUI: &str = env!("CARGO_BIN_EXE_htui");

/// The variable naming the glibc image with `git`.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The image when [`IMAGE_VAR`] is unset: `docker_live`'s.
const DEFAULT_IMAGE: &str = "buildpack-deps:resolute-scm";

/// The server the rig's host runs for.
const SERVER: &str = "ssh-docker-live";

/// Long enough for the upload of a debug build, a container made, and a handshake on a loaded
/// box.
const BUDGET: Duration = Duration::from_secs(600);

/// How long one answer of a running agent may take.
const ANSWER: Duration = Duration::from_secs(60);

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
    match Process::new(&program)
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

/// `docker <args>` on this box (the remote's daemon), its output whatever it is.
fn docker(program: &Path, args: &[&str]) -> Output {
    Process::new(program)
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
    let _ = Process::new(program)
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

/// The daemon's login directory, as `printf %s "$HOME"` answers it there.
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

/// A real daemon, this box's docker as the remote's, and an ssh_docker host with sessions over
/// them uploading this build. Dropping it removes what its runs left on the daemon and in this
/// user's home before the daemon stops.
struct Rig {
    host: SshDockerHost,
    binding: TargetBinding,
    program: PathBuf,
    home: PathBuf,
    runs: Mutex<Vec<RunId>>,
    had_runs_dir: bool,
    helper_dirs: Vec<PathBuf>,
    sshd: Sshd,
    scratch: tempfile::TempDir,
}

impl Rig {
    /// `None`, with the reason printed, on a box without ssh or docker.
    async fn new(case: &str, relay: Option<RelaySource>) -> Option<Self> {
        let program = docker_or_skip(case)?;
        let scratch = tempfile::tempdir().expect("scratch");
        let sshd = match Sshd::start(scratch.path().join("sshd")) {
            Ok(sshd) => sshd,
            Err(why) => {
                eprintln!("{case}: skipped: {why}");
                return None;
            }
        };
        let image = std::env::var(IMAGE_VAR)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_IMAGE.to_owned());
        let digest = image_id(&program, &image);
        let home = remote_home(&sshd).await;
        let helper = HelperBinary::at(HTUI)
            .await
            .expect("this build's htui hashes");
        let helper_dirs = made_dirs(&home, &home.join(helper.remote_path()));
        let host = SshDockerHost::new(
            SshHost::new(
                sshd.cli(),
                BoxId::from_uuid(Uuid::from_u128(0xa)),
                SERVER,
                helper,
            )
            .with_sessions(SshSessions {
                relay,
                run_dirs: scratch.path().join("sessions"),
                driver: "drv".to_owned(),
            }),
        );
        let now = Utc::now();
        let binding = TargetBinding {
            target: Target {
                id: TargetId::new(),
                name: "live ssh docker".to_owned(),
                kind: TargetKind::SshDocker,
                locator: json!({ "host": "localhost", "image": image }),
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
        Some(Self {
            host,
            binding,
            program,
            had_runs_dir: home.join(RUNS_DIR).exists(),
            home,
            runs: Mutex::default(),
            helper_dirs,
            sshd,
            scratch,
        })
    }

    /// A new run, opened: the helper is uploaded and the container made then.
    async fn opened(&self) -> RunId {
        let run = RunId::from_uuid(Uuid::new_v4());
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(run);
        tokio::time::timeout(BUDGET, self.host.open(&self.binding, run))
            .await
            .expect("the run opens in time")
            .unwrap_or_else(|err| panic!("the run opens: {err}\n{}", self.sshd.log()));
        run
    }

    /// `<home>/htui-runs/<run>/.htui`, the container's `/opt/htui/.htui`.
    fn dir(&self, run: RunId) -> PathBuf {
        self.home
            .join(RUNS_DIR)
            .join(run.to_string())
            .join(SESSION_DIR)
    }

    /// `path` in the container (under `/opt/htui/.htui`) as this box sees it.
    fn here(&self, run: RunId, path: &str) -> PathBuf {
        let rest = path
            .strip_prefix(REMOTE_SESSION_DIR)
            .unwrap_or_else(|| panic!("{path} is not under {REMOTE_SESSION_DIR}"));
        self.dir(run).join(rest.trim_start_matches('/'))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let runs = self
            .runs
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for run in &runs {
            let name = run_name(*run);
            docker_quiet(&self.program, &["rm", "-f", &name]);
            docker_quiet(&self.program, &["volume", "rm", "-f", &name]);
            let _ = std::fs::remove_dir_all(self.home.join(RUNS_DIR).join(run.to_string()));
        }
        docker_quiet(
            &self.program,
            &["volume", "rm", "-f", &home_volume(self.binding.target.id)],
        );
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

/// The token the session wrapper is handed: the word after `htui-session`.
fn token_of(wrapped: &Wrapped) -> String {
    let command = wrapped.local.args.last().expect("a command string");
    let (_, rest) = command
        .split_once(" htui-session ")
        .expect("the session wrapper");
    rest.split(' ').next().expect("a token").to_owned()
}

/// The client of `launch` through `session`'s decorator, spawned as `spawn_wrapped` spawns it
/// (htui's own names stripped), its preamble written: the client and what was wrapped (whose
/// remote keeps the token live).
async fn spawn(session: &TargetSession, launch: &ResolvedLaunch) -> (Child, Wrapped) {
    let wrapped = session
        .decorator
        .wrap(launch, Path::new("."), true)
        .expect("the launch is carried into the container");
    let mut command = Command::new(&wrapped.local.command);
    command
        .args(&wrapped.local.args)
        .envs(&wrapped.local.env)
        .current_dir(&wrapped.local_cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for name in htui_core::secret::HTUI_OWN_ENV {
        command.env_remove(name);
    }
    let mut child = command.spawn().expect("the ssh client spawns");
    let preamble = wrapped
        .preamble
        .as_ref()
        .expect("a session carries a preamble")
        .encode()
        .expect("the preamble encodes");
    let stdin = child.stdin.as_mut().expect("stdin is piped");
    stdin.write_all(&preamble).await.expect("the preamble");
    stdin.flush().await.expect("flush");
    (child, wrapped)
}

/// Closes stdin and waits: the exit status, the rest of stdout and the whole stderr.
async fn finish(mut child: Child) -> (ExitStatus, String, String) {
    drop(child.stdin.take());
    let output = tokio::time::timeout(ANSWER, child.wait_with_output())
        .await
        .expect("the client exits in time")
        .expect("wait");
    (
        output.status,
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The next line of `stdout`, within [`ANSWER`]; the client's stderr in the panic otherwise.
async fn next_line(child: &mut Child, stdout: &mut Lines<BufReader<ChildStdout>>) -> String {
    match tokio::time::timeout(ANSWER, stdout.next_line()).await {
        Ok(Ok(Some(line))) => line,
        other => {
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), pipe.read_to_string(&mut stderr))
                        .await;
            }
            panic!("no line: {other:?}; stderr: {stderr}");
        }
    }
}

/// A scope for the lease; nothing of it is read by `tools/list`.
fn scope() -> ToolScope {
    ToolScope {
        run_id: RunId::new(),
        step_id: StepId::new(),
        project_id: ids::PROJECT_HTUI,
        workspace_id: None,
        item_id: None,
        box_id: ids::BOX,
        work_box_id: ids::BOX,
        user: ids::USER,
        fence: StepFence::Unleased,
        output_kind: None,
        hostname: HostnameLine::Omitted,
        command_queue: false,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: Transport::Acp,
        toolbox_writes: false,
        coordinator: None,
    }
}

/// One request in, its response out.
async fn exchange(
    child: &mut Child,
    stdout: &mut Lines<BufReader<ChildStdout>>,
    request: Value,
) -> Value {
    let stdin = child.stdin.as_mut().expect("stdin is piped");
    stdin
        .write_all(format!("{request}\n").as_bytes())
        .await
        .expect("write");
    stdin.flush().await.expect("flush");
    let line = next_line(child, stdout).await;
    let answer: Value = serde_json::from_str(&line).expect("a JSON line");
    assert_eq!(answer["id"], request["id"], "{answer}");
    answer
}

/// Plan P42 with the real helper (mirroring `docker_live`'s relay case): an agent in the run's
/// container starts `/opt/htui/bin/htui mcp` from the relayed spec, and lists htui's tools
/// through its session's `/opt/htui/.htui/<sid>.addr`, a link the helper made to its process's
/// forward, which reaches this box's relay. The helper removes the forward's socket at the end;
/// the address stays. The token rides in the preamble, never on an argument.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn an_agent_in_the_remote_container_lists_htuis_tools_through_the_forwarded_relay() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let tools = Arc::new(
        McpHost::new(Backend::memory(MemStore::demo()))
            .expect("a host")
            .with_binary(PathBuf::from(HTUI)),
    );
    let Some(rig) = Rig::new(
        "an_agent_in_the_remote_container_lists_htuis_tools_through_the_forwarded_relay",
        Some(relay_source(Arc::clone(&tools) as Arc<dyn ToolHost>)),
    )
    .await
    else {
        return;
    };
    let run = rig.opened().await;
    let session = rig.host.session(run).expect("a session");
    let relay = session.relay.clone().expect("the relay is open");
    assert_eq!(relay.binary, HELPER_PATH);
    assert_eq!(
        Path::new(&relay.address).parent(),
        Some(Path::new(REMOTE_SESSION_DIR)),
        "{}",
        relay.address
    );

    let lease = tools.open(scope()).expect("a lease");
    let spec = tools.relayed(&lease.spec, &relay.binary, &relay.address);
    assert_eq!(spec.command, HELPER_PATH);
    assert_eq!(spec.args, ["mcp"]);
    let token = spec.env[ENV_TOKEN].clone();
    let launch = ResolvedLaunch {
        command: spec.command.clone(),
        args: spec.args.clone(),
        env: spec.env.clone(),
        env_remove: Vec::new(),
    };

    let (mut child, wrapped) = spawn(&session, &launch).await;
    assert!(
        wrapped.local.args.iter().all(|arg| !arg.contains(&token)),
        "the token is never an argument: {:?}",
        wrapped.local.args
    );
    let socket = format!("{REMOTE_SESSION_DIR}/{}.sock", token_of(&wrapped));
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let init = exchange(
        &mut child,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
               "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                          "clientInfo": {"name": "ssh_docker_live"}}}),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "htui", "{init}");
    let list = exchange(
        &mut child,
        &mut stdout,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"))
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"box_profile"), "{names:?}");
    assert_eq!(
        std::fs::read_link(rig.here(run, &relay.address)).expect("the address is a link"),
        PathBuf::from(&socket),
        "the address names this process's forward, as the container sees it"
    );
    drop(stdout);
    let (status, _, stderr) = finish(child).await;
    assert_eq!(status.code(), Some(0), "{status}; stderr: {stderr}");
    assert!(
        std::fs::symlink_metadata(rig.here(run, &socket)).is_err(),
        "the helper removed its forward's socket"
    );
    assert!(
        std::fs::symlink_metadata(rig.here(run, &relay.address)).is_ok(),
        "the address stays"
    );
    drop(wrapped);
    drop(lease);
    rig.host.release(run).await.expect("the run is released");
    assert!(!rig.dir(run).exists());
    assert!(
        !docker(&rig.program, &["container", "inspect", &run_name(run)])
            .status
            .success(),
        "the container is gone"
    );
}

/// MOD-11 B-12 across ssh and into the container: a relay on this box whose `RELAY_VERSION` is
/// not the helper's refuses the handshake, and `htui mcp` in the container exits 3 with the
/// reason on stderr, which `docker exec` and the ssh client pass through.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn a_mismatched_relay_version_exits_3_in_the_remote_container() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let relay_dir = tempfile::tempdir().expect("a directory");
    let socket = relay_dir.path().join("s");
    let listener = UnixListener::bind(&socket).expect("the stand-in relay binds");
    let other = "0.0.0+relay.0".to_owned();
    let answer = other.clone();
    let stand_in = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the helper connects");
        let mut reader = std::io::BufReader::new(stream.try_clone().expect("a second handle"));
        let mut line = String::new();
        std::io::BufRead::read_line(&mut reader, &mut line).expect("the handshake line");
        let hello: HandshakeLine = serde_json::from_str(&line).expect("a handshake");
        let reply = HandshakeReply {
            ok: false,
            reason: Some(
                Refusal::Version {
                    host: answer,
                    relay: hello.version.clone(),
                }
                .to_string(),
            ),
        };
        let mut bytes = serde_json::to_vec(&reply).expect("the reply serialises");
        bytes.push(b'\n');
        std::io::Write::write_all(&mut &stream, &bytes).expect("the reply is written");
        hello
    });
    let path = socket.to_string_lossy().into_owned();
    let Some(rig) = Rig::new(
        "a_mismatched_relay_version_exits_3_in_the_remote_container",
        Some(Arc::new(move || Ok(Some(path.clone())))),
    )
    .await
    else {
        return;
    };
    let run = rig.opened().await;
    let session = rig.host.session(run).expect("a session");
    let relay = session.relay.clone().expect("the relay is open");

    let token = Token::mint();
    let launch = ResolvedLaunch {
        command: relay.binary.clone(),
        args: vec!["mcp".to_owned()],
        env: BTreeMap::from([
            (ENV_ADDR.to_owned(), relay.address.clone()),
            (ENV_TOKEN.to_owned(), token.as_str().to_owned()),
        ]),
        env_remove: Vec::new(),
    };
    let (child, wrapped) = spawn(&session, &launch).await;
    let (status, _, stderr) = finish(child).await;
    assert_eq!(status.code(), Some(3), "{status}; stderr: {stderr}");
    assert!(stderr.contains("version mismatch"), "{stderr}");
    assert!(
        stderr.contains(&other),
        "the host's version is named: {stderr}"
    );
    assert!(
        !stderr.contains(token.as_str()),
        "stderr never names the token"
    );
    let hello = stand_in.join().expect("the stand-in relay answered");
    assert_eq!(hello.version, RELAY_VERSION, "the helper is this build");
    assert_eq!(hello.token, token.as_str());
    drop(wrapped);
    rig.host.release(run).await.expect("the run is released");
}

/// The variable the run's secret rides in.
const SECRET_VAR: &str = "SSH_DOCKER_LIVE_RUN_SECRET";

/// The staged config's name under the session's `mcp_dir`.
const CFG_NAME: &str = "c.json";

/// R-SEC-2 and P42 in the container: a run secret and the relay token reach the agent, in its
/// environment and in its CLI config, which the helper keeps in a memfd: `cat` through the
/// config's `/proc/<helper>/fd/<n>` link gives the text. Neither value is on the local client's
/// argv, on any process's `ps` line (the container's are this box's), in any file under the
/// remote home (the run's `.htui` with it) written while the session ran, or in any file of the
/// container's home or `/opt/htui/.htui`; the staged link goes with the session.
#[tokio::test]
#[ignore = "needs sshd and a docker daemon"]
async fn a_secret_and_the_token_reach_the_agent_in_the_container_and_no_argument_or_file() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(rig) = Rig::new(
        "a_secret_and_the_token_reach_the_agent_in_the_container_and_no_argument_or_file",
        None,
    )
    .await
    else {
        return;
    };
    let run = rig.opened().await;
    let session = rig.host.session(run).expect("a session");
    let mcp_dir = session.mcp_dir.clone().expect("a CLI config directory");
    assert_eq!(mcp_dir.there, Path::new(REMOTE_SESSION_DIR).join("cfg"));
    let secret = format!("s3cret-{}", Uuid::new_v4().simple());
    let token = Token::mint().as_str().to_owned();
    let text =
        format!("{{\"mcpServers\":{{\"htui\":{{\"env\":{{\"{ENV_TOKEN}\":\"{token}\"}}}}}}}}");
    std::fs::create_dir_all(&mcp_dir.here).expect("the run's own directory");
    std::fs::write(mcp_dir.here.join(CFG_NAME), &text).expect("the config");
    let there = mcp_dir.there.join(CFG_NAME);
    let script = format!(
        "c=${{1#--mcp-config=}}; l=$(readlink \"$c\"); p=${{l#/proc/}}; p=${{p%%/fd/*}}; \
         printf 'S=%s\\nT=%s\\nL=%s\\nH=' \"${SECRET_VAR}\" \"${ENV_TOKEN}\" \"$l\"; \
         tr '\\000' ' ' <\"/proc/$p/cmdline\"; printf '\\n'; \
         cat \"$l\"; printf '\\nEND\\n'; cat >/dev/null"
    );
    let launch = ResolvedLaunch {
        command: "sh".to_owned(),
        args: vec![
            "-c".to_owned(),
            script,
            "agent".to_owned(),
            format!("--mcp-config={}", there.display()),
        ],
        env: BTreeMap::from([
            (SECRET_VAR.to_owned(), secret.clone()),
            (ENV_TOKEN.to_owned(), token.clone()),
        ]),
        env_remove: Vec::new(),
    };
    // Every file written under the home from here on is read for the values.
    let stamp = rig.scratch.path().join("stamp");
    std::fs::write(&stamp, "").expect("the stamp");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let (mut child, wrapped) = spawn(&session, &launch).await;
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let mut said = Vec::new();
    loop {
        let line = next_line(&mut child, &mut stdout).await;
        if line == "END" {
            break;
        }
        said.push(line);
    }
    assert_eq!(said[0], format!("S={secret}"), "the secret is in the env");
    assert_eq!(said[1], format!("T={token}"), "the token is in the env");
    let link = said[2].strip_prefix("L=").expect("the link line");
    let (_, fd) = link
        .strip_prefix("/proc/")
        .and_then(|rest| rest.split_once("/fd/"))
        .unwrap_or_else(|| panic!("the config is a memfd's link: {said:?}"));
    assert!(fd.parse::<u32>().is_ok(), "{link}: a descriptor number");
    let holder = said[3].strip_prefix("H=").expect("the holder line");
    assert!(
        holder.contains("target-session"),
        "the helper holds the memfd: {holder}"
    );
    assert_eq!(
        said[4..].join("\n"),
        text,
        "cat through the link gives the text"
    );
    let staged = rig.here(run, &there.to_string_lossy());
    assert!(
        std::fs::symlink_metadata(&staged).is_ok_and(|meta| meta.file_type().is_symlink()),
        "the staged path is a link while the session runs"
    );

    // Nowhere else: the local argv, any process's `ps` line, any file written meanwhile.
    for value in [&secret, &token] {
        assert!(
            wrapped
                .local
                .args
                .iter()
                .all(|arg| !arg.contains(value.as_str())),
            "a value on the client's argv: {:?}",
            wrapped.local.args
        );
    }
    let ps = Process::new("ps")
        .args(["-e", "-ww", "-o", "args="])
        .stdin(Stdio::null())
        .output()
        .expect("ps runs");
    assert!(ps.status.success(), "{ps:?}");
    let lines = String::from_utf8_lossy(&ps.stdout);
    assert!(
        lines.contains("target-session"),
        "the helper is listed: {lines}"
    );
    for value in [&secret, &token] {
        assert!(
            !lines.contains(value.as_str()),
            "a value on a process's ps line"
        );
    }
    for file in written_since(&rig.home, &stamp) {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let bytes = String::from_utf8_lossy(&bytes);
        for value in [&secret, &token] {
            assert!(
                !bytes.contains(value.as_str()),
                "a value in {}",
                file.display()
            );
        }
    }

    let (status, _, stderr) = finish(child).await;
    assert_eq!(status.code(), Some(0), "{status}; stderr: {stderr}");
    assert!(
        std::fs::symlink_metadata(&staged).is_err(),
        "the staged link goes with the session"
    );
    let found = files_in_container_holding(&rig.program, run, &[&secret, &token]);
    assert_eq!(
        found, "",
        "a value in a file of the container's home or session directory"
    );
    drop(wrapped);
    rig.host.release(run).await.expect("the run is released");
}

/// Every regular file under `home` modified after `stamp`, `target` directories (cargo's
/// builds) skipped, as `find` lists them.
fn written_since(home: &Path, stamp: &Path) -> Vec<PathBuf> {
    let out = Process::new("find")
        .arg(home)
        .args(["-name", "target", "-prune", "-o", "-type", "f", "-newer"])
        .arg(stamp)
        .arg("-print0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .expect("find runs");
    out.stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .collect()
}

/// The files of `run`'s container's home and session directory holding any of `values`, as
/// `grep -rlF` lists them inside it (an unreadable file skipped): the values go in on its
/// stdin, never on an argument.
fn files_in_container_holding(program: &Path, run: RunId, values: &[&str]) -> String {
    let mut grep = Process::new(program)
        .args(["exec", "-i", &run_name(run), "grep", "-rlFs", "-f", "-"])
        .args([HOME_DIR, REMOTE_SESSION_DIR])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("docker exec runs");
    {
        let mut stdin = grep.stdin.take().expect("stdin is piped");
        for value in values {
            writeln!(stdin, "{value}").expect("a pattern");
        }
    }
    let out = grep.wait_with_output().expect("grep ends");
    assert!(
        matches!(out.status.code(), Some(0..=2)),
        "grep in the container: {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// MOD-131 M4 T8 (plan P64): an in-app install on an ssh_docker target over a real `sshd` and
/// the real docker daemon behind it, the twin of `install`'s `on_target` ssh_docker case over
/// the fakes, sharing `ssh_live`'s install kit. The tree lands in the target's home volume
/// through an install container; the case reads and marks it through a throwaway container over
/// that volume, as the login's user. The guard removes the target's install and probe
/// containers, its home volume and the helper's upload, even when the case fails.
mod installs {
    use std::path::{Path, PathBuf};
    use std::process::Command as Process;
    use std::time::Duration;

    use htui_agent::docker::{HOME_DIR, home_volume, install_name, probe_name};
    use htui_agent::probe::ProbeStatus;
    use htui_agent::ssh::host::HelperBinary;
    use htui_agent::ssh::testkit::Sshd;
    use htui_core::fixtures::ids;
    use htui_core::model::{NewTarget, TargetId, TargetKind};
    use htui_core::store::{MemStore, ReadStore, WriteStore};
    use htui_store::Backend;
    use serde_json::json;

    use super::{
        DEFAULT_IMAGE, HTUI, IMAGE_VAR, ONE_AT_A_TIME, docker, docker_or_skip, docker_quiet,
        image_id, made_dirs, remote_home,
    };
    use crate::ssh_live::install_kit::{self, MARKER, Registry, TOOL};

    /// Removes, when dropped, what the case left on the daemon and in this user's home.
    struct Leftovers {
        program: PathBuf,
        target: TargetId,
        helper_dirs: Vec<PathBuf>,
    }

    impl Drop for Leftovers {
        fn drop(&mut self) {
            for prefix in [install_name(self.target), probe_name(self.target)] {
                let out = docker(
                    &self.program,
                    &["ps", "-aq", "--filter", &format!("name={prefix}")],
                );
                for id in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                    docker_quiet(&self.program, &["rm", "-f", id]);
                }
            }
            docker_quiet(
                &self.program,
                &["volume", "rm", "-f", &home_volume(self.target)],
            );
            if let Some(first) = self.helper_dirs.first() {
                let _ = std::fs::remove_dir_all(first);
            }
            for dir in self.helper_dirs.iter().skip(1) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }

    /// This user's `id -u`:`id -g`, the login's on the remote and so the containers' user.
    fn this_user() -> String {
        let id = |flag: &str| {
            let out = Process::new("id").arg(flag).output().expect("id runs");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        format!("{}:{}", id("-u"), id("-g"))
    }

    /// `sh -c script _ path` in a throwaway container of `image` over the target's home volume
    /// at [`HOME_DIR`], as this user: whether it exited 0.
    fn in_home(program: &Path, image: &str, target: TargetId, script: &str, path: &Path) -> bool {
        let volume = format!("{}:{HOME_DIR}", home_volume(target));
        let path = path.to_string_lossy();
        docker(
            program,
            &[
                "run",
                "--rm",
                "--user",
                &this_user(),
                "-v",
                &volume,
                "--entrypoint",
                "sh",
                image,
                "-c",
                script,
                "sh",
                &path,
            ],
        )
        .status
        .success()
    }

    /// P51, P53, P57 to P59 through a real daemon and docker: the plan's root is in the home
    /// volume, the install runs this build's `target-install` in an install container, the
    /// re-probe's image probe finds the tree and records the row `ready` from this box; the same
    /// plan confirmed again installs the same version over it, the first tree replaced.
    #[tokio::test]
    #[ignore = "needs ssh, sshd and docker; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn an_install_lands_in_the_home_volume_and_a_second_of_the_same_version_replaces_it() {
        const CASE: &str =
            "an_install_lands_in_the_home_volume_and_a_second_of_the_same_version_replaces_it";
        let _turn = ONE_AT_A_TIME.lock().await;
        let Some(program) = docker_or_skip(CASE) else {
            return;
        };
        let scratch = tempfile::tempdir().expect("scratch");
        let sshd = match Sshd::start(scratch.path().join("sshd")) {
            Ok(sshd) => sshd,
            Err(why) => {
                eprintln!("{CASE}: skipped: {why}");
                return;
            }
        };
        let image = std::env::var(IMAGE_VAR)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_IMAGE.to_owned());
        image_id(&program, &image);
        let home = remote_home(&sshd).await;
        let helper = HelperBinary::at(HTUI)
            .await
            .expect("this build's htui hashes");

        let registry = Registry::start().await;
        let store = MemStore::demo();
        let agent = install_kit::only_row(&store).await;
        let backend = Backend::memory(store.clone());
        let target = store
            .create_target(NewTarget {
                id: TargetId::new(),
                name: "live ssh docker".to_owned(),
                kind: TargetKind::SshDocker,
                locator: json!({ "host": sshd.dest().host, "image": image }),
            })
            .await
            .expect("a target")
            .id;
        let _leftovers = Leftovers {
            program: program.clone(),
            target,
            helper_dirs: made_dirs(&home, &home.join(helper.remote_path())),
        };
        let mut runtime = install_kit::runtime(&registry, scratch.path(), sshd.cli());
        install_kit::bind(&mut runtime, &backend, target, || sshd.log()).await;

        let plan = install_kit::plan(&mut runtime, &backend, target, agent).await;
        assert_eq!(plan.home, Path::new(HOME_DIR), "the container's home");
        assert!(
            plan.plan.root.starts_with(HOME_DIR),
            "the root is in the home volume: {}",
            plan.plan.root.display()
        );
        assert_eq!(plan.place, format!("image {image} on {}", sshd.dest().host));

        let first = install_kit::confirm(&mut runtime, &backend, &plan).await;
        let (dir, _) = install_kit::installed(&first);
        assert!(dir.starts_with(&plan.plan.root), "{}", dir.display());
        let tool = dir.join(TOOL);
        assert!(
            in_home(&program, &image, target, "test -f \"$1\"", &tool),
            "the tree is in the home volume: {}",
            tool.display()
        );
        assert_eq!(
            install_kit::stored_status(&store, target, agent).await,
            Some(ProbeStatus::Ready)
        );
        let written = store.target(target).await.expect("the target");
        assert_eq!(written.probed_by, Some(ids::BOX), "this box re-probed it");
        assert_eq!(written.probe_error, None);

        let marker = dir.join(MARKER);
        assert!(
            in_home(&program, &image, target, ": >\"$1\"", &marker),
            "the marker is written"
        );
        let second = install_kit::confirm(&mut runtime, &backend, &plan).await;
        let (again, digest_changed) = install_kit::installed(&second);
        assert_eq!(again, dir, "the same version's directory");
        assert!(!digest_changed, "the same archive");
        assert!(
            in_home(&program, &image, target, "test -f \"$1\"", &tool),
            "the new tree is in place"
        );
        assert!(
            in_home(&program, &image, target, "test ! -e \"$1\"", &marker),
            "the first tree was replaced"
        );
        assert_eq!(
            install_kit::stored_status(&store, target, agent).await,
            Some(ProbeStatus::Ready)
        );
        runtime.shutdown(Duration::ZERO).await;
        // Every install and probe container went with its site.
        for prefix in [install_name(target), probe_name(target)] {
            let out = docker(
                &program,
                &["ps", "-aq", "--filter", &format!("name={prefix}")],
            );
            assert!(
                String::from_utf8_lossy(&out.stdout).trim().is_empty(),
                "a {prefix} container is left"
            );
        }
    }
}
