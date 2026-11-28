//! The CLI supervisor: the invocation it assembles, and the session it runs over a child
//! (plan T50, blueprint B.2 and F-T50).
//!
//! Two halves, and the split is the point. The first is **pure** — [`argv`] and [`usd`] are a list
//! and a string, and every claim §4.4 makes about the command line is checked here without a
//! process, which is what lets the cases be exhaustive about flag order and about the two
//! combinations the CLI refuses. The second drives a real child, and the child is a `/bin/sh`
//! script this file writes into a temporary directory (`acp_driver.rs`'s technique): the real
//! `claude` binary lives in `tests/cli_live.rs` behind `#[ignore]`, because a supervisor test that
//! needed a subscription login would be a test nobody runs and a CI nobody trusts.
//!
//! Blueprint H-7's fixture rule: no case here touches a seed row. Every row is synthetic and
//! declares its command directly, so a case can say exactly what the kernel was asked to start.
//! The one exception is `the_seeded_cli_row_never_asks_for_bare` (MOD-97 D6(a)), which pins the
//! seed itself and builds its argv without a process.
//! Nothing here is keyed on the row's **name** either (`R-AGT-5`) — the rows are called
//! `scripted-cli` precisely so that a supervisor that had started reading names would fail.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use chrono::Utc;
#[cfg(unix)]
use htui_agent::cli::{ClaudeStreamAdapter, CliDriver};
use htui_agent::cli::{
    ISOLATED_PERMISSION_MODE, ISOLATION_ARGS, argv, refuse_settings_override, refuse_widening, usd,
};
#[cfg(unix)]
use htui_agent::cli::{McpConfigFile, SessionOptions, open_session};
#[cfg(unix)]
use htui_agent::driver::{AgentSession, DriverCaps, PermissionAnswer, PermissionRequestId};
use htui_agent::driver::{
    AgentSessionRef, McpServerSpec, PermissionPolicy, SessionSpec, ToolExposure,
};
#[cfg(unix)]
use htui_agent::error::DriverError;
use htui_agent::event::ToolKind;
#[cfg(unix)]
use htui_agent::event::{
    DriverEvent, PermissionOption, PermissionOptionKind, PermissionRequestEvent, Stamp, StopReason,
    TerminalReason, ToolResultStatus,
};
use htui_agent::launch::{AgentLaunch, AgentSettings, CliSettings};
#[cfg(unix)]
use htui_agent::launch::{ChildIo, SESSION_VAR};
use htui_agent::prompt_bridge::{PROMPT_TOOL, bridge};
#[cfg(unix)]
use htui_agent::prompt_bridge::{PromptAsk, PromptCall, PromptClosed, PromptVerdict};
#[cfg(unix)]
use htui_agent::registry::DriverFactory;
use htui_core::model::mcp::McpTransport;
#[cfg(unix)]
use htui_core::model::{Agent as AgentRow, Billing};
use htui_core::model::{AgentId, StepId, Transport};
#[cfg(unix)]
use serde_json::json;

/// A spec with nothing set: every case turns on exactly the fields it names.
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

/// The `settings.cli` block a row declares (§5.2).
fn cli_settings(permission_mode: &str, extra_args: &[&str]) -> CliSettings {
    CliSettings {
        stream: htui_agent::cli::STREAM.to_owned(),
        permission_mode: permission_mode.to_owned(),
        extra_args: extra_args.iter().map(|arg| (*arg).to_owned()).collect(),
    }
}

// ---------------------------------------------------------------------------------------------
// A session over a scripted agent
// ---------------------------------------------------------------------------------------------

/// How long a signalled process is given to stop being one.
///
/// `acp_driver.rs`'s window and its reasoning: a kill takes single-digit milliseconds on this box,
/// and a bound three orders of magnitude larger turns a regression into a named failure in two
/// seconds rather than a hung suite.
#[cfg(unix)]
const KILL_WINDOW: Duration = Duration::from_secs(2);

/// How long a case waits for an event before calling the supervisor stuck.
///
/// Every script here answers in milliseconds; this exists so a supervisor that stopped forwarding
/// fails with the name of the event it never produced instead of hanging the suite.
#[cfg(unix)]
const EVENT_WINDOW: Duration = Duration::from_secs(10);

/// Fails unless `pid` has been **reaped** within [`KILL_WINDOW`]: no `/proc/{pid}` at all, which a
/// zombie still has.
///
/// The strong form, and every case here is entitled to it: the cancel path awaits
/// `ChildGuard::kill_and_reap` before it acknowledges, and the handle joins the task before
/// `cancel` returns. `acp_driver.rs` carries the same helper for the same reason it is copied
/// rather than shared — a case's own assertion in its own file is what lets one change without
/// the others being re-read.
#[cfg(unix)]
async fn assert_reaped(pid: u32, what: &str) {
    #[cfg(target_os = "linux")]
    {
        let deadline = std::time::Instant::now() + KILL_WINDOW;
        while Path::new(&format!("/proc/{pid}")).exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "{what}: pid {pid} was not reaped"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pid, what);
    }
}

/// Fails unless `pid` is gone **or** reaped-pending within [`KILL_WINDOW`].
///
/// The weaker form, for the one exit that runs no code of ours: an aborted task's `ChildGuard`
/// `Drop` can only *signal*, so a zombie is the honest expectation there.
#[cfg(unix)]
async fn assert_not_running(pid: u32, what: &str) {
    #[cfg(target_os = "linux")]
    {
        let deadline = std::time::Instant::now() + KILL_WINDOW;
        loop {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return;
            };
            // `pid (comm) state …`, and `comm` may hold spaces and parens: the state is the first
            // field after the **last** `)`.
            let after = stat.rsplit_once(')').map(|(_, rest)| rest).unwrap_or("");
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

/// Writes `contents` as an executable file, creating its directory, without opening the
/// `ETXTBSY` window (`crate::write_executable`).
#[cfg(unix)]
fn executable(path: &Path, contents: &str) {
    crate::write_executable::write_executable(path, contents);
}

/// A synthetic `cli` row naming `command` directly.
///
/// Directly, and not through a `${tool}` placeholder: this file is about the supervisor, and a
/// discovery document would put `tools::resolve` between the case and the thing it is asserting.
/// The name is **not** an agent's brand on purpose (`R-AGT-5`): everything that selects this
/// transport comes out of `transport` and `settings.cli.stream`, and a supervisor that had started
/// reading `agent.name` would still pass if the row were called what the dialect is called.
#[cfg(unix)]
fn scripted_row(command: &Path, env: serde_json::Map<String, serde_json::Value>) -> AgentRow {
    let now = Utc::now();
    AgentRow {
        id: AgentId::new(),
        name: "scripted-cli".to_owned(),
        transport: Transport::Cli,
        launch: json!({
            "command": command.to_string_lossy(),
            "args": [],
            "env": env,
            "discovery": { "handshake": false, "tools": {} },
        }),
        models: vec!["row-model".to_owned()],
        default_model: None,
        billing: Billing::Subscription,
        enabled: true,
        settings: json!({
            "cli": {
                "stream": htui_agent::cli::STREAM,
                "permission_mode": "acceptEdits",
                "extra_args": [],
            },
            "usage": { "scope": "model_usage" },
        }),
        created_at: now,
        updated_at: now,
    }
}

/// A session over `row`, through the factory — so the registry's own `cli/<stream>` derivation and
/// the capability profile it computes are part of every case rather than bypassed by them.
#[cfg(unix)]
async fn start(row: &AgentRow, cwd: &Path) -> Box<dyn AgentSession> {
    start_with(row, spec(cwd.to_path_buf())).await
}

/// [`start`] with a spec the case built (MOD-11 D18: one carrying a prompt port).
#[cfg(unix)]
async fn start_with(row: &AgentRow, spec: SessionSpec) -> Box<dyn AgentSession> {
    driver(row)
        .start(spec, "hello".to_owned())
        .await
        .expect("the scripted agent sends its `system/init`")
}

/// The driver for `row`, through the factory, with §4.3's capability triple checked: what
/// [`start_with`] starts from, and what a case that expects `start` to **fail** calls directly.
#[cfg(unix)]
fn driver(row: &AgentRow) -> Box<dyn htui_agent::driver::AgentDriver> {
    let mut factory = DriverFactory::new();
    factory.register(
        htui_agent::cli::ADAPTER_ID,
        Box::new(ClaudeStreamAdapter) as Box<dyn htui_agent::registry::TransportBuilder>,
    );
    let driver = factory
        .driver_for(row, None)
        .expect("the `cli/claude_stream_json` adapter builds this row");
    assert!(
        !driver.caps().permission_requests && !driver.caps().edit_proposals && !driver.caps().plans,
        "§4.3's triple is what the chat tab draws its banner from: {:?}",
        driver.caps()
    );
    driver
}

/// The next event, or a named failure rather than a hung suite.
#[cfg(unix)]
async fn next(session: &mut Box<dyn AgentSession>, what: &str) -> DriverEvent {
    match tokio::time::timeout(EVENT_WINDOW, session.next_event()).await {
        Ok(Ok(Some(envelope))) => envelope.event,
        Ok(Ok(None)) => panic!("the session ended while waiting for {what}"),
        Ok(Err(err)) => panic!("waiting for {what}: {err}"),
        Err(_) => panic!("nothing arrived within the window while waiting for {what}"),
    }
}

/// Every remaining event until the session ends.
#[cfg(unix)]
async fn drain(session: &mut Box<dyn AgentSession>) -> Vec<DriverEvent> {
    let mut events = Vec::new();
    loop {
        match tokio::time::timeout(EVENT_WINDOW, session.next_event()).await {
            Ok(Ok(Some(envelope))) => events.push(envelope.event),
            Ok(Ok(None)) => return events,
            Ok(Err(err)) => panic!("draining the session: {err}"),
            Err(_) => panic!("the session never ended; drained {events:?}"),
        }
    }
}

/// The banner's body, or a failure naming what arrived instead.
#[cfg(unix)]
fn banner_body(event: &DriverEvent) -> &serde_json::Value {
    match event {
        DriverEvent::Other(other) if other.update == "session_started" => &other.body,
        other => panic!("the session banner is the step's first row, got {other:?}"),
    }
}

/// The `system/init` line, with the keys the recorded transcripts carry — `claude_code_version`
/// and no `version`, which is the sort of thing only a fixture can settle.
#[cfg(unix)]
const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"the-cli-picked-this","claude_code_version":"9.9.9","model":"scripted-model"}"#;

/// A terminal `result`, successful, with a cost and one model's tokens.
#[cfg(unix)]
const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","total_cost_usd":0.000002,"modelUsage":{"m":{"inputTokens":1,"outputTokens":2,"cacheReadInputTokens":0,"cacheCreationInputTokens":0}}}"#;

/// One assistant message carrying the word `ok`.
#[cfg(unix)]
const REPLY: &str =
    r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"ok"}]}}"#;

/// The tool-use id of the recorded probe's gated call (blueprint §2.7).
#[cfg(unix)]
const TOOL_USE_ID: &str = "toolu_01HuMymhasmoPmGaLNFxJ4GV";

/// The assistant line announcing that call, as the CLI streams it before it asks.
#[cfg(unix)]
const TOOL_USE: &str = r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_01HuMymhasmoPmGaLNFxJ4GV","name":"mcp__htui__hello","input":{}}]}}"#;

/// [`RESULT`] carrying the probe's `permission_denials[]` entry for that call (blueprint §2.7):
/// what the CLI repeats at the end of a turn whose prompt was answered `deny`.
#[cfg(unix)]
const DENIED_RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","total_cost_usd":0.000002,"modelUsage":{"m":{"inputTokens":1,"outputTokens":2,"cacheReadInputTokens":0,"cacheCreationInputTokens":0}},"permission_denials":[{"tool_name":"mcp__htui__hello","tool_use_id":"toolu_01HuMymhasmoPmGaLNFxJ4GV","tool_input":{}}]}"#;

/// What every script records about itself before it says a word: its argv, and its own pid.
///
/// The pid is the group leader's, and it is the one identifier a kill can be checked against that
/// nothing else can accidentally answer to — a `pgrep` pattern matches any command line that
/// merely contains the text, including the shell that ran the check (`launch.rs`'s `pid()` doc).
#[cfg(unix)]
const RECORD: &str = concat!(
    "printf '%s\n' \"$@\" > \"$HTUI_ARGV_FILE\"\n",
    "echo $$ > \"$HTUI_PID_FILE\"\n",
);

/// A template with its placeholders filled in.
///
/// The envelopes and the self-recording preamble live in one place so a case reads as a *script* —
/// what the agent does, in order — rather than as three hundred columns of JSON with a `while` loop
/// hidden in the middle.
#[cfg(unix)]
fn script(template: &str) -> String {
    template
        .replace("<RECORD>", RECORD)
        .replace("<COPY_CONFIG>", COPY_CONFIG)
        .replace("<INIT>", INIT)
        .replace("<RESULT>", RESULT)
        .replace("<REPLY>", REPLY)
        .replace("<TOOL_USE>", TOOL_USE)
        .replace("<DENIED_RESULT>", DENIED_RESULT)
        .replace("<LATE_TOOL_USE>", LATE_TOOL_USE)
        .replace("<FLOOD>", &FLOOD.to_string())
}

/// Answers every stdin line with a whole turn, and exits when stdin closes.
///
/// It records its own argv first, so one case can assert what the kernel was asked to start
/// without a second fixture. The hook envelope precedes `system/init` because that is what the
/// real CLI does without `--bare` (plan F-9), and the supervisor's pre-`init` buffer is what has to
/// put it *behind* the banner.
#[cfg(unix)]
const TURN_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n' '{"type":"system","subtype":"hook_started","hook_name":"SessionStart"}'
printf '%s\n' '<INIT>'
while IFS= read -r line; do
  printf '%s\n' '<REPLY>'
  printf '%s\n' '<RESULT>'
done
exit 0
"#;

/// Announces a tool call and then **dies mid-turn**, which is the milestone-3 defect class.
#[cfg(unix)]
const EOF_MID_TURN_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n' '<INIT>'
IFS= read -r line
printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"call-1","name":"Bash","input":{"command":"ls"}}]}}'
exit 0
"#;

/// Finishes its turn and *then* exits: the stream ends with nothing open (plan F-1).
#[cfg(unix)]
const EOF_BETWEEN_TURNS_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n' '<INIT>'
IFS= read -r line
printf '%s\n' '<REPLY>'
printf '%s\n' '<RESULT>'
exit 0
"#;

/// Runs forever until it is interrupted, and answers the interrupt with a **late** terminal
/// `result` — the shape plan F-2 measured, minus the error dress, so a drained `done` is
/// distinguishable from a synthesized one by its stop reason alone.
#[cfg(unix)]
const SLOW_CANCEL_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
on_int() {
  sleep 0.2
  printf '%s\n' '<RESULT>'
  exit 0
}
trap on_int INT
printf '%s\n' '<INIT>'
IFS= read -r line
printf '%s\n' '<REPLY>'
while true; do sleep 0.1; done
"#;

/// Writes a line that is not JSON and a line that ends CRLF, and then finishes its turn
/// normally: neither may end the stream (blueprint H-23).
#[cfg(unix)]
const NOISY_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n' '<INIT>'
IFS= read -r line
printf '%s\n' 'npm warn: this is not an envelope'
printf '%s\r\n' '<REPLY>'
printf '%s\n' '<RESULT>'
exit 0
"#;

/// MOD-11 D18: announces [`TOOL_USE`] and then waits — as the CLI waits on its
/// `--permission-prompt-tool` — until the case creates `$HTUI_GO_FILE`; then ends the turn with
/// [`DENIED_RESULT`] and exits.
#[cfg(unix)]
const PROMPT_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n' '<INIT>'
IFS= read -r line
printf '%s\n' '<TOOL_USE>'
while [ ! -f "$HTUI_GO_FILE" ]; do sleep 0.05; done
printf '%s\n' '<DENIED_RESULT>'
exit 0
"#;

/// [`PROMPT_SCRIPT`] answering the interrupt with [`DENIED_RESULT`] — F-2's real `result`, carrying
/// the `permission_denials[]` entry for the call the cancel denied.
#[cfg(unix)]
const PROMPT_CANCEL_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
on_int() {
  printf '%s\n' '<DENIED_RESULT>'
  exit 0
}
trap on_int INT
printf '%s\n' '<INIT>'
IFS= read -r line
printf '%s\n' '<TOOL_USE>'
while true; do sleep 0.05; done
"#;

/// How many assistant lines [`FLOOD_PROMPT_SCRIPT`] streams while its prompt is parked: well past
/// [`htui_agent::cli::EVENTS_CAPACITY`], so the session task blocks on a full event channel.
#[cfg(unix)]
const FLOOD: usize = 1000;

/// [`PROMPT_SCRIPT`], except that once `$HTUI_GO_FILE` exists it streams [`FLOOD`] replies — as a
/// CLI keeps streaming parallel work while one gated call waits — and only ends its turn once
/// `$HTUI_GO_FILE.end` exists too.
#[cfg(unix)]
const FLOOD_PROMPT_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n' '<INIT>'
IFS= read -r line
printf '%s\n' '<TOOL_USE>'
while [ ! -f "$HTUI_GO_FILE" ]; do sleep 0.05; done
i=0
while [ "$i" -lt <FLOOD> ]; do printf '%s\n' '<REPLY>'; i=$((i+1)); done
while [ ! -f "$HTUI_GO_FILE.end" ]; do sleep 0.05; done
printf '%s\n' '<RESULT>'
exit 0
"#;

/// The assistant line announcing a gated `Write`, for [`LATE_CALL_PROMPT_SCRIPT`].
#[cfg(unix)]
const LATE_TOOL_USE: &str = r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"tool_use","id":"toolu_late","name":"Write","input":{"file_path":"/tmp/late.txt","content":"x"}}]}}"#;

/// Streams [`FLOOD`] replies and *then* the `tool_use` line of [`LATE_TOOL_USE`], touches
/// `$HTUI_GO_FILE.sent`, and waits for `$HTUI_GO_FILE` before ending its turn: a session task that
/// has fallen behind stdout when the CLI asks about the call.
#[cfg(unix)]
const LATE_CALL_PROMPT_SCRIPT: &str = r#"#!/bin/sh
<RECORD>
printf '%s\n' '<INIT>'
IFS= read -r line
i=0
while [ "$i" -lt <FLOOD> ]; do printf '%s\n' '<REPLY>'; i=$((i+1)); done
printf '%s\n' '<LATE_TOOL_USE>'
: > "$HTUI_GO_FILE.sent"
while [ ! -f "$HTUI_GO_FILE" ]; do sleep 0.05; done
printf '%s\n' '<RESULT>'
exit 0
"#;

/// A row over a script written into `dir`, plus the two files it records about itself.
#[cfg(unix)]
struct Scripted {
    row: AgentRow,
    /// Where the script writes its own argv, one argument per line.
    argv: PathBuf,
    /// Where the script writes its own pid.
    pid: PathBuf,
}

#[cfg(unix)]
fn scripted(dir: &Path, body: &str) -> Scripted {
    let command = dir.join("bin/scripted-agent");
    let argv = dir.join("argv");
    let pid = dir.join("pid");
    executable(&command, &script(body));
    let env = serde_json::Map::from_iter([
        ("HTUI_ARGV_FILE".to_owned(), json!(argv.to_string_lossy())),
        ("HTUI_PID_FILE".to_owned(), json!(pid.to_string_lossy())),
        (
            "HTUI_GO_FILE".to_owned(),
            json!(dir.join("go").to_string_lossy()),
        ),
    ]);
    Scripted {
        row: scripted_row(&command, env),
        argv,
        pid,
    }
}

/// The pid the script recorded for itself, once it has got that far.
#[cfg(unix)]
fn recorded_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .expect("the script recorded its pid")
        .trim()
        .parse()
        .expect("a pid is a number")
}

// ---------------------------------------------------------------------------------------------
// MOD-11 D8: `htui`'s MCP server on the command line
// ---------------------------------------------------------------------------------------------

/// The server `htui` registers for a session: the binary, `mcp`, the address and the token.
/// MOD-79: a stand-in for the path [`McpConfigFile`] writes, for the pure `argv` cases.
const CONFIG_PATH: &str = "/run/htui-cli-1-abcd/mcp.json";

fn htui_server() -> McpServerSpec {
    McpServerSpec::new(
        "htui",
        "/abs/htui",
        vec!["mcp".to_owned()],
        BTreeMap::from([
            ("HTUI_MCP_TOKEN".to_owned(), "token-value".to_owned()),
            (
                "HTUI_MCP_ADDR".to_owned(),
                "/run/htui-mcp-1-abcd/s".to_owned(),
            ),
        ]),
    )
}

/// A spec that sets every field `argv` reads: model, directories, budget and a narrowing.
fn full_spec() -> SessionSpec {
    let mut spec = spec(PathBuf::from("/scratch"));
    spec.model = Some("sonnet".to_owned());
    spec.extra_dirs = vec![PathBuf::from("/a")];
    spec.budget_micros = Some(300);
    spec.tools = exposure(&["Read", "Grep"], &["mcp__x__y"], &[]);
    spec
}

/// The `--mcp-config=` arguments of `args`.
fn mcp_configs(args: &[String]) -> Vec<&String> {
    args.iter()
        .filter(|arg| arg.starts_with("--mcp-config"))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// MOD-55 review M1: a session with no tool at all
// ---------------------------------------------------------------------------------------------

/// A `no_tools` exposure, every kind denied besides: what a help turn hands the driver.
fn tool_less() -> ToolExposure {
    ToolExposure {
        deny_kinds: ToolKind::ALL.to_vec(),
        no_tools: true,
        ..ToolExposure::default()
    }
}

// ---------------------------------------------------------------------------------------------
// MOD-79: the MCP config travels as a file
// ---------------------------------------------------------------------------------------------

/// MOD-79: copies the file `--mcp-config=` names to `$HTUI_GO_FILE.config`, proving the CLI can
/// read it while it runs.
#[cfg(unix)]
const COPY_CONFIG: &str = concat!(
    "for arg in \"$@\"; do\n",
    "  case \"$arg\" in\n",
    "    --mcp-config=*) cat \"${arg#--mcp-config=}\" > \"$HTUI_GO_FILE.config\" ;;\n",
    "  esac\n",
    "done\n",
);

/// An exposure naming `allow`, `deny` and `deny_kinds`, `command_run` off.
fn exposure(allow: &[&str], deny: &[&str], deny_kinds: &[ToolKind]) -> ToolExposure {
    ToolExposure {
        allow: tool_names(allow),
        deny: tool_names(deny),
        command_run: false,
        deny_kinds: deny_kinds.to_vec(),
        no_tools: false,
    }
}

/// Options for a session whose agent never says `system/init`.
#[cfg(unix)]
fn short_init_options() -> SessionOptions {
    SessionOptions {
        agent_name: "scripted-cli".to_owned(),
        models: Vec::new(),
        settings: AgentSettings::default(),
        stamp: Stamp::Wall,
        // Short enough that this is a test rather than a coffee break: the production minute is
        // what `SessionOptions` carries the window as a *field* for.
        init_timeout: Duration::from_millis(300),
        box_version: None,
        session_id: "minted-id".to_owned(),
    }
}

// ---------------------------------------------------------------------------------------------
// MOD-26 D11: a persona's narrowing on the command line
// ---------------------------------------------------------------------------------------------

fn tool_names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

mod command_line;
mod isolation;
mod launch;
mod mcp;
mod mcp_config;
mod no_tools;
mod prompt;
mod session;
