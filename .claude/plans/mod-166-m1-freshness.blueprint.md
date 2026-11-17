# Blueprint: MOD-166 M1, freshness facts and sweep

**Source PRD**: `.claude/prds/mod-166-memory-freshness.prd.md`, milestone 1. **Precedent**: `.claude/plans/mod-164-capture.plan.md` D1-D12.

Your six-point design holds, with these amendments:
- **(A) Columns, not side tables.** Paths and stamps go on `memory_entry` as columns (D1).
- **(B) MOD-164's "held by a person" test breaks.** Today it is `version > 1`. Once the sweep writes revisions, it would read a sweep-flagged run entry as a person's (D3).
- **(C) Pins need a box id.** Each box has its own clone, so a commit missing from one box proves nothing (D7).
- **(D) The change check uses merge-base (`...`), not `before..after`.** A pin is often on a run branch that is not merged yet (D7).
- **(E) No 40-hex CHECK on `pin_commit`.** The fake isolator's commits are `fake:after:…` (`fake.rs:944`).
- **(F) Verbs take `at`.** Postgres conformance can then exercise auto-retire without a fake database clock.

## (a) Design decisions

**D1 - Migration `0046_memory_freshness.sql` (Postgres only, not mirrored).** Pins and stamps are columns, not tables.
- There are at most 5 paths and 5 stamps per entry. Both are read and written whole and never queried by path.
- `evidence JSONB` (0033) is the precedent.
- A side table would cascade from `project`. That would add two `DeleteReach` fields, which moves `pg_criteria.rs`'s positional `TABLES: [&str; 33]` (:3461), `project_reach` (`pg/write.rs:1353`) and MemStore's `ProjectReach`. Columns avoid all of that.

```sql
ALTER TABLE memory_entry
  ADD COLUMN trusted BOOLEAN NOT NULL DEFAULT false,
  ADD COLUMN person_touched BOOLEAN NOT NULL DEFAULT false,          -- D3
  ADD COLUMN suspect_reason TEXT CONSTRAINT chk_memory_entry_suspect_reason
        CHECK (suspect_reason IN ('pin','requirement','usage')),
  ADD COLUMN suspect_since TIMESTAMPTZ,
  ADD COLUMN pin_repo_id UUID REFERENCES repo(id) ON DELETE SET NULL,
  ADD COLUMN pin_commit TEXT,                                         -- no hex CHECK, as commit_hash
  ADD COLUMN pin_paths TEXT[],
  ADD COLUMN pin_box_id UUID REFERENCES box(id) ON DELETE SET NULL,   -- D7
  ADD COLUMN requirement_stamps JSONB NOT NULL DEFAULT '[]'::jsonb,   -- [{requirement_id,key,version}]
  ADD COLUMN baseline_shown INTEGER NOT NULL DEFAULT 0,
  ADD COLUMN baseline_failed INTEGER NOT NULL DEFAULT 0,
  ADD CONSTRAINT chk_memory_entry_suspect CHECK (
        (suspect_since IS NULL) = (suspect_reason IS NULL)
        AND (state <> 'suspect' OR suspect_since IS NOT NULL)
        AND (state <> 'active'  OR suspect_since IS NULL)),          -- closed rows keep why, for audit
  ADD CONSTRAINT chk_memory_entry_pin CHECK (
        (pin_commit IS NULL) = (pin_paths IS NULL)
        AND (pin_paths IS NULL OR cardinality(pin_paths) BETWEEN 1 AND 5)
        AND (pin_commit IS NOT NULL OR (pin_repo_id IS NULL AND pin_box_id IS NULL))),
  ADD CONSTRAINT chk_memory_entry_stamps CHECK (
        jsonb_typeof(requirement_stamps) = 'array' AND jsonb_array_length(requirement_stamps) <= 5),
  ADD CONSTRAINT chk_memory_entry_baseline CHECK (
        baseline_shown BETWEEN 0 AND shown_steps AND baseline_failed BETWEEN 0 AND shown_failed);
CREATE INDEX idx_memory_entry_pin_repo ON memory_entry(pin_repo_id) WHERE pin_repo_id IS NOT NULL;
CREATE INDEX idx_memory_entry_pin_box  ON memory_entry(pin_box_id)  WHERE pin_box_id  IS NOT NULL;
-- D3 backfill: before 0046 only a person's amend could move a live run entry past version 1
UPDATE memory_entry m SET person_touched = true
 WHERE m.source = 'run' AND EXISTS (SELECT 1 FROM memory_entry_revision r
                                     WHERE r.entry_id = m.id AND r.reason = 'amended');
ALTER TABLE memory_entry_revision ALTER COLUMN author_id DROP NOT NULL,          -- Q1
  ADD CONSTRAINT chk_memory_entry_revision_author CHECK (author_id IS NOT NULL OR reason IN
      ('suspect_pin','suspect_requirement','suspect_usage','auto_retired'));
```

- **Pin and stamp rules.**
  - `chk_memory_entry_person_has_no_run` is untouched, so a person's entry may carry a pin and stamps (M3).
  - A repo deleted under a pin leaves `pin_repo_id` NULL with the commit kept. The judge reads that as a stale pin.
  - A deleted requirement keeps its stamp. The sweep finds no current version for it and flags `requirement`.
- **0033's `trg_memory_entry_updated_at` WHEN clause** still covers this: every new column is outside the three counters, so writing one moves `updated_at`.
- **Comments.**
  - New `COMMENT ON COLUMN` for the 11 new columns and `memory_entry_revision.author_id` go into a new `MOD166_COLUMN_COMMENTS` (12 entries). Chain it into the three chains of `tests/it/migrations.rs` (:1600, :1686, :1714; :1722 asserts "exactly the listed").
  - Restate three comments: `memory_entry.state` ("Nothing in M1 sets suspect" is now false), `memory_entry.confirmed_at` (reconfirm sets it) and `memory_entry_revision.reason` (the new reasons). `MOD163_COLUMN_COMMENTS` (:879) carries the 0046 texts for those three, the same way `MOD163_TABLE_COMMENTS` (:1090) carries 0033's.
- **What does not move.**
  - No new table: `TABLES` stays 64 (`migrations.rs:43,191`). `pg_criteria.rs` and `DeleteReach` do not move.
  - Nothing is mirrored: no cache migration, and `connection__confirm` does not move. `schema_version()` is derived from `MIGRATOR` (`pg/mod.rs:761`).

**D1a - Count pins** (45 -> 46, prose included):
- `tests/it/connect.rs`: :140-141, :155-157 and :241-242.
- `tests/it/migrations.rs`:
  - the versions vector `1..=45` and its prose at :152;
  - `Pending(45)` at :4621-4622 and :4722-4723;
  - `MigrationsPending(45)` at :4731-4732 and :4754-4755;
  - the applied count at :4906-4907.
- Leave `MIGRATOR.run_to(45, …)` at :10603 alone. The new backfill test copies its shape with `run_to(45)`, then inserts, then migrates.

**D2 - Model (`htui-core/src/model/memory.rs`).**
- `str_enum! SuspectReason { Pin => "pin", Requirement => "requirement", Usage => "usage" }`.
- `MemoryEntry` gains one field, `#[serde(default)] freshness: MemoryFreshness`:

```rust
MemoryFreshness { trusted: bool, person_touched: bool, suspect: Option<MemorySuspicion>,
                  pin: Option<MemoryPin>, stamps: Vec<RequirementStamp>, baseline: MemoryUsage }
MemorySuspicion { reason: SuspectReason, since: DateTime<Utc> }
MemoryPin { repo_id: Option<RepoId>, commit: String, paths: Vec<String>, box_id: Option<BoxId> }
RequirementStamp { requirement_id: RequirementId, key: String, version: i32 }   // serde, the JSONB shape
NewMemoryPin { repo_id: RepoId, commit: String, paths: Vec<String> }
NewRunMemory += pin: Option<NewMemoryPin>, requirements: Vec<String>          // keys; T2
MemoryReconfirm { pin_commit: Option<String>, author_id: UserId, box_id: Option<BoxId> }  // T2
MemoryRevision.author_id: Option<UserId>                                      // Q1
pub const MEMORY_PIN_PATHS_MAX: usize = 5;  pub const MEMORY_STAMPS_MAX: usize = 5;
pub fn normalise_pin_path(raw: &str) -> Option<String>
```

- `normalise_pin_path` trims and strips a leading `./`. It refuses an empty or absolute path, a `\`, any `..` or empty segment, a NUL, and more than 512 bytes. Parse, stores and M3 all use it.
- **`MemoryEntry` literal sites:**
  - `prompt/fixtures.rs:813` (`memory_entry`);
  - `store/mem.rs:11140` (create);
  - `pg/rows.rs:768` (the `From<MemoryEntryRow>`);
  - `htui/tests/it/settings_memory.rs:59`.
- **Postgres decode.** `MemoryEntryRow` (`pg/rows.rs:691`) gains the columns. The `RETURNING` and `SELECT` lists change in five `query_as!` sites:
  - `pg/read.rs:1217` `memory_entries`;
  - `pg/write.rs:1496` `memory_cas_head`, :1578 `apply_memory_edit`, :1650 `insert_memory_entry` and :1808 `insert_run_memory_entry`.
  - The `MemoryRevision` decodes at `pg/write.rs:1546` and `pg/read.rs:1269` take a nullable author.
  - Then run `cargo sqlx prepare` against a migrated scratch database.

**D3 - Who holds an entry (fixes a MOD-164 hazard).**
- `run_memory_held_by_a_person(source, version)` is `source == Person || version > 1` (`store/traits.rs:4885`). The two callers are `mem.rs:11365` and `pg/write.rs:14047`.
- Once the sweep writes revisions, a flagged run entry sits at version 2. Every later capture on its subject would then answer `PersonHolds` and could never supersede it.
- **Fix.** The signature becomes `run_memory_held_by_a_person(source: MemorySource, person_touched: bool) -> bool`.
- `person_touched` is set by:
  - `amend_memory_entry`, which only people call (`htui/src/memory.rs:169`; the engine never amends);
  - `reconfirm_memory_entry` (D4, the person's verb);
  - `set_memory_trusted`.
- The Postgres holder query reads the column.
- A person-touched run entry also never auto-retires (D5). This extends the PRD's "person's entry" exemption; confirm it (Q4).

**D4 - Store verbs.** All are compare-and-set on `version`. Each starts with `memory_cas_head` (NotFound, then `Diverged`, then `memory_entry_closed`), writes `version + 1` and one revision, and answers `MemoryUpdate`.

```rust
// WriteStore (+5)
async fn requirement_versions(&self, ids: &[RequirementId]) -> Result<BTreeMap<RequirementId, i32>>; // unknown ids absent
async fn flag_memory_suspect(&self, id: MemoryEntryId, expected_version: i32, reason: SuspectReason,
                             box_id: Option<BoxId>, at: DateTime<Utc>) -> Result<MemoryUpdate>;
async fn auto_retire_memory(&self, id: MemoryEntryId, expected_version: i32, period: TimeDelta,
                            box_id: Option<BoxId>, at: DateTime<Utc>) -> Result<MemoryUpdate>;
async fn reconfirm_memory_entry(&self, id: MemoryEntryId, expected_version: i32,
                                reconfirm: MemoryReconfirm) -> Result<MemoryUpdate>;
async fn set_memory_trusted(&self, id: MemoryEntryId, expected_version: i32, trusted: bool,
                            author_id: UserId, box_id: Option<BoxId>) -> Result<MemoryUpdate>;
// WorkerStore twins (+4): item_requirements (ReadStore, for the capture prompt), requirement_versions,
// flag_memory_suspect, auto_retire_memory. The reconfirm twin for the model is M2's (it decides the fence).
```

- **flag:** an `active` entry only, else `Constraint(MEMORY_ENTRY_NOT_ACTIVE)`. It sets `suspect_reason` and `suspect_since = at`. The revision reason is `suspect_<reason>` with a NULL author.
- **auto-retire:** all of these must hold, else `Constraint(MEMORY_NOT_AUTO_RETIRABLE)`:
  - the entry is `suspect`, `source = run`, `!trusted` and `!person_touched`;
  - `suspect_since + period <= at`.
  - It moves to `retired` with revision `auto_retired`, NULL author, and `confirmed_at` kept. The suspicion columns stay for audit.
- **reconfirm:**
  - `active | suspect` becomes `active` and the suspicion is cleared;
  - the stamps are re-stamped to the current version from rows, and a stamp whose requirement is gone is dropped;
  - `Some(commit)` moves `pin_commit` and sets `pin_box_id` to `box_id`. On an entry with no pin that is `Constraint(MEMORY_ENTRY_HAS_NO_PIN)`;
  - the baseline is set to the current counters, `confirmed_at` to now and `person_touched` to true; the reason is `reconfirmed`.
- **trusted:** always writes. The reason is `trusted` or `untrusted`.
- **amend:** keeps the state (unchanged contract), so a person's amend of a suspect entry leaves it suspect. Re-confirm is the explicit clear. The pin and stamps did not move, so the next sweep would flag it again anyway.
- **`write_run_memory` (MOD-164 D4) gains two steps between step 3 and step 4:**
  - 3a, the pin. With `new.pin` set: the paths must be 1..=5, each `normalise_pin_path`-fixed, else `Constraint(MEMORY_PIN_REFUSED)`. The repo must belong to the run's project, else `Constraint(MEMORY_PIN_OUTSIDE_THE_PROJECT)`. `pin_box_id = run.lease_box_id`, taken from the rows.
  - 3b, the stamps. `new.requirements` is matched against the run item's live citations (`item_requirement.deleted_at IS NULL` joined to `requirement.key`) and stamped at `requirement.version` in the same transaction. Uncited keys, and keys two cited rows share, are dropped silently.
- **Refusal constants** go beside `MEMORY_NEEDS_A_CAPTURE_STEP` (`traits.rs:4871`): `MEMORY_ENTRY_NOT_ACTIVE`, `MEMORY_NOT_AUTO_RETIRABLE`, `MEMORY_ENTRY_HAS_NO_PIN`, `MEMORY_PIN_REFUSED` and `MEMORY_PIN_OUTSIDE_THE_PROJECT`. Re-export them from `store/mod.rs:33`.
- **Postgres implementation.** Extend `MemoryEdit` (`pg/write.rs:1476`) and `apply_memory_edit` with the optional fields, so one statement still writes the row and its revision. The `requirement_stamps` re-stamp is a correlated `jsonb_agg` over `jsonb_array_elements … WITH ORDINALITY JOIN requirement`.
- **Implementors** (as MOD-164 D4):
  - MemStore: `mem.rs` State fns near :11117-11420 and the `impl WriteStore` near :14130-14185; the core `store/worker.rs` trait (:218, :566) and impl (:969, :1286). Also update the "89 methods" count in that module's doc comment.
  - PgStore: `pg/write.rs` near :13824-14100, and `htui-store/src/worker.rs` :176 and :501.
  - `Writer`: `writer.rs` :2141-2210 and `worker.rs` :857 and :1182.
  - Spies: `UsageSpy` (`htui-agent/src/conformance.rs:1880-1930`) and `SpyStore` (`htui-agent/tests/it/recorder.rs:1619-1670`). Both forward.
  - `Backend` has no `WriteStore`.

**D5 - The judge, pure, in a new `htui-core/src/freshness.rs`** (`pub mod freshness;` beside `capture`, `lib.rs:11`).

```rust
pub const MEMORY_DEMOTE_MIN_SHOWN: i32 = 5;   pub const MEMORY_DEMOTE_FAILED_PERCENT: i32 = 60;
pub const MEMORY_SWEEP_EVERY: Duration = Duration::from_secs(3600);            // MOD-169 tunes all three
pub enum PinVerdict { Fresh, Stale, Unknown }
pub enum Verdict { Keep, Flag(SuspectReason), Retire }
pub fn demoted(usage: MemoryUsage, baseline: MemoryUsage) -> bool;  // s=shown-b.shown, f=failed-b.failed: s>=5 && f*100 >= 60*s
pub fn stale_stamp(stamps: &[RequirementStamp], current: &BTreeMap<RequirementId, i32>) -> bool; // missing or newer
pub fn judge(entry: &MemoryEntry, current: &BTreeMap<RequirementId, i32>, pin: PinVerdict,
             retire_after: TimeDelta, now: DateTime<Utc>) -> Verdict;
```

- A closed entry is `Keep`.
- A suspect entry is `Retire` iff it is `source = Run`, `!trusted`, `!person_touched` and `since + retire_after <= now`. Otherwise it is `Keep`.
- An active entry is flagged in this order of precedence:
  - `Requirement` when a stamp is stale;
  - `Pin` when `pin.repo_id` is `None` or `pin == Stale`;
  - `Usage` when the entry is demoted and not trusted.
- Person entries are demoted but never retired. Trusted entries are still flagged on pin and stamps.

**D6 - Capture output.** In `htui-core/src/capture.rs`:
- `RawEntry` (:562) gains `#[serde(default)] paths: Vec<String>` and `#[serde(default)] requirements: Vec<String>`.
- `parse_capture(body, pack, cited: &BTreeSet<String>, scrubber)` (:592) changes:
  - A path that fails `normalise_pin_path` or the scrubber, a key that fails `Requirement::key_is_valid` or is not in `cited`, and a duplicate are each dropped from the entry, never the whole entry. At most 5 of each are kept.
  - `CapturedEntry` gains `paths` and `requirements`. `CaptureOutput` gains `refs_dropped: usize`.
  - `into_new(self, id, commit, pin: Option<NewMemoryPin>)` (:465).
- `capture_prompt(pack, cited: &[CitedKey])` (:360) changes, with `CitedKey { key, excerpt }`:
  - It lists at most 20 keys, each with a body excerpt of at most 100 characters.
  - It adds two optional rules (paths are repo-relative and at most 5; keys only from the list) and extends the JSON example.
  - With no citations the requirements rule is left out.
  - `the_prompt_digest_is_stable` (`tests/it/capture.rs:357`) moves.

**D7 - Pins, at capture and in the sweep.**
- **Capture** (`htui-orch/src/engine/capture.rs`):
  - `newest_commit` (:422) returns `Option<(RepoId, String)>`; provenance `commit` stays the hash.
  - `capture_turn` (:314) reads `item_requirements(item)` for `cited`.
  - For each kept entry with paths, it calls `isolator.paths_at(repo, commit, &paths)`. Surviving paths make the pin; none, an `Err`, or no commit means no pin. A pin failure never fails the capture.
  - The item note text is unchanged.
- **New `Isolator::paths_at`** (`isolate.rs` trait near :205), no default body:

```rust
fn paths_at<'a>(&'a self, repo: RepoId, commit: &'a str, paths: &'a [String]) -> IsolatorFuture<'a, Vec<String>>;
```
- **`paths_at` implementations:**
  - `GixIsolator` (`real.rs:2018`): a repo not in its map, or a missing commit, answers `vec![]`. The read is `git::paths_at(path, commit, paths)`, a new gix tree lookup in `git.rs` beside `has_commit` (:2653), run off the async thread.
  - `FakeIsolator` (`fake.rs:951`) answers every path unless scripted with a new `missing_paths(...)`.
  - The test wrappers `StallAfterReconcile` (`htui-orch/tests/it/gix_isolator.rs:2022`) and `Watched` (`htui-worker/tests/it/landing.rs:560`) forward.
- **Sweep check.** The head is the local `refs/heads/<repo.default_branch>` via `git::branch_target` (:3131), never fetched. A lagging checkout only delays a flag; it never writes a false "fresh".
- A new verb `Cli::changed_since(repo, pinned, head, paths) -> NameOnly` runs `git diff --name-only -z --no-renames --no-ext-diff --no-textconv <pinned>...<head> -- <paths>` with `GIT_LITERAL_PATHSPECS=1`.
  - Three-dot means changes on the default branch since the merge-base. A pin on an unmerged run branch is not flagged by the run's own work. A merge `--no-ff` makes the pin an ancestor, so the check is exact.
  - A squash collect flags once (PRD risk "false alarms", accepted).
- **Results:**
  - The commit is absent (`has_commit` false). It is `Stale` only when `pin.box_id == this box`; otherwise `Unknown`, because another box's clone may simply lack it (Q2).
  - A non-hex pin (fakes) or a git error is `Unknown`.
  - Folder projects, and repos with no checkout here, are skipped.

**D8 - Sweep runner** (new `htui-orch/src/freshness.rs`, `pub mod freshness;` in `lib.rs`):

```rust
pub trait PinProbe: Send + Sync {
  fn head<'a>(&'a self, repo: RepoId) -> PinFuture<'a, Option<String>>;
  fn check<'a>(&'a self, repo: RepoId, pinned: &'a str, head: &'a str, paths: &'a [String]) -> PinFuture<'a, PinCheck>; }
pub enum PinCheck { Unchanged, Changed, Missing, Unknown }
pub struct GitPinProbe { cli: Cli, checkouts: BTreeMap<RepoId, PinCheckout /* path, default_branch */> }
pub struct PinMemo(BTreeMap<(MemoryEntryId, i32), String>);   // (entry, version) -> head found Unchanged
pub struct ProjectSweep { pub project: ProjectId, pub retire_after: TimeDelta }
pub async fn sweep_memory<S: htui_core::store::WorkerStore>(store: &S, projects: &[ProjectSweep],
    probe: &dyn PinProbe, memo: &mut PinMemo, box_id: BoxId, now: DateTime<Utc>) -> Result<SweepReport, StoreError>;
```

- **Per project:** read `memory_entries(project, Some([Active, Suspect]))`, then one `requirement_versions` over every stamp id. `judge` runs on the database facts first. Git is touched only for active, pinned entries not already flagged, and only when the memo's head differs from the current one. Then flag or retire.
- `Diverged` and the two refusals are counted and skipped: another box or a person moved first. That makes duplicate boxes harmless.
- **Worker arm** (`htui-worker/src/runtime.rs`):
  - Add a `memory_sweep(&ctx, box_id)` arm after `land` in `sweep_once` (:2273-2341). The process is the box's executing one (I-1 early return), so there is one per box and no global lease. Pins need a local checkout in any case, and every write is compare-and-set.
  - It runs when `MEMORY_SWEEP_EVERY` has elapsed and spawns a tracked task guarded by a new `memory_sweeping: AtomicBool`, with `memory_sweep: StdMutex<(Option<Instant>, PinMemo)>` in `Shared` (:210), so a slow git never holds the next tick.
  - Projects come from `host.workspaces()`. `retire_after` comes from `resolve_memory_suspect_retire_days(host.project_settings(p), app)`. Checkouts come from a sibling of `repo_map` (:1025) that also keeps `default_branch`.
  - `now` comes from `Shared.clock` (the test seam `with_clock`, :1572). New builders: `with_memory_sweep_every(Duration)` and `with_pin_probe(Arc<dyn PinProbe>)`.
  - It runs whatever `memory_capture` says (existing entries still reach prompts).
  - `docs/htui-worker.md` gains the arm.

**D9 - Setting `memory_suspect_retire_days`** (Integer, days, 1..=365, default 14, `Rungs::APP.or(Rungs::PROJECT)`, `project_key` of the same name).
- **Placement.** Byte order puts it at index 14, so `PromptReserveFraction`, `UpstreamHops` and `TokenBudget` shift to 15-17.
- **New items:**
  - `MEMORY_SUSPECT_RETIRE_DAYS_DEFAULT: u32 = 14`;
  - `resolve_memory_suspect_retire_days(project: Option<&Value>, app: &BTreeMap<String, Value>) -> u32`, which reads the project rung, then the App rung, then the default, ignoring values outside the range. Re-export it at `prompt/mod.rs:49`.
- **Touch points in `settings.rs`:**
  - the enum (:205-240), `ALL: [Self; 17→18]` (:243) and `SPECS: [_; 17→18]` (:419);
  - the `value_of` (:128) and `integer` (:160) arms;
  - the unseeded-key filters, `as_rows` count 14→15 (:1133, :1146) and `app_keys` 14→15 (:1727, :1732);
  - the "seventeen" prose at :187, :286 and :1859.
- **Touch points in `htui`:**
  - `effective`'s exhaustive match (`ui/tabs/settings/prompt.rs:1272`). `unit` and `range_text` match on kind and do not move.
  - In `tests/it/prompt_settings.rs`: `app.len()` 14→15 (:169, :696), the project key list plus `values[0..=4]` (:187-200), and the "fourteen" prose and row helpers (:105, :154, :863-871, :1052).
  - Six `it__prompt_settings__*.snap` files.

**Conventions** are MOD-164's: tests first; `Constraint` refusals carry a stable code word; store cases go in `CASES` plus a `run_case_inline` arm; orch cases go in `capture_case`; DB tests run `--test-threads=1`; commit after each green sub-step.

## (b) Tasks (serial lane)

**T1 - Schema, model and decode (foundation).**
- **Files:** `migrations/0046_memory_freshness.sql`; `model/memory.rs` and `model/mod.rs`; `store/traits.rs` (only the D3 helper); `store/mem.rs` (memory State fns, amend sets `person_touched`); `pg/rows.rs`, `pg/read.rs` and `pg/write.rs` (the five decode sites, the holder query, amend); `store/conformance.rs` (`author_id: Some(..)` at :37787 and :38995, plus 1 case); `prompt/fixtures.rs`; `htui/tests/it/settings_memory.rs`; `tests/it/{migrations,connect}.rs`; `pg_conformance.rs:93` (395→396); `.sqlx`.
- **Tests first:**
  - `the_0046_memory_freshness_checks_refuse_what_they_name`;
  - `the_0046_backfill_marks_run_entries_a_person_amended`;
  - the conformance case `memory_freshness_starts_empty`;
  - unit tests for `normalise_pin_path`;
  - `run_memory_keeps_a_run_entry_a_person_amended` stays green.
- **Check:**
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^(migrations|connect|pg_conformance)::/)'`
  - `cargo test -p htui-core --all-features --lib -- model::memory store::conformance::`

**T2 - Store verbs, pins and stamps on the write (foundation).**
- **Files:** `model/memory.rs` (`NewMemoryPin`, the `NewRunMemory` fields, `MemoryReconfirm`); `store/traits.rs`, `store/mod.rs` and `store/worker.rs`; `store/mem.rs`; `pg/write.rs`; `htui-store/src/{writer,worker}.rs`; `htui-agent/src/conformance.rs`; `htui-agent/tests/it/recorder.rs`; `store/conformance.rs`; `pg_conformance.rs` (396→410); `.sqlx`. The capture call site `capture.rs:465` gets `pin: None, requirements: vec![]` so it compiles.
- **Tests first (14 cases):**
  - `run_memory_pins_paths_at_the_given_commit`, `run_memory_refuses_a_bad_pin`, `run_memory_stamps_only_requirements_the_item_cites`;
  - `requirement_versions_answers_known_ids_only`;
  - `memory_flag_suspect_is_cas_and_records_why_and_since`, `memory_flag_refuses_an_entry_that_is_not_active`;
  - `memory_auto_retire_retires_an_overdue_run_entry`, `memory_auto_retire_refuses_person_trusted_fresh_or_early`;
  - `memory_reconfirm_clears_suspect_restamps_and_rebaselines`, `memory_reconfirm_moves_the_pin_and_refuses_one_without_a_pin`;
  - `memory_set_trusted_is_cas_with_a_revision`;
  - `run_memory_supersedes_a_run_entry_the_sweep_flagged`, `run_memory_keeps_a_run_entry_a_person_reconfirmed_or_trusted`;
  - `memory_amend_keeps_a_suspect_entry_suspect`.
- **Check:**
  - `cargo test -p htui-core --all-features --lib -- store::`
  - `cargo nextest run -p htui-store --all-features -E 'binary(it) and test(/^pg_conformance::/)'`
  - `cargo nextest run -p htui-agent --all-features -E 'binary(it) and test(/^recorder::/)'`

**T3 - Pure core: the judge, capture parse and prompt.**
- **Files:** new `htui-core/src/freshness.rs`; `lib.rs`; `capture.rs`; new `tests/it/freshness.rs`; `tests/it/capture.rs`; `tests/it/main.rs`.
- **Tests first:** the judge's precedence, the exemptions (trusted, person, person-touched), demotion at 5/60% against the baseline, retire exactly at the period, a missing stamp id; parse keeps cited keys and normal paths and drops the rest; the prompt lists cited keys; the digest pin moves.
- **Check:** `cargo nextest run -p htui-core --all-features -E 'binary(it) and test(/^(freshness|capture)::/)'`

**T4 - The setting.**
- **Files:** `prompt/settings.rs`, `prompt/mod.rs`, `htui/src/ui/tabs/settings/prompt.rs`, `htui/tests/it/prompt_settings.rs` and its snapshots.
- **Tests first:** `memory_suspect_retire_days_is_an_app_and_project_integer` (core); resolver precedence and out-of-range values.
- **Check:**
  - `cargo test -p htui-core --all-features --lib -- prompt::settings::`
  - `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^prompt_settings::/)'`

**T5 - Engine capture wiring.**
- **Files:** `htui-orch/src/{isolate.rs, isolate/real.rs, isolate/git.rs (paths_at), fake.rs, engine/capture.rs, conformance.rs}`; `htui-orch/tests/it/{gix_isolator.rs, fake_conformance.rs}`; `htui-worker/tests/it/landing.rs` (the forward only).
- **Tests first (orch cases, 288→292 at `fake_conformance.rs:18` and `conformance.rs:20782`):**
  - `a_capture_pins_paths_at_the_runs_newest_commit`;
  - `a_capture_drops_missing_paths_and_pins_none_when_none_survive`;
  - `a_capture_stamps_only_requirements_the_item_cites`;
  - `a_capture_without_commits_writes_no_pin`;
  - plus a `gix_isolator::paths_at_*` real-git test.
- **Check:**
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and test(/^(fake_conformance|gix_isolator)::/)'`
  - `cargo check -p htui-worker --all-features --tests`

**T6 - Sweep runner and worker arm.**
- **Files:** new `htui-orch/src/freshness.rs`; `lib.rs`; `isolate/git.rs` (`changed_since`); new `htui-orch/tests/it/memory_freshness.rs` and `main.rs`; `htui-worker/src/runtime.rs`; new `htui-worker/tests/it/memory_sweep.rs` and `main.rs`; `docs/htui-worker.md`.
- **Tests first:**
  - In orch, with MemStore and a fake probe: flags each reason, retires after the period with a fake clock, a person or trusted entry survives, two sweeps diverge harmlessly, the memo skips git when the head is unchanged, `Missing` flags only on the pin's box.
  - With real git: `changed_since` with three-dot after an unmerged branch, a `--no-ff` merge and a path edit on main.
  - In the worker: the arm runs only in the executing role and honours the cadence.
- **Check:**
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and test(/^memory_freshness::/)'`
  - `cargo nextest run -p htui-worker --all-features -E 'binary(it) and test(/^memory_sweep::/)'`

**File overlaps between tasks.** T1 and T2 share `model/memory.rs`, `traits.rs`, `mem.rs`, `pg/write.rs`, `conformance.rs`, `pg_conformance.rs`, `.sqlx` and `capture.rs:465`. T2 and T3 share `capture.rs` (`into_new`). T5 and T6 share `isolate/git.rs` and `lib.rs`. T5 touches `htui-worker/tests/it/landing.rs`, and T6 touches that crate's `main.rs` (different files). T4 shares nothing with T3, T5 or T6.

## (c) Questions for the maintainer

1. **Author of sweep revisions.** Recommended: `memory_entry_revision.author_id` becomes nullable, with a CHECK limiting NULL to `suspect_*` and `auto_retired`. The alternative is to reuse `created_by`, which would credit a person with a machine's action.
2. **Pinned commit missing on the sweeping box.** Recommended: suspect only on the box that wrote the pin (`pin_box_id`); `Unknown` elsewhere. The PRD's conservative default ("suspect") would have every box without the run's commits flag every pin from another box.
3. **Three-dot comparison.** Accept one false alarm per squash collect, in exchange for no false alarms while a run branch is unmerged.
4. **Wider person protection.** A run entry a person amended, re-confirmed or trusted is never superseded by a capture and never auto-retired (D3).
5. **Trust label in prompts.** Recommended: defer to M3. M1 builds `set_memory_trusted`, but nothing sets it before M3's pane.

## (d) Verifiable claims

| Claim | Evidence |
|---|---|
| The person-held test is `version > 1` | `crates/htui-core/src/store/traits.rs:4885-4887` |
| It is used by both stores' `write_run_memory` | `store/mem.rs:11365`, `pg/write.rs:14047` |
| `memory_entry_revision.author_id` is NOT NULL, and `reason` has no CHECK | `migrations/0022_memory.sql` §2 |
| No system `app_user` exists | `git grep -i system_user` finds nothing |
| Latest migration 0045; the pins are at the lines listed | `tests/it/migrations.rs:152,4621,4722,4731,4754,4906`; `connect.rs:140,155,241` |
| `TABLES` is 64 | `tests/it/migrations.rs:191` |
| `pg_criteria` cascade list is positional, 33 entries | `tests/it/pg_criteria.rs:3457-3496` |
| Store `EXPECTED_CASES` is 395 | `tests/it/pg_conformance.rs:93` |
| Orch `CASES` is 288 | `htui-orch/tests/it/fake_conformance.rs:18`, `src/conformance.rs:20782` |
| Five `query_as!` sites decode `MemoryEntryRow` | `pg/read.rs:1217`; `pg/write.rs:1496,1578,1650,1808` |
| Fake commits are not hex | `htui-orch/src/fake.rs:944` (`fake:after:{step}:{n}`) |
| `commit_hash` has no shape CHECK | `migrations/0033_memory_capture.sql` §1 |
| A withdraw moves a requirement's version | `store/mem.rs:10487-10489` |
| Requirements are deleted only with their project or workspace | no requirement delete verb; `0035` `refines_id ON DELETE SET NULL` |
| `item_requirements` is not on `WorkerStore` | `store/worker.rs` method list |
| `memory_entries` is on `WorkerStore` | `store/worker.rs:218` |
| Isolator implementors are the fake, the real one and two test wrappers | `fake.rs:951`; `real.rs:2018`; `tests/it/gix_isolator.rs:2022`; `htui-worker/tests/it/landing.rs:560` |
| `RepoCheckout` has no default branch; `Repo` does | `isolate/real.rs:259-267`; `model/hierarchy.rs:189` |
| `name_only` takes no pathspec | `isolate/git.rs:1201-1230` |
| `branch_target`, `has_commit` and `is_ancestor_of` exist | `isolate/git.rs:3131`, `:2653`, `:1451` |
| Sweeps run one at a time, and the executor gate is first | `runtime.rs:254` (`sweeping`), `:2273-2296` |
| A test clock seam exists | `RunRuntime::with_clock`, `runtime.rs:1572` |
| Prompt and freeze select `Active` only | `prompt/memory.rs:30`, `htui-orch/src/graph.rs:917` |
| Settings key layout and pins | `prompt/settings.rs:205-260`, `:419`, `:1133`, `:1727-1732`, `:1859` |
| `unit` and `range_text` match on kind; `effective` is exhaustive on key | `htui/src/ui/tabs/settings/prompt.rs:1426-1460`, `:1272` |
| Comment constants and the three chains | `tests/it/migrations.rs:879`, `:1090`, `:1104`, `:1600`, `:1686`, `:1714` |
| Capture runs after collect | orch case `capture_runs_after_collect_not_at_the_park` (`conformance.rs:1205`) |
