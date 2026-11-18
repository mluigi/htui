# Plan: MOD-135 M3 - follow-up drafts on the close-out checklist

**Source PRD**: `.claude/prds/mod-135-close-out-checklist.prd.md`
**Selected Milestone**: 3 - Follow-up drafts
**Complexity**: Medium (four tasks over htui-core, htui-store, htui-orch and htui; no migration, no
new SQL text, so no new `.sqlx` entry; no new key action; no requirement edit)
**Builds on**: M1 (`.claude/plans/mod-135-m1-close-out-law-and-row.plan.md`, S1-S12), M2
(`.claude/plans/mod-135-m2-checklist-in-the-tui.plan.md`, D1-D10), and MOD-112 M5's draft store
(`.claude/plans/mod-112-m5-item-drafts.plan.md`, D1-D14). All three are on `main` and on this branch.

## Open questions for the maintainer

None. The PRD's open question is settled from code, below. D1-D11 are technical. One departs from
a hint in the code: the doc comments of `CloseOutChecklist` and `CloseOutAccept` say "M3 adds
`follow_ups`". This plan adds the field to neither (D1, D3) and updates those comments.

**The PRD's open question (the shape of MOD-112's draft store), answered from code:**
- **Storage.** One online-only table, `item_draft` (migration `0050_item_drafts`), which is not
  mirrored.
- **Row.** `Draft { id, number (draft:<n>), project_id (the target), kind_id: Option (SET NULL when
  the kind is deleted), title, body, run_id (the proposing run), step_id: Option, status
  pending|accepted|rejected, item_id (once accepted), decided_by, decided_at, reason, created_at }`
  (`htui-core/src/model/draft.rs`).
- **Link to an item.** A draft is tied to an item only through its run: the proposing item is
  `run.item_id`. There is no item column.
- **Access.** `DraftStore` is a supertrait of `WorkerStore`, implemented by `MemStore`, `PgStore` and
  `Writer`. Its methods:
  - `propose_draft`: fenced, an item run only, at most 20 per run.
  - `run_drafts`: one run's drafts, every status, by number.
  - `draft` and `draft_of_item`.
  - `pending_drafts`: only drafts with a step, joined to their slot.
  - `accept_draft`: one transaction that locks the draft, mints the item, marks the draft accepted
    and adds a person's `origin` link from the new item to the proposing item.
  - `reject_draft`.
- **No reads outside it.** No `ReadStore` read names the table (MOD-112 D8). `pg/draft.rs` is "the
  only Rust that names `item_draft`" (its module doc).

## Summary

The engine's close-out preview gains the item's pending follow-up drafts: every pending draft
proposed by any run of the item, by number. It reads them through `DraftStore::run_drafts`, not
through the `ReadStore` checklist. The Runs pane's checklist shows each draft as a row after the
suspect citations: `draft:7: accept|leave · <slug> · <KIND> · <title>`. Every row starts on
`leave`. A draft whose kind was deleted cannot be accepted here, and a dim line says why. The typed
summary gains ` · creates N follow-ups` when N > 0.

`Command::CloseOut` carries the accepted draft ids. The engine writes them through a new
`DraftStore::close_out_with_follow_ups`, which runs the close-out, the re-confirmations, and each
accepted draft's mint, mark and `origin` link in one transaction. Any refusal writes nothing. A left
draft stays pending, on the waiting list.

## Shared decisions

- **D1. Follow-ups stay out of `CloseOutChecklist`; the preview reads them.**
  - `CloseOutChecklist` is the answer of `ReadStore::close_out_checklist`. MOD-112 D8 says no
    `ReadStore` read names `item_draft`, and the cache cannot answer one. So the engine reads the
    drafts in `Engine::close_out_preview`, after the checklist:
    - for each `run` in `reads.summaries` (every run of the item, any kind):
      `htui_core::store::DraftStore::run_drafts(self.parts.store, run.id)`;
    - keep `status == Pending`, sort by `number`;
    - resolve the target slug through `WorkerStore::project(draft.project_id)` and the kind prefix
      through `WorkerStore::item_kinds(draft.project_id)`, one read per distinct project.
  - The narrowest seam is `run_drafts` per run, because it adds no trait read, no SQL and no
    `.sqlx` entry. An item has few runs.
  - The result rides on `closeout::Preview` as `follow_ups: Vec<FollowUp>`, the M2 D1 shape: one
    request, one reply.
  - Decided drafts are not listed:
    - a rejected one is history in its run's `item_read` `drafts`;
    - an accepted one is an item with an `origin` link to this one.
  - D8's closed reader list gains one person's reader, the close-out checklist. The doc of
    `DraftStore::run_drafts` says so.
- **D2. A follow-up row is accept or leave, and starts on leave (R-ID-6).**
  - Accept mints the draft as proposed: the store reads the locked row and mints its project, kind,
    title and body, priority 0, no tags, no paths, `step_graph_id: None` (the kind's default graph)
    and `target_id: None`.
  - Editing stays with the waiting list's prefilled form.
  - Leave writes nothing. `pending_drafts` has no item-status filter, so a left draft stays a `draft`
    row on the waiting list after the close. `upsert_link` has no closed-item guard (Pg nor Mem),
    and `item_link`'s only trigger is `trg_item_link_updated_at` (`BEFORE UPDATE`,
    `set_updated_at()`, `0001_init.sql:573-579`), so the waiting list can still accept it later.
  - A draft with `kind_id: None` is shown, stays on `leave` (the choice keys do nothing on its row),
    and carries the line `follow_up_has_no_kind(r)` beneath it.
  - Rejecting from the checklist is out of scope (D11).
- **D3. The write is a new `DraftStore` method; `WriteStore` and `CloseOutAccept` are unchanged.**
  ```rust
  /// (htui-core store/draft.rs, on `DraftStore`)
  fn close_out_with_follow_ups(
      &self,
      item: ItemId,
      accept: &CloseOutAccept,
      follow_ups: &CloseOutFollowUps,
      summary: NewDocument,
      commits: &[RunStepCommit],
  ) -> impl Future<Output = Result<CloseOutWritten>> + Send;
  ```
  The model, in `htui-core/src/model/closeout.rs`, re-exported from `model`. Both derive
  `Debug, Clone, PartialEq, Serialize, Deserialize`, plus `Eq` on the first:
  ```rust
  /// MOD-135 M3: the follow-up drafts a person accepted on the checklist, minted in the
  /// close-out's write. Keyed by draft, so a draft is accepted at most once and the store decides
  /// and locks them in id order.
  pub struct CloseOutFollowUps {
      /// Each accepted pending draft, with the id its item is minted as (UUIDv7, the caller's).
      pub accepted: BTreeMap<DraftId, ItemId>,
      /// The person accepting: each draft's `decided_by` and each item's `created_by`.
      pub decided_by: UserId,
      /// `item_revision.box_id` of each minted item.
      pub box_id: Option<BoxId>,
  }
  /// What `close_out_with_follow_ups` wrote.
  pub struct CloseOutWritten {
      /// The `summary` document, as `close_out_accepted` answers it.
      pub summary: Document,
      /// Each accepted draft's acceptance, in draft-id order.
      pub follow_ups: Vec<AcceptedDraft>,
  }
  ```
  Why this seam and not a `follow_ups` field on `CloseOutAccept`:
  - Every `WriteStore::close_out_accepted` implementor would have to mint or refuse drafts. Those
    are the five `impl WriteStore for` blocks: MemStore, PgStore, Writer, and htui-agent's
    `UsageSpy` and `SpyStore`; plus `WorkerStore::close_out_accepted` on MemStore, PgStore and
    Writer. (`Backend` and `vector_sync`'s test `Unlisted` implement only `ReadStore`, i.e.
    `close_out_checklist`.)
  - It would put `item_draft` SQL into `pg/write.rs`.
  - It would undo MOD-112 D4, which made `DraftStore` "so the `WriteStore` implementors do not each
    grow".

  With an empty `accepted`, the method writes what `close_out_accepted` writes, and
  `follow_ups: []`.
- **D4. Guard order and lock order (both stores alike).**
  1. Each accepted draft, in `BTreeMap` (draft-id) order:
     - unknown: `NotFound { entity: "item_draft" }`;
     - not pending: `Constraint(draft_decided(r, status))`;
     - its run's item is not `item`: `Constraint(follow_up_of_another_item(r, item))`;
     - `kind_id` is `None`: `Constraint(follow_up_has_no_kind(r))`.
  2. The close-out's own S8 order, unchanged: the live run, the summary, the law, landed work, the
     link, each re-confirmation, then the commits.
  3. Each mint (`mint_on` / `State::mint`), the mark, then the `origin` link: new item → `item`, a
     person's link (`proposer None`).

  On Postgres the drafts are locked `FOR UPDATE` (`lock_pending`) before the close-out's advisory
  lock, requirement locks and item lock:
  - `accept_draft` locks the draft and only then takes `FOR KEY SHARE` on the proposing item (the
    `origin` insert).
  - Locking the item first would close a cycle with it: the close-out holds the item `FOR UPDATE`
    and waits on the draft, while the accept holds the draft and waits on the item.
  - With drafts first, whichever transaction reaches the draft first runs to its commit, and the
    other then reads it decided. This holds for the **same** draft only.
  - **Fact-check amendment (sibling drafts).** A waiting-list `accept_draft` of *another* pending
    draft `d2` of the same item, targeting the same `(project, prefix)` as an accepted `d1`, closes
    a cycle as `accept_draft` stands today: the accept holds `d2`, then `mint_on`'s
    `item_key_counter` row (`INSERT … ON CONFLICT DO UPDATE`), then waits at the `origin` insert's
    `FOR KEY SHARE` on the item; the close-out holds `d1` and the item `FOR UPDATE`, then waits at
    its own `mint_on` on the same counter row (`40P01`, not at the item lock, so not retried). Fix,
    in T2: `accept_draft` takes `key_share_item(&mut tx, to)` on the proposing item right after
    `lock_pending` and before `mint_on` (the L1 pattern: the link insert's foreign-key lock, taken
    early; existing statement text, so no `.sqlx` entry). The accept then waits on the closing
    item before it holds the counter, and the close-out never waits on it.

  The `CLOSE_OUT_ATTEMPTS` retry wraps the new write as it wraps `close_out_accepted`: a `40P01` at
  the item lock (R2a) re-runs it. New narrow windows are not retried, and the code names them
  beside R2a's list (`close_out_accepted_once`'s comment):
  - a concurrent `delete_project`'s cascade deletes drafts in scan order while this write holds
    some of them; a `40P01` at `lock_pending` surfaces as is;
  - a concurrent `delete_item_kind` of an accepted draft's kind: its `ON DELETE SET NULL` waits on
    the draft this write holds while this write's mint waits on the deleted kind row (the same
    window `accept_draft` already has).

  MemStore cannot roll back (`MemStore::write` has no undo). It decides step 1 and the close-out's
  guards before its first write, and `State::close_out` already decides all of its own guards
  first (its first write, `write_document`, refuses before it pushes). **Fact-check amendment:**
  `State::mint` can still refuse on inputs the caller chose: an item id already in `self.items`
  (or two drafts mapped to one id) and a nil author (`require_author`); the summary's author is
  checked, not `decided_by`. So Mem's step 1 also refuses, before `State::close_out`: an accepted
  `ItemId` that repeats in the map or is already an item (`already_exists("item", id)`, mint's
  wording) and a nil `decided_by` (`require_author(decided_by, "item.created_by")`). Postgres
  meets the same inputs at the mint (PK / FK) and rolls back; the order differs only for these
  two, which the engine never sends (fresh `ItemId::new()` per draft, `self.parts.user`) and no
  case pins. After that a mint refusal is impossible: the kind exists (`kind_id` is `Some`, and a
  kind delete sets it `None`) and is the draft's project's (D5 of MOD-112). The code keeps it a
  `Result`, not an `expect`, as M2 R1a F5 did.
- **D5. Who decides.** `decided_by` is `self.parts.user`, the user that already authors the summary
  (`closeout::summary(.., self.parts.user, ..)`) and `run.started_by`. `box_id` is
  `Some(self.parts.box_id)`. This is the same person a waiting-list accept names (`this_user`)
  when the TUI is the caller.
- **D6. The command and the engine.**
  - `Command::CloseOut` gains `follow_ups: Vec<DraftId>`, the drafts accepted on the checklist in
    the row order shown.
  - `Engine::close_out` takes it. When it is empty, the engine calls `close_out_accepted` exactly as
    today, so M2's path and tests do not move.
  - Otherwise the engine calls `DraftStore::close_out_with_follow_ups` with
    `accepted = follow_ups.into_iter().map(|d| (d, ItemId::new())).collect()` (a repeat
    collapses), `decided_by: self.parts.user` and `box_id: Some(self.parts.box_id)`.
  - `CommandOutcome::ClosedOut { item, summary, version }` is unchanged (from `written.summary`).
    The minted items reach the Backlog on its next read, each with its `origin` link.
  - `Command` derives `PartialEq, Eq` and no serde; `DraftId` is `Eq`.
- **D7. Refusal texts.** There are two new `pub fn`s in `htui-core/src/store/draft.rs`, re-exported
  from `store/mod.rs` beside `draft_decided`:
  - `follow_up_of_another_item(draft: DraftRef, item: ItemId) -> String`:
    `"draft:7 was not proposed by a run of item `<item id>`"`.
  - `follow_up_has_no_kind(draft: DraftRef) -> String`:
    `"draft:7's kind was deleted: accept it from the waiting list, which picks another kind"`.

  The TUI shows a refusal as M2 D6 does: the overlay closes, nothing is written, and the status line
  reads `close_out: constraint violated: <sentence>`.
- **D8. The TUI rows.**
  - Rows are numbered as follows: 0 is the resolution, 1..=n are the suspect citations, and
    n+1..=n+m are the follow-ups.
  - The follow-ups section comes after the citations and before the open-children flag:
    - a heading `FOLLOW_UPS_HEAD = "follow-ups:"`;
    - one row per follow-up:
      `draft:<n>: <accept|leave> · <slug> · <KIND or ?> · <title on one line>`. The reference comes
      first and the choice second, so the ellipsis cuts the title, not the choice. The title is
      collapsed to one line as `htui-worker` `views.rs` `draft_text` does
      (`split_whitespace().join(" ")`). New constant: `ACCEPT = "accept"`; `LEAVE` is reused.
    - a kind-gone row is followed by a dim line, not a row: `"  " + follow_up_has_no_kind(r)`.
  - `has_rows()` is true with any citation or follow-up, so `CHECKLIST_HINT` shows.
  - `list.down`/`list.up` reach the last follow-up. `choice.prev`/`next`/`toggle` flip a follow-up
    row unless it is kind-gone.
  - `close_out_summary(preview, names, reconfirms, follow_ups: usize)` appends
    ` · creates <plural(n, "follow-up", "follow-ups")>` after the re-confirms suffix, only when
    n > 0.
  - The typed key sends `Command::CloseOut { .., follow_ups: checklist.follow_ups() }`.
- **D9. Snapshots.** The demo fixture loads no draft (`State::drafts` doc: "No fixture loads one";
  `fixtures.rs` has none), so no existing snapshot may move. T4 owns its one new snapshot. Any other
  `.snap.new` stops T4 and is reported.
- **D10. No migration, no new SQL text, no requirement edit.**
  - T2 lifts `draft()`'s query and `accept_draft`'s `UPDATE … SET status = 'accepted'` into helpers
    byte for byte, so their `.sqlx` entries are reused (memory: the offline hash is the literal
    query).
  - `R-TUI-9` already says the checklist carries "follow-up items as drafts" and that "nothing on it
    is written until the person accepts it". `R-MCP-2`'s `item_create` "proposes an item as a draft a
    person accepts". So no requirement text changes, and none may: REQUIREMENTS moves only by
    maintainer decision.
- **D11. Out of scope.**
  - Editing or rejecting a follow-up from the checklist: the waiting list's form does both.
  - Listing decided drafts.
  - Naming the minted keys in `ClosedOut` or in the summary document, whose bytes are unchanged.
  - Coordinator proposals (MOD-136) and related items beside a draft (MOD-161).

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Combined transaction, Pg | `crates/htui-store/src/pg/write.rs` `close_out_accepted` (~12750), `close_out_accepted_once` (~15424); `crates/htui-store/src/pg/draft.rs` `accept_draft` | retry loop over `_once`; `Ok(Err(sqlx))` = retryable `40P01` at the item lock; `lock_pending`, `mint_on`, `mint_refusal` after `rollback` |
| Combined write, Mem | `crates/htui-core/src/store/mem/draft.rs` `State::accept_draft`; `mem.rs` `State::close_out` (~9975) | decide every refusal, then write, inside one `self.write` closure |
| Refusal texts shared | `crates/htui-core/src/store/draft.rs` `draft_decided` | `#[must_use] pub fn … -> String`, re-exported from `store/mod.rs` |
| Draft conformance | `crates/htui-core/src/store/draft/conformance.rs` `DRAFT_CASES`, `run_draft_case_inline`, `proposer`, `proposed` | a named, boxed arm per case; a fresh store per case |
| Preview read in the engine | `crates/htui-orch/src/engine.rs` `close_out_preview` (~4098) | guard, reads, pure `closeout::preview`; M2 D1 |
| Store calls by path | `crates/htui-core/src/store/worker.rs` module doc (E0034) | `htui_core::store::DraftStore::run_drafts(self.parts.store, ..)` |
| Checklist rows | `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs` (`accepted: Vec<bool>`, `on_act`, `reconfirm`, `lines`) | one `Vec<bool>` per row kind; constants for texts |
| Draft row text | `crates/htui-worker/src/views.rs` `draft_text` (~1250) | `draft:7 · slug · KIND/? · one-line title` |
| E2E over the engine | `crates/htui/tests/it/backlog.rs:981` `the_close_out_reconfirms_a_suspect_citation` | `driving(MemStore::demo())`, keys, then store asserts |
| Pg close-out e2e | `crates/htui/tests/it/runs_pg.rs:1344` `a_close_out_reconfirms_on_postgres` | `Stack::new`, `stack.command`, `stack.take_status` |
| Pg race | `crates/htui-store/tests/it/pg_drafts.rs:444` `an_accept_racing_a_reject_has_one_winner` | `tokio::join!` two writes; exactly one wins; no `40P01` |

## Files to Change

| File | Action | Task |
|---|---|---|
| `crates/htui-core/src/model/closeout.rs`, `crates/htui-core/src/model/mod.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/draft.rs`, `crates/htui-core/src/store/mod.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/mem/draft.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/draft/conformance.rs`, `crates/htui-core/tests/it/draft_store.rs` | UPDATE | T1 |
| `crates/htui-store/src/pg/write.rs`, `crates/htui-store/src/pg/draft.rs`, `crates/htui-store/src/writer.rs` | UPDATE | T2 |
| `crates/htui-store/tests/it/pg_drafts.rs` | UPDATE | T2 |
| `crates/htui-orch/src/{closeout,command,engine,conformance}.rs` | UPDATE | T3 |
| `crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `.../runs/checklist.rs` | UPDATE | T4 |
| `crates/htui/src/run_worker.rs` (test module only) | UPDATE | T4 |
| `crates/htui/tests/it/{backlog,runs_pg}.rs`, new `crates/htui/tests/it/snapshots/it__backlog__runs_closeout_follow_up.snap` | UPDATE / CREATE | T4 |

## Task graph

| Task | Foundation | Depends on | Crates |
|---|---|---|---|
| T1 Model, trait, MemStore, conformance | **yes** (T2, T3) | none | htui-core |
| T2 PgStore and Writer | no | T1 | htui-store |
| T3 Engine: preview reads, command writes | **yes** (T4) | T1 | htui-orch |
| T4 Checklist rows in the Runs pane | no | T2, T3 | htui |

T2 and T3 share no file and no crate: `htui-orch` never depends on `htui-store` (its `Cargo.toml`,
ANA-2 invariant 10). They may run side by side after T1, in separate worktrees. The build is red in
places between tasks, by design (the M2 precedent):
- `htui-store` (PgStore, Writer) does not compile between T1 and T2: the new trait method has no
  impl.
- `htui` does not compile between T3 and T4: `Command::CloseOut` gains a field, and its literals
  live in htui.

Every check is crate-scoped, and the workspace gate belongs to the caller, after T4.

## Tasks

### Task T1: The model, the trait method, MemStore and the conformance cases (foundation)

**Files owned:**
- `crates/htui-core/src/model/closeout.rs` and `crates/htui-core/src/model/mod.rs`.
- `crates/htui-core/src/store/draft.rs` and `crates/htui-core/src/store/mod.rs`.
- `crates/htui-core/src/store/mem/draft.rs`.
- `crates/htui-core/src/store/draft/conformance.rs`.
- `crates/htui-core/tests/it/draft_store.rs`.

**Context.** MOD-135 M3 lists an item's pending follow-up drafts (MOD-112's `item_draft`) on the
close-out checklist. The drafts a person accepts are minted in the close-out's transaction. M3 does
not add a `follow_ups` field to `CloseOutAccept`, and leaves `WriteStore` untouched. Instead
`DraftStore` gains one write: `close_out_with_follow_ups`, which runs the close-out, the
re-confirmations, and each accepted draft's mint, mark and `origin` link as one write. Any refusal
writes nothing. The reasons are in D3.

**Read first:**
- `model/closeout.rs`: whole file. Note `CloseOutAccept` and the two doc lines "M3 adds
  `follow_ups`" (on `CloseOutChecklist` and `CloseOutAccept`).
- `model/draft.rs` (`Draft`, `DraftRef`, `AcceptedDraft`; `Draft`'s `Debug` prints no text).
- `store/draft.rs`: the whole trait, the module doc (D8's closed reader list) and `draft_decided`.
- `store/mem/draft.rs`: `State::pending_draft`, `State::accept_draft`.
- `store/mem.rs`: `State::close_out` (~9975, its guard order and its "decided first" rule),
  `MemStore::close_out_accepted` (~14755), `State::mint` (~2841), `MemStore::write` (~1851, no
  rollback).
- `store/draft/conformance.rs`: `DRAFT_CASES`, `run_draft_case_inline`, `proposer`, `proposed`,
  `accept_draft_mints_marks_and_links_in_one_write`.
- `store/conformance.rs` `close_out_accepted_reconfirms_in_the_same_transaction` (~53045) and its
  private helpers `new_document` (~10059) and `has_summary` (~52489), for the shape of a close-out
  call. That case closes a minted item (`finished_with_two_suspects`), not `ANA-1`, and its helpers
  are private to `store::conformance`: the draft cases build their own. Use the demo's suspect
  citation, `(HTUI_ANA_1, REQ_ENT_1, Addresses)` stamped at v1 (`fixtures.rs` ~2292, suspect per
  the fixture test ~2563): `AcceptedReconfirm { requirement: REQ_ENT_1, kind: Addresses, version:
  <the suspect row's requirement.version from close_out_checklist(ANA-1)> }`, and a
  `NewDocument { kind: "summary", item_id: HTUI_ANA_1, created_by: ids::USER, .. }`. Call
  `close_out_checklist` by path (`WorkerStore::close_out_checklist(store, ..)`, E0034: the case's
  bound is `WriteStore + WorkerStore + DraftStore`).

**Types and signatures:**
- `model/closeout.rs`: add `CloseOutFollowUps` and `CloseOutWritten` exactly as in D3. Import
  `std::collections::BTreeMap`, `DraftId`, `UserId`, `BoxId`, `Document` and `AcceptedDraft`.
  Re-export both from `model/mod.rs`'s `pub use closeout::{..}`.
- Fix the two stale doc lines:
  - `CloseOutChecklist`: "Not `#[non_exhaustive]`; follow-up drafts stay out of it (MOD-112 D8):
    the engine's close-out preview reads them through `DraftStore::run_drafts` (MOD-135 M3 D1)."
  - `CloseOutAccept`: "What a person accepted on the checklist (S8). The accepted follow-up drafts
    travel beside it, in [`CloseOutFollowUps`] (MOD-135 M3 D3)."
- `store/draft.rs`:
  - Add the trait method from D3, documented with D4's guard order. Its `# Errors`:
    - `NotFound` (`item_draft`);
    - `Constraint` with `draft_decided`, `follow_up_of_another_item` or `follow_up_has_no_kind`;
    - every error of `WriteStore::close_out_accepted`;
    - whatever `mint_item` refuses.

    "A refusal writes nothing: no close, no re-stamp, no item, no key number, no mark, no link."
  - Add the two text fns of D7.
  - Module doc:
    - "seven methods" becomes "eight";
    - D8's reader list adds "the close-out checklist (a person, MOD-135 M3)";
    - one sentence on the new write.
  - `run_drafts` doc: "Only the run's own sessions and a person's close-out checklist (MOD-135 M3
    D1) read it."
- `store/mod.rs`: re-export `follow_up_has_no_kind` and `follow_up_of_another_item`.
- `store/mem/draft.rs`:
  ```rust
  // impl DraftStore for MemStore
  async fn close_out_with_follow_ups(&self, item, accept, follow_ups, summary, commits) -> Result<CloseOutWritten> {
      let now = self.now();
      self.write(|state| state.close_out_with_follow_ups(item, accept, follow_ups, summary, commits, now))
  }
  // impl State
  fn close_out_with_follow_ups(&mut self, item: ItemId, accept: &CloseOutAccept,
      follow_ups: &CloseOutFollowUps, summary: NewDocument, commits: &[RunStepCommit],
      now: DateTime<Utc>) -> Result<CloseOutWritten>;
  ```
  It works in this order:
  1. For each `(draft, _)` in the map, in key order: `let at = self.pending_draft(draft)?;`
     (it answers the index), `let row = &self.drafts[at];`. Then
     `self.runs.get(&row.run_id).and_then(|r| r.item_id) != Some(item)` refuses with
     `follow_up_of_another_item(row.reference(), item)`, and `row.kind_id.is_none()` refuses with
     `follow_up_has_no_kind(row.reference())`. After the drafts (D4's fact-check amendment): an
     accepted `ItemId` repeated in the map's values or already in `self.items` refuses with
     `already_exists("item", id)`, and `require_author(follow_ups.decided_by, "item.created_by")?`
     (only when the map is non-empty), so the mint below cannot refuse.
  2. `let summary = self.close_out(item, accept, summary, commits, now)?;`. This is the private
     `State::close_out` in `mem.rs`; the child module reaches it.
  3. For each accepted draft, in key order:
     - build `NewItem { id, project_id: row.project_id, kind_id: row.kind_id (Some, checked),
       title, body, required_tags: vec![], touched_paths: vec![], priority: 0, step_graph_id:
       None, target_id: None, created_by: follow_ups.decided_by, box_id: follow_ups.box_id }`;
     - `self.mint(new, now)?`. The comment says why it cannot refuse after step 1 (D4).
     - mark the draft as `State::accept_draft` does;
     - `upsert_link(item.id, item /* the closing item */, LinkKind::Origin, None, now)`;
     - push the `AcceptedDraft`.

  Factor the shared "mark and link" lines out of `State::accept_draft` into a private helper
  (`fn mark_accepted(&mut self, at: usize, item: &Item, by: UserId, now) -> (Draft,
  Option<ItemLink>)` or similar), so both paths write the same.

**Conformance cases (TDD; add to `DRAFT_CASES`, which goes from 11 to 13, as boxed arms):**

Fixture: htui `ANA-1` (`ids::HTUI_ANA_1`) is the demo's finished, landed item with no live run. Its
done run is `ids::RUN_3`, and the step `ids::STEP_R3_RESEARCH_A` holds no lease. Propose with
`Proposer { run: ids::RUN_3, step: ids::STEP_R3_RESEARCH_A, fence: StepFence::Unleased }`. Never
create a run on `ANA-1`: it would stop being finished. The summary is a `NewDocument` of kind
`summary` for `ANA-1`, as the M1 case builds it. The resolution is `close_out_checklist(ANA-1)`'s
`proposed`.

1. `close_out_with_follow_ups_mints_the_accepted_with_the_close`. Propose `a` (htui `FEAT`) and
   `b`, then close with `accepted = {a: new_id}` and a re-confirmation of ENT-1 at its current
   version. Then:
   - `ANA-1` is `closed`, and the answer's `summary` is the new `summary` document.
   - `follow_ups` has one entry, whose `item.id == new_id` and whose item carries `a`'s project,
     kind, title and body, priority 0, `created_by == ids::USER`.
   - `draft(a)` is `accepted`, with `item_id == Some(new_id)` and `decided_by == Some(ids::USER)`.
   - The `origin` link `new_id → ANA-1` has `proposed_by_step_id == None`.
   - `draft(b)` is still pending, and `pending_drafts` over the Platform scope still lists `b`.
   - ENT-1 is no longer suspect.
2. `close_out_with_follow_ups_refusals_write_nothing`. Each call below is refused with the exact
   error, and after each one:
   - `ANA-1` is open;
   - `documents(ANA-1)` has no new `summary`;
   - ENT-1 is still suspect;
   - every listed draft keeps its status;
   - htui's next `FEAT` key number is unmoved: mint one probe item at the end and compare its key
     with the one before the refusals, or count `items`.

   The calls, each with a valid `ok` draft beside the bad one, and a re-confirmation of ENT-1:
   - an unknown `DraftId::new()` gives `NotFound { entity: "item_draft", .. }`;
   - a rejected draft gives `draft_decided(r, Rejected)`;
   - a draft of `ANA-2`'s run (`ana_2(..)`) gives `follow_up_of_another_item(r, ANA-1)`;
   - a draft whose kind was deleted gives `follow_up_has_no_kind(r)`. Create a fresh htui kind,
     propose with it, then delete the kind (`delete_item_kind`), so `kind_id` becomes `None`.
   - a stale re-confirmation (`version - 1`) with only `ok` accepted gives
     `reconfirm_saw_another_version(..)`, and `ok` stays pending;
   - **order pin:** a rejected draft *and* a stale re-confirmation give `draft_decided`, because
     follow-ups are decided first.

   Last, a close with an empty `accepted` map succeeds. `follow_ups` is empty, `ANA-1` is closed,
   and `ok` is still pending.

`tests/it/draft_store.rs`: the pin `DRAFT_CASES.len()` (line 16, in `draft_case_list_is_eleven`)
goes from 11 to 13, with the message "MOD-112 M5's eleven draft cases and MOD-135 M3's two". The
uniqueness message on line 20 says "eleven" too; update it, and rename the fn
`draft_case_list_is_thirteen`.

**Unit tests:** extend `draft_refusals_read_as_the_plan_words_them` with the two texts of D7.

**Check:**
```bash
cargo nextest run -p htui-core --all-features -E 'binary(it) and (test(/^draft_store::/) or test(/^mem_store::/))'
cargo test -p htui-core --all-features --lib -- draft
cargo clippy -p htui-core --all-features --all-targets -- -D warnings
cargo clippy -p htui-core -- -D warnings
cargo doc -p htui-core --all-features --no-deps
cargo fmt --check
```
Do not build `htui-store`, `htui` or the workspace: `PgStore` and `Writer` lack the method until
T2. `htui-orch` still compiles, because it implements no `DraftStore`.

### Task T2: PgStore and Writer

**Depends on:** T1. **Files owned:** `crates/htui-store/src/pg/write.rs`,
`crates/htui-store/src/pg/draft.rs`, `crates/htui-store/src/writer.rs`,
`crates/htui-store/tests/it/pg_drafts.rs`.

**Context.** T1 added `DraftStore::close_out_with_follow_ups` (D3) with D4's guard order. This task
implements it on Postgres in one transaction, reusing the close-out and the draft acceptance's
statements, and forwards it on `Writer`. It also moves one existing lock earlier in
`accept_draft` (D4's sibling-draft amendment). It needs no new SQL text: every statement is an
existing one, lifted byte for byte, so the `.sqlx` entries are reused.

**Read first:**
- D3 and D4 above.
- `pg/write.rs`:
  - `CLOSE_OUT_ATTEMPTS` (~1160);
  - `close_out_accepted` (~12750);
  - `close_out_accepted_once` (~15424): the whole body and its lock-order comments (R1a, R2a, L1);
  - `is_serialization_failure`, `mint_on` (~3397), `upsert_link` (~882);
  - `PgStore::mint_refusal`.
- `pg/draft.rs`: the whole file (`lock_pending`, `kind_project`, `draft`, `accept_draft`).
- `writer.rs`: `Writer::accept_draft` (~2495), which is the forwarding shape.
- `tests/it/pg_drafts.rs`: `draft_case_list_matches_mem_store` (~130), `pg_store_draft_conformance`
  (~118), `an_accept_racing_a_reject_has_one_winner` (~444), `next_key_number`.

**Changes:**
- `pg/write.rs`:
  - Lift `close_out_accepted_once`'s body between `begin` and `commit` into
    `pub(super) async fn close_out_on(tx: &mut PgConnection, item: ItemId, accept:
    &CloseOutAccept, summary: NewDocument, commits: &[RunStepCommit]) -> Result<std::result::Result<Document,
    sqlx::Error>>`. The body uses no `self` (every helper it calls, `advisory_xact_lock`,
    `key_share_item`, `close_out_link`, `step_exists`, `insert_document`, `upsert_link`, takes
    `&mut PgConnection`). Make it an associated fn in the same `impl PgStore` block as
    `close_out_accepted_once` (called `Self::close_out_on` / `PgStore::close_out_on`), so the
    body keeps its indentation: the multi-line `r#"…"#` queries carry their continuation-line
    whitespace in the literal, sqlx hashes the literal, and a re-indented block would need new
    `.sqlx` entries.
  - `close_out_accepted_once` becomes `begin`, then `close_out_on(&mut tx, ..)`; on `Ok(Ok(doc))`
    it commits and returns it. No statement text moves, and every comment stays with its statement.
  - Make `CLOSE_OUT_ATTEMPTS` `pub(super)`, and `key_share_item` (~832) `pub(super)` (D4's
    sibling-draft fix in `accept_draft`).
  - In the R2a comment's list of windows that are not retried, add D4's two: "with follow-ups
    (`pg/draft.rs`), a `delete_project` cascading over a draft this write holds, met at
    `lock_pending`; a `delete_item_kind` setting an accepted draft's kind `NULL` while the mint
    waits on that kind".
- `pg/draft.rs`:
  - `async fn draft_on(conn: &mut PgConnection, id: DraftId) -> Result<Option<Draft>>` holds
    `draft()`'s query, byte for byte; `draft()` calls it on a pooled connection.
  - `async fn mark_accepted(conn, draft: DraftId, item: ItemId, by: UserId) -> Result<Draft>`
    holds `accept_draft`'s `UPDATE item_draft … 'accepted' … RETURNING`, byte for byte;
    `accept_draft` calls it.
  - Byte for byte includes the raw literals' continuation-line indentation: `draft()` and
    `accept_draft` sit in `impl DraftStore for PgStore` (body at 8 spaces), so a module-level
    `draft_on`/`mark_accepted` keeps each `r#"…"#` exactly as it is (rustfmt leaves literals alone),
    or the two live in an inherent `impl PgStore` block at the same depth.
  - `accept_draft` (D4's fact-check amendment): right after `lock_pending`, when the proposing
    item is `Some(to)`, `key_share_item(&mut tx, to).await?` (the origin insert's foreign-key lock,
    taken before `mint_on` holds the key counter). No statement text changes; its refusals and
    order are unchanged.
  - `impl DraftStore for PgStore`:
    - `close_out_with_follow_ups` retries as `close_out_accepted` does (`CLOSE_OUT_ATTEMPTS`),
      over `close_out_with_follow_ups_once`.
    - `_once`:
      1. `begin`.
      2. For each `(draft, _)` in key order: `lock_pending(&mut tx, draft)` gives the run's item;
         `!= Some(item)` refuses with `follow_up_of_another_item`. Then `draft_on` gives the row
         (always `Some` under the lock); `kind_id: None` refuses with `follow_up_has_no_kind`.
      3. `match close_out_on(&mut tx, item, accept, summary, commits).await? { Ok(doc) => doc,
         Err(e) => return Ok(Err(e)) }`.
      4. For each accepted draft: build `NewItem` as D2/T1 do. `mint_on` answering `None` means
         `tx.rollback()`, then `Err(self.mint_refusal(&new).await)`. Then `mark_accepted(..,
         decided_by)`, then `upsert_link(&mut tx, new.id, item, LinkKind::Origin, None)`.
      5. `commit`. Answer `CloseOutWritten`.
    - Doc comment: D4's lock order, and why drafts come before the item (the `accept_draft` cycle).
  - Module doc: one sentence on the close-out write.
- `writer.rs`: forward `close_out_with_follow_ups` to `Memory`/`Online`, as `accept_draft` does.
  Use the `htui_core::store::DraftStore::…` path form.

**Tests first (TDD):**
1. The Pg conformance gets T1's two cases through `pg_store_draft_conformance`. Update
   `draft_case_list_matches_mem_store`'s pin and the module doc's "eleven" to 13.
2. Add `a_close_out_racing_an_accept_of_its_follow_up_has_one_winner`, the shape of
   `an_accept_racing_a_reject_has_one_winner`:
   - propose a draft from `RUN_3`'s step `STEP_R3_RESEARCH_A` on `ANA-1`;
   - `tokio::join!` `close_out_with_follow_ups(ANA-1, {d: id})` and `accept_draft(d, ..)`;
   - exactly one minted an item for `d`, and the other is refused with `draft_decided`. If the
     accept lost, the close-out won and `ANA-1` is closed. If the close-out lost, `ANA-1` is open
     and has no new summary.
   - Neither answer is a `40P01` backend error. Run 10 rounds, each on a fresh draft and a fresh
     database (`common::demo_db()` per round).
3. Add `a_close_out_racing_an_accept_of_a_sibling_draft_never_deadlocks` (D4's fact-check
   amendment): propose `d1` and `d2` (both htui `FEAT`) from `STEP_R3_RESEARCH_A` on `ANA-1`;
   `tokio::join!` `close_out_with_follow_ups(ANA-1, {d1: id})` and `accept_draft(d2, new_item(htui,
   FEAT, ..))`. Both succeed (the accept's `origin` link to a now-closed item is allowed, D2), two
   items are minted with distinct `FEAT` key numbers, and neither answer is a `40P01`. 10 rounds,
   a fresh database each. Without the `key_share_item` move this test is expected to deadlock in
   some rounds; write it first.
4. Re-run the existing Postgres close-out tests unchanged, since `close_out_on` is a pure lift,
   and the existing `pg_drafts` accept tests, since `accept_draft` gained one lock.

**Check** (`HTUI_TEST_DATABASE_URL` must be set; a run that prints `skipped` has not run):
```bash
cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_drafts::/) or test(/close_out/) or test(/^pg_conformance::/))'
SQLX_OFFLINE=true cargo check -p htui-store --all-features --all-targets   # no new .sqlx entry needed
git status --porcelain crates/htui-store/.sqlx   # must be empty
cargo clippy -p htui-store --all-features --all-targets -- -D warnings
cargo clippy -p htui-store -- -D warnings
cargo doc -p htui-store --all-features --no-deps
cargo fmt --check
```
If `SQLX_OFFLINE` fails on a statement, a lift was not byte-identical. Fix the text; do not run
`cargo sqlx prepare`.

### Task T3: The engine reads follow-ups into the preview and writes them with the close (foundation for T4)

**Depends on:** T1. **Files owned:** `crates/htui-orch/src/closeout.rs`,
`crates/htui-orch/src/command.rs`, `crates/htui-orch/src/engine.rs`,
`crates/htui-orch/src/conformance.rs`.

**Context.** D1, D5, D6. The preview carries the item's pending follow-up drafts, read through
`DraftStore::run_drafts` (a supertrait of `WorkerStore`; call it by path, per `worker.rs`'s E0034
rule). `Command::CloseOut` carries the accepted ones. With any accepted, the engine writes them
through `DraftStore::close_out_with_follow_ups`; with none, it calls `close_out_accepted` as today.

**Read first:**
- `closeout.rs`: `Preview` (~23) and `preview` (~62); the test literals at ~1037 and ~1137.
- `command.rs`: `Command::CloseOut` (its docs) and `CommandOutcome::ClosedOut` (~272).
- `engine.rs`:
  - the dispatch arm (~1396), `close_out` (~3209), `close_out_preview` (~4098) and
    `close_out_reads` (~4116);
  - tests `close_out_preview_carries_the_checklist` (~23720) and
    `close_out_reconfirms_the_accepted_citations` (~23774), with their harness;
  - every `Command::CloseOut {` literal in tests (~23401, ~23430, ~23452, ~23498, ~23520, ~23630,
    ~23708).
- `conformance.rs`: the five `Command::CloseOut {` literals (~2073, ~2141, ~7619, ~7680, ~7708).
- `htui-core/src/store/draft.rs` (T1's method and texts), `htui-worker/src/views.rs` `draft_text`.

**Types and changes:**
- `closeout.rs`:
  ```rust
  /// MOD-135 M3 D1: a pending follow-up draft of the item, as the checklist shows it.
  #[derive(Debug, Clone, PartialEq)]
  pub struct FollowUp {
      /// The draft row (its `Debug` prints lengths, never text).
      pub draft: Draft,
      /// The target project's slug.
      pub target_slug: String,
      /// The kind's prefix; `None` once the kind is deleted (not acceptable on the checklist).
      pub kind_prefix: Option<String>,
  }
  impl FollowUp {
      /// Whether the checklist may accept it: its kind still exists (D2).
      #[must_use] pub fn acceptable(&self) -> bool { self.draft.kind_id.is_some() && self.kind_prefix.is_some() }
  }
  ```
  - `Preview` gains `pub follow_ups: Vec<FollowUp>`, documented: "MOD-135 M3 D1: the item's
    pending follow-up drafts, by number, read through `DraftStore::run_drafts` (never the
    `ReadStore` checklist, MOD-112 D8)".
  - `preview()` keeps its signature and sets `follow_ups: Vec::new()`. The engine fills it.
  - The two full `Preview { .. }` literals in the tests gain `follow_ups: Vec::new()`.
- `command.rs`: `CloseOut` gains `follow_ups: Vec<DraftId>`, with the doc: "the pending follow-up
  drafts the person accepted on the checklist; each is minted as proposed, in the close-out's
  transaction (`DraftStore::close_out_with_follow_ups`, MOD-135 M3 D6); empty accepts none". Amend
  the variant doc to say so.
- `engine.rs`:
  - The dispatch arm passes `follow_ups`. The signature becomes `close_out(item, resolution, names,
    reconfirm, follow_ups: Vec<DraftId>)`.
  - After building `summary` and `accept`:
    - if `follow_ups.is_empty()`, call `close_out_accepted` as today;
    - else `htui_core::store::DraftStore::close_out_with_follow_ups(self.parts.store, item,
      &accept, &CloseOutFollowUps { accepted: follow_ups.into_iter().map(|d| (d, ItemId::new())).collect(),
      decided_by: self.parts.user, box_id: Some(self.parts.box_id) }, summary, &[])`, and take
      `written.summary`.

    `ClosedOut` is built from the document either way. Update the doc.
  - `close_out_preview`: after `checklist`, `let follow_ups = self.follow_ups(&reads).await?;`,
    then `Ok(closeout::Preview { follow_ups, ..closeout::preview(..) })`.
  - New private `async fn follow_ups(&self, reads: &CloseOutReads) -> Result<Vec<FollowUp>,
    EngineError>`:
    - for each `reads.summaries` run, call `run_drafts` and keep `Pending`;
    - sort by `number`;
    - per distinct `project_id`, read `project` (slug; fall back to the id's text if `None`) and
      `item_kinds` (prefix by `kind_id`).
  - Every test `Command::CloseOut {` literal gains `follow_ups: Vec::new()`.
- `conformance.rs`: its five literals gain `follow_ups: Vec::new()`. No case is added, so
  `fake_conformance`'s pins do not move.

**Tests first (TDD), in `engine.rs` tests (the harness of
`close_out_reconfirms_the_accepted_citations`, MemStore demo):**

Propose from `ids::STEP_R3_RESEARCH_A` (the done run `RUN_3` of `HTUI_ANA_1`) with
`StepFence::Unleased`, through `htui_core::store::DraftStore::propose_draft`.
1. `close_out_preview_lists_the_items_pending_follow_ups`:
   - propose `a` (htui `FEAT`) and `b`, then reject `b`;
   - propose `c` from a fresh run of `HTUI_ANA_2` (another item);
   - `close_out_preview(HTUI_ANA_1).follow_ups` is exactly `[a]`, with `target_slug == "htui"`,
     `kind_prefix == Some("FEAT")` and `acceptable()`.
   - An item with no drafts has `follow_ups` empty. The existing
     `close_out_preview_carries_the_checklist` still passes.
2. `close_out_mints_the_accepted_follow_ups`:
   - dispatch `CloseOut { resolution: <proposed>, names: None, reconfirm: vec![], follow_ups:
     vec![a.id] }`;
   - the answer is `ClosedOut`, and `ANA-1` is closed;
   - `draft(a)` is accepted, with `decided_by == Some(<engine user>)`;
   - the minted item's title equals `a`'s;
   - `links(minted, 1)` holds `origin → HTUI_ANA_1`.
3. `close_out_refuses_a_decided_follow_up_and_writes_nothing`:
   - reject `a`, then dispatch with `follow_ups: vec![a.id]`;
   - the answer is `EngineError::Store(StoreError::Constraint(draft_decided(a.reference(),
     Rejected)))`;
   - `ANA-1` is open, with no new `summary` document.

**Check:**
```bash
cargo nextest run -p htui-orch --all-features -E 'not binary(it) and (test(/close_out/) or test(/closeout::/))'
cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or test(/^landing::/))'
cargo check -p htui-worker --all-features --all-targets
cargo clippy -p htui-orch -p htui-worker --all-features --all-targets -- -D warnings
cargo clippy -p htui-orch -p htui-worker -- -D warnings
cargo doc -p htui-orch --all-features --no-deps
cargo fmt --check
```
`htui-worker` needs no source change: it matches `Command::CloseOut { item, .. }` / `{ .. }` and
boxes `Preview`. Do not build `htui`: it stays red until T4. If T2 is not in yet, `htui-worker`
(which depends on `htui-store`) fails on the missing `PgStore` method. In that case run its check
after T2 lands, and say so in the commit.

### Task T4: Follow-up rows on the checklist

**Depends on:** T2 and T3. **Files owned:**
- `crates/htui/src/ui/tabs/backlog/detail/runs.rs`.
- `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs`.
- `crates/htui/src/run_worker.rs`, in its test module only.
- `crates/htui/tests/it/backlog.rs` and `crates/htui/tests/it/runs_pg.rs`.
- The new `crates/htui/tests/it/snapshots/it__backlog__runs_closeout_follow_up.snap`.

**Context.** D2, D7, D8 and D9. The engine's `Preview` now carries `follow_ups: Vec<FollowUp>`
(`htui_orch::closeout::FollowUp`: the `Draft`, the target slug, `kind_prefix`, `acceptable()`).
`Command::CloseOut` takes `follow_ups: Vec<DraftId>`. The checklist lists each follow-up as a row
that starts on `leave`, and the typed key sends the accepted ones.

**Read first:**
- `runs/checklist.rs`: the whole file. Note `Checklist { preview, cursor, accepted }`, `on_act`,
  `reconfirm`, `accepted`, `lines` and `render`, and the tests' `checklist_of`, `preview_of`,
  `suspect` and `texts`.
- `runs.rs`:
  - `close_out_summary` (~1579) and its callers (~3130, ~3142, and the tests ~9335-9371);
  - the typed submit (~1489);
  - every test `Command::CloseOut {` literal (~5535, ~5721, ~5772, ~5807, ~5872, ~5906, ~5999,
    ~6242; the `{ reconfirm, .. }` match at ~6023 needs nothing).
- `run_worker.rs` tests: the literals at ~2665 and ~3219.
- `tests/it/backlog.rs:981` `the_close_out_reconfirms_a_suspect_citation` and `driving`.
- `tests/it/runs_pg.rs:1344` `a_close_out_reconfirms_on_postgres` and its literals (~1081, ~1181,
  ~1302, ~1383, ~1410).
- `htui-core/src/store/draft.rs` `follow_up_has_no_kind`; `htui-worker/src/views.rs` `draft_text`.

**Changes in `checklist.rs`:**
- `Checklist` gains `follow: Vec<bool>` (per `preview.follow_ups`, `true` = accept), all `false` in
  `new`.
- The cursor's last row is `accepted.len() + follow.len()` (`on_act`'s `ListDown` clamp, today
  `.min(self.accepted.len())`). On a follow-up row (`row > accepted.len()`), the choice acts flip
  it only when `follow_ups[i].acceptable()` (today's `Some(row)` arm indexes `accepted` only).
- `has_rows()` is true with any citation or follow-up. `lines()` guards the `SUSPECT_HEAD`
  section with `if self.has_rows()` today: that guard becomes `!self.accepted.is_empty()`, or a
  checklist with follow-ups and no citation draws an empty `suspect citations:` heading.
- `pub(super) fn follow_ups(&self) -> Vec<DraftId>` gives the accepted ones, in row order.
  `pub(super) fn accepted_follow_ups(&self) -> usize`.
- `lines()`: after the citations and before the open children, `FOLLOW_UPS_HEAD`, then per
  follow-up the row
  `format!("{}: {} · {} · {} · {title}", draft.reference(), ACCEPT|LEAVE, target_slug,
  kind_prefix.unwrap_or("?"))`, with the title one-lined as `draft_text` does. A row that is not
  `acceptable()` is followed by a dim non-row line `"  " + follow_up_has_no_kind(reference)`.
- Constants: `FOLLOW_UPS_HEAD = "follow-ups:"`, `ACCEPT = "accept"`.
- Update the module doc (the line order, and that a follow-up starts on `leave`).
- The test helper `preview_of` gains `follow_ups: Vec::new()`. Add a helper `follow_up(number,
  title, kind: Option<&str>) -> FollowUp`, with a fixed `Draft` literal.

**Changes in `runs.rs`:**
- `close_out_summary(preview, names, reconfirms, follow_ups: usize)` appends
  ` · creates <plural(n, "follow-up", "follow-ups")>` after the re-confirms suffix, only when
  n > 0. Update its doc.
  - Callers pass `checklist.accepted_follow_ups()`. `checklist.rs`'s own summary line passes 0.
  - The tests pass 0, which keeps their bytes.
- The typed submit sends `follow_ups: checklist.follow_ups()`.
- Every test literal gains `follow_ups: Vec::new()`.
- `run_worker.rs`'s two literals gain `follow_ups: Vec::new()`. `runs_pg.rs`'s five gain the same.

**Tests first (TDD):**
1. `checklist.rs` unit tests:
   - `follow_ups_start_on_leave_and_flip_to_accept`: two follow-ups and one citation. `j`×2
     reaches the first follow-up; `space` makes `follow_ups() == [its id]`; `j` and `space` adds
     the second; `k` and `space` drops the first.
   - `a_follow_up_without_its_kind_cannot_be_accepted`: the choice acts leave it `leave`, and the
     lines hold `follow_up_has_no_kind`'s text, which is not a row.
   - `the_lines_list_follow_ups_after_the_citations`: the heading and the row texts are exact
     (`draft:7: leave · htui · FEAT · Retry the landing`); a multi-line title is one-lined; the
     open-children flag stays last.
   - Existing tests unchanged; an item with no follow-up keeps its lines.
2. `runs.rs` unit tests:
   - `the_typed_key_sends_the_accepted_follow_ups`: `C`, a preview with one follow-up, `j`,
     `space`, `y`, the key, `Enter`. `Command::CloseOut.follow_ups` has its id, and the typed line
     ends `· creates 1 follow-up`.
   - `the_close_out_summary_counts_in_words` gains the follow-up suffix case (2 gives
     `creates 2 follow-ups`; 0 adds nothing).
3. `tests/it/backlog.rs`, built as `ana_1_checklist()` (~936) builds its harness:
   `let store = MemStore::demo();`, `driving(store.clone(), &FakeAdapter::new())` (it takes the
   adapter too), `sub_tab(&mut harness, 1)`, then press `C`. Propose the draft on `store` (a clone
   shares the state) **before** `C`, since the preview is read when `C` is pressed:
   `htui_core::store::DraftStore::propose_draft(&store, StepFence::Unleased, NewDraft { id:
   DraftId::new(), step: ids::STEP_R3_RESEARCH_A, project_id: ids::PROJECT_HTUI, kind_id:
   ids::KIND_HTUI_FEAT, title: "Retry the landing".to_owned(), body: String::new() })`. A helper
   `ana_1_checklist_with_draft() -> (Harness, MemStore, Draft)` beside `ana_1_checklist` serves
   both tests.
   - `the_close_out_creates_an_accepted_follow_up`: at the checklist press `j`, `j` (past ENT-1),
     `space`, `y`, type `ANA-1`, `Enter`. Then:
     - the item is closed;
     - the draft is accepted;
     - a new htui `FEAT` item titled "Retry the landing" has an `origin` link to `ANA-1`.

     Snapshot the checklist frame before `y` as `runs_closeout_follow_up` (new; accept after
     review). It shows the `follow-ups:` heading and the row.
   - `a_left_follow_up_stays_pending`: the same without the second `j` and `space`. The item is
     closed, the draft is pending, and `pending_drafts` still lists it.
   - `the_close_out_and_m2_snapshots_do_not_move`: no test; covered by the insta run below.
4. `tests/it/runs_pg.rs`, `a_close_out_creates_follow_ups_on_postgres`, mirroring
   `a_close_out_reconfirms_on_postgres`:
   - on htui `ANA-1` (Pg demo: open over the done `RUN_3`; `pg/demo.rs` inserts runs without a
     `lease_owner`, so `StepFence::Unleased` holds), propose `ok` and `bad` from
     `STEP_R3_RESEARCH_A` through `stack.db.store`, and reject `bad`;
   - first `stack.command(Command::CloseOut { item: ANA-1, resolution: Done, names: None,
     reconfirm: vec![], follow_ups: vec![ok.id, bad.id] })` is refused
     (`close_out: constraint violated: draft:<n> is already rejected` on `take_status`); `ANA-1`
     stays open, `stack.summaries(ANA-1)` does not grow, and `ok` is still pending;
   - then the same with `follow_ups: vec![ok.id]` closes `ANA-1` (`take_status()` is `None`) and
     mints the follow-up, with its `origin` link to `ANA-1`;
   - `HTUI_TEST_DATABASE_URL` must be set; a run that prints `skipped` has not run.
5. Snapshots (D9):
   - Run `cargo insta test -p htui --all-features --test-runner nextest`.
   - Accept only `it__backlog__runs_closeout_follow_up`.
   - Any other `.snap.new` stops the task and is reported.

**Check:**
```bash
cargo nextest run -p htui --all-features -E 'not binary(it) and (test(/detail::runs::/) or test(/run_worker::/))'
cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^backlog::/) or test(/^backlog_runs::/) or test(/^runs_pg::/) or test(/^waiting::/))'
cargo insta test -p htui --all-features --test-runner nextest   # only the new snapshot may appear
cargo clippy -p htui --all-features --all-targets -- -D warnings
cargo clippy -p htui -- -D warnings
cargo doc -p htui --all-features --no-deps
cargo fmt --check
```

## File-set intersections

| Pair | Shared files | Verdict |
|---|---|---|
| T1 / T2 | none (T1: htui-core; T2: htui-store) | Sequential: T2 implements T1's trait method |
| T1 / T3 | none (T3: htui-orch) | Sequential: T3 calls T1's method and types |
| T2 / T3 | none; different crates, and `htui-orch` does not depend on `htui-store` | **Independent**: may run in parallel after T1 (separate worktrees) |
| T2, T3 / T4 | none (T4: htui only) | Sequential: T4 needs T3's `Preview`/`Command` and T2's Pg impl for `runs_pg` |

Hidden coupling:
- `DRAFT_CASES` is pinned in two places: `htui-core/tests/it/draft_store.rs` (T1) and
  `htui-store/tests/it/pg_drafts.rs` (T2). Both go from 11 to 13.
- `.sqlx`: T2's lifts must stay byte-identical, raw-literal indentation included;
  `git status crates/htui-store/.sqlx` stays empty.
- T2 changes `accept_draft`'s lock order (one early `key_share_item`), which the waiting list's
  accept (htui `item_writes.rs`/`store_worker.rs`, untouched) goes through; `pg_drafts`' existing
  accept tests re-run in T2's check.
- The demo fixture, the store `CASES` list, the orch conformance pins and the migrations are not
  touched.
- No snapshot moves but T4's new one.

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `DraftStore` is a `WorkerStore` supertrait implemented by MemStore, PgStore and Writer only | true | `worker.rs:183` `trait WorkerStore: RecorderStore + RelayStore + DraftStore`; impls `mem/draft.rs:20`, `pg/draft.rs:75`, `writer.rs:2450`, no other `DraftStore for` in the tree |
| C2 | `pg/draft.rs` is the only Rust naming `item_draft` in htui-store's sources (no test greps it) | true | `git grep -l item_draft -- crates/htui-store/src` = `pg/draft.rs` only; tests name it in SQL (`pg_drafts.rs`, `migrations.rs`), none asserts the invariant |
| C3 | `pending_drafts` has no item-status filter, so a left draft stays a waiting row after close | true | `pg/draft.rs` `pending_drafts`: `WHERE d.status = 'pending' AND i.project_id = ANY($1)`; `mem/draft.rs` `State::pending_drafts` filters status and scope only |
| C4 | `upsert_link` has no closed-item guard and `item_link` has no trigger | amended | No guard: `pg/write.rs:882-915`, Mem `mem.rs:10229` infallible. But `item_link` has `trg_item_link_updated_at` (`0001_init.sql:573-579` loop, `BEFORE UPDATE`, `set_updated_at()`), no guard trigger. D2 text corrected |
| C5 | `accept_draft` (Pg) locks the draft first, then mints, marks and inserts the `origin` link (`FOR KEY SHARE` on the proposing item) | true | `pg/draft.rs:299-355`: `lock_pending`, `kind_project`, `mint_on`, UPDATE, `upsert_link`. That order closes a cycle with a close-out accepting a *sibling* draft (counter row vs item lock): D4/T2 amended to take `key_share_item` before `mint_on` |
| C6 | `close_out_accepted_once` locks: advisory (named duplicate), requirements `FOR SHARE`, item `FOR UPDATE`; returns `Ok(Err)` only for a serialization failure at the item lock; `CLOSE_OUT_ATTEMPTS = 3` | true | `pg/write.rs:15424-15718` (advisory only for `Duplicate` with a name; `Err(err) if is_serialization_failure(&err) => return Ok(Err(err))` at the item `FOR UPDATE` only); `:1160 const CLOSE_OUT_ATTEMPTS: u32 = 3`; retry `:12750-12767`. Body uses no `self` after `begin` |
| C7 | `MemStore::write` has no rollback; `State::close_out` decides every refusal before its first write | true | `mem.rs:1851-1858`; `mem.rs:9975-10076` (first write `write_document` refuses before its push). D4's corollary "the mint cannot refuse" was false (caller-chosen item id, nil `decided_by`): D4/T1 amended with Mem pre-checks |
| C8 | `mem/draft.rs` is a child of `mem.rs` and reaches `State`'s private `close_out`, `mint`, `upsert_link` | true | `mem.rs:207 mod draft;`; `mem/draft.rs` already calls private `self.mint`, `self.upsert_link`, `self.step_scope`; `State::close_out` is a private `fn` at `mem.rs:9975` |
| C9 | The demo loads no draft | true | `mem.rs:527-529` "No fixture loads one"; `fixtures.rs` names no `Draft`; `pg/demo.rs` inserts no `item_draft` |
| C10 | htui `ANA-1`'s done run is `RUN_3`, with step `STEP_R3_RESEARCH_A`, no lease owner on Mem and Pg demo stores; `propose_draft(StepFence::Unleased, ..)` from it passes | true | `fixtures.rs:1708-1730` (`RUN_3`, `HTUI_ANA_1`, `Done`), ids `:325-327`, step `:1835`; Mem `lease_owners` starts empty (`mem.rs:671`), `pg/demo.rs:487` inserts runs without `lease_owner`; `step_scope` checks only step, fence, run (no status) |
| C11 | `DraftId` is `Ord` (BTreeMap key) and Rust's `Uuid` order equals Postgres's `uuid` order | true | `ids.rs:19-22` derives `PartialOrd, Ord`; `DraftId` at `ids.rs:147`; both orders are bytewise over the 16 bytes |
| C12 | `EngineParts` has `user: UserId` and `box_id: BoxId`; `Engine::close_out` authors the summary with `self.parts.user` | true | `engine.rs:565 box_id: BoxId`, `:571 user: UserId`; `close_out` `:3209-3294` passes `self.parts.user` to `closeout::summary` |
| C13 | `WorkerStore` has `project(id) -> Option<Project>` and `item_kinds(project) -> Vec<ItemKind>` | true | `worker.rs:218`, `worker.rs:306` |
| C14 | `htui-orch` does not depend on `htui-store`; `htui-worker` does | true | `htui-orch/Cargo.toml:18-22` (deps `htui-core`, `htui-agent`; dev-deps `:56-57` the same); `htui-worker/Cargo.toml:22`; `htui-core` has no `htui-*` dev-dep, so T1's checks never build `htui-store` |
| C15 | `Command::CloseOut` literal sites: engine dispatch + 7 tests, orch conformance 5, `run_worker.rs` 2 (tests), `runs.rs` 1 + 8 tests, `runs_pg.rs` 5; `htui-worker` matches with `..` only | true | `git grep -nE 'Command::CloseOut\b'`: engine 8 (`:1396` + 7), conformance 5, `run_worker.rs` 2 (both in `mod tests`, from `:160`), `runs.rs` 10 (`:1489`, 8 literals, the `:6023` match), `runs_pg.rs` 5; htui-worker `runtime.rs:3250,3276`, `views.rs:86` all `..`; `app/action.rs:188` is `RevealTarget::CloseOut`, unrelated |
| C16 | `Preview` full literals: `closeout.rs` tests ~1037, ~1137, `checklist.rs` `preview_of`; `runs.rs` test literals use `..preview()` | true | `closeout.rs:76` (in `preview()`), `:1037`, `:1137`; `checklist.rs:432`; every `runs.rs` `Preview {` uses `..preview()`/`..blocked.clone()`/`..open.clone()`/`..other.clone()`, and `preview_at`/`cited` go through `preview_of` |
| C17 | `CommandOutcome::ClosedOut` is matched with `..` or by `{ item, version, .. }` everywhere, so it needs no change | amended | Conclusion holds (the variant is unchanged), wording not: `conformance.rs:7627` destructures `{ item, summary, version }` in full and `runs.rs:6258` builds one; neither moves since the variant keeps its fields |
| C18 | `R-TUI-9` already names follow-up items as drafts on the checklist; `R-MCP-2` names `item_create` drafts | true | `REQUIREMENTS.md:797-804` ("follow-up items as drafts", "nothing on it is written until the person accepts it"); `:687`, `:694-695` (`item_create` "proposes an item as a draft a person accepts") |
| C19 | `DRAFT_CASES` is pinned at 11 in `htui-core/tests/it/draft_store.rs:16` and `pg_drafts.rs` `draft_case_list_matches_mem_store` | true | `draft_store.rs:15-20` (fn `draft_case_list_is_eleven`, message on `:20` also "eleven"; T1 amended to update both); `pg_drafts.rs:130-135`, module doc `:2` "eleven" |
| C20 | `draft_text` one-lines a title with `split_whitespace().join(" ")` | true | `htui-worker/src/views.rs:1250-1258` |
| C21 | (task text) `driving(MemStore::demo())` builds T4's e2e harness | amended | `backlog.rs:759` is `driving(store, &FakeAdapter)`; the checklist helper is `ana_1_checklist` (`:936`), and a draft must exist before `C`. T4 test 3 rewritten |
| C22 | (task text) `checklist.rs` changes are limited to `follow`, the cursor and the new lines | amended | `lines()` draws `SUSPECT_HEAD` under `if self.has_rows()`; with `has_rows()` widened, a follow-up-only checklist would show an empty heading. T4 amended: that guard becomes `!self.accepted.is_empty()`; `on_act`'s clamp and `Some(row)` arm named |
| C23 | (D3) `close_out_accepted` implementors include `Backend` and `vector_sync::Unlisted` | amended | `impl WriteStore for` is MemStore `mem.rs:13774`, PgStore `pg/write.rs:3492`, Writer `writer.rs:419`, `UsageSpy` `htui-agent/src/conformance.rs:804`, `SpyStore` `tests/it/recorder.rs:493`; `Backend` (`backend.rs:6`) and `Unlisted` (`vector_sync.rs:2110`) are `ReadStore` only. D3 corrected; the decision stands |
| C24 | (T2 text) a lift is byte-identical if its statements are unchanged | amended | sqlx's offline hash covers the literal, and the multi-line `r#"…"#` queries carry continuation-line indentation; moving `_once`'s body (8-space depth) or `draft()`/`accept_draft`'s query to a module-level fn re-indents them if done as a block. T2 amended: `close_out_on` stays an associated fn of `impl PgStore`; literal whitespace kept as is |
| C25 | (T2 check) the filter runs the Pg close-out cases | true | `test(/close_out/)` selects `pg_criteria.rs` close-out races (`:12882`-`:13830`); the store conformance's close-out cases run only inside `pg_store_conformance_shard_0..3`, which `test(/^pg_conformance::/)` selects (slow: four shards) |

## Validation

Per-task checks are above. After T4, the caller runs `bash scripts/gate.sh`. It includes the
featureless clippy, `doc`, the Postgres suites, the sqlx offline check and `abort-grep`.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A close-out with follow-ups deadlocks against `accept_draft` of the same draft | M | D4 locks drafts before the item; T2's race test pins one winner and no `40P01` |
| ... or against `accept_draft` of a sibling draft of the same item and prefix (key counter vs item lock) | M | D4 amendment: `accept_draft` takes `key_share_item` on the proposing item before `mint_on`; T2 test 3 pins both succeed, no `40P01` |
| A lift in `pg/write.rs`/`pg/draft.rs` changes query text and needs `sqlx prepare` (no migrated scratch DB in a sandbox) | M | Byte-identical lifts; `SQLX_OFFLINE=true cargo check` and an empty `.sqlx` diff in T2's check |
| MemStore writes part of a close-out before a follow-up refuses | L | Every follow-up guard before `State::close_out`; the mint cannot refuse after them (D4); conformance case 2 checks nothing moved |
| Mem/Pg refusal order differs | L | One order (D4), both in draft-id order; case 2's order pin |
| A long title pushes the choice off a 43-column row | L | Reference and choice lead the row; the ellipsis cuts the title (D8) |
| `htui-worker` check in T3 fails before T2 lands | M | T3's note: run it after T2, or run T2 first |

## Acceptance

- [ ] T1-T4 complete; every per-task check is green; the gate is green after T4.
- [ ] The checklist lists every pending draft proposed by any run of the item, by number, each
  starting on `leave`; a draft without a kind cannot be accepted and says why.
- [ ] One typed-key confirmation closes the item, writes the accepted re-confirmations and mints the
  accepted follow-ups with their `origin` links, in one transaction (Mem and Pg).
- [ ] Any refusal (unknown, decided, another item's, kindless draft, or any close-out refusal) writes
  nothing: no close, no re-stamp, no item, no key number, no mark.
- [ ] A left draft stays pending on the waiting list.
- [ ] No `ReadStore` read, cache table, migration or `.sqlx` entry is added; `WriteStore` and
  `CloseOutAccept` are unchanged.
- [ ] Only the new `runs_closeout_follow_up` snapshot appears.
