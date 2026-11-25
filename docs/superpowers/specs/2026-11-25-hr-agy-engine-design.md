# hr sandboxes on two engines: Claude Code and agy

Status: design, approved for planning once the maintainer signs off. Date: 2026-11-25.

## Intent

With Claude Code alone, the maintainer's weekly Claude limit runs out between Tuesday and Friday, and
few HANDOFF items get finished in a week. Antigravity CLI (`agy`, Google) has its own quota. The goal is
**more items finished per week** by letting the hr workflow (`scripts/hr` sandboxes running
`/handoff-run`) use agy as well as Claude, with the same results: commits on `hr/<ITEM>`, the same
HANDOFF/DECISIONS bookkeeping, collected by `scripts/hr collect` as today.

agy must get every tool the Claude sandbox has wherever an agy equivalent exists.

## Goals

1. **Four modes**, all from the same sandbox:
   - Claude only (today's behaviour, unchanged by default);
   - agy only;
   - Claude orchestrating, with some stages run by agy;
   - agy orchestrating, with some stages run by Claude.
2. **Run to the end on quota exhaustion.** A run continues while at least one engine has quota:
   a stage whose engine runs out is re-run on the other engine, and an orchestrator that runs out is
   replaced by the other engine, which resumes from committed state.
3. **Milestone rule kept.** By default a run stops after one milestone (current rule). An option makes
   it continue through every remaining milestone of the item to close-out.
4. **Tool parity** for agy inside the sandbox (see the parity table).

## Non-goals

- No change to what an item run produces or to the bookkeeping law (`.claude/rules/workflow-docs.md`).
- No pushing, ever (unchanged).
- No use of agy's `/swarm` or `/teamwork` (the agent is no longer offered swarm; it multiplies quota use).
- No Windows support for the new parts (`scripts/hr` is Linux-only already).

## Anti-goals (would be a failure even if it works)

- Claude-only runs getting more expensive or behaving differently when nothing new is configured.
- A run in a sandbox being able to change what runs in the maintainer's next **host** agy session
  (agy plugins, hooks, settings, config written from inside a run). The existing Claude residuals
  (`~/.claude/settings.json`, `agents/`, `commands/`, `hooks/` read-write, listed under "Known
  residuals" in `docs/hr-sandbox.md`) are out of scope and stay as they are: changing them would change
  Claude-only runs.
- Silent quality drops: every engine/model substitution is printed in the run's log and in the
  done-report.
- Burning Claude Opus quota inside agy: agy's Claude models hit their limits fast and are not used
  by default.

## Models (decided by the maintainer)

- **agy orchestrator:** the Orchestrator mode, **planner Gemini 4 Neon at Medium effort, executor
  Gemini 4 Hydrogen at High effort**, always. Never Gemini 3.8 Flash. Passed per session by
  `scripts/hr` (`agy --settings`, never saved), so host settings stay untouched.
- **agy stages** (implementer, verifier, architect, plan fact-check) inherit, which under the
  Orchestrator means the executor model, Hydrogen High. Platform fact (agy 1.5.17, issue
  google-antigravity/antigravity-cli#1710): subagent `model:`, `invoke_subagent` and `run_workflow`
  accept only `inherit|pro|flash|flash_lite`, and `pro`/`flash` both resolve to Hydrogen.
- **agy reviewer: Gemini 4 Neon**, never Hydrogen. Because subagents cannot be pinned to Neon, the
  reviewer always runs as a headless `agy -p --model gemini-4-neon-high` process (High effort: one
  notch above the planner; *builder's call made by the designer, maintainer may lower to medium*).
- **agy's Claude models (Opus/Sonnet 5.5) are not used by default.**
- **Claude stages** keep today's model resolution (`--model`, `HR_MODELS`, `workflow-config.json`
  `models`) when they run as native subagents of a Claude orchestrator.
- **Headless children with no model named** (maintainer's decision for Claude; designer's for agy):
  - a `claude -p` child (a Claude stage under an agy orchestrator, or an agy stage falling back to
    Claude) runs on **Sonnet 5.5**, to spare the weekly Claude limit; `reviewer=claude:opus` names Opus;
  - an `agy -p` child (an agy stage under a Claude orchestrator, or a Claude stage falling back to agy)
    runs on the **Orchestrator preset** above (Neon Medium planner, Hydrogen High executor), except the
    reviewer, which runs on Neon High.

## How the maintainer uses it

```
scripts/hr up MOD-42                       # unchanged
scripts/hr attach MOD-42                   # Claude orchestrates (as today)
scripts/hr attach MOD-42 --agy             # agy orchestrates
HR_STAGES=implementer=agy scripts/hr attach MOD-42           # Claude drives, agy implements
HR_STAGES=reviewer=claude:opus scripts/hr attach MOD-42 --agy # agy drives, Claude reviews
scripts/hr attach MOD-42 --unattended [--agy] [--to-end] [--wait-reset]
scripts/hr attach MOD-42 --watch           # follow an unattended run's log
```

- The engine is chosen **at attach**, not at `up`: an item started with Claude can be re-attached with
  `--agy` when the Claude limit hits, and vice versa.
- `--agy --shell` behaves like `--shell`; the gum menu offers the agy choice.
- `scripts/hr ls` shows the engine an unattended run is currently on.

## Stage engines

Stages are the existing ones: `plan`, `architect`, `implementer`, `verifier`, `reviewer`. Each gets an
**engine**, `claude` or `agy`, optionally with a model: `implementer=agy`,
`reviewer=claude:opus`, `reviewer=agy:gemini-4-neon-high`.

Resolution, first hit wins, mirroring today's model resolution:

1. `--stage <stage>=<engine>[:<model>]` on `/handoff-run` (repeatable) — this run only;
2. `HR_STAGES` environment variable, comma-separated; forwarded into the sandbox by `scripts/hr attach`
   like `HR_MODELS`;
3. `.claude/workflow-config.json`, key `stages`;
4. default: the orchestrator's own engine, except the agy reviewer default above.

`HR_MODELS` keeps working; for a stage that runs on Claude it still supplies the model when
`HR_STAGES` names none. Unknown stage/engine/model = usage error, never a guess. The resolved table is
printed in the routing verdict (`Engines: implementer=agy (HR_STAGES), reviewer=agy:neon-high (default),
others claude`).

### How a stage runs

- **Same engine as the orchestrator, model pinnable natively:** a native subagent — `Agent` in Claude,
  `invoke_subagent` in agy. No headless overhead.
- **Other engine, or a model the engine cannot pin natively (agy + Neon):** a headless child through one
  shared helper, `scripts/hr-stage` (name is the builder's call):
  - input: engine, model, a brief file, the checkout dir, an output path;
  - runs `claude -p` or `agy -p` with permissions skipped, the brief as the whole task, structured
    (JSON) output;
  - writes the child's final report to the output path;
  - exit codes distinguish **ok**, **quota exhausted** (with the reset time when the CLI reports one),
    and **other failure**.
- **Workflow fan-out:** a task list whose implementers run on the orchestrator's engine uses that
  engine's workflow tool — Claude `Workflow` with `task-lane.js`, agy `run_workflow` with a Python twin
  of it (same args, same phases: implement, verify by exception, one repair). Tasks whose stage crosses
  engines are not run as workflow agents that shell out (that would spend orchestrator tokens on a
  relay); they run as `hr-stage` processes, serially per lane as today. *Designer's call; the builder
  may refine the mechanics.*

## Running to the end

### Stage fallback (inside a session)

**Opt-in only** (maintainer's decision): automatic engine fallback applies only to runs that already
use agy — attached with `--agy`, with any stage on agy through `--stage`/`HR_STAGES`/`stages`, or
`--unattended`. A Claude-only run with nothing configured keeps today's behaviour exactly: a stage that
fails on quota is reported and re-run only after the maintainer agrees, and no agy preflight runs.

When `hr-stage` (or a native subagent) fails with quota exhausted, the orchestrator re-runs that stage
**on the other engine** with the same brief, automatically, and records the substitution in the log and
the done-report. Work is committed task by task, so a cut-off task resumes (`resume: true` in lane
terms).

This replaces, for engine exhaustion, today's rule that a stage failing on its model is re-run only
after the maintainer agrees. That rule stays for a same-engine model override (e.g. `HR_MODELS`
implementer=sonnet failing): *designer's call — a model comparison is still spoiled by a silent
fallback, an engine quota running out is not a comparison.*

If the other engine is also out, the stage falls back to the orchestrator's own engine; if that is out
too, the session is ending anyway (see below).

### Orchestrator fallback (unattended mode)

An interactive session that runs out of quota just dies; nothing inside it can recover. So
`--unattended` runs a **supervisor** inside the container (detached, survives the attach terminal
closing):

- it runs the orchestrator headless: `claude -p "/handoff-run <ITEM> …"` or the `agy -p` equivalent,
  with the agy Orchestrator settings above;
- on a quota exit it relaunches the same command on the **other** engine; the new orchestrator resumes
  from the run state file and committed work;
- when both engines are out: with `--wait-reset` it sleeps until the earliest reported reset and
  continues; without it, it stops cleanly;
- it stops at the end of one milestone (default) or at item close-out (`--to-end`);
- it stops and waits when the run needs the maintainer (a selection tie, any question `/handoff-run`
  would ask): the question is written to the run state and the supervisor exits in state
  waiting-maintainer;
- **one orchestrator per run, always** (designer's call): a lock in the run dir is held by whichever
  orchestrator is live, supervised or interactive. While a supervisor runs, a plain `attach` refuses and
  names `--watch` (follow) and `--takeover` (stop the supervisor at its next safe point, then open an
  interactive orchestrator that resumes from the run state). An interactive `attach` on a run in
  waiting-maintainer opens an interactive orchestrator that resumes from the run state and asks the
  pending question; `--unattended` later hands the run back to a supervisor;
- its log goes to the run dir; `attach --watch` tails it; `ls` shows the current engine and state
  (running, waiting-reset, waiting-maintainer, done, stopped).

### Run state file (resumability)

Today resumption relies on commits and the HANDOFF phase note, written only at milestone end. For an
engine to take over mid-milestone, `/handoff-run` writes its position after every step to a state file
in the run (location is the builder's call; it must not be committed, and must survive a container
restart — e.g. under the run dir): item, current step, route verdict, resolved engines, plan and brief
paths, task list with done/cut-off status, pending question if any. A starting orchestrator that finds
one resumes from it instead of starting over. *Designer's call: required for any safe handover.*

## The skills

`/handoff-run` (and `handoff-add`, `plan`, `plan-prd` where they use engine-specific tools) become
engine-aware: one skill, with the engine-specific mechanics in clearly marked sections or a reference
file per engine — not two diverging copies. Mapping:

| Claude Code | agy |
|---|---|
| `Agent` (subagent) | `invoke_subagent` |
| `Workflow` + `task-lane.js` | `run_workflow` + Python twin |
| `AskUserQuestion` | agy's own question flow (unattended: run state, above) |
| `model: sonnet/opus` on a stage | tiers only; Neon via `hr-stage` |
| `Skill` | agy skills (already discovered via `.agents/skills.json`) |
| `.claude/rules/*` path rules | `.agents/rules/*` `model_decision` wrappers (already committed) |

`references/routing.md`'s shape table gains the engine dimension (an implementer on another engine rules
out the inline shape, as a model override does today).

The item-run rules are unchanged on every engine: no full gate, targeted tests for changed crates,
incremental commits, stop after one milestone unless `--to-end`.

## The sandbox (`scripts/hr`, `docker/hr/compose.hr.yaml`)

- **Both logins on every attach:** the container mounts `~/.gemini` alongside `~/.claude`, so any mode
  works from any session.
- **`~/.gemini` threat model mirrors `~/.claude`'s:**
  - shared read-write: the login (OAuth token files) and what agy must write to work;
  - masked per run (tmpfs or empty file): other projects' conversations, history, brain, knowledge,
    caches, remote-control state — the run sees only its own;
  - read-only: `~/.gemini/config` (plugins, hooks, MCP config, skills.json, rules), `claude-sync`.
    A plugin or hook a run wrote would otherwise run in the maintainer's next host agy session.
  - The builder probes which paths agy 1.5.17 writes at run time and documents each mount's reason in
    the compose file, as the `~/.claude` mounts are.
- **agy binary:** already reachable (mise installs are mounted); `resolve_mise_path` adds it.
- **agy's own settings** (`~/.gemini/antigravity-cli/settings.json`, which holds a `statusLine` command
  and permissions) are a **per-run copy** seeded from the host's at `up`/attach; the host file is never
  writable from a run. `antigravity-cli/plugins` and `antigravity-cli/bin` are read-only.
- **MCP servers for agy match Claude's effective set for this project** (designer's call): today that
  is gortex only (the seed `claude.json` disables the rest for htui). Each run gets a filtered
  `mcp_config.json` laid over the read-only `~/.gemini/config`, generated from the same source as the
  Claude seed. Host-only servers (coolify on the maintainer's domain, kandev on 127.0.0.1, `npx`-based
  ones with no Node in the image) are not exposed to a run.
- **Gortex guard** runs before agy exactly as before Claude.
- **Headroom** (an Anthropic proxy) applies only to Claude processes, orchestrator or child.
- **Preflight:** only for runs that use agy (`--agy`, any stage on agy, `--unattended`), it checks on the host that
  `~/.gemini/claude-sync/sync.py` output is current (e.g. a dry-run reports no changes) and refuses with
  the command to run if not.
- `HR_STAGES` is forwarded like `HR_MODELS`.

## Tool parity for agy (in the sandbox)

| Tool | Under agy |
|---|---|
| Gortex MCP + enforcement hook | via `claude-sync` (`gortex_shim.py`) |
| other MCP servers | per-run filtered `mcp_config.json`, same set as the Claude seed for htui |
| graphify, workflow skills, htui skill | skills (`skills.json`, `.agents/skills.json`, plugin) |
| superpowers | native agy plugin; SessionStart via `claude_hook_adapter.py` |
| code-architect, rust-reviewer agents | `claude-sync` converted agents |
| repo path rules | `.agents/rules/` (committed) |
| project instructions | `AGENTS.md` (agy reads it via `claude-sync` rules / natively) |
| Workflow tool | `run_workflow` + Python `task-lane` twin |
| Claude auto-memory (`MEMORY.md` + files) | **new:** loaded for agy as an always-on rule (generated include of the memory index; gotchas matter to agy too) |
| remember plugin | not available (Claude-transcript based) |
| headroom | not applicable |
| token-usage report (`token-usage.py`) | extended to agy conversations if their usage is readable; otherwise reported as unknown |

## Constraints and facts the builder relies on

- agy 1.5.17; `~/.gemini/claude-sync/README.md` lists probed agy behaviour (hook protocol, empty
  PreToolUse output denies, rule triggers, skill discovery).
- agy Orchestrator settings: saved under `"orchestrator"` in `~/.gemini/antigravity-cli/settings.json`
  and accepted by `--settings`; the exact key shape (planner/executor model and effort) is **to be
  probed** by the builder; `agy --model "Orchestrator (Neon)"` is the fallback if per-role effort cannot
  be set headlessly.
- agy print mode: `-p`, `--output-format json|stream-json`, `--dangerously-skip-permissions`,
  `--print-timeout`; weekly-quota errors stop the turn at once (changelog), so exhaustion is detectable.
- Claude print mode: `claude -p --output-format json`; usage-limit exhaustion must be detected from its
  output/exit status — **to be probed**.
- Tests: `tests/hr/hr.bats` stubs docker (`HR_DOCKER`); new attach paths, the preflight and the
  supervisor's engine switching get bats coverage with stubbed `claude`/`agy`.
- Docs: `docs/hr-sandbox.md` (user guide and threat model), `.claude/skills/handoff-run/SKILL.md`,
  `references/routing.md`.
- Live verification (one small item in each of the four modes, plus a forced quota switch) is the
  maintainer's, on the host.

## Left to the builder

- Names: `hr-stage`, the run state file and its location, the supervisor script.
- The Python `task-lane` twin's internals.
- How the engine-specific parts of the skills are split (sections vs reference files).
- Exact `~/.gemini` mount list, after probing.
- How the memory index is exposed to agy (generated rule vs include).
- Phasing into milestones (suggested: M1 sandbox + `--agy` + agy-only mode; M2 stage engines +
  `hr-stage` + mixed modes; M3 unattended supervisor + fallback + run state).
