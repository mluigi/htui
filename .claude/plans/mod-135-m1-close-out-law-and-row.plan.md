# Plan: MOD-135 M1 - close-out law and the `CloseOut` row

**Source PRD**: `.claude/prds/mod-135-close-out-checklist.prd.md`
**Selected Milestone**: 1 - Close-out law and the `CloseOut` row
**Complexity**: Large (four tasks over six crates; no migration)

## Open questions for the maintainer

None. PRD D1-D3 settle every product choice M1 needs. The design choices below (S1-S12) are
technical and follow from D1/D2 and the crate layering.

## Summary

Finished, settled items (PRD D1) get a `CloseOut` row on the waiting-on-you list. The row is
derived on read from `item`, `run` and `integration`, the same way in Postgres, `MemStore` and the
SQLite mirror. Close-out refuses `done`/`concluded` until every integration record of the latest
graph run is `landed` or `pr_merged` (PRD D2), with a typed sentence, in every store and in the
engine's pre-check. A deterministic `CloseOutChecklist` read is added to `ReadStore`. A new store
write, `close_out_accepted`, closes the item and applies the accepted re-confirmations in one
transaction. Nothing in auto mode closes an item today; M1 pins that with tests. M2 then only
wires the TUI and the command to these seams.

## Shared decisions

- **S1. When the row appears (PRD D1).** `htui_core::model::waits_for_close_out(status, latest,
  live_graph_run, latest_records)` is true when all of these hold:
  - the item is `open`;
  - its latest graph run (newest `kind = 'graph'`, `cancelled` skipped, by `(queued_at, id)`) is
    `done`;
  - it has no live graph run (`queued | running | awaiting_approval | stopped`);
  - every record of that latest run is **settled**. The new `IntegrationState::is_settled` is
    `landed | pr_merged | pr_closed`.

  A run with no records (`local`) is settled. `pending` and `pr_open` are not settled yet.
  `refused` keeps MOD-133's `Landing` row, so it never also gets a `CloseOut` row. `pr_closed`
  counts as settled because it is neither `pending` nor `refused` (D1's literal text). D2 then
  refuses `done` over it. No store writes `pr_*` before MOD-134, so `pr_*` is pinned by pure unit
  tests only.
- **S2. The row.** `WaitingReason::CloseOut` is declared right after `Landing`, with label
  `close-out` and JSON name `close_out`.
  - `run`: the latest graph run.
  - `step`: `None`. `step_label`: empty.
  - `text`: `CLOSE_OUT_TEXT` = `"finished: close it out"`.
  - `since`: max(the run's `updated_at`, every record's `updated_at`).

  `WaitingCandidate` gains `#[serde(default)] pub close_out: Option<CloseOutWaiting>` with fields
  `{ run, run_queued_at, since }`. `WaitingCandidate::assemble` gains a sixth argument
  `close_outs: Vec<(ItemId, CloseOutWaiting)>`. Each backend's item filter gains a fourth arm
  (S1), and one flat read fills `close_outs`.
- **S3. No migration.** The row and the law are derived from tables that every backend already
  holds. The mirror already carries `item`, `item_link` (live rows only, no `deleted_at`), `run`,
  `integration`, `repo`, `requirement` and `item_requirement`. There is no new table, no change to
  `MIRRORED_TABLES` and no change to the migration count.
- **S4. Close-out law (PRD D2).** `Resolution::needs_landed_work()` is true for `done | concluded`.
  - The store checks it right after `closes_from` and before MOD-150's link rule.
  - The helper is `htui_core::store::traits::close_out_landed_refusal(item, resolution, run,
    records) -> Option<String>`.
  - The refusal is `StoreError::Constraint(close_out_needs_landed_work(item, resolution, run,
    &unlanded))`. It lists each `(repo id, state)` that is not `is_landed`, sorted by repo id.
  - A run with no records passes. The other four resolutions are not checked.
  - `Engine::close_out`'s pre-check for a name on a linkless resolution (the store-order mimic)
    asks the same question before `close_out_names_no_link`.
  - No lock is needed on the records. Nothing moves a record out of `landed`:
    `settle_integration` moves only `pending`, and `retry_landing` moves only `refused`.
- **S5. The checklist read.** `ReadStore::close_out_checklist(item) -> Result<CloseOutChecklist>`
  is a display read: its statements need not share a snapshot.
  - Each backend gathers a `CloseOutFacts`, then calls the pure `CloseOutChecklist::assemble`. The
    facts are the item, every run of the item as full `Run` rows, every integration record of
    those runs with its repo name, the backend's own `item_requirements(item)`, and every live
    `parent` link into the item with the child's status.
  - An unknown item is `NotFound { entity: "item" }`. A closed item still answers, with
    `closable` empty.
- **S6. Proposed resolution.** It is `Resolution::default_for(status, kind)`, where `kind` is
  `Some(last_output_kind or "")` only when the latest graph run is `done` **and** landed (S4);
  otherwise `kind` is `None`. So an unlanded finished item proposes `withdrawn`, never a resolution
  the store refuses.
  - `closable` lists every resolution in `Resolution::ALL` order that passes both `closes_from` and
    S4.
  - `closable` is empty while any run of the item is live, or once the item is closed. Duplicate
    and superseded still need their link or a name at write time (MOD-150).
- **S7. The summary preview stays in the engine.** `htui-store` cannot depend on `htui-orch`
  (htui-orch's Cargo.toml says "never `htui-store`", and htui-store's dependencies are `htui-core`
  only). So `closeout::Preview` (from `OrchRequest::CloseOutPreview`) stays the summary preview.
  The checklist carries the records with repo names, which are the facts behind the summary's
  `## Integration` table. M2 shows the checklist and the preview together.
- **S8. The accepted write.**
  - New: `WriteStore::close_out_accepted(item, &CloseOutAccept, summary, commits) ->
    Result<Document>`, mirrored on `WorkerStore`.
  - `CloseOutAccept { resolution, names, reconfirm: Vec<AcceptedReconfirm> }` and
    `AcceptedReconfirm { requirement, kind, version }`, where `version` is the requirement version
    the person saw.
  - `close_out` keeps its signature and calls the same body with an empty `reconfirm`.
  - Guard order, every guard before any write:
    1. `NotFound` item.
    2. Live run.
    3. Summary kind.
    4. Summary item.
    5. `closes_from`.
    6. S4 (landed work).
    7. MOD-150 link rule.
    8. Each accepted citation, in the order given. First: `NotFound { entity: "item_requirement" }`
       for a citation that is not live. Then `withdrawn_requirement_cited`. Then the stale check:
       a requirement whose current version is not `version` is refused with the new
       `reconfirm_saw_another_version(key, kind, seen, now)`.
    9. Commit steps.
  - Writes, in order: document, commits, link, re-stamps (to `version`), item set `closed`.
- **S9. Auto mode never closes.** Verified:
  - The only production caller of a store `close_out` is `Engine::close_out`. It is reached only by
    dispatching `Command::CloseOut`.
  - Only the Runs pane (`crates/htui/src/ui/tabs/backlog/detail/runs.rs` `close_out_key`) sends
    that command, through `OrchRequest`.
  - htui-mcp's `item_status` writes a note only.

  M1 pins this with an orch conformance case and a `landing` end-to-end test.
- **S10. Hooks for M2 and M3.**
  - M2 adds a `reconfirm` field to `Command::CloseOut`, which the engine sends to
    `WorkerStore::close_out_accepted`.
  - M2 reads the checklist through `Backend` (a new store request).
  - M2 starts the picker on `checklist.proposed` and offers `checklist.closable`.
  - M3 adds `#[serde(default)] follow_ups` to `CloseOutChecklist` and `CloseOutAccept`. Neither
    type is `#[non_exhaustive]`, so M2's tests may build them.
- **S11. Snapshots.**
  - The demo fixture gains two `CloseOut` rows: htui `ANA-1` (`RUN_3` done) and agy `ANA-1`
    (`RUN_7` done). Both are open, with no records and no parent links.
  - The Platform top bar goes from `2 waiting` to `4 waiting`. About 90 `.snap` files carry
    `2 waiting` today.
  - **T4 owns accepting every moved htui snapshot.** A move is accepted only when it is (a) the
    waiting count, (b) the waiting overlay gaining the two `close-out` rows, or (c) the order and
    keys of the waiting rows. Any other diff stops the task and is reported.
- **S12. Out of scope for M1.**
  - The activity feed (`ActivityKind`, MOD-122): a `CloseOut` row writes no activity event.
  - Requirement text (D3), the TUI and `Command::CloseOut`: these are M2.
  - Drafts: these are M3.
  - The Runs pane picker's starting resolution (`close_out_enabled`): this is M2.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Waiting row derived from flat reads | `crates/htui-core/src/model/waiting.rs` `WaitingCandidate::assemble` | Each backend reads flat rows, and one pure core function groups and sorts them (blueprint A-8). |
| Refused-landing arm (MOD-133 M2 E4) | `crates/htui-store/src/pg/read.rs:1702` (item filter's third arm and `refused` read); `cache/read.rs:1731` (`LATEST_ID_OF_I`); `mem.rs:2683` | The new fourth arm and the `close_outs` read are modeled on it. |
| Refusal sentence | `crates/htui-core/src/store/traits.rs:4898` `resolution_not_closable`, `close_out_needs_a_link` | `pub fn ... -> String`, wrapped in `StoreError::Constraint`, with the same words from every store. |
| Close-out body | `mem.rs:9814` `State::close_out`; `pg/write.rs:12636` `PgStore::close_out` | Decide everything first, then write. Pg locks the item `FOR UPDATE` first. |
| Re-confirm | `mem.rs:10984` `State::reconfirm`; `pg/write.rs:13367` (`FOR SHARE OF r`) | Live citation, then withdrawn, then the re-stamp. |
| Store conformance | `crates/htui-core/src/store/conformance.rs` `CASES` and `run_case_inline`; `READ_CASES` and `run_read_case` (Mem, Pg and mirror) | A case name in the list and an arm in the dispatcher, with pins moved in `htui-core/tests/it/mem_store.rs` and `htui-store/tests/it/pg_conformance.rs`. |
| Mirror parity | `crates/htui-store/tests/it/cache.rs` `the_mirror_derives_the_landing_like_postgres` (~3700) | Write on Pg, run one pass, then compare the Pg and cache answers. |
| Orch case | `crates/htui-orch/src/conformance.rs:10471` `auto_mode_skips_soft_gates` | `start_in(.., RunMode::Auto)`, then `state_of`, then `orch.store()` reads. |
| Engine store-order mimic | `crates/htui-orch/src/engine.rs:3199` `close_out`; test `close_out_refuses_a_name_on_a_linkless_resolution_before_the_lookup` (~23444) | The pre-check answers with the store's own sentence. |
| Waiting classifier tests | `crates/htui-worker/src/views.rs` `landing_refused()`, `expected_since`, `park_kind_agrees_with_waiting` | One fixture per reason and one `since` rule per reason. |

## Files to Change

| File | Action | Task |
|---|---|---|
| `crates/htui-core/src/model/closeout.rs` | CREATE | T1 |
| `crates/htui-core/src/model/{mod,integration,item,waiting}.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/{traits,mem,worker,conformance}.rs` | UPDATE | T1 |
| `crates/htui-core/tests/it/mem_store.rs` | UPDATE (pins) | T1 |
| `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs` | UPDATE (delegations) | T1 |
| `crates/htui-store/src/{pg/read,pg/write,cache/read,backend,writer,worker,vector_sync}.rs` | UPDATE | T2 |
| `crates/htui-store/.sqlx/*` | REGENERATE | T2 |
| `crates/htui-store/tests/it/{pg_conformance,cache,pg_criteria}.rs` | UPDATE | T2 |
| `crates/htui-orch/src/{engine,conformance}.rs`, `crates/htui-orch/tests/it/{fake_conformance,landing}.rs` | UPDATE | T3 |
| `crates/htui-worker/src/views.rs` | UPDATE | T4 |
| `crates/htui/src/state_cmd.rs`, `crates/htui/src/store_worker.rs` | UPDATE | T4 |
| `crates/htui/**/snapshots/*.snap` (moved by S11), other htui tests that assert demo waiting rows | UPDATE | T4 |

## Task graph

| Task | Foundation | Depends on | Crates |
|---|---|---|---|
| T1 Core model, law, Mem store and conformance | **yes** (all later tasks) | - | htui-core, htui-agent |
| T2 Postgres and mirror | **yes** (T4) | T1 | htui-store |
| T3 Engine pre-check and auto-mode pins | no | T1 | htui-orch |
| T4 `CloseOut` reason, classifier and htui | no | T1, T2, T3 | htui-worker, htui |

T2 and T3 are independent: their file sets are disjoint (`crates/htui-store/**` and
`crates/htui-orch/**`), and htui-orch's dependencies (htui-core, htui-agent) exclude htui-store.
The workspace does not compile between T1 and T4 (T1 changes traits that T2 implements), so every
check below is crate-scoped. The workspace gate is the caller's, after T4.

## Tasks

### Task T1: Core model, close-out law, MemStore and conformance (foundation)

**Files owned:** `crates/htui-core/src/model/closeout.rs` (new), `crates/htui-core/src/model/mod.rs`,
`crates/htui-core/src/model/integration.rs`, `crates/htui-core/src/model/item.rs`,
`crates/htui-core/src/model/waiting.rs`, `crates/htui-core/src/store/traits.rs`,
`crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/worker.rs`,
`crates/htui-core/src/store/conformance.rs`, `crates/htui-core/tests/it/mem_store.rs`,
`crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs`.

**Read first:** Shared decisions S1-S8, then:
- `model/waiting.rs` (whole file);
- `model/item.rs`: `ItemState::of_landing`, `RunLanding::of`, `Resolution::{closes_from, default_for}`;
- `model/run.rs:149` `latest_graph_run` and `:160` `latest_live_graph_run`;
- `model/run.rs:1057` `GraphSnapshot::last_output_kind(&Value)`;
- `mem.rs:2683` `State::waiting_candidates`, `:9814` `State::close_out`, `:10984`
  `State::reconfirm`, `:10223` `State::item_citations`, `:7189` `latest_graph_run_of`;
- `traits.rs:2516-2557`: the `close_out` doc and its guard order.

**Types and signatures** (`model/closeout.rs`; re-exported from `model/mod.rs`):

```rust
/// One integration record of a run of the item, with what the checklist words it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseOutRecord { pub record: Integration, pub repo_name: String, pub run_queued_at: DateTime<Utc> }

/// An item whose live `parent` link points at the item being closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenChild { pub item: ItemId, pub project_id: ProjectId, pub key: String, pub status: Status }

/// What every backend reads for one item (S5). `children`: every live `parent` link into the
/// item, whatever the child's status (assemble drops closed children).
#[derive(Debug, Clone, PartialEq)]
pub struct CloseOutFacts { pub item: Item, pub runs: Vec<Run>, pub records: Vec<CloseOutRecord>,
                           pub citations: Vec<ItemCitation>, pub children: Vec<OpenChild> }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloseOutChecklist {
    pub item: ItemId, pub key: String, pub title: String,
    pub status: Status,
    pub state: ItemState,              // of_landing(status, latest status, RunLanding::of(latest records))
    pub live_run: Option<RunId>,       // first active run of ANY kind by (queued_at, id), as close_out names it
    pub latest_run: Option<RunId>,     // latest graph run, cancelled skipped
    pub finished: bool,                // latest graph run is done
    pub landed: bool,                  // every record of latest_run is_landed (vacuously true)
    pub waiting: bool,                 // waits_for_close_out (S1): agrees with the CloseOut row
    pub records: Vec<CloseOutRecord>,  // every run's records, by (run_queued_at, run id, repo_name bytes, repo id)
    pub proposed: Resolution,          // S6
    pub closable: Vec<Resolution>,     // S6, Resolution::ALL order
    pub suspect: Vec<ItemCitation>,    // citations with suspect == true, item_requirements order kept
    pub open_children: Vec<OpenChild>, // status != closed, by (key bytes, item id)
}
impl CloseOutChecklist {
    #[must_use] pub fn assemble(facts: CloseOutFacts) -> Self;
    #[must_use] pub fn has_open_children(&self) -> bool;
}
#[must_use] pub fn waits_for_close_out(status: Status, latest: Option<RunStatus>, live_graph_run: bool,
    latest_records: impl IntoIterator<Item = IntegrationState>) -> bool;

/// What a person accepted on the checklist (S8). M3 adds `follow_ups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseOutAccept { pub resolution: Resolution, pub names: Option<ItemId>, pub reconfirm: Vec<AcceptedReconfirm> }
impl CloseOutAccept { #[must_use] pub const fn new(resolution: Resolution, names: Option<ItemId>) -> Self; }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedReconfirm { pub requirement: RequirementId, pub kind: CitationKind, pub version: i32 }
```

Other changes:

- `model/waiting.rs`:
  - Add `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] pub struct
    CloseOutWaiting { pub run: RunId, pub run_queued_at: DateTime<Utc>, pub since: DateTime<Utc> }`.
  - Add the field `#[serde(default)] pub close_out: Option<CloseOutWaiting>` on
    `WaitingCandidate`.
  - Change `assemble(scope, items, runs, steps, refused, close_outs: Vec<(ItemId,
    CloseOutWaiting)>)`. It drops a close-out for an item that is not in `items`, as it drops
    `refused`.
  - Update the struct doc to name the fourth arm (S1).
- `model/integration.rs`: add `pub const fn is_settled(self) -> bool` (`Landed | PrMerged |
  PrClosed`), and extend `wire_names_and_is_landed` to assert it for every state.
- `model/item.rs`:
  - Add `Resolution::needs_landed_work(self) -> bool` (`Done | Concluded`).
  - Rewrite `ItemState::is_finished`'s doc: the "MOD-135's" sentence now names S4.
- `store/traits.rs`:
  - `ReadStore`: `async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist>;`,
    with a doc (S5).
  - `WriteStore`: `async fn close_out_accepted(&self, item: ItemId, accept: &CloseOutAccept,
    summary: NewDocument, commits: &[RunStepCommit]) -> Result<Document>;`, with the S8 guard
    order in the doc. `close_out`'s doc gains step 6 (S4) and says that it is `close_out_accepted`
    with no re-confirmations.
  - `waiting_candidates`'s doc: add the fourth arm.
  - New `pub fn close_out_needs_landed_work(item: ItemId, resolution: Resolution, run: RunId,
    unlanded: &[(RepoId, IntegrationState)]) -> String`. Its text: ``item {item} closes as
    `{resolution}` only once its work has landed: run {run} has `{repo}` {state}, … (R-TUI-9)``.
  - New `pub fn close_out_landed_refusal(item, resolution, run, records: impl IntoIterator<Item =
    (RepoId, IntegrationState)>) -> Option<String>`. It answers `None` unless
    `needs_landed_work()` and some record is not `is_landed`; the list is sorted by repo id.
  - New `pub fn reconfirm_saw_another_version(key: &str, kind: CitationKind, seen: i32, now: i32)
    -> String`. Its text: ``requirement {key} is at version {now}; the close-out accepted its
    `{kind}` citation at version {seen}: read the checklist again (R-ENT-15)``.
- `store/worker.rs`: `WorkerStore::close_out_accepted(..) -> impl Future<Output =
  Result<Document>> + Send` (doc `[`WriteStore::close_out_accepted`]`), plus the `MemStore` impl
  as a delegation.
- `store/mem.rs`:
  - `State::waiting_candidates` adds the S1 arm and its `CloseOutWaiting`, with `since` as in S2.
  - `State::close_out(item, accept: &CloseOutAccept, summary, commits, now)` follows the S8 order.
    `MemStore::close_out` calls it with `CloseOutAccept::new(resolution, names)`.
  - Add `MemStore::close_out_accepted` and `close_out_checklist`. The read builds `CloseOutFacts`
    from `items`, `runs`, `integrations` and `repos`, `item_citations`, and the live parent links.
- `htui-agent` `UsageSpy` (`src/conformance.rs`, by `close_out` ~1642 and `waiting_candidates`
  ~755) and `SpyStore` (`tests/it/recorder.rs` ~444, ~1381): add plain delegations for the two
  new methods.

**Tests first (TDD):**

1. Unit tests in `model/closeout.rs` (`#[cfg(test)]`):
   - `waits_for_close_out_reads_status_latest_live_and_records`: a matrix of every `Status`, of
     `latest` in `None` and every `RunStatus`, of `live` true and false, and of record sets
     `[]`, `[landed]`, `[landed, pending]`, `[pr_merged]`, `[pr_closed]`, `[pr_open]` and
     `[refused]`. It is true exactly per S1.
   - `assemble_proposes_by_finished_and_landed`:
     - a `verdict` last phase that has landed proposes `concluded`;
     - another finished kind proposes `done`;
     - a finished run with a `pending` record proposes `withdrawn`, with `closable` lacking `done`
       and `concluded`;
     - a blocked item proposes `withdrawn`;
     - an undecodable snapshot proposes `done` (`Some("")`).
   - `assemble_closes_nothing_over_a_live_run_or_a_closed_item`.
   - `assemble_orders_records_and_children_and_keeps_only_suspect_and_open`.
2. `model/item.rs`: `needs_landed_work_is_done_and_concluded` (over `Resolution::ALL`).
3. `model/waiting.rs`: extend `waiting_candidates_assemble_by_item_and_drop_orphans` with a
   close-out for an item in the list and one for an orphan.
4. `store/conformance.rs`: add five `CASES` (each registered in `CASES` and in `run_case_inline`):
   - `close_out_waits_for_a_finished_settled_item` (S1, S2). Fresh items on `PROJECT_HTUI`.
     - A `local` done run, and a push run whose record is `landed`, carry
       `close_out == Some(CloseOutWaiting { run, run_queued_at, since })`, where `since` is the max
       of the run's and the records' `updated_at`.
     - A `pending` record carries `None`.
     - A `refused` record carries `None` and keeps its `refused` list.
     - A blocked item carries `None`.
     - Once a rework run is queued, the item carries `None`.
     - The Graphics scope sees none of them.
     - For each item, `close_out_checklist(item).waiting` equals whether the candidate carries a
       close-out.
     - Build records as `the_latest_done_runs_landing_derives_the_item_state` (~26134) does,
       through `settle_landing` and `landing_landed` (~26094).
   - `close_out_refuses_done_over_unlanded_work` (S4).
     - `done` and `concluded` over a `pending` record, and over a `refused` one, answer
       `Constraint(close_out_needs_landed_work(..))`. Nothing is written: the item stays open with
       no `summary` document.
     - `withdrawn` over the refused record closes.
     - After the record lands, `done` closes.
     - A name on `done` over an unlanded run answers the landed sentence, not
       `close_out_names_no_link` (law before link).
   - `close_out_checklist_reads_records_citations_and_children` (S5, S6).
     - Two runs with records, which come back in the S5 order with repo names.
     - A suspect citation, made by `cite` then `amend_requirement` as
       `a_newer_version_makes_a_citation_suspect_until_reconfirmed` (~24217) does, comes back
       alone in `suspect`; a fresh citation does not.
     - Two `parent` children, one open and one closed: only the open one is listed.
     - A withdrawn parent link is not listed.
     - `NotFound { entity: "item" }` for an unknown item.
   - `close_out_accepted_reconfirms_in_the_same_transaction` (S8).
     - Accepting one of two suspect citations, at the version the checklist showed, closes the
       item.
     - The accepted citation is no longer suspect.
     - The other citation stays suspect.
     - The summary is written.
   - `close_out_accepted_refusals_write_nothing` (S8). Each of these leaves the item open, every
     citation's stamp unchanged and no `summary` document:
     - a stale `version`, with the `reconfirm_saw_another_version` sentence;
     - an unknown citation, with `NotFound item_requirement`;
     - an `addresses` citation of a withdrawn requirement, with `withdrawn_requirement_cited`;
     - a later-guard failure (a commit row naming an unknown step, `NotFound run_step`) on top of an
       otherwise good accept.
5. `store/conformance.rs`: add one `READ_CASES` case (registered in `READ_CASES` and in
   `run_read_case`). It runs on Mem, Pg and the mirror.
   - Name: `close_out_rows_and_checklists_of_the_fixture`.
   - `waiting_candidates(&platform_scope())` carries `close_out` for `ids::HTUI_ANA_1` (`RUN_3`,
     `since == RUN_3.updated_at`, `demo_at(1, 17)`) and for `ids::AGY_ANA_1` (`RUN_7`,
     `demo_at(1, 21)`), and for no other item.
   - `close_out_checklist(HTUI_ANA_1)`: `waiting`, `finished`, `landed`, no records, the
     fixture's suspect citation, no children, and `proposed == default_for(Open,
     last_output_kind(RUN_3 snapshot))`.
   - `HTUI_FEAT_1` has `live_run == Some(RUN_4)` and `closable` empty.
   - `FIX-1` (closed) has `closable` empty.
6. Existing cases whose expected candidate list covers the Platform scope gain the two fixture rows
   at their canonical places. In `CandidateShape` they are `(HTUI_ANA_1, Open, [])` (before
   `HTUI_FEAT_2`) and `(AGY_ANA_1, Open, [])` (last). The known ones are:
   - `waiting_candidates_hold_every_park_and_nothing_else` (~29493);
   - `waiting_candidates_follow_blocked_items_and_parked_runs` (~23130).

   Run every case that calls `waiting_candidates` (see `git grep -n "waiting_candidates(" --
   crates/htui-core/src/store/conformance.rs`) and amend only these fixture rows.
7. `htui-core/tests/it/mem_store.rs`: move the `CASES` pin from 417 to 422 and the `READ_CASES`
   pin from 16 to 17, with message text in the existing style.
8. Gotcha: `every_cross_referenced_test_name_exists` (`conformance.rs` ~50380) panics when a
   `conformance.rs` doc names a `views.rs::…` test. Do not cross-reference T4's tests from here.

**Check:**
```bash
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'
cargo clippy -p htui-core --all-features --all-targets -- -D warnings
cargo clippy -p htui-core -- -D warnings
cargo clippy -p htui-agent --all-features --all-targets -- -D warnings
cargo doc -p htui-core --all-features --no-deps
cargo fmt
```
Do not run a workspace build. It stays red until T2 to T4 land (by design).

### Task T2: Postgres, the mirror and the store wrappers (foundation for T4)

**Depends on:** T1. **Files owned:** `crates/htui-store/src/pg/read.rs`,
`crates/htui-store/src/pg/write.rs`, `crates/htui-store/src/cache/read.rs`,
`crates/htui-store/src/backend.rs`, `crates/htui-store/src/writer.rs`,
`crates/htui-store/src/worker.rs`, `crates/htui-store/src/vector_sync.rs`,
`crates/htui-store/.sqlx/` (regenerated), `crates/htui-store/tests/it/pg_conformance.rs`,
`crates/htui-store/tests/it/cache.rs`, `crates/htui-store/tests/it/pg_criteria.rs`.

**Read first:**
- S1-S8.
- T1's `model/closeout.rs` and its trait docs (the spec).
- `pg/read.rs:1702` `waiting_candidates` (the third arm and the `refused` read).
- `cache/read.rs:1731` (`LATEST_ID_OF_I`, `RUN_SELECT`, `run_of`, `item_of`).
- `pg/write.rs:12636` `close_out`, `:13367` `reconfirm`, `:12123` `integrations` (the
  `Integration` column list).
- Memory note: `sqlx prepare` needs a migrated scratch DB, and the sandbox recipe is in
  `docs/hr-sandbox.md`.

**Changes:**

- **Pg `waiting_candidates`.** Add the fourth arm to the item filter:

  ```sql
  OR (i.status = 'open'
      AND NOT EXISTS (SELECT 1 FROM run lv WHERE lv.item_id = i.id AND lv.kind = 'graph'
                        AND lv.status IN ('queued','running','awaiting_approval','stopped'))
      AND EXISTS (SELECT 1 FROM (<latest graph run of i, as the third arm>) lr
                   WHERE lr.status = 'done'
                     AND NOT EXISTS (SELECT 1 FROM integration g WHERE g.run_id = lr.id
                                       AND g.state NOT IN ('landed','pr_merged','pr_closed'))))
  ```

  Then add a fourth flat read, `close_outs`: `i.id`, `lr.id`, `lr.queued_at`, and
  `GREATEST(lr.updated_at, (SELECT MAX(g.updated_at) FROM integration g WHERE g.run_id = lr.id))
  AS "since!"`. It uses the same `LATERAL` and conditions, and is passed to `assemble`.
  (`GREATEST` ignores `NULL`.)
- **Pg `close_out_checklist`.**
  - `self.item(item)`; `None` is `NotFound { entity: "item" }`.
  - Every run of the item, through the `Run` select of `waiting_candidates` without its status
    filter.
  - The records, from `integration g JOIN run r ON r.id = g.run_id JOIN repo rp ON rp.id =
    g.repo_id WHERE r.item_id = $1` (every `Integration` column, `rp.name`, `r.queued_at`).
  - `self.item_requirements(item)`.
  - The children, from `item_link l JOIN item c ON c.id = l.from_item_id WHERE l.to_item_id = $1
    AND l.kind = 'parent' AND l.deleted_at IS NULL`.
  - Then `CloseOutChecklist::assemble`.
- **Pg `close_out_accepted`.** Move today's `close_out` body here, and make `close_out` call it
  with `CloseOutAccept::new(resolution, names)`. Add:
  - The latest-run query reads `id` and `status`.
  - After `closes_from`, read `SELECT repo_id, state FROM integration WHERE run_id = $1` for the
    latest run, and apply `close_out_landed_refusal`.
  - After the link rule, check each accepted citation as `reconfirm` does (`FOR SHARE OF r`, read
    `r.version` too): `NotFound` (`citation_key`), then withdrawn, then
    `reconfirm_saw_another_version` when `r.version != version`.
  - After the link upsert, run `UPDATE item_requirement SET requirement_version = $4 WHERE ... AND
    deleted_at IS NULL`, once per accepted citation.
  - Keep the item lock first, the `Box::pin` pattern and one transaction. Update the method doc to
    the S8 order.
- **Cache `waiting_candidates`.** Add the same fourth arm over `LATEST_ID_OF_I`. For the
  `close_outs` read, select `lr.updated_at` and `(SELECT MAX(g.updated_at) ...)` as two columns and
  take the max in Rust: SQLite's scalar `MAX(x, NULL)` is `NULL`.
- **Cache `close_out_checklist`.** Read the same facts over the mirror. `item_link` holds live rows
  only (no `deleted_at` column), and `item_requirements` is the mirror's own.
- **Wrappers** (plain dispatch or delegation):
  - `Backend` (`backend.rs` ~1460): `close_out_checklist` over Memory, Online and Offline.
  - `Writer` (`writer.rs` ~347 read, ~1783 write): `close_out_checklist` and `close_out_accepted`.
  - `worker.rs`: `WorkerStore::close_out_accepted` for `PgStore` (~470) and `Writer` (~1194), as
    `WriteStore::close_out_accepted(self, ..)`.
  - `Unlisted` (`vector_sync.rs` ~1738): `close_out_checklist`.
- **`.sqlx`.** From `crates/htui-store`, against a migrated scratch database (sandbox DSN, no
  password), run `cargo sqlx prepare -- --all-features --all-targets`. Without those flags it
  deletes the feature-gated entries. Commit the new and removed files.

**Tests first (TDD):**

1. `tests/it/pg_conformance.rs`: move `EXPECTED_CASES` from 417 to 422, extend the doc line and the
   message ("MOD-135 M1's five close-out cases make it 422"), and run the five new cases and the
   read case on Pg.
2. `tests/it/cache.rs`: add `the_mirror_derives_close_out_rows_and_checklists_like_postgres`.
   - On Pg: a done push run with a `landed` record; another with a `pending` record; a `parent`
     child; a suspect citation.
   - Run one pass, then assert the following, Pg against the cache:
     `waiting_candidates(scope)` is equal, including `close_out`; `close_out_checklist(item)` is
     equal for all three items.
   - Mirror `the_mirror_derives_the_landing_like_postgres` (~3700).
   - `the_mirror_passes_the_read_cases` already runs T1's read case.
3. `tests/it/pg_criteria.rs`: add `a_close_out_reconfirm_and_an_amend_serialise`.
   - Two connections: one `close_out_accepted` re-confirming citation C at version v, and one
     `amend_requirement` of C's requirement.
   - Neither deadlocks (`40P01`).
   - Either the close-out commits first (item closed, C stamped v, and after the amend C reads
     suspect again), or the amend commits first and the close-out answers
     `reconfirm_saw_another_version` with nothing written.
   - Mirror the races in `a_close_out_naming_a_canonical_races_an_agent_proposal` (~12995).
4. Any htui-store `it` test that asserts a demo waiting list moves only by the two S11 rows.

**Check:**
```bash
cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^cache::/) or test(/^pg_criteria::/) or test(/^read_only_pg::/))'
cargo nextest run -p htui-store --all-features -E 'not binary(it)'
( cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_prepare_check cargo sqlx prepare --check -- --all-features --all-targets )
cargo clippy -p htui-store --all-features --all-targets -- -D warnings
cargo clippy -p htui-store -- -D warnings
cargo doc -p htui-store --all-features --no-deps
cargo fmt
```
`HTUI_TEST_DATABASE_URL` is set in the sandbox. A suite that reports `skipped: HTUI_TEST_DATABASE_URL
not set` has not run.

### Task T3: Engine pre-check and auto-mode pins

**Depends on:** T1 (independent of T2). **Files owned:** `crates/htui-orch/src/engine.rs`,
`crates/htui-orch/src/conformance.rs`, `crates/htui-orch/tests/it/fake_conformance.rs`,
`crates/htui-orch/tests/it/landing.rs`.

**Read first:**
- S4 and S9.
- `engine.rs:3199` `close_out` (the named-linkless branch).
- `engine.rs` ~23043 `unblock_retries_a_refused_landing_and_answers_a_stale_press`: how a test
  builds a done run with a refused record.
- `conformance.rs:10471` `auto_mode_skips_soft_gates` and `:2095` `state_of`.
- `tests/it/landing.rs:193` `a_push_runs_finish_lands_it_and_notes_it`.

**Changes:**
- `Engine::close_out`, in the `names.is_some() && !(Duplicate | Superseded)` branch: after
  `closes_from` passes, when `resolution.needs_landed_work()` and the latest graph run exists, read
  `self.parts.store.integrations(latest.id)`. If `close_out_landed_refusal(item, resolution,
  latest.id, records.iter().map(|r| (r.repo_id, r.state)))` is `Some(why)`, return
  `EngineError::Store(StoreError::Constraint(why))`. Update the doc comment (store order: law,
  landed, then the name). No other engine change. `Command::CloseOut` is unchanged (S10).
- `conformance.rs`: add the case `auto_mode_stops_at_the_close_out_row` to `CASES` and to its
  dispatcher.
  - It sets up as `auto_mode_skips_soft_gates` does (`feat_3_gated(.., Gate::Always, gate_hard =
    false)`, `start_in(.., RunMode::Auto)`).
  - The run ends `done`.
  - `item_of(HTUI_FEAT_3)` has `(status, resolution, closed_at) == (Open, None, None)`.
  - `orch.store().waiting_candidates(&Scope { workspace_id: ids::WORKSPACE_PLATFORM, project_ids:
    vec![ids::PROJECT_HTUI] })` holds `HTUI_FEAT_3` with `close_out.map(|c| c.run) ==
    Some(run)`.
  - `state_of == ItemState::Done`.
  - Move the pin from 295 to 296 in `cases_are_unique_and_counted` (`conformance.rs` ~21217) and in
    `tests/it/fake_conformance.rs` `cases_len_is_pinned`, with text in the existing style
    ("MOD-135 M1's auto-mode close-out stop 296").

**Tests first (TDD):**
1. `engine.rs` tests: add `close_out_refuses_unlanded_work_before_a_name`.
   - A done run with a `pending` record (built as the Unblock retry test builds its refused one).
   - `Command::CloseOut { resolution: Done, names: Some("FEAT-99") }` answers the
     `close_out_needs_landed_work` sentence, not `close_out_names_no_link`.
   - Nothing is written.
2. `conformance.rs`: `auto_mode_stops_at_the_close_out_row`, as above.
3. `tests/it/landing.rs`: add `a_landed_push_run_waits_for_close_out_and_stays_open`.
   - Before landing (the record is `pending`): no `close_out` on the candidate, and the item is
     open.
   - After a sweep lands it: `close_out` names the run, the item is still `open` with no
     resolution, and `close_out_checklist(item).landed && proposed == Done` (or `Concluded` for a
     verdict graph).

**Check:**
```bash
cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or test(/^landing::/))'
cargo nextest run -p htui-orch --all-features -E 'not binary(it) and test(/close_out/)'
cargo clippy -p htui-orch --all-features --all-targets -- -D warnings
cargo fmt
```

### Task T4: The `CloseOut` reason, the classifier and htui

**Depends on:** T1, T2, T3. **Files owned:** `crates/htui-worker/src/views.rs`,
`crates/htui/src/state_cmd.rs`, `crates/htui/src/snapshots/htui__state_cmd__tests__*.snap`,
`crates/htui/src/store_worker.rs` (tests only), and every htui `.snap` file or htui test that S11
moves (`crates/htui/tests/it/**`, `crates/htui/src/**/snapshots/**`).

**Read first:**
- S2 and S11.
- `views.rs:708` `WaitingReason` and `label`; `views.rs` `waiting` (the `landing` row ~1045 is the
  model).
- `views.rs` tests: `candidate()` (~1804), `expected_since` (~1867), `landing_refused()` (~1914)
  and `park_kind_agrees_with_waiting` (~2840).
- `state_cmd.rs` ~820-870 `ReasonDoc` and ~1296 `EVERY_REASON`.
- `store_worker.rs` ~6019 `serve_waiting_lists_the_scope_rows_items_first`.

**Every exhaustive match over `WaitingReason`:**
- `views.rs` `WaitingReason::label`.
- `views.rs` test `park_kind_agrees_with_waiting::kind_of`, which gains `CloseOut => None`.
- `state_cmd.rs` `impl From<WaitingReason> for ReasonDoc`.
- `state_cmd.rs` `ReasonDoc::label`, a match over `ReasonDoc`, which gains `CloseOut`.

Non-exhaustive uses that still need care:
- `views.rs` `expected_since` (wildcard panic), which gets a `CloseOut` rule:
  `candidate.close_out.since`.
- `state_cmd.rs` tests `EVERY_REASON: [_; 8]`, which becomes 9.

Nothing else in the workspace names `WaitingReason::` (checked across every `*.rs`).

**Changes:**
- `views.rs`:
  - Add `WaitingReason::CloseOut`, declared after `Landing`, documented ("MOD-135 M1: open, latest
    graph run `done` and settled (S1): close it out"), with `label` `"close-out"`.
  - Add `const CLOSE_OUT_TEXT: &str = "finished: close it out";`.
  - In `waiting`, after the `landing` row: `if let Some(close) = &candidate.close_out {
    keyed.push(row(Some((close.run_queued_at, close.run)), None, String::new(),
    WaitingReason::CloseOut, CLOSE_OUT_TEXT.to_owned(), close.since)); }`.
  - Update the `WaitingRow::run` and `since` docs, and `waiting`'s doc.
  - The test helper `candidate()` gains `close_out: None`.
- `state_cmd.rs`: add `ReasonDoc::CloseOut` (doc "A finished, settled item awaiting its close-out
  (MOD-135 M1).", serialised `close_out`), and the arms in `From` and in `label`.

**Tests first (TDD):**
1. `views.rs` tests:
   - `a_finished_settled_item_is_one_close_out_row`: a candidate with `close_out: Some(..)` and no
     runs gives exactly one row. That row has `reason == CloseOut`, `run == Some(close.run)`,
     `step == None`, the label `""`, `CLOSE_OUT_TEXT` and `since == close.since`. `working` is
     unchanged.
   - `a_close_out_row_sorts_by_its_run_like_a_landing_row`.
   - In `park_kind_agrees_with_waiting`, add the fixture `add("close_out", close_out_waiting(),
     &|_| Parity::NoRunRule)`.
2. `state_cmd.rs` tests: `EVERY_REASON` gains `CloseOut`. A ninth row (`MOD-12`, `CloseOut`,
   with run, no step, `"finished: close it out"`) joins `eight_rows` (rename it to `nine_rows`),
   and the JSON test asserts `"reason": "close_out"`. Re-accept `waiting_online.snap` and its
   siblings after review.
3. `store_worker.rs` `serve_waiting_lists_the_scope_rows_items_first`: the key list becomes
   `["WS-1", "htui:ANA-1", "htui:FEAT-2", "htui:TOOL-1", "agy:ANA-1"]` (confirm against the run).
4. Snapshots (S11):
   - Run `cargo insta test -p htui --all-features --test-runner nextest`.
   - Inspect every `.snap.new` against the S11 rule (`git diff --stat` after accepting; spot-read
     at least one header, one waiting overlay and one leave overlay snapshot).
   - Run `cargo insta accept`.
   - Any diff outside S11 means stop and report it, without accepting it.

**Check:**
```bash
cargo nextest run -p htui-worker --all-features
cargo insta test -p htui --all-features --test-runner nextest   # then review and cargo insta accept
cargo nextest run -p htui --all-features
cargo clippy -p htui-worker -p htui --all-features --all-targets -- -D warnings
cargo clippy -p htui-worker -p htui -- -D warnings
cargo doc -p htui-worker --all-features --no-deps
cargo fmt
```

## File-set intersections

| Pair | Shared files | Verdict |
|---|---|---|
| T1 / T2 | none (T1: htui-core and htui-agent; T2: htui-store) | Sequential anyway: T2 implements T1's traits. |
| T1 / T3 | none | Sequential: T3 calls T1's helpers. |
| T2 / T3 | none (`crates/htui-store/**` and `crates/htui-orch/**`) | May run in parallel. |
| T4 / others | none in source. T4 reads T1 to T3 through compiled crates, and its moved snapshots depend on T1's demo rows and T2's `Backend` dispatch. | Must run last. |

Hidden coupling (memory: parallel fan-out):
- `.sqlx` is T2's alone.
- The conformance `CASES` and `READ_CASES` pins live in T1 (`mem_store.rs`) and T2
  (`pg_conformance.rs`), so the two must agree on 422 and 17.
- The orch pins (296) are both T3's.
- No task writes the demo fixture.

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `WaitingReason` is in `htui-worker/src/views.rs` (~708), has 8 variants, derives `Ord`, and its declaration order is the last sort key | true | read `views.rs:705-746` |
| C2 | The exhaustive matches over `WaitingReason` are `label`, the `park_kind_agrees_with_waiting::kind_of` test and `state_cmd.rs` `From` (plus `ReasonDoc::label` over `ReasonDoc`); no other crate names it | true | python scan of every `git ls-files '*.rs'` for `WaitingReason::`, plus gortex usages (6 files) |
| C3 | `WaitingCandidate` struct literals exist only in `model/waiting.rs` tests (3) and `views.rs` `candidate()` (1) | true | gortex text `WaitingCandidate {` |
| C4 | `WaitingCandidate::assemble` is called by Pg `read.rs:1880`, cache `read.rs:1836`, `mem.rs:2750` and `waiting.rs:291` | true | gortex text `::assemble(` |
| C5 | `ReadStore` is implemented by MemStore, PgStore, CacheStore, Backend, Writer, Unlisted, UsageSpy and SpyStore | true | gortex text `Store for ` |
| C6 | `WriteStore` is implemented by MemStore, PgStore, Writer, UsageSpy and SpyStore; `WorkerStore` by MemStore (core `worker.rs`), PgStore and Writer (`htui-store/src/worker.rs`) | true | same scan |
| C7 | Refusals are `StoreError::Constraint(sentence)` from `pub fn`s in `traits.rs` | true | `traits.rs:4898-4930`, `error.rs` |
| C8 | Pg `close_out`'s order is: item `FOR UPDATE`, live run, summary kind and item, `closes_from`, link rule, commit steps, writes; Mem's order is the same | true | `pg/write.rs:12636-12809`, `mem.rs:9814-9889` |
| C9 | `Engine::close_out` pre-checks `closes_from` and then answers `close_out_names_no_link` for a name on a linkless resolution | true | `engine.rs:3199-3264` |
| C10 | The only production store `close_out` caller is `Engine::close_out` via `Command::CloseOut`, sent only by `runs.rs` `close_out_key`; htui-mcp `item_status` writes a note only; nothing in auto mode closes | true | gortex text `.close_out(` and `Command::CloseOut`; `htui-mcp/src/tools/status.rs` |
| C11 | `htui-store` cannot depend on `htui-orch` (so the summary preview stays in the engine) | true | `htui-orch/Cargo.toml` comment; htui-store's dependencies are htui-core only |
| C12 | The mirror carries `item`, `item_link` (no `deleted_at`), `run`, `integration`, `repo`, `requirement` and `item_requirement`: no cache migration is needed | true | `cache/mod.rs:59` `MIRRORED_TABLES` (25); `cache_migrations/0001`, `0013` |
| C13 | No migration is needed: D1 and D2 are derived from `item`, `run` and `integration` | true | S1 and S4 SQL use existing columns only (`0039_integration.sql`) |
| C14 | Nothing moves a record out of `landed`: settle moves only `pending`, retry moves only `refused` | true | `mem.rs:9526`, `:9795`; conformance `settle_integration_lands_or_refuses_once` pins Pg alike |
| C15 | The demo has open `HTUI_ANA_1` over `RUN_3` done and open `AGY_ANA_1` over `RUN_7` done, no integration records and no parent links; only FIX-1 is closed | true | `fixtures.rs:1660-1770`; gortex text in fixtures for `Integration`, `LinkKind::Parent` (0 hits) and `Status::Closed` (FIX-1) |
| C15b | The fixture's one suspect citation is HTUI_ANA_1's `addresses` of `REQ_ENT_1` (stamp 1; ENT-1 amended to 2) | true | `fixtures.rs:2290-2296`, `the_fixture_has_one_suspect_citation` |
| C16 | The demo's Platform waiting rows today are `htui:FEAT-2` and `htui:TOOL-1` (about 90 snaps show `2 waiting`) | true (count is a lower bound) | `store_worker.rs:6052`; grep of `crates/htui` `.snap` files |
| C17 | `CASES` is 417 (pinned in `mem_store.rs:64` and `pg_conformance.rs` `EXPECTED_CASES`); `READ_CASES` is 16 (pinned in `mem_store.rs:150`) and runs on Mem, Pg and the mirror | true | read the pins; `cache.rs:2918` and `pg_conformance.rs:210` |
| C18 | Orch `CASES` is 295, pinned in `conformance.rs:21217` and `tests/it/fake_conformance.rs:15` | true | read both |
| C19 | Platform scope is `[PROJECT_HTUI, PROJECT_AGY]` | true | `conformance.rs:5199` |
| C20 | Postgres `GREATEST` ignores `NULL`; SQLite scalar `MAX(x, NULL)` is `NULL` | true | probe: `psql` gave `5`; `sqlite3` gave `(None, 5)` |
| C21 | `GraphSnapshot::last_output_kind(&Value) -> Option<String>`; `ItemCitation` carries `suspect` and the whole `Requirement` | true | `run.rs:1057`; `requirement.rs:384` |
| C22 | htui-orch depends on htui-core and htui-agent only (dev too); htui-store has no htui-agent edge, so T2 and T3 compile independently | true | Cargo.toml `[dependencies]` and `[dev-dependencies]` scan |
| C23 | `every_cross_referenced_test_name_exists` exists in `conformance.rs` | true | gortex symbol `conformance.rs:50380` |
| C24 | The sandbox has cargo-insta 1.48, nextest 0.9.151 and sqlx-cli 0.9, with `HTUI_TEST_DATABASE_URL` set | true | `cargo insta --version` etc.; env check |
| C25 | The PRD brief said the `CloseOutChecklist` itself carries "the summary preview" | **falsified** (layering) | C11: the store cannot build `closeout::Preview`. Amended to S7: the preview stays the engine's, and the checklist carries the record facts behind it. |
| C26 | Anchor `htui-worker/src/views.rs` `WaitingReason`, and `htui-orch/src/closeout.rs` and `engine.rs` close-out, are where the brief said | true | gortex symbols |

## Validation

Per-task checks are above. After T4, the caller runs the workspace gate (`bash scripts/gate.sh`),
which includes the featureless clippy and `doc` steps.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| The waiting-row SQL diverges across Pg, Mem and the mirror | M | One predicate (S1) in core; the read case runs on all three; T2's mirror parity test covers records and children |
| Snapshot churn hides a real regression | H | The S11 acceptance rule; T4 stops on any other diff |
| The Pg lock order between close-out re-confirm and `amend_requirement` | M | T2's `pg_criteria` race test; the item lock first, then `FOR SHARE` on the requirement, as `reconfirm` does |
| The lane halts on a cross-crate compile break | M | T1 owns every trait delegation outside htui-store; T4 owns every `WaitingReason` match; crate-scoped checks only until T4 |
| A parallel branch takes conformance pins (MOD-112, MOD-166) | H | Renumber pins at collect (422, 17 and 296 move by this item's count) |
| `.sqlx` entries are deleted by a featureless prepare | M | The T2 recipe passes `-- --all-features --all-targets` |

## Acceptance

- [ ] All tasks complete; every per-task check is green.
- [ ] A finished, settled item has a `CloseOut` row in Pg, Mem and the mirror (read case + parity test).
- [ ] `done`/`concluded` over an unlanded record is refused with `close_out_needs_landed_work` in Mem, Pg and the engine.
- [ ] `close_out_checklist` answers the same on all three backends.
- [ ] `close_out_accepted` re-confirms atomically; every refusal writes nothing.
- [ ] Auto mode ends at the row, with the item still `open` (orch case and landing test).
- [ ] The moved snapshots are reviewed under S11.
