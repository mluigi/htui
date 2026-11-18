# MOD-143 — Subgraph nodes: one graph runs several items

Source: HANDOFF.md MOD-143; design `docs/ANA-33.md` §6.9 (option B adopted), §7.9, §10. Requirements `R-ORCH-1`
("one graph may run several items, each as a subgraph"), `R-ORCH-9` (overlap, per-box limit), `R-ORCH-14` (a
child's work is integrated when its run completes). Routed PRD by /handoff-run (C2, C3, C4).

## Problem
A person with an umbrella item (an epic whose work is split into child items through the `parent` link) has to
start and watch every child's run by hand: no graph can say "run each of these items through this graph, then
continue". `R-ORCH-1` promises it and ANA-33 settled the design (one ordinary child run per item, the parent
waits), but nothing implements it, so the umbrella item's own graph cannot express "after all children are done,
review the whole".

## Evidence
- `R-ORCH-1` (amended 2026-10-15) requires "one graph may run several items, each as a subgraph"; ANA-33 §8
  decisions were accepted 2026-10-18.
- Assumption — the maintainer's own umbrella items are the demand; needs validation via a first real epic run.

## Users
- **Primary**: the maintainer running htui on an umbrella item whose children are filed with the `parent` link,
  who wants one graph run to drive them and to continue once they are done.
- **Not for**: a planner agent choosing items at run time (needs MOD-140's planner tools); nested subgraphs
  (depth is 1); the coordinator's cross-item scheduling (ANA-41).

## Hypothesis
We believe a **`subgraph` node that starts one ordinary child run per child item and waits for them** will **let
one graph run an umbrella item end to end** for **the maintainer**. We'll know we're right when **a graph with a
subgraph node over an item with N children produces N child runs (each claimed, run and closed out like any
run), the parent resumes after the last one and follows its edges, and a crash at any point re-creates no child
twice.**

## Success Metrics
| Metric | Target | How measured |
|---|---|---|
| Children run as ordinary runs | every child run passes the normal claim (lease, overlap, slot) and close-out | engine tests over the fake and Postgres stores |
| Parent holds no slot while waiting | a box with a limit of 1 runs parent + N children to completion | engine test |
| Idempotent recovery | no duplicate child for any crash point | recovery tests per crash window; `UNIQUE (parent_step_id, item_id)` |
| Completion rule | node `done` iff every child `done`; any child `failed` fails the node | engine tests |

## Scope
**MVP**
- Storage: `run.parent_run_id`, `run.parent_step_id`, `UNIQUE (parent_step_id, item_id)`; a new run status
  `waiting` (maintainer decision 2026-11-18, ANA-35's recommended name); the node's child-graph reference and item
  source on the stored graph; the cache mirror of the new run columns and status.
- The `subgraph` node in the frozen snapshot: the child graph frozen at the parent's resolve, and an item source.
  The **children** source (the item's `parent`-link children) ships end to end; a **planner** source variant exists
  and is refused at resolve as not yet runnable until MOD-140 (maintainer decision 2026-11-18).
- Engine: one child run per item through the normal claim, capped by `max_child_runs`; the parent moves to
  `waiting` and releases its per-box slot while it waits only on children; the parent is woken when its children
  are terminal and re-admitted against the slot; node `done` when every child is `done`, a failed child fails the
  node, which then follows its edges; idempotent recovery; depth 1 (a child graph holding a subgraph node is
  refused at resolve).
- Authoring through the stored graph (`replace_graph` and its validator) only; the graph editor shows the node
  read-only (maintainer decision 2026-11-18).

**Out of scope**
- The planner-named item source — needs MOD-140's planner tools; recorded on MOD-140.
- The graph editor's subgraph node form — a follow-up MOD filed at close-out.
- The Runs pane's parent/child tree — MOD-142 owns the runs pane.
- Integrating each child's work — already per run (MOD-133's integration records at `finish_run(Done)`).
- Depth > 1.

## Delivery Milestones
| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Storage and snapshot | Runs can be linked parent/child, `waiting` exists in both stores and the mirror, and a graph with a subgraph node stores, resolves and freezes (depth and planner-source refusals included) | complete | `.claude/plans/mod-143-subgraph-nodes.plan.md` |
| 2 | Engine: create, wait, wake | A run over an umbrella item starts its children, waits without a slot, resumes after them and follows its edges; crash recovery re-creates nothing | complete | `.claude/plans/mod-143-subgraph-nodes.plan.md` |
| 3 | Surfaces and docs | `waiting` is labelled in the TUI, the editor shows the node read-only, CONCEPTS/REQUIREMENTS/HANDOFF follow-ups recorded | complete | `.claude/plans/mod-143-subgraph-nodes.plan.md` |

## Open Questions
- [x] Item source without MOD-140 — children now, planner variant refused (maintainer, 2026-11-18).
- [x] Wait state — new `waiting` run status (maintainer, 2026-11-18).
- [x] Authoring — store only, editor form is a follow-up MOD (maintainer, 2026-11-18).
- [ ] A child item that already has a live run, or is already done — TBD by the plan against `uq_run_item_live`
  and item states; default: done children are skipped, a busy child refuses the node with a named failure.
- [ ] Overlap between a waiting parent and its own children on the same repo — TBD by the plan; a waiting parent
  that still counts in the overlap predicate would refuse its own children.
- [ ] Stop/cancel of a parent (and of a child) — TBD by the plan; default: cancelling the parent cancels its live
  children, stopping it stops them.

## Risks
| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A new `RunStatus` misses an exhaustive match across crates | High | Workspace build breaks mid-lane | Foundation task owns every match arm (memory: enum-variant plans) |
| Parent waking past the box limit (resume does not re-check the slot today) | Medium | Box over-commits | Wake goes through a slot-checked admission |
| Parent deadlocks with its children on overlap | Medium | Children never start | Plan settles the parent↔child overlap rule; a test with shared repo |
| Migration number collides with parallel branches | High | Renumber at merge | Take the next free number on this branch; renumber at collect |
| Crash between child creation and the parent's status move | Medium | Duplicate or orphaned children | `UNIQUE (parent_step_id, item_id)` and re-derive from rows on recovery |

---
*Status: COMPLETE — all milestones built on `hr/MOD-143` (2026-11-18); write-up `docs/decisions/mod/mod-143.md`.*
