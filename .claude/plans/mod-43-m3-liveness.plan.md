# Plan: MOD-43 M3 — Liveness

**Source PRD**: `.claude/prds/mod-43-remote-dispatch.prd.md`
**Selected Milestone**: 3 — Liveness
**Complexity**: Large
**Status**: complete (2026-11-18, `hr/MOD-43`, `b6d359df`..`5620334c`, R1 `a61fe757`..`1c05e9e4`; gate 9,980/9,980).
Line numbers were read on `789754f0` (M1 landed, **none of M2 landed yet**). Every citation names its symbol too;
the fact-check re-anchors them on M2's last commit.
**Routing**: plan path off the existing PRD. Five code tasks. T1, T2 and T3 are foundations. The lane is serial
(T1 → T2 → T3 → T4 → T5) after M2 closes: T4 edits the `runs.rs` `on_reply` that M2 T3 edits, and T2 renumbers
pins M2 T2 moves. T6 is the orchestrator's close-out text. No `code-architect`: each piece mirrors a shape the tree
has (M1's `box_choices` with its `at`, the `relay_view` display read, the `QueueSetting` app keys, the box beat).

**M3 depends on M2 as its plan specifies** (flagged at each use): migration `0048_run_hints` (M3's is `0048`),
`REFRESHES_PER_RUNS_POLL = 4` (P9), `FrameKind::Hinted` re-reading the runs (P5), and M2's `r` hints on `run` and
`run_step` updates (the lease refresh and the recorder's usage writes wake the pane). If M2 drifts from its plan,
the T2 pin list and P10's refresh cadence move with it; nothing else in M3 reads M2 code.

## Open questions

**Answered by the maintainer, 2026-11-17: (b) `box.executor_seen_at`, as recommended; the proposed windows (quiet 120 s, queued-no-worker 150 s, editable in Settings › Queue) stand.** The options stay here for the record; everything else is settled from the code below (P1..P12).

1. **What "the target box's executor has checked in" reads** (T2, P3). The PRD names `box.last_seen_at`. The code
   says `last_seen_at` is not the executor's: both the TUI's store loop and `htui worker` beat it every 60 s
   **whatever the box's executor** (`htui-worker/src/worker.rs` `beat_once` doc "whatever the box's executor";
   `docs/htui-worker.md:65-66`; `store_worker.rs:3687-3689`), and every TUI connect re-stamps it
   (`pg/mod.rs` `touch_box` doc, `register_box`). So the case `docs/htui-worker.md:254-256` names ("a run queued
   on a worker box with no worker running stays `queued`, and the pane cannot tell you why") is exactly the case
   `last_seen_at` misses: a TUI is open on that box and keeps it fresh while the worker is down. The provisioning
   doc already concedes this ("an `htui` TUI on that host with the same `box.toml` would also count",
   `:883-887`). Options:
   - (a) read `box.last_seen_at` as the PRD says. No new column; *queued, no worker* fires only when **no htui
     process at all** has reached Postgres from that box; the doc's own case stays silent, and the label must say
     `box not seen` rather than `no worker`;
   - (b) add `box.executor_seen_at`, stamped by the same beat **only when the beating process is the box's
     executor** (the TUI's beat on a `tui` box, the worker's on a `worker` box), one `UPDATE`, same statement.
     *queued, no worker* reads it. `last_seen_at` keeps its meaning (the M1 picker and `htui provision` read it).

   **Recommended: (b).** It is one nullable column in the `0048` migration M3 needs anyway (P2), and it is the
   only reading under which the label means what it says. Under (a), T2 drops the column, `touch_box` keeps its
   signature, P3's evidence is `last_seen_at`, and the run line reads `box <host> not seen for …`.

**Settled here, which the maintainer may override** (the PRD's "window defaults" question): *quiet* after
**120 s** without a stored event (one lease TTL), *queued, no worker* after **150 s** without a check-in (two 60 s
beats plus `htui provision`'s 30 s slack). Reasoning in P5.

## Summary

1. **The evidence is read from rows, on the database clock** (T2, T3). `WriteStore::liveness(item)` reads, in one
   repeatable-read transaction, the item's `queued` and `running` runs: each run's lease, the box it waits on (its
   hostname, executor and executor check-in), and each running step's start, newest stored event and deadline
   (from the run's snapshot), then `clock_timestamp()` **after** the rows and the two window settings. It is a
   display read on Memory and Postgres; offline there is none.
2. **A DB-clock stamp for events** (T2). `session_event.at` is "capture time on the executing box"
   (`0001_init.sql:523`), box B's clock, so `now - at` would carry B's skew. Migration `0048` adds
   `session_event.stored_at` with `DEFAULT clock_timestamp()`, set after the column exists, so no row is
   rewritten and no insert changes (probe below). It also adds `box.executor_seen_at` (open question 1).
3. **The labels are a pure function** (T1). `htui_core::model::liveness` maps the evidence, the item's open
   permission requests (already in `RelayView`) and the windows to one label per running step (*working*, *quiet*,
   *waiting on you*, *overdue*, *unknown*) and one per queued run (*queued*, *queued, no worker*), each carrying the
   age of its evidence. Every age is the read's `at` minus a stamp, never this box's clock.
4. **The windows are settings** (T1). Two new `app_setting` keys in `QueueSetting`, edited in **Settings › Queue**
   under `all boxes` with the section's existing keys. No new key binding.
5. **The Runs pane shows them** (T4). The `RelayView` reply carries the liveness read beside the relay view, so the
   pane's refresh stays the same request. A running step gets one line under its rows; a queued run gets one line
   under its header; the flow view's head shows the run's and the cursor step's. Offline every live run reads
   `unknown · offline`.
6. **Proof** (T5). Postgres tests with a second box: a worker box whose worker never checked in reads *queued, no
   worker*; a beat by its executor flips it; a remote step's stored event reads *working*, silence past the window
   reads *quiet*, a lapsed lease reads *unknown*. `docs/htui-worker.md` loses its "cannot tell you why".

## Shared decisions

Every brief carries this section.

- **P1 — the evidence type** (T1), new `crates/htui-core/src/model/liveness.rs`, re-exported from `model/mod.rs`.
  All derive `Debug, Clone, PartialEq, Eq`.

  ```rust
  pub struct LivenessRead {
      /// `clock_timestamp()` read after the rows (Memory: its clock), so no stamp the rows show is later.
      pub at: DateTime<Utc>,
      pub windows: LivenessWindows,
      /// The item's runs with status `queued` or `running`, `(queued_at, id)` order.
      pub runs: Vec<RunEvidence>,
  }
  pub struct LivenessWindows { pub quiet: TimeDelta, pub no_worker: TimeDelta }
  pub struct RunEvidence {
      pub run: RunId,
      pub kind: RunKind,
      pub status: RunStatus,
      /// `run.lease_owner IS NOT NULL`.
      pub lease_held: bool,
      /// `run.lease_expires_at`.
      pub lease_expires_at: Option<DateTime<Utc>>,
      /// `COALESCE(executing_box_id, target_box_id)`: the box the run waits for or runs on.
      pub waits_on: WaitBox,
      /// The run's `running` steps, `(position, attempt, fanout_index)` order; empty unless `running`.
      pub steps: Vec<StepEvidence>,
  }
  pub struct WaitBox {
      pub box_id: BoxId,
      pub hostname: String,
      /// `Executor::of(&box.settings)` (I-1's reading).
      pub executor: Executor,
      /// `box.executor_seen_at` (open question 1 (b)); `None` = never seen.
      pub executor_seen_at: Option<DateTime<Utc>>,
  }
  pub struct StepEvidence {
      pub step: StepId,
      /// `run_step.started_at`: the walk's stamp, on the executing box's clock (P6).
      pub started_at: Option<DateTime<Utc>>,
      /// The newest `session_event.stored_at` among the step's 64 highest `seq`s (P2); `None` = none stored.
      pub last_stored_at: Option<DateTime<Utc>>,
      /// The run snapshot's `phases[position == step.position].deadline_seconds` ([`deadline_of`]).
      pub deadline_seconds: Option<u32>,
      /// `run_step.promoted_at IS NOT NULL`: a chat continues it with no lease (`StepFence::Unleased`).
      pub promoted: bool,
  }
  /// What the Runs pane holds; the `RelayView` reply carries it (P9).
  #[derive(Default)]
  pub enum LiveView { #[default] Unread, Offline, Read(Box<LivenessRead>) }
  ```

  Helpers, all pure: `pub fn deadline_of(snapshot: Option<&Value>, position: i32) -> Option<u32>` (the first
  `phases[]` element whose `position` is the JSON number `position`, its `deadline_seconds` when a JSON integer in
  `u32`; else `None`; the same reading as P4's `jsonb_path_query_first`), and
  `pub fn tool_of(summary: Option<&str>) -> Option<&str>` (the text before the first `": "` of
  `StepPermission::summary`, `"<tool_kind>: <title>"`, `relay.rs` `StepPermission` doc).
- **P2 — migration `0049_liveness_evidence.sql`** (T2), forward-only, header in `0045`'s style:

  ```sql
  ALTER TABLE session_event ADD COLUMN stored_at TIMESTAMPTZ;
  ALTER TABLE session_event ALTER COLUMN stored_at SET DEFAULT clock_timestamp();
  ALTER TABLE box ADD COLUMN executor_seen_at TIMESTAMPTZ;
  COMMENT ON COLUMN session_event.stored_at IS '...when the row reached the server, on its clock (MOD-43 M3)...';
  COMMENT ON COLUMN box.executor_seen_at IS '...last beat by the process that is this box''s executor...';
  ```

  - Two statements for `stored_at` on purpose: a volatile default given in `ADD COLUMN` rewrites the table; set
    afterwards it does not, old rows stay `NULL`, and every later insert is stamped, `append_events`' explicit
    column list included (probe: same `relfilenode`, recorder-shaped insert stamped). So **no** `.sqlx` entry of an
    insert moves and `pg/demo.rs`, the cache tests and `pg_criteria` inserts need no edit.
  - No new table: `TABLES`, `MIRRORED_TABLES` and `it__connection__confirm` stay. The mirror selects named columns
    and does not get either column (liveness is Online-only); no cache migration. `cache_meta.schema_version` moves
    to 48 through `PgStore::schema_version()`.
  - The header says: a headless worker never migrates; old rows read as "no stored event".
- **P3 — the executor check-in** (T2, open question 1 (b)).
  - `PgStore::touch_box(&self, id: BoxId, role: &Executor) -> Result<bool>` (inherent, `pg/mod.rs:730`):

    ```sql
    UPDATE box SET last_seen_at = clock_timestamp(),
           executor_seen_at = CASE WHEN jsonb_typeof(settings) = 'object'
                                    AND COALESCE(settings->'executor', '"tui"'::jsonb) = to_jsonb($2::text)
                                   THEN clock_timestamp() ELSE executor_seen_at END
     WHERE id = $1
    ```

    `$2` is `role.as_str()`. The predicate is `Executor::of`'s reading (missing key → `tui`; JSON `null`, a number,
    a non-object blob, a different case → nothing stamped; probe below). An `Executor::Other` role never matches.
  - Callers: the TUI's `beat_once` (`store_worker.rs:4609`) passes `&Executor::Tui`; the worker's `beat_once`
    (`htui-worker/src/worker.rs:96`) passes `&Executor::Worker`; tests `pg_criteria.rs:2587`, `:2620`,
    `htui/tests/it/provision_pg.rs:124` pass a role.
  - **The TUI beats once at loop start.** `store_worker.rs:3993` becomes `interval(box_heartbeat)` (first tick at
    once) with `Delay`, still guarded by `backend.writable().is_some() && beat.is_none()`. Otherwise a TUI opened on
    a `tui` box after a long gap would read *queued, no worker* for its own queued runs for up to 60 s. The
    `connect.rs:37` doc ("first one period after the loop starts") and `BOX_HEARTBEAT`'s doc move with it.
  - Memory: `State.executor_seen: BTreeMap<BoxId, DateTime<Utc>>` and a `test-support` `MemStore::touch_box(&self,
    id: BoxId, role: &Executor) -> bool` with the same rule over the box row's `settings`. Memory never beats in
    production (`Backend::writable()` is `None`), so the demo reads `never seen` (P10).
- **P4 — `WriteStore::liveness`** (T3). `async fn liveness(&self, item: ItemId) -> Result<LivenessRead>`, declared
  after `box_choices` (`store/traits.rs:3443`). A display read: an unknown item answers `runs: []`, never
  `NotFound`.
  - **Postgres** (`pg/write.rs`, beside `box_choices` `:4713`, its `begin_repeatable_read` shape):
    1. the runs: `FROM run r JOIN box w ON w.id = COALESCE(r.executing_box_id, r.target_box_id) WHERE r.item_id =
       $1 AND r.status IN ('queued','running') ORDER BY r.queued_at, r.id`, with `r.lease_owner IS NOT NULL AS
       "lease_held!"`, `r.lease_expires_at`, `w.hostname`, `w.settings`, `w.executor_seen_at`;
    2. the steps: `FROM run_step s JOIN run r ON r.id = s.run_id WHERE r.item_id = $1 AND r.status = 'running' AND
       s.status = 'running'`, with
       `(SELECT max(t.stored_at) FROM (SELECT e.stored_at FROM session_event e WHERE e.run_step_id = s.id ORDER BY
       e.seq DESC LIMIT 64) t)` (the PK index; 64 rows cover a held `edit_proposal` written after higher `seq`s,
       D77) and `(jsonb_path_query_first(r.graph_snapshot, '$.phases[*] ? (@.position == $p).deadline_seconds ?
       (@.type() == "number")', jsonb_build_object('p', s.position)))::bigint` (lax: a NULL, non-array or
       non-number snapshot answers NULL, never an error; probe below), mapped through `u32::try_from(..).ok()`;
    3. `SELECT clock_timestamp() AS "at!", (SELECT value FROM app_setting WHERE key = $1), (… $2)`, last, so `at`
       is not before any stamp the snapshot shows (`box_choices`' argument).
  - **Memory** (`mem.rs`, beside `box_choices` `:14447`): one read under the lock with `at = self.now()`. The
    stored stamp is a new `State.event_stored: BTreeMap<StepId, DateTime<Utc>>`, set to `now` for each step of
    each batch `append_events` inserted at least one row of (`State::append_events` `mem.rs:2944` gains `now`;
    `MemStore::append_events` `:13025` reads `self.now()` before the lock; every other caller the compiler names
    passes its own `now`). The deadline is `deadline_of(run.graph_snapshot.as_ref(), step.position)`.
  - **Delegates**: `Writer` (`htui-store/src/writer.rs`, beside `box_choices` `:659`), `UsageSpy`
    (`htui-agent/src/conformance.rs`, beside `:929`), `SpyStore` (`htui-agent/tests/it/recorder.rs`, beside `:638`).
    Those three plus `MemStore` and `PgStore` are every `impl WriteStore for` (`git grep 'WriteStore for'`).
    `WorkerStore` does not get it: the worker serves no view.
- **P5 — the windows** (T1). Two `QueueSetting` app keys, appended to the enum and to `APP_KEYS` (3 → 5):
  - `LivenessQuietSeconds => "liveness_quiet_seconds"`: default **120** (`DEFAULT_LEASE_TTL_SECONDS`,
    `recover.rs:30`). Within one lease TTL the lease alone proves the walk is alive; an agent that stored nothing for
    a whole TTL is alive but quiet. Valid: an integer 10..=86 400 (below 10 s the 4 s poll would flap it);
  - `LivenessNoWorkerSeconds => "liveness_no_worker_seconds"`: default **150** (two missed 60 s beats,
    `BOX_HEARTBEAT` `connect.rs:38`, plus the 30 s slack `htui provision` waits, `provision/mod.rs:165`). Valid: an
    integer 90..=86 400 (one beat plus that slack, so a healthy executor never flaps).
  - Sentence: `<key> must be a whole number of seconds from <lo> to 86400, got <value>`.
  - `LivenessWindows::from_app(quiet: Option<&Value>, no_worker: Option<&Value>) -> Self`: a value that passes its
    key's `validate` is used, anything else (absent, invalid) is the default. The store reads the two rows; the pane
    never reads settings.
  - Stored as `app_setting` rows, which `set_queue_setting`'s App branch upserts by key name for any key
    (`pg/write.rs:8548-8600`); `app_setting.key` has no CHECK (`0001_init.sql:557-561`). **No migration row**:
    absent means default, as `scheduler_window` and `min_budget_for_new_attempt` are.
- **P6 — the step label** (T1), `pub fn step_liveness(read: &LivenessRead, run: &RunEvidence, step: &StepEvidence,
  open: &[&StepPermission]) -> Liveness`, first hit wins:
  1. `run.kind == Graph && !step.promoted` and the lease is not live (`!lease_held`, or `lease_expires_at` is `None`
     or `<= at`, the store's own lapsed predicate, `pg/write.rs:9449`) → `Unknown(Why)`:
     `GivenBack { ago: at - expires }` when not held and `expires` is set (a release stamps it,
     `release_lease` `:9699`), `Lapsed { ago: at - expires }` when held, `NoLease` when `expires` is `None`;
  2. `open` non-empty → `WaitingOnYou { count, tool: tool_of(oldest.summary), ago: at - oldest.created_at }`
     (`created_at` is the store's clock, `relay.rs` `StepPermission` doc);
  3. `deadline_seconds` is `Some(d)`, `started_at` is `Some(s)` and `at > s + d` (strict, `gate.rs`
     `deadline_elapsed`) → `Overdue { past: at - (s + d), deadline: d }`. **Display only**: the walk cuts the
     session at its deadline (MOD-37 M4 D1, `engine.rs` `deadline_at`; `gate.rs` `SettleInput::deadline_cut`), so a
     live walk shows this only in the moments before it settles; a dead walk shows *unknown* (rule 1 first);
  4. `last_stored_at` is `Some(t)` and `at - t <= quiet` → `Working { ago: at - t }`;
  5. else `Quiet(Since)`: `LastEvent { ago: at - t }`, else `Started { ago: at - s }` (no stored event yet), else
     `Nothing`.

  Every `ago` is clamped at zero. Every stamp but `started_at` is the server's own (`clock_timestamp()`, the
  `step_permission` default, the lease writes `clock_timestamp() + ttl`), and `at` is read after them, so **no
  age depends on any box's clock**. `started_at` is the walk's stamp (`transition_step` writes the engine's `at`,
  `pg/write.rs:10445`), used only where the walk itself measures from it (rule 3) or as the last resort (rule 5);
  the doc of `Overdue` and `Quiet::Started` says so.
- **P7 — the run label** (T1), `pub fn run_liveness(read: &LivenessRead, run: &RunEvidence) -> Option<RunLiveness>`:
  - `queued`: executor `Other(x)` → `UnknownExecutor { host, executor: x }`; `executor_seen_at` `None` →
    `NoWorker { host, executor, ago: None }`; `at - seen > no_worker` → `NoWorker { ago: Some(..) }`; else
    `Waiting { host, executor, ago }`;
  - `running` with no running step and a graph lease not live (P6 rule 1's test) → `Unknown(Why)`: a walk that died
    between steps is not silent;
  - otherwise `None`.
  - `pub fn labels(view: &LiveView, runs: &[RunSummary], open: &[StepPermission]) -> Labels`, with `Labels {
    steps: BTreeMap<StepId, Liveness>, runs: BTreeMap<RunId, RunLiveness> }`: `Unread` → empty; `Offline` →
    `Unknown(Offline)` for every `running` step of a `running` run in `runs` and `RunLiveness::Offline` for every
    `queued` run; `Read` → P6/P7 over the evidence (ids absent from the evidence get nothing).
- **P8 — the marks and the words** (T4), `kit::label::liveness(&Liveness) -> Mark` and
  `kit::label::run_liveness(&RunLiveness) -> Mark`, exhaustive with no wildcard (the module's rule). Glyph and word
  always together (R-TUI-1); each glyph is one cell (a test pins `cell_width == 1`; swap a glyph that fails):

  | Label | Mark | Tone | Line (fitted to `PANE`, at `INDENT`) |
  |---|---|---|---|
  | working | `◉ working` | Running | `◉ working · event 12 s ago` |
  | quiet | `◎ quiet` | Idle | `◎ quiet · last event 4 min ago` / `· no event in 3 min` / `· no event yet` |
  | waiting on you | `⚠ waiting on you` (the transcript's mark, `chat/transcript.rs:89-93`) | NeedsYou | `⚠ waiting on you · 2 requests · execute · 3 min` |
  | overdue | `⧗ overdue` | NeedsYou | `⧗ overdue · 12 min past its 2 h deadline` |
  | unknown | `? unknown` | NeedsYou (Dim when offline) | `? unknown · lease lapsed 6 min ago` / `· lease given back 2 min ago` / `· no lease held` / `· offline` |
  | queued | `◌ queued` (`run_status`'s) | Idle | `◌ queued · <host> worker seen 20 s ago` |
  | queued, no worker | `⊗ queued, no worker` | NeedsYou | `⊗ queued, no worker · <host> worker not seen for 6 min` / `never seen` / `` <host>'s executor `x` is unknown `` |

  Ages through M1's `run_on::seen_ago` (`run_on.rs:274`, `12 s`, `4 min`, `3 h`, `2 d`; reachable from `runs.rs`, its
  parent); counts through `label::plural`; `<executor>` is `Executor::as_str()`; the tool is `tool_of`'s text as
  stored. The hostname is cut first when a line is too long (`cells::fit` on the host alone, then the line).
- **P9 — the transport** (T4). `StoreReply::RelayView { item, view, live: LiveView }` (`store_worker.rs:2158`).
  - `try_serve`'s arm (`store_worker.rs:3273`): with a writer, `relay_view` then `liveness` (in that order, so every
    `created_at` the view holds is before `at`), `live: Read(..)`; with none, `RelayView::default()` and `live:
    Offline`. A failed `liveness` read is the arm's error, as a failed `relay_view` is.
  - Why not a field of `RelayView` or of `RunSummary`: `relay_view` is also the engine's read (three calls in
    `htui-orch/src/engine.rs`: `:3781` in the walk, `:25636` and `:27013` in its tests), and its conformance cases compare whole views; `RunSummary` is `runs()`, read
    offline from the mirror and by the engine and close-out, and has 47 struct literals (16 `RunSummary`, 31 `RunStepSummary`; `git grep -E '\b<Name> \{'` less declarations and return types). The reply is the one place
    that keeps the pane's refresh at one request and pairs the permission list with the evidence from the same
    moment.
  - The sites that name the variant (owned by T4): `store_worker.rs:3273` (build), `:8570` (test pattern, gains
    `live` and asserts `Offline`), `runs.rs:2499` (`on_reply`), `runs.rs:7221` `relay` and `:7825` `relay_with` (test
    helpers, `live: LiveView::Unread`, so every existing permission and follow-up test keeps its text).
- **P10 — the pane** (T4, `runs.rs`).
  - **State.** `live: LiveView` and `labels: Labels` beside `relay` (`:394`). `relabel(&mut self)` recomputes
    `labels` from `live`, `self.runs` and `relay.permissions`; it runs at the end of `on_runs` and of the
    `RelayView` arm. Rendering only looks labels up: no derivation, no clock read, no I/O on draw (`R-NF-3`).
  - **Ages are as of the read.** They move each time the reply comes back: every 4 s while the item has an active
    run (M2 P9) and on every `Hinted` frame (M2 P5: a lease refresh, a usage write, a status move). The age shown is
    at most one poll behind; rendering with a local clock would make every snapshot time-dependent.
  - **List** (`list_lines_in`, `:2709`): the run label line after the run's header lines and the `WAITING_LINE`;
    the step label line right after `tail_line` (before `note_line`, so it sits with the step's own rows and before
    the permission strip it summarises). The cursor's end counts both.
  - **Flow** (`flow_head`, `:2679`): the run label after the header, the cursor step's label first among its lines.
    No node change (a node has no room; follow-up in T6).
  - **No new key, no new request, no new `StoreRequest`.**
- **P11 — what M3 does not touch.** The queue overlay (`EntryState::Elsewhere` already reads `queued for <host>`;
  a no-worker word there needs the queue read to carry `executor_seen_at` and `at`, a follow-up, T6); the M1 picker's
  `seen <age>` (box-level `last_seen_at`, which stays its truth; showing the executor's check-in there is a
  follow-up, T6); `htui worker` (serves no view); MOD-46's deltas.
- **P12 — Memory and the demo.** `--demo`'s queued `RUN_2` on the demo box (`fixtures.rs:1685-1706`, executor
  default `tui`, never beaten) reads `⊗ queued, no worker · <host> tui never seen`: true of a Memory store, and
  deterministic. Demo `RUN_4` (running) has no step and no lease; it reads `? unknown · no lease held` under its
  header (P7). Any snapshot over Memory with a running step and stored events renders a wall-clock age: such a test
  injects a clock (`MemStore::with_clock`, as `store_worker.rs:6677`) or asserts the label word only.

- **P-FC — fact-check decisions (orchestrator, 2026-11-18; binding, they override task text where they differ).**
  1. **Two lines per label.** The Runs pane leaves 39 cells after the indent, so a liveness label is two lines:
     line 1 `<glyph> <word> · <age>` (e.g. `⊗ no worker · 6 min`, `⚠ waiting on you · 3 min`, `⧗ overdue · 12 min`,
     `· quiet · 2 min`, `? unknown · offline`), line 2 the detail, indented, cut to the width with `…` (`box <host> not
     seen since …` / `never seen`, `2 requests · execute`, `past its 2 h deadline`). Snapshot tests pin both lines at
     the pane's real width (43) and one wide width.
  2. **The deadline read is total.** The SQL deadline lookup accepts only whole numbers in `0..=4294967295` (a filter
     on the JSON/number value); anything else is `None` on both stores, never an error and never rounded. `pg_criteria`
     cases for `1e20`, `1.5` and `-1` pin it; the Memory unit test pins the same three.
  3. **T2's check adds** `test(/^follow_pg::/) or test(/^runs_pg::/)` to its htui nextest filter (the TUI beat now
     writes the box row at loop start in every online store-worker test).
  4. **Upgrades.** T5 also edits `docs/htui-worker.md` "Upgrading": after the database reaches 48, a worker binary
     from before it never stamps `executor_seen_at`, so its box's queued runs read `no worker · never seen` until the
     worker binary is upgraded too.
  5. **Fresh provisioning** reads `never seen` for up to one beat (60 s) after `htui provision` flips the executor:
     accepted, documented in T5's doc edit beside the provisioning text.
  6. **Memory parity.** Memory's `touch_box` stamps `executor_seen_at` by the same rule as Postgres, so a `--demo`
     TUI that is its own box's executor reads its own queued runs as seen once its first beat lands; the demo snapshot
     shows that, not a warning.
  7. `Executor::Other` is never passed to `touch_box` (only `Tui` and `Worker` are); the plan's "never matches"
     sentence is replaced by that statement.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| A display read with the DB clock read last | `pg/write.rs:4705-4791` `box_choices` (`begin_repeatable_read`, `clock_timestamp()` after the rows); `mem.rs:14447` (`self.now()` before the lock) | `at` in the answer, ages are `at - stamp` |
| Read on Memory, Postgres and delegates | `box_choices`: `traits.rs:3443`, `mem.rs:12746`, `:14447`, `pg/write.rs:4713`, `writer.rs:659`, `htui-agent/src/conformance.rs:929`, `htui-agent/tests/it/recorder.rs:638` | one arm each |
| A WriteStore conformance case | `conformance.rs:48234` `box_choices_list_machines_with_executor_age_and_missing_tags`; pins `mem_store.rs:65` and `pg_conformance.rs:93-94`, `:101` (397) | add one case, pins 398 |
| Offline display read | `store_worker.rs:3270-3279` (`RelayView`: empty offline, never `Failed`) | `live: Offline` |
| Queue app key | `QueueSetting::SchedulerWindow` (`queue_settings.rs`), its arms in `settings/queue.rs:852`, `:863`, `:874`, `:919` | label, unit, shown, parse |
| Status marks | `kit/label.rs:75-84`, `:128` `run_status` | exhaustive `match`, glyph + word + tone |
| Extra line under a step | `runs.rs:1916` `note_line`, `:2747-2748` | `Option<Line>` at `INDENT`, fitted |
| Migration pins | M2 T2's list (`migrations.rs` list, ordinal sentence, five count sites; `connect.rs` three), at 47 once M2 lands | 47 → 48 |
| Migration test over a bare schema | M2's `migration_0047_adds_the_hint_triggers` / M1's `migration_0046_…` (`common::bare_db`, `MIGRATOR.run_to`) | over a v47 schema |
| Column check | `migrations.rs:1344-1389` `the_command_run_liveness_columns_exist` (type, nullability, comment) | |
| Box beat tests | `store_worker.rs:7087` `the_box_heartbeat_stamps_last_seen_at_while_online`; `pg_criteria.rs:2560` `touch_box_advances_last_seen_at` | |
| A second box on Postgres | `htui/tests/it/worker_pg.rs:823` `another_box`; M2 T5's `follow_pg.rs` harness | |

## Tasks

### T1 — The vocabulary, the derivation and the window settings (foundation)

- **Files**:
  - `crates/htui-core/src/model/liveness.rs` (new): P1 types, `deadline_of`, `tool_of`, `LivenessWindows::from_app`,
    `DEFAULT_QUIET_SECONDS = 120`, `DEFAULT_NO_WORKER_SECONDS = 150`, `Liveness`, `Why`, `Since`, `RunLiveness`,
    `Labels`, `step_liveness`, `run_liveness`, `labels` (P6, P7), with unit tests;
  - `crates/htui-core/src/model/mod.rs`: `mod liveness;` and exports;
  - `crates/htui-core/src/model/queue_settings.rs`: the two variants, `APP_KEYS: [Self; 5]`, `validate` arms, doc,
    tests (`queue_setting_texts_are_the_stored_keys` lists five app keys);
  - `crates/htui/src/ui/tabs/settings/queue.rs`: `label` (`quiet after`, `no worker after`), `unit` (`seconds`),
    `parse` (a `u64`, `WHOLE_NUMBER` on anything else), `shown` (an unset key reads `120 s (default)` / `150 s
    (default)`, its arms **before** the `(Target::App(_), None)` catch-all at `:888`; a set one `<n> s`), `typed`,
    `LABEL_WIDTH` 14 → 15 (`no worker after`), the module doc, the `the_prefill_parses_back_to_what_is_stored` rows;
  - `crates/htui/src/queue_settings.rs:30`: "always three entries" → five;
  - `crates/htui/tests/it/queue_settings.rs:159-167`: the doc's "three"; the assertion follows `APP_KEYS`;
  - snapshots `crates/htui/tests/it/snapshots/it__queue_settings__*.snap` (two new rows, one wider label column).
- **Exhaustive matches reached** (owned here): `QueueSetting` in `settings/queue.rs` `label`, `unit`, `parse`, and
  `validate`; `QueueTarget::keys` (`traits.rs:5679`) takes the longer array unchanged.
- **Add**: P1, P5, P6, P7.
- **Tests first** (`liveness::tests`, explicit instants, no clock):
  - each P6 rule, and the order (a lapsed lease beats an open request, an open request beats overdue, overdue beats
    working);
  - boundaries: `at - t == quiet` is working, one second more is quiet; `lease_expires_at == at` is unknown;
    `at == s + d` is not overdue, one second more is; `at - seen == no_worker` is waiting, one more is no worker;
  - a chat run and a promoted step skip the lease rule; a released lease reads `GivenBack`;
  - every age is non-negative even when a stamp is after `at` (clamped);
  - `labels`: `Unread` is empty; `Offline` labels every running step and queued run of the given runs and nothing
    else; `Read` ignores ids absent from the evidence;
  - `deadline_of` and `tool_of` over well-formed, missing, non-number and non-array input;
  - `from_app`: absent, out-of-range and non-integer values fall back; in-range values are used;
  - `queue_settings`: both validators' bounds and sentences.
- **Check**:
  - `cargo test -p htui-core --all-features --lib -- model::liveness model::queue_settings`;
  - `cargo test -p htui --all-features --lib -- ui::tabs::settings::queue`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^queue_settings::/)'`, then
    `cargo insta pending-snapshots --manifest-path crates/htui/Cargo.toml` (only `it__queue_settings__*` move);
  - `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'` and
    `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'` (queue cases);
  - clippy (`--all-features --all-targets`, and featureless) and rustfmt on `htui-core`, `htui`;
  - `bash scripts/gate.sh --only doc`.

### T2 — Migration 0048 and the executor check-in (foundation)

- **Files**:
  - `crates/htui-store/migrations/0049_liveness_evidence.sql` (new): P2;
  - `crates/htui-store/src/pg/mod.rs`: `touch_box(id, role)` (P3), its doc ("Nothing reads `last_seen_at` yet"
    goes; it says what reads `executor_seen_at`);
  - `crates/htui-store/src/connect.rs`: the `:37` doc and `BOX_HEARTBEAT`'s;
  - `crates/htui-store/.sqlx/*`: the new `touch_box` entry, prepared against a migrated scratch database (memory
    note), never the empty compose `htui` database; the old entry removed;
  - `crates/htui/src/store_worker.rs`: `beat_once` passes `&Executor::Tui`; the ticker at `:3993` fires at once
    (P3); its doc at `:3687-3689`; the test at `:7087` also asserts `executor_seen_at` is stamped on a `tui` box and
    not on a `worker` box;
  - `crates/htui-worker/src/worker.rs`: `beat_once` passes `&Executor::Worker`; its doc;
  - `crates/htui-core/src/store/mem.rs`: `State.executor_seen`, the `test-support` `MemStore::touch_box` (P3), a
    unit test;
  - `crates/htui-store/tests/it/migrations.rs`:
    - every M2 pin at 47 moves to 48 ("forty-seven" → "forty-eight", "through MOD-43 M2's 0048_run_hints.sql"
      → "through MOD-43 M3's 0049_liveness_evidence.sql"). The sites on HEAD `79570a64` (from `307ce394`'s diff,
      re-grepped): the version list `:152-153` (`…, 46,` / `47` gains `, 48`), the ordinal sentence `:175-176`
      (gains "and MOD-43 M3's 0049_liveness_evidence.sql"), and five count sites: `:4625-4626`
      (`MigrationState::Pending(47)`), `:4726-4727` (`Pending(47)`), `:4735-4736` and `:4758-4759`
      (`HeadlessError::MigrationsPending(47)`), `:4910-4911` (bare `47,` and its sentence). Leave M2's own
      `run_to(46)`/`run_to(47)` in `migration_0047_adds_the_hint_triggers` (`:10781`, `:10801`) and `hints.rs`'
      `0048_run_hints.sql` doc mentions;
    - new `migration_0048_adds_the_liveness_columns` (`bare_db`, `run_to(47)`, then 48): both columns
      `timestamp with time zone`, nullable, commented; `session_event.stored_at`'s default is `clock_timestamp()`
      (`pg_attrdef`); a row inserted before 48 stays `NULL` and one inserted after, through `append_events`, is
      stamped; `relfilenode` of `session_event` is unchanged across the migration;
  - `crates/htui-store/tests/it/connect.rs`: its three pins, the same move: `:140-141` (`Pending(47)`),
    `:155-157` (`pending, 47,` and its two sentences), `:241-243` (`Pending(47)`);
  - `crates/htui-store/tests/it/pg_criteria.rs`: `:2587`, `:2620` pass a role; `touch_box_advances_last_seen_at`
    (`:2556-2607`) compares `to_jsonb(b) - 'last_seen_at' - 'updated_at'` whole before and after a beat
    (`:2567`), and its box is `{}` (a `tui` box), so a `Tui` beat now moves `executor_seen_at` too: the projection
    also drops `executor_seen_at` and its doc says the beat moves three columns (fact-check); new
    `touch_box_stamps_the_executor_only_for_its_own_role` (a `{}` box: `Tui` stamps, `Worker` does not; a
    `{"executor":"worker"}` box the reverse; `{"executor":null}`, `{"executor":7}`, `[]` never; `last_seen_at`
    always moves);
  - `crates/htui/tests/it/provision_pg.rs:124`: passes `&Executor::Worker`.
- **Add**: P2, P3.
- **Tests first**: the migration test, the `pg_criteria` test, the Memory unit test, the store loop test.
- **Check**:
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^migrations::/) or test(/^connect::/)
    or test(/^pg_criteria::/) or test(/^cache::/))'`;
  - `cargo test -p htui-core --all-features --lib store::mem`;
  - `cargo test -p htui --all-features --lib store_worker::`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^provision_pg::/) or test(/^worker_pg::/))'`;
  - `cargo test -p htui-worker --all-features --lib`;
  - clippy (both forms) and rustfmt on `htui-store`, `htui-core`, `htui`, `htui-worker`.

### T3 — `WriteStore::liveness` on every backend (foundation)

- **Files**:
  - `crates/htui-core/src/store/traits.rs`: the method (P4) after `box_choices`, its doc;
  - `crates/htui-core/src/store/mem.rs`: `State.event_stored`, `State::append_events(.., now)` and its callers,
    `State::liveness`, the `MemStore` arm, unit tests;
  - `crates/htui-core/src/store/conformance.rs`: case `liveness_reads_leases_stored_events_deadlines_and_windows`,
    appended to `CASES` (`:163`) and the runner, and the doc tally;
  - `crates/htui-core/tests/it/mem_store.rs:65`: 397 → 398, the message gains "and MOD-43 M3's liveness read";
  - `crates/htui-store/tests/it/pg_conformance.rs:93-94`, `:101`: the same;
  - `crates/htui-store/src/pg/write.rs`: the `PgStore` arm (P4's three statements, `query!`);
  - `crates/htui-store/.sqlx/*`: its entries (migrated scratch database);
  - `crates/htui-store/src/writer.rs`: the `Writer` arm;
  - `crates/htui-agent/src/conformance.rs`: `UsageSpy` delegates;
  - `crates/htui-agent/tests/it/recorder.rs`: `SpyStore` delegates;
  - `crates/htui-store/tests/it/pg_criteria.rs`: `liveness_reads_another_boxs_check_in_and_a_remote_steps_stored_event`.
- **Add**: P4.
- **Tests first**:
  - the conformance case (generic, so no beat): an item with a queued run and a running run with a running step.
    The queued run's box is the store's own with `executor_seen_at: None`; the running run took a lease by
    `claim_run`/`take_lease` and `lease_held` is true with `lease_expires_at > at`; after one `append_events` the
    step's `last_stored_at` is `Some` and `<= at`; the deadline is the snapshot's (`NewRun` with a phase deadline of
    600); `set_queue_setting(App, LivenessQuietSeconds, 30)` makes `windows.quiet` 30 s and the other window its
    default; a finished run is absent; an unknown item answers `runs: []`;
  - Memory units: `event_stored` moves only for a batch that inserted a row (a full replay leaves it); `liveness`
    after `MemStore::touch_box(.., &Executor::Tui)` shows the stamp;
  - the `pg_criteria` test: a second registered box (its `settings` `{"executor":"worker"}`), `touch_box` by it with
    `Worker`, a run queued for it reads that stamp; a step's newest stored event outranks a later-`seq` row inserted
    with no `stored_at` (`NULL` by SQL) only within the 64-row window; a snapshot with `"phases":"oops"` reads no
    deadline instead of failing.
- **Check**:
  - `cargo test -p htui-core --all-features --lib -- store::mem`;
  - `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or
    test(/^pg_criteria::/))'`;
  - `cargo test -p htui-agent --all-features --lib conformance` and
    `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'`;
  - `cargo check --workspace --all-features --tests`;
  - clippy (both forms) and rustfmt on `htui-core`, `htui-store`, `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T4 — The reply carries the evidence; the Runs pane draws the labels

- **Files**:
  - `crates/htui/src/store_worker.rs`: `StoreReply::RelayView.live` and its doc; the `try_serve` arm (P9); the test
    at `:8570` (offline answers `live: Offline`); a new test over `Started::detached(Backend::Memory(..))` that a
    `RelayView` request answers `Read` with the demo's `RUN_2`;
  - `crates/htui/src/ui/kit/label.rs`: `liveness`, `run_liveness` (P8), a test that every glyph is one cell and
    every word is distinct;
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`: `live`, `labels`, `relabel`, the `RelayView` arm, the list
    and flow lines (P10), the line builders, the module doc (a paragraph after MOD-42's: what each label means and
    that ages are as of the last read); helpers `relay`/`relay_with` gain `live: LiveView::Unread`; unit tests;
  - snapshots: new `runs` snapshots, and whatever the full insta run moves (expected: Memory-backed backlog snapshots
    showing `FEAT-3` or `FEAT-1`'s runs, P12).
- **Exhaustive matches reached** (owned here): none; the `StoreReply::RelayView` sites are the five P9 lists.
- **Add**: P8, P9, P10, P12.
- **Tests first** (`runs` unit tests, the `a_run_stream_frame_re_reads_the_runs` shape; a `RelayView` reply built
  with `live: Read(..)` from explicit evidence, so no clock):
  - `a_running_step_shows_its_liveness_line` for each of the five step labels, with the text pinned;
  - `a_queued_run_shows_no_worker_with_its_box_and_age`, and `…_never_seen`, and `…_unknown_executor`;
  - `waiting_on_you_counts_the_steps_open_requests_and_names_the_tool` (two requests, the oldest's tool and age);
  - `offline_every_live_run_reads_unknown`;
  - `an_unread_view_draws_no_liveness` (every existing helper-built test keeps its text);
  - `the_cursor_end_counts_the_liveness_line` (the scroll keeps it in view);
  - `the_flow_head_shows_the_run_and_cursor_step_labels`;
  - `a_runs_reply_relabels_from_the_last_view` (a step that left `running` loses its line before the next view);
  - `the_liveness_lines_fit_the_pane` (a 64-char hostname is cut, the glyph and word stay);
  - insta snapshots: `runs_liveness_list` (one run per label, fixed evidence) and `runs_liveness_offline`.
- **Check**:
  - `cargo test -p htui --all-features --lib -- ui::tabs::backlog ui::kit::label store_worker::`;
  - a full `cargo insta test -p htui --all-features`, then
    `cargo insta pending-snapshots --manifest-path crates/htui/Cargo.toml`; read every moved snapshot (memory note:
    grepping `.snap` undercounts);
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^backlog::/) or test(/^backlog_runs::/) or
    test(/^runs_pg::/))'`;
  - clippy (both forms) and rustfmt on `htui`.

### T5 — End-to-end on Postgres, and the worker doc

- **Files**:
  - `crates/htui/tests/it/liveness_pg.rs` (new) and `mod liveness_pg;` in `crates/htui/tests/it/main.rs`;
  - `docs/htui-worker.md`:
    - `:65-66` ("Marks the box as seen … whatever the executor"): the beat also records the executor's own check-in
      when the worker is the box's executor, which the Runs pane reads;
    - `:85-88` ("No liveness yet (MOD-43 M3)"): the bullet goes from "What it does not do yet"; a new subsection
      after "Sending a run to another box", **Is it working?**, lists each label, what it reads, its window setting
      (Settings › Queue, `quiet after`, `no worker after`, defaults 120 s and 150 s) and that ages are the
      database's clock as of the pane's last read;
    - `:254-256` (as M2 T5 left it): "the pane cannot tell you why (MOD-43 M3)" becomes a pointer to that
      subsection: the run reads `queued, no worker` with the box and how long since its executor checked in;
    - the provisioning section (`:860-887`) is unchanged: `htui provision` still reads `last_seen_at`.
- **Harness**: a demo database, `mock_keyring`, the store worker over `Started::detached(Backend::Online { pg: A,
  cache })` (M2 T5's shape); box B is a second registered `PgStore` (`worker_pg.rs:823` `another_box`, copied); B's
  run is set up by SQL as M2 T5 does, with `lease_expires_at = now() + 1 h` (M2 P-FC 3) so A never adopts it. The
  window settings are set through `set_queue_setting` to short values (`quiet` 10 s is the floor; a test waits on
  the read's `at`, never on a sleep longer than the window plus 5 s).
- **Tests first**:
  - `a_run_queued_for_a_silent_worker_box_reads_no_worker`: B is `worker`, never beaten → `NoWorker { ago: None }`;
    B's `touch_box(.., Worker)` → `Waiting` on the next `RelayView` reply; B's `touch_box(.., Tui)` alone does not
    flip it (the open question 1 case);
  - `a_remote_steps_stored_event_reads_working_then_quiet`: B appends under its lease → `Working`; with `quiet = 10 s`
    and no append, a read after 11 s on the server clock is `Quiet(LastEvent)`;
  - `a_lapsed_lease_reads_unknown`: `lease_expires_at` set to `now() - 30 s` by SQL → `Unknown(Lapsed)` about 30 s;
  - `an_open_request_reads_waiting_on_you`: B opens a permission with its owner → `WaitingOnYou { count: 1, .. }`;
  - `ages_ignore_the_executing_boxs_clock`: B appends events whose `at` is a year ahead → the label's age is the
    server's (`Working`, a few seconds).
- **Check**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^liveness_pg::/)'`;
  - clippy (both forms) and rustfmt on `htui`.

### T6 — HANDOFF notes (orchestrator, at close-out)

Append to the open entries, per `workflow-docs.md`, or archive MOD-43 if M3 closes it.

- **MOD-43**: `**M3 landed (<hashes>)**`: migration `0049_liveness_evidence` (`session_event.stored_at`,
  `box.executor_seen_at`), `WriteStore::liveness` (`CASES` 398), the labels, Settings › Queue `quiet after` 120 s /
  `no worker after` 150 s.
- **New item (follow-up)**: the queue overlay's `Elsewhere` row and the M1 picker read `executor_seen_at` (P11); the
  flow view's nodes show the label.
- **MOD-46**: `stored_at` exists; a delta hint could carry it.

## Lane

T1 → T2 → T3 → T4 → T5, serial on `hr/MOD-43` after M2 closes.

- T3 needs T1 (types, `from_app`) and T2 (the columns, `MemStore::touch_box`). T4 needs T1 and T3. T5 needs all.
- T1 touches no file of T2; it could run beside T2 in a worktree, but both edit `mem.rs`-adjacent tests and the
  tree is shared (memory note: ~10 GB per worktree), so the default is serial.
- **Verifiers:**
  - T1 (`foundation`), attack: a rule order that lets *working* hide a lapsed lease; an inclusive/exclusive boundary
    flipped against the store's own predicates; a chat run read as *unknown*; a negative age; a validator bound
    below the beat; a `shown` arm placed after the catch-all;
  - T2 (`foundation`), attack: a default given in `ADD COLUMN` (a rewrite); a stamp predicate that disagrees with
    `Executor::of` on `null`, a number or a missing key; a pin left at 47 (or M2's own `run_to(47)` moved); the TUI
    beat still delayed one period;
  - T3 (`foundation`), attack: `at` read before the rows; the deadline re-resolved from settings instead of the
    snapshot; a Memory stamp that moves on a fully conflicting replay; a `NotFound` for an unknown item; an
    implementor left out (the compiler catches it).
- T4 and T5 go to the gate and the reviewer.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| `last_seen_at` stays fresh while the worker is down (a TUI open on the box) | Certain under (a) | Open question 1 (b): `executor_seen_at` |
| Clock skew of the executing box distorts ages | Medium | `stored_at`, permissions, leases and check-ins are server stamps and `at` is read after them (P6); only *overdue* and *quiet · no event in* read the walk's `started_at`, documented |
| `ALTER TABLE session_event` locks or rewrites the biggest table | Low | Nullable column, default set in a second statement: catalog-only (probe); T2's test pins `relfilenode` |
| The 64-row window misses a stored row older than 64 `seq`s back | Low | Evidence is then a little older than it is; *quiet* early, never *working* late |
| A label reads stale between reads | Certain | Ages are "as of the read"; the read repeats every 4 s and on every hint (M2); the doc says so |
| A walk between steps has no running step | Medium | P7's run-level *unknown* for a lapsed lease |
| *quiet* on a slow model's long silence | Medium | The window is a setting; the label is *quiet*, not *stuck*; it shows its age (ANA-27 risk row) |
| A TUI's first minute on a `tui` box reads its own queued runs as *no worker* | Low | The TUI beats at loop start (P3) |
| Memory snapshots with running steps go time-dependent | Medium | P12: inject a clock or assert the word; the demo's labels have no age |
| M2 drift (pins, `runs.rs`, `store_worker.rs`, the doc) | Certain | Serial after M2; pins found by `git grep` after it lands; briefs cite symbols |
| Featureless dead code (`MemStore::touch_box` is test-support) | Low | featureless clippy in every check |
| Private rustdoc links | Medium | `gate.sh --only doc` in T1 and T3 |

## Validation

```bash
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-store --all-features
cargo nextest run -p htui-worker --all-features
cargo nextest run -p htui-agent --all-features
cargo nextest run -p htui --all-features
cargo clippy --workspace --all-features --all-targets -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh   # main thread, once for the lane
```

## Acceptance

- [ ] Each running step of a live run in the Runs pane reads one of *working*, *quiet*, *waiting on you* (count and
      tool), *overdue*, *unknown*, with the age of its evidence; each queued run reads *queued* or *queued, no
      worker* naming its box and how long since its executor checked in (or *never seen*)
- [ ] Every age is the database clock minus a server stamp, except the two documented `started_at` cases; a box
      whose clock is a year off changes no label (T5)
- [ ] The labels are a pure function of rows read at request time (`liveness::step_liveness`, `run_liveness`), never
      reported by an agent; *unknown* is a label, and offline every live run reads it
- [ ] `quiet after` (120 s) and `no worker after` (150 s) are edited in Settings › Queue and read by the store
- [ ] `0048` adds `session_event.stored_at` (no rewrite) and `box.executor_seen_at`, stamped only by the box's
      executor's beat; `WriteStore::liveness` answers alike on Memory and Postgres (`CASES` 398)
- [ ] No new key, request or UI-thread read (`R-NF-3`); the pane's refresh is the same requests as before
- [ ] `docs/htui-worker.md` no longer says the pane cannot tell you why
- [ ] T1–T5 committed, each with its check green; gate green on the lane; reviewer findings applied or deferred
- [ ] T6 notes written at close-out

## Verified claims

Read on `789754f0`; no cargo run (M2's lane holds `target/`). Postgres probe in a scratch database on
`localhost:5439` (PG 18.7), dropped afterwards.

| Claim | Verdict | Evidence |
|---|---|---|
| `RunSummary`/`RunStepSummary` carry no lease fields or event times | TRUE | `htui-core/src/model/run.rs:1908-2033` |
| Lease columns `run.lease_box_id/lease_owner/lease_expires_at` | TRUE | `0003_orchestration.sql:41-43` |
| `app_setting` rows `step_deadline_seconds` 7200, `lease_ttl_seconds` 120, `lease_refresh_seconds` 60; effective refresh 40 s | TRUE | `0003:131-136`; `recover.rs:23-74` `LeaseTimes::from_app` (refresh ≤ ttl/3) |
| `LeaseTimes` lives in `htui-orch`, not reachable from `htui-core` | TRUE | `recover.rs:44`; T1 restates the 120 default by citing `DEFAULT_LEASE_TTL_SECONDS` |
| A lapsed lease is `lease_expires_at <= clock_timestamp()`; a release clears the owner and stamps the expiry | TRUE | `pg/write.rs:9449` (`adopt_runs`), `:9697-9701` `release_lease` |
| Adoption is only by the executing box itself | TRUE | `adopt_runs` `WHERE executing_box_id = $1` (`pg/write.rs:9445`) |
| Chat runs and promoted steps carry no lease | TRUE | `traits.rs:5409-5418` `StepFence::Unleased` doc |
| `session_event.at` is the executing box's capture time, written as given | TRUE | `0001_init.sql:523` comment; `pg/write.rs:3589-3592` inserts `e.at` from the batch |
| `run_step.started_at` is the engine's `at`, not the server's | TRUE | `pg/write.rs:10445-10446` (`COALESCE(started_at, $4)`) |
| The walk measures its deadline from `started_at`, strictly, and cuts the session there | TRUE | `gate.rs:226-235`, `:328-337` `deadline_elapsed`; `engine.rs:6966-6994` `remaining`/`deadline_at` (MOD-37 M4 D1) |
| The resolved deadline is in the run snapshot per phase | TRUE | `graph.rs:2297-2307` `snapshot_phase`; `model/run.rs:1196-1198`, `:771-772` (`phases`) |
| `step_permission.created_at` is the store's clock; `summary` is `"<tool_kind>: <title>"` | TRUE | `model/relay.rs` `StepPermission` (`:93-94`, `:106-107`) |
| `RelayView` lists only requests whose owner holds a live lease | TRUE | `pg/relay.rs:672-673`; `mem.rs:11754-11765` |
| `relay_view` is a `WriteStore` display read, empty offline | TRUE | `traits.rs:2810`; `store_worker.rs:3270-3279` |
| `relay_view` is also read by the engine | TRUE | `git grep 'relay_view'`: 3 calls in `htui-orch/src/engine.rs` (`:3781`; tests `:25636`, `:27013`) |
| The Runs pane asks `RunActions`, `RelayView` (and `ToolCalls` in flow) after every `Runs` reply | TRUE | `runs.rs:729-768` `on_runs` |
| `StoreReply::RelayView` is named at five sites | TRUE | `store_worker.rs:3273`, `:8570`; `runs.rs:2499`, `:7221`, `:7825` |
| `box.last_seen_at` is beaten by both the TUI and the worker, whatever the executor; the TUI's first beat is one period out | TRUE | `store_worker.rs:3687-3689`, `:3993`, `:4508-4513`, `:4609-4618`; `htui-worker/src/worker.rs:24-38`, `:93-103`; `connect.rs:37-38` |
| The TUI beats only on an Online backend; Memory never | TRUE | `store_worker.rs:4511` (`backend.writable().is_some()`); `backend.rs:139-144` |
| `touch_box` is inherent on `PgStore`, five callers | TRUE | `pg/mod.rs:730`; `store_worker.rs:4611`, `worker.rs:98`, `pg_criteria.rs:2587`, `:2620`, `provision_pg.rs:124` |
| `htui provision` and the M1 picker read `last_seen_at` | TRUE | `docs/htui-worker.md:860-887`; `model/box_.rs:168-191` `BoxChoices`/`BoxChoice` |
| `Executor::of`: missing key → `tui`; non-string or non-object → `Other` | TRUE | `model/box_.rs:300-318` |
| The executor-stamp SQL agrees with `Executor::of` | TRUE | probe: `{}` and `{"executor":"tui"}` stamp for `tui`; `{"executor":"worker"}` for `worker`; `null`, `7`, `[]`, `"Worker"` never |
| A volatile default set after `ADD COLUMN` rewrites nothing and stamps new inserts | TRUE | probe: `relfilenode` unchanged, 5 old rows `NULL`, a `jsonb_to_recordset` insert with an explicit column list stamped |
| `jsonb_path_query_first` reads the deadline and answers NULL for a NULL, non-array or non-number snapshot | TRUE | probe: `7200`; NULL for `NULL`, `"phases":"oops"`, `"deadline_seconds":"x"` with the number filter |
| `box_choices` reads `clock_timestamp()` after the rows; Memory uses its own clock | TRUE | `pg/write.rs:4705-4791`; `mem.rs:14447-14451` |
| `WriteStore` implementors are `MemStore`, `PgStore`, `Writer`, `UsageSpy`, `SpyStore` | TRUE | `git grep 'WriteStore for'`: `mem.rs:12999`, `pg/write.rs:3144`, `writer.rs:408`, `htui-agent/src/conformance.rs:798`, `recorder.rs:487` |
| `CASES` is 397, pinned twice | TRUE | `mem_store.rs:65`; `pg_conformance.rs:93-94`, `:101` |
| `QueueSetting` app keys are upserted by name; `app_setting.key` has no CHECK | TRUE | `pg/write.rs:8548-8600`; `0001_init.sql:557-561` |
| `QueueSetting` is matched exhaustively in `settings/queue.rs` three times; `shown` has an app catch-all | TRUE | `queue.rs:852`, `:863`, `:919`; `:888` |
| `APP_KEYS` length is pinned in docs and one test | TRUE | `htui/src/queue_settings.rs:30`, `:143`; `htui/tests/it/queue_settings.rs:159-167` |
| Settings › Queue snapshots exist | TRUE | `crates/htui/tests/it/snapshots/it__queue_settings__{demo,demo_80,editing,invalid,offline,changed_elsewhere}.snap` |
| Marks are exhaustive glyph+word+tone; `⚠ waiting on you` is the transcript's mark | TRUE | `kit/label.rs:20-84`, `:128-139`; `chat/transcript.rs:89-93` |
| `seen_ago` is reachable from `runs.rs` | TRUE | `run_on.rs:274` `pub(super)`; `runs.rs:64` `mod run_on;` |
| The demo has a queued run on the demo box and a running run with no step or lease | TRUE | `fixtures.rs:1629-1767` (`RUN_2`, `RUN_4`, `lease_expires_at: None`) |
| The Runs poll covers queued, running and awaiting runs | TRUE | `runs.rs:2379-2383` `has_active_run`; `backlog/mod.rs:635-653` |
| No `executor_seen_at` or `stored_at` exists; next migration after M2 is 0048 | TRUE (on `789754f0`, M2 not landed) | `ls crates/htui-store/migrations` ends at `0046`; M2 plan P1 takes `0047` |
| CONCEPTS invariants touched | TRUE (none moves) | `CONCEPTS.md:22-38`: Postgres holds the evidence; offline stays read-only; the cache gets no column |

### Could not verify (M2 mid-change)

- The `0047` pin sites T2 moves to 48 (M2 T2 lists them on `0b0acacf`; their final lines are M2's).
- Line numbers in `runs.rs` (`on_reply`, `list_lines_in`, `flow_head`, the helpers) and `store_worker.rs`
  (`try_serve`'s `RelayView` arm, the beat ticker, `beat_once`, tests) after M2 T3/T4 edit both files.
- `REFRESHES_PER_RUNS_POLL = 4` and `FrameKind::Hinted` re-reading the runs (M2 P5, P9), which P10's cadence assumes.
- `docs/htui-worker.md` line numbers after M2 T5 rewrites `:216-219`, `:260`, `:355-356`, `:499`.
- That M2 adds no exhaustive match on `StoreReply` and does not change `RelayView` (its plan says so).

## Verified claims — fact-check (2026-11-18, independent)

Read on `79570a64` (M2 landed: `0048_run_hints`, `step_tail`, hint frames, the 4 s poll, the listener and
followers). No cargo run (the gate held `target/`). Postgres probes in a scratch database `fc_m3` on
`localhost:5439` (PG 18.7), dropped afterwards. Citations above are re-anchored to HEAD in place; the table
`## Verified claims` keeps its verdicts at the new lines. 40 claims: 34 TRUE, 6 **FALSE**.

| Claim | Verdict | Evidence |
|---|---|---|
| M2 took `0047`; M3's migration is `0048` | TRUE | `ls crates/htui-store/migrations` ends at `0048_run_hints.sql` |
| The pins M3 moves 47 → 48: `migrations.rs` list `:152-153`, sentence `:175-176`, counts `:4625`, `:4726`, `:4735`, `:4758`, `:4910`; `connect.rs` `:140`, `:155`, `:241` | TRUE | `git show 307ce394` (46 → 47 at exactly these); `git grep` at HEAD finds no other 47 pin (T2 amended to list them) |
| `CASES` is 397, pinned at `mem_store.rs:65`, `pg_conformance.rs:93`, `:94`, `:101`; `READ_CASES` 16 (M2 moved 15 → 16), M3 adds none | TRUE | `git grep -n '\b397\b'`; `mem_store.rs:148-149`; `git show a7127e37 -- crates/htui-core/tests/it/mem_store.rs` |
| `impl WriteStore for` is exactly `MemStore`, `PgStore`, `Writer`, `UsageSpy`, `SpyStore` | TRUE | `mem.rs:12999`, `pg/write.rs:3144`, `writer.rs:408`, `htui-agent/src/conformance.rs:798`, `recorder.rs:487`; `Backend` has none (`backend.rs:6`); `vector_sync.rs:1604` `Unlisted` is `ReadStore` only; `persona_import.rs:161` is a blanket `CreatePersona` |
| `touch_box` has five call sites plus its definition | TRUE | `pg/mod.rs:730`; `store_worker.rs:4611`, `htui-worker/src/worker.rs:98`, `pg_criteria.rs:2587`, `:2620`, `provision_pg.rs:124`; nothing else in `crates/` or `docs/` |
| `touch_box` is a `query!`, so its `.sqlx` entry is replaced | TRUE | `pg/mod.rs:731-734` |
| The `pg_criteria` beat tests need only a role argument | **FALSE** | `touch_box_advances_last_seen_at` compares `to_jsonb(b) - 'last_seen_at' - 'updated_at'` whole (`:2567`, `:2601-2605`) on a `{}` (`tui`) box (`0001_init.sql:68` default); a `Tui` beat moves `executor_seen_at` too. T2 amended: the projection drops it |
| `ADD COLUMN` then `SET DEFAULT clock_timestamp()` rewrites nothing, old rows stay `NULL`, an explicit-column-list insert is stamped | TRUE | probe: same `relfilenode`, 5 `NULL` + 1 stamped after a `jsonb_to_recordset` insert, `pg_attrdef` `clock_timestamp()`; control: the default given in `ADD COLUMN` changed `relfilenode` |
| `append_events`' SQL and `.sqlx` entry do not move | TRUE | `pg/write.rs:3566-3601`: explicit column list, `SELECT *` only over `jsonb_to_recordset` |
| The mirror copies `box` and `session_event` by named columns; no cache migration | TRUE | `cache/refresh.rs:697-701` (`refresh_box`), `:1999-2000`; no `SELECT *`/`b.*` over either table in `src/` |
| The stamp predicate agrees with `Executor::of` | TRUE | probe over `{}`, `{"executor":"tui"}`, `"worker"`, `null`, `7`, `[]`, `"Worker"`, JSON `null`, a string blob: `tui` stamps rows 1-2, `worker` row 3, nothing else |
| "An `Executor::Other` role never matches" | **FALSE** | `$2 = role.as_str()`: `Other("x")` binds `x` and stamps a box whose `settings.executor` is `"x"` (`box_.rs:288-293`). Harmless while only `Tui`/`Worker` are passed |
| The deadline path is lax: "a NULL, non-array or non-number snapshot answers NULL, never an error" | **FALSE** | probe: `7200`; `NULL` for `NULL`, `"phases":"oops"`, `"x"`, `[]`, `7`, a string position; but `1e20` raises `bigint out of range`, and `1.5` casts to `2` where Memory's `deadline_of` answers `None`. The model writes `Option<u32>` (`model/run.rs:1198`), so only a hand-written snapshot reaches it |
| The TUI's first beat is one period out; the worker's is at start | TRUE | `store_worker.rs:3990-3994` (`interval_at(now + box_heartbeat)`), guard `:4511`; `worker.rs:46-47`, `:57` |
| `Started::detached` beats at `BOX_HEARTBEAT` | TRUE | `connect.rs:433`; so T2's beat-at-once reaches every detached-Online test (see the report) |
| `box` has no hint trigger; a beat wakes no pane | TRUE | `0047` triggers on six tables (`migrations.rs:10801-10830`); a `Waiting` flip shows on the next 4 s poll |
| `REFRESHES_PER_RUNS_POLL = 4`; the poll asks `Runs` while `has_active_run`; `on_runs` asks `RelayView` | TRUE | `backlog/mod.rs:119`, `:643-653`; `runs.rs:2381-2383`, `:761` |
| `Hinted` frames re-read the runs; `Events` frames do not | TRUE | `runs.rs:1166-1177`, `:2387-2390` (a stored event refreshes *working* only via the poll or an `r` hint) |
| `StoreReply::RelayView` is named at five sites; `StoreReply` derives `Debug, Clone`, no size pin | TRUE | `store_worker.rs:3273`, `:8570`; `runs.rs:2499`, `:7221`, `:7825`; `store_worker.rs:1826` |
| `relay_view` has four calls in `engine.rs` | **FALSE** | three: `:3781` (the walk), `:25636`, `:27013` (tests). Amended |
| `RunSummary`/`RunStepSummary` have 66 struct literals (28 + 38) | **FALSE** | 47 (16 + 31) by `git grep -E '\b<Name> \{'` less declarations and return types. Amended; the argument stands |
| `QueueSetting` is matched exhaustively by `label`, `unit`, `parse` and `validate`; `shown`'s app catch-all at `:888` | TRUE | `settings/queue.rs:852`, `:863`, `:919`, `:888`; `model/queue_settings.rs:76`; `is_money` is a `matches!` |
| `APP_KEYS`' length is pinned in docs and one test | TRUE | `model/queue_settings.rs:1` ("three `app_setting` rows", T1's "doc"), `:49`; `htui/src/queue_settings.rs:30`; `tests/it/queue_settings.rs:167` |
| Both stores validate and upsert any app key by name | TRUE | `mem.rs:6204`, `pg/write.rs:8561`; `app_settings()` (`pg/read.rs:2538`) reads every row but only for the prompt chain's named keys |
| `LABEL_WIDTH` is 14; six Settings › Queue snapshots | TRUE | `settings/queue.rs:95`; `ls crates/htui/tests/it/snapshots/it__queue_settings__*` |
| P8's lines fit the pane | **FALSE** | `PANE = 43`, `INDENT = 4` (`runs.rs:305`, `:331`): 39 cells. `⊗ queued, no worker · <host> worker not seen for 6 min` is 48 with an empty host; `⚠ waiting on you · 2 requests · execute · 3 min` 47; `⧗ overdue · 12 min past its 2 h deadline` 40. Cutting the host first cannot fit them |
| `seen_ago` is reachable from `runs.rs` | TRUE | `run_on.rs:274` `pub(super)`; `runs.rs:64` |
| `Tone` has `Running`, `Idle`, `NeedsYou`, `Dim`; `run_status`' queued mark is `◌` | TRUE | `kit/label.rs:36-49`, `:127-137` |
| `run.target_box_id` is `NOT NULL`, so P4's inner join drops no run | TRUE | `0001_init.sql:455-456` |
| `Executor` is exported from `htui_core::model` | TRUE | `model/mod.rs:132` |
| Memory's `relay_view` lists only live-owner requests | TRUE | `mem.rs:11754-11765` |
| `State::append_events` has one caller | TRUE | `mem.rs:13026`; `RecorderStore for MemStore` delegates to `WriteStore::append_events` (`store/worker.rs:852-855`) |
| `docs/htui-worker.md` anchors after M2 T5 | TRUE | `:65-66`, `:85-88`, "cannot tell you why" now `:254-256`, provisioning `:860-887` |
| No other test reads the `box` row whole or by a time that a beat breaks | TRUE | `box_identity.rs:77` and `state_cli_pg.rs:597` name columns and run no store loop |
| Every test module the checks filter on exists | TRUE | `htui/tests/it/main.rs` (`backlog`, `backlog_runs`, `follow_pg`, `provision_pg`, `queue_settings`, `runs_pg`, `worker_pg`); `htui-store` (`cache`, `connect`, `migrations`, `pg_conformance`, `pg_criteria`); `recorder`; `mem_store` |
| M2 left `RelayView` and the `RelayView` reply unchanged | TRUE | `store_worker.rs:2157-2163`; `git diff 789754f0 HEAD` adds `StepTail`/frames only |
| Provisioning flips the executor to `worker` after the worker's first beat | TRUE | `docs/htui-worker.md:862-865`: the first beat is a `Worker` beat on a `tui` box (no stamp); the next, 60 s on, stamps |
| `pg/write.rs`, `pg/mod.rs`, `queue.rs`, `label.rs`, `fixtures.rs`, `run_on.rs`, `worker.rs`, `pg_criteria.rs`, `provision_pg.rs`, `worker_pg.rs`, `recover.rs`, `provision/mod.rs` citations | TRUE | untouched by M2 (`git diff --name-only 789754f0 HEAD`); spot-read at the cited lines |
| Task file sets: T1 ∩ T2 = ∅ | TRUE | T2 ∩ T3 = `mem.rs`, `.sqlx`, `pg_criteria.rs`; T2 ∩ T4 = `store_worker.rs`; the lane is serial, so no pair runs side by side |
| Each check runs only its own and earlier tasks' code | TRUE | T3's case needs T1's `LivenessQuietSeconds` and T2's column; T4 needs T3's `Writer` arm; T5 needs all |
