# MOD-117 M1 · R1b: review fix round, htui-agent and htui · depends on: R1a

Fix round over the rust-reviewer findings (2026-11-19) in the catalogue update and the Settings › Catalogue
section. Confirm each finding against the code first (a failing test is the confirmation); a finding you cannot
reproduce goes in `rejected_findings` with evidence. Tests first. R1a (just before you) changed the merge so a
conflicted kind gets no row in the plan and keeps its base: build on that.
Context: plan `.claude/plans/mod-117-m1-catalogue.plan.md` D7 (registry reads) and D13 (the section and report).

## Findings

**F1 (medium) — tag reads can query a different image/pattern than the spec the merge writes.**
`crates/htui-agent/src/install/component_catalogue.rs:142-158` guesses the spec (`file_spec if !row.edited, else
row.spec`) while `merge` filters with `entry.spec` (the spec actually written,
`crates/htui-core/src/model/component_kind.rs` `tags_for`). Diverges when (a) the bundled fallback is skipped (state
r5 from the published file, URL unreachable, bundled r1 chosen: `applies` false so the written spec is the r5 row,
but tags were read for the bundled image/pattern — old-repo tags get written into spec and base; or r5 has a
`tag_pattern` bundled lacks and the kind is silently never queried, no `tag_failures` entry) and (b) an edited kind
whose containers the person left alone takes the file's new image/pattern via field-wise merge, but tags were read
for the old image.
**Fix:** run the pure `merge` first with an empty tag map (`merge(&current, state.as_ref(),
&ComponentCatalogueUpdate { file: file.clone(), source, tags: BTreeMap::new() }, ComponentKindId::new)`), then read
tags for each slug's FINAL spec (the plan's insert/update spec, else the stored `row.spec`), skipping conflicted
slugs, user kinds and newer-format rows; then do the single real apply with those tags. Tests in
`crates/htui-agent/tests/it/catalogue_fetch.rs`: published r2 with a changed image followed by an update whose URL
404s (bundled fallback skipped) reads tags for r2's image; an edited kind whose image the file changed reads tags
for the new image.

**F2 (low) — the update report never shows unpublished kinds.** `crates/htui/src/ui/tabs/settings/component_catalogue.rs:1109-1148`
`report_line` ignores `outcome.unpublished`. Fix: add a part `no longer published: <slugs>` and a row in
`the_report_line_counts_and_names_failures`.

**F3 (low) — tag reads are serial with 15 s timeouts and block n/e/d.** `component_catalogue.rs:167-184`: a
black-holed network costs ~9 × 15 s. Fix: read images concurrently with a small bound (cap 4, e.g. `JoinSet` or
`futures::stream::buffer_unordered` — use what the crate already depends on) and put one deadline on the whole tag
phase (60 s; images not done by then are reported as failures `"<image>: no answer within 60 s"`). Keep results
deterministic (key by slug in a BTreeMap). In the section, allow `n`/`e`/`d` while an update runs (the edit's
compare-and-set already covers the race); keep `U` refused while one runs. Test the deadline with a responder that
never answers (a short deadline injected through a parameter or `InstallConfig` field for tests).

**F4 (low) — a runtime test can reach the internet.** `crates/htui/src/agent_worker.rs:13235-13240`
`catalogue_runtime` redirects three hard-coded hosts. Fix: build `registry_hosts` from `bundled().kinds` as
`crates/htui-agent/tests/it/catalogue_fetch.rs`'s `offline_installer` does.

## Files
`crates/htui-agent/src/install/component_catalogue.rs`, `crates/htui-agent/src/install/mod.rs` (only if a test
deadline field is needed), `crates/htui-agent/tests/it/catalogue_fetch.rs`,
`crates/htui/src/ui/tabs/settings/component_catalogue.rs`, `crates/htui/src/agent_worker.rs`, snapshots only if the
report line moves one.

## Check
```bash
cargo test -p htui-agent --all-features --lib install::component_catalogue::
cargo test -p htui-agent --all-features --test it -- catalogue_fetch:: install::
cargo test -p htui --all-features --lib -- component_catalogue agent_worker::
cargo test -p htui --all-features --test it component_catalogue::
cargo clippy -p htui-agent -p htui --all-targets --all-features -- -D warnings
cargo clippy -p htui-agent -p htui -- -D warnings
cargo fmt -p htui-agent -p htui --check
```
