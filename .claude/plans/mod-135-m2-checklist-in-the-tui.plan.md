# Plan: MOD-135 M2 - the close-out checklist in the TUI

**Source PRD**: `.claude/prds/mod-135-close-out-checklist.prd.md`
**Selected Milestone**: 2 - The checklist in the TUI
**Complexity**: Large (four tasks over htui-core, htui-store, htui-orch, htui and the requirements; no
migration, no new key action)
**Builds on**: M1 (`.claude/plans/mod-135-m1-close-out-law-and-row.plan.md`, S1-S12). M1 T1 is on the
branch (`b85cfb1f`); M1 T2-T4 are being built. Every claim on M1 T2-T4 is marked **M1-plan** below.

## Open questions for the maintainer

None. PRD D1-D3 and M1 S1-S12 settle every product choice. D1-D10 below are technical. One of them
departs from an M1 hint: D1 reads the checklist in the engine's preview, not in a separate store
request (M1 S10 suggested the latter). The reason is in D1.

## Summary

`C` in the Runs pane and `Enter` on a `close-out` waiting row both open one checklist over the Runs
pane. It shows the summary line, the resolution picker (starting on `proposed`, limited to
`closable`), the integration outcome of every record, a line when `done` waits for landing, every
suspect citation with re-confirm or leave, and a flag when the item is a parent with open children.
`y` moves on to today's typed-key stage. Its `Command::CloseOut` carries the accepted
re-confirmations, and the engine writes them through M1's `close_out_accepted`: the close and the
re-confirmations happen in one transaction. A refusal (live run, unlanded `done`, stale version)
shows its typed sentence on the status line. `R-TUI-9` takes ANA-34 §10.1's text, and `R-ENT-15`
gains §10.6's sentence.

## Shared decisions

- **D1. The checklist travels with the preview.** `Engine::close_out_preview` reads
  `close_out_checklist(item)` through a new `WorkerStore` read and returns it inside
  `closeout::Preview`:
  - It adds the new field `checklist: CloseOutChecklist`.
  - `preview.resolution` is `checklist.proposed` (landed-aware, M1 S6).
  - `preview.finished` is `checklist.finished`.

  The pane gets one request and one reply, behind one guard (`close_out_enabled`). This departs from
  M1 S10's "a new store request". With two requests, the pane would have to join two replies, and it
  could pair a checklist and a preview read at different moments. Precedent: MOD-150 M2 added `links`
  to `WorkerStore` for this same preview. `close_out_enabled` stays the guard. Its resolution goes
  unused by the preview, and the `RunActions` verdict that greys `C` keeps it.
- **D2. The command carries the re-confirmations.** `Command::CloseOut` gains
  `reconfirm: Vec<AcceptedReconfirm>`. `Engine::close_out` builds `CloseOutAccept { resolution,
  names: <resolved id>, reconfirm }` and writes through `WorkerStore::close_out_accepted(item,
  &accept, summary, &[])`.
  - `WorkerStore::close_out` is removed, because its one caller was the engine (C15). `WriteStore::close_out`
    stays.
  - The store's S8 guard order decides refusals. The engine's M1 T3 pre-check is unchanged.
- **D3. One wording of an integration outcome.** `closeout::integration_outcome(record:
  &Integration, item_key: &str) -> String` becomes `pub`. It is lifted unchanged out of
  `integration_section` (`landed <short>`, `refused: <reason>`, the pushed run branch, or the
  state's wire name). The summary's bytes do not move, and the checklist reuses the same words.
- **D4. The overlay is the Runs pane's checklist stage.** `CloseOutStage::Warn(Preview)` becomes
  `CloseOutStage::Checklist(Checklist)`. It is drawn as a kit `Modal` over the pane, as the run-on
  picker is (`runs/run_on.rs`). Its lines, in order:
  1. `close_out_summary(..)`, as today, wrapped.
  2. Row 0, `resolution: <word>`, with ` (proposed)` when it equals `checklist.proposed`.
  3. When `finished && !landed`: ``done needs landed work: `<repo>` <state>, …``. It lists the
     latest run's records that are not `is_landed`, by repo name.
  4. With no record, `integration: nothing to land`. Otherwise `integration:`, then one line per
     record: `  <run queued_at, STAMP> <repo> <mode>: <integration_outcome>`. Earlier runs are dim.
  5. When there are suspect citations, `suspect citations:` then rows 1..n:
     `<key> <kind> v<stamp>→v<now>: re-confirm|leave`.
  6. When there are open children:
     `parent of <plural(n, "open child", "open children")>: KEY, KEY`, in the warning style.

  The cursor starts on row 0, and every citation starts on **leave**: nothing is accepted unless the
  person presses (R-ID-6). Rows are drawn ellipsized, the other lines wrap, and the window keeps the
  cursor row in view (the `Picker` rule).

  Keys use existing named, rebindable acts only (R-TUI-10); no new catalogue row is added:
  - `list.down` and `list.up` move the cursor.
  - On row 0, `choice.prev`, `choice.next` and `choice.toggle` cycle over `checklist.closable`.
  - On a citation row, they flip re-confirm and leave.
  - `confirm.yes` goes on and `confirm.no` cancels.

  `views::RUNS_CONFIRM` gains the `LIST` layer: `[view, CHOICE, CONFIRM, LIST, MODAL]`, the same
  shape as `RUNS_PICK` (MOD-43). The hint has two forms:
  - With no suspect citation, the hint stays `WARN_HINT` (`←/→ resolution · y next · n cancel`).
  - With citations, it is `CHECKLIST_HINT` (`j/k row · ←/→ pick · y next`, 27 cells). A question's
    border holds 35 cells at the pane's 43 columns. The `?` box lists every key.
- **D5. Typed confirmation unchanged.** `y` goes to Naming (MOD-150), then Typed, as today. The
  stages carry the `Checklist`. The summary line gains ` · re-confirms <plural(n, "citation",
  "citations")>` only when n > 0, so an item without re-confirmations keeps today's bytes.
  The typed key sends `Command::CloseOut { item, resolution, names, reconfirm }`.
  `reconfirm` is in `suspect` order, each entry carrying `requirement.id`, `kind` and
  `requirement.version` (the version shown).
- **D6. Refusals are typed sentences on the status line.**
  - Preview refusals (live run, closed item) work as today: the overlay closes.
  - `done` and `concluded` over unlanded work are never offered (`closable`), and line 3 says why.
  - Command refusals close the overlay, write nothing, and print
    `close_out: constraint violated: <sentence>` (C26). They include a stale version
    (`reconfirm_saw_another_version`), a landing or a live run that started after the read, and an
    unknown citation. A reopen reads afresh.
- **D7. Opening a `close-out` row opens the checklist.** The waiting list's `Enter` on a row with
  `reason == WaitingReason::CloseOut` emits `Close`, then
  `Action::Reveal(RevealTarget::CloseOut { item, key })`. Every other row reveals its step as today.
  - The Backlog selects the item (now, or on the next `Items` reply via `PendingReveal`), opens the
    Runs sub-tab and calls the new hook `DetailTab::close_out`.
  - `RunsTab` answers it as `C` does, minus the `RunActions` verdict, which may not have loaded yet.
    The engine's preview guard decides and refuses with its own sentence.
- **D8. Requirement text (PRD D3).** `R-TUI-9` is replaced by ANA-34 §10.1's text, and `R-ENT-15`
  gains §10.6's sentence. A status-header line records the amendment, in the file's own style.
- **D9. Snapshots.** M1 T4 has already moved every header to `4 waiting`; M2 starts from that.
  - **T2 owns** `it__backlog__runs_closeout_warn.snap`: htui `ANA-1` has the fixture's suspect
    citation, so the dialog gains rows and the list hint.
  - T2 also owns any `?`-box snapshot of the close-out stage, which gains the `List` line.
  - The typed, naming and 80-column close-out snapshots must **not** move.
  - **T3 owns** the new snapshots it creates. No existing snapshot should move in T3.
  - Any other diff stops the task and is reported.
- **D10. Out of scope.**
  - Follow-up drafts are M3.
  - A coordinator's proposals and amend drafts belong to MOD-136.
  - Opening pull requests belongs to MOD-134.
  - The activity feed is unchanged.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Preview read in the engine | `crates/htui-orch/src/engine.rs:4067` `close_out_preview`; MOD-150 M2 `links` on `WorkerStore` (`crates/htui-core/src/store/worker.rs:230`) | Guard, reads, pure `closeout::preview` |
| Worker trait delegation | `crates/htui-core/src/store/worker.rs:1034` (`links`, MemStore UFCS); `crates/htui-store/src/worker.rs:187`, `:911` | `ReadStore::x(self, ..)` by path |
| Cursor list in a pane modal | `crates/htui/src/ui/tabs/backlog/detail/runs/run_on.rs` `Picker::render`, `RunOnStage::on_key` | `Modal` + `GUTTER` + `selection_band`, window keeps cursor |
| Stage keys | `runs.rs:1397` `close_out_key` | match `ctx.keys().actions(stack, chord).first()`, else `modal_rest` |
| Reveal into Runs | `crates/htui/src/ui/tabs/backlog/mod.rs:801` `reveal`; `navigation.rs:146` `focus_runs`; `detail/mod.rs:148` `DetailTab::focus` | default no-op hook, RunsTab overrides |
| Delegated act site | `crates/htui/src/keys/views.rs:1543` `ACT_SITES`, `:1562` `RUN_ON_RS`, `:1748` `DELEGATES` | a submodule that handles a stack's acts is listed |
| E2E over the engine | `crates/htui/tests/it/backlog.rs:759` `driving`; `:871` `the_close_out_counts_then_asks_for_the_key` | `Harness::over(MemStore::demo())` + `RunRuntime::with_parts` |
| Pg close-out | `crates/htui/tests/it/runs_pg.rs:1065` `close_out_is_one_transaction_on_postgres` | `Stack::new`, `stack.command`, `stack.take_status` |
| Requirement amendment | `docs/REQUIREMENTS.md:584` ("Amended 2026-11-14 by MOD-133 (ANA-34 §10.2).") and the status header (lines 3-104) | in-entry history plus a header line |

## Files to Change

| File | Action | Task |
|---|---|---|
| `crates/htui-core/src/store/worker.rs` | UPDATE | T1 |
| `crates/htui-store/src/worker.rs` | UPDATE | T1 |
| `crates/htui-orch/src/{closeout,command,engine,conformance}.rs` | UPDATE | T1 |
| `crates/htui/src/ui/tabs/backlog/detail/runs.rs` | UPDATE | T2 |
| `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs` | CREATE | T2 |
| `crates/htui/src/ui/tabs/backlog/detail/mod.rs` | UPDATE (`DetailTab::close_out`) | T2 |
| `crates/htui/src/keys/{views,hint}.rs` (and `validate.rs`, `stack.rs` tests if a pin moves) | UPDATE | T2 |
| `crates/htui/src/run_worker.rs` (test module only) | UPDATE | T2 |
| `crates/htui/tests/it/{backlog,backlog_runs,runs_pg}.rs`, `crates/htui/tests/it/snapshots/it__backlog__runs_closeout_warn.snap` | UPDATE | T2 |
| `crates/htui/src/app/{action,update}.rs`, `crates/htui/src/ui/tabs/backlog/{mod,navigation}.rs`, `crates/htui/src/ui/overlay/waiting_list.rs` | UPDATE | T3 |
| `crates/htui/tests/it/waiting.rs` (+ new `it__waiting__*.snap`) | UPDATE | T3 |
| `docs/REQUIREMENTS.md` | UPDATE | T4 |

## Task graph

| Task | Foundation | Depends on | Crates / area |
|---|---|---|---|
| T1 Checklist read, accepted write, outcome words | **yes** (T2, T3) | M1 T1-T3 (`htui-store/src/worker.rs` is M1 T2's too) | htui-core, htui-store, htui-orch |
| T2 The checklist stage in the Runs pane | **yes** (T3) | T1, M1 T4 | htui |
| T3 A `close-out` row opens the checklist | no | T2, M1 T4 | htui |
| T4 Requirement text (D8) | no | none (docs only) | `docs/REQUIREMENTS.md` |

T2 and T3 run one after the other (same crate, T3 calls T2's hook). T4 shares no file with any task
and may run at any time, even beside M1's lanes. The `htui` crate does not compile between T1 and T2:
T1 changes `Command::CloseOut` and `Preview`, whose literals live in htui's tests. Every check below is
therefore crate-scoped, and the workspace gate is the caller's, after T3.

## Tasks

### Task T1: Checklist read in the preview, accepted write in the command (foundation)

**Depends on:** M1 T1-T3 merged on the branch. M1 T2 adds `close_out_accepted` and
`close_out_checklist` to `PgStore`/`Writer`, so confirm `git log` shows "MOD-135 M1 T2" first.

**Files owned:** `crates/htui-core/src/store/worker.rs`, `crates/htui-store/src/worker.rs`,
`crates/htui-orch/src/closeout.rs`, `crates/htui-orch/src/command.rs`,
`crates/htui-orch/src/engine.rs`, `crates/htui-orch/src/conformance.rs`.

**Read first:**
- `crates/htui-core/src/model/closeout.rs` (M1: `CloseOutChecklist`, `CloseOutAccept`,
  `AcceptedReconfirm`).
- `traits.rs` `close_out_accepted` doc (S8 guard order), `reconfirm_saw_another_version` (~5009),
  `close_out_landed_refusal` (~4984).
- `engine.rs:3199` `close_out`, `:4067` `close_out_preview`, `:4085` `close_out_reads`; engine tests
  ~23197-23480 (`close_out_preview_counts_what_close_out_writes`,
  `close_out_records_the_named_key`, and M1 T3's `close_out_refuses_unlanded_work_before_a_name`).
- `closeout.rs:23` `Preview`, `:57` `preview`, `:191` `integration_section`.
- `worker.rs` module doc (lines 15-37: the method counts) and the `links` delegations
  (`htui-core/src/store/worker.rs:1034`, `htui-store/src/worker.rs:187`, `:911`).

**Changes:**
- `WorkerStore` (htui-core `store/worker.rs`):
  - Add under the ReadStore reads `fn close_out_checklist(&self, item: ItemId) -> impl
    Future<Output = Result<CloseOutChecklist>> + Send;` with doc `[`ReadStore::close_out_checklist`]:
    MOD-135 M2's close-out preview reads the checklist (D1)`.
  - Remove `fn close_out` (its one caller is gone, D2) and its `MemStore` impl.
  - Add the `MemStore` impl as `ReadStore::close_out_checklist(self, item).await`.
  - Fix the module-doc counts. The doc still says 102 although M1 T1 added `close_out_accepted`, so
    recount the sections: one ReadStore read added (MOD-135 M2 `close_out_checklist`), and
    `close_out` replaced by `close_out_accepted`.
- `htui-store/src/worker.rs`: the same for `PgStore` (~124) and `Writer` (~848): add
  `close_out_checklist` by path (`ReadStore::close_out_checklist(self, item)`), remove `close_out`.
  If the build shows a remaining `WorkerStore::close_out` caller, keep the method, list it in the
  commit message and go on.
- `closeout.rs`:
  - `Preview` gains `pub checklist: CloseOutChecklist`, documented (D1). Derive `Debug, Clone,
    PartialEq` (drop `Eq`: `CloseOutChecklist` has none; `OrchReply` derives only `Debug, Clone`).
  - `preview(item, checklist: CloseOutChecklist, runs, commits, heads, links)` replaces the
    `resolution` and `finished` parameters: `resolution = checklist.proposed`, `finished =
    checklist.finished`. Update the `resolution` field doc ("`checklist.proposed`, landed-aware
    (MOD-135 M2 D1)").
  - Lift the outcome `match` of `integration_section` into `pub fn integration_outcome(record:
    &Integration, item_key: &str) -> String` (D3); `integration_section` calls it. No byte moves.
- `command.rs` `Command::CloseOut` gains `reconfirm: Vec<AcceptedReconfirm>`, with the doc "the
  suspect citations the person re-confirmed on the checklist, each at the version shown; written
  in the close-out's transaction (`WorkerStore::close_out_accepted`, MOD-135 M2 D2)". Update the
  variant doc and the `names` doc's `WorkerStore::close_out` mention.
- `engine.rs`:
  - The dispatch arm passes `reconfirm`; `close_out(item, resolution, names, reconfirm:
    Vec<AcceptedReconfirm>)`.
  - After the name lookup it calls `self.parts.store.close_out_accepted(item, &CloseOutAccept {
    resolution, names, reconfirm }, summary, &[])`. Update its doc (the transaction now also
    re-stamps the accepted citations; the store refuses a stale one with
    `reconfirm_saw_another_version`).
  - `close_out_preview`: after the guard and the reads, `let checklist =
    self.parts.store.close_out_checklist(item).await?;` then `closeout::preview(&reads.item,
    checklist, ..)`. The guard's resolution is no longer read (`let _ = ..` or bind `(_, _)`).
    Update the doc.
- Every `Command::CloseOut { .. }` literal in `engine.rs` tests (5) and `conformance.rs` (5) gains
  `reconfirm: Vec::new()`. `Preview` literals in `closeout.rs` tests (~945, ~1061) gain a
  checklist built with `CloseOutChecklist::assemble(CloseOutFacts { .. })`.

**Tests first (TDD):**
1. `closeout.rs` tests:
   - `the_preview_starts_on_the_checklists_proposal`: a checklist whose latest run is done with a
     `pending` record gives `preview.resolution == Withdrawn`, `preview.finished == true` and
     `preview.checklist.closable` without `Done`.
   - `integration_outcome_words_each_state`: `landed <short>`, `refused: <reason>`, `pending`,
     the pushed `pull_request` sentence and `pr_open`. The existing
     `the_summary_lists_each_integration_record_after_the_runs` and
     `push_and_local_rows_keep_their_bytes` stay green unchanged.
2. `engine.rs` tests (the harness of `close_out_preview_counts_what_close_out_writes`):
   - `close_out_preview_carries_the_checklist`: over the demo, `close_out_preview(HTUI_ANA_1)`'s
     `checklist` equals `store.close_out_checklist(HTUI_ANA_1)`, holds the fixture's suspect `R-ENT-1`
     citation, and `preview.resolution == checklist.proposed`.
   - `close_out_preview_proposes_withdrawn_over_unlanded_work`: build a done run with a `pending`
     record as M1 T3's `close_out_refuses_unlanded_work_before_a_name` does. `resolution ==
     Withdrawn`, and `closable` lacks `Done` and `Concluded`.
   - `close_out_reconfirms_the_accepted_citations`: on `HTUI_ANA_1`, dispatch `CloseOut {
     resolution: <proposed>, names: None, reconfirm: vec![AcceptedReconfirm { requirement:
     REQ_ENT_1, kind: Addresses, version: <its version> }] }`. The item is closed, and
     `item_requirements(HTUI_ANA_1)` shows the ENT-1 citation with `suspect == false` and
     `requirement_version == version`.
   - `close_out_without_reconfirm_leaves_citations_suspect`: the same with an empty
     `reconfirm`. The item is closed and ENT-1 is still suspect.
   - `close_out_refuses_a_stale_reconfirm_and_writes_nothing`: `version: <current> - 1` answers
     `EngineError::Store(StoreError::Constraint(reconfirm_saw_another_version("R-ENT-1"…)))`
     (build the expected sentence with the helper). The item is open, there is no new `summary`
     document, and the citation is unchanged.
3. The `PgStore`/`Writer` path is covered end to end by T2's `runs_pg` case. Its
   `WorkerStore::close_out_checklist` is a plain delegation, so htui-store gets no new test here.

**Check:**
```bash
cargo nextest run -p htui-orch --all-features -E 'not binary(it) and (test(/close_out/) or test(/closeout::/))'
cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or test(/^landing::/))'
cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'
cargo check -p htui-store -p htui-worker --all-features --all-targets
cargo clippy -p htui-core -p htui-store -p htui-orch -p htui-worker --all-features --all-targets -- -D warnings
cargo clippy -p htui-core -p htui-store -p htui-orch -p htui-worker -- -D warnings
cargo doc -p htui-core -p htui-orch --all-features --no-deps
cargo fmt --check
```
Do not build `htui` or the workspace: they stay red until T2, by design.

### Task T2: The checklist stage in the Runs pane (foundation for T3)

**Depends on:** T1 and M1 T4 (the `close-out` reason; snapshots at `4 waiting`).

**Files owned:**
- `crates/htui/src/ui/tabs/backlog/detail/runs.rs`.
- `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs` (new).
- `crates/htui/src/ui/tabs/backlog/detail/mod.rs`.
- `crates/htui/src/keys/views.rs` and `crates/htui/src/keys/hint.rs`.
- `crates/htui/src/keys/validate.rs` and `crates/htui/src/keys/stack.rs`, only if a pin there
  moves.
- `crates/htui/src/run_worker.rs`, in its test module only.
- `crates/htui/tests/it/backlog.rs`, `crates/htui/tests/it/backlog_runs.rs` and
  `crates/htui/tests/it/runs_pg.rs`.
- `crates/htui/tests/it/snapshots/it__backlog__runs_closeout_warn.snap`, and any `?`-box snapshot
  of the close-out stage.

**Read first:** D4-D7 and D9 above, then:
- `runs.rs`: the module doc (the key table and the close-out paragraph), `:539-590` (`Mode`,
  `CloseOutStage`), `:899` `on_orch`, `:925` `stack`, `:1103` `RunsCloseOut`, `:1361-1503`
  (`resolutions`, `cycle`, `close_out_key`), `:1537-1580` (`needs_a_name`, `close_out_summary`,
  `naming_question`), `:2380` `on_item_change` and `focus`, `:2774` `render`, `:3044` `question`,
  `:3086` `hint_spec`.
- The tests near `:5234` (`preview()`) and `:8900` (`the_close_out_summary_counts_in_words`).
- `runs/run_on.rs`: the whole file, which is the model for `checklist.rs`.
- `keys/views.rs`: `:1118` `RUNS_CONFIRM`, `:1136` `RUNS_PICK`, `:1543-1565` (`ACT_SITES` and the
  `*_RS` constants), `:1716` `DELEGATES`, `:2680`
  `every_act_is_offered_by_a_stack_and_handled_by_a_view`.
- `keys/hint.rs:865`, `:939` (the `RUNS_CONFIRM` help lines).

**Types (in `runs/checklist.rs`, `pub(super)`):**
```rust
/// The close-out checklist on screen (MOD-135 M2 D4): the preview with its checklist, the cursor
/// (0 = the resolution row, 1..=n = `preview.checklist.suspect[i - 1]`), and what each suspect
/// citation is set to.
#[derive(Debug)]
pub(super) struct Checklist { pub(super) preview: Preview, cursor: usize, accepted: Vec<bool> }
impl Checklist {
    pub(super) fn new(preview: Preview) -> Self;               // cursor 0, every citation `leave`
    pub(super) fn has_rows(&self) -> bool;                     // any suspect citation
    pub(super) fn on_act(&mut self, act: Act) -> bool;         // ListDown/ListUp/Choice*; true = used
    pub(super) fn reconfirm(&self) -> Vec<AcceptedReconfirm>;  // accepted, in suspect order (D5)
    pub(super) fn accepted(&self) -> usize;
    pub(super) fn lines(&self, theme: &Theme) -> Vec<(Line<'static>, Option<usize>)>; // D4; Some(row)
    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect, hint: &str, ctx: &Ctx<'_>) -> Rect;
}
```
The text constants live in `checklist.rs`:
- `INTEGRATION_NONE = "integration: nothing to land"`
- `INTEGRATION_HEAD = "integration:"`
- `SUSPECT_HEAD = "suspect citations:"`
- `RECONFIRM = "re-confirm"`
- `LEAVE = "leave"`
- `PROPOSED = " (proposed)"`

**Changes in `runs.rs`:**
- `CloseOutStage`:
  - `Warn(Preview)` becomes `Checklist(Checklist)`.
  - `Naming { checklist: Checklist, field }`.
  - `Typed { checklist: Checklist, names, field }`.
- `on_orch`: `CloseOutPreview` moves `Counting` to `Checklist(Checklist::new(..))`.
- `stack`: `Checklist` maps to `views::RUNS_CONFIRM`.
- `hint_spec`: `Checklist(c)` gives `CHECKLIST_HINT` if `c.has_rows()`, else `WARN_HINT`. Define
  `CHECKLIST_HINT = &[Hint::Pair(Act::ListDown, Act::ListUp, "row"), Hint::Glyphs(Act::ChoicePrev,
  Act::ChoiceNext, "pick"), Hint::One(Act::ConfirmYes, "next")]`.
- `close_out_key`, `Checklist` stage:
  - `ConfirmYes` goes to Naming when `needs_a_name`, else to Typed.
  - `ConfirmNo` goes back to Browse.
  - Every other act goes to `checklist.on_act`. When it returns false, use `modal_rest`.
  - The resolution cycles over `preview.checklist.closable`. `resolutions()` returns that list;
    `cycle` is unchanged otherwise.
- Typed submit sends `Command::CloseOut { item, resolution, names, reconfirm: checklist.reconfirm() }`.
- `close_out_summary(preview, names, reconfirms: usize)` appends ` · re-confirms <n citation(s)>`
  when `reconfirms > 0` (D5). Naming and Typed pass `checklist.accepted()`.
- `question()`: the `Checklist` stage is no longer an `Ask`.
- `render()`: draw it as `RunOn` is drawn (`checklist.render(frame, area, &hint, ctx)`, then
  `clear_beside`).
- `key_hint()`: return `None` while the stage is up.
- `on_paste` and `captures_input`: unchanged in meaning.
- New hook `DetailTab::close_out(&mut self, _ctx: &Ctx<'_>) {}` in `detail/mod.rs`. Its doc: "MOD-135
  M2 D7: a `close-out` waiting row asks the pane to open its close-out; only `RunsTab` answers".
  `DetailRegistry::close_out(id, ctx)` mirrors `DetailRegistry::focus`.
- The `RunsTab` impl of the hook: with an item and `Mode::Browse`, request
  `Orch(CloseOutPreview { item })` and set `Mode::CloseOut(Counting)`. No `RunActions` verdict is
  read: the engine's guard answers.
- Module doc: the `C` row becomes "close-out: the checklist (resolution, re-confirms), a `y`, the
  key typed back (D167, MOD-135 M2)". Update the close-out paragraph to match.

**Changes in `keys`:**
- `views.rs`: `RUNS_CONFIRM = [Layer::view(BacklogRuns, &[]), CHOICE, CONFIRM, LIST, MODAL]`, with its
  doc "the close-out checklist: a choice and a list (MOD-135 M2)".
- If `checklist.rs` names acts that `runs.rs` does not (it will: `Act::ListDown`, `Act::ListUp`),
  add the following, as `RUN_ON_RS` is done:
  - `source!("ui/tabs/backlog/detail/runs/checklist.rs")` to `ACT_SITES`;
  - `const CHECKLIST_RS`;
  - `("RUNS_CONFIRM", &[CHECKLIST_RS])` to `DELEGATES`.
- Add `resolve(RUNS_CONFIRM, "j") == [ListDown]` and `"k"`.
- `hint.rs:865`, `:939`: the expected `RUNS_CONFIRM` help gains `"List: j/Down down · k/Up up"`
  in layer order.
- Run the whole `keys::` module. Amend a pin only when its only change is the `LIST` layer.

**Other literal sites:**
- `run_worker.rs` tests (~2665, ~3218) and `runs_pg.rs` (~1080, ~1179, ~1299): add
  `reconfirm: Vec::new()`.
- `runs.rs` tests build `Preview` with `checklist: <helper>`. Add a test helper
  `checklist_of(status, finished, suspect: Vec<ItemCitation>, records, children)` that goes through
  `CloseOutChecklist::assemble`, or a literal.
- Replace every `CloseOutStage::Warn` in the tests.

**Tests first (TDD):**
1. Unit tests in `checklist.rs`:
   - `a_checklist_without_citations_has_one_row_and_starts_on_the_proposal`.
   - `list_keys_move_between_the_resolution_and_the_citations`.
   - `choice_keys_flip_a_citation_and_cycle_the_resolution_only_over_closable`.
   - `reconfirm_lists_the_accepted_at_the_version_shown`.
   - `the_lines_show_outcomes_the_landing_wait_and_open_children`: a pending record gives the
     ``done needs landed work: `api` pending`` line and an `integration:` record line through
     `integration_outcome`. A `local` item reads `INTEGRATION_NONE`, and two open children read
     `parent of 2 open children: FEAT-4, FEAT-5`.
2. `runs.rs` unit tests: the existing close-out tests go through `Checklist`. Add:
   - `the_typed_key_sends_the_accepted_reconfirmations`: `C`, then the preview with one suspect
     citation, then `j`, `space`, `y`, the key and `Enter`. The emitted
     `Command::CloseOut.reconfirm` has one entry at the shown version, and the typed line reads
     `… · re-confirms 1 citation`.
   - `the_close_out_hook_opens_the_checklist_without_a_verdict`: no `RunActions` has arrived;
     `close_out` emits `CloseOutPreview` and the stack is `RUNS_COUNTING`.
   - `the_hint_lists_rows_only_with_citations`.
3. `tests/it/backlog.rs`, extending the `driving(MemStore::demo())` tests:
   - `the_close_out_reconfirms_a_suspect_citation`: on htui `ANA-1`, `C`, `j`, `space`, `y`,
     `ANA-1`, `Enter`. The item is closed and ENT-1 is no longer suspect.
   - `a_left_citation_stays_suspect`: the same without `j`/`space`.
   - `a_stale_reconfirm_refuses_and_writes_nothing`: after the checklist is up, call
     `store.amend_requirement` on ENT-1 (as conformance
     `a_newer_version_makes_a_citation_suspect_until_reconfirmed` does). Then re-confirm and confirm.
     The status line starts `close_out: constraint violated: requirement R-ENT-1 is at version`,
     the item is open and there is no new summary.
   - Keep `the_close_out_counts_then_asks_for_the_key`. Its `runs_closeout_warn` snapshot moves
     (D9); `assert_dialog_rows_are_clear` must still pass.
   - Keep `the_close_out_picker_takes_h_and_l_and_lands_the_pick` unchanged (ANA-2 has no
     citation, so its keys behave as before).
4. `tests/it/runs_pg.rs`: add `a_close_out_reconfirms_on_postgres`.
   - On a Pg item: `cite`, then `amend_requirement`. The citation is suspect.
   - `stack.command(Command::CloseOut { .., reconfirm: vec![..] })` closes the item, and the
     citation is no longer suspect.
   - A second item with a stale version is refused and stays open.
   - `HTUI_TEST_DATABASE_URL` must be set; a run that prints `skipped` has not run.
5. Snapshots, per D9:
   - Run `cargo insta test -p htui --all-features --test-runner nextest`.
   - Review every `.snap.new` and accept only `it__backlog__runs_closeout_warn` and a `?`-box gaining
     the `List` line.
   - Anything else (typed, naming, `closeout_typed_80`, any header) stops the task.

**Check:**
```bash
cargo nextest run -p htui --all-features -E 'not binary(it) and (test(/detail::runs::/) or test(/keys::/))'
cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^backlog::/) or test(/^backlog_runs::/) or test(/^backlog_keys::/) or test(/^runs_pg::/) or test(/^keys::/) or test(/^keys_file::/))'
cargo insta test -p htui --all-features --test-runner nextest   # review, then cargo insta accept per D9
cargo clippy -p htui --all-features --all-targets -- -D warnings
cargo clippy -p htui -- -D warnings
cargo doc -p htui --all-features --no-deps
cargo fmt --check
```

### Task T3: A `close-out` waiting row opens the checklist

**Depends on:** T2 (`DetailTab::close_out`), M1 T4 (`WaitingReason::CloseOut`, demo rows htui
`ANA-1` and agy `ANA-1`).

**Files owned:** `crates/htui/src/app/action.rs`, `crates/htui/src/app/update.rs`,
`crates/htui/src/ui/tabs/backlog/mod.rs`, `crates/htui/src/ui/tabs/backlog/navigation.rs`,
`crates/htui/src/ui/overlay/waiting_list.rs`, `crates/htui/tests/it/waiting.rs`, new
`crates/htui/tests/it/snapshots/it__waiting__*.snap`.

**Read first:** D7 and D9 above, then:
- `waiting_list.rs`: the module doc and `:127` `enter`;
- `action.rs:167` `RevealTarget`, `kind` and `key`;
- `update.rs:138` (the activity jump's key) and `:523` `reveal`;
- `backlog/mod.rs:135` `PendingReveal`, `:585` (the pending reveal on `Items`), `:801` `reveal`;
- `navigation.rs:146` `focus_runs`;
- `detail/mod.rs`: T2's `DetailTab::close_out` and `DetailRegistry::close_out`;
- `tests/it/waiting.rs:397` `enter_opens_the_rows_step_in_the_runs_pane`;
- `tests/it/backlog.rs:759` `driving`.

**Changes:**
- `action.rs`: add `RevealTarget::CloseOut { item: ItemId, key: String }`, documented "MOD-135
  M2 D7: an item, opened on its Runs sub-tab with its close-out checklist". `kind()` maps it to
  `RevealKind::Item`, and `key()` returns its key.
- `update.rs:138`: the match becomes `target.key().to_owned()` (or gains the arm).
- `backlog/mod.rs`:
  - `PendingReveal` gains `close_out: bool`.
  - `reveal` maps `CloseOut` to `(item, key, None)` with `close_out = true`.
  - After `select_item`, both in `reveal` and on the pending path (~585), call
    `self.open_close_out(id, ctx)`.
- `navigation.rs`: `pub(super) fn open_close_out(&mut self, ctx)` runs
  `self.detail.select_id(RunsTab::ID)` and then `self.detail.close_out(RunsTab::ID, ctx)`.
  The item change has already reset the pane, so the hook runs on a pane in `Browse`.
- `waiting_list.rs`:
  - `enter` emits `RevealTarget::CloseOut { item: row.item, key: row.item_key.clone() }` when
    `row.reason == WaitingReason::CloseOut`, else today's `Step` target.
  - Update the module doc ("`Enter` reveals the row's step; a `close-out` row opens its
    checklist"), and the `enter` doc.

**Tests first (TDD):**
1. `waiting_list.rs` unit tests:
   - `enter_on_a_close_out_row_reveals_its_close_out`: the emitted actions are `Close`, then
     `Reveal(CloseOut { item, key })`.
   - The existing `assert_closes_then_reveals` cases still pass for every other reason.
2. `action.rs`: extend `a_step_target_routes_as_an_item_and_keeps_its_key` (or add a test) for
   `CloseOut`.
3. `backlog/mod.rs` or `navigation.rs` unit tests (the Backlog's test harness):
   - `a_close_out_reveal_opens_the_runs_checklist`: on a loaded item, the Runs sub-tab is active
     and `Orch(CloseOutPreview { item })` is requested.
   - The same through `PendingReveal`, with the item not loaded until the next `Items` reply.
   - A reveal while a field captures still says `CLOSE_THE_FIELD_FIRST` and opens nothing.
4. `tests/it/waiting.rs`:
   - Add `async fn platform_driving(store: &MemStore) -> Harness`. It is `platform`, but its harness
     carries a run runtime built as `backlog.rs` `driving` builds one (`RunRuntime::with_parts(
     FakeIsolator, FakeVerifier, factory)`), so `Orch` requests are served.
   - `enter_on_a_close_out_row_opens_its_checklist`: `ctrl-w`, move the cursor to the htui `ANA-1`
     `close-out` row (find it by key with `row_at`), then `Enter`. The overlay list is closed, the
     Backlog is on `ANA-1`'s Runs pane, and the frame holds the `Close out` box with `close ANA-1`
     and the `R-ENT-1` citation row. Snapshot it as `close_out_row_opens_its_checklist` (new; accept
     after review).
   - Then `y`, `ANA-1`, `Enter`. The item is closed, and the next refresh no longer lists its
     `close-out` row.
   - Re-run every `waiting::` test. A test whose `Enter` now lands on a `close-out` row (because M1
     T4 sorted one above its target) picks its row by key instead. Report any such move.

**Check:**
```bash
cargo nextest run -p htui --all-features -E 'not binary(it) and (test(/waiting_list::/) or test(/app::action::/) or test(/app::update::/) or test(/tabs::backlog::/))'
cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^waiting::/) or test(/^backlog::/) or test(/^shell::/) or test(/^activity/))'
cargo insta test -p htui --all-features --test-runner nextest   # only the new it__waiting__ snapshot may appear
cargo clippy -p htui --all-features --all-targets -- -D warnings
cargo clippy -p htui -- -D warnings
cargo fmt --check
```

### Task T4: Requirement text (PRD D3, maintainer-accepted with ANA-34 §8 Q11)

**Depends on:** none. **Files owned:** `docs/REQUIREMENTS.md` only.

**Read first:**
- `docs/ANA-34.md` §10.1 (lines 684-696) and §10.6 (lines 718-719).
- `.claude/rules/workflow-docs.md` (REQUIREMENTS is edited only by maintainer decision; PRD D3 is
  that decision).
- `docs/REQUIREMENTS.md`: lines 1-104 (the status header), 355-363 (`R-ENT-15`), 789-792 (`R-TUI-9`)
  and 584 (MOD-133's in-entry style).

**Changes:**
1. Replace the whole `R-TUI-9` entry with §10.1's text, unquoted and wrapped like its neighbours.
   The text must match word for word, except its last sentence, which becomes: "Amended 2026-10-15;
   final text by ANA-34, applied 2026-11-18 by MOD-135."
2. In `R-ENT-15`, after "…and a newer version marks it suspect until re-confirmed.", insert:
   "Close-out's checklist lists the item's suspect citations; re-confirming one is a person's
   act, which a coordinator may propose (R-TUI-9)."
   The history sentence becomes: "Amended 2026-10-15 (`verifies`), 2026-10-17 (UI review,
   `docs/ui-redesign-findings-2026-10-15.md`) (splits), 2026-10-18 (ANA-36) (`requirement_cite`)
   and 2026-11-18 (ANA-34 §10.6, applied by MOD-135) (the close-out checklist)."
3. Status header, after the 2026-11-17 ANA-39 line and before `**Governed by:**`, add:
   "amended 2026-11-18 by maintainer decision on ANA-34 (`docs/ANA-34.md` §8 Q11, §10.1, §10.6),
   applied by MOD-135 — R-TUI-9 replaced by ANA-34's final text (close-out ends an item over a
   checklist a person confirms; auto mode never closes; `done` needs landed work; integration is
   not close-out) and R-ENT-15 amended in place (the close-out checklist lists suspect citations;
   re-confirming one is a person's act)."
   Wrap it at the header's width.

**Tests first:** a script check, run before and after the edit, comparing §10.1's quoted text
(lines starting `> `, stripped) with the new `R-TUI-9` entry. Collapse whitespace on both sides.
The whole entry must match, except the replaced last sentence. Also check that the §10.6 sentence
appears in `R-ENT-15`.
```bash
python3 -I - <<'EOF'
import re
ana = open('docs/ANA-34.md').read()
q = ' '.join(l[2:] for l in ana.split('**10.1')[1].split('**10.2')[0].splitlines() if l.startswith('> '))
req = open('docs/REQUIREMENTS.md').read()
tui9 = re.search(r'- \*\*R-TUI-9 \(must\)\.\*\*(.*?)\n- \*\*R-TUI-10', req, re.S).group(1)
norm = lambda s: ' '.join(s.split())
body = norm(q).replace('**R-TUI-9 (must).** ', '').replace('Amended 2026-10-15; final text by ANA-34.', '')
assert norm(tui9).startswith(body.strip()), 'R-TUI-9 differs from ANA-34 §10.1'
assert "Close-out's checklist lists the item's suspect citations; re-confirming one is a person's act, which a coordinator may propose (R-TUI-9)." in norm(req)
print('ok')
EOF
```

**Check:**
```bash
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
git diff --stat -- docs/REQUIREMENTS.md   # one file, three hunks
```

## File-set intersections

| Pair | Shared files | Verdict |
|---|---|---|
| T1 / T2 | none (T1: htui-core, htui-store, htui-orch; T2: htui) | Sequential: T2 builds on T1's `Preview`/`Command` |
| T1 / T3 | none | Sequential through T2 |
| T2 / T3 | none (T2: `runs.rs`, `runs/checklist.rs`, `detail/mod.rs`, `keys/*`, `run_worker.rs`, `tests/it/{backlog,backlog_runs,runs_pg}.rs`; T3: `app/{action,update}.rs`, `backlog/{mod,navigation}.rs`, `waiting_list.rs`, `tests/it/waiting.rs`) | Sequential: same crate, T3 calls T2's hook |
| T4 / any | none (`docs/REQUIREMENTS.md` only) | **Independent**: may run in parallel with anything |
| M2 T1 / M1 T2 | `crates/htui-store/src/worker.rs` | M2 T1 starts only after M1 T2 is committed |
| M2 T2, T3 / M1 T4 | htui snapshots (`4 waiting` headers) | M2 T2 starts after M1 T4's snapshot acceptance |

Hidden coupling:
- No task touches the demo fixture, a migration, `.sqlx`, or a conformance `CASES` pin. M2 adds engine
  unit tests, not orch conformance cases, so M1's pins (store 422/17, orch 296) do not move.
- `RUNS_CONFIRM`'s new `LIST` layer moves `keys::` pins. They are all T2's: `hint.rs` help lines, and
  possibly `validate.rs` `Fixed` and `stack.rs`.

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | M1 T1 is on the branch: `CloseOutChecklist` (fields per M1 S5/S6; derives `PartialEq`, not `Eq`), `CloseOutAccept { resolution, names, reconfirm }`, `AcceptedReconfirm { requirement, kind, version }` (`Copy, Eq`), `CloseOutChecklist::assemble`, `has_open_children` | true | `b85cfb1f`; read `crates/htui-core/src/model/closeout.rs:1-275` |
| C2 | `ReadStore::close_out_checklist`, `WriteStore::close_out_accepted`, `WorkerStore::close_out_accepted` (MemStore) and the sentences `close_out_needs_landed_work`, `close_out_landed_refusal`, `reconfirm_saw_another_version` exist | true | `traits.rs:341`, `:2603`, `:4961`, `:4984`, `:5009`; `worker.rs:548`, `:1328` |
| C3 | `PgStore`/`Writer`/`Backend` implement `close_out_checklist` and `close_out_accepted` | M1-plan | M1 T2 |
| C4 | `WaitingReason::CloseOut` (label `close-out`), the demo's htui `ANA-1`/agy `ANA-1` rows, and headers at `4 waiting` | M1-plan | M1 T4, S2, S11 |
| C5 | `WorkerStore` implementors are MemStore, PgStore and Writer only | true | `git grep "WorkerStore for"`: `htui-core/src/store/worker.rs:971`, `htui-store/src/worker.rs:124`, `:848` |
| C6 | MOD-150 M2 added `links` to `WorkerStore` for the close-out preview (the D1 precedent) | true | `worker.rs:230-232` doc |
| C7 | `WorkerStore`'s module doc still counts 102 methods after M1 T1 added `close_out_accepted` | true (stale) | `worker.rs:15`; T1 recounts |
| C8 | The engine's store is bound `S: htui_core::store::WorkerStore` | true | `engine.rs:520`, `:586`, `:616` |
| C9 | `close_out_preview` = `close_out_reads` + `close_out_enabled` + `documents` + `links` → `closeout::preview(item, resolution, finished, ..)`; `close_out` writes `store.close_out(item, resolution, names, summary, &[])` | true | `engine.rs:4067-4083`, `:3199-3264` |
| C10 | `close_out_preview`'s callers are `htui-worker/src/runtime.rs:3292` and three engine tests | true | `git grep "close_out_preview("` |
| C11 | `Command` derives `Debug, Clone, PartialEq, Eq` and no serde, so a `Vec<AcceptedReconfirm>` field needs no default | true | `command.rs:56`; C1 |
| C12 | `Command::CloseOut` is written in `command.rs` (def), `engine.rs` (dispatch + 5 tests), `conformance.rs` (5), `htui/src/run_worker.rs` (2, test module from line 160), `runs.rs` (8), `tests/it/runs_pg.rs` (3); `htui-worker` only matches `{ item, .. }`/`{ .. }` | true | `git grep -c "Command::CloseOut"`; `runtime.rs:3250`, `views.rs:85` |
| C13 | `Preview` derives `PartialEq, Eq`; `OrchReply` derives only `Debug, Clone`, so dropping `Eq` is safe | true | `closeout.rs:22`; `htui-worker/src/views.rs:106-107` |
| C14 | The outcome words are a private `match` inside `integration_section` | true | `closeout.rs:222-238` |
| C15 | `WorkerStore::close_out`'s only production caller is `Engine::close_out`. Other `.close_out(` calls go through `WriteStore` (htui-agent spies, `htui-worker/tests/it/auto_queue.rs` imports `WriteStore`, `runs_pg.rs` imports `WriteStore as _`) | true | `git grep "\.close_out("`; the imports at `auto_queue.rs:61`, `runs_pg.rs:68` |
| C16 | The Runs close-out is `CloseOutStage { Counting, Warn(Preview), Naming, Typed, InFlight }`: `C` sends `OrchRequest::CloseOutPreview`, `Warn` resolves through `views::RUNS_CONFIRM`, and the picker is `Resolution::ALL` filtered by `closes_from(status, finished)` | true | `runs.rs:558-590`, `:1103-1107`, `:936`, `:1364-1370` |
| C17 | The brief's premise "how `Landing`/`Collect` rows open their action" | **falsified** | `waiting_list.rs:127-142`: `Enter` on every row closes the list and reveals `RevealTarget::Step { item, key, run, step }`; no row opens an action ("the Runs pane stays the one place that answers"). Amended: D7 adds a `CloseOut` reveal that opens the checklist |
| C18 | The Backlog's reveal selects the item, then `focus_runs` selects the Runs sub-tab and hands it the focus; an unloaded item waits in `PendingReveal` for the `Items` reply | true | `backlog/mod.rs:801-850`, `:585-597`; `navigation.rs:146-162` |
| C19 | The exhaustive matches over `RevealTarget` are `action.rs` `kind`/`key`, `update.rs:138` and `backlog/mod.rs:802`. Requirements uses `let … else` | true | `git grep "RevealTarget::Requirement"` |
| C20 | `DetailTab` has default no-op hooks (`focus`), which only `RunsTab` overrides | true | `detail/mod.rs:145-148`, `runs.rs:2389` |
| C21 | `list.down` (`j`, `down`), `list.up` (`k`, `up`), `choice.prev` (`left`, `h`), `choice.next` (`right`, `l`), `choice.toggle` (`space`), `confirm.yes` (`y`), `confirm.no` (`n`, `esc`) are named, rebindable acts, with no shared default chord | true | `catalogue.rs:1218-1275`, `:2650-2666` |
| C22 | `RUNS_CONFIRM` = `[view, CHOICE, CONFIRM, MODAL]`; `RUNS_PICK` = `[view, CONFIRM, LIST, MODAL]` (MOD-43, a Runs question with a list) | true | `views.rs:1118-1123`, `:1136-1137` |
| C23 | The `RUNS_CONFIRM` pins are in `hint.rs:865`, `:939`; `validate.rs:276`, `:1018`; `views.rs:2115-2121`, `:2494`; `stack.rs:310`, `:676`; `translate.rs:231` | true | `git grep RUNS_CONFIRM` |
| C24 | A submodule that handles a stack's acts that the stack's naming files do not name needs `ACT_SITES` and `DELEGATES` entries (precedent `RUN_ON_RS`). `runs.rs` names no `Act::ListDown`/`ListUp` | true | `views.rs:1543-1565`, `:1716-1749`, `:2680-2771`; `git grep` on `runs.rs` |
| C25 | `run_on.rs`'s `Picker` is the cursor-list modal precedent (`Modal`, `GUTTER`, `selection_band`, `ellipsize`, a window that keeps the cursor in view) | true | read `runs/run_on.rs:1-416` |
| C26 | A refused command reads `close_out: constraint violated: <sentence>` on the status line: `EngineError::Store` is `#[error(transparent)]`, `StoreError::Constraint` displays `constraint violated: {0}`, and the app prefixes `{request}: ` | true | `command.rs:390`; `htui-core/src/store/error.rs:21`; `update.rs` `on_reply` |
| C27 | The demo's htui `ANA-1` carries the fixture's one suspect citation (ENT-1 `addresses`, stamp 1) and no integration record; htui `ANA-2` has no citation | true | `fixtures.rs:2292`; M1 C15b |
| C28 | The close-out snapshots are `it__backlog__runs_closeout_warn` (ANA-1), `_typed`, `it__backlog_runs__closeout_naming` and `closeout_typed_80` | true | `git grep -l` over `*.snap` |
| C29 | `R-TUI-9` is at `REQUIREMENTS.md:789-792` and `R-ENT-15` at `:355-363`. MOD-133 recorded its ANA-34 edits in the entry ("Amended 2026-11-14 by MOD-133 (ANA-34 §10.2)") and added no header line | true | read the file; `:569`, `:584` |
| C30 | `htui-worker` needs no source change for M2 | true | C12, C13; `OrchReply::CloseOutPreview(Box<Preview>)` |
| C31 | `tests/it/waiting.rs`'s harness has no run runtime; `backlog.rs`'s `driving` builds one with `RunRuntime::with_parts` | true | `waiting.rs:38-66`; `backlog.rs:759-779` |
| C32 | No new key action is needed (every key in D4 is an existing named act) | true | C21, C22 |
| C33 | `IntegrationState::is_landed` exists; `kit::text::STAMP` is `%m-%d %H:%M`; `label::resolution` and `label::plural` exist | true | `integration.rs:106`; `kit/text.rs:25`; `label.rs:267`; `runs.rs` imports |
| C34 | `CONCEPTS.md` holds no close-out invariant that D8 would contradict | true | python scan for `close` / `TUI-9` |

## Validation

Per-task checks are above. After T3, the caller runs `bash scripts/gate.sh` (it includes the
featureless clippy, `doc`, the Postgres suites and `abort-grep`).

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| The checklist does not fit a 43-column pane | M | Rows are ellipsized, the other lines wrap, the window keeps the cursor in view (`Picker` rule); the `runs_closeout_warn` snapshot at 100x30 is reviewed |
| `LIST` in `RUNS_CONFIRM` collides with a version-1 user key file | L | Same exposure as `RUNS_PICK` since MOD-43; the `keys::` and `keys_file::` suites run in T2 |
| A stale re-confirm leaves the overlay open on a refused command | L | D6: every command refusal returns to `Browse`, and a reopen reads afresh |
| The waiting row opens before the pane's verdicts arrive | L | D7: the engine's preview guard is the authority, and the hook reads no verdict |
| M1 lane timing (M1 T2 shares `htui-store/src/worker.rs`) | M | T1 starts only after the "MOD-135 M1 T2" commit |

## Acceptance

- [ ] T1-T4 complete; every per-task check is green.
- [ ] `C` and a `close-out` row open the same checklist: outcomes, the summary line, a resolution
  picker starting on `proposed` and limited to `closable`, suspect citations with re-confirm/leave,
  and the open-children flag.
- [ ] One typed-key confirmation closes the item and writes the accepted re-confirmations together;
  a left citation stays suspect; a stale one refuses with nothing written (Mem and Pg).
- [ ] Refusals show their typed sentences; `done` over unlanded work is never offered.
- [ ] An item without suspect citations keeps today's keys and hint.
- [ ] `R-TUI-9` carries §10.1's text and `R-ENT-15` §10.6's sentence.
- [ ] Moved snapshots are reviewed under D9.
