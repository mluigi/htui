# Plan: MOD-131 M1 — The ssh channel and the remote box

**Source PRD**: `.claude/prds/mod-131-driven-ssh-targets.prd.md`
**Selected Milestone**: 1 — The ssh channel and the remote box
**Complexity**: Large
**Status**: planned (2026-11-24); fact-checked and amended the same day (see "Verified claims"); complete (2026-11-25, `bc6c1f57..82ac53eb`: T1-T6, rust-reviewer in three areas, fix round F1-F3 from `briefs/F*.md`).
**Routing**: PRD path (C2, C3, C4), ultracode for implement. The run is `/handoff-run MOD-131` in the `hr/MOD-131`
sandbox, which has **no `ssh` or `sshd`**. Sandbox tests go through a fake `ssh` CLI (P13). The live tests
(`ssh_live`, T6) start a user-level `sshd` themselves; in the sandbox they run against OpenSSH extracted from Ubuntu
debs under `/tmp/sshdeb` (recipe in `.claude/prds/mod-131-spike/spike.sh`), and on the host against the system ssh.

## Open questions

None for the maintainer. The PRD's open questions settled here: the probing box is a `target` column (P9), and a
remote that already is an htui box is **not** reused, so each ssh target gets its own machine box (P9, last bullet).
`ssh_docker` reach is M3's; install sources are M4's.

## Summary

1. **A real `TargetChannel` over ssh.** `SshChannel` runs each `ExecSpec` as `ssh <base options> -- <dest> <one
   POSIX-quoted command string>`. The string is `sh -c <wrapper> htui-exec <token> <workdir> <argv…>`. Transport
   failures become `ChannelError`s, classified by ssh's stderr whenever the wrapper's `htui-exec: started` marker is
   missing (P4). A deadline kills the remote process group through a second exec (P5).
2. **A remote machine box, bound on first probe.** A new store writer, `bind_remote_box`, creates a `machine` box for
   an `ssh` target. `record_target_probe` records which box probed (`target.probed_by_box_id`, D1) and takes an
   optional image digest, since ssh has none (P9).
3. **The probe runs on the remote through the uploaded helper.** In order: platform check (D3), POSIX-quoting
   canary, content-addressed upload of this box's `htui`, `--version`, a stream-local forwarding check (D4),
   `htui child-probe`. Login hints are `ssh -t …` (P8, P11).
4. **MOD-132's prepare and collect run against the remote run root**, through `SshHost` as a `RunHost` (P10), proved
   end to end over the fake CLI and live against a user-level sshd.
5. **Settings › Targets gains a kind choice** (docker | ssh) and the ssh fields. Probing an ssh target works from any
   box (D1). `RUNNABLE_KINDS` is unchanged (M2), so an ssh target shows `planned` after a good probe. `run_start_refusal`
   already lets ssh through from any box (D1), behind the `NotRunnable` gate.

## Shared decisions

Every brief carries this section.

### From the PRD and its neighbours

| D | What M1 does with it |
|---|---|
| D1 | Any box drives an ssh target: `run_start_refusal` no longer answers `BoundElsewhere` for `ssh`/`ssh_docker`; probing is allowed from any box and records `probed_by_box_id`. Reachability at prepare is the channel's own `Unreachable`. |
| D2 | In-app install is M4. M1 prints the login command (P11). |
| D3 | The remote is Linux with this box's arch (P8 step 1); this box must be Linux (`not_linux()`, as docker). |
| D4 | The probe checks stream-local forwarding and refuses with the sshd setting named (P8 step 5). |
| MOD-132 | `seed`, `collect`, `clear_unfinished`, `adopt_own` unchanged. `target_dir` stays relative (`htui-runs/<run>/<repo>`, `under_runs`), so the channel fixes its own working directory: the remote login directory (P3). |
| MOD-44 | Mirror `docker::{cli, channel, container, probe, testkit}` file by file. Share, never copy: the wrapper tail and kill script (P5), `supervise` (crate-private, so ssh lives in `htui-agent`), `box_probe::child`, `check_report`. |
| MOD-117 | `prepare_stage`'s `components_not_on_target(kind)` refusal stays and covers ssh. |

### Decisions this plan takes

- **P1 — the locator.** `htui_agent::ssh::SshLocator { host: String, user: Option<String>, port: Option<u16> }`,
  stored as `{"host": "<destination>", "user": "<name>"?, "port": <n>?}` (absent keys for `None`). The API mirrors
  `DockerLocator` (`docker/container.rs:111`): `new(host, user, port) -> Result<Self, String>`, `to_value()`,
  `of(&Target) -> Result<Self, String>`.
  - `host` is what a person types after `ssh`, an alias from their config included: 1–255 chars, no whitespace or
    control character, not starting with `-`.
  - `user` is the same, without `@`.
  - `port` is 1–65535.
  - One sentence per refusal (`ssh_host_refused`, `ssh_user_refused`, `ssh_port_refused`). `locator_refusal`
    (MOD-130) still runs in the store.
- **P2 — `SshCli` and the base options.** `htui_agent::ssh::cli::SshCli { program: PathBuf }`. It mirrors
  `DockerCli` (`docker/cli.rs:32`): `at(program)`, `async locate(&ProbeEnv)` (via `probe::resolve_tool`, names
  `["ssh"]`), `program()`, and `pub(crate) run_spec`, which goes through `target_channel::supervise`. Every exec's argv:
  `-T -a -x -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=15 -o ServerAliveCountMax=4
  -o ControlMaster=auto -o ControlPath=<control dir>/%C -o ControlPersist=60 [-p <port>] [-l <user>]
  [<forward options>] -- <host> <command string>`.
  - `-a` disables agent forwarding: the opt-in is M2's.
  - `BatchMode=yes` means a host-key or password prompt is a refusal, never a hang.
  - Control dir: `$XDG_RUNTIME_DIR/htui-ssh`, else `<temp dir>/htui-ssh-<uid>`, created 0700.
    - If `dir + "/" + 40` (the `%C` hash) exceeds 100 bytes, the options become `-o ControlMaster=no` (no
      multiplexing), logged once.
    - If the directory cannot be created, the same fallback applies.
  - The client inherits this process's environment minus `htui_core::secret::HTUI_OWN_ENV`, as docker's does (MOD-44
    P7): ssh needs `HOME`, `SSH_AUTH_SOCK` and its config.
  - Forward options: `-o ExitOnForwardFailure=yes -R <remote>:<local>` per forward the channel carries (P5, P8
    step 5).
- **P3 — the command string and the working directory.**
  - `htui_agent::shell::quote(&str) -> String` (new, pub) is `shell_word` (`docker/container.rs:821`, private)
    moved verbatim: a plain word stays bare, anything else is POSIX single-quoted. Docker's `login_command` and its
    `shell_words_are_quoted_only_when_needed` test keep their output. The command string quotes every element with it.
  - The command string is `sh -c <q(SSH_EXEC_WRAPPER)> htui-exec <q(token)> <q(workdir)> <q(arg)>…`.
  - `SshChannel::new(cli, dest: SshDest, workdir: String)`. Its workdir is `"."` everywhere in M1: ssh starts the
    command in the login directory, the remote `$HOME`, so MOD-132's relative `htui-runs/<run>/<repo>` resolves
    under it, as the stand-in resolves against its home.
  - `SshDest { host, user, port }` is built from `SshLocator`.
  - The trait doc's "a channel with no working directory of its own (an `ssh` login) owes absolute paths" is amended:
    the ssh channel's working directory is the login directory.
- **P4 — classification** (`ssh::cli::classify(code, stderr, dest) -> Option<ChannelError>`). It runs only when the
  wrapper's `htui-exec: started` line is absent. `STARTED`, `strip_started` (pub, `docker/cli.rs:290`, `:300`) and the
  private `started()` rule (`cli.rs:294`: a full 64 KiB tail counts as started) move to `target_channel` (P6).
  Docker's `classify_exec` (`cli.rs:327`) is docker-specific and is **not** shared; ssh has its own `classify_exec`. Checked on the first non-empty stderr line, in
  this order:
  - `Host key verification failed` or `No .* host key is known` → `Unreachable(ssh_host_key_unknown(dest))`, which
    says to run `ssh <dest>` once by hand;
  - `REMOTE HOST IDENTIFICATION HAS CHANGED` → `Unreachable(ssh_host_key_changed(dest))`;
  - `Permission denied (` → `Unreachable(ssh_auth_refused(dest))`;
  - `remote port forwarding failed` → `Unreachable(ssh_forwarding_refused(dest))`, which names
    `AllowStreamLocalForwarding` and `DisableForwarding` (D4);
  - any other exit 255 → `Unreachable(ssh_unreachable(dest, line))`;
  - the wrapper's own `htui-exec: <prog>: not found` (127) → `Spawn(ssh_program_not_found(prog, dest))` (docker's
    `program_not_found` says "in container");
  - `htui-exec: cannot enter <dir>` (126) → `Spawn(ssh_workdir_missing(dest, dir))`;
  - a 127 with no wrapper line (no `sh` on the remote) → `Spawn(ssh_no_posix_sh(dest))`;
  - an `ssh` binary that cannot start → `Unreachable(no_ssh_cli())`.

  **When the marker is present**, everything is the command's answer, including 255, **except** an exit 255 whose last
  stderr line matches ssh's link-loss messages (`Connection to .* closed`, `client_loop:`, `Timeout, server .* not
  responding`, `Broken pipe`), which is `Unreachable(ssh_link_lost(dest))`.

  Stderr is escaped (`escape_controls`) before it reaches a sentence. Spike evidence: an exit-255 remote command and
  an ssh failure are indistinguishable by code (`.claude/prds/mod-131-spike/`).
- **P5 — wrapper and deadline kill.** `SSH_EXEC_WRAPPER` is `t=$1; w=$2; shift 2; p=/tmp/htui-exec-$t.pid;
  cd "$w" 2>/dev/null || { printf 'htui-exec: cannot enter %s\n' "$w" >&2; exit 126; }` followed by MOD-44's
  `wrapper_tail!()`. The pid file is the fixed `/tmp/htui-exec-$t.pid`, because `KILL_SCRIPT` (`docker/channel.rs:42`)
  hard-codes that path (MOD-44 R1 A-M4); never `$TMPDIR`. The difference from docker: the line that writes the pid
  (`echo $$ >"$p"`, the macro's second line at `docker.rs:32`) writes the **process group** instead:
  `g=$(cut -d' ' -f5 /proc/$$/stat 2>/dev/null) || g=$$; echo "$g" >"$p"` (verified in the sandbox: `pid=pgid` for
  `sh -c`).
  - Spike: sshd makes the remote command a session and group leader (`pid=pgid=sid`). The `/proc` read keeps the kill
    right when a login shell forks rather than execs.
  - Make the pid line a literal macro parameter (`concat!` needs literals), keeping docker's expansion
    byte-identical, and export the macro to `ssh` with `pub(crate) use wrapper_tail;` (or `#[macro_use]` on a module
    declared before `mod docker`, `lib.rs:113`). Never fork the tail.
  - On `TimedOut`, `OverCap`, `Io` or drop, ssh's own `KillGuard` (docker's is a private struct holding a
    `DockerChannel`, `channel.rs:236`; mirror it, or make it generic over a kill closure) runs a second exec (P2
    options, no forwards):
    `sh -c <q(KILL_SCRIPT)> htui-kill <token>`, reusing `docker::channel::KILL_SCRIPT` as-is (it reads `$p` and kills
    `-$g`, honouring `.killed`), under `KILL_TIMEOUT` (10 s), best effort and logged.
  - Spike: SIGKILL of the local `ssh` leaves the remote process running, so the second exec is the only kill.
- **P6 — shared pieces move, they are not copied.**
  - `KILL_SCRIPT`, `KILL_TIMEOUT`, `STARTED`, `strip_started` and `started()` move to `htui_agent::target_channel`
    (a new `target_channel/remote.rs` is fine). `docker::channel` and `docker::cli` keep `pub use` re-exports, so
    `placement.rs:371,377`, `docker/launch.rs` and `docker/probe.rs` compile untouched. `wrapper_tail!` gains the pid
    parameter (P5). `escape_controls` (`pub(crate)`, `docker.rs:237`) stays where it is; ssh imports it from there.
    Docker's behaviour and its tests are unchanged.
  - `shell::quote` replaces `shell_word`.
- **P7 — the helper is uploaded, content-addressed.**
  - `htui_agent::ssh::HelperBinary { path: PathBuf, sha256: String, version: String }` is built once by
    `HelperBinary::this_binary()`. It resolves `current_exe` and canonicalizes, as `DockerHost::on_this_box` does
    (`docker/container.rs:238`, sentence `no_helper`), and hashes the file with `sha2` on a blocking task.
  - Remote path, relative to the login directory: `.cache/htui/helper/<version>-<sha256[..16]>/htui`.
  - `SshHost::ensure_helper(&binding) -> Result<String, String>` answers that path:
    1. `test -x <path> && sha256sum <path>`; a matching hash means the helper is already there;
    2. otherwise it uploads with `StdinFrom::File { path: this exe, offset: 0 }`, under `UPLOAD_TIMEOUT` (10 min):
       `sh -c 'd=${1%/*}; mkdir -p "$d" && t="$1.part.$$" && cat >"$t" && chmod 0755 "$t" && mv -f "$t" "$1"'
       htui-up <path>`;
    3. it re-hashes; a mismatch is `helper_upload_corrupt(dest)` and removes the file.
  - Older versions are not cleaned in M1.
- **P8 — the probe** (`htui_agent::ssh::probe`). It mirrors `docker/probe.rs`, reusing `ProbeRequest`,
  `ChildProbe`, `LoginHint`, `TargetProbeSummary` and `PROBE_TIMEOUT`/`PROBE_OUTPUT_CAP`; generalise their types
  where they name docker.
  - `pub async fn platform(host: &SshHost, binding) -> Result<RemotePlatform, String>` runs
    `uname -s`, `uname -m` and `uname -n` in one exec and parses `RemotePlatform { os, arch, hostname }`. Refusal:
    `os != "Linux"` or `arch != std::env::consts::ARCH` (mapping `arm64`→`aarch64`) gives
    `remote_platform_mismatch(target, remote, here)` (D3). The agent worker calls this before binding (T5).
  - `pub async fn probe_target(host: &SshHost, req: &ProbeRequest) -> Result<ChildProbe, String>`. The target must be
    bound. In order:
    1. `platform` again (a cheap re-check);
    2. the quoting canary: exec argv `["printf", "%s", "a'b \"c\" $d `e` \\f"]`, whose stdout must equal its
       argument byte for byte, or `login_shell_not_posix(dest)`;
    3. `ensure_helper` (P7);
    4. `<helper> --version`, whose failure is `helper_cannot_run(dest, last line)` (libc mismatch);
    5. the forwarding check (D4): a 0700 temp dir here (`crate::private_dir::create`; `tempfile` is a dev-dependency
       only) with a listening `UnixListener` (`l.sock`), and one exec on a
       channel carrying the forward `/tmp/htui-fwd-<token>.sock:<local>` that runs
       `test -S /tmp/htui-fwd-<token>.sock; s=$?; rm -f /tmp/htui-fwd-<token>.sock; exit $s`. A classified
       forwarding failure or a non-zero exit gives `ssh_forwarding_refused(dest)`. The local listener is dropped
       after;
    6. `<helper> child-probe` with `ChildProbeInput` (`box_id` = the bound box) by `StdinFrom::File` and
       `StdoutTo::File { cap: PROBE_OUTPUT_CAP }`, under `PROBE_TIMEOUT`;
    7. `check_report`: protocol, Linux, box id, `git` in tools. Today it is private in `docker/probe.rs:344` with
       docker sentences ("in image", `image_lacks_git(image)`, "inside the container"). Move it to a shared place and
       give it a `place: &str` word (docker passes `image <ref>`, ssh passes `<dest>`) so each kind keeps its own
       sentence text; docker's sentences stay byte-identical.
  - The answer is `ChildProbe { image_digest: None, report }`; the field becomes `Option<String>`.
  - `record_probe` (`docker/probe.rs:376`, today `(store, host: &DockerHost, binding, agents, outcome, at)`) is
    generalised to both kinds: it takes `by: BoxId` and the login-hint producer as an argument (a closure over the
    written rows) instead of the `DockerHost`, and writes `TargetProbe { by, .. }` with
    `Probed { image_digest: probe.image_digest.clone(), .. }`. Docker passes `host.box_id()`, its `login_hints` and
    `Some(digest)`. T1 makes the `by`/`Option` change only (docker callers pass `host.box_id()`); T4 lifts the host.
- **P9 — the store.**
  - Migration `0056_target_probed_by.sql` (Postgres):
    - `ALTER TABLE target ADD COLUMN probed_by_box_id UUID REFERENCES box(id) ON DELETE RESTRICT` (the 0040 house
      rule: every reference is `ON DELETE RESTRICT`);
    - `chk_target_probed_by CHECK (probed_by_box_id IS NULL OR probed_at IS NOT NULL)`;
    - `chk_target_ssh_no_digest CHECK (kind <> 'ssh' OR image_digest IS NULL)`;
    - `COMMENT ON COLUMN`s in the 0053 style.

    Cache `0017_target_probed_by.sql` adds the mirror column in the 0016 style, **without** `REFERENCES` (cache
    migrations carry no FKs). Fold in any new migration that lands on main before T1 runs, and renumber.
  - `Target.probed_by: Option<BoxId>`. `TargetProbe { target, at, by: BoxId, outcome }`.
    `TargetProbeOutcome::Probed { child, os_family, arch, image_digest: Option<String> }`.
  - `record_target_probe` refusals, in today's order (`traits.rs:3677-3707`: NotFound, local, retired, unbound,
    another box's probe, malformed digest, NUL arch, blank error, box-probe constraints) with two insertions:
    - between "another box's probe" (5) and "malformed digest" (6): `docker`/`ssh_docker` with `None` →
      `image_digest_required(name)`; `ssh` with `Some` → `target_takes_no_digest(name)`; `enrolled` takes either
      (no probe path writes it);
    - before any write, after the box-probe constraints: an unknown `by` →
      `references_no_row("target.probed_by_box_id", by, "box")`.

    Both `Probed` and `Failed` write `probed_by_box_id = by`.
  - `NewRemoteBox { id: BoxId, owner: BoxId, hostname: String, os_family: OsFamily, target: TargetId }` (model, next
    to `NewChildBox`), and `WriteStore::bind_remote_box(&self, new: NewRemoteBox) -> Result<AttachedBox>`. No default
    body. It mirrors `attach_child_box` (`pg/write.rs:5432`, mem `mem.rs:13576`), one transaction:
    1. blank or NUL hostname refusals (`box_hostname_is_blank`, `has_nul`);
    2. the target is locked; unknown → `NotFound { entity: "target" }`; retired → `target_retired`;
    3. kind is not `ssh` → `target_takes_no_machine(name, kind)`;
    4. the owner box must exist (`references_no_row`), and its `user_id` is copied;
    5. `target.box_id` already `Some(new.id)` → idempotent answer; `Some(other)` → `target_bound_elsewhere`;
    6. a stored box with `new.id` that is not already this target's box → `box_not_a_remote(id)` (new): **no box
       reuse**, so an existing registered machine (this box included) or a container is never bound;
    7. else the box is inserted as `kind='machine'`, `parent_box_id NULL`, `os_family` as given and `os_version`,
       `arch`, `htui_version` `''` (valid: only those three, `user_id` and `hostname` are NOT NULL without default,
       `0001_init.sql:53-74`; `chk_box_os_family` needs `os_family` on a machine), and `target.box_id` set.
    Sentences live with their kin in `crates/htui-core/src/store/traits.rs:5780-5820` (`target_takes_no_machine`,
    `box_not_a_remote`); the digest sentences sit beside `image_digest_refused` (`model/target.rs:500`).

    MemStore, PgStore, Writer, `UsageSpy` and `SpyStore` implement it.
  - `run_start_refusal` (`model/target.rs:283`): for `Ssh | SshDocker` the whole "machine is not here" block is
    skipped (D1), so neither `BoundElsewhere` nor the `UnknownExecutor` branch (`:313`, `local`-only) applies to them.
    Unit pins: the two ssh asserts at `:1192-1218` change from `BoundElsewhere` to `None` (status is `Ready`); the
    docker assert at `:1187` stays. `driver_of` and its test (`:1451-1468`) are unchanged. The engine tests at
    `engine.rs:22441-22610` assert `NotRunnable` for ssh and do not move (`RUNNABLE_KINDS` unchanged).
  - **Remote boxes stay out of dispatch.** A machine box that is some `ssh` target's `box_id` is a *remote box*: no
    htui runs there to claim work. `box_choices` (mem `mem.rs:~14030`, pg twin) leaves remote boxes out, and
    `box_target` (mem `mem.rs:13976`, pg twin, `Writer`) refuses one with `box_target_is_remote(hostname, target)`
    (new), as it refuses a container with `box_target_refused`. Both store-tested.
  - **No box reuse.** A remote that is itself an htui box (its own `box.toml`) still gets a new machine box per ssh
    target. Reason: the probe sees the ssh login's view, which may differ from that box's own registration (user, tools),
    and overwriting another box's probe columns from a third machine would make each box's facts depend on who probed
    last. Two targets on the same remote get two boxes.
- **P10 — `SshHost`, a `RunHost`.** `htui_agent::ssh::SshHost { cli, box_id, server_id, helper: HelperBinary, homes:
  Mutex<HashMap<TargetId, String>>, runs: Mutex<HashMap<RunId, (TargetId, SshDest)>> }`.
  - Constructors: `new(cli, box_id, server_id, helper: HelperBinary)` for tests, and
    `async on_this_box(box_id, server_id, SshProgram, helper: Option<PathBuf>)`, with
    `SshProgram::{At(SshCli), OnPath(ProbeEnv)}` like `DockerProgram`, refusing off Linux with `ssh_not_linux()` (new;
    docker's `not_linux()` says "docker targets"). `helper: None` is `HelperBinary::this_binary()`; `Some(path)` is
    `HelperBinary::at(path)`, the seam a test uses, since under `cargo test` `current_exe` is the test binary (MOD-44's
    `docker_live` passes `CARGO_BIN_EXE_htui` the same way, `htui/tests/it/docker_live.rs:235-242`).
  - `channel_for(&TargetBinding) -> Result<SshChannel, ChannelError>`, `home_of(TargetId) -> Option<String>`.
  - `open(binding, run)`:
    1. resolve and cache the remote home (`printf %s "$HOME"`);
    2. `mkdir -p htui-runs/<run>`;
    3. write the marker `htui-runs/<run>/.htui-run`, JSON `{server, driver, run, target}`, by stdin from a scratch
       file (M2's sweep reads it);
    4. remember the run.
  - `release(run)`: a remembered run whose marker's `server` matches has `rm -rf -- htui-runs/<run>` run, and is
    forgotten. An unknown run is `Ok` and logged at debug: the store-backed lookup and the remote sweep are M2's.
  - `held()`: the remembered runs.
  - `htui-orch` `src/target/ssh.rs` (new; the module root is `src/target.rs`, `pub mod docker;` at `:26`):
    `impl RunHost for SshHost` and `ssh_targets(host, cli, checkouts, scratch) ->
    ChannelTargets`, mirroring `docker_targets` (`target/docker.rs`). Its factory is `host.channel_for(binding)` and
    its root is `host.home_of(target)`. Not yet open is the empty path: `clone_path` is read only after `open`, and a
    debug assertion says so.
  - **Not in M1:** production wiring of `SshHost` into `production_targets` (no per-kind dispatch yet, and ssh is not
    runnable). That is M2.
- **P11 — the login hint (PRD D2: printed).** `ssh::probe::login_hints_for(program: &Path, locator: &SshLocator,
  rows, agents) -> Vec<LoginHint>` lists each `unauthenticated` row with
  `ssh -t [-p <port>] [-l <user>] -- <host>` (each word through `shell::quote`), then `then log in to <agent name>
  there as its vendor documents`. `LoginHint` is `{agent, agent_name, command}` (no auth methods, as docker's). No agent argv appears
  (`R-AGT-5`).
- **P12 — Settings and the agent worker.**
  - `StoreRequest::AddSshTarget { name: String, host: String, user: Option<String>, port: Option<u16> }`, served
    by `target_settings::add_ssh_target(store, name, locator)`. It is `create_target` only: the box binds at the first
    probe. `check_add_ssh` refuses off Linux (`ssh_not_linux()`) and validates with `SshLocator::new`. It does **not**
    require `TargetKind::Ssh.runnable()`: in M1 the target can be added and probed and reads `planned` (`why`:
    "planned · runs once MOD-131 lands" until M2).
  - Request sites an `AddSshTarget` joins: the variant (`store_worker.rs:731`), `name()` (`:1970`), routing
    (`:3616`), the name-pin test (`:9027-9057`), `target_settings.rs` `REQUEST_NAMES` (`:112`, `[&str; 3]` → 4) and
    the serve arm (`:492`), and the busy label (`ui/tabs/settings/targets.rs:193`).
  - **D1 in Settings.** `TargetRow::elsewhere` (`target_settings.rs:90-99`) answers the bound machine's hostname for
    any bound non-local target, which would make a bound ssh target refuse probe (`targets.rs:430-431`) and retire
    (`:466`, server `target_settings.rs:521-526`), show a `target_elsewhere` line (`:934-935`) and read-only. It
    answers `None` for `Ssh | SshDocker`. The UI probe's `!TargetKind::Docker.runnable()` check (`:432-433`) becomes
    per kind (ssh: Linux, `ssh_not_linux()`).
  - **Login hints in the snapshot.** `target_settings::snapshot` loads child agent rows only for docker
    (`:283-287`) and always calls docker's `login_hints_for` (`:298`); it loads the bound box's rows for ssh too and
    calls the ssh hint function.
  - `AgentRuntime::probe_target` (`agent_worker.rs:2240`) dispatches on kind: `Docker` as today; `Ssh` takes a new
    path **without** the `target_elsewhere` check (D1); every other kind keeps `probe_kind_refused`.
    `TargetProbeArgs.docker: DockerProgram` (`:4093`) becomes a per-kind program (`TargetProgram::{Docker(..),
    Ssh(SshProgram)}` or two fields). The runtime gains `with_ssh_cli` and `with_ssh_helper(path)` overrides beside
    `with_docker_cli`, for tests.
  - The ssh path, in `probe_one_target` or a sibling:
    1. `SshHost::on_this_box`;
    2. an unbound target gets `platform`, then `bind_remote_box` with a fresh `BoxId`, `owner = here` and
       `hostname`; a platform refusal is recorded as `Failed`, with `by = here`, only when the target is bound,
       otherwise reported and not written;
    3. `probe_target`, then `record_probe(by = here)`;
    4. login hints from P11.
  - Settings › Targets (`ui/tabs/settings/targets.rs`): the add form opens on a `kind` choice row (`docker`, `ssh`),
    using the choice-row pattern of `memory.rs:547` (`Value::Choice`, cycled by `Act::ChoicePrev`/`ChoiceNext`,
    `memory.rs:1005-1009`). `TARGETS_FORM` (`keys/views.rs:793-798`) gains the `PICK` layer that `MEMORY_EDIT` has
    (`views.rs:182`, `:335-341`): no new act and no new stack, so `DECLARED` (129), `views.len()` (122) and the
    catalogue (277) do not move; the form's `?` help gains its "choose" line, and that snapshot moves. The fixed
    `[TextField; 2]` (`:261`) and `FIELD_LABELS` (`:124`) become per-kind.
    - The fields follow the kind: `docker` has `name, image`; `ssh` has `name, host, user (optional), port
      (optional)`.
    - `FORM_HEADER` follows the kind; ssh's is `new ssh target, a machine this box reaches by ssh`.
    - On a non-Linux build the choice offers only what runs, as today.
  - The detail pane (`detail_rows`, `:866`):
    - an ssh target shows `host`, `user` and `port`, and the bound box's hostname;
    - every probed target shows `probed from <hostname of probed_by box>` (or `probed from an unknown box`);
    - ssh login hints are drawn like docker's (full width, broken at spaces).
  - Settings › Boxes shows a remote box's detail with `remote · ssh target <name>`.
  - Snapshots move only where a form, help or detail changes.
- **P13 — testing without ssh.** `htui_agent::ssh::testkit` (`cfg(all(feature = "test-support", unix))`) holds
  `FAKE_SSH: &str`, a POSIX `sh` script written with `write_executable`, and `FakeSsh`.
  - The script parses the P2 options (keeping `-p`, `-l`, each `-R`, and `-o` pairs), then `--`, the host and the
    command string. Each call goes to `calls.log` in the `FakeDocker` format.
  - Per host it keeps `<root>/hosts/<host>/home` (the remote `$HOME`, also the cwd) and `tmp` (`TMPDIR`). It runs the
    command string as `cd "$home" && HOME=… TMPDIR=… PATH="<host>/bin:$PATH" setsid -w sh -c "$cmd"`.
  - One-shot `fail/<host>` files hold a code and stderr (`fail_next`); `unreachable(host)` is persistent, exit 255
    `ssh: connect to host <h> port 22: Connection refused`.
  - Each `-R r:l`: refused (`refuse_forwarding(host)`) gives exit 255 with `Error: remote port forwarding failed for
    listen path <r>`. Otherwise `ln -s <l> <r>` before the command and `rm -f <r>` after: `test -S` follows the link,
    and M2's relay connects through it.
  - `platform(host, os, arch, hostname)` writes a `uname` shim into `<host>/bin`.
  - API: `new(dir)`, `program()`, `calls()`, `home(host)`, `fail_next(host, code, stderr)`, `unreachable(host)`,
    `refuse_forwarding(host)`, `platform(..)`.
  - Tests build a `HelperBinary` over a fake helper script (`--version`, `child-probe`) by path, so the upload path is
    exercised for real.
  - Live tests: `ssh_live` modules in `htui-agent`, `htui-orch` and `htui`, `#[ignore = "needs ssh and sshd …"]`,
    each with a module-level `ONE_AT_A_TIME` lock.
    - A shared fixture, `htui_agent::ssh::testkit::Sshd`, starts a user-level `sshd -D -e -f <config>` on a free
      `127.0.0.1` port with fresh host and user ed25519 keys and `known_hosts`, and answers an `SshCli` over a
      wrapper script that adds `-F <client config>`.
    - The binaries come from `HTUI_TEST_SSHD` (default `sshd` on `PATH`, else `/usr/sbin/sshd`) and `ssh` and
      `ssh-keygen` on `PATH`, read and never set.
    - A new nextest group `live-ssh` (`max-threads = 1`), filter `binary(it) and test(/^ssh_live::/)`.
- **P14 — sentences.** One named `pub fn … -> String` per new sentence (house style), naming the target or the
  destination: `no_ssh_cli`, `ssh_host_key_unknown`, `ssh_host_key_changed`, `ssh_auth_refused`,
  `ssh_forwarding_refused`, `ssh_unreachable`, `ssh_link_lost`, `ssh_workdir_missing`, `ssh_no_posix_sh`,
  `ssh_host_refused`, `ssh_user_refused`, `ssh_port_refused`, `remote_platform_mismatch`, `login_shell_not_posix`,
  `helper_upload_corrupt`, `ssh_program_not_found`, `ssh_not_linux`, and `ssh_helper_cannot_run(dest, line)` (docker's
  `helper_cannot_run` names an image); in the store `image_digest_required`, `target_takes_no_digest`,
  `target_takes_no_machine`, `box_not_a_remote`, `box_target_is_remote`. No agent name and no `zeta`
  literal anywhere (the `htui-agent` extensibility test).

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Channel | `crates/htui-agent/src/docker/channel.rs:153` `DockerChannel`, `:98` `DockerExec`, `:222` kill | token, KillGuard, classify when no marker |
| CLI | `crates/htui-agent/src/docker/cli.rs:32` `DockerCli`, `:224` `classify`, `:290` `STARTED` | locate via `resolve_tool`, `run_spec` through `supervise` |
| Host | `crates/htui-agent/src/docker/container.rs:199` `DockerHost`, `:238` `on_this_box`, `:111` `DockerLocator` | helper resolution, per-run state |
| Probe | `crates/htui-agent/src/docker/probe.rs:107` `probe_target`, `:344` `check_report`, `:376` `record_probe`, `:469` `login_hints_for` | scratch-file stdin, file stdout with cap |
| RunHost + ops | `crates/htui-orch/src/target/docker.rs:39` (`impl RunHost`), `docker_targets` | factory and root per host |
| Store writer | `crates/htui-store/src/pg/write.rs:5432` `attach_child_box`; mem `mem.rs:13576` | lock target, refusals before writes |
| Settings form | `crates/htui/src/ui/tabs/settings/targets.rs:401` `open_add`, `:540` `submit`; choice row `memory.rs:547` | form fields, `Value::Choice` |
| Server side | `crates/htui/src/target_settings.rs:414` `add_docker_target`, `:377` `check_add` | request names, refusal before write |
| Probe served | `crates/htui/src/agent_worker.rs:2240` `probe_target`, `:4143` `probe_one_target` | one probe slot, reply once |
| Fake CLI | `crates/htui-agent/src/docker/testkit.rs:41` `FAKE_DOCKER`, `:437` `FakeDocker` | state dir, `calls.log`, one-shot fails |
| Live lock + group | `crates/htui-agent/tests/it/docker_live.rs:55` `ONE_AT_A_TIME`; `.config/nextest.toml:30,41` | module mutex, nextest group |
| Migration | `crates/htui-store/migrations/0053_target_image_digest.sql`, cache `0016_target_image_digest.sql` | column, CHECKs, comments |
| Existing ssh spawn | `crates/htui/src/provision/remote.rs:129` `ssh_argv` | the option set this plan extends (no BatchMode there) |

## Tasks

Every task's check also runs `cargo fmt -p <crates> -- --check` and both clippy forms on its crates:
`cargo clippy -p <crate> --all-features --all-targets -- -D warnings` and `cargo clippy -p <crate> -- -D warnings`.
Every task that touches pub docs runs `bash scripts/gate.sh --only doc`. Several filters after `cargo test`'s `--`
are written `-- a:: b::`.

### T1 — Store: `probed_by`, optional digest, `bind_remote_box`, D1 in `run_start_refusal` (foundation)

- **Depends on**: none.
- **Files**:
  - `crates/htui-core/src/model/target.rs`: `Target.probed_by`, `TargetProbe.by`, `Probed.image_digest:
    Option<String>`, `NewRemoteBox`, three store sentences, `run_start_refusal` D1 and its unit pins, `target()` test
    literals;
  - `crates/htui-core/src/model/mod.rs` (re-exports), `crates/htui-core/src/seed.rs` (local target literal);
  - `crates/htui-core/src/store/{traits,mem,conformance}.rs`;
  - `crates/htui-core/tests/it/mem_store.rs` (`CASES` pin);
  - `crates/htui-store/migrations/0056_target_probed_by.sql` and `cache_migrations/0017_target_probed_by.sql` (new);
  - `crates/htui-store/src/pg/{write,read}.rs`: every `target` SELECT and RETURNING, `record_target_probe`, and the
    new writer;
  - `crates/htui-store/src/writer.rs`;
  - `crates/htui-store/src/cache/{read,refresh}.rs` (the target columns);
  - `crates/htui-store/.sqlx/*`;
  - `crates/htui-store/tests/it/{pg_conformance,migrations,connect}.rs`;
  - `crates/htui-agent/src/conformance.rs` (`UsageSpy`) and `crates/htui-agent/tests/it/recorder.rs` (`SpyStore`)
    delegates;
  - `crates/htui-agent/src/docker/probe.rs`: `record_probe` gains `by` (`host.box_id()`) and writes
    `Some(digest)`. Its callers follow: `crates/htui/src/agent_worker.rs:4224`,
    `crates/htui-agent/tests/it/docker_probe.rs:771,871`, `crates/htui/tests/it/docker_probe.rs:126`,
    `crates/htui/tests/it/docker_live.rs:313,436`;
  - every other `TargetProbe {` / `Probed {` construction (11 and 7 today): `crates/htui-orch/src/conformance.rs:24219`,
    `crates/htui-orch/tests/it/{docker_live.rs:413,target_docker.rs:424}`, `crates/htui/src/workspace_setup.rs:2600`,
    `crates/htui/tests/it/target_settings.rs:403,1225`, plus the core conformance ones;
  - `box_choices` and `box_target` in mem, pg and `Writer` (P9 "remote boxes");
  - `probed_by: None` in every other `Target {` literal the compiler names (`htui-core` `store/mem.rs` `box_target`,
    `htui-orch` `engine.rs`, `fake.rs`, `tests/it/target_ops.rs`, …).
- **Add**: P9 exactly. Share the `record_target_probe` body change across both stores.
- **Tests first** (new store `CASES` entries, run on both stores):
  - `bind_remote_box` creates a machine box with the owner's `user_id`, `os_family` set, no parent, and binds the
    target. It is idempotent on the same id. Each refusal writes nothing: retired, docker kind, a container id, a box
    bound to another target, a target bound to another box, an unknown owner, a blank or NUL hostname;
  - `record_target_probe` on an ssh target with `None` sets `probed_at`, `probed_by` and the box columns; with
    `Some` it refuses `target_takes_no_digest`;
  - a docker target with `None` refuses `image_digest_required`, and with `Some` works as before;
  - `Failed` records `probed_by`; an unknown `by` is refused;
  - Postgres only: `chk_target_ssh_no_digest` and `chk_target_probed_by`;
  - model unit tests: `run_start_refusal` passes an ssh target bound to another machine (falls through to status),
    and the same for `ssh_docker`, even when that machine's executor is unknown. A `local` target on another machine is
    unchanged; `docker` bound elsewhere is still `BoundElsewhere`;
  - `bind_remote_box` refuses an existing registered machine (this box) and a container id with `box_not_a_remote`;
  - `box_choices` omits a remote box; `box_target` on one is `box_target_is_remote`.
- **Pins** (memory: a new migration moves about seven pins):
  - `migrations.rs`: the `applied` list (`:164`, message `:166-191`), `Pending(55)` "fifty-five … none applied"
    (`:4811-4812`, `:4912-4913`), `MigrationsPending(55)` (`:4921-4922`, `:4944-4945`), the `_sqlx_migrations` count
    (`:5095-5097`), the cache `target` column list (`:8435-8452`, now ending `image_digest`, "cache 0016's … last"),
    and the column-comments assertion (`:1757-1912`: "exactly the listed commented columns"): a
    `MOD131_COLUMN_COMMENTS` constant chained at `:1872` and `:1905`;
  - `connect.rs:140-141`, `:155-157`, `:241-243`;
  - `CASES` 457 at `mem_store.rs:77` and `pg_conformance.rs:108` (message `:115`).
  - `TABLES` and `connection__confirm` do not move (no new table).
- **`.sqlx`**: regenerate against a migrated scratch database on the sandbox Postgres. Run
  `psql -h localhost -p 5439 -U postgres -c 'create database htui_sqlx_131'`, then
  `DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx_131 cargo sqlx migrate run --source
  crates/htui-store/migrations`, then in `crates/htui-store` `cargo sqlx prepare -- --all-targets --all-features`
  with the same URL.
- **Check**:
  - `cargo nextest run -p htui-core --all-features`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or
    test(/^migrations::/) or test(/^connect::/) or test(/^cache::/))'`;
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^docker_probe::/)'`;
  - `cargo check --workspace --all-features --tests`;
  - fmt and clippy on `htui-core`, `htui-store`, `htui-agent`;
  - `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation).

### T2 — The ssh channel: shared remote pieces, `shell::quote`, `SshLocator`, `SshCli`, `SshChannel`, the fake CLI (foundation)

- **Depends on**: none (disjoint from T1; serial in the lane).
- **Files**:
  - `crates/htui-agent/src/shell.rs` (new): `quote`;
  - `crates/htui-agent/src/lib.rs`: `pub mod shell; pub mod ssh;`;
  - `crates/htui-agent/src/target_channel.rs` (+ a new `target_channel/remote.rs` if needed): the P6 moves and the P3
    doc amendment;
  - `crates/htui-agent/src/docker.rs`, `docker/{channel,cli,container}.rs`: use the moved pieces (with `pub use`
    re-exports left in `docker::channel` and `docker::cli`) and `shell::quote`, with no behaviour change;
    `docker/launch.rs` and `placement.rs` compile untouched through the re-exports (if not, they join this task);
  - `crates/htui-agent/src/ssh.rs` (new): module root, `SshLocator`, `SshDest`, sentences (P14 channel and locator
    ones), `pub mod cli; pub mod channel; #[cfg(all(feature = "test-support", unix))] pub mod testkit;`;
  - `crates/htui-agent/src/ssh/{cli,channel,testkit}.rs` (new);
  - `crates/htui-agent/tests/it/{ssh_channel,ssh_locator,shell_quote}.rs` (new) and `tests/it/main.rs`.
- **Add**: P1–P6, P13's `FakeSsh` (not `Sshd`, which is T6's). `SshChannel` implements `TargetChannel`, and
  `with_forward(remote: String, local: PathBuf)` adds a P2 forward.
- **Tests first**:
  - `quote` round-trips through `sh -c 'printf %s "$1"' x <quoted>` for quotes, `$`, backticks, backslashes,
    newlines and an empty string;
  - the locator validation refusals and its `to_value`/`of` round trip;
  - exec argv shape: base options, `-p`/`-l` only when set, `--` before the host, and a command string that `sh -n`
    accepts;
  - a command runs in the fake home and returns stdout, stderr and code; a relative path resolves under the home;
    `StdinFrom::File` and `StdoutTo::File` (cap) work;
  - classification, one test per P4 row, plus "marker present, exit 255, ordinary stderr" being the command's answer
    and "marker present, link-loss line" being `Unreachable`;
  - the deadline kill: a `sleep 300` exec with a 1 s timeout is `TimedOut`, the kill exec appears in `calls.log`, and
    no process of the group survives (`kill -0` on the recorded pgid);
  - `with_forward`: the fake's `-R` symlink exists during the command and is gone after; `refuse_forwarding` gives
    `ssh_forwarding_refused`;
  - the control-dir fallback: a dir too long for `%C` gives `ControlMaster=no`;
  - the existing `docker_channel`, `docker_launch` and `docker_host` tests stay green unedited.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_/) or test(/^shell_quote::/) or
    test(/^docker_/) or test(/^target_channel::/))'`;
  - fmt and clippy on `htui-agent`;
  - `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation).

### T3 — `SshHost` as a `RunHost`; prepare and collect over ssh

- **Depends on**: T1, T2.
- **Files**:
  - `crates/htui-agent/src/ssh/host.rs` (new): `SshHost`, `SshProgram`, `HelperBinary`, `ensure_helper` (P7) and
    `open`/`release`/`held` (P10);
  - `crates/htui-agent/src/ssh.rs` (`pub mod host;`);
  - `crates/htui-orch/src/target/ssh.rs` (new) and `crates/htui-orch/src/target.rs` (`pub mod ssh;` beside
    `pub mod docker;` at `:26`);
  - `crates/htui-agent/tests/it/ssh_host.rs` (new);
  - `crates/htui-orch/tests/it/target_ssh.rs` (new) and `tests/it/main.rs`.
- **Tests first**:
  - `open` resolves and caches the home, creates `htui-runs/<run>` and the marker, and is idempotent;
  - `release` removes the run dir only for a remembered run whose marker names this server; an unknown run is `Ok`
    and touches nothing;
  - `held` lists remembered runs;
  - `ensure_helper` uploads once (the second call does no upload exec), re-uploads when the remote file's hash
    differs, and refuses with `helper_upload_corrupt` when a fake `sha256sum` shim lies;
  - **end to end over the fake** (mirror `target_run.rs:128` `Fixture::new` and `target_docker.rs`): a driven run on
    an ssh target, with the engine `with_runnable_kinds(&[Local, Docker, Ssh])` and the target bound with
    `bind_remote_box`, prepares (clone under `hosts/<h>/home/htui-runs/<run>/<repo>`, `repo_box_path` the absolute
    remote path), parks at `collect branch`, collects the branch home, and releases the run dir at the end;
  - a host that turns unreachable before prepare fails the run with a prepare refusal naming the destination.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^ssh_host::/)'`;
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^target_ssh::/) or test(/^target_docker::/) or test(/^target_run::/))'`;
  - fmt and clippy on `htui-agent`, `htui-orch`.

### T4 — The probe over ssh

- **Depends on**: T1, T2, T3.
- **Files**:
  - `crates/htui-agent/src/ssh/probe.rs` (new): `RemotePlatform`, `platform`, `probe_target`, `login_hints_for`
    (P8, P11);
  - `crates/htui-agent/src/docker/probe.rs`: the shared types become kind-neutral (`ChildProbe.image_digest:
    Option<String>`), `check_report` moves to the shared place, and `record_probe` serves both;
  - `crates/htui-agent/src/box_probe/child.rs` (if `check_report` moves there);
  - `crates/htui-agent/tests/it/ssh_probe.rs` (new); `docker_probe.rs` only where the shared types moved.
- **Tests first** (fake ssh, a fake helper script answering `--version` and `child-probe` with a canned
  `ChildProbeReport`):
  - a good probe answers the report and uploads the helper once;
  - a platform mismatch (`Darwin`, or `aarch64` on an `x86_64` build) gives `remote_platform_mismatch` before any
    upload (no `cat >` exec in `calls.log`);
  - a non-POSIX canary answer gives `login_shell_not_posix`;
  - a helper whose `--version` fails gives `helper_cannot_run`;
  - refused forwarding gives `ssh_forwarding_refused`, and the local temp dir is gone after;
  - a report without `git`, of another box, or of a non-Linux OS is refused as docker's is;
  - `record_probe` on an ssh target writes `agent_box` rows, then `probed_at`, `probed_by` and no digest;
  - `login_hints_for` with and without user and port;
  - docker's probe tests stay green.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_probe::/) or test(/^docker_probe::/) or test(/^child_probe::/))'`;
  - fmt and clippy on `htui-agent`.

### T5 — Settings › Targets: the ssh kind; the probe served for ssh from any box

- **Depends on**: T1–T4.
- **Files**:
  - `crates/htui/src/agent_worker.rs` (`probe_target` dispatch, the ssh probe path, report and login hints);
  - `crates/htui/src/target_settings.rs` (`add_ssh_target`, `check_add_ssh`, `REQUEST_NAMES`);
  - `crates/htui/src/store_worker.rs` (`StoreRequest::AddSshTarget`: the P12 sites);
  - `crates/htui/src/ui/tabs/settings/targets.rs` (the kind row, per-kind fields and header, the detail additions,
    the busy label, the per-kind probe check);
  - `crates/htui/src/ui/tabs/settings/boxes.rs` (or wherever the Boxes detail is drawn: the `remote · ssh target`
    line);
  - `crates/htui/src/keys/views.rs` (`PICK` on `TARGETS_FORM`);
  - `crates/htui/tests/it/{target_settings,docker_probe}.rs`, a new `crates/htui/tests/it/ssh_probe.rs`, and the
    snapshots that move;
  - `docs/htui-ssh.md` (new, short: prerequisites per D3, add and probe, what the probe checks and each refusal's
    sentence, login, "runs arrive in M2");
  - `docs/htui-docker.md` (link), `docs/htui-keys.md` only if a key text moves.
- **Tests first**:
  - adding an ssh target with host, user and port stores the locator, leaves it unbound, and shows it `planned`
    ("runs once MOD-131 lands");
    a bad host, user or port is refused with its sentence and writes nothing;
  - probing an unbound ssh target over the fake binds a new machine box (hostname from `uname -n`), records the probe
    with `probed_by = here`, and the detail shows `probed from <here>` and the ssh login hint for an unauthenticated
    agent;
  - probing an ssh target bound to another box's machine is **not** refused (D1), and a bound ssh target can be
    re-probed and retired (no `target_elsewhere`);
  - `ssh_docker` and `enrolled` probes are still `probe_kind_refused`;
  - `insta` snapshots: the form on each kind, the ssh detail before and after a probe, and a docker detail that now
    shows `probed from`;
  - the key catalogue, `DECLARED` and `views.len()` pins do not move (no new act, no new stack); the form's help
    snapshot gains "choose".
- **Check**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^target_settings::/) or test(/^ssh_probe::/) or test(/^docker_probe::/) or test(/^settings/) or test(/^keys/))'`;
  - `cargo insta test -p htui --all-features --unreferenced reject` limited to the moved snapshots (review each
    `.snap.new`);
  - fmt and clippy on `htui`;
  - `bash scripts/gate.sh --only doc`.

### T6 — Live ssh tests and the nextest group

- **Depends on**: T2–T5.
- **Files**:
  - `crates/htui-agent/src/ssh/testkit.rs` (`Sshd`);
  - `crates/htui-agent/tests/it/ssh_live.rs`, `crates/htui-orch/tests/it/ssh_live.rs`,
    `crates/htui/tests/it/ssh_live.rs` (new) and the `tests/it/main.rs` of each;
  - `.config/nextest.toml` (`live-ssh` group and override).
- **Cases** (all `#[ignore]`, `ONE_AT_A_TIME`):
  - agent:
    - exec round trip and quoting through a real login shell;
    - a deadline kill leaves no remote process (`pgrep -g` empty);
    - SIGKILL of the local client followed by the channel's kill exec;
    - the forwarding check passes on the default sshd and is refused with `AllowStreamLocalForwarding no`;
    - an unknown host key, a refused key, and a closed port, each classified;
    - a stale remote socket does not block a fresh unique path;
  - orch: prepare, collect and release over real ssh;
  - htui: a full probe of `localhost` through `AgentRuntime` with `with_ssh_cli` (the `-F` wrapper) and
    `with_ssh_helper(CARGO_BIN_EXE_htui)`, giving a bound box with `git`, `probed_by` here, and status `planned`.
- **Run in the sandbox** with the extracted debs: `PATH=/tmp/sshdeb/root/usr/bin:$PATH
  HTUI_TEST_SSHD=/tmp/sshdeb/root/usr/sbin/sshd LD_LIBRARY_PATH=/tmp/sshdeb/root/usr/lib/x86_64-linux-gnu cargo
  nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_live::/)'`. The `LD_LIBRARY_PATH` is
  libwrap's only.
- **Check**: the command above, plus `cargo nextest show-config test-groups --all-features` listing `live-ssh`.

## Lane

One serial lane on `hr/MOD-131`: T1 → T2 → T3 → T4 → T5 → T6. T1 and T2 have disjoint file sets but are both
foundations with verifiers; serial keeps one checkout. Verifiers: T1, T2. Every other task goes to the gate and the
review.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-core/src/model/target.rs`, `model/mod.rs`, `seed.rs`, `store/{traits,mem,conformance}.rs` | UPDATE | T1 |
| `crates/htui-store/migrations/0056_target_probed_by.sql`, `cache_migrations/0017_target_probed_by.sql` | CREATE | T1 |
| `crates/htui-store/src/{pg/write,pg/read,writer,cache/read,cache/refresh}.rs`, `.sqlx/*`, `tests/it/{pg_conformance,migrations,connect}.rs` | UPDATE | T1 |
| `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs` | UPDATE | T1 |
| `crates/htui-orch/src/conformance.rs`, `htui-orch/tests/it/{docker_live,target_docker}.rs`, `htui/src/{workspace_setup,agent_worker}.rs`, `htui/tests/it/{target_settings,docker_probe,docker_live}.rs`, `htui-agent/tests/it/docker_probe.rs` | UPDATE | T1 (construction sites) |
| `crates/htui-agent/src/docker/probe.rs` | UPDATE | T1 (`by`), T4 (shared types) |
| `crates/htui-agent/src/{shell,ssh}.rs`, `ssh/{cli,channel,testkit}.rs` | CREATE | T2 (testkit `Sshd`: T6) |
| `crates/htui-agent/src/{lib,target_channel,docker}.rs`, `docker/{channel,cli,container}.rs` | UPDATE | T2 |
| `crates/htui-agent/src/ssh/host.rs`, `crates/htui-orch/src/target/ssh.rs` | CREATE | T3 |
| `crates/htui-orch/src/target.rs` | UPDATE | T3 |
| `crates/htui-agent/src/ssh/probe.rs` | CREATE | T4 |
| `crates/htui/src/{agent_worker,target_settings,store_worker}.rs`, `ui/tabs/settings/{targets,boxes}.rs`, `keys/views.rs` | UPDATE | T5 |
| `docs/htui-ssh.md` | CREATE | T5 |
| `.config/nextest.toml` | UPDATE | T6 |
| tests: `htui-agent/tests/it/{ssh_channel,ssh_locator,shell_quote,ssh_host,ssh_probe,ssh_live}.rs`, `htui-orch/tests/it/{target_ssh,ssh_live}.rs`, `htui/tests/it/{ssh_probe,ssh_live}.rs` | CREATE | T2–T6 |

## Verified claims

Fact-check 2026-11-24 against `4ce8a16f` (one read-only agent, 18 claims; amendments folded into the sections above).

| claim | verdict | evidence |
|---|---|---|
| Docker wrapper pieces can be shared | amended | `wrapper_tail!` private macro `docker.rs:29` (pid line `:32`); `KILL_SCRIPT` pub `channel.rs:42`, hard-codes `/tmp/htui-exec-$1.pid` → ssh pid file fixed at `/tmp` (P5); `KillGuard` private `channel.rs:236`; `started()` private `cli.rs:294`; `classify_exec` docker-only |
| `shell_word` is the only quoting helper | falsified | workspace has `shell-words` (used in `htui`); `shell_word` keeps plain words bare → `shell::quote` moves it verbatim (P3) |
| `supervise` is `pub(crate)` | confirmed | `target_channel.rs:179`, `supervise.rs:21-342` |
| `record_probe` serves both kinds as is | amended | takes `&DockerHost` (`probe.rs:376`); hints producer becomes an argument (P8); `check_report` sentences docker-worded (`:344`) |
| `TargetProbe`/`Probed` sites | amended | 11 `TargetProbe {` and 7 `Probed {` constructions listed in T1; refusal insertion points named (P9) |
| Store sentences and box schema | amended | sentences in `traits.rs:5780-5820`; machine INSERT valid with `os_family` set (`0001_init.sql:53-74`, `0040:56`); added "no reuse of an existing box" refusal (P9 step 6) |
| Migration pins | amended | 0055/0016 latest; pins listed in T1 incl. the column-comments assertion `migrations.rs:1757-1912`; cache migrations carry no FKs; CASES 457 |
| `run_start_refusal` pins | partly falsified | only `:1192-1218` move; `:1451-1468` is `driver_of`, unchanged; engine tests unchanged; skip covers `UnknownExecutor` too |
| Probe served from agent worker | confirmed | `agent_worker.rs:2240` kind + `target_elsewhere` checks; `TargetProbeArgs.docker` `:4093` becomes per kind |
| Kind choice needs no new key | amended | choice acts `memory.rs:1005-1009` need the `PICK` layer; `TARGETS_FORM` `views.rs:793-798` gains it; pins unchanged |
| `resolve_tool` locates `ssh` | confirmed | `cli.rs:50-63`, `launch.rs:205`, `probe.rs:360` |
| Run-dir marker is safe for MOD-132 seed | confirmed | seed touches only `target_dir` (`seed.rs:274-596`); `open` precedes `register_clone`/`clone_path` (`engine/target.rs:308`, `:317`, `:420`) |
| `AddSshTarget` sites | falsified | `:1909`, `:3436`, `:4904`, `testkit.rs:404` are `ProbeTarget`'s; real sites listed in P12 |
| `HTUI_OWN_ENV`, `ssh_argv` | confirmed | `secret.rs:502`; `provision/remote.rs:129` |
| nextest group shape | confirmed | `.config/nextest.toml:30`, `:40-42` |
| Helper in tests | amended | `current_exe` is the test binary → `with_ssh_helper(path)` / `HelperBinary::at` seam (P10, P12) |
| Extensibility literals | confirmed | nothing forbids `ssh`; `zeta` and agent-vendor literals only |
| T1/T2 independence | confirmed (literal) | no shared file; docker re-exports keep `launch.rs`, `placement.rs`, `probe.rs` untouched by T2 |
| D1 in Settings (extra) | amended | `TargetRow::elsewhere` `target_settings.rs:90-99` blocks probe/retire of a bound ssh target → `None` for ssh kinds (P12) |
| ssh status after add (extra) | amended | `Planned` until M2 (`model/target.rs:530-532`), not `unprepared` |
| ssh login hints in the snapshot (extra) | amended | `snapshot` loads rows only for docker (`target_settings.rs:283-298`) (P12) |
| Remote boxes in dispatch (extra) | amended | `box_choices`/`box_target` (`mem.rs:13976`) would offer a remote box → excluded/refused (P9) |
| `target/mod.rs` path (extra) | falsified | module root is `crates/htui-orch/src/target.rs` |
| Temp dir in production code (extra) | amended | `tempfile` is dev-only; `private_dir::create` (P8) |
| Process group via `/proc/$$/stat` | confirmed | sandbox probe: `sh -c` gives `pid=pgid`; spike: sshd makes the command a session leader |

## Validation

```bash
bash scripts/gate.sh            # main thread, once after the lane
# live, in the sandbox (T6's command); owed again on the host with the system ssh
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A login shell that is not POSIX (fish, csh) parses the command string differently | Low | The probe's canary refuses such a target with a sentence (P8 step 2) |
| `%C` ControlPath is longer than `sun_path` on a long `$XDG_RUNTIME_DIR` | Low | Length check, `ControlMaster=no` fallback (P2) |
| A ControlMaster started by htui outlives a dead htui by `ControlPersist` | Certain | 60 s; harmless |
| The full `htui` binary uploads slowly | Medium | Uploaded once per version and hash (P7) |
| `sha256sum` missing on a minimal remote | Low | Linux coreutils carries it; its absence fails `ensure_helper` with the command named |
| Run roots left on a remote after a crash of the driver (M1 releases only remembered runs) | Medium | The marker file (P10) lets M2's sweep find them; documented in `docs/htui-ssh.md` |
| Moving docker's private wrapper pieces breaks docker | Low | Moves only, re-exports kept, docker tests unedited (T2) |
| A remote box leaks into a list that assumes htui runs on every machine box (beyond `box_choices`/`box_target`) | Medium | T5 greps the box readers (liveness, Settings › Boxes, heartbeat) and names any it leaves in its report; the reviewer checks |

## Acceptance

- [ ] T1–T6 complete; verifiers on T1 and T2 clean.
- [ ] The workspace gate green; `ssh_live` green in the sandbox with the extracted OpenSSH.
- [ ] Patterns mirrored from MOD-44, not reinvented; no copied wrapper or kill script.
