# MOD-112 — Agent context over MCP: read tools, item drafts, wider search

> Origin: `HANDOFF.md` MOD-112 (from the 2026-10-15 requirements review), with design input from ANA-35 §7.5,
> ANA-36 §7.2, §7.4, §8 Q9, Q11 and ANA-37 §7.2-§7.4, §8 Q3, Q10, Q11.
> Requirements: `R-MCP-1`, `R-MCP-2`, `R-PRM-1`, `R-STO-8`, `R-ID-6`; touched: `R-PRM-2` (stubs), `R-NF-2` (fail open),
> `R-ID-7`/`R-SEC-3` (scrub).
> Routed PRD by `/handoff-run` (C2 new MCP tools and a draft store seam, C3 draft acceptance and scope boundaries,
> C4 breadth across store, indexer, MCP host and TUI); ultracode recommended for implement. Sandbox run `hr/MOD-112`.

## Problem

An agent in an htui step sees its self-contained prompt (`R-PRM-1`) and nothing else it can ask for: the MCP server
has no read tool for items, documents or requirements, `search_concepts` searches only the run's project, notes and
run transcripts are not indexed at all, and an agent that finds follow-up work has no way to propose an item except a
note. `R-MCP-1`/`R-MCP-2` (amended by ANA-36 and ANA-37) promise all four. Until they land, an agent works blind past
its prompt, MOD-161's draft-time duplicates and MOD-135's follow-ups have no draft store to read, MOD-136's coordinator
has no read code to share, and MOD-162's agent trial (M3) and workspace rerun cannot run.

## Evidence

- Code survey on `hr/MOD-112` (2026-11-17):
  - the tool table (`crates/htui-mcp/src/tools/mod.rs:50`, 13 tools) has no read tool for items, documents or
    requirements;
  - `ToolScope` (`crates/htui-orch/src/tools.rs:32`) has no workspace; `crates/htui/src/mcp_search.rs:50` says "a
    session knows no workspace (MOD-112 (4))", and `search_concepts` filters to `scope.project_id`;
  - `run.workspace_id` exists (`htui-core/src/model/run.rs:296`) and is in hand where the engine builds the scope
    (`engine.rs:11010`), but is not copied in;
  - `WorkerStore` has `item`, `documents`, `document`, `notes`, `links`, `runs`, `run_steps`, `step_events`,
    `item_by_key` and `scope_project`, but no `items(scope, filter)` and no requirement read; `ReadStore` has both;
  - `PointType` is `Item | Document | Requirement` (`htui-store/src/vector.rs:98`), `PAYLOAD_SCHEMA` 3; no note or
    transcript points; `IndexCursor` already reserves a transcript cursor beside `rows`;
  - no draft table, type or store method exists anywhere (only a throwaway spike's `Draft`).
- Workspace-owned items, owner documents and `W-` requirements are already indexed (MOD-147 M4, MOD-149, MOD-159
  through `workspace_search_scope`), so part (4)'s "workspace-owned items" needs no new indexing.
- ANA-37 §5.7: an agent with whole-file reads beat search-only agents in the trial; the lexical filter is the
  fallback while knowledge search is unavailable (Q10). No usage data from htui runs: assumption — agents will use
  the reads when told about them (MOD-151 tells them); validated by MOD-162 M3's agent trial.

## Users

- **Primary**: coding agents in htui steps (and chats), which need the item's neighbours, documents, requirements and
  prior attempts beyond the prompt, and need to propose follow-up items without writing them.
- **Secondary**: the maintainer, who accepts or rejects drafts, and who searches notes and transcripts from the TUI
  (`Ctrl+F`) and `--search-items` once they are indexed.
- **Later consumers**: MOD-135 (follow-up drafts in the close-out checklist, reusing this draft store), MOD-136
  (coordinator reads share this read code), MOD-161 (related items beside drafts), MOD-162 (agent trial, workspace
  rerun), MOD-151 (describes these tools).
- **Not for**: other items' raw transcripts in a prompt (`R-PRM-1`); code or checkout markdown (`R-LATER-7`); writes
  outside the run (`R-MCP-1`).

## Hypothesis

We believe **workspace-scoped read tools with a Qdrant-free text filter, knowledge search over notes and transcripts at
workspace scope, and an `item_create` that stores drafts a person accepts** will **give agents the context past their
prompt and a safe way to propose work** for **agents in htui steps and the maintainer reviewing their proposals**.
We'll know we're right when **an agent in a member project can find and read an item, document or requirement of
another member project or the workspace scope row (with and without Qdrant), finds a note or transcript snippet by
meaning, and a proposed item appears for the maintainer to accept, with no reader other than its own run seeing it
before acceptance**.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Read reach | reads resolve every item, document and requirement of the session's workspace (members plus scope row); an upstream item outside it reads as a one-line stub; no read reaches outside | htui-mcp tests over `MemStore::demo()` with two workspaces |
| Writes unchanged | every write tool still refuses targets outside the run | existing tool tests stay green; new negative tests |
| No-Qdrant path | the text filter finds by key, title and body with no concept index attached | htui-mcp test with `caps.search == false` |
| Author marking | every returned note, document and draft carries its author (person, agent step, accepted draft) | tool tests |
| Draft isolation | an unaccepted draft is returned only to its own run; no status move, scheduler, link, prompt or index reads it | store conformance cases (MemStore, PgStore); prompt and `ready_items` tests |
| Index coverage | a note and a scrubbed transcript event (prompt, follow-up, assistant text, plan) are in the workspace collection within one incremental cycle; tool calls, tool results and edit proposals never are | `vector_sync` tests over `MemVectorStore`; live case owed on the host if the sandbox Qdrant fails |
| Search scope | `search_concepts` searches the session's workspace by default and narrows to a project on request; answers "knowledge search unavailable" on outage | htui-mcp and `mcp_search` tests |

## Scope

**MVP** — the five milestones below.

Decisions taken in this PRD (maintainer, 2026-11-17, at `/handoff-run`):

- **MOD-112 builds the draft store.** MOD-135 reuses it for follow-up drafts instead of building its own; a HANDOFF
  note on MOD-135 says so when M5 lands.
- **A draft is accepted from the waiting-on-you list.** A new `Draft` waiting reason lists each pending draft with the
  item and step that proposed it; Enter opens the new-item form prefilled, where the person edits and saves (which
  mints the item) or rejects. No separate drafts view.
- **A draft may target any project of the session's workspace** (members or the scope row), named by a qualified key
  prefix; it defaults to the run's own project. The same reach as the reads.
- **Only item runs' transcripts are indexed.** Chat runs with no item are left out (promoted-step chats belong to an
  item and are in).

Decided upstream, not asked again:
- Scope from the token, never from arguments; reads widen to the active workspace, writes stay on the owning step
  (MOD-11 I-1, ANA-36 §7.4.1). A session's workspace is the one its run was queued from (`run.workspace_id`); a run
  with none recorded reads every workspace of its project (ANA-37 Q3).
- `item_read`: links both ways with each target's status, notes marked by author (`via_step_id`), documents by kind,
  the item's runs and steps with outcomes and commits; `item_query` wraps the items read with the text filter;
  `document_read` is outline-first, section-addressed (never by line offset), byte-capped with a cursor;
  `requirement_read` returns all five citation kinds; out-of-workspace upstream items are stubs (ANA-36 §7.2).
- A scrubbed transcript tail of a named step **of the same item** beside the run listing; other items' transcripts
  only as search snippets (ANA-36 Q11, ANA-37 Q11, `R-MCP-1`).
- Another agent's note in a read is item work marked with its author, not a draft (ANA-36 Q9).
- `item_create` drafts carry a stable draft id that documents may reference; htui resolves it on display and never
  rewrites bodies (ANA-36 §7.2).
- Transcript events indexed: prompt, follow-up, assistant text, plan; never tool calls, tool results or edit
  proposals. Transcripts are read by `(run_step_id, seq)` past the last indexed `seq`, never by `session_event.at`
  (ANA-37 §7.2, Q4).
- Results stay JSON text with string refusals, as every tool does today; `structuredContent`, `outputSchema` and
  `readOnlyHint` are MOD-151's, which describes these tools with the rest.
- Reads and drafts are pre-approved (not in `ASKING_TOOLS`); every write is a fenced `WorkerStore` method; everything
  persisted or returned is scrubbed, failing closed (ANA-36 §7.4).

**Out of scope**
- `structuredContent`/typed refusals, `initialize.instructions`, the prompt's tool section — MOD-151.
- Pending links and `requirement_cite` — MOD-155; typed status requests — MOD-154.
- The close-out checklist that consumes drafts — MOD-135; related items beside a draft — MOD-161.
- Coordinator (item-less) scope and its tools — MOD-136.
- Memory points and memory search — MOD-167/MOD-168.
- Attachments — MOD-157; skill resources — MOD-113.

## Delivery Milestones

<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Workspace read scope and item reads | `ToolScope` carries the session's workspace reach; `WorkerStore` gains the workspace-scoped reads; `item_query` (filters and the Qdrant-free text filter over keys, titles, bodies) and `item_read` (links both ways with status, notes by author, documents by kind, runs and steps with outcomes and commits, out-of-workspace stubs) answer across the workspace | complete | `.claude/plans/mod-112-m1-workspace-reads.plan.md` |
| 2 | Document, requirement and transcript reads | `document_read` (outline first, then a section, byte-capped with a cursor), `requirement_query`/`requirement_read` (text filter; citations of all five kinds), and a scrubbed transcript tail of a named step of the session's own item | complete | `.claude/plans/mod-112-m2-document-requirement-transcript-reads.plan.md` |
| 3 | Notes and transcripts in the index | Note and transcript point types (payload schema 4); the incremental cycle reads notes by `created_at` and transcripts by `(run_step_id, seq)`; people find them with `Ctrl+F` and `--search-items` | complete | `.claude/plans/mod-112-m3-notes-transcripts-index.plan.md` |
| 4 | Agent search at workspace scope | `search_concepts` searches the session's workspace (members, scope row, global) by default, narrows to a project on request, returns note and transcript hits marked by author; "knowledge search unavailable" on outage | complete | `.claude/plans/mod-112-m4-agent-workspace-search.plan.md` |
| 5 | Item drafts | A draft store (migration, fenced write, stable draft ids); `item_create` writes a draft and answers its id; drafts are read only by their own run until accepted; a person accepts (editing first) or rejects in the TUI, and acceptance mints the item | complete | `.claude/plans/mod-112-m5-item-drafts.plan.md` |

## Open Questions

- [x] Where a person sees and accepts a draft in the TUI — waiting-on-you row (maintainer, 2026-11-17).
- [x] Which projects an `item_create` draft may target — any of the session's workspace (maintainer, 2026-11-17).
- [x] Whether chat transcripts (runs with no item) are indexed — no, item runs only (maintainer, 2026-11-17).
- [x] The byte caps and cursor shape for `document_read` and the transcript tail — settled in the M2 plan (D6, D10).
- [x] Transcript chunking — one point per event (M3 plan D5).

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Migration number collides with a parallel branch (MOD-143, MOD-171, MOD-135 owe one) | High | Low | Take `0046` in M5; renumber at `scripts/hr collect`, repin `migrations.rs` and `TABLES` |
| Payload schema 4 drops and refills every collection once | Certain | Low | Derived index, rebuildable (`R-STO-1`); noted in the write-up |
| Transcript volume inflates the collections | Medium | Medium | Only four event kinds; chunk and cap per event in M3; measured on the dev database |
| MOD-135 builds its own draft table in parallel | Medium | Medium | Decision above; HANDOFF note on MOD-135 at M5; collision resolved at collect |
| Read results leak secrets from old rows | Low | High | Everything returned passes the scrubber, failing closed (`R-ID-7`) |
| Large reads overflow an agent's context | Medium | Medium | Outline first, byte caps and cursors (ANA-36 §7.4.8) |

---
*Status: COMPLETE — all five milestones built on `hr/MOD-112` (2026-11-18); write-up `docs/decisions/mod/mod-112.md`.*
