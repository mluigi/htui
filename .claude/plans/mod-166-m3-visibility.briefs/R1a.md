# MOD-166 M3 fix round R1a: store/core (area A)

Fix round after the `rust-reviewer` review of `abcbd4df..6ba8e907`. Confirm each finding against the code before acting;
if one is wrong, say so in the report and skip it. Background: `.claude/plans/mod-166-m3-visibility.plan.md`
(D3, A1, A6, A11) — read only the sections named here.

## F1 (from area B's Medium M2; contract change, do first). `MemoryFacts.pin` gets a "keep" option.
Today `MemoryFacts { pin: Option<NewMemoryPin>, requirement_keys }` replaces the pin on every call, so a person who edits
only the requirement keys has their pin moved to the head by the worker (a "false fresh" pin, which the plan forbids).
- Change to `pin: MemoryPinChange` with `pub enum MemoryPinChange { Keep, Clear, Set(NewMemoryPin) }`
  (`htui-core/src/model/memory.rs`, re-export in `model/mod.rs`). `Keep`: the pin's repo, commit, paths **and box**
  stay exactly as stored (no shape or repo check runs for it). `Clear`: as `None` today. `Set`: as `Some` today.
- Both stores (MemStore `State::set_memory_facts` / `MemoryEdit`; PgStore `set_memory_facts` and its `MemoryEdit`
  fields), the trait doc (`WriteStore::set_memory_facts`), and the conformance cases: add a case that `Keep` leaves all
  four pin columns (box included) untouched while the stamps change, on a pinned and on an unpinned entry.
- Update the existing caller in `crates/htui/src/memory.rs` mechanically (`Some(p)` -> `Set(p)`, `None` -> `Clear`) so
  the workspace compiles; R1b changes its logic, not you.

## Lows (apply)
- L1 `crates/htui-store/src/pg/write.rs` ~:14839-14862: `set_memory_facts` locks `memory_entry FOR UPDATE` then
  `repo FOR KEY SHARE`; a project delete takes them the other way (deadlock). Read the `Set` pin's repo
  `project_id ... FOR KEY SHARE` **before** `memory_cas_head`, keep the refusal order of D3 by comparing after the head
  is read. Doc the lock order in one line.
- L2 same file ~:14875-14889: the requirement-key read takes no lock; add `ORDER BY r.id FOR SHARE` (the
  `close_out_accepted` precedent ~:15640). Regenerate `.sqlx` if the SQL changes.
- L3 `crates/htui-core/src/store/traits.rs` ~:5327 `memory_fact_keys`: drop keys blank after trimming (do not refuse
  them as unknown), and return `Err(memory_stamps_too_many())` as soon as the distinct count passes `MEMORY_STAMPS_MAX`
  (no quadratic work on a huge list). Adjust the trait doc and the case that pinned the blank-key refusal.
- L4 `crates/htui-core/src/model/memory.rs:145`: `SnapshotMemoryEntry.source` doc: "`trust` derives from it unless
  `trusted`".
- L5 conformance `memory_showings_*`: add a run of **another project** whose step lists the entry (not counted); a run
  with no item (`item_id`/`item_key` `None`); two runs with equal `queued_at` (the `id DESC` tie, same order in both
  stores); and make the 200-run case assert its precondition (no fixture run newer than its window) explicitly.

## Check
`cargo test -p htui-core --all-features --no-fail-fast --test it -- mem_store:: prompt_memory::`,
`cargo test -p htui-core --all-features --lib -- model::memory`,
`cargo test -p htui-store --all-features --no-fail-fast --test it -- pg_conformance::`,
`cargo check --workspace --all-features --tests`, the sqlx `--check` on the scratch DB, clippy (with and without
features) on the crates touched. Commit subjects carry `MOD-166 M3 R1a`.
