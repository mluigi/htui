"""scripts/snap-move.py: move insta snapshots with their tests (CLEAN-15 M1 T3).

Run: python3 -I -B -m unittest discover -s tests/hr -p 'test_snap_move.py'
"""

import contextlib
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "..", "..", "scripts", "snap-move.py")


def load():
    spec = importlib.util.spec_from_file_location("snap_move", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(mod)
    return mod


M = load()

HAVE_GIT = shutil.which("git") is not None

# A stand-in cargo. FAKE_CARGO_SPEC names a JSON list of {"path", "body"}: the snapshots the
# "tests" assert. A snapshot that is missing or differs fails the run; under INSTA_UPDATE=new it
# also leaves <path>.new beside where insta expects it, as insta does.
FAKE_CARGO = """#!%s
import json, os, sys
with open(os.environ["FAKE_CARGO_SPEC"]) as f:
    spec = json.load(f)
with open(os.environ["FAKE_CARGO_LOG"], "a") as f:
    f.write(os.environ.get("INSTA_UPDATE", "") + " " + " ".join(sys.argv[1:]) + "\\n")
if os.environ.get("FAKE_CARGO_CRASH"):
    print("error: could not compile")
    sys.exit(101)
failed = False
for s in spec:
    path, body = s["path"], s["body"]
    if os.path.exists(path):
        text = open(path).read()
        if text.split("\\n---\\n", 1)[-1] == body:
            continue
    failed = True
    if os.environ.get("INSTA_UPDATE") == "new":
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path + ".new", "w") as f:
            f.write("---\\nsource: crates/x/src/lib.rs\\nassertion_line: 99\\nexpression: v\\n---\\n" + body)
if os.environ.get("INSTA_UPDATE") == "no" and os.environ.get("FAKE_CARGO_EXIT_NO"):
    sys.exit(int(os.environ["FAKE_CARGO_EXIT_NO"]))
sys.exit(1 if failed else 0)
""" % sys.executable


def snap(body, source="crates/x/src/lib.rs", line=7):
    return "---\nsource: %s\nassertion_line: %d\nexpression: v\n---\n%s" % (source, line, body)


def git(root, *args):
    subprocess.run(["git", "-C", root, *args], check=True, capture_output=True)


@unittest.skipUnless(HAVE_GIT, "git is not installed")
class SnapMove(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.root = os.path.join(self.tmp, "repo")
        os.makedirs(os.path.join(self.root, "crates", "x", "src", "snapshots"))
        os.makedirs(os.path.join(self.tmp, "bin"))
        cargo = os.path.join(self.tmp, "bin", "cargo")
        with open(cargo, "w") as f:
            f.write(FAKE_CARGO)
        os.chmod(cargo, 0o755)
        self.log = os.path.join(self.tmp, "cargo.log")
        self.spec = os.path.join(self.tmp, "spec.json")
        git(self.root, "init", "-q")
        git(self.root, "config", "user.email", "t@example.com")
        git(self.root, "config", "user.name", "t")
        env = {
            "PATH": os.path.join(self.tmp, "bin") + os.pathsep + os.environ["PATH"],
            "FAKE_CARGO_SPEC": self.spec,
            "FAKE_CARGO_LOG": self.log,
        }
        patcher = mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)

    def put(self, rel, text):
        path = os.path.join(self.root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)
        return path

    def commit(self):
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "base")

    def asserts(self, *pairs):
        """The snapshots the stand-in tests assert: (relative path, body)."""
        with open(self.spec, "w") as f:
            json.dump([{"path": os.path.join(self.root, p), "body": b} for p, b in pairs], f)

    def run_tool(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                code = M.main(["--root", self.root, "--crate", "x", *argv])
            except SystemExit as e:
                code = e.code
        return code, out.getvalue(), err.getvalue()

    def exists(self, rel):
        return os.path.exists(os.path.join(self.root, rel))

    def read(self, rel):
        with open(os.path.join(self.root, rel)) as f:
            return f.read()

    def news(self):
        found = []
        for d, _, files in os.walk(self.root):
            if ".git" in d.split(os.sep):
                continue
            found += [os.path.join(d, f) for f in files if f.endswith(".snap.new")]
        return found

    def calls(self):
        with open(self.log) as f:
            return f.read().splitlines()

    OLD = "crates/x/src/snapshots/x__tests__alpha.snap"

    def test_move_into_a_child_module(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        new = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        self.asserts((new, "alpha body\n"))
        code, out, err = self.run_tool("--", "--lib", "alpha")
        self.assertEqual(code, 0, out + err)
        self.assertFalse(self.exists(self.OLD))
        # the header is untouched, so the diff of the rename is empty
        self.assertEqual(self.read(new), snap("alpha body\n"))
        self.assertEqual(self.news(), [])
        status = subprocess.run(["git", "-C", self.root, "status", "--porcelain"],
                                capture_output=True, text=True).stdout
        self.assertIn("R  " + self.OLD + " -> " + new, status)
        self.assertEqual(self.calls(), ["new test -p x --all-features --lib alpha",
                                        "no test -p x --all-features --lib alpha"])

    def test_move_into_a_child_directory(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        new = "crates/x/src/runs/snapshots/x__runs__tests__alpha.snap"
        self.asserts((new, "alpha body\n"))
        code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 0, out + err)
        self.assertFalse(self.exists(self.OLD))
        self.assertEqual(self.read(new), snap("alpha body\n"))
        self.assertEqual(self.news(), [])

    def test_repeat_suffix_is_part_of_the_name(self):
        old = "crates/x/src/snapshots/x__tests__alpha-2.snap"
        self.put(old, snap("two\n"))
        self.put(self.OLD, snap("one\n"))
        self.commit()
        n1 = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        n2 = "crates/x/src/snapshots/x__tests__render__alpha-2.snap"
        self.asserts((n1, "one\n"), (n2, "two\n"))
        code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 0, out + err)
        self.assertEqual(self.read(n1), snap("one\n"))
        self.assertEqual(self.read(n2), snap("two\n"))
        self.assertFalse(self.exists(old))

    def test_same_name_told_apart_by_body(self):
        a = "crates/x/src/snapshots/x__one__tests__shows.snap"
        b = "crates/x/src/snapshots/x__two__tests__shows.snap"
        self.put(a, snap("from one\n"))
        self.put(b, snap("from two\n"))
        self.commit()
        na = "crates/x/src/one/snapshots/x__one__tests__ui__shows.snap"
        nb = "crates/x/src/two/snapshots/x__two__tests__ui__shows.snap"
        self.asserts((na, "from one\n"), (nb, "from two\n"))
        code, out, err = self.run_tool("--", "shows")
        self.assertEqual(code, 0, out + err)
        self.assertEqual(self.read(na), snap("from one\n"))
        self.assertEqual(self.read(nb), snap("from two\n"))
        self.assertFalse(self.exists(a))
        self.assertFalse(self.exists(b))

    def test_header_fields_are_ignored_when_pairing(self):
        self.put(self.OLD, snap("alpha body\n", source="crates/x/src/old.rs", line=1))
        self.commit()
        new = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        self.asserts((new, "alpha body\n"))
        code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 0, out + err)
        self.assertIn("source: crates/x/src/old.rs", self.read(new))

    def test_changed_body_is_refused_and_nothing_changes(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        new = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        self.asserts((new, "a different body\n"))
        code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 1)
        self.assertIn("x__tests__render__alpha.snap.new", err)
        self.assertIn("no tracked snapshot", err)
        self.assertTrue(self.exists(self.OLD))
        self.assertFalse(self.exists(new))
        self.assertEqual(self.news(), [])

    def test_unmatched_file_refuses_the_whole_run(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        n1 = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        n2 = "crates/x/src/snapshots/x__tests__render__brand_new.snap"
        self.asserts((n1, "alpha body\n"), (n2, "no such snapshot\n"))
        code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 1)
        self.assertIn("brand_new.snap.new", err)
        self.assertTrue(self.exists(self.OLD))
        self.assertFalse(self.exists(n1))
        self.assertEqual(self.news(), [])

    def test_ambiguous_match_lists_both(self):
        a = "crates/x/src/snapshots/x__one__tests__shows.snap"
        b = "crates/x/src/snapshots/x__two__tests__shows.snap"
        self.put(a, snap("same\n"))
        self.put(b, snap("same\n"))
        self.commit()
        new = "crates/x/src/snapshots/x__one__tests__ui__shows.snap"
        self.asserts((new, "same\n"))
        code, out, err = self.run_tool("--", "shows")
        self.assertEqual(code, 1)
        self.assertIn(a, err)
        self.assertIn(b, err)
        self.assertTrue(self.exists(a) and self.exists(b))
        self.assertEqual(self.news(), [])

    def test_two_files_claiming_one_old_are_refused(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        n1 = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        n2 = "crates/x/src/a/snapshots/x__a__tests__alpha.snap"
        self.asserts((n1, "alpha body\n"), (n2, "alpha body\n"))
        code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 1)
        self.assertTrue(self.exists(self.OLD))
        self.assertEqual(self.news(), [])

    def test_stale_new_file_at_the_start_is_refused(self):
        self.put(self.OLD, snap("alpha body\n"))
        stale = self.put("crates/x/src/snapshots/x__tests__old.snap.new", snap("junk\n"))
        self.commit()
        self.asserts()
        code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 1)
        self.assertIn("x__tests__old.snap.new", err)
        self.assertTrue(os.path.exists(stale))
        self.assertFalse(os.path.exists(self.log), "cargo must not have run")

    def test_dry_run_writes_nothing(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        new = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        self.asserts((new, "alpha body\n"))
        code, out, err = self.run_tool("--dry-run", "--", "alpha")
        self.assertEqual(code, 0, out + err)
        self.assertIn(self.OLD, out)
        self.assertIn(new, out)
        self.assertTrue(self.exists(self.OLD))
        self.assertFalse(self.exists(new))
        self.assertEqual(self.news(), [])
        self.assertEqual(self.calls(), ["new test -p x --all-features alpha"])

    def test_no_moves_when_nothing_changed(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        self.asserts((self.OLD, "alpha body\n"))
        code, out, err = self.run_tool("--dry-run", "--", "--lib", "alpha")
        self.assertEqual(code, 0, out + err)
        self.assertIn("no moves", out)

    def test_final_run_result_is_the_exit_code(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        new = "crates/x/src/snapshots/x__tests__render__alpha.snap"
        self.asserts((new, "alpha body\n"))
        with mock.patch.dict(os.environ, {"FAKE_CARGO_EXIT_NO": "3"}):
            code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 3, out + err)
        self.assertEqual(self.read(new), snap("alpha body\n"))

    def test_a_cargo_failure_without_snapshots_is_reported(self):
        self.put(self.OLD, snap("alpha body\n"))
        self.commit()
        self.asserts()
        with mock.patch.dict(os.environ, {"FAKE_CARGO_CRASH": "1"}):
            code, out, err = self.run_tool("--", "alpha")
        self.assertEqual(code, 1)
        self.assertIn("without writing any snapshot", err)
        self.assertIn("could not compile", out + err)
        self.assertTrue(self.exists(self.OLD))


if __name__ == "__main__":
    unittest.main()
