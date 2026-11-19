# Plan: MOD-143 — Subgraph nodes: one graph runs several items

**Source PRD**: `.claude/prds/mod-143-subgraph-nodes.prd.md` (milestones 1-3, one serial lane)
**Design**: `docs/ANA-33.md` §6.9 (option B), §7.9
**Complexity**: Large
**Status**: draft (2026-11-18), fact-checked and amended (2026-11-18, "Verified claims")
**Branch**: `hr/MOD-143`. Lane: T1 → T2 → T3 → T4 → T5, serial, one branch. **T1 and T3 are
`verify: foundation`.**

## Summary

A `subgraph` node in a step graph runs one ordinary **child run** per open child item (the items
linked to the run's item by `parent`), through the normal claim. The parent run then **waits**:
it moves to the new run status `waiting`, which is live and shown on the top bar, but holds no slot
and no lease. The worker's command poll wakes a waiting run once all its children have finished,
with the same slot check `claim_run` applies. The node is `done` when every child is `done`. A child
that failed or was cancelled fails the node, which then follows its edges like any failed step.
Children are created idempotently: `UNIQUE (parent_step_id, item_id)`, and only the missing ones
are created on every entry. Depth is 1. The planner item source is stored and frozen, but resolve
refuses it until MOD-140.

## Shared decisions

Every task's brief carries this section.

### Fixed by the maintainer (PRD, 2026-11-18)

- **F1** A new run status `waiting` (`RunStatus::Waiting`).
- **F2** Item source `children` ships. `planner` is stored, and resolve refuses it as not yet
  runnable (MOD-140).
- **F3** Authoring is store-only (`replace_graph` and its validator). The editor shows the node
  read-only, and the node form is a follow-up MOD.
- **F4** Children are frozen from the parent (2026-11-18): the parent item kind's attachments, and
  the parent project's templates and default agent. A child in another project fails the run with
  a named reason (S8, S11).
- **F5** Children linked while the parent waits are picked up at the node's next entry, with no
  stored list (2026-11-18, S11).

### Settled by this plan

- **S1 `RunStatus::Waiting` (`"waiting"`).**
  - Declared after `Stopped` in `run.rs`'s `str_enum!`. `ALL`, `run_status_check` and every
    literal list keep the order queued, running, awaiting_approval, stopped, waiting, done, failed,
    cancelled.
  - `is_active` includes it. `on_top_bar` then counts it with no change of its own.
  - `can_move_to`:
    - `Running → Waiting`;
    - `Waiting → Running | Failed | Cancelled`;
    - nothing else into `Waiting`.
  - The run holds no slot: `claim_run`'s slot counts `running` only, unchanged. It still counts in
    the overlap predicate, since it keeps its trees.
  - The one exemption (S9): a candidate whose `parent_run_id` names the other run skips it.
- **S2 Item state.** An open item over a `waiting` latest run reads `ItemState::Running`. Its
  progress is the children's, and the item is neither parked for a person (`NeedsYou`) nor halted
  (`Stopped`).
  - The two SQL CASEs that derive the state differ in form. Each needs a `waiting` arm, because its
    `ELSE lr.status` would answer `waiting`, which no `ItemState` has:
    - `pg/read.rs:206-213` (`items`) is a searched CASE: add `WHEN lr.status = 'waiting' THEN
      'running'`;
    - `cache/read.rs` `state_case` (329-337) is a simple CASE: add `WHEN 'waiting' THEN 'running'`.
- **S3 Workspace stop.** A `waiting` run is treated as `awaiting_approval` is: a stop never moves
  it, since it has no session.
  - `wake_run` answers `Claim::WorkspaceStopped` while the workspace has a stop row, and writes
    nothing.
  - Children inherit the parent's `workspace_id`, so the stop stops them as ordinary runs.
  - `WorkspaceRunCounts` gains `waiting: u32`. `live()` adds it, and `held()` adds it while a stop
    row exists, beside `awaiting_approval`.
  - `stop_report.rs` reports a waiting run as waiting for its children.
- **S4 Run linkage** (migration 0052, T1):
  - `run.parent_run_id UUID NULL` and `run.parent_step_id UUID NULL`.
  - One composite FK `fk_run_parent_step (parent_run_id, parent_step_id) → run_step (run_id, id)
    ON DELETE SET NULL`, onto 0029's `uq_run_step_run_id`. It proves both that the step exists and
    that it belongs to that run. `run_step.run_id` already references `run`, so no separate FK on
    `parent_run_id` is needed.
  - `chk_run_parent_pair CHECK ((parent_run_id IS NULL) = (parent_step_id IS NULL))`.
  - `uq_run_parent_step_item UNIQUE (parent_step_id, item_id)`.
  - Two partial indexes: `idx_run_parent_run` and `idx_run_waiting_box` (`executing_box_id WHERE
    status = 'waiting'`).
  - `Run`, `RunSummary` and `NewRun` gain `parent_run_id: Option<RunId>` and
    `parent_step_id: Option<StepId>`, each `#[serde(default)]`.
  - Cache `0015_subgraph_runs.sql` mirrors both columns. The mirror has no CHECKs, so the status
    value needs no cache change. `step_graph` is not mirrored.
- **S5 `create_run` checks the linkage** (both stores, inside its transaction, after the `target`
  checks and before the batch check). Each refusal is a `Constraint`:
  - only one of the pair is set → `child_run_half_linked()`;
  - the parent run or step names no row → `references_no_row("run.parent_step_id", step, "run_step")`;
  - the step is not a step of `parent_run_id` → `child_run_step_elsewhere(step, run)`;
  - the step's role is not `subgraph` → `child_run_not_subgraph(step)`;
  - a run already exists for `(parent_step_id, item_id)` → `child_run_exists(step, item)`. On
    Postgres this is the `uq_run_parent_step_item` 23505 mapped to the same sentence.
  - The parent being live is **not** checked. A failed parent never creates children, and the
    engine's cascade (S12) owns the case.
- **S6 Stored node** (`step_graph_phase`, same migration 0052, written in T1; Rust in T2):
  - Columns: `subgraph_graph_id UUID NULL` with `fk_step_graph_phase_subgraph REFERENCES
    step_graph(id)` (NO ACTION, so a project delete that cascades both graphs passes), and
    `subgraph_source TEXT NULL`.
  - `ck_phase_subgraph_source IN ('children','planner')`.
  - `ck_phase_subgraph_pair`: both columns null or both set.
  - `ck_phase_subgraph_split`: graph null, or `split = 'none' AND NOT palette`. `fan_out` 1 follows
    from `ck_phase_split_fan_out`.
  - `ck_phase_subgraph_not_self`: `subgraph_graph_id IS DISTINCT FROM graph_id`.
  - Model: `str_enum! SubgraphSource { Children => "children", Planner => "planner" }` in
    `model/kind.rs`. `StepGraphPhase` gains `subgraph_graph_id: Option<StepGraphId>` and
    `subgraph_source: Option<SubgraphSource>`, both `#[serde(default)]`.
  - `phase_row_refusal` mirrors the CHECKs.
  - `replace_graph` (both stores) checks each referenced graph:
    - it exists → `references_no_row`;
    - it is not an override graph;
    - it is reachable from the parent graph's scope → `subgraph_graph_out_of_scope(node, graph)`:
      - a project graph reaches what `graph_usable_by(child.scope, p, workspaces_of(p))` allows;
      - a workspace graph reaches its own workspace's graphs and the library;
      - a library graph reaches the library.
  - `delete_workspace`'s held-graph refusal also counts subgraph references, in both stores.
    `workspace_graph_is_held(graph, holder, project)` (`traits.rs:4866`) names a project slug, but
    a subgraph holder may be a library or workspace graph. So a new sentence fn sits beside it:
    `workspace_graph_is_held_by_graph(graph: &str, holder: &str, owner: &str)`, where `owner` is
    `project <slug>`, `workspace <slug>` or `library`, the holder graph's own scope. Holder graphs
    owned by the workspace being deleted are excluded, since they are deleted with it.
- **S7 Snapshot.**
  - `NodeRole::Subgraph => "subgraph"`.
  - `SnapshotPhase.subgraph: Option<SnapshotSubgraph>`, declared right after `divide` with
    `#[serde(default, skip_serializing_if = "Option::is_none")]`.
  - `pub struct SnapshotSubgraph { pub graph: Box<GraphSnapshot>, pub source: SubgraphSource }`.
  - `GraphSnapshot::V` stays 2, and the bytes of every existing snapshot are unchanged.
  - **Digest:** `graph.rs::without_picks` maps a subgraph to a digest view.
    - `GraphSnapshot::digest_view()` keeps `v`, `topology`, `mode`, `phases` (picks stripped) and
      `edges`, and keeps `graph` with only its `id`, `name` and `is_override`.
    - It empties everything else: `graph.scope` and `graph.revision` (`None`), `source`, `scope`,
      `personas`, `memory`, `capture`, `integrate`, `toolbox`, and `settings`
      (`SnapshotSettings::digest_blank()`, a constant value with the code defaults).
    - Every envelope field of the child, as the `GraphSnapshot` doc counts them (`settings`
      included, e.g. `max_parallel_sessions` "never hashed"), therefore stays outside the parent's
      digest, as it is outside its own. This also keeps any `Value` it holds out of the digest
      (the `preserve_order` trap `topology` documents).
    - A test pins that a change to the child's `settings` or `graph.revision` does not move the
      parent's topology.
- **S8 Resolve.**
  - `snapshot_phase` builds a subgraph row (`row.phase.subgraph_graph_id.is_some()`) with
    `role: Subgraph`, no candidates, no judge, no template read (`SnapshotTemplate { name:
    template_name, version: 0 }`), and `subgraph: None`.
  - `resolve_with`'s resolved arm then runs `freeze_subgraphs` before the memory freeze. For each
    subgraph node, in position order:
    - source `Planner` → `NotYetRunnable { node, NotRunnable::SubgraphPlanner }`;
    - read the child with `GraphSource::resolve_graph_by_id`; `None` → `InvalidGraph` with
      `subgraph_graph_gone(node)`;
    - a child row with `subgraph_graph_id` → `NotYetRunnable { node, NotRunnable::NestedSubgraph }`
      (depth 1);
    - the child is frozen with `Box::pin(resolve_with(store, source, item, child, mode, app, None,
      box_id, workspace))` against the **parent's item**. A child refusal is raised as the
      parent's. Then `scope = None` and `integrate = {}`: the per-item parts are recomputed per
      child (S10).
  - The parent's `topology` is then recomputed (`topology_v2`), because the subgraph block is
    hashed.
  - `not_yet_runnable` also refuses a subgraph node whose split is not `None` or that is a palette
    node (`NotRunnable::SubgraphSplit`). This is a guard: the validator refuses both at save.
  - **Subgraph nodes are no sessions.**
    - `divide::planned_sessions` counts them 0, so `check_fan_out_caps` holds.
    - `divide::row_role(Subgraph) = StepRole::Subgraph`, and `divided_name` answers `&phase.name`.
    - `local_concurrent_refusal`, `overlap::resolve`'s per-phase isolation and
      `frozen_integrate`'s in-place check skip `role == Subgraph` phases.
  - **Children are frozen from the parent** (maintainer, 2026-11-18). A child freeze keeps
    `memory`, `capture`, `toolbox` and `personas` as resolved for the parent's item: the parent
    item kind's attachments, and the parent project's templates and default agent. A child in
    another project fails the run with a named reason (`SubgraphChildElsewhere`, S11).
- **S9 Overlap exemption.** In `claim_run` (both stores), the overlap comparison skips the run
  whose id equals the candidate's `parent_run_id`. A waiting parent never refuses its own child.
  Siblings, and every other run, still overlap.
- **S10 A child's `NewRun`.** Built by `graph::child_run(store, frozen: &GraphSnapshot, parent:
  &Run, step: &RunStep, child: &Item, now) -> Result<NewRun, ResolveError>`. `item_children` answers
  `ItemSummary`, so the engine first reads each `create` child's full `Item` (`store.item(id)`;
  `None` is `SubgraphChildRefused` with reason `the item is gone`). Both `child_run` and
  `overlap::resolve` take `&Item`.
  - `id: RunId::new()`.
  - The snapshot is a clone of `frozen`, with:
    - `(repo_scope, scope) = overlap::resolve(child, &store.repos(child.project_id), &phases, None)`;
    - `scope = Some(scope)`;
    - `integrate = frozen_integrate(store, child.project_id, &repo_scope, &child.key, &phases)`.
    - `topology` is unchanged (neither is hashed).
  - `project_id`, `item_id`: the child's.
  - `mode`, `workspace_id`, `started_by`: the parent's.
  - `target_box_id = parent.target_box_id`, and `executing_box_id =
    parent.executing_box_id.filter(|d| *d != parent.target_box_id)` (enqueue's shape: `None` = the
    target box drives).
  - `target = parent.target_id.zip(parent.target_source)` mapped to `ResolvedTarget`.
  - `batch_id: None`, `queued_at: now`, and the two parent fields.
- **S11 Eligibility.** Read by `item_children(parent.item)`. Per child, in order, first rule wins:
  - `Closed` → skip;
  - `state().is_finished()` → skip (done, landing or landing refused);
  - it already has a run under this step → existing;
  - another project → `elsewhere`;
  - `Blocked` → `blocked`;
  - `latest_run_status.is_some_and(is_active)` → `busy`;
  - otherwise → `create`.
  - Refusal order:
    - `SubgraphChildElsewhere`, then `SubgraphChildrenBlocked`, then `SubgraphChildrenBusy` (each
      lists every key);
    - `SubgraphNoChildren` when `existing + create == 0`;
    - `SubgraphOverCap` when `existing + create > settings.max_child_runs`;
    - `SubgraphChildRefused` for the first `create` whose `child_run` refuses.
  - Every `NewRun` is built before any is written, so a first entry is all-or-nothing.
  - Eligibility is re-derived on every entry, and no list is stored (maintainer, 2026-11-18). A
    child linked while the parent waits is picked up at the node's next entry, the drive after the
    wake. A failed child keeps its run under the step, so it is not re-created within
    the same attempt. A retry (a new attempt, a new step) re-runs exactly the children not finished.
- **S12 Engine.**
  - `Cursor::Children { step: StepId }` (new) is `walk::node_state`'s answer for a `role ==
    Subgraph` row at `pending | running | stopped`. A `done` row is `Done`, and `failed`,
    `cancelled` and `superseded` follow the generic rules.
  - `Engine::admit` routes `phase.role == Subgraph` to `create_subgraph_step` (one row:
    `agent_id: None`, `model: None`, `role: StepRole::Subgraph`). This covers both `Create` and
    `settle_failed`'s retry.
  - `drive_children(row, snapshot, phase, step)`:
    1. Move `pending | stopped → running`.
    2. Classify (S11).
    3. A refusal: `interrupt_step(step, sentence, now)`, then `block_and_fail` →
       `Rest { Failed }`.
    4. Create each missing child. A `child_run_exists` `Constraint` is a race and is skipped; any
       other `Constraint` from `create_run` is `SubgraphChildRefused`.
    5. Re-read the step's children. Any live → `Ok(Some(Rest { run: Waiting, position, failure:
       None }))`. All `done` → `transition_step(running → done)`, `Ok(None)`. Otherwise →
       `interrupt_step(step, SubgraphChildrenFailed sentence)`, `Ok(None)`, and the next pass's
       `Rest { Failed }` takes `settle_failed`'s generic path (a `fails` edge, else a retry, else
       `RetryBudgetSpent`).
  - **Waiting.** `run_to_rest` treats the `Waiting` rest as a park: it drains the futures in
    flight and admits nothing. Once `settle_walk` answers a `Waiting` rest, `wait_the_run(run,
    rest)` runs:
    - re-read the run;
    - if it is `running`: `close_finished_follow_ups(run, FOLLOW_UP_SESSION_ENDED)`, then the
      store's `wait_run(run, owner)`;
    - `true` answers the rest; `false` answers `resting(&row)`.
    - `release_after_walk` (`engine.rs:3615`) gets a `Waiting` arm that does nothing.
      `close_finished_follow_ups` already ran under the lease, before `wait_run`. `wait_run`
      released the lease in its own statement, so no release call is made and nothing warns. A
      `false` `wait_run` leaves the run `running`, and the existing arm keeps its lease.
    - Engine test `a_waiting_rest_releases_nothing_and_warns_nothing`: a `tracing` capture sees
      no warning, and a `wake_waiting` right after holds its lease (`refresh_lease` is `true`).
  - **Wake.** `Engine::wake_waiting(run) -> Result<Option<Rest>, EngineError>` mirrors
    `resume_stopped`: the store's `wake_run` CAS, then on `Claim::Admitted`, `walk_leased(run_to_rest)`.
    Any other answer is `None`, with nothing written.
  - **Recovery.** `recover_run` skips `role == Subgraph` rows as it skips stage rows. A running
    subgraph row is re-driven by the walk, never interrupted.
  - `settle_failed`, new first rule: a `failed` subgraph row whose `gate_note` is not a
    `children_failed:` note is a refusal whose `block_and_fail` a crash cut off. It ends the run
    with the note as `run.failure`, through `block_and_fail_text`, the text form `block_and_fail`
    now delegates to.
  - **Cascade.** `cancel_live_children(run)`, for each live child of `child_runs(run)`:
    - `queued`: `transition_run(Queued → Cancelled)`; on `false`, fall through;
    - otherwise: `request_cancel(child, self.parts.user, child.driver())`.
    - `end_run` calls it before ending any run, and so do `cancel_stopped` and `cancel_waiting`.
  - `cancel_run` gets a `RunStatus::Waiting => cancel_waiting(&row)` arm, which mirrors
    `cancel_stopped` over the store's `cancel_waiting_run`.
- **S13 Worker.**
  - `poll_once` gets a wake arm after its resumes, under the same executor check:
    `pending_wakes(box)`. A run with a pending cancel, a live walk here, or a wake in flight is
    skipped. Each wake runs `wake_walk` on a task of its own (`resume_walk`'s shape).
  - `wake_on_rest` also spawns a sweep when the rested run is `waiting`, so its queued children
    are claimed now, not at the next lease-period tick.
  - The runtime's `cancel_run` takes the rowless path for `Waiting`, as it does for `Stopped`.
- **S14 New `RunFailure` variants** (`status.rs`). Each `Display` is pinned verbatim:
  - `SubgraphNoChildren { node }` → ``no_children: subgraph node `{node}` found no open child item to run``
  - `SubgraphOverCap { node, children, max }` → ``children_over_cap: subgraph node `{node}` would run {children} child runs; max_child_runs is {max}``
  - `SubgraphChildrenBusy { node, items }` → ``children_busy: subgraph node `{node}`: {keys} already have a live run``
  - `SubgraphChildrenBlocked { node, items }` → ``children_blocked: subgraph node `{node}`: {keys} are blocked``
  - `SubgraphChildElsewhere { node, items }` → ``children_elsewhere: subgraph node `{node}`: {keys} are in another project``
  - `SubgraphChildRefused { node, item, reason }` → ``child_refused: subgraph node `{node}` cannot start {item}: {reason}``
  - `SubgraphChildrenFailed { node, items }` → ``children_failed: subgraph node `{node}`: {keys} did not finish done``
  - `{keys}` is each key in backticks, joined by `, `, in `item_children` order.
- **S15 Naming.** `RunStatus::Waiting` is unrelated to `ReadStore::waiting_candidates`,
  `WaitingCandidate` and the header's "N waiting". Do not touch those. The TUI word is `waiting`
  (glyph `◔`, `Tone::Running`).

### Conventions

- **Conformance.** Each case is `async fn <name><S: WriteStore>(store: &S)` and starts with
  `const CASE: &str = "<name>";` (`crates/htui-core/src/store/conformance.rs`). Register it in
  `CASES` and in `run_case_inline`.
- **Store `CASES` pins** read 432 today:
  - `crates/htui-core/tests/it/mem_store.rs:76`;
  - `crates/htui-store/tests/it/pg_conformance.rs:101` (`EXPECTED_CASES`), plus its doc list above
    it and its assert message.
  - T1 adds 3 (435), T2 3 (438), T3 9 (447).
- **`htui-orch` `CASES`** (`crates/htui-orch/tests/it/fake_conformance.rs`, 315) is MemStore-only.
  This plan's engine tests live in `engine.rs`'s test module, so the pin does not move unless a
  task adds an orch case.
- **Migration pins.** A new migration moves every `Pending(51)` / `MigrationsPending(51)` to 52:
  - `crates/htui-store/tests/it/connect.rs:140,155-157,241`, and its "fifty-one" texts at
    `:141,242-243`;
  - `crates/htui-store/tests/it/migrations.rs:4751,4852,4861,4884,5036`, and its "fifty-one" texts
    at `:4752,4853,4862,4885,5037`;
  - `migrations.rs:146-181`: append 52 to the applied-version list, and name
    `0052_subgraph_nodes.sql` in its message.
  - Run the whole `migrations::` and `connect::` modules to catch any other.
  - No new table, so `TABLES` is unchanged.
- **`.sqlx`** (hr sandbox, Postgres at `localhost:5439`, user `postgres`, trust auth):
  ```
  psql -h localhost -p 5439 -U postgres -c "DROP DATABASE IF EXISTS htui_sqlx;" -c "CREATE DATABASE htui_sqlx;"
  cd crates/htui-store && export DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx
  cargo sqlx migrate run --source migrations
  cargo sqlx prepare -- --all-targets --all-features
  cargo sqlx prepare --check -- --all-targets --all-features
  ```
  Commit what `prepare` leaves. A query whose SQL is byte-identical reuses its entry.
- **Tests.**
  - Integration tests: `cargo nextest run -p <crate> --all-features -E 'binary(it) and
    test(/^<module>::/)'`.
  - Unit tests: `-E 'not binary(it) and test(/<filter>/)'`.
  - Write the tests first and watch them fail.
  - Never run the workspace gate inside a task.
- **Lints.** On every crate touched: `cargo clippy -p <crate> --all-targets --all-features -- -D
  warnings`, the featureless `cargo clippy -p <crate> -- -D warnings`, and `cargo fmt`. Every new
  pub item gets a doc line citing `MOD-143` and its S number. Boxed futures on the walk's path (the
  2 MiB stack rule).
- **Commits.** One commit per green step, `feat(<area>): MOD-143 T<n> …`, ending with the
  attribution lines. Never stash, never push.
- **Reading code.** Gortex `search`/`read` (the hook blocks Read and Grep on `.rs`). Grep log
  output with `\b`-anchored patterns.

## Patterns to mirror

| What | Where |
|---|---|
| A live, slot-free status, end to end | `RunStatus::Stopped` (MOD-125): `model/run.rs:43-104`, `0019_stop_runs.sql`, `stop_run`/`resume_run`/`pending_resumes`/`cancel_stopped_run` (`traits.rs:1938-2003`) |
| Lease-taking CAS plus walk | `Engine::resume_stopped` (`engine.rs` near 5588); worker `resume_walk` (`runtime.rs:4002`), and `poll_once`'s resume arm (`runtime.rs:3860-3890`) |
| Store admission in one transaction | `claim_run` (`mem.rs:7741`, slot ~7817, overlap 7812; `pg/write.rs:9484`, slot 9639, overlap 9664) |
| Named admission refusal + block | `divide::admission_refusal` (`divide.rs:177`), `RunFailure::EmptyPlan`/`PlanOverCaps` (`status.rs:147+`), `block_and_fail` (`engine.rs:9952`) |
| Resolve refusal | `not_yet_runnable` (`graph.rs:1261`), `NotRunnable` (`graph.rs:418`) |
| Frozen node block | `SnapshotPhase::divide` / `SnapshotDivide` (`run.rs:1170`, `:1538`) |
| A row role the walk special-cases | `parts_state` (`walk.rs:124`), `Cursor::Parts` (`status.rs`), `drive_parts` arm (`engine.rs:5356`), stage-row skip in `recover_run` (`engine.rs:4411`) |
| Composite FK onto a run's step | `fk_run_step_parent_step` in `0029_divided_fanout.sql` |
| Literal lists pinned to the enum | `pg/read.rs` tests `live_runs_literal_matches_run_status` (5078), `top_bar_runs_literal_matches_run_status` (5141), `delete_workspace_live_literal_matches_run_status` (5120), `item_state_case_matches_item_state_of` (helper `item_state_case` 5164) |

## Files to change

| File | Task |
|---|---|
| `crates/htui-store/migrations/0052_subgraph_nodes.sql`, `crates/htui-store/cache_migrations/0015_subgraph_runs.sql` (new) | T1 |
| `crates/htui-core/src/model/{run,item,stop,queue,mod}.rs`, `crates/htui-core/src/store/{traits,mem,conformance}.rs` | T1 |
| `crates/htui-store/src/pg/{read,write,relay,rows}.rs` (`rows.rs:48-104`), `crates/htui-store/src/cache/{read,refresh}.rs`, `.sqlx/` | T1 |
| `crates/htui-store/tests/it/{migrations,connect,pg_conformance,cache}.rs`, `crates/htui-core/tests/it/mem_store.rs` | T1 (and the pins in T2, T3) |
| `crates/htui/src/ui/kit/{label,status}.rs`, `crates/htui/src/ui/tabs/backlog/detail/runs.rs`, `crates/htui/src/ui/overlay/leave.rs` (`:1076`) and `crates/htui/src/ui/tabs/workspaces/overview.rs` (`:380`) (`WorkspaceRunCounts` literals) | T1 |
| `crates/htui-orch/src/command.rs` (`cancel_enabled` text), `crates/htui-orch/src/conformance.rs:4067` (`cancel_cleans_up_once` pins that text) | T1 |
| every `NewRun {`, `Run {`, `RunSummary {` literal (add the two parent fields as `None`) | T1 |
| `crates/htui-core/src/model/{kind,mod}.rs`, `crates/htui-core/src/store/{graph_rules,traits,mem,conformance}.rs` (+3 cases), store `replace_graph`/phase reads/`delete_workspace` (mem + pg), `crates/htui-store/src/pg/{read,write}.rs`, `.sqlx/` | T2 |
| every `StepGraphPhase {` literal (66 hits; a spread literal needs nothing) | T2 |
| `crates/htui-core/src/model/run.rs` (snapshot types), `crates/htui-orch/src/{graph,divide,overlap,engine}.rs` (placeholder arms; `override_graph` at `graph.rs:1656`) | T2 |
| `resolve_graph_by_id` (C24): `crates/htui-core/src/store/{mem,worker}.rs`, `crates/htui-orch/src/{graph,fake}.rs`, `crates/htui-worker/src/{graphs,runtime}.rs`, `crates/htui-store/src/{backend,worker}.rs`, `crates/htui-store/src/pg/read.rs` | T2 |
| `crates/htui-core/src/store/{traits,worker,mem,conformance}.rs`, `crates/htui-store/src/{worker,writer}.rs`, `crates/htui-store/src/pg/{read,write,relay}.rs`, `.sqlx/` | T3 |
| `crates/htui-agent/src/conformance.rs` (`UsageSpy`), `crates/htui-agent/tests/it/recorder.rs` (`SpyStore`): they forward every `WriteStore` method; `crates/htui-store/tests/it/pg_criteria.rs` | T3 |
| `crates/htui-orch/src/{engine,status,walk,schedule,graph,subgraph,lib}.rs` (`subgraph.rs` new; `lib.rs`: `pub mod subgraph` and the crate doc) | T4 |
| `crates/htui-worker/src/runtime.rs`, `crates/htui-worker/tests/it/{main,subgraph}.rs` | T4 |
| `crates/htui/src/ui/graph_editor/{canvas,node_form,mod,notes}.rs`, `crates/htui/src/stop_report.rs`, `crates/htui/src/ui/tabs/workspaces/{question,overview}.rs` | T5 |

---

## Tasks

### Task 1: `waiting` and run linkage (`verify: foundation`)

**Depends on:** nothing. **Owns:** the T1 rows of Files to Change. It writes migration 0052 **whole**,
the `step_graph_phase` part included, so the migration is never edited after it is applied to a
test or scratch database. T2 adds only the Rust for those columns.

**1. Migration `0052_subgraph_nodes.sql`.** Its header comment follows `0019`'s: MOD-143, S-numbers,
forward-only, the cache mirror, `schema_version` moving to 52.
- `run_status_check`: drop it, then re-add it with `'waiting'` after `'stopped'`.
- The run columns, FK, CHECK, UNIQUE and two indexes of S4.
- `DROP INDEX uq_run_item_live`, then re-create it with `'waiting'`. 0024's definition is
  `ON run (item_id) WHERE kind = 'graph' AND status IN ('queued','running','awaiting_approval','stopped')`.
- `CREATE OR REPLACE FUNCTION activity_item_update()`. Its body is 0036's (`0036_activity_event.sql:246`)
  with `'waiting'` added to the live list.
- The `step_graph_phase` columns, CHECKs and index of S6.
- `COMMENT ON` each new column and constraint.

**2. Cache `0015_subgraph_runs.sql`:** `ALTER TABLE run ADD COLUMN parent_run_id TEXT;` and the
same for `parent_step_id`. Header as `0014`.

**3. Model.**
- `RunStatus::Waiting` and its `can_move_to` arms (S1).
- `Run`, `RunSummary`, `NewRun`: the two fields (S4). `LIVE_RUN_STATUSES` (`traits.rs:3753`)
  becomes `[RunStatus; 5]`.
- `ItemState::of_landing`: `(Status::Open, Some(RunStatus::Waiting), _) => Self::Running` (S2).
- `WorkspaceRunCounts.waiting`, with `tally`, `live` and `held` (S3).
- `queue.rs::classify_entry`: `Waiting` goes with `Running`.
- The new sentence fns from S5, beside `item_not_in_project`, in `traits.rs`.

**4. Every exhaustive `match` on `RunStatus`** (the census). Each needs a `Waiting` arm:
- `crates/htui-core/src/model/run.rs:87` `RunStatus::can_move_to`;
- `crates/htui-core/src/model/item.rs:87` `ItemState::of_landing`;
- `crates/htui-core/src/model/stop.rs:104` `WorkspaceRunCounts::tally`;
- `crates/htui-core/src/store/traits.rs:3679` `chat_step_status` (in the `=> None` live arm);
- `crates/htui/src/ui/kit/label.rs:128` `run_status` (`mark("◔", "waiting", Tone::Running)`);
- `crates/htui/src/ui/tabs/backlog/detail/runs.rs:1623` `run_style` (the running style);
- `crates/htui-core/src/store/conformance.rs:23318` (`run_at`'s `walk` match) and `:44065`
  (`run_to` in `workspace_delete_refuses_while_a_scope_row_run_is_live`).

Test-only fixed arrays: `pg/read.rs:82` `LIVE_RUN_STATUSES: [&str; 4]` and `:90`
`TOP_BAR_RUN_STATUSES: [&str; 3]` each gain `"waiting"`.

**5. Literal lists that add `'waiting'`** (each live or top-bar set):
- `pg/read.rs`: 1754, 1803, 1925 (`waiting_candidates`), 2193 (`active_runs`), 3668
  (`overlapping_runs`).
- `pg/write.rs`: 3750 (`block_if_idle`), 9295 (`create_run`), 9664 (`claim_run` overlap; **not**
  the slot at 9639), 10247 (`workspace_live_runs`), 10272-10278 (`workspace_run_counts`: a
  `FILTER` column and the `IN`), 12121 (`fail_run`), 15267 (`delete_workspace_once`), 15515
  (`close_out_accepted_once`), 16146 (`close_drained_batch`). The literal at 15267 must read
  exactly `'queued', 'running', 'awaiting_approval', 'stopped', 'waiting'`, because
  `delete_workspace_live_literal_matches_run_status` (`pg/read.rs:5120`) compares it byte for byte.
- `cache/read.rs`: 279-280 (`LIVE_GRAPH_RUN_OF_I`), 1786 (`waiting_candidates`), 2090
  (`active_runs`).
- `mem.rs:7812` (`claim_run`'s overlap set).
- The two item-state CASEs (S2). Their forms differ: `pg/read.rs:206-213` is a searched CASE
  (`WHEN lr.status = 'waiting' THEN 'running'`), and `cache/read.rs` `state_case` (329-337) is a
  simple CASE (`WHEN 'waiting' THEN 'running'`).

Leave these as they are:
- `active_runs_on_box` (`mem.rs:1350`, `pg/read.rs:3220`);
- `take_lease` (`mem.rs:7959`, `pg/write.rs:10019`);
- `adopt_runs`, `stop_run` and `pending_resumes` SQL;
- `pending_commands` (T3).

**6. Reads and writes of the new columns.**
- Every `query_as!(Run, …)` and `RunSummary` select adds `parent_run_id AS "parent_run_id:
  RunId"` and `parent_step_id AS "parent_step_id: StepId"`. That covers `run`,
  `waiting_candidates` and `overlapping_runs` in `pg/read.rs`, `create_run`'s `RETURNING`,
  `adopt_runs` and `workspace_live_runs` in `pg/write.rs`, `runs()`, and the row structs in
  `pg/rows.rs:48-104`. The compiler names any other.
- Cache: `RUN_SELECT`, `run_of`, its `runs()` read, and `refresh.rs`'s run upsert.
- `create_run` writes the pair and applies S5 (both stores).
- MemStore mirrors the FK `SET NULL` nowhere (it never deletes a run singly) but enforces S5.

**7. Literals.** Every `NewRun {`, `Run {` and `RunSummary {` literal gains `parent_run_id: None,
parent_step_id: None`. Every `WorkspaceRunCounts {` literal gains `waiting`: `htui/src/ui/overlay/leave.rs:1076`,
`htui/src/ui/tabs/workspaces/overview.rs:380`, and any the compiler names. The `cancel_enabled`
text (`command.rs:1180`) names `waiting`; `htui-orch/src/conformance.rs:4067`
(`cancel_cleans_up_once`) pins that text and moves with it. Run `cargo check --workspace
--all-targets --all-features`.

**Tests first.**
- Unit, `model::`:
  - extend `run_enums_match_check_lists` (`model/mod.rs:456`) and
    `run_status_liveness_and_the_top_bar_rule` (`:742`);
  - add the two waiting pairs to `RUN_SANCTIONED` (`run.rs:2090`);
  - `DERIVATION` (`item.rs:496`) gains its three waiting rows, and its length pin moves 24 → 27;
  - `stop.rs:461`'s tally test counts `waiting`;
  - `startable_admits_only_an_open_item_with_no_live_run` (`traits.rs:6235`) passes unchanged.
- `pg/read.rs` unit tests:
  - `live_runs_literal_matches_run_status` (5078), `delete_workspace_live_literal_matches_run_status`
    (5120) and `top_bar_runs_literal_matches_run_status` (5141) pass over the new lists;
  - `item_state_case_matches_item_state_of` moves `3 * 7 * 3` → `3 * 8 * 3`, and its helper
    `item_state_case` (5164) gains `(_, Some("waiting"), _) => "running"`.
- `htui` unit tests:
  - `a_run_status_matches_the_item_state_words` (`label.rs:752`) gains a row;
  - `an_item_state_reads_as_its_run_status` (`kit/status.rs:195`) is a fixed table and stays as it
    is (no `ItemState` is new);
  - `runs.rs:9272`'s loop over `ALL` passes.
- Conformance, +3 (432 → 435):
  - `waiting_holds_no_slot_and_still_overlaps`: box limit 1. Claim A, then
    `transition_run(A, Running, Waiting)`.
    - B on another repo is admitted.
    - C overlapping A's scope is `Overlaps { with: A, .. }`.
    - `create_run` on A's item is refused (`startable`).
    - A's item reads `ItemState::Running`.
  - `create_run_records_the_parent_link`:
    - a parent run, claimed, with a `create_step(role: Subgraph)`;
    - a child `NewRun` with both fields reads back on `run()` and `runs()`;
    - each S5 refusal, verbatim, writes no run (half pair, unknown step, another run's step,
      non-subgraph step, duplicate `(step, item)`).
  - `a_waiting_run_is_live_everywhere_a_live_run_is`: `workspace_live_runs` lists it,
    `workspace_run_counts().waiting == 1`, `active_runs` counts it, and `cancel` is enabled.
- `migrations::`:
  - `migration_0052_adds_waiting_and_the_run_parent_link`: the `run_status_check` definition with
    `waiting`; the pair CHECK and `uq_run_parent_step_item` named in their refusals; `SET NULL` on
    a step delete; `uq_run_item_live` refuses a second live run over a `waiting` one.
  - `migration_0052_checks_the_subgraph_columns`: each `ck_phase_subgraph_*` refuses, and the FK
    refuses an unknown graph.
  - Update the `run_status_check` literal in `migration_0019_…` (`migrations.rs:2636-2641`).
  - Every 51 → 52 pin of Conventions moves: `connect.rs:140,155-157,241` and its "fifty-one" texts
    (`:141,242-243`); `migrations.rs:4751,4852,4861,4884,5036` and its texts
    (`:4752,4853,4862,4885,5037`); `migrations.rs:146-181`'s version list gains 52, and its
    message names `0052_subgraph_nodes.sql`.
- `cache::`: a parent-linked run round-trips through refresh and `run()`.

**Check:**
```
cargo nextest run -p htui-core --all-features -E 'not binary(it) and test(/model::|store::traits::/)'
cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'
cargo nextest run -p htui-store --all-features -E 'not binary(it) and test(/pg::read::/)'
cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^migrations::/) or test(/^connect::/) or test(/^cache::/))'
cargo nextest run -p htui --all-features -E 'not binary(it) and test(/kit::label|kit::status|backlog::detail::runs|overlay::leave|workspaces::/)'
cargo nextest run -p htui-orch --all-features -E 'binary(it) and test(/^fake_conformance::/)'
cargo check --workspace --all-targets --all-features
```
Then the sqlx `--check`, and clippy (both forms) and fmt on htui-core, htui-store, htui-orch and
htui.

---

### Task 2: The stored subgraph node, its snapshot and resolve

**Depends on:** T1 (migration 0052 already holds the columns). **Owns:** the T2 rows.

**1. Model** (S6, S7).
- `SubgraphSource` (`kind.rs`, re-exported from `model/mod.rs`), and the two `StepGraphPhase`
  fields.
- `NodeRole::Subgraph` (`run.rs:1352`; update the doc that says "MOD-143's, added there"). The
  `check_enum(NodeRole::ALL, …)` pin at `model/mod.rs:552` gains `"subgraph"`.
- `SnapshotSubgraph` and `SnapshotPhase.subgraph`. Update every `SnapshotPhase {` literal. Search
  `role: NodeRole` and `divide: None`; a spread needs nothing.
- `GraphSnapshot::digest_view()` and `SnapshotSettings::digest_blank()` (S7). The view keeps `v`,
  `topology`, `mode`, `phases` (picks stripped), `edges`, and `graph` with only its `id`, `name`
  and `is_override`. It empties `graph.scope`, `graph.revision`, `source`, `scope`, `personas`,
  `memory`, `capture`, `integrate` and `toolbox`, and sets `settings` to `digest_blank()`.

**2. Validator.** `phase_row_refusal` (`graph_rules.rs:32`) gains three refusals. Each is a
sentence fn in `crates/htui-core/src/store/traits.rs`, beside `split_fan_out_mismatch`
(`traits.rs:4752`), as are `subgraph_graph_out_of_scope(node, graph)` and
`workspace_graph_is_held_by_graph(graph, holder, owner)` (S6):
- `subgraph_half_set(node)`;
- `subgraph_with_split(node, split)`, which covers palette too;
- `subgraph_names_its_own_graph(node)`.

`graph_body_graph_refs(body) -> Vec<(&'static str, StepGraphId)>`, shaped like `body_agent_refs`
(`:289`).

**3. Stores.**
- Every `step_graph_phase` read and write carries the two columns. In Postgres that means
  `phase_rows_on`, `replace_graph`'s insert and update (`pg/write.rs` ~6747-7040),
  `create_phase`, and the seed if it inserts explicit columns. `override_graph`
  (`htui-orch/src/graph.rs:1656`) deep-clones phases, and its clone copies both new fields. The
  compiler and `.sqlx` name the rest. MemStore stores the struct whole.
- `replace_graph` (both stores) checks every `graph_body_graph_refs` entry (S6). In Postgres the
  referenced graph is read `FOR SHARE`.
- `delete_workspace` (both stores) extends its held-graph refusal to subgraph references (S6).
  `workspace_graph_is_held(graph, holder, project)` (`traits.rs:4866`) stays for kind defaults. A
  subgraph holder answers `workspace_graph_is_held_by_graph(graph, holder, owner)`, where `owner`
  is `project <slug>`, `workspace <slug>` or `library`, the holder graph's scope. Holder graphs
  owned by the workspace being deleted are skipped, because they are deleted with it.
- `resolve_graph_by_id(graph: StepGraphId) -> Result<Option<ResolvedGraph>>`: factor each
  `resolve_graph`'s body after its graph-id lookup into a by-id read, and expose it. That means:
  - `State::resolve_graph` (`mem.rs:10359`), and a twin of the own method
    `MemStore::resolve_graph` (`mem.rs:1198`, called by `fake.rs:1819`);
  - `resolve_graph_on` (`pg/read.rs:4889`), whose `query_scalar!` stays byte-identical, and a twin
    of the own method `PgStore::resolve_graph` (`pg/read.rs:2892`);
  - a twin of the own method `Backend::resolve_graph` (`backend.rs:617`);
  - the `WorkerHost` trait method (`htui-core/src/store/worker.rs:887`) and its implementors:
    `PgStore` and `Backend` in `htui-store/src/worker.rs` (`:1558`, `:1676`), and `Failing`
    (`htui-worker/src/runtime.rs:5176`). MemStore implements no `WorkerHost`.
  - the `GraphSource` trait method (`graph.rs`, beside `resolve_graph` ~87) and its implementors: `TestSource`
    (`graph.rs:2666`), `FakeGraphSource` (`fake.rs:1886`), the `MemStore` impl in `fake.rs`
    (`:1820`), and `HostGraphs` (`htui-worker/src/graphs.rs:18`).

**4. Resolve (S8).**
- `snapshot_phase` gets its subgraph branch.
- `freeze_subgraphs`, in `resolve_with`'s resolved arm before `frozen_memory`, and the topology
  recompute.
- `NotRunnable::{SubgraphPlanner, NestedSubgraph, SubgraphSplit}`, with pinned sentences:
  - ``a subgraph node that runs the items a planner names runs from MOD-140 on``
  - ``a subgraph node's graph holds a subgraph node; subgraphs nest one level deep``
  - ``a subgraph node runs with split `none` and is never a palette node``
- `subgraph_graph_gone(node)`.
- `without_picks` maps each subgraph through `digest_view()`.
- The session-node exemptions:
  - `planned_sessions`, `row_role`, `divided_name` (`divide.rs:19-164`);
  - `local_concurrent_refusal`;
  - `crate::overlap::resolve`'s phase loop;
  - `frozen_integrate`'s in-place check.

**5. Engine placeholder** (T4 replaces it). `drive_cursor`'s `NodeRole` match (`engine.rs:5332`)
gets `NodeRole::Subgraph => Err(StoreError::Constraint("a subgraph node is walked from MOD-143 T4
on".into()).into())`. No other code reaches a subgraph row in T2.

**6. `graph::child_run` (S10)**, `pub(crate)`, unit-tested here. T4 calls it.

**Tests first.**
- `graph_rules::` unit tests: each new `phase_row_refusal` sentence verbatim, and
  `graph_body_graph_refs` order.
- `model::` unit tests: `check_enum(NodeRole::ALL, …)` (`model/mod.rs:552`) with `subgraph`, and a
  `SubgraphSource` CHECK-list pin (`children`, `planner`, `ck_phase_subgraph_source`'s order).
- `model::run::` unit tests:
  - `a_step_phase_serialises_without_subgraph`: the existing v1/v2 bytes are unchanged;
  - `a_subgraph_phase_round_trips`.
- Conformance, +3 (435 → 438):
  - `replace_graph_stores_a_subgraph_node`: a round trip of both fields through `graph_body` and
    `resolve_graph_by_id`.
  - `replace_graph_refuses_a_bad_subgraph_node`, each refusal verbatim: half set, with compete,
    palette, self, unknown graph, an override graph, a graph out of scope (a workspace graph
    referencing another workspace's).
  - `delete_workspace_refuses_a_graph_a_subgraph_node_holds`.
- `graph::` unit tests (MemStore, `TestSource`):
  - `a_subgraph_node_freezes_its_child_graph`: the parent snapshot's node has `role: Subgraph`, no
    candidates, and `subgraph.graph.phases` equal to the child resolved alone. The child's
    `scope` is `None` and its `integrate` empty.
  - `the_subgraph_block_is_hashed_but_its_envelope_is_not`: changing a child phase moves the
    parent's topology. Changing the child's `memory`, `toolbox`, `settings` (e.g.
    `max_parallel_sessions`) or `graph.revision` does not. `FEATURE_TOPOLOGY_V2` is unchanged for a
    graph with no subgraph node.
  - `a_planner_source_is_not_yet_runnable`, `a_nested_subgraph_is_refused`,
    `a_subgraph_with_split_is_refused` (a row built past the validator),
    `a_gone_child_graph_is_invalid`.
  - `a_subgraph_node_counts_no_session_and_no_local_tree`: a `local` project with a subgraph node
    beside a `local` step resolves.
  - `child_run_recomputes_scope_and_integrate_per_child`: two children with different
    `touched_paths` get different `repo_scope`/`scope` and the same `topology`, phases and
    settings. A child touching an unknown repo is `UnknownTouchedRepo`.

**Check:**
```
cargo nextest run -p htui-core --all-features -E 'not binary(it) and test(/graph_rules::|model::/)'
cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'
cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'
cargo nextest run -p htui-orch --all-features -E 'not binary(it) and test(/graph::|divide::|walk::|schedule::|fake::/)'
cargo nextest run -p htui-worker --all-features -E 'not binary(it) and test(/graphs::|runtime::/)'
cargo nextest run -p htui --all-features -E 'not binary(it) and test(/graph_editor::/)'
cargo check --workspace --all-targets --all-features
```
Then sqlx `--check`, clippy (both forms) and fmt on htui-core, htui-store, htui-orch, htui-worker
and htui.

---

### Task 3: Store operations of the wait (`verify: foundation`)

**Depends on:** T2. **Owns:** the T3 rows.

Each op goes on `WriteStore` (`traits.rs`, docs in `stop_run`'s style), `MemStore` (`mem.rs`),
`PgStore` (`pg/write.rs`, or `pg/relay.rs` for commands), `WorkerStore` (`worker.rs`) with its
MemStore body, and the `PgStore` and `Writer` bodies in `crates/htui-store/src/worker.rs` (plus
`writer.rs`'s dispatch). Two test spies forward every `WriteStore` method and gain all six new
ops: `UsageSpy` (`crates/htui-agent/src/conformance.rs`) and `SpyStore`
(`crates/htui-agent/tests/it/recorder.rs`). The method count in the module doc of
`crates/htui-core/src/store/worker.rs` ("WorkerStore is 105 methods") and its section headers
("47 run, step and lease methods", …) move with the new methods.

| Op | Contract |
|---|---|
| `item_children(&self, parent: ItemId) -> Result<Vec<ItemSummary>>` | Live `parent` links into `parent` (`kind = 'parent' AND deleted_at IS NULL`), each child as `items()` projects it (`latest_run_status`, `latest_run_landing`), ordered by `item.id`. An unknown parent gives `Ok(vec![])`. No read returns children as `ItemSummary` today. The child join reuses `close_out_facts`' live parent-link join (`mem.rs:10144-10160`, and its Postgres twin). |
| `child_runs(&self, parent: RunId) -> Result<Vec<Run>>` | Every run with `parent_run_id = parent`, in `(queued_at, id)` order. |
| `wait_run(&self, run: RunId, owner: Uuid) -> Result<bool>` | CAS `running → waiting` where `lease_owner = owner`. In the same statement the lease is released as `release_lease` does, keeping `lease_box_id` and `executing_box_id`. `false` when the run is not `running`, is not `owner`'s, or has a `pending` cancel (decided under the run's lock, as in `stop_run`). `NotFound` first. |
| `pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>>` | `status = 'waiting' AND executing_box_id = box_id`, with no child in a live status, and no `workspace_stop` row for its `workspace_id`, in `(queued_at, id)` order. Served by `idx_run_waiting_box`. |
| `wake_run(&self, run: RunId, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Claim>` | One transaction. A `ttl` out of range is `Constraint` before any read; then `NotFound` for the run, then the box. `NotClaimable` unless the run is `waiting`, `executing_box_id = box_id`, no child is live, and no cancel is pending. Then `WorkspaceStopped`, then `SlotFull` by `claim_run`'s count and limit rule. Then `Admitted`: `waiting → running`, with the lease as `take_lease` writes it. No overlap check: the run kept its trees. On Postgres the run is locked first, then the stop row `FOR SHARE`, as `resume_run`. |
| `cancel_waiting_run(&self, run: RunId, box_id: Option<BoxId>, at: DateTime<Utc>) -> Result<bool>` | `cancel_stopped_run`'s contract with `waiting` in place of `stopped`. Each store shares one private body between the two, parameterised by the from-status. |
| `claim_run` overlap | Skips the run whose id is the candidate's `parent_run_id` (S9). |
| `pending_commands` | Also lists `waiting` runs executing on `box_id`, beside `stopped` (`mem.rs:12583`, `pg/relay.rs:597`). |

**Tests first.** Conformance, +9 (438 → 447):
- `item_children_lists_the_live_parent_links`: a tombstoned link is left out; a child's
  `state()` reads its latest run.
- `child_runs_lists_a_parent_runs_children`.
- `wait_run_releases_the_lease_and_keeps_the_box`.
- `wait_run_refuses_another_owner_a_non_running_run_or_a_pending_cancel`.
- `pending_wakes_lists_a_waiting_run_once_every_child_is_terminal`: a live child hides it, a stop
  row hides it, another box does not list it.
- `wake_run_admits_under_the_slot`:
  - `SlotFull` leaves it `waiting`;
  - `WorkspaceStopped` writes nothing;
  - `NotClaimable` for a live child, another box, or a pending cancel;
  - `Admitted` takes the lease, and `refresh_lease(owner)` is `true`.
- `claim_run_lets_a_child_past_its_waiting_parent`: a child sharing the parent's whole-repo scope
  is admitted. A non-child run with the same scope is `Overlaps { with: parent, .. }`, and so is a
  second child against its sibling.
- `cancel_waiting_run_cancels_its_steps`: the running subgraph step is `cancelled`, and a pending
  cancel row is applied.
- `pending_commands_lists_a_waiting_runs_cancel`.

`pg_criteria::two_concurrent_wakes_take_one_slot`: limit 1, two waiting runs woken concurrently,
exactly one `Admitted`.

**Check:**
```
cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'
cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^pg_criteria::/))'
cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'
cargo check --workspace --all-targets --all-features
```
Then sqlx `--check`, clippy (both forms) and fmt on htui-core, htui-store and htui-agent.

---

### Task 4: Engine and worker: create, wait, wake, finish

**Depends on:** T3. **Owns:** the T4 rows. `crates/htui-orch/src/subgraph.rs` is new: `pub mod
subgraph` in `crates/htui-orch/src/lib.rs`, with a line in the crate doc's module list. It holds
the pure parts:
- `classify(children: &[ItemSummary], existing: &[Run], step: StepId, project: ProjectId) ->
  Classified { existing, create, elsewhere, blocked, busy }`;
- `refusal(node, &Classified, max_child_runs) -> Option<RunFailure>` (S11 order);
- `outcome(children_of_step: &[Run]) -> ChildrenOutcome { Live, Done, Failed(Vec<ItemId>) }`.

**1. `status.rs`.**
- `Cursor::Children { step }`. The exhaustive `Cursor` matches it breaks:
  - `Engine::drive_cursor` (`engine.rs` ~5293): the `drive_children` arm;
  - `schedule::candidate` (`schedule.rs` ~232): `(0, false)`, admits nothing;
  - `status::position_of` (`status.rs:671`): reads the step's row, as `Run` does.
  - The compiler names any other.
- Decisions on the `matches!` readers:
  - `resumable_park` (`status.rs:614`) **includes** `Children`. Like `Parts`, it is a write the
    engine owes, not a park a person answers, so a gate-parked run beside a subgraph row resumes.
  - `plan_pass`'s rule (e) (`schedule.rs` ~191, the input-wait list `Create | Run | Fan | Parts`)
    **excludes** `Children`. It starts no session and reads no input, so it never waits on a
    producer.
  - `resumes_beside_a_park` admits only `Resume`, and stays as it is: a `Children` cursor beside a
    gate park waits for the gate.
- The S14 variants and their `Display`.

**2. `walk.rs::node_state`.** The subgraph branch (S12), before the generic status match.

**3. Engine** (S12).
- `create_subgraph_step` and `admit`'s routing.
- `drive_children`, in `drive_cursor`. Before `child_run`, read each `create` child's full `Item`
  (`store.item(id)`, S10): `item_children` answers `ItemSummary`, and `child_run` and
  `overlap::resolve` take `&Item`. Each `NewRun.id` is `RunId::new()`. Replace T2's placeholder: a `Run`/`Resume` cursor never
  names a subgraph row now, so that arm returns the same error as a guard.
- `wait_the_run`, wired at `run_to_rest`'s `settle_walk` return, and `wake_waiting`.
- `release_after_walk` (`engine.rs:3615`): a `Waiting` arm that writes nothing (S12): no
  `close_finished_follow_ups` (it already ran before `wait_run`) and no `release_lease`
  (`wait_run` released it). Test `a_waiting_rest_releases_nothing_and_warns_nothing`.
- The `recover_run` skip and the `settle_failed` subgraph rule; `block_and_fail_text`.
- `cancel_live_children`, wired in `end_run` (`engine.rs:11333`), `cancel_stopped` and the new
  `cancel_waiting`.
- The `cancel_run` arm.
- Read `resting` and `pass` and confirm a `Waiting` row answers `Rest { run: Waiting, .. }`.
  `pass`'s `_ if flights.is_empty()` arm covers it.

**4. Worker** (S13), in `runtime.rs`:
- the `poll_once` wake arm and `wake_walk`, with a `wake_turn` in-flight guard shaped like
  `resume_turn` (`runtime.rs:766`);
- the `wake_on_rest` sweep for `waiting`;
- `cancel_run`'s rowless path;
- read `lost_to_a_claim` (`:3432`) and keep `Waiting` out of "lost to a claim".

**Tests first.** `engine.rs` test module, MemStore `Harness`, real time. Each test asserts that
`child_runs(parent)` has exactly one run per item. Fixture: an umbrella item with three `parent`
children, and a graph `plan → kids (subgraph over a one-step child graph) → review`.
- `a_subgraph_node_starts_one_child_run_per_open_child`. A done child and a closed child are
  skipped. The parent rests `waiting` with no lease, and its item reads `running`.
- `box_limit_one_runs_the_parent_and_every_child`: `max_concurrent_items = 1`.
  - Claim the parent; it walks to `waiting`.
  - Claim child 1, admitted; child 2 is `SlotFull` while child 1 runs. Walk each child to done.
  - `wake_waiting(parent)` admits it, `kids` is `done`, and `review` runs, so the run is `done`.
  - `wake_waiting` while a child is live writes nothing.
- `a_failed_child_fails_the_node_which_follows_its_edges`:
  - With a `fails` edge from `kids` to `plan`, the loop runs.
  - Without one and `retry_limit 1`, the retry creates runs only for the failed child.
  - Then `RetryBudgetSpent`.
- `a_cancelled_child_counts_as_a_failure`.
- Refusals, each `block_and_fail`ed, with the `RunFailure` `Display` verbatim and no child written:
  - `no_open_child_refuses_the_node`;
  - `more_children_than_max_child_runs_refuse_the_node`;
  - `a_busy_child_refuses_the_node_naming_it`;
  - `a_blocked_child_refuses_the_node`;
  - `a_child_in_another_project_refuses_the_node`;
  - `a_child_whose_snapshot_refuses_refuses_the_node`.
- Crash windows. Build each state by hand, then run `recover_run` (through the sweep's
  adopt-then-recover path) and the walk. No window creates a duplicate:
  - `crash_with_the_subgraph_step_pending_creates_every_child`;
  - `crash_after_some_children_creates_only_the_missing`: one of three created;
  - `crash_before_the_wait_waits_without_interrupting_the_step`: every child created, the run
    still `running`, its lease expired;
  - `crash_after_the_wake_settles_the_step_once`: the run `running`, every child `done`, the step
    `running`;
  - `a_refusal_cut_before_block_and_fail_ends_the_run_on_recovery`.
- `cancelling_a_waiting_parent_cancels_its_children`: queued children `cancelled` at once, a
  running child gets a pending cancel row, the parent `cancelled`, and the subgraph step
  `cancelled`.
- `a_parent_that_fails_elsewhere_cancels_its_live_children`: a sibling branch fails the run.
- `a_waiting_run_under_a_workspace_stop_is_not_woken`: `wake_waiting` writes nothing until
  `resume_workspace`.
- `a_child_shares_its_parents_repo_without_overlap`: the parent's scope is the whole primary repo.

Unit tests:
- `walk::` and `schedule::`: a subgraph row at each status maps to its cursor; `Children` weighs 0
  and never waits on inputs.
- `status::`: `resumable_park(&Cursor::Children { .. })` is `true`; `position_of` answers the
  subgraph row's position.
- `subgraph::`: `classify` and `refusal` order.
- `status::run_failure_display_is_ana2s_bytes`: extend it.

`crates/htui-worker/tests/it/subgraph.rs` (`mod subgraph;` in `main.rs`; mirror `landing.rs`'s
runtime set-up): `the_command_poll_wakes_a_waiting_parent`. A parent `waiting`, whose children
have finished, is walked to `done` by one poll tick, and a second poll does not wake it twice.

**Check:**
```
cargo nextest run -p htui-orch --all-features -E 'not binary(it) and test(/subgraph|walk::|schedule::|status::|engine::/)'
cargo nextest run -p htui-orch --all-features -E 'binary(it) and test(/^fake_conformance::/)'
cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^subgraph::/)'
cargo nextest run -p htui-worker --all-features -E 'not binary(it) and test(/runtime::/)'
cargo check --workspace --all-targets --all-features
```
Then clippy (both forms) and fmt on htui-orch and htui-worker.

---

### Task 5: Surfaces and docs

**Depends on:** T4. **Owns:** the T5 rows.

**1. Graph editor.**
- `notes.rs` (the editor's resolve-refusal notes): the new `NotRunnable::SubgraphPlanner`,
  `NestedSubgraph` and `SubgraphSplit` sentences reach the node they name, as the divide refusals
  do. Test `a_planner_sourced_subgraph_node_is_noted`.
- `canvas.rs::node_lines` (`:390`): a subgraph node's third line is `subgraph · <child graph name>
  · children`, or `· planner`. The name comes from the editor's graph list when loaded, else the
  first 8 characters of the id.
- Opening the node form on a subgraph node shows a status line instead: `a subgraph node is
  edited through the store for now; its form is a follow-up`. Find the open handler in
  `graph_editor/mod.rs`.
- `NodeForm::build` keeps both fields of the node it opened with (pin it beside
  `build_writes_every_m1_field_and_keeps_the_m2_fields_it_opened_with`, `node_form.rs`).
- A saved body round-trips the node unchanged.

**2. `stop_report.rs`.**
- `status_words` (`:171`) reads `waiting`.
- The resume match (`:293-299`) gets a `Waiting` arm: a new `RunResume::AfterChildren`.
  `RunResume::words` (`stop_report.rs:116+`) is exhaustive and gains its arm, `waits for its child
  runs`.
- `workspaces/question.rs:86` `is_live` adds `Waiting`, and `overview.rs`'s runs section words it.

**3. Docs.**
- `CONCEPTS.md`: no run-status invariant names the statuses today (checked: no `stopped` or
  `awaiting_approval` there), so add nothing unless the fact-check finds one.
- `docs/REQUIREMENTS.md`: `R-ORCH-1` already promises subgraphs, so no text changes.
- HANDOFF and DECISIONS are the main thread's close-out. Note the follow-ups for it: the subgraph
  node form MOD, the planner source on MOD-140, and the Runs pane's parent/child tree on MOD-142.

**Tests first.**
- `graph_editor::canvas::a_subgraph_node_names_its_graph`;
- `graph_editor::…::the_form_does_not_open_on_a_subgraph_node`;
- `node_form::build_keeps_the_subgraph_columns`;
- `stop_report::a_waiting_run_waits_for_its_children`.
- Snapshot tests that move get `cargo insta` review: run the htui unit set whole (the memory note
  on snapshot impact).

**Check:**
```
cargo nextest run -p htui --all-features -E 'not binary(it) and test(/graph_editor::|stop_report::|workspaces::/)'
cargo nextest run -p htui --all-features -E 'binary(it) and test(/^graph_editor::/)'
```
Then clippy (both forms) and fmt on htui.

## Validation (main thread, once for the lane)

```
bash scripts/gate.sh
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A cross-crate exhaustive `RunStatus` match is missed | Medium | T1 lists the census; `cargo check --workspace --all-targets --all-features` in T1's check |
| A literal live-status list is missed, and a waiting run is treated as finished (a second run of its item, a close-out over it) | Medium | T1 §5 list; `uq_run_item_live` is the backstop; the literal-matching unit tests |
| The parent wakes past the box limit | Low | `wake_run` reuses `claim_run`'s slot rule in one transaction; `two_concurrent_wakes_take_one_slot` |
| The parent deadlocks with its children on overlap | Low | S9 exemption; `claim_run_lets_a_child_past_its_waiting_parent` |
| The subgraph block makes the digest build-dependent (`preserve_order`) | Low | S7 `digest_view` keeps every `Value`-bearing envelope out; topology tests in both builds via the gate |
| The drain on a waiting rest holds back incomparable sibling branches until the wake | Medium (a behaviour, not a bug) | Accepted for v1 (the parent waits only once nothing else is in flight); noted in the decision record |
| Migration number collides with a parallel branch | High | Renumber at collect, with the `Pending(N)` pins and the cache file |

## Open questions

None. The maintainer settled both of the draft's questions on 2026-11-18, and they are now F4
(children are frozen from the parent; a child in another project fails the run with a named reason)
and F5 (children linked while the parent waits are picked up at the node's next entry, with no
stored list).

## Claims to verify

| # | Claim |
|---|---|
| C1 | `RunStatus` is a `str_enum!` at `crates/htui-core/src/model/run.rs:43` with variants queued, running, awaiting_approval, stopped, done, failed, cancelled; `can_move_to` at `:87`. |
| C2 | The exhaustive `RunStatus` matches are exactly those listed in T1 §4 (`run.rs:87`, `item.rs:87`, `stop.rs:104`, `traits.rs:3679`, `label.rs:128`, `runs.rs:1623`, `conformance.rs:23318`, `:44065`). |
| C3 | `run_status_check` was last redefined in `0019_stop_runs.sql:25-27`; `uq_run_item_live` is defined in `0024_item_status.sql:47-48` and not redefined since. |
| C4 | `activity_item_update` (`0036_activity_event.sql:246`) hard-codes the live list and is not replaced by a later migration. |
| C5 | The last store migration is `0051_memory_revalidation.sql` and the last cache migration `0014_execution_targets.sql`; `PgStore::schema_version()` is the highest migration version (`pg/mod.rs:777`). |
| C6 | `step_graph` / `step_graph_phase` are not mirrored (`cache_migrations/0014_execution_targets.sql` header). |
| C7 | 0029 created `uq_run_step_run_id UNIQUE (run_id, id)` and `chk_run_step_role` already lists `subgraph`; `StepRole::Subgraph` exists (`run.rs`). |
| C8 | `ck_phase_split_fan_out` is `(split = 'compete') = (fan_out > 1)` (`0020_step_graph_v2.sql`), so split `none` implies `fan_out = 1`. |
| C9 | `claim_run`'s slot counts `running` only (`mem.rs` ~7817, `pg/write.rs:9639`) and its overlap set is `running | awaiting_approval | stopped` (`mem.rs:7812`, `pg/write.rs:9664`). |
| C10 | `transition_run` refuses a pair outside `can_move_to` with `Constraint` (`traits.rs:2018-2040`). |
| C11 | `interrupt_step` is a CAS `running → failed` that writes `gate_note` (`traits.rs:2070-2077`) and is on `WorkerStore`. |
| C12 | `request_cancel` is on `WorkerStore` (`worker.rs:613`); `pending_commands` lists `stopped` runs on the box (`mem.rs:12583`, `pg/relay.rs:597`). |
| C13 | `release_after_walk` releases the lease for any status but `running` (`engine.rs:3615`). |
| C14 | `run_to_rest` treats a non-terminal `Some(rest)` from a node future as a park that drains (`engine.rs:5206-5211`) and `settle_walk` returns the first park's rest (`:5386`). |
| C15 | `admit` → `admit_indices` runs `stage_one` and refuses a node with no candidate (`engine.rs:5848-5915`); `settle_failed`'s retry calls `admit` (`:4958`). |
| C16 | `recover_run` adjudicates every `running` row except stage rows (`engine.rs:4405-4412`). |
| C17 | `crates/htui-store/tests/it/cache.rs` holds refresh round-trip tests a new run column can join (T1's `cache::` test). |
| C18 | `walk::node_state` (`walk.rs:68`) and `schedule::candidate` (`schedule.rs:~232`) match exhaustively on step status / `Cursor`, and `position_of` is in `status.rs`. |
| C19 | `NodeRole` is matched exhaustively in `divide.rs:19-33` (`divided_name`, `row_role`), `divide.rs:149-165` (`planned_sessions`) and `engine.rs:5330-5340` (`drive_cursor`), and nowhere else. |
| C20 | `resolve_with` (`graph.rs:589`) freezes memory, integrate and toolbox in its resolved arm, and `resolve_or_refused_with` (`:1006`) computes `topology` before them. |
| C21 | `topology_v2` hashes `without_picks(phases)` and `edges` (`graph.rs:1442`, `without_picks` `:481`). |
| C22 | `frozen_integrate`'s in-place refusal reads every phase's isolation (`graph.rs:814`, check ~868-880). |
| C23 | `SnapshotSettings.max_child_runs` exists, defaults to 8, and is frozen from `run_bounds` (`run.rs:1325`, `graph.rs:1158`). |
| C24 | `GraphSource` implementors are `TestSource` (`graph.rs:2666`), `FakeGraphSource` (`fake.rs:1886`), `HostGraphs` (`htui-worker/src/graphs.rs:18`) and `MemStore` (`fake.rs:~1820`); `WorkerHost::resolve_graph` (`worker.rs:887`) implementors are `Backend` (`backend.rs:617`, `htui-store/src/worker.rs:1676`), `Failing` (`runtime.rs:5176`) and PgStore (`htui-store/src/worker.rs:1558`); MemStore implements no `WorkerHost`, and its own `resolve_graph` (`mem.rs:1198`) is called by `fake.rs:1819`. |
| C25 | `resolve_graph_on` (`pg/read.rs:4889`) reads the graph id, then the graph row, phases, agents, parts, personas and edges by id. |
| C26 | `WorkerStore` implementors are `MemStore` (`htui-core/src/store/worker.rs`), `PgStore` and `Writer` (`htui-store/src/worker.rs`). |
| C27 | `LinkKind::Parent` (`link.rs:27`) reads "`from` is a part of `to`"; at most one live parent per child (`uq_item_link_one_parent`, 0030). |
| C28 | No store read returns an item's children as `ItemSummary` (`item_children` is new; `close_out_facts` holds the parent-link join, `mem.rs:10144-10160`). |
| C29 | `ItemSummary` carries `project_id`, `key`, `status`, `latest_run_status`, `latest_run_landing` and `state()` (`item.rs:299-346`). |
| C30 | `poll_once` (`runtime.rs:3784`) runs the resumes arm under an executor check, and `resume_walk` (`:4002`) calls `Engine::resume_stopped`. |
| C31 | `wake_on_rest` spawns a sweep only when the box has an open batch (`runtime.rs` ~2215-2240). |
| C32 | The 51 → 52 migration pins are those listed in Conventions (`connect.rs`, `migrations.rs`). |
| C33 | The store `CASES` pin is 432 in `mem_store.rs:76` and `pg_conformance.rs:101`; the `htui-orch` pin is 315 (`fake_conformance.rs`). |
| C34 | `migrations.rs:2636-2641` pins the full `run_status_check` definition on a migrated database. |
| C35 | `pg/read.rs` tests `live_runs_literal_matches_run_status` (5078), `top_bar_runs_literal_matches_run_status` (5141) and `item_state_case_matches_item_state_of` (`3 * 7 * 3`) exist. |
| C36 | The item-state CASEs (`pg/read.rs:207-213`, `cache/read.rs` ~326) end in `ELSE lr.status`. |
| C37 | `delete_workspace` refuses a workspace graph that a kind default holds with `workspace_graph_is_held` (`traits.rs:4866`) on both stores. |
| C38 | `graph_usable_by(scope, project, workspaces)` exists in `graph_rules.rs:675`. |
| C39 | `run_step_refusal` (`traits.rs:3878`) accepts a `subgraph` row with no parent and no node key. |
| C40 | `cancel_enabled` accepts any `is_active` run (`command.rs:1180`). |
| C41 | `htui-worker/tests/it/main.rs` lists the `it` modules (`auto_queue`, `deps`, `landing`, `live_agy_run`, `memory_sweep`, `target_collect`). |
| C42 | Postgres 18 supports `ON DELETE SET NULL` on a composite FK, nulling both columns (needed by `fk_run_parent_step` with `chk_run_parent_pair`). |
| C43 | `CONCEPTS.md` names no run status in an invariant. |

## Verified claims (fact-check, 2026-11-18)

29 true, 14 partly, 0 false. Every amendment is applied above. The fact-check named the corrections, not a verdict for each claim, so the `partly` rows are the 14 claims those corrections touch.

| Claim | Verdict | Evidence |
|---|---|---|
| C1 | true | `model/run.rs:43` (`str_enum!`), `can_move_to` `:87` |
| C2 | true | the eight listed matches, by the census; `kit/status.rs:195` is a fixed table, not a match |
| C3 | true | `0019_stop_runs.sql:25-27`; `0024_item_status.sql:47-48` |
| C4 | true | `0036_activity_event.sql:246`; no later `activity_item_update` |
| C5 | true | `0051_memory_revalidation.sql`, `0014_execution_targets.sql`; `pg/mod.rs:777` |
| C6 | true | `cache_migrations/0014_execution_targets.sql` header |
| C7 | true | `0029_divided_fanout.sql` (`uq_run_step_run_id`, `chk_run_step_role`); `StepRole::Subgraph` in `run.rs` |
| C8 | true | `0020_step_graph_v2.sql` `ck_phase_split_fan_out` |
| C9 | true | `mem.rs:7812`/~7817; `pg/write.rs:9639`, `:9664` |
| C10 | true | `traits.rs:2018-2040` |
| C11 | true | `traits.rs:2070-2077`; on `WorkerStore` |
| C12 | true | `worker.rs:613`; `mem.rs:12583`, `pg/relay.rs:597` |
| C13 | partly | `engine.rs:3615` releases for any non-`running` status, **and** first calls `close_finished_follow_ups`. S12 adds a `Waiting` arm that does neither |
| C14 | partly | the park arm is `engine.rs:5206-5211` (not ~5195-5201); `settle_walk` `:5386` |
| C15 | true | `engine.rs:5848-5915`; retry `:4958` |
| C16 | true | `engine.rs:4405-4412` |
| C17 | true | `crates/htui-store/tests/it/cache.rs` refresh round-trip tests; T1 lists the file |
| C18 | partly | `walk.rs:68`; `schedule::candidate` ~232; `status::position_of` `:671`; also `resumable_park` (`status.rs:614`) and rule (e) (`schedule.rs` ~191) read `Cursor` (T4 §1 decides both) |
| C19 | partly | the matches are as listed, but `model/mod.rs:552` pins `NodeRole::ALL` through `check_enum` (T2 adds `subgraph`) |
| C20 | true | `graph.rs:589`, `:1006` |
| C21 | true | `graph.rs:1442`, `without_picks` `:481` |
| C22 | partly | `frozen_integrate` is at `graph.rs:814`, the in-place check ~868-880 |
| C23 | partly | the field is at `run.rs:1325`, frozen at `graph.rs:1158` |
| C24 | partly | MemStore implements no `WorkerHost`: `mem.rs:1198` is its own method, called by `fake.rs:1819`. The own methods `MemStore::resolve_graph` (`mem.rs:1198`), `Backend::resolve_graph` (`backend.rs:617`) and `PgStore::resolve_graph` (`pg/read.rs:2892`) need twins too (T2 §3) |
| C25 | true | `pg/read.rs:4889` |
| C26 | true | `htui-core/src/store/worker.rs`; `htui-store/src/worker.rs` |
| C27 | true | `link.rs:27`; `0030_link_kinds.sql` |
| C28 | partly | no read returns children as `ItemSummary`; `close_out_facts` already joins live parent links (`mem.rs:10144-10160`), which `item_children` reuses |
| C29 | partly | true of `ItemSummary`; but `child_run` and `overlap::resolve` take `&Item`, so the engine reads each child's `Item` first (S10) |
| C30 | true | `runtime.rs:3784`, `:4002` |
| C31 | true | `runtime.rs` ~2215-2240 |
| C32 | partly | also `connect.rs:155-157`, `migrations.rs:146-181` (version list and message), `migrations.rs:5036`, and the "fifty-one" texts at `connect.rs:141,242-243`, `migrations.rs:4752,4853,4862,4885,5037` |
| C33 | true | `mem_store.rs:76`, `pg_conformance.rs:101`; `fake_conformance.rs` 315 |
| C34 | true | `migrations.rs:2636-2641` |
| C35 | partly | `top_bar_runs_literal…` is at `pg/read.rs:5141`; `delete_workspace_live_literal_matches_run_status` (`:5120`) also pins `pg/write.rs:15267`; helper `item_state_case` at `:5164` |
| C36 | partly | both end in `ELSE lr.status`, but `pg/read.rs:206-213` is a searched CASE and `cache/read.rs` `state_case` (329-337) a simple one (S2) |
| C37 | partly | true for kind defaults, but `workspace_graph_is_held(graph, holder, project)` needs a project slug; S6 adds `workspace_graph_is_held_by_graph` for graph holders |
| C38 | true | `graph_rules.rs:675` |
| C39 | true | `traits.rs:3878` |
| C40 | partly | true; the `cancel_enabled` text is also pinned by `htui-orch/src/conformance.rs:4067` (`cancel_cleans_up_once`), in T1 |
| C41 | true | `htui-worker/tests/it/main.rs` |
| C42 | true | Postgres 18 `ON DELETE SET NULL` nulls every referencing column of a composite FK |
| C43 | true | `CONCEPTS.md` has no run-status invariant |

## Acceptance

- [ ] T1-T5 complete, each commit green on its own check
- [ ] The gate passes on the lane
- [ ] Reviewer findings applied or deferred with the maintainer
- [ ] PRD milestone rows updated, the HANDOFF phase note written, the validator green
