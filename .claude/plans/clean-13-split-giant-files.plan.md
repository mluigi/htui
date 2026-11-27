# Plan: CLEAN-13 — Split the giant, most-changed Rust files into logical modules

**Source**: `HANDOFF.md` CLEAN-13 (no PRD: a refactor, no requirement to cite)
**Selected Milestone**: all done (M1, M3, M2); item closed 2026-11-27 (`docs/decisions/clean/clean-13.md`)
**Complexity**: Large (≈52K lines moved in M1, ≈54K production lines move in M3), but every move is mechanical
**Status**: M1 landed (`a4ce0117`..`58d6f980`); M3 landed (`ece492067`..`278fa6048`, reviewed, fix round F3/F4 applied); M2 landed (`3566c0e2d`..`e94954f4e`: T12 `8dd6bed56`, `b8672e267`; T13 `78155f377`; merge `0a908d6b9`; review approved, four low doc findings applied). M1 was planned against `f63ebb04` on `hr/CLEAN-13` (HR_SANDBOX=1);
the M1 facts below were read through Gortex and `git show`/`git grep` on that commit, M3's on `bc0f9900f`, M2's on `1c5e1b150`.

## Maintainer decisions (2026-11-26, during M1)

- **Size cap: every file this item touches ends at ≤ 3K lines** (production files included: 13K after M1 was judged too
  big). M2 and M3 are planned to that cap, not merely "by area".
- **M3 runs before M2.** The next run plans the production `impl` split (engine.rs, mem.rs, then pg/write.rs,
  agent_worker.rs, store_worker.rs) first; the conformance suites follow.

## Summary

Three moves, one source file per commit, nothing retyped by an agent. M1 cuts the four big inline `#[cfg(test)] mod tests`
blocks (engine.rs, agent_worker.rs, mem.rs, store_worker.rs: 52.1K lines) into `<stem>/tests/mod.rs` plus one child file per
topic. M2 cuts the two conformance suites into one file per area, `CASES` and `run_case` staying where they are. M3 cuts the
giant production `impl` blocks by area. A small Python splitter (`scripts/split-rs.py`, T1) does every cut byte for byte
and carries the proof (`verify`): the multiset of rustfmt-canonical items before equals after, and the test list is the
same tests with at most one topic segment added to the path.

## Measurements (HEAD `f63ebb04`)

| File | Lines | Inline test modules (span, lines) | Move |
|---|---|---|---|
| `crates/htui-orch/src/engine.rs` | 36008 | `tests` 13726–35287 (**21562**; 345 tests: 207 top-level + 6 nested modules with 138 — relay 43, tool_host 21, mcp_launch 9, toolbox_launch 7, run_secrets 35, subgraph_walk 23); `walk_scopes` 939–1095 (157); `queued_cancel` 35292–35559 (268); `settle_walk_writes` 35564–36008 (445) | M1 (T2) |
| `crates/htui/src/agent_worker.rs` | 24316 | `pub(crate) mod tests` 8716–24316 (**15601**; 155 top-level tests + 8 nested modules with 80) | M1 (T3) |
| `crates/htui-core/src/store/mem.rs` | 26979 | `tests` 17707–26979 (**9273**; 125 tests, flat), cfg `all(test, feature = "test-support")` | M1 (T4) |
| `crates/htui/src/store_worker.rs` | 11641 | `tests` 5942–11641 (**5700**; 124 tests, flat) | M1 (T5) |
| `crates/htui-core/src/store/conformance.rs` | 59704 | `tests` 59465–59704 (240) | M2 |
| `crates/htui-orch/src/conformance.rs` | 26339 | `tests` 177, `fanout_paths` 1116, `recovery_paths` 233, `concurrency_paths` 89 | M2 |
| `crates/htui-store/src/pg/write.rs` | 17916 | none | M3 |

The item's "about 52K lines out of four files" is these four: 21562 + 15601 + 9273 + 5700 = **52136**. After M1:
engine.rs ≈ 13.6K (the three small sibling test modules go too), agent_worker.rs ≈ 8.7K, mem.rs ≈ 17.7K, store_worker.rs ≈ 5.9K.
(The item says "eight most-changed files" but names seven; the seven are the scope.)

## Facts the move has to respect (checked, not assumed)

- **F1 — No insta in any target module.** `git grep` for `insta::`/`assert_*snapshot!` in all seven files: 0. `crates/htui/src/snapshots/`
  holds only `state_cmd`, `stop_cmd`, `testkit` snapshots; `htui-orch` and `htui-core` have no `src/**/snapshots`. So no
  `.snap` renames, and no reason for `#[path]`/`include!` tricks to keep module paths: test paths may change.
  `#[path]`/`include!` were weighed and rejected: they keep paths but make files that are not modules of their own
  (rustfmt, Gortex and rust-analyzer read them out of context) and buy nothing without snapshots.
- **F2 — Consumers of test paths: none that break.** `.config/nextest.toml`'s first override is
  `test(/^qdrant_live::|^qdrant_worker::|live_qdrant/)` with no binary scope; no test in the four files matches it (grep:
  0 hits of `live_qdrant`/`qdrant_live`/`qdrant_worker`). `crates/htui-orch/src/graph.rs:8545` cites
  `engine::tests::mcp_launch::…` in a doc comment: `mcp_launch` keeps its path, so it stays valid.
  `scripts/gate.sh` `SLOW_SWEEP_PATHS` is `crates/htui/src/keys/` only; no `slow_sweep` or `#[ignore]` in the four modules.
  `AGENTS.md` and `HANDOFF.md` name none of these test paths. Historical plans/briefs and `docs/decisions/**` cite
  `engine::tests::…`, `agent_worker::tests::…`, `store::mem::tests::…`, `store_worker::tests::…` as records of past runs:
  left as they are. Comments citing `engine.rs:<line>` go stale as they do on every edit: not chased.
- **F3 — Cross-module test paths that must stay put.** `store_worker.rs`'s tests call
  `crate::agent_worker::tests::{fake_env, fake_hardware, never_probed, script, demo_plan, demo_tool_plan,
  unresolvable_registry, install_row}` and `crate::agent_worker::tests::auth::{login_store, login_runtime}`
  (`store_worker.rs:8751-10068`), and `crate::run_worker::tests::{…}` (untouched). So in T3 every `pub`/`pub(crate)` item
  stays in `agent_worker/tests/mod.rs`, and `mod auth` moves as a whole module (path unchanged).
- **F4 — Source scanners that read these files.**
  - `htui-core` `store/conformance.rs` `tests::every_cross_referenced_test_name_exists` checks that test names cited in
    doc comments exist, reading `const MEM: &str = include_str!("mem.rs")`. Moving mem's tests out breaks it: T4 changes
    that one test to read `mem.rs` plus every `.rs` under `src/store/mem/` (D9). M2 must do the same for `SELF`.
  - `htui-core/tests/it/prompt_digest.rs` `the_engine_scrubs_the_record_with_the_scrubber_it_holds` reads `engine.rs`
    (4 × `to_value(self.parts.scrubber`, every `.to_value(` line passes it). All four sites are production code and stay
    in M1; M3 must widen the scanner to `engine/**`.
  - `htui-agent/tests/extensibility.rs`: vocabulary sweeps over every `.rs` under any `src/`, skipping the text after
    `"\n#[cfg(test)]\nmod tests {"` (`production_half`); today the cut applies only to `engine.rs` and `store_worker.rs`
    (`agent_worker.rs` and `mem.rs` are already read in full). Moved test files are read in full. Checked: no hit of any of
    their vocabularies (`antigravity`, `amp-acp`, `dl.google.com`, `agy_acp_server`, `ANTHROPIC_` (case-sensitive; only
    `anthropic_api_key` occurs), the auth-flow strings; the tool-name sweeps only read `htui-agent/src/install`,
    `htui/src/ui/tabs/skills/tools.rs` and the stems `bundle`/`readiness`/`bundle_ready` or a `bundle/` directory, so
    `bundle_readiness.rs` is not swept) and no `zeta` in the four files. The sweep stays in T2–T5's checks.
  - `htui/tests/it/{no_hardcoded_keys,kit_chrome}.rs` (`token_scan`): every file under `crates/htui/src`, skipping
    `#[cfg(test)]`/`#[test]`/`#[tokio::test]` items and files with an inner `#![cfg(test)]`. `agent_worker.rs` and
    `store_worker.rs` contain no `KeyCode::`, `Block::` or `Borders::` (grep: 0). `tests/mod.rs` gets `#![cfg(test)]`
    anyway (precedent, D4).
- **F5 — Textual macros.** `macro_rules! harness_engine` is defined inside `engine::tests` (L16048) and used from L16133
  to L34692, including inside the nested `relay`, `toolbox_launch`, `run_secrets`, `subgraph_walk` modules. Its body is
  absolute-pathed (`crate::engine::`) except the bare `SnapshotCandidate` and `SessionKey<'_>`, which resolve at the call
  site from the tests use block (L13740, L13743), so a topic's `use super::*;` supplies them. It stays in `engine/tests/mod.rs`, above every
  `mod` declaration (D5). `macro_rules! with_engine` (L35698) lives in `settle_walk_writes` and moves with it.
  No other `macro_rules!`, no `#[macro_use]`, no `include!`/`include_str!`/`file!()`/`module_path!()`/`line!()` in the four
  modules. One `#[path = "../../../tests/rust/write_executable.rs"] mod write_executable;` sits in `agent_worker.rs`
  (L8712) *outside* the tests module: it stays where it is (its path is relative to `src/`).
- **F6 — `super::` means something else one level down.** The engine tests call `super::Engine::new`,
  `super::fake_parts`, `super::session_allowance`, … (121 occurrences on 114 lines at the top level, about 119 of which
  move; two are `use super::…` lines; nested modules hold 23 more; agent_worker 1, mem 2, store_worker 1). In a topic child,
  `super::` is `tests`, so every path-leading `super::` in moved code gains one `super::` (D6). Whole nested modules
  (`relay`, `auth`, …) keep their path, so their `super::`/`super::super::` stay byte-identical. No `self::` paths in the
  engine tests.
- **F7 — Privacy needs no edits.** Private items of `tests` are visible to its descendants, so a topic's `use super::*;`
  reaches `Harness`, its private fields and every helper left in `tests/mod.rs`, plus everything `tests` imports (its
  own `use` lines and, for agent_worker/store_worker, its `use super::*`). Items moved into topic A are private to A: a
  helper two topics need stays in (or is hoisted back to) `tests/mod.rs`. No `pub(super)` edits are expected in M1.
- **F8 — `#[cfg]` on items.** `#[cfg(unix)]` (agent_worker ×28: 26 items plus `mod auth` and `mod bundle_readiness`;
  store_worker ×2), `#[cfg(not(target_os = "linux"))]` (agent_worker L17725),
  `#[cfg(feature = "test-support")]` (mem ×2), `#[cfg(target_os = "linux")]` (inside `auth`) sit on items and travel with
  them. A `use` line in the middle of mem's tests (L26222, `use crate::model::{LinkKind, QueueMove};`) is module-wide
  and stays in `mod.rs`.
- **F9 — Stack headroom.** Engine walks and `pg_conformance` run near the 2 MiB debug stack (MOD-10 M3, MOD-137). A
  module move does not change any function body, so no frame size changes; at `opt-level = 0` nothing is inlined across
  the new module boundaries. A stack overflow seen during a check is compared against the base alone (memory: one
  `htui-orch` shard overflows on main since 2026-11) before it is blamed on the move. (Checked: workspace crates build at
  the default `opt-level = 0`; the stack history is from memory notes, not the tree.)
- **F10 — Layout.** The repo mixes both styles (33 `mod.rs` under `src`, 15 `foo.rs` + `foo/` pairs; `engine.rs` already
  has `engine/{capture,components,revalidate,target}.rs`; `mem.rs` has `mem/{bundle,component,component_kind,draft}.rs`).
  The one prior test split, `b9ab3028` (MOD-115 M4 T1), is `ui/tabs/backlog/tests/mod.rs` + one child per concern.
  D2 follows it.
- **F11 — Open branches.** From this sandbox, `origin/hr/MOD-131` and `origin/hr/MOD-154` are both 0 commits ahead of
  `main` (fully merged; 91 and 102 behind), and no local branch but this one is ahead of `main`: nothing seen here touches
  the seven files. **For the maintainer:** other hr sandboxes live on the host; check
  `git for-each-ref refs/heads/hr` there before merging CLEAN-13, since a branch that edits one of these files conflicts
  on every hunk that moved (the item's own warning). Rebasing such a branch means re-applying its test edits in the new
  file, not resolving hunks.

## Verified claims (fact-check, 2026-11-26, against `c884824b` = `f63ebb04` code)

| Claim | Verdict | Evidence |
|---|---|---|
| Line counts of the seven files; test-module spans and sizes (Measurements) | TRUE | `wc -l`; declarations/closing braces checked by window |
| engine nested modules hold 120 tests | FALSE → amended | 138 (relay 43, tool_host 21, mcp_launch 9, toolbox_launch 7, run_secrets 35, subgraph_walk 23) |
| agent_worker 155 + 80; mem 125 flat; store_worker 124 flat | TRUE | counts per module |
| F1 no insta in the seven files; no src snapshots for the four modules | TRUE | 0 hits; `crates/htui/src/snapshots` holds state_cmd/stop_cmd/testkit only |
| F2 nextest filters name only `binary(it)` modules | PARTLY → amended | first override has no binary scope; still 0 matching tests in the four files; `graph.rs:8545` cites a path that survives |
| F2 SLOW_SWEEP_PATHS, no slow_sweep/#[ignore], AGENTS/HANDOFF name no test path | TRUE | `gate.sh:57`, `gate.ps1:51`; 0 hits |
| F3 store_worker's `agent_worker::tests::…` callers and their `pub(crate)` visibility; no other cross-module test paths but `run_worker::tests` | TRUE | `store_worker.rs:8751-10068`; defs listed in the fact-check |
| F4a mem name scanner reads `include_str!("mem.rs")`; D9 suffices | TRUE | `conformance.rs:59534, 59588, 59624`; the new doc text must not put `.rs::name` in backticks (the test scans itself) |
| F4a no other reader of the four files by path | TRUE | all 23 `include_str!` targets checked; only `prompt_digest.rs:1700` reads `engine.rs` |
| F4b four scrubber sites are production | TRUE | `engine.rs:7026, 8448, 9253, 10270` |
| F4c no forbidden vocabulary (incl. `zeta`) in the four files | TRUE | 0 hits; `production_half` cut applies only to engine/store_worker today (amended) |
| F4d token_scan needles absent from agent_worker/store_worker | TRUE | 0 hits of `KeyCode`, `Block`, `Borders` |
| F5 `harness_engine!` uses | PARTLY → amended | also used in `toolbox_launch`; body names bare `SnapshotCandidate`, `SessionKey` resolved at call site |
| F5 no other macro_rules/include!/file!/module_path!/line!; one `#[path]` outside tests | TRUE | 0 hits; `agent_worker.rs:8711-8713` |
| F6 ≈130 `super::` sites | PARTLY → amended | 121 on 114 lines at top level; no `self::` |
| F7 descendants see private items; agent/store tests open with `use super::*` | TRUE | `store_worker.rs:5943`, `agent_worker.rs:8830` |
| F8 `#[cfg(unix)]` ×27 | PARTLY → amended | ×28 (26 items + 2 modules); also `cfg(not(target_os = "linux"))` L17725 |
| F9 opt-level 0 for workspace crates | TRUE (stack history unverifiable from the tree) | `Cargo.toml:23-50` |
| F10 layout counts and existing `engine/`, `mem/` files; `b9ab3028` precedent | TRUE | `git ls-files` |
| F11 MOD-131/MOD-154 0 ahead of main | TRUE | `git log main..origin/hr/…` |
| Toolchain: rustfmt edition 2024 + config, nextest 0.9.151, python 3.13 | TRUE | ran the exact rustfmt command |
| D8 clippy with/without --all-features lints the moved code | FALSE → amended | task-check/gate clippy has no `--tests`; added `cargo clippy … --lib --tests -- -D warnings` to T2–T5 checks |
| T1 "48–71 raw-string lines per test module" | FALSE → amended | 7 raw strings in the four modules; 306 in `pg/write.rs` |
| T3 `tool_install` is a topic | FALSE → amended | 0 tests in 15537–15750; folded into `tool_versions` |
| T3 topic names obey D7 | FALSE → amended | `help`, `rewrite`, `promoted`, `component_requests` are fns; `box_probe` shadows a crate import; renamed |
| T5 `waiting` first span L6710–6949 | PARTLY → amended | 6703–6947 |
| Topic tables: first/last test names exist at stated lines; coverage complete | TRUE | engine 207/207, mem 125/125, store_worker 124/124, agent_worker 155 with `--item` |
| M3: scanners of `write.rs` | PARTLY → amended | added `pg/read.rs:5306` `include_str!("write.rs")` |
| Task independence: T2/T3/T4/T5 file sets pairwise disjoint; no task edits another's file | TRUE | Files bullets intersected; store_worker paths absolute |

## Shared decisions

- **D1 — The tool.** `scripts/split-rs.py` (Python 3, stdlib only, run as `python3 -I scripts/split-rs.py …`), unit tests in
  `tests/hr/test_split_rs.py` (`python3 -I -B -m unittest discover -s tests/hr -p 'test_split_rs.py'`). Why there:
  `scripts/` is the repo's own dev tooling (gate, `hr`, `hr-mint`), `tests/hr/` already tests scripts of `scripts/` and of
  the workflow; `.claude/skills/handoff-run/scripts/` is the workflow's synced surface, and M2, M3 and later splits use
  the splitter outside any `/handoff-run`. No `.ps1` twin: a Python script runs the same on Windows.
- **D2 — Layout.** A file's inline `mod tests { … }` becomes `<stem>/tests/mod.rs`; its topics are
  `<stem>/tests/<topic>.rs`; a nested inline module of the tests becomes `<stem>/tests/<name>.rs` with its path unchanged.
  The sibling test modules of `engine.rs` (`walk_scopes`, `queued_cancel`, `settle_walk_writes`) become
  `engine/<name>.rs`, paths unchanged.
- **D3 — What `tests/mod.rs` keeps.** The whole `use` block (and any `use` from the middle of the module), every
  `macro_rules!`, every item with `pub`/`pub(crate)` visibility, the shared fixtures (`Harness`, `IndexSelector`,
  `M1_SENTENCE`, …), and every helper two topics use; then the `mod` declarations, **last in the file** (D5).
- **D4 — File headers.** Each new file starts with one `//!` line saying what it holds. `tests/mod.rs` then carries an inner
  attribute repeating the declaration's cfg (`#![cfg(test)]`; mem: `#![cfg(all(test, feature = "test-support"))]`), as the
  backlog precedent does, so a scanner reading the file alone sees test code. Topic files start with `use super::*;` and
  nothing else (more `use` lines only where the compiler asks). The parent keeps the declaration with its attributes and
  doc comments: `#[cfg(test)]\nmod tests;` (agent_worker: `pub(crate) mod tests;`).
- **D5 — Order.** `mod <topic>;` lines go after every item of `tests/mod.rs` (rustfmt sorts the group; nothing may sit
  between a macro and the modules that use it). Extracted nested modules keep their declaration where the inline module
  was. Section comments (`// ---- MOD-12 M1: … ----`) attach to the item after them and travel with it.
- **D6 — Path rewrite.** Moving items one level down rewrites, in code tokens only (never inside strings or comments),
  each path-leading `super` (a `super` followed by `::` and not preceded by `::`) to `super::super`. Hoisting items back
  up undoes it (`super::super::` → `super::`, `super::X` → `self::X`). Doc-comment text (`[`super::dispatch_fake`]`) is
  prose and stays byte-identical (test items are not documented, so no rustdoc link breaks).
- **D7 — Topic names.** snake_case, distinct from every name the tests module uses as a path head or imports (the
  splitter refuses a collision: a child `install` in `agent_worker::tests` would shadow a glob-imported `install`).
  The tables in each task are the proposal; the implementer may merge, split or rename topics and move a helper to the
  topic that alone uses it. Order inside a topic is the source order.
- **D8 — The proof (every split task).** `split-rs.py verify --crate <pkg> <file>` passes: same canonical items, same
  module headers, same test list modulo one inserted topic segment, and `cargo test -p <pkg> --all-features --lib --
  --list` lists exactly the statically found tests under the file's module path. Plus the crate's lib tests under that path
  pass under nextest, clippy (with and without `--all-features`) and `cargo fmt --check` on the crate. task-check's clippy
  has no `--tests`, so it lints only the shrunk production file; the moved code gets
  `cargo clippy -p <pkg> --all-features --lib --tests -- -D warnings` (the workspace warns on `unused_qualifications`,
  `Cargo.toml:203`, and hoisting can leave unused imports). Should it fail on the base too, the bar is: no warning in a
  file the task created or changed. The verify summary
  line goes in the commit body (as `b9ab3028` recorded its 2579/2579).
- **D9 — mem's name scanner.** In `crates/htui-core/src/store/conformance.rs`
  `every_cross_referenced_test_name_exists`: `const MEM: &str = include_str!("mem.rs");` becomes a `String` read at run
  time from `src/store/mem.rs` plus every `.rs` under `src/store/mem/` (sorted, recursive, via `CARGO_MANIFEST_DIR`, as the
  test already reads `pg_criteria.rs`); the `"mem" => MEM` arm and `defines(MEM, token)` read it. Its doc comment says so.
  Nothing else in that file changes in M1.
- **D10 — Commits.** One commit per task: `chore(tools): CLEAN-13 M1 T1 the module splitter`, then
  `refactor(orch|htui|core): CLEAN-13 M1 T<n> <file>'s tests move to <stem>/tests/`, body = topics with test counts and
  the verify summary. Stage explicit paths only.
- **D11 — When the hook refuses.** The splitter is the sanctioned way to move this code (Gortex `edit` cannot move 20K
  lines and an agent must not re-emit them). It is run through Bash; if a hook refuses it, stop and report rather than
  working around it.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Test split layout | `b9ab3028` (`crates/htui/src/ui/tabs/backlog/tests/mod.rs:1-8,620-627`, `tests/filter.rs:1-3`) | `//!` line, `#![cfg(test)]`, use block in `mod.rs`, `mod` lines last; child = `//!` + `use super::*;` + tests in source order; commit body records the list counts |
| Python helper + tests | `.claude/skills/handoff-run/scripts/brief-pack.py`, `tests/hr/test_brief_tools.py` | stdlib argparse CLI, docstring usage at the top, `unittest` loaded by path, run with `python3 -I -B` |
| Errors (script) | `brief-pack.py` | message to stderr naming the file and line, non-zero exit, no partial writes |
| Rust source tokenising | `crates/htui/tests/it/token_scan/mod.rs` | comments, strings, raw strings are single tokens; the splitter's lexer does the same in Python |

## Tasks

M1 is five tasks. **T1** is the foundation; **T2–T5** each own one source file (T4 also D9's test) and share no file.
Dependencies: T2, T3, T4 need T1; T5 needs T3 (both rebuild `htui`'s lib test binary, and T5's tests call T3's
helpers: a half-done T3 would fail T5's check). So T2 ∥ T4 ∥ (T3 → T5) may run as parallel lanes in separate
worktrees; in one checkout the builds serialise on the target lock anyway, and a serial T1 → T2 → T3 → T4 → T5 is the
simple default. Every check is crate-scoped; the workspace gate is the maintainer's, on the host, at merge.

### T1 — `scripts/split-rs.py`: outline, extract, split, hoist, verify (foundation)

- **Files**: `scripts/split-rs.py` (new, executable, `#!/usr/bin/env python3`), `tests/hr/test_split_rs.py` (new).
- **Depends on**: none.
- **Lexer** (the core; everything else is built on it). Splits Rust source into tokens with byte offsets: whitespace;
  `//` line comments (incl. `///`, `//!`); `/* */` block comments, **nested**; string literals `"…"` with escapes
  (they span lines), `b"…"`, `c"…"`; raw strings `r"…"`, `r#"…"#` with any hash count, `br`/`cr` forms; char and byte
  literals (`'{'`, `'\''`, `'\u{7f}'`, `b'x'`) told apart from lifetimes and labels (`'a`, `'static`, `'outer:`); raw
  identifiers (`r#type`); punctuation incl. `::`; idents; numbers. A file re-joined from its tokens is byte-identical.
- **Item parser.** Over one module body (a file, or the inside of an inline `mod x { … }`), the top-level items in
  order, each with: its full line span, the leading lines that belong to it (blank-line-separated comments directly
  above, doc comments, outer attributes — a section comment block attaches to the next item, D5), kind (`fn`,
  `struct`, `enum`, `impl`, `trait`, `const`, `static`, `type`, `use`, `mod` inline/file, `macro_rules`, macro call
  item), name (`fn`/type/const names; `impl` as `impl Harness` / `impl AgentSelector for IndexSelector`, `#2` on a
  repeat), visibility, cfg attributes, and whether it carries `#[test]`/`#[tokio::test(...)]`. Items end at their
  closing brace/semicolon found by the lexer's brace depth. Trailing comments after the last item are a pseudo-item.
- **Subcommands** (each refuses with a `file:line` message and writes nothing when anything is off; `--dry-run` prints
  the writes instead; files are written whole, then renamed into place):
  - `outline FILE [--module PATH]` — one line per item: `L<start>-<end> <kind> <name> [test] [cfg(...)] [pub]`, plus the
    module's line count and test count. `PATH` is `tests` or `tests::relay` for inline modules inside FILE.
  - `extract FILE --module NAME [--mod-rs] [--doc TEXT] [--inner-cfg]` — the inline module `NAME` (a top-level item of
    FILE) becomes a file: `<dir>/NAME.rs`, or `<dir>/NAME/mod.rs` with `--mod-rs`, where `<dir>` is FILE's directory for
    `mod.rs`/`lib.rs`/`main.rs` and `<dir>/<stem>/` otherwise. Body de-indented one level (4 spaces) **except** lines that
    start inside a string literal or block comment (their bytes are content); a non-blank line with less indentation
    than that is an error. FILE keeps the declaration with the module's outer attributes and docs, `{ … }` replaced by
    `;`. `--inner-cfg` copies the declaration's `#[cfg(…)]` as `#![cfg(…)]` after the `//!` line (D4). Refuses when the
    target file exists or the module carries `#[path]`.
  - `split FILE --into TOPIC (--span FIRST..LAST)… (--item NAME)… [--doc TEXT] [--append]` — FILE is a module file
    (e.g. `engine/tests/mod.rs`). The items from FIRST through LAST in file order (by name; `L<a>-<b>` accepted too) and
    each `--item` move to the child file of FILE's module named TOPIC (path rule as `extract`), D6 applied to their code
    tokens. `use`, `macro_rules!`, inline `mod` and `pub`/`pub(crate)` items inside a span **do not move**: they are
    listed as "kept". The new file is `//! <doc>` + `use super::*;` + the items, each keeping its leading lines and one
    blank line between items. FILE loses those lines (runs of blank lines left behind collapse to one) and gains
    `mod TOPIC;` after its last item (D5). `--append` adds to an existing topic file instead of refusing. Refuses a TOPIC
    that collides (D7: an item named TOPIC, a `use` importing it, or a path head `TOPIC::` anywhere in FILE's module
    files) and an unknown or reversed span.
  - `hoist FILE --item NAME…` — moves items from a child module file into its parent module file (before the trailing
    `mod` group), undoing D6. For a helper the compiler shows two topics need.
  - `verify [--base REV] [--crate PKG] [--no-cargo] FILE…` — the proof (D8). `REV` defaults to `git merge-base HEAD main`
    (printed). For each FILE: *before* = `REV:FILE` with its inline modules expanded; *after* = the working-tree FILE with
    inline modules and every `mod x;` whose file does not exist at `REV` expanded, recursively. Then:
    1. every leaf item (not `use`, not `mod`, not an inner attribute or `//!`) gets its module path; its text is
       de-indented to column 0 (same rule as `extract`) and every path-leading `super`/`self` chain in its code tokens is
       replaced by a placeholder naming the absolute module it reaches (`super::super::X` in `tests::lease` and
       `super::X` in `tests` both become `__m_root__::X`; `super::X` inside `tests::relay` is `__m_tests__::X` before and
       after);
    2. each side's items are written to one temp file, `rustfmt --edition 2024 --config-path <repo>/rustfmt.toml`
       formats it, and it is re-parsed into items (rustfmt makes both sides canonical, so a line it re-wrapped after the
       de-indent compares equal, while any token or string byte that changed does not);
    3. the multisets of canonical items must be equal; module headers (outer attributes, visibility, name) of every
       *before* module must be present *after*; new modules must be children of a module that existed;
    4. the static test lists (module path + fn name of every test item) must match one to one, each *after* path being
       the *before* path or the *before* path with one new module segment inserted;
    5. unless `--no-cargo`, runs `cargo test -p PKG --all-features --lib -- --list` and requires the names under FILE's
       module path (derived from `crates/<c>/src/<path>.rs`: `engine`, `store::mem`, …) to equal the static *after* list.
    Prints: items moved per destination file, kept-in-place items, `use` lines that differ per module (information),
    tests before/after, and on failure a unified diff per differing item paired by kind and name. Exit 1 on any
    difference.
  - `selfcheck FILE…` — lexer round trip byte-identical, every inline module found and balanced, and `extract` →
    re-indent round trip identical in memory, for every inline module of each file. No writes.
- **Tests first** (`tests/hr/test_split_rs.py`, sources as Python string fixtures in a temp dir):
  - lexer: raw string `r#"{ "a" }"#` and a `"…"` string holding `}` and an indented second line; nested `/* /* */ */`;
    `'{'`, `'\''`, `b'}'` next to `'a` lifetimes and a `'outer:` label; `r#type`; round trip byte-identical;
  - outline: doc comments, `#[cfg(unix)]` + `#[tokio::test]` attributes and a section comment block attach to the next
    item; two `impl X` blocks named `impl X`, `impl X#2`; trailing comment pseudo-item;
  - extract: the module's body de-indented except the interior lines of a multi-line raw string and a multi-line
    `"…"` string, which stay byte-identical; the declaration keeps `#[cfg(test)]` and its `///` docs; `--mod-rs` path;
    `--inner-cfg`; a module after a `macro_rules!` keeps its place; refuses an existing target and a `#[path]` module;
  - split: span by names and by lines; `use`, `macro_rules!`, `pub(crate)` items in the span are kept and reported;
    `super::X` → `super::super::X`, `super::super::Y` → `super::super::super::Y`, while `"super::X"` in a string,
    `// super::X` in a comment and `pub(super)` are untouched; `mod topic;` appended after the last item; `--append`;
    refuses a colliding topic name (an item, a `use`, a `topic::` path head) and an unknown span name;
  - hoist: undoes split byte for byte;
  - verify: passes on extract + split + hoist of a fixture; passes when the moved file was re-wrapped by rustfmt;
    **fails** on one changed token in a moved item, on one changed byte inside a moved multi-line string, on a dropped
    test, on a changed `#[cfg]` on a moved item, and on a changed module header;
  - end to end (skipped when `cargo` is absent): a temp crate (`[lib]`, no dependencies, offline) with an inline tests
    module of a few tests, a helper, a `macro_rules!` used by two topics and a nested module: extract, split into two
    topics, `cargo fmt`, then `verify --base <commit> --crate <it>` passes; same test count from `cargo test -- --list`.
- **Check** (not cargo: run these yourself; task-check runs only the backticked `cargo` spans): `python3 -I -B -m unittest discover -s tests/hr -p 'test_split_rs.py'`;
  `python3 -I scripts/split-rs.py selfcheck crates/htui-orch/src/engine.rs crates/htui-core/src/store/conformance.rs crates/htui-core/src/store/mem.rs crates/htui-orch/src/conformance.rs crates/htui/src/agent_worker.rs crates/htui-store/src/pg/write.rs crates/htui/src/store_worker.rs`
  (the four test modules hold 7 raw strings, one multi-line (`AGENT_SH`, agent_worker L17510–17532), and 12–38 lines that
  start inside a plain string; `pg/write.rs` holds 306 raw strings, where `selfcheck` earns its keep);
  `python3 -I scripts/split-rs.py outline crates/htui-orch/src/engine.rs --module tests` (207 tests at top level and the six
  nested modules, matching the measurements above).
- **Verifier**: yes (foundation: every later task trusts its proof).

```context
.claude/skills/handoff-run/scripts/brief-pack.py :: L1-40
tests/hr/test_brief_tools.py :: L1-30
crates/htui/src/ui/tabs/backlog/tests/mod.rs :: L1-8
crates/htui/tests/it/token_scan/mod.rs :: L1-20
```

### T2 — `engine.rs`: its four test modules out, the big one by topic

- **Files**: `crates/htui-orch/src/engine.rs`; `crates/htui-orch/src/engine/tests/` (new: `mod.rs` and the topic and
  nested-module files); `crates/htui-orch/src/engine/walk_scopes.rs`, `crates/htui-orch/src/engine/queued_cancel.rs`,
  `crates/htui-orch/src/engine/settle_walk_writes.rs` (new).
- **Depends on**: T1.
- **Approach** (run from the repo root; `S=python3 -I scripts/split-rs.py`):
  1. `$S outline crates/htui-orch/src/engine.rs --module tests > /tmp/clean13-T2.outline` (the map for step 4).
  2. `$S extract crates/htui-orch/src/engine.rs --module tests --mod-rs --inner-cfg --doc "…"`; then `extract` each of
     `walk_scopes`, `queued_cancel`, `settle_walk_writes` on `engine.rs` (their `///` docs stay on the declarations).
  3. On `crates/htui-orch/src/engine/tests/mod.rs`: `extract` each nested module, `relay` (2575 lines), `tool_host` (807),
     `mcp_launch` (684), `toolbox_launch` (482), `run_secrets` (1632), `subgraph_walk` (1280): paths unchanged.
  4. `split` the top level by the topics below, one `split` per topic (`--span` by first..last test name; the helpers
     between belong to the span they sit in).
  5. `cargo check -p htui-orch --all-features --tests`; for each "cannot find" error on a helper another topic owns,
     `hoist` it to `mod.rs` (or `split --append --item` it to the one topic that uses it). Only `use`/`mod` lines and
     visibility are hand-edited, and in M1 visibility should not need to change (F7).
  6. `cargo fmt -p htui-orch`, then the checks; `verify`'s summary goes in the commit body.
- **Stays in `tests/mod.rs`**: the use block, `M1_SENTENCE`, `Harness` + `impl Harness`, `macro_rules! harness_engine`
  (F5), helpers the compiler shows several topics use (step 5 finds them; `started`, `snapshot_of`, `leased_run`,
  `walk_to_done` are likely), then the `mod` lines.
- **Topics** (proposal, D7; lines at `f63ebb04`, before extraction):

  | Topic | First .. last test | Lines |
  |---|---|---|
  | `candidates` | `a_back_edge_input_is_optional_and_a_forward_one_is_not` .. `a_retried_group_whose_retired_bases_disagree_is_refused` | 13917–14569 |
  | `admission` | `decide_reads_both_calls_and_range_checks_each` (with `verdict`, `block`) .. `only_skipped_rows_above_the_choice_are_substitutions` | 14570–15087 |
  | `phase_walk` | `a_feature_graph_walks_its_four_phases` .. `an_error_after_the_running_move_fails_the_step_and_the_run` | 15088–16047 |
  | `lease` | `lease_times_come_from_app_settings` .. `a_window_that_raises_releases_the_lease_for_the_sweep` | 16067–16986 |
  | `stale_writes` | `a_stale_candidate_stops_the_group_failure_before_the_run_is_failed` .. `a_stale_walk_stops_at_the_gate_and_never_reconciles` | 16987–17319 |
  | `sweep` | `a_sink_hears_started_before_after_done_for_each_step_that_goes_live` .. `resume_leaves_a_run_parked_at_a_gate_parked` | 17320–18238 |
  | `stale_answers` | `a_stale_answer_stops_and_gives_the_lease_back` .. `claim_refused_names_the_rule` | 18239–18556 |
  | `resume` | `resume_walks_a_run_whose_touched_paths_name_an_unknown_repo` .. `a_parked_run_resumes_under_its_own_mode` | 18557–20055 |
  | `cleanup` | `the_driver_factory_carries_the_phase_and_the_attempt` .. `a_hard_failure_still_cleans_up` | 20056–20346 |
  | `session_spec` | `a_tree_outside_the_cwd_reaches_the_session_as_an_extra_dir` .. `the_opening_uses_the_step_s_own_trees_as_cwd` | 20347–20751 |
  | `unpark` | `promote_refuses_an_attempt_a_retry_replaced` .. `a_crash_between_a_selection_and_the_unpark_is_resumed` | 20752–21339 |
  | `enqueue` | `enqueue_then_claim_is_start_run` .. `enqueue_snapshots_the_local_default` | 21340–21806 |
  | `targets` | `enqueue_names_the_level_that_answered` .. `a_missing_tags_claim_is_not_a_claim_refused` | 21807–23385 |
  | `stop` | `a_marked_dead_walk_is_adopted_by_the_next_sweep` .. `a_resume_before_the_sweep_releases_a_dead_walks_guards` | 23386–24198 |
  | `dispatch` | `dispatch_collect_requests_and_leaves_the_collect_to_the_driver` .. `unblock_case_reads_the_item_and_its_runs` | 24199–24516 |
  | `close_out` | `close_out_preview_counts_what_close_out_writes` .. `close_out_refuses_a_decided_follow_up_and_writes_nothing` | 24517–25514 |
  | `excerpts` | (MOD-7 M4 section) `a_phase_prompt_reads_excerpts_from_the_step_tree` .. `a_resumable_promotion_with_no_handoff_template_still_resumes_with_no_fallback` | 25515–26382 |
  | `glob_skills` | (MOD-9 D120 section) `a_glob_skill_fires_on_a_file_in_the_step_tree` .. `a_judge_records_no_path_for_a_placed_glob_winner` | 26383–26957 |
  | `skills` | (MOD-9 D44 section) `a_phase_step_renders_its_phase_and_project_skills` .. `the_default_judge_records_the_judged_phases_skills_not_placed` (+ `phase_of`) | 26958–27805 |

  Largest file after the split: `relay.rs` ≈ 2.6K lines; every topic ≤ ≈ 1.6K.
- **Snapshot renames**: none (F1).
- **Check**: `python3 -I scripts/split-rs.py verify --crate htui-orch crates/htui-orch/src/engine.rs`;
  `cargo nextest run -p htui-orch --all-features --lib -E 'test(/^engine::/)'`;
  `cargo clippy -p htui-orch --all-features --lib --tests -- -D warnings` (D8);
  `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^prompt_digest::/)'` (F4);
  `cargo test -p htui-agent --all-features --test extensibility` (F4).
  (task-check adds clippy with and without `--all-features` and `cargo fmt --check` for every `-p` named.)

```context
crates/htui-orch/src/engine.rs :: L924-945
crates/htui-orch/src/engine.rs :: L13724-13770
crates/htui-orch/src/engine.rs :: L16046-16062
crates/htui-orch/src/engine.rs :: L35286-35296
```

### T3 — `agent_worker.rs`: its tests out by topic

- **Files**: `crates/htui/src/agent_worker.rs`; `crates/htui/src/agent_worker/tests/` (new).
- **Depends on**: T1.
- **Approach**: as T2: `outline`; `extract crates/htui/src/agent_worker.rs --module tests --mod-rs --inner-cfg` (the
  declaration stays `pub(crate) mod tests;` under `#[cfg(test)]`; the `#[path]` `write_executable` declaration above it
  is not touched, F5); `extract` the eight nested modules from `agent_worker/tests/mod.rs`: `bound_meanwhile` (91),
  `unrecorded` (18), `tool_leases` (561), `auth` (2204, `#[cfg(unix)] pub(crate)`: `store_worker` calls
  `tests::auth::login_store`/`login_runtime`, F3), `chat_secrets` (781), `target_probe` (80), `target_install` (369),
  `bundle_readiness` (824, `#[cfg(unix)]`); then `split` the top level; compile, hoist, fmt, check.
- **Stays in `tests/mod.rs`**: the use block (it opens with `use super::*;`), the MOD-20 install fixtures section
  (L8846–9666) and **every `pub(crate)` item** (F3: `fake_env`, `fake_hardware`, `never_probed`, `script`, `demo_plan`,
  `demo_tool_plan`, `unresolvable_registry`, `install_row`, wherever they sit today — `split` keeps them by rule).
- **Topics** (proposal):

  | Topic | Section / first .. last test | Lines |
  |---|---|---|
  | `help_turn` | MOD-55 help turn + H1 cancel: `a_help_turn_ends_itself_after_one_turn_and_closes_done` .. `a_cancel_queued_as_the_help_turn_ends_is_answered_once` | 9734–10726 |
  | `rewrite_turn` | MOD-118 M3 D4 rewrite turn | 10727–10997 |
  | `chat_commands` | MOD-87: `a_cancel_mid_stream_with_nothing_parked_cancels_the_chat` .. `live_steps_keeps_a_chat_until_its_run_is_closed`, plus `--item a_scripted_chat_records_its_turn_and_closes_its_run` (L9667) | 10998–11609 |
  | `chat_scrub` | MOD-86 | 11610–11983 |
  | `promoted_steps` | promoted graph step: `attach_promoted_resumes_a_cli_step_with_its_banner` .. `live_steps_drops_an_ended_chat` | 11984–12903 |
  | `run_cap` | `the_projects_run_cap_reaches_the_transport_on_the_spec` .. `an_offline_backend_refuses_a_chat_with_the_unreachable_warning` | 13472–13915 |
  | `reprobe` | `needs_reprobe_is_absent_or_older_than_the_ttl` .. `a_probe_reply_keeps_a_switched_off_row_off` | 13916–14781 |
  | `install` | `a_plan_is_refused_before_any_request_on_an_offline_backend` .. `shutdown_aborts_a_running_install_and_leaves_nothing_resolvable` | 14782–15536 |
  | `component_catalogue` | MOD-117 M1 T4 + M3 T5b | 15751–16078 |
  | `tool_versions` | MOD-179 M1 T5 fixtures (15537–15750, **no tests**) + MOD-179 M2 T1: `tool_versions_reads_every_seed_key_and_answers_once` .. `a_policy_rule_answers_a_permission_request_and_records_it` | 15537–15750, 16079–17448 |
  | `box_probes` | MOD-7 | 19665–20540 |
  | `panics` | MOD-53 | 20541–21221 |
  | `tool_paths` | MOD-66 | 21222–22233 |

  Names checked against D7 (fact-check): `help`, `rewrite`, `promoted`, `component_requests` are top-level fns of the
  module and `box_probe` is a glob-visible crate import (`use htui_agent::box_probe;`, path head at 15634, 16570, 17047,
  19715–20550, 23521): a `mod box_probe;` would shadow it. Hence the suffixed names above. The MOD-179 M1 T5 fixtures
  (`test_tool_seed`, `tool_probe_overlay`, `tool_archive`, `sha256_hex`, `tool_release`, `tool_store`, `tool_root`,
  `tool_runtime`, `demo_tool_plan` (pub(crate), stays in `mod.rs`), `next_reply`, `tool_plan_through`, `plan_task_ends`)
  mostly serve `tool_versions`; `next_reply` (used from 15848, and by `auth`, `target_install`, `bundle_readiness`),
  `parked_group` and `snapshot_of` are needed by nested modules and are hoisted to `mod.rs`. `tool_rows` is both a
  production fn (L6545) and a test helper (L17007, callers 17057/17062 in the same span): keep helper and callers together.

  The "per-run token cap" section comment (L12904) sits above `mod tool_leases` and stays with it (D5); move it by hand
  to `run_cap.rs` only if it reads wrong (a comment move, shown by `verify` as an item difference to accept knowingly —
  simpler to leave it).
- **Snapshot renames**: none (F1).
- **Check**: `python3 -I scripts/split-rs.py verify --crate htui crates/htui/src/agent_worker.rs`;
  `cargo nextest run -p htui --all-features --lib -E 'test(/^(agent_worker|store_worker)::/)'` (store_worker's tests call
  this module's helpers, F3);
  `cargo clippy -p htui --all-features --lib --tests -- -D warnings` (D8);
  `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^(no_hardcoded_keys|kit_chrome)::/)'` (F4);
  `cargo test -p htui-agent --all-features --test extensibility` (F4).

```context
crates/htui/src/agent_worker.rs :: L8705-8730
crates/htui/src/agent_worker.rs :: L8829-8860
crates/htui/src/store_worker.rs :: L8748-8756
```

### T4 — `mem.rs`: its tests out by topic; the name scanner reads `mem/`

- **Files**: `crates/htui-core/src/store/mem.rs`; `crates/htui-core/src/store/mem/tests/` (new);
  `crates/htui-core/src/store/conformance.rs` (only `tests::every_cross_referenced_test_name_exists`, D9).
- **Depends on**: T1.
- **Approach**: as T2: `outline`; `extract crates/htui-core/src/store/mem.rs --module tests --mod-rs --inner-cfg` (the
  declaration keeps `#[cfg(all(test, feature = "test-support"))]`); `split` the flat module; compile, hoist, fmt; then
  D9's edit (about ten lines, by hand: it is behaviour of a test, not a move, and `verify` does not cover
  `conformance.rs`; the diff of that file must touch that one fn only).
- **Stays in `tests/mod.rs`**: the use block **and** the mid-module `use crate::model::{LinkKind, QueueMove};` (F8), shared
  fixtures.
- **Topics** (proposal):

  | Topic | First .. last test | Lines |
  |---|---|---|
  | `liveness` | `touch_box_stamps_the_executor_only_for_its_own_role` .. `step_tail_answers_a_bare_step_and_sorts_rows_appended_out_of_order` | 17740–18070 |
  | `basics` | `admit_plan_refuses_a_planner_already_admitted` .. `set_project_secret_columns_plants_both` | 18071–18510 |
  | `step_columns` | `set_step_usage_writes_usage_every_time_and_the_digest_only_when_supplied` .. `upstream_walk_is_directed_and_kind_filtered` | 18511–18876 |
  | `chat_runs` | `a_chat_run_mints_both_rows_running_and_finish_closes_them`, `a_help_chat_run_records_edit_help` | 18877–18989 |
  | `agents` | `agents_join_this_box_only` .. `a_probe_digest_that_is_not_hex_is_a_constraint` | 18990–19560 |
  | `boxes_and_settings` | `boxes_lists_only_this_user_s_boxes_in_id_order` .. `set_queue_setting_refuses_a_project_settings_that_is_not_an_object` | 19561–20053 |
  | `follow_ups` | `relay_times_are_the_handles_clock` .. `an_orphaned_queued_row_is_reaped_by_the_next_claim` | 20054–20631 |
  | `activity_events` | `activity_reads_only_this_users_events` .. `push_activity_assigns_the_id_and_the_clock` | 20632–20799 |
  | `delete_project` | `delete_project_leaves_no_row_in_any_map` .. `delete_project_nulls_a_surviving_citations_proposing_step` | 20800–21584 |
  | `seeding` | `seeded_templates_carry_the_shipped_bodies` .. `renamed_prefix_leaves_the_old_counter_row` | 21585–21745 |
  | `run_seam` | (MOD-4 M1 section) `set_run_snapshot_replaces_the_frozen_blob_and_nothing_else` .. `create_run_writes_only_the_run_and_nothing_when_the_law_refuses` | 21746–22047 |
  | `box_machines` | `box_target_and_box_choices_see_a_second_machine_in_memory` .. `edit_box_refuses_a_non_object_settings_blob_in_memory` | 22048–22486 |
  | `claims` | `queued_runs_on_box_lists_this_boxs_queued_runs_in_queue_order` .. `a_lease_refresh_is_a_cas_on_its_owner_and_the_sweep_adopts_it` | 22487–23263 |
  | `step_law` | `step_creation_and_the_two_compare_and_sets_follow_the_law` .. `written_phase_agents_answer_every_reader` | 23264–24454 |
  | `reads` | `the_eleven_inherent_reads_answer_from_the_fixture` .. `persona_is_bound_sorts_by_the_triple_and_counts_the_rest` | 24455–24999 |
  | `queue_surface` | MOD-12 M1 | 25000–26004 |
  | `batch_spend` | MOD-12 M2 | 26005–26219 |
  | `queue_order` | MOD-12 M3 (its `use` line stays in `mod.rs`) | 26220–26710 |
  | `queue_overlay` | MOD-12 M3 review R1 | 26711–26832 |
  | `refusals` | `an_archived_repo_leaves_box_choices`, `a_container_attached_under_another_machine_is_refused` | 26833–26979 |
- **Snapshot renames**: none (F1).
- **Check**: `python3 -I scripts/split-rs.py verify --crate htui-core crates/htui-core/src/store/mem.rs`;
  `cargo nextest run -p htui-core --all-features --lib -E 'test(/^store::(mem|conformance)::/)'` (incl. the D9 scanner);
  `cargo clippy -p htui-core --all-features --lib --tests -- -D warnings` (D8);
  `cargo test -p htui-agent --all-features --test extensibility` (F4).

```context
crates/htui-core/src/store/mem.rs :: L17700-17742
crates/htui-core/src/store/conformance.rs :: L59528-59540
crates/htui-core/src/store/conformance.rs :: L59575-59600
```

### T5 — `store_worker.rs`: its tests out by topic

- **Files**: `crates/htui/src/store_worker.rs`; `crates/htui/src/store_worker/tests/` (new).
- **Depends on**: T3 (shared `htui` lib test binary; its tests call `agent_worker::tests` helpers, F3).
- **Approach**: as T2: `outline`; `extract crates/htui/src/store_worker.rs --module tests --mod-rs --inner-cfg`; `split`
  the flat module; compile, hoist, fmt, check. The `crate::agent_worker::tests::…` and `crate::run_worker::tests::…`
  paths in the moved tests are absolute and do not change.
- **Topics** (proposal; `--span` may repeat to gather a topic, e.g. `waiting` from L6703–6947 and L10112–10604):

  | Topic | First .. last test | Lines |
  |---|---|---|
  | `loop_basics` | `the_loop_serves_a_search_off_the_loop_and_never_as_failed` .. `the_loop_answers_a_listing_at_its_own_address` | 6001–6678 |
  | `serve_reads` | `serve_workspaces_lists_the_demo_hierarchy` .. `serve_links_walks_one_hop` (less the `serve_waiting_*` span 6703–6947, with the helper `park_a_workspace_gate` between them, if it goes to `waiting`) | 6679–7483 |
  | `step_reads` | `serve_documents_notes_and_runs_answer_their_variants` .. `a_failed_activity_read_names_the_request` | 7484–7958 |
  | `retention_and_state` | `sweep_retention_prunes_both_tables_by_the_retention_setting` .. `lost_the_server_ignores_a_pass_that_failed_for_another_reason` | 7959–8705 |
  | `runtime_requests` | `probe_agents_is_named_and_refused_without_a_runtime` .. `the_loop_answers_other_requests_while_an_install_is_in_flight` | 8706–9098 |
  | `request_names` | `name_arms_are_stable` .. `queue_settings_requests_are_named_as_request_names_lists_them` | 9099–9496 |
  | `queue_requests` | `queue_state_answers_the_box_queue` .. `queueing_an_item_queued_on_another_box_is_refused` | 9497–9758 |
  | `agent_requests` | `set_tool_paths_is_named_and_refused_without_a_runtime` .. `the_loop_answers_other_requests_while_a_login_waits_for_a_human` | 9759–10111 |
  | `waiting` | `a_promotion_reaches_the_attach_hand_off` .. `relay_reads_are_empty_offline_and_answers_are_refused` | 10112–10604 |
  | `offline` | `an_import_that_lost_the_store_still_reports_the_loss` .. `an_offline_backend_leaves_the_tool_host_on_the_last_writable_one` | 10605–11101 |
  | `tool_host` | `the_run_runtime_shutdown_leaves_the_shared_tool_host_open` .. `try_serve_refuses_the_scope_check_without_a_runtime` | 11102–11408 |
  | `refresher` | `refresher_projects_skips_the_nil_startup_scope`, `new_project_task_and_component_write_leave_consistent_htui_files` | 11409–11641 |
- **Snapshot renames**: none (F1).
- **Check**: `python3 -I scripts/split-rs.py verify --crate htui crates/htui/src/store_worker.rs`;
  `cargo nextest run -p htui --all-features --lib -E 'test(/^store_worker::/)'`;
  `cargo clippy -p htui --all-features --lib --tests -- -D warnings` (D8);
  `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^(no_hardcoded_keys|kit_chrome)::/)'` (F4);
  `cargo test -p htui-agent --all-features --test extensibility` (F4).

```context
crates/htui/src/store_worker.rs :: L5938-5950
```

## Validation (M1)

```bash
python3 -I -B -m unittest discover -s tests/hr -p 'test_split_rs.py'
python3 -I scripts/split-rs.py verify --crate htui-orch crates/htui-orch/src/engine.rs
python3 -I scripts/split-rs.py verify --crate htui crates/htui/src/agent_worker.rs
python3 -I scripts/split-rs.py verify --crate htui-core crates/htui-core/src/store/mem.rs
python3 -I scripts/split-rs.py verify --crate htui crates/htui/src/store_worker.rs
cargo nextest run -p htui-orch --all-features --lib -E 'test(/^engine::/)'
cargo nextest run -p htui --all-features --lib -E 'test(/^(agent_worker|store_worker)::/)'
cargo nextest run -p htui-core --all-features --lib -E 'test(/^store::(mem|conformance)::/)'
cargo test -p htui-agent --all-features --test extensibility
# the maintainer's, on the host, at merge: bash scripts/gate.sh
```

## Risks (M1)

| Risk | Likelihood | Mitigation |
|---|---|---|
| The de-indent touches the inside of a multi-line string (raw strings hold fixture scripts) | Medium without a lexer | T1's lexer; extract skips string/comment interior lines; `verify` compares string bytes exactly; `selfcheck` over all seven files |
| A `super::` path resolves elsewhere after the move | Low | D6 rewrite on code tokens; a wrong path fails to compile rather than resolving silently (in engine no `tests`-level item shadows an `engine` item; agent_worker's `tool_rows` exists in both, harmless while helper and callers stay together) |
| A test silently drops (cfg, misplaced brace) | Low | `verify` step 4 (static list one to one) and step 5 (cargo's list equals the static one) |
| A source scanner reads the new files (F4) | Known | D9 for mem; vocabulary greps clean; scanner tests in every check |
| rustfmt re-wraps the de-indented code | Certain | `verify` canonicalises both sides with the same rustfmt |
| Merge conflicts with in-flight branches | Item's own | F11: none visible from here; maintainer checks the host before merging; land when few hr runs are in flight |
| T3/T5 interfere in one checkout | Medium if parallel | T5 depends on T3 |
| The Gortex hook refuses the splitter command | Low | D11: stop and report |

## Acceptance (M1) — met (`a4ce0117`..`58d6f980`)

- [x] T1: unit tests and `selfcheck` on the seven files pass
- [x] T2–T5: `verify` passes for each file (canonical items equal, tests one to one, cargo list = static list), the moved
      tests pass, clippy and fmt clean on the crate, scanner tests pass
- [x] engine.rs, agent_worker.rs, mem.rs, store_worker.rs hold no inline test module; no new file over ≈2.6K lines
- [x] One commit per task, each body carrying its verify summary; no file outside the task's **Files** touched

## M3 — production code by area, every touched file to ≤ 3K lines

Planned at `bc0f9900f` (`hr/CLEAN-13`, HR_SANDBOX=1), after M1 landed. Line numbers below are at that commit; spans are
given by item and member **names**, which do not move. Order (maintainer): engine.rs, mem.rs, pg/write.rs,
agent_worker.rs, store_worker.rs; M2 follows M3.

## Open questions (M3)

None for the maintainer. Decisions a reader might want to revisit are recorded with their reason: M3-D3 (structs stay
where they are), M3-D6 (the `_impl` name and where docs go under delegation), M3-D9 (`pg/read.rs` left untouched),
M3-D12 (the scrubber pin moves from 4 sites to 5).

## Measurements (M3, HEAD `bc0f9900f`)

Measured with `split-rs.py outline` and a member outliner over `git show HEAD:<file>` (methods of each `impl`).

| File | Lines | What makes it big | Rest |
|---|---|---|---|
| `crates/htui-orch/src/engine.rs` | 13580 | `impl<'a, S, G, I, V, C, A, K> Engine<…>` L1163–12525 (**11363**, 215 methods: 23 `pub`, 1 `pub(crate)`, 191 private; 11 members open with a non-doc comment, 5 of them `// -- … ---` banners at L3469, L3900, L5221, L7633, L10338: M3-D5 carries each with its member, four coincide with T7 area starts) | use block, the engine's types and traits (L1–1162), private helpers and the `test-support` fakes (L12526–13580): 2217 |
| `crates/htui-core/src/store/mem.rs` | 17707 | 9 `impl State` blocks (`impl State` L2155–12043 **9889**, 288 methods; `#2` memory 723, `#3` permissions/relay 406, `#4` follow-ups 303, `#5` targets 919, `#6` index 182, `#7` indexer lease 63, `#8` activity 414, `#9` worker logs 123); `impl MemStore` 1516 (75 methods, 71 `pub`); `impl WriteStore for MemStore` 1702 (218 thin methods: each locks and calls `State`); `impl MemoryEdit` 200 | use block, types, `ReadStore` and four small trait impls: ≈1.29K |
| `crates/htui-store/src/pg/write.rs` | 17916 | `impl WriteStore for PgStore` L4170–16387 (**12218**, 218 methods, every one `async fn`: 25 > 100 lines, 91 of 41–100, 66 of 11–40, 36 ≤ 10) | free items L187–4168 (≈3980: 94 fns, 6 structs, 3 enums, 3 consts, 3 impls: locks, fences, link/document/memory/requirement/target/graph helpers), `impl PgStore` blocks (`#5` 758 holds `delete_workspace_once`, `#6` queue 393, three small), use block 165 (L21–185) |
| `crates/htui/src/agent_worker.rs` | 8716 | `impl AgentRuntime` L934–3856 (**2923**, 74 methods; `start` 357, `serve_request` 338, `bind_promoted` 205); free fns of the verbs: probes, installs, tool reads, auth, frames, chat (`run_chat` 448, `run_turn` 180) | use block, consts, types incl. `struct AgentRuntime` (151): L1–933 |
| `crates/htui/src/store_worker.rs` | 5942 | `enum StoreRequest` L179–2029 (**1851**, one enum) + `impl StoreRequest` 284; `enum StoreReply` 822; `try_serve` 501; `spawn_with_concepts` 706 | use block, consts, envelopes |
| `crates/htui-store/src/pg/read.rs` | 5392 | not touched (M3-D9) | |

## Facts (M3, checked)

- **G1 — The trait's shape.** `WriteStore` (`crates/htui-core/src/store/traits.rs:489`) is a native async trait:
  `#[allow(async_fn_in_trait)] pub trait WriteStore: ReadStore`, 256 `async fn` in `traits.rs`, no `#[async_trait]`,
  no `trait_variant`, no `impl Future` returns. `impl WriteStore for PgStore` has no generics, no attribute on any
  member, all 218 members `async fn` with an identifier per parameter (no `mut`, no pattern), no method generics.
  Probe (1.98.1, edition 2024, `cargo clippy -- -D warnings -W refining_impl_trait`): a member written
  `fn count(&self, events: &[u8], tag: &str) -> impl Future<Output = Result<usize, String>> { self.count_impl(events, tag) }`
  implements the trait's `async fn`, raises no lint (not `manual_async_fn`: the body is no `async` block; not
  `refining_impl_trait`: the bounds are the trait's), and a caller's `+ Send` still holds for the concrete store.
- **G2 — No textual hazards in the five files' production code.** No `macro_rules!`, `include!`/`include_str!`,
  `file!()`, `module_path!()`, `line!()`; one `#[path]` (agent_worker's `write_executable`, `#[cfg(test)]`, stays). No
  path-leading `self::`. `tracing` macros default their target to `module_path!()` (engine 59 sites, agent_worker 42,
  store_worker 23, write.rs 1): moved sites log as e.g. `htui_orch::engine::walk`; `logging/source.rs` matches by
  path-boundary prefix, so `Source` is unchanged, and no test or snapshot pins these targets. Path-leading `super::` in code: write.rs 22 lines (all `super::relay::…`), mem.rs
  1; engine/agent_worker/store_worker 0. Intra-doc links through `super::`/`self::`: 0 in all five. Lines with `pub(super)`:
  write.rs 26 (callers in sibling `pg` modules name them `super::write::…`), others 0.
- **G3 — Who names these modules from outside.** `pub mod engine` (`htui-orch/src/lib.rs:49`), `pub mod mem`
  (`htui-core/src/store/mod.rs:15`), `mod write` (`htui-store/src/pg/mod.rs:23`, private), `pub mod agent_worker`,
  `pub mod store_worker` (`htui/src/lib.rs:13,57`). External paths such as `htui::store_worker::StoreRequest`,
  `crate::agent_worker::{PROMOTE_STEP, Served}` (from `agent_worker/tests/`), `super::write::mint_in` (from `pg/*`) must
  stay valid: M3-D4's glob re-exports keep them.
- **G4 — Source scanners.**
  - `htui-core/tests/it/prompt_digest.rs` `the_engine_scrubs_the_record_with_the_scrubber_it_holds` (L1692) reads
    `engine.rs` alone, pins `to_value(self.parts.scrubber` at exactly 4 and fails any other `.to_value(` line. At HEAD
    the four are `engine.rs:6870` (`walk_live_step`), `8292` (`candidate_live`), `9097` (`part_live`), `10114`
    (`judge_sessions`); a fifth, `engine/capture.rs:393` (`run_end_turn`, MOD-44 M2 T8), was never scanned. M3 moves
    the four into `walk.rs`, `fanout.rs` (2) and `judge.rs`: M3-D12.
  - `htui-store/src/pg/read.rs:5306` `delete_workspace_live_literal_matches_run_status` reads
    `include_str!("write.rs")` for `async fn delete_workspace_once(` up to the first `"\n    }\n"`. That method is an
    inherent member (L16795–17003) of `impl PgStore#5` (L16765–17522), not a trait member: M3-D9 keeps it in `write.rs`.
  - `htui-core/src/store/conformance.rs` `every_cross_referenced_test_name_exists` reads `mem.rs` plus every `.rs` under
    `src/store/mem/` recursively (D9, `conformance.rs:59561`): production files moved there are read too, and more
    text only adds definitions. No change.
  - `htui-agent/tests/extensibility.rs`: production text was swept in full before and is the same text after; the
    path-keyed sweeps read `htui-agent/src/install/**`, `htui/src/ui/tabs/skills/tools.rs` and files whose stem is
    `bundle`/`readiness`/`bundle_ready` or that sit in a `bundle/` directory (L398–431). No new file below has such a
    stem or directory. `production_half` (L583) only cuts `"\n#[cfg(test)]\nmod tests {"`, which no new file holds.
  - `htui/tests/it/{no_hardcoded_keys,kit_chrome}.rs` (`token_scan`): every file under `crates/htui/src` minus test
    items; the moved production text had no hit in `agent_worker.rs`/`store_worker.rs`, so none in its new files.
  - `htui-core/tests/it/capture.rs:836,852` holds `"crates/htui-store/src/pg/write.rs"` as fixture data only.
    Prose that cites `write.rs`, `mem.rs`, `engine.rs` elsewhere (`pg_criteria.rs:525`, …) goes stale as on every
    edit (F2 rule): not chased.
- **G5 — `.sqlx`.** `.cargo/config.toml` sets `SQLX_OFFLINE = "true"`: every build reads `crates/htui-store/.sqlx/`,
  keyed on the literal query text, so a build after the move proves each moved `query!` still finds its entry. No move
  in M3 re-indents a raw string (members keep their 4-space indent, top-level items their column 0).
- **G6 — Lints that bear on visibility.** Workspace: `unused_qualifications` (warn), `missing_debug_implementations`,
  clippy `all` (no pedantic, so no `wildcard_imports`/`module_name_repetitions`), rustdoc `broken_intra_doc_links`,
  `private_intra_doc_links`, `redundant_explicit_links` (deny). A `pub(super)` member in `engine::walk` reaches exactly
  what a private member of `engine` reached (`engine` and its descendants), so no `private_interfaces` change.
- **G7 — Names checked (D7).** `split --dry-run` with each area name below passed the splitter's collision check on
  its file; `spawn` (a fn of `store_worker`) and `gate` (`gate::` in `engine.rs`) were refused, hence `lifecycle`.
- **G8 — Stack.** No move adds or wraps a future: inherent members keep their `async fn` bodies; delegates are plain
  `fn`s returning the body's future unawaited (G1), so the awaited future and every poll frame are the ones of today;
  the delegate's own frame lives only while it builds the future. F9 still holds (opt-level 0 inlines nothing across
  modules, a move changes no frame).

## Verified claims (M3 fact-check, 2026-11-27, against `bc0f9900f`)

| Claim | Verdict | Evidence |
|---|---|---|
| Line counts and block spans/member counts (Measurements) | TRUE | `git grep -c ''`; the splitter's lexer over `git show HEAD:` |
| `impl Engine` has no section comments | FALSE → amended | 11 members lead with a comment, 5 banners |
| write.rs member size buckets | FALSE → amended | 25 / 91 / 66 / 36 = 218 |
| write.rs use block 167 | PARTLY → amended | 165 (L21–185) |
| T7, T8, T10, T11 areas: spans exact, contiguous, cover every member once, every file ≤ 3K | TRUE | largest `engine::walk` ≈ 2.43K; parents 2.34K / 1.27K / 2.06K / 1.44K |
| T9 areas and free-item ranges | TRUE | 98 free fns placed; children ≤ 1.84K |
| T9 199 delegates + 19 whole | FALSE → amended | 198 + 20 (`open_permissions` in no span); write.rs ≈ 2.14K |
| G1 trait shape and `PgStore` member shape | TRUE | `traits.rs:488-489`; 218 `async fn`, ident params only, ≤ 6 params |
| G1 delegate probe (clippy `-D warnings -W refining_impl_trait`, `+ Send` caller) | TRUE | `/tmp/f13/p1` |
| Globs: `pub use child::*` over `pub(super)`/`pub` items, private glob seen by siblings, child `impl super::S` reads private fields, `pub(super) use` over `pub(in crate::pg)` | TRUE | `/tmp/f13/p1..p3`, clean under `-D warnings` |
| No `fn *_impl` exists in the four crates | TRUE | search |
| G2 textual hazards | PARTLY → amended | `tracing` default targets follow `module_path!()`; no pin |
| G3 module declarations | TRUE | lines as stated |
| G4 scrubber sites and areas; fifth site `capture.rs:393` | TRUE | `prompt_digest.rs:1692-1704` |
| G4 `impl PgStore#5` span | PARTLY → amended | block L16765–17522, method L16795–17003 |
| G4 mem scanner recursive; extensibility path rules; token scanners | TRUE | `conformance.rs:59561`; `extensibility.rs:398-431,583` |
| G5 `SQLX_OFFLINE`, G6 lints | TRUE | `.cargo/config.toml`; root `Cargo.toml` |
| G7 area names pass `check_topic`; no child file exists | TRUE | all 40 names checked |
| T9 glob `pub(super) use` for every area | FALSE → amended | `hierarchy` holds `pub(crate)` items → `pub(crate) use` |
| `StepLock` is a struct | FALSE → amended | an enum: moves |
| Task independence | PARTLY → amended | Files disjoint; T7 and T8 share the `htui-core` crate (test file vs `src`) |
| T6 context windows name `cmd_split`, `check_bare_uses`, `_reexported`, `verify_file` | TRUE | L1352, L1944, L1935, L1988 |

## M3 shared decisions

M1's D1 (the tool), D7 (names), D10 (commit shape) and D11 (when the hook refuses) still apply. M3-D7 extends D6;
M3-D8 replaces D8 for M3.

- **M3-D1 — Scope and cap.** The five source files above, their new children, and `prompt_digest.rs` (2019 lines, one
  test edited). Every touched file ends at ≤ 3K lines; the tables aim at ≤ ~2.6K. Children are only **new** files
  (`verify` reads a file that exists at the base as opaque, so nothing is appended to `engine/target.rs` or
  `mem/bundle.rs`).
- **M3-D2 — Visibility moves with its scope (`--vis`).** An item or member moved from module `M` into its new child
  `M::area` keeps the set of modules that can see it: no vis → `pub(super)`; `pub(self)` → `pub(super)`;
  `pub(super)` → `pub(in crate::<path of M's parent>)` when the file's module path is derivable from `src/…`, else
  `pub(in super::super)`; `pub(in super::x)` follows D6 (`pub(in super::super::x)`); `pub`, `pub(crate)` and
  `pub(in crate::…)` stay. Trait-impl members carry no vis and get none. Struct fields never change (M3-D3).
- **M3-D3 — What moves.** Fns, consts, statics, type aliases, enums, traits, impl blocks and impl members. Structs and
  unions **stay** in the parent, and so do impl blocks whose self type is a struct/union of the same file, unless the
  command names that impl with `--item` (a struct/union never moves): moving a struct means rewriting the visibility
  of private fields that the parent and siblings read, and the cap is met without it. `use`, `mod`, `macro_rules!`,
  macro-call items and `extern` blocks stay as in M1.
- **M3-D4 — How the parent still sees moved items.** The parent gains `mod area;` after its last `mod x;` that carries
  no `#[cfg(test)]` (else before its trailing group of `mod x;` lines, else at the end), and, when free items moved,
  `<vis> use area::*;` on the next line, `<vis>` the widest scope of a moved free item as seen from the parent: `pub`,
  `pub(crate)`, `pub(super)`/`pub(in …)`, or none (a private glob). A glob re-exports each item at its own, narrower
  scope where that is narrower, so external paths (`htui::store_worker::StoreRequest`, `super::write::mint_in`) and the
  bare names of the parent's code and of its other children (`use super::*;`) resolve as before. Moving only impl
  blocks or members adds no glob. Each child starts with one `//!` line and `use super::*;` (D4).
- **M3-D5 — Inherent impl split.** Members of an inherent `impl` move into a new block of the child built from the
  original's non-doc outer attributes and its header bytes (`impl<'a, S, …> Engine<'a, …>` and its `where` clause,
  verbatim); `--append` merges into the child's block with the identical header. The original block keeps its docs and
  the members not moved; selecting every member moves the block whole. Members keep their 4-space indentation, their
  docs, attributes and leading section comments.
- **M3-D6 — Trait impls: whole, or delegated.** A trait impl that fits a child moves whole (`impl WriteStore for
  MemStore`, 1702 lines). `impl WriteStore for PgStore` (12.2K) cannot, so `delegate` moves each selected member's
  whole text (docs and attributes with it) into an inherent `impl PgStore` block of the child as
  `pub(super) async fn <name>_impl(<params>) -> R { <body> }` and leaves in the trait impl the generated
  `fn <name>(<params>) -> impl Future<Output = R> { self.<name>_impl(<args>) }` (no docs, no `async`, no `.await`:
  G1, G8). A member no longer than its delegate plus two lines stays whole (19 of 218 by size; T9 keeps 20 whole, see there). Derived names are refused
  when any `.rs` under the crate's `src/` already defines `fn <name>_impl`. Docs go with the body because 199 delegates
  with docs would not fit the cap; the cost is that the impl-specific docs leave `PgStore`'s public rustdoc (the
  trait's docs show instead) and are checked under `--document-private-items` (T9).
- **M3-D7 — Paths (D6 extended).** Moving down, a path-leading `super` gains one `super::` and a path-leading `self`
  becomes `super` (G2: none today), in code tokens only; doc text is never rewritten. G2's zero `super::`/`self::` doc
  links, `Self::` meaning the same type in every new block, and bare-name links resolving through `use super::*;` and
  M3-D4's globs are why no doc link changes meaning; `cargo doc -p <pkg> --all-features --no-deps` in every check is
  the proof.
- **M3-D8 — The proof (every source task).** Before the commit,
  `python3 -I scripts/split-rs.py verify --base HEAD --crate <pkg> <file>` passes: the canonical items **and impl
  members** (rustfmt'd, `super`/`self` chains resolved, vis stripped) are the same multiset per module, modulo one
  inserted module; each item's effective visibility scope is unchanged (M3-D2); every delegate equals the delegate the
  shared generator makes from its body's signature, and each body renamed back equals the member it came from; every
  moved free item wider than the parent's private scope is re-exported by a glob at least that wide; impl blocks the
  base had keep their docs and attributes; new blocks carry no docs and a header the base had (or the delegation's
  derived header); `use` lines change only by M3-D4 globs; tests one to one and cargo's list equal. Then the crate
  builds, its tests pass under nextest, clippy (with and without `--all-features`, plus `--lib --tests`) and
  `cargo fmt --check` are clean, and `cargo doc` passes. The verify summary goes in the commit body. At close,
  `verify` against the default base (`git merge-base HEAD main`) proves M1 and M3 together per file.
- **M3-D9 — `pg/read.rs` stays untouched.** Its scanner (G4) reads `write.rs` for `delete_workspace_once`, an inherent
  member that T9 does not move (the other seven members of `impl PgStore#5` do). So read.rs (5.4K) is not a touched
  file and the cap does not reach it; no scanner edit, no read.rs split. Moving the scanner test elsewhere was weighed
  and rejected: that edits read.rs too.
- **M3-D10 — Hand edits.** Only `use`/`mod` lines (dropping a glob the compiler calls unused, a `use` a new child needs,
  admitted by `verify --allow-use`) and M3-D12's test. No body, signature or visibility is typed by hand; a compile
  error that needs one stops the command sequence: undo that step (`git checkout -- <files>`) and leave the item where
  it was, noting it in the commit body.
- **M3-D11 — Base, commits, order.** One source file per commit, `refactor(<crate>): CLEAN-13 M3 T<n> <file> by area
  into <stem>/`; the body lists each area with its member/item counts and the verify summary. T6 → T7 → T8 → T9 → T10 →
  T11 serially in one checkout (each check builds the crates below it). After T6, T7, T8, T9 and (T10 → T11) touch
  disjoint files (T7 and T8 both touch `htui-core`: a test file and `src`, safe in separate worktrees) and may run as lanes in separate worktrees (~10G `target/` each).
- **M3-D12 — The scrubber pin reads `engine/**`.** In `prompt_digest.rs`
  `the_engine_scrubs_the_record_with_the_scrubber_it_holds`: the source becomes `src/engine.rs` plus every `.rs` under
  `src/engine/` except the `tests/` subtree, recursive, sorted (as D9 reads `mem/`), each line reported as
  `<relative path>:<line>`; the count becomes **5** (the fifth is `capture.rs`'s run-end turn, unscanned until now),
  and the comment and message say five sites and where they are. Nothing else in that file changes.
- **M3-D13 — Area names.** By what the code does, checked by the splitter (D7, G7) and against G4's stems. The tables
  are the proposal: the implementer may merge two areas or move an item to a neighbour while every file stays under
  the cap; a renamed area keeps the tables' spans.

## Patterns to mirror (M3)

| Category | Source | Pattern |
|---|---|---|
| A child holding methods of its parent's type | `crates/htui-orch/src/engine/components.rs:1-60`, `engine/capture.rs:141`, `engine/target.rs:216` | `//!` line, `impl<S, G, I, V, C, A, K> Engine<'_, …> where …` block, members `pub(super)`; M3 children use `use super::*;` instead of the explicit list (D4) |
| Executor-generic Pg helpers called from siblings | `crates/htui-store/src/pg/write.rs:2348` (`mint_in`, `pub(super)`) | callers `super::write::mint_in`; kept valid by the M3-D4 glob |
| Splitter command and test style | `scripts/split-rs.py` `cmd_split` L1352, `tests/hr/test_split_rs.py` | refusal = `SplitError` with `file:line`, nothing written; fixtures as Python strings in a temp dir |

## Tasks (M3)

T6 is the foundation (splitter); T7–T11 each own one source file. Depends: T7, T8, T9, T10 on T6; T11 on T6 and T10
(both rebuild `htui`'s lib and its test binary; a half-done T10 fails T11's checks, as T3/T5 in M1).

### T6 — `scripts/split-rs.py`: impl members, visibility, delegation, and their proof (foundation)

- **Files**: `scripts/split-rs.py`, `tests/hr/test_split_rs.py`.
- **Depends on**: none.
- **New and changed commands** (each refuses with `file:line` and writes nothing when anything is off; `--dry-run`
  prints the writes; files written whole, then renamed):
  - `outline FILE --impl IMPL` — the members of one impl block of FILE (inherent or trait), one line each as `outline`
    prints items (`L<a>-<b> fn name [pub(super)] [cfg(...)]`), plus the block's header and member count. `IMPL` is the
    name `outline` prints (`impl State#2`, `impl WriteStore for PgStore`) or `L<first>` (the block's first line).
  - `split FILE --into AREA … --vis` — production mode (M3-D2–D4): visible items in a `--span` move too; struct/union
    items, impls of a struct/union of FILE (unless `--item`), `use`, `mod`, `macro_rules!`, macro calls and `extern`
    stay and are listed as kept; `--item` of a struct/union is refused. Each moved item gets M3-D2's vis rewrite (the
    item's own vis; for a moved inherent impl, each member's); a moved trait impl is copied as is. The parent gets the
    `mod` line and the glob line of M3-D4. Without `--vis`, `split` behaves as in M1.
  - `split FILE --into AREA --impl IMPL (--span FIRST..LAST)… (--item NAME)… [--append]` — spans and items name members
    of the inherent block IMPL; they move by M3-D5 with M3-D2's rewrite (implied) and D6/M3-D7 on their code. Every
    member selected → the block moves whole. Refuses a trait impl ("use `delegate`, or move it whole with `--item`").
  - `delegate FILE --impl IMPL --into AREA (--span FIRST..LAST)… (--item NAME)… [--suffix _impl] [--append] [--doc TEXT]`
    — M3-D6 for a trait impl. A member's signature is read from tokens: qualifiers, name, generics, the parameter list
    split at depth-0 commas (angle brackets counted, `->`/`=>` not closing one), the return type up to `where`/`{`.
    Parameters must be `self` receivers or `ident: T`/`mut ident: T` (`mut` is dropped in the delegate only). The
    child block's header is IMPL's with `Trait for ` removed and its non-doc outer attributes. An `async fn` member's
    delegate is `fn name(<params>) -> impl Future<Output = R> { self.name_impl(<args>) }` (`R` = `()` with no return
    type; `Self::name_impl(…)` without a receiver); a plain `fn` gets `fn name(<params>) -> R { self.name_impl(<args>) }`.
    Members not longer than their delegate plus two lines stay whole and are listed as kept. Refuses: a generic impl
    (`impl<…>`), a member that is not a `fn` or carries a `#[cfg]`, `unsafe`/`const`/`extern` fns, a pattern parameter,
    a derived name already defined in any `.rs` under the crate's `src/`. The generator is one function that `verify`
    calls too.
  - D6 change (M3-D7): moving down also rewrites a path-leading `self` to `super`; `hoist` stays its inverse.
  - `verify` (M3-D8): (a) every member of an impl block is a leaf, keyed by the block's canonical header (non-doc
    attributes included) and canonicalised inside a wrapper block (`impl __Frame { … }`, the same on both sides, so
    rustfmt sees a method); blocks the base had keep their docs/attributes and stay non-empty; blocks new in a child
    carry no docs and a header the base had, or the derived header of a delegated trait impl; (b) a leaf's
    visibility is stripped before rustfmt and compared as its effective scope (private/`pub(self)` → its module,
    `pub(super)` → the parent, `pub(in p)` resolved, `pub(crate)`, `pub`; trait members: the trait's); (c) a trait
    member of the after side that equals the generator's delegate for an inherent member `<name><suffix>` of the
    derived block pairs with it: the body, renamed back and with `pub(super)` dropped, must equal the base's member
    (the summary counts "delegated N"); (d) an existing module may gain `[vis] use <new child>::*;`; every moved free
    item whose scope is wider than its parent's private scope needs a glob at least that wide, and
    `check_bare_uses`/`_reexported` accept vis-prefixed globs; (e) the summary lists members moved per file.
  - `selfcheck` also parses every impl body of each file into members and re-joins it byte for byte.
- **Tests first** (`tests/hr/test_split_rs.py`, fixtures as strings in a temp dir):
  - outline `--impl`: members with docs, `#[cfg]`, a section comment attached to the next member; `L<first>` and
    `#2` selection; a trait impl's members;
  - `split --vis`: private fn → `pub(super)`; `pub(super)` → `pub(in crate::a)` (fixture under `src/a/b.rs`) and
    `pub(in super::super)` (no `src/`); `pub`, `pub(crate)`, `pub(in crate::x)` unchanged; a struct and its
    `impl Debug` in a span kept and listed, `--item` of a struct refused, `--item` of its inherent impl moves it with
    member vis rewritten; glob line vis `pub` / `pub(crate)` / private / none (impls only); `mod` line after the last
    non-test `mod`, before a trailing `#[cfg(test)] mod tests;`;
  - `split --impl`: members into a new block with a multi-line `where` clause and the impl's `#[cfg]` copied;
    `--append` merges into the same-header block; all members → whole block (docs kept); trait impl refused;
    `super::x` → `super::super::x` and `self::y` → `super::y` in a member, untouched in strings/comments;
  - `delegate`: an `async fn` with `&self`, `&[T]` and `Option<HashMap<K, V>>` parameters → the exact delegate text
    and `pub(super) async fn name_impl` carrying the docs; no return type → `Output = ()`; a sync member; `mut x` dropped
    in the delegate only; a short member kept whole; refusals (pattern parameter, `#[cfg]` member, generic impl,
    existing `name_impl`, non-fn member);
  - `verify` passes on: an inherent split, a whole trait-impl move, a delegation, a `--vis` move with its glob, all
    after `rustfmt`; **fails** on: one changed token in a moved member, a widened vis (`pub(crate)` for `pub(super)`),
    a hand-edited delegate (`.await` added, two arguments swapped), a body renamed to another name, a missing glob for a
    `pub` item, a member moved into a block with another `#[cfg]`, a new block with docs;
  - end to end (skipped without `cargo`): a temp crate (no dependencies, `--offline`, edition 2024) with an async
    trait (`#[allow(async_fn_in_trait)]`), a store struct with an inherent impl of private methods, a trait impl, a
    `pub` fn and a private fn: `delegate` + `split --impl` + `split --vis`, `cargo fmt`, `cargo clippy -- -D warnings`,
    `cargo test` and `verify --base <commit> --crate <it>` all pass.
- **Check** (not cargo: run these by hand; task-check runs only the backticked `cargo` spans):
  `python3 -I -B -m unittest discover -s tests/hr -p 'test_split_rs.py'`;
  `python3 -I scripts/split-rs.py selfcheck crates/htui-orch/src/engine.rs crates/htui-core/src/store/mem.rs crates/htui-store/src/pg/write.rs crates/htui/src/agent_worker.rs crates/htui/src/store_worker.rs`;
  `python3 -I scripts/split-rs.py outline crates/htui-orch/src/engine.rs --impl L1163` (215 members);
  `python3 -I scripts/split-rs.py delegate crates/htui-store/src/pg/write.rs --impl 'impl WriteStore for PgStore' --into memory --span create_memory_entry..memory_showings --dry-run`
  (prints the delegates and bodies of its 13 members, writes nothing).
- **Verifier**: yes (foundation: T7–T11 trust its proof).

```context
scripts/split-rs.py :: L1-30, L1117-1215, L1352-1430, L1600-1625, L1626-1706, L1895-1987, L1988-2100
tests/hr/test_split_rs.py :: L1-80
crates/htui-orch/src/engine/components.rs :: L1-45
```

### T7 — `engine.rs`: `impl Engine` by area into `engine/`; the scrubber pin reads `engine/**`

- **Files**: `crates/htui-orch/src/engine.rs`; `crates/htui-orch/src/engine/` (new: `commands.rs`, `sweep.rs`,
  `walk.rs`, `fanout.rs`, `judge.rs`, `step_session.rs`); `crates/htui-core/tests/it/prompt_digest.rs` (M3-D12 only).
- **Depends on**: T6.
- **Areas** (members of `impl<'a, S, G, I, V, C, A, K> Engine<'a, S, G, I, V, C, A, K>`, the block at L1163; lines at
  `bc0f9900f`; each child adds ≈15 lines of `//!`, `use super::*;` and the block's header):

  | Area | Members (first .. last) | What | Lines |
  |---|---|---|---|
  | `commands` | `enqueue` .. `settle_stop` | enqueue and claim, refusals, gate answers, retries, fan-out selection, promotion, openings, accept/unblock, close-out, cancel | 1279–3467 ≈ 2.2K |
  | `sweep` | `walk_leased` .. `park_interrupted` | leases, the sweep, close-out preview, landing, crash recovery | 3469–5219 ≈ 1.77K |
  | `walk` | `run_to_rest` .. `fail_hard` | the walk: cursor, subgraph children, resume, admission, a live step and session, integrate, verify | 5221–7631 ≈ 2.43K |
  | `fanout` | `drive_group` .. `fail_part` | fan-out groups and candidates, planner parts | 7633–9364 ≈ 1.75K |
  | `judge` | `select_stage` .. `refuse_judge_secrets` | selection and the judge | 9366–10336 ≈ 0.99K |
  | `step_session` | `reconcile_done_step` .. `project_settings` | a step's settle and cleanup, prompt assembly, phase specs, sessions, env files, `drive_once`, row lookups | 10338–12524 ≈ 2.2K |

  **Stays in `engine.rs`**: `new`, `with_runnable_kinds`, `session_control`, `cancel_read`, `dispatch` (L1173–1277) and
  everything outside the block: ≈ 2.35K.
- **Approach** (repo root, `S="python3 -I scripts/split-rs.py"`): `$S outline crates/htui-orch/src/engine.rs --impl L1163`;
  then per area `$S split crates/htui-orch/src/engine.rs --into <area> --impl L1163 --span <first>..<last> --doc "…"`
  (members only: no glob line, M3-D4); `cargo check -p htui-orch --all-features --tests`; M3-D12's edit;
  `cargo fmt -p htui-orch -p htui-core`; the checks; `$S verify --base HEAD --crate htui-orch crates/htui-orch/src/engine.rs`.
- **Stack watch** (G8: none expected). If a check overflows, compare against the base alone before blaming the move:
  `conformance::tests::every_case_name_dispatches` (`RUST_MIN_STACK` bisect, memory note), the engine walk tests
  (`engine::tests::phase_walk::`, `engine::tests::subgraph_walk::`, `engine::tests::resume::`), and htui's
  `runs_pg::`, `worker_pg::`, `chat::` (`cargo nextest run -p htui --all-features -E 'binary(it) and test(/^(runs_pg|worker_pg|chat)::/)'`),
  which walk the engine under the worker runtime.
- **Check**: `python3 -I scripts/split-rs.py verify --base HEAD --crate htui-orch crates/htui-orch/src/engine.rs` (by hand);
  `cargo nextest run -p htui-orch --all-features`;
  `cargo clippy -p htui-orch --all-features --lib --tests -- -D warnings`;
  `cargo doc -p htui-orch --all-features --no-deps`;
  `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^prompt_digest::/)'` (M3-D12);
  `cargo test -p htui-agent --all-features --test extensibility` (G4).

```context
crates/htui-orch/src/engine.rs :: L920-940, L1160-1215, L12515-12530
crates/htui-orch/src/engine/components.rs :: L30-45
crates/htui-core/tests/it/prompt_digest.rs :: the_engine_scrubs_the_record_with_the_scrubber_it_holds
```

### T8 — `mem.rs`: `MemStore`'s and `State`'s impls by area into `mem/`

- **Files**: `crates/htui-core/src/store/mem.rs`; `crates/htui-core/src/store/mem/` (new: `handle.rs`, `write_store.rs`,
  `items.rs`, `hierarchy.rs`, `catalogue.rs`, `reach.rs`, `runs.rs`, `landing.rs`, `requirements.rs`, `memory.rs`,
  `relay.rs`, `targets.rs`, `index_activity.rs`).
- **Depends on**: T6.
- **Areas** (lines at `bc0f9900f`):

  | Area | What moves | What | Lines |
  |---|---|---|---|
  | `handle` | `impl MemStore` whole (`--item`; `read`, `write`, `now`, `check_fault` become `pub(super)`) | constructors, the fixture readers, the inherent reads, the queue, the test seams | 638–2153 ≈ 1.52K |
  | `write_store` | `impl WriteStore for MemStore` whole | the 218 trait members (each locks and calls `State`) | 15014–16715 ≈ 1.71K |
  | `items` | `impl State` members `batch_spend` .. `finish_chat_run` | reads, item writes, step events, agents, boxes, chat runs | 2156–3746 ≈ 1.6K |
  | `hierarchy` | members `phase` .. `append_prompt_template` | workspaces, projects, repos, item kinds, graphs, phases, templates | 3748–5571 ≈ 1.83K |
  | `catalogue` | members `skill_rows` .. `set_box_probe_spec` | skills, MCP servers, commands, env presets, personas, settings, box probe spec | 5572–6869 ≈ 1.3K |
  | `reach` | members `workspace_graphs` .. `remove_project` | workspace graphs, reach, workspace and project deletes | 6870–7685 ≈ 0.82K |
  | `runs` | members `require_run` .. `command_runs` | graph runs: create, claim, leases, stop/resume, children, steps, plans, commands | 7686–9943 ≈ 2.27K |
  | `landing` | members `document_id_taken` .. `resolve_graph_by_id` | documents, promote/park/fail/finish, integrations, collects, close-out, links, notes | 9945–11107 ≈ 1.17K |
  | `requirements` | members `requirement_area_rows` .. `reconfirm` (the last ones: the block moves whole) | requirements, citations, document links | 11109–12043 ≈ 0.94K |
  | `memory` | `impl MemoryEdit` (`--item`) and `impl State#2` | memory entries: edits, revisions, showings, run memory | 12158–13081 ≈ 0.93K |
  | `relay` | `impl State#3`, `impl State#4` | permissions, relay view, commands to cancel, follow-ups | 13157–13866 ≈ 0.71K |
  | `targets` | `impl State#5` | targets, child boxes, remote binds, liveness | 13868–14786 ≈ 0.92K |
  | `index_activity` | `impl State#6` .. `#9` | index feed, indexer lease, activity, worker logs | 16864–17704 ≈ 0.79K |

  **Stays in `mem.rs`**: the use block, `MemClock`, `MemStore`, `MemFault`, `State` and every other struct/enum,
  the free fns (`binding_applies` .. `level_target_refusal`), `impl ReadStore for MemStore` and the four small trait
  impls: ≈ 1.3K.
- **Approach**: whole blocks first, **from the end of the file** (a `#N` name renumbers only the blocks after one that
  left; one `split` call resolves all its `--item`s on the same parse): `index_activity` (`--item 'impl State#6'` …
  `'impl State#9'`), `write_store`, `targets` (`#5`), `relay` (`#3`, `#4`), `memory` (`impl MemoryEdit`, `#2`), each
  `$S split crates/htui-core/src/store/mem.rs --into <area> --vis --item …`; then the member areas with
  `--impl 'impl State' --span <first>..<last>` (`requirements` last: it empties the block); then `handle`
  (`--vis --item 'impl MemStore'`). Re-run `outline` when a name is in doubt. Then `cargo check -p htui-core
  --all-features --tests`, `cargo fmt -p htui-core`, the checks, verify.
- **Stack watch**: `mem_store` conformance (`htui-core` `it`) runs every store case on `MemStore`; G8 applies (moves only).
- **Check**: `python3 -I scripts/split-rs.py verify --base HEAD --crate htui-core crates/htui-core/src/store/mem.rs` (by hand);
  `cargo nextest run -p htui-core --all-features`;
  `cargo clippy -p htui-core --all-features --lib --tests -- -D warnings`;
  `cargo doc -p htui-core --all-features --no-deps`;
  `cargo test -p htui-agent --all-features --test extensibility` (G4).

```context
crates/htui-core/src/store/mem.rs :: L196-260, L2150-2160, L14786-14790, L17700-17707
crates/htui-core/src/store/conformance.rs :: L59559-59585
```

### T9 — `pg/write.rs`: `impl WriteStore for PgStore` delegated by area into `pg/write/`

- **Files**: `crates/htui-store/src/pg/write.rs`; `crates/htui-store/src/pg/write/` (new: `items_agents.rs`,
  `targets.rs`, `hierarchy.rs`, `graphs.rs`, `catalogue.rs`, `settings.rs`, `runs.rs`, `steps.rs`, `landing.rs`,
  `requirements.rs`, `links_commands.rs`, `memory.rs`).
- **Depends on**: T6.
- **Areas** (trait members by `delegate`; free items and inherent `impl PgStore` members by `split --vis` /
  `split --impl`; lines at `bc0f9900f`):

  | Area | Trait members (`delegate`) | Free items / inherent members (`split`) | Lines ≈ |
  |---|---|---|---|
  | `items_agents` | `mint_item` .. `boxes`; `start_chat_run` .. `set_step_prompt` | `mint_on`; `impl PgStore` (`mint_refusal`); `impl PgStore#2`; `#5`'s `stored_agent`, `revision` | 1.2K |
  | `targets` | `edit_box` .. `record_target_probe` | `target_write_refused` .. `target_name_held` | 1.66K |
  | `hierarchy` | `create_workspace` .. `delete_item_kind`; `delete_reach` .. `delete_project` | `kind_not_in_project` .. `release_repo_references`; `lock_activity_sources` .. `project_reach`; `seed_project`; `#5`'s `delete_project_once`, `kind_guard_refusal`, `workspace_prefix_holder` | 1.8K |
  | `graphs` | `create_step_graph` .. `graph_body` | `phase_fk_refused` .. `insert_part` | 1.55K |
  | `catalogue` | `append_prompt_template` .. `project_types` | `mcp_name_taken` .. `persona_insert_refused`; `persona_json` .. `skill_version_miss` | 1.54K |
  | `settings` | `set_setting` .. `clear_queue_setting` | `impl PgStore#3` (Qdrant URL), `#4` (queue setting reads), `#6` (the queue, `pub`) | 1.1K |
  | `runs` | `create_run` .. `pending_stops` | `slot_full`, `cancel_parked_run` | 1.85K |
  | `steps` | `create_step` .. `command_runs` | `step_exists` .. `collect_fence` (`StepLock`, an enum, moves; `RunCollectRow` and its impl stay, M3-D3); `run_plan_insert_refused` | 1.42K |
  | `landing` | `write_document` .. `add_note` | `finish_run_on`, `write_integrations`; `#5`'s `close_out_accepted_once`, `close_out_on` | 1.56K |
  | `requirements` | `set_requirement_spec` .. `reconfirm` (the thin permission/relay/follow-up members after it stay whole) | `mint_in` .. `revise_in` (`RequirementEdit` stays) | 0.8K |
  | `links_commands` | `write_step_document` .. `command_log_of_run` | `link_reaches` .. `insert_document` (`DocOwner`, `StepScope` stay) | 1.45K |
  | `memory` | `create_memory_entry` .. `memory_showings` | `MemoryTouch` .. `tally_memory_usage` (`impl MemoryEdit` by `--item`; `MemoryEdit`, `CaptureFacts` stay); `revise_memory_entry`, `revise_memory_entry_on` | 1.35K |

  **Stays in `write.rs`**: the `//!` docs and use block (≈186), the structs, the shared consts and
  `rows`/`begin_repeatable_read`/`is_serialization_failure`/`concurrent_write`, `impl PgStore#5` holding only
  `delete_workspace_once` (M3-D9), and the trait impl: 198 delegates plus 20 members kept whole (≈1.5K) — ≈ 2.14K. The 20: the 4 short members inside spans (`default_target`, `workspace_projects`, `workspace_box_paths`, `usable_graphs`), the 15 after `reconfirm` (`open_permission` .. `close_dropped_follow_ups`) and `open_permissions` (L15696), which sits in no span.
  The `pub(super)` helpers (`mint_in`, `revise_in`, `upsert_link`, `step_scope`, …) become `pub(in crate::pg)` and
  the glob width M3-D4 computes keeps `super::write::…` valid for `pg/*` (G3): `pub(crate) use hierarchy::*;` (`scope_row_id`, `insert_scope_row` are `pub(crate)`, used at `pg/read.rs:1385`, `pg/mod.rs:605`), `pub(super) use` for `items_agents`, `graphs`, `catalogue`, `requirements`, `links_commands`, a private glob or none for the rest; D6 turns their
  `super::relay::…` into `super::super::relay::…`.
- **Approach**: per area: `$S delegate crates/htui-store/src/pg/write.rs --impl 'impl WriteStore for PgStore' --into <area> --span <first>..<last> --doc "…"`
  (it creates the child with its `impl PgStore` block), then `$S split … --into <area> --vis --append --span …`
  for the free items and `$S split … --into <area> --append --impl <block> --item …` for inherent members (the
  `impl PgStore` blocks by `L<first>` from a fresh `outline`; whole blocks `#6`, `#4`, `#3`, `#2`, `impl PgStore` with
  `--vis --item`). `cargo check -p htui-store --all-features --tests` (offline `.sqlx`, G5), `cargo fmt -p htui-store`,
  the checks, verify. The Postgres suites need `HTUI_TEST_DATABASE_URL` (sandbox: its Postgres 18; host:
  `set -a; . ./.env; set +a`); without it they return early and prove nothing.
- **Stack watch**: `pg_conformance` shards; shard 3 overflows on `main` since 2026-11 in
  `every_graph_write_bumps_revision` (memory note): run `cargo nextest run -p htui-store --all-features --no-capture --retries 0 -E 'test(=pg_conformance::pg_store_conformance_shard_3)'`
  on the base alone before blaming T9. G1/G8: the delegate adds no awaited layer.
- **Check**: `python3 -I scripts/split-rs.py verify --base HEAD --crate htui-store crates/htui-store/src/pg/write.rs` (by hand);
  `cargo nextest run -p htui-store --all-features` (incl. the lib's `pg::read::tests::delete_workspace_live_literal_matches_run_status`, M3-D9);
  `cargo clippy -p htui-store --all-features --lib --tests -- -D warnings`;
  `cargo doc -p htui-store --all-features --no-deps`;
  `cargo doc -p htui-store --all-features --no-deps --document-private-items` (the moved trait docs, M3-D6; bar: no
  warning in a file T9 created or changed);
  `cargo test -p htui-agent --all-features --test extensibility` (G4).

```context
crates/htui-store/src/pg/write.rs :: L1-30, L4165-4200, L16760-16800
crates/htui-store/src/pg/read.rs :: delete_workspace_live_literal_matches_run_status
crates/htui-core/src/store/traits.rs :: L480-495
```

### T10 — `agent_worker.rs`: `impl AgentRuntime` and the verbs by area into `agent_worker/`

- **Files**: `crates/htui/src/agent_worker.rs`; `crates/htui/src/agent_worker/` (new: `serve.rs`, `verbs.rs`, `chat.rs`,
  `probes.rs`, `installs.rs`, `delivery.rs`).
- **Depends on**: T6.
- **Areas** (lines at `bc0f9900f`; structs and their `Debug` impls stay, M3-D3):

  | Area | What moves | What | Lines ≈ |
  |---|---|---|---|
  | `serve` | `impl AgentRuntime` members `bind_promoted` .. `shutdown` | promoted steps, `serve`/`serve_request`, the sweep of finished tasks, shutdown | 0.71K |
  | `verbs` | members `probe` .. `command` | the request verbs: probes, tool paths, preview, provider/scope checks, installs, target installs, auth, tool versions, readiness, catalogue, components | 1.37K |
  | `chat` | member `start`; free `chat_policy` .. `PROMOTE_STEP`; `TurnEnd` .. `failed` | chat bindings and modes, `run_chat`, `run_turn`, records, follow-up frames | 1.62K |
  | `probes` | free `project_caps_for` .. `run_reprobe` | agent, box and target probes, reprobe claims | 0.96K |
  | `installs` | free `refuse_tool_paths` .. `run_tool_install`; `--item` `impl ToolRead`, `impl Drop for ToolRead`, `impl ReadyRead`, `impl Drop for ReadyRead` | tool paths, plans, installs, target installs, tool plan, catalogue update, tool versions, bundle readiness | 1.5K |
  | `delivery` | free `AuthArgs` .. `panic_text`; `--item` `impl Stream`, `impl Frames`, `impl Answer`, `impl Frames#2` | the login flow and the frame stream a reply address hears, `*_failed` replies | 0.75K |

  **Stays in `agent_worker.rs`**: L1–933 (use block, consts, types, `struct AgentRuntime`, `impl Background`),
  `impl AgentRuntime`'s `new` .. `attach_promoted`, the structs of the verbs with their `Debug`/`Drop` impls,
  `#[cfg(test)] mod write_executable;` and `mod tests;` (F5): ≈ 2.2K. Globs: `pub use chat::*;` (`run_chat`,
  `session_ref_of`), `pub use probes::*;` (`needs_reprobe`), `pub(crate)`/private as M3-D4 computes; tests keep
  reaching `crate::agent_worker::{PROMOTE_STEP, Served}` and every helper through `use super::*;`.
- **Approach**: member areas first (`$S split crates/htui/src/agent_worker.rs --into <area> --impl 'impl AgentRuntime' --span …`,
  `chat`'s `--item start`), then the free areas (`--vis --append` for `chat`), `cargo check -p htui --all-features
  --tests`, `cargo fmt -p htui`, the checks, verify.
- **Check**: `python3 -I scripts/split-rs.py verify --base HEAD --crate htui crates/htui/src/agent_worker.rs` (by hand);
  `cargo nextest run -p htui --all-features --lib`;
  `cargo clippy -p htui --all-features --lib --tests -- -D warnings`;
  `cargo doc -p htui --all-features --no-deps`;
  `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^(no_hardcoded_keys|kit_chrome)::/)'` (G4);
  `cargo test -p htui-agent --all-features --test extensibility` (G4).

```context
crates/htui/src/agent_worker.rs :: L928-940, L3850-3860, L8705-8716
```

### T11 — `store_worker.rs`: the request and reply enums and the worker's lifecycle into `store_worker/`

- **Files**: `crates/htui/src/store_worker.rs`; `crates/htui/src/store_worker/` (new: `request.rs`, `reply.rs`,
  `lifecycle.rs`).
- **Depends on**: T6, T10 (shared `htui` lib and test binary).
- **Areas** (lines at `bc0f9900f`):

  | Area | What moves | What | Lines ≈ |
  |---|---|---|---|
  | `request` | `--item StoreRequest --item 'impl StoreRequest'` | every request the store worker serves, its names | 2.14K |
  | `reply` | `--span StoreReply..AuthFrame` (`QueueView` stays) | replies, queue writes, write outcomes, chat/install/auth frames | 1.06K |
  | `lifecycle` | `--span spawn..spawn_refresher` (`SharedToolHost`, `HintSlot` and their impls stay) | spawning, hosting the runtimes, beats, dial, online/offline, hints, the refresher | 1.32K |

  **Stays in `store_worker.rs`**: the use block, consts, `Origin`, the envelopes and `ToolLatest`/`QueueView`, `serve`
  .. `failed_for` (`try_serve`, `serve_queue`, the item reads): ≈ 1.45K. Globs: `pub use request::*;`,
  `pub use reply::*;`, `pub use lifecycle::*;` (`spawn`, `spawn_with`, … are `pub`).
- **Approach**: `$S split crates/htui/src/store_worker.rs --into <area> --vis …` per row; `cargo check -p htui
  --all-features --tests`; `cargo fmt -p htui`; the checks; verify. The `crate::agent_worker::tests::…` paths in
  `store_worker/tests/` are absolute and unchanged (F3).
- **Check**: `python3 -I scripts/split-rs.py verify --base HEAD --crate htui crates/htui/src/store_worker.rs` (by hand);
  `cargo nextest run -p htui --all-features --lib`;
  `cargo clippy -p htui --all-features --lib --tests -- -D warnings`;
  `cargo doc -p htui --all-features --no-deps`;
  `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^(no_hardcoded_keys|kit_chrome)::/)'` (G4);
  `cargo test -p htui-agent --all-features --test extensibility` (G4).

```context
crates/htui/src/store_worker.rs :: L170-185, L2025-2035, L5935-5942
```

## Risks (M3)

| Risk | Likelihood | Mitigation |
|---|---|---|
| A moved item is reachable from fewer (or more) places | Low | M3-D2 rewrite by the tool; `verify` compares effective scopes; a narrower scope fails to compile |
| An external path (`htui::store_worker::StoreRequest`, `super::write::mint_in`) breaks | Low | M3-D4 globs; `verify` requires a glob as wide as each moved item; the crate and its dependents build |
| A glob resolves a name to another item | Low | names were unique in the parent; a glob-vs-glob clash is a compile error; `check_bare_uses` |
| A delegate changes behaviour or the stack | Low | generated, never typed, checked by `verify` against its body; no extra future (G1, G8); `pg_conformance` shards with the base comparison |
| A moved doc link breaks or goes private | Low | M3-D7 facts; `cargo doc` per crate; `--document-private-items` for the delegated docs |
| A scanner misses moved code | Known | G4: one widened (M3-D12), one avoided (M3-D9), the rest read whole trees |
| The splitter's new parsing (members, signatures) has an edge the fixtures miss | Medium | T6 verifier; `selfcheck` re-joins every impl body of the five files; end-to-end crate test; refusals instead of guesses |
| Files over the cap after rustfmt | Low | tables aim at ≤ ~2.6K; T7–T11 check `git grep -c ''` of every touched file |

## Acceptance (M3)

- [x] T6: unit tests and `selfcheck` (impl bodies included) pass; the T6 dry-run delegates print and write nothing
- [x] T7–T11: `verify --base HEAD` passes per file (items and members identical per module, scopes unchanged,
      delegates generated, globs wide enough), the crate's tests, clippy, fmt and doc are clean, scanner tests pass
- [x] Every file T7–T11 touch or create is ≤ 3K lines (`git grep -c '' -- <files>`); `pg/read.rs` is unchanged
- [ ] One commit per source file, each body carrying its verify summary; nothing typed by hand beyond M3-D10

## Validation (M3)

```bash
python3 -I -B -m unittest discover -s tests/hr -p 'test_split_rs.py'
# the cumulative proof per file, M1 and M3 together, against git merge-base HEAD main:
python3 -I scripts/split-rs.py verify --crate htui-orch crates/htui-orch/src/engine.rs
python3 -I scripts/split-rs.py verify --crate htui-core crates/htui-core/src/store/mem.rs
python3 -I scripts/split-rs.py verify --crate htui-store crates/htui-store/src/pg/write.rs
python3 -I scripts/split-rs.py verify --crate htui crates/htui/src/agent_worker.rs
python3 -I scripts/split-rs.py verify --crate htui crates/htui/src/store_worker.rs
git grep -c '' -- crates/htui-orch/src/engine.rs 'crates/htui-orch/src/engine/*.rs' crates/htui-core/src/store/mem.rs 'crates/htui-core/src/store/mem/*.rs' crates/htui-store/src/pg/write.rs 'crates/htui-store/src/pg/write/*.rs' crates/htui/src/agent_worker.rs 'crates/htui/src/agent_worker/*.rs' crates/htui/src/store_worker.rs 'crates/htui/src/store_worker/*.rs' | awk -F: '$2 > 3000'
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-store --all-features   # with HTUI_TEST_DATABASE_URL set
cargo nextest run -p htui --all-features --lib
cargo test -p htui-agent --all-features --test extensibility
# the maintainer's, on the host, at merge: bash scripts/gate.sh
```

## M2 — conformance suites by area, every touched file to ≤ 3K lines

Planned at `1c5e1b150` (`hr/CLEAN-13`, HR_SANDBOX=1), after M3 landed. Line numbers below are at that commit; spans are
given by item **names**, which do not move. Every command in the tasks below was run once in a scratch worktree of that
commit (since removed): both files split as tabled, `verify --base HEAD --no-cargo` passed on both, the two crates
checked and the conformance tests passed (H9). The trial measured the sizes; it is not a work product to reuse.

## Open questions (M2)

None for the maintainer. Decisions a reader might want to revisit are recorded with their reason: M2-D3 (the case
lists stay whole; only `run_case`'s big `match` moves, to `dispatch.rs`), M2-D4 (orch's early frame fns stay in the
parent), M2-D5 (the core `tests` module stays inline), M2-D6 (the name scanner's edit lands first, in its own commit,
and skips a missing directory).

## Measurements (M2, HEAD `1c5e1b150`)

Measured with `python3 -I scripts/split-rs.py outline <file>` (and `outline --impl` for the orch file's impls) over the
working tree at HEAD.

| File | Lines | What stays in the parent (spans at HEAD) | What moves |
|---|---|---|---|
| `crates/htui-core/src/store/conformance.rs` | 59732 (954 items, 9 tests) | `//!` + use block L1–187; `CASES` L189–743 (**555**); `run_case` L745–762; `boxed` L764–774 and `run_case_inline` L776–2407 (**1632**, one arm per `CASES` name); `run_all` L2409–2427; then per list the `const`, the `pub` dispatcher, its private `*_inline` match where it has one, and `run_all_*`: `READ_CASES` L2429–2517, `WORKER_LOG_CASES` L2519–2587, `ACTIVITY_CASES` L2888–2958, `INDEXER_LEASE_CASES` L3932–4056, `INDEX_CHANGES_CASES` L5147–5255, `WORKSPACE_READ_CASES` L5257–5345; inline `#[cfg(test)] mod tests` L59464–59732 (269, 9 tests) | ≈ 900 case bodies and helpers in L2589–59462, between and after the lists; 49 section banners (double-rule blocks and `// ---- … ----` lines), none in L1–7130 |
| `crates/htui-orch/src/conformance.rs` | 26339 (659 items, 25 tests) | L1–2270: use block, `trait CaseHarness` (16), `trait Orchestrate` L87–355 (269), `impl Orchestrate for FakeOrchestrator` L357–559 (203), `until_stalled`, `CASES` L576–1363 (**788**), `run_case`, `case` (the frame chain), `earlier_case` L1414–1627 (214), `run_all`, 14 frame fns `hand_back_case` .. `branch_case` L1636–2083, then three case bodies `a_queued_cancel_writes_no_item`, `a_stopped_run_holds_its_item`, `a_rework_run_on_a_finished_item_is_admitted` L2085–2269 | case bodies L2271–24435 and L26072–26339 (34 `// -- … --` banners at column 0; a 35th, indented, sits inside `fanout_paths`); inline test modules `tests` L24436–24613 (178, 2 tests), `fanout_paths` L24615–25738 (1124, 19), `recovery_paths` L25740–25978 (239, 3), `concurrency_paths` L25980–26070 (91, 1) |

**Does the parent fit?** Core: with every list, dispatcher and the `tests` module kept, the parent is ≈ 3.3K; without
`run_case_inline` and `boxed` it is **1677** lines (trial, after `cargo fmt`). So the lists stay whole and only that
one `match` moves, by a pure move (M2-D3). Orch: L1–2270 plus the five structs that stay (M3-D3) and the `mod`/glob
lines is **2466** (trial), ≈ 2.37K with the four `Place*` impls moved to `placement` (M2-D8).

Three core sections exceed 2.6K and are cut at item names: MOD-127 M3 T4 (L20961–24692, 3.7K: env presets, box edits,
then the step law cases), MOD-166 M1 (L42986–47208, 4.2K), MOD-130 M1 (L51806–55946, 4.1K).

## Facts (M2, checked)

- **H1 — Cases are reached by name, never by test path; every consumer.** Core suite: `htui-core/tests/it/mem_store.rs`
  (`run_all*`, every list's `.len()`), `htui-store/tests/it/pg_conformance.rs` (`CASES.iter().skip(shard).step_by(SHARDS)`
  with `run_case`, L169–176; the six other lists with their dispatchers, L221–344), `htui-store/tests/it/cache.rs:3087`
  (`READ_CASES` over the mirror), `htui-store/tests/it/pg_criteria.rs:38` (`use htui_core::store::conformance::assert_leased_for;`,
  a `pub fn` at L10482 that moves with `run_seam`), and the inline `store::conformance::tests` (9 tests). Orch suite:
  `htui-orch/tests/it/fake_conformance.rs:1` (`CASES`, `CaseHarness`, `run_all`), `htui-orch/tests/it/gix_isolator.rs:38`
  (`until_stalled`), `htui-worker/src/views.rs:1558` (`Orchestrate as _`), `conformance::tests` (2). `htui-agent`'s
  `conformance` and the `bundle`/`component`/`component_kind`/`draft` `conformance` modules are other files with their
  own lists; they cite `store::conformance::run_case` in prose only. `htui-orch/src` does not use `store::conformance`.
  Every name keeps its path: the lists, dispatchers, `run_all*` and traits stay; `assert_leased_for` stays reachable
  through `pub use run_seam::*;` (M3-D4, computed by `split --vis`).
- **H2 — Declarations and lints.** `#[cfg(feature = "test-support")] pub mod conformance;` in
  `htui-core/src/store/mod.rs:20-21` and `htui-orch/src/lib.rs:46-47`; `htui-orch` is `#![warn(missing_docs)]`. Moved
  items become `pub(super)` in private child modules, so nothing new is exported: the trial's `cargo check
  --all-features --tests` of both crates printed 0 warnings, `cargo clippy -p htui-core --all-features --lib --tests --
  -D warnings` and `cargo doc -p htui-core --all-features --no-deps` were clean.
- **H3 — Dispatch and stack.** Core: `run_case` = `Box::pin(run_case_inline(name, store)).await`; each arm is
  `boxed(case, store).await`, building the case's future in `boxed`'s own frame (MOD-137, MOD-150 M2). The six other
  lists dispatch with `Box::pin` per arm (`run_read_case` calls directly). Orch: `run_case` → `case`, a chain of
  `Option`-returning frame fns (`hand_back_case` .. `folder_case`) ending in `earlier_case`, each arm `Box::pin(..)`.
  M2 moves function items between modules and changes no body, signature, future type or call; visibility does not
  reach codegen, and at `opt-level = 0` (F9) nothing is inlined across modules, so every frame is the one of today
  (G8's argument). Stack-sensitive runs to compare against the base alone if one overflows: `pg_conformance` shards
  (shard 3 overflows on `main` since 2026-11 in `every_graph_write_bumps_revision`, memory note) and
  `conformance::tests::every_case_name_dispatches`.
- **H4 — The name scanner.** `store::conformance::tests::every_cross_referenced_test_name_exists` (L59508–59664, docs included) reads
  `const SELF: &str = include_str!("conformance.rs");` (L59533): its token loop runs over `SELF.lines()`, the
  `"conformance"` arm returns `SELF`, and bare names are checked with `defines(SELF, token) || defines(&mem, token)`;
  `mem` is already read at run time from `src/store/mem.rs` plus `src/store/mem/**` (D9). After the split the parent
  holds 1.7K lines: names cited in its docs live in children and the children's docs go unchecked. Trial: the test
  fails with "a doc comment names the test `set_step_usage_writes_usage_and_digest`, but neither `conformance.rs` …
  defines a fn by that name". `include_str!` resolves relative to the file holding it, so moving the `tests` module to
  `conformance/tests.rs` would have to change that line anyway (M2-D5, M2-D6).
- **H5 — No textual hazards.** In both files: no `macro_rules!`, `include!`, `file!()`, `module_path!()`, `line!()`,
  `#[path]`, `tracing` macro, `insta`, `#[ignore]` or `slow_sweep`; path-leading `super::` in top-level code 0 (it
  occurs only inside the test modules, whose `super::` stays valid at the same depth, M2-D7), `self::` 0, `pub(super)`/`pub(crate)` 0;
  one raw string in the orch file (L25522, inside `fanout_paths`) and none in the core file; the only `include_str!` is
  H4's (plus a mention of it in a `//` comment at L59549).
- **H6 — What `split --vis` keeps and moves.** Every item in the area spans is private except `assert_leased_for`
  (`pub`). Orch spans hold five structs, which stay (M3-D3): `Seed` L10456 (`revalidate`), `Round` L13862
  (`graph_walker`), `PlaceDecorator`, `PlaceSnapshots`, `PlaceParts` L23402–23487 (`placement`); their four impls
  (`impl htui_agent::placement::LaunchDecorator for PlaceDecorator`, `impl PlaceSnapshots`,
  `impl crate::target::ops::TreeSnapshots for PlaceSnapshots`, `impl PlaceParts`) move with `--item` (trial dry run:
  "moved impl …" for all four). `enum Act`, consts and type aliases move with their spans. The core file holds no
  struct, enum or impl.
- **H7 — Source scanners and name consumers.** `htui-agent/tests/extensibility.rs`: the vocabulary sweeps read every
  `.rs` under a `src/` through `production_half` (L583), which cuts at `"\n#[cfg(test)]\nmod tests {"`. Today that cut
  hides the orch file from L24436 on (its `tests`, the three sibling test modules and the MOD-145 folder cases); after
  M2 those sit in files read whole. Trial: none of the 13 strings (`VENDOR` 4, `ANTHROPIC_`, the 8 auth-flow strings)
  nor `zeta` occurs in any of the 54 resulting files, cut or not. The path-keyed sweeps read `htui-agent/src/install/**`,
  `htui/src/ui/tabs/skills/tools.rs` and files whose stem is `bundle`/`readiness`/`bundle_ready` or that sit in a
  `bundle/` directory: no area below is named so. `token_scan` reads only `crates/htui/src`.
  `htui-agent/tests/it/estimator_live.rs` reads a frozen fixture (`include_str!("../fixtures/estimator_code.txt")`), not
  the suite. No other source names either file in a string literal (`git grep`: only H4's line).
- **H8 — Test paths do not change.** The core `tests` module stays inline (M2-D5): `store::conformance::tests::*`.
  The orch modules are extracted with their paths: `conformance::{tests, fanout_paths, recovery_paths,
  concurrency_paths}::*`. `.config/nextest.toml`'s filters name no conformance test; `SLOW_SWEEP_PATHS` is
  `crates/htui/src/keys/`; `docs/decisions/mod/mod-128.md:96` cites `conformance::tests::every_case_name_dispatches`,
  a path kept. No snapshot exists for either module (no `insta`, H5).
- **H9 — The splitter suffices; no T12-style foundation task.** `selfcheck` on both files: ok (0.6 s; orch: 7 impl
  bodies, 53 members). Trial: 33 `split --vis` calls on the core file (one per table row), 4 `extract` + 15 `split --vis` on the orch
  file, then `cargo fmt`; `verify --base HEAD --no-cargo`: core "904 items identical, tests 9/9", orch "711 items
  identical (53 members, delegated 0), tests 25/25". D7 refused one name, `requirement_keys` (a fn of that name at
  L26642 of the core file), hence `requirement_refinement`; every other name below passed. Tests on the trial tree:
  `mem_store::` (8, including `mem_store_conformance`, every `CASES` case on `MemStore`) and htui-orch's
  `conformance::` lib tests plus `fake_conformance::` (28, including `every_case_name_dispatches`) passed; the core
  lib's 9 `store::conformance::tests` passed but for H4's scanner.
- **H10 — Sizes (trial, after `cargo fmt`).** Core: parent 1677; largest children `relay_follow_ups` 2520, `targets`
  2486, `memory_revalidate` 2287, `hierarchy` 2285. Orch: parent 2466 (Place impls not moved in the trial), largest
  `concurrency` 2422, `divided` 2135. `pub(super)` prefixes made rustfmt rewrap some signatures: 0–2.6 % per child.

## Verified claims (M2 fact-check)

| Claim | Verdict | Evidence |
|---|---|---|
| Measurements: core 59732 lines (954 items, 9 tests), orch 26339 lines (659 items, 25 tests) | TRUE | `split-rs.py outline` headers |
| Core parent spans: use block L1–187, `CASES` L189–743 (555), `run_case` L745–762, `boxed` L764–774, `run_case_inline` L776–2407 (1632), `run_all` L2409–2427, the six lists and dispatchers at L2429–2517, 2519–2587, 2888–2958, 3932–4056, 5147–5255, 5257–5345, `tests` L59464–59732 (269, 9 tests) | TRUE | outline; every start/end matches |
| Core: 49 section banners (28 double-rule blocks, 21 `// ---- … ----`), none in L1–7130; ≈ 900 case bodies in L2589–59462 | TRUE | first rule line L7131; 869 items move in all, plus the 16 list items that stay inside L2589–59462 |
| Core: three sections over 2.6K: MOD-127 M3 T4 L20961–24692 (3.7K), MOD-166 M1 L42986–47208 (4.2K), MOD-130 M1 L51806–55946 (4.1K) | TRUE | banner lines 20961, 42986, 51806 and the next banners 24693, 47209, 55947: 3732, 4223, 4141 lines |
| Orch parent L1–2270: `CaseHarness` 16, `Orchestrate` 269, impl 203, `CASES` 788, `earlier_case` 214, 14 frame fns L1636–2083 | PARTLY → amended | sizes and spans TRUE; L2085–2269 also holds three case bodies (`a_queued_cancel_writes_no_item`, `a_stopped_run_holds_its_item`, `a_rework_run_on_a_finished_item_is_admitted`) that stay; added to Measurements and M2-D4 |
| Orch case bodies hold 37 `// -- … --` banners | FALSE → amended | 34 at column 0 (35th, indented, L25517 in `fanout_paths`); Measurements now says 34 |
| Orch inline test modules: `tests` L24436–24613 (178, 2 tests), `fanout_paths` L24615–25738 (1124, 19), `recovery_paths` L25740–25978 (239, 3), `concurrency_paths` L25980–26070 (91, 1) | TRUE | outline |
| Parent sizes: core ≈ 3.3K with the match kept and 1677 without; orch 2466 (trial), ≈ 2.37K with the four `Place*` impls moved | TRUE | scratch copy of HEAD, real split and rustfmt: core parent 1677; orch parent 2367 with the impls, and a dry run without `--item` removes 99 fewer lines (2367 + 99 = 2466) |
| H1: consumers `mem_store.rs`, `pg_conformance.rs` L169–176 and L221–344, `cache.rs:3087`, `pg_criteria.rs:38` (`assert_leased_for` `pub fn` at L10482), orch `fake_conformance.rs:1`, `gix_isolator.rs:38`, `views.rs:1558`, inline tests | TRUE | `git grep`, each line read; the four other `conformance` modules cite `store::conformance::run_case` in prose only |
| H1: `htui-orch/src` does not use `store::conformance`; no consumer names a case by test path | TRUE | `git grep` over crates, `.config`, `scripts`: only prose and `mod-128.md:96` |
| T12 check filter lists five htui-store modules as "H1's consumers" | PARTLY → amended | `activity_pg` and `worker_log_pg` exist but only name the lists in docs; wording fixed, filter kept |
| H2: `#[cfg(feature = "test-support")] pub mod conformance;` at `store/mod.rs:20-21` and `lib.rs:46-47`; htui-orch `#![warn(missing_docs)]` | TRUE | read; `lib.rs:41` (htui-core has it too, `lib.rs:9`) |
| H2: check, clippy (`-D warnings`), doc of both crates clean after the move | TRUE | scratch trial: `cargo check -p htui-core -p htui-orch --all-features --tests` 0 warnings; clippy `--all-features --lib --tests` and featureless `--lib` exit 0; `cargo doc --no-deps` both clean; `cargo check -p htui-worker --all-features --tests` clean |
| H3: dispatcher shapes (`run_case` = `Box::pin(run_case_inline(..))`, arms `boxed(..)`; the five inline lists `Box::pin` per arm, `run_read_case` direct; orch `run_case` → `case` → Option frame fns → `earlier_case`) | TRUE | bodies read at HEAD; nothing in M2 touches a body |
| H3: no frame change; stack | TRUE (argument) | scratch trial: core lib `store::conformance::` 9/9, `mem_store::` 8/8, orch `conformance::` 25/25 and `fake_conformance::` 3/3 pass under `cargo test`; pg shard 3 and the `main` overflow of 2026-11 not re-run (needs Postgres) |
| H4: scanner at L59508–59664, `SELF` at L59533, `let mem` block L59564–59589, token loop, `"conformance"` arm, bare names checked by `defines` over `SELF` or `mem` | TRUE | read |
| H4: after the split the scanner fails on `set_step_usage_writes_usage_and_digest`; M2-D6's edit fixes it | TRUE | scratch trial: same panic text on the split tree; with the edit, 9/9 pass on the split tree and 9/9 on the unsplit file (step 1), diff 20 lines inside that test |
| H5: zero `macro_rules!`, `include!`, `file!()`, `module_path!()`, `line!()`, `#[path]`, tracing, `insta`, `#[ignore]`, `slow_sweep`, `self::`, `pub(super)`/`pub(crate)`; `super::` only in test modules | TRUE | regex over `git show HEAD:` of both files |
| H5: one raw string each | FALSE → amended | core has none; orch has one (L25522 in `fanout_paths`) |
| H5: the only `include_str!` is H4's | TRUE | L59533, plus a `//` comment at L59549 |
| H6: `assert_leased_for` (L10482) is the only `pub` item in the spans; five orch structs stay; four impls move with `--item`; core has no struct, enum or impl | TRUE | outline `[pub]` flags (all other `pub` items are the stay-list); dry run prints "moved impl" four times and keeps the three `Place*` structs; `Seed` L10456, `Round` L13862 |
| H7: `production_half` at L583 cuts at `"\n#[cfg(test)]\nmod tests {"`; the orch cut hides L24436 on | TRUE | `extensibility.rs:583`; orch L24436–24437 |
| H7: none of the "14 strings" nor `zeta` occurs in the files | PARTLY → amended | the strings are 4 + 1 + 8 = 13; none occurs in either whole file; `zeta` count 0; sweep passes on the split scratch tree (14 tests) |
| H7: path-keyed sweeps (`install/`, `tools.rs`, stems `bundle`/`readiness`/`bundle_ready`, `bundle/` dirs) hit no area; `token_scan` reads `crates/htui/src` only; `estimator_live` reads a frozen fixture | TRUE | `extensibility.rs:395-431`, `token_scan/mod.rs:174-176`, `estimator_live.rs:171` |
| H7: no other source names either file in a string literal | TRUE | only the scanner's `include_str!`; `estimator_live.rs`, `htui-agent/src/conformance.rs:9` and `htui-orch/src/conformance.rs:4-5` cite the paths in doc comments; `prompt_digest.rs` walkers match content, not these paths |
| H8: test paths unchanged; `.config/nextest.toml` names no conformance test; `SLOW_SWEEP_PATHS` is `crates/htui/src/keys/`; `mod-128.md:96` cites `conformance::tests::every_case_name_dispatches`; no snapshots | TRUE | `nextest.toml`, `gate.sh:57`, `mod-128.md:96`; test names in the scratch run are `conformance::{tests, fanout_paths, recovery_paths, concurrency_paths}::*` and `store::conformance::tests::*` |
| H9: `selfcheck` ok on both (0.6 s; orch 7 impl bodies, 53 members) | TRUE | re-run: 0.54 s, same counts |
| H9: trial `verify --base HEAD --no-cargo`: core "904 items identical, tests 9/9", orch "711 items identical (53 members, delegated 0), tests 25/25" | TRUE | reproduced in a scratch copy of HEAD with the plan's commands |
| H9: 35 `split --vis` calls on the core file | FALSE → amended | the table has 33 rows, one call each (33 files in `conformance/`) |
| H9: D7 refused `requirement_keys`, a fn at L1367 | PARTLY → amended | refusal reproduced (dry run); the fn is at L26642 of the core file (L1367 is a case arm) |
| H10: core parent 1677, children `relay_follow_ups` 2520, `targets` 2486, `memory_revalidate` 2287, `hierarchy` 2285; orch `concurrency` 2422, `divided` 2135 | TRUE | scratch trial after `rustfmt`: every child of both tables equals its Lines cell (0 differences) |
| H10: `pub(super)` rewrap adds +0.5–3 % per child | PARTLY → amended | dry run (before fmt) against fmt: 0–2.6 % |
| M2-D3: "the six small `run_*_case_inline` fns" stay | FALSE → amended | five (worker log, activity, indexer lease, index changes, workspace read); `run_read_case` has none (M2-D3 and T12 stay-list fixed) |
| M2-D3: per-area slices of `CASES` cannot be concatenated without a macro or a runtime `Vec` | UNVERIFIABLE | design reasoning, not a tree fact |
| M2-D6: the scanner edit lands first, reads `conformance/` like `mem/`, skips a missing directory | TRUE | trial above |
| T12 table: 33 rows; every first and last name exists once, spans ascending inside an area, no span holds a staying item, the spans cover all 869 moved items once; Items and Lines cells | TRUE | outline script plus 33 real dry runs (item counts equal) and the scratch trial (lines equal) |
| T12 count "33 children plus `dispatch`: 34 files" and "the 34 files" | FALSE → amended | 33 rows including `dispatch`: 32 children plus `dispatch` = 33 new files (34 with the parent; 33 `mod` lines and 33 globs as written; with the 20 orch files that is the 54 of H7) |
| T13 table: 15 rows; names, spans, Lines (`placement` 1049 ≈ 1.05K), Items (38, 36, 43 count the staying structs `Seed`, `Round`, `Place*`) | TRUE | same method; 15 dry runs (moved impls four) and the scratch trial |
| T13 extracted test modules 178, 1118, 237, 90 lines | FALSE → amended | 177, 1117, 236, 89 after `rustfmt` |
| T13/T12 parent contents: 15 + 4 `mod` lines, 15 private globs; 33 + 33 in core with one `pub use run_seam::*;` | TRUE | scratch parents |
| T12 and T13 Files are disjoint; neither suite imports the other; htui-orch/src does not import `store::conformance` | TRUE | Files bullets (two paths each); `git grep` |
| Patterns: `mem/runs.rs:1-5`, `engine/walk_scopes.rs` (no inner `#![cfg]`, declared under `#[cfg(test)]` at `engine.rs:944-945`), `pg/write.rs` `mod`/glob lines (L2135–2156), scanner `let mem` block | TRUE | read |
| Check lines are well formed (`-p <crate> --all-features`, `--test it`, nextest `-E 'binary(it) and test(/^…::/)'`, `--test extensibility` is a top-level target) | TRUE | forms match AGENTS.md; all named test modules exist |
| `git grep -c ''` size check "prints nothing" | PARTLY → amended | plain `git grep` skips untracked files, so before the commit it saw only the parent and passed vacuously; T12, T13 and Validation now use `git grep --untracked -c ''` |
| `context` blocks of T12 and T13 | TRUE | `brief-pack.py --check` on a brief holding both blocks: exit 0; windows cover the cited items |
| Postgres-dependent checks (`pg_conformance`, `pg_criteria`, `cache`), pg shard 3 overflow on `main`, host gate | UNVERIFIABLE | not run (needs `HTUI_TEST_DATABASE_URL` and the host) |

## M2 shared decisions

M1's D1 (the tool), D4 (file headers), D5 (order), D7 (names), D11 (when the hook refuses) and M3's M3-D2 (visibility
moves with its scope), M3-D3 (structs stay), M3-D4 (globs), M3-D7 (paths), M3-D8 (the proof), M3-D10 (hand edits) and
M3-D13 (area names, the implementer may merge or move an item to a neighbour while every file stays under the cap)
apply unchanged.

- **M2-D1 — Scope and cap.** The two files, their new children (`conformance/` beside each), and in the core file the
  one scanner test (M2-D6). Every touched file ends at ≤ 3K lines; the tables aim at ≤ ~2.6K (largest 2.52K).
- **M2-D2 — Areas.** By the section banners, merged up to ≈ 2.5K, cut at an item name where a section is larger (core
  MOD-127 M3 T4, MOD-166 M1, MOD-130 M1). An area may gather non-adjacent sections of one theme by repeating
  `--span` (core `workspace_stops`, `integrations`, `graph_writers`, `memory_entries`); a child holds its items in
  source order. Spans never include an item that stays: a list, a dispatcher, a `run_*_inline`, `run_all*`.
- **M2-D3 — The case lists stay whole; only `run_case`'s `match` moves.** Every `*_CASES` const, every `pub`
  dispatcher, the five small `run_*_case_inline` fns (`run_read_case` has none) and every `run_all*` stay in `conformance.rs`, byte for byte.
  `run_case_inline` (the 1632-line `match`) and `boxed` move together to `conformance/dispatch.rs` by
  `split --vis --span boxed..run_case_inline`: they become `pub(super)`, the parent gains `mod dispatch;` and
  `use dispatch::*;`, and `run_case`'s `Box::pin(run_case_inline(name, store))` resolves through the glob. This is a
  pure move, proven by `verify` like every other (H3: frames unchanged). Per-area slices of the lists were weighed
  and rejected: `CASES: &[&str]` cannot be concatenated from per-area consts at compile time without a macro or a
  runtime `Vec`, which changes the type that `pg_conformance`'s `skip/step_by` sharding and every `.len()` pin read,
  and it would need a pinned-name-list test to prove order; with the parent at 1.68K nothing needs it. Case order and
  names are unchanged because the list bytes are.
- **M2-D4 — Orch's parent keeps L1–2270.** Harness traits, `impl Orchestrate for FakeOrchestrator`, `until_stalled`,
  `CASES`, `run_case`, `case`, `earlier_case`, `run_all` and the 14 frame fns that sit there today
  (`hand_back_case` .. `branch_case`) and the three case bodies after them (`a_queued_cancel_writes_no_item`,
  `a_stopped_run_holds_its_item`, `a_rework_run_on_a_finished_item_is_admitted`, L2085–2269). The 12 frame fns that open later sections (`concurrency_case` ..
  `folder_case`) move with their section. Reason: spans follow source position, so no item is singled out; the parent
  fits (≈ 2.37K) and moving the 14 out would buy only symmetry.
- **M2-D5 — The core `tests` module stays inline.** It is 269 lines, the parent fits, its test paths stay, and an
  extracted `conformance/tests.rs` would need H4's `include_str!` path changed anyway. The splitter writes the `mod`
  and glob lines after it, at the end of the file (M3-D4's fallback); rustfmt keeps that order.
- **M2-D6 — The name scanner reads `conformance/` as it reads `mem/`, in a commit of its own, first.** In
  `every_cross_referenced_test_name_exists` only: one local closure builds a module's text at run time from
  `src/store/<stem>.rs` plus every `.rs` under `src/store/<stem>/` (recursive, sorted, joined with `"\n"`, as `mem`
  is built today); a directory that does not exist contributes nothing. `mem` and a new `own` (for `"conformance"`)
  both come from it; `const SELF` goes; the token loop, the `"conformance"` arm and `defines(…)` read `own`. The doc
  comment says this module's own files are read the same way as `mem`'s, and the new text puts no `.rs::name` and no
  snake_case name of four or more underscores in backticks (the test scans itself, D9's fact-check). Why first and
  apart: `verify` compares every item of `conformance.rs`, so a hand edit inside it cannot share the split's commit;
  with the edit committed first (the directory does not exist yet, hence the skip), the split commit is a pure move and
  `verify --base HEAD` proves it alone. The cumulative proof at close uses `--base <the scanner commit>` for this file.
  The skip is permanent but harmless: `mem/` and `conformance/` exist from then on, and a missing one would fail the
  test on its first reference.
- **M2-D7 — Orch's test modules.** Each of `tests`, `fanout_paths`, `recovery_paths`, `concurrency_paths` is extracted
  with `extract --doc …` to `conformance/<name>.rs`, without `--inner-cfg`, as M1 extracted engine's sibling test
  modules (`engine/walk_scopes.rs`); its `#[cfg(test)] mod <name>;` stays where the inline
  module was (D5), its path unchanged, its `super::` paths byte-identical (same module depth).
- **M2-D8 — Orch's `Place*` impls go to `placement`.** The three structs stay (M3-D3); their four impls move by `--item`
  with the `placement` span: −≈ 95 lines from the parent, which is where every future case adds a `CASES` line and an
  arm.
- **M2-D9 — `--doc` text.** Plain words naming the area's sections, no backticks (M2-D6).
- **M2-D10 — Commits, order, lanes.** T12: `test(core): CLEAN-13 M2 T12 the name scanner reads conformance/ as it
  reads mem/`, then `refactor(core): CLEAN-13 M2 T12 store/conformance.rs by area into conformance/`. T13:
  `refactor(orch): CLEAN-13 M2 T13 conformance.rs by area into conformance/`. Each refactor body lists the areas with
  item counts and the `verify` summary line. T12 and T13 share no file and neither suite imports the other (H1), so
  they may run as lanes in separate worktrees; in one checkout run T12 then T13 (T13's checks build `htui-core`).

## Patterns to mirror (M2)

| Category | Source | Pattern |
|---|---|---|
| A child of cases | M3's `crates/htui-core/src/store/mem/runs.rs:1-5` | `//!` line, `use super::*;`, items in source order, private items now `pub(super)` |
| Glob lines in the parent | `crates/htui-store/src/pg/write.rs` (after M3) | `mod area;` lines then `[vis] use area::*;`, written by `split --vis` |
| Run-time module text | `crates/htui-core/src/store/conformance.rs` L59564–59589 (`let mem = { … }`) | `CARGO_MANIFEST_DIR`, `read_dir` stack walk, sorted, joined with `"\n"` |
| Extracted sibling test module | M1's `crates/htui-orch/src/engine/walk_scopes.rs` (T2 extracted it beside `engine/tests/`) | `//!` line, then the body de-indented; no inner `#![cfg]` (the declaration's `#[cfg(test)]` stays in the parent); path unchanged |

## Tasks (M2)

T12 owns the core suite, T13 the orch suite. No foundation task: the splitter needs no new feature (H9). Depends:
none on each other (M2-D10); both on M3 having landed.

### T12 — `store/conformance.rs`: the name scanner reads `conformance/`, then the cases by area

- **Files**: `crates/htui-core/src/store/conformance.rs`; `crates/htui-core/src/store/conformance/` (new: the 33 files of
  the table below).
- **Depends on**: none.
- **Step 1 — the scanner (commit 1, M2-D6).** Hand edit of `tests::every_cross_referenced_test_name_exists` only; then
  `cargo nextest run -p htui-core --all-features --lib -E 'test(/^store::conformance::/)'` (9 pass on the unsplit file:
  `conformance/` does not exist yet) and commit. The diff touches that fn only.
- **Step 2 — the areas (commit 2).** `S="python3 -I scripts/split-rs.py"; F=crates/htui-core/src/store/conformance.rs`;
  `$S outline $F > /tmp/clean13-T12.outline`; then one call per row, in table order:
  `$S split $F --into <area> --vis --doc "<plain words>" --span <first>..<last> [--span <first>..<last>]…`
  (spans by name; the splitter lists anything it keeps). `cargo check -p htui-core --all-features --tests`;
  `cargo fmt -p htui-core`; the checks; `$S verify --base HEAD --crate htui-core $F`.
- **Hand edits allowed** (M3-D10): `use`/`mod` lines only in step 2 (none were needed in the trial). A compile error that
  would need a body, signature or visibility edit stops the sequence: `git checkout -- <files>` for that step, leave
  the items where they were, note it in the commit body.
- **Areas** (spans at `1c5e1b150`; items = items in the spans; lines = the child after `cargo fmt` in the trial):

  | Area | Spans (first .. last) | What | Items | Lines |
  |---|---|---|---|---|
  | `dispatch` | `boxed..run_case_inline` | `run_case`'s `match` over `CASES` and `boxed` (M2-D3) | 2 | 1648 |
  | `logs_activity` | `worker_line..worker_log_set_box_log_level_keeps_the_rest_of_the_blob`; `feed..text_is_cut_at_a_char_boundary` | `WORKER_LOG_CASES` and `ACTIVITY_CASES` bodies (MOD-122 M2, M3) | 28 | 1284 |
  | `index_feed` | `PLATFORM_COLLECTION..take_or_request_pass_takes_a_free_lease_and_asks_a_live_holder`; `index_since..index_events_read_the_named_events_in_order` | `INDEXER_LEASE_CASES`, `INDEX_CHANGES_CASES` bodies (MOD-159 M1, M2) | 38 | 1815 |
  | `items` | `platform_scope..set_step_prompt_writes_digest_and_trim` | item mint, edit, status, links, documents, notes, events; MOD-2's five write paths | 32 | 1972 |
  | `hierarchy` | `applied..settings_phase_rung_writes_token_budget_only` | MOD-15 M1: the hierarchy | 23 | 2285 |
  | `run_seam` | `seam_clock..release_lease_frees_the_run_for_its_own_sweep` | ANA-2 §8 run seam: runs, claims, leases (`assert_leased_for`, `pub`: glob `pub use`) | 31 | 2202 |
  | `workspace_stops` | `stop_workspace_upserts_and_escalates_never_downgrades..a_waiting_run_is_live_everywhere_a_live_run_is`; `claimed_in..workspace_run_counts_tally_every_workspace_and_its_stop` | MOD-125 M1 stops, M2 the executor's read, M3 resume | 25 | 2063 |
  | `child_waits` | `subgraph_step..a_deleted_workspace_unscopes_its_runs_and_drops_its_stop` | MOD-143 T3: a parent's children and the wait | 19 | 1165 |
  | `step_fence` | `leased_step..boxes_lists_every_box_with_its_tools` | MOD-40 M1 step fence, MOD-41 T1 | 42 | 1670 |
  | `skills` | `new_template..skill_binding_stores_expanded_globs_and_languages_as_typed` | MOD-9 M1 templates, M3 skills | 21 | 1678 |
  | `registries` | `new_mcp..deleting_a_command_takes_its_bindings` | MOD-127 M2 MCP servers, M3 T3 commands | 24 | 1992 |
  | `presets_boxes` | `env_literal..set_box_probe_spec_refuses_a_non_object_and_a_clear_without_a_token` | MOD-127 M3 T4 env presets; box edits, executor, box probe spec | 25 | 1687 |
  | `step_law` | `interrupt_step_is_a_cas_on_running..transition_never_reaches_closed` | interrupt, step law, settle, gate answers, fan-out selection, trees, verify, documents, close-out law, transitions | 13 | 2059 |
  | `status_requirements` | `run_at..spec_is_cas` | MOD-144 status reduction; MOD-38 requirements and citations | 30 | 1935 |
  | `requirement_refinement` | `refining..requirement_batch_splits_an_existing_workspace_requirement` | MOD-149 keys and refinement; MOD-118 M3 batch mint (`requirement_keys` is a fn: D7) | 16 | 1009 |
  | `integrations` | `integration_repo..update_repo_sets_and_clears_integrate`; `settle_landing..finish_run_moves_run_and_item_together` | MOD-133 M1 records, M2 landing, M3 `pull_request` | 27 | 2055 |
  | `repo_law` | `new_folder..set_isolation_path_refuses_a_step_with_trees` | MOD-106 / MOD-145 T3 | 27 | 1070 |
  | `read_cases` | `platform_prompt_scope..step_tail_reads_from_a_seq` | `READ_CASES` bodies (plan D96); MOD-38 D12 requirement reads | 23 | 1215 |
  | `relay_follow_ups` | `relay_options..closing_a_dropped_walks_windows_needs_the_lease` | MOD-42 T0 relay; MOD-70 T0 follow-ups | 42 | 2520 |
  | `personas` | `new_persona..record_opening_lands_on_the_run_summary_and_bumps_updated_at` | MOD-26 M1, M2; MOD-72 T1 tool-call counts | 20 | 1183 |
  | `agent_writes` | `agent_step..queue_setting_refuses_a_foreign_key_and_a_bad_value_before_the_row` | MOD-11 T1 agent writes, T8 command queue; MOD-152 T1 command log | 26 | 2217 |
  | `graph_writers` | `scratch_graph..edge_shape`; `leased_done_step..create_phase_keeps_split_in_step_with_fan_out` | MOD-137 graph v2; MOD-138 M2 `record_branch`, M1 per-row writers | 37 | 2269 |
  | `memory_entries` | `memory_scrubber..replace_graph_refuses_a_back_asks_you_beside_another_asks_you`; `CAPTURE_COMMIT..memory_freshness_starts_empty`; `trim_showing..project_delete_counts_memory` | MOD-163 M1 entries; MOD-164 capture and `finish_run`'s usage tally | 43 | 1694 |
  | `phase_columns` | `a_judge_model_needs_a_judge_agent..memory_unknown_rows_and_authors_are_refused` | MOD-141 M2 judge and deadline columns | 16 | 1579 |
  | `memory_freshness` | `PIN_COMMIT..memory_set_facts_refuses_in_order` | MOD-166 M1: pins, stamps, flag, retire, reconfirm, facts | 24 | 1674 |
  | `memory_revalidate` | `showing_run..run_memory_refuses_evidence_outside_the_run` | MOD-166 M1: showings, trusted, revalidate verbs, run-memory supersede and refusals | 31 | 2287 |
  | `workspace_scope` | `new_owner_document..upstream_counts_the_scope_row_in_scope` | MOD-147 M1, M2 | 28 | 1614 |
  | `divided_fanout` | `new_run_plan..resolve_inputs_skips_part_documents` | MOD-139 M1, M2 | 30 | 1296 |
  | `link_kinds` | `feat..document_links_are_leaves_of_the_walk` | MOD-150 M1–M3 | 31 | 1733 |
  | `targets` | `the_local_target_is_seeded..attach_child_box_creates_reuses_and_refuses` | MOD-130 M1: targets, probes, remote boxes and containers, create/edit, child boxes | 25 | 2486 |
  | `target_runs` | `item_target_is_a_spec_field..claim_run_counts_a_child_box_run_on_the_driver` | MOD-130 M1: item/project/graph/default targets, retire/delete, runs' target and driving box | 18 | 1681 |
  | `collects` | `COLLECT_BASE..liveness_reads_leases_stored_events_deadlines_and_windows` | MOD-132 M2 T1 `run_collect` rows; box targets, box choices, liveness | 26 | 1792 |
  | `close_out` | `reach_project..delete_workspace_refuses_a_graph_a_subgraph_node_holds` | reach reads, text match, worker reads; MOD-135 M1 close-out law; subgraph-node refusals | 26 | 1773 |

  **Stays in `conformance.rs`** (M2-D3, M2-D5): the use block, the seven lists with their dispatchers and `run_all*`,
  `run_case`, the five small `run_*_case_inline`, the `tests` module with step 1's edit, then 33 `mod` lines and 33
  glob lines (`pub use run_seam::*;`, the rest private): ≈ 1.68K. 32 children, plus `dispatch`: 33 new files (34 with the parent).
- **Tests**: none new; step 1's test is the scanner itself, now over the whole module; the suites run every case.
- **Stack watch** (H3: none expected): if a `pg_conformance` shard overflows, run it on the base alone first:
  `cargo nextest run -p htui-store --all-features --no-capture --retries 0 -E 'test(=pg_conformance::pg_store_conformance_shard_3)'`.
- **Check**: `python3 -I scripts/split-rs.py verify --base HEAD --crate htui-core crates/htui-core/src/store/conformance.rs` (by hand, HEAD = step 1's commit);
  `git grep --untracked -c '' -- crates/htui-core/src/store/conformance.rs 'crates/htui-core/src/store/conformance/*.rs' | awk -F: '$2 > 3000'` prints nothing (by hand; `--untracked`, because the new children are not tracked before the commit and plain `git grep` skips them);
  `cargo nextest run -p htui-core --all-features` (lib `store::conformance::tests` incl. the scanner, `it` `mem_store::`);
  `cargo clippy -p htui-core --all-features --lib --tests -- -D warnings`;
  `cargo doc -p htui-core --all-features --no-deps`;
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(pg_conformance|pg_criteria|cache|activity_pg|worker_log_pg)::/)'`
  (H1's consumers `pg_conformance`, `pg_criteria`, `cache`, plus `activity_pg` and `worker_log_pg`, which only name the lists in their docs; needs `HTUI_TEST_DATABASE_URL`, else the Postgres cases return early and prove only the build);
  `cargo test -p htui-agent --all-features --test extensibility` (H7).
- **Verifier**: no.

```context
crates/htui-core/src/store/conformance.rs :: L1-10, L186-195, L740-800, L2380-2470, L2530-2550
crates/htui-core/src/store/conformance.rs :: L59464-59475, L59508-59664
crates/htui-core/src/store/mod.rs :: L15-25
```

### T13 — orch `conformance.rs`: its test modules out, the cases by area

- **Files**: `crates/htui-orch/src/conformance.rs`; `crates/htui-orch/src/conformance/` (new: `tests.rs`, `fanout_paths.rs`,
  `recovery_paths.rs`, `concurrency_paths.rs` and the 15 area files of the table below).
- **Depends on**: none.
- **Approach** (`S="python3 -I scripts/split-rs.py"; F=crates/htui-orch/src/conformance.rs`): `$S outline $F > /tmp/clean13-T13.outline`;
  `$S extract $F --module <name> --doc "<plain words>"` for `tests`, `fanout_paths`, `recovery_paths`,
  `concurrency_paths` (M2-D7); then one `$S split $F --into <area> --vis --doc "<plain words>" --span <first>..<last>`
  per row in table order, `placement` adding
  `--item 'impl htui_agent::placement::LaunchDecorator for PlaceDecorator' --item 'impl PlaceSnapshots' --item 'impl crate::target::ops::TreeSnapshots for PlaceSnapshots' --item 'impl PlaceParts'`
  (M2-D8; re-run `outline` if a name is in doubt). `cargo check -p htui-orch --all-features --tests`;
  `cargo fmt -p htui-orch`; the checks; `$S verify --base HEAD --crate htui-orch $F`.
- **Hand edits allowed** (M3-D10): `use`/`mod` lines only; a compile error needing more stops that step as in T12.
- **Areas** (spans at `1c5e1b150`; lines = trial child after `cargo fmt`; structs in a span stay, H6):

  | Area | Span (first .. last) | What | Items | Lines |
  |---|---|---|---|---|
  | `basics` | `steps_of..harness_cleanups` | what every case needs; the eleven cases | 38 | 1946 |
  | `candidates` | `latch_quota..a_walk_woken_after_done_records_no_commits` | MOD-4 M4 stage-1 walk and three candidates; M5 overlap and the engine's lease | 46 | 1871 |
  | `recovery` | `crash..close_out_records_the_named_canonical` | MOD-4 M5 recovery sweep; M6 carried fixes, the maintainer drives | 41 | 1860 |
  | `hand_back` | `Shape..a_persona_run_leaves_the_agent_row_untouched` | MOD-41 T9 hand-back; MOD-26 M1 personas | 37 | 1012 |
  | `memory_capture` | `remember..a_live_capture_admits_nothing_new` | MOD-163 M2 memory; MOD-164 run-end capture | 47 | 1608 |
  | `revalidate` | `REVALIDATE_PINNED..an_entry_too_large_to_revalidate_is_declined_and_the_others_judged` | MOD-166 M2 (`Seed` stays) | 38 | 1596 |
  | `guards` | `session..a_v1_run_on_a_refused_graph_whose_phases_changed_parks` | MOD-11 T8 queue exposure; MOD-12 M1 auto-mode, M2 spend guard; MOD-138 M1 T5 pinned resume | 35 | 1163 |
  | `graph_walker` | `edit_graph..a_reject_of_a_failed_park_on_an_asks_you_node_ends_the_run` | MOD-138 M2 T4 loops, T5 `if` and `asks_you` (`Round` stays) | 36 | 1521 |
  | `concurrency` | `concurrency_case..a_rejection_handed_back_beside_an_interrupted_park_ends_the_run_as_in_process` | MOD-138 M3 T3, T4, R1 | 67 | 2422 |
  | `divided` | `divided_case..cut_retirement_replays` | MOD-139 M2 T3, T4, R1 | 48 | 2135 |
  | `integrate` | `integrate_case..an_integrate_read_error_on_recovery_fails_the_run` | MOD-139 M3 T3, R1 | 24 | 1211 |
  | `stops` | `stop_case..a_stopped_judge_reruns_fresh_and_reads_the_reruns_verdict` | MOD-125 M2, M3 T3, T4 | 36 | 1266 |
  | `driven` | `driven_case..capture_runs_after_collect_not_at_the_park` | MOD-132 M2 T3 | 54 | 1899 |
  | `placement` | `RELAY_BINARY..a_driven_runs_notes_and_lease_name_this_box` + the four `--item` impls | MOD-44 M2 T8, M3 T8 (the `Place*` structs stay) | 43 | ≈ 1.05K |
  | `folders` | `folder_case..a_driven_run_over_a_folder_is_refused_before_its_target_opens` | MOD-145 T6 | 9 | 280 |

  Extracted test modules: `tests` 177, `fanout_paths` 1117, `recovery_paths` 236, `concurrency_paths` 89.
  **Stays in `conformance.rs`** (M2-D4): L1–2270, the five structs, the four `#[cfg(test)] mod …;` declarations, 15
  `mod` lines and 15 private globs: ≈ 2.37K.
- **Tests**: none new; the moved test modules keep their paths (H8).
- **Stack watch** (H3: none expected): `conformance::tests::every_case_name_dispatches` walks every case; if it overflows,
  run it on the base alone first.
- **Check**: `python3 -I scripts/split-rs.py verify --base HEAD --crate htui-orch crates/htui-orch/src/conformance.rs` (by hand);
  `git grep --untracked -c '' -- crates/htui-orch/src/conformance.rs 'crates/htui-orch/src/conformance/*.rs' | awk -F: '$2 > 3000'` prints nothing (by hand; `--untracked`, as in T12);
  `cargo nextest run -p htui-orch --all-features`;
  `cargo clippy -p htui-orch --all-features --lib --tests -- -D warnings`;
  `cargo doc -p htui-orch --all-features --no-deps`;
  `cargo check -p htui-worker --all-features --tests` (H1: `views.rs` imports `Orchestrate`);
  `cargo test -p htui-agent --all-features --test extensibility` (H7: the moved test modules are now swept whole).
- **Verifier**: no.

```context
crates/htui-orch/src/conformance.rs :: L1-16, L60-90, L560-580, L1360-1415, L1625-1640
crates/htui-orch/src/conformance.rs :: L2265-2275, L23380-23525, L24430-24445, L26064-26076
```

## Risks (M2)

| Risk | Likelihood | Mitigation |
|---|---|---|
| A case or test silently drops | Low | `verify` (items identical, tests one to one, cargo list equal); `run_case_accepts_every_name_in_cases`, `every_case_name_dispatches` and the `run_*_accepts_every_name` guards run every list through its dispatcher |
| The name scanner misses or wrongly fails (H4) | Known | M2-D6: its own commit, green on the unsplit file, then green over `conformance/**` after the split; the trial showed the failure it prevents |
| A glob resolves a name to another item | Low | names were unique in each module; a glob-vs-glob clash on use is a compile error; trial built clean |
| A stack overflow blamed on the move | Low | H3 (no frame changes); compare the overflowing run on the base alone (pg shard 3 already overflows on `main`) |
| `assert_leased_for` loses its path | Low | `pub use run_seam::*;` (M3-D4, written by the splitter); `pg_criteria` in T12's check builds it |
| Area names collide (D7) or hit a scanner stem | Low | splitter refusal (`requirement_keys` already renamed); no `bundle`/`readiness` names (H7) |
| A child over the cap after rustfmt | Low | largest trial child 2520 after fmt; the cap check in every task |
| Merge conflicts with open branches that add cases | Item's own | a branch adding a case touches `CASES`, the `match` (now `dispatch.rs`) and a case body (now a child): rebase by re-applying it there (F11 advice) |

## Acceptance (M2)

- [x] T12: the scanner commit is green on the unsplit file; `verify --base HEAD` passes for the split commit; htui-core's
      tests (scanner included), clippy, doc, the htui-store consumers and the extensibility sweep pass
- [x] T13: `verify --base HEAD` passes; htui-orch's tests, clippy, doc, htui-worker's build and the extensibility sweep pass
- [x] Every file T12 and T13 touch or create is ≤ 3K lines; no list, dispatcher or test path changed
- [x] Three commits (two for T12, one for T13), each refactor body carrying its verify summary; nothing typed by hand
      beyond M2-D6 and M3-D10

## Validation (M2)

```bash
python3 -I scripts/split-rs.py verify --base <T12 scanner commit> --crate htui-core crates/htui-core/src/store/conformance.rs
python3 -I scripts/split-rs.py verify --crate htui-orch crates/htui-orch/src/conformance.rs
git grep --untracked -c '' -- crates/htui-core/src/store/conformance.rs 'crates/htui-core/src/store/conformance/*.rs' crates/htui-orch/src/conformance.rs 'crates/htui-orch/src/conformance/*.rs' | awk -F: '$2 > 3000'
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-store --all-features   # with HTUI_TEST_DATABASE_URL set
cargo test -p htui-agent --all-features --test extensibility
# the maintainer's, on the host, at merge: bash scripts/gate.sh
```
