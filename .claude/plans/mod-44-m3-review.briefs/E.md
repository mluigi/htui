# MOD-44 M3 R1 — area E (engine / agent / worker)

## Shared (every fix-round brief)

Fix round R1 for MOD-44 M3 (plan `.claude/plans/mod-44-m3-a-person-can-start-one.plan.md`, reviewed range
`8891a70c..a33a8050`). Confirm each finding against the code before acting; a finding that is wrong is reported in
`rejected_findings` with the evidence, not "fixed". Each fix gets a test that fails without it where a test can
express it. Every key through `keys.toml` (the Act catalogue); no agent name or the literal `zeta` in product code.
Snapshot moves are reviewed with `cargo insta` and named in the commit body. Keep comments within 100 columns.

## Findings to apply

- **E-M1 (medium) — two cascades.** `crates/htui-orch/src/target/resolve.rs` `Reads::place` (~`:228-234`) copies the
  scope-row branch (D5/D6) and the `TargetLevels` build instead of calling `cascade` (`:73-93`). **Fix:** make
  `place` call `cascade` through a caching adapter implementing `TargetReads` (per-call caches for projects,
  scope project, bindings), so there is one `TargetLevels` construction.
- **E-M2 (medium) — every sweep resolves every entry.** `resolve.rs` ~`:286-310`, `htui-worker/src/runtime.rs` ~`:3042`,
  `crates/htui/src/queue_overview.rs` ~`:80`. **Fix:** in `place`, once the item is read, answer `here` without
  resolving when `item.required_tags.is_empty()` (the answer is the same on every box: `ready_items`' only
  box-dependent clause is the capability filter). Optionally skip all resolution when only local targets exist.
  Test: a local untagged backlog makes no graph/project/binding reads (counted).
- **E-L1 — "ready here" re-implements the tag check on a different read.** `crates/htui/src/store_worker.rs`
  ~`:4051-4064` builds tags from `WriteStore::boxes` (user-filtered, loads tools). **Fix:** group moved rows by box
  and call `backend.missing_tags_of(&items, on)` once per distinct box, `NotFound` as no tags; do not fail the whole
  list on that read (log at debug and judge on this box, as the resolver failure is).
- **E-L2 — a failed `place` after the item read drops the row and reorders admission.** `resolve.rs` ~`:167-172`,
  `:330-339`: keep the item row alongside the error, or sort `None` last; test the order.
- **E-L3 — a doc comment swallowed.** `crates/htui-mcp/tests/it/tools_command.rs:280-285`: move the `/// OQ-7, D14…`
  lines back above `a_command_runs_after_admission_and_returns_its_tail`.
- **E-L4 — blocking fs in async.** `crates/htui-agent/src/docker/container.rs` `on_this_box`: run
  `current_exe().and_then(canonicalize)` in `tokio::task::spawn_blocking`.
- **E-L5 — comment lines over 100 columns.** `store_worker.rs:4013` (107), `crates/htui-orch/tests/it/target_resolve.rs:257` (128).
- **E-L6 — linear membership scan.** `resolve.rs` ~`:326`: build a `HashSet<ItemId>` once.
- **E-C1 — offline "ready here" untested** (carried from T7's verifier). Add a test over the offline backend with a
  docker-target item needing a tag only the child declares: judged on this box as before; chip text unchanged. If
  the offline mirror cannot hold items, seed it so it can, or test `read_items`' `writer() == None` branch directly.
- **E-C2 — cascade test misses the scope-row branch.** `target_resolve::every_level_answers_the_box_enqueue_records`:
  add an item filed on a scope row (`owner_workspace_id.is_some()`), with and without a workspace.
- **E-C3 — read-cost test counts only bindings.** Count every `TargetReads` method and graph reads in `Counting`;
  assert one project read per distinct project, one `scope_project`, one binding (and E-M2's zero for untagged).
- **E-C4 — doc's negative case untested.** `auto_queue::an_entry_cascaded_to_another_machine_is_judged_on_its_tags`:
  add the swapped case (this box has the tag, the other machine lacks it: the entry waits).
