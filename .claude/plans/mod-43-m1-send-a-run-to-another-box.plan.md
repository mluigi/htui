# Plan: MOD-43 M1 — Send a run to another box

**Source PRD**: `.claude/prds/mod-43-remote-dispatch.prd.md`
**Selected Milestone**: 1 — Send a run to another box
**Complexity**: Large
**Status**: complete (2026-11-17, `hr/MOD-43`, `353ef8d5`..`15d49fd1`; gate 9,868/9,869, the known `cache::` load flake).
**Routing**: plan path off the existing PRD, ultracode accepted at routing. Four code tasks. T1 and T2 are
foundations, serial. T3 and T4 depend on T2 only and share no file, so they may run in parallel; the default lane is
serial (T1 → T2 → T3 → T4), since a worktree costs about 10 GB of `target/`. T5 is the orchestrator's close-out text.
No `code-architect`: every shape mirrors an existing one (MOD-130's target cascade and refusals, MOD-116's target
chooser, MOD-132 M3's key and question).

## Open questions

**Answered by the maintainer, 2026-11-17: 1 (a), 2 (a), 4 (a), 5 (a), each as recommended; 3 takes the
recommended `O` (the key is configurable).** The options stay here for the record.

1. **A worker box's checkouts** (T2, P7). The PRD's open question is settled from the code: a missing checkout is
   refused **at run start, here**. This box can read B's `repo_box_path` rows (`WorkerStore::repo_box_paths(repo)`
   reads every box's). On B the isolator would fail the first step instead, with `isolation refused: no checkout for
   this repo on this box` (`isolate/real.rs:43`, `runtime.rs:1025` `repo_map`). What the code cannot settle is how a
   box that only runs `htui worker` gets its checkouts registered at all. Today only a TUI on that box writes them:
   `SetRepoPath` canonicalises a path on its own filesystem (`hierarchy.rs:425`), and `htui provision` registers none.
   Options:
   - (a) the refusal names the box and the repo and says how to fix it: open `htui` on that box once, then set the
     path in Settings › Hierarchy. A headless way (the worker inferring checkouts under a root, or setting another
     box's path from here) becomes a new item.
   - (b) M1 adds a headless way.

   **Recommended: (a)**, and the item is filed at close-out (T5).
2. **Auto mode's tag pre-filter** (D3). `ready_items` keeps an entry only when **this** box has its tags
   (`pg/read.rs` `ready_items` doc; `auto_queue.rs:883` `a_queued_item_missing_a_tag_waits_unblocked`). MOD-130 M3
   Q2 left that filter on this box until MOD-44. So an item cascaded to B whose tags only B has is never admitted
   here. Options:
   - (a) keep the filter in M1, and note it on MOD-44;
   - (b) filter on the cascaded target's box. That puts cascade resolution into the runner, and an item missing tags
     here would then be refused at enqueue (blocked, with a note) instead of waiting unblocked.

   **Recommended: (a)**. D3 works for every item whose tags this box also has.
3. **The key** (T4). `O` is free in every catalogue row (no row binds `"O"`; `D` is bound only in Skills ›
   Templates). Options: `O` ("run **o**n…", beside `o` open output), `D` (dispatch). **Recommended: `O`**, act
   `RunsStartOn`, name `backlog.runs.start_run_on`, label `run on box`.
4. **What a picked run's refusal writes** (T2, P8). Today every start refusal except a retired target writes a note
   on the item and blocks it (`engine.rs:1765` `refuse_target`, `:1684` `refuse_missing_tags`, `:1666`
   `refuse_rung_four`). Options:
   - (a) a refusal of a run started from the picker writes nothing: the choice is for this run only (D2), and the
     sentence is on the status line at once;
   - (b) block the item as `R` does.

   **Recommended: (a)**.
5. **When a box's `local` target row comes to exist** (T1, P1, P2). Options:
   - (a) on first ask: the picker's run start (or a test) calls `box_target(B)`;
   - (b) seeded for every machine box, by a backfill in `0046` and in both stores' registration.

   (b) adds a row per box to every target list. That moves `it__workspaces_manage__target_picker_100`, and
   registration changes in both stores and the demo seed. **Recommended: (a)**. A box's row then appears in the
   Workspaces target chooser (`workspace_setup.rs:664` lists every live target) once it has been picked once. That
   chooser is the M1 path for a cascade level to name B (D3). T5 notes on MOD-123/MOD-116 that a box with no row yet
   cannot be chosen there.

## Summary

1. **A box can have its own `local` target** (T1). Today the schema forbids it: `chk_target_local_shape` keeps
   `box_id` NULL on `local`, `uq_target_one_local` allows one `local` row in all, and `create_target` refuses the kind
   (`0040_execution_targets.sql:38-41`).
   - Migration `0046` lets each machine box hold one `local` row, bound to it, next to the built-in unbound `this box`.
   - `0046` also adds `picked` to `run.target_source`.
   - The store gains `box_target(box)` (get or create) and `box_choices(item)` (the picker's rows, on the database
     clock).
2. **That target is runnable and waits for its box** (T2).
   - `run_start_refusal` no longer refuses a `local` target bound to another box. It refuses an executor that box
     does not know instead, and the engine refuses a repo in scope that box has no checkout of.
   - `driver_of` names no driver for `local`, so the run is queued with `target_box_id = B` and
     `executing_box_id = NULL`. B's executor claims it through the existing `queued_runs_on_box`/`claim_run`.
   - `Command::StartRun` gains `on: Option<BoxId>`. The start hands a run queued elsewhere back as `queued` and never
     claims it here.
3. **It runs end to end, and in auto mode** (T3).
   - A Postgres test: box A starts a run on box B, and B's real worker loop walks it to `done`.
   - Auto mode tests: a cascaded item is admitted here, queued for B, holds no slot here, and keeps the batch open
     until B ends it.
   - The queue overlay names B.
4. **The "run on…" key** (T4). `O` opens a box picker: each machine box with its executor, its last-seen age and the
   item's missing tags. Choosing one starts this run on that box.
   - A `start_run` refused for missing tags opens the same picker, filtered to the boxes that have them. Choosing one
     unblocks the item, then starts the run.
   - The Runs pane says `runs on <box> · picked for this run`.

## Shared decisions

Every brief carries this section.

- **P1 — a box's `local` target** (T1). Migration `0047_box_local_target.sql`, forward-only, with a header in
  `0045`'s style:
  - `chk_target_local_shape` is dropped and re-added as `CHECK (kind <> 'local' OR (locator = '{}'::jsonb AND
    retired_at IS NULL))`: `box_id` is free on `local`.
  - `uq_target_one_local` is dropped. `CREATE UNIQUE INDEX uq_target_local_box ON target (box_id) NULLS NOT DISTINCT
    WHERE kind = 'local'` allows one unbound `local` row (the seeded `this box`) and at most one per box (Postgres 18).
  - `chk_run_target_source` is dropped and re-added with `'picked'` appended.
  - Comments are updated on `target.box_id` and `run.target_source`.
  - Nothing is mirrored newly. `target` is already mirrored as a full replace, and the cache tables have no CHECKs
    (`cache_migrations/0014_execution_targets.sql`), so there is no cache migration. `cache_meta.schema_version`
    moves to 46 through `PgStore::schema_version()`, so each box rebuilds its mirror once.
  - A bound `local` row means "a worktree on that box, driven by that box's own executor" (D1). `box_id` NULL keeps
    meaning "the box that starts the run".
  - The existing store rules apply to it unchanged: `create_target`, `edit_target`, `retire_target` and
    `delete_target` refuse every `local` row (`mem.rs:12268`, `:12307`, `:12613`; `pg/write.rs:4250`, `:4310`,
    `:2287`).
- **P2 — `box_target`** (T1).
  `WriteStore::box_target(&self, box_id: BoxId) -> Result<Target>` is "the `local` target bound to machine `box_id`,
  created on first ask". `WorkerStore::box_target` has the same signature and delegates, as `claim_run` does.
  - It refuses a box that is not this user's or does not exist with `NotFound { entity: "box" }`.
  - It refuses a container with `Constraint(box_target_refused(hostname))`: `box <host> is a container; only a
    machine runs a local target`. The sentence lives in `store/traits.rs` beside `target_name_refused`.
  - The name is the box's hostname, cut to 64 chars. When another target already holds that name, it is
    `<hostname cut to 53> (<first 8 hex of the box id>)`.
  - Postgres does it in one transaction: it reads the box `FOR NO KEY UPDATE` (fact-check: `FOR SHARE` lets two
    first asks both pass the arbiter pre-check and one fail `23505` on `uq_target_name`; this lock serialises them),
    then
    `INSERT … ON CONFLICT (box_id) WHERE kind = 'local' DO NOTHING`, then reads the row. Two first asks race to one
    row. Memory does the same under its lock.
  - It answers the same row on every later ask, even after the hostname changes. The name is not rewritten.
- **P3 — `TargetSource::Picked`** (T1). Declared after `Default`, stored as `"picked"`. `chosen_by` returns
  `"you, for this run"`, so a refusal reads `…; chosen by you, for this run`. `resolve_target` never answers it; only
  the engine's `on` path does (P6).
- **P4 — `box_choices`** (T1).
  `WriteStore::box_choices(&self, item: ItemId) -> Result<BoxChoices>`, in `htui-core` `model/box_.rs`:

  ```rust
  pub struct BoxChoices { pub at: DateTime<Utc>, pub boxes: Vec<BoxChoice> }
  pub struct BoxChoice {
      pub box_id: BoxId, pub hostname: String, pub executor: Executor,
      pub last_seen_at: DateTime<Utc>, pub missing: Vec<String>,
  }
  ```

  Both derive `Debug, Clone, PartialEq, Eq`.
  - `at` is the database clock (`clock_timestamp()`; Memory uses its own clock), so an age is `at - last_seen_at` and
    never this box's clock (the PRD's skew risk).
  - `boxes` holds this user's **machine** boxes (containers are left out), ordered by hostname bytes, then id.
  - `executor` is `Executor::of(&row.settings)` (`box_.rs` I-1 reading).
  - `missing` is the item's `required_tags` that the box has neither probed nor declared, sorted by bytes and
    deduplicated: the same rule as `missing_tags(item, box)` (`mem.rs:7274-7287` `State::missing_for`).
  - An unknown item is `NotFound { entity: "item" }`.
- **P5 — run-start rules for a `local` target on another box** (T2, `htui-core` `model/target.rs`).
  - `run_start_refusal`: the `BoundElsewhere` check is skipped when `target.kind == Local`, and stays for every other
    kind. The `BoundElsewhere` sentence loses `(MOD-43)`: `target {name} belongs to box {owner}; start the run there
    or choose another target`.
  - A `local` target whose bound machine is not `here` and whose `Executor::of(&bound.settings)` is `Other` gets the
    new `TargetRefusal::UnknownExecutor { name, host, executor: String }`. Its sentence is `box {host}'s executor
    `{executor}` is not known to this build; set it in Settings › Boxes or choose another box`. It is checked after
    `NotRunnable` and before `NotReady`.
  - `driver_of` answers `None` for `Local` as well as `Enrolled`: `!matches!(kind, Local | Enrolled) && runs_on !=
    here`.
  - New `TargetRefusal::NoCheckout { name, host, repos: Vec<String> }`, whose sentence is `box {host} has no checkout
    of {repos joined ", "}; open htui on that box and set the path in Settings › Hierarchy, or choose another box`.
    The engine computes it (P7). `TargetRefusal` has no exhaustive match anywhere, so the new variants break nothing.
  - `htui-core` `model/overlap.rs` gains `pub fn missing_tags_in(sentence: &str) -> Option<Vec<String>>`, the inverse
    of `missing_tags_failure`. It reads the tags after the last `missing tags: `, split on `, `, and accepts only
    `is_declared_tag` tags. T4 uses it.
- **P6 — `Command::StartRun.on`** (T2).
  - The variant gains `on: Option<BoxId>`: "the box this run goes to, from the picker; `None` resolves the cascade".
  - Every construction site adds `on: None`, except the picker's. There are 95 literals plus two full destructures;
    T2 lists them, and the compiler is the check.
  - `Engine::enqueue` keeps its signature and calls the new
    `pub async fn enqueue_on(&self, item, mode, repo_scope, workspace, on: Option<BoxId>)`.
  - `enqueue_with` takes `on`. With `Some(b)`, the chosen target is
    `ResolvedTarget { target: WorkerStore::box_target(b)?.id, source: TargetSource::Picked }`. With `None` it is the
    cascade, as today.
  - The binding, refusals, tags, resolution and `create_run` follow unchanged, on that target.
- **P7 — the no-checkout refusal** (T2). In `enqueue_with`, after resolution and before `create_run`, only when the
  chosen target is `Local` and `on` (`runs_on`) is not this box:
  - every repo of `resolved.repo_scope` needs a `WorkerStore::repo_box_paths(repo)` row on `on`;
  - the missing repos, named through `WorkerStore::repos(project)` in scope order, give `TargetRefusal::NoCheckout`;
  - the refusal goes through `refuse_target` (the item is blocked and noted, or not, by P8).

  A local run on this box is unchanged: the isolator still refuses there.
- **P8 — a picked run's refusals write nothing** (T2, open question 4). When `on.is_some()`, `refuse_target`,
  `refuse_missing_tags` and `refuse_rung_four` skip `block_if_idle` and raise the same `EngineError`. A cascade-chosen
  start blocks exactly as today.
- **P9 — the start hands back a run queued elsewhere** (T2).
  - `Engine::start_run`: after `enqueue_on`, when the run row's `driver()` (`run.rs:345`) is not this box, it answers
    `CommandOutcome::Started { run, rest: Rest { run: Queued, position: None, failure: None } }` and never calls
    `claim`.
  - `htui-worker` `runtime.rs` `start_run` gets the same rule: the run row is read before the claim, as it already is
    for `queued_at`, and a run whose driver is not `kit.box_id` answers that outcome, as the `Tails::HandBack` branch
    does (`:3068-3078`).
  - Nothing is queued for a retry here (`ctx.shared.queue`), and `claim_queued` never sees it: `queued_runs_on_box`
    keys on the driver (`pg/read.rs` `queued_runs_on_box`).
  - The TUI's `walking_refusal` (`runtime.rs:3050-3052`) still runs first: a TUI whose **own** box executor is unknown
    refuses every start, a run picked for another box included. Kept on purpose (fail closed, I-1); not exempted.
- **P10 — auto mode (D3)** (T3). No runner change.
  - `admit` → `enqueue_in_batch` → `enqueue_with(on: None)` already queues a cascaded item for B once P5 lifts the
    refusal.
  - Slots: `free_slots` counts `running_runs_on_box(here)` and `queued_runs_on_box(here)`, both keyed on this box
    (executing box, or driver). A run queued for B counts on neither after its admitting sweep, so it never holds a
    slot here. B's `claim_run` checks B's slots, keyed on `executing_box_id == B` (`mem.rs:7618-7625`).
  - Within one sweep, `admitted` still counts every admission against `free`, remote ones included. That paces
    admissions to B by this box's free slots per sweep (about 5 s), and that is accepted.
  - The batch stays open while any run with its `batch_id` is live, whatever box it is on: `close_drained_batch`
    keys on `r.batch_id` (`pg/write.rs:15119-15125`). The spend cap is per batch, and the walk on B reads
    `run_batch_spend`.
  - The tag pre-filter stays on this box (open question 2).
- **P11 — the key and the picker** (T4, open question 3).
  - **Key.** `Act::RunsStartOn`, `backlog.runs.start_run_on`, default `["O"]`, label `run on box`.
    - Its row goes after `start_run` (`catalogue.rs:2158-2164`), and it joins `RUNS_BROWSE` after `RunsStartRun`.
    - It is appended last to the test `ALL` list, with `position` 258, and `CATALOGUE.len()` becomes 259.
  - **Stack.** New `RUNS_PICK: Stack = Stack::new(&[Layer::view(Context::BacklogRuns, &[]), CONFIRM, LIST, MODAL])`,
    `WORKSPACES_PICK`'s shape (`keys/views.rs:1348`): `j`/`k` move, `y` chooses, `n`/`Esc` closes. It is registered
    in `views.rs`'s every-stack list and in `stack.rs`'s declared list (`"in the run-on picker"`, appended).
  - **Reading the choices.** `StoreRequest::RunOnChoices { item }` is answered by `StoreReply::RunOnChoices { item,
    choices: Box<BoxChoices> }`, served through `Backend::writer()`. Offline it is `Unreachable(DATABASE_UNREACHABLE)`,
    as `box_settings::serve` is (`box_settings.rs:121-124`).
  - **The press.** `O` reads `actions.run` (the `R` verdict, `start_enabled`): `Err` goes to the status line, and
    `Ok` sends `RunOnChoices` and enters `Mode::RunOn(RunOnStage::Loading { offer: None })`.
  - **The modal**, titled `Run on`, one row per box: `<hostname>` (`· this box` on this box), `<executor>`,
    `seen <age>`, then `needs <tags>` or `ready`.
    - The age is `seen_ago(at - last_seen_at)`: `12 s`, `4 min`, `3 h`, `2 d`.
    - A row with missing tags or an `Other` executor is listed, but `y` on it puts its reason on the status line
      instead of choosing it.
  - **The choice.** `y` sends `Command::StartRun { item, mode: Manual, repo_scope: None, workspace:
    Some(ctx.scope.workspace_id), on: Some(box) }` and goes back to browsing.
  - The picker lives in a new module, `ui/tabs/backlog/detail/runs/run_on.rs`, beside `execution_graph.rs`. It holds
    `RunOnStage`, its render, `seen_ago` and the row text.
- **P12 — the missing-tags offer** (T4, R-ORCH-10).
  - `R` arms `offer: Some(item)` on the pane.
  - A `StoreReply::Failed { request: "start_run", message }` for that item, whose `missing_tags_in(message)` is
    `Some`, sends `RunOnChoices` and enters `RunOnStage::Loading { offer: Some(missing) }`. The cascade's refusal has
    already blocked the item.
  - The offer's rows are only the boxes whose `missing` is empty, and its title is `Run on a box with <tags>`. With no
    such box, the status line reads `no box has <tags>` and the pane goes back to browsing.
  - A choice in an offer sends `Command::Unblock { item }` and enters `RunOnStage::Unblocking { on }`.
    `OrchReply::Done(Unblocked { case: Reopen, .. })` then sends `StartRun { on: Some(on) }`.
  - Any `Failed` with request `unblock` ends the stage, and its sentence is on the status line already.
  - Any other key or `Esc` drops the offer.
- **P13 — the box is named where the person looks**.
  - **T4: `target_line`** (`runs.rs:1595`). A `Picked` run reads `runs on {name} · picked for this run`, and every
    other source keeps `from {source}`. The run grid's box column already shows the target box's hostname while
    nothing executes (`RunSummary.box_hostname`, `run.rs:2020-2022`).
  - **T3: the queue overlay.** No change: `EntryState::Elsewhere` already reads `queued for <driver hostname>`
    (`queue.rs:620-629`), and the driver of a run queued for B is B. T3 pins it.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Constraint swap in a migration | `0040_execution_targets.sql:38-41`, `:64-65`; header of `0045_run_collect_local_tip.sql` | `ALTER TABLE … DROP CONSTRAINT`, re-add by the same name |
| Migration pins | `crates/htui-store/tests/it/migrations.rs:152`, `:174`, `:4621-4622`, `:4722-4723`, `:4731-4732`, `:4754-4755`, `:4906-4907`; `tests/it/connect.rs:140-141`, `:156-157`, `:241-243` | 45 → 46, "forty-six", "MOD-43 M1's 0047_box_local_target.sql" |
| Migration test | `migrations.rs:10575` `migration_0045_adds_run_collect_local_tip` (`MIGRATOR.run_to`, SQLSTATE checks) | over a v45 schema |
| `.sqlx` regeneration | memory note: a migrated scratch DB, never the empty compose `htui` DB | |
| Store write with a name rule | `mem.rs:12268` `State::create_target`; `pg/write.rs:4250` `PgStore::create_target` | refusals before writes |
| Store conformance | `store/conformance.rs` cases + `CASES`; `htui-store/tests/it/pg_conformance.rs:93` `EXPECTED_CASES` | 395 → 397 |
| Second machine in Memory | `mem.rs:19000` `demo_with_foreign_and_second_box`; `htui-worker/tests/it/landing.rs:99` | `data.boxes.push(..)`, `MemStore::from_demo` |
| Second machine on Postgres | `htui-store/tests/it/pg_criteria.rs:6693` `second_box`; `htui/tests/it/worker_pg.rs:816` `another_box` | a second `PgStore` client registered as another box |
| Engine target tests | `engine.rs:20599` `a_local_run_names_no_driver`, `:20622` `enqueue_on_a_child_box_target_names_this_box_the_driver`, `:21018` `a_retired_target_refusal_neither_blocks_nor_notes` | `harness_engine!`, `recorded_target` |
| Worker hand-back | `runtime.rs:3068-3078` (`Tails::HandBack` answers `Started { Queued }`); `htui/src/run_worker.rs:3489` `on_a_worker_box_start_run_only_queues` | |
| A chooser of targets | `workspace_setup.rs:664` `target_choices`; `keys/views.rs:1348` `WORKSPACES_PICK`; `tests/it/workspaces_manage.rs:588` (snapshot `target_picker_100`) | `j`/`k`, `y`, `n`/`Esc` |
| Writer-gated read | `box_settings.rs:121-124` `serve` (`DATABASE_UNREACHABLE` offline) | |
| Key row, label in a sentence | `catalogue.rs:2147-2161`; `runs.rs:166` `no_runs_next` | |
| A reply chained on `Done` | `runs.rs:817` `on_orch` (close-out `InFlight` → `Browse`) | |
| Failed request routing | `runs.rs:2374` (`Failed { request, .. } if ORCH_NAMES.contains(request)`) | |

## Tasks

### T1 — Schema and store: a box's local target, the picked source, the box choices (foundation)

- **Files**:
  - `crates/htui-store/migrations/0047_box_local_target.sql` (new): P1;
  - `crates/htui-core/src/model/target.rs`:
    - `TargetSource::Picked` and its `chosen_by` arm;
    - doc comments on `Target.box_id`, `NewTarget` and the module head (a `local` row may be bound, P1);
    - tests `target_source_matches_the_check_list` (`:817`, now seven, with `"picked"` last) and
      `chosen_by_names_every_level` (`:846`);
  - `crates/htui-core/src/model/box_.rs`: `BoxChoice`, `BoxChoices` (P4);
  - `crates/htui-core/src/model/mod.rs`: exports;
  - `crates/htui-core/src/store/traits.rs`: `WriteStore::box_target`, `WriteStore::box_choices`, `box_target_refused`;
  - `crates/htui-core/src/store/worker.rs`: `WorkerStore::box_target` and the `MemStore` impl (delegates);
  - `crates/htui-core/src/store/mem.rs`: `State::box_target`, `State::box_choices`, the `MemStore` `WriteStore` arms,
    unit tests with a second machine (`demo_with_foreign_and_second_box`);
  - `crates/htui-core/src/store/conformance.rs`: cases `box_target_binds_one_local_target_per_machine` and
    `box_choices_list_machines_with_executor_age_and_missing_tags`, added to `CASES`;
  - `crates/htui-store/src/pg/write.rs`: the `PgStore` `WriteStore` impl (`impl` at `:3117`);
  - `crates/htui-store/src/worker.rs`: `WorkerStore::box_target` for `PgStore` (`:123`) and `Writer` (`:804`);
  - `crates/htui-store/src/writer.rs`: the `Writer` `WriteStore` impl (`:401`);
  - `crates/htui-store/.sqlx/*` (regenerated);
  - `crates/htui-store/tests/it/migrations.rs`: the pins above and `migration_0046_lets_each_box_hold_one_local_target`;
  - `crates/htui-store/tests/it/connect.rs`: the pins above;
  - `crates/htui-store/tests/it/pg_conformance.rs`: `EXPECTED_CASES` 397, plus its tally comment and message;
  - `crates/htui-core/tests/it/mem_store.rs`: the second `CASES.len()` pin, 395 → 397 (`:65`), and its tally message
    (fact-check: `demo_store_loads_the_fixture` fails at 397 otherwise);
  - `crates/htui-store/tests/it/pg_criteria.rs`: `box_target_and_box_choices_see_another_machine` (with `second_box`);
  - `crates/htui-agent/src/conformance.rs`: `UsageSpy` delegates both (`impl` at `:795`);
  - `crates/htui-agent/tests/it/recorder.rs`: `SpyStore`, both arms (`impl` at `:484`, as its `boxes` at `:553`).
- **Add**: P1, P2, P3, P4.
- **Tests first**:
  - `migration_0046_lets_each_box_hold_one_local_target`, over a v45 schema with the seeded row:
    - a `local` row bound to a machine inserts;
    - a second one for the same box is `23505` on `uq_target_local_box`;
    - a second unbound `local` row is `23505`;
    - a bound `local` row with a locator is `23514` on `chk_target_local_shape`;
    - `run.target_source = 'picked'` inserts, and `'bogus'` is `23514`.
  - The conformance case `box_target_binds_one_local_target_per_machine`:
    - this box's row is created once and the same id comes back on a second ask;
    - it is `kind = local`, `box_id = this box`, `name = hostname`;
    - a child container (`attach_child_box`) is refused with the P2 sentence, and an unknown box is `NotFound`;
    - `edit_target`, `retire_target` and `delete_target` refuse it;
  - The name-collision suffix (a docker target already named like the hostname gives `<hostname> (<8 hex>)`) is
    **not** in the conformance case (fact-check: a case's store has only this box as a machine); it is pinned by
    `pg_criteria::box_target_and_box_choices_see_another_machine` and the Memory unit test, over a second machine.
  - The conformance case `box_choices_list_machines_with_executor_age_and_missing_tags`:
    - the container is left out, and the executor is `tui` by default;
    - `missing` follows a `required_tags` edit and an `edit_box` declared tag;
    - `at >= last_seen_at`;
    - an unknown item is `NotFound`.
  - `pg_criteria::box_target_and_box_choices_see_another_machine`: a second registered box gets its own row, and is
    listed with its executor after `edit_box`; with a docker target already named like its hostname, its row is
    `<hostname> (<8 hex>)`.
  - A Memory unit test of the same, over `demo_with_foreign_and_second_box`: another user's box is `NotFound`, and
    the name-collision suffix as in `pg_criteria`.
- **Check**:
  - `cargo test -p htui-core --all-features --lib -- model::target model::box_ store::mem`;
  - `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or
    test(/^migrations::/) or test(/^connect::/) or test(/^pg_criteria::/) or test(/^cache::/))'`;
  - `cargo test -p htui-agent --all-features --lib conformance` and
    `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'`;
  - clippy (`--all-features --all-targets`, and featureless) and rustfmt on `htui-core`, `htui-store`, `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T2 — A local target on another box is runnable; `StartRun` takes a box (foundation)

- **Files**:
  - `crates/htui-core/src/model/target.rs`:
    - `run_start_refusal`, `driver_of`, `TargetRefusal::{UnknownExecutor, NoCheckout}` and the `BoundElsewhere`
      sentence (P5);
    - tests `run_start_refusal_follows_its_order` (`:902`), `refusal_sentences_are_pinned` (`:1056`) and
      `driver_of_names_here_only_for_work_elsewhere` (`:1131`);
  - `crates/htui-core/src/model/overlap.rs`: `missing_tags_in` (P5), beside `missing_tags_failure` (`:201`), with its
    round-trip test;
  - `crates/htui-core/src/model/mod.rs`: export `missing_tags_in`;
  - `crates/htui-orch/src/command.rs`:
    - `Command::StartRun.on` and its doc;
    - the `TargetRefused` test at `:2311` stays;
  - `crates/htui-orch/src/engine.rs`:
    - the `dispatch` arm (`:1363`) and `start_run` (`:1581`);
    - `enqueue_on`, `enqueue_with`, the no-checkout check (P7) and the three refusal helpers (P8);
    - 57 `StartRun {` sites, of which 56 are test literals;
    - new tests beside `:20599`;
  - `crates/htui-orch/src/conformance.rs`: 19 literals, `on: None`. No `CASES` entry is added, so the 288 pin stays;
  - `crates/htui-orch/tests/it/gix_isolator.rs` (2), `landing.rs` (2), `run_branch.rs` (1): literals;
  - `crates/htui-worker/src/runtime.rs`:
    - the `run_request` destructure (`:2960`) passes `on`;
    - `start_run` (`:3038`) calls `enqueue_on` and hands back a run queued elsewhere (P9);
    - the test literal at `:6905`;
    - a new test;
  - `crates/htui-worker/src/views.rs`: the test literal at `:1412`. `name()`'s `StartRun { .. }` (`:77`) is unchanged;
  - `crates/htui-worker/tests/it/auto_queue.rs`: the literal at `:605`;
  - `crates/htui/src/run_worker.rs`: literals at `:895`, `:905`, `:3183`;
  - `crates/htui/src/testkit.rs`: the literal at `:1003`;
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`: `R`'s literal (`:988`) and the test `shift_r_starts_a_run`
    (`:4517`), both `on: None`;
  - `crates/htui/tests/it/chat.rs` (1), `runs_pg.rs` (3), `worker_crash_pg.rs` (1), `worker_pg.rs` (1): literals.
- **Construction sites** (owned here): 101 `StartRun {` matches in 16 files.
  - Less the declaration (`command.rs:60`), the 3 rest patterns (`runtime.rs:1242`, `:2994`; `views.rs:77`), and the
    2 full destructures (`engine.rs:1363`, `runtime.rs:2960`).
  - That leaves 95 literals to gain `on: None`, by file: orch `engine.rs` 56, `conformance.rs` 19,
    `gix_isolator.rs` 2, `landing.rs` 2, `run_branch.rs` 1; worker `runtime.rs` 1, `views.rs` 1, `auto_queue.rs` 1;
    htui `run_worker.rs` 3, `testkit.rs` 1, `runs.rs` 2, `chat.rs` 1, `runs_pg.rs` 3, `worker_crash_pg.rs` 1,
    `worker_pg.rs` 1.
  - No `htui-mcp` or `htui-core` site exists. `Command` is not `Serialize`.
- **Add**: P5, P6, P7, P8, P9.
- **Tests first**:
  - `target` unit tests:
    - a `local` target bound to another machine is `None` (runnable);
    - with `executor = "container"` in that box's settings, it is `UnknownExecutor`;
    - `driver_of` is `None` for a `local` target bound elsewhere and still `Some(here)` for docker on a child;
    - the new and changed sentences are pinned verbatim.
  - `overlap::missing_tags_in_reads_back_missing_tags_failure`:
    - it reads back `EngineError::MissingTags`'s `item … : missing tags: a, b`;
    - it answers `None` for other sentences and for a non-tag token.
  - `engine` tests, over a Memory store with a second machine `SECOND`:
    - `enqueue_on_another_box_queues_the_run_for_it`: `target_box_id = SECOND`, `executing_box_id = None`,
      `target_source = Picked`, and `claim_run` by this box is `NotClaimable`, by `SECOND` `Admitted`;
    - `a_cascaded_local_target_on_another_box_queues_for_it`: a project level names `box_target(SECOND)`;
      `TargetSource::Project`;
    - `start_run_on_another_box_answers_queued_and_claims_nothing`: dispatch `StartRun { on: Some(SECOND) }`;
    - `a_repo_with_no_checkout_on_the_box_is_refused` (cascade: blocked and noted; the run is not written);
    - `a_picked_refusal_writes_nothing`: no checkout, missing tags on `SECOND` and an unknown executor; each leaves
      the item `open` with no note;
    - `an_unknown_executor_on_the_box_is_refused`.
  - `runtime` test `a_start_run_on_another_box_only_queues_it`, mirroring `on_a_worker_box_start_run_only_queues`:
    the TUI answers `Started { Queued }`, takes no lease, and its claim scan never claims it.
- **Check**:
  - `cargo test -p htui-core --all-features --lib -- model::target model::overlap`;
  - `cargo test -p htui-orch --all-features --lib engine::`;
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or
    test(/^gix_isolator::/) or test(/^landing::/) or test(/^run_branch::/) or test(/^target_/))'`;
  - `cargo test -p htui-worker --all-features --lib runtime::`;
  - `cargo nextest run -p htui-worker --all-features -E 'binary(it) and (test(/^auto_queue::/) or
    test(/^target_/))'`;
  - `cargo check -p htui --all-features --tests`;
  - `cargo test -p htui --all-features --lib -- run_worker:: ui::tabs::backlog::detail::runs`;
  - clippy (both forms) and rustfmt on `htui-core`, `htui-orch`, `htui-worker`, `htui`;
  - `bash scripts/gate.sh --only doc`.

### T3 — Remote runs end to end, and in auto mode

- **Files**:
  - `crates/htui/tests/it/worker_pg.rs`: `a_run_sent_to_another_box_is_walked_there_by_its_worker`;
  - `crates/htui-worker/tests/it/auto_queue.rs`: the D3 cases;
  - `crates/htui/src/queue_overview.rs`: one test (fixture pattern of `twelve_states`, `:400`);
  - `docs/htui-worker.md`:
    - `:85-88`, "No remote targeting until MOD-43", is replaced by what M1 does: `O` and a cascaded `local` target
      on another box, the refusals, and that liveness comes in M3;
    - the `R` row of the table at `:136`;
    - `:171`'s "(MOD-43)" points at M3.
- **Add**: P10, P13 (overlay).
- **Tests first**:
  - `worker_pg::a_run_sent_to_another_box_is_walked_there_by_its_worker` (the PRD's first success metric):
    - B is `another_box` (`:816`), with its executor set to `worker`, an enabled `agent_box` row for the scripted
      agent, and a `repo_box_path` for each repo in scope;
    - the TUI on A sends `StartRun { on: Some(B) }` and gets `Started { Queued }`, and the run row reads
      `target_box_id = B`, `executing_box_id = NULL`, `target_source = picked`;
    - `worker::run` is spawned over B's own `PgStore` client with `Role::Worker` (as `spawn_worker_with`, `:439`, does
      over the stack's store), and the run reaches `done` with `executing_box_id = B`;
    - A's TUI runtime never holds its lease.
  - `auto_queue` (Memory, `Harness::over` (`:472`) over a store with a second machine, B):
    - `an_entry_cascaded_to_another_box_is_admitted_here_and_queued_for_it`: the run carries the batch, the target box
      is B, and A's claim scan leaves it `queued`;
    - `a_run_queued_for_another_box_holds_no_slot_here`: with a limit of 1, the next sweep still admits a local entry;
    - `a_batch_stays_open_while_its_run_on_another_box_is_live`: it closes `drained` after B's run ends. B's claim and
      finish go through `WorkerStore::claim_run` / `finish_run` directly, standing in for B's executor.
  - `queue_overview::an_entry_queued_for_another_box_names_it`: `queued for SECOND`.
- **Check**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^worker_pg::/)'`;
  - `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^auto_queue::/)'`;
  - `cargo test -p htui --all-features --lib queue_overview::`;
  - clippy (both forms) and rustfmt on `htui` and `htui-worker`.

### T4 — The "run on…" key, the box picker and the missing-tags offer

- **Files**:
  - `crates/htui/src/keys/catalogue.rs`:
    - the `Act` variant (after `RunsCollect`, `:712`) and its row after `start_run` (`:2158`);
    - the test `ALL` list, appended after `:3166`, with `position` 258;
    - `CATALOGUE.len()` 259 (`:3474`) and its tally comment;
  - `crates/htui/src/keys/views.rs`:
    - `RUNS_BROWSE` gains the act after `RunsStartRun` (`:1071`);
    - `RUNS_PICK`, added to the every-stack list (`:1643`);
    - assertions `resolve(RUNS_BROWSE, "O")` and `resolve(RUNS_PICK, "y"/"j"/"esc")` beside `:2044`;
    - the view-led stack count `assert_eq!(views.len(), 107)` (`:2482`) becomes 108, with its tally comment;
  - `crates/htui/src/keys/stack.rs`: the declared list (append after the last entry) and its test (`:523`):
    `DECLARED.len()` 114 → 115 (`:508`) and a `DECLARED[114]` assertion for the new phrase;
  - `crates/htui/src/store_worker.rs`: `StoreRequest::RunOnChoices`, its `name()` (`"run_on_choices"`) and the
    `try_serve` routing; `StoreReply::RunOnChoices`;
  - `crates/htui/src/box_settings.rs`: serves `RunOnChoices` beside `Boxes`. `"run_on_choices"` does **not** join
    `box_settings::REQUEST_NAMES` (Settings › Boxes would claim its failures);
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`:
    - `Mode::RunOn(RunOnStage)` and the `offer` field;
    - `action` (the act, with `on_key`'s list at `:2209-2212`), `on_reply` (`RunOnChoices`, and `Failed` for
      `start_run`/`unblock`/`run_on_choices`, `:2374`), `on_orch` (`Unblocked` → `StartRun`). A `Failed` for
      `run_on_choices` (offline, or any store error) ends `RunOnStage::Loading`: the sentence goes to the status line
      and the pane returns to browsing (fact-check: otherwise the picker is stuck in `Loading`); `Esc` also leaves
      `Loading`;
    - `stack`, `modal_key`, `question`/render, `hint_spec` and `footer()`: each exhaustive `match &self.mode` gains
      the arm;
    - `target_line` (P13);
  - `crates/htui/src/ui/tabs/backlog/detail/runs/run_on.rs` (new): P11's stage, rows, `seen_ago`, render;
  - `crates/htui/src/ui/tabs/backlog/detail/snapshots/` (new snapshots);
  - `docs/htui-keys.md`: `[backlog.runs]` gains `start_run_on = ["O"]       # run on box` after `start_run`, byte for
    byte as `--print-keys` prints it. `keys/print.rs:64-80` pads each section's names to its longest, so
    `start_run_on` (12) widens the name column by one and every one of the section's 22 existing lines (`:286-307`)
    re-pads too;
  - `crates/htui/tests/it/backlog_keys.rs`: the `Runs:` line (`:113`);
  - `README.md`: the Runs key table (`:333`) gains an `O` row.
- **Exhaustive matches the new mode reaches** (owned here): `action`'s mode guard, `modal_key`, `stack`, `question`,
  `hint_spec` and `footer()` in `runs.rs`. `Mode` is private to `runs.rs`.
- **Add**: P11, P12, P13 (`target_line`).
- **Tests first** (runs tests through the `allowed_emit`/`assert_refused` helpers and the `verdicts` fixture):
  - `o_shift_opens_the_picker_and_y_starts_on_the_chosen_box`: sends `RunOnChoices`, then on its reply and `j`, `y`,
    exactly `StartRun { on: Some(SECOND), .. }`;
  - `the_picker_names_executor_age_and_missing_tags` (insta `the_run_on_picker`);
  - `a_box_missing_tags_or_with_an_unknown_executor_is_not_chosen` (status-line sentence, nothing sent);
  - `o_on_an_item_that_cannot_start_shows_the_r_verdict`;
  - `a_missing_tags_refusal_offers_the_boxes_that_have_them` (insta `the_run_on_offer`); `y` sends `Unblock`, and the
    `Unblocked` reply sends `StartRun { on }`;
  - `an_offer_with_no_fitting_box_says_so`;
  - `the_picker_is_unreachable_offline` (`box_settings`);
  - `a_failed_choices_read_leaves_the_picker`: a `Failed { request: "run_on_choices" }` while `Loading` returns to
    browsing with the sentence on the status line; `Esc` while `Loading` does too;
  - `seen_ago_rounds_down_to_its_unit`;
  - `a_picked_run_reads_picked_for_this_run` (insta beside `the_list_names_a_child_box_target`);
  - `a_rebound_run_on_key_is_the_one_used`;
  - the catalogue tests (`every_act_is_listed_and_has_a_row`, `every_act_has_exactly_one_row`), `keys_file`
    `reference_page`, `backlog_keys`, `no_hardcoded_keys`.
- **Check**:
  - `cargo test -p htui --all-features --lib -- keys:: ui::tabs::backlog::detail::runs store_worker:: box_settings::`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^keys_file::/) or test(/^backlog_keys::/) or
    test(/^backlog_runs::/) or test(/^box_settings::/) or test(/^no_hardcoded_keys::/))'`;
  - a full `cargo insta test -p htui --all-features`, then
    `cargo insta pending-snapshots --manifest-path crates/htui/Cargo.toml`. That run decides the snapshot set
    (memory note: grepping `.snap` undercounts); accept only the moves the Risks row names;
  - clippy (both forms) and rustfmt on `htui`.

### T5 — HANDOFF notes (orchestrator, at close-out)

Append to the open entries, per `workflow-docs.md`. MOD-43 stays open, since M2 and M3 follow.

- **MOD-43**: `**M1 landed (<hashes>)**`: migration `0047_box_local_target` (a `local` target per box, `picked`
  source), `O` run-on picker, store `CASES` 397, key catalogue 259.
- **New item (open question 1)**: register a worker-only box's checkouts without a TUI on it.
- **MOD-44**: auto mode's tag pre-filter still reads this box (open question 2), and now also matters for a cascaded
  `local` target on another box.
- **MOD-123 / MOD-116**: a box's `local` target exists only after its first pick (open question 5). A target chooser
  could offer every machine box through `box_target`.

## Lane

T1 → T2 (serial; T2 builds on T1's `box_target` and `Picked`), then T3 and T4. These two touch disjoint files and
may run in parallel; the default is serial (T3 → T4) on `hr/MOD-43`.

- **Verifiers:**
  - T1 (`foundation`), attack:
    - a second `local` row for one box;
    - a `box_target` that renames or re-creates;
    - `box_choices` that lists a container or ages on the local clock;
    - a migration pin left at 45;
    - a store answering differently from the other.
  - T2 (`foundation`), attack:
    - a remote run that this box claims, or a remote run with `executing_box_id` set at enqueue;
    - a picked refusal that blocks the item;
    - a missed `StartRun` literal (the compile is the proof);
    - a docker/ssh target bound elsewhere that is no longer `BoundElsewhere`.
- T3 and T4 go to the gate and the reviewer.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A new migration moves count pins | Certain | T1 lists them (`migrations.rs` ×7 sites, `connect.rs` ×3); no table, so `TABLES`, `MIRRORED_TABLES` and `it__connection__confirm` stay |
| A missed `StartRun` literal | Certain | T2 owns all 95 by file; `cargo check` of every crate's tests (`--all-features --tests`) catches the rest |
| `uq_target_one_local` dropped while code assumes one `local` row | Low | No store query reads `local` by kind (no `'local'` literal in `htui-store/src`); Memory keeps the built-in row outside its `targets` map (`State::target_row`), and box rows go into the map |
| A remote run that waits forever (no executor on B) | Medium | M3's *queued, no worker*; the picker shows last-seen age and executor before the choice |
| The box's hostname as a target name collides | Low | P2's suffix rule, pinned by the conformance case |
| Auto mode floods B's queue | Low | Admissions per sweep stay capped by this box's free slots (P10); B claims by its own slots in `queued_at` order |
| Snapshot moves | Certain | Known: `docs/htui-keys.md` and the `backlog_keys` string (T4). New: the T4 snapshots. Should stay: `it__backlog__detail_runs`, the `runs_*` and `target_picker_100` snapshots (no fixture has a box-bound `local` row or a `picked` run). The full `cargo insta test` decides |
| A headless box has no checkouts | High | The refusal at run start names the box and the repo (P7); open question 1 |
| Private rustdoc links only fail in the gate | Medium | T1/T2 checks run `gate.sh --only doc` |
| Code dead without `test-support` | Low | featureless clippy in every check |

## Validation

```bash
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-store --all-features
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-worker --all-features
cargo nextest run -p htui --all-features
cargo nextest run -p htui-agent --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh   # main thread, once for the lane
```

## Acceptance

- [ ] A `local` target bound to box B is runnable from this box; the run is `queued` with `target_box_id = B`,
      `executing_box_id = NULL`, and this box never claims it
- [ ] B's worker (Postgres, real loop) claims and walks it to `done` (T3)
- [ ] `O` (rebindable) opens a picker of machine boxes with executor, last-seen age (database clock) and missing
      tags; the choice starts this run on that box with `target_source = picked`; `R` keeps the cascade
- [ ] A `start_run` refused for missing tags offers the boxes that have them; choosing one unblocks and starts
- [ ] Refusals name the missing checkout, a tag or an unknown executor on B; a picked refusal writes nothing
- [ ] Auto mode admits a cascaded item here and queues it for B; it holds no slot here and keeps the batch open
- [ ] The Runs pane reads `runs on <box> · picked for this run`; the queue overlay reads `queued for <box>`
- [ ] T1–T4 committed, each with its check green; gate green on the lane; reviewer findings applied or deferred
- [ ] T5 notes written at close-out

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| A `local` target bound to another box exists today and is refused `BoundElsewhere` (PRD D1 premise) | FALSE → amended | `0040_execution_targets.sql:38-39` `chk_target_local_shape` keeps `box_id` NULL on `local`; `:41` `uq_target_one_local` allows one `local` row; `create_target` refuses the kind (`mem.rs:12268`, `pg/write.rs:4250`). `BoundElsewhere` is reachable only by a non-`local` kind, after `NotRunnable` (`target.rs:249-267`), so never in this build. M1 needs migration `0046` (P1) |
| `driver_of` returns `None` for `local` and `enrolled` | TRUE only today | `target.rs:287-290`: `kind != Enrolled && runs_on != here`; `local` answers `None` only because its `box_id` is always NULL. A bound `local` row would answer `Some(here)`, so P5 changes it |
| `RUNNABLE_KINDS = [Local]`; `run_start_refusal` order retired → not runnable → bound elsewhere → not ready | TRUE | `target.rs:50`, `:238-275` |
| `TargetRefusal` has no exhaustive match | TRUE | only constructions and `matches!(…, Retired { .. })` (`engine.rs:1771`) |
| `run.target_source` CHECK lists six values; `TargetSource` mirrors it in order | TRUE | `0040:64-65`; `target.rs:99-115`, test `:817-834` |
| Cache mirror has no CHECKs; `target` mirrored full-replace; only this box's `box` row mirrored | TRUE | `cache_migrations/0014_execution_targets.sql` header and body; `cache/refresh.rs:745` |
| Latest migration is `0045`; next is `0046`; latest cache migration `0014` | TRUE | `crates/htui-store/migrations/` listing; `HANDOFF.md:118` |
| Migration count pins at 45 | TRUE | `migrations.rs:152`, `:174`, `:4621-4622`, `:4722-4723`, `:4731-4732`, `:4754-4755`, `:4906-4907`; `connect.rs:140-141`, `:156-157`, `:241-243`; `migration_0040_…` runs to 40 only (`:9310`) |
| Store conformance pin `EXPECTED_CASES = 395`; `run_case<S: WriteStore>` | TRUE | `pg_conformance.rs:93`; `conformance.rs:617` |
| Orch conformance `CASES` 288 | TRUE | `htui-orch/src/conformance.rs:20781` |
| `WorkerStore` implementors: `MemStore`, `PgStore`, `Writer` | TRUE | `store/worker.rs:916`; `htui-store/src/worker.rs:123`, `:804` |
| `WriteStore` implementors: `MemStore`, `PgStore`, `Writer`, `UsageSpy`, `SpyStore` | TRUE | `mem.rs:12864`; `pg/write.rs:3117`; `writer.rs:401`; `htui-agent/src/conformance.rs:795`; `htui-agent/tests/it/recorder.rs:484` |
| This box can read B's checkouts | TRUE | `WorkerStore::repo_box_paths(repo)` answers every box's rows (`pg/read.rs:3640-3657`, `WHERE repo_id = $1`); `WorkerHost::repo_paths(box_id)` (`pg/read.rs:2731`) |
| On B a repo with no checkout fails isolation | TRUE | `runtime.rs:1025-1056` `repo_map` leaves it out; `isolate/real.rs:43` `no checkout for this repo on this box` |
| `queued_runs_on_box` and `claim_run` key on the driver; slots on `executing_box_id` | TRUE | `pg/read.rs:2984-3002` `COALESCE(executing_box_id, target_box_id)`; `mem.rs:7571` `claimed.driver() != box_id`, `:7618-7625` |
| `Run::driver()` exists | TRUE | `run.rs:345-351` |
| `start_run` = `enqueue` then `claim`; the claim on a non-driver is `NotClaimable` → `ClaimRefused` | TRUE | `engine.rs:1581-1590`, `:1611-1649`; `mem.rs:7571-7573` |
| The worker runtime's `start_run` re-queues a `ClaimRefused` for retry | TRUE | `runtime.rs:3102-3108` (`ctx.shared.queue`); so P9 hands back before the claim |
| `enqueue` callers keep their signature by adding `enqueue_on` | TRUE | callers: `start_run`, `runtime.rs:3059`, `fake.rs:3224`, `conformance.rs:465` `enqueue_fake`, engine tests |
| 101 `StartRun {` matches in 16 files: 95 literals, 2 full destructures, 3 rest patterns, 1 declaration | TRUE | script over `git ls-files '*.rs'`; destructures `engine.rs:1363`, `runtime.rs:2960`; rest `runtime.rs:1242`, `:2994`, `views.rs:77` |
| `Command` derives no `Serialize` | TRUE | `command.rs:56` `#[derive(Debug, Clone, PartialEq, Eq)]` |
| `ORCH_NAMES[0] = "start_run"`; the Runs pane routes `Failed` by request name | TRUE | `views.rs:38-51`; `runs.rs:2374` |
| `StoreReply::Failed { request, message }` | TRUE | `store_worker.rs:2444-2449` |
| `EngineError::MissingTags` reads `item {item}: missing tags: …` | TRUE | `command.rs:468`; `overlap.rs:201` |
| Unblock of a blocked item with no live run reopens it | TRUE | `command.rs:349-351` `UnblockCase::Reopen` |
| Admission counts this box's running and queued runs only; `admitted` caps every admission per sweep | TRUE | `runtime.rs:2494-2497` (`free_slots`), `:2627-2637` |
| A batch closes only when no run with its `batch_id` is live, on any box | TRUE | `pg/write.rs:15119-15125` |
| `ready_items` filters by this box's tags; an entry missing a tag waits unblocked | TRUE | `pg/read.rs` `ready_items` doc; `auto_queue.rs:883` |
| `EntryState::Elsewhere` names the driver's hostname: `queued for <host>` | TRUE | `htui-core/src/model/queue.rs:352-361`, `:620-629` |
| `RunSummary.box_hostname` is the target box's while nothing executes | TRUE | `run.rs:2020-2022` |
| `target_line` hides only the built-in local default; reads `runs on {name} · from {source}` | TRUE | `runs.rs:1595-1609` |
| `R` sends `StartRun` from `RunsTab::action` | TRUE | `runs.rs:986-993` |
| `O` is unbound in every catalogue row; `D` only in Skills › Templates | TRUE | the 258 `row(` calls parsed (`catalogue.rs`); `TemplatesDiffDefault` `"D"` |
| Catalogue: `RunsCollect` act `:712`, `start_run` row `:2158`, `ALL` ends `:3166`, `RunsCollect => 257` `:3430`, len 258 `:3474` | TRUE | `catalogue.rs` |
| `RUNS_BROWSE` view layer lists `RunsStartRun` after `RunsCollect`; every-stack list; `WORKSPACES_PICK` shape | TRUE | `keys/views.rs:1052-1084`, `:1643`, `:1348-1349`; `stack.rs:395` |
| Keys reference and help pins | TRUE | `docs/htui-keys.md:299`; `tests/it/backlog_keys.rs:113`; `README.md:333` |
| `Executor::of` fails closed to `Other` | TRUE | `box_.rs:228-235` |
| A writer-gated read answers `DATABASE_UNREACHABLE` offline | TRUE | `box_settings.rs:121-124` |
| The Workspaces target chooser lists every live target | TRUE | `workspace_setup.rs:664-700` |
| `worker::run` takes the store whose box it works for; `another_box` registers a second box | TRUE | `worker_pg.rs:439-456`, `:816-829` |
| `docs/htui-worker.md` MOD-43 text | TRUE | `:85-88` bullet, `:136` `R` row, `:171` |
| CONCEPTS invariants touched | TRUE (none moves) | `CONCEPTS.md:64-71` "Runs go where you say" and "Routing" still hold; the picker is a run-start choice, not a cascade level |

### Fact-check (2026-11-17, independent)

Each claim re-read against `HEAD` (`bbd73925`). The rows above were re-verified too; drifted line numbers in them
were corrected in place (`mem.rs:7571`, `runtime.rs:3102-3108`, `:2494-2497`, `:2627-2637`, `command.rs:56`,
`run.rs:2020-2022`, `box_settings.rs:121-124`).

| Claim | Verdict | Evidence |
|---|---|---|
| `0040`: `chk_target_local_shape` keeps `box_id` NULL on `local`; `uq_target_one_local` on `(kind)`; `chk_run_target_source` six values; nothing in `0041`-`0045` alters them | TRUE | `0040_execution_targets.sql:38-39`, `:41`, `:64-65`; only `0045`'s header and body read, no `target` DDL after `0040` |
| P1's DDL and P2's `ON CONFLICT (box_id) WHERE kind = 'local' DO NOTHING` work on PG 18; second unbound `local` is `23505` on `uq_target_local_box` | TRUE | probe on a scratch DB (`localhost:5439`, PG 18.7): index created, second bound insert `INSERT 0 0`, unbound duplicate `23505 … Key (box_id)=(null)` |
| P2 "two first asks race to one row" under `FOR SHARE` | TRUE (sequential race) | probe: a second txn's insert waits on the first's uncommitted row and answers `INSERT 0 0`. Only two inserts that both pass the arbiter pre-check before either writes can still hit `uq_target_name` (`23505`, non-arbiter index); `FOR UPDATE` on the box row would close that window |
| Latest migration `0045` → new `0046`; cache migration latest `0014`, no cache migration needed | TRUE | `git ls-files crates/htui-store/migrations`; `cache_migrations/0014_execution_targets.sql` (no CHECKs, `target` full replace); `PgStore::schema_version()` = max embedded (`pg/mod.rs:761-763`) |
| Migration pins: `migrations.rs` ×7, `connect.rs` ×3; none in other crates | TRUE | `migrations.rs:152`, `:174`, `:4621-4622`, `:4722-4723`, `:4731-4732`, `:4754-4755`, `:4906-4907`; `connect.rs:140-141`, `:155-157`, `:241-243`; no other `Pending(45)`/forty-five |
| `TABLES` (`migrations.rs:43`), `MIRRORED_TABLES` (`cache/mod.rs:59`, 25) and `it__connection__confirm` stay | TRUE | no new table; the snapshot names "25 mirrored tables" only |
| Store `CASES` 395 → 397: one pin (`pg_conformance.rs:93`) | FALSE → amended | `CASES` has 395 entries (`conformance.rs:163-600`), pinned twice: `pg_conformance.rs:93` **and** `htui-core/tests/it/mem_store.rs:65`; T1's file list gains the second |
| `run_case<S: WriteStore>`; conformance can only reach this box and its children | TRUE | `conformance.rs:617`; `WriteStore` has no box registration (`traits.rs` methods), the demo has one machine (`fixtures.rs:52`) |
| Orch `CASES` 288 stays | TRUE | `htui-orch/src/conformance.rs:20780-20782` |
| `WorkerStore` implementors: `MemStore`, `PgStore`, `Writer` only; `WriteStore` adds `UsageSpy`, `SpyStore` only | TRUE | `git grep 'WorkerStore for\|WriteStore for'`: `store/worker.rs:916`, `htui-store/src/worker.rs:123`, `:804`, `mem.rs:12864`, `pg/write.rs:3117`, `writer.rs:401`, `htui-agent/src/conformance.rs:795`, `recorder.rs:484`; `htui-worker` `Failing` is a `WorkerHost` |
| 101 `StartRun {` in 16 files: 95 literals, 2 full destructures, 3 rest patterns, 1 declaration; per-file counts and lines in T2 | TRUE | brace-matched scan of every site: patterns only at `engine.rs:1363`, `runtime.rs:2960` (full), `runtime.rs:1242`, `:2994`, `views.rs:77` (rest); all 56 engine literals sit inside `mod tests` (`:12519`); T2's per-file lines all match |
| `Command` exhaustive matches: only `engine.rs` dispatch and `runtime.rs` `run_request`; the rest use `{ .. }` | TRUE | scan over `crates/`; `htui-agent` `cli` and `htui-bench` match other `Command` enums |
| `TargetSource` exhaustive matches: `chosen_by` only (plus `str_enum!`'s own) | TRUE | `target.rs:122-131`; `TargetSource::ALL` read only in `target.rs` tests |
| `TargetRefusal` has no exhaustive match | TRUE | uses: `engine.rs:1771` `matches!`, tests with `{ .. }`/literals |
| `BoundElsewhere` sentence pinned only in `target.rs` | TRUE | `target.rs:217`, tests `:976-1008`, `:1085`; nothing else quotes "start the run there" |
| `run_start_refusal` order; `driver_of` = `kind != Enrolled && runs_on != here`; `status_with` answers `Ready` for any `local` | TRUE | `target.rs:239-275`, `:288-290`, `:384-386` |
| `driver_of_names_here_only_for_work_elsewhere` at `:1127` | FALSE → amended | `target.rs:1131` (attr `:1130`) |
| `missing` in `required_tags` order, "the same rule as `missing_tags`" | FALSE → amended | `missing_for` sorts by bytes and dedups (`mem.rs:7274-7287`); P4 now says so |
| `Executor::of` fails closed; `BoxRow.settings`; `BoxChoice` derives are satisfiable | TRUE | `box_.rs:229-239`, `:193` (`Executor: Debug, Clone, PartialEq, Eq`), `BoxRow` fields `:38-85` |
| `target_binding` fills `bound`/`host` for any kind with `box_id` | TRUE | `htui-store/src/worker.rs:585-600`; `Writer` delegates `:1266-1271` |
| `refuse_*` helpers and `enqueue_with` shape (P6-P8) | TRUE (one line drifted) | `engine.rs:1429-1578`; `refuse_rung_four` is `:1666`, not `:1665` (amended) |
| Hand-back branch `runtime.rs:3065-3074`; run row read before claim | TRUE (lines drifted) | `:3068-3078` (amended in P9 and Patterns); `queued_at` read `:3080-3084` |
| `walking_refusal` runs before enqueue in the TUI's `start_run` | NOTE | `runtime.rs:3050-3052`, `:1233-1236`: a TUI whose **own** executor is `Other` still refuses a run picked for B |
| Isolator reads `repo_box_path` of the executing box | TRUE | `runtime.rs:1025-1056` `repo_map(host, writer, box_id)`; `isolate/real.rs:43` |
| A run on B is not `is_driven` once B claims it | TRUE | `run.rs:359-364` (`executing_box_id == target_box_id` after B's claim) |
| Auto mode: admitted runs reach no claim queue here; B's slots on `executing_box_id`; batch close keys on `batch_id` | TRUE | `runtime.rs:2636-2644` (publish only), `mem.rs:7618-7628`, `pg/write.rs:15122-15125` |
| `RunsTab` exhaustive `match` on `Mode`: `stack`, `modal_key`, `footer`, `hint_spec`; `question`/`on_paste`/`on_reply` have catch-alls | TRUE | `runs.rs:834`, `:857`, `:2665`, `:2728`; `:2686` (`_ => return None`), `:2250`, `:2376` |
| `StoreRequest` exhaustive: `name()` and `try_serve`; `StoreReply` none | TRUE | `store_worker.rs:1603`, `:2899` (54 arms, box arm `:3042-3045`); testkit `serve_next` ends `(request, ..)` (`testkit.rs:646`) |
| `Act` exhaustive match: `catalogue.rs` `position` only | TRUE | `catalogue.rs:3172-3431`; other `Act` matches end in catch-alls |
| `O` unbound everywhere; `D` only `TemplatesDiffDefault` | TRUE | no `"O"` in `catalogue.rs`, no `Char('O')` in `htui/src`; `catalogue.rs:1931` |
| Catalogue lines `:712`, `:2158`, `:3166`, `:3430`, len 258 at `:3474` | TRUE | `catalogue.rs` |
| `views.rs` and `stack.rs` pins move only at the lines T4 named | FALSE → amended | also `views.rs:2482` `views.len() == 107` → 108 and `stack.rs:508` `DECLARED.len() == 114` → 115 |
| `docs/htui-keys.md` gains one line | FALSE → amended | `keys/print.rs:64-80` aligns per section: `start_run_on` (12 chars) re-pads all 22 lines of `[backlog.runs]` (`:286-307`); the new line is `start_run_on = ["O"]       # run on box` |
| No existing `.snap` names the Runs keys | TRUE | no `.snap` contains `start run`; pins are `backlog_keys.rs:113-116`, `backlog_keys/l_b.rs:424` (empty-runs row, unchanged) |
| `queue_overview.rs` `twelve_states` at `:411` | FALSE → amended | `:400` |
| `box_settings::serve` is the writer-gated pattern; `REQUEST_NAMES` pins four | TRUE | `box_settings.rs:121-124`, `:198`; `store_worker.rs:7372-7395` |
| A worker-only box has no headless way to register a checkout | TRUE | writers of `repo_box_path` in `src`: `hierarchy.rs`, `skills.rs`, `workspace_setup.rs` (TUI), `engine/target.rs:381` (collect home path), `runtime.rs` test |
| Lane: T3 ∩ T4 files = ∅; each task's checks run on code of earlier tasks only | TRUE | file lists compared; T3 needs T1 (`box_target`) and T2 (`on`), T4 needs T1 (`BoxChoices`) and T2 (`on`, `missing_tags_in`) |
