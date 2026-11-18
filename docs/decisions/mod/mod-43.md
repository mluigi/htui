# MOD-43 - Remote dispatch in the TUI (done, 2026-11-18)

**Requirements:** `R-ORCH-11`, `R-ORCH-12`, `R-ORCH-10` (its "offers to dispatch" half), `R-TUI-1`, `R-NF-3`.
**Origin:** ANA-16 (§8 item 4); ANA-42 §7.2 and §8 Q2 (only the enrolled kind waits for its worker; driven targets
start on this box); ANA-27 §5.1 T3 (liveness derived from rows).

**Artifacts:**
- PRD: `.claude/prds/mod-43-remote-dispatch.prd.md` (D1-D4 by the maintainer 2026-11-17; three milestones, all
  complete).
- M1: `.claude/plans/mod-43-m1-send-a-run-to-another-box.plan.md` and briefs (T1-T4, R1a/R1b).
- M2: `.claude/plans/mod-43-m2-follow-a-remote-run.plan.md` and briefs (T1-T5, R1a/R1b; P-FC 1-8).
- M3: `.claude/plans/mod-43-m3-liveness.plan.md` and briefs (T1-T5, R1a/R1b; P-FC 1-7).

All three milestones were built on `hr/MOD-43` in an hr sandbox, to collect.

## What the maintainer can do now

**Send a run to another box (M1).** In the Backlog's Runs pane, `O` (`backlog.runs.start_run_on`, label `run on
box`) opens a picker of this user's machines: each with its executor, `seen <age>` (database clock) and `ready`,
`needs <tags>` or `no checkout of <repos>`. Choosing one starts this run there: the run is `queued` with
`target_box_id` = that box and no driver, and that box's executor (`htui worker`, or its TUI) claims it. The choice is
for this run only (`target_source = picked`, `runs on <box> · picked for this run`); `R` keeps the cascade. A start
refused for missing tags offers the same picker filtered to boxes that have them (`R-ORCH-10`); choosing one unblocks
the item and starts it there. A box that lacks the tags, a checkout of the item's repos, or an executor this build
knows is listed but cannot be chosen, and a picked refusal writes nothing. A cascade level that names a box's own
`local` target sends every run there, auto mode included: this box's queue admits it, the run waits for that box, it
holds no slot here and keeps its batch open.

**Follow it from here (M2).** Postgres triggers send `NOTIFY htui_hint` (ids only) on session events and on run, step,
permission, command, follow-up, collect, integration and plan rows. Each TUI holds one listener connection outside its
pool, probes it after 30 s without a message, and re-reads after every reconnect. The Runs pane re-reads within about a second of a
remote change; the backstop poll is every 4 s. A running step's replay (Enter) follows: it reads new events on hints
and every 2 s, says `following`, and still sends nothing.

**See whether it is alive (M3).** Each running step and queued run carries a two-line label derived at read time, on
the database clock: `● working`, `◎ quiet` (no stored event within `liveness_quiet_seconds`, default 120 s),
`⚠ waiting on you` (open permission requests, count and tool), `⧗ overdue` (past the phase deadline), `? unknown`
(the lease lapsed; `· offline` without a database); a queued run reads `◌ queued` or `⊗ no worker` when the box's
executor has not checked in within `liveness_no_worker_seconds` (default 150 s), naming the box and the age.
Both windows are in Settings › Queue.

## What was built

### M1 - Send a run to another box (`353ef8d5`..`0b0acacf`, R1 `c93935ab`..`15d49fd1`)

- Migration `0046_box_local_target`: a machine box may hold one `local` target bound to it (`uq_target_local_box`,
  `NULLS NOT DISTINCT`), and `run.target_source` gains `picked`. Not mirrored newly (the cache has no CHECKs).
- Store: `box_target(box)` gets or creates the box's local target (`FOR NO KEY UPDATE`, a name clash retried with
  `<hostname> (<8 hex>)` in a savepoint); `box_choices(item)` lists machines with executor, `last_seen_at`, missing tags
  and missing checkouts, `at` on the database clock. `WorkerStore` gains `box_row`, `local_target`, `repo_paths`.
- Engine: `run_start_refusal` lets a `local` target on another box through and refuses `UnknownExecutor`;
  `driver_of` names no driver for `local`; `NoCheckout` refuses a repo the box has no checkout of (one read);
  `Command::StartRun.on` and `Engine::enqueue_on` (returning the written run); a picked start runs every refusal
  against an in-memory binding and writes the target row only right before `create_run`; both `start_run`s answer
  `Started { Queued }` for a run queued elsewhere without a re-read.
- TUI: the `O` key and `RUNS_PICK` stack, `runs/run_on.rs`, the missing-tags offer, `target_line`.
- Conformance `CASES` 397; key catalogue 259.

### M2 - Follow a remote run (`a7127e37`..`79570a64`, R1 `34155f83`..`1dbefedf`)

- `ReadStore::step_tail(step, from)` on every backend (status and rows in one statement on Postgres).
- Migration `0047_run_hints`: statement-level triggers, one hint per step per insert, nothing for conflicting or
  fenced batches; row triggers on eight run-keyed tables. `htui_store::hints`: `HintListener` with its own connection,
  the 30 s probe, reconnect outside the probe timeout, `Heard::Listening` → catch-up.
- `FrameKind::{Hinted, Events}`, `publish_hint`; the Runs pane takes them; `REFRESHES_PER_RUNS_POLL` 5 → 4.
- `crates/htui/src/follow.rs`: the 250 ms hint batch, followers (a gap in the opening read is permanent; one opened
  while following is read from until it fills or `GAP_PATIENCE`, 10 min, passes), parked while offline and woken on
  reconnect; the Chat replay merges tails and rebuilds on a late row.
- `READ_CASES` 16; end-to-end `follow_pg` (p95 under 1 s with hints, under 5 s without).

### M3 - Liveness (`b6d359df`..`5620334c`, R1 `a61fe757`..`1c05e9e4`)

- `htui_core::model::liveness`: evidence, the rule order (lease, open requests, overdue, working, quiet), windows from
  `app_setting`, the deadline read total on both stores (only whole numbers in `u32`).
- Migration `0048_liveness_evidence`: `session_event.stored_at` (database clock; default set after the column is added,
  so no rewrite and no insert change) and `box.executor_seen_at`, stamped by `touch_box(id, role)` only when the beating
  process is the box's executor. The TUI beats at loop start, Memory beats too (the demo's own box reads seen).
- `WriteStore::liveness(item)` on every backend; `StoreReply::RelayView.live`; the Runs pane's two-line labels; a
  failed liveness read clears the labels rather than freezing their ages.
- Conformance `CASES` 398; end-to-end `liveness_pg` (ages bounded by measured wall time).

## Decisions

- D1 (maintainer): a `local` target bound to another box means "a worktree there, driven by that box's executor";
  `enrolled` stays MOD-47's.
- D2: a one-off picker key; the choice is for this run only. D3: auto mode admits here and runs there. D4: three
  milestones, one session.
- M1 answers: refuse a missing checkout and file the headless follow-up (MOD-182); the auto-mode tag pre-filter stays
  on this box (MOD-44); a picked refusal writes nothing; a box's target row is created on first pick.
- M2 answers: a 4 s backstop poll; the replay follows a live step.
- M3 answer: *no worker* reads `box.executor_seen_at`, not `last_seen_at` (a TUI on a worker box keeps the latter
  fresh while the worker is down).

## Pins and coordinates

Migrations `0046_box_local_target`, `0047_run_hints`, `0048_liveness_evidence` (renumber at collect if main moved);
conformance `CASES` 398, `READ_CASES` 16; key catalogue 259; app settings `liveness_quiet_seconds`,
`liveness_no_worker_seconds`; NOTIFY channel `htui_hint`.

## Verification

Full gate on `hr/MOD-43` at `1c05e9e4`: 9,980/9,980 tests, every step passed. Earlier milestone gates failed only on
the known `cache::the_spawned_refresher_passes_and_follows_the_scope` load flake. rust-reviewer ran once per
milestone; every finding was fixed in one round with a fix-round verifier (M2's R1a verifier caught a reconnect that
skipped the catch-up, repaired in `46f19732`). Deferred: re-applying a long chat log on each late row is CPU on the UI
thread (M2 review, low 9), to measure. Owed on the host: `scripts/hr collect MOD-43`, the merged-tree Postgres gate,
a two-machine run with a real `htui worker`, and the Windows build. Seen in passing, not this item's:
`cargo test -p htui-core --lib` without features does not compile (`crate::fixtures` in `model/run.rs` tests).
