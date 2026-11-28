# Plan: MOD-136 M3 - Turn hosting: TUI messages and checklist turns

**Source PRD**: `.claude/prds/mod-136-coordinator-turns.prd.md`
**Selected Milestone**: 3 - Turn hosting: TUI messages and checklist turns
**Status**: complete (6edd3d368..6c72ae7d8, 2026-11-28; 13 claims amended at fact-check; review approve, fix round F1 applied), builds on M1 (5315ae8c5..f500bd68d) and M2 (791297874..30729afe5)
**Complexity**: Large (one Postgres migration, no cache migration; eight tasks over htui-core, htui-store,
htui-agent (spies only), htui-orch, htui-worker, htui)

## Open questions

None. Every choice below follows from the PRD (D1-D9), the M1 plan's S1-S12, the M2 plan's S1-S12 and the tree.
M3 changes two earlier decisions explicitly:
- **M1 S4/S8 ("a TUI-hosted turn holds no lease")** becomes "every turn holds a lease" (S3 below). The relay's
  `open_permission` fences on the run's lease (M1 T3: an unleased run answers `Fenced`), `request_follow_up` needs a
  live lease under the window's owner (B-4), and a dead host's turn must be reapable.
- **M2 S9 ("each M3 host implements the starter by sending its `Command::StartRun`")** becomes "the runtime's own
  engine `enqueue_on` behind a late-bound starter" (S9 below): the MCP host is built and moved into the runtime before
  the runtime exists to be called.

The choices the PRD leaves to the plan are stated as decisions: S2 the checklist marker column, S4 the turn's cwd, S5
resume versus reseed, S6 the seed, S7 the checklist host box, S8 the message path, S10 the entry point's owner
resolution, S11 the exposure.

## Summary
A coordinator turn (M1's item-less run of kind `coordinator`) gets two hosts that share one driver,
`htui_orch::coordinator::drive_turn`. The **TUI host** (the TUI's `AgentRuntime`) opens a turn when a person sends a
message to a project's or workspace's coordinator from the Chat tab (D7: one rebindable action `chat.coordinator`,
plus the coordinator waiting row's reveal). The **executor host** (`htui-worker`'s sweep, in whichever process
executes for the box) opens one checklist turn per item whose close-out row appeared, idempotent on the settled graph
run (D2; migration 0064's `run.checklist_of`). Both mint the turn under a lease (heartbeated, fenced) and drive it
through `htui_agent::record::relay::drive` with a `Relay` that opens the follow-up window: a permission request is a
`step_permission` row (listed, revealed, answered, scrubbed by the relay) and a message during a live turn is a
`run_command` `follow_up` (D4). A turn resumes the owner's previous turn's session when `caps.resume` holds and that
turn ran on this box with the same agent, else it is reseeded from the store (rows below, integration states, open
close-out rows, active memory entries, the previous turn's tail). `item_enqueue` gets its production `RunStarter`.
Live agent behaviour is exercised with fake drivers; one live smoke is owed on the host.

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| A store write both traits carry | `WriteStore::take_lease`/`refresh_lease`/`adopt_runs` (`store/traits.rs` ~1898-1950) and their `WorkerStore` twins (`store/worker.rs` ~397-415) | One method on each trait; Mem through `State`, Pg through a `PgStore::*_impl` in `pg/write/*.rs`, `Writer` delegating in `writer.rs` and `htui-store/src/worker.rs`, spies delegating |
| Coordinator mint | `State::start_coordinator_run` (`mem/items.rs` 1613), `PgStore::start_coordinator_run_impl` (`pg/write/items_agents.rs` 891) | Owner checks, `ON CONFLICT DO NOTHING RETURNING`, a replay answers `Started`, the owner's live turn answers `Live` |
| Migration header and pins | `0062_coordinator_runs.sql`, `0063_coordinator_proposals.sql`; `htui-store/tests/it/connect.rs` 140-157, 241 | What, why, "no cache migration", `schema_version`; `Pending(N)` and the spelled count move |
| A session with a relay | `Engine::drive_once` (`engine/step_session.rs` 1270-1588) | Tool lease opened before the session (boxed), `pre_approve`, `SessionSpec` with `resume`, `Relay { follow_ups: true, .. }`, `Box::pin(drive(..))` |
| Resume or hand off | `promote::opening_kind` (`promote.rs` 136), `ResumeFallback` (`agent_worker.rs` 1445) | `caps.resume` plus the banner's session id reopen; a failed resume start falls back to the fresh opening in the same bind, one recorder |
| A TUI session task | `AgentRuntime::start` and `run_chat` (`agent_worker/chat.rs` 15, 685) | Refusals as `StoreReply::Failed` before anything is minted; `Served::Start { step_id, task: Box::pin(answering(..)) }`; frames from the recorder's scrubbed copies |
| A sweep arm on its own task | `memory_sweep` / `run_host_sweep` called from `sweep_once` (`htui-worker/src/runtime.rs` 2712-2776) | Started for the executing role only, one task per process, tracked so shutdown awaits it |
| Host capability seam | `McpHost::with_search`, `with_starter` (`htui-mcp/src/host.rs` 276, 284); `worker_cmd::serve`, `lib.rs::run` | Attached before the host is `Arc`'d into the runtime |
| Rebindable action | `row(Act::ChatThoughts, Chat, "thoughts", &["t"], ..)` (`keys/catalogue.rs` ~2717-2725), `position` (~3700-3760) | One row, one `position` arm, the layer in `keys/views.rs`, hints through the stack |
| Errors | `StoreError::Constraint(sentence)`; `StoreReply::Failed { request, message }` | Sentences as `pub fn`/`pub const` beside their writer, pinned by unit tests; no new error variant |
| Tests | conformance `CASES` (`store/conformance.rs`, `conformance/dispatch.rs`; pins `htui-core/tests/it/mem_store.rs`, `htui-store/tests/it/pg_conformance.rs`); `htui_agent::fake::FakeDriver`, `htui_orch::fake::FakeToolHost`; `htui/src/agent_worker/tests/*.rs`; `htui-worker/tests/it/*.rs` | TDD per task, crate-scoped checks |

## Shared decisions
- **S1 Migration `0064_coordinator_checklist_turns.sql`** (T1). Forward-only, header in 0063's style (what, why, D2,
  "no cache migration": `run` is mirrored but no mirrored projection and no `Run` field reads the new column, claim 3;
  `schema_version` 64, so each box rebuilds its mirror once; a headless worker never migrates).
  `ALTER TABLE run ADD COLUMN checklist_of UUID REFERENCES run(id) ON DELETE CASCADE`;
  `ALTER TABLE run ADD CONSTRAINT chk_run_checklist_of CHECK (checklist_of IS NULL OR kind = 'coordinator')`;
  `CREATE UNIQUE INDEX uq_run_checklist_of ON run (checklist_of) WHERE checklist_of IS NOT NULL` (D2: one checklist turn
  per settled graph run, whatever its outcome, never re-opened automatically); `COMMENT ON` each object.
  `uq_run_item_live` and `uq_run_coordinator_live` are untouched. Pins: `Pending(63)`/`MigrationsPending(63)` to 64 and
  "sixty-three" to "sixty-four" at every site (claim 2), the version vector, `_sqlx_migrations` 63 to 64. No table is
  added, so `TABLES` and `it__connection__confirm` do not move. **Renumber at `scripts/hr collect` if 0064 is taken**
  (move the same pins).
- **S2 Store API** (T1). On `WriteStore` **and** `WorkerStore`, as `take_lease` is: the TUI host holds a `Writer`, the
  executor host an `H::Store: WorkerStore` (implementors: claim 4). Model in `htui-core/src/model/run.rs`, re-exported
  from `model`:
  - `pub struct TurnLease { pub owner: Uuid, pub box_id: BoxId, pub ttl: TimeDelta }`.
  - `pub enum TurnStart { Started, Live { run: RunId, step: StepId, box_id: Option<BoxId> }, Checklisted { run: RunId } }`
    (`Live.box_id` = the live turn's `lease_box_id`; `Checklisted` = a turn already exists for that graph run).
  - `pub struct ChecklistDue { pub item: ItemId, pub item_key: String, pub project: ProjectId, pub owner: CoordinatorOwner, pub run: RunId, pub started_by: UserId }`.
  - `pub struct CoordinatorTurn { pub run: RunId, pub step: StepId, pub status: RunStatus, pub agent_id: Option<AgentId>, pub executing_box: Option<BoxId>, pub finished_at: Option<DateTime<Utc>> }`.
  - `fn start_coordinator_turn(&self, spec: &CoordinatorRunSpec, lease: TurnLease, checklist_of: Option<RunId>) -> Result<TurnStart>`:
    one transaction: reap the owner's live coordinator turn when its lease has expired (S3), then
    `start_coordinator_run`'s owner checks and insert with `lease_owner = lease.owner`, `lease_box_id = lease.box_id`,
    `lease_expires_at = now + ttl` and `checklist_of`. A conflict on `uq_run_checklist_of` answers `Checklisted`; a
    `checklist_of` that names no `graph` run of the owner's project is `Constraint(checklist_turn_needs_a_graph_run())` =
    "a checklist turn is opened for a graph run of the coordinator's project". M1's `start_coordinator_run` is unchanged.
  - `fn finish_coordinator_turn(&self, run: RunId, owner: Uuid, status: RunStatus, failure: Option<&str>) -> Result<bool>`:
    fenced on `lease_owner = owner`; moves the run and its running step to `status` (`done`, `failed` or `cancelled`),
    writes `failure`, releases the lease; `false` when fenced or already terminal (nothing written).
  - `fn reap_coordinator_turns(&self, box_id: BoxId, now: DateTime<Utc>) -> Result<Vec<RunId>>`: every `running`
    coordinator turn with `executing_box_id = box_id` and an expired (or no) lease moves to `failed` with its running step,
    `failure = coordinator_turn_interrupted()` = "interrupted: the process hosting this coordinator turn stopped".
  - `fn checklist_turns_due(&self, box_id: BoxId) -> Result<Vec<ChecklistDue>>`: items whose close-out row shows
    (`ItemState::Done` by the `items` projection's own rule: open, latest non-cancelled graph run `done`, no unlanded
    record, claim 8), whose latest graph run's `executing_box_id` is `box_id`, whose project's `settings` hold a
    `coordinator` key (validated by the host through `resolve_coordinator`), and whose run no turn names in
    `checklist_of`; by `(run.finished_at, item.id)`, at most 20. `owner` is `Project(p)` (an item's project is never a
    scope row).
  - `fn last_coordinator_turn(&self, project: ProjectId) -> Result<Option<CoordinatorTurn>>`: the owner's newest terminal
    coordinator turn by `(started_at, id)` (M1 S3: `project` is `owner.project()`).
  - The two sentences live in `store/traits.rs` beside `coordinator_owner_is_a_scope_row`, each pinned by a unit test.
- **S3 Every turn holds a lease** (changes M1 S4/S8 for M3's hosts). A host mints through `start_coordinator_turn` under
  its own lease owner (the TUI's `AgentRuntime`: one `Uuid::now_v7()` per process; the executor: the runtime's walk
  owner, `Kit.owner`), TTL and heartbeat from `htui_orch::recover::LeaseTimes::from_app(&app)` (`ttl`, `refresh`; claim 13, the precedent
  is `htui/src/concepts.rs` ~776). `drive_turn` refreshes the
  lease each heartbeat beside the drive; a refused refresh cancels the session and ends the turn without writing
  (fenced). Tool writes use `StepFence::Lease(owner)`. A dead host's turn is reaped by the owner's next
  `start_coordinator_turn` (from any box) and by its box's sweep (`reap_coordinator_turns`). `adopt_runs` keeps skipping
  coordinator runs (claim 6), so nothing walks a turn. M1 S8's unleased listing arm stays (harmless). `model/liveness.rs`
  applies its lease rule to `RunKind::Graph` only (claim 7), so a turn is never labelled by its lease; that is kept (a turn's
  health is its run status and the reaping above), and T1 pins it with a unit test.
- **S4 The turn's working directory**: `coordinator_dir(root, project) = root/coordinator/<owner project id>`
  (`htui_orch::coordinator`, created if missing): stable per owner and box, so a CLI agent's `--resume` finds its session
  (CLI sessions are keyed by cwd). `root` is htui's config root (`identity::config_root()`): the TUI host reads it in
  `AgentRuntime::production`; the run runtime gets it through `RunRuntime::with_coordinator_root(PathBuf)` (set by
  `worker_cmd::serve` and `store_worker::lifecycle::spawn_hosted`). A runtime without one opens no checklist turn (one debug line). No
  `extra_dirs` and no project secrets in the session's env (a coordinator does no item work, `R-SEC-2`); the recorder's
  scrubber is the host's resolved one for the owner project when it has one, else `MinimalScrubber` over none.
- **S5 Resume or reseed** (`htui_orch::coordinator::plan_opening`). Read `last_coordinator_turn(owner.project())` and
  its `step_events`. **Resume** when that turn exists, its `executing_box` is this box, its `agent_id` is this turn's and
  `promote::opening_kind(caps, &events)` is `Resume(session_ref)`: `SessionSpec.resume = Some(session_ref)` and the
  opening is the delta seed (S6, `SeedPart::Delta`) plus the ask. Else **reseed** with the full seed (tail included). A
  resume whose start fails falls back to the reseed in the same turn, recording `resume_failed` first (MOD-37 M5's order,
  one recorder). `pub enum TurnOpening { Resume { session_ref: AgentSessionRef, delta: String, fallback: String }, Reseed(String) }`.
- **S6 The seed** (T2, pure over reads in `htui_core`).
  `reads::coordinator::seed::seed_facts<S: WorkerStore>(store, reach, owner, tail: &[SessionEvent]) -> Result<SeedFacts, ReadRefusal>`
  gathers `runs_below` (first page, limit 50, integration states included), `waiting_below` (first page, limit 50; its
  `close-out` rows are the open close-out rows; no proposal text, M2 S8), the owner project's
  `memory_entries(project, Some(vec![MemoryState::Active]))` (the `Active` argument already leaves suspect entries out,
  claim 9) passed through the freeze's public `select_memory` (its sort and token cap), and the previous turn's tail: the last 20 `prompt`/`follow_up` rows (author `person`) and agent-text rows
  (author `coordinator`), each cut to 1 KiB (the text is the row's `payload["text"]`, claim 10). `prompt::coordinator::render(facts, ask, part) -> String` writes, in order:
  a fixed header (whose coordinator it is; it reads and proposes only and never closes, lands or merges; the six tools
  of M2 S7 by name), the ask, the checklist target when there is one, waiting rows, runs below, memory entries, then the
  tail (`SeedPart::Full` only; `SeedPart::Delta` omits memory and tail). `SEED_BYTES = 24 * 1024`: sections are fitted
  from the last backwards (header and ask never cut); a cut section ends "(cut: N more)". `drive_turn` scrubs the
  opening fail-closed with the host's scrubber as `run_chat` scrubs a prompt (a refusal ends the turn `failed` with
  "not sent: ..."). `pub enum CoordinatorAsk { Message(String), Checklist { item: ItemId, key: String } }`; the checklist
  ask renders exactly: "The latest run of {key} finished and its close-out checklist is open. Read it, then propose its
  follow-ups (follow_up_propose), its resolution (resolution_propose) and re-confirms of its suspect citations
  (citation_propose). Do no item work."
- **S7 Checklist turns** (T4, D2). `sweep_once` starts `checklist_sweep(&ctx, box_id)` right after `land`, for the
  executing role only, on a task of its own (one per process, tracked like `memory_sweep`'s, awaited at shutdown). The
  task reaps this box's expired turns, reads `checklist_turns_due(box_id)` and for each row in order: the owner's
  `resolve_coordinator` (unset or malformed: skipped, nothing written), the agent enabled and not switched off on this box
  (else skipped, one debug line), then `start_coordinator_turn(spec, lease, Some(run))`: `Started` drives the turn to its
  end (boxed) before the next row; `Live` (a person's turn is open) leaves the row for a later sweep; `Checklisted` moves
  on. **The host box is the one that drove the settled graph run** (its `executing_box_id`), so exactly one box tries.
  `started_by` is the graph run's. Auto mode never closes (ANA-34 §7.6): the turn only proposes. On a box whose executor is
  the TUI the turn runs in the TUI's process (it dies with it and is reaped later); a `worker` box's survives the TUI
  closing.
- **S8 A message** (T5; D4; `R-TUI-6` "a message always opens a turn"). `StoreRequest::CoordinatorSend { target: CoordinatorTarget, text: String }`.
  The TUI host resolves the owner (S10), checks its `coordinator` setting (`NO_COORDINATOR` = "{slug} has no coordinator
  agent: Settings sets one"), then `start_coordinator_turn(.., None)`:
  `Started` hosts the turn here (frames to this request's address); `Live { step, .. }` sends the text as
  `request_follow_up(NewFollowUp { run_step_id: step, .. })`: `Queued` answers `CoordinatorTurn { via: FollowUp }`;
  `Refused(SessionEnded | NotRunning)` (the turn just ended) retries the start once; `Refused(NotStarted)` retries the
  follow-up up to 3 times 250 ms apart; any other refusal is `Failed` with its sentence. Replies:
  `StoreReply::CoordinatorTurn { owner: CoordinatorOwner, key: String, run: RunId, step: StepId, via: TurnVia }`,
  `pub enum TurnVia { Opened, FollowUp }`; an `Opened` turn then streams `StoreReply::Chat` frames at the request's address
  until `ChatFrame::Ended`. `StoreRequest::CoordinatorAsk { item: ItemId }` (T7's re-ask) takes the same path with
  `CoordinatorAsk::Checklist`, the item's project's coordinator and no `checklist_of` (a person's re-ask, D2).
  `ChatCancel { step_id }` of a turn this runtime hosts cancels it (closed `cancelled`); `ChatSend`/`ChatAnswer` for one are
  refused ("a coordinator conversation takes messages through chat.coordinator" / "answer it through the waiting list or
  the Chat tab's digits"): the tab sends `CoordinatorSend` and `CoordinatorAnswer` instead.
  **Answers from the Chat tab** (claim 19: `StoreRequest::AnswerPermission` needs the store's `PermissionId`, which a chat
  frame does not carry): `StoreRequest::CoordinatorAnswer { owner: CoordinatorOwner, step_id: StepId, option_id: String }`.
  The host reads `open_permissions` over the owner's scope (workspace of the owner, `project_ids: [owner.project()]`),
  takes the one open request of `step_id` (the relay parks one at a time), and answers it through the same write
  `AnswerPermission` serves (`answer_permission`, no kind or item check on either store); none open is `Failed` "no
  permission request is waiting on this turn". This works for a turn hosted here or elsewhere.
  **Follow-ups reach a coordinator turn on both stores** (claim 18): Pg `request_follow_up` (`pg/relay.rs` 863) inserts
  only `WHERE r.kind = 'graph'`; T1 widens it to `r.kind <> 'chat'` (Mem refuses only `Chat` already) and pins it with a
  conformance case over both stores.
- **S9 The production `RunStarter`** (T3, T4; changes M2 S9's host shape). `htui_orch::tools::LateStarter`: a
  `RunStarter` over `OnceLock<Arc<dyn RunStarter>>`; before `bind` it answers `Err(STARTER_NOT_READY)` = "htui is still
  starting: ask again in a moment"; a second `bind` keeps the first. Both production MCP hosts are built
  `with_starter(late.clone())`; once the runtime is configured, `late.bind(runtime.run_starter(host))`.
  `RunRuntime::run_starter(&self, host: H) -> Arc<dyn RunStarter>` answers a `RuntimeStarter` whose
  `start_run(item, workspace)` reads a `Kit`, builds its engine and calls `enqueue_on(item, RunMode::Manual, None, workspace, None)`
  (every deterministic start check, M2 claim 22), answering `Ok(row.id)`; the queued run is claimed by its driver box's
  claim scan like any queued manual run (the tool's task walks nothing). `Err` is the refusal's `Display`. The permission
  card shows what the relay recorded: `park` (`record/relay.rs` ~641) scrubs the request before `open_permission`, and a
  text that does not scrub clean fails closed without refusing: the summary is dropped and each label falls back to the
  tool kind's words, the request still opens (claim 11; `executor_scrub_refusal` is follow-up text's, not a card's). The Chat
  tab's strip shows the recorder's scrubbed frame. T3 plants a secret in `item_enqueue`'s `reason`: the row opens with no
  summary and kind-word labels, and no row, label or recorded event carries the secret.
  **Where it is bound** (claim 15: `configure()` is `Arc::get_mut(..).expect`, so `run_starter` comes after the last
  builder). Worker: `worker_cmd::serve` builds the late starter, `tools.with_starter(late.clone())`, then binds
  `runtime.run_starter(pg.clone())` after `with_secrets_and_components` (T4). TUI: `lib.rs::run` builds the late starter and
  attaches it to the `McpHost` before its `Arc`; it passes `late` into `store_worker::lifecycle::spawn_hosted` (a new
  parameter), which binds `late.bind(runs.run_starter(started.backend.clone()))` after `host_the_runtimes` and sets
  `with_coordinator_root` there (T8).
  **A `SetDsn` swap** (TUI only; the worker never swaps): the run runtime's `forget_server` (`runtime.rs`) bumps a server
  generation in `Shared`; a `RuntimeStarter` remembers the generation it was made at and, once it moved, answers
  `Err(STARTER_SERVER_MOVED)` = "htui moved to another database since it started: restart htui to let a coordinator
  start runs" instead of enqueueing on the database the session left. No swap path is edited and nothing is rebound (a
  `SetDsn` is a rare settings action; the refusal is in words and the restart fixes it).
- **S10 Owner resolution** (T5, T6; D7). `pub enum CoordinatorTarget { Owner(CoordinatorOwner), Scope { workspace: WorkspaceId, project: Option<ProjectId> } }`
  (`htui/src/store_worker/request.rs`). The waiting row's reveal sends `Owner`; the Chat tab's `chat.coordinator` sends
  `Scope { workspace: scope.workspace_id, project }` with `Some(p)` when the scope names exactly one project, else
  `None`. The host maps `Scope { project: None }` to the workspace's scope row (`Workspace { workspace, scope_row }`,
  MOD-147's read, claim 14) and `Some(p)` to `Project(p)`, or to the workspace's owner when `p` is the scope row. The
  display key is `KeyQualifier::coordinator`'s (`api coordinator`, `@platform coordinator`, M1 S9).
- **S11 Exposure, policy, scope** (T3). `coordinator_exposure()` = `ToolExposure { deny_kinds: vec![Edit, Delete, Move, Execute], command_run: false, ..Default::default() }`
  (no item work; reads, search and htui's MCP tools stay; exact `ToolKind` variant names per claim 21). Policy: the agent
  row's `settings.permission`, then `tools::pre_approve(&mut policy, &lease)` (every advertised htui tool but
  `ASKING_TOOLS`, so `item_enqueue` asks a person). `ToolScope`: `item_id: None`, `coordinator: Some(owner)`,
  `project_id: owner.project()`, `workspace_id: owner.workspace()`, `fence: StepFence::Lease(lease.owner)`,
  `output_kind: None`, `command_queue: false`, `toolbox_writes: false`, `extra_dirs: vec![]`, `cwd` from S4. The owner
  project's per-run cap applies through `RunCap` as for a chat.
- **S12 Debug stack** (ANA-36 rule 15, `htui-orch` stack memory). Every new future on a walk or sweep path is boxed:
  `Box::pin(checklist_sweep_task(..))`, `Box::pin(drive_turn(..))` at both hosts, and inside `drive_turn` the tool-lease
  open, the driver start and `drive` (`drive_once`'s shape). No task writes the lowercase literal "zeta"
  (`htui-agent/tests/extensibility.rs`).

## Files to Change
| File | Action | Task |
|---|---|---|
| `crates/htui-store/migrations/0064_coordinator_checklist_turns.sql` | CREATE | T1 |
| `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/connect.rs` | UPDATE | T1 |
| `crates/htui-core/src/model/run.rs`, `crates/htui-core/src/model/mod.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/{traits.rs,worker.rs,mem.rs,mem/handle.rs,mem/items.rs,mem/reach.rs,mem/write_store.rs}`, `crates/htui-core/src/model/liveness.rs` (one test) | UPDATE | T1 |
| `crates/htui-core/src/store/conformance/coordinator_turns.rs` | CREATE | T1 |
| `crates/htui-core/src/store/conformance.rs`, `crates/htui-core/src/store/conformance/dispatch.rs` | UPDATE | T1 |
| `crates/htui-store/src/pg/write/coordinator_turns.rs` | CREATE | T1 |
| `crates/htui-store/src/pg/write.rs`, `crates/htui-store/src/pg/relay.rs` (follow-up kind filter), `crates/htui-store/src/writer.rs`, `crates/htui-store/src/worker.rs`, `crates/htui-store/.sqlx/*` | UPDATE | T1 |
| `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs` (spies) | UPDATE | T1 |
| `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/tests/it/pg_conformance.rs` | UPDATE | T1 |
| `crates/htui-core/src/reads/coordinator.rs` (one line), `crates/htui-core/src/prompt/mod.rs` (one line) | UPDATE | T2 |
| `crates/htui-core/src/reads/coordinator/seed.rs`, `crates/htui-core/src/prompt/coordinator.rs` | CREATE | T2 |
| `crates/htui-orch/src/coordinator.rs`, `crates/htui-orch/src/coordinator/tests.rs` | CREATE | T3 |
| `crates/htui-orch/src/lib.rs` (one line), `crates/htui-orch/src/tools.rs` (`LateStarter`) | UPDATE | T3 |
| `crates/htui-worker/src/runtime/coordinator.rs`, `crates/htui-worker/tests/it/coordinator_turns.rs` | CREATE | T4 |
| `crates/htui-worker/src/runtime.rs`, `crates/htui-worker/tests/it/main.rs`, `crates/htui/src/worker_cmd.rs` | UPDATE | T4 |
| `crates/htui/src/lib.rs`, `crates/htui/src/store_worker/lifecycle.rs` (the `spawn_hosted` binding), `crates/htui/src/store_worker/tests/tool_host.rs` | UPDATE | T8 (after T5, which also edits `lifecycle.rs`) |
| `crates/htui/src/agent_worker/coordinator.rs`, `crates/htui/src/agent_worker/tests/coordinator_turns.rs` | CREATE | T5 |
| `crates/htui/src/agent_worker.rs`, `crates/htui/src/agent_worker/serve.rs`, `crates/htui/src/agent_worker/tests/mod.rs`, `crates/htui/src/store_worker/{request.rs,reply.rs,lifecycle.rs}`, `crates/htui/src/store_worker.rs`, `crates/htui/src/testkit.rs` | UPDATE | T5 |
| `crates/htui/src/ui/tabs/chat/mod.rs`, `crates/htui/src/app/action.rs`, `crates/htui/tests/it/snapshots/it__chat__chat_empty.snap`, `crates/htui/tests/it/snapshots/it__chat__chat_refused.snap` | UPDATE | T6 |
| `docs/htui-keys.md` (the default key print) | UPDATE | T6, then T7 |
| `crates/htui/src/keys/catalogue.rs`, `crates/htui/src/keys/views.rs` | UPDATE | T6, then T7 |
| `crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs`, `crates/htui/tests/it/backlog_keys.rs` | UPDATE | T7 |

## Tasks

Foundation: T1 (store) and T2 (seed) share no file and run side by side; T3 (orch driver) needs both. Then two lanes
that share no file: **lane A** T4 (executor host, the worker's starter binding); **lane B** T5 (TUI host), T6 (Chat tab
entry point), T7 (checklist re-ask), in that order. T8 (the TUI's starter binding) joins the lanes after T4 and T5: it
calls T4's `run_starter` and edits `lifecycle.rs` after T5 does.

### T1: Migration 0064 and the turn store API
- **Depends on**: none
- **Files**: `crates/htui-store/migrations/0064_coordinator_checklist_turns.sql` (new), `crates/htui-store/tests/it/migrations.rs`,
  `crates/htui-store/tests/it/connect.rs`, `crates/htui-core/src/model/run.rs`, `crates/htui-core/src/model/mod.rs`,
  `crates/htui-core/src/model/liveness.rs`, `crates/htui-store/src/pg/relay.rs`, `crates/htui-core/src/store/traits.rs`, `crates/htui-core/src/store/worker.rs`, `crates/htui-core/src/store/mem.rs`,
  `crates/htui-core/src/store/mem/handle.rs`, `crates/htui-core/src/store/mem/items.rs`, `crates/htui-core/src/store/mem/reach.rs`,
  `crates/htui-core/src/store/mem/write_store.rs`, `crates/htui-core/src/store/conformance.rs`,
  `crates/htui-core/src/store/conformance/dispatch.rs`, `crates/htui-core/src/store/conformance/coordinator_turns.rs` (new),
  `crates/htui-store/src/pg/write.rs`, `crates/htui-store/src/pg/write/coordinator_turns.rs` (new), `crates/htui-store/src/writer.rs`,
  `crates/htui-store/src/worker.rs`, `crates/htui-store/.sqlx/` (the new queries' entries), `crates/htui-agent/src/conformance.rs`,
  `crates/htui-agent/tests/it/recorder.rs`, `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/tests/it/pg_conformance.rs`
- **Check**: `cargo test -p htui-core --all-features --lib -- model:: store::`,
  `cargo test -p htui-core --all-features --test it mem_store::`,
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(migrations|connect|pg_conformance)::/)'`,
  `cargo test -p htui-agent --all-features --test it recorder::`,
  `cargo clippy -p htui-core -p htui-store -p htui-agent --all-features --all-targets -- -D warnings`,
  `cargo clippy -p htui-core -p htui-store -p htui-agent -- -D warnings`,
  and in `crates/htui-store` `cargo sqlx prepare --check -- --all-targets --all-features`
- **Action** (S1, S2, S3):
  - **Migration** per S1, with its header. `migrations.rs`: a second coordinator run naming the same `checklist_of`
    violates `uq_run_checklist_of`; a `graph` run with a `checklist_of` violates `chk_run_checklist_of`; deleting the graph
    run deletes the turn; a v63-to-v64 upgrade test beside the existing per-version ones (~15323). Move the count pins
    (claim 2): `connect.rs` `Pending(63)` 140, 241, `MigrationsPending(63)` 154 and the spelled text 141, 156-157,
    242-243; `migrations.rs` `MigrationState::Pending(63)` ~4915, ~5016 (text 4916, 5017), `HeadlessError::MigrationsPending(63)`
    ~5025, ~5048 (text 5026, 5049), the `_sqlx_migrations` count ~5199/5201, the version vector of
    `migrations_apply_on_a_clean_database` (161-287) gains 64 and its description (211) and `TABLES` messages (254, 281)
    name 0064, the doc comments at 49 and 156. `TABLES` stays 77; `it__connection__confirm` stays.
  - **Model**: `TurnLease`, `TurnStart`, `ChecklistDue`, `CoordinatorTurn` per S2 (`Debug, Clone, PartialEq, Eq`;
    `Serialize, Deserialize` on all but `TurnLease`), re-exported from `model`.
  - **Traits**: the five methods on `WriteStore` (`async fn`) and `WorkerStore` (`fn .. -> impl Future<Output = ..> + Send`),
    documented with S2's semantics; the two sentences with unit tests.
  - **Mem**: `State` (`store/mem.rs` ~366, `#[derive(Default)]`, so `MemStore::new` needs nothing) gains
    `checklist_turns: BTreeMap<RunId, RunId>` (graph run to its turn; `Run` gains no field, claim 5); the one explicit
    literal, `from_demo` (`mem/handle.rs` ~45, cfg demo, no `..Default`), names it. The methods sit in `mem/items.rs` beside `start_coordinator_run`; the
    lease is written as `State::take_lease` writes it (`lease_owners`, `lease_box_id`, `lease_expires_at`). The due read
    reuses the `items` projection's summaries and `ItemSummary::state() == ItemState::Done`. `State::remove_project`
    (`mem/reach.rs` ~566) prunes `checklist_turns` beside its `runs.retain` (~609), as it prunes `lease_owners` (~695); no
    single-run delete exists. `MemStore` arms in `mem/write_store.rs` and
    `store/worker.rs`.
  - **Pg** (`pg/write/coordinator_turns.rs`, `mod coordinator_turns;` in `pg/write.rs`): `start_coordinator_turn_impl` (one
    transaction: fail the owner's live coordinator run whose `lease_expires_at <= now()` with its running step, then
    `start_coordinator_run_impl`'s checks and insert with the lease columns and `checklist_of`; the checklist conflict read
    back as `Checklisted`), the finish (`WHERE lease_owner = $2`), the reap, the due read (its landing predicate copied
    from the `items` projection's `latest_run_landing`, claim 8) and `last_coordinator_turn`. `WriteStore` arms in
    `pg/write.rs`; `WorkerStore` arms for `PgStore` and `Writer` in `htui-store/src/worker.rs`; `Writer`'s `WriteStore` arms
    in `writer.rs`. `cargo sqlx prepare` for the new queries.
  - **Spies**: `UsageSpy` and `SpyStore` delegate each new method (claim 4).
  - **Follow-ups on a turn** (S8, claim 18): Pg `request_follow_up` (`pg/relay.rs` 863) inserts `WHERE r.kind <> 'chat'`
    instead of `= 'graph'` (its refusal re-read already names `ChatRun`); refresh its `.sqlx` entry. Mem needs no change.
  - **Liveness** (claim 7): a unit test `a_coordinator_turn_skips_the_lease_rule` beside
    `a_chat_run_and_a_promoted_step_skip_the_lease_rule` (`model/liveness.rs` ~641) pins that a running turn with an
    expired lease is labelled as a chat is.
- **Tests first** (new `conformance/coordinator_turns.rs`, each a `CASES` entry dispatched boxed in `dispatch.rs`; the
  `CASES` count pins +8 in `mem_store.rs` and `pg_conformance.rs`):
  - `a_coordinator_turn_starts_under_its_hosts_lease`: `Started`; the run carries the lease owner, box and expiry; a replay
    of the same spec answers `Started`; another spec for the owner answers `Live { box_id: Some(box), .. }`.
  - `an_expired_turn_is_reaped_when_the_owner_opens_another`: TTL 0, then a new spec answers `Started`; the old run is
    `failed` with `coordinator_turn_interrupted()`'s words and its step `failed`.
  - `a_checklist_turn_is_opened_once_per_graph_run`: `Started` with `Some(run)`, then finished; a later spec with the same
    `Some(run)` answers `Checklisted { run: first }` and writes nothing; a `checklist_of` naming a chat run is refused with
    `checklist_turn_needs_a_graph_run()`.
  - `finish_coordinator_turn_is_fenced_on_the_lease`: another owner's finish answers `false`; the right owner's `true`
    (run and step `done`, lease released); a second `false`.
  - `reap_coordinator_turns_fails_only_this_boxs_expired_turns`: a live-leased turn, an expired one on another box and an
    expired one here: only the last moves.
  - `checklist_turns_due_lists_a_settled_item_of_a_coordinated_project_once`: on the demo fixture with a `coordinator`
    setting on one project: a done item whose graph run this box drove is listed (with its `started_by`); one with a
    pending integration record is not; one in a project without the setting is not; one whose run another box drove is
    not; after a checklist turn for that run it is not.
  - `last_coordinator_turn_is_the_owners_newest_settled_turn`: two finished turns and a live one: the newer finished one,
    with its step, agent and executing box; another owner's turn is never answered.
  - `a_follow_up_reaches_a_leased_coordinator_turn`: a turn minted under a lease, its window opened with
    `open_follow_ups` under the lease owner, then `request_follow_up` on its step answers `Queued` and the payload is the
    text (Pg's widened filter); a chat run's still answers `Refused(ChatRun)`.
  - Unit: the two sentences' words; `TurnStart` round-trips through serde.

```context
crates/htui-store/migrations/0062_coordinator_runs.sql
crates/htui-store/tests/it/connect.rs :: L130-245
crates/htui-core/src/model/run.rs :: CoordinatorRunSpec, CoordinatorStart, L560-660
crates/htui-core/src/store/traits.rs :: WriteStore::start_coordinator_run, WriteStore::take_lease, WriteStore::refresh_lease, coordinator_owner_is_a_scope_row
crates/htui-core/src/store/worker.rs :: WorkerStore::take_lease, WorkerStore::refresh_lease, MemStore::take_lease
crates/htui-core/src/store/mem/items.rs :: State::start_coordinator_run, State::finish_chat_run
crates/htui-core/src/store/mem/runs.rs :: State::adopt_runs, State::take_lease
crates/htui-core/src/store/mem/write_store.rs :: MemStore::start_coordinator_run, MemStore::take_lease
crates/htui-core/src/store/conformance/coordinator.rs :: start_coordinator_run_mints_an_item_less_turn
crates/htui-store/src/pg/write/items_agents.rs :: PgStore::start_coordinator_run_impl, PgStore::finish_chat_run_impl
crates/htui-store/src/pg/write/runs.rs :: PgStore::take_lease_impl
crates/htui-store/src/worker.rs :: PgStore::take_lease, Writer::take_lease
crates/htui-agent/src/conformance.rs :: UsageSpy::start_coordinator_run, UsageSpy::take_lease
crates/htui-store/src/pg/relay.rs :: request_follow_up
crates/htui-core/src/model/liveness.rs :: L330-430, a_chat_run_and_a_promoted_step_skip_the_lease_rule
crates/htui-core/src/store/mem/reach.rs :: State::remove_project
```

### T2: The coordinator's seed: facts from the store, rendered to a budget
- **Depends on**: none
- **Files**: `crates/htui-core/src/reads/coordinator.rs`, `crates/htui-core/src/reads/coordinator/seed.rs` (new),
  `crates/htui-core/src/prompt/mod.rs`, `crates/htui-core/src/prompt/coordinator.rs` (new)
- **Edits in existing files**: one `pub mod seed;` line (and its doc line) in `reads/coordinator.rs`; one `pub mod coordinator;`
  line in `prompt/mod.rs`.
- **Check**: `cargo test -p htui-core --all-features --lib -- reads::coordinator:: prompt::coordinator::`,
  `cargo clippy -p htui-core --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-core -- -D warnings`
- **Action** (S6):
  - `reads::coordinator::seed`: `pub struct SeedFacts { pub coordinator: String, pub runs: RunsBelow, pub waiting: WaitingBelow, pub memory: Vec<SeedMemory>, pub tail: Vec<TailLine> }`
    (`coordinator` is the display key), `pub struct SeedMemory { pub kind: MemoryKind, pub subject: String, pub body: String }`,
    `pub struct TailLine { pub author: TailAuthor, pub text: String }`, `pub enum TailAuthor { Person, Coordinator }`,
    `pub const SEED_PAGE: u8 = 50`, `pub const TAIL_LINES: usize = 20`, `pub const TAIL_LINE_BYTES: usize = 1024`;
    `pub async fn seed_facts<S: WorkerStore>(store: &S, reach: &ReadReach, owner: CoordinatorOwner, tail: &[SessionEvent]) -> Result<SeedFacts, ReadRefusal>`
    (`runs_below` and `waiting_below` with `PageQuery { cursor: None, limit: SEED_PAGE }`; memory through
    `WorkerStore::memory_entries(owner.project(), Some(vec![MemoryState::Active]))`, whose `Active` argument already drops
    suspect entries, then the freeze's public `select_memory` for its order and token cap, claim 9; `None` read as none) and `pub fn tail_lines(events: &[SessionEvent]) -> Vec<TailLine>` (the last `TAIL_LINES`
    `prompt`/`follow_up` rows as `Person` and agent-text rows as `Coordinator`, each cut at a char boundary to
    `TAIL_LINE_BYTES`; the text is the row's `payload["text"]`, read here directly since `event_from_row` is private, claim 10). Types `Debug` and
    `Clone` only (nothing here is serialised).
  - `prompt::coordinator`: `pub const SEED_BYTES: usize = 24 * 1024`, `pub enum CoordinatorAsk` (S6), `pub enum SeedPart { Full, Delta }`,
    `pub fn render(facts: &SeedFacts, ask: &CoordinatorAsk, part: SeedPart) -> String`, `pub fn checklist_ask(key: &str) -> String`
    (S6's sentence). Sections and fitting per S6; plain text, one heading line per section (`## waiting below` ...), no JSON.
- **Tests first** (unit, in each file):
  - `seed_facts` on `MemStore::demo()` with a project owner: its runs and waiting rows equal `runs_below`/`waiting_below`'s;
    a retired and a superseded memory entry are absent; a planted draft title is absent from the facts' `Debug` (M2 S10).
  - `tail_lines`: 30 rows give the last 20 in order with their authors; a 3 KiB text is cut to 1 KiB on a char boundary;
    tool-call rows are skipped.
  - `render`: `Full` holds every section in order and names the six tools; `Delta` holds neither memory nor tail; facts over
    `SEED_BYTES` are cut from the tail backwards with "(cut: N more)" and never in the header or the ask; the result is
    at most `SEED_BYTES` plus the ask's length; `checklist_ask("FEAT-9")` is S6's sentence word for word.

```context
crates/htui-core/src/reads/coordinator.rs :: L1-80, PageQuery, RunsBelow, WaitingBelow, WaitingLine, runs_below, waiting_below
crates/htui-core/src/store/worker.rs :: WorkerStore::memory_entries, WorkerStore::step_events
crates/htui-core/src/model/memory.rs :: MemoryEntry, L85-115
crates/htui-core/src/prompt/mod.rs :: L1-60
crates/htui-core/src/prompt/edit_help.rs :: L1-80
crates/htui-agent/src/replay.rs :: L100-130
crates/htui-orch/src/graph.rs :: resolve
crates/htui-core/src/model/event.rs :: L1-60
```

### T3: Orch: one turn driver for both hosts, and the late run starter
- **Depends on**: T1, T2
- **Files**: `crates/htui-orch/src/coordinator.rs` (new), `crates/htui-orch/src/coordinator/tests.rs` (new),
  `crates/htui-orch/src/lib.rs`, `crates/htui-orch/src/tools.rs`
- **Edits in existing files**: one `pub mod coordinator;` line in `lib.rs`; `LateStarter` and its two constants only in `tools.rs`.
- **Check**: `cargo test -p htui-orch --all-features --lib -- coordinator:: tools::`,
  `cargo clippy -p htui-orch --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-orch -- -D warnings`
- **Action** (S3, S4, S5, S9, S11, S12):
  - `tools.rs`: `pub const STARTER_NOT_READY: &str`, `#[derive(Default)] pub struct LateStarter(OnceLock<Arc<dyn RunStarter>>)`
    with `pub fn bind(&self, starter: Arc<dyn RunStarter>) -> bool` and `impl RunStarter for LateStarter` (delegate, or
    `Err(STARTER_NOT_READY.to_owned())`); a hand-written `Debug` ("bound"/"unbound").
  - `coordinator.rs`, public API:
    - `pub fn coordinator_dir(root: &Path, project: ProjectId) -> PathBuf`; `pub fn coordinator_exposure() -> ToolExposure`.
    - `pub enum TurnOpening` (S5); `pub async fn plan_opening<S: WorkerStore>(store: &S, reach: &ReadReach, owner: CoordinatorOwner, box_id: BoxId, agent: AgentId, caps: DriverCaps, ask: &CoordinatorAsk) -> Result<TurnOpening, TurnError>`
      (S5 over `last_coordinator_turn`, `step_events`, `opening_kind`, then T2's `seed_facts` and `render`).
    - `pub struct TurnHost<'a, S: WorkerStore> { pub store: &'a S, pub tools: Option<&'a dyn ToolHost>, pub driver: Box<dyn AgentDriver>, pub agent: &'a AgentSummary, pub policy: PermissionPolicy, pub box_id: BoxId, pub user: UserId, pub lease: TurnLease, pub heartbeat: Duration, pub cwd: PathBuf, pub scrubber: &'a MinimalScrubber, pub run_cap: Option<RunCap>, pub hostname: HostnameLine, pub ui: Option<mpsc::Sender<DriverEnvelope>>, pub control: Control }`
      (`Control` is the type `htui_agent::drive` reads, claim 12; `record::relay` is private, so T3 uses the re-export).
    - `pub enum TurnOutcome { Done, Cancelled, Failed(String), Fenced, CapExceeded }`; `pub enum TurnError { Store(StoreError), Read(ReadRefusal) }`.
    - `pub async fn drive_turn<S: WorkerStore>(host: TurnHost<'_, S>, spec: &CoordinatorRunSpec, opening: TurnOpening) -> TurnOutcome`.
      The turn is already minted under `host.lease` (the host called `start_coordinator_turn`). Steps: open the tool lease
      with S11's `ToolScope` (boxed; a refused open ends the turn `failed` with the host's words); policy and
      `pre_approve`; scrub the opening (refusal: `failed`, "not sent: ..."); `SessionSpec` (empty env,
      `coordinator_exposure()`, htui's server, `resume` from the opening, `budget_micros` from the cap); one `Recorder` with
      the host's `ui` sender; the start (boxed), with S5's fallback on a failed resume;
      a `Relay` with every field named (it has no `Default`, claim 12): `store`, `owner: lease.owner`, `run`, `step`,
      `session: RelaySessionId::new()`, `policy: &policy`, `poll: RELAY_POLL`, `grace: RELAY_GRACE`, `now: &|| Utc::now()`
      (a clock closure), `follow_ups: true`; `Box::pin(drive(..))` raced against the heartbeat loop
      (`refresh_lease` every `heartbeat`; `false` cancels the session with the driver's grace and answers `Fenced`); then
      `finish_coordinator_turn(run, lease.owner, status, failure)` (`Done` to `done`, `Cancelled` to `cancelled`,
      `Failed`/`CapExceeded` to `failed`; `Fenced` writes nothing). The tool lease is declared before the session so it drops
      after it (`drive_once`'s order).
- **Tests first** (`coordinator/tests.rs`: `MemStore::demo()`, `FakeDriver` scripts, `FakeToolHost`; a turn minted with
  `start_coordinator_turn` on a demo project):
  - a scripted turn (text, done) ends `Done`: run and step `done`, lease released; the tool lease was opened once with
    `coordinator: Some(owner)`, `item_id: None`, `fence: Lease(owner)` and is closed (`host.live() == 0`).
  - a follow-up queued with `request_follow_up` while the fake holds the turn is recorded as a `follow_up` row and answered
    in the same session; once the session ended a new `request_follow_up` is refused `SessionEnded`.
  - a permission request for `mcp__htui__item_enqueue` is not pre-approved: a `step_permission` row is open and listed as a
    `Coordinator` waiting row (M1 T3's read); answering it in the store resumes the session. With a secret value in the
    scrubber and in the request's `reason` input, the row still opens, with no summary and the option labels in the tool
    kind's words (the relay fails closed without refusing, claim 11), and neither the row nor any recorded event carries
    the secret (S9).
  - `plan_opening`: no previous turn gives `Reseed` without a tail section; a previous turn on this box with a banner and
    `caps.resume` gives `Resume { session_ref }`; the same on another box, with another agent, or with
    `caps.resume == false` gives `Reseed` whose text holds the previous turn's tail lines.
  - a resume the fake refuses records `resume_failed`, then opens with the reseed in the same turn (`seq` strictly
    increasing: one recorder).
  - a lease taken over mid-turn (`refresh_lease` answers `false`) ends `Fenced` and writes no finish.
  - an opening that does not scrub clean ends `Failed("not sent: ...")` and the driver never started.
  - `LateStarter`: unbound answers `STARTER_NOT_READY`; bound delegates; a second `bind` answers `false` and keeps the first.
  - `coordinator_exposure()` denies exactly the four kinds; `coordinator_dir` is `root/coordinator/<id>`.

```context
crates/htui-orch/src/engine/step_session.rs :: Engine::drive_once
crates/htui-orch/src/promote.rs :: opening_kind, StepResume, L60-140
crates/htui-orch/src/tools.rs :: ToolScope, RunStarter, StartFuture, ASKING_TOOLS, pre_approve, ToolHost
crates/htui-agent/src/record/relay.rs :: Relay, drive, park, L1-140
crates/htui-orch/src/recover.rs :: LeaseTimes
crates/htui-agent/src/driver.rs :: SessionSpec, DriverCaps, ToolExposure, AgentDriver
crates/htui-agent/src/fake.rs :: FakeDriver, L1-120
crates/htui-orch/src/fake.rs :: FakeToolHost
crates/htui/src/agent_worker/chat.rs :: chat_policy, help_exposure, L700-830
crates/htui-orch/src/engine/tests/relay.rs :: request_follow_up, L1-120
```

### T4: The executor hosts checklist turns; the production run starter is bound
- **Depends on**: T3
- **Files**: `crates/htui-worker/src/runtime.rs`, `crates/htui-worker/src/runtime/coordinator.rs` (new),
  `crates/htui-worker/tests/it/main.rs`, `crates/htui-worker/tests/it/coordinator_turns.rs` (new), `crates/htui/src/worker_cmd.rs`
- **Edits in runtime.rs**: the `mod coordinator;` line, the `sweep_once` call, `Shared`'s three fields, `with_coordinator_root`,
  `run_starter`, the generation bump in `forget_server`, the shutdown await.
- **Check**: `cargo test -p htui-worker --all-features --lib -- runtime::coordinator::`,
  `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^coordinator_turns::/)'`,
  `cargo test -p htui --features testkit --lib -- worker_cmd::`, `cargo test -p htui --features testkit --test it --no-run`,
  `cargo clippy -p htui-worker -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui-worker -p htui -- -D warnings`
- **Action** (S4, S7, S9, S12):
  - `runtime/coordinator.rs` (a child of `runtime`, so it reads `Kit`, `TaskCtx` and `Shared`):
    `pub(super) fn checklist_sweep<H, P>(ctx: &TaskCtx<H, P>, box_id: BoxId)` starts one tracked task (none while one runs,
    none without a coordinator root, none without a tool host: a turn without tools cannot propose). The task:
    `reap_coordinator_turns(box_id, now)`, `checklist_turns_due(box_id)`, then per row S7's checks and
    `Box::pin(open_checklist_turn(..)).await`, which reads a `Kit`, resolves the owner project's setting
    (`resolve_coordinator`), finds the agent in `kit.agents` (enabled, not switched off here), builds its driver from
    `kit.drivers`, mints `CoordinatorRunSpec::mint(owner, box_id, due.started_by, agent, model)` and calls
    `start_coordinator_turn(&spec, TurnLease { owner: kit.owner, box_id, ttl }, Some(due.run))`; on `Started` it calls
    `plan_opening` with `CoordinatorAsk::Checklist { item, key }` and `Box::pin(drive_turn(..))` with `ui: None` and the
    run's control. `Live` and `Checklisted` move on. Every skip is one `tracing::debug!` naming the item key.
    `pub(super) struct RuntimeStarter<H, P>` with `impl RunStarter` per S9 (a `Kit::read` refusal, `walks.closed()`
    (`PREEMPTED`) or the engine's refusal is the `Err` sentence; a server generation other than the one it was made at
    answers `STARTER_SERVER_MOVED`, S9).
  - `runtime.rs`: `Shared` gains `coordinator_root: Option<PathBuf>`, the checklist task's slot and
    `server_generation: AtomicU64` (bumped by `forget_server`); `pub const STARTER_SERVER_MOVED: &str` (S9's words);
    `pub fn with_coordinator_root(mut self, root: PathBuf) -> Self` (through `configure()`, as `with_tool_host`);
    `pub fn run_starter(&self, host: H) -> Arc<dyn RunStarter>` (holds the `Arc<Shared<P>>`: called after every builder,
    claim 15); `sweep_once` calls `coordinator::checklist_sweep(&ctx, box_id)` right after `land`; shutdown awaits the task
    as it awaits the memory sweep's.
  - `worker_cmd::serve`: `let late = Arc::new(LateStarter::default())`; `tools.with_starter(late.clone())` before
    `Arc::new(tools)`; `.with_coordinator_root(root.clone())` on the runtime (the config root `serve` already reads); after
    `with_secrets_and_components` (the last builder, claim 15) `late.bind(runtime.run_starter(pg.clone()))`. The TUI's
    binding is T8's.
- **Tests first** (`tests/it/coordinator_turns.rs` in the `memory_sweep.rs` harness shape: `MemStore::demo()`, `Executor::Worker`,
  a worker-role runtime with a `FakeToolHost`, a fake driver factory and a tempdir coordinator root; one project's
  `coordinator` setting planted):
  - a done item whose graph run this box drove gets exactly one checklist turn: a `coordinator` run with `checklist_of` =
    that run, its opening names the item key (S6's sentence), the fake calls `follow_up_propose` through the tool host and
    the turn ends `done`; the next sweep opens none.
  - no setting, a malformed setting, a disabled agent, or a run another box drove: no turn, nothing written.
  - a person's live turn of the owner: the sweep leaves the row; after it ends the next sweep opens the checklist turn.
  - an expired turn on this box is reaped `failed` by the sweep (S2's sentence).
  - a `tui`-role runtime on a `worker` box opens none (I-1).
  - `RuntimeStarter::start_run` on an open item queues a `manual` run (`Ok(id)`, the row `queued`); on a closed item it
    answers the engine's refusal sentence; the starter's own task walks nothing; after `forget_server` it answers
    `STARTER_SERVER_MOVED` and queues nothing.
  - Unit (`runtime::coordinator`): the skip reasons' log words; `checklist_sweep` starts no second task while one runs.

```context
crates/htui-worker/src/runtime.rs :: sweep_once, memory_sweep, Kit, Kit::read, Kit::engine, TaskCtx, Shared, RunRuntime::with_tool_host, RunRuntime::configure, RunRuntime::forget_server, Role::executes, start_run
crates/htui-worker/tests/it/memory_sweep.rs :: L1-120
crates/htui-worker/tests/it/main.rs
crates/htui/src/worker_cmd.rs :: serve
crates/htui-mcp/src/host.rs :: McpHost::with_starter, McpHost::with_search
crates/htui-core/src/prompt/settings.rs :: resolve_coordinator
crates/htui-orch/src/recover.rs :: LeaseTimes
crates/htui-orch/src/engine/commands.rs :: Engine::enqueue_on
```

### T5: The TUI hosts a person's coordinator turn
- **Depends on**: T3
- **Files**: `crates/htui/src/agent_worker.rs`, `crates/htui/src/agent_worker/coordinator.rs` (new),
  `crates/htui/src/agent_worker/serve.rs`, `crates/htui/src/agent_worker/tests/mod.rs`,
  `crates/htui/src/agent_worker/tests/coordinator_turns.rs` (new), `crates/htui/src/store_worker/request.rs`,
  `crates/htui/src/store_worker/reply.rs`, `crates/htui/src/store_worker.rs`, `crates/htui/src/store_worker/lifecycle.rs`,
  `crates/htui/src/testkit.rs`
- **Edits in agent_worker.rs**: the `mod coordinator;` line; `AgentRuntime`'s lease owner and coordinator root, set in
  `new`/`production` (`identity::config_root()`), with `with_coordinator_root` for tests.
- **Check**: `cargo test -p htui --features testkit --lib -- agent_worker:: store_worker::`,
  `cargo test -p htui --features testkit --test it --no-run`,
  `cargo clippy -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui -- -D warnings`
- **Action** (S3, S4, S8, S10):
  - **Requests and replies**: `StoreRequest::CoordinatorSend { target: CoordinatorTarget, text: String }` and
    `StoreRequest::CoordinatorAsk { item: ItemId }` and `StoreRequest::CoordinatorAnswer { owner, step_id, option_id }` (S8;
    names `coordinator_send`, `coordinator_ask`, `coordinator_answer`), `CoordinatorTarget` (S10),
    `StoreReply::CoordinatorTurn { owner, key, run, step, via: TurnVia }` and `TurnVia`. Both requests join the agent
    runtime's routes beside `ChatStart` in `store_worker.rs` (`try_serve`), `lifecycle.rs` and `testkit.rs` (`Harness::drive`);
    refused offline with `DATABASE_UNREACHABLE` as `ChatStart` is. All three requests are served by the agent runtime.
  - **`agent_worker/coordinator.rs`**: `impl AgentRuntime { pub(super) async fn coordinator_send(&mut self, backend: &Backend, replies: &mpsc::UnboundedSender<ReplyEnvelope>, addr: ReplyAddr, target: CoordinatorTarget, ask: CoordinatorAsk) -> Result<Served, StoreError> }`:
    resolve the owner (S10) and its key, `resolve_coordinator` (unset: `Failed` with `NO_COORDINATOR`), the agent row
    (missing, disabled or switched off: the chat's own refusals), box and user; then S8's start-or-follow loop over
    `start_coordinator_turn(&spec, TurnLease { owner: self.lease_owner, box_id, ttl }, None)` and `request_follow_up`.
    On `Started`: register a `LiveChat` under the step (its commands take `Cancel` only, S8), build `Frames` at `addr`,
    answer `CoordinatorTurn { via: Opened }` once the driver started, and return
    `Served::Start { step_id, task: Box::pin(answering("coordinator", turn_task(..), Some(answer))) }`, where `turn_task`
    runs `plan_opening` and `htui_orch::coordinator::drive_turn` with `ui: Some(..)` forwarding frames, closes with
    `ChatFrame::Ended`, and drops the `LiveChat`. TTL and heartbeat from the app settings' lease period (claim 13); the cwd
    is `coordinator_dir(root, owner.project())`.
  - **`coordinator_answer`** (same file): S8's answer path: `open_permissions` over the owner's scope, the step's one open
    request, then `answer_permission(permission, option_id)`; answered with the write's own reply (`PermissionAnswered` or
    its refusal, whichever `AnswerPermission` answers today).
  - **`serve.rs`**: the three arms; `ChatSend`/`ChatAnswer` for a coordinator step answer S8's refusals.
- **Tests first** (`tests/coordinator_turns.rs`, the `fixture_with_spec_spy` shape over `MemStore::demo()` with a
  `coordinator` setting, a scripted fake agent and a tempdir root):
  - `CoordinatorSend` to `Owner(Project(p))` with no live turn: `CoordinatorTurn { via: Opened, key: "<slug> coordinator" }`,
    then `Chat` frames and `Ended`; a `coordinator` run under this runtime's lease, finished `done`; its prompt row holds the
    seed's header and the message.
  - a second send while the fake holds the turn: `via: FollowUp`; the same step gets a `follow_up` row; no second run.
  - a send after the turn ended opens a new turn that resumes the first's session (the fake records `resume`).
  - a live turn held by another lease owner (planted) whose window is not open: the follow-up is retried, then `Failed`
    with the refusal's sentence.
  - `Scope { project: None }` on a workspace opens the scope row's turn (`Workspace { .. }` owner, `@<slug> coordinator`).
  - no setting: `Failed` with `NO_COORDINATOR`'s words and no run; offline: `DATABASE_UNREACHABLE`.
  - `ChatCancel` of the hosted step: the run closes `cancelled`, `Ended { Cancelled }`; `ChatSend` to it is refused with
    S8's words.
  - `CoordinatorAsk { item }`: the opening holds S6's checklist sentence for the item's key; the run's `checklist_of` is
    none.
  - `CoordinatorAnswer` while the fake turn is parked on a permission request: the step's row is answered with the option
    and the session resumes; with none open: `Failed` with S8's words.
  - `StoreRequest::name` pins the three names.

```context
crates/htui/src/agent_worker.rs :: AgentRuntime, LiveChat, ChatCommand, AgentRuntime::new, AgentRuntime::production
crates/htui/src/agent_worker/chat.rs :: AgentRuntime::start, run_chat, ChatBinding, close_run, L1-60
crates/htui/src/agent_worker/serve.rs :: AgentRuntime::serve_request
crates/htui/src/store_worker/request.rs :: L80-125
crates/htui/src/store_worker/reply.rs :: ChatFrame, L370-390
crates/htui/src/store_worker.rs :: try_serve, scope_row_ref
crates/htui-store/src/backend.rs :: Backend::scope_project
crates/htui-orch/src/recover.rs :: LeaseTimes
crates/htui/src/agent_worker/tests/mod.rs :: fixture_with_spec_spy, start, send_at
crates/htui/src/agent_worker/tests/chat_commands.rs :: L1-80
```

### T6: The Chat tab opens a coordinator conversation (D7)
- **Depends on**: T5
- **Files**: `crates/htui/src/ui/tabs/chat/mod.rs`, `crates/htui/src/keys/catalogue.rs`, `crates/htui/src/keys/views.rs`,
  `crates/htui/src/app/action.rs`, `docs/htui-keys.md`, `crates/htui/tests/it/snapshots/it__chat__chat_empty.snap`,
  `crates/htui/tests/it/snapshots/it__chat__chat_refused.snap`
- **Edits**: `action.rs` the coordinator reveal's doc only; `docs/htui-keys.md` is the default key print pinned by
  `keys_file::the_key_reference_page_is_the_default_print` (regenerate it with `--print-keys`); the two chat snapshots move
  because the idle and refused hint rows gain the key (claim 16).
- **Check**: `cargo test -p htui --features testkit --lib -- ui::tabs::chat:: keys:: keys_file:: app::`,
  `cargo test -p htui --features testkit --test it -- keys_file:: chat::`, no `.snap.new` left,
  `cargo clippy -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui -- -D warnings`
- **Action** (S8, S10):
  - **Action**: `Act::ChatCoordinator`, `row(Act::ChatCoordinator, Chat, "coordinator", &["c"], "coordinator")` (claim 16),
    its `position` arm (the next free index), in `CHAT_LIVE`'s layer; `IDLE_HINT` and `ENDED_HINT` gain
    `Hint::One(Act::ChatCoordinator, "coordinator")`.
  - **Coordinator mode** on `ChatTab`: `coordinator: Option<CoordinatorView>`,
    `pub struct CoordinatorView { pub target: CoordinatorTarget, pub key: String, pub step: Option<StepId>, pub following: bool }`.
    `chat.coordinator` enters it for the scope (S10's `Scope` target; the key reads "coordinator" until the first reply
    names it) and opens the composer. `reveal(RevealTarget::Coordinator { owner, key, .. })` enters it for `Owner(owner)`
    and replaces M1's refusal (`a_coordinator_reveal_says_no_conversation_is_open` becomes
    `a_coordinator_reveal_opens_its_conversation`). In coordinator mode `submit` sends `CoordinatorSend { target, text }`;
    `CoordinatorTurn { via: Opened }` binds the session to the step (frames render as a chat's); `via: FollowUp` of a step
    this tab is not streaming sends `StepEvents(step)` and renders the followed tail (MOD-43's follow) under the live header,
    without leaving coordinator mode (the composer stays usable: each submit is a `CoordinatorSend`). A digit on a parked
    request sends `StoreRequest::CoordinatorAnswer { owner, step_id, option_id }` (the option id from the frame's request,
    as the strip reads it today) instead of `ChatAnswer`: a chat frame carries no store `PermissionId`, so the host finds the
    row (S8, claim 19). `Esc Esc` sends
    `ChatCancel` for a turn this tab streams. The header reads `<key> · <agent> · <model> · session <ref>` (`fit_header`).
    The transcript keeps earlier turns; a new `Opened` turn appends a rule line "next turn". `chat.next_agent` or a plain
    chat start leaves coordinator mode (one session per tab; MOD-103 is open).
- **Tests first** (unit, `chat/mod.rs` `tests`, its `Shell`/`Emit` helpers):
  - `c` on an idle tab with a one-project scope emits nothing until submit, then
    `CoordinatorSend { target: Scope { project: Some(p), .. }, text }`; with a whole-workspace scope `project: None`.
  - a coordinator reveal enters the mode for `Owner(owner)` and the next submit sends that target.
  - `CoordinatorTurn { via: Opened }` then `Chat` frames render under the coordinator header; `via: FollowUp` of another step
    emits exactly one `StepEvents(step)`.
  - a digit on a parked request emits `CoordinatorAnswer` with the frame's option id, never `ChatAnswer`; `Esc Esc` emits `ChatCancel` for the streamed step.
  - replay mode still sends nothing (`every_key_the_live_tab_acts_on_sends_nothing_in_replay` with `c` added).
  - catalogue: the row resolves to `c` under the defaults (`CHAT_LIVE`, `keys/views.rs` ~1448), the catalogue's conflict
    tests pass, a key file rebinds it; `docs/htui-keys.md` matches the default print.

```context
crates/htui/src/ui/tabs/chat/mod.rs :: ChatTab, ChatTab::submit, ChatTab::answer, ChatTab::reveal, ChatTab::on_reply, ChatTab::header, IDLE_HINT, ENDED_HINT
crates/htui/src/keys/catalogue.rs :: L2710-2730, position
crates/htui/src/keys/views.rs :: CHAT_LIVE
crates/htui/src/app/action.rs :: RevealTarget, RevealKind
crates/htui/src/store_worker/request.rs :: L80-125
```

### T7: The checklist asks its coordinator again (D2's re-ask)
- **Depends on**: T6
- **Files**: `crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs`,
  `crates/htui/src/keys/catalogue.rs`, `crates/htui/src/keys/views.rs`, `docs/htui-keys.md`, `crates/htui/tests/it/backlog_keys.rs`
  (and new snapshots only)
- **Check**: `cargo test -p htui --features testkit --lib -- ui::tabs::backlog::detail::runs:: keys:: keys_file::`,
  `cargo test -p htui --features testkit --test it -- backlog_runs:: backlog_keys:: keys_file::`, no `.snap.new` left,
  `cargo clippy -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui -- -D warnings`
- **Action** (S8): `Act::RunsAskCoordinator`, `row(Act::RunsAskCoordinator, Runs, "ask_coordinator", &["t"], "ask coordinator")`
  (claim 17: `A` is `runs.accept`; `t` is free in the Runs stack per `docs/htui-keys.md`), its `position` arm and layer, offered only while the checklist is showing (`Act::RunsCloseOut`'s
  condition). It emits `StoreRequest::CoordinatorAsk { item }` and the checklist shows "asked the coordinator" until the
  next read; a `Failed` `coordinator_ask` shows its sentence on the checklist's notice line (no coordinator set: S8's
  `NO_COORDINATOR`). The checklist's hint row names the key through the stack. `docs/htui-keys.md` gains the row; `backlog_keys.rs`'s Runs
  key strings (~114) gain `t`.
- **Tests first**: `t` on a checklist emits one `CoordinatorAsk` for the item and nothing on a row without a checklist;
  the refusal renders on the notice line; the catalogue row resolves and conflicts with nothing; a new insta snapshot of
  the checklist hint row with the key.

```context
crates/htui/src/ui/tabs/backlog/detail/runs.rs :: RunsTab::action, L1100-1140
crates/htui/src/ui/tabs/backlog/detail/runs/checklist.rs :: L1-120
crates/htui/src/keys/catalogue.rs :: L2435-2500, position
crates/htui/src/keys/views.rs :: L1215-1235
crates/htui/tests/it/backlog_keys.rs :: L90-140
```

### T8: The TUI binds its run starter and coordinator root
- **Depends on**: T4, T5
- **Files**: `crates/htui/src/lib.rs`, `crates/htui/src/store_worker/lifecycle.rs`, `crates/htui/src/store_worker/tests/tool_host.rs`
- **Check**: `cargo test -p htui --features testkit --lib -- store_worker::`, `cargo test -p htui --features testkit --test it --no-run`,
  `cargo clippy -p htui --all-features --all-targets -- -D warnings`, `cargo clippy -p htui -- -D warnings`
- **Action** (S4, S9; claim 15): `lib.rs::run` builds `let late = Arc::new(LateStarter::default())` and attaches
  `with_starter(late.clone())` to the `McpHost` before its `Arc` (beside `with_search`); `--demo` included (a memory
  backend). `store_worker::lifecycle::spawn_hosted` gains a `starter: Option<Arc<LateStarter>>` parameter (its callers pass
  it: `lib.rs::run` and `store_worker/tests/tool_host.rs` ~210, which passes `None`); after `host_the_runtimes` and before
  `started` moves, it calls `late.bind(runs.run_starter(started.backend.clone()))` and sets
  `with_coordinator_root(identity::config_root()?)` on the run runtime among its builders (before `host_the_runtimes`;
  `--demo`: none, so a demo opens no checklist turn). A `SetDsn` later is S9's generation refusal; nothing here rebinds.
- **Tests first** (`store_worker/tests/tool_host.rs`): a hosted spawn with a starter binds it (an `item_enqueue` through
  the host reaches the run runtime and queues a manual run on the memory backend); with `None` nothing is bound and
  `item_enqueue` answers `STARTER_NOT_READY`; the existing `spawn_hosted_installs_no_host_on_a_memory_backend` keeps its
  assertion.

```context
crates/htui/src/lib.rs :: L280-357
crates/htui/src/store_worker/lifecycle.rs :: spawn_hosted, host_the_runtimes, L60-140
crates/htui/src/store_worker/tests/tool_host.rs :: L180-240
crates/htui-orch/src/tools.rs :: RunStarter
```

## Test strategy
- Store semantics (T1): conformance cases over MemStore and PgStore (test Postgres on 5440); the constraints have their
  own `migrations.rs` tests.
- The seed (T2) is pure: unit tests over `MemStore::demo()`.
- The driver (T3) runs against `FakeDriver` scripts (banner, resume refusal, held turns, permission requests) and
  `FakeToolHost`, with the real `htui_agent::record::relay`.
- Both hosts are tested through their real runtimes with fake drivers: the worker runtime's sweep in the `htui-worker`
  `it` binary (T4), the TUI's agent runtime in `htui`'s `agent_worker::tests` (T5).
- UI (T6, T7): unit tests over `Emit`, the catalogue tests, new insta snapshots only.
- **Owed on the host (live, not testable in the sandbox)**: one live smoke with a real agent (claude CLI; agy ACP if
  available): set a project's `coordinator` setting; `c` in Chat, ask "what is still open?", watch the turn call
  `run_query`/`waiting_query`; a second message after it ended resumes the session (claude `--resume` from S4's cwd);
  finish an item's run on a `worker` box, close the TUI, reopen: the checklist shows a coordinator follow-up and a proposed
  resolution; an `item_enqueue` asks through a permission card in the waiting list whose text is scrubbed; the full gate
  on the merged tree.

## Validation
```bash
cargo test -p htui-core --all-features --lib -- model:: store:: reads::coordinator:: prompt::coordinator::
cargo test -p htui-core --all-features --test it mem_store::
cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(migrations|connect|pg_conformance)::/)'
cargo test -p htui-agent --all-features --test it recorder::
cargo test -p htui-orch --all-features --lib -- coordinator:: tools::
cargo test -p htui-worker --all-features --lib -- runtime::coordinator::
cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^coordinator_turns::/)'
cargo test -p htui --features testkit --lib -- agent_worker:: store_worker:: ui::tabs::chat:: ui::tabs::backlog::detail::runs:: keys:: keys_file:: worker_cmd::
cargo test -p htui --features testkit --test it -- keys_file:: chat:: backlog_runs:: backlog_keys::
(cd crates/htui-store && cargo sqlx prepare --check -- --all-targets --all-features)
cargo clippy --workspace --all-features -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh --only doc
```
The full gate is the maintainer's, on the host, at merge (item runs never run it).

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| A coordinator turn is walked, adopted or counted as an item run | Low | M1's readers skip it; `adopt_runs` adopts `graph` runs only (claim 6); the new column is in no `Run` field and no mirrored projection (claim 3) |
| Checklist turns loop or cost a session per sweep | Medium | `uq_run_checklist_of` (one per graph run, any outcome), one host box (the run's driver), one checklist task per process, one live turn per owner (D4) |
| A dead host's turn blocks its owner | Medium (a TUI crash) | S3: every turn leased and heartbeated; reaped on the owner's next open and by its box's sweep |
| A CLI resume fails because the cwd moved | Medium | S4's stable per-owner directory; a failed resume falls back to the reseed in the same turn (S5) |
| The permission card leaks a secret | Low | The relay scrubs before `open_permission` and fails closed (summary dropped, kind-word labels; claim 11); T3's planted-secret test |
| A follow-up to a coordinator turn is refused on Pg only | Settled | T1 widens Pg `request_follow_up` to `kind <> 'chat'` and pins it on both stores (claim 18) |
| A TUI `SetDsn` leaves the starter on the old database | Low | S9: the runtime's server generation; the starter refuses in words after a swap, a restart rebinds |
| The executor's sweep stalls behind an agent session | Medium | S7: the checklist sweep runs on its own tracked task, never inside `sweep_once` |
| Debug-stack overflow from the new futures | Medium | S12: every new walk or sweep future boxed, `drive_once`'s pattern |
| The late starter is never bound | Low | T4 binds it in both production entry points; `STARTER_NOT_READY` says so |
| Migration 0064 collides with a parallel branch | High | Renumber at `scripts/hr collect`; move the `Pending` pins, the spelled count and `_sqlx_migrations` |
| Live behaviour (resume across turns, a headless executor's permission card) differs from the fakes | High | Fake-driver coverage here; the live smoke owed on the host |

## Acceptance
- [ ] All tasks complete
- [ ] Validation passes
- [ ] Patterns mirrored, not reinvented
- [ ] A Chat-tab message opens a TUI-hosted turn; a message during a live turn reaches it as a `follow_up` (D4); the next message resumes or reseeds (S5)
- [ ] A settled item's close-out row opens one executor-hosted checklist turn under a lease, idempotent on the graph run (D2)
- [ ] `item_enqueue` is served by a production starter in the TUI and the worker; its card is scrubbed
- [ ] No cache migration; `uq_run_item_live` untouched; no workspace relay (M4); no link request (D3)

## Verified claims

Fact-check 2026-11-28 (claims 1-21; #20 checked by the main thread). AMENDED = the claim was false or partly true and
the plan now says what the tree does.

| # | claim | verdict | evidence |
|---|---|---|---|
| 1 | Next migration is 0064; cache migrations unaffected | TRUE | migrations end at 0063 |
| 2 | Migration-count pins | AMENDED | connect.rs as stated (140, 141, 154, 156-157, 241-243); added migrations.rs pins (Pending(63) ~4915/~5016, MigrationsPending(63) ~5025/~5048, `_sqlx_migrations` ~5199/5201, version vec 161-287 with 211/254/281, docs 49/156) and a v63→v64 test (~15323) to T1; TABLES 77 and connection__confirm stay |
| 3 | New `run` column needs no cache migration or `Run` field | TRUE | refresh_run names 23 columns; adopt_runs_impl's outer SELECT names columns |
| 4 | WriteStore / WorkerStore implementors | TRUE | mem/write_store.rs:5, pg/write.rs:416, writer.rs:438, UsageSpy conformance.rs:811, SpyStore recorder.rs:499; store/worker.rs:1138, htui-store worker.rs:131, :958 |
| 5 | Mem State, init and cascade files | AMENDED | State mem.rs:366 derives Default; only literal is from_demo (handle.rs:45); cascade is State::remove_project (reach.rs:566, runs.retain 609); T1 prunes there, no single-run delete |
| 6 | adopt_runs adopts graph runs only | TRUE | both stores filter kind = graph |
| 7 | Liveness exempts only Chat | AMENDED | the lease rule applies to Graph only (liveness.rs:346, 421), so a turn is skipped, never labelled; S3 reworded, T1 adds a pin test beside :641 |
| 8 | items projection and ItemState::Done are the close-out row | TRUE | latest_graph_run_of (mem/runs.rs:63), Pg kind='graph' non-cancelled; of_landing (item.rs:87); waiting_below CLOSE_OUT |
| 9 | Freeze has a callable suspect filter | AMENDED | graph::resolve → memory_entries(project, Some([Active])) then pub select_memory; the Active argument is the filter; S6/T2 reworded |
| 10 | Session rows carry text where event_from_row reads it | AMENDED | text is payload["text"]; event_from_row is private, T2 reads the payload itself |
| 11 | Relay refuses an unscrubbable card with executor_scrub_refusal | AMENDED | park (relay.rs:641) scrubs and fails closed without refusing (no summary, kind-word labels); executor_scrub_refusal is follow-up text's; S9 and T3's test changed |
| 12 | drive signature and Relay window | AMENDED | record::relay is private (use htui_agent::drive); Relay has no Default, T3 names store, owner, run, step, session, policy, poll, grace, now, follow_ups |
| 13 | lease_period gives TTL and heartbeat | AMENDED | lease_period is private and TTL-only; S3/T3/T4/T5 use htui_orch::recover::LeaseTimes::from_app (ttl, refresh; precedent concepts.rs:776) |
| 14 | A Backend read resolves a workspace's scope row | TRUE | Backend::scope_project (backend.rs:1527); store_worker.rs::scope_row_ref (1107) |
| 15 | run_starter after the last builder, both entry points | AMENDED | configure() is Arc::get_mut().expect (runtime.rs:1860); worker binds after with_secrets_and_components (T4); TUI runtime is built in lifecycle::spawn_hosted, so new T8 binds there (lib.rs, lifecycle.rs, tests/tool_host.rs:210); SetDsn settled as the generation refusal (S9) |
| 16 | `c` free in [chat]; keys snapshots | AMENDED | c free (CHAT_LIVE views.rs:1448); the "snapshot" is docs/htui-keys.md (keys_file test) plus it__chat__chat_empty/refused.snap; T6 Files and checks updated, T7 adds backlog_keys.rs |
| 17 | `A` free in [runs] | AMENDED | A is runs.accept (catalogue.rs:2439-2443); T7 uses `t` (free per docs/htui-keys.md) |
| 18 | request_follow_up refuses only chat runs | AMENDED | true on Mem (mem/relay.rs:498); Pg inserts only WHERE kind='graph' (pg/relay.rs:863); T1 widens to kind <> 'chat' and adds a both-store conformance case |
| 19 | AnswerPermission answers any listed run's row | AMENDED | true (no kind check), but it needs a store PermissionId a chat frame lacks; T5 adds CoordinatorAnswer {owner, step_id, option_id}, T6 sends it |
| 20 | Lanes share no file but T6∩T7 (ordered) | TRUE | main thread: only keys/catalogue.rs and keys/views.rs (now also docs/htui-keys.md), T6 then T7; T8 follows T4 and T5 on its Depends-on edges |
| 21 | ToolKind has edit, delete, move, execute | TRUE | not reported against; ACP kinds |
