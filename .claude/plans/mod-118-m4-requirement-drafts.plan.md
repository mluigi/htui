# Plan: MOD-118 M4 — Agent drafts of requirements

**Item**: MOD-118 — Requirements in Workspaces: nesting, splits, graph
**Source PRD**: `.claude/prds/mod-118-requirements-in-workspaces.prd.md`
**Selected Milestone**: 4 — Agent drafts
**Routing**: routed as PRD by `/handoff-run` (C2, C3, C4); PRD gate answered (Q1-Q2, 2026-11-19); CONFIRM waived.
Sandbox run `hr/MOD-118`, plan written at `45071426` while M1's lane commits on the same checkout (M1 T1 landed).
**Requirements**: `R-ENT-14` (text changes only by human action; agents propose drafts), `R-ENT-15` (an agent may
propose further splits; amending or withdrawing is a requirement draft), `R-ID-6` (no prompt, read, status or cache
reads unaccepted model text), `R-MCP-2` (agent write tools), `R-TUI-11` (the waiting-on-you list)
**Design input**: ANA-36 §5 #15 (`requirement_propose`: run-owned draft, `amend_requirement` stays forbidden to
agents), §7.2 MOD-118 row (validate inside the write tool, typed refusals as `plan_submit`), MOD-112 M5 (item drafts:
`item_draft`, `DraftStore`, D8 no `ReadStore` read names a draft), MOD-135 M2/M3 (accept path, lock order), MOD-149
(refusal order, reach rules)
**Builds on M1** (`.claude/plans/mod-118-m1-requirements-subtab.plan.md`): the Workspaces requirements sub-tab,
`RequirementsSnapshot` widened (D1), `RequirementsView`, `tree::Row`, D9 jumps, D10 cursor strings, D11 key stack,
D13 reveal routing (`RevealKind::Requirement` → Workspaces). **Not on M2 or M3** (D14, OQ1).
**Complexity**: Large (migration `0053`, two tables; seven `DraftStore` methods on three implementors; a new MCP
tool; a new waiting reason and reveal target with their exhaustive matches across htui-worker and htui; a review
form in the sub-tab; about twelve `.sqlx` entries)
**Status**: DRAFT — every claim in "Verified claims" is `unverified` until the fact-check stage.

## Summary

Today an agent that wants a requirement changed edits `REQUIREMENTS.md` (ANA-36 §5 #15: `R-AGT-8`). M4 gives step
agents `requirement_propose`: **new** (under a scope — the workspace's `W-` scope row or a project — optionally
refining a requirement), **amend** (body, rationale, priority of an existing requirement, against its version),
**withdraw**, and **split** (new project requirements refining an existing `W-`). The tool validates inside itself and
answers typed refusals; what it stores is a **requirement draft**, in its own online-only table behind the
`DraftStore` seam, numbered in the same `draft:<n>` space as item drafts. Until a person decides, nothing but the
proposing run (through `item_read`) and persons see it: no prompt, `requirement_read`/`requirement_query`, coverage,
status or mirror reads it. A person sees each pending draft as a `draft` row on the waiting-on-you list (and in
`htui waiting --json`) and as a draft row in the requirements sub-tab; `Enter` opens a review form prefilled with the
draft; `ctrl-s` accepts — the mint, amend (CAS on the draft's version, the proposing run's item as deciding item),
withdraw or all of a split's mints in one transaction — and the configurable reject key (`ctrl-r`, the item drafts'
act) rejects.

## Shared decisions

- **D1 — Storage: a sibling table, not a widened `item_draft` (PRD open question, settled).** Two new online-only
  tables in `crates/htui-store/migrations/0053_requirement_drafts.sql`, behind `DraftStore`. Reasons: (1) every
  item-draft read would need a kind filter, and a missed one is harmful, not cosmetic: MOD-135's close-out reads
  `run_drafts` and **mints an item** from each pending draft it accepts, `item_read`'s `drafts` and `draft_of_item`
  are item-shaped, and `pending_drafts` feeds the item form; (2) the shapes share only the decision columns:
  `item_draft`'s `title NOT NULL` with a non-blank CHECK and `kind_id` mean nothing for a requirement, while a
  requirement draft needs an op, a target, a base version and, for a split, N parts, which needs a child table
  anyway; (3) both CHECK sets stay exact instead of becoming `op`-conditional over twenty nullable columns. What the
  two kinds share is put where it is cheap to share: the `draft:<n>` number space (D2), `DraftId`/`DraftRef`/
  `DraftStatus`, the decision columns' meaning and CHECKs, the refusal style, and the trait. DDL (probed on PG 18 over
  migrations `0001..0052`, D1 probe in "Verified claims"):
  ```sql
  CREATE TABLE requirement_draft (
      id              UUID PRIMARY KEY,
      number          BIGINT NOT NULL UNIQUE DEFAULT nextval('item_draft_number_seq'),  -- D2
      op              TEXT NOT NULL,
      project_id      UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,  -- the owner it changes
      target_id       UUID REFERENCES requirement(id) ON DELETE CASCADE,  -- amend/withdraw: it; split: the W- parent; new: refines
      base_version    INT,
      body            TEXT,       -- amend only: NULL leaves the column as it is
      rationale       TEXT,
      priority        TEXT,
      why             TEXT NOT NULL,
      run_id          UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE,
      step_id         UUID REFERENCES run_step(id) ON DELETE CASCADE,
      status          TEXT NOT NULL DEFAULT 'pending',
      applied_version INT,        -- amend/withdraw: the version the accept wrote
      decided_by      UUID REFERENCES app_user(id),
      decided_at      TIMESTAMPTZ,
      reason          TEXT,
      created_at      TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
      CONSTRAINT chk_requirement_draft_op CHECK (op IN ('new', 'amend', 'withdraw', 'split')),
      CONSTRAINT chk_requirement_draft_shape CHECK (
          (op = 'new'      AND base_version IS NULL AND num_nonnulls(body, rationale, priority) = 0)
       OR (op = 'amend'    AND target_id IS NOT NULL AND base_version IS NOT NULL
                           AND num_nonnulls(body, rationale, priority) >= 1)
       OR (op = 'withdraw' AND target_id IS NOT NULL AND base_version IS NOT NULL
                           AND num_nonnulls(body, rationale, priority) = 0)
       OR (op = 'split'    AND target_id IS NOT NULL AND base_version IS NULL
                           AND num_nonnulls(body, rationale, priority) = 0)),
      CONSTRAINT chk_requirement_draft_priority  CHECK (priority IS NULL OR priority IN ('must', 'later')),
      CONSTRAINT chk_requirement_draft_body      CHECK (body IS NULL OR (btrim(body) <> '' AND octet_length(body) <= 16384)),
      CONSTRAINT chk_requirement_draft_rationale CHECK (rationale IS NULL OR octet_length(rationale) <= 16384),
      CONSTRAINT chk_requirement_draft_why       CHECK (btrim(why) <> '' AND octet_length(why) <= 2048),
      CONSTRAINT chk_requirement_draft_status    CHECK (status IN ('pending', 'accepted', 'rejected')),
      CONSTRAINT chk_requirement_draft_decided   CHECK ((status = 'pending') = (decided_at IS NULL)
                                                    AND (status = 'pending') = (decided_by IS NULL)),
      CONSTRAINT chk_requirement_draft_applied   CHECK (applied_version IS NULL
                                                    OR (status = 'accepted' AND op IN ('amend', 'withdraw'))),
      CONSTRAINT chk_requirement_draft_reason    CHECK (reason IS NULL
                                                    OR (status = 'rejected' AND octet_length(reason) <= 1024))
  );
  CREATE INDEX idx_requirement_draft_run     ON requirement_draft (run_id, number);
  CREATE INDEX idx_requirement_draft_pending ON requirement_draft (run_id) WHERE status = 'pending';
  CREATE INDEX idx_requirement_draft_step    ON requirement_draft (step_id);
  CREATE INDEX idx_requirement_draft_project ON requirement_draft (project_id);
  CREATE INDEX idx_requirement_draft_target  ON requirement_draft (target_id);

  CREATE TABLE requirement_draft_part (   -- new: exactly one; split: 1..=8; amend, withdraw: none (store-checked)
      draft_id   UUID NOT NULL REFERENCES requirement_draft(id) ON DELETE CASCADE,
      position   SMALLINT NOT NULL,
      area_id    UUID NOT NULL REFERENCES requirement_area(id) ON DELETE CASCADE,  -- its project is the part's
      body       TEXT NOT NULL,
      rationale  TEXT NOT NULL DEFAULT '',
      priority   TEXT NOT NULL DEFAULT 'must',
      minted_id  UUID REFERENCES requirement(id) ON DELETE SET NULL,  -- set by the accept
      PRIMARY KEY (draft_id, position),
      CONSTRAINT chk_requirement_draft_part_position  CHECK (position BETWEEN 0 AND 7),
      CONSTRAINT chk_requirement_draft_part_body      CHECK (btrim(body) <> '' AND octet_length(body) <= 16384),
      CONSTRAINT chk_requirement_draft_part_rationale CHECK (octet_length(rationale) <= 16384),
      CONSTRAINT chk_requirement_draft_part_priority  CHECK (priority IN ('must', 'later'))
  );
  CREATE INDEX idx_requirement_draft_part_area ON requirement_draft_part (area_id);
  CREATE UNIQUE INDEX uq_requirement_draft_part_minted ON requirement_draft_part (minted_id) WHERE minted_id IS NOT NULL;
  ```
  Header comment as `0050`'s (purpose, cascades, "Not mirrored", forward-only `R-STO-5`), `COMMENT ON TABLE` ending
  "Not mirrored." and one `COMMENT ON COLUMN … 'MOD-118 M4 D1: …'` per column. Not mirrored: `MIRRORED_TABLES` and the
  cache migrations are unchanged, so the `connection__confirm` snapshot does not move; `cache_meta.schema_version`
  follows `PgStore::schema_version()` (53), so each box rebuilds its mirror once. Part counts per op are a cross-table
  rule, enforced by both stores at propose and pinned by a conformance case.
- **D2 — One `draft:<n>` space; `DraftId`/`DraftRef` reused.** `requirement_draft.number` takes
  `nextval('item_draft_number_seq')`, the identity sequence of `item_draft.number` (probed: an item draft, a
  requirement draft, an item draft number 1, 2, 3), so `draft:<n>` names exactly one draft of either kind, as ANA-36
  §7.2's reference rule wants; a document citing `draft:12` is never ambiguous. Row ids are `DraftId` (UUIDv7, its
  doc at `model/ids.rs:146` widens to "`item_draft.id` or `requirement_draft.id`"), so `DraftRef`, `DraftStatus`,
  `draft_decided` and `WaitingRowDoc.draft_id` serve both. MemStore numbers both from `State.draft_numbers`
  (`mem.rs:540`). A refused insert may burn a number (probed: gaps); numbers are unique, never reused, not dense.
- **D3 — Model** (`crates/htui-core/src/model/requirement_draft.rs`, new; re-exported from `model/mod.rs`; `Debug`
  hand-written, lengths only, as `Draft`'s review R1 L3):
  ```rust
  str_enum!(RequirementDraftOp { New => "new", Amend => "amend", Withdraw => "withdraw", Split => "split" });
  pub const REQUIREMENT_DRAFTS_PER_RUN: usize = 20;      // own cap, own advisory key (D5)
  pub const REQUIREMENT_DRAFT_PARTS_MAX: usize = 8;
  pub const REQUIREMENT_DRAFT_TEXT_MAX: usize = 16 * 1024;   // body, rationale
  pub const REQUIREMENT_DRAFT_WHY_MAX: usize = 2048;
  pub struct RequirementDraftPart { pub position: i16, pub area_id: RequirementAreaId, pub project_id: ProjectId,
      pub area_code: String, pub body: String, pub rationale: String, pub priority: Priority,
      pub minted_id: Option<RequirementId> }
  pub struct RequirementDraft { pub id: DraftId, pub number: i64, pub op: RequirementDraftOp,
      pub project_id: ProjectId, pub target_id: Option<RequirementId>, pub base_version: Option<i32>,
      pub body: Option<String>, pub rationale: Option<String>, pub priority: Option<Priority>, pub why: String,
      pub parts: Vec<RequirementDraftPart>, pub run_id: RunId, pub step_id: Option<StepId>,
      pub status: DraftStatus, pub applied_version: Option<i32>, pub decided_by: Option<UserId>,
      pub decided_at: Option<DateTime<Utc>>, pub reason: Option<String>, pub created_at: DateTime<Utc> }
  impl RequirementDraft { pub const fn reference(&self) -> DraftRef; }
  pub struct NewRequirementDraftPart { pub area_id: RequirementAreaId, pub body: String, pub rationale: String,
      pub priority: Priority }
  pub struct NewRequirementDraft { pub id: DraftId, pub op: RequirementDraftOp, pub project_id: ProjectId,
      pub target_id: Option<RequirementId>, pub base_version: Option<i32>, pub body: Option<String>,
      pub rationale: Option<String>, pub priority: Option<Priority>, pub why: String,
      pub parts: Vec<NewRequirementDraftPart>, pub step: StepId }
  /// The text a person accepts: one per part (new, split) in position order, one for an amend, none for a withdraw.
  pub struct RequirementDraftText { pub body: String, pub rationale: String, pub priority: Priority }
  pub struct AcceptRequirementDraft { pub draft: DraftId, pub decided_by: UserId, pub box_id: Option<BoxId>,
      pub texts: Vec<RequirementDraftText> }
  pub struct AcceptedRequirementDraft { pub draft: RequirementDraft, pub minted: Vec<Requirement>,
      pub revised: Option<Requirement> }
  ```
  `model/waiting.rs`: `WaitingDraft` gains `pub subject: DraftSubject` (appended), with
  `pub enum DraftSubject { Item, Requirement { op: RequirementDraftOp, place: String } }` (`place`: the target key, or
  for an unrefined `new` its part's area code). For a requirement row `target_slug` is the owner's slug,
  `kind_prefix` `None`, `title` the first line of `why` (cut at 256 bytes on a char boundary). The five
  `WaitingDraft { .. }` literals (draft conformance `:746`, `mem/draft.rs:336`, `pg/draft.rs:418`, `views.rs:3322`)
  gain `subject: DraftSubject::Item`.
- **D4 — `DraftStore` grows seven methods** (`crates/htui-core/src/store/draft.rs`; implementors MemStore,
  PgStore, `Writer` — the only three):
  ```rust
  fn propose_requirement_draft(&self, fence: StepFence, new: NewRequirementDraft) -> impl Future<Output = Result<RequirementDraft>> + Send;
  fn run_requirement_drafts(&self, run: RunId) -> impl Future<Output = Result<Vec<RequirementDraft>>> + Send;
  fn requirement_draft(&self, id: DraftId) -> impl Future<Output = Result<Option<RequirementDraft>>> + Send;
  /// Pending, with a step, proposing item's project in `scope` (as `pending_drafts`), subject `Requirement`.
  fn pending_requirement_drafts(&self, scope: &Scope) -> impl Future<Output = Result<Vec<WaitingDraft>>> + Send;
  /// Pending drafts whose `project_id`, or any part's project, is in `projects`, by number (the sub-tab, D13).
  fn requirement_drafts_touching(&self, projects: &[ProjectId]) -> impl Future<Output = Result<Vec<RequirementDraft>>> + Send;
  fn accept_requirement_draft(&self, accept: AcceptRequirementDraft) -> impl Future<Output = Result<AcceptedRequirementDraft>> + Send;
  fn reject_requirement_draft(&self, id: DraftId, by: UserId, reason: Option<String>) -> impl Future<Output = Result<RequirementDraft>> + Send;
  ```
  `pending_drafts` stays item-only (its doc says so); the two waiting callers concatenate (D11). Refusal texts
  (`pub fn`s beside the item ones, shared by both stores): `requirement_draft_cap_reached()` ("this run has proposed
  20 requirement drafts, the most a run may"); `requirement_draft_shape(op: RequirementDraftOp, what: &str)`
  ("a split draft needs 1 to 8 parts", …); `requirement_draft_stale(draft: DraftRef, key: &str, base: i32, head:
  i32)` ("W-PLT-1 is at version 3; draft:9 was proposed against version 2"); `requirement_draft_texts(draft: DraftRef,
  wanted: usize, got: usize)`; `requirement_draft_why_refusal(&str) -> Option<String>` and
  `requirement_draft_text_refusal(field: &str, &str) -> Option<String>` (blank, NUL, over the cap). Decided:
  `draft_decided`. Missing: `NotFound { entity: "requirement_draft" }`.
- **D5 — The store's propose checks (the backstop; the tool's typed refusals come first, D6).** In order: step and
  fence (`step_scope`) → `Fenced`/`NotFound run_step`; the run has an item (`draft_needs_an_item_run`); the shape
  (op vs target/base/fields; part count: new 1, split 1..=8, amend/withdraw 0) → `requirement_draft_shape`; texts
  (why, body, rationale per field and part); every part's area exists, and for `new` lies in `project_id`, for
  `split` in a project that is not a scope row; then, under `advisory_xact_lock("requirement_draft:<run>")`, fewer
  than 20 requirement drafts of the run of any status. The store does **not** re-derive reach, staleness or MOD-149's
  refines rules (MOD-112 D5's precedent): the accept re-runs the real mint/amend, which refuse, and a person decides.
- **D6 — `requirement_propose`, the 21st tool** (`crates/htui-mcp/src/tools/requirement_propose.rs`, appended after
  `item_create`; advertised `|scope, _| scope.item_id.is_some()` as `item_create`; not in `ASKING_TOOLS`: pre-approved,
  a person decides the draft; boxed dispatch arm). Args (`deny_unknown_fields`, `#[schemars(description)]` on every
  field, plain `//` comments): `kind` ("new"|"amend"|"withdraw"|"split"), `why` (required), `key?`, `version?`,
  `scope?` (a reach slug, `@ws` for the workspace; default the run's project), `area?`, `refines?`, `body?`,
  `rationale?`, `priority?` ("must"|"later"), `parts?` (`[{project, area, body, rationale?, priority?}]`). Description:
  "Proposes a requirement change — new, amend, withdraw or split — as a draft a person accepts or rejects; answers
  the draft's `draft:<n>` reference. Read the requirement with requirement_read first: amend and withdraw name its
  version." The validation lives in htui-core so MOD-136's coordinator shares it:
  `htui_core::reads::requirement_propose::proposal<S: WorkerStore>(store, reach, ask: Proposal) ->
  Result<NewRequirementDraft, ProposeRefusal>` (`ProposeRefusal { Invalid, OutOfScope, Refused, Store }`, `Display`
  with the prefixes `invalid arguments: `, `out of scope: `, `refused: `). **Refusal order, each one sentence, pinned
  by name in T3:**
  1. arguments: serde (`invalid arguments: <serde>`); `kind` not one of four; a field the kind does not take
     (`invalid arguments: withdraw does not take body`); a missing one (`amend needs key and version`); amend with
     none of body/rationale/priority; split parts not 1..=8; `priority` not must/later.
  2. empty text: `why`, a new/split body, an amend body given blank → `invalid arguments: <field> is empty`
     (`parts[1].body`).
  3. scrub every text, fail closed (`tools::scrubbed`), then caps: `refused: body is N bytes, the limit is 16384`
     (`why` 2048).
  4. reach: `read_reach(scope.project_id, scope.workspace_id)`; `scope`/part `project` not in it → `out of scope:
     project X is not in this workspace` (item_create's text); `key`/`refines` through
     `reads::requirement::resolve_requirement` (its two refusals unchanged: not a key; not a requirement of this
     workspace).
  5. area: `invalid arguments: agy has no area XYZ; its areas: DRV` (`; it has no areas yet` when none). A `new` with
     `refines` in the same owner and no `area` takes the parent's area.
  6. withdrawn: target, `refines` or split parent withdrawn → `refused: requirement W-PLT-1 is withdrawn`
     (`requirement_withdrawn`).
  7. stale: amend/withdraw `version` ≠ head → `refused: W-PLT-1 is at version 3, not 2: read it again`.
  8. refines rules (MOD-149, in its order): a split parent that is not a workspace requirement → `invalid
     arguments: split refines a workspace requirement; R-API-1 is a project's`; a split part in a scope row, or in a
     project outside the parent's workspace, or a `new` refining across owners outside reach → `refused:` +
     `requirement_refines_outside_reach(parent key)`; a nested `new` in another area → `refused:` +
     `requirement_child_area(..)`.
  9. the store's own (D5): cap, fence (`fenced: lease lost`), through `store_error`.
  Answer: `{"draft": "draft:9", "draft_id", "kind", "status": "pending", "scope": "<slug>", "key"?: "W-PLT-1",
  "version"?: 2, "parts"?: [{"project", "area"}]}`.
- **D7 — Accept: exactly the draft's operation, one transaction.** The operation, target, parent and base version
  are fixed; the person may edit the text (`R-ID-6`: "a draft a person accepts or edits"), and an unedited accept
  writes exactly the draft's text (amend: the head's fields overlaid with the draft's changed ones). The draft keeps
  what the agent proposed. Per op: **new** → one mint (`refines_id = target_id`); **split** → one mint per part in
  position order, each `refines_id = target_id`, k parts → k rows or none; **amend** → the CAS revise at
  `base_version` with `amended_by` = the proposing run's item (its `amends` citation), reason `amended`;
  **withdraw** → the CAS revise to `withdrawn`, `withdrawn_by` = the proposing item, reason `withdrawn`. Every new row
  and revision is authored by `decided_by` from `box_id`. Then the draft is marked `accepted` (`decided_by`,
  `decided_at`, `applied_version` for amend/withdraw, each part's `minted_id`). Refusals, before any write: unknown
  (`NotFound requirement_draft`), decided (`draft_decided`), `texts` count (`requirement_draft_texts`), each text
  (D4 refusers), then the operation's own refusals in MOD-149's/the amend's order; a `Diverged` CAS is
  `Constraint(requirement_draft_stale(..))`, never an `Ok`. A refused accept writes nothing: no row, no counter, no
  revision, no citation, no mark.
  **Pg**: `BEGIN`; the draft `FOR UPDATE OF d` joined to its run (`lock_pending`'s shape, new SQL for the new table);
  then the operation through helpers extracted with **byte-identical SQL** (their `.sqlx` entries reused):
  `pg/write.rs` `mint_in(conn, area, new) -> Result<Requirement>` (the name M3's plan D2 gives the same extraction) from `mint_requirement`
  (`:13484-13665`; the method becomes begin → helper → commit) and `revise_in(conn, id, expected, edit)`
  from `revise_requirement` (`:2261-2406`); the mark; `COMMIT`. **Lock order:** the requirement rows (parent
  `FOR SHARE` in the mint, target `FOR UPDATE` in the revise) are taken **before** the proposing item's lock, which
  only the `amends`/`withdraws` citation insert takes (its FK); never `key_share_item` first as `accept_draft` does.
  That is MOD-135 M2's order ("requirement locks taken before the item, against an amend by the same item"), so a
  close-out of the proposing item cannot cycle with this accept. **Mem**: one `self.write` closure; every refusal
  decided before the first write: `State::check_requirement_mint(&self, area, &new) -> Result<()>` is extracted
  from `State::mint_requirement`'s refusal half (`mem.rs:10974-11023`; `mint_requirement` calls it first, behaviour
  unchanged) and run for every part, the CAS read before the revise.
- **D8 — Reject.** `reject_requirement_draft(id, by, reason)`: pending → `rejected` (reason trimmed, `None` when
  blank, `draft_reason_refusal`), else `draft_decided`. The TUI sends no reason (as item drafts). A rejected draft
  stays in its run's `run_requirement_drafts`.
- **D9 — Who reads a requirement draft (`R-ID-6`).** Exactly: `run_requirement_drafts` (the proposing run's own
  sessions, `item_read`, D10), `requirement_draft`, `pending_requirement_drafts`, `requirement_drafts_touching`
  (persons: the review form, the waiting list, `htui waiting`, the sub-tab). No `ReadStore` read, no mirror, no index,
  no prompt section, no coverage (`requirement_coverage_state`, M1's `CoverageState::of_set`), no
  `requirement_versions`, no `requirement_query`/`requirement_read` and no status move reads either table; a pending
  draft is not a requirement. Pinned by a conformance case (T1) and an MCP test (T3).
- **D10 — The proposing run sees its own drafts.** `ItemView` (`reads.rs:121`) gains, appended,
  `requirement_drafts: Vec<RequirementDraftView>` (`skip_serializing_if = "Vec::is_empty"`) and
  `requirement_drafts_truncated: bool`, filled by `item_read_for` only when `own_run` is `Some` (MOD-112 D10's rule):
  `{"draft": "draft:9", "kind", "scope", "key"?, "version"?, "status", "keys"? (minted keys once accepted),
  "version_written"? (amend/withdraw), "reason"?, "author"}`; `why`, not the body, is shown (the agent wrote both).
  Shed before `drafts` when over `READ_BUDGET`.
- **D11 — The waiting list.** `WaitingReason::RequirementDraft(DraftRef)`, **declared last** (after `Draft`),
  `label()` → `"draft"`; excluded from `working` beside `Draft(_)` (`views.rs:1234`). `views::waiting` builds its
  row exactly as a `Draft` row (proposing item and step), choosing the reason by `d.subject`; `draft_text` words a
  requirement row `draft:9 · @platform · amend W-PLT-1 · <why's first line>` (`new in DRV`, `split W-PLT-1 into 2`).
  The two production callers concatenate `pending_drafts` and `pending_requirement_drafts` (both through
  `drafts_or_none`): `store_worker.rs:3031-3036` (`serve_waiting`) and `state_cmd.rs:215`. `htui waiting --json`:
  `ReasonDoc::Draft` for both (`reason: "draft"`, `draft`, `draft_id` as today), plus
  `draft_of: Option<&'static str>` = `"requirement"`, skipped when `None` (item rows' bytes unchanged;
  `docs/htui-cli.md` documents it; a new field does not bump `version`). The overlay's `shown_text` appends
  ` - <key>: accept or reject` to both.
- **D12 — The reveal.** `RevealTarget::RequirementDraft { draft: DraftRef, key: String }` (`key` = `draft:9`);
  `kind()` → `RevealKind::Requirement` (so M1 D13 routes it to Workspaces). The waiting list's `enter` maps
  `RequirementDraft(r)` to it. The Backlog's `reveal` (`backlog/mod.rs:846-866`) answers `false` for it, as for
  `Requirement`.
- **D13 — Draft rows in the sub-tab.** `RequirementsSnapshot` (M1 D1) gains `drafts: Vec<RequirementDraft>`:
  `requirement_drafts_touching(held project ids)` read through `backend.writer()` in `requirements::snapshot`;
  offline (no writer) none, as the waiting list. M1's `tree::Row` gains `Draft(DraftId)`; each view (workspace or
  project, `tree::Owner`) draws, above its first area, a dim `proposed by agents` header and one row per draft
  touching that owner: `✎ draft:9 amend W-PLT-1 · agy:FIX-1 · <why's first line>`. M1's `requirements.open`
  (`Enter`) on it emits `RevealTarget::RequirementDraft` (one path for both entries). D10 cursor string:
  `draft:<id>:<number>`. Not folded, not filtered away (a filter keeps every draft row).
- **D14 — The review surface: a field-form review now (OQ1).** `Enter` (waiting row or sub-tab row) → the sub-tab
  (M1 D13 reveal path: right entry, `SubTab::Requirements`) → `StoreRequest::RequirementDraftReview` → a
  `DraftReview` form in M1's form style (`workspaces/requirements/draft.rs`): a header (op, target key at its base
  version and its current head, the proposing `slug:KEY · <step label>`, `why`), a stale line when the head moved
  (`W-PLT-1 is at version 3 now; this draft is against 2: reject it, or ask for a new one`; `ctrl-s` then answers the
  store's refusal), and one field group (body, rationale, priority) per text the accept takes, prefilled; withdraw
  shows the target's body read-only. `ctrl-s` (`Act::FormSave`) accepts, the reject act (`Act::DraftReject`,
  `backlog.item.reject_draft`, default `ctrl-r`, so one rebinding serves both draft kinds) rejects, `Esc` leaves it
  pending. M3's modal review step replaces this form when it lands; the request/reply pair stays.
- **D15 — Gate and requests.** Accept and reject pass the requirements maintainer gate (`requirements::gate`, the
  spec owner of the draft's `project_id` and, for a split, of every part's project) and `write_access` (offline:
  refused). In `crates/htui/src/requirements.rs` (served by its `serve`, names in its `REQUEST_NAMES`):
  `StoreRequest::RequirementDraftReview { scope, draft: DraftId }` →
  `StoreReply::RequirementDraftReview(Box<RequirementDraftReview>)` (`{ draft, proposer: String, target:
  Option<Requirement>, owner_slug, places: Vec<(String, String)>, stale: bool, maintainer: bool }`);
  `StoreRequest::AcceptRequirementDraft { scope, draft, texts: Vec<RequirementDraftText> }` and
  `StoreRequest::RejectRequirementDraft { scope, draft }` → `StoreReply::RequirementDraftDecided { draft: DraftRef,
  accepted: Option<Vec<String>> /* minted or revised keys */, snapshot: Option<Box<RequirementsSnapshot>> }` (the
  re-read, as `answer` re-reads after a write). After either, the app sends one `StoreRequest::Waiting` (MOD-112 D12's
  sender). The status line reads `draft:9 accepted: R-DRV-2, R-HTUI-4` / `draft:9 rejected`.
- **D16 — Pins that move.** Migrations (T2): `migrations.rs` `TABLES` 65 → 67 (`// 0053_requirement_drafts.sql`
  + both names; the two count messages), applied list `..52` → `..53` and its sentence, `Pending(52)` /
  `MigrationsPending(52)` → 53 (`migrations.rs:4784`, `:4885`, `:4894`, `:4917`; `connect.rs:140`, `:241` and their
  "fifty-two" sentences, `migrations.rs:5070`); a new `migration_0053_creates_requirement_draft` beside
  `migration_0050_creates_item_draft` (`:11722`). Unchanged: `MIRRORED_TABLES`, `connection__confirm`, every
  conformance `CASES` list (M4's cases are a new list, `REQUIREMENT_DRAFT_CASES`). Tools (T3): `ALL: [&ToolDef; 20]`
  → 21 (`tools/mod.rs:60`), `host.rs:743`, `tests/it/tools_permission.rs:124`, `tests/it/tools_read.rs:635`,
  `htui/src/agent_worker.rs:10666` (`mcp__htui__requirement_propose`), the `tools_list_per_scope_shape` snapshot. Keys
  (T5): `views.len()` +1, `stack.rs` `DECLARED` +1, `VIEW_STACKS`, `HOSTED`/`VIEWS` sources; `CATALOGUE.len()`
  unchanged (no new act). `.sqlx`: one entry per new statement (about twelve), none for the extracted helpers.
- **D17 — Exhaustive matches every new variant meets** (the compiler finds them; this list is the review aid):
  `WaitingReason` — htui-worker `views.rs` `label` `:743`, the `working` filter `:1234` (`matches!`, add it), the test
  `since` match `:2004`, the test `kind_of` `:3069-3077`; htui `state_cmd.rs` `From<WaitingReason> for ReasonDoc`
  `:858-871`, `row_doc` `:1259-1262` (has `_ =>`: add the arm or the JSON loses `draft`), its every-reason test
  list; `ui/overlay/waiting_list.rs` `enter` `:140-162`, `shown_text` `:258` (`if let`, widen).
  `RevealTarget` — `app/action.rs` `kind` `:217`, `key` `:226`; `backlog/mod.rs` `reveal` `:846-866`; M1's
  `WorkspacesTab::reveal`. `StoreRequest` — its `name()` and `requirements::serve`'s arms,
  `request_names_match_the_name_arms`. `DraftSubject` — `views::draft_text`. M1's `tree::Row` — `Row::cursor`,
  `Row::parse`, `tree::lines`, the `requirements.open` handler, `restore_row`. `RequirementDraftOp` — both accepts,
  the tool's answer, `DraftReview`, `draft_text`.
- **D18 — Not in M4.** Drafts of citations (`requirement_cite`, MOD-155); coordinator proposals (MOD-136, which calls
  D6's `proposal` and `propose_requirement_draft`); talk-it-through and `draft_update` (MOD-119); the modal (M3);
  dropping split parts on accept (OQ2); re-parenting; notifications; showing `draft:<n>` resolved inside bodies.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Draft trait, refusal fns | `htui-core/src/store/draft.rs` (trait, `draft_*` fns, test) | `fn … -> impl Future<Output = Result<T>> + Send`; impls `async fn` |
| Mem draft impl | `htui-core/src/store/mem/draft.rs` (`propose_draft` `:122`, `pending_drafts` `:316`) | one `read`/`write` closure per method; `draft_numbers` counter |
| Pg draft impl | `htui-store/src/pg/draft.rs` (`lock_pending` `:36`, `propose_draft` `:248`, `pending_drafts` `:376`, `accept_draft` `:451`) | step_scope → checks → advisory lock → cap → insert |
| Online-only migration | `migrations/0050_item_drafts.sql` | header, named CHECKs, comments, "Not mirrored." |
| Draft conformance list | `htui-core/src/store/draft/conformance.rs` (`DRAFT_CASES` `:40`, `run_draft_case`, `run_all_drafts`), bound in `htui-core/tests/it/draft_store.rs`, `htui-store/tests/it/pg_drafts.rs:122` | own list, own test fns |
| SQL extraction for one tx | MOD-112 M5 D6 `mint_on`; MOD-135 M3 `close_out_on`, `draft_on` | byte-identical text reuses `.sqlx` |
| Draft tool | `htui-mcp/src/tools/item_create.rs` | reach slug, scrub, caps, `store_error` |
| Key resolution in reach | `reads/requirement.rs` `resolve_requirement` `:204` | `R-`/`W-`/`slug:KEY`, one refusal for missing and out of reach |
| Own-run view | `reads.rs` `ItemView.drafts`, `DraftView` `:166` | appended, `skip_serializing_if` |
| Draft waiting row | `views.rs:1184-1216`, `waiting_list.rs:140`, `state_cmd.rs:858`, `:1259` | the payload in the reason |
| Field forms | M1's `workspaces/requirements/forms.rs` (`RequirementForm`, `FormOutcome`, `form()`) | `Texts`, focus cycle, `ctrl-s` |
| Requirement requests | `requirements.rs` `serve` `:483`, `gate` `:832`, `write_access` `:711`, `answer` `:872` | gate, write, re-read |

## Tasks

Lane **T1 → T2 → T3 → T4 → T5**, one serial lane after M1 has landed (T5 needs M1's T4). **T1 is the foundation**
(model, trait, MemStore, conformance list); T2 completes the trait on PgStore and `Writer`, so the workspace builds
again only after T2 (`cargo check --workspace --all-targets --all-features` is T2's first check and every later
task's). T3 (htui-core reads, htui-mcp, one htui test pin) shares no file with T4 or T5; T4 and T5 share `app/action.rs` and
`store_worker.rs`'s request enum and run in order. Verifier on T1 and T2. Each task runs only its own checks; grep
logs for `SIGABRT`. File intersections: T1∩T2 none (T1 edits `pg/draft.rs:418` and `views.rs:3322` literals only;
T2 owns the rest of `pg/draft.rs`); T1∩T4 `model/waiting.rs` (T1 the field, T4 nothing there); T3∩T5 none; T4∩T5
`app/action.rs`, `store_worker.rs`.

### T1: Requirement draft model, the `DraftStore` methods, MemStore and conformance (foundation)

- **Files**: `crates/htui-core/src/model/requirement_draft.rs` (CREATE), `crates/htui-core/src/model/mod.rs`
  (`pub mod`, re-exports, a `check_enum` test for `RequirementDraftOp` as `:423`'s), `crates/htui-core/src/model/ids.rs`
  (`DraftId` doc), `crates/htui-core/src/model/waiting.rs` (`DraftSubject`, `WaitingDraft.subject`),
  `crates/htui-core/src/store/draft.rs` (seven methods, refusal fns, unit test), `crates/htui-core/src/store/mod.rs`
  (re-exports), `crates/htui-core/src/store/mem.rs` (`State` fields `requirement_drafts: BTreeMap<DraftId,
  RequirementDraft>`; cascades beside the `item_draft` retain sites near `:535`/`:4438`: project, run, step, area,
  requirement deletes; `State::check_requirement_mint` extracted from `mint_requirement` `:10974`),
  `crates/htui-core/src/store/mem/draft.rs` (seven impls), `crates/htui-core/src/store/draft/requirement_conformance.rs`
  (CREATE), `crates/htui-core/src/store/draft/conformance.rs` (`:746` literal gains `subject`; `pub mod
  requirement_conformance;` beside it in `store/draft.rs`), `crates/htui-core/tests/it/draft_store.rs` (binding and
  count pin), and the two foreign `WaitingDraft` literals: `crates/htui-store/src/pg/draft.rs:418`,
  `crates/htui-worker/src/views.rs:3322` (`subject: DraftSubject::Item` only).
- **Types**: D3, D4. Mem `propose_requirement_draft` per D5 (number from `draft_numbers`); `accept` per D7 (all
  refusals first); the touching read filters `project_id` or any part's `project_id`.
- **Tests first** (`REQUIREMENT_DRAFT_CASES`, `run_requirement_draft_case`, `run_all_requirement_drafts`):
  `a_new_draft_is_stored_pending_and_numbered_after_an_item_draft` (shared space, D2);
  `the_shape_is_refused_per_op` (each `requirement_draft_shape` sentence; nothing written);
  `blank_why_body_and_over_cap_text_are_refused`; `a_part_area_in_the_wrong_project_is_refused`;
  `the_run_cap_counts_requirement_drafts_alone` (20 item drafts do not block one requirement draft; the 21st
  requirement draft is refused); `a_chat_run_cannot_propose`; `a_fenced_step_cannot_propose`;
  `a_pending_draft_changes_no_requirement_read` (D9: after one draft of each op, `requirements`, `requirement`,
  `requirement_refinements`, `requirement_coverage`, `requirement_coverage_state`, `requirement_versions` equal their
  before values); `accept_new_mints_exactly_the_draft`; `accept_split_mints_every_part_or_none` (part 2's area made
  invalid → nothing minted, counters unmoved); `accept_amend_is_a_cas_with_the_proposing_item_deciding` (revision's
  `amended_by_item_id`, the item's `amends` citation); `accept_after_the_head_moved_is_stale_and_writes_nothing`;
  `accept_withdraw_withdraws_and_cites_withdraws`; `accept_with_edited_text_writes_the_person_s_text_and_keeps_the_
  draft_s`; `accept_with_the_wrong_number_of_texts_is_refused`; `a_decided_draft_cannot_be_decided_again`;
  `reject_keeps_it_in_the_run_s_list_with_its_reason`; `pending_lists_the_scope_with_slot_and_subject`;
  `touching_lists_a_split_in_its_parent_s_and_each_part_s_project`; `drafts_go_with_their_run_and_project`.
  `store/draft.rs` unit: `requirement_draft_refusals_read_as_the_plan_words_them`. `model` unit:
  `a_requirement_draft_s_debug_holds_no_text`.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- model:: store::draft:: store::mem::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^draft_store::/)'
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'   # check_requirement_mint extraction
  cargo clippy -p htui-core --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -- -D warnings
  cargo fmt -p htui-core --check
  ```
  (htui-store and htui-worker do not compile until T2: the trait has new methods there. Do not run their checks.)

### T2: Migration `0053`, PgStore and `Writer` (after T1)

- **Files**: `crates/htui-store/migrations/0053_requirement_drafts.sql` (CREATE, D1 verbatim plus comments);
  `crates/htui-store/src/pg/requirement_draft.rs` (CREATE: `impl` of the seven methods via a helper module called
  from `pg/draft.rs`'s `impl DraftStore for PgStore`, so the trait impl stays one block); `crates/htui-store/src/pg/draft.rs`
  (seven forwarding methods); `crates/htui-store/src/pg/mod.rs`; `crates/htui-store/src/pg/write.rs`
  (`mint_in` — unless M3 landed it — and `revise_in` extracted, byte-identical SQL, `pub(super)`);
  `crates/htui-store/src/writer.rs` (seven forwards beside `:2534`); `crates/htui-store/tests/it/pg_drafts.rs`
  (binding `pg_store_requirement_draft_conformance`, races), `crates/htui-store/tests/it/migrations.rs`,
  `crates/htui-store/tests/it/connect.rs` (D16 pins); `crates/htui-store/.sqlx/query-*.json` (CREATE, new entries
  only).
- **SQL**: propose = one insert of the draft and one multi-row insert of parts (`UNNEST($1::smallint[], $2::uuid[],
  …)`) in the propose transaction; reads join `requirement_draft_part` ordered by `position` and aggregate in Rust;
  `pending_requirement_drafts` is `pending_drafts`' query over the new table plus the target key (`LEFT JOIN
  requirement t ON t.id = d.target_id`) and the first part's area code; touching = `WHERE d.status = 'pending' AND
  (d.project_id = ANY($1) OR EXISTS (SELECT 1 FROM requirement_draft_part p JOIN requirement_area a ON a.id =
  p.area_id WHERE p.draft_id = d.id AND a.project_id = ANY($1)))`.
- **Tests first** (`pg_drafts.rs`): `pg_store_requirement_draft_conformance` (every case, fresh DB each);
  `the_writer_forwards_requirement_drafts`; `the_requirement_draft_cap_holds_under_concurrent_proposals` (25 at once
  → exactly 20); `a_close_out_and_an_amend_accept_of_its_draft_do_not_deadlock` (the proposing item's close-out
  racing the accept of its amend draft, 20 rounds, no `40P01`; D7 lock order); `two_accepts_of_one_split_mint_once`;
  `a_split_accept_racing_a_parent_withdraw_mints_all_or_none`. `migrations.rs`:
  `migration_0053_creates_requirement_draft` (each CHECK by name, the shared sequence, the cascades);
  D16 pins.
- **`.sqlx`**: `SQLX_OFFLINE=true`; scratch DB per `docs/hr-sandbox.md:225-236`: `psql -h localhost -p 5439 -U
  postgres -c "CREATE DATABASE htui_sqlx;"` (if absent), from `crates/htui-store` with
  `DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx`: `cargo sqlx migrate run --source migrations`,
  `cargo sqlx prepare -- --all-targets --all-features`; commit only new `query-*.json` (the extracted helpers reuse
  theirs; `git status` must show no modified entry).
- **Check**:
  ```bash
  cargo check --workspace --all-targets --all-features
  cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_drafts::/) or test(/^migrations::/) or test(/^connect::/) or test(/^pg_conformance::/))'
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^draft_store::/)'
  cargo clippy -p htui-core -p htui-store --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -p htui-store -- -D warnings
  cargo fmt -p htui-core -p htui-store --check
  (cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
  ```

### T3: `requirement_propose` and the run's own drafts in `item_read` (after T2)

- **Files**: `crates/htui-core/src/reads/requirement_propose.rs` (CREATE: `Proposal`, `ProposalPart`,
  `ProposeRefusal`, `proposal(..)`, unit tests over `MemStore::demo()` and M1's nested fixture: `W-PLT-1`, `R-DRV-1`,
  areas `PLT`, `DRV`); `crates/htui-core/src/reads/mod.rs` or `reads.rs` (module line; `ItemView` D10 fields,
  `RequirementDraftView`, `item_read_for` fill and shedding); `crates/htui-mcp/src/tools/requirement_propose.rs`
  (CREATE); `crates/htui-mcp/src/tools/mod.rs` (`ALL` 21, dispatch arm); `crates/htui-mcp/src/host.rs` (`:743`);
  `crates/htui-mcp/tests/it/tools_requirement_propose.rs` (CREATE), `crates/htui-mcp/tests/it/main.rs`;
  `crates/htui-mcp/tests/it/{tools_permission,tools_read}.rs` (D16 pins); the `tools_list_per_scope_shape` snapshot;
  `crates/htui/src/agent_worker.rs` (`:10666` pin); `docs/htui-mcp.md` (the tool's row and section).
- **Types**: D6. `Proposal` mirrors the args with the slug/key strings; `proposal` returns a `NewRequirementDraft`
  without `id`/`step` (the tool sets both), so MOD-136 supplies its own.
- **Tests first** — `reads/requirement_propose.rs` unit, one per D6 refusal in order (each asserts the exact
  sentence and that a later rule is not reached): `unknown_kind_and_foreign_fields_are_invalid_arguments`,
  `amend_needs_key_version_and_a_change`, `blank_why_and_body_are_empty`, `a_scope_outside_the_reach_is_out_of_scope`,
  `an_unknown_key_reads_as_out_of_scope`, `an_unknown_area_lists_the_areas`, `a_withdrawn_target_is_refused`,
  `a_stale_version_is_refused_with_the_head`, `a_split_of_a_project_requirement_is_invalid`,
  `a_split_part_in_a_scope_row_or_outside_the_workspace_is_outside_reach`,
  `a_nested_new_in_another_area_is_refused`, `a_nested_new_without_area_takes_the_parent_s`,
  `every_valid_kind_builds_its_draft`. `tools_requirement_propose.rs` (MCP over MemStore, as `tools_draft.rs`):
  `requirement_propose_is_advertised_with_an_item_only`; `propose_answers_the_reference_and_writes_a_pending_draft`;
  `a_credential_in_the_text_refuses_and_writes_nothing`; `a_pending_draft_leaves_requirement_read_and_query_
  unchanged` (D9 over MCP: the target's `requirement_read` JSON byte-equal before/after);
  `item_read_shows_the_run_s_requirement_drafts_to_its_own_run_only`; `another_run_never_sees_them`;
  `the_cap_and_a_lost_fence_read_as_refused_and_fenced`.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- reads::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-mcp --all-features -E 'binary(it)'
  cargo test -p htui-mcp --all-features --lib
  cargo test -p htui --all-features --lib -- agent_worker::
  cargo clippy -p htui-core -p htui-mcp --all-targets --all-features -- -D warnings
  cargo clippy -p htui-core -p htui-mcp -- -D warnings
  cargo fmt -p htui-core -p htui-mcp -p htui --check
  ```

### T4: The `draft` waiting rows and the reveal target (after T3)

- **Files**: `crates/htui-worker/src/views.rs` (`WaitingReason::RequirementDraft`, `label`, the draft loop's reason
  by subject, `draft_text`, `working` filter, the two test matches, tests); `crates/htui/src/state_cmd.rs` (`From`,
  `row_doc`, `WaitingRowDoc.draft_of`, the every-reason list, `answer_online`'s concatenation `:215`, tests; its
  `src/snapshots/` only if a pinned one moves — expected none: the demo has no drafts);
  `crates/htui/src/store_worker.rs` (`serve_waiting` `:3031-3036` only); `crates/htui/src/ui/overlay/waiting_list.rs`
  (`enter`, `shown_text`, tests, a new snapshot); `crates/htui/src/app/action.rs` (variant, `kind`, `key`, test);
  `crates/htui/src/ui/tabs/backlog/mod.rs` (`reveal`'s arm); `crates/htui/tests/it/state_cli_pg.rs` (a requirement
  draft row in `--json`); `docs/htui-cli.md` (`draft_of`).
- **Tests first**: `views.rs`: `a_requirement_draft_is_a_draft_row_on_its_proposing_step`
  (label `draft`, text `draft:9 · @platform · amend W-PLT-1 · …`, `since` = `created_at`);
  `item_and_requirement_drafts_of_one_step_are_two_rows_by_number`; `a_requirement_draft_row_owns_no_run` (working).
  `state_cmd.rs`: `a_requirement_draft_row_says_draft_of_requirement` and `an_item_draft_row_s_json_is_unchanged`.
  `waiting_list.rs`: `enter_on_a_requirement_draft_row_reveals_it` (emits `RevealTarget::RequirementDraft`), snapshot
  `waiting_list_requirement_draft`. `action.rs`: `a_requirement_draft_target_routes_as_a_requirement`. `backlog`:
  `the_backlog_declines_a_requirement_draft_reveal`. `state_cli_pg.rs`: `waiting_json_lists_a_requirement_draft`.
- **Check**:
  ```bash
  cargo test -p htui-worker --all-features --lib -- views::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^target_collect::/)'
  cargo test -p htui --all-features --lib -- state_cmd:: store_worker:: ui::overlay::waiting_list:: app::action:: ui::tabs::backlog::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^state_cli/) or test(/^waiting/) or test(/^reveal::/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # the new waiting_list snapshot only
  cargo clippy -p htui-worker -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui-worker -p htui -- -D warnings
  cargo fmt -p htui-worker -p htui --check
  ```

### T5: Draft rows in the sub-tab, the review form, accept and reject (after T4 and M1)

- **Files**: `crates/htui/src/requirements.rs` (snapshot `drafts`, `RequirementDraftReview`, the three requests in
  `serve`, `REQUEST_NAMES`, gate per D15, unit tests); `crates/htui/src/store_worker.rs` (three `StoreRequest`
  variants, two `StoreReply` variants, `name()` arms); `crates/htui/src/ui/tabs/workspaces/requirements/tree.rs`
  (`Row::Draft`, the `proposed by agents` group, cursor string, tests); `crates/htui/src/ui/tabs/workspaces/
  requirements/draft.rs` (CREATE: `DraftReview`); `crates/htui/src/ui/tabs/workspaces/requirements/mod.rs`
  (`Mode::Review`, `Enter` on a draft row, replies, `key_stack`, hints); `crates/htui/src/ui/tabs/workspaces/mod.rs`
  (`reveal` takes `RevealTarget::RequirementDraft`: owner entry from the draft's `project_id` once the review reply
  names it; `CLOSE_THE_FIELD_FIRST` while a form holds text); `crates/htui/src/app/update.rs` (one `Waiting` request
  after `RequirementDraftDecided`); `crates/htui/src/keys/views.rs` (`REQUIREMENT_DRAFT_REVIEW`:
  `Layer::view(Context::Requirements, &[RequirementsPriorityMust, RequirementsPriorityLater])`,
  `Layer::only(Context::BacklogItem, &[Act::DraftReject])`, `FIELD`, `CHOICE`, `FORM_ALL`, `MODAL`; `VIEW_STACKS`,
  `HOSTED`, `VIEWS` source, `views.len()`); `crates/htui/src/keys/stack.rs` (`DECLARED`, its len);
  `docs/htui-keys.md` if `keys_file::reference_page` says so; `crates/htui/tests/it/workspaces_requirement_drafts.rs`
  (CREATE), `crates/htui/tests/it/main.rs`; snapshots `it__workspaces_requirement_drafts__*` (CREATE).
- **Types**:
  ```rust
  // workspaces/requirements/draft.rs
  pub(crate) struct DraftReview { review: Box<RequirementDraftReview>, texts: Vec<TextFields>, focus: (usize, FormFocus),
                                  busy: bool, notice: Option<Notice> }
  pub(crate) enum ReviewOutcome { Stay, Cancel, Accept, Reject, Pass }
  impl DraftReview {
      pub(crate) fn open(review: Box<RequirementDraftReview>) -> Self;   // texts prefilled per D7
      pub(crate) fn on_key(&mut self, key: KeyEvent, keys: &Keys) -> ReviewOutcome;
      pub(crate) fn on_paste(&mut self, text: &str);
      pub(crate) fn accept(&self, scope: &Scope) -> StoreRequest;        // AcceptRequirementDraft
      pub(crate) fn reject(&self, scope: &Scope) -> StoreRequest;        // RejectRequirementDraft
      pub(crate) fn title(&self) -> String;   // "draft:9 · amend W-PLT-1 v2 · agy:FIX-1"
      pub(crate) fn render(&self, frame: &mut Frame<'_>, area: Rect, accent: Style, theme: &Theme);
  }
  ```
- **Tests first**: `requirements.rs` unit (over `Backend::memory(MemStore::demo())` plus a proposed draft):
  `the_snapshot_holds_the_drafts_touching_its_projects`; `offline_the_snapshot_holds_no_drafts`;
  `the_review_names_the_target_s_head_and_marks_it_stale`; `accept_is_gated_on_every_touched_project`;
  `accept_answers_the_keys_and_re_reads`; `a_stale_accept_lands_in_the_form_s_notice`; `reject_answers_decided`.
  `tree.rs`: `draft_rows_lead_the_view_they_touch` (a split shows in the workspace view and in agy's);
  `a_draft_row_cursor_parses_back`. `draft.rs`: `an_unedited_accept_sends_the_draft_s_text`,
  `a_withdraw_review_has_no_field`, `ctrl_r_rejects_and_a_rebound_reject_key_works`. `views.rs`:
  `resolve(REQUIREMENT_DRAFT_REVIEW, "ctrl-s") == [FormSave]`, `"ctrl-r"` → `[DraftReject]`;
  `the_compiled_defaults_validate` green. Integration (`workspaces_requirement_drafts.rs`, harness over
  `register_all`): `enter_on_a_waiting_draft_row_opens_the_review_on_the_sub_tab` (snapshot `review_amend_120`);
  `accepting_a_split_mints_every_part_and_the_rows_appear` (snapshot `split_accepted_120`);
  `rejecting_leaves_no_row_on_either_list`; `esc_leaves_the_draft_pending`; `a_draft_row_in_the_tree`
  (snapshot `draft_row_100`).
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- requirements:: store_worker:: ui::tabs::workspaces:: keys:: app::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^reveal::/) or test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^waiting/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # the new it__workspaces_requirement_drafts__* only
  cargo clippy -p htui --all-targets --all-features -- -D warnings
  cargo clippy -p htui -- -D warnings
  cargo fmt -p htui --check
  ```

## Validation (after T5, the merged tree)

The sandbox gate `env -u HTUI_TEST_QDRANT_URL bash scripts/gate.sh` (lane checks miss rustdoc links: also `--only
doc`), and `cargo clippy --workspace -- -D warnings` (featureless). A by-hand pass in the TUI over a demo database
with three proposals made through the MCP tool from a test harness: an amend of `W-PLT-1`, a split of `W-PLT-1` into
`agy` and `htui`, a withdraw of `R-DRV-1.2`; accept the split, reject the withdraw, let the amend go stale by amending
by hand first and see the refusal.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A draft read slips into a prompt, coverage or mirror | Low | `R-ID-6` breach | D9 conformance case + MCP byte-equality test; separate tables no `ReadStore` names |
| Deadlock between an amend-draft accept and a close-out of the proposing item | Medium | `40P01` under load | D7 lock order (requirement rows before the item); T2 race test |
| M3 lands its batch mint first and extracts the same Pg helper | High | Merge conflict in `pg/write.rs`, `mem.rs` | Same name as M3's plan D2 (`mint_in`); whichever lands second reuses it; with M3's `State::mint_requirements` (save/restore) in place, the Mem accept may call it instead of `check_requirement_mint` |
| M3's plan D12 names its batch element `requirements::RequirementDraft`, the same name as this plan's stored draft (`htui_core::model::RequirementDraft`) | High | Two types of one name imported into `requirements.rs` | The stored draft keeps the name (it is what the PRD and tables call a requirement draft); the TUI's batch element is renamed `MintElement` by whichever of M3/M4 lands second |
| M3's modal replaces the review form | High (planned) | Rework of `draft.rs` | The review request/reply pair and `DraftReview::accept` are the seam M3 keeps |
| Migration number `0053` taken by another branch at collect | Medium | Renumber, pins move | Recorded under "Owed on the host" |
| Shared sequence surprises an operator (gaps, a cross-table default) | Low | Confusion | Comment on the column; numbers are unique, never reused, not dense (D2) |
| The extraction changes `mint_requirement`'s or `revise_requirement`'s SQL by a byte | Low | Missing `.sqlx`, offline build red | `prepare --check`; `git status` shows no modified `.sqlx` |

## Acceptance

- `requirement_propose` stores a pending draft for each of new, amend, withdraw and split, and answers each D6
  refusal with its exact sentence, in order.
- With drafts pending, every requirement read, coverage state and `requirement_read`/`requirement_query` answer is
  unchanged (conformance + MCP).
- The waiting list and `htui waiting --json` list each pending requirement draft as a `draft` row on its proposing
  step; the sub-tab lists it in every view it touches.
- Accept writes exactly the draft's operation in one transaction (a split: k rows or none; an amend: CAS on the
  base version with the proposing item deciding); a stale draft is refused and writes nothing; reject keeps it in the
  run's list.
- Every task's checks and the sandbox gate pass.

## Owed on the host

- `scripts/hr collect MOD-118`; `0053_requirement_drafts.sql` renumbers behind whatever lands first (with its pins).
- The merged-tree Postgres gate.
- A real agent session using `requirement_propose` (one of each kind) and a person accepting from the TUI.

## Open questions

**Maintainer decisions (2026-11-19) — these override the plan text below and must be folded into the
tasks by the fact-check:**
- **OQ1 → option (b): M4 runs after M3 and reviews through the existing forms.** New and split drafts open M3's
  modal at its review step, prefilled from the draft (no rewrite call); amend and withdraw drafts open M1's
  amend/withdraw forms prefilled. No separate `DraftReview` form (drop D14's form; T5 hosts the drafts on M3's
  review step and M1's forms). The operation, target, parent and version stay fixed, as D-accept says.
- **OQ2 → keep/drop each part.** Accepting a split shows its parts as M3's modal shows proposed project
  requirements: `↑↓ Space` keeps or drops each, text editable; the accept carries the kept subset (a store
  argument), mints those parts and no others in one transaction; dropping every part is a reject.
- **OQ3 as recommended** (reject takes the same maintainer check as accept).
- Rename clash: M3 lands first, so M4 names its stored type `RequirementDraft` and M3's batch element is already on
  the tree under whatever M3 named it; if M3 named it `RequirementDraft`, M4 picks another name (e.g.
  `StoredRequirementDraft`) rather than renaming M3's.

- **OQ1 — Review surface.** The modal's review step is M3's and is not planned yet. (a) M4 uses its own field-style
  `DraftReview` (D14) and M3 later swaps the presentation; (b) order M4 after M3 and accept through the modal.
  **Recommended: (a).** The draft fixes the operation, target and version, so describe and rewrite add nothing to an
  accept; the store, tool and waiting work (T1-T4) do not depend on either; ordering after M3 would hold agent drafts
  behind the light-model rewrite work.
- **OQ2 — Dropping parts of a split on accept.** (a) A split is accepted whole, each part's text editable; a person
  who wants fewer parts rejects it and asks again or mints by hand; (b) a keep/drop toggle per part. **Recommended:
  (a)** for M4: "accept applies exactly the draft" stays literal and the row/none rule is simple; M3's modal brings
  keep/drop for people's splits and can extend it to drafts when it replaces the form.
- **OQ3 — Who may reject.** Item drafts may be rejected by any person. (a) Reject passes the same maintainer gate as
  accept; (b) anyone may reject. **Recommended: (a)**: a requirement's spec owner decides its text, and a rejection
  is a decision about it.

## Verified claims

Written at `45071426`. Read through Gortex (`read` windowed, `search` symbols/text, `relations`) and `git grep`; the
D1 DDL probed on a scratch database `mod118_m4_probe` on the sandbox's Postgres 18.7 (migrations `0001..0052` applied
with `psql -1` each, then the DDL, then CHECK and numbering probes with FK triggers off; dropped afterwards). Every
verdict is `unverified` until the fact-check stage.

| Claim | Verdict | Evidence |
|---|---|---|
| Latest migration is `0052_subgraph_nodes.sql`; `0050_item_drafts.sql` holds `item_draft` with the CHECKs quoted in D1 | unverified | `ls crates/htui-store/migrations`; read `0050` |
| `pg_get_serial_sequence('item_draft','number')` is `public.item_draft_number_seq` | unverified | probe |
| D1's DDL applies on PG 18 over `0001..0052`; each CHECK refuses its bad row; numbers interleave 1, 2, 3 across both tables; refused inserts leave gaps | unverified | probe output |
| `DraftStore` has eight methods, implemented by MemStore (`mem/draft.rs:24`), PgStore (`pg/draft.rs:247`) and `Writer` (`writer.rs:2534`) only | unverified | `store/draft.rs`; `git grep "impl DraftStore for"`; `relations implementations` |
| `WorkerStore: RecorderStore + RelayStore + DraftStore` | unverified | `store/worker.rs:184` |
| MemStore numbers drafts from `State.draft_numbers` | unverified | `mem.rs:540`, `mem/draft.rs:122-125` |
| `DraftRef { number, id: DraftId }` displays `draft:<n>`; `DraftId` doc is "`item_draft.id`" | unverified | `model/draft.rs`; `ids.rs:146` |
| `pending_drafts` is called by `serve_waiting` (`store_worker.rs:3033`) and `state_cmd.rs:215` in production | unverified | `git grep pending_drafts` |
| `WaitingDraft` literals: draft conformance `:746`, `mem/draft.rs:336`, `pg/draft.rs:418`, `views.rs:3322` | unverified | `search text "WaitingDraft {"` |
| `views::waiting` has ~17 callers; its draft loop is `views.rs:1184-1216`; `working` excludes `Draft(_)` at `:1234` | unverified | read `views.rs:900-935`, `:1180-1245`; `git grep` |
| `WaitingReason` declares `Draft(DraftRef)` last; `label` at `:741-755` | unverified | read `views.rs:709-755` |
| Exhaustive `WaitingReason` matches: `views.rs:2004` (test), `:3069-3077` (test), `state_cmd.rs:858-871`; `row_doc` `:1259-1262` has `_ =>` | unverified | windowed reads |
| `waiting_list.rs` `enter` matches every reason at `:140-162`; `shown_text` `if let Draft` at `:258` | unverified | read `waiting_list.rs:125-175`, `:248-270` |
| `RevealTarget` has `Item`, `Step`, `CloseOut`, `Requirement`, `Draft`; `kind` and `key` are exhaustive | unverified | read `action.rs:164-245` |
| The Backlog's `reveal` matches every `RevealTarget` at `backlog/mod.rs:846-866` | unverified | read `:835-870` |
| `item_create` is advertised `scope.item_id.is_some()`, refuses `out of scope: project X is not in this workspace`, scrubs then caps | unverified | read `tools/item_create.rs` |
| `tools::ALL` is `[&ToolDef; 20]`; `store_error` maps `Constraint` to `refused: `, `Fenced` to `fenced: lease lost` | unverified | read `tools/mod.rs:60-280` |
| `item_create` pins: `host.rs:743`, `tools_permission.rs:124`, `tools_read.rs:635`, `agent_worker.rs:10666`, the `tools_list_per_scope_shape` snapshot | unverified | `git grep item_create` |
| `resolve_requirement` refuses a bad key `invalid arguments` and missing/out-of-reach alike `out of scope: K is not a requirement of this workspace` | unverified | read `reads/requirement.rs:174-253` |
| `ItemView` carries `drafts`, `drafts_truncated`, `from_draft`, filled for the own run only | unverified | read `reads.rs:120-200` |
| `mint_requirement` refuses in MOD-149's order and reads the parent `FOR SHARE` in one transaction (`pg/write.rs:13484-13665`) | unverified | read source |
| `revise_requirement(pool, ..)` opens its own transaction, locks the row `FOR UPDATE`, answers `Diverged` on a version miss, refuses a withdrawn row, upserts the deciding item's citation | unverified | read `pg/write.rs:2261-2406` |
| `amend_requirement` and `cite` do not check the deciding item's project | unverified | read trait docs, `MemStore::amend_requirement` |
| `State::mint_requirement` decides every refusal before a counter moves (`mem.rs:10974-11087`) | unverified | read source |
| `accept_draft` takes `key_share_item` on the proposing item before minting (MOD-135 M3) | unverified | read `pg/draft.rs:451-485` |
| MOD-135 M2 takes requirement locks before the item | unverified | `docs/decisions/mod/mod-135.md` M2 |
| The requirement writes are gated on `requirement_spec.owner_id` in the worker (`requirements::gate` `:832`) | unverified | `requirements.rs` summary; survey §3 |
| `REQUEST_NAMES` in `requirements.rs:226` with `request_names_match_the_name_arms` | unverified | file summary |
| `ITEM_FORM` holds `Layer::view(Context::BacklogItem, &[Act::DraftReject])`; `DraftReject` defaults `ctrl-r`, name `reject_draft` | unverified | read `views.rs:1315-1335`; MOD-112 M5 D12 |
| `REQUIREMENTS_FORM` is `Requirements` priority acts, `FIELD`, `CHOICE`, `FORM_ALL`, `MODAL` | unverified | read `views.rs:1060-1095` |
| `Layer::only` may name another context's acts in a stack | unverified | M1 D11 (`Layer::only(Context::Workspaces, …)`) |
| `TABLES` is 65; `Pending(52)` pins at `migrations.rs:4784`, `:4885`, `:4894`, `:4917`, `connect.rs:140`, `:241` | unverified | `git grep`; read `migrations.rs:125-230` |
| `migration_0050_creates_item_draft` exists at `migrations.rs:11722` | unverified | `git grep item_draft` |
| `DRAFT_CASES` is its own 13-case list, bound in `draft_store.rs` and `pg_drafts.rs:122` | unverified | `git grep DRAFT_CASES` |
| `requirement_revision` has no CHECK on `reason` | unverified | probe: `pg_constraint` empty |
| The demo fixture has no drafts, so no existing snapshot moves for the waiting list | unverified | MOD-135 M3 record |
| `ReadReach` exposes enough to tell a member project from a scope row (`@` slug) and the parent's workspace membership; else T3 reads `project(..).owner_workspace_id` and membership through `WorkerStore` | unverified | `resolve_requirement` uses `@` slugs; membership read to be confirmed |
| `StoreReply` has no exhaustive match outside its dispatchers | unverified | not checked |
| `app/update.rs` has a sender for one `StoreRequest::Waiting` after a draft decision (MOD-112 D12) | unverified | MOD-112 M5 plan D12 |
