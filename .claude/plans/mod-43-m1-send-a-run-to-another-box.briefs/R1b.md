# MOD-43 M1 fix round R1b — engine and worker start path (rust-reviewer findings 3, 4, 5)

Context: M1 (`4f6206e6..0b0acacf`) lets a run start on another box. Plan:
`.claude/plans/mod-43-m1-send-a-run-to-another-box.plan.md` — read only Shared decisions P6–P9 if you need
background. Confirm each finding against the code before acting; if one is wrong, say so and skip it.

## Finding 3 (low) — a failed run read lets the TUI treat a run queued for another box as its own claim
`crates/htui-worker/src/runtime.rs` `start_run`: the run row read before the P9 check is `.ok().flatten()`; on a
read error `row` is `None` and the code falls through to `engine.claim`, which answers `NotClaimable` →
`ClaimRefused`; the run is pushed onto this process's retry queue and `reclaim` retries it on every rest, and the
person reads "claim refused" for a run correctly queued on B. Fix: decide "queued elsewhere" without depending on
that read succeeding — preferably have `Engine::enqueue_on` (or its outcome) report the run's driver box, which the
engine knows from the binding at enqueue, and use it in both `runtime.rs` `start_run` and the engine's
`start_run` (`crates/htui-orch/src/engine.rs`, which today re-reads the run after `enqueue_on` and reports a read
error as a failure although the run exists). Keep the outcome `Started { Queued }` for a run queued elsewhere. Tests:
a runtime test (and an engine test) where the post-enqueue run read fails (a failing-store seam if one exists; if
none exists and adding one is out of proportion, make the code not need the read and say so) — the start answers
`Started { Queued }` and nothing goes on the retry queue.

## Finding 4 (low) — a picked start creates the box's `local` target before its refusals run
`crates/htui-orch/src/engine.rs` `enqueue_with`: `box_target(machine)` runs before `run_start_refusal`, the tag check,
rung 4 and the checkout check, so a refused picked start leaves a new, undeletable `local` target row (and, via
`fk_target_box ON DELETE RESTRICT`, an undeletable box). P8 says a picked refusal writes nothing. Fix: run the
refusals against the box without creating the row (read an existing bound row if present, else build the binding
from the box row — `TargetBinding`/`Target` values in memory with the kind `local` and that `box_id`), and call
`box_target` only right before `create_run`. Test: an engine test that a picked start refused (missing tags, no
checkout, unknown executor) on a box with no target row leaves no target row (`targets()` count unchanged).

## Finding 5 (low) — `no_checkout` runs one query per repo
`crates/htui-orch/src/engine.rs` `no_checkout`: `repo_box_paths(repo)` per repo in scope on every remote start and
auto admission. Fix: one read of the target box's checkouts (e.g. `WorkerHost::repo_paths(on)` or an existing
`WorkerStore` read that lists a box's `repo_box_path` rows; do not add a store method unless none exists), compared
against the scope. Behaviour and refusal text unchanged; existing tests stay green.

## Files owned
`crates/htui-orch/src/engine.rs`, `crates/htui-orch/src/command.rs` (only if the outcome type changes),
`crates/htui-worker/src/runtime.rs`. Anything else: say so in the report.

## Check
`cargo test -p htui-orch --all-features --lib engine::` &&
`cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or test(/^target_/))'` &&
`cargo test -p htui-worker --all-features --lib runtime::` &&
`cargo nextest run -p htui-worker --all-features -E 'binary(it) and (test(/^auto_queue::/) or test(/^target_/))'` &&
`cargo check --workspace --all-features --all-targets`; clippy both forms and rustfmt on htui-orch, htui-worker.
