# handoff-task-lane (agy twin of task-lane.js): run plan tasks serially on one branch: one TDD implementer per task
# from a task brief; no verifier (the item reviewer is the one verify pass).
# Phases: Implement (one implementer per task, brief-only context, crate-scoped tests).
#
# Run with run_workflow(ScriptPath="<repo>/.claude/skills/handoff-run/scripts/task_lane.py", Args={...}).
# Keep the prompts, schemas and control flow in step with task-lane.js; they differ only where the engine does
# (Gortex through call_mcp_tool, the commit trailer, a failing agent() raises, models are tiers).
# args: {
#   item:   'MOD-150 M1'            commit-subject tag
#   dir:    '/abs/checkout'         the checkout this lane owns (primary or a worktree)
#   branch: 'hr/MOD-150'
#   env:    'hr sandbox: ...'       one or two lines of environment facts (database, sandbox, no push)
#   notes:  '...'                   repo gotchas that apply to this item (from memory), a few lines
#   models: { implementer: 'flash' }   optional; a missing, null or 'inherit' stage inherits the
#                                   session model; values are agy tiers (inherit|pro|flash|flash_lite), anything
#                                   else raises ValueError before the first agent
#   base:   '<hash>'                optional: the lane's base commit (else the first implementer's base=)
#   tasks: [{
#     key:    'T1', title: '...',
#     brief:  '.claude/plans/<name>.briefs/T1.md'   the ONLY planning text the agents read
#     files:  'crates/x/src/a.rs, ...'              files the task owns
#     test:   'cargo test -p htui-store --all-features --no-fail-fast -- --test-threads=1'
#     fixRound: true                                optional: the brief lists reviewer findings to confirm, then fix
#     skipImpl: 'reason'                            optional: work already committed, skip the task
#     resume: true                                  optional: a previous implementer was cut off
#   }]
# }
# No verifier runs here: the item's configured reviewer is the one verify pass, after every lane has merged.
# The full gate is NOT run here at all: the main thread runs targeted checks once per lane, and the full gate is the
# maintainer's on the merged tree.
# Prints {"item": ..., "results": [...]} as JSON (the tool result's Output: section).
import json

A = args  # noqa: F821 - run_workflow global
M = A.get("models") or {}
TIERS = ("inherit", "pro", "flash", "flash_lite")
for _stage, _tier in M.items():
    if _tier is not None and _tier not in TIERS:
        raise ValueError(f"models.{_stage} = {_tier!r}: agy takes a tier ({'|'.join(TIERS)}), not a model name")


def on(stage):
    """agent() keyword options: no `model` key at all when the stage inherits."""
    m = M.get(stage)
    return {"model": m} if m and m != "inherit" else {}


def common(t, pack=True):
    """Implementers start from brief-pack.py: the brief plus the source it names."""
    brief = (
        f"Start with ONE command, `python3 .claude/skills/handoff-run/scripts/brief-pack.py {t['brief']}`: it prints "
        "the brief and, under it, the current source of the symbols the brief names. Do not read again anything that "
        "output printed."
        if pack else ("Its briefs are " + ", ".join(f"`{b}`" for b in t["briefs"]) + ": read each once, in full."
                      if t.get("briefs") else f"Its brief is `{t['brief']}`: read it once, in full.")
    )
    return f"""
Repo: htui (Rust workspace). {A.get('env') or ''} Work ONLY in `{A['dir']}` (cd there first; branch `{A['branch']}`).
Your task is **{t['key']}: {t['title']}**. {brief}
The brief is the complete specification for this task; do not open the plan, the PRD or any blueprint unless the brief
names a section to read.
Files this task owns (touch nothing else; if you must, say so in the report): {t['files']}.
Reading more code: ask for a symbol, never a file. Gortex MCP first (call_mcp_tool(ServerName="gortex",
ToolName="search"|"read"|"relations", Arguments={{...}})): search(operation:"symbols", query:"<name>"), then
read(operation:"source", target:{{symbol:"<id>"}}), or read(operation:"symbols", target:{{symbols:[...]}}) for several
bodies in one call; relations(operation:"usages") for callers. Fall back ONLY when a Gortex call fails or answers that
the checkout is not tracked (a worktree; a sandbox whose daemon tracks no repo): `git grep -n` for the line, then one
window of at most ~150 lines (`sed -n 'A,Bp' <path>`); never a whole large file, and not `git show HEAD:<path>` for a
file that is on disk. Where a Gortex hook blocks a native edit, edit with an anchored scripted replace that asserts one
match; in a worktree use native read/grep/edit and never a Gortex edit tool.
After an edit, do not read the file again: the edit's result and `git diff` are the record.
{A.get('notes') or ''}"""


def git(t):
    return f"""
Git: commit incrementally, staging explicit paths only. Subjects use the conventional prefix and contain
`{A['item']} {t['key']}`; the body ends with the line "Co-Authored-By: <the model you are running as> <noreply@google.com>" (e.g. Gemini 4 Hydrogen High).
FORBIDDEN: git add -A / git add . (repo-wide), git stash, commit --amend, rebase, reset --hard, other branches,
WORKFLOW_SKIP_HOOK, --no-verify, pushing. Never kill cargo processes you did not start; never wait with a
`until ! pgrep ...` loop.
Checks: ONE command runs this task's tests, clippy (with and without --all-features) and rustfmt on its crates, and
prints only what failed:
  python3 .claude/skills/handoff-run/scripts/task-check.py --brief {t['brief']}
(add `-p <crate>` for a crate you touched that the checks do not name; should it report no check command, give
it this one with --test: {t['test']}). While you work on one failing test, run that test alone; run task-check before
the commit you report, and never the workspace gate (the main thread runs targeted checks once for the lane).
`--no-fail-fast` goes BEFORE the `--`.
Live Qdrant tests (qdrant_live, qdrant_worker, live_qdrant_*) run in an hr sandbox too. Only if one fails with
"create collection: ... Timeout expired" (a run whose Qdrant predates its tmpfs): stop running them, prefix every
cargo command with `env -u HTUI_TEST_QDRANT_URL`, and report the live cases as owed on the host.
Keep every single command under 4 minutes of wall time: a longer one must run in the background and be checked at
intervals under 4 minutes, because an agent idle for 5 minutes pays to reload its whole context.
Report every commit hash. Keep the report short: what changed, what is owed, nothing the diff already says."""


REPORT = {
    "type": "object",
    "properties": {
        "commits": {"type": "array", "items": {"type": "string"}},
        "checks_passed": {"type": "boolean"},
        "summary": {"type": "string"},
        "deviations": {"type": "array", "items": {"type": "string"}},
        "owed_on_host": {"type": "array", "items": {"type": "string"}},
        "rejected_findings": {"type": "array", "items": {"type": "string"}},
    },
    "required": ["commits", "checks_passed", "summary", "deviations"],
}

async def stage_agent(prompt, schema, role, stage):
    """One agent; None when it fails (agy's agent() raises where Claude's returns null)."""
    try:
        return await agent(prompt, schema, role=role, **on(stage))  # noqa: F821 - run_workflow global
    except Exception as e:  # noqa: BLE001 - any agent failure is a dead stage, as null is in the JS
        log(f"{role}: agent failed: {e}")  # noqa: F821
        return None


def base_of(rep):
    return next((d for d in rep.get("deviations", []) if d.startswith("base=")), "")[5:]


# Implement only. No verifier runs here: the configured reviewer, once over the item's merged range, is the one
# verify pass (conformance to the briefs, breakage and quality), and its findings go to one fix round.
results = []
lane_base = A.get("base") or ""

for t in A["tasks"]:
    phase("Implement")  # noqa: F821
    if t.get("skipImpl"):
        impl = {"commits": [], "checks_passed": True, "summary": "implement skipped: " + t["skipImpl"],
                "deviations": []}
    else:
        resume = ("RESUME: a previous implementer was cut off. Read `git -C " + A["dir"] + " log --oneline -15` and `git -C "
                  + A["dir"] + " status`, then continue; do not restart." if t.get("resume") else "")
        what = ("This is a review fix round: the brief lists the reviewer's findings. For EACH one, first confirm it "
                "against the code (reviewers can be wrong); fix only what you confirm, test-first where a test can pin "
                "it, and list what you reject, with the reason, in \"rejected_findings\". Look hardest for behaviour your "
                "fix could regress next to the lines it touches."
                if t.get("fixRound") else
                "Implement the brief test-first: write the tests, watch them fail, then implement.")
        impl = await stage_agent(  # noqa: F704 - top-level await under run_workflow
            f"""{common(t)}
You are the IMPLEMENTER for {t['key']}. {what}
{resume}
Before you start, note the current commit (`git -C {A['dir']} rev-parse HEAD`) and return it as the first entry of
"deviations" in the form "base=<hash>".
{git(t)}""",
            REPORT, f"implement:{t['key']}", "implementer",
        )
    if not impl:
        log(f"{t['key']}: implementer died; lane stopped here, resume with tasks from {t['key']} and resume:true")  # noqa: F821
        results.append({"key": t["key"], "impl": None, "stopped": True})
        break
    log(f"{t['key']} implement: checks_passed={impl['checks_passed']} commits={len(impl['commits'])}")  # noqa: F821
    if not lane_base:
        lane_base = t.get("base") or base_of(impl)
    results.append({"key": t["key"], "impl": impl})
    if not impl["checks_passed"]:
        log(f"{t['key']}: checks did not pass; lane stopped so later tasks do not build on it")  # noqa: F821
        break

print(json.dumps({"item": A["item"], "base": lane_base, "results": results}, indent=2))
