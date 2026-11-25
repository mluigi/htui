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
**Complexity**: Large (migration `0058`, two tables; seven `DraftStore` methods on three implementors; a new MCP
tool; a new waiting reason and reveal target with their exhaustive matches across htui-worker and htui; a review
form in the sub-tab; about twelve `.sqlx` entries)
**Status**: FACT-CHECKED 2026-11-25 against `8cd8423d` (four slices: store and MemStore, Pg and migrations, MCP and reads, TUI and modal). Amended in place and per task ("Fact-check amendments"); verdicts in "Verified claims". Maintainer decisions OQ1-OQ3 (2026-11-19) are folded in ("Decisions").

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
  tables in `crates/htui-store/migrations/0058_requirement_drafts.sql`, behind `DraftStore`. Reasons: (1) every
  item-draft read would need a kind filter, and a missed one is harmful, not cosmetic: MOD-135's close-out reads
  `run_drafts` and **mints an item** from each pending draft it accepts, `item_read`'s `drafts` and `draft_of_item`
  are item-shaped, and `pending_drafts` feeds the item form; (2) the shapes share only the decision columns:
  `item_draft`'s `title NOT NULL` with a non-blank CHECK and `kind_id` mean nothing for a requirement, while a
  requirement draft needs an op, a target, a base version and, for a split, N parts, which needs a child table
  anyway; (3) both CHECK sets stay exact instead of becoming `op`-conditional over twenty nullable columns. What the
  two kinds share is put where it is cheap to share: the `draft:<n>` number space (D2), `DraftId`/`DraftRef`/
  `DraftStatus`, the decision columns' meaning and CHECKs, the refusal style, and the trait. DDL (probed on PG 18 over
  migrations `0001..0057`, D1 probe in "Verified claims"):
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
  follows `PgStore::schema_version()` (58), so each box rebuilds its mirror once. Part counts per op are a cross-table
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
  pub struct StoredRequirementDraft { pub id: DraftId, pub number: i64, pub op: RequirementDraftOp,
      pub project_id: ProjectId, pub target_id: Option<RequirementId>, pub base_version: Option<i32>,
      pub body: Option<String>, pub rationale: Option<String>, pub priority: Option<Priority>, pub why: String,
      pub parts: Vec<RequirementDraftPart>, pub run_id: RunId, pub step_id: Option<StepId>,
      pub status: DraftStatus, pub applied_version: Option<i32>, pub decided_by: Option<UserId>,
      pub decided_at: Option<DateTime<Utc>>, pub reason: Option<String>, pub created_at: DateTime<Utc> }
  impl StoredRequirementDraft { pub const fn reference(&self) -> DraftRef; }
  pub struct NewRequirementDraftPart { pub area_id: RequirementAreaId, pub body: String, pub rationale: String,
      pub priority: Priority }
  pub struct NewRequirementDraft { pub id: DraftId, pub op: RequirementDraftOp, pub project_id: ProjectId,
      pub target_id: Option<RequirementId>, pub base_version: Option<i32>, pub body: Option<String>,
      pub rationale: Option<String>, pub priority: Option<Priority>, pub why: String,
      pub parts: Vec<NewRequirementDraftPart>, pub step: StepId }
  /// The text a person accepts, one per kept part, `position` naming the draft part it edits: new → the one part
  /// (position 0); split → the kept subset, in any order, distinct, each an existing part, minted in position order; amend → one text, position 0
  /// (all three fields, prefilled from the head overlaid with the draft's); withdraw → none. A dropped split part
  /// has no text, is never minted and keeps `minted_id` NULL (OQ2: keep or drop each part).
  pub struct RequirementDraftText { pub position: i16, pub body: String, pub rationale: String, pub priority: Priority }
  pub struct AcceptRequirementDraft { pub draft: DraftId, pub decided_by: UserId, pub box_id: Option<BoxId>,
      pub texts: Vec<RequirementDraftText> }
  pub struct AcceptedRequirementDraft { pub draft: StoredRequirementDraft, pub minted: Vec<Requirement>,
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
  fn propose_requirement_draft(&self, fence: StepFence, new: NewRequirementDraft) -> impl Future<Output = Result<StoredRequirementDraft>> + Send;
  fn run_requirement_drafts(&self, run: RunId) -> impl Future<Output = Result<Vec<StoredRequirementDraft>>> + Send;
  fn requirement_draft(&self, id: DraftId) -> impl Future<Output = Result<Option<StoredRequirementDraft>>> + Send;
  /// Pending, with a step, proposing item's project in `scope` (as `pending_drafts`), subject `Requirement`.
  fn pending_requirement_drafts(&self, scope: &Scope) -> impl Future<Output = Result<Vec<WaitingDraft>>> + Send;
  /// Pending drafts whose `project_id`, or any part's project, is in `projects`, by number (the sub-tab, D13).
  fn requirement_drafts_touching(&self, projects: &[ProjectId]) -> impl Future<Output = Result<Vec<StoredRequirementDraft>>> + Send;
  fn accept_requirement_draft(&self, accept: AcceptRequirementDraft) -> impl Future<Output = Result<AcceptedRequirementDraft>> + Send;
  fn reject_requirement_draft(&self, id: DraftId, by: UserId, reason: Option<String>) -> impl Future<Output = Result<StoredRequirementDraft>> + Send;
  ```
  `pending_drafts` stays item-only (its doc says so); the two waiting callers concatenate (D11). Refusal texts
  (`pub fn`s beside the item ones, shared by both stores): `requirement_draft_cap_reached()` ("this run has proposed
  20 requirement drafts, the most a run may"); `requirement_draft_shape(op: RequirementDraftOp, what: &str)`
  ("a split draft needs 1 to 8 parts", …); `requirement_draft_stale(draft: DraftRef, key: &str, base: i32, head:
  i32)` ("W-PLT-1 is at version 3; draft:9 was proposed against version 2"); `requirement_draft_texts(draft: DraftRef,
  what: &str)`; `requirement_draft_why_refusal(&str) -> Option<String>` and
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
  5. area: `invalid arguments: agy has no area XYZ; its areas: DRV` (`; it has no areas yet` when none), listed by the
     new `WorkerStore::requirement_areas(project: ProjectId) -> Result<Vec<RequirementArea>>` (a mirror of the
     `ReadStore` read; `WorkerStore` has no area read today: T1 trait and Mem, T2 Pg and `Writer`). A `new` with
     `refines` in the same owner and no `area` takes the parent's area.
  6. refines rules, in the order both `mint_requirement`s run them (outside reach, child area, then withdrawn): a
     split parent that is not a workspace requirement → `invalid arguments: split refines a workspace requirement;
     R-API-1 is a project's`; a split part in a scope row → `invalid arguments: a split part is a project
     requirement; @platform is the workspace`; a split part in a project outside the parent's workspace, or a `new`
     refining across owners outside reach → `refused:` + `requirement_refines_outside_reach(parent key)`; a nested
     `new` in another area → `refused:` + `requirement_child_area(..)`. The parent's workspace is
     `WorkerStore::project(parent.project_id).owner_workspace_id` (set on scope rows only; `ReadReach` carries no
     workspace membership, and `home` is always in it). A part's project must be in the reach; when the reach holds
     more than one workspace, whether it belongs to the parent's is left to the accept's mint (MOD-149's own
     refusal, shown to the person), never re-derived here.
  7. withdrawn: target, `refines` or split parent withdrawn → `refused: requirement W-PLT-1 is withdrawn`
     (`requirement_withdrawn`).
  8. stale: amend/withdraw `version` ≠ head → `refused: W-PLT-1 is at version 3, not 2: read it again`.
  9. the store's own (D5): cap, fence (`fenced: lease lost`), through `store_error`.
  Answer: `{"draft": "draft:9", "draft_id", "kind", "status": "pending", "scope": "<slug>", "key"?: "W-PLT-1",
  "version"?: 2, "parts"?: [{"project", "area"}]}`.
- **D7 — Accept: exactly the draft's operation (kept parts only), one transaction.** The operation, target, parent
  and base version are fixed; the person may edit the text (`R-ID-6`: "a draft a person accepts or edits") and, for a
  split, drop parts (OQ2). An unedited accept writes exactly the draft's text (amend: the head's fields overlaid
  with the draft's changed ones, all three sent as the text). The draft keeps what the agent proposed. Per op:
  **new** → one mint (`refines_id = target_id`); **split** → one mint per kept part in position order, each
  `refines_id = target_id`, k kept parts → k rows or none (a dropped part is skipped, its `minted_id` stays NULL);
  **amend** → the CAS revise at `base_version` with `amended_by` = the proposing run's item (its `amends`
  citation), reason `amended`; **withdraw** → the CAS revise to `withdrawn`, `withdrawn_by` = the proposing item,
  reason `withdrawn`. Every new row and revision is authored by `decided_by` from `box_id`. Then the draft is marked
  `accepted` (`decided_by`, `decided_at`, `applied_version` for amend/withdraw, `minted_id` on each kept part).
  Refusals, before any write: unknown (`NotFound requirement_draft`), decided (`draft_decided`), the `texts` shape
  (`requirement_draft_texts(draft, what)`: new needs position 0 only; split needs a non-empty set of distinct
  existing positions; amend position 0 only; withdraw none), each text (D4 refusers), then the operation's own
  refusals in MOD-149's/the amend's order; a `Diverged` CAS is `Constraint(requirement_draft_stale(..))`, never an
  `Ok`. A refused accept writes nothing: no row, no counter, no revision, no citation, no mark. Dropping every part
  is the TUI's reject, never a store accept.
  **Landed by M3, reused, not re-extracted:** `WriteStore::mint_requirements(batch: Vec<(RequirementAreaId,
  NewRequirement)>)` (`traits.rs:2789`; Pg `pg/write.rs:14045`; Mem `State::mint_requirements(batch, now)`
  `mem.rs:11218`, snapshot-and-restore on the first refusal) and Pg `mint_in(conn: &mut PgConnection, area, new)`
  (`pg/write.rs:2302-2480`, private today).
  **Pg**: `BEGIN`; the draft `FOR UPDATE OF d` joined to its run (`lock_pending`'s shape, `pg/draft.rs:36`, new SQL
  for the new table); then the operation: `mint_in` per kept part (made `pub(super)`; byte-identical SQL, `.sqlx`
  reused) or `revise_in(conn, id, expected_version, edit)` extracted from `revise_requirement` (`pg/write.rs:2494-2639`,
  a free fn over `&PgPool` today; the method keeps its behaviour as begin → `revise_in` → commit only on `Updated`;
  `RequirementEdit` (`:2268`) and its fields become `pub(super)`); the mark; `COMMIT`. **Lock order:** the
  requirement rows (parent `FOR SHARE` in `mint_in`, target `FOR UPDATE` in `revise_in`) are taken **before** the
  proposing item's lock, which only the `amends`/`withdraws` citation insert takes (its FK); never `key_share_item`
  first as `accept_draft` does (`pg/draft.rs:451-485`). That is MOD-135 M2's order (`docs/decisions/mod/mod-135.md:48`),
  so a close-out of the proposing item cannot cycle with this accept. **Mem**: one `self.write` closure, every
  refusal decided before the first write: new/split mints go through `State::mint_requirements` (all or none),
  amend/withdraw through `State::revise_requirement` (`mem.rs:11251`: CAS, withdrawn, item checks) plus the
  citation, and the whole accept restores its snapshot (draft marks included) on any refusal. There is no
  `check_requirement_mint`.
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
  `StoredRequirementDraft(r)` to it. The Backlog's `reveal` (`backlog/mod.rs:846-866`) answers `false` for it, as for
  `Requirement`.
- **D13 — Draft rows in the sub-tab.** `RequirementsSnapshot` (M1 D1) gains `drafts: Vec<StoredRequirementDraft>`:
  `requirement_drafts_touching(held project ids)` read through `backend.writer()` in `requirements::snapshot`;
  offline (no writer) none, as the waiting list. M1's `tree::Row` gains `Draft(DraftId)`; each view (workspace or
  project, `tree::Owner`) draws, above its first area, a dim `proposed by agents` header and one row per draft
  touching that owner: `✎ draft:9 amend W-PLT-1 · agy:FIX-1 · <why's first line>`. M1's `requirements.open`
  (`Enter`) on it emits `RevealTarget::RequirementDraft` (one path for both entries). D10 cursor string:
  `draft:<id>:<number>`. Not folded, not filtered away (a filter keeps every draft row).
- **D14 — The review surface: M3's modal and M1's forms (OQ1 → b, maintainer 2026-11-19).** No `DraftReview`
  form. `Enter` (waiting row or sub-tab row) → the sub-tab (M1 D13 reveal path: right entry,
  `SubTab::Requirements`) → `StoreRequest::RequirementDraftReview { scope, draft }` → its reply, and the sub-tab
  opens, by op: **new, split** → `NewRequirementModal::open_draft(..)` (`workspaces/requirements/new.rs`), which
  calls `open` then the private `begin_review(false)` (`new.rs:1101`) with `scope`, `refines` (the draft's target),
  `rows` (one per draft part, `kept: true`) and `priority` set: no describe, no rewrite request; **amend** → the
  `RequirementForm::amend` shape (`forms.rs:219`) with a new `FormTarget::AmendDraft { draft, id, key,
  expected_version }`, prefilled from the head overlaid with the draft; **withdraw** → `WithdrawForm` with a draft
  marker (the typed-key stage stays, the deciding-key stage is skipped: the proposing item decides). The
  operation, target, parent, area and version are fixed: in draft mode `Rewrite`, `Talk`, `Refines` (`p`) and
  `Area` (`a`) are inert, `Esc` closes and leaves the draft pending, the title reads `draft:9 · <op> <key> ·
  <proposer>`, and a stale head (`W-PLT-1 is at version 3 now; this draft is against 2: reject it, or ask for a
  new one`) shows as the notice, with `Enter`/`ctrl-s` answering the store's refusal. **Keep/drop (OQ2):**
  `↑↓ Space` keeps or drops each part; text editable per part (`e`). A split draft has no head, so a draft modal
  runs `headless`: every row is droppable, and the head-is-always-kept rule (`HEAD_IS_KEPT`, `toggle_keep`,
  `batch()`, `review_lines`, `cycle_area`'s `cursor == 0` branch, `render_edit`, all assuming `rows[0]` is the
  head) is bypassed. `ReviewRow` (`new.rs:239`) gains per-part `rationale` and `priority` (the typed path keeps its
  derivation). `Enter` sends `AcceptRequirementDraft` with the kept parts' texts; **no kept part sends
  `RejectRequirementDraft`** (the hint line says "no part kept: Enter rejects the draft"). The reject act
  (`Act::DraftReject`, `backlog.item.reject_draft`, default `ctrl-r`) rejects in the modal's review step and in both
  forms; it joins their stacks as `Layer::only(Context::BacklogItem, &[Act::DraftReject])` (the `ITEM_FORM`
  precedent, `keys/views.rs:1372`) in `COMPOSE_REQUIREMENT_REVIEW`, `REQUIREMENTS_FORM`, `REQUIREMENTS_WITHDRAW`:
  no new act or stack, so no key pin moves, and the modal or form declines the act when it holds no draft. Key
  labels read `views::COMPOSE_REQUIREMENT_REVIEW` at `new.rs:1627`, `:900`, `:1275`; the review hint
  (`REVIEW_HINT`), the title (`render`, `:1450`) and the crumb vary with draft mode. M3's typed path and its
  snapshots must not change.
- **D15 — Gate and requests.** Accept and reject pass the requirements maintainer gate (`requirements::gate` /
  `gate_after_read`, `htui/src/requirements.rs:1211`: the spec owner of the draft's `project_id` and, for a split
  accept, of every **kept** part's project, all specs read before any is claimed, as `mint_batch` does,
  `:1013-1027`; reject: the draft's project and every part's, OQ3) and `write_access` (`:1090`; offline: refused).
  Served by `requirements::serve` (`:758`, ten variants today; names in `REQUEST_NAMES`, `:280`):
  `StoreRequest::RequirementDraftReview { scope, draft: DraftId }` →
  `StoreReply::RequirementDraftReview(Box<RequirementDraftReview>)` (`{ draft: StoredRequirementDraft, proposer:
  String, target: Option<Requirement>, owner_slug, places: Vec<(String, String)>, stale: bool, maintainer: bool }`);
  `StoreRequest::AcceptRequirementDraft { scope, draft, texts: Vec<RequirementDraftText> }` and
  `StoreRequest::RejectRequirementDraft { scope, draft }` → `StoreReply::RequirementDraftDecided { draft: DraftRef,
  accepted: Option<Vec<String>> /* minted or revised keys */, snapshot: Option<Box<RequirementsSnapshot>> }` (the
  re-read, as `answer` re-reads after a write, `:1251`). `REQUEST_NAMES` goes 10 → 13; its test
  (`request_names_match_the_name_arms`, `:3042`) pins `is_tab_write` to `[3..7]` and `is_citation_write` to
  `[7..10]` (the new three join neither, so those ranges and the "ten" comment at `store_worker.rs:3706` are
  re-read); `StoreRequest::name()` (`store_worker.rs:2135`), `try_serve`'s OR-chain (`:3706`) and
  `RequirementsView::absorbs` (`requirements/mod.rs:465`) gain them. After either decision the **Workspaces tab
  sends one `StoreRequest::Waiting { scope }` itself** when the scope is non-empty (`backlog/writes.rs:160`
  `reread_waiting` is the Backlog's private sender; `app/update.rs` sends `Waiting` only on the refresh tick, `:392`,
  and a scope change, `:468`). The status line reads `draft:9 accepted: R-DRV-2, R-HTUI-4` / `draft:9 rejected`.
- **D16 — Pins that move (current numbers at `8cd8423d`).** Migrations (T2): the file is
  `0058_requirement_drafts.sql`; `migrations.rs` `TABLES` 72 → 74 (add `requirement_draft`, `requirement_draft_part`
  after `bundle_switch`, before `];` at `:146`, under `// 0058_requirement_drafts.sql (MOD-118 M4)`; the two
  prose messages `:216-239`, `:242-262` say 74 tables); applied list `:169` `…56, 57` → `…56, 57, 58` and its sentence
  `:196-197`; `Pending(57)` → 58 at `migrations.rs:4831`, `:4932`; `MigrationsPending(57)` → 58 at `:4941`, `:4964`;
  "fifty-seven" → "fifty-eight" and "0057_target_probed_by.sql" → "0058_requirement_drafts.sql" in the sentences at
  `:4832`, `:4933`, `:4942`, `:4965`, `:5117`; `connect.rs:140`, `:241` (`Pending(57)` → 58) and their messages `:141`,
  `:156-157`, `:242-243`; a new `migration_0058_creates_requirement_draft` beside `migration_0050_creates_item_draft`
  (`migrations.rs:11790`; the 0057 test at `:12413` is the template; Postgres checks CHECKs in name order, so
  `chk_requirement_draft_decided` fires before `_status`: a status test sets the decision columns). Unchanged:
  `MIRRORED_TABLES`, `connection__confirm`, every conformance `CASES` list (`pg_conformance.rs:111` is 465; M4's
  cases are a new list, `REQUIREMENT_DRAFT_CASES`); `PgStore::schema_version()` follows `MIGRATOR` (58). Tools
  (T3): `ALL: [&ToolDef; 20]` → 21 (`tools/mod.rs:60`; dispatch arm `:130`; module line `:27-38`; the doc comment
  `:1`, "twenty tools"; `the_table_is_the_pinned_order` `:296-323`, new name at `:320`), `host.rs:787-809`
  (`item_create` at `:807`: append `requirement_propose`), `tests/it/tools_permission.rs:116-127` (window
  `saturating_sub(8)` → 9, append the tool, reword `:127`), `tests/it/tools_read.rs:636` (`["transcript_read",
  "item_create", "requirement_propose"]`), `tests/it/tools_draft.rs:527` (`names.last() == "item_create"`, doc
  `:503`), `htui/src/agent_worker.rs:12060` (`mcp__htui__requirement_propose` after `item_create`; doc `:12003`), the
  `tools_list_per_scope_shape` snapshot (`htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`:
  a block after `item_create` at `:675`, `:1140`, `:1632`, the "promoted chat", "phase step" and "CLI phase step"
  shapes, not "fresh chat"), `docs/htui-mcp.md` (row `:96`, advertised table `:205`, prose `:217`). Item-less lists do
  not move (`host.rs:775`, `:1087`, `tools_command.rs:924`, `:948`, `tools_search.rs:997`, `agent_worker.rs:11844`).
  Keys (T5): none move, since no new act or stack is added (`CATALOGUE.len()` 295, `Context::ALL` 59, `DECLARED`
  135, `views.len()` 128, `VIEW_STACKS` 131, `HOSTED` 4 stay). `.sqlx`: one entry per new statement (about twelve),
  none for the extracted helpers.
- **D17 — Exhaustive matches every new variant meets** (the compiler finds them; this list is the review aid, at
  `8cd8423d`): `WaitingReason` — htui-worker `views.rs` `label` `:742-755`, the `working` filter `:1229-1239`, the
  test `since` match `:1992-2008`, the test `kind_of` `:3066-3077`; htui `state_cmd.rs` `From<WaitingReason> for
  ReasonDoc` `:856-872`, `row_doc` `:1258-1279` (has `_ =>`: add the arm or the JSON loses `draft`), its
  `EVERY_REASON: [WaitingReason; 10]` `:1355-1366` and tests `:1650`, `:1664`; `ui/overlay/waiting_list.rs` `enter`
  `:134-165`, `shown_text` `:257-275` (`if let`, widen). `RevealTarget` — `app/action.rs` `kind` `:224-231`, `key`
  `:235-243`; `backlog/mod.rs` `reveal` `:845-866`; `WorkspacesTab::reveal` `workspaces/mod.rs:2807-2848` (takes
  `Requirement` only; learns the draft). `StoreRequest` — `name()` `:2135`, `requirements::serve`'s arms,
  `try_serve` `:3706`, `request_names_match_the_name_arms`; `WorkspacesTab::on_reply`'s explicit reply list
  `workspaces/mod.rs:2290-2301`; `compose_reply` `requirements/mod.rs:1534` (keyed to `MINT_NAME`/`Minted`).
  `DraftSubject` — `views::draft_text`. M1's `tree::Row` — `Row::cursor` `:130`, `Row::parse` `:151`, `Row::anchor`
  `:115`, `tree::lines` `:616`, `Walk::areas` `:424` (the insertion point above the first area), `graph.rs`
  `GraphNode::of` `:76` and `link_of` `:224` (both exhaustive over `Row`), `RequirementsView::open`
  `requirements/mod.rs:664`, `restore_row`. `RequirementDraftOp` — both accepts, the tool's answer, `draft_text`.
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
**Fact-check amendments (2026-11-25, `8cd8423d`):**
- The stored type is `StoredRequirementDraft` (M3 owns `htui::requirements::RequirementDraft`, `requirements.rs:343`). D3's `RequirementDraftText` carries `position`, and `AcceptRequirementDraft.texts` is the kept subset (D7).
- Drop `State::check_requirement_mint` from the file list and checks: Mem accepts call `State::mint_requirements(batch, now)` (`mem.rs:11218`, snapshot-and-restore) and `State::revise_requirement` (`:11251`) plus the citation, the whole accept restoring its snapshot on a refusal (D7). The `mem_store::` check line stays for the new field and accept.
- Add `WorkerStore::requirement_areas(project: ProjectId) -> impl Future<Output = Result<Vec<RequirementArea>>> + Send` to `store/worker.rs:188` and its MemStore impl (`worker.rs:1110`); the two `htui-store` impls (`htui-store/src/worker.rs:129` PgStore, `:938` Writer) are T2's.
- Mem cascades: the one draft-level retain goes in `State::remove_project` (`mem.rs:7269`, called from `delete_project` `:7264` and `delete_workspace` `:7195`; it already builds `gone.runs`, `gone.requirements`, `gone.requirement_areas`): drop a draft whose `project_id` is gone, whose run is gone or whose target is gone; drop parts whose area is gone; null a part's `minted_id` for a gone requirement. `State.draft_numbers` is at `mem.rs:564` (init `:766`); the item-draft field is `drafts: Vec<Draft>` (`:562`).
- Only four `WaitingDraft {` literals exist: `store/draft/conformance.rs:746`, `mem/draft.rs:336`, `htui-store/src/pg/draft.rs:418`, `htui-worker/src/views.rs:3322`. `DraftSubject` derives `Debug, Clone, PartialEq, Serialize, Deserialize` (as `WaitingDraft`).
- The `check_enum` pin for `RequirementDraftOp` goes beside `model/mod.rs:451` (`DraftStatus::ALL`). Implementors: `git grep -nE 'DraftStore for'` (the `Writer` impl is path-qualified, `writer.rs:2583`).
- `REQUIREMENT_DRAFT_CASES` mirrors `DRAFT_CASES` (`draft/conformance.rs:40`; `run_draft_case` `:62`; `run_all_drafts` `:131`, bound `S: WriteStore + WorkerStore + DraftStore`; binding and count pin in `draft_store.rs`). Call the reads qualified, as `a_pending_draft_reaches_no_item_read` (`conformance.rs:632`) does, because `WorkerStore` mirrors the `ReadStore` reads: `WorkerStore::{requirements, requirement, requirement_refinements, requirement_coverage, requirement_revisions, requirement_versions}` plus the free `requirement_coverage_state(store, id)` (`traits.rs:5464`). D9's "versions" is `requirement_revisions` and `requirement_versions`.
- Case changes: `accept_split_mints_every_part_or_none` becomes `accept_split_mints_the_kept_parts_or_none` (a kept subset; a dropped part keeps `minted_id` NULL); add `accept_texts_must_name_existing_distinct_positions` and `accept_split_with_no_text_is_refused`.

- **Files**: `crates/htui-core/src/model/requirement_draft.rs` (CREATE), `crates/htui-core/src/model/mod.rs`
  (`pub mod`, re-exports, a `check_enum` test for `RequirementDraftOp` as `:423`'s), `crates/htui-core/src/model/ids.rs`
  (`DraftId` doc), `crates/htui-core/src/model/waiting.rs` (`DraftSubject`, `WaitingDraft.subject`),
  `crates/htui-core/src/store/draft.rs` (seven methods, refusal fns, unit test), `crates/htui-core/src/store/mod.rs`
  (re-exports), `crates/htui-core/src/store/mem.rs` (`State` fields `requirement_drafts: BTreeMap<DraftId,
  StoredRequirementDraft>`; cascades beside the `item_draft` retain sites near `:535`/`:4438`: project, run, step, area,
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

### T2: Migration `0058`, PgStore and `Writer` (after T1)
**Fact-check amendments:**
- The file is `0058_requirement_drafts.sql`. D1's DDL was probed verbatim on PG 18.7 over `0001..0057` (47 cases: each CHECK by name, boundaries, numbering interleaves across both tables, a refused insert burns a number). Side effect: `DROP TABLE item_draft` now fails (shared sequence default); harmless under forward-only migrations.
- `mint_in` exists (M3, `pg/write.rs:2302`): make it `pub(super)`; M3's `mint_requirements` (`:14045`) already calls it. `revise_in` is to extract, with `RequirementEdit` `pub(super)` (D7).
- `requirement_areas` for PgStore (`htui-store/src/worker.rs:129`) and `Writer` (`:938`).
- Writer's `DraftStore` impl is `writer.rs:2583`; templates: `pg_drafts.rs:123` (conformance), `:679` (close-out race), `:413` (cap), `:147`, `:449`; `pg/mod.rs:13-18` registration.
- A part's area cascades, so deleting another member project can drop a split's part; the accept's `texts` shape check is the guard.
- D16's pins are T2's.

- **Files**: `crates/htui-store/migrations/0058_requirement_drafts.sql` (CREATE, D1 verbatim plus comments);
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
  `migration_0058_creates_requirement_draft` (each CHECK by name, the shared sequence, the cascades);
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
**Fact-check amendments:**
- D6's order is the amended one (area, refines rules, withdrawn, stale). `resolve_requirement` has three refusals (`reads/requirement.rs:204-253`): add the bare `W-` key held by two scope rows (`invalid arguments: W-X is in several workspaces; name it as A or B`) with `an_ambiguous_workspace_key_is_invalid`.
- Area lookup is `WorkerStore::requirement_areas`; the parent's workspace is `WorkerStore::project(..).owner_workspace_id`; D16's tool pins carry current lines.
- `ItemView` fields append after `from_draft` (`reads.rs:179`); update the `ItemView` literals at `:844` and in the test at `:2455`; shed before `drafts` at `:615`; the module line is in `reads.rs:27-29` (there is no `reads/mod.rs`).
- Register `mod tools_requirement_propose;` between `tools_read` and `tools_search` in `tests/it/main.rs`; fixtures from `tools_draft.rs` (`step_scope` `:32`, `platform_step` `:54`, `host` `:74`, `leased_step` `:144`).
- Pins the plan did not list: `tools/mod.rs:1` and `:296-323`, `tools_draft.rs:527` (D16).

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
**Fact-check amendments:**
- `RowKey` ends in `reason`, so one step's two draft kinds do not interleave by number: item drafts first (by number), then requirement drafts (by number). `item_and_requirement_drafts_of_one_step_are_two_rows_by_number` asserts that order.
- Current lines are D17's. `serve_waiting` is `store_worker.rs:3300-3322` and `drafts_or_none` `:3279`; `state_cmd.rs:215` is the other production caller of `pending_drafts`. The draft loop in `views::waiting` is `views.rs:1186-1218`, `draft_text` `:1250-1258`.
- The demo fixture holds no drafts, so no existing snapshot should move; `cargo insta test` in this task's check is the proof.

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

### T5: Draft rows in the sub-tab; accept and reject through M3's modal and M1's forms (after T4, M1 and M3)

- **Files**: `crates/htui/src/requirements.rs` (snapshot `drafts`, `RequirementDraftReview`, three requests in `serve`,
  `REQUEST_NAMES` 10 → 13, gate per D15, unit tests); `crates/htui/src/store_worker.rs` (three `StoreRequest` and two
  `StoreReply` variants, `name()` arms, `try_serve`); `crates/htui/src/ui/tabs/workspaces/requirements/tree.rs`
  (`Row::Draft`, the `proposed by agents` group at `Walk::areas`, cursor, `anchor`, `parse`, `lines`, tests);
  `.../requirements/graph.rs` (`GraphNode::of`, `link_of` arms); `.../requirements/new.rs` (`open_draft`,
  `headless`, per-part `rationale`/`priority`, accept/reject send, draft-mode title, hints and inert acts);
  `.../requirements/forms.rs` (`FormTarget::AmendDraft`, `WithdrawForm` draft marker); `.../requirements/mod.rs`
  (`Enter` on a draft row, opening the review by op, `save()` for `AmendDraft`, `compose_reply`/`land` arms,
  `absorbs`, the reject act); `.../workspaces/mod.rs` (`reveal` takes `RevealTarget::RequirementDraft`, `on_reply`
  list, the `Waiting` re-request; `CLOSE_THE_FIELD_FIRST` while a form holds text); `crates/htui/src/keys/views.rs`
  (the three `Layer::only(Context::BacklogItem, &[Act::DraftReject])` additions of D14); `docs/htui-keys.md` only if
  `keys_file::reference_page` says so; `crates/htui/tests/it/workspaces_requirement_drafts.rs` (CREATE),
  `crates/htui/tests/it/main.rs`; snapshots `it__workspaces_requirement_drafts__*` (CREATE).
- **Types**: D3 (accept side), D14, D15. `NewRequirementModal::open_draft(review: &RequirementDraftReview, ..)`;
  `FormTarget::AmendDraft`; `ReviewRow { .., rationale: String, priority: Priority }`.
- **Tests first**: `requirements.rs` unit (over `Backend::memory(MemStore::demo())` plus a proposed draft):
  `the_snapshot_holds_the_drafts_touching_its_projects`; `offline_the_snapshot_holds_no_drafts`;
  `the_review_names_the_target_s_head_and_marks_it_stale`; `accept_is_gated_on_every_kept_project`;
  `reject_is_gated_on_every_part_project`; `accept_answers_the_keys_and_re_reads`; `a_stale_accept_lands_in_the_notice`;
  `reject_answers_decided`. `tree.rs`: `draft_rows_lead_the_view_they_touch` (a split shows in the workspace view and
  in agy's); `a_draft_row_cursor_parses_back`. `new.rs`: `a_draft_review_opens_without_describe_or_rewrite`;
  `a_split_draft_has_no_head_and_every_part_is_droppable`; `space_drops_and_keeps_a_part`;
  `enter_sends_the_kept_parts_texts`; `enter_with_no_part_kept_rejects`; `an_unedited_accept_sends_the_draft_s_text`;
  `rewrite_refines_and_area_are_inert_for_a_draft`; `ctrl_r_rejects_and_a_rebound_reject_key_works`; the typed path's
  existing tests unchanged. `forms.rs`/`mod.rs`: `an_amend_draft_form_is_prefilled_from_the_head_overlaid_with_the_draft`;
  `an_amend_draft_save_sends_accept_without_a_deciding_key`; `a_withdraw_draft_skips_the_deciding_key`. `views.rs`:
  `resolve(COMPOSE_REQUIREMENT_REVIEW, "ctrl-r")`, `REQUIREMENTS_FORM`, `REQUIREMENTS_WITHDRAW` → `[DraftReject]`,
  `ctrl-s` unchanged; `the_compiled_defaults_validate` green. Integration (`workspaces_requirement_drafts.rs`, harness
  over `register_all`): `enter_on_a_waiting_draft_row_opens_the_review_on_the_sub_tab` (snapshot `review_amend_120`);
  `accepting_a_split_with_one_part_dropped_mints_the_kept_ones` (snapshot `split_accepted_120`);
  `dropping_every_part_rejects`; `rejecting_leaves_no_row_on_either_list`; `esc_leaves_the_draft_pending`;
  `a_draft_row_in_the_tree` (snapshot `draft_row_100`).
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- requirements:: store_worker:: ui::tabs::workspaces:: keys:: app::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^workspaces_/) or test(/^reveal::/) or test(/^keys/) or test(/^no_hardcoded_keys::/) or test(/^waiting/))'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # the new it__workspaces_requirement_drafts__* only; no M3 snapshot moves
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
| M3's batch mint and `mint_in` are already on the tree | Certain | Re-extraction would conflict | Reused, not re-extracted (D7): `mint_in` goes `pub(super)`, the Mem accept calls `State::mint_requirements`; only `revise_in` is new |
| M3 named its batch element `htui::requirements::RequirementDraft` | Certain | Two types of one name in `requirements.rs` | Settled: M4's stored type is `StoredRequirementDraft` (maintainer rule: M4 renames, never M3's) |
| The modal and the forms assume a head row and a deciding-key stage | High | Rework of `new.rs`, `forms.rs` | D14's `headless` mode and draft marker; T5 keeps the typed path's tests and M3's snapshots unchanged |
| Migration number `0058` taken by another branch at collect | Medium | Renumber, pins move | Recorded under "Owed on the host" |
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

- `scripts/hr collect MOD-118`; `0058_requirement_drafts.sql` renumbers behind whatever lands first (with its pins).
- The merged-tree Postgres gate.
- A real agent session using `requirement_propose` (one of each kind) and a person accepting from the TUI.

## Decisions

The three open questions were decided by the maintainer on 2026-11-19 and are folded into D3, D7, D14 and D15:
- **OQ1 → (b):** M4 runs after M3 and reviews through the existing surfaces: new and split drafts open M3's modal at its review step, prefilled from the draft (no rewrite call); amend and withdraw drafts open M1's forms, prefilled. No separate `DraftReview` form.
- **OQ2 → keep or drop each part:** `↑↓ Space` keeps or drops a split's parts, text editable; the accept carries the kept subset (`AcceptRequirementDraft.texts` by `position`), mints those and no others in one transaction; dropping every part is a reject.
- **OQ3 → reject takes the same maintainer check as accept** (every part's project for a split).
- **Rename:** M3 landed `htui::requirements::RequirementDraft`; M4's stored type is `StoredRequirementDraft`.

Fact-check choices (plan decisions, not maintainer questions): the proposal's membership check stops at the reach and the accept's mint is the backstop (D6 step 6); the tool refuses a split part in a scope row; `WorkerStore::requirement_areas` is added; the Workspaces tab sends its own `Waiting` request.

## Verified claims

Fact-checked 2026-11-25 on `hr/MOD-118` at `8cd8423d` in four read-only slices (Gortex and `git grep`), plus a PG 18.7 probe of D1's DDL over migrations `0001..0057` (scratch DB, dropped). Current line numbers are in D1-D17 and the task amendments.

| Claim | Verdict | Evidence |
|---|---|---|
| Latest migration is `0052`; `0050_item_drafts.sql` holds `item_draft` with the CHECKs D1 quotes | moved | latest is `0057_target_probed_by.sql`, M4's is `0058`; the `0050` CHECKs match |
| `item_draft.number`'s sequence is `public.item_draft_number_seq` | verified | `pg_get_serial_sequence` probe |
| D1's DDL applies on PG 18; each CHECK refuses its bad row; numbers interleave across both tables; refused inserts leave gaps | verified | 47-case probe over `0001..0057`; CHECKs fire in name order (`_decided` before `_status`) |
| `DraftStore` has eight methods; implementors are MemStore, PgStore, `Writer` only | verified | `store/draft.rs:41`; `mem/draft.rs:24`, `pg/draft.rs:247`, `writer.rs:2583` (path-qualified: `git grep -nE 'DraftStore for'`) |
| `WorkerStore: RecorderStore + RelayStore + DraftStore` | moved | `store/worker.rs:188`, now also `+ ComponentStore` |
| MemStore numbers drafts from `State.draft_numbers` | moved | `mem.rs:564`, init `:766`, `mem/draft.rs:122-125` |
| `DraftId` doc names `item_draft.id`; `DraftRef` displays `draft:<n>` | verified | `ids.rs:146`; `model/draft.rs:45` |
| `pending_drafts` has two production callers | verified | `store_worker.rs:3322`, `state_cmd.rs:215` |
| Five `WaitingDraft { .. }` literals | FALSIFIED | four: `conformance.rs:746`, `mem/draft.rs:336`, `pg/draft.rs:418`, `views.rs:3322` |
| `WaitingReason` declares `Draft` last; `views::waiting`'s draft loop and `working` filter as described | moved | `views.rs:709-737`, `:1186-1218`, `:1229-1239` |
| Exhaustive `WaitingReason` matches and `row_doc`'s `_ =>` | moved | D17 lists current lines |
| `waiting_list.rs` `enter` is exhaustive, `shown_text` is an `if let` | moved | `:134-165`, `:257-275` |
| `RevealTarget` has five variants; `kind`/`key` exhaustive; Backlog `reveal` matches all | moved | `action.rs:175-243`, `backlog/mod.rs:845-866` |
| `item_create` is advertised on `scope.item_id.is_some()`, scrubs then caps, answers `out of scope: project X is not in this workspace` | verified | `tools/item_create.rs:51,65-112` |
| `tools::ALL` is 20; `store_error` maps `Constraint` → `refused: `, `Fenced` → `fenced: lease lost` | verified | `tools/mod.rs:60`, `:266-278`; no tool added by MOD-128/131/118 |
| `item_create`'s pins: `host.rs`, `tools_permission.rs`, `tools_read.rs`, `agent_worker.rs`, the snapshot | moved | D16 lists the current lines, plus three unlisted pins |
| `resolve_requirement` has two refusals | FALSIFIED | three (a bare `W-` key held by two scope rows), `reads/requirement.rs:204-253` |
| `ItemView` carries `drafts`, `drafts_truncated`, `from_draft`, filled for the own run only | verified | `reads.rs:171-179`, `:830` |
| `ReadReach` tells a member project from a scope row | verified | by the `@` slug (`reach.rs:20`) |
| `ReadReach` gives a parent's workspace membership | FALSIFIED | holds `home`, `workspaces`, `projects` only; use `WorkerStore::project(..).owner_workspace_id` (D6 step 6) |
| `WorkerStore` can list a project's areas | FALSIFIED | no `requirement_areas` on `WorkerStore`; added in T1/T2 (D6 step 5) |
| `mint_requirement` refuses in MOD-149's order, parent `FOR SHARE`, one transaction | verified | order: area, parent, outside reach, child area, withdrawn, duplicate, user, box (`pg/write.rs:2307-2386`; `mem.rs:11105-11150`) |
| M3 may have extracted the mint helper | verified | `mint_in` at `pg/write.rs:2302` (private), `mint_requirements` at `:14045`, `State::mint_requirements` `mem.rs:11218` |
| `revise_requirement(pool, ..)` opens its own transaction and can be reused as is | FALSIFIED | `pg/write.rs:2494-2639` over `&PgPool`; `RequirementEdit` (`:2268`) is private: T2 extracts `revise_in` and widens both |
| `amend_requirement` and `cite` do not check the deciding item's project | verified | only `items.contains_key` (Mem) and the FK (Pg) |
| `State::mint_requirement` decides every refusal before a counter moves; `check_requirement_mint` extraction | superseded | true (`mem.rs:11099-11211`); M3's snapshot-and-restore `mint_requirements` replaces the extraction |
| `accept_draft` takes `key_share_item` first; MOD-135 M2 takes requirement locks before the item | verified | `pg/draft.rs:451-485`; `docs/decisions/mod/mod-135.md:48` |
| Requirement writes are gated on the spec owner in the worker | verified | `requirements.rs:1211` (`gate`, `gate_after_read`), `:1090` (`write_access`) |
| `REQUEST_NAMES` is ten with `request_names_match_the_name_arms` | moved | `requirements.rs:280`, `:3042` |
| `ITEM_FORM` holds `Layer::view(BacklogItem, [DraftReject])` | verified | `keys/views.rs:1372`; `DraftReject` `ctrl-r`, name `reject_draft` (`catalogue.rs:2647`) |
| `REQUIREMENTS_FORM`'s shape; `Layer::only` may name another context's acts | verified | `views.rs:1112-1124`, `:1105`, `:1779` |
| `TABLES` is 65; `Pending(52)` pins | FALSIFIED | 72 and `Pending(57)`; D16 lists every line |
| `migration_0050_creates_item_draft` at `migrations.rs:11722` | moved | `:11790` |
| `DRAFT_CASES` is a 13-case list bound in `draft_store.rs` and `pg_drafts.rs` | verified | `conformance.rs:40`; `pg_drafts.rs:123` |
| `requirement_revision` has no CHECK on `reason` | n/a | the accept reuses the extracted SQL; `reason` `amended`/`withdrawn` is what `amend_requirement`/`withdraw_requirement` write |
| The demo fixture has no drafts, so no waiting snapshot moves | open | proved by T4's `cargo insta test` |
| `StoreReply` has no exhaustive match outside its dispatchers | verified | `observe_reply` `_ => {}` (`app/update.rs:697`); one explicit list, `WorkspacesTab::on_reply` (`workspaces/mod.rs:2290`) |
| `app/update.rs` sends one `Waiting` after a draft decision | FALSIFIED | only on the refresh tick and a scope change; the Backlog's `reread_waiting` (`backlog/writes.rs:160`) is private; the Workspaces tab sends its own |
| A stored type may be named `RequirementDraft` | FALSIFIED | M3's batch element holds it (`htui/src/requirements.rs:343`); renamed `StoredRequirementDraft` |
| M4 needs a new key stack and pin moves | FALSIFIED | the reject act joins three existing stacks; no pin moves (D14, D16) |
| Task independence | verified | T1 ∩ T2 none (T1 edits the two foreign `WaitingDraft` literals only); T3 ∩ T4 none (T3's `agent_worker.rs`, T4's `state_cmd.rs`); T3 ∩ T5 none; T4 ∩ T5 `app/action.rs`, `store_worker.rs` (serial, T4 first); every task on one serial lane |
