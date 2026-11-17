# Plan: MOD-43 M2 — Follow a remote run

**Source PRD**: `.claude/prds/mod-43-remote-dispatch.prd.md`
**Selected Milestone**: 2 — Follow a remote run
**Complexity**: Large
**Status**: planned (2026-11-17, `hr/MOD-43`), drafted while M1's lane was committing on the same checkout.
**Routing**: plan path off the existing PRD, ultracode accepted at routing. Five code tasks. T1 and T2 are
foundations. T3 shares no file with T1 or T2 and could run beside them; the default lane is serial
(T1 → T2 → T3 → T4 → T5), since a worktree costs about 10 GB of `target/` and M1 still holds the tree. T6 is the
orchestrator's close-out text. No `code-architect`: each piece mirrors a shape the tree already has (the refresher's
lifecycle in the store worker, the `RunStream` subscription and its `Publisher`, `READ_CASES`, the `updated_at`
trigger loop of `0001`).

Line numbers below were read on `4f6206e6` plus M1's uncommitted working tree, then **re-anchored on `0b0acacf`
(M1 landed) by the 2026-11-17 fact-check** (table at the end). Every citation names its symbol too.

## Open questions

**Answered by the maintainer, 2026-11-17: 1 — 4 s poll; 2 — the replay follows a live step (both as recommended).** The options stay here for the record. Everything else is settled from the code below.

1. **The Runs poll backstop: 5 s or 4 s** (T3, P9). With no listener, an event written on box B reaches the Runs
   pane through the poll in `BacklogTab::on_refresh` (`backlog/mod.rs:639-649`). That poll runs every fifth 1 s
   refresh (`REFRESHES_PER_RUNS_POLL = 5`, `:117`; `TICKS_PER_REFRESH = 4` of 250 ms, `app/update.rs:29`). The worst
   case is therefore 5 s plus a read, just over the PRD's "≤ 5 s". Options:
   - (a) poll every fourth refresh (4 s). The worst case is then about 4.1 s, and an active run costs 25 % more
     `Runs` re-reads (each one also asks `RunActions`, `RelayView` and, in the flow view, `ToolCalls`);
   - (b) keep 5 s and read the metric as "one poll period".

   **Recommended: (a).** The listener carries the normal path, so the poll only matters while the listener is down.
2. **The replay follows a live step** (T4, P7, P8). In this code the only place a step's events are drawn is the
   replay. `Enter` in the Runs pane emits `Action::Replay` (`runs.rs:2236`), and the shell sends one
   `StoreRequest::StepEvents` for the Chat tab (`app/update.rs:487-494`). That reply is a one-time full read
   (`chat/mod.rs:741-751`). The Runs pane itself draws status, usage, tool-call chips and permission requests, all
   derived from rows. Options:
   - (a) M2 makes a replay of a running step **follow** it. The store worker reads the step's rows from the first
     `seq` the replay lacks on each hint (and every 2 s as a backstop), and the header reads `following` until the
     step stops running;
   - (b) M2 only wakes the Runs pane, and the replay stays a one-time read.

   **Recommended: (a).** It is what "reads a step's events from the last `seq` it has" asks for, and without it a
   remote step's transcript cannot be watched at all. The replay still sends nothing (D40 holds): every read comes
   from the store worker, keyed on the replay's own request.

## Summary

1. **Postgres says what changed** (T2). Migration `0047_run_hints.sql` adds triggers that `pg_notify` the channel
   `htui_hint` with ids only:
   - `e <item> <run> <step>`: one per step per statement that inserts `session_event` rows (a statement-level
     trigger with a transition table, so a recorder flush of many rows is one hint per step);
   - `r <item> <run>`: on every insert or update of `run`, `run_step`, `step_permission`, `run_command` or
     `follow_up_window` (row-level; Postgres folds identical payloads within one transaction).
2. **One listener per TUI, outside the pool** (T2, T4). `htui_store::hints::HintListener` holds one dedicated
   connection, built from the main pool's connect options. It runs on its own task while the backend is `Online`,
   started and stopped exactly where the refresher is. Each (re)connect reports `Heard::Listening`, which makes
   every view catch up. `htui worker` does not listen: it serves no view.
3. **Hints wake the views** (T3, T4).
   - The store worker throttles hints (at most one flush per 250 ms, leading and trailing).
   - Through the run runtime's `Publisher`, it sends the Runs pane `FrameKind::Hinted` (rows changed: re-read the
     runs) or `FrameKind::Events { step }` (events landed: re-read the tool-call chips in the flow view).
   - The 4 s or 5 s poll (open question 1) stays as the backstop.
4. **A step's events are read from a `seq`** (T1). `ReadStore::step_tail(step, from)` answers the step's run and
   status, and its `session_event` rows with `seq >= from`. It is implemented on Memory, Postgres and the mirror,
   and pinned by a new `READ_CASES` case.
5. **The replay follows** (T4).
   - When the store worker serves a replay's `StepEvents` on the `Online` backend, it keeps a follower for that
     origin. The follower re-reads `step_tail` from the first `seq` the replay lacks: on an `e` hint for the step, an
     `r` hint for its run, a reconnect, and every 2 s.
   - It answers `StoreReply::StepTail` at the replay's own `seq`.
   - The Chat tab merges the rows by `seq`. A late row that fills a gap (a held `edit_proposal`, D77) rebuilds the
     transcript in `seq` order.
   - Memory and Offline keep today's one-time read.
6. **Proof** (T5). Postgres tests write from a second connection standing in for box B:
   - the Runs pane frame and the replay tail arrive within 1 s (p95 over 20 writes) with the listener;
   - within 5 s with it off;
   - after the listener's backend is killed, a catch-up arrives and nothing written in the gap is lost.
   - `docs/htui-worker.md` is updated.

## Shared decisions

Every brief carries this section.

- **P1 — the hint migration** (T2). `crates/htui-store/migrations/0047_run_hints.sql`, forward-only, with a header in
  `0045`'s style (what, why, "no table is mirrored; `schema_version` becomes 47, so each box rebuilds its mirror
  once; a headless worker never migrates").
  - Channel `htui_hint`. A payload is ASCII and space-separated, with no JSON: `e <item> <run> <step>` or
    `r <item> <run>`. `<item>` is `-` when `run.item_id` is NULL (a free-standing chat, `0001_init.sql:450`). At most
    about 112 bytes, far under Postgres' 8000-byte limit; deltas stay MOD-46's.
  - `htui_hint_events()`: `AFTER INSERT ON session_event REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT`. Its
    body is `PERFORM pg_notify('htui_hint', concat_ws(' ', 'e', coalesce(r.item_id::text, '-'), s.run_id, s.id))
    FROM (SELECT DISTINCT run_step_id FROM new_rows) n JOIN run_step s ON s.id = n.run_step_id JOIN run r ON r.id =
    s.run_id`. On PG 18.7 (probe, below), the recorder's CTE `INSERT … ON CONFLICT DO NOTHING` (`pg/write.rs:3557`
    `PgStore::append_events`) fires it once per statement with only the inserted rows. A fully conflicting replay
    or a fenced batch sends nothing.
  - `htui_hint_row()`: `AFTER INSERT OR UPDATE … FOR EACH ROW` on `run`, `run_step`, `step_permission`,
    `run_command` and `follow_up_window`.
    - On `run` it uses `NEW.id` and `NEW.item_id`. On the other four it uses `NEW.run_id` and `SELECT item_id FROM run
      WHERE id = NEW.run_id`; every one of those `run_id` columns is `NOT NULL` (`0001:474`, `0011:16`, `:49`,
      `0017:46`).
    - There is no column filter. A lease refresh (every 40 s per running run) costs one throttled re-read, less than
      the poll already spends.
  - Trigger names follow `0001`'s `trg_<table>_<what>`: `trg_session_event_hint`, `trg_run_hint`,
    `trg_run_step_hint`, `trg_step_permission_hint`, `trg_run_command_hint`, `trg_follow_up_window_hint`.
  - No table and no column, so `TABLES`, `MIRRORED_TABLES` and `it__connection__confirm` stay. The mirror has no
    triggers and needs no cache migration. `cache_meta.schema_version` moves to 47 through `PgStore::schema_version()`
    (`pg/mod.rs:761`).
- **P2 — `Hint`, `Heard`, `HintListener`** (T2), in new `crates/htui-store/src/hints.rs`, re-exported from `lib.rs`:

  ```rust
  pub const HINT_CHANNEL: &str = "htui_hint";
  pub const HINT_RETRY: Duration = Duration::from_secs(5);
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum Hint {
      Events { item: Option<ItemId>, run: RunId, step: StepId },
      Rows { item: Option<ItemId>, run: RunId },
  }
  impl Hint { pub fn parse(payload: &str) -> Option<Self>; }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum Heard { Listening, Hint(Hint), Lost(String) }
  pub struct HintListener { /* sqlx::postgres::PgListener */ }
  impl HintListener {
      pub async fn connect(store: &PgStore) -> Result<Self>;
      pub async fn next(&mut self) -> Result<Heard>;
  }
  pub async fn listen(store: PgStore, tx: mpsc::UnboundedSender<Heard>);
  ```

  - `connect` builds a **dedicated** pool:
    `PgPoolOptions::new().max_connections(1).min_connections(0).max_lifetime(None).idle_timeout(None)
    .acquire_timeout(CONNECT_TIMEOUT).connect_lazy_with((*store.pool().connect_options()).clone())`. It then calls
    `PgListener::connect_with(&pool)` and `listen(HINT_CHANNEL)`. The TUI's pool of 8 (`PoolSize::TUI`,
    `pg/mod.rs:181`) is never touched, so a TUI holds 9 connections.
  - `next` wraps `PgListener::try_recv` (sqlx-postgres 0.9.0 `listener.rs:260-331`). A notification is parsed; an
    unparseable payload is logged at `debug` and skipped. `Ok(None)` (the connection died and eager reconnect has
    already re-run `LISTEN`) is `Heard::Listening`.
  - `listen` is the task body. It connects and sends `Listening`, then forwards `next()`. On `Err`, it sends
    `Lost(sentence)`, sleeps `HINT_RETRY` and connects again. It ends when `tx` is closed.
  - `parse` accepts exactly the P1 grammar: the kind letter, then 2 or 3 UUIDs, with `-` allowed only for the item.
- **P3 — `StepTail` and `ReadStore::step_tail`** (T1). In `htui-core` `model/event.rs` beside `SessionEvent`:

  ```rust
  #[derive(Debug, Clone, PartialEq)]
  pub struct StepTail { pub run: RunId, pub status: StepStatus, pub events: Vec<SessionEvent> }
  ```

  `async fn step_tail(&self, step: StepId, from: i32) -> Result<Option<StepTail>>`, declared after `step_events`
  (`store/traits.rs:147`).
  - `None` means this backend has no `run_step` row for `step`. `events` holds the step's rows with `seq >= from`,
    in `seq` order, and may be empty. A negative `from` reads as 0.
  - Postgres reads the status and the rows in **one statement**:
    `FROM run_step s LEFT JOIN session_event e ON e.run_step_id = s.id AND e.seq >= $2 WHERE s.id = $1 ORDER BY
    e.seq`. One snapshot, so a terminal status never comes with a row set read before the last flush committed.
  - Memory reads its state under one lock. The mirror reads `run_step` then `session_event`; its file has a single
    writer and is static offline.
  - `step_events` is unchanged, and the replay still opens through it: its `None` ("this step is not on this box",
    `store_worker.rs:1861-1876`) means "no event rows", which a status read would blur.
- **P4 — the follow statuses** (T4). A step is followed while its status is `pending` or `running`. Any other status
  ends the follow: `awaiting_approval` and `stopped` can sit for days, and reopening the replay re-reads them.
- **P5 — new frame kinds** (T3), in `htui-worker` `views.rs` `FrameKind` (`:158-181`):
  - `Hinted`: another writer changed this item's rows. The pane re-reads the runs. It does **not** clear a
    `Waiting` line, because only `Rested`, `Error` and `Adopted` end a command's wait (`runs.rs` `on_reply`, R-51);
  - `Events { step: StepId }`: rows of `step` landed. The pane asks `ToolCalls { item }` when its view is the flow,
    and nothing else.
  - The one exhaustive match, `runs.rs:1167` `invalidates`, places them: `Hinted` is `true`; `Events` is `false`,
    handled by its own arm before the invalidation arm.
- **P6 — publishing a hint** (T3). In `htui-worker`:
  - `Publisher::publish_each(&self, kind: &FrameKind)` (`address.rs`) sends every subscriber a frame of **its own**
    item with `run: None`.
  - `RunRuntime::publish_hint(&self, frame: &RunFrame)` (`runtime.rs`) goes through the existing
    `Publish::publish`, which reaches only that item's subscribers (`address.rs:234-247`).
  - `RunRuntime::hint_every_subscriber(&self)` is `publish_each(&FrameKind::Hinted)`, the catch-up.
  - Neither method writes or reads.
- **P7 — the store worker's hint path** (T4). New module `crates/htui/src/follow.rs` (`mod follow;` in `lib.rs`),
  pure and unit-tested; `store_worker.rs` wires it.
  - **Listener lifecycle**, beside the refresher's:
    - `go_online` spawns `hints::listen(pg.clone(), hints_tx.clone())` when `Started::hints` is set;
    - `go_offline`, `SetDsn` step (4) and the shutdown abort it;
    - at loop start, an `Online` backend with `hints` set starts one (the `Started::detached(Online)` test form).
  - **`Started::hints: bool`** (`htui-store` `connect.rs`): `true` from `start`, `false` from `detached`. The full
    destructure at `store_worker.rs:3889` gains it.
  - **`HintGate`** throttles at `HINT_WINDOW = 250 ms`:
    - a hint after a quiet window flushes at once (leading edge);
    - hints inside the window accumulate into a `HintBatch` (items with rows changed and their runs; items with
      events and their latest step; steps and runs touched);
    - the batch flushes when the window ends (trailing edge).
    - `heard(hint, now) -> Option<HintBatch>`, `deadline() -> Option<Instant>` and `flush(now) -> Option<HintBatch>`
      take `now` explicitly, so the tests need no paused clock.
  - **A flush**:
    - each item with rows changed → `runs.publish_hint(RunFrame { item, run, kind: Hinted })`, where `run` is the
      single run touched, else `None`;
    - each other item with events → `Events { step }`;
    - every follower whose step or run is in the batch is woken (P8).
  - **`Heard::Listening`** → `runs.hint_every_subscriber()`, and every follower is woken.
  - **`Heard::Lost`** → one `warn` line per changed sentence; the backstops carry on.
  - Hints with `item: None` reach only followers.
- **P8 — followers** (T4).
  - **State.** `Followers` maps one `Follower { seq, step, run: Option<RunId>, next: i32, above: BTreeSet<i32> }` per
    `Origin`.
    - `next` is the first `seq` the replay lacks. `above` holds the `seq`s already sent past a gap.
    - `Follower::take(rows) -> Vec<SessionEvent>` keeps the rows not yet sent, advances `next` over the contiguous run
      and prunes `above` below `next`.
    - The rows past a gap are re-read until the gap fills, but never re-sent.
  - **Registration.** After the loop serves `StoreRequest::StepEvents(step)` with `Ok(StepEvents { events, .. })` on a
    backend whose `writable()` is `Some`:
    - it replaces the origin's follower, with `next` = the contiguous end of `events` from 0;
    - it wakes the follower once at once, which answers the live state and any rows written since.
    - Memory and Offline register nothing.
  - **A wake** reads `backend.step_tail(step, next)` inline in the loop: one indexed read, and inline keeps tails in
    order.
    - `Ok(Some(tail))`: `run` is filled. A `StepTail` is sent unless no row is new and the state did not change.
      When the follow status (P4) is over, the frame says `live: false` and the follower is dropped.
    - `Ok(None)`: a frame with `live: false`, and the follower is dropped.
    - `Err`: logged, and the follower is kept. A lost server is noticed by the refresher's arm as today.
  - **Reply**, `StoreReply::StepTail { step_id: StepId, events: Vec<SessionEvent>, live: bool }`, sent at the
    follower's `(origin, seq)`. `App::is_fresh` passes it while that `StepEvents` is the origin's newest
    (`app/state.rs:1145`), as a `RunStream` frame passes. No new `StoreRequest`.
  - **Backstop.** A `FOLLOW_POLL = 2 s` interval (`Delay`) wakes every follower while any exists and the backend is
    `Online`, with or without the listener.
  - **Teardown.** `go_offline`, `SetDsn` and the shutdown send each follower a frame with `live: false` and drop it.
- **P9 — the Runs pane's backstop** (T3). `REFRESHES_PER_RUNS_POLL` becomes 4 under open question 1 (a), and its doc
  and `on_refresh`'s doc say the listener carries the normal path. The rule is unchanged otherwise: `Runs(item)` only,
  while the pane shows an active run.
- **P10 — the replay merges** (T4, `chat/mod.rs`, `chat/transcript.rs`).
  - **State.** `ReplayState` gains `log: BTreeMap<i32, DriverEnvelope>` (decoded once, at open and per tail) and
    `following: bool` (false at open).
  - **Merge.** A `StepTail` for the open replay's step:
    - drops `seq`s already in `log`;
    - when every new `seq` is above the highest held, applies each through `Transcript::apply`, the live path;
    - otherwise inserts them and calls `Transcript::rebuild(log.values())`, which keeps `fold_thoughts` and the
      scroll;
    - sets `following = live`.
  - **Header.** `replay · step …<tail8> · <n> rows · following` while following; the existing `· read-only` header
    otherwise. Every current replay snapshot keeps its text.
  - **Other tails.** A tail for another step, or with no replay open, is ignored.
  - **D40.** `on_key_replay` still takes no `Ctx`, and the tab still sends nothing; the merge runs in `on_reply`,
    decodes only the new rows and does no I/O (`R-NF-3`).
- **P11 — what stays as it is.**
  - `htui worker` gets no listener. Its sink is `Unaddressed` ("it serves no request", `address.rs:75-91`), and its
    claim, command and relay polls (`WORKER_POLL` 5 s, `COMMAND_POLL` 1 s, `worker.rs:14-18`; `RELAY_POLL` 1 s) are
    untouched. Waking them on hints is a follow-up (T6).
  - The listener's health gets no UI. M3's liveness labels are where staleness is shown; a `warn` line marks a lost
    listener.
  - `Memory` (`--demo`, tests) and `Offline` keep their paths: no listener, no follower, the same poll.
  - Hints for this box's own writes are not filtered: a local walk's chips now move live too, at the throttled rate.

- **P-FC — fact-check decisions (orchestrator, 2026-11-17; binding, they override task text where they differ).**
  1. A step with no event rows yet: the follower starts from `seq` 0 and treats `StepEvents { events: None }` for a
     **running** step as "nothing yet", not "not on this box"; P10 clears `missing` as soon as a tail brings rows.
  2. The first wake after a follower starts (or after a listener (re)connect) always sends a `StepTail`, with no
     "nothing changed" comparison: there is no prior state to compare against.
  3. T5's harness sets `lease_expires_at` well in the future (e.g. `now() + 1 h`) beside `lease_owner`, so box A's
     production sweep never adopts B's run and B's appends are not `Fenced`.
  4. Tests find the listener's backend with `query LIKE 'LISTEN "htui_hint"%'` (after a reconnect the text ends in
     `;`), or by the pid the listener records; never `query = 'LISTEN "htui_hint"'`.
  5. `r` hints also fire on every `run_step` update (`set_step_usage` included), not only the lease refresh. Accepted:
     the 250 ms throttle bounds the cost; the plan's estimate is corrected, no design change.
  6. A follower ends when its replay closes **or** its step rests, whichever comes first; a closed replay leaves no
     2 s re-read behind.
  7. Starting the listener at the store worker's loop start on an Online backend (and on `go_online`; stopped on
     `go_offline`) is deliberate, unlike the cache refresher; the brief and the code comment say so.
  8. P3's `LEFT JOIN` makes the event columns nullable in `query!`: use `"seq?"`-style overrides and regenerate the
     `.sqlx` entry against a migrated scratch database.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Trigger function and loop in a migration | `0001_init.sql:21` `set_updated_at`, `:574-580` | `CREATE FUNCTION … LANGUAGE plpgsql`, `CREATE TRIGGER trg_<table>_…` |
| Migration header and pins | `0045_run_collect_local_tip.sql` header; M1 T1's pins in `migrations.rs` (`:152` list, `:174` sentence, each `Pending(46)`/`MigrationsPending(46)`/`46,`) and `connect.rs` (×3) | 46 → 47, "forty-seven", "MOD-43 M2's 0047_run_hints.sql" |
| Migration test over a bare schema | M1's `migration_0046_lets_each_box_hold_one_local_target` (`common::bare_db`, `MIGRATOR.run_to`) | over a v46 schema |
| A read on every backend | `ReadStore::step_events`: `mem.rs:12779`, `pg/read.rs:582-604`, `cache/read.rs:952-984`, `backend.rs:1210`, `writer.rs:179`, `htui-agent/src/conformance.rs:664`, `htui-agent/tests/it/recorder.rs:352`, `vector_sync.rs:1631` | delegate or query |
| Read-only conformance | `store/conformance.rs:1949` `READ_CASES`, `:1972` `run_read_case`; runners `pg_conformance.rs:196`, `cache.rs:2919`, `mem_store.rs:148-149` (pin 15) | add one case, pin 16 |
| A task beside the refresher | `store_worker.rs:4549` `go_online`, `:4590` `go_offline`, `:4085-4091` SetDsn step (4), `:4438-4440` shutdown | spawn on online, abort on every exit |
| A subscription answered at its own `seq` | `address.rs:164-247` `Publisher` (`subscribe`, `publish`); `run_worker.rs:70-91` `TuiReplies` | frames at the subscription's address |
| Frame handling in the pane | `runs.rs:2389-2425` `on_reply`, `:1167` `invalidates`, `:729-767` `on_runs` | arm per kind |
| A loop test over a spawned store worker | `store_worker.rs:5000` `the_loop_publishes_its_writable_store_to_the_concepts_index` (`Started::detached(Backend::Online { .. })`, `round_trip`) | request and reply channels |
| A second box on Postgres | `htui/tests/it/worker_pg.rs:823` `another_box`; `runs_pg.rs` stack (`testkit::demo_db`, `mock_keyring`) | |
| Replay rendering | `chat/transcript.rs:317-323` `from_rows` → `apply`; `htui-agent/src/replay.rs:91-108` `envelope_or_other`, `envelopes` | decode once, apply in `seq` order |

## Tasks

### T1 — `step_tail` on every backend (foundation)

- **Files**:
  - `crates/htui-core/src/model/event.rs`: `StepTail` (P3), with its doc;
  - `crates/htui-core/src/model/mod.rs`: export;
  - `crates/htui-core/src/store/traits.rs`: `ReadStore::step_tail` after `step_events`;
  - `crates/htui-core/src/store/mem.rs`: `State::step_tail` and the `MemStore` arm (`impl ReadStore` at `:12754`);
  - `crates/htui-core/src/store/conformance.rs`: read case `step_tail_reads_from_a_seq`, appended to `READ_CASES`
    and `run_read_case`, and the `READ_CASES` doc tally;
  - `crates/htui-core/tests/it/mem_store.rs`: `READ_CASES.len()` 15 → 16 (`:148-149`) and its message ("…, and MOD-43
    M2's step tail");
  - `crates/htui-store/src/pg/read.rs`: the `PgStore` arm (P3's one statement, `query!`), beside `step_events`;
  - `crates/htui-store/.sqlx/*`: the new entry, prepared against a migrated scratch database (memory note), never
    the empty compose `htui` database;
  - `crates/htui-store/src/cache/read.rs`: the `CacheStore` arm, beside `step_events` (`:952`);
  - `crates/htui-store/src/backend.rs`: the `Backend` arm (`:1210` shape);
  - `crates/htui-store/src/writer.rs`: the `Writer` arm (`:179` shape);
  - `crates/htui-store/src/vector_sync.rs`: the test double `Unlisted` (`:1604`) delegates;
  - `crates/htui-agent/src/conformance.rs`: `UsageSpy` delegates (`impl ReadStore` at `:645`);
  - `crates/htui-agent/tests/it/recorder.rs`: `SpyStore` delegates (`impl ReadStore` at `:333`).
- **Implementors** (owned here, the compiler is the check): `MemStore`, `PgStore`, `CacheStore`, `Backend`, `Writer`,
  `UsageSpy`, `SpyStore`, `Unlisted`. That is every `impl … ReadStore for` in `git ls-files '*.rs'`. `ReadStore` has
  no default bodies, so this follows the trait's style and adds none.
- **Add**: P3.
- **Tests first**:
  - The read case `step_tail_reads_from_a_seq`, over the fixture's `STEP_PLAN` (`RUN_1`, `done`, `seq` 0..7,
    `fixtures.rs:1780`):
    - `step_tail(STEP_PLAN, 5)` is `RUN_1`, `Done`, `seq` `[5, 6, 7]`;
    - `step_tail(STEP_PLAN, 0)`'s rows equal `step_events(STEP_PLAN)`'s;
    - `-3` reads as 0;
    - `8` is the status with no rows;
    - an unknown step is `None`.
  - It runs on Memory (`mem_store`), Postgres (`pg_conformance::pg_store_read_conformance`) and the mirror
    (`cache::the_mirror_passes_the_read_cases`). The mirror keeps `STEP_PLAN`'s log (`cache.rs:449-456`).
  - A Memory unit test: a `pending` step with no rows answers its status and `[]`. Rows appended out of order (`seq`
    0, 2, then 1) read back sorted from 1.
- **Check**:
  - `cargo test -p htui-core --all-features --lib -- store::mem model::event`;
  - `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or
    test(/^cache::/))'`;
  - `cargo test -p htui-store --all-features --lib vector_sync`;
  - `cargo test -p htui-agent --all-features --lib conformance` and
    `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'`;
  - `cargo check --workspace --all-features --tests`;
  - clippy (`--all-features --all-targets`, and featureless) and rustfmt on `htui-core`, `htui-store`, `htui-agent`;
  - `bash scripts/gate.sh --only doc`.

### T2 — The hint triggers and the listener (foundation)

- **Files**:
  - `crates/htui-store/migrations/0047_run_hints.sql` (new): P1;
  - `crates/htui-store/src/hints.rs` (new): P2, with `parse` unit tests;
  - `crates/htui-store/src/lib.rs`: `pub mod hints;` and the re-exports;
  - `crates/htui-store/tests/it/migrations.rs`:
    - every M1 pin at 46 moves to 47: the version list, the ordinal sentence, the `Pending`/`MigrationsPending`
      counts and "forty-six … MOD-43 M1's 0046_box_local_target.sql" → "forty-seven … MOD-43 M2's
      0047_run_hints.sql". Exactly these sites on `0b0acacf` (fact-check): `:152` (list `…, 45, 46`), `:174`
      (ordinal sentence, append "and MOD-43 M2's 0047_run_hints.sql"), `:4623-4624` (`Pending(46)`), `:4724-4725`
      (`Pending(46)`), `:4733-4734` (`MigrationsPending(46)`), `:4756-4757` (`MigrationsPending(46)`), `:4908-4909`
      (`46,` applied count). Not `:5731` (`46` is the demo's edge count) and not `:10670` (`run_to(46)` in M1's
      own 0046 test). `git grep 'forty-six'` alone misses `:152` and `:174`;
    - the new `migration_0047_adds_the_hint_triggers`;
  - `crates/htui-store/tests/it/connect.rs`: its three pins, the same move: `:140-141` (`Pending(46)`), `:155-157`
    (`pending, 46`, "forty-six" twice in one message), `:241-243` (`Pending(46)`);
  - `crates/htui-store/tests/it/hints_pg.rs` (new) and `mod hints_pg;` in `crates/htui-store/tests/it/main.rs`.
- **Add**: P1, P2.
- **Tests first**:
  - `hints::tests` (unit):
    - both kinds parse;
    - `-` parses as no item for both kinds;
    - a wrong letter, a missing or extra field, a non-UUID, or `-` in the run or step slot is `None`.
  - `migrations::migration_0047_adds_the_hint_triggers` (`bare_db`, `run_to(46)`, then 47):
    - the six triggers exist on their tables (`pg_trigger`);
    - `trg_session_event_hint` is statement-level with a `NEW TABLE` transition (`tgtype`, `tgnewtable`);
    - the other five are row-level `AFTER INSERT OR UPDATE`.
  - `hints_pg` (a demo database each; the writer is a second pool or `PgStore`, standing in for box B; `HintListener`
    over `db.store`):
    - `a_recorder_batch_is_one_hint_per_step`: one `append_events` over two steps of a run gives exactly two
      `Events` hints, each naming its item, run and step. A replay of the same rows gives none.
    - `a_fenced_batch_sends_nothing`: the run's `lease_owner` set by SQL, an `append_events` under another
      `StepFence::Lease` is `Fenced` and no hint comes.
    - `each_row_table_hints_its_run`: an update of `run`, `run_step`, `step_permission`, `run_command` and
      `follow_up_window` gives `Rows { item, run }`. A chat run with no item gives `item: None`.
    - `two_updates_of_one_run_in_one_transaction_are_one_hint`.
    - `a_killed_listener_reports_listening_again`: `pg_terminate_backend` on the listener's backend (found in
      `pg_stat_activity` by `query = 'LISTEN "htui_hint"'` in this database) makes `next()` answer `Listening`, and a
      later write is heard.
    - `the_listener_holds_no_pool_connection`: `db.store.pool().size()` is unchanged by `connect`.
    - `listen_sends_listening_first_and_ends_with_its_channel`.
- **Check**:
  - `cargo test -p htui-store --all-features --lib hints`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^migrations::/) or
    test(/^connect::/) or test(/^hints_pg::/) or test(/^cache::/))'`;
  - clippy (both forms) and rustfmt on `htui-store`;
  - `bash scripts/gate.sh --only doc`.

### T3 — Hint frames and the Runs pane

- **Files**:
  - `crates/htui-worker/src/views.rs`: `FrameKind::{Hinted, Events}` (P5), with their docs;
  - `crates/htui-worker/src/address.rs`: `Publisher::publish_each` (P6);
  - `crates/htui-worker/src/runtime.rs`:
    - `RunRuntime::publish_hint` and `hint_every_subscriber` (P6);
    - unit tests beside the publisher tests (`publisher_sends_each_frame_to_its_items_subscribers_only` `:4556`, `a_later_subscription_replaces_the_earlier_one` `:4666`);
  - `crates/htui/src/ui/tabs/backlog/detail/runs.rs`:
    - `invalidates` gains both kinds;
    - `on_reply` gains the `Events` arm (`ToolCalls` in the flow view only);
    - new unit tests;
  - `crates/htui/src/ui/tabs/backlog/mod.rs`:
    - `REFRESHES_PER_RUNS_POLL` and its doc, and `on_refresh`'s doc (P9);
    - a unit test of the poll count.
  - `crates/htui/tests/it/backlog.rs` (fact-check: missing from the draft): `TICKS_PER_POLL = 20` (`:1737`) and its
    doc (`:1735-1736`) → 16, and the messages that count it (`:1840` "nineteen ticks are four refreshes", `:1848`
    "the twentieth tick is the fifth refresh", `:1890` "forty ticks"). With a 4-refresh poll the `:1835` assertion
    (no poll after `TICKS_PER_POLL - 1` ticks) fails at 20.
- **Add**: P5, P6, P9.
- **Tests first**:
  - `runtime` tests:
    - `publish_hint_reaches_only_the_items_subscribers`;
    - `hint_every_subscriber_sends_each_its_own_item`: two subscribers on two items, one frame each, `Hinted`,
      `run: None`.
  - `runs` tests (the `a_run_stream_frame_re_reads_the_runs` shape, `:5769`):
    - `a_hinted_frame_re_reads_the_runs`;
    - `a_hinted_frame_keeps_the_waiting_line`;
    - `an_events_frame_reads_the_chips_in_flow_only`: flow → exactly `ToolCalls { item }`; list → nothing;
    - `a_frame_for_another_item_is_dropped`, for both kinds.
  - `backlog` test `an_active_run_is_re_read_every_fourth_refresh`:
    - with an active run, the fourth `on_refresh` sends `Runs(item)` and the first three send nothing;
    - with no active run, nothing is sent.
- **Check**:
  - `cargo test -p htui-worker --all-features --lib runtime::`;
  - `cargo test -p htui --all-features --lib -- ui::tabs::backlog`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^backlog::/) or test(/^backlog_runs::/) or
    test(/^worker_pg::/) or test(/^runs_pg::/))'`;
  - clippy (both forms) and rustfmt on `htui-worker` and `htui`.

### T4 — The store worker listens, throttles and follows; the replay merges

- **Files**:
  - `crates/htui-store/src/connect.rs`: `Started::hints` (P7), `true` in `start` (`:421`), `false` in `detached`
    (`:304`), the `Debug` impl;
  - `crates/htui/src/follow.rs` (new): `HintGate`, `HintBatch`, `Followers`, `Follower::take`, `HINT_WINDOW`,
    `FOLLOW_POLL`, the live rule (P4), with its unit tests;
  - `crates/htui/src/lib.rs`: `mod follow;` (crate-private);
  - `crates/htui/src/store_worker.rs`:
    - the destructure (`:3889`);
    - the listener slot and its start, abort and restart at `go_online`, `go_offline` (both take the slot), `SetDsn`
      (4) and the shutdown. Their call sites on `0b0acacf`: `go_online` `:4022`, `:4336`; `go_offline` `:4295`,
      `:4404` and four in the `tests` module (`:6951`, `:8669`, `:8678`, `:8713`), all in this file;
    - the `hints_rx` arm, the gate's deadline arm and the `FOLLOW_POLL` arm;
    - follower registration after a served `StepEvents`, and the wake helper;
    - `StoreReply::StepTail` and its doc;
    - unit tests in its `tests` module;
  - `crates/htui/src/ui/tabs/chat/mod.rs`:
    - `ReplayState::{log, following}` (P10), the `StepTail` arm in `on_reply` and `replay_header`;
    - the module doc's D40 paragraph: the replay still sends nothing and may be followed;
    - unit tests;
  - `crates/htui/src/ui/tabs/chat/transcript.rs`: `Transcript::rebuild` (keeps `fold_thoughts` and `scroll`), with
    its unit test.
- **Exhaustive matches reached** (owned here): the `Started` destructure only. `StoreReply` has no exhaustive match
  (M1 fact-check). No `StoreRequest` is added.
- **Add**: P4, P7, P8, P10, P11.
- **Tests first**:
  - `follow::tests`, pure, with explicit `Instant`s:
    - `the_first_hint_flushes_at_once_and_the_rest_wait_for_the_window`;
    - `a_window_folds_many_event_hints_of_an_item_into_one`;
    - `rows_beat_events_for_one_item`;
    - `take_advances_over_a_contiguous_run`;
    - `take_holds_a_gap_and_fills_it_late`: rows 0..4, then 6, then 5 → `next` 7, and 6 is never re-sent;
    - `only_pending_and_running_are_followed`;
    - `ending_every_follow_answers_each_once`: `Followers::end_all` yields one `(origin, seq, step)` per follower and
      leaves none (the teardown `go_offline`, `SetDsn` and the shutdown call).
  - `store_worker` test (the loop over `Started::detached(Backend::Memory(MemStore::demo()))`, as `:5000`):
    `a_memory_replay_registers_no_follower`: `StepEvents(STEP_PLAN)` answers once, and no `StepTail` follows within
    the next `FOLLOW_POLL` and a half.
  - `chat` tests (beside `every_key_the_live_tab_acts_on_sends_nothing_in_replay`, `:1128`):
    - `a_tail_appends_through_the_live_path` (header `following`);
    - `a_tail_for_another_step_is_ignored`;
    - `a_repeated_seq_is_dropped`;
    - `a_late_seq_rebuilds_in_seq_order`: the transcript equals `Transcript::from_rows` over all rows, and `t`
      folding survives;
    - `a_dead_tail_goes_back_to_read_only`;
    - `a_tail_sends_nothing`: `emit` stays empty, so D40 still holds.
  - `transcript` test `rebuild_keeps_fold_and_scroll`.
- **Check**:
  - `cargo test -p htui --all-features --lib -- follow:: store_worker:: ui::tabs::chat`;
  - `cargo test -p htui-store --all-features --lib connect`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^chat::/) or test(/^replay::/) or
    test(/^connection::/))'`;
  - a full `cargo insta test -p htui --all-features`, then
    `cargo insta pending-snapshots --manifest-path crates/htui/Cargo.toml`. No snapshot should move (P10 keeps every
    header at open);
  - clippy (both forms) and rustfmt on `htui` and `htui-store`.

### T5 — End-to-end on Postgres, and the worker doc

- **Files**:
  - `crates/htui/tests/it/follow_pg.rs` (new) and `mod follow_pg;` in `crates/htui/tests/it/main.rs`;
  - `docs/htui-worker.md`:
    - `:216-219` ("The Runs pane refreshes itself every 5 seconds…"): the pane follows hints within about a second,
      and the poll every 4 s is the backstop;
    - `:260` and `:355-356`: a new permission request or `follow-up sent` shows within about a second (at most 4 s);
    - `:499` Pool size (section `:495`): each TUI also holds one listener connection beside its pool of 8;
    - the "(MOD-43 M3)" at `:219` stays pointed at M3.
- **Add**: the PRD's metrics 2 and 3, and the lost-`NOTIFY` risk.
- **Harness**: a demo database, `mock_keyring`, and the store worker spawned by `store_worker::spawn_with` over
  `Started::detached(Backend::Online { pg: A, cache })` with `hints = true`. Box B is a second registered `PgStore`
  (`worker_pg.rs:823` `another_box`, copied, not shared). B holds the run the way its executor would: the test sets
  the fixture's run `running` with `executing_box_id = B` and `lease_owner = <owner>` by SQL, then writes through B's
  `append_events(StepFence::Lease(owner), ..)` (`store/traits.rs:5400`), so the real fenced statement fires the
  trigger. Every wait is bounded.
- **Tests first**:
  - `a_remote_event_wakes_the_runs_pane_within_a_second`:
    - subscribe `RunStream { item }`;
    - 20 times, B appends one `tool_call` row; the time from B's `append_events` returning to the `Events` frame is
      recorded;
    - the p95 is ≤ 1 s and no sample exceeds 5 s.
  - `a_remote_status_change_re_reads_the_runs`: B's `run_step` update gives a `Hinted` frame within 1 s.
  - `a_replay_of_a_remote_step_follows_it`:
    - `StepEvents(step)` from `Origin::Tab(chat)` is answered, then a `StepTail { live: true }`;
    - B's appends arrive as tails within 1 s (p95 over 20);
    - B's late row in a reserved gap (B writes 0..2, then 4, then 3) arrives once;
    - B settles the step `done`, which gives `live: false`, and no later frame comes.
  - `without_the_listener_a_replay_follows_by_the_backstop`: with `hints = false`, B's append arrives as a tail in
    under 5 s.
  - `without_the_listener_the_runs_pane_sees_a_remote_tool_call_by_the_fourth_refresh`:
    - a `Harness::over_backend(Online)` (no loop, so no listener) on the item's Runs pane in the flow view;
    - B appends a `tool_call`;
    - after 16 `Action::Tick`s (4 s) and a settle, the chip is drawn.
  - `a_killed_listener_catches_up`:
    - `pg_terminate_backend` the listener's backend while B appends;
    - a `Hinted` catch-up frame arrives and the replay's tail holds every row B wrote, with no gap.
- **Check**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^follow_pg::/)'`;
  - clippy (both forms) and rustfmt on `htui`.

### T6 — HANDOFF notes (orchestrator, at close-out)

Append to the open entries, per `workflow-docs.md`. MOD-43 stays open for M3.

- **MOD-43**: `**M2 landed (<hashes>)**`: migration `0047_run_hints` (six triggers, channel `htui_hint`),
  `HintListener` (one connection per TUI), `step_tail` (`READ_CASES` 16), replay follow, Runs poll 4 s.
- **MOD-46**: hints exist now. Its payload deltas would extend `e` hints, whose grammar is pinned in `hints.rs`.
- **New item (follow-up)**: wake `htui worker`'s claim scan on an `r` hint for a run queued on its box, and the relay
  on `step_permission` hints, instead of the 5 s and 1 s polls.

## Lane

T1 → T2 → T3 → T4 → T5, serial on `hr/MOD-43` after M1 closes.

- T4 needs T1 (`step_tail`), T2 (`hints`) and T3 (`publish_hint`, the frame kinds). T5 needs all four.
- T3 touches no T1 or T2 file and may run beside them in a worktree if the orchestrator wants the time back.
- **Verifiers:**
  - T1 (`foundation`), attack:
    - an implementor that reads status and rows in two snapshots on Postgres;
    - `None` versus an empty tail confused;
    - a negative `from`;
    - a `READ_CASES` pin left at 15.
  - T2 (`foundation`), attack:
    - a hint per row instead of per step;
    - a hint from a conflicting or fenced batch;
    - a payload over the grammar (JSON, deltas);
    - a listener that takes a pool connection;
    - a migration pin left at 46;
    - a trigger missing on one of the five row tables.
- T3, T4 and T5 go to the gate and the reviewer.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A `NOTIFY` is lost (reconnect, dropped connection) | Medium | `Heard::Listening` after every reconnect re-reads every subscribed item and wakes every follower; the 4 s Runs poll and the 2 s follow poll run regardless (T5 `a_killed_listener_catches_up`) |
| A silently dead TCP connection never errors, so the listener hears nothing and never reconnects | Low | The backstops; a lost listener is only slower, never wrong |
| A pooler (PgBouncer in transaction mode) swallows `LISTEN` | Low | Same: backstops. The doc's pool-size paragraph names the extra connection |
| `max_connections`: one more connection per TUI | Low | One per process, outside the pool (P2); doc `:499` updated |
| Trigger cost on every recorder flush, and `NOTIFY`'s commit-time queue lock serialising notifying commits across boxes | Low | One join and one notify per step per statement; Postgres folds duplicates within a transaction. htui's write rate is a handful of flushes per second per walk |
| A held `edit_proposal` lands after higher `seq`s (D77, `record.rs:67-87`) | Certain | `next` is the first missing `seq`, not the highest. Rows past the gap are re-read, not re-sent; the tab rebuilds in `seq` order (P8, P10) |
| Hints for this box's own walks double the frames it already publishes | Certain | Throttled; staleness folds the re-reads (P7, P11) |
| `Events` hints drive `ToolCalls` aggregate reads at up to 4/s while flow is open | Medium | Throttle at 250 ms; list view asks nothing |
| Latency tests flake under gate load (memory: spawned-refresher test flakes) | Medium | p95 over 20 samples, each bounded by 5 s; nextest's gate profile retries once and names `FLAKY` |
| M1 drift: the same files (`runs.rs`, `runtime.rs`, migration pins) | Certain | Serial after M1; briefs cite symbols; T2's pins are found by `git grep -n 'forty-six'` |
| The new migration moves count pins | Certain | T2 lists them; no table, so `TABLES`, `MIRRORED_TABLES` and `it__connection__confirm` stay |
| Snapshot moves | Low | None expected: no replay is opened following in a snapshot test, and the Runs pane draws no new text. The full `cargo insta test` in T4 decides |
| Private rustdoc links only fail in the gate | Medium | T1/T2 checks run `gate.sh --only doc` |
| Code dead without `test-support` | Low | featureless clippy in every check |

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

- [ ] `0047_run_hints` notifies `htui_hint` with ids only: one `e` hint per step per inserting statement, `r` hints
      on the five row tables; nothing for a conflicting or fenced batch
- [ ] Each TUI on `Online` holds one listener connection outside its pool; it reconnects, and each reconnect makes
      every view catch up; `htui worker`, Memory and Offline run no listener
- [ ] An event written on box B shows in this TUI's Runs pane (chips) and in a followed replay within 1 s p95
      (T5)
- [ ] With the listener off, the Runs pane shows it within 5 s (4 s poll) and a followed replay within 5 s (2 s
      poll)
- [ ] `step_tail` answers alike on Memory, Postgres and the mirror (`READ_CASES` 16)
- [ ] A replay follows a `pending`/`running` step, merges rows by `seq` (a late row rebuilds in order), and goes back
      to `read-only` when the step stops; the tab sends nothing (D40)
- [ ] No read or listen on the UI task (`R-NF-3`): the listener on its own task, tails in the store worker, the tab
      decoding only new rows
- [ ] T1–T5 committed, each with its check green; gate green on the lane; reviewer findings applied or deferred
- [ ] T6 notes written at close-out

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| UI tick 250 ms; refresh every 4th tick (1 s); Runs re-read every 5th refresh while a run is active | TRUE | `app/update.rs:29` `TICKS_PER_REFRESH = 4`, `:379-406` `on_tick`, `:410` `refresh_active_tab`; `backlog/mod.rs:117`, `:639-649` |
| The poll is the active tab's only | TRUE | `refresh_active_tab` calls `on_refresh` of `tabs.active_id()` only (`app/update.rs:410-414`) |
| `step_events` returns every row `ORDER BY seq`; `None` when there are none | TRUE | `pg/read.rs:582-604`; `cache/read.rs:952-984`; trait `store/traits.rs:147` |
| The Runs pane draws no event rows; it re-reads `Runs`, then asks `RunActions`, `RelayView` and (flow) `ToolCalls` | TRUE | `runs.rs:729-767` `on_runs`; store requests in `runs.rs` are `Runs`, `RunStream`, `RunActions`, `RelayView`, `ToolCalls`, `Document`, `FollowUp`, `AnswerPermission`, `Orch` |
| Step events are drawn only by the replay, a one-time `StepEvents` read | TRUE | `runs.rs:2236` `Action::Replay`; `app/update.rs:487-494`; `chat/mod.rs:741-751` |
| Tool-call chips are counted from `session_event` | TRUE | `pg/read.rs:1591-1621` `tool_call_counts` |
| Push frames come only from this process's `Publisher`; frames are invalidations keyed by item | TRUE | `htui-worker/src/address.rs:164-247`; `views.rs:132-181`; `run_worker.rs:70-91` |
| `invalidates` is the only exhaustive `FrameKind` match | TRUE | `runs.rs:1167-1177`; other uses construct or `matches!` |
| No `LISTEN`/`NOTIFY`/`PgListener` in the code | TRUE | `git grep -i 'pg_notify\|PgListener'` over `*.rs`/`*.sql`: none (hits are unrelated `Notify`/`notify` words) |
| Backends `Memory`, `Online { pg, cache }`, `Offline { cache, since }` | TRUE | `htui-store/src/backend.rs:66-86` |
| `session_event` PK `(run_step_id, seq)`, `at timestamptz` | TRUE | `0001_init.sql:513-531` |
| The recorder writes a flush as one statement (CTE + `ON CONFLICT DO NOTHING`), at most two per flush | TRUE | `pg/write.rs:3557-3609`; `record.rs:1363-1420` (replay call, then the fresh rows) |
| A held `edit_proposal` is written after higher `seq`s | TRUE | `record.rs:67-87` (plan D77) |
| Statement trigger with transition table fires once per CTE insert, only for inserted rows; duplicates in one transaction fold | TRUE | probe on a scratch DB (`localhost:5439`, PG 18.7): the recorder-shaped insert of 3 rows over 2 steps gave 2 notifications; a fully conflicting replay gave none; two inserts for one step in one transaction gave 1. Scratch DB dropped |
| `run.item_id` is NULL for a free-standing chat | TRUE | `0001_init.sql:450` |
| `run_id` is `NOT NULL` on `run_step`, `step_permission`, `run_command`, `follow_up_window` | TRUE | `0001:474`; `0011:16`, `:49`; `0017:46` |
| Triggers have precedent; no test enumerates triggers | TRUE | `0001:21`, `:574-580`; no `pg_trigger`/`tgname` in `htui-store` tests (wrong per the fact-check: `migrations.rs:4587`, `:6656` read one trigger; none enumerates) |
| `PgStore` keeps no DSN, but its pool's connect options can seed a second pool | TRUE | `pg/mod.rs:104-113`, `:744` `pool()`, `:877-897` `open_pool`; sqlx-core 0.9.0 `pool/mod.rs:545` `connect_options`, `pool/options.rs:579` `connect_lazy_with` |
| `PgListener::connect_with(&pool)` holds one pool connection; `try_recv` answers `Ok(None)` after an eager reconnect and re-`LISTEN` | TRUE | sqlx-postgres 0.9.0 `listener.rs:60-77`, `:176-190`, `:260-331` |
| The TUI's pool is 8 | TRUE | `pg/mod.rs:181` `PoolSize::TUI`; `docs/htui-worker.md:499` |
| The refresher's lifecycle: started in `go_online`, aborted in `go_offline`, `SetDsn` (4) and the shutdown | TRUE | `store_worker.rs:4549-4570`, `:4590-4605`, `:4085-4091`, `:4438-4440` |
| `Started` is built in two places and destructured fully once | TRUE | `connect.rs:304-317` `detached`, `:421` `start`; `store_worker.rs:3889-3903` |
| Replies are applied as they arrive, not on the tick | TRUE | `event_loop.rs:85` |
| `App::is_fresh` passes a reply whose `seq` is its origin's newest of any kind | TRUE | `app/state.rs:1124-1149` |
| `Origin` is `Hash + Eq` (a follower key) | TRUE | `store_worker.rs:144-145` |
| `ReplayState` is built in one place; `from_rows` applies decoded rows in `seq` order through `apply` | TRUE | `chat/mod.rs:177-185`, `:746`; `transcript.rs:317-323`; `replay.rs:104-108` |
| D40 is pinned by a key test that asserts `emit` is empty after keys | TRUE | `chat/mod.rs:1123-1168`. A tail sends nothing, so it holds |
| `ReadStore` implementors: `MemStore`, `PgStore`, `CacheStore`, `Backend`, `Writer`, `UsageSpy`, `SpyStore`, `Unlisted`; no default bodies | TRUE | `git grep 'ReadStore for'`: `mem.rs:12754`, `pg/read.rs:102`, `cache/read.rs:498`, `backend.rs:1161`, `writer.rs:136`, `htui-agent/src/conformance.rs:645`, `recorder.rs:333`, `vector_sync.rs:1604` |
| `READ_CASES` = 15, run on Memory, Postgres and the mirror; pinned once | TRUE | `conformance.rs:1949-1965`; `mem_store.rs:148-149`; `pg_conformance.rs:196`; `cache.rs:2919` |
| The mirror holds `STEP_PLAN`'s log; the fixture step is `RUN_1`'s, `done` | TRUE | `cache.rs:449-456`; `fixtures.rs:1780` |
| `htui worker` serves no view | TRUE | `address.rs:75-91` `Unaddressed`; `worker.rs:14-18` polls |
| Next migration is 0047 | TRUE | `0046_box_local_target.sql` is M1's (committed in `14ad7a4a`); no `0047` |
| CONCEPTS invariants touched | TRUE (none moves) | `CONCEPTS.md:35-36` "One cache writer" holds (no cache write); "Postgres holds everything" holds (hints carry ids only) |

### Could not verify (M1 mid-change) — resolved by the fact-check below

All four rows were checked on `0b0acacf`: the pins are listed exactly in T2 (`forty-six` alone misses two of them);
the line numbers are re-anchored; M1 added no exhaustive match on `FrameKind`, `StoreReply` or `Started`; `CASES` is
397 in both `mem_store.rs:65` and `pg_conformance.rs:94`, and M2 adds no `CASES` entry, so neither pin moves.

## Verified claims — fact-check (2026-11-17, independent)

Checked on `hr/MOD-43` at `0b0acacf` (M1 landed), no cargo run (the gate held the tree). Postgres probe in a scratch
database on `localhost:5439` (PG 18.7), dropped afterwards. **FALSE** rows are amended in place where mechanical;
the rest are under "Problems needing a decision".

| Claim | Verdict | Evidence |
|---|---|---|
| Next migration is 0047; 0046 is M1's, committed | TRUE | `migrations/0046_box_local_target.sql` (added in `14ad7a4a`); no `0047` |
| M1's pins at 46: `migrations.rs` list, sentence, five count sites; `connect.rs` three | TRUE (now listed exactly in T2) | `migrations.rs:152`, `:174`, `:4623`, `:4724`, `:4733`, `:4756`, `:4908`; `connect.rs:140`, `:155`, `:241` |
| T2 finds every pin with `git grep -n 'forty-six'` | **FALSE** (amended) | misses `migrations.rs:152` (`…, 45, 46`) and `:174` (the sentence names the file, not the count) |
| No other 46-pin moves (snapshots, `schema_version` literals, cache tests) | TRUE | `migrations.rs:5731` and `fixtures.rs:2697` are edge counts; tests use `PgStore::schema_version()`; no `.snap` hit |
| `CASES` = 397 in both pins; M2 adds none | TRUE | `mem_store.rs:65`; `pg_conformance.rs:94` |
| `READ_CASES` = 15, pinned once | TRUE | `conformance.rs:1949-1965`; `mem_store.rs:148-149`; no pin in `pg_conformance.rs` or `cache.rs` |
| `ReadStore` implementors are exactly eight; no default bodies | TRUE | `mem.rs:12754`, `pg/read.rs:102`, `cache/read.rs:498`, `backend.rs:1161`, `writer.rs:136`, `htui-agent/src/conformance.rs:645`, `htui-agent/tests/it/recorder.rs:333`, `vector_sync.rs:1604`; trait `traits.rs:133-434` |
| `WorkerStore::step_events` is a separate trait method, untouched by T1 | TRUE | `htui-core/src/store/worker.rs:932`; `htui-store/src/worker.rs:133`, `:817` |
| Draft line numbers (`runs.rs`, `store_worker.rs`, `mem.rs`, `conformance.rs`, `views.rs`, `write.rs`, `worker_pg.rs`, runtime tests, `docs/htui-worker.md`) | **FALSE** (drift, amended) | e.g. `invalidates` `1123→1167`, `Action::Replay` `2186→2236`, destructure `3866→3889`, `go_online` `4526→4549`, `append_events` `3531→3557`, doc pool size `451→499` |
| `invalidates` is the only exhaustive `FrameKind` match | TRUE | `runs.rs:1167-1177`; `run_worker.rs`, `runtime.rs` use `matches!` only |
| `StoreReply` has no exhaustive match | TRUE | M1's `1ec72f16` added `RunOnChoices` touching only `box_settings.rs` and `store_worker.rs` |
| `StoreRequest::name` is exhaustive; M2 adds no request | TRUE | `store_worker.rs:1624` region |
| `Started` built twice, destructured fully once; tests only assign fields | TRUE | `connect.rs:253-283` (struct), `:285-295` (`Debug`), `:304-318` `detached`, `:421` `start`; `store_worker.rs:3889-3903`; `started.reconnect = None` etc. (`store_worker.rs:5022`…, `connection.rs:530`) |
| The refresher is started by `go_online` only, never at loop start | TRUE | `store_worker.rs:3909` (`None`); `:4022`, `:4336` |
| `go_offline` has callers beyond the loop | TRUE (added to T4) | `store_worker.rs:4295`, `:4404`; tests `:6951`, `:8669`, `:8678`, `:8713` |
| `StepEvents` is served inline (the registration point) | TRUE | `store_worker.rs:4279-4307` (`other` arm, `try_serve`), `:2950` |
| The TUI's `RunRuntime` is `htui_worker::RunRuntime`, so new `pub` methods need no `run_worker.rs` change | TRUE | `run_worker.rs:39`; `runtime.rs:1342-1350`, `shared.publisher` `:231`, `:1408` |
| `Publisher`, `Publish::publish` (item-filtered), `Unaddressed` | TRUE | `address.rs:169`, `:229-247`, `:75-91` |
| `TuiReplies` sends frames at the subscription's address | TRUE | `run_worker.rs:74-91`, `:59` (`From<RunReply>`) |
| `PgListener` is in the workspace's sqlx | TRUE | `Cargo.toml:83-85` (`postgres`); `Cargo.lock:6325` sqlx-postgres 0.9.0; its `lib.rs:57` |
| `connect_with(&pool)` takes one pool connection; `try_recv` re-`LISTEN`s and answers `Ok(None)` | TRUE | sqlx-postgres 0.9.0 `listener.rs:60-77`, `:176-190`, `:260-331`; a terminated backend's `ErrorResponse` falls to `_ => {}`, then EOF is `UnexpectedEof` (sqlx-core `net/socket/buffered.rs:288`) |
| After a reconnect the backend's `query` is still `LISTEN "htui_hint"` | **FALSE** | `listen` sends `LISTEN "htui_hint"` (`listener.rs:117-121`); the reconnect sends `LISTEN "htui_hint";` (`:503-509`) |
| The dedicated pool can be seeded from the main pool | TRUE | `pg/mod.rs:744` `pool()`, `:52` `CONNECT_TIMEOUT`; sqlx-core `pool/mod.rs:545`, `pool/options.rs:285`, `:300`, `:579` |
| TUI pool is 8 | TRUE | `pg/mod.rs:181`; `docs/htui-worker.md:499` |
| `cache_meta.schema_version` follows `PgStore::schema_version()` | TRUE | `pg/mod.rs:761` |
| Recorder statement: CTE, `ON CONFLICT DO NOTHING`; a fenced batch inserts nothing | TRUE | `pg/write.rs:3557-3609` |
| P1 triggers behave as specified (recorder-shaped insert) | TRUE | probe: 3 rows over 2 steps → 2 `e`; replay → none; fenced → none (`fenced_step` set); chat run → `e - <run> <step>`; 2 updates of a run in one txn → 1 `r`; 2 inserts for one step in one txn → 1 `e`; `run_step` update and `step_permission` insert on a chat run → `r - <run>`; a no-op `UPDATE … SET status = status` hints; `tgtype` 4 + `tgnewtable` vs 21 |
| One `htui_hint_row()` serves all five tables (branch on `TG_TABLE_NAME`) | TRUE | probe: `NEW.item_id` in the untaken branch does not fail on `run_step`/`step_permission` |
| Payload ≤ 112 bytes | TRUE | 1+1+36+1+36+1+36 |
| `run_id NOT NULL` on the four tables; `run.item_id` NULL for a chat | TRUE | `0001:450`, `:474`; `0011:16`, `:49`; `0017:46` |
| No `pg_trigger`/`tgname` in `htui-store` tests | **FALSE** | `migrations.rs:4587-4588`, `:6656-6657` read `trg_item_updated_at`. Neither enumerates triggers, so no existing test breaks |
| T5 can set the lease by SQL | TRUE | `run.executing_box_id` `0001:456`; `run.lease_owner` `0003:42`; `StepFence` `traits.rs:5400` |
| `STEP_PLAN`: `RUN_1`, `done`, 8 rows `seq` 0..7; mirror holds it; mirror `run_step` has `status` | TRUE | `fixtures.rs:1774-1780`, `:2003-2096`; `cache.rs:449-456`; `cache_migrations/0001_mirror.sql:112-118` |
| P4 statuses exist | TRUE | `model/run.rs:168-192` |
| `SessionEvent` lives in `model/event.rs`, re-exported in `model/mod.rs` | TRUE | `event.rs:59`; `mod.rs:153` |
| `Backend::step_events` Online reads Postgres; `writable()` is `Some` only Online | TRUE | `backend.rs:1210-1216`, `:141` |
| On Postgres a step with no rows answers `None` from `step_events` | TRUE | `pg/read.rs:603` (feeds problem 1 below) |
| `ReplayState` is built in one place; header text | TRUE | `chat/mod.rs:177-185` (`step_id`, `transcript`, `missing`), `:746`, `:348-355`; no other `ReplayState` use |
| `Transcript` keeps `fold_thoughts` and `scroll`; `from_rows` applies in order | TRUE | `transcript.rs:214-216`, `:317-323`, `:360` |
| `is_fresh` keys on `(origin, request discriminant)` | TRUE | `app/state.rs:1124-1149` |
| Replay dispatch from the shell | TRUE | `app/update.rs:487-494` |
| Poll constants and `on_refresh` | TRUE | `backlog/mod.rs:117`, `:633-649`; `app/update.rs:29` |
| The 5-refresh poll is pinned only where T3 lists | **FALSE** (amended) | `htui/tests/it/backlog.rs:1735-1737` `TICKS_PER_POLL = 20`, `:1835-1848`, `:1886-1890`, `:1954` |
| `Harness::over_backend` serves inline, no loop, no listener | TRUE | `testkit.rs:133-162` |
| `spawn_with` and `store_worker` are public to the `it` binary | TRUE | `store_worker.rs:3685`; `lib.rs:52`, `:62` |
| Every `it` module the checks name exists; `hints_pg`, `follow_pg` are free | TRUE | `htui/tests/it/main.rs:5`, `:10`, `:14`, `:22`, `:53`, `:57`, `:73`; `htui-agent/tests/it/main.rs:25`; `htui-core/tests/it/main.rs:2`; `htui-store/tests/it/main.rs:3`, `:5`, `:9`, `:10` |
| Worker polls; `RELAY_POLL` 1 s | TRUE | `htui-worker/src/worker.rs:14-18`; `RELAY_POLL` is `htui-agent/src/record/relay.rs:29` |
| The loop's `select!` has room for three arms | TRUE | nine arms (`store_worker.rs:3963-4420`), limit 64 |
| Task file sets: T1∩T2, T3∩(T1∪T2), T3∩T4, T4∩T5 all empty | TRUE | lists above (with `tests/it/backlog.rs` added to T3) |

## Problems needing a decision (fact-check, not amended)

1. **`ReplayState::missing` is not handled.** On Postgres a step with no rows answers `StepEvents { events: None }`
   (`pg/read.rs:603`), so a replay opened on a just-started remote step opens `missing` ("not on this box",
   `chat/mod.rs:182-184`, `:749`). P8 must say what `next` is for `None` (0), and P10 must clear `missing` when a tail
   brings rows; otherwise M2's main scenario shows the wrong sentence.
2. **The first wake's send rule is undefined.** P8 sends "unless no row is new and the state did not change", but a
   new follower has no prior state; T5 expects an immediate `StepTail { live: true }` and P10's header turns
   `following` only on a tail. Pin it (e.g. the first wake always sends).
3. **T5's remote run can be adopted by A.** A's production `RunRuntime` sweeps at loop start (`store_worker.rs:3938-3940`)
   and on its ticker, and adopts runs whose lease lapsed. The harness sets `lease_owner` but not `lease_expires_at`;
   set it well in the future, or B's appends turn `Fenced`.
4. **Finding the listener's backend.** `query = 'LISTEN "htui_hint"'` (T2, T5) matches only the first connection
   (FALSE row above); use `LIKE 'LISTEN "htui_hint"%'` or record the pid.
5. **`r` hints are more frequent than P1 estimates.** Every `run_step` update hints, including the recorder's usage
   write (`set_step_usage`, `pg/write.rs:3634`, "on every call"), not only the 40 s lease refresh. Throttled, so cost only.
6. **A follower outlives a closed replay** until its step stops (`Esc` sends nothing, D40), re-reading every 2 s.
   Bounded to one per origin; accept it or say so in P8.
7. **The loop-start listener is new behaviour.** The refresher is never started at loop start (`store_worker.rs:3909`);
   P7's third bullet adds an asymmetry the brief should name as deliberate (it serves only `detached(Online)` tests).
8. **`query!` nullability.** P3's `LEFT JOIN` makes every `session_event` column nullable; the implementer needs
   `AS "seq?"`-style overrides and the `.sqlx` entry.
