# MOD-44 M1+M2 review (rust-reviewer, 2026-11-19) — closed, R1 landed

Range reviewed: `main..6a0f3f6b` (M1 T1-T8, the 4e337a77 test fix, M2 T1-T11). Three area
instances (htui-agent; htui-orch; core/store/worker/mcp/htui), read-only, no builds. Initial verdict: **block** on
the four highs.

## Closure & Dispositions (2026-11-20)

All three areas completed R1 implementation and verification on `hr/MOD-44` (`ec317486`..`a460d8f3`), followed by
host `docker_live` (**21/21 passed**) and full `scripts/gate.sh` (**PASSED**, 10,812/10,812, Postgres & Qdrant live,
0 flakes).

- **Highs (all fixed):** `A-H1` (`8da9811b`, `d5c734cc`), `O-H1` (`6080afd7`), `O-H2` (`b24f4ce8`: refused
  promote-to-chat on driven runs + recorded in M2 plan), `C-H1` (`934ffe72`, `81af5fd9`, `7a3b19da`: `htui.server`
  label via `pg_control_system()` + `current_database()`, no new migration).
- **Mediums:** `A-M1`/`M3`/`M4` (`8da9811b`), `A-M2` (`ec317486`); `A-M5` **rejected** (`d5c734cc` live pin showed
  `docker exec` exits immediately without waiting for background stdout writers); `O-M1`/`O-M2` (`e77411ae`), `O-M3`
  (`046104ab`), `O-M4` (`ea87cc2a` + repair `7abe8f77`: RAII `TreeSnapshot` reader pins); `C-M1` (`eadffd4e`), `C-M2`
  (`7d22559a`), `C-M3` (`cd079461`).
- **T11 `docker_live` gap & host live-run fixes:** `d5c734cc` (missing T11 agent cases), `1e3b9456` (switch `keyring`
  to pure-Rust `async-secret-service` + `async-io` so `htui` helper drops `libdbus-1.so.3` in containers), `a460d8f3`
  (bump `docker_live` `DEFAULT_IMAGE` to `buildpack-deps:resolute-scm` for host glibc 2.43).
- **Lows applied:** lane M1 T6 (`6080afd7`), lane M1 `KILL_SCRIPT` race + `A-L1`/`L2`/`L4` (`8da9811b`),
  `A-L5`/`L6` (`032aed7d`), `O-L1` (`f6bf2ae9`), `O-L2` (`e77411ae`), `O-L4` (`a94d29c2`), `C-L1` (`9b59c17b`),
  `C-L3` (`daa586cd`), `C-L4`/`L5` (`133dfa43`).
- **Lows deferred for maintainer:** `A-L3`, `A-L7`, Area A verifier's 2 lows (`.killed` marker debris in container
  `/tmp`; `htui-exec: started` line kept in placed session `stderr_tail`), `O-L3`, `O-L5`, `O-L6`, `O-L7` (project MCP
  specs in containers), `C-L2`, lane M2 T1 (`tests/it/placement.rs`), lane M2 T8 (`repo_box_path` fallback /
  `fake.rs`).
- **Cache flake:** `cache::the_spawned_refresher_passes_and_follows_the_scope` passed cleanly on the quiet-box gate at
  `a460d8f3` (0 retries).
- **M3:** stays for its own session (`.claude/plans/mod-44-m3-a-person-can-start-one.plan.md`, fact-checked against M2).

## High

- **A-H1 (htui-agent) `classify` reads a command's own stderr as docker's failure, and misses some real docker
  failures.** `crates/htui-agent/src/docker/cli.rs:173`, `:189`; used by `docker/channel.rs:183`,
  `DockerLauncher::classify`, htui-orch `verify.rs:836`. An agent's `command_run` of `docker ps` inside the container
  (no daemon there) prints docker's daemon-down line, exits 1, and htui reports "the docker daemon cannot be reached";
  a script printing `Error: postgres is not running` becomes a transport error. Conversely `Error response from
  daemon: Container … is restarting` passes through as an exit code. Fix: the wrappers write a marker
  (`htui-exec: started`) as their first stderr line and strip it — no marker means the exec never started, so the
  stderr is docker's; with the marker it is the command's. Add lookalike cases through `command_run`.
- **O-H1 (htui-orch) A driven run with an empty repo scope runs its agents on this box.** `engine/target.rs:1178-1180`
  `place_read` treats "no `run_collect` rows" as "before prepare" and answers this box's place, uncached. A run with
  no repos never gets a collect row, so every step prepares on `GixIsolator`, `spec.place` is `None`, and
  `command_run`/verify run locally — unconfined on the host. Fix: the fallback only while the prepare stage row is not
  `Done`; after it, `targets.place(&binding, run.id, &[])` (`ChannelIsolator` handles an empty scope via
  `make_steps_dir`). Conformance case.
- **O-H2 (htui-orch + htui) Promote-to-chat on a driven step opens the chat on this box at a container path.**
  `engine.rs:2790` (`opening()`/`chat_dirs`) and `crates/htui/src/agent_worker.rs:1379` (`place: None`, no shell,
  no relay). `promote_enabled` has no `is_driven` check. Fix: refuse `promote` for a driven run in
  `command::promote_enabled` (simplest; say so in the sentence), or carry the place in `Opening` and `open` the
  target first. Not in any plan: decide, and record it in the M2 plan.
- **C-H1 (worker/agent/orch) The run-host sweep can delete another server's live or parked run.**
  `crates/htui-worker/src/runtime.rs:2611-2664`, `engine/target.rs:457-482`, `docker/container.rs:521-529`.
  `held_runs` filters on the box and role labels only; every server this machine connects to shares the box id from
  `box.toml`, and `sweep_run_hosts` releases a run missing from *its own* store. A TUI on one database and a worker on
  another (or after a DSN switch) delete each other's containers and uncollected run volumes. Fix: a server label
  (e.g. Postgres `system_identifier` + database name) on every run container and volume, filtered in `held`; at
  minimum release only runs whose row exists and is terminal.

## Medium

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
- **A-M5 (unverified; pin in `docker_live`)** A background process holding stdout turns an exit into an unkillable
  timeout (`docker/channel.rs:27-29`): `docker exec` waits for every writer; the wrapper already removed `$p`. Fix:
  record the exit in `$p.exit`, keep `$p`, let the channel remove both after the client returns.
- **O-M1** `ChannelTargets`' per-run cache freezes the first `repos` (`target/ops.rs:344-365`): `place_held` from a
  release path after a lost lease mid-prepare caches a one-repo place; after re-adoption every step on repo 2 is
  `Refused(clone_missing)`. Fix: rebuild/extend when the repo set differs (keep locks), or a non-populating peek for
  `place_held`.
- **O-M2** A target session with no relay is cached for the whole run (`target/ops.rs:363`, `container.rs:212-226`):
  a `relay_source()` error at first `place` caches `relay: None`; every later session fails `relay_not_mounted`.
  Fix: resolve the session lazily in `drive_once` after `open`, or do not cache a relay-less place while a relay
  source is configured.
- **O-M3** A merge interrupted by a channel error can leave `MERGE_HEAD` in the clone (`target/isolate.rs:949`,
  `premerge_part` `:1608`). Fix: best-effort `merge --abort` on `Err` before propagating.
- **O-M4** Snapshots are never evicted inside a run (`target/snapshot.rs:157-204`): up to 256 MiB per new commit
  until release. Fix: drop older copies for that run once a new one is in place (refcount or grace).
- **C-M1** Editing a docker target's locator keeps the old `image_digest` (`pg/write.rs:4879` `edit_target`, MemStore
  alike): the target stays `Ready` and runs the old image (`--pull never`). Fix: clear `image_digest`/`probed_at`
  (and `probe_error`) when the locator changes, both stores, conformance case.
- **C-M2** The sweep warns every 120 s on a box with the docker CLI but no reachable daemon (`engine/target.rs:466`).
  Fix: skip when no non-retired docker target is bound to this box, or warn once then debug; call `held()` before
  `Kit::read`.
- **C-M3** A panic in `htui child-probe` reaches Sentry and the network (`crates/htui/src/main.rs:82`: `sentry::init`
  runs before dispatch). Fix: no Sentry (or `dsn = None`) for `ChildProbe` (and probably `Mcp`).

## Low (carried from the lane and the review)

- Lane: M1 T6 — `prepare_stage`'s recovery arms for a `Failed`/`Cancelled` prepare row end a driven run without
  `release_run_host` (`engine/target.rs` ~233-246). M2 T1 — the placement test does not prove an inherited billing
  variable is unset (`tests/it/placement.rs` ~1185). M2 T8 — a driven step with no `run_step_tree` row falls back to
  the target box's `repo_box_path`, not the run's clone (D108: fan-out assembly, judge). M2 T8 edited `fake.rs`
  outside its set (`FakeTargets::refuse_place`; harmless). M1 `KILL_SCRIPT` race: pid file vanishing between `[ -f ]`
  and `cat` gives `kill` an empty pid.
- A-L1 kill before the pid file exists exits 0 and the command then runs unstoppable (fix: a `$p.killed` marker the
  wrapper checks). A-L2 `unset` of a non-identifier name kills the dash wrapper (`launch.rs:35`). A-L3 relay-mismatch
  race: remove by container ID, not name (`container.rs:424`). A-L4 `placement::testkit::WRAPPER` is an unpinned copy
  of `SESSION_WRAPPER` (`placement.rs:185`). A-L5 the probe input file holding launch env values is written umask
  0644 (`docker/probe.rs:286`, `:294`; use 0600 `create_new`). A-L6 `report.spec_error` logged without
  `escape_controls` (`probe.rs` ~396). A-L7 `Spawned::signal` with a remote panics outside a runtime
  (`launch.rs:1038-1041`; latent).
- O-L1 a verify exiting 125 with no output passes as `Unavailable(tree_gone)` (`target/verify.rs:30`, `:164`; print a
  marker). O-L2 `place_held_read` after release repopulates the cache and binds the relay (`engine/target.rs:1252`).
  O-L3 a relay mismatch can `rm -f` the container under a running sibling session. O-L4 `.expect` on std `Mutex` in
  `target/isolate.rs:226`, `:244`, `:256`. O-L5 snapshot refuses names with `:` as second char (`snapshot.rs:279`);
  `git archive` honours `export-ignore`/`export-subst`. O-L6 `drive_once` holds `place` for the whole session
  (`engine.rs:11565`). O-L7 project-bound MCP server specs are handed to a container session unchanged
  (`engine.rs` ~11723): decide (filter or document).
- C-L1 the default `ToolHost::open_placed` drops the shell (`tools.rs:621`; remove the default). C-L2 targets scratch
  lands in `/tmp/targets` for a tempdir scratch root (`runtime.rs:613`). C-L3 `child_probe_cmd.rs` asserts
  `OsFamily::Linux` under `cfg(unix)` (macOS fails). C-L4 `probe_error_is_blank` checks `is_empty()` only
  (`mem.rs:13673`, `pg/write.rs:5602`). C-L5 a NUL in `arch`: MemStore stores it, Postgres errors.

## Areas the reviewers found clean

Secrets (values only as `-e NAME`, `HTUI_OWN_ENV` stripped, no value in any `Debug`), mounts (helper and run dir
read-only, no docker socket), wrapper quoting, the unplaced local path (supervision move verbatim), probe cleanup,
`record_target_probe` (refusal order, nothing written on refusal, digest kept on `Failed`), migration 0053 and cache
0016, `.sqlx`, the `child-probe` protocol (bar C-M3), the relay token, `command_run`'s cwd and budget, the worker
sweep's role gating and shutdown (bar C-H1), non-Linux cfgs, routing of every driven isolator/verifier call (bar
O-H1/O-H2), container lifetime, per-repo guards, git argv paths, the snapshot unpack's safety, stack boxing.
