# MOD-162 M3 Plan — Agent trial at workspace scale

Origin: `.claude/prds/mod-162-retrieval-benchmark.prd.md` (Milestone 3), `docs/ANA-37.md` §5.6–§5.10, §11 P5.
Base commit: `c67097fee` (`main`).
Status: done (implemented inline after `run_workflow` plan-execute deadlock; reviewed by headless `gemini-4-neon-high` `rust-reviewer` with R1 fix round `154341d1d`).

## Maintainer Decisions (2026-11-29)

1. **Runs per arm**: Default `3` runs per arm (configurable via `--runs N`, `N >= 1`), addressing ANA-37 §5.9's single-run zero-variance threat.
2. **Grading protocol**: Deterministic automated grader over structured JSON agent answers (`found_ids`, `confidence`, `reasoning`) scoring ANA-37 §5.6 **lenient** and **strict**, with **host-counted MCP tool calls** (eliminating self-reported counts) and an optional `grades-override.json` manual adjudication file.
3. **Arm execution & corpus scope**: Full `htui-bench` trial harness using the real `htui-mcp` host (`McpHost`), toggling `search_concepts` between Arm A (MCP read tools only) and Arm B (MCP read tools + `search_concepts`), isolated per-task sessions, CLI agent runner (`claude`, `agy`, or custom command) + deterministic `StubAgent` adapter for automated tests, and a frozen fixture task set against a seeded multi-project corpus exceeding `ITEM_QUERY_LIMIT_MAX` (50) and `READ_BUDGET` (48 KiB). Live LLM trial runs remain manual like M1/M2.

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| `ToolScope` with `item_id: None`, `output_kind: None`, `command_queue: false`, `transport: Transport::Acp`, `toolbox_writes: false`, `coordinator: None` advertises ONLY `box_profile`, `item_query`, `item_read`, `document_read`, `requirement_query`, `requirement_read`, plus `search_concepts` iff `caps.search` is `true` (zero write tools) | Verified | `grep -n "advertised:" crates/htui-mcp/src/tools/*.rs` + `requirement_propose.rs:132-135` |
| `McpHost<H>` takes `H: WorkerHost`; `PgStore` and `Backend::memory(MemStore)` both implement `WorkerHost` | Verified | `crates/htui-store/src/worker.rs:1707,1829`, `crates/htui-store/src/backend.rs:98` |
| `McpHost::with_search(Arc<dyn ConceptSearch>)`, `McpHost::with_binary(PathBuf)`, `McpHost::client(token)` exist | Verified | `crates/htui-mcp/src/host.rs:282,305,343` |
| `htui_mcp::relay(&addr, &token, stdin, stdout)` exists and `ENV_ADDR`/`ENV_TOKEN`/`Address`/`Token` are re-exported | Verified | `crates/htui-mcp/src/lib.rs:25,33,36`, `crates/htui-mcp/src/channel.rs:355` |
| `ITEM_QUERY_LIMIT_MAX = 50` and `READ_BUDGET = 48 * 1024` | Verified | `crates/htui-core/src/reads.rs:38,55` |
| `htui-mcp`, `htui-orch`, `htui-agent` are in `[workspace.dependencies]` | Verified | `Cargo.toml:55-58` |
| `crates/htui-agent/tests/extensibility.rs` forbids the literal `"z" + "eta"` anywhere under `crates/` | Verified | `crates/htui-bench/src/queries.rs:15-17` |
| Host test Postgres (`:5440`) and Qdrant (`:6336`) are listening | Verified | `ss -ltn \| grep -E ':5440\|:6336'` + `compose.yaml:75-83` |
| Task file ownership is disjoint except additive `trial/mod.rs` declarations across T2→T3→T4 (serial lane) | Verified | T1: `htui-mcp/src/{host,lib}.rs`; T2: `htui-bench/Cargo.toml`, `lib.rs`, `trial/{mod,tasks,fixture}.rs`, `queries/trial-workspace-fixture.json*`; T3: `trial/{mod,grader,report}.rs`; T4: `trial/{mod,search,runner}.rs`, `main.rs`, `docs/htui-bench.md` |

## Shared Decisions

- **D1 (No M1/M2 breakage):** Keep M1/M2 commands (`run`, `validate`, `freeze`, `compare`), query sets (`ana37-r2.json`, `workspace-fixture.json`), and `results.json` unchanged.
- **D2 (Read-only `ToolScope` & real `McpHost`):** Every trial session opens a fresh `ToolLease` with `item_id: None`, `output_kind: None`, `command_queue: false`, `transport: Transport::Acp`, `toolbox_writes: false`, `coordinator: None`, `workspace_id: Some(workspace_id)`, `project_id: anchor_project_id`. Arm A omits `.with_search(...)`; Arm B attaches `BenchConceptSearch`. `htui-bench mcp` runs `htui_mcp::relay` so `McpHost::with_binary(current_exe)` needs no separate `htui` binary.
- **D3 (Host-counted MCP calls):** `htui-mcp` exposes `ToolCallEvent`, `CallObserver`, and `McpHost::with_observer` (default `None`, strictly additive). Every `tools/call` emits one event with tool name, `duration_ms`, `is_error`, `refused`, and `response_bytes`.
- **D4 (Frozen task sets & >1-read fixture):** `TrialTaskSet` is hash-frozen with `<file>.sha256` (reusing `queries::sha256_hex` and sidecar logic, refusing `FORBIDDEN_LITERAL` `"z" + "eta"`). `seed_trial_fixture()` seeds 3 member projects (`alpha`, `beta`, `gamma` + `@platform`) with 135 items (45 per project, > 2.5× `ITEM_QUERY_LIMIT_MAX = 50` and > `READ_BUDGET = 48 KiB`), documents, requirements, and notes. Enable `htui-core = { workspace = true, features = ["demo"] }` in `htui-bench/Cargo.toml` (matching `crates/htui/Cargo.toml:36`) so `--fixture` compiles in both default-features and `--all-features` builds. Never use the forbidden word (`"z" + "eta"`) anywhere in code, fixtures, or JSON.
- **D5 (Deterministic grading & overrides):** `AgentAnswer { found_ids, confidence, reasoning }` parsed from raw JSON or a fenced ` ```json ` block. `CONFIDENCE_THRESHOLD = 0.5`. Case-insensitive exact `CorpusId` matching (`<slug>:<key>`, `<slug>:DEC:<key>`, `<slug>:DOC:<kind>`).
  - Lenient: for `DuplicateCheck`/`VocabMismatch`, `primary_target` present in `found_ids` AND (if `confidence > 0.5`, no ID outside `expected_targets`); for `NoneExists`, `found_ids.is_empty() || confidence <= 0.5`.
  - Strict: for `DuplicateCheck`/`VocabMismatch`, all `expected_targets` present in `found_ids` AND (if `confidence > 0.5`, no ID outside `expected_targets`); for `NoneExists`, `found_ids.is_empty()`.
  - `trap_hit`: `confidence > 0.5` and any `traps` ID in `found_ids`.
  - Optional `grades-override.json` overrides `(task_id, arm, run_index)` lenient/strict with a required `reason`.
- **D6 (No DSN/secret leakage, `#![warn(missing_docs)]`):** Every `pub` item in `htui-mcp` and `htui-bench` has doc comments. Never print DSNs, API keys, or session tokens.

## Tasks

### T1: Host-side MCP call observer in `htui-mcp`

- **Depends on**: none
- **Files**: `crates/htui-mcp/src/host.rs`, `crates/htui-mcp/src/lib.rs`
- **Check**: `cargo test -p htui-mcp --all-features --lib host::`

Add a strictly additive, host-side `CallObserver` hook to `McpHost` so `htui-bench` counts every MCP tool call accurately without relying on agent self-reporting:

1. In `crates/htui-mcp/src/host.rs`:
   - Add `#[derive(Debug, Clone, PartialEq, Eq)] pub struct ToolCallEvent { pub tool: String, pub duration_ms: u64, pub is_error: bool, pub refused: bool, pub response_bytes: usize }`.
   - Add `pub trait CallObserver: Send + Sync { fn on_call(&self, event: &ToolCallEvent); }`.
   - Add `observer: Option<Arc<dyn CallObserver>>` to `Config` (default `None` in `McpHost::new`) and `Session` (copied on `open_session`).
   - Add `#[must_use] pub fn with_observer(self, observer: Arc<dyn CallObserver>) -> Self` on `McpHost<H>`.
   - Helper `fn notify_observer<S>(session: &Session<S>, event: ToolCallEvent)` that invokes `if let Some(obs) = &session.observer { obs.on_call(&event); }`.
   - In `Served::call`, record `let started = std::time::Instant::now();` and emit `ToolCallEvent` on every path:
     - `session.has_ended()` -> `is_error: true, refused: false, response_bytes: "session ended".len()`.
     - `!session.advertised().any(|def| def.name == name)` -> `is_error: true, refused: true, response_bytes: 0` before returning `Err(CallRefused(...))`.
     - `session.cancel.cancelled()` -> `is_error: true, refused: false, response_bytes: "session ended".len()`.
     - `tools::dispatch(...)` -> `Ok(value)`: `let text = value.to_string(); is_error: false, refused: false, response_bytes: text.len()`; `Err(ToolError(reason))`: `is_error: true, refused: false, response_bytes: reason.len()`.
   - Also check `Bound::call`: when `self.served()` is `None`, the session is already unregistered/ended so no `Session` exists to observe.
2. In `crates/htui-mcp/src/lib.rs`:
   - Re-export `pub use host::{CallObserver, McpClient, McpHost, ToolCallEvent};`.
3. Add unit tests in `crates/htui-mcp/src/host.rs` using `McpHost::new(Backend::memory(MemStore::demo()))` + `.with_observer(...)` and `host.client(&token)` verifying:
   - Successful `item_query` emits `ToolCallEvent { tool: "item_query", is_error: false, refused: false, response_bytes > 0, .. }`.
   - Erroring `item_read` (e.g., unknown/bad args) emits `ToolCallEvent { tool: "item_read", is_error: true, refused: false, response_bytes > 0, .. }`.
   - Unadvertised `search_concepts` (when `with_search` is not set) emits `ToolCallEvent { tool: "search_concepts", is_error: true, refused: true, response_bytes: 0, .. }` and returns an RPC error.

```context
crates/htui-mcp/src/host.rs :: Config, Session, Served, McpHost, L156-215, L253-439
crates/htui-mcp/src/lib.rs :: L1-41
```

### T2: Trial task schema, freeze/verify, >1-read workspace fixture & frozen fixture tasks

- **Depends on**: T1
- **Files**: `crates/htui-bench/Cargo.toml`, `crates/htui-bench/src/lib.rs`, `crates/htui-bench/src/trial/mod.rs`, `crates/htui-bench/src/trial/tasks.rs`, `crates/htui-bench/src/trial/fixture.rs`, `crates/htui-bench/queries/trial-workspace-fixture.json`, `crates/htui-bench/queries/trial-workspace-fixture.json.sha256`
- **Check**: `cargo test -p htui-bench --all-features --lib trial:: -- --test-threads=1`

Build the frozen task set vocabulary, hash verification, >1-read multi-project workspace fixture, and frozen fixture task file:

1. `crates/htui-bench/Cargo.toml`:
   - Enable `htui-core = { workspace = true, features = ["demo"] }`.
   - Add `htui-mcp = { workspace = true }`, `htui-orch = { workspace = true }`, `htui-agent = { workspace = true }` to `[dependencies]`.
   - Ensure `cargo clippy -p htui-bench --all-targets` works both with and without `--all-features`.
2. `crates/htui-bench/src/lib.rs`:
   - Add `pub mod trial; // M3: agent A/B trial at workspace scale`.
3. `crates/htui-bench/src/trial/mod.rs`:
   - Declare `pub mod fixture;` and `pub mod tasks;`.
4. `crates/htui-bench/src/trial/tasks.rs`:
   - `pub const DEFAULT_TRIAL_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/queries/trial-workspace-fixture.json");`
   - `#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum TrialTaskClass { DuplicateCheck, VocabMismatch, NoneExists }` (with `ALL`, `as_str`, `label`).
   - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(deny_unknown_fields)] pub struct TrialTask { pub id: String, pub class: TrialTaskClass, pub prompt: String, pub primary_target: Option<CorpusId>, pub expected_targets: Vec<CorpusId>, #[serde(default)] pub traps: Vec<CorpusId>, #[serde(default)] pub notes: String }`
   - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(deny_unknown_fields)] pub struct TrialTaskSet { pub set: String, pub corpus_ref: String, pub tasks: Vec<TrialTask> }`
   - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct FrozenTrialTasks { pub path: PathBuf, pub sha256: String, pub set: TrialTaskSet }`
   - Reuse `crate::queries::{sha256_hex, sidecar_path, sidecar_line, check_frozen}` for `read_verified(path: &Path) -> anyhow::Result<FrozenTrialTasks>` and `freeze(path: &Path, force: bool) -> anyhow::Result<String>`.
   - `validate_shape(set: &TrialTaskSet) -> anyhow::Result<()>`: checks non-empty `set.set`, `set.corpus_ref`, `set.tasks`; gap-free IDs `t01..=tNN`; non-empty `prompt`; forbids the extensibility forbidden literal (`concat!("z", "eta")`) anywhere in serialized text; for `NoneExists`, `primary_target.is_none()` and `expected_targets.is_empty()`; for `DuplicateCheck`/`VocabMismatch`, `primary_target` is `Some(p)` and `expected_targets.contains(p)`.
   - `check_targets(corpus: &Corpus, set: &TrialTaskSet) -> anyhow::Result<()>`: verifies every `primary_target`, `expected_targets`, and `traps` ID is in `corpus.ids()`.
5. `crates/htui-bench/src/trial/fixture.rs`:
   - `pub async fn seed_trial_fixture() -> (MemStore, WorkspaceSummary)`: seeds workspace `platform` with 3 member projects (`alpha`, `beta`, `gamma`) plus `@platform` scope row, 135 items total (45 per project, so a single `item_query` call at `ITEM_QUERY_LIMIT_MAX = 50` cannot see the backlog and reading items across projects exceeds `READ_BUDGET = 48 KiB`), realistic closed decisions (`<slug>:DEC:<key>`), requirements, owner docs (`<slug>:DOC:<kind>`), and item notes (`<slug>:<key>#note:<n>`), plus planted near-miss distractors/traps.
   - Make sure NO text in `fixture.rs` or `trial-workspace-fixture.json` uses the forbidden literal (`"z" + "eta"`).
6. `crates/htui-bench/queries/trial-workspace-fixture.json` + `.sha256`:
   - Author 18 tasks (`t01..=t18`): 7 `duplicate_check`, 6 `vocab_mismatch`, 5 `none_exists` spanning `alpha`, `beta`, `gamma`, and `@platform` (including closed decisions, owner docs, requirements, notes, and planted traps), using `corpus_ref: "workspace:platform"`.
   - Write the matching `.sha256` sidecar using `sha256sum` format (`<64-hex>  trial-workspace-fixture.json`).
7. Unit tests in `tasks.rs` and `fixture.rs`:
   - Shape validation, hash mismatch refusal, unknown target detection.
   - `seed_trial_fixture()` builds a corpus with `>= 135` items, and calling `htui_core::reads::item_query` with limit `50` returns `next_cursor.is_some()` (proving the corpus does not fit one read).
   - `read_verified(Path::new(DEFAULT_TRIAL_FILE))` + `check_targets(&corpus, &frozen.set)` succeeds cleanly.

```context
crates/htui-bench/Cargo.toml
crates/htui-bench/src/lib.rs
crates/htui-bench/src/queries.rs :: sha256_hex, sidecar_path, sidecar_line, check_frozen, load_frozen
crates/htui-bench/src/workspace_corpus.rs :: build_from_store, seed_workspace_into, seed_workspace_fixture
```

### T3: Deterministic trial grader, manual overrides & trial statistics/report

- **Depends on**: T2
- **Files**: `crates/htui-bench/src/trial/mod.rs`, `crates/htui-bench/src/trial/grader.rs`, `crates/htui-bench/src/trial/report.rs`
- **Check**: `cargo test -p htui-bench --all-features --lib trial:: -- --test-threads=1`

Implement the deterministic grader, manual override loader, and multi-run statistical aggregation + Markdown report:

1. `crates/htui-bench/src/trial/mod.rs`:
   - Add `pub mod grader;` and `pub mod report;`.
2. `crates/htui-bench/src/trial/grader.rs`:
   - `pub const CONFIDENCE_THRESHOLD: f64 = 0.5;`
   - `#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum TrialArm { #[serde(rename = "a")] ArmA, #[serde(rename = "b")] ArmB }` (with `as_str`, `label`).
   - `#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)] pub struct AgentAnswer { pub found_ids: Vec<String>, pub confidence: f64, pub reasoning: String }`
   - `pub fn parse_agent_answer(raw: &str) -> Result<AgentAnswer, String>`:
     - Tries `serde_json::from_str` on trimmed `raw`, else extracts the last fenced ` ```json ... ``` ` or ` ``` ... ``` ` block, else returns an `Err` describing why it failed.
     - Validates `confidence.is_finite() && (0.0..=1.0).contains(&confidence)`.
   - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(deny_unknown_fields)] pub struct GradeOverride { pub task_id: String, pub arm: TrialArm, pub run_index: usize, pub lenient: bool, pub strict: bool, pub reason: String }`
   - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(deny_unknown_fields)] pub struct GradeOverridesFile { pub overrides: Vec<GradeOverride> }`
   - `pub fn load_overrides(path: &Path) -> anyhow::Result<Vec<GradeOverride>>`: validates non-empty `reason` and no duplicate `(task_id, arm, run_index)`.
   - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] pub struct TaskGrade { pub lenient: bool, pub strict: bool, pub trap_hit: bool, pub parse_error: Option<String>, pub overridden: Option<String> }`
   - `pub fn grade_task(task: &TrialTask, raw_output: &str, override_entry: Option<&GradeOverride>) -> (Option<AgentAnswer>, TaskGrade)`:
     - Case-insensitive exact ID matching (`id.trim().eq_ignore_ascii_case(target.as_str())`), deduplicating `found_ids` case-insensitively when checking extras.
     - Implements D5 rules for `DuplicateCheck`, `VocabMismatch`, and `NoneExists`.
     - Parse failure sets `lenient = false, strict = false, trap_hit = false, parse_error = Some(...)` (unless overridden).
     - If `override_entry` is `Some(ov)`, sets `lenient = ov.lenient`, `strict = ov.strict`, `overridden = Some(ov.reason.clone())`.
3. `crates/htui-bench/src/trial/report.rs`:
   - `pub const TRIAL_RESULTS_SCHEMA: u32 = 1;`
   - `ToolCallSummary { pub total: usize, pub non_error: usize, pub errors: usize, pub refused: usize, pub total_response_bytes: usize, pub by_tool: BTreeMap<String, usize> }`
   - `TaskRunRecord { pub arm: TrialArm, pub run_index: usize, pub task_id: String, pub class: TrialTaskClass, pub raw_output: String, pub parsed_answer: Option<AgentAnswer>, pub grade: TaskGrade, pub calls: ToolCallSummary, pub wall_ms: u64, pub error: Option<String> }`
   - `TrialMeta { pub started_at: DateTime<Utc>, pub finished_at: DateTime<Utc>, pub workspace: String, pub task_set: String, pub task_file: String, pub task_sha256: String, pub runs_per_arm: usize, pub agent_label: String, pub corpus_docs: BTreeMap<String, usize>, pub corpus_points: PointCounts, pub htui_commit: String, pub htui_dirty: Option<bool> }`
   - `TrialResults { pub schema: u32, pub meta: TrialMeta, pub tasks: Vec<TrialTask>, pub records: Vec<TaskRunRecord> }`
   - `pub fn regrade(results: &mut TrialResults, overrides: &[GradeOverride]) -> anyhow::Result<()>`
   - `pub fn summarize(results: &TrialResults) -> TrialSummary`:
     - Per-arm, per-class & overall pooled lenient/strict counts + Wilson 95% intervals (`metrics::wilson_interval`).
     - Per-run pass-count distribution per arm (min, mean, max, sample stddev across `runs_per_arm`).
     - Exact paired two-sided McNemar (`metrics::mcnemar_exact`) over `(run_index, task_id)` pairs between Arm A and Arm B for both lenient and strict.
     - Trap-hit count, parse-error count, execution-error count.
     - Host-counted MCP tool call totals, mean calls per task, per-tool call counts (`by_tool`), and response bytes.
     - Wall-clock latency p50 / p95 (`metrics::percentile`).
   - `pub fn write(results: &TrialResults, out_dir: &Path) -> anyhow::Result<()>` (writes `trial_results.json` and `trial_report.md`) and `pub fn render_markdown(results: &TrialResults, summary: &TrialSummary) -> String`.
4. Unit tests in `grader.rs` and `report.rs` covering JSON extraction (raw, fenced, bad JSON, out-of-range confidence), lenient/strict/trap across all 3 classes, override validation/regrading, variance + McNemar calculation, and Markdown rendering.

```context
crates/htui-bench/src/trial/mod.rs
crates/htui-bench/src/trial/tasks.rs
crates/htui-bench/src/metrics.rs :: wilson_interval, mcnemar_exact, percentile
crates/htui-bench/src/corpus.rs :: PointCounts
```

### T4: MCP arm host, `BenchConceptSearch`, agent runner (`CliAgent` + `StubAgent`), CLI & docs

- **Depends on**: T1, T2, T3
- **Files**: `crates/htui-bench/src/trial/mod.rs`, `crates/htui-bench/src/trial/search.rs`, `crates/htui-bench/src/trial/runner.rs`, `crates/htui-bench/src/main.rs`, `docs/htui-bench.md`
- **Check**: `cargo test -p htui-bench --all-features -- --test-threads=1`

Wire the real `McpHost`, `BenchConceptSearch`, agent runner, CLI subcommands, docs, and end-to-end tests:

1. `crates/htui-bench/src/trial/mod.rs`:
   - Add `pub mod search;` and `pub mod runner;`.
2. `crates/htui-bench/src/trial/search.rs`:
   - `pub struct BenchConceptSearch<E: DenseEmbedder>(Arc<QdrantStore<E>>);` implementing `htui_mcp::search::ConceptSearch` (`offered() -> true`, maps `ConceptQuery` to `SearchQuery` with the 6 `AGENT_TYPES` when `query.types.is_empty()` and `Hit` to `ConceptHit` mirroring `crates/htui/src/mcp_search.rs`).
   - `pub async fn index_trial_collection<E: DenseEmbedder>(qdrant: &QdrantSettings, collection: &str, embedder: E, corpus: &Corpus) -> anyhow::Result<Arc<QdrantStore<E>>>` (validates `collection.starts_with("htui_bench")`, deletes existing collection via raw `qdrant_client::Qdrant`, creates via `QdrantStore::connect_to`, upserts points in chunks of 64).
3. `crates/htui-bench/src/trial/runner.rs`:
   - `pub const DEFAULT_RUNS_PER_ARM: usize = 3;`
   - `pub const DEFAULT_TASK_TIMEOUT_SECS: u64 = 180;`
   - `AgentRequest`, `AgentOutcome`, and `pub trait TrialAgent: Send + Sync`:
     `fn label(&self) -> String;`
     `fn run_task(&self, req: AgentRequest) -> Pin<Box<dyn Future<Output = anyhow::Result<AgentOutcome>> + Send + '_>>;`
   - `CliAgent`: supports `AgentBackend::Claude { model: Option<String> }`, `AgentBackend::Agy { model: Option<String> }`, `AgentBackend::Custom { command: String }`. Writes a per-task temporary MCP config JSON (`{"mcpServers": {"htui": {"command": ..., "args": ["mcp"], "env": {...}}}}`) with `0600` permissions on Unix, invokes the CLI non-interactively with strict timeout (`tokio::time::timeout` + `kill_on_drop(true)`), cleans up temp files.
   - `StubAgent<H: WorkerHost>`: connects in-process via `McpHost::client(&token)` (extracting `HTUI_MCP_TOKEN` from `req.mcp.env`), performs MCP `tools/list`, exercises `item_query` (Arm A) or `search_concepts` + `item_read` (Arm B), and returns valid `AgentAnswer` JSON.
   - `pub fn build_task_prompt(task: &TrialTask, workspace_slug: &str, arm: TrialArm) -> String`: instructs the agent to use only `htui` MCP tools, return slug-qualified IDs, and end with the exact JSON schema `{"found_ids": [...], "confidence": 0.0..1.0, "reasoning": "..."}`.
   - `pub async fn run_trial<H: WorkerHost, A: TrialAgent>(...) -> anyhow::Result<TrialResults>`:
     - Opens a fresh `ToolLease` per `(arm, run_index, task)` with the read-only `ToolScope` (D2), captures host-counted `ToolCallEvent`s via an `Arc<CallAccumulator>` attached to `McpHost::with_observer` (reset/scoped per task), calls `agent.run_task(...)`, records `TaskRunRecord`, grades via `grader::grade_task`, drops the lease immediately after each task.
     - Note: because `McpHost` shares one `CallObserver` across sessions, ensure the observer records `(tool, ...)` cleanly for the active sequential task (or tag/clear per task with a mutex `Vec<ToolCallEvent>` since tasks execute sequentially per arm/run, or key by an active slot).
4. `crates/htui-bench/src/main.rs`:
   - Add `Command::Mcp` (hidden from help or clearly documented) implementing the stdio MCP relay via `htui_mcp::relay` reading `ENV_ADDR` and `ENV_TOKEN`, printing nothing to stdout.
   - Add `Command::Trial(TrialCommand)` with `validate`, `freeze`, `run`, `grade`.
5. `docs/htui-bench.md`:
   - Add an `## Agent trial (M3)` section documenting the CLI commands, Arm A vs Arm B MCP tool sets, >1-read fixture, structured JSON output, host-counted calls, manual overrides, and live host run command.
6. Tests in `runner.rs` and `search.rs`:
   - End-to-end test over `Backend::memory(seed_trial_fixture())` + `StubAgent` (with an in-memory mock `ConceptSearch` on Arm B): verifies Arm A advertises 6 read tools (`box_profile`, `item_query`, `item_read`, `document_read`, `requirement_query`, `requirement_read`), Arm B advertises 7 tools (adding `search_concepts`), host-counted `CallObserver` counts match actual calls, `trial_results.json` and `trial_report.md` are written and `regrade` works.
   - Live Postgres + Qdrant wiring test (skips with a printed line when `HTUI_TEST_DATABASE_URL` or `HTUI_TEST_QDRANT_URL` is unset, using `HashEmbedder`, no model download): seeds a fresh test database/schema or workspace via `PgStore`? Wait — `PgStore::connect_to_test` / `htui_store::testkit` is in `htui-store` (`test-support`), OR `workspace_corpus::seed_trial_fixture` + `QdrantStore` (`HashEmbedder`) + `BenchConceptSearch` + `McpHost::new(Backend::memory(...)).with_search(...)` + `StubAgent` exercising real Qdrant `search_concepts` over `:6336` AND a separate `PgStore` read check against `:5440`! Verify how `run_with_wires_a_tiny_corpus` in `crates/htui-bench/src/run.rs` sets up its live test and follow that exact pattern.

```context
crates/htui-bench/src/trial/mod.rs
crates/htui-bench/src/main.rs :: Cli, Command, SetArgs, main
crates/htui-bench/src/run.rs :: check_scratch_names, load_embedder, collection_name
crates/htui/src/mcp_search.rs :: McpSearch, concept_hit
crates/htui-mcp/src/host.rs :: McpHost, CallObserver, ToolCallEvent
crates/htui-orch/src/tools.rs :: ToolScope, ToolHost
```
