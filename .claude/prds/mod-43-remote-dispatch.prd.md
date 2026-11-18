# MOD-43 — Remote dispatch in the TUI

> Routed as **PRD** by `/handoff-run MOD-43` (C2 and C4 fired, at threshold). Ultracode recommended for
> implement; accepted. Contract: `R-ORCH-11`, `R-ORCH-12`, `R-ORCH-10` (its "offers to dispatch" half),
> `R-TUI-1`, `R-NF-3`. Design inputs: `docs/ANA-16.md` §8 item 4, `docs/ANA-42.md` §7.2 and §8 Q2
> (only a box's own executor drives a run that waits for it; driven targets start here), `docs/ANA-27.md`
> §5.1 T3 (liveness derived from rows). Neighbours: MOD-41 (done, `htui worker`), MOD-12 (done, auto
> mode), MOD-42 (done, permission relay), MOD-130 (done, target record and cascade), MOD-132 (done,
> prepare/collect), MOD-46 (NOTIFY deltas, blocked on this item), MOD-47 (enrolled boxes over a server),
> MOD-108 (clone onto a box), MOD-119/MOD-123 (persistent target settings).

## Problem

A maintainer with a second machine running `htui worker` (installed by `htui provision`) cannot send it
work from the TUI. A run targets the box that started it, a target bound to another box is refused at run
start, and when a run does wait on another box nothing says whether that box's worker is alive: "a run
queued on a worker box with no worker running stays `queued`, and the pane cannot tell you why"
(`docs/htui-worker.md`). Progress made on another box reaches this TUI only through a 5 s re-read of the
run list, and step events are re-read in full. The cost is that `R-ORCH-12` (a must) is half delivered:
the worker exists, but nothing aims work at it, and a person watching a remote run cannot tell working
from stuck.

## Evidence

Facts read from the tree on 2026-11-17 (`hr/MOD-43`); each is re-checked by the plan fact-check.

- **Another box is refused at run start.** `RUNNABLE_KINDS = &[TargetKind::Local]`
  (`crates/htui-core/src/model/target.rs:50`); `run_start_refusal` (`target.rs:239-275`) refuses
  Retired, NotRunnable, **BoundElsewhere** ("target {name} belongs to box {owner}; start the run there
  (MOD-43) or choose another target", `:217-224`), NotReady. `refuse_target` blocks the item with a note
  (`crates/htui-orch/src/engine.rs:1765-1783`).
- **The store already routes a run to its box.** `driver_of` returns `None` for `local` and `enrolled`
  (`target.rs:277-289`); `queued_runs_on_box` and `claim_run` key on
  `COALESCE(executing_box_id, target_box_id)` (`crates/htui-store/src/pg/read.rs:2984-3002`,
  `pg/write.rs:8923-9149`); `claim_run` checks tags on the target box, slots and overlap.
- **The worker claims every 5 s and checks in every 60 s.** `WorkerConfig` (`crates/htui-worker/src/worker.rs:25-35`),
  `sweep_once` (`runtime.rs:2273-2332`), `touch_box` → `box.last_seen_at` with `BOX_HEARTBEAT = 60 s`
  (`crates/htui-store/src/pg/mod.rs:724-732`, `connect.rs:38`; "Nothing reads `last_seen_at` yet").
- **No target choice at run start.** `R` sends `Command::StartRun { item, mode, repo_scope, workspace }`
  with no target (`crates/htui/src/ui/tabs/backlog/detail/runs.rs:986-993`, `crates/htui-orch/src/command.rs:60-70`).
  No target picker exists in `crates/htui/src`.
- **Auto mode admits on one box.** `queue_entry.box_id`, one open `queue_batch` per box
  (`migrations/0016_auto_queue.sql:28-36`); `admit` runs in `sweep_once` and goes through
  `enqueue_with`, so the cascade and refusals apply; the overlay already shows `Elsewhere`
  (`crates/htui-core/src/model/queue.rs:352-361`, `:479-491`).
- **The Runs view polls.** UI tick 250 ms, refresh every 1 s, run list re-read every 5 s while a run is
  active (`crates/htui/src/ui/tabs/backlog/mod.rs:117`, `:639-649`); `step_events` returns all rows of a
  step (`read.rs:582-604`). Push frames come only from this process's `Publisher`
  (`crates/htui-worker/src/views.rs:135-180`); a remote walk produces none here. No `LISTEN`/`NOTIFY` or
  `PgListener` exists in the code.
- **Liveness evidence exists, the vocabulary does not.** `session_event.at`; `run.lease_box_id`,
  `lease_owner`, `lease_expires_at` with `lease_ttl_seconds = 120`, effective refresh 40 s
  (`migrations/0003_orchestration.sql:41-43`, `:135-136`; `crates/htui-orch/src/recover.rs:24-74`);
  `step_permission` open rows (`migrations/0011_permission_relay.sql`); `deadline_seconds`
  (`step_graph_phase`, default `step_deadline_seconds = 7200`); `box.last_seen_at`. No liveness label
  exists in the Runs view. `RunSummary` carries no lease fields or event times
  (`crates/htui-core/src/model/run.rs:1910-2033`).
- **Three backends.** `Backend::{Memory, Online{pg, cache}, Offline{cache}}`
  (`crates/htui-store/src/backend.rs:66-87`); the SQLite mirror drops `run.lease_owner`
  (`cache/refresh.rs:1292`).

## Users

- **Primary:** the maintainer, at a TUI on one box, with one or more other boxes running `htui worker`
  (or another TUI) on the trusted network, sending an item to a box that has the toolchain, the tags or
  the spare capacity, and watching it run from here.
- **Not for:** boxes outside the trusted network or behind NAT (MOD-47's server, trigger-gated), driven
  targets (containers, ssh: they start on this box, MOD-44/MOD-131), team use (`R-USR-3`).

## Decisions (maintainer, 2026-11-17)

- **D1 — A `local` target bound to another box is "a worktree on that box, driven by that box's own
  executor".** It becomes runnable: the run stays `queued` until that box's worker (or its TUI, by the
  box's executor setting) claims it. The `enrolled` kind is untouched and stays MOD-47's.
- **D2 — A one-off "run on…" picker at run start.** A new configurable key opens a box picker listing each
  box with its executor, last-seen age and any missing tags; the choice applies to that run only and is
  recorded as the run's target source. `R` keeps the cascade. A run refused for missing tags offers the
  picker filtered to boxes that have them (`R-ORCH-10`).
- **D3 — Auto mode admits here and runs there.** This box's queue admits in order; each run goes to its
  item's cascaded target, so an item whose target is bound to box B is queued for B and B's executor
  claims it. The batch, its spend cap and the overlay stay on this box.
- **D4 — Three milestones, in order, all in this session:** dispatch, follow, liveness.

## Hypothesis

We believe **a run-start box picker, remote progress pushed by `NOTIFY` hints, and row-derived liveness
labels** will **let the maintainer use a second machine's worker as easily as this box** for **a
maintainer with provisioned worker boxes**. We'll know we're right when **a run started here on box B
completes there, its events appear here within about a second, and a box whose worker is down is named as
such instead of a silent `queued`.**

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Remote run completes | A run sent to box B is claimed by B's worker and reaches `done`, with `target_box_id = executing_box_id = B` | Postgres integration test with two boxes and a real worker process |
| Event latency, hint path | A `session_event` written on B shows in this TUI's Runs view within 1 s (p95) | Test with a live listener, measured from insert to refresh |
| Event latency, hints lost | Within the poll backstop (≤ 5 s) with no listener | Test with the listener disabled |
| Silent queue eliminated | A run queued for a box not seen within its window shows *queued, no worker* with the evidence age | Snapshot/unit tests on the derived label |
| `R-NF-3` | No key-press regression: listening and incremental reads stay off the UI thread | Existing key-latency tests stay green |

## Scope

**MVP (all three milestones):**

- Dispatch: D1 refusal change, with the refusals a remote run still needs (the target box has no checkout
  of a repo the item touches; missing tags; an unknown executor on that box); D2 picker and recorded
  source; D3 auto-mode admission; the Runs and queue views name the box a run waits for.
- Follow: the Runs view reads a step's events from the last `seq` it has, wakes on Postgres
  `LISTEN`/`NOTIFY` hints, and falls back to a poll when no hint arrives or the listener is down; the
  Offline and Memory backends keep their own paths.
- Liveness: per running step *working*, *quiet*, *waiting on you* (count and tool), *overdue*, *unknown*;
  per run *queued, no worker*; each label shows the age of its evidence; the windows are settings.

**Out of scope**

- `NOTIFY` payload deltas between recorder flushes — MOD-46.
- Boxes outside the trusted network, enrolment, a server relay — MOD-47.
- Cloning a repo onto the target box — MOD-108; MOD-43 refuses instead.
- Persistent target settings on item/project/workspace — MOD-119, MOD-123, MOD-116.
- Driven targets (docker, ssh) — MOD-44, MOD-131.
- Moving a queued run to another box after it was queued (the cascade change rule of MOD-130 stands).

## Delivery Milestones

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Send a run to another box | A `local` target on box B is runnable and waits for B's executor; the "run on…" picker starts one; auto mode sends cascaded items there; refusals name the missing checkout, tag or executor | complete | `.claude/plans/mod-43-m1-send-a-run-to-another-box.plan.md` |
| 2 | Follow a remote run | The Runs view follows events by `seq`, woken by `NOTIFY` hints with a poll backstop, on the Online backend; Offline and Memory unchanged | complete | `.claude/plans/mod-43-m2-follow-a-remote-run.plan.md` |
| 3 | Liveness | Per-step and per-run liveness labels derived at read time, with evidence age and window settings | complete | `.claude/plans/mod-43-m3-liveness.plan.md` |

## Open Questions

- [ ] **Checkout on the target box.** Whether a missing `repo_box_path` on box B is refused at run start
  (here) or at claim (on B). TBD — settled in the M1 plan from what `claim_run` and the isolator read.
- [ ] **Window defaults.** *working* vs *quiet* and *queued, no worker* windows. TBD — the M3 plan
  proposes defaults from the lease TTL (120 s) and the box heartbeat (60 s).

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A `NOTIFY` is lost (listener reconnect, a dropped connection) | Medium | Stale view | Poll backstop; re-read from the last `seq` after every reconnect |
| A listener connection per TUI exhausts the pool or `max_connections` | Low | Refused connections | One dedicated connection, outside the pool, per process |
| Clock skew between boxes distorts evidence ages | Medium | Wrong label | Ages computed against the database clock, never the local one |
| Lifting BoundElsewhere lets a run wait forever on a box with no executor | Medium | Silent queue | M3's *queued, no worker*, and the picker shows last-seen age before the choice |
| The remote box lacks the repo checkout | High | Failed claim or walk | Refusal at run start, naming the box and the repo |

---
*Status: complete (2026-11-18), all three milestones on `hr/MOD-43`; write-up `docs/decisions/mod/mod-43.md`.*
