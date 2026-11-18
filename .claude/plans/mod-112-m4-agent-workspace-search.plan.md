# Plan: MOD-112 M4 — Agent search at workspace scope

**Source PRD**: `.claude/prds/mod-112-agent-context-over-mcp.prd.md`
**Selected Milestone**: 4 — Agent search at workspace scope
**Complexity**: Medium (no migration, no SQL, no `.sqlx`; four crates: htui-store, htui-bench, htui-mcp, htui)
**Status**: in-progress
**Run**: `/handoff-run MOD-112` in an hr sandbox (`hr/MOD-112`); CONFIRM waived by `/handoff-run`. Lane shape: one
serial lane **T1 → T2 → T3** on one tree. T1 and T2 are both foundations: T1 changes `Hit` (every hit literal) and
the index seam, T2 changes `ConceptQuery`/`ConceptHit`/`ConceptSearch` (every construction site) and needs T1's
`Hit.project_id` and `search_partial`. T3 needs T2. **Start T1 only after M3's T5 is committed**: T1 adds a field to
`Hit` test literals in `concepts.rs`, `state_cmd.rs` and `ui/overlay/concepts_search.rs`, which M3's T4/T5 have
open (see "Overlaps"). Verifier on T1 and T2 (foundations).

## Summary

`search_concepts` today searches one project (`ConceptQuery { project }`, `tools/search.rs:104`) across every
collection (`SearchIn::Everywhere`, `mcp_search.rs:61`), filters notes and transcripts out (M3 D13), and returns
snippets unscrubbed. M4 makes it search the session's **read reach** (M1's `ReadReach`: its project, then every
project and scope row of the run's workspace, or of every workspace of its project when the run recorded none), in
those workspaces' collections plus the global one; a `project` slug narrows it to one project of the reach. Hits of
all five point types come back with a canonical key (`slug:KEY` outside the home project) and the project's slug;
note hits carry their author, transcript hits the run, step, phase, kind and role of their event. Every returned
leaf goes through the session's scrubber, failing closed. A workspace whose collection failed while another answered
is named in `unavailable`; an index that cannot answer at all still answers `knowledge search unavailable: <cause>`.
The offer is unchanged (MOD-160 D5).

## Decisions taken in this plan

- **D1 The reach, read per call; its workspaces pick the collections.** The tool reads
  `WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)` at each call, as M1's reads do
  (`item_query.rs:109`, M1 D1); a failure is `store_error`'s `store unavailable: …` (or `not found: project …`).
  - Projects searched: `reach.project_ids()` (home first, then each workspace's scope row and members).
  - Collections searched: `SearchIn::Workspaces(reach.workspaces.clone())`, which always adds the global
    collection (`concepts_worker.rs:87-96`, `:1043-1058`). A project in no workspace has an empty
    `reach.workspaces`: only the global collection is read, so it finds nothing today. That matches the index:
    the job indexes per workspace collection, so such a project has no points.
  - ANA-37 Q3 settled the rule. It is the same rule as the reads, so search and read agree on what an agent may
    see. `R-MCP-1` (amended by ANA-37 Q11) allows note and transcript snippets of the workspace.
  - Call order: decode the arguments; check `limit` and `types`; check the search handle; read the reach; resolve
    `project` (D3); search.
- **D2 `ConceptQuery` carries the reach, not one project** (`htui-mcp/src/search.rs:35-48`):
  ```rust
  pub struct ConceptQuery {
      pub text: String,
      /// The projects searched: the reach's, or the one `project` named; never empty.
      pub projects: Vec<ProjectId>,
      /// The workspaces whose collections are searched (the reach's); the global one always is.
      pub workspaces: Vec<WorkspaceId>,
      pub types: Vec<ConceptType>,
      pub statuses: Vec<Status>,
      pub limit: u64,
  }
  ```
  The tool builds it from the token (I-1), never from the arguments.
- **D3 `project` narrows within the reach.** `SearchArgs` gains `project: Option<String>`, a slug of the reach (a
  scope row's is `@ws`). Its schema description is item_query's word for word: "One project of this workspace by
  slug: `api`, or `@shop` for workspace `shop`'s own items."
  - It narrows `projects` to that one id. `workspaces` stays the reach's: a member can sit in several of them
    (`merge_hits` keeps a point two collections hold once).
  - A slug outside the reach is refused through `read_refusal(ReadRefusal::OutOfScope(format!("project {slug} is
    not in this workspace")))`. That gives `out of scope: project <slug> is not in this workspace`, M1's and M2's
    wording (`reads.rs:593`, `reads/requirement.rs:284-286`). The refused call never searches.
  - `projects`, `workspace` and `run_id` stay unknown fields (`deny_unknown_fields`).
- **D4 Types and statuses.**
  - `ConceptType` gains `Note` (`"note"`) and `Transcript` (`"transcript"`), appended. `ALL` grows to 5 in wire
    order, so `types_schema` lists them.
  - `McpSearch`'s `point_type` maps them. `AGENT_TYPES` lists all five: a query naming no type asks for exactly
    these, never "every type". A later point type (memory, MOD-167) then joins agent search by a deliberate edit.
  - `statuses` keeps its filter. Notes, transcripts, requirements and owner documents carry no `status` key
    (M3 D1), so naming any status keeps only items and their documents. The field description says so: "Item
    statuses to keep; every status when omitted; any status keeps only items and their documents." There is no
    refusal: a type list with no item type plus a status filter answers no hits, as `requirement` plus a status
    does today.
- **D5 `Hit` carries its project** (`htui-store/src/vector.rs:610`): `pub project_id: ProjectId`, read from the
  payload's `project_id` in `hit()` (`:1036`; every schema-3 and schema-4 point has it) and from
  `ConceptPoint.project_id` in `MemVectorStore::search` (`:1994`).
  - At workspace scope two members share key shapes (htui's and agy's `FEAT-1`). A key is only an answer once it
    is qualified, and qualifying needs the hit's project.
  - Rejected: one store read per hit to find its owner's project (up to 20 reads per call, plus a failure mode).
  - Rejected: one search per project. Hybrid scores are RRF ranks, "comparable only within one search"
    (`vector.rs` `Hit.score` doc), so per-project lists cannot be merged.
  - `SearchQuery` and the payload are unchanged; `PAYLOAD_SCHEMA` stays 4.
- **D6 The seam's hit and answer** (`htui-mcp/src/search.rs`):
  ```rust
  pub struct ConceptHit {            // fields as today, plus:
      pub project_id: ProjectId,     // the point's project
      pub about: Option<ConceptAbout>, // `Some` on note and transcript hits
  }
  pub enum ConceptAbout {
      Note { by_step: Option<StepId> },
      Transcript { run: RunId, step: StepId, phase: String, seq: i32, kind: EventKind, role: EventRole },
  }
  pub struct ConceptAnswer { pub hits: Vec<ConceptHit>, pub unavailable: Vec<WorkspaceId> }
  // ConceptSearch::search(&self, ConceptQuery) -> Pin<Box<dyn Future<Output = Result<ConceptAnswer, String>> + Send + '_>>
  ```
  - `ConceptHit` loses `serde::Serialize`: the tool's wire type (D7) is what serialises. `ConceptType` and
    `OwnerKind` keep it.
  - `OwnerKind` is unchanged: a note or transcript hit is owned by its item (`OwnerKind::Item`).
  - `McpSearch`'s `concept_hit` maps `HitAbout::{Note, Transcript}` to `ConceptAbout`. A type/owner/about mismatch
    still maps to `None`, as a defensive arm: `Note` needs `Owner::Note` and a note about, `Transcript` needs
    `Owner::Step` and a transcript about, and `Item`/`Document`/`Requirement` need no about.
- **D7 The wire hit** (a private `#[derive(Serialize)] struct WireHit` in `tools/search.rs`), in this field order:
  - `point_type` and `owner_kind`;
  - `key`: `reach.canonical_key(project_id, slug, key)` (bare at home, `slug:KEY` elsewhere). An owner-document
    hit (`OwnerKind::Project`) keeps its key, which is already the project's slug;
  - `project`: the slug;
  - `document_kind`?, `resolution`?, `state`?, as today;
  - `author`? on a note hit: `htui_core::reads::Author`, item_read's `NoteView` shape (`reads.rs:196`).
    `{"by":"person"}` for `by_step: None`; `{"by":"agent"}` for `Some` (phase, attempt and agent are not looked
    up, so `item_read` on the key shows them);
  - on a transcript hit, `run_id`, `step_id`, `phase`, `seq`, `event_kind` and `role`. `role` is `transcript_read`'s
    author mark (`reads/transcript.rs:58-60`, `R-ID-6`): `htui` on a prompt or follow-up, `agent` on agent text or
    a plan;
  - `score` and `snippet`.

  Optional fields are omitted when `None`. A hit whose `project_id` is not in the reach is dropped. That is
  defensive: the project filter already excludes it, but its key could not be qualified.
- **D8 Following a hit up.** `item_read` reads the `key` of any hit, notes with their full author included.
  `transcript_read` reads a hit's `step_id` only when the step belongs to the session's own item (M2 D10:
  `step <id> is not a step of this item` otherwise; `R-PRM-1` keeps other items' transcripts to snippets). The docs
  say so; no per-hit flag.
- **D9 Every leaf scrubbed, failing closed.** The whole answer goes through `scrubbed_read(session.scrubber, &answer)`
  (`tools/mod.rs:178`, M1 D10):
  - a known secret is masked;
  - a leaf a credential rule still matches becomes `[withheld: it matched credential rule <rule>]`, and the other
    hits stand;
  - the read budget is never reached (at most 20 hits of 280-character snippets).

  This closes M3 D13's debt. M3 D7 already left credential-bearing notes and events out of the index, but a
  session's known secrets were never applied, and item, document and requirement snippets were never checked.
- **D10 Partial answers name the missing workspaces.**
  - `concepts_worker.rs` gains
    `#[derive(Debug, Clone, PartialEq, Default)] pub struct Searched { pub hits: Vec<Hit>,
    pub unavailable: Vec<WorkspaceId> }` and a provided trait method
    `ConceptIndex::search_partial(&self, within: SearchIn, query: SearchQuery) -> BoxFuture<'_, Result<Searched,
    String>>`. Its default is `search`'s hits with none named, so `Recording`, `UrlChanges`, `Publishes` and
    `Unoffered` need nothing.
  - `partial_answer` (`:125`) returns `Result<Searched, String>` with the same rule: a failure is the answer only
    when no workspace collection answered. When a workspace collection answered, each failed workspace collection
    is named (`IndexedCollection::parse` → `Workspace(id)`, first failure order, deduplicated); the global
    collection is never named.
  - `QdrantIndex` and `MemIndex` implement `search_partial` with today's bodies, and their `search` becomes
    `search_partial(..)`'s `hits`. The TUI and the CLI are unchanged.
  - `McpSearch` calls `search_partial`.
  - The tool names each failed workspace by its scope row's slug: `WorkerStore::scope_project(store, ws)`, then
    `reach.slug(id)`, else the workspace id. It answers `"unavailable": ["@graphics"]`, and the key is omitted when
    the list is empty. That is `--search-items`' rule (`concepts.rs:1601` `combine`: workspaces named, global
    never).
- **D11 Offer and outage: unchanged.**
  - `advertised: |_, caps| caps.search`. `caps.search` is a search handle whose `offered()` held at `open`
    (`host.rs:419-431`, MOD-160 D5), and `QdrantIndex::offered` is "a Qdrant URL resolves" (`:1085`, `:580`).
  - The URL is one database-wide setting (`docs/htui-worker.md:519`), so ANA-37 Q6's "the workspace has a Qdrant
    configured" is that check; there is no per-workspace offer.
  - An index error, or every workspace collection failing, answers `knowledge search unavailable: <cause>`
    (`htui_core::qdrant::unavailable`), as today.
- **D12 Description and pins.**
  - `DEF.description`: "Searches this session's workspace (its projects and the workspace's own items) by meaning:
    items, documents, requirements, notes and run transcripts; `project` narrows to one project."
  - That, the `types` enum, the `statuses` description and the new `project` property move one snapshot:
    `crates/htui-mcp/tests/it/snapshots/it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`.
  - `htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap` does **not** move: its sessions have no
    search handle, so it holds no `search_concepts` entry (C14).
  - `tools/list` order and `ALL` are unchanged.
- **D13 `SearchIn::Everywhere` loses its production caller and stays.** Its arms in `QdrantIndex`/`MemIndex` and
  five tests keep it compiling and covered. Its doc becomes "every workspace collection the index holds, plus the
  global one (no production caller since MOD-112 M4)". Removing it, and `vector::workspace_collections`' last
  production use, is a cleanup residue for bookkeeping, not M4's.
- **D14 Docs.**
  - `docs/htui-mcp.md`:
    - the tools-table row gets `project` (optional) and `{"hits": […], "unavailable"?: […]}`;
    - the `search_concepts` paragraph: reach, types, author fields, follow-ups (D8), scrubbing;
    - the scope bullet ("`search_concepts`' snippets are still returned as stored, unscrubbed") keeps
      `box_profile` alone.
  - `docs/htui-worker.md:515`: the MCP bullet names the reach's workspaces and `unavailable`.
  - No requirement edit: R-MCP-1, R-MCP-2 and R-STO-8 already say this (ANA-37 §10). Drafts are not indexed; R-MCP-1's
    draft clause is M5's.
- **Requirements.**
  - `R-MCP-1`: workspace read scope, note and transcript snippets, author marking (D7).
  - `R-MCP-2`: knowledge search at workspace scope that says when it is unavailable (D10, D11).
  - `R-STO-8`: searches cover the workspace by default and narrow to projects.
  - `R-ID-7`/`R-SEC-3`: D9. `R-NF-2`: fail open (D10, D11).

## Shared decisions (prepend to every brief)

> MOD-112 M4. Builds on M1 (`ReadReach`, `WorkerStore::read_reach`, `scrubbed_read`, `read_refusal`), M2
> (`transcript_read`, role as author mark) and M3 (`PointType::{Note, Transcript}`, `Hit.about: Option<HitAbout>`,
> `AGENT_TYPES`, schema 4). No migration, no SQL.
>
> **Scope.** `search_concepts` reads the reach per call: projects `reach.project_ids()`, collections
> `SearchIn::Workspaces(reach.workspaces)` plus global. `project` (a reach slug, `@ws` for a scope row) narrows the
> projects; outside the reach: `out of scope: project <slug> is not in this workspace`.
>
> **Seams.** `Hit.project_id: ProjectId` (from the payload). `ConceptIndex::search_partial` → `Searched { hits,
> unavailable: Vec<WorkspaceId> }` (default: `search`, none named; `QdrantIndex`/`MemIndex` override, global never
> named). `ConceptQuery { text, projects, workspaces, types, statuses, limit }`; `ConceptType` + `Note`,
> `Transcript` (ALL = 5); `ConceptHit` + `project_id`, `about: Option<ConceptAbout>` (no `Serialize`);
> `ConceptAnswer { hits, unavailable }`; `ConceptSearch::search` → `Result<ConceptAnswer, String>`. `AGENT_TYPES`
> = all five.
>
> **Wire.** `{"hits": [WireHit…], "unavailable"?: ["@ws"…]}`; WireHit: `point_type`, `owner_kind`, `key`
> (canonical; owner documents keep the slug), `project`, `document_kind`?, `resolution`?, `state`?, `author`?
> (`reads::Author` on notes), `run_id`?, `step_id`?, `phase`?, `seq`?, `event_kind`?, `role`? (transcripts),
> `score`, `snippet`. Hits outside the reach dropped. The whole answer through `scrubbed_read`. Statuses keep only
> items and their documents. Offer unchanged (MOD-160 D5); outage `knowledge search unavailable: <cause>`.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Reach per call, slug narrowing | `htui-mcp/src/tools/item_query.rs:100-125`; `htui-core/src/reads/requirement.rs:279-289` | `WorkerStore::read_reach(...).map_err(store_error)?`; `reach.projects.iter().find(|p| p.slug == slug)`, else `ReadRefusal::OutOfScope` |
| Canonical key | `htui-core/src/model/reach.rs:106-115` (`canonical_key`) | bare at home, `slug:KEY` elsewhere |
| Author mark | `reads.rs:193-214` (`Author`), `reads/transcript.rs:49-64` (`TranscriptEvent.role`) | `{"by": …}` on notes; `role` on events |
| Scrubbed answer | `tools/mod.rs:174-190` (`scrubbed_read`), test `a_read_withholds_a_leaf_and_refuses_only_a_whole_match` | leaf withheld by rule, rest stands |
| Partial answer | `concepts_worker.rs:120-151` (`partial_answer`), `concepts.rs:1594-1636` (`combine`) | failure only when no workspace answered; global never named |
| Seam test double | `htui-mcp/tests/it/tools_search.rs:29-80` (`Recording`) | records queries, answers a scripted outcome |
| Session scopes over the demo | `htui-mcp/tests/it/tools_read.rs:38-97` (`step_scope`, `platform_step`, `host(&store)`) | demo ids, `workspace_id` set or `None`, clones share the store |
| Live Qdrant case | `htui/tests/it/qdrant_worker.rs:26-160` (`Prefixed`, `test_qdrant`), `htui-store/tests/it/qdrant_live.rs` `a_note_and_a_transcript_event_are_found_after_a_sync` | throwaway prefix, `HashEmbedder`, `qdrant_turn`, drop what was made |

## Files to Change

| Task | Files (owned) |
|---|---|
| T1 | `crates/htui-store/src/vector.rs`, `crates/htui-bench/src/types.rs` (test `Hit` literal), `crates/htui/src/concepts_worker.rs`, `crates/htui/src/concepts.rs` (test `Hit` literals only), `crates/htui/src/state_cmd.rs` (test `Hit` literals only), `crates/htui/src/ui/overlay/concepts_search.rs` (test `Hit` literals only), `crates/htui/src/mcp_search.rs` (the one test `Hit` literal only) |
| T2 | `crates/htui-mcp/src/search.rs`, `crates/htui-mcp/src/tools/search.rs`, `crates/htui-mcp/tests/it/tools_search.rs`, `crates/htui-mcp/tests/it/snapshots/it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`, `crates/htui/src/mcp_search.rs` |
| T3 | `crates/htui/tests/it/qdrant_worker.rs`, `docs/htui-mcp.md`, `docs/htui-worker.md` |

Intersections: T1 ∩ T2 = `mcp_search.rs`, where T1 touches one test literal and T2 rewrites the module; they run in
dependency order. T3 shares no file with T1 or T2.

Foundations:
- **T1** owns every `Hit { … }` literal and the `ConceptIndex` seam.
- **T2** owns every construction site of `ConceptQuery` (`tools/search.rs:102`, `tools_search.rs:193/:200`,
  `mcp_search.rs:224-230`, `:334-360`) and of `ConceptHit` (`mcp_search.rs:87`, `:287-318`,
  `tools_search.rs:146-156`, `:231`, `:276`), plus both `ConceptSearch` impls (`McpSearch`, the test `Recording`).

No task is independent of another.

### Overlaps with the M3 work now on this checkout

- **M3 T4** (`IndexCursor` in `model/indexer.rs`; the index job in `concepts.rs`; `docs/htui-worker.md`):
  - `concepts.rs` overlaps with M4 T1 (test `Hit` literals);
  - `docs/htui-worker.md` overlaps with M4 T3 (the bullet at `:515`, a different paragraph from T4's index-job
    bullets at `:473-491`).
- **M3 T5** (`concepts.rs` `format_hit`, `ui/overlay/concepts_search.rs` `hit_row`, `state_cmd.rs` `HitDoc`,
  `README.md`, `docs/htui-cli.md`, `docs/htui-mcp.md`):
  - `concepts.rs`, `concepts_search.rs` and `state_cmd.rs` overlap with M4 T1 (test `Hit` literals only; T5's new
    note and transcript hit literals get `project_id` too);
  - `docs/htui-mcp.md` overlaps with M4 T3 (T5 writes "indexed but not returned to agents yet", which T3 replaces).
- Not touched by M4: `model/indexer.rs`, `format_hit`, `hit_row`, `HitDoc`, `README.md`, `docs/htui-cli.md`, and the
  `search_online` snapshot. `HitDoc` gains no `project` field; the TUI surfaces are unchanged.
- **M5**: `docs/htui-mcp.md` (M5 T7) overlaps with M4 T3. Both build the `htui-mcp` crate (M5 T3 edits
  `tools/mod.rs`, `host.rs` and `tools_read.rs`, none of them M4's). M5's `item_create` is item-scoped, so the
  fresh-chat snapshot is M4's alone (M5 plan C36). Serialise M4 and M5 on one tree.

## Tasks

### T1: `Hit.project_id` and the partial search seam (foundation; tests first)

- **Depends on**: M3 T5 committed (file order).
- **Action**: D5, D10, D13.
  - **`vector.rs`**:
    - `Hit` gains `pub project_id: ProjectId` (doc: "The point's project (MOD-112 M4 D5): an agent search
      qualifies keys by it."), placed after `owner`;
    - `hit()` reads it with `uuid_of(payload, PROJECT_ID).map(ProjectId)?`, the same accessor `indexed_point`
      uses for the project; check its exact form there;
    - `MemVectorStore::search` sets `project_id: p.project_id`.
  - **`concepts_worker.rs`**:
    - `Searched` and `ConceptIndex::search_partial` (provided method, doc as D10);
    - `partial_answer` → `Result<Searched, String>`;
    - `QdrantIndex` and `MemIndex` implement `search_partial` with today's `search` bodies; their `search` becomes
      `Box::pin(self.search_partial(within, query).map(|r| r.map(|s| s.hits)))` (or the async equivalent);
    - `SearchIn::Everywhere`'s doc per D13;
    - `SearchIn::Workspaces`' doc names MCP `search_concepts` (the reach's workspaces) beside the TUI and the CLI.
  - **Every `Hit { … }` literal without a `..base`** gains `project_id`: a fixed `ProjectId::default()`, or the
    test's project where the test has one. Recount with a text search for `Hit {` at the start: M3 T5 adds some,
    and at plan time the sites were in `htui-bench/src/types.rs:361`, `concepts.rs:1803`, `:2196`,
    `concepts_worker.rs:3853`, `:3874`, `mcp_search.rs:474`, `state_cmd.rs:1496`, `concepts_search.rs:937`,
    `:1384`, `:1407`, `:1442`, `:1448`, `:2179`, plus any the compiler names. Literals with `..base` need nothing.
  - No behaviour change in the TUI, the CLI or MCP (MCP still calls `search`; T2 switches it).
- **Tests first**:
  - `vector::tests`:
    - `payload_round_trips_to_an_indexed_point_and_a_hit`, `an_owner_document_payload_round_trips_…` and
      `note_and_transcript_payloads_round_trip_…` assert `hit.project_id` equals the point's project;
    - a new `mem_store_hits_carry_their_points_project`: two projects' points, one query naming both, each hit's
      `project_id` is its point's.
  - `concepts_worker::tests`:
    - `search_partial_names_a_failing_workspace_and_never_the_global_one` (`MemIndex`, pattern of
      `a_failing_collection_is_skipped_while_the_others_answer` at `:4419`):
      - `ws_a` failing and `ws_b` answering give `Searched { hits: b's, unavailable: [ws_a] }`;
      - a failing global collection beside an answering workspace gives `unavailable: []`;
      - every workspace failing gives `Err(first cause)`;
    - `search_is_search_partials_hits`: on the same index, `search` equals `search_partial(..).hits` for
      `Workspaces` and `Everywhere`.
  - The existing `search` tests (`:3950-4010`, `:4419-4490`) stay green unchanged.
- **Validate**:
  - `cargo nextest run -p htui-store --all-features --lib -E 'test(/^vector::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^qdrant_live::/)'` (tmpfs Qdrant;
    `hit()` parses `project_id` from real payloads);
  - `cargo nextest run -p htui --all-features --lib -E 'test(/^concepts_worker::/) | test(/^concepts::/) |
    test(/^state_cmd::/) | test(/^ui::overlay::concepts_search::/) | test(/^mcp_search::/)'`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^concepts_search::/)'` (no snapshot may
    move: `project_id` is never displayed);
  - `cargo nextest run -p htui-bench --all-features`;
  - `cargo clippy -p htui-store -p htui -p htui-bench --all-features --all-targets -- -D warnings`;
  - `cargo clippy -p htui-store -p htui -p htui-bench -- -D warnings`;
  - `cargo fmt -p htui-store -p htui -p htui-bench --check`;
  - `bash scripts/gate.sh --only doc`.

### T2: `search_concepts` at workspace scope: seam, tool and adapter (foundation; tests first)

- **Depends on**: T1.
- **Action**: D1-D4, D6-D9, D10's tool half, D11, D12.
  - **`htui-mcp/src/search.rs`**:
    - `ConceptQuery` per D2;
    - `ConceptType::{Note, Transcript}` and `ALL: [Self; 5]`;
    - `ConceptHit` gains `project_id` and `about` and loses `Serialize`;
    - `ConceptAbout`, `ConceptAnswer`, and `ConceptSearch::search`'s new output;
    - module and trait docs: "scoped to the session's read reach by the tool (I-1)".
  - **`tools/search.rs`**:
    - `SearchArgs.project` (description per D3);
    - the `statuses` doc per D4;
    - `DEF.description` per D12;
    - `call`: the D1 order, the reach (D1), the narrowing (D3), `ConceptQuery { projects, workspaces: reach
      .workspaces.clone(), .. }`, then the hits to `WireHit` (D7, dropping out-of-reach hits);
    - `unavailable` names (D10): `WorkerStore::scope_project` per failed workspace (a store failure there is
      `store_error`);
    - the answer through `scrubbed_read` (D9);
    - the module doc rewritten: the reach, `project`, five types, authors, scrubbing, partial answers.
  - **`htui/src/mcp_search.rs`**:
    - `AGENT_TYPES` lists all five, and `point_type` maps them;
    - `search` builds `SearchQuery { projects: query.projects, .. }` and calls
      `self.0.search_partial(SearchIn::Workspaces(query.workspaces), q)`, mapping its result to
      `ConceptAnswer { hits: filter_map(concept_hit), unavailable }`;
    - `concept_hit` maps `about` and `project_id`, with D6's defensive arms;
    - the module doc drops "until MOD-112 M4" and states the reach.
- **Tests first**:
  - **`htui-mcp/tests/it/tools_search.rs`**. Scopes move to demo ids: `step_scope(project, workspace)`, with
    `Recording` answering `Result<ConceptAnswer, String>`. `ProjectId::new()` would now answer
    `not found: project …`.
    - `a_search_reaches_the_sessions_workspace` replaces `search_is_scoped_to_the_scopes_project`:
      - an agy step in Platform records `projects: [agy, @platform, htui]` and `workspaces: [PLATFORM]`, with
        limit 10 and empty types;
      - the narrowed call (`types`, `statuses`, `limit`) records its fields;
      - `projects` and `run_id` are still unknown fields.
    - `a_run_with_no_workspace_searches_every_workspace_of_its_project`:
      - after `upsert_workspace_project(Graphics, htui, 9)`, an htui step with `workspace_id: None` records both
        workspaces and vulkan-tutorials and `@graphics` among its projects;
      - with `Some(PLATFORM)` it records Platform alone.
    - `project_narrows_within_the_reach_and_refuses_outside`:
      - `"htui"` gives `projects == [htui]`, workspaces unchanged;
      - `"@platform"` gives the scope row;
      - `"vulkan-tutorials"` from a Platform step is refused with
        `out of scope: project vulkan-tutorials is not in this workspace`, and no query is recorded.
    - `hits_carry_their_project_and_a_canonical_key`, from an agy session:
      - an htui item hit reads `key: "htui:FEAT-1"`, `project: "htui"`;
      - an agy hit keeps a bare key;
      - an owner-document hit keeps `key: "agy"`;
      - a vulkan hit is dropped.
    - `note_and_transcript_hits_mark_their_author`:
      - a person note gives `author: {"by":"person"}`, an agent note `{"by":"agent"}`;
      - a transcript hit carries `run_id`, `step_id`, `phase`, `seq`, `event_kind: "assistant_text"` and
        `role: "agent"`;
      - a prompt hit carries `role: "htui"`;
      - all of them have `owner_kind: "item"`.
    - `every_snippet_is_scrubbed_failing_closed`: on `host.with_scrubber(MinimalScrubber::new(["hunter2-secret"]))`,
      a snippet holding the secret reads `[REDACTED]`, one holding `sk-ant-api03-…` reads
      `[withheld: it matched credential rule anthropic_api_key]`, and the other hits are intact.
    - `a_workspace_whose_index_failed_is_named`: `unavailable: [GRAPHICS]` answers `"unavailable": ["@graphics"]`;
      an empty list omits the key.
    - Adapted: `requirement_hits_carry_owner_kind_requirement` and `a_project_document_hit_…` (`project` field);
      `unknown_types_are_refused` (unknown name `"code"`; all five parse); the offer tests and
      `item_status_offers_exactly_the_three_statuses` (scopes only); `an_unavailable_index_is_is_error_with_its_cause`
      unchanged in meaning.
    - Snapshot `a_fresh_chat_scope_sees_box_profile_and_search_concepts`: only the `search_concepts` entry moves
      (description, `types` enum, `statuses` description, `project` property). Accept with
      `cargo insta test -p htui-mcp --all-features --accept` and read the diff.
  - **`htui-mcp/src/search.rs` tests**: `a_concept_type_parses_its_own_wire_name_only` over five names, with
    `"code"` unknown.
  - **`htui/src/mcp_search.rs` tests**:
    - `a_hit_outside_the_queried_projects_is_never_returned` (was `a_hit_in_another_project_…`, now `projects`);
    - `hits_map_every_field_by_hand` adds `project_id`, `about: None`, a note hit (`ConceptAbout::Note`) and a
      transcript hit (`ConceptAbout::Transcript`);
    - `the_search_reads_the_named_workspaces_and_the_global_collection` replaces
      `a_session_search_reads_every_collection_…`: points in ws A, ws B and global, with `workspaces: [A]`, find
      A's and global's only;
    - `a_query_naming_no_type_finds_notes_and_transcripts` replaces `notes_and_transcripts_are_not_returned_…`, and
      keeps its defensive `concept_hit` assertions (mismatched owner or about map to `None`);
    - `a_failing_workspace_is_named_unavailable`: `MemIndex::failing_in(B)` gives `unavailable: [B]`;
    - `an_index_failure_is_its_cause` and the offer tests unchanged.
- **Validate**:
  - `cargo nextest run -p htui-mcp --all-features` (lib and `it`; the box_profile snapshot must not move);
  - `cargo insta test -p htui-mcp --all-features --check`;
  - `cargo nextest run -p htui --all-features --lib -E 'test(/^mcp_search::/)'`;
  - `cargo check -p htui --all-features --all-targets` (`lib.rs:269` and `worker_cmd.rs:145` attach the handle
    unchanged);
  - `cargo clippy -p htui-mcp -p htui --all-features --all-targets -- -D warnings`;
  - `cargo clippy -p htui-mcp -p htui -- -D warnings`;
  - `cargo fmt -p htui-mcp -p htui --check`;
  - `bash scripts/gate.sh --only doc`.

### T3: The live agent search case and the docs (tests first)

- **Depends on**: T2.
- **Action**: D14 and the live proof.
  - **`htui/tests/it/qdrant_worker.rs`**: one new case,
    `an_agent_search_finds_a_member_projects_note_and_transcript_and_nothing_outside_its_reach`. Its module path
    puts it in the `live-qdrant` group (`.config/nextest.toml`), and it holds `test_qdrant()`'s turn. It needs no
    Postgres. The steps:
    - `let store = MemStore::demo();`;
    - append an `assistant_text` event at `STEP_PLAN` seq 8: "Quokka telemetry reconciled under the lease."
      (`append_events(StepFence::Unleased, ..)`);
    - add an htui agent note on `HTUI_FEAT_1` (`via_step_id: Some(STEP_PLAN)`): "Quokka telemetry for the
      platform";
    - add a person note on `VULKAN_FEAT_1`: "Quokka telemetry for the shader cache";
    - `Indexer::sync` Platform's scope (`htui`, `agy`, `@platform`) into a prefixed Platform collection and
      Graphics' scope (`vulkan-tutorials`, `@graphics`) into a prefixed Graphics one (`testkit::qdrant_connect_to`,
      `HashEmbedder::new(DENSE_DIM)`);
    - a test-local `LiveIndex: ConceptIndex` maps `SearchIn::Workspaces(ws)` to the prefixed stores that exist,
      records each `within`, searches each, and merges with `concepts_worker::merge_hits`; its `sync` answers
      `Ok(SyncReport::default())`;
    - `McpHost::new(Backend::memory(store.clone())).with_search(Arc::new(McpSearch::new(Arc::new(live))))`;
    - open an agy step scope with `workspace_id: Some(WORKSPACE_PLATFORM)`, then call `search_concepts`.

    Assert that:
    - `"Snapshot sizes fixed"` finds a `note` hit `key: "htui:FEAT-1"`, `project: "htui"`, `author: {"by":"person"}`
      (the demo's `NOTE_2`);
    - `"Quokka telemetry"` finds the transcript hit (`step_id` = `STEP_PLAN`, `seq` 8, `role: "agent"`,
      `key: "htui:FEAT-1"`) and the htui note with `author: {"by":"agent"}`, and no hit with project
      `vulkan-tutorials`;
    - the recorded `within` is `Workspaces([PLATFORM])` only;
    - a direct search of the Graphics store for `[PROJECT_VULKAN]` does find the vulkan note, so its absence comes
      from the scope;
    - `{"project": "vulkan-tutorials"}` is refused out of scope;
    - `{"types": ["item"]}` returns no note or transcript;
    - every made collection is dropped at the end.
  - **`docs/htui-mcp.md`** (D14): line 83's row; the `search_concepts` paragraph at `:139-152`, which says:
    - what it searches (the reach, as "Reads across the workspace") and `project`;
    - the five `types` and the `statuses` rule;
    - the hit fields (D7), and that keys are canonical as in the reads;
    - the follow-ups (D8: `transcript_read` only on this session's own item);
    - snippets scrubbed, a withheld one named by rule;
    - `unavailable` naming a workspace whose index failed;
    - unchanged: offer, outage, nothing created in Qdrant.

    Also the scope bullet at `:241` (only `box_profile` is returned unscrubbed). Replace M3 T5's "not returned to
    agents yet" sentence.
  - **`docs/htui-worker.md:515`**: "MCP `search_concepts` reads the collections of the session's workspace (its
    run's, or every workspace of its project) and the global one; one that fails is skipped, logged and named in
    the answer's `unavailable` while the others answer. The search fails only when no workspace collection
    answered."
- **Tests first**: the live case above, written before the docs; it passes once T2 is in.
- **Validate**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^qdrant_worker::/)'` with
    `HTUI_TEST_QDRANT_URL` set (a `skipped:` line means it did not run);
  - `cargo clippy -p htui --all-features --all-targets -- -D warnings`;
  - `cargo fmt -p htui --check`;
  - `bash scripts/gate.sh --only doc`;
  - `git diff --check docs/htui-mcp.md docs/htui-worker.md`;
  - the anchors the paragraph links (`#reads-across-the-workspace`) resolve, checked by reading.

## Validation

- Per-task checks above; then the sandbox gate `bash scripts/gate.sh` (live Qdrant suites included).
- `cargo clippy --workspace -- -D warnings` (featureless) once after T2.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| M3 T5 adds `Hit` literals T1 does not list | Certain | T1 recounts with a text search at its start; the compiler names the rest |
| A session's `read_reach` read fails where the old tool needed no store | Low | Same failure the read tools already answer (`store unavailable: …`); the session's store is the one every write uses |
| Prompt events (htui-assembled from the item) crowd an agent's own item's hits | Medium | `types` filter; measured by MOD-162's rerun (M3's observation); not filtered here |
| Agents try `transcript_read` on another item's step | Medium | Refused with M2's sentence; D8 in the docs; MOD-151 describes the tools |
| A workspace with no scope row cannot be named by slug | Low | Falls back to the workspace id (D10) |
| The live case's `LiveIndex` diverges from `QdrantIndex`'s collection naming | Low | `partial_answer` and naming are unit-tested in T1 on `MemIndex`; the live case proves the Qdrant filter and payload path |

## Acceptance

- [ ] All tasks complete, each with its own commits
- [ ] Sandbox gate green, live Qdrant suites included
- [ ] An agent in agy finds htui's note and transcript event by meaning, with canonical keys and authors, and finds
      nothing of vulkan-tutorials (T3 live case)
- [ ] `project` narrows within the reach and refuses outside it; every snippet is scrubbed; a failed workspace is
      named; an outage answers `knowledge search unavailable` (T2)

## Open questions for the maintainer

None blocking. Plan choices the maintainer may revisit:
- Note hits mark only person or agent, not the step's phase (D7); `item_read` on the key gives the rest.
- The session's own step's transcript (its prompt, its own text) is not excluded from its search results.
- `SearchIn::Everywhere` stays without a production caller (D13).

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `ConceptQuery` has one `project`; `ConceptType::ALL` is 3; `ConceptHit` derives `Serialize` with 8 fields; `ConceptSearch::search` answers `Result<Vec<ConceptHit>, String>` | true | `htui-mcp/src/search.rs:14-32`, `:37-48`, `:64`, `:95-120` |
| C2 | The tool sends `project: ctx.session.scope.project_id`, refuses `project`/`projects` as unknown fields, describes "this project's items, documents and requirements", and is advertised by `caps.search` | true | `htui-mcp/src/tools/search.rs:26-44`, `:65-71`, `:102-109`; `tools_search.rs:211-224` |
| C3 | `McpSearch` searches `SearchIn::Everywhere`, sends `AGENT_TYPES` (3) when no type is named, and `concept_hit` drops notes and transcripts | true | `htui/src/mcp_search.rs:41-66`, `:72`, `:83-109` |
| C4 | `SearchIn::Workspaces` reads the named workspaces' collections plus global; `Everywhere`'s only production caller is `McpSearch` | true | `concepts_worker.rs:87-96`, `:1043-1058`, `:1359-1366`; text search `SearchIn::Everywhere` (9 hits: 2 impl arms, 6 tests, `mcp_search.rs:61`) |
| C5 | `partial_answer` logs and skips a failed collection when a workspace answered and errs otherwise; nothing reports which failed | true | `concepts_worker.rs:120-151` |
| C6 | `ConceptIndex` implementors: `QdrantIndex`, `MemIndex`, test `Recording`, `store_worker.rs` `UrlChanges`/`Publishes`, `mcp_search.rs` `Unoffered` | true | `relations implementations` of `ConceptIndex` |
| C7 | `ConceptSearch` implementors: `McpSearch` and `tools_search.rs`'s `Recording` only | true | text search `ConceptSearch for` (2 hits) |
| C8 | `ReadReach` has `home`, `workspaces`, `projects` (`ReachProject { id, slug }`), `project_ids()`, `slug()`, `canonical_key()` | true | `htui-core/src/model/reach.rs:14-115` |
| C9 | The read tools resolve the reach per call with `WorkerStore::read_reach(store, scope.project_id, scope.workspace_id)`; an unknown home is `NotFound` | true | `item_query.rs:109`, `item_read.rs:58`, `document_read.rs:90`; `store/worker.rs:741-748`; `mem.rs:9209-9255` |
| C10 | The out-of-reach slug refusal reads `project <slug> is not in this workspace` behind `out of scope: ` | true | `reads.rs:53-62`, `:593`; `reads/requirement.rs:284-286`; `tools_read.rs:383` |
| C11 | `WorkerStore::scope_project(workspace)` exists beside `ReadStore::scope_project` | true | `store/worker.rs:698`; `store/traits.rs:396` |
| C12 | `scrubbed_read` withholds an unmaskable leaf by rule and fits the answer to `READ_BUDGET`; `read_refusal` keeps the prefixes | true | `htui-mcp/src/tools/mod.rs:165-190`; its tests `a_read_withholds_a_leaf_…` |
| C13 | `Author` serialises `{"by":"person"}` / `{"by":"agent", …}`; `TranscriptEvent.role` is the author mark | true | `reads.rs:193-214`; `reads/transcript.rs:49-64` |
| C14 | The box_profile `tools_list_per_scope_shape` snapshot holds no `search_concepts` entry; the `tools_search` fresh-chat snapshot does | true | python text search of both `.snap` files ("Searches this" only in `it__tools_search__…snap:17`) |
| C15 | `Hit` has no project; `hit()` and `MemVectorStore::search` are its only non-test constructors; the payload always has `project_id` | true | `vector.rs:610-635`, `:1036-1057`, `:1994-2004`, `:81` |
| C16 | `Hit` literal sites span `htui-bench`, `concepts.rs`, `concepts_worker.rs`, `mcp_search.rs`, `state_cmd.rs`, `concepts_search.rs` | true | text search `Hit {` (54 hits; M4 T1 list) |
| C17 | `ConceptQuery` construction sites: `tools/search.rs:102`, `tools_search.rs:193`, `:200`, `mcp_search.rs:225`, `:334`, `:343`, `:352` | true | text search `ConceptQuery` (18 hits) |
| C18 | `ConceptHit` construction sites: `mcp_search.rs:87`, `:287`, `:297`, `:307`, `:318`; `tools_search.rs:147`, `:231`, `:276` | true | text search `ConceptHit {` (10 hits incl. the struct and a fn signature) |
| C19 | The offer is read once at `open` (`config.search.filter(offered)`), and `QdrantIndex::offered` is "a URL resolves", one database-wide setting | true | `host.rs:419-431`; `concepts_worker.rs:576-598`, `:1085-1087`; `docs/htui-worker.md:519-523` |
| C20 | `tools_search.rs` opens sessions on `ProjectId::new()` projects and uses `"note"` as an unknown type | true | `tools_search.rs:160-200`, `:394-433` |
| C21 | Demo: Platform holds htui (0), agy (1) and scope row `@platform`; Graphics holds vulkan-tutorials (0) and `@graphics` | true | `fixtures.rs:158-166`, `:213-217`, `:733-751` |
| C22 | Demo `NOTE_2` on `HTUI_FEAT_1` holds "Snapshot sizes fixed"; `STEP_PLAN` takes an appended event under `StepFence::Unleased` | true | `qdrant_live.rs` `a_note_and_a_transcript_event_are_found_after_a_sync` (commit `0788bac9`) |
| C23 | `McpHost::client` and `with_scrubber` are public; `Backend::memory(store.clone())` shares the store | true | `host.rs:262-307`; `tools_read.rs:80-83` |
| C24 | `qdrant_worker::` tests are in the `live-qdrant` group | true | `.config/nextest.toml` filter `test(/^qdrant_live::|^qdrant_worker::|live_qdrant/)` |
| C25 | `--search-items` names failed or missing workspaces and never the global collection | true | `concepts.rs:1594-1636` (`combine`) |
| C26 | M5's `item_create` is item-scoped and leaves the fresh-chat snapshot alone; M5 T7 edits `docs/htui-mcp.md` | true | `.claude/plans/mod-112-m5-item-drafts.plan.md:470-477`, `:304` |
| C27 | `docs/htui-mcp.md` says snippets are unscrubbed and the search is project-only | true | `docs/htui-mcp.md:139-152`, `:241` |
