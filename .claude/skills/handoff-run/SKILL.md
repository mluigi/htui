---
name: handoff-run
description: "Run a HANDOFF.md item through its full lifecycle from one command: select (explicit ID, or `next` to resolve the logically next item and ask the maintainer on a tie), route (PRD/plan/ANA) and take the recommended path without a confirm, execute the chain (plan-prd, plan, then the cheapest implementation shape that fits: inline on the main thread, plain implementer agents, or the task-lane workflow; configured reviewer), then apply HANDOFF/DECISIONS bookkeeping per workflow-docs.md and validate it. Trigger: /handoff-run <ITEM-ID>|next [--dry-run]."
---

# /handoff-run

One command per HANDOFF item lifecycle. Auto-chain with the maintainer present — the run stops only to ask a question (listed under Hard rules); it never
waits for a plain confirm of the selection, the route or the plan.

## Usage

```
/handoff-run MOD-4            # route + execute full lifecycle, no confirms (stops only on questions)
/handoff-run next             # pick the logically next item, then the same lifecycle
/handoff-run ANA-5 --dry-run  # routing verdict only, nothing executes
/handoff-run next --dry-run   # selection block + routing verdict only, nothing executes
/handoff-run MOD-4 --model implementer=sonnet                      # one stage on another model, this run only
/handoff-run MOD-4 --model implementer=sonnet --model verifier=haiku
```

## Stage models

Each stage runs on the session model unless a model is set for it. Stages: `plan` (plan drafting),
`factcheck` (the plan fact-check of step 3.5), `architect`, `implementer` (implementers and repairs), `verifier`, `reviewer`. Values: `sonnet`,
`opus`, `haiku`, or `inherit`. Resolution, first hit wins:

1. `--model <stage>=<model>` on the command (repeatable) — this run only.
2. The `HR_MODELS` environment variable, same pairs comma-separated (`implementer=sonnet,verifier=haiku`).
   `scripts/hr attach` forwards it into a sandbox, so `HR_MODELS=implementer=sonnet scripts/hr up MOD-4` sets a
   run's models from the host.
3. `.claude/workflow-config.json`, key `models` (`{"implementer": "sonnet"}`; `null` or absent = inherit) — the
   repo default under Claude Code. Under agy the repo default is the key `models_agy` (tiers), and `models` is not read.

An unknown stage or model name is a usage error: stop and say so, never guess. Print the resolved table in the
routing verdict (step 2) on a line `Models: implementer=sonnet (--model), others inherit`, so the maintainer
sees what each stage runs on. Apply it by passing `model` on that stage's `Agent` call, and `args.models` to
`scripts/task-lane.js`; a stage that inherits gets no `model` at all. An `implementer` model rules out the inline
shape (step 4), which runs on the session model. The selection subagent of step 1.5 is not a
stage and keeps its own rule. A stage that fails on its model (quota, 402) is reported and re-run on the session
model only after the maintainer agrees: a silent fallback would spoil the comparison the override was for.

## References (load per phase, not all up front)

- `references/selection.md` — `next` only: candidate set, eligibility, ranking, ambiguity rule
- `scripts/next-item.sh` / `.ps1` — `next` only: pre-filter computing the machine half of selection (candidate table,
  verified blocked-on links, in-flight/dependent facts, tie flag); judgment calls stay with `selection.md`
- `references/routing.md` — decision table, verdict format, override rules
- `references/lifecycle.md` — bookkeeping procedures (open / phase note / close-out)
- `references/ecosystem-survey.md` — wrap-vs-fork record (build-time, not needed at run time)
- `scripts/next-item-id.sh` / `.ps1` — the owned-ID mint, run whenever a path spawns a new item (lifecycle P0)
- `scripts/hr-mint` (repo root, Linux) — the leased mint; P0 mints through it whenever `scripts/hr-mint --leasing`
  exits 0 (always in a sandbox; on the host once `scripts/hr up` has been used). User guide: `docs/hr-sandbox.md`
- `scripts/task-lane.js` — the Workflow-tool script for the implementation phase (step 4); its header documents `args`
- `scripts/brief-pack.py` — prints a brief plus the current source of the symbols its `context` blocks name (an
  implementer's first command); `--check` lists entries that do not resolve (the main thread, after writing briefs)
- `scripts/lanes.py` — groups a plan's tasks into lanes that can run side by side, from the briefs' **Depends on**
  and **Files** bullets (step 4, "Parallel lanes")
- `references/agent-reading.md` — the reading-rules block pasted into every hand-started agent's prompt (planner,
  fact-check, architect, reviewer), so no agent learns the Gortex hook by being refused
- `scripts/task-check.py` — one command for a task's tests, clippy (both feature sets) and rustfmt on its crates,
  printing only failures; `--brief` reads the commands from the brief's **Check** bullet
- `references/engine-agy.md` and `scripts/task_lane.py` — agy only (see Engines): the agy mechanics per step, and the
  `run_workflow` twin of `task-lane.js` (same `args`, prompts and control flow; models are agy tiers)
- `scripts/token-usage.py` — token usage per item, stage, task and model from the session transcripts (on demand; not part of close-out)
- `scripts/run-profile.py` — why a run cost what it did, per stage: what agents read and through which tool, turns
  before the first edit, cargo calls, hook refusals (on demand; its header holds the 2026-11-26 baseline)
- `scripts/validate-workflow-docs.sh` / `.ps1` — structural validator, run at close-out
- Law: `.claude/rules/workflow-docs.md` (auto-loads when workflow docs are touched)

**On Windows every script above is the `.ps1`, never the `.sh` — including the ones git runs for
you.** The two variants are kept behaviourally identical, so this is not a preference: bash
subprocesses stall or die on fork on this box (`0xC0000142`), and a `.sh` reached through a git hook
fails as a **hang** rather than an error, so it reads as a slow commit instead of a broken one.
Measured 2026-08-21: a `docs(...)` commit staging `HANDOFF.md` ran **>2 min and was killed** with the
bash-installed `pre-commit` hook, and **1.3 s** after re-running
`pwsh install-workflow-hooks.ps1` (which writes `pwsh` call sites into `.git/hooks/`). Install the
hooks with the `.ps1`, and when a commit hangs, check `.git/hooks/pre-commit` for a `bash` call
before suspecting anything else.

**Enforced since MOD-43 M3, not merely documented.** All four `.sh` entry points
(`install-workflow-hooks`, `validate-workflow-docs`, `next-item`, `next-item-id`) detect a Windows
shell — `uname -s` reporting `MINGW*`/`MSYS*`/`CYGWIN*` — and
**exit 2 naming the `.ps1` to run instead**. The installer is the one that matters most: the hooks
*it* generates call `bash …/*.sh`, so a single Windows run of the `.sh` variant would replace every
`pwsh` call site with a bash one and make every later commit pay the difference. Override only for a
deliberate twin-parity check: `WORKFLOW_ALLOW_SH_ON_WINDOWS=1`. The twins stay behaviourally
identical — the refusal is about which one this platform pays for, not which one is correct.

## Engines

One skill, two engines. Under Claude Code (the default; `HR_ENGINE` unset) everything below applies as written.
Under agy (`HR_ENGINE=agy`, which `scripts/hr attach --agy` sets, or a session that has `invoke_subagent` and no
`Agent` tool) read `references/engine-agy.md` before step 1. Every rule, question stop, artifact and the review
gate stay as written; only the mechanics change: `Agent` becomes `invoke_subagent`, the Workflow tool with
`task-lane.js` becomes `run_workflow` with `scripts/task_lane.py`, stage models are agy tiers, and the reviewer is
a headless Neon High `agy` process. There is no second copy of this skill.

## Flow

### 0. Read the environment

Before anything else, run one shell command:
`printf '%s\n' "HR_SANDBOX=${HR_SANDBOX-}" "HR_ITEM=${HR_ITEM-}" "HR_ENGINE=${HR_ENGINE-}" "HR_MODELS=${HR_MODELS-}"`.
A session does not see its environment until it runs a command, so every rule below that names one of these
variables (the engine, Sandbox mode and its item, stage models) is decided from that output, never assumed.
`HR_ENGINE=agy` → read `references/engine-agy.md` now. `HR_SANDBOX=1` → Sandbox mode: with no argument, `next`,
or the same ID, the item is `HR_ITEM`.

### 1. Locate the item

In a sandbox (`HR_SANDBOX=1` is set) read **Sandbox mode** below first — it overrides steps 1, 1.5 and 5.

Read the **current repo's** root `HANDOFF.md` (the repo the session runs in; IDs are per-repo — never resolve an ID
against another repo's HANDOFF). Item not found → list the open items with their IDs and stop.

### 1.5 Select (`next` only)

Argument is an explicit `<ITEM-ID>` → skip this step. Argument is the literal `next` → resolve the candidate in a
**Sonnet 5 subagent**, then handle the maintainer half on the session model.

Selection is bounded, rule-driven reading (one script + two HANDOFF files + `references/selection.md`), so it runs on
the cheaper tier without loss. There is no model switch: the main thread keeps the session model throughout, and only
this one `Agent` call is overridden.

**Subagent call** — `Agent` with `subagent_type: "general-purpose"`, `model: "sonnet"`,
`run_in_background: false` (its result gates the rest of the run). Prompt it to:

1. run `bash .claude/skills/handoff-run/scripts/next-item.sh` (macOS/Linux) or
   `pwsh .claude/skills/handoff-run/scripts/next-item.ps1` (Windows) for the machine half (candidate table with verified
   blocked-on links, in-flight signals, dependent counts, tie flag);
2. read `references/selection.md` and apply the judgment half — E2 anchors (`Remaining` notes), phase-scoped
   blockers, `blocked?` items, R1–R4 ranking;
3. return the **drafted selection block** verbatim in `selection.md` §5 format, plus an explicit `Ask: yes|no` line —
   `yes` with the tied/ambiguous candidates and the one fact each, whenever `selection.md` §4 says ask.

The subagent has **no authority**: it never asks the maintainer, never routes, never writes files, never picks a
winner across a §4 ambiguity.

**Session model resumes here.** Print the returned selection block. `Ask: no` → go straight on to step 2: the block is shown, not confirmed. `Ask: yes` → put the tied candidates to the
maintainer — **ties that only file order would break are asked, never guessed**. Subagent unavailable, or its block
malformed / contradicting the script output → redo the step inline on the session model; the override is an
optimization, never a dependency.

The maintainer may reject the selection outright and name a different ID. From here the flow is identical to an
explicit ID; the selected item is what step 2 routes.

### 2. Route

Apply `references/routing.md`. Print the verdict block (path, criteria fired, reasoning) — format per `references/routing.md`.

- `--dry-run` → stop here.
- Otherwise **do not wait**: the verdict's path is accepted and step 3 starts at once, with its `Shape`, `Ultracode`
  and `Models` lines applied as printed (the shape is a prediction that step 4 settles). Every path is accepted as recommended (ANA, PRD or plan), a recommended `Ultracode` included, a
  low-confidence verdict and an ANA prefix-mismatch re-mint too; the verdict's `Reasoning` says so when it is a close call.
  The maintainer can still interrupt and name another path.

### 3. Execute the path

| Path     | Chain                                                                                                                                                                                                                                                                                        |
|----------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **ANA**  | Research the question (graphify first for codebase questions; web where relevant) → write `docs/ANA-N.md` (prior art, options, verdict, phasing — mirror existing ANA docs) → no implementation. A concluding verdict that spawns `MOD-N` items opens them per `references/lifecycle.md` P0. Verdict recommended the **research** phase for ultracode (and the maintainer accepted) → run the survey as one Workflow-tool script (multi-modal sweep: per-repo/per-backend readers + web survey in parallel, every code-exploration prompt carrying the graphify-first rule); one agent still writes the ANA doc from the sweep's returns. |
| **PRD**  | `plan-prd` (open questions surfaced to maintainer) → `plan` on the PRD → (architect, rarely: see below) → plan fact-check → implementation phase below.                                                                                                                 |
| **plan** | `plan` with the HANDOFF item text as input → (architect, rarely: see below) → plan fact-check → implementation phase below.                                                                                                                                              |

The `plan` skill's own "WAIT for CONFIRM" is waived when it runs from here: say so in its prompt, and ask it for the
`context` block of step 4.1 in every task section (the planner is the one agent that has already found the code).
Every agent started by hand in steps 3 to 4 (planner, fact-check, architect, reviewer) gets the block of
`references/agent-reading.md` in its prompt, verbatim. A plan that raises
open questions of its own is the one reason for it to stop and ask the maintainer (as `plan-prd` already does).

**`code-architect`, rarely, and before the fact-check.** The planner designs: its task sections carry the types and
signatures (step 4.1), so an architect after it is a second design pass over the same ground. It runs only when the
plan leaves a design open (a new public API or module seam whose types or signatures the task sections do not
write, or options the plan lists without choosing), or when the maintainer asks for it. C2 firing alone does not
start it. Its blueprint holds the design decisions and the deltas to the plan, not a second copy of the tasks: at
most ~300 lines, every delta folded into the task sections it changes. It runs **before** step 3.5, so the
fact-check covers its deltas too; an architect after the fact-check would hand implementers unchecked design.

### 3.5 Plan fact-check (PRD/plan paths, before implementation)

A plan asserts facts about the world; implementation must start from checked facts, not prose. Before it,
extract every verifiable claim the plan makes and verify each against the tree (fact-check agents run on the
`factcheck` stage model; it is rule-driven reading, so the repo default is a cheaper model than the planner's):

- **Tree facts** (compile flags present, call-site counts, existing guards/attributes) — grep/read; seconds each.
- **Toolchain / standard-library behavior** (an attribute adds a diagnostic, a construct compiles, a default is
  generated) — compile probe against the repo's actual toolchain, not recall.
- **Task independence** — tasks the plan marks independent must each list their touched files; verify by intersecting
  the sets. A task marked independent without a file list **fails** the check.

Falsified claims amend the plan before implementation starts; one that cannot be amended is a question for the maintainer; record all verdicts in a "verified claims" table inside
the plan artifact (columns: claim | verdict | evidence). The step is unconditional — only its execution shape
varies: claim checks are independent of each other, so when numerous they may run as one Workflow-tool fan-out (no
routing trigger needed).

### 4. Implementation phase (PRD/plan paths, after the fact-check)

Cost rule behind every step here: an agent pays for its whole context on every turn, so each agent gets the smallest
text that specifies its job, runs the smallest check that proves it, and is spawned only where it is the one that
catches the defect. Review authority sits in one place, the review gate.

1. **Plan carries the design.** The fact-checked plan's task sections must each stand alone: files owned, the types and
   signatures to add or change, the tests to write, and the task's own check command (crate-scoped, never the
   workspace gate; written as backticked `cargo …` commands in a `- **Check**:` bullet, which `scripts/task-check.py`
   reads). Each task section also carries a fenced block with the info string `context` naming the code the task starts
   from, one `path :: symbol, symbol` line per file (`Type::method`, `impl Type`, a window `L120-190`, or a bare path
   for a short file or an outline): `scripts/brief-pack.py` prints those bodies under the brief, so the implementer does
   not spend its first turns finding them. Name what the task reads and changes, not the whole neighbourhood: about
   1,500 lines are printed per brief and the rest is listed by line range. Each task section has a `- **Depends on**:`
   bullet (task keys, or `none`) naming only the tasks whose code it calls or edits, never "everything before it", and a
   `- **Files**` bullet with every owned path backticked: `scripts/lanes.py` reads both, and a task missing either is
   never run in parallel. When the work allows it, shape the tasks so that after the foundation they fall into two or
   more groups that share no file: that is what lets lanes run side by side. Shared decisions sit in one short section. A plan that lacks this is amended before sub-step 2, not
   patched by an architect (the architect, when it runs at all, ran before the fact-check: step 3).
2. **Settle the shape.** Apply the Shape table of `references/routing.md` to the fact-checked plan's real task
   count, file sets and crates, and print one line before any code is written:
   `Shape: inline (2 tasks, 4 files, htui-core)`, or the agents/workflow equivalent with the test that decided it.
   A settled shape that differs from the predicted one says why in the same line. Not waited on.
3. **Task briefs** (agents and workflow shapes; inline writes none). For each task write
   `.claude/plans/<name>.briefs/<KEY>.md`: the shared-decisions section plus that task's section, cut out of the
   plan (and blueprint) mechanically, not re-written. The brief is the only planning text an implementer or
   verifier reads. A task whose brief exceeds ~300 lines is split. Once the briefs are written, run
   `python3 .claude/skills/handoff-run/scripts/brief-pack.py --check .claude/plans/<name>.briefs/*.md` and fix every
   `NOT FOUND` (a wrong name or path) in the brief and the plan; a brief with no `context` block gets one.
4. **Implement.** TDD per repo convention (tests first). Independence is decided by the fact-checked file sets from
   step 3.5, never by plan prose: a non-empty intersection strips the parallel marking, and the affected tasks run
   serial (or in isolated worktrees when the split is worth it).
   - **Inline shape**: the main thread implements the tasks itself, in order, from the plan it already holds:
     tests first, the task's check, clippy and rustfmt on the touched crates (one `scripts/task-check.py` call), and a
     commit per task. No briefs,
     no implementer and no verifier agent. Read only the code the plan names; an inline task that grows past
     the inline limits mid-way (files keep appearing, a snapshot sweep surfaces) stops at its last commit and
     the rest goes out as agents or workflow, from briefs, with the switch and its reason printed.
   - **Agents shape**: one implementer per task as a plain `Agent` call from its brief. No workflow. Its prompt starts
     the agent the way `task-lane.js` does: `brief-pack.py <brief>` as the first command, symbol reads through Gortex,
     no re-read after an edit, `task-check.py --brief <brief>` for the checks.
   - **Workflow shape** (and whenever the accepted verdict recommends ultracode for **implement**):
     run `scripts/task-lane.js` through the Workflow tool with `scriptPath` and `args` (the header of the script
     documents them). One run takes one lane of serial tasks on one checkout; parallel lanes are concurrent runs in
     separate worktrees (**Parallel lanes** below). The accepted verdict is the orchestration opt-in; one implementer per task, never more
     agents than the plan has tasks plus the verifiers below.
   - **Parallel lanes** (workflow and agents shapes). Run
     `python3 .claude/skills/handoff-run/scripts/lanes.py .claude/plans/<name>.briefs/T*.md` (the briefs of the round
     about to run, not a later fix round's) and print its output. One lane, no waves: serial, as above. Otherwise:
     1. The **trunk**, if it names one, runs first as one serial lane on the item checkout.
     2. Then the lanes run at the same time, at most three: lane A stays on the item checkout, each other lane gets
        `git worktree add ../<checkout>-lane-<X> -b <branch>-lane-<X> HEAD` and its own `task-lane.js` run with that
        `dir` and `branch`. Put `export CARGO_TARGET_DIR=<item checkout>/target` in each lane's `env` line so the
        lanes share built dependencies (cargo queues the builds on its own lock), and say in `env` that a worktree is
        not indexed.
     3. When every lane has ended, on the item checkout: `git merge --no-ff <branch>-lane-<X>` for each, then
        `git worktree remove` and `git branch -d` (a sandbox cannot be purged while a linked worktree exists). The
        lanes share no file, so a conflict means a task left its file list: stop, resolve it on the main thread, and
        say so in the report.
     4. The targeted checks of sub-step 5 then run once over the merged tree; they are the first time the lanes'
        work meets, so they are not optional here.
     A plan that is one lane but prints **waves** may take the same steps per wave (groups of one wave side by side,
     merged before the next wave) when a wave holds two groups of real size; for small tasks the worktree and merge
     cost more than they save, and it stays serial. `lanes.py --done T1,T2` recomputes after tasks have landed.
   - **Verifier, by exception, after the lane** (agents and workflow shapes). Verification never runs between tasks:
     a lane implements every task first, then one read-only verifier (conformance and breakage in one agent) reviews
     the lane's whole range, covering only the tasks marked for it: a **foundation** task that later tasks build on, or
     a **fix round** (sub-step 6 below). Medium and high findings get one repair; a repaired high gets one re-check of
     the repair's diff alone. Low findings are not repaired there: they go to the review gate's list. Unmarked tasks
     go to the lane's checks and the review unverified by design. The maintainer may drop the lane verifier
     altogether ("no verifiers"), leaving the review gate as the one verify pass.
   - **Small tasks of the same kind are batched** into one brief and one implementer.
   - **Agents never run the workspace gate.** An implementer runs its task's check, clippy and rustfmt on the crates
     it touched, through `scripts/task-check.py` (one turn, failures only). A workflow agent's prompt cache lasts five minutes, so a long build inside an agent reloads its
     whole context at full price.
5. **Targeted checks, once per lane — never the full gate.** An item run never runs `bash scripts/gate.sh`, on the
   host or in a sandbox: it takes 15 to 50 minutes of a loaded box, dies with the session, and shows load flakes
   that cost a base comparison, while the gate that counts is the maintainer's on the merged tree. After a lane
   finishes, the main thread runs the checks that cover what the run changed: the lane tasks' own check lines,
   `cargo clippy` (with and without `--all-features`) and `cargo fmt --check` on the touched crates, `cargo doc` on
   the touched crates when public docs changed, and a slow sweep or `gate.sh --only <step>` only when a touched path
   calls for it. A red check goes back to one implementer with the failing output and that task's brief; under the
   inline shape the main thread fixes it itself. The done-report says the full gate is owed on the host.
6. **Review gate.** The repo's configured reviewer agent always runs over the full change set; it is the final
   review authority and nothing replaces it. Resolve it from the repo's `.claude/workflow-config.json`, key
   `reviewer` (agent name, e.g. `"cpp-reviewer"`). File or key missing → propose a reviewer from the repo's dominant
   language, confirm with the maintainer, write the file, then run it.
   Its prompt carries: the exact range (`git diff <base>..HEAD`), the plan path with the instruction to check the
   change against the plan's tasks as well as for quality, and the low findings carried from sub-step 4. One reviewer
   run per item; split it into parallel area instances only when the diff exceeds ~5,000 lines.
   Findings are applied (or explicitly deferred with the maintainer) before close-out, in **one fix round**: the
   findings go to one implementer per affected area as a `verify: 'fix-round'` task, whose prompt tells it to
   confirm each finding against the code before acting. The fix round's verifier reads the fix diff only. There is
   no verifier per finding, and no second reviewer pass, unless the maintainer asks for one.
   Under the inline shape the main thread runs the fix round itself, confirming each finding against the code
   first, and spawns the fix-round verifier over the fix diff only when a high finding was fixed. The reviewer
   still runs under every shape: inline code has had no other reader.

### 5. Close-out

1. Bookkeeping per `references/lifecycle.md` (P1 phase note if milestone of a multi-phase item; P2 full close-out if the
   item is done).
2. Run `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh` (macOS/Linux) or
   `pwsh .claude/skills/handoff-run/scripts/validate-workflow-docs.ps1` (Windows) from the repo root. **Non-zero exit
   blocks the done-report** — fix findings first. This manual run is whole-repo and is the gate for the
   done-report. The same validator also runs at commit time (`pre-commit` hook, `scripts/install-workflow-hooks.sh`/
   `.ps1`, M3), but there it blocks on errors in the **staged** files only — a pre-existing finding elsewhere prints
   as `[WARNING] ... (pre-existing ...)` and does not block an unrelated commit. Human escape hatch:
   `WORKFLOW_SKIP_HOOK=1`.
3. Update PRD milestone row / plan artifact status where they exist.
4. Report: what shipped, commits, validator result, and the stage models that were in force. Push only when agreed (the repo's
   `AGENTS.md` push policy).

## Sandbox mode (`HR_SANDBOX=1`)

Set by `scripts/hr` (TOOL-7; user guide `docs/hr-sandbox.md`). The session runs in a private clone on
branch `hr/$HR_ITEM`, with its own Postgres and Qdrant on the usual `localhost` ports, no Docker and no
git credentials. These overrides apply; everything else in this file — every question stop and the
review gate included — is unchanged.

- **Steps 1 / 1.5 — the item is `$HR_ITEM`.** `next`, or a bare `/handoff-run`, resolves to it with no
  selection subagent. A different ID is asked, never followed silently: the item was chosen on the host
  by `scripts/hr up`, whose picker already hides items that have a run.
- **New items (lifecycle P0) mint through `scripts/hr-mint`** — leasing is always on in a sandbox, and
  the mint also raises by the read-only host tree at `/host/htui`
  (`hr-mint: leased <ID> for hr/<ITEM> (tree next <ID>, host next <ID>|unavailable, lease floor <ID>|none)`).
  A missing lease file or state dir is exit `1`, never a tree-only mint
  (`hr-mint: in a sandbox (HR_SANDBOX=1) leasing is required, but there is no lease file at /hr-state/id-leases.tsv - nothing done; the maintainer restores it on the host`):
  stop and report it; never fall back to `next-item-id.sh`, and never run `scripts/hr-mint --init`
  here (it is host-only and refuses). Its sibling listing is how two runs avoid filing one problem
  under two IDs: when a listed title looks like the same issue, ask the maintainer before filing; on
  reuse, cite the sibling's ID in this run's phase note instead of creating the item.
- **Database** — `psql -h localhost -p 5439 -U postgres` (trust auth, no password).
  `HTUI_TEST_DATABASE_URL` and `HTUI_TEST_QDRANT_URL` are already set. There is no `docker` here: a
  recipe that says `docker exec htui-postgres psql …` becomes the same `psql` command against
  `localhost:5439` (the `sqlx prepare` variant is in `docs/hr-sandbox.md`).
- **Live Qdrant tests run here.** The run's Qdrant stores on a tmpfs (`4732f845`): all 44 live cases
  (`qdrant_live`, `qdrant_worker`, a test named `live_qdrant_*`) took 5.2 s in total against it (2026-11-15).
  Agents and the targeted checks of step 4 run live cases like any other test.
  - Fallback, for a run created before `4732f845` and not yet recreated by `scripts/hr up` (its Qdrant is still on
    the run dir's disk): live cases fail with `create collection: … Timeout expired` after about 50 s each. Then,
    and only then, prefix every `cargo` (agents' and the main thread's) with `env -u HTUI_TEST_QDRANT_URL`, and
    list the live-Qdrant suites as owed on the host in the phase note, the write-up and the done-report.
- **Durable notes** — this run's Gortex daemon and store, and every Gortex memory it writes, are private to
  the run and are deleted when it is purged. Anything that must outlive the run goes in the repo (plan,
  write-up) or the Claude auto-memory under `~/.claude`, which is shared with the host.
- **Step 5, report — never push, never open a PR** (`origin` is the read-only host repo). The
  done-report ends with exactly: `branch hr/<ITEM> ready — on host: scripts/hr collect <ITEM>`.
  Merging back, and the full gate on the merged tree, happen on the host. That line is for the done-report only:
  HANDOFF's status line and the write-up never carry `scripts/hr collect` as owed (`references/lifecycle.md` P2.5).
- **On the host, an item whose status line names a branch or a collect is checked before it is repeated:**
  `git log main --oneline --grep=<ITEM>` showing its commits means it is collected and merged; say nothing about collect.

## Hard rules

- No confirm gates: the selection, the route and the plan are shown and acted on, never waited on. The run stops only
  to ask a question: an unbreakable `next` tie, a PRD open question or one the plan raises, a falsified plan claim that cannot be amended, a missing `reviewer` key, a sandbox ID or
  sibling-title question, a stage that fails on its model, and a deliberate push.
- Implementation starts only from a fact-checked plan (step 3.5); implementer fan-out never trusts prose independence —
  file-set intersection decides.
- Implementers and verifiers read their task brief, not the plan; nothing in an item run (agent or main thread)
  runs the full gate, only targeted checks (step 4); the configured
  reviewer is the one review authority and runs once per item (step 4).
- The implementation shape (inline, agents, workflow) is the cheapest one the Shape table in `references/routing.md`
  allows, settled from the fact-checked plan; small work is never sent to agents or a workflow by default, and
  inline work still gets its tests, checks and the reviewer.
- `next` selects, it never invents: only open checklist lines in the current repo are candidates, a blocked item is
  never auto-selected, and a tie that only file order would break is asked. Selection is shown, not
  confirmed, unless it is a tie. The Sonnet 5 selection subagent drafts the block only; asking and every later
  decision stay on the session model's main thread.
- ANA path never writes implementation code.
- **Windows runs the `.ps1` variant of every script this skill names, and of every script git runs on
  its behalf** (see the References note). Never `bash …/*.sh` on this platform.
- No done-report over a red validator.
- In a sandbox (`HR_SANDBOX=1`) the item is `$HR_ITEM` and nothing is pushed — see Sandbox mode.
- This skill orchestrates; it does not duplicate the law — `workflow-docs.md` wins on any bookkeeping conflict.
