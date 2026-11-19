# MOD-44 M1+M2 fix round: shared decisions (every area brief starts with this)

Source: `.claude/plans/mod-44-m1-m2-review.md` (rust-reviewer, 2026-11-19, range `main..6a0f3f6b`). The area
brief lists your findings verbatim. Line numbers are from the review and may have drifted by a few lines.

## How to work a finding

1. **Confirm it against the code first.** The reviewers were read-only and could be wrong. A finding you cannot
   confirm goes in `rejected_findings` with the evidence (file:line and why), and nothing changes for it.
2. Test-first where a test can pin it: write the failing test, watch it fail, fix, watch it pass.
3. One commit per finding (or per small group of lows), subject `fix(<crate>): MOD-44 R1 <IDs> <what>`.
4. A medium you decide not to fix: put it in `deviations` as `not fixed: <ID> - <reason>`; the main thread copies
   the reason into the review file and the phase note.
5. Lows: apply only the ones listed as "apply" in your brief; any other low stays as it is.

## Decisions taken for this round (do not re-open)

- **O-H2 (promote-to-chat on a driven step):** refuse it. `command::promote_enabled`
  (`crates/htui-orch/src/command.rs:1368`) returns disabled for a driven run (the run is placed on a target box /
  container), and its reason sentence says so in plain words, e.g. "This step ran in a container on another box;
  chat with it there is not supported yet." Carry-the-place is deferred to M3. Record the decision in the M2 plan
  (`.claude/plans/mod-44-m2-agents-in-the-container.plan.md`, a short "Decisions after review" line).
- **C-H1 (run-host sweep crossing servers):** every run container and run volume carries a **server label**
  (`htui.server=<id>`) beside the box and role labels, and `held` / `held_runs` filters on it, so a sweep only ever
  sees runs its own store owns. The id must be stable across restarts and DSN spellings and distinct per database:
  for Postgres derive it from `pg_control_system()`'s `system_identifier` plus `current_database()` (hash to a
  short hex) if the test role can call it — check on the test DB (`docker exec -i htui-postgres-test psql -U
  postgres -d <db> -c 'select system_identifier from pg_control_system()'`) and as a non-superuser if the app role
  is one; otherwise pick another stable source and say which in the commit body. MemStore: a random id per store
  instance. **No new migration** for this unless there is no other way (a migration moves ~7 count pins in
  `crates/htui-store/tests/it/migrations.rs`; if you add one, move them). Keep: the sweep releases a run of its own
  label whose row is missing or terminal.

## Environment

- Host: Ubuntu, docker present. The worktree is `/home/mluigi/projects/htui-wt/MOD-44` (not Gortex-indexed:
  native Read/Grep/Edit, never a Gortex edit tool). **Test DSNs are NOT in your environment**: nothing loads the
  symlinked `.env` for you, and without `HTUI_TEST_DATABASE_URL` every Postgres suite returns early and passes
  having tested nothing. Prefix every cargo test command with `set -a; . ./.env; set +a;` (in the same shell
  command), and prefix cargo with `env -u RUSTUP_TOOLCHAIN` so the repo's pinned 1.98.1 is used. No `psql` on the host:
  `docker exec -i htui-postgres-test psql -U postgres`.
- Docker-live tests: `cargo nextest run -p htui-agent --all-features --run-ignored only -E 'test(/^docker_live::/)'`
  (they are `#[ignore]`d; they need the local docker daemon, which is running).
- The Gortex hook blocks `grep` on symbol-like words even over `/tmp` logs: use `\b…\b` patterns or `python3 -I`.
- Also run `cargo clippy -p <crate> -- -D warnings` WITHOUT features (all-features hides code dead without
  `test-support`), and `bash scripts/gate.sh --only doc` if you changed any public doc comment.
- Known load flake (not yours): `cache::the_spawned_refresher_passes_and_follows_the_scope`.
- A new or moved insta snapshot: read it before accepting it (`cargo insta pending-snapshots`, then accept).
