# Plan: MOD-132 M3 — Collect is visible and keyed

**Source PRD**: `.claude/prds/mod-132-target-prepare-and-collect.prd.md`
**Selected Milestone**: 3 — Collect is visible and keyed
**Complexity**: Medium
**Status**: complete (`64abe5d5`..`85607210`, 2026-11-17): lane T1-T4 `446d4ab5`..`067a05e6`, review fix round R1
(F1-F5) `5307f2d5`, `85607210`. Deviation: R1 also changed `recover_run`'s D96 branch so a parked collect row is left
to `arrive_at_collect` (needed once `run_resumable` refuses a run parked at collect).
**Routing**: plan path off the existing PRD; ultracode not recommended at routing — decide lane vs light shape by task
count. Four code tasks, each building on the one before and three of them sharing `htui`'s `runs.rs`: one serial lane
through `scripts/task-lane.js` (T1 → T2 → T3 → T4), verifiers on the two foundations (T1, T2). T5 is the
orchestrator's close-out text. No `code-architect`: no new seam, every shape mirrors an existing one.

## Open questions

All answered by the maintainer on 2026-11-17: questions 1 to 4 as recommended (`b`; one y/n naming the rewrite;
offline rows generic; new migration `0044`). Questions 5 and 6 take the recommended default (capture drawn last; no
`collect_confirm_paths` writer). The text below keeps the options for the record.

1. **The collect key's default chord** (T4). `b` is free in all nine layers of `RUNS_BROWSE` (view, answer,
   pane page, backlog, edit, list-all, layout, history, global). Options: `b` ("bring the branch home"), `L`, `H`. **Recommended: `b`**, label `collect branch`.
   Rebindable as `backlog.runs.collect` like every key.
2. **How the person forces a rewritten history from the TUI** (T4). The PRD wants an explicit, person-only force.
   Options: (a) the one confirmation question names the rewrite (`replaces htui/item/FEAT-3 at abc1234`) and `y`
   answers it with the paths; (b) a rewrite adds a typed stage (type the item key), as the close-out does.
   **Recommended: (a)**; the old tip stays in this box's reflog, and no flag or setting can answer the question.
3. **Offline Waiting** (T2). `run_collect` is not mirrored. Options: (a) offline, the collect row still shows (it is a
   `run_step` row, mirrored) with a generic text and no per-repo facts; every offline row is read-only anyway;
   (b) mirror `run_collect` (cache migration, refresh pass, `MIRRORED_TABLES` 26, the connection snapshot).
   **Recommended: (a)**.
4. **Where the consent's local tip is stored** (T1, a gap M2 left; see P1). Options: (a) new migration
   `0044_run_collect_local_tip.sql` (forward-only, moves the migration count pins); (b) edit the unmerged `0043`
   (breaks the checksum on any database that already applied the branch); (c) write the asked-for consent into the
   `consent` column on `needs_consent` (one column, two meanings). **Recommended: (a)**.
5. **Where `capture` sits in the run graph** (T3). It runs after the last node (and after `collect`), but at position
   -4 it is drawn first today, on local runs too. **Recommended: draw it last**, after `collect`. No existing
   snapshot holds a stage row, so nothing moves.
6. **A writer for `collect_confirm_paths`** (M2 P5 left it to M3). **Recommended: out of scope.** No production run is
   driven until MOD-44 or MOD-131 lands; a `SettingKey` means a settings-form row, validation and its snapshots for a
   value no one can use yet. T5 notes it on MOD-44.

## Summary

1. **The consent the TUI sends must match** (T1). M1 binds a consent to the local branch's tip, the R1b M3 rule, and
   `run_collect` keeps that tip only on a rewrite (`rewritten_from`). A row that needs consent for host-executing
   paths over an existing branch cannot be answered. T1 stores `local_tip` on `needs_consent`.
2. **Waiting has a `collect` reason** (T2). A run parked at its `collect` stage gets a `collect` row, not a `gate` row.
   Its text names each repo's state: ready, collecting, needs your confirmation (paths, rewrite), refused with the
   reason, collected. The Runs pane's verdicts gain `collect`, with what a confirmation must ask.
3. **The run graph names the stages** (T3). `prepare · <target>` is drawn first, `collect branch` after the last node,
   `capture` last, in the list and the flow.
4. **A key collects** (T4). `backlog.runs.collect` (default `b`) sends `Command::Collect`. When a repo needs consent, a
   question names the paths and the rewrite first. The Waiting overlay and the parked collect step name the key from
   `keys.toml`.
5. **HANDOFF notes** (T5) on MOD-44, MOD-131 and MOD-117.

## Shared decisions

Every brief carries this section.

- **P1 — the consent's local tip** (T1). `CollectOutcome::NeedsConsent` (M1, `crates/htui-orch/src/target/collect.rs`
  :311-321) gains `local_tip: Option<String>`, the local branch's tip when asked (`local` at :806), `None` when the
  branch did not exist. It flows through `CollectSettle::NeedsConsent { .., local_tip }` and is stored in the new
  column `run_collect.local_tip TEXT` (`chk_run_collect_local_tip CHECK (local_tip ~ '^[0-9a-f]{40}$')`, NULL
  passes), with the field `RunCollect.local_tip`.
  - Every write that sets or clears `rewritten_from` does the same to `local_tip`. Only `needs_consent` holds one.
  - `CollectConsent::asked(row: &RunCollect) -> Option<CollectConsent>` (htui-core `model/collect.rs`) is the consent
    that answers a `needs_consent` row: `tip`, `from: row.local_tip`, `force: row.rewritten_from.is_some()`,
    `config_paths: row.config_paths`. It is `None` for any other state. T2 and T4 build every consent through it.
- **P2 — stage rows by key.** `RunStep::is_stage(&self, key: &str) -> bool` (htui-core `model/run.rs`):
  `role == StepRole::Stage && node_key == Some(key)`. The private `is_stage` in `engine/target.rs:46` calls it.
- **P3 — the collect admission** (T2). `pub fn collect_enabled(run: &Run, steps: &[RunStep]) -> Result<(),
  EngineError>` in `htui-orch` `command.rs`, exported from `lib.rs`. It is `Engine::collect_run`'s own guard
  (`engine/target.rs:615-634`), moved:
  - `NotCollecting { run: run.id, why: not_driven() }` when `!run.is_driven()`;
  - `NotCollecting { run: run.id, why: not_waiting_to_collect(status) }` unless the run is `awaiting_approval` with a `collect`
    stage row `awaiting_approval`.
  `collect_run` calls it, then finds the stage row as today.
- **P4 — `WaitingReason::Collect`** (T2), declared after `Landing`, label `"collect"`, `ReasonDoc::Collect`
  (`collect`).
  - `waiting()` (`views.rs:660`) leaves a parked `collect` stage row out of the Gate rows and pushes one `Collect` row
    for it instead:
    - `step` is the collect row, and `step_label` is `COLLECT_LABEL = "collect branch"`;
    - `since` is the step's `updated_at`;
    - `text` is `collect_text(&collects of the run)`.
  - **`collect_text`** joins one clause per repo, in repo-name order, with `"; "`:
    - `` `web` ready to collect `` for `prepared` or `waiting`;
    - `` `web` collecting `` for `requested`;
    - `` `web` needs your confirmation `` for `needs_consent`, then `, rewrites <local_branch> at <short>` when
      `rewritten_from` is set, then `: <paths>`. Each path goes through
      `htui_orch::target::collect::display_path` (control characters escaped).
    - `` `web` refused: <refusal> ``;
    - `` `web` collected ``;
    - `` `web` nothing to collect ``.
    No facts (offline, or not read) is `COLLECT_TEXT = "waiting to collect its branch"`. Short hashes are
    `htui_orch::land::short_hash`.
- **P5 — the facts are read online only** (T2, open question 3).
  - `WaitingCandidate` (`htui-core` `model/waiting.rs`) gains `#[serde(default)] pub collects: Vec<WaitingCollect>`,
    with `pub struct WaitingCollect { pub repo_name: String, pub row: RunCollect }`.
  - `assemble` and every `ReadStore` backend leave it empty.
  - `htui_worker::collect_facts<S: WorkerStore>(store: &S, candidates: &mut [WaitingCandidate]) -> StoreResult<()>`
    fills it. Only a run that is `awaiting_approval` with a parked `collect` row is read: `run_collects(run)`, plus
    `repos(project)` for the names, sorted by `repo_name` bytes. Errors propagate, as `refused_landing`'s do.
  - Its two production callers, after `waiting_candidates`:
    - `store_worker::serve_waiting` (`store_worker.rs:2669`), when it has a writer;
    - `state_cmd::answer_online` (`state_cmd.rs:208`), on its `PgStore`.
- **P6 — the `collect` verdict** (T2). `RunActions` (`views.rs:202`) gains `pub collect: Result<CollectAsk, String>`.
  ```rust
  pub struct CollectAsk { pub questions: Vec<CollectQuestion> }   // empty: send at once
  pub struct CollectQuestion { pub repo: RepoId, pub repo_name: String, pub local_branch: String,
                               pub consent: CollectConsent /* CollectConsent::asked */ }
  impl CollectAsk { pub fn consents(&self) -> Vec<(RepoId, CollectConsent)> }
  ```
  - `verdicts()` sets `collect_enabled(run, steps).map(|()| CollectAsk::default())`.
  - `actions()` refines it online, beside `refused_landing` (`views.rs:290-294`), for each run whose verdict is `Ok`:
    - rows with none requestable and not all home: `Err(NotCollecting{ nothing_to_collect() })`'s sentence. All home
      stays `Ok` (M2 R1 F2: the request finishes it);
    - otherwise one `CollectQuestion` per `needs_consent` row.
  - Offline it is `DATABASE_UNREACHABLE`, as `cancel` and `cleanup` are.
- **P7 — stage names and order in the graph** (T3, open question 5). `htui` `runs.rs`:
  - **`stage_of(position: i32) -> Option<&'static str>`** maps -4..=-1 to `STAGE_KEYS[position + 4]`. The store
    enforces that a stage is exactly a negative position (`chk_run_step_stage`, `run_step_refusal`). The engine
    writes each key at its `*_POSITION` constant, which `run.rs` pins. `RunStepSummary` has no role or key, and gains
    none.
  - **`step_title(step, target: Option<&str>) -> String`**:
    - prepare is `prepare · <target>`, or `prepare` with no target name;
    - collect is `collect branch`;
    - capture is `capture` and pick is `pick`;
    - every other step is its `phase_name`.
  - **`stage_band(position) -> u8`**: 0 for pick and prepare, 1 for nodes, 2 for collect, 3 for capture.
    - `on_runs` stable-sorts each run's steps by it, so the list, the cursor and the flow agree.
    - `execution_graph::layers` keys its groups by `(band, position, attempt)`.
- **P8 — the key** (T4, open question 1).
  - `Act::RunsCollect`, `backlog.runs.collect`, default `["b"]`, label `collect branch`.
  - Its catalogue row goes after `unblock` (`catalogue.rs:2147`). It is appended last to the test `ALL` list
    (position 257), and `CATALOGUE.len()` becomes 258.
  - It joins `RUNS_BROWSE` after `RunsUnblock` (`keys/views.rs:1011`).
- **P9 — the press** (T4). `RunsTab::action` reads `entry_run()`, then `actions.runs[run].collect`. What happens:
  - `Err(sentence)` goes to the status line (`allowed`);
  - `Ok` with no questions sends `Command::Collect { run, consents: vec![] }`;
  - `Ok` with questions enters `Mode::ConfirmCollect { run, ask }`:
    - its stack is `views::RUNS_CANCEL`, yes or no;
    - the title is `Collect branch`;
    - the lines are one per question: `` `web` changes <paths> ``, and/or `` `web` replaces <local_branch> at <short
      from> ``, then `collect it?`;
    - `CONFIRM_COLLECT_HINT` is `y collect · n not now`;
    - `ConfirmYes` sends `Command::Collect { run, consents: ask.consents() }`, and `ConfirmNo` goes back to browsing.
  - Every collect answer re-reads the runs, as any orch reply does.
- **P10 — the key is named where the person looks** (T4). Both lines use `Keys::label(views::RUNS_BROWSE,
  Act::RunsCollect)` (`keys/hint.rs:109`), as `no_runs_next` does (`runs.rs:162`). Unbound, they say
  `bind backlog.runs.collect in keys.toml to collect it`.
  - **The Runs pane.** A parked collect step (`stage_of == collect`, `awaiting_approval`) gets a third line:
    `<key> collects the branch`.
  - **The Waiting overlay.** A `Collect` row's shown text appends ` - <key> collects it`, and the column widths count
    it.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| A new column on a table | `crates/htui-store/migrations/0025_run_step_branch.sql`; `0043_run_collect.sql` (CHECK shape) | `ALTER TABLE … ADD COLUMN`, forward-only |
| Migration pins | `crates/htui-store/tests/it/migrations.rs:148`, `:4533`, `:4634`, `:4643`, `:4666`, `:4818`; `tests/it/connect.rs:140`, `:155`, `:241` | 43 → 44, "forty-four", "MOD-132 M3's 0044_…" |
| `.sqlx` regeneration | M2 plan T1 (`README.md:752-758`): a migrated scratch DB on `localhost:5439` | |
| Waiting row | `views.rs:720-735` (gate rows), `:801-825` (the `landing` row) | one row per run, typed text |
| Online-only read | `views.rs:323` `refused_landing` and `actions()` `:290-294`; `store_worker.rs:2678-2682` (permissions) | writer-gated, `None` offline |
| Reason doc | `crates/htui/src/state_cmd.rs:816-863` (`ReasonDoc`, exhaustive `From`, `label`), `:1288` `EVERY_REASON`, `:1362` `seven_rows` | |
| Confirm question | `runs.rs` `Mode::ConfirmCancel` (`:447`), `modal_key` (`:805`, its arm `:812-819`), `question()` (`:2499`), `CONFIRM_CANCEL_HINT` (`:183`), `footer()` (`:2479-2493`) | |
| Key row | `catalogue.rs:2147` (unblock), `WorkspacesTarget` appended at `:3155` / `:3418`, `CATALOGUE.len()` `:3461` | |
| Key named in a sentence | `runs.rs:162` `no_runs_next` (`keys.label`) | |
| Target named in the pane | `runs.rs` tests `the_list_names_a_child_box_target`, `a_child_box_run_names_its_target` | |
| Driven run in a worker test | `crates/htui-worker/tests/it/target_collect.rs` (M2 T5 harness, `FakeTargets`) | |

## Tasks

### T1 — The consent's local tip (foundation)

- **Files**:
  - `crates/htui-store/migrations/0044_run_collect_local_tip.sql` (new; header comment as `0043`'s, "not mirrored");
  - `crates/htui-core/src/model/collect.rs`:
    - `RunCollect.local_tip`;
    - `CollectSettle::NeedsConsent.local_tip` and its `refusal()` hash check;
    - `CollectConsent::asked`;
    - the unit-test `NeedsConsent` literal (~414);
  - `crates/htui-core/src/store/mem.rs`: the `record_prepared` literal (~9275) and `settle_collect` (~9409-9425);
  - `crates/htui-core/src/store/conformance.rs`: `settle_collect_writes_each_outcome_and_clears_consent` (~45728) and
    `request_collect_moves_only_requestable_rows_with_their_consent` (~45408) assert `local_tip`; the
    `CollectSettle::NeedsConsent` literal in `pending_collects_lists_a_parked_run_whose_every_row_is_home` (~45632)
    gains the field. Extend them; add no
    `CASES` entry, so no case-count pin moves;
  - `crates/htui-store/src/pg/write.rs`: `RunCollectRow` (~394), `into_model` (~425), `run_collects` (~11485),
    `settle_collect` (~11657-11688);
  - `crates/htui-store/.sqlx/*` (regenerated);
  - `crates/htui-store/tests/it/migrations.rs` and `tests/it/connect.rs` (the pins above), plus
    `migration_0044_adds_run_collect_local_tip` beside `migration_0043_creates_run_collect` (~10116);
  - `crates/htui-orch/src/target/collect.rs`: the outcome field, set at ~806;
  - `crates/htui-orch/src/engine/target.rs`: `settle_of` (~161-167) and `collect_leased` (~725-733);
  - `crates/htui-orch/src/fake.rs` (~5771);
  - `crates/htui-orch/src/conformance.rs` (`needs_consent`, ~19812);
  - `crates/htui-orch/tests/it/target_collect.rs` (~490, 550-609, 681, 1338);
  - `crates/htui-orch/tests/it/target_ops.rs` (~657);
  - `crates/htui-orch/tests/it/target_run.rs` (a new case).
- **Add**: P1. The M1 outcome sets `local_tip: local.clone()`. Both stores write it on `needs_consent` and clear it on
  every other settle.
- **Tests first**:
  - `collect::tests::asked_answers_only_a_needs_consent_row` (unit): `force` follows `rewritten_from`, and `from` is
    `local_tip`.
  - The extended store cases, on both stores: `local_tip` written on `needs_consent`, cleared by `collected`.
  - `migration_0044_adds_run_collect_local_tip`: the column, and its CHECK refusing a short hash.
  - `target_collect::a_host_executing_path_needs_consent_for_its_tip_and_list` asserts `local_tip`.
  - **`target_run::target_run_a_config_path_over_an_existing_branch_is_consented_from_its_row`.** The gap, end to end:
    - a local `htui/item/<key>` at the base, and the clone commits `.claude/settings.json`;
    - the collect is `needs_consent` with `local_tip == Some(base)` and `rewritten_from == None`;
    - collecting again with `CollectConsent::asked(&row)` makes the run `done`, and the branch moved.
- **Check**:
  - `cargo test -p htui-core --all-features --lib collect`;
  - `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or
    test(/^migrations::/) or test(/^connect::/))'`;
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^target_collect::/) or
    test(/^target_ops::/) or test(/^target_run::/) or test(/^fake_conformance::/))'`;
  - `cargo test -p htui-orch --all-features --lib fake`;
  - clippy (`--all-features --all-targets`, and featureless) and rustfmt on `htui-core`, `htui-store` and
    `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T2 — Waiting's `collect` reason and the `collect` verdict (foundation)

- **Files**:
  - `crates/htui-core/src/model/run.rs`: `RunStep::is_stage`;
  - `crates/htui-core/src/model/waiting.rs`: `WaitingCollect`, `WaitingCandidate.collects`, its production `Self {` in `assemble` (:97) and its 3 test literals
    (:295, :300, :331);
  - `crates/htui-core/src/model/mod.rs`: the export;
  - `crates/htui-orch/src/command.rs` (`collect_enabled`) and `crates/htui-orch/src/lib.rs` (its export);
  - `crates/htui-orch/src/engine/target.rs`: `is_stage` delegates, and `collect_run` calls `collect_enabled`;
  - `crates/htui-worker/src/views.rs`:
    - the variant and `label()`;
    - `waiting()`, `collect_text`, `collect_facts`, `CollectAsk`, `CollectQuestion` and `RunActions.collect`;
    - `verdicts()`, `actions()` and its offline arm;
    - the one `WaitingCandidate {` test literal (`candidate()`, :1549);
    - the exhaustive test match `kind_of` (~2379);
    - `expected_since` (~1640) gains `Collect` with `Gate`;
  - `crates/htui-worker/src/lib.rs` (exports);
  - `crates/htui-worker/tests/it/target_collect.rs`;
  - `crates/htui/src/state_cmd.rs`:
    - `ReasonDoc::Collect`, with its `From` and `label` arms;
    - `EVERY_REASON` becomes 8;
    - `seven_rows` becomes `eight_rows`, with a `collect` row placed after the first two (its caller at :1442 takes
      `take(2)`; that test's snapshot must not move);
    - `reason_doc_covers_every_reason` (:1538) covers the new variant;
    - `answer_online` calls `collect_facts`;
  - `crates/htui/src/snapshots/htui__state_cmd__tests__waiting_online.snap` (moves);
  - `crates/htui/src/store_worker.rs` (`serve_waiting` calls `collect_facts`);
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`: only the test `RunActions {` literal (~3926) gains
    `collect: Err(..)`;
  - `crates/htui-store/tests/it/read_only_pg.rs`: `run_collects` answers on a read-only session;
  - `docs/htui-cli.md`: a `collect` row in the `reason` table (~269-277), and the `step` field's note;
  - `crates/htui/claude-plugin/htui/skills/state/SKILL.md` (:86-94): a `collect` bullet in its reason list (unpinned).
- **Exhaustive matches the variant reaches** (all owned here):
  - `WaitingReason::label` (`views.rs:556-566`);
  - `kind_of` (`views.rs:2379-2387`, test);
  - `ReasonDoc::from` (`state_cmd.rs:836-848`);
  - `ReasonDoc::label` (`state_cmd.rs:852-863`).
  - The `ReasonDoc` enum and `EVERY_REASON` are lists, not matches.
- **Add**: P2, P3, P4, P5, P6.
- **Tests first**:
  - `views` unit tests:
    - `a_parked_collect_stage_is_a_collect_row_not_a_gate_row`;
    - `collect_text_names_each_repo_state` (all seven states, a rewrite, a path with a control character);
    - `a_collect_row_without_facts_reads_the_generic_text`;
    - `a_collect_row_is_since_the_stage_rows_last_change`;
    - `verdicts_collect_refuses_a_local_run_and_a_walking_run` (the `not_driven` / `not_waiting_to_collect`
      sentences);
    - `the_collect_verdict_is_unreachable_offline`.
  - `command` unit: `collect_enabled_is_collect_runs_guard`.
  - `target_collect` (worker integration, MemStore, a driven run parked by `FakeTargets`):
    - `collect_facts_fills_only_runs_parked_at_collect`;
    - `actions_asks_for_each_needs_consent_repo` (questions built by `CollectConsent::asked`);
    - `actions_refuses_a_run_whose_rows_are_all_requested`.
  - `state_cmd::waiting_document_has_one_row_per_reason` over eight rows (the snapshot moves by its `collect` row).
  - `store_worker::tests::serve_waiting_*` unchanged (the demo has no driven run).
- **Check**:
  - `cargo test -p htui-core --all-features --lib waiting`;
  - `cargo test -p htui-orch --all-features --lib command`;
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or
    test(/^target_run::/))'`;
  - `cargo test -p htui-worker --all-features --lib views`;
  - `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^target_collect::/)'`;
  - `cargo test -p htui --all-features --lib state_cmd`;
  - `cargo test -p htui --all-features --lib store_worker`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^waiting::/) or test(/^state_cli_pg::/))'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^read_only_pg::/)'`;
  - `cargo check -p htui --all-features --tests`;
  - clippy (both forms) and rustfmt on `htui-core`, `htui-orch`, `htui-worker`, `htui` and `htui-store`;
  - `bash scripts/gate.sh --only doc`.

### T3 — The run graph names and orders the stages

- **Files**:
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`: `stage_of`, `stage_band`, `step_title`, the sort in `on_runs`,
    and `step_lines` drawing `step_title`;
  - `crates/htui/src/ui/tabs/backlog/detail/runs/execution_graph.rs`: `layers`' key, and `StepNode::new` taking the
    target name;
  - `crates/htui/src/ui/tabs/backlog/detail/snapshots/` (new snapshots).
- **Add**: P7.
- **Tests first**:
  - `execution_graph`:
    - `layers_draw_prepare_first_then_nodes_then_collect_then_capture`;
    - `a_stage_node_reads_its_title`.
  - `runs`:
    - `stage_of_maps_each_reserved_position_to_its_key`, pinned against `CAPTURE_POSITION`, `PREPARE_POSITION`,
      `COLLECT_POSITION` and `STAGE_KEYS`;
    - `a_driven_run_lists_prepare_first_and_collect_last` (insta `the_list_names_the_stages`);
    - `the_flow_names_the_stages` (insta);
    - `a_prepare_without_a_target_name_reads_prepare`;
    - `the_cursor_walks_the_stages_in_drawn_order` (`J`/`K` across prepare, nodes, collect).
- **Check**:
  - `cargo test -p htui --all-features --lib ui::tabs::backlog::detail::runs`;
  - `cargo insta test -p htui --all-features --lib` then `cargo insta pending-snapshots --manifest-path crates/htui/Cargo.toml`
    (none pending but the new ones);
  - clippy and rustfmt on `htui`.

### T4 — The collect key, its confirmation, and the key named

- **Files**:
  - `crates/htui/src/keys/catalogue.rs`: the `Act` variant, its row, the test `ALL` list, `position` (257), and the
    count pin with its tally comment (258);
  - `crates/htui/src/keys/views.rs`: `RUNS_BROWSE`, and a `resolve(RUNS_BROWSE, "b")` assertion beside `:1962`;
  - `docs/htui-keys.md` (`[backlog.runs]`, byte for byte as `--print-keys` prints it);
  - `crates/htui/tests/it/backlog_keys.rs` (~113-116, the `Runs:` line);
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`:
    - `Mode::ConfirmCollect`;
    - `action` (with the act added to `on_key`'s list, ~2024-2036), `modal_key`, `stack`, `question`, `hint_spec`, and
      `footer()` (:2479-2493, an exhaustive `match &self.mode`: `ConfirmCollect { .. }` joins the `Vec::new()` arm);
    - `CONFIRM_COLLECT_HINT` and the collect line (P10);
  - `crates/htui/src/ui/overlay/waiting_list.rs`: the shown text, and `Columns::of` taking `&Keys`;
  - `crates/htui/src/ui/overlay/snapshots/` and `crates/htui/src/ui/tabs/backlog/detail/snapshots/` (new).
- **Add**: P8, P9, P10.
- **Tests first** (runs tests through `assert_refused` / `allowed_emit`-style helpers and the `verdicts` fixture):
  - `b_on_a_local_run_shows_the_not_driven_sentence`;
  - `b_with_nothing_to_confirm_sends_collect_at_once`;
  - `b_over_a_needs_consent_repo_asks_first` (insta `the_collect_question`). `y` sends exactly `ask.consents()`, and
    `n` sends nothing;
  - `the_parked_collect_step_names_its_key`;
  - `a_rebound_collect_key_is_the_one_named` (pane and overlay);
  - `waiting_list::tests::a_collect_row_names_the_collect_key` (insta);
  - the catalogue tests (`every_act_is_listed_and_has_a_row`, `every_act_has_exactly_one_row`);
  - `keys_file::reference_page`;
  - `backlog_keys`.
- **Check**:
  - `cargo test -p htui --all-features --lib keys`;
  - `cargo test -p htui --all-features --lib ui::tabs::backlog::detail::runs`;
  - `cargo test -p htui --all-features --lib ui::overlay::waiting_list`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^keys_file::/) or test(/^backlog_keys::/) or
    test(/^waiting::/))'`;
  - a full `cargo insta test -p htui --all-features` then `cargo insta pending-snapshots --manifest-path crates/htui/Cargo.toml` decides the snapshot set
    (memory note: grepping `.snap` undercounts); accept only the moves the Risks row names;
  - clippy (both forms) and rustfmt on `htui`.

### T5 — HANDOFF notes (orchestrator, at close-out)

These append to the open entries, per `workflow-docs.md`. MOD-132 itself archives as one write-up, since M3 is its
last milestone.

- **MOD-44** (`HANDOFF.md:374`): "**From MOD-132 (2026-11-17, PRD D3, D6):** a driven run prepares and collects
  through the `TargetOps` seam (`crates/htui-orch/src/target/ops.rs`; `ChannelTargets` over a `TargetChannel`,
  `crates/htui-agent/src/target_channel.rs`). This item implements `TargetChannel` for `docker exec -i`. It makes each
  step's worktree inside the clone prepare registers as the container box's checkout (`repo_box_path`; until then a
  driven run's agent steps work on this box, D6), widens `RUNNABLE_KINDS` to `docker`, and passes `targets: Some(..)`
  in production. The project setting `collect_confirm_paths` (extra paths a collect asks consent for) has no settings
  writer yet; add one with the first container run a person can start."
- **MOD-131** (`HANDOFF.md:428`): "**From MOD-132 (2026-11-17, PRD D3, D6):** implement `TargetChannel` for `ssh -T`
  and a docker context, and make each step's worktree inside the clone prepare registers as the target box's checkout
  (until then a driven run's agent steps work on this box, D6). Then widen `RUNNABLE_KINDS` to `ssh` and
  `ssh_docker`. Prepare, the wait at `collect`, the bundle collect, its Waiting row and its key come with the seam."
- **MOD-117** (`HANDOFF.md:915`): "**From MOD-132 (2026-11-17, PRD D2):** a driven run's `prepare` stage
  (`Engine::prepare_stage`, `crates/htui-orch/src/engine/target.rs`) seeds each repo's clone on the target and has
  no components step. This item starts an item's components on the target there, after the seeds and before the
  stage passes, through the same `TargetChannel` (`R-ENT-17`, `R-SEC-5`)."

## Lane

One lane, serial, on `hr/MOD-132`: T1 → T2 → T3 → T4. T2 to T4 share `runs.rs`, and T2 and T4 share the Waiting
surfaces.

- **Verifiers:**
  - T1 (`foundation`), attack:
    - a `local_tip` one store keeps after a `collected` settle;
    - an `asked` consent that M1 still refuses;
    - a migration pin left at 43.
  - T2 (`foundation`), attack:
    - a parked collect row that still reads `gate`;
    - a `collect` verdict `Ok` on a local run;
    - an offline verdict that is not `DATABASE_UNREACHABLE`;
    - a path printed without `display_path`.
- T3 and T4 go to the gate and the reviewer.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A new migration moves count pins | Certain | T1 lists them (`migrations.rs`, `connect.rs`); no table, so `TABLES` and `MIRRORED_TABLES` stay |
| A new `WaitingReason` variant breaks a match in another crate | Certain | T2 owns every match (`views.rs` ×2, `state_cmd.rs` ×2) |
| `NeedsConsent` destructures without `..` break | Certain | T1 lists each site (`model/collect.rs:414`, core `store/conformance.rs` :45408/:45632/:45728, `mem.rs:9412`, `pg/write.rs:11665`, `target_collect.rs`, `target_ops.rs`, `fake.rs`, orch `conformance.rs`, `engine/target.rs`); none in `htui-worker`, `htui` or `htui-mcp` |
| Snapshot moves | Certain | Known: `htui__state_cmd__tests__waiting_online.snap` (T2), `docs/htui-keys.md` and the `backlog_keys` string (T4). New: the T3 and T4 snapshots. Should be untouched: `it__waiting__platform_mixed`, `it__state_cli_pg__waiting_project_htui` and the `waiting_list` `display_key`/`offline` snapshots, whose fixtures have no driven run. A full `cargo insta test -p htui --all-features` decides |
| The position → key mapping is the engine's, not the store's | Low | P7 pins `stage_of` against the constants; the engine is the only writer |
| Waiting's once-a-second read grows | Low | `collect_facts` reads only runs parked at `collect` (none in production until MOD-44/131) |
| Private rustdoc links only fail in the gate | Medium | T1/T2 checks run `gate.sh --only doc` |
| Code dead without `test-support` | Low | featureless clippy in every check |

## Validation

```bash
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-store --all-features
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-worker --all-features
cargo nextest run -p htui --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh   # main thread, once for the lane
```

## Acceptance

- [ ] A parked `collect` row is a `collect` Waiting row with each repo's state; a refusal shows its reason
- [ ] A paths-only consent over an existing branch completes (T1's end-to-end case)
- [ ] `b` (rebindable) collects; a repo needing consent is asked first, naming paths and rewrite; `n` sends nothing
- [ ] The list and the flow read `prepare · <target>` first and `collect branch` after the last node
- [ ] T1–T4 committed, each with its check green; gate green on the lane; reviewer findings applied or deferred
- [ ] T5 notes written at close-out

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| M1 consent binds `from == local`; `NeedsConsent` carries no local tip; `0043` has no such column | TRUE | `target/collect.rs:791-810`, `:250-258`; `0043_run_collect.sql` |
| Every `NeedsConsent` construct/destructure without `..` is in T1's files | DRIFT → amended | core `store/conformance.rs:45632` and `model/collect.rs:414` were unnamed; added. None in worker/htui/mcp |
| `RunCollect {` literals only in `mem.rs:9266`, `pg/write.rs:416` | TRUE | workspace grep |
| Migration count pins at 43 are `migrations.rs` ×6 and `connect.rs` ×3 only; next is `0044` | TRUE | no pin in docs, `.snap`, scripts |
| `migration_0043_creates_run_collect` ~10158 | DRIFT → amended | `:10116` |
| Exhaustive `WaitingReason`/`ReasonDoc` matches: `label`, `kind_of`, `ReasonDoc::from`, `ReasonDoc::label` | TRUE | `views.rs:556`, `:2379`; `state_cmd.rs:836`, `:851`; `expected_since` has `_ =>` |
| `WaitingCandidate {` literals: 5 in waiting.rs, 12 in views.rs | FALSE → amended | 3 test + `assemble` `Self {` in waiting.rs; 1 in views.rs (`:1549`) |
| `RunActions {` literals at views.rs 202/303/382, runs.rs 3926 | TRUE | exactly four |
| `waiting()` production callers: `serve_waiting`, `answer_online` | TRUE | `store_worker.rs:2691`, `state_cmd.rs:210`; test parity caller `state_cli_pg.rs:248` needs no change |
| `actions()` refused block 284-287 | DRIFT → amended | `:290-294` |
| `NotCollecting { why }` | FALSE → amended | variant is `{ run, why }` (`command.rs:782`) |
| Catalogue: unblock :2147, `ALL` end :3155, `WorkspacesTarget => 256`, len 257 | TRUE | `catalogue.rs:2147`, `:3155`, `:3418`, `:3461` |
| `b` free in every `RUNS_BROWSE` layer | TRUE | nine layers; `"b"` defaults only in Settings*/Skills |
| Keys pins: `docs/htui-keys.md` via `keys_file::reference_page`, `backlog_keys.rs:113-116`; no help snapshot lists Runs keys | TRUE | `keys_file.rs:815-833` |
| Stage = exactly a negative position; `STAGE_KEYS[position+4]` | TRUE | `0033_memory_capture.sql:65-70`; `run.rs:1311` |
| `layers` groups by `(position, attempt)`; `RunStepSummary` has no role/key | TRUE | `execution_graph.rs:88-96`; `run.rs:1813` |
| No htui fixture holds a negative-position step | TRUE | src and tests |
| Exhaustive `Mode` matches: action, modal_key, stack, question, hint_spec | FALSE → amended | `footer()` `runs.rs:2479-2493` also exhaustive; added to T4 |
| runs.rs line refs | DRIFT → amended | modal_key :805, question :2499, hint :183, no_runs_next :162 |
| Waiting snapshots exist; fixtures have no driven run | TRUE | demo fixtures `target_id: None` |
| `short_hash`, `display_path` pub; worker `target_collect.rs` harness; `read_only_pg.rs` | TRUE | `lib.rs:52`, `collect.rs:209` |
| `collect_facts<S: WorkerStore>` can call `run_collects` and `repos` | TRUE | `WorkerStore` `worker.rs:483`, `:225`; PgStore and Writer implement it |
| T2–T4 share `runs.rs`, so the lane is serial | TRUE | file-set intersection |
| `cargo insta pending-snapshots -p htui` | FALSE → amended | no `-p` in cargo-insta 1.48; `--manifest-path` |
| Check modules exist; `gate.sh --only doc` valid | TRUE | `tests/it/*`; `gate.sh` STEPS |
