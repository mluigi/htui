# Plan: MOD-167 M1 - Memory in the index and in search

**Source PRD**: `.claude/prds/mod-167-memory-in-qdrant.prd.md`
**Selected Milestone**: 1 - Memory in the index and in search
**Status**: complete (2a8b3cd81..7e25a09d3, 2026-11-27; review fix round F1 applied)
**Complexity**: Large (five tasks over htui-core, htui-store, htui-mcp, htui-orch, htui, htui-bench; no
migration)

## Summary
Active memory entries become a sixth point type in each workspace's Qdrant collection. The lease holder builds
them in the full reconcile and in the 60 s incremental pass, rebuilds a point when the entry's `version`
moves, and deletes it once the entry is not active or is gone. `search_concepts` gains the `memory` type and
returns the whole entry. The TUI and CLI searches list memory hits. The prompt's left-out line names
`search_concepts` when the run resolved with a Qdrant URL configured. The neighbour query and the candidate
table are milestone 2.

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| Point type | `crates/htui-store/src/vector.rs` `PointType::Note`, `Subject::Note`, `note_point_id`, `payload`, `about_of` | A new type gets its own `Subject` and `Owner` variant, a SHA-256 point id with its own domain prefix, its own payload keys, and an `about` that a hit carries |
| Rebuild by version | `crates/htui-store/src/vector_sync.rs` `rebuilt_requirement`, `sync_requirements` | In step when a held point has the row's id and version; off-id points become stale; points of unlisted rows become orphans that a re-listing confirms |
| Incremental arm | `crates/htui-store/src/vector_sync.rs` `sync_listed_rows`; `crates/htui-store/src/pg/index_changes.rs` `index_changes` | One `UNION` arm per source, `kind` text dispatched in a `match`; `MemStore` mirrors it in `State::index_changes` |
| Conformance | `crates/htui-core/src/store/conformance/index_feed.rs` `index_changes_list_an_item_that_gained_a_note` | A named case in `INDEX_CHANGES_CASES`, an arm in `run_index_changes_case_inline`, run on MemStore and PgStore with the count pinned in both suites |
| Agent search seam | `crates/htui/src/mcp_search.rs` `AGENT_TYPES`, `point_type`, `concept_hit`; `crates/htui-mcp/src/search.rs` `ConceptType`, `ConceptAbout` | Plain types in `htui-mcp`, mapped by hand in `htui`; a type joins agent search by a deliberate edit of `AGENT_TYPES` |
| Frozen run input | `crates/htui-orch/src/graph.rs` `frozen_capture` (MOD-164 M2) | A setting read from `app` at resolve and frozen into the snapshot; old snapshots decode with a serde default |
| Errors | `vector.rs` `backend`, `qdrant` | Qdrant failures are `StoreError::Backend`, never `Unreachable` |
| Tests | `vector_sync.rs` `sync_changes_indexes_a_new_note_through_its_item`; `crates/htui-store/tests/it/qdrant_live.rs` `a_note_and_a_transcript_event_are_found_after_a_sync` | MemStore + `MemVectorStore` unit tests in `vector_sync.rs`; one live case holding `testkit::qdrant_turn()` |

## Shared decisions
- **S1 Payload** (T2 writes it, the rest read it). `type = "memory"`. `key` is the owning project's slug:
  `htui`, or `@platform` for a workspace's scope row, as an owner document's. Beside `project_id`,
  `updated_at` and `snippet`, a memory point carries `memory_id`, `version` (the existing integer key),
  `memory_kind`, `memory_state` (always `active`; its own key, because `state` parses as a
  `RequirementState` and `"active"` is one), `scope` (`project` | `workspace`), and the whole `subject` and
  `body`. It has no `item_id`, `status` or `resolution`, so any `statuses` or `resolutions` filter leaves it
  out, as it does a note.
- **S2 Embedded text**: `"{subject}\n\n{body}"`, one point per entry (no chunking: subject ≤ 120 and body ≤
  2,000 characters). It passes `indexable` (cut to `INDEXED_TEXT_BYTES`, blank or credential-matching text
  left out), as a note does.
- **S3 Point id**: `memory_point_id(id)` = SHA-256 of `b"htui-concepts/memory\0"` + the entry UUID, as
  `requirement_point_id`. Stable forever, never the raw UUID.
- **S4 Scope**: `MemoryScope::{Project, Workspace}` (htui-core, `str_enum!`, `project` / `workspace`).
  `Workspace` exactly when the entry's project row has `owner_workspace_id` (a MOD-147 scope row). There is
  no `Global` variant: MOD-168 adds it (PRD D1).
- **S5 What is indexed**: the entries `ReadStore::memory_entries(project, Some(vec![MemoryState::Active]))`
  answers, for every project of the collection's scope (scope row first, as now). A `None` answer ("not
  available here") indexes nothing for that project and dooms nothing.
- **S6 Rebuild and delete**:
  - **Full reconcile.** A held memory point is in step when its id is `memory_point_id(entry)` and its
    `version` equals the entry's. Otherwise the point is rebuilt, and off-id points are stale. Points of
    entries the listing missed are orphans in `Doomed.memory`. They are deleted when a re-listing of the
    project's active entries confirms the entry is not there.
  - **Incremental pass.** `ProjectChanges.memory_entries` lists entries whose `updated_at` is after the
    instant, in any state. The pass lists the project's active entries once. A listed entry that is active is
    rebuilt when its version differs. A listed entry that is not active, or gone, has its held points put in
    `doomed.stale`. This is not an orphan case: the store has just answered for that row, and an entry never
    moves project.
- **S7 Searches**: `SearchQuery.types` empty still means every type, memory included (PRD D2: people's TUI and
  CLI searches cover memory). The agent search names `memory` in `AGENT_TYPES` (six). `--decisions` and any
  `statuses` filter leave memory out by S1.
- **S8 No `PAYLOAD_SCHEMA` bump** (PRD scope): existing payloads keep their meaning, and an older htui drops a
  point whose `type` it cannot parse.
- **S9 Writers**: only `Indexer::sync` / `Indexer::sync_changes`, run by a lease holder, write memory points.
  Nothing in `htui-orch` or the capture or re-validation path is touched by T1-T4 (`R-NF-2`, PRD D6).
- **S10 Hit shape for agents**: memory hits map to `ConceptType::Memory`, `OwnerKind::Project` (the key is the
  project's slug, unqualified, as an owner document's), and `ConceptAbout::Memory { kind, scope, subject,
  body }`. The wire hit adds `memory_kind`, `scope`, `subject`, `body`, omitted on other hits.
- **S11 People's surfaces**: the place word is `memory (<kind>)`, e.g. `memory (gotcha)`; the bare `memory` is
  used when a hit has no `about`. `Enter` on a memory hit in the `Ctrl+F` overlay opens nothing (`target`
  answers `None`, as for `Owner::Document`). `--search-items --json`'s `HitDoc` keeps its fields: `place` is
  `"memory"` and `by`, `phase` and `event_kind` are `null`. No new key, so `keys.toml` is untouched.
- **S12 Forbidden literal**: `htui-agent/tests/extensibility.rs` fails on the lowercase literal "zeta" in any
  `.rs`/`.json` under `crates/`; no task writes it.

## Files to Change
| File | Action | Why |
|---|---|---|
| `crates/htui-core/src/model/memory.rs` | UPDATE | `MemoryScope` (T1); `SnapshotMemory.searchable` (T5) |
| `crates/htui-core/src/model/indexer.rs` | UPDATE | `ProjectChanges.memory_entries`, `has_work` (T1) |
| `crates/htui-core/src/store/index_changes.rs` | UPDATE | Doc of the memory arm (T1) |
| `crates/htui-core/src/store/mem/index_activity.rs` | UPDATE | MemStore's memory arm (T1) |
| `crates/htui-core/src/store/conformance.rs`, `conformance/index_feed.rs` | UPDATE | A new change-read case (T1) |
| `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/tests/it/pg_conformance.rs` | UPDATE | Case-count pins (T1) |
| `crates/htui-store/src/pg/index_changes.rs`, `crates/htui-store/.sqlx/*` | UPDATE | Sixth `UNION` arm and its `.sqlx` entry (T1) |
| `crates/htui-store/src/vector.rs` | UPDATE | The point type (T2) |
| `crates/htui-store/src/vector_sync.rs` | UPDATE | `Held::of` arm (T2); the memory halves and tests (T3) |
| `crates/htui-bench/src/corpus.rs`, `crates/htui/src/concepts.rs`, `crates/htui/src/ui/overlay/concepts_search.rs`, `crates/htui/src/state_cmd.rs`, `README.md` | UPDATE | Exhaustive arms and people's surfaces (T2) |
| `crates/htui/src/mcp_search.rs` | UPDATE | Placeholder arm (T2); the agent mapping (T4) |
| `crates/htui-store/tests/it/qdrant_live.rs`, `crates/htui/tests/it/concepts_search.rs`, `docs/htui-worker.md` | UPDATE | Live and TUI tests, worker docs (T3) |
| `crates/htui-mcp/src/search.rs`, `crates/htui-mcp/src/tools/search.rs`, `crates/htui-mcp/tests/it/tools_search.rs`, its snapshot, `docs/htui-mcp.md` | UPDATE | `search_concepts`' memory type (T4) |
| `crates/htui-core/src/prompt/memory.rs`, `prompt/render.rs`, `prompt/fixtures.rs`, `model/run.rs`, `qdrant.rs`, `crates/htui-core/tests/it/prompt_memory.rs`, `crates/htui-orch/src/graph.rs`, `crates/htui/src/preview.rs`, `crates/htui/tests/it/prompt_preview.rs` | UPDATE | The left-out line's pointer (T5) |

## Tasks

Order and lanes: **T1** first (foundation). Then lane A: **T2**, then **T3** and **T4** in parallel. Lane B:
**T5** once T1 is in. T3, T4 and T5 share no file.

### T1: Change read lists memory entries; `MemoryScope`
- **Depends on**: none
- **Files**: `crates/htui-core/src/model/memory.rs`, `crates/htui-core/src/model/indexer.rs`,
  `crates/htui-core/src/store/index_changes.rs`, `crates/htui-core/src/store/mem/index_activity.rs`,
  `crates/htui-core/src/store/conformance.rs`, `crates/htui-core/src/store/conformance/index_feed.rs`,
  `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/src/pg/index_changes.rs`,
  `crates/htui-store/tests/it/pg_conformance.rs`, `crates/htui-store/.sqlx/` (the new entry for the changed
  query; the five-arm query's entry goes)
- **Check**: `cargo test -p htui-core --all-features --lib -- model::indexer:: model::memory:: store::conformance::`,
  `cargo test -p htui-core --all-features --test it mem_store::`,
  `cargo test -p htui-store --all-features --test it pg_conformance::pg_store_index_changes_conformance`,
  `cargo sqlx prepare --check -- --all-targets --all-features` (from `crates/htui-store`, with `DATABASE_URL`
  at a migrated scratch database, `docs/hr-sandbox.md` "Changing SQL queries in a run"),
  `cargo clippy -p htui-core -p htui-store --all-features -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action**:
  - **`MemoryScope`** (S4) in `model/memory.rs`: `str_enum!` `MemoryScope { Project => "project", Workspace =>
    "workspace" }` and `pub fn of(project: &Project) -> Self`. Re-export it beside `MemoryKind` in the
    `model` module.
  - **`ProjectChanges.memory_entries: BTreeSet<MemoryEntryId>`**: the project's memory entries whose
    `updated_at` is after the instant, in any state. `IndexChanges::has_work` counts it. Every
    `ProjectChanges` literal already ends in `..ProjectChanges::default()` (fact-check 8), so none needs
    fixing; extend the `has_work` test's `rows: [fn(&mut ProjectChanges); 4]` (`indexer.rs` ~L338) to 5.
    Do not edit `vector_sync.rs`.
  - **`IndexChangesStore::index_changes` doc**: the sixth arm.
  - **PgStore**: a sixth arm `SELECT 'memory', m.project_id, m.id FROM memory_entry m WHERE m.project_id =
    ANY($1) AND m.updated_at > $2` (served by `idx_memory_entry_updated_at`), and a `"memory"` arm in the
    dispatch. Regenerate `.sqlx` against a migrated scratch database.
  - **MemStore**: the same arm in `State::index_changes`, over the memory entries it holds.
- **Tests first**:
  - Conformance case `index_changes_list_a_memory_entry_written_after_since`:
    1. An entry created before `since` is not listed.
    2. One created after it is.
    3. Retiring the first after `since` lists it, since a state change moves `updated_at`.
    4. An entry of a project not asked is not listed.
    5. An entry of a workspace's scope row is listed under the scope row.
  - Add the case to `INDEX_CHANGES_CASES` and `run_index_changes_case_inline`. Move the count pins (13 → 14)
    in `mem_store.rs` (~L204) and `pg_conformance.rs` (L319-322), and name MOD-167's one case in their assert
    messages ("MOD-159 M2's seven and MOD-112 M3's six…"). `case_names_are_unique` pins no total.
  - Unit tests: `has_work` with only a memory entry is true; `MemoryScope::of` on a scope row and on a plain
    project.

```context
crates/htui-core/src/model/memory.rs :: L1-120, MemoryEntry
crates/htui-core/src/model/hierarchy.rs :: Project
crates/htui-core/src/model/indexer.rs :: L180-300
crates/htui-core/src/store/index_changes.rs
crates/htui-core/src/store/mem/index_activity.rs :: L1-70
crates/htui-core/src/store/mem/memory.rs :: State::create_memory_entry
crates/htui-core/src/store/conformance.rs :: L1150-1260, case_names_are_unique
crates/htui-core/src/store/conformance/index_feed.rs :: index_changes_list_an_item_that_gained_a_note, index_changes_list_an_owner_document_of_a_project_or_a_scope_row, index_changes_with, changed_items
crates/htui-core/tests/it/mem_store.rs :: demo_store_loads_the_fixture
crates/htui-store/src/pg/index_changes.rs :: L36-105
crates/htui-store/tests/it/pg_conformance.rs :: L300-330
```

### T2: The memory point type and every exhaustive arm
- **Depends on**: T1
- **Files**: `crates/htui-store/src/vector.rs`, `crates/htui-store/src/vector_sync.rs` (only `Held::of`'s new
  arm, `Owner::Memory(_) => {}`, which T3 replaces), `crates/htui-bench/src/corpus.rs`,
  `crates/htui/src/concepts.rs`, `crates/htui/src/ui/overlay/concepts_search.rs`,
  `crates/htui/src/state_cmd.rs`, `crates/htui/src/mcp_search.rs` (only `plain_owner`'s
  `Owner::Memory(_) => None`; `concept_hit`'s `_ => return None` already covers the type until T4),
  `README.md`
- **Check**: `cargo test -p htui-store --all-features --lib -- vector::`,
  `cargo test -p htui --features testkit --lib -- concepts:: state_cmd:: ui::overlay::concepts_search::`,
  `cargo test -p htui-bench --all-features --lib`,
  `cargo clippy -p htui-store -p htui -p htui-bench --all-features -- -D warnings`,
  `cargo clippy -p htui-store -p htui -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action**:
  - **`vector.rs`**, per S1-S3:
    - `PointType::Memory` (`"memory"`), in `as_str` and `parse`.
    - `Subject::Memory { id: MemoryEntryId, kind: MemoryKind, scope: MemoryScope, version: i32, subject:
      String, body: String }`. In its methods: `owner` → `Owner::Memory(id)`, `version` → `Some(version)`,
      `about` → `Some(HitAbout::Memory { .. })`, every other method → `None`.
    - `Owner::Memory(MemoryEntryId)` and an accessor `Owner::memory()`.
    - `HitAbout::Memory { kind, scope, subject, body }`.
    - `memory_point_id`; `ConceptPoint::point_type` and `id`; `payload` with the new keys; `owner_of`,
      `about_of` (restructure it so the memory arm needs no `item_id`), `indexed_point` (version on
      `Owner::Memory`), and `hit`.
    - Module and `PointType` docs. No `PAYLOAD_SCHEMA` change (S8).
  - **Exhaustive arms elsewhere**:
    - `Corpus::point_counts`: memory counted nowhere (the bench builds none).
    - `concepts::place_word`: `memory (<kind>)` (S11).
    - `concepts_search::target`: `Owner::Memory(_) => None`, and the inner `HitAbout` match.
    - `HitDoc::from`: `HitAbout::Memory` gives `(None, None, None)`.
    - `mcp_search::plain_owner`: `Owner::Memory(_) => None`.
  - **`README.md` Search paragraph**: results can be a memory entry, shown as `memory (gotcha)`; `Enter` on
    one opens nothing.
- **Tests first** (in `vector.rs`'s `mod tests` and the htui unit tests beside each arm):
  - Memory point ids are stable, distinct from the item, requirement, document, note and event ids of the same
    UUID, and never the raw UUID.
  - A memory payload round-trips to an `IndexedPoint` (owner, version, no status) and to a `Hit` (`about`
    carries kind, scope, subject and body; `state` is `None`).
  - `MemVectorStore`:
    - `types: [Memory]` keeps only memory points;
    - empty `types` returns them;
    - a `statuses` or `resolutions` filter leaves them out;
    - `indexed_of(.., &[Memory])` keeps them.
  - `place_word` of a memory hit; `target` of a memory hit is `None`; `HitDoc` of a memory hit.

```context
crates/htui-store/src/vector.rs :: L1-150, L150-330, L328-560, L568-636, L836-1062, MemVectorStore, L2018-2130, note_and_transcript_payloads_round_trip_to_an_indexed_point_and_a_hit, mem_store_filters_leave_out_notes_and_transcripts_under_status_or_resolution
crates/htui-store/src/vector_sync.rs :: Held::of
crates/htui-bench/src/corpus.rs :: Corpus::point_counts
crates/htui/src/concepts.rs :: place_word, note_author
crates/htui/src/ui/overlay/concepts_search.rs :: target
crates/htui/src/state_cmd.rs :: HitDoc, impl From<&Hit> for HitDoc
crates/htui/src/mcp_search.rs :: plain_owner
README.md :: L615-630
```

### T3: The indexer's memory halves
- **Depends on**: T1, T2
- **Files**: `crates/htui-store/src/vector_sync.rs`, `crates/htui-store/tests/it/qdrant_live.rs`,
  `crates/htui/tests/it/concepts_search.rs`, `docs/htui-worker.md`
- **Check**: `cargo test -p htui-store --all-features --lib -- vector_sync::`,
  `cargo test -p htui-store --all-features --test it qdrant_live::` (live Qdrant, tmpfs in the sandbox),
  `cargo test -p htui --features testkit --test it concepts_search::`,
  `cargo clippy -p htui-store --all-features -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action**, per S2, S5 and S6:
  - **`memory_point(owner: &Project, entry: &MemoryEntry) -> Option<ConceptPoint>`**: `None` when `indexable`
    refuses the text.
  - **`sync_memory(read, project, held, store, doomed) -> Result<SyncReport>`**, the reconcile half:
    - one listing of the active entries, built in one upsert per `UPSERT_BATCH`;
    - the project row is read only when something is to be built;
    - orphans go into the new `Doomed.memory: HashMap<MemoryEntryId, Vec<Uuid>>`;
    - `Doomed::is_empty` and `Doomed::confirm` (re-list the active entries) cover it.
  - **`Held.memory`**: `Held::of`'s arm fills it, replacing T2's placeholder.
  - **`Indexer::sync`**: call `sync_memory` after `sync_notes` in each project's rows pass.
  - **`ROW_TYPES`** gains `PointType::Memory`.
  - **`sync_listed_rows`**: when `listed.memory_entries` is not empty, list once, then rebuild or doom as S6
    says. `Indexer::sync_changes`' emptiness test includes `memory_entries`.
  - **Docs**: the module doc and `Indexer::sync`'s doc. In `docs/htui-worker.md`'s index section: memory
    entries are indexed, active ones only, and removed when retired, superseded or suspect.
- **Tests first**:
  - Unit tests in `vector_sync.rs`, MemStore + `MemVectorStore`:
    1. The first sync indexes each active entry once, under its project, with scope `project`; an entry of a
       scope row gets scope `workspace` and key `@<slug>`.
    2. Suspect, retired and superseded entries get no point.
    3. A second sync writes nothing.
    4. An amended entry is rebuilt alone, under the same id with the new version.
    5. Retiring an entry removes its point at the next sync.
    6. A deleted project's entries lose their points at the reconcile.
    7. `sync_changes` indexes a new entry, rebuilds an amended one, and removes a retired one, reading no
       transcripts.
    8. An entry created after the listing keeps its point: the re-listing confirms it (extend `Unlisted`
       with a memory field, as its note field does).
    9. A refused guard deletes no memory point.
  - `qdrant_live` (holds `testkit::qdrant_turn()`; its collection comes from `testkit::qdrant_connect_to`):
    a synced active entry is found with `types: [Memory]`, its hit's `about` carries the entry, and after a
    retire and a sync it is gone.
  - `concepts_search` (htui TUI test): a memory entry indexed with the test's `MemIndex` is found by `Ctrl+F`,
    its row reads `memory (gotcha)`, and `Enter` opens nothing. `seeded()`/`platform_scope()` cannot be reused
    (the demo holds no memory entries): build a fresh `MemStore::demo()`, `create_memory_entry(ids::PROJECT_HTUI,
    …)` as `prompt_preview.rs` ~L503 does, wrap it in `Backend::memory`, find the platform workspace scope,
    then `MemIndex::new().seed(&PLATFORM, …)` (`concepts_worker.rs` `MemIndex::seed`).

```context
crates/htui-store/src/vector_sync.rs :: L1-130, Doomed, Indexer::sync, Indexer::sync_changes, sync_listed_rows, Held, sync_notes, rebuilt_requirement, sync_requirements, upsert_requirements, note_points, indexable, holds_credential, L2094-2130, Unlisted::memory_entries, Unlisted::index_notes, sync_changes_indexes_a_new_note_through_its_item, a_requirement_created_after_the_listing_keeps_its_point
crates/htui-core/src/model/memory.rs :: MemoryEntry, MemoryScope
crates/htui-store/tests/it/qdrant_live.rs :: a_note_and_a_transcript_event_are_found_after_a_sync
crates/htui/tests/it/concepts_search.rs :: a_transcript_event_is_found_and_enter_opens_its_step
docs/htui-worker.md :: L725-765
```

### T4: `search_concepts` gains the memory type
- **Depends on**: T2
- **Files**: `crates/htui-mcp/src/search.rs`, `crates/htui-mcp/src/tools/search.rs`,
  `crates/htui-mcp/tests/it/tools_search.rs`,
  `crates/htui-mcp/tests/it/snapshots/it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`,
  `crates/htui/src/mcp_search.rs`, `docs/htui-mcp.md`
- **Check**: `cargo test -p htui-mcp --all-features --lib -- search::`,
  `cargo test -p htui-mcp --all-features --test it tools_search::`,
  `cargo test -p htui --features testkit --lib -- mcp_search::`,
  `cargo clippy -p htui-mcp -p htui --all-features -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action**, per S7 and S10:
  - **`htui-mcp/src/search.rs`**: `ConceptType::Memory` (`"memory"`, `ALL` grows to six) and
    `ConceptAbout::Memory { kind: MemoryKind, scope: MemoryScope, subject: String, body: String }`.
  - **`tools/search.rs`**:
    - `DEF.description` names memory entries: "…items, documents, requirements, notes, run transcripts and
      memory entries…";
    - `WireHit` gains `memory_kind`, `scope`, `subject` and `body`, filled from `ConceptAbout::Memory`;
    - module docs.
  - **`htui/src/mcp_search.rs`**:
    - `AGENT_TYPES` gets six types;
    - `point_type` maps `ConceptType::Memory`;
    - `concept_hit` maps `(PointType::Memory, Owner::Memory(_), Some(HitAbout::Memory{..}))` to
      `ConceptType::Memory`, `OwnerKind::Project`, `ConceptAbout::Memory`;
    - module doc ("six an agent may search"); every "all five"/"five types" wording moves to six
      (`htui-mcp/src/tools/search.rs` ~L9, `htui/src/mcp_search.rs` ~L8, L77, L608).
  - **`docs/htui-mcp.md`'s `search_concepts` section**: the `memory` type, all six when omitted, the memory
    hit's fields, and that `statuses` leaves memory out.
- **Tests first**:
  - `tools_search.rs`:
    - `types: ["memory"]` parses and reaches the fake as `ConceptType::Memory`;
    - a memory hit's wire shape is `point_type` `memory`, `owner_kind` `project`, `key` the slug, and
      `memory_kind`, `scope`, `subject` and `body`;
    - a non-memory hit has none of the four keys;
    - the tool list snapshot shows the new enum value and description (review it with `cargo insta`);
    - the existing "every wire name parses" pin (~L877-889, asserts `== ConceptType::ALL`) adds `"memory"`.
  - `search.rs` unit: the wire-name list is six long and round-trips.
  - `mcp_search.rs` unit:
    - a query naming no type asks for all six;
    - a memory hit maps field by field;
    - a memory hit whose owner or about disagrees is dropped.

```context
crates/htui-mcp/src/search.rs
crates/htui-mcp/src/tools/search.rs
crates/htui-mcp/tests/it/tools_search.rs :: note_and_transcript_hits_mark_their_author, a_fresh_chat_scope_sees_box_profile_and_search_concepts
crates/htui/src/mcp_search.rs :: L1-170, a_query_naming_no_type_finds_notes_and_transcripts, hits_map_every_field_by_hand
docs/htui-mcp.md :: L140-185
```

### T5: The left-out line names `search_concepts`
- **Depends on**: T1 (shares `model/memory.rs`)
- **Files**: `crates/htui-core/src/model/memory.rs`, `crates/htui-core/src/prompt/memory.rs`,
  `crates/htui-core/src/prompt/render.rs`, `crates/htui-core/src/prompt/fixtures.rs`,
  `crates/htui-core/src/model/run.rs`, `crates/htui-core/src/qdrant.rs`,
  `crates/htui-core/tests/it/prompt_memory.rs`, `crates/htui-orch/src/graph.rs`, `crates/htui/src/preview.rs`,
  `crates/htui/tests/it/prompt_preview.rs`
- **Check**: `cargo test -p htui-core --all-features --test it prompt_memory::`,
  `cargo test -p htui-core --all-features --lib -- model::memory:: model::run:: qdrant::`,
  `cargo test -p htui-orch --all-features --lib -- graph::`,
  `cargo test -p htui --features testkit --test it prompt_preview::`,
  `cargo clippy -p htui-core -p htui-orch -p htui --all-features -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (PRD D7, MOD-163 Q4):
  - **`SnapshotMemory.searchable: bool`**: `#[serde(default, skip_serializing_if = "core::ops::Not::not")]`,
    so a snapshot without it, or with it false, keeps its bytes. Doc: "knowledge search was configured when
    the run resolved".
  - **`htui_core::qdrant::url_configured(app: &BTreeMap<String, Value>) -> bool`**: the `qdrant_url` row
    holds a string that `QdrantUrl::parse` accepts. Reuse an existing helper if `qdrant.rs` has one.
  - **`left_out_line(shown, total, searchable)`**:
    - unchanged text when `searchable` is false;
    - when true: `"{shown} of {total} project memory entries shown; search_concepts with types [\"memory\"]
      finds the rest."`;
    - the pointer is a `pub const` beside `MEMORY_PREAMBLE`.
  - **`render::memory`**: passes `memory.searchable`, so the trimmer's re-render keeps it.
  - **`graph::frozen_memory`**: takes `app` and sets `searchable` after `select_memory`. Its one call site
    (`resolve_with`, ~L767) passes the `app` map `resolve_with` takes (`frozen_capture` is called from
    `resolve_or_refused_with`, where `app` is also in scope).
  - **`preview::build`**: sets it the same way from the app settings the backend reads (D18: the preview
    shows what a run started now would get).
  - **`SnapshotMemory` literals** (`model/memory.rs` and `model/run.rs` tests, `prompt/fixtures.rs`,
    `prompt/memory.rs`'s `select`, `graph.rs` tests): add the field.
- **Tests first**:
  - `prompt_memory.rs`: replace `the_left_out_line_appears_only_when_entries_are_left_out_and_names_no_tool`
    with two cases. Without `searchable`, the line names no tool. With it, the line ends in the pointer. No
    line appears when nothing is left out, either way.
  - A trimmed section re-renders with the pointer.
  - A snapshot with `searchable: false` serialises with no `searchable` key, and one without the key decodes
    as false.
  - `graph.rs`: resolve freezes `searchable` true with a valid `qdrant_url` row, false with none, and false
    with an unusable one.
  - `prompt_preview.rs`: the preview's memory matches what resolve would freeze, the pointer included.
  - Existing prompt snapshots do not move. With `cargo insta`, check that no `.snap` changes.

```context
crates/htui-core/src/model/memory.rs :: SnapshotMemoryEntry, SnapshotMemory, snapshot_memory_round_trips_with_unknown_fields_ignored
crates/htui-core/src/prompt/memory.rs
crates/htui-core/src/prompt/render.rs :: memory, memory_entry_block
crates/htui-core/src/prompt/fixtures.rs :: memory_two_of_three
crates/htui-core/src/model/run.rs :: a_snapshot_without_memory_decodes_as_none_and_writes_no_key
crates/htui-core/src/qdrant.rs :: L1-60, QdrantUrl
crates/htui-core/tests/it/prompt_memory.rs :: L270-305, a_memory_section_is_trimmed_after_excerpts_and_before_upstream
crates/htui-orch/src/graph.rs :: L755-775, frozen_memory, frozen_capture, resolve_freezes_the_projects_active_memory_with_its_text
crates/htui/src/preview.rs :: L270-300
crates/htui/tests/it/prompt_preview.rs :: the_preview_selects_the_memory_a_run_would_freeze
```

## Validation
```bash
cargo test -p htui-core --all-features --test it -- mem_store:: prompt_memory::
cargo test -p htui-store --all-features --lib -- vector:: vector_sync::
cargo test -p htui-store --all-features --test it -- pg_conformance:: qdrant_live::
cargo test -p htui-mcp --all-features --test it tools_search::
cargo test -p htui --features testkit --test it -- concepts_search:: prompt_preview::
cargo test -p htui-orch --all-features --lib -- graph::
cargo clippy --workspace --all-features -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh --only doc
```
The full gate is the maintainer's, on the host, at merge (item runs never run it).

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| A cross-crate exhaustive `match` on `PointType`, `Owner`, `Subject` or `HitAbout` missed by T2 halts the lane | Medium | T2 owns every arm listed (the claims list names them); its featureless clippy run catches the rest |
| The `.sqlx` entry for the old five-arm query lingers or the new one is missing | Medium | T1 regenerates with `--all-targets --all-features` and runs `--check` |
| `about_of` currently requires `item_id` first; a memory arm placed after it never matches | Medium | T2's round-trip test of a memory payload to a `Hit` |
| Memory hits change an existing TUI or CLI snapshot | Low | No existing test seeds memory points; T3's new TUI test is the only one |
| `SnapshotMemory` literal sites beyond the five found | Low | `cargo test -p htui-orch` and the workspace clippy step in Validation |
| M2's neighbour query reads `Hit.score` from the hybrid arm, which is RRF, not cosine | — (M2) | M2 uses `SearchArms::Dense` only (fact-check 13: Qdrant normalises on upload and at query for `Distance::Cosine`, so the dense score is raw cosine) |
| The incremental pass deletes a point of an entry whose re-activation commits after the listing | Low | That write moves `updated_at`; the next pass rebuilds it (S6) |

## Acceptance
- [x] All tasks complete
- [x] Validation passes
- [x] Patterns mirrored, not reinvented
- [x] No migration, no `PAYLOAD_SCHEMA` bump, no key added

## Verified claims
| Claim | Verdict | Evidence |
|---|---|---|
| 1 project_id NOT NULL; no global row | TRUE | `0022_memory.sql:24`; only 0026's workspace scope rows; 0038's `htui_global` is a lease row |
| 2 scope-row entries allowed | TRUE | `pg/write/memory.rs:1044` checks only existence; `mem/memory.rs:284` likewise; no CHECK/trigger |
| 3 Pg scopes include scope row | TRUE | `vector_sync.rs:943` `workspace_search_scope`; `concepts.rs:551,565-574` |
| 4 memory_entries answers Some | TRUE | `pg/read.rs:1293`, `mem.rs:1004`; only `CacheStore` answers None (indexer never runs on it) |
| 5 state/text writes move updated_at | TRUE | only `apply_memory_edit` (`:919`, version+1) and `tally_memory_usage` (counters); MOD-166's three go through `revise_memory_entry`; an FK `SET NULL` can also move it (S6's version compare covers it) |
| 6 idx_memory_entry_updated_at | TRUE | `0022_memory.sql:43` |
| 7 13 cases, two pins | TRUE | `conformance.rs:1153-1167`; pins `mem_store.rs:~204`, `pg_conformance.rs:319-322`; `case_names_are_unique` pins no total (T1 amended) |
| 8 ProjectChanges literals | TRUE | all end in `..ProjectChanges::default()`; T1 amended: extend `indexer.rs:338` array to 5 |
| 9 exhaustive matches | PARTLY | PointType: `point_counts`, `place_word` only; `mcp_search::point_type` matches `ConceptType` (T4); `concept_hit` has `_`. Owner: as claimed. HitAbout: `target`, `HitDoc::from` only. T2 file list already right |
| 10 unknown type dropped | TRUE | `vector.rs:136-145` `_ => None`; `hit`/`indexed_point` `?`; `filter_map` callers (Qdrant `limit` applies before the drop) |
| 11 about_of reads item_id first | TRUE | `vector.rs:987`; `hit` calls it only for Note/Transcript (`:1045`) |
| 12 state is RequirementState | TRUE | `vector.rs:94`, `Hit.state` L625; `requirement.rs:27` `{Active, Withdrawn}` |
| 13 dense arm = raw cosine | TRUE | `create_collection` `Distance::Cosine` (`vector.rs:1422`); Qdrant normalises at upload and query; Hybrid score is RRF (M2 note in Risks) |
| 14 app in scope at frozen_memory | TRUE | `graph.rs:693`, call L767; `frozen_capture` is in `resolve_or_refused_with` (T5 wording amended) |
| 15 SnapshotMemory literals | TRUE | `model/memory.rs:1084`, `model/run.rs:3163`, `prompt/fixtures.rs:846`, `prompt/memory.rs:49`, `graph.rs:9376` |
| 16 preview reads app settings | TRUE | `preview::build` `backend.app_settings()` before the memory read |
| 17 one snapshot holds search_concepts | TRUE | only `it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap`; T4 amended: the wire-name pin in `tools_search.rs` ~L877 and "five" wording |
| 18 file-set independence | TRUE | main thread: every shared file is on a Depends-on edge (T1–T5, T2–T3, T2–T4); T3/T4/T5 disjoint; T2's `plain_owner` and `Held::of` arms are the only exhaustive ones there |
| 19 concepts_search can seed memory | TRUE | `concepts_worker.rs:1379` `MemIndex::seed`; demo has no entries, so T3 builds its own store (T3 amended) |
| 20 no snapshot moves | TRUE | `from_demo` starts with no memory entries; no `.snap` holds `searchable` or the left-out line |
| 21 no "zeta" | TRUE | no htui-agent edit; the sweep covers all `crates/` (S12 added) |

Claims for the fact-check step:
1. `memory_entry.project_id` is `NOT NULL REFERENCES project(id) ON DELETE CASCADE`, and no global scope row
   exists in any migration up to `0060` (so no global entry can exist; PRD D1).
2. A memory entry can belong to a workspace's scope row today: `write_run_memory` or `create_memory_entry` does
   not refuse a project whose `owner_workspace_id` is set (the scope-row case of T1's conformance test and
   T3's test 1 rely on it).
3. `PgStore`'s `IndexSource::index_scopes` puts each workspace's scope row in its scope, as `MemStore`'s does
   through `workspace_search_scope`.
4. `ReadStore::memory_entries(project, Some(vec![Active]))` answers `Some` on MemStore and PgStore.
5. Every memory write that changes state, text, suspicion or trust moves `memory_entry.updated_at`, and only
   counter-only updates leave it (0033's `WHEN` clause, 0046's note). Do MOD-166's `flag_memory_suspect`,
   `auto_retire_memory` and `reconfirm_memory_entry` all move it?
6. `idx_memory_entry_updated_at (project_id, updated_at)` exists (0022).
7. `INDEX_CHANGES_CASES` has 13 entries today, pinned in `crates/htui-core/tests/it/mem_store.rs` and
   `crates/htui-store/tests/it/pg_conformance.rs`. Does `case_names_are_unique` pin a total?
8. Every `ProjectChanges { … }` literal outside `vector_sync.rs` ends in `..Default::default()` or is listed in
   T1's files.
9. The exhaustive matches on `PointType` outside `vector.rs` are exactly `Corpus::point_counts`,
   `concepts::place_word` and `mcp_search::point_type` / `concept_hit`. On `Owner`: `Held::of`,
   `concepts_search::target`, `mcp_search::plain_owner`. On `HitAbout`: `place_word`, `target`, `HitDoc::from`,
   `concept_hit`. On `Subject`: none outside `vector.rs`. And `htui-bench/src/types.rs` builds `Hit` without
   matching.
10. An older htui drops a point of an unknown `type`: `PointType::parse` answers `None`, and `hit` /
    `indexed_point` use `?` on it (S8).
11. `about_of` reads `item_id` before matching on the type (`vector.rs` ~L985), so it must be restructured for
    memory.
12. `Hit.state` is parsed from the `state` payload key as a `RequirementState`, and `RequirementState` has an
    `active` variant (so memory uses `memory_state`, S1).
13. Qdrant's dense arm over a `Distance::Cosine` vector scores raw cosine similarity. This is M2's premise, and
    M1 changes nothing that depends on it.
14. `graph::resolve_with` holds the `app` settings map where it calls `frozen_memory`, as it does for
    `frozen_capture`.
15. `SnapshotMemory` literals are exactly: `model/memory.rs` test, `model/run.rs` test, `prompt/fixtures.rs`,
    `prompt/memory.rs` `select`, and the `graph.rs` test near L9376.
16. `preview::build` can read the app settings through its backend.
17. The tool-list snapshot
    `it__tools_search__a_fresh_chat_scope_sees_box_profile_and_search_concepts.snap` is the only snapshot
    holding `search_concepts`' description and `types` enum.
18. The task file sets are independent: T3, T4 and T5 share no file; T2's only edits in `vector_sync.rs` and
    `mcp_search.rs` are single arms that T3 and T4 then own.
19. `concepts_search.rs` (htui `it`) can seed a memory entry in its MemStore and index it through its
    `MemIndex` with `Indexer::sync`.
20. No existing TUI, CLI or prompt snapshot seeds memory points or a `searchable` snapshot, so none moves.
21. The literal "zeta" appears in no planned htui-agent edit (none is planned).
