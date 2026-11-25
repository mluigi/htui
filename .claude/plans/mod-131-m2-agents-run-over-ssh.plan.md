# Plan: MOD-131 M2 — Agents run over ssh

**Source PRD**: `.claude/prds/mod-131-driven-ssh-targets.prd.md`
**Selected Milestone**: 2 — Agents run over ssh
**Complexity**: Large
**Status**: planned (2026-11-25), against `8cd8423d` (M1 merged: `4ce8a16f..82ac53eb`).
**Routing**: PRD path (C2, C3, C4), ultracode for implement, run by `/handoff-run MOD-131` in the `hr/MOD-131`
sandbox, which has **no `ssh`, `sshd` or `docker`**. Sandbox tests go through M1's fake ssh CLI
(`htui_agent::ssh::testkit::FakeSsh`) and a fake helper script (P33). The live set (`ssh_live`, T6) runs in the
sandbox against OpenSSH extracted from Ubuntu debs (recipe in T6; `/tmp/sshdeb` is gone after the sandbox restart and
is fetched again), and is owed again on the host against the system OpenSSH.

**Numbering.** M2's decisions are **P20–P34**. P1–P14 are M1's (`.claude/plans/mod-131-m1-ssh-channel-and-remote-box.plan.md`);
MOD-44's are always written `MOD-44 Pn`.

## Open questions

One, **not blocking**: the plan takes the default below and the lane proceeds.

- **OQ-1 — a CLI session's MCP config file on the remote (P25).** The CLI transport names its `--mcp-config` file by
  path, and that file holds the relay token and, for a bound project MCP server (MOD-127), that server's env values.
  For docker the file stays on this box in a mounted directory (MOD-44 Q-1, accepted). An ssh target mounts nothing,
  so ANA-42 §7.3 (accepted) has it "written on the target through the same channel (0600, removed at session end)".
  That contradicts the PRD's success metric "a run secret is not in … any remote file" for exactly one case: a bound
  MCP server's env value in a CLI session. **Default taken:** the file's bytes ride the stdin preamble and the
  helper writes them `0600` in the run's `0700` directory for the agent process's life only (P25); the run's own
  secrets (`spec.env`) never enter any file. The maintainer may instead ask for (b) refusing CLI sessions whose
  MCP config carries a bound server's env on an ssh target, or (c) a pipe at `/dev/fd/N` (no file, but depends on
  every CLI vendor reading a pipe path once).

Settled here without a question: agent forwarding stays off and its per-target opt-in is **deferred** (P32); each
agent session gets its own ssh connection rather than the run's master (P22, a refinement of the PRD default).

## Summary

1. **A stdin preamble through the placement seam.** `Wrapped` gains `preamble: Option<StdinPreamble>`; the new
   `placement::spawn_wrapped` writes it to the client's stdin before any adapter frame. It carries the launch's
   environment, the names to unset, files to stage and the relay link, never argv, never a file on this box (P20,
   P21).
2. **`SshLauncher`, the ssh `LaunchDecorator`.** Each agent process is `ssh -T … -R <proc sock>:<relay> -- <host>
   sh -c <SSH_SESSION_WRAPPER> htui-session <tok> <pid dir> <cwd> <helper> target-session -- <agent argv>`, on a
   connection of its own; `command_run` is the same wrapper without the helper, `-n`, no forward. Its group is
   recorded under the run's `.htui` directory and signalled or killed by a second exec through the master (P22, P23,
   P27).
3. **`htui target-session`, the uploaded helper's verb.** It reads the preamble from fd 0 without over-reading,
   stages the files, points the session's relay address at its process's forwarded socket, starts the agent with the
   preamble's environment (signals pass through), and cleans up when the agent ends (P26).
4. **`SshHost` gives a run's sessions their place** (`RunHost::session`), opens and releases a run's remote
   directory with its process groups, sweeps stale runs it finds on the remote, and refuses an unreachable target at
   prepare with "unreachable from `<box>`" (P24, P28).
5. **Production.** A `KindTargets` dispatcher carries docker and ssh targets side by side in a worker; `ssh` joins
   `RUNNABLE_KINDS` on Linux (P29, P30). `ssh_docker` stays planned (M3).

## Shared decisions

Every brief carries this section.

### From the PRD and its neighbours

| D | What M2 does with it |
|---|---|
| D1 | Any box drives an ssh target. `run_start_refusal` already skips machine-not-here for `Ssh`/`SshDocker` (`crates/htui-core/src/model/target.rs:302`). Reachability is checked by the driving box at prepare: `SshHost::open` turns a `ChannelError::Unreachable` into `target_unreachable_from(<this box's hostname>, why)` (P28). |
| D3 | Linux only: `ssh` joins `RUNNABLE_KINDS` on Linux builds alone (P30); M1's probe already refuses another OS or arch. |
| D4 | Forwarding is required; M1's probe refuses an sshd that will not forward. A forward refused at launch is `ssh_forwarding_refused` from M1's classifier. |
| PRD defaults | `BatchMode=yes`, `ExitOnForwardFailure=yes` (M1's `exec_argv`). Per-session socket paths unique, length-checked, removed at session end, swept (P23). A dropped link is a failed turn through the existing resume path; the orphan group is killed at the run's next open, which the engine makes before every session (P27). The run root goes at run end, cancel or sweep (P28). Agent forwarding: P32. "One master carries the sessions": refined by P22. |
| ANA-42 §7.3, §7.4 | Token and secrets by stdin preamble, `RELAY_VERSION` and the relay protocol unchanged; `McpServerSpec.command` is the uploaded helper's absolute path. The CLI config file: P25, OQ-1. |
| MOD-44 | Mirror `docker::launch` (`DockerLauncher`, `DockerRemote`, `SESSION_WRAPPER`) and `DockerHost::{with_sessions, session}`. Share, never copy: `wrapper_tail!` (`crates/htui-agent/src/docker.rs:36`), `KILL_SCRIPT`/`KILL_TIMEOUT` (`target_channel/remote.rs:54`), `RelaySource` (`docker/container.rs:54`), `TargetSession`/`SessionPlace`/`MountedDir`/`RelayView` (`placement.rs`). The engine's place, `PlacedShell`, `ChannelIsolator`, `TreeSnapshots` and ACP's fs-off rule apply to ssh unchanged. |
| MOD-117 | `components_not_on_target` at prepare still refuses a driven run with components. |
| R-AGT-5 | Adapters and agent rows unchanged. No agent name anywhere; no `zeta` literal (htui-agent's extensibility test). |
| R-SEC-2 | `HTUI_OWN_ENV` names are never in a preamble (filtered as docker filters `-e` names, `docker/launch.rs:90-97`); the ssh client already runs without them (`ssh/cli.rs:207`, `SshCli::command`). |

### Decisions this plan takes

- **P20 — the stdin preamble** (`crates/htui-agent/src/placement.rs`).
  ```rust
  pub const PREAMBLE_VERSION: u32 = 1;
  pub const PREAMBLE_MAX: usize = 4 << 20;              // 4 MiB of JSON
  #[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
  pub struct StdinPreamble {
      pub env: BTreeMap<String, String>,   // set for the process
      pub unset: Vec<String>,              // MOD-97's billing strip, unset before `env`
      pub files: Vec<StagedFile>,          // written 0600 before the process starts, removed after
      pub link: Option<RelayLink>,         // `address` made a symlink to `socket`
  }
  pub struct StagedFile { pub here: PathBuf /* skipped by serde */, pub there: String, pub text: String }
  pub struct RelayLink { pub address: String, pub socket: String }
  impl StdinPreamble {
      /// `htui-preamble <PREAMBLE_VERSION> <len>\n` then `len` bytes of JSON. Reads each `here` file
      /// into `text` first (blocking: callers run it on the blocking pool).
      pub fn encode(&self) -> std::io::Result<Zeroizing<Vec<u8>>>;
      /// Reads one preamble from `input` **without reading past it**: the header byte by byte
      /// (at most 64 bytes), then exactly `len` bytes. Refuses another version, a `len` over
      /// PREAMBLE_MAX, a malformed header or JSON, with a sentence.
      pub fn read_from(input: &mut impl std::io::Read) -> Result<Self, String>;
  }
  ```
  - `Debug` prints names and paths only, never a value or `text` (as `ResolvedLaunch`'s redacts).
  - `zeroize` is already a dependency (`crates/htui-agent/Cargo.toml`, MOD-22).
  - No value of `env` is ever an argument, on either box.
- **P21 — the seam.**
  - `Wrapped` (`placement.rs:46`) gains `pub preamble: Option<StdinPreamble>`. Its three constructions:
    `DockerLauncher::wrap` (`docker/launch.rs:133`) and the testkit `Hop::wrap` (`placement.rs:327`) answer `None`;
    `Nowhere::wrap` (`placement.rs:409`) refuses as today.
  - `pub async fn spawn_wrapped(wrapped: Wrapped) -> Result<Spawned>` (placement): `launch::spawn(&local,
    &local_cwd)`, then, when `preamble` is `Some`, its `encode` on the blocking pool and
    `Spawned::write_stdin(bytes)`, then `with_remote(remote)`. `spawn_session` (`placement.rs:154`) calls it.
  - `Spawned::write_stdin(&mut self, bytes: &[u8]) -> Result<()>` (`pub(crate)`, `launch.rs` beside `take_stdin`)
    writes through `Compat::get_mut()` with tokio's `AsyncWriteExt::write_all` and flushes. A `BrokenPipe` is not an
    error here: the client already ended, and its exit and stderr say why to the adapter as for any spawn.
  - `PlacedShell` (`crates/htui-orch/src/verify.rs:758`) is unchanged: a decorator never answers a preamble without
    `stdin` (P22).
  - `LaunchDecorator` gains `fn relay_missing(&self) -> String { relay_not_mounted(&self.describe()) }`; the engine's
    one call (`crates/htui-orch/src/engine.rs:11756`) becomes `there.decorator.relay_missing()`, so docker's sentence
    is byte-identical and ssh says its own (P34).
- **P22 — `SshLauncher`** (`crates/htui-agent/src/ssh/launch.rs`, new; `pub mod launch;` in `ssh.rs`).
  ```rust
  pub struct SshLauncher { cli: SshCli, dest: SshDest, run: RunId, dir: String /* abs <run dir>/.htui */,
      helper: String /* abs */, relay: Option<PathBuf> /* this box's listener */, address: Option<String>,
      mcp_dir: Option<MountedDir>, local_dir: PathBuf, orphans: Arc<Orphans> }
  ```
  - `describe()` is `"<dest> over ssh"` (the channel's, `ssh/channel.rs:251`); `classify` is
    `classify_exec(code, stderr, &dest).map(|e| e.to_string())` (`ssh/cli.rs:378`); `relay_missing` is
    `ssh_relay_not_open(&dest)`.
  - `wrap(launch, cwd, stdin)` mints a **process token**: the first 12 hex digits of a v4 UUID. `cwd` must be
    absolute and UTF-8 (the engine hands the target path), else `DriverError::Spawn`.
  - **With `stdin` (an agent session):** the command string (each word `shell::quote`d) is
    `sh -c <SSH_SESSION_WRAPPER> htui-session <tok> <dir> <cwd> <helper> target-session -- <launch.command>
    <launch.args…>`. With `relay` set, one forward `<dir>/<tok>.sock : <relay>`. The preamble: `env` =
    `launch.env` minus `HTUI_OWN_ENV` names, each name refused with `ssh_env_name_refused` when empty or holding `=`
    or NUL; `unset` = `launch.env_remove`; `files` = P25's; `link` = `{address, socket: <dir>/<tok>.sock}` when both
    are set.
  - **Without `stdin` (`command_run`, `is_dir`):** `sh -c <SSH_SESSION_WRAPPER> htui-session <tok> <dir> <cwd>
    <launch.command> <launch.args…>`, no forward, no preamble, and `-n`. A non-empty `launch.env` is refused
    (`ssh_env_needs_stdin`); `PlacedShell` passes none (`verify.rs` `execute`).
  - **The argv** is `SshCli::session_argv(&dest, &forwards, &command, stdin)` (new, `ssh/cli.rs`): `BASE_OPTIONS`
    (`cli.rs:21`), then **`-o ControlMaster=no -o ControlPath=none`** for a session (stdin) or M1's
    `control_options()` for a command, then `-n` when `!stdin`, then M1's port, user, forward options, `--`, host
    and command. A session's forward thus lives and dies with its own connection: a forward a mux client asks for
    can outlive it on the master (claim to verify live, T6), and a dead master would fail every session at once (PRD
    risk). The kill, signal, git and `command_run` execs keep the master.
  - `local` is `ResolvedLaunch { command: <ssh program, UTF-8>, args, env: {}, env_remove: [] }`; `local_cwd` is
    `local_dir`; `remote` is an `SshRemote` (P27).
  - `SSH_SESSION_WRAPPER` (`ssh/launch.rs`): `t=$1; d=$2; w=$3; shift 3; p=$d/htui-exec-$t.pid`, the same make-dir
    and enter-dir lines as `SSH_EXEC_WRAPPER` (`ssh/channel.rs:57`), then `wrapper_tail!` with **the same two
    literals** `SSH_EXEC_WRAPPER` passes. Move those two literals into `ssh_pid_line!()` / `ssh_exit_line!()`
    macros in `ssh/channel.rs` beside `ssh_pid_dir!` (`:28`) so both wrappers expand them; `SSH_EXEC_WRAPPER`'s
    text stays byte-identical (pin it with a test of its old text). Every M1 classification of the wrapper's lines
    holds for sessions.
- **P23 — the run's directory on the remote.** Everything a run's sessions make lives in
  `<home>/htui-runs/<run>/.htui` (mode `0700`, made by `open`):
  `htui-exec-<tok>.pid` (and `.killed` marks), `<tok>.sock` (each process's forward, sshd makes it `0600`),
  `<sid>.addr` (each session's relay address, a symlink), `cfg/` (staged CLI configs, P25).
  - `release`'s `rm -rf htui-runs/<run>` removes all of it with the clone.
  - **Length check** (PRD default): at the first `open` of a run, `len("<home>/htui-runs/<run>/.htui/") + 17`
    (12 hex digits and `.sock`) must be at most `SOCKET_PATH_MAX` (107, `ssh/cli.rs:36`, made `pub(crate)`), so
    homes up to 36 bytes work. Otherwise `open` refuses with `ssh_run_path_too_long(dest, home, max)`, before
    anything is made; ssh itself would refuse the `-R` at parse time (spike).
  - Paths are never reused: a process socket is per token, an address per session. A stale socket left by a dead
    connection never blocks a bind (`StreamLocalBindUnlink` is never relied on).
- **P24 — the relay per session.**
  - `SshHost::session(run) -> Option<TargetSession>` (`None` without `with_sessions`, or for a run it has not
    opened). The engine reads it once per session (`drive_once`, `engine.rs:11603`, after `open_for_session`), so
    each call mints a session id `<sid>` (12 hex) and answers:
    - `decorator`: an `SshLauncher` with `address = <dir>/<sid>.addr`;
    - `relay`: `RelayView { binary: <abs helper>, address: <dir>/<sid>.addr }` when the `RelaySource` answers
      `Ok(Some(path))` (that path is the launcher's `relay`), else `None` with a warning, as
      `DockerHost::session` (`docker/container.rs:276`);
    - `mcp_dir`: `MountedDir { here: <run_dirs>/ssh-<run>, there: <dir>/cfg }`.
  - `drive_once` already rewrites htui's own server to `(binary, address)` and keeps the token in its env
    (`engine.rs:11752-11760`; `McpHost::relayed`, `crates/htui-mcp/src/host.rs:526`). ACP carries that env in
    `session/new` over stdin; CLI in its config file (P25).
  - Before the agent starts, the helper makes `<sid>.addr` a symlink to its process's `<tok>.sock` (P26). A
    reconnecting relay, or a CLI session's next turn (a new process, a new forward), follows the link to the live
    forward.
- **P25 — a CLI session's config file (OQ-1).** The CLI adapter is unchanged: with `place.mcp_dir` set it writes
  the file under `here` and names it under `there` (`cli/mod.rs:705-718`). `SshLauncher::wrap` stages every
  argument that is `<there>/…`, or ends in `=<there>/…`, as `StagedFile { here: <here>/<rest>, there: <arg path>,
  text }` (read by `encode`). More than 1 MiB staged, or a path with `..`, is refused (`ssh_staged_file_refused`).
  The helper writes each one `0600` (directories `0700`) and removes it, and directories it made, when the agent
  ends. Nothing else ever lands in a file.
- **P26 — the helper verb, `htui target-session -- <argv…>`** (`crates/htui/src/target_session_cmd.rs`, new).
  - `cli::Command::TargetSession { argv: Vec<String> }`, `#[command(hide = true, name = "target-session")]`,
    `trailing_var_arg`, required. `lib.rs` dispatches it beside `ChildProbe` (`lib.rs:124`): before any subscriber,
    keyring, store or cache. `main.rs`: `sentry_options` (`:65-71`) and `teardown_grace` (`:37-43`, zero grace)
    treat it as they treat `Mcp`; `exit_code` maps `TargetSessionExit(u8)` to its code and `body` prints nothing for
    it (the agent's own stderr already said why).
  - Steps:
    1. fd 0 duplicated (`std::io::stdin().as_fd().try_clone_to_owned()` → `File`: no buffering, no `unsafe`); the
       preamble read with `StdinPreamble::read_from` on the blocking pool; a refusal exits 125 with
       `htui-exec: <sentence>` on stderr;
    2. the staged files written;
    3. the link: a symlink at `<address>.<pid>.tmp` renamed over `address`;
    4. `SIGINT`/`SIGTERM` handlers installed and held (never `SIG_IGN`, which a child inherits), as
       `editor.rs:564` `Interrupts` holds them, so a group signal reaches the agent and the helper outlives it;
    5. the agent spawned with stdio inherited, the environment = this process's (the remote login's) minus `unset`
       minus `HTUI_OWN_ENV`, plus `env`; `NotFound` exits 127 with `htui-exec: <prog>: not found`, any other spawn
       error 126;
    6. on its exit: the staged files and their directories removed, `<tok>.sock` removed, the link removed when it
       still points at it; exit with the agent's code, or 128 + signal.
  - Nothing is written to stdout, ever: stdout is the agent's protocol.
- **P27 — stops and orphans** (`ssh/launch.rs`).
  - `SshRemote { cli, dest, run, token, dir, socket: Option<String>, orphans }` implements `RemoteStop`, each exec
    through the master with `exec_argv(dest, &[], cmd)` under `KILL_TIMEOUT`, as `SshChannel::kill`
    (`ssh/channel.rs:198`):
    - `signal(sig)`: `sh -c <SSH_SIGNAL_SCRIPT> htui-signal <tok> <INT|TERM> <dir>`. The script refuses a pid file
      that is a symlink or not the user's, a value that is not digits or is 0 or 1 (`KILL_SCRIPT`'s rules), and
      answers 0 when there is no pid;
    - `kill()`: `sh -c <KILL_SCRIPT> htui-kill <tok> <dir>; s=$?; rm -f -- <socket>; exit $s`.
  - `Orphans` = `Mutex<BTreeMap<RunId, BTreeSet<String>>>`, shared by the host and its launchers. A kill that
    fails (unreachable, timed out, non-zero) adds its token and warns.
  - **Next exec:** the engine opens the run before each session (`open_for_session`,
    `engine/target.rs:1336`); `SshHost::open` of an already-opened run kills that run's orphan tokens in the same
    exec that re-makes `.htui` (P28) and forgets them. **At release:** every group recorded in `.htui` is killed
    before the directory goes. **After a restart:** the run's first open in this process kills every group recorded
    in `.htui` (a run is driven by one lease, so none of them can be live).
  - Spike: SIGKILL of the local client leaves the remote running; these execs are the only kill.
- **P28 — `SshHost` in M2** (`crates/htui-agent/src/ssh/host.rs`).
  - `SshHost::with_sessions(SshSessions { relay: Option<RelaySource>, run_dirs: PathBuf, driver: String })`;
    `driver` is this box's hostname for D1's sentence. Without it M1's behaviour and call sequences are unchanged.
  - New state: `helpers: Mutex<HashMap<TargetId, String>>` (absolute helper per target), `opened:
    Mutex<HashMap<RunId, Arc<tokio::sync::OnceCell<()>>>>` (first open per run, once, concurrent opens wait),
    `discovered` (runs found on a remote: `RunId → (TargetId, SshDest)`), `orphans: Arc<Orphans>`.
  - **`open(binding, run)`, the first time per run in this process** (inside the `OnceCell`):
    1. home (M1's cache);
    2. the P23 length check;
    3. `ensure_helper` (M1, `host.rs:285`), cached per target;
    4. one exec: `mkdir -p htui-runs/<run>/.htui && chmod 700 …`, then every recorded group in `.htui` killed
       (`RUN_SWEEP_SCRIPT`, which loops over `htui-exec-*.pid` and runs `KILL_SCRIPT` for each token, passed as
       `$2` so it is never copied);
    5. M1's marker;
    6. once per target per process: a discovery exec listing `htui-runs/*/.htui-run` markers; each whose `server`
       is this server's and whose run is not this one joins `discovered`. The same exec removes `.killed` marks
       older than 60 minutes in M1's `~/.cache/htui/run`;
    7. `<run_dirs>/ssh-<run>` made `0700` here (`private_dir` rules);
    8. the run remembered (M1).
  - **`open` again** (every later session): one exec that re-makes `.htui` and kills this run's orphan tokens.
  - **Unreachable from here (D1):** a `ChannelError::Unreachable(why)` from any exec of `open` is answered as
    `target_unreachable_from(&self.driver, &why)`. The engine wraps it as `prepare could not reach target \`<name>\`:
    …` (`prepare_refused`, `engine/target.rs:78`) at prepare, and as a spawn failure before a session.
  - **`release(run)`** (M1's marker check stays): `RUN_SWEEP_SCRIPT` in remove mode kills every recorded group,
    then `rm -rf htui-runs/<run>`; the local `ssh-<run>` directory goes; the run's orphans are forgotten. A run that
    is only `discovered` is released the same way.
  - **`held()`** answers remembered ∪ discovered, sorted. The engine's sweep releases the terminal or gone ones
    (`sweep_held_runs`, `engine/target.rs:489`). A run directory left by a crash is therefore removed at the next
    open of a run on the same target from any box of the same server.
- **P29 — production: `KindTargets`** (`crates/htui-orch/src/target/kinds.rs`, new; `pub mod kinds;` in
  `target.rs`).
  - `KindTargets::new(docker: Arc<dyn TargetOps>, ssh: Arc<dyn TargetOps>)` implements `TargetOps`. Every verb
    with a binding goes to `ssh` for `TargetKind::Ssh`, to `docker` for every other kind (today's behaviour), and
    records `run → kind`.
  - `held()` is the union of both, each run's kind recorded; one side's error is warned and the other's answer
    kept (`Err` only when both fail).
  - `release(run)` goes to the recorded kind, else to both (both run, the first error answered), then forgets it.
    `session(run, place)` goes to the recorded kind.
  - `htui_orch::target::ssh`: `impl RunHost for SshHost` gains `session` (`target/ssh.rs:25`). New
    `SshProductionTargets { box_id, server_id, driver, checkouts, scratch, tools, ssh: SshProgram, helper:
    Option<PathBuf> }` and `production_ssh_targets(parts) -> Arc<dyn TargetOps>`, mirroring `production_targets`
    (`target/docker.rs:124`): `SshHost::on_this_box`, `Cli::locate`, `with_sessions` (relay via `relay_source`,
    `target/docker.rs:69`; run dirs `<scratch>/sessions`), `ssh_targets`. A failure is `UnreachableTargets { why }`
    (`target/docker.rs:157`, reused).
  - `htui-worker` (`crates/htui-worker/src/runtime.rs`): `Shared` gains `ssh: Option<SshProgram>` and
    `ssh_helper: Option<PathBuf>` beside `docker` (`:272`); `RunRuntime::with_ssh_cli(SshCli)`,
    `with_ssh_program(SshProgram)`, `with_ssh_helper(PathBuf)` beside `with_docker_cli` (`:1902`). `singletons`
    (`:604`) reads `host.box_info()` once (its `hostname`, `crates/htui-core/src/model/box_.rs:395`, is `driver`;
    `registered_box`, `:1190`, reads the same row), builds both production targets and stores
    `KindTargets` in `Built::targets`. Docs that say "docker targets" there say "targets".
- **P30 — `ssh` is runnable.** `RUNNABLE_KINDS` (`model/target.rs:54`) is `[Local, Docker, Ssh]` on Linux,
  `[Local]` elsewhere; its doc and `TargetKind::owner`'s doc (`:399-409`) say so (`Ssh`'s owner, read only off
  Linux, stays `MOD-131` until M4 files the D3 follow-up). Tests that used `ssh` as "a kind this build cannot run"
  move to **`enrolled`** (owner `MOD-47`), so M3 does not move them again. The full list is in T5.
- **P31 — the environment on the remote.** An agent gets the remote login's environment, minus `unset` and
  `HTUI_OWN_ENV`, plus the preamble's `env` (the recorded launch's env from the remote box's `agent_box` row,
  `spec.env` with the run's secrets and presets, `HTUI_SESSION=1`). A `command_run` gets the login's environment
  only, as docker's gets the container's (MOD-44 P22). The DSN never reaches the remote: it is in no preamble and
  the client never holds it. A value is visible in `/proc/<pid>/environ` of the agent for its life, as for docker.
- **P32 — agent forwarding is deferred.** The per-target opt-in is not cheap here: it needs a Settings › Targets
  field and its snapshots, a locator key and its validation, and its only use is git over ssh on the remote, which
  is MOD-108's. Every exec keeps `-a`. Recorded for M4's close-out note (MOD-108 or a follow-up).
- **P33 — testing without ssh.**
  - **Fake ssh** (`ssh/testkit.rs`): a `-R` whose remote path already exists fails as sshd's default does (`Error:
    remote port forwarding failed for listen path <r>`, 255) instead of being replaced (`FAKE_SSH`'s `rm -f "$r"`),
    so a reused path shows. `-n` and `ControlPath=none` are already skipped by its option loop.
  - **Fake helper** (`ssh/testkit.rs`): `FAKE_HELPER`, a POSIX `sh` script, and `write_fake_helper(dir) -> PathBuf`.
    `--version` prints a version line; `target-session -- argv…` reads the header with `read` (byte by byte on a
    pipe) and the JSON with `dd bs=1 count=<len>` into `$HOME/.htui-test-preamble-<n>.json`, then `exec "$@"`. It
    applies nothing: it lets htui-agent, htui-orch and htui-worker tests see what crossed.
  - **The real helper** is tested in the `htui` crate, the only one with `CARGO_BIN_EXE_htui`, over the fake ssh
    (T4) and live (T6).
  - Fake-ssh tests keep `-R` paths short: a tempdir directly under `/tmp` with a one-letter prefix and host `h`,
    so `<home>` stays under P23's 36 bytes.
- **P34 — sentences** (one `pub fn … -> String` each, in `ssh.rs` unless named): `ssh_env_name_refused(name)`,
  `ssh_env_needs_stdin(dest)`, `ssh_staged_file_refused(path, why)`, `ssh_relay_not_open(dest)` ("htui's MCP relay is
  not open on this box, so the agent on `<dest>` cannot reach htui's tools: …"), `ssh_run_path_too_long(dest, home,
  max)` (names the home and the 36-byte room), `target_unreachable_from(driver, why)` ("unreachable from
  `<driver>`: `<why>`"), and the helper's `preamble_refused(why)` (`placement.rs`). Every name and path is escaped
  with `escape_controls` (`crate::docker::escape_controls`).

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Decorator | `crates/htui-agent/src/docker/launch.rs:47` `DockerLauncher`, `:90` `wrap`, `:162` `DockerRemote` | token per launch, env by name, remote stop by second exec |
| Session place | `crates/htui-agent/src/docker/container.rs:267` `with_sessions`, `:276` `session` | relay view only when the source answers |
| Seam | `crates/htui-agent/src/placement.rs:154` `spawn_session`; `launch.rs:888` `with_remote` | wrap, spawn, attach remote |
| Remote kill | `crates/htui-agent/src/ssh/channel.rs:198` `SshChannel::kill` | base options, no forwards, `KILL_TIMEOUT`, warn |
| Host lifecycle | `crates/htui-agent/src/ssh/host.rs:369` `open`, `:434` `release` | marker check, cached home |
| RunHost + production | `crates/htui-orch/src/target/docker.rs:39`, `:124` `production_targets` | `UnreachableTargets` on failure |
| Worker wiring | `crates/htui-worker/src/runtime.rs:1902` `with_docker_cli`, `:684` | `configure()` builders, built at the repo-map rebuild |
| Hidden verb | `crates/htui/src/lib.rs:124` `ChildProbe`; `crates/htui/src/child_probe_cmd.rs`; `crates/htui/tests/it/child_probe_cmd.rs` | before any subscriber; absent from help |
| Held signals | `crates/htui/src/editor.rs:564` `Interrupts` | handlers held, never ignored |
| Fake CLI | `crates/htui-agent/src/ssh/testkit.rs:45` `FAKE_SSH`, `:147` `FakeSsh` | state dir, `calls.log` |
| Placed driver in tests | `crates/htui-orch/tests/it/target_docker.rs:160` `Placing` | wrap and run the client before the scripted session |
| Relay through a place, live | `crates/htui/tests/it/docker_live.rs:521` | an agent lists the tools through the relay |

## Tasks

Every task's check also runs `cargo fmt -p <crates> -- --check` and both clippy forms on its crates:
`cargo clippy -p <crate> --all-features --all-targets -- -D warnings` and `cargo clippy -p <crate> -- -D warnings`
(memory: `--all-features` hides code dead without `test-support`). Every task touching pub docs runs
`bash scripts/gate.sh --only doc`. Several filters after `cargo test`'s `--` are written `-- a:: b::`.

### T1 — The stdin preamble through the placement seam (foundation)

- **Depends on**: none.
- **Files** (owned):
  - `crates/htui-agent/src/placement.rs`: P20 types and their encode/read, `Wrapped.preamble`, `spawn_wrapped`,
    `spawn_session` through it, `LaunchDecorator::relay_missing`, `Hop::wrap`'s `preamble: None`, `preamble_refused`;
  - `crates/htui-agent/src/launch.rs`: `Spawned::write_stdin`;
  - `crates/htui-agent/src/docker/launch.rs`: `preamble: None` (`:133`);
  - `crates/htui-agent/tests/it/placement.rs` (new cases).
- **Add**: P20, P21 (without the engine line, which is T3's).
- **Tests first**:
  - encode then `read_from` round-trips env values holding newlines, `=`, quotes and non-ASCII, `unset`, files and
    the link;
  - `read_from` over a reader that counts reads leaves every byte after the preamble unread (a header and payload
    followed by `REST`: a second read answers `REST`);
  - refusals: another version, `len` over `PREAMBLE_MAX`, a header over 64 bytes, a short payload, bad JSON, each
    with its sentence;
  - `Debug` of a preamble holds no value and no file text;
  - `spawn_wrapped` with a preamble: a `sh -c` child that reads the header line and `len` bytes and echoes the rest
    of its stdin sees the preamble first and then the bytes the test writes after; a child that exits at once is not
    an error (`BrokenPipe`);
  - `spawn_session` without a preamble is byte-for-byte today's (the existing `placement` and `docker_launch` cases
    stay green unedited);
  - `relay_missing`'s default is `relay_not_mounted(describe())`.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^placement::/) or test(/^docker_launch::/) or test(/^launch::/) or test(/^cli_driver::/) or test(/^acp_driver::/))'`;
  - `cargo test -p htui-agent --all-features --lib -- placement:: launch::`;
  - fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation).

### T2 — `SshLauncher`, its remote stop, and the fakes (foundation)

- **Depends on**: T1.
- **Files** (owned):
  - `crates/htui-agent/src/ssh/launch.rs` (new): `SshLauncher`, `SshRemote`, `Orphans`, `SSH_SESSION_WRAPPER`,
    `SSH_SIGNAL_SCRIPT`, `RUN_SWEEP_SCRIPT`;
  - `crates/htui-agent/src/ssh.rs`: `pub mod launch;`, P34's ssh sentences;
  - `crates/htui-agent/src/ssh/channel.rs`: `ssh_pid_line!`/`ssh_exit_line!` extracted (no behaviour change);
  - `crates/htui-agent/src/ssh/cli.rs`: `session_argv`, `SOCKET_PATH_MAX` `pub(crate)`;
  - `crates/htui-agent/src/ssh/testkit.rs`: the fake's existing-path refusal, `FAKE_HELPER`, `write_fake_helper`;
  - `crates/htui-agent/tests/it/ssh_launch.rs` (new) and `tests/it/main.rs`.
- **Add**: P22, P23's naming, P25's staging, P27's `SshRemote`/`Orphans` and scripts, P33's fakes.
- **Tests first** (fake ssh, fake helper uploaded to the fake home by hand):
  - a session's argv: `-o ControlMaster=no -o ControlPath=none`, one `-R <dir>/<tok>.sock:<relay>`, no `-n`, `--`
    before the host, and a command string `sh -n` accepts; a command's argv: the master options, `-n`, no `-R`;
  - **no value on any argv**: a launch with `SECRET=v4lu3` and a `HTUI_OWN_ENV` name; `calls.log` holds neither
    value, and the preamble file the fake helper wrote holds `SECRET` and not the own name;
  - a session runs in `cwd` on the fake remote with its stdin after the preamble intact (an echo agent);
  - the group is recorded in `<dir>/htui-exec-<tok>.pid` while it runs; `signal(Interrupt)` reaches it (a `trap`
    agent writes a file); `kill()` leaves no process of the group (`kill -0` on the recorded pgid) and removes
    `<tok>.sock`;
  - a kill that fails (`FakeSsh::unreachable` after the spawn) records the token in `Orphans`;
  - a refused env name, a non-empty env without stdin, a staged file over 1 MiB and a path with `..`, each refused
    before anything spawns;
  - staging: an argument `--mcp-config=<there>/htui-cli-1/mcp.json` with a file under `here` becomes a
    `StagedFile` whose text is the file's;
  - `classify`: the M1 rows hold through the session wrapper (`cannot enter`, `not found`, unreachable, link lost);
  - `SSH_EXEC_WRAPPER` is byte-identical to its M1 text; the `ssh_channel` cases stay green unedited;
  - the fake refuses a `-R` whose remote path exists, and two sessions in a row never collide.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_/) or test(/^placement::/) or test(/^docker_launch::/))'`;
  - fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation).

### T3 — `SshHost` gives sessions their place; `KindTargets`; the engine's relay sentence

- **Depends on**: T1, T2.
- **Files** (owned):
  - `crates/htui-agent/src/ssh/host.rs`: P24's `session`, P28 entire;
  - `crates/htui-agent/tests/it/ssh_host.rs` (new cases);
  - `crates/htui-orch/src/target/ssh.rs`: `RunHost::session`, `SshProductionTargets`, `production_ssh_targets`;
  - `crates/htui-orch/src/target/kinds.rs` (new), `crates/htui-orch/src/target.rs` (`pub mod kinds;` and its doc
    line);
  - `crates/htui-orch/src/engine.rs`: the one line at `:11756` (P21);
  - `crates/htui-orch/tests/it/target_ssh.rs`, `crates/htui-orch/tests/it/target_kinds.rs` (new),
    `crates/htui-orch/tests/it/main.rs`.
- **Tests first**:
  - agent (`ssh_host`): the first `open` checks the length (a long fake home is refused with
    `ssh_run_path_too_long`, nothing made), uploads the helper once, makes `.htui` `0700`, kills a group a "previous
    process" recorded there (a `sleep` started by hand under the session wrapper), writes the marker, discovers a
    second run's marker of this server (in `held`) and ignores another server's; a second `open` is one exec and
    kills an orphan token; `release` kills a live recorded group, removes the run dir and the local `ssh-<run>`;
    `session` mints a new address per call and answers `relay: None` with a warning when the source fails; an
    unreachable host at `open` answers `unreachable from <driver>: …`; concurrent first opens sweep once;
  - orch (`target_ssh`, mirroring `target_docker.rs:1206` and its `Placing` driver at `:160`, which runs the wrapped
    client through `placement::spawn_wrapped`): a driven run on an ssh target with sessions works two agent steps in
    worktrees under `<home>/htui-runs/<run>/steps/…` on the fake remote; each session's spec has the place
    `<host> over ssh`, htui's server relayed to the uploaded helper and a `.addr` under `.htui`; a CLI-style
    argument under `mcp_dir.there` crosses as a staged file; `command_run` runs through the same decorator; the run
    parks at `collect branch`, collects, and at its end the remote run dir, every `.sock` and the local dir are gone;
    cancelling a run mid-step kills the remote group and removes the run dir;
  - orch, D1: a run started from a second box on a target bound by the first is driven by the second
    (`executing_box_id`); a target whose host is unreachable fails prepare with `prepare could not reach target
    \`<name>\`: unreachable from <driver>: …`;
  - orch (`target_kinds`): ssh bindings reach the ssh side and every other kind the docker side; `held` is the
    union with kinds recorded; `release` of a recorded run goes to one side, of an unknown run to both; one side's
    `held` error keeps the other's answer; `session` follows the recorded kind;
  - `production_ssh_targets` with a missing ssh program answers `UnreachableTargets` naming `no_ssh_cli`;
  - the engine's missing-relay refusal for a docker place is byte-identical (the existing `target_docker` case).
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^ssh_host::/)'`;
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^target_ssh::/) or test(/^target_kinds::/) or test(/^target_docker::/) or test(/^target_ops::/) or test(/^target_run::/))'`;
  - fmt and clippy on `htui-agent`, `htui-orch`; `bash scripts/gate.sh --only doc`.

### T4 — The helper verb `htui target-session`

- **Depends on**: T1 (T2's fakes for the over-ssh case).
- **Files** (owned):
  - `crates/htui/src/target_session_cmd.rs` (new), `crates/htui/src/lib.rs` (module and dispatch),
    `crates/htui/src/cli.rs` (`Command::TargetSession`), `crates/htui/src/main.rs` (`sentry_options`,
    `teardown_grace`, `exit_code`, `body`, and the sentry test `child_probe_and_mcp_skip_sentry` at `:296`);
  - `crates/htui/tests/it/target_session_cmd.rs` (new), `crates/htui/tests/it/ssh_session.rs` (new) and
    `crates/htui/tests/it/main.rs`.
- **Add**: P26.
- **Tests first** (`CARGO_BIN_EXE_htui`):
  - direct (`target_session_cmd`): a preamble then stdin bytes; the agent (`sh -c`) sees `env`'s values, not the
    `unset` names, not an `HTUI_OWN_ENV` name planted in the helper's own environment, and the stdin bytes after
    the preamble; its exit code passes through (0, 3, and 128+15 for a `TERM`ed agent); the staged file exists
    `0600` while the agent runs and is gone after with its directories; the link points at the socket while the
    agent runs; nothing but the agent's own output reaches stdout; a bad preamble exits 125 with `htui-exec:`; a
    missing program exits 127 with `htui-exec: <prog>: not found`; `SIGINT` to the group reaches the agent and the
    helper still cleans up; the verb is absent from `--help`;
  - over the fake ssh (`ssh_session`): an `SshLauncher` session whose helper is this build, uploaded by
    `SshHost::ensure_helper`, runs an agent that prints its env; a real `McpHost` relay: an agent on the fake remote
    runs `<helper> mcp` with the relayed spec's env and lists htui's tools through `<sid>.addr` → `<tok>.sock` →
    the fake's `-R` link → this box's listener; a second process of the same session re-points the link and lists
    again.
- **Check**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^target_session_cmd::/) or test(/^ssh_session::/) or test(/^child_probe_cmd::/))'`;
  - `cargo test -p htui --all-features --bin htui`;
  - fmt and clippy on `htui`.

### T5 — `ssh` runnable and wired into production

- **Depends on**: T1–T4.
- **Files** (owned):
  - `crates/htui-core/src/model/target.rs`: `RUNNABLE_KINDS` and its doc, `owner`'s doc; pins:
    `every_kind_but_local_and_linux_docker_is_planned_in_this_build` (`:840`, renamed for ssh, `Ssh` runs on Linux:
    unbound `Unprepared`, bound and probed `Ready`) and the planned list of `run_start_refusal_follows_its_order`
    (`:1249-1262`: `Ssh` leaves the Linux list);
  - `crates/htui-core/src/store/conformance.rs:51787-51791` (`create_target_round_trips_every_kind_but_local`:
    `Ssh` is `Unprepared` on Linux);
  - `crates/htui-orch/src/engine.rs` tests only: `a_target_refusal_comes_before_the_tags_and_rung_four` (`:22429`)
    and `enqueue_refuses_a_target_this_build_cannot_run` (`:22492`) move to an `enrolled` target (owner `MOD-47`,
    sentences `target dev enrolled is enrolled, which this build cannot run yet; MOD-47 brings it; chosen by its
    project`); the `Engine` doc at `:639`. `a_target_refusal_writes_nothing_over_a_live_run` (`:22576`) builds its
    refusal by hand and stays;
  - `crates/htui-worker/src/runtime.rs`: P29's wiring; `crates/htui-worker/tests/it/run_hosts.rs` (new cases);
  - `crates/htui/src/workspace_setup.rs` test `target_choices_list_live_targets_and_mark_planned_kinds`
    (`:2483`, the `ssh` "builder" becomes `enrolled`);
  - `crates/htui/tests/it/workspaces_manage.rs` `a_planned_target_cannot_be_chosen` (`:630`, `enrolled`, `planned ·
    MOD-47`, `builder runs once MOD-47 lands`);
  - `crates/htui/tests/it/target_settings.rs`: `why_covers_each_branch` (`:354-357`, `enrolled`),
    `an_ssh_add_stores_the_locator_unbound_and_planned` (`:667-692`, renamed; `unprepared` and its why),
    `ssh_never_probed` and the other ssh section cases (`:1679-1693` and siblings: status and why lines);
  - `crates/htui/tests/it/snapshots/it__target_settings__section__ssh_{never_probed,probe_error,probed,retire_unbound}.snap`
    (move: the status and why lines);
  - `crates/htui/tests/it/ssh_probe.rs` (`:356`, `:429`: `Ready` after a good probe on Linux);
  - `crates/htui/tests/it/ssh_live.rs:101` (the M1 live probe's `Planned` becomes `Ready`; T6 owns the file's new
    cases, so T5 edits this one assertion only and T6 runs after);
  - `docs/htui-ssh.md`: runs arrive (what a run does on the remote, `.htui`, the 36-byte home, what is left after a
    crash and when it is swept, the new sentences), the "planned" paragraph removed.
- **Tests first**:
  - worker (`run_hosts`, mirroring `production_parts_build_docker_targets_and_the_sweep_releases_a_terminal_run`,
    `:201-219`): production parts with `with_ssh_cli(fake)` and `with_ssh_helper(fake helper)` build `KindTargets`;
    a driven ssh run's remote directory is held and the sweep releases it once the run is terminal; a docker run in
    the same worker still goes to the fake docker; a box with neither CLI answers the docker and ssh refusals per
    kind;
  - model: an ssh target is runnable on Linux; `run_start_refusal` on an ssh target never probed is
    `NotReady { Unprepared }` and on a probed one `None`;
  - every pin above.
- **Find the rest**: `TargetKind::Ssh` in tests that mean "not runnable", and `MOD-131 lands`, across
  `crates/*/tests` and `#[cfg(test)]` modules; each one found and not listed here is named in the task report.
- **Check**:
  - `cargo nextest run -p htui-core --all-features`;
  - `cargo nextest run -p htui-orch --all-features -E 'test(/a_target_refusal_|enqueue_refuses_a_target/) or (binary(it) and test(/^target_/))'`;
  - `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^run_hosts::/)'`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^target_settings::/) or test(/^ssh_probe::/) or test(/^workspaces_manage::/))'`;
  - `cargo test -p htui --all-features --lib -- workspace_setup::`;
  - `cargo insta test -p htui --all-features --unreferenced reject` limited to `target_settings` (review each
    `.snap.new`);
  - `cargo check --workspace --all-features --tests`;
  - fmt and clippy on `htui-core`, `htui-orch`, `htui-worker`, `htui`; `bash scripts/gate.sh --only doc`.

### T6 — Live ssh cases

- **Depends on**: T1–T5.
- **Files** (owned): `crates/htui-agent/tests/it/ssh_live.rs`, `crates/htui-orch/tests/it/ssh_live.rs`,
  `crates/htui/tests/it/ssh_live.rs` (new cases; M1's module lock and `Sshd` fixture reused). `.config/nextest.toml`
  is unchanged (`live-ssh` already filters `binary(it) and test(/^ssh_live::/)`, `:51-52`).
- **Cases** (all `#[ignore]`, `ONE_AT_A_TIME`):
  - agent: a session's group dies by `kill()`; SIGKILL of the local client leaves the agent running, and the run's
    next `open` kills it (orphan); a session's forward and its `<tok>.sock` are gone after the session, and no
    listener stays on the master (the P22 claim: compare with a forward made through the master); two sessions in a
    row on one run never collide (the length refusal is T3's, over the fake: a real sshd's home is the test
    user's own);
  - htui (`with_ssh_helper(CARGO_BIN_EXE_htui)`): an agent on the remote lists htui's tools through the forwarded
    relay (mirroring `docker_live.rs:521`); a mismatched `RELAY_VERSION` exits 3 as today (`docker_live.rs:613`); a
    run secret is in the agent's environment and not in `ps -o args` of any remote process, any file under the
    remote home, or the local `ssh` argv;
  - orch: prepare, two agent steps (the fake helper script, so this module needs no htui binary), collect and
    release over real ssh, and afterwards no process of the run and no socket under `.htui`.
- **Run in the sandbox** (`/tmp/sshdeb` is wiped by restarts):
  ```bash
  mkdir -p /tmp/sshdeb && cd /tmp/sshdeb && for u in \
    pool/main/o/openssh/openssh-client_9.6p1-3ubuntu13.20_amd64.deb \
    pool/main/o/openssh/openssh-server_9.6p1-3ubuntu13.20_amd64.deb \
    pool/main/t/tcp-wrappers/libwrap0_7.6.q-33_amd64.deb; do curl -fsSO "http://archive.ubuntu.com/ubuntu/$u"; done \
    && for d in *.deb; do dpkg-deb -x "$d" root; done
  PATH=/tmp/sshdeb/root/usr/bin:$PATH HTUI_TEST_SSHD=/tmp/sshdeb/root/usr/sbin/sshd \
    LD_LIBRARY_PATH=/tmp/sshdeb/root/usr/lib/x86_64-linux-gnu \
    cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_live::/)'
  ```
  The versions are the spike's (`.claude/prds/mod-131-spike/spike.sh:3-4`); pick the current noble ones from the
  pool listing if they moved. `LD_LIBRARY_PATH` is libwrap's only. Kill any sshd a failed case leaves.
- **Owed on the host**: the same `ssh_live` set against the system OpenSSH (no `PATH`/`HTUI_TEST_SSHD`
  overrides), and a real CLI and ACP agent on an ssh target end to end from the TUI.
- **Check**: the command above; `cargo nextest show-config test-groups --all-features` lists `live-ssh`.

## Lane

One serial lane on `hr/MOD-131`: T1 → T2 → T3 → T4 → T5 → T6. T4 needs only T1 and T2 and touches only `htui` files,
but one checkout keeps it serial. Verifiers: T1, T2 (foundations). Every other task goes to the gate and the review.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-agent/src/placement.rs`, `launch.rs`, `docker/launch.rs`, `tests/it/placement.rs` | UPDATE | T1 |
| `crates/htui-agent/src/ssh/launch.rs`, `tests/it/ssh_launch.rs` | CREATE | T2 |
| `crates/htui-agent/src/ssh.rs`, `ssh/{channel,cli,testkit}.rs`, `tests/it/main.rs` | UPDATE | T2 |
| `crates/htui-agent/src/ssh/host.rs`, `tests/it/ssh_host.rs` | UPDATE | T3 |
| `crates/htui-orch/src/target/kinds.rs`, `tests/it/target_kinds.rs` | CREATE | T3 |
| `crates/htui-orch/src/target/ssh.rs`, `target.rs`, `engine.rs` (`:11756`), `tests/it/{target_ssh,main}.rs` | UPDATE | T3 |
| `crates/htui/src/target_session_cmd.rs`, `tests/it/{target_session_cmd,ssh_session}.rs` | CREATE | T4 |
| `crates/htui/src/{lib,cli,main}.rs`, `tests/it/main.rs` | UPDATE | T4 |
| `crates/htui-core/src/model/target.rs`, `store/conformance.rs` | UPDATE | T5 |
| `crates/htui-orch/src/engine.rs` (tests, doc) | UPDATE | T5 |
| `crates/htui-worker/src/runtime.rs`, `tests/it/run_hosts.rs` | UPDATE | T5 |
| `crates/htui/src/workspace_setup.rs` (test), `tests/it/{workspaces_manage,target_settings,ssh_probe}.rs`, four `target_settings` snapshots | UPDATE | T5 |
| `crates/htui/tests/it/ssh_live.rs` | UPDATE | T5 (`:101`), T6 |
| `docs/htui-ssh.md` | UPDATE | T5 |
| `crates/htui-agent/tests/it/ssh_live.rs`, `crates/htui-orch/tests/it/ssh_live.rs` | UPDATE | T6 |

No migration: nothing new is stored (the run's remote paths are derived from the run id and the cached home; the
store pins do not move).

## Verified claims

| claim | verdict | evidence |
|---|---|---|

## Validation

```bash
bash scripts/gate.sh            # main thread, once after the lane
# live, in the sandbox: T6's command; owed again on the host with the system OpenSSH
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A forward a mux client asks for outlives the client on the master | Medium | Sessions run on their own connection (P22); T6 pins the difference live |
| A home over 36 bytes cannot run (`sun_path`) | Low | Refused at prepare with the home and the limit named (P23); documented |
| A login shell that rewrites stdin before the command (a `.bashrc` that reads it) eats the preamble | Low | The preamble is read by the helper, after the wrapper; M1's canary already refuses non-POSIX shells; the T6 live case runs a real login shell |
| An agent killed with its helper leaves a staged CLI config on the remote | Medium | `0600` in the run's `0700` `.htui`; removed with the run dir at release; OQ-1 |
| Two processes of one session (a CLI turn starting while the last one's cleanup runs) race on the link | Low | The helper removes the link only when it still points at its own socket (P26 step 6) |
| A pid reused as a process group id after a crash | Low | Pid files live only while their wrapper runs; `KILL_SCRIPT`'s checks; same exposure as M1 |
| `Kit::driver`'s switched-off check reads this box's agent row, not the remote's (MOD-44 P47's residual) | Certain | Unchanged by design; noted in `docs/htui-ssh.md` |
| A test outside T5's list asserts `ssh` is not runnable | Medium | T5's "find the rest" sweep, then the workspace gate |

## Acceptance

- [ ] T1–T6 complete; verifiers on T1 and T2 clean.
- [ ] The workspace gate green; `ssh_live` green in the sandbox with the extracted OpenSSH.
- [ ] Adapters and agent rows unchanged; no copied wrapper, kill script or relay code.
- [ ] No value on any argv or in any remote file but OQ-1's CLI config; the DSN never on the remote.
