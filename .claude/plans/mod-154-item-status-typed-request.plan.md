# Plan: MOD-154 — `item_status` as a typed request

**Source:** `HANDOFF.md` (`MOD-154`), `docs/ANA-36.md` (§7.3, §8 Q4), `docs/REQUIREMENTS.md` (`R-ENT-8`, `R-MCP-2`, `R-ID-6`, `R-TUI-11`)
**Base commit:** `30dc8e5f` (`hr/MOD-154`)
**Routing:** `plan` path, `workflow` shape (`5` serial tasks across `htui-core`, `htui-store`, `htui-mcp`, `htui-orch`, `htui-worker`, `htui`), `Models: all inherit` (reviewer: `gemini-4-neon-high`).

---

## Shared Decisions (D1–D9)

- **D1 — Online-only `status_request` table (`0059_status_requests.sql`).**
  - Not mirrored (`MIRRORED_TABLES` unchanged, no cache migration; `PgStore::schema_version()` advances dynamically to `59` so mirrors rebuild once). Per `R-ID-6`, no `ReadStore` read, cache refresh, prompt section, scheduler, or index ever reads `status_request`.
  - Columns:
    - `id UUID PRIMARY KEY` (`StatusRequestId`, UUIDv7 minted by caller)
    - `item_id UUID NOT NULL REFERENCES item(id) ON DELETE CASCADE`
    - `run_id UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE`
    - `step_id UUID REFERENCES run_step(id) ON DELETE CASCADE` (nullable, reserved for MOD-136 coordinator)
    - `requested_status TEXT NOT NULL` — `CHECK (requested_status IN ('open', 'blocked', 'closed'))`
    - `resolution TEXT` — `CHECK (resolution IS NULL OR (requested_status = 'closed' AND resolution IN ('done', 'concluded', 'rejected', 'withdrawn', 'superseded', 'duplicate')))`
    - `reason TEXT NOT NULL` — `CHECK (btrim(reason) <> '' AND octet_length(reason) <= 2048)`
    - `status TEXT NOT NULL DEFAULT 'pending'` — `CHECK (status IN ('pending', 'accepted', 'rejected'))` (uses `DraftStatus`)
    - `decided_by UUID REFERENCES app_user(id)`
    - `decided_at TIMESTAMPTZ`
    - `decision_reason TEXT` — `CHECK (decision_reason IS NULL OR (status = 'rejected' AND octet_length(decision_reason) <= 1024))`
    - `created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()`
    - `CONSTRAINT chk_status_request_decided CHECK ((status = 'pending') = (decided_at IS NULL) AND (status = 'pending') = (decided_by IS NULL))`
  - Indexes: `idx_status_request_item (item_id, created_at, id)`, `idx_status_request_item_pending (item_id) WHERE status = 'pending'`, `idx_status_request_run (run_id, created_at, id)`, `idx_status_request_step (step_id)`.
  - `COMMENT ON TABLE` and `COMMENT ON COLUMN` for every column (matching `0050_item_drafts.sql` and `0058_requirement_drafts.sql`).
  - Does NOT consume `item_draft_number_seq` (status requests are not cited in documents as `draft:<n>`; identified by `StatusRequestId`).

- **D2 — Constants & Model (`htui-core::model::status_request`).**
  - `STATUS_REQUEST_REASON_MAX: usize = 2048`; `STATUS_REQUESTS_PER_RUN: usize = 20`; `decision_reason` reuses `DRAFT_REASON_MAX = 1024`.
  - `StatusRequestId` added via `id_newtype!` in `crates/htui-core/src/model/ids.rs`.
  - `StatusRequest` has hand-written `Debug` printing ids, statuses, resolution, and byte lengths of `reason`/`decision_reason` — NEVER the text itself (`StoreReply` redaction invariant).
  - `NewStatusRequest` has `id: StatusRequestId`, `requested_status: Status`, `resolution: Option<Resolution>`, `reason: String`, `step: StepId`.
  - `WaitingStatusRequest` in `crates/htui-core/src/model/waiting.rs` mirrors `WaitingDraft` with `item: ItemId`, `project: ProjectId`, `item_key: String`, `key_prefix: String`, `key_number: i32`, `run_id: RunId`, `run_queued_at: DateTime<Utc>`, `step_id: Option<StepId>`, `step_position: Option<i32>`, `step_attempt: Option<i32>`, `step_fanout_index: Option<i32>`, `step_fanned: bool`, `phase_name: String`, `request: StatusRequestId`, `requested_status: Status`, `resolution: Option<Resolution>`, `reason: String`, `created_at: DateTime<Utc>`, and `sort_canonical` by `(created_at, request)`.

- **D3 — `DraftStore` methods (7 new methods on `DraftStore`, implemented by `MemStore`, `PgStore`, `Writer`).**
  1. `propose_status_request(&self, fence: StepFence, new: NewStatusRequest) -> Result<StatusRequest>`:
     - Guard order (all before insert): step exists (`NotFound("run_step")`) & fence matches (`Fenced`) → run has an item (`status_request_needs_an_item_run()`) → `resolution.is_some() && requested_status != Status::Closed` (`status_request_resolution_needs_closed()`: `"a resolution goes with closed only"`) → `reason` trimmed non-blank, no NUL, ≤ 2048 bytes (`status_request_reason_refusal`) → run's total status requests < 20 (`status_request_cap_reached()`: `"this run has proposed 20 status requests, the most a run may"`).
     - Inserts pending row; NEVER mutates `item.status`, `item.resolution`, `item.version`, or `item_note` (MOD-11 I-4, R-ENT-8).
  2. `run_status_requests(&self, run: RunId) -> Result<Vec<StatusRequest>>`: all statuses of `run`, ordered by `(created_at, id)`. Only the proposing run (`item_read`) reads it.
  3. `item_pending_status_requests(&self, item: ItemId) -> Result<Vec<StatusRequest>>`: pending requests of `item`, ordered by `(created_at, id)`. Used by `Engine::close_out_preview`.
  4. `status_request(&self, id: StatusRequestId) -> Result<Option<StatusRequest>>`: single request for the TUI review modal.
  5. `pending_status_requests(&self, scope: &Scope) -> Result<Vec<WaitingStatusRequest>>`: pending requests whose `item.project_id` is in `scope.project_ids`, in `WaitingStatusRequest::sort_canonical` order.
  6. `accept_status_request(&self, id: StatusRequestId, by: UserId) -> Result<StatusRequest>`:
     - **Lock order (deadlock-free against `close_out_on`):** look up `item_id` for `id` (if missing → `NotFound("status_request")`), lock `item FOR UPDATE`, then lock `status_request FOR UPDATE` (re-check existence after lock).
     - Refusals (in order, before any write): unknown → `NotFound("status_request")`; not pending → `Constraint(status_request_decided(status))` (`"status request is already {status}"`); `requested_status == Status::Closed` → `Constraint(status_request_accept_closed())` (`"a closed status request is accepted through close-out"`); `item.status == Status::Closed` → `Constraint(status_request_item_closed(&item.key))` (`"item {} is closed"`).
     - Otherwise (`requested_status` is `Open` or `Blocked` on an `open` or `blocked` item): if `item.status != requested_status`, updates `item.status = requested_status` (no version bump, no revision, matching `WriteStore::transition`); marks `status_request` `accepted` with `decided_by = by`, `decided_at = clock_timestamp()` in the same transaction.
  7. `reject_status_request(&self, id: StatusRequestId, by: UserId, reason: Option<String>) -> Result<StatusRequest>`:
     - Refuses unknown (`NotFound("status_request")`), already decided (`Constraint(status_request_decided(status))`), or invalid `reason` (NUL or trimmed > 1024 bytes via `status_request_decision_reason_refusal`). Works for any `requested_status` (`open`, `blocked`, `closed`).

- **D4 — Close-out settles pending status requests atomically.**
  - Inside `PgStore::close_out_on` (`crates/htui-store/src/pg/write.rs`) and `State::close_out` (`crates/htui-core/src/store/mem.rs`), AFTER `item` is locked and moved to `closed` with `accept.resolution` (and before committing):
    - Every pending `status_request` of `item` with `requested_status = 'closed'` AND `(resolution IS NULL OR resolution = accept.resolution)` is marked `status = 'accepted'`, `decided_by = summary.created_by`, `decided_at = clock_timestamp()`.
    - Every other pending `status_request` of `item` is marked `status = 'rejected'`, `decided_by = summary.created_by`, `decided_at = clock_timestamp()`, `decision_reason = format!("item closed as {}", accept.resolution)`.
  - `close_out_on` NEVER reads `status_request` to decide whether or how to close (`R-ID-6` intact). No stale pending status requests survive close-out.

- **D5 — `item_status` MCP tool & `item_read` visibility.**
  - `item_status` keeps its exact input schema (`status`: `open|blocked|closed`, `reason`: string, `resolution`: optional `Resolution`, `deny_unknown_fields`).
  - Scrubs `reason` fail-closed (`scrubbed`), trims it, rejects empty (`"invalid arguments: reason is empty"`), NUL, > 2048 bytes (`"refused: reason is <n> bytes, the limit is 2048"`), and stray resolution (`"refused: a resolution goes with closed only"`).
  - Calls `DraftStore::propose_status_request`. Writes NO `item_note`. Never moves `item.status`.
  - Returns JSON: `{"request_id": "<uuid>", "requested_status": "<status>", "status": "pending"}` plus `"resolution": "<res>"` only when `resolution` is `Some`.
  - `DEF.description`: `"Proposes setting this step's item to open, blocked or closed as a typed status request a person accepts or rejects; never moves the status itself."`
  - `item_read` (`crates/htui-core/src/reads.rs`): adds `status_requests: Vec<StatusRequestView>` and `status_requests_truncated: bool` to `ItemView` (`skip_serializing_if`), populated ONLY when `own_run` is `Some(run)` (same rule as `drafts`/`requirement_drafts`). `fit_item` sheds `status_requests` before `requirement_drafts`.

- **D6 — Close-out preview & checklist (`htui-orch` + TUI `RunsTab`/`Checklist`).**
  - `ReadStore::close_out_checklist` stays pure (never touches `status_request`, preserving MOD-112 D8 and offline mirror isolation).
  - `htui_orch::closeout::Preview` gains `pub status_request: Option<ProposedStatus>` where `ProposedStatus` holds `{ id: StatusRequestId, resolution: Option<Resolution>, reason: String, step_label: Option<String> }` (hand-written `Debug` redacting `reason` to byte length).
  - `Engine::close_out_preview` reads `DraftStore::item_pending_status_requests(item)`, finds the **newest** pending request with `requested_status == Status::Closed` (last in `(created_at, id)` order), builds `step_label` from `reads.summaries` if `step_id` matches a step, sets `preview.status_request = Some(...)`, and if `req.resolution` is `Some(res)` AND `checklist.closable.contains(&res)`, sets `preview.resolution = res` (otherwise `preview.resolution` stays `checklist.proposed` — close-out law is never bypassed).
  - In `Checklist::lines`:
    - The `(proposed)` marker on row 0 compares `preview.resolution` against the effective proposed resolution (`status_request.resolution` when in `checklist.closable`, else `checklist.proposed`).
    - Right under row 0, when `preview.status_request` is `Some(req)`:
      - If `req.resolution` is `Some(res)` and in `checklist.closable`: dim line `"  requested {res}{by}: {reason}"`
      - If `req.resolution` is `Some(res)` and NOT in `checklist.closable`: warning line `"  requested {res}{by}: {reason} (not closable now)"`
      - If `req.resolution` is `None`: dim line `"  requested close{by}: {reason}"`
      where `{by}` is `" ({step_label})"` when `Some`, else `""`, and `reason` is single-lined (whitespace collapsed).
  - On `CommandOutcome::ClosedOut`, `BacklogTab` also re-reads `Waiting` so settled status-request rows disappear immediately.

- **D7 — Waiting-on-you list & `htui waiting --json`.**
  - `WaitingReason::StatusRequest(StatusRequestId)` declared after `RequirementDraft(DraftRef)`.
  - `WaitingReason::label()` returns `"status request"`.
  - Excluded from run-owning rows in `htui_worker::waiting` (same arm as `Landing | CloseOut | Draft(_) | RequirementDraft(_)`, so `working` count is unaffected).
  - `htui_worker::waiting` takes `status_requests: &[WaitingStatusRequest]` right after `drafts: &[WaitingDraft]`.
  - Row text: `request {status}[ ({resolution})]: {single-line reason}`. `since` = `created_at`. `step_label` = step's slot label when `step_id` is `Some`, else `""`.
  - `ReasonDoc::StatusRequest` (`"status_request"` in JSON) and `WaitingRowDoc::status_request_id: Option<StatusRequestId>` (`skip_serializing_if = "Option::is_none"`).
  - `serve_waiting` (`store_worker.rs`) and `answer_online` (`state_cmd.rs`) read `DraftStore::pending_status_requests` online (empty offline, softened via `drafts_or_none`).

- **D8 — TUI Status Request Review Modal (`BacklogTab`, zero new `Act`s).**
  - `RevealTarget::StatusRequest { id: StatusRequestId, item: ItemId, key: String }` routes as `RevealKind::Item` (`BacklogTab`).
  - `WaitingList::enter`: `WaitingReason::StatusRequest(id)` emits `RevealTarget::StatusRequest { id, item: row.item, key: row.item_key.clone() }`. `shown_text` appends ` - {key}: accept or reject` (same as `Draft` / `RequirementDraft`).
  - New stack in `crates/htui/src/keys/views.rs`:
    `pub const STATUS_REQUEST_CONFIRM: Stack<'static> = Stack::new(&[Layer::view(Context::BacklogItem, &[Act::DraftReject]), CONFIRM, MODAL]);`
    No new `Act`s in `keys/catalogue.rs` (catalogue count unchanged). Reuses `Act::ConfirmYes` (`y`), `Act::DraftReject` (`ctrl-r`), `Act::ConfirmNo` (`n`/`Esc`).
  - Three new `StoreRequest` / `StoreReply` pairs served in `crates/htui/src/item_writes.rs` (offline refused before reading, matching draft requests):
    - `StoreRequest::StatusRequestForm { id: StatusRequestId }` → `StoreReply::StatusRequestForm { request: StatusRequest, item_key: String, item_status: Status, step_label: Option<String> }` (refuses decided or unknown request before opening modal)
    - `StoreRequest::AcceptStatusRequest { id: StatusRequestId }` → `StoreReply::StatusRequestAccepted { id: StatusRequestId, item: ItemId, item_key: String, status: Status, moved: bool }`
    - `StoreRequest::RejectStatusRequest { id: StatusRequestId }` → `StoreReply::StatusRequestRejected { id: StatusRequestId, item_key: String }`
  - Modal behavior (`crates/htui/src/ui/tabs/backlog/status_request.rs`):
    - Shows title `"Status request"`, item key + requested move (`<KEY>: open → blocked` / `<KEY>: already blocked` / `<KEY>: close as <res>` / `<KEY>: close`), optional `from: <step_label>`, wrapped `reason: <reason>`, and note line:
      - If `item_status == Status::Closed`: warning `"item is closed; reject this request to dismiss it"` (`ConfirmYes` disabled/refused with error).
      - Else if `requested_status == Status::Closed`: dim `"accepting opens the close-out checklist"`.
    - Keys:
      - `ConfirmYes` (`y`): if `item_status == Status::Closed`, show error; else if `requested_status == Status::Closed`, close modal and call `self.reveal(&RevealTarget::CloseOut { item, key }, ctx)`; else send `StoreRequest::AcceptStatusRequest { id }` (busy while in flight).
      - `DraftReject` (`ctrl-r`): send `StoreRequest::RejectStatusRequest { id }` (busy while in flight).
      - `ConfirmNo` (`n`/`Esc`): close modal, leave pending.
    - On `StatusRequestAccepted`: close modal, emit status notice, re-read items + selected item (if selected) + `Waiting`.
    - On `StatusRequestRejected`: close modal, emit status notice, re-read `Waiting`.
    - On `Failed` naming `already accepted`/`already rejected` or `NotFound("status_request")`: close modal with notice and re-read `Waiting` (matching `decided_elsewhere`).

- **D9 — Repo Gotchas:**
  - Never run `cargo sqlx prepare` without `-- --all-features --all-targets`; run inside `crates/htui-store` against migrated scratch DB `htui_prepare_check` on `postgres://postgres@localhost:5439/htui_prepare_check`.
  - Never use the forbidden literal starting with `z` and ending in `eta` anywhere in code, tests, or comments (`htui-agent/tests/extensibility.rs`).
  - Run both `--all-features` AND featureless `cargo clippy` on touched crates, plus `cargo doc --no-deps --all-features` with `RUSTDOCFLAGS='-D warnings'`.
  - Integration tests use `cargo nextest run -p <crate> --all-features -E 'binary(it) and test(/^<module>::/)'` or `cargo test -p <crate> --all-features --test it <module>::`; `--no-fail-fast` goes BEFORE `--`.
  - Never run `bash scripts/gate.sh`.

---

## Verified Claims Table

| Claim | Verdict | Evidence |
|---|---|---|
| Latest Postgres migration is `0058_requirement_drafts.sql`; next is `0059` | Verified | `ls crates/htui-store/migrations/` ends at `0058_requirement_drafts.sql` |
| Migration count `58` is pinned in `connect.rs` (3 sites) and `migrations.rs` (5 sites + `TABLES` + version list) | Verified | Gortex text search `58` in `crates/htui-store/tests/it/`: `connect.rs:140,155,241`; `migrations.rs:147,173,4838,4939,4948,4971,5123` |
| `PgStore::schema_version()` derives version from embedded migrations | Verified | Gortex search `58` in `crates/htui-store/src/pg/mod.rs` returned 0 code pins |
| `DraftStore` has exactly 3 implementors: `MemStore`, `PgStore`, `Writer` | Verified | Gortex search `DraftStore for`: `mem/draft.rs:34`, `pg/draft.rs:250`, `writer.rs:2583` |
| `NewDocument.created_by` is a non-optional `UserId` available in `PgStore::close_out_on` and `State::close_out` | Verified | `crates/htui-core/src/model/document.rs:135` (`pub created_by: UserId`) |
| `item_status` currently delegates to `note::write` and uses MOD-144's 3-variant `Status` enum | Verified | `crates/htui-mcp/src/tools/status.rs:1-82` |
| `item_status` description is pinned in 2 places: `tools_search.rs:956` and `htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap:301` | Verified | Gortex read of `tools_search.rs:956` and snapshot line 301 |
| `htui_worker::waiting(` has 4 external call sites | Verified | Gortex search `htui_worker::waiting(`: `target_collect.rs:663`, `state_cmd.rs:225`, `store_worker.rs:3409`, `state_cli_pg.rs:272` |
| Exhaustive `WaitingReason` matches live in `views.rs`, `state_cmd.rs`, `waiting_list.rs` | Verified | Gortex search `WaitingReason::Draft`: `views.rs:1194,1245,2030,3102`, `state_cmd.rs:878,1273`, `waiting_list.rs:142,265` |
| Exhaustive `RevealTarget` matches live in `action.rs`, `backlog/mod.rs`, `workspaces/mod.rs` | Verified | Gortex search `RevealTarget::`: `action.rs:232,243`, `backlog/mod.rs:845`, `workspaces/mod.rs:2850` |
| `closeout::Preview` struct literals live in `closeout.rs`, `engine.rs`, `runs.rs`, `runs/checklist.rs` | Verified | Gortex search `Preview {`: `closeout.rs:99,1063,1164`, `engine.rs:4241`, `runs.rs:5677,5712,5815,5911,6069,9420,9432,9446`, `checklist.rs:512,897` |
| `Act::DraftReject` already exists in `keys/catalogue.rs` (`ctrl-r`), so `STATUS_REQUEST_CONFIRM` needs 0 new `Act`s | Verified | Gortex search `DraftReject` in `keys/catalogue.rs:1068` and `keys/views.rs:1379` |
| Tasks T1–T5 run serially on one checkout (`hr/MOD-154`); file ownership is explicit per task | Verified | Serial lane via `task_lane.py` |

---

## Tasks

### Task T1: Status request model, `DraftStore`, `MemStore`, migration `0059`, `PgStore`, `Writer`, `.sqlx`, conformance
- **Files:** `crates/htui-core/src/model/ids.rs`, `crates/htui-core/src/model/status_request.rs` (new), `crates/htui-core/src/model/waiting.rs`, `crates/htui-core/src/model/mod.rs`, `crates/htui-core/src/store/draft.rs`, `crates/htui-core/src/store/draft/status_request_conformance.rs` (new), `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/mem/draft.rs`, `crates/htui-store/migrations/0059_status_requests.sql` (new), `crates/htui-store/src/pg/status_request.rs` (new), `crates/htui-store/src/pg/mod.rs`, `crates/htui-store/src/pg/draft.rs`, `crates/htui-store/src/pg/write.rs`, `crates/htui-store/src/writer.rs`, `crates/htui-store/.sqlx/*`, `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/connect.rs`, `crates/htui-store/tests/it/pg_drafts.rs`.
- **Action:**
  - Implement D1–D4: `StatusRequestId`, `StatusRequest`, `NewStatusRequest`, `WaitingStatusRequest`, constants & refusal helpers, the 7 `DraftStore` methods on `MemStore`/`PgStore`/`Writer`, `0059_status_requests.sql`, atomic close-out settlement in `PgStore::close_out_on` and `State::close_out`, `.sqlx` query cache updates, migration count pin updates (`58` → `59`, `TABLES` + version list), and conformance + Postgres concurrency/migration tests (`status_request_conformance.rs`, `migrations.rs`, `pg_drafts.rs`).
- **Check:**
  ```bash
  psql postgres://postgres@localhost:5439/postgres -c "DROP DATABASE IF EXISTS htui_prepare_check; CREATE DATABASE htui_prepare_check;" && DATABASE_URL=postgres://postgres@localhost:5439/htui_prepare_check sqlx migrate run --source crates/htui-store/migrations && cargo nextest run -p htui-core --all-features --no-fail-fast -E 'test(/status_request|draft|close_out/)' && cargo nextest run -p htui-store --all-features --no-fail-fast -E 'binary(it) and test(/^(migrations|connect|pg_drafts)::/)' && (cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_prepare_check cargo sqlx prepare --check -- --all-features --all-targets)
  ```

### Task T2: `item_status` MCP tool, `item_read` `status_requests`, and `docs/htui-mcp.md`
- **Files:** `crates/htui-core/src/reads.rs`, `crates/htui-mcp/src/tools/status.rs`, `crates/htui-mcp/src/tools/note.rs`, `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`, `crates/htui-mcp/tests/it/tools_backlog.rs`, `crates/htui-mcp/tests/it/tools_search.rs`, `docs/htui-mcp.md`.
- **Action:**
  - Implement D5: update `item_status` to scrub & validate `reason` (`<= 2048`, non-blank, no NUL), check stray resolution, call `DraftStore::propose_status_request`, and return `{"request_id", "requested_status", "resolution"?, "status": "pending"}`. Update `DEF.description` and snapshot + `tools_search.rs`. Update `tools_backlog.rs` tests. Add `StatusRequestView`, `status_requests`, `status_requests_truncated` to `ItemView` in `reads.rs` (only for `own_run`, shed before `requirement_drafts`). Update `docs/htui-mcp.md`.
- **Check:**
  ```bash
  cargo nextest run -p htui-core --all-features --no-fail-fast -E 'test(/reads::/)' && cargo nextest run -p htui-mcp --all-features --no-fail-fast
  ```

### Task T3: `htui-orch` close-out preview, `htui-worker` waiting classifier, `htui waiting --json`, and workspace compile arms
- **Files:** `crates/htui-orch/src/closeout.rs`, `crates/htui-orch/src/engine.rs`, `crates/htui-worker/src/views.rs`, `crates/htui-worker/tests/it/target_collect.rs`, `crates/htui/src/state_cmd.rs`, `crates/htui/src/store_worker.rs`, `crates/htui/tests/it/state_cli_pg.rs`, plus minimal compiling arms/fields in `crates/htui/src/ui/overlay/waiting_list.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs`.
- **Action:**
  - Implement D6 (backend) & D7: add `ProposedStatus` and `Preview.status_request`, populate in `Engine::close_out_preview` from newest pending `Closed` request; add `WaitingReason::StatusRequest(StatusRequestId)` and `status_requests: &[WaitingStatusRequest]` to `htui_worker::waiting`; add `ReasonDoc::StatusRequest` and `WaitingRowDoc::status_request_id` in `state_cmd.rs`; wire `DraftStore::pending_status_requests` in `serve_waiting` and `answer_online`; add minimal compiling match arms/fields in `htui` UI modules so the workspace compiles cleanly. Add unit & integration tests across `htui-orch`, `htui-worker`, `htui`.
- **Check:**
  ```bash
  cargo nextest run -p htui-orch --all-features --no-fail-fast -E 'test(/close_out|closeout/)' && cargo nextest run -p htui-worker --all-features --no-fail-fast -E 'test(/views::|target_collect::/)' && cargo nextest run -p htui --all-features --no-fail-fast -E 'test(/state_cmd::|serve_waiting|state_cli_pg::/)'
  ```

### Task T4: TUI close-out checklist proposed resolution & reason display
- **Files:** `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `crates/htui/src/ui/tabs/backlog/mod.rs`.
- **Action:**
  - Finish D6 (TUI): update `Checklist::lines` `(proposed)` marker and render the dim/warning `requested ...` reason line under row 0; update `runs.rs` tests; on `CommandOutcome::ClosedOut`, re-read `Waiting` in `BacklogTab` so settled status requests clear from the waiting list immediately.
- **Check:**
  ```bash
  cargo nextest run -p htui --all-features --no-fail-fast -E 'test(/runs::|checklist::/)'
  ```

### Task T5: TUI waiting-on-you `StatusRequest` reveal & Backlog review modal
- **Files:** `crates/htui/src/app/action.rs`, `crates/htui/src/keys/views.rs`, `crates/htui/src/ui/overlay/waiting_list.rs`, `crates/htui/src/store_worker.rs`, `crates/htui/src/item_writes.rs`, `crates/htui/src/ui/tabs/backlog/status_request.rs` (new), `crates/htui/src/ui/tabs/backlog/mod.rs`, `crates/htui/src/ui/tabs/backlog/writes.rs`, `crates/htui/src/ui/tabs/backlog/tests/writes.rs`.
- **Action:**
  - Implement D8: add `RevealTarget::StatusRequest`, `WaitingList` enter & `shown_text`, `STATUS_REQUEST_CONFIRM` stack in `keys/views.rs` (reusing `Act::ConfirmYes`, `Act::DraftReject`, `Act::ConfirmNo`), `StoreRequest`/`StoreReply` variants & `item_writes.rs` handlers, `status_request.rs` modal, `BacklogTab` wiring (accept non-closed, open close-out on closed, reject, closed-item guard, decided-elsewhere handling, re-read `Waiting` & items), and comprehensive tests in `waiting_list.rs`, `item_writes.rs`, `status_request.rs`, `tests/writes.rs`, `keys/views.rs`, `app/action.rs`.
- **Check:**
  ```bash
  cargo nextest run -p htui --all-features --no-fail-fast -E 'test(/waiting_list::|item_writes::|status_request::|backlog::|keys::views::|app::action::/)'
  ```
