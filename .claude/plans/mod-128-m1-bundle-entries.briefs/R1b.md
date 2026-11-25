# Brief: MOD-128 M1 fix round R1b — Postgres store (htui-store)

Context: plan `.claude/plans/mod-128-m1-bundle-entries.plan.md` (D5, D7, D13 if needed). R1a (just committed before you)
added conformance case 11 (drop + rename), a stale-edit attempt in case 5 expecting the owned-row refusal before the
CAS, and `entry_default`. This is a fix round: **confirm each finding against the code before acting**; reject wrong
ones in `rejected_findings`.

Owned files: `crates/htui-store/src/pg/bundle.rs`, `crates/htui-store/src/pg/write.rs`,
`crates/htui-store/tests/it/pg_bundles.rs`, `crates/htui-store/.sqlx/query-*.json` (only if a query changes).

## Findings

- **G1 (low, Pg half of R1a F4)** `update_mcp_server` (`pg/write.rs` ~:8442-8450) refuses an owned row after the CAS
  compare; move it before (after `NotFound`), matching MemStore after R1a. Case 5 must now pass on Pg.
- **G2 (low)** `pg/bundle.rs` ~:169-183: a 23505 on `mcp_server_name_key` in the **update** (rename) step goes through
  `map_sqlx` and fails the whole connect, while the create step handles the same race with a rollback and second pass.
  Handle the rename the same way (second pass reports it `blocked`), never fail `bootstrap` on it.
- **G3 (low)** The create-race path (`create_owned` → `Ok(false)` → rollback → second pass → `blocked`) is untested.
  Add a `pg_bundles` test that drives the write with a plan made before a person's same-named row is inserted (call
  the write function directly, or seed twice with the row inserted between plan and write) and asserts the second
  pass reports `blocked` and writes nothing. Cover G2's rename race the same way if feasible.
- **G4 (low)** `pg/bundle.rs:4-5` module doc says it is the only Rust naming the bundle tables; `pg/write.rs`'s
  owned-row refusals read `bundle_part`. Reword ("the only Rust that writes them; `pg/write.rs`'s refusals read
  `bundle_part`").
- Run R1a's new case 11 on Pg (it runs through `pg_bundles::`); fix any Pg-side defect it exposes (write order
  drop-before-row-delete, cascades).

## Check
```bash
cargo test -p htui-store --all-features --test it -- pg_bundles:: mcp_servers:: skill_attachments:: pg_conformance::
(cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)   # only if a query changed; migrate htui_sqlx per docs/hr-sandbox.md
# clippy featured + featureless on htui-store; rustfmt
bash scripts/gate.sh --only doc
```
Commit subject: `fix(store): MOD-128 M1 R1b ...`.
