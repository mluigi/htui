"""TOOL-19 M1 T3: control flow of task_lane.py, the agy run_workflow twin of task-lane.js.

Run: python3 -I -m unittest discover -s tests/hr -p 'test_*.py'

The script is compiled with top-level await and run against fake run_workflow primitives
(agent/phase/log/parallel/pipeline/args) that record every call and answer from a script.
"""

import ast
import asyncio
import contextlib
import io
import json
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "..", "..", ".claude", "skills", "handoff-run", "scripts", "task_lane.py")


class AgentDied(RuntimeError):
    """What a failing agy agent() raises (the JS twin gets null instead)."""


def report(checks=True, commits=("c1",), base="b0"):
    return {"commits": list(commits), "checks_passed": checks, "summary": "s",
            "deviations": [f"base={base}"] if base else []}


def finding(sev):
    return {"severity": sev, "file": "a.rs", "line": 1, "claim": f"{sev} claim", "evidence": "e"}


class Lane:
    """Fake run_workflow runtime. `answers` maps an agent role to a result, an exception
    (raised), or a list of those consumed in order."""

    def __init__(self, args, answers=None):
        self.args = args
        self.answers = {k: (list(v) if isinstance(v, list) else v) for k, v in (answers or {}).items()}
        self.calls = []  # (role, prompt, kwargs)
        self.phases = []
        self.logs = []
        self.output = None

    def _answer(self, role):
        if role not in self.answers:
            if role.startswith("implement:") or role.startswith("repair:"):
                return report()
            return {"findings": [], "verdict": "ok"}
        a = self.answers[role]
        if isinstance(a, list):
            a = a.pop(0)
        if isinstance(a, BaseException):
            raise a
        return a

    def agent(self, prompt=None, schema=None, **kw):
        self.calls.append((kw.get("role"), prompt, dict(kw), schema))

        async def run():
            return self._answer(kw.get("role"))

        return run()

    def run(self):
        with open(SCRIPT, encoding="utf-8") as f:
            src = f.read()
        code = compile(src, SCRIPT, "exec", flags=ast.PyCF_ALLOW_TOP_LEVEL_AWAIT)

        async def parallel(items, fn):
            return list(await asyncio.gather(*(fn(i) for i in items)))

        async def pipeline(items, fn):
            return [await fn(i) for i in items]

        g = {
            "__name__": "__main__",
            "args": self.args,
            "agent": self.agent,
            "phase": self.phases.append,
            "log": lambda *a: self.logs.append(" ".join(str(x) for x in a)),
            "parallel": parallel,
            "pipeline": pipeline,
        }
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            coro = eval(code, g)  # noqa: S307 - our own script under test
            if coro is not None:
                asyncio.run(coro)
        self.output = json.loads(buf.getvalue())
        return self.output

    def roles(self):
        return [c[0] for c in self.calls]


def lane_args(*tasks, models=None):
    a = {"item": "TOOL-19 M1", "dir": "/work/htui", "branch": "main", "env": "host.", "notes": "",
         "tasks": list(tasks)}
    if models is not None:
        a["models"] = models
    return a


def task(key, **kw):
    t = {"key": key, "title": f"title {key}", "brief": f".claude/plans/x.briefs/{key}.md",
         "files": "a.rs", "test": "cargo test -p x"}
    t.update(kw)
    return t


class TaskLaneTest(unittest.TestCase):
    def test_plain_task_runs_one_implementer_and_no_verifier(self):
        lane = Lane(lane_args(task("T1")))
        out = lane.run()
        self.assertEqual(lane.roles(), ["implement:T1"])
        self.assertEqual(out["item"], "TOOL-19 M1")
        self.assertEqual(len(out["results"]), 1)
        r = out["results"][0]
        self.assertEqual(r["key"], "T1")
        self.assertEqual(r["verify"], "not requested")
        self.assertIn("Implement", lane.phases)
        self.assertNotIn("Verify", lane.phases)
        prompt = lane.calls[0][1]
        self.assertIn("IMPLEMENTER for T1", prompt)
        self.assertIn(".claude/plans/x.briefs/T1.md", prompt)
        self.assertIn('call_mcp_tool(ServerName="gortex"', prompt)
        self.assertIn("noreply@google.com", prompt)
        self.assertNotIn("anthropic", prompt.lower())
        self.assertEqual(lane.calls[0][3]["required"], ["commits", "checks_passed", "summary", "deviations"])

    def test_foundation_medium_finding_gets_repair_without_recheck(self):
        lane = Lane(lane_args(task("T1", verify="foundation")),
                    {"verify:T1:r1": {"findings": [finding("medium"), finding("low")], "verdict": "fix"},
                     "repair:T1": report(base="r0")})
        out = lane.run()
        self.assertEqual(lane.roles(), ["implement:T1", "verify:T1:r1", "repair:T1"])
        self.assertIn("git -C /work/htui diff b0..HEAD", lane.calls[1][1])
        self.assertIn("medium claim", lane.calls[2][1])
        self.assertNotIn("low claim", lane.calls[2][1])
        r = out["results"][0]
        self.assertEqual([f["severity"] for f in r["low"]], ["low"])
        self.assertEqual(r["remaining"], [])
        self.assertEqual(r["verify"], "fix")
        self.assertEqual(lane.phases.count("Repair"), 1)
        self.assertIn("Verify", lane.phases)

    def test_foundation_high_finding_gets_repair_and_recheck_of_repair_diff(self):
        lane = Lane(lane_args(task("T1", verify="foundation")),
                    {"verify:T1:r1": {"findings": [finding("high")], "verdict": "fix"},
                     "repair:T1": report(base="r0", commits=("c2",)),
                     "verify:T1:r2": {"findings": [finding("medium"), finding("low")], "verdict": "still"}})
        out = lane.run()
        self.assertEqual(lane.roles(), ["implement:T1", "verify:T1:r1", "repair:T1", "verify:T1:r2"])
        recheck = lane.calls[3][1]
        self.assertIn("git -C /work/htui diff r0..HEAD", recheck)
        self.assertIn("This is a fix round", recheck)
        self.assertEqual([f["severity"] for f in out["results"][0]["remaining"]], ["medium"])

    def test_dead_implementer_stops_the_lane(self):
        lane = Lane(lane_args(task("T1"), task("T2")), {"implement:T1": AgentDied("quota")})
        out = lane.run()
        self.assertEqual(lane.roles(), ["implement:T1"])
        self.assertEqual(out["results"], [{"key": "T1", "impl": None, "stopped": True}])
        self.assertTrue(any("implementer died" in m for m in lane.logs))

    def test_dead_verifier_marks_unverified_and_lane_goes_on(self):
        lane = Lane(lane_args(task("T1", verify="foundation"), task("T2")),
                    {"verify:T1:r1": AgentDied("boom")})
        out = lane.run()
        self.assertEqual(lane.roles(), ["implement:T1", "verify:T1:r1", "implement:T2"])
        self.assertEqual(out["results"][0]["verify"], "UNVERIFIED: verifier died")

    def test_failed_checks_stop_later_tasks(self):
        lane = Lane(lane_args(task("T1"), task("T2")), {"implement:T1": report(checks=False)})
        out = lane.run()
        self.assertEqual(lane.roles(), ["implement:T1"])
        self.assertEqual([r["key"] for r in out["results"]], ["T1"])
        self.assertTrue(any("checks did not pass" in m for m in lane.logs))

    def test_skip_impl_runs_no_implementer(self):
        lane = Lane(lane_args(task("T1", skipImpl="landed in abc", verify="foundation", base="b9")))
        out = lane.run()
        self.assertEqual(lane.roles(), ["verify:T1:r1"])
        self.assertIn("diff b9..HEAD", lane.calls[0][1])
        self.assertEqual(out["results"][0]["impl"]["summary"], "implement skipped: landed in abc")

    def test_bad_model_tier_raises_before_any_agent(self):
        for bad in ("sonnet", "opus", "haiku", "gemini-4-neon-high"):
            with self.subTest(bad=bad):
                lane = Lane(lane_args(task("T1"), models={"implementer": bad}))
                with self.assertRaises(ValueError):
                    lane.run()
                self.assertEqual(lane.calls, [])

    def test_model_tier_reaches_agent_and_missing_one_passes_none(self):
        lane = Lane(lane_args(task("T1", verify="foundation"), models={"implementer": "flash", "verifier": None}))
        lane.run()
        impl_kw, verify_kw = lane.calls[0][2], lane.calls[1][2]
        self.assertEqual(impl_kw.get("model"), "flash")
        self.assertNotIn("model", verify_kw)
        for tier in ("inherit", "pro", "flash_lite"):
            with self.subTest(tier=tier):
                lane = Lane(lane_args(task("T1"), models={"implementer": tier}))
                lane.run()
                kw = lane.calls[0][2]
                if tier == "inherit":
                    self.assertNotIn("model", kw)
                else:
                    self.assertEqual(kw.get("model"), tier)

    def test_no_models_key_passes_no_model(self):
        lane = Lane(lane_args(task("T1")))
        lane.run()
        self.assertNotIn("model", lane.calls[0][2])

    def test_resume_note_in_implementer_prompt(self):
        lane = Lane(lane_args(task("T1", resume=True)))
        lane.run()
        self.assertIn("RESUME: a previous implementer was cut off", lane.calls[0][1])


if __name__ == "__main__":
    unittest.main()
