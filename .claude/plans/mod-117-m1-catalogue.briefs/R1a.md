# MOD-117 M1 · R1a: review fix round, htui-core and htui-store · depends on: M1 T1-T5 (committed)

Fix round over the rust-reviewer findings (2026-11-19) in htui-core's component kind model and MemStore.
Confirm each finding against the code first (a failing test is the confirmation); a finding you cannot
reproduce is reported in `rejected_findings` with the evidence, not "fixed". Tests first.
Context: plan `.claude/plans/mod-117-m1-catalogue.plan.md` D8 (the merge rules) — read D8 only.

## Findings

**F1 (medium) — a conflict poisons the next update.** `crates/htui-core/src/model/component_kind.rs:1292-1299`,
the D8 rule-5 conflict branch writes `base: new_base` while keeping the person's spec. The next update's
`field_wise` then sees every field the file changed as the person's edit: the file revision's changes are lost
for good, the conflict is no longer reported, `kept_edited` lists fields nobody touched, and the conflict
rewrite moves `updated_at` (an open edit form goes stale for nothing). Reviewer's repro: person makes `redis`
two containers; file r2 adds a `password` and changes `description`; apply 1 → `conflicted=["redis"]
updated=["redis"]`; apply 2 of the same r2 → `conflicted=[] kept={"redis":["containers","description","password"]}`
and r2's description/password are gone.
**Fix (amends D8 rule 5):** on a conflict keep the row's current `base` and spec and write NO row for it (no
rewrite, `updated_at` unchanged); report it `conflicted` on every update until the person resolves it. Versions:
a conflicted kind gains no tags (already so). Test: two consecutive applies of the same file both report the
conflict, the row is byte-identical after each, and once the person's edit is undone (spec == base) the next apply
takes the file's changes. Also amend D8 rule 5's text in the plan file (".claude/plans/mod-117-m1-catalogue.plan.md")
to say "keep base and the row unchanged; reported conflicted until resolved" — that plan edit is part of this task.

**F2 (low) — a conflicted slug is in both `updated` and `conflicted`.** `component_kind.rs:1301-1302` (the removal
at `:1350` never runs for a conflicted row). Fix: never add a conflicted entry to `updated`; assert
`outcome.updated.is_empty()` in `merge_follows_d8`'s conflict branch. (F1's fix may make this fall out; keep the
assertion.)

**F3 (low) — the NUL check refuses the literal text `\u0000`.** `component_kind.rs:625-626` searches the escaped
JSON text. Fix: walk the `serde_json::Value` (strings and object keys) for a real `'\0'`. Test: a description
`a \u0000 b` (backslash-u-0000, no real NUL) passes; a real `\0` is refused with the existing sentence.

**F4 (low) — a catalogue file may list a version twice.** `component_kind.rs:946-947`: `sort_versions` drops repeats
before `refusal` runs in `parse_catalogue`, so D2's "no duplicates" never fires for a file, while add/edit refuse it.
Fix: run `spec.refusal(&slug)` before `sort_versions` in `parse_catalogue`. Test: a file with `versions =
["18","18","17"]` is refused naming the kind.

**F5 (low) — MemStore replaces a row when `add_component_kind` gets an id already in use.**
`crates/htui-core/src/store/mem/component_kind.rs`, `State::add_component_kind` (`self.component_kinds.insert(id,
row.clone())`): a bundled row can turn into a user row with no base; PgStore refuses via the primary key. Fix:
refuse an id already present (same error kind PgStore's PK violation maps to through `map_sqlx`: check it and
match it). Test: a MemStore unit test; if the PgStore error kind is a `Constraint`, add a conformance case so both
stores pin the same answer (then update the case-count pin the conformance module and acceptance carry).

## Files
`crates/htui-core/src/model/component_kind.rs`, `crates/htui-core/src/store/mem/component_kind.rs`,
`crates/htui-core/src/store/component_kind/conformance.rs` (only for F5's case),
`crates/htui-store/**` only if F5's conformance case needs a PgStore change or F1 changes what PgStore writes
(PgStore writes the merge plan: confirm it writes no row for a conflicted slug once the plan carries none),
`.claude/plans/mod-117-m1-catalogue.plan.md` (D8 rule 5 text only).

## Check
```bash
cargo test -p htui-core --all-features --lib model::component_kind::
cargo test -p htui-core --all-features --test it -- component_kind_store:: mem_store::
cargo test -p htui-store --all-features --test it -- pg_component_kinds:: component_kind
cargo clippy -p htui-core -p htui-store --all-targets --all-features -- -D warnings
cargo clippy -p htui-core -p htui-store -- -D warnings
cargo fmt -p htui-core -p htui-store --check
```
