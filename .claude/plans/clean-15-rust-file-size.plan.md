# Plan: CLEAN-15 — Re-split the Rust files over 3K lines and add a file-size rule so they stay split

**Source PRD**: `.claude/prds/clean-15-rust-file-size.prd.md`
**Selected Milestone**: all five (M1 the rule and gate; M2–M5 the splits), in order, one commit per task, a milestone close after each
**Complexity**: Large by count (57 files, 34 tasks, about 300K lines move), every move mechanical (`scripts/split-rs.py` proves it)
**Status**: all five milestones landed on `main` (`48370fafa`..`3ad5530fe`, 2026-11-28); write-up `docs/decisions/clean/clean-15.md`

## Summary

M1 lands the rule and a ratcheting `file-size` gate step with a baseline of the 57 files (so nothing grows while the splits run), plus
`scripts/snap-move.py` and a one-line widening of the `extensibility.rs` sweeps, because 13 of the 57 files own insta snapshots and CLEAN-13 never had to move one (its F1). M2 to M5 cut the 57 files with
the CLEAN-13 splitter, production before tests and the biggest first. Each milestone ends on the merged tree with the baseline entries it cleared deleted
and the gate step green; after M5 the baseline is empty.

## Measurements (HEAD `cc558ee58`)

57 files over 3000 lines (39 `src`, 18 `tests`; 18 over 5K): `git ls-files '*.rs' | xargs wc -l | awk '$1>3000'`.

| File | Lines | Task | M | Inline tests from | Cut | Snapshots |
|---|---|---|---|---|---|---|
| `crates/htui-orch/src/graph.rs` | 10098 | T5 | M2 | 2931 | tests by topic |  |
| `crates/htui-orch/src/isolate/real.rs` | 7951 | T6 | M2 | 3102 | production by area + tests by topic |  |
| `crates/htui-orch/src/isolate/git.rs` | 6646 | T7 | M2 | 4013 | production by area |  |
| `crates/htui-orch/src/fake.rs` | 7304 | T8 | M2 | 4998 | production by area |  |
| `crates/htui/src/ui/tabs/backlog/detail/runs.rs` | 11345 | T9 | M2 | 3234 | production by area + tests by topic | yes |
| `crates/htui/src/run_worker.rs` | 6361 | T10 | M2 | 161 | tests by topic |  |
| `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs` | 5954 | T11 | M2 | 2669 | tests by topic |  |
| `crates/htui-core/src/store/traits.rs` | 7767 | T12 | M2 | 7079 | production by area |  |
| `crates/htui-worker/src/runtime.rs` | 8401 | T13 | M2 | 5146 | production by area + tests by topic |  |
| `crates/htui-store/src/vector_sync.rs` | 5606 | T14 | M2 | 1602 | tests by topic |  |
| `crates/htui-store/src/pg/read.rs` | 5404 | T15 | M2 | 5268 | production by area |  |
| `crates/htui/src/concepts_worker.rs` | 4758 | T16 | M3 | 1981 | extract tests |  |
| `crates/htui/src/concepts.rs` | 4681 | T16 | M3 | 1936 | extract tests |  |
| `crates/htui/src/requirements.rs` | 4491 | T16 | M3 | 1616 | extract tests |  |
| `crates/htui/src/skills.rs` | 3038 | T16 | M3 | 1174 | extract tests |  |
| `crates/htui/src/keys/catalogue.rs` | 4676 | T16 | M3 | 3226 | production by area |  |
| `crates/htui/src/keys/views.rs` | 3715 | T16 | M3 | 1880 | extract tests |  |
| `crates/htui/src/app/state.rs` | 4354 | T17 | M3 | 1942 | extract tests | yes |
| `crates/htui/src/app/update.rs` | 3375 | T17 | M3 | 895 | extract tests |  |
| `crates/htui/src/ui/tabs/skills/library.rs` | 4386 | T17 | M3 | 2198 | extract tests |  |
| `crates/htui/src/ui/tabs/skills/templates.rs` | 3071 | T17 | M3 | 1619 | extract tests |  |
| `crates/htui/src/ui/tabs/chat/mod.rs` | 3153 | T17 | M3 | 1343 | extract tests |  |
| `crates/htui/src/ui/tabs/workspaces/mod.rs` | 3304 | T17 | M3 | 2899 | extract tests |  |
| `crates/htui/src/ui/tabs/workspaces/requirements/new.rs` | 3758 | T18 | M3 | 2269 | extract tests |  |
| `crates/htui/src/ui/tabs/backlog/item_form.rs` | 3490 | T18 | M3 | 1305 | extract tests |  |
| `crates/htui/src/ui/graph_editor/mod.rs` | 3293 | T18 | M3 | 1649 | extract tests | yes |
| `crates/htui/src/ui/graph_editor/node_form.rs` | 3078 | T18 | M3 | 1418 | extract tests | yes |
| `crates/htui/src/ui/tabs/settings/hierarchy.rs` | 3084 | T18 | M3 | 2819 | extract tests |  |
| `crates/htui-core/src/model/run.rs` | 4562 | T19 | M3 | 2477 | extract tests |  |
| `crates/htui-core/src/fixtures.rs` | 3328 | T19 | M3 | 2515 | extract tests |  |
| `crates/htui-core/src/reads.rs` | 3173 | T19 | M3 | 1410 | extract tests |  |
| `crates/htui-core/src/store/draft/coordinator_conformance.rs` | 3311 | T19 | M3 | (own module) | cut the module by area |  |
| `crates/htui-agent/src/conformance.rs` | 4451 | T20 | M3 | 4363 | production by area |  |
| `crates/htui-agent/src/record.rs` | 3471 | T20 | M3 | 2649 | extract tests |  |
| `crates/htui-worker/src/views.rs` | 4787 | T21 | M3 | 1605 | tests by topic |  |
| `crates/htui-orch/src/gate.rs` | 3923 | T22 | M3 | 1565 | extract tests |  |
| `crates/htui-orch/src/command.rs` | 3372 | T22 | M3 | 1664 | extract tests |  |
| `crates/htui-store/src/vector.rs` | 4311 | T23 | M3 | 2388 | extract tests |  |
| `crates/htui-store/src/writer.rs` | 3353 | T23 | M3 | 3263 | production by area |  |
| `crates/htui-store/tests/it/pg_criteria.rs` | 17461 | T24 | M4 | (own module) | cut the module by area |  |
| `crates/htui-store/tests/it/migrations.rs` | 16106 | T25 | M4 | (own module) | cut the module by area |  |
| `crates/htui-store/tests/it/cache.rs` | 5721 | T26 | M4 | (own module) | cut the module by area |  |
| `crates/htui/tests/it/settings.rs` | 7108 | T27 | M4 | (own module) | cut the module by area | yes |
| `crates/htui/tests/it/hierarchy.rs` | 5632 | T28 | M4 | (own module) | cut the module by area | yes |
| `crates/htui-agent/tests/it/recorder.rs` | 6657 | T29 | M4 | (own module) | cut the module by area |  |
| `crates/htui-orch/tests/it/gix_isolator.rs` | 6318 | T30 | M4 | (own module) | cut the module by area |  |
| `crates/htui/tests/it/box_settings.rs` | 4836 | T31 | M5 | (own module) | cut the module by area | yes |
| `crates/htui/tests/it/backlog.rs` | 4541 | T31 | M5 | (own module) | cut the module by area | yes |
| `crates/htui/tests/it/kinds.rs` | 4109 | T31 | M5 | (own module) | cut the module by area | yes |
| `crates/htui/tests/it/prompt_settings.rs` | 4134 | T32 | M5 | (own module) | cut the module by area | yes |
| `crates/htui/tests/it/target_settings.rs` | 3891 | T32 | M5 | (own module) | cut the module by area | yes |
| `crates/htui/tests/it/secrets_settings.rs` | 3768 | T32 | M5 | (own module) | cut the module by area | yes |
| `crates/htui/tests/it/skills.rs` | 3744 | T32 | M5 | (own module) | cut the module by area | yes |
| `crates/htui-agent/tests/it/install.rs` | 4207 | T33 | M5 | (own module) | cut the module by area |  |
| `crates/htui-agent/tests/it/relay.rs` | 3798 | T33 | M5 | (own module) | cut the module by area |  |
| `crates/htui-agent/tests/it/cli_driver.rs` | 3270 | T33 | M5 | (own module) | cut the module by area |  |
| `crates/htui-worker/tests/it/auto_queue.rs` | 3023 | T34 | M5 | (own module) | cut the module by area |  |

## Facts the cuts have to respect (to be checked, see "Verified claims")

- **F1 — Snapshots.** 13 files call insta (`snapshot!`): runs.rs, settings.rs, hierarchy.rs, box_settings.rs, backlog.rs, app/state.rs, prompt_settings.rs, kinds.rs,
  target_settings.rs, secrets_settings.rs, skills.rs, graph_editor/mod.rs, node_form.rs. All are in `crates/htui`; snapshot dirs are `src/**/snapshots` and `tests/it/snapshots` (324 files). Moving a test to a child
  module changes its snapshot file name; into a child directory, its directory.
- **F2 — Paths relative to a file** (`include_str!` in `pg/read.rs`, `keys/views.rs`, `prompt_settings.rs`): D5.
- **F3 — Source scanners** (D7): `extensibility.rs`, `no_hardcoded_keys`, `kit_chrome`, `prompt_digest.rs`, the `store/conformance.rs` name scanner.
- **F4 — Directories that already exist** next to a file to split: `detail/runs/`, `runtime/`, `reads/`, `record/`: new children join them.
- **F5 — The gate's step list is pinned in five places**: `gate.sh` `STEPS`, `gate.ps1` `$Steps` and `ValidateSet`, `commands.ts` `GATE_STEPS`, `commands.test.ts` (two places), `docs/htui-dev.md`; the gate self-test compares `GATE_STEPS` with `STEPS`.
- **F6 — A new rule file is registered in nine places**: the validator's pair list (two twins), the docs pattern in four scripts, the installers' probe lists (two).
- **F7 — Working tree**: clean at `cc558ee58`; `git branch` shows no local branch but `main` and `fix/hr-gortex-legacy-instructions` (not touching these files). Another checkout editing a listed file conflicts on every moved hunk (the CLEAN-13 warning).
- **F8 — `verify --base cc558ee58`** is valid for every file because no task changes another task's file.

## Shared decisions

- **D1 — The cap is 3000 lines, counted as `wc -l` of the committed file** (PRD Q1, Q4). Aim for a parent at most 2,500 lines
  and children at most 2,500, so a later edit does not put a file back over the cap at once. A file ends at ≤ 3000 or the task stops (D9).
- **D2 — Layout.** `foo.rs` keeps its path and gains `foo/<area>.rs` children (the repo's `engine.rs` + `engine/` shape; `mem.rs` + `mem/`);
  a `mod.rs` file gains siblings in its own directory; an `it` test module `settings.rs` gains `settings/<area>.rs`. An inline
  `mod tests` becomes `foo/tests.rs` when it and the production half both fit D1, else `foo/tests/mod.rs` plus one child per topic
  (the `b9ab3028` and CLEAN-13 M1 shape). Areas are the file's own seams (what `outline` shows: groups of types and their impls, test topics);
  never "part 1 / part 2". An area name is a noun the next reader would search for.
- **D3 — Only `scripts/split-rs.py` cuts.** Nobody retypes code. Order per file: `outline`, `extract` the inline `mod tests`, `split`
  (`--vis` for production items, `--impl` for members of one big `impl`, `delegate` for trait impls) by area, then
  `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate <pkg> <file>` (`--no-cargo` for a file under `tests/it`: `verify` lists tests with `cargo test --lib` only, so the static list is the proof there, plus the nextest-list comparison in the task). `--base cc558ee58` is mandatory on `main` (the default merge-base would be HEAD). It must pass before the commit, and its last line goes in the
  commit body. A cut `verify` refuses is fixed by cutting differently, never by editing the moved text. `cc558ee58` holds every
  file at its pre-split length (this item changes none of them before its own task).
- **D4 — Reach and paths do not change.** A moved item keeps its visibility scope (`split --vis`); the parent re-exports with a glob at least as
  wide, so `crate::a::b::Item` paths outside the file still resolve and no caller edit is needed. Every new test file under `crates/htui/src` carries `#![cfg(test)]` (`extract --inner-cfg`; CLEAN-13 D4): `token_scan` reads every file under `crates/htui/src` standalone and skips a file only through that inner attribute, not through the `#[cfg(test)] mod tests;` declaration. The same attribute exempts a file from the `extensibility.rs` vendor/billing/auth sweeps once T4 has landed. New children avoid the stems `bundle`, `readiness`, `bundle_ready` and a `bundle/` directory (the bundle sweep matches them by name). A task that has to edit a caller outside its
  files stops and reports.
- **D5 — An item that names a path relative to its own file stays in that file:** `include_str!`, `include_bytes!`, `file!()`, `#[path]`.
  Known: `htui-store/src/pg/read.rs` (`include_str!("write.rs")` in a test), `htui/src/keys/views.rs` (`include_str!("views.rs")` and the `source!` macro), `htui/tests/it/prompt_settings.rs` (`include_str!("../../src/ui/tabs/settings/prompt.rs")`), `htui-store/tests/it/migrations.rs:3738` (a `.sql` file), `htui/tests/it/hierarchy.rs:5121` (`include_str!("snapshots/it__hierarchy__demo_80.snap")`: that test and the owner of `demo_80` stay together). `git grep -n 'include_str!\|include_bytes!\|#\[path'` the task's files first.
  `env!("CARGO_MANIFEST_DIR")` paths are absolute and move freely.
- **D6 — Snapshots.** insta names a snapshot `<crate or it>__<module path>__<test>.snap` (an unnamed `assert_snapshot!(value)` takes the test function's name; a repeat in one test gets `-2`) and keeps it in a `snapshots/` directory beside the source file that holds the assertion (insta 1.48: `file!()` and `module_path!()` of the call site). A test moved into a child module therefore needs its `.snap` renamed, and a test moved into a file in another directory (an `extract` of `runs.rs` into `runs/tests.rs` already is one) needs it moved too, into a `snapshots/` that may not exist yet. A `with_settings!` block wraps its assertion and moves with the test. 13 of the 57 files own snapshots (marked
  below). After the cut, run `python3 -I scripts/snap-move.py --crate <pkg> <cargo test args after --target>` (T3): it renames by `git mv` and refuses
  any snapshot whose body would differ. No `.snap` body changes in this item. The task's tests then pass with `INSTA_UPDATE=no`.
- **D7 — Source scanners.** Tests that read source text and must keep seeing all of it: the vocabulary sweeps in `htui-agent/tests/extensibility.rs`
  (walks every `.rs` and `.json` under `crates/`; no file of the 57 is named; T4), `htui/tests/it/{no_hardcoded_keys,kit_chrome}.rs` (every file under `crates/htui/src`; D4), `htui-core/tests/it/prompt_digest.rs`
  (includes `prompt/` files, `model/skill.rs`, `model/ids.rs`, none of the 57; two content walks that name none), `htui-core`'s `store/conformance.rs` name scanner (it reads `htui-store/tests/it/pg_criteria.rs` as **one** file for 32 references: the `pg_criteria` task widens it first), and `htui/src/keys/views.rs`'s own tests (`VIEWS`, `ACT_SITES`, `DELEGATES` name ten of the 57: `settings/hierarchy.rs`, `graph_editor/mod.rs`, `skills/library.rs`, `skills/templates.rs`, `workspaces/requirements/{mod,new}.rs`, `backlog/item_form.rs`, `backlog/detail/runs.rs`, `chat/mod.rs`, `workspaces/mod.rs`; splitting one adds its production children to those lists in the same commit, so those tasks also own `keys/views.rs`). The check is that each still passes and none now reads a smaller thing.
- **D8 — No behaviour change.** Function bodies, signatures and test names do not change (`verify` compares the test list one to one). Stack headroom
  is untouched (nothing is inlined across a module boundary at `opt-level = 0`); a stack overflow seen in a check is compared against the base first.
- **D9 — An indivisible item over 2,500 lines** (one function, one trait body, one table) cannot be cut by area. The task stops at its last commit and
  reports the item, its size and the nearest seam; the maintainer decides (PRD Q2 allows no exemption).
  **Decision (maintainer, 2026-11-28, T12):** `WriteStore` in `htui-core/src/store/traits.rs` is one trait of about 3,700 lines. It moves whole to `store/traits/write_store.rs` and is the one baseline entry that stays after M5 (a comment line above it gives the reason). A follow-up item decomposes it into area subtraits. The rule `rust-file-size.md` gains a sentence naming this single exception.
- **D10 — Commits.** One per file: `refactor(<crate>): CLEAN-15 M<m> T<k> split <file> by area`. A task does **not** touch
  `scripts/file-size-baseline.txt`: the main thread deletes the cleared entries once per milestone, so lanes never share that file.
- **D11 — Checks.** Each split task: its `verify` runs, then the task's tests, clippy with and without `--all-features` and `cargo fmt --check` on its crate
  (`task-check.py --brief`). Never the workspace gate. Each lane ends with the main thread's targeted checks (SKILL step 4.5).

- **D12 — Lessons of M2 (standing, 2026-11-28).** (a) Every file an `extract` or `split` makes out of an inline `mod tests` carries `#![cfg(test)]` as its first item, in every crate (not only `htui/src`): the `extensibility.rs` sweeps (T4) and `token_scan` skip a file only through it. (b) `split-rs.py` does not rewrite `super::` paths inside doc comments: after the last cut run `RUSTDOCFLAGS='-D warnings' cargo doc -p <crate> --all-features --no-deps` and fix an intra-doc link by one `super::` (the one place `verify` then objects, `isolate/git/repo.rs` `pin_view`, is a recorded exception). (c) Run `cargo fmt -p <crate>` after the cut and re-run `verify`. (d) The checks of a task include the scanners of its crate: `cargo nextest run -p htui --all-features -E 'test(no_hardcoded_keys) or test(kit_chrome)'` for `htui`, and `-E 'binary(extensibility)'` for `htui-agent`. (e) A one-line edit to a scanner list that a split needs (`keys/views.rs` `VIEWS`) may raise that file's baseline entry by exactly those lines; the main thread does it at milestone close and says so.

## Tasks

### M1 — the rule and the ratchet gate

### Task T1: `rust-file-size` rule, its registration, the AGENTS.md pointer
- **Action**: Write `.claude/rules/rust-file-size.md` and a byte-identical `.clinerules/rust-file-size.md`. Frontmatter
  `paths:` `"crates/**/*.rs"`, `".claude/rules/rust-file-size.md"`, `".clinerules/rust-file-size.md"` (the `concept-docs.md` shape). Body: the cap (3000,
  `wc -l`, every Rust file under `crates/`, tests included, no exemption); what to do when an edit would cross it (split by area first, with
  `scripts/split-rs.py`, in its own commit; never grow a baselined file; D2 layout, D4 reach, D5, D6 snapshots in two or three lines each, pointing at
  `scripts/split-rs.py`'s header and `scripts/snap-move.py`); that a file under 3000 is not a target; the gate step `file-size` and the baseline
  `scripts/file-size-baseline.txt` (shrink-only, one `<lines><TAB><path>` per line). Register the new pair so the validator's `rule-copy` check and the hooks see it:
  append the pair to `RULE_COPY_PAIRS` (validate-workflow-docs.sh) and `$RuleCopyPairs` (.ps1); widen the docs pattern from `(workflow|concept)-docs` to
  `(workflow-docs|concept-docs|rust-file-size)` in all four copies (`install-workflow-hooks.sh:57`, `.ps1:45`, `scripts/githooks/pre-commit:22`, `pre-commit.ps1:6`), and add the two
  paths to the installers' probe lists (`install-workflow-hooks.sh:422-423`, `.ps1:353-354`); read the installer's self-test case 11 and keep it true. `AGENTS.md`: add the rule to
  the Rules list (`.agents/rules/` holds generated copies made by an external sync: out of scope, mention it in the report), a bullet in "Verify, commit, push" for the `file-size` step, and fix "two byte-identical copies" wording only if now false.
- **Mirror**: `.claude/rules/concept-docs.md` frontmatter and tone; the existing pair entries.
- **Validate**: `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh` (also its `--self-test`, and the installer's), `pwsh` twins when `pwsh` is on PATH.
- **Files**: `.claude/rules/rust-file-size.md`, `.clinerules/rust-file-size.md`, `AGENTS.md`, `.claude/skills/handoff-run/scripts/validate-workflow-docs.sh`, `.claude/skills/handoff-run/scripts/validate-workflow-docs.ps1`, `.claude/skills/handoff-run/scripts/install-workflow-hooks.sh`, `.claude/skills/handoff-run/scripts/install-workflow-hooks.ps1`, `scripts/githooks/pre-commit`, `scripts/githooks/pre-commit.ps1`
- **Depends on**: none
- **Check** (not cargo): `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh`; `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh --self-test`; `bash .claude/skills/handoff-run/scripts/install-workflow-hooks.sh --self-test`; `cmp .claude/rules/rust-file-size.md .clinerules/rust-file-size.md`.

```context
.claude/rules/concept-docs.md
.claude/skills/handoff-run/scripts/validate-workflow-docs.sh :: L60-70, L460-480
scripts/githooks/pre-commit
```

### Task T2: the `file-size` gate step, both twins, and the htui-dev mod's step list
- **Action**: New step `file-size` between `migrations` and `workflow-docs` in `STEPS` (gate.sh) / `$Steps` and the `ValidateSet` (gate.ps1), with `step_file_size` / `Step-FileSize`,
  the usage and header comments, and self-test cases in both twins. Logic (identical in both):
  - Files: tracked or untracked-not-ignored `*.rs` under `crates/` (`git ls-files -co --exclude-standard`); a line count is `awk 'END{print NR}'` /
    `[IO.File]::ReadAllLines().Length` (the same number as `wc -l` for a newline-terminated file).
  - Baseline: `scripts/file-size-baseline.txt` (override `GATE_FILE_SIZE_BASELINE`; cap override `GATE_FILE_SIZE_CAP`, default 3000, used by the self-test): comment lines `#`, then
    `<lines><TAB><path>` sorted by path. T2 writes it from the 57 files at `cc558ee58`.
  - Fail (print each, then a count; exit 1): a file over the cap and not in the baseline ("split it by area: rule rust-file-size"); a file longer than its baseline entry ("grew:
    split before adding"); a baseline entry whose file is missing or at most the cap ("stale: delete the entry"); a malformed baseline line or a duplicate path. A file that shrank but is still over the cap passes and is
    listed as "can lower to N" without failing. Pass prints "file-size: N files over the cap, all baselined and not growing" (or "none over the cap").
  - Self-test (both twins): a temp git repo with files at 10 and 30 lines and cap 20: passes clean; an unbaselined over-cap file fails; a grown baselined file fails; a stale entry fails; a missing file fails; a
    malformed line fails; a shrunk-but-over file passes; an untracked over-cap file fails.
  - Keep the htui-dev mod in step: `GATE_STEPS` in `.claude/skills/htui-dev/hooks/commands.ts:8`, its tests (`tests/commands.test.ts:57,128`) and the step table of `docs/htui-dev.md:339`
    (the gate self-test compares `GATE_STEPS` with `STEPS`). `AGENTS.md` is T1's. Also the two usage/header comments that list the steps (`gate.sh:13`, `gate.ps1:9`).
- **Mirror**: `step_migrations` / `Step-Migrations` and their self-test cases (a mktemp dir per case), the temp-git-repo case of the slow-sweep tests.
- **Validate**: `bash scripts/gate.sh --self-test`; `bash scripts/gate.sh --only file-size`; `pwsh -NoProfile -File scripts/gate.ps1 -SelfTest` when `pwsh` is on PATH; the htui-dev suite as `docs/htui-dev.md:415-418` runs it (`CLAUDE_CONFIG_DIR=$(mktemp -d) claude plugin test .claude/skills/htui-dev`). `pwsh` is **not installed on this box**: the `.ps1` edits cannot be run here and are owed on Windows (say so in the report).
- **Files**: `scripts/gate.sh`, `scripts/gate.ps1`, `scripts/file-size-baseline.txt`, `.claude/skills/htui-dev/hooks/commands.ts`, `.claude/skills/htui-dev/tests/commands.test.ts`, `docs/htui-dev.md`
- **Depends on**: none
- **Check** (not cargo): `bash scripts/gate.sh --self-test`; `bash scripts/gate.sh --only file-size`.

```context
scripts/gate.sh :: L44-60, L217-251, L268-285
scripts/gate.ps1 :: L215-228, L230-266, L268-272, L289-303
.claude/skills/htui-dev/hooks/commands.ts :: L1-20
```

### Task T3: `scripts/snap-move.py` — move insta snapshots with their tests
- **Action**: A Python 3, stdlib-only tool (no twin: it is for item runs, as `split-rs.py`), with tests in `tests/hr/test_snap_move.py`. `snap-move.py --crate <pkg> [--dry-run] [--] <args to cargo test>`:
  runs `cargo test -p <pkg> --all-features <args>` with `INSTA_UPDATE=new` (a changed or missing snapshot writes `<name>.snap.new` beside where insta expects it and fails the test), collects the new
  `*.snap.new` files under the crate, and pairs each with the one tracked `.snap` in the same crate whose test-name part (the text after the last `__`) is equal **and whose body is byte-equal**
  (the part after the header's closing `---`; header fields `source`, `assertion_line`, `expression` are ignored). A new name may differ in directory too (a test moved into a child module's directory gets `<dir>/snapshots/`; create it) and may carry insta's `-N` repeat suffix, which the old name carries as well. Snapshot names can be variables, not literals (`backlog.rs`, `target_settings.rs`), so the tool pairs by file name and body, never by parsing source. Exactly one match per `.snap.new` or it refuses with the list and changes nothing
  (an unmatched `.snap.new` means a snapshot changed: a behaviour change, not a move; two matches means ambiguity: print both). It then `git mv`s the old file to the new name (header untouched), deletes the `.snap.new`, and finishes
  by re-running the same tests with `INSTA_UPDATE=no` and exiting with their result. It refuses when the tree has other `.snap.new` files at the start. Unit tests build a fake crate layout in a temp dir with a
  stand-in `cargo` on PATH that writes `.snap.new` files; cases: a clean move into a child module, into a child directory, two same-named tests in different modules told apart by body, a changed body refused, an
  unmatched file refused, a stale `.snap.new` at the start refused, `--dry-run` writes nothing.
- **Mirror**: `scripts/split-rs.py` (docstring, `SplitError`, exit codes 0/1/2, writes whole then renames), `tests/hr/test_split_rs.py`.
- **Validate**: the unit tests; a dry run against a real crate (`--crate htui --dry-run -- --lib state_cmd`) must report no moves at the base.
- **Files**: `scripts/snap-move.py`, `tests/hr/test_snap_move.py`
- **Depends on**: none
- **Check** (not cargo): `python3 -I -B -m unittest discover -s tests/hr -p 'test_snap_move.py'`.

```context
scripts/split-rs.py :: L1-60
```

### Task T4: the `extensibility.rs` sweeps skip `#![cfg(test)]` files
- **Action**: In `crates/htui-agent/tests/extensibility.rs`, make `production_half` (~583; used by the vendor, billing and auth sweeps) return the empty string for a file whose first non-comment, non-blank line is the inner attribute `#![cfg(test)]`, as `token_scan` already does (`crates/htui/tests/it/token_scan/mod.rs:91-98`). Today it cuts a file only at `"\n#[cfg(test)]\nmod tests {"`, so once a test module is extracted into its own file (every M2–M5 cut), the sweep reads all of it: the comment `ANTHROPIC_API_KEY` inside `mod role_gate` of `htui-worker/src/runtime.rs` (~7707) would then fail `the_spawn_path_names_no_billing_variable`. The zeta sweep stays whole-text. Add a test with a temp file for each case (cut at the old marker; whole file for a `#![cfg(test)]` file; unchanged for a normal file). Meaning is preserved: those sweeps already exempt the test half.
- **Mirror**: `token_scan/mod.rs:91-98`.
- **Validate**: `cargo test -p htui-agent --all-features --test extensibility`.
- **Files**: `crates/htui-agent/tests/extensibility.rs`
- **Depends on**: none
- **Check**: `cargo test -p htui-agent --all-features --test extensibility`; `cargo clippy -p htui-agent --all-features --tests -- -D warnings`.

```context
crates/htui-agent/tests/extensibility.rs :: production_half
crates/htui/tests/it/token_scan/mod.rs :: L85-100
```

### M2 — production files over 5K (11 files)

The 11 largest production files, 5.4K to 11.3K lines. Three lanes by crate; each task is one file, its own commit. Lanes (SKILL step 4 "Parallel lanes"; `lanes.py` prints one lane per file-disjoint task, the main thread bundles them by crate into at most three): A `htui-orch`: T5, T6, T7, T8 · B `htui`: T9, T10, T11 · C `htui-core`, `htui-worker`, `htui-store`: T12, T13, T14, T15. Tasks of one crate share its build, never a file.

### Task T5: split htui-orch graph.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-orch/src/graph.rs`; 10098 lines; inline `mod tests` from line 2931 (7168 lines); 128 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-orch/src/graph.rs`, `crates/htui-orch/src/graph/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-orch --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-orch crates/htui-orch/src/graph.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T6: split htui-orch isolate/real.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-orch/src/isolate/real.rs`; 7951 lines; inline `mod tests` from line 3102 (4850 lines); 94 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-orch/src/isolate/real.rs`, `crates/htui-orch/src/isolate/real/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-orch --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-orch crates/htui-orch/src/isolate/real.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T7: split htui-orch isolate/git.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-orch/src/isolate/git.rs`; 6646 lines; inline `mod tests` from line 4013 (2634 lines); 76 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-orch/src/isolate/git.rs`, `crates/htui-orch/src/isolate/git/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-orch --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-orch crates/htui-orch/src/isolate/git.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T8: split htui-orch fake.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-orch/src/fake.rs`; 7304 lines; inline `mod tests` from line 4998 (2307 lines); 41 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-orch/src/fake.rs`, `crates/htui-orch/src/fake/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-orch --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-orch crates/htui-orch/src/fake.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T9: split htui Runs-tab runs.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, move the snapshots of the tests that moved with `snap-move.py` (D6), run the task check, commit (D10). Splitting a file that `keys/views.rs` lists in `VIEWS`/`ACT_SITES`/`DELEGATES` (D7) means adding its new children there in the same commit.
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`; 11345 lines; inline `mod tests` from line 3234 (8112 lines); 214 test attrs; **owns insta snapshots**. A `runs/` directory already holds `checklist.rs`, `execution_graph.rs`, `run_on.rs`: new children join it. Owns insta snapshots (D6).
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs/**`, `crates/htui/src/keys/views.rs`, `crates/htui/src/keys/views/**`
- **Depends on**: T3
- **Check**: `cargo nextest run -p htui --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui crates/htui/src/ui/tabs/backlog/detail/runs.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T10: split htui run_worker.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui/src/run_worker.rs`; 6361 lines; inline `mod tests` from line 161 (6201 lines); 101 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/src/run_worker.rs`, `crates/htui/src/run_worker/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui crates/htui/src/run_worker.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T11: split htui workspaces/requirements/mod.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). Splitting a file that `keys/views.rs` lists in `VIEWS`/`ACT_SITES`/`DELEGATES` (D7) means adding its new children there in the same commit.
  - `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs`; 5954 lines; inline `mod tests` from line 2669 (3286 lines); 79 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs`, `crates/htui/src/ui/tabs/workspaces/requirements/**`, `crates/htui/src/keys/views.rs`, `crates/htui/src/keys/views/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui crates/htui/src/ui/tabs/workspaces/requirements/mod.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T12: split htui-core store/traits.rs
- **Action**: **Amended 2026-11-28 (D9 stop, maintainer decision).** `WriteStore` (L485-4193, one trait of about 3,700 lines of method declarations) cannot be cut by area, and splitting it into subtraits is a public API change owned by a follow-up item. So: move *everything else* out of `traits.rs` by area (`ReadStore`, the refusal/check functions, the `TransitionLaw` impls, the inline tests) and move `WriteStore` **unchanged, as a whole item**, to `crates/htui-core/src/store/traits/write_store.rs` (about 3.7K lines, the one permanent over-cap file of this item; `pub use` keeps `crate::store::WriteStore`). `traits.rs` itself ends ≤ 3000. Prove with `verify` as usual. Do not edit the baseline (the main thread keeps the `write_store.rs` entry with a reason comment). Per D9 report the exact size of `write_store.rs`.
  - `crates/htui-core/src/store/traits.rs`; 7767 lines; inline `mod tests` from line 7079 (689 lines); 16 test attrs. Trait definitions are single items: a trait cannot be split across files. If one trait body is over 2,500 lines, D9 applies. Public paths stay through `pub use` (D4).
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-core/src/store/traits.rs`, `crates/htui-core/src/store/traits/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-core --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-core crates/htui-core/src/store/traits.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T13: split htui-worker runtime.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-worker/src/runtime.rs`; 8401 lines; inline `mod tests` from line 5146 (3256 lines); 46 test attrs. A `runtime/` directory already holds `coordinator.rs`: new children join it. `mod role_gate` carries a comment spelling `ANTHROPIC_API_KEY` (~7707): the `extensibility.rs` billing sweep reads it in full once it sits in a child file, which T4 prevents (D7), so the comment is not edited.
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-worker/src/runtime.rs`, `crates/htui-worker/src/runtime/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-worker --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-worker crates/htui-worker/src/runtime.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T14: split htui-store vector_sync.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-store/src/vector_sync.rs`; 5606 lines; inline `mod tests` from line 1602 (4005 lines); 82 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-store/src/vector_sync.rs`, `crates/htui-store/src/vector_sync/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-store --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-store crates/htui-store/src/vector_sync.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T15: split htui-store pg/read.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-store/src/pg/read.rs`; 5404 lines; inline `mod tests` from line 5268 (137 lines); 4 test attrs. Its test at the end `include_str!("write.rs")` names a path relative to its file: it stays in `read.rs` (D5). Production is 5.2K of the 5.4K lines.
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-store/src/pg/read.rs`, `crates/htui-store/src/pg/read/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-store --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-store crates/htui-store/src/pg/read.rs`.

```context
scripts/split-rs.py :: L1-60
```

**Milestone 2 close (main thread, not a task):** delete the cleared entries from `scripts/file-size-baseline.txt` (`bash scripts/gate.sh --only file-size` names them as stale), `bash scripts/gate.sh --only file-size` green, `cargo fmt --check`, `cargo clippy` with and without `--all-features` and `cargo doc --no-deps` on the touched crates, `cargo nextest run -p <crate> --all-features` on each touched crate, `htui-agent`'s `extensibility` test, `rust-reviewer` over the milestone's range (it reads the `verify` outputs in the commit bodies and `git diff -M --color-moved=dimmed-zebra`, and concentrates on the non-moved residue: `mod` lines, `use` lines, re-exports), one fix round, P1 phase note in HANDOFF.

### M3 — production files from 3K to 5K (28 files)

The 28 production files between 3K and 5K. Most are an inline `mod tests` of 1K to 3K lines plus a production half that fits: the cut is largely `extract` plus one or two `split`s. Lanes (SKILL step 4 "Parallel lanes"; `lanes.py` prints one lane per file-disjoint task, the main thread bundles them by crate into at most three): A `htui`: T16, T17, T18 · B `htui-core`, `htui-agent`, `htui-worker`: T19, T20, T21 · C `htui-orch`, `htui-store`: T22, T23. Tasks of one crate share its build, never a file.

### Task T16: split htui non-UI: concepts_worker, concepts, requirements, skills, keys/catalogue, keys/views
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui/src/concepts_worker.rs`; 4758 lines; inline `mod tests` from line 1981 (2778 lines); 65 test attrs
  - `crates/htui/src/concepts.rs`; 4681 lines; inline `mod tests` from line 1936 (2746 lines); 67 test attrs
  - `crates/htui/src/requirements.rs`; 4491 lines; inline `mod tests` from line 1616 (2876 lines); 55 test attrs
  - `crates/htui/src/skills.rs`; 3038 lines; inline `mod tests` from line 1174 (1865 lines); 38 test attrs
  - `crates/htui/src/keys/catalogue.rs`; 4676 lines; inline `mod tests` from line 3226 (1451 lines); 32 test attrs
  - `crates/htui/src/keys/views.rs`; 3715 lines; inline `mod tests` from line 1880 (1836 lines); 20 test attrs. The `source!` macro (~1909, `include_str!(concat!("../", $path))`) and the tests that call it read source relative to this file: the macro and those tests stay in `views.rs` (D5); the other tests may move. Its `VIEWS`/`ACT_SITES`/`DELEGATES` lists name ten of the 57 files (D7): when a later task splits one of them it adds the new children there.
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/src/concepts_worker.rs`, `crates/htui/src/concepts.rs`, `crates/htui/src/requirements.rs`, `crates/htui/src/skills.rs`, `crates/htui/src/keys/catalogue.rs`, `crates/htui/src/keys/views.rs`, `crates/htui/src/concepts_worker/**`, `crates/htui/src/concepts/**`, `crates/htui/src/requirements/**`, `crates/htui/src/skills/**`, `crates/htui/src/keys/catalogue/**`, `crates/htui/src/keys/views/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui crates/htui/src/concepts_worker.rs crates/htui/src/concepts.rs crates/htui/src/requirements.rs crates/htui/src/skills.rs crates/htui/src/keys/catalogue.rs crates/htui/src/keys/views.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T17: split htui app and tabs: app/state, app/update, skills/library, skills/templates, chat/mod, workspaces/mod
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, move the snapshots of the tests that moved with `snap-move.py` (D6), run the task check, commit (D10). Splitting a file that `keys/views.rs` lists in `VIEWS`/`ACT_SITES`/`DELEGATES` (D7) means adding its new children there in the same commit.
  - `crates/htui/src/app/state.rs`; 4354 lines; inline `mod tests` from line 1942 (2413 lines); 56 test attrs; **owns insta snapshots**
  - `crates/htui/src/app/update.rs`; 3375 lines; inline `mod tests` from line 895 (2481 lines); 70 test attrs
  - `crates/htui/src/ui/tabs/skills/library.rs`; 4386 lines; inline `mod tests` from line 2198 (2189 lines); 43 test attrs
  - `crates/htui/src/ui/tabs/skills/templates.rs`; 3071 lines; inline `mod tests` from line 1619 (1453 lines); 29 test attrs
  - `crates/htui/src/ui/tabs/chat/mod.rs`; 3153 lines; inline `mod tests` from line 1343 (1811 lines); 46 test attrs
  - `crates/htui/src/ui/tabs/workspaces/mod.rs`; 3304 lines; inline `mod tests` from line 2899 (406 lines); 9 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/src/app/state.rs`, `crates/htui/src/app/update.rs`, `crates/htui/src/ui/tabs/skills/library.rs`, `crates/htui/src/ui/tabs/skills/templates.rs`, `crates/htui/src/ui/tabs/chat/mod.rs`, `crates/htui/src/ui/tabs/workspaces/mod.rs`, `crates/htui/src/app/state/**`, `crates/htui/src/app/update/**`, `crates/htui/src/ui/tabs/skills/library/**`, `crates/htui/src/ui/tabs/skills/templates/**`, `crates/htui/src/ui/tabs/chat/**`, `crates/htui/src/ui/tabs/workspaces/**`, `crates/htui/src/keys/views.rs`, `crates/htui/src/keys/views/**`
- **Depends on**: T3, T16
- **Check**: `cargo nextest run -p htui --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui crates/htui/src/app/state.rs crates/htui/src/app/update.rs crates/htui/src/ui/tabs/skills/library.rs crates/htui/src/ui/tabs/skills/templates.rs crates/htui/src/ui/tabs/chat/mod.rs crates/htui/src/ui/tabs/workspaces/mod.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T18: split htui forms and editors: requirements/new, backlog/item_form, graph_editor/mod, graph_editor/node_form, settings/hierarchy
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, move the snapshots of the tests that moved with `snap-move.py` (D6), run the task check, commit (D10). Splitting a file that `keys/views.rs` lists in `VIEWS`/`ACT_SITES`/`DELEGATES` (D7) means adding its new children there in the same commit.
  - `crates/htui/src/ui/tabs/workspaces/requirements/new.rs`; 3758 lines; inline `mod tests` from line 2269 (1490 lines); 40 test attrs
  - `crates/htui/src/ui/tabs/backlog/item_form.rs`; 3490 lines; inline `mod tests` from line 1305 (2186 lines); 69 test attrs
  - `crates/htui/src/ui/graph_editor/mod.rs`; 3293 lines; inline `mod tests` from line 1649 (1645 lines); 42 test attrs; **owns insta snapshots**
  - `crates/htui/src/ui/graph_editor/node_form.rs`; 3078 lines; inline `mod tests` from line 1418 (1661 lines); 44 test attrs; **owns insta snapshots**
  - `crates/htui/src/ui/tabs/settings/hierarchy.rs`; 3084 lines; inline `mod tests` from line 2819 (266 lines); 9 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/src/ui/tabs/workspaces/requirements/new.rs`, `crates/htui/src/ui/tabs/backlog/item_form.rs`, `crates/htui/src/ui/graph_editor/mod.rs`, `crates/htui/src/ui/graph_editor/node_form.rs`, `crates/htui/src/ui/tabs/settings/hierarchy.rs`, `crates/htui/src/ui/tabs/workspaces/requirements/new/**`, `crates/htui/src/ui/tabs/backlog/item_form/**`, `crates/htui/src/ui/graph_editor/**`, `crates/htui/src/ui/graph_editor/node_form/**`, `crates/htui/src/ui/tabs/settings/hierarchy/**`, `crates/htui/src/keys/views.rs`, `crates/htui/src/keys/views/**`
- **Depends on**: T3, T16
- **Check**: `cargo nextest run -p htui --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui crates/htui/src/ui/tabs/workspaces/requirements/new.rs crates/htui/src/ui/tabs/backlog/item_form.rs crates/htui/src/ui/graph_editor/mod.rs crates/htui/src/ui/graph_editor/node_form.rs crates/htui/src/ui/tabs/settings/hierarchy.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T19: split htui-core: model/run, fixtures, reads, draft/coordinator_conformance
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-core/src/model/run.rs`; 4562 lines; inline `mod tests` from line 2477 (2086 lines); 58 test attrs
  - `crates/htui-core/src/fixtures.rs`; 3328 lines; inline `mod tests` from line 2515 (814 lines); 24 test attrs
  - `crates/htui-core/src/reads.rs`; 3173 lines; inline `mod tests` from line 1410 (1764 lines); 26 test attrs. A `reads/` directory already holds `coordinator/`, `coordinator.rs`, `document.rs`, `requirement.rs`, `requirement_propose.rs`, `transcript.rs`: new children join it.
  - `crates/htui-core/src/store/draft/coordinator_conformance.rs`; 3311 lines; 0 test attrs. A conformance file with no inline `mod tests`: its case list, dispatchers and `run_all*` stay whole in the parent (PRD Q2); the cases move by area.
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-core/src/model/run.rs`, `crates/htui-core/src/fixtures.rs`, `crates/htui-core/src/reads.rs`, `crates/htui-core/src/store/draft/coordinator_conformance.rs`, `crates/htui-core/src/model/run/**`, `crates/htui-core/src/fixtures/**`, `crates/htui-core/src/reads/**`, `crates/htui-core/src/store/draft/coordinator_conformance/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-core --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-core crates/htui-core/src/model/run.rs crates/htui-core/src/fixtures.rs crates/htui-core/src/reads.rs crates/htui-core/src/store/draft/coordinator_conformance.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T20: split htui-agent: conformance, record
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-agent/src/conformance.rs`; 4451 lines; inline `mod tests` from line 4363 (89 lines); 3 test attrs. A conformance file: its case list, dispatchers and `run_all*` stay whole in the parent (PRD Q2); the cases move by area. Mind D7 (`extensibility.rs` sweeps read every `src/**/*.rs`).
  - `crates/htui-agent/src/record.rs`; 3471 lines; inline `mod tests` from line 2649 (823 lines); 20 test attrs. A `record/` directory already holds `relay.rs`: new children join it.
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/src/record.rs`, `crates/htui-agent/src/conformance/**`, `crates/htui-agent/src/record/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-agent --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-agent crates/htui-agent/src/conformance.rs crates/htui-agent/src/record.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T21: split htui-worker views.rs
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-worker/src/views.rs`; 4787 lines; inline `mod tests` from line 1605 (3183 lines); 65 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-worker/src/views.rs`, `crates/htui-worker/src/views/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-worker --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-worker crates/htui-worker/src/views.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T22: split htui-orch: gate, command
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-orch/src/gate.rs`; 3923 lines; inline `mod tests` from line 1565 (2359 lines); 35 test attrs
  - `crates/htui-orch/src/command.rs`; 3372 lines; inline `mod tests` from line 1664 (1709 lines); 29 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-orch/src/gate.rs`, `crates/htui-orch/src/command.rs`, `crates/htui-orch/src/gate/**`, `crates/htui-orch/src/command/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-orch --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-orch crates/htui-orch/src/gate.rs crates/htui-orch/src/command.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T23: split htui-store: vector, writer
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10).
  - `crates/htui-store/src/vector.rs`; 4311 lines; inline `mod tests` from line 2388 (1924 lines); 59 test attrs
  - `crates/htui-store/src/writer.rs`; 3353 lines; inline `mod tests` from line 3263 (91 lines); 3 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); `crates/htui-orch/src/engine.rs` + `engine/`, `crates/htui-core/src/store/mem.rs` + `mem/`.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-store/src/vector.rs`, `crates/htui-store/src/writer.rs`, `crates/htui-store/src/vector/**`, `crates/htui-store/src/writer/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-store --all-features --lib`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --base cc558ee58 --crate htui-store crates/htui-store/src/vector.rs crates/htui-store/src/writer.rs`.

```context
scripts/split-rs.py :: L1-60
```

**Milestone 3 close (main thread, not a task):** delete the cleared entries from `scripts/file-size-baseline.txt` (`bash scripts/gate.sh --only file-size` names them as stale), `bash scripts/gate.sh --only file-size` green, `cargo fmt --check`, `cargo clippy` with and without `--all-features` and `cargo doc --no-deps` on the touched crates, `cargo nextest run -p <crate> --all-features` on each touched crate, `htui-agent`'s `extensibility` test, `rust-reviewer` over the milestone's range (it reads the `verify` outputs in the commit bodies and `git diff -M --color-moved=dimmed-zebra`, and concentrates on the non-moved residue: `mod` lines, `use` lines, re-exports), one fix round, P1 phase note in HANDOFF.

### M4 — test files over 5K (7 files)

The 7 test files over 5K. `pg_criteria.rs` (17.5K) and `migrations.rs` (16.1K) are `it` modules without inline `mod tests`; they split into `<name>/<area>.rs`. `settings.rs` and `hierarchy.rs` own snapshots. Lanes (SKILL step 4 "Parallel lanes"; `lanes.py` prints one lane per file-disjoint task, the main thread bundles them by crate into at most three): A `htui-store`: T24, T25, T26 · B `htui`: T27, T28 · C `htui-agent`, `htui-orch`: T29, T30. Tasks of one crate share its build, never a file.

### Task T24: split htui-store tests pg_criteria
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui-store --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui-store/tests/it/pg_criteria.rs`; 17461 lines; integration-test module of the `it` target; 186 test attrs. The name scanner `every_cross_referenced_test_name_exists` in `htui-core` (`store/conformance.rs` ~1559) reads this file as ONE file for 32 `pg_criteria.rs::<fn>` references: the first commit of the task widens it to `pg_criteria.rs` plus `pg_criteria/**` (as CLEAN-13 did for `mem`), before any cut (D7).
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-store/tests/it/pg_criteria.rs`, `crates/htui-store/tests/it/pg_criteria/**`, `crates/htui-core/src/store/conformance.rs`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_criteria::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui-store crates/htui-store/tests/it/pg_criteria.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T25: split htui-store tests migrations
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui-store --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui-store/tests/it/migrations.rs`; 16106 lines; integration-test module of the `it` target; 127 test attrs. A test at ~3738 does `include_str!("../../migrations/0023_default_edges_repair.sql")`, relative to its file: it stays in `migrations.rs` (D5).
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/migrations/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^migrations::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui-store crates/htui-store/tests/it/migrations.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T26: split htui-store tests cache
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui-store --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui-store/tests/it/cache.rs`; 5721 lines; integration-test module of the `it` target; 55 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-store/tests/it/cache.rs`, `crates/htui-store/tests/it/cache/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^cache::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui-store crates/htui-store/tests/it/cache.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T27: split htui tests settings
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, move the snapshots of the tests that moved with `snap-move.py` (D6), run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui/tests/it/settings.rs`; 7108 lines; integration-test module of the `it` target; 158 test attrs; **owns insta snapshots**
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/tests/it/settings.rs`, `crates/htui/tests/it/settings/**`
- **Depends on**: T3
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^settings::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui crates/htui/tests/it/settings.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T28: split htui tests hierarchy
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, move the snapshots of the tests that moved with `snap-move.py` (D6), run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui/tests/it/hierarchy.rs`; 5632 lines; integration-test module of the `it` target; 147 test attrs; **owns insta snapshots**. A test at ~5121 does `include_str!("snapshots/it__hierarchy__demo_80.snap")`: it stays in `hierarchy.rs` together with the test that owns `demo_80`, so that snapshot does not move (D5, D6).
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/tests/it/hierarchy.rs`, `crates/htui/tests/it/hierarchy/**`
- **Depends on**: T3
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^hierarchy::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui crates/htui/tests/it/hierarchy.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T29: split htui-agent tests recorder
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui-agent --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui-agent/tests/it/recorder.rs`; 6657 lines; integration-test module of the `it` target; 75 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-agent/tests/it/recorder.rs`, `crates/htui-agent/tests/it/recorder/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui-agent crates/htui-agent/tests/it/recorder.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T30: split htui-orch tests gix_isolator
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui-orch --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui-orch/tests/it/gix_isolator.rs`; 6318 lines; integration-test module of the `it` target; 83 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-orch/tests/it/gix_isolator.rs`, `crates/htui-orch/tests/it/gix_isolator/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-orch --all-features -E 'binary(it) and test(/^gix_isolator::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui-orch crates/htui-orch/tests/it/gix_isolator.rs`.

```context
scripts/split-rs.py :: L1-60
```

**Milestone 4 close (main thread, not a task):** delete the cleared entries from `scripts/file-size-baseline.txt` (`bash scripts/gate.sh --only file-size` names them as stale), `bash scripts/gate.sh --only file-size` green, `cargo fmt --check`, `cargo clippy` with and without `--all-features` and `cargo doc --no-deps` on the touched crates, `cargo nextest run -p <crate> --all-features` on each touched crate, `htui-agent`'s `extensibility` test, `rust-reviewer` over the milestone's range (it reads the `verify` outputs in the commit bodies and `git diff -M --color-moved=dimmed-zebra`, and concentrates on the non-moved residue: `mod` lines, `use` lines, re-exports), one fix round, P1 phase note in HANDOFF.

### M5 — test files from 3K to 5K (11 files)

The last 11 test files. Seven own snapshots. After this milestone `scripts/file-size-baseline.txt` holds no entry. Lanes (SKILL step 4 "Parallel lanes"; `lanes.py` prints one lane per file-disjoint task, the main thread bundles them by crate into at most three): A `htui`: T31, T32 · B `htui-agent`, `htui-worker`: T33, T34. Tasks of one crate share its build, never a file.

### Task T31: split htui tests: box_settings, backlog, kinds
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, move the snapshots of the tests that moved with `snap-move.py` (D6), run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui/tests/it/box_settings.rs`; 4836 lines; integration-test module of the `it` target; 144 test attrs; **owns insta snapshots**
  - `crates/htui/tests/it/backlog.rs`; 4541 lines; integration-test module of the `it` target; 108 test attrs; **owns insta snapshots**
  - `crates/htui/tests/it/kinds.rs`; 4109 lines; integration-test module of the `it` target; 91 test attrs; **owns insta snapshots**
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/tests/it/box_settings.rs`, `crates/htui/tests/it/backlog.rs`, `crates/htui/tests/it/kinds.rs`, `crates/htui/tests/it/box_settings/**`, `crates/htui/tests/it/backlog/**`, `crates/htui/tests/it/kinds/**`
- **Depends on**: T3
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^box_settings::/) or test(/^backlog::/) or test(/^kinds::/))'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui crates/htui/tests/it/box_settings.rs crates/htui/tests/it/backlog.rs crates/htui/tests/it/kinds.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T32: split htui tests: prompt_settings, target_settings, secrets_settings, skills
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, move the snapshots of the tests that moved with `snap-move.py` (D6), run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui/tests/it/prompt_settings.rs`; 4134 lines; integration-test module of the `it` target; 89 test attrs; **owns insta snapshots**. A test at ~1298 does `include_str!("../../src/ui/tabs/settings/prompt.rs")`, relative to its file: it stays in `prompt_settings.rs` (D5).
  - `crates/htui/tests/it/target_settings.rs`; 3891 lines; integration-test module of the `it` target; 73 test attrs; **owns insta snapshots**
  - `crates/htui/tests/it/secrets_settings.rs`; 3768 lines; integration-test module of the `it` target; 125 test attrs; **owns insta snapshots**
  - `crates/htui/tests/it/skills.rs`; 3744 lines; integration-test module of the `it` target; 87 test attrs; **owns insta snapshots**
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui/tests/it/prompt_settings.rs`, `crates/htui/tests/it/target_settings.rs`, `crates/htui/tests/it/secrets_settings.rs`, `crates/htui/tests/it/skills.rs`, `crates/htui/tests/it/prompt_settings/**`, `crates/htui/tests/it/target_settings/**`, `crates/htui/tests/it/secrets_settings/**`, `crates/htui/tests/it/skills/**`
- **Depends on**: T3
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^prompt_settings::/) or test(/^target_settings::/) or test(/^secrets_settings::/) or test(/^skills::/))'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui crates/htui/tests/it/prompt_settings.rs crates/htui/tests/it/target_settings.rs crates/htui/tests/it/secrets_settings.rs crates/htui/tests/it/skills.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T33: split htui-agent tests: install, relay, cli_driver
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui-agent --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui-agent/tests/it/install.rs`; 4207 lines; integration-test module of the `it` target; 73 test attrs
  - `crates/htui-agent/tests/it/relay.rs`; 3798 lines; integration-test module of the `it` target; 41 test attrs
  - `crates/htui-agent/tests/it/cli_driver.rs`; 3270 lines; integration-test module of the `it` target; 72 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-agent/tests/it/install.rs`, `crates/htui-agent/tests/it/relay.rs`, `crates/htui-agent/tests/it/cli_driver.rs`, `crates/htui-agent/tests/it/install/**`, `crates/htui-agent/tests/it/relay/**`, `crates/htui-agent/tests/it/cli_driver/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^install::/) or test(/^relay::/) or test(/^cli_driver::/))'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui-agent crates/htui-agent/tests/it/install.rs crates/htui-agent/tests/it/relay.rs crates/htui-agent/tests/it/cli_driver.rs`.

```context
scripts/split-rs.py :: L1-60
```

### Task T34: split htui-worker tests auto_queue
- **Action**: Cut each file below to ≤ 3000 lines by area (D1–D11). Per file: `outline` it, choose the areas, cut with `split-rs.py`, prove with `verify`, run the task check, commit (D10). For an `it` file `verify` cannot list tests with cargo (`--no-cargo`: the static list is its proof), so also compare before and after: `cargo nextest list -p htui-worker --all-features -E 'binary(it) and test(/^<module>::/)'` saved before the first cut and again after the last; the multisets of test function names must be equal.
  - `crates/htui-worker/tests/it/auto_queue.rs`; 3023 lines; integration-test module of the `it` target; 43 test attrs
- **Mirror**: CLEAN-13's cuts of the same kind (`docs/decisions/clean/clean-13.md`); the one prior test split `crates/htui/src/ui/tabs/backlog/tests/mod.rs` + a child per concern.
- **Validate**: `verify` per file (its last line in the commit body); the check below.
- **Files**: `crates/htui-worker/tests/it/auto_queue.rs`, `crates/htui-worker/tests/it/auto_queue/**`
- **Depends on**: none
- **Check**: `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^auto_queue::/)'`; (not cargo, run yourself) `python3 -I scripts/split-rs.py verify --no-cargo --base cc558ee58 --crate htui-worker crates/htui-worker/tests/it/auto_queue.rs`.

```context
scripts/split-rs.py :: L1-60
```

**Milestone 5 close (main thread, not a task):** delete the cleared entries from `scripts/file-size-baseline.txt` (`bash scripts/gate.sh --only file-size` names them as stale), `bash scripts/gate.sh --only file-size` green, `cargo fmt --check`, `cargo clippy` with and without `--all-features` and `cargo doc --no-deps` on the touched crates, `cargo nextest run -p <crate> --all-features` on each touched crate, `htui-agent`'s `extensibility` test, `rust-reviewer` over the milestone's range (it reads the `verify` outputs in the commit bodies and `git diff -M --color-moved=dimmed-zebra`, and concentrates on the non-moved residue: `mod` lines, `use` lines, re-exports), one fix round, P1 phase note in HANDOFF.

## Verified claims (fact-check, 2026-11-28, against `cc558ee58`)

| Claim | Verdict | Evidence |
|---|---|---|
| 57 files over 3000 lines: 39 `src`, 18 `tests`, 18 over 5K | TRUE | `git ls-files '*.rs' | xargs wc -l` at `cc558ee58` (own count) |
| 13 of the 57 call insta; none use inline `@"..."`, `set_snapshot_suffix`, `set_snapshot_path` or `prepend_module_to_snapshot` | TRUE (list exact) | fact-check agent; `with_settings!` filters in `box_settings.rs` (15) and `target_settings.rs` (2) |
| insta 1.48.0 names `<module path>__<test>.snap` in `snapshots/` beside `file!()`; `INSTA_UPDATE=new` writes `.snap.new`; only the body is compared | TRUE | `runtime.rs:get_snapshot_filename`, `snapshot.rs:342-361,581-587` in the insta source; tree examples `it__settings__agents_80.snap`, `it__target_settings__section__add_form.snap` |
| A moved test needs a new snapshot name, and a new directory when its file changes directory | TRUE (amended: `extract` alone changes the dir) | agent, claim 1 |
| Snapshot names are literals | FALSE → amended | `backlog.rs:395`, `target_settings.rs:1698` pass a variable; `graph_editor/mod.rs` has 7 unnamed; D6, T3 |
| Only 3 files hold file-relative `include_str!` | FALSE → amended | also `migrations.rs:3738`, `hierarchy.rs:5121`, and the `source!` macro of `keys/views.rs:1909`; no `include!`, `file!()`, `module_path!` or `#[path` in the 57; D5 |
| Source scanners still pass after a split | FALSE → amended | `extensibility.rs` `production_half` (T4), `pg_criteria.rs` single-file reader, `VIEWS`/`ACT_SITES`/`DELEGATES` in `keys/views.rs`, `token_scan` needs `#![cfg(test)]` per child; D4, D7 |
| `split` works on a module file with no inline tests; `mod.rs` children are siblings; `extract` gives `tests.rs` or `tests/mod.rs`; a `#![cfg(test)]` child passes `verify` | TRUE | `split-rs.py` :917-924, :1373, :1408, :2869, :2934 |
| `verify --crate` works for `tests/it` files | FALSE → amended | `cargo_test_names` lists with `--lib` only (:2755); `--no-cargo` plus a nextest-list comparison |
| `verify --base cc558ee58` is valid across the run | TRUE | `cmd_verify` reads `git show REV:rel` (:3252-3257); mandatory on `main` |
| Gate step list pinned in the places F5 names; the four docs patterns must change together (installer case 11) | TRUE, two sites added | also `gate.sh:13`, `gate.ps1:9`; `install-workflow-hooks.sh:416-433` |
| `pwsh` is available to test the `.ps1` twins | FALSE | not on PATH; `.ps1` edits are unverified here (T1, T2) |
| `cargo-nextest` 0.9.151 installed; `tests/hr` suites are run by hand | TRUE | `cargo nextest --version`; 211 `test_split_rs.py` tests OK in 4.5 s |
| Tasks within a milestone own disjoint file sets | TRUE | script intersection of the table above, per milestone (own check) |

## Validation

Per milestone close (above). After M5 on the host: the full gate (`bash scripts/gate.sh`), which an item run never runs.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| `snap-move.py` pairs a snapshot to the wrong test | Low | pairing needs equal test name and equal body; ambiguity refuses; `INSTA_UPDATE=no` rerun |
| A `verify` refusal on a layout the splitter does not support (a trait body, a macro-heavy file) | Medium | D9: stop, report, maintainer decides; no hand edits |
| `pub use` globs introduce name clashes between children | Medium | the compiler; `verify` checks reach; a clash is resolved by moving the item, not by renaming it |
| `htui` crate checks are slow (large crate, many lanes) | High | one lane per crate at a time, `CARGO_TARGET_DIR` shared (step 4 "Parallel lanes") |
| The baseline file is edited by two lanes | Low | tasks never touch it (D10) |
| An unrelated branch lands mid-run and edits a listed file | Medium | stop the milestone, rebase the edit onto the new layout by hand |

## Acceptance
- [ ] M1: rule (two copies), gate step (two twins), baseline of 57, `snap-move.py` — self-tests green
- [ ] M2–M5: every task's `verify` and checks green; each milestone's baseline entries deleted; reviewer findings applied
- [ ] `git ls-files '*.rs' | xargs wc -l | awk '$1>3000'` prints only `crates/htui-core/src/store/traits/write_store.rs` (D9 decision); `scripts/file-size-baseline.txt` has that one entry and a reason comment
- [ ] No `.snap` body changed (`git diff -M --stat -- '*.snap'` shows renames only)
