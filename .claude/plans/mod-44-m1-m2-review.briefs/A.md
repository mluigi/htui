# MOD-44 R1 area A: htui-agent (docker channel, launcher, container, probe) + docker_live gap

Read `shared.md` in this directory first; it is part of this brief.

Files you own: `crates/htui-agent/src/docker/**`, `crates/htui-agent/src/placement.rs`,
`crates/htui-agent/tests/it/docker_*.rs` (including `docker_live.rs`), the agent's fake docker in its testkit, and,
for A-H1 only, the consumer `crates/htui-orch/src/target/verify.rs` (~:836) plus its tests.

Check: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^docker/)'`;
`cargo test -p htui-agent --all-features --lib docker`;
`cargo nextest run -p htui-agent --all-features --run-ignored only -E 'test(/^docker_live::/)'`;
if you touched htui-orch: `cargo nextest run -p htui-orch --all-features -E 'test(/verify/)'`;
`cargo clippy -p htui-agent --all-targets --all-features -- -D warnings && cargo clippy -p htui-agent -- -D warnings`
(and the same for htui-orch if touched); `cargo fmt --all --check`.

## High (must fix)

- **A-H1 `classify` reads a command's own stderr as docker's failure, and misses some real docker
  failures.** `crates/htui-agent/src/docker/cli.rs:173`, `:189`; used by `docker/channel.rs:183`,
  `DockerLauncher::classify`, htui-orch `verify.rs:836`. An agent's `command_run` of `docker ps` inside the container
  (no daemon there) prints docker's daemon-down line, exits 1, and htui reports "the docker daemon cannot be reached";
  a script printing `Error: postgres is not running` becomes a transport error. Conversely `Error response from
  daemon: Container … is restarting` passes through as an exit code. Fix: the wrappers write a marker
  (`htui-exec: started`) as their first stderr line and strip it — no marker means the exec never started, so the
  stderr is docker's; with the marker it is the command's. Add lookalike cases through `command_run`.

## Medium (fix, or give the reason in `deviations`)

- **A-M1** The in-container kill runs only on `TimedOut`/`OverCap` (`docker/channel.rs:192`): an `Io` stop (disk full
  writing a bundle) or a dropped `exec` future kills only the local client; `git` keeps running holding
  `index.lock`. Fix: a drop guard armed across `run_spec` that spawns the kill exec (as probe.rs's `Removal`).
- **A-M2** A failed root `chown` leaves a running container with root-owned volumes for good
  (`docker/container.rs:572-574`, `:592`): the next `ensure_run` reuses it. Fix: `rm -f` on chown failure, or re-run
  the chown in `use_existing`.
- **A-M3** A launch's environment reconfigures the local docker client (`docker/launch.rs:118-121`): `DOCKER_HOST`,
  `DOCKER_CONTEXT`, `DOCKER_CONFIG`, `DOCKER_TLS_VERIFY`/`DOCKER_CERT_PATH`, `HOME` from the agent row or `spec.env`
  are applied to the `docker` process. Fix: refuse those names (`env_name_refused`), or pass values by `--env-file`
  from a 0600 file in the private run dir.
- **A-M4** The pid file's location follows each exec's `TMPDIR` (`SESSION_WRAPPER` `docker/launch.rs:35-37`,
  `EXEC_WRAPPER`/`KILL_SCRIPT` `docker/channel.rs:27`, `:34`): a session with `-e TMPDIR` writes it elsewhere, the kill
  finds nothing, exits 0, and the agent keeps running. The fake pins `TMPDIR`, hiding it. Fix: one fixed directory,
  e.g. `/htui/.htui-exec/`, computed before the unsets.
- **A-M5 (unverified — pin it in `docker_live` first)** A background process holding stdout turns an exit into an
  unkillable timeout (`docker/channel.rs:27-29`): `docker exec` waits for every writer; the wrapper already removed
  `$p`. Fix: record the exit in `$p.exit`, keep `$p`, let the channel remove both after the client returns. Write
  the `docker_live` case first; if it shows no problem, keep the test and reject the finding with that evidence.

## Lows

Apply: **A-L1** kill before the pid file exists exits 0 and the command then runs unstoppable (fix: a `$p.killed`
marker the wrapper checks). **A-L2** `unset` of a non-identifier name kills the dash wrapper (`launch.rs:35`).
**A-L5** the probe input file holding launch env values is written umask 0644 (`docker/probe.rs:286`, `:294`; use
0600 `create_new`). **A-L6** `report.spec_error` logged without `escape_controls` (`probe.rs` ~396). **M1
`KILL_SCRIPT` race**: pid file vanishing between `[ -f ]` and `cat` gives `kill` an empty pid. **A-L4** if cheap:
`placement::testkit::WRAPPER` is an unpinned copy of `SESSION_WRAPPER` (`placement.rs:185`) — pin it with a test or
reuse the constant.

Leave (listed for the maintainer): A-L3 relay-mismatch race (remove by container ID, not name, `container.rs:424`),
A-L7 `Spawned::signal` with a remote panics outside a runtime (`launch.rs:1038-1041`; latent).

## Also: the M2 T11 gap in `crates/htui-agent/tests/it/docker_live.rs`

Add the agent cases T11 never wrote (each `#[ignore]`d like the file's others, using its existing helpers and
lock): (1) a remote signal and a remote kill reach the process inside the container; (2) `-e NAME` passes the value
from the launching environment; (3) no secret value appears in `docker inspect` of the container nor in the
container's `/proc/1/environ`; (4) the store DSN (`HTUI_*DATABASE_URL`-style variables) is absent inside; (5) a
placed `command_run` timeout stops the command inside the container (not only the local client). Plus the A-M5
case above and an A-H1 lookalike case (`docker ps` run inside the container is the command's failure, not the
daemon's). Read M2 T11's brief (`.claude/plans/mod-44-m2-agents-in-the-container.plan.briefs/T11.md`) for the
intended shape of each.
