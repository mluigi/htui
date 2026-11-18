# Plan: MOD-112 M2 — Document, requirement and transcript reads

**Source PRD**: `.claude/prds/mod-112-agent-context-over-mcp.prd.md`
**Selected Milestone**: 2 — Document, requirement and transcript reads
**Complexity**: Medium (no migration; no new SQL, so no `.sqlx` entry; four crates: htui-core, htui-store,
htui-mcp, htui)
**Status**: in-progress
**Run**: `/handoff-run MOD-112` in an hr sandbox (`hr/MOD-112`); CONFIRM waived by `/handoff-run`. Lane shape:
T1 (foundation: store forwards and the `reads` skeleton) first; T2, T3, T4 each need only T1 and own disjoint
files (side by side only in separate worktrees: all three rebuild `htui-core`, and one tree's broken file breaks
the others' checks); T5 needs T1-T4; T6 (docs) needs no code and can run at any point. On one tree:
T1 → T2 → T3 → T4 → T5, T6 anywhere. Verifier on T1 (foundation).

## Summary

M1 gave every session a read reach and two reads (`item_query`, `item_read`). M2 adds the rest of `R-MCP-2`'s read
family over the same reach and the same assembly crate: `document_read` (an item's or a project's document:
outline first, then a section by a stable id, byte-capped with a cursor), `requirement_query` and
`requirement_read` (the reach's requirements by text, state and project; one requirement with its parent,
refinements and every citation), and `transcript_read` (a scrubbed tail of a named step of the session's own item;
ANA-36 Q11). All four are pre-approved JSON-text tools whose answers pass M1's leaf-by-leaf scrub. The store gains
five forwarding `WorkerStore` reads and nothing else: no SQL, no migration.

## Decisions taken in this plan

- **D1 Four tools, appended (15 → 19).** `ALL` gains `document_read`, `requirement_query`, `requirement_read`,
  `transcript_read` after `item_read`, so no existing tool moves. The transcript tail is its **own tool**, not an
  `item_read` argument: it is offered only to a session with an item (D10), it pages backwards on its own cursor,
  and it keeps `item_read`'s answer and 48 KiB bound unchanged. Names follow ANA-36 §7.4 rule 14 (`noun_verb`).
  Advertised: the first three `|_, _| true` (a fresh chat has a project, so a reach); `transcript_read`
  `|scope, _| scope.item_id.is_some()`. None is in `ASKING_TOOLS` (`tools.rs:159`), so `pre_approve` allows all four
  under `ask` with no code change (ANA-36 §7.4 rule 11).
- **D2 Five forwarding `WorkerStore` reads; no new SQL.** In the "ReadStore reads" group (comment 18 → 23), each
  forwarding by path to the `ReadStore` method of the same name and signature (`traits.rs:279, :289, :315, :323,
  :406`):
  ```rust
  fn requirements(&self, project: ProjectId, filter: &RequirementFilter)
      -> impl Future<Output = Result<Vec<Requirement>>> + Send;
  fn requirement(&self, id: RequirementId) -> impl Future<Output = Result<Option<Requirement>>> + Send;
  fn requirement_coverage(&self, requirement: RequirementId)
      -> impl Future<Output = Result<Vec<CoverageRow>>> + Send;
  fn requirement_refinements(&self, id: RequirementId)
      -> impl Future<Output = Result<Vec<Requirement>>> + Send;
  fn owner_documents(&self, project: ProjectId) -> impl Future<Output = Result<Vec<OwnerDocument>>> + Send;
  ```
  Implementors are exactly `MemStore` (`store/worker.rs:950`), `PgStore` and `Writer` (`htui-store/src/worker.rs:124,
  :818`); each body is `ReadStore::<name>(self, ..).await` (E0034: traits by path, as `items` does). Byte-identical
  SQL, so **no `.sqlx` entry** (612 stays 612) and no prepare. `step_events`, `documents`, `document`, `runs`,
  `project` and `item_by_key` are on `WorkerStore` already. Not added: `item_requirements` and
  `requirement_revisions` (no M2 read uses them). One conformance case joins `WORKSPACE_READ_CASES` (6 → 7):
  `worker_requirement_and_owner_document_reads_answer_what_read_store_answers`.
- **D3 Layout: three submodules of `htui_core::reads`.** `reads/document.rs`, `reads/requirement.rs`,
  `reads/transcript.rs` (a self-named module with a directory, as `htui-orch/src/engine.rs` + `engine/`), declared
  `pub mod` in `reads.rs` by T1, so T2-T4 own disjoint files. A child module sees `reads.rs`'s private helpers
  (`cut`, `author`, `steps_of`, `unknown_cursor`, `resolve_key`) by `super::`. T1 adds one private helper,
  `fn offset_cursor(cursor: Option<&str>) -> Result<usize, ReadRefusal>` (`None` → 0, `q:<digits>` → the offset,
  else `unknown cursor`), and `item_query` calls it (behaviour unchanged, M1 tests pin it).
- **D4 `document_read` addressing: `owner`, `kind`, `version`, the shape `item_read` already prints.** Args
  (`deny_unknown_fields`): `owner?`, `kind?`, `version?` (≥ 1), `section?`, `cursor?`. `owner` omitted is the
  session's item (no item: `invalid arguments: name an owner`); a slug of the reach (`api`, `@shop`, exact match
  against `reach.projects`) names that project's **owner documents** (`owner_documents`, R-ENT-12, MOD-147 D2);
  anything else is an item key through M1's `resolve_key` (bare, `slug:KEY`, `@ws:KEY`). Neither: `out of scope:
  <owner> is not an item or project of this workspace` (missing and out of reach read alike, M1 D6). This is
  `document_links`' `owner` and `doc_kind`/`version` from `item_read` (`reads.rs` `DocumentLinkView`), so a link
  is followed by passing its fields back. `kind` omitted: `{"owner", "documents": [DocumentKindView..]}` (M1's
  per-kind view: kind, latest version, title, versions, author), the only listing of a project's owner documents an
  agent has. `version` omitted: the latest. Refusals: `invalid arguments: <owner> has no <kind> document; its kinds:
  a, b` (or `; it has none`), `invalid arguments: <owner>'s <kind> has versions 1 to <n>`. Item documents read
  `documents(item)` then `document(id)`; owner documents `owner_documents(project)` (bodies included). Author per
  M1 D8 (`produced_by_step_id` against the owner item's runs' steps; an owner document's is always `None`, so
  `{"by": "person"}`).
- **D5 The outline: ATX headings, stable slug ids, never line offsets** (ANA-36 §7.2, §7.4 rule 8). `pub fn
  outline(body: &str) -> Vec<Section>`, pure:
  - a heading is a line with at most 3 leading spaces, 1-6 `#`, then a space or the line end (the rule
    `crates/htui/src/ui/markdown.rs:300` `is_heading` uses), outside fenced code (a line opening with at most 3
    spaces then ```` ``` ```` or `~~~` toggles the fence until a line opening with the same character run);
    setext headings are not recognised. Title: the text after the `#` run, trimmed, a closing `#` run dropped.
  - `id`: the title lowercased, alphanumerics (`char::is_alphanumeric`), `-` and `_` kept, each whitespace run
    one `-`, everything else dropped, cut at 64 bytes on a char boundary, `section` when empty; a repeated id
    takes `-1`, `-2`, … in document order (GitHub's anchor rule, which agents know). Stable while the heading
    text is; independent of where it sits.
  - a section spans from its heading line to the next heading of the **same or a higher** level (so it holds its
    subsections), or the end; `bytes` is the span's length. Text before the first heading is the section `_top`
    (level 0, title the document's title) when not blank; a document with no heading is one `_top` section.
  - `Section { id: String, level: u8, title: String, start: usize, end: usize }`; the answer shows
    `{"id", "level", "title" (through `one_line_title`), "bytes"}`, at most `OUTLINE_MAX` = 150 entries, then
    `outline_truncated: true`.
- **D6 Document caps and cursor.** Without `section`: `{"owner", "kind", "version", "latest", "title", "author",
  "bytes", "outline", "outline_truncated"?, "body"?}`, where `body` is present only when the whole body is at most
  `DOCUMENT_INLINE_BYTES` = 8 KiB (one round trip for a short document). With `section`: `{"owner", "kind",
  "version", "section", "title", "text", "next_cursor"?}`, `text` at most `SECTION_PAGE_BYTES` = 16 KiB of the span,
  cut at the window's last `\n` when that lies past half the window, else on a char boundary (`cut`'s walk).
  `next_cursor` = `s:<version>:<offset>:<section id>` (offset from the section's start, so a cursor stays valid
  for its version whatever is written later): **the cursor pins the version**. With `cursor`, `section` and
  `version` come from it; passing either too is `invalid arguments: a cursor carries its section and version`; a
  cursor that does not parse, names a missing version or section, or an offset past the span or off a char
  boundary is `invalid arguments: unknown cursor`. An unknown `section` is `invalid arguments: <owner>'s <kind>
  v<n> has no section <id>`. Every answer stays under M1's `READ_BUDGET` (48 KiB), pinned by a test.
- **D7 Requirement keys.** A key is `R-<AREA>-<N>[.n…]` or `W-…` (`Requirement::key_is_valid`, `requirement.rs`);
  else `invalid arguments: <key> is not a requirement key`. `split_qualified` (`model/key.rs:13`): `slug:KEY` looks
  in that reach project (a slug outside the reach: `out of scope: <key> is not a requirement of this workspace`);
  a bare `R-` key looks in `reach.home`; a bare `W-` key looks in `home` when it is a scope row, else in every
  scope row of the reach (slug starting `@`, MOD-147's convention, `model/key.rs:1-3`): one match resolves, none
  is the out-of-scope refusal, two or more is `invalid arguments: <key> is in several workspaces; name it as
  @a:<key> or @b:<key>`. Lookup is `requirements(project, &RequirementFilter { text: Some(key), ..default })`
  then an exact `key ==` match (the text filter is a literal substring, so it narrows, never misses). Answers
  print keys with `reach.canonical_key` (bare in `home`, else `slug:KEY`, so `@platform:W-ORCH-1`).
- **D8 `requirement_query`: the shipped requirement filter, over the reach.** Args: `text?` (trimmed; blank →
  `invalid arguments: text is empty`), `states?` (`active`, `withdrawn`; both when omitted), `project?` (a reach
  slug, else `out of scope: project <slug> is not in this workspace`), `limit?` (1-50, default 20), `cursor?`
  (`q:<offset>`, D3's helper). One `requirements(project, filter)` per reach project in reach order, each in the
  store's list order (`Requirement::list_cmp`), concatenated; paged by count. `text` is `RequirementFilter.text`
  as shipped: a literal, case-insensitive substring of the **key or body** (`requirement.rs:415-426`,
  `pg/read.rs:1093` `position(lower(..))`); a requirement has no title, so this is `R-MCP-2`'s "keys, titles and
  bodies" for requirements and needs no new read. Rationale is not searched (no new SQL; the body states the
  requirement). Withdrawn requirements are listed and marked by `state`. Row: `{"key", "project", "state",
  "priority", "summary"}`, `summary` the body through `one_line_title`. Answer `{"requirements", "total",
  "next_cursor"?}`.
- **D9 `requirement_read`: the text, the tree and every citation.** Args `key` (required). Answer: `{"key",
  "project", "state", "priority", "version", "body", "body_truncated"?, "rationale", "rationale_truncated"?,
  "refines"?, "refinements", "citations", "citations_total"}`. `body` and `rationale` cut at
  `REQUIREMENT_TEXT_BYTES` = 8 KiB. `refines`: the parent (`requirement(refines_id)`) as `{"key", "state"}`.
  `refinements`: `requirement_refinements(id)` (any project; nested children and cross-owner splits), at most
  `REFINEMENTS_MAX` = 50, each `{"key", "state", "summary"}`. A parent or refinement outside the reach shows only
  `{"key": "<slug>:<KEY>", "state"}` (its slug from `WorkerStore::project`), never its text. `citations`:
  `requirement_coverage(id)` in its store order (live citations of **every kind the store holds**), at most
  `CITATIONS_MAX` = 80, each `{"kind", "key", "title", "state", "resolution"?, "stamped_version", "suspect"}` for
  a citing item in reach, `{"kind", "stub", "stamped_version", "suspect"}` with M1's `stub_line` for one outside.
  **Five kinds**: `R-ENT-15` names `verifies` as the fifth, but the store has four (`CitationKind`,
  `requirement.rs:36-46`; migration `0006_requirements.sql:118` CHECK) — `verifies` is MOD-114 part (2). The read
  serialises `kind` through serde and **matches no `CitationKind` exhaustively**, so `verifies` appears with no
  change here when MOD-114 adds it. No coverage state (`requirement_coverage_state` is bound to `ReadStore`,
  `traits.rs:4799`; the citations carry what it derives from) and no revision history. Requirement text is
  person-written by rule (`R-ENT-14`), so it carries no author marker.
- **D10 `transcript_read`: a named step of the session's own item.** Args `step` (required: a step id, which
  `item_read`'s run listing now prints as each step's `id`, T1) and `cursor?`. The step must be one of
  `runs(scope.item_id)`'s steps; a step of any other item, or none, is `out of scope: step <id> is not a step of
  this item` (ANA-36 Q11, `R-PRM-1`: other items' transcripts only as M4's search snippets); an id that does not
  parse is `invalid arguments: step is not a step id`. **Kinds**: exactly ANA-37's indexed four, `prompt`,
  `follow_up`, `assistant_text`, `plan`; never `thought`, tool calls, tool results, edit proposals, permissions,
  usage, errors (the bulky and secret-prone part, and what search will index in M3, so the tail and search agree).
  Two shared helpers in `model/event.rs`, which M3's indexer reuses: `EventKind::is_transcript(self) -> bool` (an
  exhaustive `match`, so a new kind is decided deliberately) and `SessionEvent::transcript_text(&self) ->
  Option<String>` (`payload.text` for the three text kinds, ANA-9 §4.3; a plan's `entries` as one
  `[<status>] <content>` line each; `None` for every other kind or a payload missing them). Events come from
  `step_events(step)` (`None` = no events = an empty tail), filtered in Rust. **Tail and cursor**: newest last;
  walking back from the end (or from before the cursor's `seq`), a page takes events until it holds
  `TRANSCRIPT_EVENTS_PAGE` = 20 or the next would pass `TRANSCRIPT_PAGE_BYTES` = 24 KiB (the first always fits:
  each event's text is cut at `TRANSCRIPT_EVENT_BYTES` = 8 KiB, `truncated: true`); the page is returned in `seq`
  order; `next_cursor` = `before:<lowest seq returned>` when older transcript events remain. Answer: `{"step",
  "phase", "attempt", "fanout", "status", "agent"?, "events": [{"seq", "turn", "kind", "role", "text",
  "truncated"?}], "next_cursor"?}`; `role` (`htui`, `user`, `agent`) marks each event's author (`R-ID-6`). Events
  were scrubbed at capture; the answer is scrubbed again (D11). A fresh chat (no item) is not offered the tool.
- **D11 Shared tool plumbing, unchanged from M1.** Each tool resolves `read_reach` per call, maps `ReadRefusal`
  through `read_refusal` and returns through `scrubbed_read` (M1 D10, D12; `tools/mod.rs`). Results stay JSON
  text with string refusals (`structuredContent` is MOD-151's). The four `dispatch` arms are boxed
  (`Box::pin(..).await`, ANA-36 rule 15). Writes, the engine, `Backend` and offline behave as M1 D13-D14.
- **Requirements.** `R-MCP-1` (reads of documents and requirements across the workspace; transcripts of the same
  item only), `R-MCP-2` (read tools for documents and requirements with a text filter that needs no Qdrant),
  `R-ENT-12` (item and owner documents), `R-ENT-15` (citation kinds, D9), `R-PRM-1` (no other item's transcript),
  `R-ID-6` (authors, roles), `R-ID-7`/`R-SEC-3` (scrubbed), `R-NF-2` (no Qdrant).

## Shared decisions (prepend to every brief)

> MOD-112 M2. Builds on M1 (committed `2a085fdd..5161231a`): `ReadReach`, `WorkerStore::{read_reach, items,
> item_text_matches}`, `htui_core::reads` (`resolve_key`, `cut`, `author`, `steps_of`, `scrub_read`,
> `ReadRefusal`, `READ_BUDGET` 48 KiB), `render::stub_line`, `tools::{read_refusal, scrubbed_read}`. New
> `WorkerStore` forwards (MemStore, PgStore, Writer; by path to `ReadStore`): `requirements`, `requirement`,
> `requirement_coverage`, `requirement_refinements`, `owner_documents`. No migration, no new SQL, no `.sqlx` entry;
> `WORKSPACE_READ_CASES` 6 → 7, `CASES` 395 unchanged. New submodules `htui_core::reads::{document, requirement,
> transcript}`; `item_read`'s steps gain `id`. Tools appended to `ALL` (15 → 19): `document_read`,
> `requirement_query`, `requirement_read` (offered always), `transcript_read` (offered with an item); all
> pre-approved. `document_read`: `owner` (item key, or reach slug for owner documents; default the session's item),
> `kind` (omitted: list kinds), `version` (default latest), outline of ATX headings with slug ids, `section` page
> 16 KiB, cursor `s:<version>:<offset>:<id>` pins the version, whole body inline at ≤ 8 KiB. Requirements: bare
> `R-` key in home, bare `W-` in the reach's scope rows (ambiguous → refused), `slug:KEY`; text filter = key or
> body (the shipped `RequirementFilter.text`); withdrawn listed and marked; citations of every stored kind (four
> today; `verifies` is MOD-114's; never match `CitationKind` exhaustively). `transcript_read`: a step id of the
> session's item's runs; kinds prompt, follow_up, assistant_text, plan only; newest last, 20 events / 24 KiB a
> page, 8 KiB an event, cursor `before:<seq>`. Refusal prefixes `out of scope:`, `invalid arguments:`,
> `refused:`, `store unavailable:`. Every answer scrubbed leaf by leaf and under 48 KiB.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Forwarding `WorkerStore` read | `htui-store/src/worker.rs:125-127` (`items`), `htui-core/src/store/worker.rs:950-1020`, trait group `store/worker.rs:170-232` | doc `/// [`ReadStore::x`].`, body `ReadStore::x(self, ..).await` by path |
| Conformance case on the narrow list | `conformance.rs:4709-4797` (`WORKSPACE_READ_CASES`, boxed runner), `worker_items_answers_what_read_store_items_answers` | case generic over `WriteStore + WorkerStore`, `ReadStore::x(store, ..)` vs `WorkerStore::x(store, ..)` |
| Read assembly | `htui-core/src/reads.rs` (`item_query` 389-466, `item_read` 468-519, views 72-339) | `pub async fn x<S: WorkerStore>(store, reach, ..) -> Result<View, ReadRefusal>`, `#[derive(Debug, Clone, PartialEq, Serialize)]` views, `skip_serializing_if` |
| Read tests | `reads.rs` `#[cfg(all(test, feature = "test-support"))] mod tests` (from `:824`) | over `MemStore::demo()`, reach from `WorkerStore::read_reach` |
| Tool file | `htui-mcp/src/tools/item_query.rs`, `item_read.rs` | `DEF: ToolDef`, `deny_unknown_fields` args with schemars `description` attributes (plain comments, no docs), `read_reach` → `reads::x` → `read_refusal` → `scrubbed_read` |
| Tool tests | `htui-mcp/tests/it/tools_read.rs` (`step_scope`, `platform_step`, `fresh_chat_scope`, `leased_step`, `ok`, `refused`, `call`) | `McpHost::new(Backend::memory(MemStore::demo()))` |
| Event text | `prompt/render.rs:1133-1234` `StepSummary::from_events` | `payload.get("text").and_then(Value::as_str)`; enumerated kinds, no `_ =>` |

## Files to Change

| Task | Files (owned) |
|---|---|
| T1 | `crates/htui-core/src/store/worker.rs`, `crates/htui-core/src/store/conformance.rs`, `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/src/worker.rs`, `crates/htui-store/tests/it/pg_conformance.rs`, `crates/htui-core/src/reads.rs`, `crates/htui-core/src/reads/document.rs` (new, module doc only), `crates/htui-core/src/reads/requirement.rs` (new, module doc only), `crates/htui-core/src/reads/transcript.rs` (new, module doc only) |
| T2 | `crates/htui-core/src/reads/document.rs` |
| T3 | `crates/htui-core/src/reads/requirement.rs` |
| T4 | `crates/htui-core/src/reads/transcript.rs`, `crates/htui-core/src/model/event.rs` |
| T5 | `crates/htui-mcp/src/tools/{document_read,requirement_query,requirement_read,transcript_read}.rs` (new), `crates/htui-mcp/src/tools/mod.rs`, `crates/htui-mcp/src/host.rs`, `crates/htui-mcp/src/tools/snapshots/htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap`, `crates/htui-mcp/tests/it/{tools_read,tools_command,tools_permission,tools_search}.rs`, `crates/htui-mcp/tests/it/snapshots/it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`, `crates/htui/src/agent_worker.rs` |
| T6 | `docs/htui-mcp.md` |

T2, T3, T4, T6 are pairwise disjoint and disjoint from T5. T1 creates the three files T2-T4 then own (T1 → T2/T3/T4
by file, not by overlap). T5 calls T2-T4's functions. Foundation: **T1**. Independent: **T6**.

## Tasks

### T1: Store forwards, the conformance case, and the `reads` skeleton (foundation; tests first)

- **Depends on**: nothing.
- **Action**: D2, D3.
  - `WorkerStore` (`htui-core/src/store/worker.rs`, group `// -- 18 ReadStore reads` at `:170`): add the five
    D2 methods after `links` with `/// [`ReadStore::x`] (MOD-112 M2 D2): <who reads it>.` docs; count comment
    → 23. Forward in `impl WorkerStore for MemStore` (`:950`), `PgStore` (`htui-store/src/worker.rs:124`) and
    `Writer` (`:818`) as `ReadStore::x(self, ..).await` (imports: `Requirement`, `RequirementFilter`,
    `RequirementId`, `CoverageRow`, `OwnerDocument`; never import the traits, E0034 note at the file head).
  - `reads.rs`: `pub mod document; pub mod requirement; pub mod transcript;` after the imports, each new file
    holding only a `//!` doc (`MOD-112 M2: <tool>'s assembly; filled by T2/T3/T4`), which compiles warning-free.
    Extract `fn offset_cursor(cursor: Option<&str>) -> Result<usize, ReadRefusal>` from `item_query` (`:405-413`)
    and call it there. `StepView` gains `pub id: StepId` as its **first** field (doc: "`run_step.id`: what
    `transcript_read` names a step by (MOD-112 M2 D10)"), set in `runs_page` (`:648`) from `step.id`; it is the
    only construction site (text search `StepView {`: the struct and `runs_page`).
- **Tests first**:
  - conformance: `worker_requirement_and_owner_document_reads_answer_what_read_store_answers` appended to
    `WORKSPACE_READ_CASES` and to `run_workspace_read_case_inline`'s match (boxed arm). Over the demo: for
    `PROJECT_HTUI` `WorkerStore::requirements` equals `ReadStore::requirements` with the default filter (3 rows:
    `R-ENT-1`, `R-ENT-2`, `R-STO-1`) and with `text: Some("postgres")` (`R-STO-1` only); `requirement(REQ_ENT_1)`
    equal; `requirement_coverage(REQ_ENT_1)` equal and its kinds `[addresses, amends]`;
    `requirement_refinements(REQ_ENT_1)` equal (empty); `write_owner_document` a `goals` document to
    `PROJECT_SCOPE_PLATFORM`, then `owner_documents(PROJECT_SCOPE_PLATFORM)` equal on both paths, one row.
  - pins 6 → 7 with message "MOD-112 M1-M2's seven workspace-read cases": `mem_store.rs:57-62`,
    `pg_conformance.rs:314-318`. `case_names_are_unique` and `run_workspace_read_case_accepts_every_name` iterate
    the list and need no edit.
  - `reads::tests`: `item_read_names_each_step_by_id` (htui `FEAT-1` whole read: a step whose `phase` is `plan`
    has `id == ids::STEP_PLAN` in the serialised JSON); M1's `item_query` tests stay green unchanged (the
    cursor refactor).
- **Pins**: `CASES` 395 and every other list unchanged; `.sqlx` 612 unchanged.
- **Validate**: `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  `cargo nextest run -p htui-core --all-features --lib -E 'test(/conformance::tests::/) | test(/^reads::/)'`;
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::pg_store_workspace_read_conformance/)'`
  (test DSN per `docs/hr-sandbox.md`; a skip line means it did not run); `cargo nextest run -p htui-mcp
  --all-features -E 'binary(it) and test(/^tools_read::/)'`; `cargo clippy -p htui-core -p htui-store
  --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-core -p htui-store -- -D warnings`;
  `cargo fmt -p htui-core -p htui-store --check`; `bash scripts/gate.sh --only doc`.

### T2: `reads::document`, the outline and the section pages (tests first)

- **Depends on**: T1 (`owner_documents` on `WorkerStore`; the file).
- **Action**: D4, D5, D6, in `reads/document.rs` (module doc: MOD-112 M2 D4-D6, ANA-36 §7.2). All `pub`:
  ```rust
  pub const DOCUMENT_INLINE_BYTES: usize = 8 * 1024;
  pub const SECTION_PAGE_BYTES: usize = 16 * 1024;
  pub const OUTLINE_MAX: usize = 150;
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct Section { pub id: String, pub level: u8, pub title: String, pub start: usize, pub end: usize }
  pub fn outline(body: &str) -> Vec<Section>;            // D5; `_top` titled by the caller's title arg below
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct DocumentQuery { pub owner: Option<String>, pub kind: Option<String>, pub version: Option<i32>,
                             pub section: Option<String>, pub cursor: Option<String> }
  #[derive(Debug, Clone, PartialEq, Serialize)] #[serde(untagged)]
  pub enum DocumentRead { Kinds(DocumentKinds), Outline(DocumentOutline), Page(SectionPage) }
  pub async fn document_read<S: WorkerStore>(store: &S, reach: &ReadReach, session_item: Option<ItemId>,
      query: &DocumentQuery) -> Result<DocumentRead, ReadRefusal>;
  ```
  (`outline` may take `(body, title)` so `_top` carries the document title; field names and order exactly D4/D6;
  `Option` fields `skip_serializing_if`; `Debug` on every pub type, `missing_debug_implementations` warns.)
  The owner resolves per D4 (slug first, then `super::resolve_key`, mapping its `OutOfScope` to D4's owner
  text). The item's kinds view reuses `super::DocumentKindView` and `super::author`/`super::steps_of` (item
  documents: `documents(item)`, authors over `runs(item)`); owner documents group `owner_documents(project)` by
  kind themselves (`DocumentHead` needs an `item_id`). Byte cuts walk back with `is_char_boundary`
  (`super::cut`'s walk). Read nothing but `documents`, `document`, `runs`, `owner_documents`.
- **Tests first** (`reads::document::tests`, `test-support`; reach from `read_reach(PROJECT_HTUI,
  Some(WORKSPACE_PLATFORM))`):
  - `outline_finds_atx_headings_outside_fences` (`#`, `##`, `   ###`, `####### seven` not one, `#nospace` not one,
    a `# heading` inside ```` ``` ```` and inside `~~~` not one, closing `##` dropped, setext not one);
  - `outline_ids_are_slugs_and_repeats_are_numbered` (`## Tasks & Risks` → `tasks-risks`, a second `## Tasks &
    Risks` → `tasks-risks-1`, non-ASCII kept, `## !!!` → `section`, a 100-byte title cut at 64 bytes);
  - `a_section_spans_its_subsections_and_top_holds_the_preamble` (spans by level; `_top` only when not blank; a
    body with no heading is one `_top` of its length);
  - `document_read_lists_kinds_without_a_kind` (`FEAT-1` → `plan` (2 versions, agent author with phase
    `plan`) and `prd` (person)); `…_reads_the_latest_outline_and_inlines_a_short_body` (`FEAT-1` `plan` →
    version 2, `latest` 2, `body` present); `…_reads_a_named_version`; `…_of_the_session_item_by_default` and
    `…_refuses_no_owner_without_an_item`;
  - `document_read_reads_owner_documents_by_slug` (write a `goals` document to `@platform` and to
    `PROJECT_AGY` (`agy`); both read; `vulkan-tutorials` and an unknown slug answer D4's out-of-scope text alike);
  - `document_read_pages_a_long_section_by_cursor_pinned_to_its_version` (a 40 KiB section of 100-byte lines
    written as an item document: pages ≤ 16 KiB ending on `\n`, the pages concatenate to the span, the last has no
    `next_cursor`; write version 2 between pages: the cursor still reads version 1);
  - `document_read_refuses_bad_kinds_versions_sections_and_cursors` (each D4/D6 text; a cursor with `section`
    also given; a cursor offset off a char boundary);
  - `document_read_answers_stay_within_the_read_budget` (a body of 400 headings of 120 bytes: outline cut at 150,
    `outline_truncated`, serialised ≤ `READ_BUDGET`; a section page ≤ `READ_BUDGET`).
- **Validate**: `cargo nextest run -p htui-core --all-features --lib -E 'test(/^reads::document::/)'`;
  `cargo clippy -p htui-core --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-core -- -D
  warnings`; `cargo fmt -p htui-core --check`; `bash scripts/gate.sh --only doc`.

### T3: `reads::requirement`, the query and the read (tests first)

- **Depends on**: T1 (the four requirement forwards; `offset_cursor`; the file).
- **Action**: D7, D8, D9, in `reads/requirement.rs`. All `pub`:
  ```rust
  pub const REQUIREMENT_TEXT_BYTES: usize = 8 * 1024;
  pub const REFINEMENTS_MAX: usize = 50;
  pub const CITATIONS_MAX: usize = 80;
  pub async fn resolve_requirement<S: WorkerStore>(store: &S, reach: &ReadReach, key: &str)
      -> Result<Requirement, ReadRefusal>;                       // D7
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RequirementQuery { pub text: Option<String>, pub states: Option<Vec<RequirementState>>,
                                pub project: Option<String>, pub limit: u8, pub cursor: Option<String> }
  pub async fn requirement_query<S: WorkerStore>(store: &S, reach: &ReadReach, query: &RequirementQuery)
      -> Result<RequirementPage, ReadRefusal>;                   // D8
  pub async fn requirement_read<S: WorkerStore>(store: &S, reach: &ReadReach, key: &str)
      -> Result<RequirementView, ReadRefusal>;                   // D9
  ```
  Views per D8/D9 field order (`RequirementPage { requirements, total, next_cursor }`, `RequirementRow`,
  `RequirementView`, `RequirementRef { key, state }`, `RefinementView`, `CitationView` untagged `InReach`/`Stub`
  like M1's `LinkView`). Limit bounds reuse `super::ITEM_QUERY_LIMIT_DEFAULT`/`_MAX`. `kind` fields are
  `CitationKind` serialised by serde; **no exhaustive `match` on `CitationKind`** (MOD-114 adds `verifies`).
  A citing item out of reach: slug from `WorkerStore::project(row.item.project_id)`, stub `stub_line("<slug>:<key>",
  &row.item.title, row.item.state())`.
- **Tests first** (`reads::requirement::tests`; demo: htui `R-ENT-1` v2 cited `addresses` by `ANA-1` at v1
  (suspect) and `amends` by `ANA-2`; `R-STO-1` `addresses` by `FEAT-1` and `FIX-1`; `R-ENT-2` `reserves` by
  `FEAT-2` tombstoned, `fixtures.rs:2150-2330`). Helper: `create_requirement_area` `ORCH` in
  `PROJECT_SCOPE_PLATFORM` and mint `W-ORCH-1`; mint in htui an `R-ENT-3` refining it (`refines_id`).
  - `resolve_requirement_reads_bare_qualified_and_workspace_keys` (`R-ENT-1`; `htui:R-ENT-1` from an agy reach;
    bare `W-ORCH-1` and `@platform:W-ORCH-1`); `…_refuses_bad_shapes_missing_and_out_of_reach_keys_alike`
    (`r-ent-1`, `R-ENT-9`, `vulkan-tutorials:R-ENT-1`);
    `…_refuses_an_ambiguous_bare_workspace_key` (also mint `W-ORCH-1` in `@graphics`; `upsert_workspace_project`
    puts htui in Graphics; reach `(htui, None)`: refused naming `@graphics:W-ORCH-1` and `@platform:W-ORCH-1`;
    `@graphics:W-ORCH-1` resolves);
  - `requirement_query_lists_the_reach_in_list_order_and_pages` (limit 2 → `q:2`); `…_filters_key_and_body_text`
    (`postgres` → `R-STO-1`; `ent-2` → `R-ENT-2`; a rationale-only word finds nothing);
    `…_lists_withdrawn_marked_and_filters_by_state` (`withdraw_requirement(REQ_ENT_2, 1, HTUI_FEAT_3, USER,
    None)`: listed with `state: "withdrawn"`; `states: [active]` drops it); `…_narrows_to_a_project_slug`;
    `…_refuses_blank_text_bad_limit_and_a_foreign_cursor`;
  - `requirement_read_returns_every_stored_citation_kind` (after the withdraw above and `cite(FEAT-3, REQ_STO_1,
    Reserves, None)`: across `R-ENT-1`, `R-STO-1`, `R-ENT-2` the kinds `addresses`, `amends`, `reserves`,
    `withdraws` each appear; `ANA-1`'s is `suspect: true`, `stamped_version: 1`; the tombstoned `FEAT-2`
    `reserves` does not);
  - `requirement_read_shows_the_tree_and_hides_out_of_reach_text` (from htui with `Some(PLATFORM)`: `W-ORCH-1`
    lists refinement `R-ENT-3` with its summary, and `R-ENT-3`'s `refines` is `@platform:W-ORCH-1`; after
    `cite(VULKAN_FEAT_1, REQ_STO_1, Addresses, None)`, `R-STO-1`'s vulkan citation is a `stub` equal to
    `stub_line("vulkan-tutorials:FEAT-1", <title>, <state>)` with no `key` or `title` field);
  - `requirement_read_caps_text_and_citations_within_the_read_budget` (20 KiB body and rationale, 120 citing
    items: cut flags, 80 citations, `citations_total` 120, serialised ≤ `READ_BUDGET`).
- **Validate**: `cargo nextest run -p htui-core --all-features --lib -E 'test(/^reads::requirement::/)'`;
  `cargo clippy -p htui-core --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-core -- -D
  warnings`; `cargo fmt -p htui-core --check`; `bash scripts/gate.sh --only doc`.

### T4: `reads::transcript` and the shared event text (tests first)

- **Depends on**: T1 (`StepView.id`; the file).
- **Action**: D10. `model/event.rs`: `impl EventKind { pub const fn is_transcript(self) -> bool }` (exhaustive
  match, no `_`) and `impl SessionEvent { pub fn transcript_text(&self) -> Option<String> }` (docs cite MOD-112
  M2 D10 and ANA-37 §7.2; "M3's indexer reads the same"). `reads/transcript.rs`, all `pub`:
  ```rust
  pub const TRANSCRIPT_EVENTS_PAGE: usize = 20;
  pub const TRANSCRIPT_PAGE_BYTES: usize = 24 * 1024;
  pub const TRANSCRIPT_EVENT_BYTES: usize = 8 * 1024;
  pub async fn transcript_read<S: WorkerStore>(store: &S, item: ItemId, step: &str, cursor: Option<&str>)
      -> Result<TranscriptPage, ReadRefusal>;
  #[derive(Debug, Clone, PartialEq, Serialize)]
  pub struct TranscriptPage { step: StepId, phase: String, attempt: i32, fanout: i32, status: StepStatus,
      agent: Option<String>, events: Vec<TranscriptEvent>, next_cursor: Option<String> }
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
  pub struct TranscriptEvent { seq: i32, turn: i32, kind: EventKind, role: EventRole, text: String,
      truncated: bool /* skip when false */ }
  ```
  (all fields `pub`.) Takes the session's **item**, not a reach: the step must be in `runs(item)`'s steps
  (`super::steps_of`), which also supplies phase, attempt, fanout, status and agent. Cursor `before:<digits>`;
  anything else `invalid arguments: unknown cursor`. Reads only `runs` and `step_events`.
- **Tests first**: `model::event::tests` (new module if none): `is_transcript_is_the_four_indexed_kinds` (every
  `EventKind::ALL` member or an explicit list: exactly prompt, follow_up, assistant_text, plan);
  `transcript_text_reads_text_and_renders_plan_entries` (the fixture's plan → `[completed] Split the crates\n…`;
  a `tool_result` → `None`; an `assistant_text` without `text` → `None`). `reads::transcript::tests`:
  - `the_tail_of_a_step_of_the_item_holds_only_the_transcript_kinds` (item `HTUI_FEAT_1`, step `STEP_PLAN`:
    seqs `[0, 1, 5]`, kinds prompt, assistant_text, plan; roles `htui`, `agent`, `agent`; `phase` `plan`; no
    `next_cursor`);
  - `a_step_of_another_item_or_none_is_out_of_scope` (`STEP_PLAN` read for `HTUI_FIX_1`; a random `StepId`; both
    the same D10 text; `"nope"` → `invalid arguments: step is not a step id`);
  - `the_tail_pages_backwards_by_cursor` (a leased step of `FEAT-1`, as `tools_read.rs::leased_step` builds one
    (`create_run`, `claim_run`, `create_step`), `RecorderStore::append_events` with its `StepFence::Lease(owner)`:
    45 `assistant_text` and 45 `tool_result` interleaved: pages of 20, 20, 5 transcript events, each in `seq`
    order, newest page first, cursors `before:<n>`; a foreign cursor → `unknown cursor`);
  - `a_long_event_is_cut_and_a_page_stays_within_the_read_budget` (20 KiB events: each cut to 8 KiB with
    `truncated`, three per page by bytes, serialised ≤ `READ_BUDGET`); a step with no events → empty `events`.
- **Validate**: `cargo nextest run -p htui-core --all-features --lib -E 'test(/^reads::transcript::/) |
  test(/^model::event::/)'`; `cargo clippy -p htui-core --all-features --all-targets -- -D warnings`;
  `cargo clippy -p htui-core -- -D warnings`; `cargo fmt -p htui-core --check`; `bash scripts/gate.sh --only doc`.

### T5: The four tools, the table and the pins (tests first)

- **Depends on**: T2, T3, T4.
- **Action**: D1, D11. Four files mirroring `item_query.rs`/`item_read.rs` (module doc citing MOD-112 M2 and its
  decisions; args `#[serde(deny_unknown_fields)]`, plain `//` comments, schemars `description` attributes, no
  doc comments on fields): `document_read.rs` (args D4; `version` `range(min = 1)`; calls
  `reads::document::document_read(store, &reach, scope.item_id, &query)`), `requirement_query.rs` (args D8; a
  `states` schema with the `RequirementState` names, as `item_query.rs` `statuses_schema`; limit `u64` →
  `u8::try_from(..).unwrap_or(0)`), `requirement_read.rs` (`key` required), `transcript_read.rs` (`step`
  required, `cursor`; `scope.item_id` is `Some` whenever it is advertised, and `None` answers `invalid
  arguments: this session has no item` defensively; no reach read). Descriptions, one sentence each:
  - `document_read`: "Reads a document of this session's workspace (an item's, or a project's own by its slug):
    without `section` its outline of headings, then one section by id, paged with `cursor`."
  - `requirement_query`: "Lists requirements of this session's workspace by state, project or literal text in a
    key or body; works without knowledge search."
  - `requirement_read`: "Reads one requirement by key: its text, parent and refinements, and every item citing
    it with the citation's kind."
  - `transcript_read`: "Reads the newest prompt, follow-up, reply and plan events of one step of this session's
    item (a step `id` from `item_read`), older ones with `cursor`."
  `mod.rs`: four `mod` lines; `ALL: [&ToolDef; 19]` appended in D1 order; four boxed `dispatch` arms; module doc
  "nineteen tools … MOD-112 M2 appends `document_read`, `requirement_query`, `requirement_read` and
  `transcript_read`"; `the_table_is_the_pinned_order` gains the four.
- **Tests first** (append to `tests/it/tools_read.rs`, reusing its helpers; module doc gains M2):
  - `document_read_follows_a_document_link_and_pages_a_section` (`platform_step`: `document_read {}` lists
    `FEAT-1`'s kinds; `{"kind": "plan"}` → outline, `version` 2; a written 40 KiB section read to its end by
    cursor; an owner `goals` document of `@platform` by `{"owner": "@platform", "kind": "goals"}`);
  - `document_reads_stay_in_the_workspace` (`vulkan-tutorials:FEAT-1` and owner `vulkan-tutorials` answer D4's
    out-of-scope text; a fresh chat's `document_read {}` → `invalid arguments: name an owner`);
  - `requirements_read_across_the_workspace_with_every_citation_kind` (mint `W-ORCH-1` in `@platform`; from an
    agy session with `Some(PLATFORM)`: `requirement_query {"text": "postgres"}` finds `htui:R-STO-1`;
    `requirement_read {"key": "W-ORCH-1"}` answers; `requirement_read {"key": "R-ENT-1"}` from htui carries
    `addresses` (suspect) and `amends`);
  - `requirement_text_filter_works_without_a_concept_index` (host with no search handle);
  - `a_transcript_tail_is_offered_only_with_an_item_and_only_for_its_steps` (`platform_step` on `FEAT-1` reads
    `STEP_PLAN`'s three events; a `FIX-1` step scope is refused with D10's text; a fresh chat's `tools/list`
    lacks `transcript_read` and a call is `unknown tool: transcript_read`);
  - `a_credential_in_a_document_section_is_withheld_not_refused` (an item document written through the store
    with an `sk-ant-api03-…` line: the section `text` is the withheld marker);
  - `the_m2_reads_refuse_bad_arguments` (`run_id` → `unknown field`; `version: 0`; blank requirement text; bad
    transcript cursor);
  - rewrite M1's `the_reads_are_listed_everywhere_and_pre_approved` (`:620-648`): a fresh chat's names end with
    `item_query, item_read, document_read, requirement_query, requirement_read`, a step's with those and
    `transcript_read`; every listed read pre-approved (`allow_once`).
  **Pins that move** (item-less scopes gain three names, scopes with an item four): `host.rs`
  `the_lease_names_the_advertised_tools` (`:705` acp, item-less, +3; `:731` cli with `HTUI_FEAT_1`, +4) and
  `an_unadvertised_tool_is_refused_by_the_host_with_minus_32602` (`:1005`, +3); `tools_command.rs:864` and
  `:875-885` (item-less scope `:47`, +3 each); `tools_permission.rs:114-118` (scope has an item, `:42`: the last
  7 names, message "last in table order but the reads (MOD-112 D1/D11)"); `tools_search.rs:546` (fresh chat,
  +3); `agent_worker.rs` `a_fresh_chat_sees_box_profile_only` (`:10441-10449`, +3),
  `a_chat_pre_approves_the_htui_tools_it_is_offered` (fresh `:10627-10634`, +3 `mcp__htui__` names; attached
  promoted chat `:10645-10656`, +4) and its doc comments; any other exact list the crate run finds moves the
  same way. Snapshots: `htui_mcp__tools__box_profile__tests__tools_list_per_scope_shape.snap` and
  `it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap` (`cargo insta review`; the
  diff is the new entries only: three for item-less scopes, four with an item).
- **Validate**: `cargo nextest run -p htui-mcp --all-features`; `cargo nextest run -p htui --all-features --lib
  -E 'test(/^agent_worker::/)'`; `cargo insta test -p htui-mcp --all-features --check`; `cargo clippy -p htui-mcp
  -p htui --all-features --all-targets -- -D warnings`; `cargo clippy -p htui-mcp -p htui -- -D warnings`;
  `cargo fmt -p htui-mcp -p htui --check`; `bash scripts/gate.sh --only doc`.

### T6: `docs/htui-mcp.md` for the M2 reads (independent)

- **Depends on**: nothing (written from D1-D11; T5's descriptions are the one-sentence texts above).
- **Action**: the tools table (`:76-91`) gains four rows (args and answer shape per D4/D6, D8, D9, D10); the
  sentence at `:157-158` names all six reads; "Which session gets which tools" (`:160-188`): row
  "`document_read`, `requirement_query`, `requirement_read` | always", row "`transcript_read` | the session has an
  item", the fresh-chat line gains the three, the promoted-chat line `transcript_read`; the scrub bullet
  (`:221-224`) names every read tool; "Reads across the workspace" (`:242-282`): `item_read`'s steps carry `id`,
  the closing bullet says "the reads" (six), and three new bullets or a subsection each: **Documents** (owner
  forms, kinds listing, latest by default, outline of headings with slug ids and how ids repeat, `_top`, sections
  hold their subsections, 8 KiB inline, 16 KiB pages, the cursor pins its version, refusals), **Requirements**
  (key forms incl. bare `W-` and the ambiguity refusal, text over key and body without Qdrant, withdrawn listed
  and marked, citations of every kind the store holds with stamp and `suspect`, out-of-reach ends as qualified
  key or stub, caps), **Step transcripts** (own item's steps only, the four kinds and why, `role` as author,
  newest last, 20 events / 24 KiB, 8 KiB an event, `before:` cursor; other items' transcripts never).
- **Validate**: `git diff --check docs/htui-mcp.md`; every in-page anchor it adds resolves to a heading (check by
  reading); wording matches D4-D10 (one review pass against the shared decisions).

## Validation

```bash
# main thread, once after the lane (sandbox)
bash scripts/gate.sh
```

Bookkeeping after the lane (not a task): `HANDOFF.md` conformance pin line gains `WORKSPACE_READ_CASES` 7 (M1's
6 if M1's bookkeeping has not landed); the MOD-112 entry notes M2 landed; the PRD's M2 row `complete` and its open
question "byte caps and cursor shape for `document_read` and the transcript tail" ticked (settled here, D6, D10);
decision record per `workflow-docs.md` when the item closes.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| A long implement step's `step_events` reads every row (tool results included) to return 20 | Medium | One indexed query per call, filtered in Rust; M3's `(run_step_id, seq)` read can replace it if MOD-162 measures it slow |
| Slug ids shift when a heading's text is edited | Medium | A new version is a new document; a cursor pins its version (D6); the outline is re-read first |
| Agents expect line ranges | Low | ANA-36 §7.2 rules them out; the outline gives sizes so a section is chosen by id |
| A bare `W-` key is ambiguous in a chat spanning two workspaces | Low | Refused naming each qualified form (D7) |
| `verifies` lands (MOD-114) with a pin here counting four kinds | Low | Tests assert kinds present, never "exactly four"; no exhaustive `CitationKind` match (D9) |
| An exact tools/list pin outside the listed ones | Medium | T5 runs all of `htui-mcp` and `agent_worker::`; the gate builds `--all-targets` |
| T2-T4 in one tree side by side break each other's checks | Medium | Run them in sequence on one tree, or in separate worktrees (Run line) |

## Acceptance

- [ ] All tasks complete, each with its own commits
- [ ] Sandbox gate green (`bash scripts/gate.sh`)
- [ ] `WORKSPACE_READ_CASES` (7) green on `MemStore` and `PgStore`
- [ ] Document outline/section paging, requirement citations of every stored kind, the no-Qdrant requirement
      filter, and the same-item transcript restriction each pinned by a T5 tool test

## Open questions for the maintainer

None blocking. Finding: the PRD and ANA-36 §7.2 say "all five citation kinds", but the fifth, `verifies`, does not
exist yet (`CitationKind` and the migration CHECK hold four; it is MOD-114 part (2)); M2 returns every kind the
store holds and needs no change when MOD-114 adds it (D9). Plan choices the maintainer may revisit: the caps (D6,
D9, D10), the slug-id rule (D5), requirement text matching key and body but not rationale (D8), and the transcript
tail leaving out `thought` (D10).

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `ALL` holds 15 tools ending `item_query`, `item_read`; `dispatch` boxes both; `read_refusal` and `scrubbed_read` exist | true | `htui-mcp/src/tools/mod.rs:52-68`, `:108-111`, `:149-171`, pinned order test `:200-222` |
| C2 | `ASKING_TOOLS` has four entries; `pre_approve` allows every other advertised tool | true | `htui-orch/src/tools.rs:159`, `:194` |
| C3 | `ToolScope.item_id: Option<ItemId>`, `None` for a fresh chat | true | `htui-orch/src/tools.rs:44-45` |
| C4 | `WorkerStore` has `items`, `item`, `documents`, `runs`, `step_events`, `document`, `project`, `notes`, `links`, `item_by_key`, `read_reach`, `item_text_matches`; no requirement read and no `owner_documents` | true | `htui-core/src/store/worker.rs:170-232`, `:701-726`; text search of the five names in `worker.rs`: none |
| C5 | `ReadStore` has `requirements(ProjectId, &RequirementFilter)`, `requirement`, `item_requirements`, `requirement_coverage`, `requirement_refinements`, `owner_documents` | true | `traits.rs:279`, `:289`, `:307`, `:315`, `:323`, `:406` |
| C6 | `WorkerStore` implementors are exactly `MemStore`, `PgStore`, `Writer`; forwards call `ReadStore::x(self, ..)` by path | true | text search `WorkerStore for` (3 hits): `store/worker.rs:950`, `htui-store/src/worker.rs:124`, `:818`; `:125-127` |
| C7 | `RequirementFilter.text` is a literal, case-insensitive substring of key or body in Postgres (`position(lower)`) | true | `requirement.rs:415-426`; `pg/read.rs:1093-1150` |
| C8 | `CitationKind` has four kinds (`addresses`, `amends`, `withdraws`, `reserves`); the CHECK too; `R-ENT-15` names `verifies` as a fifth, owed by MOD-114 (2) | true | `requirement.rs:36-46`; `migrations/0006_requirements.sql:118`; `docs/REQUIREMENTS.md:355-357`; `HANDOFF.md:903` |
| C9 | `requirement_coverage` returns `CoverageRow { item: ItemSummary, kind, resolution, requirement_version, suspect }` | true | `requirement.rs:400-412`; `traits.rs:309-315` |
| C10 | `withdraw_requirement` writes the withdrawer's `withdraws` citation; `cite` refuses `addresses`/`reserves` of a withdrawn requirement | true | `traits.rs:2631-2644`, `:2646-2659` |
| C11 | Requirement keys are stored (`R-`/`W-`, nested `.n`); `key_is_valid` mirrors the CHECK; `refines_id` crosses owners | true | `requirement.rs` `Requirement` (`key`, `refines_id`), `top_level_key`, `key_is_valid`; `NewRequirement.refines_id` doc |
| C12 | `split_qualified` splits at the last `:`; a scope row's slug is `@<workspace>` | true | `model/key.rs:1-17` |
| C13 | `OwnerDocument` carries body, `project_id`, `kind`, `version`; `Document`/`DocumentHead` are item-only | true | `model/document.rs:9-56`, `:84-101` |
| C14 | `document_links` print `owner` as a canonical item key or a project slug, with `doc_kind` and `version` | true | `reads.rs:232-247`, `:724-749` |
| C15 | MOD-150's owner resolution reads an item key (bare or qualified), else a project slug | true | `htui-store/src/pg/write.rs:529-579` `resolve_owner` |
| C16 | No markdown outline parser in `htui-core`; `htui`'s `is_heading` is the ATX rule; `chunk_markdown` splits only `#`/`##` | true | `htui/src/ui/markdown.rs:300-308`; `htui-store/src/vector_sync.rs:710-731`; symbol search "markdown heading outline" |
| C17 | `EventKind` has 14 kinds incl. `prompt`, `follow_up`, `assistant_text`, `plan`, `thought`; `SessionEvent` carries `seq`, `turn`, `role`, `payload` | true | `model/event.rs:9-41`, `:57-79` |
| C18 | Payloads: `prompt`/`follow_up`/`assistant_text` carry `text`; `plan` carries `entries[]` (`content`, `status`, `priority`) | true | `docs/ANA-9.md:233-242`; `fixtures.rs` `events` (2005-2099) |
| C19 | `step_events` is `seq` ascending; no rows is `Ok(None)` | true | `htui-store/src/pg/read.rs:582-604` |
| C20 | Demo `STEP_PLAN` is `htui` `FEAT-1`'s `RUN_1` `plan` step with 8 events: seqs 0 prompt, 1 assistant_text, 2 thought, 3 tool_call, 4 tool_result, 5 plan, 6 usage, 7 done | true | `fixtures.rs:1661-1666` (`RUN_1` item `HTUI_FEAT_1`), `:1780`, `:2005-2099` |
| C21 | Demo requirements: htui `R-ENT-1` (v2), `R-ENT-2`, `R-STO-1`; citations addresses/amends/addresses/addresses, `FEAT-2`'s `reserves` tombstoned; no owner documents in the demo | true | `fixtures.rs:2150-2330`; text search `OwnerDocument` in `fixtures.rs`: none |
| C22 | Scope rows `PROJECT_SCOPE_PLATFORM`, `PROJECT_SCOPE_GRAPHICS` exist as fixture ids | true | `fixtures.rs:204-209` |
| C23 | `StepView` is built only in `runs_page`; no test pins a step's whole JSON | true | text search `StepView {` (2 hits: `reads.rs:300`, `:648`); text search `"fanout"`: none |
| C24 | `reads.rs`' helpers `cut`, `author`, `steps_of`, `unknown_cursor` are private fns a child module can call by `super::` | true | `reads.rs:341-366`, `:561-586` |
| C25 | Self-named module files with a directory are used in the workspace; no clippy module-file lint is on | true | `htui-orch/src/engine.rs` + `engine/` (and five more); `Cargo.toml:194-208` |
| C26 | `missing_debug_implementations` warns and rustdoc denies private and broken intra-doc links | true | `Cargo.toml:194-204` |
| C27 | `WORKSPACE_READ_CASES` is 6, pinned in `mem_store.rs` and `pg_conformance.rs`; the runner's arms are boxed | true | `conformance.rs:4722-4797`; `mem_store.rs:57-62`; `pg_conformance.rs:309-328` |
| C28 | tools/list pins: `host.rs:705`, `:731`, `:1005`; `tools_command.rs:864`, `:883-884`; `tools_permission.rs:116`; `tools_search.rs:546`; `tools_read.rs:631`; `agent_worker.rs:10446-10447`, `:10627-10634`, `:10650-10654`; two snapshots | true | text search `"item_query"` (20 hits) and `"item_read"` (24); `find crates/htui-mcp -name '*.snap'` (2); `git show 5161231a` |
| C29 | Item-less test scopes: `tools_command.rs:47`, `tools_search.rs:107`, `host.rs` acp; with an item: `tools_permission.rs:42`, `tools_search.rs:90`, `tools_read.rs:40` | true | text search `item_id:` under `htui-mcp/tests/it` |
| C30 | `RecorderStore::append_events(fence, &events)` writes events; `tools_read.rs::leased_step` builds a leased step | true | `store/worker.rs:76`; `tools_read.rs:201-255` |
| C31 | No migration needed; `.sqlx` holds 612 entries; last migration `0045` | true | `find crates/htui-store/.sqlx -name 'query-*.json' \| wc -l` = 612; `ls migrations` |
| C32 | `docs/htui-mcp.md` sections: tools table `:68-91`, "Which session gets which tools" `:160`, scrub bullet `:215-224`, "Reads across the workspace" `:242-282` | true | `grep -n '^#'` and `item_query` in `docs/htui-mcp.md` |
| C33 | ANA-36 §7.4 rules: reads pre-approved (11), large reads outline-first, section-addressed, cursor-paged, byte-capped (8), naming `noun_verb` (14), boxed futures (15) | true | `docs/ANA-36.md:440-470` |
