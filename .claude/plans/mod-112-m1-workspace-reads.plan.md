# Plan: MOD-112 M1 — Workspace read scope and item reads

**Source PRD**: `.claude/prds/mod-112-agent-context-over-mcp.prd.md`
**Selected Milestone**: 1 — Workspace read scope and item reads
**Complexity**: Medium-Large (no migration; two `.sqlx` entries; five crates: htui-core, htui-store, htui-orch,
htui-mcp, htui)
**Status**: in-progress
**Run**: `/handoff-run MOD-112` in an hr sandbox (`hr/MOD-112`); CONFIRM waived by `/handoff-run`. Lane shape:
T1 (store, foundation) and T2 (scope field, foundation) have disjoint file sets; T3 needs T1; T4 needs T2 and T3.
On one tree run T1 → T2 → T3 → T4 (T2 and T1 both rebuild `htui-core` dependants, so side by side only in separate
worktrees). Verifier on T1 and T2 (foundations).

## Summary

An agent can read nothing of its workspace past its prompt. M1 gives every session a **read reach** derived from its
token (the run's `workspace_id`, else every workspace of its project) and two pre-approved tools over it:
`item_query` (status, project and a Qdrant-free literal text filter over keys, titles and bodies, paged) and
`item_read` (one item: body, links both ways with each end's state, documents by kind, notes and runs with their
authors, byte-capped and cursor-paged; anything outside the reach is the prompt's `R-PRM-2` one-line stub). The read
assembly lives in `htui-core` (`htui_core::reads`), generic over `WorkerStore`, so MOD-136's coordinator and M2's
document and requirement reads call the same code. Writes do not move: every write tool keeps MOD-147's reach.

## Decisions taken in this plan

- **D1 The reach on `ToolScope` is the token's input, resolved per call.** `ToolScope` gains one field,
  `workspace_id: Option<WorkspaceId>`: the engine copies `run.workspace_id` (`engine.rs:11010`, `run` in hand); both
  chat sites (`agent_worker.rs:1324` promoted, `:2882` fresh) set `None` (PRD: chats read every workspace of their
  project). Every test literal sets `None` unless it tests the reach. The host resolves the reach at each read call
  with one store read, `WorkerStore::read_reach(scope.project_id, scope.workspace_id) -> ReadReach`. Not resolved
  at `open`: `ToolHost::open` is synchronous (`host.open(scope)`, `engine.rs` `open_tools`; `host.rs:407`), so
  resolving there would mean an async read in the engine and both chat paths, a failure mode at step start for an
  optional read, and a frozen reach; one indexed query per read call is cheaper than that. MOD-136's item-less
  coordinator builds `ToolScope { project_id: <scope row>, workspace_id: Some(ws), .. }` and gets the same reach.
- **D2 `ReadReach` (new, `htui-core/src/model/reach.rs`).**
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct ReachProject { pub id: ProjectId, pub slug: String }
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct ReadReach {
      /// The session's project: bare keys resolve here; always `projects[0]`.
      pub home: ProjectId,
      /// The workspaces the reach spans, in `WorkspaceId` order; empty for a project in none.
      pub workspaces: Vec<WorkspaceId>,
      /// `home`, then per workspace its scope row and its members by `workspace_project.position`,
      /// each project once (first place kept).
      pub projects: Vec<ReachProject>,
  }
  impl ReadReach {
      pub fn contains(&self, project: ProjectId) -> bool;
      pub fn slug(&self, project: ProjectId) -> Option<&str>;
      pub fn project_ids(&self) -> Vec<ProjectId>;
      /// `Scope { workspace_id: workspaces[0] or the nil id, project_ids() }` for `items`, which reads only
      /// `project_ids` (`pg/read.rs:121-223`, `mem.rs:2091-2112`); the nil id is `workspace_search_scope`'s
      /// "nil startup workspace" precedent (`vector_sync.rs:571-575`).
      pub fn scope(&self) -> Scope;
      /// `KEY` when `project == home`, else `<slug>:KEY` (a scope row's slug is `@ws`, so `@ws:KEY`).
      pub fn canonical_key(&self, project: ProjectId, slug: &str, key: &str) -> String;
  }
  ```
  Contract of `read_reach(home, workspace)`: `Some(ws)` spans `[ws]` when the workspace exists, else nothing (a
  deleted workspace narrows the reach to `home`, never widens it); `None` spans every workspace of `home`: its
  `workspace_project` rows plus, for a scope row, its `owner_workspace_id` (the set `link_reaches` already uses,
  `mem.rs:4373-4384`, `pg/write.rs:450-479`). An unknown `home` is `NotFound { entity: "project" }`. Order is
  sorted in Rust after the query (no collation dependence); `Uuid` order is byte order in both Rust and Postgres.
- **D3 Three `WorkerStore` reads, no `ReadStore`/`WriteStore` change, no `ItemFilter` change.**
  ```rust
  fn read_reach(&self, home: ProjectId, workspace: Option<WorkspaceId>)
      -> impl Future<Output = Result<ReadReach>> + Send;
  /// [`ReadStore::items`].
  fn items(&self, scope: &Scope, filter: &ItemFilter)
      -> impl Future<Output = Result<Vec<ItemSummary>>> + Send;
  /// The items of `projects` whose key, title or body holds `needle` as a literal, case-insensitive substring
  /// (`%` and `_` are plain characters); an empty `needle` matches every item; unordered.
  fn item_text_matches(&self, projects: &[ProjectId], needle: &str)
      -> impl Future<Output = Result<Vec<ItemId>>> + Send;
  ```
  Implementors are exactly `MemStore` (`htui-core/src/store/worker.rs:916`), `PgStore` and `Writer`
  (`htui-store/src/worker.rs:123, :804`); `Backend` is not one. `items` forwards by path (byte-identical SQL, no
  `.sqlx`). `read_reach` and `item_text_matches` follow `target_binding`'s precedent of a `WorkerStore`-only method
  with its own body (`worker.rs:1363` Mem, `htui-store/src/worker.rs:585` Pg, `:1266` Writer): inherent
  `MemStore::{read_reach, item_text_matches}` in `mem.rs` over `State` (`workspaces_of`, `scope_row_of`,
  `workspace_projects`, `projects`), inherent `PgStore` ones in a new `pg/workspace_reads.rs`, `Writer` matching
  its two arms. **Why not widen `ItemFilter.text` to bodies**: 50 `ItemFilter {` sites in four crates (some full
  literals, `backlog/filter.rs:102`), the mirror's SQL (`cache/read.rs:499-598`) and the items query's `.sqlx` entry
  would all move for a filter only agents use; the separate id read is intersected with `items` in Rust (D7).
- **D4 Text filter semantics: the shipped one, widened to bodies.** Literal case-insensitive substring, as
  `ItemFilter.text` is today in all three backends (`item.rs:337-355`, `pg/read.rs:121-223` `position(lower(..) in
  lower(..))`, `mem.rs:2078` `to_lowercase().contains`). No tsvector exists in product code (only
  `htui-bench/src/pg_fts.rs:132`), and a stemmed search is ANA-37's Qdrant's job; this is the outage fallback
  (ANA-37 Q10). Non-ASCII case folding follows the database locale in Postgres and Unicode in `MemStore`, as the
  existing filter's doc says; the conformance cases pin ASCII only. Pg SQL (one `sqlx::query!`, new `.sqlx`):
  ```sql
  SELECT i.id AS "id: ItemId"
    FROM item i
   WHERE i.project_id = ANY($1)
     AND (position(lower($2::text) in lower(i.key)) > 0
       OR position(lower($2::text) in lower(i.title)) > 0
       OR position(lower($2::text) in lower(i.body)) > 0)
  ```
- **D5 Reach SQL (second new `.sqlx`)**: one `sqlx::query!` returning `(workspace_id, project_id, slug, position)`
  for the scope rows (`project.owner_workspace_id = ws`, position `-1`) and members (`workspace_project`) of the
  chosen workspaces, where the chosen set is `w.id = $2` when `$2` is not null, else the `link_reaches` set for
  `$1`. `home`'s slug comes from the existing `ReadStore::project` read (no new SQL). Override names (`"slug!"`,
  `"position!"`) for the `UNION ALL` columns.
- **D6 A qualified key resolves through MOD-147, then the reach decides.** `item_by_key(home, key)` already
  resolves `KEY` (home), `slug:KEY` and `@ws:KEY` and ignores `project` for a qualified key (`mem.rs:10887-10900`);
  it resolves any slug globally, so `htui_core::reads::resolve_key` then requires `reach.contains(item.project_id)`.
  A missing key and an out-of-reach key read the same: `out of scope: <key> is not an item of this workspace`
  (as `item_link` treats a missing key, `link.rs` `out_of_scope`), so a read never tells which keys exist elsewhere.
- **D7 `item_query`** = `items(reach.scope() narrowed by project, ItemFilter { statuses, project_ids, ..default })`,
  then, with `text`, kept to the ids `item_text_matches(projects, text)` answers; store order (reach order, prefix,
  number). Args (`deny_unknown_fields`, plain comments, schemars attribute descriptions as `link.rs` does):
  `text?` (trimmed; blank → `invalid arguments: text is empty`), `statuses?` (`open`/`blocked`/`closed`, as
  `search_concepts`), `project?` (a slug in reach: `api`, `@shop`; else `out of scope: project <slug> is not in this
  workspace`), `limit?` (1-50, default 20; else `invalid arguments: limit is 1 to 50`), `cursor?`. Answer:
  `{"items": [{"key", "title", "state", "project"}], "total", "next_cursor"?}`; `key` canonical (D2), `title`
  through `one_line_title` (`render.rs:202`), `state` the `ItemState` id. **Paging**: by count, cursor
  `q:<offset>` (opaque to the agent; anything else → `invalid arguments: unknown cursor`); 50 rows of one-line
  titles stay under ~10 KiB, so no byte cap beyond the title cut.
- **D8 `item_read`** args `key?` (omitted: the session's item; no item and no key → `invalid arguments: name a
  key`), `cursor?`. Whole answer, in this order:
  - `key`, `project`, `title`, `status`, `state` (from the root `LinkNode`, which carries the latest run and
    landing; `Item` does not), `resolution`, `body` (cut at `ITEM_BODY_BYTES` = 12 KiB on a char boundary,
    `body_truncated: true` when cut);
  - `links`: the root's live edges from `links(id, 1)` (both directions, `mem.rs:2131-2198`), each
    `{"direction": "out"|"in", "kind", "key", "title", "state"}` in reach, or `{"direction", "kind", "stub"}` out of
    reach, where `stub` is the prompt's `R-PRM-2` line (D9); `document_links` from `LinkGraph.documents` of the
    root: `{"kind", "owner", "doc_kind", "version", "latest"}`, owner canonical, `title` only when in reach;
  - `documents`: `documents(id)` grouped by kind, kind order by bytes: `{"kind", "latest_version", "title",
    "versions", "author"}` (bodies are M2's `document_read`);
  - `notes`: newest first by `(created_at, id)`, at most `NOTES_PAGE` = 10 and `NOTES_BYTES` = 16 KiB of bodies (a
    page's first note longer than the budget is cut, `truncated: true`), each `{"at", "author", "body"}`;
    `notes_next` when more;
  - `runs`: `runs(id)` (newest first, `run.rs:1994`), at most `RUNS_PAGE` = 3, each `{"status", "kind", "mode",
    "queued_at", "finished_at", "failure"?, "steps": [{"phase", "attempt", "fanout", "status", "gate_outcome"?,
    "verify_outcome"?, "exit_code"?, "agent"?, "commits": [{"repo", "before", "after"?}]}]}`; `failure` and
    `gate_note` cut at 1 KiB; commits from `step_commits(step)` for the page's steps only, repo names from
    `repos(item.project_id)`; `runs_next` when more.
  - With `cursor` (`notes:<NoteId>` or `runs:<RunId>`, the last one returned), the answer is only `{"key",
    "notes", "notes_next"?}` or `{"key", "runs", "runs_next"?}` for the entries after it. A cursor naming no entry
    of this item → `invalid arguments: unknown cursor`.
  - **Authors** (`R-ID-6`, ANA-36 §7.4 rule 3): `{"by": "person"}` for a note with no `via_step_id` and a document
    with no `produced_by_step_id`; `{"by": "agent", "phase", "attempt", "agent"?}` when the step is among the item's
    runs' steps (`RunStepSummary`), else `{"by": "agent"}`. No person name: `WorkerStore` has no user read, and
    `created_by` alone is a UUID. Another agent's note is item work marked with its author (ANA-36 Q9).
  - Bound: the whole answer of an item at every cap serialises under `READ_BUDGET` = 48 KiB (pinned by a test).
- **D9 One stub text.** `render.rs` gains `pub fn stub_line(qualified_key: &str, title: &str, state: ItemState) ->
  String` (`- <qualified_key> - <one_line_title(title)> (<state.word()>)`), and `UpstreamEntry::one_liner(false)`
  (`render.rs:385-394`) returns it, `pending` appending ` - no summary yet` as today; the prompt's bytes do not
  change (its render tests and digests are the pin). A stub's key is always `slug:KEY` (an out-of-reach item is
  never in `home`).
- **D10 Reads are scrubbed leaf by leaf and withhold, never refuse.** ANA-36 §7.4 rule 5: everything returned is
  scrubbed, failing closed. A write refuses the call (`tools/mod.rs:124` `scrubbed`); a read cannot, or one old
  person-written note with a key in it would make its item unreadable forever. `htui_core::reads::scrub_read(
  scrubber: &dyn Scrubber, value: &mut Value) -> Result<(), Unmasked>` scrubs the whole answer (masking known
  secrets, `scrub.rs:162-180`); on `Unmasked { path, rule }` it replaces the leaf at the JSON pointer `path` (for a
  key match, the object `path` names) with `"[withheld: it matched credential rule <rule>]"` (the
  `command.rs:722` wording) and scrubs again, until clean; bounded by the number of leaves. `Err` only when `path`
  is `""` (the whole document), which the tool answers `refused: the read matched credential rule <rule>`. Both
  tools pass their whole JSON through it, keys and titles included.
- **D11 Advertised to every session, pre-approved.** `advertised: |_, _| true` for both (a fresh chat has a project
  and so a reach). Neither is in `ASKING_TOOLS` (`tools.rs:154-159`), so `pre_approve` allows both under `ask`
  with no code change. Appended to `ALL` (13 → 15) as `item_query`, `item_read`, so no existing tool moves place;
  `tools/list` pins that list a scope's tools gain the two names at the end.
- **D12 Results**: JSON text through `Ok(Value)`, string refusals through `ToolError`, as every tool
  (`structuredContent` is MOD-151's). Prefixes: `out of scope:`, `invalid arguments:`, `refused:` (D10),
  `store unavailable:` (`store_error`). `ReadRefusal { OutOfScope(String), Invalid(String), Store(StoreError) }` in
  `htui-core` maps to them in the tool.
- **D13 Writes unchanged.** `note_add`, `item_status`, `item_link`, `document_write` keep their item and reach
  (MOD-147's `link_reaches`, which for a run with a workspace can be wider than the read reach; unchanged on
  purpose, out of M1). A negative test pins it (T4).
- **D14 TUI `Backend` and offline.** Nothing to add: the MCP host's store is `WorkerHost::writer`, a `Writer`
  (`htui-store/src/worker.rs:1416-1420`), never `Backend`; offline `Backend::writer` is `None` and `open` refuses
  (`host.rs:407`, `ToolHostError::Offline`). `CacheStore` and `Backend` are untouched.
- **D15 Futures.** No engine future is added (the engine only copies a field). The conformance runner's arms are
  boxed as every list's are (MOD-137, `conformance.rs:2028-2056`). The two tool arms in `dispatch` call one
  `htui_core::reads` function each; box them (`Box::pin(..).await`) since `item_read` awaits five store reads.
- **Requirements.** `R-MCP-1` (reads widen to the workspace, writes stay on the run), `R-MCP-2` (`item_read`,
  `item_query`), `R-PRM-2` (stubs, D9), `R-ID-6` (authors, D8), `R-ID-7`/`R-SEC-3` (D10), `R-NF-2` (D4: no Qdrant).

## Shared decisions (prepend to every brief)

> MOD-112 M1. `ToolScope` gains `workspace_id: Option<WorkspaceId>` (engine: `run.workspace_id`; chats and test
> literals: `None`). The host resolves `WorkerStore::read_reach(scope.project_id, scope.workspace_id) -> ReadReach`
> per read call: `home` first, then each workspace's scope row and members by position, deduplicated; `Some(ws)` =
> that workspace, `None` = every workspace of `home` (as `link_reaches`). New `WorkerStore` reads (MemStore, PgStore,
> Writer only): `read_reach`, `items` (forwards `ReadStore::items`), `item_text_matches(projects, needle)` (literal
> case-insensitive substring of key, title or body; `%`/`_` literal; empty needle matches all). No migration;
> `CASES` 395 unchanged; new list `WORKSPACE_READ_CASES` (6); two new `.sqlx` entries. Read assembly in
> `htui_core::reads` (generic over `WorkerStore`): `resolve_key`, `item_query`, `item_read`, `scrub_read`. Missing and
> out-of-reach keys read `out of scope: <key> is not an item of this workspace`; out-of-reach link ends are the
> prompt's stub line (`render::stub_line`). Reads withhold an unmaskable leaf as `[withheld: it matched credential
> rule <rule>]`. Tools `item_query`, `item_read` appended to `ALL` (15), advertised always, pre-approved (not in
> `ASKING_TOOLS`). Results stay JSON text with string refusals. Writes unchanged. Pg SQL: `sqlx::query!` only.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| `WorkerStore`-only read with its own body | `htui-core/src/store/worker.rs:1363`, `htui-store/src/worker.rs:585, :1266` (`target_binding`) | trait method doc, Mem inherent / Pg body, `Writer` matching `Memory`/`Online` |
| Forwarding read | `htui-store/src/worker.rs:124-128`, `:805-807` | `ReadStore::item(self, id).await` by path, traits never imported (E0034 note `:5-7`) |
| Narrow case list | `conformance.rs:2014-2072` (`WORKER_LOG_CASES`, runner, `run_all_*`), pg loop `pg_conformance.rs` `pg_store_worker_log_conformance` | list, boxed runner bound `WriteStore + <trait>`, fresh store per case, pins in `mem_store.rs:56-174` |
| Reach semantics | `mem.rs:4373-4413` (`workspaces_of`, `link_reaches`), `pg/write.rs:450-479` | union of `workspace_project` and `owner_workspace_id` |
| Tool file | `htui-mcp/src/tools/link.rs` | `ToolDef`, `deny_unknown_fields` args with schemars attribute descriptions, `WorkerStore::x(store, ..)` by path, `store_error` |
| Withheld text | `htui-mcp/src/tools/command.rs:712-722`, `command_async.rs:671` | `[... withheld: it matched credential rule <rule>]` |
| Tool tests | `htui-mcp/tests/it/tools_backlog.rs` (`Leased`, `scope`), `tools_search.rs:84-110` | `McpHost::new(Backend::memory(MemStore::demo()))`, `client.call`, `refused(&answer)` |

## Files to Change

| Task | Files (owned) |
|---|---|
| T1 | `crates/htui-core/src/model/reach.rs` (new), `crates/htui-core/src/model/mod.rs`, `crates/htui-core/src/store/worker.rs`, `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/conformance.rs`, `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/src/pg/workspace_reads.rs` (new), `crates/htui-store/src/pg/mod.rs`, `crates/htui-store/src/worker.rs`, `crates/htui-store/.sqlx/query-*.json` (two new), `crates/htui-store/tests/it/pg_conformance.rs` |
| T2 | `crates/htui-orch/src/tools.rs`, `crates/htui-orch/src/engine.rs`, `crates/htui-mcp/src/host.rs`, `crates/htui-mcp/src/tools/box_profile.rs`, `crates/htui-mcp/src/tools/command_async.rs`, `crates/htui-mcp/tests/it/{channel,tools_backlog,tools_command,tools_command_async,tools_command_log,tools_permission,tools_search,tools_toolbox}.rs`, `crates/htui/src/agent_worker.rs`, `crates/htui/src/store_worker.rs`, `crates/htui/tests/it/mcp_stdio.rs` |
| T3 | `crates/htui-core/src/reads.rs` (new), `crates/htui-core/src/lib.rs`, `crates/htui-core/src/prompt/render.rs` |
| T4 | `crates/htui-mcp/src/tools/item_query.rs` (new), `crates/htui-mcp/src/tools/item_read.rs` (new), `crates/htui-mcp/src/tools/mod.rs`, `crates/htui-mcp/src/host.rs`, `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`, `crates/htui-mcp/tests/it/tools_read.rs` (new), `crates/htui-mcp/tests/it/main.rs`, `crates/htui-mcp/tests/it/{tools_backlog,tools_command,tools_permission,tools_search,tools_toolbox}.rs`, `crates/htui-mcp/tests/it/snapshots/it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`, `crates/htui/src/agent_worker.rs`, `docs/htui-mcp.md` |

T1 ∩ T2 = ∅, T1 ∩ T3 = ∅, T2 ∩ T3 = ∅. T4 ∩ T2 = `host.rs`, the five `tests/it/tools_*.rs`, `agent_worker.rs`: T4
after T2. T3 builds on T1's `ReadReach` and `WorkerStore` reads; T4 on T2's field and T3's functions.
Foundations: **T1** (store), **T2** (scope field).

## Tasks

### T1: Workspace reads in the store: `ReadReach`, three `WorkerStore` reads, cases (foundation; tests first)

- **Depends on**: nothing.
- **Action**: D2, D3, D4, D5. `model/reach.rs` with `ReachProject`, `ReadReach` and its five methods (module doc
  cites MOD-112 M1 D1-D2); `pub mod reach; pub use reach::{ReachProject, ReadReach};` beside `scope`
  (`model/mod.rs:255`). In `WorkerStore` (`store/worker.rs:167`) add `items` to the "ReadStore reads" group
  (comment count 17 → 18) and a new group `// -- MOD-112 M1 (plan D3): the workspace reads` with `read_reach` and
  `item_text_matches`, docs per D2/D3 (each says what an empty or unknown input answers).
  - `MemStore`: inherent `pub async fn read_reach(&self, home, workspace) -> Result<ReadReach>` and
    `pub async fn item_text_matches(&self, projects: &[ProjectId], needle: &str) -> Result<Vec<ItemId>>` in
    `mem.rs` (beside `run_batch_spend`, `:1710`), over `State` (`workspaces_of` `:4373`, `scope_row_of` `:9165`,
    `workspace_projects`, `projects`, `items`); the `impl WorkerStore for MemStore` (`store/worker.rs:916`)
    forwards to them and `items` to `ReadStore::items`.
  - `PgStore`: new `pg/workspace_reads.rs` (`mod workspace_reads;` in `pg/mod.rs`) with inherent
    `pub(crate) async fn read_reach` / `item_text_matches`: the D4 and D5 statements (`sqlx::query!`, `map_sqlx`),
    `ReadStore::project(self, home)` for `home`'s slug and the `NotFound`. Sort and dedupe in Rust per D2.
    `impl WorkerStore for PgStore` (`htui-store/src/worker.rs:123`) forwards; `Writer` (`:804`) forwards `items`
    through `ReadStore::items(self, ..)` and matches its arms for the other two (as `target_binding` `:1266`).
- **Tests first**: new `WORKSPACE_READ_CASES` in `conformance.rs` (after `INDEX_CHANGES_CASES`; doc: "A seventh
  list ... bound to `WriteStore + WorkerStore`"), `run_workspace_read_case` (boxed, `Box::pin`), inline match with
  `panic!` on an unknown name, `run_all_workspace_reads`. Cases (fixture: Platform = htui, agy, `@platform`;
  Graphics = vulkan-tutorials, `@graphics`; `fixtures.rs:733-785`):
  1. `read_reach_of_a_recorded_workspace_is_its_scope_row_and_members`: `(htui, Some(PLATFORM))` → projects
     `[htui, @platform, agy]` with slugs, workspaces `[PLATFORM]`; `(htui, Some(GRAPHICS))` → `[htui, @graphics,
     vulkan-tutorials]` (a recorded workspace wins even when `home` is not its member);
  2. `read_reach_without_a_workspace_spans_every_workspace_of_the_project`: `upsert_workspace_project` (traits.rs:874)
     joins vulkan-tutorials to Platform; `(vulkan, None)` → workspaces `[PLATFORM, GRAPHICS]` (id order), projects
     `[vulkan-tutorials, @platform, htui, agy, @graphics]`; `(@graphics, None)` → `[@graphics, vulkan-tutorials]`;
  3. `read_reach_narrows_to_home_for_no_or_an_unknown_workspace`: `remove_workspace_project(GRAPHICS, VULKAN)` then
     `(vulkan, None)` → `[vulkan-tutorials]`, no workspaces; `(htui, Some(WorkspaceId::new()))` → `[htui]`;
     unknown `home` → `NotFound { entity: "project", .. }`;
  4. `item_text_matches_finds_key_title_and_body_case_insensitively`: mint an item in agy whose body alone holds
     `Zebra-Crossing`; needle `zebra-crossing` finds it, `feat-1` finds htui's and agy's `FEAT-1` by key, a title word
     in other case finds its item; projects `[htui]` never returns agy's;
  5. `item_text_matches_takes_percent_and_underscore_literally`: bodies `50%_off` and `500 off`; needle `%_` finds
     only the first, `0%` only the first; `""` finds every item of the projects; `&[]` finds none;
  6. `worker_items_answers_what_read_store_items_answers`: `WorkerStore::items` equals `ReadStore::items` for the
     Platform scope, with and without `statuses`.
  Also: `case_names_are_unique` chains the new list and adds its length (message "seven lists");
  `run_workspace_read_case_accepts_every_name` beside `:48259`; `mem_store.rs` gains
  `mem_store_workspace_read_conformance` (`run_all_workspace_reads(|| async { MemStore::demo() })`, as `:45`) and
  pins `WORKSPACE_READ_CASES.len() == 6` ("MOD-112 M1's six workspace-read cases (plan D2-D5)");
  `pg_conformance.rs` gains `pg_store_workspace_read_conformance` (a loop as `pg_store_worker_log_conformance`,
  one database per case) asserting the same 6. `ReadReach` unit tests in `reach.rs`: `contains`, `slug`,
  `canonical_key` (bare in home, `slug:KEY`, `@ws:KEY`), `scope()` (first workspace, nil when none).
- **Pins**: `CASES` 395 and every other list unchanged.
- **`.sqlx`**: two new entries (610 → 612; `find crates/htui-store/.sqlx -name 'query-*.json' | wc -l`). Recipe
  `docs/hr-sandbox.md:225-241`: `psql -h localhost -p 5439 -U postgres -c "CREATE DATABASE htui_sqlx;"` (skip if it
  exists), `cd crates/htui-store`, `export DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx`,
  `cargo sqlx migrate run --source migrations`, `cargo sqlx prepare -- --all-targets --all-features`; commit only the
  two new files (a changed old entry means altered SQL; the compose `htui` database is empty, never prepare there).
- **Validate**: `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  `cargo nextest run -p htui-core --all-features --lib -E 'test(/conformance::tests::/) | test(/^model::reach::/)'`;
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'` (test DSN per
  `docs/hr-sandbox.md`; a skip line means it did not run); `cargo sqlx prepare --check -- --all-targets
  --all-features` in `crates/htui-store`; `cargo clippy -p htui-core -p htui-store --all-features --all-targets --
  -D warnings`; `cargo clippy -p htui-core -p htui-store -- -D warnings`; `cargo fmt -p htui-core -p htui-store
  --check`; `bash scripts/gate.sh --only doc`.

### T2: `ToolScope.workspace_id` at every construction site (foundation; tests first)

- **Depends on**: nothing (no T1 type is used).
- **Action**: D1. Field after `project_id` in `ToolScope` (`htui-orch/src/tools.rs:32-64`):
  ```rust
  /// MOD-112 M1 D1: the workspace the run was queued from (`run.workspace_id`); `None` for a run with
  /// none recorded and for every chat, whose reads then span every workspace of `project_id`. Reads
  /// only: no write tool reads it.
  pub workspace_id: Option<WorkspaceId>,
  ```
  Production: `engine.rs:11010` `workspace_id: run.workspace_id`; `agent_worker.rs:1324` and `:2882`
  `workspace_id: None` with a one-line comment (D1, PRD "chats read every workspace of their project"). Test
  literals (add `workspace_id: None`; a literal using `..base` needs nothing): `htui-orch` `tools.rs:844`,
  `engine.rs:27596`; `htui-mcp` `host.rs:623, :708, :904`, `tools/box_profile.rs:168, :173, :179`,
  `tools/command_async.rs:743`, `tests/it/channel.rs:32`, `tools_backlog.rs:154, :345, :352, :359`,
  `tools_command.rs:42, :62, :1029, :1096`, `tools_command_async.rs:32, :397`, `tools_command_log.rs:26, :497`,
  `tools_permission.rs:37`, `tools_search.rs:85, :105`, `tools_toolbox.rs:32, :518`; `htui` `store_worker.rs:8790`,
  `tests/it/mcp_stdio.rs:35` (32 literal openings; the compiler is the list's check). No tool reads the field yet.
- **Tests first**: `engine.rs` `a_phase_session_registers_its_scope` (`:27596`) expects `workspace_id` equal to the
  run's (give its run a `workspace_id` if the fixture run has none, so the copy is observable); a new
  `htui-orch` `tools.rs` unit test is not needed (plain field). `agent_worker.rs`: in the existing fresh-chat and
  promoted-chat lease tests, assert the registered scope's `workspace_id` is `None` if the test reads the scope;
  otherwise rely on the compiler.
- **Validate**: `cargo nextest run -p htui-orch --all-features --lib -E 'test(/^tools::/) |
  test(/a_phase_session_registers_its_scope/)'`; `cargo nextest run -p htui-mcp --all-features`;
  `cargo nextest run -p htui --all-features --lib -E 'test(/^agent_worker::/) | test(/^store_worker::/)'`;
  `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^mcp_stdio::/)'`; `cargo clippy -p htui-orch
  -p htui-mcp -p htui --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-orch -p htui-mcp -p htui --
  -D warnings`; `cargo fmt -p htui-orch -p htui-mcp -p htui --check`; `bash scripts/gate.sh --only doc`.

### T3: The read assembly `htui_core::reads` and the shared stub line (tests first)

- **Depends on**: T1 (`ReadReach`, `WorkerStore::{read_reach, items, item_text_matches}`).
- **Action**: D6-D10. `render.rs`: `pub fn stub_line` (D9) and `one_liner` through it. New `src/reads.rs`
  (`pub mod reads;` in `lib.rs`; module doc: MOD-112 M1, shared with MOD-136's coordinator and M2's document and
  requirement reads; no MCP types), all `pub`:
  ```rust
  pub const ITEM_QUERY_LIMIT_DEFAULT: u8 = 20;  pub const ITEM_QUERY_LIMIT_MAX: u8 = 50;
  pub const ITEM_BODY_BYTES: usize = 12 * 1024;  pub const NOTES_PAGE: usize = 10;
  pub const NOTES_BYTES: usize = 16 * 1024;      pub const RUNS_PAGE: usize = 3;
  pub const RUN_TEXT_BYTES: usize = 1024;        pub const READ_BUDGET: usize = 48 * 1024;
  pub enum ReadRefusal { OutOfScope(String), Invalid(String), Store(StoreError) }  // + From<StoreError>
  pub struct ItemQuery { pub text: Option<String>, pub statuses: Option<Vec<Status>>,
                         pub project: Option<String>, pub limit: u8, pub cursor: Option<String> }
  #[derive(Serialize)] pub struct ItemPage { items: Vec<ItemRow>, total: usize, next_cursor: Option<String> }
  #[derive(Serialize)] pub struct ItemRow { key, title, state: ItemState, project: String }
  pub async fn resolve_key<S: WorkerStore>(store: &S, reach: &ReadReach, key: &str)
      -> Result<Item, ReadRefusal>;
  pub async fn item_query<S: WorkerStore>(store: &S, reach: &ReadReach, query: &ItemQuery)
      -> Result<ItemPage, ReadRefusal>;
  pub async fn item_read<S: WorkerStore>(store: &S, reach: &ReadReach, item: ItemId, cursor: Option<&str>)
      -> Result<ItemRead, ReadRefusal>;          // the caller resolves the key (resolve_key) first
  #[derive(Serialize)] #[serde(untagged)] pub enum ItemRead { Whole(ItemView), Notes(NotesPage), Runs(RunsPage) }
  #[derive(Serialize)] #[serde(tag = "by", rename_all = "snake_case")]
  pub enum Author { Person, Agent { phase: Option<String>, attempt: Option<i32>, agent: Option<String> } }
  #[derive(Serialize)] #[serde(untagged)] pub enum LinkView { InReach { .. }, Stub { direction, kind, stub } }
  pub fn scrub_read(scrubber: &dyn Scrubber, value: &mut Value) -> Result<(), Unmasked>;
  ```
  Field names and order exactly D8's (`Option` fields `skip_serializing_if`). `ItemView` carries `key`, `project`,
  `title`, `status`, `state`, `resolution`, `body`, `body_truncated`, `links`, `document_links`, `documents`,
  `notes`, `notes_next`, `runs`, `runs_next`. Byte cuts on a char boundary (`str::floor_char_boundary` is unstable:
  walk back with `is_char_boundary`). Store reads in `item_read`: `item`, `links(id, 1)`, `documents`, `notes`,
  `runs`, `step_commits` per page step, `repos(item.project_id)`; text read and items read in `item_query`.
- **Tests first** (`reads::tests`, over `MemStore::demo()`, `test-support`/`demo` features; reach from
  `WorkerStore::read_reach`):
  - `resolve_key_reads_bare_qualified_and_scope_row_keys_in_reach` (`FEAT-1`, `agy:FEAT-1`, `@platform:WS-1` after
    minting one) and `…_refuses_missing_and_out_of_reach_alike` (`vulkan-tutorials:FEAT-1`, `NOPE-9`: same
    `OutOfScope` text);
  - `item_query_lists_the_reach_in_store_order_and_pages` (limit 2 → `next_cursor` `q:2`, the rest by cursor,
    `total`), `…_text_matches_body_only_words` (D4 through the assembly), `…_narrows_to_a_project_slug_and_refuses_one_out_of_reach`,
    `…_refuses_blank_text_bad_limit_and_a_foreign_cursor`;
  - `item_read_marks_links_both_ways_and_stubs_the_out_of_reach_end` (agy `FIX-1`: out `blocked_by` `ANA-1`
    in reach; out `origin` `vulkan-tutorials:FEAT-1` is exactly `stub_line("vulkan-tutorials:FEAT-1", <title>,
    <state>)`; htui `FEAT-1` has `in` edges from `FEAT-2`, `FEAT-3`, and agy `FEAT-1`);
  - `item_read_marks_note_and_document_authors` (fixture person notes `{"by":"person"}`; an `add_step_note` from a
    fixture step → `{"by":"agent","phase":..,"attempt":..}`; `FEAT-1`'s step-produced `plan` vs hand-written `prd`);
  - `item_read_pages_notes_and_runs_by_cursor` (25 notes → 10, cursor, 10, cursor, 5; a cursor of another item's
    note → `Invalid`); `item_read_caps_body_and_stays_within_the_read_budget` (20 KiB body, 30 notes of 4 KiB:
    `body_truncated`, `serde_json::to_vec(&view).len() <= READ_BUDGET`);
  - `scrub_read_withholds_only_the_unmaskable_leaf` (`MinimalScrubber`: a note with `sk-ant-api03-…` → that `body`
    is the withheld marker, siblings intact; a known secret is `[REDACTED]`; a document `""` that is one credential
    → `Err`);
  - `render.rs`: `stub_line_is_the_upstream_one_liner` (equal to `one_liner(false)` of an out-of-scope entry);
    existing render tests stay green unchanged.
- **Validate**: `cargo nextest run -p htui-core --all-features --lib -E 'test(/^reads::/) | test(/^prompt::/)'`;
  `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/prompt/)'`; `cargo clippy -p htui-core
  --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-core -- -D warnings`; `cargo fmt -p htui-core
  --check`; `bash scripts/gate.sh --only doc`.

### T4: The `item_query` and `item_read` tools (tests first)

- **Depends on**: T2 (`ToolScope.workspace_id`), T3 (`htui_core::reads`).
- **Action**: D1, D7, D8, D10-D13. New `tools/item_query.rs` and `tools/item_read.rs`, each a `pub(crate) const
  DEF: ToolDef` and `pub(crate) async fn call<H: WorkerHost>(ctx, args) -> ToolResult`:
  `let reach = WorkerStore::read_reach(store, scope.project_id, scope.workspace_id).await.map_err(store_error)?`,
  decode args (D7/D8 shapes; `#[serde(deny_unknown_fields)]`; plain comments, schemars `description` attributes;
  `statuses` items enum `open`/`blocked`/`closed`; `limit` `minimum`/`maximum`), call the `reads` function, map
  `ReadRefusal` per D12, `serde_json::to_value`, `reads::scrub_read(&*session.scrubber, &mut value)` (`Err` →
  `refused: the read matched credential rule <rule>`), `Ok(value)`. Descriptions (one sentence each):
  `item_query`: "Lists items of this session's workspace (its projects and the workspace's own items) by status,
  project or literal text in a key, title or body; works without knowledge search." `item_read`: "Reads one item of
  this session's workspace by key (this step's item when omitted): body, links both ways with their states,
  documents by kind, notes and runs with their authors; pages with `cursor`." `mod.rs`: `mod item_query; mod
  item_read;`, `ALL: [&ToolDef; 15]` with both appended, two `dispatch` arms (`Box::pin(..).await`, D15), module
  doc "fifteen tools", `the_table_is_the_pinned_order` gains both names.
- **Tests first**: new `tests/it/tools_read.rs` (`mod tools_read;` in `main.rs`), host `McpHost::new(Backend::memory(
  MemStore::demo()))` as `tools_search.rs` does:
  - `reads_resolve_across_the_recorded_workspace` (htui step, `workspace_id: Some(PLATFORM)`: `item_read
    agy:FEAT-1` answers it; `item_query` lists htui, `@platform` and agy items and none of vulkan's);
  - `a_run_with_no_workspace_reads_every_workspace_of_its_project` (`upsert_workspace_project` puts htui in
    Graphics too; `workspace_id: None` → `vulkan-tutorials:FEAT-1` reads; with `Some(PLATFORM)` → `out of scope`);
  - `out_of_reach_reads_are_out_of_scope_and_links_are_stubs` (vulkan item read refused with D6's text; agy
    `FIX-1`'s `origin` link is a `stub`);
  - `the_text_filter_finds_by_body_without_a_concept_index` (host with no search handle, `caps.search == false`:
    `item_query {"text": <body word>}` finds the item; `search_concepts` not listed);
  - `notes_carry_their_author` (person note and a `note_add` from another step of the item, then `item_read` from a
    second session: `{"by":"agent", ..}` and `{"by":"person"}`);
  - `a_credential_in_an_old_note_is_withheld_not_refused` (note body written through the store with an
    `sk-ant-api03-…` token: call succeeds, that body is `[withheld: it matched credential rule …]`);
  - `writes_stay_run_scoped_while_reads_widen` (D13: a `Some(PLATFORM)` htui session reads `agy:FEAT-1`;
    `item_link add` to `vulkan-tutorials:FEAT-1` is still `out of scope` and writes no link; `note_add` writes to
    the session's item only, nothing on `agy:FEAT-1`);
  - `bad_arguments_are_refused` (`run_id` key → `invalid arguments: unknown field`, limit 51, blank text, bad
    cursor, `item_read {}` in a fresh chat → `invalid arguments: name a key`);
  - `the_reads_are_listed_everywhere_and_pre_approved` (fresh chat, phase step: both names last in `tools/list`;
    `htui_orch::tools::pre_approve` over the lease adds `allow_once` for `mcp__htui__item_query` and `…item_read`).
  **Pins that move** (append the two names, D11): `host.rs` `the_lease_names_the_advertised_tools` (`:699-731`) and
  `an_unadvertised_tool_is_refused_by_the_host_with_minus_32602` (`:1003`); `tools_backlog.rs:367, :379, :1571`;
  `tools_command.rs:861, :871`; `tools_permission.rs:112, :120`; `tools_search.rs:338, :367, :377, :384, :468,
  :541`; `tools_toolbox.rs:524, :536`; `agent_worker.rs:10436` (`["box_profile", "permission_prompt"]` → `[...,
  "item_query", "item_read"]`); assertions using `contains` need nothing. Snapshots:
  `htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap` and
  `it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap` (review with `cargo insta review`;
  the diff must be the two new entries only). Rename nothing.
- **Docs** (`docs/htui-mcp.md`): the tools table (`:76-89`) gains both rows; "Which session gets which tools"
  (`:155-176`) gains "`item_query`, `item_read` | always"; a new "Reads across the workspace" subsection under
  "Scope" (`:192-233`): the reach (recorded workspace, else every workspace of the project; chats), keys
  (bare/`slug:KEY`/`@ws:KEY`), stubs, caps and cursors, authors, no Qdrant needed; the bullet "What a tool reads back
  ... is returned as stored, unscrubbed" becomes: `item_query`/`item_read` answers are scrubbed and an unmaskable
  text is withheld by rule; `box_profile` and `search_concepts` snippets still as stored.
- **Validate**: `cargo nextest run -p htui-mcp --all-features`; `cargo nextest run -p htui --all-features --lib -E
  'test(/^agent_worker::/)'`; `cargo insta test -p htui-mcp --all-features --check` (no pending snapshot);
  `cargo clippy -p htui-mcp -p htui --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-mcp -p htui --
  -D warnings`; `cargo fmt -p htui-mcp -p htui --check`; `bash scripts/gate.sh --only doc`.

## Validation

```bash
# main thread, once after the lane (sandbox; live Qdrant runs here on the tmpfs Qdrant)
bash scripts/gate.sh
```

Bookkeeping after the lane (not a task): `HANDOFF.md` conformance pin line (`:138`) gains `WORKSPACE_READ_CASES` 6;
the MOD-112 entry notes M1 landed; the PRD's M1 row `complete`; decision record per `workflow-docs.md` when the item
closes.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A missed `ToolScope` literal halts a later task at the workspace build | Medium | T2 owns all 32 openings in three crates and runs each crate's tests; the gate builds `--all-targets` |
| A tools/list pin outside `htui-mcp` is missed | Medium | T4 lists the known ones (incl. `agent_worker.rs:10436`); its check runs `agent_worker::` |
| Body substring scans grow slow on a big workspace | Low | One sequential scan over a workspace's items per text query, the same shape as today's key/title filter; measured if MOD-162 finds it |
| Pg and Mem reach order disagree | Low | Sorted in Rust after the query (D2), pinned by cases 1-3 on both stores |
| A withheld leaf hides useful text | Low | Only what the scrubber cannot mask (credential-shaped); the rule name says why; the write path already refuses such text |
| Read reach and link reach differ for a run with a workspace | Low | D13: writes keep MOD-147's reach deliberately; documented |

## Acceptance

- [ ] All tasks complete, each with its own commits
- [ ] Sandbox gate green (`bash scripts/gate.sh`)
- [ ] Read reach, no-Qdrant path, author marking and writes-unchanged metrics each pinned by a T4 test
- [ ] `WORKSPACE_READ_CASES` green on `MemStore` and `PgStore`

## Open questions for the maintainer

None blocking. Plan choices the maintainer may revisit: caps (D7, D8), the person author carrying no name (D8),
and chats using every workspace of their project even for a promoted step whose run records one (D1, as the brief
and PRD settle).

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `ToolScope` has no workspace field; it now also carries `extra_dirs` and `toolbox_writes` | true | `htui-orch/src/tools.rs:29-64` |
| C2 | `ASKING_TOOLS` is `command_run`, `command_start`, `command_cancel`, `permission_prompt`; `pre_approve` allows every other advertised tool under `ask` | true | `tools.rs:154-159`, `:180-199` |
| C3 | `open_tools` builds the scope with `run: &Run` in hand and does not copy `run.workspace_id`; `host.open(scope)` is synchronous | true | `engine.rs:10991-11053` (literal `:11010`, `host.open(scope)` no `.await`) |
| C4 | `Run.workspace_id: Option<WorkspaceId>` exists | true | `htui-core/src/model/run.rs:296` |
| C5 | Production `ToolScope` sites: engine and two chat sites (promoted `:1324`, fresh `:2882`); chats know no workspace | true | `agent_worker.rs:1319-1343`, `:2878-2900`; text search `workspace_id` in `agent_worker.rs`: one test hit (`:7151`) |
| C6 | 32 `ToolScope {` literal openings besides the struct itself, in htui-orch, htui-mcp and htui | true | Gortex text search `ToolScope {`: 48 hits incl. helper signatures; literal openings as listed in T2 |
| C7 | Tool table: `ALL: [&ToolDef; 13]` at `mod.rs:50`, `dispatch` `:85`, `args` `:109`, `schema_of` `:114`, `scrubbed` `:124` (refuses writes), `store_error` `:141`, pinned order test `:164` | true | `htui-mcp/src/tools/mod.rs` |
| C8 | `WorkerStore` implementors are exactly `MemStore`, `PgStore`, `Writer`; `Backend` is not one | true | text search `WorkerStore for`: `htui-core/src/store/worker.rs:916`, `htui-store/src/worker.rs:123, :804` |
| C9 | The MCP host's store is `WorkerHost::writer`; `Backend`'s is `Writer`; offline it is `None` and `open` refuses | true | `htui-store/src/worker.rs:1416-1420`; `writer.rs` module doc (MOD-25 "Online only"); `host.rs:407` `ok_or(ToolHostError::Offline)` |
| C10 | `WorkerStore` has `item`, `documents`, `runs`, `notes`, `links`, `run_steps`, `step_commits`, `repos`, `project`, `item_by_key`, `scope_project`, no `items`, no reach read | true | `htui-core/src/store/worker.rs:167-692` |
| C11 | `workspace_projects` is a `WriteStore` method (the brief said `ReadStore`) | amended | `traits.rs:891` `WriteStore.workspace_projects`; not needed by the plan (reach is read in one query) |
| C12 | `target_binding` is a `WorkerStore`-only method with its own body per implementor (precedent for D3) | true | `htui-core/src/store/worker.rs:1363`, `htui-store/src/worker.rs:585-600`, `:1266-1271` |
| C13 | `ItemFilter.text` matches key or title only, literal, case-insensitive, in Mem, Pg and the mirror; no body | true | `item.rs:337-355` (`text` doc); `pg/read.rs:121-223` (the `$5` clause, `position(lower(..))`); `mem.rs:2046-2087` (`:2078`); `cache/read.rs:540-546`, `:585-587` |
| C14 | No tsvector in product code | true | text search `tsvector`: only `htui-bench/src/pg_fts.rs:132` |
| C15 | 50 `ItemFilter {` sites across htui-core, htui-orch, htui-store, htui; `BacklogFilter::item_filter` is a full literal | true | text search `ItemFilter {` (50 hits); `ui/tabs/backlog/filter.rs:98-110` |
| C16 | `items` reads only `scope.project_ids` (order by position) in Mem and Pg | true | `mem.rs:2091-2112`; `pg/read.rs:121-223` (`$1` projects only) |
| C17 | Link reach = same project, or a member/scope row of any workspace of the step's project | true | `mem.rs:4373-4413`; `pg/write.rs:450-479` |
| C18 | `item_by_key` resolves `slug:KEY` by slug globally, ignoring `project`; a bare key in `project` | true | `mem.rs:10887-10900` |
| C19 | `links(id, hops)` walks both directions; `LinkNode` carries slug, key, title, status, latest run and landing; `documents` are the reached items' document links | true | `mem.rs:2131-2198`; `model/link.rs` `LinkNode`, `LinkGraph` |
| C20 | The `R-PRM-2` stub is `UpstreamEntry::one_liner`: `- <qualified_key> - <one_line_title> (<state word>)`; `one_line_title` is `pub` | true | `prompt/render.rs:385-394`, `:202`; `UpstreamEntry.in_scope` `model/link.rs` |
| C21 | `Item` has no latest-run field; `ItemState::word` gives `needs you`/`landing refused` | true | `item.rs:216-259`; `item.rs:111-117` |
| C22 | `Note` has `created_by`, `via_step_id`; `DocumentHead` has `produced_by_step_id`, `created_by`; `RunSummary` is newest first with `RunStepSummary` steps (phase, attempt, agent name); `RunStepCommit` has `repo_id`, hashes | true | `note.rs:11-26`; `document.rs:83-100`; `run.rs:1994-2033`, `:1910-1961`, `:1680-1689` |
| C23 | Scrubber masks in place then answers `Unmasked { path (JSON pointer), rule }`; reads today are returned unscrubbed per the doc; tails are "withheld" by rule | true | `scrub.rs:162-200`; `docs/htui-mcp.md` Scope section; `command.rs:722` |
| C24 | Narrow conformance lists with their own runner, pins in `mem_store.rs` and a pg loop; `case_names_are_unique` chains each list explicitly | true | `conformance.rs:2014-2072`, `:3424-3540`, `:48055-48084`, `:48241-48272`; `mem_store.rs:45`, `:56-174`; `pg_conformance.rs` `pg_store_worker_log_conformance` |
| C25 | `CASES` is 395 in both pins | true | `mem_store.rs:63-65`; `pg_conformance.rs` `EXPECTED_CASES: usize = 395` |
| C26 | Demo fixture: Platform = htui, agy (+`@platform`), Graphics = vulkan-tutorials (+`@graphics`); `AGY_FIX_1 origin VULKAN_FEAT_1` crosses workspaces; two person notes on htui `FEAT-1` | true | `fixtures.rs:709-785`, `:1333-1381` (`:1362`), `:1384-1405` |
| C27 | `upsert_workspace_project` / `remove_workspace_project` exist on `WriteStore` for the cases | true | `traits.rs:874`, `:881` |
| C28 | Last migration `0045`; no migration needed; `.sqlx` holds 610 entries | true | `find crates/htui-store/migrations`; `find crates/htui-store/.sqlx -name 'query-*.json' \| wc -l` = 610 |
| C29 | Sandbox `sqlx prepare` recipe | true | `docs/hr-sandbox.md:225-241` |
| C30 | Exact tools/list pins and two snapshots move when two always-advertised tools are appended | true | text search `tool_names().await` (18 hits) and `"box_profile",` (21); `host.rs:699-731`; `agent_worker.rs:10436`; `find crates/htui-mcp -name '*.snap'` (2 files) |
| C31 | htui-mcp integration tests are one `it` binary of nine modules; tests host `McpHost<Backend>` over `Backend::memory(MemStore::demo())` | true | `htui-mcp/tests/it/main.rs`; `htui-mcp/Cargo.toml` dev-dependencies comment |
| C32 | `Session` holds `scope`, `store`, `scrubber` for a call | true | `host.rs:89-116` |
| C33 | `model/mod.rs` re-exports `Scope` at `:255` (where `ReadReach` joins) | true | text search `pub use scope::` |
| C34 | T1 ∩ T2 ∩ T3 file sets are disjoint; T4 shares `host.rs`, five test files and `agent_worker.rs` with T2 | true | Files to Change table |
