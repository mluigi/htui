# Plan: MOD-44 M1 — The container channel and box

**Source PRD**: `.claude/prds/mod-44-container-execution.prd.md`
**Selected Milestone**: 1 — The container channel and box
**Complexity**: Large
**Status**: planned (2026-11-19).
**Routing**: PRD path (C2, C3, C4), ultracode for implement. The run is `/handoff-run MOD-44` in the `hr/MOD-44`
sandbox, which has **no `docker` binary**. Every test that the sandbox runs goes through a fake `docker` CLI
script (P16); the real-docker tests are `#[ignore]`d `docker_live` modules owed on the host (T8).

## Open questions

- **Q-1 (maintainer, answered 2026-11-19: accepted as recommended; the follow-up is filed at close-out) — agents installed from the ACP registry cannot be installed into a docker target.** The
  agent installer (`InstallSource::AcpRegistry`, the only source, `crates/htui-agent/src/install/plan.rs:75`) and
  MOD-179's `archive` tool route both download and unpack **on this box's disk** under an install root the
  container never sees, and the target's home volume is not a host path htui may write (D4: htui never reads it).
  P15 settles what does work. **Recommendation:** accept for MOD-44: the image carries its agents, or the person
  installs them from the login shell D4 already prints; file a follow-up ("install an agent into a container
  target") at close-out. No M1 code depends on the answer: M1 ships no install verb.

PRD open questions settled here: container naming and recovery (P1, P11), where the clone lives (P2), install
inside the container (P15). The token question is M2's.

## Summary

1. **A real `TargetChannel` for a container:** `DockerChannel` runs each `ExecSpec` as
   `docker exec [-i] -w /htui <ctr> sh -c <wrapper> …`. Transport failures become `ChannelError`s (P6), a deadline
   kills the process group inside the container (P5), relative target paths resolve against the run root (P2).
2. **One container per run:** `DockerHost` creates `htui-run-<run>` as the host UID/GID from the probed image, with
   a per-run volume at `/htui` and the target's home volume at `/home/htui` (P1–P4, P8). It removes the container
   and its volume after the run, and lists what it holds for a recovery sweep.
3. **The engine reaches it through `TargetOps`:** three new methods, `open`, `release` and `held` (P10). `open`
   runs at prepare and at collect, and `release` runs at the run's terminal cleanup and after a prepare refusal.
   `Engine::sweep_run_hosts` removes the containers of finished or unknown runs (P11). Production still passes
   `targets: None`; M2 wires it.
4. **The child box is probed inside its image:** a probe container mounts this box's `htui` read-only and runs a
   hidden `htui child-probe` that runs the existing box probe and agent probe there (P13). The outcome is written
   by a new store writer, `record_target_probe`, together with the image digest in a new `target.image_digest`
   column (P12). An agent not logged in yields D4's login command (P14).
5. **Local runs are unchanged**, and `RUNNABLE_KINDS` is unchanged (M2).

## Shared decisions

Every brief carries this section.

### From the PRD and its neighbours

| D | What M1 does with it |
|---|---|
| D1 | No Settings form in M1 (M3). Tests create targets with `create_target` + `attach_child_box`. |
| D2 | One container per run, created at `prepare`, removed at the run's end, at cancel, and by the sweep (P10, P11). |
| D3 | Linux only: `HostUser::current` refuses on any other OS with `not_linux()` (P8). |
| D4 | Logins live on the per-target home volume `htui-home-<target>`. `login_command` prints the exact `docker run --rm -it` (P14). |
| MOD-132 | `seed`, `collect`, `clear_unfinished`, `adopt_own` are used unchanged. They pass `target_dir` **relative** (`htui-runs/<run>/<repo>`), and `under_runs` requires that, so the channel resolves relative paths against `/htui` (P2). |
| MOD-130 | `Target.probed_at` / `probe_error` and the `docker` tag on the host decide `status_with` unchanged. M1 adds the writer that sets them (P12). |
| ANA-42 §7.6 | The probe is the existing box probe run on the target through a version-matched `htui` helper (P13). |

### Decisions this plan takes

- **P1 — names and labels.** All names are derived, so no state is kept to find them again:
  - run container and run volume `htui-run-<run uuid>`;
  - home volume `htui-home-<target uuid>`;
  - probe container `htui-probe-<target uuid>`;
  - labels on every container and volume htui creates: `htui.box=<this box id>`,
    `htui.role=run|probe|home`, `htui.run=<run>` (run role), `htui.target=<target>`.
  - The sweep filters on `htui.box` and `htui.role=run`, so it never touches another box's containers or anything a
    person made. `scripts/hr` names a compose project per run (`hr-<item>`) and removes it with `down -v`. Labels
    are the docker-native equivalent without compose.
- **P2 — where the clone lives: a per-run named volume at `/htui` (`docker::RUN_ROOT`).**
  - Every `docker exec` carries `-w /htui`, so MOD-132's relative `htui-runs/<run>/<repo>` resolves to
    `/htui/htui-runs/<run>/<repo>`, as the stand-in resolves it against its home.
  - `clone_path` answers that absolute in-container path, and `register_clone` records it as the child box's
    `repo_box_path`.
  - Reasons for a volume over the container's own filesystem:
    - a volume avoids overlayfs copy-up on every git object write;
    - an arbitrary image has no directory an arbitrary UID can write except `/tmp`;
    - the volume is labelled, so the sweep can remove it even after its container is gone;
    - M2's step worktrees live in the same volume.
  - The `TargetChannel` doc's "Paths are absolute" is amended to say that a relative path resolves against the
    channel's working directory, which a real channel fixes (`docker exec -w`).
- **P3 — the run container.** `docker run -d` with:
  - `--name htui-run-<run>`, the P1 labels, `--init`, `--pull never`, `--user <uid>:<gid>`, `-e HOME=/home/htui`;
  - `--mount type=volume,src=htui-run-<run>,dst=/htui` and `--mount type=volume,src=htui-home-<target>,dst=/home/htui`;
  - `--mount type=bind,src=<helper>,dst=/opt/htui/bin/htui,readonly`, the helper being this box's `htui` (M2's
    relay needs it, P18);
  - `--entrypoint sleep <image digest> 2147483647`.

  Reasons for these flags:
  - `--init` reaps the orphans `docker exec` children leave behind (hr's `init: true`).
  - The entrypoint is overridden so an image's own entrypoint script never runs. A numeric `sleep` works in both
    coreutils and busybox.
  - No network, capability or resource flags: egress and limits are out of scope (PRD).

  New named volumes are mounted root-owned when the image has no such directory, which is why hr's compose has a
  one-shot `init` service that chowns them. So right after create, one root exec runs
  `docker exec -u 0:0 <ctr> chown <uid>:<gid> /htui /home/htui`. It is not recursive, and it is the only exec that
  is not the host UID.
  - `ensure_run` is idempotent:
    - a running container is used as it is;
    - an `exited` or `created` one is started with `docker start`;
    - an absent one is created;
    - a name conflict, from a racing creator, is inspected once more.
- **P4 — the image.** The target's locator holds the image reference: `{"image": "<ref>"}`
  (`DockerLocator::of(&Target)`). The probe reads its image ID with
  `docker image inspect --format '{{.Id}}' <ref>`, which gives `sha256:<64 hex>`. It pulls only when the image is
  absent here. The ID is stored as `target.image_digest` (P12).
  - Run containers are created from that digest with `--pull never`, so a run uses exactly the image whose tools,
    tags and agents the probe recorded. A rebuilt or re-pulled tag needs a new probe before runs use it.
  - A digest no longer present here is a prepare refusal (`image_gone`) that says to probe again. A target never
    probed has no digest and is refused with `never_probed`. M2's run-start gate refuses it earlier, through
    `status_with`.
- **P5 — exec wrapper and deadline kill.** Every channel exec is
  `docker exec [-i] -w /htui <ctr> sh -c "$EXEC_WRAPPER" htui-exec <token> <argv…>`, with no `--` after the
  container. `<token>` is a fresh uuid. `-i` is given only for `StdinFrom::File`. The wrapper:
  ```sh
  t=$1; shift; p="${TMPDIR:-/tmp}/htui-exec-$t.pid"
  command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
  echo $$ >"$p"; "$@"; s=$?; rm -f "$p"; exit $s
  ```
  On `TimedOut` or `OverCap`, after the local client is killed, the channel runs
  `docker exec <ctr> sh -c "$KILL_SCRIPT" htui-kill <token>`, which does
  `kill -s KILL -- -"$(cat "$p")"` and then `rm -f "$p"`, under `KILL_TIMEOUT` (10 s), best effort and logged on
  failure. The group kill relies on the process `docker exec` starts being a session and group leader inside the
  container (runc calls `setsid` for it). **Unverified here:** T8's live test pins it. If the live test refutes it,
  the fallback is to require `setsid -w` from util-linux in the probe and prefix the wrapper with it. Container
  removal at the run's end is the backstop either way.
- **P6 — failures of docker itself are errors, not exit codes.** `docker::cli::classify(code, stderr)` looks at the
  first non-empty stderr line and answers `Some(ChannelError)` only for docker's own failures:
  - `Cannot connect to the Docker daemon` or `error during connect` → `Unreachable(docker_unreachable(..))`;
  - `No such container` (exit 1 from `exec`, `inspect` and `start`) or `is not running` / `is paused` →
    `Unreachable(container_gone|container_stopped(name))`;
  - exit 126 or 127 with `OCI runtime exec failed` (no `sh` in the image) → `Spawn`;
  - exit 127 with the wrapper's own `htui-exec: <prog>: not found` → `Spawn(program_not_found(prog, ctr))`;
  - a docker binary that cannot start → `Unreachable(no_docker_cli(..))`.

  Anything else is the command's answer: `git` exits 1 and 128 and the wrapper passes them through. When an exec
  is classified as an error, a `StdoutTo::File` it created is removed, as the channel contract requires. The exact
  messages are pinned against the fake CLI, and T8 re-pins them against real docker (**unverified here**).
- **P7 — locating docker, and the docker client's environment.**
  - `DockerCli::locate(&ProbeEnv)` resolves `docker` on `PATH` with the box probe's own resolver
    (`probe::resolve_tool` over `ToolProbe::Path { names: ["docker"], version: None }`).
  - `DockerCli::at(path)` is for tests (the fake) and for M2's wiring.
  - Podman is not driven. The `docker` tag fires on `docker` or `podman` (`box_probe/spec.json`), so a podman-only
    box gets a probe failure, `no_docker_cli()`, which says that MOD-44 drives the docker CLI. A `docker` shim
    that podman-docker installs is found and used as docker.
  - The client process inherits this process's environment minus `htui_core::secret::HTUI_OWN_ENV`: it needs
    `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG` and `HOME` for its config. `docker exec` passes nothing
    implicitly into the container.
- **P8 — UID, GID and platform.** `HostUser::current()` reads `rustix::process::getuid()` and `getgid()` (the
  workspace's `rustix` with `process`, already in the graph; added to `htui-agent` under `cfg(unix)`). On any OS but
  Linux it answers `Err(not_linux())` (D3). A root htui gives `0:0`, which is allowed.
- **P9 — the stand-in's supervision becomes shared.** `Sink`, `TailBuffer`, `open_stdin`, `feed`, `supervise`,
  `pump`, `read_tail`, `kill_within_grace`, `spawn_supervised`, `Waited` and `Stop` move out of
  `#[cfg(feature = "test-support")] mod stand_in` into a private, ungated `target_channel/supervise.rs`
  (`pub(crate)`). `StandInChannel` and `DockerCli` both run their child through it. The stand-in's behaviour and
  its tests are unchanged.
- **P10 — the lifecycle seam on `TargetOps`** (`htui-orch/src/target/ops.rs`). There are three new required
  methods, and `ChannelFactory` and both request types gain the run:
  ```rust
  pub type ChannelFactory =
      Box<dyn Fn(&TargetBinding, RunId) -> Result<Arc<dyn TargetChannel>, ChannelError> + Send + Sync>;
  pub struct PrepareRepo { pub run: RunId, /* fields as today */ }
  pub struct CollectRepo { pub run: RunId, /* fields as today */ }
  pub trait TargetOps: Send + Sync + fmt::Debug {
      // clone_path, prepare, collect as today, plus:
      /// Makes the run's place on the target exist and run; idempotent. `Err` is the sentence.
      fn open<'a>(&'a self, binding: &'a TargetBinding, run: RunId) -> OpsFuture<'a, Result<(), String>>;
      /// Removes the run's place on the target; idempotent, an absent one is `Ok`.
      fn release<'a>(&'a self, run: RunId) -> OpsFuture<'a, Result<(), String>>;
      /// The runs whose place this box's targets still hold (the sweep's input).
      fn held<'a>(&'a self) -> OpsFuture<'a, Result<Vec<RunId>, String>>;
  }
  /// What a transport with per-run state adds to `ChannelTargets` (MOD-44's container).
  pub trait RunHost: Send + Sync + fmt::Debug { /* open, release, held: the same three signatures */ }
  impl ChannelTargets { pub fn with_host(self, host: Arc<dyn RunHost>) -> Self; }
  ```
  - Without a host, `ChannelTargets` answers `open` and `release` with `Ok(())` and `held` with an empty list. That
    is the stand-in's behaviour, so MOD-132's tests keep their meaning.
  - `FakeTargets` logs lifecycle calls in a **separate** log, `lifecycle() -> Vec<HostCall>`, with
    `HostCall::{Open { target, run, after_calls: usize }, Release { run }}`, where `after_calls` is
    `calls().len()` at the time of the call. It is scriptable with `refuse_open(reason)`, `refuse_release(reason)`,
    `hold(run)` and `refuse_held(reason)`. `TargetCall` and every exact `calls()` assertion stay untouched; the
    exhaustive matches at `conformance.rs:21612` and `:21624` are why.
  - `release` takes only the run: a retired or deleted target still gets its container removed.
- **P11 — engine hooks** (`engine/target.rs`, `engine.rs`):
  - `prepare_stage`: once the binding and `targets` are known, and before the repo loop, `targets.open(&binding,
    run)`. On `Err(why)` the run fails through `prepare_refusal` with `prepare_refused(target, why)`.
  - `prepare_refusal` ends with a best-effort `targets.release(run)`, logged on failure. A refused prepare never
    reaches `cleanup_now`, since `run_to_rest` returns its rest directly.
  - `collect_leased`: one `open` before the loop. On `Err(why)` every `requested` row settles `Refused { reason:
    why }`, so the run stays parked and can be collected again.
  - `cleanup_now`: after the isolator's cleanup, when `targets` is `Some`, read the run. If it is driven and its
    status is terminal, `targets.release(run)`, with a failure logged. Every terminal path of the engine reaches
    `cleanup_now`: done, failed, cancel, rejection and the walk's settle (its callers in `engine.rs`). Local runs
    pay one more read only when `targets` is `Some`, and in production it is `None`.
  - `pub async fn Engine::sweep_run_hosts(&self) -> Result<Vec<RunId>, EngineError>` (`engine/target.rs`).
    - `targets.held()`; on an error, warn and answer an empty list.
    - For each run: a missing row or a terminal status is released and listed; a live run is kept.
    - A non-terminal run is never touched, so a run reset to `queued` reuses its container at the next prepare
      (`seed` reuses or adopts the clone).
  - **Not in M1:** the worker's `sweep_once` calling it, and `Kit::engine` passing `targets: Some(..)`. Both are
    M2's production wiring.
  - **A run that fails mid-walk loses its uncollected clone with its container.** That is D2's removal at the
    run's end; the item note of the failure is unchanged.
- **P12 — the store: `target.image_digest` and `record_target_probe`.**
  - Migration `0053_target_image_digest.sql`:
    - `ALTER TABLE target ADD COLUMN image_digest TEXT CONSTRAINT chk_target_image_digest CHECK (image_digest IS
      NULL OR image_digest ~ '^sha256:[0-9a-f]{64}$')`;
    - `chk_target_local_no_digest CHECK (kind <> 'local' OR image_digest IS NULL)`;
    - a `COMMENT ON COLUMN`.
  - Cache migration `0016_target_image_digest.sql` adds the column to the mirror, since `target` is mirrored.
  - `Target` gains `pub image_digest: Option<String>`.
  - New model types (`model/target.rs`, re-exported):
    ```rust
    pub struct TargetProbe { pub target: TargetId, pub at: DateTime<Utc>, pub outcome: TargetProbeOutcome }
    pub enum TargetProbeOutcome {
        Probed { child: BoxProbe, os_family: OsFamily, arch: String, image_digest: String },
        Failed { error: String },
    }
    ```
  - `WriteStore::record_target_probe(&self, probe: &TargetProbe) -> Result<Target>` has no default body, like every
    `WriteStore` method. It is implemented by MemStore, PgStore, Writer, UsageSpy and SpyStore (the last two
    delegate).
  - It is one transaction, and it refuses in this order, writing nothing on a refusal:
    1. an unknown target is `NotFound { entity: "target" }`;
    2. the local kind is `target_takes_no_probe`;
    3. a retired target is `target_retired`;
    4. no bound box is `target_not_bound`;
    5. `child.box_id != target.box_id` is `probe_of_another_box`;
    6. a digest of the wrong shape is `image_digest_refused`;
    7. an empty error, or one with a NUL, is refused;
    8. `record_box_probe`'s own `Constraint`s apply.
  - `Probed` writes:
    - on the child box: `os_family`, `arch` and every column `record_box_probe` writes, with `box_tool` replaced
      (the `record_box_probe` body, shared);
    - on the target: `probed_at = at`, `probe_error = NULL`, `image_digest`.
  - `Failed` writes `probed_at = at` and `probe_error = error`, and keeps the digest. The status is `Unreachable`
    either way.
  - `target.updated_at` moves (its trigger), which stales an open target editor. That is the price of the probe
    columns living on `target` (MOD-130 OQ4), and M3's form re-reads on `Stale`.
- **P13 — the probe runs inside the image.** It has two halves:
  - **Inside the container** (`htui-agent/src/box_probe/child.rs`, and the hidden `htui child-probe`).
    - Stdin is a `ChildProbeInput` JSON: `protocol`, the child `box_id`, the stored `box_probe_spec` overlay, the
      enabled `Agent` rows, the child's existing `AgentBox` rows, and `now`.
    - It runs `probe_box` (`SystemHardware::host()`, `ProbeEnv::host`) and then `probe_agent` one agent at a time
      (`SpawnTier2`), mirroring `probe_agents_on` (`crates/htui/src/agent_worker.rs:3482`).
    - Stdout is a `ChildProbeReport` JSON: `protocol`, `os_family`, `arch`, `htui_version`, `spec_error`, the
      `BoxProbe`, and one `ChildAgentOutcome::{Row(AgentBox), Kept { agent, reason }}` per agent.
    - It touches no store, keyring, log file or network, and writes nothing but stdout.
  - **From this box** (`htui-agent/src/docker/probe.rs`, `probe_target`), in order:
    1. read the image ID, pulling only when the image is absent (P4);
    2. `docker volume create` of the home volume with its labels;
    3. `docker rm -f htui-probe-<target>` to clear a leftover;
    4. create the probe container as P3 does, without a run volume, with workdir `/home/htui`, and run the chown
       exec;
    5. run `/opt/htui/bin/htui --version` through a `DockerChannel`. A failure is `helper_cannot_run(image,
       last line)`, which is how a libc mismatch shows;
    6. run `/opt/htui/bin/htui child-probe`, with stdin from a scratch file and stdout to a `StdoutTo::File`
       (cap 4 MiB) under `PROBE_TIMEOUT` (5 min), and parse the report;
    7. refuse a report whose tools lack `git` with `image_lacks_git(image)`, since prepare needs git;
    8. `docker rm -f` the probe container on every path, through a drop-safe guard that the caller awaits.
  - `record_probe(store, binding, &outcome, at)` writes each `Row` with `upsert_agent_box` first, then
    `record_target_probe`. That order means a target that reads ready already has its agent rows. A failure writes
    `Failed { error }`.
  - One probe per target at a time: a second probe removes the first one's container, and the first then fails
    with a channel sentence. The person probes again.
- **P14 — the login hint (D4).** It is derived and never stored. `login_hints(host, binding, rows, agents)` lists
  every child `agent_box` row whose probe `status` is `unauthenticated`, with
  `login_command(program, user, target, image_ref)`:
  `docker run --rm -it --user <uid>:<gid> -e HOME=/home/htui -v htui-home-<target>:/home/htui --entrypoint sh <image
  ref> -l`. The text after it is `then log in to <agent name> there as its vendor documents`, plus the probe's auth
  method names when there are any.
  - htui knows no agent's login argv, and `R-AGT-5` forbids branching on a name.
  - The image **reference** is used, not the digest: it is the readable command and the volume is what persists.
  - M3's form renders it.
- **P15 — install inside the container (PRD OQ, fact check).** Only MOD-179's manager routes can work against the
  home volume: `mise_github`, `mise_pipx` and `uv_tool`. They run as argv through a container with the home volume,
  as the host UID, write under `$HOME`, and need no root.
  - `brew_cask` and `scoop_bucket` never apply on Linux.
  - The tool `archive` route and every agent install (ACP registry archive) unpack on this box's disk, and the
    container cannot see that disk: Q-1.
  - **M1 ships no install code.** The verb, its consent (`R-AGT-10`) and the route filter belong with M3's form,
    the first surface that can ask.
- **P16 — testing without docker.** `htui_agent::docker::testkit` (feature `test-support`) holds
  `FAKE_DOCKER: &str`, a POSIX `sh` script, and `FakeDocker`, which writes it with `write_executable` (the
  test's own `#[path]` include) and reads its state. Its behaviour:
  - It keeps its state under its own directory: `containers/<name>` (status and labels), `volumes/<name>`,
    `images/<ref>` (the ID), `pullable/<ref>`, `fail/<subcommand>` (a one-shot code and stderr), an optional
    `helper` executable that stands in for `/opt/htui/bin/htui`, and `calls.log`, which records each call's argv
    with `\x1f` between arguments and `\x1e` after the last.
  - It implements `run -d`, `start`, `rm -f`, `container inspect -f {{.State.Status}}`, `image inspect --format
    {{.Id}}`, `pull`, `volume create|rm|ls --filter label=… --format {{.Label "…"}}`, `ps -a --filter … --format …`
    and `exec`.
  - `exec` checks the container's state and answers docker's messages for a missing or stopped container. It maps
    `-w <dir>` to `<root>/<ctr><dir>`, sets `HOME` and `TMPDIR` under `<root>/<ctr>`, swaps the helper path, and
    answers `chown` with exit 0. It runs the argv under `setsid -w` (util-linux), as runc would, so the group kill
    has a group.
  - `FakeDocker` API: `new(dir)`, `program()`, `calls() -> Vec<Vec<String>>`, `add_image(ref, id)`,
    `pullable(ref, id)`, `set_status(ctr, status)`, `fail_next(sub, code, stderr)`, `helper(script)`,
    `container_dir(ctr) -> PathBuf`.
  - Live tests sit in `docker_live` modules in `htui-agent`, `htui-orch` and `htui`, `#[ignore]`d, each with a
    module-level `ONE_AT_A_TIME` lock. A new nextest group, `live-docker` (`max-threads = 1`), has the filter
    `binary(it) and test(/^docker_live::/)`. Images come from `HTUI_TEST_DOCKER_IMAGE` (glibc with git, default
    `buildpack-deps:bookworm-scm`) and `HTUI_TEST_DOCKER_MUSL_IMAGE` (default `alpine/git`), read and never set.
- **P17 — sentences.** One named `pub fn … -> String` per new sentence (house style), each naming the target or
  the container: `no_docker_cli`, `docker_unreachable`, `container_gone`, `container_stopped`,
  `program_not_found`, `docker_failed(verb, line)`, `not_linux`, `no_image(target)`, `never_probed(target)`,
  `image_gone(target, image, digest)`, `helper_cannot_run(image, line)`, `image_lacks_git(image)`,
  `probe_output_unreadable(why)`; and in the store `target_takes_no_probe`, `target_not_bound`,
  `probe_of_another_box`, `image_digest_refused`. Docker's stderr is escaped before it reaches a sentence, as
  `escape_controls` does in `target/util.rs`. No agent name and no `zeta` literal appear anywhere in code
  (`R-AGT-5`, the `htui-agent` extensibility test).
- **P18 — seams kept open for M2 and M3** (not built here):
  - **The relay mount.** The container is per run but sockets are per session, and a bind mount cannot be added to
    a running container. So M2 adds a per-run relay directory to `ContainerSpec.binds` at creation; M1 builds
    `binds` as a list with the helper as its only entry.
  - **Per-exec secrets.** `DockerChannel::exec_argv` takes its argv parts from one builder,
    `DockerExec { container, workdir, user, env_names }`. M2's launch decorator reuses it with `-e NAME` and the
    client environment.
  - **Step worktrees.** `repo_box_path` for the child box is per run. Two concurrent runs on one docker target
    overwrite each other's row, so M2's step worktrees must read the clone from `run_collect.target_dir`, not from
    `repo_box_path` (Risks).
  - `Engine::sweep_run_hosts` exists; the worker's sweep calls it in M2.
  - `record_probe` takes the agents and existing rows as arguments; M3's agent-worker request reads them.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Channel and supervision | `crates/htui-agent/src/target_channel.rs:252` `StandInChannel`, `:538` `supervise`, `:719` `spawn_supervised` | argv-only exec, tail/file sinks, group kill on deadline |
| `TargetOps` and `ChannelTargets` | `crates/htui-orch/src/target/ops.rs:126` | factory per binding, `run_root` closure, boxed futures |
| Prepare and collect stages | `crates/htui-orch/src/engine/target.rs` `prepare_stage`, `prepare_refusal`, `collect_leased` | where `open` and `release` slot in |
| Terminal cleanup | `crates/htui-orch/src/engine.rs:10418` `cleanup_now` (every terminal path reaches it) | best-effort, logged |
| Fakes | `crates/htui-orch/src/fake.rs:2605` `FakeTargets`, `:3303` `driven()`, `:3384` `enqueue_driven` | scripted answers, a call log |
| End to end over a channel | `crates/htui-orch/tests/it/target_run.rs:128` `Fixture::new` (its `ChannelTargets::new` at `:219`) | real git, driven run, collect |
| Box probe write | `crates/htui-core/src/store/mem.rs:3385`, `crates/htui-store/src/pg/write.rs:4431` `record_box_probe` | one transaction, `NotFound` before `Constraint` |
| Probe orchestration | `crates/htui/src/agent_worker.rs:3482` `probe_agents_on`, `:3563` `run_box_probe` | spec, box probe, agents one at a time |
| Early CLI verb (stdout is protocol) | `crates/htui/src/lib.rs:114` (`mcp`), `crates/htui/src/main.rs:105` `exit_code`, `EmitExit` | exits 2/1, never Sentry |
| Live lock | `crates/htui-agent/tests/it/isolation_live.rs:97` `ONE_AT_A_TIME` | module-level mutex |
| Volume ownership and init | `docker/hr/compose.hr.yaml` (`init` service chown, `init: true`, `user:`) | root-owned volume roots |
| Migration | `crates/htui-store/migrations/0040_execution_targets.sql` (the `target` table, comment style), cache `0014_execution_targets.sql` | |
| Fixture executables | `tests/rust/write_executable.rs` via `#[path]` in each `tests/it/main.rs` | never `fs::write` + `chmod` |

## Tasks

Every task's check also runs `cargo fmt -p <crates> -- --check` and both clippy forms on its crates:
`cargo clippy -p <crate> --all-features --all-targets -- -D warnings` and `cargo clippy -p <crate> -- -D warnings`.
Every task that touches pub docs runs `bash scripts/gate.sh --only doc`.

### T1 — Store: `target.image_digest` and `record_target_probe` (foundation)

- **Depends on**: none.
- **Files**:
  - `crates/htui-core/src/model/target.rs`: `Target.image_digest`, `TargetProbe`, `TargetProbeOutcome`, the four
    store sentences, and a unit-test `target()` literal;
  - `crates/htui-core/src/model/mod.rs`: re-exports;
  - `crates/htui-core/src/seed.rs`: the local target literal, `image_digest: None`;
  - `crates/htui-core/src/store/{traits,mem,conformance}.rs`;
  - `crates/htui-core/tests/it/mem_store.rs`: the `CASES` pin at `:77` (453);
  - `crates/htui-store/migrations/0053_target_image_digest.sql` (new);
  - `crates/htui-store/cache_migrations/0016_target_image_digest.sql` (new);
  - `crates/htui-store/src/pg/{write,read}.rs`: every `target` SELECT and RETURNING (`read.rs:1452`, `:1475`;
    `write.rs:2438`, `:2468`, `:4817`, `:4876`, `:5095`, `:5521`) and the new writer;
  - `crates/htui-store/src/writer.rs`;
  - `crates/htui-store/src/cache/read.rs`: `TARGET_SELECT` at `:201` and the row map at `:214`;
  - `crates/htui-store/src/cache/refresh.rs`: the target columns at `:589`, `:598` and `:620`;
  - `crates/htui-store/.sqlx/*`;
  - `crates/htui-store/tests/it/{pg_conformance,migrations,connect}.rs`;
  - `crates/htui-agent/src/conformance.rs`: `UsageSpy` delegates;
  - `crates/htui-agent/tests/it/recorder.rs`: `SpyStore` delegates;
  - `image_digest: None` in the remaining `Target {` literals: `crates/htui-orch/src/engine.rs:1706`,
    `crates/htui-orch/src/fake.rs:5851`, `crates/htui-orch/tests/it/target_ops.rs:74`, and any other the compiler
    names.
- **Add**: P12 exactly. The `record_box_probe` bodies become a shared private helper in each store, so the two
  writers cannot drift. `TargetProbeOutcome` derives `Debug, Clone, PartialEq`.
- **Tests first** (new store `CASES` entries, run on both stores):
  - `Probed` fills the child box (`os_family` from NULL to `linux`, `arch`, tags, tools) and the target
    (`probed_at`, `probe_error` NULL, `image_digest`), and leaves the parent machine untouched;
  - `status_with(TargetKind::ALL, ..)` is `Ready` after it when the host carries the `docker` tag, and
    `Unreachable` after a `Failed`;
  - `Failed` sets the error and keeps the digest; a later `Probed` clears the error;
  - each refusal in P12's order writes nothing (unknown, local, retired, unbound, another box's probe, bad digest,
    empty error, a repeated tool name);
  - an existing `box_tool` set is replaced, never merged;
  - the migration's CHECKs refuse a malformed digest and a digest on the local row (Postgres only).
- **Pins** (a new migration):
  - `crates/htui-store/tests/it/migrations.rs`:
    - the `applied` list at `:156` gains `53`;
    - `Pending(52)` / `MigrationsPending(52)` and the "fifty-two … 0052_subgraph_nodes.sql" wording move at
      `:4784-4785`, `:4885-4886`, `:4894-4895` and `:4917-4918`;
    - the `_sqlx_migrations` count at `:5068-5070`;
    - if a cache test reads the latest mirror's `target` columns (`:8410`, `cache_0014_…`), its list gains
      `image_digest`;
    - a new column comment joins the matching comment list if the file pins one per migration.
  - `crates/htui-store/tests/it/connect.rs:140-141`, `:154-157` and `:241-242`.
  - `TABLES` (65) does not move, and nor does `connection__confirm`, which counts mirrored tables (25), not
    columns. `CASES` moves +N at `mem_store.rs:77` and `pg_conformance.rs:106`, with the tally message.
- **`.sqlx`**: regenerate against a migrated scratch database on the sandbox Postgres. Run
  `psql -h localhost -p 5439 -U postgres -c 'create database htui_sqlx'`, then
  `DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx migrate run --source
  crates/htui-store/migrations`, then in `crates/htui-store` `cargo sqlx prepare -- --all-targets --all-features`
  with the same URL.
- **Check**:
  - `cargo nextest run -p htui-core --all-features`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or
    test(/^migrations::/) or test(/^connect::/) or test(/^cache::/))'`;
  - `cargo check -p htui-orch -p htui-agent -p htui-worker -p htui --all-features --tests`;
  - fmt and clippy on `htui-core`, `htui-store`, `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T2 — The docker channel: shared supervision, `DockerCli`, `DockerChannel`, the fake CLI

- **Depends on**: none.
- **Files**:
  - `crates/htui-agent/src/target_channel.rs`: the doc amendment of P2 (relative paths) and P6; `mod supervise;`;
    `stand_in` uses it;
  - `crates/htui-agent/src/target_channel/supervise.rs` (new, P9);
  - `crates/htui-agent/src/docker.rs` (new): the module root, `RUN_ROOT`, `HOME_DIR`, `HELPER_PATH`, the label
    keys, the P1 name functions, the P6/P7 sentences, `pub mod cli; pub mod channel;`, and
    `#[cfg(feature = "test-support")] pub mod testkit;`;
  - `crates/htui-agent/src/docker/cli.rs` (new);
  - `crates/htui-agent/src/docker/channel.rs` (new);
  - `crates/htui-agent/src/docker/testkit.rs` (new, P16);
  - `crates/htui-agent/src/lib.rs`: `pub mod docker;`;
  - `crates/htui-agent/tests/it/docker_channel.rs` (new);
  - `crates/htui-agent/tests/it/main.rs`.
- **Add**:
  ```rust
  // docker/cli.rs
  pub struct DockerCli { program: PathBuf }
  impl DockerCli {
      pub fn at(program: impl Into<PathBuf>) -> Self;
      pub async fn locate(env: &ProbeEnv) -> Result<Self, ChannelError>;      // P7
      pub fn program(&self) -> &Path;
      /// `docker <args…>` on this box, stdout as a tail, classified (P6).
      pub async fn run(&self, verb: &'static str, args: &[String], timeout: Duration)
          -> Result<ExecOutput, ChannelError>;
      pub(crate) async fn run_spec(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError>;
  }
  pub fn classify(code: Option<i32>, stderr: &str, container: &str) -> Option<ChannelError>;
  // docker/channel.rs
  pub const EXEC_WRAPPER: &str; pub const KILL_SCRIPT: &str; pub const KILL_TIMEOUT: Duration;
  pub struct DockerExec<'a> { pub container: &'a str, pub workdir: &'a str, pub user: Option<&'a str>,
                              pub env_names: &'a [String], pub stdin: bool }
  impl DockerExec<'_> { pub fn argv(&self, token: &str, command: &[String]) -> Vec<String>; }
  pub struct DockerChannel { /* cli, container, workdir */ }
  impl DockerChannel { pub fn new(cli: DockerCli, container: String, workdir: String) -> Self; }
  impl TargetChannel for DockerChannel { /* describe: "container <name>" */ }
  ```
  - `exec` builds the argv with `DockerExec`, then hands the spec's stdin and stdout to the shared supervision
    with argv `[docker, exec…]`.
  - On `TimedOut` or `OverCap` it runs the kill exec (P5); a kill failure is a `warn`, and the original error is
    returned.
  - On a classified exit it removes the stdout file and answers the error.
- **Tests first** (`docker_channel::`, over `FakeDocker`):
  - the argv is pinned: `exec -w /htui <ctr> sh -c <wrapper> htui-exec <uuid> git -C …`, `-i` only with a file
    stdin, and no `--` after the container;
  - a real command runs in the fake's mapped directory, and stdout, stderr and a non-zero exit pass through
    unclassified (`git` 1 and 128, `sh -c 'exit 127'` with other text);
  - a stdin file read from an offset reaches the command (mirror `target_channel.rs` stand-in cases);
  - `StdoutTo::File` past its cap is `OverCap`, the file is gone, and the kill exec is logged;
  - a deadline is `TimedOut` within the timeout plus the kill grace: the kill exec is logged, the pid file is
    gone, and no process of the exec's group is left;
  - a missing container is `Unreachable` naming it; so are a stopped container and a daemon that is down
    (`fail_next`); a program missing in the container is `Spawn`; a docker path that does not exist is
    `Unreachable(no_docker_cli)`;
  - `classify` unit tests in `cli.rs` cover each docker message and a lookalike that passes through;
  - the existing `target_channel::` cases pass unchanged.
- **Check**:
  - `cargo test -p htui-agent --all-features --test it -- docker_channel:: target_channel::`;
  - `cargo test -p htui-agent --all-features --lib docker::`;
  - fmt and clippy on `htui-agent`, the featureless clippy included, since the module is ungated;
  - `bash scripts/gate.sh --only doc`.

### T3 — The run container: `DockerHost`

- **Depends on**: T1 (`Target.image_digest` in the binding), T2.
- **Files**:
  - `crates/htui-agent/src/docker/container.rs` (new);
  - `crates/htui-agent/src/docker.rs`: `pub mod container;` and the P3/P4/P8 sentences;
  - `crates/htui-agent/Cargo.toml`: `rustix = { workspace = true }` under `[target.'cfg(unix)'.dependencies]`;
  - `crates/htui-agent/tests/it/docker_host.rs` (new);
  - `crates/htui-agent/tests/it/main.rs`.
- **Add**:
  ```rust
  pub struct HostUser { pub uid: u32, pub gid: u32 }
  impl HostUser { pub fn current() -> Result<Self, String>; }          // P8
  pub struct DockerLocator { pub image: String }
  impl DockerLocator { pub fn of(target: &Target) -> Result<Self, String>; } // no_image
  pub struct Bind { pub source: PathBuf, pub target: String, pub read_only: bool }
  pub struct ContainerSpec { pub name: String, pub labels: Vec<(String, String)>, pub image: String,
                             pub volumes: Vec<(String, String)>, pub binds: Vec<Bind>, pub workdir: String }
  pub struct DockerHost { /* cli, box_id, user, helper */ }
  impl DockerHost {
      pub fn new(cli: DockerCli, box_id: BoxId, user: HostUser, helper: PathBuf) -> Self;
      pub fn cli(&self) -> &DockerCli;
      pub fn user(&self) -> HostUser;
      pub fn channel(&self, run: RunId) -> DockerChannel;            // htui-run-<run>, RUN_ROOT
      pub fn run_spec(&self, binding: &TargetBinding, run: RunId) -> Result<ContainerSpec, String>;
      pub fn create_argv(&self, spec: &ContainerSpec) -> Vec<String>; // pure: P3's `run -d …`
      pub async fn ensure_home(&self, target: TargetId) -> Result<(), String>;
      pub async fn ensure_run(&self, binding: &TargetBinding, run: RunId) -> Result<(), String>;
      pub async fn remove_run(&self, run: RunId) -> Result<(), String>;
      pub async fn held_runs(&self) -> Result<Vec<RunId>, String>;
      pub(crate) async fn start_container(&self, spec: &ContainerSpec) -> Result<(), String>; // run -d + chown
  }
  pub fn login_command(program: &Path, user: HostUser, target: TargetId, image: &str) -> String; // P14
  ```
  - `ensure_run` follows P3 and P4:
    - inspect; then start, use or create;
    - before a create, `image inspect` the digest (`image_gone` if it is absent) and `volume create` both
      volumes with their labels;
    - `never_probed` when the target has no digest.
  - `remove_run` is `rm -f htui-run-<run>`, then `volume rm htui-run-<run>`; "No such" counts as done.
  - `held_runs` is the union of the `htui.run` labels on the `ps -a` and `volume ls` of
    `htui.box=<box>, htui.role=run`. An unparsable label is skipped with a `warn`.
- **Tests first** (`docker_host::`, over `FakeDocker`):
  - a fresh `ensure_run` issues this exact sequence: inspect (absent), image inspect of the digest, two volume
    creates, `run -d` with every P3 flag pinned, then the root chown exec;
  - a running container makes only one inspect; an exited one is started;
  - refusals: never probed, image gone, no image in the locator;
  - a name conflict on create is inspected again once;
  - `remove_run` is idempotent, and a missing container and volume are `Ok`;
  - `held_runs` reads both containers and volumes and ignores another box's;
  - every label carries this box's id;
  - `create_argv` binds the helper read-only at `/opt/htui/bin/htui`;
  - `login_command` text is pinned;
  - unit: `HostUser::current()` on Linux equals `rustix::process::getuid().as_raw()` and `getgid()`.
- **Check**:
  - `cargo test -p htui-agent --all-features --test it -- docker_host:: docker_channel::`;
  - `cargo test -p htui-agent --all-features --lib docker::`;
  - fmt and clippy, both forms, on `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T4 — The probe inside: `box_probe::child` and `htui child-probe`

- **Depends on**: none. It uses `BoxProbe`, `Agent` and `AgentBox` as they are.
- **Files**:
  - `crates/htui-agent/src/box_probe/child.rs` (new);
  - `crates/htui-agent/src/box_probe/mod.rs`: `pub mod child;`;
  - `crates/htui-agent/tests/it/child_probe.rs` (new);
  - `crates/htui-agent/tests/it/main.rs`;
  - `crates/htui/src/cli.rs`: `#[command(hide = true, name = "child-probe")] ChildProbe`;
  - `crates/htui/src/lib.rs`: the early dispatch beside `Mcp`, before logging, since stdout is the protocol;
  - `crates/htui/src/child_probe_cmd.rs` (new), with `ChildProbeExit` (2 for bad input or protocol, 1 otherwise);
  - `crates/htui/src/main.rs`: `exit_code` and `reports_to_sentry` arms (never Sentry);
  - `crates/htui/tests/it/child_probe_cmd.rs` (new);
  - `crates/htui/tests/it/main.rs`;
  - `docs/htui-cli.md`: a short "internal verbs" note, since it writes nothing.
- **Add**:
  ```rust
  pub const CHILD_PROBE_PROTOCOL: u32 = 1;
  #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
  pub struct ChildProbeInput { pub protocol: u32, pub box_id: BoxId, pub spec_overlay: Option<serde_json::Value>,
                               pub agents: Vec<Agent>, pub existing: Vec<AgentBox>, pub now: DateTime<Utc> }
  #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
  pub struct ChildProbeReport { pub protocol: u32, pub os_family: OsFamily, pub arch: String,
                                pub htui_version: String, pub spec_error: Option<String>, pub probe: BoxProbe,
                                pub agents: Vec<ChildAgentOutcome> }
  #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
  pub enum ChildAgentOutcome { Row(AgentBox), Kept { agent: AgentId, reason: String } }
  pub async fn probe_here(input: &ChildProbeInput, env: &ProbeEnv, hardware: &dyn HardwareSource,
                          tier2: &dyn Tier2, htui_version: &str) -> Result<ChildProbeReport, String>;
  ```
  - `probe_here` computes the spec as `spec::effective(spec::seed(), overlay)` and then calls `probe_box`. It
    calls `probe_agent` for each agent with its `existing` row.
  - `os_family` comes from the build target: `linux`, or another OS on a non-Linux build, which the host refuses.
    `arch` is `std::env::consts::ARCH`.
  - A protocol other than 1 is `Err`.
  - The `htui` verb reads all of stdin, then calls `probe_here` with `SystemHardware::host()`,
    `ProbeEnv::host(cwd)` and `SpawnTier2::default()`, then prints one JSON line. It writes no log file, touches no
    keyring, store or cache, and does not install the subscriber.
- **Tests first**:
  - `child_probe::` (`htui-agent`, `FixedHardware` and the crate's fake `Tier2`): the box id is echoed; tags
    follow the spec; an overlay changes the digest as on this box; each agent yields a `Row` with the child box
    id, or `Kept` for a manual row that resolved nothing; a wrong protocol is refused; the JSON round-trips.
  - `child_probe_cmd::` (`htui`, the real binary, `env!("CARGO_BIN_EXE_htui")`): stdin JSON gives exit 0 and
    stdout with exactly one JSON report (os `linux`, `htui_version` this build's); bad JSON and a wrong protocol
    exit 2 with an empty stdout; the verb is absent from `--help`.
  - `main.rs` unit: `ChildProbeExit` codes, and never reported to Sentry.
- **Check**:
  - `cargo test -p htui-agent --all-features --test it child_probe::`;
  - `cargo test -p htui --all-features --test it child_probe_cmd::`;
  - `cargo test -p htui --all-features --bin htui`;
  - fmt and clippy on `htui-agent` and `htui`;
  - `bash scripts/gate.sh --only doc`.

### T5 — The probe from here: `docker::probe`

- **Depends on**: T1 (`record_target_probe`), T3, T4.
- **Files**:
  - `crates/htui-agent/src/docker/probe.rs` (new);
  - `crates/htui-agent/src/docker.rs`: `pub mod probe;` and the P13 sentences;
  - `crates/htui-agent/tests/it/docker_probe.rs` (new);
  - `crates/htui-agent/tests/it/main.rs`;
  - `crates/htui/tests/it/docker_probe.rs` (new);
  - `crates/htui/tests/it/main.rs`.
- **Add**:
  ```rust
  pub const PROBE_TIMEOUT: Duration; pub const PULL_TIMEOUT: Duration; pub const PROBE_OUTPUT_CAP: u64;
  pub struct ProbeRequest<'a> { pub binding: &'a TargetBinding, pub spec_overlay: Option<serde_json::Value>,
                                pub agents: Vec<Agent>, pub existing: Vec<AgentBox>, pub scratch: PathBuf,
                                pub now: DateTime<Utc> }
  pub struct ChildProbe { pub image_digest: String, pub report: ChildProbeReport }
  pub async fn probe_target(host: &DockerHost, req: &ProbeRequest<'_>) -> Result<ChildProbe, String>;
  pub struct LoginHint { pub agent: AgentId, pub agent_name: String, pub command: String }
  pub fn login_hints(host: &DockerHost, binding: &TargetBinding, rows: &[AgentBox], agents: &[Agent])
      -> Vec<LoginHint>;
  pub struct TargetProbeSummary { pub target: Target, pub agents_written: usize, pub login: Vec<LoginHint> }
  pub async fn record_probe<S: WriteStore + ?Sized>(store: &S, host: &DockerHost, binding: &TargetBinding,
      agents: &[Agent], outcome: &Result<ChildProbe, String>, at: DateTime<Utc>)
      -> Result<TargetProbeSummary, StoreError>;
  ```
  - `probe_target` is P13's "from this box" steps 1 to 8. `record_probe` is P13's writes in order, and its
    `os_family` is the report's.
  - A report whose `os_family` is not `linux` is a failure (D3).
- **Tests first**:
  - `docker_probe::` (`htui-agent`, over `FakeDocker` with a `helper` script that prints a canned report built
    with serde in the test):
    - the argv sequence is pinned: image inspect, then pull and inspect again when the image is absent, the home
      volume create, `rm -f` of a leftover, `run -d`, chown, `--version`, `child-probe` with a file stdin, and
      `rm -f`;
    - a helper `--version` that exits 127 with a loader line is `helper_cannot_run(image, line)`;
    - no `git` in the report is `image_lacks_git`;
    - unparsable or empty output is `probe_output_unreadable`;
    - a timeout still removes the probe container, and so does every failure path (the last call is always
      `rm -f`);
    - `record_probe` on MemStore (create the target and attach its child first):
      - the child is filled, agent rows are written on the child box id, and the target's digest and `probed_at`
        are set;
      - `status_with` is `Ready` with the parent's `docker` tag;
      - a failure sets `probe_error`, so the status is `Unreachable`, and writes no agent row;
      - an `unauthenticated` row gives the pinned `login_command`.
  - `docker_probe::` (`htui`): `FakeDocker` whose helper is the real `CARGO_BIN_EXE_htui`; a full
    `probe_target` + `record_probe` over a demo `MemStore` gives a linux child box with tools and at least the
    `git` tool.
- **Check**:
  - `cargo test -p htui-agent --all-features --test it -- docker_probe:: child_probe::`;
  - `cargo test -p htui --all-features --test it docker_probe::`;
  - fmt and clippy on `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T6 — The engine seam: `open`, `release`, `held` and the sweep (foundation)

- **Depends on**: T1. It edits the same three files' `Target` literals; the work is otherwise disjoint.
- **Files**:
  - `crates/htui-orch/src/target/ops.rs`: P10;
  - `crates/htui-orch/src/engine/target.rs`: the P11 hooks and `sweep_run_hosts`;
  - `crates/htui-orch/src/engine.rs`: `cleanup_now` only;
  - `crates/htui-orch/src/fake.rs`: `FakeTargets` lifecycle, `HostCall`, and the `run` field in
    `prepare_req`/`collect_req` (`:5861`, `:5871`);
  - `crates/htui-orch/src/conformance.rs`: the new cases, `CASES`, the `case()` chain, the count pin at `:22943`,
    and the `PrepareRepo` literal at `:21789`;
  - `crates/htui-orch/tests/it/fake_conformance.rs`: the pin at `:18` (315);
  - `crates/htui-orch/tests/it/target_ops.rs`: the factory arity at `:94` and `:294`, the `run` field at `:119`
    and `:129`, and the new `RunHost` cases;
  - `crates/htui-orch/tests/it/target_run.rs`: the factory arity at `:220`.
- **Add**: P10 and P11 exactly. `ChannelTargets::with_host` keeps `new`'s signature apart from the factory
  closure.
- **Tests first**:
  - `target_ops::` over the stand-in:
    - with a recording `RunHost`, `open`, `release` and `held` are forwarded with the binding and run;
    - without one they are `Ok` no-ops and an empty list;
    - the factory receives the request's run.
  - Orch cases (MemStore, `driven()`):
    1. a driven run opens its target before its first prepare (`after_calls == 0`), once per walk;
    2. collecting every repo ends the run `done` and releases it exactly once;
    3. a refused open fails the run at prepare with `prepare_refused(target, why)`, no prepare call is made, and
       the run is released;
    4. a refused prepare releases;
    5. cancelling a parked driven run releases;
    6. a run failed by a step's failure releases;
    7. collect opens before its first collect call; a refused open there settles every requested repo `refused`
       with the sentence, the run stays parked, and a retry with the open answering collects;
    8. a local run never opens or releases;
    9. `sweep_run_hosts` over `held` = [a done run, a parked driven run, an unknown id] releases the first and the
       third and answers them, while a `held` error releases nothing and answers empty;
    10. a refused release is logged and the run's rest is unchanged.
  - `FakeTargets` unit tests in `fake.rs`.
- **Check**:
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or
    test(/^target_ops::/) or test(/^target_run::/))'`;
  - `cargo test -p htui-orch --all-features --lib -- fake:: engine::`;
  - `cargo test -p htui-worker --all-features --test it target_collect::`;
  - `cargo check -p htui-worker -p htui --all-features --tests`;
  - fmt and clippy on `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T7 — Docker targets end to end over the fake CLI

- **Depends on**: T3, T6.
- **Files**:
  - `crates/htui-orch/src/target/docker.rs` (new);
  - `crates/htui-orch/src/target.rs`: `pub mod docker;` and a doc line;
  - `crates/htui-orch/tests/it/target_docker.rs` (new);
  - `crates/htui-orch/tests/it/main.rs`.
- **Add**:
  ```rust
  impl RunHost for htui_agent::docker::container::DockerHost { /* ensure_run, remove_run, held_runs */ }
  /// ChannelTargets over one DockerHost: factory `|_, run| host.channel(run)`, run root `RUN_ROOT`, the host.
  pub fn docker_targets(host: Arc<DockerHost>, cli: Cli, checkouts: BTreeMap<RepoId, PathBuf>,
                        scratch: PathBuf) -> ChannelTargets;
  ```
- **Tests first** (`target_docker::`, real git, `FakeDocker`). The fixture mirrors `target_run.rs:128`, with
  `targets: Some(&docker_targets(..))`, and gives the target a digest through `record_target_probe`.
  - **The happy path:**
    - prepare creates `htui-run-<run>` and seeds `<fake>/root/htui-run-<run>/htui/htui-runs/<run>/<repo>`;
    - the child box's `repo_box_path` is `/htui/htui-runs/<run>/<repo>`;
    - the test commits in the mapped clone, `collect_run` brings `htui/item/<key>` home, and the run is `done`;
    - the last two docker calls are `rm -f htui-run-<run>` and `volume rm htui-run-<run>`, and the container's
      directory is gone.
  - Nothing in this box's checkout changes before collect.
  - Prepare with no digest fails the run with `never_probed`, and nothing is left behind.
  - Cancelling a parked run removes the container.
  - A container stopped between prepare and collect is started again by collect's `open`.
  - A container removed under a parked run, then collected, is refused with the channel's sentence and the run
    stays parked: the clone is gone, and the refusal says so.
  - The sweep removes the container of a run made terminal behind the engine's back, and keeps a live one.
  - The argv sequence of one whole run is pinned (the PRD's "no process left" metric over the fake).
- **Check**:
  - `cargo test -p htui-orch --all-features --test it -- target_docker:: target_run::`;
  - fmt and clippy on `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T8 — Live docker tests (owed on the host) and the nextest group

- **Depends on**: T5, T7.
- **Files**:
  - `crates/htui-agent/tests/it/docker_live.rs` (new) and `tests/it/main.rs`;
  - `crates/htui-orch/tests/it/docker_live.rs` (new) and `tests/it/main.rs`;
  - `crates/htui/tests/it/docker_live.rs` (new) and `tests/it/main.rs`;
  - `.config/nextest.toml`: the `live-docker` group and its override, with a comment in the file's style.
- **Add**: `#[ignore]`d cases, each holding its module's `ONE_AT_A_TIME` lock. Each skips with a message when
  `docker version` fails, as `isolation_live` treats a missing prerequisite. The images come from P16's
  variables.
- **Cases**:
  - `htui-agent`:
    - the P6 messages and codes of real docker (missing and stopped container, missing program, a git exit
      passing through);
    - P5's group kill: an exec of `sh -c 'sleep 300 & sleep 300'` under a 2 s deadline leaves no `sleep` in
      `docker exec <ctr> ps` (or `/proc` when there is no `ps`);
    - `ensure_run` volumes are owned by the host UID and GID, and a file written by an exec is too;
    - `remove_run` leaves no container or volume, and `held_runs` sees both before.
  - `htui` (the real binary as helper): a glibc image with git probes to a linux child box; the musl image fails
    with `helper_cannot_run`.
  - `htui-orch`: a full run (prepare, a commit through the channel, collect, `done`, the container gone); a
    cancel leaves no container; this box's checkout is unchanged before collect.
- **Check**:
  - `cargo nextest show-config test-groups --all-features` lists every `docker_live::` case under `live-docker`;
  - `cargo test -p htui-agent --all-features --test it docker_live::`,
    `cargo test -p htui-orch --all-features --test it docker_live::` and
    `cargo test -p htui --all-features --test it docker_live::` report only ignored cases in the sandbox;
  - fmt and clippy on the three crates.
- **Owed on the host** (done-report): `cargo nextest run --workspace --all-features --run-ignored only -E
  'test(/^docker_live::/)'`.

## Lane

There is one serial lane on `hr/MOD-44`: T1 → T2 → T6 → T3 → T4 → T5 → T7 → T8.

- **Parallelism is possible but not recommended.** T2, T4 and T6 are file-disjoint except
  `crates/htui-agent/tests/it/main.rs` (T2, T4). The serial order avoids the hidden coupling of `.sqlx`, the
  `docker.rs` module root (T2, T3, T5) and the `tests/it/main.rs` files.
- **Verifiers:**
  - T1 (`foundation`). Attack:
    - a `Probed` that writes the box but not the target, or the reverse;
    - a refusal that writes anything;
    - a CHECK one store enforces and the other does not;
    - the digest kept or cleared wrongly on `Failed`.
  - T6 (`foundation`). Attack:
    - a terminal driven run that is never released;
    - a local run that opens;
    - a sweep that releases a live run;
    - a collect after a refused open that loses a requested row;
    - an exact `calls()` assertion that moved.
- T2, T3, T4, T5, T7 and T8 go to the gate and the reviewer.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-core/src/model/{target,mod}.rs`, `seed.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/{traits,mem,conformance}.rs`, `tests/it/mem_store.rs` | UPDATE | T1 |
| `crates/htui-store/migrations/0053_target_image_digest.sql`, `cache_migrations/0016_target_image_digest.sql` | CREATE | T1 |
| `crates/htui-store/src/{pg/write,pg/read,writer,cache/read,cache/refresh}.rs`, `.sqlx/` | UPDATE | T1 |
| `crates/htui-store/tests/it/{pg_conformance,migrations,connect}.rs` | UPDATE | T1 |
| `crates/htui-agent/src/conformance.rs`, `tests/it/recorder.rs` | UPDATE | T1 |
| `crates/htui-agent/src/target_channel.rs`, `lib.rs` | UPDATE | T2 |
| `crates/htui-agent/src/target_channel/supervise.rs`, `docker/{cli,channel,testkit}.rs` | CREATE | T2 |
| `crates/htui-agent/src/docker.rs` | CREATE / UPDATE | T2 / T3, T5 |
| `crates/htui-agent/src/docker/container.rs`, `Cargo.toml` | CREATE / UPDATE | T3 |
| `crates/htui-agent/src/box_probe/child.rs` / `box_probe/mod.rs` | CREATE / UPDATE | T4 |
| `crates/htui-agent/src/docker/probe.rs` | CREATE | T5 |
| `crates/htui-agent/tests/it/{docker_channel,docker_host,child_probe,docker_probe,docker_live}.rs` | CREATE | T2, T3, T4, T5, T8 |
| `crates/htui-agent/tests/it/main.rs` | UPDATE | T2, T3, T4, T5, T8 |
| `crates/htui/src/{cli,lib,main}.rs`, `docs/htui-cli.md` | UPDATE | T4 |
| `crates/htui/src/child_probe_cmd.rs` | CREATE | T4 |
| `crates/htui/tests/it/{child_probe_cmd,docker_probe,docker_live}.rs` / `tests/it/main.rs` | CREATE / UPDATE | T4, T5, T8 |
| `crates/htui-orch/src/target/ops.rs`, `engine/target.rs`, `conformance.rs` | UPDATE | T6 |
| `crates/htui-orch/src/engine.rs`, `fake.rs` | UPDATE | T1 (literal), T6 |
| `crates/htui-orch/tests/it/target_ops.rs` | UPDATE | T1 (literal), T6 |
| `crates/htui-orch/tests/it/{fake_conformance,target_run}.rs` | UPDATE | T6 |
| `crates/htui-orch/src/target/docker.rs` / `target.rs` | CREATE / UPDATE | T7 |
| `crates/htui-orch/tests/it/{target_docker,docker_live}.rs` / `tests/it/main.rs` | CREATE / UPDATE | T7, T8 |
| `.config/nextest.toml` | UPDATE | T8 |

## Verified claims (2026-11-19, against the tree)

| Claim | Verdict | Evidence |
|---|---|---|
| MOD-132's verbs pass `target_dir` relative, and `clear_unfinished`/`adopt_own` require `htui-runs/…` relative | true | `target/seed.rs` `under_runs`; `target/ops.rs` `target_dir` |
| The stand-in's supervision is all inside `#[cfg(feature = "test-support")] mod stand_in` | true (P9 moves it) | `target_channel.rs:174-772` |
| `ChannelFactory` gets only the binding; `PrepareRepo`/`CollectRepo` carry no run | true (P10) | `target/ops.rs` |
| `ChannelTargets::new` call sites | 3 | `target_ops.rs:94`, `:294`; `target_run.rs:219` |
| `PrepareRepo`/`CollectRepo` literals | 6 | `engine/target.rs:342`, `:690`; `conformance.rs:21789`; `fake.rs:5862`, `:5872`; `target_ops.rs:119`, `:129` |
| `TargetCall` has exhaustive two-arm matches | true (P10 logs lifecycle apart) | `conformance.rs:21612`, `:21624` |
| `cleanup_now` is the sink of every terminal path, and a refused prepare does not reach it | true | callers of `cleanup_walk`/`settle_walk`; `run_to_rest` returns `prepare_stage`'s rest directly |
| No production writer sets `target.probed_at` / `probe_error` | true (MemStore's `set_target_probed`, `mem.rs:2048`, is the only one) | `git grep probe_error` |
| `record_box_probe` writes neither `os_family` nor `arch` | true (P12 writes both) | `mem.rs:3385`, `pg/write.rs:4431` |
| `BoxProbe`, `Agent`, `AgentBox` are serde types | true | `model/box_.rs:117`, `model/agent.rs:30`, `:66` |
| The latest migrations are 0052 and cache 0015; `target` is mirrored | true | `migrations/`, `cache_migrations/0014_execution_targets.sql` |
| `connection__confirm` counts mirrored tables, not columns | true (25 tables) | `crates/htui/tests/it/snapshots/it__connection__confirm.snap` |
| Store `CASES` 453 and orch `CASES` 315, with their pin sites | true | `mem_store.rs:77`, `pg_conformance.rs:106`; `conformance.rs:22943`, `fake_conformance.rs:18` |
| `WriteStore` impls | 5: MemStore, PgStore, Writer, UsageSpy, SpyStore | `relations implementations` and the MOD-132 plan |
| The `docker` tag fires on `docker` or `podman` | true | `box_probe/spec.json` `tags` |
| `ProbeStatus::Unauthenticated` exists; the only agent install source is the ACP registry | true | `probe.rs:296`; `install/plan.rs:75` |
| `rustix` with `process` is a workspace dependency, not yet one of `htui-agent`'s | true | `Cargo.toml:77`; `crates/htui-agent/Cargo.toml` |
| `htui` and `htui-orch` dev-dependencies enable `htui-agent/test-support` | true | `crates/htui/Cargo.toml:102`, `crates/htui-orch/Cargo.toml:57` |
| `Command` has no exhaustive match in `htui` | true (`if let` dispatch) | `lib.rs:114`, `main.rs:38` |
| `kill -s KILL -- -<pgid>` kills a `setsid` group in `dash` (P5) | true (probe, main thread) | `dash -c 'setsid sh -c "sleep 31 & sleep 31; wait" & …; kill -s KILL -- -$pg'`: rc 0, no `sleep` left; busybox not probed |
| nextest groups today | `live-qdrant`, `live-agent` | `.config/nextest.toml` |

**Not verified here (no docker in the sandbox). T8 pins each, and each has a stated fallback:**
- runc makes the `docker exec` process a session and group leader (P5);
- docker's exit codes and messages for a missing or stopped container and a missing program (P6);
- `docker run --pull never` is accepted;
- `kill -s KILL -- -<pgid>` works in dash and busybox `sh`;
- a fresh named volume's mount point is root-owned (taken from `compose.hr.yaml`'s comment);
- `docker volume create` of an existing name succeeds;
- `sleep 2147483647` is accepted by busybox;
- the test images' contents (glibc with git; musl).

## Validation

```bash
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-store --all-features
cargo nextest run -p htui-agent --all-features
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-worker --all-features
cargo nextest run -p htui --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh   # main thread, once for the lane
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| The sandbox cannot run docker, so P5 and P6 rest on unverified facts | Certain | The fake CLI pins the argv and messages; T8's live cases are owed on the host; P5 names its fallback (`setsid -w`) |
| A new migration moves count pins across crates | Certain | T1 lists them; the gate catches a straggler |
| `target.updated_at` moves on every probe and stales an open editor | Medium | Stated in P12; M3's form re-reads on `Stale` |
| `repo_box_path` of the child box is per run, so two concurrent runs on one docker target overwrite it | Medium (M2) | P18: M2 reads the clone from `run_collect.target_dir`; nothing in M1 reads it back |
| The image's libc cannot run this box's `htui` | Medium | P13 step 5 fails the probe with `helper_cannot_run`; the static helper stays deferred |
| A run failed mid-walk loses its uncollected clone | Medium | D2's removal at run end; stated in P11 |
| Leftover containers after a crash | Medium | P1 labels, `held` and `sweep_run_hosts`; M2 calls the sweep from the worker |
| Two probes of one target at once | Low | The second removes the first's container; the first fails with a sentence and is re-run |
| The stand-in's supervision move changes its behaviour | Low | Moved verbatim; the `target_channel::` cases are T2's regression check |

## Acceptance

- [ ] T1–T8 committed, each with its check green
- [ ] Gate green on the lane
- [ ] The `docker_live` cases listed as owed in the done-report
- [ ] `RUNNABLE_KINDS` unchanged, production `targets: None`, and no TUI change (M2, M3)
- [ ] Reviewer findings applied or deferred with the maintainer
