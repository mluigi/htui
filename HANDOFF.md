# HANDOFF - Outstanding Work (htui)

> **Purpose:** Carry outstanding work between sessions so work resumes.
> `htui` is a Rust TUI that wraps coding agents (`claude`, `agy`) to run a backlog of work items
> through step graphs across projects and boxes. Product contract: `docs/REQUIREMENTS.md`
> (requirement IDs `R-<AREA>-<N>`). Standing invariants: `CONCEPTS.md`.

## How to use this file

- **Session start:** read this file first. Pick the next open item.
- **On completion:** delete the checklist line, write `docs/decisions/<prefix>/<prefix>-N.md`,
  prepend the index line to `DECISIONS.md`, update the summary table (per
  `.claude/rules/workflow-docs.md`, with its Cline copy in `.clinerules/`; this repo is the source of
  truth for its workflow skills and rules, `AGENTS.md` "Rules").
  Also refresh "Parallel runs" below: drop the closed ID and promote what it unblocked.
- Every item cites the requirement IDs it addresses (`R-NF-4`).

**Current status (2026-11-18):** **MOD-143 is done** (`docs/decisions/mod/mod-143.md`; all three milestones on
`hr/MOD-143`, to collect): a step graph node may name a child graph, and a run over an umbrella item then starts one
ordinary child run per open `parent`-link child (normal claim, own close-out, capped by `max_child_runs`), waits in
the new `waiting` run status without a per-box slot, and resumes slot-checked when every child is terminal: all done
-> the node is done, a failed child fails it. Depth 1; the `planner` item source waits for MOD-140; the editor shows
the node read-only (form: MOD-183). Migration `0052_subgraph_nodes`, cache `0015_subgraph_runs`; `CASES` 448. Owed on
the host: `scripts/hr collect MOD-143`, the merged-tree Postgres gate and a real umbrella-item run.
**Current status (2026-11-18):** **MOD-112 is done** (`docs/decisions/mod/mod-112.md`; all five milestones on
`hr/MOD-112`, to collect): agents read past their prompt across their workspace reach (`item_query`, `item_read`,
`document_read`, `requirement_query`, `requirement_read`, `transcript_read`; writes stay run-scoped; every answer
scrubbed and under 48 KiB); notes and item-run transcripts are indexed (payload schema 4) and found by `Ctrl+F`,
`--search-items` and `search_concepts`, which now searches the session's workspace; `item_create` stores a draft only
its run sees, accepted or rejected from the waiting-on-you list. Migration `0050_item_drafts`. Owed on the host:
`scripts/hr collect MOD-112`, the merged-tree Postgres gate, a real agent session and M3's transcript-volume
measurement. MOD-167 is no longer blocked; MOD-135 reuses the draft store.

**Current status (2026-11-17):** **MOD-179 is done** (`docs/decisions/mod/mod-179.md`; M1 merged on main, M2 on
`hr/MOD-179`, to collect): Settings > Boxes lists this box's code-context tools (Gortex, Serena, Graphify, Headroom)
with installed and latest versions, and `c`/`i`/`x` list, install or update, and cancel through the agent
installer's consent pane; routes are the box's own managers (brew cask, scoop bucket, mise, `uv tool`) or the
checksummed release archive, from the seed `crates/htui-agent/src/install/tool/tools.json` keyed by name. No
migration. Owed on the host: `scripts/hr collect MOD-179`, the merged-tree Postgres gate, a Windows build (manager
`JobObject` kill, archive hard-link/copy) and scoop's `bucket add` on an existing bucket. MOD-105 can reuse the
routes; MOD-128 moves to wave 1.

**Current status (2026-11-17):** **MOD-181 is done** (`docs/decisions/mod/mod-181.md`; spike, no product code):
- Claude's deny channels hold on the CLI and on the ACP adapter, both the pin and latest. Command rules are literal
  prefixes, so the search deny lists every flag spelling.
- Linux Claude has no Grep or Glob tool.
- Subagents inherit the deny.
- Edit needs no prior read while Read is in the tool list, so Read is kept and may be redirected by a hook.
- Isolation drops the user's MCP servers but not the claude.ai connectors (`--strict-mcp-config` does).
- Gortex serves an htui worktree from its cwd, and its `ask` uses an LLM only when a provider is configured.
- The agy deny channel is owed on the host. MOD-178 is no longer blocked on it.

**Current status (2026-11-18):** **MOD-43 is done** (`docs/decisions/mod/mod-43.md`; all three milestones on `hr/MOD-43`, to collect):
`O` in the Runs pane starts a run on another machine, picked from a list with each box's executor, last-seen age and
what it lacks; the run waits `queued` for that box's `htui worker` (or its TUI). A run refused for missing tags offers
the boxes that have them. The Runs pane follows remote progress by Postgres `NOTIFY` hints (about 1 s; the poll is
every 4 s) and a live step's replay follows too. Each running step and queued run shows a liveness label on the
database clock (`working`, `quiet`, `waiting on you`, `overdue`, `unknown`, `no worker`), with windows in Settings ›
Queue. Migrations `0047_box_local_target`, `0048_run_hints`, `0049_liveness_evidence`; `CASES` 417. Owed on the host:
`scripts/hr collect MOD-43` (the three migrations are already renumbered to 0047-0049 after MOD-166's 0046), the merged-tree Postgres gate, a
two-machine run and the Windows build. Filed MOD-182 (a worker-only box's checkouts).

**Current status (2026-11-17):** **ANA-39 is concluded** (`docs/decisions/ana/ana-39.md`, `docs/ANA-39.md`; merged on
main): Gortex is the one mandatory code reader in coding sessions and the default; Serena and
Graphify are optional and off by default; Headroom is a compressor, MCP route only. Search is removed and recursive
search forms denied, Read kept and steered by the prompt; a step with no ready reader parks and asks. `R-LATER-7`,
`R-NF-2` and `R-AGT-10` amended. Filed MOD-177..MOD-181; MOD-128 is no longer blocked (MOD-127 is done).

**Current status (2026-11-17):** **MOD-127 is done** (`docs/decisions/mod/mod-127.md`; M1 and M2 merged on main, M3 merged
on main too): skills, MCP servers, **commands** and **env presets** attach at five levels (global,
workspace, project, item kind, phase; most specific wins) through `toolbox_binding`; a run freezes its servers,
commands and presets at start; a phase prompt inlines commands through `{{commands}}` (in the default bodies as
`{{skills}}{{commands}}`; slash commands stay disabled in runs), presets merge into the agent's environment over the
project secrets, and the step record (trim record v 7) names each entry's level or skip reason. Secrets are names
only. The htui MCP tool `toolbox_add` adds entries unasked (`R-AGT-11`) but is offered to no session until MOD-121.
M3's migration was renumbered to `0044_command_env_preset` at collect (MOD-132 M2's `0043_run_collect` landed first);
conformance `CASES` 395, tables 64. Owed on the host: the merged-tree Postgres gate and one real Claude CLI run
with a bound server, command and preset. MOD-129 now waits on MOD-128 only.

**Current status (2026-11-17):** **MOD-132 is done** (`docs/decisions/mod/mod-132.md`; all three milestones on `hr/MOD-132`, to collect): a run
whose target is not this box prepares the target first (a `prepare · <target>` stage seeds a push-disabled clone by
bundle) and, after its last node, waits at a `collect branch` stage. Waiting shows it as a `collect` row with each
repo's state; `b` in the Runs pane (`backlog.runs.collect`) collects, asking first, by naming them, about host-executing
paths and a rewritten branch. The branch comes home by bundle under `scripts/hr collect`'s rules, then integrates by
the repo's mode. Users see no change until MOD-44 or MOD-131 implements the channel (only `local` runs). Migrations
`0043_run_collect` and `0045_run_collect_local_tip` (neither is mirrored; MOD-127 M3 took `0044`). Owed on the host: `scripts/hr collect MOD-132`, the
merged-tree Postgres gate and the Windows build.
**MOD-116 is done** (`docs/decisions/mod/mod-116.md`; merged on main): Workspaces is tab 1 with every workspace's derived state (open, background, stopping, stopped; no column),
overviews, `o` to open without stopping another, `s`/`s`/`r` to stop, force and resume (the words `htui stop` prints),
`N` to create a workspace or a project (existing git folder, git URL clone, new repo), `e`/`d`/`T` to edit, delete
and set the default target; the leave dialog lists every live workspace and `S` stops them first; the `w` switcher
is gone and Settings › Hierarchy keeps projects and repos only. No migration; conformance `CASES` 370. Owed on the
host: the merged-tree Postgres gate, the live-Qdrant suites, real use and the Windows
build (the write-up lists them). MOD-117 and MOD-118 are unblocked.
Gate notes (TOOL-17, `docs/decisions/tool/tool-17.md`): `cargo-nextest` 0.9.151 is required (host:
`~/.cargo/bin`; sandboxes: `scripts/hr build`, owed); a sandbox run on the old test layout that adds a
`tests/<name>.rs` moves it under `tests/it/` at collect (TOOL-15); many Postgres cases failing `57P03` means the dev
Postgres crashed (TOOL-18): re-run.
Phases landed on main with the item still open:
MOD-162 M1; its note says what is next.
MOD-152 (`docs/decisions/mod/mod-152.md`) is on `hr/MOD-152`, to collect.
MOD-159 (`docs/decisions/mod/mod-159.md`): M3 is on `hr/MOD-159`, to collect; `cache::the_spawned_refresher_passes_and_follows_the_scope` is a known load flake.
MOD-141 (`docs/decisions/mod/mod-141.md`): M3 is on `hr/MOD-141`, to collect. MOD-139
(`docs/decisions/mod/mod-139.md`) still owes the host Qdrant suites and Postgres gate; its migration is
`0029_divided_fanout` (MOD-97 took `0028`).
Earlier completions, MOD-159, MOD-133, MOD-125, MOD-149, MOD-122, TOOL-17, MOD-164, MOD-152, TOOL-16, TOOL-15, MOD-141, MOD-170, MOD-139, MOD-97 and MOD-163 back to the 2026-10-14
requirements audit, are in `DECISIONS.md`; the 2026-10-15 reviews are in
`docs/requirements-review-2026-10-15.md` and `docs/ui-redesign-findings-2026-10-15.md`.
Requirement edits still waiting for the maintainer: ANA-34's (`docs/ANA-34.md` §10, `R-TUI-9` final
text and others; `R-ENT-8`'s, §10.11 and, with MOD-133, §10.2 `R-ORCH-14` and §10.9 `R-ORCH-11` already applied) and ANA-40's (`R-TUI-7` and others). Open
from ANA-29: **MOD-94** behind a maintainer decision. **MOD-99** (hard-coded Sentry DSN in a public
repo) owes key rotation and a history rewrite, after the live `hr` branches merge. Owed on the host: the
Postgres gates on the merged tree (TOOL-8's included); MOD-159's `scripts/hr collect`, merged-tree Postgres gate and
live-Qdrant suites; MOD-125's MCP relay reinstall and `htui claude emit --force` on
each box, with its live probes (`cli_live` 12-13, `isolation_live` `reopen`); the Windows runs (TOOL-17's `gate.ps1` test step and `-SelfTest`, TOOL-14's `gate.ps1
-SelfTest`, TOOL-8's `claude -p "/gate fmt"` and `.ps1` commands, TOOL-9's `.ps1` gate files);
TOOL-8's `dev-health` docker path against the real `htui-postgres` (`docs/htui-dev.md`); MOD-93's live
install and `tsc` on the mod; TOOL-10's real `scripts/hr up` and Docker bats case; MOD-97's live `cli_live` case 11 (an inherited key, `apiKeySource` stays `none`) and Windows build of its
`remove_case_variants`; MOD-122's, MOD-141's, MOD-147's, MOD-149's, MOD-152's, MOD-162's and MOD-164's merged-tree Postgres gate and live-Qdrant suites (MOD-122's also
its Windows build and real-keyring smoke), with
MOD-162's bench live wiring test and its two reference runs (`docs/benchmarks/mod-162-m1-2026-11-11.md`);
MOD-152's, MOD-158's, MOD-160's and MOD-163's live-Qdrant suites (`qdrant_live`, `qdrant_worker`,
`state_cli_pg`'s index case, MOD-160's
`concepts_worker` mismatch case; the sandbox Qdrant times out creating collections), `claude_plugin`'s TypeScript check (failed in the MOD-152 sandbox on
`claude` CLI type drift, in a plugin MOD-152 does not touch), MOD-158's bats `3h2` and a real
`htui provision` with a key; MOD-160's `gate.ps1` run and a real TUI launch against a down or keyless Qdrant; ANA-30's checks of
which credit the $100 is (Console) and of stored ACP `session_info_update` titles (`docs/ANA-30.md` §8
calls 2, 6).
MOD-132 (done 2026-11-17, on `hr/MOD-132`, to collect) adds `0043_run_collect` and `0045_run_collect_local_tip` (neither mirrored), store conformance `CASES` 382 and `htui-orch` `CASES` 288 on its branch, key catalogue 258. Live coordinates after MOD-125, MOD-122, MOD-149, MOD-150, MOD-164 and MOD-152 (2026-11-14), MOD-133 M1, MOD-130 M1, MOD-130 M2 and MOD-133 M2 (merged on main 2026-11-15), MOD-130 done (2026-11-15, `docs/decisions/mod/mod-130.md`; M3 and M4 on `hr/MOD-130`, no migration; `RunSummary` carries `target_id`, `target_name`, `target_source`; store conformance `CASES` 359 on the branch), and MOD-159 (done 2026-11-15, `docs/decisions/mod/mod-159.md`; M1 and M2 on main, M3 on `hr/MOD-159`): migrations run through `0040_execution_targets` (MOD-130 M1: `target` with the seeded local row, `box.kind`/`parent_box_id`, `target_id` on project/step_graph/item/run, `run.target_source`; mirrored by cache `0014_execution_targets`; `0037`/cache `0013` on its branch; `TABLES` 60, mirrored tables 25, store conformance `CASES` 354 after MOD-130 M2 and MOD-133 M2 and M3 (354 on `hr/MOD-133`, 349 on main until it is collected), none with a migration), before it `0039_integration` (MOD-133 M1: `integration`, one record per (run, repo), and nullable `repo.integrate`; mirrored by cache `0013_integration`), before it `0038_indexer_lease` (MOD-159 M1: `indexer_lease`, one lease row per Qdrant collection,
`pass_requested_at` written since M3; not mirrored; `0036` on its branch; collections `htui_ws_<uuid>` per workspace and
`htui_global`; the API MOD-112 (4), MOD-161 and MOD-167 plug into is `IndexerLeaseStore` (take, renew, release,
`request_indexer_pass`, `claim_indexer_pass`), `take_or_request_pass` → `LeaseTurn::{Ours, Requested, Held}`,
`IndexChangesStore` and `Indexer::sync`/`sync_changes`, run by the index job in `htui/src/concepts.rs`; see
`docs/decisions/mod/mod-159.md`), before it the index-only
`0037_stopped_run_index` (MOD-125 M4: `idx_run_stopped_box`, serves `pending_resumes`; not mirrored; `0036` on its branch), before it `0036_activity_event` (MOD-122 M3:
`activity_event`, deferred constraint triggers on `run`/`run_step`/`item`/`step_permission`, one event per transition per
transaction, unique `(txid, kind, subject)`; not mirrored; `0034` on its branch), before it `0035_requirement_keys` (MOD-149: stored `requirement.key`, `refines_id`, `child_number`,
nullable `number`, `requirement_child_counter`; mirrored by cache `0012_requirement_keys`), before it `0034_item_artifact_link` (MOD-150 M3:
`item_artifact_link`, item → document version, `to_attachment_id` without its FK until MOD-114 (3); mirrored by cache `0011`), before it `0033_memory_capture` (MOD-164: `memory_entry` `source`, run provenance, `evidence`, usage counters,
a counter-blind `updated_at` trigger; `chk_run_step_stage` widened to -4 `capture`; no new table; not mirrored), before it `0032_worker_log` (MOD-122 M2: `worker_log`, per-box
worker log lines, `ON DELETE CASCADE` from `box`; not mirrored), before it `0031_command_log` (MOD-152: `command_log`, one
scrubbed, capped log per `command_run` row, `ON DELETE CASCADE`; not mirrored), before it `0030_link_kinds` (MOD-150 M1: `item_link`
kinds `parent`/`duplicates`/`implements`, `uq_item_link_one_parent`/`_one_canonical`; no new table; not mirrored), before it
`0029_divided_fanout` (MOD-139: `run_step` role, parent and node key, `run_plan`; mirrored by cache `0010`), before it
`0028_seed_api_billing_env` (MOD-97: data-only, adds `settings.api_billing_env` to seeded `claude`/`claude-cli` rows; not mirrored), before it
`0027_trim_record_v5` (MOD-163 M2: comment-only, `run_step.trim_record` v 5; not mirrored), before it
`0026_workspace_scope` (MOD-147 M1: `project.owner_workspace_id`, the scope-row CHECKs, `document.project_id` with
nullable `item_id`, `workspace_box_path.folder_path`; no new table; mirrored by cache `0009_workspace_scope`), before it
`0025_run_step_branch` (MOD-138 M2: `run_step.branch`, the recorded `if` decision; no new table; mirrored by cache
`0008_run_step_branch`), before it `0024_item_status` (MOD-144: three-value `item.status`, `uq_run_item_live`; no new table), before it
`0023_default_edges_repair` (MOD-138 M1: re-derives default edges once; no table, not mirrored), before it `0022_memory`
(MOD-163 M1: `memory_entry`, `memory_entry_revision`; not mirrored), before it `0021_project_type` (MOD-146:
`project_type`, `project.type`), `0020_step_graph_v2` (MOD-137: `step_graph_edge`, `phase_part`, owner scope,
`revision`) and `0019_stop_runs` (MOD-125 M1: `stopped` status, `run.workspace_id`, `queue_entry.workspace_id`,
`workspace_stop`), so **the next migration is `0046`** (`0041`, `0042` and `0044` are MOD-127's `toolbox_binding`, `mcp_server`, `command_env_preset`; `0043` and `0045` are MOD-132's `run_collect`, `run_collect_local_tip`) (the concepts payload schema is 3 since MOD-147 M4; a payload change bumps it) (cache: through `0014_execution_targets`, next `0015`;
`0006_run_workspace` mirrors `run.workspace_id`). Cache `schema_version` is `PgStore::schema_version()`, the highest
migration number, so any new migration forces one mirror rebuild per box. Numbers collide when branches run in parallel:
MOD-146's and MOD-163's both landed as `0020` and were renumbered `0021` and `0022` at their merges, and MOD-144's `0023` became `0024` behind MOD-138's (as MOD-11's and
MOD-70's were before), so a branch adding a migration renumbers at merge time and repins
`htui-store/tests/migrations.rs`. MOD-163's `0026_trim_record_v5` became `0027` behind MOD-147's `0026_workspace_scope` at this merge, and MOD-127's `0043_command_env_preset` became `0044` behind MOD-132's `0043_run_collect` (its trim-record comment keeps "written before 0043"), and MOD-132 M3's `0044_run_collect_local_tip` became `0045` behind MOD-127's `0044_command_env_preset`. `0027`'s column
comment keeps its own bytes ("written before 0026") and `MOD163_M2_COLUMN_COMMENTS` pins them (`8d69db61`); an applied
migration's SQL is never edited to follow a rename. MOD-143 added `0052_subgraph_nodes` (cache
`0015_subgraph_runs`; renumbers at collect behind anything merged first); MOD-171 still owes one. Pins: store conformance `CASES` 448 on `hr/MOD-143` (`htui-core/tests/mem_store.rs`, `htui-store/tests/pg_conformance.rs`), `READ_CASES` 15,
`ACTIVITY_CASES` 12 (`htui-core/src/store/conformance.rs`, MOD-122 M3), `INDEXER_LEASE_CASES` 15 (MOD-159; 10 on main until M3 is collected), `INDEX_CHANGES_CASES` 7 (MOD-159 M2), `htui-orch` `CASES` 265
(`htui-orch/tests/fake_conformance.rs`); Postgres tables 64
(`htui-store/tests/migrations.rs` `TABLES`).
---

## Parallel runs (2026-11-18)

The next ten items by `next-item.sh` ranking, then what each wave unlocks, by dependencies only (file and
migration overlap is not checked; trigger-gated and "wanted later" items are left out). One item per line:
`ID: suggested implementer model`, as the value for `--model implementer=<model>` (`opus` is the inherited
default; `sonnet` for the bounded, mostly-UI items, to measure its quality). A later wave starts once the
items it follows are done.

**Wave 1 (together)**

- MOD-166: opus
- MOD-135: sonnet
- MOD-44: opus
- MOD-117: sonnet
- MOD-118: sonnet
- MOD-128: sonnet
- MOD-145: opus
- MOD-167: opus
- MOD-162: opus
- MOD-47: opus

**Wave 2**

- MOD-131: opus
- MOD-136: opus
- MOD-154: sonnet
- MOD-161: sonnet
- MOD-8: sonnet

**Wave 3**

- MOD-155: opus
- MOD-129: opus
- MOD-177: opus
- MOD-178: opus
- MOD-180: opus

---

## Open items

### Analyses


- [ ] **ANA-25 - Learn per-model weights from htui's own judge verdicts** (from ANA-21; ANA-21 is
  done, `docs/decisions/ana/ana-21.md`). `R-AGT-8`, `R-ORCH-7`, `R-ID-6`.
  ANA-21 deferred learned weights behind a volume trigger but the maintainer asked for it to be
  tracked rather than remembered. **Trigger: do not start until MOD-36 is done and a project holds
  on the order of 100 judged cross-model groups.** MOD-11 is done (`docs/decisions/mod/mod-11.md`):
  production judges now resolve on agent-written `judge` documents, so verdicts accumulate. The data is already recorded —
  candidate `run_step` rows carry `agent_id`, `model`, `selected` and `verify_outcome`, and the
  judge row (`fanout_index = -1`) carries its own `agent_id`/`model` — so no new logging is needed.
  Fit a Bayesian Bradley-Terry model with a Plackett-Luce top-1 likelihood per verdict, taking
  ANA-21's tier as the prior and a same-family-as-judge covariate, since the documented self- and
  same-family preference (+10 to +25 points self, +3.4 to +8.4 same family) is as large as the
  signal being measured. Show the fit read-only beside the manual weights before anything is applied
  automatically. The fit is deterministic arithmetic over rows, so it is allowed under `R-ID-6`.
  Judge choice itself is out of scope: ANA-21 §2.2 established the judge is never asked of the
  selector, and MOD-36 owns the judge-identity hardening.
  **Requirements review note (2026-10-15):** best-of-N fan-out is now the later-tier compete mode
  (`R-LATER-13`; `R-ORCH-7` means divided work), so this analysis and MOD-36 are later tier too.
- [ ] **ANA-31 - Can `agy` run with its own skills and context disabled** (from the 2026-10-14
  requirements audit). `R-ID-5`, `R-AGT-5`. Isolation is wired only for Claude: the ACP `claudeCode`
  meta (`crates/htui-agent/src/acp/mod.rs:1116`) and the `claude-cli` flags (`cli/mod.rs:258-272`,
  MOD-91, MOD-96). `agy` ignores the meta (doc at `acp/mod.rs:1110`), so its own skills and context
  files are never disabled, and a registry row's `settings.user_extensions` turns isolation off for
  any agent. Establish what `agy` (and an ACP agent in general) offers to disable its own instruction
  files, whether it can be expressed as row data (`R-AGT-5`), and whether `user_extensions` needs a
  guard or an `R-ID-5` amendment. **Requirements review note (2026-10-15):** `R-ID-5` now allows a
  row to opt out of isolation, provided Settings shows it (MOD-109 builds that part). What is left
  here is how `agy` is isolated.
  **MOD-181 input (2026-11-17, `docs/decisions/mod/mod-181.md`):** agy 1.5.10's ACP server takes per-session
  settings through the global flag (`agy --settings '<json>' acp`; JSON validated up front, rule strings not) or a
  settings file at `~/.gemini/<app-data-dir>/[<cli_dir_name>/]settings.json` (unvalidated; `--app-data-dir` must be
  relative). Whether either reaches a session is unproven: agy was not logged in in the sandbox.
- [ ] **ANA-32 - Measure warm start against the one-second budget** (from the 2026-10-14
  requirements audit). `R-STO-6`, `R-NF-3`. `R-STO-6` sets "under one second with a warm cache and a
  reachable Postgres on the reference workstation"; MOD-6 (`docs/decisions/mod/mod-6.md:127`) said to
  measure it and ANA-10 §12 criterion 13 keeps it as a recorded figure, but no figure, benchmark or
  item exists. Define the measurement (process start to first interactive frame, cache refresh
  excluded), record it on the reference workstation, and say whether a regression check belongs in
  the gate. **Requirements review note (2026-10-15):** `R-STO-6` now reads "first interactive frame
  from a warm cache under one second, with the Postgres connect allowed to finish later", and
  `R-NF-3` gains a key-press-to-screen bound (on the order of 50 ms under load) that this
  measurement sets.
- [ ] **ANA-41 - Project workflows** (from the UI redesign review, `docs/ui-redesign-findings-2026-10-15.md` §8). `R-ORCH-1`,
  `R-ORCH-14`, `R-ORCH-6`, `R-ID-6`. A workflow that drives a **whole project's implementation**,
  coordinating its items automatically (which to start, in what order, when to stop), above the
  per-item workflows of ANA-40. Settle how it relates to the project and workspace coordinators
  (ANA-34), auto mode's queue (`R-ORCH-6`), ANA-33's planned graphs (concluded, `docs/ANA-33.md` §7.6, §7.9,
  `docs/decisions/ana/ana-33.md`), and `R-ID-6`'s line between item
  work and bookkeeping. Wanted later, by maintainer decision. Not blocked: ANA-34 is concluded
  (`docs/decisions/ana/ana-34.md`) and hands this item which work to start next and landing several
  projects' work together (`docs/ANA-34.md` §7.1, §7.7); ANA-40 is concluded too (`docs/decisions/ana/ana-40.md`).

### Next features
- [ ] **MOD-27 - Swarm RunKind & task MCP Tool (from ANA-13).** Add `RunKind::Swarm` to `htui-orch`, implement `spawn_subagent` MCP tool with JSON schema validation and isolated worktrees. `htui-orch`, its `Isolator` seam and `run_worker.rs` exist since MOD-4 (done, `docs/decisions/mod/mod-4.md`); the MCP half needs MOD-11.
  The named personas a `handoff` targets exist since MOD-26 (done, `docs/decisions/mod/mod-26.md`):
  `persona` registry rows, bound per phase, frozen into the run snapshot by name.
  **ANA-27 note (2026-10-01, `docs/ANA-27.md` §5.1 T6-T7):** settle in the PRD, from OpenRig's queue
  and workflow runtime: (1) **The swarm baton is a typed exit.** An agent yields with one exit from
  a closed set the step declares (`handoff` to a named persona, `done`, `blocked` on an item,
  `failed`), validated by code. The orchestrator closes the step and creates the next step row in
  one transaction, and a per-run hop cap stops cycles. The agent proposes, the code records
  (`R-ID-6`, ANA-2 invariant 3). Each yield starts a new step with its own fresh session fed by
  documents (`R-PRM-1`). This overrides ANA-13 §3.3's "the orchestrator maintains a single shared
  context window" (`docs/ANA-13.md:59`), and the PRD must settle that conflict explicitly. (2)
  **`spawn_subagent` has a consult mode.** A read-only child, with no tree and no output document,
  returns its answer as the tool result. It is still its own `run_step` with `parent_step_id`,
  recorded and replayable (`R-HIS-1`, `R-HIS-2`), and draws on its own agent's quota (`R-AGT-7`).
  This is htui's form of OpenRig's `rig send`, without a bus (ANA-13 §3.3). (3) Open for the PRD:
  depth and breadth limits against `max_agents_per_run`; how a child fits `UNIQUE (run_id, position,
  attempt, fanout_index)`; crash recovery of a child under ANA-2 §4.9; and whether graph steps deny
  the harness's own subagent tool, whose sessions htui never sees. Cites `R-MCP-2`, which already
  lists the tool. **Requirements review note (2026-10-15):** `R-ORCH-7` now means divided work
  (a planner, parallel parts, an integrate step), which overlaps the swarm. ANA-33 settles whether
  this item is subsumed, narrowed or kept; do not start before its verdict.
  **Amended by ANA-33 (2026-10-18, `docs/ANA-33.md` §7.12, `docs/decisions/ana/ana-33.md`):** narrowed to
  **consult-mode `spawn_subagent`**: a read-only child (`role = 'consult'` with `parent_step_id`) whose session
  the MCP host asks the engine to run, which needs the first tool-to-engine channel (the item's real work), counted
  in `max_agents_per_run`; once it lands, graph steps deny the harness's own subagent tool. `RunKind::Swarm` is
  dropped and ANA-13 §3.3 superseded: the typed exits and hop cap above become a `successors` plan and
  `max_plan_revisions` (MOD-140), and a tree-writing `spawn_subagent` is a part (MOD-139). MOD-139 is done
  (`docs/decisions/mod/mod-139.md`): parts, `role`/`parent_step_id` and integrate exist; `role = 'consult'` is
  reserved in `0029`'s CHECK.
  ANA-36 §7.2 adds design input: consult as a blocking tool result, capped on depth, concurrency and
  budget. Per its §8 Q8 the consult reuses the one tool-to-engine channel MOD-75 builds.
- [ ] **MOD-16 - Windows runtime verification of the agent driver** (from MOD-2). `R-AGT-1`,
  `R-NF-3`, `R-HIS-1`. **This is now the only Windows check** (TOOL-3 decided 2026-09-28,
  `docs/decisions/tool/tool-3.md`): the maintainer accepted that
  `cargo clippy --target x86_64-pc-windows-msvc` cannot run on this box, so this item carries the
  runtime half *and* the compile-level branch coverage that was lost. The line was green when
  MOD-2 wrote this entry and had caught two defects a Linux build cannot see (`c4d65ba`); it is
  green for neither crate now, `ring`'s build script being the blocker on a path that predates
  MOD-20. Every Windows-only path MOD-2 and MOD-20 wrote was never ran. Beyond the four runtime
  facts below, this item also inherits the branch coverage `ring` took away — see TOOL-3's "What
  MOD-16 inherits". The four runtime facts are:
  the job object's kill-on-close guarantee leaves no `node`/`claude` process behind (`docs/ANA-4.md`
  §11 criterion 11's Windows half); `CreateProcess` refuses a `.cmd` shim, so `${claude}` resolving
  to one must fail with a message naming the shim rather than a bare `os error 193`;
  `CREATE_NO_WINDOW` actually suppresses the console; and milestone 4's `[H-1]` buffer sealing
  behaves under Windows rename semantics, where a sealed file held open by another process makes
  the rename fail rather than silently succeed (`seal_orphaned` must warn and carry on, and
  `seal_one`'s numbered fallback must not lose a tail). Also run the Postgres suites there: the
  cache is SQLite on a different filesystem, and `append_pending`'s `OpenOptions::append` and the
  `.jsonl.open` sealing have never met a Windows file lock. Needs a Windows box with `node` and
  `claude-agent-acp` installed. Not blocked, and **MOD-2 is now done across all
  nine milestones** (`docs/decisions/mod/mod-2.md`), so the full Windows surface is here rather than
  accumulating. Milestone 9 added one more runtime fact to the list: `htui_agent::excerpt::FsRepoReader`
  is the **first `htui-agent` code that traverses arbitrary repositories**, and its guarantees are
  `symlink_metadata` per component, `.git` pruned as a path component at any depth, and a scan cap
  counting every entry — none of which has met an NTFS junction, a reparse point or a case-insensitive
  path. Paths are repo-relative by contract (ANA-5 §4.2 rule 5) and the digest LF-normalises before
  any byte is counted (criterion 6), which is the Windows hazard that would otherwise change a
  `prompt_digest` between boxes. Criterion 11's CLI half also holds on **Linux only**.
  **MOD-11 added the MCP host's Windows half** (`docs/decisions/mod/mod-11.md`): the named-pipe
  listener (`\\.\pipe\htui-mcp-<uuid>`, first instance, remote clients refused), the relay's
  1 s drain in place of a half-close, and a failed `connect` replacing its pipe instance. It
  type-checks for `x86_64-pc-windows-gnu` and has never run; a Windows box should run
  `crates/htui/tests/mcp_stdio.rs`'s cases by hand.
  **MOD-20 added a second body of Windows-only code** (`docs/decisions/mod/mod-20.md`), and it is
  the first that could not be lint-checked from Linux at all (**TOOL-3**), so it was reviewed by eye
  only. The runtime facts it defers here, by name: that `Layout::promote`'s three-attempt
  `PermissionDenied` backoff actually clears a Defender lock on a freshly written `.exe`; long-path
  behaviour past 260 characters under `<install root>\<id>\<version>\`; that `create_link`'s
  Windows fallback (a small file naming the target, since a real symlink needs a privilege an
  ordinary user lacks) is never mistaken for the adapter; `fs4::available_space` on a junction;
  `reqwest`'s `system-proxy` reading the OS proxy configuration; and whether a partial
  `.staging/` entry can be removed while its file handle is open, which `fetch.rs`'s abandon path
  was restructured for but which no Linux test can distinguish.
  **MOD-21 added a third body of Windows-only code** (`docs/decisions/mod/mod-21.md`), unlinted for
  the same TOOL-3 reason and reviewed by eye. The runtime facts it defers here, by name: whether any
  Windows opener honours `BROWSER` at all and whether `cmd.exe /c exit 0` is a value it accepts —
  the neutraliser works only on an opener that *word-splits* the variable, and one that treats it as
  a single path falls through to exactly the stdout hijack the policy exists to stop, which was
  observed live on Linux; that `powershell.exe -NoProfile -NonInteractive -Command "Start-Process
  -FilePath $env:HTUI_OPEN_URL"` reaches the default browser under `CREATE_NO_WINDOW`
  (`ShellExecuteW` is unsafe FFI the workspace forbids, which is why the URL travels in the child's
  environment); and that the job object reaps the auth child **with its loopback listener** — MOD-2
  §11 criterion 11, now with a socket and a child that lives for minutes rather than seconds.
  **MOD-4 handed over two more** (`docs/decisions/mod/mod-4.md`). **R-10**: a SIGKILLed orchestrator's
  agent survives, because the child leads its own process group and `ChildGuard::drop` cannot run in
  a killed process; signalling a stale pid needs `unsafe` or a dependency, so the design (a pid in
  `session_started` plus a signal on adoption, or a death signal, with the reused-pid hazard stated)
  is this item's. **R-45**: `htui` now links `gix`, `process-wrap` and `walkdir` through `htui-orch`.
  MOD-4 also made the `git` CLI (≥ 2.33.0) a runtime dependency of the `worktree` mode and of
  reconciliation, and none of those `git` calls has run on Windows.
  **MOD-7 milestone 1 added a fourth body** (`.claude/plans/mod-7-box-identity-probe.blueprint.md`
  §11; MOD-7 is done, `docs/decisions/mod/mod-7.md`), unlinted for the TOOL-3 reason and reviewed
  by eye: the `MachineGuid` fingerprint reader
  (`htui-store/src/identity.rs`, `windows-registry`); `sysinfo`'s OS, CPU and RAM facts; the GPU
  scan through an absolute-path `powershell.exe` CIM query (`htui-agent/src/box_probe/hardware.rs`);
  and two box-probe behaviours only a Windows box shows — the seed's `bash` resolving to the WSL
  launcher `%SystemRoot%\System32\bash.exe`, which boots the WSL VM and records the distro's bash
  (documented, turned off by `{"tools":{"bash":{"disabled":true}}}` in `box_probe_spec`; a code fix
  that names no tool is this item's call), and the Microsoft Store `python3` stub, which the probe now
  skips by trying each name until one prints a version (verify it holds).
  **MOD-22 and MOD-41 added two more** (`docs/decisions/mod/mod-22.md`, `docs/decisions/mod/mod-41.md`):
  whether MOD-22's loopback paste-back completes a login from a Windows box, and whether
  `htui worker`'s Windows stop path (Ctrl-Break, closing the console, a system shutdown;
  `docs/htui-worker.md`) cancels its walks and gives their leases back as it does on SIGTERM.
  **ANA-27 note on R-10 (2026-10-01, `docs/ANA-27.md` §5.1 T10):** if R-10 picks the pid-and-signal
  design, record the agent child's pid **and its start time** in `session_started`, and signal on
  adoption only when both still match. A reused pid then fails the match instead of receiving the
  signal. This does not remove the need for `unsafe` or a dependency to send the signal, and the
  death-signal alternative avoids the reused-pid hazard entirely. OpenRig treats pid plus start time
  as a process's identity in the same way (an argv token match, then a lineage fingerprint including
  `lstart` compared across two `ps` observations).
  **MOD-68 added one more** (`docs/decisions/mod/mod-68.md`, OQ-1): the `rten` embedder was checked
  only by a cross `cargo check` for Windows and macOS. Run `htui --index-items` (or a Ctrl+F search)
  there once with an empty `<cache>/htui/model`, so that the pinned fetch, the locked `.part`, the
  rename onto a file another process may hold open, and the golden tests
  (`cargo test -p htui-store --features local-embed --lib embed -- --ignored`) run on that platform.
  **MOD-71 and MOD-74 added the mouse** (`docs/decisions/mod/mod-71.md`, `docs/decisions/mod/mod-74.md`).
  Exercise capture in the Runs flow view (`v`) on Windows Terminal and on the legacy console: a click,
  a drag pan and a wheel zoom, then an `$EDITOR` handoff before the flow view was ever opened (MOD-71
  review H1's path). `cargo check` the `#[cfg(windows)]` half of `EnableButtonMouseCapture`
  (`crates/htui/src/terminal.rs`, MOD-74 D5), which no Linux build compiles.
  **From MOD-55 (review L1, `docs/decisions/mod/mod-55.md`):** `edit_help::holds_mask` compares `[REDACTED]` counts
  in the sent body and the proposal. MOD-10 is done (`docs/decisions/mod/mod-10.md`), but a help turn still scrubs with
  an empty `env` (pattern rules only). Once help turns mask a project's resolved values, the help runtime should
  report how many masks it applied, so a body's literal `[REDACTED]` cannot hide a masked value from the double-accept.
  **MOD-57 M1 added the in-pane editor's Windows half** (`docs/htui-editor.md`, Windows): ConPTY
  through `portable-pty` (`cmd /S /C` with the temp directory as the working directory); `Ctrl+\`
  arrives as `ctrl-\` there, so only a physical `Ctrl+4` reaches `editor.focus`; the kill is
  `TerminateProcess` (no process-group kill); `ClosePseudoConsole` runs on its own thread; and a
  forwarded `Ctrl+C` must reach the editor without ending htui.
  **ANA-29 note (2026-10-08, `docs/ANA-29.md` §8):** once they land, run on Windows MOD-91's
  isolation flags against a subscription login, MOD-92's `--json` verbs (landed; keyring DSN, exit codes, `docs/htui-cli.md`),
  and MOD-93's `htui claude emit` with a `claude plugin marketplace add` of the emitted directory,
  with the mod reaching `htui.exe` through `$.process.run`. Mods themselves are documented with
  PowerShell setup and `;` path lists, but native Windows behaviour is unconfirmed. MOD-57 is done
  (`docs/decisions/mod/mod-57.md`); its M2 adds to this check: other tabs working while the ConPTY editor
  waits, and the quit and abort questions killing it.

- [ ] **MOD-44 - Container execution environment** (from ANA-16, §8 item 5). `R-BOX-1..3`,
  `R-AGT-5`, `R-AGT-6`, `R-AGT-9`, `R-SEC-2`, `R-MCP-1`, `R-NF-1`, `R-NF-2`. A child `box` of kind
  `container` with its own id and hostname; probe, install and auth inside the image; one container
  per session as host UID/GID; trees bind-mounted at identical paths; a launch decorator under
  `TransportBuilder` (`docker exec -i`), adapters unchanged; kill-tree is container removal; agent
  credentials on a named volume; the container never holds the DSN. Linux and macOS first (Windows
  via MOD-16). The `R-NF-2` amendment (`dockerd` opt-in per target) was accepted on ANA-42 §8 Q4
  (2026-11-14) and was written by MOD-130 (done, `docs/decisions/mod/mod-130.md`). The MOD-7 dependency is met (done, `docs/decisions/mod/mod-7.md`: id-keyed
  registration, the box probe, capability tags); survives TUI exit through `htui worker` (MOD-41, done: `docs/decisions/mod/mod-41.md`).
  A child box's hostname never moves a digest, and the project's hostname switch covers it by
  construction (MOD-33 D275, `docs/decisions/mod/mod-33.md`).
  **MOD-11 note (2026-10-04, `docs/decisions/mod/mod-11.md`):** `R-MCP-1`'s server is a stdio
  `htui mcp` relay the agent starts, with `HTUI_MCP_ADDR` and `HTUI_MCP_TOKEN`. It connects to the
  hosting htui process's local channel: a Unix socket in a `0700` directory, or a named pipe on
  Windows. That channel is the seam a container bridges (`docs/htui-mcp.md`, "The socket" and
  "`htui mcp`: the relay"). Today the relay command is `/proc/<host pid>/exe` on Linux, which an
  agent in a container that does not share the host's `/proc` cannot start, and the socket must be
  bind-mounted into the container. A container launch needs a relay binary inside the image and the
  socket directory mounted, or a relay over the `docker exec -i` stream (PRD OQ-1).
  **From MOD-130 M3 (2026-11-15, maintainer Q2; plan `.claude/plans/mod-130-m3-queue-keys-on-the-driver.plan.md` P8):**
  enqueue and claim already check tags on the run's target box, but the pre-enqueue tag filters (`ready_items`,
  `missing_tags`, `missing_tags_of`, the Backlog's missing-tags hint) and the walk's own reads of
  `EngineParts.box_id` (the `agent_boxes` read at selection, paths, agent rows and command records) still read this box.
  Switch them to the resolved target box when a container run can start. Lease, adoption and resume stay on the driver.
  **From MOD-132 (2026-11-17, PRD D3, D6; `docs/decisions/mod/mod-132.md`):** a driven run prepares and collects
  through the `TargetOps` seam (`crates/htui-orch/src/target/ops.rs`; `ChannelTargets` over a `TargetChannel`,
  `crates/htui-agent/src/target_channel.rs`). This item implements `TargetChannel` for `docker exec -i`, makes each
  step's worktree inside the clone prepare registers as the container box's checkout (`repo_box_path`; until then a
  driven run's agent steps work on this box, D6), widens `RUNNABLE_KINDS` to `docker` and passes `targets: Some(..)`
  in production. The project setting `collect_confirm_paths` (extra paths a collect asks consent for) has no settings
  writer yet; add one with the first container run a person can start.
  **From MOD-43 (2026-11-18, `docs/decisions/mod/mod-43.md`, M1 Q2):** auto mode's pre-enqueue tag filter
  (`ready_items`) still reads this box's tags, so an item cascaded to another machine's `local` target whose tags only
  that machine has is never admitted here; switch it with the other pre-enqueue filters.
- [ ] **MOD-46 - Live streaming via `NOTIFY` (optional)** (from ANA-16, §8 item 7). `R-HIS-1`,
  `R-NF-3`. Transient `NOTIFY` deltas under 8000 bytes between recorder flushes, droppable, superseded
  by durable `session_event` rows. Start only if 16 KiB flush bursts prove unusable; replaced by
  MOD-47's relay if phase 2 is already open. MOD-43 is done (`docs/decisions/mod/mod-43.md`): `0047_run_hints` sends
  id-only hints on channel `htui_hint` and each TUI holds one listener; deltas would ride beside them.
- [ ] **MOD-47 - `htui server` control plane (phase 2)** (from ANA-16, §7, §8 item 8). `R-NF-2`,
  `R-ID-2`, `R-ORCH-12`, `R-STO-1`, `R-STO-5`, `R-USR-3`, `R-SEC-1..4`, `R-ID-7`. **Trigger-gated:**
  start only when a worker runs outside the trusted network or behind NAT, team use (`R-USR-3`)
  starts, worker count exceeds the Postgres connection budget, or MOD-46 proves inadequate. The only
  worker-facing DSN holder, no durable state (`R-ID-3` stands); enrolment with server-minted box ids
  (replacing MOD-7's `box.toml`-keyed registration for such workers; MOD-7 done,
  `docs/decisions/mod/mod-7.md`),
  box-scoped auth (ANA-42, `docs/ANA-42.md` §7.2, §7.4: an enrolled box is the one target kind whose own
  worker drives the run; secrets for it are this item's and MOD-48's), versioned worker protocol accepting N-1, worker-initiated WebSocket for dispatch,
  event ingest, live and permission relay; a decision on server-down behaviour. The TUI keeps
  talking to Postgres. **Open questions for the maintainer (requirement amendments):** `R-NF-2`
  (optional self-hosted server), `R-ID-2` (self-hosted control plane is not a cloud service),
  `R-ORCH-12` ("polling Postgres or the control plane"), `R-STO-1` (worker holds a box-scoped
  revocable key), `R-STO-5` (server owns migrations for workers), `R-USR-3` (roles enforced in the
  server). Not blocked: MOD-40, MOD-41 and MOD-42 are done (`docs/decisions/mod/mod-40.md`,
  `docs/decisions/mod/mod-41.md`, `docs/decisions/mod/mod-42.md`); the worker reaches the store only
  through `WorkerStore`/`WorkerHost`/`RelayStore`, which a control-plane client would implement, and
  MOD-42's `step_permission`/`run_command` rows are the payload the server relays.
- [ ] **MOD-48 - Config manager and secret distribution (phase 2)** (from ANA-16, §6.2, §8 item 9).
  `R-ID-3`, `R-AGT-9`, `R-AGT-10`, `R-SEC-1`, `R-SEC-2`. `GetManifest`/`WatchManifest` over agent
  registry, box profiles, settings, images, target build and digest; full resync on a stale cursor;
  worker-side cache; worker self-update. Targeted per-run secrets, never agent credentials
  (`R-AGT-9` unchanged). **Open question for the maintainer:** `R-SEC-2` amendment only if the server,
  not the worker, resolves project secrets. Blocked on MOD-47. MOD-10 is done (`docs/decisions/mod/mod-10.md`):
  the executing box resolves a project's secrets with the machine identity in its own keyring; a headless worker
  without one refuses, and delivering it is this item's.
- [ ] **MOD-131 - Driven targets: ssh and docker exec launch, MCP relay tunnel, remote bootstrap**
  (from ANA-42, `docs/ANA-42.md` §7.2-§7.4, §7.6; §8 accepted 2026-11-14). `R-ORCH-15`, `R-AGT-11`,
  `R-AGT-5`, `R-SEC-2`, `R-BOX-4`. The `TargetTransport` launch decorator under `TransportBuilder` for
  `ssh -T`, a docker context and `docker exec -i`; relay socket forwarding with the token as a stdin
  preamble (spike stream-local forwarding and `sun_path` length first, §9); a per-target `htui` helper
  path shipped from this box; remote probe, install and login through the channel; secrets injected into
  the exec's environment. Blocked on MOD-44; MOD-130 is done (`docs/decisions/mod/mod-130.md`). **ANA-39 input
  (2026-11-17, `docs/ANA-39.md` §7.5, §7.6):** on a driven target the reader (Gortex) runs beside the agent, so it
  is probed, installed and indexed on the target; the excerpt provider (MOD-180) is skipped and recorded there
  until it is routed through the `TargetTransport`.
  **From MOD-132 (2026-11-17, PRD D3, D6; `docs/decisions/mod/mod-132.md`):** implement `TargetChannel` for `ssh -T`
  and a docker context, and make each step's worktree inside the clone prepare registers as the target box's checkout
  (until then a driven run's agent steps work on this box, D6). Then widen `RUNNABLE_KINDS` to `ssh` and
  `ssh_docker`. Prepare, the wait at `collect`, the bundle collect, its Waiting row and its key come with the seam.
- [ ] **MOD-134 - Forge adapter and push/forge credentials** (from ANA-34, `docs/ANA-34.md` §7.4,
  §7.5). `R-ORCH-14`, `R-BOX-4`, `R-STO-1`, `R-SEC-2`, `R-SEC-3`, `R-SEC-4`. A forge adapter with four
  verbs (push a branch, open or update a PR, set auto-merge, read PR state); OneDev REST first
  (`git.mluigi.it` runs OneDev), GitHub REST second; an htui credential helper for git children,
  reusing MOD-108's; forge tokens as keyring entries per base URL, scrubber masks, no fallback; the
  systemd-credential exception for headless workers; PR state polling. Credentials never reach an agent
  environment. Blocked on MOD-108; MOD-133 is done (`docs/decisions/mod/mod-133.md`: a `pull_request` record
  is `pending` with the pushed run branch head in `landed_hash`, skipped by `take_integrations` until this adapter widens
  the filter and settles it `pr_open`).
- [ ] **MOD-135 - Close-out checklist** (from ANA-34, `docs/ANA-34.md` §7.6). `R-TUI-9`, `R-ENT-8`,
  `R-ENT-15`, `R-ID-6`, `R-MCP-2`. A `CloseOut` waiting reason; a deterministic checklist (each run's
  integration outcome, the proposed resolution, suspect citations through `reconfirm`, follow-up drafts);
  a draft store for proposed items no reader consumes until accepted, shared with `R-MCP-2`'s
  `item_create`; one confirmation that closes, creates the accepted follow-ups and writes the accepted
  re-confirmations; `done` requires landed work; auto mode never closes an item. Builds on MOD-144's
  close-out law (done, `docs/decisions/mod/mod-144.md`: `Resolution::closes_from(status, finished)`,
  `default_for` from the finished run's `graph_snapshot`) and adds finished-not-closed items as `CloseOut`
  candidates; a parent closed with open children is flagged on the checklist (MOD-150's `parent`, done). MOD-133 is
  done (`docs/decisions/mod/mod-133.md`).
  ANA-36 §7.2 adds design input: MOD-154's typed status request is the checklist's proposed resolution;
  follow-ups come from `item_create` drafts.
  MOD-161 (from ANA-37) shows related items beside its follow-up drafts, a later consumer of the draft store.
  **MOD-112 built the draft store (2026-11-18, `docs/decisions/mod/mod-112.md`):** `item_draft` (migration
  `0046`), `DraftStore` (propose, run drafts, pending, accept in one transaction with an `origin`
  link, reject), a nullable proposer step for follow-ups the core writes, and acceptance from the waiting-on-you
  list (`WaitingReason::Draft`, the prefilled new-item form). Reuse it for follow-up drafts; do not add a second store.
  **Phases 1-2 landed (hr/MOD-135, 2026-11-18; PRD `.claude/prds/mod-135-close-out-checklist.prd.md`):** M1
  (`b85cfb1f..3b1bdca6`, no migration): a `CloseOut` waiting row for an open item whose latest graph run is `done`,
  with no live run and every record of that run `landed`, `pr_merged` or `pr_closed` (a `refused` one keeps MOD-133's
  `Landing` row); `done`/`concluded` refused over unlanded work in Postgres, the mirror, MemStore and the engine
  pre-check; `ReadStore::close_out_checklist` and `WriteStore::close_out_accepted` (close and accepted re-confirmations
  in one transaction); auto mode pinned never to close. M2 (`0cd28fae..ff8f1a85`): the checklist overlay in the Runs
  pane (closable-only resolution picker on the proposal, suspect citations re-confirm or leave, open-children flag,
  typed-key confirmation), `Enter` on a `close-out` waiting row opens it, `WorkerStore::close_out` removed, `R-TUI-9`
  and `R-ENT-15` take ANA-34 §10.1/§10.6. Review fixes `1dc60d99..4950340b` (requirement locks before the item
  against an amend by the same item; a retry against a project delete; reveal from any Runs mode); three narrower
  deadlock windows against a concurrent project delete stay as known lows (named at `close_out_accepted_once`).
  **Remaining: M3**, follow-up drafts on MOD-112's `item_create` draft store (`hr/MOD-112` is merged now). MOD-154 and
  MOD-136 can build on the M1-M2 seams.
- [ ] **MOD-136 - Coordinator turns and the workspace scope** (from ANA-34, `docs/ANA-34.md` §7.1,
  §7.2, §7.7). `R-ORCH-14`, `R-TUI-6`, `R-MCP-2`, `R-ID-6`, `R-ENT-14`. A run kind `coordinator` and
  workspace-owned runs; a `ToolScope` and a `WaitingRow` variant without an item; coordinator MCP tools
  (read the runs and waiting rows below, write drafts into MOD-135's store, propose a resolution or a
  re-confirmation, request an enqueue or a link through a permission card); turns opened by a message
  in the TUI or by a checklist in the executor, resumed or reseeded from the store; the workspace
  coordinator follows and relays only. Supplies MOD-121's coordinator groups. From ANA-35
  (`docs/ANA-35.md` §9): workspace coordinator runs belong to the workspace's scope row (MOD-147)
  instead of a nullable `run.project_id`; they still have no item, so the item-less `ToolScope` and
  `WaitingRow` variants stay, and `uq_run_item_live` (graph runs only) leaves the `coordinator` kind
  alone. Blocked on MOD-135 (MOD-147 is done, `docs/decisions/mod/mod-147.md`; MOD-115 is done,
  `docs/decisions/mod/mod-115.md`).
  ANA-36 §7.2 adds design input: share the read code with MOD-112's `item_read` (`htui_core::reads`, done); link requests go through
  MOD-155's pending state.
- [ ] **MOD-145 - Plain-folder repos and repo-less runs** (from ANA-35, `docs/ANA-35.md` §7.2).
  `R-ENT-3`, `R-ENT-4`, `R-BOX-4`, `R-ORCH-8`. `repo.vcs` (`git`, `folder`) with registration checks;
  `needs_repo` per phase and the snapshot refusals; isolation resolved per repo (`worktree` copies a
  folder, `shared_serialized` refuses one) with `prepare` partitioning the scope; folder `copy` with a
  manifest copy-back and `folder_conflict`; no git probe for an empty scope; `isolation_path` the
  session folder; chat fallback; `touched_paths` refused for repo-less projects; cwd → project via
  `--project` or the workspace folder; clone and driven-target refusals for folders. Not blocked; lands
  with MOD-106.
- [ ] **MOD-148 - Per-type seeds and the type picker** (from ANA-35, `docs/ANA-35.md` §7.4, §7.2).
  `R-ENT-3`, `R-ENT-6`, `R-ORCH-8`, `R-TUI-8`. Per-type kinds, graphs, phases, `needs_repo`, default
  isolation (`settings.default_isolation`: `worktree` for software, `local` otherwise) and templates,
  copied once at creation; new template bodies (`question`, `answer`, `outline`, `draft`, `execute`,
  `verify`, `investigate`, `postmortem`, the workspace `plan`), `verify` and `postmortem` hard-gated;
  the type picker in the new-project form; per-type fixture strides. Blocked on MOD-145 (MOD-146 is done, `docs/decisions/mod/mod-146.md`).
- [ ] **MOD-151 - Tell agents about htui's MCP tools (server instructions, prompt section, typed
  results)** (from ANA-36, `docs/ANA-36.md` §7.3, §7.4, §8 Q7). `R-MCP-2`, `R-MCP-4`, `R-PRM-1`,
  `R-PRM-3`. `initialize.instructions` naming each advertised tool and when to use it; a prompt section
  built from the same table (instead of a `session_info` tool); the prompt names the `R-PRM-3` trim
  record; `COMMAND_QUEUE_TEXT` reworded so it no longer says "verification" (the tool refuses `verify`),
  accepting the prompt-digest change; results gain `structuredContent` with an `outputSchema`, typed
  stable refusals that are not `isError` (ANA-33's `plan_submit` style), and `readOnlyHint` on reads. Not
  blocked (MOD-11 is done); describe MOD-112's tools (done: eight reads, `item_create`, the workspace-wide `search_concepts`) the same way. **ANA-39 input (2026-11-17,
  `docs/ANA-39.md` §7.2, §7.7):** in coding sessions the section names the reader's tools (Gortex) as the way to
  find and read the repo's source, keeps plain Read and `grep -n` over named files for non-indexed files (docs,
  logs), and carries the "run without a reader" notice; it is the only route to the reader a denied command
  gets on Claude, whose deny lists carry no reason.
- [ ] **MOD-153 - Structured test results and named command presets** (from ANA-36, `docs/ANA-36.md`
  §7.3, §8 Q6). `R-MCP-3`, `R-MCP-4`. Pluggable result parsers keyed on recognised runners (nextest and
  JUnit XML first): per-target counts, failing tests with a capped excerpt, crash signals and pending
  snapshots, with MOD-152's log read as the fallback; `rerun_failed`; a read-only view of the
  orchestrator's verify result for the run; a `preset` argument resolving to a project-configured
  command, directory and timeout (above 1800 s where configured), instead of a `gate_run` tool. Not blocked: MOD-152
  is done (`docs/decisions/mod/mod-152.md`); MOD-109 supplies the preset form.
- [ ] **MOD-154 - `item_status` as a typed request** (from ANA-36, `docs/ANA-36.md` §7.3, §8 Q4).
  `R-ENT-8`, `R-MCP-2`, `R-ID-6`, `R-TUI-11`. A typed status-request row (requested status from
  `R-ENT-8`'s open/blocked/closed, resolution, reason, step) that a person accepts or rejects, shown as a
  waiting-on-you row and as MOD-135's proposed resolution; it never moves the status (MOD-11 I-4); the
  enum is the three statuses MOD-144 shipped (`0024_item_status`, `docs/decisions/mod/mod-144.md`). Absorbs the
  refuted close-out proposal tool. Blocked on MOD-135 (its checklist consumer).
- [ ] **MOD-155 - Agent link and citation proposals wait for a person** (from ANA-36, `docs/ANA-36.md`
  §7.3, §8 Q2, Q3). `R-ENT-9`, `R-ENT-15`, `R-ID-6`, `R-MCP-1`, `R-MCP-2`. An `item_link` of a kind
  scheduling, status or a subgraph reads (`blocked_by`, `supersedes`, `duplicates`, `parent`) is pending
  until a person accepts it, and `ready_items`, `queue_rows` and subgraph sources ignore it until then;
  `relates`, `origin` and `implements` stay live as display (reversing MOD-11 OQ-4 for those kinds);
  accept and reject on the item's links view and as a waiting row; `R-ENT-9`'s new kinds and workspace
  targets once ANA-35 adds them. `requirement_cite`: a new fenced `WorkerStore` method proposing
  `addresses`, `reserves` or `verifies`, pending until accepted, withdrawing only the run's own and never
  overwriting a person's citation or proposer. MOD-136's coordinator link requests use the same pending
  state. Blocked on nothing: MOD-149 (`W-` keys, `docs/decisions/mod/mod-149.md`) and MOD-150's kinds (`docs/decisions/mod/mod-150.md`) are done.
- [ ] **MOD-156 - `document_patch` tool (wanted later)** (from ANA-36, `docs/ANA-36.md` §7.3, §8 Q12).
  `R-MCP-2`. Anchored edits (replace a section, upsert a table row, append under a heading) to the latest
  version of the step's own output document in one call, one new version per call, a typed refusal on an
  anchor miss; advertised with `document_write`. Wanted later, by maintainer decision. Not blocked.
- [ ] **MOD-157 - Attachment tools for agents (wanted later)** (from ANA-36, `docs/ANA-36.md` §7.3, §8
  Q12). `R-ENT-12`, `R-MCP-1`, `R-ID-7`. `attachment_read` (images as MCP image content, text capped and
  scrubbed, others as metadata) at workspace read scope; `attachment_add` from the run's worktree or a
  stored command log (MOD-152, done) to the run's item or output document, under the size cap, text and logs
  only unless a person confirms (images cannot be text-scrubbed). Wanted later, by maintainer decision.
  Blocked on MOD-114 part (3), which builds the attachment ownership ANA-35 settled (`docs/ANA-35.md` §7.8).
- [ ] **MOD-165 - Lesson detector over run records** (from ANA-38, `docs/ANA-38.md` §7.2 P3). `R-ENT-13`,
  `R-ID-6`, `R-ORCH-11`. A deterministic detector over run records for repeated error signatures, retries,
  timeouts and outlier cost that triggers or feeds MOD-164's extraction. First task: verify what error and
  retry detail run records store today (not verified in ANA-38) and report before building. MOD-164 is done
  (`docs/decisions/mod/mod-164.md`): its trigger is `capture_trigger` (`htui-core/src/capture.rs`), failures
  and retries only; measured wins are this item's. "Must" (`R-ENT-13`, 2026-10-20).
- [ ] **MOD-166 - Memory freshness sweep, pins and re-validation** (from ANA-38, `docs/ANA-38.md` §7.2 P4).
  `R-ENT-13`, `R-ENT-15`, `R-ID-6`. A version-stamp suspect flag on cited rows (the `makes_suspect` /
  `reconfirm` pattern); an optional pin (repo, commit, cited paths or symbols, never lines) from the
  writing step's `after_hash`, git projects only, checked by a sweep arm and never inside prompt assembly;
  a suspect entry held back from prompts, then an automatic re-validation turn that re-confirms (new stamp),
  amends (new superseding version) or retires; auto-retire of an unresolved suspect entry after a
  configurable period (starting default 14 days); pin-as-trusted (exempt from auto-retire and usage
  demotion, still held back when suspect); a "why is this here" view. The re-validation turn can reuse MOD-164's
  capture step and write path (done, `docs/decisions/mod/mod-164.md`; usage counters `shown_*` on
  `memory_entry`). "Must" (`R-ENT-13`, 2026-10-20).
  **Phase 1 landed (hr/MOD-166, 2026-11-18):** M1, freshness facts and sweep
  (PRD `.claude/prds/mod-166-memory-freshness.prd.md`, plan `.claude/plans/mod-166-m1-freshness.plan.md`).
  - **Schema:** migration `0046_memory_freshness` adds to `memory_entry`:
    - the trusted and `person_touched` flags;
    - the suspicion (reason `pin` / `requirement` / `usage`, and since when);
    - a path pin (repo, commit, up to 5 paths, the writing box);
    - requirement stamps;
    - a demotion baseline, backfilled to the counters at deploy.
    A sweep-written revision has no author.
  - **Capture:** the turn may name paths and requirement keys. Code keeps the paths that exist at the run's
    newest commit, pinning the repo that keeps the most of them, and the keys the item cites; stamps come
    from rows.
  - **Freshness:** a pure judge (`htui-core/src/freshness.rs`), and an hourly arm of the worker runtime's
    `sweep_once` (`htui-orch/src/freshness.rs`). The arm flags stale pins (three-dot diff against the
    local default branch; a missing commit counts only on the pin's box), moved requirements, and demoted
    usage (at least 5 shown, at least 60% failed since the baseline).
  - **Auto-retire:** unresolved run entries retire after `memory_suspect_retire_days` (default 14, app and
    project rungs). Entries a person wrote, touched or trusted never do.
  - **Fixed MOD-164 hazard:** the person-held test was `version > 1`; it now reads `person_touched`.
  - **Store verbs:** `flag_memory_suspect`, `auto_retire_memory`, `reconfirm_memory_entry` (the person's
    form; M2 needs a model variant that leaves `person_touched`) and `set_memory_trusted`.
  - **Commits:** `0fce5705`..`18545d9d`. Reviewed by `rust-reviewer` (two areas, one High), then fix round
    F1/F2.
  - **Owed on the host:** the merged-tree Postgres gate, and
    `cache::the_spawned_refresher_passes_and_follows_the_scope`, red in both sandbox gates (known load
    flake, no `cache/` change).
  - **Deferred low:** the tie half of `a_capture_pins_the_repo_that_keeps_the_most_paths` does not tell
    primary-first from id order.
  **Phase 2 landed (hr/MOD-166, 2026-11-18):** M2, the re-validation turn
  (plan `.claude/plans/mod-166-m2-revalidation.plan.md`).
  - **Schema:** migration `0051_memory_revalidation` widens `chk_run_step_stage` to -5..-1 with a fifth stage key
    `revalidate` and adds `memory_entry.suspect_note`. Revisions `revalidated`, `revalidation_retired` and
    `revalidation_declined` carry no author.
  - **Turn:** after capture, under the same `memory_capture` switch, a `revalidate` stage row runs the frozen light model
    over up to 5 suspect entries, oldest first. Entries with a note are skipped. The evidence pack is htui-built: the
    pinned paths' diff (`Isolator::pin_view`), the stamped and current requirement text, and the usage counters.
  - **Answers:** re-confirm, amend (through `write_run_memory`, compare-and-set by `NewRunMemory.supersedes`) or retire,
    through `revalidate_memory_entry` (fenced, compare-and-set).
    - A person's, person-touched or trusted entry may only be re-confirmed. Any other answer is recorded as a note.
    - An unanswered or too-large entry also gets a note, so it is not offered again until a person revises it.
    - The pin moves only when the model saw the whole diff and every pinned path is at the head.
  - **Commits:** `ca166acb`..`ec443c3d`. Reviewed by `rust-reviewer` in two areas (3 Medium, 6 Low), then fix round
    R1a/R1b. Gate: 10,214/10,216, with the known `cache::the_spawned_refresher_passes_and_follows_the_scope` flake.
    The R1b count pin was fixed after the gate.
  - **Owed on the host:** the merged-tree Postgres gate, and nothing of the renumber (done at merge: main took `0050`, this is `0051`).
  - **Deferred low:** R1b's two amend-window engine cases would also pass on the pre-fix code. The compare-and-set is
    pinned by R1a's store conformance cases.
  - **Next:** M3 (Memory pane visibility: "why is this here", the suspect note, person re-confirm, trust, pins).
- [ ] **MOD-167 - Memory in Qdrant: point type and near-duplicate candidates** (from ANA-38,
  `docs/ANA-38.md` §7.2 P5; reconciled with ANA-37 on 2026-10-20). `R-STO-8`, `R-ENT-13`, `R-NF-2`. A
  memory point type (active entries; scope, kind and state in the payload; rebuilt when `version`
  differs, deleted with the row): project and workspace entries in their workspace's collection, global
  entries in the global collection (MOD-159), indexed by MOD-159's lease holder and never by the run that
  wrote the entry; a `search_concepts` type extension on MOD-112 (4)'s workspace-scope tool, global
  memory included, advertised under MOD-160's rule (`docs/decisions/mod/mod-160.md`), the only search over memory; a raw-cosine
  `VectorStore` query (the RRF score cannot be thresholded; the literature's 0.98 and 0.82 thresholds do
  not transfer) that the indexer runs on each new entry, recording near duplicates as candidates for the
  visibility list and MOD-169. Nothing is superseded from a score (`R-ENT-13`, `R-STO-8`,
  `docs/ANA-37.md` §5.4) unless MOD-169 measures a usable threshold and the maintainer amends both; no run
  waits on Qdrant (`R-NF-2`), and there is no full-text fallback. Not blocked:
  MOD-112 is done (`docs/decisions/mod/mod-112.md`: `search_concepts` searches the session's workspace and takes `types`; MOD-159 done, `docs/decisions/mod/mod-159.md`; MOD-163 and MOD-164 done). "Must" (`R-ENT-13`, 2026-10-20).
- [ ] **MOD-168 - Global memory scope and automatic promotion** (from ANA-38, `docs/ANA-38.md` §7.2 P6).
  `R-ENT-13`, `R-PRM-1`, `R-ID-7`, `R-SEC-3`. A third hidden scope row (global), on the pattern of
  ANA-35's workspace scope row; an automatic promotion pipeline (a generalization check by the light model,
  then a deterministic validator that rejects project, workspace, path, host, URL and secret tokens and
  re-runs scrub; a failing entry keeps its scope; an agent never targets global directly); tool-version
  stamping so a global lesson goes suspect when the agent or CLI version changes; a small global prompt
  section below project and workspace (`R-PRM-1` amended 2026-10-20: global memory is the one input
  not bounded by the active workspace); the per-level promotion switch. Global entries are indexed in
  the global collection (MOD-159, MOD-167), never copied into a workspace's, and reach agents' search
  beside the workspace's (`R-MCP-1`, `R-MCP-2`, amended 2026-10-20). Build after MOD-169's first read on
  MOD-163..167. Blocked on MOD-166 (MOD-164 done; the scope row pattern is MOD-147's, done,
  `docs/decisions/mod/mod-147.md`). "Must" (`R-ENT-13`,
  2026-10-20); built after that first read.
- [ ] **MOD-169 - Memory measurement on real htui steps** (from ANA-38, `docs/ANA-38.md` §7.2 P7).
  `R-ENT-13`, `R-STO-8`. Before/after on real steps, recall of known gotchas, harm from wrong or stale
  entries, light-model cost per run, validator recall for project-specific tokens; on MOD-162's harness,
  with `docs/ANA-37.md` §5.4's method (AUC; recall at zero false alarms, true duplicate entries against
  entries with none), the near-duplicate threshold that would let MOD-167 supersede from a score, and a
  fixed-order against a Qdrant-ranked memory section (MOD-163's later option); tunes the starting
  defaults (writes per run, scope caps, auto-retire period) and feeds ANA-37's workspace-scale
  benchmark. `R-ENT-13` is "must" as a whole (2026-10-20), so this measures and tunes rather than
  deciding whether memory stays. MOD-163 and MOD-164 are done; MOD-164's caps are
  `CAPTURE_INPUT_TOKEN_CAP`, `CAPTURE_OUTPUT_TOKEN_CAP` (`htui-core/src/capture.rs`) and `MEMORY_RUN_WRITE_CAP`.
  Better after MOD-162, MOD-165 and MOD-167.

- [ ] **MOD-75 - Agent question tool: an MCP tool that parks the step for a person** (from MOD-69,
  `.claude/prds/mod-69-waiting-on-you.prd.md`). `R-MCP-1..4`, `R-TUI-11`. A step's agent that
  finds something it did not expect, or needs an opinion, has no way to ask: the question lands in
  the transcript, and an ungated step still ends `done`, so nobody sees it. Add an MCP tool the
  agent calls with the question (and optional choices); the call is recorded durably, the step
  parks waiting on a person, and the answer goes back to the agent as the tool result or a
  follow-up turn. MOD-69's waiting-on-you list shows each open question as its own row. Whether a
  parked question holds its session and compute slot (like a permission request) or releases them
  and resumes later is this item's design call. Not blocked: MOD-11 is done (`docs/decisions/mod/mod-11.md`), so the MCP
  server exists. `R-MCP-2` lists the tool since the 2026-10-15 requirements review, and MOD-114
  rings and notifies when a question parks a step.
  **Amended by ANA-33 (2026-10-18, `docs/decisions/ana/ana-33.md`):** scope unchanged, but the question park now
  meets concurrent nodes and divided parts (MOD-138, MOD-139); whether a question parks only the asking part or
  node, or the whole run, is left to this item's plan.
  **From MOD-55 (`docs/decisions/mod/mod-55.md`):** milestone 4 (Skills) also takes the editors' `Ctrl+G` (ask an
  agent, `ui/tabs/skills/agent_help.rs`) and the `AgentHelp` panel's keys (`Enter`/`y` accept, `Esc`/`n` discard),
  hard-coded today like `Ctrl+S`/`Ctrl+E`.
  ANA-36 §7.2 adds design input: the converged question shape (1-3 questions with options,
  accept/decline/cancel, never auto-resolved). Per its §8 Q8 this item builds the one tool-to-engine
  channel first, and MOD-27's consult reuses it.

- [ ] **MOD-88 - Flow-graph mode for the Backlog item graph (rataflow)** (from MOD-14 and MOD-28,
  `docs/decisions/mod/mod-14.md`, `docs/decisions/mod/mod-28.md`). `R-TUI-1`. The Backlog detail's Graph
  sub-tab (`ui/tabs/backlog/detail/graph.rs`, MOD-14) shows an item's link neighbourhood only as a
  `cargo tree`-style tree. Add a second mode that draws the same `LinkGraph` as a `rataflow` node-and-edge
  graph: one node per item, one edge per link (depends, origin, blocked-on), the arrow direction read the way the
  tree reads it. It reuses MOD-28's `ExecutionGraph` plumbing (pan, zoom, mouse, fit through `ui::cells`), with a
  key toggle like the Runs pane's `v`. Open in the plan: node content and size, layout of cycles and items with
  several parents, re-rooting from a node (the tree's `Enter` emits `Action::Reveal`), and how the hop depth
  (`+`/`-`) sits beside the flow's zoom. Not blocked; its toggle is a catalogue action (MOD-67, `docs/decisions/mod/mod-67.md`).
  **Absorbed by MOD-120** (UI redesign review, 2026-10-17): the item graph becomes a rataflow graph
  outright; closes when MOD-120 lands.

- [ ] **MOD-94 - Answer a relayed permission request from outside the TUI** (from ANA-29,
  `docs/ANA-29.md` §5.1 C3). `R-TUI-4`, `R-TUI-6`, `R-HIS-1`, `R-ID-6`. MOD-42's executor waits for
  "any store client" to answer a `step_permission` row by compare-and-set
  (`docs/decisions/mod/mod-42.md:31-32`), but only the TUI answers. Add `htui permission list
  --json` and `htui permission answer <request-id> <option>`, which run the same compare-and-set,
  name the request they answer, refuse a request already answered or whose session is gone, and
  record the answerer as a person on this box (ANA-27 T2). MOD-93's pane (`docs/decisions/mod/mod-93.md`) then gains one button per
  option, pressed by a person; no mod or agent answers on its own. **Blocked on a maintainer
  decision** (`docs/ANA-29.md` §12 Q2); MOD-92 is done (`docs/htui-cli.md`, its envelope and exit
  codes are the model for `permission list --json`); MOD-93 is done (`docs/decisions/mod/mod-93.md`), so the pane the buttons go in exists.
- [ ] **MOD-98 - Opt-in `summary` phase on a cheap row to fill upstream summaries** (from ANA-30,
  `docs/ANA-30.md` §4 U5, §8 call 5). `R-PRM-1`, `R-ORCH-1`, `R-ID-6`. Upstream prompts read the
  latest `document.kind = 'summary'` (`pg/read.rs:588`), whose only writer is close-out's
  deterministic commit table (`htui-orch/src/closeout.rs:66-121`), so readers get no prose. Add an
  opt-in `summary` phase to the default step graphs (which ones, and whether "opt-in" is a seeded
  disabled phase or a documented recipe, is the plan's to settle): ordinary item work on a registry
  row, recorded as a `run_step`, writing the `summary` document. Sonnet 5.5 by default for quality
  (~$0.12 per item), Haiku 5.5 where cost matters. A model never goes inside close-out (ANA-2
  invariant 3) or prompt assembly (ANA-5 invariant 7). No `utility_model` setting (ANA-30 §7).
  **Amended by ANA-40:** the light-model setting (MOD-126) is the one configurable cheap model; this phase
  keeps its registry row and does not read it. **Amended by ANA-33 (2026-10-18, `docs/ANA-33.md` §7.12):**
  the open choice is settled: "opt-in" means a seeded alternative graph per project (`feature-summary`,
  `bug-summary`) and a library workflow, each with a `summary` node after `review`, and no disabled-node flag (the
  v2 model has none). It may land on today's linear model; MOD-137's edge backfill carries it.
  **ANA-38 (2026-10-20):** MOD-164's memory extraction turn is a run-end step before close-out, an
  `R-ID-6` exception; close-out itself stays model-free. Not blocked.
- [ ] **MOD-99 - Error-reporting endpoint from Settings; remove the hard-coded Sentry DSN** (from the
  2026-10-14 requirements audit). `R-NF-2`, `R-ID-7`, `R-ID-2`, `R-TUI-8`, `R-STO-1`. `body` in
  `crates/htui/src/main.rs:66-68` hard-codes a GlitchTip DSN and calls `sentry::init` on every start,
  with no opt-out, and `lib.rs`'s `sentry_tracing::layer()` forwards error events and breadcrumbs that
  never pass the `Scrubber` (`htui-core/src/scrub.rs`). The repository is public on GitHub. Make the
  endpoint a Settings value (Settings tab, entered and cleared like the Postgres DSN, `R-TUI-8`): unset
  means no client is built and nothing is sent; set means events and breadcrumbs pass the scrubber
  first, failing closed (`R-ID-7`). Where it is stored is the plan's to settle: Sentry starts before the
  store connects, so a store row needs a local copy or a late init, and a DSN with a key is a
  credential for `R-STO-1`. Also remove the host from `docs/htui-worker.md:493`. **Retroactive
  removal:** both DSNs ever committed (GlitchTip, and an older Bugsink one) are in commits `be47ad47`,
  `bf42e75f` and `53826fcb`; rotate both keys first (the public mirror is the leak, a rewrite cannot
  recall it), then rewrite history with `git filter-repo --replace-text` on every branch and force-push
  `origin` and `github`, **after** the live `hr` sandbox branches (TOOL-8, ANA-30, TOOL-10 at the
  audit) are merged or dropped. Maintainer decision 2026-10-14: file now, rewrite later. Not blocked.
  **Branches (maintainer decision 2026-11-12):** those `hr` branches are merged; every remote branch but `main`
  still carries the three commits and is **deleted before the rewrite, not rewritten**: `origin/mod-9` (an
  abandoned MOD-9 milestone 3 attempt, 98 commits never on main, superseded by `hr/MOD-9`'s merge `b9ed0387`),
  and the fully merged `origin/chore/ignore-headroom-wrap-state`, `origin/hr/attach-gortex-wait`,
  `origin/spike/ui-skeleton` and `github/mod-32`. Re-list `git branch -r --contains be47ad47` on the day.
  **Requirements review note (2026-10-15):** `R-ID-7` now names logs, telemetry and error reports
  explicitly. Check that `tracing` output written to a file passes the scrubber too, not only what
  reaches the endpoint.
- [ ] **MOD-100 - Run-history retention sweep per project** (from the 2026-10-14 requirements
  audit). `R-HIS-3`. `ProjectSettings.retention_days` (`htui-core/src/model/kind.rs:375`) is never
  read: MOD-2's PRD and MOD-6 (`docs/decisions/mod/mod-6.md:89`, plan D14) deferred the sweep and no
  item carried it. Add the setting to the Settings catalogue (`htui-core/src/prompt/settings.rs`) and
  a deterministic sweep (`R-ID-6`) that deletes run-step event rows older than the window, keeping
  run and step summaries and every document; `None` keeps everything (the default). Settle in the plan
  which process runs it (TUI on connect, the worker, or both under one lock), and what the cache
  (`R-STO-3`) does with rows it still holds. Not blocked. **UI redesign review (2026-10-17),
  `R-HIS-3`:** archived step transcripts follow the same window; a transcript a person pins is kept.
- [ ] **MOD-101 - Record the agent exit code on `run_step`** (from the 2026-10-14 requirements
  audit). `R-ORCH-11`. Every engine `finish_step` passes `exit_code: None`
  (`crates/htui-orch/src/engine.rs:1636`, `:2743`, `:3777`, `:4570`, `:5038`) and Postgres overwrites
  the column (`htui-store/src/pg/write.rs:5341`), so `run_step.exit_code` is always NULL, though ANA-2
  (`docs/ANA-2.md:551`) defines it as the agent process's exit code and MOD-4 claims `R-ORCH-11`.
  Carry the child's exit status from the driver's `Done`/supervisor to `finish_step`; a recovered or
  promoted step with no process keeps NULL. Not blocked.
- [ ] **MOD-102 - Prompt upstream scope follows the active workspace** (from the 2026-10-14
  requirements audit). `R-PRM-1`, `R-PRM-2`. The engine builds every phase prompt with
  `PromptScope::project_only` (`crates/htui-orch/src/engine.rs:5967`, "the engine holds no
  workspace"), so upstream items in other projects of the active workspace render as one-line stubs,
  while the Backlog preview (`crates/htui/src/preview.rs:240`) uses the workspace: preview and real
  prompt disagree. No decision records the departure. Record the workspace on the run when it is
  queued (a run started with no workspace keeps project scope, `R-ENT-2`) and pass it to the engine;
  pin preview/engine equality with a test. Not blocked.
  **Narrowed by MOD-125 M1 (note 2026-10-25, checked against the tree):** the recording half is done.
  `0019_stop_runs` added `run.workspace_id` (cache `0006_run_workspace`), `Run.workspace_id` carries it
  (`htui-core/src/model/run.rs`), and the Backlog's run start (`Some(ctx.scope.workspace_id)`) and the queue
  runner (`queue_entry.workspace_id` → `enqueue_in_batch`) both record it. What remains: in `phase_spec`
  (the `PromptScope::project_only` call, `engine.rs:8610` on 2026-11-12) build `PromptScope { workspace: run.workspace_id, project }` instead of
  `PromptScope::project_only`, since `run` is already a parameter there; add the preview/engine equality test;
  check whether the TUI's nil startup scope (`WorkspaceId::default()`, `app/update.rs` `has_scope`) can reach
  `StartRun`/`QueueItem` as `Some(nil)`; and record that this changes `prompt_digest` for a run whose
  upstream items sit in other projects of its workspace. Small; touches `engine.rs` (MOD-138 and MOD-139 are
  done, so no rebase is waiting on it).
- [ ] **MOD-103 - Chat tab per session, and a project choice for a free-standing chat** (from the
  2026-10-14 requirements audit). `R-TUI-1`, `R-TUI-6`. `register_all` registers one `ChatTab`
  (`crates/htui/src/app/mod.rs:84`) holding one `session: Option<ChatSessionState>`
  (`crates/htui/src/ui/tabs/chat/mod.rs:182`); a new prompt replaces an ended chat, so `R-TUI-1`'s
  "Chat (one per session)" does not hold. A free-standing chat always starts against
  `ctx.projects.first()` (`chat/mod.rs:355`), so in a multi-project workspace no other project can be
  chosen. Also settle whether tool results show their content or only flip the call's status
  (`chat/transcript.rs:250-264`). Not blocked; the UI redesign's Chat groups are MOD-121, settle
  together. **Requirements review (2026-10-15), `R-TUI-6`
  amended:** a free-standing chat runs against the **active workspace**, or the project when there is
  no workspace, whatever folder `htui` started in; there is no project picker. Tool results **show
  their content** (collapsible). The agent and model are chosen when the chat starts.
- [ ] **MOD-104 - Secret provider machine-identity bootstrap** (from the 2026-10-14 requirements
  audit). `R-SEC-1`. The `SecretProvider` trait (`crates/htui-core/src/secret.rs:28-37`) has kind,
  health, list_keys and resolve, but no "bootstrap a machine identity": the Infisical identity is
  pasted into Settings › Secrets by hand. Add the method and the Infisical implementation (create or
  register a machine identity for this box, store it in the keyring), or amend `R-SEC-1` if the
  provider cannot do it from a client. A keyring-less headless worker stays MOD-48's. Not blocked.
- [ ] **MOD-105 - In-app login and adapter install for `claude`** (from the 2026-10-14 requirements
  audit). `R-AGT-9`, `R-AGT-10`, `R-AGT-5`. `claude-agent-acp` advertises only a `terminal` auth
  method (`docs/ANA-4.md:599`), which MOD-21 refuses (`docs/decisions/mod/mod-21.md:151-153`), and
  `claude-cli` falls to the refusing default (`crates/htui-agent/src/driver.rs:427`), so neither claude
  row can be logged in from the app. In-app install handles only binary registry sources
  (`install/fetch.rs`), and only `agent_agy.json` declares `discovery.install`; the claude rows declare
  none, so a box without the npm adapter cannot install it. Run the terminal method in the embedded
  terminal pane (MOD-57) and add an npm-package install source, both as row data (`R-AGT-5`). Not
  blocked. **Requirements review (2026-10-15), `R-AGT-9` and `R-AGT-10` amended:** login is now
  **best effort**: where the agent offers no usable in-app method, showing the exact command to run
  is enough, so the embedded-terminal login is optional. Install grows: besides the npm source, install,
  detect and **update** agents through the box's tool managers (`mise`, `npm`/`volta`, `brew`,
  `winget`, `scoop`), preferring the one the box already uses (on the maintainer's box, `claude` and
  `agy` come from `mise`, the latter via `aqua:google-antigravity/antigravity-cli`), and show the
  installed version beside the latest. Autodiscovery must see mise and volta shims. **ANA-39 (2026-11-17,
  `docs/ANA-39.md` §8 Q10):** MOD-179 lifts the installer off `&Agent` and adds the tool-manager sources (brew,
  scoop, mise, uv, signed archive) with update routes; this item reuses them for the claude rows. MOD-179 is done
  (`docs/decisions/mod/mod-179.md`): `ToolSource`, `ToolPlan` and the shared install claim are the seam.
- [ ] **MOD-106 - Enforce one primary repo per project** (from the 2026-10-14 requirements audit).
  `R-ENT-3`. The schema stops two primaries (`uq_repo_primary`) but not zero: a project with repos
  and no primary is reachable (`crates/htui/src/ui/tabs/settings/hierarchy.rs:684`), and
  `item_spec.rs:367` copes by refusing bare paths. Enforce "at least one repo, exactly one primary"
  at the store write (promote another repo when the primary is removed, refuse removing the last),
  or amend `R-ENT-3` to allow a repo-less project. Not blocked. **Requirements review (2026-10-15):**
  `R-ENT-3` is amended, so a project may have **zero repos**, and when it has any, exactly one is
  primary. What remains: promote another repo when the primary is removed, and make "repos but no
  primary" unreachable. Removing the last repo is allowed. **From ANA-35 (concluded,
  `docs/ANA-35.md` §7.3):** a folder may be primary; `create_repo` makes a first live repo primary and
  `update_repo` refuses un-flagging the primary (`primary_required`); removal is archiving
  (`archive_repo(repo, successor)`, promoting the named successor or else the oldest live repo); a
  deferred constraint trigger backs "no live repos, or exactly one live primary"; the backfill promotes
  the oldest repo; repo names are unique among live repos only (partial unique). Lands with MOD-145.
- [ ] **MOD-107 - Item priority and labels; `heavy_build` as a label** (from ANA-28, concluded,
  `docs/decisions/ana/ana-28.md`, and the 2026-10-15 requirements review). `R-ENT-5`, `R-BOX-3`,
  `R-MCP-3`, `R-ORCH-6`, `R-ORCH-10`, `R-TUI-2`. Add an explicit item **priority** (auto mode already
  picks "by priority", `R-ORCH-6`) and free **labels**, kept apart from `required_tags`, which stay the
  routing capability set. `heavy_build` becomes a label: MOD-11's exposure check reads labels, and an
  item labelled `heavy_build` runs on any box. Migrate existing `required_tags` entries of
  `heavy_build` to the label, and drop `heavy_build` from the seeded box vocabulary. The Backlog filters
  and sorts by labels and priority; the item form edits them; the cache and search follow. Assignee and
  due date are later (`R-LATER-11`). Not blocked.
- [ ] **MOD-108 - Boxes and repos: wider probe, clone onto a box, git credentials** (from the
  2026-10-15 requirements review). `R-BOX-2`, `R-BOX-4`, `R-STO-1`, `R-SEC-2`, `R-AGT-6`. (1) The box
  probe also records language runtimes (`node`, `python`, `go`, `java`), tool and package managers
  (`mise`, `npm`, `volta`, `brew`, `winget`, `scoop`), free disk space and network reachability, as
  `box_probe_spec` data where possible. (2) A repo missing on a box can be **cloned** from its remote
  URL, and the per-box path recorded. (3) When the clone fails on authentication, name the remote and
  what it needs (SSH key, token, `gh auth`), mark the repo unavailable on that box, and offer an
  in-app setup: generate an SSH key and show its public half, or store an HTTPS token in the OS
  keyring for git to use (a credential helper), never in a file. MOD-134 (from ANA-34) reuses the
  helper for push and forge credentials. Not blocked. **ANA-39 input (2026-11-17, `docs/ANA-39.md` §7.4):** add
  `uv` and `pipx` to (1)'s managers; MOD-179 installs the code-context tools through them. **MOD-179 M1
  (2026-11-17):** the box-probe seed now has `brew`, `scoop`, `mise` and `pipx` (`uv` was there), so (1)'s
  managers are done; runtimes, disk and reachability remain.
- [ ] **MOD-182 - Register a worker-only box's checkouts without a TUI on it** (from MOD-43, M1 Q1,
  `docs/decisions/mod/mod-43.md`). `R-ORCH-12`, `R-BOX-4`, `R-STO-1`. A run sent to another machine is refused at run
  start when that box has no `repo_box_path` row for a repo in scope (`TargetRefusal::NoCheckout`), and only a TUI on
  the box writes those rows (`SetRepoPath` canonicalises a path on its own filesystem; `htui provision` registers
  none). Give a box that only runs `htui worker` a headless way to register its checkouts (a `htui worker`/`htui
  provision` option, or the worker inferring them under a configured root), checked on that box's filesystem. Related:
  MOD-108 (2) clones a missing repo onto a box. Not blocked.
- [ ] **MOD-109 - Settings and configuration surfaces** (from the 2026-10-15 requirements review).
  `R-TUI-10`, `R-TUI-8`, `R-STO-1`, `R-STO-3`, `R-STO-5`, `R-SEC-2`, `R-AGT-5`, `R-ID-5`, `R-MCP-3`.
  Five settled changes, landable as separate milestones:
  - **Key bindings in Postgres.** Edited in Settings and stored per user, shared by every `htui` on
    the store, cached for offline. `keys.toml` goes away. This reverses MOD-67's file (ANA-26), and
    MOD-67's catalogue, validation and `--default-keys` stay. Text that points users at
    `keys.toml` moves with it, e.g. Chat's empty state "bind [chat] compose to write the first
    prompt" (MOD-115 M3) names the Settings surface instead.
  - **Agent rows from Settings.** A user adds a registry row, beyond MOD-23's edit form. A row's
    isolation opt-out (`settings.user_extensions`, `R-ID-5`) is shown and editable.
  - **`command_run` controls.** A phase's exposure and the per-box command-class limits become
    editable; Settings › Kinds shows them read-only today.
  - **DSN from an environment variable**, for dev and CI. Read once, and stripped from every agent
    spawn (beside the `api_billing_env` strip of MOD-97, done: `docs/decisions/mod/mod-97.md`).
  - **`htui migrate`.** An explicit, non-interactive CLI verb that applies pending migrations; the
    worker still never migrates.
  Not blocked.
  ANA-36 §7.3 adds consumers: MOD-152 (command limits; done, `docs/decisions/mod/mod-152.md`) and MOD-153 (the preset form).
- [ ] **MOD-110 - Agents and quota: event kinds, cost view, quota-aware auto mode** (from the
  2026-10-15 requirements review). `R-AGT-1`, `R-AGT-7`, `R-AGT-8`, `R-ORCH-6`, `R-HIS-1`,
  `R-TUI-6`. (1) The driver's event kinds gain plan/todo updates, subagent start and end, file read,
  mode change and questions to the user, mapped from ACP and the CLI stream as row data where the
  agent reports them. Check which already arrive as untyped events. (2) A cost and usage view over
  time, per agent, project and item, from the recorded usage events. (3) Auto mode **waits** for a
  subscription quota reset and resumes, rather than failing the item, with the wait visible in the
  queue overlay. Not blocked.
  ANA-36 §7.2 adds design input: map the harness's own todo and question events into rows, as display
  only.
- [ ] **MOD-111 - Run control: advisory judge, step control, routing, budget raise** (from the
  2026-10-15 requirements review). `R-ORCH-2`, `R-ORCH-4`, `R-ORCH-10`, `R-ORCH-12`, `R-HIS-2`,
  `R-PRM-3`, `R-TUI-4`. (1) A gate can ask a configured judge agent for an **advisory** verdict,
  shown on the gate, and the person still decides. (2) Manual mode can **run one chosen step, skip a
  step, or restart from any step**. (3) **Fork from history**: start a new chat or run from a past
  step's context. (4) A run refused for missing capability tags **offers dispatch to a box that has
  them**; MOD-43 M1 built it (`docs/decisions/mod/mod-43.md`: the `O` picker's missing-tags offer), so only
  the rest of this item remains. (5) In manual mode, a step about to start trimmed says so and lets the
  user **raise the budget** first (`R-PRM-3`'s trim stays as ANA-5 §4.4 built it). **Amended by ANA-33
  (2026-10-18, `docs/decisions/ana/ana-33.md`):** step control addresses nodes by position and `node_key`
  (MOD-138's v2 graph, divided parts and stage rows included). Not blocked.
- [ ] **MOD-161 - Related items at draft time** (from ANA-37, `docs/ANA-37.md` §7.4, §8 Q7).
  `R-STO-8`, `R-ID-6`, `R-ENT-9`, `R-MCP-2`. The top 5 nearest items across the workspace (open and
  closed, decisions included) beside item creation in the TUI, `item_create` drafts, the coordinator's
  follow-up drafts and the MOD-8 importer, for a person to judge; display-only, nothing written from a
  score (no score separated duplicates, `docs/ANA-37.md` §5.4); "knowledge search unavailable" during an
  outage, filing unaffected. MOD-159 is done (`docs/decisions/mod/mod-159.md`), so the TUI part is not blocked; MOD-112 is
  done (`docs/decisions/mod/mod-112.md`: drafts in `item_draft`, `DraftStore`), so the `item_create` part is not blocked
  either; the follow-up and importer parts wait on MOD-135 and MOD-8.
- [ ] **MOD-162 - Retrieval benchmark in the repo; rerun at workspace scale** (from ANA-37,
  `docs/ANA-37.md` §5, §11). `R-STO-8`. Move the ANA-37 harness (corpus builder, frozen queries with
  their hash, metrics, McNemar) from `/tmp` into the repo as a dev tool against a scratch Qdrant; build
  a workspace corpus from Postgres (several projects, notes, transcripts); add cross-project duplicate
  and question queries; report dense-only beside the hybrid; rerun the agent trial on a corpus that does
  not fit one read. The workspace-scale gain stays unmeasured until it runs. MOD-169 runs its memory
  measurements on this harness. Not blocked; the workspace rerun needs MOD-8 (MOD-112 (4), notes and transcripts in the index, is done).
  **Phase 1 landed (hr/MOD-162, 2026-11-11):** M1 harness in the repo as the dev-tool crate
  `crates/htui-bench` (`docs/htui-bench.md`): corpus from a pinned commit (`d15e9fea`, 1,099 points), every
  ANA-37 backend plus htui's own no-Qdrant search (H), re-authored 72-query set frozen with its sha256
  (`e533bb66`; the ANA-37 originals were lost), statistics, report; `htui-store` gains
  `QdrantStore::search_arms` (dense-only, sparse-only; the hybrid request unchanged, unit-pinned). Owed on the
  host: `qdrant_live`, the bench's live wiring test and the two reference runs
  (`docs/benchmarks/mod-162-m1-2026-11-11.md`; the sandbox Qdrant times out). M2 (workspace corpus from
  Postgres) and M3 (agent trial; MOD-112's read tools are done) open: PRD
  `.claude/prds/mod-162-retrieval-benchmark.prd.md`.
- [ ] **MOD-113 - Prompt library: templates and skills** (from the 2026-10-15 requirements review).
  `R-PRM-4`, `R-SKL-1`, `R-SKL-2`, `R-SKL-4`, `R-TUI-1`, `R-TUI-7`. (1) A **template library**
  shared across projects and workspaces, with per-project overrides, as a **group of the Toolbox
  tab** (amended by the UI redesign review, 2026-10-17: not a Templates tab of its own; the Toolbox
  is MOD-124). (2) Skill attachments gain **workspace** and
  **item-kind** levels (phase > kind > project > workspace > global), extending MOD-9's resolution
  (ANA-22). **Delivered by MOD-127 M1** (`docs/decisions/mod/mod-127.md`: levels, resolver and Skills-tab rows). (3) Skills carry **resources** (scripts, references, files), and the prompt and session
  learn to deliver them. (4) **Import** whole skill folders and Claude Code plugins, resources
  included. Not blocked.
  ANA-36 §7.2 adds design input: part (3) delivers resources through a read tool over the bound skills
  only, outline-first; scripts run through `command_run` (`R-ID-5` amended).
- [ ] **MOD-114 - TUI: notifications, requirement coverage, attachments, open in editor** (from the
  2026-10-15 requirements review). `R-TUI-11`, `R-ENT-15`, `R-TUI-3`, `R-TUI-5`, `R-ENT-12`,
  `R-ID-2`, `R-TUI-4`. (1) When something starts waiting on the user: a **terminal bell** and an
  **OS notification** (notify-send, macOS, Windows toast), switchable in Settings; it may ring on the stored
  activity events (`activity_event`, MOD-122 is done, `docs/decisions/mod/mod-122.md`). (2) The citation
  kind **`verifies`**, plus a coverage view per requirement; the item's Reqs sub-tab flags suspect
  citations; the Graph shows cited requirements and linked documents as nodes (MOD-88's flow mode
  too). (3) **Attachments** on items and documents in Postgres under a size cap, with an Attachments
  sub-tab, specified by `docs/ANA-35.md` §7.8: an item or a document version owns one; `attachment`
  and `attachment_blob` with composite foreign keys; 10 MiB default, 64 MiB ceiling; text scrubbed, a
  binary only from a person; its migration adds `item_artifact_link.to_attachment_id`'s FK. Part (3) is
  not blocked: MOD-147 and MOD-150 are done (`docs/decisions/mod/mod-147.md`, `docs/decisions/mod/mod-150.md`; `item_artifact_link`) (from ANA-35). (4) **Open in `$EDITOR` at the line**: an artifact, or a
  file named by a tool call, edit proposal or diff, through MOD-9/MOD-57's editor handoff. Not
  blocked.
  ANA-36 §7.2 adds design input: ring on a `note_add` that carries a notify flag; MOD-157 waits on part
  (3).
- [ ] **MOD-8 - Legacy markdown import.** `R-LATER-3`. Map old prefixes to kinds per project,
  preserve keys, build links. **Promoted to must by the 2026-10-15 requirements review:** this
  repository is its first user. ANA-9 §7.1 and ANA-11 §6 already cover its design. It follows MOD-144, MOD-147 and MOD-150 (all done; `docs/decisions/mod/mod-147.md`, `docs/decisions/mod/mod-150.md`; from ANA-35, `docs/ANA-35.md` §9), whose status, link and ownership model it
  imports into: `[ ]`/`[x]` map to `open`/`closed`, "Blocked on X" to `blocked_by`, "from X" to `origin`,
  "absorbs" to `parent`; it writes `closed` and the resolution through an importer-only store path, not
  `close_out`; an `[x]` without a `DECISIONS.md` row gets `done` (`concluded` when the mapped kind's
  graph ends in a `verdict` phase); `docs/REQUIREMENTS.md` imports into the project's own requirements
  (`R-…`), not a workspace scope row. MOD-6 landed (`docs/decisions/mod/mod-6.md`, importer
  mint variant per ANA-9 §7.1 still to write). Widened by ANA-11 (`docs/ANA-11.md` §6 phase 3): also import
  `docs/REQUIREMENTS.md` into the requirement tables MOD-38 added (`docs/decisions/mod/mod-38.md`), map each `DECISIONS.md` status to
  `item.resolution` (`shipped` → `done`), write-ups to `summary` documents and each analysis doc to
  the `verdict` document, and scan body `R-` IDs once into `addresses` citations.

- [ ] **MOD-117 - Workspace components: catalogue, compose, start and stop** (from the UI redesign
  review, `docs/ui-redesign-findings-2026-10-15.md` §4.1 Components). `R-ENT-17`, `R-SEC-5`, `R-TUI-14`. The catalogue in
  Postgres (types, kinds, images, versions, emulated services or clouds), seeded at first start and
  updated from a catalogue file published in the repo plus registry tags, user kinds allowed; the
  add-component wizard (type → kind → version → services, or clouds for floci → name and free port →
  compose preview); the generated compose file in the workspace folder (passwords as variables from
  Secrets, named volumes, floci's AWS 4566, Azure 4577 with the docker socket, GCP 4588, Oracle 4599
  and console 4500, only the clouds chosen); per-project use (the workspace's, its own on a free
  port, none) and the env each project gets; `Space` starts or stops one component; the `.env` in
  Infisical at `/<workspace>/<project>` or beside the compose file. MOD-116 is done (`docs/decisions/mod/mod-116.md`: the
  Workspaces tab, its `overview` sub-tab chip strip and the workspace folder this item writes into).
  **From MOD-132 (2026-11-17, PRD D2; `docs/decisions/mod/mod-132.md`):** a driven run's `prepare` stage
  (`Engine::prepare_stage`, `crates/htui-orch/src/engine/target.rs`) seeds each repo's clone on the target and has no
  components step. This item starts an item's components on the target there, after the seeds and before the stage
  passes, through the same `TargetChannel` (`R-ENT-17`, `R-SEC-5`).
- [ ] **MOD-118 - Requirements in Workspaces: nesting, splits, graph** (from the UI redesign review,
  `docs/ui-redesign-findings-2026-10-15.md` §4.1 Requirements). `R-ENT-14`, `R-ENT-15`, `R-TUI-14`, `R-TUI-17`, `R-ID-6`.
  Requirements move from their own tab into Workspaces, per workspace and per project: a tree with
  nesting (`R-TUI-2` → `R-TUI-2.1`; workspace ones `W-<AREA>-<N>`, `docs/ANA-35.md` §7.7), each covering
  item and linked requirement a selectable row that jumps
  there (history), a graph view (`v`); new requirements through the describe → rewrite → review
  modal, scope picked, "refines" guessed; a workspace requirement split into project requirements
  (keep or drop each), shown as "split into ⇢" and "↑ from" rows, its coverage derived from theirs;
  agent proposals and edits as drafts a person accepts. MOD-116 is done (`docs/decisions/mod/mod-116.md`); MOD-149 is done (`docs/decisions/mod/mod-149.md`: `W-` keys, nesting,
  `refines_id`, `requirement_coverage_state`, not authoritative offline; seed fixtures cannot hold nested rows yet).
  ANA-36 §7.2 adds design input: `requirement_propose` (amends, withdraws) and `draft_update` as the
  modal chats' tools, validated in the write tool with typed refusals.
- [ ] **MOD-119 - Backlog redesign: list options, new-item modal, run setup** (from the UI redesign
  review, `docs/ui-redesign-findings-2026-10-15.md` §4.2, §4.2a). `R-TUI-2`, `R-TUI-3`, `R-TUI-17`, `R-ORCH-15`, `R-ORCH-1`. IDE
  proportions (list about 24%); `h` shows or hides done items, `g` cycles grouping (project, kind,
  status in attention order), both persisted (they leave Settings' Hierarchy); the new-item modal
  (describe with the project preset from the item on screen, light-model rewrite, review, talk it
  through with a live draft, resizable and remembered; the chat becomes the item's first chat); a
  second status line ("runs on … · workflow …") and `t` "how it runs": target (inherit or one) and
  workflow (auto or pinned). The status grouping, `h` and the state filter key on MOD-144's
  `htui_core::model::ItemState` (`ALL` is the attention order; `ItemFilter.states`); MOD-144 rekeyed the
  facet, list, detail and graph marks, not grouping or `h`. MOD-115 is done (`docs/decisions/mod/mod-115.md`); targets beyond this box need MOD-130, done (`docs/decisions/mod/mod-130.md`; ANA-42 concluded, `docs/decisions/ana/ana-42.md`), workflows need MOD-124 and
  MOD-126.
  **Carried from MOD-115 (MOD-81):** cap the list width at about 160 columns so the detail takes the rest
  (the shell's `ListSize` has no maximum yet), wrap or scroll the Prompt pane (its rows end in `…` today),
  and fit the Runs grid (43 cells) to the 34-cell detail at 80 columns.
  ANA-36 §7.2 adds design input: `draft_update` as the new-item modal chat's tool, validated in the write
  tool.
- [ ] **MOD-120 - Graphs redesign: item, run and template graphs** (from the UI redesign review,
  `docs/ui-redesign-findings-2026-10-15.md` §5). `R-TUI-4`, `R-TUI-5`, `R-TUI-7`, `R-TUI-14`. All graphs on rataflow: zoom 1
  centred on what matters, keyboard and mouse pan and zoom, dotted background, nodes movable by drag
  or `M` without touching links (edges not reconnectable), `L` legend/labels, minimap, direction,
  `r` re-layout; the item graph top to bottom with requirements and typed links (refines, covered
  by, blocks, follow-up, relates to), Enter navigating; the run graph as the workflow carried out
  (prepare, pick, rounds, parts, collect; Enter by state: live chat, archived transcript, nothing);
  the requirements graph; the tmux wheel hint and its docs section. §5.4 of the findings lists the
  rataflow pitfalls (overlapping components, rank spacing 1, double fit requests, loop handles).
  **Amended by ANA-33 (2026-10-18, `docs/ANA-33.md` §7.10):** the run graph is built from the v2 snapshot's nodes
  and edges, the run's `run_plan` rows and the step rows, stage rows included; MOD-142 carries that data and the
  Runs step list. **Absorbs MOD-88**, which closes when it lands. MOD-115 is done (`docs/decisions/mod/mod-115.md`).
- [ ] **MOD-121 - Chat groups, coordinators and the htui agent** (from the UI redesign review,
  `docs/ui-redesign-findings-2026-10-15.md` §4.3). `R-TUI-6`, `R-AGT-11`, `R-ORCH-14`, `R-HIS-2`, `R-HIS-3`. The Chat tab lists
  every session in groups: the htui agent (in every workspace), the workspace coordinator, one per
  project, item runs, archived step transcripts (read-only, pinnable); an item run's chat is
  view-only while the agent works and writable when it asks; permissions answered with `a`/`A`/`r`.
  The htui agent itself: settings, Toolbox entries, agent rows, targets and the catalogue, acting
  without asking only on reads, catalogue updates and Toolbox additions. Overlaps MOD-103 (chat per
  session): settle together. MOD-115 is done (`docs/decisions/mod/mod-115.md`); the coordinator groups are blocked on MOD-136 (from ANA-34).
  ANA-36 §7.2 adds design input: name the htui agent's tool surface; a secret is entered through a TUI
  form, never passed as a tool argument.
- [ ] **MOD-123 - Settings redesign** (from the UI redesign review, `docs/ui-redesign-findings-2026-10-15.md` §4.5). `R-TUI-8`,
  `R-ORCH-15`, `R-ORCH-1`, `R-ENT-17`. Fields edit on their row with help beneath; `←`/`→` change a
  choice or toggle, saved at once; Connection renamed **Postgres**; Backlog › Hierarchy removed (its
  options are Backlog keys, MOD-119); new sections **Targets** (list, add through the htui agent,
  default), **Workflows** (light model chosen from the configured agents' models, run-time changes
  ask or automatic, default workflow) and **Catalogue** (source, last update, update now). **Amended by
  ANA-33 (2026-10-18, `docs/ANA-33.md` §7.6):** the Workflows section's run-time changes field is the
  `runtime_changes` default (`off`, `ask` default, `automatic`) that MOD-140 freezes into a run's bounds; a graph
  may override it (MOD-171). Overlaps
  MOD-109's surfaces: land beside it. MOD-115 is done (`docs/decisions/mod/mod-115.md`).
  **From MOD-43 (2026-11-18, `docs/decisions/mod/mod-43.md`, M1 Q5):** a machine's own `local` target row exists only
  after its first pick (`WriteStore::box_target` gets or creates it); a Targets surface that should offer every machine
  can call `box_target` for it.
- [ ] **MOD-124 - Toolbox tab and workflow editor** (from the UI redesign review, `docs/ui-redesign-findings-2026-10-15.md` §4.6).
  `R-TUI-7`, `R-ORCH-1`, `R-PRM-4`. The Toolbox tab with the kinds ANA-40 settled (`docs/decisions/ana/ana-40.md`; templates stay a
  group here, MOD-113), and the workflow template editor: a rataflow graph with loops drawn through
  side handles; `a` add, `e` edit (name, persona, agent or any agent, fan-out parts), `x` delete
  (confirmed, links rewired), `c` connect or drag from a step's handle (relation picker), `i` links
  or click a link (change, delete), right-click edits, `T` pins a target, undo/redo of every edit
  (`u`/`U`, `Ctrl-Z`/`Ctrl-Y`); runs keep the version they started with. **Amended by ANA-33 (2026-10-18,
  `docs/ANA-33.md` §7.10):** the workflow editor *is* MOD-141's shared step-graph component (one editor for every
  `step_graph`, whatever its scope); this item keeps the Toolbox shell and opens the editor on the library and the
  workspace's graphs. MOD-141 is done (`docs/decisions/mod/mod-141.md`): call `GraphEditorHost::open_by_id`
  (`crates/htui/src/ui/graph_editor/host.rs`), tested on all three scopes. Owed here from its M3 review (L1): a
  `StoreReply::GraphBody` carries no id, so a late `GraphBody(None)` or `Failed{"graph_body"}` from a replaced open
  can refuse a newer one; carry the requested id before opening by id twice. MOD-115 is done
  (`docs/decisions/mod/mod-115.md`); the generic binding is MOD-127 (done, `docs/decisions/mod/mod-127.md`), bundles are MOD-128.
- [ ] **MOD-126 - Light model setting and run-start workflow pick** (from ANA-40, `docs/ANA-40.md` §5.4, §8 P1).
  **Amended by MOD-164 (2026-11-13, `docs/decisions/mod/mod-164.md`):** the light-model key is built: app key
  `light_model` `{agent_id, model}` (`SettingKey::LightModel`, `resolve_light_model`) and its Settings > Prompt
  row; this item keeps only the workflow pick, reads that key, and may move the row to Settings > Workflows.
  `R-ORCH-1`, `R-ID-6`, `R-TUI-17`, `R-PRM-1`. One `app_setting` key `{agent_id, model}` (ANA-30 option B), a new
  setting kind with its validator, a Settings > Workflows field (MOD-123's surface), the fast-pick and rewrite
  prompts, and a `pick workflow` step recording the chosen workflow, a short reason and the model used. The pick
  is advisory and pinnable and needs no acceptance in auto mode; on model failure, no configured model or
  timeout it falls back to the Settings default workflow and then the kind's default graph, and the run never
  blocks. Amend the ANA-30 decision record (partial reversal) and MOD-98's wording. **Amended by ANA-33
  (2026-10-18, `docs/ANA-33.md` §7.11, `docs/decisions/ana/ana-33.md`):** the pick's home is a `role = 'stage'`
  row at position -3 (`node_key = 'pick'`), inserted in the `create_run` transaction with agent, model and usage,
  its record a `workflow_pick` document; the pick runs before `create_run` and is re-run after a crash. MOD-139 is
  done (`docs/decisions/mod/mod-139.md`): the `stage` role and position -3 (`node_key = 'pick'`) are reserved in
  `0029`; writing the row is this item's.
- [ ] **MOD-128 - Toolbox bundle entries with linked parts and probe status** (from ANA-40, §8 P4). `R-LATER-7`,
  `R-AGT-10`, `R-BOX-2`, `R-TUI-7`. A bundle record (Gortex, Headroom, Serena, Graphify) is one `tools` entry with
  linked parts, each toggleable alone, default-on for coding projects and switchable off per project; the box
  probe reports install, daemon and proxy status per part, which may need `box_probe_spec` beyond `kind:path`
  (unverified). "Coding projects" are those whose type has `project_type.coding` (shipped by MOD-146,
  `docs/decisions/mod/mod-146.md`). Not blocked: MOD-127 is done (`docs/decisions/mod/mod-127.md`: the generic
  binding and its `BindingKind`/`BindingRef` are the seam a bundle part attaches through) and ANA-39 is concluded
  (`docs/decisions/ana/ana-39.md`).
  **ANA-39 input (2026-11-17, `docs/ANA-39.md` §7.1, §7.4, §8 Q2, Q3):** each tool (gortex, serena, graphify,
  headroom) is one bundle entry whose parts are its component rows (Gortex: MCP server, daemon, later a hook), per
  ANA-40 §4.2 — not one bundle with the four tools as parts. Each entry carries a **role** (`reader`, `excerpt`,
  `architecture`, `compressor`) and whether it is the mandatory reader (Gortex). Defaults: Gortex on for coding
  projects; Serena and Graphify optional, **off** by default; Headroom optional, MCP route only, never a proxy.
  Per-entry catalogue data: pinned version range and preset, the tool names it expects, an `edit_tools` list, an
  `excerpt` command (MOD-180), per-tool hygiene env (7.4). Probe seed entries for the four tools; a **readiness
  probe** kind (not installed, not running, warming, wrong surface, ready) that never auto-starts a daemon; an
  installed-vs-latest column in the probe status. MOD-177 and MOD-180 build on it. **MOD-181 input (2026-11-17,
  `docs/decisions/mod/mod-181.md`):** Gortex's `readonly` preset publishes the legacy names (`read_file`,
  `search_symbols`, …, 145 tools; list in `.claude/plans/mod-181.probes/T3-results.md`), not `read`/`search`, so
  the row's expected names follow the preset. A configured LLM provider (daemon env or config, or a repo's
  `.gortex.yaml`) turns on `ask` and `search_symbols`' assist mode: surface it in the probe status.
  **MOD-179 (done, `docs/decisions/mod/mod-179.md`):** a bundle part names its install entry by key in
  `crates/htui-agent/src/install/tool/tools.json` (`gortex`, `serena`, `graphify`, `headroom`); the four probe
  seed entries exist (presence only for `serena` and `headroom`); a tool htui installed from an archive is on the
  box probe's `PATH` only, so a binding uses `box_tool.path`.
- [ ] **MOD-129 - Hooks, sub-agents and mods as run resources; plugin import into parts** (from ANA-40, §8 P5, P6).
  `R-SKL-4`, `R-TUI-7`, `R-ID-5`, `R-ID-4`. Capability flags on the agent registry row, per-run materialisation
  in an htui-owned location or by launch arguments (never into a managed repository), skip-and-record on mismatch;
  starts with a spike on loading mods per run under isolation, which is unverified. Then extend `R-SKL-4` import so
  a Claude Code plugin yields one bundle with skill, command, sub-agent, hook, MCP and mod parts. Blocked on
  MOD-128 (MOD-127 is done, `docs/decisions/mod/mod-127.md`). **ANA-39 input (2026-11-17, `docs/ANA-39.md` §7.2, §10):** an htui-owned PreToolUse
  hook (`gortex hook --agent <x>` speaks Claude, Codex, Gemini and Antigravity) is the route for a per-denial
  reason and for Read redirection in coding sessions. MOD-181 (`docs/decisions/mod/mod-181.md`) showed it safe
  for Edit while Read stays in the tool list: Edit's read check is off then. Removing Read in favour of an MCP
  reader makes Edit fail ("File has not been read yet"), and a path-scoped `Read(...)` deny also refuses Edit and
  Write.
- [ ] **MOD-177 - Coding sessions: frozen coding-ness and reader admission** (from ANA-39, `docs/ANA-39.md`
  §7.3, §7.5, §7.7, §8 Q5, Q6, Q8, Q11). `R-LATER-7`, `R-NF-2`. Resolve at run start, into the run snapshot beside
  `GraphSnapshot.toolbox`, whether the session is a coding session: the project's type has `coding`, the reader
  entry is not switched off for the project, and a repo root is in a language the reader indexes (repo-less and
  docs-only sessions are not). At admission run the reader's readiness probe on the target box (not installed, not
  running, warming, wrong surface, ready; "ready" = answers queries) and park the step with a card (install, start
  the daemon, run without, switch off for this project) after a ready deadline setting (default 120 s). Pin the
  reader's cwd or view to the step tree (`McpServer` has no `cwd` today); `gortex track` is a permission card once
  per repo and box. Record "run without", "not served: copy mode" and "reader lost" on the step. Ships before
  MOD-148 with "switch off" on the card. Blocked on MOD-128. **MOD-181 input (2026-11-17,
  `docs/decisions/mod/mod-181.md`):** `gortex mcp` started with its cwd in an htui locked worktree serves that tree
  (`exact:true`, `worktree:<id>` view), so a `cwd` on the binding pins the view. The first call waits about 10 s
  for the overlay. A session opened right after `worktree add` may answer `repo_not_tracked` (1 in 7): treat that
  as "warming" and retry. An untracked repo is refused, not auto-tracked. `gortex mcp` starts a daemon when none
  answers, and the daemon rewrites `~/.gortex/config.yaml` as worktrees come and go.
- [ ] **MOD-178 - Agent-row tool dialect and context deny set** (from ANA-39, `docs/ANA-39.md` §7.1, §7.2,
  §8 Q4, Q12). `R-AGT-5`, `R-MCP-4`, `R-LATER-7`, `R-ENT-13`. Move `claude::tool_names` into agent-row data
  (`tool_names`, `search_commands`, `extra_deny`), seeded for `claude-cli`, `claude` and `agy`. In a coding
  session add `deny_kinds: [search]`, deny the recursive search forms (`rg`, `ag`, `ack`, `git grep`, `xargs
  grep`, recursive `grep`/`egrep`/`fgrep`; `find`/`fd` kept) and `Agent(Explore)`, on the CLI argv, on Claude
  ACP's session options and as relay rules, behind a per-project "search deny" switch (default on) and only
  where the reader indexes the repo's languages; Read is kept. Bind Gortex read-only (`--tools readonly,-ask`):
  the entry's `edit_tools` join `McpServer.deny` when the step denies edits, memory and forge tools always.
  Settings shows each row's enforcement level (removed, rule-backed partial, steered only). Blocked on MOD-128.
  **MOD-181 input (2026-11-17, `docs/decisions/mod/mod-181.md`):**
  - **ACP:** `disallowedTools` in `isolation_meta`'s options works on adapter 0.75.0 and 0.108.0. The adapter
    appends its own `AskUserQuestion`.
  - **Command rules:** a rule is a literal word prefix, and colon and space forms behave the same, so
    `search_commands` must list each flag spelling. `grep -r` does not catch `grep -rn`; `grep -nr`, `grep -inr`
    and `grep -e x -r` slip through; `bash -c` matches no rule.
  - **No `Grep`/`Glob` tools** exist on Linux, so the `Search` inversion denies nothing there.
  - **Explore and subagents:** `Agent(Explore)` refuses the call but leaves Explore listed. Subagents inherit the
    deny.
  - **Account connectors:** the claude.ai connectors (`mcp__claude_ai_*`) survive isolation. Add
    `--strict-mcp-config` / `strictMcpConfig: true`, which keeps htui's server.
  - **Gortex:** `readonly` still carries memory reads (`query_memories`, `query_notes`, `distill_session`),
    `review`, `overlay_*`, `proxy_*`, `set_planning_mode` and `workflow`; deny them. Strip `GORTEX_TOOLS`, which
    overrides `--tools`. `ask` stays removed: it calls an LLM whenever the daemon or a repo's `.gortex.yaml`
    configures a provider.
  - **agy:** use `agy --settings '<json>' acp` (`agy acp` has no `--settings`). Deny strings are unvalidated.
    Whether the deny reaches the session is owed on the host:
    `python3 -I .claude/plans/mod-181.probes/gortex_agy.py --out /tmp/mod181/host-q4 q4live`.
- [ ] **MOD-180 - Command-backed excerpt provider** (from ANA-39, `docs/ANA-39.md` §6.6, §7.6). `R-PRM-1`,
  `R-PRM-3`, `R-ID-6`. A generic `ExcerptProvider` that runs a catalogue entry's declared excerpt command
  (placeholders, JSON mapped to candidates, confidence pointer, repo-prefix strip, one call per root, body on
  stdin or bounded, non-TTY fail-fast, 1,500 ms deadline); a ceiling below tier 1 (`MAX_PROVIDER_WEIGHT` is
  `TIER1_TOUCHED` today); `excerpt_pass` takes providers from the run's frozen toolbox, the Backlog preview from
  the resolved one; local box only, skipped and recorded in `ExcerptAudit.provider_set` on a remote target.
  Gortex `context -f json` seeded. Blocked on MOD-128 (and MOD-127's command kind).
- [ ] **MOD-140 - The planner's MCP tools and run-time changes** (from ANA-33, `docs/ANA-33.md` §7.6, §10). `R-MCP-2`,
  `R-MCP-1`, `R-ID-6`, `R-ORCH-1`. `plan_bounds`, `plan_submit` and `plan_status` in `htui-mcp`, with a fenced
  `run_plan` proposal writer in the `write_step_document` style; the `ToolScope` role and plan scope set in
  `open_tools` (and the chat constructors and test scopes); the shared plan validator, engine re-validation and
  admission after the session, refusal texts, `missing_output` when no proposal is valid. Run-time changes: the
  `runtime_changes` bound (`off`, `ask` by default, `automatic`) frozen from Settings > Workflows, `successors` plans
  from any step, the plan-approval park, hard-gated and `asks_you` nodes never bypassed; the read-only planner
  exposure through `deny_kinds` (verify adapter coverage, else a throwaway tree, §9). Coordinate with ANA-36 and
  MOD-112. MOD-139 is done (`docs/decisions/mod/mod-139.md`): admission (`admit_plan` takes a `proposed`
  revision ≥ 1), parts and integrate run; resolve refuses a planner agent (`NotRunnable::PlannerAgent`), a
  part-less divide (`NoParts`) and a non-`parts` plan scope (`PlanScope`) until this item lifts them. Owed here from
  MOD-139: `refuse_admission`'s end-to-end case (its M3 ruling R-2) and per-part personas (refused at admission).
  MOD-143 (done) stores a subgraph node's `planner` item source and refuses it at resolve until these tools exist.
- [ ] **MOD-142 - Runs pane for divided and planned runs** (from ANA-33, `docs/ANA-33.md` §7.10, §10). `R-TUI-4`,
  `R-ORCH-11`. `RunSummary` carries the decoded v2 graph and `run_plan` rows; the step list groups planner, parts and
  integrate as a tree with each part's key, agent and state, offline from the mirrored `role`, `parent_step_id` and
  `node_key`, and offers the plan-approval view at a planner gate; the judge layer, the `selected` mark and `s`
  appear only on a compete node. Amends MOD-120, whose run graph reads the same graph, plans and stage rows.
  MOD-139 is done (`docs/decisions/mod/mod-139.md`): the rows, `run_plan` and the integrate pre-merge report (an
  item note on the integrate step, not a column) exist; the list view does not need MOD-115.
  MOD-143 (done) adds child runs (`run.parent_run_id`, `run.parent_step_id`) and the `waiting` status; show a
  parent run with its child runs as a tree.
- [ ] **MOD-171 - Per-graph run bounds and the `runtime_changes` override** (from MOD-141's M2 plan,
  `.claude/plans/mod-141-m2-splits-palette-header.plan.md` M-1; ANA-33 §7.6, §7.8, §7.10). `R-ORCH-1`, `R-TUI-8`.
  ANA-33 says a graph may tighten the run bounds, never loosen them, and may override `runtime_changes`. Today
  `max_fan_out`, `max_agents_per_run`, `max_parallel_sessions`, `max_plan_revisions`, `max_child_runs` and
  `runtime_changes` are global `app_setting` keys frozen at resolve (`htui-orch` `graph.rs` `resolve_or_refused`).
  §7.8 places them on the project rung, and nothing stores a per-graph value. Add nullable `step_graph` columns
  (migration), carried by `GraphBody.graph` and written by `replace_graph`; resolve takes the minimum of the rung
  and the graph; the editor header (read-only after MOD-141 M2) edits them. Settle whether the project rung joins
  first (§7.8 against the code). MOD-140 reads the override; MOD-123 owns the global default.
- [ ] **MOD-172 - Part keys holding `/` or `@` are misread at run time** (from MOD-141 M2's review, finding B-M2).
  `R-ORCH-11`. The engine names a part step `{divided}/{key}` and reads the key back after the **last** `/`
  (`htui-orch` `divide.rs` `part_key`), so a key `api/v2` runs as `v2`: the run errors (`EngineError::Snapshot`) or
  silently runs a sibling part keyed `v2` (`engine.rs` `drive_parts`; `PartExhausted`, the integrate `PartTip` and the
  part note mislabel too). `part_phase_name` appends `@{rev}` past revision 0, so key `api@1` at revision 0 and key
  `api` at revision 1 share a phase name. MOD-141 M2's part form refuses both characters; nothing else does. Refuse
  them in `divide::admission_refusal` (a `RunFailure`, so planner-made plans are covered and resolve's
  `divide_refusal` picks it up; MOD-141's `notes` then mirrors it) and in the store's `phase_part` rules, or have
  the engine strip the known `{divided}/` prefix (divided names may hold `/`). Coordinate with MOD-140.
- [ ] **MOD-173 - New key defaults give way to existing user bindings** (from MOD-141 M2's review, finding C-L1).
  `R-TUI-10`. A new default chord that collides with a user's existing binding in a shared stack stops htui at
  start (exit 2): MOD-141 M2's `[graph_editor] open_part = alt-e` refuses a keys file binding `alt-e` to
  `[global] find`, which loaded before; M1's `alt-n`/`alt-d`/`alt-up`/`ctrl-z` defaults did the same. The
  give-way relief (`keys/validate.rs` `give_way`) covers only `since: 2` rows of a version-1 file, though
  `README.md:233-235` says a version-1 file's "newer default" gives way. Decide whether defaults added after
  keys format 2 give way (and how a user learns it), and correct the README.
- [ ] **MOD-174 - Graph editor polish: refused reads, row-filtered hints, part form scrolling** (from MOD-141 M2's
  review, findings C-L2, C-L3, C-L5). `R-TUI-8`. After a refused `GraphEditorSettings` read the header keeps
  "limits not read yet" (M1's `agents not read yet` has the same shape); the step form's list hints offer remove
  and order on the empty placeholder rows of both lists (candidates and parts), where they always refuse; the
  part form panel does not scroll like the step form's `fitted`. Polish across M1 and M2 alike.
- [ ] **MOD-183 - Graph editor form for subgraph nodes** (from MOD-143, `docs/decisions/mod/mod-143.md`). `R-TUI-8`,
  `R-ORCH-1`. MOD-143 stores a `subgraph` node (child graph id and item source on `step_graph_phase`) and the graph
  editor shows it read-only; a person can only author one through `replace_graph`. Add the node form: a child graph
  picker limited to the graphs the holder's scope may name (not override graphs, no graph holding a subgraph node),
  the item source (`children`; `planner` once MOD-140 lands), and the per-graph `max_child_runs` once MOD-171 stores
  it. Keys through the catalogue (MOD-124's contexts).
- [ ] **MOD-176 - Worktree resume without reflogs (`labels_between`)** (from MOD-125 M3, `docs/decisions/mod/mod-125.md`).
  `R-ORCH-16`. Resuming a stopped run retakes its worktrees without a reset (`Isolator::reacquire`) and refuses a
  checkout moved while stopped; `labels_between` tells an unmoved `htui/<W>` worktree branch point apart by its
  reflog. With reflogs off (`core.logAllRefUpdates=false`, or an expired reflog) every such resume is refused,
  and an unlabelled foreign move that a later branch point happens to mark is admitted. Record the branch point
  the stop left (e.g. the head at `settle_stop`) and compare against it instead of the reflog; tests with
  reflogs off and with a foreign move. Not blocked.

### Deferred backlog

- [ ] **MOD-175 - Qdrant collection admin calls get a longer client deadline than searches** (from TOOL-16).
  `R-STO-8`. `vector.rs::client_config` sets no timeout, so every call carries qdrant-client's default 5 s.
  Creating a collection and its five payload indexes (`ensure_collection`, reached from
  `QdrantIndex::connect`, `QdrantStore::connect` and htui-bench) takes about 0.13 s on an idle server but went
  past 5 s while TOOL-16's parallel gate loaded the box ("create collection: … Timeout expired"); the sandbox
  Qdrant took 7 s per create in 2026-09. A user's first index on a busy box fails the same way. Give the
  admin calls (exists, create, create index, update, delete) a longer deadline (e.g. 30 s) and keep searches
  and the probe on their short ones, so MOD-160's fail-open-cheaply search is unchanged. `ensure_collection`
  is already idempotent, so a retried connect repairs a half-made collection. Tests: TOOL-16's
  `testkit::qdrant_connect_to` retries the timeout today; it can go once this lands. Not blocked.
- [ ] **MOD-36 - Weighted agent assignment across fan-out candidates** (from MOD-4 milestone 4,
  OQ-7; ANA-21 is done, `docs/decisions/ana/ana-21.md`). `R-AGT-8`,
  `R-LATER-13`. **Deferred by the 2026-10-15 requirements review:** best-of-N fan-out is now the
  later-tier compete mode (`R-LATER-13`), and `R-ORCH-7` means divided work (ANA-33). ANA-33 left this
  item unchanged (`docs/decisions/ana/ana-33.md`): compete code stays and is tested through the v1 lift.
  Milestone 4 runs every candidate of a group on the
  one agent the walk selects (rival sampling). This item spreads candidates across the eligible
  agents by weight: a weighted `AgentSelector` (the seam milestone 4 leaves per-candidate) picks each
  `fanout_index`'s agent from the walk's eligible list using ANA-21's weights, so the judge compares
  different models on the same task. Slot 0 stays `eligible[0]` and only the rival slots are
  apportioned, so the priority order stands (`docs/ANA-21.md` §5.5, §7.2). Open points to settle in
  the plan: the prompt is assembled once
  per group, but token budgeting uses one agent's estimator (`TokenEstimator::for_agent`), so mixed
  families need either the tightest budget or per-candidate trimming, which breaks "identical prompt
  across siblings" (ANA-5 `:1870`); each candidate draws on its own agent's quota; the judge must not
  learn which model wrote which candidate (position-bias control extends to model-identity bias).
  **ANA-17 note (2026-09-25, `docs/decisions/ana/ana-17.md`):** the section framing is one frame for
  every model, so the estimator is the only thing a mixed-family group can diverge on. The function is
  `TokenEstimator::for_model` (keyed on a model id), not `for_agent`, and every production
  `PromptSpec` passes `TokenEstimator::DEFAULT` today (`htui-orch/src/engine.rs:4652`, `:5374`,
  `htui/src/preview.rs:306`), so choosing it per group or per candidate is new wiring.
  **MOD-23 note (2026-09-30, `docs/decisions/mod/mod-23.md`):** ANA-21 item 8's "MOD-23's editor
  surfaces `settings.weights`" moved here: the Settings > Agents edit form carries `settings`
  untouched, and a weights field is one more entry in its field list (plan D231).
  **ANA-24 note (2026-10-01, `docs/decisions/ana/ana-24.md`):** the seed `weights.sources` registry
  takes `docs/ANA-24.md` §5: `epoch-mirrorcode` (primary) and `arena-webdev`/`arena-agent` join the
  implement axis, `epoch-eci` is narrowed to `eci_scores.csv`, `tbench-4-0` stays blocked. Each
  dynamic source needs a parser under the fetch conditions of §6 (Arena from Hugging Face only, with
  a per-fetch licence check; Epoch keyed on `benchmark_metadata.csv`, never `*_external.csv`).
  **ANA-30 note (2026-10-14, `docs/decisions/ana/ana-30.md`):** the `haiku` alias now runs Haiku 5.5;
  seed the `claude`/`claude-cli` map with `claude-haiku-5-5` unscored (resolving through `*`) and no
  `haiku` key at 25 (`docs/ANA-21.md` §5.7 amendment).

- [ ] **MOD-3 - Diff tab + code explorer.** `R-LATER-1`. Later tier; needs its own ANA first.
- [ ] **MOD-5 - Issue tracker sync.** `R-LATER-2`. `IssueSync` trait, OneDev first. Since the
  2026-10-15 requirements review it is **two-way by field ownership** (each field has an owning side),
  no longer a downstream mirror. Later tier; needs its own ANA first.


### Tooling findings

- [ ] **TOOL-12 - hr sandbox: settings.json, agents, commands and hooks in ~/.claude stay writable from a run**
  (from TOOL-10, `docs/decisions/tool/tool-10.md`). TOOL-10 made `~/.claude/plugins` and `skills`
  read-only, so a run cannot install a plugin or write a mod. It can still write `settings.json` (hooks,
  `enabledPlugins`, `extraKnownMarketplaces` with a directory source on another shared path such as
  `~/.headroom`, `~/.serena`, `~/.cache/uv` or the run's project dir) and `agents/`, `commands/`, `hooks/`.
  Decide: a per-run copy of `settings.json` seeded at `up` (login and `/model` then stop flowing back), or a
  read-only bind plus a writable overlay for the few keys a run needs; and whether `agents/` and `commands/`
  go read-only too. Check what breaks in a run first (`/login` writes `.credentials.json`, which is a
  separate file). Not blocked.
- [ ] **TOOL-13 - Requirement-citation check in the workflow validator; backfill six write-ups** (from
  the 2026-10-14 requirements audit). `R-NF-4`. `validate-workflow-docs.sh`/`.ps1` reports 0/0 while
  `docs/decisions/ana/ana-13.md`, `docs/decisions/ana/ana-15.md`, `docs/decisions/ana/ana-19.md`,
  `docs/decisions/ana/ana-20.md`, `docs/decisions/mod/mod-29.md` and `docs/decisions/mod/mod-35.md`
  (and `docs/ANA-15.md`) cite no `R-` ID. Add a check: every open ANA/MOD line and every
  ANA/MOD write-up (ANA-1 and ANA-8 exempt, they predate REQUIREMENTS) cites at least one defined,
  non-withdrawn ID, and ranges such as `R-SEC-1..4` are written out so MOD-8's import scan can read
  them. Backfill the six write-ups and normalise the MOD-29, MOD-35 and TOOL-5 write-up headings
  to `# PREFIX-N - Title (status, date)`, which the validator also misses. Not blocked.
  **Requirements review (2026-10-15), `R-NF-4` amended:** the check covers **every prefix** (TOOL,
  CLEAN, NEXT, VAL as well as ANA and MOD), for open lines and write-ups alike. Backfill the write-ups
  that newly fall under it, or exempt items archived before 2026-10-15 if that list is long, and
  record which choice was made.
- [ ] **TOOL-18 - Dev Postgres backend crash under the parallel gate** (from TOOL-17; addresses
  R-NF-2). In a full test run one `htui-postgres` backend `exited with exit code 2` (the SIGQUIT exit),
  logging nothing before it; the postmaster reinitialises and ~430 Postgres cases fail `57P03` while it
  recovers. Seen 3 times under `cargo test` (TOOL-16, 2026-11-13) and in 2 of 7 nextest runs (TOOL-17),
  each time during a burst of `checkpoint starting: immediate force wait` (the checkpoint `DROP DATABASE`
  forces); never in 3 runs with diagnostic logging on (TOOL-16's recipe), so likely a timing race. Ruled
  out: `max_connections` (no `53300`; one clean run at 200), container memory (no limit, no signal 9),
  `/dev/shm` (1 GB, 1 %), disk (62 %), sweep contention (no stale databases). Run table and recipe:
  `docs/decisions/tool/tool-17.md`. Next: capture the dying backend (e.g. `log_min_messages = debug1`
  only around the drop path, or a reproducer that loops create/copy/drop at gate concurrency), then
  decide between a server setting and a testkit change; a delayed nextest retry is a mitigation, not a fix.

## Summary

| Area    | Open                                                                                     |
|---------|-------------------------------------------------------------------------------------------|
| ANA-N   | 4 (ANA-25 learned weights, ANA-31 agy isolation, ANA-32 warm-start measurement, ANA-41 project workflows) |
| MOD-N   | 71 (MOD-16 Windows verification, MOD-27 consult-mode spawn_subagent, MOD-75 agent question tool, MOD-44 container env, MOD-131 driven targets, MOD-134 forge adapter and credentials, MOD-135 close-out checklist, MOD-136 coordinator turns, MOD-145 folder repos and repo-less runs, MOD-148 per-type seeds, MOD-151 tool guidance, MOD-153 test results and presets, MOD-154 status requests, MOD-155 pending links and citations, MOD-156 document_patch, MOD-157 attachment tools, MOD-161 related items at draft time, MOD-162 retrieval benchmark, MOD-165 lesson detector, MOD-166 memory freshness, MOD-167 memory in Qdrant, MOD-168 global memory scope, MOD-169 memory measurement, MOD-46 NOTIFY streaming, MOD-47 control plane, MOD-48 config manager, MOD-88 item-graph flow mode, MOD-94 permission answers outside the TUI, MOD-98 summary phase, MOD-99 error-reporting endpoint, MOD-100 retention sweep, MOD-101 step exit code, MOD-102 workspace prompt scope, MOD-103 chat per session, MOD-104 identity bootstrap, MOD-105 claude login and install, MOD-106 primary repo, MOD-107 priority and labels, MOD-108 boxes and repos, MOD-109 settings surfaces, MOD-110 agents and quota, MOD-111 run control, MOD-113 prompt library, MOD-114 TUI notifications/coverage/attachments/editor, MOD-117 workspace components, MOD-118 requirements in Workspaces, MOD-119 Backlog redesign, MOD-120 graphs redesign, MOD-121 Chat groups and htui agent, MOD-123 Settings redesign, MOD-124 Toolbox and workflow editor, MOD-126 light model, MOD-128 bundles, MOD-129 hooks/sub-agents/mods run resources, MOD-140 planner tools and run-time changes, MOD-142 runs pane for divided runs, MOD-171 per-graph run bounds, MOD-172 part keys with / or @, MOD-173 new key defaults give way, MOD-174 graph editor polish, MOD-175 Qdrant admin deadline, MOD-176 worktree resume without reflogs, MOD-177 coding-session admission, MOD-178 agent-row deny set, MOD-180 command-backed excerpt provider, MOD-183 subgraph node form, MOD-8 import; deferred MOD-36 weighted assignment, MOD-3 diff, MOD-5 tracker, MOD-182 worker-box checkouts) |
| CLEAN-N | 0 |
| TOOL-N  | 3 (TOOL-12 sandbox settings hardening, TOOL-13 requirement-citation check, TOOL-18 dev Postgres crash) |
