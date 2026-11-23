# MOD-117 M2 R1 area KS: htui-core (compose, model, MemStore) + htui-store (PgStore components)

Read `shared.md` first. Your IDs (full text in the review file, sections "htui-core" and "htui-store"):

- **K-M1 (decided):** `{project}` and `{workspace}` render as `compose_word(slug)` in `render_template`
  (`crates/htui-core/src/compose.rs` ~445). Update the T2 golden/snapshot tests that move, add a test with a slug
  like `Vulkan Tutorials` and one with `x?sslmode=disable`, and amend plan D9 in
  `.claude/plans/mod-117-m2-components-compose.plan.md` with a one-line "Amended after review" note (also say M3's
  database creation must use the same word). Check the M3 draft `.claude/plans/mod-117-m3-start-stop-runs.plan.md`
  for any line that assumes the raw slug and add a one-line note there if so.
- **K-L1:** `env_file_names` (`compose.rs` ~512-526) must never give two projects one file name: re-suffix repeats
  until unique; add the `agy` / `Agy` / `agy-<id8 of agy>` case to `colliding_project_words_get_distinct_env_files`.
- **K-L2:** refuse `:` and `,` in `KindContainer.volume` in `ComponentKindSpec::check`
  (`model/component_kind.rs` ~799-803), with a refusal sentence like its siblings and a test.
- **gap:** add a conformance case that `set_component_use` moves `updated_at` (if the plan says every write moves it;
  if MemStore or Pg doesn't, fix it).
- **S-L1:** lock the kind row in `add_component_on` (`crates/htui-store/src/pg/component.rs` ~355: a `kind_on`
  variant with `FOR SHARE`, used only there).
- **S-L2:** map `23503` on the workspace FK, kind FK and `fk_component_use_component` to the same `not_found(...)`
  MemStore answers (`component.rs` ~433-444, ~555-561); tighten the race test at `tests/it/pg_components.rs` ~194 to
  pin it.
- **S-L3:** `workspace_components_on` (~179-255) reads in one `REPEATABLE READ READ ONLY` transaction when called
  from `ComponentStore::workspace_components` (keep the in-transaction call from `set_component_use` as it is).

Files: `crates/htui-core/src/{compose.rs,model/component*.rs,store/component*,store/mem/component*.rs}`,
`crates/htui-core/tests/it/{compose,component_store}.rs` + their snapshots, `crates/htui-store/src/pg/component.rs`,
`crates/htui-store/.sqlx/*`, `crates/htui-store/tests/it/pg_components.rs`, the two plan files above.

Check: `cargo nextest run -p htui-core --all-features`; `cargo nextest run -p htui-store --all-features -E
'test(/component/)'` (with `.env` loaded: confirm Postgres cases actually ran, e.g. a `pg_` test takes > 1 ms);
`cargo insta test -p htui-core --all-features` then `cargo insta pending-snapshots`; clippy (all-features and
featureless) on both crates; `cargo fmt --all --check`.
