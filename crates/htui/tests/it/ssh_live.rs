//! MOD-131 M1 T6: an ssh target probed against a **real** `sshd`, with this build's `htui` as
//! the helper uploaded to the remote, the twin of `ssh_probe`, which runs the same probe over the
//! fake ssh CLI and a helper script.
//!
//! `#[ignore]` by default: the case starts a user-level `sshd`
//! ([`Sshd`](htui_agent::ssh::testkit::Sshd)) on a free `127.0.0.1` port and probes it as
//! `localhost` through the agent runtime ([`AgentRuntime::with_ssh_cli`] over the daemon's
//! `-F` wrapper, [`AgentRuntime::with_ssh_helper`] at `CARGO_BIN_EXE_htui`). A box without
//! `sshd`, `ssh` or `ssh-keygen` **skips** it with the reason printed. Run it where they are:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_live::/)'
//! ```
//!
//! (`HTUI_TEST_SSHD` names the `sshd`, read and never set.) Under nextest it shares the
//! single-thread `live-docker-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
//! `ONE_AT_A_TIME` lock serialises it.
//!
//! The remote is this box and this user, so the helper lands in this user's
//! `~/.cache/htui/helper`; a guard removes what the case put there, even when it fails.
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use htui::agent_worker::{AgentRuntime, ProbedTarget, Served, TargetProbeReport};
use htui::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest, serve};
use htui_agent::registry::DriverFactory;
use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::host::{HELPER_DIR, HelperBinary};
use htui_agent::ssh::testkit::Sshd;
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::fixtures::ids;
use htui_core::model::{BoxKind, OsFamily, TargetId, TargetStatus};
use htui_core::store::{MemStore, ReadStore, WriteStore};
use htui_store::Backend;
use tokio::sync::mpsc;

/// One case at a time under `cargo test`: each starts a daemon and writes in this user's home.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// This build's `htui`: the helper the probe uploads and runs on the remote.
const HTUI: &str = env!("CARGO_BIN_EXE_htui");

/// Long enough for the upload of a debug build and one real probe on a loaded box.
const PROBE_LIMIT: Duration = Duration::from_secs(600);

/// A full probe of `localhost` over real ssh: the platform, the quoting canary, the helper's
/// upload and `--version`, the forwarding check and the real `htui child-probe` there bind a new
/// machine box with `git`, probed from this box, and the target is `ready` (MOD-131 M2 P30).
#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn a_full_probe_of_localhost_binds_a_box_with_git() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let scratch = tempfile::tempdir().expect("scratch");
    let sshd = match Sshd::start(scratch.path().join("sshd")) {
        Ok(sshd) => sshd,
        Err(why) => {
            eprintln!("a_full_probe_of_localhost_binds_a_box_with_git: skipped: {why}");
            return;
        }
    };
    let home = remote_home(&sshd).await;
    let helper = HelperBinary::at(HTUI)
        .await
        .expect("this build's htui hashes");
    let _helper_gone = RemoveOnDrop::new(&home, &helper);

    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let added = serve(
        &backend,
        &StoreRequest::AddSshTarget {
            name: "live".to_owned(),
            host: sshd.dest().host,
            user: None,
            port: None,
        },
    )
    .await;
    let StoreReply::Targets(snapshot) = added else {
        panic!("the add applies: {added:?}");
    };
    let id = snapshot.added.expect("the new row");
    let boxes_before = WriteStore::boxes(&store).await.expect("the boxes").len();
    let mut runtime = AgentRuntime::new(DriverFactory::new())
        .with_ssh_cli(sshd.cli())
        .with_ssh_helper(Path::new(HTUI));

    let report = probed(&mut runtime, &backend, id).await;
    assert_eq!(report.name, "live");
    let outcome = report
        .outcome
        .unwrap_or_else(|err| panic!("the probe: {err}\nsshd said:\n{}", sshd.log()));
    assert!(
        matches!(
            outcome,
            ProbedTarget {
                status: TargetStatus::Ready,
                ..
            }
        ),
        "{outcome:?}"
    );

    let target = store.target(id).await.expect("the target");
    let remote = target.box_id.expect("the target is bound");
    assert_eq!(target.probed_by, Some(ids::BOX), "probed from this box");
    assert_eq!(target.probe_error, None);
    assert_eq!(target.image_digest, None);
    let boxes = WriteStore::boxes(&store).await.expect("the boxes");
    assert_eq!(boxes.len(), boxes_before + 1, "one new box");
    let record = boxes
        .into_iter()
        .find(|record| record.row.id == remote)
        .expect("the remote box is listed");
    assert_eq!(record.row.kind, BoxKind::Machine);
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert_eq!(record.row.hostname, uname_n());
    assert!(
        record.tools.iter().any(|tool| tool.name == "git"),
        "{:?}",
        record.tools
    );
    assert!(
        home.join(helper.remote_path()).is_file(),
        "the helper was uploaded to the login directory"
    );
}

fn envelope(seq: u64, id: TargetId) -> RequestEnvelope {
    RequestEnvelope {
        seq,
        origin: Origin::App,
        request: StoreRequest::ProbeTarget(id),
    }
}

/// Serves one `ProbeTarget` of `id`, awaits the task, and answers the one report it sent.
async fn probed(runtime: &mut AgentRuntime, backend: &Backend, id: TargetId) -> TargetProbeReport {
    let (tx, mut rx) = mpsc::unbounded_channel::<ReplyEnvelope>();
    let served = runtime.serve(backend, &tx, &envelope(1, id)).await;
    assert!(
        matches!(served, Served::Deferred),
        "the probe is spawned, not answered inline"
    );
    runtime.finish_background(PROBE_LIMIT).await;
    let mut replies = Vec::new();
    while let Ok(reply) = rx.try_recv() {
        replies.push(reply);
    }
    assert_eq!(replies.len(), 1, "one reply: {replies:?}");
    match replies.remove(0).reply {
        StoreReply::TargetProbed(report) => *report,
        other => panic!("expected a target probe report: {other:?}"),
    }
}

/// The daemon's login directory, as `pwd -P` answers it over the real channel.
async fn remote_home(sshd: &Sshd) -> PathBuf {
    let channel = SshChannel::new(sshd.cli(), sshd.dest(), ".".to_owned());
    let out = channel
        .exec(&ExecSpec {
            verb: "home",
            argv: vec!["sh".to_owned(), "-c".to_owned(), "pwd -P".to_owned()],
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: Duration::from_secs(60),
        })
        .await
        .unwrap_or_else(|err| panic!("the login directory: {err}\n{}", sshd.log()));
    assert!(out.ok(), "{out:?}");
    PathBuf::from(out.stdout.trim_end())
}

/// This box's `uname -n`: the remote's, since the remote is this box.
fn uname_n() -> String {
    let out = std::process::Command::new("uname")
        .arg("-n")
        .output()
        .expect("uname runs");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Removes, when dropped, the helper's directory under the login directory and each directory
/// above it up to `~/.cache` that the case made, when it did not exist before.
struct RemoveOnDrop {
    made: Vec<PathBuf>,
}

impl RemoveOnDrop {
    fn new(home: &Path, helper: &HelperBinary) -> Self {
        let file = home.join(helper.remote_path());
        let mut made = Vec::new();
        let mut dir = file.parent().map(Path::to_path_buf);
        // `~/.cache` itself is never removed.
        let stop = Path::new(HELPER_DIR)
            .components()
            .next()
            .map(|first| home.join(first));
        while let Some(at) = dir {
            if at.exists() || Some(&at) == stop.as_ref() || !at.starts_with(home) {
                break;
            }
            made.push(at.clone());
            dir = at.parent().map(Path::to_path_buf);
        }
        Self { made }
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        // Innermost first: the helper's own directory with its file, then the empty ones above.
        if let Some(first) = self.made.first() {
            let _ = std::fs::remove_dir_all(first);
        }
        for dir in self.made.iter().skip(1) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// MOD-131 M2 T8 (plan P24, P25, P26): agent sessions over a real `sshd` under this build's
/// `htui` as the helper, uploaded at the run's first open: the twins of `ssh_session`, which runs
/// the same over the fake ssh CLI.
///
/// The remote is this box and this user, so the helper lands in this user's
/// `~/.cache/htui/helper` and each run in `~/htui-runs/<run>`; the rig removes both, even when a
/// case fails. Every process on the remote is a process of this box: `ps` here lists them.
mod sessions {
    use std::collections::BTreeMap;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::{ExitStatus, Stdio};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use chrono::Utc;
    use htui_agent::docker::container::RelaySource;
    use htui_agent::launch::ResolvedLaunch;
    use htui_agent::placement::{TargetSession, Wrapped};
    use htui_agent::ssh::host::{HelperBinary, RUNS_DIR, SESSION_DIR, SshHost, SshSessions};
    use htui_agent::ssh::testkit::Sshd;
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

    use super::{HTUI, ONE_AT_A_TIME, RemoveOnDrop, remote_home};

    /// The server the rig's host runs for.
    const SERVER: &str = "ssh-live-sessions";

    /// Long enough for the upload of a debug build and a handshake on a loaded box.
    const BUDGET: Duration = Duration::from_secs(600);

    /// How long one answer of a running agent may take.
    const ANSWER: Duration = Duration::from_secs(60);

    /// The ssh target on the daemon: `localhost`, which the clients send to its port.
    fn binding() -> TargetBinding {
        let now = Utc::now();
        TargetBinding {
            target: Target {
                id: TargetId::from_uuid(Uuid::from_u128(0x7)),
                name: "live".to_owned(),
                kind: TargetKind::Ssh,
                locator: json!({ "host": "localhost" }),
                box_id: None,
                probed_at: Some(now),
                probed_by: None,
                probe_error: None,
                image_digest: None,
                retired_at: None,
                created_at: now,
                updated_at: now,
            },
            bound: None,
            host: None,
        }
    }

    /// A real daemon and a host with sessions over it uploading this build. Dropping it removes
    /// the runs it opened and the upload from this user's home before the daemon stops.
    struct Rig {
        host: SshHost,
        home: PathBuf,
        runs: Mutex<Vec<RunId>>,
        had_runs_dir: bool,
        _helper_gone: RemoveOnDrop,
        sshd: Sshd,
        scratch: tempfile::TempDir,
    }

    impl Rig {
        /// `None`, with the reason printed, on a box without ssh.
        async fn new(case: &str, relay: Option<RelaySource>) -> Option<Self> {
            let scratch = tempfile::tempdir().expect("scratch");
            let sshd = match Sshd::start(scratch.path().join("sshd")) {
                Ok(sshd) => sshd,
                Err(why) => {
                    eprintln!("{case}: skipped: {why}");
                    return None;
                }
            };
            let home = remote_home(&sshd).await;
            let helper = HelperBinary::at(HTUI)
                .await
                .expect("this build's htui hashes");
            let helper_gone = RemoveOnDrop::new(&home, &helper);
            let host = SshHost::new(
                sshd.cli(),
                BoxId::from_uuid(Uuid::from_u128(0xa)),
                SERVER,
                helper,
            )
            .with_sessions(SshSessions {
                relay,
                run_dirs: scratch.path().join("sessions"),
                driver: "drv".to_owned(),
            });
            Some(Self {
                host,
                had_runs_dir: home.join(RUNS_DIR).exists(),
                home,
                runs: Mutex::default(),
                _helper_gone: helper_gone,
                sshd,
                scratch,
            })
        }

        /// A new run, opened: the helper is uploaded then.
        async fn opened(&self) -> RunId {
            let run = RunId::from_uuid(Uuid::new_v4());
            self.runs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(run);
            tokio::time::timeout(BUDGET, self.host.open(&binding(), run))
                .await
                .expect("the run opens in time")
                .unwrap_or_else(|err| panic!("the run opens: {err}\n{}", self.sshd.log()));
            run
        }

        /// `<home>/htui-runs/<run>/.htui`.
        fn dir(&self, run: RunId) -> PathBuf {
            self.home
                .join(RUNS_DIR)
                .join(run.to_string())
                .join(SESSION_DIR)
        }

        /// The helper's absolute path on the remote.
        fn helper(&self) -> PathBuf {
            self.home.join(self.host.helper().remote_path())
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            for run in self
                .runs
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
            {
                let _ = std::fs::remove_dir_all(self.home.join(RUNS_DIR).join(run.to_string()));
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

    /// The client of `launch` through `session`'s decorator, spawned as `spawn_wrapped` spawns
    /// it, its preamble written: the client and what was wrapped (whose remote keeps the token
    /// live).
    async fn spawn(session: &TargetSession, launch: &ResolvedLaunch) -> (Child, Wrapped) {
        let wrapped = session
            .decorator
            .wrap(launch, Path::new("."), true)
            .expect("the launch is carried to the target");
        let mut command = Command::new(&wrapped.local.command);
        command
            .args(&wrapped.local.args)
            .envs(&wrapped.local.env)
            .current_dir(&wrapped.local_cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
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
                    let _ = tokio::time::timeout(
                        Duration::from_secs(5),
                        pipe.read_to_string(&mut stderr),
                    )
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

    /// `initialize`, then `tools/list`: the tools' names.
    async fn list_tools(child: &mut Child) -> Vec<String> {
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
        let init = exchange(
            child,
            &mut stdout,
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                   "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                              "clientInfo": {"name": "ssh_live"}}}),
        )
        .await;
        assert_eq!(init["result"]["serverInfo"]["name"], "htui", "{init}");
        let list = exchange(
            child,
            &mut stdout,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
        list["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("{list}"))
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
            .collect()
    }

    /// MOD-44 P24's twin over ssh: an agent on the remote starts `<helper> mcp` from the relayed
    /// spec and lists htui's tools through its session's address, a link the helper made to its
    /// process's forward, which reaches this box's relay. Two turns of the session (a CLI's
    /// processes) each have a forward of their own, removed by the helper at the turn's end; the
    /// address stays. The token rides in the preamble, never on an argument.
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn an_agent_on_the_remote_lists_htuis_tools_through_the_forwarded_relay() {
        let _turn = ONE_AT_A_TIME.lock().await;
        let tools = Arc::new(
            McpHost::new(Backend::memory(MemStore::demo()))
                .expect("a host")
                .with_binary(PathBuf::from(HTUI)),
        );
        let Some(rig) = Rig::new(
            "an_agent_on_the_remote_lists_htuis_tools_through_the_forwarded_relay",
            Some(relay_source(Arc::clone(&tools) as Arc<dyn ToolHost>)),
        )
        .await
        else {
            return;
        };
        let run = rig.opened().await;
        let dir = rig.dir(run);
        let session = rig.host.session(run).expect("a session");
        let relay = session.relay.clone().expect("the relay is open");
        assert_eq!(relay.binary, rig.helper().to_str().expect("utf-8"));
        let address = PathBuf::from(&relay.address);
        assert_eq!(address.parent(), Some(dir.as_path()), "{address:?}");

        let lease = tools.open(scope()).expect("a lease");
        let spec = tools.relayed(&lease.spec, &relay.binary, &relay.address);
        assert_eq!(spec.args, ["mcp"]);
        let token = spec.env[ENV_TOKEN].clone();
        let launch = ResolvedLaunch {
            command: spec.command.clone(),
            args: spec.args.clone(),
            env: spec.env.clone(),
            env_remove: Vec::new(),
        };

        let mut sockets = Vec::new();
        for turn in ["first", "second"] {
            let (mut child, wrapped) = spawn(&session, &launch).await;
            assert!(
                wrapped.local.args.iter().all(|arg| !arg.contains(&token)),
                "the token is never an argument: {:?}",
                wrapped.local.args
            );
            let socket = dir.join(format!("{}.sock", token_of(&wrapped)));
            let names = list_tools(&mut child).await;
            assert!(
                names.iter().any(|name| name == "box_profile"),
                "{turn}: {names:?}"
            );
            assert_eq!(
                std::fs::read_link(&address).expect("the address is a link"),
                socket,
                "{turn}: the address names this process's forward"
            );
            let (status, _, stderr) = finish(child).await;
            assert_eq!(status.code(), Some(0), "{turn}: {status}; stderr: {stderr}");
            assert!(
                std::fs::symlink_metadata(&socket).is_err(),
                "{turn}: the helper removed its forward's socket"
            );
            assert!(
                std::fs::symlink_metadata(&address).is_ok(),
                "{turn}: the address stays"
            );
            drop(wrapped);
            sockets.push(socket);
        }
        assert_ne!(sockets[0], sockets[1], "each process has its own forward");
        drop(lease);
        rig.host.release(run).await.expect("the run is released");
        assert!(!dir.exists());
    }

    /// MOD-11 B-12 across ssh: a relay on this box whose `RELAY_VERSION` is not the helper's
    /// refuses the handshake, and `htui mcp` on the remote exits 3 with the reason on stderr,
    /// which the client passes through. The relay is a stand-in that answers the refusal an
    /// older or newer htui would.
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn a_mismatched_relay_version_exits_3_on_the_remote() {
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
            "a_mismatched_relay_version_exits_3_on_the_remote",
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
    const SECRET_VAR: &str = "SSH_LIVE_RUN_SECRET";

    /// The staged config's name under the session's `mcp_dir`.
    const CFG_NAME: &str = "c.json";

    /// R-SEC-2 and P25 (OQ-1): a run secret and the relay token reach the agent, in its
    /// environment and in its CLI config, which the helper keeps in a memfd: `cat` through the
    /// config's `/proc/<helper>/fd/<n>` link gives the text. Neither value is on the local
    /// client's argv, on any process's `ps` line, or in any file under the remote home written
    /// while the session ran; the staged link goes with the session.
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn a_secret_and_the_token_reach_the_agent_and_no_argument_or_file() {
        let _turn = ONE_AT_A_TIME.lock().await;
        let Some(rig) = Rig::new(
            "a_secret_and_the_token_reach_the_agent_and_no_argument_or_file",
            None,
        )
        .await
        else {
            return;
        };
        let run = rig.opened().await;
        let session = rig.host.session(run).expect("a session");
        let mcp_dir = session.mcp_dir.clone().expect("a CLI config directory");
        let secret = format!("s3cret-{}", Uuid::new_v4().simple());
        let token = Token::mint().as_str().to_owned();
        let text =
            format!("{{\"mcpServers\":{{\"htui\":{{\"env\":{{\"{ENV_TOKEN}\":\"{token}\"}}}}}}}}");
        std::fs::write(mcp_dir.here.join(CFG_NAME), &text).expect("the config");
        let there = mcp_dir.there.join(CFG_NAME);
        let script = format!(
            "c=${{1#--mcp-config=}}; l=$(readlink \"$c\"); \
             printf 'S=%s\\nT=%s\\nL=%s\\n' \"${SECRET_VAR}\" \"${ENV_TOKEN}\" \"$l\"; \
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
        let (pid, fd) = link
            .strip_prefix("/proc/")
            .and_then(|rest| rest.split_once("/fd/"))
            .unwrap_or_else(|| panic!("the config is a memfd's link: {said:?}"));
        assert!(fd.parse::<u32>().is_ok(), "{link}: a descriptor number");
        let holder = std::fs::read(format!("/proc/{pid}/cmdline")).expect("the holder runs");
        assert!(
            String::from_utf8_lossy(&holder).contains("target-session"),
            "the helper holds the memfd: {}",
            String::from_utf8_lossy(&holder)
        );
        assert_eq!(
            said[3..].join("\n"),
            text,
            "cat through the link gives the text"
        );
        assert!(
            std::fs::symlink_metadata(&there).is_ok_and(|meta| meta.file_type().is_symlink()),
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
        let ps = std::process::Command::new("ps")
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
            std::fs::symlink_metadata(&there).is_err(),
            "the staged link goes with the session"
        );
        drop(wrapped);
        rig.host.release(run).await.expect("the run is released");
    }

    /// Every regular file under `home` modified after `stamp`, `target` directories (cargo's
    /// builds) skipped, as `find` lists them.
    fn written_since(home: &Path, stamp: &Path) -> Vec<PathBuf> {
        let out = std::process::Command::new("find")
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
}
