# Plan: MOD-166 M1 - Memory freshness facts and sweep

**Source PRD**: `.claude/prds/mod-166-memory-freshness.prd.md`
**Selected Milestone**: 1 (Freshness facts and sweep)
**Complexity**: Large
**Routing**: PRD (C2, C4), ultracode for implement (lane shape), `/handoff-run` 2026-11-17.
**Blueprint**: `.claude/plans/mod-166-m1-freshness.blueprint.md` (`code-architect`, D1-D9). The blueprint's
D-sections are the design; this plan records the gate answers, the amendments and the task split.
**Status**: fact-checked (68 claims, 10 SQL probes; amended A1-A6).
**Outcome (2026-11-18)**: built (T1-T6, `0fce5705`..`1260e3a5`); `rust-reviewer` in two areas (1 High, 5 Medium, 20 Low), all applied in fix round F1/F2 (`badd181a`..`18545d9d`) except one deferred low (tie test in `a_capture_pins_the_repo_that_keeps_the_most_paths`). Gate: green except the known `cache::the_spawned_refresher_passes_and_follows_the_scope` load flake (owed on the host).

## Summary
Memory entries gain requirement stamps, an optional path pin (repo, commit, up to 5 paths, the box that
wrote it), a trusted flag, a `person_touched` flag and a suspicion (reason, since). A run's capture turn may
name paths and requirement keys. Code keeps only paths that exist at the run's newest commit and keys the
run's item cites, and the store stamps them from rows. A pure judge in `htui-core` decides Keep, Flag(reason)
or Retire. An hourly arm of the worker runtime's `sweep_once` applies the judge per box: it checks pins
against the checkout's local default branch, using three-dot `git diff --name-only`. Every write is a
compare-and-set with a revision. A new setting `memory_suspect_retire_days` (default 14, app and project
rungs) sets the auto-retire period.

## Shared decisions (every brief carries this section)

**Gate answers (maintainer).**
- From the PRD gate, 2026-11-17:
  - The capture turn names requirement keys, and code keeps those the run's item cites.
  - The capture turn names paths, and code keeps those that exist at the pinned commit. No valid path
    means no pin.
  - Person entries may go suspect, never auto-retire, and the model may only re-confirm them.
  - Demotion is a suspect trigger, and trusted entries are exempt from it.
  - Person pins arrive in M3.
- From the plan, 2026-11-17:
  - **Q1:** a sweep-written revision has no author. `memory_entry_revision.author_id` becomes nullable,
    and a CHECK allows NULL only for `suspect_pin`, `suspect_requirement`, `suspect_usage` and
    `auto_retired` (blueprint D1).
  - **Q2:** a pinned commit missing from the sweeping box's clone counts as stale only on the pin's own
    box (`pin_box_id`). Every other box answers `Unknown` (blueprint D7).
  - **Q4:** once a person has amended, re-confirmed or trusted a run's entry, it is protected like a
    person's entry: a capture never supersedes it and the sweep never auto-retires it (`person_touched`,
    blueprint D3).
- Taken as recommended, with no question asked:
  - **Q3:** three-dot comparison (merge-base to the default branch head). A squash collect may cause one
    false alarm.
  - **Q5:** the trust label in prompts waits for M3.

**Design.** Blueprint D1 (migration `0046_memory_freshness.sql`), D1a (count pins), D2 (model), D3 (who
holds an entry), D4 (store verbs), D5 (judge), D6 (capture output), D7 (pins at capture and in the sweep),
D8 (sweep runner), D9 (setting). Each brief carries the D-sections its task needs, verbatim.

**Amendments to the blueprint.**
- **A1 (M2 note).** `reconfirm_memory_entry` sets `person_touched = true`, because it is the person's verb.
  M2's model re-confirm must not use it as is: it needs a variant or flag that leaves `person_touched`
  alone. M1 builds only the person form.
- **A2 (T1).** `MemoryRevision.author_id: Option<UserId>` breaks three more conformance asserts, at
  `store/conformance.rs:38103`, `:38366` and `:39098`: `(author_id, box_id)` against `(ids::USER, ..)`.
  Each becomes `Some(ids::USER)`. T1 owns them, together with :37787 and :38995.
- **A3 (T3).** Changing the signatures of `parse_capture`, `capture_prompt` and `into_new` breaks their
  orch callers at `htui-orch/src/engine/capture.rs:329`, `:386` and `:462`. T3 updates those call sites
  with stubs (`&BTreeSet::new()`, `&[]`, `None`) so the workspace keeps compiling, and T5 replaces the
  stubs. T3's check adds `cargo check -p htui-orch --all-features --tests`.
- **A4 (T2).** Flag and auto-retire write a NULL author, so the internal `MemoryEdit.author_id` becomes
  `Option<UserId>` in both stores:
  - MemStore `mem.rs:10984`, with `require_user` at `mem.rs:11272` applied only when `Some`;
  - Pg `pg/write.rs:1484`, whose bind at `:1638` becomes a nullable bind.
- **A5 (T1).** The holder lookup (`pg/write.rs:14028-14041`) is a `query!`. Reading `person_touched`
  changes its text, so it needs its own `.sqlx` entry.
- **A6 (T2, T4, T5).** Prose pins move along with their counts:
  - htui `prompt_settings.rs` "fourteen" at :105, :154, :291, :340, :349, :699, :704, :709, :715,
    :863-871, :1052, :1143, :1207, :1218, :1434 and :1495;
  - the orch case prose sums at `fake_conformance.rs:19ff` and `conformance.rs:20783`;
  - core `store/worker.rs`'s doc sub-counts (16 / 11 / 39) along with its "89".
- **Line drifts:**
  - `sweeping` is at runtime.rs:251;
  - the `SettingKey` enum is at :199-239;
  - `project_reach` is at :1360;
  - the `MemoryEntry` literals are at fixtures :820, mem :11139, rows :752 and settings_memory :43;
  - the `MemoryRevision` decode is at write.rs:1542.

**Conventions** (as MOD-164).
- Write tests first.
- A `Constraint` refusal carries a stable code word.
- Store cases go in `CASES` with a `run_case_inline` arm. Orch cases go in `capture_case` or the new module.
- After changing a Postgres query, regenerate `.sqlx` with `cargo sqlx prepare` against a migrated scratch
  database. In the sandbox that is
  `psql -h localhost -p 5439 -U postgres`; see `docs/hr-sandbox.md`.
- Commit after each green sub-step.

## Execution shape
- **Lane A, serial on `hr/MOD-166`:** T1 (foundation, verified), T2 (foundation, verified), T3, T5, T6.
  - T1 and T2 share the store files.
  - T2 and T3 share `capture.rs` (`into_new`).
  - T5 and T6 share `isolate/git.rs` and `htui-orch/src/lib.rs`.
  - T6 depends on T3's judge and T4's resolver.
- **T4 (setting)** shares no file with T1, T2, T3 or T5. T6 only calls T4's resolver, so T4 runs first in
  lane A. It is small, and a worktree lane would cost about 10 G of `target/`. Lane order:
  **T4, T1, T2, T3, T5, T6**.

## Tasks
Task sections are blueprint §(b) T1 to T6 verbatim (files, tests first, check), with these additions:
- **T1** is **foundation**: verify, attack the backfill and the D3 holder change.
- **T2** is **foundation**: verify, attack compare-and-set and refusal ordering, MemStore/PgStore parity,
  and stamps taken from rows.
- **T6:** the worker arm's check also runs `cargo clippy -p htui-worker --all-features --tests`.

## Validation
`bash scripts/gate.sh` once on the main thread after the lane.

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| Migration renumber at collect | High | Known: renumber and move the D1a pins. |
| Settings key shift (index 14) moves many pins and snapshots | Medium | T4 owns them all; full insta run in its check. |
| The three-dot diff misses a change on an unusual history | Low | Real-git tests for unmerged, `--no-ff` and main edits. |
| The sweep's git work on a large repo | Low | Hourly; memo per (entry, version) and head; a tracked task, never inside the tick. |

## Verified claims
A fact-check agent ran on 2026-11-17 over the blueprint's §(d) table and every D-section touch point. It
checked 68 tree claims and 10 SQL probes. **All true; six had line drifts**, listed under "Line drifts"
above. The missed touch points became A2 to A6.

| claim | verdict | evidence |
|---|---|---|
| Person-held test is `source == Person \|\| version > 1`, with exactly two callers | true | `store/traits.rs:4885`; `mem.rs:11365`, `pg/write.rs:14047` |
| `memory_entry_revision.author_id` is NOT NULL; no system user exists | true | 0022:62; `git grep -i system_user` finds nothing |
| Latest migration 0045; pins at the listed lines; `TABLES` 64; pg_criteria list of 33 | true | connect.rs:140,155,241; migrations.rs:152,4621,4722,4731,4754,4906; :43; pg_criteria.rs:3461 |
| `EXPECTED_CASES` 395; orch `CASES` 288 | true | pg_conformance.rs:93; fake_conformance.rs:18, conformance.rs:20782 |
| Five `query_as!` decodes plus one holder `query!` | true (A5) | read.rs:1227; write.rs:1501,1583,1655,1816; :14028 |
| Fake commits are not hex; `commit_hash` has no CHECK | true | fake.rs:944; 0033:41 |
| A withdraw bumps a requirement's version; no requirement delete verb | true | mem.rs:10487; 0035:14 |
| `item_requirements` is ReadStore only; `memory_entries` is on WorkerStore | true | traits.rs:307; worker.rs:218 |
| Exactly four Isolator implementors | true | fake.rs:951, real.rs:2018, gix_isolator.rs:2022, landing.rs:560 |
| `name_only` takes no pathspec; `branch_target`, `has_commit` and `is_ancestor_of` exist | true | git.rs:1201, :3131, :2653, :1451 |
| `sweep_once` gates on the executor role first; `with_clock` exists | true | runtime.rs:2295, :1572 |
| Prompt and freeze select Active only | true | prompt/memory.rs:30; graph.rs:917 |
| SettingKey: 17 keys; `as_rows` 14; `app_keys` 14; the new key sorts to index 14; only three exhaustive matches | true | settings.rs:243,419,1133,1727; prompt.rs:1272 |
| `RawEntry` is `deny_unknown_fields` (needs `#[serde(default)]`); parse/prompt/into_new signatures | true | capture.rs:562, :592, :360, :465 |
| `Requirement::key_is_valid`; `ItemCitation` carries the requirement | true | requirement.rs:171, :384 |
| `amend_memory_entry` is called only from person paths in production | true | htui/src/memory.rs:169 (orch only in tests) |
| **Probe:** the D1 SQL applies on a v45 database | true | scratch database `mod166_probe` (created, probed, dropped) |
| **Probe:** the backfill marks only run entries with an `amended` revision | true | 3 seeded rows, `UPDATE 1` |
| **Probe:** each new CHECK refuses what it names and accepts valid rows | true | suspect, pin, stamps, baseline and revision-author probes |
| **Probe:** a new column moves `updated_at`; a counters-only update does not | true | 0033's trigger WHEN clause |

Task independence: the lane is serial. The file sets intersect as the blueprint's "File overlaps" says,
plus A3, which puts T3 and T5 both on `engine/capture.rs`. T4 intersects no other task, so it runs first.

## Acceptance
- [ ] T1-T6 complete with their checks green
- [ ] Gate green (or known flakes named)
- [ ] rust-reviewer findings applied or deferred with the maintainer
