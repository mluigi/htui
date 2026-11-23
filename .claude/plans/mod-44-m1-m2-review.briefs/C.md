# MOD-44 R1 area C: core/store/worker/htui (+ the run-host sweep across agent/orch)

Read `shared.md` in this directory first; it is part of this brief.

Files you own: `crates/htui-worker/src/runtime.rs`, `crates/htui-store/src/{mem.rs,pg/**}` and the store traits
in `crates/htui-core` as needed, conformance cases in `crates/htui-orch/src/conformance.rs` (+ `fake.rs`),
`crates/htui-orch/src/engine/target.rs` (`sweep_run_hosts`, ~:457-482) and `target/docker.rs` (`held`),
`crates/htui-agent/src/docker/container.rs` (`held_runs`, labels, ~:521-529) and its tests,
`crates/htui/src/main.rs`, `crates/htui-*/src/tools.rs` (C-L1), `child_probe_cmd.rs` tests (C-L3). Areas A and O
are already committed on the branch; build on them.

Check: `cargo nextest run -p htui-store --all-features` (needs the test Postgres from `.env`);
`cargo nextest run -p htui-orch --all-features`; `cargo nextest run -p htui-worker --all-features`;
`cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^docker/)'` and the docker_live suite
(`--run-ignored only -E 'test(/^docker_live::/)'`) if you changed container labels;
`cargo nextest run -p htui --all-features -E 'binary(it)'` if you touched htui; featureless and all-features clippy
on each touched crate; `cargo fmt --all --check`; `.sqlx` stays in sync if you add or change a query (see
`docs/` / memory: `cargo sqlx prepare` needs a migrated scratch DB; byte-identical SQL reuses an entry).

## High (must fix)

- **C-H1 The run-host sweep can delete another server's live or parked run.**
  `crates/htui-worker/src/runtime.rs:2611-2664`, `engine/target.rs:457-482`, `docker/container.rs:521-529`.
  `held_runs` filters on the box and role labels only; every server this machine connects to shares the box id from
  `box.toml`, and `sweep_run_hosts` releases a run missing from *its own* store. A TUI on one database and a worker on
  another (or after a DSN switch) delete each other's containers and uncollected run volumes. **Decided
  (shared.md): a server label on every run container and volume, filtered in `held`; the sweep still releases its
  own-label runs whose row is missing or terminal.** Tests: `held_runs` ignores a run carrying another server's
  label (fake docker and `docker_live`); conformance: two stores, one box, neither sweep releases the other's run.

## Medium (fix, or give the reason in `deviations`)

- **C-M1** Editing a docker target's locator keeps the old `image_digest` (`pg/write.rs:4879` `edit_target`, MemStore
  alike): the target stays `Ready` and runs the old image (`--pull never`). Fix: clear `image_digest`/`probed_at`
  (and `probe_error`) when the locator changes, both stores, conformance case.
- **C-M2** The sweep warns every 120 s on a box with the docker CLI but no reachable daemon (`engine/target.rs:466`).
  Fix: skip when no non-retired docker target is bound to this box, or warn once then debug; call `held()` before
  `Kit::read`.
- **C-M3** A panic in `htui child-probe` reaches Sentry and the network (`crates/htui/src/main.rs:82`: `sentry::init`
  runs before dispatch). Fix: no Sentry (or `dsn = None`) for `ChildProbe` (and probably `Mcp`).

## Lows

Apply: **C-L1** the default `ToolHost::open_placed` drops the shell (`tools.rs:621`; remove the default so each
host must implement it). **C-L3** `child_probe_cmd.rs` asserts `OsFamily::Linux` under `cfg(unix)` (macOS fails;
use `cfg(target_os = "linux")` or assert per OS). **C-L4** `probe_error_is_blank` checks `is_empty()` only
(`mem.rs:13673`, `pg/write.rs:5602`; use `trim().is_empty()` in both). **C-L5** a NUL in `arch`: MemStore stores it,
Postgres errors (refuse it in both, conformance case).

Leave (listed for the maintainer): C-L2 targets scratch lands in `/tmp/targets` for a tempdir scratch root
(`runtime.rs:613`); lane M2 T1 — the placement test does not prove an inherited billing variable is unset
(`tests/it/placement.rs` ~1185); M2 T8 edited `fake.rs` outside its set (harmless).
