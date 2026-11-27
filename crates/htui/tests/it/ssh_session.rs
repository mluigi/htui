//! MOD-131 M2 T5 (plan P22, P24, P26): agent sessions on an ssh target over the fake ssh CLI,
//! with this build's `htui` as the helper, uploaded by [`SshHost::ensure_helper`] at the run's
//! first open.
//!
//! The fake runs the command string on this box in its host's home, as sshd would, and makes
//! each `-R` a symlink to this box's socket. The scratch directory sits directly under `/tmp`
//! with a one-letter prefix and the host is `h`, so the fake home stays within P23's 36 bytes.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use htui_agent::docker::container::RelaySource;
use htui_agent::launch::ResolvedLaunch;
use htui_agent::placement::{TargetSession, Wrapped};
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::host::{HelperBinary, RUNS_DIR, SshHost, SshSessions};
use htui_agent::ssh::testkit::FakeSsh;
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, RunId, StepId, Target, TargetBinding, TargetId, TargetKind, Transport,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::store::{MemStore, StepFence};
use htui_mcp::{ENV_ADDR, ENV_TOKEN, McpHost};
use htui_orch::target::docker::relay_source;
use htui_orch::tools::{ToolHost, ToolScope};
use htui_store::Backend;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt as _, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use uuid::Uuid;

const HTUI: &str = env!("CARGO_BIN_EXE_htui");
const HOST: &str = "h";
const SERVER: &str = "server-a";
/// Long enough for an upload of this build and a handshake on a loaded box.
const BUDGET: Duration = Duration::from_secs(120);

fn binding() -> TargetBinding {
    let now = Utc::now();
    TargetBinding {
        target: Target {
            id: TargetId::from_uuid(Uuid::from_u128(0x7)),
            name: "devbox".to_owned(),
            kind: TargetKind::Ssh,
            locator: json!({ "host": HOST }),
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

/// The fake ssh in a short scratch directory under `/tmp`, this build as the helper, and this
/// box's run directories.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeSsh,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("t")
            .tempdir_in("/tmp")
            .expect("scratch");
        let fake = FakeSsh::new(scratch.path());
        std::fs::create_dir_all(fake.home(HOST)).expect("the fake home");
        Self { scratch, fake }
    }

    async fn host(&self, relay: Option<RelaySource>) -> SshHost {
        let cli = SshCli::at(self.fake.program()).with_control_dir(self.scratch.path().join("c"));
        let helper = HelperBinary::at(HTUI).await.expect("this build hashes");
        SshHost::new(cli, BoxId::from_uuid(Uuid::from_u128(0xa)), SERVER, helper).with_sessions(
            SshSessions {
                relay,
                run_dirs: self.scratch.path().join("sessions"),
                driver: "drv".to_owned(),
            },
        )
    }

    /// The host's home as the remote's `$HOME` answers it.
    fn home(&self) -> PathBuf {
        std::fs::canonicalize(self.fake.home(HOST)).expect("the home")
    }

    /// `<home>/htui-runs/<run>/.htui`.
    fn dir(&self, run: RunId) -> PathBuf {
        self.home()
            .join(RUNS_DIR)
            .join(run.to_string())
            .join(".htui")
    }
}

/// `host`'s `run`, opened: the helper is uploaded then.
async fn opened(host: &SshHost) -> RunId {
    let run = RunId::from_uuid(Uuid::new_v4());
    tokio::time::timeout(BUDGET, host.open(&binding(), run))
        .await
        .expect("the run opens in time")
        .expect("the run opens");
    run
}

/// The token the session wrapper is handed: the word after `htui-session`.
fn token_of(wrapped: &Wrapped) -> String {
    let command = wrapped.local.args.last().expect("a command string");
    let (_, rest) = command
        .split_once(" htui-session ")
        .expect("the session wrapper");
    rest.split(' ').next().expect("a token").to_owned()
}

/// The client of `launch` through `session`'s decorator, spawned as [`spawn_wrapped`] spawns it,
/// its preamble written: the client and what was wrapped (whose remote keeps the token live).
///
/// [`spawn_wrapped`]: htui_agent::placement::spawn_wrapped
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
    let output = tokio::time::timeout(BUDGET, child.wait_with_output())
        .await
        .expect("the client exits in time")
        .expect("wait");
    (
        output.status,
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[tokio::test]
async fn a_session_runs_its_agent_under_the_uploaded_helper_with_the_preambles_env() {
    let rig = Rig::new();
    assert!(rig.home().as_os_str().len() <= 36, "{:?}", rig.home());
    let host = rig.host(None).await;
    let run = opened(&host).await;
    let helper = rig.home().join(host.helper().remote_path());
    assert_eq!(
        std::fs::read(&helper).expect("the helper is uploaded"),
        std::fs::read(HTUI).expect("this build"),
    );

    let own = htui_core::secret::HTUI_OWN_ENV[0];
    let launch = ResolvedLaunch {
        command: "sh".to_owned(),
        args: vec![
            "-c".to_owned(),
            format!(
                "printf 'A=%s\\n' \"$SESSION_A\"; printf 'OWN=%s\\n' \"${{{own}-unset}}\"; \
                 printf 'HOME=%s\\n' \"$HOME\"; cat"
            ),
        ],
        env: BTreeMap::from([
            ("SESSION_A".to_owned(), "one two".to_owned()),
            (own.to_owned(), "never sent".to_owned()),
        ]),
        env_remove: Vec::new(),
    };
    let session = host.session(run).expect("a session");
    let (mut child, wrapped) = spawn(&session, &launch).await;
    let command = wrapped.local.args.last().expect("a command string");
    assert!(
        command.contains(&format!(
            " {} target-session -- ",
            htui_agent::shell::quote(helper.to_str().expect("utf-8"))
        )),
        "{command}"
    );
    assert!(
        wrapped
            .local
            .args
            .iter()
            .all(|arg| !arg.contains("one two")),
        "a value is never an argument: {:?}",
        wrapped.local.args
    );
    let stdin = child.stdin.as_mut().expect("stdin");
    stdin.write_all(b"after\n").await.expect("write");
    let (status, stdout, stderr) = finish(child).await;
    assert_eq!(status.code(), Some(0), "{status}; stderr: {stderr}");
    assert_eq!(
        stdout,
        format!(
            "A=one two\nOWN=unset\nHOME={}\nafter\n",
            rig.fake.home(HOST).display()
        )
    );
    drop(wrapped);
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

/// One request in, its response out, within [`BUDGET`].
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
    let line = match tokio::time::timeout(BUDGET, stdout.next_line()).await {
        Ok(Ok(Some(line))) => line,
        other => {
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), pipe.read_to_string(&mut stderr))
                        .await;
            }
            panic!("no answer to {request}: {other:?}; stderr: {stderr}");
        }
    };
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
                          "clientInfo": {"name": "ssh_session"}}}),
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

#[tokio::test]
async fn an_agent_on_the_remote_lists_htuis_tools_through_its_sessions_address_twice() {
    let rig = Rig::new();
    let tools = Arc::new(
        McpHost::new(Backend::memory(MemStore::demo()))
            .expect("a host")
            .with_binary(PathBuf::from(HTUI)),
    );
    let host = rig
        .host(Some(relay_source(Arc::clone(&tools) as Arc<dyn ToolHost>)))
        .await;
    let run = opened(&host).await;
    let dir = rig.dir(run);
    let session = host.session(run).expect("a session");
    let relay = session.relay.clone().expect("the relay is open");
    let helper = rig.home().join(host.helper().remote_path());
    assert_eq!(relay.binary, helper.to_str().expect("utf-8"));
    let address = PathBuf::from(&relay.address);
    assert_eq!(address.parent(), Some(dir.as_path()), "{address:?}");
    assert!(
        relay.address.ends_with(".addr") && relay.address.len() <= 107,
        "{}",
        relay.address
    );

    let lease = tools.open(scope()).expect("a lease");
    let spec = tools.relayed(&lease.spec, &relay.binary, &relay.address);
    assert_eq!(spec.args, ["mcp"]);
    assert_eq!(
        spec.env.get(ENV_ADDR).map(String::as_str),
        Some(relay.address.as_str())
    );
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
            "{turn}: the forward goes with its process"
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
    host.release(run).await.expect("the run is released");
    assert!(!dir.exists());
}
