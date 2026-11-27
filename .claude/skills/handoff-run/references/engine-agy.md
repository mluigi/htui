# `/handoff-run` under agy (Antigravity CLI)

Read this before step 1 when the session runs on agy: `HR_ENGINE=agy` is set (`scripts/hr attach --agy`
sets it), or the session has an `invoke_subagent` tool and no `Agent` tool. `SKILL.md` stays the law:
every rule, question stop, artifact and the review gate apply as written. Only the mechanics below change.
Probed on agy 1.5.17 (2026-11-25).

Step 0 of `SKILL.md` (print `HR_SANDBOX`, `HR_ITEM`, `HR_ENGINE`, `HR_MODELS` with `run_command`) comes first
here too: agy does not see the environment otherwise, and a bare `/handoff-run` in a sandbox means `$HR_ITEM`.

## Tool mapping

| `SKILL.md` says | Under agy |
|---|---|
| `Agent` (any stage) | `invoke_subagent` with `Workspace='inherit'` and the same prompt. A stage with no model inherits the Orchestrator's executor (`gemini-4-hydrogen-high`); never name a Claude model. |
| `Workflow` + `scripts/task-lane.js` | `run_workflow(ScriptPath="<repo>/.claude/skills/handoff-run/scripts/task_lane.py", Args={…the same args…}, Description="<ITEM> lane")` |
| a Workflow-tool fan-out (3.5 claim checks, ANA sweep) | `run_workflow(Script=…)` with `parallel(items, lambda x: agent(prompt, schema))`; every `agent()` needs a `schema` |
| `AskUserQuestion` | ask in the conversation and end the turn; the next user message is the answer |
| `mcp__gortex__<tool>` | `call_mcp_tool(ServerName="gortex", ToolName="<tool>", Arguments={…})` |
| `Read` / `Edit` / `Write` / `Bash` | `read_file` / `edit_file` / `write_file` / `run_command` |
| the configured reviewer agent | a headless Neon High process (step 4.6 below) |

`<repo>` is the absolute path of the checkout the run works in (in an hr sandbox, the host repo's path).

## Stage models

Same stages and the same resolution order (`--model`, then `HR_MODELS`, then `.claude/workflow-config.json`),
except that the repo default is read from the key `models_agy`; the key `models` holds Claude names and is not read
under agy (absent `models_agy` = every stage inherits). Values are agy tiers: `inherit`, `pro`, `flash`, `flash_lite`. A Claude name (`sonnet`, `opus`,
`haiku`) from any of the three sources is a usage error under agy: stop and say so, as for an unknown name.
The `Models:` line of the verdict prints tiers (`Models: implementer=flash (HR_MODELS), others inherit`).
Apply a tier as the model of that stage's `invoke_subagent` call and as `args.models` to `task_lane.py`
(it raises `ValueError` on anything but a tier, before the first agent). The reviewer is not tiered: it is
always `gemini-4-neon-high` (4.6).

## Per step

**1 / 1.5 Select.** The selection subagent is `invoke_subagent` on the `flash` tier with the prompt of 1.5
(where the step says Sonnet 5, read `flash`). It still has no authority; a tie is asked in the conversation.

**2 Route, 3 Execute, 3.5 Fact-check.** Unchanged. `plan` and `plan-prd` load from `.claude/skills` through
`.agents/skills.json`; run them as written. A `code-architect` (step 3, when it runs) is `invoke_subagent` of the converted
`code-architect` subagent (claude-sync plugin).

**4 Implementation.**
- Inline shape: unchanged (the main thread is the Orchestrator session).
- Agents shape: one `invoke_subagent` per task, `Workspace='inherit'`, the prompt `task_lane.py` builds for an
  implementer (its `common` + IMPLEMENTER + `git` text), with the task's brief, files and check line.
- Workflow shape: `run_workflow` with `task_lane.py` (table above). It runs in the background and notifies
  when it ends; its `Output:` holds `{"item": …, "results": […]}` as JSON. Read it as you would the JS
  return: `stopped: true` = an implementer died (re-run from that task with `resume: true`),
  `checks_passed: false` = the lane stopped there, `remaining` = findings left to the main thread. One run per
  lane; parallel lanes are parallel `run_workflow` calls on separate worktrees (`args.dir`).
- Agent prompts reach Gortex through `call_mcp_tool` (above); `task_lane.py` already says so.
- Commit trailer for every agy agent and the main thread:
  `Co-Authored-By: <the model you run as> <noreply@google.com>`.

**4.5 Targeted checks.** Unchanged, through `run_command`. No full gate, ever.

**4.6 Review gate.** The configured reviewer (`.claude/workflow-config.json` `reviewer`) runs as one headless
agy process from the checkout, via `run_command`:

```bash
R=rust-reviewer                                  # the configured reviewer
P=/tmp/hr-review-<ITEM>; mkdir -p "$P"
# 1. the reviewer's body, frontmatter dropped
awk 'NR==1&&/^---$/{f=1;next} f&&/^---$/{f=0;next} !f' \
  ~/.gemini/config/plugins/claude-sync/agents/$R.md > "$P/prompt.md"
# 2. append the reviewer prompt of SKILL.md step 4.6, written to $P/review-request.md: the exact range
#    (git diff <base>..HEAD), the plan path with the instruction to check the change against its tasks as
#    well as for quality, and the low findings
printf '\n---\n' >> "$P/prompt.md"; cat "$P/review-request.md" >> "$P/prompt.md"
# 3. run it; -p takes the prompt as its own value, so it comes last
agy --dangerously-skip-permissions --output-format json --model gemini-4-neon-high \
  -p "$(cat "$P/prompt.md")" > "$P/review.json"
python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["status"]); print(d["response"])' \
  "$P/review.json"
```

The findings are `.response`. `status` other than `"SUCCESS"` (or no JSON at all) means the stage failed:
report it and stop as for a stage that fails on its model; never substitute a subagent or another model.
Never write `agy -p --output-format json …`: `-p` would take `--output-format` as the prompt (exit 2).
The fix round is unchanged: one implementer per affected area as a `verify: 'fix-round'` task of
`task_lane.py` (or `invoke_subagent` under the agents shape); the inline shape fixes on the main thread.

Verified form: the prompt prefix above (no-tool probe: `status` `SUCCESS`, response `REVIEWER-OK Rust`).
`agy --agent rust-reviewer -p …` does not work headless: `unknown agent "rust-reviewer" (no custom agents are
available)`, also as `claude-sync:rust-reviewer`; the converted agents are `subagent: true`,
`mainAgent: false`, so `--agent` never sees them.

**5 Close-out.** Unchanged, through `run_command`. The report names the stage tiers in force and the
reviewer model (`gemini-4-neon-high`).

## Sandbox mode and memory

Sandbox mode applies as written (`HR_SANDBOX=1`, `$HR_ITEM`, `scripts/hr-mint`, no push). The maintainer's
durable gotchas live in Claude's auto-memory: `.agents/rules/claude-memory.md` says where; read the index
and the entries the task needs. Never write there from agy: it is Claude's store. A durable note from an
agy run goes in the repo (plan, write-up, phase note) and the done-report.

## Unchanged, restated because they bite

No full gate in an item run; targeted checks only. Implementers read their brief, not the plan.
Incremental commits, explicit paths, never `git add -A`, `--amend`, `stash` or a push. One milestone per
run. The reviewer runs once per item, under every shape.
