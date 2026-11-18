# MOD-43 M3 fix round R1b — label details, stale reads, docs (review findings 2, 3, 4, 5)

Context: M3 (`1dbefedf..5620334c`) adds liveness labels. Plan `.claude/plans/mod-43-m3-liveness.plan.md` (read P6,
P8, P9, P-FC 1 if needed). Review diff: `/tmp/mod43m3.diff`. Confirm each finding against the code before acting; if
one is wrong, say so and skip it.

## Finding 3 (low) — the overdue detail rounds the deadline down
`crates/htui/src/ui/tabs/backlog/detail/runs.rs` (~`:2055-2058`) formats the deadline with `seen_ago` (rounds down),
so 5400 s reads `past its 1 h deadline`. Fix: an exact duration formatter for the deadline (`1 h 30 min`, `2 h`,
`45 s`, `1 min 59 s`), kept within the detail line's width (it is cut with `…` like the rest of line 2). Unit tests
with non-round values (5400, 119, 7200, 45).

## Finding 4 (low) — a failed `RelayView` freezes the labels
`runs.rs` (~`:2693`) and the `try_serve` RelayView arm in `crates/htui/src/store_worker.rs`: a failed reply leaves
the pane's old `live`, and later `Runs` replies relabel from it, so ages like `working · 12 s` stay frozen. Fix
(decided, in `runs.rs` only): on a `Failed { request: "relay_view", .. }` for the shown item, set `live` to
`LiveView::Unread` (or the offline value if the failure is the unreachable one — use what the pane already has for
offline) and relabel, so no stale age is shown. Unit test.

## Finding 2 (low) — the doc says no machine's clock enters any age
`docs/htui-worker.md` (~`:196-198`): add that `⧗ overdue` and `quiet · no event in …` measure from the walking box's
start stamp (`run_step.started_at`), so that box's clock skew shows there.

## Finding 5 (low) — two doc statements overclaim
`docs/htui-worker.md` (~`:179`): `◌ queued` "so it claims the run at its next poll" → it is picked up when admitted
(slots, budget, tags and workspace stops still apply). (~`:539-542`) the upgrade note: any older htui binary that
executes a box (a TUI on a `tui` box included) never stamps `executor_seen_at`.

## Gate finding — two `liveness_pg` tests are load-flaky
The M3 gate ran `liveness_pg::a_lapsed_lease_reads_unknown` and `ages_ignore_the_executing_boxs_clock` FLAKY: the
helper at `crates/htui/tests/it/liveness_pg.rs:305` asserts an age is "about" an expected value with a fixed slack,
and under load the read lands 12-13 s after the write (`PT43.158706S is not about PT30S`, `PT11.833897S is not about
P0D`). Fix: bound each age by what the test can know — `expected <= age <= expected + (wall time measured from
just before the write to just after the read)` (plus a small constant for clock granularity), never a fixed slack.
Keep the tests' intent (a skewed executing-box clock must not move the age). Run the module 5 times in a row and
once beside a loaded `cargo build` if feasible; report the results.

## Files owned
`crates/htui/src/ui/tabs/backlog/detail/runs.rs`, its snapshots if the deadline text moves one (name each),
`docs/htui-worker.md`, `crates/htui/tests/it/liveness_pg.rs`.

## Check
`cargo test -p htui --all-features --lib -- ui::tabs::backlog` &&
`cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^backlog::/) or test(/^backlog_runs::/) or test(/^liveness_pg::/))'`
&& `cargo insta test -p htui --all-features` (background; then pending-snapshots; read each) ; clippy both forms and
rustfmt on htui.
