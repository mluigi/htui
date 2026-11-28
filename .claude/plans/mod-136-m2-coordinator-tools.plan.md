# Plan: MOD-136 M2 - Coordinator MCP tools

**Source PRD**: `.claude/prds/mod-136-coordinator-turns.prd.md`
**Selected Milestone**: 2 - Coordinator MCP tools
**Status**: complete (791297874..30729afe5, 2026-11-28; claims 11, 19, 20, 32, 33 amended at fact-check; review fix round F1/F2 applied), builds on M1 (5315ae8c5..f500bd68d)
**Complexity**: Large (one Postgres migration, no cache migration; ten tasks over htui-core, htui-store, htui-orch,
htui-mcp, htui-worker, htui)

## Open questions

None. Every choice below follows from the PRD (D1-D9), the M1 plan's S1-S12 and the tree; the ones the PRD leaves
to the plan are stated as decisions (S4 proposer rules, S5 no preselected re-confirm, S8 text withheld from the
agent's waiting read, S9 the run-starter seam whose real hosts are M3's).

## Summary
A coordinator turn (M1's item-less run of kind `coordinator`) gets six tools, advertised only to a scope whose
`ToolScope.coordinator` is `Some`: two reads (`run_query`, `waiting_query`) built in a new
`htui_core::reads::coordinator` module over `WorkerStore` reads, three fenced, scrubbed, pending proposals
(`follow_up_propose`, `resolution_propose`, `citation_propose`) and one permission-carded request
(`item_enqueue`). Migration 0063 gives `item_draft` and `requirement_draft` a nullable `for_item_id` (D5: the
item a coordinator's draft is for) and adds the online-only `citation_proposal` table (D6). The close-out preview
reads the drafts for the item beside its own runs' drafts and the item's pending citation proposals; close-out
accepts a follow-up proposed for the item and settles the item's citation proposals as it settles status requests.
A coordinator turn's drafts are waiting rows with no item (`WaitingDraft.proposer`, the M1 `WaitingSubject`).
No reader but the checklist, the waiting list and the person's accept forms sees an unaccepted proposal, pinned by a
conformance case over both stores. No runtime builds a coordinator scope or a run starter before M3, so the tools are
exercised in tests only.

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| Pending, online-only proposal table | `crates/htui-store/migrations/0059_status_requests.sql`; `crates/htui-core/src/model/status_request.rs` | Caller-minted UUIDv7 id, `pending -> accepted/rejected` once, `chk_*_decided`, run/step cascade, "Not mirrored" header, `COMMENT ON` every object, hand-written `Debug` redacting the agent's text |
| Fenced draft write, both stores | `crates/htui-store/src/pg/draft.rs` `DraftStore::propose_draft` (:252), `crates/htui-core/src/store/mem/draft.rs` `State::propose_draft` (:237) | `step_scope(step, fence)` first, then the shape checks in the trait's documented order, then the run cap; refusal sentences are `pub fn`s in `store/draft.rs` shared by both stores |
| Close-out settles pending proposals | `pg/write/landing.rs` `PgStore::close_out_on` (~1368, MOD-154 D4); Mem `State::close_out` (`mem/landing.rs` ~840) | One statement in the close-out transaction marks every pending row of the item `accepted` or `rejected` by the closer |
| Draft conformance list | `crates/htui-core/src/store/draft/status_request_conformance.rs` (`STATUS_REQUEST_CASES`, `run_status_request_case` boxing `_inline`) | A named list, one boxed arm per case, a fresh store per case; pins in `crates/htui-core/tests/it/draft_store.rs` and `crates/htui-store/tests/it/pg_drafts.rs` |
| MCP write tool | `crates/htui-mcp/src/tools/item_create.rs`, `tools/status.rs` | `deny_unknown_fields` args with `schemars(description = …)` attributes (not docs), scrub first (`scrubbed`), trim, cap, one fenced `DraftStore` call, `store_error` mapping, compact JSON answer |
| MCP read tool | `tools/item_query.rs`, `tools/item_read.rs` | `WorkerStore::read_reach(scope.project_id, scope.workspace_id)`, a `htui_core::reads` function, `scrubbed_read` (leaf scrub, `READ_BUDGET` fit) |
| Tool table | `crates/htui-mcp/src/tools/mod.rs` `ALL`, `dispatch`, `the_table_is_the_pinned_order` | Appended at the end; each new arm `Box::pin(…).await` (ANA-36 rule 15) |
| Per-scope advertisement pin | `tools/box_profile.rs` `tools_list_per_scope_shape` (:218) | One more named scope in the JSON map; the insta snapshot moves |
| Asking tool | `crates/htui-orch/src/tools.rs` `ASKING_TOOLS` (:175), `pre_approve` | Not pre-approved, so under the default `ask` the harness asks a person through its permission request (the coordinator's `step_permission` row, M1 T3) |
| Host capability | `HostCaps.search` and `Session.search: Option<Arc<dyn ConceptSearch>>` (`host.rs`) | An optional seam on the host; `advertised` reads the cap, so a tool the host cannot serve does not exist (I-7) |
| Waiting row with no item | M1 T4: `views::waiting` permission arm (`views.rs` ~1185-1240), `WaitingList::enter` (`waiting_list.rs` 138-197) | `WaitingSubject::Coordinator(owner)`, empty key parts, `keys.coordinator(project)` display key, left out of `owning` |
| Errors | `StoreError::Constraint(sentence)`, `StoreError::NotFound`; tool prefixes `refused:`, `out of scope:`, `invalid arguments:` | No new error variant |
| Tests | conformance over MemStore and PgStore; `crates/htui-mcp/tests/it/tools_draft.rs` (`step_scope`, `leased_step`, `open` helpers); `engine/tests/close_out.rs`; `checklist.rs` unit tests | TDD per task, crate-scoped checks |

## Shared decisions
- **S1 Migration `0063_coordinator_proposals.sql`** (T1). Forward-only. Header in the 0059 style (what, why, D5, D6,
  "Not mirrored", no cache migration, `schema_version` 63, a headless worker never migrates).
  (a) `ALTER TABLE item_draft ADD COLUMN for_item_id UUID REFERENCES item(id) ON DELETE CASCADE` and
  `CREATE INDEX idx_item_draft_for_item ON item_draft (for_item_id) WHERE for_item_id IS NOT NULL`.
  (b) The same column and index on `requirement_draft` (`idx_requirement_draft_for_item`): the item a
  coordinator's amend decides (S4).
  (c) `CREATE TABLE citation_proposal`: `id UUID PRIMARY KEY`, `item_id UUID NOT NULL`, `requirement_id UUID NOT NULL`,
  `kind TEXT NOT NULL`, `FOREIGN KEY (item_id, requirement_id, kind) REFERENCES item_requirement ON DELETE CASCADE`
  (the cited row, live or tombstoned; no own kind CHECK), `version_seen INT NOT NULL CHECK (version_seen >= 1)`,
  `action TEXT NOT NULL` (`chk_citation_proposal_action CHECK (action IN ('reconfirm','amend'))`),
  `requirement_draft_id UUID REFERENCES requirement_draft(id) ON DELETE CASCADE`
  (`chk_citation_proposal_amend CHECK ((action = 'amend') = (requirement_draft_id IS NOT NULL))`),
  `rationale TEXT NOT NULL` (`chk_citation_proposal_rationale CHECK (btrim(rationale) <> '' AND octet_length(rationale) <= 2048)`),
  `run_id UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE`, `step_id UUID REFERENCES run_step(id) ON DELETE CASCADE`,
  `status TEXT NOT NULL DEFAULT 'pending'` (`chk_citation_proposal_status` pending/accepted/rejected),
  `decided_by UUID REFERENCES app_user(id)`, `decided_at TIMESTAMPTZ` (`chk_citation_proposal_decided` in 0059's
  shape), `created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()`. Indexes:
  `idx_citation_proposal_item_pending (item_id) WHERE status = 'pending'`, `idx_citation_proposal_run (run_id, created_at, id)`,
  `idx_citation_proposal_step (step_id)`, `idx_citation_proposal_draft (requirement_draft_id)`.
  No cache migration (none of the three tables is mirrored, claim 3). Pins: `Pending(62)`/`MigrationsPending(62)` to 63
  at the six sites, the "sixty-two" prose, the version vector, `TABLES` 76 to 77 (`citation_proposal` appended, prose
  amended), `_sqlx_migrations` 62 to 63 (claim 2). `it__connection__confirm` names only the 25 mirrored tables and does
  not move (claim 3). Renumber at `scripts/hr collect` if 0063 is taken.
- **S2 Model** (T1). In `model/ids.rs`: `CitationProposalId` as `StatusRequestId` is declared. New
  `model/citation_proposal.rs` (re-exported from `model`): `CITATION_PROPOSAL_RATIONALE_MAX: usize = 2048`,
  `CITATION_PROPOSALS_PER_RUN: usize = 20`; `str_enum! CitationAction { Reconfirm => "reconfirm", Amend => "amend" }`
  (pinned to the CHECK in `model/mod.rs`'s `check_enum` test); `pub struct CitationAmend { body: Option<String>, rationale: Option<String>, priority: Option<Priority> }`;
  `pub struct NewCitationProposal { id: CitationProposalId, item: ItemId, requirement: RequirementId, kind: CitationKind, version_seen: i32, action: CitationAction, amend: Option<(DraftId, CitationAmend)>, rationale: String, step: StepId }`
  (`amend` is `Some` exactly for `Amend`: the requirement draft's id and its fields);
  `pub struct CitationProposal { id, item_id: ItemId, requirement_id: RequirementId, kind: CitationKind, version_seen: i32, action: CitationAction, requirement_draft: Option<DraftRef>, rationale: String, run_id: RunId, step_id: Option<StepId>, status: DraftStatus, decided_by: Option<UserId>, decided_at: Option<DateTime<Utc>>, created_at: DateTime<Utc> }`
  with a hand-written `Debug` that redacts `rationale` (the `StatusRequest` precedent). In `model/waiting.rs`,
  `WaitingDraft` replaces `item`, `item_key`, `key_prefix` and `key_number` with `proposer: WaitingSubject` (M1 S7's
  `WaitingPermission` move): `Item { .. }` for an item run's draft, `Coordinator(owner)` for a turn's.
  `sort_canonical` sorts a coordinator draft first in its project (empty key), as M1 S9 sorts a coordinator row.
  `NewDraft`, `NewStatusRequest`, `Draft`, `StatusRequest` and `StoredRequirementDraft` do not change (claim 19: 16
  and 24 struct literals stay untouched); a target travels as a method argument (S3).
- **S3 Store API** (`DraftStore`, `store/draft.rs`; implementors MemStore, PgStore, Writer, claim 4):
  - T2: `fn propose_follow_up(&self, fence: StepFence, new: NewDraft, for_item: ItemId) -> … Result<Draft>`;
    `fn propose_resolution(&self, fence: StepFence, new: NewStatusRequest, for_item: ItemId) -> … Result<StatusRequest>`;
    `fn follow_ups_for(&self, item: ItemId) -> … Result<Vec<Draft>>` (pending item drafts whose `for_item_id` is `item`, by
    number; the close-out preview's only).
  - T3: `fn propose_citation(&self, fence: StepFence, new: NewCitationProposal) -> … Result<CitationProposal>` (an `Amend`
    writes its `requirement_draft` (op `amend`, target the requirement, `base_version = version_seen`, the fields of
    `CitationAmend`, `why = rationale`, `for_item_id = item`) and the proposal in one transaction);
    `fn item_citation_proposals(&self, item: ItemId) -> … Result<Vec<CitationProposal>>` (pending, by `(created_at, id)`;
    the close-out preview's only).
  - Mem `State` (`store/mem.rs` ~586, init `mem/handle.rs` ~144) gains `draft_for: BTreeMap<DraftId, ItemId>` (T2; both
    draft kinds share the id space) and `citation_proposals: BTreeMap<CitationProposalId, CitationProposal>` (T3);
    `mem/reach.rs`'s cascade (~600-670) drops a draft whose `for` item is gone and a proposal whose item, run or step is.
  - A coordinator is found from the proposing run: Pg reads `run.kind`, `run.project_id` and the project's
    `owner_workspace_id` in the draft transaction (`step_scope` answers no kind, claim 5); Mem reads `self.runs`.
- **S4 Who may propose what** (both stores, refusals in this order after `step_scope` and `fence`):
  - `propose_draft` / `propose_requirement_draft` (relaxed, D5 and the PRD row): an item run as today; a coordinator
    turn may propose an item draft with no target and a requirement draft of op `new` or `split`; a coordinator's
    `amend` or `withdraw` through `propose_requirement_draft` is refused with
    `coordinator_amend_needs_an_item()` = "a coordinator proposes an amend or a withdraw through a citation of the item it decides";
    a chat run keeps `draft_needs_an_item_run` (unchanged text).
  - `propose_follow_up`, `propose_resolution`, `propose_citation`: only a coordinator turn; any other run is
    `proposal_for_needs_a_coordinator()` = "a proposal for another item is made by a coordinator's turn". The `for` item
    must exist (`NotFound item`) and be below the coordinator: in M2 its `project_id` is the turn's `run.project_id`
    (M4 widens a workspace owner to its members); else `coordinator_target_not_below(key, owner_slug)` =
    "`{key}` is not below the `{owner_slug}` coordinator". A closed `for` item is refused with
    `status_request_item_closed(key)`'s text ("item `{key}` is closed").
  - `propose_follow_up`: then `propose_draft`'s own checks (kind of the target project, title, body, the run's
    `DRAFTS_PER_RUN` cap). `propose_resolution`: then `propose_status_request`'s (resolution only with `closed`,
    reason, `STATUS_REQUESTS_PER_RUN`); `status_request.item_id = for_item`.
  - `propose_citation`: then the citation (`item_requirement` row of `(item, requirement, kind)`, live: else `NotFound item_requirement`),
    suspect (`requirement.version > requirement_version`: else `citation_not_suspect(key, kind)` = "`{key}` `{kind}` is not
    suspect: nothing to re-confirm"), `version_seen == requirement.version` (else the existing
    `reconfirm_saw_another_version(key, kind, seen, now)`), the shape (`amend` is `Some` exactly for `Amend`, else
    `citation_proposal_shape()` = "an amend proposal carries the amend, a re-confirm none"; an amend's fields pass
    `new_requirement_draft_shape_refusal`/`_text_refusal` for op `amend`), the rationale
    (`citation_proposal_rationale_refusal`: blank, NUL, over the cap), then the cap
    (`citation_proposal_cap_reached()` = "this run has proposed 20 citation proposals, the most a run may"; an amend's
    requirement draft also counts against `REQUIREMENT_DRAFTS_PER_RUN`).
  - Sentences live beside `draft_needs_an_item_run` in `store/draft.rs` with unit tests pinning their words.
- **S5 Close-out** (T2, T3, T4, T10, D5, D6).
  - Follow-ups: `Engine::follow_ups` reads `follow_ups_for(item)` beside the item's runs' `run_drafts`, deduplicated by id,
    by number. `close_out_with_follow_ups` accepts a draft whose proposing run's item **or** `for_item_id` is the item
    (Pg `lock_pending` answers `COALESCE(r.item_id, d.for_item_id)`; Mem the same through `draft_for`);
    `follow_up_of_another_item` keeps its text. `accept_draft` links `origin` to the same item (a coordinator's
    untargeted draft still links none).
  - Resolution: `propose_resolution` writes a `status_request` on the target item, so `close_out_preview`'s newest
    pending `closed` request (sweep.rs 662-680) picks it up unchanged and it is the checklist's `(proposed)` choice;
    close-out settles it as MOD-154 D4 does.
  - Citations: `closeout::Preview` gains `citation_proposals: Vec<ProposedCitation>`, the newest pending proposal per
    `(requirement, kind)` of a suspect citation: `pub struct ProposedCitation { requirement: RequirementId, kind: CitationKind, action: CitationAction, draft: Option<DraftRef>, rationale: String }`
    (redacting `Debug`). The checklist line shows it; the citation's initial choice stays `leave` (the person's
    re-confirm stays the only write, D6). Close-out marks every pending proposal of the item, beside the status-request
    statement: a `reconfirm` is `accepted` when the close's `accept.reconfirm` re-stamps its `(requirement, kind)`, else
    `rejected`; an `amend` is `accepted` when its requirement draft is `accepted`, else `rejected`; `decided_by` the closer.
  - Accepting a coordinator's amend (`accept_requirement_draft`): the deciding item is `COALESCE(run.item_id, for_item_id)`
    (Pg `requirement_draft.rs` `lock_pending` ~200-228, Mem `revise_for_draft` ~672-690), so the revision and its
    `amends` citation name the item the proposal was for.
- **S6 Waiting rows** (T1, T2, T9). `pending_drafts` and `pending_requirement_drafts` list a coordinator turn's pending drafts:
  `LEFT JOIN item`, the arm `(i.id IS NOT NULL AND i.project_id = ANY($1)) OR (r.kind = 'coordinator' AND r.project_id = ANY($1))`,
  `proposer` from the run (`Coordinator(Workspace { workspace, scope_row })` when the project has an `owner_workspace_id`, else
  `Project`). `views::waiting` builds a coordinator row for one (M1 S9's key, sort and `owning` rules). `Enter` on a
  coordinator `Draft` row reveals `RevealTarget::Draft { draft, item: None, key }` (`item` becomes `Option<ItemId>`,
  "the proposing item, none for a coordinator's draft"; `BacklogTab::reveal` reads only `draft`, claim 17); on a
  coordinator `RequirementDraft` row `RevealTarget::RequirementDraft` as today; other coordinator rows as M1. A
  coordinator's resolution is a `StatusRequest` row on its target item (the `status_request` row has the item),
  unchanged. Citation proposals are never waiting rows (D6: the checklist only). `htui waiting --json`: a coordinator
  draft row is in `coordinator_rows` (M1's `coordinator_row_doc`, no code change); `version` stays 1.
- **S7 Tool table** (htui-mcp, appended to `ALL` in this order, 21 to 27; each in its own file exporting `DEF` and `call`):

| Tool | File | Advertised | Arguments (`deny_unknown_fields`) | Answer |
|---|---|---|---|---|
| `run_query` | `tools/run_query.rs` (T6) | `scope.coordinator.is_some()` | `cursor?: String`, `limit?: u8` (default 20, max 50) | `reads::coordinator::RunsBelow` |
| `waiting_query` | `tools/waiting_query.rs` (T6) | same | `cursor?`, `limit?` | `reads::coordinator::WaitingBelow` |
| `follow_up_propose` | `tools/follow_up_propose.rs` (T7) | same | `for: String` (key, `slug:KEY` accepted), `title`, `body?`, `kind`, `project?` (default: the `for` item's) | `{"draft","draft_id","for","project","kind","title","status":"pending"}` |
| `resolution_propose` | `tools/resolution_propose.rs` (T7) | same | `for`, `resolution` (a `Resolution` word), `reason` | `{"request_id","for","resolution","status":"pending"}` |
| `citation_propose` | `tools/citation_propose.rs` (T7) | same | `for`, `requirement: String` (key), `kind` (a `CitationKind` word), `version: i32` (the head the agent read), `action` (`reconfirm`/`amend`), `rationale`, `amend?: { body?, rationale?, priority? }` | `{"proposal_id","for","requirement","kind","action","draft"?,"status":"pending"}` |
| `item_enqueue` | `tools/item_enqueue.rs` (T8) | `scope.coordinator.is_some() && caps.enqueue` | `key: String`, `reason: String` (one line the permission card shows) | `{"run_id","item","status":"queued"}` |

  Descriptions (the one sentence MOD-151 reads from `ToolDef.description`):
  `run_query` "Lists the item runs below this coordinator, by attention, each with its item's state and its integration records."
  `waiting_query` "Lists what waits on a person below this coordinator, by key and reason; a proposal's text is never shown."
  `follow_up_propose` "Proposes a follow-up item for an item below this coordinator, as a draft a person accepts on that item's close-out checklist or the waiting list."
  `resolution_propose` "Proposes how an item below this coordinator should close, as a status request its close-out checklist shows as the proposed resolution."
  `citation_propose` "Proposes re-confirming a suspect requirement citation of an item below this coordinator, or amending the requirement, for a person to decide at close-out."
  `item_enqueue` "Asks to start a run of an item below this coordinator; a person allows or denies the request before the run is queued."
  Key resolution: `read_reach(scope.project_id, scope.workspace_id)`, `reads::resolve_key`, then the below check of S8
  ("out of scope: {key} is not below the {slug} coordinator", with the key and slug as written). Text arguments are `scrubbed` first, fail closed, then
  trimmed and capped with the store's numbers. A store refusal reads `refused: <sentence>` (`store_error`).
- **S8 Coordinator reads** (T6, new `crates/htui-core/src/reads/coordinator.rs`, `pub mod coordinator;` in `reads.rs`):
  `pub fn projects_below(owner: CoordinatorOwner) -> Vec<ProjectId>` (M2: `vec![owner.project()]`; doc: M4 adds a
  workspace's members); `pub async fn resolve_below<S: WorkerStore>(store, reach, owner, key) -> Result<Item, ReadRefusal>`;
  `pub async fn runs_below<S: WorkerStore>(store, reach, owner, query: &PageQuery) -> Result<RunsBelow, ReadRefusal>`: the
  items of `projects_below` (`WorkerStore::items`) that are not closed and have a non-cancelled graph run
  (`latest_run_status.is_some()`), in `ItemState::ALL` attention order then key; per item `{key (qualified as item_query qualifies it), title, state: ItemState::word, run: {status, mode, queued_at, finished_at, failure (capped RUN_TEXT_BYTES)}, integrations: [{repo, mode, state, target_branch, pr_ref, pr_url, refusal}]}`
  from `WorkerStore::runs` (its latest graph run) and `WorkerStore::integrations`, repo names from
  `repos_with_archived`; `pub async fn waiting_below<S: WorkerStore>(…) -> Result<WaitingBelow, ReadRefusal>`: rows
  `{key, reason, by?, draft?, since?}` where the item rows come from `ItemSummary::state()` (`needs you`, `failed`,
  `landing refused`, `stopped`, `blocked`, and `close-out` for `done`) and the proposal rows from `pending_drafts`,
  `pending_requirement_drafts` and `pending_status_requests` over `Scope` of `projects_below` (`reason` `draft`,
  `requirement draft`, `status request`; `by` = the proposer's display (`api coordinator` or the step label);
  `draft` = `draft:<n>`). **No title, body, reason or rationale of any proposal is in the answer** (S10). Paging:
  `PageQuery { cursor: Option<String>, limit: u8 }` with `ITEM_QUERY_LIMIT_DEFAULT`/`_MAX` and an opaque
  key-based cursor as `item_query`'s. Every type is `Serialize` only; the tool answers through `scrubbed_read`.
- **S9 Enqueue** (T5, T8). `ASKING_TOOLS` becomes `[&str; 5]` with `"item_enqueue"` after `"command_cancel"` (doc: "starts a
  run, so a person allows it", ANA-34 §7.1). In `htui-orch/src/tools.rs`:
  `pub type StartFuture<'a> = Pin<Box<dyn Future<Output = Result<RunId, String>> + Send + 'a>>;` and
  `pub trait RunStarter: Send + Sync { fn start_run(&self, item: ItemId, workspace: Option<WorkspaceId>) -> StartFuture<'_>; }`
  (bounds as `ConceptSearch`'s), documented: "starts a run of `item` as the Runs pane's start does, `Command::StartRun`
  in `manual` mode over the item's default scope, the engine's deterministic `enqueue_on` checks first; `Err` is the
  refusal sentence". htui-mcp: `HostCaps.enqueue: bool`, `Session.starter: Option<Arc<dyn RunStarter>>`,
  `McpHost::with_starter(self, Arc<dyn RunStarter>) -> Self`; `caps.enqueue = starter.is_some()`. The tool resolves the key below,
  then `starter.start_run(item.id, scope.workspace_id)` and maps `Err(s)` to `refused: {s}`. It never reaches
  `WorkerStore::create_run` itself (that skips the engine's checks). No production host sets a starter before M3 (each
  M3 host implements it by sending its existing `Command::StartRun`), so `item_enqueue` is advertised nowhere outside tests.
- **S10 R-ID-6 posture.** A coordinator's proposal is read by: the close-out preview (`follow_ups_for`,
  `item_pending_status_requests`, `item_citation_proposals`), the waiting list (`pending_*`), and a person's accept
  forms (`draft`, `requirement_draft`, `status_request`, `requirement_drafts_touching`, MOD-118 D13's review list). No
  `ReadStore` read, cache refresh, index, prompt, scheduler or status move reads `for_item_id` or `citation_proposal`. An
  agent never reads another run's proposal text: `item_read` shows drafts and requests of its own run only
  (`reads.rs` 919, 972, claim 25), and `waiting_query` withholds every proposal's text (S8). Pinned by T3's case
  `coordinator_proposals_reach_no_reader` and T7's MCP test. Leak audit below.
- **S11 Conformance** (T2, T3). New `crates/htui-core/src/store/draft/coordinator_conformance.rs` (declared
  `#[cfg(feature = "test-support")] pub mod coordinator_conformance;` in `store/draft.rs`): `COORDINATOR_DRAFT_CASES: [&str; N]`,
  `run_coordinator_draft_case` boxing `run_coordinator_draft_case_inline` (one `Box::pin(case(store)).await` arm per
  name, unknown name panics), `run_all_coordinator_drafts`. Pins: `crates/htui-core/tests/it/draft_store.rs`
  (`coordinator_draft_cases_pass_on_mem_store`, `coordinator_draft_case_list_is_<n>` with uniqueness and no clash with the
  other three lists) and `crates/htui-store/tests/it/pg_drafts.rs` (`pg_store_coordinator_draft_conformance` on a fresh
  `common::demo_db()` per case, `coordinator_draft_case_list_matches_mem_store`). N = 8 after T2, 14 after T3.
  `CASES` in `store/conformance.rs` and its pins (`mem_store.rs`, `pg_conformance.rs`) do not move.
- **S12** No task writes the lowercase literal "zeta" (`htui-agent/tests/extensibility.rs`).

## Files to Change
| File | Action | Task |
|---|---|---|
| `crates/htui-store/migrations/0063_coordinator_proposals.sql` | CREATE | T1 |
| `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/connect.rs` | UPDATE | T1 |
| `crates/htui-core/src/model/{ids.rs,citation_proposal.rs (CREATE),mod.rs,waiting.rs}` | UPDATE | T1 |
| `crates/htui-core/src/store/draft/{conformance.rs,requirement_conformance.rs}` | UPDATE | T1 (`WaitingDraft` literals and readers) |
| `crates/htui-core/src/store/mem/draft.rs` | UPDATE | T1 (constructors); T2; T3 |
| `crates/htui-store/src/pg/draft.rs`, `crates/htui-store/src/pg/requirement_draft.rs` | UPDATE | T1 (row mapping); T2; T3 |
| `crates/htui-worker/src/views.rs` | UPDATE | T1 (skip a coordinator proposer); T9 (rows) |
| `crates/htui-core/src/store/draft.rs`, `crates/htui-core/src/store/draft/coordinator_conformance.rs` (CREATE), `crates/htui-core/src/store/{mem.rs,mem/handle.rs,mem/reach.rs}`, `crates/htui-store/src/pg/status_request.rs`, `crates/htui-store/src/writer.rs`, `crates/htui-store/.sqlx/*`, `crates/htui-core/tests/it/draft_store.rs`, `crates/htui-store/tests/it/pg_drafts.rs` | UPDATE | T2, then T3 |
| `crates/htui-core/src/store/mem/landing.rs`, `crates/htui-store/src/pg/write/landing.rs`, `crates/htui-store/src/pg/citation_proposal.rs` (CREATE), `crates/htui-store/src/pg/mod.rs` | UPDATE | T3 |
| `crates/htui-orch/src/{closeout.rs,engine/sweep.rs,engine/tests/close_out.rs}`, `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs` (its `Preview` literal) | UPDATE | T4 |
| `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs` | UPDATE | T4 (literal); T10 |
| `crates/htui-orch/src/tools.rs` | UPDATE | T5 |
| `crates/htui-core/src/reads.rs` (one `pub mod` line), `crates/htui-core/src/reads/coordinator.rs` (CREATE) | UPDATE | T6 |
| `crates/htui-mcp/src/tools/{mod.rs,box_profile.rs}`, `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`, `crates/htui-mcp/tests/it/{main.rs,tools_coordinator.rs (CREATE)}` | UPDATE | T6, then T7, then T8 |
| `crates/htui-mcp/src/tools/{run_query.rs,waiting_query.rs}` | CREATE | T6 |
| `crates/htui-mcp/src/tools/{follow_up_propose.rs,resolution_propose.rs,citation_propose.rs}` | CREATE | T7 |
| `crates/htui-mcp/src/tools/item_enqueue.rs` (CREATE), `crates/htui-mcp/src/host.rs`, `crates/htui-mcp/src/tools/command_async.rs` | UPDATE | T8 |
| `crates/htui/src/ui/overlay/waiting_list.rs`, `crates/htui/src/app/action.rs`, `crates/htui/src/ui/tabs/backlog/tests/writes.rs`, `crates/htui/src/state_cmd.rs`, `docs/htui-cli.md` | UPDATE | T9 |

## Tasks

Order and lanes. **T1** first (foundation). Lane A: **T2**, **T3**, **T4**, **T10** in that order. Lane B: **T5** (no
dependency, may start beside T1), **T6** (after T1), then **T7** (after T3 and T6), then **T8** (after T5 and T7).
Lane C: **T9** (after T1). Lanes A, B and C share no file (claim 30); inside a lane the tasks share files only along
their Depends-on edges.

### T1: Migration 0063, citation-proposal types, the draft's proposer
- **Depends on**: none
- **Files**: `crates/htui-store/migrations/0063_coordinator_proposals.sql` (new), `crates/htui-store/tests/it/migrations.rs`,
  `crates/htui-store/tests/it/connect.rs`, `crates/htui-core/src/model/ids.rs`, `crates/htui-core/src/model/citation_proposal.rs` (new),
  `crates/htui-core/src/model/mod.rs`, `crates/htui-core/src/model/waiting.rs`, `crates/htui-core/src/store/draft/conformance.rs`,
  `crates/htui-core/src/store/draft/requirement_conformance.rs`, `crates/htui-core/src/store/mem/draft.rs`,
  `crates/htui-store/src/pg/draft.rs`, `crates/htui-store/src/pg/requirement_draft.rs`, `crates/htui-worker/src/views.rs`
- **Check**: `cargo test -p htui-core --all-features --lib -- model:: store::`,
  `cargo test -p htui-core --all-features --test it draft_store::`,
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(migrations|connect|pg_drafts)::/)'`,
  `cargo test -p htui-worker --all-features --lib -- views::`,
  `cargo clippy -p htui-core -p htui-store -p htui-worker --all-features -- -D warnings`,
  `cargo clippy -p htui-core -p htui-store -p htui-worker -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action**:
  - **Migration** per S1, 0059-style header, a `COMMENT ON` for each new column, index, constraint and the table and
    its columns.
  - **Types** per S2 (`CitationProposalId` in `ids.rs` as `StatusRequestId`; `citation_proposal.rs`; re-exports in
    `model/mod.rs`). `CitationAction::ALL` joins the `check_enum` pins (`model/mod.rs` ~364, ~512) against
    `['reconfirm','amend']`.
  - **`WaitingDraft.proposer`** (S2). Mechanical: the 8 struct literals in 6 files (claim 20: `draft/conformance.rs` ~755,
    `requirement_conformance.rs` ~2459, `mem/draft.rs` ~791 and ~848, `pg/draft.rs` ~422, `pg/requirement_draft.rs` ~461,
    `views.rs` ~3519 and ~3691). Pg `pending_drafts`
    (`pg/draft.rs` ~386-430) and `requirement_draft::pending` (~410) build `WaitingSubject::Item { .. }` from the columns
    they read; Mem `State::pending_drafts` (~834) and `State::pending_requirement_drafts` (~774) the same. **No SQL
    text changes**, so no `.sqlx` entry moves. `views::waiting`'s draft loop (~1241-1283) reads the item and key parts
    from `proposer` and `continue`s on a `Coordinator` proposer (T9 builds its row). `sort_canonical` (waiting.rs ~266)
    sorts by the proposer's key parts, a coordinator first. The `WaitingDraft` doc says what a coordinator proposer is
    (T2 lists them).
  - **Pins** (claim 2): `Pending(62)`/`MigrationsPending(62)` to 63 at `connect.rs` 140, 241 and `migrations.rs` 4911,
    5012, 5021, 5044; "sixty-two" to "sixty-three" at `connect.rs` 141, 156, 157, 242 and `migrations.rs` 4912, 5013, 5022,
    5045, 5197; `connect.rs` ~155 (`pending, 62`); the version vector at `migrations.rs` ~179 gains 63 and its prose
    "and MOD-136 M2's 0063_coordinator_proposals.sql"; `TABLES` (~50-160) appends `"citation_proposal"`, its doc gains
    "and the one of `0063_coordinator_proposals.sql` (MOD-136 M2)", the count 76 becomes 77 at ~222 and both messages
    (~226-280) name it; `_sqlx_migrations` count 62 becomes 63 at ~5194. The 0062 test's `run_to(61)` stays.
- **Tests first**:
  - `migrations.rs` `migration_0063_holds_coordinator_proposals` (`bare_db`, `MIGRATOR.run_to(62)`, plant a project, a box,
    a user, two items, a requirement and a live `addresses` citation of the first item, a coordinator run and its step,
    then run): an `item_draft` and a `requirement_draft` (op `amend`) with `for_item_id` insert; deleting the item
    deletes both; a `citation_proposal` `reconfirm` with no draft inserts; `amend` with no draft and `reconfirm` with a
    draft are refused by `chk_citation_proposal_amend` (23514); an unknown `action` by `chk_citation_proposal_action`; a
    blank rationale by `chk_citation_proposal_rationale`; a proposal on `(item, requirement, 'reserves')` that is not
    cited is refused by the foreign key (23503); deleting the run deletes the proposal; deleting the item deletes it.
  - Unit: `CitationAction` round-trips both words; `CitationProposal`'s `Debug` does not print the rationale;
    `WaitingDraft::sort_canonical` puts a coordinator proposer first in its project and keeps item rows' order.
  - Existing `views::`, draft and requirement-draft conformance tests stay green with the new field.

```context
crates/htui-store/migrations/0059_status_requests.sql
crates/htui-store/migrations/0050_item_drafts.sql :: L1-48
crates/htui-store/migrations/0058_requirement_drafts.sql :: L1-80
crates/htui-store/migrations/0006_requirements.sql :: L110-125
crates/htui-store/tests/it/migrations.rs :: L40-60, L170-280, L4905-4915, L5005-5050, L5185-5200, migration_0062_admits_one_live_coordinator_turn_per_owner
crates/htui-store/tests/it/connect.rs :: L130-160, L235-245
crates/htui-core/src/model/status_request.rs :: L1-120
crates/htui-core/src/model/mod.rs :: L115-130, check_enum, run_enums_match_check_lists
crates/htui-core/src/model/waiting.rs :: WaitingSubject, WaitingDraft, DraftSubject, L255-345
crates/htui-core/src/store/mem/draft.rs :: State::pending_requirement_drafts, State::pending_drafts
crates/htui-store/src/pg/draft.rs :: PgStore::pending_drafts
crates/htui-store/src/pg/requirement_draft.rs :: pending
crates/htui-worker/src/views.rs :: L1185-1290, draft_text
```

### T2: Store: a coordinator turn's drafts, follow-ups and resolutions
- **Depends on**: T1
- **Files**: `crates/htui-core/src/store/draft.rs`, `crates/htui-core/src/store/draft/coordinator_conformance.rs` (new),
  `crates/htui-core/src/store/mem/draft.rs`, `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/mem/handle.rs`,
  `crates/htui-core/src/store/mem/reach.rs`, `crates/htui-store/src/pg/draft.rs`, `crates/htui-store/src/pg/status_request.rs`,
  `crates/htui-store/src/pg/requirement_draft.rs`, `crates/htui-store/src/writer.rs`, `crates/htui-store/.sqlx/` (entries for the
  new and changed queries; the replaced `pending_drafts`, `requirement_draft::pending` and `lock_pending` entries go),
  `crates/htui-core/tests/it/draft_store.rs`, `crates/htui-store/tests/it/pg_drafts.rs`
- **Check**: `cargo test -p htui-core --all-features --test it draft_store::`,
  `cargo test -p htui-core --all-features --lib -- store::draft:: store::mem::`,
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_drafts::/)'`,
  `cargo sqlx prepare --check -- --all-targets --all-features` (from `crates/htui-store`, `DATABASE_URL` at a migrated scratch
  database: in the sandbox `psql -h localhost -p 5439 -U postgres`, `docs/hr-sandbox.md` "Changing SQL queries in a run"),
  `cargo clippy -p htui-core -p htui-store --all-features -- -D warnings`, `cargo clippy -p htui-core -p htui-store -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S3, S4, S5, S6):
  - **Trait**: `propose_follow_up`, `propose_resolution`, `follow_ups_for` after `close_out_with_follow_ups`, documented
    with their errors in S4's order; the sentences `proposal_for_needs_a_coordinator`, `coordinator_target_not_below`,
    `coordinator_amend_needs_an_item`; the docs of `propose_draft`, `propose_requirement_draft`, `pending_drafts`,
    `pending_requirement_drafts`, `close_out_with_follow_ups`, `accept_draft` and the module doc's reader list name
    the coordinator cases.
  - **PgStore**: a private `coordinator_of(conn, run) -> Result<Option<(CoordinatorOwner, ProjectId)>>` (`run.kind`,
    `run.project_id`, `project.owner_workspace_id`) on the draft transaction; `propose_draft` and
    `requirement_draft::propose` (~250) accept a coordinator turn per S4; `propose_follow_up` inserts with
    `for_item_id` after the target checks (the target read `FOR SHARE` on the transaction); `status_request::propose`
    takes an `Option<ItemId>` target so `propose_resolution` shares it; `follow_ups_for`; `pending_drafts` and
    `requirement_draft::pending` per S6; `lock_pending` (~40) answers `COALESCE(r.item_id, d.for_item_id)`.
  - **MemStore**: the same checks, order and outcomes; `draft_for` (S3) written by `propose_follow_up` and read by
    `follow_ups_for`, `pending_drafts` (none for an item draft), `accept_draft` and `close_out_with_follow_ups`;
    `reach.rs` drops a draft whose `for` item is gone (as `ON DELETE CASCADE`).
  - **Writer** (`writer.rs` ~2646): the three delegates.
- **Tests first** (`coordinator_conformance.rs`, S11; plant a turn with M1's `start_coordinator_run` and write with
  `StepFence::Unleased`, claim 31):
  1. `a_coordinator_turn_proposes_a_follow_up_for_an_item_below`: the draft is pending, in the turn's `run_drafts`, in
     `follow_ups_for(target)` and not in `follow_ups_for` of another item; `pending_drafts` lists it with
     `Coordinator(Project(p))`; a scope-row turn's lists with `Coordinator(Workspace { .. })` under the scope row.
  2. `a_follow_up_names_an_item_below_its_coordinator`: an item of another project, an unknown item, a closed item,
     an item run's and a chat run's step, a wrong fence, each refused with S4's words and nothing written.
  3. `a_coordinator_turn_may_propose_an_untargeted_draft`: `propose_draft` from a turn writes, lists with the
     coordinator proposer, is in no `follow_ups_for`; a chat run still answers `draft_needs_an_item_run`.
  4. `a_coordinator_turn_proposes_a_resolution_for_an_item_below`: the request's `item_id` is the target, it is in
     `item_pending_status_requests(target)` and `pending_status_requests`; the S4 refusals; `resolution` with `open` refused.
  5. `close_out_accepts_a_follow_up_proposed_for_the_item`: `close_out_with_follow_ups` mints it and links `origin` to
     the item; a follow-up for another item is refused with `follow_up_of_another_item` and nothing written; the
     coordinator's resolution is settled `accepted` when it matches, `rejected` else.
  6. `accepting_a_coordinator_follow_up_links_it_to_the_item_it_is_for` (`accept_draft`; an untargeted one links none).
  7. `a_coordinator_requirement_draft_is_new_or_split`: a `new` writes and lists with the coordinator proposer; `amend`
     and `withdraw` answer `coordinator_amend_needs_an_item`.
  8. `deleting_the_item_a_follow_up_is_for_drops_it` (Mem cascade equals Pg's `ON DELETE CASCADE`).
  - Pins: `coordinator_draft_case_list_is_eight` (`draft_store.rs`), `coordinator_draft_case_list_matches_mem_store` 8
    (`pg_drafts.rs`). Unit tests pin the three sentences' words in `store/draft.rs`.

```context
crates/htui-core/src/store/draft.rs :: DraftStore::propose_draft, DraftStore::pending_drafts, DraftStore::close_out_with_follow_ups, DraftStore::propose_status_request, draft_needs_an_item_run, status_request_needs_an_item_run, L1-60
crates/htui-core/src/store/draft/status_request_conformance.rs :: L1-120
crates/htui-core/src/store/mem/draft.rs :: L39-240, State::propose_draft, State::propose_requirement_draft, State::propose_status_request, State::pending_drafts, State::close_out_with_follow_ups
crates/htui-core/src/store/mem.rs :: L578-602
crates/htui-core/src/store/mem/reach.rs :: L600-670
crates/htui-store/src/pg/draft.rs :: L30-250, L252-440, L546-660
crates/htui-store/src/pg/status_request.rs :: L25-120, pending
crates/htui-store/src/pg/requirement_draft.rs :: L195-260, pending
crates/htui-store/src/writer.rs :: L2640-2720
crates/htui-core/tests/it/draft_store.rs
crates/htui-store/tests/it/pg_drafts.rs :: L130-165, L1740-1765
```

### T3: Store: citation proposals, amends for an item, close-out settles them
- **Depends on**: T1, T2
- **Files**: `crates/htui-core/src/store/draft.rs`, `crates/htui-core/src/store/draft/coordinator_conformance.rs`,
  `crates/htui-core/src/store/mem/draft.rs`, `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/mem/handle.rs`,
  `crates/htui-core/src/store/mem/reach.rs`, `crates/htui-core/src/store/mem/landing.rs`, `crates/htui-store/src/pg/draft.rs`,
  `crates/htui-store/src/pg/citation_proposal.rs` (new), `crates/htui-store/src/pg/mod.rs` (`mod citation_proposal;`),
  `crates/htui-store/src/pg/requirement_draft.rs`, `crates/htui-store/src/pg/write/landing.rs`, `crates/htui-store/src/writer.rs`,
  `crates/htui-store/.sqlx/` (new entries; the replaced requirement-draft insert and `lock_pending` entries go),
  `crates/htui-core/tests/it/draft_store.rs`, `crates/htui-store/tests/it/pg_drafts.rs`
- **Check**: `cargo test -p htui-core --all-features --test it -- draft_store:: mem_store::`,
  `cargo test -p htui-core --all-features --lib -- store::draft:: store::mem::`,
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(pg_drafts|pg_conformance)::/)'`,
  `cargo sqlx prepare --check -- --all-targets --all-features` (as T2),
  `cargo clippy -p htui-core -p htui-store --all-features -- -D warnings`, `cargo clippy -p htui-core -p htui-store -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S3, S4, S5):
  - **Trait**: `propose_citation`, `item_citation_proposals`; the sentences `citation_not_suspect`,
    `citation_proposal_shape`, `citation_proposal_rationale_refusal`, `citation_proposal_cap_reached` (reuse
    `reconfirm_saw_another_version`, `traits.rs` ~5667); the docs of `accept_requirement_draft` (the deciding item) and
    of `close_out_with_follow_ups` (the settlement), and `WriteStore::close_out_accepted`'s doc line about settling.
  - **PgStore** (`pg/citation_proposal.rs`, called from the one `impl DraftStore` block in `pg/draft.rs` as
    `status_request.rs` is): `propose` (one transaction: `step_scope`, the coordinator and target checks T2 shares,
    the citation read `FOR SHARE` with the requirement's head, S4's checks, for `Amend` the requirement-draft insert
    through `requirement_draft.rs` with `for_item_id`, then the proposal); `item_pending`. `requirement_draft.rs`
    `lock_pending` (~200-228) answers `COALESCE(r.item_id, d.for_item_id)` so the accept's deciding item is S5's.
    `close_out_on` (`pg/write/landing.rs` ~1368): after the status-request statement, one `UPDATE citation_proposal`
    per S5 (the re-confirmed pairs passed as two arrays; `amend` by a join on `requirement_draft.status`).
  - **MemStore**: the same, with `citation_proposals` (S3); `revise_for_draft` (~672-690) takes the deciding item from
    the run, else `draft_for`; `State::close_out` (`mem/landing.rs` ~843) settles beside the status requests;
    `reach.rs` drops proposals of a gone item, run or step and of a gone requirement draft.
  - **Writer**: the two delegates.
- **Tests first** (S11 cases 9-14):
  9. `a_coordinator_turn_proposes_a_reconfirmation_of_a_suspect_citation`: pending, `item_citation_proposals` answers it,
     no other read does (see 14).
  10. `a_citation_proposal_names_a_live_suspect_citation_at_its_head`: no such citation (`NotFound item_requirement`), a
      tombstoned one, a citation at the head (`citation_not_suspect`), `version_seen` behind the head, blank and
      oversized rationale, shape mismatch, cap, an item run's step, a target not below: each refused, nothing written.
  11. `an_amend_proposal_writes_its_requirement_draft_in_the_same_write`: the requirement draft is pending, op `amend`,
      listed by `pending_requirement_drafts` with the coordinator proposer; the proposal names it; an amend whose fields
      fail the shape writes neither row.
  12. `accepting_a_coordinator_amend_decides_it_for_the_item`: `accept_requirement_draft` revises the requirement and
      the revision's deciding item and the `amends` citation are the proposal's item.
  13. `close_out_settles_the_items_citation_proposals`: a re-confirmed citation's proposal `accepted`, a left one
      `rejected`, an amend by its draft's status, all by the closer; another item's proposals stay pending.
  14. `coordinator_proposals_reach_no_reader` (R-ID-6, S10): with a follow-up, an untargeted draft, a resolution, a
      re-confirm and an amend proposal planted for an item below, `ReadStore` `items`, `item`, `ready_items`,
      `queue_rows`, `notes`, `documents`, `links`, `item_requirements`, `close_out_checklist` and
      `waiting_candidates`, and the item runs' `run_drafts`, `run_requirement_drafts`, `run_status_requests` and
      `draft_of_item`, answer exactly what they answered before the planting.
  - Pins move to 14 (`coordinator_draft_case_list_is_fourteen`, the Pg twin).

```context
crates/htui-core/src/store/draft.rs :: DraftStore::accept_requirement_draft, DraftStore::item_pending_status_requests, L380-420
crates/htui-core/src/store/traits.rs :: L5660-5675, WriteStore::reconfirm, WriteStore::close_out_accepted
crates/htui-core/src/store/mem/draft.rs :: State::revise_for_draft, State::propose_status_request, L640-700
crates/htui-core/src/store/mem/landing.rs :: L820-905
crates/htui-core/src/store/mem/reach.rs :: L600-670
crates/htui-store/src/pg/status_request.rs :: L1-170
crates/htui-store/src/pg/requirement_draft.rs :: L195-330
crates/htui-store/src/pg/write/landing.rs :: L1270-1300, L1340-1395
crates/htui-store/src/pg/read.rs :: L1500-1530
crates/htui-core/src/model/requirement.rs :: ItemCitation, Requirement::makes_suspect
crates/htui-store/src/pg/mod.rs :: L1-40
```

### T4: Orch: the close-out preview reads a coordinator's proposals
- **Depends on**: T2, T3
- **Files**: `crates/htui-orch/src/closeout.rs`, `crates/htui-orch/src/engine/sweep.rs`, `crates/htui-orch/src/engine/tests/close_out.rs`,
  `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs` (its `Preview` literal at ~541 only)
- **Check**: `cargo test -p htui-orch --all-features --lib -- closeout:: engine::tests::close_out::`,
  `cargo test -p htui --features testkit --lib -- ui::tabs::backlog::`,
  `cargo clippy -p htui-orch -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-orch -p htui -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S5):
  - `ProposedCitation` (S5) in `closeout.rs` beside `ProposedStatus`, redacting `Debug`; `Preview.citation_proposals`
    after `status_request`, empty from `closeout::preview`; every `Preview { .. }` literal gains `citation_proposals: Vec::new()`
    (4 sites, claim 11: `closeout.rs` ~162, ~1325, ~1427 and `checklist.rs` ~541 `preview_of`; every other `Preview` site
    builds on a base with `..`; no other edit in the htui files).
  - `Engine::follow_ups` (`sweep.rs` 691-738): adds `DraftStore::follow_ups_for(store, item)` to the runs' pending drafts,
    deduplicated by id, sorted by number; the slug and kind maps cover them. `close_out_preview` (640-684): reads
    `item_citation_proposals(item)` and keeps, per suspect citation of `preview.checklist.suspect`, the newest pending
    proposal of its `(requirement, kind)`; a proposal for a citation no longer suspect is dropped. The new store reads
    are awaited as `Box::pin(..).await` (ANA-36 rule 15): `close_out_preview`'s one production caller
    (`htui-worker` `runtime.rs` ~3742) awaits it unboxed, and the `close_out::` tests poll it on the test thread's stack
    (claim 33, amended).
- **Tests first** (`engine/tests/close_out.rs`, MemStore, a coordinator turn planted with `start_coordinator_run`):
  - a follow-up proposed for the item is in the preview's `follow_ups` beside an item run's draft, in number order,
    once; one for another item is not; `close_out` with it accepted mints it.
  - the coordinator's `closed` resolution is the preview's `resolution` and `status_request` (MOD-154 D6 path).
  - a re-confirm proposal on a suspect citation is in `citation_proposals`; the newest of two wins; a proposal whose
    citation was re-confirmed since (no longer suspect) is not; an amend carries its `draft` reference.

```context
crates/htui-orch/src/closeout.rs :: Preview, ProposedStatus, FollowUp, preview, L1320-1345, L1420-1445
crates/htui-orch/src/engine/sweep.rs :: Engine::close_out_preview, Engine::follow_ups
crates/htui-orch/src/engine/tests/close_out.rs :: L1-120, L480-560
crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs :: L535-560
```

### T5: Orch: the run-starter seam and the asking enqueue tool
- **Depends on**: none
- **Files**: `crates/htui-orch/src/tools.rs`
- **Check**: `cargo test -p htui-orch --all-features --lib -- tools::`,
  `cargo clippy -p htui-orch --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-orch -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S9): `StartFuture`, `RunStarter` with its doc; `ASKING_TOOLS: [&str; 5]` with `"item_enqueue"` and the doc
  line. `pre_approve` needs no edit (it filters by the list).
- **Tests first**: `the_asking_tools_are_the_command_runners_and_the_permission_channel` (~870) pins the five names and
  its name says "and the enqueue request"; `pre_approve_appends_one_allow_per_advertised_tool_but_the_asking_ones`
  (~779) with `item_enqueue` among a lease's tools appends no allow for it; `it_is_pre_approved_not_asked` (~885) unchanged.
  A unit test that a `RunStarter` is object safe (`Arc<dyn RunStarter>` from a test struct answering `Err`).

```context
crates/htui-orch/src/tools.rs :: L150-210, ToolScope, L770-900
crates/htui-mcp/src/host.rs :: Session
```

### T6: Reads and the two coordinator read tools
- **Depends on**: T1
- **Files**: `crates/htui-core/src/reads.rs` (the `pub mod coordinator;` line and its doc line only),
  `crates/htui-core/src/reads/coordinator.rs` (new), `crates/htui-mcp/src/tools/run_query.rs` (new),
  `crates/htui-mcp/src/tools/waiting_query.rs` (new), `crates/htui-mcp/src/tools/mod.rs`, `crates/htui-mcp/src/tools/box_profile.rs`,
  `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`,
  `crates/htui-mcp/tests/it/main.rs`, `crates/htui-mcp/tests/it/tools_coordinator.rs` (new)
- **Check**: `cargo test -p htui-core --all-features --lib -- reads::`,
  `cargo test -p htui-mcp --all-features --lib -- tools::`,
  `cargo test -p htui-mcp --all-features --test it tools_coordinator::`, no `.snap.new` left,
  `cargo clippy -p htui-core -p htui-mcp --all-features --all-targets -- -D warnings`,
  `cargo clippy -p htui-core -p htui-mcp -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action** (S7, S8):
  - **`reads::coordinator`**: `projects_below`, `resolve_below` (resolve with `resolve_key`, then the below check,
    `ReadRefusal::OutOfScope` with S7's words), `PageQuery`, `RunsBelow`/`RunBelow`/`LatestRun`/`IntegrationView`,
    `runs_below`, `WaitingBelow`/`WaitingLine`, `waiting_below`, each over `S: WorkerStore` (no new store method:
    `items`, `runs`, `integrations`, `repos_with_archived` and the `DraftStore` pending reads, claim 16). The
    coordinator's label is `KeyQualifier::coordinator`'s words (`api coordinator`), from the reach's slug.
  - **Tools**: `run_query.rs` and `waiting_query.rs` per S7 (args, description, `advertised: |scope, _| scope.coordinator.is_some()`,
    `call`: `read_reach`, the read, `scrubbed_read`); `ALL` appends both (23); two boxed `dispatch` arms;
    `the_table_is_the_pinned_order` appends both names; the module doc counts twenty-three tools and names MOD-136 M2.
  - **`tools_list_per_scope_shape`**: a fifth key `"coordinator turn"`: `scope(Transport::Acp)` with `item_id: None`,
    `coordinator: Some(CoordinatorOwner::Project(project))`. The snapshot gains that key only; the other four keys keep
    their bytes (predicted: no new tool is advertised to them).
- **Tests first** (`tests/it/tools_coordinator.rs`, a `MemStore::demo()` host, a turn planted with M1's
  `start_coordinator_run` on a demo project and opened with `StepFence::Unleased`; helpers `coordinator_scope(store, owner)` (sets `workspace_id: owner.workspace()`, claim 29)
  and `open` as `tools_read.rs` has them):
  - `tools/list` of a coordinator scope holds `run_query` and `waiting_query` and no `note_add`, `item_create`,
    `item_status`, `transcript_read`; an item step's and a fresh chat's hold neither; `tools/call` of either from an item
    step is refused as not advertised.
  - `run_query`: with a done graph run whose integration record is `pending` and a failed one, both items are listed
    with their state words, run status and records (repo name, state); a closed item and an item with no run are not;
    the coordinator turn itself is never listed; `limit` 1 pages with a cursor; another project's items are absent.
  - `waiting_query`: a blocked item reads `blocked`, a done one `close-out`; an item run's pending draft and status
    request read `draft`/`status request` with `by` and the `draft:<n>` reference, and **the planted title, body and
    reason markers are absent from the answer's JSON** (S10).
  - Unit (`reads::coordinator`): `projects_below` for both owners; `runs_below` order by `ItemState::ALL`.

```context
crates/htui-core/src/reads.rs :: L1-60, ItemQuery, ItemPage, item_query, resolve_key, RunView, L1200-1240
crates/htui-core/src/model/item.rs :: ItemSummary, L40-140
crates/htui-core/src/model/integration.rs :: L90-170
crates/htui-core/src/model/key.rs :: KeyQualifier
crates/htui-core/src/model/reach.rs
crates/htui-core/src/store/worker.rs :: WorkerStore::items, WorkerStore::runs, WorkerStore::integrations, WorkerStore::read_reach
crates/htui-mcp/src/tools/mod.rs
crates/htui-mcp/src/tools/item_query.rs
crates/htui-mcp/src/tools/box_profile.rs :: L75-110, tools_list_per_scope_shape
crates/htui-mcp/src/host.rs :: L680-710
crates/htui-mcp/tests/it/tools_read.rs :: L30-100, L200-260
```

### T7: The three proposal tools
- **Depends on**: T3, T6
- **Files**: `crates/htui-mcp/src/tools/follow_up_propose.rs` (new), `crates/htui-mcp/src/tools/resolution_propose.rs` (new),
  `crates/htui-mcp/src/tools/citation_propose.rs` (new), `crates/htui-mcp/src/tools/mod.rs`, `crates/htui-mcp/src/tools/box_profile.rs`
  (doc only, if the scope list's doc names tools),
  `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`,
  `crates/htui-mcp/tests/it/tools_coordinator.rs`
- **Check**: `cargo test -p htui-mcp --all-features --lib -- tools::`,
  `cargo test -p htui-mcp --all-features --test it -- tools_coordinator:: tools_draft:: tools_read::`, no `.snap.new` left,
  `cargo clippy -p htui-mcp --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-mcp -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S4, S7): three files per S7, mirroring `item_create.rs` and `status.rs`: args with `schemars(description = …)`
  attributes; `for` through `reads::coordinator::resolve_below`; texts scrubbed then trimmed and capped
  (`DRAFT_TITLE_MAX`, `DRAFT_BODY_MAX`, `STATUS_REQUEST_REASON_MAX`, `CITATION_PROPOSAL_RATIONALE_MAX`,
  `REQUIREMENT_DRAFT_TEXT_MAX`); `follow_up_propose` resolves the kind as `item_create` does, in `project` (default the
  `for` item's project, which must be below); `citation_propose` resolves the requirement with
  `reads::requirement::resolve_requirement`, decodes `kind` and `action` through their `str_enum!` serde names, mints the
  requirement draft's `DraftId` for an amend; each calls its `DraftStore` method with `scope.fence` and
  `scope.step_id`. `ALL` appends the three (26), three boxed arms, the pinned-order test, the module doc count.
- **Tests first** (`tools_coordinator.rs`):
  - each tool writes its pending row (read back through `follow_ups_for`, `item_pending_status_requests`,
    `item_citation_proposals`) and answers S7's shape; an amend answers its `draft`.
  - refusals: a key not below (`out of scope:`), an unknown kind, a resolution word that is not one, `open` is not
    expressible, a credential in a text (`refused: the text matched credential rule …`, nothing written), an
    over-cap title, a citation that is not suspect (`refused: …` with S4's words), a stale `version`.
  - R-ID-6 at the MCP edge (S10): after the three proposals, an item step's `item_read` of the target answers no
    `drafts`, `requirement_drafts` or `status_requests` from the turn, and `waiting_query` from the turn lists the follow-up
    and the amend's requirement draft as `draft`/`requirement draft` rows by `api coordinator` without their text.
  - the `"coordinator turn"` snapshot entry gains the three tools (the other keys keep their bytes).

```context
crates/htui-mcp/src/tools/item_create.rs
crates/htui-mcp/src/tools/status.rs
crates/htui-mcp/src/tools/requirement_propose.rs :: L1-130
crates/htui-core/src/reads/requirement.rs :: resolve_requirement
crates/htui-core/src/model/requirement.rs :: L30-60
crates/htui-mcp/tests/it/tools_draft.rs :: L25-160
```

### T8: The enqueue request tool
- **Depends on**: T5, T7
- **Files**: `crates/htui-mcp/src/tools/item_enqueue.rs` (new), `crates/htui-mcp/src/tools/mod.rs`, `crates/htui-mcp/src/host.rs`,
  `crates/htui-mcp/src/tools/command_async.rs` (its `HostCaps` and `Session` literals only), `crates/htui-mcp/src/tools/box_profile.rs`,
  `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`,
  `crates/htui-mcp/tests/it/tools_coordinator.rs`
- **Check**: `cargo test -p htui-mcp --all-features`, no `.snap.new` left,
  `cargo test -p htui --features testkit --test it --no-run` (htui builds the host),
  `cargo clippy -p htui-mcp -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-mcp -p htui -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S9): `HostCaps.enqueue` (def `tools/mod.rs` ~56; literals `host.rs` ~361, `command_async.rs` ~769, claim 13);
  `Session.starter` (literals `host.rs` ~356, `command_async.rs` ~743, claim 14); `McpHost.starter` and `with_starter`;
  `open_session` copies it into the session and sets `caps.enqueue`. `item_enqueue.rs` per S7 and S9 (`reason` scrubbed,
  trimmed, non-blank, at most `STATUS_REQUEST_REASON_MAX` bytes; it is the card's text and is not stored). `ALL` appends it
  (27), a boxed arm, the pinned-order test, the module doc.
- **Tests first**:
  - `tools_list_per_scope_shape`: a sixth key `"coordinator turn, run starter"` (a host built `with_starter` a test
    starter) lists `item_enqueue`; `"coordinator turn"` without a starter does not; the other keys keep their bytes.
  - `tools_coordinator.rs`: a fake `RunStarter` recording calls: `item_enqueue` on a key below calls it once with the
    item and the scope's workspace and answers `{"run_id", "item", "status": "queued"}`; a starter `Err("FEAT-9 is closed")`
    answers `refused: FEAT-9 is closed`; a key not below is refused before the starter is called; a blank reason is
    `invalid arguments`; the tool is absent from an item step's scope even with a starter.
  - `htui_orch::tools::ASKING_TOOLS` contains `item_enqueue` (so `pre_approve` leaves it to the person; T5 pins it).

```context
crates/htui-mcp/src/host.rs :: Session, Session::advertised, McpHost, McpHost::open_session, L340-370
crates/htui-mcp/src/tools/command_async.rs :: L735-775
crates/htui-mcp/src/tools/search.rs :: DEF
crates/htui-mcp/src/tools/permission.rs
crates/htui-orch/src/tools.rs :: ASKING_TOOLS, pre_approve
crates/htui-orch/src/engine/commands.rs :: L25-70
```

### T9: A coordinator turn's drafts in the waiting list, the overlay and `htui waiting`
- **Depends on**: T1
- **Files**: `crates/htui-worker/src/views.rs`, `crates/htui/src/ui/overlay/waiting_list.rs`, `crates/htui/src/app/action.rs`,
  `crates/htui/src/ui/tabs/backlog/tests/writes.rs` (the `RevealTarget::Draft` literal), `crates/htui/src/state_cmd.rs` (tests),
  `docs/htui-cli.md`, new snapshots only
- **Check**: `cargo test -p htui-worker --all-features --lib -- views::`,
  `cargo test -p htui --features testkit --lib -- state_cmd:: ui::overlay:: app:: ui::tabs::backlog::`, no `.snap.new` left,
  `cargo clippy -p htui-worker -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-worker -p htui -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S6):
  - **`views::waiting`**: the draft loop builds a coordinator row for a `Coordinator` proposer (T1's `continue` goes):
    `RowKey` with `item: None` and empty key parts, the turn's run and step, reason `Draft` or `RequirementDraft`,
    `subject: WaitingSubject::Coordinator(owner)`, `display_key: keys.coordinator(project)`, `draft_text` as now. Docs of
    `waiting` (drop "a coordinator draft has no row until M2").
  - **`RevealTarget::Draft.item`** becomes `Option<ItemId>` (doc per S6); `enter` (138-197): for a coordinator subject,
    `Draft(draft)` reveals `RevealTarget::Draft { draft, item: None, key: draft.to_string() }`, `RequirementDraft(draft)`
    reveals `RevealTarget::RequirementDraft`, any other reason as M1; item rows pass `Some(item)`.
  - **`docs/htui-cli.md`** (lines ~279, ~289, ~290; 196 and 250 only count rows and stay): `coordinator_rows` holds a
    coordinator turn's pending permission requests and drafts; a draft row's `reason` is `draft` or `requirement draft`
    and its `run_id` is the proposing turn's. The same permission-only wording in `state_cmd.rs`'s doc comments
    (~1036-1037, ~1046) is reworded too.
- **Tests first**:
  - views (hand-built inputs): a coordinator item draft and a coordinator requirement draft become rows with the
    `Coordinator` subject, display key `api coordinator` (`@platform coordinator` for a scope-row owner), the turn's step
    label, sorted first in the project beside M1's coordinator permission rows; `working` unchanged; item rows unchanged.
  - overlay: `Enter` on a coordinator draft row closes and emits `RevealTarget::Draft { item: None, .. }`; on a coordinator
    requirement-draft row `RevealTarget::RequirementDraft`; on a coordinator permission row still `Coordinator`.
  - `a_draft_target_routes_as_an_item_and_keys_by_its_reference` (action.rs ~344) with `item: None` routes the same.
  - `state_cmd`: a coordinator draft row is in `coordinator_rows` with `reason` `draft` and its run and step, and not in
    `rows`; the human form shows its display key.
  - The existing waiting snapshots keep their bytes (no coordinator draft is planted in them, claim 24).

```context
crates/htui-worker/src/views.rs :: WaitingRow, WaitingReason, RowKey, waiting, L1185-1290, draft_text
crates/htui-core/src/model/waiting.rs :: WaitingSubject, WaitingDraft
crates/htui-core/src/model/key.rs :: KeyQualifier::coordinator
crates/htui/src/ui/overlay/waiting_list.rs :: WaitingList::enter, enter_on_a_draft_row_reveals_the_draft, L1030-1070
crates/htui/src/app/action.rs :: RevealTarget, L330-360
crates/htui/src/ui/tabs/backlog/mod.rs :: BacklogTab::reveal
crates/htui/src/ui/tabs/backlog/tests/writes.rs :: draft_target
crates/htui/src/state_cmd.rs :: WaitingCoordinatorRowDoc, coordinator_row_doc, waiting_body
```

### T10: The checklist shows a coordinator's proposals
- **Depends on**: T4
- **Files**: `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs`, new snapshots only
- **Check**: `cargo test -p htui --features testkit --lib -- ui::tabs::backlog::detail::runs::`,
  `cargo test -p htui --features testkit --test it -- waiting:: backlog_runs::`, no `.snap.new` left,
  `cargo clippy -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui -- -D warnings`
- **Action** (S5): `Checklist::lines` (198-): a suspect citation with a proposal shows it after its choice:
  `"… : leave · proposed: re-confirm"` or `"… : leave · proposed: amend draft:9"`, then one dim line
  `"    <rationale>"` cut to the modal width; the choice's initial value stays `leave` and `Checklist::reconfirm` is
  unchanged (the person's re-confirm stays the only write). Follow-ups for the item already arrive in
  `preview.follow_ups` (T4) and render as today. A constant `PROPOSED_CITATION` (`" · proposed: "`) beside `PROPOSED`.
- **Tests first** (checklist unit tests through `checklist_of`): a re-confirm proposal shows its line and rationale and
  starts on `leave`; toggling it to re-confirm sends the same `AcceptedReconfirm` as without a proposal; an amend shows its
  draft reference; a checklist with no proposal draws as before (`it__waiting__close_out_row_opens_its_checklist` keeps
  its bytes).

```context
crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs :: L35-130, Checklist::reconfirm, Checklist::lines, checklist_of, L480-560
crates/htui-orch/src/closeout.rs :: Preview, ProposedStatus
crates/htui/tests/it/waiting.rs :: L500-520
```

## Proposal-reader leak audit (S10, fact-check claims 24-28)
Every reader of `item_draft`, `requirement_draft`, `status_request` and `citation_proposal` rows, and what it does with a
coordinator's unaccepted proposal:

| Reader | Who sees it | Verdict |
|---|---|---|
| `DraftStore::follow_ups_for`, `item_citation_proposals` (new) | `Engine::close_out_preview` only | the checklist (allowed, D5, D6) |
| `DraftStore::item_pending_status_requests` | `close_out_preview` (`sweep.rs` 648) | the checklist's `(proposed)` choice (allowed) |
| `DraftStore::pending_drafts`, `pending_requirement_drafts`, `pending_status_requests` | `serve_waiting` (`store_worker.rs` 328-333), `state_cmd::answer_online` (217-226), `waiting_query` (T6) | the waiting list (allowed); the agent's read withholds the text (S8) |
| `DraftStore::draft`, `requirement_draft`, `status_request` | a person's accept or review form, reached from the waiting row | allowed (a person) |
| `DraftStore::requirement_drafts_touching` | the Workspaces tab's requirements sub-tab (MOD-118 D13) | a person's review list of pending requirement drafts, as for item-run drafts; no agent, prompt or index reads it |
| `DraftStore::run_drafts`, `run_requirement_drafts`, `run_status_requests` | `reads::whole_item` for `own_run` only (`reads.rs` 919, 972); `close_out_preview` for the item's own runs | a coordinator's rows are under its own run, which is never an item's run, and a coordinator scope's `own` is `None` (`item_id` is `None`): unaffected |
| `DraftStore::draft_of_item` | provenance of an accepted item | accepted drafts only: unaffected |
| close-out settlement (`close_out_on`, Mem `close_out`) | writes, reads pending rows of the item | decides them for the person (allowed) |
| `ReadStore` (items, queue, readiness, links, documents, notes, citations, checklist, waiting candidates), `CacheStore` and the cache refresh | prompt, scheduler, index, TUI lists | name none of the four tables or `for_item_id` (claim 24): unaffected; pinned by case 14 |
| vector/concept indexing (`vector_sync.rs`), memory capture, activity events | index, prompt | no statement names the tables (claim 24); `propose_*` writes no `activity_event` (claim 26) |
| MOD-136 M3's turn seed | the next turn's prompt | not built yet: M3 must seed only the owner's own turns' proposals, never another run's text (noted for M3) |
| `run_query` | the coordinator | items' runs and integration records: no proposal |

## Validation
```bash
cargo test -p htui-core --all-features --lib -- model:: store:: reads::
cargo test -p htui-core --all-features --test it -- draft_store:: mem_store::
cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(migrations|connect|pg_drafts|pg_conformance)::/)'
cargo test -p htui-worker --all-features --lib -- views::
cargo test -p htui-orch --all-features --lib -- tools:: closeout:: engine::tests::close_out::
cargo test -p htui-mcp --all-features
cargo test -p htui --features testkit --lib -- state_cmd:: ui:: app::
cargo test -p htui --features testkit --test it -- waiting:: backlog_runs::
(cd crates/htui-store && cargo sqlx prepare --check -- --all-targets --all-features)
cargo clippy --workspace --all-features -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh --only doc
```
The full gate is the maintainer's, on the host, at merge (item runs never run it).

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| A reader shows a coordinator's unaccepted proposal (R-ID-6) | Medium | Online-only rows, no `ReadStore` read (claim 24); case 14 compares every reader before and after planting; T7's MCP test; the agent's waiting read carries no proposal text |
| Accepting a targeted follow-up or a coordinator amend fails because a check still reads the run's item | Medium | S5 changes both `lock_pending`s and `revise_for_draft`; cases 5, 6 and 12 accept each kind end to end on both stores |
| Mem and Pg drift on the new cascades (`for_item_id`, the composite FK) | Medium | Cases 8 and 14 run on both; T1's migration test pins the Pg cascades |
| `WaitingDraft`'s field move misses a reader in another crate | Low | Claim 20 lists the 8 literals in 6 files; T1's checks compile core, store and worker; a reader found later joins T1 |
| The `Preview` field breaks htui while lane A is mid-way | Low | T4 owns all 4 literals (claim 11), htui included, and compiles htui in its check |
| Snapshot churn | Medium | Only `tools_list_per_scope_shape` moves (new keys; old keys byte-identical); waiting and checklist snapshots are predicted unchanged (claim 24); run each crate's full insta set in T6-T10 |
| The enqueue tool cannot start anything until M3 | Settled | S9: the seam is tested with a fake; M3 hosts implement it through their existing `Command::StartRun`; a queued manual run's claim path is claim 22 |
| Migration 0063 collides with a parallel branch | High | Renumber at `scripts/hr collect`; move the six Pending pins, the prose, `TABLES` and the migration count |
| The citation FK refuses a proposal on a tombstoned citation that the checklist still shows | Low | The FK names the row, tombstoned or not; S4 refuses a tombstoned citation by sentence before the insert (case 10) |

## Acceptance
- [ ] All tasks complete
- [ ] Validation passes
- [ ] Patterns mirrored, not reinvented
- [ ] Coordinator tools advertised only to coordinator scopes; `item_enqueue` only with a run starter and in `ASKING_TOOLS`
- [ ] Proposals reach the checklist and the waiting list and nothing else (case 14, T7)
- [ ] No cache migration; `uq_run_item_live` and M1's readers untouched; no turn hosting (M3); no link request (D3)

## Claims for the fact-check
1. The highest migration is `0062_coordinator_runs.sql`, so the new one is 0063; the highest cache migration is
   `0018_repo_kinds.sql` and none is added.
2. The migration-count pins are exactly: `Pending(62)`/`MigrationsPending(62)` at `connect.rs` 140, 241 and `migrations.rs`
   4911, 5012, 5021, 5044; "sixty-two" at `connect.rs` 141, 156, 157, 242 and `migrations.rs` 4912, 5013, 5022, 5045, 5197;
   `connect.rs` ~155; the version vector at `migrations.rs` ~179 (ending 62); `TABLES` (count 76 at ~222, two messages to
   ~280); `_sqlx_migrations` 62 at ~5194. No other test pins the count or `schema_version` 62.
3. `item_draft` (0050), `requirement_draft` (0058) and `status_request` (0059) are not mirrored, the cache refresh names
   none of them, and `it__connection__confirm.snap` (`crates/htui/tests/it/snapshots`) names only the count of mirrored
   tables (25), so neither it nor `MIRRORED_TABLES` moves.
4. `DraftStore`'s implementors are MemStore (`mem/draft.rs` 39), PgStore (`pg/draft.rs` 251) and Writer (`writer.rs` 2646)
   only; every other `WorkerStore` implementor (Mem `worker.rs` 1138, `htui-store/src/worker.rs` 131 and 958, and any spy in
   htui-agent) gets `DraftStore` from one of those three, so adding trait methods touches no other file.
5. `step_scope` (Pg `links_commands.rs` 1362, Mem `landing.rs` 1096) answers run, item and project but no kind, so the
   coordinator check reads `run.kind` separately.
6. Pg `pending_drafts` (`pg/draft.rs` ~386-414) and Mem `State::pending_drafts` (~834) drop a draft of an item-less run
   through the inner join on `item`; `requirement_draft::pending` and Mem's twin join the same way.
7. Pg `lock_pending` (`pg/draft.rs` 40, `pg/requirement_draft.rs` ~200-228) reads `r.item_id`; `accept_draft` skips the
   `origin` link when it is `None`; `close_out_with_follow_ups_once` refuses `proposing != Some(item)` with
   `follow_up_of_another_item`.
8. Close-out settles status requests in Pg `close_out_on` (`pg/write/landing.rs` ~1368) and Mem `State::close_out`
   (`mem/landing.rs` ~843), and both `close_out_accepted` and `close_out_with_follow_ups` reach them.
9. Mem `revise_for_draft` (~672-690) and Pg's accept require the proposing run's item as the deciding item; `new` and
   `split` accepts read no proposing item (else a coordinator's `new` needs a `for` item too, and T2 refuses it).
10. `Engine::close_out_preview` is `sweep.rs` 640-684 and `Engine::follow_ups` 691-738; `Engine::close_out`
    (`commands.rs` 1841) validates no draft itself.
11. `closeout::Preview` full literals are exactly 4: `closeout.rs` 162, 1325, 1427; `checklist.rs` 541 (`sweep.rs` 650,
    `checklist.rs` 927 and `runs.rs`' eight use `..`). (Amended: `backlog/mod.rs` 313 and `tests/input.rs` are `BacklogTab`.)
12. `ASKING_TOOLS` is `[&str; 4]` at `tools.rs` 175, read only by `pre_approve` and three tests (779, 870, 885).
13. `HostCaps` is built at `host.rs` ~361 and `command_async.rs` ~769 only.
14. `Session { .. }` is built at `host.rs` ~356 and `command_async.rs` ~743 only.
15. htui-mcp depends on htui-core, htui-agent and htui-orch, never htui-worker or htui-store (B-1), so the waiting classifier
    in `htui_worker::waiting` is out of its reach and S8's read is built from `WorkerStore` reads.
16. `WorkerStore` offers `items` (with `latest_run_status` and `latest_run_landing`), `runs`, `integrations`,
    `repos_with_archived`, `read_reach`, `item_requirements` and, through `DraftStore`, the pending reads, so T6 adds no
    store method.
17. `RevealTarget::Draft`'s `item` is read by no tab (`BacklogTab::reveal` matches `Draft { draft, .. }`); its literals are
    `action.rs` ~344, `waiting_list.rs` 163 and ~1047, `backlog/tests/writes.rs` ~1069.
18. The tools/list snapshots are `htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap` and
    `it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`; only the first moves.
19. `NewDraft` (16 struct literals, 12 files) and `NewStatusRequest` (24 struct literals, 9 files) are untouched by this plan.
20. `WaitingDraft` literals are 12 in `model/waiting.rs`, `draft/conformance.rs`, `draft/requirement_conformance.rs`,
    `mem/draft.rs`, `pg/draft.rs`, `pg/requirement_draft.rs`, `views.rs`, and its `item`/`item_key`/`key_prefix`/
    `key_number` are read only in those files.
21. The draft conformance lists are `DRAFT_CASES` (13), `REQUIREMENT_DRAFT_CASES` (22), `STATUS_REQUEST_CASES` (10), pinned in
    `htui-core/tests/it/draft_store.rs`, `mem/draft.rs` (~1188) and `htui-store/tests/it/pg_drafts.rs`; `CASES` (and its pins in
    `mem_store.rs`, `pg_conformance.rs`) does not include them.
22. `Engine::enqueue`/`enqueue_on` are `pub` (`commands.rs` ~40-70) and run every deterministic start check; a queued
    manual run is claimed by its driver box (the worker's `start_run` or its sweep) (relevant to M3's starters).
23. `item_requirement`'s primary key is `(item_id, requirement_id, kind)` (0006), so the composite FK of S1 is valid, and
    a live citation has `deleted_at IS NULL`.
24. No `ReadStore`, `CacheStore`, cache refresh, `vector_sync`, prompt or memory statement names `item_draft`,
    `requirement_draft`, `status_request` or `citation_proposal`; the waiting overlay, `it__waiting__*`,
    `htui__state_cmd__tests__waiting_online` and `it__state_cli_pg__waiting_project_htui` snapshots plant no coordinator
    draft.
25. `reads::whole_item` lists drafts, requirement drafts and status requests of `own_run` only (`reads.rs` ~919, ~972), and
    `item_read` sets `own_run` only when the item is the scope's.
26. No trigger or store write emits an `activity_event` for a draft, a status request or a proposal.
27. `reconfirm_saw_another_version` is `traits.rs` ~5667 and is `pub`.
28. `ItemState::of_landing` and `ItemSummary::state` (`model/item.rs` 74-110, 343) give the state words S8 uses.
29. A coordinator scope's `workspace_id` is `owner.workspace()` when M3 builds it; T6-T8 tests set it so.
30. Task independence (file sets): T2 and T3 share files only with each other and T1; T4 shares `checklist.rs` only with T10
    (its successor) and nothing with T2/T3 but their API; T5 owns `htui-orch/src/tools.rs` alone; T6, T7, T8 share
    `tools/mod.rs`, `box_profile.rs`, the snapshot and `tools_coordinator.rs` only among themselves, in order; T9 shares
    `views.rs` only with T1. Lane A (T2, T3, T4, T10), lane B (T5, T6, T7, T8) and lane C (T9) intersect in no file.
31. A coordinator turn minted by `start_coordinator_run` holds no lease, so `StepFence::Unleased` passes `step_scope`
    (`lease_owner IS NULL` equals `fence.owner()`), as for a chat.
32. `docs/htui-cli.md` lines ~196, ~250, ~279 describe `coordinator_rows` as a turn's permission requests only.
33. `Engine::close_out_preview`'s callers already box it (the worker's `run_request` arm), so T4 adds no new engine future
    to box (ANA-36 rule 15, `htui-orch` stack headroom).
34. `htui-mcp/tests/it/main.rs` declares the test modules (`mod tools_draft;` …), so `tools_coordinator` is added there.
35. The `citation_proposal` CHECK and S2's `CitationAction::ALL` agree; the `check_enum` helper is `model/mod.rs` ~364.

## Verified claims (fact-check, 2026-11-27, three sonnet agents)

| # | claim | verdict | evidence |
|---|---|---|---|
| 1 | Next migration 0063, cache stays 0018 | TRUE | 62 files 0001-0062; cache_migrations last 0018 |
| 2 | Migration-count pins | TRUE | 6 Pending(62) sites, 9 "sixty-two", connect.rs 155, vec at 179, TABLES 76 (226-227), `_sqlx_migrations` 5196; also prose "76" at migrations.rs 25, 258 if a table is added |
| 3 | Draft tables not mirrored; connection__confirm unmoved | TRUE | MIRRORED_TABLES [_;25] cache/mod.rs 59-85; snapshot names only the count |
| 4 | DraftStore implementors Mem/Pg/Writer only | TRUE | mem/draft.rs 39, pg/draft.rs 251, writer.rs 2646; no spy implements it |
| 5 | step_scope answers no kind | TRUE | links_commands.rs 1362-1392; Mem landing.rs 1096 |
| 6 | Pending draft reads drop item-less runs | TRUE | JOIN item at pg/draft.rs ~410; requirement_draft.rs pending; Mem `run.item_id?` |
| 7 | lock_pending reads r.item_id; origin skipped on None; follow_up_of_another_item | TRUE | pg/draft.rs 40-67, 456-490, ~181; Mem 377 |
| 8 | Close-out settles status requests in both stores | TRUE | pg/write/landing.rs 1370; mem/landing.rs ~843 |
| 9 | Only amend/withdraw read the proposing item | TRUE | Mem revise_for_draft 676-738; Pg 628-693 |
| 10 | close_out_preview / follow_ups locations | TRUE | sweep.rs 640-684, 691-738; commands.rs 1841 |
| 11 | Preview literals are 8 | FALSE → amended | 4 full literals (closeout.rs 162, 1325, 1427; checklist.rs 541); backlog/mod.rs and tests/input.rs dropped from T4 |
| 12 | ASKING_TOOLS [&str;4], 1 reader + 3 tests | TRUE | tools.rs 175, 210, 848, 872, 886 |
| 13 | HostCaps built at 2 sites | TRUE | host.rs 361, command_async.rs 769 |
| 14 | Session built at 2 sites | TRUE | host.rs 356, command_async.rs 743 |
| 15 | htui-mcp deps exclude worker/store | TRUE | Cargo.toml [dependencies] core, agent, orch; store dev-only |
| 16 | WorkerStore offers every S8 read | TRUE | store/worker.rs 190; ItemSummary latest_run_status/landing |
| 17 | RevealTarget::Draft.item unread; 4 literals | TRUE | action.rs 344, waiting_list.rs 163, 1047, writes.rs 1069 |
| 18 | Two tools/list snapshots; only the first moves | TRUE | box_profile per-scope snapshot additive; tools_search pins a fresh chat |
| 19 | NewDraft/NewStatusRequest untouched (counts) | PARTIAL → amended | untouched holds; 16 and 24 struct literals |
| 20 | WaitingDraft literals 12 in 7 files | PARTIAL → amended | 8 struct literals in 6 files (sites listed in T1) |
| 21 | Draft conformance lists 13/22/10 and pins | TRUE | pins in draft_store.rs, mem/draft.rs 1188, pg_drafts.rs 157/824/1759; CASES excludes them |
| 22 | Engine::enqueue(_on) pub with all start checks | TRUE | commands.rs 40, 67, enqueue_with 123-267 |
| 23 | item_requirement PK (item_id, requirement_id, kind) | TRUE | 0006_requirements.sql 115-124 |
| 24 | No reader outside checklist/waiting names the tables | TRUE | only pg/draft, requirement_draft, status_request, landing.rs 1370; snapshots hold no coordinator draft |
| 25 | whole_item lists own_run proposals only | TRUE | reads.rs 911-919; item_read.rs ~76 |
| 26 | No activity_event for drafts/proposals | TRUE | 0036 triggers on run_step, run, item, step_permission only |
| 27 | reconfirm_saw_another_version pub at traits.rs ~5667 | TRUE | traits.rs 5667 |
| 28 | ItemState::of_landing, ItemSummary::state | TRUE | model/item.rs 74-110, 343 |
| 29 | Coordinator scope workspace_id = owner.workspace() | TRUE (T6 helper note added) | M1 mint stores it; T6 helper now says it sets it |
| 30 | Task independence: lanes A/B/C share no file | TRUE | pairwise intersections empty; shares only on Depends-on edges |
| 31 | Unleased fence passes step_scope for a turn | TRUE | no lease_owner on mint; links_commands.rs 1385; mem/items.rs 1021 |
| 32 | htui-cli.md lines ~196, ~250, ~279 | PARTIAL → amended | wording at 279, 289, 290; state_cmd.rs 1036-1046 doc comments too |
| 33 | close_out_preview callers already box it | FALSE → amended | runtime.rs 3742 awaits unboxed; T4 boxes its new reads |
| 34 | htui-mcp tests/it/main.rs declares modules | TRUE | 12 mod lines |
| 35 | citation_proposal CHECK agrees with CitationAction::ALL | TRUE | plan-internal; check_enum model/mod.rs 364 |
