"""The handoff-run helper scripts: brief-pack.py, task-check.py and lanes.py.

Run: python3 -I -B -m unittest discover -s tests/hr -p 'test_brief_tools.py'
"""

import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPTS = os.path.join(HERE, "..", "..", ".claude", "skills", "handoff-run", "scripts")


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), os.path.join(SCRIPTS, name + ".py"))
    mod = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(mod)
    return mod


PACK, CHECK, LANES = load("brief-pack"), load("task-check"), load("lanes")

RUST = '''use std::fmt;

/// A thing.
#[derive(Debug)]
pub struct Thing {
    pub name: String,
}

impl Thing {
    /// Makes one. The brace in "{" and in '}' must not count.
    pub fn new(name: &str) -> Self {
        let _s = "} not a close {";
        let _c = '}';
        // } nor this
        Self { name: name.to_owned() }
    }

    pub(crate) async fn read(&self) -> usize { self.name.len() }
}

pub const LIMIT: [u8; 2] = [1, 2];

pub fn free<'a>(x: &'a str) -> &'a str {
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free() {
        assert_eq!(super::free("a"), "a");
    }
}
'''


def write(root, rel, text):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as fh:
        fh.write(text)
    return path


def brief(deps=None, files=None, check="cargo test -p demo"):
    out = ["# brief", ""]
    if deps is not None:
        out.append("- **Depends on**: %s." % deps)
    if files is not None:
        out.append("- **Files** (owned): %s." % files)
    out.append("- **Check**: `%s`." % check)
    return "\n".join(out) + "\n"


class BriefPack(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = self.tmp.name
        write(self.root, "crates/demo/src/lib.rs", RUST)
        self.lines = RUST.split("\n")[:-1]
        self.code = PACK.strip_code(self.lines)

    def tearDown(self):
        self.tmp.cleanup()

    def body(self, sym):
        ranges = PACK.resolve(self.lines, self.code, sym)
        return ["\n".join(self.lines[a:b + 1]) for a, b in ranges]

    def test_a_struct_comes_with_its_docs_and_attributes(self):
        (got,) = self.body("Thing")
        self.assertTrue(got.startswith("/// A thing.\n#[derive(Debug)]\npub struct Thing {"))
        self.assertTrue(got.endswith("}"))
        self.assertNotIn("impl Thing", got)

    def test_braces_in_strings_chars_and_comments_do_not_end_a_body(self):
        (got,) = self.body("Thing::new")
        self.assertIn("Self { name: name.to_owned() }", got)
        self.assertTrue(got.rstrip().endswith("}"))
        self.assertNotIn("async fn read", got)

    def test_a_method_is_found_inside_its_impl_only(self):
        (got,) = self.body("Thing::read")
        self.assertIn("pub(crate) async fn read", got)
        self.assertEqual(self.body("Thing::free"), [])

    def test_a_const_ends_at_its_semicolon_not_the_one_in_its_type(self):
        (got,) = self.body("LIMIT")
        self.assertEqual(got, "pub const LIMIT: [u8; 2] = [1, 2];")

    def test_a_bare_name_matches_every_item_of_that_name(self):
        self.assertEqual(len(self.body("free")), 2)

    def test_impl_and_line_window(self):
        (got,) = self.body("impl Thing")
        self.assertTrue(got.startswith("impl Thing {"))
        self.assertEqual(self.body("L1-1"), ["use std::fmt;"])
        self.assertEqual(self.body("L900-901"), [])

    def test_context_block_is_printed_and_a_missing_name_is_reported(self):
        path = write(self.root, "b/T1.md", "# T1\n\n```context\ncrates/demo/src/lib.rs :: Thing::new, Nope\n```\n")
        text, blocks, missing, deferred = PACK.pack(path, self.root, 220, 1500, 250)
        self.assertEqual([t.split(" (")[0] for t, _ in blocks], ["crates/demo/src/lib.rs :: Thing::new"])
        self.assertEqual(missing, ["crates/demo/src/lib.rs :: Nope"])
        run = subprocess.run([sys.executable, "-B", os.path.join(SCRIPTS, "brief-pack.py"), "--check", "--root",
                              self.root, path], capture_output=True, text=True)
        self.assertEqual(run.returncode, 1)
        self.assertIn("NOT FOUND crates/demo/src/lib.rs :: Nope", run.stdout)

    def test_a_long_symbol_is_listed_by_range_not_printed(self):
        path = write(self.root, "b/T1.md", "```context\ncrates/demo/src/lib.rs :: Thing::new\n```\n")
        _, blocks, _, deferred = PACK.pack(path, self.root, 3, 1500, 250)
        self.assertEqual(blocks, [])
        self.assertEqual(len(deferred), 1)
        self.assertIn("Thing::new (L", deferred[0])

    def test_without_a_context_block_the_files_bullet_is_used_and_new_names_are_skipped(self):
        path = write(self.root, "b/T1.md", brief(
            files="`crates/demo/src/lib.rs` (`Thing`, `NotYetWritten`), `crates/demo/src/new.rs` (CREATE)"))
        _, blocks, missing, _ = PACK.pack(path, self.root, 220, 1500, 250)
        self.assertEqual([t.split(" (")[0] for t, _ in blocks], ["crates/demo/src/lib.rs :: Thing"])
        self.assertEqual(missing, [])


class TaskCheck(unittest.TestCase):
    def test_check_commands_and_their_crates_come_from_the_brief(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = write(tmp, "T1.md", "- **Tests first**: `cargo test -p other` is not a check.\n"
                                        "- **Check**: `cargo nextest run -p htui-agent --all-features -E 'test(/^a::/)'`;\n"
                                        "  `cargo test --package htui-core --lib -- a::`, see `README.md`.\n"
                                        "- **Verifier**: no.\n")
            got = CHECK.checks_of(path)
        self.assertEqual(got, ["cargo nextest run -p htui-agent --all-features -E 'test(/^a::/)'",
                               "cargo test --package htui-core --lib -- a::"])
        self.assertEqual(CHECK.crates_of(got), ["htui-agent", "htui-core"])

    def test_a_failing_step_fails_the_run_and_a_passing_one_is_one_line(self):
        script = os.path.join(SCRIPTS, "task-check.py")
        ok = subprocess.run([sys.executable, "-B", script, "--only", "test", "--test", "true"],
                            capture_output=True, text=True)
        self.assertEqual(ok.returncode, 0)
        self.assertEqual(len(ok.stdout.strip().splitlines()), 2)
        bad = subprocess.run([sys.executable, "-B", script, "--only", "test", "--test", "true", "--test",
                              "sh -c 'echo error: boom; exit 3'"], capture_output=True, text=True)
        self.assertEqual(bad.returncode, 1)
        self.assertIn("FAIL test 2", bad.stdout)
        self.assertIn("| error: boom", bad.stdout)
        self.assertEqual(subprocess.run([sys.executable, "-B", script], capture_output=True).returncode, 2)


class Lanes(unittest.TestCase):
    def plan(self, tasks, done=()):
        with tempfile.TemporaryDirectory() as tmp:
            paths = [write(tmp, key + ".md", brief(deps, files)) for key, (deps, files) in tasks.items()]
            return LANES.plan(paths, set(done))

    def test_file_disjoint_independent_tasks_are_separate_lanes(self):
        trunk, lanes, _, _ = self.plan({"T1": ("none", "`a/x.rs`"), "T2": ("none", "`a/y.rs`"),
                                        "T3": ("T2", "`a/z.rs`")})
        self.assertEqual((trunk, lanes), ([], [["T2", "T3"], ["T1"]]))

    def test_a_shared_file_a_cargo_toml_and_a_migration_each_tie_tasks(self):
        for a, b in (("`a/x.rs`", "`a/x.rs` (`f`)"), ("`a/Cargo.toml`", "`b/Cargo.toml`"),
                     ("`s/migrations/0001_a.sql`", "`s/migrations/0002_b.sql`"), ("`a/.sqlx/*.json`", "`a/.sqlx/q.json`")):
            _, lanes, _, _ = self.plan({"T1": ("none", a), "T2": ("none", b)})
            self.assertEqual(lanes, [["T1", "T2"]], (a, b))

    def test_a_task_without_files_or_dependencies_listed_or_marked_serial_is_never_parallel(self):
        for odd in ((None, "`a/y.rs`"), ("none", None), ("none. Serial (A1)", "`a/y.rs`")):
            _, lanes, _, waves = self.plan({"T1": ("none", "`a/x.rs`"), "T2": odd, "T3": odd})
            self.assertIn(["T2", "T3"], lanes, odd)
            self.assertEqual(waves, [], odd)

    def test_a_foundation_becomes_the_trunk_when_the_rest_then_comes_apart(self):
        tasks = {"T1": ("none", "`a/base.rs`"), "T2": ("T1", "`a/x.rs`"), "T3": ("T2", "`a/x2.rs`"),
                 "T4": ("T1", "`a/y.rs`")}
        trunk, lanes, _, _ = self.plan(tasks)
        self.assertEqual((trunk, lanes), (["T1"], [["T2", "T3"], ["T4"]]))
        trunk, lanes, _, _ = self.plan(tasks, done=["T1"])
        self.assertEqual((trunk, lanes), (["T1"], [["T2", "T3"], ["T4"]]))

    def test_a_serial_plan_stays_one_lane_and_reports_its_waves(self):
        trunk, lanes, _, waves = self.plan({"T1": ("none", "`a/b.rs`"), "T2": ("T1", "`a/x.rs`"),
                                            "T3": ("T1", "`a/y.rs`"), "T4": ("T2, T3", "`a/z.rs`")})
        self.assertEqual((trunk, lanes), ([], [["T1", "T2", "T3", "T4"]]))
        self.assertEqual(waves, [[["T1"]], [["T2"], ["T3"]], [["T4"]]])

    def test_a_dependency_range_is_expanded(self):
        _, lanes, _, _ = self.plan({"T1": ("none", "`a/1.rs`"), "T2": ("none", "`a/2.rs`"),
                                    "T3": ("none", "`a/3.rs`"), "T4": ("T1–T3", "`a/4.rs`")})
        self.assertEqual(lanes, [["T1", "T2", "T3", "T4"]])


if __name__ == "__main__":
    unittest.main()
