# Plan: MOD-112 M5 — Item drafts

**Source PRD**: `.claude/prds/mod-112-agent-context-over-mcp.prd.md`
**Selected Milestone**: 5 — Item drafts
**Complexity**: High (migration `0046`; a new narrow store trait on three implementors; about nine new SQL
statements, so `.sqlx` entries; five crates: htui-core, htui-store, htui-mcp, htui-worker, htui)
**Status**: in-progress
**Run**: `/handoff-run MOD-112` in an hr sandbox (`hr/MOD-112`); CONFIRM waived by `/handoff-run`. **Start only
after the M2 R1 fix round and M3 have landed on this checkout**: T1, T2, T4 and T7 edit files M3 owns (see
"Overlap with M3"). Lane shape: **T1 → T2 → {T3, T4} → T5 → T6**, T7 anywhere after M3's T5. T1 and T2 are the
foundations (T2 adds the trait bound every later task compiles against); T3 and T4 own disjoint files and may run
side by side only in separate worktrees (both rebuild htui-core); T5 and T6 share `store_worker.rs` with T4 and run
after it. Verifier on T1 and T2 (foundations).

## Summary

An agent that finds follow-up work proposes an item with `item_create`; htui stores it as a **draft** in a new
online-only table, answers its stable reference `draft:<n>`, and lets no reader but the proposing run see it until a
person decides. The person sees each pending draft as a `draft` row of the waiting-on-you list (`Ctrl+W`), with the
item and step that proposed it; Enter opens the Backlog's new-item form prefilled in the draft's target project;
saving (`ctrl-s`) mints the item, marks the draft accepted and links the new item `origin` → the proposing item, in
one transaction; a configurable reject key (`ctrl-r`) rejects it. The store is a narrow `DraftStore` trait beside
`WriteStore` (the `IndexerLeaseStore` precedent), shaped so MOD-135's close-out follow-ups reuse it.

## Decisions taken in this plan

- **D1 One table, `item_draft`, online only (`0046_item_drafts.sql`).** Not mirrored, like `indexer_lease` and
  `run_collect` (`0038` header lines 20-23, `0043` lines 15-23): a draft is online coordination state, the waiting
  list's other online-only input (`step_permission`) is not mirrored either, and `R-ID-6` forbids a cache refresh
  reading unaccepted model text. `MIRRORED_TABLES` (25) and the cache migrations are unchanged; the cache rebuilds
  once because `cache_meta.schema_version` follows `PgStore::schema_version()` (now 46). Columns:
  ```sql
  CREATE TABLE item_draft (
      id          UUID PRIMARY KEY,                       -- DraftId, UUIDv7 minted by the caller
      number      BIGINT GENERATED ALWAYS AS IDENTITY UNIQUE, -- the `draft:<n>` reference (D2)
      project_id  UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,   -- the target project
      kind_id     UUID REFERENCES item_kind(id) ON DELETE SET NULL,         -- the proposed kind
      title       TEXT NOT NULL,
      body        TEXT NOT NULL DEFAULT '',
      run_id      UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE,       -- the proposing run
      step_id     UUID REFERENCES run_step(id) ON DELETE CASCADE,           -- NULL: MOD-135 (D3)
      status      TEXT NOT NULL DEFAULT 'pending',
      item_id     UUID REFERENCES item(id) ON DELETE SET NULL,              -- the accepted item
      decided_by  UUID REFERENCES app_user(id),
      decided_at  TIMESTAMPTZ,
      reason      TEXT,                                                     -- a rejection's
      created_at  TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
      CONSTRAINT chk_item_draft_status  CHECK (status IN ('pending', 'accepted', 'rejected')),
      CONSTRAINT chk_item_draft_decided CHECK ((status = 'pending') = (decided_at IS NULL)
                                           AND (status = 'pending') = (decided_by IS NULL)),
      CONSTRAINT chk_item_draft_item    CHECK (item_id IS NULL OR status = 'accepted'),
      CONSTRAINT chk_item_draft_reason  CHECK (reason IS NULL OR status = 'rejected'),
      CONSTRAINT chk_item_draft_title   CHECK (btrim(title) <> '' AND octet_length(title) <= 256),
      CONSTRAINT chk_item_draft_body    CHECK (octet_length(body) <= 16384)
  );
  CREATE UNIQUE INDEX uq_item_draft_item ON item_draft (item_id) WHERE item_id IS NOT NULL;
  CREATE INDEX idx_item_draft_run ON item_draft (run_id, number);
  CREATE INDEX idx_item_draft_pending ON item_draft (run_id) WHERE status = 'pending';
  ```
  `COMMENT ON TABLE` ends "Not mirrored." and every column has a `COMMENT ON COLUMN` starting `'MOD-112 M5 D1: …'`,
  as `0038` does. No scrub-state column: everything persisted is scrubbed before the write and a surviving
  credential refuses it (D5), so a stored draft is always clean. `item_id` is `SET NULL` (an accepted draft outlives
  its item as history), which is why `chk_item_draft_item` is one-directional. No proposed links, priority, tags or
  paths: priority and `blocked_by` feed the scheduler, so a person sets them in the form (`R-ID-6`); the one link
  is written by the acceptance itself (D6).
- **D2 Draft ids: a UUID row id and a `draft:<n>` reference.** `DraftId` joins `model/ids.rs`'s `id_newtype!`
  list (the ids rule). People and documents use `number`, an identity column: short, unique in the database, never
  reused, stable for the row's life. `pub struct DraftRef { pub number: i64, pub id: DraftId }` (`Copy`, `Ord` by
  number first, `Display` → `draft:<number>`; `pub fn parse(text: &str) -> Option<i64>` reads `draft:<digits>`)
  is what every surface prints. MemStore numbers from 1 in insertion order; a fresh Pg demo database also starts
  at 1. **Resolution on display (ANA-36 §7.2)** — M5 delivers: `item_create`'s answer, the run's `drafts` in
  `item_read` (each `draft:<n>` with its status and, once accepted, the item's key, D10), an accepted item's
  `from_draft` marker, the waiting row's text and `htui waiting --json`'s `draft` field (D11), and the accept form's
  title (D12). **Deferred**: rewriting nothing, annotating a `draft:<n>` token inside an item body, note or document
  in the TUI with its state or minted key (a detail-pane render change plus a by-number read); proposed as a
  follow-up item at bookkeeping. Bodies are never rewritten.
- **D3 The proposer, and MOD-135's reuse.** A draft belongs to a **run** (`run_id NOT NULL`) and, from M5's tool,
  to a step of it. `step_id` is nullable so MOD-135's close-out can store follow-up drafts the core writes for a
  run without a step; MOD-136's coordinator turns are runs too. The proposing **item** is not a column: it is
  `run.item_id`, and M5's write refuses a run with none (D5), so every M5 draft has one. No proposer-kind column:
  MOD-135 adds what it needs (e.g. whether a draft is listed on the waiting list or only in its checklist) with its
  own migration. Bookkeeping when M5 lands: a HANDOFF note on MOD-135 ("reuse `item_draft`/`DraftStore`; follow-up
  drafts with `step_id` NULL; decide whether they also list as `draft` waiting rows").
- **D4 `DraftStore`, one narrow trait beside `WriteStore` (`htui-core/src/store/draft.rs`).** As
  `IndexerLeaseStore` (`store/indexer_lease.rs:1-8`), so the five `WriteStore` implementors (MemStore, PgStore,
  Writer and htui-agent's two spies) do not each grow seven methods. Every method `fn … -> impl Future<Output =
  Result<T>> + Send`; implementors write `async fn`. Implementors: `MemStore` (T1), `PgStore` and `Writer` (T2).
  T2 makes it a supertrait: `pub trait WorkerStore: RecorderStore + RelayStore + DraftStore`, so the MCP tools'
  `S: WorkerStore` and the TUI's `Writer` reach it with no new bound. No `ReadStore` method: the offline mirror and
  every `ReadStore` wrapper (`vector_sync.rs`, htui-agent's spies) never see drafts.
  ```rust
  pub trait DraftStore: Send + Sync {
      /// D5. The run is the step's; `Fenced`, `NotFound { entity: "run_step" }`, `Constraint`.
      fn propose_draft(&self, fence: StepFence, new: NewDraft) -> impl Future<Output = Result<Draft>> + Send;
      /// D8: the run's drafts of every status, by number. Only the run's own session reads it.
      fn run_drafts(&self, run: RunId) -> impl Future<Output = Result<Vec<Draft>>> + Send;
      /// D12: one draft, for the accept form.
      fn draft(&self, id: DraftId) -> impl Future<Output = Result<Option<Draft>>> + Send;
      /// D10: the accepted draft that minted `item`.
      fn draft_of_item(&self, item: ItemId) -> impl Future<Output = Result<Option<Draft>>> + Send;
      /// D11: every pending draft whose proposing item's project is in `scope`, with its slot.
      fn pending_drafts(&self, scope: &Scope) -> impl Future<Output = Result<Vec<WaitingDraft>>> + Send;
      /// D6. One transaction: mint, mark accepted, link `origin`.
      fn accept_draft(&self, accept: AcceptDraft) -> impl Future<Output = Result<AcceptedDraft>> + Send;
      /// D7.
      fn reject_draft(&self, id: DraftId, by: UserId, reason: Option<String>)
          -> impl Future<Output = Result<Draft>> + Send;
  }
  ```
  Model (`htui-core/src/model/draft.rs`, all `pub`, `Debug, Clone, PartialEq, Serialize, Deserialize`):
  `str_enum!(DraftStatus { Pending => "pending", Accepted => "accepted", Rejected => "rejected" })`;
  `Draft { id, number: i64, project_id, kind_id: Option<ItemKindId>, title, body, run_id, step_id:
  Option<StepId>, status, item_id: Option<ItemId>, decided_by: Option<UserId>, decided_at: Option<DateTime<Utc>>,
  reason: Option<String>, created_at }` with `fn reference(&self) -> DraftRef`; `NewDraft { id: DraftId,
  project_id, kind_id: ItemKindId, title, body, step: StepId }` (no timestamp: the store's clock stamps
  `created_at`, so a waiting row's `since` is the store's, MOD-92 D5); `AcceptDraft { draft: DraftId, item: NewItem
  }` (the person's edited item; `item.created_by` is the decider); `AcceptedDraft { item: Item, draft: Draft,
  origin: Option<ItemLink> }`; `WaitingDraft` (D11). Constants `DRAFT_TITLE_MAX = 256`, `DRAFT_BODY_MAX = 16 *
  1024`, `DRAFTS_PER_RUN = 20`. Refusal texts as `pub fn`s in `store/draft.rs`, shared by both stores:
  `draft_needs_an_item_run() -> String` ("a draft is proposed by a step of an item's run"),
  `draft_cap_reached() -> String` ("this run has proposed 20 drafts, the most a run may"),
  `draft_decided(r: DraftRef, status: DraftStatus) -> String` ("draft:7 is already accepted"/"…rejected"),
  `draft_title_refusal`/`draft_body_refusal` (blank, NUL, over the cap). Missing draft:
  `NotFound { entity: "item_draft", id }`.
- **D5 The fenced write and its limits.** `propose_draft` checks, in order: the step and fence (Pg `step_scope`,
  `pg/write.rs:1003-1029`; Mem `State::step_scope`) → `Fenced`/`NotFound`; the run has an item, else
  `Constraint(draft_needs_an_item_run())` (a fresh chat's run is refused; no M5 tool offers it one, D9); the kind
  belongs to `new.project_id`, else `Constraint(item_kind_not_in_project(..))` (the existing text,
  `store/mod.rs` re-export); title through `item_spec::parse_title` (trimmed, non-empty, no NUL) and at most 256
  bytes, body no NUL and at most 16 KiB; then fewer than 20 drafts of the run **of any status**, else
  `Constraint(draft_cap_reached())`. The tool scrubs title and body first, fail closed (`tools::scrubbed`), and
  refuses over-cap text with note.rs's wording before the store sees it (D9); the store's checks and the CHECKs are
  the backstop. The target project is resolved and reach-checked by the tool from the token (D9); the store does not
  re-derive the reach (a mis-targeted draft is harmless: a person decides it, and the form shows the project).
- **D6 Accept: mint, mark and link in one transaction.** Any person in the TUI may accept (`decided_by` =
  `Backend::this_user`). Pg: `BEGIN`; read the draft joined to its run `FOR UPDATE OF d`; not pending →
  `Constraint(draft_decided(..))`, nothing written; mint `accept.item` with **the same SQL as `mint_item`** (T2
  extracts `mint_item`'s statement into `pub(super) async fn mint_on(conn: &mut PgConnection, new: &NewItem) ->
  Result<Option<Item>>` and its zero-row diagnosis into `async fn mint_refusal(&self, new: &NewItem) ->
  StoreError`; the query text is byte-identical, so its `.sqlx` entry is reused); `UPDATE item_draft SET status =
  'accepted', item_id, decided_by, decided_at = clock_timestamp()`; then, when the run has an item,
  `upsert_link(&mut tx, new_item, origin_item, LinkKind::Origin, None)` (`pg/write.rs:871`; `None` = a person's
  link, so the proposing run cannot withdraw it; `origin` walks upstream, so the new item's prompt names its
  origin's summary, `link.rs` `walks_upstream`); `COMMIT`. A refused mint rolls back, so the key counter does not
  move. Mem: one `self.write` closure doing the same checks, `State::mint`, the mark and `State::upsert_link`
  (`mem.rs:9961`). The person's edits win over the draft's text: `accept.item` carries the form's project, kind,
  title, body, priority, tags, paths and graph; the draft keeps what the agent proposed.
- **D7 Reject.** `reject_draft(id, by, reason)`: pending → `rejected`, `decided_by`, `decided_at`, `reason`
  (trimmed; `None` when blank); a decided draft → `Constraint(draft_decided(..))`. The TUI rejects with no reason
  (one key, D12); the parameter is for MOD-135's checklist and a later CLI. A rejected draft leaves the waiting
  list and stays in its run's `drafts` listing with `reason`, so the agent of a later step of that run sees it.
- **D8 Who reads a draft (`R-ID-6`, `R-MCP-1`).** Exactly: `run_drafts` (the proposing run's own sessions, through
  `item_read`, D10), `draft_of_item` (an accepted draft's provenance on its item, any reader in reach), `draft` and
  `pending_drafts` (a person: the TUI form, the waiting list, `htui waiting`). Nothing else names `item_draft`: no
  `ReadStore` read, no cache, no index (M3's change read reads items, documents, requirements, notes and session
  events only), no prompt section (`upstream_summaries` reads items and links), no `ready_items`, no queue row, no
  status move, no link. A pending draft is not an item, so `items`, `item_text_matches`, `item_by_key`,
  `waiting_candidates` and `links` cannot return it; a conformance case pins that (T1), and T2's validate greps
  that only `pg/draft.rs` and the migration name the table.
- **D9 `item_create`, the 20th tool.** Appended after `transcript_read` (no existing tool moves). Advertised
  `|scope, _| scope.item_id.is_some()`, as `note_add` is: an item step or a promoted chat; a fresh chat is not
  offered it (a person is there to create items, and a waiting row needs a proposing item, D11). Not in
  `ASKING_TOOLS` (`htui-orch/src/tools.rs:159`): drafts are pre-approved (ANA-36 §7.4 rule 11), with no code change.
  Args (`deny_unknown_fields`): `title` (required), `body?` (default empty), `kind` (required: a kind's prefix or
  name in the target project, case-insensitive), `project?` (a slug of the session's reach, exact match against
  `reach.projects`, scope rows `@ws`; default the run's own project). Description: "Proposes a new item as a draft
  a person accepts or rejects; answers the draft's `draft:<n>` reference, which documents and notes may cite."
  Flow: `read_reach(scope.project_id, scope.workspace_id)`; resolve `project` (else `out of scope: project <slug>
  is not in this workspace`, M2 D8's text); `item_kinds(project)` and match `kind` (else `invalid arguments:
  <slug> has no kind <kind>; its kinds: FEAT (feature), FIX (fix)`); scrub title and body (`scrubbed`, fail
  closed); title over 256 bytes → `refused: title is <n> bytes, the limit is 256`, body over 16 KiB → `refused:
  body is <n> bytes, the limit is 16384`; `DraftStore::propose_draft(&session.store, scope.fence, NewDraft { id:
  DraftId::new(), project_id, kind_id, title, body, step: scope.step_id })`; store errors through `store_error`.
  Answer `{"draft": "draft:7", "draft_id": "<uuid>", "project": "<canonical slug>", "kind": "FEAT", "title",
  "status": "pending"}`. Boxed `dispatch` arm (ANA-36 rule 15).
- **D10 `item_read` shows the run's drafts and marks accepted ones.** `reads.rs` gains `pub async fn
  item_read_for<S: WorkerStore>(store, reach, item, cursor, own_run: Option<RunId>) -> Result<ItemRead,
  ReadRefusal>`; `item_read` becomes `item_read_for(.., None)` (its 16 test callers and M1's behaviour unchanged).
  The tool passes `Some(scope.run_id)` only when the item read is `scope.item_id`. `ItemView` gains two fields,
  appended: `drafts: Vec<DraftView>` (`skip_serializing_if = "Vec::is_empty"`): when `own_run` is `Some`,
  `run_drafts(run)` in number order, each `{"draft": "draft:7", "project": "<canonical slug>", "kind"?: "FEAT",
  "title", "status", "item"?: "<canonical key>" (accepted; a stub key `slug:KEY` outside the reach), "reason"?
  (rejected), "author": {"by": "agent", "step", "phase"}}` (M1's `author` over the item's runs' steps); and
  `from_draft: Option<FromDraftView>` (skip when `None`): `draft_of_item(item)` for **every** reader, `{"draft":
  "draft:7", "proposed_by_step"?: "<step id>", "accepted_at"}`, the "accepted draft" author marking of ANA-36 §7.4
  rule 3. Another run's sessions never see a pending draft: `own_run` is the session's run, never an argument.
  Cursor pages (`notes:`/`runs:`) carry neither field. The whole answer stays under `READ_BUDGET` (20 drafts of
  256-byte titles fit; `fit_item` sheds nothing new), pinned by a test.
- **D11 The `draft` waiting reason.** `WaitingReason::Draft(DraftRef)`, **declared last** (after `Permission`):
  the payload keeps two drafts of one step distinct in the overlay's row identity
  (`waiting_list.rs:72-77` keys rows by `(item, run, step, reason)`) and sorts them by number; adding a field to
  `WaitingRow` instead would touch every `WaitingRow { .. }` literal (about twenty, in six files). `label()` →
  `"draft"`. The classifier gains an input: `pub fn waiting(scope, active, candidates, permissions:
  Option<&[WaitingPermission]>, drafts: &[WaitingDraft], keys) -> WaitingView`; one row per draft, built as a
  permission row is (`views.rs:1104-1141`): `item`/`item_key`/`project`/`display_key` the **proposing** item,
  `run`/`step` the proposing slot, `step_label` through `slot_label`, `text` = `draft:7 · <target slug> · <kind
  prefix or "?"> · <title through one-line collapse>`, `since` = `created_at`. `WaitingDraft` (in
  `model/waiting.rs` beside `WaitingPermission`, its field set: `item, project, item_key, key_prefix, key_number,
  run_id, run_queued_at, step_id, step_position, step_attempt, step_fanout_index, step_fanned, phase_name, draft:
  DraftRef, target_slug, kind_prefix: Option<String>, title, created_at`, and `sort_canonical` by `(created_at,
  number)`). `pending_drafts` lists only drafts with a step (an inner join; MOD-135's step-less drafts are its own
  decision, D3). The top bar's `working` count excludes `Draft` rows as it excludes `Landing` (`views.rs:1150-1155`):
  an agent still running after proposing is working. Offline (no writer) lists no drafts, as it lists no
  permissions; `permissions_known` is untouched. `htui waiting --json`: `ReasonDoc::Draft` (`"draft"`), and
  `WaitingRowDoc` gains `draft: Option<String>` (`"draft:7"`) and `draft_id: Option<DraftId>`, both skipped when
  `None` (`docs/htui-cli.md:461-465`: a new reason does not bump `version`). Human `htui waiting` prints `draft` in
  the reason column. The Claude plugin maps reasons generically (`register.tsx:38-39`): no change.
- **D12 The TUI flow: Enter → the prefilled form → save or reject.**
  - `WaitingList::enter` (`waiting_list.rs:131-142`): a `Draft(r)` row emits `Overlay(Close)` then
    `Action::Reveal(RevealTarget::Draft { draft: r, item: row.item, key: r.to_string() })`; every other row as
    today. `RevealTarget::Draft` routes to the Backlog (`RevealKind::Item`); `key()` answers `draft:7`.
  - `BacklogTab::reveal` (`backlog/mod.rs:797-841`): `Draft` → with a form or capture open, `CLOSE_THE_FIELD_FIRST`
    (as today); else `open_draft(draft, ctx)`: `ctx.request(StoreRequest::DraftForm { draft: r.id })`.
  - Store worker: `DraftForm { draft }` → `item_writes::serve`: `write_access`; `writer.draft(id)` (`None` →
    `NotFound`; not pending → `Constraint(draft_decided)`); `catalogue(&writer, draft.project_id)` + `named`, as the
    `ItemForm` arm (`item_writes.rs:240-253`); reply `StoreReply::DraftForm { draft: Box<Draft>, context:
    Box<ItemFormContext> }`. Offline: `write_access`'s refusal, on the status line.
  - `ItemForm::open_draft(context, projects: &[ProjectRef], draft: &Draft) -> Self` through `build`
    (`item_form.rs:375`): picker = the scope's projects with the target first when absent, the target selected;
    kind = `draft.kind_id` when the catalogue holds it, else the first kind; title and body prefilled; priority 0,
    tags, paths and graph blank (the person's, D1). `ItemForm` gains `draft: Option<DraftRef>`. `title()` → `Draft
    draft:7 · <slug>`. `request()` gains a third branch before `None`: with `draft`, `StoreRequest::AcceptDraft {
    draft: r.id, project, spec }` and `Busy::Minting`. Retargeting the project keeps the draft (`retarget`).
  - `AcceptDraft { draft, project, spec }` → `item_writes::serve`: as `MintItem` (`:254-267`: catalogue,
    `check_spec`, `this_user`, `box_info`), then `writer.accept_draft(AcceptDraft { draft, item:
    spec.into_new_item(ItemId::new(), project, me, box_id) })`; reply the existing `ItemWritten { item, outcome:
    ItemWrite::Minted { key } }`, so the form closes and the new item is revealed exactly as after a mint
    (`writes.rs:171-198`). A decided draft's refusal lands in the form's notice (`on_item_failed`, `writes.rs:227`).
  - Reject: `Act::DraftReject` in `Context::BacklogItem`, a `capture_row` (the form's fields capture printable keys)
    with default `["ctrl-r"]`, name `reject_draft`, help "reject draft", on the `ITEM_FORM` view layer
    (`keys/views.rs:1284-1290`). In draft mode it sends `StoreRequest::RejectDraft { draft }` → `serve`:
    `writer.reject_draft(id, this_user, None)` → `StoreReply::DraftRejected { draft: DraftRef }`; the form closes
    and the status line says `draft:7 rejected`. Outside draft mode the act does nothing and is not hinted.
    `Esc` closes the form and leaves the draft pending. `REQUEST_NAMES` gains `draft_form`, `accept_draft`,
    `reject_draft` so their failures reach the form. No raw `KeyCode` (`tests/it/no_hardcoded_keys.rs`).
  - After an accept or a reject the waiting row disappears on the list's next read; T6 sends one
    `StoreRequest::Waiting` after either reply if the app has a sender for it (find the existing senders).
- **D13 Notifications: none in M5.** The bell and OS notification of `R-TUI-11` are MOD-114 (1)
  (`HANDOFF.md:898-902`), which may ring on new waiting rows or activity events; M5 writes no activity event. A
  `draft` row counts in the top bar like every row.
- **D14 Pins that move.** Migration count pins (T2, all in `crates/htui-store/tests/it/`): `migrations.rs`
  `TABLES` 64 → 65 with `// 0046_item_drafts.sql` + `"item_draft"` (`:43-129`, doc `:26-42`), applied versions
  `1..=46` (`:150-174`), `TABLES.len()` (`:190-208`, `:212-232`), `Pending(45)` → `Pending(46)` (`:4621-4622`,
  `:4722-4723`), `MigrationsPending(45)` (`:4731-4732`, `:4754-4755`), `_sqlx_migrations` count (`:4905-4907`);
  `connect.rs` (`:140-141`, `:155-157`, `:241-243`). Unchanged: `migrations.rs:6755`, `:7180` (partial runs),
  `read_only_pg.rs:173-175` (computed), `cache.rs:3772-3777` (25 mirrored), the `connection__confirm` snapshot.
  Conformance: a **new** list `DRAFT_CASES` in its own module and its own test files (T1, T2), so `CASES` (395) and
  every existing list and pin are unchanged. Tool pins (T3): item-scoped `tools/list` pins gain `item_create`;
  item-less ones do not move. `.sqlx`: about nine new entries over whatever M3 leaves (612 before M3).
- **Requirements.** `R-MCP-2` (`item_create` proposes an item as a draft a person accepts), `R-MCP-1` (a run's
  unaccepted drafts returned only to that run; reads mark an accepted draft), `R-ID-6` (no status move, link,
  import, cache refresh, scheduler or prompt reads unaccepted model text; the item is written only on acceptance),
  `R-TUI-11` (the `draft` reason on the waiting list), `R-ENT-7` (the minted key from the per-owner counter, rolled
  back on a refused accept), `R-ID-7`/`R-SEC-3` (scrubbed, fail closed), `R-STO-5` (forward-only migration).

## Shared decisions (prepend to every brief)

> MOD-112 M5. Builds on M1-M3 (`ReadReach`, `htui_core::reads`, `tools::{scrubbed, store_error, read_refusal,
> scrubbed_read}`, 19 tools). New online-only table `item_draft` (`0046_item_drafts.sql`, not mirrored): UUID `id`
> (`DraftId`), identity `number` (reference `draft:<n>`, `DraftRef { number, id }`, `Display` `draft:7`), target
> `project_id` (cascade), `kind_id` (set null), `title` (≤ 256 B, non-blank), `body` (≤ 16 KiB), `run_id`
> (cascade), `step_id` (nullable for MOD-135), `status` pending/accepted/rejected, `item_id` (set null, unique),
> `decided_by`, `decided_at`, `reason`, `created_at` (store clock). Store: the narrow trait `DraftStore`
> (`store/draft.rs`; `propose_draft(fence, NewDraft)`, `run_drafts(run)`, `draft(id)`, `draft_of_item(item)`,
> `pending_drafts(scope)`, `accept_draft(AcceptDraft)`, `reject_draft(id, by, reason)`) on MemStore, PgStore and
> Writer; `WorkerStore: RecorderStore + RelayStore + DraftStore` (from T2). `propose_draft`: fenced on the step's
> run, the run must have an item, the kind in the target project, at most 20 drafts per run (any status).
> `accept_draft`: one transaction — pending check under a row lock, mint (the `mint_item` SQL), mark accepted, link
> `new --origin--> proposing item` as a person's link; refused accepts write nothing. Readers: only the proposing
> run (`item_read`'s `drafts` on its own item), provenance (`from_draft` on an accepted item), and persons (the
> waiting list, the accept form). Tool `item_create` (20th, appended; advertised with an item; pre-approved): `title`,
> `body?`, `kind` (prefix or name), `project?` (reach slug); answers `{"draft": "draft:7", …}`. Waiting reason
> `WaitingReason::Draft(DraftRef)`, declared last, label `draft`, row = the proposing item and step, text
> `draft:7 · <slug> · <KIND> · <title>`, excluded from `working`; `waiting()` gains `drafts: &[WaitingDraft]`.
> TUI: Enter on a draft row → `RevealTarget::Draft` → Backlog → `StoreRequest::DraftForm` → the new-item form
> prefilled in the target project → `ctrl-s` accepts (`AcceptDraft`), `ctrl-r` (`Act::DraftReject`,
> configurable) rejects, `Esc` leaves it pending. No notifications, no activity event. Refusal prefixes as M1:
> `out of scope:`, `invalid arguments:`, `refused:`, `fenced:`, `store unavailable:`.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Narrow store trait beside `WriteStore` | `htui-core/src/store/indexer_lease.rs` (trait, module doc), its `MemStore`/`PgStore` impls | `pub trait X: Send + Sync`, `fn … -> impl Future<Output = Result<T>> + Send`, impls `async fn` |
| Online-only migration | `migrations/0038_indexer_lease.sql` (header, named CHECKs, comments), `0043_run_collect.sql` (FKs, partial index) | `-- Not mirrored …`; `COMMENT ON TABLE … Not mirrored.`; one `COMMENT ON COLUMN` each |
| Fenced step write | Pg `add_step_note` (`pg/write.rs:13099-13142`: `step_scope`, own-item check, insert, commit); Mem `State::add_step_note` (`mem.rs:10072-10087`) | read the step's run under the fence first, refuse, then write |
| Mint in a transaction | `PgStore::mint_item` (`pg/write.rs:3138-3229`), `upsert_link` (`:871-904`) | extract the statement to a `conn` helper; byte-identical SQL reuses its `.sqlx` entry |
| Online-only waiting input | `WriteStore::open_permissions` (`traits.rs:3097-3110`), `WaitingPermission` (`model/waiting.rs:165-204`), permission rows (`views.rs:1104-1141`) | a store read with the slot fields, `sort_canonical`, rows built in the classifier |
| Narrow conformance list | `WORKSPACE_READ_CASES` (`conformance.rs:4714-4802`: const, boxed `run_*_case`, `_inline` match with a panic arm, `run_all_*`) | the same four items in `store/draft/conformance.rs` |
| Tool file | `htui-mcp/src/tools/note.rs` (scrub, cap, fence), `requirement_query.rs` (reach slug) | `DEF: ToolDef`, `deny_unknown_fields`, plain `//` comments on args |
| Form opened by a read reply | `BacklogTab::open_new`/`on_item_form` (`backlog/writes.rs:63-84`, `:134-162`), `ItemForm::open_edit`/`open_resolution` (`item_form.rs:330`, `:350`) | request → reply → `build(..)` with prefilled `Texts` |
| Key row | `catalogue.rs` `capture_row(Act::FormSave, Form, "save", &["ctrl-s"], "save")` (`:1301`), `Act` enum `:451`, `ALL` `:2938`, `position` `:3205` | enum + row + `ALL` + `position` (no wildcard) |

## Files to Change

| Task | Files (owned) |
|---|---|
| T1 | `crates/htui-core/src/model/ids.rs`, `crates/htui-core/src/model/draft.rs` (new), `crates/htui-core/src/model/mod.rs` ⚠M3, `crates/htui-core/src/model/waiting.rs`, `crates/htui-core/src/store/draft.rs` (new), `crates/htui-core/src/store/draft/conformance.rs` (new), `crates/htui-core/src/store/mod.rs`, `crates/htui-core/src/store/mem.rs` ⚠M3, `crates/htui-core/src/store/mem/draft.rs` (new), `crates/htui-core/tests/it/draft_store.rs` (new), `crates/htui-core/tests/it/main.rs` |
| T2 | `crates/htui-store/migrations/0046_item_drafts.sql` (new), `crates/htui-store/src/pg/draft.rs` (new), `crates/htui-store/src/pg/mod.rs`, `crates/htui-store/src/pg/write.rs` (`mint_item` extraction, `upsert_link`/`step_scope` visibility), `crates/htui-store/src/writer.rs`, `crates/htui-core/src/store/worker.rs`, `crates/htui-store/tests/it/pg_drafts.rs` (new), `crates/htui-store/tests/it/main.rs`, `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/connect.rs`, `crates/htui-store/.sqlx/query-*.json` ⚠M3 (new entries only) |
| T3 | `crates/htui-core/src/reads.rs`, `crates/htui-mcp/src/tools/item_create.rs` (new), `crates/htui-mcp/src/tools/item_read.rs`, `crates/htui-mcp/src/tools/mod.rs`, `crates/htui-mcp/src/host.rs`, `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`, `crates/htui-mcp/tests/it/{tools_read,tools_permission}.rs`, `crates/htui-mcp/tests/it/tools_draft.rs` (new), `crates/htui-mcp/tests/it/main.rs`, `crates/htui/src/agent_worker.rs` |
| T4 | `crates/htui-worker/src/views.rs`, `crates/htui-worker/tests/it/target_collect.rs`, `crates/htui/src/state_cmd.rs` ⚠M3, `crates/htui/src/snapshots/htui__state_cmd__tests__{waiting_online,status_online,status_line}.snap` (those that move), `crates/htui/src/store_worker.rs` (`serve_waiting` only), `crates/htui/tests/it/state_cli_pg.rs` (+ its snapshot if it moves) |
| T5 | `crates/htui/src/store_worker.rs` (requests, replies, names), `crates/htui/src/item_writes.rs` |
| T6 | `crates/htui/src/app/action.rs`, `crates/htui/src/app/update.rs`, `crates/htui/src/ui/overlay/waiting_list.rs` (+ a new snapshot), `crates/htui/src/ui/tabs/backlog/{mod,writes,item_form}.rs`, `crates/htui/src/ui/tabs/backlog/tests/writes.rs`, `crates/htui/src/keys/{catalogue,views}.rs`, `docs/htui-keys.md`, new form snapshot(s) under `crates/htui/src/ui/tabs/backlog/snapshots/` |
| T7 | `docs/htui-mcp.md` ⚠M3, `docs/htui-cli.md` ⚠M3, `README.md` ⚠M3 |

T3 and T4 are disjoint. T4, T5 share `store_worker.rs` (T4: `serve_waiting`; T5: the request enum and dispatch) and
run in order. T1 → T2 by dependency (T2 implements T1's trait). Foundations: **T1, T2**. Independent: **T7**.

### Overlap with M3 (`.claude/plans/mod-112-m3-notes-transcripts-index.plan.md` "Files to Change")

| File | M3 task | M5 task | M5's edit |
|---|---|---|---|
| `crates/htui-core/src/model/mod.rs` | T2 | T1 | `pub mod draft;`, re-exports, one `check_enum` test |
| `crates/htui-core/src/store/mem.rs` | T2 | T1 | a `State` field, `mod draft;`, two `retain`/clear sites |
| `crates/htui-store/.sqlx/` | T2 | T2 | new entries from `cargo sqlx prepare` (regenerates M3's too) |
| `crates/htui/src/state_cmd.rs` | T1 (test `Hit` literals), T5 (`HitDoc`) | T4 | `ReasonDoc`, `WaitingRowDoc`, `answer_online`, `EVERY_REASON`, tests |
| `docs/htui-mcp.md`, `docs/htui-cli.md`, `README.md` | T5 | T7 | new rows and sections |

Avoided on purpose: `store/conformance.rs`, `tests/it/mem_store.rs`, `tests/it/pg_conformance.rs` (M3 T2) — M5's
cases live in `store/draft/conformance.rs` with their own test files; `vector_sync.rs`, `concepts*.rs`,
`mcp_search.rs`, `concepts_search.rs` — untouched (no `ReadStore` method; `concepts_search.rs` matches
`Option<RevealTarget>`, not its variants). Every overlap is an additive edit made after M3 lands.

## Tasks

### T1: The draft model, `DraftStore`, the MemStore impl and the conformance cases (foundation; tests first)

- **Depends on**: nothing (start after M3 lands, see Overlap).
- **Action**: D1-D8 in htui-core.
  - `model/ids.rs`: `DraftId` in the `id_newtype!` list (doc "`item_draft.id` (MOD-112 M5 D2)").
  - `model/draft.rs` (module doc citing MOD-112 M5, ANA-36 §7.2, §7.4 rules 2-4, `R-ID-6`): `DraftStatus`,
    `DraftRef` (+ `Display`, `parse`), `Draft` (+ `reference()`), `NewDraft`, `AcceptDraft`, `AcceptedDraft`, the
    three constants (D4). `model/waiting.rs`: `WaitingDraft` + `sort_canonical` (D11). `model/mod.rs`: `pub mod
    draft;`, re-exports, and `draft_status_matches_check_list` beside `link_kind_matches_check_list`
    (`check_enum(DraftStatus::ALL, &["pending", "accepted", "rejected"])`).
  - `store/draft.rs` (module doc as `indexer_lease.rs`'s): the trait (D4, each method with `# Errors`) and the
    refusal `pub fn`s; `#[cfg(feature = "test-support")] pub mod conformance;`. `store/mod.rs`: `pub mod draft;`,
    `pub use draft::{DraftStore, draft_cap_reached, draft_decided, draft_needs_an_item_run, …};`.
  - MemStore: `mem.rs` gains `mod draft;` (a child module, so it reaches `State`'s private `step_scope`, `mint`,
    `upsert_link`), `State` fields `drafts: Vec<Draft>` and `draft_numbers: i64`; `remove_project` (`mem.rs:6898`,
    beside `run_collects` at `:6926`) drops drafts whose `project_id` or whose run's project is the removed one
    (both cascades of D1); `delete_item_kind`'s Mem body sets `kind_id = None` on drafts of that kind (D1's
    `SET NULL`). `store/mem/draft.rs`: `impl DraftStore for MemStore`, each method one `self.read`/`self.write`
    closure, the same check order and texts as D5-D7; `pending_drafts` joins drafts to runs, items, steps, kinds
    and projects as D11 lists and sorts canonically; `run_drafts` by number. **Do not** add the supertrait (T2).
  - `store/draft/conformance.rs`: `pub const DRAFT_CASES: [&str; 11]`, `pub async fn run_draft_case<S>(name, store)`
    boxing `run_draft_case_inline` (a `match` with `Box::pin(..).await` arms and the "unknown draft case" panic),
    `pub async fn run_all_drafts<S, F, Fut>(make: F)`; `S: WriteStore + WorkerStore + DraftStore` (bounds by path,
    E0034). Fixture: an item run of demo `HTUI_FEAT_1` leased as `tools_read.rs::leased_step` builds one
    (`create_run`, `claim_run`, `create_step`), its `StepFence::Lease(owner)`.
- **Tests first** (the eleven cases):
  1. `propose_draft_is_fenced_on_an_item_runs_step` (wrong lease and `Unleased` → `Fenced`; random step →
     `NotFound run_step`; a chat run's step (no item) → `draft_needs_an_item_run()`);
  2. `propose_draft_numbers_drafts_and_checks_kind_and_text` (two drafts → numbers `n`, `n+1`; a kind of `agy` for
     an htui target → `item_kind_not_in_project`; blank title, NUL body, 257-byte title → `Constraint`, nothing
     written; title stored trimmed; `created_at` set);
  3. `propose_draft_caps_a_run_at_twenty` (20 succeed, the 21st refused; a rejected one still counts);
  4. `run_drafts_answers_only_that_run` (two runs of `FEAT-1`, each sees its own, by number);
  5. `a_pending_draft_reaches_no_item_read` (a draft titled `zz-draft-only`: `items(scope)`,
     `item_text_matches(projects, "zz-draft-only")`, `waiting_candidates`, `upstream_summaries(FEAT-1, 2, ..)`,
     `links(FEAT-1, 2)` and `notes(FEAT-1)` equal their values before the write);
  6. `pending_drafts_lists_the_scope_with_slot_and_target` (fields of D11; a scope without htui lists none;
     decided drafts are not listed; order by `(created_at, number)`);
  7. `accept_draft_mints_marks_and_links_in_one_write` (accept with an edited title, kind and project `agy`: the
     item has the edited fields and an `agy` key; the draft is `accepted` with `item_id`, `decided_by`,
     `decided_at`; `draft_of_item(item)` is it; `links(new, 1)` holds `new --origin--> FEAT-1` with
     `proposed_by_step_id: None`; `pending_drafts` drops it);
  8. `accept_draft_refuses_a_decided_draft_and_writes_nothing` (second accept and accept-after-reject →
     `draft_decided`; the item count and the next minted key number unchanged);
  9. `accept_draft_with_a_kind_of_another_project_writes_nothing` (→ `item_kind_not_in_project`; draft still
     pending; key counter unchanged);
  10. `reject_draft_records_who_and_why` (reason trimmed, blank → `None`; second reject → `draft_decided`;
      `run_drafts` still lists it; `draft(id)` answers it; unknown id → `NotFound item_draft`);
  11. `deleting_a_project_drops_its_drafts` (delete the target project `agy` → its drafts gone from `run_drafts`;
      delete a kind no item uses → the draft's `kind_id` is `None`).
  `tests/it/draft_store.rs` (gated as `mem_store.rs` is): `draft_cases_pass_on_mem_store` →
  `run_all_drafts(|| async { MemStore::demo() })`; `draft_case_list_is_eleven` (`DRAFT_CASES.len() == 11`, names
  unique, message "MOD-112 M5's eleven draft cases"); `main.rs` gains `mod draft_store;`. Unit tests in
  `model::draft::tests`: `draft_ref_displays_and_parses` (`draft:7`; `draft:x`, `draft:`, `Draft:7` → `None`) and
  `draft_refs_order_by_number`; a `MemStore` unit test `ready_items_never_list_a_draft` (inherent `ready_items`).
- **Validate**: `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^draft_store::/)'`;
  `cargo nextest run -p htui-core --all-features --lib -E 'test(/^model::draft::/) | test(/^model::tests::/) |
  test(/^store::mem::/)'`; `cargo clippy -p htui-core --all-features --all-targets -- -D warnings`;
  `cargo clippy -p htui-core -- -D warnings`; `cargo fmt -p htui-core --check`; `bash scripts/gate.sh --only doc`.

### T2: The migration, the PgStore and Writer impls, the supertrait and the pins (foundation; tests first)

- **Depends on**: T1.
- **Action**: D1, D4-D8, D14 in htui-store, plus one line in htui-core.
  - `0046_item_drafts.sql`: D1 verbatim plus the header (`MOD-112 M5`, forward-only `R-STO-5`, cascade rules,
    "Not mirrored … `cache_meta.schema_version` moves to 46 through `PgStore::schema_version()`").
  - `pg/write.rs`: extract `mint_on` and `mint_refusal` from `mint_item` (D6; `mint_item` calls them, behaviour
    unchanged); `step_scope`, `StepScope` and `upsert_link` become `pub(super)`.
  - `pg/draft.rs` (new; `pg/mod.rs` gains `mod draft;`): `impl htui_core::store::DraftStore for PgStore`. SQL:
    count of the run's drafts, the insert `RETURNING`, `run_drafts`, `draft`, `draft … FOR UPDATE OF d` (with the
    run's `item_id`), `draft_of_item`, `pending_drafts` (`item_draft d JOIN run r JOIN item i ON i.id = r.item_id
    JOIN run_step s ON s.id = d.step_id JOIN project p ON p.id = d.project_id LEFT JOIN item_kind k`, `status =
    'pending' AND i.project_id = ANY($1)`, `step_fanned` as `open_permissions` computes it), the accept `UPDATE`,
    the reject `UPDATE … RETURNING`. The kind check reads `item_kind` with the existing read before the insert.
    Accept and propose each one transaction (D5, D6).
  - `writer.rs`: `impl DraftStore for Writer`, each method `match self { Memory(s) => …, Online(pg) => … }` by
    path, as `read_reach` forwards (`worker.rs:1352-1365`).
  - `htui-core/src/store/worker.rs`: `pub trait WorkerStore: RecorderStore + RelayStore + DraftStore`; the module
    doc says MOD-112 M5 adds the supertrait (D4). The workspace must build after this line: MemStore (T1), PgStore
    and Writer (this task) are the only `WorkerStore` implementors.
  - `.sqlx`: migrate the scratch database to 0046 and prepare (`docs/hr-sandbox.md:225-241`):
    `cd crates/htui-store && export DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx && cargo sqlx migrate
    run --source migrations && cargo sqlx prepare -- --all-targets --all-features` (keep both flags, else test-only
    queries are deleted). Commit only the new and changed `query-*.json`; `mint_item`'s entry must be unchanged.
- **Tests first**:
  - `tests/it/pg_drafts.rs` (new; `main.rs` gains `mod pg_drafts;`): `pg_store_draft_conformance` (each of
    `DRAFT_CASES` on its own `Box::pin(common::demo_db())`, `run_draft_case`, `drop_db`, as `pg_conformance.rs:315-327`
    loops; a skip line means it did not run); `draft_case_list_matches_mem_store` (11);
    `two_accepts_of_one_draft_mint_one_item` (two `accept_draft` calls joined concurrently: one `Ok`, one
    `draft_decided`; one item; counter moved once); `a_refused_accept_rolls_back_the_key_counter` (accept with a
    foreign kind, then a plain `mint_item` of the same kind gets the next number as if nothing happened);
    `ready_items_never_list_a_draft` (PgStore inherent `ready_items`); `the_writer_forwards_drafts`
    (`Writer::Online` and `Writer::Memory` answer `run_drafts` alike after one propose).
  - `migrations.rs`: `migration_0046_creates_item_draft` (from `bare_db`: `run_to(45)`, plant a project, kind,
    item, run, step; `run_to(46)`; insert a pending draft; each CHECK refuses its bad row (`23514`) by name;
    `number` increases; deleting the run deletes the draft; deleting the accepted item nulls `item_id`); the D14
    count pins move; optionally the table and column comments join the comment pins (`:1579-1596`, `:1637-1639`).
  - `connect.rs`: the three `Pending(45)` pins → 46 with their texts.
- **Pins**: `CASES` 395, every other conformance list, `MIRRORED_TABLES` 25 and `it__connection__confirm.snap`
  unchanged.
- **Validate**: `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_drafts::/) |
  test(/^migrations::/) | test(/^connect::/))'` (test DSN per `docs/hr-sandbox.md`);
  `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^draft_store::/)'`;
  `cargo check --workspace --all-targets --all-features` (the supertrait); `cargo sqlx prepare --check` from
  `crates/htui-store` with the scratch `DATABASE_URL`; `grep -rln 'item_draft' crates --include=*.rs` lists only
  `pg/draft.rs`, the test files and docs comments (D8); `cargo clippy -p htui-store -p htui-core --all-features
  --all-targets -- -D warnings`; `cargo clippy --workspace -- -D warnings`; `cargo fmt -p htui-store -p htui-core
  --check`; `bash scripts/gate.sh --only doc`.

### T3: `item_create`, the run's drafts in `item_read`, and the tool pins (tests first)

- **Depends on**: T2 (the supertrait).
- **Action**: D9, D10.
  - `reads.rs`: `item_read_for` (D10) with `item_read` delegating; `DraftView`, `FromDraftView` (`Debug, Clone,
    PartialEq, Serialize`; field order as D10); `ItemView` gains `drafts` and `from_draft` (appended), set in
    `whole_item` only (the only `ItemView` literal, `reads.rs:719`). Draft kinds by `item_kinds(project)`; an
    accepted item's key through `reach.canonical_key`, or `slug:KEY` from `WorkerStore::project` outside the reach.
  - `tools/item_create.rs` (module doc citing MOD-112 M5 D9, ANA-36 §7.4 rules 2-5, 11): `DEF` (`item_create`,
    D9's sentence, `advertised: |scope, _| scope.item_id.is_some()`), args per D9 with schemars `description`s and
    plain `//` comments, `call` per D9's flow. `tools/item_read.rs`: call `reads::item_read_for(.., own)` with
    `own = (Some(item) == scope.item_id).then_some(scope.run_id)`.
  - `tools/mod.rs`: `mod item_create;`; `ALL: [&ToolDef; 20]` with `&item_create::DEF` last; boxed `dispatch` arm
    `"item_create" => Box::pin(item_create::call(ctx, args)).await` (comment "MOD-112 M5 D9"); module doc
    "twenty tools … MOD-112 M5 appends `item_create`"; `the_table_is_the_pinned_order` gains it.
- **Tests first**:
  - `reads::tests`: `item_read_lists_the_own_runs_drafts_only` (two runs of `FEAT-1`, one draft each:
    `item_read_for(.., Some(run_a))` lists only run A's; `item_read` lists none; statuses, `item` after accept,
    `reason` after reject, author `agent` with the step's phase); `an_accepted_item_carries_from_draft` (any reader,
    `own_run` `None`); `item_read_with_twenty_drafts_stays_within_the_read_budget` (20 drafts of 256-byte titles:
    serialised ≤ `READ_BUDGET`).
  - `tests/it/tools_draft.rs` (new; `main.rs` gains `mod tools_draft;`; helpers from `tools_read.rs` copied or
    shared as that file does): `item_create_writes_a_draft_and_answers_its_reference` (`platform_step` on `FEAT-1`:
    `{"title", "body", "kind": "feat"}` → `draft:1`, status pending, the run's `run_drafts` has it);
    `item_create_targets_a_project_of_the_workspace` (`"project": "agy"` and `"@platform"` written;
    `"vulkan-tutorials"` → D9's out-of-scope text); `item_create_refuses_bad_arguments` (unknown kind with the
    kinds list; blank title; 257-byte title; 17 KiB body; `run_id` → `unknown field`; the 21st draft → `refused:
    this run has proposed 20 drafts…`); `a_credential_in_a_draft_is_refused_and_nothing_written` (an
    `sk-ant-api03-…` body → `refused: the text matched credential rule …`; `run_drafts` empty);
    `a_draft_is_returned_only_to_its_own_run` (a second session on another run of `FEAT-1`: its `item_read` has no
    `drafts`; `item_query {"text": "<draft title>"}` from either session finds nothing; the proposing session's
    `item_read` lists it); `item_create_is_offered_with_an_item_and_pre_approved` (a fresh chat's `tools/list`
    lacks it and a call is `unknown tool: item_create`; a step's lists it last; `allow_once` pre-approval);
    `a_lost_lease_refuses_a_draft` (`fenced: lease lost`).
  - **Pins that move** (item-scoped lists gain `item_create` last; item-less do not move): `host.rs`
    `the_lease_names_the_advertised_tools` cli case with `HTUI_FEAT_1` (`:731-742`); `tools_permission.rs:114-123`
    (scope with an item); `tools_read.rs` `the_reads_are_listed_everywhere_and_pre_approved` (`:620-648`: the step
    list `:629`) and the M2 lists at `:1035-1036`, `:1083`; `agent_worker.rs`
    `a_chat_pre_approves_the_htui_tools_it_is_offered`'s promoted chat (`:10664-10665`, + `mcp__htui__item_create`)
    and its doc comment; the snapshot `htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap` (its
    item scopes gain one entry; `cargo insta review`). Unchanged: `host.rs:711`, `:1022`, `tools_command.rs:870`,
    `:894`, `tools_search.rs:553`, `it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`,
    `agent_worker.rs:10441-10452` (all item-less). Any other exact list the crate runs find moves the same way.
- **Validate**: `cargo nextest run -p htui-mcp --all-features`; `cargo nextest run -p htui-core --all-features
  --lib -E 'test(/^reads::/)'`; `cargo nextest run -p htui --all-features --lib -E 'test(/^agent_worker::/)'`;
  `cargo insta test -p htui-mcp --all-features --check`; `cargo clippy -p htui-core -p htui-mcp -p htui
  --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-core -p htui-mcp -p htui -- -D warnings`;
  `cargo fmt -p htui-core -p htui-mcp -p htui --check`; `bash scripts/gate.sh --only doc`.

### T4: The `draft` waiting reason, the classifier, `htui waiting` and the TUI's waiting read (tests first)

- **Depends on**: T2 (`pending_drafts` on PgStore and Writer).
- **Action**: D11. **Every exhaustive match and list of `WaitingReason` is this task's**:
  - `views.rs`: `Draft(DraftRef)` declared last with a doc (D11); `label()` arm (`:725-734`); `waiting()` gains
    `drafts: &[WaitingDraft]` and one row per draft (D11, modelled on `:1104-1141`); `owning` excludes `Draft` and
    `Landing` (`:1150-1155`, with the comment); the doc of `waiting` names the new input. Tests: the
    `park_kind_agrees_with_waiting` `kind_of` closure (`:2847-2856`, exhaustive) and `expected_since`
    (`:1885-1898`, `_ => panic!`: add a `Draft` arm) learn the variant; the three direct `waiting(` calls (`:3034`,
    `:3057`, `:3266`) pass `&[]`.
  - `htui-worker/tests/it/target_collect.rs:661`: pass `&[]`.
  - `state_cmd.rs`: `ReasonDoc::Draft` and its `From` arm (`:844-854`, exhaustive by design) and `label` arm
    (`:860-871`); `WaitingRowDoc` gains `draft`, `draft_id` (D11) filled in `row_doc` (`:1211-1226`);
    `answer_online` (`:190-235`) reads `DraftStore::pending_drafts(&store, &scope)` on its read-only `PgStore` and
    passes them (a failure: no draft rows, as an unreadable permission list does; keep its existing softening rule);
    `EVERY_REASON` (`:1296-1305`) → 9 with `Draft(DraftRef { number: 1, id: DraftId::from_uuid(Uuid::nil()) })`;
    `eight_rows` (`:1372`) gains a draft row (rename to `nine_rows`); snapshots that move are reviewed.
  - `store_worker.rs` `serve_waiting` (`:2833-2863`): with a writer, `pending_drafts(&writer, &read)` beside
    `open_permissions` (`:2848-2851`), an error read as no drafts (the permissions' rule); offline `&[]`; pass to
    `htui_worker::waiting` (`:2860`).
  - `tests/it/state_cli_pg.rs:248`: pass the drafts read; its `ReasonDoc::from` mapping (`:264-292`) gains `Draft`.
- **Tests first**: `views.rs` tests: `a_draft_is_a_row_of_its_proposing_step` (item, key, run, step, slot label,
  text `draft:3 · agy · FEAT · Title`, since, reason `Draft`); `two_drafts_of_one_step_are_two_rows_by_number`;
  `a_draft_row_sorts_after_the_steps_permission`; `a_draft_row_leaves_its_run_working` (`working` with an active
  run that owns only a draft row); `a_draft_of_a_deleted_kind_prints_a_question_mark`. `state_cmd` tests:
  `reason_doc_covers_every_reason` passes with nine (`draft`); `waiting_json_names_the_draft` (`"draft":
  "draft:1"`, `draft_id`); the `waiting_online` snapshot (one more row). `state_cli_pg`: one propose before the
  read; the project snapshot gains the row. `store_worker`: `serve_waiting_lists_a_pending_draft` (Memory writer:
  propose on the demo, the reply has the row; with an offline backend none).
- **Validate**: `cargo nextest run -p htui-worker --all-features`; `cargo nextest run -p htui --all-features --lib
  -E 'test(/^state_cmd::/) | test(/^store_worker::/) | test(/^ui::overlay::waiting_list::/) | test(/^ui::header::/)'`;
  `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^state_cli_pg::/) | test(/^waiting::/))'`;
  `cargo insta test -p htui --all-features --check`; `cargo clippy -p htui-worker -p htui --all-features
  --all-targets -- -D warnings`; `cargo clippy -p htui-worker -p htui -- -D warnings`; `cargo fmt -p htui-worker
  -p htui --check`; `bash scripts/gate.sh --only doc`.

### T5: The store worker's draft requests (tests first)

- **Depends on**: T4 (same file, `store_worker.rs`).
- **Action**: D12's store half. `store_worker.rs`: `StoreRequest::DraftForm { draft: DraftId }`, `AcceptDraft {
  draft: DraftId, project: ProjectId, spec: ItemSpec }`, `RejectDraft { draft: DraftId }` beside `ItemForm`/
  `MintItem`/`EditItem` (`:1507-1523`), their names (`draft_form`, `accept_draft`, `reject_draft`, beside
  `"mint_item"` at `:1832`), dispatch to `item_writes::serve` (`:3205-3207`); `StoreReply::DraftForm { draft:
  Box<Draft>, context: Box<ItemFormContext> }` and `DraftRejected { draft: DraftRef }`. `item_writes.rs`:
  `REQUEST_NAMES` 3 → 6 (and `is_item_request`'s doc); the three `serve` arms (D12); a `mint_refused`-style split
  so a refused accept is a refusal and an unknown failure says it may have landed (`:221`).
- **Tests first** (`item_writes::tests` over a Memory backend, as the mint tests do):
  `draft_form_answers_the_draft_and_its_target_catalogue`; `draft_form_refuses_a_decided_draft_and_offline`;
  `accept_draft_mints_in_the_chosen_project_and_marks_it` (reply `ItemWritten { Minted { key } }`, the draft
  accepted, the origin link); `accept_draft_checks_the_spec_first` (blank title → the spec refusal, draft pending);
  `reject_draft_answers_the_reference`; `the_draft_requests_are_item_requests`.
- **Validate**: `cargo nextest run -p htui --all-features --lib -E 'test(/^item_writes::/) |
  test(/^store_worker::/)'`; `cargo clippy -p htui --all-features --all-targets -- -D warnings`;
  `cargo clippy -p htui -- -D warnings`; `cargo fmt -p htui --check`; `bash scripts/gate.sh --only doc`.

### T6: Enter on a draft row, the prefilled form, accept and reject (tests first)

- **Depends on**: T5.
- **Action**: D12's UI half.
  - `app/action.rs`: `RevealTarget::Draft { draft: DraftRef, item: ItemId, key: String }`; `kind()` → `Item`;
    `key()` arm. `app/update.rs:137-140`: the arm. Every other `match` on `RevealTarget` (text search
    `RevealTarget::`; today `action.rs`, `update.rs:137`, `backlog/mod.rs:798`) gains it; tabs that do not reveal
    items answer `false` as for `Requirement`.
  - `waiting_list.rs` `enter` (D12); the row hint for a draft row is "enter: accept or reject" if the overlay's
    per-row hint (as `Collect`'s, `:228-242`) fits, else nothing.
  - `backlog/mod.rs` `reveal`: the `Draft` arm (D12); `backlog/writes.rs`: `open_draft`, `on_draft_form` (opens
    `ItemForm::open_draft` when nothing captures, as `on_item_form` `:134-162`), the reject reply, and one
    `StoreRequest::Waiting` after an accept or a reject if a sender exists. `item_form.rs`: `draft:
    Option<DraftRef>`, `open_draft`, `title()`, `request()`'s branch, `retarget` keeps `draft`, `Act::DraftReject`
    handled in `on_pressed` only in draft mode (an `ItemFormOutcome::Save(StoreRequest::RejectDraft { .. })`),
    the hint line shows the reject chord via `Keys::label` in draft mode.
  - `keys/catalogue.rs`: `Act::DraftReject`, its `capture_row(.., BacklogItem, "reject_draft", &["ctrl-r"],
    "reject draft")` (with `.since(..)` as the catalogue's rule for new rows requires), `ALL`, `position`.
    `keys/views.rs` `ITEM_FORM`: `Layer::view(Context::BacklogItem, &[Act::DraftReject])`. The catalogue's chord
    conflict tests must pass (`ctrl-r` is free in the `ITEM_FORM` stack; bound elsewhere only in `GraphEditor`,
    `Concepts`, `SkillsAttach`). `docs/htui-keys.md`: `[backlog.item] reject_draft = ["ctrl-r"]` with a line.
- **Tests first**: `waiting_list` tests: `enter_on_a_draft_row_reveals_the_draft` (actions `Close`, `Reveal(Draft
  { .. })`); `enter_on_a_permission_row_still_reveals_its_step`. Backlog tests (`tests/writes.rs`):
  `a_draft_reveal_requests_the_draft_form`; `the_draft_form_is_prefilled_in_the_target_project` (title, body,
  kind, project selected, priority `0`, title `Draft draft:1 · agy`; a snapshot of the rendered form);
  `saving_a_draft_form_sends_accept_draft` (edited title travels); `the_reject_key_sends_reject_draft_only_in_draft_mode`
  (in a new-item form `ctrl-r` does nothing); `a_draft_reveal_with_an_open_form_asks_to_close_it`;
  `esc_leaves_the_draft_pending` (no request sent); `a_refused_accept_shows_in_the_form`. Keys:
  `reject_draft_is_configurable` (a `keys.toml` rebinding to `ctrl-j` moves it); `no_hardcoded_keys` passes.
- **Validate**: `cargo nextest run -p htui --all-features --lib -E 'test(/^ui::tabs::backlog::/) |
  test(/^ui::overlay::waiting_list::/) | test(/^keys::/) | test(/^app::/)'`; `cargo nextest run -p htui
  --all-features -E 'binary(it) and (test(/^no_hardcoded_keys::/) | test(/^waiting::/))'`; `cargo insta test -p
  htui --all-features --check`; `cargo clippy -p htui --all-features --all-targets -- -D warnings`;
  `cargo clippy -p htui -- -D warnings`; `cargo fmt -p htui --check`; `bash scripts/gate.sh --only doc`.

### T7: Docs for drafts (independent; after M3's T5)

- **Depends on**: nothing in code (written from D1-D13); M3's T5 has landed in these three files.
- **Action**: `docs/htui-mcp.md`: the tools table gains `item_create` (args and answer, D9); "Which session gets
  which tools" gains "`item_create` | the session has an item"; the module's tool count (twenty); a **Drafts**
  section: what a draft is, `draft:<n>` and that bodies are never rewritten, the run-only visibility and what never
  reads a draft (D8), the 20-per-run and size caps, scrub refusal, `item_read`'s `drafts` and `from_draft` (D10),
  acceptance by a person in the TUI, the origin link. `docs/htui-cli.md`: the `reason` table (`:267-278`) gains
  `draft`; the field table (`:253-265`) gains `draft` and `draft_id`; the JSON example if it lists every reason;
  the human output note. `README.md`: the waiting-on-you lines (`:618`, `:645`, `:791`) name drafts and how to
  accept one (Enter, `ctrl-s`, `ctrl-r`).
- **Validate**: `git diff --check docs/htui-mcp.md docs/htui-cli.md README.md`; anchors resolve (by reading);
  wording matches D8-D12.

## Validation

```bash
# main thread, once after the lane (sandbox)
bash scripts/gate.sh
```

Bookkeeping after the lane (not a task): `HANDOFF.md:129` "the next migration is `0047`"; a note on MOD-135 (D3);
the MOD-112 entry notes M5 landed; the PRD's M5 row `complete`; a follow-up item for the TUI's display resolution
of `draft:<n>` tokens in bodies and documents (D2, via `/handoff-add`) unless the maintainer folds it elsewhere;
a line for MOD-114 that `draft` rows are waiting rows its bell should ring on; decision record per
`workflow-docs.md` when the item closes.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| `0046` collides with a parallel branch (MOD-143, MOD-171, MOD-135) | High | Renumber at `scripts/hr collect`; the D14 pins list every count to move |
| MOD-135 lands its own draft table first | Medium | D3's HANDOFF note; the table is shaped for its reuse (nullable step); collision resolved at collect |
| A draft row's `run` lowers the top bar's `working` count while the agent still runs | Certain without care | `owning` excludes `Draft` (D11), pinned by a test |
| The accept transaction diverges from `mint_item` | Low | One extracted statement (`mint_on`), byte-identical, `.sqlx` entry unchanged (T2 check) |
| Two people accept one draft | Low | Row lock and status check in the transaction (D6); Pg race test |
| An M3 file edited by both milestones in flight | Medium | M5 starts after M3 lands (Run line); every overlap is additive (Overlap table) |
| `ctrl-r` collides with a future form key | Low | Configurable (`keys.toml`); the catalogue's conflict tests run in T6 |
| Agents flood the list with drafts | Low | 20 per run (D5); MOD-151 tells agents when to propose |

## Acceptance

- [ ] All tasks complete, each with its own commits
- [ ] Sandbox gate green (`bash scripts/gate.sh`)
- [ ] `DRAFT_CASES` (11) green on `MemStore` and `PgStore`
- [ ] A draft proposed through MCP is listed only to its own run, appears as a `draft` waiting row, and is
      accepted through the prefilled form (item minted, draft accepted, origin link) or rejected, each pinned by a
      test

## Open questions for the maintainer

None blocking. Plan choices the maintainer may revisit: `item_create` offered only to sessions with an item (D9:
a fresh chat has no proposing item for the waiting row; the person in it creates items directly); the caps (20
drafts a run, 256-byte title, 16 KiB body; D5); the reject key's default `ctrl-r` and reject without a reason in
the TUI (D12); the agent proposing no priority, tags or links (D1, `R-ID-6`); and the **display resolution of
`draft:<n>` inside bodies and documents in the TUI, deferred to a follow-up item** (D2) — fold it into MOD-161
(related items beside a draft) or file it alone.

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | No draft table, type or store method exists; next migration is `0046` | true | text search `item_draft`, `DraftId`: none in `crates/`; last migration `0045_run_collect_local_tip.sql`; `HANDOFF.md:129` |
| C2 | `ALL` holds 19 tools ending `transcript_read`; reads dispatch boxed; `scrubbed` refuses a surviving credential | true | `htui-mcp/src/tools/mod.rs` `ALL: [&ToolDef; 19]`, `dispatch`, `scrubbed`; pinned order test in the same file |
| C3 | `note_add` scrubs, caps at 16 KiB, is advertised `scope.item_id.is_some()` and writes through `WorkerStore::add_step_note(fence, ..)` | true | `htui-mcp/src/tools/note.rs` (`NOTE_LIMIT`, `DEF`, `write`) |
| C4 | `ASKING_TOOLS` has four entries; every other advertised tool is pre-approved | true | `htui-orch/src/tools.rs:159`, `:194` |
| C5 | `ToolScope` carries `run_id`, `step_id`, `project_id`, `workspace_id`, `item_id: Option`, `user`, `fence` | true | `htui-orch/src/tools.rs:33-69` |
| C6 | `StepFence` is `Lease(Uuid) \| Unleased`; fenced writes compare `run.lease_owner` | true | `htui-core/src/store/traits.rs:5342-5379` |
| C7 | Pg `step_scope` reads the step's run (`run_id`, `item_id`, `project_id`) `FOR SHARE` and refuses `NotFound`/`Fenced` | true | `htui-store/src/pg/write.rs:1003-1029` |
| C8 | `mint_item` is one CTE statement on `self.pool` (no transaction handle) with a zero-row diagnosis | true | `htui-store/src/pg/write.rs:3138-3229` |
| C9 | `upsert_link(conn, from, to, kind, proposer)` exists, `None` = a person; Mem `State::upsert_link` likewise | true | `pg/write.rs:871-904`; `htui-core/src/store/mem.rs:9961` |
| C10 | `LinkKind::Origin` means "`from` was spawned by `to`" and walks upstream | true | `htui-core/src/model/link.rs` `LinkKind`, `walks_upstream` |
| C11 | `WriteStore` implementors: MemStore, PgStore, Writer, htui-agent's `UsageSpy` and `SpyStore` | true | `mem.rs:12955`, `pg/write.rs:3117`, `writer.rs:401`, `htui-agent/src/conformance.rs:795`, `htui-agent/tests/it/recorder.rs:484` |
| C12 | `WorkerStore` implementors are exactly MemStore, PgStore, Writer; `WorkerStore: RecorderStore + RelayStore` | true | `store/worker.rs:172`, `:983`; `htui-store/src/worker.rs:125`, `:838` |
| C13 | `IndexerLeaseStore` is a narrow trait beside `WriteStore` to avoid growing the five implementors | true | `htui-core/src/store/indexer_lease.rs:1-8`, `:36` |
| C14 | `WorkerStore` has `item_kinds(project)` and `read_reach` | true | `store/worker.rs:276`, `:744-748` |
| C15 | `NewItem` fields; `ItemSpec::into_new_item(id, project, created_by, box_id)`; `parse_title` trims and refuses blank/NUL | true | `model/item.rs:362-387`; `model/item_spec.rs:420`, `:182-186` |
| C16 | `WaitingReason` derives `Copy, Ord, Hash`, eight variants ending `Permission`, declaration order a sort key; `label()` exhaustive | true | `htui-worker/src/views.rs:695-735` |
| C17 | `WaitingRow.item` is not optional; the overlay keys rows by `(item, run, step, reason)` | true | `views.rs:741-771`; `htui/src/ui/overlay/waiting_list.rs:72-77` |
| C18 | Rows are built only in `htui_worker::waiting(scope, active, candidates, permissions, keys)`; permission rows at `:1104-1141`; `owning` excludes `Landing` | true | `views.rs:884-1162` |
| C19 | `waiting()` callers: `store_worker.rs:2860`, `state_cmd.rs:214`, `views.rs:3034`, `:3057`, `:3266`, `target_collect.rs:661`, `state_cli_pg.rs:248` | true | text search `waiting(` in `crates/` |
| C20 | Exhaustive `WaitingReason` matches: `label()`, `ReasonDoc::from`, `ReasonDoc::label`, test `kind_of`; `expected_since` has `_ =>`; `EVERY_REASON: [_; 8]` | true | `views.rs:725-734`, `:2847-2856`, `:1885-1898`; `state_cmd.rs:844-871`, `:1296-1305` |
| C21 | `open_permissions` is a `WriteStore` read because `step_permission` is not mirrored; `WaitingPermission` carries the slot fields | true | `traits.rs:3097-3110`; `model/waiting.rs:165-204` |
| C22 | `serve_waiting` reads permissions only with a writer and sets `offline`; the CLI reads on a read-only `PgStore` | true | `htui/src/store_worker.rs:2833-2863`; `state_cmd.rs:190-235` |
| C23 | Enter on any waiting row reveals `RevealTarget::Step`; `RevealTarget` has `Item`, `Step`, `Requirement`, exhaustive in `kind()`, `key()`, `update.rs:137-140`, `BacklogTab::reveal` | true | `waiting_list.rs:131-142`; `app/action.rs:167-213`; `app/update.rs:137-140`; `backlog/mod.rs:797-807` |
| C24 | The new-item form: `ItemForm::open_new`/`open_edit`/`open_resolution`, private `build`; `request()` picks mint or edit by `context.item` | true | `htui/src/ui/tabs/backlog/item_form.rs:315`, `:330`, `:350`, `:375`, `:838-872` |
| C25 | Save sends `StoreRequest::MintItem`, served by `item_writes::serve` (catalogue, `check_spec`, `this_user`, `mint_item`), reply `ItemWritten { Minted }`; success reveals the item | true | `item_writes.rs:238-267`; `store_worker.rs:1515`, `:3205-3207`; `backlog/writes.rs:171-198` |
| C26 | `ItemFormContext` is the `ItemForm` read's answer (kinds, graphs, repos) | true | `item_writes.rs:68-92`, `:240-253` |
| C27 | Keys: `Act` + catalogue row + `ALL` + `position` (no wildcard); `capture_row` for keys while fields capture; `ITEM_FORM` has an empty `BacklogItem` view layer; raw `KeyCode` banned | true | `keys/catalogue.rs:451`, `:1301`, `:2938`, `:3205`; `keys/views.rs:1284-1290`; `htui/tests/it/no_hardcoded_keys.rs` |
| C28 | `ctrl-r` is bound only in `GraphEditor`, `Concepts`, `SkillsAttach`, none in the `ITEM_FORM` stack | true | text search `"ctrl-r"` in `catalogue.rs` (`:1700`, `:1827`, `:1981`) |
| C29 | `MIRRORED_TABLES` is 25; not-mirrored tables need no cache change; `schema_version` follows `PgStore::schema_version()` | true | `htui-store/src/cache/mod.rs:59-85`, `:150-171`; `pg/mod.rs:762-764`; `0038_indexer_lease.sql:20-23` |
| C30 | Migration pins: `TABLES` 64, applied 1..45, `Pending(45)` and `MigrationsPending(45)`, `_sqlx_migrations` 45 in `migrations.rs`; three in `connect.rs` | true | `migrations.rs:26-232`, `:4621-4622`, `:4722-4755`, `:4905-4907`; `connect.rs:140-141`, `:155-157`, `:241-243` |
| C31 | `CASES` is 395 and `WORKSPACE_READ_CASES` 7; narrow lists use a boxed runner with an `_inline` match | true | `conformance.rs:163-600`, `:4714-4802`; `mem_store.rs:60-62`, `:76-156`; `pg_conformance.rs:93`, `:315-327` |
| C32 | The `it` binaries register modules in `tests/it/main.rs` (htui-core: 13, htui-store: 18) | true | `htui-core/tests/it/main.rs`; `htui-store/tests/it/main.rs` |
| C33 | Mem `remove_project` removes rows table by table (`run_collects` at `:6926`); Pg project delete is one `DELETE` with FK cascades | true | `mem.rs:6898-6967`; `pg/write.rs:14654-14697` |
| C34 | `.sqlx` holds 612 entries before M3; prepare needs `--all-targets --all-features` on the migrated scratch DB | true | `find crates/htui-store/.sqlx -name 'query-*.json'` = 612; `docs/hr-sandbox.md:225-241` |
| C35 | `item_read(store, reach, item, cursor)` has 16 test callers in `reads.rs` and one tool caller; `ItemView` has one literal, in `whole_item` | true | text search `item_read(` (`reads.rs:1387`-`:1941`, `tools/item_read.rs:73`); `ItemView {` at `reads.rs:120`, `:719` |
| C36 | Item-scoped `tools/list` pins: `host.rs:731-742`, `tools_permission.rs:114-123`, `tools_read.rs:629`, `:1035-1036`, `:1083`, `agent_worker.rs:10664-10665`, the box_profile snapshot; item-less: `host.rs:711`, `:1022`, `tools_command.rs:870`, `:894`, `tools_search.rs:553`, `agent_worker.rs:10441-10452` | true | text search `"transcript_read"`/`"requirement_read"` in `crates/` (transcript_read appears only in item-scoped lists) |
| C37 | `R-TUI-11`'s bell and OS notification are MOD-114 (1), not built | true | `docs/REQUIREMENTS.md:818-824`; `HANDOFF.md:898-902` |
| C38 | `R-ID-6` allows a draft a person accepts if no transition, link, import, cache refresh or prompt reads it; `R-MCP-1` returns a run's unaccepted drafts only to that run | true | `docs/REQUIREMENTS.md:159-167`, `:670-678` |
| C39 | ANA-36: stable draft id resolved on display, bodies never rewritten; drafts pre-approved; writes fenced; scrubbed fail closed | true | `docs/ANA-36.md` §7.2 MOD-112 row (`:405`), §7.4 rules 2-5, 11 (`:446-464`) |
| C40 | ANA-34: MOD-135's close-out lists follow-up drafts from a store shared with `item_create`; MOD-136's coordinator writes drafts into it | true | `docs/ANA-34.md:605-617`, `:671-672` |
| C41 | M3 owns `model/mod.rs`, `store/mem.rs`, `state_cmd.rs`, `.sqlx`, `docs/htui-mcp.md`, `docs/htui-cli.md`, `README.md`; not `conformance.rs`'s new modules, `reads.rs`, `writer.rs`, `pg/write.rs`, `views.rs`, `store_worker.rs`, `item_writes.rs`, `item_form.rs` | true | `.claude/plans/mod-112-m3-notes-transcripts-index.plan.md:345-349` |
