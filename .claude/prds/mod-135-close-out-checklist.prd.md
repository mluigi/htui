# MOD-135 - Close-out checklist

Source: `HANDOFF.md` MOD-135; ANA-34 §5.6 B, §7.6, §10.1, §10.6 (accepted with ANA-34 §8 Q8, Q11). Requirements:
`R-TUI-9`, `R-ENT-8`, `R-ENT-15`, `R-ID-6`, `R-MCP-2`. Routed PRD by `/handoff-run` (C2, C4).

## Problem

A finished item today only closes when the maintainer remembers to open the Runs pane and press close-out. Nothing
says "this item is finished and waits for you to close it"; the close-out offers a resolution picker and nothing else.
It does not show what landed where, it ignores the item's suspect requirement citations, it never flags a parent
closed over open children, and resolution `done` can be chosen while the run's work has not landed on the remote
(MOD-133's `push`/`pull_request` modes). The cost: finished items pile up open, dependants wait on a close that never
comes, suspect citations stay suspect, and "done" can mean "done but not delivered".

## Evidence

- ANA-34 §2.2 (read from code): "There is no checklist. Close-out creates no follow-up, never touches suspect
  citations, and its only choice is the resolution picker." `WriteStore::reconfirm` exists but close-out never calls it.
- MOD-144 added the derived state `done` ("finished, close-out waiting") but no waiting-on-you row carries it.
- MOD-133 added integration records (`pending`, `landed`, `pr_open`, `pr_merged`, `pr_closed`, `refused`); close-out
  does not consult them for `done`.

## Users

- **Primary**: the maintainer at the TUI, working the waiting-on-you list after runs finish (manual or auto mode).
- **Later consumers** (not in this item): MOD-136's coordinator agent (writes proposals into the checklist), MOD-154's
  typed status request (the proposed resolution), MOD-161 (related items beside follow-up drafts).
- **Not for**: agents. No agent closes an item, and nothing an agent wrote is applied without a person's acceptance
  (`R-ID-6`).

## Hypothesis

We believe a deterministic close-out checklist, surfaced as a `CloseOut` waiting row and confirmed once, will make
every finished item reach `closed` with a resolution that matches what landed, and with its suspect citations dealt
with, for the maintainer. We'll know we're right when every open item whose latest graph run is `done` and whose work
has settled shows a `CloseOut` row, and close-out refuses `done`/`concluded` unless every integration record of that
run is `landed` or `pr_merged`.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Finished, settled items with a `CloseOut` waiting row | 100% (Pg, MemStore, cache alike) | store conformance tests over the waiting-rows query |
| `done`/`concluded` closed with an unlanded record | 0 | store tests: close-out refused with a typed reason, all three stores |
| Auto mode closes an item | never | orch test: an auto-mode walk ends at the `CloseOut` row, item still `open` |
| Suspect citations accepted on the checklist re-confirmed in the close-out transaction | all, atomically | store test: close-out failure leaves citations untouched |

## Scope

**MVP** (M1 + M2): the `CloseOut` waiting reason; a deterministic checklist (each run's integration outcome, the
proposed resolution from `Resolution::default_for`, every suspect citation with re-confirm or leave, a parent closed
with open children flagged); one typed-key confirmation that closes and writes the accepted re-confirmations in one
transaction; `done`/`concluded` require landed work; auto mode never closes.

**Out of scope**
- Follow-up item drafts and the draft store - M3, on MOD-112's `item_create` draft store once `hr/MOD-112` is merged
  (maintainer decision 2026-11-18). M3 stays open on the HANDOFF line until then.
- A coordinator agent's proposals (resolution with rationale, amend proposals for citations) - MOD-136.
- A typed status request as the proposed resolution - MOD-154 (blocked on this item).
- "Amend" for a suspect citation: amending a requirement is a requirement draft (`R-ENT-14`), proposed by MOD-136's
  agent; the checklist offers re-confirm or leave.
- Opening or following pull requests - MOD-134 (records reach `pr_open`/`pr_merged` only once it lands).

## Decisions taken at the PRD

- **D1. When the `CloseOut` row appears.** The item is `open`, has no live graph run, its latest graph run finished
  `done`, and none of that run's integration records is `pending` or `refused`. A `refused` record keeps MOD-133's
  `Landing` row (retry with `Unblock`) instead, so one item never shows two rows for one cause; a `pr_open` record
  means "not settled yet", so no row either. Close-out stays reachable from the Runs pane in every state the close-out
  law already allows (e.g. `withdrawn` over a refused landing).
- **D2. Landed means the run's records.** `done`/`concluded` require every integration record of the latest graph run
  to be `landed` or `pr_merged`; a `local`-only run has no records and passes. Other resolutions are unaffected
  (ANA-34 §7.6).
- **D3. Requirement text.** `R-TUI-9` takes ANA-34 §10.1's final text and `R-ENT-15` gains §10.6's sentence, both
  accepted with ANA-34 §8 Q11 (MOD-133 applied §10.2 and §10.9 on the same footing).

## Delivery Milestones

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Close-out law and the `CloseOut` row | Finished, settled items appear on the waiting-on-you list as `CloseOut`; close-out refuses `done`/`concluded` over unlanded work; a deterministic checklist read is available from every store; auto mode stops at the row | complete | `.claude/plans/mod-135-m1-close-out-law-and-row.plan.md` |
| 2 | The checklist in the TUI | Opening a `CloseOut` row (or close-out from the Runs pane) shows the checklist: integration outcomes, proposed resolution, suspect citations with re-confirm/leave, open-children flag; one typed-key confirmation closes and re-confirms atomically; `R-TUI-9`/`R-ENT-15` text updated | complete | `.claude/plans/mod-135-m2-checklist-in-the-tui.plan.md` |
| 3 | Follow-up drafts | The checklist lists follow-up item drafts from MOD-112's draft store; accepted ones are created as items in the close-out transaction | in-progress | `.claude/plans/mod-135-m3-follow-up-drafts.plan.md` |

## Open Questions

- [x] M3: the shape of MOD-112's draft store - answered from code (2026-11-18, M3 plan): one online-only,
  unmirrored `item_draft` table; a draft belongs to its proposing run (the item is the run's item); `DraftStore`
  (a `WorkerStore` supertrait) accepts in one transaction (mint, mark accepted, a person's `origin` link). M3 adds
  `DraftStore::close_out_with_follow_ups` and leaves `CloseOutChecklist`/`CloseOutAccept` unchanged (MOD-112 D8).

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Waiting-rows query diverges across Pg, MemStore and the SQLite cache | M | M | one conformance test set run against all three, as MOD-144/133 did |
| A new migration collides with parallel runs (MOD-112, MOD-166, others) | H | L | number at collect; renumber on merge (memory: count pins move) |
| New waiting row moves many TUI snapshots (demo fixture has a `done` item) | H | L | review each moved snapshot; keep demo changes minimal |
| Close-out + re-confirm atomicity across stores | M | M | one store write taking the accepted checklist, tested for rollback |

---
*Status: M1-M2 complete on hr/MOD-135 (2026-11-18); M3 waits on MOD-112's draft store.*
