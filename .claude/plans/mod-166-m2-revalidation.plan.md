# Plan: MOD-166 M2 - Re-validation turn

**Source PRD**: `.claude/prds/mod-166-memory-freshness.prd.md`
**Selected Milestone**: 2 (Re-validation turn)
**Complexity**: Large (6 tasks, ~30 files; one serial lane)
**Routing**: plan path (PRD gate passed in M1), `/handoff-run` 2026-11-18, sandbox `hr/MOD-166`. Models all inherit.
**Status**: fact-checked 2026-11-18 (13 claims: 8 confirmed, 3 partly, 2 falsified; amended A1-A9 below).
**Outcome (2026-11-18)**: built (T1-T6, `ca166acb`..`b29bbf5e`); `rust-reviewer` in two areas (3 Medium, 6 Low), applied in fix round R1a/R1b (`3a861b94`..`ec443c3d`), plus A10. Gate 10,214/10,216: the known `cache::` flake, and the R1b count pin fixed after it. Deferred low: R1b's two amend-window engine cases do not pin the window; the store conformance does.

## Summary
At the end of a run, after MOD-164's capture, the engine runs one more internal stage row, `revalidate`, on
the run's frozen light model. It reads up to `MEMORY_REVALIDATE_CAP` suspect entries of the run's project.
htui builds the evidence pack itself: the entry and its evidence, the diff of its pinned paths from the pin
to the default-branch head, the changed requirement text, and for a usage suspect the counters. The model
answers per entry: re-confirm, amend or retire. Code checks the answer and writes it through one fenced
store verb. A person's entry can only be re-confirmed: an amend or retire answer leaves it suspect, with the
model's reason kept for M3 to show. The turn never changes the run's outcome.

## Shared decisions (every brief carries this section)

**Carried from the PRD gate (2026-11-17), unchanged.** Host is the project's next run's end, after capture,
as its own step row, no maintenance run kind. Person entries: model may only re-confirm. Trusted entries
(plan addition, D4): the model may re-confirm them, but its retire answer is refused and left suspect, as a
person's is, because trust is a person's call.

**Plan decisions** (the PRD's open questions that concern M2):
- **D1. A new stage row, not a second `capture` row.** Key `revalidate`, reserved position `-5`
  (`REVALIDATE_KEY`, `REVALIDATE_POSITION`). `chk_run_step_stage` binds the four keys and positions -4..-1,
  and `is_capture_row` matches on key alone, so a second row under `capture` would be taken for the capture
  row at the next end. Needs migration `0051_memory_revalidation.sql` (a `0049` is on main; renumber at
  collect if main moved): widen the CHECK to -5..-1 with five keys.
- **D2. Same switch.** Re-validation runs when the run's snapshot froze a `capture` block, i.e. the
  `memory_capture` switch was on at `StartRun`. No setting of its own (the PRD default). Same other gates as
  capture: run not ending `cancelled`, still live, has an item.
- **D3. Which entries, and the once-only rule.**
  - Candidates: the project's `suspect` entries, oldest `suspect_since` first, at most
    `MEMORY_REVALIDATE_CAP` (5; MOD-169 tunes).
  - An entry the model already declined (`suspect_note` set) is not offered again until a revise clears the
    note (a person's re-confirm, amend, trust). This stops a person's suspect entry burning tokens every run.
  - Every write is compare-and-set on the `version` read at row start. An overlapping run that moved the
    entry first gives `Diverged`, counted and skipped. That is the whole overlap rule; no lease.
  - At most one `revalidate` row per run: a leftover `pending`/`running` row is interrupted, never re-run
    (the capture rule). A project with no run to end never re-validates: auto-retire covers run entries.
- **D4. The store verb** `WriteStore::revalidate_memory_entry(fence: StepFence, step: StepId, id, expected_version, answer: MemoryRevalidation) -> Result<MemoryUpdate>`.
  `MemoryRevalidation` is `Reconfirm { pin_commit: Option<String> }`, `Retire`, `Decline { note }`.
  - **Reconfirm** is A1's variant: it restamps, rebaselines, clears suspect and moves the pin like
    `reconfirm_memory_entry`, but leaves `person_touched` and `trusted` alone, with `author_id` NULL and
    revision reason `revalidated`.
  - **Retire**: refused (`Constraint(MEMORY_NOT_MODEL_RETIRABLE)`) for an entry that is a person's
    (`source = person` or `person_touched`) or `trusted`; otherwise `suspect -> retired`, author NULL,
    reason `revalidation_retired`.
  - **Decline** (model amend/retire answer on a held entry): sets `suspect_note` (scrubbed, at most
    `MEMORY_SUSPECT_NOTE_MAX` = 300 chars), keeps the entry `suspect`, `version + 1`, reason
    `revalidation_declined`. Any other revise clears the note.
  - The step must be the run's `revalidate` row and the fence must hold (the `write_run_memory` rules).
- **D5. Amend goes through MOD-164's `write_run_memory`**, unchanged rules (a person's live entry on the
  subject keeps it out, `PersonHolds`; the write cap). The one change: the store accepts a `revalidate`
  step as well as a `capture` step (`MEMORY_NEEDS_A_CAPTURE_STEP`'s check). The amended entry cites the
  `revalidate` row's evidence blocks, takes the pin at the current head with the old paths that still exist
  there (`Isolator::paths_at`), and keeps its old requirement stamps (A2). Superseding keeps `subject` and
  `kind`; the model supplies only a new body.
- **D6. Evidence pack** (pure, `htui_core::revalidate`): one block per entry, labelled `E1..En`, each with the
  entry's subject, body, kind, suspect reason and since, its quotes, then by reason:
  `pin` the unified diff of the pinned paths (pin commit to the default-branch head, capped), `requirement`
  the stamped body next to the current body (from `requirement_revisions`), `usage` the shown/failed counters
  since the baseline. Caps: `REVALIDATE_INPUT_TOKEN_CAP` 8,000 and `REVALIDATE_OUTPUT_TOKEN_CAP` 2,000
  (`chars-v2`); diffs are cut first, then whole entries from the end of the list.
  Quotes in a citation must be substrings of a block's evidence spans, as in capture.
- **D7. Answer shape**: `{"answers":[{"entry":"E1","action":"reconfirm"|"amend"|"retire","reason":"...",
  "body":"...","evidence":[{"block":"E1","quote":"..."}]}]}`, `deny_unknown_fields`. An unknown label, a
  duplicate entry, an `amend` with no body or no valid quote, or an unscrubbable field drops that answer
  only; the entry stays suspect. Unanswered entries are untouched.
- **D8. Pin isolator method**: `Isolator::pin_view(repo, default_branch: &str, pinned: &str, paths) -> IsolatorFuture<Option<PinView>>`
  with `PinView { head: String, diff: String, truncated: bool }`; the engine passes `repo.default_branch` (A7). The repo's local default-branch head and the
  three-dot diff of `paths` from `pinned` (the sweep's reading, so a lagging checkout only delays). `None`:
  no checkout on this box or the commit is missing here. A re-confirm of such an entry keeps the old pin
  (a model never writes a "fresh" stamp it could not check, the PRD risk).
- **D9. Skips.** Nothing suspect: no row, no note (a `tracing::debug!` records it; this narrows the PRD's
  "skipped, with the reason recorded" so that no run grows a row to say nothing). Suspect entries but no frozen
  light model: the row is created and passed with `NO_LIGHT_MODEL`, as capture does. Any failure settles the
  row `failed` with the reason and an item note `memory re-validation failed: ...`; the run still ends.
- **D10. The output kind** `REVALIDATE_KIND = "memory_revalidation"` (capture's `CAPTURE_KIND` is
  `memory_capture`) and a `revalidate_phase` mirroring `capture_phase`. No kind list exists: `document_write`
  is offered when the scope has an item and an output kind (A5).

**Carried from M1.** A1 (the model re-confirm variant) is D4. The deferred tie test of
`a_capture_pins_the_repo_that_keeps_the_most_paths` (primary-first against id order) is T6.

## Amendments from the fact-check (binding on the tasks)
- **A1 (C3).** `cancel_unsettled` (`engine.rs:5438`) cancels only `CAPTURE | PREPARE | COLLECT` stage rows, and
  `drive_once` (`engine.rs:10859`) takes the run's own control only for `is_capture_row`. T4 adds
  `REVALIDATE_KEY` to the first and makes the second cover the revalidate row. `revalidate` calls
  `self.walks.cut(run.id)` itself (capture returns early on "no trigger" before its own cut).
- **A2 (C7).** `run_memory_stamps` keeps only keys the run's item cites, at the current version, so an amend
  from a run that does not cite the old requirement would lose the stamp. `NewRunMemory` gains
  `carry_stamps: Vec<RequirementId>`: the store stamps those requirements at their current version when they
  still exist, regardless of citation. T2 owns it (Mem and Pg), with a conformance case. `RequirementStamp`
  already carries `key`, so no id-to-key lookup is needed.
- **A3 (C6, C8).** The engine's store is `WorkerStore`, not `ReadStore`, and `WorkerStore` mirrors every verb
  by hand (3 impls: `MemStore` in `htui-core/src/store/worker.rs`, `PgStore` and `Writer` in
  `htui-store/src/worker.rs`). T2 adds the mirrors `revalidate_memory_entry` and `requirement_revisions`
  there. `memory_entries` answers `Option`; T4 treats `None` as no entries.
- **A4 (C3, C10).** Tests pin the old stage shape: `model/run.rs:3751-3766` (`STAGE_KEYS`, `[2]`/`[3]`),
  `store/traits.rs:6241-6306` (`-5 capture` refused, the four-key sentences), `store/conformance.rs:43373`,
  `htui-store/tests/it/migrations.rs:7719`. They move to `-6`. `run_step_refusal` text changes.
  T1 owns the first two (and `conformance.rs:43373`, so T1's check stays green); T2 owns `migrations.rs:7719`.
- **A5 (C5).** There is no output-kind registry (see D10).
- **A6 (C10).** `runs.rs:1860` `stage_of` reads `STAGE_KEYS.get(position + 4)`: with five keys it would label
  capture `revalidate`. Offset becomes +5 and `stage_band` (`runs.rs:1868`, read by `execution_graph.rs:104`)
  puts `revalidate` after `capture`. These two edits go into **T1** (they break at once), so T1's check adds
  `cargo check -p htui --features testkit --tests`. T5 keeps the display name, the pane tests and snapshots.
- **A7 (C12).** `GixIsolator`'s `RepoCheckout` has no default branch, so `pin_view` takes it as an argument
  (no `RepoCheckout` literal changes). `git.rs` has only the `--name-only` `Cli::changed_since`: T3 adds a
  unified-diff `Cli` method with a byte cap (`PIN_VIEW_DIFF_MAX`) beside it.
- **A8 (C11).** 0051 moves these pins: `htui-store/tests/it/connect.rs:140`, `:241` (and the "forty-nine"
  prose), `migrations.rs:153`, `:4730`, `:4831`, `:4840`, `:4863`, `:5015` and the 0049 prose near `:170-177`;
  the 0046 reason-list test at `migrations.rs:11009-11017` (the author CHECK gains reasons). The comments at
  `:912`, `:1186`, `:1275` move only if 0051 restates them; it will not. `TABLES` is unchanged.
- **A9 (C8, C13).** T2 also owns `htui-store/src/pg/rows.rs` (`MemoryEntryRow` and its `From`, which builds
  `MemoryFreshness`), `htui-store/src/pg/read.rs` (`memory_entries` SELECT), and every query that lists
  `suspect_reason` and now `suspect_note` (`memory_cas_head`, `apply_memory_edit`, `insert_memory_entry`,
  `insert_run_memory_entry` in `pg/write.rs`), so many `.sqlx` entries regenerate. New conformance cases are
  registered in the case-name lists and dispatches of `htui-core/src/store/conformance.rs` (~:455, ~:1542) and
  `htui-orch/src/conformance.rs` (~:1221, ~:1646); T2 and T4 each have that registration step. T4's
  `htui-orch/tests/it/**` glob is narrowed to the harness runners it adds (T3 owns `gix_isolator.rs`).
- **A10 (review, fix round R1b).** An offered entry the model leaves unanswered, after a turn that settled, is declined with
  the note "not judged by the re-validation turn". An entry too large for the pack alone is declined with "too large to
  re-validate". With D3's note rule, the oldest suspects can no longer hold every turn. The pin moves only for a
  pin-suspect entry whose whole diff the model saw and whose every path exists at the head (E1/E6). An amend is
  compare-and-set through `NewRunMemory.supersedes` (`MEMORY_SUPERSEDE_MOVED`).

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| Run-end step | `htui-orch/src/engine/capture.rs` (`capture`, `capture_row`, `capture_turn`, `interrupt_leftover`) | row, leftover interrupt, one `drive_once` session under a deadline, settle |
| Hook | `htui-orch/src/engine.rs:11298` `end_run` | boxed call after `capture`, errors other than fence/lease/cancel warned |
| Pure core | `htui-core/src/capture.rs` (`EvidencePack`, `capture_prompt`, `parse_capture`) | pack with spans, `AssembledPrompt`, `deny_unknown_fields` parse, `DropReason` |
| Judge/sweep split | `htui-core/src/freshness.rs`, `htui-orch/src/freshness.rs` | pure judge, runner with a probe trait |
| Store verb | `reconfirm_memory_entry`, `flag_memory_suspect` in `store/traits.rs`, `mem.rs` (`State::revise_memory_entry`), `htui-store/src/pg/write.rs`, `writer.rs` | compare-and-set, revision row, MemStore and PgStore in step, conformance case per rule |
| Fenced run write | `write_run_memory` (`StepFence`) | lease fence, step must be the capture row |
| Tests | `htui-core/tests/it/capture.rs`, `htui-orch/src/conformance.rs` (`a_capture_pins_paths_at_the_runs_newest_commit`) | one `it` binary per crate; conformance cases shared by Mem and Pg harnesses |

## Files to Change (by task; used for the independence check)
| Task | Files |
|---|---|
| T1 | `htui-core/src/model/run.rs`, `htui-core/src/model/memory.rs`, `htui-core/src/model/mod.rs`, `htui-core/src/store/traits.rs` (only `run_step_refusal` and its tests), `htui-core/src/store/conformance.rs` (only the `-5 capture` pin, :43373), `htui-core/src/revalidate.rs` (new), `htui-core/src/lib.rs`, `htui-core/tests/it/revalidate.rs` (new), `htui-core/tests/it/main.rs` (mod line), `htui/src/ui/tabs/backlog/detail/runs.rs` (only `stage_of`, `stage_band`, A6), `htui/src/ui/**/execution_graph.rs` if it names the keys |
| T2 | `htui-core/src/model/memory.rs` (`NewRunMemory.carry_stamps`, `suspect_note` reads), `htui-core/src/store/traits.rs`, `htui-core/src/store/mem.rs`, `htui-core/src/store/worker.rs`, `htui-core/src/store/conformance.rs`, `htui-store/migrations/0051_memory_revalidation.sql` (new), `htui-store/src/pg/write.rs`, `htui-store/src/pg/read.rs`, `htui-store/src/pg/rows.rs`, `htui-store/src/writer.rs`, `htui-store/src/worker.rs`, `htui-agent/src/conformance.rs` (`UsageSpy`), `htui-agent/tests/it/recorder.rs` (`SpyStore`), `htui-store/.sqlx/**`, `htui-store/tests/it/migrations.rs`, `htui-store/tests/it/connect.rs` (A8 pins) |
| T3 | `htui-orch/src/isolate.rs`, `htui-orch/src/isolate/git.rs`, `htui-orch/src/isolate/real.rs`, `htui-orch/src/fake.rs`, `htui-worker/tests/it/landing.rs`, `htui-orch/tests/it/gix_isolator.rs` |
| T4 | `htui-orch/src/engine/revalidate.rs` (new), `htui-orch/src/engine/capture.rs` (visibility of shared helpers), `htui-orch/src/engine.rs` (`end_run`, `cancel_unsettled`, `drive_once` control, A1), `htui-orch/src/conformance.rs`, the harness runner files that list conformance cases |
| T5 | `htui/src/ui/tabs/backlog/detail/runs.rs` (display name only; `stage_of`/`stage_band` are T1's) and the pane/snapshot tests that name stage rows (found by T5's first step) |
| T6 | `htui-orch/src/conformance.rs` (the tie half of the M1 test only) |

**Independence.** T1 and T2 overlap on `store/traits.rs`, `model/memory.rs` and `store/conformance.rs`; T1 and T5
on `runs.rs`; T4 and T6 on `htui-orch/src/conformance.rs`; T3 and T4 on nothing after A9, so the lane is **serial: T1, T2, T3, T4, T5, T6**. T3's file set is disjoint
from T1 and T2 and could run in a worktree beside them; the lane takes it serially because one disjoint
task does not repay a second checkout.

## Tasks

### Task 1: Model, stage key and the pure re-validation core (foundation)
- **Owns**: the T1 file set above.
- **Add**:
  - `REVALIDATE_KEY = "revalidate"`, `REVALIDATE_POSITION = -5`, `REVALIDATE_KIND`; `STAGE_KEYS` becomes five, order
    `[revalidate, capture, pick, prepare, collect]` by position; `run_step_refusal` admits -5 `revalidate`
    only (mirror of the 0051 CHECK); update the tests that pin the four keys.
  - `MemoryRevalidation { Reconfirm { pin_commit }, Retire, Decline { note: SuspectNote } }`,
    `MEMORY_SUSPECT_NOTE_MAX = 300`, `MemoryFreshness.suspect_note: Option<String>` (`#[serde(default)]`).
  - `htui_core::revalidate`: `MEMORY_REVALIDATE_CAP`, token caps, `RevalidationInput { entry: MemoryEntry,
    pin_view: Option<PinViewText>, requirement_texts: Vec<StampedText> }`, `RevalidationPack::build`,
    `revalidation_prompt(&RevalidationPack) -> AssembledPrompt` (template name `revalidate`),
    `parse_revalidation(body, &RevalidationPack, &dyn Scrubber) -> Result<RevalidationOutput, RevalidationRefusal>`
    where `RevalidationOutput { answers: Vec<Answer>, dropped: Vec<(usize, DropReason)> }` and `Answer` is
    `Reconfirm | Amend{body, evidence} | Retire`, each with its checked `reason` (D6, D7). The person/trusted
    rule is not here: the engine maps an answer to a verb (T4), the store enforces it (T2).
- **Tests first** (`tests/it/revalidate.rs`): pack labels `E1..`, per-reason block contents, caps cut diffs
  first then entries, parse accepts the three actions, refuses oversize/malformed, drops unknown label,
  duplicate entry, amend without body, quote not in spans, unscrubbable reason.
- **Also (A4, A6)**: move the `-5 capture` pins to `-6`; `stage_of` offset +5 and `stage_band` for `revalidate`.
- **Check**: `cargo test -p htui-core --all-features --test it revalidate:: run:: memory::`,
  `cargo check -p htui --features testkit --tests` and `cargo clippy -p htui-core --all-features -- -D warnings`.

### Task 2: Store contract, migration 0051, both stores (foundation)
- **Owns**: the T2 file set. Depends on T1's types.
- **Add**:
  - `0051_memory_revalidation.sql`: widen `chk_run_step_stage` to -5..-1 and five keys;
    `memory_entry.suspect_note text` with a length CHECK; extend the `chk_memory_entry_revision_author`
    NULL-allowed reasons by `revalidated`, `revalidation_retired`, `revalidation_declined`.
  - `WriteStore::revalidate_memory_entry` (D4) on `MemStore` (`State::revise_memory_entry` edit variants),
    `PgStore`, `Writer`, and the two spies; the `WorkerStore` mirrors `revalidate_memory_entry` and
    `requirement_revisions` (A3); `NewRunMemory.carry_stamps` (A2). `write_run_memory` accepts a `revalidate` step
    (`MEMORY_NEEDS_A_CAPTURE_STEP` widened or renamed with its text kept stable). New refusal code
    `MEMORY_NOT_MODEL_RETIRABLE`. Every other revise clears `suspect_note`.
  - Read side: `suspect_note` on `memory_entries` rows (Mem and Pg), `.sqlx` regenerated.
- **Tests first** (conformance, run on Mem and Pg): reconfirm leaves `person_touched`/`trusted` and
  clears suspect and rebaselines; moves the pin only with a commit; retire of a run entry works, of a
  person's, a person-touched or a trusted one is refused; decline keeps suspect and sets the note, a later
  person re-confirm clears it; a stale `expected_version` is `Diverged`; a lost fence or a non-revalidate
  step is refused; `write_run_memory` from a `revalidate` row supersedes a run entry and a person's entry
  keeps its subject (`PersonHolds`).
- **Check**: `cargo test -p htui-core --all-features --test it store::` (Mem conformance),
  `cargo test -p htui-store --all-features --test it migrations:: memory::` (Postgres, test DSN),
  `cargo check --workspace --all-features --tests` (trait change reaches every impl),
  `cargo sqlx prepare --check` on the scratch-DB DSN. Count pins moved: ~7 `Pending(N)`/count pins and `TABLES`
  (no new table, so `TABLES` stays) per the new-migration note.

### Task 3: `Isolator::pin_view` (D8)
- **Owns**: the T3 file set.
- **Add**: the trait method, `git::pin_view` (local `refs/heads/<default>` head via `branch_target`,
  `has_commit`, three-dot diff of the paths through a new unified-diff `Cli` method, capped at `PIN_VIEW_DIFF_MAX` bytes with `truncated`, A7),
  `GixIsolator` implementation over the repo's clone on this box, `FakeIsolator::script_pin_view` and
  `pin_view_requests`, and the forwarding impls on the two test isolators.
- **Tests first**: `gix_isolator.rs` cases: unchanged paths give an empty diff and the head; a changed path
  gives its diff; a missing pinned commit gives `None`; an over-cap diff is `truncated`; a repo with no
  checkout is `None`.
- **Check**: `cargo test -p htui-orch --all-features --test it gix_isolator:: pin_view` and
  `cargo check -p htui-worker --all-features --tests`.

### Task 4: The engine step
- **Owns**: the T4 file set. Depends on T1-T3.
- **Add** `engine/revalidate.rs`: `Engine::revalidate(&self, run, capture)` called from `end_run` right after
  `capture` (boxed, same error sorting). Steps: leftover row interrupt; suspects (D3) read through
  `memory_entries(project, [Suspect])`, filtered and capped; none: return; no light model: skipped row
  (D9); otherwise the row, per entry the `PinView` and the stamped/current requirement bodies
  (`requirement_revisions`), `RevalidationPack`, prompt, one `drive_once` session (deadline 10 min),
  `parse_revalidation`, then per answer: `Reconfirm` -> verb with the pin commit from `PinView.head` when
  one was read; `Retire` -> verb; `Amend` -> `write_run_memory` with the pin and keys of D5 (a
  `PersonHolds` or the verb's refusal for a held entry becomes a `Decline`); `Retire`/`Amend` of a held entry
  -> `Decline` with the model's reason. Settle `done` with an item note `memory re-validation: confirmed N,
  amended N, retired N, left suspect N, dropped N`. Shared constants and `interrupt_leftover` are lifted from
  `capture.rs` (`pub(super)`), not copied.
- **Tests first** (`conformance.rs` cases, run by the Mem and Pg harnesses): a run ending with a pin-suspect
  entry re-confirms it (new pin commit); a requirement-suspect entry is amended and the old version is
  superseded; a person's suspect entry answered `retire` stays suspect with the note; a trusted run entry
  answered `retire` stays suspect; no suspect entry: no row; no light model: row passed with
  `NO_LIGHT_MODEL`; a malformed answer fails the row, the run still ends `done`; a cancelled run: no
  step; a cancel during the turn cancels its row (A1); a crash leftover row is interrupted and not re-run; a diverged write is skipped; the declined entry is
  not offered at the next run end.
- **Check**: `cargo test -p htui-orch --all-features --test it conformance:: revalidate`,
  `cargo clippy -p htui-orch --all-features -- -D warnings`, `cargo test -p htui-orch --lib -- engine::`
  (stack headroom: the end of the run is at the walk's deepest frame, so `Box::pin` as capture does).

### Task 5: Runs pane names the new stage row
- **Owns**: the T5 file set. First step: find every reader of stage keys in `htui` (`runs.rs:1858` area and
  its snapshots) by running the `it` snapshot tests, since grepping `.snap` undercounts.
- **Add**: the display name for `revalidate` where `capture` has one; ordering above `capture`.
- **Tests first**: a Runs-pane case with a `revalidate` row (done and skipped); `cargo insta` review.
- **Check**: `cargo test -p htui --features testkit --test it runs:: backlog::`.

### Task 6: M1's deferred low
- **Owns**: `htui-orch/src/conformance.rs`, the tie half of `a_capture_pins_the_repo_that_keeps_the_most_paths`.
- **Do**: make the tie case distinguish primary-first from id order (give the primary a larger id).
- **Check**: `cargo test -p htui-orch --all-features --test it a_capture_pins`.

## Validation
```bash
bash scripts/gate.sh        # main thread, once per lane; never inside an agent
bash scripts/gate.sh --only doc   # new pub docs in htui-core/src/revalidate.rs
```
A task's own check runs in its agent (crate-scoped, clippy and rustfmt on the crates it touched).

## Verified claims (filled by the plan fact-check, step 3.5)
| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `chk_run_step_stage` binds keys and -4..-1 (0033), so a fifth key needs a migration; the CHECK does not bind key to position | confirmed | `0033_memory_capture.sql:64-70`: position -4..-1, four keys, no key-to-position bind; 0049 is the latest. A widened CHECK makes `-5 capture` legal (A4) |
| C2 | `is_capture_row` matches on `node_key` alone and `capture_trigger`'s `counts()` skips every stage row, so a `revalidate` row never triggers a capture | confirmed | `engine/capture.rs:135-137`; `htui-core/src/capture.rs:113-115` `counts()` skips stage rows |
| C3 | `write_run_memory` refuses a step that is not the capture row (`MEMORY_NEEDS_A_CAPTURE_STEP`) and nothing else reads the capture key to decide a write | confirmed (+2 readers) | writes only at `mem.rs:11605`, `pg/write.rs:14482` (Rust-side); readers `engine.rs:5438`, `:10859` missed: A1 |
| C4 | `end_run` runs `capture` only when the snapshot froze `capture`, the run has an item and is `Running`/`AwaitingApproval` | confirmed | `engine.rs:11298-11351`; capture cuts the walk only with a model and a trigger, so `revalidate` cuts itself (A1) |
| C5 | `open_tools` offers `document_write` per output kind through a list a new kind must join (where `memory_capture` is registered) | falsified | no kind list: `htui-mcp/src/tools/document.rs:31`, `engine.rs:11192`; only `CAPTURE_KIND` const: A5 |
| C6 | `ReadStore::requirement_revisions(id)` returns a body per version, so no new read verb is needed; `WorkerStore: ReadStore` | falsified | `WorkerStore` is not a `ReadStore` (`worker.rs:173`); mirror `requirement_revisions` in T2: A3. `RequirementRevision` has body per version (`requirement.rs:334-358`) |
| C7 | `memory_entries(project, Some(states))` on `WorkerStore` returns `freshness` incl. stamps with requirement ids; stamp keys need `requirement` rows by id | partly | `memory_entries` answers `Option` (`worker.rs:224`); stamps carry `key`; `run_memory_stamps` (`traits.rs:5121`) drops uncited keys: A2 |
| C8 | Every `WriteStore` implementor: `MemStore`, `PgStore`, `Writer`, `UsageSpy`, `SpyStore` (no others, found by `relations implementations`) | confirmed (+mirrors) | `WriteStore`: MemStore, PgStore, Writer, UsageSpy, SpyStore; `WorkerStore` 3 impls need the mirrors: A3, A9 |
| C9 | Every `Isolator` implementor: `GixIsolator`, `FakeIsolator`, `Watched<B>`, `StallAfterReconcile` (no others) | confirmed | `GixIsolator` (`real.rs:2018`), `FakeIsolator` (`fake.rs:1020`), `Watched<B>` (`landing.rs:560`), `StallAfterReconcile` (`gix_isolator.rs:2023`) |
| C10 | Readers of stage keys outside `htui-orch` (Runs pane, resume/recovery, `step_started`) handle an unknown stage key without a panic | partly | no panic; `runs.rs:1860` offset and `:1868` band mislabel: A6 |
| C11 | A new migration moves ~7 `Pending(N)`/count pins; no table is added so `TABLES` stays | confirmed (longer list) | pins listed in A8; `TABLES` unchanged |
| C12 | `Isolator` has a way to reach a repo's checkout on the box (the `paths_at` clone) usable for the default-branch head | partly | clone reachable via `local_path` (`real.rs:2206`) but no default branch in `RepoCheckout`; no diff verb in `git.rs`: A7 |
| C13 | Task file sets above intersect as stated (serial lane) | partly | extra overlaps T1/T2 on `store/conformance.rs`, T1/T5 on `runs.rs`, T3/T4 glob: A4, A6, A9 |

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| Re-validation model wrongly re-confirms a stale entry | Medium | Pack is htui-built (the diff since the pin); the pin moves only when the head was read; usage demotion catches a bad confirm; a held entry can only be re-confirmed, which the person sees in M3 |
| Stage key CHECK widening collides with another branch's migration | High, Low impact | Renumber at collect; count pins move |
| Run end sits near the debug stack limit | Medium | `Box::pin` the new call, as `capture` does; T4 runs the engine unit tests |
| A trait change reaches an implementor T2/T3 missed | Medium | `cargo check --workspace --all-features --tests` in both tasks |
| Declined entries accumulate and never leave | Low | They stay visible in M3 and auto-retire does not take person entries; run entries retire after the period |

## Acceptance
- [ ] All six tasks complete, each check green
- [ ] `bash scripts/gate.sh` green (known `cache::the_spawned_refresher...` flake aside)
- [ ] Reviewer (`rust-reviewer`) findings applied in one fix round
- [ ] PRD milestone row 2 `complete`, HANDOFF phase-2 note, validator green
