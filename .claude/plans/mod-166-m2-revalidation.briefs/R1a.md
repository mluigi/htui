# MOD-166 M2 fix round R1a - store side (rust-reviewer findings, 2026-11-18)

Read this brief once; it is your complete specification. Range under review: `git diff 87a69451..HEAD`.
For context on a rule, the plan `.claude/plans/mod-166-m2-revalidation.plan.md` D3-D5 may be read (only those).
**Confirm each finding against the code before acting.** If one is wrong, say so in `rejected_findings` and do not change it.

## Findings to fix

**S1 (low) - Pg refusal order in `revalidate_memory_entry` (`crates/htui-store/src/pg/write.rs` ~14870-14903 `revise_memory_entry_on`, doc ~14769).**
MemStore refuses another project's entry first (`NotFound{memory_entry}`). Pg checks the project only after `memory_cas_head`, so a
foreign closed entry at the matching version answers `Constraint(memory_entry_closed)` and a foreign entry at a version with no
revision answers `NotFound{memory_entry_revision}`. That breaks the contract at `traits.rs` ~3359 and leaks state across projects.
Fix: check the project straight after the `FOR UPDATE` select, before the version comparison (e.g. `memory_cas_head` gains
`only_project: Option<ProjectId>`; other callers pass `None`). Fix the Pg doc. Extend
`revalidate_refuses_a_lost_fence_a_wrong_step_and_a_foreign_entry` with a closed foreign entry at its version and a foreign
entry at a version with no revision (both must be `NotFound{memory_entry}` on both stores).

**S2 (low) - `write_run_memory` doc (`crates/htui-core/src/store/traits.rs` ~3226-3231).** Step 2 still says "keyed
`capture`"; the D5 note sits under step 3; heading and divider say capture only. Step 2 becomes "keyed `capture` or
`revalidate` (MOD-166 M2 D5), else `Constraint(MEMORY_NEEDS_A_CAPTURE_STEP)`"; drop the stray note; fix the heading.

**S3 (medium, from both reviewers) - an amend has no compare-and-set.** D3 says every write of the turn is compare-and-set on
the version read at row start; D5 sends the amend through `write_run_memory`, which supersedes whatever is live under the
subject with no version check. Failures: a concurrent re-confirm (v3 -> v4) is superseded silently; a person's or the sweep's
retire in the window makes the amend `Created` a new active entry, undoing the retire; two overlapping runs supersede each
other's fresh entries.
Fix: `NewRunMemory` gains `supersedes: Option<(MemoryEntryId, i32)>` (default `None`; capture passes `None`, behaviour
unchanged). When `Some((id, version))`, step 5 of `write_run_memory` requires the live holder of the subject to be exactly that
id at that version, else it refuses with a new constraint code `MEMORY_SUPERSEDE_MOVED` (no write, no new entry); a missing or
closed holder refuses the same way (never `Created`). The check happens under the same lock (Mem) / transaction with the
holder row `FOR UPDATE` (Pg). The person-holds rule still applies first (an amend of a held entry answers `PersonHolds`).
Prefer a constraint code over a new `RunMemoryWrite` variant (no exhaustive `match` elsewhere moves). Update the `capture.rs`
struct literal(s) with `supersedes: None`, and every other `NewRunMemory { .. }` literal in the workspace.
Conformance cases (Mem and Pg, registered in the case-name list and dispatch, and the case-count pins in the two test files
that pin 425): supersede at the right version works; a stale version, a retired holder, and no holder each refuse with
`MEMORY_SUPERSEDE_MOVED` and write nothing; `supersedes: None` keeps today's behaviour.

## Files you own
`crates/htui-core/src/model/memory.rs`, `crates/htui-core/src/store/traits.rs`, `crates/htui-core/src/store/mem.rs`,
`crates/htui-core/src/store/conformance.rs`, `crates/htui-core/src/capture.rs` (literal only), `crates/htui-store/src/pg/write.rs`,
`crates/htui-store/.sqlx/**`, any test file holding the conformance case-count pin, and every other `NewRunMemory` literal
(`git grep -n "NewRunMemory {"`). Do not touch `crates/htui-orch/src/engine/revalidate.rs` beyond adding `supersedes: None` to
its literal so it compiles; R1b uses the new field.

## Check
`cargo test -p htui-core --all-features --test it store::` ; `cargo test -p htui-store --all-features --test it pg_conformance`
(or the Pg conformance target that runs the htui-core cases; find its name with `git grep -n run_case_inline crates/htui-store/tests`);
`cargo sqlx prepare --check` against a scratch DB migrated through 0051; `cargo check --workspace --all-features --tests`;
clippy and rustfmt on touched crates. Mark the commit subjects `MOD-166 M2-R1a`.
