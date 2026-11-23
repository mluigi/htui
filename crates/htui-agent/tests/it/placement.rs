//! MOD-44 M2 T1 (plan P19, P20, P23, P25): a session placed on a target through a launch
//! decorator.
//!
//! Every case runs over `placement::testkit::Hop`, a decorator whose "target" is this box: it
//! wraps the launch in `setsid -w sh -c` with the same wrapper and pid file a container exec uses,
//! records every remote `signal` and `kill`, and does a real group kill. No docker is needed, and
//! what is asserted is the seam: which launch the adapters hand the decorator, what the child sees,
//! and that every stop goes to the remote as well as (or instead of) the local client.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use htui_agent::acp::{AcpDriver, AcpIo, SessionOptions, Stamp, open_session};
use htui_agent::cli::CliDriver;
use htui_agent::driver::{
    AgentDriver, AgentSession, McpServerSpec, PermissionPolicy, SessionSpec, ToolExposure,
};
use htui_agent::error::DriverError;
use htui_agent::event::DriverEvent;
use htui_agent::launch::{AgentSettings, ResolvedLaunch, SESSION_VAR, Spawned, StopSignal, spawn};
use htui_agent::placement::testkit::Hop;
use htui_agent::placement::{LaunchDecorator, MountedDir, SessionPlace, not_probed_on_target};
use htui_agent::registry::caps_for;
use htui_core::model::{Agent as AgentRow, AgentId, Billing, StepId, Transport};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

/// How long a stop is given to land before the case calls it missing.
const WINDOW: Duration = Duration::from_secs(5);

/// A billing name a `subscription` row lists: neutral, not a vendor's (`R-AGT-5`).
const BILLING: &str = "HTUI_TEST_PLACED_BILLING";

/// A spec over `cwd`, placed nowhere.
fn spec(cwd: PathBuf) -> SessionSpec {
    SessionSpec {
        agent_id: AgentId::new(),
        step_id: StepId::new(),
        cwd,
        extra_dirs: Vec::new(),
        env: BTreeMap::new(),
        model: None,
        tools: ToolExposure::default(),
        mcp: Vec::new(),
        permission: PermissionPolicy::default(),
        retain_raw: false,
        resume: None,
        budget_micros: None,
        prompt: None,
        place: None,
    }
}

/// `spec` placed through `hop`, with `launch` as the target's recorded launch.
fn placed(
    mut spec: SessionSpec,
    hop: &Arc<Hop>,
    launch: Option<ResolvedLaunch>,
    mcp_dir: Option<MountedDir>,
) -> SessionSpec {
    spec.place = Some(SessionPlace {
        decorator: Arc::clone(hop) as Arc<dyn LaunchDecorator>,
        launch,
        mcp_dir,
    });
    spec
}

/// A row of `transport` whose own launch cannot resolve on this box: its one tool is on no `PATH`,
/// so a launch a placed session spawns can only have come from the place. Billed by subscription,
/// listing [`BILLING`].
fn unresolvable_row(transport: Transport) -> AgentRow {
    let now = Utc::now();
    let mut settings = json!({ "api_billing_env": [BILLING] });
    if transport == Transport::Cli {
        settings["cli"] = json!({
            "stream": htui_agent::cli::STREAM,
            "permission_mode": "acceptEdits",
            "extra_args": [],
        });
        settings["usage"] = json!({ "scope": "model_usage" });
    }
    AgentRow {
        id: AgentId::new(),
        name: "placed".to_owned(),
        transport,
        launch: json!({
            "command": "${tool}",
            "args": [],
            "env": {},
            "discovery": {
                "handshake": false,
                "tools": { "tool": { "kind": "path", "names": ["htui-no-such-binary-7c1d"] } },
            },
        }),
        models: vec!["row-model".to_owned()],
        default_model: None,
        billing: Billing::Subscription,
        enabled: true,
        settings,
        created_at: now,
        updated_at: now,
    }
}

fn acp_driver() -> AcpDriver {
    let row = unresolvable_row(Transport::Acp);
    AcpDriver::from_row_with_probe(&row, None, caps_for(&row)).expect("the row parses")
}

fn cli_driver() -> CliDriver {
    let row = unresolvable_row(Transport::Cli);
    CliDriver::from_row_with_probe(&row, None, caps_for(&row)).expect("the row parses")
}

/// Writes `contents` as an executable without opening the `ETXTBSY` window.
fn executable(path: &Path, contents: &str) {
    crate::write_executable::write_executable(path, contents);
}

/// A launch of `sh -c script`.
fn sh(script: &str) -> ResolvedLaunch {
    ResolvedLaunch {
        command: "sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        env: BTreeMap::new(),
        env_remove: Vec::new(),
    }
}

/// Spawns `launch` through `hop` as a session would: wrapped, spawned here, the remote attached.
async fn hop_spawn(hop: &Arc<Hop>, launch: &ResolvedLaunch, cwd: &Path) -> Spawned {
    let wrapped = hop
        .wrap(launch, cwd, true)
        .expect("the hop wraps any launch");
    spawn(&wrapped.local, &wrapped.local_cwd)
        .await
        .expect("setsid and sh are on this box")
        .with_remote(wrapped.remote)
}

/// The pid the wrapper of `hop`'s last wrap recorded, once it has.
async fn inner_pid(hop: &Hop) -> u32 {
    let deadline = tokio::time::Instant::now() + WINDOW;
    loop {
        if let Some(pid) = hop.inner_pid() {
            return pid;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the wrapper never recorded its pid"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// `/proc/<pid>`'s state letter, or `None` once the pid is gone.
fn state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = stat.rsplit_once(')').map(|(_, rest)| rest).unwrap_or("");
    after.trim().chars().next()
}

/// Fails unless `pid` is gone or a zombie within [`WINDOW`].
async fn assert_not_running(pid: u32, what: &str) {
    let deadline = tokio::time::Instant::now() + WINDOW;
    loop {
        match state(pid) {
            None | Some('Z' | 'X') => return,
            Some(state) => assert!(
                tokio::time::Instant::now() < deadline,
                "{what}: pid {pid} is still running (state {state})"
            ),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until `hop` has recorded `kills` remote kills, failing past [`WINDOW`].
async fn await_kills(hop: &Hop, kills: usize) {
    let deadline = tokio::time::Instant::now() + WINDOW;
    while hop.kills() < kills {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the remote saw {} kills, not {kills}",
            hop.kills()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------------------------------------
// P19: the adapters start from the place's launch
// ---------------------------------------------------------------------------------------------

/// A placed ACP session spawns the place's recorded launch, though the row cannot resolve here,
/// through the decorator, and the child sees `spec.env` and `HTUI_SESSION=1` but neither an
/// `HTUI_OWN_ENV` name the spec carried nor the row's billing name.
#[tokio::test]
async fn a_placed_session_spawns_the_recorded_launch_with_the_session_env() {
    let tmp = tempfile::tempdir().expect("temp box");
    let env_file = tmp.path().join("env");
    let command = tmp.path().join("bin/htui-placed-adapter");
    executable(&command, "#!/bin/sh\nenv > \"$HTUI_ENV_FILE\"\nexit 0\n");
    let recorded = ResolvedLaunch {
        command: command.to_string_lossy().into_owned(),
        args: Vec::new(),
        env: BTreeMap::from([
            (
                "HTUI_ENV_FILE".to_owned(),
                env_file.to_string_lossy().into_owned(),
            ),
            (BILLING.to_owned(), "row-value".to_owned()),
        ]),
        env_remove: Vec::new(),
    };
    let own = htui_core::secret::HTUI_OWN_ENV[0];
    let hop = Hop::new();
    let mut with = placed(
        spec(tmp.path().to_path_buf()),
        &hop,
        Some(recorded.clone()),
        None,
    );
    with.env = BTreeMap::from([
        ("PLACED_SECRET".to_owned(), "s3cret".to_owned()),
        (own.to_owned(), "never-in-the-child".to_owned()),
    ]);

    let driver = acp_driver();
    let Err(err) = driver.start(with.clone(), "hi".to_owned()).await else {
        panic!("a script that exits at once opens no session");
    };
    assert!(matches!(err, DriverError::Transport(_)), "{err:?}");

    let wraps = hop.wraps();
    assert_eq!(wraps.len(), 1, "one wrap per session");
    assert_eq!(wraps[0].launch.command, recorded.command);
    assert_eq!(wraps[0].cwd, with.cwd);
    assert!(wraps[0].stdin, "a session reads stdin");
    assert_eq!(wraps[0].launch.env_remove, [BILLING]);

    let env = std::fs::read_to_string(&env_file).expect("the child recorded its environment");
    let names: BTreeMap<&str, &str> = env
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    assert_eq!(names.get("PLACED_SECRET"), Some(&"s3cret"), "{env}");
    assert_eq!(names.get(SESSION_VAR), Some(&"1"), "{env}");
    assert!(!names.contains_key(own), "{env}");
    assert!(!names.contains_key(BILLING), "{env}");
}

/// The CLI adapter starts from the place too, never from `tools::resolve` here.
#[tokio::test]
async fn a_placed_cli_launch_is_the_recorded_one() {
    let tmp = tempfile::tempdir().expect("temp box");
    let hop = Hop::new();
    let recorded = ResolvedLaunch {
        command: "/target/bin/agent".to_owned(),
        args: vec!["--marker".to_owned()],
        env: BTreeMap::from([("ROW".to_owned(), "row".to_owned())]),
        env_remove: Vec::new(),
    };
    let mut with = placed(
        spec(tmp.path().to_path_buf()),
        &hop,
        Some(recorded.clone()),
        None,
    );
    with.env.insert("SPEC".to_owned(), "spec".to_owned());

    for launch in [
        cli_driver().launch_for(&with).await,
        acp_driver().launch_for(&with).await,
    ] {
        let launch = launch.expect("a placed launch needs nothing from this box");
        assert_eq!(launch.command, recorded.command);
        assert_eq!(launch.args, recorded.args);
        assert_eq!(launch.env.get("ROW").map(String::as_str), Some("row"));
        assert_eq!(launch.env.get("SPEC").map(String::as_str), Some("spec"));
        assert_eq!(launch.env.get(SESSION_VAR).map(String::as_str), Some("1"));
        assert_eq!(launch.env_remove, [BILLING]);
    }
}

/// A place with no recorded launch is the agent not probed on the target, for both adapters, and
/// nothing is wrapped.
#[tokio::test]
async fn a_place_without_a_recorded_launch_is_not_probed_on_target() {
    let tmp = tempfile::tempdir().expect("temp box");
    let hop = Hop::new();
    let with = placed(spec(tmp.path().to_path_buf()), &hop, None, None);
    let expected = not_probed_on_target(&hop.describe());

    let drivers: [Box<dyn AgentDriver>; 2] = [Box::new(acp_driver()), Box::new(cli_driver())];
    for driver in drivers {
        let Err(err) = driver.start(with.clone(), "hi".to_owned()).await else {
            panic!("an unprobed target opens no session");
        };
        match err {
            DriverError::Spawn(message) => assert_eq!(message, expected),
            other => panic!("expected a spawn error, got {other:?}"),
        }
    }
    assert!(hop.wraps().is_empty());
    assert!(expected.contains(&hop.describe()), "{expected}");
}

// ---------------------------------------------------------------------------------------------
// P20: every stop reaches the remote
// ---------------------------------------------------------------------------------------------

/// A signal goes to the remote only: the local client is not signalled and keeps running (killing
/// it would close the agent's stdin mid-turn).
#[tokio::test]
async fn a_signal_reaches_the_remote_and_the_client_keeps_running() {
    let tmp = tempfile::tempdir().expect("temp box");
    let hop = Hop::new();
    let mut spawned = hop_spawn(&hop, &sh("sleep 1000"), tmp.path()).await;
    let client = spawned.pid().expect("a running client");
    let _ = inner_pid(&hop).await;

    spawned
        .signal(StopSignal::Interrupt)
        .expect("a remote signal is fire and forget");
    let deadline = tokio::time::Instant::now() + WINDOW;
    while hop.signals().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no remote signal");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(hop.signals(), [StopSignal::Interrupt]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        matches!(state(client), Some(state) if state != 'Z' && state != 'X'),
        "the local client was left alone: {:?}",
        state(client)
    );

    spawned.kill_tree().await.ok();
    let _ = spawned.wait().await;
}

/// `kill_tree` kills the remote once, then the client, and reaps it; the command on the target
/// dies with its group.
#[tokio::test]
async fn kill_tree_kills_the_remote_once_and_reaps_the_client() {
    let tmp = tempfile::tempdir().expect("temp box");
    let hop = Hop::new();
    let mut spawned = hop_spawn(&hop, &sh("sleep 1000"), tmp.path()).await;
    let client = spawned.pid().expect("a running client");
    let inner = inner_pid(&hop).await;

    let _ = spawned.kill_tree().await;
    assert_eq!(hop.kills(), 1);
    let _ = spawned.wait().await;
    assert_eq!(state(client), None, "the client was reaped");
    assert_not_running(inner, "the command on the target").await;
}

/// The remote kill runs even after the client exited: the wrapper can die while the agent lives.
#[tokio::test]
async fn kill_tree_after_the_client_exited_still_kills_the_remote() {
    let tmp = tempfile::tempdir().expect("temp box");
    let hop = Hop::new();
    let mut spawned = hop_spawn(&hop, &sh("exit 0"), tmp.path()).await;
    let _ = spawned.wait().await;

    let _ = spawned.kill_tree().await;
    assert_eq!(hop.kills(), 1);
}

/// A handshake that times out drops the session's `ChildGuard` mid-handshake, and the drop kills
/// the remote as well as the client.
#[tokio::test]
async fn a_dropped_guard_mid_handshake_kills_the_remote() {
    let tmp = tempfile::tempdir().expect("temp box");
    let hop = Hop::new();
    // Reads stdin and never answers: open and silent.
    let spawned = hop_spawn(&hop, &sh("cat >/dev/null"), tmp.path()).await;
    let inner = inner_pid(&hop).await;
    let io = AcpIo::from_spawned(spawned).expect("piped stdio");

    let options = SessionOptions {
        agent_name: "placed".to_owned(),
        settings: AgentSettings::default(),
        stamp: Stamp::Wall,
        handshake_timeout: Duration::from_millis(300),
    };
    let opened = open_session(io, spec(tmp.path().to_path_buf()), "hi".to_owned(), options).await;
    assert!(opened.is_err(), "a silent agent opens no session");

    await_kills(&hop, 1).await;
    assert_not_running(inner, "the command on the target").await;
}

// ---------------------------------------------------------------------------------------------
// P23: ACP's client filesystem is off in a container
// ---------------------------------------------------------------------------------------------

/// What [`fs_agent`] saw: the `initialize` params and the client's answer to its `fs/*` read.
struct FsSeen {
    initialize: Value,
    read: Value,
}

/// An agent that forwards `initialize`'s params, answers `session/new`, and on `session/prompt`
/// asks the client to read `path`, forwarding the answer and ending the turn.
#[expect(
    clippy::disallowed_methods,
    reason = "test fakes run under no TUI panic hook"
)]
async fn fs_agent(spec: SessionSpec, path: &Path) -> FsSeen {
    let (client_end, agent_end) = tokio::io::duplex(64 * 1024);
    let (init_tx, init_rx) = oneshot::channel();
    let (read_tx, read_rx) = oneshot::channel();
    let path = path.to_path_buf();
    let agent = tokio::spawn(async move {
        let (reader, mut writer) = tokio::io::split(agent_end);
        let mut lines = BufReader::new(reader).lines();
        let (mut init_tx, mut read_tx) = (Some(init_tx), Some(read_tx));
        let mut prompt = None;
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let id = message.get("id").cloned();
            let reply = match message.get("method").and_then(Value::as_str) {
                None if id == Some(json!(100)) => {
                    if let Some(tx) = read_tx.take() {
                        let _ = tx.send(message);
                    }
                    prompt.take().map(|prompt: Value| {
                        json!({ "jsonrpc": "2.0", "id": prompt, "result": { "stopReason": "end_turn" } })
                    })
                }
                Some("initialize") => {
                    if let Some(tx) = init_tx.take() {
                        let _ = tx.send(message.get("params").cloned().unwrap_or(Value::Null));
                    }
                    Some(json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 1 } }))
                }
                Some("session/new") => {
                    Some(json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "placed" } }))
                }
                Some("session/prompt") => {
                    prompt = id;
                    Some(json!({
                        "jsonrpc": "2.0", "id": 100, "method": "fs/read_text_file",
                        "params": { "sessionId": "placed", "path": path },
                    }))
                }
                _ => None,
            };
            let Some(reply) = reply else { continue };
            let mut text = serde_json::to_string(&reply).expect("the reply serialises");
            text.push('\n');
            if writer.write_all(text.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                return;
            }
        }
    });
    let (reader, writer) = tokio::io::split(client_end);
    let io = AcpIo {
        reader: Box::new(reader),
        writer: Box::new(writer),
        child: None,
    };
    let options = SessionOptions {
        agent_name: "placed".to_owned(),
        settings: AgentSettings::default(),
        stamp: Stamp::Wall,
        handshake_timeout: Duration::from_secs(10),
    };
    let mut session = open_session(io, spec, "hi".to_owned(), options)
        .await
        .expect("the agent opens a session");
    loop {
        let next = tokio::time::timeout(WINDOW, session.next_event())
            .await
            .expect("the turn ends within the window")
            .expect("the transport stays healthy");
        match next {
            Some(envelope) if matches!(envelope.event, DriverEvent::Done(_)) => break,
            Some(_) => {}
            None => break,
        }
    }
    let initialize = tokio::time::timeout(WINDOW, init_rx)
        .await
        .expect("initialize arrived")
        .expect("forwarded");
    let read = tokio::time::timeout(WINDOW, read_rx)
        .await
        .expect("the client answered")
        .expect("forwarded");
    drop(session);
    agent.abort();
    let _ = agent.await;
    FsSeen { initialize, read }
}

/// A placed ACP session advertises no client filesystem and serves no `fs/*` read from this box,
/// even for a file inside its own `cwd`; an unplaced one still does both (the row's default).
#[tokio::test]
async fn a_placed_acp_session_advertises_and_serves_no_client_filesystem() {
    let tmp = tempfile::tempdir().expect("temp box");
    let file = tmp.path().join("here.txt");
    std::fs::write(&file, "on this box").expect("write");
    let hop = Hop::new();

    let unplaced = fs_agent(spec(tmp.path().to_path_buf()), &file).await;
    let fs = &unplaced.initialize["clientCapabilities"]["fs"];
    assert_eq!(fs["readTextFile"], json!(true), "{fs}");
    assert_eq!(fs["writeTextFile"], json!(true), "{fs}");
    assert!(unplaced.read.get("result").is_some(), "{}", unplaced.read);

    let with = placed(spec(tmp.path().to_path_buf()), &hop, Some(sh("true")), None);
    let seen = fs_agent(with, &file).await;
    let fs = &seen.initialize["clientCapabilities"]["fs"];
    assert_eq!(fs["readTextFile"], json!(false), "{fs}");
    assert_eq!(fs["writeTextFile"], json!(false), "{fs}");
    assert!(seen.read.get("error").is_some(), "{}", seen.read);
    assert!(
        !seen.read.to_string().contains("on this box"),
        "{}",
        seen.read
    );
}

// ---------------------------------------------------------------------------------------------
// P25: the CLI's MCP config lives in the run's mounted directory
// ---------------------------------------------------------------------------------------------

/// Records its argv, prints `system/init`, and answers each stdin line with a turn.
const CLI_SCRIPT: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$HTUI_ARGV_FILE"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"placed-cli","claude_code_version":"9.9.9","model":"m"}'
while IFS= read -r line; do
  printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"ok"}]}}'
  printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","total_cost_usd":0.000002,"modelUsage":{"m":{"inputTokens":1,"outputTokens":2,"cacheReadInputTokens":0,"cacheCreationInputTokens":0}}}'
done
exit 0
"#;

/// A placed CLI session names its config by the path the target sees, under `mcp_dir.there`; the
/// file is `0600` under `mcp_dir.here` while the session runs and gone once it ends. The token is
/// never on the argv.
#[tokio::test]
async fn a_placed_cli_session_names_the_mapped_mcp_config() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = tempfile::tempdir().expect("temp box");
    let here = tmp.path().join("run");
    std::fs::create_dir(&here).expect("mkdir");
    let there = PathBuf::from("/opt/htui/run");
    let argv_file = tmp.path().join("argv");
    let command = tmp.path().join("bin/htui-placed-cli");
    executable(&command, CLI_SCRIPT);
    let recorded = ResolvedLaunch {
        command: command.to_string_lossy().into_owned(),
        args: Vec::new(),
        env: BTreeMap::from([(
            "HTUI_ARGV_FILE".to_owned(),
            argv_file.to_string_lossy().into_owned(),
        )]),
        env_remove: Vec::new(),
    };
    let hop = Hop::new();
    let mut with = placed(
        spec(tmp.path().to_path_buf()),
        &hop,
        Some(recorded),
        Some(MountedDir {
            here: here.clone(),
            there: there.clone(),
        }),
    );
    let server = McpServerSpec::new(
        "htui",
        "/opt/htui/bin/htui",
        vec!["mcp".to_owned()],
        BTreeMap::from([("HTUI_MCP_TOKEN".to_owned(), "placed-token".to_owned())]),
    );
    with.mcp = vec![server];

    let mut session = cli_driver()
        .start(with, "hello".to_owned())
        .await
        .expect("the scripted CLI sends its system/init");
    let _ = session.next_event().await;

    let text = std::fs::read_to_string(&argv_file).expect("the script recorded its argv");
    assert!(!text.contains("placed-token"), "{text}");
    let configs: Vec<&str> = text
        .lines()
        .filter_map(|arg| arg.strip_prefix("--mcp-config="))
        .collect();
    assert_eq!(configs.len(), 1, "{text}");
    let named = Path::new(configs[0]);
    let relative = named
        .strip_prefix(&there)
        .unwrap_or_else(|_| panic!("{named:?} is under {there:?}"));
    let dir = relative
        .parent()
        .and_then(Path::to_str)
        .expect("a directory");
    assert!(dir.starts_with("htui-cli-"), "{relative:?}");
    assert_eq!(relative.file_name(), Some("mcp.json".as_ref()));

    let file = here.join(relative);
    let mode = std::fs::metadata(&file)
        .expect("the config is on this box under `here`")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    session.cancel(Duration::ZERO).await.expect("cancel");
    assert!(!file.exists(), "{file:?}");
    assert!(!here.join(dir).exists(), "the session's directory went too");
}

// ---------------------------------------------------------------------------------------------
// Debug
// ---------------------------------------------------------------------------------------------

/// A spec's `Debug` names the place by its description and prints no value of the place's launch.
#[test]
fn debug_prints_the_place_by_its_description_and_no_value() {
    let hop = Hop::new();
    let launch = ResolvedLaunch {
        command: "/target/agent".to_owned(),
        args: Vec::new(),
        env: BTreeMap::from([("PLACED_KEY".to_owned(), "placed-value-81f2".to_owned())]),
        env_remove: Vec::new(),
    };
    let with = placed(spec(PathBuf::from("/w")), &hop, Some(launch), None);
    let debug = format!("{with:?}");
    assert!(debug.contains(&hop.describe()), "{debug}");
    assert!(!debug.contains("placed-value-81f2"), "{debug}");
}
