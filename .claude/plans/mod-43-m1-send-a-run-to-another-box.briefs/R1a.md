# MOD-43 M1 fix round R1a — store, picker and docs (rust-reviewer findings 1, 2, 6)

Context: M1 (`4f6206e6..0b0acacf`) lets a run start on another box. Plan:
`.claude/plans/mod-43-m1-send-a-run-to-another-box.plan.md` — read only Shared decisions P2, P4, P8, P11, P12 if you
need background. Confirm each finding against the code before acting; if one is wrong, say so and skip it.

## Finding 1 (medium) — the picker calls a box `ready` that has no checkout
In the missing-tags offer (`crates/htui/src/ui/tabs/backlog/detail/runs/run_on.rs` `Picker::new`, `refusal()`),
`y` sends `Unblock`, and the `Unblocked` reply sends `StartRun { on }`. The picker checks tags only, so a box with
no checkout of the item's repos is listed `ready`; the start is then refused `NoCheckout` (a picked refusal writes
nothing, P8) and the item is left unblocked with its stale "missing tags" note. The plain `O` picker has the same
false `ready`.

Fix (decided): `BoxChoice` (`crates/htui-core/src/model/box_.rs`) gains `pub no_checkout: Vec<String>` — the names
of the item's repos in scope that the box has no `repo_box_path` row for, in the same order and naming the engine's
`NoCheckout` refusal uses (see `Engine::no_checkout` / the refusal's repo naming in `crates/htui-orch/src/engine.rs`;
use the item's default repo scope: the same set `enqueue_with` checks when `repo_scope` is `None`). Empty for this
box (`here`), because a local run on this box is the isolator's business (P7). Computed in both stores' `box_choices`
(`crates/htui-core/src/store/mem.rs`, `crates/htui-store/src/pg/write.rs`; regenerate `.sqlx` if a query changes, per
the lane notes) and pinned in the conformance case
`box_choices_list_machines_with_executor_age_and_missing_tags` (`crates/htui-core/src/store/conformance.rs`) and the
`pg_criteria::box_target_and_box_choices_see_another_machine` case (a second machine with no checkout lists the repo;
after a `repo_box_path` row for it, the list is empty). The picker treats a non-empty `no_checkout` like an `Other`
executor: listed, its line reads `no checkout of <repos>` instead of `ready`, and `y` puts the `NoCheckout`-style
reason on the status line and sends nothing. The offer still lists only boxes with no missing tags, but `y` on one
with `no_checkout` is refused the same way, so `Unblock` is never sent for it. Tests: a runs.rs/run_on.rs unit test
for each (plain picker and offer), and a snapshot update only where the new field changes text.

## Finding 2 (low) — Postgres `box_target` can fail where Memory picks the suffixed name
`crates/htui-store/src/pg/write.rs` `box_target`: two machines with the same hostname asking at once both see the
plain name free; the second insert fails `23505` on `uq_target_name` → `target_name_taken`. Fix: on a `23505` whose
constraint is `uq_target_name`, retry once inside a savepoint with the suffixed name from `box_target_names`. Test in
`crates/htui-store/tests/it/pg_criteria.rs` if a deterministic one is feasible (two transactions, the first holding
its insert uncommitted); otherwise a unit-level test of the retry branch and say so.

## Finding 6 (low) — `docs/htui-worker.md` "Sending a run to another box" does not match T4
Fix the section:
- the cascade levels are item, workflow, project, workspace and the Settings default (no "phase");
- the target line shows the target's **name** (`<hostname>`, or `<hostname cut to 53> (<8 hex>)` after a name clash,
  and it keeps its first name after a hostname change), not always the hostname;
- `queued for <box>` in the queue overlay applies to auto-mode entries; a run started with `O` or `R` is not a queue
  entry (say where it shows instead: the Runs pane's target line and box column);
- the offer fires on any `R` refused for missing tags (this box included), and only if no key is pressed between `R`
  and the refusal;
- a box with no checkout of the item's repos is listed but cannot be chosen (finding 1), so the offer never unblocks
  an item it cannot start.
Also re-read `README.md`'s `O` row and `docs/htui-keys.md` for the same claims.

## Files owned
`crates/htui-core/src/model/box_.rs`, `crates/htui-core/src/store/{mem,conformance}.rs`,
`crates/htui-store/src/pg/write.rs`, `crates/htui-store/.sqlx/*`, `crates/htui-store/tests/it/pg_criteria.rs`,
`crates/htui/src/ui/tabs/backlog/detail/runs/run_on.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs.rs`,
`crates/htui/src/ui/tabs/backlog/detail/snapshots/*`, `crates/htui/src/box_settings.rs` (only if a fixture builds
`BoxChoice`), `docs/htui-worker.md`, `README.md`, `docs/htui-keys.md`. Any other `BoxChoice { .. }` literal the
compiler finds (e.g. htui-agent spies) may be touched; say so.

## Check
`cargo test -p htui-core --all-features --lib -- model::box_ store::mem` &&
`cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'` &&
`cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^pg_criteria::/))'` &&
`cargo test -p htui --all-features --lib -- ui::tabs::backlog::detail::runs box_settings::` &&
`cargo insta test -p htui --all-features` (then `cargo insta pending-snapshots --manifest-path crates/htui/Cargo.toml`;
accept only moves this fix causes) && `cargo check --workspace --all-features --all-targets`; clippy both forms and
rustfmt on the crates touched.
