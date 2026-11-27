# Plan: MOD-136 M1 - Coordinator runs and item-less scopes in the store

**Source PRD**: `.claude/prds/mod-136-coordinator-turns.prd.md`
**Selected Milestone**: 1 - Coordinator runs and item-less scopes in the store
**Status**: complete (5315ae8c5..f500bd68d, 2026-11-27; review fix round F1 applied)
**Complexity**: Large (one Postgres migration, no cache migration; six tasks over htui-core, htui-store,
htui-agent, htui-worker, htui-orch, htui-mcp, htui)

## Summary
A run of the new kind `coordinator` is an item-less turn owned by a project, or by a workspace through its scope
row. `WriteStore::start_coordinator_run` mints the run and its one step (agent, model; the opening goes
through the existing `record_opening`), and refuses a second live turn per owner by naming the live one
(D4, backed by `uq_run_coordinator_live`). Every graph-run reader keeps skipping it, the top bar's counts
leave it out, and its activity events read as a conversation. A coordinator turn's pending permission
request is a waiting row with no item (its drafts wait for M2, S7). `ToolScope` names a coordinator owner, and a `coordinator` agent/model
setting exists per project and per workspace scope row (D1). Nothing hosts a turn yet (M3), and no coordinator
tool exists (M2).

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| Item-less run writer | `crates/htui-core/src/model/run.rs` `ChatRunSpec`, `ChatRunSpec::mint`; `crates/htui-store/src/pg/write/items_agents.rs` `PgStore::start_chat_run_impl`; `crates/htui-core/src/store/mem/items.rs` `State::start_chat_run` | One spec minted in Rust (ids, one clock reading cut to microseconds); one transaction inserts `run` then `run_step` with `ON CONFLICT (id) DO NOTHING`; MemStore checks the same references and answers the same `Constraint` sentences |
| CHECK and partial index change | `crates/htui-store/migrations/0052_subgraph_nodes.sql` | `DROP CONSTRAINT run_status_check` then re-add under the same name; `DROP INDEX`/`CREATE UNIQUE INDEX ... WHERE kind = ... AND status IN (live)`; `CREATE OR REPLACE FUNCTION` copied whole; `COMMENT ON` every new object; header names the mirror and `schema_version` |
| Index def pinned to Rust | `crates/htui-store/tests/it/migrations.rs` `uq_run_item_live_matches_run_status_is_active` | `pg_get_indexdef`, quoted literals compared with `RunStatus::ALL.filter(is_active)` |
| Refusal sentences | `crates/htui-core/src/store/traits.rs` `workspace_has_live_run` | `pub fn` building the sentence, wrapped in `StoreError::Constraint` by both stores |
| Conformance | `crates/htui-core/src/store/conformance.rs` `CASES`, `conformance/dispatch.rs` `run_case_inline`; `conformance/workspace_scope.rs` `workspace_delete_refuses_while_a_scope_row_run_is_live` | A named case in the list, one boxed arm, count pins in `crates/htui-core/tests/it/mem_store.rs` and `crates/htui-store/tests/it/pg_conformance.rs` |
| Waiting rows that own no run | `crates/htui-worker/src/views.rs` `waiting` (the `Draft` and `StatusRequest` loops, the `owning` filter) | A row keyed by `RowKey`, left out of `owning` so `working` stays the count of active runs with no row |
| AgentModel setting | `crates/htui-core/src/prompt/settings.rs` `SettingKey::LightModel`, `resolve_light_model`, `light_model_of`; `crates/htui/src/ui/tabs/settings/prompt.rs` `cycle_choice` | Key in byte order, discriminant indexes `SPECS`; shape-only validation; the row cycles through the enabled agents' models, then clears |
| Errors | `StoreError::Constraint` (references, owner mismatch), `StoreError::NotFound` | No new error variant |
| Tests | `crates/htui-core/src/store/conformance/items.rs` `start_chat_run_mints_chat_rows`; views unit tests in `views.rs`; `waiting_list.rs` `Bench` | Conformance over MemStore and PgStore; pure views tests with hand-built inputs; overlay tests through `Bench` |

## Shared decisions
- **S1 Run kind.** `RunKind::Coordinator` = `"coordinator"`, declared after `Chat` (`RunKind::ALL` order). Doc:
  "a coordinator turn (`R-ORCH-14`), `item_id` null, owned by a project or a workspace's scope row".
  The label word is `coord` (`label::run_kind`): the Runs grid's kind column is 6 cells (`RUN_GRID[0]`), so `coordinator` would clip to `coord…` (claim 9). `as_str` stays `coordinator`.
- **S2 Migration `0062_coordinator_runs.sql`** (T1). Forward-only. (a) `run_kind_check` dropped and re-added as
  `CHECK (kind IN ('graph','chat','coordinator'))`. (b) `chk_run_coordinator_itemless CHECK (kind <> 'coordinator' OR item_id IS NULL)`. (c)
  `CREATE UNIQUE INDEX uq_run_coordinator_live ON run (project_id) WHERE kind = 'coordinator' AND status IN ('queued','running','awaiting_approval','stopped','waiting')`
  (D4; the scope row's `project_id` makes it one per workspace too). (d) `CREATE OR REPLACE FUNCTION activity_event_write`,
  0036's body verbatim except `chat` = `COALESCE(v_run.kind <> 'graph', false)` (S6). `uq_run_item_live` is untouched. No
  cache migration (the mirror has no CHECKs and no new column); `schema_version` moves to 62, so each box rebuilds its
  mirror once. Pins: the six `Pending(61)`/`MigrationsPending(61)` sites plus three numeric and the prose pins listed in T1 (claim 3).
  No new table, so `TABLES` and the `connection__confirm` snapshot do not move. Renumber at `scripts/hr collect` if 0062 is taken.
- **S3 Owner.** In `htui-core/src/model/run.rs`, re-exported from `model`:
  `pub enum CoordinatorOwner { Project(ProjectId), Workspace { workspace: WorkspaceId, scope_row: ProjectId } }`
  (`Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize`), with `const fn project(self) -> ProjectId`
  (the project or the scope row: `run.project_id`) and `const fn workspace(self) -> Option<WorkspaceId>` (`run.workspace_id`).
  A store refuses `Project(p)` when `p` is a scope row, and `Workspace { workspace, scope_row }` unless `scope_row`'s
  `owner_workspace_id` is `workspace`, with `traits.rs` sentences `coordinator_owner_is_a_scope_row(slug)` ("`@platform` is a
  workspace's scope row: its coordinator is the workspace's") and `coordinator_owner_not_the_scope_row(slug, workspace)`.
- **S4 Writer.** `pub const COORDINATOR_PHASE: &str = "coordinator"` (`run_step.phase_name`).
  `pub struct CoordinatorRunSpec { run_id, step_id, owner: CoordinatorOwner, target_box_id: BoxId, started_by: UserId, agent_id: AgentId, model: String, started_at }`
  with `CoordinatorRunSpec::mint(owner, target_box_id, started_by, agent_id, model)` (ids and clock as `ChatRunSpec::mint`).
  `pub enum CoordinatorStart { Started, Live { run: RunId, step: StepId } }`.
  `WriteStore::start_coordinator_run(&self, spec: &CoordinatorRunSpec) -> Result<CoordinatorStart>` writes, in one
  transaction, `run(kind 'coordinator', item_id NULL, mode 'manual', status 'running', target_box_id = executing_box_id = spec.target_box_id, workspace_id = owner.workspace(), project_id = owner.project())`
  and its one `run_step` (position 0, attempt 1, fanout 0, `COORDINATOR_PHASE`, agent, model, `running`). The run insert is
  `ON CONFLICT DO NOTHING RETURNING id` (no target: it covers the primary key and `uq_run_coordinator_live`). No row
  back: the same `run_id` already stored answers `Started` (replay); else the owner's live coordinator run and its
  step answer `Live`. A turn ends through the existing `finish_chat_run`; its opening through `record_opening`.
  Minted `running` with no lease, as a chat (the TUI host, M3); M3 adds the executor host.
- **S5 Readers.** Item-keyed readers already filter `kind = 'graph'` or `item_id` and stay as they are. `active_runs` (Pg,
  Mem, Cache) adds `kind <> 'coordinator'`, so the top bar's active count and `WaitingView::working` leave coordinator
  turns out (chat runs still count, review L6). `workspace_live_runs` and `workspace_run_counts` (Pg `pg/write/runs.rs`,
  Mem `write_store.rs`) add the same filter, so a workspace stop (`htui stop --wait`, `stop_report`, the Workspaces
  overview) neither waits on nor lists a turn it never stops (claim 13). A running turn keeps taking one box slot
  (`slot_full`, Mem `claim_run`, `running_runs_on_box`), as a chat does today: it is an agent session on that box. A
  workspace delete keeps refusing while a scope-row run of any kind is live (no change, a conformance case pins it).
  The full reader audit is in "Run-reader audit" below.
- **S6 Activity.** `ActivityEvent::chat` means "an item-less conversation": `run.kind` is `chat` or `coordinator`
  (Pg through S2 (d), Mem in `State::activity_event` as `row.kind != RunKind::Graph`), so the feed replays a coordinator
  turn's step rather than marking it deleted.
- **S7 Waiting subject.** In `htui-core/src/model/waiting.rs`, re-exported from `model`:
  `pub enum WaitingSubject { Item { item: ItemId, item_key: String, key_prefix: String, key_number: i32 }, Coordinator(CoordinatorOwner) }`
  (`Debug, Clone, PartialEq, Eq, Serialize, Deserialize`) with `fn item(&self) -> Option<ItemId>` and `fn item_key(&self) -> &str`
  (empty for a coordinator). `WaitingPermission` replaces `item`, `item_key`, `key_prefix` and `key_number` with
  `subject: WaitingSubject`; `project` stays (the run's project for a coordinator). `WaitingDraft` and
  `WaitingStatusRequest` are unchanged in M1: `propose_draft`/`propose_requirement_draft` refuse any item-less run
  (`draft_needs_an_item_run`, both stores, pinned by conformance), so a coordinator's drafts, their waiting rows and the
  relaxed check land in M2 with D5's target-item column and the draft tool (fact-check claim 21).
- **S8 Listing rule.** A coordinator turn's pending `step_permission` is listed while its run is `running` and either holds no
  lease (the TUI host, M3) or holds a live lease under the request's owner (the item-run rule; the executor host, M3).
  A coordinator turn's draft is not listed in M1 (S7). A chat run's request or draft is never listed (plan D4,
  unchanged). The TUI's waiting scope is widened to the scope row (`serve_waiting`), so a workspace coordinator's rows
  come through it; the CLI widens only for a whole-workspace target.
- **S9 Waiting row.** `WaitingRow` replaces `item` and `item_key` with `subject: WaitingSubject` (accessors `item()`,
  `item_key()`). A coordinator row's `display_key` is `KeyQualifier::coordinator(project)` = `"<slug> coordinator"`
  (`api coordinator`, `@platform coordinator`). It sorts first in its project (empty key, no item), then by run, step and
  reason. It never owns a run in `owning` (S5 keeps its run out of `active`). The overlay's `RowId` becomes
  `(Option<ItemId>, Option<RunId>, Option<StepId>, WaitingReason)`. `Enter` on a coordinator row emits
  `RevealTarget::Coordinator { owner, run, step, key }` (`key` = the display key), routed by `RevealKind::Coordinator` to
  the Chat tab, which in M1 focuses itself and says `"<key>: no coordinator conversation is open here"` (M3 binds it to
  the conversation, D7). `htui waiting --json`: item rows keep their bytes in `rows`; coordinator rows go to a new
  top-level `coordinator_rows` array, so `version` stays 1 (adding a field is not breaking under `docs/htui-cli.md`
  "Versioning"; making `item_id` nullable would be, fact-check claim 25).
- **S10 Tool scope.** `ToolScope.coordinator: Option<CoordinatorOwner>`, declared after `toolbox_writes`: `Some` only
  with `item_id: None`; every scope built today passes `None`. `ToolScope::coordinator_owner(&self) -> Option<CoordinatorOwner>`.
  Advertisement is unchanged in M1 (M2 adds the coordinator's tools); no runtime builds a coordinator scope before M3.
- **S11 Setting.** `SettingKey::Coordinator` = `"coordinator"`, discriminant 4 (byte order: after `compete_fan_out`; every later
  key moves up one, `ALL` and `SPECS` hold 20), `project_key: Some("coordinator")`, `SettingKind::AgentModel`,
  `min 1`, `max LIGHT_MODEL_MAX_CHARS`, `Rungs::PROJECT` only, doc "The agent and model this project's coordinator
  runs on; unset gives the close-out checklist alone." `resolve_coordinator(project: Option<&Value>) -> Option<LightModel>`
  reads `project.settings` through `light_model_of`; `None` (unset, `null` or malformed) is "no agent part". The
  workspace coordinator's setting is the same key on the workspace's scope row.
- **S12** No task writes the lowercase literal "zeta" (`htui-agent/tests/extensibility.rs`).

## Files to Change
| File | Action | Task |
|---|---|---|
| `crates/htui-store/migrations/0062_coordinator_runs.sql` | CREATE | T1 |
| `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/connect.rs` | UPDATE | T1 (0062 tests, Pending pins) |
| `crates/htui-core/src/model/{run.rs,mod.rs,waiting.rs,activity.rs}` | UPDATE | T1 |
| `crates/htui-core/src/store/mem/{index_activity.rs,relay.rs}`, `crates/htui-core/src/store/conformance/relay_follow_ups.rs` | UPDATE | T1 (subject, mechanical; Mem activity flag) |
| `crates/htui-store/src/pg/relay.rs` | UPDATE | T1 (subject, mechanical); T3 (coordinator arm, SQL) |
| `crates/htui-worker/src/views.rs` | UPDATE | T1 (skip coordinator subjects); T4 (rows) |
| `crates/htui/src/ui/kit/label.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/traits.rs`, `crates/htui-core/src/store/mem/{items.rs,write_store.rs,handle.rs}`, `crates/htui-store/src/pg/{write.rs,write/items_agents.rs,write/runs.rs,read.rs}`, `crates/htui-store/src/cache/read.rs`, `crates/htui-store/src/writer.rs`, `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs` | UPDATE | T2; T3 (`traits.rs` doc) |
| `crates/htui-core/src/store/conformance.rs`, `conformance/dispatch.rs`, `conformance/coordinator.rs` (CREATE), `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/tests/it/{pg_conformance.rs,cache.rs}` | UPDATE | T2; T3 (one more case) |
| `crates/htui-store/.sqlx/*` | UPDATE | T2, then T3 |
| `crates/htui-core/src/model/key.rs`, `crates/htui/src/{state_cmd.rs,app/action.rs,app/mod.rs}`, `crates/htui/src/ui/overlay/{waiting_list.rs,leave.rs}`, `crates/htui/src/ui/header.rs`, `crates/htui/src/ui/tabs/{chat/mod.rs,backlog/mod.rs}`, `crates/htui/src/store_worker/tests/waiting.rs`, `crates/htui/tests/it/state_cli_pg.rs`, new snapshots, `docs/htui-cli.md` | UPDATE | T4 |
| `crates/htui-orch/src/{tools.rs,fake.rs,engine/step_session.rs,engine/tests/tool_host.rs}`, `crates/htui-mcp/src/{host.rs,tools/command_async.rs,tools/box_profile.rs}`, `crates/htui-mcp/tests/it/*.rs` (13 files), `crates/htui/src/agent_worker/{chat.rs,serve.rs}`, `crates/htui/src/store_worker/tests/{mod.rs,tool_host.rs}`, `crates/htui/tests/it/{docker_live,qdrant_worker,mcp_stdio,ssh_live,ssh_docker_live,ssh_session}.rs` | UPDATE | T5 |
| `crates/htui-core/src/prompt/settings.rs`, `crates/htui/src/prompt_settings.rs`, `crates/htui/src/ui/tabs/settings/prompt.rs`, `crates/htui/tests/it/prompt_settings.rs`, its snapshots | UPDATE | T6 |

## Tasks

Order and lanes: **T1** first (foundation). Then lane A: **T2**, then **T3**. Lane B: **T4**. Lane C: **T5**.
**T6** depends on nothing and may start beside T1. T2/T3, T4, T5 and T6 share no file (claim 30).

### T1: Coordinator run kind, migration 0062, owner and waiting-subject types
- **Depends on**: none
- **Files**: `crates/htui-store/migrations/0062_coordinator_runs.sql` (new, number 0062),
  `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/connect.rs`,
  `crates/htui-core/src/model/run.rs`, `crates/htui-core/src/model/mod.rs`, `crates/htui-core/src/model/waiting.rs`,
  `crates/htui-core/src/model/activity.rs`, `crates/htui-core/src/store/mem/index_activity.rs`,
  `crates/htui-core/src/store/mem/relay.rs`, `crates/htui-core/src/store/conformance/relay_follow_ups.rs`,
  `crates/htui-store/src/pg/relay.rs`, `crates/htui-worker/src/views.rs`, `crates/htui/src/ui/kit/label.rs`
- **Check**: `cargo test -p htui-core --all-features --lib -- model:: store::mem::`,
  `cargo test -p htui-core --all-features --test it mem_store::`,
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(migrations|connect|pg_conformance)::/)'`,
  `cargo test -p htui-worker --all-features --lib -- views::`,
  `cargo test -p htui --features testkit --lib -- ui::kit::label:: ui::tabs::backlog::detail::runs::`,
  `cargo clippy -p htui-core -p htui-store -p htui-worker -p htui --all-features -- -D warnings`,
  `cargo clippy -p htui-core -p htui-store -p htui-worker -p htui -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action**:
  - **Migration** per S2, with the 0052-style header (what, why, D4, no cache migration, `schema_version` 62, a headless
    worker never migrates) and a `COMMENT ON` for the new constraint, index and function.
  - **`RunKind::Coordinator`** (S1) and every exhaustive site: `label::run_kind` (`"coord"`, S1),
    `model/mod.rs` `check_enum(RunKind::ALL, &["graph", "chat", "coordinator"])`, `label.rs`
    `the_run_labels_read_as_plain_words` (the label words `["graph", "chat", "coord"]`). `runs.rs`
    `every_run_status_kind_and_mode_reads_as_words` iterates `RunKind::ALL` and must stay green unchanged (the kind column
    is 6 cells). `latest_graph_run` and `latest_live_graph_run` already filter `Graph`: extend their unit tests with a
    coordinator run that neither returns.
  - **Types** (S3, S4, S7) in `model/run.rs` and `model/waiting.rs`, re-exported in `model/mod.rs`. No trait method
    here (T2 adds `start_coordinator_run`).
  - **`WaitingPermission` takes `subject`** (S7). Mechanical: both constructors build `WaitingSubject::Item { .. }` from
    the fields they read (Pg `open_permissions` `pg/relay.rs` ~780, Mem `State::open_permissions` `mem/relay.rs` ~270); no
    SQL text changes, so no `.sqlx` entry moves. Every literal and reader moves: `model/waiting.rs` ~546,
    `relay_follow_ups.rs:1404` (`1494` uses `..row` and needs no edit), `views.rs` (its permission literals). In
    `views::waiting`, the permission loop `continue`s on a `Coordinator` subject (T4 lists them) and sorts by the
    subject's key parts as before. `WaitingDraft` is unchanged (S7). The `WaitingPermission` doc says what a coordinator
    subject is (T3 lists them).
  - **Activity** (S6): Mem `chat` flag; `ActivityEvent::chat` doc.
  - **Pins** (claim 3): `Pending(61)`/`MigrationsPending(61)` to 62 at `connect.rs` 140, 241 and `migrations.rs` 4909, 5010,
    5019, 5042; also `connect.rs:155` (`pending, 61`), `migrations.rs:179` (append `62` to the version vec; add
    `0062_coordinator_runs.sql` to the ordinal prose at ~154-208 and the `TABLES`-message prose at ~250/275, no table added),
    `migrations.rs:5194` (`_sqlx_migrations` count 62). "sixty-one" in those messages becomes "sixty-two" (`connect.rs` 141,
    156-157, 242; `migrations.rs` 4910, 5011, 5020, 5043, 5195). `migrations.rs:14912` `.run_to(61)` stays (the 0061 test).
- **Tests first**:
  - `migrations.rs` `migration_0062_admits_one_live_coordinator_turn_per_owner` (`bare_db`, `MIGRATOR.run_to(61)`,
    plant a project, a box, a user; run; then): a `coordinator` run with no item inserts; one with an item is refused by
    `chk_run_coordinator_itemless` (23514); a second live one on the same project is refused by
    `uq_run_coordinator_live` (23505) for every pair of live statuses; a `done` one beside a live one passes; a live
    graph run and a live chat run on the same project pass; a `kind = 'swarm'` run is refused by `run_kind_check`.
  - `uq_run_coordinator_live_matches_run_status_is_active` (the `pg_get_indexdef` pattern; `(project_id)`, the live
    set plus `coordinator`).
  - `migration_0062_flags_a_coordinator_turns_events_as_a_conversation`: a coordinator run's step moving to `failed`
    writes a `step_failed` event with `chat = true` and `item_id NULL`; a graph run's keeps `chat = false`.
  - Unit: `CoordinatorOwner::project` / `workspace` for both variants; `CoordinatorRunSpec::mint` truncates to microseconds
    and mints distinct ids; `WaitingSubject::item` / `item_key`; `RunKind` round-trips `"coordinator"`.
  - Mem activity: a coordinator run's event has `chat` true (a `State`-level unit test in `index_activity.rs`; the file has
    no test module yet: add one, `#[cfg(all(test, feature = "test-support"))]` if it uses fixtures, as `mem/draft.rs` does).

```context
crates/htui-store/migrations/0052_subgraph_nodes.sql
crates/htui-store/migrations/0036_activity_event.sql :: L60-130
crates/htui-store/migrations/0001_init.sql :: L440-475
crates/htui-store/tests/it/migrations.rs :: L150-280, L4900-4915, L5000-5045, L5185-5200, L7185-7235
crates/htui-store/tests/it/connect.rs :: L130-160, L235-245
crates/htui-core/src/model/run.rs :: L1-60, L150-175, ChatRunSpec, L470-560, latest_graph_run_skips_cancelled_and_chat_and_breaks_ties_on_id, latest_live_graph_run_reads_only_live_graph_runs
crates/htui-core/src/model/mod.rs :: L300-312, run_enums_match_check_lists
crates/htui-core/src/model/waiting.rs :: L190-330, waiting_permissions_sort_by_creation_then_id
crates/htui-core/src/model/activity.rs :: ActivityEvent
crates/htui-core/src/store/mem/index_activity.rs :: State::activity_event
crates/htui-core/src/store/mem/relay.rs :: State::open_permissions
crates/htui-core/src/store/conformance/relay_follow_ups.rs :: L1395-1410, L1480-1510
crates/htui-store/src/pg/relay.rs :: open_permissions
crates/htui-worker/src/views.rs :: waiting, L1960-1990, L3450-3470, L3620-3645
crates/htui/src/ui/kit/label.rs :: run_kind, the_run_labels_read_as_plain_words
crates/htui/src/ui/tabs/backlog/detail/runs.rs :: every_run_status_kind_and_mode_reads_as_words
```

### T2: Coordinator turns in the store: writer, one live turn per owner, readers skip them
- **Depends on**: T1
- **Files**: `crates/htui-core/src/store/traits.rs`, `crates/htui-core/src/store/mem/items.rs`,
  `crates/htui-core/src/store/mem/write_store.rs`, `crates/htui-core/src/store/mem/handle.rs`,
  `crates/htui-core/src/store/conformance.rs`, `crates/htui-core/src/store/conformance/dispatch.rs`,
  `crates/htui-core/src/store/conformance/coordinator.rs` (new), `crates/htui-core/tests/it/mem_store.rs`,
  `crates/htui-store/src/pg/write.rs`, `crates/htui-store/src/pg/write/items_agents.rs`, `crates/htui-store/src/pg/write/runs.rs`,
  `crates/htui-store/src/pg/read.rs`,
  `crates/htui-store/src/cache/read.rs`, `crates/htui-store/src/writer.rs`, `crates/htui-store/.sqlx/` (entries for the new
  inserts and selects and the changed `active_runs` query; the old `active_runs` entry goes),
  `crates/htui-store/tests/it/pg_conformance.rs`, `crates/htui-store/tests/it/cache.rs`,
  `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs`
- **Check**: `cargo test -p htui-core --all-features --test it mem_store::`,
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(pg_conformance|cache|activity_pg)::/)'`,
  `cargo test -p htui-agent --all-features --lib -- conformance::`, `cargo test -p htui-agent --all-features --test it recorder::`,
  `cargo sqlx prepare --check -- --all-targets --all-features` (from `crates/htui-store`, `DATABASE_URL` at a migrated scratch
  database, `docs/hr-sandbox.md` "Changing SQL queries in a run"),
  `cargo clippy -p htui-core -p htui-store -p htui-agent --all-features -- -D warnings`,
  `cargo clippy -p htui-core -p htui-store -p htui-agent -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action**:
  - **Trait**: `WriteStore::start_coordinator_run` (S4) after `finish_chat_run`, documented with its errors; the two
    sentence builders of S3 beside `workspace_has_live_run`.
  - **PgStore** (`items_agents.rs`, delegated from `write.rs`): one transaction; read the project's
    `owner_workspace_id` and slug (none: the `run.project_id` reference sentence `start_chat_run` uses); check the
    owner (S3); insert the run (`ON CONFLICT DO NOTHING RETURNING id`); with a row, insert the step and answer
    `Started`; without, answer `Started` when the run id is stored (insert the step `ON CONFLICT (id) DO NOTHING`),
    else read the owner's live coordinator run and its position-0 step and answer `Live`. A `23503` (box, user, agent)
    maps through `map_sqlx` as in `start_chat_run_impl`.
  - **MemStore** (`State::start_coordinator_run` in `items.rs`): the same checks, order and outcomes.
  - **Delegates**: `Writer`, `UsageSpy` and `SpyStore` pass through.
  - **`active_runs`** (S5) on Pg, Mem and Cache, with the doc saying why.
  - **`workspace_live_runs` / `workspace_run_counts`** (S5) on Pg (`pg/write/runs.rs` ~1110, ~1143) and Mem
    (`write_store.rs`, before `WorkspaceRunCounts::tally`) add `kind <> 'coordinator'`, with the doc saying why.
- **Tests first** (new `conformance/coordinator.rs`, cases in `CASES` and `ACTIVITY_CASES`, boxed arms in
  `run_case_inline` / `run_activity_case`; pins move by 5 and 1 in `mem_store.rs` and `pg_conformance.rs`):
  1. `start_coordinator_run_mints_an_item_less_turn`: for a project owner and for a scope-row owner, the run reads
     kind `Coordinator`, no item, `project_id = owner.project()`, `workspace_id = owner.workspace()`, `running`,
     manual, executing on the target box; its one step reads `COORDINATOR_PHASE`, the agent and model, `running`;
     `record_opening(step, Handoff)` lands; the same spec again answers `Started` and writes nothing new;
     `finish_chat_run(.., Done, ..)` closes both rows.
  2. `one_live_coordinator_turn_per_owner`: a second spec for the same owner answers `Live { run, step }` of the
     first; another project's and the scope row's owners start their own; a live graph run on the project does not
     block; after the first finishes, a new turn starts.
  3. `a_coordinator_turn_must_name_its_owner_rightly`: `Project(scope_row)` and
     `Workspace { other_workspace, scope_row }` are refused with the S3 sentences; an unknown project, box or agent
     is refused as `start_chat_run` refuses it.
  4. `coordinator_turns_skip_every_graph_run_reader`: with a live coordinator turn on a project that holds an open
     item with no run, a `done` item and a live graph run: `ready_items`, the item summaries' latest run status, the
     queue rows, the close-out checklist read, the item liveness read and `create_run` on the ready item answer as
     without the turn; `active_runs` counts the graph and a chat run but not the turn; on a scope-row turn, `workspace_live_runs` and
     `workspace_run_counts` leave it out.
  5. `workspace_delete_refuses_while_a_coordinator_turn_is_live`: a live scope-row turn refuses with
     `workspace_has_live_run`; once finished, the delete passes.
  6. `ACTIVITY_CASES` `a_coordinator_turns_events_read_as_a_conversation`: its failed step's event has `chat` and no
     item; a graph run's does not.
  - `cache.rs`: a mirrored coordinator run is not in the mirror's `active_runs`.

```context
crates/htui-core/src/store/traits.rs :: WriteStore::start_chat_run, WriteStore::finish_chat_run, workspace_has_live_run, L795-840
crates/htui-core/src/store/mem/items.rs :: State::start_chat_run, State::finish_chat_run
crates/htui-core/src/store/mem/write_store.rs :: L105-135, MemStore::workspace_live_runs, MemStore::workspace_run_counts
crates/htui-store/src/pg/write/runs.rs :: L1100-1160
crates/htui-core/src/store/mem/handle.rs :: MemStore::active_runs
crates/htui-core/src/store/mem/reach.rs :: L455-490
crates/htui-core/src/store/conformance.rs :: L180-200, L950-1020, case_names_are_unique
crates/htui-core/src/store/conformance/dispatch.rs :: L1070-1100
crates/htui-core/src/store/conformance/items.rs :: start_chat_run_mints_chat_rows
crates/htui-core/src/store/conformance/workspace_scope.rs :: workspace_delete_refuses_while_a_scope_row_run_is_live
crates/htui-core/tests/it/mem_store.rs :: demo_store_loads_the_fixture
crates/htui-store/src/pg/write/items_agents.rs :: PgStore::start_chat_run_impl
crates/htui-store/src/pg/write.rs :: L600-625
crates/htui-store/src/pg/read.rs :: PgStore::active_runs
crates/htui-store/src/cache/read.rs :: CacheStore::active_runs
crates/htui-store/src/writer.rs :: L725-760
crates/htui-store/tests/it/pg_conformance.rs :: L100-125, L255-280
crates/htui-agent/src/conformance.rs :: L985-1010
crates/htui-agent/tests/it/recorder.rs :: L705-730
```

### T3: A coordinator turn's permission requests are listed with no item
- **Depends on**: T1, T2
- **Files**: `crates/htui-store/src/pg/relay.rs`, `crates/htui-core/src/store/mem/relay.rs`,
  `crates/htui-core/src/store/traits.rs` (the `open_permissions` doc only), `crates/htui-core/src/store/conformance.rs`,
  `crates/htui-core/src/store/conformance/dispatch.rs`, `crates/htui-core/src/store/conformance/coordinator.rs`,
  `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/tests/it/pg_conformance.rs`, `crates/htui-store/.sqlx/`
  (the changed `open_permissions` query's entry replaces the old one)
- **Check**: `cargo test -p htui-core --all-features --test it mem_store::`,
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'`,
  `cargo sqlx prepare --check -- --all-targets --all-features` (as T2),
  `cargo clippy -p htui-core -p htui-store --all-features -- -D warnings`, `cargo clippy -p htui-core -p htui-store -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S7, S8):
  - **Pg `open_permissions`**: today `JOIN item i ... WHERE i.project_id = ANY($1)` (`pg/relay.rs` ~727-780). It becomes
    `LEFT JOIN item i`, `JOIN project p ON p.id = r.project_id`, `r.project_id = ANY($1)`; keep the item-run arm
    (`r.kind = 'graph'`, live lease under `p.owner`) and add the coordinator arm (`r.kind = 'coordinator'`,
    `r.status = 'running'`, and `r.lease_owner IS NULL` or a live lease under the request's owner). Map a coordinator row
    to `WaitingSubject::Coordinator` from `p.owner_workspace_id` (`Workspace { workspace, scope_row: p.id }` when set, else
    `Project(p.id)`); `project` is `r.project_id`.
  - **Mem `State::open_permissions`**: the same predicates and order.
  - The `open_permissions` doc (`traits.rs`) says what a coordinator row is and that the CLI widens to the scope row
    only for a whole-workspace target (`state_cmd::answer_online`), the TUI always (`serve_waiting`).
- **Tests first**:
  - `CASES` `open_permissions_list_a_coordinator_turns_request` (in `coordinator.rs`). Plant through the store API:
    `start_coordinator_run`, then `take_lease(run, box, owner, ttl)` (`open_permission` fences on the run's lease: an
    unleased run answers `Fenced`), then `open_permission` on its step. The request is listed with
    `Coordinator(Project(p))` and that project while the lease is live, and still after `release_lease(run, owner)`
    (the no-lease arm, the TUI host); one on a scope-row turn lists with `Coordinator(Workspace { .. })`; after
    `finish_chat_run` neither is; a chat run's request never is; an item run's request still lists as `Item`.
  - Pins: `CASES` +1 (`mem_store.rs`, `pg_conformance.rs`).

```context
crates/htui-store/src/pg/relay.rs :: open_permissions
crates/htui-core/src/store/mem/relay.rs :: State::open_permissions, State::live_owner, State::open_permission
crates/htui-core/src/model/waiting.rs :: L190-330
crates/htui-core/src/store/conformance/relay_follow_ups.rs :: L1380-1520
crates/htui-core/src/store/traits.rs :: L3360-3385
```

### T4: Coordinator rows in the waiting list, the overlay and `htui waiting`
- **Depends on**: T1
- **Files**: `crates/htui-worker/src/views.rs`, `crates/htui-core/src/model/key.rs`, `crates/htui/src/state_cmd.rs`,
  `crates/htui/src/ui/overlay/waiting_list.rs`, `crates/htui/src/ui/overlay/leave.rs`, `crates/htui/src/ui/header.rs`,
  `crates/htui/src/app/action.rs`, `crates/htui/src/app/mod.rs`, `crates/htui/src/ui/tabs/chat/mod.rs`,
  `crates/htui/src/ui/tabs/backlog/mod.rs`, `crates/htui/src/store_worker/tests/waiting.rs`,
  `crates/htui/tests/it/state_cli_pg.rs`, `docs/htui-cli.md`, new snapshots only (claim 24: the existing waiting
  snapshots `htui__ui__overlay__waiting_list__tests__*`, `it__waiting__*`, `htui__state_cmd__tests__waiting_online`,
  `it__state_cli_pg__waiting_project_htui` keep their bytes unless a coordinator row is planted in them)
- **Check**: `cargo test -p htui-worker --all-features --lib -- views::`,
  `cargo test -p htui-core --all-features --lib -- model::key::`,
  `cargo test -p htui --features testkit --lib -- state_cmd:: ui::overlay:: ui::header:: app:: store_worker::tests::waiting:: ui::tabs::chat:: ui::tabs::backlog::`,
  `cargo test -p htui --features testkit --test it state_cli_pg::` (Postgres), no `.snap.new` left,
  `cargo clippy -p htui-core -p htui-worker -p htui --all-features -- -D warnings`,
  `cargo clippy -p htui-core -p htui-worker -p htui -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action** (S9):
  - **`KeyQualifier::coordinator(project) -> String`**: `"<slug> coordinator"`, the slug as `slug` answers it
    (`@platform` for a scope row); a project it does not know falls back to `"coordinator"`.
  - **`WaitingRow.subject`** replaces `item` / `item_key` with the two accessors; every literal and reader moves (34
    literal sites, claim 23: `views.rs` 10, `state_cmd.rs` 4, `store_worker/tests/waiting.rs` 5, `header.rs` 1, `leave.rs` 1,
    `waiting_list.rs` 13). A new import in `store_worker/tests/waiting.rs` goes in that file, never in
    `store_worker/tests/mod.rs` (T5's).
  - **`views::waiting`**: the permission loop builds a coordinator row for a `Coordinator` subject (T1's `continue`
    goes): `RowKey` with `item: None` (the field becomes `Option<ItemId>`), empty key parts, the run and step as now; the
    `owning` filter skips rows with no item. Doc of `waiting` and `WaitingView::working`.
  - **`BacklogTab::reveal`** (`ui/tabs/backlog/mod.rs` ~930-960, an exhaustive `match target`): `Coordinator { .. }` joins
    the `Requirement { .. } | RequirementDraft { .. } => return false` arm.
  - **Overlay**: `RowId` per S9; the key column draws `display_key`; `enter` per S9.
  - **Reveal**: `RevealTarget::Coordinator { owner: CoordinatorOwner, run: RunId, step: Option<StepId>, key: String }`,
    `RevealKind::Coordinator` in `kind()` and `key()`; `register_all` maps it to `ChatTab::ID`; `ChatTab::reveal`
    answers a coordinator target with the S9 notice and `true`.
  - **`htui waiting`**: per S9, item rows keep their JSON bytes in `rows`; coordinator rows go to a new top-level
    `coordinator_rows` array (`WaitingCoordinatorRowDoc`: `project`, `coordinator` (the owner's slug), `reason`, `run_id`,
    `step_id`, `step`, `text`, `age_seconds`), so `version` stays 1 (`docs/htui-cli.md` "Versioning": adding a field is
    not breaking; retyping `item_id` would be). The human form prints coordinator rows in the same table with
    `display_key` in the key column. `docs/htui-cli.md` "waiting" documents `coordinator_rows`. The claude-plugin reads
    only `rows` and does not move.
- **Tests first**:
  - views (hand-built inputs, no store): a coordinator permission becomes a `Permission` row with `Coordinator`
    subject, `display_key` `api coordinator`, its run and step label; a scope-row owner reads `@platform coordinator`;
    it sorts before the project's item rows; `working` is unchanged by it (active counts only item work, S5); existing
    rows and counts do not move. No coordinator draft row exists in M1 (S7).
  - `KeyQualifier::coordinator` for a project, a scope row and an unknown project.
  - overlay: a coordinator row draws its display key; `Enter` closes then emits `RevealTarget::Coordinator`; the anchor
    keeps a coordinator row across a re-sort.
  - `BacklogTab::reveal` answers `false` for `RevealTarget::Coordinator`.
  - app: `RevealTarget::Coordinator` routes as `RevealKind::Coordinator` to the Chat tab, which focuses and shows the
    notice.
  - `state_cmd`: the JSON of a coordinator row (`item_id: null`, `coordinator: "api"`), an item row has no
    `coordinator` key; the human form's key column.

```context
crates/htui-worker/src/views.rs :: WaitingReason, WaitingRow, WaitingView, waiting, RowKey, L1280-1320, rows_sort_by_project_key_run_step_then_reason, rows_carry_their_project_and_display_key
crates/htui-core/src/model/key.rs :: KeyQualifier
crates/htui-core/src/model/waiting.rs :: L190-330
crates/htui/src/state_cmd.rs :: WaitingRowDoc, row_doc, row, nine_rows, row_doc_carries_project_and_qualified_key
crates/htui/src/ui/overlay/waiting_list.rs :: L70-180, assert_closes_then_reveals, permission, draft, requirement_draft, enter_on_a_permission_row_still_reveals_its_step
crates/htui/src/ui/overlay/leave.rs :: row
crates/htui/src/ui/header.rs :: row
crates/htui/src/app/action.rs :: RevealTarget, RevealKind, L240-280
crates/htui/src/app/mod.rs :: register_all
crates/htui/src/ui/tabs/registry.rs :: Tab::reveal
crates/htui/src/ui/tabs/chat/mod.rs :: ChatTab
crates/htui/src/store_worker/tests/waiting.rs :: serve_waiting_reads_the_demo_platform
crates/htui/tests/it/state_cli_pg.rs :: waiting_matches_the_tuis_classifier
```

### T5: `ToolScope` names a coordinator owner
- **Depends on**: T1
- **Files**: `crates/htui-orch/src/tools.rs`, `crates/htui-orch/src/fake.rs`, `crates/htui-orch/src/engine/step_session.rs`,
  `crates/htui-orch/src/engine/tests/tool_host.rs`,
  `crates/htui-mcp/src/host.rs`, `crates/htui-mcp/src/tools/command_async.rs`, `crates/htui-mcp/src/tools/box_profile.rs`,
  `crates/htui-mcp/tests/it/tools_draft.rs`, `crates/htui-mcp/tests/it/tools_requirement_propose.rs`,
  `crates/htui-mcp/tests/it/tools_command.rs`, `crates/htui-mcp/tests/it/tools_search.rs`, `crates/htui-mcp/tests/it/tools_toolbox.rs`,
  `crates/htui-mcp/tests/it/tools_permission.rs`, `crates/htui-mcp/tests/it/tools_read.rs`,
  `crates/htui-mcp/tests/it/tools_command_log.rs`, `crates/htui-mcp/tests/it/tools_backlog.rs`, `crates/htui-mcp/tests/it/channel.rs`,
  `crates/htui-mcp/tests/it/tools_command_async.rs`, `crates/htui/src/agent_worker/chat.rs`, `crates/htui/src/agent_worker/serve.rs`,
  `crates/htui/src/store_worker/tests/mod.rs`, `crates/htui/src/store_worker/tests/tool_host.rs`,
  `crates/htui/tests/it/docker_live.rs`, `crates/htui/tests/it/qdrant_worker.rs`, `crates/htui/tests/it/mcp_stdio.rs`,
  `crates/htui/tests/it/ssh_live.rs`, `crates/htui/tests/it/ssh_docker_live.rs`, `crates/htui/tests/it/ssh_session.rs`
- **Check**: `cargo test -p htui-orch --all-features --lib -- tools:: fake:: engine::tests::tool_host::`, `cargo test -p htui-mcp --all-features`,
  `cargo test -p htui --features testkit --lib -- store_worker::tests::tool_host:: agent_worker::`,
  `cargo test -p htui --features testkit --test it --no-run` (compiles the live files),
  `cargo clippy -p htui-orch -p htui-mcp -p htui --all-features --all-targets -- -D warnings`,
  `cargo clippy -p htui-orch -p htui-mcp -p htui -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action** (S10):
  - `ToolScope.coordinator` and `coordinator_owner()` with docs; `item_id`'s doc reads "`None` for a fresh chat or a
    coordinator turn". `ToolScope` keeps `Eq` (S3 derives it).
  - Every `ToolScope { .. }` literal (53: the graph's 52 plus `crates/htui-orch/src/engine/tests/tool_host.rs:193`, claim 27) gains `coordinator: None`; no other edit there.
- **Tests first**:
  - `tools.rs`: a scope with `coordinator: Some(Workspace { .. })` answers it from `coordinator_owner()` and
    `owner.project()` is the scope row; a scope built by `scope_with` answers `None`.
  - `htui-mcp` `tools_list_per_scope_shape` stays green unchanged (advertisement does not move; no snapshot moves).

```context
crates/htui-orch/src/tools.rs :: ToolScope, L74-140, scope_with
crates/htui-orch/src/engine/step_session.rs :: L1690-1730
crates/htui/src/agent_worker/chat.rs :: AgentRuntime::start
crates/htui/src/agent_worker/serve.rs :: AgentRuntime::bind_promoted
crates/htui-mcp/src/host.rs :: scope, queued_call
crates/htui-mcp/src/tools/box_profile.rs :: tools_list_per_scope_shape
crates/htui-mcp/tests/it/tools_read.rs :: fresh_chat_scope, leased_step
```

### T6: The `coordinator` agent/model setting
- **Depends on**: none
- **Files**: `crates/htui-core/src/prompt/settings.rs`, `crates/htui/src/prompt_settings.rs`,
  `crates/htui/src/ui/tabs/settings/prompt.rs`, `crates/htui/tests/it/prompt_settings.rs`,
  `crates/htui/tests/it/snapshots/it__prompt_settings__{clamped,demo,demo_80,editor_fraction,stale}.snap` (each gains the
  project's `coordinator` row and the Graphics scope-row group; `app_only` and `offline` do not move). The
  `snapshot.projects.len() == 1` pins at `crates/htui/tests/it/prompt_settings.rs:191` and `:284` become 2 (the scope row is
  appended after the real projects, so `projects[0]` at `:192`/`:285` stays).
- **Check**: `cargo test -p htui-core --all-features --lib -- prompt::settings::`,
  `cargo test -p htui-core --all-features --test it mem_store::` (the settings conformance cases, unchanged),
  `cargo test -p htui --features testkit --lib -- prompt_settings:: ui::tabs::settings::prompt::`,
  `cargo test -p htui --features testkit --test it prompt_settings::`, no `.snap.new` left,
  `cargo clippy -p htui-core -p htui --all-features -- -D warnings`, `cargo clippy -p htui-core -p htui -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S11):
  - **Registry**: the variant, its `SPECS` row, `ALL` (20), the discriminants after it, `value_of` (`Value::Null`),
    `integer` (0, beside `LightModel`), the "nineteen" docs; `resolve_coordinator`. The tests that index
    `SettingKey::ALL[n]` for `n >= 4` move by one.
  - **Snapshot read** (`prompt_settings::snapshot`): after the scope's projects, the workspace's scope row
    (`scope_project(scope.workspace_id)`) as one more `ProjectEntry` holding only `coordinator`; `ProjectEntry` says
    which keys it holds (`project_keys()` for a project, `[Coordinator]` for the scope row) so the section's rows
    and the values never disagree (B-4).
  - **Section** (`prompt.rs`): the `effective` arm (`resolve_coordinator` over the project's blob, `not set`, the
    `NOT_A_LIGHT_MODEL`-style note for a stored value it cannot read); `cycle_choice` cycles a project row's
    `coordinator` through `light_models(agents)` from the project's current value, then clears it; the scope row's group
    is headed by its `@slug` and the word "workspace".
- **Tests first**:
  - core: `validate(Coordinator, PROJECT, ..)` accepts `null` and `{agent_id, model}` and refuses other shapes;
    `App` and `Phase` are rung refusals; `app_keys()` does not hold it; `resolve_coordinator` is `None` unset, null
    or malformed and the pair when set; byte order and `from_key` round-trip still hold.
  - htui: a project row reads `not set`; the edit act sets the first enabled agent's model, the next press the
    next, past the last clears; the workspace's scope row shows its `coordinator` row and the same cycle writes the
    scope row's `project.settings`; with no enabled agent and nothing stored, the notice.

```context
crates/htui-core/src/prompt/settings.rs :: L1-130, L195-330, L560-600, validate, light_model_of, resolve_light_model, resolve_light_model_is_none_when_unset_or_malformed, L1300-1330, L1980-2010, L2185-2320
crates/htui/src/prompt_settings.rs :: L1-200
crates/htui/src/ui/tabs/settings/prompt.rs :: L1-60, L440-600, L1340-1400, L1440-1510
crates/htui/tests/it/prompt_settings.rs :: L700-760, L1090-1110, L1770-1810
```

## Run-reader audit (fact-check claims 11-17)
Every project-scoped `FROM run` (Pg) and `self.runs` scan (Mem) without an `item_id` or `kind = 'graph'` predicate, and what a
live coordinator turn does to it:

| Reader | Verdict |
|---|---|
| `active_runs` (Pg `read.rs` ~2295, Mem `handle.rs` ~218, Cache `read.rs` ~2172) | filtered (S5, T2) |
| `workspace_live_runs`, `workspace_run_counts` (Pg `pg/write/runs.rs` ~1110/~1143, Mem `write_store.rs`) | filtered (S5, T2) |
| `active_runs_on_box` (Pg `read.rs` ~3343, Mem `handle.rs` ~808) | counts it; only gates `adopt` in `sweep_once`: harmless |
| `running_runs_on_box`, `slot_full` (`pg/write/runs.rs` ~1778), Mem `State::claim_run` | counts it: a turn takes one box slot, as a chat (S5) |
| `adopt_runs_impl` (`pg/write/runs.rs` ~670; the stale-lease sweep), Mem `adopt_runs`, `cancels_first` | filter `kind = 'graph'`: unaffected |
| `claim_run` | refuses a non-`queued` run: a `running` turn is never claimed |
| `pending_stops` (needs a lease), `pending_wakes`, `pending_resumes`, `pending_collects`, `queued_runs_on_box` | status or lease gates: unaffected |
| `delete_workspace` live count (`pg/write.rs` ~2012, Mem `reach.rs` ~472) | refuses while a scope-row turn is live: intended (T2 case 5) |
| `delete_project` | cascades the turn (`run.project_id ON DELETE CASCADE`) |
| memory showings (`pg/write/memory.rs` ~645, `mem/memory.rs` ~609) | reads recent runs of any kind: harmless |
| overlap readers (`read.rs` ~3797, `runs.rs` ~503, Mem `overlapping_runs`, `hierarchy.rs` ~603/~659) | need a non-empty `repo_scope`; a turn's is `'{}'`: unaffected |
| `targets.rs` ~545 | `target_id` NULL: unaffected |
| cache refresh (`cache/refresh.rs` ~1310/1401/1587) | mirrors every kind (claim 4) |
| `index_changes.rs` ~153/202 | `item_id IS NOT NULL`: unaffected |
| `WriteStore::liveness`, `htui_core::reads` run listings, MCP run reads | keyed by item: never see a turn |
| SQL `activity_event_write` | `run_started`/`run_finished`/`close_out` gated on `kind = 'graph'` (0036:228/233): a turn emits none of those; `run_failed` is not gated |

## Validation
```bash
cargo test -p htui-core --all-features --lib -- model:: prompt::settings:: store::mem::
cargo test -p htui-core --all-features --test it mem_store::
cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(migrations|connect|pg_conformance|cache|activity_pg)::/)'
cargo test -p htui-worker --all-features --lib -- views::
cargo test -p htui-orch --all-features --lib -- tools::
cargo test -p htui-mcp --all-features
cargo test -p htui-agent --all-features --lib -- conformance::
cargo test -p htui --features testkit --lib -- state_cmd:: ui:: app:: prompt_settings:: store_worker::
cargo test -p htui --features testkit --test it -- state_cli_pg:: prompt_settings::
(cd crates/htui-store && cargo sqlx prepare --check -- --all-targets --all-features)
cargo clippy --workspace --all-features -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh --only doc
```
The full gate is the maintainer's, on the host, at merge (item runs never run it).

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| A project-scoped `FROM run` reader with no `kind` or `item_id` predicate counts or shows a coordinator turn as item work | High | Claims 11-17 audit every such reader; T2's case 4 plants a turn beside each named one; a reader the audit finds goes to T2 |
| The label word overflows the Runs grid test | Settled | The label is `coord` (claim 9: the kind column is 6 cells) |
| A TUI-hosted turn's request stays listed after a crash (no lease to expire) | Medium | S8 lists it only while the run is `running`; M3 owns ending a crashed host's turn; noted for M3 |
| `ON CONFLICT DO NOTHING` without a target hides a refusal other than the two unique indexes | Low | Only `run`'s primary key and the two partial unique indexes are unique on `run` (claim 6); a `uq_run_item_live` conflict cannot happen with `item_id NULL` |
| A coordinator scope gets a fresh chat's tools before M2 | Low | No runtime builds one before M3 (S10) |
| Migration 0062 collides with a parallel branch | High | Renumber at `scripts/hr collect`; move the six Pending pins |
| `SettingKey` renumbering misses an `ALL[n]` index in a test | Medium | T6's `prompt::settings::` tests name keys; claim 28 lists every index |
| Snapshot churn in Settings and the waiting overlay | Medium | Full insta runs in T4 and T6 (memory: snapshot impact needs a full insta run) |

## Acceptance
- [ ] All tasks complete
- [ ] Validation passes
- [ ] Patterns mirrored, not reinvented
- [ ] `uq_run_item_live` untouched; no cache migration; no coordinator tool (M2); no turn hosting (M3)

## Verified claims
| Claim | Verdict | Evidence |
|---|---|---|
| 1. 0001's inline `run.kind` CHECK is `run_kind_check`, untouched since | true | `0001_init.sql:451`; only `run_status_check` was replaced (0019, 0052) |
| 2. Highest migration is 0061 | true | 61 files; `main` and `HEAD` end at `0061_memory_neighbours.sql` |
| 3. Six `Pending(61)` pins only | partly | plus `connect.rs:155`, `migrations.rs:179`, `:5194` and the "sixty-one" prose: amended in T1 Pins |
| 4. Mirror `run` has no kind CHECK; `TABLES`/`connection__confirm` do not move | true | `cache_migrations/0001_mirror.sql:103-108`, 0015 "no CHECKs" |
| 5. `activity_event_write` only in 0036; its `chat` is the only SQL kind-to-chat derivation | true | `0036:75`, `0036:123`; 0036:228/233 gate graph-only events (audit) |
| 6. `run` uniques: PK, `uq_run_item_live`, `uq_run_parent_step_item`; none fires on a turn | true | `0052:39` (NULLS DISTINCT), `0052:45` (graph only) |
| 7. `RunKind` matched exhaustively only in `label::run_kind` | true | `label.rs:351`; pins `model/mod.rs:512`, `label.rs:941` |
| 8. Non-test `== RunKind::Chat` sites | true | `mem/index_activity.rs:495`, `mem/relay.rs:491`, `pg/relay.rs:912`, `runs.rs:876` |
| 9. `coordinator` fits the Runs grid kind column | false | `RUN_GRID[0]` = 6 cells (`runs.rs:347`) clips it to `coord…`; label amended to `coord` (S1) |
| 10. `finish_chat_run` and `record_opening` filter no kind | true | Mem `items.rs:1573`, Pg `items_agents.rs:882`, `landing.rs` |
| 11. `active_runs` has no kind predicate; sole input of `working`/top bar | true | Pg `read.rs:2295`, Mem `handle.rs:218`, Cache `read.rs:2172` |
| 12. Box/lease readers filter graph/queued or are harmless | partly | `slot_full`/Mem `claim_run` count a turn as a chat: stated in S5; sweep and `adopt_runs` are one site |
| 13. Workspace stop neither stops nor counts a turn | partly | `workspace_live_runs`/`workspace_run_counts` count a scope-row turn: filtered in T2 (S5) |
| 14. `WriteStore::liveness` keyed by item | true | `pg/write/targets.rs` `liveness_impl`, Mem `targets.rs` |
| 15. `delete_workspace` refuses any live scope-row run; `delete_project` cascades | true | `pg/write.rs:2012`, Mem `reach.rs:472`; FK `ON DELETE CASCADE` |
| 16. Run-reader audit listed | false | the plan lacked it: added as "Run-reader audit" |
| 17. Run listings are per item | true | `reads.rs:853/868/902`, `reads/transcript.rs:86`, `reads/document.rs:564` |
| 18. `WaitingPermission`/`WaitingDraft` constructors and literals | partly | missed `relay_follow_ups.rs:1404`; `WaitingDraft` now unchanged in M1 (S7) |
| 19. `serve_waiting` widens to the scope row | true | `store_worker.rs:304`; the CLI widens only for a whole-workspace target (S8) |
| 20. A `step_permission` can be planted on a turn | partly | `open_permission` fences on the lease: T3 takes a lease first, then releases it |
| 21. Draft writes accept an item-less run | false | `draft_needs_an_item_run` (`store/draft.rs:385`) refuses: coordinator drafts moved to M2 (S7) |
| 22. `pending_status_requests` reads the target item | true | Pg `status_request.rs::pending`, Mem `mem/draft.rs:1036` |
| 23. `WaitingRow` literals are 26 | partly | 34 sites in the same six files: T4 lists them |
| 24. Waiting snapshots | true | overlay 4 + `it__waiting__*` 2; JSON `waiting_online`, `waiting_project_htui`: none move without a planted row |
| 25. `htui waiting --json` doc page | true | `docs/htui-cli.md` "waiting"; retyping `item_id` is breaking under "Versioning": amended to `coordinator_rows` (S9) |
| 26. `App::reveal` routing; `ChatTab::reveal` | true | `app/update.rs:526`, `registry.rs:116`; `BacklogTab::reveal` is exhaustive: added to T4 |
| 27. 52 `ToolScope` literals | partly | 53: `htui-orch/src/engine/tests/tool_host.rs:193` added to T5 |
| 28. `SettingKey::ALL[n>=4]` only in `settings.rs` tests | true | 1496, 1555, 1741, 2005, 2134; `SPECS: [_; 19]` l.453 |
| 29. Prompt-settings snapshots; scope-row `set_setting` accepted | true | 5 snaps move; `projects.len() == 1` pins at `prompt_settings.rs:191/284` added to T6 |
| 30. Task independence | partly | overlaps only on Depends-on edges (T1/T3, T2/T3, T1/T4); file lists completed (T3 `traits.rs`, T4 `backlog/mod.rs`, T5 `tool_host.rs`) |
| 31. `light_model_of` takes the bare value | true | `settings.rs:1143` (private, same module) |
| 32. `--lib -- model:: store::mem::` runs `check_enum` and the Mem activity test | true | the activity test module does not exist yet: T1 creates it |

## Claims to verify
1. `0001_init.sql` declares `run.kind`'s CHECK inline, so Postgres names it `run_kind_check`, and no later migration renamed
   or replaced it (as 0052 relied on `run_status_check`).
2. The highest migration is `0061_memory_neighbours.sql`, so the new one is 0062.
3. `MigrationState::Pending(61)` / `HeadlessError::MigrationsPending(61)` appear exactly six times (`connect.rs` 140, 241;
   `migrations.rs` 4909, 5010, 5019, 5042), and no other test pins the migration count or `schema_version` 61.
4. The cache mirror's `run` table has no CHECK on `kind` (0001_mirror, 0015), so a coordinator row mirrors with no cache
   migration, and `TABLES` and the `connection__confirm` snapshot do not move.
5. `activity_event_write` is defined only in 0036 (no later `CREATE OR REPLACE`), and its `chat` column is the only
   place the SQL side derives "chat" from `run.kind`.
6. The unique constraints on `run` are the primary key, `uq_run_item_live` and `uq_run_parent_step_item` (0052); none other
   can fire on a coordinator insert with `item_id` and `parent_step_id` NULL.
7. `RunKind` is matched exhaustively only in `htui/src/ui/kit/label.rs` `run_kind`; its `ALL` is pinned in
   `model/mod.rs` `run_enums_match_check_lists` and `label.rs` `the_run_labels_read_as_plain_words`; no other crate
   (htui-agent, htui-mcp, htui-bench, htui-dev) matches it.
8. Every `== RunKind::Chat` outside tests is: Mem `activity_event` (S6), Mem and Pg `request_follow_up` (a coordinator
   turn falls to the step rules there, which refuse it as `NotStarted`/`ExecutorGone` with no follow-up window; M3 owns
   messages to a live turn), and `runs.rs` `open_follow_up` (an item's Runs pane, which never shows an item-less run).
9. `every_run_status_kind_and_mode_reads_as_words` (runs.rs ~9351) passes with an 11-character kind word, or which
   shorter word does.
10. `finish_chat_run` (Mem and Pg) and `record_opening` filter no `run.kind`, so they close and stamp a coordinator turn.
11. `active_runs` (Pg read.rs ~2295, Mem handle.rs ~218, Cache read.rs ~2172) has no kind predicate today and is the only
    input of `WaitingView::working` and the top bar's active count.
12. `active_runs_on_box`, `claim_run`, the stale-lease sweep (`pg/write/runs.rs` ~670), `adopt_runs` and the
    worker's `cancels_first` either filter `kind = 'graph'`/`status = 'queued'` or are harmless for a `running` unleased turn.
13. The workspace stop (MOD-125, `stop_workspace`/0019) does not stop or count a coordinator turn as a run to resume.
14. The item liveness read (`WriteStore::liveness`) is keyed by item only.
15. `delete_workspace` refuses on any live scope-row run regardless of kind (Pg `delete_workspace_once` ~2030, Mem
    `reach.rs` ~470), and `delete_project` cascades coordinator runs with the rest.
16. Every other `FROM run` in `htui-store/src` and every `self.runs` scan in `htui-core/src/store/mem` without an
    `item_id` or `kind = 'graph'` predicate is listed here with its verdict (the PRD's audit).
17. MOD-112's run listing (`htui_core::reads`, the MCP run reads) lists runs per item, not per project, so no M1 reader
    shows a coordinator turn there.
18. `open_permissions` (Pg relay.rs 727, Mem relay.rs 244) and `pending_drafts` / `pending_requirement_drafts` (Pg
    draft.rs 380, requirement_draft.rs ~440; Mem draft.rs 791/834) are the only constructors of `WaitingPermission` /
    `WaitingDraft` outside tests, and their test literals are exactly: `model/waiting.rs` 546, `relay_follow_ups.rs` 1494,
    `draft/conformance.rs` 755, `requirement_conformance.rs` 2459, `views.rs` 1980, 3459, 3632. Any other reader of
    their `item`/`item_key`/`key_prefix`/`key_number` fields (htui, htui-agent) joins T1's files.
19. `serve_waiting` widens the scope with the workspace's scope row (`waiting_reads(.., true)`), so a workspace
    coordinator's rows come through `r.project_id = ANY($1)`.
20. A `step_permission` row can be written for any run's step (no item or kind check), so T3's case can plant one on a
    coordinator turn through the store API the relay cases use.
21. `item_draft` and `requirement_draft` writes require no item on the proposing run, so T3 can plant a coordinator turn's
    draft through the existing write.
22. `pending_status_requests` reads the target `status_request.item_id`, not the proposing run's item, so it needs no
    change.
23. `WaitingRow` literals are the 26 the graph lists (views.rs, state_cmd.rs, waiting_list.rs, leave.rs, header.rs,
    store_worker/tests/waiting.rs) and its `item`/`item_key` readers are in those files plus `state_cli_pg.rs`.
24. Which `.snap` files hold a waiting overlay frame or `htui waiting` output (they move only if a coordinator row is
    planted; T4 adds new ones).
25. Which doc page documents `htui waiting --json`'s keys (README or `docs/`).
26. `App::reveal` routes by `RevealTarget::kind` through `register_all`, and `ChatTab` implements `Tab::reveal` or can
    (default answers `false`).
27. `ToolScope { .. }` literals are the 52 the graph lists in the files of T5, and no `..` base or constructor builds
    one elsewhere (htui-bench, htui-dev, htui-agent).
28. `SettingKey::ALL[n]` with `n >= 4` appears only in `settings.rs` tests (1496, 1555, 1741, 2005, 2134); no other crate
    indexes `ALL` or `SPECS` by number or pins 19 keys (htui `prompt_settings` docs say "fifteen" App keys, which
    stay fifteen).
29. Which `it__prompt_settings__*.snap` files hold a project group (each gains a `coordinator` row) or a workspace
    scope (gains the scope row group); whether `set_setting(Project(scope_row), Coordinator, ..)` is accepted by both
    stores (no scope-row refusal on the settings write).
30. Task independence: T2 and T3 share files only with each other and T1 (on Depends-on edges); T4, T5 and T6 share no
    file with each other or with T2/T3 (in particular `htui/src/store_worker/tests/` splits as `waiting.rs` (T4) and
    `mod.rs`/`tool_host.rs` (T5), and `htui-core/src/model/` as run/waiting/activity/mod (T1), key (T4)); T1 touches
    `views.rs` before T4.
31. `light_model_of` takes the bare JSON value, so `resolve_coordinator` can reuse it on `project.settings["coordinator"]`.
32. The htui-core `check_enum` test module path is under `model::`, and `--lib -- model:: store::mem::` runs it and the Mem
    activity test.
