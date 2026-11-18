# MOD-166 M2 fix round R1b - engine and pane (rust-reviewer findings, 2026-11-18)

Read this brief once; it is your complete specification. Range under review: `git diff 87a69451..HEAD`. R1a has just landed
`NewRunMemory.supersedes: Option<(MemoryEntryId, i32)>` and the refusal `MEMORY_SUPERSEDE_MOVED` (see its commits on this branch).
For a rule's context you may read the plan `.claude/plans/mod-166-m2-revalidation.plan.md` D3-D9 (only those).
**Confirm each finding against the code before acting.** If one is wrong, say so in `rejected_findings` and do not change it.

## Findings to fix (all in `crates/htui-orch/src/engine/revalidate.rs` unless noted)

**E1 (medium) - a re-confirm moves the pin to the head when the model saw no diff** (~273-291, ~429-434; amend ~472).
`views` holds a pin view for every pinned candidate, but the pack shows the diff only for `Pin`-reason entries; a `Reconfirm`
then passes `views[id].head`. Same when the pack cut the diff, or the isolator truncated it. Breaks D8 ("a model never writes
a fresh stamp it could not check").
Fix: move the pin (`pin_commit: Some(head)`) only when the entry's reason is `Pin`, the block showed the whole diff (not cut by
the pack: use the pack's cut information, `RevalidationPack::diffs_cut` or per-block data; add a per-block flag in
`htui-core/src/revalidate.rs` if needed) and `!view.truncated`, AND (E6) every pinned path still exists at the head
(`Isolator::paths_at(repo, head, paths)` returns all of them). Otherwise `pin_commit: None`. The amend uses the same rule: when it
may not move, the amended entry keeps the old pin (old commit, old paths that still exist at the old commit, i.e. the old pin as is).
Tests: a usage-suspect pinned entry re-confirmed keeps its pin commit; a pin-suspect entry with a truncated or pack-cut diff keeps
it; a pin-suspect entry with a full diff moves it; a pinned path deleted at the head keeps it.

**E2 (medium) - the amend's compare-and-set is a re-read** (~398-414, ~463, ~498). Pass
`supersedes: Some((entry.id, entry.version_read_at_row_start))` to `write_run_memory`; map `MEMORY_SUPERSEDE_MOVED` to the
"skipped" count (no decline, nothing written). Drop the now-redundant re-read if it no longer serves anything.
Test: an entry retired by a person between the row start and the amend's write is not re-created; an entry re-confirmed by another
run in that window is not superseded.

**E3 (medium, plan gap) - the oldest suspects can starve re-validation.** Unanswered entries are untouched (D7), so five
unanswerable oldest suspects fill every turn; and one entry over the 8,000-token cap alone empties the pack and fails the row on
every run. Decision (plan amendment A10): after a turn that settled, every offered entry the model left unanswered gets
`MemoryRevalidation::Decline { note: "not judged by the re-validation turn" }` (compare-and-set at its version; `Diverged` counts as
skipped), so D3's skip rule moves on to newer suspects; a person's revise clears the note, and a run entry still auto-retires.
An entry whose block alone does not fit the cap is not put in the pack: it gets `Decline { note: "too large to re-validate" }` and
the rest are tried; the row fails only when nothing fits and nothing was declined. Confirm the store accepts `Decline` on a run
(non-held) entry; if it refuses, report it instead of changing the store.
Tests: unanswered entries get the note and are not offered at the next run end; an oversized entry is declined and the others are
judged.

**E4 (low) - "left suspect N" counts entries that moved** (~102-108). Add a `skipped N` count (diverged or moved); "left suspect"
counts only entries no write touched or that were declined. Update the note text everywhere it is pinned:
`memory re-validation: confirmed N, amended N, retired N, left suspect N, skipped N, dropped N`.

**E5 (low) - a failed row's note loses writes that landed** (~314-317, ~199-211). On a failure part-way through the answers, the
item note carries the running tally: `memory re-validation failed: <reason> (after confirmed N, amended N, retired N, ...)`.

**E7 (low) - the skipped and done Runs-pane snapshots are byte-identical** (`crates/htui/src/ui/tabs/backlog/detail/runs.rs`,
`the_list_names_the_revalidate_row_after_capture`, ~4405-4440). The list does not draw `gate_note`. Do not change the pane: drop the
duplicate snapshot and say in the test that the list does not show a stage row's note (the detail does).

## Files you own
`crates/htui-orch/src/engine/revalidate.rs`, `crates/htui-orch/src/conformance.rs` (new cases, registration and the case-count pin),
`crates/htui-orch/tests/it/fake_conformance.rs` (count pin), `crates/htui-core/src/revalidate.rs` (only a per-block "diff shown in
full" flag if E1 needs it, with its unit test in `crates/htui-core/tests/it/revalidate.rs`), `crates/htui/src/ui/tabs/backlog/detail/runs.rs`
and its snapshot files.

## Check
`cargo test -p htui-orch --all-features --test it conformance::` ; `cargo test -p htui-orch --all-features --test it fake_conformance`;
`cargo test -p htui-core --all-features --test it revalidate::` (if touched); `cargo test -p htui --features testkit --lib -- runs::`;
clippy and rustfmt on touched crates. Mark the commit subjects `MOD-166 M2-R1b`.
