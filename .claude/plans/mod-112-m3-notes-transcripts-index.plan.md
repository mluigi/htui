# Plan: MOD-112 M3 — Notes and transcripts in the index

**Source PRD**: `.claude/prds/mod-112-agent-context-over-mcp.prd.md`
**Selected Milestone**: 3 — Notes and transcripts in the index
**Complexity**: Medium-high (no migration; five new SQL statements and one changed, so `.sqlx` entries; payload
schema 3 → 4; four crates: htui-core, htui-store, htui, htui-bench)
**Status**: in-progress
**Run**: `/handoff-run MOD-112` in an hr sandbox (`hr/MOD-112`); CONFIRM waived by `/handoff-run`. Lane shape: one
serial lane **T1 → T2 → T3 → T4 → T5** on one tree. T1 and T2 are both foundations and touch different crates, but
they share `vector_sync.rs` (T1 its `Held::read`, T2 one test helper) and `htui-store`'s offline build (T2's new
`query!` macros fail every `htui-store` build until its `.sqlx` entries exist, MOD-159 C49), so they never run side
by side on one tree. T3 needs T1 and T2; T4 needs T2 and T3; T5 needs T1 and T3 and shares `concepts.rs` with T4.
**Start T2 only after the M2 fix round now on this checkout is committed**: T2 edits `store/conformance.rs`, which
that round has open. Verifier on T1 and T2 (foundations).

## Summary

M3 makes notes and the transcripts of item runs searchable by people. Two new point types join the workspace
collections: `note` (an `item_note` row, marked person or agent step) and `transcript` (one `session_event` of the
four indexed kinds, of a run that has an item). The store's change read learns notes by `created_at` and transcripts
by `(run_step_id, seq)` past a per-step cursor kept in process; the full reconcile rebuilds and deletes both under
the lease guard. `Ctrl+F` and `htui --search-items` show the new hits with their author, and Enter opens the note's
item or the transcript's step in the Runs sub-tab. MCP's `search_concepts` filters the new types out until M4
widens agent search. `PAYLOAD_SCHEMA` goes 3 → 4, so each collection is dropped and refilled once. No migration.

## Decisions taken in this plan

- **D1 Two point types; their own subjects and owners.** In `htui-store/src/vector.rs`:
  - `PointType::Note` (`"note"`) and `PointType::Transcript` (`"transcript"`), appended after `Requirement`.
  - `Subject::Note { id: NoteId, item: ItemId, by_step: Option<StepId>, chunk: u32 }` (`by_step` is
    `item_note.via_step_id`: `Some` = an agent step through `note_add`, `None` = a person, `R-ID-6`).
  - `Subject::Transcript { item: ItemId, run: RunId, step: StepId, phase: String, seq: i32, turn: i32,
    kind: EventKind, role: EventRole, chunk: u32 }` (`phase` is `run_step.phase_name`).
  - `Owner::Note(NoteId)` and `Owner::Step(StepId)`: a note's points belong to the note; a transcript's to its step,
    so the reconcile groups, confirms and deletes per step. `Owner::item()` stays `None` for both, so
    `rebuild_item` never dooms them and item orphans never include them.
  - Neither carries `status`, `resolution`, `state` or `version` (`Subject::status()` etc. answer `None`): a status
    filter (MCP only) and the decisions filter (`Ctrl+D`, `--decisions`) leave them out, as they leave out
    requirements and owner documents (`search_filter`: a missing key fails the match). R-STO-8's decisions are
    "items closed done/concluded/rejected and their documents", not their notes or transcripts; and carrying an
    item's status would make every status move rewrite all of its transcript points.
  - `ConceptPoint` keeps its fields (`document: None` on both; the chunk rides in the subject).
  - `Hit` gains `pub about: Option<HitAbout>` (`None` on item, document and requirement hits):
    ```rust
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub enum HitAbout {
        Note { item: ItemId, by_step: Option<StepId> },
        Transcript { item: ItemId, run: RunId, step: StepId, phase: String, seq: i32,
                     kind: EventKind, role: EventRole },
    }
    ```
    It is what the TUI needs to reveal and label a hit without a store read. `IndexedPoint` gains
    `pub seq: Option<i32>` (`Some` on transcript points; D4's plan check reads it).
- **D2 Deterministic point ids** (UUID v8 from SHA-256, as `document_point_id`, each with its own domain prefix so no
  two kinds can meet): `note_point_id(id: NoteId, chunk: u32)` over `b"htui-concepts/note\0"`, the note UUID and
  `chunk` (LE); `event_point_id(step: StepId, seq: i32, chunk: u32)` over `b"htui-concepts/event\0"`, the step
  UUID, `seq` (LE) and `chunk` (LE); `plan_point_id(step: StepId, turn: i32)` over `b"htui-concepts/plan\0"`, the
  step UUID and `turn` (LE). `ConceptPoint::id`: a `Transcript` subject whose `kind` is `Plan` takes
  `plan_point_id(step, turn)`, any other `event_point_id(step, seq, chunk)`; a `Note` takes
  `note_point_id(id, chunk)`.
- **D3 Payload, schema 4.** Common keys as today (`type`, `key` = the item's key, `project_id`, `updated_at`,
  `snippet`) plus `item_id`. Note: `note_id`, `chunk`, and `via_step_id` only when set. Transcript: `run_id`,
  `step_id`, `phase`, `seq`, `turn`, `event_kind`, `role`, `chunk`. `updated_at` is the note's `created_at` or the
  event's `at` (informational; neither is compared). No `status`, `resolution`, `kind_id`. New key constants beside
  the existing ones. No new payload index (`ensure_collection`'s five already serve `type` and `project_id`
  filters). `PAYLOAD_SCHEMA` 3 → 4 with its doc ("4: MOD-112 M3's note and transcript points"); every test of it
  is relative (`PAYLOAD_SCHEMA ± 1`), so no pin moves. `owner_of`, `indexed_point` and `hit` parse the new types;
  a stored type this build does not know still drops the point, as today.
- **D4 Text, caps and chunking.** The embedded text is the note body or `SessionEvent::transcript_text()` (M2's
  helper, the same text `transcript_read` shows), **with no key or heading prefix**: the key is in the payload for
  display, and prefixing it would make every one of an item's many transcript points match a key search and crowd
  the item's own point out. Each text is cut to `INDEXED_TEXT_BYTES` = 8 KiB on a char boundary (as M2's
  `TRANSCRIPT_EVENT_BYTES`), trimmed, and left out when blank. A note or a non-plan event is then split with the
  document chunker, `chunk_markdown(text, MAX_CHUNK_CHARS)`, one point per chunk (at most about five). A **plan**
  is one point per `(step, turn)`, its text cut to `MAX_CHUNK_CHARS` characters: each ACP plan update repeats the
  whole list, so the newest plan of a turn overwrites the turn's point (same id, D2) instead of piling up
  near-duplicates; its payload `seq` says which update it holds.
- **D5 Transcript chunking: one point per event (plans one per turn), not per turn.** Settles the PRD's open
  question.
  - `session_event` is append-only, so an event's points never change: the incremental pass only adds, needs no
    deletes and no index read (D10), and a hit points at the passage that matched, with its own snippet.
  - A per-turn point grows while the turn runs (a step's single turn spans the whole implement step): its last chunk
    would be rewritten and re-embedded each cycle, and the cursor would need a seq range per chunk.
  - Per turn would cut the point count (several short `assistant_text` events per chunk) but not the embedding
    work, which scales with tokens either way.
  - **Volume, estimated, not measured**: the sandbox has no event rows (`htui_sqlx` and the template database hold 0
    `session_event`, `item_note` and `run_step` rows) and cannot reach the host's dev database.
    - From ANA-9 §4.3 (`assistant_text` is coalesced between tool events) and the demo fixture (one step: 8 events,
      3 indexed), a step holds 1 prompt (at most 8 KiB, about 5 points), 20-100 `assistant_text` events of a few
      hundred characters (one point each), one plan point per turn and rare follow-ups: about 25-110 points and
      2-10 k tokens per step.
    - At ANA-37 §5.5's 120.7 ms per point (about 2.3 k tokens/s on a loaded 4-CPU host), 1 000 steps are about
      5-10 M tokens: roughly an hour of embedding for the first fill after schema 4.
    - Steady state is a running step's few events per 60 s cycle.
    - Mitigations: the four kinds only, 8 KiB per event, the full reconcile does transcripts last (D10), and MOD-162
      measures.
  - Owed on the host (bookkeeping): run against the dev database
    (`docker exec -i htui-postgres psql -U postgres -d htui`):
    `SELECT e.kind, count(*), count(DISTINCT e.run_step_id), round(avg(length(coalesce(e.payload->>'text',
    (e.payload->'entries')::text)))) FROM session_event e JOIN run_step s ON s.id = e.run_step_id JOIN run r ON
    r.id = s.run_id WHERE r.item_id IS NOT NULL AND e.kind IN ('prompt','follow_up','assistant_text','plan')
    GROUP BY e.kind;`.
- **D6 Which runs.** Every run with `run.item_id IS NOT NULL`, whatever its status (failed and cancelled attempts
  are the "prior attempts" an agent and a person look for), kind (`graph`, and a promoted step's chat, which writes
  to the item run's step under `StepFence::Unleased`) and phase. A free-standing chat (`start_chat_run`,
  `run.item_id` NULL) is never indexed (maintainer, 2026-11-17). The point's `project_id` is `run.project_id`. Of a
  step's events, exactly `EventKind::is_transcript()`'s four; tool calls, tool results, edit proposals, thoughts and
  the rest never (`chk_event_kind`, ANA-37 §7.2).
- **D7 Scrub: a fail-closed credential check before a text becomes a point.**
  - Each cut text passes `MinimalScrubber::new(Vec::<String>::new()).scrub(..)`: the pattern rules, no known
    secrets; masking with no secrets changes nothing.
  - A text that fails (`Unmasked`) is left out of the index, like a blank one, and is never logged.
  - Transcripts and agent notes were scrubbed at write (Recorder, `note_add`), so the check is idempotent for them.
    It matters for **person notes**, which no scrubber ever saw. A note is where a pasted token most likely sits,
    and M4 will hand note snippets to agents of other items, a reach notes never had.
  - Item, document and requirement points are unchanged (out of scope).
- **D8 The change read: four reads on `IndexChangesStore`, one widened.** Still a narrow trait with `MemStore` and
  `PgStore` as implementors, plus a forwarding `impl IndexChangesStore for Backend` (`htui-store/src/backend.rs`,
  shaped like its `IndexerLeaseStore` impl: `Memory` → `MemStore`, `Online` → `pg`, `Offline` →
  `Err(orchestration_offline())`), because D10's bound reaches `QdrantIndex::sync`/`MemIndex::sync`, which read
  through `Backend`.
  ```rust
  // existing: index_clock, index_changes — the latter gains a fifth UNION arm (notes)
  fn index_notes(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Note>>> + Send;
  fn index_transcript_heads(&self, projects: &[ProjectId])
      -> impl Future<Output = Result<BTreeMap<StepId, i32>>> + Send;
  fn index_transcripts(&self, projects: &[ProjectId], after: &BTreeMap<StepId, i32>)
      -> impl Future<Output = Result<Vec<StepTranscript>>> + Send;
  fn index_events(&self, keys: &[(StepId, i32)]) -> impl Future<Output = Result<Vec<SessionEvent>>> + Send;
  ```
  - **`index_notes`**: every note of the project's items, in `(created_at, id)` order.
  - **`index_transcript_heads`**: for every step of an item run of `projects` that has events, `max(seq)` over all
    kinds.
  - **`index_transcripts`**: every such step whose head is greater than `after.get(step)` (absent = -1). Each comes
    with its head and the transcript-kind events past `after` as keys, without text, in step-id order (`StepId`'s
    `Ord`, the UUID's bytes). A step whose new events are all non-transcript is listed with no keys, so its cursor
    still moves.
  - **`index_events`**: those events whole, in `(run_step_id, seq)` order. A key with no row is skipped; `raw` is
    `None`, never read.
  - Model, in `model/indexer.rs`:
    ```rust
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct StepTranscript { pub project_id: ProjectId, pub item_id: ItemId, pub run_id: RunId,
        pub step_id: StepId, pub phase: String, pub head: i32, pub events: Vec<TranscriptKey> }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TranscriptKey { pub seq: i32, pub turn: i32, pub kind: EventKind }
    ```
  - `ProjectChanges` gains `pub noted_items: BTreeSet<ItemId>` (items with a note created after `since`; a note never
    moves its item's own points) and `pub transcripts: Vec<StepTranscript>` (filled by the job from
    `index_transcripts`, never by `index_changes`).
  - `IndexChanges` gains `pub fn add_transcripts(&mut self, steps: Vec<StepTranscript>)` (each step under its
    `project_id`) and `pub fn has_work(&self) -> bool`: some row set is non-empty, or some step has keys. A pass
    without work moves the cursor and opens nothing.
  - Postgres SQL (`pg/index_changes.rs`, macros):
    - **notes arm**: `UNION SELECT 'note', i.project_id, i.id FROM item_note n JOIN item i ON i.id = n.item_id
      WHERE i.project_id = ANY($1) AND n.created_at > $2`;
    - **notes**: `… FROM item_note n JOIN item i ON i.id = n.item_id WHERE i.project_id = $1 ORDER BY n.created_at,
      n.id`;
    - **heads**: `SELECT s.id, h.head FROM run r JOIN run_step s ON s.run_id = r.id CROSS JOIN LATERAL (SELECT
      max(e.seq) AS head FROM session_event e WHERE e.run_step_id = s.id) h WHERE r.project_id = ANY($1) AND
      r.item_id IS NOT NULL AND h.head IS NOT NULL`;
    - **transcripts**: the heads join plus `LEFT JOIN unnest($2::uuid[], $3::int4[]) AS c(step_id, seen) ON
      c.step_id = s.id LEFT JOIN session_event e ON e.run_step_id = s.id AND e.seq > COALESCE(c.seen, -1) AND
      e.kind = ANY($4)`, `WHERE … AND h.head > COALESCE(c.seen, -1) ORDER BY s.id, e.seq`. `$4` binds the four
      kinds' names from `EventKind::ALL` filtered by `is_transcript`. Rows fold into a `BTreeMap<StepId, _>`, so
      the order is Rust's;
    - **events**: `FROM unnest($1::uuid[], $2::int4[]) AS k(step_id, seq) JOIN session_event e ON e.run_step_id =
      k.step_id AND e.seq = k.seq ORDER BY e.run_step_id, e.seq`, read as `pg/read.rs`'s `step_events` maps a row.
  - An empty `projects` or `keys` answers empty without a query.
  - `.sqlx`: the `index_changes` entry is replaced (new hash) and four are added: 612 → 616 at plan time; recount
    after the M2 fix round.
  - `note.created_at` is its writer's clock (both stores bind `NewNote.created_at`), so a lagging writer waits for
    the reconcile, the exposure documents already have (MOD-159 M2 D3).
- **D9 No migration; existing indexes serve.**
  - `session_event`'s primary key `(run_step_id, seq)` serves the per-step `max(seq)` (a backward index-only probe),
    the `seq > seen` range and the `(step, seq)` lookups.
  - `run_step`'s `UNIQUE (run_id, position, attempt, fanout_index)` serves the join by `run_id`.
  - `idx_run_project_status (project_id, status)` serves `run.project_id = ANY`.
  - `idx_item_note_item (item_id, created_at)` serves `index_notes`.
  - The notes arm scans `item_note` by `created_at` with no index, as the document arm scans `document`: small
    today, an index is a later migration if `EXPLAIN` shows it (Risks).
  - Next migration stays `0046` for M5.
- **D10 The indexer** (`htui-store/src/vector_sync.rs`).
  - `Indexer::sync` and `sync_changes` take `read: &(impl ReadStore + IndexChangesStore)`. Every caller already
    passes a store that has it: `MemStore`, `PgStore`, the job's `IndexSource`, and `Backend` after D8. The test
    wrapper `Unlisted` gains a forwarding impl.
  - Builders are `pub fn note_points(key: &str, project: ProjectId, note: &Note) -> Vec<ConceptPoint>` and
    `pub fn transcript_points(key: &str, step: &StepTranscript, event: &SessionEvent) -> Vec<ConceptPoint>`. Both
    apply D4 and D7 and give an empty `Vec` when the text is left out.
  - **Full reconcile**, per project of the scope:
    - **Rows loop**: items, requirements, owner documents as today, then **notes**:
      - `index_notes(project)` lists the notes; a note is in step when its held points are exactly
        `note_points`' ids, else it is rebuilt (one upsert per note);
      - extra held points of a listed note are `stale`;
      - points of an unlisted note are orphans in `Doomed.notes`, confirmed by re-listing `index_notes`;
      - a note whose item is not in the pass's item listing is skipped, keys coming from that listing.
    - **Transcripts loop**: after every project's rows loop (so a refilled collection finds items again before the
      long transcript fill), a second loop over the scope's projects:
      - `index_transcripts(&[project], &BTreeMap::new())` lists the steps;
      - the expected keys of a step are its non-plan keys plus the newest plan key of each turn;
      - a key is in step when a held point of `Owner::Step(step)` has `seq == key.seq`;
      - missing keys are fetched with `index_events` in batches of `UPSERT_BATCH` keys, built, and upserted one
        batch per call, never splitting an event's points across calls;
      - held points of a listed step whose `seq` is not expected are `stale`;
      - points of an unlisted step are orphans in `Doomed.steps`, confirmed by re-listing
        `index_transcript_heads(&[project])`;
      - this loop has its own delete batch per project, under the same guard, asked right before it.
    - `Held` gains `notes` and `steps` maps; `Doomed` gains `notes`, `steps` and their `confirm` arms.
  - **Incremental pass** (`sync_changes`), per listed project:
    - A project with row changes (items, requirements, owner documents or `noted_items`) reads its held points once
      through the new `VectorStore::indexed_of(project, &[Item, Document, Requirement, Note])`. That is every
      point **but** transcripts, so the per-cycle read does not grow with the transcript volume.
    - The rows path then runs as today, plus each noted item (`read.item` exists and is in the project, then
      `read.notes(item)`) with the reconcile's note rule.
    - `transcripts`: its keys (plans deduplicated to the newest per `(step, turn)`) are fetched, built and
      upserted with **no index read and no delete**. Keys past the cursor are new by construction, and a plan
      overwrites its turn's point by id. Item keys come from `read.item`, memoised per item; a gone item skips
      its steps.
  - `VectorStore` gains `async fn indexed_of(&self, project: ProjectId, types: &[PointType])
    -> Result<Vec<IndexedPoint>, StoreError>`. The default body filters `indexed` (so `MemVectorStore` and
    `concepts.rs`'s `Counting` need nothing); `QdrantStore` overrides it with a scroll filtered by `project_id` and
    `type`.
  - `SyncReport` is unchanged (D14).
- **D11 The cursor: a per-step map in `IndexCursor`.**
  - `IndexCursor { pub rows: DateTime<Utc>, pub transcripts: BTreeMap<StepId, i32> }` drops `Copy`, keeps
    `Debug, Clone, PartialEq, Eq`; `transcripts[step]` is the head the last pass read for it.
  - MOD-159 M2 D2 reserved `transcripts: Option<(StepId, i64)>`. A single `(step, seq)` pair cannot cursor many
    steps: step ids are random UUIDs, so there is no order across steps, and `seq` is `INTEGER`. This replaces it.
  - `IndexCursor::at(rows)` keeps its signature (empty map). New:
    `pub fn with_heads(rows: DateTime<Utc>, heads: BTreeMap<StepId, i32>) -> Self` and
    `pub fn advanced(&self, as_of: DateTime<Utc>, changes: &IndexChanges) -> Self` (`rows = as_of`; each listed
    step's `head` inserted).
  - The job, in `concepts.rs`:
    - **Reconcile**: before a workspace reconcile it reads `index_clock()` then
      `index_transcript_heads(&scope.project_ids)` (a failure skips the collection this beat, as a failed clock
      read does). Success sets `with_heads(as_of, heads)`. Events appended between the heads read and the
      reconcile's listing are read again once by the next pass: harmless, as rows in the overlap are.
    - **Incremental**: `changes_since` also calls `index_transcripts(&scope.project_ids, &cursor.transcripts)` and
      `add_transcripts`.
      - empty → `rows` moves, as today;
      - `!has_work()` → `advanced`, nothing opened (a step running tool calls opens no Qdrant);
      - else `sync_changes`, success → `advanced`;
      - a failure keeps the whole cursor (same window and the same steps next cycle).
    - `index_under_leases` (`--index-items`) gains the `IndexChangesStore` bound; `IndexSource` is unchanged (its
      supertrait carries the new methods).
- **D12 People's surfaces** (`Ctrl+F`, `--search-items`).
  - Place word, the same in `concepts::format_hit` and `concepts_search::hit_row`, which today both fall to
    `_ => "item"`:
    - a note: `note (person)` or `note (agent)`;
    - a transcript: `<word> (<phase>)`, where the word is `prompt`, `follow-up`, `agent text` or `plan`, e.g.
      `agent text (implement)`.
  - Neither type has a resolution or a state, so no suffix is added. The key column is the item's key.
  - **Enter** (`concepts_search::target`, an exhaustive `match` on `Owner`):
    - a note hit reveals its item, `RevealTarget::Item { id: item, key }`;
    - a transcript hit reveals `RevealTarget::Step { item, key, run: Some(run), step: Some(step) }`, which opens the
      item on its Runs sub-tab with the cursor on that step (MOD-69 D8). From there Enter replays the step.
  - `--search-items --json`:
    - `place` reads `note` or `transcript`;
    - `HitDoc` gains `by` (`person`/`agent` on a note; the event's role `user`/`agent`/`htui` on a transcript),
      `phase` and `event_kind`, each `null` elsewhere, as the other optional fields print;
    - additive under `docs/htui-cli.md`'s versioning rule, so `version` stays 1.
  - `merge_hits`' dedupe key gains `about`, so two events of one step with the same snippet stay two hits.
  - The decisions toggle leaves both types out (D1).
- **D13 MCP in M3: filtered out, not mapped.**
  - `McpSearch::search` sends `types: [Item, Document, Requirement]` when the tool passed none (else the tool's
    mapped list, which can only name those three), so Qdrant never returns a note or transcript point to an agent.
  - `concept_hit` becomes `fn concept_hit(hit: Hit) -> Option<ConceptHit>`: `None` for `PointType::Note`/
    `Transcript` and `Owner::Note`/`Step` (defensive; exhaustive arms), mapped with `filter_map`.
  - `ConceptType`, `OwnerKind`, the `types` schema, the tool description and every `htui-mcp` test and snapshot stay
    as they are; `tools_search.rs` keeps `"note"` as its unknown type.
  - M4 widens: workspace scope, the two new `ConceptType`s, author marking, and scrubbed snippets. Today's
    `search_concepts` snippets are returned unscrubbed (`docs/htui-mcp.md`), which M4 must change before notes reach
    agents.
- **D14 `SyncReport` unchanged.** Note and transcript points count only in `points_upserted`/`points_deleted`. New
  fields would break four full-literal constructions in `htui` tests (`concepts.rs:2513`,
  `concepts_search.rs:1735, :1762, :2156`) and `report_line`'s wording for no reader.
- **D15 Docs.**
  - `docs/htui-worker.md`: the index-job bullets name notes and transcripts, the per-step cursor and the
    transcripts-last reconcile (T4).
  - README "Search", `docs/htui-cli.md` `search` (place values, the three fields) and `docs/htui-mcp.md`'s
    `search_concepts` paragraph ("notes and transcripts are indexed but not returned to agents yet") (T5).
- **Requirements.**
  - `R-STO-8`: notes and scrubbed transcripts of a workspace's item runs indexed; prompts, agent text and plans, not
    tool calls, tool output or edits; rows indexed within a short cycle; a full reconcile catches deletions.
  - `R-ID-6`: author marking. `R-ID-7`/`R-SEC-3`: the D7 check. `R-NF-2`: unchanged fail-open. `R-MCP-1`: agents
    still see no other item's transcript (D13).

## Shared decisions (prepend to every brief)

> MOD-112 M3. Builds on M1-M2 (`htui_core::reads`, `EventKind::is_transcript`, `SessionEvent::transcript_text`) and
> MOD-159 (`IndexChangesStore`, `Indexer::sync`/`sync_changes`, the index job's cursor, the lease guard).
>
> **Points.** `PointType::{Note, Transcript}` (`"note"`, `"transcript"`); `Subject::Note { id, item, by_step,
> chunk }`, `Subject::Transcript { item, run, step, phase, seq, turn, kind, role, chunk }`;
> `Owner::{Note(NoteId), Step(StepId)}`; no status, resolution, state or version, so the decisions and status filters
> leave them out. `Hit.about: Option<HitAbout>` (`Note { item, by_step }`, `Transcript { item, run, step, phase,
> seq, kind, role }`); `IndexedPoint.seq`. Ids are SHA-256 v8 with prefixes `htui-concepts/note\0` (note, chunk),
> `htui-concepts/event\0` (step, seq, chunk), `htui-concepts/plan\0` (step, turn). Payload adds `item_id`,
> `note_id`, `via_step_id`?, `run_id`, `step_id`, `phase`, `seq`, `turn`, `event_kind`, `role`, `chunk`.
> `PAYLOAD_SCHEMA` 4.
>
> **Text.** The note body or `transcript_text()`, no prefix, cut to 8 KiB (`INDEXED_TEXT_BYTES`), blank → none,
> `MinimalScrubber::new([])` residue → none; `chunk_markdown(.., MAX_CHUNK_CHARS)` per note or event. A plan is one
> point per `(step, turn)`, newest wins, cut to `MAX_CHUNK_CHARS`.
>
> **Scope.** Item runs only (`run.item_id IS NOT NULL`; free chats never), every status, kind and phase; the four
> kinds prompt, follow_up, assistant_text, plan.
>
> **Store.** `IndexChangesStore` gains `index_notes(project)`, `index_transcript_heads(projects)`,
> `index_transcripts(projects, after)` → `Vec<StepTranscript>` (head + `TranscriptKey { seq, turn, kind }`s past
> `after`), `index_events(keys)`. `index_changes` gains a notes arm (`ProjectChanges.noted_items`); `ProjectChanges.
> transcripts` is filled by the job; `IndexChanges::{add_transcripts, has_work}`. `Backend` implements the trait
> (offline refused). `INDEX_CHANGES_CASES` 7 → 13. No migration. `.sqlx` +4 net.
>
> **Indexer.** Bounds `ReadStore + IndexChangesStore`. Reconcile: rows loop (+ notes) over every project, then a
> transcripts loop; orphans confirmed by re-listing, deletes under the guard, one batch per loop per project.
> Incremental: rows via `VectorStore::indexed_of` without transcripts; transcripts upserted with no index read and
> no delete. `SyncReport` unchanged.
>
> **Cursor.** `IndexCursor { rows, transcripts: BTreeMap<StepId, i32> }` (not `Copy`), set from the heads read before
> a reconcile and advanced by each pass. Surfaces: `note (person|agent)`, `<prompt|follow-up|agent text|plan>
> (<phase>)`; Enter → item, or `RevealTarget::Step` at the step; JSON `by`, `phase`, `event_kind`. MCP filters both
> types out until M4.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Point type with its own owner | `vector.rs:157-163`, `:222-224`, `:637-646`, `:690-702` (MOD-147 M4 owner documents) | new `Subject`/`Owner` variant, payload keys, `owner_of` by type, no status keys |
| Derived point id | `vector.rs:320-342` (`document_point_id`, `requirement_point_id`) | SHA-256 over a domain prefix + UUID bytes + LE ints, first 16 bytes, `uuid::Builder::from_custom_bytes` |
| Narrow store read | `store/index_changes.rs`, `mem.rs:14504-14566`, `pg/index_changes.rs` | `fn … -> impl Future<Output = Result<T>> + Send`; Mem body in `State`; Pg `query!`, empty input answers without a query |
| Backend forward | `htui-store/src/backend.rs:1072-1091` (`IndexerLeaseStore for Backend`) | `Memory` → store, `Online` → `pg`, `Offline` → `orchestration_offline()` |
| Conformance cases | `conformance.rs:4642-4712` (`INDEX_CHANGES_CASES`, boxed runner), `stamp_from`, `index_since` | `since` from `index_clock()`, writer stamps `since ± 1 s` |
| Reconcile half with orphans | `vector_sync.rs:499-558` (`sync_owner_documents`), `:108-184` (`Doomed::confirm`) | in step by held ids; stale vs orphan; confirm by re-listing |
| Incremental half | `vector_sync.rs:273-347` (`sync_changes`) | rebuild listed rows only; stale-only delete batch under the guard |
| Job cursor | `concepts.rs:1134-1211` (`changes_since`, `incremental`, `pass_done`) | read before write; failure keeps the window |
| Hit row and Enter | `concepts.rs:1753-1774`, `ui/overlay/concepts_search.rs:607-670` | place word, control chars stripped; `Close` then `Reveal` |
| Step reveal | `ui/overlay/waiting_list.rs:136-141` | `RevealTarget::Step { item, key, run, step }` |
| Tests | `vector_sync.rs` `mod tests` (`plant_ghost_item`, `CountingGuard`, `Unlisted`); `concepts.rs` `mod index_job` (`TokioClock`, `Fakes`, `spawn_job`, `cursor_of`); `tests/it/concepts_search.rs` | `MemStore::demo()` + `MemVectorStore`; paused time; stamps from the store clock |

## Files to Change

| Task | Files (owned) |
|---|---|
| T1 | `crates/htui-store/src/vector.rs`, `crates/htui-store/src/vector_sync.rs` (`Held::read` arms only), `crates/htui-store/tests/it/qdrant_live.rs`, `crates/htui/src/mcp_search.rs`, `crates/htui/src/ui/overlay/concepts_search.rs` (`target` + test `Hit` literals), `crates/htui/src/concepts.rs` (test `Hit` literals only), `crates/htui/src/state_cmd.rs` (test `Hit` literals only), `crates/htui/src/concepts_worker.rs` (`merge_hits` + test `Hit` literals), `crates/htui-bench/src/corpus.rs`, `crates/htui-bench/src/types.rs` |
| T2 | `crates/htui-core/src/model/indexer.rs` (all but `IndexCursor`), `crates/htui-core/src/model/mod.rs`, `crates/htui-core/src/store/index_changes.rs`, `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/conformance.rs`, `crates/htui-core/tests/it/mem_store.rs`, `crates/htui-store/src/pg/index_changes.rs`, `crates/htui-store/src/backend.rs`, `crates/htui-store/.sqlx/query-*.json` (one replaced, four new), `crates/htui-store/tests/it/pg_conformance.rs`, `crates/htui-store/src/vector_sync.rs` (test helper `listing` only) |
| T3 | `crates/htui-store/src/vector_sync.rs`, `crates/htui-store/tests/it/qdrant_live.rs`, `crates/htui/tests/it/snapshots/it__concepts_search__hits.snap`, `…__hits_80.snap`, and any `htui` test pin a demo sync now moves (`concepts.rs`/`concepts_worker.rs` tests, `tests/it/concepts_search.rs`, `tests/it/qdrant_worker.rs`) |
| T4 | `crates/htui-core/src/model/indexer.rs` (`IndexCursor` only), `crates/htui/src/concepts.rs` (the job), `docs/htui-worker.md` |
| T5 | `crates/htui/src/concepts.rs` (`format_hit` + its tests), `crates/htui/src/ui/overlay/concepts_search.rs` (`hit_row` + tests), `crates/htui/src/state_cmd.rs` (`HitDoc`), `crates/htui/src/snapshots/htui__state_cmd__tests__search_online.snap`, `crates/htui/tests/it/concepts_search.rs` (+ new snapshots), `README.md`, `docs/htui-cli.md`, `docs/htui-mcp.md` |

Intersections, all ordered by dependency:
- T1 ∩ T2 = `vector_sync.rs` (different functions);
- T1 ∩ T3 = `vector_sync.rs`, `qdrant_live.rs`;
- T1 ∩ T5 = `concepts_search.rs`, `concepts.rs`, `state_cmd.rs`;
- T2 ∩ T4 = `model/indexer.rs`;
- T3 ∩ T4/T5 = possible `concepts.rs` test pins;
- T4 ∩ T5 = `concepts.rs`.

Foundations: **T1** (every exhaustive `match` on `PointType`/`Subject`/`Owner` and every `Hit` construction) and
**T2** (the store seam and every `IndexChangesStore`/`ProjectChanges` construction). No task is independent: each
later one builds on the seams.

## Tasks

### T1: The vector model and every consumer of a hit (foundation; tests first)

- **Depends on**: nothing.
- **Action**: D1-D4, D13, and the compile-forced half of D12.
  - **`vector.rs`**:
    - the variants, `HitAbout`, `Hit.about`, `IndexedPoint.seq`, the key constants, `PointType::as_str`/`parse`,
      `Subject`'s accessors, `Owner`'s, `point_type()` and `id()`;
    - the three id functions (`pub`);
    - `payload`, `owner_of`, `indexed_point` and `hit`;
    - `MemVectorStore::indexed` and `search` filling `seq` and `about`;
    - `VectorStore::indexed_of`, with its default body and the `QdrantStore` override (scroll filter
      `Filter::must([project_id, type ∈ types])`);
    - `PAYLOAD_SCHEMA = 4`;
    - module doc: "and an item's notes and its runs' transcript events (MOD-112 M3)".
  - **`vector_sync.rs`**: `Held::read` gains `Owner::Note(_) | Owner::Step(_) => {}` with a comment ("grouped by T3,
    MOD-112 M3 D10"). No other change.
  - **`mcp_search.rs`**: D13 (types default, `concept_hit` → `Option`, `filter_map`); the doc comment on `search`
    names M4.
  - **`concepts_search.rs` `target`**: D12's Enter arms, read from `hit.about` (an `Owner::Note`/`Step` hit without
    `about` answers `None`, the owner-document path); its doc names both.
  - **`concepts_worker.rs`**: `merge_hits`' key gains `hit.about.clone()`.
  - **`htui-bench/src/corpus.rs`**: `point_counts` gains `PointType::Note | PointType::Transcript => {}` ("the
    bench corpus builds item, document and requirement points only").
  - Every `Hit { … }` literal gains `about: None`: in `htui` (`concepts.rs`, `state_cmd.rs`,
    `concepts_worker.rs`, `concepts_search.rs`) and in `htui-bench/src/types.rs` (C9; the crate builds name any one
    missed).
  - No display change here: the place words are T5's.
- **Tests first**:
  - `vector::tests`:
    - `note_and_transcript_payloads_round_trip_to_an_indexed_point_and_a_hit`: owners `Note(id)`/`Step(step)`,
      `seq`, `about` fields, `via_step_id` present only for an agent note, no `status`/`resolution` key;
    - `note_event_and_plan_point_ids_are_stable_distinct_and_never_another_kinds`: a plan id ignores `seq`; an
      event id differs by `seq` and by `chunk`; none equals an item, document or requirement id built from the same
      UUID;
    - `point_types_follow_the_subject_and_the_document`, extended: all five parse back;
    - `mem_store_filters_leave_out_notes_and_transcripts_under_status_or_resolution`;
    - `indexed_of_keeps_only_the_named_types`.
  - `mcp_search::tests::notes_and_transcripts_are_not_returned_to_agents_yet`: a `MemIndex` holding hand-built note
    and transcript points matching the query; the answer has none; `concept_hit` of such a `Hit` is `None`.
  - `ui::overlay::concepts_search::tests::a_note_hit_reveals_its_item_and_a_transcript_hit_its_step`: hand-built
    hits; Enter emits `Close` then `Reveal(Item { .. })` / `Reveal(Step { item, key, run: Some, step: Some })`.
  - `concepts_worker::tests::merge_keeps_two_events_with_one_snippet_apart`.
  - Live, `qdrant_live::notes_and_transcripts_round_trip_through_qdrant_and_indexed_of_filters_by_type`: upserts one
    note and one transcript point; `indexed` returns both with owner and `seq`; `indexed_of(.., &[Note])` returns
    the note alone; a search with `resolutions` set returns neither.
- **Validate**:
  - `cargo nextest run -p htui-store --all-features --lib -E 'test(/^vector::/) | test(/^vector_sync::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^qdrant_live::/)'` (the tmpfs Qdrant;
    every live case re-runs for schema 4);
  - `cargo nextest run -p htui --all-features --lib -E 'test(/^mcp_search::/) |
    test(/^ui::overlay::concepts_search::/) | test(/^concepts::/) | test(/^concepts_worker::/) |
    test(/^state_cmd::/)'`;
  - `cargo nextest run -p htui-mcp --all-features -E 'binary(it) and test(/^tools_search::/)'`;
  - `cargo nextest run -p htui-bench --all-features`;
  - `cargo clippy -p htui-store -p htui -p htui-bench --all-features --all-targets -- -D warnings`;
  - `cargo clippy -p htui-store -p htui -p htui-bench -- -D warnings`;
  - `cargo fmt -p htui-store -p htui -p htui-bench --check`;
  - `bash scripts/gate.sh --only doc`.

### T2: The change read for notes and transcripts on both stores and `Backend` (foundation; tests first)

- **Depends on**: T1 (file order only: `vector_sync.rs`); start after the M2 fix round is committed.
- **Action**: D6, D8, D9.
  - **`model/indexer.rs`**: `StepTranscript`, `TranscriptKey`, the two `ProjectChanges` fields,
    `IndexChanges::{add_transcripts, has_work}`; module doc gains "notes and transcripts (MOD-112 M3)". Do not touch
    `IndexCursor` (T4's).
  - **`model/mod.rs`**: re-export the two types beside `IndexChanges` (`:168`).
  - **`store/index_changes.rs`**: the four methods with `# Errors` docs and D8's semantics; module doc names the
    transcript cursor.
  - **`mem.rs`**:
    - `State` bodies beside `index_changes`; the notes arm reads `notes` joined to `items` for `project_id`;
    - transcripts walk `runs` with `item_id: Some(_)` in the asked projects, then `steps` of each run, then
      `events`;
    - `index_events` clones the rows with `raw: None`.
  - **Postgres**: D8's SQL in `pg/index_changes.rs`; the `kind` match gains `"note"` → `noted_items`.
  - **`backend.rs`**: `impl IndexChangesStore for Backend` (all six methods).
  - **`vector_sync.rs`**: the `listing` test helper (`:1946-1962`) gains `..ProjectChanges::default()`.
  - **Conformance**: every full `ProjectChanges { … }` literal in `conformance.rs` (`:4978`, `:5005`, `:5044`,
    `:5136`) gains the two fields or `..ProjectChanges::default()`.
  - **`.sqlx`**: recipe `docs/hr-sandbox.md` "Changing SQL queries in a run" (scratch `htui_sqlx` on
    `localhost:5439`, migrated through `0045`); commit the five new files and delete the replaced
    `index_changes` one, nothing else.
- **Tests first**: `INDEX_CHANGES_CASES` gains six cases, appended. Each gets a fresh store; `since` comes from
  `index_clock()`; notes are stamped `stamp_from(since, ±1)`; events are appended with
  `append_events(StepFence::Unleased, ..)`, since demo runs carry no lease owner (C30):
  8. `index_changes_list_an_item_that_gained_a_note`:
     - a note at `since + 1 s` on `FEAT-1` lists it under `noted_items` and not `items`;
     - one at `since - 1 s` on another item is not listed;
     - an agy note is not listed when only htui is asked.
  9. `index_notes_list_every_note_of_the_projects_items`:
     - htui answers the demo's `NOTE_1`, `NOTE_2` in `(created_at, id)` order, `via_step_id` `None`;
     - an agent note (`add_step_note` or a `NewNote` with `via_step_id`) round-trips its step;
     - agy's listing holds none of htui's notes.
  10. `index_transcripts_list_item_run_steps_past_the_cursor`:
      - with an empty cursor, `STEP_PLAN` is listed with `RUN_1`, `HTUI_FEAT_1`, phase `plan`, head 7 and keys
        `[(0, 0, prompt), (1, 0, assistant_text), (5, 0, plan)]`, every other demo step as the fixture's events
        imply, and agy's steps absent when only htui is asked;
      - with `{STEP_PLAN: 7}`, `STEP_PLAN` is absent;
      - after appending seq 8 `assistant_text` and seq 9 `tool_result`, it is listed with head 9 and keys `[8]`;
      - with `{STEP_PLAN: 8}`, it is listed with head 9 and no keys.
  11. `index_transcripts_leave_out_a_chat_without_an_item`: `start_chat_run` plus two `assistant_text` events
      appear in neither `index_transcripts` nor `index_transcript_heads`.
  12. `index_transcript_heads_are_each_item_run_steps_last_seq`: `STEP_PLAN` → 7, then 9 after the appends; a step
      without events is absent.
  13. `index_events_read_the_named_events_in_order`: keys `[(STEP_PLAN, 5), (STEP_PLAN, 0), (STEP_PLAN, 99)]`
      answer two events, seq 0 then 5, equal to `step_events(STEP_PLAN)`'s rows with `raw: None`; empty keys answer
      empty.
  - `model::indexer::tests`: `has_work_is_false_for_steps_with_no_keys_and_true_for_any_row_or_key`;
    `add_transcripts_files_each_step_under_its_project`.
  - `backend::tests` (or the module's existing test home): an offline `Backend` refuses each change read with the
    orchestration-offline error.
- **Pins**:
  - `INDEX_CHANGES_CASES` 7 → 13: `mem_store.rs:182` and `pg_conformance.rs:295`, message "MOD-159 M2's seven and
    MOD-112 M3's six change-read cases";
  - `case_names_are_unique` and `run_index_changes_case_accepts_every_name` iterate the list and need no edit;
  - every other list is unchanged.
- **Validate**:
  - `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  - `cargo nextest run -p htui-core --all-features --lib -E 'test(/conformance::tests::/) |
    test(/^model::indexer::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and
    test(/^pg_conformance::pg_store_index_changes_conformance/)'` (test DSN per `docs/hr-sandbox.md`; a skip line
    means it did not run);
  - `cargo nextest run -p htui-store --all-features --lib -E 'test(/^vector_sync::/) | test(/backend::/)'`;
  - `cargo sqlx prepare --check -- --all-targets --all-features` from `crates/htui-store`;
  - `cargo check -p htui --all-features --all-targets`;
  - clippy, both forms, on `-p htui-core -p htui-store`;
  - `cargo fmt -p htui-core -p htui-store --check`;
  - `bash scripts/gate.sh --only doc`.

### T3: The indexer reconciles and passes notes and transcripts (tests first)

- **Depends on**: T1, T2.
- **Action**: D4, D6, D7, D10, D14 in `vector_sync.rs`.
  - Bounds, `INDEXED_TEXT_BYTES`, a private `indexable(text) -> Option<String>` (cut, trim, blank and D7 check),
    `note_points`, `transcript_points`.
  - `Held.notes`/`steps`; `Doomed.notes`/`steps` and `confirm`.
  - The notes step of the rows loop, the transcripts loop after every project's rows loop, and `sync_changes`'s
    split: rows via `indexed_of`, transcripts with no read.
  - `Unlisted` forwards `IndexChangesStore` to its inner `MemStore`.
  - The module doc gains a notes and transcripts paragraph: what is indexed, append-only, the plan-per-turn rule,
    the second loop, what the incremental pass never reads or deletes.
- **Tests first** (`vector_sync::tests`, `MemStore::demo()` + `MemVectorStore`):
  - `the_first_sync_indexes_notes_and_item_run_transcripts`:
    - two note points keyed `FEAT-1` with `by_step: None`;
    - `STEP_PLAN` points for seqs 0, 1, 5 only;
    - none for a free chat's step (`start_chat_run` + events).
  - `a_second_sync_writes_no_note_or_transcript_point` (`upserted()` unchanged).
  - `a_long_note_is_cut_to_8_kib_and_chunked` (20 KiB note: ids `note_point_id(id, 0..n)`, each text ≤
    `MAX_CHUNK_CHARS`).
  - `a_note_with_a_credential_is_left_out` (a body carrying a rule-matching `sk-ant-api03-…` token: no point;
    the other notes indexed).
  - `a_turns_newest_plan_replaces_its_plan_point` (append a plan at seq 8, turn 0: one plan point for
    `(STEP_PLAN, 0)` with `seq` 8, nothing stale).
  - `points_of_a_gone_note_or_step_are_deleted_after_confirmation`:
    - plant points for an unknown `NoteId` and an unknown `StepId`, as `plant_ghost_item` does;
    - one reconcile deletes them; the guard is asked once per loop with a batch.
  - `a_note_created_after_the_listing_keeps_its_points` (the `late`/`Unlisted` pattern: the first listing misses
    it, the confirmation finds it).
  - `sync_changes_indexes_a_new_note_through_its_item`.
  - `sync_changes_indexes_new_events_without_reading_the_index`:
    - a counting `VectorStore` wrapper sees zero `indexed`/`indexed_of` calls for a transcript-only change;
    - the new events' points exist; nothing is deleted.
  - `sync_changes_reads_rows_without_transcript_points` (`indexed_of` asked for the four row types).
  - `after_sync_changes_a_full_sync_writes_no_note_or_transcript_point`.
  - Existing tests that pin `points_upserted` or a point count over the demo move by the demo's notes and
    transcript points: adapt each, saying why in the test, never delete one.
  - Live, `qdrant_live::a_note_and_a_transcript_event_are_found_after_a_sync`:
    - demo plus an appended `assistant_text`, then `Indexer::sync` into Qdrant;
    - a search for the note's words returns a `note` hit with `about.by_step == None`;
    - the event's words return a `transcript` hit with its step;
    - with `resolutions` set, neither.
- **Ripples in `htui`** (this task owns them):
  - `tests/it/concepts_search.rs` seeds through `Indexer::sync`, so the query `postgres store cache` now also
    matches `STEP_PLAN`'s prompt and plan ("store"). `it__concepts_search__hits.snap` and `hits_80.snap` gain those
    rows, drawn as T1 left them (`item` until T5 names them).
  - Review with `cargo insta test -p htui --all-features --test it -- concepts_search::`. Accept only a diff of
    added transcript or note rows and the hit count.
  - Adapt any `concepts::`/`concepts_worker::`/`qdrant_worker::` count pin the same way.
  - `decisions_project.snap` must not move (decisions leave both out).
- **Validate**:
  - `cargo nextest run -p htui-store --all-features --lib -E 'test(/^vector_sync::/) | test(/^vector::/)'`;
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^qdrant_live::/)'`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^concepts_search::/) |
    test(/^qdrant_worker::/) | test(/live_qdrant_/))'`;
  - `cargo nextest run -p htui --all-features --lib -E 'test(/^concepts::/) | test(/^concepts_worker::/)'`;
  - `cargo insta test -p htui --all-features --check`;
  - clippy, both forms, on `-p htui-store -p htui`;
  - `cargo fmt -p htui-store -p htui --check`;
  - `bash scripts/gate.sh --only doc`.

### T4: The per-step transcript cursor in the index job (tests first)

- **Depends on**: T2, T3.
- **Action**: D11, D15 (worker doc).
  - **`model/indexer.rs`**: `IndexCursor` per D11, with doc "MOD-112 M3 D11 replaces MOD-159's reserved single
    pair"; a unit test `advanced_moves_rows_and_each_listed_steps_head`.
  - **`concepts.rs`**:
    - `changes_since` takes `&IndexCursor` and adds the transcript read;
    - the `!has_work()` branch;
    - `pass_done(state, collection, cursor: IndexCursor)`;
    - the heads read before a reconcile, a success setting `with_heads`;
    - `index_under_leases`' bound;
    - doc comments on `index_beat`, `incremental` and `reconcile` name notes and transcripts;
    - the `cursor_of` test helper clones.
  - **`docs/htui-worker.md`**:
    - the reconcile bullet (`:473-480`): it also indexes notes and item runs' transcripts (prompts, follow-ups,
      agent text and plans), transcripts after every project's items, and the first fill after this upgrade is
      long;
    - the 60-second bullet (`:481-491`): new notes, and new transcript events past each step's last read event; a
      step running only tool calls opens nothing.
- **Tests first** (`concepts::tests::index_job`, `start_paused`, demo + `TokioClock`, stamps from the store clock):
  - `the_reconcile_starts_each_steps_transcript_cursor_at_its_head` (`cursor_of(..).transcripts[STEP_PLAN] == 7`).
  - `a_note_added_after_the_reconcile_is_indexed_within_one_cycle`.
  - `a_transcript_event_appended_after_the_reconcile_is_indexed_within_one_cycle_and_once` (seq 8
    `assistant_text` → point after `INCREMENTAL_CYCLE`; a second cycle with nothing new upserts nothing).
  - `tool_events_alone_move_the_cursor_and_open_nothing` (a `tool_result` at seq 8: `Fakes::opened` unchanged, head
    8).
  - `a_failed_incremental_pass_keeps_the_transcript_cursor` (`Counting.fail`; the next cycle indexes the event).
  - `a_free_chats_events_are_never_indexed_by_the_job`.
  - Existing M2 job tests pass; a count an extra read moves is adapted with a comment.
- **Validate**:
  - `cargo nextest run -p htui --all-features --lib -E 'test(/^concepts::/)'`;
  - `cargo nextest run -p htui-core --all-features --lib -E 'test(/^model::indexer::/)'`;
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^qdrant_worker::/)'` (live);
  - `cargo test -p htui --all-features --test it --no-run`;
  - clippy, both forms, on `-p htui-core -p htui`;
  - `cargo fmt -p htui-core -p htui --check`;
  - `bash scripts/gate.sh --only doc`.

### T5: Hit rows, `--search-items --json` and the docs (tests first)

- **Depends on**: T1, T3 (T4 only for file order in `concepts.rs`).
- **Action**: D12's display half, D15 (people and MCP docs).
  - **Place words**: `format_hit` and `hit_row` replace the `_ => "item"` arm with explicit arms; the wording is
    shared through one `pub fn place_word(hit: &Hit) -> String` in `concepts.rs` that `hit_row` calls, so the two
    cannot drift. The existing resolution/withdrawn suffix logic is kept.
  - **`state_cmd.rs`**: `HitDoc` gains `by`, `phase`, `event_kind` (`Option<String>`, printed `null`, D12); the
    `place` field doc names `note` and `transcript`.
  - **README "Search"**: "Each result says what matched" gains notes (marked person or agent) and run transcripts
    (prompt, follow-up, agent text, plan, with the step's phase); Enter on one opens its item or its step's run.
  - **`docs/htui-cli.md` `search`**: an example hit of each new place and the three fields in the field list.
  - **`docs/htui-mcp.md` `search_concepts`**: "Notes and run transcripts are indexed for people's searches but not
    returned by `search_concepts` yet."
- **Tests first**:
  - `concepts::tests::notes_and_transcripts_print_their_author_and_phase`: `note (person)`, `note (agent)`,
    `agent text (implement)`, `prompt (plan)`, `follow-up (chat)`, `plan (review)`;
  - `ui::overlay::concepts_search::tests::a_hit_row_names_a_notes_author_and_a_transcripts_phase`;
  - `state_cmd::tests::search_json_carries_by_phase_and_event_kind`;
  - `search_online.snap` moves by the three `null` fields only;
  - `tests/it/concepts_search.rs`:
    - `a_note_is_found_and_enter_reveals_its_item` (query `snapshot sizes fixed`: row `FEAT-1 note (person)`;
      Enter selects `FEAT-1`);
    - `a_transcript_event_is_found_and_enter_opens_its_step` (query `scaffold seam`: row `prompt (plan)`; Enter
      opens `FEAT-1`'s Runs sub-tab with the cursor on `STEP_PLAN`; new snapshot `transcript_hit`);
    - `decisions_leave_out_notes_and_transcripts`;
  - T3's moved `hits`/`hits_80` snapshots now show the place words: re-review, diff limited to those rows.
- **Validate**:
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^concepts_search::/)'`;
  - `cargo nextest run -p htui --all-features --lib -E 'test(/^concepts::/) |
    test(/^ui::overlay::concepts_search::/) | test(/^state_cmd::/)'`;
  - `cargo insta test -p htui --all-features --check`;
  - clippy, both forms, on `-p htui`;
  - `cargo fmt -p htui --check`;
  - `git diff --check README.md docs/htui-cli.md docs/htui-mcp.md`;
  - `bash scripts/gate.sh --only doc`.

## Validation

```bash
# main thread, once after the lane (sandbox; Qdrant on its tmpfs, so the live suites run)
bash scripts/gate.sh
```

Bookkeeping after the lane (not a task):
- `HANDOFF.md`: the pins line gets `INDEX_CHANGES_CASES` 13; the MOD-112 entry notes M3 landed.
- The PRD's M3 row goes `complete` and its open question "transcript chunking" is ticked (D5).
- The D5 volume query is owed on the host's dev database; MOD-162's workspace rerun now has notes and transcripts to
  measure.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| First fill after schema 4 embeds every transcript (≈1 h per 1 000 steps, D5 estimate) | High | Collections are refilled items-first (D10's second loop); leases are renewed throughout (`while_renewing`); four kinds, 8 KiB cap; measured on the host |
| Plan updates of a turn arrive between cycles and the older plan is briefly indexed | Certain | Overwritten by id on the next pass (D4) |
| A half-written event (some chunks upserted) is not detected by the reconcile (in step by `seq`) | Low | An event's points go in one upsert call (D10); a schema bump rebuilds all |
| A blank or credential-bearing event is re-fetched by every reconcile (it has no point to be "in step") | Low | Cheap keyed read; noted |
| `item_note` has no `created_at` index; the notes arm scans the table each cycle | Low | Same as `document` (MOD-159 residue); an index is a later migration if `EXPLAIN` shows it |
| A note writer's clock lags the database by more than the overlap | Low | The reconcile is the backstop (D8) |
| Agents reach note snippets unscrubbed before M4 adds scrubbing | Low | M3 filters both types out of `search_concepts` (D13); M4 must scrub snippets first |
| A test pins a hit list or point count that the demo's notes and transcripts move | Medium | T3 owns those ripples and adapts with comments; `decisions_project.snap` must not move |
| T2's new `query!` macros break `htui-store` builds before their `.sqlx` entries exist | Medium | Serial lane; T2 prepares `.sqlx` before handing over |

## Acceptance

- [ ] All tasks complete, each with its own commits
- [ ] Sandbox gate green (`bash scripts/gate.sh`), live Qdrant suites included
- [ ] `INDEX_CHANGES_CASES` (13) green on `MemStore` and `PgStore`
- [ ] A note and a transcript event appended after a reconcile are indexed within one cycle (T4); tool calls,
      tool results, thoughts and free chats never are (T2, T3)
- [ ] `Ctrl+F` and `--search-items` find both, marked by author, and Enter opens the item or the step (T5)

## Open questions for the maintainer

None blocking. Plan choices the maintainer may revisit:
- Per event over per turn (D5).
- The 8 KiB cap, which keeps only a prompt's first 8 KiB (D4).
- Leaving out a note that carries a credential instead of indexing it masked (D7).
- Notes and transcripts outside the decisions filter (D1).

One observation for M4, not a question: prompts are htui-assembled from the item, its documents and its neighbours,
so their points largely repeat text already indexed. ANA-37 §7.2 settled that prompts are indexed; MOD-162's rerun
can show whether they earn their share of the volume.

## Verified claims

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `PointType` is `Item \| Document \| Requirement` with `as_str`/`parse`; `PAYLOAD_SCHEMA` is 3 | true | `htui-store/src/vector.rs:96-127`, `:52-56` |
| C2 | `Subject` (3 variants) and `Owner` (3 variants) have exhaustive accessor matches; `point_type()`/`id()` match subject × document | true | `vector.rs:129-254`, `:288-318` |
| C3 | Point ids are SHA-256-derived UUID v8 with a domain prefix (`document_point_id`, `requirement_point_id`) | true | `vector.rs:320-342` |
| C4 | Every `PAYLOAD_SCHEMA` test is relative (`± 1`) or reads the constant; nothing pins `3` | true | `vector.rs:2159-2278`; `htui-store/tests/it/qdrant_live.rs:528, 869, 891, 948, 991, 1140`; text search `PAYLOAD_SCHEMA` (37 hits) |
| C5 | `payload`, `owner_of`, `indexed_point`, `hit` dispatch by type; an unknown stored type drops the point | true | `vector.rs:601-749` |
| C6 | A filter on `status` or `resolution` fails a point without the key; `MemVectorStore` mirrors it | true | `vector.rs:751-794`, `:1636-1647` |
| C7 | Payload indexes are `type`, `project_id`, `status`, `resolution`, `item_id` | true | `vector.rs:980` |
| C8 | `Hit` has 8 fields and is built by full literal in about 27 test sites across `htui` and `htui-bench` | true | `vector.rs:398-417`; `concepts.rs:1799, 1906-1930, 2191`; `state_cmd.rs:1495-1514`; `concepts_worker.rs:3850, 3868`; `ui/overlay/concepts_search.rs:919-2300` (12); `htui-bench/src/types.rs:360, 373, 381` |
| C9 | `IndexedPoint` is built only in `indexed_point` and `MemVectorStore::indexed` | true | text search `IndexedPoint {` (3 hits: `vector.rs:346, 720, 1614`) |
| C10 | `VectorStore` has `upsert`, `delete`, `indexed`, `search`; implementors are `QdrantStore`, `MemVectorStore` and `concepts.rs`'s test `Counting` | true | `vector.rs:421-431`, `:1474`, `:1588`; `htui/src/concepts.rs:2634` |
| C11 | `indexed(project)` scrolls every point of the project; `sync_changes` reads it once per listed project | true | `vector.rs:1516-1545`; `vector_sync.rs:281-289` |
| C12 | `Indexer::sync`/`sync_changes` take `read: &impl ReadStore`; `Held::read` matches `Owner` exhaustively | true | `vector_sync.rs:200-205`, `:273-279`, `:358-371` |
| C13 | `chunk_markdown` splits at `#`/`##` and by length; `MAX_CHUNK_CHARS` 2000; `UPSERT_BATCH` 256 | true | `vector_sync.rs:45-50`, `:706-731` |
| C14 | `SyncReport` is built by full literal in four `htui` tests | true | `concepts.rs:2513`; `ui/overlay/concepts_search.rs:1735, 1762, 2156` |
| C15 | Full `ProjectChanges { … }` literals exist in `vector_sync.rs` tests and `conformance.rs` | true | `vector_sync.rs:1946-1962`; `conformance.rs:4978, 5005, 5044, 5136` (`changed_items` `:4829-4834` uses `..default`) |
| C16 | `Indexer::sync` callers read through `MemStore`, `PgStore`/`IndexSource` and `Backend` | true | `concepts.rs:437, 1103`; `concepts_worker.rs:1070, 1334, 1390`; `state_cli_pg.rs:1050`; text search `Indexer::sync(` in `htui-bench`: none |
| C17 | `IndexChangesStore` (2 methods) is implemented by `MemStore` and `PgStore` only; `Backend` implements `IndexerLeaseStore` with an offline refusal | true | `store/index_changes.rs`; `mem.rs:14504`; `pg/index_changes.rs:25`; `backend.rs:1072-1091` |
| C18 | `IndexCursor { rows }` derives `Copy`; MOD-159 reserved `transcripts: Option<(StepId, i64)>` | partial | `model/indexer.rs:127-145`; `.claude/plans/mod-159-m2-freshness.plan.md:30-33`. A single pair cannot cursor many steps (random step UUIDs, `seq INTEGER`), so D11 uses a per-step map |
| C19 | The job uses `IndexCursor` in `Held`, `changes_since`, `pass_done` and the `cursor_of` test helper | true | `concepts.rs:648, 1134-1148, 1206-1211, 3393` |
| C20 | `INDEX_CHANGES_CASES` is 7, pinned in `mem_store.rs` and `pg_conformance.rs`, chained in `case_names_are_unique` | true | `conformance.rs:4642-4650`, `:48577`; `mem_store.rs:182`; `pg_conformance.rs:295` |
| C21 | `index_changes` is one `UNION` of four arms on Pg; Mem's `State.index_changes` mirrors it | true | `pg/index_changes.rs:33-87`; `mem.rs:14521-14566` |
| C22 | `item_note` is append-only with `created_at`, indexed `(item_id, created_at)`; writers bind `created_at` | true | `migrations/0001_init.sql:374-383`, `:569-571`; `pg/write.rs:12332, 13118`; `.sqlx/query-61feafbe….json` |
| C23 | `session_event` PK is `(run_step_id, seq)`, `seq INTEGER`, `chk_event_kind`; `at` is the box's clock | true | `0001_init.sql:513-530` |
| C24 | `run.item_id` is NULL for a free chat; `run_step` is unique on `(run_id, …)`; `idx_run_project_status` exists | true | `0001_init.sql:447-466`, `:472-494`; `model/run.rs:291`, `:382` |
| C25 | No migration is needed; the last is `0045` | true | `ls crates/htui-store/migrations` (ends `0045_run_collect_local_tip.sql`); D9 |
| C26 | `.sqlx` holds 612 entries | true | `ls crates/htui-store/.sqlx \| wc -l` = 612 |
| C27 | `EventKind::is_transcript` and `SessionEvent::transcript_text` exist; `EventKind`/`EventRole` are `Copy + Hash + FromStr` | true | `model/event.rs` (`impl EventKind`, `impl SessionEvent`); `model/mod.rs:25-78` (`str_enum!` derives) |
| C28 | `Note.via_step_id` marks an MCP note; the demo has two person notes on `FEAT-1` | true | `model/note.rs`; `fixtures.rs:1384-1405` |
| C29 | Demo `STEP_PLAN` (`RUN_1`, `FEAT-1`, phase `plan`) holds seqs 0 prompt, 1 assistant_text, 2 thought, 3 tool_call, 4 tool_result, 5 plan, 6 usage, 7 done | true | M2 plan C20 (`fixtures.rs:1661-1666, 1780, 2005-2099`); `model/event.rs` test `transcript_text_reads_text_and_renders_plan_entries` |
| C30 | `append_events(StepFence::Unleased, ..)` writes to a run with no lease owner; demo runs have none | true | `store/traits.rs:5361-5368`; `mem.rs:2960-2992` (fence via `lease_owners`, unloaded by the demo); text search `lease_owner` in `pg/demo.rs`: none |
| C31 | `start_chat_run` creates an item-less chat run and step | true | `model/run.rs:482-509`; `store/traits.rs:770` |
| C32 | `MinimalScrubber::new([])` masks nothing and fails closed on the pattern rules | true | `htui-core/src/scrub.rs:201-235`; `Scrubber::scrub` doc `:162-180` |
| C33 | `Ctrl+F` and `--search-items` send no types and no statuses; decisions set `resolutions` | true | `concepts.rs:99-112` (`concepts::query`) |
| C34 | Enter's `target()` matches `Owner` exhaustively; an owner-document hit keeps the overlay open | true | `ui/overlay/concepts_search.rs:607-619`, notice `:93-94` |
| C35 | `RevealTarget::Step { item, key, run, step }` opens the item's Runs sub-tab at the step | true | `app/action.rs:167-194`; `ui/tabs/backlog/mod.rs:800-805`; `ui/tabs/backlog/navigation.rs:146-162` |
| C36 | `format_hit` and `hit_row` fall to `_ => "item"` for any other type | true | `concepts.rs:1753-1774`; `ui/overlay/concepts_search.rs:649-670` |
| C37 | `HitDoc.place` is `point_type.as_str()`; new fields and `place` values are additive under the versioning rule | true | `state_cmd.rs:928-958`; `docs/htui-cli.md:456-462` |
| C38 | `merge_hits` dedupes on `(point_type, owner, document, snippet)` | true | `concepts_worker.rs:102-116` |
| C39 | `concept_hit` matches `PointType` and `Owner` exhaustively; `McpSearch::search` passes the tool's types (empty = all) | true | `htui/src/mcp_search.rs:38-56`, `:73-93` |
| C40 | `htui-mcp` tests use `"note"` as an unknown type | true | `htui-mcp/tests/it/tools_search.rs:394-433`; `htui-mcp/src/search.rs:148` |
| C41 | `search_concepts` snippets are returned unscrubbed today | true | `docs/htui-mcp.md:144-146`, `:234` |
| C42 | `htui-bench`'s `point_counts` matches `PointType` exhaustively, and the bench builds its own points | true | `htui-bench/src/corpus.rs:140-150`; text search `Indexer::` in `crates/htui-bench`: none |
| C43 | The `hits` snapshot's query `postgres store cache` matches demo transcript text ("store") | true | `htui/tests/it/snapshots/it__concepts_search__hits.snap:14`; `model/event.rs` test texts ("…against the store seam.", "[in_progress] Fix the store seam") |
| C44 | `index_under_leases` is bound `ReadStore + IndexerLeaseStore`; `IndexSource` is `ReadStore + IndexChangesStore` | true | `concepts.rs:399-412`, `:535-544` |
| C45 | ANA-37 measured 120.7 ms per embedded point (1 081 points in 130.5 s) | true | `docs/ANA-37.md:490-491` |
| C46 | The sandbox database holds no events, notes or steps to measure | true | `psql -h localhost -p 5439 -U postgres`: `htui_sqlx` and `htui_tmpl_…` count 0 in `session_event`, `item_note`, `run_step`; `postgres` has no schema |
| C47 | The worker doc's index-job bullets sit at `docs/htui-worker.md:473-491` | true | `sed -n 466,492p docs/htui-worker.md` |
