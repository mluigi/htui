# MOD-44 R1 area O: htui-orch (engine/target, target ops/isolate/snapshot/verify, promote)

Read `shared.md` in this directory first; it is part of this brief.

Files you own: `crates/htui-orch/src/**` (engine/target.rs, engine.rs, command.rs, target/*), `crates/htui-orch`
tests and conformance (`conformance.rs`, `fake.rs`), `crates/htui/src/agent_worker.rs` and htui snapshots only as
needed for O-H2's disabled reason, and `.claude/plans/mod-44-m2-agents-in-the-container.plan.md` (the O-H2 decision
line). Area A's commits (htui-agent, verify.rs classify) are already on the branch; build on them.

Check: `cargo nextest run -p htui-orch --all-features` (the whole crate; it is the one that matters here);
if you touched htui: `cargo nextest run -p htui --all-features -E 'binary(it)'` and `cargo insta test -p htui
--all-features` then `cargo insta pending-snapshots` (read each before accepting);
`cargo clippy -p htui-orch --all-targets --all-features -- -D warnings && cargo clippy -p htui-orch -- -D warnings`;
`cargo fmt --all --check`. The conformance suite also runs against Postgres (`HTUI_TEST_DATABASE_URL` from `.env`):
`cargo nextest run -p htui-store --all-features -E 'test(/pg_conformance/)'` if you add a conformance case.

## High (must fix)

- **O-H1 A driven run with an empty repo scope runs its agents on this box.** `engine/target.rs:1178-1180`
  `place_read` treats "no `run_collect` rows" as "before prepare" and answers this box's place, uncached. A run with
  no repos never gets a collect row, so every step prepares on `GixIsolator`, `spec.place` is `None`, and
  `command_run`/verify run locally — unconfined on the host. Fix: the fallback only while the prepare stage row is not
  `Done`; after it, `targets.place(&binding, run.id, &[])` (`ChannelIsolator` handles an empty scope via
  `make_steps_dir`). Conformance case.
- **O-H2 Promote-to-chat on a driven step opens the chat on this box at a container path.**
  `engine.rs:2790` (`opening()`/`chat_dirs`) and `crates/htui/src/agent_worker.rs:1379` (`place: None`, no shell,
  no relay). `promote_enabled` has no `is_driven` check. **Decided (shared.md): refuse `promote` for a driven run
  in `command::promote_enabled`, say so in the sentence, record it in the M2 plan.** Test: the command is disabled
  with that reason for a driven run and still enabled for a local one.

## Medium (fix, or give the reason in `deviations`)

- **O-M1** `ChannelTargets`' per-run cache freezes the first `repos` (`target/ops.rs:344-365`): `place_held` from a
  release path after a lost lease mid-prepare caches a one-repo place; after re-adoption every step on repo 2 is
  `Refused(clone_missing)`. Fix: rebuild/extend when the repo set differs (keep locks), or a non-populating peek for
  `place_held`.
- **O-M2** A target session with no relay is cached for the whole run (`target/ops.rs:363`, `container.rs:212-226`):
  a `relay_source()` error at first `place` caches `relay: None`; every later session fails `relay_not_mounted`.
  Fix: resolve the session lazily in `drive_once` after `open`, or do not cache a relay-less place while a relay
  source is configured.
- **O-M3** A merge interrupted by a channel error can leave `MERGE_HEAD` in the clone (`target/isolate.rs:949`,
  `premerge_part` `:1608`). Fix: best-effort `merge --abort` on `Err` before propagating.
- **O-M4** Snapshots are never evicted inside a run (`target/snapshot.rs:157-204`): up to 256 MiB per new commit
  until release. Fix: drop older copies for that run once a new one is in place (refcount or grace).

## Lows

Apply: **lane M1 T6** — `prepare_stage`'s recovery arms for a `Failed`/`Cancelled` prepare row end a driven run
without `release_run_host` (`engine/target.rs` ~233-246). **O-L1** a verify exiting 125 with no output passes as
`Unavailable(tree_gone)` (`target/verify.rs:30`, `:164`; print a marker — this may already be settled by area A's
A-H1 marker; check). **O-L2** `place_held_read` after release repopulates the cache and binds the relay
(`engine/target.rs:1252`) — apply if O-M1's change makes it cheap. **O-L4** `.expect` on std `Mutex` in
`target/isolate.rs:226`, `:244`, `:256` (recover from poison the way the crate does elsewhere).

Leave (listed for the maintainer): O-L3 a relay mismatch can `rm -f` the container under a running sibling session;
O-L5 snapshot refuses names with `:` as second char (`snapshot.rs:279`), `git archive` honours
`export-ignore`/`export-subst`; O-L6 `drive_once` holds `place` for the whole session (`engine.rs:11565`); O-L7
project-bound MCP server specs are handed to a container session unchanged (`engine.rs` ~11723) — a decision for the
maintainer; lane M2 T8 — a driven step with no `run_step_tree` row falls back to the target box's `repo_box_path`,
not the run's clone (D108).
