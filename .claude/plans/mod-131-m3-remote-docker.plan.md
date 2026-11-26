# Plan: MOD-131 M3 — Remote docker (`ssh_docker`)

**Source PRD**: `.claude/prds/mod-131-driven-ssh-targets.prd.md`
**Selected Milestone**: 3 — Remote docker
**Complexity**: Large
**Status**: complete (2026-11-26, `60345079..4d532893`; review fixed in F1-F3); planned (2026-11-25), against `a1d411ee`; fact-checked and amended the same day (two slices + code-architect: A1-A12) (M2 merged: `e9df4674..718b6288`).
**Routing**: PRD path (C2, C3, C4), ultracode for implement, run by `/handoff-run MOD-131` in the `hr/MOD-131`
sandbox, which has **no `ssh`, `sshd` or `docker`**. Sandbox tests compose the two fakes: M1's fake ssh
(`htui_agent::ssh::testkit::FakeSsh`) runs the remote command string with `<host>/bin` first on its `PATH`, and a
`docker` shim there execs MOD-44's fake docker CLI (`htui_agent::docker::testkit::FakeDocker`), so every remote
docker call runs end to end in a tempdir (P47). M2's trick of an OpenSSH extracted from Ubuntu debs gives an sshd
but **no docker daemon**, so the live set (`ssh_docker_live`, T11) cannot run here: it is written and compiled in
the sandbox (`--no-run`) and **owed on the host**, which has sshd and a docker daemon (as `docker_live` is).

**Numbering.** M3's decisions are **P35–P49**. P1–P14 are M1's, P20–P34 M2's (their plans:
`.claude/plans/mod-131-m1-ssh-channel-and-remote-box.plan.md`, `.claude/plans/mod-131-m2-agents-run-over-ssh.plan.md`);
MOD-44's are written `MOD-44 Pn`.

## Open questions

None open. Settled here without a question, each with its evidence in the decision named:

- **`ssh_docker` reach (the PRD's open question): the remote's `docker` CLI through the ssh channel** (P35). ANA-42
  §7.2 sketched "a docker context over ssh"; the code says otherwise: a session needs its own ssh connection anyway
  for the relay forward (M2 P22), so a docker context would mean two connections per session and a forward whose
  life is not the exec's; a context also needs a docker CLI on every driving box (against D1) and runs docker's own
  `ssh` without `BatchMode`, M1's classifier or the control master.
- **An `ssh_docker` target stands alone**: its locator holds the ssh destination and the image, and its first probe
  makes a remote machine box and a container box under it (P36, P37), as each ssh target gets its own machine box
  (M1 P9, "no box reuse"). Layering it on an existing ssh target would need the ssh target's locator at run time,
  which `TargetBinding` does not carry (40 literal sites).
- **A docker daemon that remaps users (rootless, `userns-remap`) is refused at probe** (P43): the container user could
  not enter the run's `0700` directory or connect to the `0600` forwarded sockets.
- **Runs held on a remote docker are this server's, whichever box made them** (P39), as M2 P28's discovery is.

## Summary

1. **The docker CLI on the remote, through ssh.** `DockerCli::over_ssh(cli, dest)` runs each docker call as one ssh
   exec through the control master, under a small remote wrapper that names its exit; ssh's own failures, a missing
   remote `docker` and a daemon that is down there are told apart before any docker classifier reads the answer
   (P38). `DockerHost`, `DockerChannel` and MOD-44's probe then work unchanged over it.
2. **A remote run container.** `DockerHost` in remote mode mounts the uploaded helper and the run's own `.htui`
   directory on the remote (read-write, at `REMOTE_SESSION_DIR` = `/opt/htui/.htui`), runs as the remote login's UID and GID, and lists held runs by
   server (P39).
3. **Sessions go into the container over one ssh connection.** `SshLauncher` gains a container hop: the session's
   connection carries the per-session `-R` forward into `<home>/htui-runs/<run>/.htui` and runs `docker exec -i` into
   the run's container, where the uploaded helper (`target-session`) reads M2's stdin preamble; pid files, stops and
   the live-token sweep live inside the container (P40, P41).
4. **`SshDockerHost`** composes M2's `SshHost` (home, helper, run directory, marker, D1) with a remote `DockerHost`
   per target (P42); a probe binds a remote machine and a container box (new store writer `bind_remote_container`,
   no migration), probes the machine (M1's flow) and then the image (MOD-44's flow) (P37, P43).
5. **Production and runnable.** `KindTargets` gains a third side, the worker builds it, `ssh_docker` joins
   `RUNNABLE_KINDS` on Linux, Settings › Targets adds ssh_docker to its kind choice, and `docs/htui-ssh.md` gains a
   section (P44–P46).

## Shared decisions

Every brief carries this section.

### From the PRD and its neighbours

| D | What M3 does with it |
|---|---|
| D1 | Any box drives an ssh_docker target: `run_start_refusal` already skips machine-not-here for `SshDocker` (`model/target.rs:303`). Reachability at prepare is `SshHost::open`'s, which already answers `target_unreachable_from(driver, why)` (`ssh/host.rs` `Fail::sentence`). Every docker call uses the driving box's own ssh client, config and `known_hosts`; no docker CLI on the driving box. |
| D2 | In-app install is M4. M3 prints the login command (P43). |
| D3 | Linux to Linux, same arch: the machine step is M1's probe (platform, helper `--version`); the image step runs the helper inside the image (`helper_runs`, `helper_cannot_run(image)`). |
| D4 | The machine step's forwarding check (M1 P8 step 5) refuses an sshd that will not forward. |
| PRD defaults | M1's `BASE_OPTIONS`, `BatchMode=yes`, control master for every docker call; one connection per session (M2 P22). Per-session sockets unique, length-checked (`check_home`), removed at kill, sweep and release (P41). The run's container, volume and run directory go at run end, cancel or sweep. |
| MOD-44 | Reuse, never copy: `DockerHost` (`docker/container.rs:200`), `DockerChannel` (`docker/channel.rs`), `docker::probe::{probe_target_within, record_probe, child_probe, helper_runs}`, `RUN_ROOT`/`HOME_DIR`/`HELPER_PATH`/`RUN_DIR`, the labels, `run_name`, `home_volume`. `DockerLauncher` is **not** used for ssh_docker: it passes values by `-e NAME` from the local client's environment (`docker/launch.rs` `wrap`), which ssh does not carry. |
| M2 | Reuse: `StdinPreamble` and `spawn_wrapped`, `SshLauncher`/`SshRemote`/`LiveTokens`, `SSH_SESSION_WRAPPER`, `SSH_KILL_SCRIPT`, `SSH_SIGNAL_SCRIPT`, `RUN_SWEEP_SCRIPT`, `sweep_mark_command`, `htui target-session` (unchanged), `SshHost::open`/`release`, `KindTargets`, `SshProductionHost`. |
| MOD-117 | `components_not_on_target(kind)` at prepare still refuses a driven run with components; `DockerCli::run_in` (compose) is refused over ssh (P38). |
| R-AGT-5 | Adapters and agent rows unchanged. No agent name anywhere; no `zeta` literal. |
| R-SEC-2 | Values only in the stdin preamble (M2 P20); `HTUI_OWN_ENV` never in it; the DSN never reaches the remote. Neither the local `ssh` argv nor the remote `docker exec` argv holds a value. |

### Decisions this plan takes

- **P35 — reach: the remote's `docker` CLI through the ssh channel.** Evidence: `DockerCli` is one program path and
  every call goes through `command_in` (`docker/cli.rs:35`, `:175`), so a transport branch there carries `DockerHost`,
  `DockerChannel` and MOD-44's probe unchanged; the relay needs a per-session `-R` on a connection of the session's
  own (M2 P22), which only our ssh call can carry; `ssh -T … -R … -- host docker exec -i …` puts the forward, the
  stdin preamble and the agent's stdio on **one** connection, so the forward lives and dies with the exec. A docker
  context (`docker --context`, `DOCKER_HOST=ssh://`) needs a docker CLI here and the remote's anyway (its transport
  runs `docker system dial-stdio` there), runs its own `ssh` without `BatchMode=yes` or M1's classification, and
  cannot carry our forward. Nothing on the driving box but `ssh` (D1).
- **P36 — the locator.** `{"host": "<dest>", "user": "<name>"?, "port": <n>?, "image": "<reference>"}`.
  `SshLocator::of` (`ssh.rs:100`) reads only `host`/`user`/`port` and `DockerLocator::of` (`docker/container.rs:137`)
  only `image`, so both read it unchanged. `htui_agent::ssh::docker::SshDockerLocator { ssh: SshLocator, image:
  String }` with `new(host, user, port, image) -> Result<Self, String>` (M1's ssh refusals, then MOD-44's image rule
  via `DockerLocator`), `to_value()`, `of(&Target)`. The store's `locator_refusal` is kind-blind (NUL, object, secret keys, URL passwords) and passes these keys unchanged (M1's ssh keys
  plus `image`).
- **P37 — the store: a remote machine and its container.** No migration; nothing new is stored.
  - Model (`model/target.rs`, next to `NewRemoteBox`): `NewRemoteContainer { machine: BoxId, container: BoxId,
    owner: BoxId, hostname: String /* uname -n */, os_family: OsFamily, container_hostname: String, target:
    TargetId }`.
  - `WriteStore::bind_remote_container(&self, new: NewRemoteContainer) -> Result<AttachedBox>` (the container row, whose `parent` names the machine; `AttachedBox` holds one box), no default body,
    one transaction, `bind_remote_box`'s twin (`traits.rs:3697-3720`). Order: (1) blank or NUL in either hostname
    (`box_hostname_is_blank`, `has_nul`); (2) unknown target `NotFound`, retired `target_retired`; (3) a kind other
    than `ssh_docker` is `target_takes_no_remote_container(name, kind)` (new, `traits.rs` beside
    `target_takes_no_machine`); (4) unknown owner `references_no_row("owner", …)`, its `user_id` copied; (5) a target
    already bound to `new.container` is answered as it is (both rows read back), bound elsewhere
    `target_bound_elsewhere`; (6) a stored `machine` or `container` id is `box_not_a_remote(id)` (no reuse, M1 P9);
    (7) the machine is inserted as `bind_remote_box` inserts one, the container as `attach_child_box` inserts one
    (parent = the machine, no `os_family`), and `target.box_id` set. Postgres locks the target `FOR UPDATE` first.
  - **Remote boxes** (M1 P9's rule widened): a machine is remote when an `ssh` target is bound to it **or an
    `ssh_docker` target is bound to one of its containers**. `box_choices` leaves it out and `box_target` refuses it
    with `box_target_is_remote(hostname, target)`, naming whichever target: mem (`mem.rs:13901`, `:14235`) and pg
    (`write.rs:5557`, `remote_target_of` `:2779-2791`, `:5488`).
  - `delete_target` refuses a **bound** `ssh_docker` target with `target_has_remote_box` too (mem `mem.rs:14205`, pg
    `write.rs:5445`): deleting it would make its machine dispatchable.
  - Implementors: `MemStore` (`mem.rs`), `PgStore` (`pg/write.rs`), `Writer` (`htui-store/src/writer.rs`), and the two
    spies that implement `bind_remote_box` today: `htui-agent/src/conformance.rs:901`,
    `htui-agent/tests/it/recorder.rs:609`.
  - Conformance (`store/conformance.rs` `CASES` and `run_case`, each arm `boxed`): `bind_remote_container_creates_
    binds_and_refuses`, `remote_container_machines_stay_out_of_dispatch`,
    `delete_target_refuses_an_ssh_docker_target_bound_to_its_container`. `.sqlx` regenerated for the changed and new
    queries (recipe in T3).
- **P38 — `DockerCli` over ssh** (`docker/cli.rs`, `ssh/remote_docker.rs` new).
  - `DockerCli` gains a private `via: Option<Box<(SshCli, SshDest)>>`; `DockerCli::over_ssh(ssh: SshCli, dest:
    SshDest) -> Self` (`program` is `docker`, the remote's); `pub fn remote(&self) -> Option<&SshDest>`.
  - `command_in` over ssh builds `<ssh program> <SshCli::exec_argv(dest, &[], cmd)>` (the control master, M1 P2),
    where `cmd = remote_docker_command(args)`: `sh -c <q(REMOTE_DOCKER_WRAPPER)> htui-docker <q(arg)>…`, each word
    `shell::quote`d. `HTUI_OWN_ENV` is stripped as today; `cwd`, `env` and `strip` are never used over ssh.
  - `REMOTE_DOCKER_WRAPPER`: `command -v docker >/dev/null 2>&1 || { printf 'htui-exec: docker: not found\n' >&2;
    printf 'htui-exec: exit 127\n' >&2; exit 127; }; docker "$@"; s=$?; printf 'htui-exec: exit %s\n' "$s" >&2; exit
    $s` (M1's `EXITED` line, `ssh/cli.rs`).
  - `run_spec` over ssh answers through `classify_transport(out, dest)` (`ssh/remote_docker.rs`), in order: an exit
    255 whose last `EXITED` line does not say 255 is ssh's own, `ssh::cli::classify_exec(Some(255), stderr, dest)`
    (host key, auth, forwarding, unreachable, or `ssh_link_lost` when the docker wrapper had started); otherwise the
    last `EXITED` line is stripped (`strip_exited`) and: 127 with `htui-exec: docker: not found` is
    `Unreachable(ssh_docker_no_cli(dest))`; a not-started stderr whose first line is one of `DAEMON_DOWN`
    (`docker/cli.rs:23`, made `pub(crate)`) is `Unreachable(ssh_docker_daemon_unreachable(dest, line))`; anything
    else is `Ok(out)`, for docker's own `classify`/`classify_exec`/`failure` exactly as today.
  - `run_in` over ssh is `Err(Unreachable(ssh_docker_compose_refused(dest)))` before anything spawns.
  - `SshCli::command` (`ssh/cli.rs`, private) becomes `pub(crate)` so the remote branch reuses its environment strip.
- **P39 — `DockerHost` in remote mode** (`docker/container.rs`).
  - Built with `DockerHost::new(DockerCli::over_ssh(..), box_id, server_id, user, helper)`, where `user` is the remote
    login's `HostUser` (P42) and `helper` the uploaded helper's absolute remote path as a `PathBuf`.
  - `with_remote_runs(RemoteRuns { home: String })` (exclusive with `with_sessions`): `run_spec` binds the helper
    read-only at `HELPER_PATH` (as today) and `<home>/htui-runs/<run>/.htui` **read-write** at `REMOTE_SESSION_DIR` (never `RUN_DIR`), with no relay
    bind and no `LABEL_RELAY`; `ensure_run` makes no local directory (the free fn `docker::container::make_private_dir` skipped) and skips
    `relay_matches`; `remove_run` removes no local directory; `session` answers `None`.
  - `held_runs` in remote mode filters on `LABEL_SERVER` and `LABEL_ROLE` only, not `LABEL_BOX` (D1: any box of the
    server may release a run once the store says it ended). Labels written are unchanged (`LABEL_BOX` is the driving
    box that made it).
- **P40 — the container hop** (`ssh/launch.rs`).
  - `pub struct ContainerHop { pub container: String, pub pid_dir: String, pub sock_dir: String }`;
    `ContainerHop::of(run)` is `{ run_name(run), "/tmp/pids-" + run_name(run), REMOTE_SESSION_DIR }`. The pid directory is inside the
    container and **never** host-visible: a host-side sweep (M2's, or a sibling ssh target's discovery) would read
    container PIDs as host PIDs.
  - `SshLauncher::with_hop(Option<ContainerHop>)`. With a hop, `dir` stays the host's `.htui` (the `-R` remote path
    `<dir>/<tok>.sock` and the host-side socket removal), and:
    - a session's command string is `sh -c <q(REMOTE_DOCKER_WRAPPER)> htui-docker exec -i -w <q(RUN_ROOT/cwd)> <ctr>
      sh -c <q(SSH_SESSION_WRAPPER)> htui-session <tok> <pid_dir> . <HELPER_PATH> target-session -- <argv…>`: the
      working directory is docker's `-w` (`DockerLauncher`'s rule, `Path::new(RUN_ROOT).join(cwd)`), the wrapper's is
      `.`; a command (`stdin` false) drops `-i`, the helper and `target-session`, and keeps `-n` on ssh;
    - the preamble's `link` is `{ address: <sock_dir>/<sid>.addr, socket: <sock_dir>/<tok>.sock }` and staged files
      are named under `<sock_dir>/cfg` (P42's `mcp_dir.there`), all container paths;
    - an earlier dead token's kill is `sh -c <q(REMOTE_DOCKER_WRAPPER)> htui-docker exec <ctr> sh -c
      <q(SSH_KILL_SCRIPT)> htui-kill <old> <pid_dir> >/dev/null 2>&1; rm -f -- <q(<dir>/<old>.sock)>;`;
    - `describe()` is `container <ctr> on <dest> over ssh`; `relay_missing` stays `ssh_relay_not_open(dest)`;
    - `classify` is (1) `classify_transport`'s rows on the raw stderr (ssh's exit-255 rows, link lost when the inner
      `STARTED` is there, `ssh_docker_no_cli`, `ssh_docker_daemon_unreachable`, `ssh_docker_permission_denied`), then (2)
      `docker::cli::classify_exec(code, &strip_exited(stderr), ctr)`. Nothing comes after it: docker's `classify_exec`
      answers every non-zero exit that did not start (its 127 row gives `program_not_found(prog, ctr)`; a missing `-w`
      directory is `docker_failed`).
  - `SshRemote` carries the hop: `signal` and `kill` run `docker exec <ctr> sh -c <SSH_SIGNAL_SCRIPT|SSH_KILL_SCRIPT>
    … <pid_dir>` through `REMOTE_DOCKER_WRAPPER` on the master, and `kill` then removes the host socket. Drop still
    removes the token from `LiveTokens`.
  - Without a hop every argv, command string and preamble is M2's, byte for byte.
- **P41 — the sweep inside the container.** `RUN_SWEEP_SCRIPT` takes the socket directory as `$3` (`k=$1; d=$2; o=$3;
  m=$4; shift 4`, and `rm -f -- "$o/$t.sock"`); `sweep_command(dir, mode, live)` keeps its signature and passes `dir`
  twice through the new `sweep_command_in(dir, sockets, mode, live)`, so M2's callers (`ssh/host.rs:659`, `:796`) and
  tests (`ssh_launch.rs:1042-1074`) are unchanged. Every open of an ssh_docker run runs, through the run's
  `DockerChannel`, `sweep_mark_command(pid_dir, mark)` then `sweep_command_in(pid_dir, REMOTE_SESSION_DIR, Keep(mark), live)`
  with the run's live tokens from `SshHost::tokens()` (M2 P27's rule, inside the container). Release needs no
  remove-mode sweep: `docker rm -f` ends every process of the container.
- **P42 — `SshDockerHost`** (`htui_agent::ssh::docker`, new).
  - `SshDockerHost { ssh: SshHost /* with_sessions */, dockers: Mutex<HashMap<TargetId, Arc<DockerHost>>>, found:
    Mutex<HashMap<RunId, TargetId>>, identities: Mutex<HashMap<TargetId, RemoteIdentity>> }`;
    `RemoteIdentity { user: HostUser, home: String }` from one exec, `sh -c 'id -u; id -g; printf %s "$HOME"'`, cached
    per target (`ssh_docker_identity_unreadable(dest, why)` when it is not two numbers and an absolute path).
  - `SshHost` gains `session_in(run, hop: Option<&ContainerHop>) -> Option<TargetSession>` (`session` is
    `session_in(run, None)`): with a hop the relay view is `{ binary: HELPER_PATH, address: <REMOTE_SESSION_DIR>/<sid>.addr }`,
    `mcp_dir` is `{ here: <run_dirs>/ssh-<run>, there: <REMOTE_SESSION_DIR>/cfg }` and the launcher has the hop; and
    `helper_of(target) -> Option<String>` (the absolute helper `open_first` cached).
  - `open(binding, run)`: (1) `ssh.open(binding, run)` (M2 P28: home, `check_home`, helper, `.htui` `0700`, marker,
    discovery, local `ssh-<run>`; D1's sentence); (2) the identity; (3) the target's remote `DockerHost` (P39), made
    once per target, then `ensure_run`; (4) P41's sweep. A later open repeats (1), (3) (one `inspect`) and (4).
  - `release(run)`: the run's `DockerHost` (opened or found) `remove_run`, then `ssh.release(run)`; either failure is
    the answer and the run stays known.
  - `held()`: every built `DockerHost`'s `held_runs` (each found run recorded in `found`) ∪ `ssh.held()`, sorted,
    deduped. As M2 P28, a crashed process's run is found once a run opens on the same target in a later process.
  - `session(run)`: `ssh.session_in(run, Some(&ContainerHop::of(run)))`.
  - `channel(binding, run) -> Result<DockerChannel, ChannelError>`: `DockerChannel::new(DockerCli::over_ssh(cli,
    SshDest::from(SshLocator::of(target)?)), run_name(run), RUN_ROOT)`; needs no open (a release after a restart).
- **P43 — the probe** (`ssh/docker_probe.rs` new; `ssh/probe.rs`).
  - `ssh::probe::probe_machine(host, req, machine: BoxId)` holds M1's steps; `probe_target(host, req)` becomes
    `probe_machine(host, req, child)`, unchanged in behaviour.
  - `ssh::docker_probe::probe_target(host: &SshHost, req: &ProbeRequest, machine: BoxId) ->
    Result<SshDockerProbe { machine: ChildProbe, container: ChildProbe }, String>`: (1) `probe_machine` with a request
    of no agents and no rows (platform D3, canary, helper upload and `--version`, forwarding D4, child-probe: the
    machine's tags and tools); (2) the identity (P42); (3) `docker info --format '{{json .SecurityOptions}}'` over the
    remote CLI: `rootless` or `userns` is `ssh_docker_user_namespace(dest)`; (4) MOD-44's `probe_target_within` over a
    remote `DockerHost` (P39, no `RemoteRuns` needed): image ID (pulled on the remote when absent), home volume, probe
    container with the uploaded helper, `--version` in the image, child-probe, `crate::box_probe::child::check_report` (`pub(crate)`).
  - The agent worker (T9) records: unbound → `platform` then `bind_remote_container` (machine named by `uname -n`,
    container by `child_hostname(target, uname -n)`), then the probe; the machine step's `report.probe` with
    `WriteStore::record_box_probe(&BoxProbe)`; the image step with MOD-44's `record_probe(writer, here, binding, outcome, at, login)`. A
    failure of this box's own (no ssh client, no helper) is answered and never written (M1 P12); a failure on a bound
    target is recorded as `Failed` by this box.
  - Login hint: `ssh::docker_probe::login_hints_for(program, locator: &SshDockerLocator, target, rows, agents)`:
    `ssh -t [-p <port>] [-l <user>] -- <host> <q(docker run --rm -it --user "$(id -u):$(id -g)" -e HOME=/home/htui
    -v htui-home-<target>:/home/htui --entrypoint sh <image> -l)>` (the remote shell expands the user), through MOD-44's
    `hints_for`.
- **P44 — orch and production** (`htui-orch`).
  - `target/ssh_docker.rs` (new): `impl RunHost for SshDockerHost`; `ssh_docker_targets(host, cli, checkouts,
    scratch) -> ChannelTargets` (channel factory `host.channel(binding, run)`, root `RUN_ROOT`, as `docker_targets`).
  - `target/ssh.rs`: `SshProductionHost` gains a second lazy host (`LazySshDockerHost`, its own `SshHost` with the
    same `SshSessions`, made at its first open) and `docker_targets(checkouts) -> Arc<dyn TargetOps>`
    (`UnreachableTargets` with the same `why` when the side is `Err`); `helper_hashes` counts both lazy hosts.
  - `target/kinds.rs`: `Side::SshDocker`; `Side::of(SshDocker)` is it; `KindTargets::with_ssh_docker(Arc<dyn
    TargetOps>)`, without which `SshDocker` bindings still go to the docker side (so the existing `target_kinds` cases
    hold); `held` is the union of every side (a run on more than one side is released on all), one warn-once streak
    per side; `release` of an unknown run goes to every side.
  - Worker (`htui-worker/src/runtime.rs:717-747`): `KindTargets::new(docker, ssh).with_ssh_docker(side.docker_targets(
    checkouts))`.
- **P45 — `ssh_docker` is runnable.** `RUNNABLE_KINDS` (`model/target.rs:54`) is `[Local, Docker, Ssh, SshDocker]` on
  Linux, `[Local]` elsewhere. `TargetKind::owner` keeps `Some("MOD-131")` for `SshDocker` (read only off Linux), as M2
  kept it for `Ssh`, until M4 files the D3 follow-up; its doc says so.
- **P46 — Settings.**
  - Targets (`ui/tabs/settings/targets.rs`): `add_kinds` offers `ssh_docker` on Linux after `ssh`; its fields are
    `name, host, user, port, image` (the existing `fields: [TextField; 5]` holds all five; `row_of` becomes per kind:
    ssh_docker's image is row 5); `SSH_DOCKER_FORM_HEADER` = `new ssh_docker target, a container on a machine this box
    reaches by ssh`; `ssh_docker_request` checks the port, then `check_add_ssh_docker`. No new key or act (the `kind`
    row cycles with the existing `ChoicePrev`/`ChoiceNext`), so `keys.toml` and the catalogue pins do not move.
  - `StoreRequest::AddSshDockerTarget { name, host, user, port, image }` at M1's sites: the variant
    (`store_worker.rs:770` beside `AddSshTarget`), `name()` (`:2061`), routing (`:3753`), the name-pin test
    (`:9183-9216`), `target_settings::REQUEST_NAMES` (`[&str; 4]` → 5, `:123`), the serve arm (`:590`), the busy label
    (`targets.rs:266`). `check_add_ssh_docker` (Linux only, `ssh_not_linux()` off it) and `add_ssh_docker_target`
    (`create_target` only; the first probe binds).
  - `target_settings::snapshot` loads the container's agent rows for `SshDocker` too and calls P43's hints; `why`
    gives an unbound ssh_docker `no box yet · <p> probes it` and an `Unreachable` without a probe error
    `REMOTE_NO_DOCKER_TAG` (`the remote machine has no docker tag · <p> probes it`); the detail shows host, user,
    port, image, digest, the container box, the remote machine and `probed from`.
  - Boxes: `box_settings::snapshot`'s `remote` also names an ssh_docker target's machine (the parent of its bound
    box), and `kind_value` (`ui/tabs/settings/boxes.rs:2412`) reads `machine · remote · ssh_docker target <name>` for
    it.
- **P47 — testing without ssh or docker.**
  - `FakeSsh::docker(host, program: &Path)` writes `<host>/bin/docker`, `#!/bin/sh` + `exec <program> "$@"` (a
    symlink would not do: the fake docker finds its state from `$0`).
  - Fake docker (`docker/testkit.rs`): its `/tmp/htui-exec-` rewrite applies only at a word's start (start, `=`, space
    or a quote), so a path the fake ssh already moved into its host's `tmp` (the fake ssh rewrites every `/tmp/htui-`
    in the command string) is left there; an argument starting `/opt/htui/.htui` is rewritten to `<base>/opt/htui/.htui…`
    (where `run -d` put the bind's symlink); `info --format …` prints `[name=seccomp,profile=builtin]`, or with
    `FakeDocker::user_namespace(kind)` a line holding `name=rootless` or `name=userns`. The docker suites stay green
    unedited.
  - The stand-in helper inside the fake container is M2's `FAKE_HELPER` (`FakeDocker::helper(script)`): it keeps the
    preamble it read in the container's home and execs the agent. The real helper inside a real container (the relay
    end to end, the memfd config) is T11's, live.
  - Fake-ssh tests keep M2 P33's short tempdirs and host `h`.
- **P48 — sentences** (one `pub fn … -> String` each, names escaped with `escape_controls`). `ssh.rs`:
  `ssh_docker_no_cli(dest)` ("no `docker` on the PATH of `<dest>`'s login: an ssh_docker target runs its containers
  through the docker CLI there"), `ssh_docker_daemon_unreachable(dest, line)`, `ssh_docker_compose_refused(dest)`,
  `ssh_docker_user_namespace(dest)` (names rootless docker and `userns-remap`), `ssh_docker_identity_unreadable(dest,
  why)`. Store: `target_takes_no_remote_container(name, kind)`. Settings: `SSH_DOCKER_FORM_HEADER`,
  `REMOTE_NO_DOCKER_TAG`.
- **P49 — live, owed on the host.** `ssh_docker_live` modules in the `it` binaries of `htui-agent`, `htui-orch` and
  `htui`, each `#[ignore = "needs sshd and a docker daemon"]` with a module `ONE_AT_A_TIME` lock, against M1's `Sshd`
  fixture and the host's daemon. They join the `live-docker` group (they make real containers on that daemon):
  `.config/nextest.toml`'s filter becomes `binary(it) and test(/^(docker|ssh_docker)_live::/)`, and its comment says
  so.

### Fact-check amendments (2026-11-25; they override any text above or in a task section)

- **A1 (B1, blocking) — the container's session directory ends in `.htui`.** `htui target-session`'s `confine`
  (`crates/htui/src/target_session_cmd.rs:267-300`) refuses any relay address or staged file whose directory is not
  named `SESSION_DIR` (`.htui`), exit 125. So `docker/container.rs` gains `pub const REMOTE_SESSION_DIR: &str =
  "/opt/htui/.htui";` beside `RUN_DIR`, with a `const` assertion that it ends in `/` + `SESSION_DIR`; remote mode binds
  the run's `.htui` read-write there (never at `RUN_DIR`), and every container-side session path (relay address, socket,
  staged `cfg`, the sweep's socket directory, the fake docker's rewrite) is under it. `target-session` stays unchanged.
- **A2 — the container pid directory is `/tmp/pids-<run_name>`**, not `/tmp/<run_name>` (= `/tmp/htui-run-…`): the
  fake ssh rewrites every `/tmp/htui-` in a command string into its host's `tmp`, which would move it out of the fake
  container. Still never host-visible.
- **A3 (S2) — a login outside the `docker` group.** In `classify_transport`, after the daemon-down row: a not-started
  stderr whose first line contains, ASCII case-insensitively, `permission denied while trying to connect to the docker
  daemon` or `… the docker api` is `Unreachable(ssh_docker_permission_denied(dest))`. P48 adds that sentence ("the
  login on `<dest>` may not use its docker daemon: add it to the `docker` group, or use a login that is in it"). T1
  pins it (fake docker `fail_next` with the line); T10's doc names it.
- **A4 (S3) — a spawn failure over ssh is the ssh client's.** Over ssh, `DockerCli::supervised` builds the process from
  `SshCli::command` and answers a spawn failure as `Unreachable(no_ssh_cli("cannot run <ssh program>: <err>"))`, never
  `no_docker_cli`. T1 pins it with `DockerCli::over_ssh(SshCli::at("/no/ssh"), …)` (or the constructor `SshCli` has).
- **A5 (S4) — a container keeps the helper it was made with.** Remote mode labels the container `LABEL_HELPER` (new, in
  `crates/htui-agent/src/docker.rs` beside `LABEL_RELAY`, same prefix) with the helper bind's source; `ensure_run`
  checks it as it checks `LABEL_RELAY` (the private `relay_matches` generalised to `label_matches(spec, key)`): a
  mismatch removes the container only (the volume keeps the clone) and makes it again. T2 owns `docker.rs` for it and
  pins it.
- **A6 (O2) — `docker info` must answer.** P43's `docker info --format '{{json .SecurityOptions}}'`: a failed exit or
  an answer that is not a JSON array is `failure("info", …)`, never a pass.
- **A7 — a sandbox guard for A1** (T5): for every `session(run)` with a hop, the relay address's parent and
  `mcp_dir.there`'s parent have the file name `htui_agent::ssh::host::SESSION_DIR` (or wherever the constant lives),
  and every staged path the launcher names is under it. The fake helper never runs `confine`; the real one is T11's.
- **A8 — names the plan had wrong.** `failure` is `docker::container::failure(verb, &ExecOutput, container) -> String`
  (`pub(super)`); `classify` and `classify_exec` are `docker::cli`'s (`(Option<i32>, &str, &str) ->
  Option<ChannelError>`); `make_private_dir` is a free `pub(crate) fn` in `docker/container.rs`; `relay_matches` is a
  private `DockerHost` method; `check_report` is `crate::box_probe::child::check_report` (`pub(crate)`);
  `record_box_probe` is `WriteStore::record_box_probe(&BoxProbe)`; `child_probe`, `helper_runs`, `hints_for` in
  `docker::probe` are `pub(crate)` (callable from `ssh::docker_probe`); `probe_target_within` also calls
  `host.ensure_home`; `FakeDocker::helper` is MOD-44's and `FAKE_HELPER` (M2) lives in `ssh::testkit` (`:306`, with
  `write_fake_helper`); the fake docker has no `info` subcommand today (T1 adds it); M2's `ssh::cli::classify_exec`
  reads link-lost only when the target-channel `STARTED` line is there, so a bare remote `docker ps` that ssh drops is
  `ssh_unreachable`.
- **A9 — `bind_remote_container` answers the container** (`AttachedBox` holds one box and the target); its `parent`
  names the machine. `NewRemoteContainer` is also re-exported from `crates/htui-core/src/model/mod.rs` (beside
  `NewRemoteBox`, `:326`), which T3 owns. mem's shared `remote_target_of` (`mem.rs:13898`, used by `box_target` `:14234`
  and `box_choices` `:14307`) is the one helper to widen; pg's `remote_target_of` (`write.rs:2780`) and the inline
  `box_choices` SQL (`:5557`) change, so their `.sqlx` entries do. Conformance arms live in `run_case_inline` (`:742`).
- **A10 — Boxes carries the kind.** `BoxesSnapshot::remote` (`box_settings.rs:37`) becomes `Vec<(BoxId, TargetKind,
  String)>` (or a small struct) so `kind_value` reads `ssh target <name>` or `ssh_docker target <name>`; the assertions
  it moves are T9's: `htui/tests/it/ssh_probe.rs:401`, `box_settings.rs:216`, `:224`, and the `BoxesSnapshot` literals
  in `boxes.rs` tests (`:2610`, `:2634`, `:2659`, `:2685`). `target_settings.rs:152-156`'s `why` doc ("no box yet" is
  ssh-only) is T9's too.
- **A11 — shared registration lines; the lane is serial.** `crates/htui-agent/src/ssh.rs` (`pub mod` lines: T1, T5,
  T6), `crates/htui-agent/tests/it/main.rs` (T1, T5, T6, T11), `crates/htui-orch/tests/it/main.rs` (T7, T11),
  `crates/htui/tests/it/main.rs` (T9, T11), `model/target.rs` and `store/conformance.rs` (T3, T8) are touched by
  several tasks, each adding its own lines. T1 ∥ T3 is not compile-independent (T3's trait change breaks htui-agent's
  spies until T3 fixes them), so every task runs in one serial lane. T4 uses T2's `REMOTE_SESSION_DIR`, so T4 depends
  on T1 and T2.
- **A12 — T8's pins, complete** (no `.snap` holds `ssh_docker`): `model/target.rs:843-875`
  (`every_kind_but_local_and_linux_docker_and_ssh_is_planned_in_this_build`: `RUNNABLE_KINDS` `:846-849`, `runs`
  `:858-859`, owner `:873` stays `MOD-131`), `:1255-1261` (`run_start_refusal_follows_its_order`, Linux planned list
  `(SshDocker, "MOD-131")` `:1260`; the off-Linux list `:1263-1268` stays), `store/conformance.rs:51739-51744` (doc)
  and `:51788-51796` (`want`); docs only: `model/target.rs:52-54`, `:401-404`, `htui-orch/src/engine.rs:639-641`
  (T8), `htui-orch/src/target/kinds.rs:1-7`, `:25`, `:38-40`, `:53-56` (T7), `htui/src/target_settings.rs:154-155` and
  `htui/tests/it/ssh_probe.rs:492-510` (T9).
- **Deferred, not in M3:** an `SshHost::open` that skips the host-side sweep for a hop run (O1: ~2 execs per open); a
  per-host place word so `image_gone` and the probe's "on this box" read the remote's name (O3, cosmetic); a
  `LABEL_VIA` so local docker, ssh and ssh_docker sides never list each other's run containers on one daemon (O4:
  harmless, every release is idempotent and only terminal runs are released).

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| CLI transport | `crates/htui-agent/src/docker/cli.rs:146` `supervised`, `:175` `command_in` | one builder, shared supervision, unclassified `run_spec` |
| ssh call shape | `crates/htui-agent/src/ssh/cli.rs` `exec_argv`, `classify_exec`, `strip_exited`, `EXITED` | quoted command string, transport rows first |
| Container host | `crates/htui-agent/src/docker/container.rs:367` `run_spec`, `:488` `ensure_run`, `:594` `held_runs` | derived names, labels, idempotent ensure |
| Decorator + stops | `crates/htui-agent/src/ssh/launch.rs` `SshLauncher::wrap`, `SshRemote`, `mint` | token per launch, preamble, second-exec stop |
| Host lifecycle | `crates/htui-agent/src/ssh/host.rs:571` `open`, `:611` `open_first`, `:756` `release` | `OnceCell` first open, `Fail` keeps `ChannelError` |
| Probe | `crates/htui-agent/src/ssh/probe.rs:120` `probe_target`; `crates/htui-agent/src/docker/probe.rs` `probe_target_within`, `record_probe` | steps in order, removal on every path |
| Store writer | `crates/htui-core/src/store/mem.rs:13817` `bind_remote_box`; `crates/htui-store/src/pg/write.rs:5870` | one transaction, refusals in order, idempotent repeat |
| Orch side | `crates/htui-orch/src/target/ssh.rs` `ssh_targets`, `LazySshHost`; `target/docker.rs` `docker_targets` | `ChannelTargets` + `RunHost`, lazy host |
| Probe wiring | `crates/htui/src/agent_worker.rs` `probe_one_ssh_target` | this box's failure never written; bind then probe then record |
| Settings form | `crates/htui/src/ui/tabs/settings/targets.rs` `ssh_request`, `Form::slots`/`row_of` | worker's check first, focus the refused field |
| Fake CLIs | `crates/htui-agent/src/ssh/testkit.rs` `FAKE_SSH`; `crates/htui-agent/src/docker/testkit.rs` `FAKE_DOCKER` | state beside the script, `calls.log` |
| Engine test over a place | `crates/htui-orch/tests/it/target_ssh.rs` (its `Placing` twin runs `placement::spawn_wrapped`) | driven run, two steps, collect, release |

## Tasks

Every task's check also runs `cargo fmt -p <crates> -- --check` and both clippy forms on its crates:
`cargo clippy -p <crate> --all-features --all-targets -- -D warnings` and `cargo clippy -p <crate> -- -D warnings`.
Every task touching pub docs runs `bash scripts/gate.sh --only doc`. Several filters after `cargo test`'s `--` are
written `-- a:: b::`. No task runs the workspace gate.

### T1 — The docker CLI over ssh and the composed fakes (foundation)

- **Depends on**: none. Serial (A11).
- **Files** (owned):
  - `crates/htui-agent/src/docker/cli.rs`: P38's `via`, `over_ssh`, `remote`, the `command_in` branch, `run_spec`
    through `classify_transport`, `run_in` refused, `DAEMON_DOWN` `pub(crate)`;
  - `crates/htui-agent/src/ssh/remote_docker.rs` (new): `REMOTE_DOCKER_WRAPPER`, `remote_docker_command`,
    `classify_transport`;
  - `crates/htui-agent/src/ssh.rs`: `pub mod remote_docker;`, P48's five `ssh_docker_*` sentences (T5, T6 use the
    last two);
  - `crates/htui-agent/src/ssh/cli.rs`: `SshCli::command` `pub(crate)`;
  - `crates/htui-agent/src/ssh/testkit.rs`: `FakeSsh::docker`;
  - `crates/htui-agent/src/docker/testkit.rs`: P47's three fake docker changes and their module doc lines;
  - `crates/htui-agent/tests/it/ssh_docker_cli.rs` (new), `crates/htui-agent/tests/it/main.rs`.
- **Tests first** (fake ssh host `h` with the fake docker shim):
  - a `DockerHost::new(DockerCli::over_ssh(..), …)` (no remote mode) makes a volume and a container, `exec`s through
    a `DockerChannel` with `StdinFrom::File` and `StdoutTo::File`, removes them; the fake ssh's `calls.log` shows one
    `-- h <command string>` per call, through the master options, and the fake docker's `calls.log` the docker argv;
  - quoting: an argument holding `'`, `"`, `$x`, a backquote, a space and a newline reaches the fake docker unchanged;
  - transport rows: `FakeSsh::unreachable` → `ssh_unreachable`; an auth refusal and an unknown host key (`fail_next`
    with ssh's lines, exit 255) → their M1 sentences; no `docker` on the fake remote → `ssh_docker_no_cli`; a fake
    docker `fail_next` with `Cannot connect to the Docker daemon …` → `ssh_docker_daemon_unreachable`; a command that
    exits 255 inside a started exec stays the command's answer; `FakeSsh::lose_link_next` during an exec →
    `ssh_link_lost`; docker's own `No such container` still reads as `container_gone` through `classify`;
  - a `DockerChannel` exec past its deadline kills its group inside the fake container (the kill exec crosses ssh);
  - `run_in` over ssh is refused and spawns nothing;
  - `HTUI_OWN_ENV` names are stripped from the ssh client (`command` built over ssh);
  - the fake docker: a fake-ssh-moved `<host>/tmp/htui-exec-…` path is left alone, `/opt/htui/.htui/x` maps under the
    container, `info` answers both shapes; the `docker_*` suites stay green unedited.
- **Check**:
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_docker_cli::/) or test(/^docker_/) or test(/^ssh_/))'`;
  - `cargo test -p htui-agent --all-features --lib -- docker:: ssh::`;
  - fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation).

### T2 — `DockerHost` in remote mode

- **Depends on**: none. Serial (A11).
- **Files** (owned): `crates/htui-agent/src/docker.rs` (`LABEL_HELPER`, A5); `crates/htui-agent/src/docker/container.rs` (`REMOTE_SESSION_DIR` A1, `label_matches` A5, `RemoteRuns`, `with_remote_runs`, P39's
  `run_spec`/`ensure_run`/`remove_run`/`held_runs`/`session` branches); `crates/htui-agent/tests/it/docker_host.rs`
  (new cases).
- **Tests first** (fake docker on this box, no ssh needed):
  - `run_spec` with `RemoteRuns { home }` binds the helper read-only and `<home>/htui-runs/<run>/.htui` read-write at
    `REMOTE_SESSION_DIR` (`/opt/htui/.htui`), no relay bind, no `LABEL_RELAY`, a `LABEL_HELPER` with the helper's source;
  - `ensure_run` makes no local directory and does not inspect the relay label; `remove_run` touches no local path;
  - `held_runs` in remote mode lists a run container labelled with another box of the same server, and not one of
    another server; outside remote mode it is today's (`LABEL_BOX` filtered);
  - `session` is `None` in remote mode; every existing `docker_host` case stays green.
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^docker_host::/)'`; fmt and
  clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T3 — The store: a remote machine and its container (foundation)

- **Depends on**: none. Serial (A11).
- **Files** (owned):
  - `crates/htui-core/src/model/target.rs`: `NewRemoteContainer`; `crates/htui-core/src/model/mod.rs`: its re-export (A9);
  - `crates/htui-core/src/store/traits.rs`: `bind_remote_container` with its order doc, `target_takes_no_remote_
    container`, the `box_target`/`box_choices`/`delete_target` docs for the widened remote rule;
  - `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/conformance.rs` (three cases, `CASES`,
    `run_case`);
  - `crates/htui-store/src/pg/write.rs`, `crates/htui-store/src/writer.rs`, `crates/htui-store/.sqlx/*.json` (new and
    changed queries);
  - `crates/htui-agent/src/conformance.rs` (`:901` spy), `crates/htui-agent/tests/it/recorder.rs` (`:609` spy).
- **Add**: P37.
- **Tests first** (conformance, both stores):
  - `bind_remote_container_creates_binds_and_refuses`: the machine (no parent, `os_family`, owner's user) and the
    container (parent the machine) inserted, the target bound to the container, `target(…)` reads it; a repeat writes
    nothing; each refusal in order writes nothing (blank and NUL hostnames, unknown and retired target, an `ssh` or
    `docker` target, unknown owner, bound elsewhere, a stored machine or container id);
  - `remote_container_machines_stay_out_of_dispatch`: `box_choices` leaves the machine out; `box_target` on it is
    `box_target_is_remote(hostname, <ssh_docker target>)`; M1's `remote_boxes_stay_out_of_dispatch` unchanged;
  - `delete_target_refuses_an_ssh_docker_target_bound_to_its_container`; an unbound one deletes.
- **Check**:
  - `cargo nextest run -p htui-core --all-features`;
  - with `HTUI_TEST_DATABASE_URL` set (source `.env`; sandbox: Postgres on `localhost:5439`, trust):
    `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'`;
  - `.sqlx`: in `crates/htui-store`, a scratch database migrated (`DATABASE_URL=<server>/htui_prepare_m3 sqlx database
    create && sqlx migrate run --source migrations`), then `cargo sqlx prepare` and `cargo sqlx prepare --check`
    (the compose `htui` database is unmigrated);
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'`;
  - `cargo check --workspace --all-features --tests`; fmt and clippy on `htui-core`, `htui-store`, `htui-agent`;
    `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (foundation: store API).

### T4 — The container hop in the launcher; the sweep's socket directory (foundation)

- **Depends on**: T1, T2 (A11).
- **Files** (owned): `crates/htui-agent/src/ssh/launch.rs` (`ContainerHop`, `with_hop`, the hop branches of `wrap`,
  `describe`, `classify` and `SshRemote`, `RUN_SWEEP_SCRIPT`'s `$3`, `sweep_command_in`);
  `crates/htui-agent/tests/it/ssh_launch.rs` (new cases).
- **Add**: P40, P41's script and builder.
- **Tests first** (fake ssh + fake docker shim; a fake container `htui-run-<run>` made with the fake docker's `run
  -d`, `FakeDocker::helper(FAKE_HELPER)`):
  - a session's ssh argv: `ControlMaster=no`, one `-R <dir>/<tok>.sock:<relay>`, no `-n`; its command string `sh -n`
    accepts; the fake docker receives `exec -i -w /htui/<cwd> htui-run-<run> sh -c <SSH_SESSION_WRAPPER> htui-session
    <tok> /tmp/pids-htui-run-<run> . /opt/htui/bin/htui target-session -- <argv>`; a command's: master options, `-n`, no
    `-i`, no helper;
  - no value on any argv (ssh's or docker's `calls.log`); the preamble the fake helper kept holds `SECRET`, not an
    `HTUI_OWN_ENV` name, and its link names `/opt/htui/.htui/<sid>.addr` → `/opt/htui/.htui/<tok>.sock`;
  - the group is recorded in the container's pid directory (not under the host's `.htui`); `signal(Interrupt)` reaches
    a `trap` agent; `kill()` leaves no process of the group and removes the host socket;
  - a dead earlier token of the same launcher is killed in the container before the next launch;
  - `sweep_command_in(pid_dir, REMOTE_SESSION_DIR, Keep(mark), live)` run in the fake container kills a dead group and removes
    its socket under `REMOTE_SESSION_DIR` (through the bind), spares a live token and a newer pid file; `sweep_command`'s text
    passes `dir` twice and every M2 `ssh_launch` case stays green unedited;
  - `describe` and `classify` per P40 (ssh rows, docker's `container_gone`, `program_not_found` from docker's 127 row; a missing `-w` directory is `docker_failed`, never `ssh_workdir_missing`); without a hop every
    argv and preamble equals M2's (pinned by one case building both).
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_launch::/) or test(/^ssh_host::/) or test(/^ssh_docker_cli::/))'`;
  fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: yes (kill and sweep paths).

### T5 — `SshDockerHost`

- **Depends on**: T1, T2, T4.
- **Files** (owned): `crates/htui-agent/src/ssh/docker.rs` (new: `SshDockerLocator`, `RemoteIdentity`,
  `SshDockerHost`); `crates/htui-agent/src/ssh.rs` (`pub mod docker;`); `crates/htui-agent/src/ssh/host.rs`
  (`session_in`, `helper_of`); `crates/htui-agent/tests/it/ssh_docker_host.rs` (new), `tests/it/main.rs`.
- **Add**: P36's locator type, P42.
- **Tests first**:
  - the locator round-trips; each M1 ssh refusal and MOD-44's image refusal; `SshLocator::of` and `DockerLocator::of`
    read the stored value;
  - first `open`: the home check (a long home refused before anything is made), helper uploaded once, `.htui` `0700`,
    marker, the container made with the helper and `.htui` binds and the remote `--user <uid>:<gid>` (the fake's
    `id`), the in-container sweep run; a second `open` is the sweep path plus one `inspect`;
  - D1: an unreachable host and an auth refusal at `open` answer `unreachable from <driver>: …`;
  - `session`: relay view `/opt/htui/bin/htui` and a fresh `/opt/htui/.htui/<sid>.addr` per call; `mcp_dir.there`
    `/opt/htui/.htui/cfg`; the A7 guard (the relay address's parent and `mcp_dir.there`'s parent are named `SESSION_DIR`, the helper's `confine` rule); `None` before `open`;
  - live tokens: SIGKILL a session's fake client, drop its `Spawned`, `open` again → its group in the container is gone
    and its socket removed; a live sibling survives;
  - `release` removes the container, its volume, `htui-runs/<run>` and the local `ssh-<run>`; `held` lists a run
    container another box of this server made on a target opened here, not another server's;
  - `channel(binding, run)` works before any open (a release after a restart); `M2`'s `ssh_host` cases stay green.
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_docker_host::/) or test(/^ssh_host::/) or test(/^ssh_launch::/))'`;
  fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T6 — The probe of an ssh_docker target (agent side)

- **Depends on**: T1, T2, T5.
- **Files** (owned): `crates/htui-agent/src/ssh/probe.rs` (`probe_machine`, `probe_target` through it);
  `crates/htui-agent/src/ssh/docker_probe.rs` (new: `SshDockerProbe`, `probe_target`, `login_hints_for`);
  `crates/htui-agent/src/ssh.rs` (`pub mod docker_probe;`); `crates/htui-agent/tests/it/ssh_docker_probe.rs` (new),
  `tests/it/main.rs`.
- **Add**: P43 but the worker.
- **Tests first** (fake ssh + fake docker, `FakeSsh::platform`, the fake helper script):
  - the order: platform, canary, upload, `--version`, forwarding, child-probe on the machine (a report with the
    machine's box id), identity, `docker info`, image ID (a pull when absent), probe container with the remote helper
    bound, `--version` in the image, child-probe (the container's box id), container removed on every path;
  - refusals: OS/arch mismatch (D3), refused forwarding (D4), rootless and userns daemons, no remote docker, a helper
    that cannot run in the image; each with its sentence;
  - the login hint is the exact P43 command; M1's `ssh_probe` cases stay green.
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_docker_probe::/) or test(/^ssh_probe::/) or test(/^docker_probe::/))'`;
  fmt and clippy on `htui-agent`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T7 — Ssh_docker targets in the engine and the production side

- **Depends on**: T5.
- **Files** (owned): `crates/htui-orch/src/target/ssh_docker.rs` (new), `crates/htui-orch/src/target.rs` (`pub mod
  ssh_docker;` and its doc line), `crates/htui-orch/src/target/ssh.rs` (P44's second lazy host, `docker_targets`,
  `helper_hashes`), `crates/htui-orch/src/target/kinds.rs` (P44); `crates/htui-orch/tests/it/target_ssh_docker.rs`
  (new), `crates/htui-orch/tests/it/target_kinds.rs` (new cases), `crates/htui-orch/tests/it/main.rs`.
- **Tests first**:
  - `target_ssh_docker`, mirroring `target_ssh.rs` with its `spawn_wrapped` `Placing` twin and a runnable set holding
    `SshDocker` (`with_runnable_kinds(TargetKind::ALL)`, as the engine tests do): a driven run prepares a clone in the
    fake container's run volume (`/htui/htui-runs/<run>/<repo>`), works two agent steps in worktrees there (each
    session's place `container htui-run-<run> on h over ssh`, htui's server relayed to `/opt/htui/bin/htui` with a
    `/opt/htui/.htui/<sid>.addr`), runs a `command_run` through the same decorator, parks at `collect branch`, collects,
    and at its end the container, its volume, the remote `htui-runs/<run>` and the local directory are gone; a cancel
    mid-step kills the container's group and removes the run; D1: a second box drives a target the first bound, and
    an auth refusal fails prepare with `prepare could not reach target \`<name>\`: unreachable from <driver>: …`;
    a driven run with components is refused (MOD-117);
  - `target_kinds`: `SshDocker` bindings reach the third side once set (and the docker side without it); `held` over
    three sides deduped, a run on two sides released on both, per-side warn-once; `release` of an unknown run reaches
    all three;
  - `SshProductionHost::docker_targets` with a missing ssh program answers `UnreachableTargets` naming `no_ssh_cli`;
    `helper_hashes` stays 0 until the first open.
- **Check**: `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^target_ssh_docker::/) or test(/^target_kinds::/) or test(/^target_ssh::/) or test(/^target_docker::/) or test(/^target_ops::/))'`;
  fmt and clippy on `htui-orch`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T8 — `ssh_docker` runnable: the kind and every pin it moves

- **Depends on**: T1–T7.
- **Files** (owned):
  - `crates/htui-core/src/model/target.rs`: `RUNNABLE_KINDS` and its doc, `owner`'s doc; pins
    `every_kind_but_local_and_linux_docker_and_ssh_is_planned_in_this_build` (renamed; `SshDocker` runs on Linux:
    unbound `Unprepared`, bound on a docker-tagged host `Ready`; its owner assert stays `MOD-131`) and the Linux
    planned list of `run_start_refusal_follows_its_order` (`SshDocker` leaves it; `:1258-1261`);
  - `crates/htui-core/src/store/conformance.rs`: `create_target_round_trips_every_kind_but_local`'s doc and `want`
    (`:51790`: `SshDocker` is `Unprepared` on Linux);
  - `crates/htui-orch/src/engine.rs` docs only where they name the runnable kinds (found by the sweep below).
- **Find the rest**: `TargetKind::SshDocker` in tests that mean "not runnable", and `MOD-131 lands`, across
  `crates/*/tests` and `#[cfg(test)]` modules; each found and not listed here is named in the task report.
  (`htui/tests/it/ssh_probe.rs:495` is T9's.)
- **Check**: `cargo nextest run -p htui-core --all-features`; with the test DSN, `cargo nextest run -p htui-store
  --all-features -E 'binary(it) and test(/^pg_conformance::/)'`; `cargo check --workspace --all-features --tests`; fmt
  and clippy on `htui-core`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T9 — The htui crate: probe wiring, Settings › Targets and Boxes

- **Depends on**: T3, T6, T8.
- **Files** (owned):
  - `crates/htui/src/agent_worker.rs`: `TargetProgram::SshDocker { program, helper }` (its one match, `run_target_
    probe` `:4350`), the dispatch arm (`:2340-2368`: `SshDocker` leaves the `probe_kind_refused` arm), the doc of
    `probe_target`, `probe_one_ssh_docker_target` (P43's recording);
  - `crates/htui/src/store_worker.rs`: P46's `AddSshDockerTarget` sites;
  - `crates/htui/src/target_settings.rs`: `REQUEST_NAMES`, `check_add_ssh_docker`, `add_ssh_docker_target`, the serve
    arm and its doc, `snapshot`'s rows and hints, `why`, `REMOTE_NO_DOCKER_TAG`;
  - `crates/htui/src/ui/tabs/settings/targets.rs`: `add_kinds`, `form_header`, `field_labels`, `Form::slots`/`row_of`,
    `submit`, `ssh_docker_request`, the busy label, the detail rows;
  - `crates/htui/src/box_settings.rs` (`remote`), `crates/htui/src/ui/tabs/settings/boxes.rs` (`kind_value` and its
    test `:2647`);
  - `crates/htui/tests/it/ssh_probe.rs` (`ssh_docker_and_enrolled_probes_are_still_refused`, `:492-510`, becomes
    enrolled-only), `crates/htui/tests/it/ssh_docker_probe.rs` (new), `crates/htui/tests/it/target_settings.rs`,
    `crates/htui/tests/it/box_settings.rs`, `crates/htui/tests/it/main.rs`;
  - snapshots (new): `crates/htui/tests/it/snapshots/it__target_settings__section__ssh_docker_{never_probed,probed,
    probe_error}.snap`, `…__form_ssh_docker.snap`; any existing one that moves is named in the report.
- **Tests first**:
  - probe (`ssh_docker_probe`, `with_ssh_cli(FakeSsh)` + `with_ssh_helper(CARGO_BIN_EXE_htui)` and the fake docker
    shim): an unbound target is bound to a new machine (named by `uname -n`) and a container under it, the machine's
    tags carry `docker`, the container's agent rows are written, the target reads `ready` with `probed from <this
    box>`; a second box probes it too (D1); a probe failure on a bound target is recorded by this box; no ssh client
    is answered and never written;
  - `AddSshDockerTarget` stores `{host, user, port, image}` unbound; refusals focus the field (port, host, user, image,
    name); the name pins (`REQUEST_NAMES`, `name()`);
  - Settings snapshots per P46; the kind row cycles `docker → ssh → ssh_docker`; Boxes reads `machine · remote ·
    ssh_docker target <name>`; `box_choices` (via the worker) never offers that machine.
- **Check**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^ssh_docker_probe::/) or test(/^ssh_probe::/) or test(/^target_settings::/) or test(/^box_settings::/))'`;
  - `cargo test -p htui --all-features --lib -- target_settings:: box_settings:: store_worker:: ui::tabs::settings::`;
  - `cargo insta test -p htui --all-features --test it -- target_settings::`, then `cargo insta pending-snapshots -p
    htui` (review each; no `--unreferenced reject` on a filtered run);
  - fmt and clippy on `htui`.
- **Verifier**: no.

### T10 — Production in the worker; the docs

- **Depends on**: T7, T8.
- **Files** (owned): `crates/htui-worker/src/runtime.rs` (P44's wiring and the docs of `Built::targets` and
  `singletons`); `crates/htui-worker/tests/it/run_hosts.rs` (new cases); `docs/htui-ssh.md` (an "ssh_docker targets"
  section: prerequisites (Linux, `docker` on the remote login's `PATH`, a rootful daemon without `userns-remap`, the
  user in the `docker` group), adding (the fields), probing (machine then image, the refusals), logging in (P43's
  command), runs (the container, the volume, `.htui` mounted at `/opt/htui/.htui`, the 36-byte home rule, one connection
  per session, stops and sweeps inside the container, cleanup and held runs by server), and P48's sentences; the
  intro and contents updated); `docs/htui-docker.md` (the intro's pointer names ssh_docker).
- **Tests first**: `run_hosts`, mirroring M2's ssh case: production parts with `with_ssh_cli(fake)` and
  `with_ssh_helper(fake helper)` build a `KindTargets` whose ssh_docker side holds a driven ssh_docker run's container
  and releases it once the run is terminal; a docker run and an ssh run in the same worker still reach their sides;
  `a_failing_held_warns_once_then_debugs` stays green.
- **Check**: `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^run_hosts::/)'`; `cargo check
  --workspace --all-features --tests`; fmt and clippy on `htui-worker`; `bash scripts/gate.sh --only doc`.
- **Verifier**: no.

### T11 — Live ssh_docker cases (owed on the host)

- **Depends on**: T1–T10.
- **Files** (owned): `crates/htui-agent/tests/it/ssh_docker_live.rs`, `crates/htui-orch/tests/it/ssh_docker_live.rs`,
  `crates/htui/tests/it/ssh_docker_live.rs` (new), the three `tests/it/main.rs`, `.config/nextest.toml` (P49).
- **Cases** (`#[ignore]`, `ONE_AT_A_TIME`, M1's `Sshd` and the host daemon, an image with `git` such as the one
  `docker_live` builds):
  - agent: the probe end to end; a session's group dies by `kill()`; SIGKILL of the local client leaves the agent
    running in the container and the next `open` kills it and removes its socket; two sessions in a row never collide;
  - htui (`CARGO_BIN_EXE_htui` as the uploaded helper): an agent in the remote container lists htui's tools through
    `/opt/htui/.htui/<sid>.addr` → the forward → this box's relay (mirroring `docker_live.rs:521`); a mismatched
    `RELAY_VERSION` exits 3 (`docker_live.rs:613`); a run secret is in the agent's environment and not in `ps -o args`
    of any remote process, any file under the remote home or `.htui`, or the local `ssh` argv; a CLI config read
    through its memfd link;
  - orch: prepare, two agent steps (the fake helper script), collect, release; afterwards no container, volume,
    `htui-runs/<run>` or socket of the run.
- **Check (sandbox)**: `cargo nextest run --workspace --all-features --no-run`; `cargo nextest show-config test-groups
  --all-features --run-ignored all` lists the new modules under `live-docker`.
- **Owed on the host**: `cargo nextest run --workspace --all-features --run-ignored only -E 'binary(it) and
  test(/^ssh_docker_live::/)'` with `HTUI_TEST_SSHD` if sshd is not on the `PATH`; a real CLI and an ACP agent on an
  ssh_docker target end to end from the TUI.
- **Verifier**: no.

## Lane

One serial lane on `hr/MOD-131`: T1 → T2 → T3 → T4 → T5 → T6 → T7 → T8 → T9 → T10 → T11 (A11: shared registration
lines and T3's trait change rule out running T1-T3 side by side on one tree). Verifiers: T1, T3, T4.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-agent/src/docker/cli.rs`, `ssh.rs`, `ssh/cli.rs`, `ssh/testkit.rs`, `docker/testkit.rs` | UPDATE | T1 |
| `crates/htui-agent/src/ssh/remote_docker.rs`, `tests/it/ssh_docker_cli.rs` | CREATE | T1 |
| `crates/htui-agent/src/docker/container.rs`, `tests/it/docker_host.rs` | UPDATE | T2 |
| `crates/htui-core/src/model/target.rs`, `store/{traits,mem,conformance}.rs` | UPDATE | T3 (and T8: model, conformance pins) |
| `crates/htui-store/src/pg/write.rs`, `src/writer.rs`, `.sqlx/` | UPDATE | T3 |
| `crates/htui-agent/src/conformance.rs`, `tests/it/recorder.rs` | UPDATE | T3 |
| `crates/htui-agent/src/ssh/launch.rs`, `tests/it/ssh_launch.rs` | UPDATE | T4 |
| `crates/htui-agent/src/ssh/docker.rs`, `tests/it/ssh_docker_host.rs` | CREATE | T5 |
| `crates/htui-agent/src/ssh/host.rs` | UPDATE | T5 |
| `crates/htui-agent/src/ssh/docker_probe.rs`, `tests/it/ssh_docker_probe.rs` | CREATE | T6 |
| `crates/htui-agent/src/ssh/probe.rs` | UPDATE | T6 |
| `crates/htui-orch/src/target/ssh_docker.rs`, `tests/it/target_ssh_docker.rs` | CREATE | T7 |
| `crates/htui-orch/src/target.rs`, `target/{ssh,kinds}.rs`, `tests/it/{target_kinds,main}.rs` | UPDATE | T7 |
| `crates/htui/src/{agent_worker,store_worker,target_settings,box_settings}.rs`, `src/ui/tabs/settings/{targets,boxes}.rs` | UPDATE | T9 |
| `crates/htui/tests/it/{ssh_probe,target_settings,box_settings,main}.rs`, `ssh_docker_probe.rs` (new), new snapshots | UPDATE/CREATE | T9 |
| `crates/htui-worker/src/runtime.rs`, `tests/it/run_hosts.rs`, `docs/htui-ssh.md`, `docs/htui-docker.md` | UPDATE | T10 |
| `crates/*/tests/it/ssh_docker_live.rs` (three), `.config/nextest.toml` | CREATE/UPDATE | T11 |

No migration (no column, table or constraint: the machine and container rows fit 0001/0040's `box`, and the target
binds as MOD-130 designed), so no `Pending(N)`, `TABLES` or `connection__confirm` pin moves. No `Cargo.toml` change.
No new key: `keys.toml`, `DECLARED` and the catalogue count do not move.

## Validation

```bash
bash scripts/gate.sh            # the maintainer's, on the host, at merge (item runs never run it)
# live, on the host only: T11's command; the sandbox has no docker daemon
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| The remote docker CLI talks to another daemon (`DOCKER_HOST`, a context in the login's config), so bind sources do not exist there | Low | The probe mounts the uploaded helper and runs it in the image; a missing bind source fails there with docker's sentence; documented |
| Rootless or `userns-remap` daemon: the container user cannot enter `.htui` or connect to a `0600` socket | Medium | Refused at probe (P43); documented |
| SELinux-enforcing remote: bind mounts need a relabel | Low | Same exposure as docker here; the probe's helper run fails visibly; documented as unsupported |
| A lost link mid-exec leaves the exec running in the container | Medium | A channel exec's deadline kill crosses ssh; a session's group is swept at the run's next open (P41); `docker rm -f` at release is the backstop, as MOD-44's |
| Each open costs ~5 execs on the master (host sweep with nothing to sweep, inspect, two container sweep execs) | Certain | Acceptable at per-session cadence; an `SshHost` open that skips the host sweep is a later refinement |
| Two sides (`ssh`, `ssh_docker`) on one remote discover each other's run markers (markers carry no kind) | Low | Only terminal runs are released; a host-side sweep finds no container PIDs (P40 keeps them in the container); the container goes through its own side's labels |
| The fakes compose wrongly (path rewrites in two layers) and tests pass vacuously | Medium | P47's rewrite rules are each pinned by a T1 case; T11's live set is owed on the host |
| A bound ssh_docker target whose host is edited keeps its old machine and container (M1's deferred twin) | Low | Unchanged from M1's deferral; noted in the doc |
| A test outside T8's list asserts `ssh_docker` is not runnable | Medium | T8's "find the rest" sweep, then the workspace gate |

## Acceptance

- [ ] T1–T11 complete; verifiers on T1, T3, T4 clean.
- [ ] An ssh_docker run works end to end over the composed fakes (T7); its probe binds and fills both boxes (T9).
- [ ] No value on any argv (local ssh, remote docker) or in any remote file; the DSN never on the remote.
- [ ] Every docker-here and ssh path unchanged: their suites green unedited but for the pins named.
- [ ] Owed on the host: `ssh_docker_live`, a real CLI and ACP agent on an ssh_docker target from the TUI, the gate on
      the merged tree.

## Claims to verify

| claim | where to check |
|---|---|
| `DockerCli` is one `program: PathBuf` and every call builds its process in `command_in` | `crates/htui-agent/src/docker/cli.rs:35`, `:146` `supervised`, `:175` `command_in` |
| `DAEMON_DOWN` is private today | `docker/cli.rs:23` |
| `DockerLauncher::wrap` passes values by `-e NAME` from the local client's environment | `docker/launch.rs` `wrap` (`env_names`, `local.env`) |
| `SshLocator::of` reads only `host`/`user`/`port`; `DockerLocator::of` only `image` | `crates/htui-agent/src/ssh.rs:100-122`; `docker/container.rs:137-148` |
| `SshCli::command` is private; `exec_argv`, `classify_exec`, `strip_exited`, `EXITED` are pub | `crates/htui-agent/src/ssh/cli.rs` |
| `DockerHost::run_spec` binds the helper, the relay socket (labelled `LABEL_RELAY`) and the local run dir read-only at `RUN_DIR` | `docker/container.rs:367-410` |
| `DockerHost::held_runs` filters on `LABEL_BOX`, `LABEL_SERVER`, `LABEL_ROLE` | `docker/container.rs:594-630` |
| `ensure_run` makes the local run dir and checks `relay_matches` | `docker/container.rs:488-512` |
| `HELPER_PATH`, `RUN_ROOT`, `HOME_DIR` values; `RUN_DIR` is `/opt/htui/run` | `crates/htui-agent/src/docker.rs`; `docker/container.rs:51` |
| `RUN_SWEEP_SCRIPT` removes `$d/$t.sock`; `sweep_command` has two callers in `host.rs` and test callers only through `sweep_command` | `ssh/launch.rs`; `ssh/host.rs:659`, `:796`; `htui-agent/tests/it/ssh_launch.rs:1042-1074` |
| `SSH_KILL_SCRIPT` makes its `$2` directory `0700` (so `/tmp` itself cannot be the pid dir) | `ssh/launch.rs` `SSH_KILL_SCRIPT` |
| `SshHost::open` with sessions maps `ChannelError::Unreachable` to `target_unreachable_from` | `ssh/host.rs:571-593`, `Fail::sentence` `:861` |
| `SshHost::open_first` caches the absolute helper in `helpers` and runs `check_home` | `ssh/host.rs:611-637`, `:875` |
| `SshHost::session` builds the launcher, relay view and `mcp_dir` | `ssh/host.rs:327-378` |
| `HelperBinary::this_binary` is hashed once per process | `ssh/host.rs:169-174` (`static THIS`) |
| `ssh::probe::probe_target` derives its box id from `target.box_id` and runs platform, canary, helper, `--version`, forwarding, child-probe | `ssh/probe.rs:120-149` |
| `docker::probe::probe_target_within` uses only the host's CLI, helper, user, `box_id` and `start_container` | `docker/probe.rs` `probe_in` |
| The fake ssh puts `<host>/bin` first on `PATH` and rewrites every `/tmp/htui-` in the command string to its host's `tmp` | `ssh/testkit.rs:1-30`, `:110`, `:147` |
| The fake docker finds its state from `$0`, maps `/opt/htui/bin/htui` to `helper` and rewrites `/tmp/htui-exec-` anywhere in an argument | `docker/testkit.rs` `FAKE_DOCKER` (`root=`, `cmd_exec`) |
| `Side::of` maps `SshDocker` to the docker side; `KindTargets::new(docker, ssh)` has two call sites | `crates/htui-orch/src/target/kinds.rs:33-42`; `htui-worker/src/runtime.rs:743`, `htui-orch/tests/it/target_kinds.rs:212` |
| The worker builds docker and ssh sides in `singletons` and keeps `SshProductionHost` across rebuilds | `crates/htui-worker/src/runtime.rs:700-750`, `:251` |
| `SshProductionHost` has one lazy host and `helper_hashes` | `crates/htui-orch/src/target/ssh.rs` |
| `RUNNABLE_KINDS` is `[Local, Docker, Ssh]` on Linux; `owner` answers `MOD-131` for `Ssh | SshDocker` | `crates/htui-core/src/model/target.rs:54-58`, `:405-411` |
| `run_start_refusal` skips machine-not-here for `Ssh | SshDocker` | `model/target.rs:303` |
| `status_with` requires the host's `docker` tag for `Docker | SshDocker` | `model/target.rs:601-610` |
| `attach_child_box` accepts `ssh_docker`; `bind_remote_box` refuses every kind but `ssh` | `store/traits.rs:3669-3720`; `mem.rs:13731`, `:13828`; `pg/write.rs:5749`, `:5882` |
| Remote boxes are only an ssh target's machine in `box_choices`, `box_target`, `delete_target` | `mem.rs:13901`, `:14205`, `:14235`; `pg/write.rs:2779-2791`, `:5445`, `:5488`, `:5557` |
| `bind_remote_box` has exactly five implementors (mem, pg, writer, two spies) | `git grep -n "fn bind_remote_box" -- crates` |
| Conformance cases are listed in `CASES` and dispatched in `run_case` | `store/conformance.rs:184`, `:703-708`, `:2270-2281` |
| `NewRemoteBox` exists beside `NewChildBox`; `AttachedBox` answers both | `model/target.rs` (after `NewChildBox`) |
| `TargetBinding` has 3 fields and 40 literal sites (41 grep lines incl. the struct) | `model/target.rs:201-208`; `git grep -c "TargetBinding {"` |
| The agent worker refuses `SshDocker` with `probe_kind_refused`; `TargetProgram` has two variants and one match | `crates/htui/src/agent_worker.rs:2340-2368`, `:4301-4310`, `:4350` |
| `probe_one_ssh_target` binds with `bind_remote_box`, never writes this box's own failure | `agent_worker.rs` `probe_one_ssh_target` |
| The add form offers docker and ssh only; `fields: [TextField; 5]`; `row_of` maps `IMAGE | HOST` to row 2 | `crates/htui/src/ui/tabs/settings/targets.rs` `add_kinds`, `Form`, `row_of` |
| `target_settings::REQUEST_NAMES` is `[&str; 4]`; `AddSshTarget` sites are the variant, `name()`, routing, the pin test, the serve arm, the busy label | `target_settings.rs:123`, `:590`; `store_worker.rs:770`, `:2061`, `:3753`, `:9193`; `targets.rs:266` |
| `TargetRow::elsewhere` already answers `None` for `SshDocker` | `target_settings.rs:96-111` |
| `snapshot` loads child agent rows only for `Docker | Ssh` | `target_settings.rs` `snapshot` (`matches!(target.kind, TargetKind::Docker | TargetKind::Ssh)`) |
| `box_settings::snapshot`'s `remote` names ssh targets only; `kind_value` formats `ssh target <name>` | `crates/htui/src/box_settings.rs:80-92`; `ui/tabs/settings/boxes.rs:2412-2420`, test `:2647` |
| `ssh_docker_and_enrolled_probes_are_still_refused` pins the ssh_docker probe refusal | `crates/htui/tests/it/ssh_probe.rs:492-510` |
| The model and conformance pins that move with `RUNNABLE_KINDS` | `model/target.rs` `every_kind_but_local_and_linux_docker_and_ssh_is_planned_in_this_build`, `:1258-1268`; `conformance.rs:51745-51800` |
| `live-docker` filters `binary(it) and test(/^docker_live::/)` | `.config/nextest.toml` |
| `child_hostname(name, parent)` is pub | `crates/htui/src/target_settings.rs:438` |
| No engine code branches on `SshDocker` (prepare, place, session are kind-generic) | `git grep -n "TargetKind::" -- crates/htui-orch/src` |

## Verified claims

| claim | verdict | evidence |
|---|---|---|
| `DockerCli` is one `program`; every call builds in `command_in` | TRUE | `docker/cli.rs:35-37`, `supervised:146`, `command_in:175`; `run_in:116` too |
| `DAEMON_DOWN` private | TRUE | `docker/cli.rs:23` |
| `DockerLauncher::wrap` passes values by `-e NAME` from the local env | TRUE | `docker/launch.rs:90-150`, `channel.rs:117` |
| `SshLocator::of` / `DockerLocator::of` keys | TRUE | `ssh.rs:100-121`; `docker/container.rs:137-148` |
| `SshCli::command` private; `exec_argv`, `classify_exec`, `strip_exited`, `EXITED` pub | TRUE | `ssh/cli.rs:239`, `:121`, `:410`, `:365`, `:338` |
| `run_spec` binds helper, relay (`LABEL_RELAY`), run dir ro at `RUN_DIR` | TRUE | `container.rs:367-410` |
| `held_runs` filters `LABEL_BOX`/`LABEL_SERVER`/`LABEL_ROLE` | TRUE | `container.rs:594-633` |
| `ensure_run` makes local dir, checks `relay_matches` | TRUE | `container.rs:488-512` (`relay_matches` private, `:561`) |
| `HELPER_PATH`/`RUN_ROOT`/`HOME_DIR`/`RUN_DIR` values | TRUE | `docker.rs:64-70`; `container.rs:51` |
| `RUN_SWEEP_SCRIPT` and `sweep_command` callers | PARTLY | host callers right; tests call it at `ssh_launch.rs:1042,1069,1074,1100,1141,1243`, `:1247` reads the text; `ssh_host.rs:1065-1185` match `htui-sweep`/`.sweep-` — all hold with the signature kept |
| `SSH_KILL_SCRIPT` makes `$2` 0700 | TRUE | `ssh/launch.rs:96` |
| `SshHost::open` maps `Unreachable` to `target_unreachable_from` | TRUE | `host.rs:571-593`, `:861-870` |
| `open_first` caches the helper, runs `check_home` | TRUE | `host.rs:611-637`, `:875` |
| `SshHost::session` builds launcher, relay view, `mcp_dir` | TRUE | `host.rs:327-378` |
| `HelperBinary::this_binary` hashed once | TRUE | `host.rs:169-174` |
| `ssh::probe::probe_target` steps | TRUE | `ssh/probe.rs:120-149` |
| `probe_target_within` uses only CLI, helper, user, `box_id` | PARTLY | also `host.ensure_home` (A8) |
| fake ssh `<host>/bin` on PATH, rewrites `/tmp/htui-` | TRUE | `ssh/testkit.rs:58`, `:85`, `:110`, `:147` — drove A2 |
| fake docker state from `$0`, helper map, `/tmp/htui-exec-` rewrite | TRUE | `docker/testkit.rs:43`, `cmd_exec`; no `info` today (A8) |
| P38 names (`classify_exec` shape, `run_in`, `SshDest` From, `shell::quote`) | TRUE | `ssh/cli.rs:410`; `cli.rs:116`; `ssh.rs:164`, `:174`; `shell.rs:13` |
| `failure` in `docker::cli` | FALSE | `docker::container::failure`, `pub(super)`, `container.rs:855` (A8) |
| P39 `DockerHost::new` signature, `with_sessions`, `HostUser`, labels | TRUE | `container.rs:213`, `:267`, `:77`; `docker.rs:73-103` |
| `make_private_dir` a `DockerHost` method | FALSE | free `pub(crate) fn`, `container.rs:759` (A8) |
| P40/P41 launcher names, `SweepMode::Keep` | TRUE | `ssh/launch.rs:64-641`; `ssh.rs:421` |
| `check_report` in `docker::probe` | FALSE | `box_probe::child::check_report`, `child.rs:172` (A8) |
| `escape_controls` pub | TRUE | `docker.rs:258` |
| container session dir under `RUN_DIR` works with `target-session` | FALSE | `target_session_cmd.rs:267-300` requires a `.htui` dir → A1 |
| `classify` chain reaches M1 wrapper rows after docker's | FALSE | `docker/cli.rs:301-319` answers every non-started exit → P40 rewritten |
| `Side::of(SshDocker)` → docker side; `KindTargets::new` two sites | TRUE | `kinds.rs:34-42`; `runtime.rs:743`, `target_kinds.rs:212` |
| worker builds sides in `singletons`, keeps `SshProductionHost` | TRUE | `runtime.rs:635`, `:714-752`, `:251` |
| `RUNNABLE_KINDS`, `owner`, `run_start_refusal`, `status_with` | TRUE | `model/target.rs:55-59`, `:405-411`, `:303`, `:601-610` |
| `attach_child_box` accepts ssh_docker; `bind_remote_box` ssh only | TRUE | `traits.rs:3669-3720`; `mem.rs:13731`, `:13828`; `pg/write.rs:5749`, `:5882` |
| remote boxes only an ssh target's machine | TRUE | mem `remote_target_of:13898` (A9); pg `:2780-2791`, `:5446`, `:5487`, `:5557` |
| `bind_remote_box` five implementors | TRUE | mem `:16221`, pg `:5870`, `writer.rs:622`, agent `conformance.rs:901`, `recorder.rs:609` |
| conformance `CASES`/`run_case` | TRUE | `:184`, `:703-708`; arms in `run_case_inline:742` |
| `AttachedBox` answers both | PARTLY | holds one box (`child`) → A9 |
| `TargetBinding` ~41 literal sites | PARTLY | 40 sites (41 grep lines incl. the struct) |
| agent worker refuses `SshDocker`; `TargetProgram` 2 variants, 1 match | TRUE | `agent_worker.rs:2365-2367`, `:4301-4311`, `:4350` |
| `probe_one_ssh_target` binds and never writes own failure | TRUE | `:4507`, `:4571` |
| add form, `fields: [TextField; 5]`, `row_of` | TRUE | `targets.rs:158-167`, `:359`, `:393-400` |
| `REQUEST_NAMES [&str; 4]` and `AddSshTarget` sites | TRUE | `target_settings.rs:123`; `store_worker.rs:770`, `:2061`, `:3753`, `:9193`; `targets.rs:261-268` |
| `TargetRow::elsewhere` `None` for `SshDocker`; `snapshot` rows `Docker | Ssh` | TRUE | `target_settings.rs:96-111`, `:305` |
| Boxes `remote` ssh-only, `kind_value` | TRUE | `box_settings.rs:79-91`; `boxes.rs:2413-2421` → A10 |
| `ssh_docker_and_enrolled_probes_are_still_refused` | TRUE | `htui/tests/it/ssh_probe.rs:492-510` |
| `RUNNABLE_KINDS` pins | TRUE | complete list in A12 |
| `live-docker` filter | TRUE | `.config/nextest.toml:46-48` |
| `child_hostname` pub | TRUE | `target_settings.rs:438` |
| no engine code branches on `SshDocker` | TRUE | only `kinds.rs:40` |
| P37 sentence helpers, refusal order, pg `FOR UPDATE` | TRUE | `traits.rs:4428-5932`; `pg/write.rs:5878` |
| `locator_refusal` per-kind keys | PARTLY | kind-blind; ssh_docker keys pass today, unchanged |
| P44/P46 names (`ChannelTargets`, `LazySshHost`, `UnreachableTargets`, `check_add_ssh`, `ssh_not_linux`, …) | TRUE | `ops.rs:312-347`; `target/ssh.rs:80`, `:259`; `targets.rs:691-1025`; `ssh.rs:319` |
| task independence (T1 ∥ T2 ∥ T3) | FALSE | shared `ssh.rs`/`tests/it/main.rs` lines and T3's trait change → serial lane (A11) |
