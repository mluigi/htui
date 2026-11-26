# Plan: CLEAN-13 — Split the giant, most-changed Rust files into logical modules

**Source**: `HANDOFF.md` CLEAN-13 (no PRD: a refactor, no requirement to cite)
**Selected Milestone**: M1 (inline test modules out, by topic) fully detailed; M2 and M3 outlined
**Complexity**: Large (≈52K lines move in M1), but every move is mechanical
**Status**: M1 landed (`a4ce0117`..`58d6f980`, reviewed, fix round applied); next: plan M3 to the 3K cap. Originally planned against `f63ebb04` on `hr/CLEAN-13` (HR_SANDBOX=1). Code facts below were read through Gortex and
`git show`/`git grep` on that commit.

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

## M2 — conformance suites by area (outline; plan in detail after M1 lands)

- **Scope**: `crates/htui-core/src/store/conformance.rs` (59.7K; ≈875 top-level fns, 77 section rules; seven case lists
  `CASES` L190, `READ_CASES`, `WORKER_LOG_CASES`, `ACTIVITY_CASES`, `INDEXER_LEASE_CASES`, `INDEX_CHANGES_CASES`,
  `WORKSPACE_READ_CASES`, each with a `run_*_case` match and `run_all_*`) and `crates/htui-orch/src/conformance.rs`
  (26.3K; ≈590 fns; `CASES` L781, `run_case` L1370, `run_all` L1630; inline `tests`, `fanout_paths`, `recovery_paths`,
  `concurrency_paths`). One task per file.
- **Approach**: `CASES`, the `run_*case*` dispatchers, `run_all*` and the harness traits stay in `conformance.rs`; the
  case fns move with `split` into `conformance/<area>.rs` by the existing section rules. The dispatchers reach them
  through `use <area>::*;` lines in the parent, and each moved case fn needs `pub(super)` (a visibility edit; add a
  `--vis pub(super)` option to `split` so it is mechanical and `verify` normalises it). The orch file's four inline test
  modules `extract` with paths kept. `verify` proves it as in M1 (no test-list change expected for the core suite: its
  cases run from `htui-core`/`htui-store` integration tests by name, not as test paths).
- **Risks**: the core `every_cross_referenced_test_name_exists` reads `include_str!("conformance.rs")` as `SELF` and
  must read `conformance/**` too (as D9 did for `mem`); `pg_conformance` sits near the debug stack limit (MOD-137 boxed
  every `run_case` arm): a pure move keeps frames, but check `pg_conformance` alone against the base if it overflows;
  the case lists are named by string in other crates' tests (unchanged, `CASES` stays).

## M3 — giant impl blocks by area (outline; plan in detail after M2)

- **Scope**: `impl Engine` in `engine.rs` (≈13.6K after M1), `impl WriteStore for MemStore` and the inherent
  `impl MemStore` in `mem.rs` (≈17.7K), `impl WriteStore for PgStore` in `crates/htui-store/src/pg/write.rs` (17.9K, no
  tests), and whatever stays large in `agent_worker.rs`/`store_worker.rs` after M1 (measure first).
- **Approach**: inherent impls split freely: several `impl Engine { … }` blocks in `engine/<area>.rs`, the moved methods
  `pub(super)` (or `pub(in crate::engine)`) so siblings still call them. A trait impl cannot be split across files: the
  `impl WriteStore for PgStore` block keeps one thin delegating method per trait method, the body moving to an inherent
  `impl PgStore` in `pg/write/<area>.rs`. The delegations are generated by the script from the signatures (never
  retyped), and `verify` learns to pair a trait method with its delegate.
- **Risks**: an extra `async fn` layer per call can grow debug-build stack use (futures are moved by value at
  `opt-level = 0`) exactly where engine walks and `pg_conformance` sit at the 2 MiB limit: prefer a delegate that returns
  the inner future without awaiting (`fn m(&self, …) -> impl Future<…> { self.m_impl(…) }`, if the trait's shape allows),
  and measure the walk tests and `pg_conformance` against the base; `prompt_digest`'s engine scanner (F4) counts
  `to_value(self.parts.scrubber` in `engine.rs` only and must read `engine/**`; `crates/htui-store/src/pg/read.rs:5306`
  `include_str!("write.rs")` (`delete_workspace_live_literal_matches_run_status`, searches for
  `async fn delete_workspace_once(`) must read `pg/write/**`; the `.sqlx` offline cache keys on the
  literal query text, so a moved `query!` keeps its entry only if its SQL is byte-identical (it is, in a move).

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

## Risks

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

## Acceptance (M1)

- [ ] T1: unit tests and `selfcheck` on the seven files pass
- [ ] T2–T5: `verify` passes for each file (canonical items equal, tests one to one, cargo list = static list), the moved
      tests pass, clippy and fmt clean on the crate, scanner tests pass
- [ ] engine.rs, agent_worker.rs, mem.rs, store_worker.rs hold no inline test module; no new file over ≈2.6K lines
- [ ] One commit per task, each body carrying its verify summary; no file outside the task's **Files** touched
