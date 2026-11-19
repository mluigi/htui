# MOD-118 — Requirements in Workspaces: nesting, splits, graph

> Routed as **PRD** by `/handoff-run` (C2, C3, C4 fired), sandbox run `hr/MOD-118`, 2026-11-19. Ultracode
> accepted for the implement phase. Origin: UI redesign review, `docs/ui-redesign-findings-2026-10-15.md` §4.1
> Requirements, §5.3. Requirements: `R-ENT-14`, `R-ENT-15`, `R-TUI-14`, `R-TUI-17`, `R-ID-6`. PRD gate:
> maintainer took the recommended answer to Q1-Q2, 2026-11-19.

## Problem

Requirements live in their own tab as a flat project → area → requirement list. Since MOD-149 the store
nests requirements (`R-TUI-2` → `R-TUI-2.1`), keys workspace requirements `W-<AREA>-<N>`, lets a project
requirement refine a workspace one (a split), and derives coverage through refinements. None of it reaches
the screen: the tab ignores `refines_id`, never shows a `W-` requirement, draws covering items as text a
person cannot select, and shows no coverage state. A new requirement is a field form with no rewrite, and an
agent that wants to change a requirement can only edit `REQUIREMENTS.md` directly (ANA-36 §5 #15).
`R-TUI-14` puts requirements in the Workspaces tab per workspace and per project, as a navigable tree with a
graph; `R-TUI-17` asks for the describe → rewrite → review modal; `R-ENT-14`/`R-ENT-15`/`R-ID-6` ask that agent
changes and splits arrive as drafts a person accepts.

## Evidence

Read at `39d5203f` (branch `hr/MOD-118`). Survey: `/tmp/mod-118-survey.md` (sandbox-local).

- **Maintainer design decision, not an incident.** Findings §4.1 Requirements
  (`docs/ui-redesign-findings-2026-10-15.md:249-271`), §5.3 (`:522`), §8 round 12 answers 1 and 3 (`:654-661`);
  ANA-35 §7.7 (keys); ANA-36 §5 #15/#16 and §7.2 (`requirement_propose`, `draft_update`). One observed case backs the
  draft path: an agent amended `R-AGT-8` with two direct Edits (`docs/ANA-36.md:283`). Real use of the tree and the
  modal is an **assumption — needs validation by using the sub-tab on the maintainer's own workspaces**.
- **The store is ready; the TUI is not.** `Requirement` carries `refines_id`, `child_number` and a stored key
  (`htui-core/src/model/requirement.rs:109`); `CoverageState::of_citations`/`of_splits` (`:247`, `:271`) and
  `requirement_coverage_state` (`store/traits.rs:5352`) derive coverage, but only conformance tests call it.
  Nothing in `crates/htui` reads `refines_id` (the mint request always sends `None`, `htui/src/requirements.rs:574`).
- **`W-` requirements never show.** They live in the workspace's scope-row project (`model/hierarchy.rs:72`), which
  is not in `Scope.project_ids` (`model/scope.rs:10`); the tab's snapshot reads per `scope.project_ids`
  (`requirements.rs:100-117`).
- **Requirements tab** (`ui/tabs/requirements/`, registered `app/mod.rs:77`): `a` area, `n` new (field form), `e`
  amend, `W` withdraw (types the key back), `/` filter, fold; ten `StoreRequest` variants
  (`store_worker.rs:1354-1440`); ten `it__requirements__*` snapshots. Maintainer gate =
  `requirement_spec.owner_id`, enforced in the worker.
- **Workspaces tab has one sub-tab.** `const SUB_TABS = ["overview"]` drawn with index 0 hard-coded
  (`ui/tabs/workspaces/mod.rs:252`, `:1077`); no sub-tab state. Backlog's `DetailTab` registry with `h`/`l` cycling
  is the pattern (`backlog/detail/mod.rs`). MOD-117 (components sub-tab) is open in parallel.
- **History and reveal exist.** `ui/shell/history.rs` (back/forward, 50 places, keyed on tab/sub-tab/pane);
  `RevealTarget::Requirement{id,key}` (`app/action.rs:167`) is emitted only by the concepts search today.
- **rataflow is on the tree** (`execution_graph.rs`, the graph editor); the findings' pitfalls (§5.4: overlapping
  components, fit zoom) apply. Graph polish is MOD-120's.
- **No rewrite path.** The light-model key is built (`resolve_light_model`, `prompt/settings.rs:1061`, MOD-164); its
  only caller is the memory-capture step (`htui-orch/src/graph.rs:1155`). No modal exists outside the skeleton spike
  (`spikes/ui-skeleton/src/modal.rs`).
- **Drafts exist for items only.** `item_draft` (`0050_item_drafts`), `DraftStore` (`store/draft.rs:41`), accepted
  from the waiting-on-you list (`RevealTarget::Draft`). MCP has only `requirement_query`/`requirement_read`; no
  requirement write tool (`htui-mcp/src/tools/`).
- **No batch mint.** A split's N project requirements are N `mint_requirement` calls today, not one transaction.
- **Seed fixtures hold no nested rows** (MOD-149 L8: no child counter in `DemoData`, `fixtures.rs:441`; plain-order
  demo loader, `pg/demo.rs:604-608`).

## Users

- **Primary**: the maintainer, writing and tracking requirements for a workspace and its projects: seeing what
  refines what, which items cover each one and how far along it is, splitting a workspace-wide requirement into
  project ones, and accepting or rejecting what agents propose.
- **Agents** (step agents): propose a new requirement, an amendment, a withdrawal or a further split as a draft.
- **Not for**: talking a new requirement through with an agent (Q1, MOD-119); item graph and run graph (MOD-120);
  coordinator proposals (MOD-136, which reuses the draft path); `requirement_cite` drafts (MOD-155); the `verifies`
  citation kind (MOD-114).

## Hypothesis

We believe **a requirements sub-tab in Workspaces (tree, coverage, navigable covering items and splits, a graph,
a rewrite modal and agent drafts)** will **replace the Requirements tab and direct edits of requirement text as the
way requirements are written, split and tracked**.
We'll know we're right when **every requirement of a workspace and its projects shows under its parent with the
coverage state the store derives, every covering item and split row jumps there and back, a workspace requirement
and its kept project requirements are created in one transaction, and an agent's proposal changes nothing until a
person accepts it**.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Tree is faithful | nested children under their parent with `├─ └─ │`, `W-` rows in the workspace view, "split into ⇢" and "↑ from" rows on both sides, coverage glyph equal to `requirement_coverage_state` | snapshot tests over a nested demo fixture + a unit test comparing the glyph to the store answer |
| Navigation | Enter on a covering item, split row or "↑ from" row lands on the target; back returns to the row | testkit tests over history |
| Graph | `v` shows refines and covered-by edges, disconnected components side by side, Enter navigates, `v` back keeps the cursor | snapshot + unit test on component spreading |
| Nothing lost in the move | every action of the Requirements tab (area, amend, withdraw, filter, fold) is reachable from the sub-tab; the tab is gone | key catalogue test + snapshots |
| Split atomicity | a workspace requirement with k kept project requirements creates k+1 rows or none | store conformance (MemStore and PgStore), fault-injected failure |
| Drafts change nothing | a pending `requirement_propose` draft leaves requirement rows, versions and coverage untouched; accept applies exactly it; typed refusals for bad keys, reach, withdrawn parents | MCP tool tests + conformance |
| Works without a model | with no light model set, the modal reviews the person's own text and a split starts from the workspace's projects, none kept | testkit test |

## Scope

**MVP**: the Workspaces tab gains sub-tab switching and a **requirements** sub-tab, per workspace (its `W-`
requirements) and per project (its `R-` ones, with "↑ from W-…" rows for those refining a workspace one). The list
is a tree with nesting connectors, a coverage glyph per requirement, each covering item as a selectable `↳` row,
"split into ⇢" rows under a workspace requirement; Enter jumps with history; arriving from a reveal or a graph puts
the cursor on the requirement. The Requirements tab's actions move here and the tab is removed. `v` toggles a basic
rataflow graph. `N` opens the shared centred, resizable modal: describe (scope picker, preset from where the person
is) → light-model rewrite (`# Must`, `# How to check`, `# Open questions`, a guessed "refines") → review (`p` cycles
the allowed parents, `e` edits, `r` rewrites, Enter creates); a workspace requirement adds the proposed project
requirements to keep or drop, all created in one transaction. Agents get `requirement_propose` (new, amend, withdraw,
split), stored as requirement drafts accepted or rejected by a person.

Decisions taken at the PRD gate (maintainer, 2026-11-19):

- **Q1 — talk it through is MOD-119's.** MOD-118 builds the modal (describe, rewrite, review, resizable, size
  persisted) as a shared component with a slot for `Tab`; MOD-119 builds the chat and `draft_update` once for items
  and requirements.
- **Q2 — a basic rataflow graph.** Refines (parent → child) and covered-by (requirement → item) edges, disconnected
  components spread apart, zoom 1, Enter navigating as in the tree, the cursor kept across `v`. Pan/zoom keys,
  legend, minimap and dotted background are MOD-120's.

Decided from the item and requirements (no question needed):

- **The Requirements tab goes** once the sub-tab has every action it had (`R-TUI-14`; findings §4: "the
  Requirements tab is gone"). `RevealKind::Requirement` routes to the Workspaces sub-tab.
- **Only people edit requirement text** (`R-ENT-14`, findings §8 Q3). Agent changes are drafts; nothing a draft holds
  is read by a status transition, link, prompt or cache before acceptance (`R-ID-6`).
- **Drafts are accepted where item drafts are:** a `draft` row on the waiting-on-you list, and as a draft row in the
  requirements sub-tab; accepting opens the modal's review step prefilled.
- **Without a light model** the rewrite step is skipped with a line saying so, the person's text goes to review as
  typed, "refines" defaults to the requirement under the cursor (if allowed), and a split starts from the workspace's
  projects with none kept. A model failure or timeout falls back the same way; the modal never blocks.
- **"Refines" obeys MOD-149's reach rules**: a workspace requirement refines only its workspace's; a project one its
  own project's or a workspace one of its workspaces. `p` offers only allowed parents.
- **The first nested fixture adds child counters** to `DemoData` and loads parents first (MOD-149 L8).

**Out of scope**

- Talk it through and `draft_update` (Q1) — MOD-119.
- Graph polish (Q2) and the item and run graphs — MOD-120.
- `requirement_cite` citation drafts — MOD-155. Coordinator proposals — MOD-136 (reuses `requirement_propose`'s
  draft path).
- The `verifies` citation kind — MOD-114.
- Re-parenting a requirement (`refines_id` stays fixed at mint) and deleting one (withdraw only).
- A CLI for requirements.

## Delivery Milestones

<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | The sub-tab and the tree | Workspaces sub-tab switching; the requirements sub-tab per workspace and per project: nested tree, coverage glyphs, covering-item, "split into ⇢" and "↑ from" rows, Enter jumps with history; area, amend, withdraw, filter and the field-form new requirement moved over; the Requirements tab removed; a nested demo fixture | complete | `.claude/plans/mod-118-m1-requirements-subtab.plan.md` |
| 2 | The graph | `v` toggles a rataflow graph of refines and covered-by edges, components spread apart, Enter navigates, cursor kept across the toggle | pending (plan drafted) | `.claude/plans/mod-118-m2-requirements-graph.plan.md` |
| 3 | The new-requirement modal and splits | `N` opens the shared resizable modal: describe with scope picker → light-model rewrite with a guessed parent → review (`p`, `e`, `r`); a workspace requirement with proposed project requirements kept or dropped, created in one transaction (new batch mint verb); fallback without a model; replaces the field form | pending (plan drafted) | `.claude/plans/mod-118-m3-requirement-modal.plan.md` |
| 4 | Agent drafts | `requirement_propose` (new, amend, withdraw, split under an existing `W-`) with typed refusals; requirement drafts stored, listed on the waiting-on-you list and in the sub-tab, accepted through the modal's review or rejected | pending (plan drafted) | `.claude/plans/mod-118-m4-requirement-drafts.plan.md` |

## Open Questions

- [ ] Requirement drafts: widen `item_draft` (a kind column) or a sibling `requirement_draft` table behind the same
  `DraftStore` seam. TBD — settle in `/plan` (M4), against MOD-112's D8 (no `ReadStore` read names drafts) and
  MOD-135's accept path.
- [ ] Where the one-shot light-model rewrite runs (store worker, a TUI task, or the orch's capture-call shape) and its
  timeout. TBD — settle in `/plan` (M3), reading `frozen_capture`.
- [ ] Sub-tab switching keys in Workspaces (`h`/`l` as in the Backlog, or `[`/`]`), all through `keys.toml`. TBD —
  `/plan` (M1), against MOD-117's parallel use of the same strip.
- [ ] A workspace view of coverage when the mirror is offline (not authoritative, MOD-149): mark it, or hide the
  glyph. TBD — `/plan` (M1).

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| MOD-117 adds its components sub-tab to the same strip in parallel | High | Merge conflict in `workspaces/mod.rs` at collect | Land sub-tab switching as a small, separate change first in M1; keep requirements code in its own module |
| Removing the Requirements tab shifts tab digits and many snapshots | High | Wide snapshot churn | Review every snapshot change; full insta run (snapshot-impact memory) |
| A rewrite model call hangs or is slow | Medium | Frozen modal | Off the UI thread, timeout, fallback to the person's text |
| Batch mint races a concurrent mint or withdraw | Medium | Partial split or a gap | One transaction; parent read `FOR SHARE` as MOD-149's mint; conformance race test |
| A draft's text leaks into a prompt before acceptance | Low | `R-ID-6` breach | Drafts read only by the proposing run and the TUI; a test that a pending draft is absent from prompts and `requirement_read` |
| rataflow pitfalls (overlap, fit zoom) | Medium | Unreadable graph | Reuse the spike's component spreading; fixed zoom 1 |

---
*Status: DRAFT — requirements only. Implementation planning pending via /plan.*
