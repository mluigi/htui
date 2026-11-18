# MOD-43 M3 fix round R1a — Memory beats; a failed replay read ends `following` (review finding 1, carried M2 low)

Context: M3 (`1dbefedf..5620334c`) adds liveness labels. Plan `.claude/plans/mod-43-m3-liveness.plan.md` (read
P3, P12 and P-FC 6 if needed). Review diff: `/tmp/mod43m3.diff`. Confirm each finding against the code before acting;
if one is wrong, say so and skip it.

## Finding 1 (medium) — P-FC 6 not implemented: `--demo` warns about its own box
`crates/htui-core/src/store/mem.rs` `MemStore::touch_box` exists only under `test-support` (its doc at ~`:311` says
"outside the tests every box reads never seen"), and `crates/htui/src/store_worker.rs`'s beat arm (~`:4542`) runs only
when `backend.writable().is_some()`, never for Memory. So in `--demo`, FEAT-3's queued `RUN_2` shows `⊗ no worker`
over `tui on DESKTOP-HTUI never seen`. Fix (decided, P-FC 6): `MemStore::touch_box` is available without the feature
gate (same stamp rule as Postgres, `Executor::of`), and the store worker's beat also runs on a Memory backend, passing
`Executor::Tui`, at loop start and every `BOX_HEARTBEAT`. Correct `mem.rs`'s doc. Remove any `expect(dead_code)`
attribute this makes unmet. Pin it: a `store_worker` test that a Memory-backed loop's first beat makes a `RelayView`
read of FEAT-3 answer `RUN_2` as seen (not no-worker), and a snapshot that shows FEAT-3's queued label in `--demo`
shape (deterministic clock). Read every snapshot the full insta run moves; only demo-label moves this fix causes are
accepted.

## Carried M2 low — a failed `step_events` leaves a replay `following` forever
`store_worker.rs` (~`:4404`) `(StoreRequest::StepEvents(_), _) => { followers.remove(&envelope.origin); None }` drops
the origin's follower on any non-server-read reply, `Failed` included; `crates/htui/src/ui/tabs/chat/mod.rs` (~`:908`)
ignores `Failed` for `step_events`, so the header keeps saying `following` with no more rows. Fix (decided): the Chat
tab handles `StoreReply::Failed { request: "step_events", .. }` by setting the open replay's `following = false`
(header reads as a non-live replay). Unit test in `chat/mod.rs`.

## Files owned
`crates/htui-core/src/store/mem.rs`, `crates/htui/src/store_worker.rs`, `crates/htui/src/ui/tabs/chat/mod.rs`, and
snapshot files under `crates/htui` that this fix moves (name each in the report).

## Check
`cargo test -p htui-core --all-features --lib store::mem` && `cargo test -p htui-core --lib store::mem` (featureless) &&
`cargo test -p htui --all-features --lib -- store_worker:: ui::tabs::chat` &&
`cargo insta test -p htui --all-features` (background, ~10 min; then `cargo insta pending-snapshots --manifest-path
crates/htui/Cargo.toml`) && `cargo check --workspace --all-features --all-targets`; clippy both forms and rustfmt on
htui-core, htui.
