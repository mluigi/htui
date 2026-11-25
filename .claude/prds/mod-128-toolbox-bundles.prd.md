# MOD-128 — Toolbox bundle entries with linked parts and probe status

> Routed as **PRD** by `/handoff-run MOD-128` (C2, C3 and C4 fired). Ultracode recommended for
> implement; accepted. Contract: `R-LATER-7`, `R-AGT-10`, `R-BOX-2`, `R-TUI-7`. Design:
> `docs/ANA-40.md` §4.2, §5.1, §5.3, §8 P4 (bundle = one `tools` entry with linked, individually
> toggleable parts) and `docs/ANA-39.md` §7.1, §7.4, §8 Q2/Q3 (one entry per tool, roles, defaults,
> catalogue data, readiness probe), all accepted 2026-11-17. Built on MOD-127 (generic binding,
> `mcp_server` kind), MOD-146 (`project_type.coding`), MOD-179 (tool install seed and Settings > Boxes
> `code tools` view), MOD-181 (Gortex facts). Neighbours: MOD-177 (freezes the reader into runs and
> parks on a missing one), MOD-178 (deny set, reads `edit_tools`), MOD-180 (excerpt provider, reads the
> `excerpt` command), MOD-129 (hooks; plugin import into bundles).

## Maintainer decisions (2026-11-24, this run)

- **D-A. Desired state only.** MOD-128 stores bundle entries, their parts and the on/off switches, and
  shows install and readiness status. It changes **no run**: no bundle part reaches a run's toolbox
  here. MOD-177 resolves the reader into the run snapshot together with its admission check, so Gortex
  never reaches a run without that check.

## Problem

ANA-39 made Gortex the mandatory code-context reader for coding sessions and named Serena, Graphify and
Headroom as optional tools. Today htui has no record of these tools as Toolbox entries: the only traces
are an install seed (MOD-179) and presence-only box-probe entries. There is nowhere to say "Gortex is on
for this project, Serena is off", nowhere to see that a tool's MCP server, daemon and binary belong
together, and no way to learn whether a box's Gortex is actually ready to answer (installed but daemon
down after a reboot, still indexing, or serving the wrong tool names). MOD-177, MOD-178 and MOD-180 all
need this data and cannot start without it.

## Evidence

Facts read from the tree on 2026-11-24 (`hr/MOD-128`, base `2c73105c`); the plan fact-check re-checks
each.

- **Toolbox kinds today**: the Skills tab has five views — templates, skills, MCP servers, commands, env
  presets (`View` in `crates/htui/src/ui/tabs/skills/mod.rs`). No `tools` group.
- **Bindings**: `BindingKind`/`BindingRef` cover skill, MCP server, command, env preset
  (`crates/htui-core/src/model/skill.rs`); five levels global < workspace < project < item kind <
  phase, most specific wins (MOD-127).
- **Coding-ness**: `ProjectType.coding` exists, its doc names MOD-128 as a reader
  (`crates/htui-core/src/model/hierarchy.rs:99-122`).
- **Install data**: `crates/htui-agent/src/install/tool/tools.json` keys `gortex`, `serena`,
  `graphify`, `headroom` (sources, licence, latest read, probe tool name). MOD-179 D-A: bundle parts
  point at these keys.
- **Box probe**: `crates/htui-agent/src/box_probe/spec.json` knows tools by `kind: path` only;
  `gortex` and `graphify` carry a version pattern, `serena` and `headroom` are presence only.
- **Settings > Boxes `code tools`** already shows installed vs latest and installs/updates (MOD-179 M2),
  local box only.
- **Gortex facts (MOD-181)**: the `readonly` preset publishes the legacy names (`read_file`,
  `search_symbols`, …); `gortex mcp` **starts a daemon itself** when none answers; `GORTEX_TOOLS`
  overrides `--tools`; a configured LLM provider turns on `ask` and `search_symbols`' assist mode.

## Users

- **Primary**: the person running htui who sets up coding projects and boxes — deciding which
  code-context tools a project uses and checking, before an unattended backlog, that each box's reader
  is ready.
- **Not for**: agents at run time (no run reads this item's data until MOD-177); remote-box readiness
  (local box only here, as MOD-179's install surface is).

## Hypothesis

We believe **one Toolbox entry per code-context tool, with its parts linked and switchable, and a
readiness probe that never starts anything** will **give a person one place to choose and check the
code-context tools** for **anyone running coding projects**. We'll know we're right when the Toolbox
shows Gortex on and Serena, Graphify and Headroom off for a coding project, a person switches an entry
or a part off for one project and sees it stay off, and the local box's Gortex reads as not installed,
not running, warming, wrong surface or ready without any daemon being started by the check.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Seeded entries in a fresh store | 4, with role, reader flag, default and parts | store conformance test (Pg and mem) |
| Effective default for a coding / non-coding project | Gortex on / all off | resolver unit tests over `project_type.coding` |
| A part deleted on its own while its entry owns it | refused | conformance test |
| Readiness states reachable | all five | readiness-probe tests with a fake tool |
| Daemons started by the readiness probe | 0 | test: probe against a fake whose "start" path fails the test |
| Code change to add a fifth bundle entry | 0 lines of `src/` | a test-only catalogue entry loads end to end |

## Scope

**MVP**

- A catalogue of bundle entries as data, one per tool (`gortex`, `serena`, `graphify`, `headroom`), each
  with: role (`reader`, `excerpt`, `architecture`, `compressor`; an entry may carry more than one),
  mandatory-reader flag (Gortex), default (Gortex on for coding projects; the other three off), its
  parts, its install-seed key, the languages it indexes, a version range and tool preset, the tool names
  it expects, an `edit_tools` list, an optional `excerpt` command, and its hygiene env (ANA-39 §7.4).
- Parts are real Toolbox rows in their own group (the Gortex MCP server is an `mcp_server` row,
  `gortex mcp --tools readonly,-ask`) marked "part of <entry>", which cannot be deleted on their own
  while the entry owns them; parts with no Toolbox kind (the Gortex daemon, the binary) are
  observed-only parts.
- Switches: an entry on or off per project, and each part on or off per project; the effective state is
  the project's switch, else the catalogue default for the project's type (off for a non-coding type).
  Toggling an entry toggles its parts.
- A Toolbox `tools` view listing the entries with their parts, role, effective state for a chosen
  project, and the probe status of the local box.
- A readiness probe kind as catalogue data (a declared command, a deadline, expected outcomes) mapping
  to not installed / not running / warming / wrong surface / ready, run on demand, **never starting a
  daemon**; the configured-LLM-provider fact surfaced beside it; installed vs latest shown beside it.

**Out of scope**

- Any change to what a run receives — D-A; MOD-177.
- Admission check, park-and-ask card, "start the daemon" action, `gortex track` card — MOD-177.
- The context deny set, `edit_tools` applied to `McpServer.deny` — MOD-178.
- The excerpt provider that runs the `excerpt` command — MOD-180.
- Headroom's proxy route — never offered (ANA-39 Q3); Headroom is MCP only, so there is no proxy status.
- Serena's htui-owned context YAML and Graphify's route choice in runs — ANA-39 phase 3.
- Readiness of remote boxes and targets — MOD-177 runs readiness at admission on the target.
- Hand-editing bundle definitions (catalogue-supplied, ANA-40 §4.2); plugin import into bundles —
  MOD-129.
- The Toolbox redesign itself — MOD-124.

## Delivery Milestones

<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Bundle entries and switches in the Toolbox | The four entries exist in every store with roles, defaults and linked parts (Gortex's MCP server a real, undeletable-alone row); a person sees them in a Toolbox `tools` view and switches an entry or part off for one project; the effective state follows the project's type. | complete | `.claude/plans/mod-128-m1-bundle-entries.plan.md` |
| 2 | Readiness probe and probe status | The local box's status per entry and part — installed vs latest, readiness (not installed, not running, warming, wrong surface, ready), LLM provider configured — shown in the `tools` view and Settings > Boxes, refreshed on demand, never starting a daemon. | complete | `.claude/plans/mod-128-m2-readiness-probe.plan.md` |

## Open Questions

- [x] Does MOD-128 make a bundle part reach runs — D-A (no).
- [x] Which Gortex command reads daemon state without starting a daemon — `gortex daemon status --format json
      --loading-wait 0`: exit 0 with `ready`/`version` when a daemon answers, exit 1 and nothing created when none
      does (M2 plan C1, C2). Warming (`ready:false` or exit 75) is mapped but not shown without starting a daemon
      (C3, owed on the host).
- [x] How "wrong surface" is checked without spawning `gortex mcp` — it is not: `gortex mcp --proxy` also starts a
      daemon, and `gortex tools list/describe` follows the daemon's own preset (M2 plan C5-C7). Wrong surface is the
      version range only; the session-level tool-name check belongs to MOD-177.
- [x] How a configured LLM provider is detected — not from outside the daemon (M2 plan C8, D7): an environment variable
      and a `llm:` line in the user config are read, and the view says "not seen here", never "not configured".
- [x] Whether switches reuse MOD-127's binding levels or a project-only switch — project-only (M1 plan D8).

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A readiness command starts a daemon as a side effect | Medium | High (`R-NF-2`) | fact-check probe; the probe runs only declared, verified-safe commands; a test fails on any start path |
| Gortex renames tools or presets again | Medium | Medium | expected names and version range are catalogue data; mismatch reads "wrong surface" |
| Seeding real `mcp_server` rows collides with a user's own row named `gortex` | Low | Medium | plan decides the collision rule (refuse, or adopt with a marker) and tests it |
| Snapshot churn in the Skills tab (new view, view cycle) | High | Low | full insta run; snapshot moves listed per task |
| New migration moves count pins | High | Low | known list (memory: new migration moves count pins) folded into the task's check |

---
*Status: DRAFT — requirements only. Implementation planning pending via /plan.*
