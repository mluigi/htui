---
paths:
  - "crates/**/*.rs"
  - ".claude/rules/rust-file-size.md"
  - ".clinerules/rust-file-size.md"
---

# Rust File Size Rule

Governs every Rust file under `crates/`. Read this before adding to one that is long, or before
creating one that will be. Adopted by CLEAN-15.

## The cap

A Rust file is at most **3000 lines**, counted as `wc -l` of the committed file. It covers every
`.rs` file under `crates/`, tests (`tests/it/**`, inline `mod tests`) included. There is no
exemption: an item too big to cut by area (one function, one trait body, one table) is a maintainer
decision, not a reason to skip the cap. The one decision so far is `WriteStore` (one trait of about 3,700 lines, in
`crates/htui-core/src/store/traits/write_store.rs`), kept whole in the baseline until a follow-up item splits the trait
into area subtraits (CLEAN-15 D9).

A file under 3000 lines is not a target. Do not split a file to make it shorter than the cap, and
do not pad or merge to reach it. The cap is a ceiling so that a file stays readable and an edit
stays reviewable.

## When an edit would cross it

Split the file by area first, in its own commit, then make the edit.

- Split with `scripts/split-rs.py` only (`outline`, `extract`, `split`, `delegate`, `verify`;
  its header documents every mode). Nobody retypes moved code. `verify --base <rev>` must pass
  before the commit.
- Never grow a file listed in `scripts/file-size-baseline.txt`. The baseline is shrink-only: a
  listed file may get shorter and leaves the list once it is at most 3000; no entry is ever added
  or raised (the one exception is a one-line edit to a source-scanning test list that a split itself needs, named in its commit). One `<lines><TAB><path>` per line; lines starting with `#` are comments.
- The gate step `file-size` enforces both: a file over 3000 lines that is not baselined fails, and
  so does a baselined file longer than its recorded size.

## How to cut

- **Layout.** `foo.rs` keeps its path and gains `foo/<area>.rs` children; a `mod.rs` file gains
  siblings in its own directory; an `it` test module `settings.rs` gains `settings/<area>.rs`.
  An inline `mod tests` becomes `foo/tests.rs`, or `foo/tests/mod.rs` plus one child per topic when
  one file would still be too long. An area is one of the file's own seams, named by a noun the
  next reader would search for, never "part 1 / part 2". Aim for a parent and children of at most
  2,500 lines.
- **Reach.** A moved item keeps its visibility scope (`split --vis`) and the parent re-exports
  with a glob at least as wide, so `crate::a::b::Item` paths and callers do not change. A new test
  file under `crates/htui/src` carries `#![cfg(test)]` (`extract --inner-cfg`).
- **Paths relative to the file.** An item using `include_str!`, `include_bytes!`, `file!()` or
  `#[path]` stays in its file: `git grep -n 'include_str!\|include_bytes!\|#\[path'` before cutting.
- **Snapshots.** insta names a snapshot after its module path and keeps it in the `snapshots/`
  directory beside the source file of the assertion, so a moved test needs its `.snap` renamed or
  moved. Run `scripts/snap-move.py`: it uses `git mv` and refuses any snapshot whose body would
  differ. No `.snap` body changes in a split.
- **No behaviour change.** Bodies, signatures and test names stay as they are.

## Distribution

**This rule has two identical copies**, like `workflow-docs.md`: `.claude/rules/rust-file-size.md`
for Claude Code and `.clinerules/rust-file-size.md` for Cline. Edit both together;
`validate-workflow-docs`'s `rule-copy` check fails when they differ.
