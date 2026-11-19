# Plan: MOD-44 M2 — Agents run in the container

**Source PRD**: `.claude/prds/mod-44-container-execution.prd.md`
**Selected Milestone**: 2 — Agents run in the container
**Complexity**: Large
**Status**: planned (2026-11-19). Amended the same day with the maintainer's answers to Q-1 and Q-2: Q-1 is
accepted, and Q-2 widens M2 (below).

**Against what**: M1's plan (`.claude/plans/mod-44-m1-container-channel-and-box.plan.md`) and M1's committed code
as of `6f942eeb`, which holds T1 (`52f9daa8`, `fda655cb`: `target.image_digest`, `record_target_probe`) and T2
(`6f942eeb`).
- **Checked against T2's committed code**: `DockerExec { container, workdir, user, env_names, stdin }` and
  `argv(token, command)`, `EXEC_WRAPPER` (`$0` `htui-exec`, `$1` the token), `KILL_SCRIPT` (`$1` the token),
  `KILL_TIMEOUT`, `DockerChannel::new(cli, container, workdir)`, `DockerCli`, `RUN_ROOT`, `HOME_DIR`,
  `HELPER_PATH`, the `LABEL_*` and `ROLE_*` constants, `run_name`, and `FakeDocker`'s `cmd_exec`.
- **Taken from M1's plan, because T3–T8 are still being built**: `DockerHost`, `ContainerSpec.binds`, `RunHost`,
  `TargetOps::{open, release, held}`, `Engine::sweep_run_hosts` and `docker_targets`. Before each task the
  implementer checks those names against the committed code and adapts this text mechanically. The decisions
  stand.

**Routing**: PRD path, ultracode for implement, in the `hr/MOD-44` sandbox, which has **no `docker` binary**.
Sandbox tests run over the stand-in target with real git, or over M1's fake `docker` CLI. The real-docker cases
are `#[ignore]`d `docker_live` cases owed on the host (T11).

## Maintainer answers and open questions

- **Q-1 — answered 2026-11-19: ACCEPTED.** The CLI transport's `--mcp-config` file is an **accepted exception**
  to the PRD's "never argv or a file" for the token.
  - The file is MOD-79's: `0600`, in an `htui-cli-*` directory of mode `0700`. It is written on **this box**
    inside the run's `0700` directory, which is bind-mounted into the container, and removed when the session
    ends (P25).
  - It is never on an argv and never in the container's volume.
  - The ACP transport needs no exception: its token travels in `session/new`.
- **Q-2 — answered 2026-11-19: WIDEN M2.** A driven run is **not** refused for divided or subgraph phases, and a
  container session gets everything a local one does:
  - `command_run` runs inside the container (P29b);
  - prompt excerpts read the step tree through a private snapshot (P29c). The command-backed code-context
    provider stays local-only (ANA-39 §7.6, MOD-177);
  - the env-file check runs through the channel (P26);
  - capture pins read the clone (P26);
  - in-place phases (`local`, `shared_serialized`) work directly in the run's clone (P26b);
  - divided plans' integrate verbs run in the clone (P26b);
  - subgraph children are driven runs of their own (P30).
  The old P29/P30 refusals and the `TargetRefusal::PhaseNotOnTarget` variant are dropped.
- **Q-3 — answered 2026-11-19: run as worktree (the recommendation below; P26 stands, no refusal variant).** `copy` phases on a driven run.
  - A `copy` tree is a separate copy of the checkout, with its own object store and the checkout's untracked
    files. Its reconcile fetches from the copy.
  - In the container that maps poorly: the clone is a fresh checkout with no untracked state to carry, and a
    tar-pipe copy with the project's `copy_exclude` would be a second copy engine to build and test. So
    `copy` has no clean mapping onto the clone, unlike the in-place modes.
  - **Recommendation:** run a `copy` phase of a driven run as a `worktree` tree in the clone, recording
    `run_step_tree.mode = worktree`, with one item note per run (`copy phases ran as worktrees on target
    <name>`). P26 is written that way.
  - **Alternative:** refuse a driven run with a `copy` phase at run start, which would bring back a
    `TargetRefusal` variant in T8.

PRD open question settled here: how the token reaches the relay (P25).

## Decisions after review

- **O-H2 (2026-11-19 review, R1): promote-to-chat is refused on a driven run.** A chat opens on this box,
  and a driven run's trees and tools are in its place on the target. `command::promote_enabled` answers
  `EngineError::PromoteDriven` for a driven run, whose sentence says the step ran in its run's container and a
  chat with it is not supported yet. Carrying the place into the chat is M3's.

## Summary

1. **A launch decorator per session, carried by the spec.**
   - `SessionSpec.place` names a `LaunchDecorator`, the launch the probe recorded **inside** the target, and the
     mounted directory for a CLI session's MCP config (P19).
   - The ACP and CLI adapters use the recorded launch and spawn through the decorator. `TransportBuilder`,
     `DriverFactory` and every agent row are unchanged (`R-AGT-5`).
2. **`docker exec -i` with per-exec secrets and a remote group stop** (P20–P22).
   - The decorator makes a local `docker exec -i -w <tree> -e NAME… <ctr> sh -c <wrapper> …`. Values live only
     in the docker client's environment.
   - A signal goes to the process group inside the container, and kill-tree kills that group first. Container
     removal at the run's end is the backstop.
3. **The run's steps work in the container's clone** (P26–P28, P31).
   - `TargetOps::place` gives a driven run its own isolator, verifier and tree snapshots.
   - The `ChannelIsolator` runs git through the run's channel on clones read from `run_collect.target_dir`, and
     covers every isolation mode (`copy` per Q-3) and the divided integrate verbs.
   - The engine routes every per-run isolator and verifier call through the place. `land` and memory
     freshness stay on this box.
4. **The relay through one mount per run** (P24, P25).
   - The tool host's socket is per **process** (verified), so the run container bind-mounts this process's
     socket file at `/opt/htui/mcp.sock` when it is created, plus a per-run directory for CLI configs.
   - The session's `McpServerSpec` is rewritten to the mounted helper and socket. A container whose relay mount
     is stale is recreated, and its volume is kept.
5. **Tools inside the container** (P29a–P29c).
   - `command_run` runs through the session's decorator, with output streamed and the remote group killed on
     stop.
   - Excerpts read a private snapshot of the step tree, copied home by one `git archive`.
   - The env-file scan and capture pins run through the channel.
6. **Production** (P32–P34):
   - `docker` joins `RUNNABLE_KINDS`, on Linux only;
   - the run runtime builds the docker `TargetOps` beside its isolator;
   - the sweep calls `sweep_run_hosts`.

## Answers to the five planning questions

| Question | Answer | Where |
|---|---|---|
| 1. Where the agent is spawned; how a session picks the decorator; argv; env; cancel | `launch::spawn` (`launch.rs:1228`) through `spawn_supervised` (`:1315`, process-group leader, `HTUI_OWN_ENV` removed after `.envs`), called from `AcpDriver::io` (`acp/mod.rs:394`) and `CliDriver::io_in` (`cli/mod.rs:675`). The engine sets `spec.place` in `drive_once` (`engine.rs:11440`), where the run is known: `DriverFor` (`engine.rs:382`) is not told the run. `RunSecrets` reach the child as `spec.env`, applied last in each `launch_for` (`acp/mod.rs:334`, `cli/mod.rs:616`); in a container they cross by `-e NAME` only | P19–P22 |
| 2. Worktrees inside the clone | `GixIsolator` resolves checkouts from this box's `repo_box_path` map, built once per repo-map generation (`runtime.rs:531-640`). A driven run gets a `ChannelIsolator` built from its own `run_collect` rows (M1 P18), so concurrent runs on one target never read each other's `repo_box_path`. Collect reads the clone's `htui/run/<run>`, which the steps' reconciles (or in-place commits) advance; `land` reads the collected branch here (MOD-132 OQ-3) | P26–P28 |
| 3. The relay | One listener per `McpHost`, bound at the first `open` (`host.rs:324`; `docs/htui-mcp.md` "The socket"). The container is per run, so the socket **file** is mounted at creation and a container with a stale mount is recreated; `sun_path` is 18 bytes inside. The token goes in `session/new` (ACP) or in MOD-79's file in the mounted per-run directory (CLI, Q-1) | P24, P25 |
| 4. Runnable and production wiring | `RUNNABLE_KINDS` (`model/target.rs:53`); `EngineParts` is built only in `Kit::engine` (`runtime.rs:1378`), which already passes `self.targets.as_deref()`. Production targets come from `Shared::singletons` (`runtime.rs:531`), so `worker_cmd.rs:148` and `run_worker.rs:52` are unchanged. The moved pins are listed in T10 | P32–P34 |
| 5. Admission on the child box | Verified, no change: `enqueue_with` reads tags and candidates on `runs_on(&binding, here)` (`engine.rs:1593-1612`; test `:22161`). M2 adds that the **launch** comes from the child's `agent_box` row too (P19). `Kit::driver`'s switched-off check still reads this box's row (risk) | P19 |

## Shared decisions

Every brief carries this section.

### From the PRD, M1 and their neighbours

| D | What M2 does with it |
|---|---|
| D2 | Each agent session, and each `command_run`, is one `docker exec` into the run's container. Cancel stops its group inside (P20). The container and its volume are removed at the run's end by M1's `release`. |
| D3 | `docker` is runnable on Linux builds only (P34). The relay is a Unix socket (P24). |
| D4 | Logins are the home volume's. A session that is not logged in fails its turn as it would locally. |
| ANA-42 §7.2–§7.4 | A decorator under the adapters (P19), the same relay protocol with the mounted helper (P24), secrets as exec environment by name (P21). |
| ANA-39 §7.6 | The command-backed code-context provider stays local-only. Excerpts in a container use the built-in ranker over a snapshot (P29c). |
| MOD-132 D3, D6 | Lifted for every `ChannelTargets`, the stand-in included: steps work in the target's clone (P28). |
| M1 P2 | A relative path on a channel resolves against the run root (`-w /htui`). `FakeDocker` maps only `-w` (`testkit.rs` `cmd_exec`), so every channel argv here uses **run-root-relative** paths (P26). |
| M1 P3 | `--user <uid>:<gid>` and `HOME=/home/htui` are the container's, so every exec inherits them. |
| M1 P5 | `EXEC_WRAPPER`'s pid file and `KILL_SCRIPT`'s group kill are reused for sessions and commands (P20, P21). |
| M1 P18 | The relay mount goes into `ContainerSpec.binds` at creation; `DockerExec` is reused; clones are read from `run_collect.target_dir`; the worker calls `sweep_run_hosts`. |
| R-AGT-5 | No agent name anywhere. `htui-agent`'s extensibility test also forbids the literal `zeta`. |

### Decisions this plan takes

- **P19 — the seam: `SessionSpec.place`** (new `crates/htui-agent/src/placement.rs`).
  ```rust
  /// Where a session's agent (or a command) runs when it is not this box (ANA-42 §7.2's decorator).
  pub trait LaunchDecorator: Send + Sync + fmt::Debug {
      /// What it runs in, for sentences: `container htui-run-<run>`.
      fn describe(&self) -> String;
      /// `launch` (a program and paths on the target) as this box spawns it, and how to stop it there.
      /// `stdin`: the process reads stdin (a session) or end of file (a command).
      fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped>;
      /// A failure of the transport itself, told from the process's own exit (docker's `classify`).
      fn classify(&self, code: Option<i32>, stderr: &str) -> Option<String> { None }
  }
  pub struct Wrapped { pub local: ResolvedLaunch, pub local_cwd: PathBuf, pub remote: Arc<dyn RemoteStop> }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct MountedDir { pub here: PathBuf, pub there: PathBuf }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RelayView { pub binary: String, pub address: String }
  /// What a target gives a run's sessions (M2's `RunHost::session`).
  #[derive(Clone, Debug)]
  pub struct TargetSession { pub decorator: Arc<dyn LaunchDecorator>, pub mcp_dir: Option<MountedDir>,
                             pub relay: Option<RelayView> }
  /// One session's place: the decorator, the launch recorded on the target box for this agent (D58's
  /// row rules), and the CLI config directory.
  #[derive(Clone, Debug)]
  pub struct SessionPlace { pub decorator: Arc<dyn LaunchDecorator>, pub launch: Option<ResolvedLaunch>,
                            pub mcp_dir: Option<MountedDir> }
  ```
  - `SessionPlace` implements `PartialEq` and `Eq` by hand (`Arc::ptr_eq` on the decorator), because
    `SessionSpec` derives `Eq`. `SessionSpec`'s `Debug` prints `describe()` only.
  - **The adapters.** With `spec.place`, `AcpDriver::launch_for` and `CliDriver::launch_for` start from
    `place.launch`.
    - They never call `launch_from`: its disk check and `tools::resolve` are this box's.
    - Then they apply `spec.env`, the billing strip and `mark_session` as today.
    - `place.launch == None` is `DriverError::Spawn(not_probed_on_target(describe))`.
  - **The spawn.** `io()` / `io_in()` call `wrap(.., true)`, then `launch::spawn(&w.local, &w.local_cwd)`,
    then `.with_remote(w.remote)`.
  - **Why the spec:**
    - `DriverFor` and `SessionKey` carry no run (`engine.rs:261`, `:382`; 24 `SessionKey` literals);
    - the spec is built where the run is known;
    - `IoSource` is unchanged.
  - **The recorded launch** comes from `graphs.agent_boxes(run.target_box_id)`, filtered to the agent, then
    `ProbeSnapshot::from_row(row).filter(|s| s.transport == agent.transport).and_then(|s|
    s.recorded_launch().cloned())`. Those are the row rules of `AcpDriver::from_row_with_probe`
    (`acp/mod.rs:259-273`).
- **P20 — the remote stop on `Spawned`** (`launch.rs`).
  ```rust
  pub trait RemoteStop: Send + Sync + fmt::Debug {
      fn signal(&self, signal: StopSignal) -> DriverFuture<'_, ()>;   // best effort
      fn kill(&self) -> DriverFuture<'_, ()>;                          // best effort, bounded
  }
  impl Spawned { pub fn with_remote(self, remote: Arc<dyn RemoteStop>) -> Self; }
  ```
  - With a remote:
    - **`signal`** sends nothing locally. Killing the client would close the agent's stdin mid-turn. It spawns
      `remote.signal(sig)` on a detached task (`contained::spawn`) and answers `Ok`.
    - **`kill_tree`** awaits `remote.kill()` and then kills the local client. It always runs the remote kill,
      even after the client exited: the wrapper shell can die of `SIGINT` while the agent ignores it.
    - **`start_kill`** (the `ChildGuard` drop) spawns `remote.kill()` when a runtime is current, then calls the
      local `start_kill`.
  - **Why:** `docker exec` does not proxy signals to the exec'd process (ANA-16 §9 risk 4; **unverified
    here**, T11 pins it).
- **P21 — the docker argv** (`docker/launch.rs`, `DockerLauncher`).
  - **The argv.** `wrap` answers `local.command` = the docker program, and `local.args` = `exec [-i] -w <cwd>
    [-e NAME]… <ctr> sh -c "$SESSION_WRAPPER" htui-session <token> <k> <unset₁…unsetₖ> <command> <args…>`.
    - `-i` is given only when `stdin`.
    - It is built with the committed `DockerExec`. That builder fixes `EXEC_WRAPPER`, so `DockerExec` gains a
      `wrapper: &'a str` field, and the channel passes `EXEC_WRAPPER` (one literal site, `channel.rs:110`).
    - There is no `--` after the container, no `-u` and no `-t`.
  - **`-e` names:**
    - they are `launch.env`'s keys minus `HTUI_OWN_ENV`, sorted;
    - an empty name, or one holding `=` or a NUL, is `DriverError::Spawn(env_name_refused)` before anything
      spawns.
  - **Values** live in `local.env`, and `spawn_supervised` applies them and then removes `HTUI_OWN_ENV`. No
    value is ever an argument.
  - **Unset names.** `unset…` are `launch.env_remove` (MOD-97), unset by the wrapper because an image `ENV`
    could set them. `local.env_remove` is empty.
  - **Local cwd.** `local_cwd` is the run's mounted directory (P24), else `std::env::temp_dir()`.
  - **`SESSION_WRAPPER`**:
    ```sh
    t=$1; k=$2; shift 2; while [ "$k" -gt 0 ]; do unset "$1"; shift; k=$((k-1)); done
    p="${TMPDIR:-/tmp}/htui-exec-$t.pid"
    command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
    echo $$ >"$p"; "$@"; s=$?; rm -f "$p"; exit $s
    ```
    It shares the pid file name with `EXEC_WRAPPER`, so `KILL_SCRIPT` kills either.
  - **`DockerRemote`** holds the CLI, the container and the token:
    - `signal` runs `docker exec <ctr> sh -c "$SIGNAL_SCRIPT" htui-signal <token> <INT|TERM>`, which is `p=…;
      [ -f "$p" ] || exit 0; kill -s "$2" -- -"$(cat "$p")"`;
    - `kill` runs `KILL_SCRIPT`;
    - both run under `KILL_TIMEOUT`, and a failure is a `warn`.
  - `DockerLauncher::classify` is `docker::cli::classify`, so a gone container reads as its own sentence.
- **P22 — the environment in the container.**
  - It is exactly:
    - the image's `ENV`;
    - `HOME=/home/htui` and the container's user;
    - the `-e` names: the recorded launch's env, `spec.env` (secrets and MOD-127 presets) and
      `HTUI_SESSION=1`;
    - minus the unset names.
  - Never the DSN or any `HTUI_OWN_ENV` name: they are filtered, and the client never holds them (M1 P7).
  - A `command_run` exec carries **no** `-e`. A local `command_run` gets htui's process environment, which has
    no meaning in the container, so the container's own environment stands in.
  - A value is visible in `/proc/<pid>/environ` of the exec for its life: the PRD's accepted exposure.
- **P23 — ACP's client filesystem is off in a container.**
  - `SessionFs` serves `fs/*` from **this box** (`acp/fs.rs`; `acp/mod.rs:1202`).
  - With `spec.place`, `initialize` advertises `fs.readTextFile` and `fs.writeTextFile` as `false` (`:1213`),
    and `SessionFs` opens no root. The agent edits files itself, inside the container.
  - `DriverCaps.edit_proposals` is unchanged; edit proposals still come from `ToolCallContent::Diff`.
- **P24 — the relay: the process's socket file, mounted per run.**
  - **Verified:** one `Listener` per `McpHost` (`host.rs:324`). Sessions are told apart only by token.
  - **`ToolHost` gains** (`htui-orch/src/tools.rs:607`):
    ```rust
    /// MOD-44: this box's listener address, binding it on first use; `None` for a host with none.
    fn relay_address(&self) -> Result<Option<String>, ToolHostError> { Ok(None) }
    /// MOD-44: `spec` as an agent on a target reaches it: `binary` started, `address` dialled; token unchanged.
    fn relayed(&self, spec: &McpServerSpec, binary: &str, address: &str) -> McpServerSpec { spec.clone() }
    ```
    - `McpHost` implements both (`ENV_ADDR` is its own).
    - `SharedToolHost` (`crates/htui/src/store_worker.rs:4020`) forwards both.
    - `FakeToolHost` records `relayed`.
  - **`DockerHost::with_sessions(SessionMounts { relay: Option<RelaySource>, run_dirs: PathBuf })`**, where
    `RelaySource = Arc<dyn Fn() -> Result<Option<String>, String> + Send + Sync>`.
    - Without it, M1's argv and call sequences are byte-identical, so M1's pins hold.
    - With it, `run_spec` adds:
      - `Bind { source: <host socket>, target: RELAY_SOCKET }`, with `RELAY_SOCKET = "/opt/htui/mcp.sock"` and
        a const assertion `< 108`;
      - `Bind { source: <run_dirs>/htui-run-<run>, target: RUN_DIR }`, with `RUN_DIR = "/opt/htui/run"`;
      - the label `htui.relay=<host socket>`.
  - **`ensure_run`** additionally:
    - creates `htui-run-<run>` with mode `0700`, refused when it is not private;
    - for an existing container, issues one more inspect, `container inspect -f '{{index .Config.Labels
      "htui.relay"}}'`. A mismatch removes the **container only** (`rm -f`; the volume keeps the clone and the
      trees) and creates it again.
  - `remove_run` also removes `htui-run-<run>`.
  - **The helper** is `std::env::current_exe()`, canonicalised. A daemon would resolve `/proc/<pid>/exe` to a
    `(deleted)` path after an upgrade.
  - **The spec.** `drive_once` sets `lease.spec = host.relayed(&lease.spec, HELPER_PATH, RELAY_SOCKET)` when
    `TargetSession.relay` is `Some`. A lease with no relay view fails the step with `relay_not_mounted(target)`.
  - The socket **file** is mounted, not the listener directory, so one run's container sees no other run's
    CLI configs.
- **P25 — the token (Q-1 accepted).**
  - **ACP:** `session/new`'s `mcpServers[].env`, over the exec's stdin, as today.
  - **CLI — the accepted exception:** MOD-79's `0600` file, written by `McpConfigFile::write_in(&mcp_dir.here,
    ..)` into the run's mounted `0700` directory on this box. `argv` names the mapped path under
    `mcp_dir.there`. The guard removes the file when the session ends.
  - The token is never on an argv and never in the container's volume.
- **P26 — trees in the clone: `ChannelIsolator`** (`htui-orch/src/target/isolate.rs`), worktree half (T4).
  - **Construction.** `ChannelIsolator::new(channel, run, root: PathBuf, repos: Vec<PlaceRepo>)`, with
    `pub struct PlaceRepo { pub repo: RepoId, pub name: String, pub clone: String }`.
    - `clone` is `run_collect.target_dir`, relative (`htui-runs/<run>/<repo>`; P18).
    - **Every argv path is run-root-relative.** `root` (`clone_path`'s root, `/htui` for docker or the
      stand-in's home) is joined only for what is recorded and handed to the session: `RunStepTree.path`,
      `Prepared.cwd`.
    - A tree path handed back is mapped to its relative form by stripping `root/`. A path not under `root` is
      `Refused(not_under_root(path))`.
  - **Git argv.** It is `git_in(<rel>, ..)`. A commit or merge adds `-c core.hooksPath=/dev/null -c
    commit.gpgsign=false -c user.name=htui -c user.email=htui@localhost`, the values of `git.rs:163`, since no
    environment travels on a channel.
  - **Process-wide.** `ChannelTargets` keeps one `ChannelIsolator` per run, behind a mutex. `release(run)`
    drops it. That gives the guards GixIsolator's process-wide lifetime (D210: a panicked walk's guards
    outlive it until the sweep's `release`).
  - **Layout.** A `worktree` tree is `htui-runs/<run>/steps/<step>/<repo name>` on `htui/<step>`. The session
    cwd is `steps/<step>`, under the root.
  - **Verbs:**

    | Verb | Answer |
    |---|---|
    | `prepare` (`worktree`) | Per repo: base = `slot.base[repo]` or the clone's `HEAD`; `update-ref refs/htui-base/<step> <base>` in the clone, then `worktree add -b htui/<step> <tree> <base>`. Idempotent: an existing tree reports `refs/htui-base/<step>`, and a gone tree is re-added on its branch without `-b`. Submodules are refused as `real.rs` refuses them |
    | `prepare` (`copy`) | Q-3's recommendation: the `worktree` path, with the row's mode recorded as `worktree` |
    | `capture` | `rev-parse HEAD` against `base_ref`; a gone tree reads its label. A clean, empty `worktree` tree (`status --porcelain` empty, untracked files included) is removed (D27) |
    | `base` | each scope repo's clone `HEAD`. No `PlaceRepo` is `Refused(clone_missing(repo))` |
    | `diff`, `changed_paths` | the range choice of `real.rs` `diff_of`: `diff --stat --patch` / `--name-only --no-renames`, stdout as a tail capped at `git::DIFF_CAP`. A failure degrades to `None` / default |
    | `reconcile_onto` | `onto` must be `None` (`engine.rs:7964`). A `worktree` winner merges `--no-ff --no-edit -m "htui: reconcile <step>"` into the clone's checkout (`htui/run/<run>`, seed). A conflict runs `merge --abort` and answers `Refused(merge_conflict(paths))`. An in-place winner is the identity |
    | `env_files` | One exec: `find <cwd rel> <extra rels> -name .git -prune -o` (plus a `-prune` for each `copy::excludes` entry, as `GixIsolator::env_files` passes them) `\( -iname '.env*' -o -iname .envrc \) -type f -print0`, stdout to a capped file. The names are filtered here by `env_files::is_env_file` and made root-relative with D7's `extra_dirs` prefix. A cut is `truncated: Some(SCAN_CAP)`, and a failure is default (fail open) |
    | `paths_at` | One exec: `git -C <clone> ls-tree -z <commit> -- <paths…>`. A missing commit (`cat-file -e` first) is empty; the order is the request's |
    | `pin_view`, `run_branches`, `land` | never reach a run isolator (P28): `Ok(None)` / `Refused(not_on_target(verb))` |
    | `cleanup` | `Ok(())`: M1's `release` removes the volume next |
  - `crate::isolate::git::{reconcile_message, merge_conflict}` become `pub(crate)`.
- **P26b — in-place modes and the divided integrate in the clone** (T5).
  - **In-place modes.** `local` and `shared_serialized` work **directly in the run's clone**: `RunStepTree.path`
    is the clone, and the steps commit on `htui/run/<run>`. That maps cleanly, because the clone is the run's
    private primary checkout. `ChannelIsolator` ports these verb for verb over the channel:
    - `prepare_in_place` (`real.rs:726`): `local` is refused on a dirty clone; for `shared_serialized` the
      per-repo guard is taken, and a slot resets to its base, refused on a dirty clone (D56, D72);
    - `capture_in_place` (`:1071`): the guard is released at capture, on the error path too;
    - `reset`'s in-place half (`:2454`): all rows are checked first; a moved `shared_serialized` row is labelled
      `htui/<step>` and `reset --hard <base_ref>`; a moved `local` row is `local_moved`;
    - `reacquire` (`:2551`).
  - **Guards.** The guard and the admin lock are `tokio::sync::Mutex`es per repo inside the isolator. They
    cover a run's own concurrent steps (fan-out siblings, divided parts), because nothing else shares the
    clone.
  - **The divided integrate:**
    - `premerge` (`real.rs:1551-1712`) is ported over the channel. Per tree row, in plan order: a part with no
      `after_hash` is `NoCommits`; `merge-base --is-ancestor <tip> HEAD` makes it `Contained`; otherwise it
      merges `--no-ff -m "htui: premerge <part>"`. The first conflict is aborted and reported `Conflicted`, and
      the repo's later parts are `NotAttempted`. In-place trees take the admin lock per part.
    - `unmerged` (`:1713`) is ported: an ancestry check per part, then the path half, comparing `diff
      --name-only <before>..<after>` with `<part before>..<descendant>`, with the `DIFF_CAP` exemptions.
- **P27 — verify commands in the container: `ChannelVerifier`** (`target/verify.rs`, T4).
  - **The command.** `sh -c 'cd -- "$1" || exit 125; exec 2>&1; eval "$2"' htui-verify <cwd rel> <command>`
    through the channel, with the remainder as its timeout and stdout as a tail.
  - **The answer:**
    - exit 0 is `Pass`, and any other exit is `Fail`;
    - 125 with an empty output is `Unavailable(tree_gone)`;
    - a timeout, a zero remainder and a channel error are `Unavailable` with the sentence;
    - `truncated` is `stdout_bytes > OUTPUT_TAIL`.
  - No class semaphore: the container is the run's own.
- **P28 — the engine's route: `TargetOps::place`** (`target/ops.rs`).
  ```rust
  pub struct RunPlace { pub isolator: Arc<dyn Isolator>, pub verifier: Arc<dyn Verifier>,
                        pub snapshots: Arc<dyn TreeSnapshots>, pub session: Option<TargetSession> }
  pub trait TargetOps { /* M1's, plus */
      fn place<'a>(&'a self, binding: &'a TargetBinding, run: RunId, repos: &'a [PlaceRepo])
          -> OpsFuture<'a, Result<Option<RunPlace>, String>>;   // None: on this box
  }
  pub trait RunHost { /* M1's three, plus */ fn session(&self, run: RunId) -> Option<TargetSession> { None } }
  ```
  - **The implementers:**
    - `ChannelTargets` answers `Some`, the stand-in included: its sessions run locally, with no decorator,
      because its paths are this box's.
    - `FakeTargets` answers `None` unless `with_place(RunPlace)`, so MOD-132's and M1's conformance cases keep
      their meaning.
  - **The engine.** It gains `places: std::sync::Mutex<BTreeMap<RunId, Option<RunPlace>>>`, so `Engine::new`
    stays `const`, and:
    ```rust
    async fn place_of(&self, run: &Run) -> Result<Place<'_, I, V>, EngineError>;
    enum RunTrees<'p, I: ?Sized> { Here(&'p I), There(Arc<dyn Isolator>) }   // impl Isolator, delegating
    enum RunVerify<'p, V: ?Sized> { Here(&'p V), There(Arc<dyn Verifier>) } // impl Verifier, delegating
    ```
    - A local run is `Here` with no read.
    - A driven run reads its binding and `run_collects`, maps them to `PlaceRepo` (names from `repos`), calls
      `targets.open` once and then `place`, and caches the answer.
    - A driven run with `targets: None` is `Here`.
    - A `place` error is `EngineError::Isolate(Refused(why))`.
  - **Routed:** every `self.parts.isolator.*` and `self.parts.verifier.run` in `engine.rs` below `:13336`:
    `:2325, :2899, :2998, :3709, :3837, :3879, :4959, :5021, :6979, :7367, :7492, :7954, :7993, :8131, :8332,
    :8545, :8835, :9129, :9757, :10425, :11078, :11110, :11345`, the `.isolator` chains at `:6765, :7151,
    :7159, :7320, :7415, :8194, :8944, :10023, :10304`, and `engine/capture.rs:540`.
  - **Left on this box:** `land` (`:4405`), `run_branches` (`:7994`, never driven) and `revalidate.rs`'s
    `pin_view`.
  - A site holding only a `RunId` reads the run row.
- **P29a — `command_run` in the container** (T7).
  - **The seam** (`htui-orch/src/verify.rs`):
    ```rust
    pub trait CommandShell: Send + Sync + fmt::Debug {
        /// `run_shell_with`'s contract, somewhere else: merged output streamed to `sink`, killed at `budget`
        /// or when `stop` resolves, infallible.
        fn run<'a>(&'a self, command: &'a str, cwd: &'a Path, budget: Duration,
                   stop: Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
                   sink: &'a (dyn Fn(&[u8]) + Send + Sync)) -> Pin<Box<dyn Future<Output = ShellRun> + Send + 'a>>;
        /// Whether `dir` is a directory there (`command_run`'s `cwd` check).
        fn is_dir<'a>(&'a self, dir: &'a Path) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
    }
    pub struct PlacedShell { decorator: Arc<dyn LaunchDecorator> }
    impl PlacedShell { pub fn new(decorator: Arc<dyn LaunchDecorator>) -> Self; }
    ```
  - **`PlacedShell::run`** wraps `ResolvedLaunch { command: "sh", args: ["-c", "exec 2>&1\n<command>"], env:
    {} }` with `wrap(.., cwd, false)`, spawns it locally and then:
    - drains stdout into `sink` and the 64 KiB tail;
    - races wait, `budget` and `stop`, as `run_shell_with` does (`verify.rs:570`, `PIPE_GRACE` included);
    - ends every kill path with `kill_tree` (remote group first).
  - **Its answers:** a `classify`d failure is `SpawnFailed` with the sentence, and 127 from the wrapper is
    `SpawnFailed(program_not_found)`. `is_dir` is one exec, `test -d`.
  - **`ToolHost` gains** `fn open_placed(&self, scope: ToolScope, shell: Option<Arc<dyn CommandShell>>) ->
    Result<ToolLease, ToolHostError> { self.open(scope) }`.
    - `McpHost::open` becomes `open_placed(scope, None)`, and the session keeps the shell.
    - `SharedToolHost` forwards `open_placed`.
  - **In `htui-mcp`'s `command.rs`:**
    - `Runner` holds `Option<Arc<dyn CommandShell>>`;
    - `run` calls `shell.run(..)` instead of `run_shell_with` (`:483`) when it is `Some`;
    - `call` checks `directory()`'s `is_dir` through the shell before enqueueing, so the refusal text is
      unchanged (`:686`).
  - **`command_async.rs`** runs through the same `Runner`.
  - **Rows.** The `command_run` row is written as today (`box_id` = this box, `cwd` = the container path), and
    the class limits are this box's queue.
  - **The engine** passes `Some(PlacedShell::new(session.decorator))` from `open_tools` for a driven run with a
    `TargetSession`, and `None` otherwise (the stand-in's paths are local). `command_run` exposure and the
    prompt section are unchanged.
- **P29b — excerpts read a snapshot** (`target/snapshot.rs`, T6).
  ```rust
  pub trait TreeSnapshots: Send + Sync + fmt::Debug {
      /// A private copy on this box of `dir`'s (target-absolute) committed tree at `HEAD`, or why not.
      fn snapshot<'a>(&'a self, dir: &'a str) -> OpsFuture<'a, Result<PathBuf, String>>;
  }
  ```
  - **The copy.** `ChannelTargets` runs one exec per `(run, commit)`: `git -C <rel> rev-parse HEAD` keys the
    cache `<scratch>/snapshots/<run>/<commit>`. On a miss it runs `git -C <rel> archive --format=tar HEAD` into
    a `StdoutTo::File` capped at `SNAPSHOT_CAP` (256 MiB), and unpacks it on the blocking pool.
  - **The unpack** keeps regular files and directories only. Links and devices are skipped. An absolute path,
    a drive letter or a `..` component refuses the archive, by `install/archive.rs`'s path rule (`:225-240`),
    copied, since that is `htui-agent`'s private code. Modes are `0600`/`0700`.
  - **The cache.** A finished snapshot is renamed into place, so a crash leaves no half copy under the key.
    `release(run)` removes `<scratch>/snapshots/<run>`.
  - **The engine.** For a driven run, `with_excerpts` builds its roots from `snapshots.snapshot(..)`: the
    step's tree when it has a row, else the repo's clone (D108). The source is `RunStepTree` or `RepoBoxPath`
    as today, the root path is the snapshot, and repo names are unchanged. A failed snapshot is that repo's
    `NoPath` root, with the note `excerpt: repo <name> could not be copied from target <target>: <why>`.
  - **Why this route.** `RepoReader` is synchronous, and `select` reads the heads of every file tier 5 scores
    (`excerpt.rs:1505-1550`), each of which would be its own exec. One archive per base commit, shared by every
    candidate of a fan-out, is the cheapest route that keeps `FsRepoReader` and its skip rules byte-for-byte.
  - **What it misses.** The snapshot is the committed `HEAD`. An in-place step's uncommitted edits are not in
    it; a local in-place step's excerpts read the checkout, so this differs only there.
  - `BuiltinRanker` is the only provider `excerpt_pass` runs (`excerpt.rs:984`); the command-backed provider
    is MOD-177's and stays local (ANA-39 §7.6).
- **P29c — the env-file check and capture pins.** Both are `ChannelIsolator` verbs (P26), routed (P28).
  `check_env_files` (`engine.rs:11337`) and `capture.rs:540` are unchanged apart from the route.
- **P30 — no run-start refusal for a driven run** (Q-2). The earlier P30 and its `TargetRefusal` variant are
  dropped.
  - **Divided nodes** run their planner, parts and integrate in the clone (P26b).
  - **Subgraph nodes** create child runs through `graph::child_run` (`graph.rs:828`), which copies the
    parent's target and driving box. So each child is a driven run of its own: it prepares its own container
    (`htui-run-<child>`), works in its own clone, and waits at its own `collect branch` for `b`. The parent's
    node waits for its children as it does locally (`subgraph::outcome`). M2 adds no code for it, only T8's
    test.
- **P31 — the container is open before every session.**
  - `drive_once` calls `targets.open(&binding, run)` before `driver.start` for a driven run: one inspect, or
    two with a relay.
  - A failure fails the step as a spawn failure.
  - `PlacedShell` needs none: a `command_run` only exists inside a session.
- **P32 — production `TargetOps`.**
  - `Shared::singletons` (`runtime.rs:531`) builds `Built.targets` beside the isolator, from the same `repos`
    and box id. It calls `htui_orch::target::docker::production_targets(ProductionTargets { box_id, checkouts,
    scratch: config_root/targets, tools })`, which does the following in order:
    1. `HostUser::current()`, where an `Err` gives `UnreachableTargets(not_linux)`;
    2. `DockerCli::locate(&ProbeEnv::host(..))`, where an `Err` gives `UnreachableTargets(no_docker_cli)`;
    3. the helper;
    4. `DockerHost::new(..).with_sessions(..)`;
    5. `docker_targets(..)`.
  - `UnreachableTargets { why }` answers `why` for `open`, `prepare`, `collect` and `place`, and `Ok` / empty
    for `release` and `held`.
  - `Kit::read`: `targets: shared.targets.clone().or(built.targets)`.
  - `RunRuntime::with_docker_cli(DockerCli)` is for tests and for a docker that is not on `PATH`.
  - `worker_cmd.rs` and `run_worker.rs` are unchanged.
- **P33 — the run-host sweep.**
  - `sweep_once` spawns `run_host_sweep(&ctx)` after `adopt`, guarded by `Shared.run_host_sweeping:
    AtomicBool` (the `memory_sweep` shape, `runtime.rs:2494`).
  - It runs for the executing role only. It builds a `Kit` and its engine and calls `sweep_run_hosts()`.
- **P34 — `RUNNABLE_KINDS`** is `if cfg!(target_os = "linux") { &[Local, Docker] } else { &[Local] }`.
  - `TargetKind::Docker.owner()` stays `"MOD-44"`; M3 repoints it to the Windows follow-up.
  - Pins that assumed "docker is planned" move to `ssh` / `"MOD-131"` (T10).
- **P35 — testing without docker.**
  - **Over the stand-in with real git:** the `ChannelIsolator`, snapshots, the verifier and routing.
  - **The decorator** over `placement::testkit::Hop` (feature `test-support`). It wraps through `setsid -w sh -c`
    on this box with the same wrapper and pid file, records `signal`/`kill`, and does a real group kill. Also
    over `FakeDocker`.
  - **`FakeDocker` gains three things** in `testkit.rs` `cmd_exec` and `cmd_run`:
    - `-e NAME` makes the exec's environment `env -i` plus `HOME`, `TMPDIR`, `PATH` and the named variables
      read from its own environment;
    - `run -d --mount type=bind,src=S,dst=D` symlinks `<root>/<ctr>D → S`;
    - `container inspect -f '{{index .Config.Labels "htui.relay"}}'` answers the stored label.
  - The real relay call, real signals and `docker inspect` exposure are T11's.
- **P36 — sentences.** One named `pub fn … -> String` per sentence:
  - `htui-agent`: `not_probed_on_target`, `env_name_refused`, `relay_not_mounted`;
  - `htui-orch` `target/`: `clone_missing`, `not_on_target`, `not_under_root`, `tree_gone`,
    `snapshot_failed`, `copy_ran_as_worktree`;
  - docker's stderr goes through `escape_controls`.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Spawn and supervision | `crates/htui-agent/src/launch.rs:1228` `spawn`, `:1315` `spawn_supervised`, `:1002` `signal`, `:1026` `kill_tree`, `:1051` `start_kill` | group leader, `HTUI_OWN_ENV` removed after `.envs` |
| Adapter launch | `acp/mod.rs:334` `launch_for`, `:394` `io`, `:1202` `SessionFs`, `:1213` caps; `cli/mod.rs:616`, `:675` `io_in` | `spec.env` last, billing strip, `mark_session` |
| Docker exec | `crates/htui-agent/src/docker/channel.rs` `DockerExec`, `EXEC_WRAPPER`, `KILL_SCRIPT`, `DockerChannel::run` (committed `6f942eeb`) | one argv builder, kill on deadline |
| Fake docker | `crates/htui-agent/src/docker/testkit.rs` `cmd_exec` (maps `-w` and the helper path only) | relative paths in channel argv |
| Tool host | `crates/htui-mcp/src/host.rs:324`, `:404`; `crates/htui/src/store_worker.rs:4020` | spec from binary and address |
| Command queue | `crates/htui-mcp/src/tools/command.rs:197` `check`, `:483` `run_shell_with`, `:686` `directory`; `crates/htui-orch/src/verify.rs:570` | merged tail, group kill on budget or stop |
| Isolator verbs | `crates/htui-orch/src/isolate/real.rs:726`, `:791`, `:1071`, `:1103`, `:1551`, `:1713`, `:2252`, `:2454`, `:2551`; `isolate/git.rs:163`, `:987` | idempotent trees, guards, abort on conflict |
| Env files | `crates/htui-orch/src/isolate/env_files.rs` `is_env_file`, `scan`; `real.rs:2184` | names only, fail open |
| Excerpts | `crates/htui-agent/src/excerpt.rs:908` `excerpt_roots`, `:1043` `step_pass`, `:970` `walk_pass`; `engine.rs:10694` `with_excerpts` | roots in, a pass out |
| Safe unpack | `crates/htui-agent/src/install/archive.rs:160-240` | path rule: no absolute path, no `..` |
| Channel git | `crates/htui-orch/src/target/seed.rs`, `target/util.rs:82` `git_in` | argv-only git |
| Session assembly | `crates/htui-orch/src/engine.rs:11440` `drive_once`, `:11795` `open_tools` | where place, relay and shell join |
| Child runs | `crates/htui-orch/src/graph.rs:828` `child_run`; `engine.rs:6061` | target and driver copied |
| Production parts | `crates/htui-worker/src/runtime.rs:531` `singletons`, `:1252` `Kit::read`, `:2494` `memory_sweep` | build once per repo map |
| Fakes | `crates/htui-orch/src/fake.rs:102` `FakeIsolator`, `:1694` `FakeVerifier`, `:2275` `FakeToolHost` | a second fake proves routing |
| End to end over the stand-in | `crates/htui-orch/tests/it/target_run.rs:128` `Fixture::new` | real git, driven run, collect |
| Fixture executables | `tests/rust/write_executable.rs` via `#[path]` | never `fs::write` + `chmod` |

## Tasks

Every task's check also runs:
- `cargo fmt -p <crates> -- --check`;
- `cargo clippy -p <crate> --all-features --all-targets -- -D warnings` and the featureless `cargo clippy -p
  <crate> -- -D warnings`;
- `bash scripts/gate.sh --only doc` for a task that touches pub docs.

Several filters go after `--`.

### T1 — The launch decorator seam (`htui-agent`, foundation)

- **Depends on**: M1 complete.
- **Files**:
  - `crates/htui-agent/src/placement.rs` (new): P19's types, the `not_probed_on_target` and
    `relay_not_mounted` sentences, and `#[cfg(feature = "test-support")] pub mod testkit` (`Hop`);
  - `crates/htui-agent/src/lib.rs`;
  - `crates/htui-agent/src/launch.rs`: `RemoteStop`, `Spawned.remote`, `with_remote` and the three stop
    methods;
  - `crates/htui-agent/src/driver.rs`: `SessionSpec.place` and its `Debug`, and the file's literals;
  - `crates/htui-agent/src/acp/mod.rs`: `launch_for`, `io`, the capabilities, `SessionFs`;
  - `crates/htui-agent/src/cli/mod.rs`: `launch_for`, `io_in`;
  - `crates/htui-agent/src/cli/mcp_file.rs`: a `relative()` accessor if `io_in` needs one;
  - `place: None` in every other `SessionSpec {` literal:
    - `crates/htui-agent/src/{fake,conformance}.rs`;
    - `crates/htui-agent/tests/it/{acp_driver,cli_driver,relay,isolation_live,driver_contract,cli_live,agy_live}.rs`;
    - `crates/htui-agent/tests/extensibility.rs`;
    - `crates/htui-orch/src/{engine,conformance}.rs`;
    - `crates/htui/src/agent_worker.rs`;
  - `crates/htui-agent/tests/it/placement.rs` (new), `tests/it/main.rs`.
- **Add**: P19, P20, P23, and P25's CLI half.
- **Tests first** (`placement::`, over `Hop` and the crate's ACP and CLI fixtures):
  - a placed session spawns the recorded launch even when `tools::resolve` would fail here;
  - `place.launch == None` is `Spawn(not_probed_on_target)`;
  - the child sees `spec.env` and `HTUI_SESSION=1`, no `HTUI_OWN_ENV` name even when `spec.env` names one, and
    a billing name is unset;
  - `signal` reaches `remote.signal` and the local child keeps running;
  - `kill_tree` calls `remote.kill` once and reaps the child; a dropped `ChildGuard` mid-handshake calls
    `remote.kill`;
  - `kill_tree` after the client exited still calls `remote.kill`;
  - a placed ACP `initialize` advertises fs read and write as `false`;
  - a placed CLI session's argv names `--mcp-config=<there>/htui-cli-…/mcp.json`; the file is `0600` under
    `here` during the session and gone after it;
  - unplaced sessions are unchanged: the existing `acp_driver::`, `cli_driver::` and `driver_contract::` cases;
  - `Debug` prints `describe()` and no value.
- **Check**:
  - `cargo test -p htui-agent --all-features --test it -- placement:: acp_driver:: cli_driver:: driver_contract:: relay::`;
  - `cargo test -p htui-agent --all-features --lib -- launch:: placement::`;
  - `cargo test -p htui-agent --all-features --test extensibility`;
  - `cargo check -p htui-orch -p htui-worker -p htui --all-features --tests`;
  - fmt and both clippy forms on `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T2 — The relay seam on the tool host

- **Depends on**: none beyond M1.
- **Files**:
  - `crates/htui-orch/src/tools.rs`: `relay_address`, `relayed`;
  - `crates/htui-orch/src/fake.rs`: `FakeToolHost::relayed` records, and `relayed_calls()`;
  - `crates/htui-mcp/src/host.rs`;
  - `crates/htui-mcp/tests/it/channel.rs`;
  - `crates/htui/src/store_worker.rs`: `SharedToolHost` forwards;
  - `crates/htui/tests/it/mcp_stdio.rs`.
- **Tests first**:
  - `relay_address` binds on first use and equals `address()`;
  - `relayed` replaces `command` and `HTUI_MCP_ADDR` only, keeping the token and the name;
  - a relay started with the rewritten token and the real address answers `tools/list`;
  - `SharedToolHost` forwards both;
  - the default trait bodies leave the spec unchanged.
- **Check**:
  - `cargo test -p htui-mcp --all-features --test it channel::`;
  - `cargo test -p htui --all-features --test it mcp_stdio::`;
  - `cargo test -p htui --all-features --lib store_worker::`;
  - `cargo test -p htui-orch --all-features --lib tools::`;
  - fmt and clippy on `htui-orch`, `htui-mcp` and `htui`;
  - `bash scripts/gate.sh --only doc`.

### T3 — The docker launcher and the session mounts (`htui-agent`)

- **Depends on**: T1, T2.
- **Files**:
  - `crates/htui-agent/src/docker/launch.rs` (new): `DockerLauncher`, `DockerRemote`, `SESSION_WRAPPER`;
  - `crates/htui-agent/src/docker/channel.rs`: `DockerExec.wrapper` (the channel passes `EXEC_WRAPPER`),
    `SIGNAL_SCRIPT` and `signal_argv`;
  - `crates/htui-agent/src/docker/container.rs`:
    - `SessionMounts`, `RelaySource`, `RELAY_SOCKET`, `RUN_DIR`, the label;
    - `with_sessions`;
    - `run_spec` binds;
    - the `ensure_run` relay check and recreate;
    - the `remove_run` directory removal;
    - `session(run) -> Option<TargetSession>`;
  - `crates/htui-agent/src/docker.rs`: `pub mod launch;` and `env_name_refused`;
  - `crates/htui-agent/src/docker/testkit.rs`: P35's three additions;
  - `crates/htui-agent/tests/it/docker_launch.rs` (new), `docker_host.rs`, `docker_channel.rs` (pins of the
    `wrapper` field only), `main.rs`.
- **Tests first** (`FakeDocker`):
  - `docker_launch::`:
    - the argv is pinned: `-i` only for a session, `-e` names sorted, no value in any argument, `HTUI_OWN_ENV`
      dropped, bad names refused before any call;
    - a shell "agent" prints a named secret, and a name not passed is absent;
    - `signal(Interrupt)` logs `htui-signal <uuid> INT`;
    - `kill_tree` logs `KILL_SCRIPT` and leaves no process of the group;
  - `docker_host::`:
    - with `with_sessions`, `run -d` carries both binds and the label;
    - without it, M1's sequence is unchanged;
    - a label mismatch recreates the container only, and the clone survives;
    - `htui-run-<run>` is `0700` and is removed by `remove_run`;
    - `session(run)` answers the decorator, the mounted directory and the relay view;
  - `docker_channel::` is unchanged apart from the field;
  - unit: `RELAY_SOCKET.len() < 108`.
- **Check**:
  - `cargo test -p htui-agent --all-features --test it -- docker_launch:: docker_host:: docker_channel::`;
  - `cargo test -p htui-agent --all-features --lib docker::`;
  - fmt and both clippy forms on `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T4 — `ChannelIsolator` (worktrees and reads), `ChannelVerifier` and `TargetOps::place`

- **Depends on**: T1.
- **Files**:
  - `crates/htui-orch/src/target/isolate.rs` (new; P26: construction, path mapping, the worktree verbs,
    `base`, `diff`, `changed_paths`, worktree `reconcile_onto`, `env_files`, `paths_at`, the trivial verbs; the
    in-place and integrate arms answer `Refused(not_on_target)` until T5);
  - `crates/htui-orch/src/target/verify.rs` (new, P27);
  - `crates/htui-orch/src/target/ops.rs`: `PlaceRepo`, `RunPlace` (whose `snapshots` field T6 fills; T4 sets
    it with a `NoSnapshots` that answers `Err`), `TargetOps::place`, `RunHost::session`, and
    `ChannelTargets::place` with its per-run cache dropped at `release`;
  - `crates/htui-orch/src/target.rs`;
  - `crates/htui-orch/src/isolate/git.rs`: visibility only;
  - `crates/htui-orch/src/fake.rs`: `FakeTargets::place`, `with_place`;
  - `crates/htui-orch/tests/it/target_isolate.rs` (new), `tests/it/target_ops.rs`, `tests/it/main.rs`.
- **Tests first** (`target_isolate::`, a stand-in clone seeded by `seed`, real git):
  - `prepare` makes `htui-runs/<run>/steps/<step>/<name>` on `htui/<step>`, the recorded paths are absolute
    under the root, and the argv paths are relative;
  - a slot base wins, a second `prepare` keeps `before_hash`, a gone tree is re-added, and `copy` lands as a
    `worktree` row;
  - `capture`: tip after a commit; a clean, empty tree is removed; a dirty one is kept;
  - `reconcile_onto(.., None)` merges into `htui/run/<run>` with the pinned message and identity, and a
    hostile `post-merge` hook never fires on this box; a conflict leaves no `MERGE_HEAD` and names its paths;
  - `diff` and `changed_paths` match `GixIsolator`'s over the same commits;
  - `env_files` finds `.env` and `.env.local`, skips `.env.example` and `.git/`, prefixes an extra root, and a
    gone root answers nothing;
  - `paths_at` answers the existing paths in request order, and a missing commit answers none;
  - `base`, a missing clone, and a tree path outside the root are refused;
  - `target_verify::` (same module file): pass, fail, a gone tree, a timeout, truncation;
  - `target_ops::`: `ChannelTargets::place` caches per run and drops at `release`; `FakeTargets` is `None`.
- **Check**:
  - `cargo test -p htui-orch --all-features --test it -- target_isolate:: target_ops::`;
  - `cargo test -p htui-orch --all-features --lib -- fake:: target::`;
  - fmt and both clippy forms on `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T5 — `ChannelIsolator`: in-place modes and the divided integrate

- **Depends on**: T4.
- **Files**:
  - `crates/htui-orch/src/target/isolate.rs`: P26b's verbs, the guards and the admin locks;
  - `crates/htui-orch/tests/it/target_isolate.rs`: new cases.
- **Add**: the ports of `real.rs:726`, `:1071`, `:1551-1712`, `:1713`, `:2454` and `:2551`, with each refusal's
  sentence reused from `real.rs`; these become `pub(crate)` where they are private.
- **Tests first** (stand-in, real git):
  - `local`: the tree is the clone, and a dirty clone is refused; a commit by the step lands on
    `htui/run/<run>`, and `capture` answers it; reconcile is the identity;
  - `shared_serialized`: a second sibling's `prepare` waits until the first captures; a slot resets the clone
    to the group base and is refused on a dirty clone; `reset` labels and resets a moved row, refuses a dirty
    one and touches nothing when any row refuses; `reacquire` refuses a clone that moved while stopped;
  - `premerge`: `NoCommits`, `Contained`, `Merged`; a conflict is aborted, and every later part of that repo is
    `NotAttempted`;
  - `unmerged`: a part whose tip is not an ancestor, and a part whose paths the integrate's range lost; the
    `DIFF_CAP` exemption.
- **Check**:
  - `cargo test -p htui-orch --all-features --test it target_isolate::`;
  - fmt and both clippy forms on `htui-orch`.

### T6 — Tree snapshots for excerpts

- **Depends on**: T4.
- **Files**:
  - `crates/htui-orch/src/target/snapshot.rs` (new): `TreeSnapshots`, `ChannelSnapshots`, `SNAPSHOT_CAP` and
    the safe unpack (P29b);
  - `crates/htui-orch/src/target/ops.rs`: `RunPlace.snapshots` is filled; `release` removes
    `<scratch>/snapshots/<run>`;
  - `crates/htui-orch/Cargo.toml`: `tar = { workspace = true }`;
  - `crates/htui-orch/tests/it/target_snapshot.rs` (new), `tests/it/main.rs`.
- **Tests first** (stand-in, real git):
  - a snapshot holds `HEAD`'s files with modes `0600`/`0700`, and uncommitted files are absent;
  - a second call at the same commit makes no archive exec (fake channel call count);
  - a moved `HEAD` makes a new snapshot;
  - a hostile archive (fed through a test channel) with `../x`, an absolute path or a symlink is refused or
    skipped, and nothing is written outside the snapshot directory;
  - a file past `SNAPSHOT_CAP` (a small cap in the test) is `snapshot_failed`, and no partial directory is
    left;
  - `release` removes the run's snapshots.
- **Check**:
  - `cargo test -p htui-orch --all-features --test it target_snapshot::`;
  - fmt and both clippy forms on `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T7 — `command_run` in the container

- **Depends on**: T1, T2.
- **Files**:
  - `crates/htui-orch/src/verify.rs`: `CommandShell`, `PlacedShell` (P29a);
  - `crates/htui-orch/src/tools.rs`: `ToolHost::open_placed`;
  - `crates/htui-orch/src/fake.rs`: `FakeToolHost::open_placed` records whether a shell was given;
  - `crates/htui-mcp/src/host.rs`: `open_placed`, and the session keeps the shell;
  - `crates/htui-mcp/src/tools/command.rs`: `Runner`, `call`'s `is_dir`, `run`;
  - `crates/htui-mcp/src/tools/command_async.rs`: only if its `Runner` construction moves;
  - `crates/htui/src/store_worker.rs`: `SharedToolHost::open_placed`;
  - `crates/htui-mcp/tests/it/tools_command.rs`: new cases.
- **Tests first**:
  - `verify::` unit, over `placement::testkit::Hop`:
    - `PlacedShell` streams merged stdout and stderr to the sink and keeps the 64 KiB tail with `truncated`;
    - the budget kills the remote group (`Hop` records `kill`) and answers `TimedOut`;
    - `stop` answers `Signalled`;
    - 127 is `SpawnFailed`;
    - `is_dir`;
  - `tools_command::` (`htui-mcp`), a session opened with a `Hop` shell:
    - `command_run` runs in the mapped directory, its row and log are written as for a local call, and
      `command_output_read` reads the live log;
    - a `cwd` that is not a directory there is refused with today's text, before any row;
    - `command_start` / `command_cancel` kill the remote group;
    - a session with no shell is unchanged.
- **Check**:
  - `cargo test -p htui-orch --all-features --lib verify::`;
  - `cargo test -p htui-mcp --all-features --test it -- tools_command:: tools_command_async:: tools_command_log::`;
  - `cargo test -p htui --all-features --lib store_worker::`;
  - fmt and clippy on `htui-orch`, `htui-mcp` and `htui`;
  - `bash scripts/gate.sh --only doc`.

### T8 — The engine works a driven run in its place (foundation)

- **Depends on**: T1, T2, T4, T5, T6, T7.
- **Files**:
  - `crates/htui-orch/src/engine.rs`:
    - `places`, `place_of`, `RunTrees`, `RunVerify`;
    - every routed site (P28);
    - `drive_once`: `open` (P31), `spec.place`, `relayed`;
    - `open_tools` → `open_placed` with `PlacedShell` for a driven run with a session;
    - `with_excerpts`: snapshot roots for a driven run (P29b);
  - `crates/htui-orch/src/engine/capture.rs`: `paths_at` routed;
  - `crates/htui-orch/src/engine/target.rs`: `binding_of(run)`, shared by `place_of` and `drive_once`; the
    `copy_ran_as_worktree` note, once per run;
  - `crates/htui-orch/src/conformance.rs`: the cases, `CASES`, `case()`, the count pin;
  - `crates/htui-orch/tests/it/fake_conformance.rs`: the pin;
  - `crates/htui-orch/tests/it/target_steps.rs` (new), `tests/it/main.rs`;
  - `crates/htui-orch/tests/it/target_run.rs`: only if a case moves. Each move is stated in the commit; none is
    expected, since its cases commit into the clone after the steps.
- **Tests first**:
  - Conformance (MemStore, `driven()`, `FakeTargets::with_place` holding a **second** `FakeIsolator`, a
    `FakeVerifier`, a snapshots double and a `TargetSession` over `Hop`):
    1. every isolator call of a driven run reaches the place's isolator, and none reaches the engine's;
    2. a local run beside it is the reverse;
    3. the verify command runs on the place's verifier;
    4. the driven spec has `place` with the child's recorded launch, `cwd` from the place's `Prepared`, and
       htui's server relayed;
    5. a missing recorded launch gives a spec with `place.launch == None`;
    6. `open` is called before each session, and a refused `open` fails the step with no driver call;
    7. a `place` error fails the step as a refused isolation;
    8. the driven session's tool lease was opened with a shell (`FakeToolHost`), `command_run` stays exposed
       per the phase, and the prompt section agrees;
    9. excerpt roots for a driven run are the snapshots' paths, and a failed snapshot is a `NoPath` root with
       the note;
    10. the env-file check and capture pins go through the place's isolator;
    11. a `copy` phase on a driven run writes the note once.
  - `target_steps::` (stand-in, real git, a test `AgentDriver` that writes and commits in `spec.cwd`):
    - a two-phase `worktree` item: both steps in trees under the clone, reconciled into `htui/run/<run>`; parked
      at collect; `collect_run` brings both commits home; `done`;
    - a `local` phase commits straight on the run branch;
    - a fan-out with a judge starts both candidates from one clone base and merges the winner alone;
    - a divided node: the planner, two parts and the integrate, whose premerge holds both parts;
    - a subgraph node: its child run is driven on the same target, prepares its own clone, parks at its own
      collect, and the parent's node waits until the child is collected;
    - this box's checkout is untouched before collect, and every `run_step_tree.path` is under the stand-in
      root.
- **Check**:
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or
    test(/^target_steps::/) or test(/^target_run::/) or test(/^target_ops::/))'`;
  - `cargo test -p htui-orch --all-features --lib -- engine:: fake::`;
  - `cargo check -p htui-worker -p htui --all-features --tests`;
  - fmt and clippy on `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T9 — Docker targets carry sessions; the production builder

- **Depends on**: T3, T8.
- **Files**:
  - `crates/htui-orch/src/target/docker.rs` (M1 T7's):
    - `RunHost::session` for `DockerHost`;
    - `UnreachableTargets`;
    - `ProductionTargets` and `production_targets`;
    - the relay closure over `ToolHost::relay_address`;
  - `crates/htui-orch/tests/it/target_docker.rs`: new cases.
- **Tests first** (`target_docker::`, real git, `FakeDocker`, a `FakeToolHost` with a scripted relay address):
  - a two-step run creates the container with both binds and the label;
  - its trees are under `<fake>/root/htui-run-<run>/htui/htui-runs/<run>/steps/`;
  - each spec carries the `DockerLauncher` place and the relayed server;
  - collect, then the container is gone and `htui-run-<run>` is gone;
  - a relay address changed between walks recreates the container once, and the clone survives;
  - `UnreachableTargets` refuses prepare with its sentence and `held` is empty;
  - a missing docker program is `no_docker_cli`;
  - the whole run's argv sequence is pinned, including `exec -i` per session and the final `rm -f` and
    `volume rm`.
- **Check**:
  - `cargo test -p htui-orch --all-features --test it -- target_docker:: target_steps::`;
  - fmt and clippy on `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T10 — Production: `docker` runnable, targets wired, the sweep runs

- **Depends on**: T9.
- **Files**:
  - `crates/htui-core/src/model/target.rs`:
    - `RUNNABLE_KINDS` and its doc;
    - `every_kind_but_local_is_planned_in_this_build` (`:751`), per OS;
    - `run_start_refusal_follows_its_order` (`:1087`): rows `:1112`, `:1124`, `:1136`, `:1287`, `:1320-1328` move
      to `Ssh` / `"MOD-131"`;
  - `crates/htui-core/src/store/conformance.rs:50669`: the unbound docker row is `Unprepared` on Linux;
  - `crates/htui-orch/src/engine.rs`:
    - docs `:634` and `:580`;
    - tests `:22213`, `:22276`, `:22360`, which move to `Ssh` / `"MOD-131"`;
  - `crates/htui-orch/src/fake.rs:6066-6071`: expects `None` on Linux;
  - `crates/htui-worker/src/runtime.rs`:
    - `Built.targets`, `singletons`, `Kit::read`;
    - `with_docker_cli`;
    - `run_host_sweep` and `Shared.run_host_sweeping` (with the `assemble` literal);
    - `with_targets`' doc;
  - `crates/htui-worker/tests/it/run_hosts.rs` (new), `tests/it/main.rs`;
  - `crates/htui/src/workspace_setup.rs:2413-2418`;
  - `crates/htui/tests/it/workspaces_manage.rs:627`, whose target becomes `Ssh`, with `planned · MOD-131` and
    `builder runs once MOD-131 lands`.
- **Tests first**:
  - `run_hosts::`:
    - production parts with `with_docker_cli(fake)` build docker targets on the first command;
    - an injected `with_targets` wins;
    - the sweep releases a held terminal run and keeps a live one, on its own task, for the executing role
      only;
    - a missing docker gives `UnreachableTargets` and no `warn`;
  - the moved pins.
- **Snapshots**: none is expected (`git grep -l 'MOD-44' -- '*.snap'` is empty). Run `cargo insta test -p htui
  --all-features --test it` once to confirm.
- **Check**:
  - `cargo test -p htui-core --all-features --lib model::target::`;
  - `cargo nextest run -p htui-core --all-features -E 'binary(it)'`;
  - `cargo test -p htui-orch --all-features --lib engine::`;
  - `cargo test -p htui-worker --all-features --test it -- run_hosts:: target_collect::`;
  - `cargo test -p htui --all-features --lib workspace_setup::`;
  - `cargo test -p htui --all-features --test it -- workspaces_manage:: workspaces::`;
  - fmt and both clippy forms on `htui-core`, `htui-orch`, `htui-worker` and `htui`;
  - `bash scripts/gate.sh --only doc`.

### T11 — Live docker cases for agents (owed on the host)

- **Depends on**: T10.
- **Files**: new cases in M1's `crates/htui-agent/tests/it/docker_live.rs`,
  `crates/htui-orch/tests/it/docker_live.rs` and `crates/htui/tests/it/docker_live.rs`.
  `.config/nextest.toml` already groups `docker_live::`.
- **Cases**, `#[ignore]`d under the module lock and skipped when `docker version` fails:
  - `htui-agent`:
    - killing only the local client leaves the process running, and the remote signal or kill reaches it;
    - `-e NAME` passes the client's value, and an unset name is absent;
    - no secret appears in `docker inspect`, in `docker ps --no-trunc` or in `/proc/1/environ`, while the exec
      had it;
    - the DSN is absent;
    - a placed `command_run` streams its output and its timeout kills the group inside;
  - `htui`:
    - an agent stand-in in the container runs `/opt/htui/bin/htui mcp` with the relayed spec and lists the tools
      through `/opt/htui/mcp.sock`;
    - a mismatched `RELAY_VERSION` exits 3;
  - `htui-orch`:
    - a full run with a `worktree` phase and a `local` phase, whose test driver commits through the decorator;
      excerpts come from a snapshot; collect, integrate and `done`; the container and volume are gone;
    - the volume's files are owned by the host UID;
    - a cancel mid-session leaves no process in the container or locally;
    - a recreated container keeps the clone.
- **Check**:
  - `cargo test -p <crate> --all-features --test it docker_live::` reports only ignored cases in each of the
    three crates;
  - `cargo nextest show-config test-groups --all-features` lists them under `live-docker`;
  - fmt and clippy.
- **Owed on the host**: `cargo nextest run --workspace --all-features --run-ignored only -E
  'test(/^docker_live::/)'`.

## Lane

There is one serial lane after M1's T8: T1 → T2 → T3 → T4 → T5 → T6 → T7 → T8 → T9 → T10 → T11.

- **File coupling the serial order avoids:**
  - T5 and T6 are file-disjoint and could run side by side after T4; T7 is disjoint from T3–T6.
  - The shared files are `fake.rs` (T2, T4, T7, T10), `tools.rs` (T2, T7), `store_worker.rs` (T2, T7),
    `target/ops.rs` (T4, T6) and the `tests/it/main.rs` files.
- **Verifiers:**
  - T1 (`foundation`). Attack:
    - a value on an argv or in a `Debug`;
    - an `HTUI_OWN_ENV` name reaching the child;
    - local resolution for a placed session;
    - a skipped remote kill;
    - a changed unplaced path.
  - T5. Attack:
    - a guard not released on an error path;
    - a `reset` that writes after a refusal;
    - a premerge that leaves `MERGE_HEAD`.
  - T8 (`foundation`). Attack:
    - any driven call still reaching `self.parts.isolator` (grep the routed list against the diff);
    - a local run that pays a read;
    - a driven `cleanup` that touches this box;
    - a `command_run` of a driven session that runs here;
    - excerpt roots that point at a container path on this box.
- T2, T3, T4, T6, T7, T9, T10 and T11 go to the gate and the reviewer.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-agent/src/placement.rs`, `tests/it/placement.rs` | CREATE | T1 |
| `crates/htui-agent/src/{lib,launch,driver}.rs`, `acp/mod.rs`, `cli/{mod,mcp_file}.rs` | UPDATE | T1 |
| `SessionSpec` literals: `crates/htui-agent/src/{fake,conformance}.rs`, `tests/it/{acp_driver,cli_driver,relay,isolation_live,driver_contract,cli_live,agy_live}.rs`, `tests/extensibility.rs`, `crates/htui/src/agent_worker.rs` | UPDATE | T1 |
| `crates/htui-orch/src/tools.rs` | UPDATE | T2, T7 |
| `crates/htui-mcp/src/host.rs`, `crates/htui/src/store_worker.rs` | UPDATE | T2, T7 |
| `crates/htui-mcp/tests/it/channel.rs`, `crates/htui/tests/it/mcp_stdio.rs` | UPDATE | T2 |
| `crates/htui-agent/src/docker/launch.rs`, `tests/it/docker_launch.rs` | CREATE | T3 |
| `crates/htui-agent/src/docker{,/channel,/container,/testkit}.rs`, `tests/it/{docker_host,docker_channel,main}.rs` | UPDATE | T3 |
| `crates/htui-orch/src/target/{isolate,verify}.rs`, `tests/it/target_isolate.rs` | CREATE / UPDATE | T4 / T5 |
| `crates/htui-orch/src/target/ops.rs` | UPDATE | T4, T6 |
| `crates/htui-orch/src/target.rs`, `isolate/git.rs`, `tests/it/target_ops.rs` | UPDATE | T4 |
| `crates/htui-orch/src/isolate/real.rs` | UPDATE (visibility of reused sentences) | T5 |
| `crates/htui-orch/src/target/snapshot.rs`, `tests/it/target_snapshot.rs`; `Cargo.toml` | CREATE; UPDATE | T6 |
| `crates/htui-orch/src/verify.rs`, `crates/htui-mcp/src/tools/{command,command_async}.rs`, `crates/htui-mcp/tests/it/tools_command.rs` | UPDATE | T7 |
| `crates/htui-orch/src/fake.rs` | UPDATE | T2, T4, T7, T10 |
| `crates/htui-orch/src/engine.rs` | UPDATE | T1 (literals), T8, T10 (tests, docs) |
| `crates/htui-orch/src/engine/{capture,target}.rs`, `conformance.rs`, `tests/it/fake_conformance.rs` | UPDATE | T8 |
| `crates/htui-orch/tests/it/target_steps.rs` | CREATE | T8 |
| `crates/htui-orch/src/target/docker.rs`, `tests/it/target_docker.rs` | UPDATE | T9 |
| `crates/htui-core/src/model/target.rs`, `store/conformance.rs` | UPDATE | T10 |
| `crates/htui-worker/src/runtime.rs`; `tests/it/run_hosts.rs` | UPDATE; CREATE | T10 |
| `crates/htui/src/workspace_setup.rs`, `crates/htui/tests/it/workspaces_manage.rs` | UPDATE | T10 |
| the three `docker_live.rs` | UPDATE | T11 |

There is no migration and no `TargetRefusal` change. The `htui-orch` `CASES` pins move by T8's cases from M1
T6's count. Docs (`docs/htui-mcp.md` "The socket" and troubleshooting, `docs/htui-cli.md`) are M3's.

## Verified claims (2026-11-19, against `HEAD` = `6f942eeb`)

| Claim | Verdict | Evidence |
|---|---|---|
| Agent processes start only through `launch::spawn` → `spawn_supervised`, as group leader, with `HTUI_OWN_ENV` removed after `.envs` | true | `launch.rs:1228`, `:1315-1347`; callers `acp/mod.rs:398`, `cli/mod.rs:708`, `probe.rs:1053`, `:1332`, `auth/run.rs:86` |
| `signal` is sync `killpg`; `kill_tree` is async; `start_kill` serves `ChildGuard`'s drop | true | `launch.rs:1002`, `:1026`, `:1051` |
| Secrets reach the child as `spec.env`, last in `launch_for` | true | `acp/mod.rs:334-340`, `cli/mod.rs:616`; `engine.rs:11470-11476`, `:11590` |
| `launch_from` checks the recorded command on this box and resolves tools here | true | `launch.rs:649-679` |
| ACP serves `fs/*` from this box at `spec.cwd`; missing roots are unauthorised | true | `acp/fs.rs:83-104`, `acp/mod.rs:1202`, `:1213` |
| `DriverFor`/`SessionKey` carry no run (24 `SessionKey` literals); `SessionSpec` derives `Eq` (about 31 literals) | true | `engine.rs:261`, `:382`; `driver.rs:331`; `git grep -c` |
| One MCP listener per `McpHost`, bound at first `open`; `HTUI_MCP_ADDR`/`HTUI_MCP_TOKEN` in the spec's `env`; the binary is `/proc/<pid>/exe` | true | `host.rs:244`, `:324-347`, `:445-454`, `:364` |
| The CLI config is `write_in(base, ..)`, `0600`, removed on drop | true | `cli/mcp_file.rs:40-80`, `cli/mod.rs:690-695` |
| `SharedToolHost` forwards `open` only | true | `store_worker.rs:4020-4031` |
| `command_run` runs `run_shell_with` on this box in `directory()`, which checks `is_dir` locally; async commands share `Runner` | true | `htui-mcp/src/tools/command.rs:197-247`, `:483`, `:686-705`; `command_async.rs:351` |
| `run_shell_with` merges both pipes into a 64 KiB tail, streams to a sink, and kills the group on budget or stop | true | `verify.rs:557-640` |
| Excerpts walk with `FsRepoReader` and rank with `BuiltinRanker` alone; `select` reads heads of tier-5 files one by one; roots come from `run_step_tree` or this box's `repo_box_path` | true | `excerpt.rs:908-930`, `:970-990`; `htui-core/src/prompt/excerpt.rs:1505-1550` |
| The env-file scan is names only, fails open, with `copy::excludes` | true | `isolate/env_files.rs:1-127`; `real.rs:2184-2201` |
| A child run copies the parent's target, `target_box_id` and driving box | true | `graph.rs:828` (doc lines 15-21 of the fn, fields at `+51`..`+64`) |
| `tar` is a workspace dependency (in `htui-agent`), not yet `htui-orch`'s | true | `crates/htui-agent/Cargo.toml:57`; `crates/htui-orch/Cargo.toml` |
| M1 T2's `DockerExec` fixes `EXEC_WRAPPER`; `FakeDocker` exec maps `-w` and the helper only, ignores `-e`, and inherits its environment | true | `docker/channel.rs:43-80`; `docker/testkit.rs:296-345` (committed `6f942eeb`) |
| `GixIsolator` is per repo map in `singletons`; `Kit::engine` passes `self.targets.as_deref()`; `with_targets` exists; production builds `RunRuntime::production()` | true | `runtime.rs:531-640`, `:1378-1401`, `:1744`; `run_worker.rs:52-56`, `worker_cmd.rs:148` |
| A driven run's walk names no run branch | true | `engine.rs:7958-7968` |
| The seed leaves the clone checked out on `htui/run/<run>` | true | `target/seed.rs:7`, `:300` |
| Admission reads tags and candidates on the target box | true | `engine.rs:1593-1612`; test `:22161` |
| Isolator call sites outside tests: 24 direct and 9 chained in `engine.rs`, plus `capture.rs:540` and `revalidate.rs` (`pin_view`) | true | `awk` below `engine.rs:13336`; `git grep` |
| Pins that assume docker is planned: `target.rs:751`, `:1087`; store conformance `:50669`; engine `:22213`, `:22276`, `:22360`; `fake.rs:6069`; `workspace_setup.rs:2413`; `workspaces_manage.rs:627`; none in `*.snap` | true | `git grep` |
| `GraphSource::agent_boxes(box_id)` exists | true | `graph.rs:136` |

**Not verified here.** No docker; T11 pins each, and each has its fallback stated:
- `docker exec` does not forward signals to the exec'd process. If it does, P20's remote signal is redundant,
  not wrong.
- `-e NAME` takes the client's value and omits an unset name.
- An exec's environment is absent from `docker inspect`.
- A bind-mounted socket **file** is connectable inside as the same UID. If not: mount the listener's directory,
  or bind a second listener per run.
- `current_exe()` as a bind source.
- busybox `kill -s INT -- -<pgid>`.
- A vendor CLI reads `--mcp-config` from a mounted path, and ACP adapters honour fs capabilities set to
  `false`.
- `git archive` of a large tree fits `SNAPSHOT_CAP` and is fast enough per base commit. If not, the repo's
  excerpts are `NoPath` with the note; a lower cap or a pathspec is the follow-up.
- `find -iname` in busybox.

**Depends on M1 code not yet committed** (M1 T3–T8):
- `DockerHost` (`run_spec`, `ensure_run`, `remove_run`, `channel`), `ContainerSpec.binds`, `Bind`, `HostUser`;
- `RunHost`, `TargetOps::{open, release, held}`, the `ChannelFactory` arity, `FakeTargets`' lifecycle log,
  `Engine::sweep_run_hosts`, `docker_targets`;
- M1 T6's `CASES` count;
- that `htui child-probe` records the agents' `probe.resolved` with in-container paths (P19 reads it).

## Validation

```bash
cargo nextest run -p htui-agent --all-features
cargo nextest run -p htui-mcp --all-features
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-worker --all-features
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh   # main thread, once for the lane
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| No docker in the sandbox, so P20–P24 and P29a rest on unverified docker behaviour | Certain | Stand-in and `FakeDocker` pins; T11 owed; fallbacks stated |
| A routed call site is missed, so a driven verb touches this box with a container path | Medium | P28 lists every site; T8's verifier greps the diff; conformance case 1 counts both isolators |
| The ports of in-place, premerge and unmerged drift from `real.rs` | Medium | T5 ports verb for verb with `real.rs`'s sentences; its cases mirror `real.rs`'s own |
| The wrapper shell dies of `SIGINT` while the agent lives | Medium | P20: `kill_tree` always runs the remote kill; removal at run end |
| The relay socket changes when the driver restarts | Certain on restart | The P24 label check recreates the container, and the volume keeps the clone; P31 |
| Snapshot cost on a large repo: one archive per base commit per run | Medium | Cached per `(run, commit)` and shared by fan-out candidates; `SNAPSHOT_CAP` fails open with a note |
| A hostile clone feeds a crafted archive to this box | Low | Regular files and directories only, path rule from `install/archive.rs`, private modes; nothing executes |
| Subgraph children each get a container and their own collect; many children mean many containers and many `b` presses | Medium | Bounded by `max_child_runs`; stated in P30; a batch collect is a follow-up if wanted |
| Two htui processes on one box both open one run with different sockets | Low | Only the executing role walks; a parked run has no live session |
| `Kit::driver` refuses an agent switched off on this box though it is on in the container | Low | Stated; selection already read the child's row |
| Commits of a driven run exist only in the container until collect | Medium | As for MOD-132's parked runs; views degrade on a missing object |
| A docker CLI installed after start is not seen until the repo map changes or a restart | Low | `UnreachableTargets`' sentence names docker |

## Acceptance

- [ ] T1–T11 committed, each with its check green
- [ ] Gate green on the lane
- [ ] `docker` in `RUNNABLE_KINDS` on Linux; production engines pass `targets: Some(..)`; the sweep calls
  `sweep_run_hosts`
- [ ] A container session gets `command_run`, excerpts, the env-file check and capture pins; divided, subgraph
  and in-place phases run on a driven target
- [ ] Every local run path unchanged: the existing suites pass with only the listed pins moved
- [ ] The `docker_live` cases listed as owed in the done-report
- [ ] Q-3 answered (`copy` on a driven run)
- [ ] Reviewer findings applied or deferred with the maintainer
