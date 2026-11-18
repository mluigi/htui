# MOD-43 M2 fix round R1b — followers: gaps, offline, missing, poll, test bound (rust-reviewer findings 1, 4, 5, 6, 8)

Context: M2 (`789754f0..79570a64`) follows remote runs with NOTIFY hints. Plan:
`.claude/plans/mod-43-m2-follow-a-remote-run.plan.md` (read P4, P8, P10, P-FC only if needed). Review diff:
`/tmp/mod43m2.diff`. Confirm each finding against the code before acting; if one is wrong, say so and skip it.

## Finding 1 (medium) — a permanent `seq` gap makes every wake re-read the rest of the log
`crates/htui/src/follow.rs` `Follower::take` / `answer`, `crates/htui/src/store_worker.rs` `wake` (`step_tail(step,
follower.next)`): `next` stays at the first gap, so a gap that never fills (D77: a process dying mid-tool-call loses
the held `edit_proposal`; `Recorder::continuing` resumes at `max(seq)+1`) makes each wake (2 s poll + hint flushes)
re-read every row past it, inline in the store worker loop. Fix (decided, no store change):
- gaps present in the **opening** read (the `StepEvents` the follower starts from) are treated as permanent: the
  follower starts at `max(seq)+1` of that read;
- a gap that opens **while following** (rows past it arrive before it) is tracked and read from as today, but is
  abandoned — `next` advances past it — once it has stayed open for `GAP_PATIENCE` (10 min, a constant in
  `follow.rs`, documented with the D77 reason). A row that lands after its gap was abandoned is not shown (say so in
  the doc comment).
Tests in `follow.rs`: an opening read with a hole starts past it; a gap opened while following is read from until it
fills; an unfilled gap is abandoned after `GAP_PATIENCE` (inject time; no real sleeps) and later wakes read only new
rows.

## Finding 4 (low) — a follow ends on any `go_offline` and never comes back
`store_worker.rs` `end_follows` after `go_offline`: a transient loss (`PoolTimedOut` with the server up) turns every
live replay `read-only` for good. Fix (decided): `go_offline` **parks** followers (no reads while offline, replay
header unchanged: it stays `following`); `go_online` and a listener `Listening` wake every parked follower with a
catch-up read. A follower still ends when its step rests, at `SetDsn` and at shutdown. Tests in `store_worker.rs`'s
`tests` module.

## Finding 5 (low) — a followed step with no rows yet reads "not on this box"
`crates/htui/src/ui/tabs/chat/mod.rs` `merge` / `replay_body`: `missing` clears only when a tail brings rows. Fix:
clear `missing` on any tail with `live: true` (the worker has seen the `run_step` row), per P-FC 1. Unit test.

## Finding 6 (low) — one latency test bounds a single sample at 1 s
`crates/htui/tests/it/follow_pg.rs` `a_remote_status_change_re_reads_the_runs`: bound it by the backstop bound
(`AT_MOST`, the ≤ 5 s metric) or take several samples with a p95 like the other metric tests. Prefer the p95 if it
costs under ~10 s of test time; otherwise `AT_MOST`.

## Finding 8 (low) — the 2 s follow poll fires at once after a follower registers
`store_worker.rs` (the `follow_poll` interval): call `follow_poll.reset()` when a follower starts, so the
registration wake is not followed by an immediate redundant read. Unit test if the loop's tests can observe it;
otherwise say so.

## Not in this round
Finding 9 (a late row rebuilds the transcript on the UI thread) is deferred to measurement; do nothing.

## Files owned
`crates/htui/src/follow.rs`, `crates/htui/src/store_worker.rs`, `crates/htui/src/ui/tabs/chat/mod.rs`,
`crates/htui/tests/it/follow_pg.rs`.

## Check
`cargo test -p htui --all-features --lib -- follow:: store_worker:: ui::tabs::chat` &&
`cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^follow_pg::/) or test(/^chat::/) or test(/^replay::/) or test(/^connection::/))'` &&
`cargo check --workspace --all-features --all-targets`; clippy both forms and rustfmt on htui.
