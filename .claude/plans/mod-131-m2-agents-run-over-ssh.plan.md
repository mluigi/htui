# Plan: MOD-131 M2 — Agents run over ssh

**Source PRD**: `.claude/prds/mod-131-driven-ssh-targets.prd.md`
**Selected Milestone**: 2 — Agents run over ssh
**Complexity**: Large
**Status**: planned (2026-11-25); fact-checked and amended the same day (three slices + code-architect), against
`8cd8423d` (M1 merged: `4ce8a16f..82ac53eb`). Record: `.claude/plans/mod-131-m2-agents-run-over-ssh.factcheck.md`.
Complete (2026-11-25, `a9953d12..718b6288`: T1-T8, rust-reviewer in three areas, fix round F1-F3 from `briefs/F*.md`).
**Routing**: PRD path (C2, C3, C4), ultracode for implement, run by `/handoff-run MOD-131` in the `hr/MOD-131`
sandbox, which has **no `ssh`, `sshd` or `docker`**. Sandbox tests go through M1's fake ssh CLI
(`htui_agent::ssh::testkit::FakeSsh`) and a fake helper script (P33). The live set (`ssh_live`, T8) runs in the
sandbox against OpenSSH extracted from Ubuntu debs (recipe in T8; `/tmp/sshdeb` is gone after the sandbox restart and
is fetched again), and is owed again on the host against the system OpenSSH.

**Numbering.** M2's decisions are **P20–P34**. P1–P14 are M1's (`.claude/plans/mod-131-m1-ssh-channel-and-remote-box.plan.md`);
MOD-44's are always written `MOD-44 Pn`.

## Open questions

None open.

- **OQ-1 — a CLI session's MCP config on the remote (P25). Answered 2026-11-25 by the maintainer: memfd, a file as
  fallback.** The CLI transport names its `--mcp-config` file by path, and that file holds the relay token in
  **every** CLI session (htui's own server is always relayed), plus a bound project MCP server's env (MOD-127) when
  there is one. For docker it stays on this box in a mounted directory (MOD-44 Q-1). On ssh the helper stages the
  text in a `memfd_create` fd it holds open and does not let the agent inherit, and the named path becomes a symlink
  to `/proc/<helper pid>/fd/<n>`: argv unchanged, the `.json` name kept, no byte on disk, the fd gone with the helper
  even on `SIGKILL`, and the leftover symlink holds no secret (P25, P26). **Fallback:** a `0600` file in the run's
  `0700` `.htui` for the session's life, used when `memfd_create` fails, and made the default only if the host check
  below shows a CLI cannot open the `/proc` path (one that `realpath()`s, then opens). **Owed on the host:** a real
  CLI (claude) on an ssh target reading its config through the `/proc` path (T8).

Settled here without a question: agent forwarding stays off and its per-target opt-in is **deferred** (P32); each
agent session gets its own ssh connection rather than the run's master (P22, a refinement of the PRD default).

## Summary

1. **A stdin preamble through the placement seam.** `Wrapped` gains `preamble: Option<StdinPreamble>`; the new
   `placement::spawn_wrapped` writes it to the client's stdin before any adapter frame, under a deadline. It carries
   the launch's environment, the names to unset, files to stage and the relay link, never argv, never a file on this
   box (P20, P21).
2. **`SshLauncher`, the ssh `LaunchDecorator`.** Each agent process is `ssh -T … -R <proc sock>:<relay> -- <host>
   sh -c <SSH_SESSION_WRAPPER> htui-session <tok> <pid dir> <cwd> <helper> target-session -- <agent argv>`, on a
   connection of its own; `command_run` is the same wrapper without the helper, `-n`, no forward. Its group is
   recorded under the run's `.htui` directory and signalled or killed by a second exec through the master; a group
   whose token is no longer live in this process is killed at the run's next open (P22, P23, P27).
3. **`htui target-session`, the uploaded helper's verb.** It reads the preamble from fd 0 without over-reading,
   stages the files in memfds (the CLI config holding the relay token: OQ-1), points the session's relay address at
   its process's forwarded socket, starts the agent with the preamble's environment (signals pass through), and
   cleans up when the agent ends (P26).
4. **`SshHost` gives a run's sessions their place** (`RunHost::session`), opens and releases a run's remote
   directory with its process groups, sweeps stale runs it finds on the remote, and refuses a target this box cannot
   reach at prepare with "unreachable from `<box>`" (P24, P28).
5. **Production.** A `KindTargets` dispatcher carries docker and ssh targets side by side in a worker; `ssh` joins
   `RUNNABLE_KINDS` on Linux (P29, P30). `ssh_docker` stays planned (M3).

## Shared decisions

Every brief carries this section.

### From the PRD and its neighbours

| D | What M2 does with it |
|---|---|
| D1 | Any box drives an ssh target. `run_start_refusal` already skips machine-not-here for `Ssh`/`SshDocker` (`crates/htui-core/src/model/target.rs:302`). Reachability is checked by the driving box at prepare: `SshHost::open` turns a `ChannelError::Unreachable` (host key unknown or changed, auth refused, unreachable: M1's `classify_exec`, `ssh/cli.rs:378`) into `target_unreachable_from(<this box's hostname>, why)` (P28). |
| D3 | Linux only: `ssh` joins `RUNNABLE_KINDS` on Linux builds alone (P30); M1's probe already refuses another OS or arch. |
| D4 | Forwarding is required; M1's probe refuses an sshd that will not forward. A forward refused at launch is `ssh_forwarding_refused` from M1's classifier. |
| PRD defaults | `BatchMode=yes`, `ExitOnForwardFailure=yes`, `ConnectTimeout=15` (M1's `BASE_OPTIONS`, `ssh/cli.rs:21`). Per-session socket paths unique, length-checked, removed at session end, swept (P23, P27). A dropped link is a failed turn through the existing resume path; its group is killed at the run's next open, which the engine makes before every session (P27). The run root goes at run end, cancel or sweep (P28). Agent forwarding: P32. "One master carries the sessions": refined by P22. |
| ANA-42 §7.3, §7.4 | Token and secrets by stdin preamble, `RELAY_VERSION` and the relay protocol unchanged; `McpServerSpec.command` is the uploaded helper's absolute path. The CLI config: P25, OQ-1 (memfd). |
| MOD-44 | Mirror `docker::launch` (`DockerLauncher`, `DockerRemote`, `SESSION_WRAPPER`) and `DockerHost::{with_sessions, session}`. Share, never copy: `wrapper_tail!` (`crates/htui-agent/src/docker.rs:36-50`), `KILL_SCRIPT`/`KILL_TIMEOUT` (`target_channel/remote.rs:54`), `RelaySource` (`docker/container.rs:54`), `TargetSession`/`SessionPlace`/`MountedDir`/`RelayView` (`placement.rs`). The engine's place, `PlacedShell`, `ChannelIsolator`, `TreeSnapshots` and ACP's fs-off rule apply to ssh unchanged. |
| MOD-117 | `components_not_on_target` at prepare still refuses a driven run with components. |
| R-AGT-5 | Adapters and agent rows unchanged. No agent name anywhere; no `zeta` literal (htui-agent's extensibility test). |
| R-SEC-2 | `HTUI_OWN_ENV` names are never in a preamble (filtered as docker filters `-e` names, `docker/launch.rs:90-97`). The session client runs without them: `spawn_supervised` strips them (`launch.rs:1407`); `SshCli::command` (`ssh/cli.rs:207`) covers channel execs only. |

### Decisions this plan takes

- **P20 — the stdin preamble** (`crates/htui-agent/src/placement.rs`).
  ```rust
  pub const PREAMBLE_VERSION: u32 = 1;
  pub const PREAMBLE_MAX: usize = 4 << 20;              // 4 MiB of JSON
  pub const STAGED_MAX: u64 = 1 << 20;                  // 1 MiB staged, all files together
  #[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
  pub struct StdinPreamble {
      pub env: BTreeMap<String, String>,   // set for the process
      pub unset: Vec<String>,              // MOD-97's billing strip, unset before `env`
      pub files: Vec<StagedFile>,          // staged before the process starts, removed after (P25)
      pub link: Option<RelayLink>,         // `address` made a symlink to `socket`
  }
  pub struct StagedFile { pub here: PathBuf /* skipped by serde */, pub there: String, pub text: String }
  pub struct RelayLink { pub address: String, pub socket: String }
  impl StdinPreamble {
      /// `htui-preamble <PREAMBLE_VERSION> <len>\n` then `len` bytes of JSON. Reads each `here` file
      /// into `text` first (blocking: callers run it on the blocking pool); more than STAGED_MAX
      /// read is `InvalidData` (a file that grew after `wrap` checked it).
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
  - `pub async fn spawn_wrapped(wrapped: Wrapped) -> Result<Spawned>` (placement), in this order: the preamble's
    `encode` on the blocking pool (an `Err` is `DriverError::Spawn`, **before any spawn**); `launch::spawn(&local,
    &local_cwd)`; `with_remote(remote)`; then `Spawned::write_stdin(bytes)`. A write failure drops a `Spawned` that
    already carries its remote kill. `spawn_session` (`placement.rs:154`) calls it.
  - **Write deadline:** `PREAMBLE_WRITE_TIMEOUT` = 20 s (`ConnectTimeout=15` plus 5). Past it the client is
    killed (`kill_tree`) and the answer is `DriverError::Spawn` with the client's `stderr_tail()`.
    `spawn_wrapped` calls `pub(crate) spawn_wrapped_within(wrapped, deadline)`, which tests call with a short one.
  - `Spawned::write_stdin(&mut self, bytes: &[u8]) -> Result<()>` (`pub(crate)`, `launch.rs` beside `take_stdin`
    `:894`) writes through `Compat::get_mut()` with tokio's `AsyncWriteExt::write_all` and flushes. A `BrokenPipe`
    is not an error here: the client already ended, and its exit and stderr say why to the adapter as for any spawn.
  - `PlacedShell` (`crates/htui-orch/src/verify.rs:746`, `spawn` `:758`) is unchanged but for a
    `debug_assert!(wrapped.preamble.is_none())`: a decorator never answers a preamble without `stdin` (P22).
  - `LaunchDecorator` gains `fn relay_missing(&self) -> String { relay_not_mounted(&self.describe()) }`; the engine's
    one call (`crates/htui-orch/src/engine.rs:11756`) becomes `there.decorator.relay_missing()`, so docker's sentence
    is byte-identical and ssh says its own (P34).
- **P22 — `SshLauncher`** (`crates/htui-agent/src/ssh/launch.rs`, new; `pub mod launch;` in `ssh.rs`).
  ```rust
  pub struct SshLauncher { cli: SshCli, dest: SshDest, run: RunId, dir: String /* abs <run dir>/.htui */,
      helper: String /* abs */, relay: Option<PathBuf> /* this box's listener */, address: Option<String>,
      mcp_dir: Option<MountedDir>, local_dir: PathBuf, tokens: Arc<LiveTokens>, minted: Mutex<Vec<String>> }
  ```
  - `describe()` is `"<dest> over ssh"` (the channel's, `ssh/channel.rs:251`); `classify` is
    `classify_exec(code, stderr, &dest).map(|e| e.to_string())` (`ssh/cli.rs:378`); `relay_missing` is
    `ssh_relay_not_open(&dest)`.
  - `wrap(launch, cwd, stdin)` mints a **process token** (the first 12 hex digits of a v4 UUID), adds it to
    `tokens` and to `minted` (P27). `cwd` is absolute, **or relative to the login directory**: the wrapper's `cd`
    runs from `$HOME`, and a run past prepare re-placed by a fresh process hands `htui-runs/<run>/steps/<step>`
    (`prepare_stage` returns early on `Done`, `engine/target.rs:243`; `place_read` `:1198-1218` places before it
    opens; `ssh_targets`' root is empty until the home is cached). A `cwd` that is not UTF-8 is `DriverError::Spawn`.
  - **With `stdin` (an agent session):** the command string (each word `shell::quote`d) is
    `sh -c <SSH_SESSION_WRAPPER> htui-session <tok> <dir> <cwd> <helper> target-session -- <launch.command>
    <launch.args…>`. With `relay` set, one forward `<dir>/<tok>.sock : <relay>`. The preamble: `env` =
    `launch.env` minus `HTUI_OWN_ENV` names, each name refused with `ssh_env_name_refused` when empty or holding `=`
    or NUL, each value holding NUL with `ssh_env_value_refused(name)` (names the variable, never the value);
    `unset` = `launch.env_remove`; `files` = P25's; `link` = `{address, socket: <dir>/<tok>.sock}` when both are set.
  - **Earlier turns of one session:** before the session wrapper, the command string runs
    `sh -c <KILL_SCRIPT> htui-kill <old> <dir> >/dev/null 2>&1;` for each token in `minted` that is no longer in
    `tokens` (a CLI turn's dead process), which `minted` then forgets. A turn that ended cleanly leaves only a
    `.killed` mark, removed with the run dir.
  - **Without `stdin` (`command_run`, `is_dir`):** `sh -c <SSH_SESSION_WRAPPER> htui-session <tok> <dir> <cwd>
    <launch.command> <launch.args…>`, no forward, no preamble, and `-n`. A non-empty `launch.env` is refused
    (`ssh_env_needs_stdin`); `PlacedShell` passes none (`verify.rs` `execute`).
  - **The argv** is `SshCli::session_argv(&dest, &forwards, &command, stdin)` (new, `ssh/cli.rs`): `BASE_OPTIONS`
    (`cli.rs:21`), then **`-o ControlMaster=no -o ControlPath=none`** for a session (stdin) or M1's
    `control_options()` for a command, then `-n` when `!stdin`, then M1's port, user, forward options, `--`, host
    and command. A session's forward thus lives and dies with its own connection: a `-R` asked through a mux client
    stays on the master until `-O cancel` or the master's exit (claim pinned live, T8), and a dead master would fail
    every session at once (PRD risk). The kill, signal, git and `command_run` execs keep the master. **Cost:** a
    handshake per session and per CLI turn (a FIDO or confirm key asks once per turn); documented (T7), measured (T8).
  - `local` is `ResolvedLaunch { command: <ssh program, UTF-8>, args, env: {}, env_remove: [] }`; `local_cwd` is
    `local_dir`; `remote` is an `SshRemote` (P27).
  - `SSH_SESSION_WRAPPER` (`ssh/launch.rs`): `t=$1; d=$2; w=$3; shift 3; p=$d/htui-exec-$t.pid`, the same make-dir
    and enter-dir lines as `SSH_EXEC_WRAPPER` (`ssh/channel.rs:57`), then `ssh_wrapper_tail!()`. That zero-arg macro
    (new, in `ssh/channel.rs` beside `ssh_pid_dir!` `:28`) expands to `crate::docker::wrapper_tail!(<pid literal>,
    <exit literal>)` with the two literals `SSH_EXEC_WRAPPER` passes today (`wrapper_tail!`'s arm takes
    `($pid:literal, $end:literal)`, so a macro call cannot be an argument); both wrappers use it, `docker.rs` is not
    touched, and `SSH_EXEC_WRAPPER`'s text stays byte-identical (pin it with a test of its old text). Every M1
    classification of the wrapper's lines holds for sessions.
- **P23 — the run's directory on the remote.** Everything a run's sessions make lives in
  `<home>/htui-runs/<run>/.htui` (mode `0700`, made by `open`):
  `htui-exec-<tok>.pid` (and `.killed` marks), `<tok>.sock` (each process's forward, sshd makes it `0600`),
  `<sid>.addr` (each session's relay address, a symlink), `cfg/` (staged CLI configs: symlinks into the helper's
  `/proc` fds, P25), `.sweep` (P27's mark).
  - `release`'s `rm -rf htui-runs/<run>` removes all of it with the clone.
  - **Home check** (PRD default): at the first `open` of a run, `len("<home>/htui-runs/<run>/.htui/") + 17`
    (12 hex digits and `.sock`) must be at most `SOCKET_PATH_MAX` (107, `ssh/cli.rs:36`, made `pub(crate)`), so
    homes up to 36 bytes work, else `ssh_run_path_too_long(dest, home, max)`; a home holding `:` or whitespace
    (a `-R` spec or a word it would split) is `ssh_home_refused(dest, home)`. Both before anything is made; ssh
    itself would refuse the `-R` at parse time (spike).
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
  - `ChannelTargets::place_of` also calls `session` once, unused, when it first makes a run's place: a test that
    counts minted ids or `.addr` paths expects that one.
  - `drive_once` already rewrites htui's own server to `(binary, address)` and keeps the token in its env
    (`engine.rs:11751-11760`; `McpHost::relayed`, `crates/htui-mcp/src/host.rs:534`). ACP carries that env in
    `session/new` over stdin; CLI in its config (P25).
  - Before the agent starts, the helper makes `<sid>.addr` a symlink to its process's `<tok>.sock` (P26). A
    reconnecting relay, or a CLI session's next turn (a new process, a new forward), follows the link to the live
    forward.
- **P25 — a CLI session's config (OQ-1, answered: memfd).** The CLI adapter is unchanged: with `place.mcp_dir` set
  it writes the file under `here` and names it under `there` (`cli/mod.rs:705-718`). `SshLauncher::wrap` stages
  every argument that is `<there>/…`, or ends in `=<there>/…`, as `StagedFile { here: <here>/<rest>, there: <arg
  path>, text }` (read by `encode`). A path with `..`, or more than `STAGED_MAX` (by `metadata`, all files
  together), is refused in `wrap` with `ssh_staged_file_refused`. On the remote the helper puts each text in a
  memfd and `there` becomes a symlink to `/proc/<helper pid>/fd/<n>`; a file `0600` at `there` only when
  `memfd_create` fails (P26 step 2). The config holds the relay token in every CLI session; nothing else ever lands
  in a file.
- **P26 — the helper verb, `htui target-session -- <argv…>`** (`crates/htui/src/target_session_cmd.rs`, new).
  - `cli::Command::TargetSession { argv: Vec<String> }`, `#[command(hide = true, name = "target-session")]`,
    `trailing_var_arg`, required. `lib.rs` dispatches it beside `ChildProbe` (`lib.rs:124`): before any subscriber,
    keyring, store or cache. `main.rs`: `sentry_options` (`:65-71`) and `teardown_grace` (`:37-43`, zero grace)
    treat it as they treat `Mcp`; `exit_code` maps `TargetSessionExit(u8)` to its code and `body` prints nothing for
    it (the agent's own stderr already said why); `main`'s exit-code doc (`:9-16`) names it.
  - The body is `#[cfg(unix)]` (symlinks, signals); off unix the verb exits 126 with `htui-exec: target-session
    runs on Linux only`. The memfd path is `#[cfg(target_os = "linux")]`; other unix builds take the file.
  - Steps:
    1. fd 0 duplicated (`std::io::stdin().as_fd().try_clone_to_owned()` → `File`: no buffering, no `unsafe`); the
       preamble read with `StdinPreamble::read_from` on the blocking pool; a refusal exits 125 with
       `htui-exec: <sentence>` on stderr;
    2. each staged file: `rustix::fs::memfd_create(<file name>, MemfdFlags::CLOEXEC)` (rustix 1.1.4 with `fs` is
       already a unix dependency of `htui`; `CLOEXEC`, so the agent does not inherit it), the text written, the
       `OwnedFd` held until the agent ends, and `there` made a symlink to `/proc/<own pid>/fd/<n>` (missing
       directories made `0700`). If `memfd_create` fails, `there` is a regular file written `0600`. Under `testkit`
       the helper's own `HTUI_TEST_NO_MEMFD=1` forces the file, so tests reach the fallback;
    3. the link: a symlink at `<address>.<pid>.tmp` renamed over `address`;
    4. `SIGINT` and `SIGTERM` held by the helper's own `tokio::signal::unix::signal` listeners (never `SIG_IGN`,
       which a child inherits), mirroring the private `Interrupts` (`editor.rs:561`, which holds SIGINT/SIGQUIT and
       is not reused), so a group signal reaches the agent and the helper outlives it;
    5. the agent spawned with stdio inherited, the environment = this process's (the remote login's) minus `unset`
       minus `HTUI_OWN_ENV`, plus `env`; `NotFound` exits 127 with `htui-exec: <prog>: not found`, any other spawn
       error 126;
    6. on its exit: the staged links (or fallback files) and the directories it made removed, the memfds closed,
       `<tok>.sock` removed; `<sid>.addr` is **never** removed (sids are not reused; release removes the dir); exit
       with the agent's code, or 128 + signal.
  - Nothing is written to stdout, ever: stdout is the agent's protocol.
- **P27 — stops and the live-token sweep** (`ssh/launch.rs`).
  - `LiveTokens` = `Mutex<BTreeMap<RunId, BTreeSet<String>>>`, one `Arc` shared by `SshHost` and every launcher it
    makes. `SshLauncher::wrap` adds each token it mints (sessions, `command_run`, `is_dir`); `impl Drop for
    SshRemote` removes it. A token is live while the `Spawned` holding its remote lives, so a dropped link,
    `ChildGuard::release` (drops the child without `RemoteStop::kill`) and a restart all leave it dead.
  - `SshRemote { cli, dest, run, token, dir, socket: Option<String>, tokens: Arc<LiveTokens> }` implements
    `RemoteStop`, each exec through the master with `exec_argv(dest, &[], cmd)` under `KILL_TIMEOUT`, as
    `SshChannel::kill` (`ssh/channel.rs:198`):
    - `signal(sig)`: `sh -c <SSH_SIGNAL_SCRIPT> htui-signal <tok> <INT|TERM> <dir>`. The script refuses a pid file
      that is a symlink or not the user's, a value that is not digits or is 0 or 1 (`KILL_SCRIPT`'s rules), and
      answers 0 when there is no pid;
    - `kill()`: `sh -c <KILL_SCRIPT> htui-kill <tok> <dir>; s=$?; rm -f -- <socket>; exit $s`. A failed kill
      warns; nothing is recorded (the next open's sweep catches it).
  - **The rule (replaces "orphans"):** every `open` of a run runs `RUN_SWEEP_SCRIPT` over `.htui` (the engine opens
    before each session: `open_for_session`, `engine/target.rs:1336`). The script first touches `.sweep`, then for
    each `htui-exec-<tok>.pid` not newer than it (`find ! -newer`: a sibling recorded meanwhile is spared) whose
    token is not among its arguments (this run's live tokens, passed as arguments, never spliced into script text)
    runs `KILL_SCRIPT` on the token and `rm -f <dir>/<tok>.sock`. Live fan-out siblings survive; a kill that raced
    the pid file, a dropped link and a previous process's groups do not. In remove mode (release) it kills every
    recorded group, live or not.
  - Spike: SIGKILL of the local client leaves the remote running; these execs are the only kill.
- **P28 — `SshHost` in M2** (`crates/htui-agent/src/ssh/host.rs`).
  - `SshHost::with_sessions(SshSessions { relay: Option<RelaySource>, run_dirs: PathBuf, driver: String })`;
    `driver` is this box's hostname for D1's sentence. Without it M1's behaviour and call sequences are unchanged.
  - New state: `helpers: Mutex<HashMap<TargetId, String>>` (absolute helper per target: `ensure_helper`, `:285`,
    answers the relative `HelperBinary::remote_path()`; absolute = `<home>/` + it), `opened:
    Mutex<HashMap<RunId, Arc<tokio::sync::OnceCell<()>>>>` (first open per run, once, concurrent opens wait),
    `discovered` (runs found on a remote: `RunId → (TargetId, SshDest)`), `tokens: Arc<LiveTokens>`.
  - `host.rs`'s private `exec`/`call`/`resolve_home` (`:491-525`) keep `ChannelError` (they turn it into `String`
    today) so `open` can tell `Unreachable` apart; `ensure_helper`'s public signature stays (`ssh/probe.rs:130`).
  - **`open(binding, run)`, the first time per run in this process** (inside the `OnceCell`):
    1. home (M1's cache);
    2. the P23 home check;
    3. `ensure_helper`, cached per target;
    4. one exec: `mkdir -p htui-runs/<run>/.htui && chmod 700 …`, then P27's sweep;
    5. M1's marker;
    6. once per target per process: a discovery exec listing `htui-runs/*/.htui-run` markers; each whose `server`
       is this server's and whose run is not this one joins `discovered`. The same exec removes `.killed` marks
       older than 60 minutes in M1's `~/.cache/htui/run`;
    7. `<run_dirs>/ssh-<run>` made `0700` here (`private_dir` rules);
    8. the run remembered (M1).
  - **`open` again** (every later session): one exec that re-makes `.htui` and runs P27's sweep.
  - **Not reachable from here (D1):** every `ChannelError::Unreachable(why)` from an exec of `open` (host key
    unknown or changed, auth refused, unreachable, link lost) is answered as
    `target_unreachable_from(&self.driver, &why)`. The engine wraps it as `prepare could not reach target \`<name>\`:
    …` (`prepare_refused`, `engine/target.rs:78`) at prepare. Before a session, a refused open is a spawn failure,
    or `IsolateError::Refused` when the walk reads an uncached place (`place_read`, `engine/target.rs:1214-1216`).
  - **`release(run)`** (M1's marker check stays): `RUN_SWEEP_SCRIPT` in remove mode kills every recorded group,
    then `rm -rf htui-runs/<run>`; the local `ssh-<run>` directory goes; the run's live tokens are forgotten. A run
    that is only `discovered` is released the same way.
  - **`held()`** answers remembered ∪ discovered, sorted. The engine's sweep releases the terminal or gone ones
    (`sweep_held_runs`, `engine/target.rs:489`). A run directory left by a crash is therefore removed at the next
    open of a run on the same target from any box of the same server.
- **P29 — production: `KindTargets`** (`crates/htui-orch/src/target/kinds.rs`, new; `pub mod kinds;` in
  `target.rs`).
  - `KindTargets::new(docker: Arc<dyn TargetOps>, ssh: Arc<dyn TargetOps>)` implements `TargetOps`. Every verb
    with a binding (`place`, `place_held`, `clone_path`, … all of them) goes to `ssh` for `TargetKind::Ssh`, to
    `docker` for every other kind (today's behaviour), and records `run → kind`.
  - It overrides `place_held` and `session` explicitly: the default `place_held` calls `self.place` (a place with a
    session: breaks MOD-44 R1 O-M1) and the default `session` answers the stale `place.session`. `session(run,
    place)` goes to the recorded kind; with none recorded it answers `place.session.clone()`.
  - `held()` is the union of both sides, deduped, each run's kind recorded. A per-side warn-once streak keeps MOD-44
    R1 C-M2 (`run_host_sweep`, `crates/htui-worker/src/runtime.rs:2667`; `run_hosts::a_failing_held_warns_once_then_debugs`,
    `tests/it/run_hosts.rs:644`): while the other side answers, a failing side is WARNed on the first failure of its
    streak and DEBUGged after, a success resets it, and the healthy side's runs are answered. Both failing: the
    docker side's `Err`, logged by neither side (the sweep's own streak warns).
  - `release(run)` goes to the recorded kind, else to both (both run, the first error answered), then forgets it.
  - `htui_orch::target::ssh`: `impl RunHost for SshHost` gains `session` (`target/ssh.rs:25`). New
    `SshProductionTargets { box_id, server_id, driver, checkouts, scratch, tools, ssh: SshProgram, helper:
    Option<PathBuf> }` and `production_ssh_targets(parts) -> Arc<dyn TargetOps>`, mirroring `production_targets`
    (`target/docker.rs:124`): `SshHost::on_this_box`, `Cli::locate`, `with_sessions` (relay via `relay_source`,
    `target/docker.rs:69`; run dirs `<scratch>/sessions`), `ssh_targets`. A failure is `UnreachableTargets { why }`
    (`target/docker.rs:157`, reused).
  - `htui-worker` (`crates/htui-worker/src/runtime.rs`): `Shared` gains `ssh: Option<SshProgram>` and
    `ssh_helper: Option<PathBuf>` beside `docker` (`:272`); `RunRuntime::with_ssh_cli(SshCli)`,
    `with_ssh_program(SshProgram)`, `with_ssh_helper(PathBuf)` beside `with_docker_cli` (`:1902`). `singletons`
    (`:605`) reads `host.box_info()` once (its `hostname`, `crates/htui-core/src/model/box_.rs:399`, is `driver`;
    `registered_box`, `:1190`, reads the same row), builds both production targets and stores
    `KindTargets` in `Built::targets`. Docs that say "docker targets" there say "targets".
- **P30 — `ssh` is runnable.** `RUNNABLE_KINDS` (`model/target.rs:54`) is `[Local, Docker, Ssh]` on Linux,
  `[Local]` elsewhere; its doc and `TargetKind::owner`'s doc (`:397-409`) say so (`Ssh`'s owner, read only off
  Linux, stays `MOD-131` until M4 files the D3 follow-up). Tests that used `ssh` as "a kind this build cannot run"
  move to **`enrolled`** (owner `MOD-47`), so M3 does not move them again. The full list is in T6.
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
    (T5) and live (T8).
  - Fake-ssh tests keep `-R` paths short: a tempdir directly under `/tmp` with a one-letter prefix and host `h`,
    so `<home>` stays under P23's 36 bytes.
- **P34 — sentences** (one `pub fn … -> String` each). In `ssh.rs`, all added by T2: `ssh_env_name_refused(name)`,
  `ssh_env_value_refused(name)`, `ssh_env_needs_stdin(dest)`, `ssh_staged_file_refused(path, why)`,
  `ssh_relay_not_open(dest)` ("htui's MCP relay is not open on this box, so the agent on `<dest>` cannot reach
  htui's tools: …"), `ssh_run_path_too_long(dest, home, max)` (names the home and the 36-byte room),
  `ssh_home_refused(dest, home)`, `target_unreachable_from(driver, why)` ("unreachable from `<driver>`: `<why>`").
  In `placement.rs` (T1): the helper's `preamble_refused(why)`. Every name and path is escaped with
  `escape_controls` (`crate::docker::escape_controls`).

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Decorator | `crates/htui-agent/src/docker/launch.rs:47` `DockerLauncher`, `:90` `wrap`, `:162` `DockerRemote` | token per launch, env by name, remote stop by second exec |
| Session place | `crates/htui-agent/src/docker/container.rs:267` `with_sessions`, `:276` `session` | relay view only when the source answers |
| Seam | `crates/htui-agent/src/placement.rs:154` `spawn_session`; `launch.rs:888` `with_remote` | wrap, spawn, attach remote |
| Remote kill | `crates/htui-agent/src/ssh/channel.rs:198` `SshChannel::kill` | base options, no forwards, `KILL_TIMEOUT`, warn |
| Host lifecycle | `crates/htui-agent/src/ssh/host.rs:369` `open`, `:434` `release` | marker check, cached home |
| RunHost + production | `crates/htui-orch/src/target/docker.rs:39`, `:124` `production_targets` | `UnreachableTargets` on failure |
| Worker wiring | `crates/htui-worker/src/runtime.rs:1902` `with_docker_cli`, `:605` `singletons` | `configure()` builders, built at the repo-map rebuild |
| Hidden verb | `crates/htui/src/lib.rs:124` `ChildProbe`; `crates/htui/src/child_probe_cmd.rs`; `crates/htui/tests/it/child_probe_cmd.rs` | before any subscriber; absent from help |
| Held signals | `crates/htui/src/editor.rs:561` `Interrupts` (private, SIGINT/SIGQUIT) | own listeners held, never ignored; mirrored, not reused |
| Fake CLI | `crates/htui-agent/src/ssh/testkit.rs:45` `FAKE_SSH`, `:147` `FakeSsh` | state dir, `calls.log` |
| Placed driver in tests | `crates/htui-orch/tests/it/target_docker.rs:161` `Placing`, `start` `:177` | wraps the launch and runs the client before the scripted session; it runs `wrapped.local` with `tokio::process::Command` and `Stdio::null()`, so the ssh twin calls `placement::spawn_wrapped(wrapped)` instead, for the preamble to cross |
| Relay through a place, live | `crates/htui/tests/it/docker_live.rs:521` | an agent lists the tools through the relay |

## Tasks

Every task's check also runs `cargo fmt -p <crates> -- --check` and both clippy forms on its crates:
`cargo clippy -p <crate> --all-features --all-targets -- -D warnings` and `cargo clippy -p <crate> -- -D warnings`
(memory: `--all-features` hides code dead without `test-support`). Every task touching pub docs runs
`bash scripts/gate.sh --only doc`. Several filters after `cargo test`'s `--` are written `-- a:: b::`.

### T1 — The stdin preamble through the placement seam (foundation)

- **Depends on**: none.
- **Files** (owned):
  - `crates/htui-agent/src/placement.rs`: P20 types and their encode/read, `Wrapped.preamble`, `spawn_wrapped` and
    `spawn_wrapped_within`, `PREAMBLE_WRITE_TIMEOUT`, `spawn_session` through it, `LaunchDecorator::relay_missing`,
    `Hop::wrap`'s `preamble: None`, `preamble_refused`;
  - `crates/htui-agent/src/launch.rs`: `Spawned::write_stdin`;
  - `crates/htui-agent/src/docker/launch.rs`: `preamble: None` (`:133`);
  - `crates/htui-agent/tests/it/placement.rs` (new cases).
- **Add**: P20, P21 (without the engine line and the `PlacedShell` assert, which are T4's).
- **Tests first**:
  - encode then `read_from` round-trips env values holding newlines, `=`, quotes and non-ASCII, `unset`, files and
    the link;
  - `read_from` over a reader that counts reads leaves every byte after the preamble unread (a header and payload
    followed by `REST`: a second read answers `REST`);
  - refusals: another version, `len` over `PREAMBLE_MAX`, a header over 64 bytes, a short payload, bad JSON, each
    with its sentence; `encode` over a staged file past `STAGED_MAX` is `InvalidData`;
  - `Debug` of a preamble holds no value and no file text;
  - `spawn_wrapped` with a preamble: a `sh -c` child that reads the header line and `len` bytes and echoes the rest
    of its stdin sees the preamble first and then the bytes the test writes after; a child that exits at once is not
    an error (`BrokenPipe`);
  - order: a preamble whose `encode` fails (a missing `here` file) answers `DriverError::Spawn` and spawns nothing
    (a child that would touch a file never does);
  - deadline (lib test, `spawn_wrapped_within` with ~1 s): a child that never reads stdin, given a preamble well
    past the pipe buffer (256 KiB), fails with `DriverError::Spawn` within the deadline, its stderr tail in the
    message, and the child is gone;
  - `spawn_session` without a preamble is byte-for-byte today's (the existing `placement` and `docker_launch` cases
    stay green unedited);
  - `relay_missing`'s default is `relay_not_mounted(describe())`.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^placement::/) or test(/^docker_launch::/) or test(/^launch::/) or test(/^cli_driver::/) or test(/^acp_driver::/))'`;
  - `cargo test -p htui-agent --all-features --lib -- placement:: launch::`;
  - fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation).

### T2 — `SshLauncher`, its remote stop, the live tokens and the fakes (foundation)

- **Depends on**: T1.
- **Files** (owned):
  - `crates/htui-agent/src/ssh/launch.rs` (new): `SshLauncher`, `SshRemote` (and its `Drop`), `LiveTokens`,
    `SSH_SESSION_WRAPPER`, `SSH_SIGNAL_SCRIPT`, `RUN_SWEEP_SCRIPT`;
  - `crates/htui-agent/src/ssh.rs`: `pub mod launch;` and all eight P34 `ssh.rs` sentences (`ssh_env_name_refused`,
    `ssh_env_value_refused`, `ssh_env_needs_stdin`, `ssh_staged_file_refused`, `ssh_relay_not_open`,
    `ssh_run_path_too_long`, `ssh_home_refused`, `target_unreachable_from`; T3 uses the last three);
  - `crates/htui-agent/src/ssh/channel.rs`: `ssh_wrapper_tail!()` extracted, `SSH_EXEC_WRAPPER` through it (no
    behaviour change);
  - `crates/htui-agent/src/ssh/cli.rs`: `session_argv`, `SOCKET_PATH_MAX` `pub(crate)`;
  - `crates/htui-agent/src/ssh/testkit.rs`: the fake's existing-path refusal, `FAKE_HELPER`, `write_fake_helper`;
  - `crates/htui-agent/tests/it/ssh_launch.rs` (new) and `tests/it/main.rs`.
- **Add**: P22, P23's naming, P25's staging, P27's `SshRemote`/`LiveTokens` and scripts, P33's fakes, P34's
  `ssh.rs` sentences.
- **Tests first** (fake ssh, fake helper uploaded to the fake home by hand):
  - a session's argv: `-o ControlMaster=no -o ControlPath=none`, one `-R <dir>/<tok>.sock:<relay>`, no `-n`, `--`
    before the host, and a command string `sh -n` accepts; a command's argv: the master options, `-n`, no `-R`;
  - **no value on any argv**: a launch with `SECRET=v4lu3` and a `HTUI_OWN_ENV` name; `calls.log` holds neither
    value, and the preamble file the fake helper wrote holds `SECRET` and not the own name;
  - a session runs in `cwd` on the fake remote with its stdin after the preamble intact (an echo agent); a
    relative `cwd` (`htui-runs/<run>/steps/s`) runs in that directory under the fake home;
  - the session wrapper records the group in `<dir>/htui-exec-<tok>.pid` (under `.htui`, not `SSH_PID_DIR`) while it
    runs; `signal(Interrupt)` reaches it (a `trap` agent writes a file); `kill()` leaves no process of the group
    (`kill -0` on the recorded pgid) and removes `<tok>.sock`;
  - live tokens: `wrap` adds its token to `LiveTokens`; dropping the `SshRemote` (the `Spawned`) removes it; a kill
    that fails (`FakeSsh::unreachable` after the spawn) warns and records nothing;
  - one launcher's second `wrap`, after the first turn's fake client was SIGKILLed and its `Spawned` dropped (the
    remote `sleep` still running), kills that group before the new agent starts; a turn still live is untouched;
  - `RUN_SWEEP_SCRIPT`, run over the fake remote: kills a recorded group whose token is not an argument and removes
    its `.sock`, spares a token passed as an argument and a pid file newer than `.sweep`, refuses a symlinked pid
    file (`KILL_SCRIPT`'s rules); remove mode kills them all;
  - refusals before anything spawns: an env name empty or holding `=`, a value holding NUL (the sentence names the
    variable, not the value), a non-empty env without stdin, staged files over `STAGED_MAX` and a path with `..`;
  - staging: an argument `--mcp-config=<there>/htui-cli-1/mcp.json` with a file under `here` becomes a
    `StagedFile` whose text is the file's;
  - `classify`: the M1 rows hold through the session wrapper (`cannot enter`, `not found`, unreachable, link lost);
  - `SSH_EXEC_WRAPPER` is byte-identical to its M1 text; the `ssh_channel` cases stay green unedited;
  - the fake refuses a `-R` whose remote path exists, and two sessions in a row never collide.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_/) or test(/^placement::/) or test(/^docker_launch::/))'`;
  - fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation).

### T3 — `SshHost` opens, sweeps and releases a run and gives sessions their place

- **Depends on**: T1, T2.
- **Files** (owned):
  - `crates/htui-agent/src/ssh/host.rs`: P24's `session`, P28 entire (`exec`/`call`/`resolve_home` keep
    `ChannelError`; `ensure_helper`'s signature unchanged);
  - `crates/htui-agent/tests/it/ssh_host.rs` (new cases).
- **Add**: P24 (agent side), P28; P23's home check; P27's rule at `open` and `release`.
- **Tests first** (`ssh_host`, fake ssh and fake helper):
  - the first `open`: a long fake home is refused with `ssh_run_path_too_long` and a home holding a space with
    `ssh_home_refused`, nothing made; the helper uploaded once and the launcher's `helper` absolute (`<home>/` +
    `remote_path()`); `.htui` `0700`; a group a "previous process" recorded there (a `sleep` started by hand under
    the session wrapper) killed and its `.sock` removed; the marker written; a second run's marker of this server
    discovered (in `held`), another server's ignored; concurrent first opens sweep once;
  - the live-token rule over the fake: SIGKILL a session's fake client without `kill()`, drop the `Spawned`, `open`
    again → the remote group is gone and its `.sock` too; a second session live at that `open` survives; a
    `kill()` made before the pid file exists, then the next `open`, leaves nothing running;
  - `open` again is one exec;
  - `release` kills a live recorded group, removes the run dir and the local `ssh-<run>`, forgets the run's tokens;
  - `session` mints a new address per call and answers `relay: None` with a warning when the source fails;
  - D1: an unreachable host, an auth refusal and an unknown host key at `open` each answer
    `unreachable from <driver>: …`; the `ssh_probe` cases stay green (`ensure_helper` unchanged).
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_host::/) or test(/^ssh_probe::/) or test(/^ssh_launch::/))'`;
  - fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no (T4's tests drive it end to end).

### T4 — Ssh targets in the engine: `RunHost::session`, `KindTargets`, the relay sentence

- **Depends on**: T1, T2, T3.
- **Files** (owned):
  - `crates/htui-orch/src/target/ssh.rs`: `RunHost::session`, `SshProductionTargets`, `production_ssh_targets`;
  - `crates/htui-orch/src/target/kinds.rs` (new), `crates/htui-orch/src/target.rs` (`pub mod kinds;` and its doc
    line);
  - `crates/htui-orch/src/engine.rs`: the one line at `:11756` (P21);
  - `crates/htui-orch/src/verify.rs`: `PlacedShell`'s `debug_assert!` (`:758`, P21);
  - `crates/htui-orch/tests/it/target_ssh.rs`, `crates/htui-orch/tests/it/target_kinds.rs` (new),
    `crates/htui-orch/tests/it/target_docker.rs` (the relay pin), `crates/htui-orch/tests/it/main.rs`.
- **Add**: P21's engine line and assert, P24's `RunHost::session`, P29 but the worker.
- **Tests first**:
  - `target_docker`, **written and green before the `relay_missing` swap**: a docker place whose relay source fails
    refuses the session with exactly `relay_not_mounted("container htui-run-<run>")` (no test pins it today);
  - `target_ssh`, mirroring `target_docker.rs:1206` with a `Placing` twin that runs the wrapped client through
    `placement::spawn_wrapped` (the docker `Placing`, `:161`, runs `wrapped.local` with `Stdio::null()`): a driven
    run on an ssh target with sessions works two agent steps in worktrees under `<home>/htui-runs/<run>/steps/…` on
    the fake remote; each session's spec has the place `<host> over ssh`, htui's server relayed to the uploaded
    helper and a `.addr` under `.htui` (counting `.addr` paths includes `place_of`'s unused one, P24); a CLI-style
    argument under `mcp_dir.there` crosses as a staged file; `command_run` runs through the same decorator; the run
    parks at `collect branch`, collects, and at its end the remote run dir, every `.sock` and the local dir are gone;
    cancelling a run mid-step kills the remote group and removes the run dir;
  - `target_ssh`, restart: a fresh `SshHost` meets a run whose prepare is `Done`; the place hands a relative `cwd`
    and the session starts in `<home>/htui-runs/<run>/steps/…`;
  - `target_ssh`, D1: a run started from a second box on a target bound by the first is driven by the second
    (`executing_box_id`); a target whose host refuses this box's key (`FakeSsh` auth refusal) fails prepare with
    `prepare could not reach target \`<name>\`: unreachable from <driver>: …`;
  - `target_kinds`: ssh bindings reach the ssh side and every other kind the docker side, `place`, `place_held` and
    `clone_path` recording the kind; `place_held` never makes a session (the side's own `place_held` runs);
    `held` is the deduped union with kinds recorded; `release` of a recorded run goes to one side, of an unknown run
    to both; `session` follows the recorded kind and, with none, answers `place.session`; a failing docker side
    answers `Ok(ssh's runs)` and, on its second call, logs no WARN (a success then a failure WARNs again); both
    failing answers `Err`;
  - `production_ssh_targets` with a missing ssh program answers `UnreachableTargets` naming `no_ssh_cli`.
- **Check**:
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^target_ssh::/) or test(/^target_kinds::/) or test(/^target_docker::/) or test(/^target_ops::/) or test(/^target_run::/))'`;
  - `cargo test -p htui-orch --all-features --lib -- verify::`;
  - fmt and clippy on `htui-orch`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T5 — The helper verb `htui target-session`

- **Depends on**: T1 (T2's fakes and T3's `ensure_helper` for the over-ssh case).
- **Files** (owned):
  - `crates/htui/src/target_session_cmd.rs` (new), `crates/htui/src/lib.rs` (module and dispatch),
    `crates/htui/src/cli.rs` (`Command::TargetSession`), `crates/htui/src/main.rs` (`sentry_options`,
    `teardown_grace`, `exit_code`, `body`, `main`'s exit-code doc `:9-16`, the sentry test
    `child_probe_and_mcp_skip_sentry` at `:296`, and `only_mcp_skips_the_teardown_grace` at `:284`, renamed for
    both verbs and asserting `grace(&["htui","target-session","--","true"]) == Duration::ZERO`);
  - `crates/htui/tests/it/target_session_cmd.rs` (new), `crates/htui/tests/it/ssh_session.rs` (new) and
    `crates/htui/tests/it/main.rs`.
  - No `Cargo.toml` change: `rustix` 1.1.4 with `fs` is already in `htui`'s `[target.'cfg(unix)'.dependencies]`,
    and `rustix::fs::memfd_create` (`src/fs/memfd_create.rs:20`, `linux_kernel`) is in the locked version.
- **Add**: P26.
- **Tests first** (`CARGO_BIN_EXE_htui`):
  - direct (`target_session_cmd`): a preamble then stdin bytes; the agent (`sh -c`) sees `env`'s values, not the
    `unset` names, not an `HTUI_OWN_ENV` name planted in the helper's own environment, and the stdin bytes after
    the preamble; its exit code passes through (0, 3, and 128+15 for a `TERM`ed agent); a staged file: while the
    agent runs, `there` is a symlink to `/proc/<helper pid>/fd/<n>`, the agent `cat`s the text through it, no
    regular file under the run dir holds the text, and the agent's own `/proc/self/fd` has no memfd; after, the link
    and its directories are gone; with `HTUI_TEST_NO_MEMFD=1` the file is `0600` while the agent runs and gone
    after; the link points at the socket while the agent runs and `<sid>.addr` is still there after; nothing but the
    agent's own output reaches stdout; a bad preamble exits 125 with `htui-exec:`; a missing program exits 127 with
    `htui-exec: <prog>: not found`; `SIGINT` to the group reaches the agent and the helper still cleans up; the verb
    is absent from `--help`;
  - over the fake ssh (`ssh_session`): an `SshLauncher` session whose helper is this build, uploaded by
    `SshHost::ensure_helper`, runs an agent that prints its env; a real `McpHost` relay: an agent on the fake remote
    runs `<helper> mcp` with the relayed spec's env and lists htui's tools through `<sid>.addr` → `<tok>.sock` →
    the fake's `-R` link → this box's listener; a second process of the same session re-points the link and lists
    again.
- **Check**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^target_session_cmd::/) or test(/^ssh_session::/) or test(/^child_probe_cmd::/))'`;
  - `cargo test -p htui --all-features --bin htui`;
  - fmt and clippy on `htui`.
- **Verifier**: no.

### T6 — `ssh` runnable: the kind and every pin it moves

- **Depends on**: T1–T5.
- **Files** (owned):
  - `crates/htui-core/src/model/target.rs`: `RUNNABLE_KINDS` and its doc, `owner`'s doc (`:397-409`); pins:
    `every_kind_but_local_and_linux_docker_is_planned_in_this_build` (`:839`, renamed for ssh, `Ssh` runs on Linux:
    unbound `Unprepared`, bound and probed `Ready`) and the planned list of `run_start_refusal_follows_its_order`
    (`:1249-1262`: `Ssh` leaves the Linux list);
  - `crates/htui-core/src/store/conformance.rs` (htui-core): `create_target_round_trips_every_kind_but_local`
    (`fn :51744`; its doc `:51739-51743` and the `want` at `:51787-51791`: `Ssh` is `Unprepared` on Linux);
  - `crates/htui-orch/src/engine.rs` tests only: `a_target_refusal_comes_before_the_tags_and_rung_four` (`:22429`)
    and `enqueue_refuses_a_target_this_build_cannot_run` (`:22492`) move to an `enrolled` target (owner `MOD-47`,
    sentences `target dev enrolled is enrolled, which this build cannot run yet; MOD-47 brings it; chosen by its
    project`); the `Engine` doc at `:639`. `a_target_refusal_writes_nothing_over_a_live_run` (`:22576`) builds its
    refusal by hand and stays;
  - `crates/htui/src/target_settings.rs`: `why` (`:150-178`) gives an unbound ssh target its own sentence,
    `no box yet · <p> probes it` (docker keeps `no container box yet`), its doc (`:150-160`) and `check_add_ssh`'s
    doc (`:488-492`);
  - `crates/htui/src/ui/tabs/settings/targets.rs`: `ssh_rows`' doc (`:1267-1269`); the `probe error` condition
    (`:1292-1294`) stays `Planned`-only (off Linux), since a runnable ssh target with a probe error is `Unreachable`
    and its `why` already shows the error's first line;
  - `crates/htui/src/workspace_setup.rs` test `target_choices_list_live_targets_and_mark_planned_kinds`
    (`:2483`, the `ssh` "builder" becomes `enrolled`);
  - `crates/htui/tests/it/workspaces_manage.rs` `a_planned_target_cannot_be_chosen` (`:630`, `enrolled`, `planned ·
    MOD-47`, `builder runs once MOD-47 lands`);
  - `crates/htui/tests/it/target_settings.rs`: `why_covers_each_branch` (`:354-357`, `enrolled`; an unbound ssh
    branch), `an_ssh_add_stores_the_locator_unbound_and_planned` (`:667-692`, renamed; `unprepared` and its why),
    `ssh_never_probed` and the other ssh section cases (`:1679-1693` and siblings: status and why lines),
    `ssh_probe_error_and_an_unknown_prober` (`:1804`; its assertion `:1822-1825` moves from the `probe error` row to
    `status unreachable` and `why devbox cannot be reached over ssh: no route`);
  - `crates/htui/tests/it/snapshots/it__target_settings__section__ssh_{never_probed,probe_error,probed,retire_unbound}.snap`
    (move: status, why, and the list row `devbox  ssh  planned`, whose status width changes; `ssh_probe_error` also
    loses its `probe error` row);
  - `crates/htui/tests/it/ssh_probe.rs` (`:356`, `:429`: `Ready` after a good probe on Linux);
  - `crates/htui/tests/it/ssh_live.rs`: `:101` (the M1 live probe's `Planned` becomes `Ready`) and the doc at
    `:52`; T8 owns the file's new cases, so T6 edits these two places only;
- **Add**: P30.
- **Tests first**:
  - model: an ssh target is runnable on Linux; `run_start_refusal` on an ssh target never probed is
    `NotReady { Unprepared }` and on a probed one `None`;
  - every pin above.
- **Find the rest**: `TargetKind::Ssh` in tests that mean "not runnable", and `MOD-131 lands`, across
  `crates/*/tests` and `#[cfg(test)]` modules; each one found and not listed here is named in the task report.
- **Check**:
  - `cargo nextest run -p htui-core --all-features`;
  - when `HTUI_TEST_DATABASE_URL` is set (source `.env`):
    `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'`;
  - `cargo nextest run -p htui-orch --all-features -E 'test(/a_target_refusal_|enqueue_refuses_a_target/) or (binary(it) and test(/^target_/))'`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^target_settings::/) or test(/^ssh_probe::/) or test(/^workspaces_manage::/))'`;
  - `cargo test -p htui --all-features --lib -- workspace_setup:: target_settings::`;
  - `cargo insta test -p htui --all-features --test it -- target_settings::`, then
    `cargo insta pending-snapshots -p htui` (review each; no `--unreferenced reject` on a filtered run);
  - `cargo check --workspace --all-features --tests`;
  - fmt and clippy on `htui-core`, `htui-orch`, `htui`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T7 — Production: `KindTargets` in the worker; the ssh doc

- **Depends on**: T1–T6 (T4's `KindTargets` and `production_ssh_targets`; T6's runnable `ssh`).
- **Files** (owned):
  - `crates/htui-worker/src/runtime.rs`: P29's wiring; `crates/htui-worker/tests/it/run_hosts.rs` (new cases);
  - `docs/htui-ssh.md`: runs arrive (what a run does on the remote, `.htui`, the 36-byte home and its `:`/space
    rule, the CLI config in a memfd, what is left after a crash and when it is swept, one connection and handshake
    per session and per CLI turn, the new sentences), the "planned" paragraph removed.
- **Add**: P29's worker wiring; the doc for P22's cost, P23, P25, P27 and P34.
- **Tests first**:
  - worker (`run_hosts`, mirroring `production_parts_build_docker_targets_and_the_sweep_releases_a_terminal_run`,
    `:206-244`): production parts with `with_ssh_cli(fake)` and `with_ssh_helper(fake helper)` build `KindTargets`;
    a driven ssh run's remote directory is held and the sweep releases it once the run is terminal; a docker run in
    the same worker still goes to the fake docker; a box with neither CLI answers the docker and ssh refusals per
    kind; `a_failing_held_warns_once_then_debugs` (`:644`) stays green;
- **Check**:
  - `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^run_hosts::/)'`;
  - `cargo check --workspace --all-features --tests`;
  - fmt and clippy on `htui-worker`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T8 — Live ssh cases

- **Depends on**: T1–T7.
- **Files** (owned): `crates/htui-agent/tests/it/ssh_live.rs`, `crates/htui-orch/tests/it/ssh_live.rs`,
  `crates/htui/tests/it/ssh_live.rs` (new cases; M1's module lock and `Sshd` fixture reused). `.config/nextest.toml`
  is unchanged (`live-ssh` already filters `binary(it) and test(/^ssh_live::/)`, `:50-52`).
- **Cases** (all `#[ignore]`, `ONE_AT_A_TIME`):
  - agent: a session's group dies by `kill()`; SIGKILL of the local client leaves the agent running, and the run's
    next `open` kills it and leaves no socket file under `.htui` (the live-token sweep); a session's forward and its
    `<tok>.sock` are gone after the session, and no listener stays on the master (the P22 claim: compare with a
    forward made through the master); two sessions in a row on one run never collide (the length refusal is T3's,
    over the fake: a real sshd's home is the test user's own); one session's connect time is logged beside one exec
    through the master (P22's cost, recorded in the task report);
  - htui (`with_ssh_helper(CARGO_BIN_EXE_htui)`): an agent on the remote lists htui's tools through the forwarded
    relay (mirroring `docker_live.rs:521`); a mismatched `RELAY_VERSION` exits 3 as today (`docker_live.rs:613`); a
    run secret and the relay token are in the agent's environment or its memfd config and not in `ps -o args` of any
    remote process, any file under the remote home, or the local `ssh` argv; a staged config read through its
    `/proc/<pid>/fd/<n>` link by `cat` gives the text;
  - orch: prepare, two agent steps (the fake helper script, so this module needs no htui binary), collect and
    release over real ssh, and afterwards no process of the run and no socket under `.htui`.
- **Run in the sandbox** (`/tmp/sshdeb` is wiped by restarts; the fetch runs in a subshell so cargo runs from the
  repo):
  ```bash
  (mkdir -p /tmp/sshdeb && cd /tmp/sshdeb && for u in \
    pool/main/o/openssh/openssh-client_9.6p1-3ubuntu13.20_amd64.deb \
    pool/main/o/openssh/openssh-server_9.6p1-3ubuntu13.20_amd64.deb \
    pool/main/t/tcp-wrappers/libwrap0_7.6.q-33_amd64.deb; do curl -fsSO "http://archive.ubuntu.com/ubuntu/$u"; done \
    && for d in *.deb; do dpkg-deb -x "$d" root; done)
  PATH=/tmp/sshdeb/root/usr/bin:$PATH HTUI_TEST_SSHD=/tmp/sshdeb/root/usr/sbin/sshd \
    LD_LIBRARY_PATH=/tmp/sshdeb/root/usr/lib/x86_64-linux-gnu \
    cargo nextest run --workspace --all-features --run-ignored only -E 'binary(it) and test(/^ssh_live::/)'
  ```
  The versions are the spike's (`.claude/prds/mod-131-spike/spike.sh:4`; reachable 2026-11-25: client 908,792 B,
  server 511,546 B, libwrap0 47,874 B, `OpenSSH_9.6p1 Ubuntu-3ubuntu13.20`); pick the current noble ones from the
  pool listing if they moved. `LD_LIBRARY_PATH` is libwrap's only. Kill any sshd a failed case leaves.
- **Owed on the host**: the same `ssh_live` set against the system OpenSSH (no `PATH`/`HTUI_TEST_SSHD`
  overrides); a real CLI (claude) on an ssh target reading its `--mcp-config` through the `/proc/<pid>/fd/<n>` link
  (OQ-1: if it cannot, the file fallback becomes the default); a real CLI and ACP agent on an ssh target end to end
  from the TUI.
- **Check**: the command above; `cargo nextest show-config test-groups --all-features` lists `live-ssh`.
- **Verifier**: no.

## Lane

One serial lane on `hr/MOD-131`: T1 → T2 → T3 → T4 → T5 → T6 → T7 → T8. T5 needs only T1–T3 and touches only `htui`
files, but one checkout keeps it serial. Verifiers: T1, T2 (foundations). Every other task goes to the gate and the
review.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-agent/src/placement.rs`, `launch.rs`, `docker/launch.rs`, `tests/it/placement.rs` | UPDATE | T1 |
| `crates/htui-agent/src/ssh/launch.rs`, `tests/it/ssh_launch.rs` | CREATE | T2 |
| `crates/htui-agent/src/ssh.rs`, `ssh/{channel,cli,testkit}.rs`, `tests/it/main.rs` | UPDATE | T2 |
| `crates/htui-agent/src/ssh/host.rs`, `tests/it/ssh_host.rs` | UPDATE | T3 |
| `crates/htui-orch/src/target/kinds.rs`, `tests/it/target_kinds.rs` | CREATE | T4 |
| `crates/htui-orch/src/target/ssh.rs`, `target.rs`, `engine.rs` (`:11756`), `verify.rs` (`:758`), `tests/it/{target_ssh,target_docker,main}.rs` | UPDATE | T4 |
| `crates/htui/src/target_session_cmd.rs`, `tests/it/{target_session_cmd,ssh_session}.rs` | CREATE | T5 |
| `crates/htui/src/{lib,cli,main}.rs`, `tests/it/main.rs` | UPDATE | T5 |
| `crates/htui-core/src/model/target.rs`, `store/conformance.rs` | UPDATE | T6 |
| `crates/htui-orch/src/engine.rs` (tests, doc) | UPDATE | T6 |
| `crates/htui-worker/src/runtime.rs`, `tests/it/run_hosts.rs` | UPDATE | T7 |
| `crates/htui/src/target_settings.rs`, `src/ui/tabs/settings/targets.rs` | UPDATE | T6 |
| `crates/htui/src/workspace_setup.rs` (test), `tests/it/{workspaces_manage,target_settings,ssh_probe}.rs`, four `target_settings` snapshots | UPDATE | T6 |
| `crates/htui/tests/it/ssh_live.rs` | UPDATE | T6 (`:52`, `:101`), T8 |
| `docs/htui-ssh.md` | UPDATE | T7 |
| `crates/htui-agent/tests/it/ssh_live.rs`, `crates/htui-orch/tests/it/ssh_live.rs` | UPDATE | T8 |

No migration: nothing new is stored (the run's remote paths are derived from the run id and the cached home; the
store pins do not move). No `Cargo.toml` change (`rustix` `fs` is already a unix dependency of `htui`).

## Verified claims

Fact-check 2026-11-25 against `8cd8423d`: three read-only slices (htui-agent; htui-orch + htui-worker;
htui-core/store/htui/live) and one code-architect review. Record: `.claude/plans/mod-131-m2-agents-run-over-ssh.factcheck.md`.
Every amendment below is folded into the sections above. The claim column names tasks as first planned, before
the splits (old T3 → T3 agent + T4 orch; old T4 → T5; old T5 → T6 runnable + T7 production; old T6 → T8).

| claim | verdict | evidence |
|---|---|---|
| OQ-1 default: the CLI config a `0600` file for the agent's life | answered → amended | maintainer 2026-11-25: memfd held by the helper, `/proc/<pid>/fd/<n>` symlink, file only as fallback; the token is in every CLI session's config (OQ-1, P25, P26 step 2) |
| P22: `ssh_pid_line!()`/`ssh_exit_line!()` passed to `wrapper_tail!` | falsified → amended | `wrapper_tail!`'s arm is `($pid:literal, $end:literal)` (`docker.rs:36-50`); a macro call fails `no rules expected`. One zero-arg `ssh_wrapper_tail!()` in `ssh/channel.rs` (P22, T2) |
| Patterns/T3: `Placing` runs the client through `spawn_wrapped` | falsified → amended | `target_docker.rs:161` (`start` `:177`) runs `wrapped.local` with `tokio::process::Command` and `Stdio::null()`; the ssh twin calls `placement::spawn_wrapped` (Patterns, T4) |
| R-SEC-2: `ssh/cli.rs:207` keeps `HTUI_OWN_ENV` off the session client | falsified → amended | `spawn_supervised` strips them (`launch.rs:1407`); `cli.rs:207` covers channel execs only (D table) |
| P28: `SshHost::open` sees `ChannelError::Unreachable` | falsified → amended | `host.rs`'s `exec`/`call`/`resolve_home` turn it into `String`; T3 keeps `ChannelError` inside `host.rs`, `ensure_helper`'s signature stays (`ssh/probe.rs:130`) |
| P24/P28: `ensure_helper` answers the absolute helper | falsified → amended | it answers the relative `HelperBinary::remote_path()`; absolute = `<home>/` + it (P28, T3 test) |
| P34 sentences owned by whoever uses them | falsified → amended | the `ssh.rs` sentences (incl. `ssh_run_path_too_long`, `target_unreachable_from`, used by T3) are all named in T2's files |
| P21: spawn, write the preamble, then `with_remote` | falsified → amended | order is `encode` (blocking pool) → `launch::spawn` → `with_remote` → `write_stdin`; a refused preamble spawns nothing; a write failure drops a `Spawned` holding its remote kill (P21, T1 test) |
| P22: `cwd` is always absolute | falsified → amended | a run past prepare re-places without opening (`prepare_stage` early return `engine/target.rs:243`; `place_read` `:1198-1218`; `ssh_targets`' empty root until `home_of` is cached), so `ChannelIsolator` hands a relative step path. Fix (b): `wrap` accepts a cwd relative to the login directory (P22; T2, T4 tests) |
| T3: the docker missing-relay sentence is already pinned | falsified → amended | no test pins `relay_not_mounted`'s text; T4 adds the `target_docker` pin before the swap |
| P29: `KindTargets::held` keeps one side's answer, warning on the other | falsified → amended | it would WARN on every sweep, breaking MOD-44 R1 C-M2 (`run_host_sweep` `runtime.rs:2667`, `run_hosts::a_failing_held_warns_once_then_debugs` `:644`); per-side warn-once streak (P29, T4 test) |
| P29: `KindTargets` routes the verbs, defaults the rest | falsified → amended | default `place_held` calls `self.place` (breaks MOD-44 R1 O-M1) and default `session` answers the stale `place.session`; both overridden, the kind recorded from every binding verb, `held()` deduped (P29, T4 tests) |
| P24: each `session` call is one engine session | falsified → amended | `ChannelTargets::place_of` mints one unused session id when it first makes a run's place (P24, T4 test note) |
| P28: a refused open before a session is a spawn failure | falsified → amended | or `IsolateError::Refused` when the walk reads an uncached place (`place_read` `:1214-1216`) (P28) |
| T5: the target_settings pins listed are all that move | falsified → amended | `ssh_probe_error_and_an_unknown_prober` (`:1804`, assert `:1822-1825`) reads the `probe error` row, shown only while `Planned` (`targets.rs:1292-1294`); assertion moved to `status`/`why`, condition kept, `ssh_probe_error` snapshot loses the row (T6) |
| T5 owned files complete | falsified → amended | adds `ui/tabs/settings/targets.rs` (doc `:1267-1269`) and `target_settings.rs` (`why` `:150-178` said `no container box yet` for ssh → `no box yet`; doc `:150-160`; `check_add_ssh` doc `:488-492`) (T6, Files to change) |
| T5: no doc names ssh as planned elsewhere | falsified → amended | `conformance.rs:51739-51743` (test doc) and `htui/tests/it/ssh_live.rs:52` (T6) |
| T5 check: `cargo insta test … --unreferenced reject` limited to a module | falsified → amended | filtered run: `cargo insta test -p htui --all-features --test it -- target_settings::` then `cargo insta pending-snapshots -p htui`; Pg conformance run added; list rows `devbox  ssh  planned` move too (T6) |
| T4: `main.rs` tests to touch are the sentry one | falsified → amended | `only_mcp_skips_the_teardown_grace` (`:284`) renamed with a `target-session` zero-grace assertion; `main`'s exit-code doc `:9-16` (T5) |
| P26 step 4: hold signals "as `Interrupts` holds them" | falsified → amended | `Interrupts` (`editor.rs:561`) is private and holds SIGINT/SIGQUIT; the helper holds SIGINT/SIGTERM with its own `tokio::signal::unix` listeners (P26) |
| T6 recipe and filter | falsified → amended | `cd` left cargo in `/tmp/sshdeb` → subshell; filter `binary(it) and test(/^ssh_live::/)`; `spike.sh:4`; fetch re-verified 2026-11-25 (T8) |
| Line numbers | stale → updated | `target.rs` owner doc `:397-409`, `every_kind_…` `:839`; `editor.rs` `:561`; `verify.rs` `PlacedShell` `:746`/`spawn` `:758`; `engine.rs` relayed `:11751-11760`; `htui-mcp/src/host.rs` `relayed` `:534`; `runtime.rs` `singletons` `:605`; `run_hosts.rs` `:206-244`; `target_docker.rs` `Placing` `:161`; nextest `live-ssh` `:50-52`; `box_.rs` `hostname` `:399`; `conformance.rs` is htui-core's, `fn :51744` |
| P27: orphans = tokens whose kill failed | architect MUST → amended | misses a dropped link (`ChildGuard::release` drops without `RemoteStop::kill`), a kill racing the pid file, and would kill live fan-out siblings; replaced by the live-token rule (P27; T2, T3 tests) |
| Architect SHOULD/COULD deltas | taken → amended | CLI turns kill earlier dead tokens (P22); sweep removes killed sockets (P27, T8); helper never removes `<sid>.addr` (P26 step 6, Risk row dropped); preamble write deadline (P21, T1); one handshake per session documented and timed (P22, T7, T8); D1 covers host key/auth refusals (D table, P28, T4 auth test); NUL value refused (P22); `PlacedShell` `debug_assert!` (P21, T4); `:`/whitespace home refused (P23) |
| htui-agent seam citations | verified | `Wrapped` and its three constructions (`placement.rs:46`, `:327`, `:409`, `docker/launch.rs:133`), `spawn_session` (`:154`), `take_stdin` (`launch.rs:894`), `with_remote` (`:888`), `stderr_tail`/`kill_tree`, `Compat::get_mut` (tokio-util 0.7.19, compile probe), `KILL_SCRIPT`/`KILL_TIMEOUT` (`target_channel/remote.rs:54`), `RelaySource` (`docker/container.rs:54`), `SshCli` options (`BASE_OPTIONS` `cli.rs:21`, `ConnectTimeout=15`), `classify_exec` maps host key/auth/unreachable to `Unreachable` (`cli.rs:378`), `SOCKET_PATH_MAX` 107 and socket arithmetic (home ≤ 36 B), `FAKE_SSH`/`FakeSsh` |
| htui-orch / htui-worker citations | verified | `drive_once` reads the session once after `open_for_session` (`engine.rs:11603`, `engine/target.rs:1336`), the relay call `engine.rs:11756`, `prepare_refused` (`engine/target.rs:78`), `sweep_held_runs` (`:489`), `production_targets`/`relay_source`/`UnreachableTargets` (`target/docker.rs:124`, `:69`, `:157`), `RunHost for SshHost` (`target/ssh.rs:25`), `Shared.docker` (`runtime.rs:272`), `with_docker_cli` (`:1902`), `registered_box` (`:1190`), the engine refusal tests (`:22429`, `:22492`, `:22576`) and `Engine` doc (`:639`) |
| htui-core / store / htui citations | verified | `run_start_refusal` skips machine-not-here for ssh kinds (`model/target.rs:302`), `RUNNABLE_KINDS` (`:54`), `run_start_refusal_follows_its_order` (`:1249-1262`), `ChildProbe` dispatch (`lib.rs:124`), `sentry_options`/`teardown_grace` (`main.rs:65-71`, `:37-43`), the CLI adapter's `mcp_dir` (`cli/mod.rs:705-718`), the four ssh snapshots, `ssh_probe.rs:356`/`:429`, `ssh_live.rs:101`, `workspace_setup.rs:2483`, `workspaces_manage.rs:630` |
| OQ-1's memfd dependency | verified | `rustix` 1.1.4 (only version in `Cargo.lock`), `fs` enabled in `crates/htui/Cargo.toml`'s `[target.'cfg(unix)'.dependencies]` (workspace adds `process`); `rustix::fs::memfd_create(name, MemfdFlags) -> io::Result<OwnedFd>` at `src/fs/memfd_create.rs:20`, gated `linux_kernel`: no `Cargo.toml` change |
| P22 one connection per session, P24, P26 (but step 6), P29 seam, P30–P34, `relay_missing` | accepted (architect) | unchanged |

## Validation

```bash
bash scripts/gate.sh            # main thread, once after the lane
# live, in the sandbox: T8's command; owed again on the host with the system OpenSSH, plus OQ-1's real-CLI check
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A forward a mux client asks for outlives the client on the master | Medium | Sessions run on their own connection (P22); T8 pins the difference live |
| A handshake per session and per CLI turn (a FIDO or confirm key asks every turn) | Certain | Documented in `docs/htui-ssh.md` (T7); T8 times one session connect against one master exec |
| A home over 36 bytes, or holding `:` or whitespace, cannot run (`sun_path`, `-R` spec) | Low | Refused at prepare with the home named (P23); documented |
| A login shell that rewrites stdin before the command (a `.bashrc` that reads it) eats the preamble | Low | The preamble is read by the helper, after the wrapper; M1's canary already refuses non-POSIX shells; the T8 live case runs a real login shell |
| A CLI cannot open its config through `/proc/<pid>/fd/<n>` (it `realpath()`s first) | Low | Host check owed (T8); the `0600` file fallback in the run's `0700` `.htui` becomes the default |
| An agent killed with its helper leaves a staged CLI config on the remote | Low | memfd: only a dangling symlink is left; the fallback file is `0600` in `0700` `.htui` and goes with the run dir at release |
| The sweep kills a fan-out sibling that recorded its pid between the token snapshot and the sweep | Low | Its token is live (added at `wrap`, before its spawn); one recorded after the sweep's `.sweep` mark is spared (P27) |
| A pid reused as a process group id after a crash | Low | Pid files live only while their wrapper runs; `KILL_SCRIPT`'s checks; same exposure as M1 |
| `Kit::driver`'s switched-off check reads this box's agent row, not the remote's (MOD-44 P47's residual) | Certain | Unchanged by design; noted in `docs/htui-ssh.md` |
| A test outside T6's list asserts `ssh` is not runnable | Medium | T6's "find the rest" sweep, then the workspace gate |

## Acceptance

- [ ] T1–T8 complete; verifiers on T1 and T2 clean.
- [ ] The workspace gate green; `ssh_live` green in the sandbox with the extracted OpenSSH.
- [ ] Adapters and agent rows unchanged; no copied wrapper, kill script or relay code.
- [ ] No value on any argv or in any remote file: every CLI session's config, which holds the relay token (and a
      bound server's env), lives in the helper's memfd, a `0600` file only on the fallback (OQ-1); the DSN never on
      the remote.
- [ ] Owed on the host: `ssh_live` with the system OpenSSH, and a real CLI reading its config through the `/proc`
      path (OQ-1).
