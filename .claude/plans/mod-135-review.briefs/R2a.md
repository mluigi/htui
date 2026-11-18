# MOD-135 fix round R2a — close-out retries a deadlock against a project delete

Source: R1a's fix-round verifier (low, reproduced). R1a (`1dc60d99`) made `close_out_accepted` in
`crates/htui-store/src/pg/write.rs` lock the accepted requirements `FOR SHARE` (id order) **before** the item
`FOR UPDATE`, to fix a deadlock with an amend by the same item. That order opens a cycle with `delete_project`:
`delete_project_once` locks every item of the project `FOR NO KEY UPDATE` (`lock_activity_sources`), then
`DELETE FROM project` cascades to `requirement` (`ON DELETE CASCADE`, `migrations/0006_requirements.sql`) and needs
`FOR UPDATE` on R. Close-out holds R `FOR SHARE` and waits on the item -> Postgres aborts the close-out with `40P01`
(it has waited longest), which surfaces as `Backend("40P01: deadlock detected")`. Before R1a the same race ended in a
clean `NotFound`. The delete's own `DELETE_ATTEMPTS` retry never applies because the delete is not the victim.

## Fix (verifier's option b)

Retry `close_out_accepted`'s whole transaction on a serialization failure / deadlock, as the delete paths do: reuse
`is_serialization_failure` (write.rs ~:1174) and a bounded attempt count in the `DELETE_ATTEMPTS` style (a named
const, e.g. `CLOSE_OUT_ATTEMPTS = 3`, or reuse `DELETE_ATTEMPTS` if its doc reads right — your call, document it).
Nothing is written before commit, so a retry is safe. After the retry the deleted item reads `NotFound`, exactly as
before R1a. After the last attempt, return the error the delete paths return after theirs, or the raw backend error
— match the closest existing pattern (see how the two `for _ in 0..DELETE_ATTEMPTS` loops around ~:9117/:9146 shape
their transaction body and their final refusal). Keep R1a's lock order and every guard and refusal sentence unchanged.
Update the R1a comment beside the lock to name this race and the retry.

## Test first

In `crates/htui-store/tests/it/pg_criteria.rs`, next to `a_close_out_reconfirm_and_its_own_amend_serialise` and its
helper `close_out_amend_race`: a race where a `delete_project` of the closing item's project runs against a
close-out carrying a re-confirm, forcing the interleaving the verifier described (close-out holds R `FOR SHARE`, the
delete holds the items, then the cascade) with the existing `lock_waiters_reach` helper or an explicit holder
transaction, as the existing race does. Before the fix it must fail with `40P01`; after, the close-out returns
`NotFound` (or the delete's documented outcome) and the delete succeeds. If forcing exactly that interleaving through
the public API is not possible, drive the delete side with raw SQL on a second connection mirroring
`delete_project_once`'s lock order (state this in the report). The test must hold `htui_store::testkit` locks the way
neighbouring race tests do.

## Files owned
`crates/htui-store/src/pg/write.rs`, `crates/htui-store/tests/it/pg_criteria.rs`, `crates/htui-store/.sqlx/` (only if a
query text changes; byte-identical SQL needs no prepare).

## Check
```bash
cargo nextest run -p htui-store --all-features -E 'binary(it) and (test(/^pg_criteria::/) or test(/^pg_conformance::/))'
cargo clippy -p htui-store --all-features --all-targets -- -D warnings && cargo clippy -p htui-store -- -D warnings
cargo fmt --check
```
Run the new race test 5 times in a row (`--retries 0`), it must pass each time.
