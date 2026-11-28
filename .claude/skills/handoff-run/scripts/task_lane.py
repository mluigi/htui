# handoff-task-lane (agy twin of task-lane.js): run plan tasks serially on one branch: one TDD implementer per task
# from a task brief, then one verify pass over the lane for the tasks that ask for it.
# Phases: Implement (one implementer per task, brief-only context, crate-scoped tests), Verify (one read-only
# verifier after the last task, over the lane, for the tasks marked verify), Repair (one repair of medium/high findings).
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
#   models: { implementer: 'flash', verifier: null }   optional; a missing, null or 'inherit' stage inherits the
#                                   session model; values are agy tiers (inherit|pro|flash|flash_lite), anything
#                                   else raises ValueError before the first agent
#   base:   '<hash>'                optional: the lane's base commit (else the first implementer's base=)
#   tasks: [{
#     key:    'T1', title: '...',
#     brief:  '.claude/plans/<name>.briefs/T1.md'   the ONLY planning text the agents read
#     files:  'crates/x/src/a.rs, ...'              files the task owns
#     test:   'cargo test -p htui-store --all-features --no-fail-fast -- --test-threads=1'
#     verify: false | 'foundation' | 'fix-round'    default false. Tasks marked share ONE verifier, run after every
#                                                   task of the lane is implemented, over the lane's whole range
#     attack: '...'                                 optional: what the verifier should try to break
#     skipImpl: 'reason'                            optional: work already committed, go to verify
#     resume: true                                  optional: a previous implementer was cut off
#   }]
# }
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
    """pack: implementers and repairs start from brief-pack.py (the brief plus the source it names); a verifier
    reads the brief alone, its code is the diff."""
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

FINDINGS = {
    "type": "object",
    "properties": {
        "findings": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "severity": {"type": "string", "enum": ["high", "medium", "low"]},
                    "file": {"type": "string"},
                    "line": {"type": "number"},
                    "claim": {"type": "string"},
                    "evidence": {"type": "string"},
                    "fix": {"type": "string"},
                },
                "required": ["severity", "file", "claim", "evidence"],
            },
        },
        "verdict": {"type": "string"},
    },
    "required": ["findings", "verdict"],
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


async def verify(ts, rng, rnd):
    phase("Verify")  # noqa: F821
    lane = {"key": "+".join(t["key"] for t in ts), "title": "the verify pass over " + ", ".join(t["key"] for t in ts),
            "briefs": [t["brief"] for t in ts], "files": ", ".join(t["files"] for t in ts)}
    attack = " ".join(f"{t['key']}: {t['attack']}" for t in ts if t.get("attack"))
    fix_round = ("This is a fix round: look hardest for behaviour the fix regressed next to the lines it touched."
                 if any(t.get("verify") == "fix-round" for t in ts) else "")
    return await stage_agent(
        f"""{common(lane, False)}
You are the VERIFIER for {lane['key']}. Every task of the lane is implemented; you are its one verify pass. STRICTLY no
edits, no commits, no file writes inside the repo (scratch only under /tmp). Review exactly this range and nothing else:
`git -C {A['dir']} diff {rng}` (write it to a /tmp file once and read that; do not re-run the diff).
Check two things, per task. Conformance: does the change do what each brief requires, are the tests asserting the
behaviour they are named for, was anything changed that no brief asked for? Breakage: try to break it. {attack}
{fix_round}
Run only the tests that cover the touched code. Report a defect only with evidence (file:line, a failing command, a
quoted brief line); default to no finding when uncertain. Style, naming and wording points are not findings.""",
        FINDINGS, f"verify:{lane['key']}:r{rnd}", "verifier",
    )


# Implement every task first; verification is batched into one pass after the last task (below).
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
        impl = await stage_agent(  # noqa: F704 - top-level await under run_workflow
            f"""{common(t)}
You are the IMPLEMENTER for {t['key']}. Implement the brief test-first: write the tests, watch them fail, then implement.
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

# One verify pass over the lane's whole range, covering every implemented task marked verify.
done = {r["key"] for r in results if r.get("impl")}
to_verify = [t for t in A["tasks"] if t.get("verify") and t["key"] in done]
verdict = {"verify": "not requested", "remaining": [], "low": []}
if to_verify:
    if not lane_base:
        log("no lane base commit known; verifier skipped, main thread reviews the lane diff")  # noqa: F821
        verdict["verify"] = "skipped: no base"
    else:
        v1 = await verify(to_verify, f"{lane_base}..HEAD", 1)  # noqa: F704
        if not v1:
            log("lane verifier died; result is UNVERIFIED")  # noqa: F821
            verdict["verify"] = "UNVERIFIED: verifier died"
        else:
            act = [f for f in v1["findings"] if f["severity"] != "low"]
            verdict["low"] = [f for f in v1["findings"] if f["severity"] == "low"]
            verdict["verify"] = v1["verdict"]
            if act:
                phase("Repair")  # noqa: F821
                owner = {"key": "+".join(t["key"] for t in to_verify), "title": "repair of the verify pass",
                         "briefs": [t["brief"] for t in to_verify], "files": ", ".join(t["files"] for t in to_verify)}
                gits = "\n".join(git(t) for t in to_verify)
                rep = await stage_agent(  # noqa: F704
                    f"""{common(owner, False)}
You are the REPAIR agent for {owner['key']}. For EACH finding below: first confirm it against the code (verifiers can be
wrong); fix only what you confirm, test-first where a test can pin it; list what you reject, with the reason, in
"rejected_findings". Before you start, note the current commit and return it as the first entry of "deviations" in the
form "base=<hash>".
FINDINGS:
{json.dumps(act, indent=2)}
{gits}""",
                    REPORT, f"repair:{owner['key']}", "implementer",
                )
                verdict["repair"] = rep
                rep_base = base_of(rep) if rep else ""
                # One re-check, of the repair's own diff only, and only when a high finding was repaired.
                if rep and rep["commits"] and rep_base and any(f["severity"] == "high" for f in act):
                    v2 = await verify([{**t, "verify": "fix-round"} for t in to_verify], f"{rep_base}..HEAD", 2)  # noqa: F704
                    verdict["remaining"] = [f for f in v2["findings"] if f["severity"] != "low"] if v2 else []
                    if not v2:
                        verdict["verify"] = "UNVERIFIED: re-check died"
                elif not rep:
                    verdict["remaining"] = act
    if verdict["remaining"]:
        log(f"{len(verdict['remaining'])} finding(s) remain; main thread decides")  # noqa: F821

print(json.dumps({"item": A["item"], "results": results, **verdict}, indent=2))
