# CLEAN-13 - Split the giant, most-changed Rust files into logical modules (done, 2026-11-27)

**Requirements:** none (a refactor, no behaviour change).
**Origin:** the 2026-11-26 transcript profile: 69% of what implementers read came through `git show`/`sed` windows
over the seven largest, most-changed files.

**What was done.** Run in a sandbox on `hr/CLEAN-13`, routed as a plan, three milestones. Plan
`.claude/plans/clean-13-split-giant-files.plan.md` (M1 D1–D11, M3-D1..D13, M2-D1..; briefs under
`clean-13-split-giant-files.briefs/`). Maintainer decisions (2026-11-26): **every file the item touches ends at
≤ 3K lines**, production code included, and M3 runs before M2. No code was retyped by an agent: every cut was made
by `scripts/split-rs.py` and proved by its `verify`.

- **The splitter (`scripts/split-rs.py`, tests `tests/hr/test_split_rs.py`).** Python 3, stdlib only, Rust-aware
  lexer. Commands: `outline [--impl]`, `extract`, `split [--vis] [--impl] [--append]`, `delegate`, `hoist`,
  `verify`, `selfcheck`. `verify --base <rev> --crate <pkg> <file>` proves a split: the multiset of rustfmt-canonical
  items and impl members per module is unchanged (modulo one inserted module, `super`/`self` chains resolved),
  each item's effective visibility scope is unchanged, every delegate equals the generated one and its body renamed
  back equals the original member, every moved item wider than its parent's private scope is re-exported by a glob
  at least as wide, and the test list is the same tests one to one (cargo's list compared too). M1 `a4ce0117`; M3
  extension (impl members, `--vis`, `delegate`) `ece492067`; fixes F3 `f920ed9f2` (new `mod` declarations checked;
  `cfg(all(test, ..))` read as a test module).
- **M1 — inline tests out by topic** (`a4ce0117`..`58d6f980`). `engine.rs` 36.0K → 13.6K, `agent_worker.rs` 24.3K →
  8.7K, `store/mem.rs` 27.0K → 17.7K, `store_worker.rs` 11.6K → 5.9K: each `mod tests` became `<stem>/tests/mod.rs`
  plus one child per topic (nested modules kept their paths), byte for byte. mem's name scanner reads `mem/**` (D9).
- **M3 — production code by area** (`ece492067`..`278fa6048`, phase note `1c5e1b150`). `engine.rs` 13.6K → 2.3K
  (6 children), `mem.rs` 17.7K → 1.3K (13), `pg/write.rs` 17.9K → 2.2K (12; 198 of 218 `WriteStore` members
  delegated as `fn m(..) -> impl Future<..> { self.m_impl(..) }`, no extra awaited layer), `agent_worker.rs` 8.7K →
  2.1K (6), `store_worker.rs` 5.9K → 1.4K (3). Moved items keep their reach (`pub(super)` for a formerly private
  item, globs re-export), structs stay in the parent. The engine scrubber pin reads `engine/**` and counts 5 sites.
  T9 landed as six area commits plus a proof commit instead of one.
- **M2 — conformance suites by area** (`3566c0e2d`..`e94954f4e`). `htui-core` `store/conformance.rs` 59.7K → 1.7K:
  32 area children plus `dispatch.rs` (`run_case_inline` and `boxed`, moved unchanged); the seven case lists,
  their dispatchers and `run_all*` stay whole in the parent, so case order, names and the `&[&str]` type that
  `pg_conformance` shards on are unchanged (`b8672e267`, verify "904 items identical, tests 9/9"). The name scanner
  `every_cross_referenced_test_name_exists` reads `conformance.rs` plus `conformance/**` at run time, landed first
  (`8dd6bed56`). `htui-orch` `conformance.rs` 26.3K → 2.4K: its four inline test modules extracted with their paths
  kept, the cases in 15 area children, the `Place*` impls with `placement` (`78155f377`, verify "711 items
  identical (53 members), tests 25/25"). T12 and T13 ran as parallel lanes (worktree, merged `0a908d6b9`).

**Review.** `rust-reviewer` per milestone. M1 and M3: findings applied (M3 fix rounds F3/F4). M2: approved, four
low doc findings applied (`e94954f4e`).

**Checks.** Per milestone, on the merged tree: `split-rs.py verify` per file, nextest on the touched crates
(M2: htui-core + htui-orch 3262 passed; htui-store consumers 284/285, the miss being the known load flake
`cache::the_spawned_refresher_passes_and_follows_the_scope`, which passed alone), clippy with and without
`--all-features` (plus `--lib --tests`), `cargo fmt --check`, `cargo doc`, `htui-agent` `extensibility`. Owed on the
host: the full gate on the merged tree. Open branches that edit any of these files conflict on every moved hunk:
rebasing one means re-applying its edits in the new file.

**Found on the way.** Three `htui` tests fail on the base too (the refusal now says the project has no repos instead
of naming the path): filed as MOD-191.
