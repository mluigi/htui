# MOD-167 - Memory in Qdrant: point type and near-duplicate candidates

Origin: ANA-38 (`docs/ANA-38.md` §2.4, §7.1 S4, §7.2 P5, §7.3, §8 Q6), reconciled with ANA-37 on 2026-10-20
(`docs/ANA-37.md` §5.4, §8 Q8). Builds on MOD-159 (`docs/decisions/mod/mod-159.md`: one indexer per collection
under a lease, workspace and global collections, the incremental pass), MOD-160 (`docs/decisions/mod/mod-160.md`:
fail open, `search_concepts` offered per session while a URL is configured), MOD-112
(`docs/decisions/mod/mod-112.md` M4: `search_concepts` at workspace scope with `types`), MOD-163, MOD-164 and
MOD-166 (the entry store, capture and freshness).
Requirements: `R-STO-8`, `R-ENT-13`, `R-NF-2`; touched `R-MCP-1`, `R-MCP-2`, `R-PRM-1` (the left-out line).
Routed **PRD** by `/handoff-run` on 2026-11-27.

## Problem
A project's memory now writes itself (MOD-164) and stays fresh (MOD-166), but an agent sees only what fits the
prompt's 1,500-token memory section; the rest is a count ("6 of 14 project memory entries shown") with no way
to reach it, because no search covers memory. And nothing tells a person, or MOD-169's measurement, that a new
entry repeats an older one in other words: the write path dedups only on the folded subject, so "tests need
--test-threads=1" and "the keyring fake is process-wide" live side by side as two entries.

## Evidence
- `R-ENT-13` (2026-10-20): "Memory entries are indexed in knowledge search (R-STO-8): project and workspace
  entries in their workspace's collection, global entries in the global collection. Agents find entries
  beyond their prompt through that search only." `R-MCP-2`: knowledge search "is the only search over memory
  entries". `R-STO-8`: "the indexer records a new memory entry's near duplicates as candidates; nothing is
  written from a search score".
- The index has no memory point type today (`PointType` is item, document, requirement, note, transcript;
  `crates/htui-store/src/vector.rs`), and `search_concepts` names five types.
- MOD-163 Q4 (maintainer, 2026-10-20): the left-out line names no tool "until MOD-167 makes memory searchable;
  MOD-167 adds the `search_concepts` pointer under MOD-160's rule" (`.claude/prds/mod-163-memory-entry-store.prd.md`;
  `htui-core/src/prompt/memory.rs` `left_out_line` says so in its doc).
- No score separates duplicates on its own: on htui's own corpus the hybrid RRF score has AUC 0.67 and the dense
  cosine 0.58; a cosine of 0.75 caught 2 of 24 duplicates, 0.70 caught 12 with 4 false alarms (`docs/ANA-37.md`
  §5.4). The RRF score "has no absolute meaning" (`Hit::score`: "comparable only within one search"). The
  literature's 0.98 and 0.82 thresholds do not transfer. So the usable form is a ranked list for a person or
  MOD-169 to judge, with the raw cosine recorded, never a flag that acts.
- No table, column or code records near duplicates today (no `duplicate`/`candidate` in migrations 0022, 0033,
  0046, 0051; no semantic dedup in code, ANA-38 §2.4).
- That memory search improves later runs: **Assumption — needs validation via MOD-169** (FTS against Qdrant,
  recall of known gotchas).

## Users
- **Primary:** an agent in a step whose project has more memory than the prompt section holds, or whose
  workspace has entries on other projects; it pulls them through `search_concepts`.
- **Secondary:** the person running htui, who searches knowledge in the TUI (`Ctrl+F`) or the CLI
  (`--search-items`) and sees memory beside items, and who reads an entry's nearest neighbours in the Memory
  pane's detail view before retiring or superseding one by hand; and MOD-169, which measures a threshold from
  the recorded scores.
- **Not for:** global entries (MOD-168, see Scope); any automatic merge or supersede.

## Hypothesis
We believe **indexing active memory entries as their own point type, exposing them through `search_concepts`
(and the TUI and CLI searches), and recording each new entry's nearest entries with their raw cosine** will
**let agents reach memory beyond the prompt and give people and MOD-169 the duplicate evidence the write path
lacks** for **agents and people running htui with a Qdrant**.
We'll know we're right when **every active entry of an indexed workspace is found by `search_concepts` with
`types: ["memory"]` within one incremental cycle of being written, no retired, superseded or suspect entry is,
and every new entry version has its nearest entries recorded within one pass, with no entry ever superseded
from a score and no run ever waiting on Qdrant.**

## Success Metrics
| Metric | Target | How measured |
|---|---|---|
| Active entries of a workspace's projects and scope row with exactly one memory point after a reconcile | 100% | `vector_sync` unit tests, `qdrant_live` |
| Memory points left for entries that are suspect, superseded, retired or deleted, after the next pass or reconcile | 0 | `vector_sync` unit tests |
| Incremental passes until a new or amended entry is searchable | 1 (60 s cycle) | `sync_changes` tests |
| `search_concepts` hits of type `memory` carrying the whole entry (subject, kind, scope, body) | 100% | `htui-mcp` `tools_search` tests |
| New entry versions with a recorded neighbour check (top 5, raw cosine) within one pass | 100% | M2 tests |
| Entries superseded, retired or flagged from a score | 0 | Structural: no writer reads the recorded scores; M2 tests |
| Runs that wait on Qdrant, or index their own entry | 0 | Structural: only the lease holder's index job writes points or checks neighbours; `R-NF-2` tests stay green |

## Scope
**MVP**, two milestones.

1. **Memory in the index and in search.**
   - A memory point type: one point per **active** entry, embedded from its subject and body. Its payload
     carries the entry, its project, kind, scope (`project`, or `workspace` for an entry of a workspace's
     scope row), state and version, and the whole subject and body.
   - The lease holder's index job builds it, in the full reconcile and in the 60 s incremental pass. It
     rebuilds a point when the entry's `version` differs from the point's. It deletes the point once the
     entry is no longer active (suspect, superseded, retired) or the row is gone, as the item and
     requirement halves do.
   - Project entries go into each collection whose workspace holds the project. Workspace entries are the
     entries of the workspace's scope row (MOD-147) and go into that workspace's collection.
   - `search_concepts` gains the `memory` type. It is among the default types when `types` is omitted, and is
     described in the tool's description. Its hits carry the whole entry (subject, kind, scope, body), since
     no read tool covers memory. A `statuses` filter leaves memory out, as it leaves out notes.
   - The TUI and CLI knowledge searches show memory hits too (`R-STO-8`: "Searches cover the workspace, with
     global memory"). A row reads `memory (<kind>)`, and `Enter` on it opens nothing, as on a project's own
     document (MOD-147 M4 D10).
   - The prompt's left-out line names the tool when the run started with a Qdrant URL configured:
     "6 of 14 project memory entries shown; search_concepts with types [\"memory\"] finds the rest." That
     fact is frozen into the run's memory snapshot at resolve, so the prompt stays a pure function of the
     snapshot, and a snapshot without it renders the old bytes.
2. **Near-duplicate candidates.**
   - A raw-cosine `VectorStore` query: the dense arm alone, scored by Qdrant's cosine (not RRF), over memory
     points of the collection's projects, the entry itself left out.
   - The lease holder runs it once per entry version it indexes and records the top 5 neighbours with their raw
     cosine and the embedder identity, whatever the score. The record lives in Postgres, in a new table that is
     not mirrored, and goes with the entry.
   - The Memory pane's detail view ("why is this here", MOD-166 M3) gains a "nearest entries" section: subject,
     state and raw cosine, labelled as candidates for a person to judge.
   - MOD-169 reads the same rows.

**Decisions taken from the sources** (no open question remains):
- **D1 Global entries: deferred to MOD-168, by the tree.** No global entry can exist today:
  `memory_entry.project_id` is `NOT NULL` and references `project`, and the only scope rows are MOD-147's
  workspace rows (`chk_project_scope_row`); MOD-166 added no scope (`docs/decisions/mod/mod-166.md`). The global
  collection `htui_global` exists and is already searched by every agent search (MOD-159 M1;
  `McpSearch::search` passes the reach's workspaces and the global collection), and its holder syncs nothing
  ("empty until MOD-167/168", `IndexedCollection::Global`). MOD-167 therefore builds the point type, the scope
  payload (`project` | `workspace`) and the search path so that MOD-168 adds only:
  - the `global` scope value;
  - the global lease holder's sync of its scope row's entries into `htui_global`;
  - admission of global hits in `search_concepts`' reach (today `WireHit::of` drops a hit whose project is
    outside the reach);
  - the neighbour check over `htui_global`.
  No global code path is written or tested here.
- **D2 "The only search over memory" is the agents' only one** (`R-MCP-2`, `R-ENT-13`: "Agents find entries
  beyond their prompt through that search only"). People's TUI and CLI searches cover memory as `R-STO-8`
  says; no other MCP tool (`item_query`, the reads) returns memory.
- **D3 Nothing is superseded, retired or flagged from a score** (`R-ENT-13`, `R-STO-8`, `docs/ANA-37.md` §5.4).
  The recorded cosine feeds a display and MOD-169 only; a threshold that acts needs MOD-169's measurement and
  the maintainer's amendment of both requirements.
- **D4 Top 5, raw cosine, no floor** (`docs/ANA-37.md` §5.4: "show the top 5 related items for a person or an
  agent to judge"). A floor would be an unmeasured threshold. The count is a constant that MOD-169 tunes.
- **D5 Where candidates live: a new Postgres table.** The record must outlive the indexing process (it is read
  by the TUI on another box and by MOD-169). No existing table holds it, and `memory_entry` columns would move
  `updated_at`, which orders the prompt section (0033 D6, 0046's note). The table is not mirrored: memory is
  not (MOD-163 D7).
- **D6 No run waits on Qdrant and no run indexes its own entry** (`R-NF-2`). Points and neighbour checks are
  written only by the collection's lease holder: the index job, a `Ctrl+R` press or `--index-items`. The
  engine's capture and re-validation steps never hold a vector store. There is no full-text fallback for
  agents' memory search: with Qdrant down, `search_concepts` is not offered or answers "knowledge search
  unavailable", and the prompt section still carries memory.
- **D7 The pointer follows MOD-160's rule as an input.** `search_concepts` is offered while a Qdrant URL is
  configured (`app_setting.qdrant_url`, MOD-158 D1; MOD-160 D5). The run freezes whether that row holds a
  usable URL when it resolves, as it freezes the capture model (MOD-164 M2). The development or CI
  `HTUI_QDRANT_URL` override is box-local and does not count.

**Out of scope**
- Global scope rows, global indexing and promotion. **Why:** MOD-168 (D1).
- Any automatic dedup, merge or supersede from a score; the threshold measurement. **Why:** MOD-169 (D3).
- A Qdrant-ranked prompt section. **Why:** MOD-169's later option (`R-PRM-1`: Qdrant never decides prompt
  content).
- A memory read tool over MCP, and memory in `item_query`. **Why:** not in `R-MCP-2`; hits carry the whole
  entry instead (D2).
- A full-text memory search for agents while Qdrant is down. **Why:** the item text excludes it (D6).
- A payload-schema bump. **Why:** existing payloads keep their meaning; an older htui drops a point whose
  type it cannot parse (`PointType::parse`, `hit`, `indexed_point` answer `None`), so a mixed fleet only loses
  memory rows from an older box's results.

**Requirement edits owed** (maintainer-gated; this item edits none): none required. `R-STO-8`, `R-ENT-13`,
`R-MCP-1` and `R-MCP-2` already carry memory indexing and near-duplicate candidates (amended 2026-10-20).
Optional clarifications for the maintainer:
- `R-STO-8`: "Searches cover the workspace, with global memory" reads as people's searches including memory.
  D2 builds that; a sentence could say so beside `R-MCP-2`'s "only search over memory entries".
- `R-PRM-1`: the left-out line may name the search tool when the run started with knowledge search
  configured (D7).
- CONCEPTS "Memory": entries are found beyond the prompt through knowledge search.

## Delivery Milestones
<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Memory in the index and in search | Active project and workspace entries are indexed by the lease holder, rebuilt on a version change and removed when no longer active. `search_concepts` finds them with `types: ["memory"]` (and by default) and returns the whole entry. The TUI and CLI searches list them. The prompt's left-out line points at the tool when a Qdrant URL was configured at run start. | complete (2a8b3cd81..7e25a09d3) | `.claude/plans/mod-167-m1-memory-points.plan.md` |
| 2 | Near-duplicate candidates | Each new entry version gets its top 5 nearest entries recorded, with their raw cosine, by the lease holder. The Memory pane's detail view lists them as candidates. MOD-169 can read the rows. Nothing acts on a score. | in-progress | `.claude/plans/mod-167-m2-near-duplicate-candidates.plan.md` |

## Open Questions
None. The framing, scope and evidence come from the item text, ANA-38, ANA-37 and the requirements. D1 to D7
above settle what those leave to the tree.

## Risks
| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A project in several workspaces gets its entries indexed, and checked, once per collection | High (by design) | Low | Points are per collection, as items' are; M2 keys a check by entry, version and collection, and the pane shows the union |
| Memory hits crowd items out of a person's default search | Medium | Low | The ranking is shared; `--decisions` and any `statuses` filter leave memory out; MOD-169 measures |
| An older htui in a mixed fleet searches a collection holding memory points | Medium | Low | It drops them (unparseable type), so it gets fewer hits than asked for; no refusal or error |
| The incremental pass deletes the point of an entry that a concurrent write makes active again | Low | Low | That write moves `updated_at`, so the next pass rebuilds it |
| A whole entry in a hit (up to ~2,100 characters) per memory hit inflates `search_concepts` answers | Medium | Low | The limit stays 1..=20; hits are scrubbed leaf by leaf; entries are capped at 2,000 characters (MOD-163 D5) |
| Recorded cosines are read as a verdict | Medium | Medium | The pane labels them candidates and shows the raw number; no code path writes state from them (D3) |

---
*Status: DRAFT — requirements only. Milestone 1 planned in `.claude/plans/mod-167-m1-memory-points.plan.md`, milestone 2 in `.claude/plans/mod-167-m2-near-duplicate-candidates.plan.md`.*
