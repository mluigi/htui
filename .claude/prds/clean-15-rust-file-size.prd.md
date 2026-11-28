# CLEAN-15 — Re-split the Rust files over 3K lines and keep them split

> Routed as **PRD** by `/handoff-run CLEAN-15` (criteria C3 and C4 fired; at the threshold, low confidence:
> C3 is two scoping questions the item itself defers). Accepted by the run 2026-11-28, host checkout `main`
> at `cc558ee58`. Ultracode for the implement phase (Shape: workflow). Origin: CLEAN-13
> (`docs/decisions/clean/clean-13.md`). Requirements: none (a refactor, no behaviour change).
> PRD gate: maintainer accepted the recommended answers to Q1-Q3, 2026-11-28.

## Problem

CLEAN-13 took seven giant files to ≤ 3K lines and two days later 57 Rust files are over 3K again (39 in
`src`, 18 in `tests`; 18 of them over 5K; the largest `runs.rs` is 11.3K, the largest test file
`pg_criteria.rs` 17.5K). Nothing stops them growing: every agent run that reads one pays for a window of it,
and every branch that edits one conflicts on a large hunk. CLEAN-13's cause was the same and its fix was a
one-off split with no rule behind it.

## Evidence

- CLEAN-13's origin: the 2026-11-26 transcript profile, 69% of what implementers read came through
  `git show`/`sed` windows over the seven largest, most-changed files (`docs/decisions/clean/clean-13.md`).
- Measured at `cc558ee58` with `git ls-files '*.rs' | xargs wc -l`: 57 files > 3000 lines (39 src, 18 tests),
  18 > 5000. The top eleven production files are 5.4K to 11.3K.
- The splitter exists and is proven: `scripts/split-rs.py` with `verify` (CLEAN-13; tests
  `tests/hr/test_split_rs.py`).
- No file-size check exists in `scripts/gate.sh`, `.claude/rules/` or clippy config (searched; none).

## Users

- **Primary**: the coding agents (Claude Code, Cline) that implement and review items in this repo, and the
  maintainer reading diffs and merging branches.
- **Not for**: end users of the TUI; nothing they see changes.

## Hypothesis

We believe **a cap on Rust file length, enforced by a ratcheting gate step and stated in a path-scoped
rule, plus a re-split of the 57 files over it,** will **keep agent reads and merge conflicts small** for
**the agents and the maintainer working in this repo**.
We'll know we're right when **no Rust file in `crates/` is over 3000 lines, the gate fails the first
commit that takes one over, and the full test suite is unchanged (same test list, same snapshots)**.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Files over the cap | 0 (from 57) | the gate's `file-size` step; `wc -l` sweep |
| Behaviour unchanged | every split proved; same tests one to one; same snapshot content | `split-rs.py verify` per file; nextest + doctests per milestone; no `.snap` content diff |
| A new over-cap file cannot land | gate step fails, with its self-test | `gate.sh --self-test` cases |
| The baseline only shrinks | a file may not grow past its baseline; an entry is removed when its file is ≤ cap | self-test cases; the final baseline is empty |

## Scope

**MVP** — five milestones. (1) The rule and the ratchet gate, first, so nothing grows while the splits run.
(2) Production files over 5K (11 files). (3) Production files from 3K to 5K (28 files). (4) Test files over
5K (7 files). (5) Test files from 3K to 5K (11 files). Every cut is made by `split-rs.py` and proved by
`verify`; no agent retypes code.

Decisions taken at the PRD gate (maintainer, 2026-11-28, recommended answers):

- **Q1 — the cap is 3000 lines for every Rust file, tests included.** One number in the rule and the gate.
  A test file that owns insta snapshots is split with its snapshots renamed to the new module path (a
  scripted `git mv`); the snapshot content is not touched.
- **Q2 — no permanent exemptions.** `store/traits.rs`, `keys/catalogue.rs`, `htui-agent/src/conformance.rs`,
  `fixtures.rs` and `coordinator_conformance.rs` count. A conformance case list, its dispatchers and its
  `run_all*` stay whole in the parent as CLEAN-13 left them, so a list that fits under the cap stays one
  piece; `traits.rs` splits by trait area behind `pub use` re-exports.
- **Q3 — all 57 files, rule and gate first.** The baseline allowlist is created in milestone 1 holding all 57
  files at their current length; each later milestone deletes the entries it clears.

**Out of scope**
- Files under 3000 lines, however busy (a lower cap is a later decision).
- Non-Rust files (SQL migrations, markdown, scripts).
- Any behaviour, API or visibility change beyond what `verify` allows (a moved item keeps its reach).
- Renaming or reorganising modules that are not over the cap.
- A clippy lint for function length (`too_many_lines`): a different problem.

## Delivery Milestones

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | File-size rule and ratchet gate | `rust-file-size` rule (both copies), `AGENTS.md` pointer, `file-size` gate step in `gate.sh`/`gate.ps1` with a shrink-only baseline of the 57 files and self-tests | complete | `.claude/plans/clean-15-rust-file-size.plan.md` (T1-T4) |
| 2 | Production files over 5K | 11 production files at ≤ 3K, each proved by `verify` | complete | `.claude/plans/clean-15-rust-file-size.plan.md` (T5-T15) |
| 3 | Production files 3K to 5K | 28 production files at ≤ 3K | complete | `.claude/plans/clean-15-rust-file-size.plan.md` (T16-T23) |
| 4 | Test files over 5K | 7 test files at ≤ 3K, snapshots renamed with their tests | complete | `.claude/plans/clean-15-rust-file-size.plan.md` (T24-T30) |
| 5 | Test files 3K to 5K | 11 test files at ≤ 3K; the baseline is empty | complete | `.claude/plans/clean-15-rust-file-size.plan.md` (T31-T34) |

## Open Questions

- [x] Q1 — Does the cap apply to tests? **Yes, 3000 for all** (maintainer, 2026-11-28).
- [x] Q2 — Do `store/traits.rs`, `keys/catalogue.rs`, the conformance and fixture files count? **Yes, split by
  area, no exemptions** (maintainer, 2026-11-28).
- [x] Q3 — Scope and order. **All 57, rule and gate first** (maintainer, 2026-11-28).
- [x] Q4 — Line counting: `wc -l` of the file as committed, blank lines and comments included; the gate counts
  with `awk 'END{print NR}'` / `ReadAllLines().Length`, the same number for a newline-terminated file (plan D1, T2).

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A split moves a snapshot-owning test and its `.snap` name no longer matches | High | Medium | Snapshot rename is a task step; insta fails the test on a missing snapshot; `verify` compares the test list |
| A branch with edits to these files lands mid-run and conflicts on every moved hunk | Medium | Medium | The worktree is clean at the start; run per milestone, merge between milestones; the baseline rejects growth |
| `pub use` re-exports widen or narrow an item's reach | Medium | Medium | `verify` checks each item's effective visibility scope |
| A very long split (57 files) loses fidelity across agents | Medium | High | One proof per file; a task never retypes code; nextest on the touched crates per milestone |
| The baseline file rots: stale entries, or entries copied to hide growth | Low | Medium | The step fails on an entry whose file is ≤ cap or missing, and on any file longer than its entry |

---
*Status: COMPLETE — five milestones shipped (2026-11-28); write-up `docs/decisions/clean/clean-15.md`. One file (`write_store.rs`) stays over the cap by maintainer decision, CLEAN-16.*