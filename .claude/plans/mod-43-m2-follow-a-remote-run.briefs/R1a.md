# MOD-43 M2 fix round R1a — listener health, hinted tables, doc (rust-reviewer findings 2, 3, 7)

Context: M2 (`789754f0..79570a64`) follows remote runs with NOTIFY hints. Plan:
`.claude/plans/mod-43-m2-follow-a-remote-run.plan.md` (read P1, P2 only if needed). Review diff: `/tmp/mod43m2.diff`.
Confirm each finding against the code before acting; if one is wrong, say so and skip it.

## Finding 2 (medium) — a silently dead listener connection is never noticed
`crates/htui-store/src/hints.rs` `HintListener::next` / `listen`: `try_recv` waits on a socket with no keepalive and
nothing probes it; after a NAT/VPN drop or a laptop sleep no FIN/RST arrives, so the listener never errors, never
sends `Listening`, and the catch-up never runs. Fix (decided): wrap the wait in a timeout (`HINT_PROBE`, 30 s); when
it fires, run `SELECT 1` on the listener's connection (`&mut PgListener` implements `Executor`) under its own short
timeout (5 s); a failure or timeout takes the existing `Lost` path (reconnect, then `Listening` → catch-up). Test:
in `crates/htui-store/tests/it/hints_pg.rs`, a listener whose probe fails is reconnected and sends `Listening` (a
deterministic seam: make the probe interval a parameter of `listen`/`connect` so a test can use ~200 ms, and break
the connection in a way that does not send FIN — if no portable way exists, test the timeout→probe→Lost branch with
a probe that errors, and say so). Keep the 30 s production value.

## Finding 3 (low) — rows the Runs pane reads send no hint
`crates/htui-store/migrations/0048_run_hints.sql`: `run_collect`, `integration` and `run_plan` have `run_id` but no
trigger, so a collect settled on box B, a landing outcome, or a plan change shows only at the 4 s poll (a landing
on a `done` run never, as the poll needs an active run). Fix (decided): add the three tables to the trigger
`FOREACH` array **in place in `0047`** (the migration has not left this branch; say so in the migration header's
history line) and to `migration_0047_adds_the_hint_triggers` in `crates/htui-store/tests/it/migrations.rs`, and an
`each_row_table_hints_its_run` style case for each in `hints_pg.rs`. Verify each table really has a `run_id` column
the row function can read; if one does not, leave it out and say why.

## Finding 7 (low) — a stopped TUI holds back the NOTIFY queue
`docs/htui-worker.md`, the pool/listener paragraph: one sentence that a suspended TUI (Ctrl-Z) keeps its LISTEN
session and holds Postgres's notification queue; resume or quit it. Also correct the doc's "the network dropped"
reconnect sentence to match finding 2's probe (within about 30 s). Also, the landing/collect hint sentence must match
finding 3.

## Files owned
`crates/htui-store/src/hints.rs`, `crates/htui-store/migrations/0048_run_hints.sql`,
`crates/htui-store/tests/it/{migrations,hints_pg}.rs`, `docs/htui-worker.md`. If a caller of `listen`/`connect`
changes signature, its call site in `crates/htui/src/store_worker.rs` may be touched minimally; say so.

## Check
`cargo test -p htui-store --all-features --lib hints` &&
`cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^migrations::/) or test(/^hints_pg::/))'` &&
`cargo check --workspace --all-features --all-targets`; clippy both forms and rustfmt on htui-store (and htui if touched).
