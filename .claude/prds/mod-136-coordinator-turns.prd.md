# MOD-136 — Coordinator turns and the workspace scope

> Origin: `HANDOFF.md` MOD-136 (from ANA-34, `docs/ANA-34.md` §7.1, §7.2, §7.7, §9 P4, §10.10, §10.11; amended by
> ANA-35 §9 and ANA-38's §7.2 amendment; design input from ANA-36 §7.2, §7.4).
> Requirements: `R-ORCH-14`, `R-TUI-6`, `R-MCP-2`, `R-ID-6`, `R-ENT-14`.
> Routed PRD by /handoff-run (C2 new run kind and item-less scope variants, C4 breadth across store, orch, MCP, TUI); ultracode accepted for implement.

## Problem

The coordinator of `R-ORCH-14` is half built. Its deterministic core already exists: MOD-133 lands a finished
run's work, MOD-135 opens the close-out checklist, and MOD-154 turns status requests into typed proposals. The
agent part does not exist. No agent can be asked "what is left in this project?", draft the follow-ups of a
finished item, or propose its resolution. `R-TUI-6` says "coordinators always take messages", but there is
nothing to message. Three things block it in the tree. Every run is a `graph` run on an item or a `chat` run
with no role. Every waiting row needs an item. An MCP session without an item gets almost no tools. The result:
the checklist only ever shows default proposals, every follow-up must be written by hand, and MOD-121 cannot
build its coordinator chat groups.

## Evidence

Tree facts (`file::symbol`):

- `crates/htui-core/src/model/run.rs::RunKind` has `Graph` and `Chat` only; `0001_init.sql:451` checks
  `run.kind IN ('graph','chat')`.
- `crates/htui-core/src/model/run.rs::ChatRunSpec` mints an item-less run plus one step on `project_id`. It is
  the only item-less run writer (`WriteStore::start_chat_run`). `run.rs::NewRun` (graph) always has an item.
- `0052_subgraph_nodes.sql` recreates `uq_run_item_live` `WHERE kind = 'graph' AND status IN (…live…)`, so a new
  kind is outside it already.
- MOD-147 M2 (`docs/decisions/mod/mod-147.md`): a workspace's scope row (`@<slug>`, type `workspace`) owns runs
  that carry its `workspace_id`. A workspace delete is refused while a scope-row run is live.
- `crates/htui-orch/src/tools.rs::ToolScope`: `item_id: Option<ItemId>` (`None` = a fresh chat),
  `workspace_id` for reads only, and `toolbox_writes` as a precedent for a role flag. There is no coordinator
  role.
- `crates/htui-mcp/src/tools/mod.rs::ToolDef.advertised`: a per-scope predicate decides advertisement. There
  are 20 tool modules today (reads, `item_create`, `requirement_propose`, `item_status`, `item_link`,
  commands, `toolbox_add`).
- `crates/htui-orch/src/tools.rs::ASKING_TOOLS`: `command_run`, `command_start`, `command_cancel` and
  `permission_prompt` ask a person under the default `ask` policy. This is the "permission card" path.
- `crates/htui-worker/src/views.rs::WaitingRow`: `item: ItemId` is required. `WaitingReason::{Draft,
  RequirementDraft, StatusRequest}` already own no run. Permissions from a chat run are never listed
  (ANA-34 §2.6).
- `crates/htui-core/src/reads.rs::whole_item` and `ItemRead` are the read assembly MOD-112 M1 built for
  MOD-136 to share.
- `crates/htui-core/src/store/draft.rs::DraftStore` holds item drafts, requirement drafts and status requests.
  `item_draft` (0050) is keyed on the proposing `run_id`/`step_id` and has no target-item column.
  `status_request` (0059) carries the target `item_id` and the proposing `run_id`.
- `crates/htui-orch/src/engine/sweep.rs::Engine.close_out_preview` lists follow-ups from `run_drafts` of the
  item's own runs and the newest pending `closed` status request. A draft from a coordinator run would never
  appear there.
- `crates/htui-core/src/model/closeout.rs::CloseOutAccept` carries only the re-confirmations a person made.
  No store shape exists for a proposed re-confirmation.
- `propose_link` (`crates/htui-store/src/pg/write.rs`) writes a live link. MOD-155's pending state is still
  open in `HANDOFF.md`.
- `crates/htui/src/agent_worker.rs::AgentRuntime` ("every live chat this process owns") and
  `agent_worker/chat.rs::AgentRuntime.start` (project, agent, model, opening) host TUI chats, and those chats
  die with the TUI. `crates/htui/src/ui/tabs/chat/mod.rs::ChatTab` holds one session (MOD-103 and MOD-121 are
  open).
- `crates/htui-agent/src/driver.rs::DriverCaps.resume` and `crates/htui-orch/src/promote.rs::StepResume`
  (`Reopen` / `FreshWithHandoff` / `Rerun`) are the existing pattern: resume the session, else start fresh
  with a handoff.
- `crates/htui-worker/src/runtime.rs::sweep_once` and `WriteStore::claim_run` are the executor's lease-hosted
  work. `model/liveness.rs::a_chat_run_and_a_promoted_step_skip_the_lease_rule`: chat runs are exempt from
  the lease rule, but executor-hosted turns must not be.
- `crates/htui-core/src/prompt/settings.rs::SettingKey`: `light_model` (MOD-164) is App-only, the one-shot
  memory-capture model. No setting names a coordinator agent.
- Cross-process channels exist: `run_command` `follow_up` (0017, MOD-70) and `step_permission` (0011,
  MOD-42). There is no LISTEN/NOTIFY.
- `R-TUI-6`'s text does not yet carry ANA-34 §10.10's sentence ("a message to a coordinator always opens a
  turn … resumes, or is reseeded"). `R-MCP-2` already carries §10.11.

No usage data: htui is in development with one maintainer. Assumption: short, store-seeded turns are enough for
the proposals the checklist needs. This is validated by M3's live smoke on the host.

## Users

- **Primary**: the maintainer. They message a project's or workspace's coordinator ("what is still open in
  `api`?", "draft the follow-ups for FEAT-9"), and they find an item's close-out checklist already filled with
  proposals.
- **Secondary**: the coordinator agent itself, which reads the rows below it and proposes through tools. MOD-121
  consumes the coordinator runs as chat groups.
- **Not for**: item work (the coordinator does none, `R-ORCH-14`); choosing which work to do next on its own,
  or cross-project landing (ANA-41); integration, credentials, merging or closing (the deterministic core, never
  the agent).

## Hypothesis

We believe that **coordinator turns (item-less runs of kind `coordinator`, owned by a project or a workspace's
scope row, seeded from the store, with tools that only read and propose)** will **fill the close-out checklist
and answer the maintainer's questions about a project without any agent text reaching a status, a link, the
scheduler or a prompt before a person accepts it**, for **the maintainer running several projects**.
We'll know we're right when **a message opens a turn that reads the project's runs and waiting rows and leaves
a follow-up draft on an item's checklist, a finished item's checklist arrives with a coordinator's proposed
resolution, and a second message resumes or reseeds the same conversation** — with `R-ID-6` conformance cases
proving no reader outside the checklist and the waiting list sees an unaccepted proposal.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Coordinator runs never disturb item-run readers (latest graph run, readiness, `uq_run_item_live`, close-out law, liveness counts, `working` count) | 0 regressions | store conformance over MemStore and PgStore with coordinator runs planted |
| Item-less waiting rows (a coordinator's permission or request) | listed, revealed, answered; counts unchanged for item rows | worker `waiting` tests, `htui waiting --json` snapshot |
| Coordinator tools advertised only to coordinator scopes, writes fenced, scrubbed and pending | every tool covered | MCP per-scope `tools/list` snapshot plus fenced-write conformance |
| Proposals reach the checklist and nothing else | follow-up, resolution and re-confirm proposals appear on the target item's checklist; no `ReadStore` read, prompt, scheduler or index reads them | orch close-out preview tests plus `R-ID-6` conformance |
| Turn lifecycle | a message opens a turn; the next message resumes (`caps.resume`) or reseeds; a checklist turn runs under a lease in the executor and survives a TUI exit | fake-driver orch tests; one live agent smoke owed on the host |
| Workspace coordinator | aggregates member projects' waiting rows and integration states, relays a message to a project coordinator, integrates nothing | orch and MCP tests on a two-project workspace fixture |

## Scope

**MVP**: the four milestones below. They cover the run kind and item-less scope variants, the coordinator's
tools, turn hosting in the TUI and the executor, and the workspace coordinator's follow-and-relay.

Decisions taken in this PRD (each already settled upstream):

- **Propose versus dispose** (ANA-34 §7.1, Q1). The agent part only proposes: follow-up drafts, a resolution, a
  re-confirm or amend of a suspect citation, enqueue and link requests. It never holds a push or forge
  credential, never merges, never resolves a conflict, never closes an item. A project without a configured
  coordinator agent gets the deterministic checklist alone.
- **Turns, not a resident session** (ANA-34 §7.2, Q3). Each turn is recorded as a run of the new kind
  `coordinator` with no item. A person's message is hosted by the TUI that sends it (today's chat path). A
  checklist that wants proposals opens a turn hosted by the executor under a lease, like a graph step. A turn
  resumes the previous turn's session where `DriverCaps.resume` holds, else it is reseeded from the store.
  "Always take messages" means a message always opens a turn.
- **Ownership** (ANA-35 §9, §7.5; MOD-147). A project coordinator's runs belong to the project. A workspace
  coordinator's runs belong to the workspace's scope row through `run.project_id`. There is no nullable
  `project_id` and no `workspace_id`-xor-`project_id` check. The runs still have no item, so the item-less
  `ToolScope` and `WaitingRow` variants stay.
- **`uq_run_item_live` is untouched.** It already indexes only `kind = 'graph'` (0052).
- **Children without a parent link** (ANA-34 §7.7). A project coordinator's children are its project's item
  runs (`run.project_id`). A workspace coordinator's children are its member projects' coordinators.
- **Reads share `htui_core::reads`** (ANA-36 §7.2) with MOD-112's `item_read` and run listing. The read rules
  of ANA-36 §7.4 apply: scope from the token, the author marked, the budget fitted, scrubbed fail-closed.
- **Link requests use MOD-155's pending state**, not a live `propose_link` (ANA-36 §7.2; MOD-155's own text).
  They are left out of M1–M3; M4 adds the link-request tool only if MOD-155 has landed by then, else it moves
  to MOD-155 (D3). Enqueue requests go through a permission card (ANA-34 §7.1: "an enqueue … through a permission card").
- **The seed** reads the scope's active, non-suspect memory entries (MOD-163) from rows, outside `R-PRM-3`'s
  ladder (ANA-38's amendment to ANA-34 §7.2).
- **Version-one workspace coordinator follows and relays** (ANA-34 §7.7, Q10). It aggregates waiting rows and
  integration states, routes messages to a project coordinator, and proposes cross-project drafts (a follow-up
  in a sibling project, a workspace requirement split as a requirement draft, `R-ENT-14`/`R-ENT-15`). It
  integrates nothing.
- **Requirement changes are drafts** (`R-ENT-14`). The coordinator reuses MOD-118's `requirement_propose`
  draft store rather than a new path.
- **Auto mode still never closes** (ANA-34 §7.6). A checklist turn's proposals wait on the `close-out` row
  like any other.

**Out of scope**
- The chat groups list, archived transcripts and the htui agent: MOD-121 (it consumes this item's coordinator
  runs). Chat per session: MOD-103.
- Choosing which work starts next, autonomy beyond a permission-carded enqueue, and cross-project landing:
  ANA-41.
- Forge, push credentials, PR polling: MOD-134. Integration records: MOD-133 (done).
- Building the pending link state itself: MOD-155.
- Telling sessions about their tools (`initialize.instructions`, typed `structuredContent`): MOD-151. The
  coordinator's tools get descriptions in the same table so that MOD-151 picks them up.
- `CONCEPTS.md` §10.12's refinement: not part of this item (`R-TUI-6` §10.10 was applied 2026-11-27, D9).

## Delivery Milestones

<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Coordinator runs and item-less scopes in the store | A run of kind `coordinator` (CHECK, `RunKind`, every exhaustive match across crates) can be minted with no item, owned by a project or a workspace's scope row. A run plus its turn step is written like a chat's, with the agent, model and opening recorded. Every graph-run reader skips it: latest graph run, readiness, close-out law, liveness, `working` counts, cache mirror. The live-turn rule per owner holds. A workspace delete still refuses while one is live. `ToolScope` gains an item-less coordinator role naming its owner. `WaitingRow` gains an item-less variant, so a coordinator turn's permission request or proposal is listed, revealed and answered, in `htui waiting --json` too. A per-project and per-workspace coordinator agent/model setting exists, unset meaning no agent part. | complete | `.claude/plans/mod-136-m1-coordinator-runs.plan.md` |
| 2 | Coordinator MCP tools | Advertised only to a coordinator scope. Reads list the runs (with integration states) and waiting rows below the coordinator through `htui_core::reads`. Fenced, scrubbed and pending writes cover: a follow-up item draft *for* a target item, shown on that item's close-out checklist; a proposed resolution for an item below (MOD-154's `status_request`), the checklist's `(proposed)` choice; a proposed re-confirm or amend of a suspect citation, shown on the checklist line and written only by the person's existing re-confirm; and an enqueue request that runs the engine's deterministic `start_run` only after a permission card is allowed. A coordinator turn's drafts are listed as item-less waiting rows, with `propose_draft`/`propose_requirement_draft` relaxed for coordinator runs only (moved from M1: both refuse any item-less run today). No reader outside the checklist and the waiting list sees an unaccepted proposal (`R-ID-6` conformance). | complete | `.claude/plans/mod-136-m2-coordinator-tools.plan.md` |
| 3 | Turn hosting: TUI messages and checklist turns | From the TUI, a person opens their project's or workspace's coordinator conversation and sends a message. This opens a coordinator turn hosted by the TUI's `AgentRuntime`, seeded from the store (the rows below it, integration states, open close-out rows, memory entries, the previous turns' tail when reseeding) and resumed from the last turn's session when `caps.resume` holds. When an item's `close-out` row appears in a project with a configured coordinator, the executor opens one checklist turn for it under a lease, which survives the TUI closing. A message during a live turn reaches that turn instead of opening a second one. | complete | `.claude/plans/mod-136-m3-turn-hosting.plan.md` |
| 4 | Workspace coordinator: follow and relay | The scope row's coordinator reads its member projects' waiting rows and integration states and relays a message to a named project coordinator, opening a turn there that is marked as relayed (carrying no consent). It proposes cross-project drafts: a follow-up in a sibling project, or a workspace requirement split as a requirement draft. It integrates nothing. The coordinator runs per scope are listable as MOD-121's groups (workspace coordinator, one per project). If MOD-155 has landed, the link request rides its pending state (D3; MOD-155 had not landed, so the tool moved to MOD-155). | complete | `.claude/plans/mod-136-m4-workspace-relay.plan.md` |

## Decisions taken with the maintainer (2026-11-27)

The draft's nine open questions, each accepted as recommended:

- **D1 Coordinator agent setting.** A new setting `coordinator` `{agent_id, model}` on the project rung of the
  settings ladder (the workspace's scope row for the workspace coordinator), edited in Settings, unset by
  default: no agent part, the checklist alone. (`light_model` is App-only and has no MCP tools.)
- **D2 Automatic checklist turns.** The executor opens one per item's settled latest graph run, idempotent on
  (item, run), never re-opened automatically; a person may ask for another from the checklist.
- **D3 Link requests.** M1–M3 ship without them; M4 adds the link-request tool only if MOD-155 has landed by
  then, else it moves to MOD-155.
- **D4 One live turn per owner.** A partial unique index on `run(project_id) WHERE kind = 'coordinator' AND`
  live; a message during a live turn goes to it as a `run_command` `follow_up`.
- **D5 Drafts on the target item.** A nullable target-item column on `item_draft`, set by the coordinator's
  draft tool and read by the close-out preview beside the item's own runs' drafts.
- **D6 Proposed re-confirmations.** A small online-only pending row shaped like `status_request` (target item,
  citation, version seen, proposing run and step, rationale), read only by the close-out preview; the person's
  re-confirm stays the only write; an amend goes through `requirement_propose`.
- **D7 Entry point before MOD-121.** One rebindable action opens the focused project's or workspace's
  coordinator conversation in today's single-session Chat tab.
- **D8 Workspace relay.** The relay opens a turn in the target project coordinator with the message marked as
  relayed (no consent, ANA-36 §7.4 rule 10); one hop, no automatic relay back; the reply reaches the workspace
  coordinator through its next seed.
- **D9 `R-TUI-6`.** ANA-34 §10.10's sentence applied to `docs/REQUIREMENTS.md` (2026-11-27).

## Open Questions

None open.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A `match` on `RunKind` or a `kind = 'graph'`/`'chat'` assumption is missed and a coordinator run is read as an item run (readiness, liveness, `latest_graph_run`, activity trigger, `working` count) | High | High | M1 owns every exhaustive match across crates (enum-variant rule); a conformance case plants a coordinator run beside each graph-run reader; audit the SQL `kind` predicates in the plan's fact-check |
| A proposal leaks into a reader before acceptance (`R-ID-6`) | Medium | High | Online-only pending rows (the `item_draft`/`status_request` precedent), no `ReadStore` read, conformance case per proposal kind |
| Checklist turns cost a session per item, or loop | Medium | Medium | One turn per settled run (Q2), one live turn per owner (Q4), one-hop relay (Q8), the existing per-run usage cap |
| An item-less `WaitingRow` breaks the overlay's `Enter` reveal, sort or counts | Medium | Medium | A variant that owns no run (the `Draft`/`StatusRequest` precedent); insta run over waiting snapshots |
| Migration number collides with a parallel branch | High | Low | Renumber at `scripts/hr collect`; move the `TABLES`/`Pending(N)` pins and the `connection__confirm` snapshot |
| Executor-hosted turns hit the debug-stack headroom in engine walks | Medium | Medium | Box new engine futures (ANA-36 §7.4 rule 15; `htui-orch` stack memory) |
| Live agent behaviour (resume across turns, a permission card from a headless executor turn) is unverifiable in the sandbox | High | Low | Fake-driver coverage in the sandbox; one live smoke owed on the host |

---
*Status: DRAFT — requirements only. Implementation planning pending via /plan.*
