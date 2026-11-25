# Brief: MOD-128 M1 fix round R1a — core (htui-core)

Context: plan `.claude/plans/mod-128-m1-bundle-entries.plan.md` (read only the shared decisions D5, D7, D8 if you need
them). Review range `0f68dd21..5608aeb7`. This is a fix round: **confirm each finding against the code before acting**;
if one is wrong, skip it and say why in `rejected_findings`.

Owned files: `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/mem/bundle.rs`,
`crates/htui-core/src/store/bundle/conformance.rs`, `crates/htui-core/src/model/bundle.rs`,
`crates/htui-core/tests/it/bundle_store.rs`. (Pg-side twins of F4 are R1b's; do not touch `crates/htui-store/`.)

## Findings

- **F1 (high)** `MemStore::from_demo` (`mem.rs` ~:783, T5) always calls `seed_bundled_bundles()`, which seeds as
  `fixtures::ids::USER` and `.expect(..)`s. `crates/htui/src/requirements.rs:~2342`
  `a_user_the_store_does_not_know_maintains_only_a_project_with_no_spec` empties `data.users` and calls
  `from_demo` → panic. Fix: never panic — seed only when the store holds the demo user (or seed as `this_user()` and
  skip on `None`); keep that test unchanged. Add a unit test: `from_demo` with no users does not panic and seeds
  nothing. Fix the misleading `.expect` message if any expect remains.
- **F2 (medium)** No store test executes D5(d) (drop a part the catalogue removed) or the rename of an owned row.
  Add conformance case 11 `a_dropped_part_is_unlinked_deleted_and_its_switches_go`: seed `with_fifth()`, switch on
  the fifth entry's extra part for a project, seed again at `revision + 1` without that part; assert the link, the
  `mcp_server` row, its bindings (none) and the switch are gone and the other fifth part is untouched. Also make case 3
  change a server **name** so the rename path runs. Move the `bundle_case_list_is_ten` pin to eleven (rename the test).
  `BUNDLE_CASES` also runs on Pg in `crates/htui-store/tests/it/pg_bundles.rs`; you cannot run it if it needs the
  Pg store, but keep the case store-agnostic. R1b runs it on Pg.
- **F3 (low)** `model/bundle.rs` `holder` (~:835-873) checks names against the pre-update server list, so a revision
  swapping two owned names (A x→y, B y→x) blocks both forever. Fix: treat names that planned updates give up as free
  (compute post-update names before the holder check), with a unit test for the swap and a rename chain; or, if that
  is not sound, correct the `BundleSeedReport::blocked` doc and say why in the report.
- **F4 (low, Mem half)** The owned-row edit refusal in `State::update_mcp_server` (~:5498-5503) comes after the
  `updated_at` CAS compare; move it before (after `NotFound`). Add a stale-`expected` edit attempt on an owned row to
  conformance case 5 expecting the refusal sentence, not `Stale`. (R1b moves the Pg side; until then case 5 fails on
  Pg — expected, note it in the report.)
- **F5 (low)** `model/bundle.rs` `version_refusal` (~:613-627) compares release lists without padding:
  `min "0.65"`/`below "0.65.0"` passes. Pad with trailing zeros (or strip trailing zeros) before comparing; add that
  case (and `min "1"`/`below "1.0"`) to the refusal test.
- **F6 (low)** Add `pub fn entry_default(entry: &BundleEntry, coding: bool) -> bool` in `htui_core::model::bundle`
  and use it inside `effective` (R1c makes the Tools view use it).
- **F7 (low)** `crates/htui-core/tests/it/bundle_store.rs:2` doc says the demo store is not seeded yet; reword.

## Check
```bash
cargo test -p htui-core --all-features --lib model::bundle store::
cargo test -p htui-core --all-features --test it -- bundle_store:: mem_store::
cargo test -p htui --features testkit --lib requirements::
# clippy featured + featureless on htui-core; rustfmt
bash scripts/gate.sh --only doc
```
Commit subject: `fix(core): MOD-128 M1 R1a ...`.
