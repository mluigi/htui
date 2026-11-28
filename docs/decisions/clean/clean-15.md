# CLEAN-15 - Re-split the Rust files over 3K lines and add a file-size rule (done, 2026-11-28)

**Requirements:** none (a refactor, no behaviour change).
**Origin:** CLEAN-13 (`docs/decisions/clean/clean-13.md`) took seven files to at most 3K lines; two days later 57 Rust files were over 3K again
(39 `src`, 18 `tests`, 18 over 5K). Nothing stopped them growing.
**Artifacts:** PRD `.claude/prds/clean-15-rust-file-size.prd.md`, plan `.claude/plans/clean-15-rust-file-size.plan.md` (briefs T1-T34 beside it).

**What was done.** Run on the host checkout of `main` from `cc558ee58` as a PRD-routed item (criteria C3 and C4 fired, at the threshold), five milestones, one
commit per file, Sonnet implementers through `task-lane.js` in up to three lanes (worktrees merged with `--no-merge-ff` commits), `rust-reviewer` once per
milestone. Maintainer decisions at the PRD gate (2026-11-28, the recommended answers): the cap is 3000 lines for every Rust file, tests included (Q1); no
permanent exemptions (Q2); all 57 files, rule and gate first (Q3). One more during M2 (D9): `WriteStore`, below.

- **M1 - the rule and the ratchet** (`48370fafa`..`cdfd0fa75`). `.claude/rules/rust-file-size (rule file)` and its `.clinerules/` copy (registered in the validator's
  `rule-copy` pairs and the four docs-pattern copies of the hooks and installers), the `file-size` step of `gate.sh`/`gate.ps1` between `migrations` and
  `workflow-docs` (fails a file over 3000 that is not in `scripts/file-size-baseline.txt`, a baselined file that grew, and a stale entry), the htui-dev mod's step
  list, `scripts/snap-move.py` (moves insta snapshots with their tests by `git mv`, pairing by test name and equal body, refusing a changed one), and
  `production_half` in `extensibility.rs` returning nothing for a file whose first item is `#![cfg(test)]`. Review fix `cdfd0fa75`: `gate.ps1` had `"$cap: ..."`
  (a drive-qualified variable in PowerShell: a parse error), git-quoted non-ASCII paths were skipped, and the `.ps1` path maps were case-insensitive.
- **M2 - production files over 5K** (`c4a9f014b`..`e1b824fb6`): `graph.rs`, `isolate/real.rs`, `isolate/git.rs`, `fake.rs`, `runs.rs`, `run_worker.rs`,
  `requirements/mod.rs`, `runtime.rs`, `vector_sync.rs`, `pg/read.rs`, `store/traits.rs`. **D9:** `WriteStore` is one trait of about 3,700 lines and cannot be cut by
  area; the maintainer chose to move it whole to `store/traits/write_store.rs` and keep it as the one baseline entry (rule text names it), with CLEAN-16 to
  decompose it. The first full nextest found two sweeps the lanes had not satisfied: extracted test files need `#![cfg(test)]` as their first item (the
  `extensibility` sweeps and `token_scan` skip a file only through it), and one intra-doc `super::` link moved a level.
- **M3 - production files 3K to 5K** (`860755674`..`aa6225620`): 28 files, most by extracting the inline `mod tests`; `keys/views.rs` keeps its tests inline
  (its `source!` macro and `include_str!` paths are relative to the file), `writer.rs` moved its whole `impl WriteStore for Writer` to `writer/write_store.rs`.
- **M4 - test files over 5K** (`6e499d1c5`..`262400443`): `pg_criteria` (17.5K to 2.0K, 23 children), `migrations`, `cache`, `settings`, `hierarchy`, `recorder`,
  `gix_isolator`. The `pg_criteria` name scanner in `htui-core` was widened first to read `pg_criteria/**`. 23 snapshots renamed.
- **M5 - test files 3K to 5K** (`55d099c38`..`3ad5530fe`): the last 11. Review found four `target_settings` snapshots left in the old directory (three tests failed
  with services up, `3ad5530fe`).

Net: 594 files changed under `crates`, about 213K lines added and 211K removed, nearly all moves; 56 plus 23 snapshots renamed with +0 -0 lines.
`scripts/file-size-baseline.txt` fell from 57 entries to one.

**How it was proved.** `scripts/split-rs.py verify --base cc558ee58 --crate <pkg> <file>` per file (the multiset of rustfmt-canonical items and impl members per
module unchanged, each item's visibility scope unchanged, the test list one to one with cargo's); for `tests/it` files `--no-cargo` plus a before/after
`cargo nextest list` comparison of test names with the module segments stripped (the M4 and M5 reviewers redid it independently from `git archive` copies).
Exceptions: `isolate/git.rs` (one hand-fixed doc link, `pin_view`, no longer reproduces under `verify`) and `keys/views.rs` (verified against `HEAD` of its task
because M2 had added `VIEWS` lines to it). The `keys/views.rs` baseline entry was raised by those lines, which the plan allows (D12e).

**Lessons the next split should start from** (also plan D12): every extracted test file carries `#![cfg(test)]` first; run `cargo fmt -p <crate>` and re-run `verify`
after a cut; `RUSTDOCFLAGS='-D warnings' cargo doc` catches moved `super::` doc links; insta stops at the first failing snapshot of a test, so
`snap-move.py` may need a second run; and **Postgres and Qdrant suites skip silently when `HTUI_TEST_DATABASE_URL` and `HTUI_TEST_QDRANT_URL` are unset**, so a
green nextest line proves nothing for them: the milestone checks from M4 on used the test Postgres (5440) and Qdrant (6336) of `compose.yaml`.

**Checks.** Per milestone on the merged tree: `gate.sh --only file-size`, `cargo fmt --check`, clippy with and without `--all-features` (`--all-targets`),
`cargo doc -D warnings`, nextest on the touched crates. At the end, with services: the whole workspace nextest (12,632 tests; the three
`target_settings` failures above, since fixed), the doctests, and `htui` + `htui-agent` + `htui-worker` again, 7,871 of 7,871. Known timing flakes seen under load and
green alone: `htui-orch` `conformance::tests::every_case_name_dispatches` and `fake_conformance::fake_orchestrator_passes_every_case`.

**Owed on the host.** The full gate (`bash scripts/gate.sh`) on the merged tree. The `.ps1` twins were edited by mirroring the `.sh` logic and never run
(`pwsh` is not installed here): `gate.ps1 -SelfTest`, `validate-workflow-docs.ps1` and its self-test, `install-workflow-hooks.ps1 -SelfTest`, `pre-commit.ps1`. A
re-sync of the generated `.agents/rules/` so it carries the `rust-file-size` rule. Commit `11c0b97f7` has a stray quote at the start of its subject (amend was
forbidden in the run).

**Left over.** CLEAN-16: decompose `WriteStore`. Deferred low review findings: the line count of the gate is `awk` `NR` (counts an unterminated last line) while the
rule says `wc -l`; the baseline only tightens when someone deletes or lowers an entry; `snap-move.py` has a bare traceback when `cargo` is missing; two
`record`/`reads` test files keep `#![cfg(all(test, feature = "test-support"))]` because `verify` refuses a plain `#![cfg(test)]` on a module the base already had.