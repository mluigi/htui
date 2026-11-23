# MOD-117 M2 fix round: shared (every area brief starts with this)

Findings source: `.claude/plans/mod-117-m2-review.md` (read its "Maintainer decisions" section and your area's
section; the area brief names your IDs). Line numbers are from the review and may have drifted a little.

## How to work a finding

1. **Confirm it against the code first** (the reviewers were read-only and could be wrong). A finding you cannot
   confirm goes in `rejected_findings` with the evidence, and nothing changes for it.
2. Test-first where a test can pin it.
3. One commit per finding (or per small group of lows), subject `fix(<crate>): MOD-117 M2 R1 <IDs> <what>`.
4. A finding you decide not to fix: `deviations` entry `not fixed: <ID> - <reason>`.
5. Every moved insta snapshot: read it before accepting (`cargo insta pending-snapshots`), and say in the report which
   moved and why.

## Environment (read carefully)

- Worktree `/home/mluigi/projects/htui-wt/MOD-117` (branch `hr/MOD-117`), not Gortex-indexed: native
  Read/Grep/Edit, never a Gortex edit tool. Host Ubuntu; never push.
- **Test DSNs are NOT in your environment.** Nothing loads `.env`; without `HTUI_TEST_DATABASE_URL` every Postgres
  suite returns early and passes having tested nothing. Run every cargo command as
  `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo …` in one shell command (the `env -u` makes cargo use the
  repo's pinned 1.98.1 instead of mise's 1.100).
- No `psql` on the host: `docker exec -i htui-postgres-test psql -U postgres`.
- New or changed SQL needs a `.sqlx` entry: byte-identical SQL reuses an existing one; otherwise `cargo sqlx prepare`
  needs a migrated scratch database (the compose `htui` dev database is empty; never prepare against it unmigrated).
- Run featureless clippy too (`cargo clippy -p <crate> -- -D warnings`), and `bash scripts/gate.sh --only doc` if you
  changed public doc comments. Key changes: `cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n
  '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')` must be empty.
- The Gortex hook blocks `grep` on symbol-like words even over `/tmp` logs: use `\b…\b` or `python3 -I`.
- Known load flake (not yours): `cache::the_spawned_refresher_passes_and_follows_the_scope`. Another worktree may
  be building: expect load.
