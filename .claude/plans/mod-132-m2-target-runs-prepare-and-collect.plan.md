# Plan: MOD-132 M2 — Target runs prepare and wait to be collected

**Source PRD**: `.claude/prds/mod-132-target-prepare-and-collect.prd.md`
**Selected Milestone**: 2 — Target runs prepare and wait to be collected
**Complexity**: Large
**Status**: complete (`828fbf88`..`5514e3d1`, 2026-11-17).
- The lane (T1–T6) is `828fbf88`..`23ce0e72`. It includes the T3 verifier's repair, `543504fa` and `fa5e30c2`:
  - a driven run's integration records count only its collect row's commits;
  - a collect that died before the run ended is finished on the next walk.
- The review fix round R1 (F1–F7) is `0806d63c`..`5514e3d1`.
- Deviations from this text:
  - all six `run_collect` methods are on `WorkerStore` too;
  - `run_collect.repo_id` is `DEFERRABLE INITIALLY DEFERRED`;
  - the `ChannelTargets` run root is a required argument;
  - a driven run lands only its collected tip, and its walk ensures no run branch on this box;
  - `pending_collects` also lists a parked run whose every repo is home;
  - an own clone refused `SeededOther` under `htui-runs/` is adopted at its marker's base.
**Routing**: PRD path (C2, C3 and C4 fired), ultracode for implement (C4, at least 3 criteria). The run is
`/handoff-run MOD-132` in the `hr/MOD-132` sandbox. It is one serial lane of six tasks through `scripts/task-lane.js`,
since every task after T1 builds on an earlier one and T3 to T5 all edit `engine.rs`. There is no `code-architect`:
the one new seam (`TargetOps`, P3) is a two-method trait shaped by M1's `seed` and `collect`.

## Maintainer decision (2026-11-16)

- **B — the target-side work is the test's.** A driven run's agent steps do not run inside the target's clone in M2.
  The isolator finds a checkout by repo id from this box's map, and most of its verbs see trees, not runs.
  - **Moved to MOD-44 and MOD-131:** making step worktrees in a clone, together with the channel-backed worktrees
    PRD D3 already gives them.
  - **What M2 ships:** the stage rows, the wait at collect, the store-backed collect verb with consent,
    integration from the collected branch, stop and resume, and the refusals.
  - **What the stand-in tests do:** commit into the clone themselves, as a transport's step would.
  - **The PRD sentence this amends:** "works in the stand-in's clone".

## Open questions

None for the maintainer. PRD OQ-2 and OQ-3 are settled here as P8 and P9.

## Summary

A **driven run** has a target that is not this box, so `executing_box_id` differs from `target_box_id` (P1).

1. **`prepare` stage row at -2.** Before its first node, a driven run writes it. The engine seeds a push-disabled
   clone of each repo in scope on the target through M1's `seed`, records each repo's seeded base in a new
   `run_collect` row, and registers the clone as the target box's checkout of the repo (D3).
2. **`collect` stage row at -1.** After its last node, the run parks there instead of ending `done`.
3. **The collect verb.** A person asks for the collect with `Command::Collect`. It is store-backed: the request is
   written to `run_collect`, and the driving box runs it, either at once or at its next command poll.
4. **Each repo collects through M1's `collect`.** Its outcome is written back to the row:
   - `collected` or `nothing`;
   - `needs_consent`, with the tip, the rewritten-from and the config paths;
   - `refused`, with the sentence.
5. **When every repo is home**, the collect row is `done`, the run unparks and ends `done`, and integration lands
   from the collected branch.
6. **Local runs are unchanged.**

## Shared decisions

Every brief carries this section.

### From the PRD and M1

| D | What M2 does with it |
|---|---|
| D1 | No kind becomes runnable: `RUNNABLE_KINDS` is unchanged. Tests widen `Engine.runnable` (P2). Production passes `targets: None`. |
| D2 | Prepare has no components step. |
| D3 | Prepare registers the clone as the target box's checkout (`upsert_repo_box_path`). Step worktrees stay MOD-44/131's (decision B). |
| D4 | The clone is seeded by M1's `seed`, from this box's checkout of `repo.default_branch`. |
| D5 | The run waits at `collect`. Only a successful collect lets it end `done`. A refusal leaves it waiting with the reason, and it can be retried. |
| M1 | `target::seed::seed`, `target::collect::{collect, Consent, CollectOutcome, CollectRefusal}`, `htui_agent::target_channel::{TargetChannel, StandInChannel}` are used as they are. A `Consent` that does not match the current outcome is ignored by `collect` itself. |

### Decisions this plan takes

- **P1 — driven.** `Run::is_driven(&self) -> bool` is `executing_box_id.is_some_and(|e| e != target_box_id) &&
  target_id.is_some()` (`htui-core` `model/run.rs`).
  - For a local run `executing_box_id == target_box_id` after its claim.
  - For a docker or ssh run, `driver_of` sets `executing_box_id` to this box while `target_box_id` is the target's
    box.
  - Only a driven run writes `prepare`, `collect` or `run_collect` rows.
- **P2 — runnable in tests.** `Engine.runnable` is read only at enqueue (`engine.rs:1504`) and is an `Engine` field
  that each `*_fake` helper sets afresh through `Engine::new`. So `with_runnable_kinds` becomes
  `#[cfg(any(test, feature = "test-support"))] pub`, and `FakeOrchestrator` gains two helpers (test-support):
  - `driven()` seeds a `docker` target bound to a child container box of the demo box (mirror `child_box_target`,
    `engine.rs:20292`, and `driven_child_box`, `store/conformance.rs:44433`, through `create_target` and
    `attach_child_box`), and makes `FakeTargets` (P3) answer.
  - `enqueue_driven(item) -> RunId` builds one engine with `with_runnable_kinds(TargetKind::ALL)` and enqueues the
    item on that target.

  Claiming, walking and collecting then go through the ordinary `*_fake` helpers; `runnable` plays no part after
  enqueue.
- **P3 — the seam: `TargetOps`** (`htui-orch/src/target/ops.rs`, `pub mod ops` in `target.rs`). It is dyn-compatible
  with boxed futures, as `IsolatorFuture` is.
  ```rust
  pub type OpsFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
  pub struct PrepareRepo { pub repo: RepoId, pub base_branch: String /* repo.default_branch */,
                           pub remote_url: Option<String>, pub target_dir: String, pub run_branch: String }
  pub struct CollectRepo { pub repo: RepoId, pub target_dir: String, pub run_branch: String, pub base: String,
                           pub local_branch: String, pub extra_confirm_paths: Vec<String>, pub consent: Option<Consent> }
  pub trait TargetOps: Send + Sync + fmt::Debug {
      /// Where `dir` (relative to the target's run root) is, as the target box's checkout path (D3).
      fn clone_path(&self, binding: &TargetBinding, dir: &str) -> PathBuf;
      fn prepare<'a>(&'a self, binding: &'a TargetBinding, req: &'a PrepareRepo) -> OpsFuture<'a, Result<Seeded, PrepareRefusal>>;
      fn collect<'a>(&'a self, binding: &'a TargetBinding, req: &'a CollectRepo) -> OpsFuture<'a, Result<CollectOutcome, CollectRefusal>>;
  }
  ```
  - **`ChannelTargets`** is the real implementation. It holds a channel factory
    (`Box<dyn Fn(&TargetBinding) -> Result<Arc<dyn TargetChannel>, ChannelError> + Send + Sync>`), a `Cli`, this box's
    checkout path per repo (`BTreeMap<RepoId, PathBuf>`), a scratch dir and a `cap`.
    - It maps a request to M1's `SeedRequest` or `CollectRequest`, with `base_ref = refs/heads/<base_branch>`.
    - A repo with no checkout here is refused with `IsolateError::Refused(no_checkout_here(repo))`.
    - `prepare` first clears an unfinished seed (P7).
  - **`FakeTargets`** is in `fake.rs`. It answers from a script per repo (`Seeded`, a refusal, or a queue of collect
    outcomes) and logs every call.
  - **`EngineParts`** gains `targets: Option<&'a dyn TargetOps>`. It is `None` in every production literal. A driven
    run with `None` is refused at prepare with `no_target_ops()`.
- **P4 — names on the target and here.** `target_dir = format!("htui-runs/{run}/{repo}")`, uuids, relative to the
  target's run root. The stand-in resolves it under its home, and MOD-44/131 under their own root.
  - **The clone's run branch** is `htui/run/<run uuid>`.
  - **The local branch** collect moves on this box is `run_branch_name(item_key)` (`htui/item/<key>`), falling back
    to `htui/run/<run uuid>` when the key is no branch name. That is what a `pull_request` landing pushes (P9).
- **P5 — `run_collect`**, a new table (`0043_run_collect.sql`, Postgres only; the cache mirror is M3's when Waiting
  reads it).
  - **Columns:**
    - key: `run_id` (FK `run` ON DELETE CASCADE) and `repo_id` (FK `repo`), `PRIMARY KEY (run_id, repo_id)`;
    - set at prepare: `target_dir`, `run_branch`, `base` (40 hex), `local_branch`;
    - `state` (CHECK in `prepared`, `waiting`, `requested`, `needs_consent`, `refused`, `collected`, `nothing`);
    - outcome facts: `tip`, `rewritten_from`, `config_paths text[] NOT NULL DEFAULT '{}'`, `refusal`;
    - the request: `consent jsonb` (a `CollectConsent`, or NULL), `requested_by` (FK user, NULL), `requested_at`;
    - `updated_at`.
  - **CHECKs:**
    - `refusal IS NOT NULL` exactly when `state = 'refused'`;
    - `tip IS NOT NULL` when `state IN ('needs_consent','collected')`.
  - **Model** (`htui-core/src/model/collect.rs`, re-exported from `model`): `RunCollect`, `CollectState` (str_enum),
    `CollectConsent { tip, from: Option<String>, force: bool, config_paths: Vec<String> }`, `NewRunCollect`, and
    `CollectSettle { Collected { tip }, Nothing, NeedsConsent { tip, rewritten_from, config_paths }, Refused { reason } }`.
  - `collect_confirm_paths(settings: &serde_json::Value) -> Result<Vec<String>, String>` reads
    `settings["collect_confirm_paths"]` on its own: absent or `null` is empty, and anything but an array of strings is
    `Err(sentence)`. It is not a `ProjectSettings` field, because one bad key would reset every key
    (`kind.rs:651-653`; MOD-133 read `integrate` the same way, `IntegrateMode::project_default`). There is no
    `SettingKey`: the person writes it as JSON, and M3 may add a writer.
  - **`WriteStore` methods.** They sit on `WriteStore` like `integrations(run)`, not on `ReadStore`, so the cache
    backend is untouched.
    - `record_prepared(fence, &NewRunCollect) -> bool` inserts `prepared`, `ON CONFLICT DO NOTHING`, and is false on
      conflict.
    - `run_collects(run) -> Vec<RunCollect>` is ordered by repo.
    - `await_collect(fence, run) -> usize` moves `prepared` to `waiting`.
    - `request_collect(run, consents: &[(RepoId, CollectConsent)], user, at) -> RequestCollect`:
      - a compare-and-set, unfenced;
      - only while the run is `awaiting_approval`;
      - every row in `waiting | needs_consent | refused` becomes `requested`, with its repo's consent or NULL.
      - It returns `RequestCollect { Requested(usize), RunNotWaiting, NothingToCollect }`.
    - `pending_collects(box_id) -> Vec<RunId>` lists runs with `executing_box_id = box_id`, status
      `awaiting_approval` and a `requested` row. It sits on `WorkerStore` beside `pending_resumes`; every other
      method is on `WriteStore`.
    - `settle_collect(fence, run, repo, &CollectSettle, at) -> bool` moves `requested` to the outcome state with its
      facts, and clears `consent`.
  - **No trait method has a default body, so every implementation gains them.**
    - `WriteStore` has five: MemStore (`mem.rs:12343`), PgStore (`pg/write.rs:2960`), Writer (`writer.rs:400`),
      UsageSpy (`htui-agent/src/conformance.rs:795`) and SpyStore (`htui-agent/tests/it/recorder.rs:484`).
    - `WorkerStore` has three: MemStore (`store/worker.rs:839`), PgStore (`htui-store/src/worker.rs:121`) and
      Writer (`htui-store/src/worker.rs:744`).
    - The `retry_landing` bodies are the template.
- **P6 — the prepare stage.** `Engine::prepare_stage(run) -> Result<Option<Rest>, EngineError>` in
  `engine/target.rs` (new). It is called at the top of `run_to_rest` for a driven run, and returns `Ok(None)` at once
  when the run is not driven or its prepare row is `done`.
  1. Find the `prepare` row (`role = Stage`, `node_key = PREPARE_KEY`). What happens depends on its state:
     - absent: create it at `PREPARE_POSITION` (-2), attempt 1;
     - `pending` or `stopped`: move it to `running`;
     - `running`: carry on;
     - `failed` or `cancelled`: return the run's rest.
  2. Read the binding: `target_binding(run.target_id)`. For each repo in `run.repo_scope` (repo rows from
     `store.repos(project)`) that has no `run_collect` row yet:
     - `targets.prepare(binding, PrepareRepo{..})`;
     - on success `record_prepared(..)`, then `upsert_repo_box_path(RepoBoxPath { repo, box: run.target_box_id,
       local_path: targets.clone_path(binding, dir) })`.
     - Repos are seeded one after another. Each seed is not raced against a stop: a graceful stop halts prepare
       after the current repo.
  3. **Every repo seeded:** `pass_step(fence, row, None, now)`, and the walk continues.
  4. **A refusal:** `interrupt_step(row, sentence)`, then `end_run(Failed, Some(prepare_failed(repo, sentence)))`.
     Nothing ran on the target yet, so the person starts the item again; the run's failure names the repo and the
     reason. This deviates from the PRD's failure-states line, which named collect's states.
  - **It is idempotent, and claim, resume and recovery all reach it.** It sits at the top of `run_to_rest`
    (`engine.rs:4784`):
    - claim reaches it directly;
    - `resume_stopped` reaches it directly;
    - recovery reaches it through `walk_resumed_from`;
    - a gate answer reaches it through `answer_guarded`.
  - **The walk never resumes a `stopped` stage row** (`walk::node_state` reads positions >= 0 only, `status.rs:454`),
    so `prepare_stage` moves its own row from `stopped` to `running` (`StepStatus::can_move_to` allows it).
  - **Constants** in `htui-core` `model/run.rs`: `PREPARE_KEY = "prepare"`, `PREPARE_POSITION = -2`,
    `COLLECT_KEY = "collect"`, `COLLECT_POSITION = -1`.
- **P7 — an unfinished seed.** A crash or kill mid-seed leaves a directory without `htui.seededBase`, which M1
  refuses as `Occupied`.
  - `seed::clear_unfinished(channel, dir)` (new, in `seed.rs`) removes it through the channel with
    `rm -rf -- <dir>`. It does so only when the dir has no `htui.seededBase` and lies under `htui-runs/`.
  - `ChannelTargets::prepare` calls it once on `Occupied`, then seeds again.
  - A second `Occupied` is the refusal.
- **P8 — the collect stage (PRD OQ-2).** In `run_to_rest`'s `Pass::Finished` arm, a driven run calls
  `Engine::arrive_at_collect(run)` instead of `end_run(Done)`.
  1. It finds the `collect` row, or creates it at `COLLECT_POSITION` (-1). What it does with a leftover row:
     - `pending` or `stopped`: move to `running`;
     - `running`: carry on;
     - `awaiting_approval`: rest.
  2. It calls `await_collect`.
  3. It parks the row with `park_step(fence, row)`. That moves the row and the run to `awaiting_approval`, and the
     walk ends at rest; the lease and the slot go as a gate's do.
  4. An item note: `waiting to collect <repos> from <target name>`.
  5. The walk's trees are not cleaned up until the run ends.
  - **`local`-mode repos:** collect moves `htui/item/<key>` on this box and nothing more. Merging it into the
    checkout's branch stays the person's step (ANA-34 Q9 narrows ANA-42 §7.5 to this mode). The item note on
    success says so: `collected <repo> onto htui/item/<key>; merge it when you are ready`.
- **P9 — collecting, and landing from the collected branch (PRD OQ-3).**
  `Engine::collect_run(run) -> Result<CollectReport, EngineError>` (`engine/target.rs`).
  1. Refuse with `EngineError::NotCollecting { run, why }` (new variant) unless the run is driven,
     `awaiting_approval`, and its `collect` row is `awaiting_approval`. The engine has no workspace-stop check;
     the worker refuses a stopped workspace before calling it (P10). `NotBlocked` is not reused, since it carries
     an item and an item state.
  2. `take_lease`, then do steps 3 to 6 inside `walk_leased`.
  3. For each `requested` row: `targets.collect(binding, CollectRepo{.., consent: row.consent.map(into M1 Consent)})`.
     - `extra_confirm_paths` is `collect_confirm_paths(&project.settings)` (P5). An unreadable value makes every
       requested row `refused` with its sentence, and nothing is collected.
     - `settle_collect` writes the outcome:
       - `Nothing` becomes `nothing`;
       - `Created` / `Moved` / `Forced` become `collected { tip }`;
       - `NeedsConsent` becomes `needs_consent`;
       - a refusal becomes `refused { sentence }`, the channel's sentence included, so an unreachable target is
         its own reason.
     - Each settle writes an item note naming the repo.
  4. **Not every row is `collected | nothing`:** the run stays parked; its lease is released by `walk_leased`. The
     report lists each repo's state.
  5. **Every row is home:**
     - `record_commits(fence, collect_row, [RunStepCommit { repo, before_hash: base, after_hash: Some(tip) }])`, one
       per `collected` repo;
     - `unpark(run)` (awaiting_approval to running);
     - `transition_step(row, AwaitingApproval, Done)`;
     - `end_run(Done)`, which runs capture, then `finish_run`, which writes the integration records;
     - `cleanup_walk`, then `land(Some(run))` (warn on error, as `run_to_rest` does).
  6. **Landing.** `land_reads` for a driven run:
     - `commits` = the collect row's `after_hash` for the repo (whatever `landed_commits` returns, joined with it);
     - `pull_request` keeps `run_branch = Some(htui/item/<key>)`, which is the local branch collect moved (P4);
     - `push` gets the new `LandRequest.source_branch = Some(local_branch)`. In `GixIsolator::landing_tip` it is
       the branch the tip is read from when `run_branch` is `None`, and the push still goes to
       `refs/heads/<target_branch>`, never forced;
     - local runs have `source_branch = None`, so their behaviour is unchanged.
  - **Stop and resume.** A `collect` row a stop or a crash left `running` or `stopped` is re-parked by
    `arrive_at_collect` on the next walk (step 1). `requested` rows survive and are collected at the next poll.
  - **Cancel.** `cancel_unsettled` cancels `prepare` and `collect` rows as it does `capture`. `run_collect` rows stay
    as they are, and so does the target's directory: removing it is MOD-44/131's, since a container is per run.
- **P10 — the verb.** `Command::Collect { run: RunId, consents: Vec<(RepoId, CollectConsent)> }` in `command.rs`.
  - The worker (`htui-worker` `runtime.rs` `run_request`) handles it as `unblock` handles `RetryLanding`:
    `request_collect(..)`, then `engine.collect_run(run)` right away when `executes_this_box`. Otherwise the answer
    is `CommandOutcome::CollectRequested { run }` and the driving box's poll collects.
  - `poll_once` gains a `pending_collects(box_id)` arm (executing role only), which calls `engine.collect_run` per
    run in a spawned task, as `pending_resumes` does.
  - `RunNotWaiting` and `NothingToCollect` answer `EngineError::NotCollecting { run, why }` with a sentence.
  - A stopped workspace is refused before anything is written, with `stopped_workspace_refusal`
    (`runtime.rs:3686`) as `unblock` does.
  - The verb's name is `collect`, **appended** to `ORCH_NAMES` (`views.rs:32`, becoming 12). `ORCH_NAMES[5]` is read by
    index in `htui` (`agent_worker.rs:2838`, `ui/tabs/chat/mod.rs:135`), so nothing may shift.
  - Pins move in `crates/htui/src/run_worker.rs`: `every_orch_request()` (:3180) and
    `orch_names_are_eleven_distinct_request_names`.
  - **Exhaustive matches the new variants reach:**
    - `Engine::dispatch` (`engine.rs:1344`);
    - `OrchRequest::name` (`views.rs:69-81`);
    - `run_request`'s inner match (`runtime.rs:2964-2977`);
    - `rest_of` over `CommandOutcome` (`runtime.rs:1932-1940`).
  - **No TUI key, no Waiting variant, no run-graph label:** those are M3's. Until M3, a parked `collect` row reads as
    a `gate` row in Waiting, and approving it is refused (`operator_row`). No production run is driven, so no
    person sees it.
- **P11 — sentences.** One named `pub fn … -> String` per new sentence (house style). Each names the repo, and the
  target by `target.name`.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Stage row | `crates/htui-orch/src/engine/capture.rs` `capture_row`, `interrupt_leftover`, `is_capture_row` | find by `node_key`, settle a leftover, create at the reserved position, attempt 1 |
| Park and answer | `engine.rs` `answer_guarded` (`take_lease`, `leased_window`, `unpark`, `walk_leased`) | a person's verb on a parked run |
| Store-backed verb | `retry_landing` (traits.rs:2331, mem.rs:9198, pg/write.rs:11296), `pending_resumes` (traits.rs:1832) + `poll_once` (`runtime.rs:3465`) | CAS writer + per-box poll arm |
| Worker command | `runtime.rs` `unblock` `RetryLanding` arm and `executes_this_box` | request, then act here or leave it to the driver |
| Engine seam | `EngineParts.tools: Option<Arc<dyn ToolHost>>`; `IsolatorFuture` | optional dyn part, boxed futures |
| Migration | `crates/htui-store/migrations/0042_mcp_server.sql`; `.sqlx` via `cargo sqlx prepare -- --all-targets --all-features` against a migrated scratch DB | |
| Store cases | `crates/htui-core/src/store/conformance.rs` `CASES` + `run_case_inline` arms; pins `mem_store.rs:64`, `pg_conformance.rs:86` (370) | |
| Orch cases | `crates/htui-orch/src/conformance.rs` `CASES` + group `*_case`; pins `conformance.rs:19184`, `tests/it/fake_conformance.rs:16` (265) | |

## Tasks

### T1 — `run_collect`: model, migration, both stores (foundation)

- **Files**:
  - `crates/htui-core/src/model/collect.rs` (new);
  - `crates/htui-core/src/model/mod.rs` (`mod collect; pub use`);
  - `crates/htui-core/src/model/run.rs`: `PREPARE_*`/`COLLECT_*` constants, `Run::is_driven`;
  - `crates/htui-core/src/store/traits.rs`;
  - `crates/htui-core/src/store/mem.rs`;
  - `crates/htui-core/src/store/worker.rs`;
  - `crates/htui-core/src/store/conformance.rs`;
  - `crates/htui-core/tests/it/mem_store.rs`;
  - `crates/htui-store/migrations/0043_run_collect.sql` (new);
  - `crates/htui-store/src/pg/write.rs`, `pg/read.rs`, `worker.rs`, `writer.rs`;
  - `crates/htui-store/.sqlx/*` (new entries);
  - `crates/htui-store/tests/it/pg_conformance.rs` (`EXPECTED_CASES`, :86);
  - the migration pins:
    - `crates/htui-store/tests/it/migrations.rs`: `TABLES` (:42-123, add `run_collect`), `applied` `1..=42` (:162-166),
      `TABLES.len(), 61` (:183), `Pending(42)` / `MigrationsPending(42)` (:4529, :4630, :4639, :4662) and the
      `_sqlx_migrations` count (:4814);
    - `crates/htui-store/tests/it/connect.rs:140, 241` (`Pending(42)`);
    - the "forty-two" message wording at those sites;
    - `run_collect` is neither mirrored nor in `DeleteReach`, so `MIRRORED_TABLES` and `pg_criteria.rs` `TABLES` stay;
  - `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs` (spy stores, delegating).
- **Add**: P5 exactly, plus the four constants and `Run::is_driven` (P1).
  - Unit tests: `is_driven` table, `CollectState` round trip, `collect_confirm_paths` (absent, `null`, a list, a
    number, a list holding a number).
- **Store cases** (new `CASES` entries, both stores):
  - `record_prepared` is once per (run, repo), and a second call is false;
  - `await_collect` moves only `prepared`;
  - `request_collect`:
    - refuses a run that is not `awaiting_approval`;
    - moves `waiting`, `needs_consent` and `refused` and nothing else;
    - attaches consent per repo;
    - `NothingToCollect` when no row moves;
  - `pending_collects` keys on `executing_box_id` and `requested`;
  - `settle_collect`:
    - each outcome writes its facts and clears consent;
    - only from `requested`;
    - fenced (`Fenced` for another owner);
  - the CHECKs refuse a `refused` row without a reason;
  - a stage row at -2 `prepare` and -1 `collect` is accepted by `create_step` (the gap the old case left);
  - rows go with the run (cascade).
- **Pins**: `CASES` +N in both pin sites with the tally message, plus the migration pins above. No snapshot should
  move, because the table is not mirrored.
- **`.sqlx`**: regenerate per README.md:752-758 against a migrated scratch database on the sandbox Postgres:
  `psql -h localhost -p 5439 -U postgres -c 'create database htui_sqlx'`, then
  `cargo sqlx migrate run --source crates/htui-store/migrations` with
  `DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx`, then in `crates/htui-store`
  `cargo sqlx prepare -- --all-targets --all-features` with the same URL.
- **Check**: `cargo nextest run -p htui-core --all-features` then
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^migrations::/))'`,
  then clippy (`--all-features --all-targets` and featureless) and rustfmt on `htui-core`, `htui-store`, `htui-agent`.

### T2 — `TargetOps`, `ChannelTargets`, `FakeTargets`, runnable in tests

- **Files**:
  - `crates/htui-orch/src/target/ops.rs` (new);
  - `crates/htui-orch/src/target.rs` (one `pub mod ops;`);
  - `crates/htui-orch/src/target/seed.rs` (`clear_unfinished`);
  - `crates/htui-orch/src/engine.rs`: only `EngineParts.targets`, its `Debug`, `with_runnable_kinds` cfg/pub, and
    `fake_parts_with`;
  - `crates/htui-orch/src/fake.rs`: `FakeTargets`, `FakeOrchestrator.targets`, `driven()`, `enqueue_driven()`;
  - every `EngineParts {` literal (`engine.rs` tests, `conformance.rs:20119`, `tests/it/gix_isolator.rs:102`,
    `tests/it/run_branch.rs:63`, `htui-worker/src/runtime.rs` `Kit::engine`): `targets: None`;
  - `crates/htui-orch/tests/it/target_ops.rs` (new);
  - `crates/htui-orch/tests/it/main.rs`.
- **Add**: P2, P3, P7.
  - `ChannelTargets::new(channels, cli, checkouts, scratch)` with `with_cap(u64)`.
  - `no_checkout_here(repo)` and `no_target_ops()` sentences.
- **Tests** (`target_ops::`, real git, `StandInChannel`):
  - `prepare` seeds `htui-runs/<run>/<repo>` under the stand-in home; `clone_path` is that absolute path;
  - a repo with no checkout here is refused;
  - an unfinished seed dir is cleared and seeded again once;
  - a dir with a different `seededBase` is not cleared (`SeededOther`);
  - `clear_unfinished` refuses a dir outside `htui-runs/`;
  - `collect` over a clone the test commits into: `Created`, then `Moved`;
  - consent passes through.
  - `FakeTargets` unit tests in `fake.rs`.
- **Check**: `cargo test -p htui-orch --all-features --test it target_` plus `cargo test -p htui-orch --all-features --lib fake`,
  `cargo check -p htui-worker --all-features --tests`, clippy and rustfmt on `htui-orch` (and `htui-worker`).

### T3 — Engine: prepare, park at collect, `collect_run` (foundation)

- **Files**:
  - `crates/htui-orch/src/engine/target.rs` (new: `prepare_stage`, `arrive_at_collect`, `collect_run`,
    `CollectReport`, sentences);
  - `crates/htui-orch/src/engine.rs`: the module line, the `run_to_rest` entry and `Pass::Finished` arm, and
    `cancel_unsettled`'s stage filter;
  - `crates/htui-orch/src/command.rs`: `EngineError::NotCollecting` and the refusal sentences only. `Command` and
    `CommandOutcome` are T5's, since their matches are exhaustive in `htui-worker`;
  - `crates/htui-orch/src/conformance.rs`: new cases, `CASES`, `case()` chain, count pin;
  - `crates/htui-orch/tests/it/fake_conformance.rs`: the pin.
- **Add**: P6, P8, P9 steps 1–5 (not the `land_reads` change). `collect_run` and a `pub request_collect(run,
  consents, user)` engine wrapper over the store verb are `pub`. Tests call them directly.
- **Orch cases** (MemStore, `FakeOrchestrator::driven()`):
  - Local run writes no `prepare`, `collect` or `run_collect` row (existing local cases unchanged).
  - Driven run:
    - `prepare` done at -2 before position 0's first step, one `run_collect` row per repo `prepared`, and the clone
      registered as the target box's checkout;
    - parks at `collect` (-1) with the run `awaiting_approval`, and is not `done`.
  - Collect outcomes:
    - Collect with every repo `Created` makes the run `done` with the collect row `done`, and integration records
      come from the collect row's commits (a `push` repo gets a `pending` record, a `local` repo none).
    - `NeedsConsent` leaves the run parked and the row `needs_consent` with the facts.
    - A second collect with consent makes the run `done`.
    - A refusal (`Channel(Unreachable)`) leaves the run parked and the row `refused` with the channel's sentence; a
      retry collects.
  - Two repos, one refused: the run stays parked, and the refusal names that repo.
  - Prepare refusal: the run is `failed`, the prepare row is `failed`, and the failure names the repo.
  - Stop and resume:
    - a stop during prepare (`stopped` row) resumes at prepare and seeds no repo twice;
    - a crash leftover `running` prepare row is rerun;
    - a stopped run with a `running` collect row re-parks on resume.
  - Cancel of a parked driven run cancels the `collect` row.
  - `collect_run` refusals: on a local run, and on a run not parked.
  - Gate approve of the `collect` row is refused (`RoleRow`).
  - Capture runs after collect, not at the park (a snapshot with `capture` writes its row only after collect).
- **Check**:
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and test(/^fake_conformance::/)'`;
  - `cargo test -p htui-orch --all-features --lib engine`;
  - clippy and rustfmt on `htui-orch`;
  - `cargo check -p htui-worker -p htui --all-features --tests`. An exhaustive match over `EngineError` there gets
    an arm; say so.

### T4 — Landing from the collected branch

- **Files**:
  - `crates/htui-orch/src/isolate.rs` (`LandRequest.source_branch`);
  - `crates/htui-orch/src/isolate/real.rs` (`landing_tip`, `land`);
  - `crates/htui-orch/src/fake.rs` (`FakeIsolator` records it);
  - `crates/htui-orch/src/engine.rs` (`land_reads`/`land_taken`: driven runs);
  - every `LandRequest {` literal (`source_branch: None`);
  - `crates/htui-orch/tests/it/landing.rs` (or a new `target_landing.rs` + `main.rs`).
- **Add**: P9 step 6.
- **Tests**:
  - Real git, `GixIsolator::land`: `source_branch` pushes its tip to `refs/heads/<target>` of a bare remote; a commit
    not an ancestor of it is refused; a non-fast-forward remote is refused, never forced.
  - The fake engine: a driven `push` run's `LandRequest` names the collected branch and the collect tip; a
    `pull_request` run's names `run_branch`; a local run's `source_branch` is `None`.
- **Check**: `cargo test -p htui-orch --all-features --test it landing` (and the new module), `cargo test -p htui-orch
  --all-features --lib engine::tests::land`, clippy and rustfmt on `htui-orch`.

### T5 — Worker: the verb and the poll

- **Files**:
  - `crates/htui-orch/src/command.rs` (`Command::Collect`, `CommandOutcome::CollectRequested`);
  - `crates/htui-orch/src/engine.rs` (`dispatch` arm only);
  - `crates/htui-worker/src/runtime.rs` (`run_request` arm, `collect` fn, `poll_once` arm, `rest_of` arm);
  - `crates/htui-worker/src/views.rs` (`ORCH_NAMES` appended, `OrchRequest::name`);
  - `crates/htui/src/run_worker.rs` (the two `ORCH_NAMES` pins);
  - `crates/htui-worker/tests/it/target_collect.rs` (new) + `tests/it/main.rs`.
- **Add**: P10's worker half.
- **Tests**: the new module copies `landing.rs`'s private `Harness` (`crates/htui-worker/tests/it/landing.rs:86-344`:
  MemStore plus `RunRuntime::with_parts`, requests through `serve_request`), adding a driven run and `FakeTargets`.
  If `with_parts` cannot take a `TargetOps`, extend it (a `with_targets` builder) and say so:
  - a `Collect` on the driving process collects at once and the run is `done`;
  - a `Collect` from a process that does not execute the box only writes `requested`, and the driving process's
    poll collects it;
  - a `Collect` on a run that is not parked answers the `NotCollecting` sentence;
  - the poll skips a stopped workspace.
- **Check**:
  - `cargo test -p htui-worker --all-features --test it target_collect::`;
  - `cargo test -p htui-worker --all-features --test it landing::`;
  - `cargo test -p htui --all-features --lib run_worker`;
  - `cargo test -p htui-orch --all-features --lib engine::tests::dispatch`;
  - clippy and rustfmt on `htui-worker`, `htui-orch` and `htui`.

### T6 — The stand-in end to end, and hostile clones

- **Files**: `crates/htui-orch/tests/it/target_run.rs` (new) and `tests/it/main.rs`.
- **Set-up**: real git and `ChannelTargets` over `StandInChannel`, the engine over `FakeOrchestrator::driven()`'s
  store with `targets: Some(&channel_targets)`, and `GixIsolator` for landing.
  - The graph's steps commit nothing.
  - The test commits into the clone where a transport's step would (decision B).
- **Tests**:
  - **The happy path.** A driven run on a `push` repo:
    - prepare seeds the clone: origin is the remote, a push from it fails, and the base is recorded;
    - the run parks at collect, the test commits in the clone, and `Command::Collect` runs;
    - `htui/item/<key>` is created on this box and the run is `done`;
    - the integration lands the tip on a bare remote's target branch.
  - **A `local` repo:** the branch comes home, no integration record is written, and the note says to merge.
  - **A config path:** a change under `.claude/` is `needs_consent`; collect with the listed consent completes it.
  - **A rewritten branch:** an existing local `htui/item/<key>` not an ancestor is `needs_consent` with
    `rewritten_from`; consent with `force` completes.
  - **A hostile clone** (M1's sentinel fixture: hooks, `core.fsmonitor`, `uploadpack.packObjectsHook`, an
    `[include]`): no sentinel on this box through prepare and collect.
  - **An unreachable stand-in at collect:** the row is `refused` with the channel's sentence; reachable again, the
    retry collects.
- **Check**: `cargo test -p htui-orch --all-features --test it target_run::`, clippy and rustfmt on `htui-orch`.

## Lane

One lane, serial, on `hr/MOD-132` in `/home/mluigi/projects/htui`: T1 → T2 → T3 → T4 → T5 → T6.

- **Verifiers:**
  - T1 (`foundation`), attack: a `request_collect` that moves a row of a run that is not parked, a `settle_collect`
    without the lease, a CHECK one store enforces and the other does not;
  - T3 (`foundation`), attack: a driven run ending `done` without every repo home, a local run writing a stage row,
    a resumed run seeding a repo twice, a cancel leaving a `collect` row `awaiting_approval`.
- T2, T4, T5 and T6 go to the gate and the reviewer.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-core/src/model/collect.rs` | CREATE | T1 |
| `crates/htui-core/src/model/mod.rs`, `model/run.rs` | UPDATE | T1 |
| `crates/htui-core/src/store/{traits,mem,worker,conformance}.rs` | UPDATE | T1 |
| `crates/htui-core/tests/it/mem_store.rs` | UPDATE | T1 |
| `crates/htui-store/migrations/0043_run_collect.sql` | CREATE | T1 |
| `crates/htui-store/src/{pg/write,pg/read,worker,writer}.rs`, `.sqlx/` | UPDATE | T1 |
| `crates/htui-store/tests/it/{pg_conformance,migrations,connect}.rs` | UPDATE | T1 |
| `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs` | UPDATE | T1 |
| `crates/htui-orch/src/target/ops.rs` | CREATE | T2 |
| `crates/htui-orch/src/target.rs`, `target/seed.rs` | UPDATE | T2 |
| `crates/htui-orch/src/engine.rs` | UPDATE | T2, T3, T4, T5 |
| `crates/htui-orch/src/fake.rs` | UPDATE | T2, T4 |
| `crates/htui-orch/src/engine/target.rs` | CREATE | T3 |
| `crates/htui-orch/src/command.rs` | UPDATE | T3, T5 |
| `crates/htui-orch/src/conformance.rs` | UPDATE | T2 (literal), T3 |
| `crates/htui-orch/tests/it/{fake_conformance,gix_isolator,run_branch,main}.rs` | UPDATE | T2, T3, T4, T6 |
| `crates/htui-orch/tests/it/target_ops.rs`, `target_run.rs` | CREATE | T2, T6 |
| `crates/htui-orch/src/isolate.rs`, `isolate/real.rs` | UPDATE | T4 |
| `crates/htui-orch/tests/it/landing.rs` | UPDATE | T4 |
| `crates/htui-worker/src/runtime.rs` | UPDATE | T2 (literal), T5 |
| `crates/htui-worker/src/views.rs` | UPDATE | T5 |
| `crates/htui/src/run_worker.rs` | UPDATE | T5 |
| `crates/htui-worker/tests/it/target_collect.rs`, `main.rs` | CREATE/UPDATE | T5 |

## Verified claims (step 3.5, 2026-11-16)

| Claim | Verdict | Evidence |
|---|---|---|
| Stage rows at -2 `prepare` and -1 `collect` pass the CHECK and `run_step_refusal` | true | `0033_memory_capture.sql:64-70`; `traits.rs:3436-3473` |
| `park_step` is role-agnostic and moves step and run `running -> awaiting_approval` | true | `mem.rs:8942-8969` |
| A parked step can go `awaiting_approval -> done`, not back to `running`; `stopped -> running` is allowed | true | `run.rs:203-230` |
| A run ends `done` only from `running` (so `unpark` precedes `end_run(Done)`) | true | `run.rs:85`; `traits.rs:3270` `legal_move` |
| `run_to_rest` is the entry for every walk | **partly**: recovery and `answer_guarded` reach it through `walk_resumed_from` / tails; P6 amended to name the paths | `engine.rs:4784`, `:5501`, `:1895` |
| `Pass::Finished` calls `end_run(Done)`, `cleanup_walk`, `land(Some(run))` | true | `engine.rs:4822-4835` |
| `stop_run` stops every `running` step, stage rows included | true | `mem.rs:7642`; `pg/write.rs:9334` |
| The walk resumes a `stopped` stage row | **false**: never seen by the walk; P6 and P8 re-arm their own rows | `walk.rs:99`, `status.rs:454`, conformance `stage_rows_are_ignored_by_the_walk` |
| `recover_run` skips stage rows; `adopt_runs` takes only `running` runs | true | `engine.rs:4113`; `mem.rs:7430`, `pg/write.rs:~8763` |
| `landed_commits` includes a stage row's commits | **false**: `merged_into_primary` is `Step` or `Integrate` only; P9 step 6 joins the collect row's `after_hash` explicitly | `land.rs:73` |
| `finish_run(Done)` counts any step's `after_hash`, stage included | true (both stores) | `mem.rs:9070-9080`; `pg/write.rs:2945` |
| `record_commits` is fenced only, no role or status rule | true | `mem.rs:8394`, `:8475`; `pg/write.rs:10253` |
| `unpark`, `take_lease`, `walk_leased`, `leased_window` exist as `answer_guarded` uses them | true | `engine.rs:11018`, `:3415`, `:3278`, `:3488` |
| The engine can refuse a stopped workspace | **false**: only the worker's `stopped_workspace_refusal`; moved to T5 | `runtime.rs:3686` |
| `Command` / `CommandOutcome` matches are exhaustive outside htui-orch | true: `views.rs:69-81`, `runtime.rs:2964-2977`, `runtime.rs:1932-1940`; `Command::Collect` moved to T5 | as cited |
| `EngineError::NotBlocked { why }` fits a run-level refusal | **false**: it carries `item` and `state`; new `NotCollecting { run, why }` | `command.rs:654` |
| `with_runnable_kinds` can widen engines in tests | **amended**: `#[cfg(test)] pub(crate)` on an `Engine` field set per `Engine::new`; P2's `enqueue_driven` | `engine.rs:1309` |
| The demo fixture has a target or child box | **false**: helpers `create_target`, `attach_child_box`, `child_box_target`, `driven_child_box` | `traits.rs:3084`, `:3125`; `engine.rs:20292`; `store/conformance.rs:44433` |
| `EngineParts {` literals | 11 | `conformance.rs:20119`; `engine.rs:12270, 12643, 12737, 15618, 15722, 19138, 21898`; `tests/it/gix_isolator.rs:102`, `run_branch.rs:63`; `htui-worker/src/runtime.rs:1274` |
| `LandRequest {` literals | 3 | `engine.rs:3948`; `tests/it/gix_isolator.rs:4597`, `:5058` |
| `upsert_repo_box_path` takes any existing box and any path; a target box's path never reaches this box's isolator | true | `mem.rs:3920-3952`; `pg/write.rs:5312`; `runtime.rs:1021` `repo_paths(box_id)` |
| 0043 is free; an unmirrored table needs no mirror pin | true; the migration pins are listed in T1 | `migrations.rs`, `connect.rs` |
| No `WriteStore` / `WorkerStore` method has a default body | true: 5 and 3 impls | `traits.rs:439`; `store/worker.rs:159` |
| `poll_once` guards `pending_resumes` by role | true | `runtime.rs:3549` |
| `ORCH_NAMES` is pinned and indexed | true: 11 entries, index 5 read in `htui`; P10 appends | `views.rs:32`; `run_worker.rs:3180` |
| `ProjectSettings` can gain a list field safely | **amended**: one bad key resets every key; P5 reads `collect_confirm_paths` on its own | `kind.rs:651-653`; `graph.rs:2020` |
| `app_user(id)` for `requested_by`; `str_enum!` | true | `0001_init.sql:31`; `model/mod.rs:25` |
| `run_step` cascades on run delete (precedent for `run_collect`) | true | `0001_init.sql:474`; `0039`:37 |
| Task independence | none claimed: one serial lane; T2–T5 share `engine.rs`, T3 and T5 share `command.rs` | Files table |

## Validation

```bash
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-store --all-features
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-worker --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh   # main thread, once for the lane
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A new migration moves count pins across crates | Certain | T1 lists them (fact-checked); the gate catches a straggler |
| `Command` or `CommandOutcome` matches are exhaustive in `htui-worker` | Certain | T5 owns the variants and every match (P10 lists them) |
| A crash mid-seed leaves a dir the next seed refuses | Medium | P7 clears an unfinished seed once, under `htui-runs/` only |
| Graceful stop waits for the current repo's seed (up to `TRANSFER_TIMEOUT`) | Low | Stated in P6; a forced stop is unchanged |
| A parked `collect` row reads as `gate` in Waiting until M3 | Low | No production run is driven; approval is refused by `operator_row` |
| `landed_commits` drops the collect row (a `Stage` row) | Medium | P9 step 6 joins the collect row's `after_hash` explicitly; T4 pins it |

## Acceptance

- [ ] T1–T6 committed, each with its check green
- [ ] Gate green on the lane
- [ ] Reviewer findings applied or deferred with the maintainer
- [ ] No TUI, Waiting-variant or snapshot change (M3's)
