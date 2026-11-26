//! The login flow: what refuses a start, the methods it offers, the choose and the end of a run.

use super::*;
use htui_agent::acp::Handshake;
use htui_agent::auth::loopback::PasteError;
use htui_agent::auth::{AuthCall, AuthChoice, AuthMethodInfo, OpenerCommand};
use htui_agent::probe::{CredentialTier, ProbeSource};
use std::path::{Path, PathBuf};

/// The one method the fixture advertises. A made-up id: the chooser is fed by the agent's
/// own `initialize`, so a case only ever needs *an* id, never a real one.
pub(crate) const METHOD: &str = "m-one";

/// What a "credential" is here: a sentinel string the fixture writes into the file its
/// row's `discovery.credential.files` names. No frame may ever carry it (`R-SEC-2`).
pub(crate) const CREDENTIAL: &str = "SECRET-SENTINEL";

/// The link the fixture prints to its own stderr, carrying a second sentinel in its query.
///
/// The URL itself is a frame the user is meant to see; what the case pins is that the
/// *credential* never becomes one.
pub(crate) const LINK: &str = "https://h.invalid/login?state=SENTINEL-TOKEN-VALUE";

/// The authorization code a pasted redirect carries (MOD-22): no frame, no `Debug` and
/// no log line may ever carry it (the credential rule of `htui_agent::auth::loopback`).
pub(crate) const CODE: &str = "CODE-SENTINEL-4f1c";

/// The `state` a loopback link carries and a pasted redirect echoes. Unlike [`CODE`] it
/// is on screen already, as part of the link.
pub(crate) const STATE: &str = "STATE-SENTINEL-9a2e";

/// How long a case waits on a child before calling the flow stuck rather than slow.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long a signalled process is given to stop being one (`tests/acp_driver.rs`'s size).
const KILL_WINDOW: Duration = Duration::from_secs(5);

/// The scripted agent, as a shell script: the same protocol as a duplex fixture, a real
/// pid, and a real environment.
///
/// Behaviour by environment, so one script serves every case. `FIXTURE_DIR` is where the
/// pid and the credential go; `FIXTURE_INIT` is the `initialize` result on one line;
/// `FIXTURE_KEY` unset makes `authenticate` refuse the way a real adapter refuses a login
/// it has no variable for; `FIXTURE_HOLD` makes it never answer; `FIXTURE_URL` is a link
/// printed to stderr before the answer; `FIXTURE_WAIT_FOR` is a path `authenticate` waits to
/// exist, every 50 ms, before answering (MOD-22: the case's listener creates it);
/// `FIXTURE_CRED` is written into the credential file on success and removed on `logout`.
///
/// The id is echoed back **as it arrived**, quotes and all: this SDK sends a UUID *string*
/// as its JSON-RPC id, and a fixture that assumed a number would answer with a line the
/// client's decoder skips — a handshake timeout wearing a costume.
const AGENT_SH: &str = r#"
echo $$ > "$FIXTURE_DIR/pid"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\("[^"]*"\|[0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$FIXTURE_INIT" ;;
    *'"method":"authenticate"'*)
      if [ -n "$FIXTURE_URL" ]; then echo "open the following link to log in: $FIXTURE_URL" >&2; fi
      if [ -n "$FIXTURE_WAIT_FOR" ]; then while [ ! -e "$FIXTURE_WAIT_FOR" ]; do sleep 0.05; done; fi
      if [ -n "$FIXTURE_HOLD" ]; then sleep 3600; fi
      if [ -z "$FIXTURE_KEY" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"the FIXTURE_KEY variable must be set where this server is launched from"}}\n' "$id"
      else
        if [ -n "$FIXTURE_CRED" ]; then printf '%s\n' "$FIXTURE_CRED" > "$FIXTURE_DIR/credential"; fi
        printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      fi ;;
    *'"method":"logout"'*)
      rm -f "$FIXTURE_DIR/credential"
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#;

/// Writes `contents` at `path` and makes it executable (`tests/probe.rs`'s helper).
///
/// The agent script is run as `/bin/sh <path>` rather than executed, for that helper's
/// `ETXTBSY` reason: a `fork` in another test's spawn inherits every fd open at that
/// instant, and a child holding a write fd makes `execve` refuse until it execs. `sh` only
/// *reads* the file, so the window never opens.
fn executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).expect("write");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// The `initialize` result the fixture answers with, on one line so the script's `case`
/// globs cannot trip on it.
fn init_result() -> String {
    serde_json::to_string(&json!({
        "protocolVersion": 1,
        "agentInfo": { "name": "login-fixture", "version": "0.0.0" },
        "agentCapabilities": { "loadSession": false, "auth": { "logout": {} } },
        "authMethods": [
            { "id": METHOD, "name": "One", "description": "the fixture's only method" }
        ],
    }))
    .expect("one line of JSON")
}

/// A registry row whose adapter **is** the fixture script.
///
/// `command: "/bin/sh"` with the script as its argument, and a `discovery` that names no
/// tool: tier 1 has nothing to resolve, so the row reaches tier 2 (`probe.rs:1444-1448`)
/// and the re-probe the flow ends with is a real handshake. `credential.files` names the
/// file the fixture writes, which is what turns a completed call into `ready`.
pub(crate) fn login_row(
    id: AgentId,
    transport: Transport,
    dir: &Path,
    extra: &[(&str, &str)],
) -> Agent {
    let script = dir.join("agent.sh");
    executable(&script, AGENT_SH);
    let mut env = serde_json::Map::new();
    env.insert(
        "FIXTURE_DIR".to_owned(),
        json!(dir.to_string_lossy().into_owned()),
    );
    env.insert("FIXTURE_INIT".to_owned(), json!(init_result()));
    for (name, value) in extra {
        env.insert((*name).to_owned(), json!(*value));
    }
    Agent {
        name: "login-fixture".to_owned(),
        transport,
        launch: json!({
            "command": "/bin/sh",
            "args": [script.to_string_lossy().into_owned()],
            "env": Value::Object(env),
            "discovery": {
                "tools": {},
                "handshake": true,
                "credential": {
                    "env": [],
                    "files": [dir.join("credential").to_string_lossy().into_owned()],
                },
            },
        }),
        settings: json!({}),
        ..fake_row(id)
    }
}

/// This box's `agent_box` for `agent_id`: probed, `unauthenticated`, advertising
/// `auth_methods`.
///
/// The row a login is *for*. `resolved: None`, so the driver resolves the row's own
/// document rather than a recording, and nothing here is what the flow's own re-probe
/// will write.
pub(crate) fn probed_login_box(agent_id: AgentId, auth_methods: Vec<String>) -> AgentBox {
    let now = Utc::now();
    let snapshot = ProbeSnapshot {
        transport: Transport::Acp,
        resolved: None,
        tools: BTreeMap::new(),
        handshake: Some(Handshake {
            at: now,
            protocol_version: 1,
            agent_name: Some("login-fixture".to_owned()),
            agent_version: Some("0.0.0".to_owned()),
            capabilities: json!({}),
            auth_methods,
        }),
        credential: Some(CredentialTier::Absent),
        status: ProbeStatus::Unauthenticated,
        stderr_tail: None,
        source: ProbeSource::Probe,
        manual: BTreeMap::new(),
    };
    AgentBox {
        agent_id,
        box_id: ids::BOX,
        enabled: true,
        version: Some("0.0.0".to_owned()),
        path: None,
        probed_at: Some(now),
        quota: None,
        quota_at: None,
        updated_at: now,
        probe: Some(snapshot.to_value()),
    }
}

/// The demo store plus one `acp` login row and the `unauthenticated` box row for it.
pub(crate) async fn login_store(dir: &Path, extra: &[(&str, &str)]) -> (MemStore, AgentId) {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&login_row(agent_id, Transport::Acp, dir, extra), None)
        .await
        .expect("the login row lands");
    store
        .upsert_agent_box(&probed_login_box(agent_id, vec![METHOD.to_owned()]))
        .await
        .expect("the box row lands");
    (store, agent_id)
}

/// The opener a case injects (blueprint P-5): a script that records the URL it was handed.
///
/// It exits at once rather than sleeping — what "the opener is not waited on" costs is
/// `htui-agent`'s case to make, and a lingering child here would outlive the tempdir.
pub(crate) fn recorder(dir: &Path) -> PathBuf {
    let path = dir.join("opener.sh");
    executable(
        &path,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"{}/opened\"\n",
            dir.display()
        ),
    );
    path
}

/// A runtime over the **real** ACP transport, with the recording opener and no grace.
///
/// The real transport because the subject is a login that spawns a process; a scripted
/// adapter would answer `Unsupported` and prove nothing.
pub(crate) fn login_runtime(dir: &Path) -> AgentRuntime {
    AgentRuntime::new(DriverFactory::production())
        .with_grace(Duration::ZERO)
        .with_opener(OpenerCommand::Custom(recorder(dir)))
}

/// The fixture's own pid, or `None` when it never ran at all.
fn fixture_pid(dir: &Path) -> Option<u32> {
    std::fs::read_to_string(dir.join("pid"))
        .ok()
        .and_then(|text| text.trim().parse().ok())
}

/// The URLs the injected opener recorded, in order.
fn opened(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("opened"))
        .unwrap_or_default()
        .lines()
        .map(ToOwned::to_owned)
        .collect()
}

/// Fails unless `pid` is gone — or reaped-pending — within [`KILL_WINDOW`].
///
/// Linux-only because `/proc` is; copied from `htui-agent`'s `tests/auth.rs` rather than
/// shared, per the repo's per-file helper rule.
async fn assert_not_running(pid: u32, what: &str) {
    #[cfg(target_os = "linux")]
    {
        let deadline = std::time::Instant::now() + KILL_WINDOW;
        loop {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return;
            };
            let after = stat.rsplit_once(')').map_or("", |(_, rest)| rest);
            let state = after.trim().chars().next().unwrap_or('Z');
            if state == 'Z' || state == 'X' {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{what}: pid {pid} is still running (state {state})"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pid, what);
    }
}

/// The next reply, or a failure that says the login stopped talking.
async fn next_reply(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>) -> ReplyEnvelope {
    tokio::time::timeout(PATIENCE, rx.recv())
        .await
        .expect("a login answers inside the patience window")
        .expect("the reply channel is open")
}

/// The next login frame and the `seq` it answered.
async fn next_frame(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>) -> (Seq, AuthFrame) {
    let reply = next_reply(rx).await;
    match reply.reply {
        StoreReply::Auth(frame) => (reply.seq, frame),
        other => panic!("a login answers with login frames: {other:?}"),
    }
}

/// Whether this frame ends the stream.
fn is_terminal(frame: &AuthFrame) -> bool {
    matches!(
        frame,
        AuthFrame::Done { .. }
            | AuthFrame::Refused { .. }
            | AuthFrame::Cancelled
            | AuthFrame::Idle { .. }
            | AuthFrame::Failed { .. }
    )
}

/// `AuthStart` at `seq`, and the method list the agent's own `initialize` advertised.
async fn start_login(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    seq: Seq,
    agent_id: AgentId,
) -> Vec<AuthMethodInfo> {
    let served = runtime
        .serve(
            backend,
            tx,
            &envelope(seq, StoreRequest::AuthStart { agent_id }),
        )
        .await;
    assert!(
        matches!(served, Served::Deferred),
        "a login answers from its own task: {served:?}"
    );
    let (at, frame) = next_frame(rx).await;
    assert_eq!(at, seq, "the method list answers the request that asked");
    match frame {
        AuthFrame::Methods { methods, .. } => methods,
        other => panic!("the first frame of a login is its method list: {other:?}"),
    }
}

/// Sends `choice` at `seq` and collects every frame up to and including the terminal one.
async fn choose_and_collect(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    seq: Seq,
    choice: AuthChoice,
) -> Vec<(Seq, AuthFrame)> {
    let served = runtime
        .serve(
            backend,
            tx,
            &envelope(seq, StoreRequest::AuthChoose { choice }),
        )
        .await;
    assert!(
        matches!(served, Served::Deferred),
        "the choice goes into the running flow: {served:?}"
    );
    let mut frames = Vec::new();
    loop {
        let (at, frame) = next_frame(rx).await;
        let last = is_terminal(&frame);
        frames.push((at, frame));
        if last {
            return frames;
        }
    }
}

/// The terminal frame of a collected stream.
fn terminal(frames: &[(Seq, AuthFrame)]) -> &AuthFrame {
    &frames.last().expect("a stream has a terminal frame").1
}

// -------------------------------------------------------------------------------------
// Refusals, every one of them before a process exists
// -------------------------------------------------------------------------------------

/// D18's first refusal, in the probe's own order: a writer that cannot hold the row
/// refuses the login **before** an adapter is spawned to produce one.
#[tokio::test]
async fn a_start_is_refused_before_any_spawn_on_an_offline_backend() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let cache = htui_store::CacheStore::open(tmp.path(), "login-offline", 1)
        .await
        .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    let mut runtime = login_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::AuthStart {
                    agent_id: AgentId::new(),
                },
            ),
        )
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "auth_start");
            assert!(
                message.contains(htui_store::REGISTRY_ON_SERVER_ONLY),
                "the offline backend's own sentence, not a second one: {message}"
            );
        }
        other => panic!("an offline backend refuses the login: {other:?}"),
    }
    assert!(!runtime.auth_running(), "and holds no claim afterwards");
    assert_eq!(runtime.background_len(), 0);
    assert_eq!(
        fixture_pid(tmp.path()),
        None,
        "the fixture writes its pid the instant it starts; it never started"
    );

    cache.close().await;
}

/// D10's predicate, read off the row before a request is spent: a `cli` row has no
/// `authenticate` call and the refusal is the seam's own sentence.
#[tokio::test]
async fn a_start_on_a_cli_row_is_refused_by_the_predicate() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(
            &login_row(
                agent_id,
                Transport::Cli,
                tmp.path(),
                &[("FIXTURE_KEY", "set")],
            ),
            None,
        )
        .await
        .expect("the row lands");
    store
        .upsert_agent_box(&probed_login_box(agent_id, vec![METHOD.to_owned()]))
        .await
        .expect("the box row lands");
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(1, StoreRequest::AuthStart { agent_id }),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "auth_start");
            assert!(
                message.contains("has no `authenticate` operation"),
                "the seam's own refusal, not a second wording: {message}"
            );
        }
        other => panic!("a transport with no login verb refuses: {other:?}"),
    }
    assert_eq!(fixture_pid(tmp.path()), None, "and nothing ran to find out");
}

/// D18's last refusal: a box whose stored snapshot advertises no method has nothing to
/// choose from, and the sentence names the row.
#[tokio::test]
async fn a_start_on_a_row_with_no_auth_methods_is_refused_by_name() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(
            &login_row(
                agent_id,
                Transport::Acp,
                tmp.path(),
                &[("FIXTURE_KEY", "set")],
            ),
            None,
        )
        .await
        .expect("the row lands");
    store
        .upsert_agent_box(&probed_login_box(agent_id, Vec::new()))
        .await
        .expect("the box row lands");
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(1, StoreRequest::AuthStart { agent_id }),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "auth_start");
            assert!(
                message.contains("login-fixture")
                    && message.contains("advertises no authentication methods"),
                "the refusal names the row it is about: {message}"
            );
        }
        other => panic!("a row with no advertised method refuses: {other:?}"),
    }
    assert_eq!(fixture_pid(tmp.path()), None, "and nothing ran to find out");
}

/// D19, side one: a login and an install both write `agent_box`, so a login refuses while
/// an install holds the claim.
#[tokio::test]
async fn a_start_while_an_install_runs_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = login_store(tmp.path(), &[("FIXTURE_KEY", "set")]).await;
    let install_id = AgentId::new();
    store
        .upsert_agent(&install_row(install_id, "demo", true), None)
        .await
        .expect("the install row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    // The registry read never answers inside this test's lifetime, so the install is
    // provably still holding the claim when the login arrives.
    fixture.route(
        "/registry.json",
        Route {
            status: 200,
            delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let mut runtime = login_runtime(tmp.path()).with_installer(InstallConfig::new(
        fixture.base(),
        Some(tmp.path().join("agents")),
    ));
    let (tx, _rx) = mpsc::unbounded_channel();

    let planning = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::InstallPlan {
                    agent_id: install_id,
                },
            ),
        )
        .await;
    assert!(matches!(planning, Served::Deferred), "{planning:?}");

    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(2, StoreRequest::AuthStart { agent_id }),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "auth_start");
            assert!(
                message.contains("an install is already running"),
                "the refusal says what holds the claim: {message}"
            );
        }
        other => panic!("two writers of one row would race: {other:?}"),
    }
    assert!(!runtime.auth_running());
    assert_eq!(fixture_pid(tmp.path()), None, "and nothing was spawned");

    runtime.shutdown(Duration::ZERO).await;
}

/// D19, side two: an install refuses while a login holds the claim.
#[tokio::test]
async fn an_install_plan_while_a_login_runs_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let install_id = AgentId::new();
    store
        .upsert_agent(&install_row(install_id, "demo", true), None)
        .await
        .expect("the install row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    let mut runtime = login_runtime(tmp.path()).with_installer(InstallConfig::new(
        fixture.base(),
        Some(tmp.path().join("agents")),
    ));
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;

    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::InstallPlan {
                    agent_id: install_id,
                },
            ),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "install_plan");
            assert!(
                message.contains("a login is already running"),
                "the refusal says what holds the claim: {message}"
            );
        }
        other => panic!("an install may not run under a login: {other:?}"),
    }
    assert!(
        fixture.lines().is_empty(),
        "and nothing was asked of the registry: {:?}",
        fixture.lines()
    );

    runtime.shutdown(Duration::from_millis(500)).await;
}

/// D19, side three: a probe writes every row, so it refuses while a login holds one.
#[tokio::test]
async fn a_probe_while_a_login_runs_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;

    match runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::ProbeAgents))
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_agents");
            assert!(
                message.contains("a login is running"),
                "the refusal says what to wait for: {message}"
            );
        }
        other => panic!("a probe may not run under a login: {other:?}"),
    }
    assert_eq!(runtime.background_len(), 0, "and it spawned nothing");

    runtime.shutdown(Duration::from_millis(500)).await;
}

/// MOD-66 D8: a login writes its row at the end of the flow, so a tool-paths write for
/// any row is refused while one runs.
#[tokio::test]
async fn set_tool_paths_while_a_login_runs_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;

    let message = refused(set_paths(&mut runtime, &backend, &tx, 2, agent_id, &[]).await);
    assert!(
        message.contains("a login is already running"),
        "the refusal says what holds the claim: {message}"
    );
    assert_eq!(runtime.background_len(), 0, "and it spawned nothing");

    runtime.shutdown(Duration::from_millis(500)).await;
}

/// One login at a time: the claim is one deep, like the install's.
#[tokio::test]
async fn a_second_start_while_one_runs_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;

    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(2, StoreRequest::AuthStart { agent_id }),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "auth_start");
            assert!(
                message.contains("a login is already running"),
                "the refusal names what holds the claim: {message}"
            );
        }
        other => panic!("two logins would be two children: {other:?}"),
    }

    runtime.shutdown(Duration::from_millis(500)).await;
}

/// A choice with nothing to choose for is a refusal of the *request*, not a frame of a
/// stream that does not exist (blueprint H-22).
#[tokio::test]
async fn a_choose_with_no_flow_pending_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, _agent_id) = login_store(tmp.path(), &[("FIXTURE_KEY", "set")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    for (request, name) in [
        (
            StoreRequest::AuthChoose {
                choice: AuthChoice::Method(METHOD.to_owned()),
            },
            "auth_choose",
        ),
        (
            StoreRequest::AuthOpen {
                url: LINK.to_owned(),
            },
            "auth_open",
        ),
        (StoreRequest::AuthCancel, "auth_cancel"),
    ] {
        match runtime.serve(&backend, &tx, &envelope(1, request)).await {
            Served::Reply(StoreReply::Failed { request, message }) => {
                assert_eq!(request, name);
                assert_eq!(message, "no login is running");
            }
            other => panic!("`{name}` with no flow is refused by name: {other:?}"),
        }
    }
    assert_eq!(fixture_pid(tmp.path()), None, "and nothing ran");
}

// -------------------------------------------------------------------------------------
// The stream
// -------------------------------------------------------------------------------------

/// D18's address switch: the method list answers the `AuthStart`, and every frame after
/// the choice answers the `AuthChoose` (`App::is_fresh` keys on request kind).
#[tokio::test]
async fn methods_arrive_at_the_start_seq_and_the_rest_at_the_choose_seq() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_URL", LINK)]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let methods = start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    assert_eq!(
        methods,
        vec![AuthMethodInfo {
            id: METHOD.to_owned(),
            name: "One".to_owned(),
            description: Some("the fixture's only method".to_owned()),
        }],
        "the chooser is fed by the agent's own `initialize`"
    );

    let frames = choose_and_collect(
        &mut runtime,
        &backend,
        &tx,
        &mut rx,
        2,
        AuthChoice::Method(METHOD.to_owned()),
    )
    .await;
    assert!(
        frames.iter().all(|(seq, _)| *seq == 2),
        "every frame after the choice carries the choice's own seq: {frames:?}"
    );
    assert!(
        frames.iter().any(|(_, frame)| matches!(
            frame,
            AuthFrame::Url(url) if url == LINK
        )),
        "the link the adapter printed reaches the pane: {frames:?}"
    );
    assert!(
        matches!(terminal(&frames), AuthFrame::Done { .. }),
        "and the stream ends with the probe's verdict: {frames:?}"
    );

    runtime.finish_background(PATIENCE).await;
}

/// D6 and `R-AGT-6`: the probe is the sole authority, and the row is written **before**
/// the terminal frame — the section reads the registry the instant it sees `Done`.
#[tokio::test]
async fn done_carries_the_probes_status_and_the_row_was_written_first() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = login_store(
        tmp.path(),
        &[("FIXTURE_KEY", "set"), ("FIXTURE_CRED", CREDENTIAL)],
    )
    .await;
    let backend = Backend::memory(store.clone());
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let frames = choose_and_collect(
        &mut runtime,
        &backend,
        &tx,
        &mut rx,
        2,
        AuthChoice::Method(METHOD.to_owned()),
    )
    .await;

    match terminal(&frames) {
        AuthFrame::Done { call, status } => {
            assert_eq!(*call, AuthCall::Authenticate(METHOD.to_owned()));
            assert_eq!(
                *status,
                ProbeStatus::Ready,
                "the credential the agent left is what the probe found: {frames:?}"
            );
        }
        other => panic!("a completed call ends with the probe's verdict: {other:?}"),
    }

    // Read the instant the terminal frame is in hand: this is what the section does.
    let on_box = stored_box(&store, agent_id).await;
    assert_eq!(
        probe_status(&on_box),
        Some("ready"),
        "the row was written before `Done`: {:?}",
        on_box.probe
    );

    runtime.finish_background(PATIENCE).await;
}

/// The PRD's own metric: a call that succeeded and left nothing behind is still
/// `unauthenticated`, because the flow never decides the status.
#[tokio::test]
async fn success_into_a_box_with_no_credential_still_reads_unauthenticated() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = login_store(tmp.path(), &[("FIXTURE_KEY", "set")]).await;
    let backend = Backend::memory(store.clone());
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let frames = choose_and_collect(
        &mut runtime,
        &backend,
        &tx,
        &mut rx,
        2,
        AuthChoice::Method(METHOD.to_owned()),
    )
    .await;

    match terminal(&frames) {
        AuthFrame::Done { status, .. } => assert_eq!(
            *status,
            ProbeStatus::Unauthenticated,
            "the agent said yes and the box says otherwise: {frames:?}"
        ),
        other => panic!("the call returned, so the stream ends `Done`: {other:?}"),
    }
    assert_eq!(
        probe_status(&stored_box(&store, agent_id).await),
        Some("unauthenticated")
    );

    runtime.finish_background(PATIENCE).await;
}

/// Hazard H-17 from the other side: `logout` is the same spawn and the same stream, and
/// the probe reads the box the vendor's own call left behind.
#[tokio::test]
async fn logout_reprobes_and_reads_unauthenticated() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = login_store(tmp.path(), &[("FIXTURE_KEY", "set")]).await;
    std::fs::write(tmp.path().join("credential"), CREDENTIAL).expect("a logged-in box");
    let backend = Backend::memory(store.clone());
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let frames =
        choose_and_collect(&mut runtime, &backend, &tx, &mut rx, 2, AuthChoice::Logout).await;

    match terminal(&frames) {
        AuthFrame::Done { call, status } => {
            assert_eq!(*call, AuthCall::Logout);
            assert_eq!(*status, ProbeStatus::Unauthenticated);
        }
        other => panic!("a logout ends `Done` like any other call: {other:?}"),
    }
    assert!(
        !tmp.path().join("credential").exists(),
        "the agent removed its own credential; `htui` never touched it"
    );

    runtime.finish_background(PATIENCE).await;
}

/// D6: a `Refused` writes **nothing**. The row before and after is the same row.
#[tokio::test]
async fn a_refusal_writes_nothing_and_keeps_probed_at() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    // No `FIXTURE_KEY`: the fixture refuses `authenticate` the way an adapter refuses a
    // login it has no variable for, in its own words.
    let (store, agent_id) = login_store(tmp.path(), &[]).await;
    let backend = Backend::memory(store.clone());
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let before = stored_box(&store, agent_id).await;
    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let frames = choose_and_collect(
        &mut runtime,
        &backend,
        &tx,
        &mut rx,
        2,
        AuthChoice::Method(METHOD.to_owned()),
    )
    .await;

    match terminal(&frames) {
        AuthFrame::Refused { message } => assert!(
            message.contains("FIXTURE_KEY"),
            "the agent's own sentence, verbatim: {message}"
        ),
        other => panic!("a JSON-RPC error to the call is a refusal: {other:?}"),
    }

    let after = stored_box(&store, agent_id).await;
    assert_eq!(
        serde_json::to_value(&before).expect("a row serialises"),
        serde_json::to_value(&after).expect("a row serialises"),
        "a refusal re-probes nothing, so `probed_at` never moves"
    );

    runtime.finish_background(PATIENCE).await;
}

/// `R-AGT-9`: a login is a fact about a **box**. Nothing here writes `agent`.
#[tokio::test]
async fn the_agent_row_is_byte_identical_before_and_after_a_login() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = login_store(
        tmp.path(),
        &[("FIXTURE_KEY", "set"), ("FIXTURE_CRED", CREDENTIAL)],
    )
    .await;
    let backend = Backend::memory(store.clone());
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let row_of = async |store: &MemStore| -> Vec<u8> {
        let summary = store
            .agents()
            .await
            .expect("the memory store never fails")
            .into_iter()
            .find(|summary| summary.agent.id == agent_id)
            .expect("the registry row is there");
        serde_json::to_vec(&summary.agent).expect("a row serialises")
    };
    let before = row_of(&store).await;

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let frames = choose_and_collect(
        &mut runtime,
        &backend,
        &tx,
        &mut rx,
        2,
        AuthChoice::Method(METHOD.to_owned()),
    )
    .await;
    assert!(
        matches!(terminal(&frames), AuthFrame::Done { .. }),
        "the login ran to its end: {frames:?}"
    );

    assert_eq!(
        before,
        row_of(&store).await,
        "the outcome reaches `agent_box` through the probe and `agent` not at all"
    );

    runtime.finish_background(PATIENCE).await;
}

/// `R-SEC-2` / `R-ID-7`: no frame, and no `Debug` of the runtime's own state, may carry a
/// credential value.
///
/// The URL is allowed — the user is looking at it — and the sentinel *inside* the token
/// file is what is asserted absent.
#[tokio::test]
async fn no_frame_carries_anything_but_ids_text_and_status() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_URL", LINK),
            ("FIXTURE_CRED", CREDENTIAL),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let live = format!("{:?}", runtime.auth);
    assert!(
        !live.contains(CREDENTIAL) && !live.contains("SENTINEL-TOKEN-VALUE"),
        "a live login prints ids and finishedness, never a line or a link: {live}"
    );

    let frames = choose_and_collect(
        &mut runtime,
        &backend,
        &tx,
        &mut rx,
        2,
        AuthChoice::Method(METHOD.to_owned()),
    )
    .await;
    for (_, frame) in &frames {
        let rendered = format!("{frame:?}");
        assert!(
            !rendered.contains(CREDENTIAL),
            "a frame may carry ids, text and a status, never a credential: {rendered}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("credential"))
            .expect("the fixture wrote its credential")
            .trim(),
        CREDENTIAL,
        "and the value the assertion is about really was on this box"
    );

    runtime.finish_background(PATIENCE).await;
}

/// D17 through the runtime: `o` is forwarded into the live flow and answered at **its**
/// own `seq`, so the pane's link stays on screen.
#[tokio::test]
async fn open_is_forwarded_to_the_live_flow_and_answered_at_its_own_seq() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_HOLD", "1"),
            ("FIXTURE_URL", LINK),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::AuthChoose {
                    choice: AuthChoice::Method(METHOD.to_owned()),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");

    // The link arrives on the adapter's stderr; `o` is only offered once it has.
    let url = loop {
        match next_frame(&mut rx).await {
            (seq, AuthFrame::Url(url)) => {
                assert_eq!(seq, 2, "the link answers the choice, not the start");
                break url;
            }
            (_, other) => assert!(
                matches!(other, AuthFrame::Line(_)),
                "a held flow says nothing but lines until it is opened: {other:?}"
            ),
        }
    };
    assert_eq!(url, LINK);

    let served = runtime
        .serve(&backend, &tx, &envelope(3, StoreRequest::AuthOpen { url }))
        .await;
    assert!(
        matches!(served, Served::Deferred),
        "the opener runs in the flow's own task: {served:?}"
    );
    let (seq, frame) = next_frame(&mut rx).await;
    assert_eq!(seq, 3, "`o` is answered at its own address");
    assert!(
        matches!(frame, AuthFrame::Opened),
        "the opener was spawned: {frame:?}"
    );

    // The recorder exits at once; give it the moment the kernel needs.
    for _ in 0..200u32 {
        if !opened(tmp.path()).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        opened(tmp.path()),
        vec![LINK.to_owned()],
        "the URL travels as the opener's one argument, unmangled"
    );

    runtime.shutdown(Duration::from_millis(500)).await;
}

// -------------------------------------------------------------------------------------
// Ends
// -------------------------------------------------------------------------------------

/// D18's cancellation: acknowledged at its own `seq`, the stream ends itself at the
/// choice's, and the child is gone.
#[tokio::test]
async fn cancel_answers_cancelling_then_the_stream_ends_cancelled_and_no_child_survives() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let backend = Backend::memory(store.clone());
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let before = stored_box(&store, agent_id).await;
    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let pid = fixture_pid(tmp.path()).expect("the fixture wrote its pid when it started");

    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                2,
                StoreRequest::AuthChoose {
                    choice: AuthChoice::Method(METHOD.to_owned()),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");

    let cancelling = runtime
        .serve(&backend, &tx, &envelope(3, StoreRequest::AuthCancel))
        .await;
    assert!(
        matches!(
            cancelling,
            Served::Reply(StoreReply::Auth(AuthFrame::Cancelling))
        ),
        "a cancel is answered at once, not when the flow notices: {cancelling:?}"
    );

    let last = loop {
        let (seq, frame) = next_frame(&mut rx).await;
        if is_terminal(&frame) {
            break (seq, frame);
        }
    };
    assert_eq!(last.0, 2, "the stream keeps the choice's address");
    assert!(
        matches!(last.1, AuthFrame::Cancelled),
        "the task ends its own stream: {:?}",
        last.1
    );
    assert_not_running(pid, "a cancelled login").await;
    assert_eq!(
        serde_json::to_value(&before).expect("a row serialises"),
        serde_json::to_value(&stored_box(&store, agent_id).await).expect("a row serialises"),
        "and a cancelled login leaves `agent_box` exactly as it found it"
    );

    runtime.finish_background(PATIENCE).await;
}

/// The shutdown path: the token first, the handle after, and no child left behind.
#[tokio::test]
async fn shutdown_cancels_then_aborts_a_running_login_and_no_child_survives() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let pid = fixture_pid(tmp.path()).expect("the fixture wrote its pid when it started");
    assert!(runtime.auth_running());

    runtime.shutdown(Duration::from_millis(500)).await;
    assert!(
        !runtime.auth_running(),
        "the runtime lets go of the login it just ended"
    );
    assert_not_running(pid, "a login the runtime shut down").await;
}

/// D19's second claim (hazard H-16): a login holds the row's re-probe claim for its whole
/// life, so a chat started during the browser round trip cannot re-probe under it.
#[tokio::test]
async fn a_flow_holds_the_reprobe_claim_for_its_row() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    assert!(
        runtime.reprobe_claims.claim((agent_id, ids::BOX)).is_none(),
        "a staleness re-probe of this row waits for the login"
    );
    assert!(
        runtime
            .reprobe_claims
            .claim((AgentId::new(), ids::BOX))
            .is_some(),
        "another row on this box is not excluded"
    );

    runtime.shutdown(Duration::from_millis(500)).await;
    assert!(
        runtime.reprobe_claims.claim((agent_id, ids::BOX)).is_some(),
        "and the claim goes with the flow"
    );
}

/// Review M-1: a runtime that lets go of a login **without** cancelling it.
///
/// A panic on the worker loop, or any drop of [`AgentRuntime`] that never reaches
/// `shutdown`, drops the [`LiveAuth`] — which closes the command channel and *drops* the
/// token clone rather than tripping it. From that moment nobody can choose, open or cancel
/// this flow: its `AuthCancel` has no runtime to reach. Bounded only by the idle clock it
/// would keep an adapter — and its OAuth loopback listener — alive for the whole cap, and
/// an adapter that prints any periodic line resets that clock forever (`auth/run.rs`).
///
/// So a closed command channel is read as what it is: the last caller is gone.
#[tokio::test]
async fn a_login_whose_runtime_let_go_of_it_cancels_itself_rather_than_waiting() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, agent_id) =
        login_store(tmp.path(), &[("FIXTURE_KEY", "set"), ("FIXTURE_HOLD", "1")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let pid = fixture_pid(tmp.path()).expect("the fixture wrote its pid when it started");

    // The drop a panicking loop leaves behind: the task handle is detached rather than
    // aborted, the sender goes, and the token is dropped **uncancelled**.
    drop(runtime.auth.take().expect("the login is live"));

    let last = loop {
        let (_, frame) = next_frame(&mut rx).await;
        if is_terminal(&frame) {
            break frame;
        }
    };
    assert!(
        matches!(last, AuthFrame::Cancelled),
        "a flow no caller can reach again ends itself: {last:?}"
    );
    assert_not_running(pid, "a login whose runtime let go of it").await;
}

/// A driver whose `authenticate` is the seam's default: it refuses, and it refuses on the
/// **first poll**.
///
/// That is what makes review L-1 a deterministic case rather than a race: the loop's
/// `select!` is `biased` towards the flow, so a command queued before the task starts is
/// still in the channel when the loop breaks, and whether it is ever answered is then a
/// question about the drain and not about scheduling.
#[derive(Debug)]
struct RefusingDriver;

impl AgentDriver for RefusingDriver {
    fn name(&self) -> &str {
        "refusing-fixture"
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps::default()
    }

    fn start<'a>(
        &'a self,
        _spec: SessionSpec,
        _prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn AgentSession>> {
        Box::pin(async { Err(DriverError::Unsupported("start")) })
    }
}

/// Review L-1: a command deferred into the window between the loop and the last frame is
/// answered at its own address, not dropped.
///
/// `auth_command` sees a live receiver for as long as the task holds one — through the
/// event drain, the re-probe and the row write — and answers [`Served::Deferred`]. A
/// command that then goes down with the task is the "deferred with no frame" shape MOD-20's
/// own review rejected: the pane spent a request and hears nothing back, ever.
#[tokio::test]
async fn a_command_still_queued_when_the_flow_ends_is_refused_rather_than_dropped() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let backend = Backend::memory(MemStore::demo());
    let writer = recording_writer(&backend).expect("a memory backend hands out a writer");
    let origin = Origin::Tab(crate::ui::tabs::TabId("settings"));
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Queued before the flow is polled even once, and never read by the loop.
    commands_tx
        .send(AuthCommand::Open {
            url: LINK.to_owned(),
            reply: ReplyAddr {
                seq: 3,
                origin: origin.clone(),
            },
        })
        .expect("the task holds the receiver");

    run_auth(AuthArgs {
        driver: Box::new(RefusingDriver),
        agent: login_row(AgentId::new(), Transport::Acp, tmp.path(), &[]),
        existing: None,
        box_id: ids::BOX,
        writer,
        cwd: tmp.path().to_path_buf(),
        cancel: CancellationToken::new(),
        commands: commands_rx,
        opener: OpenerCommand::Custom(recorder(tmp.path())),
        deliver_limits: DeliverLimits::default(),
        frames: Frames::new(
            tx,
            ReplyAddr {
                seq: 2,
                origin: origin.clone(),
            },
        ),
    })
    .await;

    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push((reply.seq, reply.reply));
    }
    assert!(
        replies.iter().any(|(seq, reply)| *seq == 3
            && matches!(
                reply,
                StoreReply::Failed { request, message }
                    if *request == "auth_open" && message == "this login has ended"
            )),
        "the queued command is answered at its own address: {replies:?}"
    );
    assert!(
        replies
            .iter()
            .any(|(seq, reply)| *seq == 2
                && matches!(reply, StoreReply::Auth(AuthFrame::Failed { .. }))),
        "and the stream still ends with the flow's own last frame: {replies:?}"
    );
    assert!(
        opened(tmp.path()).is_empty(),
        "a login that has ended opens nothing: {:?}",
        opened(tmp.path())
    );
}

// -------------------------------------------------------------------------------------
// MOD-22: a pasted redirect, delivered from inside the live flow (D269, D277, D286)
//
// No assertion message here prints what the listener received: that alone carries the
// code sentinel. Replies are printed freely, since the rule is that none can carry it.
// -------------------------------------------------------------------------------------

/// The listener's page, as a browser would have been shown it.
const SIGNED_IN: &str = "<title>signed in</title>";

/// A patience for a refusal that must *not* happen: nothing connects within it.
const QUIET: Duration = Duration::from_millis(200);

/// A loopback listener on a free port, and the port.
async fn listener() -> (u16, tokio::net::TcpListener) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free loopback port");
    let port = listener.local_addr().expect("a bound address").port();
    (port, listener)
}

/// The link a loopback adapter prints: a vendor URL whose `redirect_uri` is this box's
/// `127.0.0.1:<port>/`, carrying [`STATE`].
fn loopback_link(port: u16) -> String {
    format!("https://h.invalid/login?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2F&state={STATE}")
}

/// The address a browser would fail to open: `code` is [`CODE`], `state` is `state`.
fn pasted(port: u16, state: &str) -> RedirectUrl {
    RedirectUrl::new(format!(
        "http://127.0.0.1:{port}/?code={CODE}&state={state}"
    ))
}

/// The `DeliverLimits` a case with a silent listener would otherwise wait fifteen seconds
/// on.
fn quick_limits() -> DeliverLimits {
    DeliverLimits {
        connect: Duration::from_millis(500),
        response: Duration::from_millis(200),
    }
}

/// Reads one request head (through the blank line) off `stream`.
async fn read_head(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt as _;
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream
            .read(&mut buf)
            .await
            .expect("the request is readable");
        if read == 0 {
            break;
        }
        head.extend_from_slice(&buf[..read]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// A listener that reads one request, answers `200` with [`SIGNED_IN`] and closes, and
/// only **then** lets the adapter answer `authenticate` (it creates `marker`, which the
/// fixture's `FIXTURE_WAIT_FOR` polls for) once `release` fires. Yields the head it read.
fn answering_listener(
    listener: tokio::net::TcpListener,
    marker: PathBuf,
    release: oneshot::Receiver<()>,
) -> JoinHandle<String> {
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        let (mut stream, _) = listener.accept().await.expect("the delivery connects");
        let head = read_head(&mut stream).await;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{SIGNED_IN}",
            SIGNED_IN.len()
        );
        stream
            .write_all(answer.as_bytes())
            .await
            .expect("the answer is written");
        stream.shutdown().await.expect("the answer is closed");
        drop(stream);
        let _ = release.await;
        std::fs::write(&marker, b"").expect("the marker lands");
        head
    })
}

/// A listener that accepts and says nothing, holding every connection until aborted, and
/// signals each accept on the receiver it returns (review L-9).
fn silent_listener(
    listener: tokio::net::TcpListener,
) -> (JoinHandle<()>, mpsc::UnboundedReceiver<()>) {
    let (accepted_tx, accepted) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let (stream, _) = listener.accept().await.expect("a delivery connects");
            held.push(stream);
            let _ = accepted_tx.send(());
        }
    });
    (task, accepted)
}

/// Whether `listener` is connected to within [`QUIET`].
async fn accepts_within_quiet(listener: &tokio::net::TcpListener) -> bool {
    tokio::time::timeout(QUIET, listener.accept()).await.is_ok()
}

/// Chooses [`METHOD`] at seq 2 and waits for the link the adapter prints.
async fn choose_and_await_link(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
) -> String {
    let served = runtime
        .serve(
            backend,
            tx,
            &envelope(
                2,
                StoreRequest::AuthChoose {
                    choice: AuthChoice::Method(METHOD.to_owned()),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    loop {
        match next_frame(rx).await {
            (seq, AuthFrame::Url(url)) => {
                assert_eq!(seq, 2, "the link answers the choice");
                return url;
            }
            (_, other) => assert!(
                matches!(other, AuthFrame::Line(_)),
                "a flow says nothing but lines before its link: {other:?}"
            ),
        }
    }
}

/// `AuthDeliver` at `seq`, which the live flow takes (`Served::Deferred`).
async fn deliver_at(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    seq: Seq,
    url: RedirectUrl,
) {
    let served = runtime
        .serve(
            backend,
            tx,
            &envelope(seq, StoreRequest::AuthDeliver { url }),
        )
        .await;
    assert!(
        matches!(served, Served::Deferred),
        "a delivery goes into the running flow: {served:?}"
    );
}

/// `AuthCancel` at `seq`, answered `Cancelling` at once.
async fn cancel_at(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    seq: Seq,
) {
    let served = runtime
        .serve(backend, tx, &envelope(seq, StoreRequest::AuthCancel))
        .await;
    assert!(
        matches!(
            served,
            Served::Reply(StoreReply::Auth(AuthFrame::Cancelling))
        ),
        "a cancel is answered at once: {served:?}"
    );
}

/// Every reply up to and including the flow's terminal frame, `Failed`s included
/// ([`next_frame`] panics on those).
async fn replies_until_terminal(
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
) -> Vec<(Seq, StoreReply)> {
    let mut replies = Vec::new();
    loop {
        let reply = next_reply(rx).await;
        let last = matches!(&reply.reply, StoreReply::Auth(frame) if is_terminal(frame));
        replies.push((reply.seq, reply.reply));
        if last {
            return replies;
        }
    }
}

/// Whether `reply` is a refusal of `auth_deliver` that says exactly `sentence`.
fn refused_with(reply: &StoreReply, sentence: &str) -> bool {
    matches!(
        reply,
        StoreReply::Failed { request, message }
            if *request == "auth_deliver" && message == sentence
    )
}

/// The next reply must be the refusal of the deliver at `seq`, in `sentence`.
async fn expect_refusal(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>, seq: Seq, sentence: &str) {
    let reply = next_reply(rx).await;
    assert_eq!(reply.seq, seq, "a deliver is answered at its own address");
    assert!(
        refused_with(&reply.reply, sentence),
        "expected `{sentence}`, got {:?}",
        reply.reply
    );
}

/// D269 end to end: the paste reaches the port the link advertised, as one `GET` of the
/// pasted path and query, and the listener's answer reaches the pane **before** the
/// login's own result.
#[tokio::test]
async fn a_pasted_redirect_reaches_the_advertised_port_and_the_login_completes() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let link = loopback_link(port);
    let marker = tmp.path().join("delivered");
    let marker_text = marker.to_string_lossy().into_owned();
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_CRED", CREDENTIAL),
            ("FIXTURE_URL", &link),
            ("FIXTURE_WAIT_FOR", &marker_text),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (release, released) = oneshot::channel();
    let _ = release.send(());
    let head = answering_listener(bound, marker, released);

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let url = choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    assert_eq!(url, link);
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, STATE)).await;
    let replies = replies_until_terminal(&mut rx).await;

    let head = tokio::time::timeout(PATIENCE, head)
        .await
        .expect("the delivery reached the listener")
        .expect("the listener ran");
    let request_line = format!("GET /?code={CODE}&state={STATE} HTTP/1.1\r\n");
    assert!(
        head.starts_with(&request_line),
        "one GET of the pasted path and query, to the advertised port"
    );
    let delivered = replies.iter().position(|(seq, reply)| {
        *seq == 3
            && matches!(
                reply,
                StoreReply::Auth(AuthFrame::Delivered(said))
                    if said.status == 200 && said.said.as_deref() == Some("signed in")
            )
    });
    let done = replies.iter().position(|(seq, reply)| {
        *seq == 2
            && matches!(
                reply,
                StoreReply::Auth(AuthFrame::Done {
                    status: ProbeStatus::Ready,
                    ..
                })
            )
    });
    assert!(
        delivered.is_some() && done.is_some() && delivered < done,
        "`Delivered` at the deliver's seq, then `Done {{ ready }}` at the choice's: \
                 {replies:?}"
    );

    runtime.finish_background(PATIENCE).await;
}

/// D265 in the worker: the port is checked against the flow's own record, and a paste
/// for another one connects nowhere.
#[tokio::test]
async fn a_paste_for_another_port_is_refused_and_nothing_connects() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (advertised, on_advertised) = listener().await;
    let (other, on_other) = listener().await;
    let link = loopback_link(advertised);
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_HOLD", "1"),
            ("FIXTURE_URL", &link),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(other, STATE)).await;
    expect_refusal(
        &mut rx,
        3,
        &format!("the address is for port {other}; this login is listening on {advertised}"),
    )
    .await;
    assert!(
        !accepts_within_quiet(&on_advertised).await,
        "the advertised port heard nothing"
    );
    assert!(
        !accepts_within_quiet(&on_other).await,
        "and neither did the pasted one"
    );

    cancel_at(&mut runtime, &backend, &tx, 4).await;
    let replies = replies_until_terminal(&mut rx).await;
    assert!(
        matches!(
            replies.last(),
            Some((2, StoreReply::Auth(AuthFrame::Cancelled)))
        ),
        "the login is still the pane's to cancel: {replies:?}"
    );

    runtime.finish_background(PATIENCE).await;
}

/// D247's rule (MOD-23): the worker's check is the authority, whatever the pane let
/// through.
#[tokio::test]
async fn a_stale_state_is_refused_by_the_worker_even_if_the_pane_let_it_through() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let link = loopback_link(port);
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_HOLD", "1"),
            ("FIXTURE_URL", &link),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, "OTHER-STATE")).await;
    expect_refusal(&mut rx, 3, &PasteError::StaleState.to_string()).await;
    assert!(!accepts_within_quiet(&bound).await, "nothing connected");

    cancel_at(&mut runtime, &backend, &tx, 4).await;
    replies_until_terminal(&mut rx).await;
    runtime.finish_background(PATIENCE).await;
}

/// A link with no loopback `redirect_uri` (MOD-21's own) gives the worker nothing to
/// deliver to.
#[tokio::test]
async fn a_deliver_before_any_loopback_redirect_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_HOLD", "1"),
            ("FIXTURE_URL", LINK),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    assert_eq!(
        choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await,
        LINK
    );
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, STATE)).await;
    expect_refusal(&mut rx, 3, NO_LOOPBACK_REDIRECT).await;
    assert!(!accepts_within_quiet(&bound).await, "nothing connected");

    cancel_at(&mut runtime, &backend, &tx, 4).await;
    replies_until_terminal(&mut rx).await;
    runtime.finish_background(PATIENCE).await;
}

/// `auth_command`'s first refusal covers the new request too.
#[tokio::test]
async fn a_deliver_with_no_login_running_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (store, _agent_id) = login_store(tmp.path(), &[("FIXTURE_KEY", "set")]).await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::AuthDeliver {
                    url: pasted(9, STATE),
                },
            ),
        )
        .await
    {
        Served::Reply(reply) => assert!(
            matches!(
                &reply,
                StoreReply::Failed { request, message }
                    if *request == "auth_deliver" && message == "no login is running"
            ),
            "refused by name: {reply:?}"
        ),
        other => panic!("a deliver with no flow is refused, not served: {other:?}"),
    }
    assert_eq!(fixture_pid(tmp.path()), None, "and nothing ran");
}

/// One delivery at a time: a second is refused by name, and the first is still answered
/// exactly once when the login ends under it.
#[tokio::test]
async fn a_second_deliver_while_one_is_in_flight_is_refused() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let (silent, _accepted) = silent_listener(bound);
    let link = loopback_link(port);
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_HOLD", "1"),
            ("FIXTURE_URL", &link),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    // The default limits (F-5): the first delivery outlives everything below.
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, STATE)).await;
    deliver_at(&mut runtime, &backend, &tx, 4, pasted(port, STATE)).await;
    expect_refusal(&mut rx, 4, DELIVERY_IN_FLIGHT).await;

    cancel_at(&mut runtime, &backend, &tx, 5).await;
    let replies = replies_until_terminal(&mut rx).await;
    let first = replies
        .iter()
        .position(|(seq, reply)| *seq == 3 && refused_with(reply, LOGIN_ENDED));
    assert!(
        first.is_some() && first < Some(replies.len() - 1),
        "the first delivery is answered `{LOGIN_ENDED}` before the stream ends: \
                 {replies:?}"
    );
    assert!(
        matches!(
            replies.last(),
            Some((2, StoreReply::Auth(AuthFrame::Cancelled)))
        ),
        "{replies:?}"
    );

    silent.abort();
    runtime.finish_background(PATIENCE).await;
}

/// D269(c)/D277: the delivery runs beside the flow, so `x` is served while it is in
/// flight, and a cancelled login does not wait out the response deadline.
#[tokio::test]
async fn cancel_is_served_while_a_delivery_is_in_flight() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let (silent, mut accepted) = silent_listener(bound);
    let link = loopback_link(port);
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_HOLD", "1"),
            ("FIXTURE_URL", &link),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    let pid = fixture_pid(tmp.path()).expect("the fixture wrote its pid when it started");
    choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, STATE)).await;
    // Review L-9: the listener has accepted the delivery's connection, so the `x` below
    // lands on a delivery that is provably in flight rather than one not yet started.
    tokio::time::timeout(Duration::from_secs(5), accepted.recv())
        .await
        .expect("the delivery connects well inside its deadlines")
        .expect("the listener is still accepting");

    cancel_at(&mut runtime, &backend, &tx, 4).await;
    let replies = tokio::time::timeout(Duration::from_secs(5), replies_until_terminal(&mut rx))
        .await
        .expect("the login ends well inside the 15 s response deadline");
    let answers: Vec<_> = replies.iter().filter(|(seq, _)| *seq == 3).collect();
    assert!(
        answers.len() == 1 && refused_with(&answers[0].1, LOGIN_ENDED),
        "the deliver is answered exactly once, `{LOGIN_ENDED}`: {replies:?}"
    );
    assert!(
        matches!(
            replies.last(),
            Some((2, StoreReply::Auth(AuthFrame::Cancelled)))
        ),
        "{replies:?}"
    );
    assert_not_running(pid, "a login cancelled mid-delivery").await;

    silent.abort();
    runtime.finish_background(PATIENCE).await;
}

/// D286: the one reason `with_deliver_limits` exists. A listener that never answers
/// times the delivery out, and the login is still there to finish or cancel.
#[tokio::test]
async fn a_silent_listener_times_the_delivery_out_and_the_login_keeps_running() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let (silent, _accepted) = silent_listener(bound);
    let link = loopback_link(port);
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_HOLD", "1"),
            ("FIXTURE_URL", &link),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path()).with_deliver_limits(quick_limits());
    let (tx, mut rx) = mpsc::unbounded_channel();

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, STATE)).await;
    let reply = next_reply(&mut rx).await;
    assert_eq!(reply.seq, 3, "answered at the deliver's own address");
    assert!(
        matches!(
            &reply.reply,
            StoreReply::Failed { request, message }
                if *request == "auth_deliver" && message.contains("did not answer within")
        ),
        "a silent listener times out: {:?}",
        reply.reply
    );
    assert!(runtime.auth_running(), "and the login keeps running");

    cancel_at(&mut runtime, &backend, &tx, 4).await;
    let replies = replies_until_terminal(&mut rx).await;
    assert!(
        matches!(
            replies.last(),
            Some((2, StoreReply::Auth(AuthFrame::Cancelled)))
        ),
        "{replies:?}"
    );

    silent.abort();
    runtime.finish_background(PATIENCE).await;
}

/// R-10's ordering (D286): a listener that lets the adapter finish and closes without a
/// word is still answered for, and **before** the login's own result.
#[tokio::test]
async fn a_delivery_the_listener_drops_is_answered_before_the_logins_result() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let link = loopback_link(port);
    let marker = tmp.path().join("delivered");
    let marker_text = marker.to_string_lossy().into_owned();
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_CRED", CREDENTIAL),
            ("FIXTURE_URL", &link),
            ("FIXTURE_WAIT_FOR", &marker_text),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let dropping = tokio::spawn(async move {
        let (mut stream, _) = bound.accept().await.expect("the delivery connects");
        read_head(&mut stream).await;
        std::fs::write(&marker, b"").expect("the marker lands");
        drop(stream);
    });

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, STATE)).await;
    let replies = replies_until_terminal(&mut rx).await;
    tokio::time::timeout(PATIENCE, dropping)
        .await
        .expect("the delivery reached the listener")
        .expect("the listener ran");

    let closed = DeliverError::ClosedWithoutAnswer {
        target: format!("127.0.0.1:{port}"),
    }
    .to_string();
    let answered = replies
        .iter()
        .position(|(seq, reply)| *seq == 3 && refused_with(reply, &closed));
    let done = replies.iter().position(|(seq, reply)| {
        *seq == 2 && matches!(reply, StoreReply::Auth(AuthFrame::Done { .. }))
    });
    assert!(
        answered.is_some() && done.is_some() && answered < done,
        "the dropped delivery is answered before `Done`: {replies:?}"
    );

    runtime.finish_background(PATIENCE).await;
}

/// Review L-1 for the new command: a `Deliver` still queued when the flow ends is refused
/// at its own address rather than dropped.
#[tokio::test]
async fn a_deliver_queued_when_the_flow_ends_is_refused_rather_than_dropped() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let backend = Backend::memory(MemStore::demo());
    let writer = recording_writer(&backend).expect("a memory backend hands out a writer");
    let origin = Origin::Tab(crate::ui::tabs::TabId("settings"));
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Queued before the flow is polled even once, and never read by the loop.
    commands_tx
        .send(AuthCommand::Deliver {
            url: pasted(9, STATE),
            reply: ReplyAddr {
                seq: 3,
                origin: origin.clone(),
            },
        })
        .expect("the task holds the receiver");

    run_auth(AuthArgs {
        driver: Box::new(RefusingDriver),
        agent: login_row(AgentId::new(), Transport::Acp, tmp.path(), &[]),
        existing: None,
        box_id: ids::BOX,
        writer,
        cwd: tmp.path().to_path_buf(),
        cancel: CancellationToken::new(),
        commands: commands_rx,
        opener: OpenerCommand::Custom(recorder(tmp.path())),
        deliver_limits: DeliverLimits::default(),
        frames: Frames::new(
            tx,
            ReplyAddr {
                seq: 2,
                origin: origin.clone(),
            },
        ),
    })
    .await;

    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push((reply.seq, reply.reply));
    }
    assert!(
        replies
            .iter()
            .any(|(seq, reply)| *seq == 3 && refused_with(reply, LOGIN_ENDED)),
        "the queued deliver is answered at its own address: {replies:?}"
    );
    assert!(
        matches!(
            replies.last(),
            Some((2, StoreReply::Auth(AuthFrame::Failed { .. })))
        ),
        "and the stream still ends with the flow's own last frame: {replies:?}"
    );
}

/// The credential rule (D273) through the worker: the pasted code is on no frame and in
/// no `Debug` — the runtime's, the command's or the request's. The state is allowed: the
/// link on screen already shows it.
#[tokio::test]
async fn no_frame_and_no_debug_carries_the_pasted_code() {
    let tmp = tempfile::tempdir().expect("a throwaway directory");
    let (port, bound) = listener().await;
    let link = loopback_link(port);
    let marker = tmp.path().join("delivered");
    let marker_text = marker.to_string_lossy().into_owned();
    let (store, agent_id) = login_store(
        tmp.path(),
        &[
            ("FIXTURE_KEY", "set"),
            ("FIXTURE_CRED", CREDENTIAL),
            ("FIXTURE_URL", &link),
            ("FIXTURE_WAIT_FOR", &marker_text),
        ],
    )
    .await;
    let backend = Backend::memory(store);
    let mut runtime = login_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (release, released) = oneshot::channel();
    let head = answering_listener(bound, marker, released);

    let request = StoreRequest::AuthDeliver {
        url: pasted(port, STATE),
    };
    let command = AuthCommand::Deliver {
        url: pasted(port, STATE),
        reply: ReplyAddr {
            seq: 3,
            origin: Origin::Tab(crate::ui::tabs::TabId("settings")),
        },
    };
    let mut printed = vec![format!("{request:?}"), format!("{command:?}")];

    start_login(&mut runtime, &backend, &tx, &mut rx, 1, agent_id).await;
    choose_and_await_link(&mut runtime, &backend, &tx, &mut rx).await;
    deliver_at(&mut runtime, &backend, &tx, 3, pasted(port, STATE)).await;
    // The listener has answered; the adapter is still waiting on the marker.
    let delivered = next_reply(&mut rx).await;
    assert_eq!(delivered.seq, 3);
    assert!(
        matches!(delivered.reply, StoreReply::Auth(AuthFrame::Delivered(_))),
        "the listener's answer is relayed"
    );
    printed.push(format!("{:?}", delivered.reply));
    printed.push(format!("{runtime:?}"));
    printed.push(format!("{:?}", runtime.auth));
    let _ = release.send(());

    for (_, reply) in replies_until_terminal(&mut rx).await {
        printed.push(format!("{reply:?}"));
    }
    assert!(
        tokio::time::timeout(PATIENCE, head)
            .await
            .expect("the delivery reached the listener")
            .expect("the listener ran")
            .contains(CODE),
        "and the code really did travel, to the listener alone"
    );
    for text in &printed {
        assert!(
            !text.contains(CODE),
            "a frame or a `Debug` carried the pasted code"
        );
    }

    runtime.finish_background(PATIENCE).await;
}
