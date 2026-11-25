# Plan: MOD-128 M1 - Bundle entries and switches in the Toolbox

**Source PRD**: `.claude/prds/mod-128-toolbox-bundles.prd.md` (maintainer decision D-A: desired state only, no run change)
**Selected Milestone**: 1 - Bundle entries and switches in the Toolbox
**Status**: complete (2026-11-25) - T1-T6 `a59e063d`..`5608aeb7`, fix round R1a-R1c `66e7dbec`..`30204e77`.
**Complexity**: Large (catalogue file and pure model; a narrow store trait on MemStore, PgStore and `Writer` with its
own conformance list; migration 0056 and its pins; a seed at connect; owned-row refusals on `mcp_server`; one worker
request; a sixth Skills-tab view, two acts, one key stack)
**Plan-only waiver**: `plan`'s confirm gate is waived (run from `/handoff-run`, sandbox `hr/MOD-128`, base `b34e776b`).
**Requirements**: `R-LATER-7`, `R-AGT-10`, `R-BOX-2`, `R-TUI-7`. Design: `docs/ANA-40.md` §4.2, §5.1, §5.3;
`docs/ANA-39.md` §7.1, §7.4, §8 Q2/Q3/Q11/Q12.

## Questions for the maintainer

None blocking. Every open design point is decided below as a shared decision; the ones a maintainer may want to
revisit at the gate are D6 (collision rule), D7 (owned rows refuse generic attachment) and D8 (project-only switches).

From the fact-check (non-blocking; the plan proceeds with the stated default):

- **Q1 - Serena's agent interface.** A fresh `SERENA_HOME` writes Serena's config template, whose
  `agent_interface` is `REPL`: only `serena_repl`, `initial_instructions` and `activate_project` are published.
  The per-operation tools (reads: `activate_project`, `find_declaration`, `find_file`, `find_implementations`,
  `find_referencing_symbols`, `find_symbol`, `get_current_config`, `get_diagnostics_for_file`,
  `get_symbols_overview`, `initial_instructions`, `list_dir`, `list_memories`, `read_file`, `read_memory`,
  `search_for_pattern`; edits: `create_text_file`, `delete_memory`, `edit_memory`, `execute_shell_command`,
  `insert_after_symbol`, `insert_before_symbol`, `onboarding`, `rename_memory`, `rename_symbol`, `replace_content`,
  `replace_in_files`, `replace_symbol_body`, `safe_delete_symbol`, `write_memory`) appear only with
  `--agent-interface tools`. Should the `mcp` part add `--agent-interface tools` and fill those two lists?
  **Default in this plan:** no flag, both lists empty (an unverified surface stays empty, as D3 says).
- **Q2 - Version floors.** Graphify's `min` is `0.9.119` (where `GRAPHIFY_BACKEND=none` exists; the box here has
  0.9.63, which ignores it) and Headroom's `0.44.0` (the verified release). Raise or lower them? Data only in M1.

## Summary

M1 makes the four code-context tools real Toolbox entries. A compiled catalogue (`model/bundles.json`) declares each
entry: roles, the mandatory-reader flag, the default, its parts, install-seed key, languages, version range and
preset, expected and edit tool names, an optional excerpt command and hygiene. Postgres stores only what is desired
state: which entries were seeded at which revision, which `mcp_server` rows each entry owns, and per-project
switches. The seed runs at connect (`PgStore::bootstrap`) and in the demo store. It creates each MCP part as a real
`mcp_server` row, owned by its entry, which refuses delete, edit and generic attachment. A `Tools` view in the Skills
tab lists entries and parts with their effective state for a chosen project, and switches them. **No run changes**
(D-A): no resolver, freeze, launch or prompt code is touched, and an owned row can never be bound, so it reaches no
run.

## Shared decisions (every task reads this section)

- **D1 - Names.** In code the thing is a **bundle**: `htui_core::model::bundle`, trait `BundleStore`, tables
  `bundle_entry`/`bundle_part`/`bundle_switch`. `tool` already names the installer (`htui_agent::install::tool`) and
  MCP tools. The UI says **Tools** (ANA-40's `tools` group): chip `Tools`, view id `tools`.
- **D2 - The catalogue file.** `crates/htui-core/src/model/bundles.json`, `include_str!` + `LazyLock`, parsed once by
  `bundle::bundled() -> &'static BundleCatalogue` (the `skill_languages.json` / `component_kind::bundled` precedent).
  Strict serde (`deny_unknown_fields`) throughout. Shape:
  ```json
  { "format": 1, "revision": 1, "entries": { "<key>": {
      "name": "..", "description": "..",
      "roles": ["reader" | "excerpt" | "architecture" | "compressor", ..],
      "mandatory_reader": false, "default": "coding" | "off",
      "install": "<tools.json key>" | null, "languages": ["rust", ..],
      "version": { "min": "0.64.11", "below": "0.65.0" | null }, "preset": ".." | null,
      "expected_tools": [..], "edit_tools": [..],
      "excerpt": { "command": "..", "args": [..] } | null,
      "hygiene": { "env": [["NAME", "value"], ..], "args": [..] },
      "parts": [ { "key": "mcp", "kind": "mcp_server", "default": true,
                   "server": { "name": "..", "description": "..", "command": "..", "args": [..], "env": [["K","V"]] } },
                 { "key": "daemon", "kind": "daemon" },
                 { "key": "binary", "kind": "binary", "probe": "<spec.json key>" } ] } } }
  ```
  Validation (`bundle::validate(&BundleCatalogue) -> Result<(), String>`, one sentence naming the key, first refusal
  wins): `format` above `BUNDLE_FORMAT` (1) needs a newer htui; `revision` at most `i32::MAX`; entry and part keys
  `^[a-z][a-z0-9-]{0,31}$`, part keys unique per entry; `roles` non-empty, no duplicates; at most one
  `mandatory_reader`, with role `reader` and default `coding`; `languages` unique, from `skill_language::known()`;
  versions dotted numerics, `min < below`; `preset` non-empty, no whitespace; `expected_tools`/`edit_tools` pass
  `mcp::tools_refusal` (made `pub(crate)`) and are disjoint; `excerpt.command` non-empty; `hygiene.env` names pass
  `mcp::is_env_name`, values hold only the placeholders `{htui_data}`/`{htui_cache}`; no NUL. Parts: at least one; an
  `mcp_server` part's `server`, built as a `NewMcpServer` (stdio, empty allow/deny, literal env), passes
  `new_mcp_server_refusal` and holds no `{`; server names unique across the catalogue; every placeholder-free
  `hygiene.env` pair is in each `mcp_server` part's `env`; a `binary` part's `probe` non-empty.
  Cross-seed checks live in `htui-agent` (it sees both seeds; `htui-core` cannot): every `install` is a
  `tools.json` key; every `binary.probe` is a `box_probe/spec.json` tool key.
- **D3 - The four entries (data, T1).**
  - **gortex**: roles `reader`, `excerpt`; `mandatory_reader`; default `coding`; install `gortex`; version `0.64.11`
    to below `0.65.0`; preset `readonly,-ask`; expected tools = the readonly preset's read set (MOD-181 T3, legacy
    names) `batch_symbols`, `explore`, `find_files`, `find_usages`, `get_callers`, `get_dependencies`,
    `get_dependents`, `get_file_summary`, `get_symbol_source`, `read_file`, `search_symbols`, `search_text`; edit tools
    = the full-only edit names `apply_code_action`, `batch_edit`, `edit_file`, `edit_symbol`, `fix_all_in_file`,
    `inline_symbol`, `move_symbol`, `rename_symbol`, `safe_delete_symbol`, `write_file`; excerpt `gortex context -f
    json` (ANA-39 §7.6; `gortex context` also requires `-t <task>`, which the run supplies, so the catalogue holds
    args `["context","-f","json"]` only); no hygiene (`GORTEX_TOOLS` stripping is MOD-178's). Languages: all 14 of
    `skill_language::known()` (C20). Parts `mcp` (`gortex mcp --tools readonly,-ask`, server name `gortex`),
    `daemon`, `binary` (probe `gortex`).
  - **serena**: role `reader`; default `off`; install `serena`; version from `2.1.0` (`below` null); hygiene env
    `SERENA_HOME={htui_data}/serena`. Languages (C21): `c`, `cpp`, `csharp`, `go`, `java`, `javascript`,
    `markdown`, `python`, `rust`, `shell`, `toml`, `typescript`, `yaml` (no `sql`). Parts `mcp` (`serena
    start-mcp-server --enable-web-dashboard False`; the flag takes a value; there is **no** token-estimator flag,
    `CHAR_COUNT` is Serena's config default, so no such arg) and `binary`. `expected_tools`/`edit_tools` stay
    **empty**: which names Serena publishes depends on its agent interface (a fresh `SERENA_HOME` config defaults to
    `REPL`, which publishes only `serena_repl`, `initial_instructions`, `activate_project`); see Q1.
  - **graphify**: role `architecture`; default `off`; install `graphify`; version from `0.9.119` (`below` null; the
    release where `GRAPHIFY_BACKEND=none` is verified, it is absent in 0.9.63); hygiene env `GRAPHIFY_BACKEND=none`,
    args `--code-only --out {htui_cache}/graphify` (flags of its build command `graphify extract <path>`, ANA-39
    §7.4; `--no-label` is **not** an `extract` flag, C22). Languages (C22): `c`, `cpp`, `csharp`, `go`, `java`,
    `javascript`, `python`, `rust`, `shell`, `sql`, `typescript`, `yaml`. Expected tools: `get_community`,
    `get_neighbors`, `get_node`, `get_pr_impact`, `get_section`, `god_nodes`, `graph_stats`, `list_prs`,
    `query_graph`, `shortest_path`, `triage_prs`; edit tools none. Parts `mcp` (`graphify-mcp`, no args, env
    `GRAPHIFY_BACKEND=none`) and `binary`.
  - **headroom**: role `compressor`; default `off`; install `headroom`; version from `0.44.0` (`below` null); no
    languages; hygiene env `HEADROOM_OFFLINE=1`, `DO_NOT_TRACK=1`, `HEADROOM_UPDATE_CHECK=off`. Expected tools
    `headroom_compress`, `headroom_retrieve`, `headroom_stats` (`headroom_read` only under `HEADROOM_MCP_READ=on`,
    not set); edit tools none. Parts `mcp` (`headroom mcp serve` with those three) and `binary`. Never a proxy part
    (ANA-39 Q3).
  - Every entry has a `version` (D2's `min` is required): the `min` is the release the fact-check verified, `below`
    null where no ceiling is known.
  - MCP parts' `allow`/`deny` stay empty (pre-approval is MOD-177's, the deny set MOD-178's). Graphify's graph path
    and Serena's project/context are run-time (ANA-39 phase 3); both entries are off by default and reach no run.
    Languages and the optional entries' tool lists come from the fact-check (C20-C23, see "Verified claims"); an
    unverified list stays empty ("no surface check" for M2).
- **D4 - Part kinds are a closed vocabulary in code; tools are data** (MOD-179 D3's rule).
  `enum BundlePartKind { McpServer { server: PartServer }, Daemon, Binary { probe: String } }` (serde tag `kind`).
  Only `mcp_server` has a Toolbox kind today, so only it becomes a row and only it is switchable. `daemon` and
  `binary` are **observed-only** parts, shown and following their entry. No `src/` file names a tool (D12).
- **D5 - What Postgres holds; seeding.** The store holds desired state only (ANA-40 §5.1): no definition JSON (a
  mixed-version fleet would rewrite it back and forth; definitions stay compiled). Tables (D13): `bundle_entry` (key,
  revision), `bundle_part` (entry, part, the owned `mcp_server_id`), `bundle_switch` (project, entry, part or none,
  `enabled`). The seed is a **pure plan** (`bundle::seed_plan(catalogue, stored, servers) -> SeedPlan`) both stores
  execute in one write (MOD-117's `merge` precedent), so they cannot drift. Per catalogue entry:
  (a) a stored revision **above** the catalogue's (a newer htui wrote it): untouched, reported `newer`;
  (b) absent: inserted at the catalogue revision;
  (c) per `mcp_server` part: linked → when the catalogue revision is higher and a field differs, the owned row is
  updated to the catalogue's name, description, command, args, env (`updated`); unlinked and a server already holds
  its name → `blocked` (D6); else the row is created (`created_by` = the actor, UUIDv7 minted by the store) and linked;
  (d) a part the catalogue no longer lists, on an entry at a higher revision: unlinked and its row deleted (owned rows
  have no bindings, D7);
  (e) the stored revision rises to the catalogue's.
  An entry the catalogue lacks is left as is (MOD-117 rule 6). A blocked part is retried at every seed.
  **Pg**: `PgStore::bootstrap` (`pg/mod.rs:852`) calls `seed_bundles(bundled(), this_user)` after
  `seed_component_catalogue`, the same way: a lock-free read decides whether anything is owed (every entry stored at
  or above its revision, every unblocked `mcp_server` part linked); only then the advisory transaction lock, a
  re-read and the apply. A reconnect writes nothing; read-only connects do not bootstrap. **Mem**:
  `MemStore::seed_bundled_bundles()` (`cfg(feature = "demo")`, actor = the demo user), called from
  `MemStore::from_demo` (`mem.rs:762`) **from T5**; `MemStore::new()` stays empty.
- **D6 - Collision rule: never adopt, never rename.** A user's own `mcp_server` holding a part's name (say `gortex`)
  is left untouched and unowned. The part is reported `blocked` and shows in the Tools view as "not linked: the
  server `<name>` is not this entry's". It links at the first seed after the name is free.
  - Adopting would silently turn a person's row into an undeletable, catalogue-overwritten one, and it may already
    be bound into runs.
  - Renaming would break the `mcp__<name>__*` prefix ANA-39 §7.1 pins.
  - The reverse case needs no code: once the seed owns the name, `mcp_server_name_key` refuses a person's create.
- **D7 - Owned rows refuse delete, edit and generic attachment, on both stores.** Delete: Pg pre-checks in
  `delete_mcp_server`'s transaction, with `bundle_part.mcp_server_id ... ON DELETE RESTRICT` as the backstop (Postgres
  18 sends `23001`). Edit: `update_mcp_server`, before the patch (definitions are catalogue-supplied, ANA-40 §4.2).
  Attach: `set_skill_binding` for `BindingRef::McpServer`, before the facts are built (`BindingFacts` unchanged).
  Sentences in `store/bundle.rs`: `bundle_part_never_deletes(entry, server)` "mcp_server `<server>` is part of the
  `<entry>` tools entry and is deleted only with it"; `bundle_part_never_edits` "... comes from the tools catalogue
  and is not edited"; `bundle_part_never_attaches` "... is switched in the Tools view, not attached". Attach is
  refused because of D-A and MOD-177: a part reaches a run only through MOD-177's admission check, and the generic
  binding would deliver Gortex without one. With no `toolbox_binding` row able to name an owned server,
  `bound_mcp_servers` and `freeze_toolbox` never see one.
- **D8 - Switches are project-only, not MOD-127 binding levels.** Reasons: the effective default depends on the
  **project's type** (`project_type.coding`), which only a project has, so a global or workspace "on" would need a
  rule across types; a `BindingKind::Bundle` would widen the kind CHECK and every exhaustive `match` over
  `BindingKind`/`BindingRef`, and route bundle rows through `resolve_most_specific`, `freeze_toolbox` and the attach
  pane, run-reaching code D-A forbids touching; ANA-39 §7.3/Q11 and ANA-40 §4.3 speak of the switch per project;
  item-kind or phase switching is a run-time question for MOD-177, and a later item can map levels onto this table
  without migrating its rows. **Semantics** (pure, `bundle::effective`): entry = the project's switch if stored, else
  `default == coding && project_type.coding` (an unknown type slug reads non-coding); row part = `entry_on && (the
  part's switch, else part.default)`; observed part = the entry. So toggling the entry toggles its parts, and a part's
  own off survives an entry off/on cycle. A switch is **stored only as a deviation**
  (`bundle::stored_switch(default: bool, desired: bool) -> Option<bool>`; `None` deletes the row), so returning to
  the default leaves no row; `set_bundle_switch(.., None)` clears. The mandatory reader may be switched off (Q11).
- **D9 - No run change (D-A).** No edit to `resolve_*`, `bound_*`, `freeze_toolbox`, `plan_mcp`, `GraphSnapshot`,
  prompt or launch code, `WorkerStore`, `WorkerHost` or `GraphSource`. `htui-orch` and `htui-mcp` sources are not
  touched. Their tests may only change expectations about the demo's server list (T5).
- **D10 - A narrow online-only trait** (`ComponentKindStore`'s precedent, `store/component_kind.rs:1-45`):
  - `BundleStore: Send + Sync` beside `WriteStore`, implemented by `MemStore` (`store/mem/bundle.rs`), `PgStore`
    (`pg/bundle.rs`) and `Writer` only. `UsageSpy` and `SpyStore` grow nothing.
  - Not mirrored: `MIRRORED_TABLES` and `connection__confirm` do not move. Offline the Tools view reads
    "unavailable", as the other Skills views do.
  - Its own conformance list `BUNDLE_CASES` (D13), so the main `CASES` count does not move.
- **D11 - UI.** A sixth Skills-tab view, `Tools`, after `Env presets` (`View::Tools`, id `tools`). Data rides the
  tab's existing read: `SkillsSnapshot.bundles: BundleSnapshot` (stored entries and links, the scope projects'
  switches, each scope project's slug, type slug and `coding`), read **before** `mcp_servers()` so every linked server
  is in the list. One write, `StoreRequest::SetBundleSwitch`, answered by `StoreReply::BundleSwitched { project,
  switches }` (the project's switches re-read). Two acts in `[skills]`: `tools_toggle` (default `space`, switches the
  cursor row) and `tools_project` (default `p`, next scope project); the defaults change only if the stack's clash
  tests refuse them, and the brief records the final key. One stack, `TOOLS_BROWSE`. The MCP servers view marks an
  owned row "part of `<entry>`" (T5). No probe or install status yet (M2).
- **D12 - Vendor sweep.** `htui-agent/tests/extensibility.rs` gains `the_bundle_code_names_no_tool`:
  identifier-bounded (`names_identifier`) over the production half (`production_half`) of every `.rs` under
  `crates/*/src` whose file stem is `bundle` or that sits in a `bundle/` directory, plus
  `crates/htui/src/ui/tabs/skills/tools.rs`, for the nine-word `VOCABULARY` of `the_tool_installer_names_no_tool`;
  asserts `swept > 0`. So `store/bundle/conformance.rs` (feature-gated, not `#[cfg(test)]`) takes every name from
  `bundled()`; literal pins live in `#[cfg(test)] mod tests` blocks and under `tests/`. `bundles.json` is data.
  - The stem rule also picks up the unrelated `crates/htui-orch/src/target/bundle.rs` (clean today, swept harmlessly).
  - `tree_files()` collects every `.json` under `crates/`, so `bundles.json` (under `src/`) is read by the
    `src/`-scoped sweeps `the_installer_names_no_vendor`, `the_spawn_path_names_no_billing_variable`,
    `the_auth_flow_names_no_vendor_or_method` and the forbidden-literal one: the catalogue must hold none of their
    vocabularies (it holds none in D3).
- **D13 - Migration `0056_bundle.sql`.** Next free after `0055_workspace_components.sql`. It renumbers at
  `scripts/hr collect` if a sibling lands first, and that moves T3's pins.
  ```sql
  bundle_entry  (key TEXT PRIMARY KEY CONSTRAINT chk_bundle_entry_key CHECK (key ~ '^[a-z][a-z0-9-]{0,31}$'),
                 revision INTEGER NOT NULL CONSTRAINT chk_bundle_entry_revision CHECK (revision >= 0),
                 created_at/updated_at TIMESTAMPTZ NOT NULL DEFAULT now())
  bundle_part   (entry TEXT NOT NULL REFERENCES bundle_entry(key) ON DELETE CASCADE,
                 part TEXT NOT NULL CONSTRAINT chk_bundle_part_key CHECK (part ~ '^[a-z][a-z0-9-]{0,31}$'),
                 mcp_server_id UUID NOT NULL CONSTRAINT uq_bundle_part_server UNIQUE
                     CONSTRAINT fk_bundle_part_server REFERENCES mcp_server(id) ON DELETE RESTRICT,
                 PRIMARY KEY (entry, part))
  bundle_switch (project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
                 entry TEXT NOT NULL REFERENCES bundle_entry(key) ON DELETE CASCADE,
                 part TEXT NULL, enabled BOOLEAN NOT NULL, updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                 CONSTRAINT uq_bundle_switch UNIQUE NULLS NOT DISTINCT (project_id, entry, part),
                 CONSTRAINT fk_bundle_switch_part FOREIGN KEY (entry, part)
                     REFERENCES bundle_part(entry, part) ON DELETE CASCADE)   -- MATCH SIMPLE: NULL part skips it
  ```
  - `set_updated_at` trigger on `bundle_entry`, plus table and column comments in `0054`'s header style.
  - A project delete cascades its switches. `DeleteReach` and `pg_criteria.rs`'s `TABLES` do not move (MOD-117 M2
    OQ4 precedent, claim C12).
- **D14 - M2's slot.** M2 adds, per entry, `readiness: Option<ReadinessProbe>` with `#[serde(default)]` beside
  `parts`. It adds no new part kind for status. The `BundleEntry` doc names that field as the extension point.
  Because the catalogue is compiled and strict, adding the field is M2's typed change and costs no store or migration
  change. M1 writes nothing for it.
- **Rules for every task.** TDD (tests first); crate-scoped checks only, no workspace gate in an agent; `cargo fmt`;
  `cargo clippy -p <crate> --all-features -- -D warnings` **and** featureless `cargo clippy -p <crate> -- -D warnings`
  on each crate touched; `bash scripts/gate.sh --only doc` in any task adding pub docs; integration tests need
  `--all-features` (`--features testkit` for `htui`), several filters after `--`; commit when green, never
  `--no-verify`; never the literal the `htui-agent` extensibility test forbids (memory note "zeta"); no
  `pgrep -f cargo` wait loops.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Compiled seed, strict serde, one-sentence validation | `htui-core/src/model/component_kind.rs:1020` (`bundled`); `htui-agent/src/box_probe/spec.rs:134-143`, `:206-228` | `include_str!` + `LazyLock`, parse test, refusal names the key |
| Pure plan written by both stores | `model/component_kind.rs` `merge`; `store/mem/component_kind.rs:28-34` | store executes the plan in one write |
| Narrow online-only trait | `htui-core/src/store/component_kind.rs:1-70` | `fn .. -> impl Future<Output = Result<T>> + Send`, sentences shared |
| Own conformance list + runner | `store/component_kind/conformance.rs:1-100`; runners `htui-core/tests/it/component_kind_store.rs`, `htui-store/tests/it/pg_component_kinds.rs` | `*_CASES`, boxed arms, one store per case |
| Seed at bootstrap, lock only when owed | `htui-store/src/pg/mod.rs:846-863`; `pg/component_kind.rs:220-236` | lock-free check, lock, re-read, apply |
| Mem child module over `State` | `store/mem/component_kind.rs:1-75`; `mem.rs:650-763` (`from_demo` at `:650`, its `State` literal `:651-754`, seeding call `:762`) | `self.read`/`self.write` closures |
| Owned-row refusals | Pg `pg/write.rs:8394` (update), `:8470` (delete), `set_skill_binding` `:7956` with its facts at `:8105`; Mem `mem.rs:5459`, `:5499`, `set_skill_binding` `:5991` with its facts at `:6116` | check before the write, `StoreError::Constraint(sentence)` |
| Online-only serve module | `crates/htui/src/component_kind_settings.rs:1-101` | `Failed { message: sentence }` on `Constraint` |
| Skills snapshot | `crates/htui/src/skills.rs:271-335` | read order comment, one read per event |
| Browse-only view | `crates/htui/src/ui/tabs/skills/env_presets.rs` (browse half), `mod.rs:76-182` | view enum, chips, stacks, hints through `Keys` |
| Key stack + acts | `keys/views.rs:965-978`; `keys/catalogue.rs:2019-2035`, `:3405` (`position`), `:3812` (277), `SHADOWING` `:2920-2944` | rows, `ALL`, `position`, counts, a view letter over the layout's |
| Vendor sweep | `htui-agent/tests/extensibility.rs:340-394` | identifier-bounded, production half |

## Files to Change

| Task | Files | Action |
|---|---|---|
| T1 | `htui-core/src/model/{bundle.rs,bundles.json}` (CREATE), `model/mod.rs`, `model/mcp.rs` (`tools_refusal` → `pub(crate)`); `htui-agent/tests/extensibility.rs`; `htui-agent/tests/it/tool_seed.rs` | CREATE/UPDATE |
| T2 | `htui-core/src/store/{bundle.rs,bundle/conformance.rs,mem/bundle.rs}` (CREATE), `store/mod.rs`, `store/mem.rs`; `htui-core/tests/it/{bundle_store.rs (CREATE),main.rs}` | CREATE/UPDATE |
| T3 | `htui-store/migrations/0056_bundle.sql`, `htui-store/src/pg/bundle.rs`, `htui-store/tests/it/pg_bundles.rs` (CREATE); `pg/{mod,write}.rs`, `writer.rs`, `.sqlx/query-*.json`; `tests/it/{main,migrations,connect,mcp_servers}.rs`; `htui-core/src/store/conformance.rs` (tolerance, C15) | CREATE/UPDATE |
| T4 | `htui/src/{skills,store_worker}.rs`; `SkillsSnapshot` literal sites in `htui/src/ui/tabs/skills/{attach,library,mcp}.rs` | UPDATE |
| T5 | `htui-core/src/store/mem.rs` (`from_demo` seeds), `htui/src/ui/tabs/skills/mcp.rs` (marker); tests reading the demo's server list (C16: `htui/src/skills.rs` in-module tests, `htui/tests/it/skills.rs` MCP tests); moved `htui/tests/it/snapshots/it__skills__*.snap` | UPDATE |
| T6 | `htui/src/ui/tabs/skills/tools.rs` (CREATE), `ui/tabs/skills/mod.rs`, `htui/src/keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md`, `htui/tests/it/{skills,keys}.rs`, new and moved `it__skills__*`/`it__templates__*` snapshots | CREATE/UPDATE |

**Independence (decided by file sets).** Every task compiles against the previous one (T2 needs T1's model, T3
T2's trait, T4 T3's `Writer` impl, T6 T4's snapshot). Hidden couplings: `store/mem.rs` (T2, T5); `skills/mcp.rs`
(T4 literal site, T5 marker); `htui/src/skills.rs` (T4 code, T5 moves its demo-list tests); `keys/catalogue.rs`'s
`SHADOWING` (T6, for `p`); snapshots move in T5 (demo server rows) and again in T6 (chip line); conformance
tolerance (T3) must land before demo seeding (T5), since the main Mem `CASES` factory is `MemStore::demo()`
(`htui-core/tests/it/mem_store.rs:13`); count pins `TABLES` 69 and `Pending(55)` (T3), `CATALOGUE` 277 and
`views.len()` 122 (T6). **Lane: T1 → T2 → T3 → T4 → T5 → T6, serial on one checkout**; no split is worth a worktree.

## Tasks

### Task 1: Catalogue model and data (foundation: verifier)

- **Files**: D2/D3/D12 set above (T1 row).
- **Types** (`htui_core::model::bundle`, re-exported from `model`):
  - Catalogue: `BundleCatalogue { format: u32, revision: u32, entries: BTreeMap<String, BundleEntry> }`;
    `BundleEntry { name, description, roles: Vec<BundleRole>, mandatory_reader: bool, default: BundleDefault,
    install: Option<String>, languages: Vec<String>, version: VersionRange, preset: Option<String>, expected_tools:
    Vec<String>, edit_tools: Vec<String>, excerpt: Option<ExcerptCommand>, hygiene: Hygiene, parts: Vec<BundlePart> }`
    (doc names D14's extension point); `str_enum!` `BundleRole { Reader, Excerpt, Architecture, Compressor }`,
    `BundleDefault { Coding, Off }`; `VersionRange { min: String, below: Option<String> }`; `ExcerptCommand { command,
    args }`; `Hygiene { env: Vec<(String, String)>, args: Vec<String> }`; `BundlePart { key, default: bool (serde
    default true), kind: BundlePartKind }` (D4); `PartServer { name, description, command, args, env: Vec<(String,
    String)> }` with `to_new(&self, id: McpServerId, created_by: UserId) -> NewMcpServer` and `differs(&self, row:
    &McpServer) -> bool`.
  - `pub fn bundled() -> &'static BundleCatalogue` (panics with the sentence; a unit test pins Ok); `pub fn
    parse(text) -> Result<BundleCatalogue, String>` (format probe first, MOD-117 D2); `pub fn validate(..)`.
  - Seed plan (D5): `StoredBundle { key: String, revision: u32, parts: Vec<StoredPart> }`, `StoredPart { part: String,
    server: McpServerId }`; `SeedPlan { insert_entries, raise_revisions: Vec<(String, u32)>, create: Vec<(String,
    String, PartServer)>, update: Vec<(McpServerId, PartServer)>, drop: Vec<(String, String, McpServerId)>, report:
    BundleSeedReport }`; `BundleSeedReport { added, updated, linked, blocked: Vec<BlockedPart { entry, part, server }>,
    newer }` (`Default`, `PartialEq`); `pub fn seed_plan(catalogue: &BundleCatalogue, stored: &[StoredBundle],
    servers: &[McpServer]) -> SeedPlan`.
  - Switches (D8): `BundleSwitch { project: ProjectId, entry: String, part: Option<String>, enabled: bool }`;
    `pub fn stored_switch(default: bool, desired: bool) -> Option<bool>`; `Effective { on: bool, from: StateSource }`
    with `str_enum!` `StateSource { Project, Default, Entry }`; `EffectiveEntry<'a> { key: &'a str, entry: &'a
    BundleEntry, state: Effective, parts: Vec<EffectivePart<'a>> }`, `EffectivePart<'a> { part: &'a BundlePart,
    state: Effective, switchable: bool }`; `pub fn effective<'a>(catalogue: &'a BundleCatalogue, project: ProjectId,
    coding: bool, switches: &[BundleSwitch]) -> Vec<EffectiveEntry<'a>>` (entries by key bytes, parts in file order).
- **Tests first** (in-module `#[cfg(test)] mod tests`, where literal tool names are allowed):
  - File: `the_bundled_catalogue_parses_and_validates`; `the_four_entries_pin_role_reader_flag_default_and_parts`;
    `the_reader_mcp_part_is_the_readonly_preset` (args `["mcp","--tools","readonly,-ask"]`, `preset` equals the
    `--tools` value, server `gortex`, empty allow/deny); `expected_tools_are_readonly_legacy_names_and_edit_tools_are_disjoint`;
    `every_literal_hygiene_env_is_on_the_mcp_part`.
  - Refusals, one test each naming the key: unknown field; unknown part kind; duplicate part key; two mandatory
    readers; a mandatory reader without `reader` or with default `off`; unknown language; `min >= below`; a
    placeholder outside the set; a placeholder in a part's env; an MCP part named `htui`; two parts with one server
    name; a newer `format`; a revision above `i32::MAX`.
  - `seed_plan`: `a_fresh_store_inserts_every_entry_and_creates_every_mcp_part`, `a_store_at_the_revision_plans_nothing`,
    `a_higher_revision_updates_a_changed_owned_row_only`, `a_stored_newer_revision_is_left_and_reported`,
    `a_taken_name_blocks_that_part_only`, `a_blocked_part_links_once_the_name_is_free`,
    `a_part_the_catalogue_dropped_is_unlinked_and_deleted`.
  - Switches: `a_coding_project_gets_the_reader_on_and_the_rest_off`, `a_non_coding_project_gets_everything_off`,
    `a_project_switch_beats_the_default`, `an_entry_off_turns_its_parts_off_and_a_part_off_survives_an_entry_cycle`,
    `observed_parts_follow_the_entry_and_are_not_switchable`, `stored_switch_is_a_deviation_only`.
  - `htui-agent/tests/it/tool_seed.rs`: `every_bundle_install_key_is_a_tool_seed_key`,
    `every_binary_part_probe_is_a_box_probe_tool` (`spec.json` keys). `extensibility.rs`:
    `the_bundle_code_names_no_tool` (D12; green with `model/bundle.rs` alone).
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib model::bundle
  cargo test -p htui-core --all-features --lib model::mcp
  cargo test -p htui-agent --all-features --test it tool_seed::
  cargo test -p htui-agent --all-features --test extensibility
  # clippy, featured and featureless, on htui-core
  bash scripts/gate.sh --only doc
  ```
- **Commit**: `feat(core): MOD-128 M1 T1 tools catalogue, seed plan and effective switches`.

### Task 2: `BundleStore` trait, MemStore, conformance list (foundation: verifier)

- **Files**: T2 row.
- **Trait** (`htui_core::store::bundle`, re-exported from `store`; `#[cfg(feature = "test-support")] pub mod conformance;`):
  ```rust
  pub trait BundleStore: Send + Sync {
      fn bundle_entries(&self) -> impl Future<Output = Result<Vec<StoredBundle>>> + Send;          // key byte order, parts by part key
      fn seed_bundles(&self, catalogue: &BundleCatalogue, actor: UserId)
          -> impl Future<Output = Result<BundleSeedReport>> + Send;                                  // D5, one write
      fn bundle_switches(&self, projects: &[ProjectId])
          -> impl Future<Output = Result<Vec<BundleSwitch>>> + Send;                                 // (project, entry, part NULLS FIRST) order
      fn set_bundle_switch(&self, project: ProjectId, entry: &str, part: Option<&str>, enabled: Option<bool>)
          -> impl Future<Output = Result<()>> + Send;
  }
  ```
  - `set_bundle_switch`'s order:
    - `NotFound { entity: "project" }`, then `NotFound { entity: "bundle_entry" }` for an unstored entry;
    - a part that is no linked `bundle_part` gives `Constraint(bundle_part_not_switchable(entry, part))` ("`<entry>`
      has no switchable part `<part>`");
    - then an upsert, or a delete for `None`.
  - Sentences: `bundle_part_never_deletes`, `bundle_part_never_edits`, `bundle_part_never_attaches`,
    `bundle_part_not_switchable` (D7), each pinned by a unit test of its words.
- **Mem**:
  - `State` gains `bundle_entries: BTreeMap<String, u32>`, `bundle_parts: BTreeMap<(String, String), McpServerId>`
    and `bundle_switches: BTreeMap<(ProjectId, String, Option<String>), bool>`, in every `State { .. }` literal
    (`from_demo` at `mem.rs:651-754`, and any other the compiler names).
  - `mem/bundle.rs` implements the trait, executing `seed_plan` in one `write`.
  - `State::{update_mcp_server, delete_mcp_server}` (`mem.rs:5459`, `:5499`) and `State::set_skill_binding`
    (`:6116`, for `BindingRef::McpServer`) refuse owned rows (D7) before any other change. A user row behaves as
    today.
  - `State::remove_project` (`:7197`, the removal both `State::delete_project` `:7182` and `delete_workspace`'s
    scope row `:7123` go through) drops the project's switches, and `delete_project_leaves_no_row_in_any_map`
    (`:20116`) covers the new map.
  - `MemStore::seed_bundled_bundles()` (`cfg(feature = "demo")`) is added but **not** called (T5 wires it).
- **Conformance** (`BUNDLE_CASES`, bound `S: BundleStore + WriteStore`; names read from `bundled()`, plus a test
  entry with neutral words, e.g. `fifth`/`fifth-mcp`, built in code; each case first calls the idempotent
  `seed_bundles(bundled(), user)`, so a seeded or unseeded factory passes):
  1. `a_seed_lists_every_catalogue_entry_with_its_mcp_parts_linked` (rows equal the part servers; observed parts have
     no row; no `toolbox_binding` names an owned server);
  2. `a_second_seed_writes_nothing` (empty report; owned rows' `updated_at` unmoved);
  3. `a_higher_revision_updates_owned_rows_and_a_lower_one_changes_nothing`;
  4. `a_users_server_holding_a_part_name_blocks_that_part_only` (user row untouched; delete it, seed, part links);
  5. `an_owned_server_refuses_delete_edit_and_attach` (three sentences, row unchanged, no binding; a user server
     still deletes);
  6. `a_switch_is_per_project_and_clearing_it_restores_the_default`;
  7. `a_part_switch_needs_a_linked_part_and_an_unknown_entry_is_not_found`;
  8. `switches_list_in_project_entry_part_order`; 9. `deleting_a_project_drops_its_switches`;
  10. `a_fifth_entry_needs_no_code` (bundled + test entry seeds, lists five, `effective` answers it: the PRD's
     "0 lines of `src/`" metric).
  Runner `htui-core/tests/it/bundle_store.rs`: `run_all_bundles(|| async { MemStore::demo() })`, plus a
  `bundle_case_list_is_ten` count-and-unique pin (the `component_kind_case_list_is_ten` precedent in
  `component_kind_store.rs`).
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib store::
  cargo test -p htui-core --all-features --test it -- bundle_store:: mem_store::
  cargo test -p htui-agent --all-features --test extensibility
  # clippy, featured and featureless, on htui-core
  bash scripts/gate.sh --only doc
  ```
  The `mem_store::` run proves no existing case moved: demo seeding is not yet wired.
- **Commit**: `feat(core): MOD-128 M1 T2 BundleStore on MemStore with its conformance cases`.

### Task 3: migration, PgStore, Writer, seed at connect (foundation: verifier)

- **Files**: T3 row.
- **Migration** `0056_bundle.sql` (D13, one transaction, forward-only). Its header names D-A ("no run reads these
  tables until MOD-177").
- **PgStore** (`pg/bundle.rs`, `sqlx::query!`/`query_as!`):
  - `bundle_entries`: one query with an ordered left join.
  - `seed_bundles`: the lock-free "owed?" read (D5), then `advisory_xact_lock` (the `pg/write.rs:861` helper), a
    re-read of stored and `mcp_server`, `seed_plan`, and the plan written in the same transaction. Created rows
    insert into `mcp_server` with a minted UUIDv7 and `created_by = actor`; their names cannot collide, because the
    plan saw every name under the lock.
  - `bundle_switches` uses `= ANY($1)`. `set_bundle_switch` runs T2's order with `INSERT .. ON CONFLICT ON
    CONSTRAINT uq_bundle_switch DO UPDATE` or `DELETE`. `23503` on `fk_bundle_switch_part` maps to the T2 sentence.
  - `bootstrap` (`pg/mod.rs:852`) calls `self.seed_bundles(bundled(), self.this_user)` after
    `seed_component_catalogue`. A non-empty `blocked` is logged at `info`, naming entry, part and server.
- **Owned-row refusals in `pg/write.rs`**:
  - `update_mcp_server` (`:8394`): after `NotFound`, before the CAS compare, gives `bundle_part_never_edits`.
  - `delete_mcp_server` (`:8470`): `SELECT entry FROM bundle_part WHERE mcp_server_id = $1 FOR SHARE` in the
    transaction, before the delete, gives `bundle_part_never_deletes`. A `23001` on `fk_bundle_part_server` maps to
    the same sentence.
  - `set_skill_binding` (`:7956`, before `:8105`'s facts): for `BindingRef::McpServer`, the owner gives
    `bundle_part_never_attaches`.
  - Each new query is a `.sqlx` entry (scratch-DB recipe in `docs/hr-sandbox.md` §sqlx, a migrated `htui_sqlx`, never
    the empty `htui` DB; `--all-targets --all-features`).
- **Writer** (`writer.rs`, beside `impl ComponentKindStore for Writer`): `impl BundleStore for Writer` over
  `Memory`/`Online`.
- **Tests first**:
  - `pg_bundles.rs` runs `BUNDLE_CASES` on PgStore and on `Writer::Online`, one fresh database per case (the
    `pg_component_kinds.rs` precedent). It also has:
    - `a_fresh_connect_seeds_the_catalogue_and_a_reconnect_writes_nothing`;
    - `two_first_connects_seed_once`;
    - `deleting_an_owned_server_by_sql_is_restricted` (`23001`);
    - `a_switch_naming_an_unlinked_part_is_refused_by_the_foreign_key`;
    - `a_project_delete_cascades_its_switches`.
  - `migrations.rs`: `migration_0056_creates_the_bundle_tables` (columns, the four named constraints,
    `NULLS NOT DISTINCT` refusing a second entry switch).
- **Pins that move** (claim C10): `migrations.rs` — the `TABLES` doc ("The 69 tables" `:25`, the per-migration
  list `:40-45`) and list (after `:138`) gain the three tables; the applied list and message (`:160-191`, "… and
  MOD-128 M1's 0056_bundle.sql"); `TABLES.len()` 69 → 72 (`:208-209`) and messages `:229`, `:235` ("the 69
  tables"), `:251`; `Pending(55)` `:4811`, `:4912`; `MigrationsPending(55)` `:4921`, `:4944`; their "fifty-five"
  messages `:4812`, `:4913`, `:4922`, `:4945`; `_sqlx_migrations` 55 `:5095-5097`. `connect.rs` — `Pending(55)`
  `:140`, `:241`; `pending, 55` `:155`; "fifty-five" texts `:141`, `:156-157`, `:242-243`. No other crate pins the
  count (`MigrationsPending(2)`/`(3)` in `htui/src/{qdrant_cmd,state_cmd}.rs` are synthetic).
- **Tolerance for seeded part rows** (claim C15). A bootstrapped Pg store now holds four `mcp_server` rows.
  - Every existing assertion over the **whole** `mcp_servers()` list or its length moves to a filtered list: a
    helper `user_servers(list)` drops names in `bundled()`'s parts. The complete set (fact-checked over every
    `mcp_servers()` call in the workspace):
    - `htui-core/src/store/conformance.rs:18877` (empty), `:18941` (name order), `:18998` (len 4), `:19194` (ids),
      `:19352` (empty), `:19395` (`== [kept]`), `:20726` (ids);
    - `htui-store/tests/it/mcp_servers.rs:302` (names `["local","remote"]`).
  - Unchanged, because they look a row up by id or compare a before/after count: `conformance.rs:18952`, `:19790`,
    `:19819`; `htui-mcp/tests/it/tools_toolbox.rs:241`, `:445`; `htui-orch/src/graph.rs:1973` (production lookup).
    No `.snap` in `htui-store` lists servers; `migrations.rs:10271` counts `mcp_server` on a raw `run_to(42)` schema
    (no bootstrap) and does not move. No test creates a server named `gortex`/`serena`/`graphify`/`headroom`.
- **Check**:
  ```bash
  cargo test -p htui-store --all-features --test it -- pg_bundles:: migrations:: connect:: pg_conformance:: mcp_servers:: skill_attachments::
  cargo test -p htui-core --all-features --test it -- mem_store:: bundle_store::
  (cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)   # htui_sqlx migrated per docs/hr-sandbox.md
  cargo check --workspace --all-targets --all-features
  # clippy, featured and featureless, on htui-store and htui-core
  bash scripts/gate.sh --only doc
  ```
  Read the names that ran: `migrations::` also runs its kin.
- **Commit**: `feat(store): MOD-128 M1 T3 bundle tables, PgStore and the seed at connect`.

### Task 4: worker plumbing - snapshot and the switch write

- **Files**: T4 row.
- **Types**:
  - `crates/htui/src/skills.rs` gains:
    - `BundleSnapshot { entries: Vec<StoredBundle>, switches: Vec<BundleSwitch>, projects: Vec<BundleProject> }`
      (`Default`);
    - `BundleProject { project: ProjectId, slug: String, project_type: String, coding: bool }`, in
      `scope.project_ids` order, with `coding` from `project_types()` by slug (unknown slug: `false`);
    - `SkillsSnapshot.bundles: BundleSnapshot` and `SkillsSnapshot::bundle_owner(&self, server: McpServerId) ->
      Option<(&str, &str)>` (entry, part).
  - `snapshot()` reads `bundle_entries()`, `bundle_switches(&scope.project_ids)`, `project(p)` and
    `project_types()` **before** `mcp_servers()`, and its doc names why (D11).
  - `StoreRequest::SetBundleSwitch { project: ProjectId, entry: String, part: Option<String>, enabled: Option<bool> }`
    (name `set_bundle_switch`), routed in `try_serve` to `skills::serve` beside the MCP requests.
  - `StoreReply::BundleSwitched { project: ProjectId, switches: Vec<BundleSwitch> }`, the project's switches re-read.
    A `Constraint` is `Failed { message }` bare (B-11).
  - `pub const BUNDLE_REQUEST_NAMES: [&str; 1]` beside `MCP_REQUEST_NAMES`, with its sibling of
    `request_names_match_the_name_arms`.
  - The literal `SkillsSnapshot { .. }` sites (`attach.rs:1776`, `:1898`, `:1928`, `:2003`, `library.rs:2357`,
    `:4136`, `:4319`, `mcp.rs:1513`) gain `bundles: BundleSnapshot::default()`.
- **Tests first** (`skills.rs` tests, over a demo `Backend` explicitly seeded with `seed_bundles`):
  - `the_snapshot_carries_the_entries_switches_and_project_types`;
  - `set_bundle_switch_answers_the_projects_switches`;
  - `clearing_a_switch_answers_without_it`;
  - `a_switch_on_an_unlinked_part_answers_the_store_sentence`;
  - `bundle_owner_names_the_entry_of_an_owned_server`;
  - `offline_the_switch_is_unreachable`.
- **Check**:
  ```bash
  cargo test -p htui --features testkit --lib -- skills:: store_worker:: ui::tabs::skills::
  # clippy, featured and featureless, on htui
  bash scripts/gate.sh --only doc
  ```
- **Commit**: `feat(ui): MOD-128 M1 T4 bundle snapshot and switch request`.

### Task 5: demo seeding and the part marker in MCP servers

- **Files**: T5 row.
- **Change**:
  - `MemStore::from_demo` calls `seed_bundled_bundles()` after `apply_bundled_component_catalogue()`
    (`mem.rs:762`), so the demo, the TUI harness and the conformance factories are seeded as Postgres is.
  - In the MCP servers view (`skills/mcp.rs`), an owned row's list line ends `part of <entry>` (dim), and its detail
    names the entry and "switched in Tools".
  - Delete, edit and attach on it are not sent. A notice shows the D7 sentence, built locally from the same
    `htui-core` builders, so the store and the view say the same words.
- **Tests first**:
  - `an_owned_server_is_marked_and_refuses_delete_edit_and_attach_locally` (in-module);
  - snapshot `it__skills__mcp_part_marker`.
  - Run the full `htui` insta suite. Every moved snapshot is read and accepted only when the diff is the demo's four
    part rows (or their count).
  - Re-run `mem_store::` and `bundle_store::`, and adjust only list, count or cursor-step expectations (C16). The
    demo-list readers that move, the seeded names sorting `gortex` < `graphify` < `headroom` < `serena`:
    - `htui/src/skills.rs` tests: `create_edit_delete_an_mcp_server` (`:1979`, empty after the delete) and
      `the_snapshot_lists_servers_and_their_bindings` (`:2029` "the demo holds no server", `:2046-2050` names
      `["build","docs"]`);
    - `htui/tests/it/skills.rs` (the `servers()` helper `:2286` lists all): `create_a_stdio_server_through_the_form`
      (`:2299` empty state "no MCP servers", `:2325` one row), `a_literal_secret_is_refused_inline` (`:2383`,
      `:2401`), `deleting_a_server_names_its_bindings` (`:2535` len 2, `:2540`), `mcp_servers` (`:2592`: `j` from
      `docs` now lands on `gortex`, not `wiki`), `a_landing_delete_leaves_another_servers_form_open` (`:3327`).
    - `htui-mcp` `tools_toolbox::` and `htui-orch` `graph::` only confirm (lookups by id or name, no change).
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --test it -- mem_store:: bundle_store::
  cargo test -p htui-core --all-features --lib store::
  cargo test -p htui --features testkit --test it skills::
  cargo test -p htui --features testkit --lib -- skills::   # substring: src/skills.rs tests and ui::tabs::skills::
  cargo test -p htui-mcp --all-features --test it tools_toolbox::
  cargo test -p htui-orch --all-features --lib graph::
  cargo test -p htui --features testkit --test it   # the whole it binary = the full insta run; read each .snap.new, then accept
  # clippy, featured and featureless, on htui-core and htui
  ```
- **Commit**: `feat(ui): MOD-128 M1 T5 seeded demo and the part-of marker`.

### Task 6: the Tools view and its keys

- **Files**: T6 row.
- **View** (`ui/tabs/skills/tools.rs`, `ToolsView`): mirror the browse half of `EnvPresetsView`; no form and no
  confirm.
  - List rows:
    - one per catalogue entry (key byte order): name, roles, the effective state and its source
      (`on · default for coding` / `off · switched for this project` / `off · default`), and `mandatory reader` on
      the reader;
    - beneath it, one indented row per part: key, kind (`mcp server <name>`, `daemon (observed)`,
      `binary (observed, install <key>)`) and state. A row part not linked reads `not linked: the server <name> is
      not this entry's` (D6).
  - The detail pane shows the entry's description, install key, languages, version range, preset, expected and
    edit tool counts (names on scroll), excerpt command and hygiene. For an MCP part it shows the command line and
    "part of <entry>". It names **no** probe status ("install and readiness: next milestone").
  - The chosen project is the pane's title chip: `for <slug> (<type>)`. `tools_project` cycles
    `bundles.projects`; with none, the view reads "no project in this workspace: switches are per project" and
    shows defaults only.
  - `tools_toggle` on an entry or a linked row part sends `SetBundleSwitch` with `stored_switch(default, !on)`. On
    an observed or unlinked part it shows the notice "an observed part follows its entry". `BundleSwitched`
    replaces that project's switches.
  - Every key and hint goes through `Keys` (`keys.hint`, `keys.label`), with no literal key text (guard
    `no_hardcoded_keys`).
- **mod.rs**:
  - `View::Tools`, `ALL` grows to 6, plus `next`/`prev`/`id` (`"tools"`)/`index`, `VIEWS` (`"Tools"`), and every
    `match self.view` arm (stack, captures, paste, browse_stack, on_key, key_hint, location, restore, render).
  - `on_scope_change` forwards. Replies reach the view as they reach the others.
  - The `SkillsTab` doc lists six views.
- **Keys**: `keys/catalogue.rs` — `Act::{SkillsToolsToggle, SkillsToolsProject}` rows in `[skills]`
  (`tools_toggle`, `tools_project`), `ALL` and `position` (277, 278), `assert_eq!(CATALOGUE.len(), 279)` (`:3812`),
  the `SkillsSwitchView` doc names six views, a `skills_tools_keys_are_space_and_p` test. `p` is also
  `layout.next_preset`'s default (`:2668-2674`), and `LAYOUT` is `Layer::all(Context::Layout)` (`views.rs:191`), so
  `SHADOWING` (`:2920-2944`) gains `(Act::SkillsToolsProject, Act::LayoutNextPreset)` under MOD-115 M2 D4a's
  comment ("a view's own letter wins over the layout's"), as `RunsPromote` and `PromptPrevTemplate` have. `space` is
  free in the stack (its only defaults are `workspaces.start_stop` and `choice.toggle`). `keys/views.rs` —
  `TOOLS_BROWSE` (`Layer::view(Context::SkillsLibrary, &[Act::SkillsToolsToggle, Act::SkillsToolsProject])`,
  `SKILLS_SWITCH`, `Layer::only(Common, &[Reload])`, `LIST`, `PANE_SCROLL`, `LAYOUT`, `HISTORY`, `GLOBAL`, or the
  context the clash tests accept), the all-stacks list, the stack-to-file table (`SKILLS_TAB_RS` source),
  `views.len()` 122 → 123 (`:3037`), a `resolve(TOOLS_BROWSE, ..)` line in
  `the_skills_and_requirements_stacks_resolve_as_designed`. `keys/stack.rs` — `("in Skills > Tools",
  views::TOOLS_BROWSE)` in both lists (`:408`, `:628`). `docs/htui-keys.md` — the `[skills]` block regenerated from
  the default print (`keys_file::reference_page` pins it byte for byte).
- **Tests first**:
  - in-module `tools.rs`:
    - `rows_follow_the_catalogue_with_parts_indented`;
    - `a_non_coding_project_shows_every_entry_off_by_default` (hand-built `BundleSnapshot`);
    - `toggle_sends_a_deviation_and_clears_at_the_default`;
    - `an_observed_part_does_not_toggle`;
    - `the_project_key_cycles_scope_projects`.
  - `htui/tests/it/skills.rs` (demo, harness):
    - `switching_gortex_off_for_one_project_leaves_the_other_on`, then the reopened view reads it off;
    - `a_part_switched_off_survives_an_entry_off_and_on`;
    - snapshots `it__skills__tools`, `it__skills__tools_80` and `it__skills__tools_part_off`.
  - `htui/tests/it/keys.rs`: `prev_view_goes_back_and_wraps_over_five_views` (`:493`) becomes `..._six_views`.
  - Every `it__skills__*`/`it__templates__*` snapshot whose chip line moves is read: only the chip line, or chips
    hidden by `view_chips_if_room` at 80 columns.
- **Check**:
  ```bash
  cargo test -p htui --features testkit --test it -- skills templates keys no_hardcoded_keys:: kit_chrome::
  cargo test -p htui --features testkit --lib -- keys:: ui::tabs::skills::
  cargo test -p htui --features testkit --test it   # the whole it binary = the full insta run; read each .snap.new, then accept
  # clippy, featured and featureless, on htui
  bash scripts/gate.sh --only doc
  ```
  The filters are substrings: `keys` also runs `backlog_keys::` and `keys_file::`, so read the names.
- **Commit**: `feat(ui): MOD-128 M1 T6 Tools view with entry and part switches`.

## Run shape and review

- **Lane**: `scripts/task-lane.js`, one lane, T1-T6 serial on this checkout, one implementer per task from
  `.claude/plans/mod-128-m1-bundle-entries.briefs/Tn.md`. Verifier for T1, T2 and T3 (foundation) and the fix
  round only.
- **Gate**: once after the lane, `bash scripts/gate.sh` (with the repo `.env` sourced for the Postgres DSN, memory
  "host test DSN"), plus `cargo clippy --workspace -- -D warnings`.
- **Review**: `rust-reviewer` once over `git diff <plan commit>..HEAD`, one fix round.
- **Owed on the host**: the merged-tree Postgres gate (a sibling migration renumbers `0056` and moves T3's pins).

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| Seeded rows break tests that assume an empty `mcp_server` table | High | T3 makes conformance and Pg tests filter catalogue names (C15); T5 runs the demo-reading crates (C16) |
| A part reaches a run through the generic binding | Low, High impact | D7 attach refusal on both stores; case 5 asserts no binding; no run code touched (D9) |
| Mixed-version fleet rewrites owned rows back and forth | Low | revision rule (D5 a); definitions stay compiled |
| A user's own `gortex` server | Low | D6: blocked, never adopted; case 4 |
| Snapshot churn (demo rows, sixth chip) | High | moves confined to T5 and T6; full insta run; each diff read |
| Serena/Graphify flags or languages wrong | Medium | fact-check C20-C22; unverified lists stay empty; entries default off and reach no run |
| Gortex version window too tight (`below 0.65.0`) | Medium | data only in M1; M2 reads it; a catalogue revision fixes it |
| New migration moves count pins | High | T3 lists them; renumber at collect |

## Acceptance

- [ ] T1-T6 committed. Existing tests change only in the listed pins, filters and snapshot moves.
- [ ] A fresh store (Mem demo and bootstrapped Pg) lists four entries with roles, reader flag, defaults and linked
      MCP parts. The seed is idempotent and revision-guarded.
- [ ] An owned server refuses delete, edit and attach on both stores. A user's same-named server is never adopted.
- [ ] The effective state follows `project_type.coding`. A project switch persists per project and clears at the
      default. An entry off turns its parts off.
- [ ] The Tools view lists entries and parts, switches them for a chosen project, and every key is configurable.
- [ ] No resolver, freeze, launch or prompt change (D9). The gate is green, or fails only on a named known flake.

## Verified claims

Fact-check of `48e25c5a` on `hr/MOD-128` (rustc 1.98.1, Postgres 18.7 on :5439, gortex v0.64.11, graphifyy 0.9.63
and headroom-ai 0.44.0 installed here; serena-agent 2.1.0 and graphifyy 0.9.119 read from their PyPI wheels, unpacked
only). Tree facts were read through Gortex and `git grep`. Postgres facts come from a scratch database that was
created and then dropped. Every amendment is already made in the sections above.

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `BindingKind`/`BindingRef` hold Skill, McpServer, Command, EnvPreset only | verified | `model/skill.rs:40-49` (`BindingKind`), `:88-96` (`BindingRef`) |
| C2 | `ProjectType.coding`; `Project.project_type` is the slug; `WriteStore::project_types`, `ReadStore::project` | verified | `model/hierarchy.rs:71`, `:97-121` (`ProjectType` `:99`, `coding` `:107`); `store/traits.rs:207` (`ReadStore` `:135-479`), `:1580` (`WriteStore` from `:488`) |
| C3 | `ComponentKindStore` narrow trait on Mem, Pg, `Writer` only; own `COMPONENT_KIND_CASES` | verified | trait `store/component_kind.rs:38`; impls `mem/component_kind.rs:20`, `pg/component_kind.rs:326`, `writer.rs:2661`; `conformance.rs:31` `[&str; 10]`; `UsageSpy`/`SpyStore` implement only `WriteStore` |
| C4 | `bootstrap` = `seed_if_empty` then `seed_component_catalogue`; called from `connect_with`, `connect_headless`, `apply_migrations`; read-only skips | verified | `pg/mod.rs:852-864`; callers `:274` (only when `UpToDate`), `:315`, `:422`; `connect_read_only` `:335` never calls it |
| C5 | `from_demo` applies the component catalogue at `:762`; the Mem `CASES` factory is `MemStore::demo()` | falsified→amended | `:762` and `mem_store.rs:13` hold, but `from_demo` starts at `mem.rs:650`, and its `State` literal (the only one, since `State` derives `Default`) is `:651-754`, not `:745`. The anchors were corrected |
| C6 | refusal sites; Mem `delete_project` and its every-map test | falsified→amended | Pg `:8394`, `:8470` and Mem `:5459`, `:5499` hold. `:8105`/`:6116` are the `BindingFacts` literals inside `set_skill_binding`, which starts at `:7956`/`:5991`. The removal both `delete_project` (`:7182`) and `delete_workspace`'s scope row (`:7123`) use is `State::remove_project` (`:7197`), so T2 now drops the switches there. The test at `:20116` holds |
| C7 | `check_attachment`/`check_entry_attachment`; 5 `BindingFacts {` sites | verified | `store/traits.rs:4659`, `:4719`; `command.rs:439`, `mcp.rs:1065`, `mem.rs:6116`, `htui-orch/src/graph.rs:2050`, `pg/write.rs:8105` |
| C8 | `tools_refusal` private; `is_env_name`, `looks_secret` `pub(crate)`; `new_mcp_server_refusal` pub | verified | `model/mcp.rs:349` `fn`, `:262`, `:226` `pub(crate)`, `:428` `pub fn`. `validate_mcp_name` (`:190`) refuses `htui`. `SECRET_WORDS` (`:212`) hits none of D3's env names |
| C9 | `skill_language::known()` lists 14 including rust, go, python, typescript | verified | `skill_language.rs:40`; JSON keys c, cpp, csharp, go, java, javascript, markdown, python, rust, shell, sql, toml, typescript, yaml |
| C10 | latest is `0055`; migration count pins | falsified→amended | Latest is `0055_workspace_components.sql`, so `0056` is next. Listed pins hold. Missed or off: the `TABLES` doc "The 69 tables" is at `:25` (not `~:45`); the message is at `:235` (not `:234`); `connect.rs:155` holds `pending, 55`. No other crate pins the count |
| C11 | PG 18 accepts `UNIQUE NULLS NOT DISTINCT`; `ON DELETE RESTRICT` sends `23001` | verified | scratch DB `mod128_probe` on PostgreSQL 18.7: D13's DDL ran. A NULL-part switch skips `fk_bundle_switch_part` (MATCH SIMPLE). A second NULL-part row gives `23505 uq_bundle_switch`. `ON CONFLICT ON CONSTRAINT uq_bundle_switch DO UPDATE` upserts a NULL part. An unlinked part gives `23503 fk_bundle_switch_part`. Deleting the owned server gives `23001 fk_bundle_part_server`. A project delete cascades the switches. The DB was dropped |
| C12 | a cascading project-scoped table moves neither `DeleteReach` nor `pg_criteria.rs` `TABLES` | verified | `pg_criteria.rs:3944` `[&str; 33]` lists only `DeleteReach` fields. The precedent is MOD-117 M2 plan line 77 (OQ4 `:735`). No test sweeps the schema for project FKs |
| C13 | the tool sweep's `VOCABULARY`, `names_identifier`, `production_half`, `tree_files` (.rs and .json) | verified | `extensibility.rs:76-104`, `:350-391` (`[&str; 9]` `:352`), `:396`, `:506-511`. New couplings were added to D12: the stem rule also sweeps `htui-orch/src/target/bundle.rs`, which is clean, and `bundles.json` is read by three `src/`-scoped sweeps |
| C14 | `tools.json` keys are the four; `spec.json` has them as `kind: path` | verified | `tools.json` keys gortex, graphify, headroom, serena; `spec.json` `tools.{gortex,graphify,headroom,serena}.kind == "path"`; `htui_agent::box_probe::spec::seed()` is `pub` (`spec.rs:141`) |
| C15 | every whole-list `mcp_servers()` assertion on a bootstrapped Pg or demo Mem store | falsified→amended | 20 `.mcp_servers()` hits. Seven conformance sites move, plus `mcp_servers.rs:302`. `conformance.rs:18952` (find by id), `:19790` and `:19819` (before/after counts) do not. No `htui-store` `.snap` lists servers, and no test names a server after a tool |
| C16 | which tests read the demo's server list | falsified→amended | `htui-mcp` `tools_toolbox.rs:241`, `:445` and `htui-orch` `graph.rs:1973` are id or name lookups and do not move. What does move: `htui/src/skills.rs` tests `:1979`, `:2029`, `:2046-2050`, and `htui/tests/it/skills.rs` `:2299`, `:2325`, `:2383`, `:2401`, `:2535`, `:2540`, `:2592` (the cursor step lands on `gortex`), `:3327`. T5's file set and checks were updated |
| C17 | `View` has 5 variants; `ALL`/`VIEWS`/`next`/`prev`/`id`/`index`; `wants_requests` | verified | `skills/mod.rs:78-90`, `:116-172`, `VIEWS` `:175-181`, `wants_requests` `:403-408`. The chip line is in 14 snapshots, all `it__skills__*`/`it__templates__*` |
| C18 | key pins; `space` and `p` free in the new stack | falsified→amended | The pins hold: `catalogue.rs:3812` 277, last `position` 276 `:3683`, `views.rs:3037` 122, `ENV_PRESETS_BROWSE` `:967`, `stack.rs:408`, `:628`, `keys.rs:493`, `keys_file.rs:824-834`. `space` is free. `p` is **not**: `layout.next_preset` defaults to `p` (`catalogue.rs:2668-2674`) and `LAYOUT = Layer::all(Context::Layout)` (`views.rs:191`) is in the stack. T6 now adds a `SHADOWING` entry under MOD-115 M2 D4a |
| C19 | `SkillsSnapshot {` literal sites | verified | `skills.rs:331`, `attach.rs:1776`, `:1898`, `:1928`, `:2003`, `library.rs:2357`, `:4136`, `:4319`, `mcp.rs:1513`, and no other in `crates/` |
| C20 | Gortex 0.64.11 languages; `gortex context -f json`; the readonly preset's 12 names and none of the 10 edit names | verified (data filled) | `gortex version` v0.64.11. Languages: all 14 (upstream `docs/languages.md` at tag v0.64.11, bespoke tier). `gortex context --help`: `-f markdown\|json`, and `-t/--task` is required (noted in D3). `mod-181.probes/T3-results.md:85`: the 145-name readonly list holds all 12. `:132` (full-only) holds all 10 edit names |
| C21 | `serena start-mcp-server`; dashboard-off and token-estimator flag spellings; `SERENA_HOME`; languages | falsified→amended; tool lists unverifiable→left empty | From the serena-agent 2.1.0 wheel: `cli.py:302` `start-mcp-server` (stdio default `:340`); dashboard off is `--enable-web-dashboard False` (`:357-363`, takes a value). There is **no** token-estimator flag: `token_count_estimator` is a config key that defaults to `CHAR_COUNT` (`serena_config.py:914`), so it was dropped from D3. `SERENA_HOME` is honoured (`serena_config.py:66-78`). Languages: 13, no `sql` (`solidlsp/ls_config.py`). Tool names depend on `agent_interface`, and a fresh config's is `REPL`, so both lists stay empty (Q1) |
| C22 | `graphify-mcp` stdio server; `--code-only`, `--no-label`, `--out` on its build command; languages | falsified→amended | `graphify-mcp --help` (0.9.63): stdio default. The build command is `graphify extract <path>`, with `--code-only` and `--out`. `--no-label` belongs to `cluster-only`/`label` and is silently ignored by `extract`, so it was removed. `GRAPHIFY_BACKEND=none` exists in 0.9.119 (`llm.py:3620-3644`) but is absent in 0.9.63, so `min` is 0.9.119. Languages c, cpp, csharp, go, java, javascript, python, rust, shell, sql, typescript, yaml (0.9.119 `detect.py:48-49`). 11 MCP tools, none of them an edit (0.9.119 `serve.py:3021-3166`) |
| C23 | `headroom mcp serve` stdio; `HEADROOM_OFFLINE`, `DO_NOT_TRACK`, `HEADROOM_UPDATE_CHECK=off` | verified (data filled) | `headroom --version` 0.44.0; `headroom mcp serve --help`: `--transport [stdio\|http]` default stdio. Switches: `offline.py:1-20`, `telemetry/beacon.py:68,87`, `update_check.py:54-63`. Tools: `ccr/mcp_server.py:82-85` (compress, retrieve, stats; `headroom_read` only under `HEADROOM_MCP_READ=on`) |
| C24 | `Writer` `Memory`/`Online` arms; `impl ComponentKindStore for Writer` | falsified→amended | The enum is at `writer.rs:70-75`. `:1113-1114` are `mcp_servers`'s arms. The impl is at `:2661`, not `:2632` |
| C25 | `component_kind_settings.rs` serve shape; `MCP_REQUEST_NAMES` + its test in `skills.rs` | falsified→amended | `serve` `component_kind_settings.rs:43` (`Unreachable` `:46`, `Failed` `:96`) holds. `MCP_REQUEST_NAMES` is at `skills.rs:363`, not `:310`. `request_names_match_the_name_arms` is at `skills.rs:1764` |
| C26 | no `htui-orch`/`htui-mcp` source edit | verified (by inspection; `cargo check` after T4 stays the proof) | `StoreRequest`/`StoreReply`/`SkillsSnapshot` live in `htui` only. Their exhaustive matches are `StoreRequest::name` (`store_worker.rs` ~`:2045`) and `try_serve` (`:3384`). `serve_queue` (`:3881`) and `failed_for` (`:4233`) have wildcards. No `StoreReply` routing match is outside the Skills views |
| C27 | `advisory_xact_lock` helper | verified | `pg/write.rs:862` `pub(super) async fn advisory_xact_lock(conn, key: String)` (doc `:861`) |
| E1 | `PgStore::bootstrap` at `pg/mod.rs:852`; `seed_component_catalogue` precedent | verified | `pg/mod.rs:852`; `pg/component_kind.rs:223` |
| E2 | `mcp_server_name_key` refuses a person's same-named create (D6) | verified | `0042_mcp_server.sql:20` `CONSTRAINT mcp_server_name_key UNIQUE`; `pg/write.rs:2700` maps its `23505` |
| E3 | `mcp_server` is not mirrored (D10) | verified | `cache/mod.rs:59` `MIRRORED_TABLES: [&str; 25]` has no `mcp_server`; cache has no `mcp_server` |
| E4 | `snapshot()` reads through `Writer`; the read order comment (D11) | verified | `htui/src/skills.rs:271-339`; `mcp_servers()` read at `:328` |
| E5 | every entry has a `version` (D2 makes `min` required) | falsified→amended | D3 gave no version for graphify or headroom. Each now has the version verified (0.9.119, 0.44.0), with `below` null (Q2) |
| E6 | T3's `.sqlx` check runs as written | falsified→amended | `cargo sqlx prepare --check` needs `DATABASE_URL` on a migrated DB (`docs/hr-sandbox.md:227-240`). The line now sets the `htui_sqlx` DSN and passes `-- --all-targets --all-features`. cargo-sqlx 0.9.0 is present |
| E7 | T5's checks cover the demo-list tests | falsified→amended | `--lib ui::tabs::skills::` missed the `src/skills.rs` tests; it is now `--lib -- skills::` |
| E8 | `BUNDLE_CASES` runner mirrors its precedent | amended (addition) | `component_kind_store.rs` pins `component_kind_case_list_is_ten`, so T2's runner gains `bundle_case_list_is_ten` |
| E9 | sandbox can run the Pg checks | verified | `HTUI_TEST_DATABASE_URL` is set (…@localhost:5439/postgres); cargo-nextest 0.9.151; `rust-toolchain.toml` pins 1.98.1 |
