# Plan: MOD-145 + MOD-106 — Plain-folder repos, repo-less runs, one primary repo

**Source PRD**: `.claude/prds/mod-145-folder-repos-and-repo-less-runs.prd.md`
**Selected Milestone**: all three (1 Repo kinds and one primary, 2 Runs over folders and no repos, 3 Edges and surfaces), one plan, one run
**Complexity**: Large
**Status**: implemented (2026-11-26, `85793cb9..ae0eadd5`, write-up `docs/decisions/mod/mod-145.md`); planned against `1e7e6235` on `hr/MOD-145`. **Fact-checked 2026-11-26: 73 claims, 3 FALSE, 11 PARTLY, all amended.** OQ-1/OQ-2 answers already recorded (below).
**Routing**: PRD path, run by `/handoff-run MOD-145` in the `hr/MOD-145` sandbox (HR_SANDBOX=1): Postgres 18.7 trust auth on
`localhost:5439` (`HTUI_TEST_DATABASE_URL=postgres://postgres@localhost:5439/postgres` is set), no docker, no git credentials.
Code navigation in this plan was done through Gortex (search/read/relations); snapshot and `.sqlx` counts were read off the files.

**Numbering.** Decisions are **P1–P24**, tasks **T1–T9**, claims **C1–C73**. ANA-35's sections are cited as `§7.2` etc.

## Open questions

Two, each changes the design and the tree cannot settle it. The plan is written on the recommended answer.
**Answered 2026-11-26 (maintainer): OQ-1 the workspace; OQ-2 no toggle here, MOD-148 owns it.**

- **OQ-1 — What does a cwd inside a workspace folder resolve to?** ANA-35 §7.2's table says "cwd → project: `--project`, or
  the workspace folder" for a repo-less project, but a workspace folder (MOD-147 D8, `~/workspaces/<slug>`) belongs to a
  *workspace*, not to a project, and several repo-less projects can share one. `htui status|waiting --cwd` already reads a
  whole workspace when no project is named (`state_target`'s `first_workspace`), and `--search-items` already has a
  workspace scope (MOD-147 M4 `workspace_search_scope`). **Recommended: the workspace.** A cwd that no checkout holds but a
  workspace folder of this box holds (deepest folder wins; checkouts still win over folders) answers that workspace's
  target (status/waiting: the workspace; search: its workspace scope with the scope row). `--project <slug>` stays the way
  to name one repo-less project. Alternative: map to the single repo-less member project and refuse `CwdAmbiguous` when
  there are several (more surprising: adding a second docs project changes what `--cwd .` means).
- **OQ-2 — Editing `needs_repo` per phase in the TUI.** §7.2 says "a person may change it per phase"; the PRD's surfaces
  (MVP item 8) list only the repo form, and per-type `needs_repo` seeds are MOD-148's. The column round-trips through
  every graph write here (P9), so nothing is lost. **Recommended: no graph-editor toggle in this item;** a note on MOD-148
  (which reseeds phases per type and is the next item to touch them) owns the toggle.

## Summary

1. **Schema (T1).** One migration `0060_repo_kinds.sql`: `repo.vcs`, nullable `default_branch`, `archived_at`, the live-name
   partial unique in place of `repo_project_id_name_key` (confirmed on PG18), a deferred constraint trigger
   `trg_repo_one_primary`, the primary backfill, `step_graph_phase.needs_repo` with its software backfill, and
   `run_step_tree.files_changed`. Every statement was run on a scratch PG 18.7 database (C1–C6).
2. **Model and stores (T2, T3).** `Vcs` on `Repo`/`NewRepo`, `needs_repo` on `StepGraphPhase`, `files_changed` on
   `RunStepTree` (a compile-driven literal sweep of ~74 files), then the store law on both stores: first live repo is
   primary, `primary_required`, `archive_repo(id, expected, successor)`, live-only `repos()` plus `repos_with_archived()`,
   `set_isolation_path`, `record_folder_sync`, the conformance cases, the cache mirror.
3. **Runs (T4–T6).** Refusals at resolve (needs a repo, folder under `shared_serialized`, folder copy fan-out, folder
   `divide`), isolation resolved per repo inside `GixIsolator::prepare` (the trait signature is unchanged; the checkout
   knows its `vcs`), a folder `copy` with a digest manifest and a copy-back that parks `folder_conflict`, `local` in place,
   no git probe for an empty scope, the session folder as `isolation_path`, verify/chat fallback, close-out folder lines,
   the driven-target refusal.
4. **Surfaces (T7, T8, T9).** Registration checks at `SetRepoPath`, the archive request, cwd → workspace (OQ-1), inference
   skipping folders; Settings › Hierarchy's kind choice row, folder and archived rows, the archive pane with a successor;
   docs.

## Shared decisions

Every brief carries this section.

### From the PRD, ANA-35 and the landed neighbours

| Source | What this plan does with it |
|---|---|
| ANA-35 §7.2 | `vcs ∈ {git, folder}`; folder has no remote, no branch; isolation per repo; folder `copy` manifest + copy-back + `folder_conflict`; repo-less runs; the refusal table. Clone onto a box: **no call site exists** (MOD-108, Wave 1, parallel): this plan ships the sentence only (P19). |
| ANA-35 §7.3 / MOD-106 | First live repo primary; `primary_required`; `archive_repo(repo, successor)`; archived = out of scope, overlap, repo maps, history kept; live-only name unique; deferred trigger + MemStore code; primary backfill. |
| ANA-35 §7.9 / §7.10 row 2 | DDL taken as P1, **except** `run_step_tree.base_ref` stays `NOT NULL` (P10). |
| MOD-133 (integration) | `repo.integrate` exists. Folders integrate `local` only: DB CHECK, `selectable_refusal` arm, `frozen_integrate` skips folders (P18). The store keeps MOD-133's "form is the guard" for git repos. |
| MOD-147 (workspace) | Scope rows are type `workspace` and repo-less; their WS graph has a `review` phase that must **not** be backfilled (P9). Workspace folder = OQ-1. |
| MOD-146 (types) | `project.type` exists; the backfill keys on `'software'`. |
| MOD-131/132 (driven targets) | Driven `prepare_stage` clones each scope repo; a folder is refused there (P19). |
| MOD-148 | Per-type seeds, `needs_repo` seeds and default isolation stay MOD-148's (PRD out of scope). Seeds here keep `needs_repo = false` (P9). |

### Decisions this plan takes

- **P1 — Migration `0060_repo_kinds.sql`** (renumber at `scripts/hr collect` if a parallel item lands first). In order:
  `ADD COLUMN vcs TEXT NOT NULL DEFAULT 'git' CONSTRAINT chk_repo_vcs CHECK (vcs IN ('git','folder'))`;
  `ALTER COLUMN default_branch DROP NOT NULL` (the `DEFAULT 'main'` stays: raw-SQL test plants keep working; code always
  passes the column); `ADD COLUMN archived_at TIMESTAMPTZ`;
  `chk_repo_git_fields CHECK ((vcs='git' AND default_branch IS NOT NULL) OR (vcs='folder' AND default_branch IS NULL AND
  remote_url IS NULL AND (integrate IS NULL OR integrate='local')))`; `chk_repo_archived_not_primary CHECK (archived_at IS
  NULL OR NOT is_primary)`; `DROP CONSTRAINT repo_project_id_name_key`; `CREATE UNIQUE INDEX uq_repo_live_name ON repo
  (project_id, name) WHERE archived_at IS NULL`; **primary backfill** (oldest live repo `(created_at, id)` of every project
  with live repos and no primary); function `repo_one_primary()` (counts live and live-primary rows of the touched
  project; raises `ERRCODE '23514'`, `CONSTRAINT 'trg_repo_one_primary'`, message `project <id> has <n> live repos and <m>
  primaries`) and `CREATE CONSTRAINT TRIGGER trg_repo_one_primary AFTER INSERT OR UPDATE OR DELETE ON repo DEFERRABLE
  INITIALLY DEFERRED FOR EACH ROW` (created **after** the backfill); `step_graph_phase ADD COLUMN needs_repo BOOLEAN NOT NULL
  DEFAULT false` + backfill (P9); `run_step_tree ADD COLUMN files_changed INTEGER CONSTRAINT chk_run_step_tree_files_changed
  CHECK (files_changed >= 0)`. Header comment names the mirror side (cache `0018`) as `0013`'s does.
- **P2 — `Vcs`** (`htui-core/src/model/hierarchy.rs`, `str_enum!` like `IntegrateMode`): `Git => "git"`, `Folder => "folder"`,
  `Default = Git`, `const fn is_git(self)`. `Vcs::isolation_for(self, step: Isolation) -> Result<Isolation, VcsRefusal>`:
  git → `step`; folder: `Worktree|Copy → Copy`, `Local → Local`, `SharedSerialized → Err`. Sentences beside it:
  `folder_needs_git(repo, phase)` = "`<repo>` is a plain folder: `shared_serialized` needs git; set `<phase>` to `copy` or `local`",
  `folder_not_cloneable(repo)` = "`<repo>` is a plain folder: it runs on the box that holds it and cannot be cloned".
  Base-ref sentinels: `pub const FOLDER_LOCAL_BASE: &str = "folder:local"`; a folder copy's base is
  `format!("folder:sha256:{hex}")` (`fn folder_copy_base(hex: &str) -> String`, `fn is_folder_base(base: &str) -> bool`).
- **P3 — Model shape.** `Repo` gains `vcs: Vcs` (`#[serde(default, skip_serializing_if = "Vcs::is_git")]`), `archived_at:
  Option<DateTime<Utc>>` (`default, skip_serializing_if none`), and `default_branch: Option<String>` (JSON bytes of every git
  row are unchanged: `Some` serialises as the string). `Repo::is_live(&self) -> bool`. `NewRepo` gains `vcs` and
  `default_branch: Option<String>`. `RepoPatch` keeps its shape; `vcs` is **immutable** (a kind change is archive and
  register again). `StepGraphPhase.needs_repo: bool` (`#[serde(default)]`). `RunStepTree.files_changed: Option<i32>`
  (`default, skip none`). `SnapshotPhase` is **not** touched (no snapshot byte moves; `needs_repo` is judged at resolve from
  the phase rows, P11).
- **P4 — Store law, both stores, one transaction per write** (Pg locks the project row first:
  `SELECT 1 FROM project WHERE id = $1 FOR NO KEY UPDATE`, so two first-repo creates serialise instead of one dying on
  `uq_repo_primary`):
  - `create_repo`: refuse `folder_has_no_git_fields(name)` for a folder with a remote or a branch, `git_needs_branch(name)`
    for git without one; the project's **first live repo is primary whatever `is_primary` says**; `is_primary: true` demotes
    as today; names unique among live repos (archived names are free).
  - `update_repo`: on an archived row `repo_archived(name)`; `is_primary: Some(false)` on the current primary
    `primary_required(name)` ("`<name>` is the primary repo: make another repo primary instead"); `default_branch` or
    `remote_url: Some(Some(_))` on a folder `folder_has_no_git_fields`; `integrate` other than `local`/`None` on a folder
    `folder_integrates_locally(name)`. All before any write; the CAS miss stays `Stale`.
  - `archive_repo(id, expected, successor: Option<RepoId>) -> Result<CasOutcome<Repo>>` (new, `WriteStore`): `NotFound`;
    `Stale` on the token; `repo_archived`; `successor_not_live(successor)` (not a live repo of the same project, or = `id`);
    `repo_in_use(name, runs)` while an active run (`RunStatus::is_active()`: `queued`, `running`, `awaiting_approval`,
    `stopped`, `waiting`; C15) holds `id` in `repo_scope`. Writes, in this order (`uq_repo_primary` is immediate): the row `is_primary = false, archived_at = now`;
    then, when it was primary, the successor (named, else the oldest live `(created_at, id)`) `is_primary = true`; the last
    live repo leaves the project repo-less. `repo_box_path` rows stay. Returns the archived row.
  - `repos(project)` answers **live rows only** (every scope, overlap and repo map reader is then right with no edit);
    new `repos_with_archived(project)` on `WriteStore` **and** `WorkerStore`, ordered by name bytes, then `archived_at`: for
    Settings, close-out, `land_taken`, the item read's run history and `htui-worker`'s `views.rs` `repo_names` (collect
    questions over run rows) — names of archived repos keep rendering. There are 34 production `repos()` callers (C13); a
    sweep for callers searches `::repos(` (UFCS, e.g. `views.rs:435`, `engine.rs:1765`) as well as `.repos(`.
  - `set_isolation_path(fence: StepFence, step: StepId, path: &str) -> Result<()>` (new): the session folder of a step
    with no trees (P15); fence and errors as `upsert_step_tree`.
  - `record_folder_sync(fence: StepFence, step: StepId, repo: RepoId, files_changed: i32) -> Result<()>` (new): sets
    `run_step_tree.files_changed` on a `copy` row; `Constraint` when no such row; touches `run_step.updated_at` the way
    `upsert_step_tree`'s `isolation_path` update does, so the mirror cursor moves.
  - Archived rows leave `box_choices` and `create_run`'s requested-scope check (an archived id is refused like an unknown).
  - MemStore checks "no live repos, or exactly one live primary" for the touched project at the end of every repo write
    (`State::check_one_primary(project)`), answering the trigger's `Constraint` text shape
    (`trg_repo_one_primary: …`), so the conformance suite pins both.
  Refusal sentences are free functions in `htui-core/src/store/traits.rs` (house style, e.g. `reserved_phase_name`).
- **P5 — Writer and spies.** Every new trait method is added to `Writer` (`htui-store/src/writer.rs`, and `worker.rs` for
  `WorkerStore`), `UsageSpy` (`htui-agent/src/conformance.rs`) and `SpyStore` (`htui-agent/tests/it/recorder.rs`) by
  delegation. No default bodies on the store traits.
- **P6 — Cache mirror `0018_repo_kinds.sql`.** `DROP TABLE repo` and recreate it with `default_branch TEXT` (nullable),
  `vcs TEXT NOT NULL DEFAULT 'git'`, `archived_at INTEGER`, plus `idx_cache_repo_project` (SQLite cannot drop `NOT NULL`; the
  rows come back on the rebuild `schema_version` 60 forces, as `0009` did). `refresh_repo` selects and binds the two new
  columns (`REPO_COLUMNS` grows). `run_step_tree.files_changed` is **not** mirrored (only the online close-out reads it);
  `MIRRORED_TABLES` is unchanged.
- **P7 — Isolation per repo lives in the isolator, not in the trait signature.** `RepoCheckout` gains `vcs: Vcs` (filled by
  `htui-worker`'s `repo_map` from `Repo.vcs`); `GixIsolator::prepare(scope, isolation)` partitions the resolved scope by
  `vcs` and gives each repo `vcs.isolation_for(isolation)`; each `RunStepTree.mode` records what its repo got, and
  capture, reconcile, reset, cleanup already dispatch per row. `PreparedTree` gains `vcs: Vcs` so the engine can leave
  folders out of commit rows without a store read. `Isolator::prepare`'s signature, its ~10 call sites and the `FakeIsolator`
  call log stay as they are.
- **P8 — Folder `copy`** (`GixIsolator`, new module `isolate/folder.rs`):
  - *prepare*: `copy::copy_tree` (called by `copy_into_partial`) runs `check_source` itself and `measure` counts `.git`
    (C36), so `copy.rs` gains `pub enum CopySource { Checkout, Folder }` passed to `measure_within_cap`,
    `copy_into_partial` and `copy_tree`: `Checkout` is today's behaviour byte for byte; `Folder` skips `check_source` and
    leaves a top-level `.git` out of the measure, the copy and the manifest (a folder's `.git` is not its material, and a
    copy-back must never write into a repository). `measure_within_cap` (copies = 1), `copy_into_partial` with the
    project's excludes; a **manifest** `{ "v": 1, "files": { "<rel path>": "<sha256 hex>" } }`
    of the source over the same walk and excludes (symlinks recorded by their target text, digested), written atomically to
    `<scratch_root>/<run>/manifests/<step>/<repo name>.json` (outside the session `cwd`: the agent never sees it), **before**
    `copy::finish_partial`. `base_ref` = `folder_copy_base(sha256(manifest bytes))`, `dirty = false`. Idempotent (D38): an
    existing copy with its manifest is reused and answers the same base; a copy without one is rebuilt.
  - *capture*: a folder row yields **no** `RunStepCommit`.
  - *sync* (new provided trait method, P13): per folder `copy` row, M = manifest, C = the copy now, S = the source now.
    D = paths where C ≠ M (added, changed, deleted). A path of D is a **conflict** when S ≠ M **and** S ≠ C (S = C means a
    previous sync already wrote it: crash-safe). Every folder of the step is checked before any byte is written; any
    conflict refuses `folder_conflict: <repo>: <p1>, <p2>, …` (first 20 paths, then `and <n> more`) and writes nothing.
    Otherwise each D path is written (temp file in the target directory, then rename; parents created; mode bits kept) or
    removed, and the answer is `FolderSync { repo, files_changed: |D| }`. Excluded paths are never read or written.
  - *cleanup*: the copy and `manifests/` go with `<root>/<run>` as today; the source is never touched.
  - Digests (C37): `htui-orch/Cargo.toml:20` keeps its rule that the workspace's one hasher is
    `htui_core::prompt::digest::sha256_hex` (which takes `&str`). Beside it go `pub fn sha256_hex_bytes(bytes: &[u8]) ->
    String` and `pub fn sha256_hex_file(path: &Path) -> std::io::Result<String>` (streaming), and `sha256_hex` delegates to
    the bytes form; **no `sha2` dependency is added to `htui-orch`**. `tempfile` is dev-only there, so atomic writes use a
    sibling `.<name>.htui-tmp-<nonce>` and `std::fs::rename`.
- **P9 — `needs_repo` backfill and seeds.** Backfill: `UPDATE step_graph_phase p SET needs_repo = true FROM step_graph g JOIN
  project pr ON pr.id = g.project_id WHERE p.graph_id = g.id AND pr.type = 'software' AND p.name IN
  ('reproduce','implement','fix','review')`. Project-owned graphs of software projects only: workspace-owned graphs
  (`project_id IS NULL`) and scope rows (type `workspace`, whose WS graph has a `review`) are left alone. **Seeds stay
  `false`** (`seed.rs` untouched): the demo fixture is repo-less and every type gets the same seed today, so a seeded `true`
  would refuse every demo run; MOD-148 seeds per type. `needs_repo` round-trips through `replace_graph`/`update_phase` reads
  and writes on both stores (no editing UI: OQ-2).
- **P10 — `run_step_tree.base_ref` stays `NOT NULL`** (deviation from §7.9's sketch): `RunStepTree.base_ref: String` has
  ~300 references across 15 files; a folder row carries P2's sentinel instead. Every git-only reader of `base_ref` (reset,
  reacquire, diff ranges, `isolated_tip`, D136) is reached only for git rows (P14).
- **P11 — Refusals at resolve** (`graph.rs` `resolve_or_refused_with`, after `overlap::resolve`, before the snapshot is
  built; repos are `store.repos()`, live). New `ResolveError` variants, each with a `Display` sentence:
  `NeedsRepo { phase }` ("`<phase>` needs a repo and this project has none"), when the project has no live repos and a
  non-palette, non-subgraph phase row has `needs_repo`; `FolderNeedsGit { phase, repo }` (P2's sentence) for a
  `shared_serialized` phase over a folder of `repo_scope`; `FolderFanOut { phase, repo, fan_out }` for `fan_out > 1` with a
  folder resolving to `copy`; `FolderDivide { phase, repo }` for a `divide` phase with a folder in scope (premerge and parts
  are git ranges). Every exhaustive `match` on `ResolveError` gains the arms (C30).
- **P12 — Integration and pull requests.** `frozen_integrate` skips folder repos (they are `local`: no record, no run
  branch), so a project default of `push` never writes a record for a folder. `IntegrateMode::selectable_refusal` keeps its
  signature (its four production callers include the two project-default validators, `prompt/settings.rs:802` and
  `ui/tabs/settings/prompt.rs:508`, which need no folder arm; C35). New `IntegrateMode::folder_refusal(self) ->
  Option<String>`: `push`/`pull_request` on a folder → "a plain folder integrates locally only". Its callers are the two
  repo-row checks of Settings › Hierarchy (`integrate_refusal` `:2087`, `integrate_field` `:2105`), wired in T8.
- **P13 — Isolator additions** (`htui-orch/src/isolate.rs`): `pub struct FolderSync { pub repo: RepoId, pub files_changed:
  u32 }` and the provided method
  `fn sync_folders<'a>(&'a self, step: StepId, trees: &'a [RunStepTree]) -> IsolatorFuture<'a, Vec<FolderSync>>` (default
  `Ok(Vec::new())`). `GixIsolator` overrides it (P8); `FakeIsolator` overrides it with a script (`script_folder_sync`,
  `refuse_folder_sync`) and logs `IsolatorCall::SyncFolders(step)` only when the step has a folder row, so no existing call
  log moves; `RunTrees` delegates.
- **P14 — Git-only paths skip folder rows** in `GixIsolator`: `base` (no entry), `run_branches` (folders never named),
  `reconcile_onto` (no row for a folder), `premerge`/`unmerged` (skip), `reset` (skip, like `worktree|copy`), `reacquire`
  (never shared), `cleanup`'s landing loop (skip folder checkouts: `git::worktree_by_path` on a plain folder would push a
  failure every run), `diff`/`changed_paths` (already empty without commits). `prepare_in_place` reads no `HEAD` and no
  dirt for a folder (`base_ref = FOLDER_LOCAL_BASE`, `dirty = false`).
- **P15 — Repo-less runs.** `prepare` with no git checkout never calls `cli()` (worktree and copy make the session dir
  only). The engine writes `set_isolation_path(cwd)` when `prepared.trees` is empty. Verify's `cwd` falls back to the
  session `cwd` when the step has no trees; `opening` (promoted chat) falls back to `step.isolation_path` when `chat_dirs`
  answers `None`.
- **P16 — Recovery.** `recover::classify` is pure and unchanged; the engine passes the **git part** of `run.repo_scope`
  (folders write no commit rows, so "every scope repo has a commit row" would never hold). A folder-only scope is then
  vacuous, as an empty one is today.
- **P17 — Close-out.** `closeout::summary`/`preview` take the item's folder tree rows
  (`folders: &[(StepId, Vec<RunStepTree>)]`, rows whose repo is a folder); the commit table gains one row per folder tree of
  a `done` step: `folder: <n> files changed` (`copy`, `files_changed` set), `folder: not copied back` (`copy`, unset), `in
  place` (`local`). No folder row, byte-identical body (the MOD-133 D11 rule). `preview.rows` counts the same rows.
- **P18 — Integration on folders** is P12; the cache's landed check needs nothing (no record).
- **P19 — Edges.** Driven targets: `prepare_stage` refuses before `targets.open` when any repo of `repo_scope` is a folder
  (`prepare_refused(target, &folder_not_on_target(repo))`: "`<repo>` is a plain folder: it runs on this box only"), as the
  components refusal does. Clone onto a box: `folder_not_cloneable` exists for MOD-108 (no caller today; a note on
  MOD-108 at close-out). Inference: `htui::hierarchy::infer` gives a folder repo `InferOutcome::Folder` ("set a folder's
  path by hand") without walking for it. `touched_paths`: `item_spec::path_refusal` answers "this project has no repos, so
  it has no paths to touch" for **any** entry when `repos` is empty.
- **P20 — Registration checks** (`htui/src/hierarchy.rs` `SetRepoPath`, after `canonical`): a `git` repo's path must open
  as a repository (`gix::open` through `htui_orch::isolate::git`'s opener, C45) else `Constraint(not_a_git_repository(typed
  path))`; a `folder` path holding `.git` is accepted and the reply carries the hint "`<path>` holds `.git`: register it as a
  git repo to get worktrees and commits" (`StoreReply::HierarchyPathSet { tree, hint: Option<String> }`).
- **P21 — Settings › Hierarchy** (T8): the new-repo form gains a `kind` choice row (`git`/`folder`, the MOD-133 integrate
  choice row's mechanics); a folder sends no remote and no branch (a typed remote is refused by the form). The edit form of
  a folder has `name` only. A folder row reads `    <name>[ · primary]  folder  —  <path>` (git rows keep their bytes).
  Archived repos follow the live ones, dimmed, `    <name>  archived <YYYY-MM-DD>`, and refuse `e`/`p`/`b`/`a` with a notice.
  New `Act::HierarchyArchive` (default `a`, C57) opens `Mode::Archiving`: for the primary with other live repos, a successor
  choice (oldest live first, `j`/`k`), else a plain confirm; `Enter` sends `StoreRequest::ArchiveRepo`. Its hint goes after
  `memory` in `HINT_BROWSE`, past the cut-off of the 100-column snapshots (P23).
- **P22 — Tests run on both runners**; Pg cases skip without `HTUI_TEST_DATABASE_URL` (set in this sandbox). `.sqlx` is
  regenerated in `crates/htui-store` with `DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --
  --all-targets --all-features` after `sqlx migrate run` on that scratch database (README, C66), and checked with
  `cargo sqlx prepare --check`.
- **P23 — Snapshot policy.** Git rows, git JSON and the browse hint line keep their bytes; only
  `it__hierarchy__editor_repo.snap` moves (the kind row), and T8 adds new snapshots. Any other moved snapshot is a bug.
- **P24 — Out of scope, recorded at close-out**: per-type seeds and isolation defaults (MOD-148), the `needs_repo` toggle
  (OQ-2 → MOD-148), clone onto a box (MOD-108), new-project sources such as "existing folder" (MOD-116), un-archiving,
  memory pins on archived repos (they keep their last stamp: `pin_checkouts` reads live repos only).

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Migration + test | `crates/htui-store/tests/it/migrations.rs` `migration_0039_creates_integration` | `common::bare_db()`, `MIGRATOR.run_to(59)`, plant rows by raw SQL, `run_to(60)`, assert; `refusal_of(&err)` reads SQLSTATE + constraint |
| Deferred constraint trigger | `migrations/0036_activity_event.sql:288-316` | `CREATE CONSTRAINT TRIGGER … DEFERRABLE INITIALLY DEFERRED FOR EACH ROW` |
| Cache NOT NULL drop | `cache_migrations/0009_workspace_scope.sql` | drop and recreate; rows return on the rebuild |
| New enum column | `model/integration.rs` `str_enum!(IntegrateMode …)` | wire strings, `as_str`, sqlx text decode |
| New serde field, old bytes | `Repo.integrate` (`skip_serializing_if = "Option::is_none"`) | additive fields never move JSON |
| Store refusal sentences | `htui-core/src/store/traits.rs` (`reserved_phase_name`, `child_run_exists`) | one `pub fn … -> String` per sentence, used by both stores |
| Conformance case | `htui-core/src/store/conformance.rs` `update_repo_sets_and_clears_integrate` + `CASES` | `async fn <case><S: WriteStore>(store: &S)`, listed in `CASES`, run by `mem_store.rs` and `htui-store pg_conformance.rs` |
| Isolator refusal | `isolate/real.rs` `no_checkout_for_repo`, `local_moved` | named free fn per sentence; `IsolateError::Refused` |
| Real-git isolator test | `crates/htui-orch/tests/it/gix_isolator.rs`, `run_branch.rs` | temp dirs, real `git`, MemStore, fake agent |
| Engine case | `engine.rs` `Harness` (`add_primary_repo`) | FakeIsolator call log, store rows asserted |
| Prepare refusal on a target | `engine/target.rs` `components_not_on_target` | refuse before `targets.open` |
| Settings choice row | `ui/tabs/settings/hierarchy.rs` `editor.on_integrate()`, `HINT_EDITING_CHOICE` | a kit form row cycled by a key |
| Errors | `StoreError::Constraint(String)` / `ResolveError` / `IsolateError::Refused` | refusals are sentences a person reads |
## Tasks

One serial lane (P below). **Foundation** = later tasks build on it: T1, T2, T3, T5. Each task's check is crate-scoped;
the workspace gate is the maintainer's, on the host, at merge.

### T1 — Migration `0060_repo_kinds.sql` and its test (foundation)

- **Depends on**: none.
- **Files** (owned): `crates/htui-store/migrations/0060_repo_kinds.sql` (new); `crates/htui-store/tests/it/migrations.rs` (new
  cases; reuse `refusal_of`, `insert_user`, `plant_project_kind`, `insert_run`).
- **Add**: P1 exactly. The backfill runs before the trigger is created; nothing else in the file writes `repo`.
- **Tests first** (`run_to(59)` → plant → `run_to(60)`):
  - a project with two repos and no primary gets its oldest `(created_at, id)` promoted; one with a primary is untouched;
    a project with no repos is untouched; every existing repo reads `vcs = 'git'`, `archived_at IS NULL`;
  - `needs_repo`: a software project's graph with `implement`, `review`, `reproduce`, `fix`, `plan` → the four `true`, `plan`
    `false`; the same names in a `docs`-type project's graph, in a workspace-owned graph and in a scope row's graph stay
    `false`;
  - after 60: a second live primary → `23505 uq_repo_primary`; a commit leaving two live repos and no primary →
    `23514 trg_repo_one_primary` (the error surfaces at `COMMIT`); demote-then-promote in one transaction commits;
    archiving a primary in place → `23514 chk_repo_archived_not_primary`; archive + promote another in one transaction
    commits; archiving the last live repo commits; a folder with `default_branch` or `remote_url` or `integrate = 'push'` →
    `chk_repo_git_fields`; `vcs = 'svn'` → `chk_repo_vcs`; an archived name registers again live, a second live one →
    `uq_repo_live_name`; `repo_project_id_name_key` no longer exists; `files_changed = -1` →
    `chk_run_step_tree_files_changed`; deleting the project cascades with the trigger quiet.
- **Check**: `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^migrations::/)'` (all migration cases:
  0060 must not disturb the older ones' `run_to` staging).
- **Verifier**: yes (foundation; the schema every later task writes against).

### T2 — Model shape, the literal sweep, column plumbing (foundation)

- **Depends on**: T1.
- **Files** (owned): `crates/htui-core/src/model/hierarchy.rs` (`Vcs`, `Repo`, `NewRepo`, sentinels, P2/P3),
  `crates/htui-core/src/model/kind.rs` (`StepGraphPhase.needs_repo`), `crates/htui-core/src/model/run.rs`
  (`RunStepTree.files_changed`), `crates/htui-core/src/model.rs` or `model/mod.rs` (re-exports, C19),
  `crates/htui-core/src/store/mem.rs` (store and return the new fields; no new rule yet),
  `crates/htui-store/src/pg/read.rs` (`repo_row`, `repo_rows`, phase and step-tree selects), `crates/htui-store/src/pg/write.rs`
  (`create_repo`, `update_repo` column lists, phase inserts/updates of `replace_graph`/`update_phase`, `upsert_step_tree`
  unchanged), `crates/htui-store/src/cache/refresh.rs` is **T3's**, `crates/htui-store/.sqlx/` (regenerated), and the
  **sweep set** below.
- **Change**: P2, P3. Behaviour unchanged: Mem and Pg write `vcs` as given, `archived_at` stays `None`, `needs_repo` and
  `files_changed` round-trip. Readers of `Repo.default_branch` that need a branch take the git branch or skip the row:
  `htui-worker` `pin_checkouts` skips `None` (folders are never pinned), `graph.rs` `frozen_integrate` skips
  folder repos now (P12's first half) and reads a git row's branch with an `expect` naming `chk_repo_git_fields` (never
  `unwrap_or_default`), Settings renders `folder` for `None`. Every literal gets `vcs: Vcs::Git`, `archived_at: None`,
  `default_branch: Some(…)`, `needs_repo: false`, `files_changed: None` as its type needs.
- **Sweep set** (files holding a `NewRepo {`, `Repo {`, `StepGraphPhase {` or `RunStepTree {` literal, from Gortex text search;
  the compiler is the authority — `Row::Repo {`/`CreateRepo {` hits are false positives). Fact-checked counts (C64):
  `NewRepo` 76, `StepGraphPhase` ~71, `RunStepTree` 26, and only ~7 `model::Repo` literals (`htui-agent/tests/it/excerpt.rs:1060`,
  `model/hierarchy.rs:500`, `item_spec.rs:524`, `mem.rs:4220`, `closeout.rs:557`, `infer.rs:496`, `overlap.rs:143`). Engine
  tests build `NewRepo` inline at `engine.rs:14193, 15325, 20287, 23759, 23942, 24437, 25315, 25545` beside the 19
  `add_primary_repo(_named)` sites (C61): all in the sweep.
  - `crates/htui-agent/`: `tests/it/excerpt.rs` (Repo,RunStepTree)
  - `crates/htui-core/`: `src/model/hierarchy.rs` (NewRepo,Repo); `src/model/item_spec.rs` (Repo); `src/model/kind.rs` (StepGraphPhase); `src/model/run.rs` (RunStepTree); `src/seed.rs` (StepGraphPhase); `src/store/conformance.rs` (NewRepo,Repo,StepGraphPhase,RunStepTree); `src/store/graph_rules.rs` (StepGraphPhase); `src/store/mem.rs` (NewRepo,Repo,StepGraphPhase,RunStepTree)
  - `crates/htui-orch/`: `src/closeout.rs` (Repo); `src/conformance.rs` (NewRepo,Repo,StepGraphPhase); `src/engine.rs` (NewRepo,Repo,StepGraphPhase); `src/engine/target.rs` (Repo); `src/fake.rs` (Repo,RunStepTree); `src/gate.rs` (NewRepo,Repo); `src/graph.rs` (NewRepo,Repo,StepGraphPhase); `src/infer.rs` (Repo); `src/isolate/real.rs` (RunStepTree); `src/overlap.rs` (Repo); `src/recover.rs` (RunStepTree); `tests/it/components_run.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/docker_live.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/fixtures.rs` (StepGraphPhase); `tests/it/gix_isolator.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/landing.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/memory_freshness.rs` (NewRepo,Repo); `tests/it/run_branch.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/ssh_docker_live.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/ssh_live.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/target_docker.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/target_isolate.rs` (Repo,RunStepTree); `tests/it/target_kinds.rs` (Repo); `tests/it/target_ops.rs` (Repo); `tests/it/target_run.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/target_snapshot.rs` (Repo); `tests/it/target_ssh.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/target_ssh_docker.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/target_steps.rs` (NewRepo,Repo,StepGraphPhase)
  - `crates/htui-store/`: `src/cache/read.rs` (RunStepTree); `src/pg/write.rs` (StepGraphPhase); `tests/it/pg_criteria.rs` (NewRepo,Repo,StepGraphPhase,RunStepTree)
  - `crates/htui-worker/`: `src/runtime.rs` (NewRepo,Repo); `tests/it/auto_queue.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/landing.rs` (NewRepo,Repo); `tests/it/live_agy_run.rs` (NewRepo,Repo,StepGraphPhase); `tests/it/run_hosts.rs` (NewRepo,Repo); `tests/it/target_collect.rs` (NewRepo,Repo,StepGraphPhase)
  - `crates/htui/`: `src/concepts.rs` (NewRepo,Repo); `src/hierarchy.rs` (NewRepo,Repo); `src/item_writes.rs` (NewRepo,Repo); `src/memory.rs` (NewRepo,Repo); `src/run_worker.rs` (NewRepo,Repo); `src/skills.rs` (NewRepo,Repo); `src/store_worker.rs` (Repo); `src/ui/graph_editor/canvas.rs` (StepGraphPhase); `src/ui/graph_editor/edge_form.rs` (StepGraphPhase); `src/ui/graph_editor/mod.rs` (StepGraphPhase); `src/ui/tabs/settings/hierarchy.rs` (Repo); `src/ui/tabs/workspaces/forms.rs` (NewRepo,Repo); `src/workspace_setup.rs` (NewRepo,Repo); `tests/it/chat.rs` (NewRepo,Repo); `tests/it/hierarchy.rs` (Repo); `tests/it/hierarchy_pg.rs` (Repo); `tests/it/kinds.rs` (StepGraphPhase); `tests/it/prompt_preview.rs` (NewRepo,Repo); `tests/it/prompt_settings.rs` (Repo); `tests/it/runs_pg.rs` (NewRepo,Repo); `tests/it/settings_documents.rs` (Repo); `tests/it/settings_memory.rs` (Repo); `tests/it/skills.rs` (NewRepo,Repo); `tests/it/state_cli_pg.rs` (NewRepo,Repo); `tests/it/worker_crash_pg.rs` (NewRepo,Repo); `tests/it/worker_pg.rs` (NewRepo,Repo); `tests/it/workspaces_tab.rs` (NewRepo,Repo)
- **Tests first**: `hierarchy.rs` unit: `Vcs` wire strings; a git `Repo` serialises byte-identically to its pre-change JSON
  (golden string), a folder one carries `"vcs":"folder"` and `"default_branch":null`; `Vcs::isolation_for`'s four rows each
  way; `is_folder_base`. Conformance: extend `repo_round_trip_and_primary_flag` to round-trip a folder (`vcs`,
  `default_branch: None`); a phase written with `needs_repo: true` reads back `true` through `resolve_graph`; a step tree
  written with `files_changed: None` reads back `None`.
- **Check**: `cargo check --workspace --all-targets --all-features`; `cargo nextest run -p htui-core --all-features`;
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'`; in `crates/htui-store`:
  `cargo sqlx prepare --check -- --all-targets --all-features` (P22).
- **Verifier**: yes (foundation; the sweep touches six crates).

### T3 — The store law: one primary, archive, live repos, new writes, mirror (foundation)

- **Depends on**: T2.
- **Files** (owned): `crates/htui-core/src/store/traits.rs` (`WriteStore::archive_repo`, `repos_with_archived`,
  `set_isolation_path`, `record_folder_sync`; refusal fns `primary_required`, `repo_archived`, `successor_not_live`,
  `repo_in_use`, `folder_has_no_git_fields`, `git_needs_branch`, `folder_integrates_locally`; doc of `repos`: live only),
  `crates/htui-core/src/store/worker.rs` (`WorkerStore::repos_with_archived` + its `MemStore` impl),
  `crates/htui-core/src/store/mem.rs` (P4 rules, `check_one_primary`, live-only `repo_rows`, `box_choices` and `create_run`
  scope check exclude archived, delete reach still counts every row), `crates/htui-core/src/store/conformance.rs` (cases +
  `CASES`), `crates/htui-store/src/pg/write.rs` (`create_repo`, `update_repo`, `archive_repo`, `set_isolation_path`,
  `record_folder_sync`, `box_choices`, `create_run`'s scope check), `crates/htui-store/src/pg/read.rs` (`repo_rows` live,
  `repo_rows_with_archived`), `crates/htui-store/src/worker.rs` (`WorkerStore` for `PgStore` and `Writer`),
  `crates/htui-store/src/writer.rs` (`Writer` delegations), `crates/htui-store/cache_migrations/0018_repo_kinds.sql` (new),
  `crates/htui-store/src/cache/refresh.rs` (`refresh_repo`, `REPO_COLUMNS`), `crates/htui-store/tests/it/cache.rs` (mirror
  case), `crates/htui-store/.sqlx/`, `crates/htui-agent/src/conformance.rs` (`UsageSpy` delegations),
  `crates/htui-agent/tests/it/recorder.rs` (`SpyStore` delegations), `crates/htui-worker/src/views.rs` (`repo_names`, `:435`:
  the UFCS `WorkerStore::repos(` call becomes `repos_with_archived`, C13; plus a `views` test that an archived repo's name
  still renders).
- **Signatures** (`WriteStore`):
  `async fn archive_repo(&self, id: RepoId, expected: DateTime<Utc>, successor: Option<RepoId>) -> Result<CasOutcome<Repo>>;`
  `async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>>;`
  `async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()>;`
  `async fn record_folder_sync(&self, fence: StepFence, step: StepId, repo: RepoId, files_changed: i32) -> Result<()>;`
  and `fn repos_with_archived(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Repo>>> + Send;` on
  `WorkerStore`.
- **Rules**: P4 in full. Pg: every repo write starts with the project lock; `archive_repo`'s live-run check is
  `SELECT count(*) FROM run WHERE project_id = $1 AND $2 = ANY(repo_scope) AND status IN (<the RunStatus::is_active() set: queued, running, awaiting_approval,
  stopped, waiting>)` (C14, C15; MemStore calls `RunStatus::is_active()`); a deferred trigger
  error comes back from `tx.commit()` through `map_sqlx` as `Constraint("trg_repo_one_primary: …")` (C12) and must never
  fire from a correct store path (a conformance case that sees it fails).
- **Tests first** (conformance, both stores; each new case's name goes in `htui-core`'s `CASES` **and** gets a `run_case`
  arm — that list has no count pin, C70; `htui-agent`'s list likewise if a spy case is added):
  - `a_first_repo_is_primary_whatever_the_flag` (also for a folder), `a_second_repo_keeps_the_flag`;
  - `unflagging_the_primary_is_refused` (sentence pinned; row unchanged); `promoting_demotes_in_one_write` (exists:
    keep green);
  - `archive_promotes_the_named_successor`, `archive_promotes_the_oldest_live_without_one` (equal `created_at`: lower id),
    `archiving_the_last_repo_leaves_the_project_repo_less`, `archive_refuses_a_successor_that_is_not_live` (archived,
    other project, self), `archive_refuses_a_repo_a_live_run_scopes` (queued, running, awaiting_approval, stopped,
    waiting; a `done` run does not), `archive_is_a_cas` (stale token → `Stale`, nothing written), `an_archived_repo_refuses_updates`;
  - `repos_lists_live_repos_only` / `repos_with_archived_lists_both`; `an_archived_name_registers_again`;
  - `a_folder_refuses_git_fields` (create and update), `a_git_repo_needs_a_branch`, `a_folder_integrates_locally`;
  - `an_archived_repo_leaves_box_choices`, `a_requested_scope_naming_an_archived_repo_is_refused`;
  - `set_isolation_path_writes_the_session_folder` (fenced like `upsert_step_tree`: wrong lease → `Fenced`);
  - `record_folder_sync_sets_files_changed`, `…refuses_a_row_that_is_not_a_copy`;
  - Pg only (`htui-store tests/it/pg_conformance.rs` or a `repo_primary_pg` module): two concurrent first-repo creates
    both commit with exactly one primary (the project lock); a raw `UPDATE … is_primary = false` bypassing the store is
    refused at `COMMIT` (the backstop).
  - Mirror (`cache.rs`): a folder and an archived repo mirror `vcs`, `NULL` branch and `archived_at` after a refresh; the
    cache `schema_version` bump rebuilds an `0017` file. `refresh_repo` (`adc566fc`) selects no `integrate` today and
    keeps not mirroring it (C65).
- **Check**: `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^mem_store::/)'`;
  `cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/^cache::/) or test(/^migrations::/))'`;
  `cargo test -p htui-agent --all-features --test it recorder::`; `cargo check --workspace --all-targets --all-features`;
  `cargo sqlx prepare --check` (P22).
- **Verifier**: yes (foundation; the law every later task leans on).

### T4 — Resolve-time rules: refusals, integration, touched paths

- **Depends on**: T3.
- **Files** (owned): `crates/htui-orch/src/graph.rs` (`ResolveError` variants and sentences; one shared check,
  `fn repo_refusal(rows: &[ResolvedPhase], phases: &[SnapshotPhase], repos: &[Repo], scope: &[RepoId]) -> Option<ResolveError>`,
  called from `resolve_or_refused_with` **and** from `child_run` (`graph.rs:848-859`, reached from the engine's
  `child_new_run` at `engine.rs:6144`), which calls `overlap::resolve` and `frozen_integrate` directly and never passes
  through `resolve_or_refused_with` (C29); `frozen_integrate`'s folder skip is T2's and is tested here),
  `crates/htui-orch/src/engine.rs` (**one list only**: `resume_window`, `:6306-6313`, names each `ResolveError` refusal before
  a catch-all `Err`; the four new variants join that list, else they propagate as errors, C30),
  `crates/htui-core/src/model/item_spec.rs` (`path_refusal`), `crates/htui-core/src/model/integration.rs` (new
  `IntegrateMode::folder_refusal(self) -> Option<String>`; `selectable_refusal` unchanged, C35), any other exhaustive `match`
  on `ResolveError` the compiler finds (C30), and the tests below. The Settings callers of `folder_refusal` are T8's.
- **Change**: P11, P12, P19 (touched paths). `needs_repo` is read off `rows[*].phase.needs_repo` (the `ResolvedPhase` rows;
  palette and subgraph rows are exempt). The folder checks walk the snapshot `phases` against the `repo_scope` repos with
  `vcs == Folder`, using `Vcs::isolation_for` for the resolved mode. Order: after `overlap::resolve`, before
  `frozen_integrate` (C29), as `Resolution::Refused` or `Err` the way `divide_refusal` is returned (C31: pick the one the
  walk shows the user; `Err` is the default). In `child_run` the same check runs on the child graph's rows against the
  child's resolved scope, and a refusal is the child's refusal (the parent's subgraph node reports it as it reports any
  other child refusal).
- **Tests first** (`graph.rs` unit tests over `MemStore`, mirroring the `LocalFanOut` cases):
  - repo-less project: a graph with an `implement` row `needs_repo = true` → `NeedsRepo { phase: "implement" }`; the same
    graph with `needs_repo = false` resolves with an empty `repo_scope`;
  - folder in scope: `shared_serialized` phase → `FolderNeedsGit` naming phase and repo; `worktree` phase with `fan_out = 2`
    → `FolderFanOut`; `local` `fan_out = 2` stays `LocalFanOut`; `divide` phase → `FolderDivide`; `worktree`/`copy`/`local`
    `fan_out = 1` resolve;
  - subgraph child: a child item of a repo-less project whose child graph has a `needs_repo` phase → `child_run` refuses
    `NeedsRepo` (and a folder under a `shared_serialized` child phase → `FolderNeedsGit`);
  - engine `resume_window`: a resumed run whose re-resolve answers one of the new refusals is treated as a refusal, not
    an `EngineError` (one case per variant family, FakeIsolator harness);
  - a mixed scope with the project default `integrate = push`: the git repo is frozen, the folder is not; `pull_request` on
    the git repo with a folder resolving to `copy` resolves;
  - `item_spec`: with no repos, a bare and a qualified entry are both refused with the new sentence; with repos, today's
    cases unchanged (`a_bare_path_is_refused_without_a_primary_repo` keeps its sentence for a hand-built repos list
    without a primary);
  - `folder_refusal`: `push`/`pull_request` refused, `local` allowed; `selectable_refusal`'s cases unchanged.
- **Check**: `cargo nextest run -p htui-orch --all-features -E 'test(/graph::|resume_window|subgraph/)'`; `cargo nextest run -p
  htui-core --all-features -E 'test(/item_spec::|integration::/)'`; `cargo check -p htui -p htui-worker --all-targets
  --all-features`.
- **Verifier**: no.

### T5 — The isolator: per-repo modes, folder copy and sync, repo-less prepare (foundation)

- **Depends on**: T2 (`Vcs`, sentinels). Independent of T3/T4's files; serial in the lane.
- **Files** (owned): `crates/htui-orch/src/isolate.rs` (`PreparedTree.vcs`, `FolderSync`, `Isolator::sync_folders` provided
  method), `crates/htui-orch/src/isolate/real.rs` (`RepoCheckout.vcs`, partitioned `prepare`, `prepare_in_place` folder arm,
  `capture_rows` skip, P14's skips, `sync_folders` override, sentences `folder_conflict`, `folder_manifest_missing`),
  `crates/htui-orch/src/isolate/folder.rs` (new: `Manifest`, `manifest_of(src, excludes)`, `write_manifest`,
  `read_manifest`, `plan_sync(manifest, copy, source) -> SyncPlan`, `apply_sync`), `crates/htui-orch/src/isolate/copy.rs` (`pub enum
  CopySource { Checkout, Folder }` threaded through `measure_within_cap`, `copy_into_partial`, `copy_tree` — P8, C36;
  `Checkout` callers pass it explicitly and keep their behaviour), `crates/htui-core/src/prompt/digest.rs` (`sha256_hex_bytes`,
  `sha256_hex_file`; `sha256_hex` delegates — P8's digest decision, C37; `htui-orch/Cargo.toml` is **not** changed),
  `crates/htui-orch/src/target/isolate.rs` (`ChannelIsolator`'s two `PreparedTree {` literals, `:573` and `:1430`, get
  `vcs: Vcs::Git`: a driven run never holds a folder, P19),
  `crates/htui-orch/src/fake.rs` (`PreparedTree.vcs`, folder-aware mode per repo via `script_folders(&[RepoId])`,
  `sync_folders` with `script_folder_sync`/`refuse_folder_sync`, `IsolatorCall::SyncFolders`), `crates/htui-orch/src/engine/target.rs`
  (`RunTrees::sync_folders` delegate only), `crates/htui-worker/src/runtime.rs` (`repo_map` fills `vcs`), every
  `RepoCheckout {` literal (20 per the fact-check, C64: `real.rs` tests, `htui-orch/tests/it/{gix_isolator,run_branch,docker_live,ssh_live,
  ssh_docker_live,target_docker,target_isolate,target_run,target_ssh,target_ssh_docker,target_steps}.rs`,
  `htui-worker/tests/it/live_agy_run.rs`, `htui/tests/it/worker_crash_pg.rs`), `crates/htui-orch/tests/it/gix_isolator.rs`
  (new cases), `crates/htui-orch/tests/it/folder_isolate.rs` (new module, registered in `tests/it/main.rs`).
- **Change**: P7, P8, P13, P14, P15 (the isolator half). `prepare`:
  1. `resolve_scope` as today (refusals first);
  2. `SharedSerialized` with any folder → `Refused(folder_needs_git)` (the snapshot refused it already; defensive);
  3. `Local`: `prepare_in_place` over every checkout, a folder taking P14's arm; `cwd` rule unchanged (primary, else first,
     else session dir), so a folder primary is the session's `cwd`;
  4. `Worktree`/`Copy`: git checkouts through `prepare_worktree`/`prepare_copy` **only when there are any** (no `cli()` call
     otherwise), folders through `prepare_folder_copy`, both under the one session `cwd`; trees returned in scope order.
  `capture_rows` skips folder rows. `sync_folders`: P8, all folders checked before any write.
- **Tests first** (real filesystem, real `git` where a git repo is involved):
  - empty scope under `worktree` and `copy` with `with_git(Err(...))` (no git): prepares the session dir, no trees, no
    refusal (today: refused — `worktree_prepare_is_refused_without_git` keeps its case for a git scope);
  - folder-only `worktree` → one `Copy` row under the session dir, `base_ref` `folder:sha256:…`, manifest beside it outside
    `cwd`, no git call; idempotent second prepare answers the same base; excluded `target/` not copied;
  - mixed `worktree`: git row `Worktree` + folder row `Copy`, same `cwd`, scope order kept;
  - folder `local`: row `Local`, path = the folder, `FOLDER_LOCAL_BASE`, `cwd` = the folder when it is the primary;
  - `shared_serialized` over a folder refused with the sentence, nothing created, no guard held;
  - capture: folder rows give no `RunStepCommit`; git rows as today;
  - sync: an edited, an added and a deleted file come back, `files_changed = 3`; a file the person also changed since →
    `folder_conflict: notes: a.md`, **nothing** written in any folder of the step; a second sync after a completed one
    answers `files_changed` again with no conflict (S = C); an untouched copy answers 0;
  - reset skips folder rows (a `local` folder row is never read); cleanup removes the copy and `manifests/`, leaves the
    source byte-identical, and pushes no failure for a folder checkout (the landing loop);
  - `base` over a mixed scope names the git repo only;
  - `copy.rs`: `CopySource::Folder` copies a directory with no `.git` (today's `check_source` refusal stays for
    `Checkout`: `copy_refuses_a_source_that_is_not_a_checkout_before_it_measures` green); a folder holding `.git` is
    measured, copied and manifested without it and its `.git` is untouched; every existing `copy` case passes `Checkout`
    unchanged;
  - `digest.rs`: `sha256_hex_bytes(s.as_bytes()) == sha256_hex(s)`; `sha256_hex_file` equals the bytes form on a file
    larger than one read buffer;
  - fake: `script_folders` makes `prepare` record `Copy` for a folder under `Worktree`; a scope without folders keeps the
    call log of every existing fake case (`cargo nextest run -p htui-orch -E 'test(/fake::/)'` unchanged).
- **Check**: `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^gix_isolator::/) or test(/^folder_isolate::/))'`;
  `cargo nextest run -p htui-orch --all-features -E 'not binary(it)'` (the `real.rs`/`fake.rs`/`copy.rs` unit tests);
  `cargo nextest run -p htui-core --all-features -E 'test(/digest/)'`; `cargo check --workspace --all-targets --all-features`.
- **Verifier**: yes (foundation; behaviour-critical copy-back).

### T6 — The engine: folder runs, repo-less runs, close-out, driven refusal

- **Depends on**: T3, T4, T5.
- **Files** (owned): `crates/htui-orch/src/engine.rs` (`walk_live_step` before-rows filter and `set_isolation_path`;
  `candidate_live`/`part_live` same filter; `reconcile_done_step` → `sync_folders` → `record_folder_sync` or `park_run`;
  `verify` `cwd` fallback; `opening` chat fallback to `step.isolation_path`; recovery's `classify` call with the git scope;
  `close_out` reads `repos_with_archived` and the folder trees; `land_taken` names its repos from `repos_with_archived`, `engine.rs:4473-4480`, so an archived repo prints its name, not its
  UUID, C73),
  `crates/htui-orch/src/closeout.rs` (P17), `crates/htui-orch/src/engine/target.rs` (P19 driven refusal +
  `folder_not_on_target`), `crates/htui-orch/src/conformance.rs` (orch cases + `CASES`; the only count pin, `CASES.len()` = 344 with a sum message at
  `:24442`, is bumped by the number of orch cases added, C70), `crates/htui-orch/tests/it/folder_run.rs`
  (new, end to end), `crates/htui-orch/tests/it/main.rs` (register), `crates/htui/src/run_worker.rs` (C52: the comment at `:277-278`, in the test helper
  `seeded()`, explains why the fixture adds a primary repo — for chat to have a tree; it is reworded for repo-less chat,
  and the helper keeps the repo because its other tests need one; no behaviour change there).
- **Change**: P15, P16, P17, P19 (driven). In `reconcile_done_step`, after `record_commits`: `sync_folders(step.id, &trees)`;
  each `FolderSync` → `record_folder_sync(StepFence::Lease(owner), step.id, repo, files_changed)`; an `Err` → `park_run` with
  the refusal text (the note reads `reconcile refused for step … : folder_conflict: …`), the git merge already recorded.
  Folder repos are found through `PreparedTree.vcs` at prepare and through `repos_with_archived` (by id) elsewhere.
- **Tests first**:
  - engine (Harness + `FakeIsolator::script_folders`): a folder-only `worktree` run → prepare log shows the folder as
    `Copy`, no `run_step_commit` row for it, `sync_folders` called once per done step, `files_changed` recorded, run `done`;
    a scripted `folder_conflict` parks the run `awaiting_approval` with the note; a repo-less run's step has
    `isolation_path` = the fake `cwd` and no tree rows; verify on a repo-less step runs in the session `cwd` (fake verifier
    sees `Some(cwd)`); promoting a repo-less step's session opens in `isolation_path` instead of refusing "the step has no
    tree to chat in"; recovery of a folder-only step with output present and no `finished_at` adjudicates `Finished`;
  - every existing engine case's call log unchanged (no folder in their scopes);
  - `closeout.rs`: a `copy` folder row reads `folder: 2 files changed`, unset `folder: not copied back`, `local` `in place`;
    no folder rows → byte-identical body (existing `no_integration_record_keeps_the_summary_byte_identical` style); preview
    counts them;
  - driven: a run whose scope holds a folder and whose target is a fake ssh target fails at `prepare · <target>` with
    `folder_not_on_target` before `FakeTargets::open` is called;
  - end to end (`folder_run.rs`, real `GixIsolator`, MemStore, the fake agent that writes files, as `run_branch.rs`): (a)
    folder-only project under `copy`: the agent's edit lands in the folder, run `done`, close-out row present; (b) same under
    `local`: edit in place, `in place`; (c) mixed software project, default `worktree`: git repo merged `--no-ff`, folder
    copied back, no setting changed; (d) repo-less project with a `needs_repo = false` graph: `done`, no git probe
    (`with_git(Err)`), `isolation_path` recorded; (e) a person edits the same folder file mid-run → parked
    `folder_conflict`, the person's bytes kept.
- **Check**: `cargo nextest run -p htui-orch --all-features` (the crate: engine call logs are the regression net);
  `cargo check -p htui -p htui-worker --all-targets --all-features`.
- **Verifier**: yes (behaviour-critical: reconcile, recovery, close-out).

### T7 — App wiring: registration checks, requests, archive, inference, cwd

- **Depends on**: T3 (store), T4 (refusal variants), T5 (`RepoCheckout.vcs` done in `runtime.rs`).
- **Files** (owned): `crates/htui/src/hierarchy.rs` (`snapshot` reads `repos_with_archived`; `SetRepoPath` checks P20;
  `CreateRepo` carries `vcs` and `default_branch: Option<String>`; new `ArchiveRepo` arm through `cas`; `infer`/`infer_one` give
  folders `InferOutcome::Folder` without walking; `REQUEST_NAMES` 13 → 14 with `"archive_repo"`; `not_a_git_repository`,
  `folder_holds_git` sentences), `crates/htui/src/store_worker.rs` (`StoreRequest::CreateRepo { …, vcs, default_branch:
  Option<String> }`, `StoreRequest::ArchiveRepo { project, id, expected, successor }`, `StoreReply::HierarchyPathSet { tree,
  hint }`, `name()` arms), `crates/htui/src/state_cmd.rs` (`cwd_project` → OQ-1: a `CwdTarget::{Project, Workspace}` answer;
  `state_target` and the `--search-items` caller map `Workspace` to the workspace's target/scope; `cwd_unmatched` unchanged
  when neither matches. The folder of each workspace on this box comes from `workspace_box_paths(ws)` (`traits.rs:950` /
  `worker.rs:349`, this box's row's `folder_path`), else `htui_core::model::workspace_folder(slug, home)` with the home
  directory, canonicalised; **not** `htui::hierarchy::workspace_root`, which takes a `HierarchySnapshot` the CLI does not
  have, C50), `crates/htui/src/ui/tabs/settings/hierarchy.rs` (**only** the minimal `on_reply` arm for
  `HierarchyPathSet`: render the tree, show `hint` as the notice; the `CreateRepo` literal gets `vcs: Vcs::Git` until T8),
  `docs/htui-cli.md` (`--cwd` and a workspace folder), tests: `crates/htui/tests/it/hierarchy.rs`,
  `crates/htui/tests/it/hierarchy_pg.rs`, `crates/htui/tests/it/state_cli_pg.rs`.
- **Tests first**:
  - `SetRepoPath`: a git repo on a plain directory → refused, sentence names the typed path; on a real `git init` dir →
    stored; a folder on a dir holding `.git` → stored with the hint; a folder on a plain dir → stored, no hint;
  - `CreateRepo` folder with a remote → the store's `folder_has_no_git_fields`; first repo with `is_primary: false` comes
    back primary (MOD-106 on the app path);
  - `ArchiveRepo`: the tree re-reads with the repo archived and the successor primary; a stale token answers
    `HierarchyStale`; `repo_in_use` reaches the reply as a `Failed` with the sentence;
  - `snapshot` lists archived repos after live ones (Pg and Mem);
  - `infer`: a folder repo reports `Folder` and gets no row even when a checkout under the root has its name;
  - `REQUEST_NAMES` length and order pins updated;
  - `state_cli_pg`: `--cwd` inside a workspace folder holding no checkout → that workspace's `status` document; a checkout
    inside the folder still wins; outside both → `CwdUnmatched` unchanged.
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^hierarchy::/) or test(/^hierarchy_pg::/) or test(/^state_cli_pg::/))'`
  (`hierarchy::` is a substring filter: read the names that ran); `cargo nextest run -p htui --all-features -E 'not binary(it) and test(/hierarchy|state_cmd/)'`.
- **Verifier**: no.

### T8 — Settings › Hierarchy: kind, folder rows, archived rows, archive pane, keys

- **Depends on**: T7.
- **Files** (owned): `crates/htui/src/ui/tabs/settings/hierarchy.rs` (P21: `EditorKind::NewRepo` form with the `kind` choice
  row; folder edit form; row rendering; `Mode::Archiving { project, id, expected, successors, chosen }`; refusals on archived
  rows; `HINT_BROWSE` after `memory`; a `HINT_ARCHIVING`), `crates/htui/src/keys/catalogue.rs` (`Act::HierarchyArchive`,
  default `a`), `crates/htui/src/keys/views.rs` (`HIERARCHY_BROWSE` binding, an `HIERARCHY_ARCHIVE` view if the pane needs
  its own stack), the default `keys.toml` print and its pin (C58), `docs/htui-keys.md`, `crates/htui/tests/it/hierarchy.rs`,
  `crates/htui/tests/it/snapshots/it__hierarchy__*.snap` (one moved, new ones), `crates/htui/tests/it/keys_file.rs`
  (`:830-849` pins `docs/htui-keys.md`), the Workspaces tab's repo rows (the file that renders
  `it__workspaces_tab__project_100`'s repo rows, C63: live repos only — `Repo::is_live` filter on the
  `repos_with_archived` snapshot — and a folder shows `folder` in its branch cell; git rows and that snapshot unchanged).
  Keys (C58): the new `Act` bumps `catalogue.rs:4090` `CATALOGUE.len()` 299 → 300, is appended to `ALL` (`:3312`) and to
  `position()` (`:3617`, `=> 299`), gets a resolve assertion in `views.rs` `the_view_stacks_resolve_as_designed`
  (`:2526`), and `docs/htui-keys.md` is regenerated. Integrate on a folder (C35): `integrate_refusal` (`:2087`) and
  `integrate_field` (`:2105`) call T4's `IntegrateMode::folder_refusal`; a folder's edit form has no integrate row at all.
- **Kind row mechanics** (C55): the integrate choice row exists only on `EditRepo` (`open()` sets `integrate` to `None` at
  `:903`; `open_edit` fills it at `:1004`). The kind row extends that mechanism to the new-repo form: the editor gains a
  `kind: Option<Vcs>` slot set by `open` for `EditorKind::NewRepo` only, cycled by the same choice key, shown with
  `HINT_EDITING_CHOICE` when the cursor is on it, read at submit.
- **Tests first** (snapshots at the existing 100- and 80-column sizes):
  - `editor_repo` (moved): the new-repo form with `kind  git`; a new snapshot with `kind  folder`; submitting a folder with a
    typed remote shows the refusal notice and sends nothing;
  - a tree with a folder row (`folder  —`) and an archived row (dimmed, `archived 2026-…`) — git rows byte-identical to
    `demo_80`'s;
  - `a` on the primary of two live repos opens the pane with the other as successor; `j` cycles; `Enter` sends
    `ArchiveRepo { successor: Some(..) }`; `Esc` sends nothing; `a` on a non-primary or the only repo: a confirm, `successor:
    None`; `a`/`e`/`p`/`b` on an archived row: a notice, no request;
  - the hint row of `it__hierarchy__demo.snap` is unchanged (the new hint sits past the cut-off);
  - keys: the catalogue lists `settings.hierarchy.archive` (or the id the catalogue mints), `CATALOGUE.len()` is 300,
    `views.rs` resolves `a` on the browse stack, `docs/htui-keys.md` in step (`keys_file.rs`);
  - folder repo's edit form: `push` is never offered (no integrate row); a git repo's integrate row unchanged;
  - Workspaces tab: an archived repo is not listed, a folder shows `folder`, `it__workspaces_tab__project_100` unchanged.
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^hierarchy::/) or test(/^keys::/) or test(/^keys_file::/) or test(/^no_hardcoded_keys::/) or test(/^workspaces_tab::/))'`;
  `cargo nextest run -p htui --all-features -E 'not binary(it) and test(/settings::hierarchy|keys::/)'`; `cargo insta pending`
  shows nothing outside `it__hierarchy__`.
- **Verifier**: no.

### T9 — Docs

- **Depends on**: T6, T8 (describes what they shipped). May run beside T8 (no shared file).
- **Files** (owned; C68): `docs/htui-worker.md` (isolation per repo; folder `copy` and the manifest; `folder_conflict` and
  how to clear it: resolve the file, then `Unblock`; repo-less runs; the session folder), `docs/htui-docker.md` (`:3`,
  `:212`, `:349`, `:358`: `copy` isolation on a target — say a folder is refused on a driven target), `docs/htui-mcp.md`
  (`:84`, `:622`: the `command_run` repo argument — names live repos; a folder repo's tree is its copy or the folder),
  `README.md` (`:189`, what `N` creates: a project's repos may be git checkouts or plain folders). `docs/htui-cli.md` is
  T7's; `docs/htui-keys.md` T8's; `docs/htui-dev.md` is not touched.
- **Check**: `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh` (links), read-through.
- **Verifier**: no.

## Lane

One serial lane on `hr/MOD-145`: **T1 → T2 → T3 → T4 → T5 → T6 → T7 → T8**, T9 beside T8. Foundation: T1, T2, T3, T5
(verifiers on those and on T6). Independence by files: T4 (`graph.rs`, `engine.rs` `resume_window` list, `item_spec.rs`, `integration.rs`) and T5
(`isolate.rs`, `isolate/{real,folder,copy}.rs`, `fake.rs`, `engine/target.rs`, `target/isolate.rs`, `htui-core` `prompt/digest.rs`,
`htui-worker` `runtime.rs`, the `RepoCheckout` literal files, `tests/it/{gix_isolator,folder_isolate,main}.rs`) share no file
and **may run in parallel after T3**; T6 waits for both. T9 may run beside T8. Everything else is serial.
T2 owns every literal-sweep file once; later tasks own only what their section lists.

**Too big for one plan?** It fits: nine sections; each brief (shared decisions ~190 lines + patterns 18 + the task) is 219–263 lines, cut into
`.claude/plans/mod-145-folder-repos-and-repo-less-runs.briefs/T1.md`…`T9.md`. If the
run must split, cut after T3 (milestone 1: schema, model, store law — mergeable alone, nothing reads `vcs` yet but the
stores) and plan T4–T9 again against the merged tree.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-store/migrations/0060_repo_kinds.sql` | CREATE | T1 |
| `crates/htui-store/tests/it/migrations.rs` | UPDATE | T1 |
| `crates/htui-core/src/model/{hierarchy,kind,run}.rs`, `store/mem.rs`, `crates/htui-store/src/pg/{read,write}.rs`, `.sqlx/` | UPDATE | T2 (also T3) |
| the sweep set (74 files, T2's list) | UPDATE | T2 |
| `crates/htui-core/src/store/{traits,worker,conformance}.rs`, `crates/htui-store/src/{writer,worker}.rs`, `cache/refresh.rs` | UPDATE | T3 |
| `crates/htui-store/cache_migrations/0018_repo_kinds.sql` | CREATE | T3 |
| `crates/htui-agent/src/conformance.rs`, `crates/htui-agent/tests/it/recorder.rs`, `crates/htui-store/tests/it/{cache,pg_conformance}.rs` | UPDATE | T3 |
| `crates/htui-worker/src/views.rs` | UPDATE | T3 |
| `crates/htui-orch/src/graph.rs` (incl. `child_run`), `engine.rs` (`resume_window` list), `crates/htui-core/src/model/{item_spec,integration}.rs` | UPDATE | T4 |
| `crates/htui-orch/src/isolate.rs`, `isolate/{real,copy}.rs`, `fake.rs`, `target/isolate.rs`, `crates/htui-core/src/prompt/digest.rs`, `crates/htui-worker/src/runtime.rs` | UPDATE | T5 |
| `crates/htui-orch/src/isolate/folder.rs`, `crates/htui-orch/tests/it/folder_isolate.rs` | CREATE | T5 |
| `crates/htui-orch/src/{engine,closeout,conformance}.rs`, `engine/target.rs`, `crates/htui/src/run_worker.rs` | UPDATE | T6 (`target.rs` delegate also T5) |
| `crates/htui-orch/tests/it/folder_run.rs` | CREATE | T6 |
| `crates/htui/src/{hierarchy,store_worker,state_cmd}.rs`, `docs/htui-cli.md` | UPDATE | T7 |
| `crates/htui/src/ui/tabs/settings/hierarchy.rs`, `crates/htui/src/keys/{catalogue,views}.rs`, `docs/htui-keys.md`, the Workspaces tab's repo-row file, `tests/it/keys_file.rs`, snapshots | UPDATE | T8 (one arm in T7) |
| `docs/htui-worker.md`, `docs/htui-docker.md`, `docs/htui-mcp.md`, `README.md` | UPDATE | T9 |

No change to `htui-mcp` (no tool reads or writes a repo row: C60). No change to `SnapshotPhase` or `GraphSnapshot`.

## Estimates

- **Snapshot sweep** (re-estimated after C63): **1 moved** (`it__hierarchy__editor_repo.snap`: the new-repo form gains the
  kind row). Repo-dependent text also appears in `it__hierarchy__demo`, `demo_80`, `inferred` (git repo rows, browse hint),
  `it__workspaces_tab__project_100` (repo rows), "no repos yet" in 10 `workspaces_*` snapshots, "this project has no repo"
  in `backlog__detail_prompt` and `prompt_preview__preview_ana_2`/`_feat_1`, `skills__repo_picker`, and
  `workspaces_create__project_form_new_repo_100`. All of those render git repos or no repos, whose bytes P3/P21/P23 keep,
  and the Workspaces tab keeps its format for git rows (T8), so they are expected **not** to move; any that does is a
  bug per P23. **New 5–6** (T8): folder form, folder/archived rows at 100 and 80 columns, archive pane, maybe one
  Workspaces-tab folder row. `cargo insta test --workspace` is the real count.
- **`.sqlx`**: 741 files today; 15 queries touch `repo` (C65: `1702e5eb`, `242e4202`, `28b84019`, `2fba05d5`, `338930c9`,
  `3cd9750b`, `3ceb3065`, `6bf07815`, `6e46ebd1`, `74d1079b`, `8dc05c6c`, `adc566fc`, `c0f27aed`, `d40b5036`, `f3dd4363`), 5 of
  them return full rows (`28b84019`, `3ceb3065`, `6bf07815`, `74d1079b`, `adc566fc`; `refresh_repo`'s `adc566fc` selects no
  `integrate`). **Re-hashed ~18**: those 5, `box_choices` (`f3dd4363`), `create_run`'s scope check (`1702e5eb`) (7); the 8
  `step_graph_phase` queries with full column lists; the 3 `run_step_tree` queries listing `dirty`; possibly the demote
  queries `6e46ebd1`/`2fba05d5`. **New ~8–10**: project lock, archive (read, active-run count, archive, promote),
  `repos_with_archived`, `set_isolation_path`, `record_folder_sync` (+ its `run_step` touch). Net ~26–30 files.
- **Literal sweep** (C64, fact-checked): `NewRepo` 76, `StepGraphPhase` ~71, `RunStepTree` 26, `model::Repo` ~7 (T2);
  `RepoCheckout` 20, `PreparedTree` 6 (`real.rs` ×3, `fake.rs`, `target/isolate.rs` ×2; T5). `StoreRequest::CreateRepo`
  literals (T7). The compiler is the authority.

## What the tree contradicts (PRD and ANA-35 against `1e7e6235`)

1. **"MCP … carry `vcs`/`archived_at`" (PRD MVP 8).** `htui-mcp` has no repo surface: no tool reads or writes a `repo` row
   (C60). Nothing to change there; the cache mirror half stands (P6).
2. **"Clone onto a box … refused for folders" (MVP 7, §7.2).** No path clones a registered repo onto a box today; that is
   MOD-108 (open, Wave 1, running in parallel). This plan ships `folder_not_cloneable` for it and a note; the
   driven-target refusal is real (P19).
3. **§11 "no constraint trigger exists in the schema yet"** — false: `0036_activity_event.sql` has four
   `DEFERRABLE INITIALLY DEFERRED` constraint triggers. The DDL of P1 was also run on PG 18.7 (C3–C5).
4. **§7.9 `run_step_tree.base_ref DROP NOT NULL`** — kept `NOT NULL` with a sentinel (P10): ~300 references to a `String`.
5. **§2.3 "the Settings form lets the person type `n` (`hierarchy.rs:683-693`)"** — stale: the edit form never carries the
   flag (`p` is its only writer, D12); the reachable path is the new-repo form's `primary (y/n)` on a first repo and
   `update_repo(is_primary: Some(false))` through the store. MOD-106's gap is real; the citation moved.
6. **§7.2 seeded `needs_repo = true`** — with today's shared seed and the repo-less demo fixture this would refuse every
   demo run; consistent with the PRD's out-of-scope line, seeds stay `false` and only the migration backfills (P9). The
   scope row's WS graph has a `review` phase, so the backfill must key on `project.type = 'software'`, not on the name alone.
7. **Found, not in the PRD**: `recover::classify` requires a commit row per scope repo (folders write none: P16), and
   `GixIsolator::cleanup`'s landing loop opens every configured checkout as git (a folder would log a failure on every run:
   P14). Both are in the plan.
8. ANA-35's line numbers are stale throughout (`GixIsolator::prepare` is `real.rs:2022`, not `:1429`; `create_repo`
   `pg/write.rs:6809`, not `:2532`); every citation here is re-read.

## Validation

```bash
# per task: the Check line of its section (crate-scoped)
# before handing back the lane, once:
cargo check --workspace --all-targets --all-features
cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features
bash scripts/gate.sh            # the maintainer's, on the host, at merge (item runs never run it)
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| Existing tests build a project whose first repo is non-primary and assert "no primary" behaviour; MOD-106 makes it primary | Medium | T3's check runs both stores' suites; T6 runs all of `htui-orch`; failures are expectation changes, fixed in the owning task and named in its report |
| A store path trips the deferred trigger at `COMMIT` (order of demote/archive/promote) | Medium | P4's write order; the Pg conformance run sees every path; the trigger message names the project and counts |
| Copy-back races a person editing the folder | Medium | P8: three-way check per path, all folders checked first, atomic per-file rename; `folder_conflict` parks |
| Large folders: the manifest digests every file | Low | Bounded by `copy_max_total_bytes` (measured first); excludes apply |
| Migration number collides with a parallel Wave 1 item (MOD-108, MOD-129…) | High | Renumber at `scripts/hr collect`; the cache file too; tests name the version in one constant each |
| MOD-108 edits repo/box code in parallel | Medium | Only the sentence seam here; `hierarchy.rs`/`store_worker.rs` conflicts resolved at collect |
| Archive refused forever by a stuck active run (`stopped` or `waiting`, C15) | Low | `repo_in_use` names the count; cancelling the run frees it |
| An archived repo's terminal run cleanup retried later finds no checkout (`repo_map` is live-only) | Low | Archive is refused while any live run scopes it; a later manual cleanup reports `no checkout` and leaves trees for the operator |
| `files_changed` not mirrored: an offline close-out preview lacks the count | Low | Close-out is written online by the engine; the mirror shows rows without it |

## Acceptance

- [ ] T1–T9 complete; verifiers on T1, T2, T3, T5, T6 clean.
- [ ] A folder-only project runs a graph to `done` under `copy` and under `local`; a mixed software project runs its code
      phases with no setting changed; a repo-less project runs a `needs_repo = false` graph to `done` with no git probe and
      `isolation_path` recorded (T6 `folder_run.rs`).
- [ ] Every refusal of §7.2's list fires before anything starts, each with a pinned sentence (T4, T6 driven, T3 store).
- [ ] "Repos but no primary" is unreachable on MemStore and Postgres, and the deferred trigger refuses a raw write (T3).
- [ ] `run_to(59)` → plant → `run_to(60)` backfills are correct (T1).
- [ ] One snapshot moved (`it__hierarchy__editor_repo`); `.sqlx` current; `cargo check --workspace` green.
- [ ] Close-out notes owed: MOD-108 (`folder_not_cloneable`), MOD-148 (seeds, `needs_repo` toggle, OQ-2), migration number.

## Claims to verify

Each claim the plan relies on, with how to check it. Verdicts from the fact-check of 2026-11-26 (3 agents): 3 FALSE, 11 PARTLY, the rest TRUE; every correction is folded into the sections it affects.

| # | Claim | How to check | Verdict |
|---|---|---|---|
| C1 | PG in the sandbox is 18.7; `repo` is `id, project_id, name, remote_url, default_branch NOT NULL DEFAULT main, is_primary, created_at, updated_at, integrate` with `chk_repo_integrate`, `uq_repo_primary`, `trg_repo_updated_at` | `sqlx migrate run` on a scratch DB, `\d repo` (done once on `htui_plan_mod145`, kept) | TRUE — note: scratch DB `htui_plan_mod145` already carries P1's DDL, so `\d repo` there is not today's schema; checked on a fresh DB |
| C2 | The auto-named unique is `repo_project_id_name_key` | `\d repo` on the scratch DB | TRUE |
| C3 | `CREATE CONSTRAINT TRIGGER … AFTER INSERT OR UPDATE OR DELETE … DEFERRABLE INITIALLY DEFERRED FOR EACH ROW` is accepted on PG 18 and a plpgsql `RAISE … USING ERRCODE='23514', CONSTRAINT=…` surfaces at `COMMIT` | re-run P1 in a `BEGIN … ROLLBACK` on the scratch DB; insert a non-primary first repo, `COMMIT` | TRUE |
| C4 | Demote-then-promote in one transaction commits; archive-primary-in-place hits `chk_repo_archived_not_primary`; archive + promote commits; archiving the last live repo commits; deleting the project cascades quietly | the scratch-DB script of this plan (T1 turns it into tests) | TRUE |
| C5 | `chk_repo_git_fields` refuses a folder with a branch, remote or non-local `integrate`; `uq_repo_live_name` lets an archived name be reused | same | TRUE |
| C6 | `0036_activity_event.sql` already defines four deferrable constraint triggers (ANA-35 §11 says none exist) | `pg_trigger where tgconstraint <> 0`; `migrations/0036_activity_event.sql:288-316` | TRUE |
| C7 | Latest Postgres migration is `0059_status_requests.sql`, latest cache migration `0017_target_probed_by.sql` | `ls crates/htui-store/migrations cache_migrations` | TRUE |
| C8 | `Repo` (`model/hierarchy.rs:180-204`), `NewRepo` (`:210-225`), `RepoPatch` (`:231-252`) have the fields this plan names; `Repo.integrate` uses `skip_serializing_if` | read the three structs | TRUE |
| C9 | MemStore `State::create_repo` leaves a first non-primary repo non-primary and `update_repo(Some(false))` simply unsets (`mem.rs:4183-4292`) | read the bodies | TRUE |
| C10 | PgStore `create_repo`/`update_repo` (`pg/write.rs:6809-6944`) demote before the row write in one transaction; a stale `update_repo` rolls back | read the bodies | TRUE |
| C11 | `PgStore::repo_row`/`repo_rows` (`pg/read.rs:~3906-4011`) select every row of the project, ordered by `name COLLATE "C"` | read; `.sqlx/query-28b84019…`, `3ceb3065…` | TRUE |
| C12 | `map_sqlx` maps SQLSTATE class 23 to `StoreError::Constraint("<constraint>: <message>")` | `crates/htui-store/src/error.rs:17-50` | TRUE |
| C13 | Production callers of `repos(project)` are the ~35 listed by `.repos(` (engine ×11, graph ×4, target ×4, capture, revalidate, reads ×2, htui ×10, worker runtime) and each is a scope/overlap/map/live-run reader except `reads.rs` (run history), `close_out`, `land_taken` and Settings `snapshot`, which switch to `repos_with_archived` | Gortex `search text ".repos("`; read each call site | PARTLY — 34 production callers; missed `htui-worker/src/views.rs:435` `repo_names` (UFCS `WorkerStore::repos(`, history → `repos_with_archived`, T3) and `engine.rs:1765` `no_checkout` (UFCS); htui has 9 (`workspace_setup.rs:1317` is in tests). Sweep `::repos(` too |
| C14 | `run.repo_scope` is `uuid[]` in Postgres (`$2 = ANY(repo_scope)` works) and `Vec<RepoId>` on `Run` | `\d run`; `model/run.rs` `Run` | TRUE |
| C15 | `RunStatus` has `queued, running, awaiting_approval, stopped` as its non-terminal states | `model/run.rs` `RunStatus` | FALSE — `RunStatus` also has `waiting` (MOD-143); active = queued, running, awaiting_approval, stopped, waiting: use `RunStatus::is_active()` (P4, T3, Risks amended) |
| C16 | `box_choices` (`pg/write.rs:5579`) and `create_run`'s scope check (`:10337`) join `repo` without an archive filter, and MemStore has the same two reads | read both stores | TRUE |
| C17 | `WriteStore: ReadStore`; its implementors are MemStore, PgStore, `Writer` (`writer.rs:438`), `UsageSpy` (`htui-agent/src/conformance.rs`), `SpyStore` (`htui-agent/tests/it/recorder.rs:499`); the `backend.rs:6`/`pg/relay.rs:4` hits are not impls | Gortex text `impl WriteStore for`, `impl<S: WriteStore> WriteStore`; read the two odd hits | TRUE |
| C18 | `WorkerStore` is implemented by MemStore (`htui-core/src/store/worker.rs:1118`), PgStore and `Writer` (`htui-store/src/worker.rs:131, 943`), and has `repos` (`:317`) | read | TRUE |
| C19 | Where `htui_core::model` re-exports `hierarchy` types (so `Vcs` is `htui_core::model::Vcs`) | `model.rs`/`model/mod.rs` `pub use` | TRUE |
| C20 | `str_enum!` gives the wire strings and the sqlx text decode used as `integrate AS "integrate: IntegrateMode"` | `model/integration.rs:17`; the macro's definition | TRUE |
| C21 | `StepGraphPhase` (`model/kind.rs:521-613`) puts `#[serde(default)]` on every later column | read | TRUE |
| C22 | `RunStepTree` is `run_step_id, repo_id, mode, path, base_ref: String, dirty` and derives `Serialize` | `model/run.rs:~452` | TRUE |
| C23 | `upsert_step_tree` writes `run_step.isolation_path` only for a non-empty batch, and an empty batch is relied on as a fence check (`pg/write.rs:12484-12566`; MemStore alike) | read both | TRUE |
| C24 | Cache `repo` (`0001_mirror.sql:69-73`) has `default_branch NOT NULL`; `refresh_repo` (`cache/refresh.rs:840-880`) binds 8 columns; cache `schema_version` is `PgStore::schema_version` so a new migration rebuilds the mirror | read; `cache/mod.rs:136-171` | TRUE |
| C25 | No cache reader builds a `Repo` (`0013_integration.sql:7`); the mirror joins `repo` only for names | Gortex text `FROM repo`/`JOIN repo` in `cache/read.rs` | TRUE |
| C26 | `Isolator::prepare(run, step, scope: &[RepoId], isolation, slot) -> Prepared`; `Prepared { trees, cwd, extra_dirs }`; `PreparedTree { tree, before_hash }` (5 literals) | `isolate.rs:65-110, 234-241` | PARTLY — `PreparedTree {` ×6: `real.rs:752,826,963`, `fake.rs:1124`, `target/isolate.rs:573,1430` (`ChannelIsolator`; T5 owns them) |
| C27 | `GixIsolator::prepare` dispatches the whole scope on one mode (`real.rs:2022-2051`); `prepare_worktree` and `prepare_copy` call `self.cli()` first (`:801`, `:936`); `prepare_in_place`'s `cwd` is the primary, else the first, else the session dir (`:767-778`) | read | TRUE |
| C28 | `capture_rows` dispatches per `tree.mode` (`:1047-1070`); `cleanup`'s landing loop calls `git::worktree_by_path` for every configured checkout whose landing path is absent (`:2394-2432`); `reset` skips `worktree|copy` rows unread (`:2468-2472`) | read | TRUE |
| C29 | `frozen_integrate` runs after `resolve_or_refused_with` returns (from `resolve_with`), so P11's checks precede it | Gortex `callers` of `frozen_integrate` | PARTLY — `child_run` (`graph.rs:848-859`, from `engine.rs:6144` `child_new_run`) calls `overlap::resolve` and `frozen_integrate` directly: P11's check also goes there (T4) |
| C30 | Exhaustive `match`es on `ResolveError` outside `graph.rs` (htui UI/state code) — list them | Gortex text `ResolveError::`; compiler after T4 | TRUE — caveat: `engine.rs` `resume_window` (`:6306-6313`) lists the refusals then a catch-all `Err`; new variants join that list (T4) |
| C31 | `divide_refusal` is returned as `Err` (`graph.rs:1434-1436`) while the topology refusals are `Resolution::Refused` | read | TRUE |
| C32 | `snapshot_phase` refuses `LocalFanOut` per phase with no repo knowledge (`graph.rs:2488-2505`) | read | TRUE |
| C33 | `frozen_integrate` (`graph.rs:1045-1139`) uses `repo.default_branch` as `target_branch: String` and skips `Local` | read | TRUE |
| C34 | `item_spec::path_refusal` (`item_spec.rs:373-415`) refuses a bare entry only when no repo is primary | read | TRUE |
| C35 | `IntegrateMode::selectable_refusal(self, has_remote)` (`integration.rs:65`) has one production caller (Settings `integrate_refusal`) | Gortex callers | FALSE — 4 production callers: `prompt/settings.rs:802`, `ui/tabs/settings/hierarchy.rs:2087`, `:2105`, `ui/tabs/settings/prompt.rs:508`; signature kept, new `folder_refusal` for the two repo-row callers (P12, T4, T8) |
| C36 | `copy::check_source` refuses a source without `.git` (`copy.rs:264`); `measure_within_cap`, `copy_into_partial`, `finish_partial`, `excludes` are `pub`; `DEFAULT_COPY_EXCLUDE` has 7 build-output entries | read `isolate/copy.rs` | TRUE — caveat: `copy_tree` (`copy.rs:306`) runs `check_source` and `measure` counts `.git`: `CopySource` parameter added (P8, T5) |
| C37 | `sha2` is in `[workspace.dependencies]`; `htui-orch` depends on `gix`, `walkdir`, `serde_json`, `tempfile` but not `sha2` | root `Cargo.toml`; `crates/htui-orch/Cargo.toml` | PARTLY — `htui-orch/Cargo.toml:20` rules the one hasher is `htui_core::prompt::digest::sha256_hex` (`&str`); `tempfile` is dev-only. Decided: bytes/file hashers beside it in `htui-core`, no `sha2` in `htui-orch` (P8, T5) |
| C38 | How `copy_into_partial` treats symlinks and file modes (P8 copies back what it copied) | read `copy.rs:305-380` | TRUE |
| C39 | `FakeIsolator::prepare` (`fake.rs:1057-1153`) gives every repo the step's mode and logs `IsolatorCall::Prepare` | read | TRUE |
| C40 | `RunTrees` (`engine/target.rs:944-1041`) delegates each `Isolator` method through `delegate!`, so a provided method needs an explicit delegate | read | TRUE |
| C41 | `htui-worker` `repo_map` (`runtime.rs:1267-1286`) builds `RepoCheckout` from `checked_out` (which reads `repos()`); `pin_checkouts` reads `repo.default_branch` | read | TRUE |
| C42 | `walk_live_step` prepares, upserts the trees, then writes one `before` commit row per prepared tree (`engine.rs:6835-6883`); `candidate_live`/`part_live` do the same | read | TRUE |
| C43 | `reconcile_done_step` (`engine.rs:10415-10459`) records the commits on `Ok` and parks with a note on `Err` | read | TRUE |
| C44 | `verify` takes `cwd` from the primary tree and `VerifyStage` carries `session_cwd` (`engine.rs:7551-7590`); `opening` refuses "the step has no tree to chat in" (`:2783-2788`); `chat_dirs` (`:13136-13153`); `RunStep.isolation_path` exists | read | TRUE |
| C45 | A public way to "open as a git repository" usable from `htui` (`htui_orch::isolate::git::open` or a `gix::open` dependency of `htui`) | Gortex symbols `git.rs` `open`; `crates/htui/Cargo.toml` | TRUE |
| C46 | `recover::classify` (`recover.rs:280-317`) needs a commit row for every scope repo, and the engine passes `run.repo_scope` (`engine.rs:4785`) | read | TRUE |
| C47 | `closeout::summary` takes 8 inputs and builds rows from commits only; the engine calls it once (`engine.rs:3310`) with `repos()` | read `closeout.rs` | TRUE |
| C48 | `prepare_stage` refuses components before `targets.open` (`engine/target.rs:302-316`) and reads `repos()` at `:317` | read | TRUE |
| C49 | `state_target`/`cwd_project` (`state_cmd.rs:264-364`) map a cwd through `repo_box_path` only; `--search-items` shares `cwd_project` | read; Gortex callers | TRUE |
| C50 | The workspace folder is `workspace_box_path.folder_path`, defaulting through `htui_core::model::workspace_folder`; `htui::hierarchy::workspace_root` resolves it | read | TRUE — caveat: `workspace_root` takes a `HierarchySnapshot`; the CLI uses `workspace_box_paths(ws)` + `workspace_folder` + home (T7) |
| C51 | `htui/src/hierarchy.rs` `REQUEST_NAMES` has 13 entries, `SetRepoPath` goes through `canonical`, `infer`/`infer_one` walk `.git` checkouts | read | TRUE |
| C52 | `crates/htui/src/run_worker.rs:276-277` carries the fixture comment admitting repo-less chat fails | read | PARTLY — `run_worker.rs:277-278`, test helper `seeded()`; it explains why a primary repo is added, it does not say chat fails (T6) |
| C53 | Settings `NewRepo` form (`ui/tabs/settings/hierarchy.rs:921-939`) has `name, remote url, default branch, primary (y/n)` with `y` for a first repo; `EditRepo` never sends `is_primary`; `p` sends `Some(true)` (`:1084-1103`); the repo row format is `:590-608` with `PRIMARY = " · primary"` | read | TRUE |
| C54 | `HINT_BROWSE` order (`:117-129`) and `it__hierarchy__demo.snap`'s hint cut at `m memory …` | read both | TRUE |
| C55 | The integrate choice row (`editor.on_integrate()`, `HINT_EDITING_CHOICE`) is the pattern for a kind row | read the editor | TRUE — note: the integrate row exists only on `EditRepo` (`:903`, `:1004`); T8 extends the mechanism to the new-repo form |
| C56 | `StoreReply::HierarchyJoined { shared_prefixes }` is the precedent for a reply carrying a notice | `store_worker.rs` | TRUE |
| C57 | `a` is unbound in `views::HIERARCHY_BROWSE` (or name the free key T8 must use) | `keys/views.rs`, `keys/catalogue.rs` | TRUE |
| C58 | What pins the key catalogue: the default `keys.toml` print, `docs/htui-keys.md` sync, counts in `tests/it/keys*.rs` | Gortex text `HierarchyMemory` (catalogue `:998,1579,3532,3837`; views `:276,2633`) and the keys tests | PARTLY — new `Act`: `catalogue.rs:4090` `CATALOGUE.len()` 299 → 300, `ALL` (`:3312`), `position()` (`:3617`, `=> 299`), `views.rs` `the_view_stacks_resolve_as_designed` (`:2526`), regenerate `docs/htui-keys.md` (`keys_file.rs:830-849`) (T8) |
| C59 | `seed.rs` `PhaseSeed` has `name, input_kinds, gate_hard` only; `KINDS` and `WORKSPACE_KIND` (`plan`, `review`) share `phase_row`'s defaults | `seed.rs:30-200` | TRUE |
| C60 | `htui-mcp` has no repo read or write (no `Repo`, `repos`, `is_primary` in `crates/htui-mcp`) | Gortex text in `crates/htui-mcp` | TRUE |
| C61 | The demo fixture holds no repos, and engine cases add one through `Harness::add_primary_repo` | `htui-core/src/fixtures.rs` `demo_data`; `engine.rs:13723` | PARTLY — also inline `NewRepo` at `engine.rs:14193, 15325, 20287, 23759, 23942, 24437, 25315, 25545` (T2 sweep) |
| C62 | Whether the WS scope row's graph is owned by the scope row (`project_id`, type `workspace`) or by the workspace (`workspace_id`): P9's backfill excludes both | MemStore/Pg bootstrap of a workspace; `step_graph` columns | TRUE |
| C63 | Of 472 `.snap` files, only `it__hierarchy__demo_80`, `editor_repo`, `inferred` show a repo row and only `it__hierarchy__demo` shows the browse hint with `primary`; none holds `Repo`/`RunStepTree` JSON | JS scan of `*.snap` (done); `cargo insta test --workspace` after T8 | FALSE — repo-dependent text also in `it__hierarchy__demo`, `it__workspaces_tab__project_100`, 10 `workspaces_*` ("no repos yet"), `backlog__detail_prompt`, `prompt_preview__preview_ana_2`/`_feat_1`, `skills__repo_picker`, `workspaces_create__project_form_new_repo_100`; Estimates re-done (still 1 expected to move) |
| C64 | Literal counts: `NewRepo {` 78, `StepGraphPhase {` 83, `RunStepTree {` 29, `RepoCheckout {` 21, `PreparedTree {` 5; `Repo {` 176 hits of which ~50 are `Repo` literals | Gortex text search per pattern; the compiler | PARTLY — `NewRepo` 76, `StepGraphPhase` ~71, `RunStepTree` 26, `RepoCheckout` 20, `PreparedTree` 6; `model::Repo` only ~7 literals (T2, T5, Estimates) |
| C65 | `.sqlx` holds 741 files; the repo queries are the 15 ids listed in Estimates; 8 phase and 3 step-tree queries carry full column lists | JS scan of `crates/htui-store/.sqlx` (done) | PARTLY — 15 queries touch `repo` (listed in Estimates), 5 return full rows; `refresh_repo` (`adc566fc`) selects no `integrate` |
| C66 | `.sqlx` is regenerated with `DATABASE_URL=…/htui_sqlx cargo sqlx prepare -- --all-targets --all-features` (README `:789`), `cargo sqlx prepare --check` verifies | `README.md:785-795`; `.cargo/config.toml` | TRUE |
| C67 | `HTUI_TEST_DATABASE_URL` is set in this sandbox and Pg tests skip without it (`testkit.rs:31-34`) | `printenv`; read | TRUE |
| C68 | Which docs describe repos/isolation today (`htui-dev.md`, `htui-worker.md`, `htui-cli.md` `--cwd`) | read the docs | PARTLY — docs: `htui-cli.md` (T7), `htui-worker.md`, `htui-docker.md` (`:3,212,349,358`), `htui-mcp.md` (`:84,622`), `README.md:189`; not `htui-dev.md` (T9) |
| C69 | `common::bare_db()` and `MIGRATOR.run_to(n, pool)` are the staging helpers of `tests/it/migrations.rs` | `migration_0039_creates_integration` | TRUE |
| C70 | Three `CASES` lists exist (`htui-core/src/store/conformance.rs:185`, `htui-agent/src/conformance.rs:186`, `htui-orch/src/conformance.rs:781`) and a count pin follows each | read; Gortex text `CASES.len()` | PARTLY — only orch pins a count (`htui-orch/src/conformance.rs:24442`, `CASES.len()` 344 with a sum message: bump per orch case, T6); core/agent need the name in `CASES` plus a `run_case` arm (T3) |
| C71 | MemStore's delete reach counts repos without going through `repos()` (so archived rows are still counted as Pg's `project_reach` does) | `traits.rs` `DeleteReach::add` (`:6495`); MemStore's reach builder | TRUE |
| C72 | `GixIsolator::with_git` is available to integration tests under `test-support` (`real.rs:372`) | read; `htui-orch` features | TRUE |
| C73 | The engine resolves a run's repos for `land_taken` (`engine.rs:4475`) by id from `repos()` | read | TRUE — note: `engine.rs:4473-4480` names repos from `repos()`; switch to `repos_with_archived` (T6) |
