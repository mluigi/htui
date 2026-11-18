# MOD-135 review fix round R1a — store lock order (Pg), MemStore expect, engine doc line

Source: rust-reviewer over `f481d081..HEAD` (MOD-135 M1+M2). Confirm each finding against the code before acting;
reject one with evidence if it does not hold. Context: `close_out_accepted` (M1) closes an item and applies accepted
requirement re-confirmations in one transaction; see `crates/htui-core/src/model/closeout.rs` and the trait docs in
`crates/htui-core/src/store/traits.rs`.

## F1 (low, confirmed by two reviewers) — deadlock between close-out and an amend by the same item

`crates/htui-store/src/pg/write.rs` `close_out_accepted` (around :12710 and :12833) locks the item `FOR UPDATE`, then
each accepted requirement `FOR SHARE`. `revise_requirement` (behind amend/withdraw, around :2206/:2268/:2274) locks
the requirement `FOR UPDATE`, then inserts `requirement_revision.amended_by_item_id` and `item_requirement.item_id` =
the amender; those FK checks take `FOR KEY SHARE` on the amender's item row. If the amender is the item being closed:
T1 amend locks R; T2 close-out locks X and waits on R; T1's insert waits on X -> 40P01.

Fix: in `close_out_accepted`, lock the accepted requirements (`FOR SHARE`, ordered by id) **before** the item row,
then take the item `FOR UPDATE` and run every guard as today (guards before any write; a stale/unknown/withdrawn
citation still refuses everything with the same sentences). Keep `FOR SHARE` (do not weaken to a mode that lets a
concurrent `cite` land on an item being closed). If the requirement ids must be resolved from citation ids first,
read them without locks, then lock. Check that no other lock taken before the item changes refusal order visible to
tests.

Test first: in `crates/htui-store/tests/it/pg_conformance.rs` (or wherever `a_close_out_reconfirm_and_an_amend_serialise`
lives — find it with `git grep -n "fn a_close_out_reconfirm_and_an_amend_serialise"`), add a race round where the
amender **is the item being closed**, in both orders, asserting no `40P01` and a serial outcome (either the close-out
wins and the amend then marks the citation... per the existing test's expectations, or the amend wins and the
close-out is refused with `reconfirm_saw_another_version`'s sentence). Mirror the existing test's
`lock_waiters_reach` helper for the forced interleaving.

## F5 (low) — `.expect()` inside the MemStore write closure

`crates/htui-core/src/store/mem.rs` around :9931: an `.expect()` inside the close-out write closure, safe today only
because a guard above holds. Replace it with the lookup's `Result` (map to the store's existing error, same as the
guard would produce), so a future reorder cannot panic while holding the store lock. No behaviour change; existing
conformance cases must still pass.

## F4b (low, docs) — over-long doc line

`crates/htui-orch/src/engine.rs` around :3193: a doc-comment line of ~170 columns added by MOD-135. Re-wrap it to the
file's width (~100-120 columns, match neighbours). Text unchanged.

## Files owned
`crates/htui-store/src/pg/write.rs`, `crates/htui-store/tests/it/pg_conformance.rs` (or the file holding the race
test), `crates/htui-store/.sqlx/` (only if a query's text changes; regenerate against a migrated scratch DB),
`crates/htui-core/src/store/mem.rs`, `crates/htui-orch/src/engine.rs` (doc line only).

## Check
```bash
cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_conformance::/) or test(/close_out/))'
cargo nextest run -p htui-core --all-features
cargo clippy -p htui-store -p htui-core -p htui-orch --all-features --all-targets -- -D warnings
cargo fmt --check
# if a query text changed: ( cd crates/htui-store && DATABASE_URL=<migrated scratch db> cargo sqlx prepare --check -- --all-features --all-targets )
```
