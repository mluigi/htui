# MOD-162 M2 Plan — Workspace corpus from Postgres

Origin: `.claude/prds/mod-162-retrieval-benchmark.prd.md` (Milestone 2), `docs/ANA-37.md` §5, §11, P5.
Base commit: `236314c70b01fe48284147f2b00a9163e8287996`.

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| `htui_store::vector_sync` exports `item_point`, `requirement_point`, `document_points`, `owner_document_points`, `note_points`, `transcript_points`, `workspace_search_scope` | Verified | `crates/htui-store/src/vector_sync.rs:1281,1316,1339,1361,1391,1456,1485` |
| `PgStore::connect_read_only(dsn, box_id, timeout)` and `PgStore::workspaces()` are `pub` | Verified | `crates/htui-store/src/pg/mod.rs:341`, `crates/htui-store/src/pg/read/workspaces.rs:24` |
| `MemStore` implements `ReadStore` and `IndexChangesStore` (`index_notes`, `index_transcripts`, `index_events`) | Verified | `crates/htui-core/src/store/mem/index_activity.rs:85,143,189` |
| `Hit` carries `owner: Owner` (`Item`, `Requirement`, `Document`, `Note`, `Step`) and `about: Option<HitAbout>` (`Transcript { seq, .. }`) | Verified | `crates/htui-store/src/vector.rs:267-276,348-360` |
| `Corpus.project` has 4 production call sites in `htui-bench` (`run.rs:678`, `corpus.rs:414,484,514`) | Verified | `grep -rn "\.project\b" crates/htui-bench/src/` |
| `htui-bench` depends on `htui-core`, `htui-store` (`local-embed`), and dev-dep `htui-store` (`test-support` -> `htui-core/demo`) | Verified | `crates/htui-bench/Cargo.toml:13-34` |
| `report::summarize` checks recall@5 with `s_a.hit5 * RECALL_DEN >= RECALL_NUM * s_a.n` | Verified | `crates/htui-bench/src/report.rs:360` |
| Task file ownership is disjoint across T1–T4 | Verified | T1: `types.rs`, `corpus.rs`, `lexical.rs`; T2: `workspace_corpus.rs`, `lib.rs`; T3: `queries.rs`, `queries/workspace-fixture.json*`; T4: `run.rs`, `main.rs`, `report.rs`, `docs/htui-bench.md` |

## Shared Decisions

- **D1 (No M1 breakage):** Keep M1's git corpus (`d15e9fea`), `queries/ana37-r2.json` (and its `.sha256`), bare `CorpusId`s, and `results.json` deserialization 100% backward-compatible.
- **D2 (Production point builders only):** Use `htui_store::vector_sync::{item_point, document_points, owner_document_points, requirement_point, note_points, transcript_points, workspace_search_scope}` directly. Never copy point-building logic.
- **D3 (Slug-qualified workspace IDs):** In a workspace corpus, IDs are project-slug qualified so colliding keys across projects (`alpha:MOD-1` vs `beta:MOD-1`) never collide:
  - Open item: `<slug>:<key>` (`DocKind::OpenItem`)
  - Closed item (decision): `<slug>:DEC:<key>` (`DocKind::Decision`)
  - Requirement: `<slug>:<key>` (`DocKind::Requirement`)
  - Owner document (latest per kind): `<slug>:DOC:<kind>` (`DocKind::OwnerDocument`)
  - Note (1-based ordinal among indexable notes of that item in `(created_at, id)` order): `<slug>:<key>#note:<n>` (`DocKind::Note`)
  - Transcript event (`step_ord` = 1-based ordinal among indexed steps of that item in `StepId` order): `<slug>:<key>#step:<phase>:<step_ord>:<seq>` (`DocKind::Transcript`)
- **D4 (`HitResolver`):** `Corpus` holds `pub resolver: HitResolver` mapping `ItemId`, `RequirementId`, `DocumentId`, `NoteId`, and `(StepId, i32)` to `CorpusId`. Empty resolver (M1) falls back to `CorpusId::of_hit` / `CorpusId::of_item` / `CorpusId::new(&req.key)`.
- **D5 (Indexable parity):** Notes and transcript events whose `note_points` / `transcript_points` return empty (blank or credential-refused by `MinimalScrubber`) are omitted from BOTH Qdrant points and lexical `CorpusDoc`s. Transcript plans keep only the highest `seq` per `(step, turn)` (matching `vector_sync::expected_keys`). Owner documents keep only the latest version per kind (matching `vector_sync::sync_owner_documents`).
- **D6 (No DSN leakage & read-only source):** `load_from_pg` connects via `PgStore::connect_read_only` and never includes the DSN or password in any error or `Debug` output.

## Tasks

### T1: Multi-project vocabulary, HitResolver, Corpus & PointCounts

- **Depends on**: none
- **Files**: `crates/htui-bench/src/types.rs`, `crates/htui-bench/src/corpus.rs`, `crates/htui-bench/src/lexical.rs`
- **Check**: `cargo test -p htui-bench --all-features --lib -- --test-threads=1`

Update the shared benchmark types and corpus structures to support multi-project workspace corpora while preserving M1 behavior:

1. `crates/htui-bench/src/types.rs`:
   - Add `DocKind::{OwnerDocument, Note, Transcript}` (keeping `#[serde(rename_all = "snake_case")]`).
   - Update `CorpusId::is_decision(&self)` so both `"DEC:..."` and `"<slug>:DEC:..."` (`self.0.starts_with(DECISION_PREFIX) || self.0.contains(":DEC:")`) return `true`.
   - Add `CorpusId` constructors:
     - `qualified(slug: &str, key: &str) -> Self` (`"{slug}:{key}"`)
     - `qualified_decision(slug: &str, key: &str) -> Self` (`"{slug}:DEC:{key}"`)
     - `owner_document(slug: &str, kind: &str) -> Self` (`"{slug}:DOC:{kind}"`)
     - `note(slug: &str, item_key: &str, ord: usize) -> Self` (`"{slug}:{item_key}#note:{ord}"`)
     - `transcript(slug: &str, item_key: &str, phase: &str, step_ord: usize, seq: i32) -> Self` (`"{slug}:{item_key}#step:{phase}:{step_ord}:{seq}"`)
     - `is_open_item_target(&self) -> bool`: returns `false` if `self.is_decision()`, contains `#note:`, contains `#step:`, contains `:DOC:`, or its bare/qualified key (`self.0.split_once(':').map_or(self.0.as_str(), |(_, k)| k)`) starts with `"R-"` or `"W-"`; otherwise `true`.
   - Add `#[derive(Debug, Clone, Default, PartialEq, Eq)] pub struct HitResolver` with public `HashMap` fields `items: HashMap<ItemId, CorpusId>`, `requirements: HashMap<RequirementId, CorpusId>`, `owner_documents: HashMap<DocumentId, CorpusId>`, `notes: HashMap<NoteId, CorpusId>`, `transcripts: HashMap<(StepId, i32), CorpusId>`, and methods:
     - `pub fn is_empty(&self) -> bool`
     - `pub fn resolve(&self, hit: &Hit) -> CorpusId`: check `hit.owner` (`Owner::Item(id)` -> `items`, `Owner::Requirement(id)` -> `requirements`, `Owner::Document(id)` -> `owner_documents`, `Owner::Note(id)` -> `notes`, `Owner::Step(step)` -> look up `(step, seq)` where `seq` comes from `hit.about` `HitAbout::Transcript { seq, .. }`), falling back to `CorpusId::of_hit(hit)`.
     - `pub fn item_id(&self, item: &Item) -> CorpusId`: `self.items.get(&item.id).cloned().unwrap_or_else(|| CorpusId::of_item(item))`.
     - `pub fn requirement_id(&self, requirement: &Requirement) -> CorpusId`: `self.requirements.get(&requirement.id).cloned().unwrap_or_else(|| CorpusId::new(requirement.key.as_str()))`.
   - Add `pub fn ranked_from_hits_with(hits: &[Hit], resolver: &HitResolver, collapse: bool, depth: usize) -> Vec<Ranked>` and delegate `ranked_from_hits` to it with `&HitResolver::default()`.

2. `crates/htui-bench/src/corpus.rs`:
   - Add `#[serde(default)] pub note: usize` and `#[serde(default)] pub transcript: usize` to `PointCounts`.
   - Replace `pub project: ProjectId` on `Corpus` with `pub projects: Vec<ProjectId>`, and add:
     - `pub owner_documents: Vec<(Project, OwnerDocument)>`
     - `pub notes: Vec<(String, ProjectId, Note)>` (where `String` is the owning item's key)
     - `pub transcripts: Vec<(String, StepTranscript, SessionEvent)>` (where `String` is the owning item's key)
     - `pub resolver: HitResolver`
   - Update `Corpus::points(&self)` to emit `owner_document_points(owner, doc)`, `note_points(key, *project, note)`, and `transcript_points(key, step, event)` after items/documents/requirements.
   - Update `Corpus::point_counts(&self)` to count `PointType::Note` into `counts.note` and `PointType::Transcript` into `counts.transcript`.
   - Update `build_from_sources` and existing `corpus.rs` tests for `projects: vec![rows.project]` and empty M2 fields.

3. `crates/htui-bench/src/lexical.rs`:
   - Add `pub fn htui_filter_with(items: &[Item], requirements: &[Requirement], resolver: &HitResolver, query: &str, limit: usize) -> Vec<Ranked>` using `resolver.item_id` and `resolver.requirement_id`, and have `htui_filter` delegate with `&HitResolver::default()`.

4. Add thorough unit tests in `types.rs`, `corpus.rs`, and `lexical.rs` for all new IDs, `HitResolver`, `PointCounts` M1 JSON compatibility, `Corpus::points()` with notes/transcripts/owner docs, and `htui_filter_with`.

```context
crates/htui-bench/src/types.rs :: CorpusId, DocKind, CorpusDoc, Ranked, ranked_from_hits
crates/htui-bench/src/corpus.rs :: Corpus, PointCounts, build_from_sources
crates/htui-bench/src/lexical.rs :: htui_filter
crates/htui-store/src/vector.rs :: Hit, Owner, HitAbout, PointType
crates/htui-store/src/vector_sync.rs :: item_point, document_points, owner_document_points, requirement_point, note_points, transcript_points
```

### T2: Workspace corpus builder from Postgres and multi-project fixture

- **Depends on**: T1
- **Files**: `crates/htui-bench/src/workspace_corpus.rs`, `crates/htui-bench/src/lib.rs`
- **Check**: `cargo test -p htui-bench --all-features --lib workspace_corpus:: -- --test-threads=1`

Create `crates/htui-bench/src/workspace_corpus.rs` and export `pub mod workspace_corpus;` in `crates/htui-bench/src/lib.rs`:

1. `pub async fn build_from_store<S: ReadStore + IndexChangesStore>(store: &S, workspace: &WorkspaceSummary) -> anyhow::Result<Corpus>`:
   - Build `Scope::from_workspace(workspace)` and call `workspace_search_scope(store, &scope).await` so a `@<slug>` scope row is included first, followed by member projects in `workspace.projects` order.
   - For each `project_id` in `scope.project_ids`:
     - Read `Project` via `store.project(project_id).await?` (if `None`, skip or bail with context). Use `project.slug` as the qualification prefix.
     - **Items & item documents**: `store.items(&one_project_scope, &ItemFilter::default()).await?`, fetch full `Item` via `store.item(s.id).await?`, and latest documents per kind via `store.documents_of_kinds(item.id, &[]).await?`. Open items use `CorpusId::qualified(&slug, &item.key)` (`DocKind::OpenItem`, text = `item_point(&item).text`); closed items (`item.resolution.is_some()`) use `CorpusId::qualified_decision(&slug, &item.key)` (`DocKind::Decision`, text = item text + concatenated latest docs bodies). Register `resolver.items.insert(item.id, id.clone())`.
     - **Requirements**: `store.requirements(project_id, &RequirementFilter::default()).await?`, `CorpusId::qualified(&slug, &req.key)` (`DocKind::Requirement`, text = `requirement_point(&req).text`), register `resolver.requirements.insert(req.id, id)`.
     - **Owner documents**: `store.owner_documents(project_id).await?`, keep only the highest `version` per `kind` (deterministic order by `kind` bytes). Build `CorpusId::owner_document(&slug, &doc.kind)` (`DocKind::OwnerDocument`, text = `format!("{} {} ({})\n\n{}", owner.slug, doc.title, doc.kind, doc.body).trim_end().to_owned()`), push `(owner.clone(), doc.clone())` to `owner_documents`, register `resolver.owner_documents.insert(doc.id, id)`.
     - **Notes**: `store.index_notes(project_id).await?` (already `(created_at, id)` ordered). Group/count per item's indexable notes (only keep notes where `!note_points(&item_key, project_id, &note).is_empty()`, matching D5!). Assign 1-based `ord` per item -> `CorpusId::note(&slug, &item_key, ord)` (`DocKind::Note`, text = joined point texts or trimmed body), push `(item_key, project_id, note)` to `notes`, register `resolver.notes.insert(note.id, id)`.
     - **Transcripts**: `store.index_transcripts(&[project_id], &BTreeMap::new()).await?`. Keep steps whose `item_id` is present; assign 1-based `step_ord` per item in `StepId` order (`index_transcripts` order). Filter each step's keys so `EventKind::Plan` keeps only the highest `seq` per `turn` (matching `vector_sync::expected_keys`). Fetch events via `store.index_events` in chunks of 256. Keep only events where `!transcript_points(&item_key, &step, &event).is_empty()` (D5). Build `CorpusId::transcript(&slug, &item_key, &step.phase, step_ord, event.seq)` (`DocKind::Transcript`), push `(item_key, step, event)` to `transcripts`, register `resolver.transcripts.insert((step.step_id, event.seq), id)`.
   - Set `corpus_ref = format!("workspace:{}", workspace.slug)`, `commit = None`, `projects = scope.project_ids`. Verify no duplicate `CorpusId`s exist in `docs`.

2. `pub async fn load_from_pg(source_dsn: &str, workspace_selector: &str) -> anyhow::Result<Corpus>`:
   - Connect via `PgStore::connect_read_only(source_dsn, None, Duration::from_secs(10)).await`, redacting `source_dsn` and any password on error (D6, never leaking credentials).
   - List `store.workspaces().await?`; match `workspace_selector` against exact `ws.slug` or parsed `WorkspaceId` UUID. On miss, error listing available slugs.
   - Call `build_from_store(&store, &ws).await`.

3. `#[cfg(test)] pub(crate) async fn seed_workspace_fixture() -> (htui_core::store::MemStore, WorkspaceSummary)`:
   - Seed from `MemStore::demo()` (or `MemStore::new()` if simpler, using `MemStore::demo()` gives a ready `app_user` + `box` + `item_kind` + `step_graph`) a deterministic workspace `platform` (with scope row `@platform`) and two member projects `alpha` and `beta`:
     - Both `alpha` and `beta` have `MOD-1` (distinct bodies, proving cross-project disambiguation) and `R-STO-1`, plus a closed `MOD-2` (`DEC:MOD-2`), a `WS-1` on `@platform`, an owner document `architecture` with v1 and v2 (only v2 indexed), person & agent notes (plus 1 blank note and 1 note containing a synthetic `sk-ant-api03-...` credential that `MinimalScrubber` rejects), and an item-run step with prompt, follow_up, assistant_text, two plans in turn 1 (only newest indexed), a `tool_call` (not indexed), plus a free-standing chat run (not indexed).

4. Unit tests on `MemStore` proving all 5 point types, cross-project disambiguation (`alpha:MOD-1` vs `beta:MOD-1`), latest-only owner doc, newest-plan-per-turn, blank/credential note exclusion, and chat-run exclusion.
5. Live Postgres test `pg_workspace_corpus_builds_all_point_types` gated on `HTUI_TEST_DATABASE_URL` (printing `skipped: HTUI_TEST_DATABASE_URL not set` and returning early when unset; using `htui_store::testkit::fresh_db()` when set).

```context
crates/htui-bench/src/lib.rs
crates/htui-store/src/vector_sync.rs :: workspace_search_scope, item_point, document_points, owner_document_points, requirement_point, note_points, transcript_points
crates/htui-store/src/pg/mod.rs :: PgStore::connect_read_only
crates/htui-store/src/pg/read/workspaces.rs :: PgStore::workspaces
crates/htui-store/src/testkit.rs :: fresh_db
crates/htui-core/src/model/hierarchy.rs :: NewWorkspace, NewProject, WorkspaceSummary, ProjectRef, WorkspaceProject
crates/htui-core/src/model/item.rs :: NewItem, ItemPatch
crates/htui-core/src/model/document.rs :: OwnerDocument, NewOwnerDocument, NewDocument
crates/htui-core/src/model/note.rs :: Note, NewNote
crates/htui-core/src/model/requirement.rs :: NewRequirementArea, NewRequirement, RequirementFilter
crates/htui-core/src/model/run.rs :: NewRun, NewRunStep, ChatRunSpec
crates/htui-core/src/model/indexer.rs :: StepTranscript, TranscriptKey
```

### T3: Workspace query set schema and frozen cross-project fixture

- **Depends on**: T1, T2
- **Files**: `crates/htui-bench/src/queries.rs`, `crates/htui-bench/queries/workspace-fixture.json`, `crates/htui-bench/queries/workspace-fixture.json.sha256`
- **Check**: `cargo test -p htui-bench --all-features --lib queries:: -- --test-threads=1`

Extend `queries.rs` for workspace query sets while keeping `ana37-r2.json` untouched:

1. `crates/htui-bench/src/queries.rs`:
   - Add `#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)] #[serde(rename_all = "snake_case")] pub enum QuerySetKind { #[default] Ana37, Workspace }` with helper `pub fn is_ana37(&self) -> bool`.
   - Add `#[serde(default, skip_serializing_if = "QuerySetKind::is_ana37")] pub kind: QuerySetKind` to `QuerySet`.
   - Update `check_shape(set: &QuerySet)`:
     - `QuerySetKind::Ana37`: preserve exact 24/20/16/12 counts, `01..=count` IDs, and bare open-item check on class `a`.
     - `QuerySetKind::Workspace`: require `!set.queries.is_empty()`; for each `QueryClass` present, require IDs numbered `01..=class_count` without gaps; class `a` requires `targets.len() == 1` and `target.is_open_item_target()`; class `b` and `c` require `!targets.is_empty()`; class `d` requires `targets.is_empty()`; `completed` allowed only on `a`/`b`; forbidden literal check unchanged.
2. Create `crates/htui-bench/queries/workspace-fixture.json` (`"set": "workspace-fixture"`, `"kind": "workspace"`, `"corpus_ref": "workspace:platform"`) with 16 queries targeting the `seed_workspace_fixture()` corpus:
   - `a01`..`a04`: cross-project duplicates (paraphrases targeting open items in `alpha` and `beta`, including both `alpha:MOD-1` and `beta:MOD-1`).
   - `b01`..`b06`: cross-project natural-language questions targeting requirements, decisions, owner documents, notes, and transcripts across `alpha`, `beta`, and `@platform`.
   - `c01`..`c04`: identifier lookups (`alpha:R-STO-1`, `beta:MOD-1`, etc.).
   - `d01`..`d02`: no-target queries.
   - Ensure no query text or target contains the forbidden literal checked by `queries::check_shape`.
3. Compute sha256 and write `crates/htui-bench/queries/workspace-fixture.json.sha256` in `<64-hex>  workspace-fixture.json\n` format.
4. Add unit tests in `queries.rs`:
   - `workspace_fixture_matches_its_sidecar_and_validates_against_seeded_corpus` (`#[tokio::test]` calling `crate::workspace_corpus::seed_workspace_fixture().await`, `build_from_store`, `load_frozen`, and `validate`).
   - Shape tests for `QuerySetKind::Workspace` (valid flexible counts, gap in numbering refused, `DEC:` / `#note:` / `R-` target in class `a` refused).

```context
crates/htui-bench/src/queries.rs :: Query, QuerySet, FrozenQueries, check_shape, load_frozen, validate
```

### T4: Runner, CLI, report, and docs

- **Depends on**: T1, T2, T3
- **Files**: `crates/htui-bench/src/run.rs`, `crates/htui-bench/src/main.rs`, `crates/htui-bench/src/report.rs`, `docs/htui-bench.md`
- **Check**: `cargo test -p htui-bench --all-features -- --test-threads=1`

Wire workspace corpora through the runner, CLI, markdown report, and docs:

1. `crates/htui-bench/src/run.rs`:
   - Add `pub enum CorpusSource { Git { repo: PathBuf, corpus_ref: String }, Workspace { source_database_url: String, workspace: String } }` with a hand-written `Debug` implementation that prints `source_database_url` as `"<redacted>"`.
   - Replace `pub repo: PathBuf` and `pub corpus_ref: String` on `RunConfig` with `pub source: CorpusSource`.
   - Update `run(config: &RunConfig)`:
     - Match on `&config.source`: `Git` calls `corpus::build(repo, corpus_ref)` and emits `ref_warning`; `Workspace` calls `workspace_corpus::load_from_pg(source_database_url, workspace).await?` and warns if `frozen.set.corpus_ref != corpus.corpus_ref`.
   - Update `search_query(corpus, text, limit)` to set `projects: corpus.projects.clone()`.
   - Update `measure` / `qdrant` / `ranked` to use `ranked_from_hits_with(hits, &corpus.resolver, collapse, RANK_DEPTH)` and `lexical::htui_filter_with(&corpus.items, &corpus.requirements, &corpus.resolver, &query.text, RANK_DEPTH)`.
   - Update `doc_counts(corpus)` to keep `open_item`, `requirement`, `decision`, `total` always present and insert `owner_document`, `note`, `transcript` when their count > 0. Update `note_corpus` to print those non-zero counts too.
   - Update `run.rs` unit tests for `CorpusSource::Git` (preserving all assertions, including `Debug` redaction of both DSNs and API key).

2. `crates/htui-bench/src/main.rs`:
   - Add to `SetArgs`:
     - `#[arg(long)] workspace: Option<String>`
     - `#[arg(long, env = "HTUI_BENCH_SOURCE_DATABASE_URL", hide_env_values = true)] source_database_url: Option<String>`
   - Make `validate` async: when `args.workspace` is `Some(ws)`, resolve source DSN (`args.source_database_url` -> `HTUI_BENCH_DATABASE_URL` -> `HTUI_TEST_DATABASE_URL`) and build via `workspace_corpus::load_from_pg(&dsn, ws).await?`.
   - In `run`: when `args.set.workspace` is `Some(ws)`, resolve source DSN (falling back to `database_url`), construct `CorpusSource::Workspace`, and default `collection` to `run::collection_name(&format!("ws_{ws}"))`.
   - Add CLI parsing tests for `--workspace` and `--source-database-url`.

3. `crates/htui-bench/src/report.rs`:
   - In `render_markdown`: compute `points_total = meta.points.item + meta.points.requirement + meta.points.document + meta.points.note + meta.points.transcript`. When `meta.points.note > 0 || meta.points.transcript > 0`, format the `points` row as `"item {}, requirement {}, document {}, note {}, transcript {} (total {points_total})"`; otherwise keep the M1 format so M1 tests pass unchanged.
   - Add a unit test verifying workspace `PointCounts` rendering in `render_markdown`.

4. `docs/htui-bench.md`:
   - Document `--workspace`, `--source-database-url`, slug-qualified workspace IDs, production `vector_sync` point builders for notes/transcripts/owner docs, `kind: "workspace"` query sets, and `queries/workspace-fixture.json`.

```context
crates/htui-bench/src/run.rs :: RunConfig, RunMeta, run, run_with, measure, search_query, qdrant, ranked, doc_counts, note_corpus
crates/htui-bench/src/main.rs :: SetArgs, RunArgs, Command, main, run, validate
crates/htui-bench/src/report.rs :: render_markdown
```
