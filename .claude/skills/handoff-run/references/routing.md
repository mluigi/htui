# Routing — /handoff-run

How a HANDOFF item is routed to one of three paths. Item semantics:
`.claude/rules/workflow-docs.md`. The decision table below is the routing law itself —
self-contained, no external artifact needed.

## Paths

| Path | Chain | Produces |
|---|---|---|
| **ANA** | research → `docs/ANA-N.md` (survey of prior art, options, verdict, phasing) | Analysis doc only. **Never implementation** — a concluding verdict may spawn a `MOD-N`, which is a new item routed on its own. |
| **PRD** | `plan-prd` → `.claude/prds/<name>.prd.md` → `plan` → `.claude/plans/<name>.plan.md` → fact-check → implementation | Full artifact chain for big/underspecified work |
| **plan** | `plan` → `.claude/plans/<name>.plan.md` → fact-check → implementation | Direct plan for small/well-specified work |

## Decision table

1. `ANA-N` → **ANA path** — *when the item is actually a research/design question*. If the
   item text is implementation work wearing an ANA prefix (verbs like "migrate", "port",
   "implement"; no open question to conclude), that is a **prefix mismatch**: flag it in
   the verdict, recommend re-minting as `MOD-N` per `lifecycle.md` P0 (noting "from
   ANA-N", old line dropped — IDs never reused), and route the re-minted item by the
   table below. The run takes the re-mint without asking. (Example: an item
   `ANA-N - Migrate <file> to <module>` is implementation wearing an ANA prefix — re-mint
   as MOD.)
2. Any other prefix (`MOD`/`NEXT`/`VAL`/`TOOL`/`CLEAN`): evaluate four criteria **from the
   item text alone** (no code scan needed to route):

   | # | Criterion | Fires when |
   |---|---|---|
   | C1 | Cross-repo reach | Item touches more than one repo, or a repo + the vcpkg registry |
   | C2 | New public API / architecture surface | New library, new public headers, new module seam, engine-structure decision |
   | C3 | Unresolved design questions in the item text | Explicit open questions, "TBD", "check whether", options listed but not chosen |
   | C4 | Estimated breadth > ~10 files | From the item's own description of scope |

   **≥2 fire → PRD path. Else → plan path.**
3. `CLEAN-N` / `TOOL-N` / `VAL-N` default to plan path; the ≥2 rule can still promote them
   (rare by construction — these prefixes describe bounded work).

## Verdict output format

Always shown, **before any execution**:

```
Item:      <PREFIX-N> — <title>
Path:      ANA | PRD | plan
Criteria:  C1 ✗  C2 ✓ (new public mount API)  C3 ✓ (backend choice open)  C4 ✗   → 2 fired
Shape:     inline | agents | workflow (<the test that decided it>)   [predicted]
Ultracode: recommended (<phase> — <which trigger>[; <phase> — <trigger>…]) | not needed
Models:    all inherit | <stage>=<model> (<--model | HR_MODELS | config>)[, …], others inherit
Reasoning: <one or two sentences>
```

**Shape line** — who writes the code in the implementation phase (`SKILL.md` step 4), chosen to
spend the fewest tokens that still do the job. ANA items print `Shape: n/a`. The route predicts it
from the item text and marks it `[predicted]`; step 4 settles it from the fact-checked plan's real
task and file counts and prints the settled line before any code is written.

| Shape | Who implements | Take it when |
|---|---|---|
| **inline** | The main thread itself: no briefs, no implementer or verifier agents. | **All** of: plan path with no criterion fired except a C3 the plan resolved; at most two tasks, run serially; about six touched files or fewer, tests included, in one crate (plus docs); no expected snapshot sweep (more than ~10 `.snap` files moved); no `implementer` model set other than `inherit`. |
| **agents** | One plain `Agent` implementer per task, from its brief. | Inline fails, but the plan has at most two tasks or touches about five files or fewer (most often: two tasks worth running in parallel worktrees, or an `implementer` model override). |
| **workflow** | `scripts/task-lane.js` through the Workflow tool. | Everything larger: C4 fired, ≥3 criteria fired, the item asks for an exhaustive sweep/audit/migration, or the plan has more tasks or files than **agents** allows. |

Why inline is cheaper for small work: the main thread already holds the item, the plan and the
fact-check, and its prompt cache lasts an hour, so a long `cargo` run costs it nothing extra. An
implementer agent starts cold, re-reads its brief, re-discovers the code it touches, and on a
five-minute cache pays its whole context again after every long build. The trade reverses as the
work grows: every token the main thread reads stays in its context for the rest of the run, so
past the inline limits the agents' isolation is the cheaper side.

The `implementer` model override forces **agents** or **workflow**: the main thread runs on the
session model, so an inline shape would silently ignore it. The maintainer can force a shape on any
item ("run it inline", "use the workflow"); that is taken without argument and printed with
`(maintainer)` as its test.

**Ultracode line** — recommend dynamic multi-agent orchestration (one deterministic
Workflow-tool script instead of hand-driven agent calls) for any chain phase whose work
decomposes into independent agent tasks. Name each qualifying phase in the line with its
trigger. Phase triggers:

| Phase | Recommend when |
|---|---|
| **research** (ANA path) | The question spans multiple repos, backends, or source families — multi-modal sweep (per-repo/per-backend readers + web survey in parallel). The ANA doc itself is still written by one agent from the sweep's returns. |
| **implement** (PRD/plan paths) | The Shape line says **workflow**; the two lines always agree. The workflow is the lane script of `SKILL.md` step 4: one implementer per task, then one verifier per lane after its last task, covering only foundation tasks and fix rounds. |
| **review** | Never recommended by default: the configured reviewer runs once and its findings go to one fix round (`SKILL.md` step 4). Only the maintainer adds a verify fan-out over reviewer findings ("verify the review"). |

No phase qualifies → `not needed`. A phase qualifies only when a scripted workflow is
actually cheaper and safer than driving the same agents by hand — a handful of sequential
tasks is not a workflow, and orchestration is never permission to skip tests or gates.
The accepted verdict covers the recommendation; the maintainer can strike it ("no
ultracode"), force it ("with ultracode"), or scope it ("ultracode for implement only") on
any item regardless of triggers.

- `--dry-run`: stop here. Print verdict, nothing executes.
- Otherwise: **do not wait.** The printed path is accepted and execution starts. The maintainer
  can interrupt with another path (e.g. "route as plan"); that override is taken without
  argument and noted in the eventual plan/PRD artifact ("routed as X by maintainer override").
- Low-confidence verdicts (criteria count exactly at threshold, or item text too thin to
  judge C2/C4) must say so explicitly in `Reasoning`, and the run still proceeds on the best path.
- A predicted shape that the plan overturns is not a misroute: step 4 prints the settled shape and
  its reason, and the run goes on.

## Guardrails

- Routing never skips the plan fact-check, PRD open questions, the review gate or the
  deliberate push policy; it has no confirm of its own and the plan has none either.
- A misroute discovered mid-path is not sunk cost: stop, re-route, keep any artifact that
  is still valid (a PRD produced for what turns out to be a plan-path item is just extra
  context, not waste).
