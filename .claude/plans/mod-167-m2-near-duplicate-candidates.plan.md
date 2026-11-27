# Plan: MOD-167 M2 - Near-duplicate candidates

**Source PRD**: `.claude/prds/mod-167-memory-in-qdrant.prd.md`
**Selected Milestone**: 2 - Near-duplicate candidates
**Status**: complete (d5c3de5f8..04543f5cc, 2026-11-27; review fix round F1 applied)
**Complexity**: Large (five tasks over htui-core, htui-store, htui; one migration, `0061`, not mirrored)

## Summary
The lease holder's index job checks each memory entry version it holds a point for: a raw-cosine
`VectorStore` query (the dense arm alone, by the entry's own point, over the memory points of the
collection's projects, the entry left out) finds its top 5 nearest entries. The job records them with their
raw cosine and the embedder's identity in a new Postgres table, `memory_neighbour_check`, keyed by entry,
version and collection. The table is not mirrored and its rows go with the entry. The Memory pane's detail
view ("why is this here", MOD-166 M3) gains a "nearest entries" section: the union across collections of the
current version's checks, each neighbour's subject, state and raw cosine, labelled as candidates for a
person to judge. Nothing reads a score to write state (PRD D3). No run waits on Qdrant: only `Indexer`,
under the lease, queries or records (D6).

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| Narrow store trait | `crates/htui-core/src/store/index_changes.rs` `IndexChangesStore` | A trait beside `WriteStore`, `fn … -> impl Future<Output = Result<T>> + Send`, implemented by `MemStore` (`store/mem.rs` + a `mem/` child), `PgStore` (a `pg/` child file) and `Backend` (forwards; `Offline` answers `orchestration_offline()`) |
| Conformance list | `crates/htui-core/src/store/conformance.rs` `INDEX_CHANGES_CASES`, `run_index_changes_case`, `run_all_index_changes`, `run_index_changes_case_accepts_every_name`, `case_names_are_unique` | Its own list, a boxed `match` dispatcher, a fresh store per case, the count pinned in `mem_store.rs` and `pg_conformance.rs` |
| Cases go with the project | `crates/htui-core/src/store/conformance/memory_entries.rs` `project_delete_counts_memory`; `store/mem/reach.rs` `State::remove_project` | `store.delete_project(ids::PROJECT_HTUI)`; MemStore retains the map by the gone entry set |
| Migration | `crates/htui-store/migrations/0038_indexer_lease.sql` (collection CHECK, "not mirrored" header), `0022_memory.sql` (`ON DELETE CASCADE` to `memory_entry`, comments pinned verbatim) | Header comment with item, plan refs and the mirror note; `COMMENT ON` texts pinned by `tests/it/migrations.rs` constants |
| Query request shape | `crates/htui-store/src/vector.rs` `search_request`, `SearchArms::Dense`; tests `dense_request_queries_the_dense_vector_alone` | A pure `fn … -> Option<QueryPoints>` unit-tested for its shape; the async method only sends it |
| Point id | `vector.rs` `memory_point_id` | Never the raw entry UUID |
| Index pass phases | `vector_sync.rs` `Indexer::sync` (rows loop, then transcripts loop) | A later phase over what the rows loop indexed; an abandon returns before it |
| Errors | `vector.rs` `qdrant`, `backend`; `pg` `map_sqlx` | Qdrant failures are `StoreError::Backend`; Postgres through `map_sqlx`; a refusal is `StoreError::Constraint` |
| Detail section | `crates/htui/src/ui/tabs/settings/memory_detail.rs` `detail_lines` "shown in" | `heading`, then `pending(read)` before an answer, `none()` for empty, one `line` per row |
| Tests | `vector_sync.rs` `sync_changes_indexes_amends_and_retires_memory_entries`; `qdrant_live.rs` `an_active_memory_entry_is_found_and_leaves_with_its_retire`; `settings_memory.rs` `enter_opens_the_detail_and_reads_it` | MemStore + `MemVectorStore` unit tests; one live case holding `testkit::qdrant_turn()` (its collection from `testkit::qdrant_connect_to`); insta snapshot of the detail |

## Shared decisions
- **S1 Table** (T2 writes it, every task reads it). `memory_neighbour_check`:
  - `entry_id UUID NOT NULL REFERENCES memory_entry(id) ON DELETE CASCADE`;
  - `version INTEGER NOT NULL`;
  - `collection TEXT NOT NULL`, with `0038`'s CHECK shape `^htui_(global|ws_[0-9a-f]{32})$`;
  - `embedder JSONB NOT NULL`, the `EmbedderIdentity` as `serde_json` writes it;
  - `neighbours JSONB NOT NULL CHECK (jsonb_typeof(neighbours) = 'array')`, an array of
    `{"entry": "<uuid>", "cosine": <number>}`, highest cosine first;
  - `checked_at TIMESTAMPTZ NOT NULL DEFAULT now()`;
  - `PRIMARY KEY (entry_id, version, collection)`.

  Neighbour ids carry no foreign key: a gone neighbour is left out when read (S8). Not mirrored, no cache
  migration (PRD D5). No `DeleteReach` field: the rows are derived data that go with their entry.
- **S2 History and re-check**. A check is recorded per `(entry, version, collection)`, and an older
  version's row stays (MOD-169 reads the history). Recording the same key again replaces the row
  (`ON CONFLICT … DO UPDATE`, `checked_at = now()`). A check counts as done only for the embedder it was
  made with: after a collection is rebuilt under another model, the next pass checks again and replaces.
- **S3 Writers**. Only `Indexer::sync` and `Indexer::sync_changes` query and record, so only a lease
  holder: the index job, `Ctrl+R`, `--index-items`. Nothing in `htui-orch`, capture or re-validation is
  touched (`R-NF-2`, D6). No code path reads `cosine` to write an entry's state, kind or text (D3,
  `R-ENT-13`, `R-STO-8`).
- **S4 What is checked**. These are the entries whose point holds their current version once the rows
  half is done: built in this pass (`memory_point` answered `Some`), or in step by `version` and still
  indexable (not `refused`). One is checked when no check of that `(entry, version)` exists for this
  collection and embedder.
  - The full reconcile covers every active entry of the scope, so entries indexed by M1 before this
    milestone are checked at the first reconcile after the upgrade.
  - The incremental pass covers the listed entries.
  - The check runs after every project's rows (a refill finds complete neighbourhoods), before the
    transcripts loop, and never after an abandon.
- **S5 Query**. The query is by the entry's own point (`Query::new_nearest(VectorInput::new_id(memory_point_id(entry).to_string()))`,
  `using(DENSE)`), scored by Qdrant's `Distance::Cosine`, with no prefetch, fusion or sparse arm.
  - Point ids go as strings: qdrant-client's `uuid` feature is off here (the workspace dependency takes
    default features only), so there is no `From<Uuid> for PointId`; `upsert` sends `point.id().to_string()`
    the same way (fact-check claim 1).
  - Filter `must`: `type = memory`, `project_id ∈ projects`. `must_not`:
    `Condition::has_id([memory_point_id(entry).to_string()])`. Qdrant leaves the query point out of a
    by-id query by itself (verified on the sandbox's 1.19.1), so the `must_not` is a second guard.
  - `limit = MEMORY_NEIGHBOURS = 5` (`vector_sync.rs`, a `pub const` MOD-169 tunes), with no score floor
    (D4).
  - `projects` is the pass's `scope.project_ids`: the workspace's scope row and members.
- **S6 Collection key**: `IndexedCollection::Workspace(scope.workspace_id)`, derived inside `Indexer`.
  Every production caller opens exactly that collection for that scope (fact-check claim 9). The global
  collection is MOD-168's (PRD D1).
- **S7 Embedder identity**: `VectorStore::embedder(&self) -> EmbedderIdentity`. `QdrantStore` answers
  `self.embedder.identity()`. `MemVectorStore` answers a fixed `EmbedderIdentity { model: "mem-terms",
  revision: "", onnx_sha256: "", dim: 0, pooling: "none", normalisation: "l2" }`. The indexer stores
  `serde_json::to_value(identity)`, mapping a serde failure to `StoreError::Backend`.
- **S8 Read for the pane**: `memory_neighbours(entry) -> Option<Vec<MemoryNeighbour>>`.
  - `None`: the entry is unknown, or no collection has checked its current `version`.
  - `Some(rows)`: the union of the current version's checks across collections, one row per neighbour
    still present, with its highest cosine, its current subject and state, ordered by cosine descending
    then id. A neighbour whose row is gone is left out.
  - `Some(vec![])`: checked, and nothing was near.
- **S9 Errors**. A failed neighbour query or record fails the pass, as a failed upsert does: no row is
  written for that entry, and the next pass (or reconcile) checks it again, since S4 looks for a missing
  check. `record_memory_neighbours` of an entry that is gone records nothing and answers `Ok(())`. A
  check whose cosine is not finite is refused as `StoreError::Constraint`.
- **S10 Pane text** (T5): the section `nearest entries` sits after `freshness`. Its first line, dim, is
  `NEAREST_LABEL = "candidates for a person to judge, by raw cosine; nothing acts on them"`. Then:
  - `None`: `not checked yet` (dim);
  - empty: `none`;
  - a row: `0.912 · <subject> · <state>` (cosine to three decimals).
- **S11 Offline**: `Backend::Offline` answers `orchestration_offline()` for all three methods, as for
  `IndexChangesStore`; the detail read is already refused offline before it is sent.
- **S12 Migration number** `0061`. If another branch lands an `0061` first, renumber at collect and move
  T2's pins again.
- **S13 Forbidden literal**: no `.rs`/`.json` under `crates/` may contain the lowercase literal "zeta"
  (`htui-agent/tests/extensibility.rs`).

## Files to Change
| File | Action | Why |
|---|---|---|
| `crates/htui-core/src/model/memory_neighbour.rs`, `model/mod.rs` | CREATE / UPDATE | `MemoryNeighbourCheck`, `MemoryNeighbourScore`, `MemoryNeighbour` (T1) |
| `crates/htui-core/src/store/memory_neighbours.rs`, `store/mod.rs` | CREATE / UPDATE | `MemoryNeighbourStore` (T1) |
| `crates/htui-core/src/store/mem.rs`, `mem/handle.rs`, `mem/memory_neighbours.rs`, `mem/reach.rs`, `mem/tests/delete_project.rs` | UPDATE / CREATE | MemStore impl, the map goes with the project (T1) |
| `crates/htui-core/src/store/conformance.rs`, `conformance/memory_neighbours.rs`, `crates/htui-core/tests/it/mem_store.rs` | UPDATE / CREATE | `MEMORY_NEIGHBOUR_CASES` (T1) |
| `crates/htui-store/migrations/0061_memory_neighbours.sql` | CREATE | The table (T2) |
| `crates/htui-store/src/pg/memory_neighbours.rs`, `pg/mod.rs`, `crates/htui-store/.sqlx/*` | CREATE / UPDATE | PgStore impl and offline query data (T2) |
| `crates/htui-store/src/backend.rs` | UPDATE | Backend forwards (T2) |
| `crates/htui-store/tests/it/migrations.rs`, `connect.rs`, `pg_conformance.rs` | UPDATE | Count pins, comment pins, the PG conformance loop (T2) |
| `crates/htui-store/src/vector.rs` | UPDATE | `Neighbour`, `VectorStore::embedder`, `VectorStore::memory_neighbours`, both impls (T3) |
| `crates/htui-store/src/vector_sync.rs` | UPDATE | Test `Counting` delegation (T3); the check phase and its tests (T4) |
| `crates/htui/src/concepts.rs` | UPDATE | Test `Counting` delegation (T3); `IndexSource` and `index_under_leases` bounds (T4) |
| `crates/htui-store/tests/it/qdrant_live.rs` | UPDATE | Live query case (T3); live check case (T4) |
| `docs/htui-worker.md` | UPDATE | The index section names the neighbour check (T4) |
| `crates/htui/src/memory.rs`, `crates/htui/src/ui/tabs/settings/memory_detail.rs`, `crates/htui/tests/it/settings_memory.rs`, `crates/htui/tests/it/snapshots/it__settings_memory__detail_run.snap` | UPDATE | The detail's nearest entries (T5) |

## Tasks

Order and lanes:
- **T1** (htui-core) and **T3** (vector store) start together; they share no file.
- **T2** (Postgres, Backend) follows T1.
- Once T1-T3 are in, **T4** (indexer) and **T5** (pane) run in parallel; they share no file.

T3 and T4 share `vector_sync.rs`, `concepts.rs` and `qdrant_live.rs`, so T4 depends on T3.

### T1: `MemoryNeighbourStore`, its model and MemStore
- **Depends on**: none
- **Files**: `crates/htui-core/src/model/memory_neighbour.rs`, `crates/htui-core/src/model/mod.rs`,
  `crates/htui-core/src/store/memory_neighbours.rs`, `crates/htui-core/src/store/mod.rs`,
  `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/mem/handle.rs`,
  `crates/htui-core/src/store/mem/memory_neighbours.rs`, `crates/htui-core/src/store/mem/reach.rs`,
  `crates/htui-core/src/store/mem/tests/delete_project.rs`, `crates/htui-core/src/store/conformance.rs`,
  `crates/htui-core/src/store/conformance/memory_neighbours.rs`, `crates/htui-core/tests/it/mem_store.rs`
- **Check**: `cargo test -p htui-core --all-features --lib -- store::conformance:: store::mem::`,
  `cargo test -p htui-core --all-features --test it mem_store::`,
  `cargo clippy -p htui-core --all-features -- -D warnings`, `cargo clippy -p htui-core -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action**:
  - **Model** (`model/memory_neighbour.rs`, re-exported from `model/mod.rs` beside the memory types):
    - `MemoryNeighbourScore { entry: MemoryEntryId, cosine: f32 }`: `Serialize`/`Deserialize` with exactly
      the keys `entry` and `cosine` (S1's JSON); `Debug, Clone, Copy, PartialEq`.
    - `MemoryNeighbourCheck { entry: MemoryEntryId, version: i32, collection: IndexedCollection, embedder:
      serde_json::Value, neighbours: Vec<MemoryNeighbourScore> }` (`Debug, Clone, PartialEq`).
    - `MemoryNeighbour { entry: MemoryEntryId, subject: String, state: MemoryState, cosine: f32 }`.
    - Module doc: S2, S3 and D3 ("a candidate for a person to judge; nothing acts on it").
  - **Trait** (`store/memory_neighbours.rs`, exported from `store/mod.rs` as `IndexChangesStore` is),
    `pub trait MemoryNeighbourStore: Send + Sync`, each method `fn … -> impl Future<Output = Result<T>> +
    Send`:
    - `memory_neighbour_checks(&self, collection: &IndexedCollection, embedder: &serde_json::Value,
      entries: &[MemoryEntryId]) -> BTreeSet<(MemoryEntryId, i32)>`: the `(entry, version)` pairs among
      `entries` checked in `collection` with exactly `embedder` (S2). Empty `entries` answer empty.
    - `record_memory_neighbours(&self, check: &MemoryNeighbourCheck) -> ()`: records or replaces (S2). An
      unknown entry records nothing (S9). A non-finite cosine is refused (`StoreError::Constraint`).
    - `memory_neighbours(&self, entry: MemoryEntryId) -> Option<Vec<MemoryNeighbour>>`: S8.
    - Module doc in `index_changes.rs`'s style: two implementors plus `Backend`, not mirrored, the lease
      holder writes (S3).
  - **MemStore**:
    - a `State` field `memory_neighbour_checks: BTreeMap<(MemoryEntryId, i32, String),
      (serde_json::Value, Vec<MemoryNeighbourScore>)>` (`mem.rs`), keyed by `IndexedCollection::name()`
      as `State.indexer_leases: HashMap<String, MemIndexerLease>` is (`IndexedCollection` derives no
      `Ord`, so it cannot sit in a `BTreeMap` key; found at the fact-check), initialised in `from_demo`
      (`mem/handle.rs`, the one place `State { .. }` is built);
    - `mod memory_neighbours;` in `mem.rs`, with the `State` helpers and `impl MemoryNeighbourStore for
      MemStore` in `mem/memory_neighbours.rs` (`self.read`/`self.write`, as `IndexChangesStore`'s impl);
    - `State::remove_project` retains the map by `gone.memory_entries` (the `ON DELETE CASCADE`).
- **Tests first**:
  - Conformance list `MEMORY_NEIGHBOUR_CASES` (doc: "an eighth list … `MemoryNeighbourStore`, a narrow
    trait only `MemStore` and `PgStore` implement"), with `run_memory_neighbour_case` (boxed arms),
    `run_all_memory_neighbours`, a `run_memory_neighbour_case_accepts_every_name` guard, and the list
    chained into `case_names_are_unique` ("eight lists"). Cases in `conformance/memory_neighbours.rs`
    (`mod memory_neighbours; use memory_neighbours::*;`), bound `S: WriteStore + MemoryNeighbourStore`,
    entries made with `create_memory_entry` in `ids::PROJECT_HTUI` / `PROJECT_AGY`:
    1. `memory_neighbours_of_an_unchecked_or_unknown_entry_answer_none`.
    2. `a_recorded_check_counts_for_its_collection_and_embedder_only`: checks of another collection or
       another embedder answer empty; empty `entries` answer empty.
    3. `recording_a_check_again_replaces_it`.
    4. `memory_neighbours_union_the_current_versions_checks_across_collections`: an amended entry (v2)
       with a v1 check (ignored) and v2 checks in two collections sharing one neighbour (highest cosine
       kept); a retired neighbour is listed with state `retired`; cosine descending.
    5. `a_check_finding_nothing_answers_an_empty_list`.
    6. `a_check_of_an_unknown_entry_records_nothing`.
    7. `a_non_finite_cosine_is_refused` (NaN and infinity; nothing recorded).
    8. `checks_and_neighbours_go_with_their_entrys_project`: after `delete_project(PROJECT_HTUI)`, the
       HTUI entry's checks answer empty and an AGY entry's list drops its HTUI neighbour.
  - Doc-comment scanner (fact-check claim 8): `every_cross_referenced_test_name_exists` reads
    `conformance.rs`, everything under `conformance/`, `mem.rs` and everything under `mem/`. In their doc
    comments a backticked snake_case token with four or more underscores must be a fn defined in those
    files, and a backticked `<file>.rs::<name>` may name only `conformance`, `mem`, `pg_criteria` or
    `box_identity`. So the new docs never backtick a Postgres test (`pg_store_memory_neighbour_conformance`
    is in `htui-store`): name it in words. A new case file needs no table entry.
  - `mem_store.rs`: `mem_store_memory_neighbour_conformance` runs `run_all_memory_neighbours`, and
    `demo_store_loads_the_fixture` pins `MEMORY_NEIGHBOUR_CASES.len() == 8` ("MOD-167 M2's eight
    neighbour-check cases").
  - `mem/tests/delete_project.rs` `delete_project_leaves_no_row_in_any_map`: the new map empties too.

```context
crates/htui-core/src/store/index_changes.rs
crates/htui-core/src/store/mod.rs :: L1-60
crates/htui-core/src/model/mod.rs :: L195-230
crates/htui-core/src/model/indexer.rs :: IndexedCollection
crates/htui-core/src/model/memory.rs :: MemoryEntry, L85-115
crates/htui-core/src/store/mem.rs :: L225-240, L545-570, L1165-1210
crates/htui-core/src/store/mem/handle.rs :: L120-140
crates/htui-core/src/store/mem/reach.rs :: L740-790
crates/htui-core/src/store/mem/tests/delete_project.rs :: L185-200, L485-510
crates/htui-core/src/store/conformance.rs :: L1140-1255, case_names_are_unique, run_index_changes_case_accepts_every_name, L1640-1687
crates/htui-core/src/store/conformance/memory_entries.rs :: project_delete_counts_memory
crates/htui-core/tests/it/mem_store.rs :: L40-60, demo_store_loads_the_fixture
```

### T2: Migration `0061`, PgStore and Backend
- **Depends on**: T1
- **Files**: `crates/htui-store/migrations/0061_memory_neighbours.sql`,
  `crates/htui-store/src/pg/memory_neighbours.rs`, `crates/htui-store/src/pg/mod.rs`,
  `crates/htui-store/src/backend.rs`, `crates/htui-store/.sqlx/` (the new queries' entries),
  `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/connect.rs`,
  `crates/htui-store/tests/it/pg_conformance.rs`
- **Check**: `cargo test -p htui-store --all-features --test it -- migrations:: connect:: pg_conformance::pg_store_memory_neighbour_conformance`,
  `cargo test -p htui-store --all-features --lib -- backend::`,
  `cargo sqlx prepare --check -- --all-targets --all-features` (from `crates/htui-store`, `DATABASE_URL`
  at a migrated scratch database: `docs/hr-sandbox.md` "Changing SQL queries in a run"),
  `cargo clippy -p htui-store --all-features -- -D warnings`, `cargo clippy -p htui-store -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action**:
  - **`0061_memory_neighbours.sql`**, S1:
    - Header: MOD-167 M2, forward-only (`R-STO-5`), depends on `0022` (`memory_entry`) and `0038`'s
      collection shape. Not mirrored (D5): the cache has no table, `MIRRORED_TABLES` is unchanged, there is
      no cache migration, and `cache_meta.schema_version` moves to 61 through `PgStore::schema_version()`,
      so each box rebuilds its mirror once. A headless worker never migrates.
    - `COMMENT ON TABLE` and `COMMENT ON COLUMN` for `embedder` and `neighbours` (`R-STO-8`: candidates,
      nothing acts on them), pinned below.
  - **`pg/memory_neighbours.rs`** (`mod memory_neighbours;` in `pg/mod.rs`), `impl MemoryNeighbourStore
    for PgStore` with `sqlx::query!` macros:
    - **checks**: `entry_id = ANY($3)`, `collection = $1`, `embedder = $2`.
    - **record**:
      - `INSERT … SELECT … WHERE EXISTS (SELECT 1 FROM memory_entry WHERE id = $1) ON CONFLICT
        (entry_id, version, collection) DO UPDATE SET embedder, neighbours, checked_at = now()`;
      - map a `23503` race (the entry deleted in between) to `Ok(())`;
      - refuse a non-finite cosine before sending.
    - **read** (S8):
      - one statement or two: the entry's current `version`, then `jsonb_to_recordset(neighbours) AS
        n(entry uuid, cosine real)` over that version's checks, joined to `memory_entry` for the subject
        and state, `max(cosine)` per neighbour, ordered `cosine DESC, id`;
      - `None` when the entry or a current-version check is missing.
  - **`.sqlx`**: run `cargo sqlx prepare -- --all-targets --all-features` against a scratch database
    migrated through `0061`, and commit the new entries.
  - **`backend.rs`**: `impl MemoryNeighbourStore for Backend`. `Memory` and `Online { pg }` forward;
    `Offline` answers `orchestration_offline()` (S11). The doc mirrors `IndexChangesStore for Backend`'s.
  - **Pins that move with a 61st migration** (each message names "sixty-one … through MOD-167 M2's
    0061_memory_neighbours.sql"):
    - `tests/it/connect.rs`: `Pending(60)` and its message (L140-141); `pending, 60` and its message
      (L155-157); `Pending(60)` and its message (L241-243).
    - `tests/it/migrations.rs`:
      - `TABLES` gains `memory_neighbour_check` after `status_request` (L151-152) with a
        `// 0061_memory_neighbours.sql (MOD-167 M2)` comment, and its doc (L24-48, `The 75 tables` at
        L25) says 76;
      - the applied list gains `61` (it ends `59, 60` at L176), and its message (L178-205) ends with
        MOD-167 M2's `0061_memory_neighbours.sql`;
      - `TABLES.len()` goes 75 → 76 (L222-223), and both messages name the new table (L224-247 and
        `TABLES.len() + 1`, L251-277, whose message says `the 75 tables`);
      - `Pending(60)` and its message (L4875-4876); `Pending(60)` (L4976-4977) and `MigrationsPending(60)`
        twice (L4985-4986, L5008-5009); `count(_sqlx_migrations)` `60` (L5160, message L5161);
      - comment pins `MOD167_COLUMN_COMMENTS` (`embedder`, `neighbours`) and `MOD167_TABLE_COMMENTS:
        [(&str, &str); 1]`, in the `MOD163_*` style (`MOD163_TABLE_COMMENTS` is `[(&str, &str); 2]`,
        L1136). They are chained into `the_ana_column_comments_are_present_and_verbatim`: its three
        column chains (L1827, L1921, L1956, each followed by its `MOD166_*` chains: put the new one
        last) and its table-comment list (L1877).
    - No other test pins the count or names `0060_repo_kinds.sql` as the last (`read_only_pg.rs` reads
      `embedded_migrations()`; no `cache.rs` or `htui` test pins 60), and `cache_meta.schema_version` is
      `PgStore::schema_version()`, the highest migration version, so it needs no edit (claim 3).
    - `pg_criteria.rs` `every_cascade_table_loses_exactly_what_the_report_names` is not touched: it counts
      only its listed tables (fact-check claim 4).
- **Tests first**:
  - `pg_conformance.rs`: `pg_store_memory_neighbour_conformance`, one `demo_db` per case, boxed, pinning
    `MEMORY_NEIGHBOUR_CASES.len() == 8` "as `mem_store.rs` pins them", in `pg_store_index_changes_conformance`'s
    shape.
  - `migrations.rs`: a case on a v61 schema. The CHECK refuses a collection `htui_concepts_v2`, a
    non-array `neighbours` is refused, and deleting the entry deletes its checks.
  - `backend.rs`: `the_neighbour_checks_forward_in_memory_and_are_refused_offline`, as
    `the_change_read_forwards_in_memory_and_is_refused_offline`.

```context
crates/htui-store/migrations/0022_memory.sql
crates/htui-store/migrations/0038_indexer_lease.sql :: L1-45
crates/htui-store/src/pg/index_changes.rs :: L1-60
crates/htui-store/src/pg/mod.rs :: L1-40
crates/htui-store/src/backend.rs :: L1180-1250, the_change_read_forwards_in_memory_and_is_refused_offline
crates/htui-store/tests/it/connect.rs :: L130-160, L230-250
crates/htui-store/tests/it/migrations.rs :: L20-270, L1130-1150, L1810-1990, L4860-4880, L4965-5015, L5150-5165
crates/htui-store/tests/it/pg_conformance.rs :: L305-335
crates/htui-core/src/store/memory_neighbours.rs
docs/hr-sandbox.md :: L328-345
```

### T3: The raw-cosine neighbour query
- **Depends on**: none
- **Files**: `crates/htui-store/src/vector.rs`, `crates/htui-store/src/vector_sync.rs` (only the test
  `Counting`'s two delegating methods), `crates/htui/src/concepts.rs` (only the test `Counting`'s two
  delegating methods), `crates/htui-store/tests/it/qdrant_live.rs`
- **Check**: `cargo test -p htui-store --all-features --lib -- vector::`,
  `cargo test -p htui-store --all-features --test it qdrant_live::memory_neighbours_` (live Qdrant, tmpfs
  in the sandbox), `cargo test -p htui --features testkit --lib -- concepts::`,
  `cargo clippy -p htui-store -p htui --all-features -- -D warnings`,
  `cargo clippy -p htui-store -p htui -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action** (S5, S7):
  - **`Neighbour { entry: MemoryEntryId, project_id: ProjectId, cosine: f32 }`** (`Debug, Clone,
    PartialEq`), with the doc "raw cosine to the asked entry's point, comparable across searches of one
    embedder, unlike `Hit::score`".
  - **`VectorStore`**, two required methods:
    - `fn embedder(&self) -> EmbedderIdentity`;
    - `async fn memory_neighbours(&self, entry: MemoryEntryId, projects: &[ProjectId], limit: u64) ->
      Result<Vec<Neighbour>, StoreError>`. Highest cosine first. Empty for empty `projects` or `limit 0`.
      The entry's own point is never listed.
    - The trait doc names the indexer as the only caller (S3).
  - **`neighbour_request(collection, entry, projects, limit) -> Option<QueryPoints>`**, pure, beside
    `search_request`: S5's query, filter and limit, `with_payload(true)`; `None` for empty `projects` or
    `limit 0`.
  - **`QdrantStore`**:
    - `embedder` answers `self.embedder.identity()`;
    - `memory_neighbours` sends `neighbour_request` and maps each scored point through `hit(&payload,
      score)`, keeping `Owner::Memory(id)` as `Neighbour { entry: id, project_id, cosine: score }`;
    - errors as `qdrant("neighbours", e)`.
  - **`MemVectorStore`**:
    - `embedder` answers S7's fixed identity, a `pub const`/`fn` the tests name;
    - `memory_neighbours` takes the cosine of `bm25::tokenize` term-count vectors between the entry's
      point and every other memory point of `projects`, low scores included, sorted by cosine descending
      then entry id, cut to `limit`;
    - an entry with no point answers empty;
    - the doc says the score is a term-bag cosine, enough to prove scoping, order and self-exclusion, not
      relevance.
  - **Test wrappers**: the `Counting` stores in `vector_sync.rs` (~L3733) and `concepts.rs` (~L2932) forward
    both methods to `inner`. No other change in those files.
- **Tests first**:
  - `vector.rs` unit tests:
    - `neighbour_request` is a nearest query by `memory_point_id(entry)` on `DENSE`, with no prefetch, no
      fusion and no sparse arm. Its filter `must` holds type `memory` and the projects, its `must_not` the
      entry's point id. It carries the limit and payload.
    - `neighbour_request` is `None` for empty projects or limit 0.
  - `MemVectorStore`:
    - the entry is never listed;
    - item points and other projects' memory points are left out;
    - results are ordered and cut to `limit`;
    - an identical text scores 1.0 (±1e-6);
    - an entry with no point answers empty.
  - `qdrant_live.rs`, holding `testkit::qdrant_turn()`, with a `throwaway()` collection and HashEmbedder:
    - Setup: upsert memory points A and B (near-identical text), C (unrelated), an item point with A's
      text, and a memory point D in `PROJECT_AGY`.
    - `memory_neighbours_rank_by_raw_cosine_and_leave_out_the_entry`: `memory_neighbours(A,
      [PROJECT_HTUI], 5)` lists B before C, never A, the item or D. B's cosine equals the cosine of
      `HashEmbedder`'s vectors for the two texts within 1e-4, so it is raw cosine, not RRF.
    - `store.embedder() == HashEmbedder::new(DENSE_DIM).identity()`.

```context
crates/htui-store/src/vector.rs :: L560-640, L676-800, Subject, hit, search_filter, search_request, QdrantStore::search_arms, L1958-2040, L2073-2205, dense_request_queries_the_dense_vector_alone, dense_arms_without_a_vector_are_none
crates/htui-store/src/embed.rs :: L1-90
crates/htui-store/src/bm25.rs :: tokenize
crates/htui-store/src/vector_sync.rs :: L3728-3780
crates/htui/src/concepts.rs :: L2880-2990
crates/htui-store/tests/it/qdrant_live.rs :: L1-100, an_active_memory_entry_is_found_and_leaves_with_its_retire
```

### T4: The lease holder checks each entry version
- **Depends on**: T1, T2, T3
- **Files**: `crates/htui-store/src/vector_sync.rs`, `crates/htui/src/concepts.rs`,
  `crates/htui-store/tests/it/qdrant_live.rs`, `docs/htui-worker.md`
- **Check**: `cargo test -p htui-store --all-features --lib -- vector_sync::`,
  `cargo test -p htui-store --all-features --test it qdrant_live::`,
  `cargo test -p htui --features testkit --lib -- concepts::`,
  `cargo clippy -p htui-store -p htui --all-features -- -D warnings`,
  `cargo clippy -p htui-store -p htui -- -D warnings`, `bash scripts/gate.sh --only doc`
- **Action** (S3, S4, S6, S9):
  - **`pub const MEMORY_NEIGHBOURS: u64 = 5`** (D4), its doc naming MOD-169.
  - **`sync_memory` and `sync_listed_memory`** gain `indexed: &mut Vec<(MemoryEntryId, i32)>`, filled with
    S4's set: every in-step entry not `refused`, and every built entry whose point exists. On a `None`
    listing, or a gone project row, they push nothing. `sync_listed_memory` computes no `refused` set (an
    in-step listed entry still holds its point until the next full reconcile), so it pushes every in-step
    listed entry. `sync_listed_rows` (called by `sync_changes` only; it calls `sync_listed_memory`) takes
    the `indexed` vector and passes it on. `built_memory` answers points only, so each caller pairs a
    built entry with its point by `ConceptPoint::id()` against `memory_point_id(entry.id)` (claim 12).
  - **`check_memory_neighbours(read: &impl MemoryNeighbourStore, scope: &Scope, indexed: &[(MemoryEntryId,
    i32)], store: &impl VectorStore) -> Result<(), StoreError>`**:
    - Return at once on an empty `indexed`, with no read.
    - Otherwise: collection per S6, embedder per S7, one `memory_neighbour_checks` read, then for each
      unchecked pair one `store.memory_neighbours(id, &scope.project_ids, MEMORY_NEIGHBOURS)` and one
      `record_memory_neighbours`.
  - **`Indexer::sync`**: gather `indexed` over the rows loop. Call the check after it (every project's
    rows and deletes) and before the transcripts loop. An abandon returns before it, as now.
  - **`Indexer::sync_changes`**: gather from `sync_listed_rows`' memory half over the projects, and check
    after the loop unless abandoned.
  - **Bounds**: `read: &(impl ReadStore + IndexChangesStore + MemoryNeighbourStore)` on `Indexer::sync`
    and `Indexer::sync_changes` only. No helper that receives `read` needs it (`sync_listed_rows` and
    `Doomed::delete` keep their bounds); `check_memory_neighbours` takes `&impl MemoryNeighbourStore`.
  - **`htui/src/concepts.rs`**: `IndexSource` gains the supertrait `MemoryNeighbourStore` (PgStore and
    MemStore already implement it, T1/T2), which covers `reconcile`, `incremental`, `index_beat` and
    `index_job` (all `S: IndexSource + IndexerLeaseStore`); `index_under_leases` does not use `IndexSource`
    (`S: ReadStore + IndexChangesStore + IndexerLeaseStore`), so its `S` bound gains it by name.
    `ConceptIndex::sync` implementations (`QdrantIndex::sync`, `MemIndex::sync`, `MemIndex::seed`) read
    through `Backend` (T2), so `concepts_worker.rs` is untouched.
  - **Test wrapper `Unlisted`** (`vector_sync.rs` ~L2300, L2539): forwards `MemoryNeighbourStore` to
    `inner`.
  - **Docs**:
    - the module doc gets a "neighbour checks" paragraph (S3-S5, D3); `Indexer::sync`'s and
      `sync_changes`' docs too;
    - `docs/htui-worker.md`'s index section: each active memory entry version is checked once per
      collection, with its 5 nearest entries recorded with their raw cosine for the Memory pane and
      MOD-169. The first reconcile after the upgrade checks every active entry. A check never changes an
      entry.
- **Tests first** (`vector_sync.rs`, MemStore + `MemVectorStore`; extend `Counting` with a
  neighbour-query counter):
  1. The first sync records one check per active entry of the scope at its version, keyed by
     `Workspace(scope.workspace_id)` and `MemVectorStore`'s embedder. Each lists at most 5 neighbours, never
     itself, and a scope-row entry is among a project entry's neighbours.
  2. A second sync makes no neighbour query and records nothing.
  3. An amended entry is checked again at its new version; the old version's check stays.
  4. Suspect, retired and superseded entries, and an entry whose text a credential rule refuses, are not
     checked.
  5. `sync_changes` checks a new entry in the same pass. It also checks a listed in-step entry with no
     check (an M1-era entry).
  6. A refused guard (abandon) records no check.
  7. A store whose `embedder()` differs (a `Counting` override) checks every entry again and replaces the
     rows.
  8. D3: after a sync over two near-identical entries, both keep their state, version and text.
  9. A failing neighbour query fails the pass, and the next sync records the check (S9).
  - `qdrant_live.rs` `memory_neighbour_checks_are_recorded_after_a_sync`, holding `qdrant_turn()`. Two
    near-identical entries and one unrelated are synced through `Indexer::sync` on a MemStore. Then each
    has a check whose first neighbour is its twin, whose cosine is in (0.5, 1.0001] and above the
    unrelated one's, and whose embedder is `HashEmbedder`'s.

```context
crates/htui-store/src/vector_sync.rs :: L1-110, Indexer::sync, Indexer::sync_changes, sync_listed_rows, built_memory, sync_memory, sync_listed_memory, Unlisted, L2530-2560, L3728-3790, add_memory, memory_point_of, the_first_sync_indexes_each_active_entry_once_under_its_project, sync_changes_indexes_amends_and_retires_memory_entries
crates/htui-core/src/store/memory_neighbours.rs
crates/htui-core/src/model/memory_neighbour.rs
crates/htui/src/concepts.rs :: L380-460, L536-585
crates/htui-store/tests/it/qdrant_live.rs :: an_active_memory_entry_is_found_and_leaves_with_its_retire
docs/htui-worker.md :: L725-775
```

### T5: The detail view lists the nearest entries
- **Depends on**: T1, T2
- **Files**: `crates/htui/src/memory.rs`, `crates/htui/src/ui/tabs/settings/memory_detail.rs`,
  `crates/htui/tests/it/settings_memory.rs`,
  `crates/htui/tests/it/snapshots/it__settings_memory__detail_run.snap`
- **Check**: `cargo test -p htui --features testkit --lib -- memory:: ui::tabs::settings::memory_detail::`,
  `cargo test -p htui --features testkit --test it settings_memory::` (review the moved snapshot with
  `cargo insta review`; only `it__settings_memory__detail_run.snap` may move),
  `cargo clippy -p htui --all-features -- -D warnings`, `cargo clippy -p htui -- -D warnings`,
  `bash scripts/gate.sh --only doc`
- **Action** (S8, S10, D3):
  - **`MemoryDetail.neighbours: Option<Vec<MemoryNeighbour>>`**, doc: "the current version's nearest
    entries across collections, candidates for a person to judge; `None` before any check". `serve`'s
    `StoreRequest::MemoryDetail` arm fills it with `backend.memory_neighbours(*id).await?`, after
    `write_access`, so offline it is still refused before sending. The module doc's detail paragraph
    names it.
  - **`memory_detail.rs`**:
    - after `freshness`, the `nearest entries` section per S10 (`NEAREST_LABEL`, `NOT_CHECKED = "not
      checked yet"`);
    - `pending(read)` before an answer;
    - `detail_lines`' doc (L67, "six sections, in D9's order") says seven; the module doc names no count.
    - No key, no action and no request is added: the section is read-only, and `keys.toml` is untouched.
- **Tests first**:
  - `memory.rs` unit test `detail_answers_the_nearest_entries_or_none_before_a_check`. On a MemStore, the
    detail answers `neighbours: None`. After `record_memory_neighbours` for the entry's version it answers
    the neighbour's subject, state and cosine.
  - `memory_detail.rs` unit tests on `detail_lines`:
    - `None` reads `not checked yet`;
    - `Some(vec![])` reads `none`;
    - rows read `0.912 · Shader dir · retired` in cosine order;
    - `Reading` shows `reading...` in the section.
  - `settings_memory.rs`:
    - `run_detail()` gains two neighbours, one retired;
    - `enter_opens_the_detail_and_reads_it`'s `detail_run` snapshot moves to show the section and its
      label. The snapshot is a 32-row frame with 3 spare rows above the footer, and the section adds
      5 (the blank `Sheet::heading` puts before it, the heading, the label, two rows), so the last two
      `revisions` rows fall out of the frame: expected, review the diff for that alone (claim 7);
    - a new case: a reply with `neighbours: None` shows `not checked yet`;
    - `long_detail` keeps `..run_detail()`.

```context
crates/htui/src/memory.rs :: L1-30, MemoryDetail, L385-410, detail_answers_revisions_showings_repos_and_the_item_key, seeded
crates/htui/src/ui/tabs/settings/memory_detail.rs
crates/htui/tests/it/settings_memory.rs :: run_detail, detail_reply, enter_opens_the_detail_and_reads_it, long_detail
crates/htui/tests/it/snapshots/it__settings_memory__detail_run.snap
crates/htui-core/src/model/memory_neighbour.rs
crates/htui-core/src/store/memory_neighbours.rs
```

## Validation
```bash
cargo test -p htui-core --all-features --test it mem_store::
cargo test -p htui-core --all-features --lib -- store::conformance:: store::mem::
cargo test -p htui-store --all-features --lib -- vector:: vector_sync:: backend::
cargo test -p htui-store --all-features --test it -- migrations:: connect:: pg_conformance:: qdrant_live::
cargo test -p htui --features testkit --lib -- concepts:: memory:: ui::tabs::settings::memory_detail::
cargo test -p htui --features testkit --test it settings_memory::
cargo clippy --workspace --all-features -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh --only doc
```
The full gate is the maintainer's, on the host, at merge (item runs never run it).

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| Another branch lands migration `0061` first | Medium | S12: renumber at collect; T2's pin list names every file and line to move again |
| A migration pin missed (the count lives in seven places plus `TABLES`) | Medium | T2 lists each; `migrations::` and `connect::` run in its check |
| The first reconcile after the upgrade queries Qdrant once per active entry | High (by design) | Bounded by the active entries (hundreds); it runs in the lease holder, never in a run (D6); later passes check only new versions |
| A neighbour query by id for a point that is not there fails in Qdrant (verified: `Not found: No point with id <id> found`, gRPC `NotFound`) | Low | S4 checks only entries whose point holds their version after the pass; a failure fails the pass and is retried (S9) |
| A cosine read as a verdict | Medium | S10 labels it; S3/D3: no writer reads it; T4 test 8 |
| `Scope.workspace_id` differs from the collection a caller opened | Low | Fact-check claim 9; every production caller builds `IndexedCollection::Workspace(scope.workspace_id)`. `MemIndex::seed` (tests only) takes any collection: its checks are still keyed by the scope's workspace, which only a test sees |
| Union of checks across embedders mixes cosines of two models | Low | A rebuilt collection re-checks and replaces (S2); a workspace has one collection, so mixing needs two collections on different models at once |
| `MemVectorStore`'s term-bag cosine diverges from Qdrant | Low | It proves scoping, order and self-exclusion only; the raw-cosine premise is T3's live test |

## Acceptance
- [ ] All tasks complete
- [ ] Validation passes
- [ ] Patterns mirrored, not reinvented
- [ ] One migration (`0061`, not mirrored), no `PAYLOAD_SCHEMA` bump, no key added, no state written from a score

## Verified claims
Checked on 2026-11-27 against branch `hr/MOD-167` at `cf4fde92b`, the sandbox's Postgres 18.7 (:5439) and
Qdrant 1.19.1 (REST :6333, gRPC :6334); every scratch object was deleted.

| Claim | Verdict | Evidence |
|---|---|---|
| 1. Nearest by point id, `using(DENSE)`, raw cosine; query point left out; missing id | partly → amended | `Query::new_nearest(impl Into<VectorInput>)` and `VectorInput::new_id(impl Into<PointId>)` exist in qdrant-client 1.19.0 (`builders/query.rs` L37, `builders/vector_input.rs` L6); `using(DENSE)` is what `search_request` does. Live, `POST /collections/<c>/points/query` on a scratch 4-dim cosine collection (named `dense`, `sparse`): `[3,0,0,0]` against `[3,1,0,0]` scored 0.94868326 = 3/sqrt(10), so the score is the raw cosine of the stored vectors; an orthogonal point came back at 0.0 (no floor); the query point is absent with or without `must_not has_id`, while a second point with an identical vector (type `item`) came back at 1.0; an unknown id fails with `Not found: No point with id <id> found`; no `using` on a named-vector collection fails (`Not existing vector name`). The gRPC `QueryPoints` is the same core call; the Rust client was not run. **Amended**: `From<Uuid> for PointId` sits behind qdrant-client's `uuid` feature, which is not a default and is not set on the workspace dependency (`qdrant-client = "1.19.0"`), so S5 now passes `memory_point_id(entry).to_string()` to `new_id` and `has_id`, as `upsert` does for `PointStruct::new`. The `must_not` stays as a second guard. |
| 2. `VectorStore` implementors are the four named | true | Workspace text search `VectorStore for`: `vector.rs` L1958 (`QdrantStore<E>`), L2105 (`MemVectorStore`), `vector_sync.rs` L3753 (`Counting`), `concepts.rs` L2932 (`Counting`); none in htui-bench, -mcp, -worker, -orch, -agent, -secrets. `Broken` (`vector.rs` L3674) implements `DenseEmbedder` only. |
| 3. The migration count pins | partly → amended | Pins: `connect.rs` L140-141, `pending, 60` L155 and message L156-157 (the claim's L154 is the `MigrationsPending(_, pending)` line), L241-243; `migrations.rs` applied list ends `59, 60` at L176 with its message at L178-205 (the claim's L196-206 covered the message tail only), `TABLES.len()` 75 at L222-223 and `TABLES.len() + 1` at L251 with messages to L277, L4875-4876, L4976-4977, L4985-4986, L5008-5009, `60` at L5160 and message L5161. Searches for `Pending(60)`, `MigrationsPending(`, `0060_repo_kinds`, `sixty`, `0060` and `60` over `read_only_pg.rs`, `cache.rs` and `crates/htui/tests` find no other pin (`read_only_pg.rs` L173 uses `embedded`; the `cache.rs` L5577 hit is a doc comment). `PgStore::schema_version()` is the highest migration version, so it reads 61 unaided. T2's pin list now carries the exact lines. |
| 4. `pg_criteria.rs` counts only its listed tables; `DeleteReach` needs no field | true | `every_cascade_table_loses_exactly_what_the_report_names` zips `TABLES: [&str; 33]` (L4120) with the 33 destructured `DeleteReach` fields; the new table is not in it. No test enumerates foreign keys (`delete_rule`, `confdeltype`, `referential_constraints`: no hits; the `pg_constraint` and `information_schema` uses are per-migration checks). `memory_entry.project_id` is `ON DELETE CASCADE` (`0022_memory.sql`) and no Rust code issues `DELETE FROM memory_entry`, so rows of a table cascading from `memory_entry` go with the project. |
| 5. Only `MemStore`, `PgStore`, `Backend`, `Unlisted` reach `Indexer::sync`/`sync_changes`; `IndexSource` is `PgStore` and `MemStore` only | true | `ReadStore + IndexChangesStore` implementors: `MemStore` (`mem.rs` L838, L1171), `PgStore` (`pg/read.rs` L112, `pg/index_changes.rs` L40), `Backend` (`backend.rs` L1253, L1189), `Unlisted` (`vector_sync.rs` L2345, L2539); every `late` and `unlisted` reader in the `vector_sync.rs` tests is an `Unlisted`. `IndexSource` impls: `concepts.rs` L550 (`PgStore`), L564 (`MemStore`). Production callers: `index_under_leases` L441 (PgStore from `index_items`), `reconcile` L1174 and `incremental` L1266 (`S: IndexSource`), `QdrantIndex::sync` L1121, `MemIndex::sync` L1452, `MemIndex::seed` L1385 (all `Backend`); tests use `MemStore` or `PgStore` (`qdrant_live.rs`, `qdrant_worker.rs` L547, `state_cli_pg.rs` L1385). No caller in the other crates. T4 now says `index_under_leases` has its own bound (not `IndexSource`) and names what the supertrait covers. |
| 6. `MemoryDetail` is built only in `serve`, `run_detail`, `long_detail` | true | Literals: `memory.rs` L391, `settings_memory.rs` L1648 and L2245 (`..run_detail()`). `MemoryDetail::default()` is used at `settings_memory.rs` L1738, L1801, L2200; the struct derives `Debug, Clone, Default, PartialEq` (no `Eq`), so the new `Option<Vec<MemoryNeighbour>>` with an `f32` fits and those frames will read `not checked yet`. Nothing destructures it. |
| 7. Only `it__settings_memory__detail_run.snap` renders the detail | true | `git grep "why this is here" -- '*.snap'` lists that file alone (`all`, `list`, `source` snaps lack it). Consequence added to T5: the snapshot is a 32-row frame with 3 spare rows and the section adds 5, so its last two `revisions` rows fall out of the frame. The `j`/`k` scroll test is length-independent; `VK-12` assertions match the header lines. |
| 8. `every_cross_referenced_test_name_exists` reads every `.rs` under `store/conformance/` and `store/mem/` | true | `conformance.rs` L1415: `module_text(stem)` reads `store/<stem>.rs` and every `.rs` under `store/<stem>/` recursively, for `conformance` and `mem`. The same test also checks doc-comment backticks, which T1 now records so the new docs do not trip it (no backticked Postgres test name). |
| 9. Every production call opens `Workspace(scope.workspace_id)` | true | `index_under_leases` L417, `index_beat` L829 (its `collection` feeds `reconcile` and `incremental`), `index_under_lease` (`concepts_worker.rs` L1498, feeds `QdrantIndex::sync` and `MemIndex::sync`). `MemIndex::seed` is not production (every caller is a test) and takes the collection as a parameter; the Risks row says so. |
| 10. MemStore removes memory entries only in `State::remove_project` | true | `State.memory_entries` (`mem.rs` L554) is inserted at `mem/memory.rs` L337, edited at L388 and L921, read at `index_activity.rs` L71; the only `retain` is `reach.rs` L768-769, inside `remove_project`. Found beside it: `IndexedCollection` derives no `Ord` (`Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize`), so see the extra row A1. |
| 11. An `f32` cosine round-trips through `serde_json` and `jsonb_to_recordset(..) AS n(.., cosine real)` | true | Probe on Postgres 18.7, one `SELECT`, no schema change: 149,868 `f32` values (random in [-1, 1], near 1, and random bit patterns), each sent as the shortest `f64` text of the exact value (what `to_value` of an `f32` writes) and as the shortest `f32` text (what `to_string` writes); `float4send(cosine)` equalled the source bits in all of them on both routes (0 mismatches), and parsing either text as `f64` then casting to `f32` (serde_json's read path) gave 0 failures. |
| 12. An in-step memory entry still has its point after the rows loop | true | `sync_memory` takes an in-step entry out of `held`, so its id never reaches `doomed.memory` (which holds only entries missing from the active listing); `doomed.stale` gets only the points of `refused` entries and a built entry's off-ID points (`built_memory` keeps the entry's own id); `Doomed::delete` removes `stale` plus confirmed orphans. `QdrantStore::upsert` sends `.wait(true)`, so a built point is queryable when the rows loop returns. `sync_listed_memory` has no `refused` set: T4 now says it pushes every in-step listed entry. |
| 13. `HashEmbedder` vectors are L2-normalised; near-identical texts score near 1, within [-1, 1] | true | `HashEmbedder::vector` (`embed.rs` L327-344) counts hashed words into a `dim` vector and divides by its norm when above 0; components are non-negative, so cosines fall in [0, 1]. Only a text with no alphanumeric word gives the zero vector, and a memory entry's subject and body are non-empty. `EmbedderIdentity::hash(dim)` is `{model "hash", pooling "none", normalisation "l2"}`. Qdrant returned exactly 1.0 for an identical vector in the probe; T4's `1.0001` ceiling is slack. |
| 14. The detail read is refused offline before it is sent | true | The `StoreRequest::MemoryDetail` arm of `serve` (`memory.rs` L389-407) calls `write_access(backend)?` first: `backend.writer()` is `None` offline and answers `StoreError::Unreachable(DATABASE_UNREACHABLE)` ("before anything is sent", `memory.rs` L726-730). T5 adds `backend.memory_neighbours(*id)` after it, so `Backend::Offline`'s answer never reaches the pane. |
| 15. No `.rs`/`.json` edit contains the literal "zeta" | true | The task sections prescribe no text of it; the plan names it only in S13 and in this claim, in a `.md` outside `crates/`. The amendments add none. |
| A1. T1's `BTreeMap<(MemoryEntryId, i32, IndexedCollection), ..>` compiles | false → amended | `IndexedCollection` (`model/indexer.rs` L40) derives no `Ord` or `PartialOrd`. T1 now keys by `IndexedCollection::name()` (a `String`), as `State.indexer_leases: HashMap<String, MemIndexerLease>` (`mem.rs` L572) is keyed. `MemoryEntryId` is `Ord` (used in `BTreeSet<MemoryEntryId>` and `BTreeMap<(MemoryEntryId, i32), ..>`). |
| A2. T2's comment pins: `MOD167_TABLE_COMMENT` in the `MOD163_*` style, chained at L1827, L1921, L1956, L1877 | partly → amended | The chain lines are right. The table pins are an array, `MOD163_TABLE_COMMENTS: [(&str, &str); 2]` (L1136), so T2 names `MOD167_TABLE_COMMENTS: [(&str, &str); 1]`; each column chain is followed by `MOD166_*` chains (L1832-1833, L1926-1927, L1961-1962), so the new one goes last. |
| A3. T4: `+ MemoryNeighbourStore` goes "on the helpers that pass `read` down" | partly → amended | Only `Indexer::sync` and `Indexer::sync_changes` need it; `sync_listed_rows` (`read: &impl ReadStore`) and `Doomed::delete` do not, and `check_memory_neighbours` takes `&impl MemoryNeighbourStore`. `sync_listed_rows` (called by `sync_changes` only, it calls `sync_listed_memory` at L567) must thread `indexed`; T4 says so. |
| A4. T5: "the module doc says seven sections" | false → amended | `memory_detail.rs`'s module doc names no count; "six sections, in D9's order" is `detail_lines`' doc comment (L67). T5 points at it. |
| A5. Named symbols, files and line ranges in the contexts | true | Found: `IndexChangesStore` (+ `mod index_changes;` `store/mod.rs` L13, `pub use` L53, `pg/mod.rs` L14), `INDEX_CHANGES_CASES` (L1153) with seven current lists in `case_names_are_unique`, `mem_store.rs` L204 and `pg_conformance.rs` L308-324 pins, `State.remove_project` (`reach.rs` L740-790), `delete_project_leaves_no_row_in_any_map` (L13; entry maps L176-196, asserts L485-510), `from_demo` (`handle.rs` L133, the only `State` literal), `orchestration_offline` (`backend.rs` L1093), `the_change_read_forwards_in_memory_and_is_refused_offline` (L1852), `Counting` (`vector_sync.rs` L3733), `add_memory` (L3926), `memory_point_of` (L3977), `seeded` (`memory.rs` L914), `throwaway` (`qdrant_live.rs` L66), `testkit::qdrant_turn`, `docs/hr-sandbox.md` L328-345, `docs/htui-worker.md` L720-780 (memory paragraphs L743-750, L768-770). |

File intersection (plan independence): T1 and T3 share no file (T1: `htui-core` model, store, mem, conformance, `mem_store.rs`; T3: `vector.rs`, `vector_sync.rs`, `concepts.rs`, `qdrant_live.rs`). T4 and T5 share no file (T4: `vector_sync.rs`, `concepts.rs`, `qdrant_live.rs`, `docs/htui-worker.md`; T5: `memory.rs`, `memory_detail.rs`, `settings_memory.rs`, the `detail_run` snapshot). T2 shares no file with T3 either. The designed overlaps are T3-T4 only.

Claims for the fact-check step:
1. qdrant-client 1.19 builds a nearest query by point id (`Query::new_nearest(VectorInput::new_id(..))`)
   that honours `using(DENSE)`. For `Distance::Cosine` its score is the raw cosine of the stored vectors.
   Does Qdrant leave the query point out by itself, and does it error on an id with no point?
2. Every `VectorStore` implementor is `QdrantStore`, `MemVectorStore`, `vector_sync.rs`'s test `Counting`
   and `concepts.rs`'s test `Counting`; no other crate implements it.
3. The migration count pins are exactly: `connect.rs` L140, L154-157, L241; `migrations.rs` L196-206 (the
   applied list), L220-260 (`TABLES.len()` and messages), L4875, L4976, L4985, L5008, L5161. Does any other
   test (e.g. `read_only_pg.rs`, `cache.rs`, an htui test) pin 60 or name `0060_repo_kinds.sql` as the
   last?
4. `pg_criteria.rs` `every_cascade_table_loses_exactly_what_the_report_names` only counts its listed tables,
   and `DeleteReach` needs no field for a table that cascades from `memory_entry`.
5. `Indexer::sync` / `sync_changes` are reached with `read` of type `MemStore`, `PgStore`, `Backend` or the
   test `Unlisted` only. `IndexSource` is implemented for `PgStore` and `MemStore` only.
6. `MemoryDetail` is built only in `memory.rs` `serve`, `settings_memory.rs` `run_detail` (a full literal)
   and `long_detail` (`..run_detail()`).
7. Only `it__settings_memory__detail_run.snap` renders the detail view, so it is the one snapshot that
   moves.
8. `every_cross_referenced_test_name_exists` reads every `.rs` under `src/store/conformance/` and
   `src/store/mem/`, so a new case file needs no table entry.
9. At each production call (`index_under_leases`, `reconcile`, `incremental`, `QdrantIndex::sync`,
   `MemIndex::sync`/`seed`) the collection the store was opened on is
   `IndexedCollection::Workspace(scope.workspace_id)`.
10. MemStore removes memory entries only in `State::remove_project`.
11. An `f32` cosine round-trips exactly through `serde_json` and through Postgres `jsonb_to_recordset(..)
    AS n(entry uuid, cosine real)`.
12. A memory entry in step by `version` after `Indexer::sync`'s rows loop still has its point. The
    project's delete batch removes only stale and confirmed-orphan points.
13. `HashEmbedder` vectors are L2-normalised, so the live cosine of two near-identical texts is near 1 and
    within [-1, 1].
14. The detail read is refused offline before it is sent (`write_access`), so `Backend::Offline`'s answer
    never reaches the pane.
15. No `.rs`/`.json` edit in this plan contains the literal "zeta".
